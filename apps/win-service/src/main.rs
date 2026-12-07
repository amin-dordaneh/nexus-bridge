use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use nexus_protocol::{
    read_frame, write_frame, BulkMessage, ControlMessage, DeviceRole, StreamKind, VideoPacket,
};
use nexus_transport::{IdentityAndTrust, LatestFrameQueue, NexusSession, NexusTransport};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::{broadcast, mpsc, Mutex};
use tracing::{error, info, warn};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL, HMODULE};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    DuplicateTokenEx, SecurityImpersonation, SetTokenInformation, TokenPrimary, TokenSessionId,
    PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_ALL_ACCESS,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, OpenProcessToken, CREATE_NO_WINDOW,
    CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

const SERVICE_NAME: &str = "NexusBridgeService";
const PIPE_NAME: &str = r"\\.\pipe\NexusBridgeIPC";

#[derive(Serialize)]
struct PairingInfo {
    endpoint_id: String,
    pairing_code: String,
}

#[derive(Deserialize, Default)]
struct ServiceConfig {
    custom_relay_url: Option<String>,
}

define_windows_service!(ffi_service_main, service_main);

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--console") {
        info!("Starting NexusBridgeService in --console mode");
        let rt = tokio::runtime::Runtime::new()?;
        rt.block_on(run_service_core(None))?;
        return Ok(());
    }

    if let Err(e) = service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
        warn!(%e, "SCM dispatcher unavailable; run with --console for interactive mode");
    }
    Ok(())
}

fn service_main(_arguments: Vec<OsString>) {
    if let Err(e) = run_windows_service() {
        error!(%e, "Windows service exited with error");
    }
}

fn run_windows_service() -> Result<()> {
    let (shutdown_tx, shutdown_rx) = broadcast::channel::<()>(1);
    let shutdown_tx_cb = shutdown_tx.clone();

    let status_handle =
        service_control_handler::register(SERVICE_NAME, move |control_event| match control_event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = shutdown_tx_cb.send(());
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::SessionChange(param) => {
                info!(?param, "SessionChange event received");
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })?;

    status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Running,
        controls_accepted: ServiceControlAccept::STOP
            | ServiceControlAccept::SHUTDOWN
            | ServiceControlAccept::SESSION_CHANGE,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    })?;

    let rt = tokio::runtime::Runtime::new()?;
    let res = rt.block_on(run_service_core(Some(shutdown_rx)));

    let _ = status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(if res.is_ok() { 0 } else { 1 }),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    });

    res
}

fn data_dir() -> PathBuf {
    let program_data = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
    Path::new(&program_data).join("NexusBridge")
}

