package com.velox.remote.ui

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.os.SystemClock
import android.view.HapticFeedbackConstants
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxHeight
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
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.bridge.ClipboardSync
import com.velox.remote.bridge.HostMediaState
import com.velox.remote.ffi.FfiAetherRemoteInputMode
import com.velox.remote.ffi.FfiGamepadRumble
import com.velox.remote.ffi.FfiGamepadState
import com.velox.remote.ffi.FfiMouseButton
import com.velox.remote.ffi.FfiRemoteMediaAction
import com.velox.remote.ffi.FfiRemotePowerAction
import com.velox.remote.ffi.GamepadRumbleCallback
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import com.velox.remote.input.GamepadController
import com.velox.remote.input.KeyMapper
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.FluentGlassFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.ObsidianCanvasBrush
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxCtaGradient
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.withContext

private val REMOTE_RECONNECT_BACKOFF_MS = longArrayOf(1_000L, 2_000L, 4_000L, 6_000L)
private const val VIRTUAL_STICK_DEADZONE = 0.08f
private const val POWER_CONFIRM_TIMEOUT_MS = 4_000L
private const val TOUCHPAD_TAP_MAX_MS = 260L
private const val TOUCHPAD_TAP_SLOP_DP = 12f
private const val TOUCHPAD_MOUSE_GAIN = 1.35f
private const val TOUCHPAD_SCROLL_STEP_DP = 10f
private const val TOUCHPAD_SCROLL_UNIT_PER_STEP = 28
private const val REMOTE_VOLUME_THROTTLE_MS = 80L

private val XBOX_GREEN = Color(0xFF22C55E)
private val XBOX_RED = Color(0xFFEF4444)
private val XBOX_BLUE = Color(0xFF3B82F6)
private val XBOX_YELLOW = Color(0xFFEAB308)

/**
 * Video-less Aether / Fluent Glass remote controller screen (`0% GPU` on PC):
 * - **Touchpad**: multi-touch trackpad (1-finger move/tap, 2-finger scroll/right-click) + SX/DX + IME/Esc/Win/Appunti
 * - **Telecomando**: tactile circular D-Pad + OK, Back/Home/Alt+Tab/IME, live Media & Volume PC card, 2-tap Lock/Sleep
 * - **Gamepad**: multi-touch Xbox 360 virtual controller (`0x47` QUIC datagrams + local haptics + live PC rumble)
 */
