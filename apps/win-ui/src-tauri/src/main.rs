#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use nexus_protocol::{
    AndroidAction, BulkMessage, ControlMessage, DeviceRole, InputEvent, MouseButtonKind,
    QualityPreset, ScreenShareStatus, TouchAction, UnlockCredential,
};
use nexus_transport::{IdentityAndTrust, NexusSession, NexusTransport};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, Mutex};

struct SessionChannels {
    ctrl_tx: mpsc::UnboundedSender<ControlMessage>,
    bulk_tx: mpsc::UnboundedSender<BulkMessage>,
    close_tx: mpsc::UnboundedSender<()>,
}

struct AppState {
    store: Arc<IdentityAndTrust>,
    transport: Mutex<Arc<NexusTransport>>,
    active: Mutex<Option<SessionChannels>>,
}

#[derive(Default, Serialize, Deserialize)]
struct UiConfig {
    custom_relay_url: Option<String>,
}

#[derive(Serialize)]
struct LocalInfo {
    endpoint_id: String,
    service_endpoint_id: Option<String>,
    service_pairing_code: Option<String>,
}

#[derive(Serialize)]
struct LanPeerDto {
    endpoint_id: String,
    device_name: String,
    platform: String,
    addrs: Vec<String>,
}

#[derive(Serialize)]
struct ConnectResult {
    remote_name: String,
    remote_platform: String,
    path_type: String,
}

#[derive(Deserialize)]
struct ServicePairingFile {
    endpoint_id: String,
    pairing_code: String,
}

#[derive(Clone, Serialize)]
struct VideoFramePayload {
    codec: String,
    width: u32,
    height: u32,
    timestamp_us: u64,
    is_keyframe: bool,
    data_b64: String,
}

#[derive(Clone, Serialize)]
struct LockStatePayload {
    is_locked: bool,
    screen_on: bool,
    lock_kind: String,
}

#[derive(Clone, Serialize)]
struct UnlockResultPayload {
    unlocked: bool,
    message: Option<String>,
}

#[derive(Clone, Serialize)]
struct ClipboardPayload {
    text: String,
}

#[tauri::command]
async fn get_local_info(state: State<'_, AppState>) -> Result<LocalInfo, String> {
    let program_data = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
    let pairing_path = Path::new(&program_data)
        .join("NexusBridge")
        .join("pairing_info.json");
    let svc = std::fs::read_to_string(pairing_path)
        .ok()
        .and_then(|s| serde_json::from_str::<ServicePairingFile>(&s).ok());

    let transport = state.transport.lock().await.clone();
    Ok(LocalInfo {
        endpoint_id: transport.endpoint_id().to_string(),
        service_endpoint_id: svc.as_ref().map(|x| x.endpoint_id.clone()),
        service_pairing_code: svc.map(|x| x.pairing_code),
    })
}

