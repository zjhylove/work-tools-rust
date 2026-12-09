//! # 加密编码工具插件
//!
//! 常用加密 / 签名 / 编码算法的统一计算入口：
//! - 哈希：MD5 / SHA-1 / SHA-256 / SHA-512
//! - 签名：HMAC-MD5 / HMAC-SHA-1 / HMAC-SHA-256 / HMAC-SHA-512（需密钥）
//! - 编码：URL 编码/解码、Base64 编码/解码、Hex 编码/解码
//!
//! 前端输入原始字符串并选择算法，后端 `compute` 一次性计算返回。
//! 状态无关（无持久化数据），实现最简插件形态。

use anyhow::{anyhow, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use md5::Md5;
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use worktools_plugin_api::Plugin;

/// RFC 3986 非保留字符（A-Za-z0-9 - _ . ~）之外的字符全部百分号编码
const NON_UNRESERVED: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'!')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'*')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

pub struct CryptoTools;

impl CryptoTools {
    /// 字节数组转 hex 字符串（可选拼大写）
    fn to_hex(bytes: &[u8], uppercase: bool) -> String {
        let s: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();
        if uppercase { s.to_uppercase() } else { s }
    }

    /// hex 字符串解码为字节
    fn hex_decode(s: &str) -> Result<Vec<u8>> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(Vec::new());
        }
        if s.len() % 2 != 0 {
            return Err(anyhow!("Hex 解码失败：长度 {} 不是偶数", s.len()));
        }
        let hex_val = |c: u8| -> Result<u8> {
            match c {
                b'0'..=b'9' => Ok(c - b'0'),
                b'a'..=b'f' => Ok(c - b'a' + 10),
                b'A'..=b'F' => Ok(c - b'A' + 10),
                _ => Err(anyhow!("Hex 解码失败：非法字符 '{}'", c as char)),
            }
        };
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len() / 2);
        for pair in bytes.chunks(2) {
            out.push(hex_val(pair[0])? << 4 | hex_val(pair[1])?);
        }
        Ok(out)
    }

    /// URL 解码：%XX 还原 + `+` 视为空格（表单语义，编码时 `+` 会被写成 %2B，往返安全）
    fn url_decode(s: &str) -> Result<String> {
        let normalized = s.replace('+', " ");
        percent_encoding::percent_decode_str(&normalized)
            .decode_utf8()
            .map_err(|e| anyhow!("URL 解码失败：{}", e))
            .map(|c| c.into_owned())
    }

    /// HMAC 计算（按算法选择摘要函数）
    fn hmac_compute(algorithm: &str, key: &[u8], data: &[u8]) -> Vec<u8> {
        fn finalize<M: Mac>(mut mac: M, data: &[u8]) -> Vec<u8> {
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        }
        match algorithm {
            "hmac_md5" => {
                let mac = Hmac::<Md5>::new_from_slice(key).expect("HMAC-MD5 支持任意长度密钥");
                finalize(mac, data)
            }
            "hmac_sha1" => {
                let mac = Hmac::<Sha1>::new_from_slice(key).expect("HMAC-SHA1 支持任意长度密钥");
                finalize(mac, data)
            }
            "hmac_sha256" => {
                let mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC-SHA256 支持任意长度密钥");
                finalize(mac, data)
            }
            _ => {
                let mac = Hmac::<Sha512>::new_from_slice(key).expect("HMAC-SHA512 支持任意长度密钥");
                finalize(mac, data)
            }
        }
    }

    /// 统一计算入口
    pub fn compute(algorithm: &str, input: &str, key: Option<&str>, uppercase: bool) -> Result<String> {
        match algorithm {
            "md5" => Ok(Self::to_hex(&Md5::digest(input.as_bytes()), uppercase)),
            "sha1" => Ok(Self::to_hex(&Sha1::digest(input.as_bytes()), uppercase)),
            "sha256" => Ok(Self::to_hex(&Sha256::digest(input.as_bytes()), uppercase)),
            "sha512" => Ok(Self::to_hex(&Sha512::digest(input.as_bytes()), uppercase)),
            "hmac_md5" | "hmac_sha1" | "hmac_sha256" | "hmac_sha512" => {
                let key = key
                    .filter(|k| !k.is_empty())
                    .ok_or_else(|| anyhow!("HMAC 计算需要提供密钥"))?;
                let out = Self::hmac_compute(algorithm, key.as_bytes(), input.as_bytes());
                Ok(Self::to_hex(&out, uppercase))
            }
            "url_encode" => Ok(utf8_percent_encode(input, NON_UNRESERVED).to_string()),
            "url_decode" => Self::url_decode(input),
            "base64_encode" => Ok(STANDARD.encode(input.as_bytes())),
            "base64_decode" => {
                let bytes = STANDARD
                    .decode(input.trim())
                    .map_err(|e| anyhow!("Base64 解码失败：{}", e))?;
                String::from_utf8(bytes).map_err(|_| anyhow!("Base64 解码失败：结果不是有效 UTF-8 文本"))
            }
            "hex_encode" => Ok(Self::to_hex(input.as_bytes(), uppercase)),
            "hex_decode" => {
                let bytes = Self::hex_decode(input)?;
                String::from_utf8(bytes).map_err(|_| anyhow!("Hex 解码失败：结果不是有效 UTF-8 文本"))
            }
            _ => Err(anyhow!("未知算法: {}", algorithm)),
        }
    }
}

