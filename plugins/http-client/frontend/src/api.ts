import type { HistoryEntry, HttpResponse, SendRequestParams } from './types';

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

const PLUGIN_ID = 'http-client';

async function call<T>(method: string, params?: Record<string, unknown>): Promise<T> {
  return (await window.pluginAPI.call(PLUGIN_ID, method, params)) as T;
}

/** 发送请求，返回响应与最新历史（后端一次带回，省一次 list 往返） */
export function sendRequest(
  params: SendRequestParams
): Promise<{ response: HttpResponse; history: HistoryEntry[] }> {
  return call('send_request', params as unknown as Record<string, unknown>);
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
