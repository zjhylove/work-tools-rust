//! # 加密编码工具插件
//!
//! 常用加密 / 签名 / 编码算法的统一计算入口（算法清单与 jyshare.com/crypto 对齐，
//! 输出与 CryptoJS 4.x 完全互通——参照向量由其原版库生成，见 tests）：
//! - 对称加密（OpenSSL 旧格式 "Salted__"，与 CryptoJS/jyshare 互转）：
//!   AES / DES / TripleDES / RC4 / RC4Drop / Rabbit / RabbitLegacy
//! - 摘要：MD5 / SHA-1 / SHA-224 / SHA-256 / SHA-384 / SHA-512 / SHA-3(Keccak-512) / RIPEMD-160
//! - HMAC：MD5 / SHA-1 / SHA-224 / SHA-256 / SHA-384 / SHA-512
//! - 密钥派生：PBKDF2（HMAC-SHA256，默认 250000 次）/ EvpKDF（MD5，OpenSSL 兼容）
//! - 编码：URL 编解码 / Base64 / Base64URL / Hex / Latin1 / UTF-8 字节 / UTF-16 字节
//!
//! 密钥栏按算法动态显隐（前端控制）：对称加密=密码、HMAC=密钥、KDF=盐值。
//! 密钥与原文不落日志（仅记算法与长度）。

use anyhow::{anyhow, Result};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use md5::Md5;
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use ripemd::Ripemd160;
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};
use sha3::Keccak512;
use worktools_plugin_api::Plugin;

type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;
type DesCbcEnc = cbc::Encryptor<des::Des>;
type DesCbcDec = cbc::Decryptor<des::Des>;
type TdesCbcEnc = cbc::Encryptor<des::TdesEde3>;
type TdesCbcDec = cbc::Decryptor<des::TdesEde3>;

/// RFC 3986 非保留字符（A-Za-z0-9 - _ . ~）之外的字符全部百分号编码
const NON_UNRESERVED: &AsciiSet = &CONTROLS
    .add(b' ').add(b'!').add(b'"').add(b'#').add(b'$').add(b'%').add(b'&').add(b'\'')
    .add(b'(').add(b')').add(b'*').add(b'+').add(b',').add(b'/').add(b':').add(b';')
    .add(b'<').add(b'=').add(b'>').add(b'?').add(b'@').add(b'[').add(b'\\').add(b']')
    .add(b'^').add(b'`').add(b'{').add(b'|').add(b'}');

const OPENSSL_MAGIC: &[u8] = b"Salted__";
/// PBKDF2 默认迭代次数（与 jyshare 默认一致）
const PBKDF2_DEFAULT_ITERATIONS: u32 = 250_000;

pub struct CryptoTools;

impl CryptoTools {
    // ── 基础工具 ──

