//! # 插件资产协议（`wtplugin://`）
//!
//! 通过自定义协议按需伺服已安装插件的前端资产：
//! - Windows/Android: `http://wtplugin.localhost/{id}/assets/{asset}`
//! - macOS/Linux: `wtplugin://localhost/{id}/assets/{asset}`
//!
//! 与旧 srcdoc 方案相比：
//! 1. 插件文档是**独立源**（配合 iframe `sandbox="allow-scripts"`，无
//!    allow-same-origin，源为不透明），宿主的 DOM / localStorage /
//!    `__TAURI_INTERNALS__` 对其完全不可达；
//! 2. 宿主窗口的 CSP 不会继承进来（只有 srcdoc/about:blank 才继承），
//!    插件入口脚本是同源文件，无需内联豁免；
//! 3. index.html 原样伺服，仅在末尾追加引导脚本与宿主样式链接，
//!    不再做字符串拼接/转义。
//!
//! 路径规则：仅允许 `/{plugin_id}/assets/{asset}`，与磁盘布局一致；
//! 插件根目录下的其他文件（如数据文件）一律不可达。

use std::fs;
use std::path::{Path, PathBuf};

use crate::plugin_package::PluginManifest;

use tauri::http::{header, Request, Response, StatusCode};

/// 引导脚本路径（协议根下全局唯一）
const BOOTSTRAP_PATH: &str = "/__wt_bootstrap.js";
/// 宿主为插件准备的组件样式 + 设计令牌（编译期内嵌自前端样式正本）
const HOST_PLUGIN_CSS_PATH: &str = "/__wt_host.css";

const BOOTSTRAP_TAG: &str = r#"<script src="/__wt_bootstrap.js"></script>"#;
const HOST_CSS_TAG: &str = r#"<link rel="stylesheet" href="/__wt_host.css">"#;

/// wt-* 组件体系与设计令牌的正本仍在前端目录（宿主 UI 与插件共用），
/// 编译期内嵌进协议响应，保持单一来源。
const HOST_PLUGIN_CSS: &str = concat!(
    include_str!("../../src/styles/plugin-ui.css"),
    "\n",
    include_str!("../../src/styles/tokens.css"),
);

