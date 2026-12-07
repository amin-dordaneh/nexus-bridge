#![windows_subsystem = "windows"]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use jpeg_encoder::{ColorType, Encoder as JpegEncoder};
use nexus_protocol::{
    read_frame, write_frame, BulkMessage, ConnectionPathType, ControlMessage, InputEvent,
    MouseButtonKind, QualityPreset, StreamKind, VideoCodec, VideoPacket,
};
use openh264::encoder::{BitRate, Encoder as H264RawEncoder, EncoderConfig, FrameRate, FrameType};
use openh264::formats::{RgbSliceU8, YUVBuffer};
use openh264::OpenH264API;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::sync::mpsc;
use tracing::{info, warn};
use windows::core::Interface;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop, SetThreadDesktop,
    DF_ALLOWOTHERACCOUNTHOOK, HDESK, UOI_NAME,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

const PIPE_NAME: &str = r"\\.\pipe\NexusBridgeIPC";
const CF_UNICODETEXT_FMT: u32 = 13;

struct AdaptiveSettings {
    /// 0=Auto, 1=UltraLan, 2=Balanced, 3=LowBandwidth
    preset: AtomicU8,
    /// 0=LanDirect, 1=InternetP2P, 2=InternetRelay
    path_type: AtomicU8,
    rtt_ms: AtomicU32,
}

impl AdaptiveSettings {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            preset: AtomicU8::new(0),
            path_type: AtomicU8::new(1),
            rtt_ms: AtomicU32::new(0),
        })
    }

    fn set_preset(&self, p: QualityPreset) {
        let v = match p {
            QualityPreset::Auto => 0,
            QualityPreset::UltraLan => 1,
            QualityPreset::Balanced => 2,
            QualityPreset::LowBandwidth => 3,
        };
        self.preset.store(v, Ordering::Relaxed);
    }

    fn set_metrics(&self, path: ConnectionPathType, rtt: u32) {
        let p = match path {
            ConnectionPathType::LanDirect => 0,
            ConnectionPathType::InternetP2P => 1,
            ConnectionPathType::InternetRelay => 2,
        };
        self.path_type.store(p, Ordering::Relaxed);
        self.rtt_ms.store(rtt, Ordering::Relaxed);
    }

    /// Returns (max_width, target_fps, bitrate_bps)
    fn effective_profile(&self) -> (u32, u32, u32) {
        let preset = self.preset.load(Ordering::Relaxed);
        let path = self.path_type.load(Ordering::Relaxed);
        let rtt = self.rtt_ms.load(Ordering::Relaxed);

        let effective = match preset {
            1 => 1,
            2 => 2,
            3 => 3,
            _ => match path {
                0 => 1, // LanDirect -> Ultra
                2 => 3, // InternetRelay -> LowBandwidth
                _ => {
                    if rtt > 140 {
                        3
                    } else {
                        2
                    }
                }
            },
        };

        match effective {
            1 => (1920, 60, 6_000_000),
            3 => (960, 24, 950_000),
            _ => (1280, 35, 2_200_000),
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let program_data = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into());
    let log_dir = std::path::Path::new(&program_data).join("NexusBridge");
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("worker.log");

    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::io::sink)
            .init();
    }

    info!("nexus-win-worker starting (OpenH264 primary)");

    loop {
        match connect_and_run().await {
            Ok(()) => info!("Pipe session ended cleanly; reconnecting"),
            Err(e) => warn!(%e, "Pipe session error; retrying in 1s"),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn connect_and_run() -> Result<()> {
    let client = ClientOptions::new()
        .open(PIPE_NAME)
        .context("Failed to open Named Pipe")?;
    info!("Connected to NexusBridgeService Named Pipe");

    let (mut reader, mut writer) = tokio::io::split(client);
    let (vid_tx, mut vid_rx) = mpsc::channel::<VideoPacket>(2);
    let (bulk_tx, mut bulk_rx) = mpsc::channel::<BulkMessage>(16);
    let (ctrl_in_tx, mut ctrl_in_rx) = mpsc::unbounded_channel::<ControlMessage>();
    let (clip_in_tx, mut clip_in_rx) = mpsc::unbounded_channel::<String>();

    let stop = Arc::new(AtomicBool::new(false));
    let force_keyframe = Arc::new(AtomicBool::new(true));
    let adaptive = AdaptiveSettings::new();

    // Capture + OpenH264 encode thread
    let stop_cap = stop.clone();
    let kf_cap = force_keyframe.clone();
    let adaptive_cap = adaptive.clone();
    let vid_tx_cap = vid_tx.clone();
    std::thread::spawn(move || {
        capture_loop(stop_cap, kf_cap, adaptive_cap, vid_tx_cap);
    });

    // Input + Clipboard thread
    let stop_inp = stop.clone();
    let bulk_tx_clip = bulk_tx.clone();
    std::thread::spawn(move || {
        input_and_clipboard_loop(stop_inp, &mut ctrl_in_rx, &mut clip_in_rx, bulk_tx_clip);
    });

    // Pipe writer task
    let write_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(pkt) = vid_rx.recv() => {
                    if writer.write_u8(StreamKind::Video as u8).await.is_err()
                        || write_frame(&mut writer, &pkt).await.is_err()
                    {
                        break;
                    }
                }
                Some(msg) = bulk_rx.recv() => {
                    if writer.write_u8(StreamKind::Bulk as u8).await.is_err()
                        || write_frame(&mut writer, &msg).await.is_err()
                    {
                        break;
                    }
                }
                else => break,
            }
        }
    });

    // Pipe reader loop
    loop {
        let Ok(tag) = reader.read_u8().await else {
            break;
        };
        match StreamKind::try_from(tag) {
            Ok(StreamKind::Control) => {
                let Ok(msg) = read_frame::<_, ControlMessage>(&mut reader).await else {
                    break;
                };
                match msg {
                    ControlMessage::RequestKeyframe => {
                        force_keyframe.store(true, Ordering::Relaxed);
                    }
                    ControlMessage::SetQualityPreset(p) => {
                        adaptive.set_preset(p);
                        force_keyframe.store(true, Ordering::Relaxed);
                    }
                    ControlMessage::LinkMetrics { path_type, rtt_ms } => {
                        adaptive.set_metrics(path_type, rtt_ms);
                    }
                    other => {
                        let _ = ctrl_in_tx.send(other);
                    }
                }
            }
            Ok(StreamKind::Bulk) => {
                let Ok(msg) = read_frame::<_, BulkMessage>(&mut reader).await else {
                    break;
                };
                if let BulkMessage::ClipboardSync { text, .. } = msg {
                    let _ = clip_in_tx.send(text);
                }
            }
            _ => break,
        }
    }

    stop.store(true, Ordering::Relaxed);
    write_task.abort();
    Ok(())
}

