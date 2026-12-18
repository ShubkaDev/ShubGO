//! ShubGO Fast v1 — protocol #1 transport engine.
//!
//! Two modes, chosen by the sender from the batch pipeline plan:
//!
//! * **Direct** (large files): the receiver opens 4–8 parallel TCP streams and
//!   each stream pulls its deterministic share of every file. The sender pushes
//!   bytes with zero-copy `sendfile(2)` ([`crate::sendfile`]) and checks
//!   resumable prefixes/whole files with BLAKE3.
//! * **EncryptedZipStream** (many small files): the sender builds a ZIP archive
//!   in memory with `async_zip` and seals every 64 KiB chunk with
//!   ChaCha20-Poly1305 (`[u32 len][u32 kind][nonce 12][ciphertext+tag 16]`).
//!   The receiver decrypts and unzips the stream on the fly.

use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use async_zip::base::read::stream::ZipFileReader;
use async_zip::base::write::ZipFileWriter;
use async_zip::{Compression, DeflateOption, ZipEntryBuilder, ZipString};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::compat::{FuturesAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use tokio_util::sync::CancellationToken;

use crate::crypto::{blake3_file, SessionKey, SessionKeyPair};
use crate::sendfile::send_file_range;
use crate::wire::{self, FrameKind, DIR_CLIENT_TO_SERVER, DIR_SERVER_TO_CLIENT};

pub const DEFAULT_TCP_PORT: u16 = 9000;
pub const CHUNK_SIZE: usize = 64 * 1024;
pub const SMALL_FILE_LIMIT: u64 = 5 * 1024 * 1024;
pub const LARGE_FILE_THRESHOLD: u64 = 20 * 1024 * 1024;
pub const LARGE_FILES_MAX_COUNT: usize = 3;
pub const BATCH_MIN_FILES: usize = 5;

pub const PROTOCOL_PARAM: &str = "shubgo_v1";

/// Maximum bytes sent in a single raw `DataRaw` frame.
const RAW_FRAME_LIMIT: u64 = 8 * 1024 * 1024;
const SOCKET_BUFFER: usize = 4 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

// ---------------------------------------------------------------------------
// Public data types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SendFile {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub blake3: [u8; 32],
}

#[derive(Debug, Clone)]
pub enum SendMode {
    /// Render the ZIP archive on the fly and seal it chunk-by-chunk.
    EncryptedZipStream { archive_name: String },
    /// Parallel raw streams with `sendfile` and BLAKE3 resume.
    Direct,
}

pub struct FastSendSession {
    pub session_id: String,
    pub token: String,
    /// Folder under `download_dir` on the receiver side.
    pub folder: String,
    pub mode: SendMode,
    pub files: Vec<SendFile>,
    pub keypair: SessionKeyPair,
}

#[derive(Debug, Clone)]
pub enum FastEvent {
    Progress {
        bytes_done: u64,
        bytes_total: u64,
        file_name: Option<String>,
    },
    Completed {
        total_bytes: u64,
    },
    Failed {
        message: String,
    },
}

pub type FastEventCb = Arc<dyn Fn(FastEvent) + Send + Sync>;

#[derive(Clone)]
pub struct ReceiveConfig {
    pub host: String,
    pub port: u16,
    pub token: String,
    /// Sender's X25519 public key from the QR code (verified against SERVER_HELLO).
    pub server_public_key: Option<[u8; 32]>,
    pub download_dir: PathBuf,
    pub events: FastEventCb,
}

