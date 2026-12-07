use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iroh::endpoint::{presets, Connection, RecvStream, RelayMode, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl, SecretKey, TransportAddr};
use nexus_protocol::{
    read_frame, write_frame, BulkMessage, ConnectionPathType, ControlMessage, DevicePlatform,
    DeviceRole, LanDiscoveryBeacon, ProtocolError, StreamKind, VideoPacket, ALPN,
    LAN_BEACON_MAGIC, LAN_DISCOVERY_PORT, PROTOCOL_VERSION,
};
use rand::Rng;
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use thiserror::Error;
use tokio::net::UdpSocket;
use tokio::sync::{Mutex, RwLock};
use tracing::{info, warn};

const LAN_MULTICAST_V4: Ipv4Addr = Ipv4Addr::new(239, 255, 42, 99);
const LAN_PEER_TTL_MS: u64 = 8_000;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("Protocol error: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Iroh error: {0}")]
    Iroh(String),
    #[error("Invalid endpoint ID: {0}")]
    InvalidEndpointId(String),
    #[error("Peer rejected: {0}")]
    Rejected(String),
    #[error("Duplicate stream kind: {0:?}")]
    DuplicateStream(StreamKind),
    #[error("Missing stream: {0:?}")]
    MissingStream(StreamKind),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub endpoint_id: String,
    pub device_name: String,
    pub role: DeviceRole,
    pub paired_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanPeerInfo {
    pub endpoint_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub role: DeviceRole,
    pub addrs: Vec<SocketAddr>,
    pub last_seen_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TrustStoreFile {
    peers: HashMap<String, TrustedPeer>,
}

/// Manages Ed25519 identity keypair and trusted peer allowlist.
#[derive(Debug)]
pub struct IdentityAndTrust {
    config_dir: Option<PathBuf>,
    secret_key: SecretKey,
    peers: RwLock<HashMap<String, TrustedPeer>>,
    active_pairing_code: Mutex<Option<String>>,
}

impl IdentityAndTrust {
    /// Loads or creates identity and trust store from `config_dir`.
    pub fn load_or_create(config_dir: impl AsRef<Path>) -> Result<Self, TransportError> {
        let dir = config_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;

        let key_path = dir.join("identity.key");
        let secret_key = if key_path.exists() {
            let hex_str = std::fs::read_to_string(&key_path)?;
            let bytes = hex::decode(hex_str.trim())
                .map_err(|e| TransportError::Iroh(format!("invalid identity.key hex: {e}")))?;
            let arr: [u8; 32] = bytes
                .try_into()
                .map_err(|_| TransportError::Iroh("identity.key must be 32 bytes".into()))?;
            SecretKey::from_bytes(&arr)
        } else {
            let mut rng = rand::thread_rng();
            let mut bytes = [0u8; 32];
            rng.fill(&mut bytes);
            let key = SecretKey::from_bytes(&bytes);
            std::fs::write(&key_path, hex::encode(key.to_bytes()))?;
            key
        };

        let trust_path = dir.join("trusted_peers.json");
        let peers = if trust_path.exists() {
            let raw = std::fs::read_to_string(&trust_path)?;
            let parsed: TrustStoreFile = serde_json::from_str(&raw)?;
            parsed.peers
        } else {
            HashMap::new()
        };

        Ok(Self {
            config_dir: Some(dir),
            secret_key,
            peers: RwLock::new(peers),
            active_pairing_code: Mutex::new(None),
        })
    }

    /// Creates an ephemeral in-memory identity & trust store (useful for tests).
    pub fn in_memory() -> Self {
        let mut rng = rand::thread_rng();
        let mut bytes = [0u8; 32];
        rng.fill(&mut bytes);
        Self {
            config_dir: None,
            secret_key: SecretKey::from_bytes(&bytes),
            peers: RwLock::new(HashMap::new()),
            active_pairing_code: Mutex::new(None),
        }
    }

    pub fn secret_key(&self) -> SecretKey {
        self.secret_key.clone()
    }

    pub fn endpoint_id(&self) -> EndpointId {
        self.secret_key.public()
    }

    /// Generates and activates a 6-digit pairing code for one-time TOFU pairing.
    pub async fn generate_pairing_code(&self) -> String {
        let code: u32 = rand::thread_rng().gen_range(100_000..1_000_000);
        let code_str = code.to_string();
        *self.active_pairing_code.lock().await = Some(code_str.clone());
        code_str
    }

    pub async fn set_pairing_code(&self, code: Option<String>) {
        *self.active_pairing_code.lock().await = code;
    }

    pub async fn is_trusted(&self, endpoint_id: &str) -> bool {
        self.peers.read().await.contains_key(endpoint_id)
    }

    pub async fn list_trusted(&self) -> Vec<TrustedPeer> {
        self.peers.read().await.values().cloned().collect()
    }

    pub async fn trust_peer(
        &self,
        endpoint_id: String,
        device_name: String,
        role: DeviceRole,
    ) -> Result<(), TransportError> {
        let peer = TrustedPeer {
            endpoint_id: endpoint_id.clone(),
            device_name,
            role,
            paired_at_ms: now_ms(),
        };
        {
            let mut guard = self.peers.write().await;
            guard.insert(endpoint_id, peer);
            self.persist_peers(&guard)?;
        }
        Ok(())
    }

    pub async fn remove_trusted(&self, endpoint_id: &str) -> Result<bool, TransportError> {
        let mut guard = self.peers.write().await;
        let removed = guard.remove(endpoint_id).is_some();
        if removed {
            self.persist_peers(&guard)?;
        }
        Ok(removed)
    }

    async fn verify_and_maybe_pair(
        &self,
        remote_id: &str,
        device_name: &str,
        role: DeviceRole,
        pairing_code: Option<&str>,
    ) -> Result<(), TransportError> {
        if self.is_trusted(remote_id).await {
            return Ok(());
        }
        let mut active = self.active_pairing_code.lock().await;
        if let (Some(expected), Some(provided)) = (active.as_deref(), pairing_code) {
            if expected == provided {
                *active = None;
                drop(active);
                self.trust_peer(remote_id.to_string(), device_name.to_string(), role)
                    .await?;
                return Ok(());
            }
        }
        Err(TransportError::Rejected(
            "Peer is not trusted and pairing code is missing or invalid".into(),
        ))
    }

    fn persist_peers(&self, peers: &HashMap<String, TrustedPeer>) -> Result<(), TransportError> {
        if let Some(dir) = &self.config_dir {
            let file = TrustStoreFile {
                peers: peers.clone(),
            };
            let json = serde_json::to_string_pretty(&file)?;
            std::fs::write(dir.join("trusted_peers.json"), json)?;
        }
        Ok(())
    }
}

/// Split session streams for concurrent control, video, and bulk I/O.
pub struct NexusSession {
    pub remote_id: EndpointId,
    pub remote_name: String,
    pub remote_platform: DevicePlatform,
    pub remote_role: DeviceRole,
    pub path_type: ConnectionPathType,
    pub connection: Connection,
    pub control_tx: ControlTx,
    pub control_rx: ControlRx,
    pub video_tx: VideoTx,
    pub video_rx: VideoRx,
    pub bulk_tx: BulkTx,
    pub bulk_rx: BulkRx,
}

pub struct ControlTx(SendStream);
pub struct ControlRx(RecvStream);
pub struct VideoTx(SendStream);
pub struct VideoRx(RecvStream);
pub struct BulkTx(SendStream);
pub struct BulkRx(RecvStream);

impl ControlTx {
    pub async fn send(&mut self, msg: &ControlMessage) -> Result<(), TransportError> {
        Ok(write_frame(&mut self.0, msg).await?)
    }
}

impl ControlRx {
    pub async fn recv(&mut self) -> Result<ControlMessage, TransportError> {
        Ok(read_frame(&mut self.0).await?)
    }
}

impl VideoTx {
    pub async fn send(&mut self, pkt: &VideoPacket) -> Result<(), TransportError> {
        Ok(write_frame(&mut self.0, pkt).await?)
    }
}

impl VideoRx {
    pub async fn recv(&mut self) -> Result<VideoPacket, TransportError> {
        Ok(read_frame(&mut self.0).await?)
    }
}

impl BulkTx {
    pub async fn send(&mut self, msg: &BulkMessage) -> Result<(), TransportError> {
        Ok(write_frame(&mut self.0, msg).await?)
    }
}

impl BulkRx {
    pub async fn recv(&mut self) -> Result<BulkMessage, TransportError> {
        Ok(read_frame(&mut self.0).await?)
    }
}

/// Main `iroh` QUIC P2P + Relay + Offline LAN transport node.
pub struct NexusTransport {
    pub device_name: String,
    pub role: DeviceRole,
    pub endpoint: Endpoint,
    pub store: Arc<IdentityAndTrust>,
    lan_peers: Arc<RwLock<HashMap<String, LanPeerInfo>>>,
}

impl NexusTransport {
    pub async fn bind(
        device_name: impl Into<String>,
        role: DeviceRole,
        store: Arc<IdentityAndTrust>,
    ) -> Result<Self, TransportError> {
        Self::bind_with_relay(device_name, role, store, None).await
    }

    pub async fn bind_with_relay(
        device_name: impl Into<String>,
        role: DeviceRole,
        store: Arc<IdentityAndTrust>,
        custom_relay_url: Option<&str>,
    ) -> Result<Self, TransportError> {
        let mut builder = Endpoint::builder(presets::N0)
            .secret_key(store.secret_key())
            .alpns(vec![ALPN.to_vec()]);

        if let Some(url_str) = custom_relay_url.map(str::trim).filter(|s| !s.is_empty()) {
            let relay_url: RelayUrl = url_str
                .parse()
                .map_err(|e| TransportError::Iroh(format!("Invalid custom relay URL: {e}")))?;
            builder = builder.relay_mode(RelayMode::custom([relay_url]));
        }

        let endpoint = builder
            .bind()
            .await
            .map_err(|e| TransportError::Iroh(e.to_string()))?;

        let device_name = device_name.into();
        let lan_peers = Arc::new(RwLock::new(HashMap::new()));

        spawn_lan_discovery(
            endpoint.clone(),
            device_name.clone(),
            role,
            lan_peers.clone(),
        );

        info!(
            endpoint_id = %endpoint.id(),
            %device_name,
            platform = ?role.platform(),
            "NexusTransport bound (QUIC P2P + Relay + LAN Beacon)"
        );

        Ok(Self {
            device_name,
            role,
            endpoint,
            store,
            lan_peers,
        })
    }

    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    pub fn endpoint_addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// Returns active nearby LAN peers discovered within the last 8 seconds.
    pub async fn list_lan_peers(&self) -> Vec<LanPeerInfo> {
        let now = now_ms();
        let mut guard = self.lan_peers.write().await;
        guard.retain(|_, p| now.saturating_sub(p.last_seen_ms) <= LAN_PEER_TTL_MS);
        guard.values().cloned().collect()
    }

    /// Connects to a remote peer by EndpointId string.
    /// Automatically uses discovered LAN direct addresses if the peer is on the local network.
    pub async fn connect_by_id(
        &self,
        remote_id_str: &str,
        pairing_code: Option<String>,
        optional_direct_addrs: Option<Vec<SocketAddr>>,
    ) -> Result<NexusSession, TransportError> {
        let remote_id: EndpointId = remote_id_str
            .parse()
            .map_err(|e| TransportError::InvalidEndpointId(format!("{e}")))?;

        let mut addr = EndpointAddr::new(remote_id);
        let mut direct_addrs = optional_direct_addrs.unwrap_or_default();
        if direct_addrs.is_empty() {
            let guard = self.lan_peers.read().await;
            if let Some(lan) = guard.get(remote_id_str) {
                direct_addrs.extend(lan.addrs.iter().copied());
            }
        }
        for sa in direct_addrs {
            addr = addr.with_ip_addr(sa);
        }

        self.connect_addr(addr, pairing_code).await
    }

    /// Connects to a remote peer using an explicit `EndpointAddr` (including direct addrs/relay).
    pub async fn connect_addr(
        &self,
        addr: EndpointAddr,
        pairing_code: Option<String>,
    ) -> Result<NexusSession, TransportError> {
        let conn = self
            .endpoint
            .connect(addr, ALPN)
            .await
            .map_err(|e| TransportError::Iroh(e.to_string()))?;

        let (mut ctrl_tx, mut ctrl_rx) = open_tagged_bi(&conn, StreamKind::Control).await?;
        let (vid_tx, vid_rx) = open_tagged_bi(&conn, StreamKind::Video).await?;
        let (bulk_tx, bulk_rx) = open_tagged_bi(&conn, StreamKind::Bulk).await?;

        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            device_name: self.device_name.clone(),
            platform: self.role.platform(),
            role: self.role,
            pairing_code: pairing_code.clone(),
        };
        write_frame(&mut ctrl_tx, &hello).await?;

        let ack: ControlMessage = read_frame(&mut ctrl_rx).await?;
        let (remote_name, remote_platform, remote_role) = match ack {
            ControlMessage::HelloAck {
                protocol_version,
                accepted,
                device_name,
                platform,
                role,
                reason,
            } => {
                if !accepted || protocol_version != PROTOCOL_VERSION {
                    return Err(TransportError::Rejected(
                        reason.unwrap_or_else(|| "Handshake rejected".into()),
                    ));
                }
                (device_name, platform, role)
            }
            other => {
                return Err(TransportError::Rejected(format!(
                    "Expected HelloAck, got {other:?}"
                )))
            }
        };

        let remote_id = conn.remote_id();
        if pairing_code.is_some() {
            self.store
                .trust_peer(remote_id.to_string(), remote_name.clone(), remote_role)
                .await?;
        }

        let path_type = classify_connection_path(&conn);
        Ok(NexusSession {
            remote_id,
            remote_name,
            remote_platform,
            remote_role,
            path_type,
            connection: conn,
            control_tx: ControlTx(ctrl_tx),
            control_rx: ControlRx(ctrl_rx),
            video_tx: VideoTx(vid_tx),
            video_rx: VideoRx(vid_rx),
            bulk_tx: BulkTx(bulk_tx),
            bulk_rx: BulkRx(bulk_rx),
        })
    }

    /// Accepts one incoming authenticated `NexusSession`.
    pub async fn accept(&self) -> Result<Option<NexusSession>, TransportError> {
        let Some(incoming) = self.endpoint.accept().await else {
            return Ok(None);
        };
        let conn = incoming
            .await
            .map_err(|e| TransportError::Iroh(e.to_string()))?;

        let remote_id = conn.remote_id();
        let mut streams: HashMap<u8, (SendStream, RecvStream)> = HashMap::new();

        for _ in 0..3 {
            let (tx, mut rx) = conn
                .accept_bi()
                .await
                .map_err(|e| TransportError::Iroh(e.to_string()))?;
            let mut tag = [0u8; 1];
            rx.read_exact(&mut tag)
                .await
                .map_err(|e| TransportError::Iroh(e.to_string()))?;
            let kind = StreamKind::try_from(tag[0])?;
            if streams.insert(kind as u8, (tx, rx)).is_some() {
                return Err(TransportError::DuplicateStream(kind));
            }
        }

        let (mut ctrl_tx, mut ctrl_rx) = streams
            .remove(&(StreamKind::Control as u8))
            .ok_or(TransportError::MissingStream(StreamKind::Control))?;
        let (vid_tx, vid_rx) = streams
            .remove(&(StreamKind::Video as u8))
            .ok_or(TransportError::MissingStream(StreamKind::Video))?;
        let (bulk_tx, bulk_rx) = streams
            .remove(&(StreamKind::Bulk as u8))
            .ok_or(TransportError::MissingStream(StreamKind::Bulk))?;

        let hello: ControlMessage = read_frame(&mut ctrl_rx).await?;
        let (remote_name, remote_platform, remote_role) = match hello {
            ControlMessage::Hello {
                protocol_version,
                device_name,
                platform,
                role,
                pairing_code,
            } => {
                if protocol_version != PROTOCOL_VERSION {
                    let _ = write_frame(
                        &mut ctrl_tx,
                        &ControlMessage::HelloAck {
                            protocol_version: PROTOCOL_VERSION,
                            accepted: false,
                            device_name: self.device_name.clone(),
                            platform: self.role.platform(),
                            role: self.role,
                            reason: Some(format!("Unsupported protocol version {protocol_version}")),
                        },
                    )
                    .await;
                    return Err(TransportError::Rejected("Protocol version mismatch".into()));
                }

                if let Err(err) = self
                    .store
                    .verify_and_maybe_pair(
                        &remote_id.to_string(),
                        &device_name,
                        role,
                        pairing_code.as_deref(),
                    )
                    .await
                {
                    warn!(%remote_id, %err, "Rejected unauthenticated peer");
                    let _ = write_frame(
                        &mut ctrl_tx,
                        &ControlMessage::HelloAck {
                            protocol_version: PROTOCOL_VERSION,
                            accepted: false,
                            device_name: self.device_name.clone(),
                            platform: self.role.platform(),
                            role: self.role,
                            reason: Some(err.to_string()),
                        },
                    )
                    .await;
                    return Err(err);
                }

                write_frame(
                    &mut ctrl_tx,
                    &ControlMessage::HelloAck {
                        protocol_version: PROTOCOL_VERSION,
                        accepted: true,
                        device_name: self.device_name.clone(),
                        platform: self.role.platform(),
                        role: self.role,
                        reason: None,
                    },
                )
                .await?;

                (device_name, platform, role)
            }
            other => {
                return Err(TransportError::Rejected(format!(
                    "Expected Hello, got {other:?}"
                )))
            }
        };

        let path_type = classify_connection_path(&conn);
        Ok(Some(NexusSession {
            remote_id,
            remote_name,
            remote_platform,
            remote_role,
            path_type,
            connection: conn,
            control_tx: ControlTx(ctrl_tx),
            control_rx: ControlRx(ctrl_rx),
            video_tx: VideoTx(vid_tx),
            video_rx: VideoRx(vid_rx),
            bulk_tx: BulkTx(bulk_tx),
            bulk_rx: BulkRx(bulk_rx),
        }))
    }

    pub async fn close(&self) {
        self.endpoint.close().await;
    }
}

