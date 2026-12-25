package com.velox.remote.host

import android.accessibilityservice.AccessibilityService
import android.annotation.SuppressLint
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.hardware.display.DisplayManager
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.util.DisplayMetrics
import android.view.Display
import android.view.WindowManager
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.IntentCompat
import com.velox.remote.MainActivity
import com.velox.remote.R
import com.velox.remote.bridge.ClipboardSync
import com.velox.remote.bridge.FileSyncStorage
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiAndroidAction
import com.velox.remote.ffi.FfiCodec
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiMouseButton
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.ffi.FfiRemoteInput
import com.velox.remote.ffi.FfiTouchPhase
import com.velox.remote.ffi.PhoneHostCallback
import com.velox.remote.ffi.VeloxPhoneHostHandle
import com.velox.remote.ffi.defaultPort
import java.io.File
import java.io.IOException
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.hypot
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

/**
 * Live UI state published by [VeloxScreenHostService] for the `Share Phone` screen.
 */
data class PhoneHostUiState(
    val isRunning: Boolean = false,
    val localPort: Int = 0,
    val certSha256: String = "",
    val pairingCode: String = "",
    val connectedClient: String? = null,
    val errorMessage: String? = null,
)

/**
 * Android 8–15 compliant foreground service for rootless MediaProjection Phone-Host streaming.
 *
 * Refuses to promote to a `mediaProjection` foreground service unless a valid user-consent
 * result code (`Activity.RESULT_OK`) and consent `Intent` are supplied, avoiding `SecurityException`
 * on API 34+, and protects active sessions from spurious restarts.
 */
class VeloxScreenHostService : Service() {

    private data class DisplayInfo(val width: Int, val height: Int, val densityDpi: Int)

    private val sessionLock = Any()
    private val mainHandler = Handler(Looper.getMainLooper())
    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val teardownScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val sessionGeneration = AtomicLong(0L)
    private val touchInjector = RemoteInputRouter()

    private data class DetachedResources(
        val handle: VeloxPhoneHostHandle?,
        val encoder: ScreenEncoder?,
        val clipboard: ClipboardSync?,
        val projection: MediaProjection?,
    )

