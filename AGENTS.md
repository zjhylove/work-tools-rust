# Repository Guidelines（仓库指南）

## 项目概述（Project Overview）

Work Tools Platform — 基于 **Tauri 2.x + Rust** 的可扩展桌面工具箱，采用**动态库插件架构**。插件编译为 `cdylib`，通过 `libloading` 在进程内加载；每个插件的前端渲染在 `iframe srcDoc` 中，通过注入的 `window.pluginAPI` 桥接与宿主通信。前端为 React 19 + TypeScript + Vite，持久化用 JSON 文件（无数据库）。

## 架构与数据流（Architecture & Data Flow）

**插件加载链**（`tauri-app/src-tauri/src/plugin_manager.rs`）：`Library::new(lib_path)` → `get(b"plugin_create")` 符号 → `*mut Box<dyn Plugin>` → `Box::from_raw` → `init()` → 插入 `AsyncRwLock<HashMap<id, PluginEntry>>`。重活一律在锁外做（短读锁内只克隆 `Arc`，然后无锁工作）。

```
iframe JS → window.pluginAPI.call(pluginId, method, params)
  → Tauri command call_plugin_method (commands.rs)
  → PluginManager::call_plugin_method  (spawn_blocking + 30s 超时)
  → Plugin::handle_call(method, params) -> Result<Value, Box<dyn Error + Send + Sync>>
```

**前端渲染**（`tauri-app/src/components/PluginPlaceholder.tsx`）：通过 `read_plugin_asset` 读取 `index.html`/`main.js`/`styles.css`，先内联设计令牌与 styles.css（由 `plugin_assets.rs` 以 `include_str!` 嵌入，令牌在层叠中优先级最高），注入 `window.WorkTools`（toast/FieldError），iframe load 时注入 `window.pluginAPI`。

**关键不变量** — 违反任何一条都会破坏应用：
- `Plugin: Send + Sync` trait bound（`shared/plugin-api/src/lib.rs`）；插件 crate 必须是 `crate-type = ["cdylib"]`，且导出 `#[no_mangle] pub extern "C" fn plugin_create() -> *mut Box<dyn Plugin>`（双重 Box + `Box::leak`；宿主用 `Box::from_raw` 回收）。
- 宿主 crate 保持 `["cdylib", "rlib"]`；`main.rs` 中的 `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` 不可删除。
- **Windows DLL 规则**：运行时绝不全量重载插件 — 只用增量 `load_plugin_by_dir`；卸载顺序强制：① `unload_plugin`（释放文件锁）→ ② `remove_dir_with_retry` → ③ 注册表注销。
- `"plugins-ready"` 事件名 + 300 ms 窗口显示延迟在 Rust（`lib.rs`）与 TS（`App.tsx`）两侧各有一份 — 必须一起改。
- 插件设计令牌由 `plugin_assets.rs` 以 `include_str!` 直接嵌入 `tokens.css`/`plugin-ui.css`（单一来源，无手工副本）— 改动后需重建宿主 exe 才对插件生效。
- 全部原子写入：临时文件 + rename（`plugin_registry.rs`、`storage.rs`）；插件 ID 必须通过 `validate_plugin_id`（小写/数字/连字符）。
- 安全：`PluginPackage::install` 的 ZIP-Slip 防护、`path_safety::sandbox_check` 把 `write_file` 限制在 `~/.worktools/` 内、`read_plugin_asset` 拒绝 `..` + canonicalize 包含性校验、`open_url` 白名单 `http|https|mailto`。

**日志**（`logger.rs`）：3 层 `tracing_subscriber::registry()` — stdout（ANSI）+ 非阻塞按日滚动文件（`~/.worktools/logs/`）+ `LogRingLayer` 写入 `LOG_RING`（1000 条上限的 `VecDeque`）。`get_logs` 读环形缓冲（`iter().rev().filter().take(100)`）。`winit`/`tao` 过滤到 ERROR。

**主题**：CSS 变量令牌在 `tokens.css`（`:root` + `[data-theme="dark"]`）；`App.tsx` 持久化到 localStorage，设置 `<html data-theme>`，`postMessage({type:"theme"})` 通知 iframe，并调用 `set_window_theme` 同步原生标题栏。

## 关键目录（Key Directories）

| 目录 | 用途 |
|---|---|
| `tauri-app/src/` | React 宿主前端（App、PluginPlaceholder、PluginStore、LogViewer、ErrorBoundary） |
| `tauri-app/src-tauri/src/` | Rust 宿主：lib.rs、commands.rs（18 个 Tauri 命令）、plugin_manager.rs、plugin_package.rs、plugin_registry.rs、logger.rs、config.rs、paths.rs、path_safety.rs、tray.rs |
| `shared/plugin-api/` | `Plugin` trait、`PluginStorage`、`crypto`（AES-256-GCM）、`utils` |
| `shared/types/` | 共享结构 `PluginInfo` |
| `plugins/<name>/` | 13 个插件 crate（`api-doc, auth-plugin, cron-tools, crypto-tools, db-doc, db-router, json-tools, k8s-forward, object-storage, password-manager, redis-client, text-diff, timestamp-converter`），各自含 `Cargo.toml` + `manifest.json` + `src/` + `frontend/` |
| `plugins/<name>/assets/` | 插件前端的**构建产物**（已 gitignore — 不要提交） |
| `scripts/` | `build-plugins.{sh,ps1}`（自动发现打包器）、`check-env.{sh,ps1}`、构建文档 |
| `docs/` | architecture、plugin-development、contributing、release-process、各插件文档 |

