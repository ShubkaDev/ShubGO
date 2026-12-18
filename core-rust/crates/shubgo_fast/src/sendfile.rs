//! Zero-copy file sender.
//!
//! On Linux/Android the kernel copies file pages straight into the socket page
//! cache via `sendfile(2)` (through `nix::sys::sendfile`). Other targets fall
//! back to a buffered copy, so the same code path is testable everywhere.

use std::io;
use tokio::net::TcpStream;

/// Maximum bytes handed to a single `sendfile(2)` call. Large values keep the
/// syscall count tiny and let the kernel coalesce pages.
const SENDFILE_CHUNK: usize = 1 << 20;

/// Sends up to `remaining` bytes of `file` starting at `*offset` to `stream`.
/// Returns the number of bytes written and advances `*offset`.
#[cfg(unix)]
pub async fn send_file_range(
    stream: &TcpStream,
    file: &std::fs::File,
    offset: &mut u64,
    remaining: u64,
) -> io::Result<u64> {
    use std::io::{Seek, SeekFrom};
    use std::os::fd::AsFd;
    use tokio::io::Interest;

    // `try_clone()` shares the open file description (and therefore the file
    // offset) with `file`; seeking on it and calling sendfile with `None` keeps
    // 64-bit offsets working on 32-bit ABIs like armeabi-v7a.
    let mut handle = file.try_clone()?;
    handle.seek(SeekFrom::Start(*offset))?;

    let mut sent_total = 0u64;
    while sent_total < remaining {
        let want = (remaining - sent_total).min(SENDFILE_CHUNK as u64) as usize;
        // Wait until the socket is writable, then issue the non-blocking
        // `sendfile(2)` syscall inside Tokio's `try_io` scope.
        stream.writable().await?;
        let result = stream.try_io(Interest::WRITABLE, || {
            nix::sys::sendfile::sendfile(stream.as_fd(), handle.as_fd(), None, want)
                .map_err(io::Error::from)
        });
        let n = match result {
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
            Err(err) => return Err(err),
        };
        if n == 0 {
            break;
        }
        sent_total += n as u64;
    }
    *offset += sent_total;
    Ok(sent_total)
}

/// Portable fallback (Windows, tests) — copies with a 64 KiB buffer.
#[cfg(not(unix))]
pub async fn send_file_range(
    stream: &TcpStream,
    file: &std::fs::File,
    offset: &mut u64,
    remaining: u64,
) -> io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    use tokio::io::AsyncWriteExt;

    let mut reader = file.try_clone()?;
    reader.seek(SeekFrom::Start(*offset))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut network = stream;
    let mut left = remaining;
    let mut sent = 0u64;
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        network.write_all(&buf[..n]).await?;
        sent += n as u64;
        left -= n as u64;
    }
    *offset += sent;
    Ok(sent)
}
