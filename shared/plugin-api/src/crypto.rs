//! # Shared crypto module
//!
//! Unified AES-256-GCM encryption for all Work Tools plugins.
//! Each plugin uses a unique seed for key derivation.
//!
//! ## Algorithm
//! - **AES-256-GCM** (authenticated encryption with associated data)
//! - **Key derivation**: SHA-256(seed) → 256-bit key
//! - **Nonce**: 12 random bytes per encryption
//! - **Output format**: `hex(nonce || ciphertext || tag)`
//!
//! ## Migration from ECB
//! Previous ECB ciphertexts can be decrypted via `decrypt_ecb_with_seed` for migration.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::Aes256Gcm;
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

/// Derive a 256-bit key from a seed string using SHA-256.
pub fn derive_key(seed: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    let result = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&result[..32]);
    key
}

/// Create an AES-256-GCM cipher from a seed.
fn cipher_from_seed(seed: &str) -> Aes256Gcm {
    let key = derive_key(seed);
    Aes256Gcm::new(&key.into())
}

/// Encrypt plaintext using AES-256-GCM with a random nonce.
///
/// Output: hex-encoded `nonce (12 bytes) || ciphertext || tag (16 bytes)`
pub fn encrypt_with_seed(seed: &str, plaintext: &str) -> Result<String> {
    let cipher = cipher_from_seed(seed);
    let nonce_bytes = rand_bytes(12);
    let nonce = aes_gcm::Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|e| anyhow::anyhow!("GCM encryption failed: {e}"))?;

    let mut output = Vec::with_capacity(12 + ciphertext.len());
    output.extend_from_slice(&nonce_bytes);
    output.extend_from_slice(&ciphertext);

    Ok(hex::encode(&output))
}

/// Decrypt hex-encoded GCM ciphertext produced by `encrypt_with_seed`.
pub fn decrypt_with_seed(seed: &str, encoded: &str) -> Result<String> {
    let bytes = hex::decode(encoded).context("密文 hex 解码失败")?;
    if bytes.len() < 12 + 16 {
        anyhow::bail!("密文长度不足");
    }

    let nonce = aes_gcm::Nonce::from_slice(&bytes[..12]);
    let cipher = cipher_from_seed(seed);
    let plaintext = cipher
        .decrypt(nonce, &bytes[12..])
        .map_err(|e| anyhow::anyhow!("GCM decryption failed: {e}"))?;

    String::from_utf8(plaintext).context("解密结果非有效 UTF-8")
}

/// Decrypt legacy ECB-encrypted ciphertext for migration.
///
/// Expects hex-encoded PKCS7-padded ECB ciphertext (no nonce prefix).
pub fn decrypt_ecb_with_seed(seed: &str, encoded: &str) -> Result<String> {
    use aes::cipher::generic_array::GenericArray;
    use aes::cipher::{BlockDecrypt, KeyInit};
    use aes::Aes256;

    let key = derive_key(seed);
    let cipher = Aes256::new(&GenericArray::from(key));

    let data = hex::decode(encoded).context("hex 解码失败")?;
    if data.is_empty() || data.len() % 16 != 0 {
        anyhow::bail!("ECB 密文长度无效");
    }

    let mut decrypted = data.clone();
    for chunk in decrypted.chunks_mut(16) {
        cipher.decrypt_block(GenericArray::from_mut_slice(chunk));
    }

    // Remove PKCS7 padding
    let padding_len = *decrypted.last().context("空密文")? as usize;
    if padding_len == 0 || padding_len > 16 {
        anyhow::bail!("无效的 PKCS7 填充");
    }
    decrypted.truncate(decrypted.len() - padding_len);

    String::from_utf8(decrypted).context("解密结果非有效 UTF-8")
}

/// Generate random bytes using OS CSPRNG via `getrandom` crate.
fn rand_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    getrandom::fill(&mut buf).expect("OS CSPRNG failure");
    buf
}

/// Generate `len` random bytes via OS CSPRNG, hex-encoded (`2*len` chars).
///
/// Used for generating high-entropy secrets (e.g. master keys) that are
/// stored outside the binary (OS credential store).
pub fn random_hex(len: usize) -> String {
    hex::encode(rand_bytes(len))
}

/// A master key backed by the OS credential store.
///
/// The key material is a 32-byte CSPRNG secret (hex) generated on first use
/// and stored in the native secure store (Windows Credential Manager /
/// macOS Keychain / Linux Secret Service) via the `keyring` crate — it never
/// lives in the binary. AES-256-GCM keys are derived from it per seed as
/// usual (see [`derive_key`]).
pub struct MasterKey {
    seed: String,
}