@Composable
fun RemoteControllerScreen(
    session: ActiveClientSession,
    onSwitchToFullStream: () -> Unit,
    onExitSession: () -> Unit,
    modifier: Modifier = Modifier,
    gamepadController: GamepadController? = null,
    onReconnectAttempt: (suspend () -> Result<ActiveClientSession>)? = null,
    onReconnectSucceeded: (ActiveClientSession) -> Unit = {},
    onReconnectExitWithMessage: (String) -> Unit = { onExitSession() },
) {
    val context = LocalContext.current
    val view = LocalView.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val haptic = LocalHapticFeedback.current

    val activeMode by session.remoteInputMode.collectAsState()
    val effectiveTab = when (activeMode) {
        FfiAetherRemoteInputMode.TOUCHPAD_ONLY -> FfiAetherRemoteInputMode.TOUCHPAD_ONLY
        FfiAetherRemoteInputMode.REMOTE_MEDIA -> FfiAetherRemoteInputMode.REMOTE_MEDIA
        FfiAetherRemoteInputMode.GAMEPAD_ONLY -> FfiAetherRemoteInputMode.GAMEPAD_ONLY
        FfiAetherRemoteInputMode.FULL_STREAM -> FfiAetherRemoteInputMode.TOUCHPAD_ONLY
    }
    val hostMediaState by session.hostMediaState.collectAsState()
    val currentRttMs by session.currentRttMs.collectAsState()
    val transferNotice by session.transferNotice.collectAsState()
    val disconnectReason by session.disconnectReason.collectAsState()
    val lastDisconnectWasNetworkDrop by session.lastDisconnectWasNetworkDrop.collectAsState()

    var showImeBar by remember(session) { mutableStateOf(false) }
    var showDisconnectConfirm by remember(session) { mutableStateOf(false) }

    // Transparent Wi-Fi <-> 5G Roaming Auto-Reconnect state
    var userInitiatedDisconnect by remember(session) { mutableStateOf(false) }
    var reconnectCancelled by remember(session) { mutableStateOf(false) }
    var reconnectExhausted by remember(session) { mutableStateOf(false) }
    var reconnectAttemptNumber by remember(session) { mutableIntStateOf(1) }
    var reconnectActive by remember(session) { mutableStateOf(false) }

    val latestOnReconnectAttempt by rememberUpdatedState(onReconnectAttempt)
    val latestOnReconnectSucceeded by rememberUpdatedState(onReconnectSucceeded)
    val latestOnReconnectExitWithMessage by rememberUpdatedState(onReconnectExitWithMessage)

    LaunchedEffect(session, context) {
        session.initializeContext(context)
    }

    // Keep screen awake while acting as a live controller/gamepad.
    DisposableEffect(view) {
        val prevKeepOn = view.keepScreenOn
        view.keepScreenOn = true
        val window = context.findRemoteActivity()?.window
        if (window != null) {
            val controller = WindowCompat.getInsetsController(window, view)
            controller.systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            controller.show(WindowInsetsCompat.Type.systemBars())
        }
        onDispose {
            view.keepScreenOn = prevKeepOn
        }
    }

    // Wire real PC rumble feedback & bidirectional clipboard sync with strict lifecycle cleanup.
    DisposableEffect(lifecycleOwner, session, gamepadController) {
        var resourcesActive = false
        val attachResources: () -> Unit = {
            if (!resourcesActive && !session.isClosed && session.disconnectReason.value == null) {
                resourcesActive = true
                val gc = gamepadController
                if (gc != null) {
                    session.setGamepadRumbleCallback(
                        object : GamepadRumbleCallback {
                            override fun onGamepadRumble(rumble: FfiGamepadRumble) {
                                gc.applyRumble(rumble)
                            }
                        },
                    )
                }
                if (session.welcome.supportsClipboard) {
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
                }
            }
        }
        val detachResources: () -> Unit = {
            resourcesActive = false
            gamepadController?.stopAllRumble()
            session.setGamepadRumbleCallback(null)
            session.detachClipboardSync()
        }
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_START -> attachResources()
                Lifecycle.Event.ON_PAUSE -> {
                    gamepadController?.resetAllStates(session)
                    gamepadController?.stopAllRumble()
                }
                Lifecycle.Event.ON_STOP -> detachResources()
                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        if (lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) {
            attachResources()
        }
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            detachResources()
        }
    }

    val exitSafely: () -> Unit = {
        userInitiatedDisconnect = true
        reconnectActive = false
        showImeBar = false
        onExitSession()
    }

    val cancelReconnectAndExit: () -> Unit = {
        reconnectCancelled = true
        reconnectActive = false
        showImeBar = false
        latestOnReconnectExitWithMessage(tr("Riconnessione annullata."))
    }

    val shouldAutoReconnect = disconnectReason != null &&
        lastDisconnectWasNetworkDrop &&
        !userInitiatedDisconnect &&
        !reconnectCancelled &&
        !reconnectExhausted &&
        onReconnectAttempt != null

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
        showImeBar = false
        showDisconnectConfirm = false

        for (attempt in 1..REMOTE_RECONNECT_BACKOFF_MS.size) {
            reconnectAttemptNumber = attempt
            delay(REMOTE_RECONNECT_BACKOFF_MS[attempt - 1])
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
                latestOnReconnectSucceeded(newSession)
                return@LaunchedEffect
            }
        }
        reconnectActive = false
        reconnectExhausted = true
    }

    val isReconnectingOverlay = reconnectActive && !reconnectCancelled && !userInitiatedDisconnect

    // System back button: cancel reconnect / exit if disconnected, close IME or confirm modal first.
    BackHandler {
        when {
            reconnectActive || shouldAutoReconnect -> cancelReconnectAndExit()
            disconnectReason != null -> exitSafely()
            showImeBar -> showImeBar = false
            showDisconnectConfirm -> showDisconnectConfirm = false
            else -> showDisconnectConfirm = true
        }
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(ObsidianCanvasBrush),
    ) {
        // Subtle Aether ambient top glow
        Canvas(modifier = Modifier.fillMaxSize()) {
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(
                        VeloxColors.Cyan.copy(alpha = 0.12f),
                        Color.Transparent,
                    ),
                    center = Offset(size.width * 0.22f, size.height * 0.08f),
                    radius = size.maxDimension * 0.52f,
                ),
                radius = size.maxDimension * 0.52f,
                center = Offset(size.width * 0.22f, size.height * 0.08f),
            )
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(
                        VeloxColors.Violet.copy(alpha = 0.10f),
                        Color.Transparent,
                    ),
                    center = Offset(size.width * 0.85f, size.height * 0.16f),
                    radius = size.maxDimension * 0.45f,
                ),
                radius = size.maxDimension * 0.45f,
                center = Offset(size.width * 0.85f, size.height * 0.16f),
            )
        }

        val topSafeInsets = WindowInsets.displayCutout
            .union(WindowInsets.safeDrawing)
            .only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal)
        val bottomSafeInsets = WindowInsets.safeDrawing
            .only(WindowInsetsSides.Bottom + WindowInsetsSides.Horizontal)

        Column(
            modifier = Modifier
                .fillMaxSize()
                .windowInsetsPadding(topSafeInsets)
                .then(
                    if (!showImeBar) {
                        Modifier.windowInsetsPadding(bottomSafeInsets)
                    } else {
                        Modifier
                    },
                )
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            RemoteControllerTopBar(
                activeTab = effectiveTab,
                rttMs = currentRttMs,
                onSelectTab = { nextTab ->
                    if (nextTab != effectiveTab) {
                        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                        if (nextTab == FfiAetherRemoteInputMode.GAMEPAD_ONLY) {
                            showImeBar = false
                        }
                        session.setRemoteInputMode(nextTab)
                    }
                },
                onSwitchToFullStream = {
                    haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    showImeBar = false
                    onSwitchToFullStream()
                },
                onDisconnectClick = { showDisconnectConfirm = true },
            )

            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth(),
            ) {
                when (effectiveTab) {
                    FfiAetherRemoteInputMode.TOUCHPAD_ONLY -> {
                        TouchpadControllerTab(
                            session = session,
                            imeOpen = showImeBar,
                            onToggleIme = { showImeBar = !showImeBar },
                            onSendClipboard = { session.sendClipboardNow(context) },
                        )
                    }

                    FfiAetherRemoteInputMode.REMOTE_MEDIA -> {
                        MediaRemoteControllerTab(
                            session = session,
                            hostMediaState = hostMediaState,
                            imeOpen = showImeBar,
                            onToggleIme = { showImeBar = !showImeBar },
                        )
                    }

                    FfiAetherRemoteInputMode.GAMEPAD_ONLY -> {
                        VirtualGamepadControllerTab(
                            session = session,
                            lifecycleOwner = lifecycleOwner,
                        )
                    }

                    FfiAetherRemoteInputMode.FULL_STREAM -> Unit
                }
            }
        }

        // Compact IME bar above soft keyboard when toggled on from Touchpad or Telecomando
        if (showImeBar && disconnectReason == null) {
            CompactImeInputBar(
                session = session.handle,
                modifierHeld = false,
                ctrlSticky = false,
                altSticky = false,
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

        // Non-invasive notice toast (clipboard sent, Lock/Sleep confirmation, etc.)
        AnimatedVisibility(
            visible = transferNotice != null && !showImeBar && disconnectReason == null,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .windowInsetsPadding(bottomSafeInsets)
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

        // Reconnect pill on transient Wi-Fi <-> 5G drop
        AnimatedVisibility(
            visible = isReconnectingOverlay,
            enter = fadeIn() + scaleIn(initialScale = 0.95f),
            exit = fadeOut() + scaleOut(targetScale = 0.95f),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .windowInsetsPadding(topSafeInsets)
                .padding(horizontal = 16.dp, vertical = 56.dp),
        ) {
            Surface(
                shape = RoundedCornerShape(999.dp),
                color = VeloxColors.GlassCard.copy(alpha = 0.95f),
                border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
                shadowElevation = 10.dp,
            ) {
                Row(
                    modifier = Modifier.padding(start = 16.dp, end = 8.dp, top = 6.dp, bottom = 6.dp),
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
                        modifier = Modifier.heightIn(min = 38.dp),
                        shape = RoundedCornerShape(999.dp),
                        color = VeloxColors.RoseContainer,
                        border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                    ) {
                        Box(
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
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

        // Disconnect confirmation modal
        if (showDisconnectConfirm && disconnectReason == null) {
            RemoteModalDialog(
                title = tr("Disconnettere la sessione?"),
                body = trf("Terminare il controllo remoto con %s?", session.hostLabel),
                primaryLabel = tr("Disconnetti"),
                primaryDanger = true,
                onPrimaryClick = {
                    showDisconnectConfirm = false
                    exitSafely()
                },
                secondaryLabel = tr("Rimani connesso"),
                onSecondaryClick = { showDisconnectConfirm = false },
            )
        }

        // Remote disconnect overlay
        if (disconnectReason != null && !isReconnectingOverlay) {
            RemoteModalDialog(
                title = tr("Sessione terminata"),
                body = disconnectReason ?: tr("Disconnesso dall'host."),
                primaryLabel = tr("Torna alla Home"),
                primaryDanger = false,
                onPrimaryClick = exitSafely,
            )
        }
    }
}

@Composable
private fun RemoteControllerTopBar(
    activeTab: FfiAetherRemoteInputMode,
    rttMs: Int,
    onSelectTab: (FfiAetherRemoteInputMode) -> Unit,
    onSwitchToFullStream: () -> Unit,
    onDisconnectClick: () -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(20.dp),
        color = VeloxColors.GlassBase.copy(alpha = 0.86f),
        border = BorderStroke(1.dp, GlassCardBorderBrush),
        shadowElevation = 6.dp,
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 8.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            ModeSwitcherPill(
                label = tr("Touchpad"),
                selected = activeTab == FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                onClick = { onSelectTab(FfiAetherRemoteInputMode.TOUCHPAD_ONLY) },
            )
            ModeSwitcherPill(
                label = tr("Telecomando"),
                selected = activeTab == FfiAetherRemoteInputMode.REMOTE_MEDIA,
                onClick = { onSelectTab(FfiAetherRemoteInputMode.REMOTE_MEDIA) },
            )
            ModeSwitcherPill(
                label = tr("Gamepad"),
                selected = activeTab == FfiAetherRemoteInputMode.GAMEPAD_ONLY,
                onClick = { onSelectTab(FfiAetherRemoteInputMode.GAMEPAD_ONLY) },
            )

            Spacer(modifier = Modifier.width(2.dp))

            // Instant switch back to live PC screen (zero QUIC disconnect)
            Surface(
                onClick = onSwitchToFullStream,
                modifier = Modifier.heightIn(min = 38.dp),
                shape = RoundedCornerShape(999.dp),
                color = VeloxColors.CyanContainer.copy(alpha = 0.90f),
                border = BorderStroke(1.dp, VeloxColors.CyanBorder),
            ) {
                Box(
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = tr("Schermo PC"),
                        style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.CyanOnContainer,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }

            // Live RTT badge
            Surface(
                shape = RoundedCornerShape(999.dp),
                color = VeloxColors.EmeraldContainer.copy(alpha = 0.78f),
                border = BorderStroke(1.dp, VeloxColors.EmeraldBorder),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 9.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(6.dp)
                            .background(VeloxColors.Emerald, CircleShape),
                    )
                    Text(
                        text = if (rttMs > 0) trf("%d ms", rttMs) else tr("0% GPU"),
                        style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                        color = VeloxColors.EmeraldOnContainer,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }

            // Disconnect X button
            val disconnectDesc = tr("Disconnetti")
            Surface(
                onClick = onDisconnectClick,
                modifier = Modifier
                    .size(38.dp)
                    .semantics {
                        contentDescription = disconnectDesc
                        role = Role.Button
                    },
                shape = CircleShape,
                color = VeloxColors.RoseContainer.copy(alpha = 0.85f),
                border = BorderStroke(1.dp, VeloxColors.RoseBorder),
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Text(
                        text = "✕",
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.RoseOnContainer,
                    )
                }
            }
        }
    }
}

@Composable
private fun ModeSwitcherPill(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val bgColor by animateColorAsState(
        targetValue = if (selected) VeloxColors.Cyan.copy(alpha = 0.22f) else Color.Transparent,
        animationSpec = tween(150),
        label = "mode_pill_bg",
    )
    val textColor by animateColorAsState(
        targetValue = if (selected) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
        animationSpec = tween(150),
        label = "mode_pill_text",
    )
    Surface(
        onClick = onClick,
        modifier = Modifier.heightIn(min = 38.dp),
        shape = RoundedCornerShape(999.dp),
        color = bgColor,
        border = if (selected) BorderStroke(1.dp, VeloxColors.CyanBorder) else null,
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium.copy(
                    fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                ),
                color = textColor,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

// -----------------------------------------------------------------------------
// TAB 1: MULTI-TOUCH TOUCHPAD
// -----------------------------------------------------------------------------

@Composable
private fun TouchpadControllerTab(
    session: ActiveClientSession,
    imeOpen: Boolean,
    onToggleIme: () -> Unit,
    onSendClipboard: () -> Unit,
) {
    val density = LocalDensity.current
    val haptic = LocalHapticFeedback.current
    val tapSlopPx = with(density) { TOUCHPAD_TAP_SLOP_DP.dp.toPx() }
    val pxPerDp = density.density.coerceAtLeast(1f)

    var activeTouchPos by remember { mutableStateOf<Offset?>(null) }
    var activeFingerCount by remember { mutableIntStateOf(0) }

    Column(
        modifier = Modifier.fillMaxSize(),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        // Large frosted glass multi-touch trackpad surface
        Surface(
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth(),
            shape = RoundedCornerShape(24.dp),
            color = VeloxColors.GlassBase.copy(alpha = 0.78f),
            border = BorderStroke(
                width = if (activeTouchPos != null) 1.25.dp else 1.dp,
                brush = if (activeTouchPos != null) GlassCardBorderActiveBrush else GlassCardBorderBrush,
            ),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(FluentGlassElevatedFillBrush)
                    .pointerInput(session, tapSlopPx, pxPerDp) {
                        awaitEachGesture {
                            val firstDown = awaitFirstDown(requireUnconsumed = false)
                            val startMs = SystemClock.elapsedRealtime()
                            var maxPointers = 1
                            var totalTravel = 0f
                            var prevPos = firstDown.position
                            var prevTwoFingerCentroid: Offset? = null
                            var accumMoveX = 0f
                            var accumMoveY = 0f
                            var accumScrollX = 0f
                            var accumScrollY = 0f

                            activeTouchPos = firstDown.position
                            activeFingerCount = 1

                            while (true) {
                                val event = awaitPointerEvent()
                                val pressed = event.changes.filter { it.pressed }
                                if (pressed.isEmpty()) {
                                    event.changes.forEach { it.consume() }
                                    break
                                }

                                val count = pressed.size
                                if (count > maxPointers) maxPointers = count
                                activeFingerCount = count

                                if (count == 1) {
                                    val p = pressed[0]
                                    prevTwoFingerCentroid = null
                                    val delta = p.position - prevPos
                                    prevPos = p.position
                                    activeTouchPos = p.position

                                    val stepDist = hypot(delta.x, delta.y)
                                    totalTravel += stepDist
                                    if (maxPointers == 1 && stepDist > 0.1f) {
                                        val dxDp = delta.x / pxPerDp
                                        val dyDp = delta.y / pxPerDp
                                        val speedDp = hypot(dxDp, dyDp)
                                        val accel = (TOUCHPAD_MOUSE_GAIN + (speedDp * 0.045f))
                                            .coerceAtMost(2.5f)
                                        accumMoveX += dxDp * accel
                                        accumMoveY += dyDp * accel
                                        val sendX = accumMoveX.toInt()
                                        val sendY = accumMoveY.toInt()
                                        if (sendX != 0 || sendY != 0) {
                                            accumMoveX -= sendX
                                            accumMoveY -= sendY
                                            session.sendMouseRelSafe(sendX, sendY)
                                        }
                                    }
                                    p.consume()
                                } else {
                                    var sumX = 0f
                                    var sumY = 0f
                                    for (c in pressed) {
                                        sumX += c.position.x
                                        sumY += c.position.y
                                    }
                                    val centroid = Offset(sumX / count, sumY / count)
                                    activeTouchPos = centroid
                                    val prevC = prevTwoFingerCentroid
                                    if (prevC != null) {
                                        val delta = centroid - prevC
                                        totalTravel += hypot(delta.x, delta.y)
                                        if (totalTravel > tapSlopPx * 0.6f) {
                                            val dxDp = delta.x / pxPerDp
                                            val dyDp = delta.y / pxPerDp
                                            accumScrollX += dxDp
                                            accumScrollY += dyDp
                                            val stepsX = (accumScrollX / TOUCHPAD_SCROLL_STEP_DP).toInt()
                                            val stepsY = (accumScrollY / TOUCHPAD_SCROLL_STEP_DP).toInt()
                                            if (stepsX != 0 || stepsY != 0) {
                                                accumScrollX -= stepsX * TOUCHPAD_SCROLL_STEP_DP
                                                accumScrollY -= stepsY * TOUCHPAD_SCROLL_STEP_DP
                                                session.sendMouseScrollSafe(
                                                    dx = stepsX * TOUCHPAD_SCROLL_UNIT_PER_STEP,
                                                    dy = stepsY * TOUCHPAD_SCROLL_UNIT_PER_STEP,
                                                )
                                            }
                                        }
                                    }
                                    prevTwoFingerCentroid = centroid
                                    prevPos = centroid
                                    pressed.forEach { it.consume() }
                                }
                            }

                            activeTouchPos = null
                            activeFingerCount = 0

                            val elapsed = SystemClock.elapsedRealtime() - startMs
                            if (elapsed <= TOUCHPAD_TAP_MAX_MS && totalTravel <= tapSlopPx) {
                                when (maxPointers) {
                                    1 -> {
                                        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                        session.sendMouseButtonSafe(FfiMouseButton.LEFT, pressed = true)
                                        session.sendMouseButtonSafe(FfiMouseButton.LEFT, pressed = false)
                                    }

                                    2 -> {
                                        haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                        session.sendMouseButtonSafe(FfiMouseButton.RIGHT, pressed = true)
                                        session.sendMouseButtonSafe(FfiMouseButton.RIGHT, pressed = false)
                                    }
                                }
                            }
                        }
                    },
            ) {
                // Subtle frosted grid dots + live touch halo
                Canvas(modifier = Modifier.fillMaxSize()) {
                    val pos = activeTouchPos
                    if (pos != null) {
                        val haloRadius = if (activeFingerCount >= 2) 92.dp.toPx() else 64.dp.toPx()
                        drawCircle(
                            brush = Brush.radialGradient(
                                colors = listOf(
                                    VeloxColors.Cyan.copy(alpha = 0.24f),
                                    Color.Transparent,
                                ),
                                center = pos,
                                radius = haloRadius,
                            ),
                            radius = haloRadius,
                            center = pos,
                        )
                    }
                }

                Column(
                    modifier = Modifier
                        .align(Alignment.Center)
                        .padding(horizontal = 24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = tr("Touchpad"),
                        style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.SemiBold),
                        color = VeloxColors.TextSecondary.copy(alpha = if (activeTouchPos != null) 0.22f else 0.65f),
                    )
                    Text(
                        text = tr("1 dito muovi · Tap SX · 2 dita scorri o Tap DX"),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextMuted.copy(alpha = if (activeTouchPos != null) 0.18f else 0.72f),
                        textAlign = TextAlign.Center,
                    )
                }
            }
        }

        // Tactile Left / Right physical click buttons (support press-and-hold drag!)
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            HoldableMouseButton(
                label = tr("Click SX"),
                button = FfiMouseButton.LEFT,
                session = session,
                modifier = Modifier.weight(1f),
            )
            HoldableMouseButton(
                label = tr("Click DX"),
                button = FfiMouseButton.RIGHT,
                session = session,
                modifier = Modifier.weight(1f),
            )
        }

        // Quick action row: Tastiera / Esc / Win / Appunti
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            QuickGlassActionButton(
                label = tr("Tastiera"),
                highlighted = imeOpen,
                onClick = onToggleIme,
                modifier = Modifier.weight(1.15f),
            )
            QuickGlassActionButton(
                label = tr("Esc"),
                onClick = {
                    haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    KeyMapper.sendTap(session.handle, KeyMapper.ESC)
                },
                modifier = Modifier.weight(0.85f),
            )
            QuickGlassActionButton(
                label = tr("Win"),
                onClick = {
                    haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    KeyMapper.sendTap(session.handle, KeyMapper.LWIN)
                },
                modifier = Modifier.weight(0.85f),
            )
            QuickGlassActionButton(
                label = tr("Appunti"),
                onClick = {
                    haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    onSendClipboard()
                },
                modifier = Modifier.weight(1.15f),
            )
        }
    }
}

@Composable
private fun HoldableMouseButton(
    label: String,
    button: FfiMouseButton,
    session: ActiveClientSession,
    modifier: Modifier = Modifier,
) {
    val haptic = LocalHapticFeedback.current
    val lifecycleOwner = LocalLifecycleOwner.current
    var pressed by remember { mutableStateOf(false) }

    DisposableEffect(session, button, lifecycleOwner) {
        val releaseIfPressed: () -> Unit = {
            if (pressed) {
                pressed = false
                session.sendMouseButtonSafe(button, pressed = false)
            }
        }
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE || event == Lifecycle.Event.ON_STOP) {
                releaseIfPressed()
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            releaseIfPressed()
        }
    }

    val bg by animateColorAsState(
        targetValue = if (pressed) VeloxColors.CyanContainer else VeloxColors.GlassBase.copy(alpha = 0.84f),
        animationSpec = tween(90),
        label = "mouse_btn_bg",
    )

    Surface(
        modifier = modifier
            .heightIn(min = 54.dp)
            .semantics {
                contentDescription = label
                role = Role.Button
            }
            .pointerInput(session, button) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    pressed = true
                    haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    session.sendMouseButtonSafe(button, pressed = true)
                    waitForUpOrCancellation()
                    pressed = false
                    session.sendMouseButtonSafe(button, pressed = false)
                }
            },
        shape = RoundedCornerShape(16.dp),
        color = bg,
        border = BorderStroke(
            width = 1.dp,
            brush = if (pressed) GlassCardBorderActiveBrush else GlassCardBorderBrush,
        ),
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(vertical = 15.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                color = if (pressed) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

@Composable
private fun QuickGlassActionButton(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    highlighted: Boolean = false,
    danger: Boolean = false,
) {
    val containerColor = when {
        danger -> VeloxColors.RoseContainer.copy(alpha = 0.88f)
        highlighted -> VeloxColors.CyanContainer.copy(alpha = 0.90f)
        else -> VeloxColors.GlassBase.copy(alpha = 0.82f)
    }
    val textColor = when {
        danger -> VeloxColors.RoseOnContainer
        highlighted -> VeloxColors.CyanOnContainer
        else -> VeloxColors.TextPrimary
    }
    Surface(
        onClick = onClick,
        modifier = modifier.heightIn(min = 46.dp),
        shape = RoundedCornerShape(14.dp),
        color = containerColor,
        border = when {
            danger -> BorderStroke(1.dp, VeloxColors.RoseBorder)
            highlighted -> BorderStroke(1.dp, VeloxColors.CyanBorder)
            else -> BorderStroke(1.dp, GlassCardBorderBrush)
        },
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp, vertical = 12.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                color = textColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

// -----------------------------------------------------------------------------
// TAB 2: MEDIA REMOTE / TELECOMANDO
// -----------------------------------------------------------------------------

@Composable
private fun MediaRemoteControllerTab(
    session: ActiveClientSession,
    hostMediaState: HostMediaState,
    imeOpen: Boolean,
    onToggleIme: () -> Unit,
) {
    val haptic = LocalHapticFeedback.current
    var pendingPowerConfirm by remember(session) { mutableStateOf<FfiRemotePowerAction?>(null) }
    var sliderVolume by remember(session) { mutableFloatStateOf(hostMediaState.volumePercent.toFloat()) }
    var isDraggingVolume by remember(session) { mutableStateOf(false) }
    var lastSentVolumeStep by remember(session) { mutableIntStateOf(-1) }
    var lastVolumeSendMs by remember(session) { mutableStateOf(0L) }

    LaunchedEffect(hostMediaState.volumePercent, isDraggingVolume) {
        if (!isDraggingVolume) {
            sliderVolume = hostMediaState.volumePercent.coerceIn(0, 100).toFloat()
        }
    }

    LaunchedEffect(pendingPowerConfirm) {
        if (pendingPowerConfirm != null) {
            delay(POWER_CONFIRM_TIMEOUT_MS)
            pendingPowerConfirm = null
        }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        // Circular tactile D-Pad + OK center button
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(24.dp),
            color = VeloxColors.GlassBase.copy(alpha = 0.80f),
            border = BorderStroke(1.dp, GlassCardBorderBrush),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(FluentGlassFillBrush)
                    .padding(vertical = 16.dp, horizontal = 14.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(216.dp)
                        .clip(CircleShape)
                        .background(VeloxColors.Obsidian.copy(alpha = 0.72f))
                        .border(1.25.dp, GlassCardBorderActiveBrush, CircleShape),
                    contentAlignment = Alignment.Center,
                ) {
                    DpadSectorButton(
                        symbol = "▲",
                        contentDesc = tr("Su"),
                        onTap = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            KeyMapper.sendTap(session.handle, KeyMapper.UP)
                        },
                        modifier = Modifier
                            .align(Alignment.TopCenter)
                            .padding(top = 8.dp),
                    )
                    DpadSectorButton(
                        symbol = "▼",
                        contentDesc = tr("Giù"),
                        onTap = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            KeyMapper.sendTap(session.handle, KeyMapper.DOWN)
                        },
                        modifier = Modifier
                            .align(Alignment.BottomCenter)
                            .padding(bottom = 8.dp),
                    )
                    DpadSectorButton(
                        symbol = "◀",
                        contentDesc = tr("Sinistra"),
                        onTap = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            KeyMapper.sendTap(session.handle, KeyMapper.LEFT)
                        },
                        modifier = Modifier
                            .align(Alignment.CenterStart)
                            .padding(start = 8.dp),
                    )
                    DpadSectorButton(
                        symbol = "▶",
                        contentDesc = tr("Destra"),
                        onTap = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            KeyMapper.sendTap(session.handle, KeyMapper.RIGHT)
                        },
                        modifier = Modifier
                            .align(Alignment.CenterEnd)
                            .padding(end = 8.dp),
                    )

                    // Center OK / Enter pill
                    Surface(
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            KeyMapper.sendTap(session.handle, KeyMapper.ENTER)
                        },
                        modifier = Modifier.size(78.dp),
                        shape = CircleShape,
                        color = Color.Transparent,
                        border = BorderStroke(1.25.dp, VeloxColors.CyanBorder),
                        shadowElevation = 6.dp,
                    ) {
                        Box(
                            modifier = Modifier
                                .fillMaxSize()
                                .background(VeloxCtaGradient),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = tr("OK"),
                                style = MaterialTheme.typography.titleMedium.copy(
                                    fontWeight = FontWeight.ExtraBold,
                                ),
                                color = VeloxColors.CyanDeep,
                            )
                        }
                    }
                }

                // Quick navigation row: Indietro / Home / Alt+Tab / Tastiera
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    QuickGlassActionButton(
                        label = tr("Indietro"),
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            KeyMapper.sendTap(session.handle, KeyMapper.BACKSPACE)
                        },
                        modifier = Modifier.weight(1f),
                    )
                    QuickGlassActionButton(
                        label = tr("Home"),
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            KeyMapper.sendTap(session.handle, KeyMapper.LWIN)
                        },
                        modifier = Modifier.weight(0.9f),
                    )
                    QuickGlassActionButton(
                        label = tr("Alt+Tab"),
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            KeyMapper.sendCombo(session.handle, KeyMapper.LALT, KeyMapper.TAB)
                        },
                        modifier = Modifier.weight(1f),
                    )
                    QuickGlassActionButton(
                        label = tr("Tastiera"),
                        highlighted = imeOpen,
                        onClick = onToggleIme,
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }

        // Live Media & Volume PC Card (reuses MediaControlV2 + hostMediaState)
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(22.dp),
            color = VeloxColors.GlassBase.copy(alpha = 0.82f),
            border = BorderStroke(1.dp, GlassCardBorderBrush),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(FluentGlassElevatedFillBrush)
                    .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = tr("Media & Volume PC"),
                            style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                            color = VeloxColors.Cyan,
                        )
                        val trackTitle = hostMediaState.title.ifBlank {
                            tr("Nessun media attivo sul PC")
                        }
                        Text(
                            text = trackTitle,
                            style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                            color = VeloxColors.TextPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        if (hostMediaState.artist.isNotBlank()) {
                            Text(
                                text = hostMediaState.artist,
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.TextSecondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }

                    Surface(
                        shape = RoundedCornerShape(999.dp),
                        color = VeloxColors.SlateContainer,
                        border = BorderStroke(1.dp, GlassCardBorderBrush),
                    ) {
                        Text(
                            text = if (hostMediaState.muted) {
                                tr("Muto")
                            } else {
                                "${sliderVolume.roundToInt()}%"
                            },
                            style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold),
                            color = if (hostMediaState.muted) VeloxColors.Rose else VeloxColors.CyanOnContainer,
                            modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                        )
                    }
                }

                // Media Transport Row
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    QuickGlassActionButton(
                        label = "⏮",
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            session.sendMediaControlV2(command = FfiRemoteMediaAction.PREV_TRACK)
                        },
                        modifier = Modifier.weight(1f),
                    )
                    QuickGlassActionButton(
                        label = if (hostMediaState.isPlaying) "⏸" else "⏯",
                        highlighted = hostMediaState.isPlaying,
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            session.sendMediaControlV2(command = FfiRemoteMediaAction.PLAY_PAUSE)
                        },
                        modifier = Modifier.weight(1.3f),
                    )
                    QuickGlassActionButton(
                        label = "⏭",
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            session.sendMediaControlV2(command = FfiRemoteMediaAction.NEXT_TRACK)
                        },
                        modifier = Modifier.weight(1f),
                    )
                }

                // Volume Slider + Mute button
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Slider(
                        value = sliderVolume,
                        onValueChange = { raw ->
                            isDraggingVolume = true
                            val snapped = ((raw / 5f).roundToInt() * 5).coerceIn(0, 100)
                            sliderVolume = snapped.toFloat()
                            val now = SystemClock.elapsedRealtime()
                            if (snapped != lastSentVolumeStep &&
                                now - lastVolumeSendMs >= REMOTE_VOLUME_THROTTLE_MS
                            ) {
                                lastSentVolumeStep = snapped
                                lastVolumeSendMs = now
                                val nextMuted = if (snapped > 0) false else hostMediaState.muted
                                session.sendMediaControlV2(
                                    volumePercent = snapped,
                                    muted = nextMuted,
                                )
                            }
                        },
                        onValueChangeFinished = {
                            isDraggingVolume = false
                            val finalLevel = sliderVolume.roundToInt().coerceIn(0, 100)
                            lastSentVolumeStep = finalLevel
                            lastVolumeSendMs = SystemClock.elapsedRealtime()
                            val nextMuted = if (finalLevel > 0) false else hostMediaState.muted
                            session.sendMediaControlV2(
                                volumePercent = finalLevel,
                                muted = nextMuted,
                            )
                        },
                        valueRange = 0f..100f,
                        modifier = Modifier.weight(1f),
                        colors = SliderDefaults.colors(
                            thumbColor = VeloxColors.Cyan,
                            activeTrackColor = VeloxColors.Cyan,
                            inactiveTrackColor = VeloxColors.SlateBorder,
                        ),
                    )
                    QuickGlassActionButton(
                        label = tr("Muto"),
                        highlighted = hostMediaState.muted,
                        danger = hostMediaState.muted,
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            session.sendMediaControlV2(muted = !hostMediaState.muted)
                        },
                        modifier = Modifier.width(84.dp),
                    )
                }
            }
        }

        // 2-tap PC Power Actions Card
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(20.dp),
            color = VeloxColors.GlassBase.copy(alpha = 0.78f),
            border = BorderStroke(1.dp, GlassCardBorderBrush),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(FluentGlassFillBrush)
                    .padding(12.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                val lockArmed = pendingPowerConfirm == FfiRemotePowerAction.LOCK
                val sleepArmed = pendingPowerConfirm == FfiRemotePowerAction.SLEEP
                QuickGlassActionButton(
                    label = if (lockArmed) tr("Tocca per Bloccare") else tr("Blocca PC"),
                    danger = lockArmed,
                    onClick = {
                        haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                        if (lockArmed) {
                            pendingPowerConfirm = null
                            session.sendPowerAction(FfiRemotePowerAction.LOCK)
                        } else {
                            pendingPowerConfirm = FfiRemotePowerAction.LOCK
                        }
                    },
                    modifier = Modifier.weight(1f),
                )
                QuickGlassActionButton(
                    label = if (sleepArmed) tr("Tocca per Sospendere") else tr("Sospendi PC"),
                    danger = sleepArmed,
                    onClick = {
                        haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                        if (sleepArmed) {
                            pendingPowerConfirm = null
                            session.sendPowerAction(FfiRemotePowerAction.SLEEP)
                        } else {
                            pendingPowerConfirm = FfiRemotePowerAction.SLEEP
                        }
                    },
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }
}

