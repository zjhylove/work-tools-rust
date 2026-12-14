export type DbType = 'mysql' | 'postgresql';

/** 后端脱敏后的连接（password 恒为空串） */
export interface ConnectionInfo {
  id: string;
  name: string;
  db_type: DbType;
  host: string;
  port: number;
  database: string;
  username: string;
  password: string;
  created_at: number;
}

export interface QueryResult {
  columns: string[];
  rows: unknown[][];
  rows_returned: number;
  truncated: boolean;
  duration_ms: number;
}

export interface HistoryEntry {
  id: string;
  db_type: DbType;
  connection_name: string;
  sql: string;
  duration_ms: number;
  rows: number;
  created_at: number;
}

/** 连接表单（password 为明文，仅提交用） */
export interface ConnectionForm {
  id: string;
  name: string;
  db_type: DbType;
  host: string;
  port: number;
  database: string;
  username: string;
  password: string;
}