#[tauri::command]
async fn get_custom_relay_url() -> Result<String, String> {
    let cfg: UiConfig = std::fs::read_to_string(ui_data_dir().join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    Ok(cfg.custom_relay_url.unwrap_or_default())
}

#[tauri::command]
async fn set_custom_relay_url(state: State<'_, AppState>, url: String) -> Result<String, String> {
    let trimmed = url.trim().to_string();
    let cfg = UiConfig {
        custom_relay_url: if trimmed.is_empty() { None } else { Some(trimmed.clone()) },
    };
    let dir = ui_data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join("config.json"),
        serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    let computer_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "WindowsUI".into());
    let new_transport = NexusTransport::bind_with_relay(
        computer_name,
        DeviceRole::WindowsUi,
        state.store.clone(),
        cfg.custom_relay_url.as_deref(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let id = new_transport.endpoint_id().to_string();
    let mut guard = state.transport.lock().await;
    guard.close().await;
    *guard = Arc::new(new_transport);
    Ok(id)
}

#[tauri::command]
async fn list_lan_peers(state: State<'_, AppState>) -> Result<Vec<LanPeerDto>, String> {
    let transport = state.transport.lock().await.clone();
    let peers = transport.list_lan_peers().await;
    Ok(peers
        .into_iter()
        .map(|p| LanPeerDto {
            endpoint_id: p.endpoint_id,
            device_name: p.device_name,
            platform: format!("{:?}", p.platform),
            addrs: p.addrs.into_iter().map(|a| a.to_string()).collect(),
        })
        .collect())
}

#[tauri::command]
async fn connect_to_device(
    app: AppHandle,
    state: State<'_, AppState>,
    remote_id: String,
    pairing_code: Option<String>,
    direct_addrs: Option<Vec<String>>,
) -> Result<ConnectResult, String> {
    let parsed_addrs: Option<Vec<SocketAddr>> = direct_addrs.map(|list| {
        list.into_iter()
            .filter_map(|s| s.parse::<SocketAddr>().ok())
            .collect()
    });
    let transport = state.transport.lock().await.clone();
    let session = transport
        .connect_by_id(&remote_id, pairing_code, parsed_addrs)
        .await
        .map_err(|e| e.to_string())?;

    let result = ConnectResult {
        remote_name: session.remote_name.clone(),
        remote_platform: format!("{:?}", session.remote_platform),
        path_type: format!("{:?}", session.path_type),
    };
    let channels = spawn_session_tasks(app, session);
    let _ = channels.ctrl_tx.send(ControlMessage::RequestKeyframe);
    *state.active.lock().await = Some(channels);
    Ok(result)
}

#[tauri::command]
async fn disconnect_session(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(ch) = state.active.lock().await.take() {
        let _ = ch.close_tx.send(());
    }
    Ok(())
}

#[tauri::command]
async fn send_touch(
    state: State<'_, AppState>,
    pointer_id: u32,
    action: String,
    x_norm: f32,
    y_norm: f32,
) -> Result<(), String> {
    let act = match action.as_str() {
        "Down" => TouchAction::Down,
        "Move" => TouchAction::Move,
        "Up" => TouchAction::Up,
        _ => TouchAction::Cancel,
    };
    send_ctrl(
        &state,
        ControlMessage::Input(InputEvent::TouchEvent {
            pointer_id,
            action: act,
            x_norm,
            y_norm,
        }),
    )
    .await
}

#[tauri::command]
async fn send_mouse_move(
    state: State<'_, AppState>,
    x_norm: f32,
    y_norm: f32,
) -> Result<(), String> {
    send_ctrl(
        &state,
        ControlMessage::Input(InputEvent::MouseMove { x_norm, y_norm }),
    )
    .await
}

#[tauri::command]
async fn send_mouse_button(
    state: State<'_, AppState>,
    button: String,
    pressed: bool,
    x_norm: f32,
    y_norm: f32,
) -> Result<(), String> {
    let btn = match button.as_str() {
        "Right" => MouseButtonKind::Right,
        "Middle" => MouseButtonKind::Middle,
        _ => MouseButtonKind::Left,
    };
    send_ctrl(
        &state,
        ControlMessage::Input(InputEvent::MouseButton {
            button: btn,
            pressed,
            x_norm,
            y_norm,
        }),
    )
    .await
}

#[tauri::command]
async fn send_mouse_wheel(
    state: State<'_, AppState>,
    delta_x: f32,
    delta_y: f32,
) -> Result<(), String> {
    send_ctrl(
        &state,
        ControlMessage::Input(InputEvent::MouseWheel { delta_x, delta_y }),
    )
    .await
}

#[tauri::command]
async fn send_key_event(
    state: State<'_, AppState>,
    vk_code: u32,
    pressed: bool,
    text: Option<String>,
) -> Result<(), String> {
    send_ctrl(
        &state,
        ControlMessage::Input(InputEvent::KeyEvent {
            scan_code: 0,
            vk_code,
            pressed,
            text,
        }),
    )
    .await
}

#[tauri::command]
async fn send_sas(state: State<'_, AppState>) -> Result<(), String> {
    send_ctrl(&state, ControlMessage::SendSas).await
}

#[tauri::command]
async fn send_android_action(state: State<'_, AppState>, action: String) -> Result<(), String> {
    let act = match action.as_str() {
        "Back" => AndroidAction::Back,
        "Home" => AndroidAction::Home,
        "Recents" => AndroidAction::Recents,
        "Notifications" => AndroidAction::Notifications,
        _ => AndroidAction::PowerDialog,
    };
    send_ctrl(
        &state,
        ControlMessage::Input(InputEvent::AndroidGlobalAction(act)),
    )
    .await
}

#[tauri::command]
async fn wake_and_query_lock(state: State<'_, AppState>) -> Result<(), String> {
    send_ctrl(&state, ControlMessage::WakeScreen).await?;
    send_ctrl(&state, ControlMessage::QueryLockState).await
}

#[tauri::command]
async fn request_start_screen_share(state: State<'_, AppState>) -> Result<(), String> {
    send_ctrl(&state, ControlMessage::RequestStartScreenShare).await
}

#[tauri::command]
async fn set_quality_preset(state: State<'_, AppState>, preset: String) -> Result<(), String> {
    let qp = match preset.as_str() {
        "UltraLan" => QualityPreset::UltraLan,
        "Balanced" => QualityPreset::Balanced,
        "LowBandwidth" => QualityPreset::LowBandwidth,
        _ => QualityPreset::Auto,
    };
    send_ctrl(&state, ControlMessage::SetQualityPreset(qp)).await
}

#[tauri::command]
async fn unlock_android(
    state: State<'_, AppState>,
    kind: String,
    value: Option<String>,
    pattern_dots: Option<Vec<u8>>,
    auto_start_screen_share: Option<bool>,
) -> Result<(), String> {
    let cred = match kind.as_str() {
        "pin" => UnlockCredential::Pin(value.unwrap_or_default()),
        "password" => UnlockCredential::Password(value.unwrap_or_default()),
        "pattern" => UnlockCredential::Pattern3x3(pattern_dots.unwrap_or_default()),
        _ => UnlockCredential::SwipeOnly,
    };
    cred.validate().map_err(|e| e.to_string())?;
    send_ctrl(
        &state,
        ControlMessage::UnlockRequest {
            credential: cred,
            auto_start_screen_share: auto_start_screen_share.unwrap_or(true),
        },
    )
    .await
}

#[tauri::command]
async fn send_clipboard(state: State<'_, AppState>, text: String) -> Result<(), String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let guard = state.active.lock().await;
    let ch = guard.as_ref().ok_or("Not connected")?;
    ch.bulk_tx
        .send(BulkMessage::ClipboardSync {
            mime: "text/plain".into(),
            text,
            timestamp_ms: ts,
        })
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn pick_file() -> Result<Option<String>, String> {
    let output = tokio::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-STA",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.FileName }",
        ])
        .creation_flags(0x08000000)
        .output()
        .await
        .map_err(|e| e.to_string())?;

    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(path))
    }
}

