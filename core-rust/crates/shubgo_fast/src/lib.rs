//! ShubGO protocol #1 ("ShubGO / Smart Link").
//!
//! * Large files (1-3 files, each > 20 MiB): direct streaming transfer, zero-copy
//!   `sendfile()` on Linux/Android, 4-8 parallel streams, BLAKE3 resume.
//! * Many small files: encrypted streaming ZIP pipeline — `async_zip` produces a
//!   ZIP stream in memory, every 64 KiB chunk is sealed with ChaCha20-Poly1305
//!   under the ephemeral X25519 session key.

pub mod crypto;
pub mod proto_fast;
pub mod sendfile;
pub mod wire;

pub use crypto::{blake3_file, SessionKey, SessionKeyPair};
pub use proto_fast::{
    compression_for, hex32, receive, sanitize_file_name, ControlMsg, FastEvent, FastEventCb,
    FastSendSession, FastServer, ManifestFile, ReceiveConfig, ReceiveOutcome, ReceivedFileInfo,
    ResumeOffset, SendFile, SendMode, CHUNK_SIZE, DEFAULT_TCP_PORT, SMALL_FILE_LIMIT,
};
