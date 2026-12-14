//! MySQL 执行器：READ ONLY 事务 + 流式取行 + 尝试链值解码
//!
//! 列名优先取自 describe（0 行也有表头），describe 失败退回首行列名；
//! 单元格解码按「i64 → u64 → f64 → 时间 → JSON → 文本 → 字节」尝试链，
//! 类型不符自动落到下一档，全部失败降级占位文本，不影响整个结果集。

use super::{QueryResult, CONNECT_TIMEOUT_SECS};
use crate::storage::ConnectionConfig;
use anyhow::{anyhow, Result};
use base64::Engine as _;
use futures_util::TryStreamExt;
use serde_json::{json, Value};
use sqlx::mysql::{MySqlPoolOptions, MySqlRow, MySqlValueRef};
use sqlx::{Column, Decode, Executor, Row, TypeInfo, ValueRef};
use std::time::{Duration, Instant};

pub async fn run(
    config: &ConnectionConfig,
    password: &str,
    sql: &str,
    limit: usize,
    timeout: Duration,
) -> Result<QueryResult> {
    let url = config.to_connection_string(password);
    let pool = tokio::time::timeout(
        Duration::from_secs(CONNECT_TIMEOUT_SECS),
        MySqlPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(6))
            .connect(&url),
    )
    .await
    .map_err(|_| anyhow!("连接超时（{CONNECT_TIMEOUT_SECS}s）"))??;

    let started = Instant::now();
    let exec = async {
        // 尽力取列名（0 行也有表头）；describe 失败退回首行列名，真错误由执行暴露
        let mut columns: Vec<String> = match (&pool).describe(sql).await {
            Ok(d) => d.columns().iter().map(|c| c.name().to_string()).collect(),
            Err(_) => Vec::new(),
        };

        // READ ONLY 事务兜底：白名单绕过写法（服务器端）在此被拒绝
        sqlx::raw_sql("START TRANSACTION READ ONLY")
            .execute(&pool)
            .await?;

        let mut stream = sqlx::query(sql).fetch(&pool);
        let mut rows: Vec<Vec<Value>> = Vec::new();
        let mut truncated = false;
        loop {
            let row: Option<MySqlRow> = stream.try_next().await?;
            let Some(row) = row else { break };
            if columns.is_empty() {
                columns = row.columns().iter().map(|c| c.name().to_string()).collect();
            }
            if rows.len() >= limit {
                truncated = true;
                break;
            }
            let mut cells = Vec::with_capacity(row.columns().len());
            for i in 0..row.columns().len() {
                cells.push(cell(&row.try_get_raw(i)?));
            }
            rows.push(cells);
        }
        sqlx::raw_sql("ROLLBACK").execute(&pool).await?;
        Ok::<_, anyhow::Error>((columns, rows, truncated))
    };

    let (columns, rows, truncated) =
        tokio::time::timeout(timeout, exec).await.map_err(|_| {
            anyhow!("查询超时（{}ms）；连接断开即回滚，不会残留事务", timeout.as_millis())
        })??;
    // 连接池随函数返回销毁，事务必然终结
    drop(pool);

    Ok(QueryResult {
        columns,
        rows_returned: rows.len(),
        rows,
        truncated,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

/// 单格尝试解码（DB 参数显式绑定，避免推断歧义）；类型不符返回 None
fn try_dec<'r, T: Decode<'r, sqlx::MySql>>(v: &MySqlValueRef<'r>) -> Option<T> {
    T::decode(v.clone()).ok()
}

/// 逐格解码：按列类型名分发（sqlx-mysql 的整数 Decode 不校验列类型，
/// 按缓冲裸读——盲试链会把 VARCHAR/DATETIME 误读成整数，必须先定向）
fn cell(v: &MySqlValueRef<'_>) -> Value {
    if v.is_null() {
        return Value::Null;
    }
    match v.type_info().name() {
        "BOOLEAN" => try_dec::<i64>(v).map(|n| json!(n != 0)).unwrap_or_else(|| fb(v)), // tinyint(1)
        "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "YEAR" => {
            try_dec::<i64>(v).map(|n| json!(n)).unwrap_or_else(|| fb(v))
        }
        "TINYINT UNSIGNED" | "SMALLINT UNSIGNED" | "MEDIUMINT UNSIGNED" | "INT UNSIGNED"
        | "BIGINT UNSIGNED" => try_dec::<u64>(v).map(|n| json!(n)).unwrap_or_else(|| fb(v)),
        "FLOAT" | "DOUBLE" => try_dec::<f64>(v).map(|f| json!(f)).unwrap_or_else(|| fb(v)),
        "BIT" => try_dec::<u64>(v).map(|n| json!(n)).unwrap_or_else(|| fb(v)),
        "DATE" => try_dec::<chrono::NaiveDate>(v)
            .map(|d| json!(d.to_string()))
            .unwrap_or_else(|| fb(v)),
        "TIME" => try_dec::<chrono::NaiveTime>(v)
            .map(|t| json!(t.to_string()))
            .unwrap_or_else(|| fb(v)),
        "DATETIME" | "TIMESTAMP" => try_dec::<chrono::NaiveDateTime>(v)
            .map(|d| json!(d.to_string()))
            .unwrap_or_else(|| fb(v)),
        "DECIMAL" => try_dec::<String>(v).map(|s| json!(s)).unwrap_or_else(|| fb(v)), // 线缆即文本，保精度
        "JSON" => try_dec::<serde_json::Value>(v).unwrap_or_else(|| fb(v)),
        "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB" => {
            match try_dec::<Vec<u8>>(v) {
                // 尽量按 UTF-8 文本展示，二进制降级 base64
                Some(b) => match std::str::from_utf8(&b) {
                    Ok(s) => json!(s),
                    Err(_) => json!(format!(
                        "base64:{}",
                        base64::engine::general_purpose::STANDARD.encode(b)
                    )),
                },
                None => json!(format!("<binary {}>", v.type_info())),
            }
        }
        "ENUM" | "SET" | "CHAR" | "VARCHAR" | "TINYTEXT" | "TEXT" | "MEDIUMTEXT" | "LONGTEXT" => {
            try_dec::<String>(v).map(|s| json!(s)).unwrap_or_else(|| fb(v))
        }
        _ => fb(v), // GEOMETRY 等未知类型
    }
}

/// 兜底：字节 → UTF-8/base64 → 类型名占位
fn fb(v: &MySqlValueRef<'_>) -> Value {
    match try_dec::<Vec<u8>>(v) {
        Some(b) => match std::str::from_utf8(&b) {
            Ok(s) => json!(s),
            Err(_) => json!(format!(
                "base64:{}",
                base64::engine::general_purpose::STANDARD.encode(b)
            )),
        },
        None => json!(format!("<undecodable {}>", v.type_info())),
    }
}
