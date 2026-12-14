//! # 日志分析插件
//!
//! 大日志文件流式分析：文本/正则过滤、行号窗口浏览、最近文件。
//! 逐行流式读取不缓存内容，内存占用与文件大小无关（GB 级可用）；
//! 单次调用受宿主 30s 上限约束，常规文件远低于该值。
//!
//! 方法面（参数均为扁平形状）：
//! - `scan_log`：`{ path, mode: text|regex, keyword, case_sensitive?, invert?,
//!   rows_limit?, match_offset? }` → 统计 + 匹配窗口 + 最近文件列表（一次带回）
//! - `read_lines`：`{ path, start?, count? }` → 行号窗口 + 全文件行数
//! - `list_recent` / `remove_recent` / `clear_recent`：最近文件管理

use anyhow::Result;
use serde_json::{json, Value};
use worktools_plugin_api::Plugin;

pub mod scan;
pub mod storage;

use storage::RecentStorage;

/// 日志分析插件（无异步 I/O，文件扫描在宿主 spawn_blocking 线程同步执行）
pub struct LogViewerPlugin {
    storage: RecentStorage,
}

impl LogViewerPlugin {
    pub fn new() -> Self {
        Self {
            storage: RecentStorage::new(),
        }
    }

    fn handle_scan_log(&self, params: Value) -> Result<Value> {
        let p: scan::ScanParams =
            serde_json::from_value(params).map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        if p.path.trim().is_empty() {
            return Err(anyhow::anyhow!("缺少文件路径"));
        }
        let result = scan::scan(&p)?;
        let recent = self
            .storage
            .record(&p.path, result.file_size, storage::now_secs())?;
        tracing::info!(
            total_lines = result.total_lines,
            matched = result.total_matched,
            scan_ms = result.scan_ms,
            path = %p.path,
            "日志扫描完成"
        );
        Ok(json!({ "result": result, "recent": recent }))
    }

    fn handle_read_lines(&self, params: Value) -> Result<Value> {
        let p: scan::ReadParams =
            serde_json::from_value(params).map_err(|e| anyhow::anyhow!("参数解析失败: {e}"))?;
        let result = scan::read_lines(&p)?;
        Ok(serde_json::to_value(result)?)
    }

    fn handle_remove_recent(&self, params: Value) -> Result<Value> {
        let path = params
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("缺少 path 参数"))?;
        Ok(serde_json::to_value(self.storage.remove(path)?)?)
    }
}

impl Default for LogViewerPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for LogViewerPlugin {
    fn id(&self) -> &str {
        "log-viewer"
    }
    fn name(&self) -> &str {
        "日志分析"
    }
    fn description(&self) -> &str {
        "大日志文件分析：流式扫描、文本/正则过滤、行号窗口浏览"
    }
    fn version(&self) -> &str {
        "1.0.0"
    }
    fn icon(&self) -> &str {
        "📜"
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
            "scan_log" => Ok(self.handle_scan_log(params)?),
            "read_lines" => Ok(self.handle_read_lines(params)?),
            "list_recent" => Ok(serde_json::to_value(self.storage.list()?)?),
            "remove_recent" => Ok(self.handle_remove_recent(params)?),
            "clear_recent" => Ok(serde_json::to_value(self.storage.clear()?)?),
            _ => Err(format!("未知方法: {method}").into()),
        }
    }
}

worktools_plugin_api::export_plugin_api_version!();

#[no_mangle]
pub extern "C" fn plugin_create() -> *mut Box<dyn Plugin> {
    let plugin: Box<Box<dyn Plugin>> = Box::new(Box::new(LogViewerPlugin::new()));
    Box::leak(plugin) as *mut Box<dyn Plugin>
}
