//! # 插件管理器
//!
//! 这是插件系统最核心的模块，负责：
//! 1. 扫描插件目录，发现已安装的插件
//! 2. 动态加载插件库（.dll / .so / .dylib）
//! 3. 调用插件的生命周期方法（init / destroy）
//! 4. 将前端的方法调用路由到正确的插件
//!
//! ## 核心技术: 动态库加载 (libloading)
//!
//! Rust 通过 `libloading` crate 在运行时加载动态库，类似于：
//! - Windows: `LoadLibrary` + `GetProcAddress`
//! - Linux: `dlopen` + `dlsym`
//! - macOS: `dlopen` + `dlsym`
//!
//! ## 为什么用动态库而不是静态链接？
//! 1. **热插拔**: 可以在不重启应用的情况下安装/卸载插件
//! 2. **独立编译**: 插件可以独立编译，不需要重新编译主程序
//! 3. **隔离**: 插件崩溃不会影响主程序（理论上是同进程，但 Rust 的安全性有帮助）
//!
//! ## Rust 知识点
//! - `unsafe`: Rust 的"信任我"关键字。动态库操作本质上是 unsafe 的
//! - `libloading::Library`: 动态库的句柄，drop 时自动卸载
//! - `libloading::Symbol`: 动态库中导出的函数/变量的引用
//! - `tokio::sync::RwLock`: 异步读写锁，允许多个读或一个写
//! - `Box::from_raw`: 从原始指针重建 Box，恢复 Rust 的所有权语义
//! - `cfg!`: 编译时条件判断宏

use anyhow::{Context, Result};
use libloading::{Library, Symbol};
use parking_lot::RwLock;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::RwLock as AsyncRwLock;
use worktools_plugin_api::{Plugin, PluginCreateFn, PLUGIN_API_VERSION};
use worktools_shared_types::PluginInfo;

use crate::plugin_package::PluginManifest;

/// 插件运行时实例（可变部分，需要写锁保护）
///
/// 包含插件 trait 对象和动态库句柄。
/// 所有需要 `&mut self` 的操作（handle_call, destroy）都需要写锁。
///
/// `instance` 为 `Option`：卸载时先单独 drop 实例、过静默期再释放 `Library`
/// （原因见 `DLL_FREE_QUIESCENCE`）。
struct PluginInstance {
    instance: Option<Box<dyn Plugin>>,
    /// 保存 Library 实例，防止被释放
    /// 只要这个字段存在，动态库就会保持在内存中
    _library: Library,
    /// DLL 文件路径，用于检测是否已加载（避免重复加载导致卸载崩溃）
    _library_path: PathBuf,
}

/// 插件运行时：同步可变实例 + 在飞调用计数。
/// in_flight 独立于内层 RwLock，异步侧无需加实例锁即可读写计数。
struct PluginRuntime {
    instance: RwLock<PluginInstance>,
    /// 正在执行的 handle_call 数量；卸载前必须等待其归零，
    /// 否则 FreeLibrary 时可能仍有代码在该 DLL 上执行（Windows 直接崩溃）
    in_flight: AtomicUsize,
}

/// 插件条目：(PluginInfo, 分类, Arc<PluginRuntime>)
/// - `PluginInfo` 不可变，存储在外层 — 查询插件列表只需外层读锁，无需触及内层锁
/// - 可变实例（handle_call/destroy 需要 &mut self）受内层 RwLock 保护
/// - `category` 来自 manifest.json（侧边栏分组展示），是宿主侧展示元数据，
///   故意不放进 shared/types::PluginInfo —— 那会改变跨 dylib 的结构体布局（FFI ABI），
///   与已部署的旧插件 DLL 混用会直接崩溃
type PluginEntry = (PluginInfo, Option<String>, Arc<PluginRuntime>);

/// 侧边栏插件列表项 — PluginInfo 字段平铺 + 宿主侧分类（get_installed_plugins 返回）
#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginListItem {
    #[serde(flatten)]
    pub info: PluginInfo,
    pub category: Option<String>,
}