    private var hostHandle: VeloxPhoneHostHandle? = null
    private var screenEncoder: ScreenEncoder? = null
    private var clipboardSync: ClipboardSync? = null
    private var mediaProjection: MediaProjection? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopHostSession(errorMessage = null)
            return START_NOT_STICKY
        }

        if (intent == null || intent.action != ACTION_START) {
            if (!_isRunning.value) {
                stopSelf(startId)
            }
            return START_NOT_STICKY
        }

        val resultCode = intent.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED)
        val resultData = IntentCompat.getParcelableExtra(
            intent,
            EXTRA_RESULT_DATA,
            Intent::class.java,
        )

        if (resultCode != Activity.RESULT_OK || resultData == null) {
            if (!_isRunning.value) {
                stopSelf(startId)
            }
            return START_NOT_STICKY
        }

        // Protect an already-active hosting session from duplicate start intents.
        if (_isRunning.value) {
            return START_NOT_STICKY
        }

        ensureNotificationChannel()
        val initialNotification = buildOngoingNotification(
            contentText = getString(R.string.screen_host_notification_text),
        )
        val foregroundServiceType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        } else {
            0
        }

        val promoted = try {
            ServiceCompat.startForeground(
                this,
                NOTIFICATION_ID,
                initialNotification,
                foregroundServiceType,
            )
            true
        } catch (_: SecurityException) {
            false
        } catch (_: IllegalStateException) {
            false
        }

        if (!promoted) {
            if (!_isRunning.value) {
                _isRunning.value = false
                _uiState.value = PhoneHostUiState(
                    isRunning = false,
                    errorMessage = "Foreground mediaProjection service could not be started.",
                )
                stopSelf(startId)
            }
            return START_NOT_STICKY
        }

        val projectionManager = getSystemService(MediaProjectionManager::class.java)
        val projection = try {
            projectionManager?.getMediaProjection(resultCode, resultData)
        } catch (_: SecurityException) {
            null
        } catch (_: IllegalStateException) {
            null
        }

        if (projection == null) {
            stopHostSession(errorMessage = "MediaProjection token was rejected by Android.")
            return START_NOT_STICKY
        }

        val generation = sessionGeneration.incrementAndGet()
        synchronized(sessionLock) {
            mediaProjection = projection
        }
        _isRunning.value = true
        _uiState.value = PhoneHostUiState(
            isRunning = true,
            errorMessage = null,
        )

        val displayInfo = resolveDisplayInfo()
        val (encodedWidth, encodedHeight) = ScreenEncoder.computeEncodedSize(
            displayInfo.width,
            displayInfo.height,
        )

        serviceScope.launch {
            startHostPipeline(
                generation = generation,
                projection = projection,
                displayInfo = displayInfo,
                encodedWidth = encodedWidth,
                encodedHeight = encodedHeight,
            )
        }

        return START_NOT_STICKY
    }

    override fun onDestroy() {
        sessionGeneration.incrementAndGet()
        detachAndTeardownAsync()
        serviceScope.cancel()
        _isRunning.value = false
        if (_uiState.value.isRunning) {
            _uiState.value = _uiState.value.copy(
                isRunning = false,
                connectedClient = null,
            )
        }
        super.onDestroy()
    }

    private fun startHostPipeline(
        generation: Long,
        projection: MediaProjection,
        displayInfo: DisplayInfo,
        encodedWidth: Int,
        encodedHeight: Int,
    ) {
        val identityDir = File(filesDir, IDENTITY_DIR_NAME).apply { mkdirs() }.absolutePath
        val receiveDir = FileSyncStorage.resolveReceiveDir(applicationContext)
        val bindPort = try {
            defaultPort()
        } catch (_: LinkageError) {
            DEFAULT_PORT_FALLBACK.toUShort()
        } catch (_: RuntimeException) {
            DEFAULT_PORT_FALLBACK.toUShort()
        }

        val hostCallback = object : PhoneHostCallback {
            override fun onClientConnected(clientName: String, clientPlatform: FfiPlatform) {
                if (sessionGeneration.get() != generation) return
                val label = "${clientName.ifBlank { "Client" }} (${clientPlatform.name})"
                _uiState.value = _uiState.value.copy(
                    connectedClient = label,
                    errorMessage = null,
                )
                synchronized(sessionLock) {
                    screenEncoder?.requestSyncFrame()
                }
            }

            override fun onRemoteInput(input: FfiRemoteInput) {
                if (sessionGeneration.get() != generation) return
                val accessibility = VeloxAccessibilityService.activeInstance() ?: return
                touchInjector.handleInput(accessibility, input)
            }

            override fun onKeyframeRequested() {
                if (sessionGeneration.get() != generation) return
                synchronized(sessionLock) {
                    screenEncoder?.requestSyncFrame()
                }
            }

            override fun onBitrateHint(targetKbps: UInt) {
                if (sessionGeneration.get() != generation) return
                val clamped = targetKbps.coerceAtMost(Int.MAX_VALUE.toUInt()).toInt()
                synchronized(sessionLock) {
                    screenEncoder?.updateBitrateKbps(clamped)
                }
            }

            override fun onClipboard(text: String) {
                if (sessionGeneration.get() != generation) return
                synchronized(sessionLock) {
                    clipboardSync?.applyRemoteClipboard(text)
                }
            }

            override fun onClipboardImage(width: UInt, height: UInt, pngBytes: ByteArray) {
                if (sessionGeneration.get() != generation) return
                synchronized(sessionLock) {
                    clipboardSync?.applyRemoteClipboardImage(
                        width = width.toInt(),
                        height = height.toInt(),
                        pngBytes = pngBytes,
                    )
                }
            }

            override fun onFileReceived(rootName: String, savedPath: String, filesCount: UInt) {
                if (sessionGeneration.get() != generation) return
                val count = filesCount.toInt().coerceAtLeast(1)
                val label = rootName.ifBlank { "file" }
                val countLabel = if (count == 1) "1 file" else "$count file"
                if (savedPath.isNotBlank()) {
                    serviceScope.launch {
                        FileSyncStorage.publishReceivedOutput(
                            context = applicationContext,
                            savedPath = savedPath,
                            filesCount = count,
                        )
                    }
                }
                mainHandler.post {
                    if (sessionGeneration.get() == generation) {
                        val state = _uiState.value
                        val portPrefix = if (state.localPort > 0) "UDP ${state.localPort} · " else ""
                        updateNotificationText("${portPrefix}Ricevuto $label ($countLabel)")
                    }
                }
            }

            override fun onClientDisconnected(reason: String) {
                if (sessionGeneration.get() != generation) return
                touchInjector.reset()
                _uiState.value = _uiState.value.copy(connectedClient = null)
            }
        }

        val handle = try {
            VeloxPhoneHostHandle.start(
                bindPort = bindPort,
                width = encodedWidth.toUShort(),
                height = encodedHeight.toUShort(),
                fps = ScreenEncoder.DEFAULT_FPS.toUByte(),
                requirePairing = true,
                identityDir = identityDir,
                callback = hostCallback,
            )
        } catch (e: CancellationException) {
            throw e
        } catch (e: FfiException) {
            stopHostSession(errorMessage = formatFfiError(e))
            return
        } catch (e: LinkageError) {
            stopHostSession(errorMessage = "Native core unavailable: ${e.message ?: "LinkageError"}")
            return
        } catch (e: RuntimeException) {
            stopHostSession(errorMessage = e.message ?: "Failed to start QUIC Phone Host")
            return
        }

        if (sessionGeneration.get() != generation) {
            closeHandleSafely(handle)
            return
        }

        // Configure sandboxed Ag-Sync receive & browse directory immediately (never exposes identity_dir).
        try {
            handle.setFileReceiveDir(receiveDir.absolutePath)
        } catch (_: LinkageError) {
            // Native library mismatch.
        } catch (_: RuntimeException) {
            // Best-effort file receive dir initialization.
        }

        // Apply saved permanent Personal Access Key so trusted PCs can connect without reading a PIN.
        try {
            handle.setAccessKey(VeloxPrefs.getPersonalAccessKey(applicationContext))
        } catch (_: LinkageError) {
            // Native library mismatch; one-time PIN still works.
        } catch (_: RuntimeException) {
            // Best-effort key initialization.
        }

        val encoder = ScreenEncoder(
            mediaProjection = projection,
            rawWidth = displayInfo.width,
            rawHeight = displayInfo.height,
            densityDpi = displayInfo.densityDpi,
            fps = ScreenEncoder.DEFAULT_FPS,
            onFrame = { frameId, timestampUs, isKeyframe, data ->
                if (sessionGeneration.get() != generation) return@ScreenEncoder
                try {
                    handle.pushVideoFrame(
                        frameId = frameId,
                        timestampUs = timestampUs,
                        codec = FfiCodec.H264,
                        isKeyframe = isKeyframe,
                        data = data,
                    )
                } catch (_: IllegalStateException) {
                    // Handle stopped concurrently.
                }
            },
            onProjectionStopped = {
                if (sessionGeneration.get() == generation) {
                    stopHostSession(errorMessage = null)
                }
            },
        )

        val clipSync = ClipboardSync(
            context = applicationContext,
            onLocalClipboardChanged = { localText ->
                if (sessionGeneration.get() != generation) return@ClipboardSync
                try {
                    handle.sendClipboard(localText)
                } catch (_: IllegalStateException) {
                    // Handle closed concurrently.
                }
            },
            onLocalClipboardImageChanged = { width, height, pngBytes ->
                if (sessionGeneration.get() != generation) return@ClipboardSync
                try {
                    handle.sendClipboardImage(width.toUInt(), height.toUInt(), pngBytes)
                } catch (_: FfiException) {
                    // Best-effort image clipboard send.
                } catch (_: IllegalStateException) {
                    // Handle closed concurrently.
                }
            },
        )

        val startedEncoder = try {
            encoder.start()
            true
        } catch (e: IOException) {
            closeHandleSafely(handle)
            stopHostSession(errorMessage = "Screen encoder error: ${e.message ?: "IOException"}")
            false
        } catch (e: IllegalStateException) {
            closeHandleSafely(handle)
            stopHostSession(errorMessage = "Screen encoder unavailable: ${e.message ?: "IllegalStateException"}")
            false
        } catch (e: SecurityException) {
            closeHandleSafely(handle)
            stopHostSession(errorMessage = "Screen capture permission revoked.")
            false
        }
        if (!startedEncoder) return

        val attached = synchronized(sessionLock) {
            if (sessionGeneration.get() != generation) {
                false
            } else {
                hostHandle = handle
                screenEncoder = encoder
                clipboardSync = clipSync
                activeHostHandle = handle
                activeClipboardSync = clipSync
                clipSync.start()
                true
            }
        }

        if (!attached) {
            encoder.stop()
            closeHandleSafely(handle)
            return
        }

        val port = try {
            handle.localPort().toInt()
        } catch (_: IllegalStateException) {
            bindPort.toInt()
        }
        val certSha = try {
            handle.certSha256()
        } catch (_: IllegalStateException) {
            ""
        }
        val pin = try {
            handle.pairingCode()
        } catch (_: IllegalStateException) {
            ""
        }

        if (sessionGeneration.get() != generation) return

        _uiState.value = PhoneHostUiState(
            isRunning = true,
            localPort = port,
            certSha256 = certSha,
            pairingCode = pin,
            connectedClient = null,
            errorMessage = null,
        )

        mainHandler.post {
            if (sessionGeneration.get() == generation) {
                updateNotificationText("UDP $port · PIN $pin")
            }
        }
    }

    private fun stopHostSession(errorMessage: String?) {
        val stopGeneration = sessionGeneration.incrementAndGet()
        detachAndTeardownAsync()
        _isRunning.value = false
        _uiState.value = PhoneHostUiState(
            isRunning = false,
            errorMessage = errorMessage,
        )
        val finishOnMain = {
            if (sessionGeneration.get() == stopGeneration) {
                try {
                    stopForeground(STOP_FOREGROUND_REMOVE)
                } catch (_: IllegalStateException) {
                    // Service was not in foreground.
                }
                stopSelf()
            }
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            finishOnMain()
        } else {
            mainHandler.post(finishOnMain)
        }
    }

    private fun detachAndTeardownAsync() {
        val detached = synchronized(sessionLock) {
            val captured = DetachedResources(
                handle = hostHandle,
                encoder = screenEncoder,
                clipboard = clipboardSync,
                projection = mediaProjection,
            )
            hostHandle = null
            screenEncoder = null
            clipboardSync = null
            mediaProjection = null
            if (activeHostHandle === captured.handle) {
                activeHostHandle = null
            }
            if (activeClipboardSync === captured.clipboard) {
                activeClipboardSync = null
            }
            captured
        }

        touchInjector.reset()
        detached.clipboard?.stop()

        if (detached.encoder != null || detached.projection != null || detached.handle != null) {
            teardownScope.launch {
                detached.encoder?.stop()
                if (detached.encoder == null && detached.projection != null) {
                    try {
                        detached.projection.stop()
                    } catch (_: IllegalStateException) {
                        // Already stopped.
                    }
                }
                if (detached.handle != null) {
                    closeHandleSafely(detached.handle)
                }
            }
        }
    }

    private fun closeHandleSafely(handle: VeloxPhoneHostHandle) {
        try {
            handle.stop()
        } catch (_: IllegalStateException) {
            // Already stopped or destroyed.
        }
        try {
            handle.close()
        } catch (_: IllegalStateException) {
            // Already destroyed.
        }
    }

    private fun resolveDisplayInfo(): DisplayInfo {
        val densityDpi = resources.displayMetrics.densityDpi.coerceIn(120, 640)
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
                if (bounds != null && bounds.width() > 0 && bounds.height() > 0) {
                    return DisplayInfo(bounds.width(), bounds.height(), densityDpi)
                }
            }
        }

        resolveRealDisplayInfo()?.let { return it }

        val metrics = resources.displayMetrics
        return DisplayInfo(
            width = metrics.widthPixels.coerceAtLeast(720),
            height = metrics.heightPixels.coerceAtLeast(1280),
            densityDpi = densityDpi,
        )
    }

    @Suppress("DEPRECATION")
    private fun resolveRealDisplayInfo(): DisplayInfo? {
        val displayManager = getSystemService(DisplayManager::class.java) ?: return null
        val display = displayManager.getDisplay(Display.DEFAULT_DISPLAY) ?: return null
        val metrics = DisplayMetrics()
        display.getRealMetrics(metrics)
        if (metrics.widthPixels <= 0 || metrics.heightPixels <= 0) return null
        return DisplayInfo(
            width = metrics.widthPixels,
            height = metrics.heightPixels,
            densityDpi = metrics.densityDpi.coerceIn(120, 640),
        )
    }

    private fun updateNotificationText(contentText: String) {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        try {
            manager.notify(NOTIFICATION_ID, buildOngoingNotification(contentText))
        } catch (_: SecurityException) {
            // POST_NOTIFICATIONS not granted on Android 13+; foreground service still runs.
        }
    }

    private fun ensureNotificationChannel() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            NOTIFICATION_CHANNEL_ID,
            getString(R.string.screen_host_channel_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = getString(R.string.screen_host_channel_description)
            setShowBadge(false)
        }
        manager.createNotificationChannel(channel)
    }

    private fun buildOngoingNotification(contentText: String): Notification {
        val openAppIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openAppPendingIntent = PendingIntent.getActivity(
            this,
            REQUEST_CODE_OPEN_APP,
            openAppIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val stopPendingIntent = PendingIntent.getService(
            this,
            REQUEST_CODE_STOP_HOST,
            createStopIntent(this),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        return NotificationCompat.Builder(this, NOTIFICATION_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle(getString(R.string.screen_host_notification_title))
            .setContentText(contentText)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setContentIntent(openAppPendingIntent)
            .addAction(
                0,
                getString(R.string.screen_host_notification_stop),
                stopPendingIntent,
            )
            .build()
    }

    private fun formatFfiError(e: FfiException): String {
        val raw = (e as Throwable).message?.trim().orEmpty()
        return raw.removePrefix("detail=").removePrefix("message=").ifBlank { "Phone Host FFI error" }
    }

    /**
     * Stateful translator from [FfiRemoteInput] events to rootless [VeloxAccessibilityService]
     * gestures and global system navigation actions.
     */
    private class RemoteInputRouter {
        private val lock = Any()

        private var touchActive: Boolean = false
        private var touchPointerId: UByte = 0.toUByte()
        private var touchStartX: Float = 0.5f
        private var touchStartY: Float = 0.5f
        private var touchDownMs: Long = 0L

        private var mouseX: Float = 0.5f
        private var mouseY: Float = 0.5f
        private var mouseLeftDown: Boolean = false
        private var mouseDownX: Float = 0.5f
        private var mouseDownY: Float = 0.5f
        private var mouseDownMs: Long = 0L

        private var lastScrollDispatchMs: Long = 0L

        fun reset() {
            synchronized(lock) {
                touchActive = false
                mouseLeftDown = false
            }
        }

        fun handleInput(service: VeloxAccessibilityService, input: FfiRemoteInput) {
            when (input) {
                is FfiRemoteInput.Touch -> handleTouch(service, input)
                is FfiRemoteInput.AndroidAction -> handleAndroidAction(service, input.action)
                is FfiRemoteInput.MouseMoveAbs -> {
                    synchronized(lock) {
                        mouseX = u16ToNorm(input.xNorm)
                        mouseY = u16ToNorm(input.yNorm)
                    }
                }

                is FfiRemoteInput.MouseButton -> handleMouseButton(service, input)
                is FfiRemoteInput.MouseScroll -> handleMouseScroll(service, input)
                is FfiRemoteInput.TextInput -> {
                    // Intentionally ignored to preserve rootless privacy (no window scraping).
                }
            }
        }

        private fun handleTouch(service: VeloxAccessibilityService, touch: FfiRemoteInput.Touch) {
            val x = u16ToNorm(touch.xNorm)
            val y = u16ToNorm(touch.yNorm)
            val now = SystemClock.elapsedRealtime()

            var startX = x
            var startY = y
            var durationMs = 40L
            var dispatchUp = false

            synchronized(lock) {
                when (touch.phase) {
                    FfiTouchPhase.DOWN -> {
                        if (!touchActive || touch.pointerId == 0.toUByte()) {
                            touchActive = true
                            touchPointerId = touch.pointerId
                            touchStartX = x
                            touchStartY = y
                            touchDownMs = now
                        }
                    }

                    FfiTouchPhase.MOVE -> {
                        // Tracked until UP to dispatch full swipe gesture cleanly.
                    }

                    FfiTouchPhase.UP -> {
                        if (touchActive && touch.pointerId == touchPointerId) {
                            touchActive = false
                            startX = touchStartX
                            startY = touchStartY
                            durationMs = (now - touchDownMs).coerceIn(40L, 1_200L)
                            dispatchUp = true
                        }
                    }

                    FfiTouchPhase.CANCEL -> {
                        if (touch.pointerId == touchPointerId) {
                            touchActive = false
                        }
                    }
                }
            }

            if (dispatchUp) {
                dispatchTapOrSwipe(service, startX, startY, x, y, durationMs)
            }
        }

        private fun handleMouseButton(
            service: VeloxAccessibilityService,
            event: FfiRemoteInput.MouseButton,
        ) {
            val now = SystemClock.elapsedRealtime()
            when (event.button) {
                FfiMouseButton.LEFT -> {
                    if (event.pressed) {
                        synchronized(lock) {
                            mouseLeftDown = true
                            mouseDownX = mouseX
                            mouseDownY = mouseY
                            mouseDownMs = now
                        }
                    } else {
                        var startX = 0.5f
                        var startY = 0.5f
                        var endX = 0.5f
                        var endY = 0.5f
                        var durationMs = 40L
                        var shouldDispatch = false

                        synchronized(lock) {
                            if (mouseLeftDown) {
                                mouseLeftDown = false
                                startX = mouseDownX
                                startY = mouseDownY
                                endX = mouseX
                                endY = mouseY
                                durationMs = (now - mouseDownMs).coerceIn(40L, 1_200L)
                                shouldDispatch = true
                            }
                        }

                        if (shouldDispatch) {
                            dispatchTapOrSwipe(service, startX, startY, endX, endY, durationMs)
                        }
                    }
                }

                FfiMouseButton.RIGHT,
                FfiMouseButton.BACK -> {
                    if (event.pressed) {
                        service.performSystemAction(AccessibilityService.GLOBAL_ACTION_BACK)
                    }
                }

                else -> Unit
            }
        }

        private fun handleMouseScroll(
            service: VeloxAccessibilityService,
            scroll: FfiRemoteInput.MouseScroll,
        ) {
            val dx = scroll.dx.toInt()
            val dy = scroll.dy.toInt()
            if (dx == 0 && dy == 0) return

            val now = SystemClock.elapsedRealtime()
            val anchorX: Float
            val anchorY: Float
            synchronized(lock) {
                if (now - lastScrollDispatchMs < SCROLL_THROTTLE_MS) return
                lastScrollDispatchMs = now
                anchorX = mouseX.coerceIn(0.2f, 0.8f)
                anchorY = mouseY.coerceIn(0.2f, 0.8f)
            }

            val deltaX = when {
                dx > 0 -> SCROLL_SWIPE_SPAN
                dx < 0 -> -SCROLL_SWIPE_SPAN
                else -> 0f
            }
            val deltaY = when {
                dy > 0 -> SCROLL_SWIPE_SPAN
                dy < 0 -> -SCROLL_SWIPE_SPAN
                else -> 0f
            }
            service.dispatchNormalizedSwipe(
                x1Norm = anchorX,
                y1Norm = anchorY,
                x2Norm = (anchorX + deltaX).coerceIn(0.05f, 0.95f),
                y2Norm = (anchorY + deltaY).coerceIn(0.05f, 0.95f),
                durationMs = SCROLL_SWIPE_DURATION_MS,
            )
        }

        @SuppressLint("InlinedApi")
        private fun handleAndroidAction(
            service: VeloxAccessibilityService,
            action: FfiAndroidAction,
        ) {
            val globalAction = when (action) {
                FfiAndroidAction.BACK -> AccessibilityService.GLOBAL_ACTION_BACK
                FfiAndroidAction.HOME -> AccessibilityService.GLOBAL_ACTION_HOME
                FfiAndroidAction.RECENTS -> AccessibilityService.GLOBAL_ACTION_RECENTS
                FfiAndroidAction.NOTIFICATIONS -> AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS
                FfiAndroidAction.LOCK_SCREEN -> {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                        AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN
                    } else {
                        return
                    }
                }
            }
            service.performSystemAction(globalAction)
        }

        private fun dispatchTapOrSwipe(
            service: VeloxAccessibilityService,
            startX: Float,
            startY: Float,
            endX: Float,
            endY: Float,
            durationMs: Long,
        ) {
            val dist = hypot((endX - startX).toDouble(), (endY - startY).toDouble()).toFloat()
            if (dist < TAP_DISTANCE_THRESHOLD_NORM) {
                service.dispatchNormalizedTap(
                    xNorm = endX,
                    yNorm = endY,
                    durationMs = durationMs.coerceIn(40L, 600L),
                )
            } else {
                service.dispatchNormalizedSwipe(
                    x1Norm = startX,
                    y1Norm = startY,
                    x2Norm = endX,
                    y2Norm = endY,
                    durationMs = durationMs.coerceIn(80L, 800L),
                )
            }
        }

        private fun u16ToNorm(value: UShort): Float =
            (value.toFloat() / 65_535f).coerceIn(0f, 1f)

        private companion object {
            private const val TAP_DISTANCE_THRESHOLD_NORM = 0.015f
            private const val SCROLL_SWIPE_SPAN = 0.16f
            private const val SCROLL_SWIPE_DURATION_MS = 140L
            private const val SCROLL_THROTTLE_MS = 160L
        }
    }

    companion object {
        const val ACTION_START = "com.velox.remote.host.action.START_SCREEN_HOST"
        const val ACTION_STOP = "com.velox.remote.host.action.STOP_SCREEN_HOST"
        const val EXTRA_RESULT_CODE = "com.velox.remote.host.extra.RESULT_CODE"
        const val EXTRA_RESULT_DATA = "com.velox.remote.host.extra.RESULT_DATA"

        const val NOTIFICATION_CHANNEL_ID = "velox_screen_host"
        private const val NOTIFICATION_ID = 47_985
        private const val REQUEST_CODE_OPEN_APP = 1001
        private const val REQUEST_CODE_STOP_HOST = 1002
        private const val DEFAULT_PORT_FALLBACK = 47_984
        private const val IDENTITY_DIR_NAME = "velox_phone_host"

        private val _isRunning = MutableStateFlow(false)
        val isRunning: StateFlow<Boolean> = _isRunning.asStateFlow()

        private val _uiState = MutableStateFlow(PhoneHostUiState())
        val uiState: StateFlow<PhoneHostUiState> = _uiState.asStateFlow()

        @Volatile
        private var activeHostHandle: VeloxPhoneHostHandle? = null

        @Volatile
        private var activeClipboardSync: ClipboardSync? = null

        fun syncClipboardOnFocus() {
            activeClipboardSync?.syncOnWindowFocus()
        }

        /**
         * Builds a `velox://pair?...` URI for the active Phone Host session using the chosen LAN IP.
         */
        fun buildPairingUri(advertisedHost: String): String? {
            val host = advertisedHost.trim()
            if (host.isEmpty()) return null
            val handle = activeHostHandle ?: return null
            return try {
                handle.pairingUri(host)
            } catch (_: FfiException) {
                null
            } catch (_: IllegalStateException) {
                null
            }
        }

        /**
         * Updates the persistent Personal Access Key on any currently running Phone Host handle.
         */
        fun applyLiveAccessKey(accessKey: String?) {
            val handle = activeHostHandle ?: return
            try {
                handle.setAccessKey(VeloxPrefs.normalizeAccessKey(accessKey))
            } catch (_: LinkageError) {
                // Ignore if native library unavailable.
            } catch (_: RuntimeException) {
                // Ignore if handle closed concurrently.
            }
        }

        fun startHost(
            context: Context,
            resultCode: Int,
            resultData: Intent?,
        ): Boolean {
            if (resultCode != Activity.RESULT_OK || resultData == null) {
                return false
            }
            return try {
                context.startService(createStartIntent(context, resultCode, resultData)) != null
            } catch (_: IllegalStateException) {
                false
            } catch (_: SecurityException) {
                false
            }
        }

        fun stopHost(context: Context) {
            val stopIntent = createStopIntent(context)
            try {
                context.startService(stopIntent)
            } catch (_: IllegalStateException) {
                context.stopService(stopIntent)
            } catch (_: SecurityException) {
                context.stopService(stopIntent)
            }
        }

        fun createStartIntent(
            context: Context,
            resultCode: Int,
            resultData: Intent,
        ): Intent = Intent(context, VeloxScreenHostService::class.java).apply {
            action = ACTION_START
            putExtra(EXTRA_RESULT_CODE, resultCode)
            putExtra(EXTRA_RESULT_DATA, resultData)
        }

        fun createStopIntent(context: Context): Intent =
            Intent(context, VeloxScreenHostService::class.java).apply {
                action = ACTION_STOP
            }
    }
}
