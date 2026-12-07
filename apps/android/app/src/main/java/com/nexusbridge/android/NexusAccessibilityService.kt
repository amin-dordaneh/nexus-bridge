package com.nexusbridge.android

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.app.KeyguardManager
import android.content.Context
import android.graphics.Path
import android.graphics.Rect
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import uniffi.nexus_android_ffi.FfiAndroidAction
import uniffi.nexus_android_ffi.FfiControlEvent
import uniffi.nexus_android_ffi.FfiLockKind
import uniffi.nexus_android_ffi.FfiScreenShareStatus
import uniffi.nexus_android_ffi.FfiTouchAction

class NexusAccessibilityService : AccessibilityService() {
    companion object {
        @Volatile var autoConfirmScreenShareUntil: Long = 0L
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private var activePath: Path? = null
    private var lastTouchX = 0f
    private var lastTouchY = 0f

    override fun onServiceConnected() {
        super.onServiceConnected()
        NexusCoreManager.accessibilityHandler = this
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        if (SystemClock.elapsedRealtime() > autoConfirmScreenShareUntil) return
        if (event?.packageName?.toString() != "com.android.systemui") return
        val root = rootInActiveWindow ?: return

        val singleAppNode = findNodeByTextContains(root, "Share one app")
            ?: findNodeByTextContains(root, "A single app")
        if (singleAppNode != null) {
            singleAppNode.performAction(AccessibilityNodeInfo.ACTION_CLICK)
            mainHandler.postDelayed({
                rootInActiveWindow?.let { r2 ->
                    val entire = findNodeByTextContains(r2, "Share entire screen")
                        ?: findNodeByTextContains(r2, "Entire screen")
                    entire?.performAction(AccessibilityNodeInfo.ACTION_CLICK)
                }
            }, 180)
            return
        }

        val confirmBtn = findNodeByText(root, "Start now")
            ?: findNodeByText(root, "Start")
            ?: findNodeByText(root, "Next")
            ?: findNodeByText(root, "Allow")
            ?: findNodeByIdSuffix(root, "button1")
        if (confirmBtn != null) {
            autoConfirmScreenShareUntil = 0L
            confirmBtn.performAction(AccessibilityNodeInfo.ACTION_CLICK)
        }
    }

    override fun onInterrupt() {}

    override fun onDestroy() {
        if (NexusCoreManager.accessibilityHandler === this) {
            NexusCoreManager.accessibilityHandler = null
        }
        super.onDestroy()
    }

    fun handleControlEvent(event: FfiControlEvent) {
        mainHandler.post {
            when (event) {
                is FfiControlEvent.Touch -> handleTouch(event.action, event.xNorm, event.yNorm)
                is FfiControlEvent.GlobalAction -> handleGlobal(event.action)
                is FfiControlEvent.WakeScreen -> wakeDeviceScreen()
                is FfiControlEvent.QueryLockState -> reportLockState()
                is FfiControlEvent.RequestStartScreenShare -> {
                    if (ScreenCaptureService.isStreaming) {
                        NexusCoreManager.activeSession?.sendScreenShareStatus(FfiScreenShareStatus.Active)
                        ScreenCaptureService.activeInstance?.requestSyncFrame()
                    } else {
                        ScreenShareConsentActivity.launch(this)
                    }
                }
                is FfiControlEvent.UnlockWithSwipe -> performSwipeUpAndReport(event.autoStartScreenShare)
                is FfiControlEvent.UnlockWithPin -> unlockWithPinOrPassword(event.pin, isPin = true, event.autoStartScreenShare)
                is FfiControlEvent.UnlockWithPassword -> unlockWithPinOrPassword(event.password, isPin = false, event.autoStartScreenShare)
                is FfiControlEvent.UnlockWithPattern -> unlockWithPattern3x3(event.dots, event.autoStartScreenShare)
                else -> {}
            }
        }
    }

    private fun handleTouch(action: FfiTouchAction, xNorm: Float, yNorm: Float) {
        val dm = resources.displayMetrics
        val x = (xNorm.coerceIn(0f, 1f) * dm.widthPixels)
        val y = (yNorm.coerceIn(0f, 1f) * dm.heightPixels)

        when (action) {
            FfiTouchAction.DOWN -> {
                activePath = Path().apply { moveTo(x, y) }
                lastTouchX = x
                lastTouchY = y
            }
            FfiTouchAction.MOVE -> {
                activePath?.lineTo(x, y)
                lastTouchX = x
                lastTouchY = y
            }
            FfiTouchAction.UP, FfiTouchAction.CANCEL -> {
                val p = activePath ?: Path().apply { moveTo(x, y) }
                p.lineTo(x, y)
                val stroke = GestureDescription.StrokeDescription(p, 0, 80)
                dispatchGesture(GestureDescription.Builder().addStroke(stroke).build(), null, null)
                activePath = null
            }
        }
    }

    private fun handleGlobal(action: FfiAndroidAction) {
        val id = when (action) {
            FfiAndroidAction.BACK -> GLOBAL_ACTION_BACK
            FfiAndroidAction.HOME -> GLOBAL_ACTION_HOME
            FfiAndroidAction.RECENTS -> GLOBAL_ACTION_RECENTS
            FfiAndroidAction.NOTIFICATIONS -> GLOBAL_ACTION_NOTIFICATIONS
            FfiAndroidAction.POWER_DIALOG -> GLOBAL_ACTION_POWER_DIALOG
        }
        performGlobalAction(id)
    }

    @Suppress("DEPRECATION")
    private fun wakeDeviceScreen() {
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        if (!pm.isInteractive) {
            val wl = pm.newWakeLock(
                PowerManager.SCREEN_BRIGHT_WAKE_LOCK or PowerManager.ACQUIRE_CAUSES_WAKEUP,
                "NexusBridge:RemoteWake"
            )
            wl.acquire(5_000L)
        }
    }

    private fun detectLockKind(): FfiLockKind {
        val km = getSystemService(Context.KEYGUARD_SERVICE) as KeyguardManager
        if (!km.isKeyguardLocked) return FfiLockKind.UNLOCKED
        val root = rootInActiveWindow ?: return FfiLockKind.UNKNOWN
        val hasPattern = findNodeByClassContains(root, "LockPatternView") != null
        if (hasPattern) return FfiLockKind.PATTERN3X3
        val hasEdit = findEditableNode(root) != null
        val hasKey1 = findNodeByText(root, "1") != null
        return when {
            hasKey1 -> FfiLockKind.PIN
            hasEdit -> FfiLockKind.PASSWORD
            else -> FfiLockKind.SWIPE_ONLY
        }
    }

    private fun reportLockState() {
        val km = getSystemService(Context.KEYGUARD_SERVICE) as KeyguardManager
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        NexusCoreManager.activeSession?.sendLockState(
            km.isKeyguardLocked,
            pm.isInteractive,
            detectLockKind()
        )
    }

    private fun performSwipeUp(onDone: () -> Unit) {
        val dm = resources.displayMetrics
        val cx = dm.widthPixels / 2f
        val p = Path().apply {
            moveTo(cx, dm.heightPixels * 0.82f)
            lineTo(cx, dm.heightPixels * 0.25f)
        }
        val stroke = GestureDescription.StrokeDescription(p, 0, 260)
        dispatchGesture(
            GestureDescription.Builder().addStroke(stroke).build(),
            object : GestureResultCallback() {
                override fun onCompleted(gestureDescription: GestureDescription?) = onDone()
                override fun onCancelled(gestureDescription: GestureDescription?) = onDone()
            },
            null
        )
    }

    private fun performSwipeUpAndReport(autoStartShare: Boolean) {
        wakeDeviceScreen()
        performSwipeUp {
            mainHandler.postDelayed({ verifyAndReportUnlock(autoStartShare) }, 500)
        }
    }

    private fun findPinDigitNode(root: AccessibilityNodeInfo, digit: Char): AccessibilityNodeInfo? {
        return findNodeByText(root, digit.toString())
            ?: findNodeByIdSuffix(root, "key$digit")
            ?: findNodeByIdSuffix(root, "digit_$digit")
            ?: findNodeByDescStartsWith(root, digit.toString())
    }

    private fun findPinSubmitNode(root: AccessibilityNodeInfo): AccessibilityNodeInfo? {
        return findNodeByIdSuffix(root, "key_enter")
            ?: findNodeByText(root, "OK")
            ?: findNodeByDescContains(root, "Enter")
            ?: findNodeByDescContains(root, "Confirm")
            ?: findNodeByDescContains(root, "Done")
    }

    private fun unlockWithPinOrPassword(secret: String, isPin: Boolean, autoStartShare: Boolean) {
        wakeDeviceScreen()
        val rootNow = rootInActiveWindow
        val needsSwipe = rootNow != null &&
            findEditableNode(rootNow) == null &&
            (!isPin || findPinDigitNode(rootNow, '1') == null)

        val exec: () -> Unit = {
            val root = rootInActiveWindow
            if (root == null) {
                NexusCoreManager.activeSession?.sendUnlockResult(false, "No active lock screen window")
            } else if (isPin && findPinDigitNode(root, '1') != null) {
                for (ch in secret) {
                    findPinDigitNode(root, ch)?.performAction(AccessibilityNodeInfo.ACTION_CLICK)
                }
                findPinSubmitNode(root)?.performAction(AccessibilityNodeInfo.ACTION_CLICK)
                mainHandler.postDelayed({ verifyAndReportUnlock(autoStartShare) }, 600)
            } else {
                val edit = findEditableNode(root)
                if (edit != null) {
                    val args = Bundle().apply {
                        putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, secret)
                    }
                    edit.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
                    if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
                        edit.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
                    }
                    findNodeByDescContains(root, "Enter")?.performAction(AccessibilityNodeInfo.ACTION_CLICK)
                    mainHandler.postDelayed({ verifyAndReportUnlock(autoStartShare) }, 600)
                } else {
                    NexusCoreManager.activeSession?.sendUnlockResult(false, "Credential input field not found")
                }
            }
        }

