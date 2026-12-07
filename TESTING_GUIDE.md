# NexusBridge Manual QA & Deployment Guide

This guide walks through deploying and verifying every **NexusBridge** capability end-to-end across **Windows** and **Android** over the internet (QUIC P2P + Relay fallback).

---

## 1. Prerequisites & Build Artifacts

All automated builds and tests have been verified:
- **Rust Workspace (`crates/protocol`, `crates/transport`, `crates/android-ffi`, `apps/win-service`, `apps/win-worker`):**
  ```powershell
  cargo build --release -p nexus-win-service -p nexus-win-worker
  cargo test --workspace
  ```
- **Windows Desktop UI (`apps/win-ui`):**
  ```powershell
  cd apps/win-ui
  npm install
  npm run build
  cargo tauri build
  ```
- **Android Native App (`apps/android`):**
  - Compiled `arm64-v8a` Rust FFI library: `apps/android/app/src/main/jniLibs/arm64-v8a/libnexus_android_ffi.so`
  - Debug APK: `apps/android/app/build/outputs/apk/debug/app-debug.apk`
  - Install to a connected Android device:
    ```powershell
    adb install -r apps/android/app/build/outputs/apk/debug/app-debug.apk
    ```

---

## 2. Optional Self-Hosted Relay (`relay/docker-compose.yml`)

By default, `iroh` uses the public `n0` relay network with automatic QUIC hole-punching. To run your own encrypted relay on a VPS with a public IP:
```bash
cd relay
docker compose up -d
```
Ensure TCP `80`, `443`, and UDP `3478` are open on your VPS firewall.

---

## 3. Install & Verify Windows Service (Session 0)

1. Build release binaries:
   ```powershell
   cargo build --release -p nexus-win-service -p nexus-win-worker
   ```
2. Open an **Elevated (Administrator) PowerShell** in the repository root and run:
   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts/install-win-service.ps1 -Profile release
   ```
   This script:
   - Copies `nexus-win-service.exe` and `nexus-win-worker.exe` to `C:\Program Files\NexusBridge\`.
   - Sets `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System\SoftwareSASGeneration = 1` (required for `Ctrl+Alt+Del` / `SendSAS`).
   - Registers `NexusBridgeService` as `LocalSystem` (`NT AUTHORITY\SYSTEM`) with automatic startup and crash recovery.
   - Prints `C:\ProgramData\NexusBridge\pairing_info.json` containing the Windows Service `endpoint_id` and 6-digit `pairing_code`.

3. To uninstall cleanly later:
   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts/uninstall-win-service.ps1
   ```

---

## 4. Test Gate A — Zero-LAN Internet P2P & Android → Windows

1. Put the Android phone on **mobile data (4G/5G)** and Windows on Wi-Fi/Ethernet (different networks, no LAN).
2. Open **NexusBridge** on Android.
3. Enter the Windows Service `endpoint_id` and 6-digit `pairing_code` from `C:\ProgramData\NexusBridge\pairing_info.json`, then tap **Connect to Windows**.
4. **Verify:**
   - The Windows desktop appears in `RemoteDesktopActivity`.
   - Touching and dragging moves the Windows cursor and clicks.
   - **Ctrl+Alt+Del (SAS):** Tap the `Ctrl+Alt+Del` button in the top-right toolbar → Windows switches to the Secure Attention Sequence screen (`Winlogon` desktop) and stays visible & controllable.
   - **Lock Screen & UAC:** Press `Win+L` or trigger a UAC prompt → the GDI fallback automatically captures the secure desktop and allows entering your Windows password or clicking **Yes** on UAC.
   - **Pre-Login Reboot Reconnect:** Reboot the Windows PC and **do not log in** (leave it at the Windows Login screen). From Android, tap **Connect to Windows** again (no pairing code needed—your Android `EndpointId` is saved in `%ProgramData%\NexusBridge\trusted_peers.json`). Verify you can view the login screen and type your password to log in remotely.

---

## 5. Test Gate B — Windows → Android (Remote Wake & Unlock)

1. On Android, open **NexusBridge**:
   - Tap **Enable Screen Share (Windows -> Android)** and grant `MediaProjection` permission.
   - Tap **Enable Accessibility (Remote Touch & Unlock)** and enable **NexusBridge** in Android Accessibility Settings.
   - Note the Android `Endpoint ID` and 6-digit `Pairing Code` shown on screen.
2. Launch `apps/win-ui` on Windows (`cargo tauri dev` or the built binary in `apps/win-ui/src-tauri/target/release/nexus-win-ui.exe`).
3. Enter the Android `Endpoint ID` and `Pairing Code` and click **Connect**.
4. **Verify:**
   - Android's screen streams via hardware `MediaCodec` H.264 to the Windows WebCodecs `<canvas>`.
   - Clicking/dragging on the Windows canvas injects real touch/swipe gestures on Android; `Back`, `Home`, `Recents`, `Notifications` buttons work.
   - **Remote Wake & Unlock:**
     1. Press the physical power button on Android so the screen turns off and locks.
     2. In Windows UI, click **Wake & Unlock**.
     3. Windows wakes the Android screen, detects the lock type (`PIN`, `Password`, `Pattern3x3`, or `SwipeOnly`), and opens the **Unlock Remote Android** modal.
     4. Enter the phone's **PIN**, **Password**, or draw its **3x3 Pattern** on the interactive grid and click **Send Unlock**.
     5. Verify Android unlocks remotely and reports `Unlocked successfully!`.

---

## 6. Test Gate C — Bidirectional Clipboard & File Transfer

1. **Clipboard:** Enter text in the Windows UI **Clipboard** box and click **Sync** → paste on Android; copy text on Windows (`Ctrl+C`) while `win-service` is connected → verify Android receives it.
2. **File Transfer:** Enter a local file path in Windows UI and click **Send File** → verify the file arrives in Android's `Android/data/com.nexusbridge.android/files/ReceivedFiles/` directory with matching SHA-256.