/// 引导脚本：先于插件 module 脚本执行（body 末尾经典脚本先于 deferred
/// module script），提供 pluginAPI postMessage 桥 / WorkTools 工具 / 主题。
const BOOTSTRAP_JS: &str = r#"(function() {
  // WebView2 会把 Tauri IPC 内部对象注入所有帧（含 sandbox 帧）。
  // 插件帧必须先删除它，杜绝插件代码绕过 pluginAPI 桥直连 Tauri 命令。
  try { delete window.__TAURI_INTERNALS__; } catch (e) {}
  try { delete window.__TAURI__; } catch (e) {}
  try { delete window.ipc; } catch (e) {}

  // 初始主题：宿主在 iframe URL 上带 ?theme= 参数
  var m = /[?&]theme=(light|dark)/.exec(location.search);
  if (m) document.documentElement.dataset.theme = m[1];

  // 运行时主题：监听宿主广播
  window.addEventListener("message", function(e) {
    if (e.data && e.data.type === "theme") {
      document.documentElement.dataset.theme = e.data.theme;
    }
  });

  // 宿主快捷键中继：焦点在插件 iframe 内时，keydown 不会冒泡到宿主窗口。
  // Ctrl/Cmd+K = 侧边栏插件搜索 → 捕获阶段拦截，postMessage 转交宿主聚焦搜索框。
  // 信封复用 wt-plugin 前缀但无 reqId，pluginAPI 桥会按 reqId 过滤、不受影响。
  document.addEventListener("keydown", function(e) {
    if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey &&
        (e.key === "k" || e.key === "K")) {
      e.preventDefault();
      window.parent.postMessage(
        { source: "wt-plugin", type: "wt-shortcut", key: "k" }, "*");
    }
  }, true);

  // pluginAPI：postMessage 请求桥（sandbox 隔离下与宿主通信的唯一通道）
  var reqSeq = 0;
  var pending = {};
  window.addEventListener("message", function(e) {
    var d = e.data;
    if (!d || d.source !== "wt-host" || !d.reqId) return;
    var p = pending[d.reqId];
    if (!p) return;
    delete pending[d.reqId];
    if (d.ok) { p.resolve(d.data); } else { p.reject(new Error(d.error || "宿主调用失败")); }
  });
  function callHost(action, args) {
    return new Promise(function(resolve, reject) {
      var reqId = ++reqSeq;
      pending[reqId] = { resolve: resolve, reject: reject };
      window.parent.postMessage(
        { source: "wt-plugin", reqId: reqId, action: action, args: args }, "*");
    });
  }

  window.pluginAPI = {
    call: function(pId, method, params) {
      return callHost("call", { pluginId: pId, method: method, params: params || {} });
    },
    get_plugin_config: function(pId) {
      return callHost("get_plugin_config", { pluginId: pId });
    },
    set_plugin_config: function(pId, config) {
      return callHost("set_plugin_config", { pluginId: pId, config: config });
    },
    open_url: function(url) {
      return callHost("open_url", { url: url });
    },
    open_folder_dialog: function(title) {
      return callHost("open_folder_dialog", { title: title || "选择目录" });
    },
    open_file_dialog: function(title, filters) {
      return callHost("open_file_dialog", { title: title || "选择文件", filters: filters });
    },
    write_file: function(path, content) {
      return callHost("write_file", { path: path, content: content });
    }
  };

  // WorkTools 工具（toast / 表单校验错误）
  var container = null;
  function getContainer() {
    if (!container || !document.body.contains(container)) {
      container = document.createElement('div');
      container.className = 'wt-toast-container';
      document.body.appendChild(container);
    }
    return container;
  }
  function showToast(type, message) {
    var el = document.createElement('div');
    el.className = 'wt-toast wt-toast--' + type;
    var icons = { success: '✓ ', error: '✗ ', info: 'ℹ ', warning: '⚠ ' };
    el.textContent = (icons[type] || '') + message;
    el.addEventListener('click', function() { el.remove(); });
    getContainer().appendChild(el);
    setTimeout(function() {
      if (el.parentNode) el.remove();
      if (container && container.children.length === 0) { container.remove(); container = null; }
    }, 3000);
  }
  window.WorkTools = {
    toast: {
      success: function(m) { showToast('success', m); },
      error: function(m)   { showToast('error', m); },
      info: function(m)    { showToast('info', m); },
      warning: function(m) { showToast('warning', m); }
    },
    FieldError: {
      show: function(inputEl, message) {
        this.clear(inputEl);
        inputEl.classList.add('wt-form-input--error');
        var err = document.createElement('div');
        err.className = 'wt-field-error';
        err.textContent = message;
        inputEl._wtErrorEl = err;
        var p = inputEl.parentNode;
        if (p) p.appendChild(err);
      },
      clear: function(inputEl) {
        inputEl.classList.remove('wt-form-input--error');
        var err = inputEl._wtErrorEl;
        if (err && err.parentNode) { err.parentNode.removeChild(err); }
        inputEl._wtErrorEl = null;
      },
      clearAll: function(formEl) {
        formEl.querySelectorAll('.wt-form-input--error').forEach(function(el) {
          el.classList.remove('wt-form-input--error');
        });
        formEl.querySelectorAll('.wt-field-error').forEach(function(el) {
          el.remove();
        });
      }
    }
  };
})();
"#;

#[derive(Debug)]
struct ServedAsset {
    mime: &'static str,
    body: Vec<u8>,
    is_html: bool,
}

