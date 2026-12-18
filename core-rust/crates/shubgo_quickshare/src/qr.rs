//! Quick Share QR code key parsing.
//!
//! A Quick Share QR code contains `https://quickshare.google/qrcode#key=...`.
//! The `key` is URL-safe base64 of a compressed P-256 public key prefixed with
//! a 2-byte version (0) and a 1-byte key version (2 or 3). From the decoded
//! bytes two 128-bit keys are derived with HKDF-SHA256:
//!
//! * `advertising_token` — info = `advertisingContext`
//! * `name_encryption_key` — info = `encryptionKey`
//!
//! A device that scanned the QR code advertises its mDNS service with a TLV
//! record (type 1) containing the advertising token (visible mode) or its name
//! encrypted with AES-128-GCM under `name_encryption_key` with the token as AAD.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes128Gcm, Key, Nonce};
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine;
use hkdf::Hkdf;
use sha2::Sha256;

pub const TOKEN_LEN: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickShareQrKey {
    /// Decoded `key` bytes (including the 3 version bytes).
    pub raw: Vec<u8>,
    /// X coordinate (32 bytes) of the QR-code P-256 public key.
    pub public_key_x: Vec<u8>,
    pub advertising_token: [u8; TOKEN_LEN],
    pub name_encryption_key: [u8; TOKEN_LEN],
}

#[derive(Debug, thiserror::Error)]
pub enum QrKeyError {
    #[error("QR link has no key fragment")]
    MissingKey,
    #[error("Quick Share key is not valid base64url")]
    BadBase64,
    #[error("Quick Share key is too short")]
    TooShort,
    #[error("unsupported Quick Share QR key version ({0}, {1})")]
    UnsupportedVersion(u16, u8),
    #[error("Quick Share key does not contain a valid P-256 public key")]
    BadPublicKey,
    #[error("HKDF expansion failed")]
    Hkdf,
}

impl QuickShareQrKey {
    /// Parses a full QR URL (`https://quickshare.google/qrcode#key=...`).
    pub fn from_url(url: &str) -> Result<Self, QrKeyError> {
        let fragment = url
            .split_once('#')
            .map(|(_, f)| f)
            .ok_or(QrKeyError::MissingKey)?;
        let key_value = fragment
            .split('&')
            .find_map(|pair| pair.strip_prefix("key="))
            .ok_or(QrKeyError::MissingKey)?;
        let decoded = URL_SAFE_NO_PAD
            .decode(key_value)
            .or_else(|_| STANDARD_NO_PAD.decode(key_value))
            .map_err(|_| QrKeyError::BadBase64)?;
        Self::from_key_bytes(&decoded)
    }

    /// Parses the decoded `key` bytes.
    ///
    /// Layout: `[version1 u16 BE = 0][version2 u8 = 2|3][X of P-256 pubkey: 32 B]`.
    pub fn from_key_bytes(raw: &[u8]) -> Result<Self, QrKeyError> {
        if raw.len() < 3 + 32 {
            return Err(QrKeyError::TooShort);
        }
        let version1 = u16::from_be_bytes([raw[0], raw[1]]);
        let version2 = raw[2];
        if version1 != 0 || (version2 != 2 && version2 != 3) {
            return Err(QrKeyError::UnsupportedVersion(version1, version2));
        }
        let x = &raw[3..35];
        // The key stores just the X coordinate; validate it lies on P-256 by
        // trying both compressed-point parities.
        let mut valid = false;
        for prefix in [0x02u8, 0x03u8] {
            let mut compressed = [0u8; 33];
            compressed[0] = prefix;
            compressed[1..].copy_from_slice(x);
            if p256::PublicKey::from_sec1_bytes(&compressed).is_ok() {
                valid = true;
                break;
            }
        }
        if !valid {
            return Err(QrKeyError::BadPublicKey);
        }

        let hkdf = Hkdf::<Sha256>::new(None, raw);
        let mut advertising_token = [0u8; TOKEN_LEN];
        hkdf.expand(b"advertisingContext", &mut advertising_token)
            .map_err(|_| QrKeyError::Hkdf)?;
        let mut name_encryption_key = [0u8; TOKEN_LEN];
        hkdf.expand(b"encryptionKey", &mut name_encryption_key)
            .map_err(|_| QrKeyError::Hkdf)?;

        Ok(Self {
            raw: raw.to_vec(),
            public_key_x: x.to_vec(),
            advertising_token,
            name_encryption_key,
        })
    }

    /// Checks whether an mDNS endpoint-info QR TLV matches this key.
    ///
    /// Returns `Some(Some(name))` if the TLV carried an encrypted device name
    /// that decrypted successfully, `Some(None)` if the TLV was a plain
    /// advertising token, and `None` if it does not match.
    pub fn match_qr_tlv(&self, tlv: &[u8]) -> Option<Option<String>> {
        if tlv.len() == TOKEN_LEN && tlv == self.advertising_token {
            return Some(None);
        }
        if tlv.len() > 12 + 16 {
            let (iv, ciphertext) = tlv.split_at(12);
            let cipher = Aes128Gcm::new(Key::<Aes128Gcm>::from_slice(&self.name_encryption_key));
            let plaintext = cipher
                .decrypt(
                    Nonce::from_slice(iv),
                    Payload {
                        msg: ciphertext,
                        aad: &self.advertising_token,
                    },
                )
                .ok()?;
            return Some(Some(String::from_utf8_lossy(&plaintext).into_owned()));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Valid key from a Quick Share QR code example (35 bytes: 3 version bytes + X).
    const KEY_B64: &str = "AAADu4bg3Ddd07NWaOmZHLjdit9ojgReHUEMMzD_yHO8uFk";

    #[test]
    fn parses_and_derives_keys() {
        let url = format!("https://quickshare.google/qrcode#key={KEY_B64}");
        let key = QuickShareQrKey::from_url(&url).expect("valid key");
        assert_eq!(key.advertising_token.len(), 16);
        assert_eq!(key.name_encryption_key.len(), 16);
        assert_ne!(key.advertising_token, key.name_encryption_key);
        assert_eq!(key.public_key_x.len(), 32);
    }

    #[test]
    fn rejects_bad_versions_and_garbage() {
        assert!(QuickShareQrKey::from_url("https://quickshare.google/qrcode").is_err());
        assert!(QuickShareQrKey::from_url("https://quickshare.google/qrcode#key=AAAA").is_err());
    }

    #[test]
    fn matches_plain_token_and_encrypted_name() {
        let url = format!("https://quickshare.google/qrcode#key={KEY_B64}");
        let key = QuickShareQrKey::from_url(&url).unwrap();

        // Visible device: the TLV is just the 16-byte token.
        assert_eq!(key.match_qr_tlv(&key.advertising_token), Some(None));
        assert_eq!(key.match_qr_tlv(&[0u8; 16]), None);

        // Hidden device: 12-byte IV + AES-128-GCM ciphertext+tag, AAD = token.
        let cipher = Aes128Gcm::new(Key::<Aes128Gcm>::from_slice(&key.name_encryption_key));
        let iv = [7u8; 12];
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&iv),
                Payload {
                    msg: b"ShubGO",
                    aad: &key.advertising_token,
                },
            )
            .unwrap();
        let mut tlv = iv.to_vec();
        tlv.extend_from_slice(&ct);
        assert_eq!(key.match_qr_tlv(&tlv), Some(Some("ShubGO".to_string())));
    }
}
