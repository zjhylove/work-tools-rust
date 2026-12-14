//! # SQL 控制台数据存储（ssh-session 版）
//!
//! SSH 连接（凭据密文存储）+ 命令历史，PluginStorage JSON 原子写入。
//! 历史列表操作抽成纯函数便于单测。

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use worktools_plugin_api::storage::PluginStorage;

pub const MAX_HISTORY: usize = 50;

/// 认证类型（serde 小写：password / key）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AuthType {
    #[default]
    Password,
    Key,
}

/// SSH 连接配置（secret/key 密文存储；对外一律脱敏）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshConnection {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub username: String,
    pub auth_type: AuthType,
    /// 密文：password 认证 = 口令；key 认证 = 私钥口令（可能为空）
    #[serde(default)]
    pub secret: String,
    /// key 认证的私钥文件路径（非敏感，明文存储）
    #[serde(default)]
    pub key_path: String,
    #[serde(default)]
    pub created_at: u64,
}

fn default_port() -> u16 {
    22
}

impl SshConnection {
    /// 对外脱敏：清空密文字段
    pub fn masked(mut self) -> Self {
        self.secret = String::new();
        self
    }
}

/// 命令历史条目（只记已完成的执行，含非零退出码）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandHistoryEntry {
    pub id: String,
    pub connection_name: String,
    pub command: String,
    pub exit_code: i32,
    pub duration_ms: u64,
    /// Unix 秒
    pub created_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SshData {
    pub version: u32,
    pub connections: Vec<SshConnection>,
    /// 队首为最新
    pub history: Vec<CommandHistoryEntry>,
}

/// 生成条目 id：毫秒时间戳 + 纳秒后缀
pub fn new_entry_id() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}-{:06}", now.as_millis(), now.subsec_nanos())
}

/// 当前 Unix 秒
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 插入队首并截断到 MAX_HISTORY（纯函数）
pub fn push_entry(
    mut entries: Vec<CommandHistoryEntry>,
    entry: CommandHistoryEntry,
) -> Vec<CommandHistoryEntry> {
    entries.insert(0, entry);
    entries.truncate(MAX_HISTORY);
    entries
}

/// 删除指定 id 条目，返回是否删除到（纯函数）
pub fn remove_entry(entries: &mut Vec<CommandHistoryEntry>, id: &str) -> bool {
    let before = entries.len();
    entries.retain(|e| e.id != id);
    entries.len() != before
}

pub struct SshStorage {
    storage: PluginStorage,
}

impl SshStorage {
    pub fn new() -> Self {
        Self {
            storage: PluginStorage::new("ssh-session", "ssh-session.json"),
        }
    }

    fn load(&self) -> Result<SshData> {
        self.storage.load_json()
    }

    fn save(&self, data: &SshData) -> Result<()> {
        self.storage.save_json(data)
    }

    // ── 连接 ──

    /// 保存连接（name 唯一性校验）；secret 已是密文
    pub fn save_connection(&self, config: SshConnection) -> Result<SshConnection> {
        let mut data = self.load()?;
        if data
            .connections
            .iter()
            .any(|c| c.name == config.name && c.id != config.id)
        {
            return Err(anyhow!("连接名称已存在: {}", config.name));
        }
        if let Some(slot) = data.connections.iter_mut().find(|c| c.id == config.id) {
            *slot = config.clone();
        } else {
            data.connections.push(config.clone());
        }
        self.save(&data)?;
        Ok(config)
    }

    pub fn list_connections(&self) -> Result<Vec<SshConnection>> {
        Ok(self.load()?.connections)
    }

    pub fn delete_connection(&self, id: &str) -> Result<bool> {
        let mut data = self.load()?;
        let before = data.connections.len();
        data.connections.retain(|c| c.id != id);
        let removed = data.connections.len() != before;
        if removed {
            self.save(&data)?;
        }
        Ok(removed)
    }

    // ── 历史 ──

    pub fn add_history(&self, entry: CommandHistoryEntry) -> Result<Vec<CommandHistoryEntry>> {
        let mut data = self.load()?;
        data.history = push_entry(data.history, entry);
        self.save(&data)?;
        Ok(data.history)
    }

    pub fn list_history(&self) -> Result<Vec<CommandHistoryEntry>> {
        Ok(self.load()?.history)
    }

    pub fn delete_history(&self, id: &str) -> Result<Vec<CommandHistoryEntry>> {
        let mut data = self.load()?;
        remove_entry(&mut data.history, id);
        self.save(&data)?;
        Ok(data.history)
    }

    pub fn clear_history(&self) -> Result<Vec<CommandHistoryEntry>> {
        let mut data = self.load()?;
        data.history.clear();
        self.save(&data)?;
        Ok(Vec::new())
    }
}

impl Default for SshStorage {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> CommandHistoryEntry {
        CommandHistoryEntry {
            id: id.into(),
            connection_name: "srv1".into(),
            command: "echo hi".into(),
            exit_code: 0,
            duration_ms: 12,
            created_at: 0,
        }
    }

    #[test]
    fn push_keeps_newest_and_trims_oldest() {
        let entries: Vec<CommandHistoryEntry> =
            (0..MAX_HISTORY).map(|i| entry(&i.to_string())).collect();
        let entries = push_entry(entries, entry("new"));
        assert_eq!(entries.len(), MAX_HISTORY);
        assert_eq!(entries[0].id, "new");
        assert!(entries.iter().all(|e| e.id != "49"));
    }

    #[test]
    fn remove_by_id() {
        let mut entries = vec![entry("a"), entry("b")];
        assert!(remove_entry(&mut entries, "a"));
        assert!(!remove_entry(&mut entries, "zzz"));
    }

    #[test]
    fn masked_clears_secret() {
        let mut c = SshConnection {
            id: "1".into(),
            name: "t".into(),
            host: "h".into(),
            port: 22,
            username: "u".into(),
            auth_type: AuthType::Password,
            secret: "cipher".into(),
            key_path: String::new(),
            created_at: 0,
        };
        assert_eq!(c.secret, "cipher");
        c = c.masked();
        assert_eq!(c.secret, "");
    }

    #[test]
    fn auth_type_serde_roundtrip() {
        let c: SshConnection = serde_json::from_str(
            r#"{"name":"n","host":"h","username":"u","auth_type":"key","key_path":"/k"}"#,
        )
        .unwrap();
        assert_eq!(c.auth_type, AuthType::Key);
        assert_eq!(c.port, 22); // 默认端口
        assert_eq!(serde_json::to_string(&c.auth_type).unwrap(), r#""key""#);
    }
}
