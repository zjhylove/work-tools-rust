//! # 流式日志扫描
//!
//! 逐行流式读取（256KB 缓冲 + `read_until`），全程不缓存文件内容——
//! GB 级文件内存占用恒定。匹配统一走 `regex::bytes`（文本模式为转义字面量，
//! 正则模式为用户模式），字节级匹配避免逐行 UTF-8 转换开销；
//! 仅命中行才做 UTF-8 降级转换与截断。
//!
//! 宿主对 `handle_call` 有 30s 硬超时（spawn_blocking + timeout），
//! 超大文件扫描受此约束——常规 GB 级文件远低于该上限。

use anyhow::{anyhow, Result};
use regex::bytes::{Regex as BytesRegex, RegexBuilder as BytesRegexBuilder};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::time::Instant;

/// 单行展示截断（超出追加截断标记）
pub const MAX_LINE_CHARS: usize = 4096;
pub const DEFAULT_MAX_RETURN: usize = 200;
pub const MAX_MAX_RETURN: usize = 2000;

#[derive(Debug, Deserialize)]
pub struct ScanParams {
    pub path: String,
    /// text | regex
    pub mode: String,
    #[serde(default)]
    pub keyword: String,
    #[serde(default)]
    pub case_sensitive: bool,
    /// 反选：输出不匹配的行
    #[serde(default)]
    pub invert: bool,
    #[serde(default)]
    pub rows_limit: Option<usize>,
    /// 跳过前 N 条匹配（分页）
    #[serde(default)]
    pub match_offset: Option<u64>,
}

#[derive(Debug, Serialize, Clone)]
pub struct LineRow {
    /// 1 起始行号
    pub n: u64,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct ScanResult {
    pub total_lines: u64,
    pub total_matched: u64,
    pub rows: Vec<LineRow>,
    /// 匹配数超出返回窗口（还有未展示的匹配）
    pub truncated: bool,
    pub scan_ms: u64,
    pub file_size: u64,
}

/// 匹配器统一编译为字节正则：文本模式 = 转义字面量（memchr 加速），
/// 正则模式 = 用户模式；空关键字 = 匹配所有行。大小写不敏感走正则 flag。
pub fn build_matcher(mode: &str, keyword: &str, case_sensitive: bool) -> Result<BytesRegex> {
    if mode != "text" && mode != "regex" {
        return Err(anyhow!("mode 仅支持 text / regex"));
    }
    let pattern = if mode == "text" {
        regex::escape(keyword)
    } else {
        keyword.to_string()
    };
    BytesRegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| anyhow!("正则表达式无效: {e}"))
}

fn truncate_line(s: String) -> String {
    if s.chars().count() <= MAX_LINE_CHARS {
        return s;
    }
    let head: String = s.chars().take(MAX_LINE_CHARS).collect();
    format!("{head} …（超长行已截断）")
}

/// 流式扫描：统计总行数/匹配数，返回匹配窗口 [offset, offset+limit)
pub fn scan(p: &ScanParams) -> Result<ScanResult> {
    let matcher = build_matcher(&p.mode, &p.keyword, p.case_sensitive)?;
    let file = File::open(&p.path).map_err(|e| anyhow!("文件无法打开: {e}"))?;
    let file_size = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let limit = p
        .rows_limit
        .unwrap_or(DEFAULT_MAX_RETURN)
        .clamp(1, MAX_MAX_RETURN);
    let offset = p.match_offset.unwrap_or(0);

    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut total_lines = 0u64;
    let mut matched = 0u64;
    let mut rows: Vec<LineRow> = Vec::new();
    let started = Instant::now();

    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        total_lines += 1;
        // 去行尾 \n / \r\n（末行可无换行）
        if buf.last() == Some(&b'\n') {
            buf.pop();
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
        }
        if matcher.is_match(&buf) != p.invert {
            matched += 1;
            if matched > offset && (rows.len() as u64) < limit as u64 {
                rows.push(LineRow {
                    n: total_lines,
                    text: truncate_line(String::from_utf8_lossy(&buf).into_owned()),
                });
            }
        }
    }

    let truncated = matched > offset + rows.len() as u64;
    Ok(ScanResult {
        total_lines,
        total_matched: matched,
        rows,
        truncated,
        scan_ms: started.elapsed().as_millis() as u64,
        file_size,
    })
}

