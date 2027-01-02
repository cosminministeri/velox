package com.velox.remote.ui

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.SurfaceTexture
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.HapticFeedbackConstants
import android.view.Surface as AndroidSurface
import android.view.TextureView
import androidx.core.content.ContextCompat
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.velox.remote.audio.AudioPlayer
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.bridge.ActiveLaserPing
import com.velox.remote.bridge.ClipboardSync
import com.velox.remote.bridge.FileSyncStorage
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiCodec
import com.velox.remote.ffi.FfiCursorShape
import com.velox.remote.ffi.FfiGamepadRumble
import com.velox.remote.ffi.FfiHostTelemetry
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.ffi.FfiQualityProfile
import com.velox.remote.ffi.FfiSessionStats
import com.velox.remote.ffi.GamepadRumbleCallback
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import com.velox.remote.input.GamepadController
import com.velox.remote.input.InputMode
import com.velox.remote.input.KeyMapper
import com.velox.remote.input.TouchControllerState
import com.velox.remote.input.VideoViewportGeometry
import com.velox.remote.input.veloxTouchInput
import com.velox.remote.ui.theme.AetherActivePillBorder
import com.velox.remote.ui.theme.AetherActivePillFill
import com.velox.remote.ui.theme.AetherCardShape
import com.velox.remote.ui.theme.AetherPillShape
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.video.HardwareDecoder
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.util.Locale
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Signals a non-retryable host refusal (e.g. paused host, auth rejection, cert mismatch)
 * during transparent roaming auto-reconnect.
 */
internal class TerminalReconnectException(message: String) : Exception(message)

/**
 * Full-screen hardware-accelerated remote streaming UI.
 *
 * Binds [HardwareDecoder] directly to a native [TextureView], wires [AudioPlayer] and
 * [ClipboardSync], applies frame-locked pinch-to-zoom/pan + trackpad/direct-touch controls, and
 * cleanly releases media resources across `ON_STOP` and screen disposal.
 */
