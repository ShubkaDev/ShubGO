//! ShubGO Rust core façade.
//!
//! Everything heavy — networking, cryptography, packing and discovery — runs
//! here; Kotlin talks to it through Mozilla UniFFI (`ru.shubka.shubgo.core.ffi`).
//!
//! ```kotlin
//! val core = ShubGoCore(KotlinListener(), CoreConfig(...))  // UniFFI object
//! core.startShubgoOrWebSend(files)
//! ```

uniffi::setup_scaffolding!();

pub mod batch_pipeline;
pub mod events;
mod qr;
mod session;
pub mod viewer;

pub use batch_pipeline::{
    archive_name_today, plan, ManifestFile, PackMode, PackPlan, ReceiverKind, TransferManifest,
};
pub use events::{
    CoreConfig, NearbyDevice, QrKind, QrScanResult, ReceivedFile, SessionState, ShubGoEvent,
    ShubGoListener,
};
pub use qr::{build_smart_link, parse_qr_payload, QrPayload};
pub use viewer::{
    ViewerArchiveEntry, ViewerKind, ViewerSheet, ViewerSyntaxSpan, ViewerTextWindow,
};

use std::sync::Arc;

use session::CoreInner;

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("invalid argument: {detail}")]
    InvalidArgument { detail: String },
    #[error("invalid QR payload: {detail}")]
    InvalidQr { detail: String },
    #[error("io error: {detail}")]
    Io { detail: String },
    #[error("session already running")]
    SessionAlreadyRunning,
    #[error("internal error: {detail}")]
    Internal { detail: String },
}

/// The single object Kotlin holds for the whole app lifetime.
#[derive(uniffi::Object)]
pub struct ShubGoCore {
    inner: Arc<CoreInner>,
}

#[uniffi::export]
impl ShubGoCore {
    #[uniffi::constructor]
    pub fn new(listener: Box<dyn ShubGoListener>, config: CoreConfig) -> Arc<Self> {
        Arc::new(Self {
            inner: CoreInner::new(listener, config),
        })
    }

    /// Protocol #1 + #3 («ShubGO или Браузер»).
    ///
    /// Starts the zero-copy TCP engine (`shubgo_fast`) and the embedded web
    /// server (`shubgo_web`), chooses the packing plan through the batch
    /// pipeline dispatcher and emits a single [`ShubGoEvent::SmartQrCode`].
    pub fn start_shubgo_or_web_send(&self, files: Vec<String>) -> Result<(), CoreError> {
        self.inner.start_shubgo_or_web_send(files)
    }

    /// Protocol #2 («Встроенная Быстрая отправка»): starts the Quick Share
    /// engine + mDNS discovery and streams nearby devices as events.
    pub fn start_quickshare_radar(&self) -> Result<(), CoreError> {
        self.inner.start_quickshare_radar()
    }

    /// Universal receiver: turns on the Quick Share beacon and accepts smart
    /// links / ShubGO Web transfers (the QR scanner runs in Kotlin).
    pub fn start_universal_receive(&self) -> Result<(), CoreError> {
        self.inner.start_universal_receive()
    }

    /// Parses a QR payload (ShubGO smart link or `quickshare.google/qrcode#key=...`)
    /// and prepares the matching receive path.
    pub fn scan_qr_payload(&self, raw_qr: String) -> Result<QrScanResult, CoreError> {
        self.inner.scan_qr_payload(raw_qr)
    }

    /// Starts receiving the files described by a scanned ShubGO smart link
    /// (protocol #1). Stops any active session first.
    pub fn start_shubgo_receive(&self, raw_qr: String) -> Result<(), CoreError> {
        self.inner.start_shubgo_receive(raw_qr)
    }

    /// Updates the hotspot / shared Wi-Fi parameters reported in the smart QR code.
    pub fn update_network_info(
        &self,
        host_ip: String,
        hotspot_ssid: String,
        hotspot_pass: String,
    ) {
        self.inner
            .update_network_info(host_ip, hotspot_ssid, hotspot_pass);
    }

    /// Stops the active session, cancels network tasks and returns to `Idle`.
    pub fn stop_session(&self) -> Result<(), CoreError> {
        self.inner.stop_session();
        Ok(())
    }