#[derive(Debug, Deserialize)]
pub struct ReadParams {
    pub path: String,
    /// 1 起始行号
    #[serde(default)]
    pub start: Option<u64>,
    #[serde(default)]
    pub count: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct ReadResult {
    pub rows: Vec<LineRow>,
    pub start: u64,
    pub total_lines: u64,
}

/// 行号窗口读取：返回 [start, start+count) 的行与全文件行数（完整流式统计）
pub fn read_lines(p: &ReadParams) -> Result<ReadResult> {
    let start = p.start.unwrap_or(1).max(1);
    let count = p
        .count
        .unwrap_or(DEFAULT_MAX_RETURN)
        .clamp(1, MAX_MAX_RETURN);
    let file = File::open(&p.path).map_err(|e| anyhow!("文件无法打开: {e}"))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut rows: Vec<LineRow> = Vec::new();
    let mut total_lines = 0u64;
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        total_lines += 1;
        if total_lines >= start && (rows.len() as u64) < count as u64 {
            if buf.last() == Some(&b'\n') {
                buf.pop();
                if buf.last() == Some(&b'\r') {
                    buf.pop();
                }
            }
            rows.push(LineRow {
                n: total_lines,
                text: truncate_line(String::from_utf8_lossy(&buf).into_owned()),
            });
        }
    }
    Ok(ReadResult {
        rows,
        start,
        total_lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 写临时日志文件并返回路径
    fn write_log(content: &str) -> Result<std::path::PathBuf> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.log");
        let mut f = File::create(&path)?;
        f.write_all(content.as_bytes())?;
        // 保住临时目录生命周期到断言结束：泄漏目录（进程退出回收）
        let path = path.clone();
        std::mem::forget(dir);
        Ok(path)
    }

    fn scan_of(
        path: &str,
        mode: &str,
        keyword: &str,
        cs: bool,
        inv: bool,
        limit: Option<usize>,
        offset: Option<u64>,
    ) -> ScanResult {
        scan(&ScanParams {
            path: path.into(),
            mode: mode.into(),
            keyword: keyword.into(),
            case_sensitive: cs,
            invert: inv,
            rows_limit: limit,
            match_offset: offset,
        })
        .expect("扫描失败")
    }

    const SAMPLE: &str = "2026-12-10 10:00:01 INFO service started port=8080\n\
        2026-12-10 10:00:02 ERROR db connect failed: timeout\n\
        2026-12-10 10:00:03 INFO retry scheduled\n\
        2026-12-10 10:00:04 WARN slow query 1200ms\n\
        2026-12-10 10:00:05 ERROR give up after 3 attempts\n\
        2026-12-10 10:00:06 INFO shutdown complete\n";

    #[test]
    fn text_filter_case_insensitive_default() {
        let path = write_log(SAMPLE).unwrap();
        let r = scan_of(
            path.to_str().unwrap(),
            "text",
            "error",
            false,
            false,
            None,
            None,
        );
        assert_eq!(r.total_lines, 6);
        assert_eq!(r.total_matched, 2);
        assert_eq!(r.rows[0].n, 2);
        assert_eq!(r.rows[1].n, 5);
        assert!(!r.truncated);
    }

    #[test]
    fn text_filter_case_sensitive() {
        let path = write_log(SAMPLE).unwrap();
        let r = scan_of(
            path.to_str().unwrap(),
            "text",
            "error",
            true,
            false,
            None,
            None,
        );
        assert_eq!(r.total_matched, 0);
    }

    #[test]
    fn regex_filter_and_invert() {
        let path = write_log(SAMPLE).unwrap();
        let r = scan_of(
            path.to_str().unwrap(),
            "regex",
            "ERROR|WARN",
            false,
            false,
            None,
            None,
        );
        assert_eq!(r.total_matched, 3);
        // 反选：非 INFO 行 = ERROR×2 + WARN×1
        let r = scan_of(
            path.to_str().unwrap(),
            "text",
            "INFO",
            false,
            true,
            None,
            None,
        );
        assert_eq!(r.total_matched, 3);
        assert_eq!(r.rows[0].n, 2);
    }

    #[test]
    fn window_offset_and_truncation() {
        let path = write_log(SAMPLE).unwrap();
        let r = scan_of(
            path.to_str().unwrap(),
            "text",
            "ERROR",
            false,
            false,
            Some(1),
            None,
        );
        assert!(r.truncated, "取 1 条应标记截断");
        assert_eq!(r.rows.len(), 1);
        // 分页：跳过第 1 条匹配
        let r = scan_of(
            path.to_str().unwrap(),
            "text",
            "ERROR",
            false,
            false,
            Some(1),
            Some(1),
        );
        assert!(!r.truncated);
        assert_eq!(r.rows[0].n, 5);
    }

    #[test]
    fn empty_keyword_matches_all() {
        let path = write_log(SAMPLE).unwrap();
        let r = scan_of(path.to_str().unwrap(), "text", "", false, false, None, None);
        assert_eq!(r.total_matched, r.total_lines);
    }

    #[test]
    fn invalid_regex_fails_cleanly() {
        let path = write_log(SAMPLE).unwrap();
        let err = scan(&ScanParams {
            path: path.to_str().unwrap().into(),
            mode: "regex".into(),
            keyword: "([bad".into(),
            case_sensitive: false,
            invert: false,
            rows_limit: None,
            match_offset: None,
        })
        .unwrap_err();
        assert!(err.to_string().contains("正则表达式无效"));
    }

    #[test]
    fn long_line_truncated_and_missing_file_errors() {
        let long = format!("{}x\n", "y".repeat(6000));
        let path = write_log(&long).unwrap();
        let r = scan_of(
            path.to_str().unwrap(),
            "text",
            "y",
            false,
            false,
            None,
            None,
        );
        let text = &r.rows[0].text;
        assert!(text.chars().count() < 6000 && text.contains("超长行已截断"));

        assert!(scan(&ScanParams {
            path: "Z:/no/such/file.log".into(),
            mode: "text".into(),
            keyword: "a".into(),
            case_sensitive: false,
            invert: false,
            rows_limit: None,
            match_offset: None,
        })
        .is_err());
    }

    #[test]
    fn read_lines_window_and_total() {
        let path = write_log(SAMPLE).unwrap();
        let r = read_lines(&ReadParams {
            path: path.to_str().unwrap().into(),
            start: Some(2),
            count: Some(3),
        })
        .unwrap();
        assert_eq!(r.total_lines, 6);
        assert_eq!(r.rows.len(), 3);
        assert_eq!(r.rows[0].n, 2);
        assert_eq!(r.rows[2].n, 4);
        // 末行无换行符也计入
        let no_nl = write_log("a\nb\nc").unwrap();
        let r = read_lines(&ReadParams {
            path: no_nl.to_str().unwrap().into(),
            start: None,
            count: None,
        })
        .unwrap();
        assert_eq!(r.total_lines, 3);
        assert_eq!(r.rows.last().unwrap().text, "c");
    }

    #[test]
    fn crlf_handled() {
        let path = write_log("a\r\nb\r\n").unwrap();
        let r = read_lines(&ReadParams {
            path: path.to_str().unwrap().into(),
            start: None,
            count: None,
        })
        .unwrap();
        assert_eq!(r.rows[0].text, "a");
        assert_eq!(r.rows[1].text, "b");
    }
}
