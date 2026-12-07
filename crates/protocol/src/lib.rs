use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Current wire protocol version.
pub const PROTOCOL_VERSION: u16 = 1;

/// ALPN identifier negotiated on iroh QUIC connections.
pub const ALPN: &[u8] = b"nexus-bridge/1";

/// UDP port used for zero-config offline LAN discovery beacons.
pub const LAN_DISCOVERY_PORT: u16 = 41729;

/// Magic header for LAN discovery UDP beacons.
pub const LAN_BEACON_MAGIC: [u8; 4] = *b"NXBR";

/// Maximum allowed single frame payload size (32 MiB).
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Codec(#[from] postcard::Error),
    #[error("Frame too large: {0} bytes (max {MAX_FRAME_BYTES})")]
    FrameTooLarge(usize),
    #[error("Invalid stream kind byte: {0:#x}")]
    InvalidStreamKind(u8),
    #[error("Invalid 3x3 pattern: {0}")]
    InvalidPattern(String),
}

/// Multiplexed stream identifiers sent as the first byte on each QUIC stream.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StreamKind {
    Control = 0x01,
    Video = 0x02,
    Bulk = 0x03,
}

impl TryFrom<u8> for StreamKind {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::Control),
            0x02 => Ok(Self::Video),
            0x03 => Ok(Self::Bulk),
            other => Err(ProtocolError::InvalidStreamKind(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevicePlatform {
    Windows,
    Android,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceRole {
    WindowsService,
    WindowsUi,
    Android,
}

impl DeviceRole {
    pub fn platform(self) -> DevicePlatform {
        match self {
            DeviceRole::WindowsService | DeviceRole::WindowsUi => DevicePlatform::Windows,
            DeviceRole::Android => DevicePlatform::Android,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionPathType {
    LanDirect,
    InternetP2P,
    InternetRelay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualityPreset {
    Auto,
    UltraLan,
    Balanced,
    LowBandwidth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenShareStatus {
    Active,
    Stopped,
    NeedsConsent,
    Error(String),
}

/// UDP broadcast/multicast beacon for zero-internet offline LAN peer discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanDiscoveryBeacon {
    pub magic: [u8; 4],
    pub protocol_version: u16,
    pub endpoint_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub role: DeviceRole,
    pub addrs: Vec<String>,
}

impl LanDiscoveryBeacon {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        Ok(postcard::to_allocvec(self)?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let b: Self = postcard::from_bytes(bytes)?;
        if b.magic != LAN_BEACON_MAGIC || b.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolError::InvalidStreamKind(0));
        }
        Ok(b)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButtonKind {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TouchAction {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AndroidAction {
    Back,
    Home,
    Recents,
    Notifications,
    PowerDialog,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum InputEvent {
    MouseMove {
        x_norm: f32,
        y_norm: f32,
    },
    MouseButton {
        button: MouseButtonKind,
        pressed: bool,
        x_norm: f32,
        y_norm: f32,
    },
    MouseWheel {
        delta_x: f32,
        delta_y: f32,
    },
    KeyEvent {
        scan_code: u32,
        vk_code: u32,
        pressed: bool,
        text: Option<String>,
    },
    TouchEvent {
        pointer_id: u32,
        action: TouchAction,
        x_norm: f32,
        y_norm: f32,
    },
    AndroidGlobalAction(AndroidAction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LockKind {
    Unlocked,
    SwipeOnly,
    Pin,
    Password,
    Pattern3x3,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockState {
    pub is_locked: bool,
    pub screen_on: bool,
    pub lock_kind: LockKind,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub enum UnlockCredential {
    SwipeOnly,
    Pin(String),
    Password(String),
    /// Sequence of dot indices 0..=8 in row-major 3x3 order.
    Pattern3x3(Vec<u8>),
}

impl std::fmt::Debug for UnlockCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnlockCredential::SwipeOnly => write!(f, "UnlockCredential::SwipeOnly"),
            UnlockCredential::Pin(_) => write!(f, "UnlockCredential::Pin([REDACTED])"),
            UnlockCredential::Password(_) => write!(f, "UnlockCredential::Password([REDACTED])"),
            UnlockCredential::Pattern3x3(_) => write!(f, "UnlockCredential::Pattern3x3([REDACTED])"),
        }
    }
}

impl UnlockCredential {
    /// Validates the credential structure before sending or executing.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            UnlockCredential::SwipeOnly => Ok(()),
            UnlockCredential::Pin(pin) => {
                if pin.is_empty() || !pin.chars().all(|c| c.is_ascii_digit()) {
                    return Err(ProtocolError::InvalidPattern(
                        "PIN must be non-empty ASCII digits".into(),
                    ));
                }
                Ok(())
            }
            UnlockCredential::Password(pwd) => {
                if pwd.is_empty() {
                    return Err(ProtocolError::InvalidPattern(
                        "Password must be non-empty".into(),
                    ));
                }
                Ok(())
            }
            UnlockCredential::Pattern3x3(dots) => {
                if dots.len() < 4 || dots.len() > 9 {
                    return Err(ProtocolError::InvalidPattern(
                        "3x3 pattern must contain between 4 and 9 dots".into(),
                    ));
                }
                let mut seen = [false; 9];
                for &d in dots {
                    if d > 8 {
                        return Err(ProtocolError::InvalidPattern(format!(
                            "dot index {d} out of range 0..=8"
                        )));
                    }
                    if seen[d as usize] {
                        return Err(ProtocolError::InvalidPattern(format!(
                            "duplicate dot index {d}"
                        )));
                    }
                    seen[d as usize] = true;
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ControlMessage {
    Hello {
        protocol_version: u16,
        device_name: String,
        platform: DevicePlatform,
        role: DeviceRole,
        pairing_code: Option<String>,
    },
    HelloAck {
        protocol_version: u16,
        accepted: bool,
        device_name: String,
        platform: DevicePlatform,
        role: DeviceRole,
        reason: Option<String>,
    },
    Ping {
        timestamp_ms: u64,
    },
    Pong {
        timestamp_ms: u64,
    },
    Input(InputEvent),
    /// Triggers Windows Secure Attention Sequence (Ctrl+Alt+Del).
    SendSas,
    RequestKeyframe,
    /// Wakes a sleeping Android screen.
    WakeScreen,
    /// Requests current Android lock screen state.
    QueryLockState,
    LockStateReport(LockState),
    UnlockAttempt(UnlockCredential),
    UnlockRequest {
        credential: UnlockCredential,
        auto_start_screen_share: bool,
    },
    UnlockResult {
        unlocked: bool,
        message: Option<String>,
    },
    RequestStartScreenShare,
    ScreenShareStatusReport(ScreenShareStatus),
    SetQualityPreset(QualityPreset),
    LinkMetrics {
        path_type: ConnectionPathType,
        rtt_ms: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    H264AnnexB,
    Jpeg,
    BgraRaw,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoPacket {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub timestamp_us: u64,
    pub is_keyframe: bool,
    pub sequence: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BulkMessage {
    ClipboardSync {
        mime: String,
        text: String,
        timestamp_ms: u64,
    },
    FileOffer {
        transfer_id: u64,
        filename: String,
        size_bytes: u64,
        sha256_hex: String,
    },
    FileAccept {
        transfer_id: u64,
        accepted: bool,
    },
    FileChunk {
        transfer_id: u64,
        offset: u64,
        data: Vec<u8>,
    },
    FileComplete {
        transfer_id: u64,
        ok: bool,
        error: Option<String>,
    },
}

/// Encodes any serializable message into a length-prefixed frame.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>, ProtocolError> {
    let payload = postcard::to_allocvec(msg)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(payload.len()));
    }
    let len = payload.len() as u32;
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Writes a length-prefixed frame to an async writer.
pub async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    msg: &T,
) -> Result<(), ProtocolError> {
    let frame = encode_frame(msg)?;
    writer.write_all(&frame).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads a length-prefixed frame from an async reader.
pub async fn read_frame<R: AsyncRead + Unpin, T: for<'de> Deserialize<'de>>(
    reader: &mut R,
) -> Result<T, ProtocolError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    Ok(postcard::from_bytes(&payload)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn control_message_roundtrip() {
        let (mut tx, mut rx) = duplex(4096);
        let msg = ControlMessage::UnlockAttempt(UnlockCredential::Pattern3x3(vec![0, 1, 2, 4, 6]));
        write_frame(&mut tx, &msg).await.unwrap();
        let decoded: ControlMessage = read_frame(&mut rx).await.unwrap();
        assert_eq!(msg, decoded);
    }

    #[tokio::test]
    async fn video_packet_roundtrip() {
        let (mut tx, mut rx) = duplex(8192);
        let pkt = VideoPacket {
            codec: VideoCodec::H264AnnexB,
            width: 1920,
            height: 1080,
            timestamp_us: 123_456,
            is_keyframe: true,
            sequence: 7,
            data: vec![0, 0, 0, 1, 0x67, 0x42],
        };
        write_frame(&mut tx, &pkt).await.unwrap();
        let decoded: VideoPacket = read_frame(&mut rx).await.unwrap();
        assert_eq!(pkt, decoded);
    }

    #[tokio::test]
    async fn bulk_message_roundtrip() {
        let (mut tx, mut rx) = duplex(4096);
        let msg = BulkMessage::FileOffer {
            transfer_id: 99,
            filename: "report.pdf".into(),
            size_bytes: 2048,
            sha256_hex: "deadbeef".into(),
        };
        write_frame(&mut tx, &msg).await.unwrap();
        let decoded: BulkMessage = read_frame(&mut rx).await.unwrap();
        assert_eq!(msg, decoded);
    }

    #[test]
    fn unlock_credential_validation() {
        assert!(UnlockCredential::Pin("1234".into()).validate().is_ok());
        assert!(UnlockCredential::Pin("12a4".into()).validate().is_err());
        assert!(UnlockCredential::Pattern3x3(vec![0, 1, 2, 5]).validate().is_ok());
        assert!(UnlockCredential::Pattern3x3(vec![0, 1, 2]).validate().is_err());
        assert!(UnlockCredential::Pattern3x3(vec![0, 1, 1, 2]).validate().is_err());
        assert!(UnlockCredential::Pattern3x3(vec![0, 1, 2, 9]).validate().is_err());
    }

    #[test]
    fn unlock_credential_debug_redacted() {
        let pin = UnlockCredential::Pin("9876".into());
        let pwd = UnlockCredential::Password("SuperSecret!".into());
        let pat = UnlockCredential::Pattern3x3(vec![0, 1, 2, 4]);
        assert!(!format!("{pin:?}").contains("9876"));
        assert!(!format!("{pwd:?}").contains("SuperSecret!"));
        assert!(!format!("{pat:?}").contains("0, 1, 2"));
    }

    #[test]
    fn device_platform_and_lan_beacon_roundtrip() {
        let beacon = LanDiscoveryBeacon {
            magic: LAN_BEACON_MAGIC,
            protocol_version: PROTOCOL_VERSION,
            endpoint_id: "abc123".into(),
            device_name: "Pixel-8".into(),
            platform: DevicePlatform::Android,
            role: DeviceRole::Android,
            addrs: vec!["192.168.1.42:51820".into()],
        };
        let bytes = beacon.encode().unwrap();
        let decoded = LanDiscoveryBeacon::decode(&bytes).unwrap();
        assert_eq!(beacon, decoded);
        assert_eq!(DeviceRole::WindowsService.platform(), DevicePlatform::Windows);
        assert_eq!(DeviceRole::Android.platform(), DevicePlatform::Android);
    }

    #[test]
    fn stream_kind_conversion() {
        assert_eq!(StreamKind::try_from(0x01).unwrap(), StreamKind::Control);
        assert_eq!(StreamKind::try_from(0x02).unwrap(), StreamKind::Video);
        assert_eq!(StreamKind::try_from(0x03).unwrap(), StreamKind::Bulk);
        assert!(StreamKind::try_from(0x99).is_err());
    }
}
