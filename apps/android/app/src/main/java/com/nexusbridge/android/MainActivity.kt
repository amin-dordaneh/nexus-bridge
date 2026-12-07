package com.nexusbridge.android

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.accessibility.AccessibilityManager
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.nexus_android_ffi.FfiConnectionPathType
import uniffi.nexus_android_ffi.FfiDevicePlatform
import uniffi.nexus_android_ffi.FfiLanPeerInfo

class MainActivity : AppCompatActivity() {
    private object Palette {
        val bg = Color.parseColor("#0B0F17")
        val card = Color.parseColor("#131A26")
        val input = Color.parseColor("#090D14")
        val border = Color.parseColor("#233044")
        val text = Color.parseColor("#E6EDF7")
        val muted = Color.parseColor("#8B9BB4")
        val accent = Color.parseColor("#3B82F6")
        val secondaryBtn = Color.parseColor("#1E293B")
        val ok = Color.parseColor("#22C55E")
        val okBg = Color.parseColor("#1A22C55E")
        val warn = Color.parseColor("#F59E0B")
        val warnBg = Color.parseColor("#1AF59E0B")
        val err = Color.parseColor("#EF4444")
        val danger = Color.parseColor("#B91C1C")
    }

    private lateinit var statusText: TextView
    private lateinit var pillCore: TextView
    private lateinit var pillAccess: TextView
    private lateinit var pillShare: TextView
    private lateinit var pillPath: TextView
    private lateinit var hostScreenBtn: Button
    private lateinit var lanListContainer: LinearLayout
    private lateinit var winIdInput: EditText
    private lateinit var winCodeInput: EditText

