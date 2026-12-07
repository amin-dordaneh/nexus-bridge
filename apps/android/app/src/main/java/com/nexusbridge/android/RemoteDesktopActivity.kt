package com.nexusbridge.android

import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.SurfaceTexture
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Bundle
import android.text.InputType
import android.view.Gravity
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import uniffi.nexus_android_ffi.FfiAndroidAction
import uniffi.nexus_android_ffi.FfiDevicePlatform
import uniffi.nexus_android_ffi.FfiMouseButton
import uniffi.nexus_android_ffi.FfiQualityPreset
import uniffi.nexus_android_ffi.FfiScreenShareStatus
import uniffi.nexus_android_ffi.FfiTouchAction
import uniffi.nexus_android_ffi.FfiVideoCodec
import uniffi.nexus_android_ffi.FfiVideoFrame

class RemoteDesktopActivity : AppCompatActivity(), TextureView.SurfaceTextureListener {
    private lateinit var textureView: TextureView
    private var decoderSurface: Surface? = null
    private var h264Decoder: MediaCodec? = null
    private var decoderWidth = 0
    private var decoderHeight = 0

    private var videoWidth = 1280
    private var videoHeight = 720

    private val renderMatrix = Matrix()
    private val inverseMatrix = Matrix()
    private var userZoom = 1.0f
    private var panX = 0f
    private var panY = 0f
    private var lastPanFocusX = 0f
    private var lastPanFocusY = 0f
    private var wasMultiTouch = false

    private var rightClickMode = false
    private var lockedLandscape = false
    private var qualityIdx = 0
    private var autoShareBtn: Button? = null

    private lateinit var scaleDetector: ScaleGestureDetector

    @SuppressLint("ClickableViewAccessibility")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.statusBarColor = Color.parseColor("#0B0F17")