**运行时数据**：`~/.worktools/{plugins, config, logs, history}` — 注册表在 `~/.worktools/config/installed-plugins.json`，插件数据在 `~/.worktools/history/plugins/<id>.json`（见 `paths.rs`）。

## 开发命令（Development Commands）

```bash
# 开发（前端 :1420，严格端口；设置 TAURI_DEV_HOST 时 HMR :1421）
cd tauri-app && npm run tauri dev

# Rust 检查 — 开发期首选 check 而非 build
cargo check                                 # 整个 workspace（15 个成员）
cargo check -p db-router                    # 单个 crate
cargo fmt && cargo clippy                   # CI 门槛：clippy -- -D warnings && fmt --check

# 测试（见 Testing & QA）
cargo test                                  # 全部
cargo test -p worktools-plugin-api -- crypto
cargo test -p db-router -- test_execute     # 按测试名过滤

# TypeScript 检查
cd tauri-app && npx tsc --noEmit

# 构建
cd tauri-app && npm run tauri build          # 应用（vite → tauri-app/dist）
cargo build --release -p password-manager    # 插件 cdylib → target/release/
cd plugins/text-diff/frontend && npm run build  # 插件前端 → ../assets/
bash scripts/build-plugins.sh                # 全部打包：<id>-<platform>.wtplugin.zip
```

## 代码约定与常见模式（Code Conventions & Common Patterns）

**错误处理** — 实际验证过的约定（⚠ `docs/` 提到的 `PluginError`/`method_error!`/`param_error!` 在代码中**不存在**）：
- 插件：`Result<Value, Box<dyn std::error::Error + Send + Sync>>`，用 `anyhow::anyhow!("...")` / `anyhow::bail!`；参数提取模式：`params.get("x").and_then(|v| v.as_str()).ok_or_else(|| anyhow!("missing x"))?`
- 宿主：`anyhow::Result` + `.context()`；Tauri 命令返回 `Result<T, String>`，用 `.map_err(|e| e.to_string())`；用 `.inspect_err(...)` 做副作用日志。

**异步/状态**：命令中所有阻塞 I/O 包在 `tokio::task::spawn_blocking`；超时用 `tokio::time::timeout`；单一托管状态 `app.manage(Arc<PluginManager>)`，提取为 `State<'_, PluginManagerState>`；插件表用 `tokio::sync::RwLock`，每实例用 `parking_lot::RwLock`；全局量是 `static` + `LazyLock`/const-init Mutex（`LOG_RING`、`BASE_DIR`）。

**命名**：Rust 模块/函数 snake_case；Tauri 命令参数自动映射 camelCase JS → snake_case Rust（`pluginId` → `plugin_id`）；React 组件 PascalCase `.tsx`；插件 `handle_call` 方法名为 snake_case 字符串（`"list_passwords"`）。

**新插件清单**：`Cargo.toml` 用 `crate-type = ["cdylib"]` + 依赖 `worktools-plugin-api`（path）、`serde`、`serde_json`、`anyhow`、`tracing` → 实现 `Plugin` trait → `plugin_create` 导出 → `manifest.json`（`id/name/description/version/icon/files.{macos,linux,windows}/assets.entry`）→ `frontend/`（Vite 配置输出到 `../assets/`，产出 `index.html`/`main.js`/`styles.css`，`base: "./"`）。构建脚本自动发现 — 无需改脚本。

**前端 UI 规则**（约定强制，见 `docs/contributing.md`）：
- 所有颜色用 `var(--xxx)` 设计令牌 — 禁止硬编码 hex/rgba（会破坏暗色主题）。
- 反馈：`WorkTools.toast.success/.error/.info/.warning` — 禁止 `alert()`/`confirm()` 或自制 toast。
- 表单：`.wt-form-*` 类，失焦逐字段校验，用 `WorkTools.FieldError.show(inputEl, msg)`。
- 模态框：`.wt-modal-*`；按钮：`.wt-btn--primary/--secondary/--danger/--ghost`；异步按钮加 `.wt-spinner` + disabled；空状态 `.wt-empty-state`。
- 不可逆操作必须用 `.wt-modal-*` 确认弹窗。
- 插件前端**没有 Tauri API** — 一切通过注入的 `window.pluginAPI` / `window.WorkTools`。

**日志**：`tracing::info!(plugin_id = %id, "...")` 带结构化字段（`%` Display、`?` Debug）；仅在 tracing 本身可能不可用时才用 `eprintln!`。

## 重要文件（Important Files）

