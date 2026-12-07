import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { PatternLockGrid } from "./patternLock";

interface LocalInfo {
  endpoint_id: string;
  service_endpoint_id?: string | null;
  service_pairing_code?: string | null;
}

interface LanPeerDto {
  endpoint_id: string;
  device_name: string;
  platform: "Windows" | "Android";
  addrs: string[];
}

interface ConnectResult {
  remote_name: string;
  remote_platform: "Windows" | "Android";
  path_type: string;
}

interface VideoFrameEvent {
  codec: "H264AnnexB" | "Jpeg" | "BgraRaw";
  width: number;
  height: number;
  timestamp_us: number;
  is_keyframe: boolean;
  data_b64: string;
}

interface LockStateEvent {
  is_locked: boolean;
  screen_on: boolean;
  lock_kind: string;
}

const el = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const canvas = el<HTMLCanvasElement>("remote-screen");
const ctx = canvas.getContext("2d")!;
const streamMeta = el<HTMLSpanElement>("stream-meta");
const lockBadge = el<HTMLSpanElement>("lock-badge");
const pathBadge = el<HTMLSpanElement>("path-badge");
const connStatus = el<HTMLDivElement>("conn-status");

let connected = false;
let remotePlatform: "Windows" | "Android" = "Android";
let pendingDirectAddrs: string[] | null = null;
let decoder: VideoDecoder | null = null;
let activeTab: "pin" | "password" | "pattern" | "swipe" = "pin";

const patternGrid = new PatternLockGrid(el<HTMLCanvasElement>("pattern-canvas"), (dots) => {
  el("pattern-seq").textContent =
    dots.length > 0 ? `Dots: ${dots.join(" → ")}` : "Draw 3x3 pattern (4-9 dots)";
});

function setConnectedState(isConn: boolean, label: string, platform?: "Windows" | "Android", pathType?: string) {
  connected = isConn;
  if (platform) remotePlatform = platform;
  connStatus.textContent = label;
  connStatus.classList.toggle("connected", isConn);
  pathBadge.textContent = isConn ? `Path: ${pathType ?? "Connected"}` : "Path: Idle";

  el<HTMLButtonElement>("connect-btn").disabled = isConn;
  el<HTMLButtonElement>("disconnect-btn").disabled = !isConn;

  const isWin = isConn && remotePlatform === "Windows";
  el("android-controls-card").classList.toggle("hidden", isWin);
  el("windows-controls-card").classList.toggle("hidden", !isWin);
  lockBadge.classList.toggle("hidden", isWin);

  for (const id of [
    "wake-unlock-btn",
    "auto-share-btn",
    "btn-back",
    "btn-home",
    "btn-recents",
    "btn-notifs",
    "btn-power",
    "win-sas-btn",
    "send-clip-btn",
    "send-file-btn",
  ]) {
    el<HTMLButtonElement>(id).disabled = !isConn;
  }
}

function base64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

function updateCanvasAspect(w: number, h: number) {
  if (w <= 0 || h <= 0) return;
  if (canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
    canvas.style.aspectRatio = `${w} / ${h}`;
  }
}

function ensureWebCodecsDecoder() {
  if (decoder || typeof VideoDecoder === "undefined") return;
  decoder = new VideoDecoder({
    output: (frame) => {
      updateCanvasAspect(frame.displayWidth, frame.displayHeight);
      ctx.drawImage(frame, 0, 0, canvas.width, canvas.height);
      frame.close();
    },
    error: (e) => {
      console.error("WebCodecs VideoDecoder error:", e);
      decoder = null;
    },
  });
  decoder.configure({ codec: "avc1.42E01E", optimizeForLatency: true });
}

async function renderFrame(ev: VideoFrameEvent) {
  streamMeta.textContent = `${ev.codec} • ${ev.width}x${ev.height}`;
  const bytes = base64ToBytes(ev.data_b64);
  if (ev.codec === "H264AnnexB" && typeof VideoDecoder !== "undefined") {
    ensureWebCodecsDecoder();
    if (decoder && decoder.state === "configured") {
      const chunk = new EncodedVideoChunk({
        type: ev.is_keyframe ? "key" : "delta",
        timestamp: ev.timestamp_us,
        data: bytes,
      });
      decoder.decode(chunk);
      return;
    }
  }
  if (ev.codec === "Jpeg") {
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    const blob = new Blob([copy.buffer], { type: "image/jpeg" });
    const bmp = await createImageBitmap(blob);
    updateCanvasAspect(bmp.width, bmp.height);
    ctx.drawImage(bmp, 0, 0);
    bmp.close();
  }
}

