//! # HTTP 客户端插件
//!
//! 在插件后端进程内发送 HTTP 请求并查看响应。
//! 前端 iframe 是不透明源（sandbox 隔离、无法跨域），所有请求经
//! `pluginAPI.call → handle_call → reqwest` 在宿主进程发出，天然绕过 CORS。
//!
//! 方法面：
//! - `send_request`：发送请求（Basic/Bearer 鉴权助手），返回响应并写入历史
//! - `list_history` / `delete_history` / `clear_history`：请求历史管理

use anyhow::Result;
use serde_json::{json, Value};
use tokio::runtime::Runtime;
use worktools_plugin_api::Plugin;

pub mod history;
pub mod http;

use history::{HistoryEntry, HistoryStorage};

/// HTTP 客户端插件
pub struct HttpClientPlugin {
    storage: HistoryStorage,
    /// 进程内共享 tokio 运行时（plugin-api 单例），同步桥 → 异步 reqwest 的桥接点
    runtime: &'static Runtime,
}

impl HttpClientPlugin {
    pub fn new() -> Self {
        Self {
            storage: HistoryStorage::new(),
            runtime: worktools_plugin_api::runtime::shared(),
        }
    }

    /// 发送请求并记录历史（4xx/5xx 也记入；网络层失败直接报错不记）。
    /// 返回响应 + 最新历史列表（省一次 list 往返）。
    fn handle_send_request(&mut self, params: Value) -> Result<Value> {
        let params: http::SendRequestParams =
            serde_json::from_value(params).map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        let method = params.method.trim().to_uppercase();
        let url = params.url.trim().to_string();

        let response = self.runtime.block_on(http::send_request(params))?;

        let entry = HistoryEntry {
            id: history::new_entry_id(),
            method,
            url: url.clone(),
            status: response.status,
            duration_ms: response.duration_ms,
            created_at: history::now_secs(),
        };
        let history_entries = self.storage.add(entry)?;

        tracing::info!(
            status = response.status,
            duration_ms = response.duration_ms,
            size_bytes = response.size_bytes,
            url = %url,
            "HTTP 请求完成"
        );
        Ok(json!({ "response": response, "history": history_entries }))
    }

    fn handle_list_history(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.storage.load()?.entries)?)
    }

    fn handle_delete_history(&self, params: Value) -> Result<Value> {
        let id = params
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 id 参数"))?;
        tracing::info!(%id, "删除请求历史");
        Ok(serde_json::to_value(self.storage.delete(id)?)?)
    }

    fn handle_clear_history(&self) -> Result<Value> {
        tracing::info!("清空请求历史");
        Ok(serde_json::to_value(self.storage.clear()?)?)
    }
}

impl Default for HttpClientPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for HttpClientPlugin {
    fn id(&self) -> &str {
        "http-client"
    }
    fn name(&self) -> &str {
        "HTTP 客户端"
    }
    fn description(&self) -> &str {
        "API 调试工具：发送请求、鉴权助手、响应查看与请求历史"
    }
    fn version(&self) -> &str {
        "1.0.0"
    }
    fn icon(&self) -> &str {
        "⇄"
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
            "send_request" => Ok(self.handle_send_request(params)?),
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
    let plugin: Box<Box<dyn Plugin>> = Box::new(Box::new(HttpClientPlugin::new()));
    Box::leak(plugin) as *mut Box<dyn Plugin>
}
