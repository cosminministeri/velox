package com.velox.remote.ui

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.PackageManager
import android.graphics.SurfaceTexture
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Surface as AndroidSurface
import android.view.TextureView
import androidx.core.content.ContextCompat
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.spring
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.IntOffset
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
import com.velox.remote.bridge.ClipboardSync
import com.velox.remote.bridge.FileSyncStorage
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiChromaMode
import com.velox.remote.ffi.FfiCodec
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
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.video.HardwareDecoder
import kotlinx.coroutines.launch
import java.util.Locale
import kotlin.math.hypot
import kotlin.math.roundToInt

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
) {
    val context = LocalContext.current
    val view = LocalView.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val density = LocalDensity.current

    val welcome = session.welcome
    val stats by session.stats.collectAsState()
    val disconnectReason by session.disconnectReason.collectAsState()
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
    val hostVolumePercent by session.hostVolumePercent.collectAsState()
    val hostVolumeMuted by session.hostVolumeMuted.collectAsState()
    val decodeMs by session.decodeMs.collectAsState()
    val fileTransferStatus by session.fileTransferStatus.collectAsState()
    val remoteDirListing by session.remoteDirListing.collectAsState()
    val remoteDirLoading by session.remoteDirLoading.collectAsState()
    val transferNotice by session.transferNotice.collectAsState()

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
    var smartExcludeEnabled by remember { mutableStateOf(true) }
    var showDisconnectConfirm by remember { mutableStateOf(false) }
    var ctrlSticky by remember(session) { mutableStateOf(false) }
    var altSticky by remember(session) { mutableStateOf(false) }
    var handleDockedRight by remember(session) { mutableStateOf(true) }
    var handleVerticalFraction by remember(session) { mutableFloatStateOf(0.10f) }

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
        latestReleaseStickyModifiers()
        onExitStream()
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

    val startAudioAndClipboard: () -> Unit = remember(session, context, welcome.supportsClipboard) {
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
                    )
                    session.attachClipboardSync(clip)
                }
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
                    session.detachClipboardSync()
                }

                Lifecycle.Event.ON_START -> {
                    if (!mediaActive && !session.isClosed && session.disconnectReason.value == null) {
                        mediaActive = true
                        recoveryState.reset(mainHandler)
                        startAudioAndClipboard()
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
            session.detachClipboardSync()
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

    // System back button: exit immediately if disconnected, close panels/sheets/IME first, otherwise confirm disconnect.
    BackHandler {
        when {
            disconnectReason != null -> exitStreamSafely()
            showFileTransferSheet -> showFileTransferSheet = false
            showControlsPanel -> showControlsPanel = false
            showImeBar -> showImeBar = false
            else -> showDisconnectConfirm = true
        }
    }

    val effectiveShowImeBar = showImeBar && disconnectReason == null
    val effectiveShowControlsPanel = showControlsPanel && disconnectReason == null

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(Color.Black),
    ) {
        // Video viewport + multi-touch input + virtual cursor isolated safely away from display cutout / notch
        BoxWithConstraints(
            modifier = Modifier
                .fillMaxSize()
                .windowInsetsPadding(WindowInsets.displayCutout)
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

            LaunchedEffect(geometry) {
                touchState.clampToGeometry(geometry)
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

            // Crisp virtual cursor overlay in Trackpad mode
            if (touchState.inputMode == InputMode.TRACKPAD) {
                VirtualCursorOverlay(
                    cursorPos = touchState.videoNormToScreen(
                        xNorm = touchState.cursorXNorm,
                        yNorm = touchState.cursorYNorm,
                        geometry = geometry,
                    ),
                    isDragging = touchState.isDraggingLeftButton,
                    modifier = Modifier.fillMaxSize(),
                )
            }
        }

        // Optional Stats HUD (hidden by default unless explicitly enabled in Quick Controls / Settings)
        if (showStatsHud && disconnectReason == null) {
            Box(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .windowInsetsPadding(
                        WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal),
                    )
                    .padding(top = 8.dp, start = 8.dp, end = 8.dp),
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

        // Single discreet draggable Velox floating button (+ inline Reset Zoom chip only when zoomed)
        if (disconnectReason == null) {
            FloatingVeloxHandleLayer(
                dockedRight = handleDockedRight,
                verticalFraction = handleVerticalFraction,
                panelOpen = effectiveShowControlsPanel,
                hasActiveBadge = fileTransferStatus.active || ctrlSticky || altSticky || audioMuted || micEnabled,
                micActive = micEnabled,
                isZoomed = touchState.isZoomed,
                zoomScale = touchState.scale,
                onDockChanged = { right, fraction ->
                    handleDockedRight = right
                    handleVerticalFraction = fraction
                },
                onTogglePanel = { showControlsPanel = !showControlsPanel },
                onResetZoom = { touchState.resetZoom() },
                modifier = Modifier.fillMaxSize(),
            )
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
                    contentAlignment = if (handleDockedRight) Alignment.TopEnd else Alignment.TopStart,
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
                            onSendClipboardNow = {
                                session.sendClipboardNow()
                            },
                            hostVolumePercent = hostVolumePercent,
                            hostVolumeMuted = hostVolumeMuted,
                            onSetHostVolume = { level, muted ->
                                session.setHostVolume(level, muted)
                            },
                            onSendPowerAction = { action ->
                                session.sendPowerAction(action)
                            },
                            onSendMediaAction = { action ->
                                session.sendMediaAction(action)
                            },
                            onSendHistoryClip = { text ->
                                session.sendClipboardTextWithNotice(text)
                            },
                            onOpenUrlOnPc = { url ->
                                session.sendOpenUrl(url)
                            },
                            onDisconnectClick = {
                                showImeBar = false
                                showFileTransferSheet = false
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
            visible = transferNotice != null && !effectiveShowImeBar && disconnectReason == null,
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
                shape = RoundedCornerShape(24.dp),
                color = VeloxColors.Obsidian.copy(alpha = 0.92f),
                border = BorderStroke(1.dp, VeloxColors.CyanBorder),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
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
        if (showFileTransferSheet && disconnectReason == null) {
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

        // Confirm disconnect modal overlay
        if (showDisconnectConfirm && disconnectReason == null) {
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

        // Remote disconnection overlay
        if (disconnectReason != null) {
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
private fun FloatingVeloxHandleLayer(
    dockedRight: Boolean,
    verticalFraction: Float,
    panelOpen: Boolean,
    hasActiveBadge: Boolean,
    micActive: Boolean,
    isZoomed: Boolean,
    zoomScale: Float,
    onDockChanged: (dockedRight: Boolean, verticalFraction: Float) -> Unit,
    onTogglePanel: () -> Unit,
    onResetZoom: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val density = LocalDensity.current
    val coroutineScope = rememberCoroutineScope()

    BoxWithConstraints(
        modifier = modifier
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .padding(10.dp),
    ) {
        val handleSizeDp = 48.dp
        val containerW = with(density) { maxWidth.toPx() }.coerceAtLeast(1f)
        val containerH = with(density) { maxHeight.toPx() }.coerceAtLeast(1f)
        val handleSizePx = with(density) { handleSizeDp.toPx() }
        val maxX = (containerW - handleSizePx).coerceAtLeast(0f)
        val maxY = (containerH - handleSizePx).coerceAtLeast(0f)

        var isDragging by remember { mutableStateOf(false) }
        var liveX by remember { mutableFloatStateOf(if (dockedRight) maxX else 0f) }
        var liveY by remember { mutableFloatStateOf((verticalFraction * maxY).coerceIn(0f, maxY)) }
        val snapOffsetX = remember { Animatable(0f) }
        val placedOffset = remember { floatArrayOf(0f, 0f) }

        val latestContainerW by rememberUpdatedState(containerW)
        val latestMaxX by rememberUpdatedState(maxX)
        val latestMaxY by rememberUpdatedState(maxY)
        val latestDockedRight by rememberUpdatedState(dockedRight)
        val latestVerticalFraction by rememberUpdatedState(verticalFraction)
        val latestOnDockChanged by rememberUpdatedState(onDockChanged)
        val latestOnTogglePanel by rememberUpdatedState(onTogglePanel)

        val displayX = if (isDragging) {
            liveX.coerceIn(0f, maxX)
        } else {
            ((if (dockedRight) maxX else 0f) + snapOffsetX.value).coerceIn(0f, maxX)
        }
        val displayY = if (isDragging) {
            liveY.coerceIn(0f, maxY)
        } else {
            (verticalFraction * maxY).coerceIn(0f, maxY)
        }

        // Discreet inline Zoom Reset chip beside the floating handle when zoomed in (> 1.05x)
        AnimatedVisibility(
            visible = isZoomed && !panelOpen && !isDragging,
            enter = fadeIn() + scaleIn(initialScale = 0.92f),
            exit = fadeOut() + scaleOut(targetScale = 0.92f),
            modifier = Modifier
                .align(if (dockedRight) Alignment.TopEnd else Alignment.TopStart)
                .offset { IntOffset(0, displayY.roundToInt()) }
                .padding(
                    end = if (dockedRight) handleSizeDp + 8.dp else 0.dp,
                    start = if (!dockedRight) handleSizeDp + 8.dp else 0.dp,
                ),
        ) {
            val resetZoomDesc = trf("Reimposta zoom da %.1f per", zoomScale)
            Surface(
                onClick = onResetZoom,
                modifier = Modifier
                    .heightIn(min = 48.dp)
                    .semantics {
                        contentDescription = resetZoomDesc
                    },
                shape = RoundedCornerShape(24.dp),
                color = VeloxColors.Obsidian.copy(alpha = 0.84f),
                border = BorderStroke(1.dp, VeloxColors.CyanBorder),
            ) {
                Box(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = String.format(Locale.US, "Reset %.1f×", zoomScale),
                        style = MaterialTheme.typography.labelLarge,
                        color = VeloxColors.CyanOnContainer,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }

        // Single discreet draggable floating handle with automatic left/right edge snap
        val borderColor = when {
            panelOpen || isDragging || hasActiveBadge -> VeloxColors.Cyan
            else -> VeloxColors.Cyan.copy(alpha = 0.62f)
        }
        val bgAlpha = if (panelOpen || isDragging) 0.92f else 0.72f

        val toggleControlsDesc = if (panelOpen) {
            tr("Chiudi controlli Velox")
        } else {
            tr("Apri controlli Velox")
        }
        Surface(
            modifier = Modifier
                .offset {
                    val ox = displayX.roundToInt()
                    val oy = displayY.roundToInt()
                    placedOffset[0] = ox.toFloat()
                    placedOffset[1] = oy.toFloat()
                    IntOffset(ox, oy)
                }
                .size(handleSizeDp)
                .semantics {
                    contentDescription = toggleControlsDesc
                    role = Role.Button
                    onClick {
                        latestOnTogglePanel()
                        true
                    }
                }
                .pointerInput(Unit) {
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        val pointerId = down.id
                        val startHandleX = (
                            (if (latestDockedRight) latestMaxX else 0f) + snapOffsetX.value
                            ).coerceIn(0f, latestMaxX)
                        val startHandleY =
                            (latestVerticalFraction * latestMaxY).coerceIn(0f, latestMaxY)
                        val startParentX = placedOffset[0] + down.position.x
                        val startParentY = placedOffset[1] + down.position.y
                        var currentX = startHandleX
                        var currentY = startHandleY
                        var dragged = false
                        val touchSlop = viewConfiguration.touchSlop

                        while (true) {
                            val event = awaitPointerEvent()
                            val change = event.changes.firstOrNull { it.id == pointerId } ?: break
                            if (!change.pressed) {
                                change.consume()
                                break
                            }
                            val parentX = placedOffset[0] + change.position.x
                            val parentY = placedOffset[1] + change.position.y
                            val totalDx = parentX - startParentX
                            val totalDy = parentY - startParentY

                            if (!dragged && hypot(totalDx, totalDy) > touchSlop) {
                                dragged = true
                                isDragging = true
                            }
                            if (dragged) {
                                currentX = (startHandleX + totalDx).coerceIn(0f, latestMaxX)
                                currentY = (startHandleY + totalDy).coerceIn(0f, latestMaxY)
                                liveX = currentX
                                liveY = currentY
                                change.consume()
                            }
                        }

                        if (!dragged) {
                            latestOnTogglePanel()
                        } else {
                            val targetRight =
                                (currentX + handleSizePx * 0.5f) >= latestContainerW * 0.5f
                            val targetFraction = if (latestMaxY > 0f) {
                                (currentY / latestMaxY).coerceIn(0f, 1f)
                            } else {
                                0f
                            }
                            val edgeX = if (targetRight) latestMaxX else 0f
                            val deltaFromEdge = currentX - edgeX
                            latestOnDockChanged(targetRight, targetFraction)
                            isDragging = false
                            coroutineScope.launch {
                                snapOffsetX.snapTo(deltaFromEdge)
                                snapOffsetX.animateTo(
                                    targetValue = 0f,
                                    animationSpec = spring(
                                        dampingRatio = 0.82f,
                                        stiffness = 520f,
                                    ),
                                )
                            }
                        }
                    }
                },
            shape = CircleShape,
            color = VeloxColors.Obsidian.copy(alpha = bgAlpha),
            border = BorderStroke(1.25.dp, borderColor),
            shadowElevation = 6.dp,
        ) {
            Box(
                modifier = Modifier.fillMaxSize(),
                contentAlignment = Alignment.Center,
            ) {
                Canvas(modifier = Modifier.size(20.dp)) {
                    val vPath = Path().apply {
                        moveTo(size.width * 0.16f, size.height * 0.22f)
                        lineTo(size.width * 0.50f, size.height * 0.80f)
                        lineTo(size.width * 0.84f, size.height * 0.22f)
                    }
                    drawPath(
                        path = vPath,
                        color = if (panelOpen) VeloxColors.Cyan else VeloxColors.TextPrimary,
                        style = Stroke(
                            width = 2.6.dp.toPx(),
                            cap = StrokeCap.Round,
                            join = StrokeJoin.Round,
                        ),
                    )
                }

                if (hasActiveBadge) {
                    Box(
                        modifier = Modifier
                            .align(Alignment.TopEnd)
                            .padding(8.dp)
                            .size(7.dp)
                            .background(if (micActive) VeloxColors.Rose else VeloxColors.Cyan, CircleShape),
                    )
                }
            }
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
    modifier: Modifier = Modifier,
) {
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
        shape = RoundedCornerShape(6.dp),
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
            shape = RoundedCornerShape(18.dp),
            color = VeloxColors.SlateSurface,
            border = BorderStroke(
                width = 1.dp,
                color = if (primaryDanger) VeloxColors.RoseBorder else VeloxColors.SlateBorder,
            ),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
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
                            shape = RoundedCornerShape(12.dp),
                            border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
                            colors = ButtonDefaults.outlinedButtonColors(
                                containerColor = VeloxColors.Obsidian,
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
                        shape = RoundedCornerShape(12.dp),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = if (primaryDanger) VeloxColors.Rose else VeloxColors.Cyan,
                            contentColor = if (primaryDanger) Color(0xFF2A090D) else VeloxColors.CyanDeep,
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