| 文件 | 职责 |
|---|---|
| `tauri-app/src-tauri/src/main.rs` | 二进制入口 → `work_tools_lib::run()` |
| `tauri-app/src-tauri/src/lib.rs` | `run()`：日志初始化、Tauri builder、插件管理器、托盘、`generate_handler![17 commands]` |
| `tauri-app/src-tauri/src/plugin_manager.rs` | libloading 加载/卸载/调用生命周期 |
| `tauri-app/src-tauri/src/commands.rs` | 全部 `#[tauri::command]` + `validate_plugin_id` |
| `tauri-app/src-tauri/src/plugin_package.rs` | `.wtplugin.zip` 解析/安装（manifest 结构、ZIP-Slip 防护） |
| `shared/plugin-api/src/lib.rs` | `Plugin` trait + `plugin_create` 签名契约 |
| `tauri-app/src/App.tsx` | 宿主外壳：主题、LRU 插件面板（最多缓存 5 个）、plugins-ready 监听 |
| `tauri-app/src/components/PluginPlaceholder.tsx` | iframe srcdoc 组装、设计令牌内联、`window.pluginAPI` |
| `tauri-app/src/styles/tokens.css` | 设计令牌（浅色 `:root` + 暗色 `[data-theme="dark"]`） |
| `tauri-app/src-tauri/tauri.conf.json` | identifier `com.zj.worktools`、devUrl :1420、透明标题栏、窗口启动隐藏 |
| `tauri-app/src-tauri/capabilities/default.json` | Tauri 权限白名单 |
| `.github/workflows/build.yml` | CI：tag `v*` → 3 平台矩阵 + Release |

## 运行时/工具链偏好（Runtime/Tooling Preferences）

- **包管理器：npm**（lockfile 已提交：`tauri-app/package-lock.json` + 每个 `plugins/*/frontend/`）。不用 pnpm/yarn/bun。CI 固定 **Node 22**。
- **Rust**：edition 2021、resolver 2、无 `rust-toolchain` 文件、无 `rustfmt.toml`/`clippy.toml`（默认配置；门槛为 `cargo clippy -- -D warnings` + `cargo fmt --check`）。无 `[workspace.dependencies]` — 各 crate 自行锁版本；共享 crate 用 **path 依赖**。
- **版本分裂（有意为之）**：tauri-app 用 Vite 6 / TS 5.6 / `@tauri-apps/api ^2`；插件前端用 Vite 5 / TS 5.6 / React 19，不带 Tauri API。不要"统一"它们。
- CI 矩阵：macOS ARM（`macos-arm`/dmg）、Windows x64（msi）、Linux x64（deb）— ⚠ 旧文档中 macOS universal/Intel 构建的说法已过时。
- Windows 开发：需要 WebView2 + MSVC（`scripts/check-env.ps1` 会校验）；Linux 需要 `libwebkit2gtk-4.1-dev` 等。

## 测试与质量（Testing & QA）

- **框架：仅 cargo 内置**（`#[test]`；`tauri-app/src-tauri` 用 `#[tokio::test]`）。无 mockall/覆盖率工具；dev-deps 只有 `tempfile`。
- 插件统一模式：各 `lib.rs` 末尾 `#[cfg(test)] mod tests { use super::*; ... }`，前两个测试固定为 `test_plugin_info` 和 `test_unknown_method_returns_error`，然后是纯函数单测。最重的套件：`shared/plugin-api/src/crypto.rs`（AES 旧格式迁移向量）。`redis-client` 的测试放在独立 `src/tests.rs`，需要**真实 Redis**（环境变量 `REDIS_TEST_HOST/PORT/PASSWORD/DB`）— 因此 CI 运行：
  ```bash
  cargo test --workspace --exclude redis-client
  ```
- 宿主侧测试夹具：`plugin_package.rs` 的 `make_test_zip()` 在 `tempfile::TempDir` 上构造最小合法插件 ZIP。
- **前端**：无 vitest/jest。存在 Playwright e2e（`tauri-app/e2e/smoke.spec.ts`、`playwright.config.ts`，chromium 对 :1420），但既未接入 npm scripts 也未接入 CI — 手动在 dev server 运行时 `npx playwright test`。
- 发布门槛（见 `docs/release-process.md`）：`cargo test`、`cargo clippy -- -D warnings`、`cargo fmt --check`、`npx tsc --noEmit`，然后推 tag `v*`。

## 已知坑（文档 vs 代码漂移）

- 文档描述的 `PluginError`/`method_error!`/`param_error!` — 源码中不存在；用上面的 `anyhow`/`Box<dyn Error>` 约定。
- 前端入口是 `tauri-app/src/main-react.tsx`（不是 `main.tsx`）。
- `plugins/*/assets/` 和 `src-tauri/capabilities/` 是生成物/已 gitignore — 不要手改不存在的已提交副本；直接构建生成。
- `tauri-app/scripts/build-plugins.js` 是遗留的 CSS 复制脚本，已被根目录 `scripts/build-plugins.{sh,ps1}` 取代。
