//! PostgreSQL 执行器：BEGIN READ ONLY 事务 + 流式取行 + 尝试链值解码
//!
//! 结构与 mysql.rs 对称；PG 的 `WITH ... DELETE` 这类绕过首个关键词的写法
//! 由 READ ONLY 事务在服务端拦截。NUMERIC 走 rust_decimal（字符串保精度）。

use super::{QueryResult, CONNECT_TIMEOUT_SECS};
use crate::storage::ConnectionConfig;
use anyhow::{anyhow, Result};
use base64::Engine as _;
use futures_util::TryStreamExt;
use serde_json::{json, Value};
use sqlx::postgres::{PgPoolOptions, PgRow, PgValueRef};
use sqlx::{Column, Decode, Executor, Row, ValueRef};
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
        PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(3))
            .connect(&url),
    )
    .await
    .map_err(|_| anyhow!("连接超时（{CONNECT_TIMEOUT_SECS}s）"))??;

    let started = Instant::now();
    let exec = async {
        let mut columns: Vec<String> = match (&pool).describe(sql).await {
            Ok(d) => d.columns().iter().map(|c| c.name().to_string()).collect(),
            Err(_) => Vec::new(),
        };

        // READ ONLY 事务兜底：WITH...DELETE 等写法在此被服务端拒绝
        sqlx::raw_sql("BEGIN READ ONLY").execute(&pool).await?;

        let mut stream = sqlx::query(sql).fetch(&pool);
        let mut rows: Vec<Vec<Value>> = Vec::new();
        let mut truncated = false;
        loop {
            let row: Option<PgRow> = stream.try_next().await?;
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
fn try_dec<'r, T: Decode<'r, sqlx::Postgres>>(v: &PgValueRef<'r>) -> Option<T> {
    T::decode(v.clone()).ok()
}

/// 逐格解码：公共 API 尝试链
fn cell(v: &PgValueRef<'_>) -> Value {
    if v.is_null() {
        return Value::Null;
    }
    try_dec::<bool>(v)
        .map(|b| json!(b))
        .or_else(|| try_dec::<i64>(v).map(|n| json!(n)))
        .or_else(|| try_dec::<f64>(v).map(|f| json!(f)))
        .or_else(|| {
            try_dec::<rust_decimal::Decimal>(v).map(|d| json!(d.to_string())) // NUMERIC 保精度
        })
        .or_else(|| try_dec::<uuid::Uuid>(v).map(|u| json!(u.to_string())))
        .or_else(|| {
            try_dec::<chrono::DateTime<chrono::Utc>>(v) // TIMESTAMPTZ
                .map(|d| json!(d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)))
        })
        .or_else(|| try_dec::<chrono::NaiveDateTime>(v).map(|d| json!(d.to_string()))) // TIMESTAMP
        .or_else(|| try_dec::<chrono::NaiveDate>(v).map(|d| json!(d.to_string())))
        .or_else(|| try_dec::<chrono::NaiveTime>(v).map(|t| json!(t.to_string())))
        .or_else(|| try_dec::<serde_json::Value>(v)) // JSON/JSONB
        .or_else(|| try_dec::<String>(v).map(|s| json!(s))) // TEXT/VARCHAR/NAME/枚举领域
        .unwrap_or_else(|| fb(v))
}

/// 兜底：字节 → base64 → 类型名占位
fn fb(v: &PgValueRef<'_>) -> Value {
    match try_dec::<Vec<u8>>(v) {
        Some(b) => json!(format!(
            "base64:{}",
            base64::engine::general_purpose::STANDARD.encode(b)
        )),
        None => json!(format!("<undecodable {}>", v.type_info())),
    }
}