@Composable
fun StreamScreen(
    session: ActiveClientSession,
    onExitStream: () -> Unit,
    modifier: Modifier = Modifier,
    gamepadController: GamepadController? = null,
    isInPipMode: Boolean = false,
    onEnterPip: (() -> Unit)? = null,
    onOpenRemoteController: () -> Unit = {},
    onReconnectAttempt: (suspend () -> Result<ActiveClientSession>)? = null,
    onReconnectSucceeded: (ActiveClientSession) -> Unit = {},
    onReconnectExitWithMessage: (String) -> Unit = { onExitStream() },
) {
    val context = LocalContext.current
    val view = LocalView.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val density = LocalDensity.current

    val welcome = session.welcome
    val stats by session.stats.collectAsState()
    val disconnectReason by session.disconnectReason.collectAsState()
    val lastDisconnectWasNetworkDrop by session.lastDisconnectWasNetworkDrop.collectAsState()
    val qualityProfile by session.qualityProfile.collectAsState()
    val videoSize by session.videoSize.collectAsState()
    val activeCodec by session.activeCodec.collectAsState()
    val displays by session.displays.collectAsState()
    val activeDisplayIndex by session.activeDisplayIndex.collectAsState()
    val hostTelemetry by session.hostTelemetry.collectAsState()
    val audioMuted by session.audioMuted.collectAsState()
    val privacyModeEnabled by session.privacyModeEnabled.collectAsState()
    val chromaMode by session.chromaMode.collectAsState()
    val micEnabled by session.micEnabled.collectAsState()
    val hostMediaState by session.hostMediaState.collectAsState()
    val decodeMs by session.decodeMs.collectAsState()
    val fileTransferStatus by session.fileTransferStatus.collectAsState()
    val remoteDirListing by session.remoteDirListing.collectAsState()
    val remoteDirLoading by session.remoteDirLoading.collectAsState()
    val transferNotice by session.transferNotice.collectAsState()
    val cursorShape by session.cursorShape.collectAsState()
    val laserPings by session.laserPings.collectAsState()

    val cursorBitmapEntry = remember(
        cursorShape?.shapeHash,
        cursorShape?.visible,
        cursorShape?.width,
        cursorShape?.height,
        cursorShape?.hotspotX,
        cursorShape?.hotspotY,
    ) {
        decodeCursorShapeBitmap(cursorShape)
    }

    LaunchedEffect(session, context) {
        session.initializeContext(context)
    }

    val defaultMode = remember(welcome.hostPlatform) {
        if (welcome.hostPlatform == FfiPlatform.ANDROID) {
            InputMode.DIRECT_TOUCH
        } else {
            InputMode.TRACKPAD
        }
    }
    val touchState = remember(session) { TouchControllerState(initialInputMode = defaultMode) }

    var showStatsHud by remember(context) { mutableStateOf(VeloxPrefs.isStatsHudEnabled(context)) }
    var showControlsPanel by remember(session) { mutableStateOf(false) }
    var showImeBar by remember { mutableStateOf(false) }
    var showFileTransferSheet by remember(session) { mutableStateOf(false) }
    var dropActivityTab by remember(session) { mutableStateOf<DropActivityTab?>(null) }
    var smartExcludeEnabled by remember { mutableStateOf(true) }
    var showDisconnectConfirm by remember { mutableStateOf(false) }
    var laserModeEnabled by remember(session) { mutableStateOf(false) }
    var showGamepadOverlay by remember(session) { mutableStateOf(false) }
    val pcRequestedGamepad by session.pcRequestedGamepadMode.collectAsState()

    LaunchedEffect(session, pcRequestedGamepad) {
        when (pcRequestedGamepad) {
            true -> {
                showGamepadOverlay = true
                showImeBar = false
                laserModeEnabled = false
                session.sendNeutralGamepadState(0)
                session.clearPcRequestedGamepadMode()
            }

            false -> {
                showGamepadOverlay = false
                session.sendNeutralGamepadState(0)
                session.clearPcRequestedGamepadMode()
            }

            null -> Unit
        }
    }
    var ctrlSticky by remember(session) { mutableStateOf(false) }
    var altSticky by remember(session) { mutableStateOf(false) }
    var toolbarExpanded by remember(session) { mutableStateOf(true) }
    var toolbarInteractionTick by remember(session) { mutableIntStateOf(0) }

    // Transparent Wi-Fi <-> 5G Roaming Auto-Reconnect state
    var userInitiatedDisconnect by remember(session) { mutableStateOf(false) }
    var reconnectCancelled by remember(session) { mutableStateOf(false) }
    var reconnectExhausted by remember(session) { mutableStateOf(false) }
    var reconnectAttemptNumber by remember(session) { mutableIntStateOf(1) }
    var reconnectActive by remember(session) { mutableStateOf(false) }

    val latestOnReconnectAttempt by rememberUpdatedState(onReconnectAttempt)
    val latestOnReconnectSucceeded by rememberUpdatedState(onReconnectSucceeded)
    val latestOnReconnectExitWithMessage by rememberUpdatedState(onReconnectExitWithMessage)

    val pickFilesLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenMultipleDocuments(),
    ) { uris ->
        if (uris.isNotEmpty()) {
            session.sendFilesFromUris(uris, smartExclude = smartExcludeEnabled)
        }
    }

    val pickProjectFolderLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocumentTree(),
    ) { treeUri ->
        if (treeUri != null) {
            session.sendProjectFolderFromTreeUri(treeUri, smartExclude = smartExcludeEnabled)
        }
    }

    val micPermissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            session.startMicCapture(context)
        } else {
            session.showNotice(tr("Permesso microfono negato"))
        }
    }

    val toggleMicrophone: () -> Unit = {
        if (micEnabled) {
            session.stopMicCapture(notifyUser = true)
        } else if (
            ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED
        ) {
            session.startMicCapture(context)
        } else {
            micPermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    val mainHandler = remember { Handler(Looper.getMainLooper()) }
    val recoveryState = remember(session) { DecoderRecoveryState() }
    val surfaceHolder = remember(session) { arrayOfNulls<AndroidSurface>(1) }
    val currentVideoSize by rememberUpdatedState(videoSize)
    val latestQualityProfile by rememberUpdatedState(qualityProfile)

    val releaseStickyModifiers: () -> Unit = {
        if (ctrlSticky) {
            ctrlSticky = false
            KeyMapper.sendKeyState(session.handle, KeyMapper.LCTRL, pressed = false)
        }
        if (altSticky) {
            altSticky = false
            KeyMapper.sendKeyState(session.handle, KeyMapper.LALT, pressed = false)
        }
    }
    val latestReleaseStickyModifiers by rememberUpdatedState(releaseStickyModifiers)

    val exitStreamSafely: () -> Unit = {
        userInitiatedDisconnect = true
        reconnectActive = false
        latestReleaseStickyModifiers()
        onExitStream()
    }

    val cancelReconnectAndExit: () -> Unit = {
        reconnectCancelled = true
        reconnectActive = false
        latestReleaseStickyModifiers()
        latestOnReconnectExitWithMessage(tr("Riconnessione annullata."))
    }

    val shouldAutoReconnect = disconnectReason != null &&
        lastDisconnectWasNetworkDrop &&
        !userInitiatedDisconnect &&
        !reconnectCancelled &&
        !reconnectExhausted &&
        onReconnectAttempt != null

    // Automatic backoff reconnect (1s -> 2s -> 4s -> 6s) on unexpected Wi-Fi <-> 5G drops ONLY.
    LaunchedEffect(shouldAutoReconnect, session) {
        if (!shouldAutoReconnect) {
            reconnectActive = false
            return@LaunchedEffect
        }
        val factory = latestOnReconnectAttempt
        if (factory == null) {
            reconnectActive = false
            return@LaunchedEffect
        }
        reconnectActive = true
        showControlsPanel = false
        showImeBar = false
        showFileTransferSheet = false
        dropActivityTab = null
        showDisconnectConfirm = false
        laserModeEnabled = false

        for (attempt in 1..RECONNECT_BACKOFF_MS.size) {
            reconnectAttemptNumber = attempt
            delay(RECONNECT_BACKOFF_MS[attempt - 1])
            if (!isActive || reconnectCancelled || userInitiatedDisconnect) {
                return@LaunchedEffect
            }
            val result = try {
                factory.invoke()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Throwable) {
                Result.failure(e)
            }
            if (result.isSuccess) {
                val newSession = result.getOrThrow()
                if (!isActive || reconnectCancelled || userInitiatedDisconnect) {
                    withContext(NonCancellable + Dispatchers.IO) {
                        newSession.closeSession()
                    }
                    return@LaunchedEffect
                }
                reconnectActive = false
                latestReleaseStickyModifiers()
                latestOnReconnectSucceeded(newSession)
                return@LaunchedEffect
            } else {
                val err = result.exceptionOrNull()
                if (err is TerminalReconnectException) {
                    reconnectActive = false
                    reconnectExhausted = true
                    latestReleaseStickyModifiers()
                    latestOnReconnectExitWithMessage(
                        err.message?.takeIf { it.isNotBlank() } ?: tr("Riconnessione non riuscita."),
                    )
                    return@LaunchedEffect
                }
            }
        }

        if (isActive && !reconnectCancelled && !userInitiatedDisconnect) {
            reconnectActive = false
            reconnectExhausted = true
            latestReleaseStickyModifiers()
            latestOnReconnectExitWithMessage(
                tr("Connessione persa: impossibile riconnettersi dopo 4 tentativi."),
            )
        }
    }

    // Ensure sticky modifiers are released whenever StreamScreen leaves composition.
    DisposableEffect(session) {
        onDispose {
            latestReleaseStickyModifiers()
        }
    }

    // Keep display awake and enable transient immersive system bars while streaming.
    DisposableEffect(view, lifecycleOwner) {
        val previousKeepScreenOn = view.keepScreenOn
        view.keepScreenOn = true
        val window = view.context.findStreamActivity()?.window
        val insetsController = window?.let { WindowCompat.getInsetsController(it, view) }
        val previousBehavior = insetsController?.systemBarsBehavior
        val applyImmersive: () -> Unit = {
            if (insetsController != null) {
                insetsController.systemBarsBehavior =
                    WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                insetsController.hide(WindowInsetsCompat.Type.systemBars())
            }
        }
        applyImmersive()
        val resumeObserver = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                applyImmersive()
            }
        }
        lifecycleOwner.lifecycle.addObserver(resumeObserver)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(resumeObserver)
            view.keepScreenOn = previousKeepScreenOn
            if (insetsController != null) {
                if (previousBehavior != null) {
                    insetsController.systemBarsBehavior = previousBehavior
                }
                insetsController.show(WindowInsetsCompat.Type.systemBars())
            }
        }
    }

    val startAudioAndClipboard: () -> ClipboardSync? = remember(session, context, welcome.supportsClipboard) {
        {
            if (!session.isClosed) {
                session.attachAudioPlayer(AudioPlayer())
                if (welcome.supportsClipboard) {
                    val clip = ClipboardSync(
                        context = context.applicationContext ?: context,
                        onLocalClipboardChanged = { localText ->
                            session.sendClipboardSafe(localText)
                        },
                        onLocalClipboardImageChanged = { width, height, pngBytes ->
                            session.sendClipboardImageSafe(width, height, pngBytes)
                        },
                        localDeviceName = session.localDeviceName(),
                    )
                    session.attachClipboardSync(clip)
                    clip
                } else {
                    null
                }
            } else {
                null
            }
        }
    }

    val attachDecoderForSurface: (AndroidSurface) -> Unit = remember(
        session,
        activeCodec,
        mainHandler,
        recoveryState,
        surfaceHolder,
        lifecycleOwner,
    ) {
        lateinit var attach: (AndroidSurface) -> Unit
        lateinit var runRecovery: () -> Unit

        runRecovery = {
            val isStarted = lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
            if (isStarted &&
                !session.isClosed &&
                session.disconnectReason.value == null &&
                !session.hasDecoder
            ) {
                val surface = surfaceHolder[0]
                if (surface != null && surface.isValid) {
                    if (recoveryState.attempts < MAX_DECODER_RECOVERY_ATTEMPTS) {
                        val now = SystemClock.elapsedRealtime()
                        val elapsed = now - recoveryState.lastAttemptMs
                        if (recoveryState.lastAttemptMs > 0L && elapsed < DECODER_RECOVERY_COOLDOWN_MS) {
                            if (recoveryState.pendingRunnable == null) {
                                val delayMs = DECODER_RECOVERY_COOLDOWN_MS - elapsed
                                val runnable = Runnable {
                                    recoveryState.pendingRunnable = null
                                    runRecovery()
                                }
                                recoveryState.pendingRunnable = runnable
                                mainHandler.postDelayed(runnable, delayMs)
                            }
                        } else {
                            recoveryState.cancel(mainHandler)
                            recoveryState.attempts += 1
                            recoveryState.lastAttemptMs = now
                            attach(surface)
                        }
                    } else {
                        session.requestKeyframeSafe()
                    }
                }
            }
        }

        attach = { surface ->
            if (!session.isClosed && surface.isValid) {
                val (w, h) = currentVideoSize
                var createdDecoder: HardwareDecoder? = null
                val decoder = HardwareDecoder(
                    surface = surface,
                    codec = activeCodec,
                    width = w,
                    height = h,
                    onCodecError = {
                        val current = createdDecoder
                        if (current != null && current.isReady) {
                            session.requestKeyframeSafe()
                        } else {
                            mainHandler.post(runRecovery)
                        }
                    },
                    onVideoSizeChanged = { decodedW, decodedH ->
                        session.updateVideoSize(decodedW, decodedH)
                        mainHandler.post {
                            if (session.hasDecoder) {
                                recoveryState.attempts = 0
                            }
                        }
                    },
                )
                createdDecoder = decoder
                session.attachDecoder(decoder)
                if (decoder.isReady) {
                    session.requestKeyframeSafe(force = true)
                }
            }
        }

        attach
    }
    val latestAttachDecoder by rememberUpdatedState(attachDecoderForSurface)

    // Re-attach HardwareDecoder immediately if the host dynamically falls back (e.g. HEVC -> H.264).
    LaunchedEffect(session, activeCodec) {
        val isStarted = lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
        val surface = surfaceHolder[0]
        if (isStarted &&
            !session.isClosed &&
            session.disconnectReason.value == null &&
            surface != null &&
            surface.isValid &&
            !session.hasDecoder
        ) {
            recoveryState.reset(mainHandler)
            latestAttachDecoder(surface)
        }
    }

    // Apply 120Hz display refresh rate hint on API 30+ whenever Ultra120 is toggled mid-stream.
    LaunchedEffect(session, qualityProfile) {
        applySurfaceFrameRate(surfaceHolder[0], qualityProfile)
    }

    // Stop microphone and controller vibration immediately when remote disconnect arrives.
    LaunchedEffect(disconnectReason) {
        if (disconnectReason != null) {
            session.stopMicCapture()
            gamepadController?.stopAllRumble()
        }
    }

    // Lifecycle cleanup: release mic/rumble on ON_PAUSE and decoder/audio/clipboard on ON_STOP.
    DisposableEffect(lifecycleOwner, session, gamepadController) {
        var mediaActive = false
        var attachedClipboardSync: ClipboardSync? = null
        val attachRumble: () -> Unit = {
            val gc = gamepadController
            if (gc != null && !session.isClosed && session.disconnectReason.value == null) {
                session.setGamepadRumbleCallback(
                    object : GamepadRumbleCallback {
                        override fun onGamepadRumble(rumble: FfiGamepadRumble) {
                            gc.applyRumble(rumble)
                        }
                    },
                )
            }
        }
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_PAUSE -> {
                    session.stopMicCapture()
                    gamepadController?.resetAllStates(session)
                }

                Lifecycle.Event.ON_STOP -> {
                    mediaActive = false
                    recoveryState.cancel(mainHandler)
                    latestReleaseStickyModifiers()
                    session.stopMicCapture()
                    session.setGamepadRumbleCallback(null)
                    gamepadController?.stopAllRumble()
                    session.detachDecoder()
                    session.detachAudioPlayer()
                    val clip = attachedClipboardSync
                    attachedClipboardSync = null
                    if (clip != null) {
                        session.detachClipboardSync(clip)
                    }
                }

                Lifecycle.Event.ON_START -> {
                    if (!mediaActive && !session.isClosed && session.disconnectReason.value == null) {
                        mediaActive = true
                        recoveryState.reset(mainHandler)
                        attachedClipboardSync = startAudioAndClipboard()
                        attachRumble()
                        if (!session.hasDecoder) {
                            surfaceHolder[0]?.let { surface ->
                                if (surface.isValid) {
                                    applySurfaceFrameRate(surface, latestQualityProfile)
                                    latestAttachDecoder(surface)
                                }
                            }
                        }
                    }
                }

                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            mediaActive = false
            recoveryState.cancel(mainHandler)
            session.stopMicCapture()
            session.setGamepadRumbleCallback(null)
            gamepadController?.stopAllRumble()
            session.detachDecoder()
            session.detachAudioPlayer()
            val clip = attachedClipboardSync
            attachedClipboardSync = null
            if (clip != null) {
                session.detachClipboardSync(clip)
            }
        }
    }

    // Guarantee any active TextureView Surface is released after MediaCodec if screen disposes.
    DisposableEffect(surfaceHolder) {
        onDispose {
            recoveryState.cancel(mainHandler)
            session.detachDecoder()
            val surfaceToRelease = surfaceHolder[0]
            surfaceHolder[0] = null
            surfaceToRelease?.release()
        }
    }

    // System back button: cancel reconnect or exit if disconnected, close panels/sheets/IME/Laser first, otherwise confirm disconnect.
    BackHandler {
        when {
            reconnectActive || shouldAutoReconnect -> cancelReconnectAndExit()
            disconnectReason != null -> exitStreamSafely()
            dropActivityTab != null -> dropActivityTab = null
            showFileTransferSheet -> showFileTransferSheet = false
            showControlsPanel -> showControlsPanel = false
            showImeBar -> showImeBar = false
            showGamepadOverlay -> showGamepadOverlay = false
            laserModeEnabled -> laserModeEnabled = false
            else -> showDisconnectConfirm = true
        }
    }

    LaunchedEffect(isInPipMode) {
        if (isInPipMode) {
            latestReleaseStickyModifiers()
            showControlsPanel = false
            showImeBar = false
            showFileTransferSheet = false
            dropActivityTab = null
            showDisconnectConfirm = false
            if (touchState.isZoomed) {
                touchState.resetZoom()
            }
        }
    }

    val effectiveShowImeBar = showImeBar && !isInPipMode && disconnectReason == null
    val effectiveShowControlsPanel = showControlsPanel && !isInPipMode && disconnectReason == null
    val isReconnectingOverlay = reconnectActive || shouldAutoReconnect

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(Color.Black),
    ) {
        // Video viewport + multi-touch input + virtual cursor isolated safely away from display cutout / notch
        BoxWithConstraints(
            modifier = Modifier
                .fillMaxSize()
                .then(
                    if (isInPipMode) {
                        Modifier
                    } else {
                        Modifier.windowInsetsPadding(WindowInsets.displayCutout)
                    },
                )
                .clipToBounds(),
        ) {
            val viewportWidthPx = with(density) { maxWidth.toPx() }.coerceAtLeast(1f)
            val viewportHeightPx = with(density) { maxHeight.toPx() }.coerceAtLeast(1f)
            val geometry = remember(viewportWidthPx, viewportHeightPx, videoSize) {
                VideoViewportGeometry.compute(
                    viewportWidth = viewportWidthPx,
                    viewportHeight = viewportHeightPx,
                    videoWidth = videoSize.first,
                    videoHeight = videoSize.second,
                )
            }
            val latestGeometry by rememberUpdatedState(geometry)
            val imeZoomState = remember(session) { ImeAutoZoomState() }
            val imeZoomScope = rememberCoroutineScope()
            val imeBottomPx = WindowInsets.ime.getBottom(density)
            val cutoutBottomPx = WindowInsets.displayCutout.getBottom(density)
            val imeBarExtraPx = if (effectiveShowImeBar) with(density) { 68.dp.toPx() } else 0f

            DisposableEffect(imeZoomState) {
                onDispose {
                    imeZoomState.activeAnimJob?.cancel()
                }
            }

            LaunchedEffect(geometry) {
                imeZoomState.isProgrammaticUpdate = true
                try {
                    touchState.clampToGeometry(geometry)
                    if (imeZoomState.autoZoomActive) {
                        imeZoomState.lastAppliedScale = touchState.scale
                        imeZoomState.lastAppliedPanX = touchState.panX
                        imeZoomState.lastAppliedPanY = touchState.panY
                    }
                } finally {
                    imeZoomState.isProgrammaticUpdate = false
                }
            }

            // Detect manual user pinch-to-zoom while IME auto-zoom is active.
            LaunchedEffect(touchState.scale, touchState.panX, touchState.panY) {
                if (imeZoomState.autoZoomActive &&
                    !imeZoomState.isProgrammaticUpdate &&
                    !imeZoomState.userModifiedManually
                ) {
                    val drifted = abs(touchState.scale - imeZoomState.lastAppliedScale) > 0.02f ||
                        abs(touchState.panX - imeZoomState.lastAppliedPanX) > 4f ||
                        abs(touchState.panY - imeZoomState.lastAppliedPanY) > 4f
                    if (drifted) {
                        imeZoomState.userModifiedManually = true
                        imeZoomState.activeAnimJob?.cancel()
                    }
                }
            }

            // Smart Auto-Zoom & Pan when soft keyboard opens (> 120px) and gentle restore when it closes (0px).
            LaunchedEffect(imeBottomPx, effectiveShowImeBar, disconnectReason) {
                if (disconnectReason != null) {
                    imeZoomState.activeAnimJob?.cancel()
                    return@LaunchedEffect
                }
                if (imeBottomPx > IME_AUTO_ZOOM_OPEN_THRESHOLD_PX) {
                    if (!imeZoomState.wasImeOpen) {
                        imeZoomState.wasImeOpen = true
                        imeZoomState.autoZoomActive = true
                        imeZoomState.userModifiedManually = false
                        imeZoomState.savedScale = touchState.scale
                        imeZoomState.savedPanX = touchState.panX
                        imeZoomState.savedPanY = touchState.panY
                        imeZoomState.lastAppliedScale = touchState.scale
                        imeZoomState.lastAppliedPanX = touchState.panX
                        imeZoomState.lastAppliedPanY = touchState.panY
                    }
                    if (imeZoomState.autoZoomActive && !imeZoomState.userModifiedManually) {
                        // Brief settle debounce so Android IME slide-up reaches final keyboard height.
                        delay(90L)
                        if (!imeZoomState.autoZoomActive || imeZoomState.userModifiedManually) {
                            return@LaunchedEffect
                        }
                        val geom = latestGeometry
                        val targetScale = maxOf(imeZoomState.savedScale, IME_AUTO_ZOOM_MIN_SCALE)
                            .coerceAtMost(TouchControllerState.MAX_SCALE)
                        val effectiveImePx = (imeBottomPx - cutoutBottomPx).coerceAtLeast(0).toFloat()
                        val visibleBottomPx = (geom.viewportHeight - effectiveImePx - imeBarExtraPx)
                            .coerceAtLeast(geom.viewportHeight * 0.22f)
                        val targetScreenX = geom.centerX
                        val targetScreenY = visibleBottomPx * 0.5f
                        val unzoomedX = geom.letterboxLeft +
                            touchState.cursorXNorm.coerceIn(0f, 1f) * geom.fittedWidth
                        val unzoomedY = geom.letterboxTop +
                            touchState.cursorYNorm.coerceIn(0f, 1f) * geom.fittedHeight
                        val targetPanX = targetScreenX - geom.centerX -
                            (unzoomedX - geom.centerX) * targetScale
                        val targetPanY = targetScreenY - geom.centerY -
                            (unzoomedY - geom.centerY) * targetScale

                        imeZoomState.activeAnimJob?.cancel()
                        imeZoomState.activeAnimJob = imeZoomScope.launch {
                            animateTouchTransform(
                                touchState = touchState,
                                imeZoomState = imeZoomState,
                                targetScale = targetScale,
                                targetPanX = targetPanX,
                                targetPanY = targetPanY,
                                geometryProvider = { latestGeometry },
                            )
                        }
                    }
                } else if (imeBottomPx == 0 && imeZoomState.wasImeOpen) {
                    imeZoomState.wasImeOpen = false
                    val shouldRestore = imeZoomState.autoZoomActive && !imeZoomState.userModifiedManually
                    val restoreScale = imeZoomState.savedScale
                    val restorePanX = imeZoomState.savedPanX
                    val restorePanY = imeZoomState.savedPanY
                    imeZoomState.autoZoomActive = false
                    imeZoomState.activeAnimJob?.cancel()
                    if (shouldRestore) {
                        imeZoomState.activeAnimJob = imeZoomScope.launch {
                            animateTouchTransform(
                                touchState = touchState,
                                imeZoomState = imeZoomState,
                                targetScale = restoreScale,
                                targetPanX = restorePanX,
                                targetPanY = restorePanY,
                                geometryProvider = { latestGeometry },
                            )
                        }
                    }
                }
            }

            val fittedWidthDp = with(density) { geometry.fittedWidth.toDp() }
            val fittedHeightDp = with(density) { geometry.fittedHeight.toDp() }

            // Hardware-decoded TextureView centered with exact aspect ratio and frame-locked zoom/pan transform
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .graphicsLayer {
                        scaleX = touchState.scale
                        scaleY = touchState.scale
                        translationX = touchState.panX
                        translationY = touchState.panY
                    },
                contentAlignment = Alignment.Center,
            ) {
                AndroidView(
                    factory = { viewContext ->
                        TextureView(viewContext).apply {
                            isOpaque = true
                            surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                                override fun onSurfaceTextureAvailable(
                                    surfaceTexture: SurfaceTexture,
                                    width: Int,
                                    height: Int,
                                ) {
                                    recoveryState.reset(mainHandler)
                                    val previous = surfaceHolder[0]
                                    if (previous != null) {
                                        session.detachDecoder()
                                        surfaceHolder[0] = null
                                        previous.release()
                                    }
                                    val surface = AndroidSurface(surfaceTexture)
                                    surfaceHolder[0] = surface
                                    applySurfaceFrameRate(surface, latestQualityProfile)
                                    latestAttachDecoder(surface)
                                }

                                override fun onSurfaceTextureSizeChanged(
                                    surfaceTexture: SurfaceTexture,
                                    width: Int,
                                    height: Int,
                                ) = Unit

                                override fun onSurfaceTextureDestroyed(
                                    surfaceTexture: SurfaceTexture,
                                ): Boolean {
                                    recoveryState.cancel(mainHandler)
                                    // Must release MediaCodec synchronously before Surface & SurfaceTexture.
                                    session.detachDecoder()
                                    val surfaceToRelease = surfaceHolder[0]
                                    surfaceHolder[0] = null
                                    surfaceToRelease?.release()
                                    return true
                                }

                                override fun onSurfaceTextureUpdated(surfaceTexture: SurfaceTexture) =
                                    Unit
                            }
                        }
                    },
                    modifier = Modifier.size(width = fittedWidthDp, height = fittedHeightDp),
                )
            }

            // Full-viewport multi-touch gesture layer (Trackpad / Direct Touch / Pinch-Zoom / Swipes)
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .veloxTouchInput(
                        state = touchState,
                        session = session.handle,
                        hostPlatform = welcome.hostPlatform,
                        geometryProvider = { latestGeometry },
                        density = density.density,
                        onAltReleased = { altSticky = false },
                    ),
            )

            // 0ms remote host cursor shape (or crisp fallback arrow) in Trackpad mode
            if (!isInPipMode && touchState.inputMode == InputMode.TRACKPAD) {
                val videoPixelScale = (geometry.fittedWidth / videoSize.first.coerceAtLeast(1).toFloat()) *
                    touchState.scale
                VirtualCursorOverlay(
                    cursorPos = touchState.videoNormToScreen(
                        xNorm = touchState.cursorXNorm,
                        yNorm = touchState.cursorYNorm,
                        geometry = geometry,
                    ),
                    isDragging = touchState.isDraggingLeftButton,
                    cursorVisible = cursorShape?.visible ?: true,
                    cursorBitmap = cursorBitmapEntry,
                    videoPixelScale = videoPixelScale,
                    modifier = Modifier.fillMaxSize(),
                )
            }

            // Co-op Laser Pointer tap interceptor (works even in View-Only mode)
            if (!isInPipMode && laserModeEnabled && disconnectReason == null) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .pointerInput(session, laserModeEnabled) {
                            detectTapGestures(
                                onTap = { tapOffset ->
                                    val norm = touchState.screenToVideoNorm(tapOffset, latestGeometry)
                                    val xNorm = (norm.x.coerceIn(0f, 1f) * 65_535f)
                                        .roundToInt()
                                        .coerceIn(0, 65_535)
                                    val yNorm = (norm.y.coerceIn(0f, 1f) * 65_535f)
                                        .roundToInt()
                                        .coerceIn(0, 65_535)
                                    if (session.sendLaserPing(xNorm, yNorm, 0)) {
                                        view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                                    }
                                },
                            )
                        },
                )
            }

            // Co-op Laser Ping expanding ring animations (0% overhead when list is empty)
            if (!isInPipMode && laserPings.isNotEmpty()) {
                LaserPingOverlay(
                    pings = laserPings,
                    touchState = touchState,
                    geometry = geometry,
                    modifier = Modifier.fillMaxSize(),
                )
            }
        }

        // Semi-transparent On-Screen Xbox 360 Gamepad Overlay directly over live PC video
        if (showGamepadOverlay &&
            !isInPipMode &&
            welcome.hostPlatform != FfiPlatform.ANDROID &&
            disconnectReason == null &&
            !isReconnectingOverlay
        ) {
            StreamGamepadOverlay(
                session = session,
                lifecycleOwner = lifecycleOwner,
                modifier = Modifier.fillMaxSize(),
            )
        }

        // Optional Stats HUD (hidden by default unless explicitly enabled in Quick Controls / Settings)
        if (showStatsHud && !isInPipMode && disconnectReason == null) {
            Box(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .windowInsetsPadding(
                        WindowInsets.displayCutout
                            .union(WindowInsets.safeDrawing)
                            .only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal),
                    )
                    .padding(
                        top = if (toolbarExpanded) 62.dp else 28.dp,
                        start = 8.dp,
                        end = 8.dp,
                    ),
                contentAlignment = Alignment.Center,
            ) {
                StatsHudBadge(
                    stats = stats,
                    hostTelemetry = hostTelemetry,
                    decodeMs = decodeMs,
                    codec = activeCodec,
                    videoWidth = videoSize.first,
                    videoHeight = videoSize.second,
                )
            }
        }

        // Auto-hide Floating Toolbar after 3.5s of inactivity, leaving only a discreet 52x6dp top handle
        LaunchedEffect(
            toolbarExpanded,
            toolbarInteractionTick,
            effectiveShowControlsPanel,
            effectiveShowImeBar,
            showFileTransferSheet,
            dropActivityTab,
            isReconnectingOverlay,
        ) {
            if (effectiveShowControlsPanel || showFileTransferSheet || dropActivityTab != null || isReconnectingOverlay) {
                toolbarExpanded = false
                return@LaunchedEffect
            }
            if (!toolbarExpanded) return@LaunchedEffect
            delay(3_500L)
            toolbarExpanded = false
        }

        // Aether / Fluent Glass auto-hiding Floating Toolbar anchored at TopCenter (safe-area & cutout aware)
        if (!isInPipMode && disconnectReason == null && !isReconnectingOverlay) {
            FloatingAetherToolbarLayer(
                expanded = toolbarExpanded && !effectiveShowControlsPanel,
                imeOpen = effectiveShowImeBar,
                showControllerPill = welcome.hostPlatform != FfiPlatform.ANDROID,
                gamepadOverlayEnabled = showGamepadOverlay,
                showGamepadPill = welcome.hostPlatform != FfiPlatform.ANDROID,
                showPipPill = onEnterPip != null,
                hasActiveBadge = fileTransferStatus.active || ctrlSticky || altSticky || audioMuted || micEnabled || laserModeEnabled || showGamepadOverlay,
                micActive = micEnabled,
                isZoomed = touchState.isZoomed && !effectiveShowControlsPanel,
                zoomScale = touchState.scale,
                onReveal = {
                    toolbarExpanded = true
                    toolbarInteractionTick += 1
                },
                onToggleIme = {
                    toolbarInteractionTick += 1
                    showImeBar = !showImeBar
                },
                onToggleGamepad = {
                    toolbarInteractionTick += 1
                    val turningOn = !showGamepadOverlay
                    showGamepadOverlay = turningOn
                    if (turningOn) {
                        showImeBar = false
                        laserModeEnabled = false
                    }
                    session.sendNeutralGamepadState(0)
                },
                onEnterPip = {
                    toolbarExpanded = false
                    showControlsPanel = false
                    showImeBar = false
                    onEnterPip?.invoke()
                },
                onOpenRemoteController = {
                    toolbarExpanded = false
                    showImeBar = false
                    showControlsPanel = false
                    showGamepadOverlay = false
                    latestReleaseStickyModifiers()
                    onOpenRemoteController()
                },
                onOpenControlsPanel = {
                    toolbarExpanded = false
                    showControlsPanel = true
                },
                onDisconnectClick = {
                    toolbarExpanded = false
                    showImeBar = false
                    showFileTransferSheet = false
                    dropActivityTab = null
                    showDisconnectConfirm = true
                },
                onResetZoom = { touchState.resetZoom() },
                modifier = Modifier.fillMaxSize(),
            )
        }

        // Discreet 1-tap exit pill while Co-op Laser Pointer mode is active
        AnimatedVisibility(
            visible = !isInPipMode && laserModeEnabled && disconnectReason == null && !effectiveShowControlsPanel && !isReconnectingOverlay,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal),
                )
                .padding(top = if (showStatsHud) 48.dp else 12.dp, start = 16.dp, end = 16.dp),
        ) {
            val disableLaserDesc = tr("Disattiva modalità Laser")
            Surface(
                onClick = { laserModeEnabled = false },
                modifier = Modifier
                    .heightIn(min = 44.dp)
                    .semantics { contentDescription = disableLaserDesc },
                shape = AetherPillShape,
                color = VeloxColors.GlassBase.copy(alpha = 0.92f),
                border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
                shadowElevation = 6.dp,
            ) {
                Row(
                    modifier = Modifier
                        .background(FluentGlassElevatedFillBrush)
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(8.dp)
                            .background(VeloxColors.Cyan, CircleShape),
                    )
                    Text(
                        text = tr("Laser attivo · Chiudi"),
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                        color = VeloxColors.CyanOnContainer,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }

        // Quick Controls Panel opened by tapping the floating handle (tap outside to dismiss)
        AnimatedVisibility(
            visible = effectiveShowControlsPanel,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier.fillMaxSize(),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color.Black.copy(alpha = 0.42f))
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                    ) {
                        showControlsPanel = false
                    },
            ) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .windowInsetsPadding(WindowInsets.safeDrawing)
                        .padding(12.dp),
                    contentAlignment = Alignment.TopCenter,
                ) {
                    Box(
                        modifier = Modifier.clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                        ) {
                            // Consume taps inside the panel so they don't dismiss via backdrop.
                        },
                    ) {
                        QuickControlsPanel(
                            hostLabel = session.hostLabel,
                            session = session.handle,
                            hostPlatform = welcome.hostPlatform,
                            touchState = touchState,
                            qualityProfile = qualityProfile,
                            ctrlSticky = ctrlSticky,
                            altSticky = altSticky,
                            showStatsHud = showStatsHud,
                            showImeBar = effectiveShowImeBar,
                            onToggleCtrl = {
                                val next = !ctrlSticky
                                ctrlSticky = next
                                KeyMapper.sendKeyState(session.handle, KeyMapper.LCTRL, pressed = next)
                            },
                            onToggleAlt = {
                                val next = !altSticky
                                altSticky = next
                                KeyMapper.sendKeyState(session.handle, KeyMapper.LALT, pressed = next)
                            },
                            onClearCtrlSticky = { ctrlSticky = false },
                            onClearAltSticky = { altSticky = false },
                            onToggleImeBar = { showImeBar = it },
                            onToggleStatsHud = {
                                val next = !showStatsHud
                                showStatsHud = next
                                VeloxPrefs.setStatsHudEnabled(context, next)
                            },
                            onSelectQualityProfile = { profile ->
                                session.setQualityProfileSafe(profile)
                            },
                            onSendCtrlAltDel = { session.sendCtrlAltDel() },
                            displays = displays,
                            activeDisplayIndex = activeDisplayIndex,
                            audioMuted = audioMuted,
                            privacyModeEnabled = privacyModeEnabled,
                            onTogglePrivacyMode = { enabled -> session.setPrivacyMode(enabled) },
                            micEnabled = micEnabled,
                            onToggleMic = toggleMicrophone,
                            chromaMode = chromaMode,
                            onToggleChromaMode = { mode -> session.setChromaMode(mode) },
                            onSwitchDisplay = { displayIndex -> session.switchDisplay(displayIndex) },
                            onToggleAudioMute = { session.toggleAudioMute() },
                            fileTransferActive = fileTransferStatus.active,
                            onOpenFileTransfer = {
                                showImeBar = false
                                showFileTransferSheet = true
                            },
                            onOpenDrop = {
                                showImeBar = false
                                dropActivityTab = DropActivityTab.DROP
                            },
                            onOpenActivity = {
                                showImeBar = false
                                dropActivityTab = DropActivityTab.ACTIVITY
                            },
                            onSendClipboardNow = {
                                session.sendClipboardNow()
                            },
                            hostMediaState = hostMediaState,
                            onMediaControlV2 = { command, volumePercent, muted ->
                                session.sendMediaControlV2(
                                    command = command,
                                    volumePercent = volumePercent,
                                    muted = muted,
                                )
                            },
                            onSendPowerAction = { action ->
                                session.sendPowerAction(action)
                            },
                            onSendHistoryClip = { text ->
                                session.sendClipboardTextWithNotice(text)
                            },
                            onOpenUrlOnPc = { url ->
                                session.sendOpenUrl(url)
                            },
                            laserModeEnabled = laserModeEnabled,
                            onToggleLaserMode = { laserModeEnabled = !laserModeEnabled },
                            gamepadOverlayEnabled = showGamepadOverlay,
                            onToggleGamepadOverlay = {
                                val turningOn = !showGamepadOverlay
                                showGamepadOverlay = turningOn
                                if (turningOn) {
                                    showImeBar = false
                                    laserModeEnabled = false
                                }
                                session.sendNeutralGamepadState(0)
                            },
                            onEnterPip = onEnterPip,
                            onDisconnectClick = {
                                showImeBar = false
                                showFileTransferSheet = false
                                dropActivityTab = null
                                showDisconnectConfirm = true
                            },
                            onDismiss = { showControlsPanel = false },
                        )
                    }
                }
            }
        }

        // Compact IME bar above soft keyboard when toggled on
        if (effectiveShowImeBar) {
            CompactImeInputBar(
                session = session.handle,
                modifierHeld = ctrlSticky || altSticky,
                ctrlSticky = ctrlSticky,
                altSticky = altSticky,
                onClose = { showImeBar = false },
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .windowInsetsPadding(
                        WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)
                            .union(
                                WindowInsets.ime.union(WindowInsets.navigationBars)
                                    .only(WindowInsetsSides.Bottom),
                            ),
                    ),
            )
        }

        // Non-invasive bottom notice banner for clipboard/file sync events
        AnimatedVisibility(
            visible = !isInPipMode && transferNotice != null && !effectiveShowImeBar && disconnectReason == null,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom + WindowInsetsSides.Horizontal),
                )
                .padding(horizontal = 16.dp, vertical = 14.dp),
        ) {
            Surface(
                onClick = { session.dismissTransferNotice() },
                shape = RoundedCornerShape(22.dp),
                color = VeloxColors.GlassBase.copy(alpha = 0.92f),
                border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
            ) {
                Row(
                    modifier = Modifier
                        .background(FluentGlassElevatedFillBrush)
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(7.dp)
                            .background(VeloxColors.Cyan, CircleShape),
                    )
                    Text(
                        text = transferNotice.orEmpty(),
                        style = MaterialTheme.typography.labelLarge,
                        color = VeloxColors.TextPrimary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }

        // Bidirectional Ag-Sync File & Project Transfer Bottom Sheet
        if (!isInPipMode && showFileTransferSheet && disconnectReason == null) {
            FileTransferSheet(
                transferStatus = fileTransferStatus,
                remoteDirListing = remoteDirListing,
                remoteDirLoading = remoteDirLoading,
                smartExclude = smartExcludeEnabled,
                onSmartExcludeChange = { smartExcludeEnabled = it },
                onPickFiles = {
                    try {
                        pickFilesLauncher.launch(arrayOf("*/*"))
                    } catch (_: ActivityNotFoundException) {
                        session.showNotice(tr("Selettore file di sistema non disponibile"))
                    }
                },
                onPickProjectFolder = {
                    try {
                        pickProjectFolderLauncher.launch(null)
                    } catch (_: ActivityNotFoundException) {
                        session.showNotice(tr("Selettore cartelle di sistema non disponibile"))
                    }
                },
                onNavigateRemoteDir = { path -> session.listRemoteDir(path) },
                onPullRemotePath = { path, smart -> session.pullRemotePath(path, smart) },
                onCancelTransfer = { session.cancelFileTransfer() },
                onDismissTransferStatus = { session.dismissTransferStatus() },
                onOpenReceivedFolder = { savedPath ->
                    if (!FileSyncStorage.openReceivedLocation(context, savedPath)) {
                        session.showNotice(
                            savedPath?.takeIf { it.isNotBlank() }?.let { trf("Salvato in: %s", it) }
                                ?: tr("Cartella Download/Velox"),
                        )
                    }
                },
                onDismiss = { showFileTransferSheet = false },
            )
        }

        // Unified Drop Chat & Activity Feed Bottom Sheet
        val openDropActivityTab = dropActivityTab
        if (!isInPipMode && openDropActivityTab != null && disconnectReason == null) {
            DropAndActivitySheet(
                initialTab = openDropActivityTab,
                activeSession = session,
                onDismiss = { dropActivityTab = null },
            )
        }

        // Transparent Wi-Fi <-> 5G Roaming floating Obsidian Glass reconnect pill
        AnimatedVisibility(
            visible = !isInPipMode && isReconnectingOverlay,
            enter = fadeIn() + scaleIn(initialScale = 0.95f),
            exit = fadeOut() + scaleOut(targetScale = 0.95f),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal),
                )
                .padding(horizontal = 16.dp, vertical = 16.dp),
        ) {
            Surface(
                shape = AetherPillShape,
                color = VeloxColors.GlassBase.copy(alpha = 0.94f),
                border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
                shadowElevation = 10.dp,
            ) {
                Row(
                    modifier = Modifier
                        .background(FluentGlassElevatedFillBrush)
                        .padding(start = 16.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(18.dp),
                        strokeWidth = 2.2.dp,
                        color = VeloxColors.Cyan,
                    )
                    Text(
                        text = trf("Riconnessione in corso… (%d/4)", reconnectAttemptNumber),
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    Surface(
                        onClick = cancelReconnectAndExit,
                        modifier = Modifier.heightIn(min = 44.dp),
                        shape = AetherPillShape,
                        color = VeloxColors.RoseContainer,
                        border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                    ) {
                        Box(
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = tr("Annulla"),
                                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.RoseOnContainer,
                                maxLines = 1,
                                softWrap = false,
                            )
                        }
                    }
                }
            }
        }

        // Confirm disconnect modal overlay
        if (!isInPipMode && showDisconnectConfirm && disconnectReason == null) {
            StreamModalOverlay(
                title = tr("Disconnettere la sessione?"),
                body = trf("Terminare lo streaming attivo con %s?", session.hostLabel),
                primaryLabel = tr("Disconnetti"),
                primaryDanger = true,
                onPrimaryClick = {
                    showDisconnectConfirm = false
                    exitStreamSafely()
                },
                secondaryLabel = tr("Rimani connesso"),
                onSecondaryClick = { showDisconnectConfirm = false },
            )
        }

        // Remote disconnection overlay (only for non-network-drop or exhausted/cancelled disconnects)
        if (disconnectReason != null && !isReconnectingOverlay) {
            StreamModalOverlay(
                title = tr("Sessione terminata"),
                body = disconnectReason ?: tr("Disconnesso dall'host."),
                primaryLabel = tr("Torna alla Home"),
                primaryDanger = false,
                onPrimaryClick = exitStreamSafely,
            )
        }
    }
}

