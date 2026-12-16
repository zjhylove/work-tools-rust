//! # 对象存储统一抽象层
//!
//! 定义了统一的 trait，使得阿里云 OSS 和腾讯云 COS 可以通过相同的接口访问。
//!
//! ## 设计模式: 策略模式 (Strategy Pattern)
//! `ObjectStoreProvider` trait 定义了对象存储的通用接口。
//! `OssClient` 和 `CosClient` 各自实现这个 trait，提供厂商特定的逻辑。
//! 调用方只需要使用 `Box<dyn ObjectStoreProvider>`，不关心具体实现。
//!
//! ## Rust 知识点
//! - `trait`: 定义共享行为
//! - `Box<dyn Trait>`: 动态分发，运行时多态
//! - `Result<T>`: 使用 anyhow 的错误类型（灵活的错误处理）
//! - 关联常量/类型: trait 可以定义类型别名（如 `type HmacSha1`）

use crate::models::{BucketInfo, ObjectInfo};
use anyhow::Result;
use hmac::Hmac;
use sha1::Sha1;

/// HMAC-SHA1 的类型别名
/// 在多个云服务商的 API 签名中都会用到
pub type HmacSha1 = Hmac<Sha1>;

/// 云服务商统一接口
///
/// ## 为什么用 trait 而不是 enum？
/// - trait: 可以无限制地添加新的云服务商（开放封闭原则）
/// - enum: 添加新的服务商需要修改所有 match 分支
///
/// trait 更适合"需要扩展但不需要穷举"的场景。
pub trait ObjectStoreProvider {
    /// 列出所有存储桶（Bucket）
    fn list_buckets(&self, region: &str) -> Result<Vec<BucketInfo>>;

    /// 列出存储桶中的对象（支持前缀过滤、分隔符、最大数量限制）
    /// 返回 (对象列表, 公共前缀列表, 是否仍有更多结果被截断)
    fn list_objects(
        &self,
        bucket: &str,
        region: &str,
        prefix: &str,
        delimiter: Option<&str>,
        max_keys: Option<u32>,
    ) -> Result<(Vec<ObjectInfo>, Vec<String>, bool)>;

    /// 下载对象内容（返回字节数组）
    fn get_object(&self, bucket: &str, region: &str, key: &str) -> Result<Vec<u8>>;

    /// 获取对象元数据（不下载内容）
    fn head_object(&self, bucket: &str, region: &str, key: &str) -> Result<ObjectInfo>;

    /// 上传对象
    fn put_object(
        &self,
        bucket: &str,
        region: &str,
        key: &str,
        data: &[u8],
        content_type: &str,
    ) -> Result<()>;

    /// 删除对象
    fn delete_object(&self, bucket: &str, region: &str, key: &str) -> Result<()>;
}

// ── 共享工具函数 ──

/// 移除 XML 标签（用于解析云服务商的 XML 响应）
/// 例如: strip_tag("<Bucket>my-bucket</Bucket>", "Bucket") → "my-bucket"
/// 标签内文本会做 XML 实体解码（key 含 `& < >` 时响应里是转义过的）。
pub fn strip_tag(s: &str, tag: &str) -> String {
    let raw = s
        .trim()
        .replace(&format!("<{}>", tag), "")
        .replace(&format!("</{}>", tag), "");
    xml_decode(raw.trim())
}

/// 解码 XML 文本节点中的实体（`&lt;` `&gt;` `&amp;` `&quot;` `&apos;` 与数字实体）。
///
/// 不解码会导致文件名展示错误，且后续用转义后的 key 去请求 404。
/// 数字实体先解码、`&amp;` 最后解码，保证 `&amp;lt;` → 字面 `&lt;` 不二次解码。
pub fn xml_decode(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        let rest = &s[i..];
        if let Some(end) = rest.find(';') {
            let ent = &rest[1..end];
            let decoded: Option<char> =
                if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                } else if let Some(dec) = ent.strip_prefix('#') {
                    dec.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    match ent {
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" => Some('\''),
                        "amp" => Some('&'),
                        _ => None,
                    }
                };
            if let Some(ch) = decoded {
                out.push(ch);
                // 跳过已消费的 "entity;" 部分（& 本身已在 next() 消费）
                for _ in 0..ent.len() + 1 {
                    chars.next();
                }
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// URL 编码（查询串值用；空格编码为 %20 而非 +，避免服务端按表单语义歧义解码）
pub fn urlenc(s: &str) -> String {
    pct_encode(s)
}

/// 路径百分比编码（RFC 3986：保留 `A-Z a-z 0-9 - . _ ~` 与 `/`，其余一律 %XX）。
///
/// 注意：不能用 form-urlencoded 编码——它把空格编码成 `+`，而在 URL **路径**里
/// `+` 是字面加号，`a b.txt` 会被请求成 `a+b.txt`，OSS/COS 找不到对象
/// （NoSuchKey），且签名（用原始 key）与服务端解出的 key 不一致（403）。
///
/// ## Rust 知识点: 迭代器链
/// `s.split('/').map(urlenc).collect::<Vec<_>>().join("/")`:
/// 1. 按 `/` 分割路径
/// 2. 对每个段进行 URL 编码
/// 3. 用 `/` 重新连接
///    这样可以保持路径结构的同时编码特殊字符。
pub fn pct_encode(s: &str) -> String {
    s.split('/')
        .map(|seg| {
            let mut out = String::with_capacity(seg.len());
            for b in seg.bytes() {
                match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                        out.push(b as char)
                    }
                    _ => out.push_str(&format!("%{:02X}", b)),
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pct_encode_space_is_percent20_not_plus() {
        // 旧实现用 form-urlencoded，空格变成 '+'，在 URL 路径里语义完全不同
        assert_eq!(pct_encode("a b.txt"), "a%20b.txt");
        assert_eq!(pct_encode("a+b.txt"), "a%2Bb.txt");
    }

    #[test]
    fn test_pct_encode_keeps_path_structure() {
        assert_eq!(
            pct_encode("dir/sub/中文 文件.pdf"),
            "dir/sub/%E4%B8%AD%E6%96%87%20%E6%96%87%E4%BB%B6.pdf"
        );
        assert_eq!(pct_encode("plain.txt"), "plain.txt");
    }

    #[test]
    fn test_xml_decode_named_entities() {
        assert_eq!(xml_decode("a&amp;b"), "a&b");
        assert_eq!(
            xml_decode("&lt;tag&gt; &quot;q&quot; &apos;p&apos;"),
            "<tag> \"q\" 'p'"
        );
    }

    #[test]
    fn test_xml_decode_no_double_decode() {
        // 源文本 "&amp;lt;" 是字面 "&lt;"，只应解码一层
        assert_eq!(xml_decode("&amp;lt;"), "&lt;");
    }

    #[test]
    fn test_xml_decode_numeric_entities() {
        assert_eq!(xml_decode("&#22823;&#x5C0F;"), "大小");
        assert_eq!(xml_decode("no entity here"), "no entity here");
        assert_eq!(xml_decode("bad &unknown; stays"), "bad &unknown; stays");
    }

    #[test]
    fn test_strip_tag_decodes_entities() {
        assert_eq!(strip_tag("<Key>a&amp;b.txt</Key>", "Key"), "a&b.txt");
    }
}