    private val notifPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (granted) {
                launchMediaProjectionPrompt()
            } else {
                updateStatus("Notification permission denied; required for Android 13+ Screen Share foreground service.", isError = true)
            }
        }

    private val projectionLauncher =
        registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { res ->
            if (res.resultCode == Activity.RESULT_OK && res.data != null) {
                val svc = Intent(this, ScreenCaptureService::class.java).apply {
                    putExtra(ScreenCaptureService.EXTRA_RESULT_CODE, res.resultCode)
                    putExtra(ScreenCaptureService.EXTRA_DATA, res.data)
                }
                try {
                    ContextCompat.startForegroundService(this, svc)
                    updateStatus("Starting Android Screen Share service...")
                } catch (t: Throwable) {
                    updateStatus("Failed to start ScreenCaptureService: ${t::class.java.simpleName}: ${t.message}", isError = true)
                }
            } else {
                updateStatus("Screen Share permission cancelled by user.")
            }
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.statusBarColor = Palette.bg
        window.navigationBarColor = Palette.bg

        val node = NexusCoreManager.ensureInitialized(this)
        val localId = node.endpointId()
        val pairingCode = node.generatePairingCode()

        val rootScroll = ScrollView(this).apply {
            setBackgroundColor(Palette.bg)
            isFillViewport = true
        }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(16), dp(16), dp(24))
        }
        ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            v.setPadding(dp(16), bars.top + dp(16), dp(16), bars.bottom + dp(24))
            insets
        }

        // Header
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, 0, 0, dp(12))
        }
        val dot = View(this).apply {
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Palette.accent)
            }
        }
        header.addView(dot, LinearLayout.LayoutParams(dp(12), dp(12)).apply { marginEnd = dp(10) })
        val titleCol = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        titleCol.addView(TextView(this).apply {
            text = "NexusBridge"
            textSize = 20f
            setTypeface(null, Typeface.BOLD)
            setTextColor(Palette.text)
        })
        titleCol.addView(TextView(this).apply {
            text = "Zero-LAN QUIC P2P + Encrypted Relay"
            textSize = 12f
            setTextColor(Palette.muted)
        })
        header.addView(titleCol)
        root.addView(header)

        // Status Pills Row
        val pillsRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, 0, 0, dp(12))
        }
        pillCore = makePill("Core: Ready", true)
        pillAccess = makePill("Access: Off", false)
        pillShare = makePill("Share: Off", false)
        pillPath = makePill("Path: Idle", false)
        pillsRow.addView(pillCore, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(4) })
        pillsRow.addView(pillAccess, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(4) })
        pillsRow.addView(pillShare, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(4) })
        pillsRow.addView(pillPath, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        root.addView(pillsRow)

        // Card 1: Device Identity
        val idCard = makeCard("This Android Node")
        idCard.addView(makeLabel("Endpoint ID"))
        val idRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL }
        val idBox = makeMonoBox(localId)
        idRow.addView(idBox, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) })
        idRow.addView(makeButton("Copy", Palette.secondaryBtn) { copyText("Endpoint ID", localId) })
        idCard.addView(idRow)

        idCard.addView(makeLabel("6-Digit Pairing Code"))
        val codeRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL }
        val codeBox = makeMonoBox(pairingCode)
        codeRow.addView(codeBox, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) })
        codeRow.addView(makeButton("Copy", Palette.secondaryBtn) { copyText("Pairing Code", pairingCode) })
        idCard.addView(codeRow)
        root.addView(idCard, cardMargins())

        // Card 2: Connect to Remote Device (Windows or Android)
        val connCard = makeCard("Connect to Remote Device (Windows or Android)")
        winIdInput = makeInput("Remote Endpoint ID (PC or Android)", isNumeric = false)
        val winIdRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL }
        winIdRow.addView(winIdInput, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) })
        winIdRow.addView(makeButton("Paste", Palette.secondaryBtn) { pasteInto(winIdInput) })
        connCard.addView(winIdRow)

        winCodeInput = makeInput("6-digit Pairing Code (first time)", isNumeric = true)
        val winCodeRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(8), 0, dp(10))
        }
        winCodeRow.addView(winCodeInput, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) })
        winCodeRow.addView(makeButton("Paste", Palette.secondaryBtn) { pasteInto(winCodeInput) })
        connCard.addView(winCodeRow)

        val connectBtn = makeButton("Connect to Remote Device", Palette.accent) {
            val id = winIdInput.text.toString().trim()
            val code = winCodeInput.text.toString().trim()
            if (id.isEmpty()) {
                updateStatus("Enter Remote Endpoint ID first.", isError = true)
                return@makeButton
            }
            connectNow(id, code, null)
        }
        connCard.addView(connectBtn, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT))
        root.addView(connCard, cardMargins())

        // Card 2.5: Nearby on LAN
        val lanCard = makeCard("Nearby on LAN (Zero-Internet Direct)")
        lanListContainer = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        lanListContainer.addView(TextView(this).apply {
            text = "Scanning local network (UDP 41729)..."
            textSize = 12f
            setTextColor(Palette.muted)
        })
        lanCard.addView(lanListContainer)
        root.addView(lanCard, cardMargins())

        // Card 3: Host Setup Actions (Windows -> Android)
        val hostCard = makeCard("Host Mode (Windows → Android)")
        hostScreenBtn = makeButton("Start Screen Share", Palette.accent) {
            if (ScreenCaptureService.isStreaming) {
                stopService(Intent(this, ScreenCaptureService::class.java))
                refreshStatusPills()
            } else {
                startScreenShareFlow()
            }
        }
        hostCard.addView(hostScreenBtn, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { bottomMargin = dp(8) })

        val accessBtn = makeButton("Enable Accessibility (Touch & Remote Unlock)", Palette.secondaryBtn) {
            startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            Toast.makeText(this, "Enable NexusBridge in Accessibility Settings", Toast.LENGTH_LONG).show()
        }
        hostCard.addView(accessBtn, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { bottomMargin = dp(8) })

        val calibrateBtn = makeButton("Calibrate 3x3 Pattern Grid (1-Time)", Palette.secondaryBtn) {
            startActivity(Intent(this, PatternCalibrationActivity::class.java))
        }
        hostCard.addView(calibrateBtn, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT))
        root.addView(hostCard, cardMargins())

        // Card 3.5: Custom Relay Setting
        val relayCard = makeCard("Network & Private Relay (Optional)")
        val relayInput = makeInput("https://relay.yourdomain.com (blank = default)", isNumeric = false).apply {
            setText(NexusCoreManager.getCustomRelayUrl(this@MainActivity))
        }
        val relayRow = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL; gravity = Gravity.CENTER_VERTICAL }
        relayRow.addView(relayInput, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply { marginEnd = dp(8) })
        relayRow.addView(makeButton("Save", Palette.secondaryBtn) {
            lifecycleScope.launch(Dispatchers.IO) {
                try {
                    val rebound = NexusCoreManager.setCustomRelayUrl(this@MainActivity, relayInput.text.toString())
                    withContext(Dispatchers.Main) {
                        updateStatus("Relay updated; Endpoint ID: ${rebound.endpointId()}")
                    }
                } catch (e: Exception) {
                    withContext(Dispatchers.Main) {
                        updateStatus("Relay error: ${e.message}", isError = true)
                    }
                }
            }
        })
        relayCard.addView(relayRow)
        root.addView(relayCard, cardMargins())

        // Card 4: Live Status / Error Log
        val logCard = makeCard("Live Status")
        statusText = TextView(this).apply {
            text = "Ready. Listening for incoming Windows connections."
            textSize = 12f
            typeface = Typeface.MONOSPACE
            setTextColor(Palette.muted)
        }
        logCard.addView(statusText)
        root.addView(logCard)

        rootScroll.addView(root)
        setContentView(rootScroll)

        NexusCoreManager.onConnectionStateCallback = { _, msg ->
            runOnUiThread {
                updateStatus(msg)
                refreshStatusPills()
            }
        }
        NexusCoreManager.onScreenShareStateCallback = { active, msg ->
            runOnUiThread {
                updateStatus(msg, isError = !active && msg.contains("failed", ignoreCase = true))
                refreshStatusPills()
            }
        }

        lifecycleScope.launch {
            while (isActive) {
                val peers = withContext(Dispatchers.IO) { NexusCoreManager.listLanPeers() }
                renderLanPeers(peers)
                delay(2000)
            }
        }
    }

    private fun connectNow(id: String, code: String, directAddrs: List<String>?) {
        updateStatus("Connecting via LAN Direct / QUIC P2P...")
        lifecycleScope.launch(Dispatchers.IO) {
            try {
                NexusCoreManager.connectToRemote(id, code, directAddrs)
                withContext(Dispatchers.Main) {
                    startActivity(Intent(this@MainActivity, RemoteDesktopActivity::class.java))
                }
            } catch (e: Exception) {
                withContext(Dispatchers.Main) {
                    updateStatus("Connect failed: ${e.message}", isError = true)
                }
            }
        }
    }

    private fun renderLanPeers(peers: List<FfiLanPeerInfo>) {
        lanListContainer.removeAllViews()
        if (peers.isEmpty()) {
            lanListContainer.addView(TextView(this).apply {
                text = "No nearby devices found yet."
                textSize = 12f
                setTextColor(Palette.muted)
            })
            return
        }
        for (p in peers) {
            val badge = if (p.platform == FfiDevicePlatform.WINDOWS) "WIN" else "AND"
            val ip = p.addrs.firstOrNull() ?: "LAN"
            val btn = makeButton("[$badge] ${p.deviceName}  •  $ip", Palette.secondaryBtn) {
                winIdInput.setText(p.endpointId)
                Toast.makeText(this, "Filled ${p.deviceName} (${p.platform})", Toast.LENGTH_SHORT).show()
            }
            lanListContainer.addView(btn, LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(6) })
        }
    }

    override fun onResume() {
        super.onResume()
        refreshStatusPills()
    }

    private fun startScreenShareFlow() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val granted = ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED
            if (!granted) {
                notifPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                return
            }
        }
        launchMediaProjectionPrompt()
    }

    private fun launchMediaProjectionPrompt() {
        val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val intent = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            mpm.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay())
        } else {
            mpm.createScreenCaptureIntent()
        }
        projectionLauncher.launch(intent)
    }

    private fun refreshStatusPills() {
        val accessOn = isAccessibilityEnabled()
        val shareOn = ScreenCaptureService.isStreaming
        stylePill(pillAccess, if (accessOn) "Access: On" else "Access: Off", accessOn)
        stylePill(pillShare, if (shareOn) "Share: Active" else "Share: Off", shareOn)
        val pathLabel = when {
            NexusCoreManager.activeSession == null -> "Path: Idle"
            NexusCoreManager.connectionPathType == FfiConnectionPathType.LAN_DIRECT -> "LAN Direct"
            NexusCoreManager.connectionPathType == FfiConnectionPathType.INTERNET_P2P -> "Internet P2P"
            else -> "Relay"
        }
        stylePill(pillPath, pathLabel, NexusCoreManager.activeSession != null)
        hostScreenBtn.text = if (shareOn) "Stop Screen Share" else "Start Screen Share"
        (hostScreenBtn.background as? GradientDrawable)?.setColor(if (shareOn) Palette.danger else Palette.accent)
    }

    private fun isAccessibilityEnabled(): Boolean {
        if (NexusCoreManager.accessibilityHandler != null) return true
        val am = getSystemService(Context.ACCESSIBILITY_SERVICE) as? AccessibilityManager ?: return false
        val enabled = Settings.Secure.getString(contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES) ?: ""
        return am.isEnabled && enabled.contains(packageName, ignoreCase = true)
    }

    private fun updateStatus(msg: String, isError: Boolean = false) {
        statusText.text = msg
        statusText.setTextColor(if (isError) Palette.err else Palette.text)
    }

    private fun copyText(label: String, value: String) {
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        cm.setPrimaryClip(ClipData.newPlainText(label, value))
        Toast.makeText(this, "$label copied", Toast.LENGTH_SHORT).show()
    }

    private fun pasteInto(target: EditText) {
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        val text = cm.primaryClip?.getItemAt(0)?.coerceToText(this)?.toString()?.trim()
        if (!text.isNullOrEmpty()) {
            target.setText(text)
        } else {
            Toast.makeText(this, "Clipboard is empty", Toast.LENGTH_SHORT).show()
        }
    }

    private fun makeCard(title: String): LinearLayout {
        return LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(14), dp(14), dp(14), dp(14))
            background = GradientDrawable().apply {
                setColor(Palette.card)
                cornerRadius = dp(10).toFloat()
                setStroke(dp(1), Palette.border)
            }
            addView(TextView(this@MainActivity).apply {
                text = title.uppercase()
                textSize = 11f
                setTypeface(null, Typeface.BOLD)
                letterSpacing = 0.06f
                setTextColor(Palette.muted)
                setPadding(0, 0, 0, dp(8))
            })
        }
    }

    private fun cardMargins() = LinearLayout.LayoutParams(
        LinearLayout.LayoutParams.MATCH_PARENT,
        LinearLayout.LayoutParams.WRAP_CONTENT
    ).apply { bottomMargin = dp(12) }

    private fun makeLabel(text: String) = TextView(this).apply {
        this.text = text
        textSize = 11f
        setTextColor(Palette.muted)
        setPadding(0, dp(4), 0, dp(4))
    }

    private fun makeMonoBox(value: String) = TextView(this).apply {
        text = value
        textSize = 11f
        typeface = Typeface.MONOSPACE
        setTextColor(Palette.text)
        setTextIsSelectable(true)
        setPadding(dp(10), dp(8), dp(10), dp(8))
        background = GradientDrawable().apply {
            setColor(Palette.input)
            cornerRadius = dp(6).toFloat()
            setStroke(dp(1), Palette.border)
        }
    }

    private fun makeInput(hintText: String, isNumeric: Boolean) = EditText(this).apply {
        hint = hintText
        setHintTextColor(Palette.muted)
        setTextColor(Palette.text)
        textSize = 13f
        if (isNumeric) inputType = InputType.TYPE_CLASS_NUMBER
        setPadding(dp(10), dp(10), dp(10), dp(10))
        background = GradientDrawable().apply {
            setColor(Palette.input)
            cornerRadius = dp(6).toFloat()
            setStroke(dp(1), Palette.border)
        }
    }

    private fun makeButton(label: String, bgColor: Int, onClick: () -> Unit) = Button(this).apply {
        text = label
        isAllCaps = false
        textSize = 12f
        setTypeface(null, Typeface.BOLD)
        setTextColor(Palette.text)
        setPadding(dp(12), dp(8), dp(12), dp(8))
        background = GradientDrawable().apply {
            setColor(bgColor)
            cornerRadius = dp(6).toFloat()
            setStroke(dp(1), if (bgColor == Palette.accent) Palette.accent else Palette.border)
        }
        setOnClickListener { onClick() }
    }

    private fun makePill(label: String, ok: Boolean): TextView {
        return TextView(this).apply {
            textSize = 11f
            setTypeface(null, Typeface.BOLD)
            gravity = Gravity.CENTER
            setPadding(dp(8), dp(6), dp(8), dp(6))
            stylePill(this, label, ok)
        }
    }

    private fun stylePill(tv: TextView, label: String, ok: Boolean) {
        tv.text = label
        tv.setTextColor(if (ok) Palette.ok else Palette.warn)
        tv.background = GradientDrawable().apply {
            setColor(if (ok) Palette.okBg else Palette.warnBg)
            cornerRadius = dp(999).toFloat()
            setStroke(dp(1), if (ok) Palette.ok else Palette.border)
        }
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()
}
