//! # K8s 转发数据模型
//!
//! 定义了 K8s 端口转发插件所有的数据结构。
//!
//! ## Rust 知识点: serde 序列化控制
//! - `#[serde(default)]`: 反序列化时缺失字段使用 Default 值
//! - `#[serde(default = "fn_name")]`: 使用自定义函数提供默认值
//! - `#[serde(skip_serializing_if = "Option::is_none")]`: None 时不序列化该字段
//! - `#[serde(rename_all = "...")]`: 批量重命名字段

use serde::{Deserialize, Serialize};

/// 转发规则类型
/// `#[derive(PartialEq, Eq)]` 使枚举可以比较相等性（== / !=）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RuleType {
    Manual, // 手动创建的转发规则
    K8s,    // 通过 Kuboard 自动创建的 K8s 转发规则
}

/// 端口转发规则
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForwardRule {
    pub id: String,
    pub name: String,
    #[serde(default = "default_local_host")] // 默认 "127.0.0.1"
    pub local_host: String,
    pub local_port: u16,     // 本地监听端口
    pub remote_host: String, // 远程目标主机
    pub remote_port: u16,    // 远程目标端口
    pub rule_type: RuleType,
    // 以下字段仅在 K8s 类型时有值
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cluster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// 按服务转发（节点 NodePort）时的服务名（alias 迁移老版本 pod 规则数据）
    #[serde(skip_serializing_if = "Option::is_none", alias = "pod_name")]
    pub service_name: Option<String>,
    #[serde(default)]
    pub ssh_connection_id: String,
}

fn default_local_host() -> String {
    "127.0.0.1".to_string()
}

/// HTTP 代理映射（域名 → 本地端口）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyMapping {
    pub domain: String,  // 请求的域名
    pub target: String,  // 转发目标地址（如 "127.0.0.1:10001"）
    pub rule_id: String, // 关联的转发规则 ID
    #[serde(default = "default_true")]
    pub editable: bool, // 是否可编辑（Pod 地址为 true，别名为 false）
}

fn default_true() -> bool {
    true
}

/// SSH 连接配置（加密存储密码）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshConfig {
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16, // 默认为 SSH 标准端口 22
    pub username: String,
    pub password: String, // 加密后的密码
}

/// SSH 连接配置（支持多个连接）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshConnection {
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub username: String,
    pub password: String, // 加密存储
}

fn default_ssh_port() -> u16 {
    22
}

/// Kuboard 连接配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KuboardConfig {
    pub url: String,
    pub username: String,
    pub password: String, // 加密后的密码
}

/// HTTP 代理配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    #[serde(default = "default_proxy_port")]
    pub port: u16, // 默认为 8080
}

fn default_proxy_port() -> u16 {
    8080
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            port: default_proxy_port(),
        }
    }
}

/// 插件持久化数据结构（顶层）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginData {
    #[serde(default)]
    pub ssh_connections: Vec<SshConnection>,
    #[serde(default)]
    pub ssh: Option<SshConfig>, // legacy, kept for migration
    #[serde(default)]
    pub kuboard: Option<KuboardConfig>,
    #[serde(default)]
    pub proxy: ProxyConfig,
    #[serde(default)]
    pub forward_rules: Vec<ForwardRule>,
    /// 加密版本：0 = v1（固定种子），1 = 主密钥（系统凭据库）
    #[serde(default)]
    pub enc_version: u8,
    /// K8s 页上次选择（集群/命名空间/节点/SSH 连接/本地端口），登录后自动恢复
    #[serde(default)]
    pub ui: Option<UiState>,
}

