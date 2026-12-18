//! Plain standard ZIP packing for the Quick Share (protocol #2) path.
//!
//! The native Quick Share receiver does not know about ShubGO's encrypted ZIP
//! pipeline, so when more than 30 files are sent through Quick Share they are
//! packed into an ordinary, password-less `.zip` (Deflate level 1, streamed)
//! that any Android/Windows/macOS file manager can open.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::Context;
use async_zip::base::write::ZipFileWriter;
use async_zip::{Compression, DeflateOption, ZipEntryBuilder};
use futures::AsyncWriteExt;
use tokio::io::AsyncReadExt;
use tokio_util::compat::TokioAsyncWriteCompatExt;

const COPY_BUFFER: usize = 64 * 1024;

/// Packs `files` into a standard ZIP archive at `destination`.
/// Returns the number of files written.
pub async fn pack_files_to_zip(files: &[PathBuf], destination: &Path) -> anyhow::Result<usize> {
    if let Some(parent) = destination.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let out = tokio::fs::File::create(destination)
        .await
        .with_context(|| format!("creating {}", destination.display()))?;
    let mut zip = ZipFileWriter::new(out.compat_write());
    let mut used_names: HashSet<String> = HashSet::new();
    let mut count = 0usize;
    let mut buf = vec![0u8; COPY_BUFFER];

    for path in files {
        let base = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        let name = unique_entry_name(&base, &mut used_names);
        let builder = ZipEntryBuilder::new(name.into(), Compression::Deflate)
            .deflate_option(DeflateOption::Other(1));
        let mut entry = zip
            .write_entry_stream(builder)
            .await
            .with_context(|| format!("starting zip entry for {}", path.display()))?;
        let mut source = tokio::fs::File::open(path)
            .await
            .with_context(|| format!("opening {}", path.display()))?;
        loop {
            let n = source.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            entry.write_all(&buf[..n]).await?;
        }
        entry.close().await?;
        count += 1;
    }

    zip.close().await?;
    Ok(count)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn packs_plain_zip_with_duplicate_names() {
        let dir = std::env::temp_dir().join(format!("shubgo-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        let f1 = dir.join("a").join("same.txt");
        let f2 = dir.join("b").join("same.txt");
        std::fs::write(&f1, b"first").unwrap();
        std::fs::write(&f2, b"second").unwrap();
        let dest = dir.join("ShubGO_Archive_test.zip");
        let n = pack_files_to_zip(&[f1, f2], &dest).await.unwrap();
        assert_eq!(n, 2);
        let bytes = std::fs::read(&dest).unwrap();
        assert_eq!(&bytes[..4], b"PK\x03\x04");
        // Second entry got a suffix.
        assert!(bytes.windows(8).any(|w| w == b"same_1.t"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
