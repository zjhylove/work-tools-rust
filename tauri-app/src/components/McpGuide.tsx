// AI 接入（MCP）使用指南弹窗 — 宿主侧边栏 ✦ 按钮触发。
// 复用宿主 market-* 模态骨架（overlay/modal/header/close/body），
// 内容：MCP 程序状态 + 三客户端注册命令（可复制）+ 能力速览 + 安全边界。

import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { devError } from "../utils/logger";
import { isTauri } from "../utils/env";
import { IconX, IconCopy, IconCheck, IconSparkles } from "./icons";

/** `get_mcp_server_info` 命令返回（与 commands.rs 的 McpServerInfo 对应） */
interface McpServerInfo {
  exe_path: string;
  exists: boolean;
}

/** `get_mcp_switch` / `set_mcp_switch` 命令返回（与 commands.rs 的 McpSwitchState 对应） */
interface McpSwitchState {
  enabled: boolean;
  gate_path: string;
}

type ClientKey = "omp" | "claude" | "cursor";

const CLIENTS: { key: ClientKey; label: string; hint: string }[] = [
  {
    key: "omp",
    label: "omp",
    hint: "在 omp 会话所在终端执行；挂载后即可调用 44 个 wt_* 工具",
  },
  {
    key: "claude",
    label: "Claude Code",
    hint: "在任意终端执行；新开的 Claude Code 会话生效",
  },
  {
    key: "cursor",
    label: "Cursor",
    hint: "内容写入项目 .cursor/mcp.json（或全局配置），重启窗口生效",
  },
];

/** 能力速览（与 docs/mcp.md 工具总览对应） */
const CAPABILITIES: { icon: string; title: string; desc: string }[] = [
  { icon: "🔗", title: "端口转发 / K8s", desc: "SSH 隧道、Service 转发到 127.0.0.1、域名代理" },
  { icon: "🗄", title: "SQL 只读", desc: "SELECT/SHOW/DESC/EXPLAIN 白名单 + READ ONLY 事务" },
  { icon: "⚡", title: "Redis 只读", desc: "SCAN / 读值 / 值搜索，凭据不进 AI 上下文" },
  { icon: "🌐", title: "HTTP · 对象存储", desc: "请求调试（可打隧道端口）、桶与对象只读" },
];

/** execCommand 兜底：WebView2 剪贴板权限受限时仍可复制 */
function legacyCopy(text: string): boolean {
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.select();
  try {
    return document.execCommand("copy");
  } finally {
    document.body.removeChild(ta);
  }
}

async function copyText(text: string): Promise<boolean> {
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // 落回 execCommand
    }
  }
  return legacyCopy(text);
}

/** 复制按钮：成功后 1.5s 显示对勾反馈 */
function CopyButton({ text, label }: { text: string; label?: string }) {
  const [copied, setCopied] = useState(false);
  const onClick = async () => {
    if (await copyText(text)) {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    }
  };
  return (
    <button className="mcp-copy" onClick={onClick} title="复制">
      {copied ? <IconCheck size={14} /> : <IconCopy size={14} />}
      {label && <span>{copied ? "已复制" : label}</span>}
    </button>
  );
}