#[tauri::command]
async fn send_file(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let data = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
    let filename = Path::new(&path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.bin")
        .to_string();
    let sha = hex::encode(Sha256::digest(&data));
    let transfer_id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    let guard = state.active.lock().await;
    let ch = guard.as_ref().ok_or("Not connected")?;
    ch.bulk_tx
        .send(BulkMessage::FileOffer {
            transfer_id,
            filename,
            size_bytes: data.len() as u64,
            sha256_hex: sha,
        })
        .map_err(|e| e.to_string())?;

    for (idx, chunk) in data.chunks(64 * 1024).enumerate() {
        ch.bulk_tx
            .send(BulkMessage::FileChunk {
                transfer_id,
                offset: (idx * 64 * 1024) as u64,
                data: chunk.to_vec(),
            })
            .map_err(|e| e.to_string())?;
    }

    ch.bulk_tx
        .send(BulkMessage::FileComplete {
            transfer_id,
            ok: true,
            error: None,
        })
        .map_err(|e| e.to_string())
}

async fn send_ctrl(state: &State<'_, AppState>, msg: ControlMessage) -> Result<(), String> {
    let guard = state.active.lock().await;
    let ch = guard.as_ref().ok_or("Not connected")?;
    ch.ctrl_tx.send(msg).map_err(|e| e.to_string())
}

fn spawn_session_tasks(app: AppHandle, session: NexusSession) -> SessionChannels {
    let (ctrl_tx_in, mut ctrl_tx_out) = mpsc::unbounded_channel::<ControlMessage>();
    let (bulk_tx_in, mut bulk_tx_out) = mpsc::unbounded_channel::<BulkMessage>();
    let (close_tx, mut close_rx) = mpsc::unbounded_channel::<()>();

    let mut s_ctrl_tx = session.control_tx;
    let mut s_ctrl_rx = session.control_rx;
    let mut s_vid_rx = session.video_rx;
    let mut s_bulk_tx = session.bulk_tx;
    let mut s_bulk_rx = session.bulk_rx;
    let conn = session.connection;

    tauri::async_runtime::spawn(async move {
        while let Some(msg) = ctrl_tx_out.recv().await {
            if s_ctrl_tx.send(&msg).await.is_err() {
                break;
            }
        }
    });

    tauri::async_runtime::spawn(async move {
        while let Some(msg) = bulk_tx_out.recv().await {
            if s_bulk_tx.send(&msg).await.is_err() {
                break;
            }
        }
    });

    let app_ctrl = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match s_ctrl_rx.recv().await {
                Ok(ControlMessage::LockStateReport(st)) => {
                    let _ = app_ctrl.emit(
                        "nexus://lock-state",
                        LockStatePayload {
                            is_locked: st.is_locked,
                            screen_on: st.screen_on,
                            lock_kind: format!("{:?}", st.lock_kind),
                        },
                    );
                }
                Ok(ControlMessage::UnlockResult { unlocked, message }) => {
                    let _ = app_ctrl.emit(
                        "nexus://unlock-result",
                        UnlockResultPayload { unlocked, message },
                    );
                }
                Ok(ControlMessage::ScreenShareStatusReport(st)) => {
                    let label = match st {
                        ScreenShareStatus::Active => "Active".to_string(),
                        ScreenShareStatus::Stopped => "Stopped".to_string(),
                        ScreenShareStatus::NeedsConsent => "NeedsConsent".to_string(),
                        ScreenShareStatus::Error(e) => format!("Error: {e}"),
                    };
                    let _ = app_ctrl.emit("nexus://screen-share-status", label);
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = app_ctrl.emit("nexus://disconnected", e.to_string());
                    break;
                }
            }
        }
    });

    let app_vid = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Ok(pkt) = s_vid_rx.recv().await {
            let _ = app_vid.emit(
                "nexus://video-frame",
                VideoFramePayload {
                    codec: format!("{:?}", pkt.codec),
                    width: pkt.width,
                    height: pkt.height,
                    timestamp_us: pkt.timestamp_us,
                    is_keyframe: pkt.is_keyframe,
                    data_b64: B64.encode(&pkt.data),
                },
            );
        }
    });

    let app_bulk = app;
    tauri::async_runtime::spawn(async move {
        while let Ok(msg) = s_bulk_rx.recv().await {
            if let BulkMessage::ClipboardSync { text, .. } = msg {
                let _ = app_bulk.emit("nexus://clipboard", ClipboardPayload { text });
            }
        }
    });

    tauri::async_runtime::spawn(async move {
        let _ = close_rx.recv().await;
        conn.close(0u32.into(), b"user disconnected");
    });

    SessionChannels {
        ctrl_tx: ctrl_tx_in,
        bulk_tx: bulk_tx_in,
        close_tx,
    }
}