function normCoords(e: PointerEvent) {
  const r = canvas.getBoundingClientRect();
  return {
    x: Math.min(1, Math.max(0, (e.clientX - r.left) / Math.max(1, r.width))),
    y: Math.min(1, Math.max(0, (e.clientY - r.top) / Math.max(1, r.height))),
  };
}

function mapMouseButton(btn: number): "Left" | "Middle" | "Right" {
  if (btn === 2) return "Right";
  if (btn === 1) return "Middle";
  return "Left";
}

let pointerDown = false;
canvas.addEventListener("contextmenu", (e) => e.preventDefault());

canvas.addEventListener("pointerdown", (e) => {
  if (!connected) return;
  canvas.focus();
  pointerDown = true;
  const { x, y } = normCoords(e);
  if (remotePlatform === "Windows") {
    void invoke("send_mouse_button", {
      button: mapMouseButton(e.button),
      pressed: true,
      xNorm: x,
      yNorm: y,
    });
  } else {
    void invoke("send_touch", { pointerId: 0, action: "Down", xNorm: x, yNorm: y });
  }
});

canvas.addEventListener("pointermove", (e) => {
  if (!connected) return;
  const { x, y } = normCoords(e);
  if (remotePlatform === "Windows") {
    void invoke("send_mouse_move", { xNorm: x, yNorm: y });
  } else if (pointerDown) {
    void invoke("send_touch", { pointerId: 0, action: "Move", xNorm: x, yNorm: y });
  }
});

window.addEventListener("pointerup", (e) => {
  if (!connected || !pointerDown) return;
  pointerDown = false;
  const { x, y } = normCoords(e);
  if (remotePlatform === "Windows") {
    void invoke("send_mouse_button", {
      button: mapMouseButton(e.button),
      pressed: false,
      xNorm: x,
      yNorm: y,
    });
  } else {
    void invoke("send_touch", { pointerId: 0, action: "Up", xNorm: x, yNorm: y });
  }
});

canvas.addEventListener(
  "wheel",
  (e) => {
    if (!connected || remotePlatform !== "Windows") return;
    e.preventDefault();
    void invoke("send_mouse_wheel", {
      deltaX: e.deltaX / 120,
      deltaY: -e.deltaY / 120,
    });
  },
  { passive: false }
);

function mapKeyToVk(e: KeyboardEvent): number {
  if (e.key.length === 1) {
    const up = e.key.toUpperCase().charCodeAt(0);
    if ((up >= 48 && up <= 57) || (up >= 65 && up <= 90)) return up;
  }
  const map: Record<string, number> = {
    Backspace: 0x08,
    Tab: 0x09,
    Enter: 0x0d,
    Shift: 0x10,
    Control: 0x11,
    Alt: 0x12,
    Escape: 0x1b,
    " ": 0x20,
    PageUp: 0x21,
    PageDown: 0x22,
    End: 0x23,
    Home: 0x24,
    ArrowLeft: 0x25,
    ArrowUp: 0x26,
    ArrowRight: 0x27,
    ArrowDown: 0x28,
    Delete: 0x2e,
    Meta: 0x5b,
  };
  if (map[e.key] !== undefined) return map[e.key];
  if (e.key.startsWith("F")) {
    const n = parseInt(e.key.slice(1), 10);
    if (n >= 1 && n <= 12) return 0x6f + n;
  }
  return e.keyCode || 0;
}

canvas.addEventListener("keydown", (e) => {
  if (!connected || remotePlatform !== "Windows") return;
  e.preventDefault();
  const text = e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey ? e.key : null;
  void invoke("send_key_event", {
    vkCode: mapKeyToVk(e),
    pressed: true,
    text,
  });
});

canvas.addEventListener("keyup", (e) => {
  if (!connected || remotePlatform !== "Windows") return;
  e.preventDefault();
  void invoke("send_key_event", {
    vkCode: mapKeyToVk(e),
    pressed: false,
    text: null,
  });
});