fn classify_connection_path(conn: &Connection) -> ConnectionPathType {
    let paths = conn.paths();
    let selected = paths
        .iter()
        .find(|p| p.is_selected())
        .or_else(|| paths.iter().next());
    match selected.map(|p| p.remote_addr().clone()) {
        Some(TransportAddr::Ip(sa)) => {
            if is_lan_ip(sa.ip()) {
                ConnectionPathType::LanDirect
            } else {
                ConnectionPathType::InternetP2P
            }
        }
        Some(TransportAddr::Relay(_)) => ConnectionPathType::InternetRelay,
        _ => ConnectionPathType::InternetP2P,
    }
}

fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local()
        }
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unicast_link_local(),
    }
}

fn detect_local_ipv4() -> Option<Ipv4Addr> {
    let sock = StdUdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.168.1.1:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

fn collect_beacon_addrs(endpoint: &Endpoint) -> Vec<String> {
    let mut out = Vec::new();
    let lan_ip = detect_local_ipv4();
    for sa in endpoint.bound_sockets() {
        if sa.ip().is_unspecified() {
            if let (SocketAddr::V4(v4), Some(ip)) = (sa, lan_ip) {
                out.push(SocketAddr::new(IpAddr::V4(ip), v4.port()).to_string());
            }
        } else if is_lan_ip(sa.ip()) {
            out.push(sa.to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn spawn_lan_discovery(
    endpoint: Endpoint,
    device_name: String,
    role: DeviceRole,
    lan_peers: Arc<RwLock<HashMap<String, LanPeerInfo>>>,
) {
    let local_id = endpoint.id().to_string();

    tokio::spawn(async move {
        let socket = match create_reusable_udp_socket() {
            Ok(s) => s,
            Err(e) => {
                warn!(%e, "LAN discovery UDP bind failed; falling back to iroh discovery");
                return;
            }
        };

        let rx_sock = Arc::new(socket);
        let tx_sock = rx_sock.clone();

        // Broadcast + Multicast sender loop (every 2s)
        let local_id_tx = local_id.clone();
        tokio::spawn(async move {
            let bcast_target = SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), LAN_DISCOVERY_PORT);
            let mcast_target = SocketAddr::new(IpAddr::V4(LAN_MULTICAST_V4), LAN_DISCOVERY_PORT);
            loop {
                let addrs = collect_beacon_addrs(&endpoint);
                if !addrs.is_empty() {
                    let beacon = LanDiscoveryBeacon {
                        magic: LAN_BEACON_MAGIC,
                        protocol_version: PROTOCOL_VERSION,
                        endpoint_id: local_id_tx.clone(),
                        device_name: device_name.clone(),
                        platform: role.platform(),
                        role,
                        addrs,
                    };
                    if let Ok(bytes) = beacon.encode() {
                        let _ = tx_sock.send_to(&bytes, bcast_target).await;
                        let _ = tx_sock.send_to(&bytes, mcast_target).await;
                    }
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });

        // Receiver loop
        let mut buf = [0u8; 2048];
        loop {
            match rx_sock.recv_from(&mut buf).await {
                Ok((len, src)) => {
                    if let Ok(beacon) = LanDiscoveryBeacon::decode(&buf[..len]) {
                        if beacon.endpoint_id == local_id {
                            continue;
                        }
                        let parsed_addrs: Vec<SocketAddr> = beacon
                            .addrs
                            .iter()
                            .filter_map(|s| s.parse::<SocketAddr>().ok())
                            .map(|sa| {
                                if sa.ip().is_unspecified() {
                                    SocketAddr::new(src.ip(), sa.port())
                                } else {
                                    sa
                                }
                            })
                            .collect();

                        let info = LanPeerInfo {
                            endpoint_id: beacon.endpoint_id.clone(),
                            device_name: beacon.device_name,
                            platform: beacon.platform,
                            role: beacon.role,
                            addrs: parsed_addrs,
                            last_seen_ms: now_ms(),
                        };
                        let mut guard = lan_peers.write().await;
                        guard.insert(beacon.endpoint_id, info);
                        let now = now_ms();
                        guard.retain(|_, p| now.saturating_sub(p.last_seen_ms) <= LAN_PEER_TTL_MS);
                    }
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    });
}

fn create_reusable_udp_socket() -> Result<UdpSocket, std::io::Error> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    sock.set_broadcast(true)?;
    sock.set_nonblocking(true)?;
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), LAN_DISCOVERY_PORT);
    sock.bind(&addr.into())?;
    let _ = sock.join_multicast_v4(&LAN_MULTICAST_V4, &Ipv4Addr::UNSPECIFIED);
    let std_sock: StdUdpSocket = sock.into();
    UdpSocket::from_std(std_sock)
}

async fn open_tagged_bi(
    conn: &Connection,
    kind: StreamKind,
) -> Result<(SendStream, RecvStream), TransportError> {
    let (mut tx, rx) = conn
        .open_bi()
        .await
        .map_err(|e| TransportError::Iroh(e.to_string()))?;
    tx.write_all(&[kind as u8])
        .await
        .map_err(|e| TransportError::Iroh(e.to_string()))?;
    Ok((tx, rx))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Bounded latest-frame video queue (capacity 2) that drops stale P-frames on congestion
/// so latency never snowballs on slow internet/relay links.
pub struct LatestFrameQueue {
    queue: std::sync::Mutex<VecDeque<VideoPacket>>,
    notify: tokio::sync::Notify,
    closed: AtomicBool,
    dropped_since_last: AtomicBool,
}

impl LatestFrameQueue {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: std::sync::Mutex::new(VecDeque::with_capacity(3)),
            notify: tokio::sync::Notify::new(),
            closed: AtomicBool::new(false),
            dropped_since_last: AtomicBool::new(false),
        })
    }

    /// Enqueues a video packet, dropping older non-keyframes if the queue already has >= 2 frames.
    /// Returns `true` if a frame had to be dropped due to congestion.
    pub fn push(&self, pkt: VideoPacket) -> bool {
        let mut q = self.queue.lock().unwrap();
        let mut dropped = false;
        if pkt.is_keyframe {
            if !q.is_empty() {
                q.clear();
                dropped = true;
            }
        } else {
            while q.len() >= 2 {
                if let Some(pos) = q.iter().position(|f| !f.is_keyframe) {
                    q.remove(pos);
                } else {
                    q.pop_front();
                }
                dropped = true;
            }
        }
        if dropped {
            self.dropped_since_last.store(true, Ordering::Relaxed);
        }
        q.push_back(pkt);
        drop(q);
        self.notify.notify_one();
        dropped
    }

    pub fn take_dropped_flag(&self) -> bool {
        self.dropped_since_last.swap(false, Ordering::Relaxed)
    }

    pub async fn pop(&self) -> Option<VideoPacket> {
        loop {
            {
                let mut q = self.queue.lock().unwrap();
                if let Some(pkt) = q.pop_front() {
                    return Some(pkt);
                }
                if self.closed.load(Ordering::Relaxed) {
                    return None;
                }
            }
            self.notify.notified().await;
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_protocol::{VideoCodec, VideoPacket};

    #[tokio::test]
    async fn pairing_three_streams_and_trusted_reconnect() {
        let store_a = Arc::new(IdentityAndTrust::in_memory());
        let store_b = Arc::new(IdentityAndTrust::in_memory());

        let node_a = NexusTransport::bind("WindowsHost", DeviceRole::WindowsService, store_a.clone())
            .await
            .unwrap();
        let node_b = NexusTransport::bind("AndroidPhone", DeviceRole::Android, store_b.clone())
            .await
            .unwrap();

        let code = store_a.generate_pairing_code().await;
        let addr_a = node_a.endpoint_addr();

        // 1. Pair using 6-digit code
        let (res_a, res_b) = tokio::join!(
            node_a.accept(),
            node_b.connect_addr(addr_a.clone(), Some(code))
        );
        let mut sess_a = res_a.unwrap().unwrap();
        let mut sess_b = res_b.unwrap();

        assert_eq!(sess_a.remote_platform, DevicePlatform::Android);
        assert_eq!(sess_b.remote_platform, DevicePlatform::Windows);

        // Verify all 3 streams work
        sess_b
            .control_tx
            .send(&ControlMessage::Ping { timestamp_ms: 42 })
            .await
            .unwrap();
        assert_eq!(
            sess_a.control_rx.recv().await.unwrap(),
            ControlMessage::Ping { timestamp_ms: 42 }
        );

        let pkt = VideoPacket {
            codec: VideoCodec::H264AnnexB,
            width: 1280,
            height: 720,
            timestamp_us: 1000,
            is_keyframe: true,
            sequence: 1,
            data: vec![0, 0, 0, 1, 0x65],
        };
        sess_a.video_tx.send(&pkt).await.unwrap();
        assert_eq!(sess_b.video_rx.recv().await.unwrap(), pkt);

        let bulk = BulkMessage::ClipboardSync {
            mime: "text/plain".into(),
            text: "hello from android".into(),
            timestamp_ms: 99,
        };
        sess_b.bulk_tx.send(&bulk).await.unwrap();
        assert_eq!(sess_a.bulk_rx.recv().await.unwrap(), bulk);

        drop(sess_a);
        drop(sess_b);

        // 2. Reconnect without pairing code (simulating post-reboot auto-reconnect)
        assert!(store_a.is_trusted(&node_b.endpoint_id().to_string()).await);
        let (res_a2, res_b2) = tokio::join!(node_a.accept(), node_b.connect_addr(addr_a, None));
        let mut sess_a2 = res_a2.unwrap().unwrap();
        let mut sess_b2 = res_b2.unwrap();
        sess_b2.control_tx.send(&ControlMessage::SendSas).await.unwrap();
        assert_eq!(sess_a2.control_rx.recv().await.unwrap(), ControlMessage::SendSas);

        node_a.close().await;
        node_b.close().await;
    }

    #[tokio::test]
    async fn direct_lan_addr_iroh_loopback() {
        let store_a = Arc::new(IdentityAndTrust::in_memory());
        let store_b = Arc::new(IdentityAndTrust::in_memory());

        let node_a = NexusTransport::bind("WinA", DeviceRole::WindowsService, store_a.clone())
            .await
            .unwrap();
        let node_b = NexusTransport::bind("WinB", DeviceRole::WindowsUi, store_b.clone())
            .await
            .unwrap();

        let code = store_a.generate_pairing_code().await;
        let loopback_addrs: Vec<SocketAddr> = node_a
            .endpoint
            .bound_sockets()
            .into_iter()
            .map(|sa| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), sa.port()))
            .collect();

        let target_id = node_a.endpoint_id().to_string();
        let (res_a, res_b) = tokio::join!(
            node_a.accept(),
            node_b.connect_by_id(&target_id, Some(code), Some(loopback_addrs))
        );
        let sess_a = res_a.unwrap().unwrap();
        let sess_b = res_b.unwrap();
        assert_eq!(sess_b.path_type, ConnectionPathType::LanDirect);
        assert_eq!(sess_a.remote_platform, DevicePlatform::Windows);

        node_a.close().await;
        node_b.close().await;
    }
}