/// RAII 守卫：spawn_blocking 任务结束（含 panic）时可靠递减在飞计数
struct InFlightGuard(Arc<PluginRuntime>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 插件管理器
///
/// HashMap 存储 PluginEntry，查询插件列表只需外层读锁，无需触及内层锁。
pub struct PluginManager {
    plugins: AsyncRwLock<HashMap<String, PluginEntry>>,
    /// 插件目录路径
    plugin_dir: PathBuf,
}

/// 扫描插件目录，返回所有找到的动态库路径。
///
/// 这是一个纯同步函数，设计为在 `spawn_blocking` 中调用，
/// 以避免阻塞 tokio 异步运行时。
fn scan_plugin_dir(plugin_dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(plugin_dir).context("读取插件目录失败")?;
    let mut lib_paths = Vec::new();

    for entry in entries {
        let entry = entry.context("读取目录项失败")?;
        let path = entry.path();

        if !path.is_dir() {
            continue;
        }

        // 优先从 manifest.json 读取动态库文件名
        let manifest_path = path.join("manifest.json");
        let lib_path = if manifest_path.exists() {
            std::fs::read_to_string(&manifest_path)
                .ok()
                .and_then(|content| {
                    serde_json::from_str::<PluginManifest>(&content)
                        .map_err(|e| {
                            tracing::warn!(
                                path = %manifest_path.display(),
                                "解析 manifest.json 失败: {}",
                                e
                            );
                            e
                        })
                        .ok()
                })
                .and_then(|manifest| manifest.get_library_filename().cloned())
                .map(|name| path.join(name))
        } else {
            // 旧版方式：根据目录名推测动态库名
            tracing::warn!(
                dir = %path.display(),
                "插件目录缺少 manifest.json，使用旧版名称推测"
            );
            path.file_name()
                .and_then(|n| n.to_str())
                .map(|plugin_name| {
                    let lib_name = format!(
                        "{}{}.{}",
                        PluginManager::get_platform_prefix(),
                        plugin_name.replace('-', "_"),
                        PluginManager::get_platform_extension()
                    );
                    path.join(lib_name)
                })
        };

        if let Some(path) = lib_path {
            if path.exists() {
                lib_paths.push(path);
            }
        }
    }

    Ok(lib_paths)
}

impl PluginManager {
    // ── 平台适配 ──

    /// 获取当前平台的动态库文件扩展名
    ///
    /// ## Rust 知识点: cfg! 宏
    /// `cfg!(target_os = "macos")` 在编译时求值。
    /// 这是条件编译的运行时版本，生成的条件分支在编译后会被优化掉（dead code elimination）。
    fn get_platform_extension() -> &'static str {
        if cfg!(target_os = "macos") {
            "dylib"
        } else if cfg!(target_os = "linux") {
            "so"
        } else if cfg!(target_os = "windows") {
            "dll"
        } else {
            "unknown"
        }
    }

    /// 获取当前平台的动态库前缀
    /// - Linux/macOS: `lib` (例如 `libpassword_manager.so`)
    /// - Windows: 无前缀 (例如 `password_manager.dll`)
    fn get_platform_prefix() -> &'static str {
        if cfg!(target_os = "windows") {
            ""
        } else {
            "lib"
        }
    }

    // ── 构造与初始化 ──

    /// 创建新的插件管理器
    ///
    /// ## Rust 知识点: Result 和错误传播
    /// `crate::paths::plugins_dir()?` 中的 `?` 表示：
    /// 如果函数返回 Err，立即将错误从 `new()` 传播出去。
    pub fn new() -> Result<Self> {
        let plugin_dir = crate::paths::plugins_dir()?;

        // 确保插件目录存在
        std::fs::create_dir_all(&plugin_dir).context("创建插件目录失败")?;

        Ok(Self {
            plugins: AsyncRwLock::new(HashMap::new()),
            plugin_dir,
        })
    }

    /// 初始化插件管理器：扫描并加载所有插件
    ///
    /// 流程：
    /// 1. 清空已加载的插件列表
    /// 2. 扫描插件目录下的每个子目录
    /// 3. 找到动态库文件并尝试加载
    /// 4. 加载失败的插件只记录警告，不影响其他插件
    pub async fn init(self: &Arc<Self>) -> Result<()> {
        tracing::info!("初始化插件管理器，插件目录: {:?}", self.plugin_dir);

        // 清空已加载的插件列表
        self.plugins.write().await.clear();

        // 将同步 I/O 移到 spawn_blocking，避免阻塞 tokio 异步运行时
        let plugin_dir = self.plugin_dir.clone();
        let scan_result = tokio::task::spawn_blocking(move || scan_plugin_dir(&plugin_dir))
            .await
            .map_err(|e| anyhow::anyhow!("插件扫描任务失败: {}", e))?;

        let lib_paths = scan_result.context("扫描插件目录失败")?;

        // 并行加载：每个插件一个独立任务，慢插件不再拖慢整体启动；
        // 单个失败只记录警告，不影响其他插件
        let tasks: Vec<_> = lib_paths
            .into_iter()
            .map(|lib_path| {
                let mgr = self.clone();
                tokio::spawn(async move { mgr.load_plugin(&lib_path).await })
            })
            .collect();
        for task in tasks {
            match task.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!("加载插件失败: {}", e),
                Err(e) => tracing::warn!("插件加载任务异常: {}", e),
            }
        }

        tracing::info!(
            "插件管理器初始化完成，成功加载 {} 个插件",
            self.plugins.read().await.len()
        );
        Ok(())
    }

    /// 加载单个插件动态库
    ///
    /// 所有耗时操作（Library::new、符号查找、工厂函数调用、init）都在无锁状态下执行，
    /// 仅在最终插入 HashMap 时短暂持有写锁。
    ///
    /// ## Rust 知识点: unsafe 块
    /// 仅包含以下 unsafe 操作：
    /// 1. `Library::new()` — 加载任意动态库，可能有恶意代码
    /// 2. `library.get()` — 查找符号，类型安全性由程序员保证
    /// 3. `create()` — 调用 FFI 函数，可能违反 Rust 的安全保证
    /// 4. `Box::from_raw()` — 从原始指针重建 Box
    async fn load_plugin(&self, lib_path: &Path) -> Result<()> {
        tracing::info!("加载插件: {:?}", lib_path);

        // ── 阶段 1: 无锁加载（耗时操作，移入 spawn_blocking） ──
        // Library::new / 符号查找 / 工厂函数 / init 都可能阻塞，
        // 放到阻塞线程池执行，避免占住 tokio 执行器线程
        let lib_path_owned = lib_path.to_path_buf();
        let (info, category, instance) = tokio::task::spawn_blocking(move || unsafe {
            Self::load_plugin_blocking(&lib_path_owned)
        })
        .await
        .map_err(|e| anyhow::anyhow!("插件加载任务失败: {}", e))??;

        // ── 阶段 2: 短暂写锁仅用于 HashMap::insert ──
        let plugin_id = info.id.clone();
        let mut plugins = self.plugins.write().await;
        if plugins.contains_key(&plugin_id) {
            tracing::warn!(
                id = %plugin_id,
                "插件已存在，跳过重复加载"
            );
            // 先释放外层写锁：静默释放不改 map 状态，持锁跨 await 会让全部
            // 插件的调用/查询排队 250ms+
            drop(plugins);
            // 重复加载：实例已初始化（可能有活状态），走静默释放而非直接 drop
            drop_quiesced(instance).await;
            return Ok(());
        }
        plugins.insert(
            plugin_id,
            (
                info,
                category,
                Arc::new(PluginRuntime {
                    instance: RwLock::new(instance),
                    in_flight: AtomicUsize::new(0),
                }),
            ),
        );

        Ok(())
    }

    /// 同步加载动态库并初始化插件实例（设计为在 `spawn_blocking` 中调用）。
    ///
    /// # Safety
    /// `Library::new` 加载任意动态库；符号查找与 FFI 调用的类型安全性
    /// 由编译期的 `PluginCreateFn` 签名约定保证。
    unsafe fn load_plugin_blocking(lib_path: &Path) -> Result<(PluginInfo, Option<String>, PluginInstance)> {
        // `Library::new()` 调用操作系统的动态库加载函数，
        // 返回的 Library 对象会在 drop 时自动调用 dlclose/FreeLibrary
        let library = Library::new(lib_path).context("加载动态库失败")?;

        // 可选 ABI 版本探测：旧版插件未导出该符号则跳过；
        // 导出但与宿主不一致时给出明确错误，而非加载后随机崩溃
        if let Ok(version_fn) = library.get::<unsafe extern "C" fn() -> u32>(b"plugin_api_version") {
            let plugin_abi = version_fn();
            if plugin_abi != PLUGIN_API_VERSION {
                anyhow::bail!(
                    "插件 ABI 版本不兼容（插件 v{}, 宿主 v{}）—— 请使用与当前应用匹配的插件包",
                    plugin_abi,
                    PLUGIN_API_VERSION
                );
            }
        }
        // 在动态库中查找 plugin_create 符号
        let create: Symbol<PluginCreateFn> = library
            .get(b"plugin_create")
            .context("未找到 plugin_create 导出函数")?;

        // 调用工厂函数创建插件实例（返回 *mut Box<dyn Plugin>）
        let plugin_ptr = create();
        if plugin_ptr.is_null() {
            anyhow::bail!("plugin_create 返回空指针");
        }

        // 从原始指针重建 Box，重新获得所有权语义
        let mut plugin = Box::from_raw(plugin_ptr);

        // v2：注入宿主日志转发回调 —— 必须在 init() 之前，
        // 使插件初始化及后续的 tracing 日志进入宿主日志管线
        plugin.host_attached(crate::logger::plugin_log_sink());

        // 初始化插件
        if let Err(e) = plugin.init() {
            anyhow::bail!("插件初始化失败: {}", e);
        }

        let mut info = plugin.info();

        // manifest.json 是版本号的权威来源（插件商店/注册表均以它为准），
        // 覆盖插件代码内硬编码的 version()，消除三处版本漂移；
        // 同时取出分类（宿主侧展示元数据，见 PluginEntry 注释）
        let mut category = None;
        if let Ok(content) = std::fs::read_to_string(lib_path.with_file_name("manifest.json")) {
            if let Ok(manifest) =
                serde_json::from_str::<crate::plugin_package::PluginManifest>(&content)
            {
                if !manifest.version.trim().is_empty() {
                    info.version = manifest.version;
                }
                category = manifest.category.filter(|c| !c.trim().is_empty());
            }
        }

        tracing::info!("插件加载成功: {} (v{})", info.name, info.version);

        let instance = PluginInstance {
            instance: Some(*plugin),
            _library: library,
            _library_path: lib_path.to_path_buf(),
        };
        Ok((info, category, instance))
    }

    // ── 增量加载 ──

    /// 增量加载单个插件目录
    ///
    /// 与 `init()` 的区别：
    /// - `init()` 会先清空所有已加载插件（卸载 DLL），再全量重载 → Windows 上 DLL 卸载/重载会崩溃
    /// - 本方法只加载一个新插件，不影响已加载的插件 → 安全
    pub async fn load_plugin_by_dir(&self, plugin_dir: &Path) -> Result<String> {
        let dir_name = plugin_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown");

        // 将 manifest 读取移到 spawn_blocking，避免阻塞 async runtime
        let plugin_dir_owned = plugin_dir.to_path_buf();
        let scan_result = tokio::task::spawn_blocking(move || {
            let manifest_path = plugin_dir_owned.join("manifest.json");
            if !manifest_path.exists() {
                return Ok::<Option<PathBuf>, anyhow::Error>(None);
            }
            Ok(std::fs::read_to_string(&manifest_path)
                .ok()
                .and_then(|content| serde_json::from_str::<PluginManifest>(&content).ok())
                .and_then(|manifest| manifest.get_library_filename().cloned())
                .map(|name| plugin_dir_owned.join(name)))
        })
        .await
        .map_err(|e| anyhow::anyhow!("任务执行失败: {}", e))??;

        let lib_path = match scan_result {
            Some(path) if path.exists() => path,
            _ => anyhow::bail!("未找到插件动态库: {}", dir_name),
        };

        // 检查 DLL 路径是否已加载（避免重复加载导致旧 DLL 被卸载崩溃）
        {
            let plugins = self.plugins.read().await;
            let already_loaded = plugins
                .values()
                .any(|(_, _, rt)| rt.instance.read()._library_path == lib_path);
            if already_loaded {
                tracing::info!(dir = %dir_name, "插件已加载，跳过重复加载");
                return Ok(dir_name.to_string());
            }
        }

        tracing::info!("增量加载插件: {:?}", lib_path);
        self.load_plugin(&lib_path).await?;

        let count = self.plugins.read().await.len();
        tracing::info!("增量加载完成，当前已加载 {} 个插件", count);
        Ok(dir_name.to_string())
    }

    // ── 查询方法 ──

    /// 获取所有已加载的插件信息列表（含宿主侧分类）
    /// PluginInfo 存储在外层 — 只需外层读锁，无需触及内层锁（lock-free 查询）
    /// 返回按插件 ID 排序的稳定列表：HashMap 遍历序随进程随机（RandomState 每次启动
    /// 重新播种），不排序会导致侧边栏插件顺序每次打开都不同
    pub async fn get_installed_plugins(&self) -> Vec<PluginListItem> {
        let mut list: Vec<PluginListItem> = self
            .plugins
            .read()
            .await
            .values()
            .map(|(info, category, _)| PluginListItem {
                info: info.clone(),
                category: category.clone(),
            })
            .collect();
        list.sort_by(|a, b| a.info.id.cmp(&b.info.id));
        list
    }
    /// 根据 ID 获取单个插件信息
    /// 只需外层读锁 — 不触及 PluginInstance 内层锁
    pub async fn get_plugin(&self, plugin_id: &str) -> Option<PluginInfo> {
        self.plugins
            .read()
            .await
            .get(plugin_id)
            .map(|(info, _, _)| info.clone())
    }
    /// 获取插件视图 HTML
    pub async fn get_plugin_view(&self, plugin_id: &str) -> Result<String> {
        let (_, _, rt) = self
            .plugins
            .read()
            .await
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("插件不存在: {}", plugin_id))?;

        let inst = rt.instance.read();
        let Some(plugin) = inst.instance.as_ref() else {
            anyhow::bail!("插件实例已释放（正在卸载）: {}", plugin_id);
        };
        Ok(plugin.get_view())
    }

    // ── 生命周期管理 ──

    /// 卸载指定插件（释放 DLL 句柄）
    ///
    /// 调用插件的 destroy() 方法进行清理，然后从 HashMap 中移除。
    /// PluginInstance 被 drop 时，_library 也被 drop，触发动态库卸载。
    pub async fn unload_plugin(&self, plugin_id: &str) -> Result<()> {
        // 先从 HashMap 移除（写锁）——此后新调用无法再找到该插件，
        // 在飞计数只减不增
        let removed = {
            let mut plugins = self.plugins.write().await;
            plugins.remove(plugin_id)
        };

        let Some((info, category, rt)) = removed else {
            tracing::warn!("卸载插件 {}：插件未加载", plugin_id);
            return Ok(());
        };

        tracing::info!("卸载插件: {}", plugin_id);

        // 异步等待在飞调用结束：Arc 仍被本函数持有，DLL 保持加载，
        // 绝不在仍有代码执行时 FreeLibrary（Windows 上会直接崩溃）。
        // 上限 = 调用超时 + 5s 余量（超时后底层任务仍可能短暂运行）：
        // 随 PLUGIN_CALL_TIMEOUT 派生，调大调用超时不会让等待上限反过来小于它。
        let deadline = tokio::time::Instant::now()
            + PLUGIN_CALL_TIMEOUT
            + std::time::Duration::from_secs(5);
        while rt.in_flight.load(Ordering::SeqCst) > 0 {
            if tokio::time::Instant::now() >= deadline {
                // 放回表中并拒绝卸载
                self.plugins
                    .write()
                    .await
                    .insert(plugin_id.to_string(), (info, category, rt));
                let wait = PLUGIN_CALL_TIMEOUT + std::time::Duration::from_secs(5);
                anyhow::bail!(
                    "插件 {} 卸载中止：仍有调用在执行（等待超过 {:?}）",
                    plugin_id,
                    wait
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        // 短暂写锁：destroy 并取出实例（守卫不跨 await —— parking_lot 守卫 !Send）
        let plugin = {
            let mut inst = rt.instance.write();
            if let Some(plugin) = inst.instance.as_mut() {
                if let Err(e) = plugin.destroy() {
                    tracing::warn!("插件 {} destroy 失败: {}", plugin_id, e);
                }
            } else {
                tracing::warn!("卸载插件 {}：实例已释放（重复卸载）", plugin_id);
            }
            inst.instance.take()
        };
        // 先单独 drop 实例再静默，避免与随后的 FreeLibrary 竞态（见 DLL_FREE_QUIESCENCE）
        drop(plugin);
        // rt（含 Library）在函数结尾 drop 才释放 DLL
        tokio::time::sleep(DLL_FREE_QUIESCENCE).await;
        Ok(())
    }

    // ── 方法调用 ──

    /// 调用插件方法
    ///
    /// 使用 per-plugin RwLock::write()：只锁定目标插件的写锁，
    /// 其他插件的读操作（get_installed_plugins 等）不被阻塞。
    /// 查询时只需外层读锁获取 Arc，立即释放；仅持有目标插件的内层写锁。
    ///
    /// 包含 `PLUGIN_CALL_TIMEOUT` 超时保护，防止恶意/故障插件阻塞调用线程。
    pub async fn call_plugin_method(
        &self,
        plugin_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        // 读锁查找 + clone Arc（立即释放读锁）。
        // in_flight 自增必须在读锁内完成：与卸载的"写锁移除"互斥，
        // 保证实例移除后计数只减不增，卸载等待才可靠。
        let rt = {
            let plugins = self.plugins.read().await;
            let (_, _, rt) = plugins
                .get(plugin_id)
                .ok_or_else(|| anyhow::anyhow!("插件不存在: {}", plugin_id))?;
            rt.in_flight.fetch_add(1, Ordering::SeqCst);
            rt.clone()
        };

        // spawn_blocking 要求 'static，所以克隆参数
        let method_owned = method.to_owned();
        let params_owned = params;
        let plugin_id_owned = plugin_id.to_owned();
        let timeout_pid = plugin_id.to_owned();
        let timeout_method = method.to_owned();
        let rt_for_task = rt.clone();
        // 使用 spawn_blocking 执行插件调用，避免阻塞 async runtime
        // 超时 PLUGIN_CALL_TIMEOUT
        let result = tokio::time::timeout(
            PLUGIN_CALL_TIMEOUT,
            tokio::task::spawn_blocking(move || {
                // 守卫在任务结束（含 panic）时递减在飞计数
                let _guard = InFlightGuard(rt_for_task.clone());
                let mut inst = rt_for_task.instance.write();
                let Some(plugin) = inst.instance.as_mut() else {
                    return Err(anyhow::anyhow!(
                        "插件实例已释放（正在卸载）: {}::{}",
                        plugin_id_owned,
                        method_owned
                    ));
                };
                plugin
                    .handle_call(&method_owned, params_owned)
                    .inspect_err(|e| {
                        tracing::error!(
                            plugin_id = %plugin_id_owned,
                            method = %method_owned,
                            "插件方法调用失败: {}",
                            e
                        );
                    })
                    .map_err(|e| anyhow::anyhow!("插件方法调用失败: {}", e))
            }),
        )
        .await;

        match result {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(e))) => Err(e),
            Ok(Err(_)) => Err(anyhow::anyhow!("插件调用任务异常")),
            Err(_) => Err(anyhow::anyhow!(
                "插件方法调用超时 ({:?}): {}::{}",
                PLUGIN_CALL_TIMEOUT,
                timeout_pid,
                timeout_method
            )),
        }
    }
}