    fn to_hex(bytes: &[u8], uppercase: bool) -> String {
        // 查表 + 单次分配（避免逐字节 format! 多次分配）
        const HEX: &[u8; 16] = b"0123456789abcdef";
        const HEX_UP: &[u8; 16] = b"0123456789ABCDEF";
        let table = if uppercase { HEX_UP } else { HEX };
        let mut s = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            s.push(table[(b >> 4) as usize] as char);
            s.push(table[(b & 0x0f) as usize] as char);
        }
        s
    }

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

    fn url_decode(s: &str) -> Result<String> {
        let normalized = s.replace('+', " ");
        percent_encoding::percent_decode_str(&normalized)
            .decode_utf8()
            .map_err(|e| anyhow!("URL 解码失败：{}", e))
            .map(|c| c.into_owned())
    }

    // ── OpenSSL EVP_BytesToKey（MD5，与 CryptoJS EvpKDF 同构）──

    fn evp_kdf(password: &[u8], salt: Option<&[u8]>, key_bytes: usize, iv_bytes: usize) -> (Vec<u8>, Vec<u8>) {
        let total = key_bytes + iv_bytes;
        let mut out: Vec<u8> = Vec::with_capacity(total + 16);
        let mut prev: Vec<u8> = Vec::new();
        while out.len() < total {
            let mut d = prev.clone();
            d.extend_from_slice(password);
            if let Some(s) = salt {
                d.extend_from_slice(s);
            }
            prev = Md5::digest(&d).to_vec();
            out.extend_from_slice(&prev);
        }
        (out[..key_bytes].to_vec(), out[key_bytes..total].to_vec())
    }

    /// 各算法密码模式派生长度（key 字节数, iv 字节数）—— 与 CryptoJS 一致：
    /// AES keySize 256bit + IV 128bit；DES 64+64；TripleDES 192+64；
    /// RC4/RC4Drop keySize 256bit（派生 40 字节取前 32）；Rabbit 128+64
    fn cipher_kdf_sizes(algorithm: &str) -> (usize, usize) {
        match algorithm {
            "aes" => (32, 16),
            "des" => (8, 8),
            "tripledes" => (24, 8),
            "rc4" | "rc4drop" => (32, 8), // 派生 40 字节，RC4 只用前 32
            "rabbit" | "rabbitlegacy" => (16, 8),
            _ => (0, 0),
        }
    }

    /// 加密核心（固定 key/iv，测试与密码模式共用）
    fn encrypt_core(algorithm: &str, plaintext: &[u8], key: &[u8], iv: &[u8]) -> Result<Vec<u8>> {
        match algorithm {
            "aes" => Ok(Aes256CbcEnc::new_from_slices(key, iv)
                .map_err(|e| anyhow!("AES 参数错误: {}", e))?
                .encrypt_padded_vec_mut::<Pkcs7>(plaintext)),
            "des" => Ok(DesCbcEnc::new_from_slices(key, iv)
                .map_err(|e| anyhow!("DES 参数错误: {}", e))?
                .encrypt_padded_vec_mut::<Pkcs7>(plaintext)),
            "tripledes" => Ok(TdesCbcEnc::new_from_slices(key, iv)
                .map_err(|e| anyhow!("TripleDES 参数错误: {}", e))?
                .encrypt_padded_vec_mut::<Pkcs7>(plaintext)),
            "rc4" | "rc4drop" => {
                // RC4（KSA+PRGA）；RC4Drop 丢弃 192 个密钥流字（CryptoJS 默认）= 768 字节
                let drop = if algorithm == "rc4drop" { 192 * 4 } else { 0 };
                let mut buf = plaintext.to_vec();
                rc4_crypt(&key[..32], &mut buf, drop);
                Ok(buf)
            }
            "rabbit" | "rabbitlegacy" => {
                let legacy = algorithm == "rabbitlegacy";
                let ks = Self::rabbit_keystream(key, Some(iv), legacy, plaintext.len());
                Ok(plaintext.iter().zip(ks).map(|(p, k)| p ^ k).collect())
            }
            _ => Err(anyhow!("未知算法: {}", algorithm)),
        }
    }

    /// 解密核心（对称算法自反）
    fn decrypt_core(algorithm: &str, ct: &[u8], key: &[u8], iv: &[u8]) -> Result<Vec<u8>> {
        match algorithm {
            "aes" => Ok(Aes256CbcDec::new_from_slices(key, iv)
                .map_err(|e| anyhow!("解密失败：{}", e))?
                .decrypt_padded_vec_mut::<Pkcs7>(ct)
                .map_err(|e| anyhow!("解密失败：{}", e))?),
            "des" => Ok(DesCbcDec::new_from_slices(key, iv)
                .map_err(|e| anyhow!("解密失败：{}", e))?
                .decrypt_padded_vec_mut::<Pkcs7>(ct)
                .map_err(|e| anyhow!("解密失败：{}", e))?),
            "tripledes" => Ok(TdesCbcDec::new_from_slices(key, iv)
                .map_err(|e| anyhow!("解密失败：{}", e))?
                .decrypt_padded_vec_mut::<Pkcs7>(ct)
                .map_err(|e| anyhow!("解密失败：{}", e))?),
            // 流密码自反
            _ => Self::encrypt_core(algorithm, ct, key, iv),
        }
    }

    /// OpenSSL 旧格式封装：Base64("Salted__" + 8 字节盐 + 密文)
    fn openssl_seal(algorithm: &str, plaintext: &[u8], password: &[u8]) -> Result<String> {
        let (key_bytes, iv_bytes) = Self::cipher_kdf_sizes(algorithm);
        let mut salt = [0u8; 8];
        getrandom::fill(&mut salt).map_err(|e| anyhow!("生成随机盐失败: {}", e))?;
        let (key, iv) = Self::evp_kdf(password, Some(&salt), key_bytes, iv_bytes);
        let ct = Self::encrypt_core(algorithm, plaintext, &key, &iv)?;
        let mut envelope = Vec::with_capacity(OPENSSL_MAGIC.len() + 8 + ct.len());
        envelope.extend_from_slice(OPENSSL_MAGIC);
        envelope.extend_from_slice(&salt);
        envelope.extend_from_slice(&ct);
        Ok(STANDARD.encode(&envelope))
    }

    /// OpenSSL 旧格式解封：校验盐头、派生密钥、解密
    fn openssl_open(algorithm: &str, b64: &str, password: &[u8]) -> Result<String> {
        let (key_bytes, iv_bytes) = Self::cipher_kdf_sizes(algorithm);
        let envelope = STANDARD
            .decode(b64.trim())
            .map_err(|e| anyhow!("解密失败：Base64 解码失败：{}", e))?;
        let (salt, ct) = if envelope.len() >= OPENSSL_MAGIC.len() + 8
            && &envelope[..OPENSSL_MAGIC.len()] == OPENSSL_MAGIC
        {
            (
                Some(envelope[OPENSSL_MAGIC.len()..OPENSSL_MAGIC.len() + 8].to_vec()),
                &envelope[OPENSSL_MAGIC.len() + 8..],
            )
        } else {
            (None, &envelope[..])
        };
        let (key, iv) = Self::evp_kdf(password, salt.as_deref(), key_bytes, iv_bytes);
        let pt = Self::decrypt_core(algorithm, ct, &key, &iv)?;
        String::from_utf8(pt).map_err(|_| anyhow!("解密失败：结果不是有效 UTF-8 文本"))
    }

    // ── Rabbit 流密码（忠实移植 CryptoJS rabbit.js；legacy 仅差密钥不做端序交换）──

    fn rabbit_keystream(key16: &[u8], iv: Option<&[u8]>, legacy: bool, data_len: usize) -> Vec<u8> {
        let rot16 = |v: u32| v.rotate_left(16);
        let rot8 = |v: u32| v.rotate_left(8);

        // K = key 的 4 个 32 位字（大端）；现代版先做相邻字节端序交换
        let mut k = [0u32; 4];
        for i in 0..4 {
            let w = u32::from_be_bytes([key16[i * 4], key16[i * 4 + 1], key16[i * 4 + 2], key16[i * 4 + 3]]);
            k[i] = if legacy { w } else { w.swap_bytes() };
        }

        let mut x: [u32; 8] = [
            k[0], (k[3] << 16) | (k[2] >> 16),
            k[1], (k[0] << 16) | (k[3] >> 16),
            k[2], (k[1] << 16) | (k[0] >> 16),
            k[3], (k[2] << 16) | (k[1] >> 16),
        ];
        let mut c: [u32; 8] = [
            rot16(k[2]), (k[0] & 0xffff0000) | (k[1] & 0x0000ffff),
            rot16(k[3]), (k[1] & 0xffff0000) | (k[2] & 0x0000ffff),
            rot16(k[0]), (k[2] & 0xffff0000) | (k[3] & 0x0000ffff),
            rot16(k[1]), (k[3] & 0xffff0000) | (k[0] & 0x0000ffff),
        ];
        let mut b: u32 = 0;

        fn next_state(x: &mut [u32; 8], c: &mut [u32; 8], b: &mut u32) {
            // 计数器递增（进位链：无符号比较等价于溢出检测）
            let consts = [0x4d34d34d, 0xd34d34d3, 0x34d34d34, 0x4d34d34d, 0xd34d34d3, 0x34d34d34, 0x4d34d34d, 0xd34d34d3];
            let mut carry = *b;
            for i in 0..8 {
                let old = c[i];
                let v = old.wrapping_add(consts[i]).wrapping_add(carry);
                carry = (v < old) as u32; // 加正数回绕 ⟺ 无符号结果小于旧值
                c[i] = v;
            }
            *b = carry;

            // g 函数（平方混合，32 位截断语义与 JS 一致）
            let mut g = [0u32; 8];
            for i in 0..8 {
                let gx = x[i].wrapping_add(c[i]);
                let ga = (gx & 0xffff) as u64;
                let gb = (gx >> 16) as u64;
                let gh = ((((ga * ga) >> 17) + ga * gb) >> 15) + gb * gb; // < 2^32+2^17，XOR 前 ToInt32 截断
                let gl = gx.wrapping_mul(gx); // (hi*gx + lo*gx) mod 2^32 ≡ gx² mod 2^32
                g[i] = (gh as u32) ^ gl;
            }

            // 状态更新
            x[0] = g[0].wrapping_add((g[7]).rotate_left(16)).wrapping_add((g[6]).rotate_left(16));
            x[1] = g[1].wrapping_add((g[0]).rotate_left(8)).wrapping_add(g[7]);
            x[2] = g[2].wrapping_add((g[1]).rotate_left(16)).wrapping_add((g[0]).rotate_left(16));
            x[3] = g[3].wrapping_add((g[2]).rotate_left(8)).wrapping_add(g[1]);
            x[4] = g[4].wrapping_add((g[3]).rotate_left(16)).wrapping_add((g[2]).rotate_left(16));
            x[5] = g[5].wrapping_add((g[4]).rotate_left(8)).wrapping_add(g[3]);
            x[6] = g[6].wrapping_add((g[5]).rotate_left(16)).wrapping_add((g[4]).rotate_left(16));
            x[7] = g[7].wrapping_add((g[6]).rotate_left(8)).wrapping_add(g[5]);
        }

        // 初始 4 轮 + C ^= X[(i+4)&7]
        for _ in 0..4 {
            next_state(&mut x, &mut c, &mut b);
        }
        for i in 0..8 {
            c[i] ^= x[(i + 4) & 7];
        }

        // IV 设置
        if let Some(iv) = iv {
            if iv.len() >= 8 {
                let iv0 = u32::from_be_bytes([iv[0], iv[1], iv[2], iv[3]]);
                let iv1 = u32::from_be_bytes([iv[4], iv[5], iv[6], iv[7]]);
                let i0 = iv0.swap_bytes();
                let i2 = iv1.swap_bytes();
                let i1 = (i0 >> 16) | (i2 & 0xffff0000);
                let i3 = (i2 << 16) | (i0 & 0x0000ffff);
                for (j, v) in [i0, i1, i2, i3, i0, i1, i2, i3].into_iter().enumerate() {
                    c[j] ^= v;
                }
                for _ in 0..4 {
                    next_state(&mut x, &mut c, &mut b);
                }
            }
        }

        // 密钥流（每轮 16 字节）
        let mut ks = Vec::with_capacity((data_len + 15) / 16 * 16);
        while ks.len() < data_len {
            next_state(&mut x, &mut c, &mut b);
            let s = [
                x[0] ^ (x[5] >> 16) ^ (x[3] << 16),
                x[2] ^ (x[7] >> 16) ^ (x[5] << 16),
                x[4] ^ (x[1] >> 16) ^ (x[7] << 16),
                x[6] ^ (x[3] >> 16) ^ (x[1] << 16),
            ];
            for mut v in s {
                v = v.swap_bytes();
                ks.extend_from_slice(&v.to_be_bytes());
            }
        }
        ks
    }

    // ── UTF-16 BE / Latin1 ──

    fn utf16_encode(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for u in s.encode_utf16() {
            out.extend_from_slice(&u.to_be_bytes());
        }
        out
    }

    fn utf16_decode(bytes: &[u8]) -> Result<String> {
        if bytes.len() % 2 != 0 {
            return Err(anyhow!("UTF-16 解码失败：字节数 {} 不是偶数", bytes.len()));
        }
        let units: Vec<u16> = bytes.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16(&units).map_err(|e| anyhow!("UTF-16 解码失败：{}", e))
    }

    // ── 统一计算入口 ──

    pub fn compute(
        algorithm: &str,
        input: &str,
        key: Option<&str>,
        uppercase: bool,
        decode: bool,
        iterations: u32,
    ) -> Result<String> {
        match algorithm {
            // ── 摘要 ──
            "md5" => Ok(Self::to_hex(&Md5::digest(input.as_bytes()), uppercase)),
            "sha1" => Ok(Self::to_hex(&Sha1::digest(input.as_bytes()), uppercase)),
            "sha224" => Ok(Self::to_hex(&Sha224::digest(input.as_bytes()), uppercase)),
            "sha256" => Ok(Self::to_hex(&Sha256::digest(input.as_bytes()), uppercase)),
            "sha384" => Ok(Self::to_hex(&Sha384::digest(input.as_bytes()), uppercase)),
            "sha512" => Ok(Self::to_hex(&Sha512::digest(input.as_bytes()), uppercase)),
            "sha3" => Ok(Self::to_hex(&Keccak512::digest(input.as_bytes()), uppercase)), // CryptoJS SHA3 默认 Keccak-512
            "ripemd160" => Ok(Self::to_hex(&Ripemd160::digest(input.as_bytes()), uppercase)),
            // ── HMAC ──
            "hmacmd5" | "hmacsha1" | "hmacsha224" | "hmacsha256" | "hmacsha384" | "hmacsha512" => {
                let key = key.filter(|k| !k.is_empty()).ok_or_else(|| anyhow!("HMAC 计算需要提供密钥"))?;
                let kb = key.as_bytes();
                macro_rules! hmac_run {
                    ($t:ty) => {{
                        let mut m = <Hmac<$t>>::new_from_slice(kb).expect("HMAC 支持任意长度密钥");
                        m.update(input.as_bytes());
                        m.finalize().into_bytes().to_vec()
                    }};
                }
                let out: Vec<u8> = match algorithm {
                    "hmacmd5" => hmac_run!(Md5),
                    "hmacsha1" => hmac_run!(Sha1),
                    "hmacsha224" => hmac_run!(Sha224),
                    "hmacsha256" => hmac_run!(Sha256),
                    "hmacsha384" => hmac_run!(Sha384),
                    "hmacsha512" => hmac_run!(Sha512),
                    // 不再静默兜底：外层若新增 HMAC 算法未同步到此会立刻暴露而非错算
                    _ => return Err(anyhow!("不支持的 HMAC 算法: {algorithm}")),
                };
                Ok(Self::to_hex(&out, uppercase))
            }
            // ── 对称加密（OpenSSL 旧格式，与 CryptoJS/jyshare 互转）──
            "aes" | "des" | "tripledes" | "rc4" | "rc4drop" | "rabbit" | "rabbitlegacy" => {
                let key = key.filter(|k| !k.is_empty())
                    .ok_or_else(|| anyhow!("{} 需要提供密码/密钥", algorithm))?;
                if decode {
                    Self::openssl_open(algorithm, input, key.as_bytes())
                } else {
                    Self::openssl_seal(algorithm, input.as_bytes(), key.as_bytes())
                }
            }
            // ── 密钥派生 ──
            "pbkdf2" => {
                let salt = key.unwrap_or("");
                let salt = salt.trim().as_bytes();
                let mut out = [0u8; 16]; // 128 位（与 jyshare 默认一致）
                pbkdf2::pbkdf2::<Hmac<Sha256>>(input.as_bytes(), salt, iterations, &mut out);
                Ok(Self::to_hex(&out, uppercase))
            }
            "evpkdf" => {
                let salt = key.unwrap_or("").trim();
                let salt = if salt.is_empty() { None } else { Some(salt.as_bytes()) };
                let (out, _) = Self::evp_kdf(input.as_bytes(), salt, 16, 0);
                Ok(Self::to_hex(&out, uppercase))
            }
            // ── 编码 ──
            "url_encode" if !decode => Ok(utf8_percent_encode(input, NON_UNRESERVED).to_string()),
            "url_encode" | "url_decode" => Self::url_decode(input),
            "base64" => {
                if decode {
                    // 过滤全部 ASCII 空白（含折行/换行），避免美化过的多行 Base64 直接报隐晦错误
                    let cleaned: String = input.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                    let bytes = STANDARD.decode(cleaned).map_err(|e| anyhow!("Base64 解码失败：{}", e))?;
                    String::from_utf8(bytes).map_err(|_| anyhow!("Base64 解码失败：结果不是有效 UTF-8 文本"))
                } else {
                    Ok(STANDARD.encode(input.as_bytes()))
                }
            }
            "base64url" => {
                if decode {
                    let cleaned: String = input.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                    let bytes = URL_SAFE_NO_PAD.decode(cleaned).map_err(|e| anyhow!("Base64URL 解码失败：{}", e))?;
                    String::from_utf8(bytes).map_err(|_| anyhow!("Base64URL 解码失败：结果不是有效 UTF-8 文本"))
                } else {
                    Ok(URL_SAFE_NO_PAD.encode(input.as_bytes()))
                }
            }
            "hex" | "utf8" => {
                // jyshare 语义：hex 与 utf8 同支路 —— 文本 ↔ UTF-8 字节的 hex
                if decode {
                    let bytes = Self::hex_decode(input)?;
                    String::from_utf8(bytes).map_err(|_| anyhow!("Hex 解码失败：结果不是有效 UTF-8 文本"))
                } else {
                    Ok(Self::to_hex(input.as_bytes(), uppercase))
                }
            }
            "latin1" => {
                if decode {
                    let bytes = Self::hex_decode(input)?;
                    Ok(bytes.iter().map(|&b| b as char).collect())
                } else {
                    let mut bytes = Vec::with_capacity(input.len());
                    for ch in input.chars() {
                        let v = ch as u32;
                        if v > 0xFF {
                            return Err(anyhow!("Latin1 编码失败：字符 '{}' 超出单字节范围", ch));
                        }
                        bytes.push(v as u8);
                    }
                    Ok(Self::to_hex(&bytes, uppercase))
                }
            }
            "utf16" => {
                if decode {
                    let bytes = Self::hex_decode(input)?;
                    Self::utf16_decode(&bytes)
                } else {
                    Ok(Self::to_hex(&Self::utf16_encode(input), uppercase))
                }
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
        "常用加密/签名/编码算法计算：对称加密、摘要、HMAC、密钥派生与编码转换（与 CryptoJS 互通）"
    }

    fn version(&self) -> &str {
        "1.1.0"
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
                let algorithm = match params.get("algorithm") {
                    Some(Value::String(s)) => s.as_str(),
                    Some(_) => return Err(anyhow!("algorithm 参数类型错误：应为字符串").into()),
                    None => return Err(anyhow!("缺少 algorithm 参数").into()),
                };
                let input = match params.get("input") {
                    Some(Value::String(s)) => s.as_str(),
                    Some(_) => return Err(anyhow!("input 参数类型错误：应为字符串").into()),
                    None => return Err(anyhow!("缺少 input 参数").into()),
                };
                let key = match params.get("key") {
                    None => None,
                    Some(Value::String(s)) => Some(s.as_str()),
                    Some(_) => return Err(anyhow!("key 参数类型错误：应为字符串").into()),
                };
                let uppercase = params.get("uppercase").and_then(|v| v.as_bool()).unwrap_or(false);
                let decode = params
                    .get("decode")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let iterations = params
                    .get("iterations")
                    .and_then(|v| v.as_u64())
                    .map(|v| v.clamp(1, 10_000_000) as u32)
                    .unwrap_or(PBKDF2_DEFAULT_ITERATIONS);

                // 注意：不记录输入内容与密钥，仅记录算法与长度
                tracing::info!(algorithm, decode, size = input.len(), "加密编码计算");
                let output = Self::compute(algorithm, input, key, uppercase, decode, iterations)?;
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

/// RC4 流密码（KSA + PRGA，与 CryptoJS RC4 逐字节一致）
fn rc4_crypt(key: &[u8], data: &mut [u8], drop: usize) {
    if key.is_empty() {
        return;
    }
    let mut s: [u8; 256] = core::array::from_fn(|i| i as u8);
    let mut j: usize = 0;
    for i in 0..256 {
        j = (j + s[i] as usize + key[i % key.len()] as usize) & 0xff;
        s.swap(i, j);
    }
    let mut i = 0usize;
    let mut j = 0usize;
    let mut prga = |s: &mut [u8; 256], i: &mut usize, j: &mut usize, out: &mut [u8]| {
        for b in out.iter_mut() {
            *i = (*i + 1) & 0xff;
            *j = (*j + s[*i] as usize) & 0xff;
            s.swap(*i, *j);
            *b ^= s[(s[*i] as usize + s[*j] as usize) & 0xff];
        }
    };
    // 丢弃指定字节数的密钥流
    let mut sink = [0u8; 1024];
    let mut dropped = 0;
    while dropped < drop {
        let n = sink.len().min(drop - dropped);
        prga(&mut s, &mut i, &mut j, &mut sink[..n]);
        dropped += n;
    }
    prga(&mut s, &mut i, &mut j, data);
}

#[cfg(test)]
mod tests {
    use super::*;

    const INPUT: &str = "Runoob 测试中文";

    fn bytes(hex: &str) -> Vec<u8> {
        hex.split_whitespace().collect::<String>().len();
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn test_plugin_info() {
        let plugin = CryptoTools;
        assert_eq!(plugin.id(), "crypto-tools");
        assert_eq!(plugin.name(), "加密编码工具");
        assert!(!plugin.get_view().is_empty());
    }

    #[test]
    fn test_unknown_method() {
        let mut plugin = CryptoTools;
        assert!(plugin.handle_call("nonexistent", serde_json::json!({})).is_err());
    }

    // ── 摘要（CryptoJS 参照向量）──

    #[test]
    fn test_hashes_vs_cryptojs() {
        assert_eq!(CryptoTools::compute("md5", INPUT, None, false, false, 0).unwrap(),
            "039987d6be5ea82983e9b84e3b4874fc");
        assert_eq!(CryptoTools::compute("sha1", INPUT, None, false, false, 0).unwrap(),
            "c1c68e9e7da7e0740722c25b0602dd1a4874d129");
        assert_eq!(CryptoTools::compute("sha224", INPUT, None, false, false, 0).unwrap(),
            "58dd10b3d3990c80a42d245788484d9311982f60d207844c40e2c343");
        assert_eq!(CryptoTools::compute("sha256", INPUT, None, false, false, 0).unwrap(),
            "49149013f464986fa294dce37690a4d16327d6393646f00bc1517b3aa8b8b008");
        assert_eq!(CryptoTools::compute("sha384", INPUT, None, false, false, 0).unwrap(),
            "103abe7fdd3dff54811900f2330b90ba423f47aac8448fce8300d63a3f3f722d91a5dce2cf1e57bd7b41fe2a98721d0e");
        assert_eq!(CryptoTools::compute("sha512", INPUT, None, false, false, 0).unwrap(),
            "6692b0be1508e90d12e1085e99ef9f5949f8df3aff90c7e1e0e602b2da8553d07b6612e25c33acfb514c1d462865ca8a8696a295a17b1f6b1bc290b56e66c198");
        assert_eq!(CryptoTools::compute("sha3", INPUT, None, false, false, 0).unwrap(),
            "28b95d0fe31a761e3eb36d7eace8e1b8e2c6aa25ebdbbec76784009a52b2f04bd57680a7b2fa71988a4bb9ca2dcea46d7dd80e66ef457f660309492dd68da7de");
        assert_eq!(CryptoTools::compute("ripemd160", INPUT, None, false, false, 0).unwrap(),
            "c1e91bf75750aef1819e9de327a44b625faa33c6");
        // 大写
        assert_eq!(CryptoTools::compute("md5", "abc", None, true, false, 0).unwrap(),
            "900150983CD24FB0D6963F7D28E17F72");
    }

    // ── HMAC（CryptoJS 参照向量）──

    #[test]
    fn test_hmac_vs_cryptojs() {
        assert_eq!(CryptoTools::compute("hmacmd5", INPUT, Some("key"), false, false, 0).unwrap(),
            "ba9d1a0655dc8573e32e451598ed84e4");
        assert_eq!(CryptoTools::compute("hmacsha1", INPUT, Some("key"), false, false, 0).unwrap(),
            "595f89945ddd71959f32964c150a4fdbeaf2a84d");
        assert_eq!(CryptoTools::compute("hmacsha224", INPUT, Some("key"), false, false, 0).unwrap(),
            "f435a80408fadafe0e8edc5bf34c9eb979e077e2a109971410b9316a");
        assert_eq!(CryptoTools::compute("hmacsha256", INPUT, Some("key"), false, false, 0).unwrap(),
            "a0b72f233f60d26b8cf6fab676ee593369005050c2333c8a9b66316230e65f28");
        assert_eq!(CryptoTools::compute("hmacsha384", INPUT, Some("key"), false, false, 0).unwrap(),
            "6237563802c00b9bcfc075758c668bf36e5ea5b82609db42a1d735a1733a16c1d4ffaea01999ad80b9b0b51fbb1b9703");
        assert_eq!(CryptoTools::compute("hmacsha512", INPUT, Some("key"), false, false, 0).unwrap(),
            "d941183529a168e1ee2615e430af2ab420c5778f69ce743fa2fa233a5f2b226898890d1fcfc1d1bc81ce919cdaf50f8920ea0d94a88e8910d658ff5495237d61");
        assert!(CryptoTools::compute("hmacsha256", "x", None, false, false, 0).is_err());
    }

    // ── 对称加密：固定 key/iv 密文（CryptoJS 参照向量）──

    #[test]
    fn test_ciphers_fixed_key_vs_cryptojs() {
        let key256 = bytes("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
        let iv128 = bytes("202122232425262728292a2b2c2d2e2f");
        let key192 = bytes("000102030405060708090a0b0c0d0e0f1011121314151617");
        let key64 = bytes("3031323334353637");
        let iv64 = bytes("4041424344454647");
        let krab = bytes("000102030405060708090a0b0c0d0e0f");
        let ivrab = bytes("2021222324252627");

        let ct = CryptoTools::encrypt_core("aes", INPUT.as_bytes(), &key256, &iv128).unwrap();
        assert_eq!(CryptoTools::to_hex(&ct, false), "8169696ea242913353c6f301a540745eb03d85a814a8721bf60d6a37467ba937");
        assert_eq!(CryptoTools::decrypt_core("aes", &ct, &key256, &iv128).unwrap(), INPUT.as_bytes());

        let ct = CryptoTools::encrypt_core("des", INPUT.as_bytes(), &key64, &iv64).unwrap();
        assert_eq!(CryptoTools::to_hex(&ct, false), "b063a02c735dfcceaf51328dc41dc9b3eb3c39a6b8a8d813");
        assert_eq!(CryptoTools::decrypt_core("des", &ct, &key64, &iv64).unwrap(), INPUT.as_bytes());

        let ct = CryptoTools::encrypt_core("tripledes", INPUT.as_bytes(), &key192, &iv64).unwrap();
        assert_eq!(CryptoTools::to_hex(&ct, false), "421fecd35a99f40009efcfcf037a10886a02a5603763904d");
        assert_eq!(CryptoTools::decrypt_core("tripledes", &ct, &key192, &iv64).unwrap(), INPUT.as_bytes());

        // RC4/RC4Drop（固定 32 字节 key，iv 不用）
        let ct = CryptoTools::encrypt_core("rc4", INPUT.as_bytes(), &key256, &[]).unwrap();
        assert_eq!(CryptoTools::to_hex(&ct, false), "42519fa6c5cd89dbc3b7762f9dd1d13e2a1fa7");
        let ct = CryptoTools::encrypt_core("rc4drop", INPUT.as_bytes(), &key256, &[]).unwrap();
        assert_eq!(CryptoTools::to_hex(&ct, false), "0111b29a0dbb05e9605545f64c872816fcd0dd");

        // Rabbit / RabbitLegacy（16 字节 key + 8 字节 iv）
        let ct = CryptoTools::encrypt_core("rabbit", INPUT.as_bytes(), &krab, &ivrab).unwrap();
        assert_eq!(CryptoTools::to_hex(&ct, false), "15efd3945b786164c4e84bf0a76e9c43214e04");
        let ct = CryptoTools::encrypt_core("rabbitlegacy", INPUT.as_bytes(), &krab, &ivrab).unwrap();
        assert_eq!(CryptoTools::to_hex(&ct, false), "7fee1da0d6e2fc55acabd29aee274b8aafe383");
        // 无 IV 变体
        let ct = CryptoTools::encrypt_core("rabbit", INPUT.as_bytes(), &krab, &[]).unwrap();
        assert_eq!(CryptoTools::to_hex(&ct, false), "5a35214c449222f1ef247f46bb8ae748c8f9a1");
        let ct = CryptoTools::encrypt_core("rabbitlegacy", INPUT.as_bytes(), &krab, &[]).unwrap();
        assert_eq!(CryptoTools::to_hex(&ct, false), "237d68921167a8f382ad3af10ccb6ab9367416");
    }

    // ── 对称加密：OpenSSL 旧格式全链路（固定盐 = 与 CryptoJS 逐字节一致）──

    #[test]
    fn test_openssl_format_vs_cryptojs() {
        // CryptoJS 以固定盐 0123456789abcdef 与密码 Demo-Password 的输出
        for (algo, expected) in [
            ("aes", "U2FsdGVkX18BI0VniavN7w9Pl7rYyk5zXXKwGFskEtaTc7CCtcrAdLPGOvWfeU4c"),
            ("des", "U2FsdGVkX18BI0VniavN75XIARAgbkPBij2bVGs7D0EOPJ96ppzH+w=="),
            ("tripledes", "U2FsdGVkX18BI0VniavN75LKC6BX/AWGgMhiz91LusGCN3bUmbQKIA=="),
            ("rc4", "U2FsdGVkX18BI0VniavN7wyofquZSOrsM5uRqBjCodM9ads="),
            ("rc4drop", "U2FsdGVkX18BI0VniavN75XCNzVtE4gyMPht5dHRkWSYRJ4="),
            ("rabbit", "U2FsdGVkX18BI0VniavN7xx9VgEssWXdp4uWG53571QyoTk="),
            ("rabbitlegacy", "U2FsdGVkX18BI0VniavN7yl4ygj9m+mF+sU1lYvsrUZMskc="),
        ] {
            // 加密：注入固定盐路径（借 openssl_open 的对称性 —— 用固定盐手工封装）
            let (key_bytes, iv_bytes) = CryptoTools::cipher_kdf_sizes(algo);
            let salt = bytes("0123456789abcdef");
            let (key, iv) = CryptoTools::evp_kdf("Demo-Password".as_bytes(), Some(&salt), key_bytes, iv_bytes);
            let ct = CryptoTools::encrypt_core(algo, INPUT.as_bytes(), &key, &iv).unwrap();
            let mut envelope = Vec::new();
            envelope.extend_from_slice(OPENSSL_MAGIC);
            envelope.extend_from_slice(&salt);
            envelope.extend_from_slice(&ct);
            let sealed = STANDARD.encode(&envelope);
            assert_eq!(sealed, expected, "{} OpenSSL 封装应与 CryptoJS 一致", algo);
            // 解密回环
            let opened = CryptoTools::openssl_open(algo, &sealed, "Demo-Password".as_bytes()).unwrap();
            assert_eq!(opened, INPUT, "{} 解密应还原原文", algo);
        }
        // 随机盐 roundtrip
        for algo in ["aes", "des", "tripledes", "rc4", "rc4drop", "rabbit", "rabbitlegacy"] {
            let sealed = CryptoTools::openssl_seal(algo, INPUT.as_bytes(), "pw-测试".as_bytes()).unwrap();
            let opened = CryptoTools::openssl_open(algo, &sealed, "pw-测试".as_bytes()).unwrap();
            assert_eq!(opened, INPUT, "{} 随机盐往返", algo);
        }
        // 密码错误应报错而非还原出乱码（CBC 填充校验）
        let sealed = CryptoTools::openssl_seal("aes", INPUT.as_bytes(), b"right").unwrap();
        assert!(CryptoTools::openssl_open("aes", &sealed, b"wrong").is_err());
    }

    // ── KDF ──

    #[test]
    fn test_kdfs_vs_cryptojs() {
        // PBKDF2：password + hex("salt") 即 "salt" 字节，250000 次，128 位
        assert_eq!(CryptoTools::compute("pbkdf2", "password", Some("salt"), false, false, 250_000).unwrap(),
            "485fb4210c882c6b3b412edb8363f111");
        // EvpKDF：password + "1234567890abcdef"，1 次，128 位
        assert_eq!(CryptoTools::compute("evpkdf", "password", Some("1234567890abcdef"), false, false, 0).unwrap(),
            "13575e1ac85f86ce2e72f59117df4c21");
        // EVP_BytesToKey 48 字节（AES key+iv）
        let (key, iv) = CryptoTools::evp_kdf(b"Demo-Password", Some(b"0123456789abcdef"), 32, 16);
        assert_eq!(
            CryptoTools::to_hex(&key, false) + &CryptoTools::to_hex(&iv, false),
            "e307840d380b3755917115868fb84abecd2060664698ee5118fab11e671bb64c0f584852cd3f1f8c48506305711573ff"
        );
    }

    // ── 编码 ──

    #[test]
    fn test_encodings_vs_cryptojs() {
        assert_eq!(CryptoTools::compute("base64", INPUT, None, false, false, 0).unwrap(), "UnVub29iIOa1i+ivleS4reaWhw==");
        assert_eq!(CryptoTools::compute("base64", "UnVub29iIOa1i+ivleS4reaWhw==", None, false, true, 0).unwrap(), INPUT);
        assert_eq!(CryptoTools::compute("base64url", INPUT, None, false, false, 0).unwrap(), "UnVub29iIOa1i-ivleS4reaWhw");
        assert_eq!(CryptoTools::compute("base64url", "UnVub29iIOa1i-ivleS4reaWhw", None, false, true, 0).unwrap(), INPUT);
        assert_eq!(CryptoTools::compute("hex", INPUT, None, false, false, 0).unwrap(), "52756e6f6f6220e6b58be8af95e4b8ade69687");
        assert_eq!(CryptoTools::compute("utf8", INPUT, None, false, false, 0).unwrap(), "52756e6f6f6220e6b58be8af95e4b8ade69687");
        assert_eq!(CryptoTools::compute("utf8", "52756e6f6f6220e6b58be8af95e4b8ade69687", None, false, true, 0).unwrap(), INPUT);
        assert_eq!(CryptoTools::compute("latin1", "Hello Café", None, false, false, 0).unwrap(), "48656c6c6f20436166e9");
        assert_eq!(CryptoTools::compute("latin1", "48656c6c6f20436166e9", None, false, true, 0).unwrap(), "Hello Café");
        assert_eq!(CryptoTools::compute("utf16", INPUT, None, false, false, 0).unwrap(), "00520075006e006f006f006200206d4b8bd54e2d6587");
        assert_eq!(CryptoTools::compute("utf16", "00520075006e006f006f006200206d4b8bd54e2d6587", None, false, true, 0).unwrap(), INPUT);
        // URL
        assert_eq!(CryptoTools::compute("url_encode", "a b&c=1中文", None, false, false, 0).unwrap(), "a%20b%26c%3D1%E4%B8%AD%E6%96%87");
        assert_eq!(CryptoTools::compute("url_decode", "a%20b%26c%3D1%E4%B8%AD%E6%96%87", None, false, true, 0).unwrap(), "a b&c=1中文");
        // 非法输入
        assert!(CryptoTools::compute("hex_decode" /* 不存在 */, "zz", None, false, true, 0).is_err());
        assert!(CryptoTools::compute("hex", "zz", None, false, true, 0).is_err());
        assert!(CryptoTools::compute("base64", "!!!非法!!!", None, false, true, 0).is_err());
        assert!(CryptoTools::compute("latin1", "中文", None, false, false, 0).is_err());
    }

    #[test]
    fn test_compute_via_handle_call() {
        let mut plugin = CryptoTools;
        let r = plugin
            .handle_call("compute", serde_json::json!({ "algorithm": "md5", "input": "abc" }))
            .unwrap();
        assert_eq!(r["output"], "900150983cd24fb0d6963f7d28e17f72");
        // decode 方向
        let r = plugin
            .handle_call("compute", serde_json::json!({ "algorithm": "base64", "input": "YWJj", "decode": true }))
            .unwrap();
        assert_eq!(r["output"], "abc");
        // 缺参数
        assert!(plugin.handle_call("compute", serde_json::json!({ "input": "abc" })).is_err());
        // aes 加密-解密往返
        let sealed = plugin
            .handle_call("compute", serde_json::json!({ "algorithm": "aes", "input": "你好", "key": "pw" }))
            .unwrap()["output"].as_str().unwrap().to_string();
        let opened = plugin
            .handle_call("compute", serde_json::json!({ "algorithm": "aes", "input": sealed, "key": "pw", "decode": true }))
            .unwrap()["output"].as_str().unwrap().to_string();
        assert_eq!(opened, "你好");
    }
}
