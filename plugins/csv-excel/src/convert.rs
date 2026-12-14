//! # 转换：CSV → JSON / SQL，JSON → CSV

use super::csvx::{open_reader, resolve_delimiter};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// 转换行数上限（全量输出经桥回传，防超大 payload）
pub const MAX_CONVERT_ROWS: usize = 50_000;
pub const DEFAULT_CONVERT_ROWS: usize = 10_000;

#[derive(Debug, Deserialize)]
pub struct ConvertParams {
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

#[derive(Debug, Serialize)]
pub struct ConvertOut {
    pub output: String,
    pub rows: usize,
    pub columns: Vec<String>,
    pub truncated: bool,
}

fn rows_limit_of(rows_limit: Option<usize>) -> usize {
    rows_limit
        .unwrap_or(DEFAULT_CONVERT_ROWS)
        .clamp(1, MAX_CONVERT_ROWS)
}

/// CSV → JSON（对象数组；表头为键；空值 → null）
pub fn csv_to_json(p: &ConvertParams) -> Result<ConvertOut> {
    let (cols, records, truncated) = read_records(p)?;
    let mut arr = Vec::with_capacity(records.len());
    for rec in &records {
        let mut obj = serde_json::Map::new();
        for (i, col) in cols.iter().enumerate() {
            let v = rec.get(i).map(String::as_str).unwrap_or("");
            obj.insert(
                col.clone(),
                if v.is_empty() { Value::Null } else { json!(v) },
            );
        }
        arr.push(Value::Object(obj));
    }
    Ok(ConvertOut {
        output: serde_json::to_string_pretty(&Value::Array(arr))?,
        rows: records.len(),
        columns: cols,
        truncated,
    })
}

/// CSV → SQL INSERT（值 `''` 转义、空串 → NULL；表名/列名反引号包裹）
pub fn csv_to_sql(p: &ConvertParams, table: &str) -> Result<ConvertOut> {
    let table = table.trim();
    if table.is_empty() {
        return Err(anyhow!("请提供目标表名"));
    }
    if !table
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
    {
        return Err(anyhow!("表名仅允许字母/数字/下划线/$"));
    }
    let (cols, records, truncated) = read_records(p)?;
    let qcols: Vec<String> = cols
        .iter()
        .map(|c| format!("`{}`", c.replace('`', "``")))
        .collect();
    let mut out = String::new();
    for rec in &records {
        let vals: Vec<String> = (0..cols.len())
            .map(|i| {
                let v = rec.get(i).map(String::as_str).unwrap_or("");
                if v.is_empty() {
                    "NULL".to_string()
                } else {
                    format!("'{}'", v.replace('\'', "''"))
                }
            })
            .collect();
        out.push_str(&format!(
            "INSERT INTO `{}` ({}) VALUES ({});\n",
            table.replace('`', "``"),
            qcols.join(", "),
            vals.join(", ")
        ));
    }
    Ok(ConvertOut {
        output: out,
        rows: records.len(),
        columns: cols,
        truncated,
    })
}

/// JSON → CSV（对象数组；列取所有 key 的首见顺序；嵌套值 JSON 字符串化）
pub fn json_to_csv(text: &str, delimiter: &str) -> Result<ConvertOut> {
    let value: Value =
        serde_json::from_str(text.trim()).map_err(|e| anyhow!("JSON 解析失败: {e}"))?;
    let arr = value
        .as_array()
        .ok_or_else(|| anyhow!("需要 JSON 对象数组"))?;
    if arr.is_empty() {
        return Err(anyhow!("数组为空"));
    }
    for item in arr {
        if !item.is_object() {
            return Err(anyhow!("数组元素必须全是对象"));
        }
    }
    // 列 = 所有 key 的首见顺序
    let mut cols: Vec<String> = Vec::new();
    for item in arr {
        for k in item.as_object().unwrap().keys() {
            if !cols.iter().any(|c| c == k) {
                cols.push(k.clone());
            }
        }
    }
    let delimiter = resolve_delimiter(delimiter, "").unwrap_or(b',');
    let mut wtr = csv::WriterBuilder::new()
        .delimiter(delimiter)
        .terminator(csv::Terminator::Any(b'\n'))
        .from_writer(Vec::new());
    wtr.write_record(&cols)
        .map_err(|e| anyhow!("CSV 写入失败: {e}"))?;
    for item in arr {
        let record: Vec<String> = cols
            .iter()
            .map(|c| match item.get(c) {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
            })
            .collect();
        wtr.write_record(&record)
            .map_err(|e| anyhow!("CSV 写入失败: {e}"))?;
    }
    let output = String::from_utf8(wtr.into_inner().map_err(|e| anyhow!("CSV 输出失败: {e}"))?)
        .map_err(|e| anyhow!("编码失败: {e}"))?;
    Ok(ConvertOut {
        output,
        rows: arr.len(),
        columns: cols,
        truncated: false,
    })
}

/// 读取全部记录（表头 + 行），带行数上限
fn read_records(p: &ConvertParams) -> Result<(Vec<String>, Vec<Vec<String>>, bool)> {
    let delimiter = resolve_delimiter(&p.delimiter, &p.path)?;
    let limit = rows_limit_of(p.rows_limit);
    let mut reader = open_reader(&p.path, delimiter, p.has_header)?;
    let cols: Vec<String> = reader.headers()?.iter().map(|c| c.to_string()).collect();
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut truncated = false;
    for record in reader.records() {
        let record = record.map_err(|e| anyhow!("CSV 解析失败: {e}"))?;
        let rec: Vec<String> = record.iter().map(|c| c.to_string()).collect();
        if records.len() < limit {
            records.push(rec);
        } else {
            truncated = true;
            break;
        }
    }
    Ok((cols, records, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn write_csv(content: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.csv");
        let mut f = fs::File::create(&p).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        let path = p.to_str().unwrap().to_string();
        std::mem::forget(dir);
        path
    }

    fn params(path: &str) -> ConvertParams {
        ConvertParams {
            path: path.into(),
            delimiter: ",".into(),
            has_header: true,
            rows_limit: None,
        }
    }

    #[test]
    fn csv_to_json_shapes() {
        let path = write_csv("id,name,note\n1,alice,\n2,bob,\"x,y\"\n");
        let out = csv_to_json(&params(&path)).unwrap();
        let v: Value = serde_json::from_str(&out.output).unwrap();
        assert_eq!(out.rows, 2);
        assert_eq!(v[0]["name"], "alice");
        assert_eq!(v[0]["note"], Value::Null);
        assert_eq!(v[1]["note"], "x,y");
    }

    #[test]
    fn csv_to_sql_escapes_and_nulls() {
        let path = write_csv("id,name\n1,it's\n2,\n");
        let out = csv_to_sql(&params(&path), "wt_user").unwrap();
        assert!(out
            .output
            .contains("INSERT INTO `wt_user` (`id`, `name`) VALUES ('1', 'it''s');"));
        assert!(out.output.contains("VALUES ('2', NULL);"));
        assert!(csv_to_sql(&params(&path), "bad-table!").is_err());
        assert!(csv_to_sql(&params(&path), "").is_err());
    }

    #[test]
    fn json_to_csv_roundtrip_shape() {
        let src = r#"[{"a":"1","b":"x,y"},{"a":"2","b":"z"}]"#;
        let out = json_to_csv(src, ",").unwrap();
        assert_eq!(out.output, "a,b\n1,\"x,y\"\n2,z\n");
        assert_eq!(out.rows, 2);
        assert!(json_to_csv("{}", ",").is_err());
        assert!(json_to_csv("[1,2]", ",").is_err());
        assert!(json_to_csv("[]", ",").is_err());
        assert!(json_to_csv("not json", ",").is_err());
    }

    #[test]
    fn convert_rows_limit_truncates() {
        let path = write_csv("id\n1\n2\n3\n");
        let mut p = params(&path);
        p.rows_limit = Some(2);
        let out = csv_to_json(&p).unwrap();
        assert_eq!(out.rows, 2);
        assert!(out.truncated);
    }
}