impl Plugin for CryptoTools {
    fn id(&self) -> &str {
        "crypto-tools"
    }

    fn name(&self) -> &str {
        "加密编码工具"
    }

    fn description(&self) -> &str {
        "常用加密/签名/编码算法计算：MD5、SHA、HMAC、URL、Base64、Hex"
    }

    fn version(&self) -> &str {
        "1.0.0"
    }

    fn icon(&self) -> &str {
        "🔐"
    }

    fn get_view(&self) -> String {
        "<div id='app'></div>".to_string()
    }

    fn handle_call(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        match method {
            "compute" => {
                let algorithm = params
                    .get("algorithm")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("缺少 algorithm 参数"))?;
                let input = params
                    .get("input")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("缺少 input 参数"))?;
                let key = params.get("key").and_then(|v| v.as_str());
                let uppercase = params.get("uppercase").and_then(|v| v.as_bool()).unwrap_or(false);

                // 注意：不记录输入内容与密钥，仅记录算法与长度
                tracing::info!(algorithm, size = input.len(), "加密编码计算");
                let output = Self::compute(algorithm, input, key, uppercase)?;
                Ok(serde_json::json!({ "output": output }))
            }
            _ => Err(format!("未知方法: {method}").into()),
        }
    }
}

worktools_plugin_api::export_plugin_api_version!();

