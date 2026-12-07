package com.nexusbridge.android

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import androidx.core.app.ServiceCompat
import uniffi.nexus_android_ffi.FfiConnectionPathType
import uniffi.nexus_android_ffi.FfiQualityPreset
import uniffi.nexus_android_ffi.FfiScreenShareStatus
import uniffi.nexus_android_ffi.FfiVideoCodec
import java.util.concurrent.atomic.AtomicBoolean

class ScreenCaptureService : Service() {
    companion object {
        const val EXTRA_RESULT_CODE = "result_code"
        const val EXTRA_DATA = "data"
        private const val CHANNEL_ID = "nexus_screen_capture"
        private const val NOTIF_ID = 1001
        @Volatile var activeInstance: ScreenCaptureService? = null
        @Volatile var isStreaming: Boolean = false
    }

    private var projection: MediaProjection? = null
    private var virtualDisplay: VirtualDisplay? = null
    private var encoder: MediaCodec? = null
    @Volatile private var spsPpsBytes: ByteArray? = null
    @Volatile private var pausedForScreenOff: Boolean = false
    private val running = AtomicBoolean(false)

    private var qualityPreset = FfiQualityPreset.AUTO
    private var pathType = FfiConnectionPathType.INTERNET_P2P
    private var rttMs = 0u