        if (needsSwipe) {
            performSwipeUp { mainHandler.postDelayed(exec, 400) }
        } else {
            exec()
        }
    }

    private fun findPatternViewNode(root: AccessibilityNodeInfo): AccessibilityNodeInfo? {
        return findNodeByClassContains(root, "LockPatternView")
            ?: findNodeByClassContains(root, "PatternView")
            ?: findNodeByIdContains(root, "lockPatternView")
    }

    private fun unlockWithPattern3x3(dots: ByteArray, autoStartShare: Boolean) {
        if (dots.size < 4) {
            NexusCoreManager.activeSession?.sendUnlockResult(false, "Pattern too short")
            return
        }
        wakeDeviceScreen()
        val rootNow = rootInActiveWindow
        val patternNode = rootNow?.let { findPatternViewNode(it) }

        val drawPattern = {
            val rect = Rect()
            val dm = resources.displayMetrics
            val node = rootInActiveWindow?.let { findPatternViewNode(it) }
            if (node != null) {
                node.getBoundsInScreen(rect)
            } else {
                val prefs = getSharedPreferences(PatternCalibrationActivity.PREFS, Context.MODE_PRIVATE)
                if (prefs.contains(PatternCalibrationActivity.KEY_LEFT)) {
                    rect.set(
                        prefs.getFloat(PatternCalibrationActivity.KEY_LEFT, 0f).toInt(),
                        prefs.getFloat(PatternCalibrationActivity.KEY_TOP, 0f).toInt(),
                        prefs.getFloat(PatternCalibrationActivity.KEY_RIGHT, 0f).toInt(),
                        prefs.getFloat(PatternCalibrationActivity.KEY_BOTTOM, 0f).toInt()
                    )
                } else {
                    val side = (dm.widthPixels * 0.72f).toInt()
                    val left = (dm.widthPixels - side) / 2
                    val top = (dm.heightPixels * 0.45f).toInt()
                    rect.set(left, top, left + side, top + side)
                }
            }

            val path = Path()
            dots.forEachIndexed { idx, d ->
                val col = d.toInt() % 3
                val row = d.toInt() / 3
                val px = rect.left + rect.width() * ((col + 0.5f) / 3f)
                val py = rect.top + rect.height() * ((row + 0.5f) / 3f)
                if (idx == 0) path.moveTo(px, py) else path.lineTo(px, py)
            }
            val stroke = GestureDescription.StrokeDescription(path, 0, (dots.size * 110L).coerceAtLeast(450L))
            dispatchGesture(
                GestureDescription.Builder().addStroke(stroke).build(),
                object : GestureResultCallback() {
                    override fun onCompleted(gestureDescription: GestureDescription?) {
                        mainHandler.postDelayed({ verifyAndReportUnlock(autoStartShare) }, 600)
                    }
                    override fun onCancelled(gestureDescription: GestureDescription?) {
                        NexusCoreManager.activeSession?.sendUnlockResult(false, "Pattern gesture cancelled")
                    }
                },
                null
            )
        }

        if (patternNode == null) {
            performSwipeUp { mainHandler.postDelayed({ drawPattern() }, 400) }
        } else {
            drawPattern()
        }
    }

    private fun verifyAndReportUnlock(autoStartShare: Boolean) {
        val km = getSystemService(Context.KEYGUARD_SERVICE) as KeyguardManager
        val unlocked = !km.isKeyguardLocked
        NexusCoreManager.activeSession?.sendUnlockResult(
            unlocked,
            if (unlocked) "Device unlocked" else "Device still locked"
        )
        if (unlocked && autoStartShare) {
            if (ScreenCaptureService.isStreaming) {
                NexusCoreManager.activeSession?.sendScreenShareStatus(FfiScreenShareStatus.Active)
                ScreenCaptureService.activeInstance?.requestSyncFrame()
            } else {
                ScreenShareConsentActivity.launch(this)
            }
        }
    }

    private fun findEditableNode(node: AccessibilityNodeInfo): AccessibilityNodeInfo? {
        if (node.isEditable) return node
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let { child ->
                findEditableNode(child)?.let { return it }
            }
        }
        return null
    }

    private fun findNodeByText(node: AccessibilityNodeInfo, text: String): AccessibilityNodeInfo? {
        if (node.text?.toString() == text) return node
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let { child ->
                findNodeByText(child, text)?.let { return it }
            }
        }
        return null
    }

    private fun findNodeByTextContains(node: AccessibilityNodeInfo, sub: String): AccessibilityNodeInfo? {
        if (node.text?.toString()?.contains(sub, ignoreCase = true) == true) return node
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let { child ->
                findNodeByTextContains(child, sub)?.let { return it }
            }
        }
        return null
    }

    private fun findNodeByDescContains(node: AccessibilityNodeInfo, sub: String): AccessibilityNodeInfo? {
        if (node.contentDescription?.toString()?.contains(sub, ignoreCase = true) == true) return node
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let { child ->
                findNodeByDescContains(child, sub)?.let { return it }
            }
        }
        return null
    }

    private fun findNodeByClassContains(node: AccessibilityNodeInfo, sub: String): AccessibilityNodeInfo? {
        if (node.className?.toString()?.contains(sub, ignoreCase = true) == true) return node
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let { child ->
                findNodeByClassContains(child, sub)?.let { return it }
            }
        }
        return null
    }

    private fun findNodeByIdSuffix(node: AccessibilityNodeInfo, suffix: String): AccessibilityNodeInfo? {
        val id = node.viewIdResourceName
        if (id != null && id.endsWith(suffix, ignoreCase = true)) return node
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let { child ->
                findNodeByIdSuffix(child, suffix)?.let { return it }
            }
        }
        return null
    }

    private fun findNodeByIdContains(node: AccessibilityNodeInfo, sub: String): AccessibilityNodeInfo? {
        val id = node.viewIdResourceName
        if (id != null && id.contains(sub, ignoreCase = true)) return node
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let { child ->
                findNodeByIdContains(child, sub)?.let { return it }
            }
        }
        return null
    }

    private fun findNodeByDescStartsWith(node: AccessibilityNodeInfo, prefix: String): AccessibilityNodeInfo? {
        val desc = node.contentDescription?.toString()?.trim()
        if (desc != null && (desc == prefix || desc.startsWith("$prefix,") || desc.startsWith("$prefix "))) {
            return node
        }
        for (i in 0 until node.childCount) {
            node.getChild(i)?.let { child ->
                findNodeByDescStartsWith(child, prefix)?.let { return it }
            }
        }
        return null
    }
}