@Composable
private fun DpadSectorButton(
    symbol: String,
    contentDesc: String,
    onTap: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        onClick = onTap,
        modifier = modifier
            .size(56.dp)
            .semantics {
                contentDescription = contentDesc
                role = Role.Button
            },
        shape = CircleShape,
        color = VeloxColors.GlassCard.copy(alpha = 0.72f),
        border = BorderStroke(1.dp, GlassCardBorderBrush),
    ) {
        Box(contentAlignment = Alignment.Center) {
            Text(
                text = symbol,
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextPrimary,
            )
        }
    }
}

// -----------------------------------------------------------------------------
// TAB 3: VIRTUAL XBOX 360 MULTI-TOUCH GAMEPAD
// -----------------------------------------------------------------------------

private class VirtualGamepadStateHolder(
    private val session: ActiveClientSession,
) {
    private val lock = Any()
    private var buttonsMask: Int = 0
    private var leftTrigger: Int = 0
    private var rightTrigger: Int = 0
    private var thumbLx: Short = 0
    private var thumbLy: Short = 0
    private var thumbRx: Short = 0
    private var thumbRy: Short = 0

    fun setButton(bit: Int, pressed: Boolean) {
        val snapshot = synchronized(lock) {
            val next = if (pressed) buttonsMask or bit else buttonsMask and bit.inv()
            if (next == buttonsMask) return
            buttonsMask = next
            buildStateLocked()
        }
        session.sendGamepadState(snapshot)
    }

    fun setTrigger(isLeft: Boolean, pressed: Boolean) {
        val value = if (pressed) 255 else 0
        val snapshot = synchronized(lock) {
            if (isLeft) {
                if (leftTrigger == value) return
                leftTrigger = value
            } else {
                if (rightTrigger == value) return
                rightTrigger = value
            }
            buildStateLocked()
        }
        session.sendGamepadState(snapshot)
    }

    fun setStick(isLeft: Boolean, xNorm: Float, yNormScreen: Float) {
        val (sx, sy) = mapStickVector(xNorm, yNormScreen)
        val snapshot = synchronized(lock) {
            if (isLeft) {
                if (thumbLx == sx && thumbLy == sy) return
                thumbLx = sx
                thumbLy = sy
            } else {
                if (thumbRx == sx && thumbRy == sy) return
                thumbRx = sx
                thumbRy = sy
            }
            buildStateLocked()
        }
        session.sendGamepadState(snapshot)
    }

    fun resetToNeutral() {
        val neutral = synchronized(lock) {
            buttonsMask = 0
            leftTrigger = 0
            rightTrigger = 0
            thumbLx = 0
            thumbLy = 0
            thumbRx = 0
            thumbRy = 0
            buildStateLocked()
        }
        session.sendGamepadState(neutral)
    }

    private fun buildStateLocked(): FfiGamepadState = FfiGamepadState(
        controllerIdx = 0u,
        buttons = (buttonsMask and 0xFFFF).toUShort(),
        leftTrigger = leftTrigger.coerceIn(0, 255).toUByte(),
        rightTrigger = rightTrigger.coerceIn(0, 255).toUByte(),
        thumbLx = thumbLx,
        thumbLy = thumbLy,
        thumbRx = thumbRx,
        thumbRy = thumbRy,
    )

    private fun mapStickVector(rawX: Float, rawYScreen: Float): Pair<Short, Short> {
        if (!rawX.isFinite() || !rawYScreen.isFinite()) return 0.toShort() to 0.toShort()
        val mag = hypot(rawX, rawYScreen)
        if (mag < VIRTUAL_STICK_DEADZONE) return 0.toShort() to 0.toShort()
        val clampedMag = mag.coerceAtMost(1f)
        val scaledMag = ((clampedMag - VIRTUAL_STICK_DEADZONE) / (1f - VIRTUAL_STICK_DEADZONE))
            .coerceIn(0f, 1f)
        val nx = (rawX / mag) * scaledMag
        // XInput Y axis is inverted relative to Android screen Y (up = +32767, down = -32768).
        val ny = (-rawYScreen / mag) * scaledMag
        return axisToShort(nx) to axisToShort(ny)
    }

    private fun axisToShort(v: Float): Short {
        val c = v.coerceIn(-1f, 1f)
        val scaled = if (c < 0f) (c * 32_768f).roundToInt() else (c * 32_767f).roundToInt()
        return scaled.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort()
    }
}

