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
//!    插件文档的 CSP 由本协议响应头单独控制；
//! 3. index.html 被改写为**全内联自包含文档**（styles.css / main.js /
//!    引导脚本 / 宿主样式全部内联，零子资源请求）：部分 WebKit（macOS
//!    自定义协议 iframe）按跨源/不安全请求拦截同 scheme 子资源
//!    （wry#1778、tauri#12767、tauri#3543），外链形态在那些版本上静默
//!    失败——白屏或丢样式且无任何日志；内联后无请求可拦。Windows/
//!    Linux/Android 与 macOS 共用同一文档形态，前端无需平台特判。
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

/// wt-* 组件体系与设计令牌的正本仍在前端目录（宿主 UI 与插件共用），
/// 编译期内嵌进协议响应，保持单一来源。
const HOST_PLUGIN_CSS: &str = concat!(
    include_str!("../../src/styles/plugin-ui.css"),
    "\n",
    include_str!("../../src/styles/tokens.css"),
);

/// 引导脚本：先于插件 module 脚本执行（body 末尾经典脚本先于 deferred
/// module script），提供 pluginAPI postMessage 桥 / WorkTools 工具 / 主题。
/// 正本在前端目录（宿主 UI 不直接引用，插件文档经 include_str! 内联，
/// 保持单一来源）。
const BOOTSTRAP_JS: &str = include_str!("../../src/styles/bootstrap.js");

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

/// 从 `needle_at`（needle 首字符下标）向左找最近的 `open_marker` 起点、
/// 向右找最近的 `end_marker` 结束（含标记自身），返回完整标签范围。
fn tag_range_around(
    text: &str,
    needle_at: usize,
    open_marker: &str,
    end_marker: &str,
) -> Option<(usize, usize)> {
    let start = text[..needle_at].rfind(open_marker)?;
    let end = text[needle_at..].find(end_marker)? + needle_at + end_marker.len();
    Some((start, end))
}

