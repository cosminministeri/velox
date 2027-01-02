package com.velox.remote.network

import android.Manifest
import android.annotation.SuppressLint
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.ImageFormat
import android.graphics.Rect
import android.graphics.YuvImage
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.AudioManager
import android.media.Image
import android.media.ImageReader
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.telecom.TelecomManager
import android.util.LruCache
import android.util.Range
import android.util.Size
import android.view.Surface
import android.view.WindowManager
import android.widget.Toast
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.core.graphics.createBitmap
import com.velox.remote.MainActivity
import com.velox.remote.R
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiAetherCallControlAction
import com.velox.remote.ffi.FfiAetherCompanionKind
import com.velox.remote.ffi.FfiAetherCompanionPacket
import com.velox.remote.ffi.FfiAetherDriveEntry
import com.velox.remote.ffi.FfiAetherPhoneAppEntry
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiUploadEntry
import com.velox.remote.ffi.computeDriveSyncPlanFfi
import com.velox.remote.ffi.scanDriveDirectoryFfi
import com.velox.remote.ffi.validateDriveRelPathFfi
import com.velox.remote.host.VeloxNotificationListenerService
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs
import kotlin.math.max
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
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

data class BiometricUnlockChallenge(
    val sessionId: Long,
    val challengeNonce: ByteArray,
    val challengeHex: String,
    val reason: String,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is BiometricUnlockChallenge) return false
        return sessionId == other.sessionId &&
            challengeHex == other.challengeHex &&
            reason == other.reason &&
            challengeNonce.contentEquals(other.challengeNonce)
    }

    override fun hashCode(): Int {
        var result = sessionId.hashCode()
        result = 31 * result + challengeNonce.contentHashCode()
        result = 31 * result + challengeHex.hashCode()
        result = 31 * result + reason.hashCode()
        return result
    }
}

data class WebcamPermissionRequest(
    val sessionId: Long,
    val frontCamera: Boolean,
    val maxDim: Int,
    val fps: Int,
)

data class WebcamForegroundRequest(
    val sessionId: Long,
    val frontCamera: Boolean,
    val maxDim: Int,
    val fps: Int,
)

/**
 * Process-wide reactive bridge routing incoming PC `BIOMETRIC_UNLOCK_REQUEST` and `WEBCAM_CONTROL`
 * permission/foreground prompts to [MainActivity] when foregrounded (or via high-priority
 * notification tap when running in background Companion mode).
 */
object PendingCompanionV3PromptBridge {
    const val ACTION_BIOMETRIC_UNLOCK = "com.velox.remote.action.BIOMETRIC_UNLOCK"
    const val ACTION_WEBCAM_PERMISSION = "com.velox.remote.action.WEBCAM_PERMISSION"
    const val ACTION_WEBCAM_FOREGROUND = "com.velox.remote.action.WEBCAM_FOREGROUND"
    const val EXTRA_CHALLENGE_HEX = "com.velox.remote.extra.BIOMETRIC_CHALLENGE_HEX"
    const val EXTRA_SESSION_ID = "com.velox.remote.extra.COMPANION_V3_SESSION_ID"

    private val activityForeground = AtomicBoolean(false)

    private val _pendingBiometric = MutableStateFlow<BiometricUnlockChallenge?>(null)
    val pendingBiometric: StateFlow<BiometricUnlockChallenge?> = _pendingBiometric.asStateFlow()

    private val _pendingWebcamPerm = MutableStateFlow<WebcamPermissionRequest?>(null)
    val pendingWebcamPerm: StateFlow<WebcamPermissionRequest?> = _pendingWebcamPerm.asStateFlow()

    private val _pendingWebcamForeground = MutableStateFlow<WebcamForegroundRequest?>(null)
    val pendingWebcamForeground: StateFlow<WebcamForegroundRequest?> =
        _pendingWebcamForeground.asStateFlow()

    fun setActivityForeground(foreground: Boolean) {
        activityForeground.set(foreground)
    }

    fun isActivityForeground(): Boolean = activityForeground.get()

    fun submitBiometricChallenge(challenge: BiometricUnlockChallenge) {
        _pendingBiometric.value = challenge
    }

    fun peekBiometricChallenge(): BiometricUnlockChallenge? = _pendingBiometric.value

    fun consumeBiometricChallengeForSession(
        sessionId: Long,
        expectedHex: String? = null,
    ): BiometricUnlockChallenge? {
        val current = _pendingBiometric.value ?: return null
        if (current.sessionId != sessionId) return null
        if (!expectedHex.isNullOrBlank() && !current.challengeHex.equals(expectedHex, ignoreCase = true)) {
            return null
        }
        return if (_pendingBiometric.compareAndSet(current, null)) current else null
    }

    fun consumeBiometricChallenge(expectedHex: String? = null): BiometricUnlockChallenge? {
        val current = _pendingBiometric.value ?: return null
        if (!expectedHex.isNullOrBlank() && !current.challengeHex.equals(expectedHex, ignoreCase = true)) {
            return null
        }
        return if (_pendingBiometric.compareAndSet(current, null)) current else null
    }

    fun submitWebcamPermissionRequest(request: WebcamPermissionRequest) {
        _pendingWebcamPerm.value = request
    }

    fun peekWebcamPermissionRequest(): WebcamPermissionRequest? = _pendingWebcamPerm.value

    fun consumeWebcamPermissionRequestForSession(sessionId: Long): WebcamPermissionRequest? {
        val current = _pendingWebcamPerm.value ?: return null
        if (current.sessionId != sessionId) return null
        return if (_pendingWebcamPerm.compareAndSet(current, null)) current else null
    }

    fun consumeWebcamPermissionRequest(): WebcamPermissionRequest? {
        val current = _pendingWebcamPerm.value ?: return null
        return if (_pendingWebcamPerm.compareAndSet(current, null)) current else null
    }

    fun submitWebcamForegroundRequest(request: WebcamForegroundRequest) {
        _pendingWebcamForeground.value = request
    }

    fun peekWebcamForegroundRequest(): WebcamForegroundRequest? = _pendingWebcamForeground.value

    fun consumeWebcamForegroundRequestForSession(sessionId: Long): WebcamForegroundRequest? {
        val current = _pendingWebcamForeground.value ?: return null
        if (current.sessionId != sessionId) return null
        return if (_pendingWebcamForeground.compareAndSet(current, null)) current else null
    }

    fun clearWebcamPromptsForSession(sessionId: Long) {
        _pendingWebcamPerm.value?.let { current ->
            if (current.sessionId == sessionId) {
                _pendingWebcamPerm.compareAndSet(current, null)
            }
        }
        _pendingWebcamForeground.value?.let { current ->
            if (current.sessionId == sessionId) {
                _pendingWebcamForeground.compareAndSet(current, null)
            }
        }
    }

    fun clearIfOwner(sessionId: Long) {
        _pendingBiometric.value?.let { current ->
            if (current.sessionId == sessionId) {
                _pendingBiometric.compareAndSet(current, null)
            }
        }
        clearWebcamPromptsForSession(sessionId)
    }

    internal fun resetForTesting() {
        activityForeground.set(false)
        _pendingBiometric.value = null
        _pendingWebcamPerm.value = null
        _pendingWebcamForeground.value = null
    }
}

/**
 * Production-grade handler for `ControlMessage::CompanionV3` (`FfiAetherCompanionPacket`) wired
 * into [com.velox.remote.bridge.ActiveClientSession]:
 * - `REQUEST_APP_ICON` (`36x36` PNG `<= 24 KiB` + `LruCache(96)`)
 * - `CALL_CONTROL` (`ANSWER`, `REJECT`, `SILENCE_RINGER` via `TelecomManager` + `AudioManager`)
 * - `PC_NOTIFICATION` (`velox_pc_notifications`, bounded ID ring `48_100..48_131`, sanitized UTF-8)
 * - `GAMEPAD_MODE_REQUEST` (delegated to session for 0 ms XInput neutral plug + UI promotion)
 * - `PHONE_APPS_REQUEST` & `LAUNCH_PHONE_APP` (top 120 launcher apps + throttled icon streaming)
 * - `WEBCAM_CONTROL` (100% native `Camera2` `YUV_420_888` stride-safe upright `NV21` -> JPEG `72`,
 *   backpressure drop, immediate hardware release on `enabled=false` / `onDisconnected` / `shutdown`)
 * - `BIOMETRIC_UNLOCK_REQUEST` / `BIOMETRIC_UNLOCK_RESPONSE`
 * - `DRIVE_MANIFEST_REQUEST` / `DRIVE_MANIFEST_REPORT` / `DRIVE_PULL_FILE` (`VeloxDrive` delta sync)
 */
