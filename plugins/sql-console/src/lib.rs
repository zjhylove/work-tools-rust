//! # SQL 控制台插件
//!
//! 只读 SQL 查询控制台（MySQL/PostgreSQL）：连接管理（密码主密钥加密）、
//! 只读查询执行（关键词白名单 + READ ONLY 事务双保险）、结果表格、查询历史。
//!
//! 方法面：
//! - `test_connection`：用表单明文口令快速连通性测试（不落盘）
//! - `save_connection` / `list_connections` / `delete_connection`：连接管理
//!   （password 恒为密文存储，对外一律脱敏）
//! - `run_query`：只读执行，返回列名 + 行（JSON 值）+ 截断标记 + 耗时，记入历史
//! - `list_history` / `delete_history` / `clear_history`：查询历史管理

use anyhow::Result;
use serde_json::{json, Value};
use tokio::runtime::Runtime;
use worktools_plugin_api::Plugin;

pub mod crypto;
pub mod database;
pub mod storage;

use storage::{ConnectionConfig, QueryHistoryEntry, SqlConsoleStorage};

/// SQL 控制台插件
pub struct SqlConsolePlugin {
    storage: SqlConsoleStorage,
    /// 进程内共享 tokio 运行时（plugin-api 单例），同步桥 → 异步 sqlx 的桥接点
    runtime: &'static Runtime,
}

impl SqlConsolePlugin {
    pub fn new() -> Self {
        Self {
            storage: SqlConsoleStorage::new(),
            runtime: worktools_plugin_api::runtime::shared(),
        }
    }

    /// 连通性测试：表单明文口令，不落盘；SELECT 1 即为成功
    fn handle_test_connection(&self, params: Value) -> Result<Value> {
        let config: ConnectionConfig = serde_json::from_value(params)
            .map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        let password = config.password.clone();
        let result = self
            .runtime
            .block_on(database::run_query(&config, &password, "SELECT 1", Some(1), Some(5000)))
            .map_err(|e| anyhow::anyhow!(redact(&e.to_string(), &password)))?;
        tracing::info!(name = %config.name, db_type = config.db_type.as_str(), "连接测试成功");
        Ok(json!({
            "ok": true,
            "message": format!("连接成功（{} 行, {}ms）", result.rows_returned, result.duration_ms),
        }))
    }

    fn handle_save_connection(&self, params: Value) -> Result<Value> {
        let mut config: ConnectionConfig =
            serde_json::from_value(params).map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        if config.id.is_empty() {
            config.id = uuid::Uuid::new_v4().to_string();
            config.created_at = storage::now_secs();
        }
        if config.password.is_empty() {
            // 编辑场景：密码留空 = 保留原密文
            if let Some(existing) = self
                .storage
                .list_connections()?
                .into_iter()
                .find(|c| c.id == config.id)
            {
                config.password = existing.password;
            }
        } else {
            config.password = crypto::encrypt(&config.password)?;
        }
        let saved = self.storage.save_connection(config)?;
        tracing::info!(name = %saved.name, db_type = saved.db_type.as_str(), "保存连接配置");
        Ok(serde_json::to_value(saved.masked())?)
    }

    fn handle_list_connections(&self) -> Result<Value> {
        let list: Vec<ConnectionConfig> = self
            .storage
            .list_connections()?
            .into_iter()
            .map(ConnectionConfig::masked)
            .collect();
        Ok(serde_json::to_value(list)?)
    }

    fn handle_delete_connection(&self, params: Value) -> Result<Value> {
        let id = params
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 id 参数"))?;
        let removed = self.storage.delete_connection(id)?;
        tracing::info!(%id, "删除连接配置");
        Ok(json!({ "removed": removed }))
    }

