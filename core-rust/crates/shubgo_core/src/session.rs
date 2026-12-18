//! Session manager: the runtime side of the UniFFI façade.
//!
//! Every public entry point of [`crate::ShubGoCore`] only validates arguments
//! and delegates here. All heavy work happens on a dedicated Tokio runtime;
//! Kotlin receives updates through the [`ShubGoListener`] callback.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rand::distr::Alphanumeric;
use rand::Rng;
use shubgo_quickshare::channel::{ChannelAction, ChannelDirection, ChannelMessage};
use shubgo_quickshare::{
    DeviceType, EndpointInfo, OutboundPayload, QuickShareEngine, SendInfo, State as QuickState,
    Visibility,
};
use shubgo_fast::proto_fast::{
    FastEvent, FastEventCb, FastSendSession, FastServer, ReceiveConfig, SendFile, SendMode,
};
use shubgo_web::{WebEvent, WebFileEntry, WebServer, WebTransfer};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::batch_pipeline::{plan, ReceiverKind, TransferManifest};
use crate::qr::{build_smart_link, parse_qr_payload, QrPayload};
use crate::{
    CoreConfig, CoreError, NearbyDevice, QrScanResult, ReceivedFile, SessionState, ShubGoEvent,
    ShubGoListener,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuickShareMode {
    Radar,
    UniversalReceive,
}

#[derive(Debug, Clone)]
struct NetInfo {
    host_ip: String,
    hotspot_ssid: String,
    hotspot_pass: String,
}

struct ActiveSession {
    #[allow(dead_code)]
    session_id: String,
    cancel: CancellationToken,
}

pub(crate) struct CoreInner {
    pub(crate) config: CoreConfig,
    listener: Box<dyn ShubGoListener>,
    runtime: tokio::runtime::Runtime,
    active: Mutex<Option<ActiveSession>>,
    state: Mutex<SessionState>,
    ble_signal: broadcast::Sender<()>,
    pending_qr: Mutex<Option<QrPayload>>,
    network: Mutex<NetInfo>,
    /// Outbound channel of the running Quick Share engine (protocol #2).
    qs_send: Mutex<Option<tokio::sync::mpsc::Sender<SendInfo>>>,
    /// Front-to-library channel used to accept/reject Quick Share transfers.
    qs_messages: Mutex<Option<broadcast::Sender<ChannelMessage>>>,
    /// Latest snapshot of devices discovered by the Quick Share radar.
    qs_devices: Mutex<HashMap<String, NearbyDevice>>,
    /// 16-byte advertising token decoded from a scanned Quick Share QR code.
    qs_qr_token: Mutex<Option<Vec<u8>>>,
}

impl CoreInner {
    pub(crate) fn new(listener: Box<dyn ShubGoListener>, config: CoreConfig) -> Arc<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("shubgo-core")
            .build()
            .expect("failed to start the ShubGO Tokio runtime");

        let (ble_signal, _) = broadcast::channel(8);

        let network = NetInfo {
            host_ip: config.host_ip.clone(),
            hotspot_ssid: config.hotspot_ssid.clone(),
            hotspot_pass: config.hotspot_pass.clone(),
        };

        Arc::new(Self {
            config,
            listener,
            runtime,
            active: Mutex::new(None),
            state: Mutex::new(SessionState::Idle),
            ble_signal,
            pending_qr: Mutex::new(None),
            network: Mutex::new(network),
            qs_send: Mutex::new(None),
            qs_messages: Mutex::new(None),
            qs_devices: Mutex::new(HashMap::new()),
            qs_qr_token: Mutex::new(None),
        })
    }

    fn network_info(&self) -> NetInfo {
        self.network
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| NetInfo {
                host_ip: self.config.host_ip.clone(),
                hotspot_ssid: self.config.hotspot_ssid.clone(),
                hotspot_pass: self.config.hotspot_pass.clone(),
            })
    }

    pub(crate) fn update_network_info(
        &self,
        host_ip: String,
        hotspot_ssid: String,
        hotspot_pass: String,
    ) {
        if let Ok(mut guard) = self.network.lock() {
            guard.host_ip = host_ip;
            guard.hotspot_ssid = hotspot_ssid;
            guard.hotspot_pass = hotspot_pass;
        }
    }

    pub(crate) fn emit(&self, event: ShubGoEvent) {
        self.listener.on_event(event);
    }

    pub(crate) fn set_state(&self, state: SessionState) {
        if let Ok(mut guard) = self.state.lock() {
            *guard = state;
        }
        self.emit(ShubGoEvent::StateChanged { state });
    }

    pub(crate) fn state(&self) -> SessionState {
        self.state
            .lock()
            .map(|guard| *guard)
            .unwrap_or(SessionState::Idle)
    }

    fn ensure_idle(&self) -> Result<(), CoreError> {
        let guard = self.active.lock().map_err(|_| CoreError::Internal {
            detail: "session lock poisoned".to_string(),
        })?;
        if guard.is_some() {
            return Err(CoreError::SessionAlreadyRunning);
        }
        Ok(())
    }

    fn install_session(&self, session_id: String, cancel: CancellationToken) -> Result<(), CoreError> {
        let mut guard = self.active.lock().map_err(|_| CoreError::Internal {
            detail: "session lock poisoned".to_string(),
        })?;
        *guard = Some(ActiveSession { session_id, cancel });
        Ok(())
    }

    pub(crate) fn stop_session(&self) {
        let taken = self.active.lock().ok().and_then(|mut guard| guard.take());
        if let Some(session) = taken {
            session.cancel.cancel();
        }
        if let Ok(mut guard) = self.pending_qr.lock() {
            *guard = None;
        }
        self.set_state(SessionState::Idle);
    }

    // ------------------------------------------------------------------
    // Protocol #1 + #3: ShubGO / ShubGO Web
    // ------------------------------------------------------------------

    pub(crate) fn start_shubgo_or_web_send(self: &Arc<Self>, files: Vec<String>) -> Result<(), CoreError> {
        if files.is_empty() {
            return Err(CoreError::InvalidArgument {
                detail: "no files selected".to_string(),
            });
        }
        self.ensure_idle()?;

        let mut manifest_files = Vec::with_capacity(files.len());
        let mut web_files = Vec::with_capacity(files.len());
        let is_folder = false;

        for (index, path) in files.iter().enumerate() {
            let fs_meta = std::fs::metadata(path).map_err(|e| CoreError::Io {
                detail: format!("{path}: {e}"),
            })?;
            if fs_meta.is_dir() {
                return Err(CoreError::InvalidArgument {
                    detail: format!(
                        "folders must be expanded by the Android layer before transfer: {path}"
                    ),
                });
            }
            let name = std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("file-{index}"));
            let mime = mime_guess::from_path(path)
                .first_or_octet_stream()
                .to_string();

            manifest_files.push(crate::batch_pipeline::ManifestFile {
                path: path.clone(),
                size: fs_meta.len(),
            });
            web_files.push(WebFileEntry {
                id: format!("{index}"),
                name,
                size: fs_meta.len(),
                mime,
                path: path.clone(),
            });
        }

        let manifest = TransferManifest {
            files: manifest_files,
            is_folder,
        };
        // The dispatcher decides the ShubGO protocol #1 framing; the web page
        // always lists files individually and offers the ZIP button.
        let shubgo_plan = plan(ReceiverKind::ShubGo, &manifest);

        let token: String = rand::rng()
            .sample_iter(&Alphanumeric)
            .take(22)
            .map(char::from)
            .collect();
        let session_id = token.clone();

        let keypair = shubgo_fast::SessionKeyPair::generate();
        let public_key_hex = to_hex(&keypair.public_key());

        // Hashing runs in the background; a typical selection is a few hundred
        // small files and finishes in well under a second.
        let mut send_files = Vec::with_capacity(files.len());
        for path in &files {
            let p = std::path::PathBuf::from(path);
            let size = std::fs::metadata(&p)
                .map_err(|e| CoreError::Io {
                    detail: format!("{path}: {e}"),
                })?
                .len();
            let digest = self
                .runtime
                .block_on(shubgo_fast::proto_fast::hash_file(p.clone()))
                .map_err(|e| CoreError::Io {
                    detail: format!("{path}: {e}"),
                })?;
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".to_string());
            send_files.push(SendFile {
                name,
                path: p,
                size,
                blake3: digest,
            });
        }

        let archive_name = shubgo_plan
            .archive_name
            .clone()
            .unwrap_or_else(|| "ShubGO_Archive.zip".to_string());
        let mode = match shubgo_plan.mode {
            crate::batch_pipeline::PackMode::EncryptedZipStream => SendMode::EncryptedZipStream {
                archive_name: archive_name.clone(),
            },
            _ => SendMode::Direct,
        };

        let uploads_dir = PathBuf::from(&self.config.download_dir).join("uploads");
        let _ = std::fs::create_dir_all(&uploads_dir);
        let transfer = WebTransfer {
            token: token.clone(),
            session_name: format!("ShubGO · {} файл(ов)", web_files.len()),
            files: web_files,
            upload_dir: Some(uploads_dir.to_string_lossy().into_owned()),
        };

        // Bind both servers on the core runtime before reporting the QR code.
        let transfer_for_retry = transfer.clone();
        let web_port_pref = self.config.web_port;
        let tcp_port_pref = self.config.tcp_port;
        let servers: Result<(WebServer, FastServer), std::io::Error> =
            self.runtime.block_on(async {
                let web = match WebServer::bind(web_port_pref, transfer).await {
                    Ok(server) => server,
                    Err(first) if web_port_pref != 0 => {
                        log::warn!(
                            "shubgo_web: port {web_port_pref} is busy ({first}), falling back to an ephemeral port"
                        );
                        WebServer::bind(0, transfer_for_retry)
                            .await
                            .map_err(|_| first)?
                    }
                    Err(first) => return Err(first),
                };
                let fast = match FastServer::bind(tcp_port_pref).await {
                    Ok(server) => server,
                    Err(first) if tcp_port_pref != 0 => {
                        log::warn!(
                            "shubgo_fast: port {tcp_port_pref} is busy ({first}), falling back to an ephemeral port"
                        );
                        FastServer::bind(0).await.map_err(|_| first)?
                    }
                    Err(first) => return Err(first),
                };
                Ok((web, fast))
            });

        let (web, fast) = match servers {
            Ok(pair) => pair,
            Err(err) => {
                self.emit(ShubGoEvent::Error {
                    code: "bind_failed".to_string(),
                    message: format!("cannot open transfer ports: {err}"),
                });
                self.set_state(SessionState::Failed);
                return Err(CoreError::Io {
                    detail: err.to_string(),
                });
            }
        };

        let web_port = web.local_addr().map(|a| a.port()).unwrap_or(self.config.web_port);
        let tcp_port = fast.local_addr().map(|a| a.port()).unwrap_or(self.config.tcp_port);
        let web_events = web.event_sender();

        let cancel = CancellationToken::new();
        let web_shutdown = web.shutdown_token();
        let fast_shutdown = fast.shutdown_token();
        let cancel_bg = cancel.clone();

        let folder = match &mode {
            SendMode::EncryptedZipStream { archive_name } => archive_name
                .trim_end_matches(".zip")
                .to_string(),
            SendMode::Direct => format!("ShubGO_{}", &session_id[..session_id.len().min(8)]),
        };

        let send_session = Arc::new(FastSendSession {
            session_id: session_id.clone(),
            token: token.clone(),
            folder,
            mode,
            files: send_files,
            keypair,
        });

        let inner_for_events = Arc::clone(self);
        let sid_for_events = session_id.clone();
        let send_events: FastEventCb = Arc::new(move |event| match event {
            FastEvent::Progress {
                bytes_done,
                bytes_total,
                file_name,
            } => {
                let _ = web_events.send(WebEvent::Progress {
                    session_id: sid_for_events.clone(),
                    file_name: file_name.clone(),
                    bytes_done,
                    bytes_total,
                    speed_bps: 0,
                });
                inner_for_events.emit(ShubGoEvent::Progress {
                    session_id: sid_for_events.clone(),
                    file_name,
                    bytes_done,
                    bytes_total,
                    speed_bps: 0,
                })
            }
            FastEvent::Completed { .. } => {
                inner_for_events.set_state(SessionState::Completed)
            }
            FastEvent::Failed { message } => {
                inner_for_events.emit(ShubGoEvent::Error {
                    code: "fast_send".to_string(),
                    message,
                });
                inner_for_events.set_state(SessionState::Failed);
            }
        });

        self.runtime.spawn(async move { web.run().await });
        self.runtime.spawn(async move { fast.run(send_session, send_events).await });
        self.runtime.spawn(async move {
            cancel_bg.cancelled().await;
            web_shutdown.cancel();
            fast_shutdown.cancel();
        });

        self.install_session(session_id.clone(), cancel)?;
        self.set_state(SessionState::Advertising);

        let net = self.network_info();
        let url = build_smart_link(
            &net.host_ip,
            web_port,
            &token,
            tcp_port,
            &net.hotspot_ssid,
            &net.hotspot_pass,
            &public_key_hex,
        );

        self.emit(ShubGoEvent::SmartQrCode {
            url,
            host_ip: net.host_ip,
            web_port,
            tcp_port,
            public_key: public_key_hex,
        });

        Ok(())
    }

    /// Protocol #1 receive: connects to the sender described by a scanned
    /// ShubGO smart link and pulls the files (direct streams or encrypted ZIP).
    pub(crate) fn start_shubgo_receive(self: &Arc<Self>, raw_qr: String) -> Result<(), CoreError> {
        let payload = parse_qr_payload(&raw_qr).map_err(|message| CoreError::InvalidQr {
            detail: message,
        })?;

        let QrPayload::ShubGoSmartLink {
            host,
            token,
            tcp_port,
            public_key,
            ..
        } = payload
        else {
            return Err(CoreError::InvalidQr {
                detail: "QR code is not a ShubGO smart link".to_string(),
            });
        };

        let pubkey_bytes = match public_key.as_deref().and_then(hex_to_32) {
            Some(bytes) => bytes,
            None => {
                return Err(CoreError::InvalidQr {
                    detail: "ShubGO link has no valid sender public key".to_string(),
                })
            }
        };

        // Scanning a QR while the universal receiver is active replaces the session.
        self.stop_session();

        let cancel = CancellationToken::new();
        let session_id = token.clone();
        self.install_session(session_id.clone(), cancel.clone())?;
        self.set_state(SessionState::Receiving);

        let inner_for_events = Arc::clone(self);
        let sid_for_events = session_id.clone();
        let events: FastEventCb = Arc::new(move |event| match event {
            FastEvent::Progress {
                bytes_done,
                bytes_total,
                file_name,
            } => inner_for_events.emit(ShubGoEvent::Progress {
                session_id: sid_for_events.clone(),
                file_name,
                bytes_done,
                bytes_total,
                speed_bps: 0,
            }),
            FastEvent::Completed { .. } => {}
            FastEvent::Failed { message } => {
                inner_for_events.emit(ShubGoEvent::Error {
                    code: "fast_receive".to_string(),
                    message,
                });
                inner_for_events.set_state(SessionState::Failed);
            }
        });

        let cfg = ReceiveConfig {
            host,
            port: tcp_port,
            token,
            server_public_key: Some(pubkey_bytes),
            download_dir: PathBuf::from(&self.config.download_dir),
            events,
        };

        let inner = Arc::clone(self);
        self.runtime.spawn(async move {
            match shubgo_fast::receive(cfg, cancel).await {
                Ok(outcome) => {
                    let files = outcome
                        .files
                        .iter()
                        .map(|f| ReceivedFile {
                            name: f.name.clone(),
                            path: f.path.to_string_lossy().into_owned(),
                            size: f.size,
                        })
                        .collect();
                    let directory = outcome.folder.to_string_lossy().into_owned();
                    inner.emit(ShubGoEvent::FilesReady {
                        session_id: outcome.session_id,
                        directory,
                        files,
                    });
                    inner.set_state(SessionState::Completed);
                }
                Err(err) => {
                    inner.emit(ShubGoEvent::Error {
                        code: "fast_receive".to_string(),
                        message: format!("{err:#}"),
                    });
                    inner.set_state(SessionState::Failed);
                }
            }
        });

        Ok(())
    }

    // ------------------------------------------------------------------
    // Protocol #2: Quick Share radar / universal receiver
    // ------------------------------------------------------------------

    pub(crate) fn start_quickshare_radar(self: &Arc<Self>) -> Result<(), CoreError> {
        self.ensure_idle()?;
        let cancel = CancellationToken::new();
        self.install_session("quickshare-radar".to_string(), cancel.clone())?;
        self.spawn_quickshare(QuickShareMode::Radar, cancel);
        self.set_state(SessionState::Discovering);
        Ok(())
    }

    pub(crate) fn start_universal_receive(self: &Arc<Self>) -> Result<(), CoreError> {
        self.ensure_idle()?;
        let cancel = CancellationToken::new();
        self.install_session("universal-receive".to_string(), cancel.clone())?;
        self.spawn_quickshare(QuickShareMode::UniversalReceive, cancel);
        self.set_state(SessionState::Advertising);
        Ok(())
    }

    pub(crate) fn notify_ble_activity(&self) {
        let _ = self.ble_signal.send(());
    }

    /// The 24-byte BLE service data that the Kotlin advertiser puts on the air.
    pub(crate) fn ble_service_data(&self) -> Vec<u8> {
        shubgo_quickshare::BLE_SERVICE_DATA.to_vec()
    }

    /// Raw BLE advertisement forwarded by the Android scanner.
    pub(crate) fn notify_ble_advertisement(
        &self,
        _address: String,
        service_data: Vec<u8>,
    ) -> Result<(), CoreError> {
        let looks_like_quick_share = service_data.len() >= 2
            && service_data[0] == 0xFC
            && service_data[1] == 0x12;
        let exact = service_data.as_slice() == shubgo_quickshare::BLE_SERVICE_DATA.as_slice();
        if looks_like_quick_share || exact {
            let _ = self.ble_signal.send(());
        }
        Ok(())
    }

    /// Protocol #2 send: hands the files (or a plain ZIP for >30 files) to the
    /// Quick Share engine that connects to the chosen discovered device.
    pub(crate) fn send_quickshare(
        &self,
        device_id: String,
        files: Vec<String>,
    ) -> Result<(), CoreError> {
        if files.is_empty() {
            return Err(CoreError::InvalidArgument {
                detail: "no files selected".to_string(),
            });
        }

        let device = self
            .qs_devices
            .lock()
            .ok()
            .and_then(|map| map.get(&device_id).cloned())
            .ok_or_else(|| CoreError::InvalidArgument {
                detail: format!("Quick Share device not found: {device_id}"),
            })?;

        let send_tx = self
            .qs_send
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
            .ok_or_else(|| CoreError::Internal {
                detail: "Quick Share radar is not running".to_string(),
            })?;

        let mut manifest_files = Vec::with_capacity(files.len());
        for path in &files {
            let meta = std::fs::metadata(path).map_err(|e| CoreError::Io {
                detail: format!("{path}: {e}"),
            })?;
            if !meta.is_file() {
                return Err(CoreError::InvalidArgument {
                    detail: format!("not a regular file: {path}"),
                });
            }
            manifest_files.push(crate::batch_pipeline::ManifestFile {
                path: path.clone(),
                size: meta.len(),
            });
        }
        let manifest = TransferManifest {
            files: manifest_files,
            is_folder: false,
        };
        let qs_plan = plan(ReceiverKind::QuickShare, &manifest);
        if qs_plan.session_encryption {
            // The dispatcher never applies ShubGO encryption to Quick Share.
            log::warn!("unexpected session encryption flag for Quick Share plan");
        }

        let paths_to_send: Vec<String> = match qs_plan.mode {
            crate::batch_pipeline::PackMode::PlainZip => {
                // > 30 files: pack into an ordinary password-less ZIP so the
                // native Quick Share receiver gets a single archive.
                let archive_name = qs_plan
                    .archive_name
                    .clone()
                    .unwrap_or_else(crate::batch_pipeline::archive_name_today);
                let out_dir = PathBuf::from(&self.config.download_dir).join("_outbox");
                let archive_path = out_dir.join(&archive_name);
                let src_paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
                self.runtime
                    .block_on(shubgo_quickshare::zip_export::pack_files_to_zip(
                        &src_paths,
                        &archive_path,
                    ))
                    .map_err(|e| CoreError::Io {
                        detail: format!("cannot pack archive: {e}"),
                    })?;
                vec![archive_path.to_string_lossy().into_owned()]
            }
            _ => files,
        };

        let info = SendInfo {
            id: device.id.clone(),
            name: device.name.clone(),
            addr: device.address.clone(),
            ob: OutboundPayload::Files(paths_to_send),
        };
        send_tx.try_send(info).map_err(|e| CoreError::Internal {
            detail: format!("Quick Share send queue: {e}"),
        })?;
        Ok(())
    }

    /// Accepts or rejects an inbound Quick Share transfer (4-digit PIN card).
    pub(crate) fn respond_quickshare(
        &self,
        session_id: String,
        accept: bool,
    ) -> Result<(), CoreError> {
        let sender = self
            .qs_messages
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
            .ok_or_else(|| CoreError::Internal {
                detail: "Quick Share is not running".to_string(),
            })?;
        let action = if accept {
            ChannelAction::AcceptTransfer
        } else {
            ChannelAction::RejectTransfer
        };
        let _ = sender.send(ChannelMessage {
            id: session_id,
            direction: ChannelDirection::FrontToLib,
            action: Some(action),
            rtype: None,
            state: None,
            meta: None,
        });
        Ok(())
    }

    fn spawn_quickshare(self: &Arc<Self>, mode: QuickShareMode, cancel: CancellationToken) {
        let inner = Arc::clone(self);
        self.runtime.spawn(async move {
            run_quickshare(inner, mode, cancel).await;
        });
    }

    // ------------------------------------------------------------------
    // QR scanning and helpers
    // ------------------------------------------------------------------

    pub(crate) fn scan_qr_payload(&self, raw_qr: String) -> Result<QrScanResult, CoreError> {
        let payload = parse_qr_payload(&raw_qr).map_err(|message| {
            self.emit(ShubGoEvent::Error {
                code: "invalid_qr".to_string(),
                message: message.clone(),
            });
            CoreError::InvalidQr { detail: message }
        })?;

        let kind = payload.kind();
        let summary = payload.summary();
        self.emit(ShubGoEvent::QrParsed {
            kind,
            summary: summary.clone(),
        });

        if let Ok(mut guard) = self.pending_qr.lock() {
            *guard = Some(payload.clone());
        }

        self.set_state(SessionState::Connecting);

        let result = match payload {
            QrPayload::ShubGoSmartLink {
                host,
                web_port,
                token,
                tcp_port,
                ssid,
                pass,
                public_key,
            } => QrScanResult {
                kind,
                summary,
                host: Some(host),
                port: Some(web_port),
                token: Some(token),
                tcp_port: Some(tcp_port),
                ssid,
                pass,
                public_key,
            },
            QrPayload::QuickShareKey { key } => {
                // Decode the QR key and derive the mDNS advertising token with
                // HKDF-SHA256 so the sender (showing the QR) can find us.
                let qr_key = shubgo_quickshare::qr::QuickShareQrKey::from_key_bytes(&key)
                    .map_err(|e| {
                        let message = format!("Invalid Quick Share QR key: {e}");
                        self.emit(ShubGoEvent::Error {
                            code: "invalid_qr".to_string(),
                            message: message.clone(),
                        });
                        CoreError::InvalidQr { detail: message }
                    })?;
                if let Ok(mut guard) = self.qs_qr_token.lock() {
                    *guard = Some(qr_key.advertising_token.to_vec());
                }
                QrScanResult {
                    kind,
                    summary,
                    host: Some("quickshare.google".to_string()),
                    port: None,
                    token: Some(to_hex(&qr_key.advertising_token)),
                    tcp_port: None,
                    ssid: None,
                    pass: None,
                    public_key: Some(to_hex(&qr_key.public_key_x)),
                }
            }
        };

        Ok(result)
    }

    /// The parsed target of the last scanned QR code (stage 2: used by the TCP client).
    #[allow(dead_code)]
    pub(crate) fn pending_qr(&self) -> Option<QrPayload> {
        self.pending_qr.lock().ok().and_then(|guard| guard.clone())
    }
}

