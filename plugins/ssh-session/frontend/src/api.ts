import type { CommandHistoryEntry, ConnectionForm, SshConnection } from './types';

declare global {
  interface Window {
    pluginAPI: {
      call: (pluginId: string, method: string, params?: Record<string, unknown>) => Promise<unknown>;
    };
    WorkTools?: {
      toast: {
        success: (m: string) => void;
        error: (m: string) => void;
        info: (m: string) => void;
        warning: (m: string) => void;
      };
      FieldError: {
        show: (inputEl: HTMLElement, message: string) => void;
        clear: (inputEl: HTMLElement) => void;
      };
    };
  }
}

const PLUGIN_ID = 'ssh-session';

async function call<T>(method: string, params?: Record<string, unknown>): Promise<T> {
  return (await window.pluginAPI.call(PLUGIN_ID, method, params)) as T;
}

/** 连通性测试：结果 + 最新历史一次带回 */
export function testConnection(form: ConnectionForm): Promise<{ ok: boolean; message: string }> {
  return call('test_connection', { ...form });
}

export function saveConnection(form: ConnectionForm): Promise<SshConnection> {
  return call('save_connection', { ...form });
}

export function listConnections(): Promise<SshConnection[]> {
  return call('list_connections');
}

export function deleteConnection(id: string): Promise<{ removed: boolean }> {
  return call('delete_connection', { id });
}

export function listHistory(): Promise<CommandHistoryEntry[]> {
  return call('list_history');
}

export function deleteHistory(id: string): Promise<CommandHistoryEntry[]> {
  return call('delete_history', { id });
}

export function clearHistory(): Promise<CommandHistoryEntry[]> {
  return call('clear_history');
}

// ── 持久会话 ──

export interface ShellSessionInfo {
  session_id: string;
  connection_id: string;
  connection_name: string;
  host: string;
  username: string;
  opened_at: number;
  idle_secs: number;
}

export interface ShellExecResult {
  output: string;
  exit_code: number;
  /** 命令完成后的远端工作目录（提示符展示） */
  cwd: string;
  duration_ms: number;
  timed_out: boolean;
  truncated: boolean;
}

/** 打开持久会话（同连接已有活会话时幂等返回 reused=true） */
export function openShell(
  connectionId: string
): Promise<{
  session_id: string;
  reused: boolean;
  connection_name: string;
  username: string;
  host: string;
  cwd: string;
}> {
  return call('open_shell', { connection_id: connectionId });
}

/** 会话内执行命令（cd/env 状态跨命令保留） */
export function runShellCmd(
  sessionId: string,
  command: string,
  timeoutMs?: number
): Promise<{ result: ShellExecResult; history: CommandHistoryEntry[] }> {
  return call('run_shell_cmd', {
    session_id: sessionId,
    command,
    ...(timeoutMs ? { timeout_ms: timeoutMs } : {}),
  });
}

export function closeShell(sessionId: string): Promise<{ closed: boolean }> {
  return call('close_shell', { session_id: sessionId });
}

export function listShells(): Promise<ShellSessionInfo[]> {
  return call('list_shells');
}