#[derive(Debug, Clone)]
pub struct ReceivedFileInfo {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct ReceiveOutcome {
    pub session_id: String,
    pub folder: PathBuf,
    pub files: Vec<ReceivedFileInfo>,
}

// ---------------------------------------------------------------------------
// Control messages (JSON, sealed inside Control frames)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFile {
    pub name: String,
    pub size: u64,
    pub blake3: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeOffset {
    pub file: usize,
    pub offset: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlMsg {
    Manifest {
        mode: String,
        session_id: String,
        folder: String,
        archive_name: Option<String>,
        total_bytes: u64,
        files: Vec<ManifestFile>,
    },
    Start {
        resume: Vec<ResumeOffset>,
    },
    ResumeOk {
        offsets: Vec<ResumeOffset>,
    },
    Error {
        message: String,
    },
}

// ---------------------------------------------------------------------------
// Server (sender side)
// ---------------------------------------------------------------------------

struct SendShared {
    session: Arc<FastSendSession>,
    events: FastEventCb,
    bytes_done: AtomicU64,
    bytes_total: AtomicU64,
    expected_streams: AtomicU16,
    finished_streams: AtomicU16,
    completed_emitted: AtomicBool,
    last_emit: Mutex<Instant>,
}

impl SendShared {
    fn new(session: Arc<FastSendSession>, events: FastEventCb) -> Self {
        let total: u64 = session.files.iter().map(|f| f.size).sum();
        Self {
            session,
            events,
            bytes_done: AtomicU64::new(0),
            bytes_total: AtomicU64::new(total),
            expected_streams: AtomicU16::new(0),
            finished_streams: AtomicU16::new(0),
            completed_emitted: AtomicBool::new(false),
            last_emit: Mutex::new(Instant::now() - PROGRESS_INTERVAL),
        }
    }

    fn add_progress(&self, amount: u64, file_name: Option<&str>) {
        if amount == 0 {
            return;
        }
        let done = self.bytes_done.fetch_add(amount, Ordering::Relaxed) + amount;
        let total = self.bytes_total.load(Ordering::Relaxed);
        let should_emit = {
            let mut last = self.last_emit.lock().unwrap();
            if last.elapsed() >= PROGRESS_INTERVAL || done >= total {
                *last = Instant::now();
                true
            } else {
                false
            }
        };
        if should_emit {
            (self.events)(FastEvent::Progress {
                bytes_done: done.min(total),
                bytes_total: total,
                file_name: file_name.map(str::to_string),
            });
        }
    }

    fn stream_finished(&self) {
        let finished = self.finished_streams.fetch_add(1, Ordering::SeqCst) + 1;
        let expected = self.expected_streams.load(Ordering::SeqCst);
        if expected > 0 && finished >= expected {
            self.emit_completed();
        }
    }

    fn emit_completed(&self) {
        if !self.completed_emitted.swap(true, Ordering::SeqCst) {
            let total = self.bytes_total.load(Ordering::Relaxed);
            (self.events)(FastEvent::Completed { total_bytes: total });
        }
    }
}

pub struct FastServer {
    listener: TcpListener,
    shutdown: CancellationToken,
}

impl FastServer {
    pub async fn bind(port: u16) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", port)).await?;
        Ok(Self {
            listener,
            shutdown: CancellationToken::new(),
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// Accept loop. Each accepted connection performs the handshake and is
    /// served according to the session mode.
    pub async fn run(self, session: Arc<FastSendSession>, events: FastEventCb) {
        let shared = Arc::new(SendShared::new(session, events));
        loop {
            tokio::select! {
                _ = self.shutdown.cancelled() => break,
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, remote)) => {
                        let shared = Arc::clone(&shared);
                        let cancel = self.shutdown.clone();
                        tokio::spawn(async move {
                            if let Err(err) = handle_connection(stream, shared, cancel.clone()).await {
                                log::debug!("shubgo_fast: connection {remote} ended: {err:#}");
                            }
                        });
                    }
                    Err(err) => {
                        log::warn!("shubgo_fast: accept failed: {err}");
                        break;
                    }
                }
            }
        }
    }
}

fn configure_socket(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    let sock = socket2::SockRef::from(stream);
    let _ = sock.set_recv_buffer_size(SOCKET_BUFFER);
    let _ = sock.set_send_buffer_size(SOCKET_BUFFER);
}

async fn handle_connection(
    mut stream: TcpStream,
    shared: Arc<SendShared>,
    cancel: CancellationToken,
) -> anyhow::Result<()> {
    configure_socket(&stream);

    let hello = wire::read_hello(&mut stream).await.context("reading HELLO")?;
    if !constant_time_eq(hello.token.as_bytes(), shared.session.token.as_bytes()) {
        log::debug!("shubgo_fast: rejected connection with a wrong token");
        return Ok(());
    }
    let key = shared.session.keypair.derive_key(&hello.client_pub);
    wire::write_server_hello(&mut stream, &shared.session.keypair.public_key())
        .await
        .context("writing SERVER_HELLO")?;

    let mut server_counter: u64 = 0;

    // 1. Manifest (sealed Control frame).
    let (mode_str, archive_name, files_json) = match &shared.session.mode {
        SendMode::Direct => (
            "direct",
            None,
            shared
                .session
                .files
                .iter()
                .map(|f| ManifestFile {
                    name: f.name.clone(),
                    size: f.size,
                    blake3: hex32(&f.blake3),
                })
                .collect::<Vec<_>>(),
        ),
        SendMode::EncryptedZipStream { archive_name } => (
            "zip",
            Some(archive_name.clone()),
            shared
                .session
                .files
                .iter()
                .map(|f| ManifestFile {
                    name: f.name.clone(),
                    size: f.size,
                    blake3: hex32(&f.blake3),
                })
                .collect::<Vec<_>>(),
        ),
    };
    let manifest = ControlMsg::Manifest {
        mode: mode_str.to_string(),
        session_id: shared.session.session_id.clone(),
        folder: shared.session.folder.clone(),
        archive_name,
        total_bytes: shared.bytes_total.load(Ordering::Relaxed),
        files: files_json,
    };
    send_control(&mut stream, &key, DIR_SERVER_TO_CLIENT, &mut server_counter, &manifest).await?;

    // 2. Wait for Start (with optional resume offsets).
    let resume = loop {
        match recv_control(&mut stream, &key).await? {
            Some(ControlMsg::Start { resume }) => break resume,
            Some(ControlMsg::Error { message }) => bail!("receiver error: {message}"),
            Some(_) => continue,
            None => return Ok(()),
        }
    };

    match &shared.session.mode {
        SendMode::Direct => {
            serve_direct(&mut stream, &key, &shared, &hello, resume, &mut server_counter, &cancel)
                .await?;
        }
        SendMode::EncryptedZipStream { .. } => {
            serve_zip(&mut stream, &key, &shared, &mut server_counter, &cancel).await?;
        }
    }
    Ok(())
}

async fn serve_direct(
    stream: &mut TcpStream,
    key: &SessionKey,
    shared: &Arc<SendShared>,
    hello: &wire::Hello,
    resume: Vec<ResumeOffset>,
    server_counter: &mut u64,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    let files = &shared.session.files;
    let mut offsets = vec![0u64; files.len()];
    for item in &resume {
        if item.file < files.len() && item.offset <= files[item.file].size {
            offsets[item.file] = item.offset;
        }
    }

    let resume_ok = ControlMsg::ResumeOk {
        offsets: offsets
            .iter()
            .enumerate()
            .map(|(file, offset)| ResumeOffset { file, offset: *offset })
            .collect(),
    };
    send_control(stream, key, DIR_SERVER_TO_CLIENT, server_counter, &resume_ok).await?;

    // Account for already-received bytes so progress starts where the resume left off.
    let resumed: u64 = offsets.iter().sum();
    shared.add_progress(resumed, None);

    let stream_count = hello.stream_count.max(1) as u64;
    let stream_index = hello.stream_index as u64;
    shared.expected_streams.store(stream_count as u16, Ordering::SeqCst);

    for (file_index, file) in files.iter().enumerate() {
        let remaining = file.size - offsets[file_index];
        if remaining == 0 {
            continue;
        }
        let base = remaining / stream_count;
        let extra = remaining % stream_count;
        let len = base + u64::from(stream_index < extra);
        if len == 0 {
            continue;
        }
        let start = offsets[file_index] + stream_index * base + stream_index.min(extra);

        let mut offset = start;
        let mut left = len;
        let handle = std::fs::File::open(&file.path)
            .with_context(|| format!("opening {}", file.path.display()))?;
        while left > 0 {
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                res = send_range(stream, &handle, &mut offset, left) => res?,
            }
            let chunk = left.min(RAW_FRAME_LIMIT);
            left -= chunk;
            shared.add_progress(chunk, Some(&file.name));
        }
    }

