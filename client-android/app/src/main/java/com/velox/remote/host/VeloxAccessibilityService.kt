package com.velox.remote.host

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.annotation.SuppressLint
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Path
import android.hardware.display.DisplayManager
import android.os.Build
import android.provider.Settings
import android.text.TextUtils
import android.util.DisplayMetrics
import android.view.Display
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import com.velox.remote.i18n.I18n
import java.lang.ref.WeakReference
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Rootless remote-input AccessibilityService for Phone-Host mode.
 *
 * Only injects explicit touch gestures and global navigation actions when invoked by an
 * active Velox Phone-Host session; does not inspect or scrape window content.
 */
class VeloxAccessibilityService : AccessibilityService() {

    private data class ScreenDimensions(val width: Int, val height: Int)

    override fun onServiceConnected() {
        super.onServiceConnected()
        I18n.init(this)
        synchronized(instanceLock) {
            activeInstanceRef = WeakReference(this)
            _isConnected.value = true
        }
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // Intentionally unused: Velox only injects explicit remote gestures and global actions.
    }

    override fun onInterrupt() {
        // No continuous feedback stream to interrupt.
    }

    override fun onUnbind(intent: Intent?): Boolean {
        clearActiveInstance(this)
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        clearActiveInstance(this)
        super.onDestroy()
    }

    /**
     * Dispatches a single tap at normalized screen coordinates in [0f, 1f].
     */
    fun dispatchNormalizedTap(
        xNorm: Float,
        yNorm: Float,
        durationMs: Long = DEFAULT_TAP_DURATION_MS,
    ): Boolean {
        if (!xNorm.isFinite() || !yNorm.isFinite()) return false
        if (durationMs !in MIN_GESTURE_DURATION_MS..MAX_GESTURE_DURATION_MS) return false

        val dimensions = resolveScreenDimensions() ?: return false
        val xPx = xNorm.coerceIn(0f, 1f) * (dimensions.width - 1).toFloat()
        val yPx = yNorm.coerceIn(0f, 1f) * (dimensions.height - 1).toFloat()

        val path = Path().apply {
            moveTo(xPx, yPx)
        }
        return dispatchPathGesture(path, durationMs)
    }

    /**
     * Dispatches a linear swipe between normalized screen coordinates in [0f, 1f].
     */
    fun dispatchNormalizedSwipe(
        x1Norm: Float,
        y1Norm: Float,
        x2Norm: Float,
        y2Norm: Float,
        durationMs: Long = DEFAULT_SWIPE_DURATION_MS,
    ): Boolean {
        if (!x1Norm.isFinite() || !y1Norm.isFinite() || !x2Norm.isFinite() || !y2Norm.isFinite()) {
            return false
        }
        if (durationMs !in MIN_GESTURE_DURATION_MS..MAX_GESTURE_DURATION_MS) return false

        val dimensions = resolveScreenDimensions() ?: return false
        val maxX = (dimensions.width - 1).toFloat()
        val maxY = (dimensions.height - 1).toFloat()
        val startX = x1Norm.coerceIn(0f, 1f) * maxX
        val startY = y1Norm.coerceIn(0f, 1f) * maxY
        val endX = x2Norm.coerceIn(0f, 1f) * maxX
        val endY = y2Norm.coerceIn(0f, 1f) * maxY

        val path = Path().apply {
            moveTo(startX, startY)
            lineTo(endX, endY)
        }
        return dispatchPathGesture(path, durationMs)
    }

    /**
     * Triggers an Android global navigation action (e.g. Back, Home, Recents).
     */
    @SuppressLint("InlinedApi")
    fun performSystemAction(globalAction: Int): Boolean {
        if (globalAction <= 0) return false
        if (globalAction == GLOBAL_ACTION_LOCK_SCREEN && Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
            return false
        }
        return try {
            performGlobalAction(globalAction)
        } catch (_: IllegalStateException) {
            false
        }
    }