// ----------------------------------------------------------------------
// Quick Share task
// ----------------------------------------------------------------------

async fn run_quickshare(inner: Arc<CoreInner>, mode: QuickShareMode, cancel: CancellationToken) {
    let download_dir = PathBuf::from(&inner.config.download_dir);
    let mut engine = QuickShareEngine::new(
        Visibility::Visible,
        Some(0),
        Some(download_dir),
        inner.config.device_name.clone(),
    );

    // If the user scanned a Quick Share QR code, advertise the derived token
    // in the mDNS endpoint info so the QR owner discovers this device.
    if let Ok(token) = inner.qs_qr_token.lock() {
        if let Some(token) = token.clone() {
            engine.set_qr_token(Some(token));
        }
    }

    let (send_tx, _ble_rx) = match engine.run().await {
        Ok(handles) => handles,
        Err(err) => {
            inner.emit(ShubGoEvent::Error {
                code: "quickshare_start".to_string(),
                message: err.to_string(),
            });
            inner.set_state(SessionState::Failed);
            return;
        }
    };

    if let Ok(mut guard) = inner.qs_send.lock() {
        *guard = Some(send_tx);
    }
    if let Ok(mut guard) = inner.qs_messages.lock() {
        *guard = Some(engine.message_sender.clone());
    }
    if let Ok(mut guard) = inner.qs_devices.lock() {
        guard.clear();
    }

    let (discovery_tx, mut discovery_rx) = broadcast::channel::<EndpointInfo>(64);
    if let Err(err) = engine.discovery(discovery_tx) {
        inner.emit(ShubGoEvent::Error {
            code: "quickshare_discovery".to_string(),
            message: err.to_string(),
        });
    }

    let mut messages = engine.message_sender.subscribe();
    let mut ble_rx = inner.ble_signal.subscribe();

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                engine.stop().await;
                break;
            }
            event = discovery_rx.recv() => match event {
                Ok(info) => {
                    apply_discovery_event(&inner, info);
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    log::warn!("quickshare discovery lagged, skipped {skipped} events");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            message = messages.recv() => match message {
                Ok(msg) => apply_channel_message(&inner, msg),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
            ble = ble_rx.recv() => {
                if ble.is_ok() {
                    let _ = engine.ble_signal();
                }
            }
        }
    }

    // The session is over: drop the handles so late send requests fail cleanly.
    if let Ok(mut guard) = inner.qs_send.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = inner.qs_messages.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = inner.qs_devices.lock() {
        guard.clear();
    }

    if mode == QuickShareMode::Radar || mode == QuickShareMode::UniversalReceive {
        log::debug!("quickshare task finished");
    }
}

