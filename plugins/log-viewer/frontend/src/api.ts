import type { ReadResult, RecentFile, ScanMode, ScanOptions, ScanResult } from './types';

declare global {
  interface Window {
    pluginAPI: {
      call: (pluginId: string, method: string, params?: Record<string, unknown>) => Promise<unknown>;
      open_file_dialog: (
        title?: string,
        filters?: { name: string; extensions: string[] }[]
      ) => Promise<string | null>;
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

const PLUGIN_ID = 'log-viewer';

async function call<T>(method: string, params?: Record<string, unknown>): Promise<T> {
  return (await window.pluginAPI.call(PLUGIN_ID, method, params)) as T;
}

/** 扫描：结果 + 最新最近列表一次带回 */
export function scanLog(
  path: string,
  opts: ScanOptions
): Promise<{ result: ScanResult; recent: RecentFile[] }> {
  return call('scan_log', {
    path,
    mode: opts.mode,
    keyword: opts.keyword,
    case_sensitive: opts.case_sensitive,
    invert: opts.invert,
    rows_limit: opts.rows_limit,
    match_offset: opts.match_offset,
  });
}

export function readLines(path: string, start: number, count: number): Promise<ReadResult> {
  return call('read_lines', { path, start, count });
}

export function listRecent(): Promise<RecentFile[]> {
  return call('list_recent');
}

export function removeRecent(path: string): Promise<RecentFile[]> {
  return call('remove_recent', { path });
}

export function clearRecent(): Promise<RecentFile[]> {
  return call('clear_recent');
}

export function openFileDialog(): Promise<string | null> {
  return window.pluginAPI.open_file_dialog('选择日志文件', [
    { name: '日志/文本文件', extensions: ['log', 'txt', 'out', 'err', 'text'] },
    { name: '所有文件', extensions: ['*'] },
  ]);
}

export function modeOf(m: string): ScanMode {
  return m === 'regex' ? 'regex' : 'text';
}
