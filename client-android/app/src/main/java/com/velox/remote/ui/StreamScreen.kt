package com.velox.remote.ui

import android.content.ActivityNotFoundException
import android.graphics.SurfaceTexture
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Surface as AndroidSurface
import android.view.TextureView
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.velox.remote.audio.AudioPlayer
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.bridge.ClipboardSync
import com.velox.remote.bridge.FileSyncStorage
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiCodec
import com.velox.remote.ffi.FfiHostTelemetry
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.ffi.FfiSessionStats
import com.velox.remote.input.InputMode
import com.velox.remote.input.KeyMapper
import com.velox.remote.input.TouchControllerState
import com.velox.remote.input.VideoViewportGeometry
import com.velox.remote.input.veloxTouchInput
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.video.HardwareDecoder
import java.util.Locale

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
    var showImeBar by remember { mutableStateOf(false) }
    var showFileTransferSheet by remember(session) { mutableStateOf(false) }
    var smartExcludeEnabled by remember { mutableStateOf(true) }
    var showDisconnectConfirm by remember { mutableStateOf(false) }
    var ctrlSticky by remember(session) { mutableStateOf(false) }
    var altSticky by remember(session) { mutableStateOf(false) }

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

    val mainHandler = remember { Handler(Looper.getMainLooper()) }
    val recoveryState = remember(session) { DecoderRecoveryState() }
    val surfaceHolder = remember(session) { arrayOfNulls<AndroidSurface>(1) }
    val currentVideoSize by rememberUpdatedState(videoSize)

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

    // Keep display awake while streaming.
    DisposableEffect(view) {
        val previous = view.keepScreenOn
        view.keepScreenOn = true
        onDispose {
            view.keepScreenOn = previous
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

    // Lifecycle cleanup: release decoder, audio, sticky keys, and clipboard on ON_STOP and restore on ON_START.
    DisposableEffect(lifecycleOwner, session) {
        var mediaActive = false
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_STOP -> {
                    mediaActive = false
                    recoveryState.cancel(mainHandler)
                    latestReleaseStickyModifiers()
                    session.detachDecoder()
                    session.detachAudioPlayer()
                    session.detachClipboardSync()
                }

                Lifecycle.Event.ON_START -> {
                    if (!mediaActive && !session.isClosed && session.disconnectReason.value == null) {
                        mediaActive = true
                        recoveryState.reset(mainHandler)
                        startAudioAndClipboard()
                        if (!session.hasDecoder) {
                            surfaceHolder[0]?.let { surface ->
                                if (surface.isValid) {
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

    // System back button: exit immediately if disconnected, close sheets/IME first, otherwise confirm disconnect.
    BackHandler {
        when {
            disconnectReason != null -> exitStreamSafely()
            showFileTransferSheet -> showFileTransferSheet = false
            showImeBar -> showImeBar = false
            else -> showDisconnectConfirm = true
        }
    }

    BoxWithConstraints(
        modifier = modifier
            .fillMaxSize()
            .background(Color.Black)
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
        val isAndroidHost = welcome.hostPlatform == FfiPlatform.ANDROID
        val effectiveShowImeBar = showImeBar && !isAndroidHost && disconnectReason == null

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

        // Floating collapsible QuickKeyBar + translucent Stats HUD pill stacked safely below safeDrawing insets
        Column(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth()
                .windowInsetsPadding(
                    WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal),
                )
                .padding(top = 8.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            QuickKeyBar(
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
                onToggleImeBar = { if (!isAndroidHost) showImeBar = it },
                onToggleStatsHud = {
                    val next = !showStatsHud
                    showStatsHud = next
                    VeloxPrefs.setStatsHudEnabled(context, next)
                },
                onSelectQualityProfile = { profile -> session.setQualityProfileSafe(profile) },
                onSendCtrlAltDel = { session.sendCtrlAltDel() },
                displays = displays,
                activeDisplayIndex = activeDisplayIndex,
                audioMuted = audioMuted,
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
                onDisconnectClick = {
                    showImeBar = false
                    showFileTransferSheet = false
                    showDisconnectConfirm = true
                },
                modifier = Modifier.fillMaxWidth(),
            )

            if (showStatsHud) {
                StatsHudBadge(
                    stats = stats,
                    hostTelemetry = hostTelemetry,
                    decodeMs = decodeMs,
                    codec = activeCodec,
                    videoWidth = videoSize.first,
                    videoHeight = videoSize.second,
                    modifier = Modifier.padding(horizontal = 8.dp),
                )
            }
        }

        // Compact IME bar above soft keyboard when toggled on (PC hosts only)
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
                        session.showNotice("Selettore file di sistema non disponibile")
                    }
                },
                onPickProjectFolder = {
                    try {
                        pickProjectFolderLauncher.launch(null)
                    } catch (_: ActivityNotFoundException) {
                        session.showNotice("Selettore cartelle di sistema non disponibile")
                    }
                },
                onNavigateRemoteDir = { path -> session.listRemoteDir(path) },
                onPullRemotePath = { path, smart -> session.pullRemotePath(path, smart) },
                onCancelTransfer = { session.cancelFileTransfer() },
                onDismissTransferStatus = { session.dismissTransferStatus() },
                onOpenReceivedFolder = { savedPath ->
                    if (!FileSyncStorage.openReceivedLocation(context, savedPath)) {
                        session.showNotice(
                            savedPath?.takeIf { it.isNotBlank() }?.let { "Salvato in: $it" }
                                ?: "Cartella Download/Velox",
                        )
                    }
                },
                onDismiss = { showFileTransferSheet = false },
            )
        }

        // Confirm disconnect modal overlay
        if (showDisconnectConfirm && disconnectReason == null) {
            StreamModalOverlay(
                title = "Disconnect Session?",
                body = "End live streaming session with ${session.hostLabel}?",
                primaryLabel = "Disconnect",
                primaryDanger = true,
                onPrimaryClick = {
                    showDisconnectConfirm = false
                    exitStreamSafely()
                },
                secondaryLabel = "Stay Connected",
                onSecondaryClick = { showDisconnectConfirm = false },
            )
        }

        // Remote disconnection overlay
        if (disconnectReason != null) {
            StreamModalOverlay(
                title = "Session Ended",
                body = disconnectReason ?: "Disconnected from host.",
                primaryLabel = "Return to Connect",
                primaryDanger = false,
                onPrimaryClick = exitStreamSafely,
            )
        }
    }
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
    }
    val codecColor = if (codec == FfiCodec.HEVC) VeloxColors.Cyan else VeloxColors.TextMuted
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