@Composable
private fun VirtualGamepadControllerTab(
    session: ActiveClientSession,
    lifecycleOwner: androidx.lifecycle.LifecycleOwner,
) {
    val stateHolder = remember(session) { VirtualGamepadStateHolder(session) }

    // Always neutralize gamepad state when leaving tab, switching screens, or pausing activity.
    DisposableEffect(stateHolder, lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE || event == Lifecycle.Event.ON_STOP) {
                stateHolder.resetToNeutral()
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            stateHolder.resetToNeutral()
        }
    }

    BoxWithConstraints(modifier = Modifier.fillMaxSize()) {
        val isLandscape = maxWidth > maxHeight
        val stickSize = if (isLandscape) 128.dp else 118.dp
        val faceBtnSize = if (isLandscape) 52.dp else 48.dp

        Column(
            modifier = Modifier.fillMaxSize(),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            // Top shoulder & center strip: LT / LB — Back / Start — RB / RT
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                GamepadTriggerButton(
                    label = "LT",
                    onPressedChange = { stateHolder.setTrigger(isLeft = true, pressed = it) },
                    modifier = Modifier.weight(1f),
                )
                GamepadBitButton(
                    label = "LB",
                    bit = GamepadController.XINPUT_LEFT_SHOULDER,
                    stateHolder = stateHolder,
                    modifier = Modifier.weight(1f),
                )
                GamepadBitButton(
                    label = tr("Back"),
                    bit = GamepadController.XINPUT_BACK,
                    stateHolder = stateHolder,
                    compact = true,
                    modifier = Modifier.weight(0.9f),
                )
                GamepadBitButton(
                    label = tr("Start"),
                    bit = GamepadController.XINPUT_START,
                    stateHolder = stateHolder,
                    compact = true,
                    modifier = Modifier.weight(0.9f),
                )
                GamepadBitButton(
                    label = "RB",
                    bit = GamepadController.XINPUT_RIGHT_SHOULDER,
                    stateHolder = stateHolder,
                    modifier = Modifier.weight(1f),
                )
                GamepadTriggerButton(
                    label = "RT",
                    onPressedChange = { stateHolder.setTrigger(isLeft = false, pressed = it) },
                    modifier = Modifier.weight(1f),
                )
            }

            // Main multi-touch deck
            if (isLandscape) {
                Row(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    // Left side: Left Stick + D-Pad
                    Row(
                        modifier = Modifier
                            .weight(1f)
                            .fillMaxHeight(),
                        horizontalArrangement = Arrangement.SpaceEvenly,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        AnalogThumbStick(
                            label = "LS",
                            size = stickSize,
                            onStickChanged = { x, y ->
                                stateHolder.setStick(isLeft = true, xNorm = x, yNormScreen = y)
                            },
                        )
                        GamepadDpadCluster(stateHolder = stateHolder)
                    }

                    // Right side: Right Stick + ABXY
                    Row(
                        modifier = Modifier
                            .weight(1f)
                            .fillMaxHeight(),
                        horizontalArrangement = Arrangement.SpaceEvenly,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        AnalogThumbStick(
                            label = "RS",
                            size = stickSize,
                            onStickChanged = { x, y ->
                                stateHolder.setStick(isLeft = false, xNorm = x, yNormScreen = y)
                            },
                        )
                        GamepadAbxyCluster(
                            stateHolder = stateHolder,
                            buttonSize = faceBtnSize,
                        )
                    }
                }
            } else {
                // Ergonomic portrait layout: Top row = D-Pad + ABXY, Bottom row = Left Stick + Right Stick
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth(),
                    verticalArrangement = Arrangement.SpaceEvenly,
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceEvenly,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        GamepadDpadCluster(stateHolder = stateHolder)
                        GamepadAbxyCluster(
                            stateHolder = stateHolder,
                            buttonSize = faceBtnSize,
                        )
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceEvenly,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        AnalogThumbStick(
                            label = "LS",
                            size = stickSize,
                            onStickChanged = { x, y ->
                                stateHolder.setStick(isLeft = true, xNorm = x, yNormScreen = y)
                            },
                        )
                        AnalogThumbStick(
                            label = "RS",
                            size = stickSize,
                            onStickChanged = { x, y ->
                                stateHolder.setStick(isLeft = false, xNorm = x, yNormScreen = y)
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun AnalogThumbStick(
    label: String,
    size: Dp,
    onStickChanged: (xNorm: Float, yNormScreen: Float) -> Unit,
) {
    val view = LocalView.current
    val density = LocalDensity.current
    val radiusPx = with(density) { (size * 0.5f).toPx() }.coerceAtLeast(1f)
    val maxTravelPx = radiusPx * 0.64f
    var knobOffset by remember { mutableStateOf(Offset.Zero) }
    var active by remember { mutableStateOf(false) }
    val latestOnStickChanged by rememberUpdatedState(onStickChanged)

    DisposableEffect(Unit) {
        onDispose {
            latestOnStickChanged(0f, 0f)
        }
    }

    Box(
        modifier = Modifier
            .size(size)
            .clip(CircleShape)
            .background(VeloxColors.GlassBase.copy(alpha = 0.84f))
            .border(
                width = if (active) 1.5.dp else 1.dp,
                brush = if (active) GlassCardBorderActiveBrush else GlassCardBorderBrush,
                shape = CircleShape,
            )
            .pointerInput(maxTravelPx) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val pointerId = down.id
                    val center = Offset(this.size.width * 0.5f, this.size.height * 0.5f)
                    active = true
                    view.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)

                    fun updateFromPosition(pos: Offset) {
                        val delta = pos - center
                        val dist = hypot(delta.x, delta.y)
                        val clamped = if (dist > maxTravelPx && dist > 0f) {
                            Offset(delta.x / dist * maxTravelPx, delta.y / dist * maxTravelPx)
                        } else {
                            delta
                        }
                        knobOffset = clamped
                        latestOnStickChanged(
                            (clamped.x / maxTravelPx).coerceIn(-1f, 1f),
                            (clamped.y / maxTravelPx).coerceIn(-1f, 1f),
                        )
                    }

                    updateFromPosition(down.position)
                    down.consume()

                    while (true) {
                        val event = awaitPointerEvent()
                        val change = event.changes.firstOrNull { it.id == pointerId } ?: break
                        if (!change.pressed) {
                            change.consume()
                            break
                        }
                        updateFromPosition(change.position)
                        change.consume()
                    }

                    active = false
                    knobOffset = Offset.Zero
                    latestOnStickChanged(0f, 0f)
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val center = Offset(this.size.width * 0.5f, this.size.height * 0.5f)
            // Inner guide ring
            drawCircle(
                color = VeloxColors.GlassBorderMid,
                radius = this.size.minDimension * 0.34f,
                center = center,
                style = Stroke(width = 1.dp.toPx()),
            )
            val knobCenter = center + knobOffset
            val knobRadius = this.size.minDimension * 0.24f
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(
                        if (active) VeloxColors.Cyan else VeloxColors.ElevatedSurface,
                        if (active) VeloxColors.HyperBlue else VeloxColors.GlassCard,
                    ),
                    center = knobCenter,
                    radius = knobRadius,
                ),
                radius = knobRadius,
                center = knobCenter,
            )
            drawCircle(
                color = if (active) VeloxColors.CyanOnContainer else VeloxColors.GlassBorderTop,
                radius = knobRadius,
                center = knobCenter,
                style = Stroke(width = 1.5.dp.toPx()),
            )
        }
        if (!active) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextSecondary,
            )
        }
    }
}

