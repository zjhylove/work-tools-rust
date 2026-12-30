//! # MCP 服务器入口（stdio）
//!
//! MCP stdio 传输 = 换行分隔的 JSON-RPC 2.0。
//! 逐行读 stdin → `protocol::handle_message` → 有回包则写 stdout + `\n` + flush。
//! EOF（AI 客户端断开）→ 循环退出 → 进程退出 → 隧道随插件实例关闭（会话级隧道是预期行为）。
//!
//! stdout 只写协议 JSON；诊断信息一律走 stderr。

pub mod protocol;
pub mod tools;

use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::plugin_manager::PluginManager;

// ═══ GUI 开关闸门 ════════════════════════════════════════════════════════════
//
// `~/.worktools/config/mcp-switch.json` 是 MCP 服务的总开关（GUI「AI 接入」弹窗
// 写入）。work-tools-mcp 在启动时检查、运行中每 5s 复查：关闭即拒绝服务/优雅退出
// ——即使 AI 客户端已自行配置/挂载了本服务器也一样，闸门在 exe 内，与客户端无关。

/// 闸门关闭时的提示（stderr；stdout 保持纯协议流）
pub const GATE_DISABLED_MSG: &str =
    "[work-tools-mcp] MCP 服务已在 Work Tools 中关闭：请在 GUI 侧边栏 ✦「AI 接入」弹窗开启 MCP 开关后重试";

/// 闸门文件路径：`~/.worktools/config/mcp-switch.json`
pub fn gate_path() -> Result<PathBuf> {
    crate::paths::mcp_switch_path()
}

/// 从闸门文件内容解析开关状态（纯函数，可测）：`enabled: true` 才是开启；
/// 文件缺失 / JSON 损坏 / 字段缺失 = 关闭（默认关，开关是显式开启的闸门）。
pub fn gate_enabled_from(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("enabled").and_then(|e| e.as_bool()))
        .unwrap_or(false)
}

/// 读当前闸门状态。文件读取失败按关闭处理（fail-closed：闸门宁可误关不可漏关）。
pub fn gate_enabled() -> bool {
    gate_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| gate_enabled_from(&t))
        .unwrap_or(false)
}

/// stdio MCP 主循环
pub async fn serve(
    manager: Arc<PluginManager>,
    stdin: impl AsyncRead + Unpin,
    stdout: impl AsyncWrite + Unpin,
) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let mut reader = tokio::io::BufReader::new(stdin);
    let mut stdout = stdout;
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            // EOF：客户端断开，退出主循环（退出进程 = 关闭本实例内全部隧道）
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = protocol::handle_message(&manager, trimmed).await {
            stdout.write_all(response.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_enabled_only_when_explicit_true() {
        assert!(gate_enabled_from(r#"{"enabled":true}"#));
        assert!(!gate_enabled_from(r#"{"enabled":false}"#));
        assert!(!gate_enabled_from(r#"{}"#));
        assert!(!gate_enabled_from("not json"));
        assert!(!gate_enabled_from(r#"{"enabled":"yes"}"#));
    }
}