fn desktop_name(hdesk: HDESK) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut needed = 0u32;
    unsafe {
        if GetUserObjectInformationW(
            HANDLE(hdesk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut c_void),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
        .is_ok()
        {
            let len = (needed as usize / 2).saturating_sub(1);
            return Some(String::from_utf16_lossy(&buf[..len]));
        }
    }
    None
}

fn sync_thread_to_input_desktop(last_name: &mut String) -> bool {
    unsafe {
        let Ok(input_desk) = OpenInputDesktop(
            DF_ALLOWOTHERACCOUNTHOOK,
            false,
            windows::Win32::System::StationsAndDesktops::DESKTOP_ACCESS_FLAGS(0x01FF),
        ) else {
            return false;
        };
        let new_name = desktop_name(input_desk).unwrap_or_default();
        let cur_name = GetThreadDesktop(GetCurrentThreadId())
            .ok()
            .and_then(desktop_name)
            .unwrap_or_default();

        if new_name != cur_name || new_name != *last_name {
            if SetThreadDesktop(input_desk).is_ok() {
                info!(desktop = %new_name, "Switched thread to active input desktop");
                *last_name = new_name;
                return true;
            }
        }
        let _ = CloseDesktop(input_desk);
        false
    }
}

struct DxgiCapturer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dupl: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
}

impl DxgiCapturer {
    fn new() -> Result<Self> {
        unsafe {
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.context("D3D11 device missing")?;
            let context = context.context("D3D11 context missing")?;

            let dxgi_device: IDXGIDevice = device.cast()?;
            let adapter: IDXGIAdapter = dxgi_device.GetAdapter()?;
            let output: IDXGIOutput = adapter.EnumOutputs(0)?;
            let output1: IDXGIOutput1 = output.cast()?;
            let dupl = output1.DuplicateOutput(&device)?;
            let desc = dupl.GetDesc();

            Ok(Self {
                device,
                context,
                dupl,
                staging: None,
                width: desc.ModeDesc.Width,
                height: desc.ModeDesc.Height,
            })
        }
    }

