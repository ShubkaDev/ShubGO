use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use shubgo_fast::proto_fast::{
    hash_file, FastEventCb, FastSendSession, FastServer, ReceiveConfig, SendFile, SendMode,
};
use tokio_util::sync::CancellationToken;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "shubgo-fast-test-{tag}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_pattern(path: &Path, size: usize, seed: u8) {
    let mut data = vec![0u8; size];
    let mut x = seed as u32 | 1;
    for b in data.iter_mut() {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        *b = (x >> 16) as u8;
    }
    std::fs::write(path, data).unwrap();
}

async fn make_files(dir: &Path, specs: &[(&str, usize, u8)]) -> Vec<SendFile> {
    let mut out = Vec::new();
    for (name, size, seed) in specs {
        let path = dir.join(name);
        write_pattern(&path, *size, *seed);
        let blake3 = hash_file(path.clone()).await.unwrap();
        out.push(SendFile {
            name: name.to_string(),
            path,
            size: *size as u64,
            blake3,
        });
    }
    out
}

fn content(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

fn noop_events() -> FastEventCb {
    Arc::new(|_| {})
}

#[tokio::test]
async fn encrypted_zip_stream_roundtrip() {
    let src = temp_dir("zip-src");
    let dst = temp_dir("zip-dst");
    let files = make_files(
        &src,
        &[
            ("notes.txt", 120_000, 1),
            ("photo.jpg", 300_000, 2),
            ("data.bin", 64_000, 3),
        ],
    )
    .await;

    let folder = "ShubGO_Archive_test";
    let session = Arc::new(FastSendSession {
        session_id: "zip-session".into(),
        token: "secret-token".into(),
        folder: folder.into(),
        mode: SendMode::EncryptedZipStream {
            archive_name: "ShubGO_Archive_test.zip".into(),
        },
        files,
        keypair: shubgo_fast::SessionKeyPair::generate(),
    });
    let pubkey = session.keypair.public_key();

    let server = FastServer::bind(0).await.unwrap();
    let port = server.local_addr().unwrap().port();
    let server_task = tokio::spawn(server.run(Arc::clone(&session), noop_events()));

    let outcome = shubgo_fast::receive(
        ReceiveConfig {
            host: "127.0.0.1".into(),
            port,
            token: "secret-token".into(),
            server_public_key: Some(pubkey),
            download_dir: dst.clone(),
            events: noop_events(),
        },
        CancellationToken::new(),
    )
    .await
    .expect("receive zip stream");

    server_task.abort();

    assert_eq!(outcome.session_id, "zip-session");
    assert_eq!(outcome.folder, dst.join(folder));
    assert_eq!(outcome.files.len(), 3);
    for file in &outcome.files {
        let original = src.join(&file.name);
        assert_eq!(content(&file.path), content(&original), "content of {}", file.name);
    }
    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&dst);
}

#[tokio::test]
async fn direct_parallel_roundtrip_and_resume() {
    let src = temp_dir("direct-src");
    let dst = temp_dir("direct-dst");
    let files = make_files(
        &src,
        &[("big1.bin", 2_500_000, 11), ("big2.bin", 1_700_000, 22)],
    )
    .await;
    let folder = "ShubGO_direct";
    let session = Arc::new(FastSendSession {
        session_id: "direct-session".into(),
        token: "token-direct".into(),
        folder: folder.into(),
        mode: SendMode::Direct,
        files: files.clone(),
        keypair: shubgo_fast::SessionKeyPair::generate(),
    });
    let pubkey = session.keypair.public_key();

    // Pre-create a partial destination file to exercise the BLAKE3 resume path.
    let partial_dir = dst.join(folder);
    std::fs::create_dir_all(&partial_dir).unwrap();
    let original = std::fs::read(&files[0].path).unwrap();
    std::fs::write(partial_dir.join(&files[0].name), &original[..700_000]).unwrap();

    let server = FastServer::bind(0).await.unwrap();
    let port = server.local_addr().unwrap().port();
    let server_task = tokio::spawn(server.run(Arc::clone(&session), noop_events()));

    let outcome = shubgo_fast::receive(
        ReceiveConfig {
            host: "127.0.0.1".into(),
            port,
            token: "token-direct".into(),
            server_public_key: Some(pubkey),
            download_dir: dst.clone(),
            events: noop_events(),
        },
        CancellationToken::new(),
    )
    .await
    .expect("receive direct");

    server_task.abort();

    assert_eq!(outcome.files.len(), 2);
    for file in &outcome.files {
        let original = src.join(&file.name);
        assert_eq!(content(&file.path), content(&original), "content of {}", file.name);
    }
    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&dst);
}

#[tokio::test]
async fn wrong_token_is_rejected() {
    let src = temp_dir("auth-src");
    let dst = temp_dir("auth-dst");
    let files = make_files(&src, &[("a.bin", 1000, 5)]).await;
    let session = Arc::new(FastSendSession {
        session_id: "auth".into(),
        token: "right-token".into(),
        folder: "ShubGO_auth".into(),
        mode: SendMode::Direct,
        files,
        keypair: shubgo_fast::SessionKeyPair::generate(),
    });
    let pubkey = session.keypair.public_key();
    let server = FastServer::bind(0).await.unwrap();
    let port = server.local_addr().unwrap().port();
    let server_task = tokio::spawn(server.run(Arc::clone(&session), noop_events()));

    let result = shubgo_fast::receive(
        ReceiveConfig {
            host: "127.0.0.1".into(),
            port,
            token: "wrong-token".into(),
            server_public_key: Some(pubkey),
            download_dir: dst.clone(),
            events: noop_events(),
        },
        CancellationToken::new(),
    )
    .await;

    server_task.abort();
    assert!(result.is_err());
    let _ = std::fs::remove_dir_all(&src);
    let _ = std::fs::remove_dir_all(&dst);
}