async function connectToTarget() {
  const remoteId = el<HTMLInputElement>("remote-id-input").value.trim();
  const code = el<HTMLInputElement>("pairing-code-input").value.trim();
  if (!remoteId) return;
  setConnectedState(false, "Connecting via LAN Direct / QUIC P2P...");
  try {
    const res = await invoke<ConnectResult>("connect_to_device", {
      remoteId,
      pairingCode: code.length > 0 ? code : null,
      directAddrs: pendingDirectAddrs,
    });
    pendingDirectAddrs = null;
    setConnectedState(
      true,
      `Connected: ${res.remote_name} (${res.remote_platform})`,
      res.remote_platform,
      res.path_type
    );
  } catch (err) {
    setConnectedState(false, `Failed: ${String(err)}`);
  }
}

el("connect-btn").addEventListener("click", () => void connectToTarget());

el("disconnect-btn").addEventListener("click", async () => {
  await invoke("disconnect_session");
  setConnectedState(false, "Disconnected");
});

el("wake-unlock-btn").addEventListener("click", async () => {
  await invoke("wake_and_query_lock");
  el("unlock-modal").classList.remove("hidden");
});

el("auto-share-btn").addEventListener("click", async () => {
  el("remote-share-status").textContent = "Remote Share: Requesting...";
  await invoke("request_start_screen_share");
});

el<HTMLSelectElement>("quality-select").addEventListener("change", (e) => {
  const preset = (e.target as HTMLSelectElement).value;
  if (connected) {
    void invoke("set_quality_preset", { preset });
  }
});

el("save-relay-btn").addEventListener("click", async () => {
  const url = el<HTMLInputElement>("relay-url-input").value.trim();
  const newId = await invoke<string>("set_custom_relay_url", { url });
  el("local-endpoint-id").textContent = newId;
});

el("win-sas-btn").addEventListener("click", () => void invoke("send_sas"));

function toggleFullscreen() {
  const vp = el("viewport-main");
  if (!document.fullscreenElement) {
    void vp.requestFullscreen();
  } else {
    void document.exitFullscreen();
  }
}
el("win-fullscreen-btn").addEventListener("click", toggleFullscreen);
el("hdr-fullscreen-btn").addEventListener("click", toggleFullscreen);

for (const [id, action] of [
  ["btn-back", "Back"],
  ["btn-home", "Home"],
  ["btn-recents", "Recents"],
  ["btn-notifs", "Notifications"],
  ["btn-power", "PowerDialog"],
] as const) {
  el(id).addEventListener("click", () => void invoke("send_android_action", { action }));
}

el("send-clip-btn").addEventListener("click", () => {
  const text = el<HTMLInputElement>("clip-input").value;
  if (text) void invoke("send_clipboard", { text });
});

el("browse-file-btn").addEventListener("click", async () => {
  try {
    const picked = await invoke<string | null>("pick_file");
    if (picked) el<HTMLInputElement>("file-path-input").value = picked;
  } catch (err) {
    el("clip-log").textContent = `File picker error: ${String(err)}`;
  }
});

el("send-file-btn").addEventListener("click", async () => {
  const path = el<HTMLInputElement>("file-path-input").value.trim();
  if (path) {
    try {
      await invoke("send_file", { path });
    } catch (err) {
      el("clip-log").textContent = `File send error: ${String(err)}`;
    }
  }
});

// Unlock modal tabs & submission
document.querySelectorAll<HTMLButtonElement>(".tab").forEach((btn) => {
  btn.addEventListener("click", () => {
    document.querySelectorAll(".tab").forEach((b) => b.classList.remove("active"));
    document.querySelectorAll(".tab-panel").forEach((p) => p.classList.add("hidden"));
    btn.classList.add("active");
    activeTab = btn.dataset.tab as typeof activeTab;
    el(`tab-${activeTab}`).classList.remove("hidden");
  });
});

