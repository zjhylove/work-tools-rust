import type { ConnectionForm, ConnectionInfo, HistoryEntry, QueryResult } from './types';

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

const PLUGIN_ID = 'sql-console';

async function call<T>(method: string, params?: Record<string, unknown>): Promise<T> {
  return (await window.pluginAPI.call(PLUGIN_ID, method, params)) as T;
}

/** 只读执行并返回结果与最新历史（后端一次带回，省一次 list 往返） */
export function runQuery(
  connectionId: string,
  sql: string,
  rowsLimit?: number,
  timeoutMs?: number
): Promise<{ result: QueryResult; history: HistoryEntry[] }> {
  return call('run_query', {
    connection_id: connectionId,
    sql,
    ...(rowsLimit ? { rows_limit: rowsLimit } : {}),
    ...(timeoutMs ? { timeout_ms: timeoutMs } : {}),
  });
}

export function testConnection(form: ConnectionForm): Promise<{ ok: boolean; message: string }> {
  return call('test_connection', { ...form });
}

export function saveConnection(form: ConnectionForm): Promise<ConnectionInfo> {
  return call('save_connection', { ...form });
}

export function listConnections(): Promise<ConnectionInfo[]> {
  return call('list_connections');
}

export function deleteConnection(id: string): Promise<{ removed: boolean }> {
  return call('delete_connection', { id });
}

export function listHistory(): Promise<HistoryEntry[]> {
  return call('list_history');
}

export function deleteHistory(id: string): Promise<HistoryEntry[]> {
  return call('delete_history', { id });
}

export function clearHistory(): Promise<HistoryEntry[]> {
  return call('clear_history');
}
