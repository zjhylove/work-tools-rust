//! # 密码管理器插件
//!
//! 本地加密存储和管理密码。实现 Plugin trait，通过动态库加载到主程序。
//!
//! ## 数据流
//! ```
//! 用户输入 → 前端 JS → pluginAPI.call("add_password", {...})
//!   → Tauri IPC → PluginManager → handle_call("add_password", params)
//!   → AES 加密密码 → JSON 文件存储
//! ```
//!
//! ## Rust 知识点
//! - `#[no_mangle]`: 禁止 Rust 的名称修饰，使 C 代码可以找到这个函数
//! - `extern "C"`: 使用 C 语言调用约定（ABI）
//! - `Box::leak`: 故意"泄漏"内存，将所有权转移给调用方
//! - `serde_json::json!`: 创建 JSON 值的宏

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use worktools_plugin_api::{storage::PluginStorage, Plugin};
mod crypto;
use crypto::{decrypt_password, encrypt_password};

/// 密码条目（加密存储版本）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordEntry {
    pub id: String,
    pub url: Option<String>,
    pub service: String,
    pub username: String,
    pub password: String,
    pub created_at: String,
    pub updated_at: Option<String>,
}

/// 数据存储结构
#[derive(Debug, Default, Serialize, Deserialize)]
struct PasswordData {
    entries: Vec<PasswordEntry>,
    /// 加密版本：0 = v1（固定种子 + 明文回退），1 = 主密钥（系统凭据库）
    #[serde(default)]
    enc_version: u8,
}

/// 密码管理器插件
pub struct PasswordManager;

impl PasswordManager {
    /// 获取数据存储实例
    fn storage() -> PluginStorage {
        PluginStorage::new("password-manager", "password-manager.json")
    }

    /// 加载数据，并在首次访问时把 v1 数据迁移到主密钥加密。
    ///
    /// 迁移一次性完成：逐条解出旧值（v1 固定种子 GCM/ECB，或 v1 明文回退
    /// 的产物），用系统凭据库主密钥重加密后写回。凭据库不可用时迁移失败
    /// 并向上传播 —— 宁可插件不可用，也不让密码回退到弱保护或明文存储。
    fn load_data() -> Result<PasswordData> {
        let mut data: PasswordData = Self::storage().load_json()?;
        if data.enc_version < 1 {
            let master = crypto::master_seed()?.to_string();
            for entry in &mut data.entries {
                entry.password = crypto::migrate_password_value(&master, &entry.password)
                    .map_err(|e| anyhow::anyhow!("迁移密码条目 {} 失败: {}", entry.id, e))?;
            }
            data.enc_version = 1;
            Self::save_data(&data)?;
            tracing::info!(count = data.entries.len(), "密码数据已迁移到主密钥加密");
        }
        Ok(data)
    }

    /// 保存数据（保留 salt 和 validation_token 字段不被覆盖）
    fn save_data(data: &PasswordData) -> Result<()> {
        Self::storage().save_json_preserving(data, &["salt", "validation_token"])
    }
}

/// 实现 Plugin trait — 密码管理器的核心行为
impl Plugin for PasswordManager {
    fn id(&self) -> &str {
        "password-manager"
    }
    fn name(&self) -> &str {
        "密码管理器"
    }
    fn description(&self) -> &str {
        "本地安全存储和管理密码"
    }
    fn version(&self) -> &str {
        "1.0.0"
    }
    fn icon(&self) -> &str {
        "🔐"
    }

    fn get_view(&self) -> String {
        // 插件使用独立前端资源（assets/index.html），这个方法只是占位符
        "<div>插件前端资源加载中...</div>".to_string()
    }

    /// 处理来自前端的方法调用
    ///
    /// ## Rust 知识点: 模式匹配 + 错误处理
    /// `match method { ... _ => Err(...) }` 确保所有方法都被处理。
    /// `?` 操作符在 Ok 时解包，在 Err 时立即返回错误。
    fn handle_call(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        match method {
            // ── 列出所有密码 ──
            "list_passwords" => {
                let data = Self::load_data()?;
                // 在返回给前端前解密密码
                let entries: Vec<Value> = data
                    .entries
                    .into_iter()
                    .map(|entry| {
                        // 解密失败（数据损坏/密钥不匹配）时返回 null 并标记，
                        // 不让单条坏数据拖垮整个列表，也绝不回退返回密文原样
                        let (password, decrypt_failed) =
                            match decrypt_password(&entry.password) {
                                Ok(plain) => (serde_json::Value::String(plain), false),
                                Err(e) => {
                                    tracing::warn!(id = %entry.id, "密码解密失败: {}", e);
                                    (serde_json::Value::Null, true)
                                }
                            };

                        serde_json::json!({
                            "id": entry.id,
                            "url": entry.url.as_deref().unwrap_or_default(),
                            "service": entry.service,
                            "username": entry.username,
                            "password": password, // 解密后的明文（仅在前端显示）；失败为 null
                            "decrypt_failed": decrypt_failed,
                            "created_at": entry.created_at,
                            "updated_at": entry.updated_at.as_deref().unwrap_or_default(),
                        })
                    })
                    .collect();
                // 直接返回数组（不包装在对象中），前端可以直接遍历
                Ok(serde_json::to_value(entries)?)
            }

            // ── 添加密码 ──
            "add_password" => {
                // 从 JSON params 中提取字段
                // `and_then(|v| v.as_str())` 先检查是否为字符串，再取出值
                let service = params
                    .get("service")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("缺少 service 参数"))?;

                let username = params
                    .get("username")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("缺少 username 参数"))?;

                let password = params
                    .get("password")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("缺少 password 参数"))?;

