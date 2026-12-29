//! # 插件注册表
//!
//! 管理已安装插件的持久化元数据。
//! 注册表是一个 JSON 文件，记录了每个已安装插件的：
//! - 基本信息（ID、名称、版本等）
//! - 安装时间和启用状态
//! - 动态库文件路径和前端资源路径
//!
//! ## 与 PluginManager 的区别
//! - **PluginRegistry**: 持久化的元数据（文件），记录"哪些插件已安装"
//! - **PluginManager**: 运行时的实例管理（内存），管理"哪些插件已加载"
//!
//! 所有写操作（register_async/unregister_async）均通过临时文件 + rename
//! 原子持久化，崩溃不会损坏注册表。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// 已安装插件信息（持久化到 JSON 文件的结构）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledPlugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    /// `#[serde(default)]`: 如果 JSON 中没有这个字段，使用 Option 的默认值 None
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    /// 可选分类（来自 manifest.json，侧边栏分组展示用）
    #[serde(default)]
    pub category: Option<String>,
    /// 安装时间，使用 UTC 时间避免时区问题
    pub installed_at: chrono::DateTime<chrono::Utc>,
    /// `#[serde(default = "default_enabled")]` 自定义默认值函数
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// 前端资源目录的绝对路径
    pub assets_path: PathBuf,
    /// 动态库文件的绝对路径
    pub library_path: PathBuf,
}

/// 为 `enabled` 字段提供默认值
fn default_enabled() -> bool {
    true // 新安装的插件默认启用
}

/// 插件注册表 — 管理已安装插件的元数据
///
/// 底层是一个 JSON 文件 (`~/.worktools/config/installed-plugins.json`)，
/// 在内存中维护为 HashMap，每次修改后自动写入文件。
pub struct PluginRegistry {
    /// 注册表文件的路径
    registry_file: PathBuf,
    /// 已安装插件的内存映射
    installed: HashMap<String, InstalledPlugin>,
}

impl PluginRegistry {
    /// 异步版本的 new()，将同步 I/O 移到 spawn_blocking。
    /// 用于从 async 上下文调用时避免阻塞 tokio 运行时。
    pub async fn new_async() -> Result<Self> {
        let path = Self::default_registry_path()?;
        Self::with_path_async(path).await
    }

    /// 异步版本的 with_path()。
    pub async fn with_path_async(registry_file: PathBuf) -> Result<Self> {
        let rf = registry_file.clone();
        tokio::task::spawn_blocking(move || Self::with_path(rf))
            .await
            .map_err(|e| anyhow::anyhow!("注册表加载任务失败: {}", e))?
    }

    /// 使用指定路径创建注册表
    ///
    /// 如果文件已存在，从中加载；否则初始化为空的 HashMap。
    pub fn with_path(registry_file: PathBuf) -> Result<Self> {
        let installed = if registry_file.exists() {
            let content = fs::read_to_string(&registry_file).context("读取注册表文件失败")?;
            serde_json::from_str(&content).context("解析注册表文件失败")?
        } else {
            HashMap::new()
        };

        Ok(Self {
            registry_file,
            installed,
        })
    }

    /// 获取默认注册表文件路径: `~/.worktools/config/installed-plugins.json`
    fn default_registry_path() -> Result<PathBuf> {
        let config_dir = crate::paths::config_dir()?;
        fs::create_dir_all(&config_dir).context("创建配置目录失败")?;
        Ok(config_dir.join("installed-plugins.json"))
    }

    // ── 核心操作 ──

    /// 注册已安装的插件（添加或更新），并原子持久化到注册表文件
    pub async fn register_async(&mut self, plugin: InstalledPlugin) -> Result<()> {
        tracing::info!("注册插件: {} ({})", plugin.name, plugin.id);
        self.installed.insert(plugin.id.clone(), plugin);
        self.persist().await
    }

