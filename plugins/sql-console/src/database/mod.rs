//! # 查询执行层
//!
//! 只读守卫（关键词白名单 + INTO OUTFILE 扫描）→ 方言执行器
//! （READ ONLY 事务 + 流式取行 + 逐单元格类型解码）。
//! 双保险：关键词守卫快失败，READ ONLY 事务兜底拦截绕过白名单的写法
//! （如 PostgreSQL `WITH ... DELETE`）。

pub mod mysql;
pub mod postgres;

use crate::storage::{ConnectionConfig, DatabaseType};
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::time::Duration;

/// 默认行数上限，可传参 1..=2000
pub const DEFAULT_ROWS_LIMIT: usize = 500;
pub const MAX_ROWS_LIMIT: usize = 2000;
pub const CONNECT_TIMEOUT_SECS: u64 = 8;
pub const DEFAULT_QUERY_TIMEOUT_MS: u64 = 30_000;
pub const MAX_QUERY_TIMEOUT_MS: u64 = 300_000;

/// 查询结果（截断时 truncated=true，rows 为已取行数）
#[derive(Debug, serde::Serialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub rows_returned: usize,
    pub truncated: bool,
    pub duration_ms: u64,
}

/// 只读守卫：剥离前导注释取首个关键词，白名单之外一律拒绝；
/// 全文扫描 INTO OUTFILE / DUMPFILE（SELECT 写文件不经过首个关键词）。
pub fn ensure_readonly(sql: &str) -> Result<()> {
    let lowered = sql.to_lowercase();
    if lowered.contains("into outfile") || lowered.contains("into dumpfile") {
        return Err(anyhow!("只读模式禁止 INTO OUTFILE/DUMPFILE（服务端写文件）"));
    }

    let first = first_keyword(sql).ok_or_else(|| anyhow!("无法识别 SQL 语句（空或纯注释）"))?;
    const ALLOWED: [&str; 6] = ["SELECT", "SHOW", "DESCRIBE", "DESC", "EXPLAIN", "WITH"];
    if !ALLOWED.contains(&first.as_str()) {
        return Err(anyhow!(
            "只读模式仅允许 SELECT/SHOW/DESCRIBE/DESC/EXPLAIN/WITH，收到: {first}"
        ));
    }
    Ok(())
}

/// 多语句拒绝（结果解析按单结果集设计）：引号感知扫描，跳过 `'…'`/`"…"`/`` `…` ``
/// 字面量与反斜杠转义后，`;` 后仍有非空白内容即拒绝。
pub fn ensure_single_statement(sql: &str) -> Result<()> {
    let bytes = sql.as_bytes();
    let mut in_single = false; // '…'
    let mut in_double = false; // "…"
    let mut in_backtick = false; // `…`
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'\'' if !in_double && !in_backtick => {
                // '' 为字面量内的引号转义
                if in_single && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = !in_single;
            }
            b'"' if !in_single && !in_backtick => in_double = !in_double,
            b'`' if !in_single && !in_double => in_backtick = !in_backtick,
            b'\\' if in_single || in_double => i += 1, // 反斜杠转义下一字节
            b';' if !in_single && !in_double && !in_backtick => {
                if !sql[i + 1..].trim().is_empty() {
                    return Err(anyhow!("仅支持单条 SQL 语句（分号后有多余内容）"));
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok(())
}

/// 剥离前导注释（`/* */`、`--`、`#`）与空白，返回首个标识符（大写）
fn first_keyword(sql: &str) -> Option<String> {
    let mut rest = sql.trim_start();
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("/*") {
            rest = r.split_once("*/")?.1;
            continue;
        }
        if let Some(r) = rest.strip_prefix("--") {
            rest = r.split_once('\n').map(|(_, x)| x).unwrap_or("");
            continue;
        }
        if let Some(r) = rest.strip_prefix('#') {
            rest = r.split_once('\n').map(|(_, x)| x).unwrap_or("");
            continue;
        }
        break;
    }
    let word: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphabetic() || *c == '_')
        .collect();
    Some(word.to_uppercase()).filter(|w| !w.is_empty())
}

/// 行数/超时参数钳制
pub fn rows_limit_of(rows_limit: Option<usize>) -> usize {
    rows_limit.unwrap_or(DEFAULT_ROWS_LIMIT).clamp(1, MAX_ROWS_LIMIT)
}