                let url = params.get("url").and_then(|v| v.as_str());

                // 加密后存储；加密失败直接报错，绝不回退明文
                let encrypted_password = encrypt_password(password)?;

                let entry = PasswordEntry {
                    id: uuid::Uuid::new_v4().to_string(), // 生成唯一 ID
                    url: url.map(|s| s.to_string()),
                    service: service.to_string(),
                    username: username.to_string(),
                    password: encrypted_password,
                    created_at: chrono::Utc::now().to_rfc3339(),
                    updated_at: None,
                };

                let mut data = Self::load_data()?;
                data.entries.push(entry.clone());
                Self::save_data(&data)?;

                tracing::info!(service = %entry.service, "添加密码条目");

                // 返回明文密码给前端（方便用户确认）
                Ok(serde_json::json!({
                    "id": entry.id,
                    "url": entry.url.as_deref().unwrap_or_default(),
                    "service": entry.service,
                    "username": entry.username,
                    "password": password,
                    "created_at": entry.created_at,
                    "updated_at": entry.updated_at.as_deref().unwrap_or_default(),
                }))
            }

            // ── 更新密码 ──
            "update_password" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("缺少 id 参数"))?;
                let service = params
                    .get("service")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("缺少 service 参数"))?;
                let username = params
                    .get("username")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("缺少 username 参数"))?;
                let password = params
                    .get("password")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("缺少 password 参数"))?;
                let url = params.get("url").and_then(|v| v.as_str());

                // 加密失败直接报错，绝不回退明文
                let encrypted_password = encrypt_password(password)?;

                let mut data = Self::load_data()?;
                // `position` 查找元素在 Vec 中的索引
                let index = data
                    .entries
                    .iter()
                    .position(|e| e.id == id)
                    .ok_or_else(|| anyhow::anyhow!("密码条目不存在"))?;

                let created_at = data.entries[index].created_at.clone();

                let entry = PasswordEntry {
                    id: id.to_string(),
                    url: url.map(|s| s.to_string()),
                    service: service.to_string(),
                    username: username.to_string(),
                    password: encrypted_password,
                    created_at,
                    updated_at: Some(chrono::Utc::now().to_rfc3339()),
                };

                data.entries[index] = entry.clone();
                Self::save_data(&data)?;

                Ok(serde_json::json!({
                    "id": entry.id,
                    "password": password,
                    // ... 其他字段
                    "service": entry.service,
                    "username": entry.username,
                }))
            }

            // ── 删除密码 ──
            "delete_password" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("缺少 id 参数"))?;

                let mut data = Self::load_data()?;
                let index = data
                    .entries
                    .iter()
                    .position(|e| e.id == id)
                    .ok_or_else(|| anyhow::anyhow!("密码条目不存在"))?;

                data.entries.remove(index); // 按索引删除
                Self::save_data(&data)?;

                Ok(serde_json::json!({ "success": true }))
            }

            // ── 清空所有密码 ──
            "clear_all_passwords" => {
                let mut data = Self::load_data()?;
                let count = data.entries.len();
                data.entries.clear(); // 清空 Vec
                Self::save_data(&data)?;
                tracing::warn!(count, "清空所有密码条目");
                Ok(serde_json::json!({ "success": true }))
            }

            // ── 导出密码 ──
            "export_passwords" => {
                let data = Self::load_data()?;
                let json = serde_json::to_string_pretty(&data)?;
                Ok(serde_json::json!({ "data": json }))
            }

            // ── 导入密码 ──
            "import_passwords" => {
                let json_data = params
                    .get("data")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow::anyhow!("缺少 data 参数"))?;

                let imported_data: PasswordData = serde_json::from_str(json_data)?;
                let mut data = Self::load_data()?;

                // 只导入不存在的条目（按 ID 去重）
                for entry in &imported_data.entries {
                    if !data.entries.iter().any(|e| e.id == entry.id) {
                        data.entries.push(entry.clone());
                    }
                }

                Self::save_data(&data)?;
                Ok(serde_json::json!({ "success": true }))
            }

            _ => Err(format!("未知方法: {method}").into()),
        }
    }
}

worktools_plugin_api::export_plugin_api_version!();

/// 插件工厂函数 — 动态库导出的入口
///
/// ## Rust 知识点: FFI 导出
/// - `#[no_mangle]`: 禁用 Rust 的名称修饰，使符号名保持 `plugin_create`
/// - `pub extern "C"`: 使用 C ABI，确保与主程序的 libloading 兼容
/// - `*mut Box<dyn Plugin>`: 返回原始指针（C 兼容）
///
/// ## 为什么用两层 Box + leak？
/// 1. 外层 `Box<Box<dyn Plugin>>`: fat pointer（数据指针 + vtable 指针）
/// 2. 内层 `Box<dyn Plugin>`: 实际的 trait 对象在堆上
/// 3. `Box::leak`: 防止 drop，将所有权转移给调用方
///
/// 调用方（PluginManager）使用 `Box::from_raw(ptr)` 重新获得所有权。
#[no_mangle]
pub extern "C" fn plugin_create() -> *mut Box<dyn Plugin> {
    let plugin: Box<Box<dyn Plugin>> = Box::new(Box::new(PasswordManager));
    Box::leak(plugin) as *mut Box<dyn Plugin>
}
