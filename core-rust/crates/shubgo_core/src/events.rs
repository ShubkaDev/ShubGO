//! UniFFI event model shared between the Rust core and Kotlin (`ru.shubka.shubgo.core.ffi`).

/// High-level state of the current ShubGO session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SessionState {
    Idle,
    Preparing,
    Advertising,
    Discovering,
    Connecting,
    WaitingForConfirmation,
    Sending,
    Receiving,
    Completed,
    Failed,
    Cancelled,
}

/// Configuration passed once from Android.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CoreConfig {
    /// User-visible device name broadcast in mDNS / BLE / Quick Share.
    pub device_name: String,
    /// Directory where received files are stored (`Download/ShubGO`).
    pub download_dir: String,
    /// Preferred port for the embedded web server (protocol #3).
    pub web_port: u16,
    /// Preferred port for the zero-copy TCP engine (protocol #1).
    pub tcp_port: u16,
    /// IP address of the phone on the hotspot or shared Wi-Fi network.
    pub host_ip: String,
    /// SSID of the 5 GHz hotspot (empty when sharing an existing Wi-Fi).
    pub hotspot_ssid: String,
    /// Password of the 5 GHz hotspot (empty when sharing an existing Wi-Fi).
    pub hotspot_pass: String,
}

/// How the QR code was recognised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum QrKind {
    /// `http://<ip>:<port>/s/<token>?p=shubgo_v1&tcp=...&pub=...`
    ShubGoSmartLink,
    /// `https://quickshare.google/qrcode#key=...`
    QuickShare,
}

/// Structured result of [`crate::ShubGoCore::scan_qr_payload`].
/// Which fields are filled depends on `kind`.
#[derive(Debug, Clone, uniffi::Record)]
pub struct QrScanResult {
    pub kind: QrKind,
    pub summary: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub token: Option<String>,
    pub tcp_port: Option<u16>,
    pub ssid: Option<String>,
    pub pass: Option<String>,
    pub public_key: Option<String>,
}

/// A device discovered by the Quick Share radar.
#[derive(Debug, Clone, uniffi::Record)]
pub struct NearbyDevice {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub address: String,
    pub transport: String,
}

/// A file that has been fully received and is ready to open.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ReceivedFile {
    pub name: String,
    pub path: String,
    pub size: u64,
}

/// Events pushed from Rust to Kotlin. Kotlin maps them into `StateFlow`.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum ShubGoEvent {
    StateChanged {
        state: SessionState,
    },
    /// The single smart QR code for protocols #1 + #3.
    SmartQrCode {
        url: String,
        host_ip: String,
        web_port: u16,
        tcp_port: u16,
        public_key: String,
    },
    /// Fresh snapshot of the devices the Quick Share radar currently sees.
    DevicesFound {
        devices: Vec<NearbyDevice>,
    },
    DeviceRemoved {
        id: String,
    },
    Progress {
        session_id: String,
        file_name: Option<String>,
        bytes_done: u64,
        bytes_total: u64,
        speed_bps: u64,
    },
    FilesReady {
        session_id: String,
        directory: String,
        files: Vec<ReceivedFile>,
    },
    /// 4-digit Quick Share pairing PIN.
    PinCode {
        session_id: String,
        pin: String,
        device_name: String,
    },
    QrParsed {
        kind: QrKind,
        summary: String,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Callback implemented on the Kotlin side.
#[uniffi::export(callback_interface)]
pub trait ShubGoListener: Send + Sync {
    fn on_event(&self, event: ShubGoEvent);
}
