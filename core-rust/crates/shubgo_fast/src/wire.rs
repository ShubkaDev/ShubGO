//! Wire framing for protocol #1 ("ShubGO Fast v1").
//!
//! ```text
//! HELLO (receiver -> sender):
//!     [MAGIC 8B "SHUBGO\0\x01"][u16 BE token_len][token][u16 BE stream_index]
//!     [u16 BE stream_count][client X25519 pubkey 32B]
//! SERVER_HELLO (sender -> receiver):
//!     [MAGIC 8B][server X25519 pubkey 32B]
//! Frame:
//!     [u32 BE length][u32 BE kind][payload]
//! Sealed payload (Control / ZipSealed / DataSealed):
//!     [NONCE 12B][ciphertext + 16B tag]
//! ```
//!
//! The 8-byte frame header is used as associated data for ChaCha20-Poly1305,
//! so the length and the frame kind cannot be tampered with.

use std::io;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::crypto::SessionKey;

pub const HELLO_MAGIC: &[u8; 8] = b"SHUBGO\0\x01";
pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
pub const MAX_TOKEN_LEN: usize = 256;

pub const DIR_CLIENT_TO_SERVER: u8 = 0;
pub const DIR_SERVER_TO_CLIENT: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum FrameKind {
    /// Sealed JSON control message.
    Control = 1,
    /// Raw data bytes (direct mode, zero-copy `sendfile` payload).
    DataRaw = 2,
    /// Sealed data chunk.
    DataSealed = 3,
    /// Sealed chunk of the ZIP stream (mode B).
    ZipSealed = 4,
    /// End of stream marker.
    End = 5,
}

impl FrameKind {
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Control),
            2 => Some(Self::DataRaw),
            3 => Some(Self::DataSealed),
            4 => Some(Self::ZipSealed),
            5 => Some(Self::End),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct Frame {
    pub kind: FrameKind,
    pub payload: Vec<u8>,
    /// The 8-byte frame header, used as AAD when the payload is sealed.
    pub header: [u8; 8],
}

pub fn encode_header(length: u32, kind: FrameKind) -> [u8; 8] {
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(&length.to_be_bytes());
    header[4..].copy_from_slice(&(kind as u32).to_be_bytes());
    header
}

/// Writes one frame: `[u32 len][u32 kind][payload]`.
pub async fn write_frame(stream: &mut TcpStream, kind: FrameKind, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame is too large"));
    }
    let header = encode_header(payload.len() as u32, kind);
    stream.write_all(&header).await?;
    stream.write_all(payload).await?;
    Ok(())
}

/// Seals `plaintext` and writes a frame whose payload is `[nonce][ciphertext+tag]`.
pub async fn write_sealed_frame(
    stream: &mut TcpStream,
    key: &SessionKey,
    direction: u8,
    counter: u64,
    kind: FrameKind,
    plaintext: &[u8],
) -> io::Result<()> {
    let sealed_len = NONCE_LEN + plaintext.len() + TAG_LEN;
    if sealed_len > MAX_FRAME_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame is too large"));
    }
    let header = encode_header(sealed_len as u32, kind);
    let sealed = key.seal_with_aad(direction, counter, &header, plaintext);
    stream.write_all(&header).await?;
    stream.write_all(&sealed).await?;
    Ok(())
}

/// Reads one frame. Returns `Ok(None)` on a clean EOF at a frame boundary.
pub async fn read_frame(stream: &mut TcpStream) -> io::Result<Option<Frame>> {
    let mut header = [0u8; 8];
    match stream.read_exact(&mut header).await {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }

    let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let raw_kind = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
    let kind = FrameKind::from_u32(raw_kind)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unknown frame kind"))?;
    if length > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incoming frame exceeds the size limit",
        ));
    }

    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).await?;
    Ok(Some(Frame { kind, payload, header }))
}

/// Decrypts a sealed frame payload using the frame header as associated data.
pub fn open_sealed_frame(key: &SessionKey, frame: &Frame) -> Result<Vec<u8>, String> {
    key.open_with_aad(&frame.header, &frame.payload)
        .map_err(|e| format!("cannot decrypt frame: {e}"))
}

// ---------------------------------------------------------------------------
// Handshake messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Hello {
    pub token: String,
    pub stream_index: u16,
    pub stream_count: u16,
    pub client_pub: [u8; 32],
}

pub async fn write_hello(
    stream: &mut TcpStream,
    token: &str,
    stream_index: u16,
    stream_count: u16,
    client_pub: &[u8; 32],
) -> io::Result<()> {
    let token_bytes = token.as_bytes();
    if token_bytes.len() > MAX_TOKEN_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "token is too long"));
    }
    stream.write_all(HELLO_MAGIC).await?;
    stream.write_all(&(token_bytes.len() as u16).to_be_bytes()).await?;
    stream.write_all(token_bytes).await?;
    stream.write_all(&stream_index.to_be_bytes()).await?;
    stream.write_all(&stream_count.to_be_bytes()).await?;
    stream.write_all(client_pub).await?;
    Ok(())
}

pub async fn read_hello(stream: &mut TcpStream) -> io::Result<Hello> {
    let mut magic = [0u8; 8];
    stream.read_exact(&mut magic).await?;
    if &magic != HELLO_MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad hello magic"));
    }

    let token_len = stream.read_u16().await? as usize;
    if token_len > MAX_TOKEN_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "token is too long"));
    }
    let mut token_bytes = vec![0u8; token_len];
    stream.read_exact(&mut token_bytes).await?;

    let stream_index = stream.read_u16().await?;
    let stream_count = stream.read_u16().await?;
    let mut client_pub = [0u8; 32];
    stream.read_exact(&mut client_pub).await?;

    Ok(Hello {
        token: String::from_utf8_lossy(&token_bytes).into_owned(),
        stream_index,
        stream_count,
        client_pub,
    })
}

pub async fn write_server_hello(stream: &mut TcpStream, server_pub: &[u8; 32]) -> io::Result<()> {
    stream.write_all(HELLO_MAGIC).await?;
    stream.write_all(server_pub).await?;
    Ok(())
}

pub async fn read_server_hello(stream: &mut TcpStream) -> io::Result<[u8; 32]> {
    let mut magic = [0u8; 8];
    stream.read_exact(&mut magic).await?;
    if &magic != HELLO_MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad server hello magic"));
    }
    let mut pubkey = [0u8; 32];
    stream.read_exact(&mut pubkey).await?;
    Ok(pubkey)
}