#[no_mangle]
pub extern "C" fn plugin_create() -> *mut Box<dyn Plugin> {
    let plugin: Box<Box<dyn Plugin>> = Box::new(Box::new(CryptoTools));
    Box::leak(plugin) as *mut Box<dyn Plugin>
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plugin_info() {
        let plugin = CryptoTools;
        assert_eq!(plugin.id(), "crypto-tools");
        assert_eq!(plugin.name(), "加密编码工具");
        assert_eq!(plugin.version(), "1.0.0");
        assert!(!plugin.icon().is_empty());
        assert!(!plugin.get_view().is_empty());
    }

    #[test]
    fn test_unknown_method() {
        let mut plugin = CryptoTools;
        assert!(plugin.handle_call("nonexistent", serde_json::json!({})).is_err());
    }

    #[test]
    fn test_md5_known_vector() {
        // RFC 1321: md5("abc")
        assert_eq!(CryptoTools::compute("md5", "abc", None, false).unwrap(), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(CryptoTools::compute("md5", "abc", None, true).unwrap(), "900150983CD24FB0D6963F7D28E17F72");
    }

    #[test]
    fn test_sha_known_vectors() {
        // sha1("abc") / sha256("abc") / sha512("abc") 标准参照值
        assert_eq!(
            CryptoTools::compute("sha1", "abc", None, false).unwrap(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            CryptoTools::compute("sha256", "abc", None, false).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            CryptoTools::compute("sha512", "abc", None, false).unwrap(),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }

    #[test]
    fn test_hmac_mirror_computation() {
        // 与 hmac crate 直算逐值一致（四种摘要）
        for (alg, name) in [
            ("hmac_md5", "HMAC-MD5"),
            ("hmac_sha1", "HMAC-SHA1"),
            ("hmac_sha256", "HMAC-SHA256"),
            ("hmac_sha512", "HMAC-SHA512"),
        ] {
            let key = "secret-key";
            let data = "The quick brown fox jumps over the lazy dog";
            let out = CryptoTools::compute(alg, data, Some(key), false).unwrap();
            let expected: Vec<u8> = match alg {
                "hmac_md5" => {
                    let mut m = <Hmac::<Md5>>::new_from_slice(key.as_bytes()).unwrap();
                    m.update(data.as_bytes());
                    m.finalize().into_bytes().to_vec()
                }
                "hmac_sha1" => {
                    let mut m = <Hmac::<Sha1>>::new_from_slice(key.as_bytes()).unwrap();
                    m.update(data.as_bytes());
                    m.finalize().into_bytes().to_vec()
                }
                "hmac_sha256" => {
                    let mut m = <Hmac::<Sha256>>::new_from_slice(key.as_bytes()).unwrap();
                    m.update(data.as_bytes());
                    m.finalize().into_bytes().to_vec()
                }
                _ => {
                    let mut m = <Hmac::<Sha512>>::new_from_slice(key.as_bytes()).unwrap();
                    m.update(data.as_bytes());
                    m.finalize().into_bytes().to_vec()
                }
            };
            assert_eq!(out, CryptoTools::to_hex(&expected, false), "{} 应与镜像计算一致", name);
        }
        // 缺密钥报错
        assert!(CryptoTools::compute("hmac_sha256", "data", None, false).is_err());
    }

    #[test]
    fn test_url_roundtrip() {
        let encoded = CryptoTools::compute("url_encode", "a b&c=1中文", None, false).unwrap();
        assert_eq!(encoded, "a%20b%26c%3D1%E4%B8%AD%E6%96%87");
        let decoded = CryptoTools::compute("url_decode", &encoded, None, false).unwrap();
        assert_eq!(decoded, "a b&c=1中文");
        // + 视为空格
        assert_eq!(CryptoTools::compute("url_decode", "a+b", None, false).unwrap(), "a b");
    }

    #[test]
    fn test_base64_roundtrip() {
        assert_eq!(CryptoTools::compute("base64_encode", "abc", None, false).unwrap(), "YWJj");
        let encoded = CryptoTools::compute("base64_encode", "中文 abc!", None, false).unwrap();
        let decoded = CryptoTools::compute("base64_decode", &encoded, None, false).unwrap();
        assert_eq!(decoded, "中文 abc!");
        assert!(CryptoTools::compute("base64_decode", "!!!非法!!!", None, false).is_err());
    }

    #[test]
    fn test_hex_roundtrip() {
        assert_eq!(CryptoTools::compute("hex_encode", "abc", None, false).unwrap(), "616263");
        assert_eq!(CryptoTools::compute("hex_encode", "abc", None, true).unwrap(), "616263".to_uppercase());
        let decoded = CryptoTools::compute("hex_decode", "e4b8ade69687", None, false).unwrap();
        assert_eq!(decoded, "中文");
        assert!(CryptoTools::compute("hex_decode", "abc", None, false).is_err()); // 奇数长度
        assert!(CryptoTools::compute("hex_decode", "zz", None, false).is_err()); // 非法字符
    }

    #[test]
    fn test_compute_via_handle_call() {
        let mut plugin = CryptoTools;
        let r = plugin
            .handle_call("compute", serde_json::json!({ "algorithm": "md5", "input": "abc" }))
            .unwrap();
        assert_eq!(r["output"], "900150983cd24fb0d6963f7d28e17f72");
        // 缺参数
        assert!(plugin.handle_call("compute", serde_json::json!({ "input": "abc" })).is_err());
    }
}