export default function McpGuide({ onClose }: { onClose: () => void }) {
  const [info, setInfo] = useState<McpServerInfo | null>(null);
  const [client, setClient] = useState<ClientKey>("omp");
  const [mcpSwitch, setMcpSwitch] = useState<McpSwitchState | null>(null);
  const [switchBusy, setSwitchBusy] = useState(false);
  const [switchError, setSwitchError] = useState<string | null>(null);

  useEffect(() => {
    if (!isTauri()) return;
    invoke<McpServerInfo>("get_mcp_server_info")
      .then(setInfo)
      .catch((e) => devError("get_mcp_server_info failed:", e));
    invoke<McpSwitchState>("get_mcp_switch")
      .then(setMcpSwitch)
      .catch((e) => devError("get_mcp_switch failed:", e));
  }, []);

  const toggleSwitch = () => {
    if (!mcpSwitch) return;
    const next = !mcpSwitch.enabled;
    setSwitchBusy(true);
    setSwitchError(null);
    invoke<McpSwitchState>("set_mcp_switch", { enabled: next })
      .then(setMcpSwitch)
      .catch((e) => setSwitchError(String(e)))
      .finally(() => setSwitchBusy(false));
  };

  const enabled = mcpSwitch?.enabled ?? false;

  const exePath = info?.exe_path ?? "work-tools-mcp.exe";
  const jsonPath = exePath.replace(/\\/g, "\\\\");
  const snippets: Record<ClientKey, string> = {
    omp: `o2ctl mcp mount work-tools -- "${exePath}"`,
    claude: `claude mcp add work-tools -- "${exePath}"`,
    cursor: `{\n  "mcpServers": {\n    "work-tools": {\n      "command": "${jsonPath}"\n    }\n  }\n}`,
  };

  return (
    <div className="market-overlay" onClick={onClose}>
      <div className="market-modal mcp-modal" onClick={(e) => e.stopPropagation()}>
        <div className="market-header">
          <h3 className="mcp-title">
            <IconSparkles size={18} />
            AI 接入 · MCP 服务器
          </h3>
          <button className="market-close" onClick={onClose} title="关闭">
            <IconX size={18} />
          </button>
        </div>
        <div className="market-body mcp-body">
          <p className="mcp-intro">
            把本工具箱交给 AI 客户端（omp / Claude Code / Cursor）：
            连接转发、只读查询、请求调试。MCP 与 GUI 互不依赖，可同时运行。
          </p>

          <div className="mcp-switch-row">
            <div className="mcp-switch-text">
              <div className="mcp-switch-title">MCP 服务</div>
              <div className="mcp-switch-sub">
                {enabled
                  ? "已开启 · 已配置本 MCP 的 AI 客户端可正常使用"
                  : "已关闭 · 所有 AI 客户端（含已配置的）均无法连接"}
              </div>
              {switchError && <div className="mcp-switch-error">{switchError}</div>}
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={enabled}
              className={`mcp-switch${enabled ? " mcp-switch--on" : ""}`}
              disabled={switchBusy || !info?.exists || !mcpSwitch}
              onClick={toggleSwitch}
              title={`总开关写入 ${mcpSwitch?.gate_path ?? "~/.worktools/config/mcp-switch.json"}（与 AI 客户端的注册配置无关）`}
            >
              <span className="mcp-switch-knob" />
            </button>
          </div>

          <div className={`mcp-status${info && !info.exists ? " mcp-status--missing" : ""}`}>
            <span className="mcp-status-dot" />
            <code className="mcp-status-path" title={exePath}>
              {exePath}
            </code>
            <CopyButton text={exePath} />
          </div>
          {info && !info.exists && (
            <p className="mcp-status-warn">
              未找到 MCP 程序：请在仓库执行
              <code> cargo build --release --bin work-tools-mcp</code>，
              并把 target/release/work-tools-mcp.exe 复制到 GUI 同目录后重启。
            </p>
          )}

          <div className="mcp-tabs">
            {CLIENTS.map((c) => (
              <button
                key={c.key}
                className={`mcp-tab${client === c.key ? " mcp-tab--active" : ""}`}
                onClick={() => setClient(c.key)}
              >
                {c.label}
              </button>
            ))}
          </div>
          <div className="mcp-snippet">
            <pre>{snippets[client]}</pre>
            <CopyButton text={snippets[client]} />
          </div>
          <p className="mcp-hint">
            {!enabled
              ? "开关已关闭：即使已注册/挂载，MCP 程序也会拒绝连接。请先开启上方开关。"
              : CLIENTS.find((c) => c.key === client)?.hint}
          </p>

          <div className="mcp-caps">
            {CAPABILITIES.map((c) => (
              <div key={c.title} className="mcp-cap">
                <span className="mcp-cap-icon">{c.icon}</span>
                <div>
                  <div className="mcp-cap-title">{c.title}</div>
                  <div className="mcp-cap-desc">{c.desc}</div>
                </div>
              </div>
            ))}
          </div>

          <p className="mcp-notes">
            开关是总闸门：关闭后 MCP 程序拒绝服务，运行中的会话 ≤5s 内断开（隧道随之关闭）。
            SQL / Redis 恒只读，凭据不进 AI 对话；与 GUI 同时恢复同一转发规则时，
            本地端口以后启动方为准。详见仓库 docs/mcp.md。
          </p>
        </div>
      </div>
    </div>
  );
}