@Composable
private fun GamepadDpadCluster(stateHolder: VirtualGamepadStateHolder) {
    val btnSize = 44.dp
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        GamepadBitButton(
            label = "▲",
            bit = GamepadController.XINPUT_DPAD_UP,
            stateHolder = stateHolder,
            compact = true,
            modifier = Modifier.size(btnSize),
        )
        Row(
            horizontalArrangement = Arrangement.spacedBy(btnSize - 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            GamepadBitButton(
                label = "◀",
                bit = GamepadController.XINPUT_DPAD_LEFT,
                stateHolder = stateHolder,
                compact = true,
                modifier = Modifier.size(btnSize),
            )
            GamepadBitButton(
                label = "▶",
                bit = GamepadController.XINPUT_DPAD_RIGHT,
                stateHolder = stateHolder,
                compact = true,
                modifier = Modifier.size(btnSize),
            )
        }
        GamepadBitButton(
            label = "▼",
            bit = GamepadController.XINPUT_DPAD_DOWN,
            stateHolder = stateHolder,
            compact = true,
            modifier = Modifier.size(btnSize),
        )
    }
}

@Composable
private fun GamepadAbxyCluster(
    stateHolder: VirtualGamepadStateHolder,
    buttonSize: Dp,
) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        XboxFaceButton(
            letter = "Y",
            accent = XBOX_YELLOW,
            bit = GamepadController.XINPUT_Y,
            stateHolder = stateHolder,
            size = buttonSize,
        )
        Row(
            horizontalArrangement = Arrangement.spacedBy(buttonSize - 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            XboxFaceButton(
                letter = "X",
                accent = XBOX_BLUE,
                bit = GamepadController.XINPUT_X,
                stateHolder = stateHolder,
                size = buttonSize,
            )
            XboxFaceButton(
                letter = "B",
                accent = XBOX_RED,
                bit = GamepadController.XINPUT_B,
                stateHolder = stateHolder,
                size = buttonSize,
            )
        }
        XboxFaceButton(
            letter = "A",
            accent = XBOX_GREEN,
            bit = GamepadController.XINPUT_A,
            stateHolder = stateHolder,
            size = buttonSize,
        )
    }
}

