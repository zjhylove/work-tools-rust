//! # CSV 大文件无损拆分
//!
//! 按原始字节行拆分（不做 CSV 规范化重写，输出与输入逐字节一致），
//! 每个分片可选携带表头；分片命名 `{stem}.part001.csv`。

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

pub const MIN_LINES_PER_FILE: u64 = 1;
pub const MAX_LINES_PER_FILE: u64 = 1_000_000;
const MAX_PARTS: usize = 1000;

#[derive(Debug, Deserialize)]
pub struct SplitParams {
    pub path: String,
    /// 每个分片的数据行数（不含表头）
    pub lines_per_file: u64,
    /// 缺省 = 源文件目录
    #[serde(default)]
    pub output_dir: Option<String>,
    #[serde(default = "default_true")]
    pub has_header: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct SplitOut {
    pub files: Vec<String>,
    pub total_data_lines: u64,
}

pub fn split_csv(p: &SplitParams) -> Result<SplitOut> {
    let lines_per = p
        .lines_per_file
        .clamp(MIN_LINES_PER_FILE, MAX_LINES_PER_FILE);
    let src = Path::new(&p.path);
    if !src.exists() {
        return Err(anyhow!("文件不存在"));
    }
    let out_dir = match &p.output_dir {
        Some(d) if !d.trim().is_empty() => PathBuf::from(d),
        _ => src
            .parent()
            .ok_or_else(|| anyhow!("无法确定输出目录"))?
            .to_path_buf(),
    };
    std::fs::create_dir_all(&out_dir)?;
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow!("文件名含无法处理的字符"))?
        .to_string();

    let reader = File::open(src).map_err(|e| anyhow!("文件无法打开: {e}"))?;
    let mut br = BufReader::with_capacity(256 * 1024, reader);

    // 预读表头（has_header 时每个分片写入）
    let mut header: Option<Vec<u8>> = None;
    if p.has_header {
        let mut line = Vec::new();
        if br.read_until(b'\n', &mut line)? > 0 {
            header = Some(line);
        }
    }

    let mut files: Vec<String> = Vec::new();
    let mut part = 0usize;
    let mut data_lines_in_part = 0u64;
    let mut total_data_lines = 0u64;
    let mut writer: Option<BufWriter<File>> = None;

    let open_next = |part: usize, files: &mut Vec<String>| -> Result<BufWriter<File>> {
        let name = format!("{stem}.part{:03}.csv", part + 1);
        let path = out_dir.join(&name);
        let w = BufWriter::new(File::create(&path).map_err(|e| anyhow!("创建分片失败: {e}"))?);
        files.push(path.to_string_lossy().into_owned());
        Ok(w)
    };

    let mut line = Vec::new();
    loop {
        line.clear();
        if br.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        if data_lines_in_part.is_multiple_of(lines_per) {
            // 开新分片
            if let Some(mut w) = writer.take() {
                w.flush()?;
            }
            if files.len() >= MAX_PARTS {
                return Err(anyhow!("分片数超过 {MAX_PARTS}，请增大每片行数"));
            }
            let mut w = open_next(part, &mut files)?;
            part += 1;
            if let Some(h) = &header {
                w.write_all(h)?;
            }
            writer = Some(w);
        }
        if let Some(w) = writer.as_mut() {
            w.write_all(&line)?;
        }
        data_lines_in_part += 1;
        total_data_lines += 1;
    }
    if let Some(mut w) = writer.take() {
        w.flush()?;
    }

    // 空文件（只有表头没有数据行）不应产生分片
    if total_data_lines == 0 {
        for f in &files {
            let _ = std::fs::remove_file(f);
        }
        files.clear();
    }

    Ok(SplitOut {
        files,
        total_data_lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn split_with_header_every_part() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("data.csv");
        fs::write(&p, "id,name\n1,a\n2,b\n3,c\n4,d\n5,e\n").unwrap();
        let out = split_csv(&SplitParams {
            path: p.to_str().unwrap().into(),
            lines_per_file: 2,
            output_dir: None,
            has_header: true,
        })
        .unwrap();
        assert_eq!(out.files.len(), 3);
        assert_eq!(out.total_data_lines, 5);
        let first = fs::read_to_string(&out.files[0]).unwrap();
        assert!(first.starts_with("id,name\n"));
        assert_eq!(first.lines().count(), 3); // header + 2
        assert_eq!(
            fs::read_to_string(&out.files[2]).unwrap().lines().count(),
            2
        ); // header + 1
    }

    #[test]
    fn split_without_header_exact_split() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("data.csv");
        fs::write(&p, "1\n2\n3\n4\n").unwrap();
        let out = split_csv(&SplitParams {
            path: p.to_str().unwrap().into(),
            lines_per_file: 2,
            output_dir: Some(dir.path().join("out").to_string_lossy().into_owned()),
            has_header: false,
        })
        .unwrap();
        assert_eq!(out.files.len(), 2);
        assert_eq!(fs::read_to_string(&out.files[0]).unwrap(), "1\n2\n");
        assert_eq!(fs::read_to_string(&out.files[1]).unwrap(), "3\n4\n");
    }

    #[test]
    fn empty_file_produces_no_parts() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("empty.csv");
        fs::write(&p, "").unwrap();
        let out = split_csv(&SplitParams {
            path: p.to_str().unwrap().into(),
            lines_per_file: 100,
            output_dir: None,
            has_header: true,
        })
        .unwrap();
        assert!(out.files.is_empty());
        assert_eq!(out.total_data_lines, 0);
    }

    #[test]
    fn missing_source_errors() {
        assert!(split_csv(&SplitParams {
            path: "Z:/none.csv".into(),
            lines_per_file: 100,
            output_dir: None,
            has_header: true,
        })
        .is_err());
    }
}