el("pattern-clear-btn").addEventListener("click", () => patternGrid.clear());
el("unlock-close-btn").addEventListener("click", () => el("unlock-modal").classList.add("hidden"));
el("unlock-submit-btn").addEventListener("click", async () => {
  const statusEl = el("unlock-status");
  statusEl.textContent = "Sending unlock attempt...";
  try {
    const autoStart = el<HTMLInputElement>("auto-share-after-unlock").checked;
    await invoke("unlock_android", {
      kind: activeTab,
      value:
        activeTab === "pin"
          ? el<HTMLInputElement>("unlock-pin-input").value
          : activeTab === "password"
            ? el<HTMLInputElement>("unlock-password-input").value
            : null,
      patternDots: activeTab === "pattern" ? patternGrid.getDots() : null,
      autoStartScreenShare: autoStart,
    });
  } catch (err) {
    statusEl.textContent = `Error: ${String(err)}`;
  }
});

// Nearby LAN peers polling
async function refreshLanPeers() {
  try {
    const peers = await invoke<LanPeerDto[]>("list_lan_peers");
    const box = el("lan-peers-list");
    box.innerHTML = "";
    if (peers.length === 0) {
      box.innerHTML = `<span class="muted">No nearby LAN devices found yet.</span>`;
      return;
    }
    for (const p of peers) {
      const btn = document.createElement("button");
      btn.className = "lan-peer-btn secondary";
      const tag = p.platform === "Windows" ? "WIN" : "AND";
      const ip = p.addrs[0] ?? "LAN";
      btn.innerHTML = `<span>[${tag}] ${p.device_name}</span><span class="muted">${ip}</span>`;
      btn.addEventListener("click", () => {
        el<HTMLInputElement>("remote-id-input").value = p.endpoint_id;
        pendingDirectAddrs = p.addrs;
      });
      box.appendChild(btn);
    }
  } catch {
    // ignore transient poll errors
  }
}
void refreshLanPeers();
setInterval(() => void refreshLanPeers(), 2000);

// Backend event listeners
void listen<VideoFrameEvent>("nexus://video-frame", (e) => void renderFrame(e.payload));
void listen<LockStateEvent>("nexus://lock-state", (e) => {
  const st = e.payload;
  lockBadge.textContent = st.is_locked ? `Locked (${st.lock_kind})` : "Unlocked";
  if (st.is_locked) {
    el("unlock-hint").textContent = `Android lock detected (${st.lock_kind}). Enter credentials:`;
    el("unlock-modal").classList.remove("hidden");
  }
});
void listen<{ unlocked: boolean; message?: string }>("nexus://unlock-result", (e) => {
  el("unlock-status").textContent = e.payload.unlocked
    ? "Unlocked successfully!"
    : `Unlock failed: ${e.payload.message ?? "try again"}`;
  if (e.payload.unlocked) {
    setTimeout(() => el("unlock-modal").classList.add("hidden"), 900);
  }
});
void listen<string>("nexus://screen-share-status", (e) => {
  el("remote-share-status").textContent = `Remote Share: ${e.payload}`;
});
void listen<{ text: string }>("nexus://clipboard", (e) => {
  el("clip-log").textContent = `Remote clipboard: ${e.payload.text}`;
});
void listen<string>("nexus://disconnected", (e) => {
  setConnectedState(false, `Disconnected: ${e.payload}`);
});

function wireCopyButton(btnId: string, sourceId: string) {
  const btn = el<HTMLButtonElement>(btnId);
  btn.addEventListener("click", async () => {
    const text = el(sourceId).textContent?.trim() ?? "";
    if (!text || text === "N/A" || text === "Not running") return;
    await navigator.clipboard.writeText(text);
    const prev = btn.textContent;
    btn.textContent = "Copied";
    setTimeout(() => {
      btn.textContent = prev;
    }, 1200);
  });
}

wireCopyButton("copy-ui-id-btn", "local-endpoint-id");
wireCopyButton("copy-svc-id-btn", "service-endpoint-id");
wireCopyButton("copy-svc-code-btn", "service-pairing-code");

// Load local node info & custom relay setting
void invoke<string>("get_custom_relay_url").then((u) => {
  el<HTMLInputElement>("relay-url-input").value = u;
});
void invoke<LocalInfo>("get_local_info").then((info) => {
  el("local-endpoint-id").textContent = info.endpoint_id;
  el("service-endpoint-id").textContent = info.service_endpoint_id ?? "Not running";
  el("service-pairing-code").textContent = info.service_pairing_code ?? "N/A";
});
