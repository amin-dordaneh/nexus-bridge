# NexusBridge Architecture

> **Authoritative Design Document**  
> Bidirectional, zero-LAN-dependency remote control suite connecting **Windows** and **Android** over the internet via **QUIC P2P (`iroh`)** with encrypted **Relay fallback**.

---

## 1. System Overview & Goals

NexusBridge enables two symmetric remote-control directions without requiring port-forwarding, VPNs, or same-LAN presence:

1. **Android → Windows (Remote Desktop + Pre-Login / Secure Desktop)**
   - Full remote desktop view and input from Android over the internet.
   - Survives user lock, sign-out, UAC elevation prompts, `Ctrl+Alt+Del` (SAS), and system reboots (auto-reconnects in Session 0 before any user logs in).
2. **Windows → Android (Remote Control + Remote Wake & Unlock)**
   - Full remote screen view and touch/key input from Windows over the internet.
   - Wakes a sleeping/locked Android device, detects lock state (`PIN`, `Password`, `Pattern 3x3`, `Swipe`), prompts the user on Windows for credentials, and executes the unlock sequence on Android via `AccessibilityService`.
3. **Extras**
   - Bidirectional live clipboard synchronization.
   - Bidirectional chunked file transfer with integrity verification.
4. **Explicitly Excluded**
   - Wake-on-LAN (WoL) / remote power-on from S5 shutdown.

---

## 2. Monorepo Structure

```text
nexus-bridge/
├── Cargo.toml                      # Rust workspace root
├── ARCHITECTURE.md                 # Authoritative design doc
├── PROGRESS.md                     # Live execution log
├── TESTING_GUIDE.md                # Manual QA & deployment guide
├── crates/
│   ├── protocol/                   # Versioned binary protocol, auth, unlock structs
│   ├── transport/                  # iroh QUIC P2P + Relay, Ed25519 pairing, 3 streams
│   └── android-ffi/                # UniFFI bindings exposing core to Kotlin
├── apps/
│   ├── win-service/                # Windows Service (Session 0, NT AUTHORITY\SYSTEM)
│   ├── win-worker/                 # Active session capture (DXGI) & input (Winlogon/UAC)
│   ├── win-ui/                     # Tauri v2 + TypeScript + WebCodecs desktop app
│   └── android/                    # Native Kotlin Android app (Gradle, minSdk 28, targetSdk 34)
├── relay/
│   └── docker-compose.yml          # Self-hosted iroh-relay setup
└── scripts/
    ├── install-win-service.ps1     # Elevated service installer + SoftwareSASGeneration reg key
    ├── uninstall-win-service.ps1   # Clean service removal
    └── build-android-rust.ps1      # cargo-ndk build (arm64-v8a) + UniFFI Kotlin generation
```

---

## 3. Transport & Security Architecture (`crates/transport`)

### 3.1 `iroh` QUIC P2P + Relay
- Every node generates and persists an **Ed25519 keypair** (`SecretKey` / `PublicKey` = `NodeId`).
- Connection establishment uses `iroh::Endpoint` with hole-punching (ICE-like QUIC path discovery) and automatic fallback to an encrypted **iroh-relay** (either default public relays or the self-hosted `relay/docker-compose.yml`).
- All traffic is end-to-end encrypted by QUIC TLS 1.3 using the peers' Ed25519 identities; the relay sees only opaque encrypted packets.
- ALPN identifier: `b"nexus-bridge/1"`.

### 3.2 Pairing & Trust Store
- **Out-of-Band Pairing (TOFU + 6-digit SAS verification):**
  - Peer A displays its `NodeId` + ephemeral pairing token (or QR code).
  - Peer B connects, sends `Hello { protocol_version, device_name, role, pairing_code }`.
  - On first pairing, both sides verify the pairing code / user confirmation and persist the peer's `NodeId` (`[u8; 32]`) in a local JSON trust store (`%ProgramData%\NexusBridge\trusted_peers.json` on Windows, `filesDir/trusted_peers.json` on Android).
  - Subsequent connections (including automatic pre-login reconnects after Windows reboot) authenticate purely via TLS/Ed25519 `NodeId` membership in the trust store.

### 3.3 Three Multiplexed QUIC Streams
Each authenticated `iroh` connection opens **3 dedicated bidirectional/unidirectional stream channels** tagged by a 1-byte stream-type header:

| Stream ID | Name | Characteristics | Traffic |
|-----------|------|-----------------|---------|
| `0x01` | **Control** | Reliable, ordered, low-latency | Auth/Hello, Heartbeat, Input events (Mouse/Key/Touch), SAS (`Ctrl+Alt+Del`), LockState, UnlockRequest/Result |
| `0x02` | **Video** | Dedicated media stream (latest-frame priority, drop-on-congestion in encoder) | `VideoFrame` (H.264 Annex-B NALUs or BGRA/JPEG keyframes + deltas), `VideoConfig` |
| `0x03` | **Bulk** | Reliable, ordered, flow-controlled | `ClipboardUpdate`, `FileOffer`, `FileAccept`, `FileChunk`, `FileComplete` |

---

## 4. Wire Protocol (`crates/protocol`)