@Composable
private fun FloatingAetherToolbarLayer(
    expanded: Boolean,
    imeOpen: Boolean,
    showControllerPill: Boolean,
    gamepadOverlayEnabled: Boolean,
    showGamepadPill: Boolean,
    showPipPill: Boolean,
    hasActiveBadge: Boolean,
    micActive: Boolean,
    isZoomed: Boolean,
    zoomScale: Float,
    onReveal: () -> Unit,
    onToggleIme: () -> Unit,
    onToggleGamepad: () -> Unit,
    onEnterPip: () -> Unit,
    onOpenRemoteController: () -> Unit,
    onOpenControlsPanel: () -> Unit,
    onDisconnectClick: () -> Unit,
    onResetZoom: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val topSafeInsets = WindowInsets.displayCutout
        .union(WindowInsets.safeDrawing)
        .only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal)

    Box(
        modifier = modifier
            .windowInsetsPadding(topSafeInsets)
            .padding(horizontal = 10.dp, vertical = 4.dp),
    ) {
        // Collapsed state: ultra-discreet 52x6dp translucent glass handle at TopCenter
        AnimatedVisibility(
            visible = !expanded,
            enter = fadeIn(animationSpec = tween(180)),
            exit = fadeOut(animationSpec = tween(140)),
            modifier = Modifier.align(Alignment.TopCenter),
        ) {
            val revealToolbarDesc = tr("Mostra barra rapida Velox")
            Box(
                modifier = Modifier
                    .width(84.dp)
                    .height(28.dp)
                    .semantics {
                        contentDescription = revealToolbarDesc
                        role = Role.Button
                    }
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        onClick = onReveal,
                    ),
                contentAlignment = Alignment.TopCenter,
            ) {
                Row(
                    modifier = Modifier.padding(top = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .width(52.dp)
                            .height(6.dp)
                            .background(
                                color = if (hasActiveBadge) {
                                    VeloxColors.Cyan.copy(alpha = 0.72f)
                                } else {
                                    VeloxColors.TextPrimary.copy(alpha = 0.44f)
                                },
                                shape = RoundedCornerShape(999.dp),
                            ),
                    )
                    if (hasActiveBadge) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .background(
                                    color = if (micActive) VeloxColors.Rose else VeloxColors.Cyan,
                                    shape = CircleShape,
                                ),
                        )
                    }
                }
            }
        }

        // Expanded state: Aether Glass quick-action pill toolbar
        AnimatedVisibility(
            visible = expanded,
            enter = fadeIn(animationSpec = tween(160)) +
                slideInVertically(animationSpec = tween(170)) { -it / 2 },
            exit = fadeOut(animationSpec = tween(160)) +
                slideOutVertically(animationSpec = tween(170)) { -it / 2 },
            modifier = Modifier
                .align(Alignment.TopCenter)
                .padding(top = 2.dp),
        ) {
            Surface(
                shape = AetherPillShape,
                color = VeloxColors.GlassBase.copy(alpha = 0.90f),
                border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
                shadowElevation = 10.dp,
            ) {
                Row(
                    modifier = Modifier
                        .background(FluentGlassElevatedFillBrush)
                        .horizontalScroll(rememberScrollState())
                        .padding(horizontal = 8.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    ToolbarQuickPill(
                        label = tr("Tastiera"),
                        highlighted = imeOpen,
                        onClick = onToggleIme,
                    )
                    if (showControllerPill) {
                        ToolbarQuickPill(
                            label = tr("Controller"),
                            highlighted = false,
                            accentCyan = true,
                            onClick = onOpenRemoteController,
                        )
                    }
                    if (showGamepadPill) {
                        ToolbarQuickPill(
                            label = tr("Gamepad"),
                            highlighted = gamepadOverlayEnabled,
                            onClick = onToggleGamepad,
                        )
                    }
                    if (showPipPill) {
                        ToolbarQuickPill(
                            label = tr("PiP"),
                            highlighted = false,
                            onClick = onEnterPip,
                        )
                    }
                    ToolbarQuickPill(
                        label = tr("Controlli"),
                        highlighted = false,
                        badgeDotColor = if (hasActiveBadge) {
                            if (micActive) VeloxColors.Rose else VeloxColors.Cyan
                        } else {
                            null
                        },
                        onClick = onOpenControlsPanel,
                    )
                    ToolbarQuickPill(
                        label = tr("Disconnetti"),
                        danger = true,
                        onClick = onDisconnectClick,
                    )
                }
            }
        }

        // Discreet Zoom Reset chip at TopEnd when zoomed (> 1.05x)
        AnimatedVisibility(
            visible = isZoomed,
            enter = fadeIn(tween(150)) + scaleIn(tween(150), initialScale = 0.92f),
            exit = fadeOut(tween(140)) + scaleOut(tween(140), targetScale = 0.92f),
            modifier = Modifier
                .align(Alignment.TopEnd)
                .padding(top = if (expanded) 60.dp else 4.dp),
        ) {
            val resetZoomDesc = trf("Reimposta zoom da %.1f per", zoomScale)
            Surface(
                onClick = onResetZoom,
                modifier = Modifier
                    .heightIn(min = 44.dp)
                    .semantics { contentDescription = resetZoomDesc },
                shape = AetherPillShape,
                color = VeloxColors.GlassBase.copy(alpha = 0.92f),
                border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
            ) {
                Box(
                    modifier = Modifier
                        .background(FluentGlassElevatedFillBrush)
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = String.format(Locale.US, "Reset %.1f×", zoomScale),
                        style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                        color = VeloxColors.CyanOnContainer,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

@Composable
private fun ToolbarQuickPill(
    label: String,
    onClick: () -> Unit,
    highlighted: Boolean = false,
    accentCyan: Boolean = false,
    danger: Boolean = false,
    badgeDotColor: Color? = null,
) {
    val containerColor by animateColorAsState(
        targetValue = when {
            danger -> VeloxColors.RoseContainer.copy(alpha = 0.90f)
            highlighted || accentCyan -> AetherActivePillFill
            else -> VeloxColors.GlassBase.copy(alpha = 0.78f)
        },
        animationSpec = tween(150),
        label = "toolbar_pill_bg",
    )
    val textColor by animateColorAsState(
        targetValue = when {
            danger -> VeloxColors.RoseOnContainer
            highlighted || accentCyan -> VeloxColors.CyanOnContainer
            else -> VeloxColors.TextPrimary
        },
        animationSpec = tween(150),
        label = "toolbar_pill_text",
    )
    val borderStroke = when {
        danger -> BorderStroke(1.dp, VeloxColors.RoseBorder)
        highlighted || accentCyan -> BorderStroke(1.dp, AetherActivePillBorder)
        else -> BorderStroke(1.dp, GlassCardBorderBrush)
    }

    Surface(
        onClick = onClick,
        modifier = Modifier.heightIn(min = 44.dp),
        shape = AetherPillShape,
        color = containerColor,
        border = borderStroke,
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (badgeDotColor != null) {
                Box(
                    modifier = Modifier
                        .size(7.dp)
                        .background(badgeDotColor, CircleShape),
                )
            }
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                color = textColor,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

private fun applySurfaceFrameRate(surface: AndroidSurface?, profile: FfiQualityProfile) {
    if (surface == null || !surface.isValid) return
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        val targetFps = if (profile == FfiQualityProfile.ULTRA120) 120f else 60f
        try {
            surface.setFrameRate(
                targetFps,
                AndroidSurface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
            )
        } catch (_: IllegalArgumentException) {
            // Best-effort refresh rate hint.
        } catch (_: IllegalStateException) {
            // Surface already released.
        } catch (_: RuntimeException) {
            // OEM surface compositor fallback.
        }
    }
}

private fun Context.findStreamActivity(): Activity? {
    var current: Context? = this
    while (current is ContextWrapper) {
        if (current is Activity) return current
        current = current.baseContext
    }
    return current as? Activity
}

@Composable
private fun VirtualCursorOverlay(
    cursorPos: Offset,
    isDragging: Boolean,
    cursorVisible: Boolean,
    cursorBitmap: CursorBitmapEntry?,
    videoPixelScale: Float,
    modifier: Modifier = Modifier,
) {
    if (!cursorVisible) return
    Canvas(modifier = modifier) {
        val x = cursorPos.x
        val y = cursorPos.y
        if (!x.isFinite() || !y.isFinite()) return@Canvas

        if (isDragging) {
            drawCircle(
                color = VeloxColors.Cyan.copy(alpha = 0.28f),
                radius = 18.dp.toPx(),
                center = Offset(x, y),
            )
            drawCircle(
                color = VeloxColors.Cyan,
                radius = 18.dp.toPx(),
                center = Offset(x, y),
                style = Stroke(width = 2.dp.toPx()),
            )
        }

        if (cursorBitmap != null) {
            val safeVideoScale = if (videoPixelScale.isFinite() && videoPixelScale > 0f) {
                videoPixelScale
            } else {
                1f
            }
            val drawScale = maxOf(safeVideoScale, density * 0.80f).coerceIn(1f, 3.5f)
            val dstWidth = (cursorBitmap.width * drawScale).roundToInt().coerceAtLeast(1)
            val dstHeight = (cursorBitmap.height * drawScale).roundToInt().coerceAtLeast(1)
            val dstLeft = (x - cursorBitmap.hotspotX * drawScale).roundToInt()
            val dstTop = (y - cursorBitmap.hotspotY * drawScale).roundToInt()
            drawImage(
                image = cursorBitmap.imageBitmap,
                dstOffset = IntOffset(dstLeft, dstTop),
                dstSize = IntSize(dstWidth, dstHeight),
                filterQuality = FilterQuality.Medium,
            )
            return@Canvas
        }

        val s = 18.dp.toPx()
        val arrowPath = Path().apply {
            moveTo(x, y)
            lineTo(x, y + s)
            lineTo(x + s * 0.28f, y + s * 0.72f)
            lineTo(x + s * 0.50f, y + s * 1.10f)
            lineTo(x + s * 0.68f, y + s * 1.00f)
            lineTo(x + s * 0.46f, y + s * 0.64f)
            lineTo(x + s * 0.80f, y + s * 0.64f)
            close()
        }

        drawPath(
            path = arrowPath,
            color = VeloxColors.Obsidian,
            style = Stroke(width = 3.dp.toPx()),
        )
        drawPath(
            path = arrowPath,
            color = if (isDragging) VeloxColors.Cyan else VeloxColors.TextPrimary,
        )
    }
}

@Composable
private fun LaserPingOverlay(
    pings: List<ActiveLaserPing>,
    touchState: TouchControllerState,
    geometry: VideoViewportGeometry,
    modifier: Modifier = Modifier,
) {
    val latestPings by rememberUpdatedState(pings)
    var elapsedNowMs by remember { mutableLongStateOf(SystemClock.elapsedRealtime()) }
    var wallNowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }

    LaunchedEffect(pings) {
        while (isActive) {
            val curElapsed = SystemClock.elapsedRealtime()
            val curWall = System.currentTimeMillis()
            elapsedNowMs = curElapsed
            wallNowMs = curWall
            val anyAlive = latestPings.any { ping ->
                val refNow = if (ping.createdAtMs >= WALL_CLOCK_EPOCH_THRESHOLD_MS) curWall else curElapsed
                (refNow - ping.createdAtMs) < LASER_PING_DURATION_MS
            }
            if (!anyAlive) break
            withFrameNanos { }
        }
    }

    Canvas(modifier = modifier) {
        val curElapsed = elapsedNowMs
        val curWall = wallNowMs
        for (ping in pings) {
            val refNow = if (ping.createdAtMs >= WALL_CLOCK_EPOCH_THRESHOLD_MS) curWall else curElapsed
            val ageMs = (refNow - ping.createdAtMs).coerceAtLeast(0L)
            if (ageMs >= LASER_PING_DURATION_MS) continue

            val progress = (ageMs.toFloat() / LASER_PING_DURATION_MS.toFloat()).coerceIn(0f, 1f)
            val eased = 1f - (1f - progress) * (1f - progress)
            val fade = (1f - progress).coerceIn(0f, 1f)

            val normX = (ping.xNorm.toFloat() / 65_535f).coerceIn(0f, 1f)
            val normY = (ping.yNorm.toFloat() / 65_535f).coerceIn(0f, 1f)
            val screenPos = touchState.videoNormToScreen(normX, normY, geometry)
            if (!screenPos.x.isFinite() || !screenPos.y.isFinite()) continue

            val ringColor = LASER_PING_PALETTE[ping.colorIdx.floorMod(LASER_PING_PALETTE.size)]

            // Soft radial center glow
            val glowRadius = (16.dp + 12.dp * eased).toPx()
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(
                        ringColor.copy(alpha = fade * 0.36f),
                        Color.Transparent,
                    ),
                    center = screenPos,
                    radius = glowRadius.coerceAtLeast(1f),
                ),
                radius = glowRadius,
                center = screenPos,
            )

            // Primary expanding luminous ring
            val outerRadius = (10.dp + 44.dp * eased).toPx()
            val outerStroke = (3.2.dp - 2.0.dp * progress).coerceAtLeast(1.dp).toPx()
            drawCircle(
                color = ringColor.copy(alpha = fade * 0.92f),
                radius = outerRadius,
                center = screenPos,
                style = Stroke(width = outerStroke),
            )

            // Trailing secondary shockwave ring
            if (progress > 0.14f) {
                val p2 = ((progress - 0.14f) / 0.86f).coerceIn(0f, 1f)
                val eased2 = 1f - (1f - p2) * (1f - p2)
                val fade2 = (1f - p2).coerceIn(0f, 1f)
                drawCircle(
                    color = ringColor.copy(alpha = fade2 * 0.65f),
                    radius = (8.dp + 34.dp * eased2).toPx(),
                    center = screenPos,
                    style = Stroke(width = 1.8.dp.toPx()),
                )
            }

            // White-hot core beacon
            val coreFade = (1f - progress * progress).coerceIn(0f, 1f)
            drawCircle(
                color = ringColor.copy(alpha = coreFade),
                radius = (5.5.dp - 2.dp * progress).coerceAtLeast(2.dp).toPx(),
                center = screenPos,
            )
            drawCircle(
                color = Color.White.copy(alpha = coreFade * 0.95f),
                radius = 2.2.dp.toPx(),
                center = screenPos,
            )
        }
    }
}

private class CursorBitmapEntry(
    val imageBitmap: ImageBitmap,
    val width: Int,
    val height: Int,
    val hotspotX: Int,
    val hotspotY: Int,
)

private fun decodeCursorShapeBitmap(shape: FfiCursorShape?): CursorBitmapEntry? {
    if (shape == null || !shape.visible) return null
    val w = shape.width.toInt()
    val h = shape.height.toInt()
    if (w !in 1..64 || h !in 1..64) return null
    val rgba = shape.rgba
    val expectedBytes = w * h * 4
    if (rgba.size != expectedBytes) return null
    val pixelCount = w * h
    val pixels = IntArray(pixelCount)
    var src = 0
    for (i in 0 until pixelCount) {
        val r = rgba[src].toInt() and 0xFF
        val g = rgba[src + 1].toInt() and 0xFF
        val b = rgba[src + 2].toInt() and 0xFF
        val a = rgba[src + 3].toInt() and 0xFF
        pixels[i] = (a shl 24) or (r shl 16) or (g shl 8) or b
        src += 4
    }
    val bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
    bitmap.setPixels(pixels, 0, w, 0, 0, w, h)
    return CursorBitmapEntry(
        imageBitmap = bitmap.asImageBitmap(),
        width = w,
        height = h,
        hotspotX = shape.hotspotX.toInt().coerceIn(0, w - 1),
        hotspotY = shape.hotspotY.toInt().coerceIn(0, h - 1),
    )
}

private class ImeAutoZoomState {
    var wasImeOpen: Boolean = false
    var autoZoomActive: Boolean = false
    var userModifiedManually: Boolean = false
    var isProgrammaticUpdate: Boolean = false
    var savedScale: Float = TouchControllerState.MIN_SCALE
    var savedPanX: Float = 0f
    var savedPanY: Float = 0f
    var lastAppliedScale: Float = TouchControllerState.MIN_SCALE
    var lastAppliedPanX: Float = 0f
    var lastAppliedPanY: Float = 0f
    var activeAnimJob: Job? = null
}

private class ManualPinchAbortException : CancellationException("Manual pinch override")

private fun applyTransformToTouchState(
    touchState: TouchControllerState,
    targetScale: Float,
    targetPanX: Float,
    targetPanY: Float,
    geometry: VideoViewportGeometry,
) {
    val clampedScale = targetScale.coerceIn(
        TouchControllerState.MIN_SCALE,
        TouchControllerState.MAX_SCALE,
    )
    if (clampedScale <= TouchControllerState.MIN_SCALE + 0.001f) {
        touchState.resetZoom()
        return
    }
    val currentScale = touchState.scale.coerceAtLeast(TouchControllerState.MIN_SCALE)
    val zoomFactor = clampedScale / currentScale
    val prevCentroid = Offset(geometry.centerX, geometry.centerY)
    val currCentroid = Offset(
        x = geometry.centerX + targetPanX - touchState.panX * zoomFactor,
        y = geometry.centerY + targetPanY - touchState.panY * zoomFactor,
    )
    touchState.applyPinchAndPan(
        prevCentroid = prevCentroid,
        currCentroid = currCentroid,
        zoomFactor = zoomFactor,
        geometry = geometry,
    )
}

private suspend fun animateTouchTransform(
    touchState: TouchControllerState,
    imeZoomState: ImeAutoZoomState,
    targetScale: Float,
    targetPanX: Float,
    targetPanY: Float,
    geometryProvider: () -> VideoViewportGeometry,
) {
    val startScale = touchState.scale
    val startPanX = touchState.panX
    val startPanY = touchState.panY
    val progress = Animatable(0f)
    imeZoomState.lastAppliedScale = startScale
    imeZoomState.lastAppliedPanX = startPanX
    imeZoomState.lastAppliedPanY = startPanY
    try {
        progress.animateTo(
            targetValue = 1f,
            animationSpec = tween(durationMillis = 240, easing = FastOutSlowInEasing),
        ) {
            val drifted = abs(touchState.scale - imeZoomState.lastAppliedScale) > 0.02f ||
                abs(touchState.panX - imeZoomState.lastAppliedPanX) > 4f ||
                abs(touchState.panY - imeZoomState.lastAppliedPanY) > 4f
            if (drifted) {
                imeZoomState.userModifiedManually = true
                throw ManualPinchAbortException()
            }
            val t = value
            val s = startScale + (targetScale - startScale) * t
            val px = startPanX + (targetPanX - startPanX) * t
            val py = startPanY + (targetPanY - startPanY) * t
            imeZoomState.isProgrammaticUpdate = true
            try {
                applyTransformToTouchState(touchState, s, px, py, geometryProvider())
                imeZoomState.lastAppliedScale = touchState.scale
                imeZoomState.lastAppliedPanX = touchState.panX
                imeZoomState.lastAppliedPanY = touchState.panY
            } finally {
                imeZoomState.isProgrammaticUpdate = false
            }
        }
    } catch (_: ManualPinchAbortException) {
        // User took over with manual pinch-to-zoom.
    } finally {
        imeZoomState.isProgrammaticUpdate = false
    }
}

private fun Int.floorMod(modulus: Int): Int {
    val rem = this % modulus
    return if (rem < 0) rem + modulus else rem
}

@Composable
private fun StatsHudBadge(
    stats: FfiSessionStats?,
    hostTelemetry: FfiHostTelemetry?,
    decodeMs: Float,
    codec: FfiCodec,
    videoWidth: Int,
    videoHeight: Int,
    modifier: Modifier = Modifier,
) {
    val codecLabel = when (codec) {
        FfiCodec.H264 -> "H.264"
        FfiCodec.HEVC -> "HEVC"
        FfiCodec.AV1 -> "AV1"
    }
    val codecColor = when (codec) {
        FfiCodec.AV1 -> VeloxColors.Emerald
        FfiCodec.HEVC -> VeloxColors.Cyan
        FfiCodec.H264 -> VeloxColors.TextMuted
    }
    val shortSide = minOf(videoWidth, videoHeight)
    val resLabel = if (shortSide > 0) "${shortSide}p" else "--"

    val encMs = hostTelemetry?.let { t ->
        when {
            t.encodeUs > 0u -> t.encodeUs.toFloat() / 1000f
            t.captureUs > 0u -> t.captureUs.toFloat() / 1000f
            else -> null
        }
    }?.takeIf { it.isFinite() && it >= 0f }

    val safeDecMs = decodeMs.takeIf { it.isFinite() && it > 0f }
    val safeRtt = stats?.rttMs?.takeIf { it.isFinite() && it >= 0f }
    val rttColor = when {
        safeRtt == null -> VeloxColors.Cyan
        safeRtt < 45f -> VeloxColors.Emerald
        safeRtt < 100f -> VeloxColors.Amber
        else -> VeloxColors.Rose
    }
    val borderColor = if (stats != null) {
        rttColor.copy(alpha = 0.42f)
    } else {
        VeloxColors.SlateBorder
    }

    val zeroCopy = hostTelemetry?.zeroCopy == true
    val fecActive = hostTelemetry?.fecActive == true
    val safeFps = stats?.fps?.takeIf { it.isFinite() && it >= 0f } ?: 0f
    val safeMbps = stats?.let { (it.bitrateKbps.toFloat() / 1000f).takeIf { v -> v.isFinite() && v >= 0f } } ?: 0f
    val safeLoss = stats?.packetLossPct?.takeIf { it.isFinite() && it >= 0f } ?: 0f
    val hudTextStyle = MaterialTheme.typography.labelSmall.copy(
        fontSize = 10.5.sp,
        lineHeight = 13.sp,
        letterSpacing = 0.1.sp,
    )

    BoxWithConstraints(
        modifier = modifier,
        contentAlignment = Alignment.Center,
    ) {
        val compactTwoLine = maxWidth < 460.dp && stats != null

        Surface(
            shape = RoundedCornerShape(if (compactTwoLine) 12.dp else 999.dp),
            color = VeloxColors.Obsidian.copy(alpha = 0.86f),
            border = BorderStroke(1.dp, borderColor),
        ) {
            if (compactTwoLine) {
                val rttVal = safeRtt ?: 0f
                val latencyLine = buildAnnotatedString {
                    if (encMs != null) {
                        withStyle(SpanStyle(color = VeloxColors.TextSecondary)) { append("Enc ") }
                        withStyle(SpanStyle(color = VeloxColors.TextPrimary, fontWeight = FontWeight.SemiBold)) {
                            append(String.format(Locale.US, "%.1fms", encMs))
                        }
                        withStyle(SpanStyle(color = VeloxColors.TextMuted)) { append(" · ") }
                    }
                    withStyle(SpanStyle(color = VeloxColors.TextSecondary)) { append("Dec ") }
                    withStyle(SpanStyle(color = VeloxColors.TextPrimary, fontWeight = FontWeight.SemiBold)) {
                        append(
                            if (safeDecMs != null) {
                                String.format(Locale.US, "%.1fms", safeDecMs)
                            } else {
                                "--"
                            },
                        )
                    }
                    withStyle(SpanStyle(color = VeloxColors.TextMuted)) { append(" · ") }
                    withStyle(SpanStyle(color = VeloxColors.TextSecondary)) { append("Net ") }
                    withStyle(SpanStyle(color = rttColor, fontWeight = FontWeight.Bold)) {
                        append(String.format(Locale.US, "%.0fms", rttVal))
                    }
                }
                val streamLine = buildAnnotatedString {
                    withStyle(SpanStyle(color = VeloxColors.TextPrimary, fontWeight = FontWeight.Medium)) {
                        append(String.format(Locale.US, "%.0ffps · %.1fM", safeFps, safeMbps))
                    }
                    if (safeLoss >= 0.05f) {
                        val lossColor = if (safeLoss >= 1.5f) VeloxColors.Rose else VeloxColors.Amber
                        withStyle(SpanStyle(color = VeloxColors.TextMuted)) { append(" · ") }
                        withStyle(SpanStyle(color = lossColor, fontWeight = FontWeight.SemiBold)) {
                            append(String.format(Locale.US, "%.1f%%", safeLoss))
                        }
                    }
                    withStyle(SpanStyle(color = VeloxColors.TextMuted)) { append(" · ") }
                    withStyle(SpanStyle(color = codecColor, fontWeight = FontWeight.SemiBold)) {
                        append(codecLabel)
                    }
                }

                Column(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .background(rttColor, CircleShape),
                        )
                        Text(
                            text = latencyLine,
                            style = hudTextStyle,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                    ) {
                        Text(
                            text = streamLine,
                            style = hudTextStyle,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        if (zeroCopy) {
                            HudFlagBadge(
                                label = "ZC",
                                containerColor = VeloxColors.EmeraldContainer,
                                borderColor = VeloxColors.EmeraldBorder,
                                textColor = VeloxColors.Emerald,
                            )
                        }
                        if (fecActive) {
                            HudFlagBadge(
                                label = "FEC",
                                containerColor = VeloxColors.CyanContainer,
                                borderColor = VeloxColors.CyanBorder,
                                textColor = VeloxColors.Cyan,
                            )
                        }
                    }
                }
            } else {
                val singleLine = buildAnnotatedString {
                    if (stats != null) {
                        val rttVal = safeRtt ?: 0f
                        if (encMs != null) {
                            withStyle(SpanStyle(color = VeloxColors.TextSecondary)) { append("Enc ") }
                            withStyle(SpanStyle(color = VeloxColors.TextPrimary, fontWeight = FontWeight.SemiBold)) {
                                append(String.format(Locale.US, "%.1fms", encMs))
                            }
                            withStyle(SpanStyle(color = VeloxColors.TextMuted)) { append(" · ") }
                        }
                        withStyle(SpanStyle(color = VeloxColors.TextSecondary)) { append("Dec ") }
                        withStyle(SpanStyle(color = VeloxColors.TextPrimary, fontWeight = FontWeight.SemiBold)) {
                            append(
                                if (safeDecMs != null) {
                                    String.format(Locale.US, "%.1fms", safeDecMs)
                                } else {
                                    "--"
                                },
                            )
                        }
                        withStyle(SpanStyle(color = VeloxColors.TextMuted)) { append(" · ") }
                        withStyle(SpanStyle(color = VeloxColors.TextSecondary)) { append("Net ") }
                        withStyle(SpanStyle(color = rttColor, fontWeight = FontWeight.Bold)) {
                            append(String.format(Locale.US, "%.0fms", rttVal))
                        }
                        withStyle(SpanStyle(color = VeloxColors.TextMuted)) { append(" · ") }
                        withStyle(SpanStyle(color = VeloxColors.TextPrimary, fontWeight = FontWeight.Medium)) {
                            append(String.format(Locale.US, "%.0ffps · %.1fM", safeFps, safeMbps))
                        }
                        if (safeLoss >= 0.05f) {
                            val lossColor = if (safeLoss >= 1.5f) VeloxColors.Rose else VeloxColors.Amber
                            withStyle(SpanStyle(color = VeloxColors.TextMuted)) { append(" · ") }
                            withStyle(SpanStyle(color = lossColor, fontWeight = FontWeight.SemiBold)) {
                                append(String.format(Locale.US, "%.1f%%", safeLoss))
                            }
                        }
                    } else {
                        withStyle(SpanStyle(color = VeloxColors.TextPrimary, fontWeight = FontWeight.Medium)) {
                            append(resLabel)
                        }
                        withStyle(SpanStyle(color = VeloxColors.TextMuted)) { append(" · ") }
                        withStyle(SpanStyle(color = codecColor, fontWeight = FontWeight.SemiBold)) {
                            append(codecLabel)
                        }
                        withStyle(SpanStyle(color = VeloxColors.TextSecondary)) { append(" · Sync…") }
                    }
                }

                Row(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(6.dp)
                            .background(rttColor, CircleShape),
                    )
                    Text(
                        text = singleLine,
                        style = hudTextStyle,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (zeroCopy) {
                        HudFlagBadge(
                            label = "ZC",
                            containerColor = VeloxColors.EmeraldContainer,
                            borderColor = VeloxColors.EmeraldBorder,
                            textColor = VeloxColors.Emerald,
                        )
                    }
                    if (fecActive) {
                        HudFlagBadge(
                            label = "FEC",
                            containerColor = VeloxColors.CyanContainer,
                            borderColor = VeloxColors.CyanBorder,
                            textColor = VeloxColors.Cyan,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun HudFlagBadge(
    label: String,
    containerColor: Color,
    borderColor: Color,
    textColor: Color,
) {
    Surface(
        shape = AetherPillShape,
        color = containerColor,
        border = BorderStroke(1.dp, borderColor),
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall.copy(
                fontSize = 9.5.sp,
                lineHeight = 11.sp,
                fontWeight = FontWeight.Bold,
                letterSpacing = 0.3.sp,
            ),
            color = textColor,
            maxLines = 1,
            softWrap = false,
            modifier = Modifier.padding(horizontal = 5.dp, vertical = 1.dp),
        )
    }
}

@Composable
private fun StreamModalOverlay(
    title: String,
    body: String,
    primaryLabel: String,
    primaryDanger: Boolean,
    onPrimaryClick: () -> Unit,
    secondaryLabel: String? = null,
    onSecondaryClick: (() -> Unit)? = null,
) {
    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black.copy(alpha = 0.72f))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
            ) {
                // Consume background touches so they never leak to the remote desktop.
            }
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .padding(24.dp),
        contentAlignment = Alignment.Center,
    ) {
        Surface(
            modifier = Modifier
                .fillMaxWidth()
                .widthIn(max = 420.dp),
            shape = AetherCardShape,
            color = VeloxColors.GlassBase.copy(alpha = 0.94f),
            border = if (primaryDanger) {
                BorderStroke(1.dp, VeloxColors.RoseBorder)
            } else {
                BorderStroke(1.dp, GlassCardBorderActiveBrush)
            },
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(FluentGlassElevatedFillBrush)
                    .padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.TextPrimary,
                )
                Text(
                    text = body,
                    style = MaterialTheme.typography.bodyMedium,
                    color = VeloxColors.TextSecondary,
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    if (secondaryLabel != null && onSecondaryClick != null) {
                        OutlinedButton(
                            onClick = onSecondaryClick,
                            modifier = Modifier
                                .weight(1f)
                                .heightIn(min = 48.dp),
                            shape = AetherPillShape,
                            border = BorderStroke(1.dp, GlassCardBorderBrush),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
                            colors = ButtonDefaults.outlinedButtonColors(
                                containerColor = VeloxColors.GlassBase.copy(alpha = 0.72f),
                                contentColor = VeloxColors.TextPrimary,
                            ),
                        ) {
                            Text(
                                text = secondaryLabel,
                                style = MaterialTheme.typography.labelLarge,
                                textAlign = TextAlign.Center,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }

                    Button(
                        onClick = onPrimaryClick,
                        modifier = Modifier
                            .weight(1f)
                            .heightIn(min = 48.dp),
                        shape = AetherPillShape,
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = if (primaryDanger) VeloxColors.Rose else VeloxColors.Cyan,
                            contentColor = VeloxColors.CyanDeep,
                        ),
                    ) {
                        Text(
                            text = primaryLabel,
                            style = MaterialTheme.typography.labelLarge,
                            textAlign = TextAlign.Center,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
    }
}

private class DecoderRecoveryState {
    var attempts: Int = 0
    var lastAttemptMs: Long = 0L
    var pendingRunnable: Runnable? = null

    fun cancel(handler: Handler) {
        pendingRunnable = null
        handler.removeCallbacksAndMessages(null)
    }

    fun reset(handler: Handler) {
        cancel(handler)
        attempts = 0
        lastAttemptMs = 0L
    }
}

private const val MAX_DECODER_RECOVERY_ATTEMPTS = 5
private const val DECODER_RECOVERY_COOLDOWN_MS = 400L
private const val IME_AUTO_ZOOM_OPEN_THRESHOLD_PX = 120
private const val IME_AUTO_ZOOM_MIN_SCALE = 1.65f
private const val LASER_PING_DURATION_MS = 1_800L
private const val WALL_CLOCK_EPOCH_THRESHOLD_MS = 1_000_000_000_000L
private val RECONNECT_BACKOFF_MS = longArrayOf(1_000L, 2_000L, 4_000L, 6_000L)
private val LASER_PING_PALETTE = arrayOf(
    Color(0xFF6EB5FF), // Aether Sky
    Color(0xFFFF453A), // Apple Rose
    Color(0xFF32D74B), // Apple Emerald
    Color(0xFFFF9F0A), // Apple Amber
    Color(0xFFBF5AF2), // Apple Violet
    Color(0xFF0A84FF), // Vivid Blue
    Color(0xFFFF375F), // Pink
    Color(0xFFF5F5F7), // Snow
)