fn apply_discovery_event(inner: &CoreInner, info: EndpointInfo) {
    let Ok(mut devices) = inner.qs_devices.lock() else {
        return;
    };
    if info.present == Some(false) || info.name.is_none() {
        devices.remove(&info.id);
        drop(devices);
        inner.emit(ShubGoEvent::DeviceRemoved { id: info.id });
        return;
    }

    let device = NearbyDevice {
        id: info.id.clone(),
        name: info.name.unwrap_or_else(|| "Quick Share".to_string()),
        device_type: format!("{:?}", info.rtype.unwrap_or(DeviceType::Unknown)),
        address: info.id.clone(),
        transport: "mdns".to_string(),
    };
    devices.insert(info.id, device);
    let snapshot: Vec<NearbyDevice> = devices.values().cloned().collect();
    drop(devices);
    inner.emit(ShubGoEvent::DevicesFound { devices: snapshot });
}

fn apply_channel_message(inner: &CoreInner, msg: ChannelMessage) {
    if msg.direction != ChannelDirection::LibToFront {
        return;
    }

    if let Some(meta) = &msg.meta {
        if let Some(pin) = &meta.pin_code {
            if matches!(msg.state, Some(QuickState::WaitingForUserConsent)) {
                inner.emit(ShubGoEvent::PinCode {
                    session_id: msg.id.clone(),
                    pin: pin.clone(),
                    device_name: meta
                        .source
                        .as_ref()
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| "Quick Share".to_string()),
                });
                inner.set_state(SessionState::WaitingForConfirmation);
            }
        }

        if meta.total_bytes > 0 {
            inner.emit(ShubGoEvent::Progress {
                session_id: msg.id.clone(),
                file_name: meta.files.as_ref().and_then(|f| f.first().cloned()),
                bytes_done: meta.ack_bytes,
                bytes_total: meta.total_bytes,
                speed_bps: 0,
            });
        }

        if matches!(msg.state, Some(QuickState::Finished)) {
            let directory = meta.destination.clone().unwrap_or_default();
            let files = meta
                .files
                .clone()
                .unwrap_or_default()
                .into_iter()
                .map(|name| ReceivedFile {
                    path: if directory.is_empty() {
                        name.clone()
                    } else {
                        format!("{directory}/{name}")
                    },
                    name,
                    size: 0,
                })
                .collect();
            inner.emit(ShubGoEvent::FilesReady {
                session_id: msg.id.clone(),
                directory,
                files,
            });
            inner.set_state(SessionState::Completed);
        }
    }

    if let Some(state) = msg.state {
        let mapped = match state {
            QuickState::WaitingForUserConsent => Some(SessionState::WaitingForConfirmation),
            QuickState::ReceivingFiles => Some(SessionState::Receiving),
            QuickState::SendingFiles => Some(SessionState::Sending),
            QuickState::Finished => Some(SessionState::Completed),
            QuickState::Rejected | QuickState::Cancelled => Some(SessionState::Cancelled),
            QuickState::Disconnected => Some(SessionState::Idle),
            _ => None,
        };
        if let Some(state) = mapped {
            inner.set_state(state);
        }
    }
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn hex_to_32(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = value.as_bytes();
    for i in 0..32 {
        let hi = (bytes[i * 2] as char).to_digit(16)?;
        let lo = (bytes[i * 2 + 1] as char).to_digit(16)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}
