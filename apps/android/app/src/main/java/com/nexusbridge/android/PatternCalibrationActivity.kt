package com.nexusbridge.android

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.os.Bundle
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity

class PatternCalibrationActivity : AppCompatActivity() {
    companion object {
        const val PREFS = "nexus_calibration"
        const val KEY_LEFT = "pat_left"
        const val KEY_TOP = "pat_top"
        const val KEY_RIGHT = "pat_right"
        const val KEY_BOTTOM = "pat_bottom"
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val prefs = getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val dm = resources.displayMetrics
        val defaultSide = dm.widthPixels * 0.72f
        val initRect = RectF(
            prefs.getFloat(KEY_LEFT, (dm.widthPixels - defaultSide) / 2f),
            prefs.getFloat(KEY_TOP, dm.heightPixels * 0.45f),
            prefs.getFloat(KEY_RIGHT, (dm.widthPixels + defaultSide) / 2f),
            prefs.getFloat(KEY_BOTTOM, dm.heightPixels * 0.45f + defaultSide)
        )

        val overlay = CalibrationView(this, initRect)
        val root = FrameLayout(this).apply {
            setBackgroundColor(0xFF0B0F17.toInt())
            addView(overlay)
        }

        val info = TextView(this).apply {
            text = "Drag inside box to move, or drag bottom-right corner to resize the 3x3 Pattern grid to match your Lock Screen."
            setTextColor(Color.WHITE)
            setPadding(32, 48, 32, 16)
        }
        root.addView(info, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.WRAP_CONTENT,
            Gravity.TOP
        ))

        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(24, 16, 24, 32)
        }
        val saveBtn = Button(this).apply {
            text = "Save Calibration"
            setOnClickListener {
                val r = overlay.box
                prefs.edit()
                    .putFloat(KEY_LEFT, r.left)
                    .putFloat(KEY_TOP, r.top)
                    .putFloat(KEY_RIGHT, r.right)
                    .putFloat(KEY_BOTTOM, r.bottom)
                    .apply()
                Toast.makeText(this@PatternCalibrationActivity, "3x3 Pattern bounds saved!", Toast.LENGTH_SHORT).show()
                finish()
            }
        }
        val cancelBtn = Button(this).apply {
            text = "Cancel"
            setOnClickListener { finish() }
        }
        bar.addView(saveBtn)
        bar.addView(cancelBtn)
        root.addView(bar, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.WRAP_CONTENT,
            FrameLayout.LayoutParams.WRAP_CONTENT,
            Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL
        ))

        setContentView(root)
    }

    private class CalibrationView(ctx: Context, val box: RectF) : View(ctx) {
        private val borderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = 0xFF3B82F6.toInt()
            style = Paint.Style.STROKE
            strokeWidth = 5f
        }
        private val dotPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = 0xFF60A5FA.toInt()
            style = Paint.Style.FILL
        }
        private val handlePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = 0xFF22C55E.toInt()
            style = Paint.Style.FILL
        }
        private var mode = 0 // 0=none, 1=move, 2=resize
        private var lastX = 0f
        private var lastY = 0f

        override fun onDraw(canvas: Canvas) {
            super.onDraw(canvas)
            canvas.drawRect(box, borderPaint)
            for (r in 0..2) {
                for (c in 0..2) {
                    val cx = box.left + box.width() * ((c + 0.5f) / 3f)
                    val cy = box.top + box.height() * ((r + 0.5f) / 3f)
                    canvas.drawCircle(cx, cy, 16f, dotPaint)
                }
            }
            canvas.drawCircle(box.right, box.bottom, 28f, handlePaint)
        }

        @SuppressLint("ClickableViewAccessibility")
        override fun onTouchEvent(event: MotionEvent): Boolean {
            when (event.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    lastX = event.x
                    lastY = event.y
                    val distHandle = Math.hypot((event.x - box.right).toDouble(), (event.y - box.bottom).toDouble())
                    mode = when {
                        distHandle < 64.0 -> 2
                        box.contains(event.x, event.y) -> 1
                        else -> 0
                    }
                    return mode != 0
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = event.x - lastX
                    val dy = event.y - lastY
                    lastX = event.x
                    lastY = event.y
                    if (mode == 1) {
                        box.offset(dx, dy)
                    } else if (mode == 2) {
                        box.right = (box.right + dx).coerceAtLeast(box.left + 200f)
                        box.bottom = (box.bottom + dy).coerceAtLeast(box.top + 200f)
                    }
                    invalidate()
                    return true
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    mode = 0
                    return true
                }
            }
            return super.onTouchEvent(event)
        }
    }
}