fn ui_data_dir() -> PathBuf {
    let app_data = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    Path::new(&app_data).join("NexusBridgeUI")
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    tauri::Builder::default()
        .setup(|app| {
            let store = Arc::new(IdentityAndTrust::load_or_create(ui_data_dir())?);
            let cfg: UiConfig = std::fs::read_to_string(ui_data_dir().join("config.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let computer_name =
                std::env::var("COMPUTERNAME").unwrap_or_else(|_| "WindowsUI".into());
            let transport = tauri::async_runtime::block_on(NexusTransport::bind_with_relay(
                computer_name,
                DeviceRole::WindowsUi,
                store.clone(),
                cfg.custom_relay_url.as_deref(),
            ))?;
            app.manage(AppState {
                store,
                transport: Mutex::new(Arc::new(transport)),
                active: Mutex::new(None),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_local_info,
            get_custom_relay_url,
            set_custom_relay_url,
            list_lan_peers,
            connect_to_device,
            disconnect_session,
            send_touch,
            send_mouse_move,
            send_mouse_button,
            send_mouse_wheel,
            send_key_event,
            send_sas,
            send_android_action,
            request_start_screen_share,
            set_quality_preset,
            wake_and_query_lock,
            unlock_android,
            send_clipboard,
            pick_file,
            send_file
        ])
        .run(tauri::generate_context!())
        .expect("error while running NexusBridge Win-UI");
}