    write_end(stream).await?;
    shared.stream_finished();
    Ok(())
}

/// Writes a `DataRaw` frame header and then pushes `left.min(RAW_FRAME_LIMIT)`
/// bytes of `handle` starting at `offset` through `sendfile(2)`.
async fn send_range(
    stream: &mut TcpStream,
    handle: &std::fs::File,
    offset: &mut u64,
    left: u64,
) -> anyhow::Result<()> {
    let chunk = left.min(RAW_FRAME_LIMIT);
    let header = wire::encode_header(chunk as u32, FrameKind::DataRaw);
    stream.write_all(&header).await?;

    let mut sent = 0u64;
    // `send_file_range` works on a shared reference to the socket; re-borrow
    // the mutable stream for it.
    let socket: &TcpStream = stream;
    while sent < chunk {
        let n = send_file_range(socket, handle, offset, chunk - sent).await?;
        if n == 0 {
            bail!("sendfile returned 0 bytes before the range was complete");
        }
        sent += n;
    }
    Ok(())
}

async fn serve_zip(
    stream: &mut TcpStream,
    key: &SessionKey,
    shared: &Arc<SendShared>,
    server_counter: &mut u64,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    shared.expected_streams.store(1, Ordering::SeqCst);

    let (zip_writer, mut zip_reader) = tokio::io::duplex(512 * 1024);
    let files = shared.session.files.clone();
    let progress = Arc::clone(shared);
    let writer_task = tokio::spawn(async move { write_zip_stream(zip_writer, &files, &progress).await });

    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                writer_task.abort();
                return Ok(());
            }
            read = read_up_to(&mut zip_reader, &mut buf) => {
                let n = read?;
                if n == 0 {
                    break;
                }
                wire::write_sealed_frame(
                    stream,
                    key,
                    DIR_SERVER_TO_CLIENT,
                    *server_counter,
                    FrameKind::ZipSealed,
                    &buf[..n],
                )
                .await?;
                *server_counter += 1;
            }
        }
    }

    let result = writer_task.await.context("zip writer task panicked")?;
    drop(zip_reader);
    result?;

    write_end(stream).await?;
    shared.stream_finished();
    shared.emit_completed();
    Ok(())
}