class PhoneCompanionV3Bridge(
    context: Context,
    private val sessionId: Long,
    private val sendPacket: (FfiAetherCompanionPacket) -> Boolean,
    private val sendDriveFiles: (List<FfiUploadEntry>) -> Boolean,
    private val onGamepadModeRequest: (enabled: Boolean, controllerIdx: Int) -> Unit,
) {
    private val appContext: Context = context.applicationContext ?: context
    private val bridgeScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val closed = AtomicBoolean(false)
    private val appsPushMutex = Mutex()
    private val driveSyncMutex = Mutex()

    // Camera2 webcam state guarded by cameraLock
    private val cameraLock = Any()
    private var cameraThread: HandlerThread? = null
    private var cameraHandler: Handler? = null
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var imageReader: ImageReader? = null
    private val webcamActive = AtomicBoolean(false)
    private val webcamFrameInFlight = AtomicBoolean(false)
    private val webcamSeq = AtomicLong(0L)
    @Volatile
    private var lastWebcamFrameNs: Long = 0L
    private var nv21ScratchBuffer: ByteArray? = null

    private var iconStreamJob: Job? = null

    fun handleIncomingPacket(packet: FfiAetherCompanionPacket) {
        if (closed.get()) return
        when (packet.kind) {
            FfiAetherCompanionKind.REQUEST_APP_ICON -> {
                val pkg = VeloxNotificationListenerService.sanitizePackageName(packet.packageName)
                if (pkg.isNotEmpty()) {
                    bridgeScope.launch {
                        pushAppIconIfAvailable(pkg)
                    }
                }
            }

            FfiAetherCompanionKind.CALL_CONTROL -> {
                bridgeScope.launch {
                    handleCallControl(packet.callAction)
                }
            }

            FfiAetherCompanionKind.PC_NOTIFICATION -> {
                bridgeScope.launch {
                    handlePcNotification(packet)
                }
            }

            FfiAetherCompanionKind.GAMEPAD_MODE_REQUEST -> {
                onGamepadModeRequest(packet.enabled, packet.controllerIdx.toInt())
            }

            FfiAetherCompanionKind.PHONE_APPS_REQUEST -> {
                bridgeScope.launch {
                    pushInstalledAppsSnapshot()
                }
            }

            FfiAetherCompanionKind.LAUNCH_PHONE_APP -> {
                handleLaunchPhoneApp(packet.packageName)
            }

            FfiAetherCompanionKind.WEBCAM_CONTROL -> {
                val maxDim = packet.maxDim.toInt().let { if (it in 240..1920) it else 1280 }
                val fps = packet.fps.toInt().let { if (it > 0) it.coerceIn(15, 24) else 20 }
                handleWebcamControl(
                    enabled = packet.enabled,
                    frontCamera = packet.frontCamera,
                    maxDim = maxDim,
                    fps = fps,
                )
            }

            FfiAetherCompanionKind.BIOMETRIC_UNLOCK_REQUEST -> {
                handleBiometricUnlockRequest(packet.challengeNonce, packet.reason)
            }

            FfiAetherCompanionKind.DRIVE_MANIFEST_REQUEST -> {
                if (!VeloxPrefs.isVeloxDriveEnabled(appContext)) return
                bridgeScope.launch {
                    handleDriveManifestRequest()
                }
            }

            FfiAetherCompanionKind.DRIVE_MANIFEST_REPORT -> {
                if (!VeloxPrefs.isVeloxDriveEnabled(appContext)) return
                val remoteEntries = packet.driveEntries
                bridgeScope.launch {
                    handleDriveManifestReport(remoteEntries)
                }
            }

            FfiAetherCompanionKind.DRIVE_PULL_FILE -> {
                if (!VeloxPrefs.isVeloxDriveEnabled(appContext)) return
                val relPath = packet.relPath
                bridgeScope.launch {
                    handleDrivePullFile(relPath)
                }
            }

            FfiAetherCompanionKind.APP_ICON_REPORT,
            FfiAetherCompanionKind.PHONE_APPS_REPORT,
            FfiAetherCompanionKind.WEBCAM_JPEG_FRAME,
            FfiAetherCompanionKind.BIOMETRIC_UNLOCK_RESPONSE,
            -> Unit
        }
    }

    /**
     * Pushes `36x36` PNG `APP_ICON_REPORT` packets for the supplied package names (used by
     * `t = 0 ms` notification snapshot sync).
     */
    suspend fun pushIconsForPackages(packages: Collection<String>) {
        if (closed.get() || packages.isEmpty()) return
        val seen = HashSet<String>(packages.size)
        for (rawPkg in packages) {
            if (closed.get()) return
            val pkg = VeloxNotificationListenerService.sanitizePackageName(rawPkg)
            if (pkg.isEmpty() || !seen.add(pkg)) continue
            pushAppIconIfAvailable(pkg)
            delay(ICON_STREAM_PACE_MS)
        }
    }

    /**
     * Queries installed launchable Android apps (sorted alphabetically, capped at 120), sends
     * `PHONE_APPS_REPORT`, and streams `36x36` `APP_ICON_REPORT` icons with `18 ms` pacing on
     * uncached entries and after index `>= 40` even on `LruCache` hits so `120` launcher icons +
     * `15` notification icons never outrun the QUIC `60/s` token bucket.
     */
    suspend fun pushInstalledAppsSnapshot() {
        if (closed.get()) return
        appsPushMutex.withLock {
            if (closed.get()) return
            val pm = appContext.packageManager
            val mainIntent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
            val resolvedList = try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    pm.queryIntentActivities(mainIntent, PackageManager.ResolveInfoFlags.of(0L))
                } else {
                    @Suppress("DEPRECATION")
                    pm.queryIntentActivities(mainIntent, 0)
                }
            } catch (_: RuntimeException) {
                emptyList()
            }

            val seenPackages = HashSet<String>(resolvedList.size)
            val rawApps = ArrayList<FfiAetherPhoneAppEntry>(minOf(resolvedList.size, MAX_LAUNCHABLE_APPS))
            for (info in resolvedList) {
                val pkg = info?.activityInfo?.packageName
                    ?.let { VeloxNotificationListenerService.sanitizePackageName(it) }
                    .orEmpty()
                if (pkg.isEmpty() || pkg == appContext.packageName || !seenPackages.add(pkg)) {
                    continue
                }
                val rawLabel = try {
                    info.loadLabel(pm)?.toString().orEmpty()
                } catch (_: RuntimeException) {
                    ""
                }
                val label = VeloxNotificationListenerService.sanitizeSingleLineUtf8(rawLabel, 80)
                    .ifBlank { pkg.substringAfterLast('.') }
                rawApps.add(FfiAetherPhoneAppEntry(packageName = pkg, label = label))
            }

            rawApps.sortWith(
                compareBy<FfiAetherPhoneAppEntry, String>(String.CASE_INSENSITIVE_ORDER) { it.label }
                    .thenBy { it.packageName },
            )
            val cappedApps = if (rawApps.size > MAX_LAUNCHABLE_APPS) {
                rawApps.subList(0, MAX_LAUNCHABLE_APPS).toList()
            } else {
                rawApps
            }

            sendPacket(
                emptyCompanionPacket(FfiAetherCompanionKind.PHONE_APPS_REPORT).apply {
                    apps = cappedApps
                },
            )

            iconStreamJob?.cancel()
            iconStreamJob = bridgeScope.launch {
                for ((idx, entry) in cappedApps.withIndex()) {
                    if (closed.get()) break
                    val wasCached = synchronized(iconCacheLock) { iconCache.get(entry.packageName) != null }
                    pushAppIconIfAvailable(entry.packageName)
                    if (!wasCached || idx >= ICON_BURST_CAP) {
                        delay(ICON_STREAM_PACE_MS)
                    }
                }
            }
        }
    }

    /**
     * Triggers a bidirectional `VeloxDrive` sync check (scanning local `VeloxDrive`, reporting
     * `DRIVE_MANIFEST_REPORT`, and requesting `DRIVE_MANIFEST_REQUEST` from the PC).
     */
    suspend fun triggerDriveSyncCheck() {
        if (closed.get() || !VeloxPrefs.isVeloxDriveEnabled(appContext)) return
        handleDriveManifestRequest()
        if (!closed.get()) {
            sendPacket(emptyCompanionPacket(FfiAetherCompanionKind.DRIVE_MANIFEST_REQUEST))
        }
    }

    /**
     * Sends `BIOMETRIC_UNLOCK_RESPONSE` back to the PC with the exact 16-byte challenge nonce.
     */
    fun sendBiometricUnlockResponse(challengeNonce: ByteArray, approved: Boolean): Boolean {
        if (closed.get() || challengeNonce.size != BIOMETRIC_NONCE_LEN) return false
        cancelBiometricNotification()
        return sendPacket(
            emptyCompanionPacket(FfiAetherCompanionKind.BIOMETRIC_UNLOCK_RESPONSE).apply {
                this.challengeNonce = challengeNonce.copyOf()
                this.approved = approved
            },
        )
    }

    /**
     * Resumes a pending `WEBCAM_CONTROL` request right after the user grants `CAMERA` permission.
     */
    fun resumeWebcamAfterPermissionGrant(request: WebcamPermissionRequest) {
        if (closed.get() || request.sessionId != sessionId) return
        cancelWebcamPermissionNotification()
        handleWebcamControl(
            enabled = true,
            frontCamera = request.frontCamera,
            maxDim = request.maxDim,
            fps = request.fps,
        )
    }

    /**
     * Resumes a pending background `WEBCAM_CONTROL` request as soon as [MainActivity] enters the
     * foreground (`onResume`), satisfying Android 12–15 camera foreground requirements.
     */
    fun resumeWebcamFromForeground(request: WebcamForegroundRequest) {
        if (closed.get() || request.sessionId != sessionId) return
        cancelWebcamForegroundNotification()
        handleWebcamControl(
            enabled = true,
            frontCamera = request.frontCamera,
            maxDim = request.maxDim,
            fps = request.fps,
        )
    }

    /**
     * Releases all Camera2 hardware, threads, notifications, and coroutines immediately.
     * Guaranteed idempotent and safe to call from any thread on session disconnect.
     */
    fun shutdown() {
        if (!closed.compareAndSet(false, true)) return
        stopWebcam()
        PendingCompanionV3PromptBridge.clearIfOwner(sessionId)
        cancelBiometricNotification()
        cancelWebcamPermissionNotification()
        cancelWebcamForegroundNotification()
        iconStreamJob?.cancel()
        iconStreamJob = null
        bridgeScope.cancel()
    }

    private fun pushAppIconIfAvailable(pkg: String) {
        if (closed.get()) return
        val pngBytes = getOrRenderAppIconPng(pkg) ?: return
        if (closed.get()) return
        sendPacket(
            emptyCompanionPacket(FfiAetherCompanionKind.APP_ICON_REPORT).apply {
                packageName = pkg
                this.pngBytes = pngBytes
            },
        )
    }

    private fun getOrRenderAppIconPng(pkg: String): ByteArray? {
        synchronized(iconCacheLock) {
            iconCache.get(pkg)
        }?.let { return it }

        val drawable = try {
            appContext.packageManager.getApplicationIcon(pkg)
        } catch (_: PackageManager.NameNotFoundException) {
            return null
        } catch (_: RuntimeException) {
            return null
        }

        val rendered = renderDrawableToPngBounded(drawable, ICON_SIZE_PX, MAX_ICON_PNG_BYTES)
            ?: renderDrawableToPngBounded(drawable, ICON_FALLBACK_SIZE_PX, MAX_ICON_PNG_BYTES)
            ?: return null

        synchronized(iconCacheLock) {
            iconCache.put(pkg, rendered)
        }
        return rendered
    }

    private fun handleCallControl(action: FfiAetherCallControlAction) {
        val telecom = appContext.getSystemService(Context.TELECOM_SERVICE) as? TelecomManager
        when (action) {
            FfiAetherCallControlAction.ANSWER -> {
                if (!hasPermission(Manifest.permission.ANSWER_PHONE_CALLS)) return
                runCatching {
                    @Suppress("DEPRECATION")
                    @SuppressLint("MissingPermission")
                    telecom?.acceptRingingCall()
                }
            }

            FfiAetherCallControlAction.REJECT -> {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P &&
                    hasPermission(Manifest.permission.ANSWER_PHONE_CALLS)
                ) {
                    runCatching {
                        @Suppress("DEPRECATION")
                        @SuppressLint("MissingPermission")
                        telecom?.endCall()
                    }
                }
            }

            FfiAetherCallControlAction.SILENCE_RINGER -> {
                val silencedByTelecom = runCatching {
                    @SuppressLint("MissingPermission")
                    telecom?.silenceRinger()
                    true
                }.getOrDefault(false)
                if (!silencedByTelecom) {
                    runCatching {
                        val audio = appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
                        audio?.adjustStreamVolume(AudioManager.STREAM_RING, AudioManager.ADJUST_MUTE, 0)
                    }
                }
            }
        }
    }

    private fun handlePcNotification(packet: FfiAetherCompanionPacket) {
        if (!VeloxPrefs.isPcToPhoneNotificationsEnabled(appContext)) return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !hasPermission(Manifest.permission.POST_NOTIFICATIONS)
        ) {
            return
        }
        val manager = appContext.getSystemService(NotificationManager::class.java) ?: return
        I18n.init(appContext)
        ensurePcNotificationsChannel(manager)

        val cleanApp = VeloxNotificationListenerService.sanitizeSingleLineUtf8(packet.appName, 80)
        val cleanTitle = VeloxNotificationListenerService.sanitizeSingleLineUtf8(packet.title, 160)
        val cleanBody = VeloxNotificationListenerService.sanitizeMultiLineUtf8(packet.body, 512)
        if (cleanTitle.isBlank() && cleanBody.isBlank()) return

        val displayTitle = when {
            cleanApp.isNotBlank() && cleanTitle.isNotBlank() -> "$cleanApp · $cleanTitle"
            cleanTitle.isNotBlank() -> cleanTitle
            cleanApp.isNotBlank() -> cleanApp
            else -> tr("Notifica dal PC")
        }

        val openIntent = Intent(appContext, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openPending = PendingIntent.getActivity(
            appContext,
            REQ_OPEN_PC_NOTIFICATION,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val notifId = PC_NOTIF_ID_BASE + (pcNotifRingIndex.getAndIncrement() and PC_NOTIF_RING_MASK)
        val whenMs = packet.timestampUnix.toLong()
            .let { if (it in 1_000_000_000L..9_999_999_999L) it * 1_000L else it }
            .takeIf { it > 0L }
            ?: System.currentTimeMillis()

        val notification = NotificationCompat.Builder(appContext, CHANNEL_PC_NOTIFICATIONS)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle(displayTitle)
            .setContentText(cleanBody.ifBlank { displayTitle })
            .setStyle(NotificationCompat.BigTextStyle().bigText(cleanBody.ifBlank { displayTitle }))
            .setWhen(whenMs)
            .setShowWhen(true)
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setPriority(NotificationCompat.PRIORITY_DEFAULT)
            .setContentIntent(openPending)
            .build()

        runCatching {
            manager.notify(notifId, notification)
        }
    }

    private fun handleLaunchPhoneApp(rawPackageName: String) {
        val pkg = VeloxNotificationListenerService.sanitizePackageName(rawPackageName)
        if (pkg.isEmpty()) return
        runCatching {
            val launchIntent = appContext.packageManager.getLaunchIntentForPackage(pkg) ?: return
            launchIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            appContext.startActivity(launchIntent)
        }
    }

    private fun handleBiometricUnlockRequest(rawNonce: ByteArray, rawReason: String) {
        if (rawNonce.size != BIOMETRIC_NONCE_LEN) return
        I18n.init(appContext)
        val cleanReason = VeloxNotificationListenerService.sanitizeSingleLineUtf8(rawReason, 120)
            .ifBlank { tr("Sblocco biometrico richiesto dal PC") }
        val hex = bytesToLowerHex(rawNonce)
        val challenge = BiometricUnlockChallenge(
            sessionId = sessionId,
            challengeNonce = rawNonce.copyOf(),
            challengeHex = hex,
            reason = cleanReason,
        )
        PendingCompanionV3PromptBridge.submitBiometricChallenge(challenge)
        if (!PendingCompanionV3PromptBridge.isActivityForeground()) {
            postBiometricUnlockNotification(challenge)
        }
    }

    private fun postBiometricUnlockNotification(challenge: BiometricUnlockChallenge) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !hasPermission(Manifest.permission.POST_NOTIFICATIONS)
        ) {
            return
        }
        val manager = appContext.getSystemService(NotificationManager::class.java) ?: return
        ensureBiometricChannel(manager)

        val launchIntent = Intent(appContext, MainActivity::class.java).apply {
            action = PendingCompanionV3PromptBridge.ACTION_BIOMETRIC_UNLOCK
            putExtra(PendingCompanionV3PromptBridge.EXTRA_CHALLENGE_HEX, challenge.challengeHex)
            putExtra(PendingCompanionV3PromptBridge.EXTRA_SESSION_ID, challenge.sessionId)
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or
                Intent.FLAG_ACTIVITY_SINGLE_TOP or
                Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val pending = PendingIntent.getActivity(
            appContext,
            REQ_BIOMETRIC_UNLOCK,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val notification = NotificationCompat.Builder(appContext, CHANNEL_BIOMETRIC_UNLOCK)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle(tr("Conferma sblocco PC con impronta"))
            .setContentText(challenge.reason)
            .setStyle(NotificationCompat.BigTextStyle().bigText(challenge.reason))
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_SYSTEM)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setContentIntent(pending)
            .addAction(0, tr("Verifica"), pending)
            .build()

        runCatching {
            manager.notify(BIOMETRIC_NOTIF_ID, notification)
        }
    }

    private fun cancelBiometricNotification() {
        runCatching {
            appContext.getSystemService(NotificationManager::class.java)?.cancel(BIOMETRIC_NOTIF_ID)
        }
    }

    private fun postWebcamPermissionNotification() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !hasPermission(Manifest.permission.POST_NOTIFICATIONS)
        ) {
            return
        }
        I18n.init(appContext)
        val manager = appContext.getSystemService(NotificationManager::class.java) ?: return
        ensureWebcamPromptChannel(manager)

        val launchIntent = Intent(appContext, MainActivity::class.java).apply {
            action = PendingCompanionV3PromptBridge.ACTION_WEBCAM_PERMISSION
            putExtra(PendingCompanionV3PromptBridge.EXTRA_SESSION_ID, sessionId)
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or
                Intent.FLAG_ACTIVITY_SINGLE_TOP or
                Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val pending = PendingIntent.getActivity(
            appContext,
            REQ_WEBCAM_PERMISSION,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val body = tr("Tocca per consentire la fotocamera e avviare la Webcam Android sul PC.")
        val notification = NotificationCompat.Builder(appContext, CHANNEL_WEBCAM_PROMPT)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle(tr("Webcam PC richiesta"))
            .setContentText(body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(body))
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setContentIntent(pending)
            .addAction(0, tr("Consenti"), pending)
            .build()

        runCatching {
            manager.notify(WEBCAM_PERM_NOTIF_ID, notification)
        }
    }

    private fun cancelWebcamPermissionNotification() {
        runCatching {
            appContext.getSystemService(NotificationManager::class.java)?.cancel(WEBCAM_PERM_NOTIF_ID)
        }
    }

    private fun postWebcamForegroundNotification() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !hasPermission(Manifest.permission.POST_NOTIFICATIONS)
        ) {
            return
        }
        I18n.init(appContext)
        val manager = appContext.getSystemService(NotificationManager::class.java) ?: return
        ensureWebcamPromptChannel(manager)

        val launchIntent = Intent(appContext, MainActivity::class.java).apply {
            action = PendingCompanionV3PromptBridge.ACTION_WEBCAM_FOREGROUND
            putExtra(PendingCompanionV3PromptBridge.EXTRA_SESSION_ID, sessionId)
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or
                Intent.FLAG_ACTIVITY_SINGLE_TOP or
                Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val pending = PendingIntent.getActivity(
            appContext,
            REQ_WEBCAM_FOREGROUND,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val title = tr("Velox Camera richiesta dal PC")
        val body = tr("Tocca per aprire Velox in primo piano e avviare la fotocamera sul PC.")
        val notification = NotificationCompat.Builder(appContext, CHANNEL_WEBCAM_PROMPT)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle(title)
            .setContentText(body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(body))
            .setAutoCancel(true)
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setContentIntent(pending)
            .addAction(0, tr("Avvia fotocamera"), pending)
            .build()

        runCatching {
            manager.notify(WEBCAM_FG_NOTIF_ID, notification)
        }
    }

    private fun cancelWebcamForegroundNotification() {
        runCatching {
            appContext.getSystemService(NotificationManager::class.java)?.cancel(WEBCAM_FG_NOTIF_ID)
        }
    }

    private fun notifyWebcamUnavailable(reasonCode: Int, fromStateCallback: Boolean = false) {
        if (closed.get()) return
        I18n.init(appContext)
        val message = when {
            (!fromStateCallback && reasonCode == CameraAccessException.CAMERA_DISABLED) ||
                (fromStateCallback && reasonCode == CameraDevice.StateCallback.ERROR_CAMERA_DISABLED) ->
                tr("Fotocamera bloccata dalle impostazioni privacy di Android.")

            (!fromStateCallback && (
                reasonCode == CameraAccessException.CAMERA_IN_USE ||
                    reasonCode == CameraAccessException.MAX_CAMERAS_IN_USE
                )) ||
                (fromStateCallback && (
                    reasonCode == CameraDevice.StateCallback.ERROR_CAMERA_IN_USE ||
                        reasonCode == CameraDevice.StateCallback.ERROR_MAX_CAMERAS_IN_USE
                    )) ->
                tr("Fotocamera attualmente in uso da un'altra app.")

            else -> tr("Impossibile avviare Velox Camera sul telefono.")
        }

        if (PendingCompanionV3PromptBridge.isActivityForeground()) {
            runCatching {
                Handler(Looper.getMainLooper()).post {
                    runCatching {
                        Toast.makeText(appContext, message, Toast.LENGTH_LONG).show()
                    }
                }
            }
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !hasPermission(Manifest.permission.POST_NOTIFICATIONS)
        ) {
            return
        }
        val manager = appContext.getSystemService(NotificationManager::class.java) ?: return
        ensurePcNotificationsChannel(manager)
        val openIntent = Intent(appContext, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openPending = PendingIntent.getActivity(
            appContext,
            REQ_OPEN_PC_NOTIFICATION,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val notification = NotificationCompat.Builder(appContext, CHANNEL_PC_NOTIFICATIONS)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle(tr("Velox Camera"))
            .setContentText(message)
            .setStyle(NotificationCompat.BigTextStyle().bigText(message))
            .setAutoCancel(true)
            .setPriority(NotificationCompat.PRIORITY_DEFAULT)
            .setContentIntent(openPending)
            .build()
        runCatching {
            manager.notify(WEBCAM_STATUS_NOTIF_ID, notification)
        }
    }

    // -------------------------------------------------------------------------
    // WEBCAM_CONTROL — 100% Native Camera2 YUV_420_888 -> Upright NV21 -> JPEG
    // -------------------------------------------------------------------------

    private fun handleWebcamControl(
        enabled: Boolean,
        frontCamera: Boolean,
        maxDim: Int,
        fps: Int,
    ) {
        if (closed.get()) return
        if (!enabled) {
            stopWebcam()
            PendingCompanionV3PromptBridge.clearWebcamPromptsForSession(sessionId)
            cancelWebcamPermissionNotification()
            cancelWebcamForegroundNotification()
            return
        }

        if (!hasPermission(Manifest.permission.CAMERA)) {
            val permReq = WebcamPermissionRequest(
                sessionId = sessionId,
                frontCamera = frontCamera,
                maxDim = maxDim,
                fps = fps,
            )
            PendingCompanionV3PromptBridge.submitWebcamPermissionRequest(permReq)
            if (!PendingCompanionV3PromptBridge.isActivityForeground()) {
                postWebcamPermissionNotification()
            }
            return
        }

        // Android 12–15 (`targetSdk = 35`) blocks Camera2 `openCamera` from a `remoteMessaging`
        // background FGS with `CameraAccessException(CAMERA_DISABLED)`. Queue a foreground prompt
        // and post a high-priority notification so tapping auto-starts the webcam in `onResume`.
        if (!PendingCompanionV3PromptBridge.isActivityForeground()) {
            val fgReq = WebcamForegroundRequest(
                sessionId = sessionId,
                frontCamera = frontCamera,
                maxDim = maxDim,
                fps = fps,
            )
            PendingCompanionV3PromptBridge.submitWebcamForegroundRequest(fgReq)
            postWebcamForegroundNotification()
            return
        }

        cancelWebcamPermissionNotification()
        cancelWebcamForegroundNotification()
        startWebcam(
            frontCamera = frontCamera,
            maxDim = maxDim,
            fps = fps,
        )
    }

    @SuppressLint("MissingPermission")
    private fun startWebcam(frontCamera: Boolean, maxDim: Int, fps: Int) {
        if (closed.get()) return
        // Cleanly tear down any previous camera session before reconfiguring lens/resolution.
        stopWebcam()
        if (closed.get()) return

        val cameraManager = try {
            appContext.getSystemService(Context.CAMERA_SERVICE) as? CameraManager
        } catch (_: Exception) {
            null
        } ?: return

        val selected = try {
            selectWebcamCamera(cameraManager, frontCamera, maxDim)
        } catch (e: CameraAccessException) {
            stopWebcam()
            notifyWebcamUnavailable(e.reason)
            return
        } catch (_: Exception) {
            stopWebcam()
            return
        } ?: return

        val minIntervalNs = 1_000_000_000L / fps.coerceIn(15, 24).toLong()

        var openFailureReason: Int? = null
        var openFailedGeneric = false
        synchronized(cameraLock) {
            if (closed.get()) return
            val thread: HandlerThread
            val handler: Handler
            val reader: ImageReader
            try {
                thread = HandlerThread("VeloxWebcamCamera2").apply { start() }
                handler = Handler(thread.looper)
                reader = ImageReader.newInstance(
                    selected.size.width,
                    selected.size.height,
                    ImageFormat.YUV_420_888,
                    2,
                )
            } catch (_: Exception) {
                openFailedGeneric = true
                return@synchronized
            }

            cameraThread = thread
            cameraHandler = handler
            imageReader = reader
            webcamActive.set(true)
            webcamFrameInFlight.set(false)
            lastWebcamFrameNs = 0L

            reader.setOnImageAvailableListener(
                { imgReader ->
                    val image = try {
                        imgReader.acquireLatestImage()
                    } catch (_: Exception) {
                        null
                    } ?: return@setOnImageAvailableListener

                    var keepInFlight = false
                    try {
                        if (!webcamActive.get() || closed.get()) return@setOnImageAvailableListener
                        val nowNs = System.nanoTime()
                        if (nowNs - lastWebcamFrameNs < minIntervalNs) {
                            return@setOnImageAvailableListener
                        }
                        if (!webcamFrameInFlight.compareAndSet(false, true)) {
                            // Backpressure drop: previous QUIC frame is still encoding/sending.
                            return@setOnImageAvailableListener
                        }
                        lastWebcamFrameNs = nowNs

                        val rotationDeg = computeUprightRotationCw(
                            sensorOrientation = selected.sensorOrientation,
                            isFrontFacing = selected.isFrontFacing,
                            displayRotation = readDisplayRotation(),
                        )
                        val srcW = image.width
                        val srcH = image.height
                        if (srcW <= 0 || srcH <= 0 || srcW % 2 != 0 || srcH % 2 != 0) {
                            return@setOnImageAvailableListener
                        }
                        val swapDims = rotationDeg == 90 || rotationDeg == 270
                        val outW = if (swapDims) srcH else srcW
                        val outH = if (swapDims) srcW else srcH
                        val nv21Size = outW * outH + (outW * outH) / 2
                        val scratch = nv21ScratchBuffer?.takeIf { it.size == nv21Size }
                            ?: ByteArray(nv21Size).also { nv21ScratchBuffer = it }

                        val converted = convertYuv420888ToRotatedNv21(
                            image = image,
                            rotationCw = rotationDeg,
                            dstNv21 = scratch,
                        )
                        if (!converted) return@setOnImageAvailableListener

                        val yuvImage = YuvImage(scratch, ImageFormat.NV21, outW, outH, null)
                        val rect = Rect(0, 0, outW, outH)
                        val jpegOut = ByteArrayOutputStream(
                            minOf(nv21Size / 4, 96 * 1024).coerceAtLeast(8 * 1024),
                        )
                        val jpegBytes = compressWithQualityLadder(MAX_WEBCAM_JPEG_BYTES) { quality ->
                            jpegOut.reset()
                            if (yuvImage.compressToJpeg(rect, quality, jpegOut)) {
                                jpegOut.toByteArray()
                            } else {
                                null
                            }
                        } ?: return@setOnImageAvailableListener

                        val seqNum = webcamSeq.incrementAndGet().toUInt()

                        keepInFlight = true
                        bridgeScope.launch {
                            try {
                                if (!closed.get() && webcamActive.get()) {
                                    sendPacket(
                                        emptyCompanionPacket(FfiAetherCompanionKind.WEBCAM_JPEG_FRAME).apply {
                                            seq = seqNum
                                            width = outW.toUShort()
                                            height = outH.toUShort()
                                            this.jpegBytes = jpegBytes
                                        },
                                    )
                                }
                            } catch (e: Exception) {
                                if (e is CancellationException) throw e
                            } finally {
                                webcamFrameInFlight.set(false)
                            }
                        }
                    } catch (_: Exception) {
                        // Drop malformed camera frame cleanly without crashing background thread.
                    } finally {
                        runCatching { image.close() }
                        if (!keepInFlight) {
                            webcamFrameInFlight.set(false)
                        }
                    }
                },
                handler,
            )

            try {
                cameraManager.openCamera(
                    selected.cameraId,
                    object : CameraDevice.StateCallback() {
                        override fun onOpened(camera: CameraDevice) {
                            var keepOpen = false
                            synchronized(cameraLock) {
                                if (!webcamActive.get() || closed.get() || imageReader !== reader) {
                                    runCatching { camera.close() }
                                    return
                                }
                                cameraDevice = camera
                                keepOpen = true
                            }
                            if (keepOpen) {
                                createWebcamCaptureSession(camera, reader, fps, handler)
                            }
                        }

                        override fun onDisconnected(camera: CameraDevice) {
                            // Immediately release camera if user opens stock Camera app!
                            runCatching { camera.close() }
                            stopWebcam()
                        }

                        override fun onError(camera: CameraDevice, error: Int) {
                            runCatching { camera.close() }
                            stopWebcam()
                            notifyWebcamUnavailable(error, fromStateCallback = true)
                        }
                    },
                    handler,
                )
            } catch (e: CameraAccessException) {
                openFailureReason = e.reason
            } catch (_: SecurityException) {
                openFailedGeneric = true
            } catch (_: Exception) {
                openFailedGeneric = true
            }
        }

        if (openFailureReason != null || openFailedGeneric) {
            stopWebcam()
            openFailureReason?.let { reason ->
                notifyWebcamUnavailable(reason, fromStateCallback = false)
            }
        }
    }

    private fun createWebcamCaptureSession(
        camera: CameraDevice,
        reader: ImageReader,
        targetFps: Int,
        handler: Handler,
    ) {
        val surface = try {
            reader.surface
        } catch (_: Exception) {
            null
        } ?: run {
            stopWebcam()
            return
        }
        try {
            val requestBuilder = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                addTarget(surface)
                set(
                    CaptureRequest.CONTROL_AF_MODE,
                    CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO,
                )
                set(
                    CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE,
                    Range(minOf(15, targetFps), targetFps),
                )
            }

            @Suppress("DEPRECATION")
            camera.createCaptureSession(
                listOf(surface),
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(session: CameraCaptureSession) {
                        var repeatingErrorReason: Int? = null
                        var repeatingFailedGeneric = false
                        synchronized(cameraLock) {
                            if (!webcamActive.get() || closed.get() || cameraDevice !== camera) {
                                runCatching { session.close() }
                                return
                            }
                            captureSession = session
                            try {
                                session.setRepeatingRequest(requestBuilder.build(), null, handler)
                            } catch (e: CameraAccessException) {
                                repeatingErrorReason = e.reason
                            } catch (_: Exception) {
                                repeatingFailedGeneric = true
                            }
                        }
                        if (repeatingErrorReason != null || repeatingFailedGeneric) {
                            stopWebcam()
                            repeatingErrorReason?.let { reason ->
                                notifyWebcamUnavailable(reason, fromStateCallback = false)
                            }
                        }
                    }

                    override fun onConfigureFailed(session: CameraCaptureSession) {
                        runCatching { session.close() }
                        stopWebcam()
                    }
                },
                handler,
            )
        } catch (e: CameraAccessException) {
            stopWebcam()
            notifyWebcamUnavailable(e.reason, fromStateCallback = false)
        } catch (_: Exception) {
            stopWebcam()
        }
    }

    fun stopWebcam() {
        webcamActive.set(false)
        val sessionToClose: CameraCaptureSession?
        val cameraToClose: CameraDevice?
        val readerToClose: ImageReader?
        val threadToQuit: HandlerThread?
        synchronized(cameraLock) {
            sessionToClose = captureSession
            captureSession = null
            cameraToClose = cameraDevice
            cameraDevice = null
            readerToClose = imageReader
            imageReader = null
            cameraHandler = null
            threadToQuit = cameraThread
            cameraThread = null
            nv21ScratchBuffer = null
        }
        runCatching { sessionToClose?.close() }
        runCatching { cameraToClose?.close() }
        runCatching { readerToClose?.setOnImageAvailableListener(null, null) }
        runCatching { readerToClose?.close() }
        runCatching { threadToQuit?.quitSafely() }
        webcamFrameInFlight.set(false)
    }

    private data class SelectedWebcamCamera(
        val cameraId: String,
        val size: Size,
        val sensorOrientation: Int,
        val isFrontFacing: Boolean,
    )

    private fun selectWebcamCamera(
        cameraManager: CameraManager,
        preferFront: Boolean,
        maxDim: Int,
    ): SelectedWebcamCamera? {
        val ids = try {
            cameraManager.cameraIdList
        } catch (e: CameraAccessException) {
            throw e
        } catch (_: Exception) {
            return null
        }
        if (ids.isEmpty()) return null

        val desiredFacing = if (preferFront) {
            CameraCharacteristics.LENS_FACING_FRONT
        } else {
            CameraCharacteristics.LENS_FACING_BACK
        }

        var fallbackCandidate: SelectedWebcamCamera? = null
        for (id in ids) {
            val candidate = try {
                val chars = cameraManager.getCameraCharacteristics(id)
                val facing = chars.get(CameraCharacteristics.LENS_FACING)
                val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP) ?: continue
                val sizes = map.getOutputSizes(ImageFormat.YUV_420_888) ?: continue
                val bestSize = chooseBestYuvSize(sizes, maxDim) ?: continue
                val sensorOrientation = chars.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0
                val entry = SelectedWebcamCamera(
                    cameraId = id,
                    size = bestSize,
                    sensorOrientation = ((sensorOrientation % 360) + 360) % 360,
                    isFrontFacing = facing == CameraCharacteristics.LENS_FACING_FRONT,
                )
                if (facing == desiredFacing) {
                    return entry
                }
                entry
            } catch (_: CameraAccessException) {
                continue
            } catch (_: Exception) {
                continue
            }
            if (fallbackCandidate == null) {
                fallbackCandidate = candidate
            }
        }
        return fallbackCandidate
    }

    private fun chooseBestYuvSize(sizes: Array<Size>, maxDim: Int): Size? {
        val valid = sizes.filter { s ->
            s.width >= 240 &&
                s.height >= 180 &&
                s.width % 2 == 0 &&
                s.height % 2 == 0 &&
                max(s.width, s.height) <= maxDim
        }
        val pool = valid.ifEmpty {
            sizes.filter { it.width >= 160 && it.height >= 120 && it.width % 2 == 0 && it.height % 2 == 0 }
        }
        if (pool.isEmpty()) return null
        val targetAspect = 16f / 9f
        return pool.maxWithOrNull(
            compareBy<Size> { s ->
                val aspect = s.width.toFloat() / s.height.toFloat()
                if (abs(aspect - targetAspect) <= 0.08f) 1 else 0
            }.thenBy { s -> s.width.toLong() * s.height.toLong() },
        )
    }

    private fun readDisplayRotation(): Int {
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                appContext.display?.rotation ?: readLegacyDisplayRotation()
            } else {
                readLegacyDisplayRotation()
            }
        } catch (_: UnsupportedOperationException) {
            readLegacyDisplayRotation()
        } catch (_: RuntimeException) {
            Surface.ROTATION_0
        }
    }

    @Suppress("DEPRECATION")
    private fun readLegacyDisplayRotation(): Int {
        val wm = appContext.getSystemService(Context.WINDOW_SERVICE) as? WindowManager
        return wm?.defaultDisplay?.rotation ?: Surface.ROTATION_0
    }

    // -------------------------------------------------------------------------
    // VELOX DRIVE — Bidirectional Manifest & Anti-Traversal File Sync
    // -------------------------------------------------------------------------

    private suspend fun handleDriveManifestRequest() {
        driveSyncMutex.withLock {
            if (closed.get()) return
            val root = resolveVeloxDriveRoot(appContext) ?: return
            val entries = try {
                scanDriveDirectoryFfi(root.absolutePath)
            } catch (_: FfiException) {
                return
            } catch (_: LinkageError) {
                return
            }
            sendPacket(
                emptyCompanionPacket(FfiAetherCompanionKind.DRIVE_MANIFEST_REPORT).apply {
                    driveEntries = entries
                },
            )
        }
    }

    private suspend fun handleDriveManifestReport(remoteEntries: List<FfiAetherDriveEntry>) {
        driveSyncMutex.withLock {
            if (closed.get()) return
            val root = resolveVeloxDriveRoot(appContext) ?: return
            val localEntries = try {
                scanDriveDirectoryFfi(root.absolutePath)
            } catch (_: FfiException) {
                return
            } catch (_: LinkageError) {
                return
            }
            val plan = try {
                computeDriveSyncPlanFfi(localEntries, remoteEntries)
            } catch (_: LinkageError) {
                return
            }

            var pullIdx = 0
            for (rawPullRel in plan.filesToPull) {
                if (closed.get()) return
                val cleanRel = validateDriveRelPathSafe(rawPullRel) ?: continue
                if (pullIdx >= DRIVE_PULL_BURST_CAP) {
                    delay(DRIVE_PULL_PACE_MS)
                    if (closed.get()) return
                }
                sendPacket(
                    emptyCompanionPacket(FfiAetherCompanionKind.DRIVE_PULL_FILE).apply {
                        relPath = cleanRel
                    },
                )
                pullIdx += 1
            }

            if (plan.filesToPush.isNotEmpty()) {
                val uploadEntries = ArrayList<FfiUploadEntry>(plan.filesToPush.size)
                for (rawPushRel in plan.filesToPush) {
                    val (safeFile, cleanRel) = resolveContainedDriveFile(root, rawPushRel) ?: continue
                    uploadEntries.add(
                        FfiUploadEntry(
                            localPath = safeFile.absolutePath,
                            relPath = cleanRel,
                        ),
                    )
                }
                if (uploadEntries.isNotEmpty() && !closed.get()) {
                    sendDriveFiles(uploadEntries)
                }
            }
        }
    }

    private suspend fun handleDrivePullFile(rawRelPath: String) {
        driveSyncMutex.withLock {
            if (closed.get()) return
            val root = resolveVeloxDriveRoot(appContext) ?: return
            val (safeFile, cleanRel) = resolveContainedDriveFile(root, rawRelPath) ?: return
            sendDriveFiles(
                listOf(
                    FfiUploadEntry(
                        localPath = safeFile.absolutePath,
                        relPath = cleanRel,
                    ),
                ),
            )
        }
    }

    private fun hasPermission(permission: String): Boolean =
        ContextCompat.checkSelfPermission(appContext, permission) == PackageManager.PERMISSION_GRANTED

    private fun ensurePcNotificationsChannel(manager: NotificationManager) {
        val channel = NotificationChannel(
            CHANNEL_PC_NOTIFICATIONS,
            tr("Notifiche dal PC"),
            NotificationManager.IMPORTANCE_DEFAULT,
        ).apply {
            description = tr("Mostra sul telefono le notifiche inoltrate dal PC Velox collegato.")
        }
        manager.createNotificationChannel(channel)
    }

    private fun ensureBiometricChannel(manager: NotificationManager) {
        val channel = NotificationChannel(
            CHANNEL_BIOMETRIC_UNLOCK,
            tr("Sblocco biometrico Velox"),
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = tr("Richieste di verifica biometrica inviate dal tuo PC Velox.")
        }
        manager.createNotificationChannel(channel)
    }

    private fun ensureWebcamPromptChannel(manager: NotificationManager) {
        val channel = NotificationChannel(
            CHANNEL_WEBCAM_PROMPT,
            tr("Velox Camera"),
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = tr("Richieste di accesso e avvio fotocamera inviate dal tuo PC Velox.")
        }
        manager.createNotificationChannel(channel)
    }

    companion object {
        const val CHANNEL_PC_NOTIFICATIONS = "velox_pc_notifications"
        const val CHANNEL_BIOMETRIC_UNLOCK = "velox_biometric_unlock"
        const val CHANNEL_WEBCAM_PROMPT = "velox_webcam_prompt"
        const val VELOX_DRIVE_DIR_NAME = "VeloxDrive"
        const val VELOX_DRIVE_SYNC_PREFIX = "VeloxDriveSync-"
        internal const val MAX_WEBCAM_JPEG_BYTES = 384 * 1024

        private const val COMPANION_V3_SCHEMA_VERSION: UByte = 1u
        private const val ICON_SIZE_PX = 36
        private const val ICON_FALLBACK_SIZE_PX = 28
        private const val MAX_ICON_PNG_BYTES = 24 * 1024
        private const val ICON_CACHE_MAX_ENTRIES = 96
        private const val MAX_LAUNCHABLE_APPS = 120
        private const val ICON_BURST_CAP = 40
        private const val ICON_STREAM_PACE_MS = 18L
        private const val DRIVE_PULL_BURST_CAP = 32
        private const val DRIVE_PULL_PACE_MS = 85L
        private const val MAX_DRIVE_REL_PATH_BYTES = 240
        private const val BIOMETRIC_NONCE_LEN = 16

        private const val PC_NOTIF_ID_BASE = 48_100
        private const val PC_NOTIF_RING_MASK = 0x1F // 48_100..48_131 (32 slots)
        private const val BIOMETRIC_NOTIF_ID = 48_140
        private const val WEBCAM_PERM_NOTIF_ID = 48_141
        private const val WEBCAM_FG_NOTIF_ID = 48_142
        private const val WEBCAM_STATUS_NOTIF_ID = 48_143

        private const val REQ_OPEN_PC_NOTIFICATION = 48_201
        private const val REQ_BIOMETRIC_UNLOCK = 48_202
        private const val REQ_WEBCAM_PERMISSION = 48_203
        private const val REQ_WEBCAM_FOREGROUND = 48_204

        private val WEBCAM_JPEG_QUALITY_LADDER = intArrayOf(72, 50, 35)
        private val WINDOWS_RESERVED_DEVICE_NAMES = setOf(
            "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$",
            "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
            "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        )

        private val iconCacheLock = Any()
        private val driveCommitLock = Any()
        private val tmpFileSeq = AtomicLong(0L)
        private val iconCache = LruCache<String, ByteArray>(ICON_CACHE_MAX_ENTRIES)
        private val pcNotifRingIndex = AtomicInteger(0)

        private val HEX_CHARS = charArrayOf(
            '0', '1', '2', '3', '4', '5', '6', '7',
            '8', '9', 'a', 'b', 'c', 'd', 'e', 'f',
        )

        fun emptyCompanionPacket(kind: FfiAetherCompanionKind): FfiAetherCompanionPacket =
            FfiAetherCompanionPacket(
                schemaVersion = COMPANION_V3_SCHEMA_VERSION,
                kind = kind,
                packageName = "",
                pngBytes = ByteArray(0),
                callAction = FfiAetherCallControlAction.ANSWER,
                notificationId = "",
                appName = "",
                title = "",
                body = "",
                timestampUnix = 0u,
                enabled = false,
                controllerIdx = 0u,
                apps = emptyList(),
                mirrorWindow = false,
                frontCamera = false,
                maxDim = 0u,
                fps = 0u,
                seq = 0u,
                width = 0u,
                height = 0u,
                jpegBytes = ByteArray(0),
                challengeNonce = ByteArray(0),
                reason = "",
                approved = false,
                driveEntries = emptyList(),
                relPath = "",
            )

        fun resolveVeloxDriveRoot(context: Context): File? {
            val appCtx = context.applicationContext ?: context
            val base = appCtx.getExternalFilesDir(null) ?: appCtx.filesDir ?: return null
            val dir = File(base, VELOX_DRIVE_DIR_NAME)
            if (!dir.exists() && !dir.mkdirs() && !dir.isDirectory) {
                return null
            }
            if (isSymbolicLinkSafe(dir)) {
                return null
            }
            return dir
        }

        internal fun compressWithQualityLadder(
            maxBytes: Int = MAX_WEBCAM_JPEG_BYTES,
            compressAtQuality: (quality: Int) -> ByteArray?,
        ): ByteArray? {
            for (quality in WEBCAM_JPEG_QUALITY_LADDER) {
                val bytes = compressAtQuality(quality) ?: return null
                if (bytes.isEmpty()) return null
                if (bytes.size <= maxBytes) {
                    return bytes
                }
            }
            return null
        }

        internal fun validateDriveRelPathPureKotlin(rawRelPath: String): String? {
            if (rawRelPath.isEmpty()) return null
            if (rawRelPath.toByteArray(Charsets.UTF_8).size > MAX_DRIVE_REL_PATH_BYTES) return null
            if (rawRelPath.any(::isDisallowedDrivePathChar)) return null
            if (rawRelPath.startsWith('/') || rawRelPath.startsWith('\\')) return null
            if (rawRelPath.endsWith('/') || rawRelPath.endsWith('\\')) return null
            if (rawRelPath.any { ch ->
                    ch == ':' || ch == '*' || ch == '?' || ch == '"' || ch == '<' || ch == '>' || ch == '|'
                }
            ) {
                return null
            }

            val normalized = if ('\\' in rawRelPath) {
                rawRelPath.replace('\\', '/')
            } else {
                rawRelPath
            }

            for (seg in normalized.split('/')) {
                if (seg.isEmpty() || seg == "." || seg == "..") return null
                if (seg.endsWith('.') || seg.endsWith(' ') || seg.trim().isEmpty()) return null
                if (seg.startsWith('.')) return null
                val lower = seg.lowercase(Locale.ROOT)
                if (lower.endsWith(".part") || lower.endsWith(".tmp")) return null
                if (isWindowsReservedDeviceStem(seg)) return null
            }
            return normalized
        }

        private fun isDisallowedDrivePathChar(c: Char): Boolean =
            c.isISOControl() ||
                c == '\u00AD' ||
                c == '\u061C' ||
                c in '\u200B'..'\u200F' ||
                c in '\u2028'..'\u202E' ||
                c in '\u2060'..'\u2069' ||
                c == '\uFEFF'

        private fun isWindowsReservedDeviceStem(segment: String): Boolean {
            val stem = segment.substringBefore('.').trimEnd()
            if (stem.uppercase(Locale.ROOT) in WINDOWS_RESERVED_DEVICE_NAMES) {
                return true
            }
            if (stem.length == 4) {
                val prefix = stem.substring(0, 3).uppercase(Locale.ROOT)
                val last = stem[3]
                if ((prefix == "COM" || prefix == "LPT") &&
                    (last == '\u00B9' || last == '\u00B2' || last == '\u00B3')
                ) {
                    return true
                }
            }
            return false
        }

        internal fun validateDriveRelPathSafe(rawRelPath: String): String? {
            val pure = validateDriveRelPathPureKotlin(rawRelPath) ?: return null
            return try {
                validateDriveRelPathFfi(rawRelPath)
            } catch (_: FfiException) {
                null
            } catch (_: LinkageError) {
                pure
            }
        }

        private fun isSymbolicLinkSafe(file: File): Boolean =
            runCatching { Files.isSymbolicLink(file.toPath()) }.getOrDefault(true)

        private fun hasSymlinkInChain(driveRoot: File, cleanRel: String): Boolean {
            var cur = driveRoot
            for (part in cleanRel.split('/')) {
                cur = File(cur, part)
                if (isSymbolicLinkSafe(cur)) {
                    return true
                }
            }
            return false
        }

        internal fun resolveContainedDriveFile(
            driveRoot: File,
            rawRelPath: String,
        ): Pair<File, String>? {
            val cleanRel = validateDriveRelPathSafe(rawRelPath) ?: return null
            if (isSymbolicLinkSafe(driveRoot) || hasSymlinkInChain(driveRoot, cleanRel)) {
                return null
            }
            val rootCanon = try {
                driveRoot.canonicalPath
            } catch (_: Exception) {
                return null
            }
            val rootPrefix = if (rootCanon.endsWith(File.separator)) {
                rootCanon
            } else {
                rootCanon + File.separator
            }
            val candidate = File(driveRoot, cleanRel)
            if (!candidate.exists() || !candidate.isFile) return null
            val candidateCanon = try {
                candidate.canonicalPath
            } catch (_: Exception) {
                return null
            }
            if (!candidateCanon.startsWith(rootPrefix)) {
                return null
            }
            return candidate to cleanRel
        }

        /**
         * Symlink-safe recursive removal of a temporary staging folder: unlinks symbolic links
         * directly without ever descending into linked target directories.
         */
        internal fun deleteStagedTreeSafe(target: File) {
            runCatching {
                val path = target.toPath()
                if (Files.isSymbolicLink(path)) {
                    Files.deleteIfExists(path)
                    return
                }
                if (!target.exists()) return
                if (target.isDirectory) {
                    target.listFiles()?.forEach { child ->
                        deleteStagedTreeSafe(child)
                    }
                }
                if (!Files.deleteIfExists(path)) {
                    target.delete()
                }
            }
        }

        /**
         * Commits an incoming `VeloxDrive` staging folder (`<file_receive_dir>/VeloxDrive/...`)
         * into the private `VeloxDrive` root using a strictly additive, atomic, anti-symlink
         * subfolder merge, then deletes [stagedDir] in `finally` without triggering echo re-sync.
         */
        internal fun commitIncomingVeloxDriveBundle(context: Context, stagedDir: File): Int {
            val driveRoot = try {
                resolveVeloxDriveRoot(context)
            } catch (_: Exception) {
                null
            }
            if (driveRoot == null) {
                deleteStagedTreeSafe(stagedDir)
                return 0
            }
            return commitIncomingVeloxDriveBundle(driveRoot = driveRoot, stagedDir = stagedDir)
        }

        internal fun commitIncomingVeloxDriveBundle(driveRoot: File, stagedDir: File): Int {
            synchronized(driveCommitLock) {
                var preserveDriveRoot = false
                try {
                    if (!stagedDir.exists() || isSymbolicLinkSafe(stagedDir)) {
                        return 0
                    }
                    if (!driveRoot.exists() && !driveRoot.mkdirs() && !driveRoot.isDirectory) {
                        return 0
                    }
                    if (isSymbolicLinkSafe(driveRoot)) {
                        return 0
                    }
                    val canonRoot = try {
                        driveRoot.canonicalPath
                    } catch (_: Exception) {
                        return 0
                    }
                    val stagedCanon = try {
                        stagedDir.canonicalPath
                    } catch (_: Exception) {
                        return 0
                    }
                    if (stagedCanon == canonRoot) {
                        preserveDriveRoot = true
                        return 0
                    }
                    if (!stagedDir.isDirectory) {
                        return 0
                    }

                    val rootPrefix = if (canonRoot.endsWith(File.separator)) {
                        canonRoot
                    } else {
                        canonRoot + File.separator
                    }

                    var committedCount = 0
                    val dirQueue = ArrayDeque<File>()
                    dirQueue.add(stagedDir)

                    while (dirQueue.isNotEmpty()) {
                        val currentDir = dirQueue.removeFirst()
                        if (isSymbolicLinkSafe(currentDir)) continue
                        val children = currentDir.listFiles() ?: continue
                        for (entry in children) {
                            if (isSymbolicLinkSafe(entry)) continue
                            if (entry.isDirectory) {
                                dirQueue.add(entry)
                                continue
                            }
                            if (!entry.isFile) continue

                            val rawRel = try {
                                entry.relativeTo(stagedDir).invariantSeparatorsPath
                            } catch (_: IllegalArgumentException) {
                                continue
                            }
                            val cleanRel = validateDriveRelPathSafe(rawRel) ?: continue
                            if (hasSymlinkInChain(driveRoot, cleanRel)) continue

                            val destFile = File(driveRoot, cleanRel)
                            if (destFile.exists() && destFile.isDirectory) continue

                            val parent = destFile.parentFile ?: continue
                            if (!parent.exists() && !parent.mkdirs() && !parent.isDirectory) {
                                continue
                            }
                            if (isSymbolicLinkSafe(parent) || hasSymlinkInChain(driveRoot, cleanRel)) {
                                continue
                            }
                            val parentCanon = try {
                                parent.canonicalPath
                            } catch (_: Exception) {
                                continue
                            }
                            if (parentCanon != canonRoot && !parentCanon.startsWith(rootPrefix)) {
                                continue
                            }

                            val tmpFile = File(
                                parent,
                                ".vdrv_${System.nanoTime()}_${tmpFileSeq.incrementAndGet()}.tmp",
                            )
                            try {
                                val srcMtime = entry.lastModified()
                                val movedToTmp = try {
                                    Files.move(
                                        entry.toPath(),
                                        tmpFile.toPath(),
                                        StandardCopyOption.REPLACE_EXISTING,
                                    )
                                    true
                                } catch (_: Exception) {
                                    false
                                }
                                if (!movedToTmp) {
                                    entry.inputStream().use { input ->
                                        tmpFile.outputStream().use { output ->
                                            input.copyTo(output, bufferSize = 64 * 1024)
                                            runCatching { output.fd.sync() }
                                        }
                                    }
                                    if (srcMtime > 0L) {
                                        runCatching { tmpFile.setLastModified(srcMtime) }
                                    }
                                }

                                if (isSymbolicLinkSafe(destFile) || (destFile.exists() && destFile.isDirectory)) {
                                    runCatching { Files.deleteIfExists(tmpFile.toPath()) }
                                    continue
                                }

                                val committed = try {
                                    Files.move(
                                        tmpFile.toPath(),
                                        destFile.toPath(),
                                        StandardCopyOption.REPLACE_EXISTING,
                                    )
                                    true
                                } catch (_: Exception) {
                                    if (destFile.exists() && !destFile.isDirectory) {
                                        runCatching { destFile.delete() }
                                    }
                                    tmpFile.renameTo(destFile)
                                }
                                if (committed) {
                                    committedCount += 1
                                } else {
                                    runCatching { Files.deleteIfExists(tmpFile.toPath()) }
                                }
                            } catch (_: Exception) {
                                runCatching { Files.deleteIfExists(tmpFile.toPath()) }
                            }
                        }
                    }
                    return committedCount
                } finally {
                    if (!preserveDriveRoot) {
                        deleteStagedTreeSafe(stagedDir)
                    }
                }
            }
        }

        private fun renderDrawableToPngBounded(
            drawable: android.graphics.drawable.Drawable,
            sizePx: Int,
            maxBytes: Int,
        ): ByteArray? {
            val bitmap = createBitmap(sizePx, sizePx, Bitmap.Config.ARGB_8888)
            return try {
                val canvas = Canvas(bitmap)
                drawable.setBounds(0, 0, sizePx, sizePx)
                drawable.draw(canvas)
                val out = ByteArrayOutputStream(2_048)
                if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)) {
                    null
                } else {
                    out.toByteArray().takeIf { it.isNotEmpty() && it.size <= maxBytes }
                }
            } catch (_: RuntimeException) {
                null
            } finally {
                bitmap.recycle()
            }
        }

        internal fun computeUprightRotationCw(
            sensorOrientation: Int,
            isFrontFacing: Boolean,
            displayRotation: Int,
        ): Int {
            val deviceDeg = when (displayRotation) {
                Surface.ROTATION_90 -> 90
                Surface.ROTATION_180 -> 180
                Surface.ROTATION_270 -> 270
                else -> 0
            }
            val raw = if (isFrontFacing) {
                (sensorOrientation + deviceDeg) % 360
            } else {
                (sensorOrientation - deviceDeg + 360) % 360
            }
            return when (((raw % 360) + 360) % 360) {
                90 -> 90
                180 -> 180
                270 -> 270
                else -> 0
            }
        }

        /**
         * Stride-safe `YUV_420_888` -> clockwise-rotated `NV21` (`Y` + interleaved `V`,`U`)
         * converter respecting arbitrary ISP `rowStride` and `pixelStride` values across
         * Qualcomm, Exynos, Tensor, and MediaTek Camera2 HALs.
         */
        internal fun convertYuv420888ToRotatedNv21(
            image: Image,
            rotationCw: Int,
            dstNv21: ByteArray,
        ): Boolean {
            val planes = image.planes
            if (planes == null || planes.size < 3) return false
            val srcW = image.width
            val srcH = image.height
            if (srcW <= 0 || srcH <= 0 || srcW % 2 != 0 || srcH % 2 != 0) return false

            val swap = rotationCw == 90 || rotationCw == 270
            val outW = if (swap) srcH else srcW
            val outH = if (swap) srcW else srcH
            val yPlaneBytes = outW * outH
            val expectedTotal = yPlaneBytes + yPlaneBytes / 2
            if (dstNv21.size < expectedTotal) return false

            val yPlane = planes[0]
            val uPlane = planes[1]
            val vPlane = planes[2]

            val yBuf = yPlane.buffer
            val uBuf = uPlane.buffer
            val vBuf = vPlane.buffer

            val yRowStride = yPlane.rowStride
            val yPixStride = yPlane.pixelStride
            val uRowStride = uPlane.rowStride
            val uPixStride = uPlane.pixelStride
            val vRowStride = vPlane.rowStride
            val vPixStride = vPlane.pixelStride

            val yLimit = yBuf.limit()
            val uLimit = uBuf.limit()
            val vLimit = vBuf.limit()

            // 1. Copy & rotate Y luma plane
            var dstYIdx = 0
            for (oy in 0 until outH) {
                for (ox in 0 until outW) {
                    val sx: Int
                    val sy: Int
                    when (rotationCw) {
                        90 -> {
                            sx = oy
                            sy = srcH - 1 - ox
                        }

                        180 -> {
                            sx = srcW - 1 - ox
                            sy = srcH - 1 - oy
                        }

                        270 -> {
                            sx = srcW - 1 - oy
                            sy = ox
                        }

                        else -> {
                            sx = ox
                            sy = oy
                        }
                    }
                    val yOffset = sy * yRowStride + sx * yPixStride
                    if (yOffset < 0 || yOffset >= yLimit) return false
                    dstNv21[dstYIdx++] = yBuf.get(yOffset)
                }
            }

            // 2. Copy & rotate 2x2 subsampled V (Cr) and U (Cb) chroma planes into NV21 order
            val srcUvW = srcW / 2
            val srcUvH = srcH / 2
            val outUvW = outW / 2
            val outUvH = outH / 2
            var dstUvIdx = yPlaneBytes
            for (ouy in 0 until outUvH) {
                for (oux in 0 until outUvW) {
                    val sux: Int
                    val suy: Int
                    when (rotationCw) {
                        90 -> {
                            sux = ouy
                            suy = srcUvH - 1 - oux
                        }

                        180 -> {
                            sux = srcUvW - 1 - oux
                            suy = srcUvH - 1 - ouy
                        }

                        270 -> {
                            sux = srcUvW - 1 - ouy
                            suy = oux
                        }

                        else -> {
                            sux = oux
                            suy = ouy
                        }
                    }
                    val vOffset = suy * vRowStride + sux * vPixStride
                    val uOffset = suy * uRowStride + sux * uPixStride
                    if (vOffset < 0 || vOffset >= vLimit || uOffset < 0 || uOffset >= uLimit) {
                        return false
                    }
                    dstNv21[dstUvIdx++] = vBuf.get(vOffset)
                    dstNv21[dstUvIdx++] = uBuf.get(uOffset)
                }
            }
            return true
        }

        internal fun bytesToLowerHex(bytes: ByteArray): String {
            val out = CharArray(bytes.size * 2)
            for (i in bytes.indices) {
                val v = bytes[i].toInt() and 0xFF
                out[i * 2] = HEX_CHARS[v ushr 4]
                out[i * 2 + 1] = HEX_CHARS[v and 0x0F]
            }
            return String(out)
        }
    }
}