async fn run_service_core(mut shutdown_rx: Option<broadcast::Receiver<()>>) -> Result<()> {
    let dir = data_dir();
    let store = Arc::new(IdentityAndTrust::load_or_create(&dir)?);
    let pairing_code = store.generate_pairing_code().await;

    let svc_cfg: ServiceConfig = std::fs::read_to_string(dir.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let computer_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "WindowsHost".into());
    let transport = Arc::new(
        NexusTransport::bind_with_relay(
            computer_name,
            DeviceRole::WindowsService,
            store.clone(),
            svc_cfg.custom_relay_url.as_deref(),
        )
        .await?,
    );

    let info_json = serde_json::to_string_pretty(&PairingInfo {
        endpoint_id: transport.endpoint_id().to_string(),
        pairing_code: pairing_code.clone(),
    })?;
    let _ = std::fs::write(dir.join("pairing_info.json"), info_json);
    info!(
        endpoint_id = %transport.endpoint_id(),
        %pairing_code,
        "NexusBridgeService ready for pre-login / P2P connections"
    );

    // Channels bridging QUIC session <-> Named Pipe worker
    let (to_worker_ctrl_tx, _) = broadcast::channel::<ControlMessage>(128);
    let (to_worker_bulk_tx, _) = broadcast::channel::<BulkMessage>(32);
    let (from_worker_vid_tx, _) = broadcast::channel::<VideoPacket>(16);
    let (from_worker_bulk_tx, _) = broadcast::channel::<BulkMessage>(32);

    // Spawn session watcher to keep win-worker alive in active console session
    tokio::spawn(worker_supervisor_loop());

    // Spawn Named Pipe IPC server
    tokio::spawn(pipe_server_loop(
        to_worker_ctrl_tx.clone(),
        to_worker_bulk_tx.clone(),
        from_worker_vid_tx.clone(),
        from_worker_bulk_tx.clone(),
    ));

    // Accept incoming QUIC sessions (re-accepts automatically after disconnect/reboot)
    let active_session = Arc::new(Mutex::new(()));
    loop {
        tokio::select! {
            _ = async {
                if let Some(rx) = shutdown_rx.as_mut() {
                    let _ = rx.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                info!("Shutdown signal received");
                break;
            }
            accepted = transport.accept() => {
                match accepted {
                    Ok(Some(session)) => {
                        let _guard = active_session.lock().await;
                        info!(remote = %session.remote_id, name = %session.remote_name, "Peer connected to WindowsService");
                        handle_quic_session(
                            session,
                            to_worker_ctrl_tx.clone(),
                            to_worker_bulk_tx.clone(),
                            from_worker_vid_tx.subscribe(),
                            from_worker_bulk_tx.subscribe(),
                            dir.join("ReceivedFiles"),
                        ).await;
                    }
                    Ok(None) => break,
                    Err(e) => {
                        warn!(%e, "Incoming QUIC accept failed");
                    }
                }
            }
        }
    }

    transport.close().await;
    Ok(())
}

async fn handle_quic_session(
    session: NexusSession,
    to_worker_ctrl: broadcast::Sender<ControlMessage>,
    to_worker_bulk: broadcast::Sender<BulkMessage>,
    mut from_worker_vid: broadcast::Receiver<VideoPacket>,
    mut from_worker_bulk: broadcast::Receiver<BulkMessage>,
    download_dir: PathBuf,
) {
    let path_type = session.path_type;
    let mut ctrl_tx = session.control_tx;
    let mut ctrl_rx = session.control_rx;
    let mut vid_tx = session.video_tx;
    let mut _vid_rx = session.video_rx;
    let mut bulk_tx = session.bulk_tx;
    let mut bulk_rx = session.bulk_rx;

    // Immediately inform worker of initial connection path type & request fresh IDR
    let _ = to_worker_ctrl.send(ControlMessage::LinkMetrics {
        path_type,
        rtt_ms: 0,
    });
    let _ = to_worker_ctrl.send(ControlMessage::RequestKeyframe);

    let (done_tx, mut done_rx) = mpsc::channel::<()>(1);
    let video_queue = LatestFrameQueue::new();

    // Feed worker frames into bounded LatestFrameQueue (drops stale P-frames on congestion)
    let vq_in = video_queue.clone();
    let vid_feed_task = tokio::spawn(async move {
        loop {
            match from_worker_vid.recv().await {
                Ok(pkt) => {
                    vq_in.push(pkt);
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });

    // Control RX -> Worker or SendSAS
    let done_ctrl = done_tx.clone();
    let to_worker_ctrl_rx = to_worker_ctrl.clone();
    let ctrl_task = tokio::spawn(async move {
        loop {
            match ctrl_rx.recv().await {
                Ok(ControlMessage::SendSas) => {
                    info!("Executing SendSAS (Ctrl+Alt+Del)");
                    tokio::task::spawn_blocking(trigger_sas);
                }
                Ok(ControlMessage::Ping { timestamp_ms }) => {
                    let _ = ctrl_tx.send(&ControlMessage::Pong { timestamp_ms }).await;
                }
                Ok(msg) => {
                    let _ = to_worker_ctrl_rx.send(msg);
                }
                Err(e) => {
                    info!(%e, "Control stream closed");
                    let _ = done_ctrl.send(()).await;
                    break;
                }
            }
        }
    });

    // Video TX <- LatestFrameQueue (requests keyframe if congestion dropped P-frames)
    let vq_out = video_queue.clone();
    let to_worker_ctrl_vid = to_worker_ctrl.clone();
    let vid_task = tokio::spawn(async move {
        while let Some(pkt) = vq_out.pop().await {
            if vq_out.take_dropped_flag() && !pkt.is_keyframe {
                let _ = to_worker_ctrl_vid.send(ControlMessage::RequestKeyframe);
            }
            if vid_tx.send(&pkt).await.is_err() {
                break;
            }
        }
    });

    // Bulk TX <- Worker
    let bulk_tx_task = tokio::spawn(async move {
        loop {
            match from_worker_bulk.recv().await {
                Ok(msg) => {
                    if bulk_tx.send(&msg).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });

    // Bulk RX -> Clipboard / File Receive
    let bulk_rx_task = tokio::spawn(async move {
        let _ = std::fs::create_dir_all(&download_dir);
        let mut active_file: Option<(u64, std::fs::File)> = None;
        while let Ok(msg) = bulk_rx.recv().await {
            match &msg {
                BulkMessage::ClipboardSync { .. } => {
                    let _ = to_worker_bulk.send(msg);
                }
                BulkMessage::FileOffer {
                    transfer_id,
                    filename,
                    ..
                } => {
                    let safe_name = Path::new(filename)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("received.bin");
                    if let Ok(f) = std::fs::File::create(download_dir.join(safe_name)) {
                        active_file = Some((*transfer_id, f));
                    }
                }
                BulkMessage::FileChunk {
                    transfer_id, data, ..
                } => {
                    if let Some((id, f)) = active_file.as_mut() {
                        if *id == *transfer_id {
                            use std::io::Write;
                            let _ = f.write_all(data);
                        }
                    }
                }
                BulkMessage::FileComplete { transfer_id, .. } => {
                    if let Some((id, _)) = active_file.as_ref() {
                        if *id == *transfer_id {
                            active_file = None;
                        }
                    }
                }
                _ => {}
            }
        }
    });

    let _ = done_rx.recv().await;
    video_queue.close();
    ctrl_task.abort();
    vid_feed_task.abort();
    vid_task.abort();
    bulk_tx_task.abort();
    bulk_rx_task.abort();
}

async fn pipe_server_loop(
    to_worker_ctrl: broadcast::Sender<ControlMessage>,
    to_worker_bulk: broadcast::Sender<BulkMessage>,
    from_worker_vid: broadcast::Sender<VideoPacket>,
    from_worker_bulk: broadcast::Sender<BulkMessage>,
) {
    loop {
        let server = match create_acl_pipe_server() {
            Ok(s) => s,
            Err(e) => {
                error!(%e, "Failed to create SDDL-protected named pipe server");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };

        if let Err(e) = server.connect().await {
            warn!(%e, "Named pipe connect error");
            continue;
        }

        info!("win-worker connected to Named Pipe IPC");
        handle_worker_pipe(
            server,
            to_worker_ctrl.subscribe(),
            to_worker_bulk.subscribe(),
            from_worker_vid.clone(),
            from_worker_bulk.clone(),
        )
        .await;
    }
}

/// Creates a Named Pipe instance protected by an explicit SDDL ACL:
/// only NT AUTHORITY\SYSTEM (SY) and BUILTIN\Administrators (BA) have access.
fn create_acl_pipe_server() -> Result<NamedPipeServer> {
    let sddl: Vec<u16> = "D:(A;;GA;;;SY)(A;;GA;;;BA)\0".encode_utf16().collect();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .context("ConvertStringSecurityDescriptorToSecurityDescriptorW failed")?;

        let mut sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };

        let res = ServerOptions::new()
            .first_pipe_instance(false)
            .create_with_security_attributes_raw(PIPE_NAME, &mut sa as *mut _ as *mut _);

        let _ = LocalFree(HLOCAL(sd.0));
        Ok(res?)
    }
}

async fn handle_worker_pipe(
    pipe: NamedPipeServer,
    mut to_worker_ctrl: broadcast::Receiver<ControlMessage>,
    mut to_worker_bulk: broadcast::Receiver<BulkMessage>,
    from_worker_vid: broadcast::Sender<VideoPacket>,
    from_worker_bulk: broadcast::Sender<BulkMessage>,
) {
    let (mut reader, mut writer) = tokio::io::split(pipe);

    let write_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                res = to_worker_ctrl.recv() => {
                    match res {
                        Ok(msg) => {
                            if writer.write_u8(StreamKind::Control as u8).await.is_err()
                                || write_frame(&mut writer, &msg).await.is_err()
                            {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
                res = to_worker_bulk.recv() => {
                    match res {
                        Ok(msg) => {
                            if writer.write_u8(StreamKind::Bulk as u8).await.is_err()
                                || write_frame(&mut writer, &msg).await.is_err()
                            {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            }
        }
    });

    loop {
        let Ok(tag) = reader.read_u8().await else {
            break;
        };
        match StreamKind::try_from(tag) {
            Ok(StreamKind::Video) => {
                let Ok(pkt) = read_frame::<_, VideoPacket>(&mut reader).await else {
                    break;
                };
                let _ = from_worker_vid.send(pkt);
            }
            Ok(StreamKind::Bulk) => {
                let Ok(msg) = read_frame::<_, BulkMessage>(&mut reader).await else {
                    break;
                };
                let _ = from_worker_bulk.send(msg);
            }
            _ => break,
        }
    }

    write_task.abort();
    info!("win-worker disconnected from Named Pipe IPC");
}

async fn worker_supervisor_loop() {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let worker_exe = exe_dir.join("nexus-win-worker.exe");

    let mut current_session: Option<u32> = None;
    let mut child_handle: Option<isize> = None;

    loop {
        let active_session = unsafe { WTSGetActiveConsoleSessionId() };
        let need_spawn = if active_session == 0xFFFF_FFFF {
            false
        } else if current_session != Some(active_session) {
            true
        } else if let Some(raw_h) = child_handle {
            !is_process_alive(HANDLE(raw_h as *mut _))
        } else {
            true
        };

        if need_spawn && worker_exe.exists() {
            if let Some(old) = child_handle.take() {
                unsafe {
                    let _ = CloseHandle(HANDLE(old as *mut _));
                }
            }
            match spawn_worker_in_session(&worker_exe, active_session) {
                Ok(h) => {
                    info!(session_id = active_session, "Spawned nexus-win-worker in active console session");
                    current_session = Some(active_session);
                    child_handle = Some(h.0 as isize);
                }
                Err(e) => {
                    warn!(%e, session_id = active_session, "Failed to spawn worker in session (normal in non-SYSTEM --console dev mode)");
                }
            }
        }

        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn is_process_alive(h: HANDLE) -> bool {
    use windows::Win32::Foundation::WAIT_TIMEOUT;
    use windows::Win32::System::Threading::WaitForSingleObject;
    unsafe { WaitForSingleObject(h, 0) == WAIT_TIMEOUT }
}

fn spawn_worker_in_session(worker_path: &Path, session_id: u32) -> Result<HANDLE> {
    unsafe {
        let mut proc_token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut proc_token)
            .context("OpenProcessToken failed")?;

        let mut dup_token = HANDLE::default();
        let dup_res = DuplicateTokenEx(
            proc_token,
            TOKEN_ALL_ACCESS,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut dup_token,
        );
        let _ = CloseHandle(proc_token);
        dup_res.context("DuplicateTokenEx failed")?;

        let sid_bytes = session_id;
        SetTokenInformation(
            dup_token,
            TokenSessionId,
            &sid_bytes as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        )
        .context("SetTokenInformation(TokenSessionId) failed")?;

        let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
        let mut cmdline: Vec<u16> = format!("\"{}\"\0", worker_path.display())
            .encode_utf16()
            .collect();

        let mut si = STARTUPINFOW::default();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = PWSTR(desktop.as_mut_ptr());
        si.dwFlags = STARTF_USESHOWWINDOW;
        si.wShowWindow = SW_HIDE.0 as u16;

        let mut pi = PROCESS_INFORMATION::default();
        let create_res = CreateProcessAsUserW(
            dup_token,
            PCWSTR::null(),
            PWSTR(cmdline.as_mut_ptr()),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        );
        let _ = CloseHandle(dup_token);
        create_res.context("CreateProcessAsUserW failed")?;
        let _ = CloseHandle(pi.hThread);
        Ok(pi.hProcess)
    }
}

fn trigger_sas() {
    unsafe {
        let dll_name: Vec<u16> = "sas.dll\0".encode_utf16().collect();
        let module: HMODULE = match LoadLibraryW(PCWSTR(dll_name.as_ptr())) {
            Ok(m) => m,
            Err(e) => {
                warn!(%e, "Failed to load sas.dll");
                return;
            }
        };
        if let Some(proc) = GetProcAddress(module, windows::core::s!("SendSAS")) {
            let send_sas: unsafe extern "system" fn(windows::Win32::Foundation::BOOL) =
                std::mem::transmute(proc);
            send_sas(false.into());
        } else {
            warn!("SendSAS export not found in sas.dll");
        }
    }
}