    /// Called by the Android BLE scanner when a nearby Quick Share advertiser
    /// is seen; makes the engine re-announce its mDNS service.
    pub fn notify_ble_activity(&self) -> Result<(), CoreError> {
        self.inner.notify_ble_activity();
        Ok(())
    }

    /// The 24-byte BLE service data payload for the Android advertiser
    /// (service UUID `0xFEF3`).
    pub fn ble_service_data(&self) -> Vec<u8> {
        self.inner.ble_service_data()
    }

    /// Raw BLE advertisement forwarded by `BleQuickShareController`; triggers
    /// the mDNS announcement when the frame belongs to Quick Share.
    pub fn notify_ble_advertisement(
        &self,
        address: String,
        service_data: Vec<u8>,
    ) -> Result<(), CoreError> {
        self.inner.notify_ble_advertisement(address, service_data)
    }

    /// Protocol #2 send: sends the files to a device discovered by the Quick
    /// Share radar. More than 30 files are auto-packed into a plain `.zip`.
    pub fn send_quickshare(&self, device_id: String, files: Vec<String>) -> Result<(), CoreError> {
        self.inner.send_quickshare(device_id, files)
    }

    /// Accepts (`true`) or rejects (`false`) an inbound Quick Share transfer
    /// after the user verified the 4-digit PIN card.
    pub fn respond_quickshare(
        &self,
        session_id: String,
        accept: bool,
    ) -> Result<(), CoreError> {
        self.inner.respond_quickshare(session_id, accept)
    }

    /// Last known high-level session state (for UI re-attachment).
    pub fn current_state(&self) -> SessionState {
        self.inner.state()
    }

    // ------------------------------------------------------------------
    // Built-in universal viewer (shubgo_viewer)
    // ------------------------------------------------------------------

    /// Detects the viewer kind by file extension.
    pub fn viewer_kind(&self, path: String) -> ViewerKind {
        viewer::kind(&path)
    }

    /// Reads one text window starting at `offset` (UTF-8 safe boundaries).
    pub fn viewer_read_text(
        &self,
        path: String,
        offset: u64,
        max_bytes: u32,
    ) -> Result<ViewerTextWindow, CoreError> {
        viewer::read_text(&path, offset, max_bytes)
    }

    /// Reads up to `max_bytes` of the whole file as UTF-8 (lossy).
    pub fn viewer_read_all_text(
        &self,
        path: String,
        max_bytes: u32,
    ) -> Result<String, CoreError> {
        viewer::read_all_text(&path, max_bytes)
    }

    /// `syntect` syntax highlighting for `text` (UTF-16 spans for Compose).
    pub fn viewer_highlight(&self, path: String, text: String) -> Vec<ViewerSyntaxSpan> {
        viewer::highlight(&path, &text)
    }

    /// Markdown → full styled HTML document.
    pub fn viewer_markdown_html(&self, path: String) -> Result<String, CoreError> {
        viewer::markdown_html(&path)
    }

    /// HTML file → full sized HTML document for the isolated WebView.
    pub fn viewer_html_document(&self, path: String) -> Result<String, CoreError> {
        viewer::html_document(&path)
    }

    /// DOCX/PPTX/ODT/ODP/RTF → HTML fragment wrapped into a styled document.
    pub fn viewer_document_html(&self, path: String) -> Result<String, CoreError> {
        viewer::document_html(&path)
    }

    /// XLS/XLSX/ODS → all sheets as string tables (calamine).
    pub fn viewer_sheets(&self, path: String) -> Result<Vec<ViewerSheet>, CoreError> {
        viewer::sheets(&path)
    }

    /// Lists entries of ZIP/7Z/TAR/TGZ/GZ without extracting the archive.
    pub fn viewer_archive_list(
        &self,
        path: String,
    ) -> Result<Vec<ViewerArchiveEntry>, CoreError> {
        viewer::archive_list(&path)
    }

    /// Extracts a single archive entry into `dest_dir` and returns its path.
    pub fn viewer_archive_extract(
        &self,
        path: String,
        index: u32,
        dest_dir: String,
    ) -> Result<String, CoreError> {
        viewer::archive_extract(&path, index, &dest_dir)
    }
}