pub fn timeout_of(timeout_ms: Option<u64>) -> Duration {
    Duration::from_millis(
        timeout_ms
            .unwrap_or(DEFAULT_QUERY_TIMEOUT_MS)
            .clamp(1, MAX_QUERY_TIMEOUT_MS),
    )
}

/// 入口：按方言分发执行（守卫 → 执行 → 超时包装在方言内部完成）
pub async fn run_query(
    config: &ConnectionConfig,
    password: &str,
    sql: &str,
    rows_limit: Option<usize>,
    timeout_ms: Option<u64>,
) -> Result<QueryResult> {
    ensure_readonly(sql)?;
    ensure_single_statement(sql)?;
    let limit = rows_limit_of(rows_limit);
    let timeout = timeout_of(timeout_ms);
    match config.db_type {
        DatabaseType::MySQL => mysql::run(config, password, sql, limit, timeout).await,
        DatabaseType::PostgreSQL => postgres::run(config, password, sql, limit, timeout).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_allows_read_keywords() {
        for s in [
            "SELECT 1",
            "  select * from t where a = 1",
            "/* c */SELECT 1",
            "-- line\nselect 1",
            "/*多\n行*/\nSELECT 1",
            "# mysql 注释\nSELECT 1",
            "SHOW TABLES",
            "DESCRIBE t",
            "DESC t",
            "EXPLAIN SELECT 1",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "select 1;",
            "SELECT 'insert into t values (1)';",
        ] {
            assert!(ensure_readonly(s).is_ok(), "应放行: {s}");
        }
    }

    #[test]
    fn guard_rejects_writes() {
        for s in [
            "INSERT INTO t VALUES (1)",
            "UPDATE t SET a = 1",
            "DELETE FROM t",
            "DROP TABLE t",
            "CREATE TABLE t (a INT)",
            "ALTER TABLE t ADD b INT",
            "TRUNCATE TABLE t",
            "GRANT ALL ON *.* TO u",
            "CALL do_stuff()",
            "SET @a = 1",
            "USE other_db",
            "LOCK TABLES t READ",
        ] {
            assert!(ensure_readonly(s).is_err(), "应拒绝: {s}");
        }
    }

    #[test]
    fn guard_rejects_server_side_file_write() {
        assert!(ensure_readonly("SELECT * FROM t INTO OUTFILE '/tmp/x'").is_err());
        assert!(ensure_readonly("SELECT * FROM t INTO DUMPFILE '/tmp/x'").is_err());
    }

    #[test]
    fn guard_rejects_empty_and_comment_only() {
        assert!(ensure_readonly("").is_err());
        assert!(ensure_readonly("   ").is_err());
        assert!(ensure_readonly("-- 只有注释").is_err());
        assert!(ensure_readonly("/* 未闭合注释").is_err());
    }

    #[test]
    fn single_statement_check() {
        assert!(ensure_single_statement("SELECT 1").is_ok());
        assert!(ensure_single_statement("SELECT 1;").is_ok());
        assert!(ensure_single_statement("SELECT 1 ; ").is_ok());
        assert!(ensure_single_statement("SELECT 1; DROP TABLE t").is_err());
        // 字符串/标识符字面量里的分号不算分隔符
        assert!(ensure_single_statement("SELECT ';'").is_ok());
        assert!(ensure_single_statement("SELECT 'a;b' FROM t;").is_ok());
        assert!(ensure_single_statement("SELECT \"x;y\"").is_ok());
        assert!(ensure_single_statement("SELECT `col;name` FROM t").is_ok());
        assert!(ensure_single_statement(r"SELECT 'a\'b;c'").is_ok()); // 反斜杠转义
    }

    #[test]
    fn limit_and_timeout_clamp() {
        assert_eq!(rows_limit_of(None), DEFAULT_ROWS_LIMIT);
        assert_eq!(rows_limit_of(Some(0)), 1);
        assert_eq!(rows_limit_of(Some(99_999)), MAX_ROWS_LIMIT);
        assert_eq!(timeout_of(Some(0)), Duration::from_millis(1));
        assert_eq!(timeout_of(Some(u64::MAX)), Duration::from_millis(MAX_QUERY_TIMEOUT_MS));
    }
}