fn mime_for(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".json") || lower.ends_with(".map") {
        "application/json"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".ico") {
        "image/x-icon"
    } else if lower.ends_with(".woff2") {
        "font/woff2"
    } else if lower.ends_with(".woff") {
        "font/woff"
    } else if lower.ends_with(".ttf") {
        "font/ttf"
    } else {
        "application/octet-stream"
    }
}

/// 在 HTML 末尾追加引导脚本与宿主样式标签。
/// 经典脚本在解析期执行、deferred module 脚本在其后，顺序正确；
/// 追加位置避开 head/doctype 边界情况。
fn inject_host_tags(html: &[u8]) -> Vec<u8> {
    let mut out = html.to_vec();
    out.extend_from_slice(BOOTSTRAP_TAG.as_bytes());
    out.extend_from_slice(HOST_CSS_TAG.as_bytes());
    out
}

/// 从指定插件根目录伺服请求路径（独立于全局路径便于测试）。
/// `plugins_base` 下按 manifest.id 解析插件目录（目录名可与 id 不一致）。
/// 返回 Err((状态码, 错误消息))。
fn serve_from(plugins_base: &Path, path: &str) -> Result<ServedAsset, (StatusCode, String)> {
    if path == BOOTSTRAP_PATH {
        return Ok(ServedAsset {
            mime: "application/javascript; charset=utf-8",
            body: BOOTSTRAP_JS.as_bytes().to_vec(),
            is_html: false,
        });
    }
    if path == HOST_PLUGIN_CSS_PATH {
        return Ok(ServedAsset {
            mime: "text/css; charset=utf-8",
            body: HOST_PLUGIN_CSS.as_bytes().to_vec(),
            is_html: false,
        });
    }

    let rel = path.trim_start_matches('/');
    let mut parts = rel.split('/');
    let plugin_id = parts.next().unwrap_or("");
    if !crate::commands::validate_plugin_id(plugin_id) {
        return Err((StatusCode::BAD_REQUEST, "非法插件 ID".to_string()));
    }
    // 仅允许 /{id}/assets/{asset}
    if parts.next() != Some("assets") {
        return Err((StatusCode::FORBIDDEN, "仅允许访问插件的 assets 目录".to_string()));
    }
    let asset_rel = parts.collect::<Vec<_>>().join("/");
    if asset_rel.is_empty() || asset_rel.contains("..") || asset_rel.contains('\\') {
        return Err((StatusCode::BAD_REQUEST, "非法资产路径".to_string()));
    }

    let assets_dir = find_plugin_assets_dir(plugins_base, plugin_id)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let target = assets_dir.join(&asset_rel);
    let canonical_assets = std::fs::canonicalize(&assets_dir)
        .map_err(|_| (StatusCode::NOT_FOUND, "插件 assets 目录不存在".to_string()))?;
    let canonical_target = std::fs::canonicalize(&target)
        .map_err(|_| (StatusCode::NOT_FOUND, format!("资产不存在: {asset_rel}")))?;
    if !canonical_target.starts_with(&canonical_assets) {
        return Err((StatusCode::FORBIDDEN, "资产路径越界".to_string()));
    }

    let raw = std::fs::read(&canonical_target)
        .map_err(|_| (StatusCode::NOT_FOUND, format!("资产读取失败: {asset_rel}")))?;
    let mime = mime_for(&asset_rel);
    let is_html = mime.starts_with("text/html");
    let body = if is_html {
        inject_host_tags(&raw)
    } else {
        raw
    };
    Ok(ServedAsset { mime, body, is_html })
}

fn error_response(status: StatusCode, msg: impl Into<String>) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(msg.into().into_bytes())
        .unwrap()
}

