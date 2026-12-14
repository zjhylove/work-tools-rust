//! # 最近文件存储
//!
//! PluginStorage JSON 持久化，保留最近 [`MAX_RECENT`] 个文件（按路径去重，
//! 重新打开即前移）。列表操作抽成纯函数便于单测。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use worktools_plugin_api::storage::PluginStorage;

pub const MAX_RECENT: usize = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentFile {
    pub path: String,
    pub size: u64,
    /// Unix 秒
    pub opened_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct RecentData {
    /// 队首为最新
    pub entries: Vec<RecentFile>,
}

/// 插入队首（按路径去重）并截断（纯函数）
pub fn push_recent(mut entries: Vec<RecentFile>, entry: RecentFile) -> Vec<RecentFile> {
    entries.retain(|e| e.path != entry.path);
    entries.insert(0, entry);
    entries.truncate(MAX_RECENT);
    entries
}

/// 删除指定路径条目，返回是否删除到（纯函数）
pub fn remove_recent(entries: &mut Vec<RecentFile>, path: &str) -> bool {
    let before = entries.len();
    entries.retain(|e| e.path != path);
    entries.len() != before
}

/// 当前 Unix 秒
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub struct RecentStorage {
    storage: PluginStorage,
}

impl RecentStorage {
    pub fn new() -> Self {
        Self {
            storage: PluginStorage::new("log-viewer", "log-viewer.json"),
        }
    }

    pub fn load(&self) -> Result<RecentData> {
        self.storage.load_json()
    }

    /// 记录一次打开并返回最新列表
    pub fn record(&self, path: &str, size: u64, opened_at: u64) -> Result<Vec<RecentFile>> {
        let mut data = self.load()?;
        data.entries = push_recent(
            data.entries,
            RecentFile {
                path: path.to_string(),
                size,
                opened_at,
            },
        );
        self.storage.save_json(&data)?;
        Ok(data.entries)
    }

    pub fn list(&self) -> Result<Vec<RecentFile>> {
        Ok(self.load()?.entries)
    }

    pub fn remove(&self, path: &str) -> Result<Vec<RecentFile>> {
        let mut data = self.load()?;
        remove_recent(&mut data.entries, path);
        self.storage.save_json(&data)?;
        Ok(data.entries)
    }

    pub fn clear(&self) -> Result<Vec<RecentFile>> {
        self.storage.save_json(&RecentData::default())?;
        Ok(Vec::new())
    }
}

impl Default for RecentStorage {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> RecentFile {
        RecentFile {
            path: path.into(),
            size: 1,
            opened_at: 0,
        }
    }

    #[test]
    fn push_dedupes_and_fronts() {
        let entries = vec![entry("a"), entry("b"), entry("c")];
        let entries = push_recent(entries, entry("b")); // b 重新打开 → 前移
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, "b");
        assert_eq!(entries[1].path, "a");
    }

    #[test]
    fn push_truncates_to_max() {
        let entries: Vec<RecentFile> = (0..MAX_RECENT).map(|i| entry(&i.to_string())).collect();
        let entries = push_recent(entries, entry("new"));
        assert_eq!(entries.len(), MAX_RECENT);
        assert_eq!(entries[0].path, "new");
        assert!(entries.iter().all(|e| e.path != "9"));
    }

    #[test]
    fn remove_by_path() {
        let mut entries = vec![entry("a"), entry("b")];
        assert!(remove_recent(&mut entries, "a"));
        assert!(!remove_recent(&mut entries, "zzz"));
    }
}
