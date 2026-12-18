//! Ephemeral X25519 key agreement + ChaCha20-Poly1305 chunk sealing for the
//! ShubGO protocol #1 session.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use rand_core::OsRng;
use sha2::Sha256;
use thiserror::Error;
use x25519_dalek::{PublicKey, StaticSecret};

const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
const HKDF_INFO: &[u8] = b"shubgo-fast-v1 session key";

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("authentication tag mismatch")]
    AuthenticationFailed,
    #[error("chunk is too short to contain a nonce")]
    MalformedChunk,
}

/// 32-byte symmetric session key derived from an X25519 shared secret.
#[derive(Clone)]
pub struct SessionKey([u8; KEY_LEN]);

impl SessionKey {
    /// Derives the session key: HKDF-SHA256(ikm = shared secret, salt = both
    /// public keys sorted lexicographically, info = "shubgo-fast-v1 session key").
    /// Sorting makes the salt identical on both sides of the handshake.
    pub fn derive(shared_secret: &[u8; 32], our_public: &[u8; 32], their_public: &[u8; 32]) -> Self {
        let (first, second) = if our_public <= their_public {
            (our_public, their_public)
        } else {
            (their_public, our_public)
        };
        let mut salt = [0u8; 64];
        salt[..32].copy_from_slice(first);
        salt[32..].copy_from_slice(second);
        let hkdf = Hkdf::<Sha256>::new(Some(&salt), shared_secret);
        let mut okm = [0u8; KEY_LEN];
        hkdf.expand(HKDF_INFO, &mut okm)
            .expect("32-byte HKDF output is always valid");
        Self(okm)
    }

    fn cipher(&self) -> ChaCha20Poly1305 {
        ChaCha20Poly1305::new(Key::from_slice(&self.0))
    }

    /// Seals a payload with the given 96-bit nonce material and associated data.
    /// Returns `[12-byte nonce][ciphertext || 16-byte tag]`.
    pub fn seal_with_nonce(&self, nonce: &[u8; NONCE_LEN], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let sealed = self
            .cipher()
            .encrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .expect("ChaCha20-Poly1305 encryption cannot fail for in-memory buffers");

        let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
        out.extend_from_slice(nonce);
        out.extend_from_slice(&sealed);
        out
    }

    /// Opens `[12-byte nonce][ciphertext || tag]` that was sealed with `aad`.
    pub fn open_with_nonce(&self, aad: &[u8], chunk: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if chunk.len() < NONCE_LEN + 16 {
            return Err(CryptoError::MalformedChunk);
        }
        let (nonce, sealed) = chunk.split_at(NONCE_LEN);
        self.cipher()
            .decrypt(Nonce::from_slice(nonce), Payload { msg: sealed, aad })
            .map_err(|_| CryptoError::AuthenticationFailed)
    }

    /// Seals one chunk with a deterministic per-chunk nonce:
    /// `[0x53 'S', 0x47 'G', 0x01 version, direction][8B counter LE]`.
    /// The direction byte keeps the two directions of a connection from ever
    /// reusing a nonce under the same session key.
    pub fn seal_with_aad(
        &self,
        direction: u8,
        counter: u64,
        aad: &[u8],
        plaintext: &[u8],
    ) -> Vec<u8> {
        let mut nonce = [0u8; NONCE_LEN];
        nonce[..4].copy_from_slice(&[0x53, 0x47, 0x01, direction]);
        nonce[4..].copy_from_slice(&counter.to_le_bytes());
        self.seal_with_nonce(&nonce, aad, plaintext)
    }

    /// Opens a chunk sealed by [`SessionKey::seal_with_aad`].
    pub fn open_with_aad(&self, aad: &[u8], chunk: &[u8]) -> Result<Vec<u8>, CryptoError> {
        self.open_with_nonce(aad, chunk)
    }

    /// Backwards-compatible helper: seals a chunk with an explicit counter and
    /// the counter bytes as AAD.
    pub fn seal_chunk(&self, counter: u64, plaintext: &[u8]) -> Vec<u8> {
        self.seal_with_aad(0, counter, &counter.to_le_bytes(), plaintext)
    }

    pub fn open_chunk(&self, chunk: &[u8]) -> Result<(u64, Vec<u8>), CryptoError> {
        if chunk.len() < NONCE_LEN + 16 {
            return Err(CryptoError::MalformedChunk);
        }
        let mut counter_bytes = [0u8; 8];
        counter_bytes.copy_from_slice(&chunk[4..12]);
        let counter = u64::from_le_bytes(counter_bytes);
        let plaintext = self.open_with_aad(&counter_bytes, chunk)?;
        Ok((counter, plaintext))
    }
}

/// One side of the X25519 handshake. Reusable for several worker connections.
pub struct SessionKeyPair {
    secret: StaticSecret,
    public: PublicKey,
}

impl SessionKeyPair {
    pub fn generate() -> Self {
        let secret = StaticSecret::random_from_rng(OsRng);
        let public = PublicKey::from(&secret);
        Self { secret, public }
    }

    pub fn public_key(&self) -> [u8; 32] {
        *self.public.as_bytes()
    }

    pub fn derive_key(&self, their_public: &[u8; 32]) -> SessionKey {
        let their = PublicKey::from(*their_public);
        let shared = self.secret.diffie_hellman(&their);
        SessionKey::derive(shared.as_bytes(), self.public.as_bytes(), their.as_bytes())
    }
}

/// BLAKE3 digest of a file, streamed in 64 KiB blocks.
pub fn blake3_file(path: &std::path::Path) -> std::io::Result<[u8; 32]> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        use std::io::Read;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(*hasher.finalize().as_bytes())
}

/// BLAKE3 digest of the first `len` bytes of a file.
pub fn blake3_file_prefix(path: &std::path::Path, len: u64) -> std::io::Result<[u8; 32]> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut remaining = len;
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }
    Ok(*hasher.finalize().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_derives_the_same_key_on_both_sides() {
        let a = SessionKeyPair::generate();
        let b = SessionKeyPair::generate();
        let a_pub = a.public_key();
        let b_pub = b.public_key();
        let a_key = a.derive_key(&b_pub);
        let b_key = b.derive_key(&a_pub);

        let sealed = a_key.seal_chunk(7, b"hello shubgo");
        let (counter, plaintext) = b_key.open_chunk(&sealed).expect("decrypts with peer key");
        assert_eq!(counter, 7);
        assert_eq!(plaintext, b"hello shubgo");
    }

    #[test]
    fn tampered_chunk_is_rejected() {
        let a = SessionKeyPair::generate();
        let b = SessionKeyPair::generate();
        let b_pub = b.public_key();
        let key = a.derive_key(&b_pub);
        let mut sealed = key.seal_chunk(0, b"payload");
        let last = sealed.len() - 1;
        sealed[last] ^= 0x01;
        assert!(matches!(key.open_chunk(&sealed), Err(CryptoError::AuthenticationFailed)));
    }

    #[test]
    fn aad_binds_the_frame_header() {
        let a = SessionKeyPair::generate();
        let b = SessionKeyPair::generate();
        let b_pub = b.public_key();
        let key = a.derive_key(&b_pub);
        let header = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let sealed = key.seal_with_aad(1, 0, &header, b"data");
        let mut other = header;
        other[0] ^= 1;
        assert!(key.open_with_aad(&other, &sealed).is_err());
        assert_eq!(key.open_with_aad(&header, &sealed).unwrap(), b"data");
    }
}
