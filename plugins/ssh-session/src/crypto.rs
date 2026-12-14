//! # SSH 会话加密
//!
//! 复用共享 `worktools_plugin_api::crypto::MasterKey`（系统凭据库主密钥，
//! AES-256-GCM 单值加密）。服务名与本插件隔离。加密失败报错，绝不降级明文。

use anyhow::Result;
use worktools_plugin_api::crypto::MasterKey;

const KEYRING_SERVICE: &str = "com.zj.worktools.ssh-session";
const KEYRING_USER: &str = "master-key";

static MASTER_SEED: std::sync::OnceLock<String> = std::sync::OnceLock::new();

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

pub fn encrypt(secret: &str) -> Result<String> {
    master_key()?.encrypt(secret)
}

pub fn decrypt(encrypted: &str) -> Result<String> {
    master_key()?.decrypt(encrypted)
}

pub fn encrypt_with(key: &MasterKey, secret: &str) -> Result<String> {
    key.encrypt(secret)
}

pub fn decrypt_with(key: &MasterKey, encrypted: &str) -> Result<String> {
    key.decrypt(encrypted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_with_fixed_seed() {
        let key = MasterKey::from_seed("ssh-session-unit-test-seed");
        let enc = encrypt_with(&key, "p@ss/中文").unwrap();
        assert_ne!(enc, "p@ss/中文");
        assert_eq!(decrypt_with(&key, &enc).unwrap(), "p@ss/中文");
    }

    #[test]
    fn wrong_seed_fails_loudly() {
        let k1 = MasterKey::from_seed("seed-a");
        let k2 = MasterKey::from_seed("seed-b");
        let enc = encrypt_with(&k1, "secret").unwrap();
        assert!(decrypt_with(&k2, &enc).is_err());
    }
}
