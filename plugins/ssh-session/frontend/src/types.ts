export type AuthType = 'password' | 'key';

/** 后端脱敏后的连接（secret 恒为空串） */
export interface SshConnection {
  id: string;
  name: string;
  host: string;
  port: number;
  username: string;
  auth_type: AuthType;
  secret: string;
  key_path: string;
  created_at: number;
}

export interface CommandHistoryEntry {
  id: string;
  connection_name: string;
  command: string;
  exit_code: number;
  duration_ms: number;
  created_at: number;
}

/** 连接表单（secret 为明文，仅提交用） */
export interface ConnectionForm {
  id: string;
  name: string;
  host: string;
  port: number;
  username: string;
  auth_type: AuthType;
  secret: string;
  key_path: string;
}
