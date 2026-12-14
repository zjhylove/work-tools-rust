//! # SQL 控制台数据存储
//!
//! 连接配置（密码密文）+ 查询历史，PluginStorage JSON 原子写入。
//! 历史列表操作抽成纯函数（`push_entry`/`remove_entry`）便于单测，
//! 结构体方法只负责 load/save 编排。

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use worktools_plugin_api::storage::PluginStorage;

pub const MAX_HISTORY: usize = 50;

/// 数据库类型（serde 小写：mysql / postgresql）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseType {
    #[default]
    MySQL,
    PostgreSQL,
}

impl DatabaseType {
    pub fn default_port(&self) -> u16 {
        match self {
            DatabaseType::MySQL => 3306,
            DatabaseType::PostgreSQL => 5432,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            DatabaseType::MySQL => "mysql",
            DatabaseType::PostgreSQL => "postgresql",
        }
    }
}

/// 连接配置（password 恒为密文；对外列表/返回一律经 `masked` 脱敏）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionConfig {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub db_type: DatabaseType,
    #[serde(default = "default_host")]
    pub host: String,
    pub port: u16,
    pub database: String,
    #[serde(default = "default_username")]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub created_at: u64,
}

fn default_host() -> String {
    "localhost".to_string()
}

fn default_username() -> String {
    "root".to_string()
}

impl ConnectionConfig {
    /// 连接串（password 为明文参数，调用方解密后传入；特殊字符 URL 编码）
    pub fn to_connection_string(&self, password: &str) -> String {
        let user = urlencoding::encode(&self.username);
        let enc = urlencoding::encode(password);
        match self.db_type {
            DatabaseType::MySQL => {
                format!("mysql://{user}:{enc}@{}:{}/{}", self.host, self.port, self.database)
            }
            DatabaseType::PostgreSQL => {
                format!("postgresql://{user}:{enc}@{}:{}/{}", self.host, self.port, self.database)
            }
        }
    }

    /// 对外脱敏：清空密文字段
    pub fn masked(mut self) -> Self {
        self.password = String::new();
        self
    }
}

/// 查询历史条目（只记成功查询）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryHistoryEntry {
    pub id: String,
    pub db_type: DatabaseType,
    pub connection_name: String,
    pub sql: String,
    pub duration_ms: u64,
    pub rows: usize,
    /// Unix 秒
    pub created_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SqlConsoleData {
    pub version: u32,
    pub connections: Vec<ConnectionConfig>,
    /// 队首为最新
    pub history: Vec<QueryHistoryEntry>,
}

/// 生成条目 id：毫秒时间戳 + 纳秒后缀（同毫秒内也不重复）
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
pub fn push_entry(mut entries: Vec<QueryHistoryEntry>, entry: QueryHistoryEntry) -> Vec<QueryHistoryEntry> {
    entries.insert(0, entry);
    entries.truncate(MAX_HISTORY);
    entries
}

/// 删除指定 id 条目，返回是否删除到（纯函数）
pub fn remove_entry(entries: &mut Vec<QueryHistoryEntry>, id: &str) -> bool {
    let before = entries.len();
    entries.retain(|e| e.id != id);
    entries.len() != before
}

pub struct SqlConsoleStorage {
    storage: PluginStorage,
}

impl SqlConsoleStorage {
    pub fn new() -> Self {
        Self {
            storage: PluginStorage::new("sql-console", "sql-console.json"),
        }
    }

    fn load(&self) -> Result<SqlConsoleData> {
        self.storage.load_json()
    }

    fn save(&self, data: &SqlConsoleData) -> Result<()> {
        self.storage.save_json(data)
    }

    // ── 连接 ──

    /// 保存连接（name 唯一性校验）；password 已是密文
    pub fn save_connection(&self, config: ConnectionConfig) -> Result<ConnectionConfig> {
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

    pub fn list_connections(&self) -> Result<Vec<ConnectionConfig>> {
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

    pub fn add_history(&self, entry: QueryHistoryEntry) -> Result<Vec<QueryHistoryEntry>> {
        let mut data = self.load()?;
        data.history = push_entry(data.history, entry);
        self.save(&data)?;
        Ok(data.history)
    }

    pub fn list_history(&self) -> Result<Vec<QueryHistoryEntry>> {
        Ok(self.load()?.history)
    }

    pub fn delete_history(&self, id: &str) -> Result<Vec<QueryHistoryEntry>> {
        let mut data = self.load()?;
        remove_entry(&mut data.history, id);
        self.save(&data)?;
        Ok(data.history)
    }

    pub fn clear_history(&self) -> Result<Vec<QueryHistoryEntry>> {
        let mut data = self.load()?;
        data.history.clear();
        self.save(&data)?;
        Ok(Vec::new())
    }
}

impl Default for SqlConsoleStorage {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> QueryHistoryEntry {
        QueryHistoryEntry {
            id: id.into(),
            db_type: DatabaseType::MySQL,
            connection_name: "e2e".into(),
            sql: "SELECT 1".into(),
            duration_ms: 1,
            rows: 1,
            created_at: 0,
        }
    }

    #[test]
    fn push_keeps_newest_and_trims_oldest() {
        let entries: Vec<QueryHistoryEntry> = (0..MAX_HISTORY).map(|i| entry(&i.to_string())).collect();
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
    fn connection_string_encodes_password() {
        let c = ConnectionConfig {
            id: "1".into(),
            name: "t".into(),
            db_type: DatabaseType::MySQL,
            host: "127.0.0.1".into(),
            port: 3306,
            database: "wt".into(),
            username: "root".into(),
            password: String::new(),
            created_at: 0,
        };
        assert_eq!(
            c.to_connection_string("p@ss/w:d"),
            "mysql://root:p%40ss%2Fw%3Ad@127.0.0.1:3306/wt"
        );
        let mut pg = c.clone();
        pg.db_type = DatabaseType::PostgreSQL;
        pg.port = 5432;
        assert_eq!(
            pg.to_connection_string("x"),
            "postgresql://root:x@127.0.0.1:5432/wt"
        );
    }

    #[test]
    fn masked_clears_password() {
        let mut c = ConnectionConfig {
            id: "1".into(),
            name: "t".into(),
            db_type: DatabaseType::MySQL,
            host: "h".into(),
            port: 3306,
            database: "d".into(),
            username: "u".into(),
            password: "cipher".into(),
            created_at: 0,
        };
        assert_eq!(c.password, "cipher");
        c = c.masked();
        assert_eq!(c.password, "");
    }
}
