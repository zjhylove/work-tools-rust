# HTTP 客户端（http-client）

> API 调试工具：发送请求、鉴权助手（Basic/Bearer）、响应查看与请求历史

## 功能特性

- 在插件后端进程内发送 HTTP 请求（reqwest），**天然绕过 iframe 跨域限制**——
  这是插件架构（不透明源 iframe）下发请求的唯一通道，纯前端插件做不到
- 方法支持 GET/POST/PUT/DELETE/PATCH/HEAD/OPTIONS，请求头 KV 编辑、请求体原样发送
- 鉴权助手：Basic（Base64 RFC 7617）/ Bearer Token，由后端拼 Authorization 头
- 响应卡：状态胶囊（2xx 绿/3xx 黄/4xx+ 红）、耗时、大小、响应头清单、JSON 自动格式化
- 请求历史：PluginStorage 持久化最近 50 条，点击回填、单条删除（确认弹窗）、一键清空
- 响应体超 2MB 截断保护（分块读取，超限即停不等全量下载）

## 使用方法

1. 选择方法、输入 URL（必须 http/https 开头），可选添加请求头
2. 「鉴权」行选 Basic（填用户名/密码）或 Bearer Token（填 token）
3. 「请求体」tab 填写内容；如需 JSON 请自行添加 `Content-Type: application/json` 头
4. 点「发送」（或 URL 输入框回车），响应区查看结果；请求自动记入左侧历史
5. 点击历史条目回填方法与 URL；删除/清空需在确认弹窗中二次确认

## 技术实现

### 后端（Rust）

- **模块结构**：`lib.rs`（入口）+ `http.rs`（请求发送）+ `history.rs`（历史存储）
- **异步桥接**：`handle_call` 是同步桥，内部用 `worktools_plugin_api::runtime::shared()`
  共享 tokio 运行时 `block_on` 驱动 reqwest（进程内单例，不自建 worker 线程）
- **超时**：默认 30s，可传 `timeout_ms`（1 ~ 300000 钳制）
- **handle_call 方法列表**：

| 方法 | 参数 | 返回值 |
|---|---|---|
| `send_request` | `method, url, headers[{key,value}], body?, auth?, timeout_ms?` | `{ response: { status, status_text, headers, body, body_truncated, duration_ms, size_bytes }, history: [...] }` |
| `list_history` | 无 | `[HistoryEntry]`（队首最新） |
| `delete_history` | `id` | `[HistoryEntry]` |
| `clear_history` | 无 | `[]` |

- **auth 反序列化**：`{ "type": "basic", username, password }` 或 `{ "type": "bearer", token }`
  （serde tag，snake_case）
- **历史条目**：`{ id, method, url, status, duration_ms, created_at }`，
  id 为毫秒时间戳+纳秒后缀；列表操作抽成纯函数（`push_entry`/`remove_entry`）便于单测
- **数据存储**：`PluginStorage("http-client", "http-client.json")`，原子写入，保留最近 50 条
- **依赖库**：`reqwest 0.12`（gzip，与 k8s-forward 同版本）、`tokio 1.0`、`base64 0.22`、
  `serde`/`serde_json`、`anyhow`、`tracing`

### 前端（React + TypeScript）

- **组件结构**：单组件 `App.tsx`（请求栏/鉴权行/tabs/响应卡/历史侧栏/确认弹窗）
- **pluginAPI.call 调用列表**：`send_request`（响应与最新历史一次带回）、
  `list_history`（挂载时）、`delete_history`、`clear_history`
- **规范落地**：全 `var(--xxx)` 令牌、`wt-btn`/`wt-form-input`/`wt-modal` 组件体系、
  URL 校验走 `WorkTools.FieldError`（失焦触发）、结果走 `WorkTools.toast`、
  删除/清空走确认弹窗；自定义宽度规则加 `.app` 前缀（见下方已知坑）

### CSS 特异性坑（重要）

宿主在插件 index.html 末尾注入 `__wt_host.css`（内嵌 `.wt-form-input { width: 100% }`），
后于插件样式加载。对 `wt-form-input` 元素的自定义宽度**必须加 `.app` 祖先前缀**
（如 `.app .method-select { width: 110px }`），否则控件被拉满整行、同行控件挤出可视区
（功能不受影响，DOM 断言发现不了，只有截图能发现）。

## 测试

- **单元测试**：`cargo test -p http-client`（9 个）——本地 mock server 全链路
  （方法行/头/Basic 值/请求体到达服务端）、非法方法/空 URL/ftp 协议拒绝、历史增删截断
- **功能链路**：`node scripts/plugin-functest.mjs` 自动覆盖——函数链（本地 mock 断言
  线上报文）+ **GUI 场景**（CDP 驱动真实控件发送、DOM 断言、亮/暗双主题截图到
  `target/functest-shots/`）；未安装时自动部署、测后卸载并恢复注册表与历史文件
- **FFI 契约**：`plugin_api_version` = 2、`plugin_create` 导出（宿主加载校验点）

## 开发与调试

```bash
# Rust 后端
cargo check -p http-client
cargo test -p http-client

# 前端
cd plugins/http-client/frontend && npm run dev

# 完整构建 + 打包
cd plugins/http-client/frontend && npm run build
cargo build --release -p http-client
# 然后用 scripts/build-plugins.sh 一键打包（自动发现）
```

## 已知限制

- 仅支持 http/https 协议，不支持 WebSocket/FTP
- 响应体超过 2MB 截断（`body_truncated` 标记），`size_bytes` 为截断后大小
- 请求历史只记方法/URL/状态/耗时，不记请求头与请求体（点击历史仅回填方法与 URL）
- 不支持请求取消（超时兜底）、环境变量、cURL 导入、文件上传（v1 范围）
- 交互式流式场景（SSE/WebSocket）不适用——桥接为同步请求-响应模型