    fn capture_rgb(&mut self, timeout_ms: u32) -> Result<Option<(u32, u32, Vec<u8>)>> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            if let Err(e) = self.dupl.AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource) {
                if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(None);
                }
                return Err(e.into());
            }

            let tex: ID3D11Texture2D = resource.context("Missing desktop resource")?.cast()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            self.width = desc.Width;
            self.height = desc.Height;

            if self.staging.is_none() {
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: desc.Width,
                    Height: desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: desc.SampleDesc,
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut st = None;
                self.device.CreateTexture2D(&staging_desc, None, Some(&mut st))?;
                self.staging = st;
            }

            let staging = self.staging.as_ref().unwrap();
            self.context.CopyResource(staging, &tex);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;

            let w = self.width as usize;
            let h = self.height as usize;
            let pitch = mapped.RowPitch as usize;
            let src = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * h);
            let mut rgb = Vec::with_capacity(w * h * 3);
            for y in 0..h {
                let row = &src[y * pitch..y * pitch + w * 4];
                for px in row.chunks_exact(4) {
                    rgb.push(px[2]);
                    rgb.push(px[1]);
                    rgb.push(px[0]);
                }
            }

            self.context.Unmap(staging, 0);
            let _ = self.dupl.ReleaseFrame();

            Ok(Some((self.width, self.height, rgb)))
        }
    }
}

fn capture_gdi_rgb() -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN).max(1) as u32;
        let h = GetSystemMetrics(SM_CYSCREEN).max(1) as u32;
        let hdc_screen = GetDC(HWND::default());
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        let hbm = CreateCompatibleBitmap(hdc_screen, w as i32, h as i32);
        let old = SelectObject(hdc_mem, hbm);

        let blt_ok = BitBlt(hdc_mem, 0, 0, w as i32, h as i32, hdc_screen, 0, 0, SRCCOPY);

        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w as i32;
        bmi.bmiHeader.biHeight = -(h as i32);
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bgra = vec![0u8; (w * h * 4) as usize];
        if blt_ok.is_ok() {
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                h,
                Some(bgra.as_mut_ptr() as *mut c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
        }

        SelectObject(hdc_mem, old);
        let _ = DeleteObject(hbm);
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(HWND::default(), hdc_screen);

        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in bgra.chunks_exact(4) {
            rgb.push(px[2]);
            rgb.push(px[1]);
            rgb.push(px[0]);
        }
        Ok((w, h, rgb))
    }
}

/// Scales RGB24 frame down if wider than `max_w`, aligning dimensions to multiples of 16 for H.264.
fn scale_rgb_aligned(w: u32, h: u32, rgb: &[u8], max_w: u32) -> (u32, u32, Vec<u8>) {
    let target_w = ((w.min(max_w)) / 16).max(1) * 16;
    let raw_h = ((h as f32) * (target_w as f32 / w.max(1) as f32)) as u32;
    let target_h = (raw_h / 16).max(1) * 16;

    if target_w == w && target_h == h {
        return (w, h, rgb.to_vec());
    }

    let mut out = vec![0u8; (target_w * target_h * 3) as usize];
    for dy in 0..target_h {
        let sy = (dy * h) / target_h;
        for dx in 0..target_w {
            let sx = (dx * w) / target_w;
            let src_i = ((sy * w + sx) * 3) as usize;
            let dst_i = ((dy * target_w + dx) * 3) as usize;
            out[dst_i] = rgb[src_i];
            out[dst_i + 1] = rgb[src_i + 1];
            out[dst_i + 2] = rgb[src_i + 2];
        }
    }
    (target_w, target_h, out)
}

struct H264StreamEncoder {
    encoder: H264RawEncoder,
    width: u32,
    height: u32,
    bitrate_bps: u32,
    fps: u32,
}

impl H264StreamEncoder {
    fn new(width: u32, height: u32, bitrate_bps: u32, fps: u32) -> Result<Self> {
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate_bps))
            .max_frame_rate(FrameRate::from_hz(fps as f32));
        let encoder = H264RawEncoder::with_api_config(OpenH264API::from_source(), cfg)
            .map_err(|e| anyhow::anyhow!("OpenH264 init failed: {e:?}"))?;
        Ok(Self {
            encoder,
            width,
            height,
            bitrate_bps,
            fps,
        })
    }

    fn encode_rgb(&mut self, rgb: &[u8], force_idr: bool) -> Result<(Vec<u8>, bool)> {
        if force_idr {
            self.encoder.force_intra_frame();
        }
        let yuv = YUVBuffer::from_rgb_source(RgbSliceU8::new(
            rgb,
            (self.width as usize, self.height as usize),
        ));
        let bitstream = self
            .encoder
            .encode(&yuv)
            .map_err(|e| anyhow::anyhow!("OpenH264 encode failed: {e:?}"))?;
        let is_key = matches!(bitstream.frame_type(), FrameType::IDR | FrameType::I);
        Ok((bitstream.to_vec(), is_key))
    }
}

