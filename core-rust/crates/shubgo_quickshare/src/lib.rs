#[macro_use]
extern crate log;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use anyhow::anyhow;
use channel::ChannelMessage;
use once_cell::sync::Lazy;
use rand::distr::Alphanumeric;
use rand::Rng;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, watch};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::hdl::MDnsDiscovery;
use crate::hdl::MDnsServer;
use crate::manager::TcpServer;

pub mod channel;
mod errors;
mod hdl;
mod manager;
pub mod qr;
mod utils;
pub mod zip_export;

pub use hdl::{EndpointInfo, OutboundPayload, State, Visibility};
pub use manager::SendInfo;
pub use utils::DeviceType;

/// Quick Share BLE service used by Google Nearby Share (service data payload).
pub const BLE_SERVICE_UUID_NEARBY: u16 = 0xFE2C;
/// Service UUID requested by the ShubGO BLE bridge (scanned alongside 0xFE2C).
pub const BLE_SERVICE_UUID_SHUBGO: u16 = 0xFEF3;
/// 24-byte Quick Share BLE service data payload advertised by the Android layer.
pub const BLE_SERVICE_DATA: [u8; 24] = [
    252, 18, 142, 1, 66, 0, 0, 0, 0, 0, 0, 0, 0, 0, 191, 45, 91, 160, 225, 216, 117, 36, 202, 0,
];

pub mod sharing_nearby {
    include!(concat!(env!("OUT_DIR"), "/sharing.nearby.rs"));
}

pub mod securemessage {
    include!(concat!(env!("OUT_DIR"), "/securemessage.rs"));
}

pub mod securegcm {
    include!(concat!(env!("OUT_DIR"), "/securegcm.rs"));
}

pub mod location_nearby_connections {
    include!(concat!(env!("OUT_DIR"), "/location.nearby.connections.rs"));
}

pub const MDNS_SERVICE_TYPE: &str = "_FC9F5ED42C8A._tcp.local.";
pub const DEFAULT_DEVICE_NAME: &str = "ShubGO";

static CUSTOM_DOWNLOAD: Lazy<RwLock<Option<PathBuf>>> = Lazy::new(|| RwLock::new(None));

/// Completes the TLS-independent handshake and file exchange of Google's
/// Quick Share (Nearby Connections) protocol over TCP, with UKEY2 + AES-256-GCM.
pub struct QuickShareEngine {
    tracker: Option<TaskTracker>,
    ctoken: Option<CancellationToken>,
    // Discovery token is different from ctoken because it has its own lifetime
    // and can be cancelled while the ctoken is still active.
    discovery_ctk: Option<CancellationToken>,

    // Triggers a change in the mDNS visibility (and, on the Android side, BLE).
    pub visibility_sender: Arc<Mutex<watch::Sender<Visibility>>>,
    visibility_receiver: watch::Receiver<Visibility>,

    // Signals that a nearby device is sharing.
    ble_sender: broadcast::Sender<()>,

    port_number: Option<u32>,
    device_name: String,
    /// Advertising token from a scanned Quick Share QR code (TLV type 1 in the
    /// mDNS endpoint info); enables discovery by the QR code owner.
    qr_token: Option<Vec<u8>>,

    pub message_sender: broadcast::Sender<ChannelMessage>,
}

impl Default for QuickShareEngine {
    fn default() -> Self {
        Self::new(Visibility::Visible, None, None, DEFAULT_DEVICE_NAME.to_string())
    }
}

impl QuickShareEngine {
    pub fn new(
        visibility: Visibility,
        port_number: Option<u32>,
        download_path: Option<PathBuf>,
        device_name: String,
    ) -> Self {
        let mut guard = CUSTOM_DOWNLOAD.write().unwrap();
        *guard = download_path;

        let (message_sender, _) = broadcast::channel(50);
        let (ble_sender, _) = broadcast::channel(5);

        let (visibility_sender, visibility_receiver) = watch::channel(Visibility::Invisible);
        let _ = visibility_sender.send(visibility);

        Self {
            tracker: None,
            ctoken: None,
            discovery_ctk: None,
            visibility_sender: Arc::new(Mutex::new(visibility_sender)),
            visibility_receiver,
            ble_sender,
            port_number,
            device_name,
            qr_token: None,
            message_sender,
        }
    }