impl MasterKey {
    /// Load (or generate on first use) the master key secret for the given
    /// service/user from the OS credential store.
    pub fn load(service: &str, user: &str) -> Result<Self> {
        let entry = keyring::Entry::new(service, user).context("无法访问系统凭据库")?;
        let seed = match entry.get_password() {
            Ok(s) if !s.is_empty() => s,
            _ => {
                let generated = random_hex(32);
                entry
                    .set_password(&generated)
                    .context("无法将主密钥写入系统凭据库")?;
                tracing::info!("已生成新的主密钥并写入系统凭据库");
                generated
            }
        };
        Ok(Self { seed })
    }

    /// Wrap an already-loaded seed (tests and cached-seed callers).
    pub fn from_seed(seed: impl Into<String>) -> Self {
        Self { seed: seed.into() }
    }

    pub fn seed(&self) -> &str {
        &self.seed
    }

    /// Encrypt with the master key. The only path for new data — errors
    /// propagate, there is no plaintext fallback.
    pub fn encrypt(&self, plaintext: &str) -> Result<String> {
        encrypt_with_seed(&self.seed, plaintext)
    }

    /// Decrypt with the master key. Failure is an error: corrupted data or a
    /// key mismatch must never be treated as plaintext.
    pub fn decrypt(&self, encrypted: &str) -> Result<String> {
        decrypt_with_seed(&self.seed, encrypted)
    }
}

/// Outcome of recovering a value written by a previous encryption scheme.
pub enum RecoveredValue {
    /// Already master-key ciphertext — keep as-is.
    AlreadyMasterEncrypted,
    /// Recovered plaintext from the legacy scheme — re-encrypt with master key.
    FromLegacy(String),
    /// Neither master-key ciphertext nor decodable by the legacy scheme
    /// (v1 plaintext-fallback artifact, or corrupted data).
    Unrecognized,
}

/// Classify a stored value against the master key and a legacy decryptor.
///
/// Order: master-key GCM → legacy decryptor → unrecognized. Errors from the
/// legacy decryptor mean "not this legacy format" (callers may probe several
/// legacy formats) and are not propagated.
pub fn recover_value(
    master: &MasterKey,
    stored: &str,
    legacy_decrypt: impl Fn(&str) -> Result<String>,
) -> RecoveredValue {
    if master.decrypt(stored).is_ok() {
        return RecoveredValue::AlreadyMasterEncrypted;
    }
    if let Ok(plain) = legacy_decrypt(stored) {
        return RecoveredValue::FromLegacy(plain);
    }
    RecoveredValue::Unrecognized
}

