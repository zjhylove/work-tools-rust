//! 请求历史：`PluginStorage` JSON 持久化，保留最近 [`MAX_HISTORY`] 条。
//!
//! 列表操作抽成纯函数（`push_entry` / `remove_entry`）便于单测，
//! 结构体方法只负责 load/save 编排。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use worktools_plugin_api::storage::PluginStorage;

pub const MAX_HISTORY: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub duration_ms: u64,
    /// Unix 秒
    pub created_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct HistoryData {
    /// 队首为最新
    pub entries: Vec<HistoryEntry>,
}

/// 历史条目 id：毫秒时间戳 + 纳秒后缀（同毫秒内也不重复）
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
pub fn push_entry(mut entries: Vec<HistoryEntry>, entry: HistoryEntry) -> Vec<HistoryEntry> {
    entries.insert(0, entry);
    entries.truncate(MAX_HISTORY);
    entries
}

/// 删除指定 id 条目，返回是否删除到（纯函数）
pub fn remove_entry(entries: &mut Vec<HistoryEntry>, id: &str) -> bool {
    let before = entries.len();
    entries.retain(|e| e.id != id);
    entries.len() != before
}

pub struct HistoryStorage {
    storage: PluginStorage,
}

impl HistoryStorage {
    pub fn new() -> Self {
        Self {
            storage: PluginStorage::new("http-client", "http-client.json"),
        }
    }

    pub fn load(&self) -> Result<HistoryData> {
        self.storage.load_json()
    }

    pub fn save(&self, data: &HistoryData) -> Result<()> {
        self.storage.save_json(data)
    }

    /// 追加一条并返回截断后的完整列表
    pub fn add(&self, entry: HistoryEntry) -> Result<Vec<HistoryEntry>> {
        let mut data = self.load()?;
        data.entries = push_entry(data.entries, entry);
        self.save(&data)?;
        Ok(data.entries)
    }

    /// 删除一条并返回最新列表
    pub fn delete(&self, id: &str) -> Result<Vec<HistoryEntry>> {
        let mut data = self.load()?;
        remove_entry(&mut data.entries, id);
        self.save(&data)?;
        Ok(data.entries)
    }

    pub fn clear(&self) -> Result<Vec<HistoryEntry>> {
        self.save(&HistoryData::default())?;
        Ok(Vec::new())
    }
}

impl Default for HistoryStorage {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> HistoryEntry {
        HistoryEntry {
            id: id.into(),
            method: "GET".into(),
            url: format!("http://x/{id}"),
            status: 200,
            duration_ms: 1,
            created_at: 0,
        }
    }

    #[test]
    fn push_keeps_newest_and_trims_oldest() {
        let entries: Vec<HistoryEntry> = (0..MAX_HISTORY).map(|i| entry(&i.to_string())).collect();
        let entries = push_entry(entries, entry("new"));
        assert_eq!(entries.len(), MAX_HISTORY);
        assert_eq!(entries[0].id, "new");
        // 最老的一条（队尾）被截断
        assert!(entries.iter().all(|e| e.id != "49"));
        assert!(entries.iter().any(|e| e.id == "48"));
    }

    #[test]
    fn remove_by_id() {
        let mut entries = vec![entry("a"), entry("b")];
        assert!(remove_entry(&mut entries, "a"));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "b");
        // 不存在的 id：无变化
        assert!(!remove_entry(&mut entries, "zzz"));
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn entry_id_has_suffix() {
        let a = new_entry_id();
        let b = new_entry_id();
        assert_ne!(a, b);
        assert!(a.contains('-'));
    }
}