@Composable
private fun XboxFaceButton(
    letter: String,
    accent: Color,
    bit: Int,
    stateHolder: VirtualGamepadStateHolder,
    size: Dp,
) {
    val view = LocalView.current
    var pressed by remember { mutableStateOf(false) }

    DisposableEffect(stateHolder, bit) {
        onDispose {
            if (pressed) {
                pressed = false
                stateHolder.setButton(bit, pressed = false)
            }
        }
    }

    val bg by animateColorAsState(
        targetValue = if (pressed) accent.copy(alpha = 0.90f) else accent.copy(alpha = 0.22f),
        animationSpec = tween(70),
        label = "xbox_face_$letter",
    )

    Surface(
        modifier = Modifier
            .size(size)
            .semantics {
                contentDescription = letter
                role = Role.Button
            }
            .pointerInput(stateHolder, bit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    pressed = true
                    view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                    stateHolder.setButton(bit, pressed = true)
                    waitForUpOrCancellation()
                    pressed = false
                    stateHolder.setButton(bit, pressed = false)
                }
            },
        shape = CircleShape,
        color = bg,
        border = BorderStroke(1.5.dp, accent.copy(alpha = if (pressed) 1f else 0.72f)),
    ) {
        Box(contentAlignment = Alignment.Center) {
            Text(
                text = letter,
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.ExtraBold),
                color = if (pressed) Color(0xFF061018) else VeloxColors.TextPrimary,
            )
        }
    }
}