/// Shape check for GCM ciphertext produced by [`encrypt_with_seed`]:
/// hex(nonce||ct||tag), shortest 28 hex chars (empty plaintext), even length.
///
/// 注意：一个"全是 hex 字符、长度 ≥28 且为偶数"的明文会被误判为密文 ——
/// 这种歧义宁可大声失败，也不静默把密文当明文重新加密。
pub fn looks_like_gcm_hex(s: &str) -> bool {
    s.len() >= 28 && (s.len() & 1) == 0 && s.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod master_key_tests {
    use super::*;

    const MASTER: &str = "master-key-unit-test-seed";

    #[test]
    fn master_key_encrypt_decrypt_roundtrip() {
        let key = MasterKey::from_seed(MASTER);
        let enc = key.encrypt("值🔐").unwrap();
        assert_eq!(key.decrypt(&enc).unwrap(), "值🔐");
    }

    #[test]
    fn master_key_decrypt_fails_on_wrong_key() {
        let enc = MasterKey::from_seed(MASTER).encrypt("secret").unwrap();
        assert!(MasterKey::from_seed("other").decrypt(&enc).is_err());
    }

    #[test]
    fn recover_master_ciphertext_stays_asis() {
        let key = MasterKey::from_seed(MASTER);
        let enc = key.encrypt("v").unwrap();
        assert!(matches!(
            recover_value(&key, &enc, |_| unreachable!()),
            RecoveredValue::AlreadyMasterEncrypted
        ));
    }

    #[test]
    fn recover_legacy_value_recovered() {
        let key = MasterKey::from_seed(MASTER);
        let legacy_enc = encrypt_with_seed("legacy-seed", "old").unwrap();
        assert!(matches!(
            recover_value(&key, &legacy_enc, |s| decrypt_with_seed("legacy-seed", s)),
            RecoveredValue::FromLegacy(plain) if plain == "old"
        ));
    }

    #[test]
    fn recover_unrecognized_value() {
        let key = MasterKey::from_seed(MASTER);
        assert!(matches!(
            recover_value(&key, "not-cipher", |_| anyhow::bail!("no")),
            RecoveredValue::Unrecognized
        ));
    }

    #[test]
    fn gcm_hex_shape_detection() {
        assert!(!looks_like_gcm_hex("plain"));
        assert!(!looks_like_gcm_hex("abc123")); // 太短
        let enc = encrypt_with_seed(MASTER, "x").unwrap();
        assert!(looks_like_gcm_hex(&enc));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SEED: &str = "test-seed-for-unit-tests";

    // ── Helpers ──────────────────────────────────────────────────

    /// Re-implement legacy AES-256-ECB + PKCS7 encryption for migration tests.
    fn ecb_encrypt(seed: &str, plaintext: &str) -> String {
        use aes::cipher::generic_array::GenericArray;
        use aes::cipher::{BlockEncrypt, KeyInit};
        use aes::Aes256;

        let key = derive_key(seed);
        let cipher = Aes256::new(&GenericArray::from(key));

        // PKCS7 padding
        let data = plaintext.as_bytes();
        let padding_len = 16 - (data.len() % 16);
        let mut padded = data.to_vec();
        padded.extend(std::iter::repeat_n(padding_len as u8, padding_len));

        // ECB: encrypt each 16-byte block independently
        for chunk in padded.chunks_mut(16) {
            cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
        }

        hex::encode(&padded)
    }

    /// Production seeds (base + salt concatenated, as the original ECB impls used).
    fn seeds() -> Vec<(&'static str, &'static str)> {
        vec![
            (
                "password-manager",
                "WorkToolsPasswordManager2024InternalKeySALT_FIX_FOR_LOCAL_ENCRYPTION",
            ),
            (
                "db-doc",
                "WorkToolsDbDoc2024InternalKeySALT_FIX_FOR_LOCAL_ENCRYPTION",
            ),
            (
                "k8s-forward",
                "WorkToolsK8sForward2024InternalKeySALT_FIX_FOR_LOCAL_ENCRYPTION",
            ),
        ]
    }

    /// Plaintexts that exercise padding boundaries and edge cases.
    fn varied_plaintexts() -> Vec<String> {
        vec![
            String::new(),                          // empty
            "a".to_string(),                        // 1 byte
            "Hello, World!".to_string(),            // 13 bytes
            "Exactly16bytes!".to_string(),          // exactly one block
            "你好世界".to_string(),                 // CJK unicode
            "密码管理器🔐安全加密测试".to_string(), // mixed unicode + emoji
            "a".repeat(1024),                       // >1 KB
            "abc\x00def\x00\x00ghi".to_string(),    // embedded null bytes
        ]
    }

    // ── ECB roundtrip (C1/C2 backward compat) ───────────────────

    #[test]
    fn test_ecb_roundtrip_empty() {
        let encrypted = ecb_encrypt(TEST_SEED, "");
        let decrypted = decrypt_ecb_with_seed(TEST_SEED, &encrypted).unwrap();
        assert_eq!(decrypted, "");
    }

    #[test]
    fn test_ecb_roundtrip_basic() {
        let plaintext = "Hello, World!";
        let encrypted = ecb_encrypt(TEST_SEED, plaintext);
        let decrypted = decrypt_ecb_with_seed(TEST_SEED, &encrypted).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_ecb_roundtrip_unicode() {
        let plaintext = "你好世界🔐安全加密";
        let encrypted = ecb_encrypt(TEST_SEED, plaintext);
        let decrypted = decrypt_ecb_with_seed(TEST_SEED, &encrypted).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_ecb_roundtrip_null_bytes() {
        let plaintext = "abc\x00def\x00\x00ghi";
        let encrypted = ecb_encrypt(TEST_SEED, plaintext);
        let decrypted = decrypt_ecb_with_seed(TEST_SEED, &encrypted).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_ecb_roundtrip_long_string() {
        let plaintext = "a".repeat(2048);
        let encrypted = ecb_encrypt(TEST_SEED, &plaintext);
        let decrypted = decrypt_ecb_with_seed(TEST_SEED, &encrypted).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_ecb_roundtrip_block_boundary() {
        // Exactly 16 bytes → one full block → padding adds 16 bytes → 2 blocks
        let plaintext = "Exactly16bytes!";
        let encrypted = ecb_encrypt(TEST_SEED, plaintext);
        let decrypted = decrypt_ecb_with_seed(TEST_SEED, &encrypted).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_ecb_roundtrip_all_production_seeds() {
        for (_plugin, seed) in seeds() {
            for plaintext in varied_plaintexts() {
                let encrypted = ecb_encrypt(seed, &plaintext);
                let decrypted = decrypt_ecb_with_seed(seed, &encrypted).unwrap();
                assert_eq!(
                    decrypted, plaintext,
                    "ECB roundtrip failed for seed used by {}",
                    _plugin
                );
            }
        }
    }

    #[test]
    fn test_ecb_wrong_seed_fails() {
        let encrypted = ecb_encrypt(TEST_SEED, "secret data");
        assert!(decrypt_ecb_with_seed("wrong-seed", &encrypted).is_err());
    }

    // ── GCM forward path ────────────────────────────────────────

    #[test]
    fn test_gcm_roundtrip() {
        let plaintext = "Hello, World! 你好世界 🌍";
        let encrypted = encrypt_with_seed(TEST_SEED, plaintext).unwrap();
        let decrypted = decrypt_with_seed(TEST_SEED, &encrypted).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_gcm_random_nonce() {
        let encrypted1 = encrypt_with_seed(TEST_SEED, "same text").unwrap();
        let encrypted2 = encrypt_with_seed(TEST_SEED, "same text").unwrap();
        assert_ne!(
            encrypted1, encrypted2,
            "GCM must produce different ciphertexts each time (random nonce)"
        );
        assert_eq!(
            decrypt_with_seed(TEST_SEED, &encrypted1).unwrap(),
            "same text"
        );
        assert_eq!(
            decrypt_with_seed(TEST_SEED, &encrypted2).unwrap(),
            "same text"
        );
    }

    #[test]
    fn test_gcm_wrong_seed_fails() {
        let encrypted = encrypt_with_seed(TEST_SEED, "secret").unwrap();
        assert!(decrypt_with_seed("wrong-seed", &encrypted).is_err());
    }

    #[test]
    fn test_gcm_roundtrip_all_production_seeds() {
        for (_plugin, seed) in seeds() {
            for plaintext in varied_plaintexts() {
                let encrypted = encrypt_with_seed(seed, &plaintext).unwrap();
                let decrypted = decrypt_with_seed(seed, &encrypted).unwrap();
                assert_eq!(
                    decrypted, plaintext,
                    "GCM roundtrip failed for seed used by {}",
                    _plugin
                );
            }
        }
    }

    // ── Cross-format rejection ──────────────────────────────────

    #[test]
    fn test_ecb_decryptor_rejects_gcm_ciphertext() {
        let encrypted_gcm = encrypt_with_seed(TEST_SEED, "cross-format test").unwrap();
        // GCM output starts with hex of 12-byte nonce — when interpreted as ECB,
        // the length must be a multiple of 16 bytes (32 hex chars).
        // If it happens to be 16-byte aligned, the PKCS7 unpadding will almost
        // certainly fail because the last byte won't be valid PKCS7.
        let result = decrypt_ecb_with_seed(TEST_SEED, &encrypted_gcm);
        assert!(
            result.is_err(),
            "ECB decryptor must reject GCM-formatted ciphertext"
        );
    }

    #[test]
    fn test_gcm_decryptor_rejects_ecb_ciphertext() {
        let encrypted_ecb = ecb_encrypt(TEST_SEED, "cross-format test");
        // ECB has no nonce prefix — the first 12 bytes will be treated as GCM nonce
        // and the rest as ciphertext+tag, which won't authenticate.
        let result = decrypt_with_seed(TEST_SEED, &encrypted_ecb);
        assert!(
            result.is_err(),
            "GCM decryptor must reject ECB-formatted ciphertext"
        );
    }

    #[test]
    fn test_gcm_decryptor_corrupted_fails() {
        let encrypted = encrypt_with_seed(TEST_SEED, "test").unwrap();
        let mut bytes = hex::decode(&encrypted).unwrap();
        bytes[20] ^= 0xff;
        let corrupted = hex::encode(&bytes);
        assert!(decrypt_with_seed(TEST_SEED, &corrupted).is_err());
    }

    #[test]
    fn test_gcm_decryptor_short_ciphertext_fails() {
        assert!(decrypt_with_seed(TEST_SEED, "abc").is_err());
    }

    // ── Edge cases ──────────────────────────────────────────────

    #[test]
    fn test_gcm_empty_string() {
        let encrypted = encrypt_with_seed(TEST_SEED, "").unwrap();
        assert_eq!(decrypt_with_seed(TEST_SEED, &encrypted).unwrap(), "");
    }

    #[test]
    fn test_gcm_unicode() {
        let plaintext = "密码管理器🔐安全加密测试——中文Unicode边界情况";
        let encrypted = encrypt_with_seed(TEST_SEED, plaintext).unwrap();
        assert_eq!(decrypt_with_seed(TEST_SEED, &encrypted).unwrap(), plaintext);
    }

    #[test]
    fn test_gcm_long_string() {
        let plaintext = "a".repeat(2048);
        let encrypted = encrypt_with_seed(TEST_SEED, &plaintext).unwrap();
        assert_eq!(decrypt_with_seed(TEST_SEED, &encrypted).unwrap(), plaintext);
    }

    #[test]
    fn test_gcm_null_bytes() {
        let plaintext = "abc\x00def\x00\x00ghi";
        let encrypted = encrypt_with_seed(TEST_SEED, plaintext).unwrap();
        assert_eq!(decrypt_with_seed(TEST_SEED, &encrypted).unwrap(), plaintext);
    }
}
