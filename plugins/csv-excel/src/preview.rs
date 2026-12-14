//! # 预览：CSV 流式 + XLSX（calamine）

use super::csvx::{open_reader, resolve_delimiter};
use anyhow::{anyhow, Result};
use calamine::Reader;
use serde::{Deserialize, Serialize};
use std::time::Instant;

pub const DEFAULT_ROWS_LIMIT: usize = 500;
pub const MAX_ROWS_LIMIT: usize = 2000;
const MAX_XLSX_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub struct PreviewResult {
    pub kind: String, // "csv" | "xlsx"
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub total_rows: u64, // 数据行总数（不含表头）
    pub truncated: bool,
    pub delimiter_used: String,
    pub duration_ms: u64,
    pub file_size: u64,
    /// xlsx 专属：全部工作表名（csv 为空）
    pub sheets: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct CsvPreviewParams {
    pub path: String,
    #[serde(default)]
    pub delimiter: String,
    #[serde(default = "default_true")]
    pub has_header: bool,
    #[serde(default)]
    pub rows_limit: Option<usize>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct XlsxPreviewParams {
    pub path: String,
    #[serde(default)]
    pub sheet: Option<String>,
    #[serde(default)]
    pub rows_limit: Option<usize>,
}

pub fn preview_csv(p: &CsvPreviewParams) -> Result<PreviewResult> {
    let delimiter = resolve_delimiter(&p.delimiter, &p.path)?;
    let file_size = std::fs::metadata(&p.path).map(|m| m.len()).unwrap_or(0);
    let mut reader = open_reader(&p.path, delimiter, p.has_header)?;
    let limit = p
        .rows_limit
        .unwrap_or(DEFAULT_ROWS_LIMIT)
        .clamp(1, MAX_ROWS_LIMIT);

    let started = Instant::now();
    let headers: Vec<String> = if p.has_header {
        reader.headers()?.iter().map(|c| c.to_string()).collect()
    } else {
        Vec::new()
    };

    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut total: u64 = 0;
    let mut truncated = false;
    for record in reader.records() {
        let record = record.map_err(|e| anyhow!("CSV 解析失败: {e}"))?;
        total += 1;
        if (rows.len() as u64) < limit as u64 {
            rows.push(record.iter().map(|c| c.to_string()).collect());
        } else if !truncated {
            truncated = true;
        }
    }

    Ok(PreviewResult {
        kind: "csv".into(),
        headers,
        rows,
        total_rows: total,
        truncated,
        delimiter_used: printable_delimiter(delimiter),
        duration_ms: started.elapsed().as_millis() as u64,
        file_size,
        sheets: Vec::new(),
    })
}

fn printable_delimiter(d: u8) -> String {
    match d {
        b'\t' => "\\t".into(),
        b',' => ",".into(),
        b';' => ";".into(),
        b'|' => "|".into(),
        other => (other as char).to_string(),
    }
}

pub fn preview_xlsx(p: &XlsxPreviewParams) -> Result<PreviewResult> {
    let file_size = std::fs::metadata(&p.path).map(|m| m.len()).unwrap_or(0);
    if file_size > MAX_XLSX_BYTES {
        return Err(anyhow!("文件超过 100MB 上限（xlsx 需整册加载）"));
    }
    let mut wb =
        calamine::open_workbook_auto(&p.path).map_err(|e| anyhow!("打开工作簿失败: {e}"))?;
    let sheets = wb.sheet_names().to_vec();
    if sheets.is_empty() {
        return Err(anyhow!("工作簿没有工作表"));
    }
    let sheet = match &p.sheet {
        Some(s) if sheets.contains(s) => s.clone(),
        Some(s) => return Err(anyhow!("工作表不存在: {s}")),
        None => sheets[0].clone(),
    };
    let limit = p
        .rows_limit
        .unwrap_or(DEFAULT_ROWS_LIMIT)
        .clamp(1, MAX_ROWS_LIMIT);

    let started = Instant::now();
    let range = wb
        .worksheet_range(&sheet)
        .map_err(|e| anyhow!("读取工作表失败: {e}"))?;
    let total_rows = range.height() as u64; // 含表头行

    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut truncated = false;
    for (i, row) in range.rows().enumerate() {
        let cells: Vec<String> = row.iter().map(|c| c.to_string()).collect();
        if i == 0 {
            headers = cells;
            continue;
        }
        if (rows.len() as u64) < limit as u64 {
            rows.push(cells);
        } else if !truncated {
            truncated = true;
        }
    }

    Ok(PreviewResult {
        kind: "xlsx".into(),
        headers,
        rows,
        total_rows: total_rows.saturating_sub(1),
        truncated,
        delimiter_used: "-".into(),
        duration_ms: started.elapsed().as_millis() as u64,
        file_size,
        sheets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// 用 rust_xlsxwriter 造一份两表的 xlsx 夹具
    fn write_xlsx(path: &Path) {
        let mut wb = rust_xlsxwriter::Workbook::new();
        let ws = wb.add_worksheet().set_name("Main").unwrap();
        ws.write_row(0, 0, ["id", "name", "score"]).unwrap();
        ws.write(1, 0, 1u32).unwrap();
        ws.write(1, 1, "alice").unwrap();
        ws.write(1, 2, 88.5).unwrap();
        ws.write(2, 0, 2u32).unwrap();
        ws.write(2, 1, "bob").unwrap();
        ws.write(2, 2, 92.0).unwrap();
        wb.add_worksheet().set_name("Empty").unwrap();
        wb.save(path).unwrap();
    }

    #[test]
    fn xlsx_preview_sheets_headers_and_rows() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.xlsx");
        write_xlsx(&p);
        let r = preview_xlsx(&XlsxPreviewParams {
            path: p.to_str().unwrap().into(),
            sheet: None,
            rows_limit: None,
        })
        .unwrap();
        assert_eq!(r.kind, "xlsx");
        assert_eq!(r.headers, vec!["id", "name", "score"]);
        assert_eq!(r.rows.len(), 2);
        assert_eq!(r.rows[0][1], "alice");
        assert_eq!(r.rows[1][2], "92");
        assert!(!r.truncated);
    }

    #[test]
    fn xlsx_preview_sheet_param_and_limit() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.xlsx");
        write_xlsx(&p);
        let r = preview_xlsx(&XlsxPreviewParams {
            path: p.to_str().unwrap().into(),
            sheet: Some("Empty".into()),
            rows_limit: None,
        })
        .unwrap();
        assert!(r.headers.is_empty() && r.rows.is_empty());
        assert!(preview_xlsx(&XlsxPreviewParams {
            path: p.to_str().unwrap().into(),
            sheet: Some("Nope".into()),
            rows_limit: None,
        })
        .is_err());
    }

    #[test]
    fn csv_preview_streaming_and_stats() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.csv");
        std::fs::write(&p, "id,city\n1,北京\n2,\"New York\"\n3,上海\n").unwrap();
        let r = preview_csv(&CsvPreviewParams {
            path: p.to_str().unwrap().into(),
            delimiter: ",".into(),
            has_header: true,
            rows_limit: Some(2),
        })
        .unwrap();
        assert_eq!(r.headers, vec!["id", "city"]);
        assert_eq!(r.rows.len(), 2);
        assert_eq!(r.total_rows, 3);
        assert!(r.truncated);
        assert_eq!(r.delimiter_used, ",");
    }
}