    private fun dispatchPathGesture(path: Path, durationMs: Long): Boolean {
        return try {
            val stroke = GestureDescription.StrokeDescription(path, 0L, durationMs)
            val gesture = GestureDescription.Builder()
                .addStroke(stroke)
                .build()
            dispatchGesture(gesture, null, null)
        } catch (_: IllegalArgumentException) {
            false
        } catch (_: IllegalStateException) {
            false
        }
    }

    private fun resolveScreenDimensions(): ScreenDimensions? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val windowManager = getSystemService(WindowManager::class.java)
            if (windowManager != null) {
                val bounds = try {
                    windowManager.maximumWindowMetrics.bounds
                } catch (_: UnsupportedOperationException) {
                    null
                } catch (_: IllegalStateException) {
                    null
                }
                if (bounds != null) {
                    val width = bounds.width()
                    val height = bounds.height()
                    if (width > 0 && height > 0) {
                        return ScreenDimensions(width = width, height = height)
                    }
                }
            }
        }
        resolveRealDisplayDimensions()?.let { return it }

        val metrics = resources.displayMetrics
        val width = metrics.widthPixels
        val height = metrics.heightPixels
        if (width <= 0 || height <= 0) return null
        return ScreenDimensions(width = width, height = height)
    }

    @Suppress("DEPRECATION")
    private fun resolveRealDisplayDimensions(): ScreenDimensions? {
        val displayManager = getSystemService(DisplayManager::class.java) ?: return null
        val display = displayManager.getDisplay(Display.DEFAULT_DISPLAY) ?: return null
        val metrics = DisplayMetrics()
        display.getRealMetrics(metrics)
        val width = metrics.widthPixels
        val height = metrics.heightPixels
        if (width <= 0 || height <= 0) return null
        return ScreenDimensions(width = width, height = height)
    }

    companion object {
        private const val MIN_GESTURE_DURATION_MS = 1L
        private const val MAX_GESTURE_DURATION_MS = 60_000L
        private const val DEFAULT_TAP_DURATION_MS = 40L
        private const val DEFAULT_SWIPE_DURATION_MS = 180L

        private val instanceLock = Any()
        private var activeInstanceRef: WeakReference<VeloxAccessibilityService>? = null

        private val _isConnected = MutableStateFlow(false)
        val isConnected: StateFlow<Boolean> = _isConnected.asStateFlow()

        fun activeInstance(): VeloxAccessibilityService? = synchronized(instanceLock) {
            val instance = activeInstanceRef?.get()
            if (instance == null) {
                activeInstanceRef = null
                if (_isConnected.value) {
                    _isConnected.value = false
                }
            }
            instance
        }

        fun isEnabledInSettings(context: Context): Boolean {
            val resolver = context.contentResolver ?: return false
            val accessibilityEnabled = try {
                Settings.Secure.getInt(resolver, Settings.Secure.ACCESSIBILITY_ENABLED, 1)
            } catch (_: SecurityException) {
                return false
            }
            if (accessibilityEnabled == 0) return false

            val enabledServices = try {
                Settings.Secure.getString(
                    resolver,
                    Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
                )
            } catch (_: SecurityException) {
                return false
            }
            if (enabledServices.isNullOrBlank()) return false

            val expected = ComponentName(context, VeloxAccessibilityService::class.java)
            val splitter = TextUtils.SimpleStringSplitter(':')
            splitter.setString(enabledServices)
            while (splitter.hasNext()) {
                val entry = splitter.next().trim()
                if (entry.isEmpty()) continue
                val component = ComponentName.unflattenFromString(entry)
                if (component == expected) {
                    return true
                }
            }
            return false
        }

        private fun clearActiveInstance(service: VeloxAccessibilityService) {
            synchronized(instanceLock) {
                val current = activeInstanceRef?.get()
                if (current == null || current === service) {
                    activeInstanceRef = null
                    _isConnected.value = false
                }
            }
        }
    }
}
