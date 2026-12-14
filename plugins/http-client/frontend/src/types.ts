export type HttpMethod = 'GET' | 'POST' | 'PUT' | 'DELETE' | 'PATCH' | 'HEAD' | 'OPTIONS';

export interface HeaderPair {
  key: string;
  value: string;
}

export type AuthConfig =
  | { type: 'basic'; username: string; password: string }
  | { type: 'bearer'; token: string };

export interface SendRequestParams {
  method: HttpMethod;
  url: string;
  headers: HeaderPair[];
  body?: string;
  auth?: AuthConfig;
  timeout_ms?: number;
}

export interface HttpResponse {
  status: number;
  status_text: string;
  headers: HeaderPair[];
  body: string;
  body_truncated: boolean;
  duration_ms: number;
  size_bytes: number;
}

export interface HistoryEntry {
  id: string;
  method: string;
  url: string;
  status: number;
  duration_ms: number;
  created_at: number;
}
