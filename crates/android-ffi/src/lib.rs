use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use nexus_protocol::{
    AndroidAction, BulkMessage, ConnectionPathType, ControlMessage, DevicePlatform, DeviceRole,
    InputEvent, LockKind, LockState, MouseButtonKind, QualityPreset, ScreenShareStatus,
    TouchAction, UnlockCredential, VideoCodec, VideoPacket,
};
use nexus_transport::{IdentityAndTrust, LatestFrameQueue, NexusSession, NexusTransport};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tracing::{error, info};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    #[error("Transport error: {msg}")]
    Transport { msg: String },
    #[error("Invalid state: {msg}")]
    InvalidState { msg: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiDevicePlatform {
    Windows,
    Android,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiConnectionPathType {
    LanDirect,
    InternetP2P,
    InternetRelay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiQualityPreset {
    Auto,
    UltraLan,
    Balanced,
    LowBandwidth,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiScreenShareStatus {
    Active,
    Stopped,
    NeedsConsent,
    Error { msg: String },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiLanPeerInfo {
    pub endpoint_id: String,
    pub device_name: String,
    pub platform: FfiDevicePlatform,
    pub addrs: Vec<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiTrustedPeer {
    pub endpoint_id: String,
    pub device_name: String,
    pub role: String,
    pub paired_at_ms: u64,
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiMouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiTouchAction {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiAndroidAction {
    Back,
    Home,
    Recents,
    Notifications,
    PowerDialog,
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiLockKind {
    Unlocked,
    SwipeOnly,
    Pin,
    Password,
    Pattern3x3,
    Unknown,
}

#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum FfiVideoCodec {
    H264AnnexB,
    Jpeg,
    BgraRaw,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiVideoFrame {
    pub codec: FfiVideoCodec,
    pub width: u32,
    pub height: u32,
    pub timestamp_us: u64,
    pub is_keyframe: bool,
    pub sequence: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiControlEvent {
    RequestKeyframe,
    WakeScreen,
    QueryLockState,
    RequestStartScreenShare,
    ScreenShareStatus { status: FfiScreenShareStatus },
    SetQualityPreset { preset: FfiQualityPreset },
    LinkMetrics {
        path_type: FfiConnectionPathType,
        rtt_ms: u32,
    },
    UnlockWithSwipe { auto_start_screen_share: bool },
    UnlockWithPin {
        pin: String,
        auto_start_screen_share: bool,
    },
    UnlockWithPassword {
        password: String,
        auto_start_screen_share: bool,
    },
    UnlockWithPattern {
        dots: Vec<u8>,
        auto_start_screen_share: bool,
    },
    Touch {
        pointer_id: u32,
        action: FfiTouchAction,
        x_norm: f32,
        y_norm: f32,
    },
    Key {
        scan_code: u32,
        vk_code: u32,
        pressed: bool,
        text: Option<String>,
    },
    GlobalAction { action: FfiAndroidAction },
    LockState {
        is_locked: bool,
        screen_on: bool,
        lock_kind: FfiLockKind,
    },
    UnlockResult {
        unlocked: bool,
        message: Option<String>,
    },
}

#[uniffi::export(callback_interface)]
pub trait SessionListener: Send + Sync {
    fn on_connected(
        &self,
        session: Arc<NexusSessionHandle>,
        remote_id: String,
        remote_name: String,
        remote_platform: FfiDevicePlatform,
        path_type: FfiConnectionPathType,
    );
    fn on_control_event(&self, event: FfiControlEvent);
    fn on_video_frame(&self, frame: FfiVideoFrame);
    fn on_clipboard(&self, mime: String, text: String);
    fn on_file_offer(&self, transfer_id: u64, filename: String, size_bytes: u64, sha256_hex: String);
    fn on_file_chunk(&self, transfer_id: u64, offset: u64, data: Vec<u8>);
    fn on_file_complete(&self, transfer_id: u64, ok: bool, error: Option<String>);
    fn on_disconnected(&self, reason: String);
}

#[derive(uniffi::Object)]
pub struct NexusSessionHandle {
    ctrl_tx: mpsc::UnboundedSender<ControlMessage>,
    video_queue: Arc<LatestFrameQueue>,
    bulk_tx: mpsc::UnboundedSender<BulkMessage>,
    close_tx: mpsc::UnboundedSender<()>,
}

#[uniffi::export]
impl NexusSessionHandle {
    pub fn send_mouse_move(&self, x_norm: f32, y_norm: f32) {
        let _ = self
            .ctrl_tx
            .send(ControlMessage::Input(InputEvent::MouseMove { x_norm, y_norm }));
    }

    pub fn send_mouse_button(
        &self,
        button: FfiMouseButton,
        pressed: bool,
        x_norm: f32,
        y_norm: f32,
    ) {
        let btn = match button {
            FfiMouseButton::Left => MouseButtonKind::Left,
            FfiMouseButton::Right => MouseButtonKind::Right,
            FfiMouseButton::Middle => MouseButtonKind::Middle,
        };
        let _ = self
            .ctrl_tx
            .send(ControlMessage::Input(InputEvent::MouseButton {
                button: btn,
                pressed,
                x_norm,
                y_norm,
            }));
    }

    pub fn send_mouse_wheel(&self, delta_x: f32, delta_y: f32) {
        let _ = self
            .ctrl_tx
            .send(ControlMessage::Input(InputEvent::MouseWheel {
                delta_x,
                delta_y,
            }));
    }

    pub fn send_key(&self, scan_code: u32, vk_code: u32, pressed: bool, text: Option<String>) {
        let _ = self.ctrl_tx.send(ControlMessage::Input(InputEvent::KeyEvent {
            scan_code,
            vk_code,
            pressed,
            text,
        }));
    }

    pub fn send_touch_event(
        &self,
        pointer_id: u32,
        action: FfiTouchAction,
        x_norm: f32,
        y_norm: f32,
    ) {
        let act = match action {
            FfiTouchAction::Down => TouchAction::Down,
            FfiTouchAction::Move => TouchAction::Move,
            FfiTouchAction::Up => TouchAction::Up,
            FfiTouchAction::Cancel => TouchAction::Cancel,
        };
        let _ = self
            .ctrl_tx
            .send(ControlMessage::Input(InputEvent::TouchEvent {
                pointer_id,
                action: act,
                x_norm,
                y_norm,
            }));
    }

    pub fn send_android_global_action(&self, action: FfiAndroidAction) {
        let act = match action {
            FfiAndroidAction::Back => AndroidAction::Back,
            FfiAndroidAction::Home => AndroidAction::Home,
            FfiAndroidAction::Recents => AndroidAction::Recents,
            FfiAndroidAction::Notifications => AndroidAction::Notifications,
            FfiAndroidAction::PowerDialog => AndroidAction::PowerDialog,
        };
        let _ = self
            .ctrl_tx
            .send(ControlMessage::Input(InputEvent::AndroidGlobalAction(act)));
    }

    pub fn send_wake_screen(&self) {
        let _ = self.ctrl_tx.send(ControlMessage::WakeScreen);
    }

    pub fn send_query_lock_state(&self) {
        let _ = self.ctrl_tx.send(ControlMessage::QueryLockState);
    }

    pub fn send_unlock_swipe(&self) {
        let _ = self
            .ctrl_tx
            .send(ControlMessage::UnlockAttempt(UnlockCredential::SwipeOnly));
    }

    pub fn send_unlock_pin(&self, pin: String) -> Result<(), FfiError> {
        let cred = UnlockCredential::Pin(pin);
        cred.validate()
            .map_err(|e| FfiError::InvalidState { msg: e.to_string() })?;
        let _ = self.ctrl_tx.send(ControlMessage::UnlockAttempt(cred));
        Ok(())
    }

    pub fn send_unlock_password(&self, password: String) -> Result<(), FfiError> {
        let cred = UnlockCredential::Password(password);
        cred.validate()
            .map_err(|e| FfiError::InvalidState { msg: e.to_string() })?;
        let _ = self.ctrl_tx.send(ControlMessage::UnlockAttempt(cred));
        Ok(())
    }

    pub fn send_unlock_pattern(&self, dots: Vec<u8>) -> Result<(), FfiError> {
        let cred = UnlockCredential::Pattern3x3(dots);
        cred.validate()
            .map_err(|e| FfiError::InvalidState { msg: e.to_string() })?;
        let _ = self.ctrl_tx.send(ControlMessage::UnlockAttempt(cred));
        Ok(())
    }

    pub fn send_unlock_request_swipe(&self, auto_start_screen_share: bool) {
        let _ = self.ctrl_tx.send(ControlMessage::UnlockRequest {
            credential: UnlockCredential::SwipeOnly,
            auto_start_screen_share,
        });
    }

    pub fn send_unlock_request_pin(
        &self,
        pin: String,
        auto_start_screen_share: bool,
    ) -> Result<(), FfiError> {
        let cred = UnlockCredential::Pin(pin);
        cred.validate()
            .map_err(|e| FfiError::InvalidState { msg: e.to_string() })?;
        let _ = self.ctrl_tx.send(ControlMessage::UnlockRequest {
            credential: cred,
            auto_start_screen_share,
        });
        Ok(())
    }

    pub fn send_unlock_request_password(
        &self,
        password: String,
        auto_start_screen_share: bool,
    ) -> Result<(), FfiError> {
        let cred = UnlockCredential::Password(password);
        cred.validate()
            .map_err(|e| FfiError::InvalidState { msg: e.to_string() })?;
        let _ = self.ctrl_tx.send(ControlMessage::UnlockRequest {
            credential: cred,
            auto_start_screen_share,
        });
        Ok(())
    }

    pub fn send_unlock_request_pattern(
        &self,
        dots: Vec<u8>,
        auto_start_screen_share: bool,
    ) -> Result<(), FfiError> {
        let cred = UnlockCredential::Pattern3x3(dots);
        cred.validate()
            .map_err(|e| FfiError::InvalidState { msg: e.to_string() })?;
        let _ = self.ctrl_tx.send(ControlMessage::UnlockRequest {
            credential: cred,
            auto_start_screen_share,
        });
        Ok(())
    }

    pub fn send_request_start_screen_share(&self) {
        let _ = self.ctrl_tx.send(ControlMessage::RequestStartScreenShare);
    }

    pub fn send_screen_share_status(&self, status: FfiScreenShareStatus) {
        let st = match status {
            FfiScreenShareStatus::Active => ScreenShareStatus::Active,
            FfiScreenShareStatus::Stopped => ScreenShareStatus::Stopped,
            FfiScreenShareStatus::NeedsConsent => ScreenShareStatus::NeedsConsent,
            FfiScreenShareStatus::Error { msg } => ScreenShareStatus::Error(msg),
        };
        let _ = self
            .ctrl_tx
            .send(ControlMessage::ScreenShareStatusReport(st));
    }

    pub fn send_set_quality_preset(&self, preset: FfiQualityPreset) {
        let qp = match preset {
            FfiQualityPreset::Auto => QualityPreset::Auto,
            FfiQualityPreset::UltraLan => QualityPreset::UltraLan,
            FfiQualityPreset::Balanced => QualityPreset::Balanced,
            FfiQualityPreset::LowBandwidth => QualityPreset::LowBandwidth,
        };
        let _ = self.ctrl_tx.send(ControlMessage::SetQualityPreset(qp));
    }

    pub fn send_sas(&self) {
        let _ = self.ctrl_tx.send(ControlMessage::SendSas);
    }

    pub fn send_request_keyframe(&self) {
        let _ = self.ctrl_tx.send(ControlMessage::RequestKeyframe);
    }

    pub fn send_lock_state(&self, is_locked: bool, screen_on: bool, lock_kind: FfiLockKind) {
        let lk = match lock_kind {
            FfiLockKind::Unlocked => LockKind::Unlocked,
            FfiLockKind::SwipeOnly => LockKind::SwipeOnly,
            FfiLockKind::Pin => LockKind::Pin,
            FfiLockKind::Password => LockKind::Password,
            FfiLockKind::Pattern3x3 => LockKind::Pattern3x3,
            FfiLockKind::Unknown => LockKind::Unknown,
        };
        let _ = self.ctrl_tx.send(ControlMessage::LockStateReport(LockState {
            is_locked,
            screen_on,
            lock_kind: lk,
        }));
    }

    pub fn send_unlock_result(&self, unlocked: bool, message: Option<String>) {
        let _ = self
            .ctrl_tx
            .send(ControlMessage::UnlockResult { unlocked, message });
    }

    pub fn send_video_frame(
        &self,
        codec: FfiVideoCodec,
        width: u32,
        height: u32,
        timestamp_us: u64,
        is_keyframe: bool,
        sequence: u64,
        data: Vec<u8>,
    ) {
        let c = match codec {
            FfiVideoCodec::H264AnnexB => VideoCodec::H264AnnexB,
            FfiVideoCodec::Jpeg => VideoCodec::Jpeg,
            FfiVideoCodec::BgraRaw => VideoCodec::BgraRaw,
        };
        let _ = self.video_queue.push(VideoPacket {
            codec: c,
            width,
            height,
            timestamp_us,
            is_keyframe,
            sequence,
            data,
        });
    }

    pub fn send_clipboard(&self, text: String) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let _ = self.bulk_tx.send(BulkMessage::ClipboardSync {
            mime: "text/plain".into(),
            text,
            timestamp_ms: ts,
        });
    }

    pub fn send_file_offer(
        &self,
        transfer_id: u64,
        filename: String,
        size_bytes: u64,
        sha256_hex: String,
    ) {
        let _ = self.bulk_tx.send(BulkMessage::FileOffer {
            transfer_id,
            filename,
            size_bytes,
            sha256_hex,
        });
    }

    pub fn send_file_accept(&self, transfer_id: u64, accepted: bool) {
        let _ = self.bulk_tx.send(BulkMessage::FileAccept {
            transfer_id,
            accepted,
        });
    }

    pub fn send_file_chunk(&self, transfer_id: u64, offset: u64, data: Vec<u8>) {
        let _ = self.bulk_tx.send(BulkMessage::FileChunk {
            transfer_id,
            offset,
            data,
        });
    }

    pub fn send_file_complete(&self, transfer_id: u64, ok: bool, error: Option<String>) {
        let _ = self.bulk_tx.send(BulkMessage::FileComplete {
            transfer_id,
            ok,
            error,
        });
    }

    pub fn disconnect(&self) {
        let _ = self.close_tx.send(());
    }
}

#[derive(uniffi::Object)]
pub struct NexusNode {
    rt: Arc<Runtime>,
    transport: Arc<NexusTransport>,
}

#[uniffi::export]
impl NexusNode {
    #[uniffi::constructor]
    pub fn new(data_dir: String, device_name: String) -> Result<Arc<Self>, FfiError> {
        Self::new_with_relay(data_dir, device_name, None)
    }

    #[uniffi::constructor]
    pub fn new_with_relay(
        data_dir: String,
        device_name: String,
        custom_relay_url: Option<String>,
    ) -> Result<Arc<Self>, FfiError> {
        let rt = Arc::new(
            Runtime::new().map_err(|e| FfiError::Transport { msg: e.to_string() })?,
        );
        let store = Arc::new(
            IdentityAndTrust::load_or_create(&data_dir)
                .map_err(|e| FfiError::Transport { msg: e.to_string() })?,
        );
        let transport = rt
            .block_on(NexusTransport::bind_with_relay(
                device_name,
                DeviceRole::Android,
                store,
                custom_relay_url.as_deref(),
            ))
            .map_err(|e| FfiError::Transport { msg: e.to_string() })?;

        Ok(Arc::new(Self {
            rt,
            transport: Arc::new(transport),
        }))
    }

    pub fn endpoint_id(&self) -> String {
        self.transport.endpoint_id().to_string()
    }

    pub fn generate_pairing_code(&self) -> String {
        self.rt.block_on(self.transport.store.generate_pairing_code())
    }

    pub fn list_lan_peers(&self) -> Vec<FfiLanPeerInfo> {
        self.rt
            .block_on(self.transport.list_lan_peers())
            .into_iter()
            .map(|p| FfiLanPeerInfo {
                endpoint_id: p.endpoint_id,
                device_name: p.device_name,
                platform: match p.platform {
                    DevicePlatform::Windows => FfiDevicePlatform::Windows,
                    DevicePlatform::Android => FfiDevicePlatform::Android,
                },
                addrs: p.addrs.into_iter().map(|a| a.to_string()).collect(),
            })
            .collect()
    }

    pub fn list_trusted_peers(&self) -> Vec<FfiTrustedPeer> {
        self.rt
            .block_on(self.transport.store.list_trusted())
            .into_iter()
            .map(|p| FfiTrustedPeer {
                endpoint_id: p.endpoint_id,
                device_name: p.device_name,
                role: format!("{:?}", p.role),
                paired_at_ms: p.paired_at_ms,
            })
            .collect()
    }

    pub fn remove_trusted_peer(&self, endpoint_id: String) -> bool {
        self.rt
            .block_on(self.transport.store.remove_trusted(&endpoint_id))
            .unwrap_or(false)
    }

    pub fn connect(
        &self,
        remote_id: String,
        pairing_code: Option<String>,
        optional_direct_addrs: Option<Vec<String>>,
        listener: Box<dyn SessionListener>,
    ) -> Result<Arc<NexusSessionHandle>, FfiError> {
        let parsed_addrs: Option<Vec<SocketAddr>> = optional_direct_addrs.map(|list| {
            list.into_iter()
                .filter_map(|s| s.parse::<SocketAddr>().ok())
                .collect()
        });
        let session = self
            .rt
            .block_on(
                self.transport
                    .connect_by_id(&remote_id, pairing_code, parsed_addrs),
            )
            .map_err(|e| FfiError::Transport { msg: e.to_string() })?;
        let listener: Arc<dyn SessionListener> = Arc::from(listener);
        Ok(spawn_session_loops(&self.rt, session, listener))
    }

    pub fn start_accept_loop(&self, listener: Box<dyn SessionListener>) {
        let transport = self.transport.clone();
        let rt = self.rt.clone();
        let listener: Arc<dyn SessionListener> = Arc::from(listener);
        self.rt.spawn(async move {
            loop {
                match transport.accept().await {
                    Ok(Some(session)) => {
                        info!(remote = %session.remote_id, "Accepted incoming session on Android");
                        let handle = spawn_session_loops(&rt, session, listener.clone());
                        drop(handle);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        error!(%e, "Accept error");
                    }
                }
            }
        });
    }

    pub fn shutdown(&self) {
        self.rt.block_on(self.transport.close());
    }
}

fn spawn_session_loops(
    rt: &Arc<Runtime>,
    session: NexusSession,
    listener: Arc<dyn SessionListener>,
) -> Arc<NexusSessionHandle> {
    let (ctrl_tx_in, mut ctrl_tx_out) = mpsc::unbounded_channel::<ControlMessage>();
    let video_queue = LatestFrameQueue::new();
    let (bulk_tx_in, mut bulk_tx_out) = mpsc::unbounded_channel::<BulkMessage>();
    let (close_tx, mut close_rx) = mpsc::unbounded_channel::<()>();

    let handle = Arc::new(NexusSessionHandle {
        ctrl_tx: ctrl_tx_in,
        video_queue: video_queue.clone(),
        bulk_tx: bulk_tx_in,
        close_tx,
    });

    let remote_id = session.remote_id.to_string();
    let remote_name = session.remote_name.clone();
    let remote_platform = match session.remote_platform {
        DevicePlatform::Windows => FfiDevicePlatform::Windows,
        DevicePlatform::Android => FfiDevicePlatform::Android,
    };
    let path_type = match session.path_type {
        ConnectionPathType::LanDirect => FfiConnectionPathType::LanDirect,
        ConnectionPathType::InternetP2P => FfiConnectionPathType::InternetP2P,
        ConnectionPathType::InternetRelay => FfiConnectionPathType::InternetRelay,
    };
    listener.on_connected(
        handle.clone(),
        remote_id,
        remote_name,
        remote_platform,
        path_type,
    );

    let mut s_ctrl_tx = session.control_tx;
    let mut s_ctrl_rx = session.control_rx;
    let mut s_vid_tx = session.video_tx;
    let mut s_vid_rx = session.video_rx;
    let mut s_bulk_tx = session.bulk_tx;
    let mut s_bulk_rx = session.bulk_rx;
    let conn = session.connection;

    // Control TX
    rt.spawn(async move {
        while let Some(msg) = ctrl_tx_out.recv().await {
            if s_ctrl_tx.send(&msg).await.is_err() {
                break;
            }
        }
    });

    // Video TX (zero-snowball-lag bounded queue)
    let vq_tx = video_queue.clone();
    let l_vid_drop = listener.clone();
    rt.spawn(async move {
        while let Some(pkt) = vq_tx.pop().await {
            if vq_tx.take_dropped_flag() && !pkt.is_keyframe {
                l_vid_drop.on_control_event(FfiControlEvent::RequestKeyframe);
            }
            if s_vid_tx.send(&pkt).await.is_err() {
                break;
            }
        }
    });

    // Bulk TX
    rt.spawn(async move {
        while let Some(msg) = bulk_tx_out.recv().await {
            if s_bulk_tx.send(&msg).await.is_err() {
                break;
            }
        }
    });

    // Control RX
    let l_ctrl = listener.clone();
    rt.spawn(async move {
        loop {
            match s_ctrl_rx.recv().await {
                Ok(msg) => {
                    if let Some(ev) = map_control_to_ffi(msg) {
                        l_ctrl.on_control_event(ev);
                    }
                }
                Err(e) => {
                    l_ctrl.on_disconnected(e.to_string());
                    break;
                }
            }
        }
    });

    // Video RX
    let l_vid = listener.clone();
    rt.spawn(async move {
        while let Ok(pkt) = s_vid_rx.recv().await {
            l_vid.on_video_frame(FfiVideoFrame {
                codec: match pkt.codec {
                    VideoCodec::H264AnnexB => FfiVideoCodec::H264AnnexB,
                    VideoCodec::Jpeg => FfiVideoCodec::Jpeg,
                    VideoCodec::BgraRaw => FfiVideoCodec::BgraRaw,
                },
                width: pkt.width,
                height: pkt.height,
                timestamp_us: pkt.timestamp_us,
                is_keyframe: pkt.is_keyframe,
                sequence: pkt.sequence,
                data: pkt.data,
            });
        }
    });

    // Bulk RX
    let l_bulk = listener;
    rt.spawn(async move {
        while let Ok(msg) = s_bulk_rx.recv().await {
            match msg {
                BulkMessage::ClipboardSync { mime, text, .. } => {
                    l_bulk.on_clipboard(mime, text);
                }
                BulkMessage::FileOffer {
                    transfer_id,
                    filename,
                    size_bytes,
                    sha256_hex,
                } => {
                    l_bulk.on_file_offer(transfer_id, filename, size_bytes, sha256_hex);
                }
                BulkMessage::FileChunk {
                    transfer_id,
                    offset,
                    data,
                } => {
                    l_bulk.on_file_chunk(transfer_id, offset, data);
                }
                BulkMessage::FileComplete {
                    transfer_id,
                    ok,
                    error,
                } => {
                    l_bulk.on_file_complete(transfer_id, ok, error);
                }
                BulkMessage::FileAccept { .. } => {}
            }
        }
    });

    // Close watcher
    let vq_close = video_queue;
    rt.spawn(async move {
        let _ = close_rx.recv().await;
        vq_close.close();
        conn.close(0u32.into(), b"user disconnected");
    });

    handle
}

fn map_control_to_ffi(msg: ControlMessage) -> Option<FfiControlEvent> {
    match msg {
        ControlMessage::RequestKeyframe => Some(FfiControlEvent::RequestKeyframe),
        ControlMessage::WakeScreen => Some(FfiControlEvent::WakeScreen),
        ControlMessage::QueryLockState => Some(FfiControlEvent::QueryLockState),
        ControlMessage::RequestStartScreenShare => Some(FfiControlEvent::RequestStartScreenShare),
        ControlMessage::ScreenShareStatusReport(st) => {
            Some(FfiControlEvent::ScreenShareStatus {
                status: match st {
                    ScreenShareStatus::Active => FfiScreenShareStatus::Active,
                    ScreenShareStatus::Stopped => FfiScreenShareStatus::Stopped,
                    ScreenShareStatus::NeedsConsent => FfiScreenShareStatus::NeedsConsent,
                    ScreenShareStatus::Error(msg) => FfiScreenShareStatus::Error { msg },
                },
            })
        }
        ControlMessage::SetQualityPreset(qp) => Some(FfiControlEvent::SetQualityPreset {
            preset: match qp {
                QualityPreset::Auto => FfiQualityPreset::Auto,
                QualityPreset::UltraLan => FfiQualityPreset::UltraLan,
                QualityPreset::Balanced => FfiQualityPreset::Balanced,
                QualityPreset::LowBandwidth => FfiQualityPreset::LowBandwidth,
            },
        }),
        ControlMessage::LinkMetrics { path_type, rtt_ms } => Some(FfiControlEvent::LinkMetrics {
            path_type: match path_type {
                ConnectionPathType::LanDirect => FfiConnectionPathType::LanDirect,
                ConnectionPathType::InternetP2P => FfiConnectionPathType::InternetP2P,
                ConnectionPathType::InternetRelay => FfiConnectionPathType::InternetRelay,
            },
            rtt_ms,
        }),
        ControlMessage::UnlockAttempt(ref cred) => map_unlock_cred(cred, false),
        ControlMessage::UnlockRequest {
            ref credential,
            auto_start_screen_share,
        } => map_unlock_cred(credential, auto_start_screen_share),
        ControlMessage::Input(InputEvent::TouchEvent {
            pointer_id,
            action,
            x_norm,
            y_norm,
        }) => Some(FfiControlEvent::Touch {
            pointer_id,
            action: match action {
                TouchAction::Down => FfiTouchAction::Down,
                TouchAction::Move => FfiTouchAction::Move,
                TouchAction::Up => FfiTouchAction::Up,
                TouchAction::Cancel => FfiTouchAction::Cancel,
            },
            x_norm,
            y_norm,
        }),
        ControlMessage::Input(InputEvent::KeyEvent {
            scan_code,
            vk_code,
            pressed,
            text,
        }) => Some(FfiControlEvent::Key {
            scan_code,
            vk_code,
            pressed,
            text,
        }),
        ControlMessage::Input(InputEvent::AndroidGlobalAction(a)) => {
            Some(FfiControlEvent::GlobalAction {
                action: match a {
                    AndroidAction::Back => FfiAndroidAction::Back,
                    AndroidAction::Home => FfiAndroidAction::Home,
                    AndroidAction::Recents => FfiAndroidAction::Recents,
                    AndroidAction::Notifications => FfiAndroidAction::Notifications,
                    AndroidAction::PowerDialog => FfiAndroidAction::PowerDialog,
                },
            })
        }
        ControlMessage::LockStateReport(st) => Some(FfiControlEvent::LockState {
            is_locked: st.is_locked,
            screen_on: st.screen_on,
            lock_kind: match st.lock_kind {
                LockKind::Unlocked => FfiLockKind::Unlocked,
                LockKind::SwipeOnly => FfiLockKind::SwipeOnly,
                LockKind::Pin => FfiLockKind::Pin,
                LockKind::Password => FfiLockKind::Password,
                LockKind::Pattern3x3 => FfiLockKind::Pattern3x3,
                LockKind::Unknown => FfiLockKind::Unknown,
            },
        }),
        ControlMessage::UnlockResult { unlocked, message } => {
            Some(FfiControlEvent::UnlockResult { unlocked, message })
        }
        _ => None,
    }
}

fn map_unlock_cred(cred: &UnlockCredential, auto_start_screen_share: bool) -> Option<FfiControlEvent> {
    match cred {
        UnlockCredential::SwipeOnly => Some(FfiControlEvent::UnlockWithSwipe {
            auto_start_screen_share,
        }),
        UnlockCredential::Pin(pin) => Some(FfiControlEvent::UnlockWithPin {
            pin: pin.clone(),
            auto_start_screen_share,
        }),
        UnlockCredential::Password(password) => Some(FfiControlEvent::UnlockWithPassword {
            password: password.clone(),
            auto_start_screen_share,
        }),
        UnlockCredential::Pattern3x3(dots) => Some(FfiControlEvent::UnlockWithPattern {
            dots: dots.clone(),
            auto_start_screen_share,
        }),
    }
}
