package com.nexusbridge.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import uniffi.nexus_android_ffi.*
import java.io.File
import java.io.FileOutputStream

object NexusCoreManager : SessionListener {
    private const val PREFS_NAME = "nexus_prefs"
    private const val KEY_RELAY_URL = "custom_relay_url"

    private var node: NexusNode? = null
    private var multicastLock: WifiManager.MulticastLock? = null

    @Volatile var activeSession: NexusSessionHandle? = null
    @Volatile var remoteName: String = ""
    @Volatile var remotePlatform: FfiDevicePlatform = FfiDevicePlatform.WINDOWS
    @Volatile var connectionPathType: FfiConnectionPathType = FfiConnectionPathType.INTERNET_P2P
    @Volatile var remoteScreenShareStatus: FfiScreenShareStatus = FfiScreenShareStatus.Stopped

    var onVideoFrameCallback: ((FfiVideoFrame) -> Unit)? = null
    var onConnectionStateCallback: ((Boolean, String) -> Unit)? = null
    var onScreenShareStateCallback: ((Boolean, String) -> Unit)? = null
    var onRemoteScreenShareStatusCallback: ((FfiScreenShareStatus) -> Unit)? = null
    var onLockStateCallback: ((FfiControlEvent.LockState) -> Unit)? = null
    var onUnlockResultCallback: ((FfiControlEvent.UnlockResult) -> Unit)? = null
    var onClipboardCallback: ((String) -> Unit)? = null
    var accessibilityHandler: NexusAccessibilityService? = null

    private var appContext: Context? = null
    private val incomingFiles = mutableMapOf<ULong, FileOutputStream>()

    fun getCustomRelayUrl(context: Context): String {
        return context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getString(KEY_RELAY_URL, "") ?: ""
    }

    fun setCustomRelayUrl(context: Context, url: String): NexusNode {
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit().putString(KEY_RELAY_URL, url.trim()).apply()
        node?.shutdown()
        node = null
        return ensureInitialized(context)
    }

    fun ensureInitialized(context: Context): NexusNode {
        appContext = context.applicationContext
        acquireMulticastLock(context.applicationContext)
        node?.let { return it }
        val dataDir = File(context.filesDir, "nexus_node").apply { mkdirs() }.absolutePath
        val relay = getCustomRelayUrl(context).takeIf { it.isNotBlank() }
        val created = NexusNode.newWithRelay(dataDir, Build.MODEL ?: "AndroidDevice", relay)
        created.startAcceptLoop(this)
        node = created
        return created
    }

    private fun acquireMulticastLock(ctx: Context) {
        if (multicastLock != null) return
        try {
            val wm = ctx.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            val lock = wm?.createMulticastLock("NexusBridgeLAN")
            lock?.setReferenceCounted(true)
            lock?.acquire()
            multicastLock = lock
        } catch (_: Exception) {}
    }

    fun listLanPeers(): List<FfiLanPeerInfo> {
        return node?.listLanPeers() ?: emptyList()
    }

    fun connectToRemote(
        remoteId: String,
        pairingCode: String?,
        directAddrs: List<String>? = null
    ): NexusSessionHandle {
        val n = node ?: error("NexusNode not initialized")
        val sess = n.connect(
            remoteId,
            pairingCode?.takeIf { it.isNotBlank() },
            directAddrs?.takeIf { it.isNotEmpty() },
            this
        )
        sess.sendRequestKeyframe()
        return sess
    }

    fun disconnect() {
        activeSession?.disconnect()
        activeSession = null
    }

    override fun onConnected(
        session: NexusSessionHandle,
        remoteId: String,
        remoteName: String,
        remotePlatform: FfiDevicePlatform,
        pathType: FfiConnectionPathType
    ) {
        activeSession = session
        this.remoteName = remoteName
        this.remotePlatform = remotePlatform
        this.connectionPathType = pathType
        onConnectionStateCallback?.invoke(true, "Connected to $remoteName ($remotePlatform • $pathType)")
    }

    override fun onControlEvent(event: FfiControlEvent) {
        when (event) {
            is FfiControlEvent.RequestKeyframe -> {
                ScreenCaptureService.activeInstance?.requestSyncFrame()
            }
            is FfiControlEvent.SetQualityPreset -> {
                ScreenCaptureService.activeInstance?.applyQualityAndMetrics(
                    event.preset,
                    connectionPathType,
                    0u
                )
            }
            is FfiControlEvent.LinkMetrics -> {
                ScreenCaptureService.activeInstance?.applyQualityAndMetrics(
                    FfiQualityPreset.AUTO,
                    event.pathType,
                    event.rttMs
                )
            }
            is FfiControlEvent.ScreenShareStatus -> {
                remoteScreenShareStatus = event.status
                onRemoteScreenShareStatusCallback?.invoke(event.status)
            }
            is FfiControlEvent.LockState -> {
                onLockStateCallback?.invoke(event)
            }
            is FfiControlEvent.UnlockResult -> {
                onUnlockResultCallback?.invoke(event)
            }
            else -> {
                accessibilityHandler?.handleControlEvent(event)
            }
        }
    }

    override fun onVideoFrame(frame: FfiVideoFrame) {
        onVideoFrameCallback?.invoke(frame)
    }

    override fun onClipboard(mime: String, text: String) {
        appContext?.let { ctx ->
            val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
            cm?.setPrimaryClip(ClipData.newPlainText("NexusBridge", text))
        }
        onClipboardCallback?.invoke(text)
    }

    override fun onFileOffer(transferId: ULong, filename: String, sizeBytes: ULong, sha256Hex: String) {
        val ctx = appContext ?: return
        val outDir = File(ctx.getExternalFilesDir(null) ?: ctx.filesDir, "ReceivedFiles").apply { mkdirs() }
        val safeName = File(filename).name
        incomingFiles[transferId] = FileOutputStream(File(outDir, safeName))
        activeSession?.sendFileAccept(transferId, true)
    }

    override fun onFileChunk(transferId: ULong, offset: ULong, data: ByteArray) {
        incomingFiles[transferId]?.write(data)
    }

    override fun onFileComplete(transferId: ULong, ok: Boolean, error: String?) {
        incomingFiles.remove(transferId)?.close()
    }

    override fun onDisconnected(reason: String) {
        activeSession = null
        onConnectionStateCallback?.invoke(false, "Disconnected: $reason")
    }
}
