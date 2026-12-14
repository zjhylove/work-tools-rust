export type Delimiter = 'auto' | ',' | ';' | '\t' | '|';

export interface PreviewResult {
  kind: 'csv' | 'xlsx';
  headers: string[];
  rows: string[][];
  total_rows: number;
  truncated: boolean;
  delimiter_used: string;
  duration_ms: number;
  file_size: number;
  sheets: string[];
}

export interface ConvertOut {
  output: string;
  rows: number;
  columns: string[];
  truncated: boolean;
}

export interface SplitOut {
  files: string[];
  total_data_lines: number;
}