impl PluginData {
    /// 把 v1 固定种子加密的密码字段迁移到主密钥加密。
    /// 返回是否发生迁移（调用方负责持久化）。
    pub fn migrate_encryption(&mut self) -> anyhow::Result<bool> {
        if self.enc_version >= 1 {
            return Ok(false);
        }
        for conn in &mut self.ssh_connections {
            conn.password = crate::crypto::migrate(&conn.password)
                .map_err(|e| anyhow::anyhow!("迁移 SSH 连接 {} 的密码失败: {}", conn.id, e))?;
        }
        if let Some(ssh) = &mut self.ssh {
            ssh.password = crate::crypto::migrate(&ssh.password)?;
        }
        if let Some(kuboard) = &mut self.kuboard {
            kuboard.password = crate::crypto::migrate(&kuboard.password)
                .map_err(|e| anyhow::anyhow!("迁移 Kuboard 连接的密码失败: {}", e))?;
        }
        self.enc_version = 1;
        Ok(true)
    }

    /// Migrate legacy single-SSH format to multi-SSH format.
    /// Returns true if migration occurred.
    pub fn migrate_legacy(&mut self) -> bool {
        if !self.ssh_connections.is_empty() || self.ssh.is_none() {
            return false;
        }
        let old = self.ssh.take().unwrap();
        let conn_id = uuid::Uuid::new_v4().to_string();
        let conn = SshConnection {
            name: old.host.clone(),
            host: old.host,
            port: old.port,
            username: old.username,
            password: old.password,
            id: conn_id.clone(),
        };
        for rule in &mut self.forward_rules {
            if rule.ssh_connection_id.is_empty() {
                rule.ssh_connection_id = conn_id.clone();
            }
        }
        self.ssh_connections.push(conn);
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UiState {
    #[serde(default)]
    pub cluster: Option<String>,
    #[serde(default)]
    pub namespace: Option<String>,
    #[serde(default)]
    pub node_ip: Option<String>,
    #[serde(default)]
    pub ssh_connection_id: Option<String>,
    #[serde(default)]
    pub local_port: Option<u16>,
}

impl Default for PluginData {
    fn default() -> Self {
        Self {
            ssh_connections: vec![],
            ssh: None,
            kuboard: None,
            proxy: ProxyConfig { port: 8080 },
            forward_rules: vec![],
            enc_version: 0,
            ui: None,
        }
    }
}

// ── K8s 实体 ──

fn default_protocol() -> String {
    "TCP".to_string()
}

/// K8s Service 端口
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServicePortInfo {
    #[serde(default)]
    pub name: Option<String>,
    pub port: u16, // Service 端口
    #[serde(default)]
    pub target_port: u16, // 容器端口
    #[serde(default)]
    pub node_port: Option<u16>, // NodePort（仅 NodePort/LoadBalancer 类型有值）
    #[serde(default = "default_protocol")]
    pub protocol: String,
}

/// K8s Service 信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceInfo {
    pub name: String,
    #[serde(rename = "service_type")]
    pub service_type: String, // ClusterIP / NodePort / LoadBalancer
    pub cluster_ip: String,
    #[serde(default)]
    pub ports: Vec<ServicePortInfo>,
}

/// K8s 节点信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeInfo {
    pub name: String,
    pub ip: String,
}

// ── 状态类型 ──

/// SSH 连接状态
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum SshConnectionState {
    Connected,
    Disconnected,
    Reconnecting,
}

/// 重连元信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReconnectInfo {
    pub retry_count: u32,
    pub max_retries: u32,
    pub next_retry_at: u64, // Unix 时间戳（秒）
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshStatus {
    pub connected: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    #[serde(default = "default_connection_state")]
    pub status: SshConnectionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reconnect_info: Option<ReconnectInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_name: Option<String>,
}

fn default_connection_state() -> SshConnectionState {
    SshConnectionState::Disconnected
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KuboardStatus {
    pub logged_in: bool,
    pub url: Option<String>,
    pub username: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyStatus {
    pub running: bool,
    pub port: u16,
    pub mapping_count: usize,
}

/// Kuboard 登录结果
#[derive(Debug, Serialize, Deserialize)]
pub struct LoginResult {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mfa_required: Option<bool>, // 是否需要 MFA 验证
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// K8s 转发信息汇总
#[derive(Debug, Serialize, Deserialize)]
pub struct K8sForwardInfo {
    pub rules: Vec<ForwardRule>,
    pub mappings: Vec<ProxyMapping>,
}
