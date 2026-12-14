//! # CSV 解析封装
//!
//! 统一构建带分隔符的 csv Reader；分隔符 `"auto"` 时做简单嗅探
//! （样本内出现次数最多的候选分隔符）。

use anyhow::{anyhow, Result};
use std::fs::File;
use std::path::Path;

pub const DELIMITER_CANDIDATES: [u8; 4] = [b',', b';', b'\t', b'|'];
pub const SNIFF_SAMPLE: u64 = 8 * 1024;

/// 解析分隔符参数：auto → 嗅探；否则取首字节
pub fn resolve_delimiter(delimiter: &str, path: &str) -> Result<u8> {
    if delimiter == "auto" {
        return sniff_delimiter(path);
    }
    let bytes = delimiter.as_bytes();
    if bytes.len() == 1 && DELIMITER_CANDIDATES.contains(&bytes[0]) {
        return Ok(bytes[0]);
    }
    Err(anyhow!("分隔符仅支持 auto / , / ; / \\t / |"))
}

/// 嗅探：读前 8KB，取候选分隔符中出现次数最多者；全部为 0 则默认逗号
fn sniff_delimiter(path: &str) -> Result<u8> {
    use std::io::Read;
    let f = File::open(path).map_err(|e| anyhow!("文件无法打开: {e}"))?;
    let mut sample = Vec::new();
    f.take(SNIFF_SAMPLE).read_to_end(&mut sample)?;
    // 保持候选顺序中的首个最大值（平票时优先逗号）
    let mut best = b',';
    let mut best_count = sample.iter().filter(|&&b| b == b',').count();
    for d in [b';', b'\t', b'|'] {
        let c = sample.iter().filter(|&&b| b == d).count();
        if c > best_count {
            best = d;
            best_count = c;
        }
    }
    Ok(best)
}

/// 构建流式 csv Reader
pub fn open_reader(path: &str, delimiter: u8, has_header: bool) -> Result<csv::Reader<File>> {
    if !Path::new(path).exists() {
        return Err(anyhow!("文件不存在"));
    }
    csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(has_header)
        .flexible(true)
        .from_path(path)
        .map_err(|e| anyhow!("CSV 解析失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn sniff_semicolon_beats_comma() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.csv");
        let mut f = File::create(&p).unwrap();
        f.write_all(b"a;b;c\n1;2;3\n1;2;3\n").unwrap();
        drop(f);
        assert_eq!(sniff_delimiter(p.to_str().unwrap()).unwrap(), b';');
    }

    #[test]
    fn sniff_defaults_to_comma_when_no_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("n.csv");
        File::create(&p).unwrap().write_all(b"abc\ndef\n").unwrap();
        assert_eq!(sniff_delimiter(p.to_str().unwrap()).unwrap(), b',');
    }

    #[test]
    fn explicit_delimiter_and_reject() {
        assert_eq!(resolve_delimiter("\t", "x").unwrap(), b'\t');
        assert_eq!(resolve_delimiter("|", "x").unwrap(), b'|');
        // auto 需要打开文件嗅探
        assert!(resolve_delimiter("auto", "Z:/none.csv").is_err());
        // 非候选分隔符拒绝
        assert!(resolve_delimiter("||", "x").is_err());
    }
}
