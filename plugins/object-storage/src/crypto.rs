//! # Object Storage encryption
//!
//! v2 — master-key encryption built on the shared
//! `worktools_plugin_api::crypto::MasterKey`: master secret lives in the OS
//! credential store (Windows Credential Manager / macOS Keychain / Linux
//! Secret Service), never in the binary. Per-value encryption stays
//! AES-256-GCM.
//!
//! Migration: v1 used a fixed in-binary seed (GCM) and earlier still
//! XOR+Base64; v1's encrypt also silently fell back to storing plaintext on
//! failure. All three shapes are recovered and re-encrypted on load. Values
//! that look like v1 ciphertext but decode under neither scheme are
//! corruption and must fail loudly.

use anyhow::{Context, Result};
use worktools_plugin_api::crypto::{self, looks_like_gcm_hex, MasterKey, RecoveredValue};

/// v1 固定种子 — 仅用于读取迁移旧数据，不再加密任何新数据。
pub const LEGACY_SEED: &str = "WorkToolsObjectStorage2024SecureKeyV1";

const KEYRING_SERVICE: &str = "com.zj.worktools.object-storage";
const KEYRING_USER: &str = "master-key";

static MASTER_SEED: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// 获取（必要时生成）主密钥种子。凭据库不可用时返回错误 —— 加密宁可失败，
/// 绝不降级为二进制内固定密钥或明文。
pub fn master_seed() -> Result<&'static str> {
    if let Some(seed) = MASTER_SEED.get() {
        return Ok(seed);
    }
    let key = MasterKey::load(KEYRING_SERVICE, KEYRING_USER)?;
    let _ = MASTER_SEED.set(key.seed().to_string());
    Ok(MASTER_SEED.get().expect("master seed just set"))
}

fn master_key() -> Result<MasterKey> {
    Ok(MasterKey::from_seed(master_seed()?))
}

/// 加密（新数据唯一路径；失败报错，无明文回退）。
pub fn encrypt(plain: &str) -> Result<String> {
    master_key()?.encrypt(plain)
}

/// 解密。失败返回错误 —— 数据损坏或密钥不匹配时不得当作明文。
pub fn decrypt(encoded: &str) -> Result<String> {
    master_key()?.decrypt(encoded)
}

/// v1 解密链：先 v1 GCM，再更早的 XOR + Base64（严格 UTF-8）。
///
/// 顺序很重要：v1 GCM 密文是纯 hex 字符串，同时也是合法 Base64 —— 若先试
/// XOR 可能"成功"解出乱码。仅用于迁移旧数据。
fn legacy_decrypt(encrypted: &str) -> Result<String> {
    match crypto::decrypt_with_seed(LEGACY_SEED, encrypted) {
        Ok(plain) => Ok(plain),
        Err(_) => legacy_xor_decrypt(encrypted),
    }
}

/// 更早的遗留格式：XOR + Base64（严格 UTF-8，损坏即 Err）。仅用于迁移。
fn legacy_xor_decrypt(encoded: &str) -> Result<String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .context("遗留数据不是有效 Base64")?;
    const XOR_KEY: &[u8] = b"wt-obj-storage-2024-secure-key-v1";
    let plain: Vec<u8> = bytes
        .iter()
        .enumerate()
        .map(|(i, byte)| byte ^ XOR_KEY[i % XOR_KEY.len()])
        .collect();
    String::from_utf8(plain).context("遗留数据解密后不是有效 UTF-8")
}

/// 迁移单个旧存储值（种子参数化以便测试）。v1 加密失败会存明文，
/// 因此非密文形态的值按明文重加密；密文形态但无法解密的按损坏报错。
pub fn migrate_with_seed(master: &str, stored: &str) -> Result<String> {
    let key = MasterKey::from_seed(master);
    match crypto::recover_value(&key, stored, legacy_decrypt) {
        RecoveredValue::AlreadyMasterEncrypted => Ok(stored.to_string()),
        RecoveredValue::FromLegacy(plain) => key.encrypt(&plain),
        RecoveredValue::Unrecognized => {
            if looks_like_gcm_hex(stored) {
                anyhow::bail!("密钥数据损坏：既不是主密钥密文也不是 v1 密文");
            }
            key.encrypt(stored)
        }
    }
}

/// 迁移单个旧存储值到主密钥加密。
pub fn migrate(stored: &str) -> Result<String> {
    migrate_with_seed(master_seed()?, stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "unit-test-master-seed";
    const LEGACY: &str = LEGACY_SEED;

    /// 复刻 v1 的 XOR + Base64 加密，用于构造迁移测试夹具。
    fn xor_encrypt(plain: &str) -> String {
        use base64::Engine;
        const XOR_KEY: &[u8] = b"wt-obj-storage-2024-secure-key-v1";
        let xored: Vec<u8> = plain
            .as_bytes()
            .iter()
            .enumerate()
            .map(|(i, byte)| byte ^ XOR_KEY[i % XOR_KEY.len()])
            .collect();
        base64::engine::general_purpose::STANDARD.encode(xored)
    }

    #[test]
    fn migrate_from_legacy_xor() {
        let legacy = xor_encrypt("LTAI-secret");
        let migrated = migrate_with_seed(MASTER, &legacy).unwrap();
        assert_ne!(migrated, legacy);
        assert_eq!(
            crypto::decrypt_with_seed(MASTER, &migrated).unwrap(),
            "LTAI-secret"
        );
    }

    #[test]
    fn migrate_from_legacy_gcm() {
        let legacy = crypto::encrypt_with_seed(LEGACY, "sk-value").unwrap();
        let migrated = migrate_with_seed(MASTER, &legacy).unwrap();
        assert_eq!(
            crypto::decrypt_with_seed(MASTER, &migrated).unwrap(),
            "sk-value"
        );
    }

    #[test]
    fn migrate_keeps_already_master_encrypted_value() {
        let enc = crypto::encrypt_with_seed(MASTER, "fresh").unwrap();
        assert_eq!(migrate_with_seed(MASTER, &enc).unwrap(), enc);
    }

    #[test]
    fn migrate_from_v1_plaintext_fallback() {
        let migrated = migrate_with_seed(MASTER, "plain-ak").unwrap();
        assert_eq!(
            crypto::decrypt_with_seed(MASTER, &migrated).unwrap(),
            "plain-ak"
        );
    }

    #[test]
    fn migrate_rejects_corrupt_ciphertext() {
        assert!(migrate_with_seed(MASTER, &"deadbeef".repeat(8)).is_err());
    }

    #[test]
    fn migrate_all_values_end_up_master_encrypted() {
        for stored in [xor_encrypt("ak-1"), "明文AK".to_string()] {
            let migrated = migrate_with_seed(MASTER, &stored).unwrap();
            assert!(crypto::decrypt_with_seed(MASTER, &migrated).is_ok());
        }
    }
}
