//! Authenticated XChaCha20-Poly1305 credential vault backed by SQLite (`credentials` table).
//! Each record uses a fresh random 24-byte nonce and binds `account_key` as AAD so
//! ciphertexts cannot be swapped across accounts.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use prism_core_types::{CredentialVault, PrismError, PrismResult};

use crate::db::PrismStore;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Encrypted credential store implementing [`CredentialVault`].
/// Callers must supply the 32-byte master key from the OS keychain/DPAPI/Keystore.
pub struct EncryptedSqliteVault {
    store: Arc<PrismStore>,
    master_key: [u8; 32],
}

impl EncryptedSqliteVault {
    pub fn new(store: Arc<PrismStore>, master_key: [u8; 32]) -> Self {
        Self { store, master_key }
    }
}

impl CredentialVault for EncryptedSqliteVault {
    fn get_secret(&self, account_key: &str) -> PrismResult<Option<String>> {
        let Some((nonce_hex, ct_hex)) = self.store.get_encrypted_credential(account_key)? else {
            return Ok(None);
        };
        let nonce_bytes = hex::decode(nonce_hex)
            .map_err(|e| PrismError::Credential(format!("corrupt nonce hex: {e}")))?;
        let nonce_arr: [u8; 24] = nonce_bytes
            .try_into()
            .map_err(|_| PrismError::Credential("invalid XChaCha20 nonce length".to_string()))?;
        let ct = hex::decode(ct_hex)
            .map_err(|e| PrismError::Credential(format!("corrupt ciphertext hex: {e}")))?;

        let cipher = XChaCha20Poly1305::new((&self.master_key).into());
        let plaintext = cipher
            .decrypt(
                XNonce::from_slice(&nonce_arr),
                Payload {
                    msg: &ct,
                    aad: account_key.as_bytes(),
                },
            )
            .map_err(|_| {
                PrismError::Credential("credential decryption or authentication failed".to_string())
            })?;
        String::from_utf8(plaintext)
            .map(Some)
            .map_err(|e| PrismError::Credential(format!("decrypted secret not UTF-8: {e}")))
    }

    fn set_secret(&self, account_key: &str, secret: &str) -> PrismResult<()> {
        if account_key.trim().is_empty() {
            return Err(PrismError::InvalidArgument(
                "account_key must not be empty".to_string(),
            ));
        }
        let cipher = XChaCha20Poly1305::new((&self.master_key).into());
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let ciphertext = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: secret.as_bytes(),
                    aad: account_key.as_bytes(),
                },
            )
            .map_err(|_| PrismError::Credential("credential encryption failed".to_string()))?;
        self.store.put_encrypted_credential(
            account_key,
            &hex::encode(nonce),
            &hex::encode(ciphertext),
            "valid",
            now_ms(),
        )
    }

    fn delete_secret(&self, account_key: &str) -> PrismResult<()> {
        self.store.delete_encrypted_credential(account_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_encrypts_at_rest_and_rejects_wrong_key_tampering_and_swap() {
        let store = Arc::new(PrismStore::open_in_memory().unwrap());
        let key_a = [0x11u8; 32];
        let key_b = [0x22u8; 32];
        let vault_a = EncryptedSqliteVault::new(Arc::clone(&store), key_a);
        let vault_b = EncryptedSqliteVault::new(Arc::clone(&store), key_b);

        let secret = "SESSDATA=super_secret_cookie_value";
        vault_a.set_secret("bilibili:default", secret).unwrap();

        // Raw SQLite row must never contain plaintext.
        let (nonce_hex, ct_hex) = store
            .get_encrypted_credential("bilibili:default")
            .unwrap()
            .unwrap();
        assert!(!ct_hex.contains("SESSDATA"));
        assert!(!ct_hex.contains(&hex::encode(secret.as_bytes())));

        // Roundtrip with correct key succeeds.
        assert_eq!(
            vault_a.get_secret("bilibili:default").unwrap().as_deref(),
            Some(secret)
        );

        // Wrong master key fails cleanly.
        assert!(vault_b.get_secret("bilibili:default").is_err());

        // Swapping ciphertext under a different account_key fails AAD check.
        store
            .put_encrypted_credential("douyu:default", &nonce_hex, &ct_hex, "valid", 1)
            .unwrap();
        assert!(vault_a.get_secret("douyu:default").is_err());

        // Tampering ciphertext fails Poly1305 authentication.
        let mut raw_ct = hex::decode(&ct_hex).unwrap();
        raw_ct[0] ^= 0xFF;
        store
            .put_encrypted_credential(
                "bilibili:tampered",
                &nonce_hex,
                &hex::encode(raw_ct),
                "valid",
                1,
            )
            .unwrap();
        assert!(vault_a.get_secret("bilibili:tampered").is_err());

        // Delete removes record cleanly.
        vault_a.delete_secret("bilibili:default").unwrap();
        assert!(vault_a.get_secret("bilibili:default").unwrap().is_none());
    }
}
