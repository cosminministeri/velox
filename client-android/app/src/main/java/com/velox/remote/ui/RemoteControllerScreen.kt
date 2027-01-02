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
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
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
import androidx.compose.foundation.layout.widthIn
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
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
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
import androidx.compose.ui.graphics.compositeOver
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
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiAetherRemoteInputMode
import com.velox.remote.ffi.FfiGamepadRumble
import com.velox.remote.ffi.FfiGamepadState
import com.velox.remote.ffi.FfiMouseButton
import com.velox.remote.ffi.FfiRemoteMediaAction
import com.velox.remote.ffi.FfiRemotePowerAction
import com.velox.remote.ffi.GamepadRumbleCallback
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import com.velox.remote.input.GamepadController
import com.velox.remote.input.GyroGamepadSensor
import com.velox.remote.input.KeyMapper
import com.velox.remote.ui.theme.AetherActivePillBorder
import com.velox.remote.ui.theme.AetherActivePillFill
import com.velox.remote.ui.theme.AetherCardShape
import com.velox.remote.ui.theme.AetherPillShape
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.FluentGlassFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxCtaGradient
import com.velox.remote.ui.theme.aetherGlassBackdrop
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

private enum class RemoteControllerTab {
    TOUCHPAD,
    REMOTE_MEDIA,
    GAMEPAD,
    DECK,
}

private data class DeckActionPreset(
    val id: String,
    val defaultLabelIt: String,
    val defaultLabelEn: String,
    val shortcutHint: String,
    val glyph: String,
    val requiresTwoTapConfirm: Boolean = false,
    val isDanger: Boolean = false,
) {
    fun localizedLabel(): String = if (I18n.isEnglish) defaultLabelEn else defaultLabelIt
}

private val DECK_PRESET_CATALOG: List<DeckActionPreset> = listOf(
    DeckActionPreset("copy", "Copia", "Copy", "Ctrl+C", "⧉"),
    DeckActionPreset("paste", "Incolla", "Paste", "Ctrl+V", "📋"),
    DeckActionPreset("undo", "Annulla", "Undo", "Ctrl+Z", "↶"),
    DeckActionPreset("screenshot", "Screenshot", "Screenshot", "Win+Shift+S", "✂"),
    DeckActionPreset("desktop", "Desktop", "Desktop", "Win+D", "▣"),
    DeckActionPreset("task_mgr", "Task Mgr", "Task Mgr", "Ctrl+Shift+Esc", "⚙"),
    DeckActionPreset("alt_tab", "Alt+Tab", "Alt+Tab", "Alt+Tab", "⇄"),
    DeckActionPreset("new_tab", "Nuova Tab", "New Tab", "Ctrl+T", "+"),
    DeckActionPreset("play_pause", "Play / Pausa", "Play / Pause", "Media", "⏯"),
    DeckActionPreset("mute_pc", "Muto PC", "Mute PC", "Volume", "🔇"),
    DeckActionPreset("lock_pc", "Blocca PC", "Lock PC", "Lock", "🔒"),
    DeckActionPreset(
        id = "sleep_pc",
        defaultLabelIt = "Sospendi PC",
        defaultLabelEn = "Sleep PC",
        shortcutHint = "Sleep",
        glyph = "☾",
        requiresTwoTapConfirm = true,
        isDanger = true,
    ),
    DeckActionPreset("cut", "Taglia", "Cut", "Ctrl+X", "✂"),
    DeckActionPreset("select_all", "Seleziona tutto", "Select All", "Ctrl+A", "☑"),
    DeckActionPreset("save", "Salva", "Save", "Ctrl+S", "💾"),
    DeckActionPreset("find", "Cerca", "Find", "Ctrl+F", "⌕"),
    DeckActionPreset("close_tab", "Chiudi Tab", "Close Tab", "Ctrl+W", "✕"),
    DeckActionPreset("refresh", "Aggiorna", "Refresh", "F5", "↻"),
    DeckActionPreset("media_prev", "Precedente", "Previous", "Media", "⏮"),
    DeckActionPreset("media_next", "Successiva", "Next", "Media", "⏭"),
)

private val DEFAULT_DECK_SLOT_ACTION_IDS: List<String> = listOf(
    "copy",
    "paste",
    "undo",
    "screenshot",
    "desktop",
    "task_mgr",
    "alt_tab",
    "new_tab",
    "play_pause",
    "mute_pc",
    "lock_pc",
    "sleep_pc",
)