    /// 注销（移除）插件，并原子持久化到注册表文件
    pub async fn unregister_async(&mut self, plugin_id: &str) -> Result<()> {
        tracing::info!("注销插件: {}", plugin_id);
        self.installed.remove(plugin_id);
        self.persist().await
    }

    /// 原子持久化：临时文件 + rename，崩溃不会损坏注册表
    async fn persist(&self) -> Result<()> {
        let registry_file = self.registry_file.clone();
        let content = serde_json::to_string_pretty(&self.installed).context("序列化注册表失败")?;
        tokio::task::spawn_blocking(move || {
            let tmp_path = registry_file.with_extension("tmp");
            fs::write(&tmp_path, &content).context("写入临时注册表文件失败")?;
            fs::rename(&tmp_path, registry_file).context("重命名注册表文件失败")?;
            Ok(())
        })
        .await
        .map_err(|e| anyhow::anyhow!("注册表写入任务失败: {}", e))?
    }

    // ── 查询操作 ──

    /// 获取所有已安装插件列表
    pub fn get_installed(&self) -> Vec<InstalledPlugin> {
        self.installed.values().cloned().collect()
    }

    /// 根据 ID 获取插件信息
    /// 返回 `Option` — 插件可能不存在
    pub fn get(&self, plugin_id: &str) -> Option<InstalledPlugin> {
        self.installed.get(plugin_id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Helper to create a test InstalledPlugin with minimal fields.
    fn make_test_plugin(id: &str, temp_dir: &std::path::Path) -> InstalledPlugin {
        InstalledPlugin {
            id: id.to_string(),
            name: format!("Test {}", id),
            description: "Test plugin".to_string(),
            version: "1.0.0".to_string(),
            icon: None,
            author: None,
            homepage: None,
            category: None,
            installed_at: chrono::Utc::now(),
            enabled: true,
            assets_path: temp_dir.join(id).join("assets"),
            library_path: temp_dir.join(id).join("lib.so"),
        }
    }

    #[tokio::test]
    async fn test_register_and_unregister() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("test-registry.json");

        let mut registry = PluginRegistry {
            registry_file: registry_file.clone(),
            installed: HashMap::new(),
        };

        let plugin = InstalledPlugin {
            id: "test-plugin".to_string(),
            name: "Test Plugin".to_string(),
            description: "Test".to_string(),
            version: "1.0.0".to_string(),
            icon: Some("🔧".to_string()),
            author: None,
            homepage: None,
            category: None,
            installed_at: chrono::Utc::now(),
            enabled: true,
            assets_path: temp_dir.path().join("assets"),
            library_path: temp_dir.path().join("lib.so"),
        };

        // 测试注册
        registry.register_async(plugin).await.unwrap();
        assert!(registry.get("test-plugin").is_some());

        // 测试获取
        let retrieved = registry.get("test-plugin").unwrap();
        assert_eq!(retrieved.id, "test-plugin");

        // 测试注销
        registry.unregister_async("test-plugin").await.unwrap();
        assert!(registry.get("test-plugin").is_none());
    }

    #[tokio::test]
    async fn test_register_persists_to_file() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("registry.json");

        let mut registry = PluginRegistry {
            registry_file: registry_file.clone(),
            installed: HashMap::new(),
        };
        registry
            .register_async(make_test_plugin("persist-test", temp_dir.path()))
            .await
            .unwrap();

        // File should exist
        assert!(registry_file.exists());

        // Reload from file
        let reloaded = PluginRegistry::with_path(registry_file).unwrap();
        assert!(reloaded.get("persist-test").is_some());
        let p = reloaded.get("persist-test").unwrap();
        assert_eq!(p.name, "Test persist-test");
    }

    #[test]
    fn test_with_path_loads_existing_file() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("existing.json");

