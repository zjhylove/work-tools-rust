//! # Password Manager encryption
//!
//! v2 — master-key encryption built on the shared
//! `worktools_plugin_api::crypto::MasterKey`:
//! - Master secret lives in the OS credential store (Windows Credential
//!   Manager / macOS Keychain / Linux Secret Service), never in the binary.
//! - Per-value encryption stays AES-256-GCM.
//!
//! Migration: v1 encrypted with a fixed in-binary seed and silently fell
//! back to storing plaintext on encryption failure. Data written by v1
//! (`enc_version < 1`) is re-encrypted with the master key on first load.
//! v1 values are recovered in this order: master-key GCM (already migrated)
//! → legacy seed GCM → legacy seed ECB → treated as v1 cleartext.

use anyhow::Result;
use worktools_plugin_api::crypto::{self, looks_like_gcm_hex, MasterKey, RecoveredValue};

/// v1 固定种子 — 仅用于读取迁移旧数据，不再加密任何新数据。
pub const LEGACY_SEED: &str =
    "WorkToolsPasswordManager2024InternalKeySALT_FIX_FOR_LOCAL_ENCRYPTION";

const KEYRING_SERVICE: &str = "com.zj.worktools.password-manager";
const KEYRING_USER: &str = "master-key";

static MASTER_SEED: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// 获取（必要时生成）主密钥种子。
///
/// 种子为 32 字节 CSPRNG 随机数的 hex 编码：首次调用生成并写入系统凭据库，
/// 之后每次从凭据库读取。凭据库不可用时返回错误 —— 加密宁可失败，绝不降级
/// 为二进制内固定密钥或明文。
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

/// 用主密钥加密。这是新数据的唯一加密路径，失败即向上传播错误。
pub fn encrypt_password(password: &str) -> Result<String> {
    master_key()?.encrypt(password)
}

/// 用主密钥解密。失败返回错误 —— 数据损坏或密钥不匹配时不得当作明文。
pub fn decrypt_password(encrypted: &str) -> Result<String> {
    master_key()?.decrypt(encrypted)
}

/// v1 解密链：先 GCM 再遗留 ECB。仅用于迁移旧数据。
fn legacy_decrypt(encrypted: &str) -> Result<String> {
    match crypto::decrypt_with_seed(LEGACY_SEED, encrypted) {
        Ok(plain) => Ok(plain),
        Err(_) => crypto::decrypt_ecb_with_seed(LEGACY_SEED, encrypted),
    }
}

/// 迁移单个旧存储值到主密钥加密。
///
/// 识别顺序：
/// 1. 主密钥可解 → 已迁移/新数据，原样保留；
/// 2. 遗留链（GCM/ECB）可解 → 解出明文后用主密钥重加密；
/// 3. 非 v1 密文形态 → v1 明文回退的产物，按明文重加密；
/// 4. 密文形态但无法解密 → 数据损坏，返回错误（绝不静默当作明文）。
pub fn migrate_password_value(master: &str, stored: &str) -> Result<String> {
    let key = MasterKey::from_seed(master);
    match crypto::recover_value(&key, stored, legacy_decrypt) {
        RecoveredValue::AlreadyMasterEncrypted => Ok(stored.to_string()),
        RecoveredValue::FromLegacy(plain) => key.encrypt(&plain),
        RecoveredValue::Unrecognized => {
            if looks_like_gcm_hex(stored) {
                anyhow::bail!("密码数据损坏：既不是主密钥密文也不是 v1 密文");
            }
            key.encrypt(stored)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "unit-test-master-seed";
    const LEGACY: &str = LEGACY_SEED;

    #[test]
    fn encrypt_decrypt_roundtrip_with_master_seed() {
        let enc = crypto::encrypt_with_seed(MASTER, "p@ss中文🔐").unwrap();
        let dec = crypto::decrypt_with_seed(MASTER, &enc).unwrap();
        assert_eq!(dec, "p@ss中文🔐");
    }

    #[test]
    fn decrypt_with_wrong_seed_fails_no_plaintext_fallback() {
        let enc = crypto::encrypt_with_seed(MASTER, "secret").unwrap();
        assert!(crypto::decrypt_with_seed("other-seed", &enc).is_err());
    }

    #[test]
    fn migrate_from_legacy_gcm() {
        let legacy_enc = crypto::encrypt_with_seed(LEGACY, "old-secret").unwrap();
        let migrated = migrate_password_value(MASTER, &legacy_enc).unwrap();
        assert_ne!(migrated, legacy_enc);
        assert_eq!(
            crypto::decrypt_with_seed(MASTER, &migrated).unwrap(),
            "old-secret"
        );
    }

    #[test]
    fn migrate_keeps_already_master_encrypted_value() {
        let enc = crypto::encrypt_with_seed(MASTER, "fresh").unwrap();
        let migrated = migrate_password_value(MASTER, &enc).unwrap();
        assert_eq!(migrated, enc);
    }

    #[test]
    fn migrate_from_v1_plaintext_fallback() {
        let migrated = migrate_password_value(MASTER, "plain-text-pw").unwrap();
        assert_eq!(
            crypto::decrypt_with_seed(MASTER, &migrated).unwrap(),
            "plain-text-pw"
        );
    }

    #[test]
    fn migrate_rejects_corrupt_ciphertext() {
        // 形如 v1 密文（长 hex）但既非主密钥也非遗留密文 → 数据损坏必须报错
        let corrupt = "deadbeef".repeat(8); // 64 hex chars
        assert!(migrate_password_value(MASTER, &corrupt).is_err());
    }

    #[test]
    fn migrate_all_values_end_up_master_encrypted() {
        for stored in ["a", "hexlike1234567890abcdef12345678", "中文密码"] {
            let migrated = migrate_password_value(MASTER, stored).unwrap();
            assert_eq!(
                crypto::decrypt_with_seed(MASTER, &migrated).unwrap(),
                stored
            );
        }
    }
}