async fn write_zip_stream(
    writer: tokio::io::DuplexStream,
    files: &[SendFile],
    shared: &Arc<SendShared>,
) -> anyhow::Result<()> {
    let mut zip = ZipFileWriter::new(writer.compat_write());
    let mut buf = vec![0u8; CHUNK_SIZE];

    for file in files {
        let compression = compression_for(&file.name);
        let entry_name: ZipString = sanitize_file_name(&file.name).into();
        let mut builder = ZipEntryBuilder::new(entry_name, compression);

        match compression {
            Compression::Stored => {
                // Streaming reader (no seek) cannot read Stored entries that
                // use data descriptors, so Stored entries are written whole
                // with a valid local header. These are small files by design.
                let data = tokio::fs::read(&file.path)
                    .await
                    .with_context(|| format!("reading {}", file.path.display()))?;
                zip.write_entry_whole(builder, &data)
                    .await
                    .with_context(|| format!("writing stored zip entry {}", file.name))?;
                shared.add_progress(data.len() as u64, Some(&file.name));
            }
            _ => {
                // Level 1 ("fast") keeps the pipeline bound by the network
                // rather than by the deflater.
                builder = builder.deflate_option(DeflateOption::Other(1));
                let mut entry = zip
                    .write_entry_stream(builder)
                    .await
                    .with_context(|| format!("starting zip entry {}", file.name))?;
                let mut source = tokio::fs::File::open(&file.path)
                    .await
                    .with_context(|| format!("opening {}", file.path.display()))?;
                loop {
                    let n = source.read(&mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    futures::AsyncWriteExt::write_all(&mut entry, &buf[..n]).await?;
                    shared.add_progress(n as u64, Some(&file.name));
                }
                entry.close().await?;
            }
        }
    }

    let compat = zip.close().await?;
    drop(compat);
    Ok(())
}

// ---------------------------------------------------------------------------
// Client (receiver side)
// ---------------------------------------------------------------------------

struct Handshaken {
    stream: TcpStream,
    key: SessionKey,
}

async fn connect_and_handshake(
    host: &str,
    port: u16,
    token: &str,
    stream_index: u16,
    stream_count: u16,
    expected_server_pub: Option<&[u8; 32]>,
    cancel: &CancellationToken,
) -> anyhow::Result<Handshaken> {
    let addr = format!("{host}:{port}");
    let stream = tokio::select! {
        _ = cancel.cancelled() => bail!("cancelled"),
        res = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr)) => {
            res.map_err(|_| anyhow!("connection to {addr} timed out"))?
                .with_context(|| format!("connecting to {addr}"))?
        }
    };
    configure_socket(&stream);

    let keypair = SessionKeyPair::generate();
    let client_pub = keypair.public_key();
    let mut stream = stream;
    wire::write_hello(&mut stream, token, stream_index, stream_count, &client_pub).await?;
    let server_pub = wire::read_server_hello(&mut stream).await?;
    if let Some(expected) = expected_server_pub {
        if !constant_time_eq(expected, &server_pub) {
            bail!("sender public key does not match the QR code");
        }
    }
    let key = keypair.derive_key(&server_pub);
    Ok(Handshaken { stream, key })
}

