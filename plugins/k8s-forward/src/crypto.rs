//! # K8s Forward encryption
//!
//! v2 — master-key encryption built on the shared
//! `worktools_plugin_api::crypto::MasterKey`: master secret lives in the OS
//! credential store (Windows Credential Manager / macOS Keychain / Linux
//! Secret Service), never in the binary. Per-value encryption stays
//! AES-256-GCM.
//!
//! Migration: v1 encrypted with a fixed in-binary seed (GCM, earlier ECB).
//! v1 never fell back to plaintext on this plugin's encrypt path, so values
//! that are neither master-key ciphertext nor v1 ciphertext are corruption
//! and must fail loudly.

use anyhow::Result;
use worktools_plugin_api::crypto::{self, MasterKey, RecoveredValue};

/// v1 固定种子 — 仅用于读取迁移旧数据，不再加密任何新数据。
pub const LEGACY_SEED: &str = "WorkToolsK8sForward2024InternalKey!K8S_FORWARD_SALT_FIXED";

const KEYRING_SERVICE: &str = "com.zj.worktools.k8s-forward";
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
pub fn encrypt(password: &str) -> Result<String> {
    master_key()?.encrypt(password)
}

/// 解密。失败返回错误 —— 数据损坏或密钥不匹配时不得当作明文。
pub fn decrypt(encrypted: &str) -> Result<String> {
    master_key()?.decrypt(encrypted)
}

/// v1 解密链：先 GCM 再遗留 ECB。仅用于迁移旧数据。
fn legacy_decrypt(encrypted: &str) -> Result<String> {
    match crypto::decrypt_with_seed(LEGACY_SEED, encrypted) {
        Ok(plain) => Ok(plain),
        Err(_) => crypto::decrypt_ecb_with_seed(LEGACY_SEED, encrypted),
    }
}

/// 迁移单个旧存储值（种子参数化以便测试）。k8s-forward 从无明文回退：
/// 无法识别的值一律按损坏报错。
pub fn migrate_with_seed(master: &str, stored: &str) -> Result<String> {
    let key = MasterKey::from_seed(master);
    match crypto::recover_value(&key, stored, legacy_decrypt) {
        RecoveredValue::AlreadyMasterEncrypted => Ok(stored.to_string()),
        RecoveredValue::FromLegacy(plain) => key.encrypt(&plain),
        RecoveredValue::Unrecognized => {
            anyhow::bail!("连接密码数据损坏：既不是主密钥密文也不是 v1 密文")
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

    #[test]
    fn migrate_from_legacy_gcm() {
        let legacy_enc = crypto::encrypt_with_seed(LEGACY, "ssh-pw").unwrap();
        let migrated = migrate_with_seed(MASTER, &legacy_enc).unwrap();
        assert_ne!(migrated, legacy_enc);
        assert_eq!(
            crypto::decrypt_with_seed(MASTER, &migrated).unwrap(),
            "ssh-pw"
        );
    }

    #[test]
    fn migrate_keeps_already_master_encrypted_value() {
        let enc = crypto::encrypt_with_seed(MASTER, "fresh").unwrap();
        assert_eq!(migrate_with_seed(MASTER, &enc).unwrap(), enc);
    }

    #[test]
    fn migrate_rejects_unrecognized_value() {
        // v1 无明文回退：明文/损坏值都必须报错，不得静默加密或返回原样
        assert!(migrate_with_seed(MASTER, "plain-text").is_err());
        assert!(migrate_with_seed(MASTER, &"deadbeef".repeat(8)).is_err());
    }

    #[test]
    fn migrate_all_values_end_up_master_encrypted() {
        let stored = crypto::encrypt_with_seed(LEGACY, "密码🔐").unwrap();
        let migrated = migrate_with_seed(MASTER, &stored).unwrap();
        assert_eq!(
            crypto::decrypt_with_seed(MASTER, &migrated).unwrap(),
            "密码🔐"
        );
    }
}