/// 按 manifest.id 解析插件的 assets 目录。
///
/// 安装目录名通常与插件 id 一致，但存在不一致的历史包（如目录 auth-plugin /
/// 插件 id auth）——前端只能感知插件 id，因此伺服时以 manifest.id 为准解析。
pub fn find_plugin_assets_dir(
    plugins_base: &Path,
    plugin_id: &str,
) -> Result<PathBuf, String> {
    // 1) 常规布局：目录名即插件 id；目录内有 manifest 时须 id 匹配，
    //    无 manifest 的目录视为兼容（遗留布局）
    let direct = plugins_base.join(plugin_id);
    if direct.join("assets").is_dir() {
        let matches = match fs::read_to_string(direct.join("manifest.json")) {
            Ok(content) => serde_json::from_str::<PluginManifest>(&content)
                .map(|m| m.id == plugin_id)
                .unwrap_or(false),
            Err(_) => true,
        };
        if matches {
            return Ok(direct.join("assets"));
        }
    }
    // 2) 扫描回退：按 manifest.id 匹配目录
    if let Ok(entries) = fs::read_dir(plugins_base) {
        for entry in entries.flatten() {
            let manifest_path = entry.path().join("manifest.json");
            let Ok(content) = fs::read_to_string(&manifest_path) else { continue };
            let Ok(manifest) = serde_json::from_str::<PluginManifest>(&content) else { continue };
            if manifest.id == plugin_id {
                let assets = entry.path().join("assets");
                if assets.is_dir() {
                    return Ok(assets);
                }
            }
        }
    }
    Err(format!("插件未安装: {plugin_id}"))
}