/// Receives files announced by a ShubGO smart-link sender.
pub async fn receive(cfg: ReceiveConfig, cancel: CancellationToken) -> anyhow::Result<ReceiveOutcome> {
    // The first connection only fetches the manifest.
    let Handshaken {
        mut stream,
        key,
    } = connect_and_handshake(
        &cfg.host,
        cfg.port,
        &cfg.token,
        0,
        1,
        cfg.server_public_key.as_ref(),
        &cancel,
    )
    .await?;

    let manifest = loop {
        match recv_control(&mut stream, &key).await? {
            Some(ControlMsg::Manifest {
                mode,
                session_id,
                folder,
                archive_name: _,
                total_bytes,
                files,
            }) => {
                break ManifestInfo {
                    mode,
                    session_id,
                    folder,
                    total_bytes,
                    files,
                }
            }
            Some(ControlMsg::Error { message }) => bail!("sender error: {message}"),
            Some(_) => continue,
            None => bail!("sender closed the connection before the manifest"),
        }
    };

    let dest_dir = cfg.download_dir.join(sanitize_folder_name(&manifest.folder));
    tokio::fs::create_dir_all(&dest_dir).await?;

    if manifest.mode == "zip" {
        receive_zip(cfg, stream, key, manifest, dest_dir, cancel).await
    } else {
        drop(stream);
        receive_direct(cfg, manifest, dest_dir, cancel).await
    }
}

struct ManifestInfo {
    mode: String,
    session_id: String,
    folder: String,
    total_bytes: u64,
    files: Vec<ManifestFile>,
}

async fn receive_zip(
    cfg: ReceiveConfig,
    mut stream: TcpStream,
    key: SessionKey,
    manifest: ManifestInfo,
    dest_dir: PathBuf,
    _cancel: CancellationToken,
) -> anyhow::Result<ReceiveOutcome> {
    let mut client_counter: u64 = 0;
    send_control(
        &mut stream,
        &key,
        DIR_CLIENT_TO_SERVER,
        &mut client_counter,
        &ControlMsg::Start { resume: vec![] },
    )
    .await?;

    let (mut plain_w, plain_r) = tokio::io::duplex(1024 * 1024);

    // Network task: TCP frames -> decrypt -> plaintext pipe.
    let network_task = tokio::spawn(async move {
        loop {
            let frame = match wire::read_frame(&mut stream).await? {
                Some(frame) => frame,
                None => break,
            };
            match frame.kind {
                FrameKind::ZipSealed => {
                    let plaintext = wire::open_sealed_frame(&key, &frame).map_err(|e| anyhow!(e))?;
                    plain_w.write_all(&plaintext).await?;
                }
                FrameKind::Control => {
                    if let Ok(ControlMsg::Error { message }) =
                        serde_json::from_slice::<ControlMsg>(&wire::open_sealed_frame(&key, &frame).unwrap_or_default())
                    {
                        bail!("sender error: {message}");
                    }
                }
                FrameKind::End => break,
                other => bail!("unexpected frame kind in zip stream: {other:?}"),
            }
        }
        drop(plain_w);
        Ok::<(), anyhow::Error>(())
    });

    let mut zip = ZipFileReader::with_tokio(tokio::io::BufReader::new(plain_r));
    let mut files = Vec::new();
    let mut done = 0u64;
    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
    let mut buf = vec![0u8; CHUNK_SIZE];

    loop {
        let mut entry = match zip.next_with_entry().await? {
            Some(entry) => entry,
            None => break,
        };
        let (name, safe_name) = {
            let meta = entry.reader().entry();
            let raw = meta
                .filename()
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|_| String::from_utf8_lossy(meta.filename().as_bytes()).into_owned());
            let safe = sanitize_file_name(&raw);
            (raw, safe)
        };
        let _ = name;
        let dest = dest_dir.join(&safe_name);
        let mut out = tokio::fs::File::create(&dest).await?;
        let mut size = 0u64;
        {
            let mut reader = entry.reader_mut().compat();
            loop {
                let n = reader.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).await?;
                size += n as u64;
                done += n as u64;
                if last_emit.elapsed() >= PROGRESS_INTERVAL {
                    last_emit = Instant::now();
                    (cfg.events)(FastEvent::Progress {
                        bytes_done: done.min(manifest.total_bytes),
                        bytes_total: manifest.total_bytes,
                        file_name: Some(safe_name.clone()),
                    });
                }
            }
        }
        out.flush().await?;
        zip = entry.done().await?;
        files.push(ReceivedFileInfo {
            name: safe_name,
            path: dest,
            size,
        });
    }

    let net_result = network_task.await.context("network task panicked")?;
    net_result?;

    (cfg.events)(FastEvent::Progress {
        bytes_done: manifest.total_bytes,
        bytes_total: manifest.total_bytes,
        file_name: None,
    });
    (cfg.events)(FastEvent::Completed {
        total_bytes: manifest.total_bytes,
    });

    Ok(ReceiveOutcome {
        session_id: manifest.session_id,
        folder: dest_dir,
        files,
    })
}

