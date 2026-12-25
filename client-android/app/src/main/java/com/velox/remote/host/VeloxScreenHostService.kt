package com.velox.remote.host

import android.Manifest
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
import android.content.pm.PackageManager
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
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import com.velox.remote.MainActivity
import com.velox.remote.R
import com.velox.remote.bridge.ClipboardSync
import com.velox.remote.bridge.FileSyncStorage
import com.velox.remote.bridge.InboundFriendSecret
import com.velox.remote.bridge.SavedFriend
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiAndroidAction
import com.velox.remote.ffi.FfiCodec
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiFriendRequestDecision
import com.velox.remote.ffi.FfiInboundFriendGrant
import com.velox.remote.ffi.FfiIncomingFriendRequest
import com.velox.remote.ffi.FfiMouseButton
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.ffi.FfiRemoteInput
import com.velox.remote.ffi.FfiTouchPhase
import com.velox.remote.ffi.PhoneConnectionApprovalCallback
import com.velox.remote.ffi.PhoneFriendRequestCallback
import com.velox.remote.ffi.PhoneHostCallback
import com.velox.remote.ffi.VeloxPhoneHostHandle
import com.velox.remote.ffi.defaultPort
import com.velox.remote.ffi.deriveVeloxId
import com.velox.remote.ffi.generateFriendSecretFfi
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.SocketException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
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
 * Pending encrypted TLS 1.3 incoming friend request awaiting user approval while Phone Host runs.
 */
data class PendingIncomingFriendRequest(
    val requestId: Long,
    val fromTag: String,
    val fromVeloxId: String,
    val fromName: String,
    val fromOs: String,
    val remoteAddr: String,
    val securityCode: String,
)

/**
 * Pending incoming `ask_approval` friend connection awaiting user decision while Phone Host runs.
 */