- **Framing:** Length-prefixed frames: `[u32 little-endian length][postcard-encoded payload]`.
- **Protocol Version:** `PROTOCOL_VERSION: u16 = 1`.
- **Key Message Families:**
  - `ControlMessage`: `Hello`, `HelloAck`, `PairRequest`, `PairResponse`, `Ping`/`Pong`, `InputEvent` (`MouseMove`, `MouseButton`, `MouseWheel`, `KeyEvent`, `TouchEvent`, `AndroidGlobalAction`), `SendSas`, `RequestKeyframe`, `LockStateReport`, `UnlockChallenge`, `UnlockAttempt`, `UnlockResult`.
  - `VideoPacket`: `VideoHeader { codec, width, height, timestamp_us, is_keyframe, sequence }` + `data: Vec<u8>`.
  - `BulkMessage`: `ClipboardSync { mime, text, timestamp_ms }`, `FileOffer { transfer_id, name, size, sha256 }`, `FileAccept { transfer_id, accept }`, `FileChunk { transfer_id, offset, data }`, `FileComplete { transfer_id, ok, error }`.

---

## 5. Windows Architecture (`win-service` + `win-worker` + `win-ui`)

Windows isolates Session 0 (services) from interactive user desktops (`WinSta0\Default`, `WinSta0\Winlogon` for lock/login/UAC). NexusBridge uses a **split-process architecture**:

```text
[Internet / iroh QUIC]
        │
        ▼
┌──────────────────────────────────────────────────────────┐
│ win-service.exe (Session 0, NT AUTHORITY\SYSTEM)         │
│  • Owns iroh Endpoint & Trust Store (auto-starts at boot)│
│  • Monitors active console session (WTSGetActiveConsole) │
│  • Spawns win-worker.exe into active session as SYSTEM   │
│  • Calls SendSAS(FALSE) via sas.dll for Ctrl+Alt+Del     │
│  • Bridges QUIC <-> Named Pipe (\\.\pipe\NexusBridgeIPC) │
└───────────────────────┬──────────────────────────────────┘
                        │ Named Pipe (Local IPC)
                        ▼
┌──────────────────────────────────────────────────────────┐
│ win-worker.exe (Active Console Session, SYSTEM token)    │
│  • Attaches to current input desktop (Default / Winlogon)│
│  • Captures screen via DXGI Desktop Duplication (+ GDI   │
│    fallback when Winlogon/UAC blocks DXGI)               │
│  • Injects mouse/keyboard via SendInput on input desktop │
│  • Syncs clipboard in active user session                │
└──────────────────────────────────────────────────────────┘
```

- **Pre-Login & Reboot Reconnect:** `win-service` has `DelayedAutoStart` / `AutoStart` as `LocalSystem`. When Windows boots to the login screen (Session 1, no user logged in), `win-service` spawns `win-worker` into the active console session with a duplicated SYSTEM token so Android can view and log into Windows immediately.
- **UAC & Lock Screen:** Whenever `OpenInputDesktop` switches between `Default` and `Winlogon`, `win-worker` calls `SetThreadDesktop` and re-acquires capture so UAC prompts and lock screens remain visible and controllable.
- **Ctrl+Alt+Del (SAS):** `install-win-service.ps1` sets `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System\SoftwareSASGeneration = 1`, enabling `win-service` to call `SendSAS(FALSE)`.
- **`win-ui` (Tauri v2):** Desktop control center for Windows → Android remote control, pairing management, WebCodecs H.264/frame rendering, remote Android unlock modal (PIN / Password / 3x3 Pattern), clipboard sync, and file transfer. Communicates with `crates/transport` directly (and optionally queries `win-service` status).

---

## 6. Android Architecture (`crates/android-ffi` + `apps/android`)

- **`crates/android-ffi`:** Exposes a UniFFI interface (`NexusNode`, `NexusSession`, event callbacks) compiled to `libnexus_android_ffi.so` (`arm64-v8a`).
- **Android → Windows Mode:**
  - `RemoteDesktopActivity` renders incoming video frames onto a `SurfaceView` via `MediaCodec` (H.264) or `Canvas` fallback, captures touch/gestures/soft-keyboard input, and provides a toolbar with `Ctrl+Alt+Del` (SAS), clipboard, and file transfer.
- **Windows → Android Mode:**
  - `ScreenCaptureService` (Foreground Service with `MediaProjection`) captures the screen and encodes H.264 frames via `MediaCodec` (`COLOR_FormatSurface`) streamed over Stream `0x02`.
  - `NexusAccessibilityService` injects touch/swipe/back/home/recents via `dispatchGesture` / `performGlobalAction`.
  - **Remote Wake & Unlock:**
    1. When Windows sends `UnlockChallenge` or `WakeAndUnlock`, Android acquires a `PowerManager.PARTIAL_WAKE_LOCK` + `SCREEN_BRIGHT_WAKE_LOCK` (with `ACQUIRE_CAUSES_WAKEUP`) to turn the screen on.
    2. Checks `KeyguardManager.isKeyguardLocked` and reports `LockStateReport` to Windows.
    3. Windows UI prompts the user for `PIN`, `Password`, or `3x3 Pattern`.
    4. Android receives `UnlockAttempt`, swipes up to dismiss the ambient/lock cover if needed, and either:
       - **PIN/Password:** Finds input/keypad nodes in `rootInActiveWindow` (or taps digit coordinates / injects text via `ACTION_SET_TEXT` + Enter) to submit.
       - **3x3 Pattern:** Locates the `LockPatternView` bounds (or calibrated 3x3 grid) and dispatches a continuous `GestureDescription.StrokeDescription` across the requested 0..8 dot coordinates.