fn choose_streams(total_remaining: u64) -> u16 {
    if total_remaining > 512 * 1024 * 1024 {
        8
    } else if total_remaining > 64 * 1024 * 1024 {
        6
    } else {
        4
    }
}

async fn receive_direct(
    cfg: ReceiveConfig,
    manifest: ManifestInfo,
    dest_dir: PathBuf,
    cancel: CancellationToken,
) -> anyhow::Result<ReceiveOutcome> {
    let total_bytes = manifest.total_bytes;

    // Resume offsets: reuse the length of an existing partial file.
    let mut paths = Vec::with_capacity(manifest.files.len());
    let mut offsets = vec![0u64; manifest.files.len()];
    for (i, file) in manifest.files.iter().enumerate() {
        let dest = dest_dir.join(sanitize_file_name(&file.name));
        if let Ok(meta) = tokio::fs::metadata(&dest).await {
            let len = meta.len();
            if len > 0 && len <= file.size {
                offsets[i] = len;
            }
        }
        paths.push(dest);
    }

    let resumed: u64 = offsets.iter().sum();
    let total_remaining: u64 = manifest
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| f.size - offsets[i])
        .sum();

    let done_counter = Arc::new(AtomicU64::new(resumed));
    let last_emit = Arc::new(Mutex::new(Instant::now() - PROGRESS_INTERVAL));

    let resume_list: Vec<ResumeOffset> = offsets
        .iter()
        .enumerate()
        .map(|(file, offset)| ResumeOffset { file, offset: *offset })
        .collect();

    if total_remaining > 0 {
        let stream_count = choose_streams(total_remaining);
        let mut handles = Vec::new();
        for stream_index in 0..stream_count {
            let host = cfg.host.clone();
            let port = cfg.port;
            let token = cfg.token.clone();
            let server_pub = cfg.server_public_key;
            let resume = resume_list.clone();
            let files = manifest.files.clone();
            let dest_dir = dest_dir.clone();
            let events = cfg.events.clone();
            let done_counter = Arc::clone(&done_counter);
            let last_emit = Arc::clone(&last_emit);
            let cancel = cancel.clone();
            handles.push(tokio::spawn(async move {
                let result = direct_worker(
                    stream_index,
                    stream_count,
                    &host,
                    port,
                    &token,
                    server_pub.as_ref(),
                    resume,
                    files,
                    dest_dir,
                    total_bytes,
                    events,
                    done_counter,
                    last_emit,
                    &cancel,
                )
                .await;
                if let Err(err) = &result {
                    // Best effort: report the failure, the main task will surface it.
                    log::warn!("shubgo_fast: stream {stream_index} failed: {err:#}");
                }
                result
            }));
        }

        let mut first_error: Option<anyhow::Error> = None;
        for handle in handles {
            match handle.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                    cancel.cancel();
                }
                Err(join) => {
                    if first_error.is_none() {
                        first_error = Some(anyhow!("worker task panicked: {join}"));
                    }
                    cancel.cancel();
                }
            }
        }
        if let Some(err) = first_error {
            return Err(err);
        }
    }

    // Integrity: BLAKE3 of every complete file must match the manifest.
    let mut files = Vec::with_capacity(manifest.files.len());
    for (i, file) in manifest.files.iter().enumerate() {
        let path = paths[i].clone();
        let expected = file.blake3.clone();
        let path_clone = path.clone();
        let actual_hex = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
            let digest = blake3_file(&path_clone)?;
            Ok(hex32(&digest))
        })
        .await
        .context("hash task panicked")??;
        if !actual_hex.eq_ignore_ascii_case(&expected) {
            return Err(anyhow!(
                "BLAKE3 mismatch for {} (expected {expected}, got {actual_hex})",
                file.name
            ));
        }
        files.push(ReceivedFileInfo {
            name: file.name.clone(),
            path,
            size: file.size,
        });
    }

    (cfg.events)(FastEvent::Progress {
        bytes_done: total_bytes,
        bytes_total: total_bytes,
        file_name: None,
    });
    (cfg.events)(FastEvent::Completed {
        total_bytes,
    });

    Ok(ReceiveOutcome {
        session_id: manifest.session_id,
        folder: dest_dir,
        files,
    })
}