    pub fn set_device_name(&mut self, device_name: String) {
        self.device_name = device_name;
    }

    /// Sets the 16-byte QR advertising token (from a scanned Quick Share QR
    /// code) that is attached to the mDNS endpoint info TLV.
    pub fn set_qr_token(&mut self, token: Option<Vec<u8>>) {
        self.qr_token = token;
    }

    pub async fn run(
        &mut self,
    ) -> Result<(mpsc::Sender<SendInfo>, broadcast::Receiver<()>), anyhow::Error> {
        let tracker = TaskTracker::new();
        let ctoken = CancellationToken::new();
        self.tracker = Some(tracker.clone());
        self.ctoken = Some(ctoken.clone());

        let endpoint_id: Vec<u8> = rand::rng()
            .sample_iter(Alphanumeric)
            .take(4)
            .map(u8::from)
            .collect();
        let tcp_listener =
            TcpListener::bind(format!("0.0.0.0:{}", self.port_number.unwrap_or(0))).await?;
        let binded_addr = tcp_listener.local_addr()?;
        info!("TcpListener on: {}", binded_addr);

        let send_channel = mpsc::channel(10);
        let mut server = TcpServer::new(
            endpoint_id[..4].try_into()?,
            tcp_listener,
            self.message_sender.clone(),
            send_channel.1,
            self.device_name.clone(),
        )?;
        let ctk = ctoken.clone();
        tracker.spawn(async move { server.run(ctk).await });

        let mut mdns = MDnsServer::new(
            endpoint_id[..4].try_into()?,
            binded_addr.port(),
            self.ble_sender.subscribe(),
            self.visibility_sender.clone(),
            self.visibility_receiver.clone(),
            self.device_name.clone(),
            self.qr_token.clone(),
        )?;
        let ctk = ctoken.clone();
        tracker.spawn(async move { mdns.run(ctk).await });

        tracker.close();

        Ok((send_channel.0, self.ble_sender.subscribe()))
    }

    /// Starts mDNS browsing for nearby Quick Share devices.
    ///
    /// BLE scanning/advertising lives in the Android layer (Kotlin) and is
    /// signalled into the engine via [`QuickShareEngine::ble_signal`].
    pub fn discovery(
        &mut self,
        sender: broadcast::Sender<EndpointInfo>,
    ) -> Result<(), anyhow::Error> {
        let tracker = self
            .tracker
            .as_ref()
            .ok_or_else(|| anyhow!("The service wasn't first started"))?;

        let ctk = CancellationToken::new();
        self.discovery_ctk = Some(ctk.clone());

        let discovery = MDnsDiscovery::new(sender)?;
        tracker.spawn(async move { discovery.run(ctk.clone()).await });

        Ok(())
    }

    /// Lets the Android BLE scanner tell the engine that a nearby Quick Share
    /// device is advertising. The engine then re-announces its mDNS service.
    pub fn ble_signal(&self) -> Result<(), anyhow::Error> {
        self.ble_sender
            .send(())
            .map(|_| ())
            .map_err(|e| anyhow!("ble_signal: no receivers: {e}"))
    }

    pub fn stop_discovery(&mut self) {
        if let Some(discovery_ctk) = &self.discovery_ctk {
            discovery_ctk.cancel();
            self.discovery_ctk = None;
        }
    }

    pub fn change_visibility(&mut self, nv: Visibility) {
        self.visibility_sender
            .lock()
            .unwrap()
            .send_modify(|state| *state = nv);
    }

    pub async fn stop(&mut self) {
        self.stop_discovery();

        if let Some(ctoken) = &self.ctoken {
            ctoken.cancel();
        }

        if let Some(tracker) = &self.tracker {
            tracker.wait().await;
        }

        self.ctoken = None;
        self.tracker = None;
    }

    // Setting None here resumes the default settings.
    pub fn set_download_path(&self, p: Option<PathBuf>) {
        debug!("Setting the download path to {:?}", p);
        let mut guard = CUSTOM_DOWNLOAD.write().unwrap();
        *guard = p;
    }
}
