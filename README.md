<div align="center">

# NexusBridge

**Universal Bidirectional Remote Control for Windows & Android — Over Offline LAN or Internet P2P/Relay**

[![Rust](https://img.shields.io/badge/Rust-1.80%2B-orange?logo=rust)](https://www.rust-lang.org/)
[![Tauri v2](https://img.shields.io/badge/Tauri-v2-24C8DB?logo=tauri)](https://v2.tauri.app/)
[![Kotlin](https://img.shields.io/badge/Android-Kotlin%20%2F%20API%2028--34-7F52FF?logo=kotlin)](https://kotlinlang.org/)
[![QUIC / iroh](https://img.shields.io/badge/Transport-iroh%20QUIC%20P2P-38BDF8)](https://iroh.computer/)
[![License: MIT](https://img.shields.io/badge/License-MIT-22C55E.svg)](LICENSE)
[![Release: v1.0.0](https://img.shields.io/badge/Release-v1.0.0-3B82F6.svg)](https://github.com/amin-dordaneh/nexus-bridge/releases/latest)

</div>

---

## Direct Downloads (v1.0.0)

| Platform | Artifact | Size | SHA-256 | Download |
|---|---|---|---|---|
| **Windows 10/11 (x64)** | `NexusBridge-Setup-x64.exe` | 9.74 MiB | `08F8D12AA93EFD8EEF04DC35F863FCE533092EB774C7C344747BA77C640285EF` | [**Download Installer**](https://github.com/amin-dordaneh/nexus-bridge/releases/latest/download/NexusBridge-Setup-x64.exe) |
| **Android (arm64-v8a, API 28+)** | `NexusBridge-Android-arm64.apk` | 31.35 MiB | `41F53B94F46E589526C0CED8BC1EDD40A2C30C335A84F335D160708EDFE12413` | [**Download Signed APK**](https://github.com/amin-dordaneh/nexus-bridge/releases/latest/download/NexusBridge-Android-arm64.apk) |

---

## Feature Matrix

- **All 4 Remote Control Modes:**
  - **Android → Windows:** Full remote desktop control including Lock Screen, Login Screen, UAC prompts, `Ctrl+Alt+Del` (`SendSAS`), and automatic pre-login reconnect after reboot.
  - **Windows → Android:** Full remote touch/navigation control, waking a locked screen, and remote unlock via **PIN**, **Password**, or **3×3 Pattern**.
  - **Android ↔ Android (Phone-to-Phone):** Control one Android phone from another with adaptive touch, navigation bar, and remote unlock.
  - **Windows ↔ Windows (Desktop-to-Desktop):** Full mouse, scroll wheel, virtual-key keyboard forwarding (`Ctrl`, `Alt`, `Shift`, `Win`, `F1–F12`), and `Ctrl+Alt+Del`.
- **True Offline LAN + Zero-LAN Internet P2P/Relay:**
  - **Offline LAN Auto-Discovery:** UDP `41729` broadcast/multicast beacon (`NXBR`) discovers nearby Windows & Android peers on local Wi-Fi/Ethernet and dials direct LAN `SocketAddr`s with zero internet dependency.
  - **Internet P2P + Encrypted Relay Fallback:** Powered by `iroh` QUIC hole-punching with automatic fallback to public or self-hosted relays.
  - **Live Transport Badge:** Displays `LAN Direct`, `Internet P2P`, or `Internet Relay` in real time.
- **Windows Session 0 `SYSTEM` Split Architecture:**
  - `nexus-win-service.exe` runs in Session 0 (`NT AUTHORITY\SYSTEM`), spawns `nexus-win-worker.exe` (windowless) into the active console session, switches desktops via `OpenInputDesktop` / `SetThreadDesktop` (`Default` ↔ `Winlogon` ↔ UAC), and invokes `SendSAS(FALSE)` via `sas.dll`.
- **Persistent Android Screen Share & Remote Auto-Start:**
  - Keeps `MediaProjection` + `VirtualDisplay` alive across screen-off (`ACTION_SCREEN_OFF`), pausing encoding to save bandwidth and immediately emitting an IDR keyframe on unlock/screen-on.
  - **Remote Auto-Start Screen Share:** Transparent `ScreenShareConsentActivity` + `NexusAccessibilityService` auto-confirms the Android 14+ capture prompt (selecting *"Share entire screen"*), or falls back cleanly to `NeedsConsent` if blocked by the ROM.
- **Low-Latency H.264 Pipeline & Responsive Viewports:**
  - **Windows Host:** `DXGI` Desktop Duplication (+ `GDI` fallback for `Winlogon`/UAC) → `OpenH264` Constrained Baseline Annex-B encoding.
  - **Android Host:** `MediaProjection` → hardware `MediaCodec` H.264 with live `PARAMETER_KEY_VIDEO_BITRATE` adaptation.
  - **Clients:** Desktop `WebCodecs` `VideoDecoder` (with dynamic aspect-ratio canvas + Fullscreen) and Android `TextureView` hardware `MediaCodec` + `JPEG` fallback, pinch-to-zoom (`1.0×–4.0×`), two-finger pan, Portrait/Landscape rotation, and inverse-matrix coordinate mapping.
  - **Adaptive Quality & Anti-Lag Queue:** `Auto`, `Ultra/LAN` (1080p60 / 6 Mbps), `Balanced` (720p35 / 2.2 Mbps), `Fast/Low-BW` (540p24 / 950 kbps), backed by a bounded capacity-2 `LatestFrameQueue` that drops stale P-frames on congestion.
- **Extras:** Bidirectional live clipboard sync and chunked SHA-256-verified file transfer. *(Wake-on-LAN / S5 power-on from shutdown is explicitly excluded.)*

---

## Architecture

```mermaid
flowchart LR
    subgraph Android["Android App (Kotlin + UniFFI)"]
        UI_A["MainActivity / RemoteDesktopActivity"]
        CAP_A["ScreenCaptureService (MediaProjection + H.264)"]
        ACC_A["NexusAccessibilityService (Touch + Wake/Unlock)"]
        FFI["libnexus_android_ffi.so"]
    end

    subgraph Transport["iroh QUIC (TLS 1.3 Ed25519)"]
        S1["Stream 0x01: Control"]
        S2["Stream 0x02: Video (Bounded Latest-Frame)"]
        S3["Stream 0x03: Bulk (Clipboard + Files)"]
        LAN["UDP 41729 Offline LAN Beacon"]
        RLY["Public or Self-Hosted iroh-relay"]
    end

    subgraph Windows["Windows Suite"]
        SVC["win-service.exe (Session 0 SYSTEM + SendSAS)"]
        WRK["win-worker.exe (DXGI/GDI + OpenH264 + SendInput)"]
        WINUI["win-ui.exe (Tauri v2 + WebCodecs)"]
    end

    UI_A <--> FFI
    CAP_A --> FFI
    ACC_A <--> FFI
    FFI <--> S1 & S2 & S3
    FFI <-.-> LAN
    S1 & S2 & S3 <-.-> RLY
    S1 & S2 & S3 <--> SVC
    S1 & S2 & S3 <--> WINUI
    SVC <-->|"Named Pipe (SDDL: SY + BA)"| WRK
    WINUI <-.-> LAN
    SVC <-.-> LAN
```

### Monorepo Layout

| Path | Description |
|---|---|
| `crates/protocol` | Versioned `postcard` wire protocol, `DevicePlatform`, `UnlockCredential`, `LanDiscoveryBeacon` |
| `crates/transport` | `iroh` QUIC P2P + Relay, Ed25519 trust store, 3 multiplexed streams, `LatestFrameQueue`, UDP LAN beacon |
| `crates/android-ffi` | UniFFI `0.33` bindings exposing `NexusNode`, `NexusSessionHandle`, and `SessionListener` to Kotlin |
| `apps/win-service` | Session 0 `NT AUTHORITY\SYSTEM` Windows Service, `SendSAS`, session watcher, SDDL-protected Named Pipe |
| `apps/win-worker` | Windowless active-session `DXGI`/`GDI` capture, `OpenH264` encoder, `Winlogon`/UAC desktop switching, `SendInput` |
| `apps/win-ui` | Tauri v2 + TypeScript + WebCodecs desktop control center + NSIS installer hooks |
| `apps/android` | Native Kotlin Android app (`minSdk 28`, `targetSdk 34`, `arm64-v8a`) |
| `relay/` | Self-hosted `iroh-relay` Docker Compose setup |
| `scripts/` | Elevated Windows service install/uninstall scripts, icon generator, Android Rust cross-build script |

---

## Security & Privacy Model

- **End-to-End Encryption:** Every QUIC connection uses TLS 1.3 authenticated by persistent **Ed25519** keypairs (`EndpointId`). Relays only forward opaque encrypted packets and store zero user data.
- **TOFU Pairing:** First-time connections require a one-time **6-digit pairing code** before adding the peer's `EndpointId` to `trusted_peers.json`.
- **Credential Hygiene:** `UnlockCredential` implements `Zeroize` + `ZeroizeOnDrop` with redacted `Debug` output so PINs, passwords, and 3×3 patterns are wiped from memory and never logged.
- **Restricted IPC:** `\\.\pipe\NexusBridgeIPC` enforces an explicit Windows SDDL ACL (`D:(A;;GA;;;SY)(A;;GA;;;BA)`), granting access exclusively to `NT AUTHORITY\SYSTEM` and `BUILTIN\Administrators`.
- **Transparent Consent & OS Boundaries:** Android screen capture always displays the system foreground notification and requires user-enabled Accessibility + `MediaProjection` consent. OEM ROMs that restrict automated SystemUI confirmation fall back cleanly to `NeedsConsent`.

---

## Quick Start

### Windows
1. Download and run [**NexusBridge-Setup-x64.exe**](https://github.com/amin-dordaneh/nexus-bridge/releases/latest/download/NexusBridge-Setup-x64.exe) (installs per-machine, registers `NexusBridgeService` as `LocalSystem`, sets `SoftwareSASGeneration`, and adds Windows Firewall rules).
2. Launch **NexusBridge** from the Start Menu to view your **Service Endpoint ID** and **Pairing Code** (or pick nearby devices from **Nearby on LAN**).

### Android
1. Install [**NexusBridge-Android-arm64.apk**](https://github.com/amin-dordaneh/nexus-bridge/releases/latest/download/NexusBridge-Android-arm64.apk).
2. Grant **Accessibility** (for remote touch & wake/unlock), **Screen Share** (`MediaProjection`), and optionally run **Calibrate 3×3 Pattern Grid** once if your ROM hides pattern view bounds.
3. Tap a device in **Nearby on LAN** or enter a remote `EndpointId` + 6-digit pairing code to connect.

---

## Self-Hosted Private Relay

To run your own low-latency relay on a VPS with ports `80`, `443` (TCP), and `3478` (UDP) open:

```bash
cd relay
docker compose up -d
```

Then enter `https://your-relay-domain.com` in the **Private Relay** field in both the Windows UI and Android app.

---

## Build from Source

```powershell
# 1. Run workspace unit & integration tests
cargo test --workspace

# 2. Build Windows Service & Worker (release)
cargo build --release -p nexus-win-service -p nexus-win-worker

# 3. Build Windows NSIS Installer
cd apps/win-ui
npm install
cargo tauri build --bundles nsis

# 4. Build Android Rust FFI (arm64-v8a) & Signed Release APK
cd ../..
powershell -ExecutionPolicy Bypass -File scripts/build-android-rust.ps1
cd apps/android
.\gradlew.bat assembleRelease --no-daemon
```

---

## Author

**Amin Dordaneh** — [@amin-dordaneh](https://github.com/amin-dordaneh)  
Released under the [MIT License](LICENSE).