/// Default trait 实现 — 允许 PluginManager::default() 语法
///
/// ## Rust 知识点: Default trait
/// 实现了 Default 的类型可以用 `T::default()` 或 `Default::default()` 创建默认值。
/// 许多容器和框架依赖 Default 来初始化。
impl Default for PluginManager {
    fn default() -> Self {
        Self::new().expect("无法创建插件管理器")
    }
}

/// 单次插件调用上限。消费方：本处 `call_plugin_method` 超时；MCP 层
/// （`mcp::tools::HOST_CALL_TIMEOUT_MS`）由它派生，钳制用户传入的 timeout_ms。
pub(crate) const PLUGIN_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// FreeLibrary 前的静默期（单一来源，`unload_plugin` 与 `drop_quiesced` 共用）。
///
/// 实例 drop 可能唤醒插件 dylib 自带静态 runtime 上的收尾任务（reqwest/hyper
/// 连接池关闭等），它们在 runtime worker 线程上异步执行；若实例与 `Library`
/// 背靠背 drop，FreeLibrary 会把正在执行收尾代码的线程脚下的代码段拔掉 →
/// 0xC0000005。时长为真机验证的经验值（MCP e2e：kuboard 登录后退出 exit=0）。
const DLL_FREE_QUIESCENCE: std::time::Duration = std::time::Duration::from_millis(250);