/// 协议入口：`register_uri_scheme_protocol("wtplugin", ...)` 的处理器
pub fn handle_plugin_request(request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let path = request.uri().path().to_string();
    let base = match crate::paths::plugins_dir() {
        Ok(p) => p,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("获取插件目录失败: {e}"),
            )
        }
    };
    match serve_from(&base, &path) {
        Ok(asset) => {
            let mut builder = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, asset.mime)
                .header(header::CACHE_CONTROL, "no-cache")
                // 插件帧被 sandbox 为不透明源（Origin: null），而 module script
                // 与 <link> 样式表按 CORS 模式请求 —— 必须放行，否则插件无法加载
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
            if asset.is_html {
                // 插件文档内容来源受控且已被 iframe sandbox 隔离为不透明源；
                // 这里仍给明确 CSP（同源 + 内联样式，供 React style 属性使用）
                builder = builder.header(
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:",
                );
            }
            builder.body(asset.body).unwrap()
        }
        Err((status, msg)) => error_response(status, msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn make_plugin(base: &Path, id: &str) {
        let dir = base.join(id).join("assets");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("index.html"),
            "<!doctype html><html><head><title>t</title></head><body><div id=app></div></body></html>",
        )
        .unwrap();
        fs::write(dir.join("main.js"), "console.log('hi')").unwrap();
        fs::write(dir.join("styles.css"), "body{}").unwrap();
        // 插件根目录下的非 assets 文件必须不可达
        fs::write(base.join(id).join("secret.txt"), "nope").unwrap();
    }

    #[test]
    fn serves_index_with_host_tags_appended() {
        let base = tempfile::tempdir().unwrap();
        make_plugin(base.path(), "demo");
        let r = serve_from(base.path(), "/demo/assets/index.html").unwrap();
        assert_eq!(r.mime, "text/html; charset=utf-8");
        assert!(r.is_html);
        let text = String::from_utf8(r.body).unwrap();
        assert!(text.starts_with("<!doctype html>"));
        assert!(text.contains(BOOTSTRAP_TAG));
        assert!(text.ends_with(HOST_CSS_TAG));
    }

    #[test]
    fn serves_bootstrap_js() {
        let base = tempfile::tempdir().unwrap();
        let r = serve_from(base.path(), "/__wt_bootstrap.js").unwrap();
        assert_eq!(r.mime, "application/javascript; charset=utf-8");
        let text = String::from_utf8(r.body).unwrap();
        assert!(text.contains("pluginAPI"));
        assert!(text.contains("WorkTools"));
    }

    #[test]
    fn serves_host_css() {
        let base = tempfile::tempdir().unwrap();
        let r = serve_from(base.path(), "/__wt_host.css").unwrap();
        assert_eq!(r.mime, "text/css; charset=utf-8");
        let text = String::from_utf8(r.body).unwrap();
        // 令牌与组件体系都在
        assert!(text.contains("--accent"));
        assert!(text.contains(".wt-btn"));
    }

    #[test]
    fn rejects_traversal_and_escape() {
        let base = tempfile::tempdir().unwrap();
        make_plugin(base.path(), "demo");
        // 客户端归一化后的 .. 段
        assert!(serve_from(base.path(), "/demo/assets/../secret.txt").is_err());
        // 显式 ..
        assert!(serve_from(base.path(), "/demo/assets/x/../../secret.txt").is_err());
        // 反斜杠
        assert!(serve_from(base.path(), "/demo/assets/..\\secret.txt").is_err());
    }

    #[test]
    fn rejects_non_assets_scope() {
        let base = tempfile::tempdir().unwrap();
        make_plugin(base.path(), "demo");
        // 插件根目录下的文件不在 assets 白名单内
        assert!(serve_from(base.path(), "/demo/secret.txt").is_err());
        let err = serve_from(base.path(), "/demo/secret.txt").unwrap_err();
        assert_eq!(err.0, StatusCode::FORBIDDEN);
    }

    #[test]
    fn rejects_invalid_plugin_id() {
        let base = tempfile::tempdir().unwrap();
        let err = serve_from(base.path(), "../assets/index.html").unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
        let err = serve_from(base.path(), "/UPPER/assets/index.html").unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn missing_plugin_or_asset_is_not_found() {
        let base = tempfile::tempdir().unwrap();
        let err = serve_from(base.path(), "/ghost/assets/index.html").unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);
        make_plugin(base.path(), "demo");
        let err = serve_from(base.path(), "/demo/assets/nope.js").unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);
    }

    #[test]
    fn resolves_dir_name_mismatch_via_manifest_id() {
        // 安装目录名与插件 id 不一致（auth-plugin ↔ auth）：
        // 以 manifest.id 为权威解析，目录名路径不可达
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("auth-plugin");
        fs::create_dir_all(dir.join("assets")).unwrap();
        fs::write(
            dir.join("manifest.json"),
            r#"{"id":"auth","name":"双因素验证","description":"TOTP 双因素认证","version":"1.0.0","files":{},"assets":{"entry":"index.html"}}"#,
        )
        .unwrap();
        fs::write(dir.join("assets").join("index.html"), "<html></html>").unwrap();

        let r = serve_from(base.path(), "/auth/assets/index.html").unwrap();
        assert_eq!(r.mime, "text/html; charset=utf-8");
        let err = serve_from(base.path(), "/auth-plugin/assets/index.html").unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);
    }

    #[test]
    fn serves_nested_chunk_paths() {
        // vite 代码分割产物位于 assets/chunks/ 下（redis/k8s 前端配置），
        // 协议必须能伺服嵌套路径，否则动态 import 的插件加载失败
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("demo").join("assets").join("chunks");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("util.js"), "export {}").unwrap();

        let r = serve_from(base.path(), "/demo/assets/chunks/util.js").unwrap();
        assert_eq!(r.mime, "application/javascript; charset=utf-8");
    }

    #[test]
    fn serves_js_css_mime() {
        let base = tempfile::tempdir().unwrap();
        make_plugin(base.path(), "demo");
        let r = serve_from(base.path(), "/demo/assets/main.js").unwrap();
        assert_eq!(r.mime, "application/javascript; charset=utf-8");
        assert!(!r.is_html);
        let r = serve_from(base.path(), "/demo/assets/styles.css").unwrap();
        assert_eq!(r.mime, "text/css; charset=utf-8");
    }
}
