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
import com.velox.remote.ffi.normalizeAccessCodeFfi
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.coroutineContext
import kotlin.math.hypot
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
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
        val discoveryResponder: VeloxUdpDiscoveryResponder?,
        val cloudJob: Job?,
    )

    private var hostHandle: VeloxPhoneHostHandle? = null
    private var screenEncoder: ScreenEncoder? = null
    private var clipboardSync: ClipboardSync? = null
    private var mediaProjection: MediaProjection? = null
    private var discoveryResponder: VeloxUdpDiscoveryResponder? = null
    private var cloudSignalingJob: Job? = null

    override fun onCreate() {
        super.onCreate()
        I18n.init(this)
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        I18n.init(this)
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
            contentText = tr("Condivisione schermo in corso. Tocca per aprire Velox."),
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
                    errorMessage = tr("Impossibile avviare il servizio in primo piano di condivisione schermo."),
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
            stopHostSession(errorMessage = tr("Autorizzazione di cattura schermo rifiutata da Android."))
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
        _isRunning.value = false
        cancelPendingFriendRequest()
        cancelPendingConnectionApproval()
        cancelFriendRequestNotification()
        cancelConnectionApprovalNotification()
        detachAndTeardownAsync()
        serviceScope.cancel()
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
        // Synchronously release UDP :47984 & :47986 from the foreground Friend Inbox before binding
        // the full Phone Host QUIC server so handoff is deterministic with zero EADDRINUSE.
        AndroidFriendInbox.suspendForScreenHost()
        if (sessionGeneration.get() != generation) {
            if (!_isRunning.value) {
                AndroidFriendInbox.resumeAfterScreenHost(applicationContext)
            }
            return
        }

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
                val label = rootName.ifBlank { tr("file") }
                val countLabel = if (count == 1) tr("1 file") else trf("%d file", count)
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
                        updateNotificationText("${portPrefix}${trf("Ricevuto %s (%s)", label, countLabel)}")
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
            stopHostSession(errorMessage = trf("Core nativo non disponibile: %s", e.message ?: "LinkageError"))
            return
        } catch (e: RuntimeException) {
            stopHostSession(errorMessage = e.message ?: tr("Impossibile avviare il Phone Host QUIC."))
            return
        }

        if (sessionGeneration.get() != generation) {
            closeHandleSafely(handle)
            if (!_isRunning.value) {
                AndroidFriendInbox.resumeAfterScreenHost(applicationContext)
            }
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
            stopHostSession(errorMessage = trf("Errore codificatore schermo: %s", e.message ?: "IOException"))
            false
        } catch (e: IllegalStateException) {
            closeHandleSafely(handle)
            stopHostSession(
                errorMessage = trf("Codificatore schermo non disponibile: %s", e.message ?: "IllegalStateException"),
            )
            false
        } catch (e: SecurityException) {
            closeHandleSafely(handle)
            stopHostSession(errorMessage = tr("Permesso di cattura schermo revocato."))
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
                activeAppContext = applicationContext
                clipSync.start()
                true
            }
        }

        if (!attached) {
            encoder.stop()
            closeHandleSafely(handle)
            if (!_isRunning.value) {
                AndroidFriendInbox.resumeAfterScreenHost(applicationContext)
            }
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
                val responder = VeloxUdpDiscoveryResponder(
                    context = applicationContext,
                    hostPort = port,
                    hostVeloxId = hostVeloxId,
                    hostName = hostName,
                    certSha256 = certSha,
                    isStillActive = { sessionGeneration.get() == generation },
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

                if (VeloxPrefs.isCloudSignalingEnabled(applicationContext)) {
                    val launchedCloudJob = serviceScope.launch {
                        runPhoneHostCloudSignalingLoop(
                            generation = generation,
                            handle = handle,
                            hostPort = port,
                            certSha256 = certSha,
                            hostVeloxId = hostVeloxId.uppercase(Locale.US),
                            pairingPin = pin,
                        )
                    }
                    val attachedCloudJob = synchronized(sessionLock) {
                        if (sessionGeneration.get() != generation) {
                            false
                        } else {
                            cloudSignalingJob?.cancel()
                            cloudSignalingJob = launchedCloudJob
                            true
                        }
                    }
                    if (!attachedCloudJob) {
                        launchedCloudJob.cancel()
                    }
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
        _isRunning.value = false
        cancelPendingFriendRequest()
        cancelPendingConnectionApproval()
        cancelFriendRequestNotification()
        cancelConnectionApprovalNotification()
        detachAndTeardownAsync()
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
                cloudJob = cloudSignalingJob,
            )
            hostHandle = null
            screenEncoder = null
            clipboardSync = null
            mediaProjection = null
            discoveryResponder = null
            cloudSignalingJob = null
            if (activeHostHandle === captured.handle) {
                activeHostHandle = null
                cachedLiveStunEndpoint = null
                cachedLiveStunAtMs = 0L
            }
            if (activeClipboardSync === captured.clipboard) {
                activeClipboardSync = null
            }
            captured
        }

        touchInjector.reset()
        detached.cloudJob?.cancel()
        detached.clipboard?.stop()
        detached.discoveryResponder?.stop()

        val appCtx = applicationContext
        if (detached.encoder != null || detached.projection != null || detached.handle != null) {
            teardownScope.launch {
                try {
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
                } finally {
                    if (!_isRunning.value) {
                        AndroidFriendInbox.resumeAfterScreenHost(appCtx)
                    }
                }
            }
        } else if (!_isRunning.value) {
            AndroidFriendInbox.resumeAfterScreenHost(appCtx)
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
            clientName = VeloxPrefs.sanitizeDisplayText(clientName, 64) ?: tr("Dispositivo"),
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
        val hostCert = try {
            handle.certSha256().trim()
        } catch (_: RuntimeException) {
            ""
        }
        return AndroidFriendInbox.handleIncomingFriendRequest(
            context = applicationContext,
            hostCertSha256 = hostCert,
            req = req,
            isStillActive = { sessionGeneration.get() == generation },
            onFriendSaved = { pushInboundFriendGrants(applicationContext, handle) },
            showNotification = { pendingInfo ->
                mainHandler.post {
                    if (sessionGeneration.get() == generation) {
                        showFriendRequestNotification(pendingInfo)
                    }
                }
            },
            cancelNotification = {
                mainHandler.post { cancelFriendRequestNotification() }
            },
        )
    }

    private fun showConnectionApprovalNotification(req: PendingConnectionApproval) {
        I18n.init(this)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            FRIEND_REQUEST_CHANNEL_ID,
            tr("Richieste Velox"),
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = tr("Notifiche per richieste di amicizia e approvazione connessioni in arrivo.")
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
            append(req.remoteAddr.ifBlank { tr("Connessione in arrivo") })
            if (req.securityHint.isNotBlank()) {
                append(" · ")
                append(req.securityHint)
            }
        }

        val notification = NotificationCompat.Builder(this, FRIEND_REQUEST_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle(trf("Connessione da %s", req.clientName))
            .setContentText(bodyText)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_SOCIAL)
            .setAutoCancel(true)
            .setContentIntent(openPending)
            .addAction(0, tr("Accetta"), allowPending)
            .addAction(0, tr("Solo vista"), viewOnlyPending)
            .addAction(0, tr("Rifiuta"), denyPending)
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
        I18n.init(this)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            FRIEND_REQUEST_CHANNEL_ID,
            tr("Richieste di amicizia Velox"),
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = tr("Notifiche per richieste di amicizia in arrivo in modalità Condividi Telefono.")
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
            .setContentTitle(trf("Richiesta di amicizia: %s", req.fromTag))
            .setContentText(trf("%s · Codice verifica %s", req.fromName, req.securityCode))
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_SOCIAL)
            .setAutoCancel(true)
            .setContentIntent(openPending)
            .addAction(0, tr("Accetta"), acceptPending)
            .addAction(0, tr("Rifiuta"), rejectPending)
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
        I18n.init(this)
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            NOTIFICATION_CHANNEL_ID,
            tr("Velox Phone Host"),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = tr("Notifica attiva mentre questo telefono condivide lo schermo in modalità Velox Phone Host.")
            setShowBadge(false)
        }
        manager.createNotificationChannel(channel)
    }

    private fun buildOngoingNotification(contentText: String): Notification {
        I18n.init(this)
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
            .setContentTitle(tr("Velox Phone Host attivo"))
            .setContentText(contentText)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setContentIntent(openAppPendingIntent)
            .addAction(
                0,
                tr("Interrompi"),
                stopPendingIntent,
            )
            .build()
    }

    private suspend fun runPhoneHostCloudSignalingLoop(
        generation: Long,
        handle: VeloxPhoneHostHandle,
        hostPort: Int,
        certSha256: String,
        hostVeloxId: String,
        pairingPin: String,
    ) {
        val appCtx = applicationContext
        val inboxKeypair = try {
            VeloxPrefs.getOrCreateInboxKeypair(appCtx)
        } catch (_: FfiException) {
            return
        } catch (_: LinkageError) {
            return
        } catch (_: RuntimeException) {
            return
        }
        val ownerToken = VeloxPrefs.getOrCreateCloudOwnerToken(appCtx)
        val notifiedReqIds = HashSet<String>()

        suspend fun registerAndPublishCode(refreshStun: Boolean) {
            if (sessionGeneration.get() != generation || !_isRunning.value) return
            if (!VeloxPrefs.isCloudSignalingEnabled(appCtx)) return
            val baseUrl = VeloxPrefs.getCloudSignalingUrl(appCtx)
            val hostName = VeloxPrefs.getDeviceName(appCtx)
            val userTag = VeloxPrefs.getOrCreateUserTag(appCtx, certSha256, hostName)

            CloudSignalingClient.register(
                baseUrl = baseUrl,
                veloxId = hostVeloxId,
                userTag = userTag,
                displayName = hostName,
                certSha256 = certSha256,
                inboxPubkey = inboxKeypair.publicKeyB64,
                ownerToken = ownerToken,
                accepting = true,
                os = "android",
            )

            val localIps = NetworkAddressProbe.discoverLocalIpv4Addresses()
            val lanIp = localIps.firstOrNull { isPrivateLanIpv4(it) }
            val tsIp = localIps.firstOrNull { isTailscaleCgnatIpv4(it) }
            val pubAddr = if (refreshStun || cachedLiveStunEndpoint.isNullOrBlank()) {
                val discovered = try {
                    handle.discoverLiveStunEndpoint(STUN_DISCOVERY_TIMEOUT_MS)
                        ?.trim()
                        ?.takeIf { it.isNotEmpty() }
                } catch (_: RuntimeException) {
                    null
                }
                if (discovered != null) {
                    cachedLiveStunEndpoint = discovered
                    cachedLiveStunAtMs = SystemClock.elapsedRealtime()
                }
                discovered ?: cachedLiveStunEndpoint
            } else {
                cachedLiveStunEndpoint
            }

            if (pairingPin.isNotBlank()) {
                CloudSignalingClient.publishConnectCode(
                    baseUrl = baseUrl,
                    veloxId = hostVeloxId,
                    ownerToken = ownerToken,
                    userTag = userTag,
                    hostName = hostName,
                    hostOs = "android",
                    certSha256 = certSha256,
                    lanIp = lanIp,
                    tailscaleIp = tsIp,
                    pubAddr = pubAddr,
                    port = hostPort,
                    pin = pairingPin,
                )
            }
        }

        registerAndPublishCode(refreshStun = true)
        var lastRegisterMs = SystemClock.elapsedRealtime()
        var lastCodePublishMs = lastRegisterMs

        while (coroutineContext.isActive && sessionGeneration.get() == generation && _isRunning.value) {
            delay(CLOUD_INBOX_POLL_INTERVAL_MS)
            if (sessionGeneration.get() != generation || !_isRunning.value) break
            if (!VeloxPrefs.isCloudSignalingEnabled(appCtx)) continue

            val baseUrl = VeloxPrefs.getCloudSignalingUrl(appCtx)
            val nowMs = SystemClock.elapsedRealtime()

            val poll = CloudSignalingClient.pollInbox(
                baseUrl = baseUrl,
                veloxId = hostVeloxId,
                ownerToken = ownerToken,
                myCertSha256 = certSha256,
                myInboxPrivkeyB64 = inboxKeypair.privateKeyB64,
                context = appCtx,
            )

            if (poll != null) {
                if (poll.needsReregister) {
                    registerAndPublishCode(refreshStun = true)
                    lastRegisterMs = SystemClock.elapsedRealtime()
                    lastCodePublishMs = lastRegisterMs
                    continue
                }

                for (punch in poll.punches) {
                    handleIncomingCloudPunch(
                        fromVeloxId = punch.fromVeloxId,
                        punchId = punch.punchId,
                        encryptedPayload = punch.encryptedPayload,
                        context = appCtx,
                    )
                }

                if (poll.wolRequests.isNotEmpty()) {
                    AndroidFriendInbox.handleIncomingCloudWolRequests(
                        context = appCtx,
                        myVeloxId = hostVeloxId,
                        wolRequests = poll.wolRequests,
                    )
                }

                if (poll.friendRequests.isNotEmpty()) {
                    val handledIds = VeloxPrefs.getHandledCloudFriendRequestIds(appCtx)
                    val existing = VeloxPrefs.getPendingCloudFriendRequests(appCtx)
                    val existingIds = existing.map { it.requestId.lowercase(Locale.US) }.toSet()
                    var changed = false
                    val merged = ArrayList(existing)
                    for (req in poll.friendRequests) {
                        val key = req.requestId.lowercase(Locale.US)
                        if (key in handledIds) continue
                        if (key !in existingIds) {
                            merged.add(0, req)
                            changed = true
                            if (notifiedReqIds.add(key)) {
                                CloudSignalingClient.notifyIncomingFriendRequest(
                                    context = appCtx,
                                    fromName = req.fromName,
                                    fromTag = req.fromTag,
                                    securityCode = req.securityCode,
                                )
                            }
                        }
                    }
                    if (changed) {
                        VeloxPrefs.savePendingCloudFriendRequests(appCtx, merged)
                    }
                }
            }

            if (nowMs - lastCodePublishMs >= CLOUD_CONNECT_CODE_REFRESH_MS) {
                registerAndPublishCode(refreshStun = true)
                lastRegisterMs = SystemClock.elapsedRealtime()
                lastCodePublishMs = lastRegisterMs
            } else if (nowMs - lastRegisterMs >= CLOUD_HEARTBEAT_INTERVAL_MS) {
                val hostName = VeloxPrefs.getDeviceName(appCtx)
                val userTag = VeloxPrefs.getOrCreateUserTag(appCtx, certSha256, hostName)
                CloudSignalingClient.register(
                    baseUrl = baseUrl,
                    veloxId = hostVeloxId,
                    userTag = userTag,
                    displayName = hostName,
                    certSha256 = certSha256,
                    inboxPubkey = inboxKeypair.publicKeyB64,
                    ownerToken = ownerToken,
                    accepting = true,
                    os = "android",
                )
                lastRegisterMs = SystemClock.elapsedRealtime()
            }
        }
    }

    private fun formatFfiError(e: FfiException): String {
        val raw = (e as Throwable).message?.trim().orEmpty()
        return raw.removePrefix("detail=").removePrefix("message=").ifBlank { tr("Errore FFI del Phone Host") }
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

    private class PendingApprovalSlot(
        val approvalId: Long,
        val latch: CountDownLatch = CountDownLatch(1),
        @Volatile var decision: String = "deny",
    )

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
        private const val CONNECTION_APPROVAL_WAIT_SECONDS = 30L
        private const val DEFAULT_PORT_FALLBACK = 47_984
        private const val STUN_DISCOVERY_TIMEOUT_MS = 2_000u
        private const val STUN_PUNCH_REFRESH_TIMEOUT_MS = 1_500u
        private const val STUN_CACHE_FRESHNESS_MS = 20_000L
        private const val CLOUD_INBOX_POLL_INTERVAL_MS = 3_000L
        private const val CLOUD_HEARTBEAT_INTERVAL_MS = 25_000L
        private const val CLOUD_CONNECT_CODE_REFRESH_MS = 240_000L
        private const val RECENT_PUNCH_TTL_MS = 120_000L
        private const val RECENT_PUNCH_CAP = 64
        private const val MAX_INBOUND_PUNCH_SECRETS = 32
        private const val IDENTITY_DIR_NAME = VeloxPrefs.PHONE_HOST_IDENTITY_DIR_NAME

        private val connectionApprovalLock = Any()
        private val recentPunchLock = Any()
        private val recentPunchIds = LinkedHashMap<String, Long>()
        private val connectionApprovalSeq = AtomicLong(0L)
        private var activeApprovalSlot: PendingApprovalSlot? = null

        val pendingFriendRequest: StateFlow<PendingIncomingFriendRequest?> =
            AndroidFriendInbox.pendingFriendRequest

        private val _pendingConnectionApproval = MutableStateFlow<PendingConnectionApproval?>(null)
        val pendingConnectionApproval: StateFlow<PendingConnectionApproval?> = _pendingConnectionApproval.asStateFlow()

        val friendsUpdatedVersion: StateFlow<Long> = AndroidFriendInbox.friendsUpdatedVersion

        fun respondToFriendRequest(
            requestId: Long,
            accepted: Boolean,
            access: String = "ask_approval",
        ) {
            AndroidFriendInbox.respondToFriendRequest(
                requestId = requestId,
                accepted = accepted,
                access = access,
            )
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
            AndroidFriendInbox.cancelPendingFriendRequest()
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

        @Volatile
        private var activeAppContext: Context? = null

        @Volatile
        private var cachedLiveStunEndpoint: String? = null

        @Volatile
        private var cachedLiveStunAtMs: Long = 0L

        /**
         * Handles an incoming E2E-encrypted Cloud Signaling UDP hole-punch request while Phone Host
         * is running: enforces anti-replay (`recentPunchIds`, 120s TTL, cap 64), decrypts using ONLY
         * inbound secrets (`INV-*` / inbound friend grants, max 32) or active ephemeral pairing PIN
         * (with constant-time PIN check), validates literal target IP safety, punches out from the
         * live QUIC UDP socket via [VeloxPhoneHostHandle.sendPunchToPeer], and replies with an
         * encrypted `/api/v1/punch-ack`.
         */
        suspend fun handleIncomingCloudPunch(
            fromVeloxId: String,
            punchId: String,
            encryptedPayload: String,
            context: Context? = null,
        ): Boolean {
            val handle = activeHostHandle ?: return false
            val appCtx = (context ?: activeAppContext)?.applicationContext ?: return false
            if (!VeloxPrefs.isCloudSignalingEnabled(appCtx)) return false

            val cleanPunchId = punchId.trim().lowercase(Locale.US)
            if (cleanPunchId.isEmpty()) return false

            val alreadySeen = synchronized(recentPunchLock) {
                val nowMs = SystemClock.elapsedRealtime()
                val iter = recentPunchIds.entries.iterator()
                while (iter.hasNext()) {
                    if (nowMs - iter.next().value > RECENT_PUNCH_TTL_MS) {
                        iter.remove()
                    }
                }
                recentPunchIds.containsKey(cleanPunchId)
            }
            if (alreadySeen) return false

            val certSha = try {
                handle.certSha256().trim().lowercase(Locale.US)
            } catch (_: RuntimeException) {
                return false
            }
            if (certSha.length != 64) return false

            val myVeloxId = try {
                deriveVeloxId(certSha).trim().uppercase(Locale.US)
            } catch (_: LinkageError) {
                return false
            } catch (_: RuntimeException) {
                return false
            }

            val cleanFromId = fromVeloxId.trim().uppercase(Locale.US)
            val invId = "INV-" + cleanFromId.removePrefix("VLX-")

            // [M2] Inbound secrets ONLY (capped at 32): peer-specific inbound grants first,
            // then guest invites (`INV-*`, covering both `INV-<suffix>` and `INV-<random>`).
            // Outbound `VLX-*` saved-friend secrets are NEVER used for incoming punches.
            val inboundSecrets = ArrayList<String>(MAX_INBOUND_PUNCH_SECRETS)
            val seenSecrets = HashSet<String>()
            fun addInboundSecret(raw: String?) {
                if (inboundSecrets.size >= MAX_INBOUND_PUNCH_SECRETS) return
                val clean = raw?.trim()?.takeIf { it.isNotEmpty() } ?: return
                if (seenSecrets.add(clean)) {
                    inboundSecrets.add(clean)
                }
            }

            val inboundGrants = VeloxPrefs.getInboundFriendSecrets(appCtx)
            for (grant in inboundGrants) {
                if (grant.veloxId.equals(cleanFromId, ignoreCase = true) ||
                    grant.veloxId.equals(invId, ignoreCase = true)
                ) {
                    addInboundSecret(grant.secret)
                }
            }
            for (grant in inboundGrants) {
                if (grant.veloxId.startsWith("INV-", ignoreCase = true)) {
                    addInboundSecret(grant.secret)
                }
            }
            val savedFriends = VeloxPrefs.getSavedFriends(appCtx)
            for (friend in savedFriends) {
                if (friend.veloxId.equals(invId, ignoreCase = true)) {
                    addInboundSecret(friend.friendSecret)
                }
            }
            for (friend in savedFriends) {
                if (friend.veloxId.startsWith("INV-", ignoreCase = true) &&
                    !friend.veloxId.equals(invId, ignoreCase = true)
                ) {
                    addInboundSecret(friend.friendSecret)
                }
            }

            val livePinRaw = try {
                handle.pairingCode().trim()
            } catch (_: RuntimeException) {
                ""
            }
            val normalizedLivePin = if (livePinRaw.isNotEmpty()) {
                try {
                    normalizeAccessCodeFfi(livePinRaw)?.trim()?.takeIf { it.isNotEmpty() }
                } catch (_: LinkageError) {
                    null
                } catch (_: RuntimeException) {
                    null
                }
            } else {
                null
            }

            if (inboundSecrets.isEmpty() && normalizedLivePin == null) return false

            var matched: Pair<String, DecryptedPunchPayload>? = if (inboundSecrets.isNotEmpty()) {
                CloudSignalingClient.decryptIncomingPunch(
                    fromVeloxId = cleanFromId,
                    hostVeloxId = myVeloxId,
                    punchId = punchId,
                    encryptedPayload = encryptedPayload,
                    candidateSecrets = inboundSecrets,
                )
            } else {
                null
            }

            if (matched == null && normalizedLivePin != null) {
                val pinMatch = CloudSignalingClient.decryptIncomingPunch(
                    fromVeloxId = cleanFromId,
                    hostVeloxId = myVeloxId,
                    punchId = punchId,
                    encryptedPayload = encryptedPayload,
                    candidateSecrets = listOf(normalizedLivePin),
                )
                if (pinMatch != null) {
                    val rawPayloadPin = pinMatch.second.pin?.trim()?.takeIf { it.isNotEmpty() }
                        ?: return false
                    val normalizedPayloadPin = try {
                        normalizeAccessCodeFfi(rawPayloadPin)?.trim()?.takeIf { it.isNotEmpty() }
                    } catch (_: LinkageError) {
                        null
                    } catch (_: RuntimeException) {
                        null
                    } ?: return false
                    if (!MessageDigest.isEqual(
                            normalizedPayloadPin.toByteArray(Charsets.UTF_8),
                            normalizedLivePin.toByteArray(Charsets.UTF_8),
                        )
                    ) {
                        return false
                    }
                    matched = pinMatch
                }
            }

            val (matchedSecret, payload) = matched ?: return false

            // Record authenticated & fresh punchId atomically to block concurrent/replayed duplicates
            val acceptedForProcessing = synchronized(recentPunchLock) {
                val nowMs = SystemClock.elapsedRealtime()
                val iter = recentPunchIds.entries.iterator()
                while (iter.hasNext()) {
                    if (nowMs - iter.next().value > RECENT_PUNCH_TTL_MS) {
                        iter.remove()
                    }
                }
                if (recentPunchIds.containsKey(cleanPunchId)) {
                    false
                } else {
                    while (recentPunchIds.size >= RECENT_PUNCH_CAP) {
                        val oldestKey = recentPunchIds.keys.firstOrNull() ?: break
                        recentPunchIds.remove(oldestKey)
                    }
                    recentPunchIds[cleanPunchId] = nowMs
                    true
                }
            }
            if (!acceptedForProcessing) return false

            val clientPubAddr = payload.pubAddr?.trim()
                ?.takeIf { it.isNotEmpty() && CloudSignalingClient.isSafePunchTargetAddr(it) }
            val clientPubV6 = payload.pubV6?.trim()
                ?.takeIf { it.isNotEmpty() && CloudSignalingClient.isSafePunchTargetAddr(it) }
            val punchTargets = buildList {
                if (clientPubAddr != null) add(clientPubAddr)
                if (clientPubV6 != null && !clientPubV6.equals(clientPubAddr, ignoreCase = true)) {
                    add(clientPubV6)
                }
            }
            if (punchTargets.isEmpty()) return false

            var anyPunchSent = false
            for (target in punchTargets) {
                try {
                    handle.sendPunchToPeer(target)
                    anyPunchSent = true
                } catch (_: FfiException) {
                    // Best-effort per address family (IPv4 or IPv6); fail only if all fail.
                } catch (_: RuntimeException) {
                    // Best-effort per address family.
                }
            }
            if (!anyPunchSent) return false

            val nowMs = SystemClock.elapsedRealtime()
            val cachedPub = cachedLiveStunEndpoint
            val hostPubAddr = if (!cachedPub.isNullOrBlank() && nowMs - cachedLiveStunAtMs <= STUN_CACHE_FRESHNESS_MS) {
                cachedPub
            } else {
                val live = try {
                    handle.discoverLiveStunEndpoint(STUN_PUNCH_REFRESH_TIMEOUT_MS)
                        ?.trim()
                        ?.takeIf { it.isNotEmpty() }
                } catch (_: RuntimeException) {
                    null
                }
                if (live != null) {
                    cachedLiveStunEndpoint = live
                    cachedLiveStunAtMs = SystemClock.elapsedRealtime()
                }
                live ?: cachedPub
            }

            val localIps = NetworkAddressProbe.discoverLocalIpv4Addresses()
            val lanIp = localIps.firstOrNull { isPrivateLanIpv4(it) }
            val tsIp = localIps.firstOrNull { isTailscaleCgnatIpv4(it) }
            val port = try {
                handle.localPort().toInt().takeIf { it in 1..65_535 } ?: DEFAULT_PORT_FALLBACK
            } catch (_: RuntimeException) {
                DEFAULT_PORT_FALLBACK
            }
            val baseUrl = VeloxPrefs.getCloudSignalingUrl(appCtx)
            val ownerToken = VeloxPrefs.getOrCreateCloudOwnerToken(appCtx)

            return CloudSignalingClient.sendPunchAck(
                baseUrl = baseUrl,
                hostVeloxId = myVeloxId,
                ownerToken = ownerToken,
                clientVeloxId = cleanFromId,
                punchId = punchId,
                sharedSecret = matchedSecret,
                hostPubAddr = hostPubAddr,
                lanIp = lanIp,
                tailscaleIp = tsIp,
                port = port,
            )
        }

        private fun isPrivateLanIpv4(ip: String): Boolean {
            val parts = ip.trim().split('.')
            if (parts.size != 4) return false
            val b0 = parts[0].toIntOrNull() ?: return false
            val b1 = parts[1].toIntOrNull() ?: return false
            return b0 == 10 || (b0 == 172 && b1 in 16..31) || (b0 == 192 && b1 == 168)
        }

        private fun isTailscaleCgnatIpv4(ip: String): Boolean {
            val parts = ip.trim().split('.')
            if (parts.size != 4) return false
            val b0 = parts[0].toIntOrNull() ?: return false
            val b1 = parts[1].toIntOrNull() ?: return false
            return b0 == 100 && b1 in 64..127
        }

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
