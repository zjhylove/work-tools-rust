//! # CSV/Excel 工具插件
//!
//! 表格数据工具：CSV 流式预览（分隔符嗅探）、XLSX 预览（calamine）、
//! CSV→JSON/SQL 转换、JSON→CSV、大文件无损行拆分。
//!
//! 方法面（参数均为扁平形状）：
//! - `preview_csv`：`{ path, delimiter? = auto, has_header? = true, rows_limit? }`
//! - `preview_xlsx`：`{ path, sheet?, rows_limit? }`（≤100MB）
//! - `csv_to_json` / `csv_to_sql`：`{ path, delimiter?, has_header?, rows_limit?, table? }`
//! - `json_to_csv`：`{ json, delimiter? }`
//! - `split_csv`：`{ path, lines_per_file, output_dir?, has_header? }`

use anyhow::Result;
use serde_json::Value;
use worktools_plugin_api::Plugin;

pub mod convert;
pub mod csvx;
pub mod preview;
pub mod split;

/// CSV/Excel 工具插件（纯同步执行，宿主 spawn_blocking 线程）
pub struct CsvExcelPlugin;

impl CsvExcelPlugin {
    pub fn new() -> Self {
        Self
    }
}

impl Default for CsvExcelPlugin {
    fn default() -> Self {
        Self::new()
    }
}

/// 取扁平参数里的字符串字段
fn str_field(params: &Value, key: &str) -> Result<String> {
    Ok(params
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string())
}

impl Plugin for CsvExcelPlugin {
    fn id(&self) -> &str {
        "csv-excel"
    }
    fn name(&self) -> &str {
        "CSV/Excel 工具"
    }
    fn description(&self) -> &str {
        "表格数据工具：CSV/XLSX 预览、CSV↔JSON 互转、CSV→SQL、大文件无损拆分"
    }
    fn version(&self) -> &str {
        "1.0.0"
    }
    fn icon(&self) -> &str {
        "🗂"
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
            "preview_csv" => {
                let p: preview::CsvPreviewParams =
                    serde_json::from_value(params).map_err(err_params)?;
                tracing::info!(path = %p.path, "预览 CSV");
                Ok(serde_json::to_value(preview::preview_csv(&p)?)?)
            }
            "preview_xlsx" => {
                let p: preview::XlsxPreviewParams =
                    serde_json::from_value(params).map_err(err_params)?;
                tracing::info!(path = %p.path, "预览 XLSX");
                Ok(serde_json::to_value(preview::preview_xlsx(&p)?)?)
            }
            "csv_to_json" => {
                let p: convert::ConvertParams =
                    serde_json::from_value(params).map_err(err_params)?;
                let out = convert::csv_to_json(&p)?;
                tracing::info!(rows = out.rows, path = %p.path, "CSV 转 JSON 完成");
                Ok(serde_json::to_value(out)?)
            }
            "csv_to_sql" => {
                let table = str_field(&params, "table")?;
                let p: convert::ConvertParams =
                    serde_json::from_value(params).map_err(err_params)?;
                let out = convert::csv_to_sql(&p, &table)?;
                tracing::info!(rows = out.rows, %table, "CSV 转 SQL 完成");
                Ok(serde_json::to_value(out)?)
            }
            "json_to_csv" => {
                let text = str_field(&params, "json")?;
                let delimiter = str_field(&params, "delimiter")?;
                let out = convert::json_to_csv(&text, &delimiter)?;
                tracing::info!(rows = out.rows, "JSON 转 CSV 完成");
                Ok(serde_json::to_value(out)?)
            }
            "split_csv" => {
                let p: split::SplitParams = serde_json::from_value(params).map_err(err_params)?;
                let out = split::split_csv(&p)?;
                tracing::info!(files = out.files.len(), "CSV 拆分完成");
                Ok(serde_json::to_value(out)?)
            }
            _ => Err(format!("未知方法: {method}").into()),
        }
    }
}

fn err_params(e: serde_json::Error) -> anyhow::Error {
    anyhow::anyhow!("参数解析失败: {e}")
}

worktools_plugin_api::export_plugin_api_version!();

#[no_mangle]
pub extern "C" fn plugin_create() -> *mut Box<dyn Plugin> {
    let plugin: Box<Box<dyn Plugin>> = Box::new(Box::new(CsvExcelPlugin::new()));
    Box::leak(plugin) as *mut Box<dyn Plugin>
}