private fun findDeckPreset(actionId: String): DeckActionPreset =
    DECK_PRESET_CATALOG.firstOrNull { it.id == actionId } ?: DECK_PRESET_CATALOG.first()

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
    val pcRequestedGamepad by session.pcRequestedGamepadMode.collectAsState()
    var deckSelected by remember(session) { mutableStateOf(false) }
    val effectiveTab = if (deckSelected) {
        RemoteControllerTab.DECK
    } else {
        when (activeMode) {
            FfiAetherRemoteInputMode.TOUCHPAD_ONLY -> RemoteControllerTab.TOUCHPAD
            FfiAetherRemoteInputMode.REMOTE_MEDIA -> RemoteControllerTab.REMOTE_MEDIA
            FfiAetherRemoteInputMode.GAMEPAD_ONLY -> RemoteControllerTab.GAMEPAD
            FfiAetherRemoteInputMode.FULL_STREAM -> RemoteControllerTab.TOUCHPAD
        }
    }
    val hostMediaState by session.hostMediaState.collectAsState()
    val currentRttMs by session.currentRttMs.collectAsState()
    val transferNotice by session.transferNotice.collectAsState()
    val disconnectReason by session.disconnectReason.collectAsState()
    val lastDisconnectWasNetworkDrop by session.lastDisconnectWasNetworkDrop.collectAsState()

    var showImeBar by remember(session) { mutableStateOf(false) }
    var showDisconnectConfirm by remember(session) { mutableStateOf(false) }

    LaunchedEffect(session, pcRequestedGamepad) {
        if (pcRequestedGamepad == true) {
            showImeBar = false
            deckSelected = false
            if (session.remoteInputMode.value != FfiAetherRemoteInputMode.GAMEPAD_ONLY) {
                session.setRemoteInputMode(FfiAetherRemoteInputMode.GAMEPAD_ONLY)
            }
            session.sendNeutralGamepadState(0)
            session.clearPcRequestedGamepadMode()
        } else if (pcRequestedGamepad == false) {
            session.sendNeutralGamepadState(0)
            session.clearPcRequestedGamepadMode()
        }
    }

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
        var attachedClipboardSync: ClipboardSync? = null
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
                    attachedClipboardSync = clip
                    session.attachClipboardSync(clip)
                }
            }
        }
        val detachResources: () -> Unit = {
            resourcesActive = false
            gamepadController?.stopAllRumble()
            session.setGamepadRumbleCallback(null)
            val clip = attachedClipboardSync
            attachedClipboardSync = null
            if (clip != null) {
                session.detachClipboardSync(clip)
            }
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
            } else {
                val err = result.exceptionOrNull()
                if (err is TerminalReconnectException) {
                    reconnectActive = false
                    reconnectExhausted = true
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
            latestOnReconnectExitWithMessage(
                tr("Connessione persa: impossibile riconnettersi dopo 4 tentativi."),
            )
        }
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
            .aetherGlassBackdrop(),
    ) {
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
                        if (nextTab == RemoteControllerTab.GAMEPAD || nextTab == RemoteControllerTab.DECK) {
                            showImeBar = false
                        }
                        when (nextTab) {
                            RemoteControllerTab.TOUCHPAD -> {
                                deckSelected = false
                                session.setRemoteInputMode(FfiAetherRemoteInputMode.TOUCHPAD_ONLY)
                            }

                            RemoteControllerTab.REMOTE_MEDIA -> {
                                deckSelected = false
                                session.setRemoteInputMode(FfiAetherRemoteInputMode.REMOTE_MEDIA)
                            }

                            RemoteControllerTab.GAMEPAD -> {
                                deckSelected = false
                                session.setRemoteInputMode(FfiAetherRemoteInputMode.GAMEPAD_ONLY)
                                session.sendNeutralGamepadState(0)
                            }

                            RemoteControllerTab.DECK -> {
                                deckSelected = true
                                if (activeMode == FfiAetherRemoteInputMode.GAMEPAD_ONLY ||
                                    activeMode == FfiAetherRemoteInputMode.FULL_STREAM
                                ) {
                                    session.setRemoteInputMode(FfiAetherRemoteInputMode.REMOTE_MEDIA)
                                }
                            }
                        }
                    }
                },
                onSwitchToFullStream = {
                    haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                    showImeBar = false
                    deckSelected = false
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
                    RemoteControllerTab.TOUCHPAD -> {
                        TouchpadControllerTab(
                            session = session,
                            imeOpen = showImeBar,
                            onToggleIme = { showImeBar = !showImeBar },
                            onSendClipboard = { session.sendClipboardNow(context) },
                        )
                    }

                    RemoteControllerTab.REMOTE_MEDIA -> {
                        MediaRemoteControllerTab(
                            session = session,
                            hostMediaState = hostMediaState,
                            imeOpen = showImeBar,
                            onToggleIme = { showImeBar = !showImeBar },
                        )
                    }

                    RemoteControllerTab.GAMEPAD -> {
                        VirtualGamepadControllerTab(
                            session = session,
                            lifecycleOwner = lifecycleOwner,
                        )
                    }

                    RemoteControllerTab.DECK -> {
                        DeckControllerTab(
                            session = session,
                            hostMediaState = hostMediaState,
                        )
                    }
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
    activeTab: RemoteControllerTab,
    rttMs: Int,
    onSelectTab: (RemoteControllerTab) -> Unit,
    onSwitchToFullStream: () -> Unit,
    onDisconnectClick: () -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = AetherPillShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.88f),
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
                selected = activeTab == RemoteControllerTab.TOUCHPAD,
                onClick = { onSelectTab(RemoteControllerTab.TOUCHPAD) },
            )
            ModeSwitcherPill(
                label = tr("Telecomando"),
                selected = activeTab == RemoteControllerTab.REMOTE_MEDIA,
                onClick = { onSelectTab(RemoteControllerTab.REMOTE_MEDIA) },
            )
            ModeSwitcherPill(
                label = tr("Gamepad"),
                selected = activeTab == RemoteControllerTab.GAMEPAD,
                onClick = { onSelectTab(RemoteControllerTab.GAMEPAD) },
            )
            ModeSwitcherPill(
                label = tr("Deck"),
                selected = activeTab == RemoteControllerTab.DECK,
                onClick = { onSelectTab(RemoteControllerTab.DECK) },
            )

            Spacer(modifier = Modifier.width(2.dp))

            // Instant switch back to live PC screen (zero QUIC disconnect)
            Surface(
                onClick = onSwitchToFullStream,
                modifier = Modifier.heightIn(min = 44.dp),
                shape = AetherPillShape,
                color = VeloxColors.Cyan,
                border = BorderStroke(1.dp, VeloxColors.GlassHighlight),
            ) {
                Box(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = tr("Schermo PC"),
                        style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.CyanDeep,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }

            // Live RTT badge
            Surface(
                shape = AetherPillShape,
                color = VeloxColors.EmeraldContainer.copy(alpha = 0.80f),
                border = BorderStroke(1.dp, VeloxColors.EmeraldBorder),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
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
                    .size(44.dp)
                    .semantics {
                        contentDescription = disconnectDesc
                        role = Role.Button
                    },
                shape = CircleShape,
                color = VeloxColors.RoseContainer.copy(alpha = 0.86f),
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
        targetValue = if (selected) AetherActivePillFill else Color.Transparent,
        animationSpec = tween(160),
        label = "mode_pill_bg",
    )
    val textColor by animateColorAsState(
        targetValue = if (selected) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
        animationSpec = tween(160),
        label = "mode_pill_text",
    )
    Surface(
        onClick = onClick,
        modifier = Modifier.heightIn(min = 44.dp),
        shape = AetherPillShape,
        color = bgColor,
        border = if (selected) BorderStroke(1.dp, AetherActivePillBorder) else null,
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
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
            shape = AetherCardShape,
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
        shape = AetherPillShape,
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
    val containerColor by animateColorAsState(
        targetValue = when {
            danger -> VeloxColors.RoseContainer.copy(alpha = 0.88f)
            highlighted -> AetherActivePillFill
            else -> VeloxColors.GlassBase.copy(alpha = 0.82f)
        },
        animationSpec = tween(150),
        label = "quick_glass_bg",
    )
    val textColor by animateColorAsState(
        targetValue = when {
            danger -> VeloxColors.RoseOnContainer
            highlighted -> VeloxColors.CyanOnContainer
            else -> VeloxColors.TextPrimary
        },
        animationSpec = tween(150),
        label = "quick_glass_text",
    )
    Surface(
        onClick = onClick,
        modifier = modifier.heightIn(min = 46.dp),
        shape = AetherPillShape,
        color = containerColor,
        border = when {
            danger -> BorderStroke(1.dp, VeloxColors.RoseBorder)
            highlighted -> BorderStroke(1.dp, AetherActivePillBorder)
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
            shape = AetherCardShape,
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
                        border = BorderStroke(1.dp, VeloxColors.GlassHighlight),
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
            shape = AetherCardShape,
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
            shape = AetherCardShape,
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
    private var touchLeftStickActive: Boolean = false
    private var gyroEnabledFlag: Boolean = false
    private var gyroSteerX: Short = 0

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

    fun setStick(isLeft: Boolean, xNorm: Float, yNormScreen: Float, touchActive: Boolean = true) {
        val (sx, sy) = mapStickVector(xNorm, yNormScreen)
        val snapshot = synchronized(lock) {
            if (isLeft) {
                touchLeftStickActive = touchActive
                val effectiveLx = if (touchActive) {
                    sx
                } else if (gyroEnabledFlag) {
                    gyroSteerX
                } else {
                    0
                }
                val effectiveLy = if (touchActive) sy else 0
                if (thumbLx == effectiveLx && thumbLy == effectiveLy) return
                thumbLx = effectiveLx
                thumbLy = effectiveLy
            } else {
                if (thumbRx == sx && thumbRy == sy) return
                thumbRx = sx
                thumbRy = sy
            }
            buildStateLocked()
        }
        session.sendGamepadState(snapshot)
    }

    fun setGyroSteer(steerX: Short, enabled: Boolean) {
        val snapshot = synchronized(lock) {
            gyroEnabledFlag = enabled
            gyroSteerX = if (enabled) steerX else 0
            if (touchLeftStickActive) return
            val targetLx: Short = if (enabled) gyroSteerX else 0
            if (thumbLx == targetLx) return
            thumbLx = targetLx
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
            touchLeftStickActive = false
            gyroSteerX = 0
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
    val context = LocalContext.current
    val haptic = LocalHapticFeedback.current
    val stateHolder = remember(session) { VirtualGamepadStateHolder(session) }
    var gyroEnabled by remember(session) { mutableStateOf(false) }
    val gyroSensor = remember(context, stateHolder) {
        GyroGamepadSensor(context) { steerX ->
            stateHolder.setGyroSteer(steerX, enabled = true)
        }
    }

    // Immediately transmit a neutral Xbox 360 state at t = 0 ms so Windows ViGEmBus plugs
    // "Controller (Xbox 360 For Windows)" into joy.cpl and XInput immediately upon opening Gamepad.
    LaunchedEffect(stateHolder) {
        stateHolder.resetToNeutral()
    }

    // Strict 0% idle battery guarantee: register GyroGamepadSensor ONLY while gyroEnabled == true
    // AND lifecycle is RESUMED; always unregister on toggle off, ON_PAUSE, ON_STOP, and onDispose.
    DisposableEffect(gyroEnabled, lifecycleOwner, gyroSensor) {
        if (gyroEnabled && lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) {
            gyroSensor.start()
        } else {
            gyroSensor.stop()
            stateHolder.setGyroSteer(0, enabled = false)
        }
        val gyroObserver = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_RESUME -> {
                    if (gyroEnabled) {
                        gyroSensor.start()
                    }
                }

                Lifecycle.Event.ON_PAUSE,
                Lifecycle.Event.ON_STOP,
                -> {
                    gyroSensor.stop()
                    stateHolder.setGyroSteer(0, enabled = false)
                }

                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(gyroObserver)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(gyroObserver)
            gyroSensor.stop()
            stateHolder.setGyroSteer(0, enabled = false)
        }
    }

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

            // Gyroscope tilt steering controls (0% battery when OFF)
            if (gyroSensor.isAvailable) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Surface(
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            val next = !gyroEnabled
                            gyroEnabled = next
                            if (!next) {
                                gyroSensor.stop()
                                stateHolder.setGyroSteer(0, enabled = false)
                            }
                        },
                        shape = AetherPillShape,
                        color = if (gyroEnabled) {
                            AetherActivePillFill
                        } else {
                            VeloxColors.GlassBase.copy(alpha = 0.76f)
                        },
                        border = BorderStroke(
                            1.dp,
                            if (gyroEnabled) AetherActivePillBorder else VeloxColors.GlassBorderMid,
                        ),
                    ) {
                        Text(
                            text = if (gyroEnabled) "◎ ${tr("Giroscopio")}: ON" else "◎ ${tr("Giroscopio")}",
                            style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                            color = if (gyroEnabled) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 7.dp),
                            maxLines = 1,
                        )
                    }

                    if (gyroEnabled) {
                        Surface(
                            onClick = {
                                haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                gyroSensor.recenter()
                                stateHolder.setGyroSteer(0, enabled = true)
                            },
                            shape = AetherPillShape,
                            color = VeloxColors.GlassBase.copy(alpha = 0.76f),
                            border = BorderStroke(1.dp, GlassCardBorderBrush),
                        ) {
                            Text(
                                text = tr("Centra"),
                                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                                color = VeloxColors.TextPrimary,
                                modifier = Modifier.padding(horizontal = 14.dp, vertical = 7.dp),
                                maxLines = 1,
                            )
                        }
                    }
                }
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
                                val active = x != 0f || y != 0f
                                stateHolder.setStick(
                                    isLeft = true,
                                    xNorm = x,
                                    yNormScreen = y,
                                    touchActive = active,
                                )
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
                                val active = x != 0f || y != 0f
                                stateHolder.setStick(
                                    isLeft = true,
                                    xNorm = x,
                                    yNormScreen = y,
                                    touchActive = active,
                                )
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

private fun executeDeckPreset(
    presetId: String,
    session: ActiveClientSession,
    hostMediaState: HostMediaState,
) {
    when (presetId) {
        "copy" -> KeyMapper.sendCombo(session.handle, KeyMapper.LCTRL, KeyMapper.C)
        "paste" -> KeyMapper.sendCombo(session.handle, KeyMapper.LCTRL, KeyMapper.V)
        "undo" -> KeyMapper.sendCombo(session.handle, KeyMapper.LCTRL, KeyMapper.Z)
        "screenshot" -> KeyMapper.sendCombo3(
            session.handle,
            KeyMapper.LWIN,
            KeyMapper.LSHIFT,
            KeyMapper.S,
        )

        "desktop" -> KeyMapper.sendCombo(session.handle, KeyMapper.LWIN, KeyMapper.D)
        "task_mgr" -> KeyMapper.sendCombo3(
            session.handle,
            KeyMapper.LCTRL,
            KeyMapper.LSHIFT,
            KeyMapper.ESC,
        )

        "alt_tab" -> KeyMapper.sendCombo(session.handle, KeyMapper.LALT, KeyMapper.TAB)
        "new_tab" -> KeyMapper.sendCombo(session.handle, KeyMapper.LCTRL, KeyMapper.T)
        "play_pause" -> session.sendMediaControlV2(
            command = FfiRemoteMediaAction.PLAY_PAUSE,
            volumePercent = null,
            muted = null,
        )

        "mute_pc" -> session.sendMediaControlV2(
            command = null,
            volumePercent = null,
            muted = !hostMediaState.muted,
        )

        "lock_pc" -> session.sendPowerAction(FfiRemotePowerAction.LOCK)
        "sleep_pc" -> session.sendPowerAction(FfiRemotePowerAction.SLEEP)
        "cut" -> KeyMapper.sendCombo(session.handle, KeyMapper.LCTRL, KeyMapper.X)
        "select_all" -> KeyMapper.sendCombo(session.handle, KeyMapper.LCTRL, KeyMapper.A)
        "save" -> KeyMapper.sendCombo(session.handle, KeyMapper.LCTRL, KeyMapper.S)
        "find" -> KeyMapper.sendCombo(session.handle, KeyMapper.LCTRL, KeyMapper.F)
        "close_tab" -> KeyMapper.sendCombo(session.handle, KeyMapper.LCTRL, KeyMapper.W)
        "refresh" -> KeyMapper.sendTap(session.handle, KeyMapper.F5)
        "media_prev" -> session.sendMediaControlV2(
            command = FfiRemoteMediaAction.PREV_TRACK,
            volumePercent = null,
            muted = null,
        )

        "media_next" -> session.sendMediaControlV2(
            command = FfiRemoteMediaAction.NEXT_TRACK,
            volumePercent = null,
            muted = null,
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DeckControllerTab(
    session: ActiveClientSession,
    hostMediaState: HostMediaState,
) {
    val context = LocalContext.current
    val view = LocalView.current
    var overrides by remember(context) { mutableStateOf(VeloxPrefs.getDeckTileOverrides(context)) }
    var armedSlotIndex by remember { mutableStateOf<Int?>(null) }
    var editingSlotIndex by remember { mutableStateOf<Int?>(null) }

    LaunchedEffect(armedSlotIndex) {
        if (armedSlotIndex != null) {
            delay(POWER_CONFIRM_TIMEOUT_MS)
            armedSlotIndex = null
        }
    }

    BackHandler(enabled = editingSlotIndex != null) {
        editingSlotIndex = null
    }

    Box(modifier = Modifier.fillMaxSize()) {
        BoxWithConstraints(modifier = Modifier.fillMaxSize()) {
            val isLandscape = maxWidth > maxHeight
            val cols = if (isLandscape) 4 else 3
            val rows = if (isLandscape) 3 else 4

            Column(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(
                        text = tr("Tieni premuto un tasto per personalizzarlo"),
                        style = MaterialTheme.typography.labelSmall,
                        color = VeloxColors.TextSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    if (overrides.isNotEmpty()) {
                        Surface(
                            onClick = {
                                VeloxPrefs.resetDeckTileOverrides(context)
                                overrides = emptyMap()
                                armedSlotIndex = null
                                session.showNotice(tr("Deck ripristinato ai valori predefiniti"))
                            },
                            shape = AetherPillShape,
                            color = VeloxColors.GlassBase.copy(alpha = 0.78f),
                            border = BorderStroke(1.dp, GlassCardBorderBrush),
                        ) {
                            Text(
                                text = tr("Ripristina"),
                                style = MaterialTheme.typography.labelSmall.copy(
                                    fontWeight = FontWeight.SemiBold,
                                ),
                                color = VeloxColors.TextSecondary,
                                modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                                maxLines = 1,
                                softWrap = false,
                            )
                        }
                    }
                }

                Column(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    for (r in 0 until rows) {
                        Row(
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            for (c in 0 until cols) {
                                val slotIndex = r * cols + c
                                val overrideEntry = overrides[slotIndex]
                                val actionId = overrideEntry?.first
                                    ?: DEFAULT_DECK_SLOT_ACTION_IDS[slotIndex]
                                val preset = findDeckPreset(actionId)
                                val displayLabel = overrideEntry?.second?.takeIf { it.isNotBlank() }
                                    ?: preset.localizedLabel()
                                val isArmed = armedSlotIndex == slotIndex
                                val isMutedActive = preset.id == "mute_pc" && hostMediaState.muted

                                Surface(
                                    modifier = Modifier
                                        .weight(1f)
                                        .fillMaxHeight()
                                        .clip(AetherCardShape)
                                        .combinedClickable(
                                            onClick = {
                                                view.performHapticFeedback(
                                                    HapticFeedbackConstants.KEYBOARD_TAP,
                                                )
                                                if (preset.requiresTwoTapConfirm) {
                                                    if (isArmed) {
                                                        armedSlotIndex = null
                                                        executeDeckPreset(
                                                            preset.id,
                                                            session,
                                                            hostMediaState,
                                                        )
                                                        session.showNotice(
                                                            trf("Eseguito: %s", displayLabel),
                                                        )
                                                    } else {
                                                        armedSlotIndex = slotIndex
                                                        session.showNotice(
                                                            trf(
                                                                "Tocca di nuovo %s per confermare",
                                                                displayLabel,
                                                            ),
                                                        )
                                                    }
                                                } else {
                                                    armedSlotIndex = null
                                                    executeDeckPreset(
                                                        preset.id,
                                                        session,
                                                        hostMediaState,
                                                    )
                                                    if (preset.id == "lock_pc") {
                                                        session.showNotice(
                                                            trf("Eseguito: %s", displayLabel),
                                                        )
                                                    }
                                                }
                                            },
                                            onLongClick = {
                                                view.performHapticFeedback(
                                                    HapticFeedbackConstants.LONG_PRESS,
                                                )
                                                armedSlotIndex = null
                                                editingSlotIndex = slotIndex
                                            },
                                        ),
                                    shape = AetherCardShape,
                                    color = when {
                                        isArmed -> VeloxColors.RoseContainer.copy(alpha = 0.90f)
                                        isMutedActive -> VeloxColors.AmberContainer.copy(alpha = 0.85f)
                                        else -> VeloxColors.GlassBase.copy(alpha = 0.82f)
                                    },
                                    border = BorderStroke(
                                        width = if (isArmed || isMutedActive) 1.4.dp else 1.dp,
                                        brush = when {
                                            isArmed -> Brush.linearGradient(
                                                listOf(VeloxColors.Rose, VeloxColors.RoseBorder),
                                            )
                                            isMutedActive -> Brush.linearGradient(
                                                listOf(VeloxColors.Amber, VeloxColors.AmberBorder),
                                            )
                                            else -> GlassCardBorderBrush
                                        },
                                    ),
                                ) {
                                    Column(
                                        modifier = Modifier
                                            .fillMaxSize()
                                            .background(FluentGlassElevatedFillBrush)
                                            .padding(horizontal = 8.dp, vertical = 8.dp),
                                        verticalArrangement = Arrangement.Center,
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                    ) {
                                        Text(
                                            text = preset.glyph,
                                            style = MaterialTheme.typography.titleMedium.copy(
                                                fontWeight = FontWeight.Bold,
                                            ),
                                            color = when {
                                                isArmed -> VeloxColors.RoseOnContainer
                                                preset.isDanger -> VeloxColors.Amber
                                                else -> VeloxColors.Cyan
                                            },
                                            maxLines = 1,
                                        )
                                        Spacer(modifier = Modifier.height(4.dp))
                                        Text(
                                            text = if (isArmed) tr("Conferma?") else displayLabel,
                                            style = MaterialTheme.typography.labelMedium.copy(
                                                fontWeight = FontWeight.SemiBold,
                                            ),
                                            color = if (isArmed) {
                                                VeloxColors.RoseOnContainer
                                            } else {
                                                VeloxColors.TextPrimary
                                            },
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            textAlign = TextAlign.Center,
                                        )
                                        Text(
                                            text = preset.shortcutHint,
                                            style = MaterialTheme.typography.labelSmall.copy(
                                                fontSize = 10.sp,
                                            ),
                                            color = VeloxColors.TextSecondary,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            textAlign = TextAlign.Center,
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        val editSlot = editingSlotIndex
        if (editSlot != null) {
            val currentOverride = overrides[editSlot]
            val currentActionId = currentOverride?.first ?: DEFAULT_DECK_SLOT_ACTION_IDS[editSlot]
            val currentPreset = findDeckPreset(currentActionId)
            val initialLabel = currentOverride?.second?.takeIf { it.isNotBlank() }
                ?: currentPreset.localizedLabel()

            DeckTileEditorOverlay(
                slotNumber = editSlot + 1,
                initialActionId = currentActionId,
                initialLabel = initialLabel,
                onSave = { selectedActionId, customLabel ->
                    overrides = VeloxPrefs.saveDeckTileOverride(
                        context = context,
                        slotIndex = editSlot,
                        actionId = selectedActionId,
                        customLabel = customLabel,
                    )
                    editingSlotIndex = null
                },
                onDismiss = { editingSlotIndex = null },
            )
        }
    }
}

@Composable
private fun DeckTileEditorOverlay(
    slotNumber: Int,
    initialActionId: String,
    initialLabel: String,
    onSave: (actionId: String, customLabel: String) -> Unit,
    onDismiss: () -> Unit,
) {
    var selectedActionId by remember(slotNumber, initialActionId) {
        mutableStateOf(initialActionId)
    }
    var labelText by remember(slotNumber, initialLabel) { mutableStateOf(initialLabel) }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black.copy(alpha = 0.62f))
            .padding(14.dp),
        contentAlignment = Alignment.Center,
    ) {
        Surface(
            modifier = Modifier
                .fillMaxWidth()
                .widthIn(max = 420.dp),
            shape = AetherCardShape,
            color = VeloxColors.GlassBase.copy(alpha = 0.96f),
            border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
            shadowElevation = 14.dp,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(FluentGlassElevatedFillBrush)
                    .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = trf("Personalizza tasto Deck #%d", slotNumber),
                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.TextPrimary,
                )

                OutlinedTextField(
                    value = labelText,
                    onValueChange = { labelText = it.take(24) },
                    singleLine = true,
                    label = { Text(tr("Etichetta tasto")) },
                    modifier = Modifier.fillMaxWidth(),
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedTextColor = VeloxColors.TextPrimary,
                        unfocusedTextColor = VeloxColors.TextPrimary,
                        focusedBorderColor = VeloxColors.Cyan,
                        unfocusedBorderColor = VeloxColors.GlassBorderTop,
                        focusedLabelColor = VeloxColors.Cyan,
                        unfocusedLabelColor = VeloxColors.TextSecondary,
                    ),
                )

                Text(
                    text = tr("Azione predefinita"),
                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                    color = VeloxColors.TextSecondary,
                )

                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 210.dp)
                        .verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    DECK_PRESET_CATALOG.chunked(2).forEach { pair ->
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            pair.forEach { preset ->
                                val isSelected = preset.id == selectedActionId
                                Surface(
                                    onClick = {
                                        val prevDefault = findDeckPreset(selectedActionId).localizedLabel()
                                        selectedActionId = preset.id
                                        if (labelText.isBlank() || labelText == prevDefault) {
                                            labelText = preset.localizedLabel()
                                        }
                                    },
                                    modifier = Modifier
                                        .weight(1f)
                                        .heightIn(min = 44.dp),
                                    shape = AetherPillShape,
                                    color = if (isSelected) {
                                        AetherActivePillFill
                                    } else {
                                        VeloxColors.GlassBase.copy(alpha = 0.72f)
                                    },
                                    border = BorderStroke(
                                        1.dp,
                                        if (isSelected) {
                                            AetherActivePillBorder
                                        } else {
                                            VeloxColors.GlassBorderMid
                                        },
                                    ),
                                ) {
                                    Row(
                                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    ) {
                                        Text(
                                            text = preset.glyph,
                                            style = MaterialTheme.typography.labelMedium,
                                            color = VeloxColors.Cyan,
                                        )
                                        Text(
                                            text = preset.localizedLabel(),
                                            style = MaterialTheme.typography.labelSmall.copy(
                                                fontWeight = if (isSelected) {
                                                    FontWeight.Bold
                                                } else {
                                                    FontWeight.Medium
                                                },
                                            ),
                                            color = if (isSelected) {
                                                VeloxColors.CyanOnContainer
                                            } else {
                                                VeloxColors.TextPrimary
                                            },
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f),
                                        )
                                    }
                                }
                            }
                            if (pair.size == 1) {
                                Spacer(modifier = Modifier.weight(1f))
                            }
                        }
                    }
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    OutlinedButton(
                        onClick = onDismiss,
                        modifier = Modifier
                            .weight(1f)
                            .heightIn(min = 46.dp),
                        shape = AetherPillShape,
                        border = BorderStroke(1.dp, GlassCardBorderBrush),
                        colors = ButtonDefaults.outlinedButtonColors(
                            containerColor = VeloxColors.GlassBase.copy(alpha = 0.70f),
                            contentColor = VeloxColors.TextPrimary,
                        ),
                    ) {
                        Text(tr("Annulla"), maxLines = 1)
                    }
                    Button(
                        onClick = {
                            val chosenPreset = findDeckPreset(selectedActionId)
                            val finalLabel = labelText.trim().ifEmpty {
                                chosenPreset.localizedLabel()
                            }
                            onSave(selectedActionId, finalLabel)
                        },
                        modifier = Modifier
                            .weight(1f)
                            .heightIn(min = 46.dp),
                        shape = AetherPillShape,
                        colors = ButtonDefaults.buttonColors(
                            containerColor = VeloxColors.Cyan,
                            contentColor = VeloxColors.CyanDeep,
                        ),
                    ) {
                        Text(tr("Salva"), maxLines = 1)
                    }
                }
            }
        }
    }
}

/**
 * Semi-transparent Aether Glass Xbox 360 virtual controller overlaid directly over the live PC
 * video stream on [StreamScreen]. Reuses the exact `0x47` `sendGamepadState` channel and guarantees
 * neutral reset on toggle OFF, `ON_PAUSE`, `ON_STOP`, or dispose.
 */
@Composable
internal fun StreamGamepadOverlay(
    session: ActiveClientSession,
    lifecycleOwner: androidx.lifecycle.LifecycleOwner,
    modifier: Modifier = Modifier,
) {
    val stateHolder = remember(session) { VirtualGamepadStateHolder(session) }

    // Plug Xbox 360 virtual controller into Windows ViGEmBus / XInput at t = 0 ms on overlay mount.
    LaunchedEffect(stateHolder) {
        stateHolder.resetToNeutral()
    }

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

    val safeInsets = WindowInsets.displayCutout
        .union(WindowInsets.safeDrawing)

    BoxWithConstraints(
        modifier = modifier
            .fillMaxSize()
            .windowInsetsPadding(safeInsets)
            .padding(horizontal = 10.dp, vertical = 10.dp),
    ) {
        val isCompactWidth = maxWidth < 460.dp
        val stickSize = if (isCompactWidth) 96.dp else 112.dp
        val faceBtnSize = if (isCompactWidth) 42.dp else 46.dp

        // Top-left shoulder corner: LT + LB
        Row(
            modifier = Modifier
                .align(Alignment.TopStart)
                .padding(top = 34.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            GamepadTriggerButton(
                label = "LT",
                onPressedChange = { stateHolder.setTrigger(isLeft = true, pressed = it) },
                modifier = Modifier.width(56.dp),
                overlayAlpha = 0.56f,
            )
            GamepadBitButton(
                label = "LB",
                bit = GamepadController.XINPUT_LEFT_SHOULDER,
                stateHolder = stateHolder,
                modifier = Modifier.width(56.dp),
                overlayAlpha = 0.56f,
            )
        }

        // Top-right shoulder corner: RB + RT
        Row(
            modifier = Modifier
                .align(Alignment.TopEnd)
                .padding(top = 34.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            GamepadBitButton(
                label = "RB",
                bit = GamepadController.XINPUT_RIGHT_SHOULDER,
                stateHolder = stateHolder,
                modifier = Modifier.width(56.dp),
                overlayAlpha = 0.56f,
            )
            GamepadTriggerButton(
                label = "RT",
                onPressedChange = { stateHolder.setTrigger(isLeft = false, pressed = it) },
                modifier = Modifier.width(56.dp),
                overlayAlpha = 0.56f,
            )
        }

        // Bottom-left cluster: Left Analog Stick + D-Pad
        if (isCompactWidth) {
            Column(
                modifier = Modifier.align(Alignment.BottomStart),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                horizontalAlignment = Alignment.Start,
            ) {
                GamepadDpadCluster(
                    stateHolder = stateHolder,
                    buttonSize = 38.dp,
                    overlayAlpha = 0.56f,
                )
                AnalogThumbStick(
                    label = "LS",
                    size = stickSize,
                    onStickChanged = { x, y ->
                        stateHolder.setStick(isLeft = true, xNorm = x, yNormScreen = y)
                    },
                    overlayAlpha = 0.56f,
                )
            }
        } else {
            Row(
                modifier = Modifier.align(Alignment.BottomStart),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.Bottom,
            ) {
                AnalogThumbStick(
                    label = "LS",
                    size = stickSize,
                    onStickChanged = { x, y ->
                        stateHolder.setStick(isLeft = true, xNorm = x, yNormScreen = y)
                    },
                    overlayAlpha = 0.56f,
                )
                GamepadDpadCluster(
                    stateHolder = stateHolder,
                    buttonSize = 40.dp,
                    overlayAlpha = 0.56f,
                )
            }
        }

        // Bottom-center: compact Back / Start pills
        Row(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .padding(bottom = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            GamepadBitButton(
                label = tr("Back"),
                bit = GamepadController.XINPUT_BACK,
                stateHolder = stateHolder,
                compact = true,
                modifier = Modifier.width(64.dp),
                overlayAlpha = 0.54f,
            )
            GamepadBitButton(
                label = tr("Start"),
                bit = GamepadController.XINPUT_START,
                stateHolder = stateHolder,
                compact = true,
                modifier = Modifier.width(64.dp),
                overlayAlpha = 0.54f,
            )
        }

        // Bottom-right cluster: Right Analog Stick + ABXY
        if (isCompactWidth) {
            Column(
                modifier = Modifier.align(Alignment.BottomEnd),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                horizontalAlignment = Alignment.End,
            ) {
                GamepadAbxyCluster(
                    stateHolder = stateHolder,
                    buttonSize = faceBtnSize,
                    overlayAlpha = 0.56f,
                )
                AnalogThumbStick(
                    label = "RS",
                    size = stickSize,
                    onStickChanged = { x, y ->
                        stateHolder.setStick(isLeft = false, xNorm = x, yNormScreen = y)
                    },
                    overlayAlpha = 0.56f,
                )
            }
        } else {
            Row(
                modifier = Modifier.align(Alignment.BottomEnd),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.Bottom,
            ) {
                AnalogThumbStick(
                    label = "RS",
                    size = stickSize,
                    onStickChanged = { x, y ->
                        stateHolder.setStick(isLeft = false, xNorm = x, yNormScreen = y)
                    },
                    overlayAlpha = 0.56f,
                )
                GamepadAbxyCluster(
                    stateHolder = stateHolder,
                    buttonSize = faceBtnSize,
                    overlayAlpha = 0.56f,
                )
            }
        }
    }
}

@Composable
private fun AnalogThumbStick(
    label: String,
    size: Dp,
    onStickChanged: (xNorm: Float, yNormScreen: Float) -> Unit,
    overlayAlpha: Float = 0.84f,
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
            .background(VeloxColors.GlassBase.copy(alpha = overlayAlpha))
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
private fun GamepadDpadCluster(
    stateHolder: VirtualGamepadStateHolder,
    buttonSize: Dp = 44.dp,
    overlayAlpha: Float = 0.84f,
) {
    val btnSize = buttonSize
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
            overlayAlpha = overlayAlpha,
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
                overlayAlpha = overlayAlpha,
            )
            GamepadBitButton(
                label = "▶",
                bit = GamepadController.XINPUT_DPAD_RIGHT,
                stateHolder = stateHolder,
                compact = true,
                modifier = Modifier.size(btnSize),
                overlayAlpha = overlayAlpha,
            )
        }
        GamepadBitButton(
            label = "▼",
            bit = GamepadController.XINPUT_DPAD_DOWN,
            stateHolder = stateHolder,
            compact = true,
            modifier = Modifier.size(btnSize),
            overlayAlpha = overlayAlpha,
        )
    }
}

@Composable
private fun GamepadAbxyCluster(
    stateHolder: VirtualGamepadStateHolder,
    buttonSize: Dp,
    overlayAlpha: Float = 0.84f,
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
            overlayAlpha = overlayAlpha,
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
                overlayAlpha = overlayAlpha,
            )
            XboxFaceButton(
                letter = "B",
                accent = XBOX_RED,
                bit = GamepadController.XINPUT_B,
                stateHolder = stateHolder,
                size = buttonSize,
                overlayAlpha = overlayAlpha,
            )
        }
        XboxFaceButton(
            letter = "A",
            accent = XBOX_GREEN,
            bit = GamepadController.XINPUT_A,
            stateHolder = stateHolder,
            size = buttonSize,
            overlayAlpha = overlayAlpha,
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
    overlayAlpha: Float = 0.84f,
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

    val isBrightAccent = accent == XBOX_YELLOW || accent == XBOX_GREEN
    val idleAlpha = (0.22f * (overlayAlpha / 0.84f)).coerceIn(0.14f, 0.30f)
    val idleFill = if (overlayAlpha < 0.75f) {
        val overlayBase = VeloxColors.GlassBase.copy(
            alpha = (overlayAlpha + 0.16f).coerceAtMost(0.88f),
        )
        accent.copy(alpha = idleAlpha).compositeOver(overlayBase)
    } else {
        accent.copy(alpha = idleAlpha)
    }
    val pressedFill = if (isBrightAccent) {
        accent.copy(alpha = 0.94f)
    } else {
        accent.copy(alpha = 0.84f).compositeOver(Color(0xFF0B0E14))
    }
    val labelColor = if (pressed) {
        if (isBrightAccent) Color(0xFF0B0E14) else Color.White
    } else {
        VeloxColors.TextPrimary
    }
    val bg by animateColorAsState(
        targetValue = if (pressed) pressedFill else idleFill,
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
        border = BorderStroke(
            1.5.dp,
            accent.copy(
                alpha = when {
                    pressed -> 1f
                    overlayAlpha < 0.75f -> 0.86f
                    else -> 0.72f
                },
            ),
        ),
    ) {
        Box(contentAlignment = Alignment.Center) {
            Text(
                text = letter,
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.ExtraBold),
                color = labelColor,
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
    overlayAlpha: Float = 0.84f,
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
        targetValue = if (pressed) VeloxColors.CyanContainer else VeloxColors.GlassBase.copy(alpha = overlayAlpha),
        animationSpec = tween(70),
        label = "gp_btn_$label",
    )

    Surface(
        modifier = modifier
            .heightIn(min = 44.dp)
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
        shape = AetherPillShape,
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
    overlayAlpha: Float = 0.84f,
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
        targetValue = if (pressed) VeloxColors.Cyan.copy(alpha = 0.28f) else VeloxColors.GlassBase.copy(alpha = overlayAlpha),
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
        shape = AetherPillShape,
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
            shape = AetherCardShape,
            color = VeloxColors.GlassBase.copy(alpha = 0.94f),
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