        // Pre-write a valid registry file
        let data = serde_json::json!({
            "alpha": {
                "id": "alpha",
                "name": "Alpha Plugin",
                "description": "desc",
                "version": "2.0.0",
                "installed_at": "2026-01-01T00:00:00Z",
                "enabled": true,
                "assets_path": "/tmp/assets",
                "library_path": "/tmp/lib.so"
            }
        });
        std::fs::write(&registry_file, serde_json::to_string_pretty(&data).unwrap()).unwrap();

        let registry = PluginRegistry::with_path(registry_file).unwrap();
        assert!(registry.get("alpha").is_some());
        assert_eq!(registry.get("alpha").unwrap().version, "2.0.0");
    }

    #[test]
    fn test_with_path_empty_when_missing() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("nonexistent.json");

        let registry = PluginRegistry::with_path(registry_file).unwrap();
        assert!(registry.get("anything").is_none());
        assert!(registry.get_installed().is_empty());
    }

    #[tokio::test]
    async fn test_get_installed_returns_all() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("multi.json");

        let mut registry = PluginRegistry {
            registry_file,
            installed: HashMap::new(),
        };
        for id in ["a", "b", "c"] {
            registry.register_async(make_test_plugin(id, temp_dir.path())).await.unwrap();
        }

        let all = registry.get_installed();
        assert_eq!(all.len(), 3);
        let ids: Vec<&str> = all.iter().map(|p| p.id.as_str()).collect();
        assert!(ids.contains(&"a"));
        assert!(ids.contains(&"b"));
        assert!(ids.contains(&"c"));
    }

    #[test]
    fn test_get_returns_none_for_missing() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("empty.json");

        let registry = PluginRegistry {
            registry_file,
            installed: HashMap::new(),
        };
        assert!(registry.get("nonexistent").is_none());
    }

    #[tokio::test]
    async fn test_with_path_async_loads_file() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("async-test.json");

        let data = serde_json::json!({
            "beta": {
                "id": "beta",
                "name": "Beta Plugin",
                "description": "desc",
                "version": "3.0.0",
                "installed_at": "2026-06-01T00:00:00Z",
                "enabled": false,
                "assets_path": "/tmp/assets",
                "library_path": "/tmp/lib.so"
            }
        });
        std::fs::write(&registry_file, serde_json::to_string(&data).unwrap()).unwrap();

        let registry = PluginRegistry::with_path_async(registry_file)
            .await
            .unwrap();
        let beta = registry.get("beta").unwrap();
        assert_eq!(beta.version, "3.0.0");
        assert!(!beta.enabled);
    }

    #[tokio::test]
    async fn test_with_path_async_empty_when_missing() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("nonexistent-async.json");

        let registry = PluginRegistry::with_path_async(registry_file)
            .await
            .unwrap();
        assert!(registry.get_installed().is_empty());
    }

    #[tokio::test]
    async fn test_register_async_persists() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("reg-async.json");

        let mut registry = PluginRegistry {
            registry_file: registry_file.clone(),
            installed: HashMap::new(),
        };

        let plugin = make_test_plugin("async-reg", temp_dir.path());
        registry.register_async(plugin).await.unwrap();

        // Verify persistence: reload from file
        let reloaded = PluginRegistry::with_path(registry_file).unwrap();
        assert_eq!(reloaded.get("async-reg").unwrap().name, "Test async-reg");
    }

    #[tokio::test]
    async fn test_unregister_async_persists() {
        let temp_dir = TempDir::new().unwrap();
        let registry_file = temp_dir.path().join("unreg-async.json");

        let mut registry = PluginRegistry {
            registry_file: registry_file.clone(),
            installed: HashMap::new(),
        };

        registry
            .register_async(make_test_plugin("to-remove", temp_dir.path()))
            .await
            .unwrap();
        registry.unregister_async("to-remove").await.unwrap();

        // Verify persistence: reload from file
        let reloaded = PluginRegistry::with_path(registry_file).unwrap();
        assert!(reloaded.get("to-remove").is_none());
    }
}