#[allow(clippy::too_many_arguments)]
async fn direct_worker(
    stream_index: u16,
    stream_count: u16,
    host: &str,
    port: u16,
    token: &str,
    server_pub: Option<&[u8; 32]>,
    resume: Vec<ResumeOffset>,
    files: Vec<ManifestFile>,
    dest_dir: PathBuf,
    total_bytes: u64,
    events: FastEventCb,
    done_counter: Arc<AtomicU64>,
    last_emit: Arc<Mutex<Instant>>,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    let Handshaken {
        mut stream,
        key,
    } = connect_and_handshake(host, port, token, stream_index, stream_count, server_pub, cancel)
        .await?;

    // Every connection first receives the manifest frame; skip it.
    loop {
        match recv_control(&mut stream, &key).await? {
            Some(ControlMsg::Manifest { .. }) => break,
            Some(ControlMsg::Error { message }) => bail!("sender error: {message}"),
            Some(_) => continue,
            None => bail!("sender closed the connection before the manifest"),
        }
    }

    let mut client_counter: u64 = 0;
    send_control(
        &mut stream,
        &key,
        DIR_CLIENT_TO_SERVER,
        &mut client_counter,
        &ControlMsg::Start { resume },
    )
    .await?;

    let offsets: Vec<u64> = loop {
        match recv_control(&mut stream, &key).await? {
            Some(ControlMsg::ResumeOk { offsets }) => {
                let mut accepted = vec![0u64; files.len()];
                for item in offsets {
                    if item.file < accepted.len() {
                        accepted[item.file] = item.offset;
                    }
                }
                break accepted;
            }
            Some(ControlMsg::Error { message }) => bail!("sender error: {message}"),
            Some(_) => continue,
            None => bail!("sender closed the connection before RESUME_OK"),
        }
    };

    let n = u64::from(stream_count.max(1));
    let s = u64::from(stream_index);
    let mut buf = vec![0u8; 256 * 1024];

    for (file_index, file) in files.iter().enumerate() {
        let resume_offset = offsets.get(file_index).copied().unwrap_or(0).min(file.size);
        let remaining = file.size - resume_offset;
        let base = remaining / n;
        let extra = remaining % n;
        let len = base + u64::from(s < extra);
        if len == 0 {
            continue;
        }
        let start = resume_offset + s * base + s.min(extra);

        let path = dest_dir.join(sanitize_file_name(&file.name));
        let mut out = tokio::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(&path)
            .await
            .with_context(|| format!("opening {} for writing", path.display()))?;
        out.seek(SeekFrom::Start(start)).await?;

        let mut left = len;
        while left > 0 {
            let (kind, frame_len) = read_frame_header(&mut stream).await?;
            if kind != FrameKind::DataRaw {
                bail!("expected a DataRaw frame, got {kind:?}");
            }
            let frame_len = frame_len as u64;
            if frame_len > left {
                bail!("sender pushed more bytes than negotiated");
            }
            let mut frame_left = frame_len;
            while frame_left > 0 {
                let want = frame_left.min(buf.len() as u64) as usize;
                stream.read_exact(&mut buf[..want]).await?;
                out.write_all(&buf[..want]).await?;
                frame_left -= want as u64;
                left -= want as u64;
                let done = done_counter.fetch_add(want as u64, Ordering::Relaxed) + want as u64;
                let mut last = last_emit.lock().unwrap();
                if last.elapsed() >= PROGRESS_INTERVAL {
                    *last = Instant::now();
                    drop(last);
                    (events)(FastEvent::Progress {
                        bytes_done: done.min(total_bytes),
                        bytes_total: total_bytes,
                        file_name: Some(file.name.clone()),
                    });
                }
            }
        }
        out.flush().await?;
    }

    let (kind, _) = read_frame_header(&mut stream).await?;
    if kind != FrameKind::End {
        bail!("expected an End frame, got {kind:?}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Frame helpers
// ---------------------------------------------------------------------------

async fn send_control(
    stream: &mut TcpStream,
    key: &SessionKey,
    direction: u8,
    counter: &mut u64,
    msg: &ControlMsg,
) -> anyhow::Result<()> {
    let json = serde_json::to_vec(msg)?;
    wire::write_sealed_frame(stream, key, direction, *counter, FrameKind::Control, &json).await?;
    *counter += 1;
    Ok(())
}

async fn recv_control(stream: &mut TcpStream, key: &SessionKey) -> anyhow::Result<Option<ControlMsg>> {
    let Some(frame) = wire::read_frame(stream).await? else {
        return Ok(None);
    };
    match frame.kind {
        FrameKind::Control => {
            let plaintext = wire::open_sealed_frame(key, &frame).map_err(|e| anyhow!(e))?;
            let msg: ControlMsg = serde_json::from_slice(&plaintext)
                .with_context(|| "invalid control message JSON")?;
            Ok(Some(msg))
        }
        FrameKind::End => Ok(None),
        other => bail!("unexpected frame kind {other:?} while waiting for a control message"),
    }
}

async fn write_end(stream: &mut TcpStream) -> anyhow::Result<()> {
    wire::write_frame(stream, FrameKind::End, &[]).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_frame_header(stream: &mut TcpStream) -> anyhow::Result<(FrameKind, u32)> {
    let mut header = [0u8; 8];
    stream.read_exact(&mut header).await?;
    let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let raw_kind = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
    let kind = FrameKind::from_u32(raw_kind)
        .ok_or_else(|| anyhow!("unknown frame kind {raw_kind}"))?;
    if len as usize > wire::MAX_FRAME_LEN {
        bail!("incoming frame exceeds the size limit");
    }
    Ok((kind, len))
}

async fn read_up_to<R: AsyncReadExt + Unpin>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn hex32(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Chooses Stored for formats that are already compressed, Deflate level 1 otherwise.
pub fn compression_for(name: &str) -> Compression {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "avif" | "heic" | "heif" | "mp4" | "mkv"
        | "webm" | "mov" | "avi" | "mp3" | "m4a" | "aac" | "ogg" | "opus" | "flac"
        | "zip" | "gz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "apk" | "docx" | "xlsx"
        | "pptx" => Compression::Stored,
        _ => Compression::Deflate,
    }
}

/// Keeps only a safe single-level file name (no path separators, no `..`).
pub fn sanitize_file_name(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim();
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\0' | '\r' | '\n' => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').trim();
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned.to_string()
    }
}

pub fn sanitize_folder_name(name: &str) -> String {
    let cleaned = sanitize_file_name(name);
    if cleaned == "file" && name != "file" {
        "ShubGO".to_string()
    } else {
        cleaned
    }
}

/// Computes BLAKE3 of a file without blocking the async executor.
pub async fn hash_file(path: PathBuf) -> std::io::Result<[u8; 32]> {
    tokio::task::spawn_blocking(move || blake3_file(&path))
        .await
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?
}