    private val screenReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            when (intent?.action) {
                Intent.ACTION_SCREEN_OFF -> {
                    // Keep MediaProjection & VirtualDisplay alive across lock; only pause encoding
                    pausedForScreenOff = true
                }
                Intent.ACTION_SCREEN_ON, Intent.ACTION_USER_PRESENT -> {
                    pausedForScreenOff = false
                    requestSyncFrame()
                }
            }
        }
    }

    private val projectionCallback = object : MediaProjection.Callback() {
        override fun onStop() {
            publishState(false, "Screen Share stopped by system")
            stopSelf()
        }
    }

    fun requestSyncFrame() {
        val params = Bundle().apply {
            putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
        }
        try {
            encoder?.setParameters(params)
        } catch (_: Exception) {}
    }

    fun applyQualityAndMetrics(preset: FfiQualityPreset, path: FfiConnectionPathType, rtt: UInt) {
        qualityPreset = preset
        pathType = path
        rttMs = rtt
        val targetBps = computeTargetBitrate(preset, path, rtt)
        try {
            val params = Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, targetBps)
            }
            encoder?.setParameters(params)
            requestSyncFrame()
        } catch (_: Exception) {}
    }

    private fun computeTargetBitrate(
        preset: FfiQualityPreset,
        path: FfiConnectionPathType,
        rtt: UInt
    ): Int {
        return when (preset) {
            FfiQualityPreset.ULTRA_LAN -> 6_000_000
            FfiQualityPreset.BALANCED -> 2_200_000
            FfiQualityPreset.LOW_BANDWIDTH -> 950_000
            FfiQualityPreset.AUTO -> when (path) {
                FfiConnectionPathType.LAN_DIRECT -> 6_000_000
                FfiConnectionPathType.INTERNET_RELAY -> 950_000
                FfiConnectionPathType.INTERNET_P2P -> if (rtt > 140u) 950_000 else 2_200_000
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_USER_PRESENT)
        }
        registerReceiver(screenReceiver, filter)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            createNotificationChannel()
            val notif = Notification.Builder(this, CHANNEL_ID)
                .setContentTitle("NexusBridge Screen Share")
                .setContentText("Streaming Android display over encrypted QUIC P2P")
                .setSmallIcon(R.mipmap.ic_launcher)
                .setOngoing(true)
                .build()

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                ServiceCompat.startForeground(
                    this,
                    NOTIF_ID,
                    notif,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
                )
            } else {
                startForeground(NOTIF_ID, notif)
            }

            val code = intent?.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED)
                ?: Activity.RESULT_CANCELED
            val data: Intent? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                intent?.getParcelableExtra(EXTRA_DATA, Intent::class.java)
            } else {
                @Suppress("DEPRECATION")
                intent?.getParcelableExtra(EXTRA_DATA)
            }

            if (code != Activity.RESULT_OK || data == null) {
                publishState(false, "Screen Share cancelled or missing permission data")
                stopSelf()
                return START_NOT_STICKY
            }

            val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
            val proj = mpm.getMediaProjection(code, data)
            if (proj == null) {
                publishState(false, "MediaProjectionManager returned null")
                stopSelf()
                return START_NOT_STICKY
            }

            proj.registerCallback(projectionCallback, Handler(Looper.getMainLooper()))
            projection = proj

            startH264Stream(proj)
            publishState(true, "Screen Share active (H.264 adaptive encoder)")
        } catch (t: Throwable) {
            val err = "${t::class.java.simpleName}: ${t.message ?: "unknown error"}"
            publishState(false, "Screen Share failed: $err")
            NexusCoreManager.activeSession?.sendScreenShareStatus(FfiScreenShareStatus.Error(err))
            cleanup()
            stopSelf()
        }
        return START_NOT_STICKY
    }

    private fun startH264Stream(proj: MediaProjection) {
        val metrics = resources.displayMetrics
        val rawW = metrics.widthPixels.coerceAtLeast(1)
        val rawH = metrics.heightPixels.coerceAtLeast(1)
        val width = (720.coerceAtMost(rawW) / 16) * 16
        val aspect = rawH.toFloat() / rawW.toFloat()
        val height = (((width * aspect).toInt()).coerceAtLeast(16) / 16) * 16

        val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        val initBps = computeTargetBitrate(qualityPreset, NexusCoreManager.connectionPathType, rttMs)
        configureCodecWithFallback(codec, width, height, initBps)

        val inputSurface = codec.createInputSurface()
        codec.start()
        encoder = codec

        virtualDisplay = proj.createVirtualDisplay(
            "NexusBridgeCapture",
            width,
            height,
            metrics.densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
            inputSurface,
            null,
            null
        )

        running.set(true)
        activeInstance = this
        Thread {
            val bufInfo = MediaCodec.BufferInfo()
            var seq = 0UL
            while (running.get()) {
                try {
                    val outIdx = codec.dequeueOutputBuffer(bufInfo, 10_000)
                    if (outIdx >= 0) {
                        val outBuf = codec.getOutputBuffer(outIdx)
                        if (outBuf != null && bufInfo.size > 0) {
                            val bytes = ByteArray(bufInfo.size)
                            outBuf.position(bufInfo.offset)
                            outBuf.limit(bufInfo.offset + bufInfo.size)
                            outBuf.get(bytes)

                            val isConfig = (bufInfo.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                            val isIdr = (bufInfo.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                            if (isConfig) {
                                spsPpsBytes = bytes
                            }
                            if (!isConfig && !pausedForScreenOff) {
                                val payload = if (isIdr && spsPpsBytes != null) {
                                    val hdr = spsPpsBytes!!
                                    ByteArray(hdr.size + bytes.size).also {
                                        System.arraycopy(hdr, 0, it, 0, hdr.size)
                                        System.arraycopy(bytes, 0, it, hdr.size, bytes.size)
                                    }
                                } else {
                                    bytes
                                }
                                seq++
                                NexusCoreManager.activeSession?.sendVideoFrame(
                                    FfiVideoCodec.H264_ANNEX_B,
                                    width.toUInt(),
                                    height.toUInt(),
                                    bufInfo.presentationTimeUs.toULong(),
                                    isIdr,
                                    seq,
                                    payload
                                )
                            }
                        }
                        codec.releaseOutputBuffer(outIdx, false)
                    }
                } catch (t: Throwable) {
                    if (running.get()) {
                        publishState(false, "Encoder loop error: ${t::class.java.simpleName}: ${t.message}")
                    }
                    break
                }
            }
        }.start()
    }

    private fun configureCodecWithFallback(codec: MediaCodec, width: Int, height: Int, bitrateBps: Int) {
        val primary = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrateBps)
            setInteger(MediaFormat.KEY_FRAME_RATE, 30)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
        }
        try {
            codec.configure(primary, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        } catch (_: Exception) {
            val fallback = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
                setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
                setInteger(MediaFormat.KEY_BIT_RATE, 1_500_000)
                setInteger(MediaFormat.KEY_FRAME_RATE, 24)
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
            }
            codec.configure(fallback, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        }
    }

    private fun publishState(active: Boolean, message: String) {
        isStreaming = active
        NexusCoreManager.onScreenShareStateCallback?.invoke(active, message)
        NexusCoreManager.activeSession?.sendScreenShareStatus(
            if (active) FfiScreenShareStatus.Active else FfiScreenShareStatus.Stopped
        )
    }

    private fun cleanup() {
        if (activeInstance === this) activeInstance = null
        running.set(false)
        isStreaming = false
        try { virtualDisplay?.release() } catch (_: Exception) {}
        virtualDisplay = null
        try { encoder?.stop() } catch (_: Exception) {}
        try { encoder?.release() } catch (_: Exception) {}
        encoder = null
        try { projection?.unregisterCallback(projectionCallback) } catch (_: Exception) {}
        try { projection?.stop() } catch (_: Exception) {}
        projection = null
    }

    override fun onDestroy() {
        try { unregisterReceiver(screenReceiver) } catch (_: Exception) {}
        cleanup()
        publishState(false, "Screen Share stopped")
        super.onDestroy()
    }

    private fun createNotificationChannel() {
        val nm = getSystemService(NotificationManager::class.java)
        val ch = NotificationChannel(CHANNEL_ID, "Screen Capture", NotificationManager.IMPORTANCE_LOW)
        nm.createNotificationChannel(ch)
    }
}
