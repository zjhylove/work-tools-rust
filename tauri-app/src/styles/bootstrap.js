// 插件引导脚本（单一来源）。
// - Windows/Linux/macOS 协议伺服路径：plugin_assets.rs include_str! 后注入 HTML 末尾
//   或经 /__wt_bootstrap.js 伺服；
// - macOS srcDoc 回退路径：PluginPlaceholder.tsx 以 ?raw 内联进 srcDoc。
// 提供pluginAPI postMessage 桥 / WorkTools 工具 / 主题（先于插件 module 脚本执行）。
(function() {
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
      return callHost("set_plugin_config", {
        pluginId: pId,
        config: config
      });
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
