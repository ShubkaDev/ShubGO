//! ShubGO protocol #3 ("ShubGO Web").
//!
//! A browser that opens the smart QR link gets an Axum SPA (`include_str!`)
//! with the transfer manifest, per-file downloads (HTTP Range / 206), a
//! streaming "download all as ZIP" built on the fly via `async_zip`,
//! `POST /upload` for sending files from a PC/iPhone to the phone and a
//! `/ws` WebSocket for live sender progress.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context as _;
use async_zip::base::write::ZipFileWriter;
use async_zip::{Compression, DeflateOption, ZipEntryBuilder};
use axum::body::Body;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::{AsyncWriteExt as _, StreamExt as _};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_util::compat::TokioAsyncWriteCompatExt;
use tokio_util::io::ReaderStream;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_WEB_PORT: u16 = 8080;
const ZIP_COPY_BUFFER: usize = 64 * 1024;
const ZIP_PIPE_BUFFER: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebFileEntry {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub mime: String,
    #[serde(skip_serializing)]
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebTransfer {
    pub token: String,
    pub session_name: String,
    pub files: Vec<WebFileEntry>,
    /// Directory where browser uploads (`POST /upload`) are stored.
    #[serde(default)]
    pub upload_dir: Option<String>,
}

/// Events pushed from the sender core to WebSocket clients (`/ws`).
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WebEvent {
    Progress {
        session_id: String,
        file_name: Option<String>,
        bytes_done: u64,
        bytes_total: u64,
        speed_bps: u64,
    },
    Uploaded {
        name: String,
        size: u64,
    },
}

#[derive(Serialize)]
struct Manifest {
    session_name: String,
    files: Vec<WebFileEntry>,
    zip_available: bool,
    uploads_enabled: bool,
}

struct WebState {
    transfer: WebTransfer,
    upload_dir: std::path::PathBuf,
    event_tx: broadcast::Sender<WebEvent>,
}

pub struct WebServer {
    listener: TcpListener,
    state: Arc<WebState>,
    shutdown: CancellationToken,
}

impl WebServer {
    pub async fn bind(port: u16, transfer: WebTransfer) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", port)).await?;
        let upload_dir = transfer
            .upload_dir
            .clone()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("shubgo-web-uploads"));
        let (event_tx, _) = broadcast::channel(256);
        Ok(Self {
            listener,
            state: Arc::new(WebState {
                transfer,
                upload_dir,
                event_tx,
            }),
            shutdown: CancellationToken::new(),
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// Broadcast channel for live progress / upload notifications to `/ws`.
    pub fn event_sender(&self) -> broadcast::Sender<WebEvent> {
        self.state.event_tx.clone()
    }

    pub async fn run(self) {
        let app = router(self.state);
        let _ = axum::serve(self.listener, app)
            .with_graceful_shutdown(self.shutdown.cancelled_owned())
            .await;
    }
}

fn router(state: Arc<WebState>) -> Router {
    let token = state.transfer.token.clone();
    let prefix = format!("/s/{token}");
    Router::new()
        .route(&prefix, get(index))
        .route(&format!("{prefix}/"), get(index))
        .route(&format!("{prefix}/api/manifest"), get(manifest))
        .route(&format!("{prefix}/f/{{id}}"), get(download_file))
        .route(&format!("{prefix}/all.zip"), get(download_zip))
        .route(&format!("{prefix}/download-all.zip"), get(download_zip))
        .route(&format!("{prefix}/ws"), get(ws_handler))
        .route(&format!("{prefix}/upload"), post(upload))
        .route("/ws", get(ws_handler))
        .route("/upload", post(upload))
        .with_state(state)
}

async fn index() -> Html<&'static str> {
    Html(include_str!("static/index.html"))
}

async fn manifest(State(state): State<Arc<WebState>>) -> Json<Manifest> {
    let transfer = &state.transfer;
    Json(Manifest {
        session_name: transfer.session_name.clone(),
        files: transfer.files.clone(),
        zip_available: !transfer.files.is_empty(),
        uploads_enabled: true,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ByteRange {
    start: u64,
    end: u64,
}

/// Parses a single `Range: bytes=...` header against a file of `size` bytes.
fn parse_range(value: &str, size: u64) -> Option<ByteRange> {
    let spec = value.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    if first.is_empty() || size == 0 {
        return None;
    }
    let (start_s, end_s) = first.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = size.saturating_sub(suffix);
        Some(ByteRange {
            start,
            end: size - 1,
        })
    } else {
        let start: u64 = start_s.trim().parse().ok()?;
        if start >= size {
            return None;
        }
        let end = if end_s.trim().is_empty() {
            size - 1
        } else {
            let e: u64 = end_s.trim().parse().ok()?;
            e.min(size - 1)
        };
        if end < start {
            return None;
        }
        Some(ByteRange { start, end })
    }
}

async fn download_file(
    State(state): State<Arc<WebState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(entry) = state.transfer.files.iter().find(|f| f.id == id) else {
        return (StatusCode::NOT_FOUND, "file not found").into_response();
    };

    let total = match tokio::fs::metadata(&entry.path).await {
        Ok(meta) if meta.is_file() => meta.len(),
        _ => {
            log::debug!("shubgo_web: cannot open {}", entry.path);
            return (StatusCode::NOT_FOUND, "file is no longer available").into_response();
        }
    };
    let disposition = format!(
        "attachment; filename*=UTF-8''{}",
        urlencode(&entry.name)
    );

    let range_header = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok());
    let parsed = range_header.map(|v| parse_range(v, total));

    if let Some(None) = parsed {
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_RANGE, format!("bytes */{total}"))
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::RANGE_NOT_SATISFIABLE.into_response());
    }

    let mut file = match tokio::fs::File::open(&entry.path).await {
        Ok(f) => f,
        Err(err) => {
            log::debug!("shubgo_web: cannot open {}: {err}", entry.path);
            return (StatusCode::NOT_FOUND, "file is no longer available").into_response();
        }
    };

    if let Some(Some(range)) = parsed {
        let len = range.end - range.start + 1;
        if let Err(err) = file.seek(std::io::SeekFrom::Start(range.start)).await {
            log::debug!("shubgo_web: seek failed: {err}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let stream = ReaderStream::new(file.take(len));
        return Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, &entry.mime)
            .header(header::CONTENT_LENGTH, len.to_string())
            .header(
                header::CONTENT_RANGE,
                format!("bytes {}-{}/{}", range.start, range.end, total),
            )
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_DISPOSITION, disposition)
            .body(Body::from_stream(stream))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let stream = ReaderStream::new(file);
    Response::builder()
        .header(header::CONTENT_TYPE, &entry.mime)
        .header(header::CONTENT_LENGTH, total.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_DISPOSITION, disposition)
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Streams a standard ZIP archive built on the fly (`async_zip`) so the
/// browser OPFS cache receives a chunked `GET /download-all.zip` response
/// without buffering the archive in RAM or on disk.
async fn download_zip(State(state): State<Arc<WebState>>) -> Response {
    let files = state.transfer.files.clone();
    if files.is_empty() {
        return (StatusCode::NOT_FOUND, "no files").into_response();
    }

    let (writer, reader) = tokio::io::duplex(ZIP_PIPE_BUFFER);
    let archive_name = format!("ShubGO_Archive_{}.zip", yyyymmdd_today());
    tokio::spawn(async move {
        if let Err(err) = write_zip_stream(writer, files).await {
            log::debug!("shubgo_web: zip stream aborted: {err:#}");
        }
    });

    let stream = ReaderStream::with_capacity(reader, ZIP_COPY_BUFFER);
    Response::builder()
        .header(header::CONTENT_TYPE, "application/zip")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{archive_name}\""),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn write_zip_stream(
    writer: tokio::io::DuplexStream,
    files: Vec<WebFileEntry>,
) -> anyhow::Result<()> {
    let mut zip = ZipFileWriter::new(writer.compat_write());
    let mut used: HashSet<String> = HashSet::new();
    let mut buf = vec![0u8; ZIP_COPY_BUFFER];

    for entry in files {
        let mut source = match tokio::fs::File::open(&entry.path).await {
            Ok(file) => file,
            Err(err) => {
                log::debug!("shubgo_web: zip skips {}: {err}", entry.path);
                continue;
            }
        };
        let name = unique_entry_name(&entry.name, &mut used);
        let builder = ZipEntryBuilder::new(name.into(), Compression::Deflate)
            .deflate_option(DeflateOption::Other(1));
        let mut out = zip
            .write_entry_stream(builder)
            .await
            .with_context(|| format!("starting zip entry for {}", entry.path))?;
        loop {
            let n = source.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).await?;
        }
        out.close().await?;
    }

    zip.close().await?;
    Ok(())
}

fn unique_entry_name(base: &str, used: &mut HashSet<String>) -> String {
    let base = if base.trim().is_empty() { "file" } else { base };
    let base = base.replace(['/', '\\'], "_");
    if used.insert(base.clone()) {
        return base;
    }
    let (stem, ext) = match base.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (base.clone(), String::new()),
    };
    let mut n = 1usize;
    loop {
        let candidate = format!("{stem}_{n}{ext}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

/// Live progress WebSocket: first sends a `hello` snapshot, then streams
/// [`WebEvent`] JSON messages pushed by the sender core.
async fn ws_handler(ws: WebSocketUpgrade, State(state): State<Arc<WebState>>) -> Response {
    ws.on_upgrade(move |socket| ws_session(socket, state))
}

async fn ws_session(mut socket: WebSocket, state: Arc<WebState>) {
    let hello = serde_json::json!({
        "type": "hello",
        "session_name": state.transfer.session_name,
        "files": state.transfer.files,
        "uploads_enabled": true,
    });
    if socket
        .send(WsMessage::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    let mut rx = state.event_tx.subscribe();
    loop {
        tokio::select! {
            event = rx.recv() => match event {
                Ok(event) => {
                    let Ok(text) = serde_json::to_string(&event) else { continue };
                    if socket.send(WsMessage::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(WsMessage::Close(_))) | None => break,
                Some(Ok(WsMessage::Ping(data))) => {
                    let _ = socket.send(WsMessage::Pong(data)).await;
                }
                Some(Ok(_)) => {}
                Some(Err(_)) => break,
            }
        }
    }
}

/// `POST /upload?name=<file>` — streams the request body into the uploads
/// directory, so a PC or iPhone browser can push files to the phone.
async fn upload(
    State(state): State<Arc<WebState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let raw_name = query
        .get("name")
        .cloned()
        .or_else(|| {
            headers
                .get("x-file-name")
                .and_then(|v| v.to_str().ok())
                .map(percent_decode)
        })
        .unwrap_or_else(|| "upload.bin".to_string());
    let name = sanitize_file_name(&raw_name);

    if let Err(err) = tokio::fs::create_dir_all(&state.upload_dir).await {
        log::debug!("shubgo_web: cannot create upload dir: {err}");
        return (StatusCode::INTERNAL_SERVER_ERROR, "upload dir unavailable").into_response();
    }

    let (path, final_name) = unique_upload_path(&state.upload_dir, &name);
    let mut file = match tokio::fs::File::create(&path).await {
        Ok(f) => f,
        Err(err) => {
            log::debug!("shubgo_web: cannot create upload file: {err}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "cannot store upload").into_response();
        }
    };

    let mut stream = std::pin::pin!(body.into_data_stream());
    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(_) => {
                let _ = tokio::fs::remove_file(&path).await;
                return (StatusCode::BAD_REQUEST, "upload interrupted").into_response();
            }
        };
        if let Err(err) = file.write_all(&chunk).await {
            log::debug!("shubgo_web: upload write failed: {err}");
            drop(file);
            let _ = tokio::fs::remove_file(&path).await;
            return (StatusCode::INTERNAL_SERVER_ERROR, "cannot store upload").into_response();
        }
        total += chunk.len() as u64;
    }
    if let Err(err) = file.flush().await {
        log::debug!("shubgo_web: upload flush failed: {err}");
        return (StatusCode::INTERNAL_SERVER_ERROR, "cannot store upload").into_response();
    }
    drop(file);

    let _ = state.event_tx.send(WebEvent::Uploaded {
        name: final_name.clone(),
        size: total,
    });
    Json(serde_json::json!({
        "ok": true,
        "name": final_name,
        "size": total,
    }))
    .into_response()
}

fn sanitize_file_name(raw: &str) -> String {
    let candidate = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('.');
    let cleaned: String = candidate
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .collect();
    if cleaned.is_empty() {
        "upload.bin".to_string()
    } else {
        cleaned
    }
}

fn unique_upload_path(
    dir: &std::path::Path,
    name: &str,
) -> (std::path::PathBuf, String) {
    let direct = dir.join(name);
    if !direct.exists() {
        return (direct, name.to_string());
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    let mut n = 1usize;
    loop {
        let candidate = format!("{stem}_{n}{ext}");
        let path = dir.join(&candidate);
        if !path.exists() {
            return (path, candidate);
        }
        n += 1;
    }
}

fn yyyymmdd_today() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_secs() / 86_400) as i64)
        .unwrap_or(0);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}{m:02}{d:02}")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_header_variants() {
        assert_eq!(
            parse_range("bytes=0-99", 1000),
            Some(ByteRange { start: 0, end: 99 })
        );
        assert_eq!(
            parse_range("bytes=900-", 1000),
            Some(ByteRange {
                start: 900,
                end: 999
            })
        );
        assert_eq!(
            parse_range("bytes=-100", 1000),
            Some(ByteRange {
                start: 900,
                end: 999
            })
        );
        assert_eq!(
            parse_range("bytes=0-5000", 1000),
            Some(ByteRange {
                start: 0,
                end: 999
            })
        );
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=5-2", 1000), None);
        assert_eq!(parse_range("bytes=-0", 1000), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
        assert_eq!(parse_range("bytes=0-1", 0), None);
    }

    #[test]
    fn sanitizes_uploaded_names() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("C:\\Windows\\win.ini"), "win.ini");
        assert_eq!(sanitize_file_name("  "), "upload.bin");
        assert_eq!(sanitize_file_name("привет.txt"), "привет.txt");
    }

    #[test]
    fn unique_zip_entry_names() {
        let mut used = HashSet::new();
        assert_eq!(unique_entry_name("a.txt", &mut used), "a.txt");
        assert_eq!(unique_entry_name("a.txt", &mut used), "a_1.txt");
        assert_eq!(unique_entry_name("a.txt", &mut used), "a_2.txt");
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "shubgo-web-{name}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_transfer(dir: &std::path::Path) -> WebTransfer {
        let data: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let file_a = dir.join("alpha.bin");
        let file_b = dir.join("beta.txt");
        std::fs::write(&file_a, &data).unwrap();
        std::fs::write(&file_b, b"hello web").unwrap();
        WebTransfer {
            token: "test-token".to_string(),
            session_name: "ShubGO · 2 файла".to_string(),
            files: vec![
                WebFileEntry {
                    id: "0".to_string(),
                    name: "alpha.bin".to_string(),
                    size: data.len() as u64,
                    mime: "application/octet-stream".to_string(),
                    path: file_a.to_string_lossy().into_owned(),
                },
                WebFileEntry {
                    id: "1".to_string(),
                    name: "beta.txt".to_string(),
                    size: 9,
                    mime: "text/plain".to_string(),
                    path: file_b.to_string_lossy().into_owned(),
                },
            ],
            upload_dir: Some(dir.join("uploads").to_string_lossy().into_owned()),
        }
    }

    async fn http_request(
        addr: SocketAddr,
        request: String,
    ) -> (String, Vec<u8>) {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let split = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .unwrap_or(response.len());
        let head = String::from_utf8_lossy(&response[..split]).into_owned();
        let body = if split + 4 <= response.len() {
            response[split + 4..].to_vec()
        } else {
            Vec::new()
        };
        (head, body)
    }

    #[tokio::test]
    async fn serves_range_zip_and_upload() {
        let dir = temp_dir("server");
        let transfer = sample_transfer(&dir);
        let server = WebServer::bind(0, transfer).await.unwrap();
        let addr = server.local_addr().unwrap();
        let shutdown = server.shutdown_token();
        let handle = tokio::spawn(server.run());

        // Manifest
        let (head, body) = http_request(
            addr,
            "GET /s/test-token/api/manifest HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n"
                .to_string(),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let manifest: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(manifest["files"].as_array().unwrap().len(), 2);

        // Range request -> 206 Partial Content
        let (head, body) = http_request(
            addr,
            "GET /s/test-token/f/0 HTTP/1.1\r\nHost: test\r\nRange: bytes=10-19\r\nConnection: close\r\n\r\n"
                .to_string(),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(head.to_ascii_lowercase().contains("accept-ranges: bytes"));
        assert!(head.to_ascii_lowercase().contains("content-range: bytes 10-19/4096"));
        assert_eq!(body.len(), 10);
        assert_eq!(body, vec![10u8, 11, 12, 13, 14, 15, 16, 17, 18, 19]);

        // Full file -> 200 + Accept-Ranges
        let (head, body) = http_request(
            addr,
            "GET /s/test-token/f/1 HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n"
                .to_string(),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.to_ascii_lowercase().contains("accept-ranges: bytes"));
        assert_eq!(body, b"hello web");

        // Unsatisfiable range -> 416
        let (head, _) = http_request(
            addr,
            "GET /s/test-token/f/1 HTTP/1.1\r\nHost: test\r\nRange: bytes=999-\r\nConnection: close\r\n\r\n"
                .to_string(),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 416"), "{head}");

        // Streaming ZIP
        let (head, body) = http_request(
            addr,
            "GET /s/test-token/download-all.zip HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n"
                .to_string(),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.to_ascii_lowercase().contains("content-type: application/zip"));
        // Chunked framing interleaves hex sizes, so look for ZIP magic bytes
        // and the entry names in raw dechunked-ish text.
        let joined: Vec<u8> = body;
        let pos = joined.windows(4).position(|w| w == b"PK\x03\x04");
        assert!(pos.is_some(), "no ZIP local header in response");
        let text = String::from_utf8_lossy(&joined);
        assert!(text.contains("alpha.bin"));
        assert!(text.contains("beta.txt"));

        // Upload
        let payload = "uploaded from browser";
        let req = format!(
            "POST /s/test-token/upload?name=note.txt HTTP/1.1\r\nHost: test\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        let (head, body) = http_request(addr, req).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["ok"], true);
        assert_eq!(json["name"], "note.txt");
        let stored = dir.join("uploads").join("note.txt");
        assert_eq!(std::fs::read_to_string(stored).unwrap(), payload);

        shutdown.cancel();
        let _ = handle.await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