/// 把 vite 产物的 index.html 改写为**全内联自包含文档**：
/// - `<link ... styles.css ...>` → `<style>`（styles.css 缺失则整标签移除）
/// - `<script ... src=...main.js ...></script>` → `<script type="module">` 内联
///   （`</script>` 转义为 `<\/script>`，字符串字面量/模板字面量中语义等价）
/// - `<link rel="modulepreload">` 移除（无外链 chunk 后无意义）
/// - 文档末尾追加内联引导脚本与宿主样式（替代原先的外链标签）
///
/// 缺失文件优雅降级（纯静态插件如 hrms-kit 无 main.js/styles.css）：
/// 仅内联引导脚本与宿主样式。改写失败（标签形态不在预期）时保留原标签，
/// 文档退化为外链形态——WebKit/WebView2 仍可加载，仅旧版 macOS WebKit
/// 会回到子资源拦截问题。
fn inline_plugin_document(html: &[u8], assets_dir: &Path) -> Vec<u8> {
    let text = String::from_utf8_lossy(html).into_owned();
    // (start, end, 替换文本)；先收集全部范围再右→左应用，避免位移
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    // 1) 样式表 link（styles.css）
    let mut cursor = 0usize;
    while let Some(off) = text[cursor..].find("styles.css") {
        let needle_at = cursor + off;
        match tag_range_around(&text, needle_at, "<link", ">") {
            Some((s, e)) => {
                let css = fs::read_to_string(assets_dir.join("styles.css")).unwrap_or_default();
                edits.push((s, e, format!("<style>{css}</style>")));
                cursor = e;
            }
            None => {
                cursor = needle_at + "styles.css".len();
            }
        }
    }

    // 2) modulepreload link（无外链 chunk 后无意义）
    let mut cursor = 0usize;
    while let Some(off) = text[cursor..].find("modulepreload") {
        let needle_at = cursor + off;
        match tag_range_around(&text, needle_at, "<link", ">") {
            Some((s, e)) => {
                edits.push((s, e, String::new()));
                cursor = e;
            }
            None => {
                cursor = needle_at + "modulepreload".len();
            }
        }
    }

    // 3) main.js module script
    let mut cursor = 0usize;
    while let Some(off) = text[cursor..].find("main.js") {
        let needle_at = cursor + off;
        match tag_range_around(&text, needle_at, "<script", "</script>") {
            Some((s, e)) => {
                let js = fs::read_to_string(assets_dir.join("main.js")).unwrap_or_default();
                let js = js.replace("</script>", "<\\/script>");
                edits.push((s, e, format!("<script type=\"module\">{js}</script>")));
                cursor = e;
            }
            None => {
                cursor = needle_at + "main.js".len();
            }
        }
    }

    // 4) 右→左应用替换
    edits.sort_by_key(|(s, _, _)| std::cmp::Reverse(*s));
    let mut out = text;
    for (s, e, rep) in edits {
        out.replace_range(s..e, &rep);
    }

    // 5) 追加内联引导脚本（经典脚本，解析期执行，先于 deferred module）
    //    与宿主样式（层叠顺序保持原语义：插件样式在前、宿主样式在后）
    out.push_str("<script>");
    out.push_str(BOOTSTRAP_JS);
    out.push_str("</script><style>");
    out.push_str(HOST_PLUGIN_CSS);
    out.push_str("</style>");
    out.into_bytes()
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
        return Err((
            StatusCode::FORBIDDEN,
            "仅允许访问插件的 assets 目录".to_string(),
        ));
    }
    let asset_rel = parts.collect::<Vec<_>>().join("/");
    if asset_rel.is_empty() || asset_rel.contains("..") || asset_rel.contains('\\') {
        return Err((StatusCode::BAD_REQUEST, "非法资产路径".to_string()));
    }

    let assets_dir =
        find_plugin_assets_dir(plugins_base, plugin_id).map_err(|e| (StatusCode::NOT_FOUND, e))?;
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
        inline_plugin_document(&raw, &assets_dir)
    } else {
        raw
    };
    Ok(ServedAsset {
        mime,
        body,
        is_html,
    })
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
pub fn find_plugin_assets_dir(plugins_base: &Path, plugin_id: &str) -> Result<PathBuf, String> {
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
            let Ok(content) = fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str::<PluginManifest>(&content) else {
                continue;
            };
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
                // 插件文档内容受控且已被 iframe sandbox 隔离为不透明源；
                // 文档为全内联形态（见 inline_plugin_document），script-src
                // 必须放行内联。此 CSP 只作用于插件 iframe 文档，
                // 宿主窗口 CSP（tauri.conf.json）不受影响。
                builder = builder.header(
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:",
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

    /// vite 产物形态的 index.html（外链 module 脚本 + 样式表 + modulepreload）
    fn make_vite_plugin(base: &Path, id: &str, main_js: &str) {
        let dir = base.join(id).join("assets");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("index.html"),
            "<!doctype html><html><head><link rel=\"modulepreload\" href=\"./vendor.js\">\
             <link rel=\"stylesheet\" crossorigin href=\"./styles.css\">\
             </head><body><div id=app></div>\
             <script type=\"module\" crossorigin src=\"./main.js\"></script></body></html>",
        )
        .unwrap();
        fs::write(dir.join("main.js"), main_js).unwrap();
        fs::write(dir.join("styles.css"), "body{}").unwrap();
    }

    #[test]
    fn serves_index_as_self_contained_inline_document() {
        let base = tempfile::tempdir().unwrap();
        make_plugin(base.path(), "demo");
        let r = serve_from(base.path(), "/demo/assets/index.html").unwrap();
        assert_eq!(r.mime, "text/html; charset=utf-8");
        assert!(r.is_html);
        let text = String::from_utf8(r.body).unwrap();
        assert!(text.starts_with("<!doctype html>"));
        // 引导脚本与宿主样式内联，且不再有协议根外链
        assert!(text.contains("<script>"));
        assert!(text.contains("pluginAPI"));
        assert!(text.contains("<style>"));
        assert!(!text.contains("/__wt_bootstrap.js"));
        assert!(!text.contains("/__wt_host.css"));
    }

    #[test]
    fn inlines_vite_module_script_and_stylesheet() {
        let base = tempfile::tempdir().unwrap();
        make_vite_plugin(base.path(), "demo", "console.log('hi')");
        let r = serve_from(base.path(), "/demo/assets/index.html").unwrap();
        let text = String::from_utf8(r.body).unwrap();
        // 外链标签消失，内容内联；modulepreload 移除
        assert!(text.contains("<script type=\"module\">console.log('hi')</script>"));
        assert!(text.contains("<style>body{}</style>"));
        assert!(!text.contains("modulepreload"));
        assert!(!text.contains("src=\"./main.js\""));
        assert!(!text.contains("href=\"./styles.css\""));
        // 内联 module 在 body 末尾、引导脚本在最后（deferred module 仍后于经典脚本执行）
        let module_pos = text.find("<script type=\"module\">").unwrap();
        let boot_pos = text.find("<script>").unwrap();
        assert!(module_pos < boot_pos);
    }

    #[test]
    fn escapes_closing_script_tag_in_inlined_js() {
        let base = tempfile::tempdir().unwrap();
        make_vite_plugin(base.path(), "demo", "console.log(\"</script>\")");
        let r = serve_from(base.path(), "/demo/assets/index.html").unwrap();
        let text = String::from_utf8(r.body).unwrap();
        assert!(text.contains("<\\/script>"));
        // 内联 module 的收尾标签只允许出现一次
        assert_eq!(text.matches("</script>").count(), 2); // bootstrap + module 收尾
    }

    #[test]
    fn static_only_plugin_still_gets_bootstrap_and_host_css() {
        // hrms-kit 形态：无 main.js / styles.css，index.html 为手写内联样式
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("static").join("assets");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("index.html"),
            "<!doctype html><html><body>ok</body></html>",
        )
        .unwrap();
        let r = serve_from(base.path(), "/static/assets/index.html").unwrap();
        let text = String::from_utf8(r.body).unwrap();
        assert!(text.contains("pluginAPI"));
        assert!(text.contains("--accent"));
        assert!(!text.contains("<script type=\"module\">"));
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