@Composable
private fun GamepadBitButton(
    label: String,
    bit: Int,
    stateHolder: VirtualGamepadStateHolder,
    modifier: Modifier = Modifier,
    compact: Boolean = false,
) {
    val view = LocalView.current
    var pressed by remember { mutableStateOf(false) }

    DisposableEffect(stateHolder, bit) {
        onDispose {
            if (pressed) {
                pressed = false
                stateHolder.setButton(bit, pressed = false)
            }
        }
    }

    val bg by animateColorAsState(
        targetValue = if (pressed) VeloxColors.CyanContainer else VeloxColors.GlassBase.copy(alpha = 0.84f),
        animationSpec = tween(70),
        label = "gp_btn_$label",
    )

    Surface(
        modifier = modifier
            .heightIn(min = if (compact) 40.dp else 44.dp)
            .semantics {
                contentDescription = label
                role = Role.Button
            }
            .pointerInput(stateHolder, bit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    pressed = true
                    view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                    stateHolder.setButton(bit, pressed = true)
                    waitForUpOrCancellation()
                    pressed = false
                    stateHolder.setButton(bit, pressed = false)
                }
            },
        shape = RoundedCornerShape(12.dp),
        color = bg,
        border = BorderStroke(
            width = 1.dp,
            brush = if (pressed) GlassCardBorderActiveBrush else GlassCardBorderBrush,
        ),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.padding(horizontal = 4.dp)) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium.copy(
                    fontWeight = FontWeight.Bold,
                    fontSize = if (compact) 11.sp else 12.sp,
                ),
                color = if (pressed) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

