//! # SQL 控制台加密
//!
//! 复用共享 `worktools_plugin_api::crypto::MasterKey`：主密钥存系统凭据库
//! （Windows Credential Manager / macOS Keychain / Linux Secret Service），
//! 单值 AES-256-GCM。与 db-doc 同方案但服务名隔离，各自持有主密钥。
//! 新插件无历史数据，无 v1 迁移链；加密失败报错，绝不降级明文。

use anyhow::Result;
use worktools_plugin_api::crypto::{MasterKey};

const KEYRING_SERVICE: &str = "com.zj.worktools.sql-console";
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

/// 加密（唯一路径；失败报错，无明文回退）。
pub fn encrypt(password: &str) -> Result<String> {
    master_key()?.encrypt(password)
}

/// 解密。失败返回错误 —— 数据损坏或密钥不匹配时不得当作明文。
pub fn decrypt(encrypted: &str) -> Result<String> {
    master_key()?.decrypt(encrypted)
}

/// 用指定密钥加解密（纯函数，供单测；不触凭据库）。
pub fn encrypt_with(key: &MasterKey, password: &str) -> Result<String> {
    key.encrypt(password)
}

pub fn decrypt_with(key: &MasterKey, encrypted: &str) -> Result<String> {
    key.decrypt(encrypted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_with_fixed_seed() {
        let key = MasterKey::from_seed("sql-console-unit-test-seed");
        let enc = encrypt_with(&key, "p@ss:w0rd/中文").expect("加密失败");
        assert_ne!(enc, "p@ss:w0rd/中文");
        let dec = decrypt_with(&key, &enc).expect("解密失败");
        assert_eq!(dec, "p@ss:w0rd/中文");
    }

    #[test]
    fn wrong_seed_fails_loudly() {
        let k1 = MasterKey::from_seed("seed-a");
        let k2 = MasterKey::from_seed("seed-b");
        let enc = encrypt_with(&k1, "secret").expect("加密失败");
        assert!(decrypt_with(&k2, &enc).is_err(), "错误密钥必须报错，不得当明文");
    }
}