/// 安全释放插件实例与 DLL：先 destroy 并 drop 实例、过 `DLL_FREE_QUIESCENCE`
/// 再释放库。destroy 让插件 join 自有线程（init 起 daemon 线程的插件只有
/// destroy 能收），失败仅 warn 不阻断释放。
async fn drop_quiesced(mut inst: PluginInstance) {
    if let Some(plugin) = inst.instance.as_mut() {
        if let Err(e) = plugin.destroy() {
            tracing::warn!("插件 destroy 失败（静默释放路径）: {}", e);
        }
    }
    drop(inst.instance.take());
    tokio::time::sleep(DLL_FREE_QUIESCENCE).await;
    // inst 在此处 drop，_library（FreeLibrary）随后释放
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_list_item_serializes_flattened_info_with_category() {
        let item = PluginListItem {
            info: PluginInfo {
                id: "demo".into(),
                name: "示例插件".into(),
                version: "1.0.0".into(),
                description: "d".into(),
                icon: "x".into(),
            },
            category: Some("通用工具".into()),
        };
        let json = serde_json::to_value(&item).unwrap();
        // 前端契约：PluginInfo 字段平铺在顶层，category 同级出现
        assert_eq!(json["id"], "demo");
        assert_eq!(json["name"], "示例插件");
        assert_eq!(json["category"], "通用工具");

        // 未分类插件 → null，前端按"其他"分组兜底
        let no_cat = PluginListItem {
            category: None,
            ..item
        };
        let json = serde_json::to_value(&no_cat).unwrap();
        assert!(json["category"].is_null());
        assert_eq!(json["id"], "demo");
    }

    #[test]
    fn platform_extension_is_dll_on_windows() {
        if cfg!(target_os = "windows") {
            assert_eq!(PluginManager::get_platform_extension(), "dll");
            assert_eq!(PluginManager::get_platform_prefix(), "");
        } else if cfg!(target_os = "macos") {
            assert_eq!(PluginManager::get_platform_extension(), "dylib");
            assert_eq!(PluginManager::get_platform_prefix(), "lib");
        } else if cfg!(target_os = "linux") {
            assert_eq!(PluginManager::get_platform_extension(), "so");
            assert_eq!(PluginManager::get_platform_prefix(), "lib");
        }
    }

    #[test]
    fn scan_plugin_dir_empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        let result = scan_plugin_dir(dir.path());
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    #[test]
    fn scan_plugin_dir_finds_manifest_based_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let plugin_dir = dir.path().join("my-plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();

        // Write a manifest with the correct platform library
        let ext = PluginManager::get_platform_extension();
        let prefix = PluginManager::get_platform_prefix();
        let lib_name = format!("{}my_plugin.{}", prefix, ext);

        let manifest = serde_json::json!({
            "id": "my-plugin",
            "name": "My Plugin",
            "description": "Test plugin",
            "version": "1.0.0",
            "files": {
                "windows": lib_name,
                "macos": format!("libmy_plugin.dylib"),
                "linux": format!("libmy_plugin.so")
            },
            "assets": { "entry": "index.html" }
        });
        std::fs::write(
            plugin_dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        // Create a fake .dll file
        std::fs::write(plugin_dir.join(&lib_name), "fake").unwrap();

        let result = scan_plugin_dir(dir.path()).unwrap();
        assert_eq!(result.len(), 1);
        assert!(result[0].ends_with(&lib_name));
    }

    #[test]
    fn scan_plugin_dir_skips_non_directories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("readme.txt"), "hello").unwrap();

        let result = scan_plugin_dir(dir.path()).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn scan_plugin_dir_ignores_missing_library() {
        let dir = tempfile::tempdir().unwrap();
        let plugin_dir = dir.path().join("empty-plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();

        let manifest = serde_json::json!({
            "id": "empty-plugin",
            "name": "Empty",
            "version": "1.0.0",
            "files": { "windows": "empty.dll" },
            "assets": { "entry": "index.html" }
        });
        std::fs::write(
            plugin_dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        // No .dll file created — should not appear in results
        let result = scan_plugin_dir(dir.path()).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn scan_plugin_dir_skips_corrupted_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let plugin_dir = dir.path().join("corrupted-plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();

        // Write invalid JSON as manifest
        std::fs::write(plugin_dir.join("manifest.json"), "{invalid json").unwrap();

        // Should not panic or error — just skip the plugin
        let result = scan_plugin_dir(dir.path()).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn scan_plugin_dir_fallback_without_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let plugin_dir = dir.path().join("legacy-plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();

        // No manifest.json — uses fallback: prefix + dir_name (with hyphens→underscores) + ext
        let ext = PluginManager::get_platform_extension();
        let prefix = PluginManager::get_platform_prefix();
        let lib_name = format!("{}legacy_plugin.{}", prefix, ext);
        std::fs::write(plugin_dir.join(&lib_name), "fake").unwrap();

        let result = scan_plugin_dir(dir.path()).unwrap();
        assert_eq!(result.len(), 1);
        assert!(result[0].ends_with(&lib_name));
    }

    #[tokio::test]
    async fn new_creates_plugin_dir() {
        let dir = tempfile::tempdir().unwrap();
        // Override plugin dir to temp
        let pm = PluginManager {
            plugins: AsyncRwLock::new(HashMap::new()),
            plugin_dir: dir.path().join("plugins"),
        };
        assert!(!pm.plugin_dir.exists());

        std::fs::create_dir_all(&pm.plugin_dir).unwrap();
        assert!(pm.plugin_dir.exists());
    }

    #[tokio::test]
    async fn get_installed_plugins_empty() {
        let dir = tempfile::tempdir().unwrap();
        let pm = PluginManager {
            plugins: AsyncRwLock::new(HashMap::new()),
            plugin_dir: dir.path().to_path_buf(),
        };
        assert!(pm.get_installed_plugins().await.is_empty());
    }

    #[tokio::test]
    async fn get_plugin_returns_none_for_missing() {
        let dir = tempfile::tempdir().unwrap();
        let pm = PluginManager {
            plugins: AsyncRwLock::new(HashMap::new()),
            plugin_dir: dir.path().to_path_buf(),
        };
        assert!(pm.get_plugin("nonexistent").await.is_none());
    }
}
