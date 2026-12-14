export type ScanMode = 'text' | 'regex';

export interface LineRow {
  /** 1 起始行号 */
  n: number;
  text: string;
}

export interface ScanResult {
  total_lines: number;
  total_matched: number;
  rows: LineRow[];
  truncated: boolean;
  scan_ms: number;
  file_size: number;
}

export interface ReadResult {
  rows: LineRow[];
  start: number;
  total_lines: number;
}

export interface RecentFile {
  path: string;
  size: number;
  opened_at: number;
}

export interface ScanOptions {
  mode: ScanMode;
  keyword: string;
  case_sensitive: boolean;
  invert: boolean;
  rows_limit: number;
  match_offset: number;
}