fn encode_jpeg(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(64 * 1024);
    let encoder = JpegEncoder::new(&mut out, 65);
    encoder.encode(rgb, width as u16, height as u16, ColorType::Rgb)?;
    Ok(out)
}

fn capture_loop(
    stop: Arc<AtomicBool>,
    force_keyframe: Arc<AtomicBool>,
    adaptive: Arc<AdaptiveSettings>,
    vid_tx: mpsc::Sender<VideoPacket>,
) {
    let mut last_desktop = String::new();
    let mut dxgi: Option<DxgiCapturer> = None;
    let mut h264: Option<H264StreamEncoder> = None;
    let mut seq = 0u64;
    let start = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        if sync_thread_to_input_desktop(&mut last_desktop) {
            dxgi = None;
            force_keyframe.store(true, Ordering::Relaxed);
        }

        if dxgi.is_none() {
            dxgi = DxgiCapturer::new().ok();
        }

        let (max_w, fps, bps) = adaptive.effective_profile();
        let frame_interval_ms = (1000 / fps.max(1)).max(16);

        let frame_rgb = if let Some(cap) = dxgi.as_mut() {
            match cap.capture_rgb(frame_interval_ms) {
                Ok(Some(f)) => Some(f),
                Ok(None) => {
                    if force_keyframe.load(Ordering::Relaxed) {
                        capture_gdi_rgb().ok()
                    } else {
                        None
                    }
                }
                Err(e) => {
                    if let Some(win_err) = e.downcast_ref::<windows::core::Error>() {
                        if win_err.code() == DXGI_ERROR_ACCESS_LOST {
                            dxgi = None;
                        }
                    } else {
                        dxgi = None;
                    }
                    capture_gdi_rgb().ok()
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(frame_interval_ms as u64));
            capture_gdi_rgb().ok()
        };

        if let Some((raw_w, raw_h, raw_rgb)) = frame_rgb {
            let (w, h, rgb) = scale_rgb_aligned(raw_w, raw_h, &raw_rgb, max_w);
            let need_recreate = h264.as_ref().map_or(true, |enc| {
                enc.width != w || enc.height != h || enc.bitrate_bps != bps || enc.fps != fps
            });
            if need_recreate {
                h264 = H264StreamEncoder::new(w, h, bps, fps).ok();
                force_keyframe.store(true, Ordering::Relaxed);
            }

            let want_idr = force_keyframe.swap(false, Ordering::Relaxed);
            if let Some(enc) = h264.as_mut() {
                if let Ok((nalus, is_key)) = enc.encode_rgb(&rgb, want_idr) {
                    if !nalus.is_empty() {
                        seq += 1;
                        let _ = vid_tx.try_send(VideoPacket {
                            codec: VideoCodec::H264AnnexB,
                            width: w,
                            height: h,
                            timestamp_us: start.elapsed().as_micros() as u64,
                            is_keyframe: is_key,
                            sequence: seq,
                            data: nalus,
                        });
                        continue;
                    }
                }
            }

            // Emergency JPEG fallback if OpenH264 is unavailable
            if let Ok(jpeg) = encode_jpeg(w, h, &rgb) {
                seq += 1;
                let _ = vid_tx.try_send(VideoPacket {
                    codec: VideoCodec::Jpeg,
                    width: w,
                    height: h,
                    timestamp_us: start.elapsed().as_micros() as u64,
                    is_keyframe: true,
                    sequence: seq,
                    data: jpeg,
                });
            }
        }
    }
}

