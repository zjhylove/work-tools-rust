//! # work-tools-mcp：AI MCP 服务器（headless）
//!
//! 复用宿主 `PluginManager` 加载 `~/.worktools/plugins` 的同一批插件 DLL
//! （凭据走同一 keyring，GUI 与 MCP 各自独立进程实例化，互不依赖）。
//!
//! 隧道生命周期 = 本进程生命周期：stdio EOF（AI 客户端断开）→ 进程退出 → 隧道关闭。
//!
//! 不初始化宿主日志（tracing stdout 层会污染 stdio 协议流）；
//! tracing 宏在无 subscriber 时为 no-op，插件日志转发安全。

use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

use work_tools_lib::plugin_manager::PluginManager;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // ── 闸门检查（启动时）──
    // GUI 开关关闭（或从未开启）时直接拒绝服务：AI 客户端看到的即"连接失败"。
    if !work_tools_lib::mcp::gate_enabled() {
        eprintln!("{}", work_tools_lib::mcp::GATE_DISABLED_MSG);
        std::process::exit(2);
    }

    let manager = Arc::new(PluginManager::new()?);
    manager.init().await?; // 全量加载 ~/.worktools/plugins（单插件失败仅警告）
    spawn_keepalive(manager.clone());
    let result =
        work_tools_lib::mcp::serve(manager.clone(), tokio::io::stdin(), tokio::io::stdout()).await;

    // ── 优雅关停 ──
    // EOF 后不能让 PluginManager 走普通 drop：drop 只 FreeLibrary，而
    // k8s-forward 的 SSH 转发/心跳线程仍在 DLL 代码段内运行 → 0xC0000005。
    // unload_plugin 先调 destroy()（置停标志 + join 全部线程）再释放 DLL。
    // 诊断只走 stderr，stdout 保持纯协议流。
    unload_all(&manager).await;
    // 硬退出：跳过 tokio runtime drop。插件 DLL 已全部 FreeLibrary，但其
    // 静态 runtime 的 worker 线程仍在（statics 不 drop、永不关停）；runtime
    // drop 的唤醒链会让线程返回到已卸载的 DLL 代码段 → 0xC0000005。
    // 资源已由 unload_plugin 优雅清理（destroy + join 线程 + 静默期），
    // ExitProcess 直接终止残余线程，安全且退出码确定。
    std::process::exit(match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("[mcp] serve error: {e}");
            1
        }
    });
}

/// 逐个卸载全部插件（destroy + join 线程 + 静默期 → FreeLibrary）。
/// EOF 与运行中闸门关闭两条路径共用。
async fn unload_all(manager: &Arc<PluginManager>) {
    let ids: Vec<String> = manager
        .get_installed_plugins()
        .await
        .into_iter()
        .map(|p| p.info.id)
        .collect();
    for id in ids {
        if let Err(e) = manager.unload_plugin(&id).await {
            eprintln!("插件 {id} 卸载失败: {e}");
        }
    }
}

/// SSH 保活轮询：k8s-forward 断连自愈依赖周期调 `ssh_status`。
/// GUI 侧由前端 5s 刷新承担（TabK8sForward.tsx `setInterval(loadSshStatus, 5000)`），
/// headless 无前端，由本任务承担——`KEEPALIVE_INTERVAL` 与该刷新周期对齐。
/// 插件未安装/调用失败静默跳过，绝不能 panic 拖死整个进程。
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(5);

fn spawn_keepalive(manager: Arc<PluginManager>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(KEEPALIVE_INTERVAL);
        loop {
            interval.tick().await;
            // ── 闸门复查（运行中）──
            // GUI 关闭开关后 ≤5s 内本进程优雅退出（卸载全部插件 → 隧道关闭），
            // 已挂载的 AI 客户端会看到服务器断开——闸门对运行中会话同样生效。
            if !work_tools_lib::mcp::gate_enabled() {
                eprintln!("{}", work_tools_lib::mcp::GATE_DISABLED_MSG);
                unload_all(&manager).await;
                std::process::exit(2);
            }
            let Ok(list) = manager
                .call_plugin_method("k8s-forward", "ssh_list_connections", json!({}))
                .await
            else {
                continue; // 插件不存在（未安装）或瞬时失败
            };
            let Some(conns) = list.as_array() else {
                continue;
            };
            for conn in conns {
                let connected = conn
                    .get("connected")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let Some(id) = conn.get("connection_id").and_then(|v| v.as_str()) else {
                    continue;
                };
                if connected {
                    let _ = manager
                        .call_plugin_method(
                            "k8s-forward",
                            "ssh_status",
                            json!({ "connection_id": id }),
                        )
                        .await;
                }
            }
        }
    });
}