        val root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#05070B"))
        }

        textureView = TextureView(this).apply {
            surfaceTextureListener = this@RemoteDesktopActivity
        }
        root.addView(textureView, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT
        ))

        scaleDetector = ScaleGestureDetector(this, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
            override fun onScale(detector: ScaleGestureDetector): Boolean {
                val prev = userZoom
                userZoom = (userZoom * detector.scaleFactor).coerceIn(1.0f, 4.0f)
                if (userZoom == 1.0f) {
                    panX = 0f
                    panY = 0f
                } else if (prev != userZoom) {
                    applyTransform()
                }
                return true
            }
        })

        textureView.setOnTouchListener { _, ev ->
            scaleDetector.onTouchEvent(ev)

            if (ev.pointerCount >= 2 || scaleDetector.isInProgress) {
                wasMultiTouch = true
                var fx = 0f
                var fy = 0f
                for (i in 0 until ev.pointerCount) {
                    fx += ev.getX(i)
                    fy += ev.getY(i)
                }
                fx /= ev.pointerCount
                fy /= ev.pointerCount
                if (ev.actionMasked == MotionEvent.ACTION_MOVE) {
                    if (lastPanFocusX != 0f || lastPanFocusY != 0f) {
                        panX += fx - lastPanFocusX
                        panY += fy - lastPanFocusY
                        applyTransform()
                    }
                }
                lastPanFocusX = fx
                lastPanFocusY = fy
                if (ev.actionMasked == MotionEvent.ACTION_UP || ev.actionMasked == MotionEvent.ACTION_POINTER_UP) {
                    lastPanFocusX = 0f
                    lastPanFocusY = 0f
                }
                return@setOnTouchListener true
            }

            if (wasMultiTouch) {
                if (ev.actionMasked == MotionEvent.ACTION_UP || ev.actionMasked == MotionEvent.ACTION_CANCEL) {
                    wasMultiTouch = false
                    lastPanFocusX = 0f
                    lastPanFocusY = 0f
                }
                return@setOnTouchListener true
            }

            val (xNorm, yNorm) = mapTouchToNormalized(ev.x, ev.y)
            val sess = NexusCoreManager.activeSession ?: return@setOnTouchListener true
            val isRemoteAndroid = NexusCoreManager.remotePlatform == FfiDevicePlatform.ANDROID

            if (isRemoteAndroid) {
                val act = when (ev.actionMasked) {
                    MotionEvent.ACTION_DOWN -> FfiTouchAction.DOWN
                    MotionEvent.ACTION_MOVE -> FfiTouchAction.MOVE
                    MotionEvent.ACTION_UP -> FfiTouchAction.UP
                    else -> FfiTouchAction.CANCEL
                }
                sess.sendTouchEvent(0u, act, xNorm, yNorm)
            } else {
                val btn = if (rightClickMode) FfiMouseButton.RIGHT else FfiMouseButton.LEFT
                when (ev.actionMasked) {
                    MotionEvent.ACTION_DOWN -> sess.sendMouseButton(btn, true, xNorm, yNorm)
                    MotionEvent.ACTION_MOVE -> sess.sendMouseMove(xNorm, yNorm)
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                        sess.sendMouseButton(btn, false, xNorm, yNorm)
                        if (rightClickMode) rightClickMode = false
                    }
                }
            }
            true
        }

        val toolbar = buildAdaptiveToolbar()
        val tbScroll = HorizontalScrollView(this).apply {
            isHorizontalScrollBarEnabled = false
            addView(toolbar)
        }
        val tbLp = FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.WRAP_CONTENT,
            FrameLayout.LayoutParams.WRAP_CONTENT,
            Gravity.TOP or Gravity.CENTER_HORIZONTAL
        ).apply { topMargin = 20 }

        ViewCompat.setOnApplyWindowInsetsListener(tbScroll) { v, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            (v.layoutParams as FrameLayout.LayoutParams).topMargin = bars.top + 8
            v.requestLayout()
            insets
        }
        root.addView(tbScroll, tbLp)
        setContentView(root)

        NexusCoreManager.onVideoFrameCallback = { frame ->
            handleIncomingFrame(frame)
        }
        NexusCoreManager.onRemoteScreenShareStatusCallback = { st ->
            runOnUiThread {
                val label = when (st) {
                    is FfiScreenShareStatus.Active -> "Share: Active"
                    is FfiScreenShareStatus.Stopped -> "Auto-Share (Stopped)"
                    is FfiScreenShareStatus.NeedsConsent -> "Needs Consent"
                    is FfiScreenShareStatus.Error -> "Share Error"
                }
                autoShareBtn?.text = label
                if (st is FfiScreenShareStatus.NeedsConsent) {
                    Toast.makeText(this, "Remote phone requires manual Screen Share consent", Toast.LENGTH_LONG).show()
                } else if (st is FfiScreenShareStatus.Error) {
                    Toast.makeText(this, "Remote Screen Share error: ${st.msg}", Toast.LENGTH_LONG).show()
                }
            }
        }
    }

    private fun buildAdaptiveToolbar(): LinearLayout {
        val toolbar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(12, 10, 12, 10)
            background = GradientDrawable().apply {
                setColor(Color.parseColor("#E6131A26"))
                cornerRadius = 16f
                setStroke(2, Color.parseColor("#233044"))
            }
        }

        val lp = LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.WRAP_CONTENT,
            LinearLayout.LayoutParams.WRAP_CONTENT
        ).apply { marginEnd = 8 }

        val rotateBtn = makeToolBtn("Rotate", "#1E293B") {
            lockedLandscape = !lockedLandscape
            requestedOrientation = if (lockedLandscape) {
                ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            } else {
                ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
            }
        }
        val resetZoomBtn = makeToolBtn("1x Zoom", "#1E293B") {
            userZoom = 1.0f
            panX = 0f
            panY = 0f
            applyTransform()
        }

        if (NexusCoreManager.remotePlatform == FfiDevicePlatform.ANDROID) {
            toolbar.addView(makeToolBtn("Back", "#1E293B") {
                NexusCoreManager.activeSession?.sendAndroidGlobalAction(FfiAndroidAction.BACK)
            }, lp)
            toolbar.addView(makeToolBtn("Home", "#1E293B") {
                NexusCoreManager.activeSession?.sendAndroidGlobalAction(FfiAndroidAction.HOME)
            }, lp)
            toolbar.addView(makeToolBtn("Recents", "#1E293B") {
                NexusCoreManager.activeSession?.sendAndroidGlobalAction(FfiAndroidAction.RECENTS)
            }, lp)
            toolbar.addView(makeToolBtn("Unlock", "#3B82F6") {
                NexusCoreManager.activeSession?.sendWakeScreen()
                NexusCoreManager.activeSession?.sendQueryLockState()
                showRemoteAndroidUnlockDialog()
            }, lp)
            val shareBtn = makeToolBtn("Auto-Share", "#0F766E") {
                NexusCoreManager.activeSession?.sendRequestStartScreenShare()
                Toast.makeText(this, "Requested remote Screen Share...", Toast.LENGTH_SHORT).show()
            }
            autoShareBtn = shareBtn
            toolbar.addView(shareBtn, lp)
        } else {
            toolbar.addView(makeToolBtn("Right-Click", "#1E293B") {
                rightClickMode = !rightClickMode
                Toast.makeText(this, if (rightClickMode) "Next tap = Right Click" else "Left Click mode", Toast.LENGTH_SHORT).show()
            }, lp)
            toolbar.addView(makeToolBtn("Type", "#1E293B") { promptTypeText() }, lp)
            toolbar.addView(makeToolBtn("Ctrl+Alt+Del", "#1E293B") {
                NexusCoreManager.activeSession?.sendSas()
                Toast.makeText(this, "Sent SAS", Toast.LENGTH_SHORT).show()
            }, lp)
        }

        val presets = listOf(
            FfiQualityPreset.AUTO to "Qual: Auto",
            FfiQualityPreset.ULTRA_LAN to "Qual: Ultra",
            FfiQualityPreset.BALANCED to "Qual: Bal",
            FfiQualityPreset.LOW_BANDWIDTH to "Qual: Fast"
        )
        lateinit var qualBtn: Button
        qualBtn = makeToolBtn(presets[0].second, "#1E293B") {
            qualityIdx = (qualityIdx + 1) % presets.size
            val (preset, lbl) = presets[qualityIdx]
            qualBtn.text = lbl
            NexusCoreManager.activeSession?.sendSetQualityPreset(preset)
        }

        toolbar.addView(qualBtn, lp)
        toolbar.addView(rotateBtn, lp)
        toolbar.addView(resetZoomBtn, lp)
        toolbar.addView(makeToolBtn("Disconnect", "#B91C1C") {
            NexusCoreManager.disconnect()
            finish()
        })
        return toolbar
    }

    private fun handleIncomingFrame(frame: FfiVideoFrame) {
        val w = frame.width.toInt().coerceAtLeast(1)
        val h = frame.height.toInt().coerceAtLeast(1)
        if (w != videoWidth || h != videoHeight) {
            videoWidth = w
            videoHeight = h
            runOnUiThread { applyTransform() }
        }

        when (frame.codec) {
            FfiVideoCodec.JPEG -> {
                val bmp = BitmapFactory.decodeByteArray(frame.data, 0, frame.data.size) ?: return
                val canvas = textureView.lockCanvas() ?: return
                try {
                    canvas.drawColor(Color.BLACK)
                    canvas.drawBitmap(bmp, null, Rect(0, 0, canvas.width, canvas.height), null)
                } finally {
                    textureView.unlockCanvasAndPost(canvas)
                    bmp.recycle()
                }
            }
            FfiVideoCodec.H264_ANNEX_B -> {
                decodeH264Frame(w, h, frame.data, frame.timestampUs.toLong())
            }
            else -> {}
        }
    }

    private fun decodeH264Frame(w: Int, h: Int, data: ByteArray, ptsUs: Long) {
        val surface = decoderSurface ?: return
        try {
            if (h264Decoder == null || decoderWidth != w || decoderHeight != h) {
                releaseDecoder()
                val dec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
                val fmt = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h)
                dec.configure(fmt, surface, null, 0)
                dec.start()
                h264Decoder = dec
                decoderWidth = w
                decoderHeight = h
            }
            val dec = h264Decoder ?: return
            val inIdx = dec.dequeueInputBuffer(5_000)
            if (inIdx >= 0) {
                val buf = dec.getInputBuffer(inIdx)
                buf?.clear()
                buf?.put(data)
                dec.queueInputBuffer(inIdx, 0, data.size, ptsUs, 0)
            }
            val info = MediaCodec.BufferInfo()
            var outIdx = dec.dequeueOutputBuffer(info, 0)
            while (outIdx >= 0) {
                dec.releaseOutputBuffer(outIdx, true)
                outIdx = dec.dequeueOutputBuffer(info, 0)
            }
        } catch (_: Exception) {
            releaseDecoder()
        }
    }

    private fun applyTransform() {
        val vw = textureView.width.toFloat()
        val vh = textureView.height.toFloat()
        if (vw <= 0f || vh <= 0f || videoWidth <= 0 || videoHeight <= 0) return

        val viewAspect = vw / vh
        val videoAspect = videoWidth.toFloat() / videoHeight.toFloat()
        val baseScaleX: Float
        val baseScaleY: Float
        if (videoAspect > viewAspect) {
            baseScaleX = 1f
            baseScaleY = viewAspect / videoAspect
        } else {
            baseScaleX = videoAspect / viewAspect
            baseScaleY = 1f
        }

        renderMatrix.reset()
        renderMatrix.postScale(baseScaleX * userZoom, baseScaleY * userZoom, vw / 2f, vh / 2f)
        renderMatrix.postTranslate(panX, panY)
        renderMatrix.invert(inverseMatrix)
        textureView.setTransform(renderMatrix)
    }

    private fun mapTouchToNormalized(x: Float, y: Float): Pair<Float, Float> {
        val vw = textureView.width.toFloat().coerceAtLeast(1f)
        val vh = textureView.height.toFloat().coerceAtLeast(1f)
        val pts = floatArrayOf(x, y)
        inverseMatrix.mapPoints(pts)
        val xNorm = (pts[0] / vw).coerceIn(0f, 1f)
        val yNorm = (pts[1] / vh).coerceIn(0f, 1f)
        return xNorm to yNorm
    }

    private fun showRemoteAndroidUnlockDialog() {
        val ctx = this
        val container = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(40, 24, 40, 16)
        }
        val input = EditText(ctx).apply {
            hint = "Enter PIN or Password"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        }
        val patternView = MiniPatternView(ctx)
        val patLabel = TextView(ctx).apply { text = "Or draw 3x3 Pattern below:" }
        val autoShareCheck = CheckBox(ctx).apply {
            text = "Auto-start Screen Share after unlock"
            isChecked = true
        }
        container.addView(input)
        container.addView(patLabel)
        container.addView(patternView, LinearLayout.LayoutParams(420, 420).apply { gravity = Gravity.CENTER_HORIZONTAL })
        container.addView(autoShareCheck)

        AlertDialog.Builder(ctx)
            .setTitle("Unlock Remote Android")
            .setView(container)
            .setPositiveButton("Unlock") { _, _ ->
                val sess = NexusCoreManager.activeSession ?: return@setPositiveButton
                val autoStart = autoShareCheck.isChecked
                val txt = input.text.toString()
                val pat = patternView.dots
                when {
                    pat.size >= 4 -> sess.sendUnlockRequestPattern(pat.toByteArray(), autoStart)
                    txt.isNotEmpty() && txt.all { it.isDigit() } -> sess.sendUnlockRequestPin(txt, autoStart)
                    txt.isNotEmpty() -> sess.sendUnlockRequestPassword(txt, autoStart)
                    else -> sess.sendUnlockRequestSwipe(autoStart)
                }
            }
            .setNeutralButton("Swipe Only") { _, _ ->
                NexusCoreManager.activeSession?.sendUnlockRequestSwipe(autoShareCheck.isChecked)
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private class MiniPatternView(ctx: Context) : View(ctx) {
        val dots = mutableListOf<Byte>()
        private val dotPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.parseColor("#3B82F6") }
        private val idlePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.parseColor("#475569") }
        private val linePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.parseColor("#38BDF8")
            strokeWidth = 8f
            strokeCap = Paint.Cap.ROUND
        }

        private fun center(idx: Int): Pair<Float, Float> {
            val pad = width * 0.18f
            val step = (width - pad * 2) / 2f
            return (pad + (idx % 3) * step) to (pad + (idx / 3) * step)
        }

        @SuppressLint("ClickableViewAccessibility")
        override fun onTouchEvent(event: MotionEvent): Boolean {
            if (event.actionMasked == MotionEvent.ACTION_DOWN) dots.clear()
            if (event.actionMasked == MotionEvent.ACTION_DOWN || event.actionMasked == MotionEvent.ACTION_MOVE) {
                for (i in 0..8) {
                    val (cx, cy) = center(i)
                    if (Math.hypot((event.x - cx).toDouble(), (event.y - cy).toDouble()) < width * 0.12 && !dots.contains(i.toByte())) {
                        dots.add(i.toByte())
                    }
                }
                invalidate()
            }
            return true
        }

        override fun onDraw(canvas: Canvas) {
            super.onDraw(canvas)
            for (i in 1 until dots.size) {
                val (x1, y1) = center(dots[i - 1].toInt())
                val (x2, y2) = center(dots[i].toInt())
                canvas.drawLine(x1, y1, x2, y2, linePaint)
            }
            for (i in 0..8) {
                val (cx, cy) = center(i)
                canvas.drawCircle(cx, cy, 16f, if (dots.contains(i.toByte())) dotPaint else idlePaint)
            }
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        textureView.post { applyTransform() }
    }

    override fun onSurfaceTextureAvailable(surface: SurfaceTexture, width: Int, height: Int) {
        decoderSurface = Surface(surface)
        applyTransform()
    }

    override fun onSurfaceTextureSizeChanged(surface: SurfaceTexture, width: Int, height: Int) {
        applyTransform()
    }

    override fun onSurfaceTextureDestroyed(surface: SurfaceTexture): Boolean {
        releaseDecoder()
        decoderSurface?.release()
        decoderSurface = null
        return true
    }

    override fun onSurfaceTextureUpdated(surface: SurfaceTexture) {}

    private fun releaseDecoder() {
        try { h264Decoder?.stop() } catch (_: Exception) {}
        try { h264Decoder?.release() } catch (_: Exception) {}
        h264Decoder = null
        decoderWidth = 0
        decoderHeight = 0
    }

    private fun makeToolBtn(label: String, bgHex: String, onClick: () -> Unit): Button {
        return Button(this).apply {
            text = label
            isAllCaps = false
            textSize = 11f
            setTypeface(null, Typeface.BOLD)
            setTextColor(Color.parseColor("#E6EDF7"))
            setPadding(18, 8, 18, 8)
            background = GradientDrawable().apply {
                setColor(Color.parseColor(bgHex))
                cornerRadius = 10f
                setStroke(1, Color.parseColor("#233044"))
            }
            setOnClickListener { onClick() }
        }
    }

    private fun promptTypeText() {
        val input = EditText(this)
        AlertDialog.Builder(this)
            .setTitle("Send Text to Windows")
            .setView(input)
            .setPositiveButton("Send") { _, _ ->
                val txt = input.text.toString()
                if (txt.isNotEmpty()) {
                    NexusCoreManager.activeSession?.sendKey(0u, 0u, true, txt)
                }
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    override fun onDestroy() {
        NexusCoreManager.onVideoFrameCallback = null
        NexusCoreManager.onRemoteScreenShareStatusCallback = null
        releaseDecoder()
        super.onDestroy()
    }
}