@Composable
private fun GamepadTriggerButton(
    label: String,
    onPressedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val view = LocalView.current
    var pressed by remember { mutableStateOf(false) }
    val latestOnPressedChange by rememberUpdatedState(onPressedChange)

    DisposableEffect(Unit) {
        onDispose {
            if (pressed) {
                pressed = false
                latestOnPressedChange(false)
            }
        }
    }

    val bg by animateColorAsState(
        targetValue = if (pressed) VeloxColors.Cyan.copy(alpha = 0.28f) else VeloxColors.GlassBase.copy(alpha = 0.84f),
        animationSpec = tween(70),
        label = "gp_trig_$label",
    )

    Surface(
        modifier = modifier
            .heightIn(min = 44.dp)
            .semantics {
                contentDescription = label
                role = Role.Button
            }
            .pointerInput(Unit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    pressed = true
                    view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                    latestOnPressedChange(true)
                    waitForUpOrCancellation()
                    pressed = false
                    latestOnPressedChange(false)
                }
            },
        shape = RoundedCornerShape(12.dp),
        color = bg,
        border = BorderStroke(
            width = 1.dp,
            brush = if (pressed) GlassCardBorderActiveBrush else GlassCardBorderBrush,
        ),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.padding(horizontal = 4.dp)) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.ExtraBold),
                color = if (pressed) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

@Composable
private fun RemoteModalDialog(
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
            .background(Color.Black.copy(alpha = 0.64f))
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .padding(24.dp),
        contentAlignment = Alignment.Center,
    ) {
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(22.dp),
            color = VeloxColors.GlassCard.copy(alpha = 0.96f),
            border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
            shadowElevation = 14.dp,
        ) {
            Column(
                modifier = Modifier
                    .background(FluentGlassElevatedFillBrush)
                    .padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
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
                            border = BorderStroke(1.dp, GlassCardBorderBrush),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
                            colors = ButtonDefaults.outlinedButtonColors(
                                containerColor = VeloxColors.Obsidian,
                                contentColor = VeloxColors.TextPrimary,
                            ),
                        ) {
                            Text(
                                text = secondaryLabel,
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
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
    }
}

private tailrec fun Context.findRemoteActivity(): Activity? = when (this) {
    is Activity -> this
    is ContextWrapper -> baseContext.findRemoteActivity()
    else -> null
}
