declare global {
  interface Window {
    pluginAPI: {
      call: (pluginId: string, method: string, params?: Record<string, unknown>) => Promise<unknown>;
      open_folder_dialog: (title?: string) => Promise<string | null>;
      write_file: (path: string, content: string) => Promise<void>;
    };
  }
}

export interface SshConnection {
  id: string;
  name: string;
  host: string;
  port: number;
  username: string;
  password: string;
}

export interface ForwardRule {
  id: string;
  name: string;
  local_host: string;
  local_port: number;
  remote_host: string;
  remote_port: number;
  rule_type: "Manual" | "K8s";
  ssh_connection_id: string;
  cluster?: string;
  namespace?: string;
  service_name?: string;
}

export interface ProxyMapping {
  domain: string;
  target: string;
  rule_id: string;
  editable: boolean;
}

export type SshConnectionState = "Connected" | "Disconnected" | "Reconnecting";

export interface ReconnectInfo {
  retry_count: number;
  max_retries: number;
  next_retry_at: number;
}

export interface SshStatus {
  connected: boolean;
  host?: string;
  port?: number;
  status: SshConnectionState;
  reconnect_info?: ReconnectInfo;
  connection_id?: string;
  connection_name?: string;
}

export interface KuboardStatus {
  logged_in: boolean;
  url?: string;
  username?: string;
}

export interface ProxyStatus {
  running: boolean;
  port: number;
  mapping_count: number;
}

export interface ServicePort {
  name?: string;
  port: number;
  target_port: number;
  node_port?: number;
  protocol: string;
}

export interface ServiceInfo {
  name: string;
  service_type: string;
  cluster_ip: string;
  ports: ServicePort[];
}

export interface NodeInfo {
  name: string;
  ip: string;
}

export interface LoginResult {
  success: boolean;
  mfa_required?: boolean;
  message?: string;
}

export interface K8sForwardInfo {
  rules: ForwardRule[];
  mappings: ProxyMapping[];
}