    /// 只读执行并记入历史（网络/SQL 错误不记；错误消息脱敏口令）
    fn handle_run_query(&mut self, params: Value) -> Result<Value> {
        #[derive(serde::Deserialize)]
        struct RunParams {
            connection_id: String,
            sql: String,
            rows_limit: Option<usize>,
            timeout_ms: Option<u64>,
        }
        let p: RunParams =
            serde_json::from_value(params).map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        if p.sql.trim().is_empty() {
            return Err(anyhow::anyhow!("SQL 不能为空"));
        }
        let conn = self
            .storage
            .list_connections()?
            .into_iter()
            .find(|c| c.id == p.connection_id)
            .ok_or_else(|| anyhow::anyhow!("连接不存在或已被删除"))?;
        // 空密文 = 空密码库（如 skip-grant-tables / 免密账号），无需解密
        let password = if conn.password.is_empty() {
            String::new()
        } else {
            crypto::decrypt(&conn.password)?
        };

        let result = self
            .runtime
            .block_on(database::run_query(
                &conn,
                &password,
                &p.sql,
                p.rows_limit,
                p.timeout_ms,
            ))
            .map_err(|e| anyhow::anyhow!(redact(&e.to_string(), &password)))?;

        let entry = QueryHistoryEntry {
            id: storage::new_entry_id(),
            db_type: conn.db_type,
            connection_name: conn.name.clone(),
            sql: p.sql.trim().to_string(),
            duration_ms: result.duration_ms,
            rows: result.rows_returned,
            created_at: storage::now_secs(),
        };
        let history = self.storage.add_history(entry)?;

        tracing::info!(
            rows = result.rows_returned,
            truncated = result.truncated,
            duration_ms = result.duration_ms,
            connection = %conn.name,
            "只读查询完成"
        );
        Ok(json!({ "result": result, "history": history }))
    }

    fn handle_list_history(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.storage.list_history()?)?)
    }

    fn handle_delete_history(&self, params: Value) -> Result<Value> {
        let id = params
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 id 参数"))?;
        Ok(serde_json::to_value(self.storage.delete_history(id)?)?)
    }

    fn handle_clear_history(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.storage.clear_history()?)?)
    }
}

/// 错误消息脱敏：替换明文口令及其 URL 编码形态（连接串错误可能携带）
fn redact(msg: &str, password: &str) -> String {
    if password.is_empty() {
        return msg.to_string();
    }
    let encoded = urlencoding::encode(password);
    msg.replace(password, "******").replace(encoded.as_ref(), "******")
}

impl Default for SqlConsolePlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for SqlConsolePlugin {
    fn id(&self) -> &str {
        "sql-console"
    }
    fn name(&self) -> &str {
        "SQL 控制台"
    }
    fn description(&self) -> &str {
        "数据库查询控制台：只读 SQL 执行、结果表格、查询历史"
    }
    fn version(&self) -> &str {
        "1.0.0"
    }
    fn icon(&self) -> &str {
        "🗄"
    }
    fn get_view(&self) -> String {
        "<div>插件前端资源加载中...</div>".to_string()
    }

    fn handle_call(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        match method {
            "test_connection" => Ok(self.handle_test_connection(params)?),
            "save_connection" => Ok(self.handle_save_connection(params)?),
            "list_connections" => Ok(self.handle_list_connections()?),
            "delete_connection" => Ok(self.handle_delete_connection(params)?),
            "run_query" => Ok(self.handle_run_query(params)?),
            "list_history" => Ok(self.handle_list_history()?),
            "delete_history" => Ok(self.handle_delete_history(params)?),
            "clear_history" => Ok(self.handle_clear_history()?),
            _ => Err(format!("未知方法: {method}").into()),
        }
    }
}

worktools_plugin_api::export_plugin_api_version!();

#[no_mangle]
pub extern "C" fn plugin_create() -> *mut Box<dyn Plugin> {
    let plugin: Box<Box<dyn Plugin>> = Box::new(Box::new(SqlConsolePlugin::new()));
    Box::leak(plugin) as *mut Box<dyn Plugin>
}