data class PendingConnectionApproval(
    val approvalId: Long,
    val clientName: String,
    val remoteAddr: String,
    val securityHint: String,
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
        val discoveryResponder: UdpDiscoveryResponder?,
    )

    private var hostHandle: VeloxPhoneHostHandle? = null
    private var screenEncoder: ScreenEncoder? = null
    private var clipboardSync: ClipboardSync? = null
    private var mediaProjection: MediaProjection? = null
    private var discoveryResponder: UdpDiscoveryResponder? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopHostSession(errorMessage = null)
            return START_NOT_STICKY
        }

        if (intent?.action == ACTION_ACCEPT_FRIEND_REQUEST || intent?.action == ACTION_REJECT_FRIEND_REQUEST) {
            val requestId = intent.getLongExtra(EXTRA_FRIEND_REQUEST_ID, -1L)
            if (requestId > 0L) {
                respondToFriendRequest(
                    requestId = requestId,
                    accepted = intent.action == ACTION_ACCEPT_FRIEND_REQUEST,
                )
            }
            cancelFriendRequestNotification()
            if (!_isRunning.value) {
                stopSelf(startId)
            }
            return START_NOT_STICKY
        }

        if (intent?.action == ACTION_APPROVE_CONNECTION ||
            intent?.action == ACTION_APPROVE_CONNECTION_VIEW_ONLY ||
            intent?.action == ACTION_DENY_CONNECTION
        ) {
            val approvalId = intent.getLongExtra(EXTRA_CONNECTION_APPROVAL_ID, -1L)
            if (approvalId > 0L) {
                val decision = when (intent.action) {
                    ACTION_APPROVE_CONNECTION -> "allow"
                    ACTION_APPROVE_CONNECTION_VIEW_ONLY -> "view_only"
                    else -> "deny"
                }
                respondToConnectionApproval(approvalId = approvalId, decision = decision)
            }
            cancelConnectionApprovalNotification()
            if (!_isRunning.value) {
                stopSelf(startId)
            }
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
        cancelPendingFriendRequest()
        cancelPendingConnectionApproval()
        cancelFriendRequestNotification()
        cancelConnectionApprovalNotification()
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

        // Sync per-friend inbound secrets so trusted PCs can authenticate with their own unique secret.
        pushInboundFriendGrants(applicationContext, handle)

        // Wire interactive approval callback for `ask_approval` inbound friend connections.
        val approvalCallback = object : PhoneConnectionApprovalCallback {
            override fun onConnectionApproval(
                clientName: String,
                remoteAddr: String,
                securityHint: String,
            ): String {
                return handleIncomingConnectionApproval(
                    generation = generation,
                    clientName = clientName,
                    remoteAddr = remoteAddr,
                    securityHint = securityHint,
                )
            }
        }
        try {
            handle.setConnectionApprovalCallback(approvalCallback)
        } catch (_: LinkageError) {
            // Native library mismatch.
        } catch (_: RuntimeException) {
            // Best-effort connection approval callback wiring.
        }

        // Wire encrypted incoming friend requests so peers can add this phone by Username#12345.
        val friendRequestCallback = object : PhoneFriendRequestCallback {
            override fun onFriendRequest(req: FfiIncomingFriendRequest): FfiFriendRequestDecision {
                return handleIncomingFriendRequest(
                    generation = generation,
                    handle = handle,
                    req = req,
                )
            }
        }
        try {
            handle.setFriendRequestCallback(friendRequestCallback)
        } catch (_: LinkageError) {
            // Native library mismatch.
        } catch (_: RuntimeException) {
            // Best-effort friend request callback wiring.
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

        // Start lightweight UDP :47986 VLXDISC1 discovery responder so PCs can find this phone by Username#12345.
        if (certSha.length == 64) {
            VeloxPrefs.savePhoneHostCertSha256(applicationContext, certSha)
            val hostVeloxId = try {
                deriveVeloxId(certSha)
            } catch (_: LinkageError) {
                ""
            } catch (_: RuntimeException) {
                ""
            }
            if (hostVeloxId.isNotEmpty()) {
                val hostName = VeloxPrefs.sanitizeDisplayText(Build.MODEL, 64) ?: "Velox Android"
                val responder = UdpDiscoveryResponder(
                    context = applicationContext,
                    hostPort = port,
                    hostVeloxId = hostVeloxId,
                    hostName = hostName,
                    certSha256 = certSha,
                    isGenerationActive = { sessionGeneration.get() == generation },
                )
                val attachedResponder = synchronized(sessionLock) {
                    if (sessionGeneration.get() != generation) {
                        false
                    } else {
                        discoveryResponder?.stop()
                        discoveryResponder = responder
                        true
                    }
                }
                if (attachedResponder) {
                    responder.start()
                }
            }
        }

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
        cancelPendingFriendRequest()
        cancelPendingConnectionApproval()
        cancelFriendRequestNotification()
        cancelConnectionApprovalNotification()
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
                discoveryResponder = discoveryResponder,
            )
            hostHandle = null
            screenEncoder = null
            clipboardSync = null
            mediaProjection = null
            discoveryResponder = null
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
        detached.discoveryResponder?.stop()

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
            handle.setConnectionApprovalCallback(null)
        } catch (_: IllegalStateException) {
            // Already stopped or destroyed.
        } catch (_: LinkageError) {
            // Ignore linkage mismatch.
        }
        try {
            handle.setFriendRequestCallback(null)
        } catch (_: IllegalStateException) {
            // Already stopped or destroyed.
        } catch (_: LinkageError) {
            // Ignore linkage mismatch.
        }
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

    private fun handleIncomingConnectionApproval(
        generation: Long,
        clientName: String,
        remoteAddr: String,
        securityHint: String,
    ): String {
        if (sessionGeneration.get() != generation) {
            return "deny"
        }

        val approvalId = connectionApprovalSeq.incrementAndGet()
        val slot = PendingApprovalSlot(approvalId = approvalId)
        val pendingInfo = PendingConnectionApproval(
            approvalId = approvalId,
            clientName = VeloxPrefs.sanitizeDisplayText(clientName, 64) ?: "Dispositivo",
            remoteAddr = VeloxPrefs.sanitizeDisplayText(remoteAddr, 64) ?: "",
            securityHint = VeloxPrefs.sanitizeDisplayText(securityHint, 128) ?: "",
        )

        synchronized(connectionApprovalLock) {
            if (activeApprovalSlot != null) {
                return "deny"
            }
            activeApprovalSlot = slot
            _pendingConnectionApproval.value = pendingInfo
        }

        return try {
            mainHandler.post {
                if (sessionGeneration.get() == generation) {
                    showConnectionApprovalNotification(pendingInfo)
                }
            }

            val responded = try {
                slot.latch.await(CONNECTION_APPROVAL_WAIT_SECONDS, TimeUnit.SECONDS)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                false
            }

            if (sessionGeneration.get() != generation || !responded) {
                "deny"
            } else {
                when (slot.decision) {
                    "allow", "view_only" -> slot.decision
                    else -> "deny"
                }
            }
        } catch (_: RuntimeException) {
            "deny"
        } finally {
            synchronized(connectionApprovalLock) {
                if (activeApprovalSlot === slot) {
                    activeApprovalSlot = null
                }
                if (_pendingConnectionApproval.value?.approvalId == approvalId) {
                    _pendingConnectionApproval.value = null
                }
            }
            mainHandler.post { cancelConnectionApprovalNotification() }
        }
    }

    private fun handleIncomingFriendRequest(
        generation: Long,
        handle: VeloxPhoneHostHandle,
        req: FfiIncomingFriendRequest,
    ): FfiFriendRequestDecision {
        fun reject(reason: String) = FfiFriendRequestDecision(
            accepted = false,
            access = "",
            hostTag = "",
            hostVeloxId = "",
            hostName = "",
            hostOs = "",
            grantedSecret = "",
            rejectReason = reason,
        )

        if (sessionGeneration.get() != generation) {
            return reject("Condivisione telefono non attiva.")
        }

        val requestId = friendRequestSeq.incrementAndGet()
        val slot = PendingDecisionSlot(requestId = requestId)
        val safeTag = VeloxPrefs.sanitizeDisplayText(req.fromTag, 32) ?: req.fromVeloxId
        val safeName = VeloxPrefs.sanitizeDisplayText(req.fromName, 64) ?: safeTag
        val safeOs = VeloxPrefs.sanitizeDisplayText(req.fromOs, 24) ?: "windows"
        val safeRemote = VeloxPrefs.sanitizeDisplayText(req.remoteAddr, 64) ?: ""
        val safeCode = VeloxPrefs.sanitizeDisplayText(req.securityCode, 32) ?: ""
        val pendingInfo = PendingIncomingFriendRequest(
            requestId = requestId,
            fromTag = safeTag,
            fromVeloxId = req.fromVeloxId,
            fromName = safeName,
            fromOs = safeOs,
            remoteAddr = safeRemote,
            securityCode = safeCode,
        )

        synchronized(friendRequestLock) {
            if (activePendingSlot != null) {
                return reject("Un'altra richiesta di amicizia è già in attesa.")
            }
            activePendingSlot = slot
            _pendingFriendRequest.value = pendingInfo
        }

        return try {
            mainHandler.post {
                if (sessionGeneration.get() == generation) {
                    showFriendRequestNotification(pendingInfo)
                }
            }

            val responded = try {
                slot.latch.await(FRIEND_REQUEST_WAIT_SECONDS, TimeUnit.SECONDS)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                false
            }

            if (sessionGeneration.get() != generation) {
                return reject("Condivisione telefono interrotta.")
            }
            if (!responded) {
                return reject("Richiesta scaduta sul telefono.")
            }
            if (!slot.accepted) {
                return reject("Richiesta rifiutata.")
            }

            val hostCert = try {
                handle.certSha256().trim()
            } catch (_: RuntimeException) {
                ""
            }
            if (hostCert.length != 64) {
                return reject("Certificato telefono non disponibile.")
            }
            val hostVeloxId = try {
                deriveVeloxId(hostCert)
            } catch (_: RuntimeException) {
                return reject("Velox ID telefono non disponibile.")
            }
            val hostName = VeloxPrefs.sanitizeDisplayText(Build.MODEL, 64) ?: "Velox Android"
            val hostTag = VeloxPrefs.getOrCreateUserTag(applicationContext, hostCert, hostName)

            // Security [B1]: ALWAYS mint a unique per-friend 80-bit secret; NEVER hand out personalKey or pairingPin.
            val uniqueSecret = try {
                generateFriendSecretFfi()
            } catch (_: FfiException) {
                return reject("Impossibile generare la chiave amico.")
            } catch (_: LinkageError) {
                return reject("Core nativo non disponibile.")
            } catch (_: RuntimeException) {
                return reject("Impossibile generare la chiave amico.")
            }
            val chosenAccess = when (slot.access) {
                "unattended", "view_only", "ask_approval" -> slot.access
                else -> "ask_approval"
            }

            val remoteIp = extractRemoteIpHost(req.remoteAddr)
            val fallbackLanIp = remoteIp?.takeIf { isPrivateLanIpv4(it) }
            val fallbackTsIp = remoteIp?.takeIf { isTailscaleCgnatIpv4(it) }
            val savedSender = SavedFriend(
                veloxId = req.fromVeloxId,
                name = safeName,
                certSha256 = req.fromCertSha256,
                friendSecret = req.proposedSecret,
                access = "ask_approval",
                os = safeOs,
                port = req.fromPort.toInt().takeIf { it in 1..65_535 } ?: DEFAULT_PORT_FALLBACK,
                lanIp = req.fromLanIp?.trim()?.takeIf { it.isNotEmpty() } ?: fallbackLanIp,
                publicEndpoint = null,
                tailscaleIp = req.fromTailscaleIp?.trim()?.takeIf { it.isNotEmpty() } ?: fallbackTsIp,
                signalingServer = VeloxPrefs.getSignalingServer(applicationContext).takeIf { it.isNotBlank() },
                userTag = safeTag,
            )
            VeloxPrefs.upsertSavedFriend(applicationContext, savedSender)
            VeloxPrefs.saveInboundFriendSecret(
                applicationContext,
                InboundFriendSecret(
                    veloxId = req.fromVeloxId,
                    userTag = safeTag,
                    name = safeName,
                    secret = uniqueSecret,
                    access = chosenAccess,
                ),
            )
            pushInboundFriendGrants(applicationContext, handle)
            _friendsUpdatedVersion.value = _friendsUpdatedVersion.value + 1L

            FfiFriendRequestDecision(
                accepted = true,
                access = chosenAccess,
                hostTag = hostTag,
                hostVeloxId = hostVeloxId,
                hostName = hostName,
                hostOs = "android",
                grantedSecret = uniqueSecret,
                rejectReason = "",
            )
        } catch (_: LinkageError) {
            reject("Core nativo non disponibile.")
        } catch (_: RuntimeException) {
            reject("Errore interno durante la richiesta.")
        } finally {
            synchronized(friendRequestLock) {
                if (activePendingSlot === slot) {
                    activePendingSlot = null
                }
                if (_pendingFriendRequest.value?.requestId == requestId) {
                    _pendingFriendRequest.value = null
                }
            }
            mainHandler.post { cancelFriendRequestNotification() }
        }
    }

    private fun showConnectionApprovalNotification(req: PendingConnectionApproval) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            FRIEND_REQUEST_CHANNEL_ID,
            "Richieste Velox",
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = "Notifiche per richieste di amicizia e approvazione connessioni in arrivo."
        }
        manager.createNotificationChannel(channel)

        val openAppIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openPending = PendingIntent.getActivity(
            this,
            REQUEST_CODE_OPEN_CONN_APPROVAL,
            openAppIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val allowIntent = Intent(this, VeloxScreenHostService::class.java).apply {
            action = ACTION_APPROVE_CONNECTION
            putExtra(EXTRA_CONNECTION_APPROVAL_ID, req.approvalId)
        }
        val allowPending = PendingIntent.getService(
            this,
            REQUEST_CODE_ALLOW_CONN,
            allowIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val viewOnlyIntent = Intent(this, VeloxScreenHostService::class.java).apply {
            action = ACTION_APPROVE_CONNECTION_VIEW_ONLY
            putExtra(EXTRA_CONNECTION_APPROVAL_ID, req.approvalId)
        }
        val viewOnlyPending = PendingIntent.getService(
            this,
            REQUEST_CODE_VIEW_ONLY_CONN,
            viewOnlyIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val denyIntent = Intent(this, VeloxScreenHostService::class.java).apply {
            action = ACTION_DENY_CONNECTION
            putExtra(EXTRA_CONNECTION_APPROVAL_ID, req.approvalId)
        }
        val denyPending = PendingIntent.getService(
            this,
            REQUEST_CODE_DENY_CONN,
            denyIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val bodyText = buildString {
            append(req.remoteAddr.ifBlank { "Connessione in arrivo" })
            if (req.securityHint.isNotBlank()) {
                append(" · ")
                append(req.securityHint)
            }
        }

        val notification = NotificationCompat.Builder(this, FRIEND_REQUEST_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle("Connessione da ${req.clientName}")
            .setContentText(bodyText)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_SOCIAL)
            .setAutoCancel(true)
            .setContentIntent(openPending)
            .addAction(0, "Accetta", allowPending)
            .addAction(0, "Solo vista", viewOnlyPending)
            .addAction(0, "Rifiuta", denyPending)
            .build()

        try {
            manager.notify(NOTIFICATION_ID_CONNECTION_APPROVAL, notification)
        } catch (_: SecurityException) {
            // Notification permission revoked concurrently.
        }
    }

    private fun cancelConnectionApprovalNotification() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        try {
            manager.cancel(NOTIFICATION_ID_CONNECTION_APPROVAL)
        } catch (_: RuntimeException) {
            // Best-effort cancel.
        }
    }

    private fun showFriendRequestNotification(req: PendingIncomingFriendRequest) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            FRIEND_REQUEST_CHANNEL_ID,
            "Richieste di amicizia Velox",
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = "Notifiche per richieste di amicizia in arrivo in modalità Condividi Telefono."
        }
        manager.createNotificationChannel(channel)

        val openAppIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openPending = PendingIntent.getActivity(
            this,
            REQUEST_CODE_OPEN_FRIEND_REQ,
            openAppIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val acceptIntent = Intent(this, VeloxScreenHostService::class.java).apply {
            action = ACTION_ACCEPT_FRIEND_REQUEST
            putExtra(EXTRA_FRIEND_REQUEST_ID, req.requestId)
        }
        val acceptPending = PendingIntent.getService(
            this,
            REQUEST_CODE_ACCEPT_FRIEND_REQ,
            acceptIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val rejectIntent = Intent(this, VeloxScreenHostService::class.java).apply {
            action = ACTION_REJECT_FRIEND_REQUEST
            putExtra(EXTRA_FRIEND_REQUEST_ID, req.requestId)
        }
        val rejectPending = PendingIntent.getService(
            this,
            REQUEST_CODE_REJECT_FRIEND_REQ,
            rejectIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val notification = NotificationCompat.Builder(this, FRIEND_REQUEST_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle("Richiesta di amicizia: ${req.fromTag}")
            .setContentText("${req.fromName} · Codice verifica ${req.securityCode}")
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_SOCIAL)
            .setAutoCancel(true)
            .setContentIntent(openPending)
            .addAction(0, "Accetta", acceptPending)
            .addAction(0, "Rifiuta", rejectPending)
            .build()

        try {
            manager.notify(NOTIFICATION_ID_FRIEND_REQUEST, notification)
        } catch (_: SecurityException) {
            // Notification permission revoked concurrently.
        }
    }

    private fun cancelFriendRequestNotification() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        try {
            manager.cancel(NOTIFICATION_ID_FRIEND_REQUEST)
        } catch (_: RuntimeException) {
            // Best-effort cancel.
        }
    }

    private fun extractRemoteIpHost(remoteAddr: String): String? {
        val trimmed = remoteAddr.trim()
        if (trimmed.isEmpty()) return null
        if (trimmed.startsWith('[')) {
            val close = trimmed.indexOf(']')
            return if (close > 1) trimmed.substring(1, close).trim().takeIf { it.isNotEmpty() } else null
        }
        val colonIdx = trimmed.lastIndexOf(':')
        return if (colonIdx > 0 && trimmed.indexOf(':') == colonIdx) {
            trimmed.substring(0, colonIdx).trim().takeIf { it.isNotEmpty() }
        } else {
            trimmed
        }
    }

    private fun parseIpv4Octets(ip: String): IntArray? {
        val parts = ip.split('.')
        if (parts.size != 4) return null
        val out = IntArray(4)
        for (i in 0 until 4) {
            val v = parts[i].toIntOrNull() ?: return null
            if (v !in 0..255) return null
            out[i] = v
        }
        return out
    }

    private fun isPrivateLanIpv4(ip: String): Boolean {
        val o = parseIpv4Octets(ip) ?: return false
        return o[0] == 10 || (o[0] == 172 && o[1] in 16..31) || (o[0] == 192 && o[1] == 168)
    }

    private fun isTailscaleCgnatIpv4(ip: String): Boolean {
        val o = parseIpv4Octets(ip) ?: return false
        return o[0] == 100 && o[1] in 64..127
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

    private class PendingDecisionSlot(
        val requestId: Long,
        val latch: CountDownLatch = CountDownLatch(1),
        @Volatile var accepted: Boolean = false,
        @Volatile var access: String = "ask_approval",
    )

    private class PendingApprovalSlot(
        val approvalId: Long,
        val latch: CountDownLatch = CountDownLatch(1),
        @Volatile var decision: String = "deny",
    )

    /**
     * Lightweight best-effort UDP `:47986` (`VLXDISC1`) discovery responder active only while
     * Phone Host streaming is running so Windows/desktop peers can discover this phone by
     * `Username#12345` over private LAN and Tailscale CGNAT.
     */
    private class UdpDiscoveryResponder(
        private val context: Context,
        private val hostPort: Int,
        private val hostVeloxId: String,
        private val hostName: String,
        private val certSha256: String,
        private val isGenerationActive: () -> Boolean,
    ) {
        private val running = AtomicBoolean(false)
        @Volatile
        private var socket: DatagramSocket? = null
        private var workerThread: Thread? = null

        fun start() {
            if (!running.compareAndSet(false, true)) return
            val sock = try {
                DatagramSocket(null).apply {
                    reuseAddress = true
                    bind(InetSocketAddress(InetAddress.getByName("0.0.0.0"), DISCOVERY_UDP_PORT))
                }
            } catch (_: SocketException) {
                running.set(false)
                return
            } catch (_: SecurityException) {
                running.set(false)
                return
            } catch (_: IllegalArgumentException) {
                running.set(false)
                return
            }
            socket = sock

            val thread = Thread(
                {
                    runLoop(sock)
                },
                "velox-phone-udp-discovery",
            ).apply {
                isDaemon = true
            }
            workerThread = thread
            thread.start()
        }

        fun stop() {
            running.set(false)
            val s = socket
            socket = null
            if (s != null) {
                try {
                    s.close()
                } catch (_: RuntimeException) {
                    // Best-effort close.
                }
            }
            workerThread?.interrupt()
            workerThread = null
        }

        private fun runLoop(sock: DatagramSocket) {
            val rxBuf = ByteArray(256)
            val packet = DatagramPacket(rxBuf, rxBuf.size)
            val lastReplyMsByIp = HashMap<String, Long>()
            var cachedIps: List<String> = emptyList()
            var cachedIpsAtMs = 0L

            try {
                while (running.get() && isGenerationActive() && !sock.isClosed) {
                    packet.setData(rxBuf, 0, rxBuf.size)
                    try {
                        sock.receive(packet)
                    } catch (_: IOException) {
                        break
                    } catch (_: SecurityException) {
                        break
                    }

                    if (!running.get() || !isGenerationActive()) break
                    if (packet.length != DISCOVERY_MAGIC_BYTES.size) continue
                    if (!matchesMagic(packet.data, packet.offset)) continue

                    val senderIp = extractIpv4FromInetAddress(packet.address) ?: continue
                    if (!isAllowedDiscoverySourceIpv4(senderIp)) continue

                    val nowMs = SystemClock.elapsedRealtime()
                    val prevReply = lastReplyMsByIp[senderIp]
                    if (prevReply != null && nowMs - prevReply < DISCOVERY_RATE_LIMIT_MS) {
                        continue
                    }
                    if (lastReplyMsByIp.size >= MAX_DISCOVERY_RATE_TRACKED_IPS && senderIp !in lastReplyMsByIp) {
                        lastReplyMsByIp.entries.removeAll { (_, ts) -> nowMs - ts > 10_000L }
                        if (lastReplyMsByIp.size >= MAX_DISCOVERY_RATE_TRACKED_IPS) {
                            lastReplyMsByIp.clear()
                        }
                    }
                    lastReplyMsByIp[senderIp] = nowMs

                    if (cachedIps.isEmpty() || nowMs - cachedIpsAtMs > DISCOVERY_IP_CACHE_TTL_MS) {
                        cachedIps = NetworkAddressProbe.discoverLocalIpv4Addresses()
                        cachedIpsAtMs = nowMs
                    }

                    val tsIp = cachedIps.firstOrNull { isTailscaleCgnatIpv4Static(it) }
                    val lanIp = cachedIps.firstOrNull { isPrivateLanIpv4Static(it) }
                    val primaryIp = tsIp ?: lanIp ?: cachedIps.firstOrNull()
                    val userTag = VeloxPrefs.getSavedUserTag(context)
                        ?: VeloxPrefs.getOrCreateUserTag(context, certSha256, hostName)

                    val hostJson = JSONObject()
                        .put("name", hostName)
                        .put("os", "android")
                        .put("port", hostPort)
                        .put("online", true)
                        .put("velox", true)
                        .put("velox_id", hostVeloxId)
                        .put("user_tag", userTag)
                    if (primaryIp != null) {
                        hostJson.put("ip", primaryIp)
                    }
                    if (lanIp != null) {
                        hostJson.put("lan_ip", lanIp)
                    }
                    val rootJson = JSONObject()
                        .put("v", 1)
                        .put("host", hostJson)
                        .put("peers", JSONArray())

                    val payload = rootJson.toString().toByteArray(Charsets.UTF_8)
                    val replyPacket = DatagramPacket(payload, payload.size, packet.address, packet.port)
                    try {
                        sock.send(replyPacket)
                    } catch (_: IOException) {
                        // Best-effort UDP reply.
                    } catch (_: SecurityException) {
                        // Best-effort UDP reply.
                    }
                }
            } finally {
                try {
                    if (!sock.isClosed) sock.close()
                } catch (_: RuntimeException) {
                    // Ignore close error.
                }
            }
        }

        private fun matchesMagic(data: ByteArray, offset: Int): Boolean {
            if (offset < 0 || offset + DISCOVERY_MAGIC_BYTES.size > data.size) return false
            for (i in DISCOVERY_MAGIC_BYTES.indices) {
                if (data[offset + i] != DISCOVERY_MAGIC_BYTES[i]) return false
            }
            return true
        }

        private fun extractIpv4FromInetAddress(addr: InetAddress?): String? =
            when (addr) {
                is Inet4Address -> {
                    val b = addr.address
                    if (b.size == 4) {
                        "${b[0].toInt() and 0xFF}.${b[1].toInt() and 0xFF}.${b[2].toInt() and 0xFF}.${b[3].toInt() and 0xFF}"
                    } else {
                        null
                    }
                }

                is Inet6Address -> {
                    val b = addr.address
                    if (b.size == 16 &&
                        b[0] == 0.toByte() && b[1] == 0.toByte() && b[2] == 0.toByte() && b[3] == 0.toByte() &&
                        b[4] == 0.toByte() && b[5] == 0.toByte() && b[6] == 0.toByte() && b[7] == 0.toByte() &&
                        b[8] == 0.toByte() && b[9] == 0.toByte() &&
                        (b[10].toInt() and 0xFF) == 0xFF && (b[11].toInt() and 0xFF) == 0xFF
                    ) {
                        "${b[12].toInt() and 0xFF}.${b[13].toInt() and 0xFF}.${b[14].toInt() and 0xFF}.${b[15].toInt() and 0xFF}"
                    } else {
                        null
                    }
                }

                else -> null
            }

        private fun isAllowedDiscoverySourceIpv4(ip: String): Boolean {
            val parts = ip.split('.')
            if (parts.size != 4) return false
            val b0 = parts[0].toIntOrNull() ?: return false
            val b1 = parts[1].toIntOrNull() ?: return false
            return b0 == 127 ||
                b0 == 10 ||
                (b0 == 172 && b1 in 16..31) ||
                (b0 == 192 && b1 == 168) ||
                (b0 == 100 && b1 in 64..127)
        }

        private fun isPrivateLanIpv4Static(ip: String): Boolean {
            val parts = ip.split('.')
            if (parts.size != 4) return false
            val b0 = parts[0].toIntOrNull() ?: return false
            val b1 = parts[1].toIntOrNull() ?: return false
            return b0 == 10 || (b0 == 172 && b1 in 16..31) || (b0 == 192 && b1 == 168)
        }

        private fun isTailscaleCgnatIpv4Static(ip: String): Boolean {
            val parts = ip.split('.')
            if (parts.size != 4) return false
            val b0 = parts[0].toIntOrNull() ?: return false
            val b1 = parts[1].toIntOrNull() ?: return false
            return b0 == 100 && b1 in 64..127
        }
    }

    companion object {
        const val ACTION_START = "com.velox.remote.host.action.START_SCREEN_HOST"
        const val ACTION_STOP = "com.velox.remote.host.action.STOP_SCREEN_HOST"
        const val ACTION_ACCEPT_FRIEND_REQUEST = "com.velox.remote.host.action.ACCEPT_FRIEND_REQUEST"
        const val ACTION_REJECT_FRIEND_REQUEST = "com.velox.remote.host.action.REJECT_FRIEND_REQUEST"
        const val ACTION_APPROVE_CONNECTION = "com.velox.remote.host.action.APPROVE_CONNECTION"
        const val ACTION_APPROVE_CONNECTION_VIEW_ONLY = "com.velox.remote.host.action.APPROVE_CONNECTION_VIEW_ONLY"
        const val ACTION_DENY_CONNECTION = "com.velox.remote.host.action.DENY_CONNECTION"
        const val EXTRA_RESULT_CODE = "com.velox.remote.host.extra.RESULT_CODE"
        const val EXTRA_RESULT_DATA = "com.velox.remote.host.extra.RESULT_DATA"
        const val EXTRA_FRIEND_REQUEST_ID = "com.velox.remote.host.extra.FRIEND_REQUEST_ID"
        const val EXTRA_CONNECTION_APPROVAL_ID = "com.velox.remote.host.extra.CONNECTION_APPROVAL_ID"

        const val NOTIFICATION_CHANNEL_ID = "velox_screen_host"
        const val FRIEND_REQUEST_CHANNEL_ID = "velox_friend_requests"
        private const val NOTIFICATION_ID = 47_985
        private const val NOTIFICATION_ID_FRIEND_REQUEST = 47_986
        private const val NOTIFICATION_ID_CONNECTION_APPROVAL = 47_987
        private const val REQUEST_CODE_OPEN_APP = 1001
        private const val REQUEST_CODE_STOP_HOST = 1002
        private const val REQUEST_CODE_OPEN_FRIEND_REQ = 1003
        private const val REQUEST_CODE_ACCEPT_FRIEND_REQ = 1004
        private const val REQUEST_CODE_REJECT_FRIEND_REQ = 1005
        private const val REQUEST_CODE_OPEN_CONN_APPROVAL = 1006
        private const val REQUEST_CODE_ALLOW_CONN = 1007
        private const val REQUEST_CODE_VIEW_ONLY_CONN = 1008
        private const val REQUEST_CODE_DENY_CONN = 1009
        private const val FRIEND_REQUEST_WAIT_SECONDS = 45L
        private const val CONNECTION_APPROVAL_WAIT_SECONDS = 30L
        private const val DISCOVERY_UDP_PORT = 47_986
        private const val DISCOVERY_RATE_LIMIT_MS = 50L
        private const val DISCOVERY_IP_CACHE_TTL_MS = 5_000L
        private const val MAX_DISCOVERY_RATE_TRACKED_IPS = 128
        private val DISCOVERY_MAGIC_BYTES: ByteArray = "VLXDISC1".toByteArray(Charsets.US_ASCII)
        private const val DEFAULT_PORT_FALLBACK = 47_984
        private const val IDENTITY_DIR_NAME = VeloxPrefs.PHONE_HOST_IDENTITY_DIR_NAME

        private val friendRequestLock = Any()
        private val friendRequestSeq = AtomicLong(0L)
        private var activePendingSlot: PendingDecisionSlot? = null

        private val connectionApprovalLock = Any()
        private val connectionApprovalSeq = AtomicLong(0L)
        private var activeApprovalSlot: PendingApprovalSlot? = null

        private val _pendingFriendRequest = MutableStateFlow<PendingIncomingFriendRequest?>(null)
        val pendingFriendRequest: StateFlow<PendingIncomingFriendRequest?> = _pendingFriendRequest.asStateFlow()

        private val _pendingConnectionApproval = MutableStateFlow<PendingConnectionApproval?>(null)
        val pendingConnectionApproval: StateFlow<PendingConnectionApproval?> = _pendingConnectionApproval.asStateFlow()

        private val _friendsUpdatedVersion = MutableStateFlow(0L)
        val friendsUpdatedVersion: StateFlow<Long> = _friendsUpdatedVersion.asStateFlow()

        fun respondToFriendRequest(
            requestId: Long,
            accepted: Boolean,
            access: String = "ask_approval",
        ) {
            synchronized(friendRequestLock) {
                val slot = activePendingSlot
                if (slot != null && slot.requestId == requestId) {
                    slot.accepted = accepted
                    slot.access = access
                    slot.latch.countDown()
                }
                if (_pendingFriendRequest.value?.requestId == requestId) {
                    _pendingFriendRequest.value = null
                }
            }
        }

        fun respondToConnectionApproval(
            approvalId: Long,
            decision: String,
        ) {
            val normalized = when (decision) {
                "allow", "view_only" -> decision
                else -> "deny"
            }
            synchronized(connectionApprovalLock) {
                val slot = activeApprovalSlot
                if (slot != null && slot.approvalId == approvalId) {
                    slot.decision = normalized
                    slot.latch.countDown()
                }
                if (_pendingConnectionApproval.value?.approvalId == approvalId) {
                    _pendingConnectionApproval.value = null
                }
            }
        }

        private fun cancelPendingFriendRequest() {
            synchronized(friendRequestLock) {
                val slot = activePendingSlot
                if (slot != null) {
                    slot.accepted = false
                    slot.latch.countDown()
                    activePendingSlot = null
                }
                _pendingFriendRequest.value = null
            }
        }

        private fun cancelPendingConnectionApproval() {
            synchronized(connectionApprovalLock) {
                val slot = activeApprovalSlot
                if (slot != null) {
                    slot.decision = "deny"
                    slot.latch.countDown()
                    activeApprovalSlot = null
                }
                _pendingConnectionApproval.value = null
            }
        }

        /**
         * Pushes the current per-friend inbound secret grants from [VeloxPrefs] to any live Phone Host
         * handle so newly added or revoked friends take effect immediately.
         */
        fun syncInboundFriendGrants(context: Context) {
            val handle = activeHostHandle ?: return
            pushInboundFriendGrants(context.applicationContext ?: context, handle)
        }

        private fun pushInboundFriendGrants(context: Context, handle: VeloxPhoneHostHandle) {
            val grants = VeloxPrefs.getInboundFriendSecrets(context).map { item ->
                FfiInboundFriendGrant(
                    veloxId = item.veloxId,
                    name = item.name,
                    secret = item.secret,
                    access = item.access,
                )
            }
            try {
                handle.setInboundFriendGrants(grants)
            } catch (_: LinkageError) {
                // Ignore if native library unavailable.
            } catch (_: RuntimeException) {
                // Ignore if handle closed concurrently.
            }
        }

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
