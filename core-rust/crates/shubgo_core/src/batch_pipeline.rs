//! Batch pipeline dispatcher.
//!
//! Decides how the selected files are wrapped on the wire depending on who is
//! receiving them. The rule is intentionally receiver-specific: a format that
//! ShubGO understands is never forced on Quick Share or a browser.
//!
//! | Receiver        | Input                                   | Mode                    |
//! |-----------------|-----------------------------------------|-------------------------|
//! | ShubGO          | >= 5 files, or a folder of small files  | Encrypted ZIP stream    |
//! | ShubGO          | 1-3 large files (> 20 MiB each)         | Direct stream (sendfile)|
//! | ShubGO          | anything else                           | Direct stream           |
//! | Quick Share     | <= 30 files                             | Native files            |
//! | Quick Share     | > 30 files                              | Plain (unencrypted) ZIP |
//! | Browser         | any                                     | Individual files + ZIP  |

use std::time::{SystemTime, UNIX_EPOCH};

use shubgo_fast::proto_fast::{
    BATCH_MIN_FILES, LARGE_FILES_MAX_COUNT, LARGE_FILE_THRESHOLD, SMALL_FILE_LIMIT,
};

/// Number of files above which Quick Share gets a single plain `.zip`.
pub const QUICKSHARE_ZIP_THRESHOLD: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiverKind {
    /// Another ShubGO app (protocol #1).
    ShubGo,
    /// Built-in Google Quick Share (protocol #2).
    QuickShare,
    /// Any browser via ShubGO Web (protocol #3).
    Browser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackMode {
    /// Per-file streaming over TCP; large files use zero-copy `sendfile()`.
    DirectStream,
    /// `async_zip` stream (Deflate-1 / Stored) sealed chunk-by-chunk with ChaCha20-Poly1305.
    EncryptedZipStream,
    /// One Quick Share payload per file inside a single session (UKEY2 protects the link).
    NativeFiles,
    /// A regular, password-less `.zip` sent as a single Quick Share payload.
    PlainZip,
    /// Browser lists every file separately and offers "download all as ZIP" on demand.
    WebIndividualPlusZip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFile {
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferManifest {
    pub files: Vec<ManifestFile>,
    /// True when the user selected a folder (or several folders) rather than loose files.
    pub is_folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackPlan {
    pub receiver: ReceiverKind,
    pub mode: PackMode,
    /// Standard `.zip` name when the plan produces an archive.
    pub archive_name: Option<String>,
    /// True when the ShubGO protocol #1 session key (X25519 + ChaCha20-Poly1305) is applied.
    pub session_encryption: bool,
    /// True when the receiver UI exposes the "download everything as ZIP" button.
    pub zip_button: bool,
}

impl TransferManifest {
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    fn all_small(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| f.size < SMALL_FILE_LIMIT)
    }

    fn all_large(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| f.size > LARGE_FILE_THRESHOLD)
    }
}

/// The central dispatcher: `(receiver, manifest) -> plan`.
pub fn plan(receiver: ReceiverKind, manifest: &TransferManifest) -> PackPlan {
    match receiver {
        ReceiverKind::ShubGo => {
            let count = manifest.files.len();
            let zipped_batch =
                count >= BATCH_MIN_FILES || (manifest.is_folder && manifest.all_small());
            let direct_large = (1..=LARGE_FILES_MAX_COUNT).contains(&count) && manifest.all_large();

            if zipped_batch && !direct_large {
                PackPlan {
                    receiver,
                    mode: PackMode::EncryptedZipStream,
                    archive_name: Some(archive_name_today()),
                    session_encryption: true,
                    zip_button: false,
                }
            } else {
                PackPlan {
                    receiver,
                    mode: PackMode::DirectStream,
                    archive_name: None,
                    session_encryption: true,
                    zip_button: false,
                }
            }
        }
        ReceiverKind::QuickShare => {
            // CRITICAL: Quick Share is already protected by UKEY2 + AES-256-GCM.
            // Never wrap it into our own encryption, it would be unreadable for
            // the native receiver.
            if manifest.files.len() > QUICKSHARE_ZIP_THRESHOLD {
                PackPlan {
                    receiver,
                    mode: PackMode::PlainZip,
                    archive_name: Some(archive_name_today()),
                    session_encryption: false,
                    zip_button: false,
                }
            } else {
                PackPlan {
                    receiver,
                    mode: PackMode::NativeFiles,
                    archive_name: None,
                    session_encryption: false,
                    zip_button: false,
                }
            }
        }
        ReceiverKind::Browser => PackPlan {
            receiver,
            mode: PackMode::WebIndividualPlusZip,
            archive_name: Some(archive_name_today()),
            session_encryption: false,
            zip_button: true,
        },
    }
}

/// `ShubGO_Archive_YYYYMMDD.zip` for the current UTC date.
pub fn archive_name_today() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_secs() / 86_400) as i64)
        .unwrap_or(0);
    let (year, month, day) = civil_from_days(days);
    format!("ShubGO_Archive_{year:04}{month:02}{day:02}.zip")
}

