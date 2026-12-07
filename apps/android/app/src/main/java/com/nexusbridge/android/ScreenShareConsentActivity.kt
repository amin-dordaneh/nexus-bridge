package com.nexusbridge.android

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.core.content.ContextCompat
import uniffi.nexus_android_ffi.FfiScreenShareStatus

class ScreenShareConsentActivity : Activity() {
    companion object {
        private const val REQ_CAPTURE = 4401

        fun launch(ctx: Context) {
            val i = Intent(ctx, ScreenShareConsentActivity::class.java).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_ANIMATION)
            }
            ctx.startActivity(i)
        }
    }

    private val handler = Handler(Looper.getMainLooper())
    private val timeoutRunnable = Runnable {
        if (!ScreenCaptureService.isStreaming) {
            NexusAccessibilityService.autoConfirmScreenShareUntil = 0L
            NexusCoreManager.activeSession?.sendScreenShareStatus(FfiScreenShareStatus.NeedsConsent)
        }
        finish()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (ScreenCaptureService.isStreaming) {
            NexusCoreManager.activeSession?.sendScreenShareStatus(FfiScreenShareStatus.Active)
            finish()
            return
        }

        NexusAccessibilityService.autoConfirmScreenShareUntil = SystemClock.elapsedRealtime() + 8_000L
        handler.postDelayed(timeoutRunnable, 8_200L)

        val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val intent = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            mpm.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay())
        } else {
            mpm.createScreenCaptureIntent()
        }
        @Suppress("DEPRECATION")
        startActivityForResult(intent, REQ_CAPTURE)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        handler.removeCallbacks(timeoutRunnable)
        NexusAccessibilityService.autoConfirmScreenShareUntil = 0L

        if (requestCode == REQ_CAPTURE && resultCode == RESULT_OK && data != null) {
            val svc = Intent(this, ScreenCaptureService::class.java).apply {
                putExtra(ScreenCaptureService.EXTRA_RESULT_CODE, resultCode)
                putExtra(ScreenCaptureService.EXTRA_DATA, data)
            }
            ContextCompat.startForegroundService(this, svc)
        } else {
            NexusCoreManager.activeSession?.sendScreenShareStatus(FfiScreenShareStatus.NeedsConsent)
        }
        finish()
    }

    override fun onDestroy() {
        handler.removeCallbacks(timeoutRunnable)
        super.onDestroy()
    }
}
