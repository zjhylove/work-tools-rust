import type { ConvertOut, Delimiter, PreviewResult, SplitOut } from './types';

declare global {
  interface Window {
    pluginAPI: {
      call: (pluginId: string, method: string, params?: Record<string, unknown>) => Promise<unknown>;
      open_file_dialog: (
        title?: string,
        filters?: { name: string; extensions: string[] }[]
      ) => Promise<string | null>;
      open_folder_dialog: (title?: string) => Promise<string | null>;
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

const PLUGIN_ID = 'csv-excel';

async function call<T>(method: string, params?: Record<string, unknown>): Promise<T> {
  return (await window.pluginAPI.call(PLUGIN_ID, method, params)) as T;
}

export function previewCsv(
  path: string,
  delimiter: Delimiter,
  hasHeader: boolean,
  rowsLimit = 500
): Promise<PreviewResult> {
  return call('preview_csv', { path, delimiter, has_header: hasHeader, rows_limit: rowsLimit });
}

export function previewXlsx(
  path: string,
  sheet: string | undefined,
  rowsLimit = 500
): Promise<PreviewResult> {
  return call('preview_xlsx', { path, ...(sheet ? { sheet } : {}), rows_limit: rowsLimit });
}

export function csvToJson(
  path: string,
  delimiter: Delimiter,
  hasHeader: boolean,
  rowsLimit = 10000
): Promise<ConvertOut> {
  return call('csv_to_json', { path, delimiter, has_header: hasHeader, rows_limit: rowsLimit });
}

export function csvToSql(
  path: string,
  table: string,
  delimiter: Delimiter,
  hasHeader: boolean,
  rowsLimit = 10000
): Promise<ConvertOut> {
  return call('csv_to_sql', {
    path,
    table,
    delimiter,
    has_header: hasHeader,
    rows_limit: rowsLimit,
  });
}

export function jsonToCsv(json: string, delimiter: Delimiter): Promise<ConvertOut> {
  return call('json_to_csv', { json, delimiter });
}

export function splitCsv(
  path: string,
  linesPerFile: number,
  outputDir: string | undefined,
  hasHeader: boolean
): Promise<SplitOut> {
  return call('split_csv', {
    path,
    lines_per_file: linesPerFile,
    ...(outputDir ? { output_dir: outputDir } : {}),
    has_header: hasHeader,
  });
}

export function openFileDialog(): Promise<string | null> {
  return window.pluginAPI.open_file_dialog('选择 CSV/XLSX 文件', [
    { name: '表格文件', extensions: ['csv', 'xlsx', 'xls', 'ods'] },
    { name: '所有文件', extensions: ['*'] },
  ]);
}