/// Howard Hinnant's `civil_from_days` algorithm (days since 1970-01-01).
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

#[cfg(test)]
mod tests {
    use super::*;

    fn files(sizes: &[u64], is_folder: bool) -> TransferManifest {
        TransferManifest {
            files: sizes
                .iter()
                .enumerate()
                .map(|(i, size)| ManifestFile {
                    path: format!(r"C:\tmp\f{i}.bin"),
                    size: *size,
                })
                .collect(),
            is_folder,
        }
    }

    #[test]
    fn shubgo_large_files_go_direct() {
        let p = plan(ReceiverKind::ShubGo, &files(&[30_000_000, 25_000_000], false));
        assert_eq!(p.mode, PackMode::DirectStream);
        assert!(p.session_encryption);
        assert!(p.archive_name.is_none());
    }

    #[test]
    fn shubgo_many_small_files_use_encrypted_zip() {
        let p = plan(ReceiverKind::ShubGo, &files(&[1_000; 8], false));
        assert_eq!(p.mode, PackMode::EncryptedZipStream);
        assert!(p.session_encryption);
        assert!(p.archive_name.unwrap().starts_with("ShubGO_Archive_"));
    }

    #[test]
    fn shubgo_small_folder_uses_encrypted_zip() {
        let p = plan(ReceiverKind::ShubGo, &files(&[200_000, 300_000, 100_000], true));
        assert_eq!(p.mode, PackMode::EncryptedZipStream);
    }

    #[test]
    fn shubgo_single_file_goes_direct() {
        let p = plan(ReceiverKind::ShubGo, &files(&[100], false));
        assert_eq!(p.mode, PackMode::DirectStream);
    }

    #[test]
    fn quickshare_never_uses_custom_encryption() {
        let up_to_30 = plan(ReceiverKind::QuickShare, &files(&[1_000; 30], false));
        assert_eq!(up_to_30.mode, PackMode::NativeFiles);
        assert!(!up_to_30.session_encryption);

        let over_30 = plan(ReceiverKind::QuickShare, &files(&[1_000; 31], false));
        assert_eq!(over_30.mode, PackMode::PlainZip);
        assert!(!over_30.session_encryption);
        let name = over_30.archive_name.unwrap();
        assert!(name.starts_with("ShubGO_Archive_") && name.ends_with(".zip"));
    }

    #[test]
    fn browser_gets_individual_files_and_zip_button() {
        let p = plan(ReceiverKind::Browser, &files(&[1_000; 50], true));
        assert_eq!(p.mode, PackMode::WebIndividualPlusZip);
        assert!(p.zip_button);
        assert!(!p.session_encryption);
    }

    #[test]
    fn date_conversion_matches_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
    }
}