fn input_and_clipboard_loop(
    stop: Arc<AtomicBool>,
    ctrl_rx: &mut mpsc::UnboundedReceiver<ControlMessage>,
    clip_rx: &mut mpsc::UnboundedReceiver<String>,
    bulk_tx: mpsc::Sender<BulkMessage>,
) {
    let mut last_desktop = String::new();
    let mut last_clip_seq = unsafe { GetClipboardSequenceNumber() };
    let mut suppress_next_clip = false;

    while !stop.load(Ordering::Relaxed) {
        sync_thread_to_input_desktop(&mut last_desktop);

        while let Ok(msg) = ctrl_rx.try_recv() {
            if let ControlMessage::Input(ev) = msg {
                inject_input(ev);
            }
        }

        while let Ok(text) = clip_rx.try_recv() {
            suppress_next_clip = true;
            set_windows_clipboard(&text);
        }

        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq != last_clip_seq {
            last_clip_seq = seq;
            if suppress_next_clip {
                suppress_next_clip = false;
            } else if let Some(text) = get_windows_clipboard() {
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                let _ = bulk_tx.try_send(BulkMessage::ClipboardSync {
                    mime: "text/plain".into(),
                    text,
                    timestamp_ms: ts,
                });
            }
        }

        std::thread::sleep(Duration::from_millis(10));
    }
}

fn inject_input(ev: InputEvent) {
    let to_abs = |v: f32| -> i32 { (v.clamp(0.0, 1.0) * 65535.0) as i32 };
    match ev {
        InputEvent::MouseMove { x_norm, y_norm } => {
            send_mouse(
                to_abs(x_norm),
                to_abs(y_norm),
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            );
        }
        InputEvent::MouseButton {
            button,
            pressed,
            x_norm,
            y_norm,
        } => {
            let flag = match (button, pressed) {
                (MouseButtonKind::Left, true) => MOUSEEVENTF_LEFTDOWN,
                (MouseButtonKind::Left, false) => MOUSEEVENTF_LEFTUP,
                (MouseButtonKind::Right, true) => MOUSEEVENTF_RIGHTDOWN,
                (MouseButtonKind::Right, false) => MOUSEEVENTF_RIGHTUP,
                (MouseButtonKind::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
                (MouseButtonKind::Middle, false) => MOUSEEVENTF_MIDDLEUP,
            };
            send_mouse(
                to_abs(x_norm),
                to_abs(y_norm),
                0,
                flag | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            );
        }
        InputEvent::MouseWheel { delta_x, delta_y } => {
            if delta_y.abs() > 0.01 {
                send_mouse(0, 0, (delta_y * 120.0) as i32, MOUSEEVENTF_WHEEL);
            }
            if delta_x.abs() > 0.01 {
                send_mouse(0, 0, (delta_x * 120.0) as i32, MOUSEEVENTF_HWHEEL);
            }
        }
        InputEvent::KeyEvent {
            scan_code,
            vk_code,
            pressed,
            text,
        } => {
            if let Some(t) = text {
                if pressed {
                    for ch in t.encode_utf16() {
                        send_key_raw(0, ch, KEYEVENTF_UNICODE);
                        send_key_raw(0, ch, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
                    }
                    return;
                }
            }
            let mut flags = if scan_code != 0 {
                KEYEVENTF_SCANCODE
            } else {
                Default::default()
            };
            if !pressed {
                flags |= KEYEVENTF_KEYUP;
            }
            send_key_raw(vk_code as u16, scan_code as u16, flags);
        }
        _ => {}
    }
}

fn send_mouse(
    dx: i32,
    dy: i32,
    mouse_data: i32,
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_key_raw(
    vk: u16,
    scan: u16,
    flags: windows::Win32::UI::Input::KeyboardAndMouse::KEYBD_EVENT_FLAGS,
) {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

fn get_windows_clipboard() -> Option<String> {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT_FMT).ok()?;
            let ptr = GlobalLock(HGLOBAL(handle.0 as *mut c_void)) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let s = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(HGLOBAL(handle.0 as *mut c_void));
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

fn set_windows_clipboard(text: &str) {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = utf16.len() * 2;
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let ptr = GlobalLock(hmem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
                let _ = GlobalUnlock(hmem);
                if SetClipboardData(CF_UNICODETEXT_FMT, HANDLE(hmem.0)).is_err() {
                    let _ = GlobalFree(hmem);
                }
            } else {
                let _ = GlobalFree(hmem);
            }
        }
        let _ = CloseClipboard();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openh264_encodes_annex_b_idr() {
        let (w, h, rgb) = scale_rgb_aligned(640, 360, &vec![128u8; 640 * 360 * 3], 640);
        assert_eq!(w % 16, 0);
        assert_eq!(h % 16, 0);
        let mut enc = H264StreamEncoder::new(w, h, 1_000_000, 30).unwrap();
        let (nalus, is_key) = enc.encode_rgb(&rgb, true).unwrap();
        assert!(is_key);
        assert!(nalus.starts_with(&[0, 0, 0, 1]));
    }
}
