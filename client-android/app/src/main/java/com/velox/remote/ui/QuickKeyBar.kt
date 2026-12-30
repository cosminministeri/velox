package com.velox.remote.ui

import android.content.Context
import android.graphics.Rect
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.SystemClock
import android.text.InputType
import android.text.Selection
import android.util.TypedValue
import android.view.Gravity
import android.view.KeyCharacterMap
import android.view.KeyEvent
import android.view.View
import android.view.WindowInsets
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.bridge.ClipboardHistoryStore
import com.velox.remote.bridge.HostMediaState
import com.velox.remote.ffi.FfiAndroidAction
import com.velox.remote.ffi.FfiChromaMode
import com.velox.remote.ffi.FfiDisplayInfo
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.ffi.FfiQualityProfile
import com.velox.remote.ffi.FfiRemoteMediaAction
import com.velox.remote.ffi.FfiRemotePowerAction
import com.velox.remote.ffi.VeloxClientHandleInterface
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import com.velox.remote.input.InputMode
import com.velox.remote.input.KeyMapper
import com.velox.remote.input.PcKey
import com.velox.remote.input.TouchControllerState
import com.velox.remote.ui.theme.AetherActivePillBorder
import com.velox.remote.ui.theme.AetherActivePillFill
import com.velox.remote.ui.theme.AetherCardShape
import com.velox.remote.ui.theme.AetherPillShape
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.FluentGlassFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.VeloxColors
import java.text.BreakIterator
import java.util.Locale
import kotlin.math.roundToInt

private const val MAX_COMPOSING_BACKSPACE_BURST = 64
private const val MAX_DELETE_BURST = 32
private const val MAX_TEXT_PACKET_UTF16 = 256
private const val MAX_EDITTEXT_BUFFER_CHARS = 64
private const val KEEP_EDITTEXT_BUFFER_CHARS = 32
private const val IME_SHOW_FALLBACK_DELAY_MS = 120L
private const val HOST_VOLUME_THROTTLE_MS = 80L
private const val MAX_VISIBLE_CLIPBOARD_HISTORY = 10

/**
 * Compact semi-transparent Quick Controls panel opened from the single floating Velox handle.
 *
 * Uses clear Italian labels, >= 48dp touch targets, collapsible PC/Android keys and Advanced
 * sections, and vertical scrolling so every action remains accessible in short landscape viewports.
 */
@Composable
fun QuickControlsPanel(
    hostLabel: String,
    session: VeloxClientHandleInterface,
    hostPlatform: FfiPlatform,
    touchState: TouchControllerState,
    qualityProfile: FfiQualityProfile,
    ctrlSticky: Boolean,
    altSticky: Boolean,
    showStatsHud: Boolean,
    showImeBar: Boolean,
    onToggleCtrl: () -> Unit,
    onToggleAlt: () -> Unit,
    onClearCtrlSticky: () -> Unit = {},
    onClearAltSticky: () -> Unit = {},
    onToggleImeBar: (Boolean) -> Unit,
    onToggleStatsHud: () -> Unit,
    onSelectQualityProfile: (FfiQualityProfile) -> Unit,
    onDisconnectClick: () -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    onSendCtrlAltDel: () -> Unit = {},
    displays: List<FfiDisplayInfo> = emptyList(),
    activeDisplayIndex: Int = 0,
    audioMuted: Boolean = false,
    privacyModeEnabled: Boolean = false,
    onTogglePrivacyMode: (Boolean) -> Unit = {},
    micEnabled: Boolean = false,
    onToggleMic: () -> Unit = {},
    chromaMode: FfiChromaMode = FfiChromaMode.STANDARD420,
    onToggleChromaMode: (FfiChromaMode) -> Unit = {},
    onSwitchDisplay: (Int) -> Unit = {},
    onToggleAudioMute: () -> Unit = {},
    fileTransferActive: Boolean = false,
    onOpenFileTransfer: () -> Unit = {},
    onOpenDrop: () -> Unit = {},
    onOpenActivity: () -> Unit = {},
    onSendClipboardNow: () -> Unit = {},
    hostMediaState: HostMediaState = HostMediaState(),
    onMediaControlV2: (FfiRemoteMediaAction?, Int?, Boolean?) -> Unit = { _, _, _ -> },
    onSendPowerAction: (FfiRemotePowerAction) -> Unit = {},
    onSendHistoryClip: (String) -> Unit = {},
    onOpenUrlOnPc: (String) -> Unit = {},
    laserModeEnabled: Boolean = false,
    onToggleLaserMode: () -> Unit = {},
    gamepadOverlayEnabled: Boolean = false,
    onToggleGamepadOverlay: () -> Unit = {},
    onEnterPip: (() -> Unit)? = null,
) {
    var keysExpanded by remember(hostPlatform) { mutableStateOf(ctrlSticky || altSticky) }
    var pcActionsExpanded by remember(hostPlatform) { mutableStateOf(false) }
    var clipboardHistoryExpanded by remember { mutableStateOf(false) }
    var pendingPowerAction by remember(hostPlatform) { mutableStateOf<FfiRemotePowerAction?>(null) }
    var lastPendingPowerAction by remember(hostPlatform) { mutableStateOf<FfiRemotePowerAction?>(null) }
    if (pendingPowerAction != null) {
        lastPendingPowerAction = pendingPowerAction
    }
    var advancedExpanded by remember { mutableStateOf(false) }
    val clipboardHistory by ClipboardHistoryStore.items.collectAsState()

    var sliderVolume by remember {
        mutableFloatStateOf(hostMediaState.volumePercent.coerceIn(0, 100).toFloat())
    }
    var isDraggingVolume by remember { mutableStateOf(false) }
    var lastSentVolumeStep by remember {
        mutableIntStateOf(hostMediaState.volumePercent.coerceIn(0, 100))
    }
    var lastVolumeSendMs by remember { mutableLongStateOf(0L) }

    LaunchedEffect(hostMediaState.volumePercent) {
        if (!isDraggingVolume) {
            val clamped = hostMediaState.volumePercent.coerceIn(0, 100)
            sliderVolume = clamped.toFloat()
            lastSentVolumeStep = clamped
        }
    }

    val sendAndroidActionSafe: (FfiAndroidAction) -> Unit = { action ->
        try {
            session.sendAndroidAction(action)
        } catch (_: IllegalStateException) {
            // Session already closed.
        }
    }

    Surface(
        modifier = modifier
            .fillMaxWidth()
            .widthIn(max = 396.dp),
        shape = AetherCardShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.92f),
        border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(11.dp),
        ) {
            // Panel header: Host name + active mode subtitle + optional Zoom reset + Close button
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = hostLabel,
                        style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    val modeDesc = if (touchState.inputMode == InputMode.TRACKPAD) {
                        tr("Trackpad attivo")
                    } else {
                        tr("Touch diretto attivo")
                    }
                    val mutedLabel = tr("Muto")
                    val blackScreenLabel = tr("Schermo nero")
                    val statusSuffix = buildString {
                        if (ctrlSticky) append(" · Ctrl")
                        if (altSticky) append(" · Alt")
                        if (audioMuted) append(" · $mutedLabel")
                        if (micEnabled) append(" · Mic")
                        if (laserModeEnabled) append(" · Laser")
                        if (gamepadOverlayEnabled) append(" · Gamepad")
                        if (privacyModeEnabled && hostPlatform != FfiPlatform.ANDROID) {
                            append(" · $blackScreenLabel")
                        }
                    }
                    Text(
                        text = "$modeDesc$statusSuffix",
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                if (touchState.isZoomed) {
                    QuickKeyChip(
                        label = String.format(Locale.US, "Reset %.1f×", touchState.scale),
                        active = true,
                        onClick = { touchState.resetZoom() },
                    )
                }

                val closeQuickControlsDesc = tr("Chiudi controlli rapidi")
                Surface(
                    onClick = onDismiss,
                    modifier = Modifier
                        .size(48.dp)
                        .semantics { contentDescription = closeQuickControlsDesc },
                    shape = CircleShape,
                    color = VeloxColors.GlassBase.copy(alpha = 0.84f),
                    border = BorderStroke(1.dp, GlassCardBorderBrush),
                ) {
                    Box(
                        modifier = Modifier.background(FluentGlassElevatedFillBrush),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = "✕",
                            style = MaterialTheme.typography.labelLarge,
                            color = VeloxColors.TextPrimary,
                        )
                    }
                }
            }

            // Primary actions grid (2-column, >= 48dp touch targets)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                QuickActionTile(
                    title = tr("Tastiera"),
                    subtitle = if (showImeBar) tr("Aperta") else tr("Scrivi testo"),
                    active = showImeBar,
                    onClick = {
                        val next = !showImeBar
                        onToggleImeBar(next)
                        if (next) onDismiss()
                    },
                    modifier = Modifier.weight(1f),
                )

                val isTrackpad = touchState.inputMode == InputMode.TRACKPAD
                QuickActionTile(
                    title = if (isTrackpad) "Trackpad" else tr("Touch diretto"),
                    subtitle = if (isTrackpad) tr("Passa a Touch") else tr("Passa a Trackpad"),
                    active = true,
                    onClick = {
                        touchState.inputMode = if (isTrackpad) {
                            InputMode.DIRECT_TOUCH
                        } else {
                            InputMode.TRACKPAD
                        }
                    },
                    modifier = Modifier.weight(1f),
                )
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                QuickActionTile(
                    title = tr("File"),
                    subtitle = if (fileTransferActive) tr("Trasferimento attivo") else tr("Invia o scarica"),
                    active = fileTransferActive,
                    showIndicatorDot = fileTransferActive,
                    onClick = {
                        onDismiss()
                        onOpenFileTransfer()
                    },
                    modifier = Modifier.weight(1f),
                )

                QuickActionTile(
                    title = tr("Appunti"),
                    subtitle = tr("Invia subito"),
                    active = false,
                    onClick = {
                        onSendClipboardNow()
                        onDismiss()
                    },
                    modifier = Modifier.weight(1f),
                )
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                QuickActionTile(
                    title = tr("Drop"),
                    subtitle = tr("Chat rapida"),
                    active = false,
                    onClick = {
                        onDismiss()
                        onOpenDrop()
                    },
                    modifier = Modifier.weight(1f),
                )

                QuickActionTile(
                    title = tr("Activity"),
                    subtitle = tr("Cronologia unificata"),
                    active = false,
                    onClick = {
                        onDismiss()
                        onOpenActivity()
                    },
                    modifier = Modifier.weight(1f),
                )
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                QuickActionTile(
                    title = if (audioMuted) tr("Muto") else "Audio",
                    subtitle = if (audioMuted) tr("Tocca per riattivare") else tr("Audio attivo"),
                    active = !audioMuted,
                    isWarning = audioMuted,
                    onClick = onToggleAudioMute,
                    modifier = Modifier.weight(1f),
                )

                QuickActionTile(
                    title = tr("Microfono"),
                    subtitle = if (micEnabled) tr("In trasmissione") else tr("Spento"),
                    active = micEnabled,
                    isLiveDanger = micEnabled,
                    showIndicatorDot = micEnabled,
                    trailingBadgeText = if (micEnabled) "LIVE" else null,
                    onClick = onToggleMic,
                    modifier = Modifier.weight(1f),
                )
            }

            val isSharp444 = chromaMode == FfiChromaMode.SHARP444
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (hostPlatform != FfiPlatform.ANDROID) {
                    QuickActionTile(
                        title = tr("Schermo Nero PC"),
                        subtitle = if (privacyModeEnabled) tr("Privacy attiva") else tr("Monitor visibile"),
                        active = privacyModeEnabled,
                        showIndicatorDot = privacyModeEnabled,
                        onClick = { onTogglePrivacyMode(!privacyModeEnabled) },
                        modifier = Modifier.weight(1f),
                    )
                }

                val sharp444Label = tr("4:4:4 Testo")
                QuickActionTile(
                    title = sharp444Label,
                    subtitle = if (isSharp444) sharp444Label else "Standard 4:2:0",
                    active = isSharp444,
                    onClick = {
                        onToggleChromaMode(
                            if (isSharp444) FfiChromaMode.STANDARD420 else FfiChromaMode.SHARP444,
                        )
                    },
                    modifier = Modifier.weight(1f),
                )

                if (hostPlatform == FfiPlatform.ANDROID && displays.size > 1) {
                    val currentPos = displays.indexOfFirst { it.index.toInt() == activeDisplayIndex }
                    val displayNumber = if (currentPos >= 0) {
                        currentPos + 1
                    } else {
                        (activeDisplayIndex + 1).coerceIn(1, displays.size)
                    }
                    val nextDisplay = if (currentPos >= 0) {
                        displays[(currentPos + 1) % displays.size]
                    } else {
                        displays.first()
                    }
                    QuickActionTile(
                        title = trf("Monitor %d/%d", displayNumber, displays.size),
                        subtitle = tr("Cambia schermo"),
                        active = true,
                        onClick = { onSwitchDisplay(nextDisplay.index.toInt()) },
                        modifier = Modifier.weight(1f),
                    )
                }
            }

            // Co-op Laser Pointer (+ Multi-Monitor tile when PC has >1 displays)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                QuickActionTile(
                    title = tr("Laser"),
                    subtitle = if (laserModeEnabled) tr("Tocca per puntare") else tr("Puntatore co-op"),
                    active = laserModeEnabled,
                    showIndicatorDot = laserModeEnabled,
                    trailingBadgeText = if (laserModeEnabled) "ON" else null,
                    onClick = {
                        val turningOn = !laserModeEnabled
                        onToggleLaserMode()
                        if (turningOn) onDismiss()
                    },
                    modifier = Modifier.weight(1f),
                )

                if (hostPlatform != FfiPlatform.ANDROID && displays.size > 1) {
                    val currentPos = displays.indexOfFirst { it.index.toInt() == activeDisplayIndex }
                    val displayNumber = if (currentPos >= 0) {
                        currentPos + 1
                    } else {
                        (activeDisplayIndex + 1).coerceIn(1, displays.size)
                    }
                    val nextDisplay = if (currentPos >= 0) {
                        displays[(currentPos + 1) % displays.size]
                    } else {
                        displays.first()
                    }
                    QuickActionTile(
                        title = trf("Monitor %d/%d", displayNumber, displays.size),
                        subtitle = tr("Cambia schermo attivo"),
                        active = true,
                        onClick = { onSwitchDisplay(nextDisplay.index.toInt()) },
                        modifier = Modifier.weight(1f),
                    )
                }
            }

            // On-Screen Gamepad Overlay over live video + Picture-in-Picture (PiP)
            if (hostPlatform != FfiPlatform.ANDROID || onEnterPip != null) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (hostPlatform != FfiPlatform.ANDROID) {
                        QuickActionTile(
                            title = tr("Gamepad"),
                            subtitle = if (gamepadOverlayEnabled) {
                                tr("Overlay attivo")
                            } else {
                                tr("Controller su schermo")
                            },
                            active = gamepadOverlayEnabled,
                            showIndicatorDot = gamepadOverlayEnabled,
                            trailingBadgeText = if (gamepadOverlayEnabled) "ON" else null,
                            onClick = {
                                val turningOn = !gamepadOverlayEnabled
                                onToggleGamepadOverlay()
                                if (turningOn) onDismiss()
                            },
                            modifier = Modifier.weight(1f),
                        )
                    }

                    if (onEnterPip != null) {
                        QuickActionTile(
                            title = tr("PiP"),
                            subtitle = tr("Finestra mobile"),
                            active = false,
                            onClick = {
                                onDismiss()
                                onEnterPip()
                            },
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }

            // Dedicated Aether Glass Media & Volume PC card (Windows hosts only)
            if (hostPlatform != FfiPlatform.ANDROID) {
                val hasTrack = hostMediaState.title.isNotBlank()
                val hostMuted = hostMediaState.muted
                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = AetherCardShape,
                    color = VeloxColors.GlassBase.copy(alpha = 0.80f),
                    border = BorderStroke(
                        1.dp,
                        if (hostMediaState.hasLiveSync) {
                            GlassCardBorderActiveBrush
                        } else {
                            GlassCardBorderBrush
                        },
                    ),
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(FluentGlassElevatedFillBrush)
                            .padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Surface(
                                modifier = Modifier.size(36.dp),
                                shape = RoundedCornerShape(10.dp),
                                color = if (hasTrack || hostMediaState.isPlaying) {
                                    VeloxColors.CyanContainer
                                } else if (hostMuted) {
                                    VeloxColors.AmberContainer
                                } else {
                                    VeloxColors.SlateContainer
                                },
                                border = BorderStroke(
                                    1.dp,
                                    if (hasTrack || hostMediaState.isPlaying) {
                                        VeloxColors.CyanBorder
                                    } else if (hostMuted) {
                                        VeloxColors.AmberBorder
                                    } else {
                                        VeloxColors.SlateBorder
                                    },
                                ),
                            ) {
                                Box(contentAlignment = Alignment.Center) {
                                    Text(
                                        text = when {
                                            hasTrack || hostMediaState.isPlaying -> "♪"
                                            hostMuted -> "🔇"
                                            else -> "🔊"
                                        },
                                        style = MaterialTheme.typography.titleMedium,
                                        color = if (hasTrack || hostMediaState.isPlaying) {
                                            VeloxColors.Cyan
                                        } else if (hostMuted) {
                                            VeloxColors.Amber
                                        } else {
                                            VeloxColors.TextPrimary
                                        },
                                    )
                                }
                            }

                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = if (hasTrack) {
                                        hostMediaState.title
                                    } else {
                                        tr("Media & Volume PC")
                                    },
                                    style = MaterialTheme.typography.labelLarge.copy(
                                        fontWeight = FontWeight.SemiBold,
                                    ),
                                    color = VeloxColors.TextPrimary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                val subtitleText = when {
                                    hasTrack -> hostMediaState.artist.ifBlank {
                                        tr("In riproduzione sul PC")
                                    }
                                    hostMediaState.hasLiveSync -> if (hostMuted) {
                                        tr("Audio PC silenziato")
                                    } else {
                                        trf("Volume PC %d%%", sliderVolume.roundToInt())
                                    }
                                    else -> tr("Controllo rapido Windows")
                                }
                                Text(
                                    text = subtitleText,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VeloxColors.TextMuted,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }

                            if (hostMediaState.hasLiveSync) {
                                Surface(
                                    shape = RoundedCornerShape(999.dp),
                                    color = VeloxColors.EmeraldContainer,
                                    border = BorderStroke(1.dp, VeloxColors.EmeraldBorder),
                                ) {
                                    Row(
                                        modifier = Modifier.padding(
                                            horizontal = 8.dp,
                                            vertical = 4.dp,
                                        ),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                                    ) {
                                        Box(
                                            modifier = Modifier
                                                .size(6.dp)
                                                .background(VeloxColors.Emerald, CircleShape),
                                        )
                                        Text(
                                            text = "Live",
                                            style = MaterialTheme.typography.labelSmall.copy(
                                                fontWeight = FontWeight.SemiBold,
                                            ),
                                            color = VeloxColors.EmeraldOnContainer,
                                            maxLines = 1,
                                            softWrap = false,
                                        )
                                    }
                                }
                            }
                        }

                        val prevTrackDesc = tr("Traccia precedente")
                        val playPauseDesc = if (hostMediaState.isPlaying) {
                            tr("Metti in pausa")
                        } else {
                            tr("Riproduci")
                        }
                        val nextTrackDesc = tr("Traccia successiva")
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Surface(
                                onClick = {
                                    onMediaControlV2(FfiRemoteMediaAction.PREV_TRACK, null, null)
                                },
                                modifier = Modifier
                                    .weight(1f)
                                    .heightIn(min = 48.dp)
                                    .semantics { contentDescription = prevTrackDesc },
                                shape = AetherPillShape,
                                color = VeloxColors.SlateContainer,
                                border = BorderStroke(1.dp, GlassCardBorderBrush),
                            ) {
                                Box(
                                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 12.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        text = "⏮",
                                        style = MaterialTheme.typography.titleMedium,
                                        color = VeloxColors.TextPrimary,
                                        maxLines = 1,
                                    )
                                }
                            }

                            Surface(
                                onClick = {
                                    onMediaControlV2(FfiRemoteMediaAction.PLAY_PAUSE, null, null)
                                },
                                modifier = Modifier
                                    .weight(2.2f)
                                    .heightIn(min = 48.dp)
                                    .semantics { contentDescription = playPauseDesc },
                                shape = AetherPillShape,
                                color = AetherActivePillFill,
                                border = BorderStroke(1.dp, AetherActivePillBorder),
                            ) {
                                Box(
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 12.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        text = if (hostMediaState.isPlaying) {
                                            "⏸ ${tr("Pausa")}"
                                        } else {
                                            "▶ ${tr("Riproduci")}"
                                        },
                                        style = MaterialTheme.typography.labelLarge.copy(
                                            fontWeight = FontWeight.SemiBold,
                                        ),
                                        color = VeloxColors.CyanOnContainer,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }

                            Surface(
                                onClick = {
                                    onMediaControlV2(FfiRemoteMediaAction.NEXT_TRACK, null, null)
                                },
                                modifier = Modifier
                                    .weight(1f)
                                    .heightIn(min = 48.dp)
                                    .semantics { contentDescription = nextTrackDesc },
                                shape = AetherPillShape,
                                color = VeloxColors.SlateContainer,
                                border = BorderStroke(1.dp, GlassCardBorderBrush),
                            ) {
                                Box(
                                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 12.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        text = "⏭",
                                        style = MaterialTheme.typography.titleMedium,
                                        color = VeloxColors.TextPrimary,
                                        maxLines = 1,
                                    )
                                }
                            }
                        }

                        HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

                        val toggleHostMuteDesc = if (hostMuted) {
                            tr("Riattiva audio PC")
                        } else {
                            tr("Silenzia audio PC")
                        }
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Text(
                                    text = tr("Volume PC"),
                                    style = MaterialTheme.typography.labelLarge,
                                    color = VeloxColors.TextSecondary,
                                )
                                Text(
                                    text = if (hostMuted) {
                                        tr("Muto")
                                    } else {
                                        "${sliderVolume.roundToInt()}%"
                                    },
                                    style = MaterialTheme.typography.labelMedium.copy(
                                        fontWeight = FontWeight.SemiBold,
                                    ),
                                    color = if (hostMuted) VeloxColors.Amber else VeloxColors.Cyan,
                                )
                            }

                            Surface(
                                onClick = {
                                    onMediaControlV2(
                                        null,
                                        ActiveClientSession.HOST_VOLUME_KEEP_LEVEL,
                                        !hostMuted,
                                    )
                                },
                                modifier = Modifier
                                    .heightIn(min = 48.dp)
                                    .semantics { contentDescription = toggleHostMuteDesc },
                                shape = AetherPillShape,
                                color = if (hostMuted) {
                                    VeloxColors.AmberContainer
                                } else {
                                    VeloxColors.SlateContainer
                                },
                                border = BorderStroke(
                                    1.dp,
                                    if (hostMuted) {
                                        VeloxColors.AmberBorder
                                    } else {
                                        VeloxColors.SlateBorder
                                    },
                                ),
                            ) {
                                Box(
                                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        text = if (hostMuted) tr("Riattiva") else tr("Muto"),
                                        style = MaterialTheme.typography.labelMedium.copy(
                                            fontWeight = FontWeight.SemiBold,
                                        ),
                                        color = if (hostMuted) {
                                            VeloxColors.Amber
                                        } else {
                                            VeloxColors.TextPrimary
                                        },
                                        maxLines = 1,
                                        softWrap = false,
                                    )
                                }
                            }
                        }

                        Slider(
                            value = sliderVolume,
                            onValueChange = { raw ->
                                isDraggingVolume = true
                                val level = raw.roundToInt().coerceIn(0, 100)
                                sliderVolume = level.toFloat()
                                val now = SystemClock.elapsedRealtime()
                                if (level != lastSentVolumeStep &&
                                    now - lastVolumeSendMs >= HOST_VOLUME_THROTTLE_MS
                                ) {
                                    lastSentVolumeStep = level
                                    lastVolumeSendMs = now
                                    val nextMuted = if (level > 0 && hostMuted) false else hostMuted
                                    onMediaControlV2(null, level, nextMuted)
                                }
                            },
                            onValueChangeFinished = {
                                isDraggingVolume = false
                                val finalLevel = sliderVolume.roundToInt().coerceIn(0, 100)
                                val nextMuted =
                                    if (finalLevel > 0 && hostMuted) false else hostMuted
                                lastSentVolumeStep = finalLevel
                                lastVolumeSendMs = SystemClock.elapsedRealtime()
                                onMediaControlV2(null, finalLevel, nextMuted)
                            },
                            valueRange = 0f..100f,
                            modifier = Modifier.fillMaxWidth(),
                            colors = SliderDefaults.colors(
                                thumbColor = if (hostMuted) VeloxColors.Amber else VeloxColors.Cyan,
                                activeTrackColor = if (hostMuted) VeloxColors.Amber else VeloxColors.Cyan,
                                inactiveTrackColor = VeloxColors.SlateContainer,
                                activeTickColor = Color.Transparent,
                                inactiveTickColor = Color.Transparent,
                            ),
                        )
                    }
                }
            }

            // Collapsible PC / Android quick keys section
            val keysSectionTitle = if (hostPlatform == FfiPlatform.ANDROID) {
                tr("Tasti Android")
            } else {
                tr("Tasti PC")
            }
            val keysSummary = buildString {
                if (ctrlSticky) append("Ctrl")
                if (altSticky) {
                    if (isNotEmpty()) append(" + ")
                    append("Alt")
                }
            }
            PanelSectionToggleRow(
                title = keysSectionTitle,
                summary = keysSummary.ifEmpty { null },
                expanded = keysExpanded,
                onClick = { keysExpanded = !keysExpanded },
            )

            AnimatedVisibility(
                visible = keysExpanded,
                enter = fadeIn(tween(160)) + expandVertically(tween(160), expandFrom = Alignment.Top) +
                    scaleIn(tween(160), initialScale = 0.96f),
                exit = fadeOut(tween(130)) + shrinkVertically(tween(130), shrinkTowards = Alignment.Top) +
                    scaleOut(tween(130), targetScale = 0.96f),
            ) {
                if (hostPlatform == FfiPlatform.ANDROID) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        QuickKeyChip(
                            label = tr("Indietro"),
                            onClick = { sendAndroidActionSafe(FfiAndroidAction.BACK) },
                        )
                        QuickKeyChip(
                            label = "Home",
                            onClick = { sendAndroidActionSafe(FfiAndroidAction.HOME) },
                        )
                        QuickKeyChip(
                            label = tr("Recenti"),
                            onClick = { sendAndroidActionSafe(FfiAndroidAction.RECENTS) },
                        )
                        QuickKeyChip(
                            label = tr("Notifiche"),
                            onClick = { sendAndroidActionSafe(FfiAndroidAction.NOTIFICATIONS) },
                        )
                        QuickKeyChip(
                            label = tr("Blocca"),
                            onClick = { sendAndroidActionSafe(FfiAndroidAction.LOCK_SCREEN) },
                        )
                    }
                } else {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        QuickKeyChip(
                            label = "Esc",
                            onClick = { KeyMapper.sendTap(session, KeyMapper.ESC) },
                        )
                        QuickKeyChip(
                            label = "Tab",
                            onClick = { KeyMapper.sendTap(session, KeyMapper.TAB) },
                        )
                        QuickKeyChip(
                            label = "Ctrl",
                            active = ctrlSticky,
                            onClick = onToggleCtrl,
                        )
                        QuickKeyChip(
                            label = "Alt",
                            active = altSticky,
                            onClick = onToggleAlt,
                        )
                        QuickKeyChip(
                            label = "Win",
                            onClick = { KeyMapper.sendTap(session, KeyMapper.LWIN) },
                        )
                        QuickKeyChip(
                            label = "Win+X",
                            onClick = { KeyMapper.sendCombo(session, KeyMapper.LWIN, KeyMapper.X) },
                        )
                        QuickKeyChip(
                            label = "Alt+Tab",
                            onClick = {
                                KeyMapper.sendCombo(session, KeyMapper.LALT, KeyMapper.TAB)
                                onClearAltSticky()
                            },
                        )
                        QuickKeyChip(
                            label = "←",
                            onClick = { KeyMapper.sendTap(session, KeyMapper.LEFT) },
                        )
                        QuickKeyChip(
                            label = "↑",
                            onClick = { KeyMapper.sendTap(session, KeyMapper.UP) },
                        )
                        QuickKeyChip(
                            label = "↓",
                            onClick = { KeyMapper.sendTap(session, KeyMapper.DOWN) },
                        )
                        QuickKeyChip(
                            label = "→",
                            onClick = { KeyMapper.sendTap(session, KeyMapper.RIGHT) },
                        )
                        QuickKeyChip(
                            label = "Ctrl+C",
                            onClick = {
                                KeyMapper.sendCombo(session, KeyMapper.LCTRL, KeyMapper.C)
                                onClearCtrlSticky()
                            },
                        )
                        QuickKeyChip(
                            label = "Ctrl+V",
                            onClick = {
                                KeyMapper.sendCombo(session, KeyMapper.LCTRL, KeyMapper.V)
                                onClearCtrlSticky()
                            },
                        )
                        QuickKeyChip(
                            label = tr("Invio"),
                            onClick = { KeyMapper.sendTap(session, KeyMapper.ENTER) },
                        )
                        QuickKeyChip(
                            label = tr("Canc"),
                            onClick = { KeyMapper.sendTap(session, KeyMapper.DELETE) },
                        )
                        QuickKeyChip(
                            label = "Ctrl+Alt+Del",
                            isDanger = true,
                            onClick = onSendCtrlAltDel,
                        )
                    }
                }
            }

            // Collapsible PC Actions section (Lock / Sleep with inline confirmation)
            if (hostPlatform != FfiPlatform.ANDROID) {
                PanelSectionToggleRow(
                    title = tr("Azioni PC"),
                    summary = tr("Blocca · Sospendi"),
                    expanded = pcActionsExpanded,
                    onClick = {
                        val next = !pcActionsExpanded
                        pcActionsExpanded = next
                        if (!next) {
                            pendingPowerAction = null
                        }
                    },
                )

                AnimatedVisibility(
                    visible = pcActionsExpanded,
                    enter = fadeIn(tween(160)) + expandVertically(tween(160), expandFrom = Alignment.Top) +
                        scaleIn(tween(160), initialScale = 0.96f),
                    exit = fadeOut(tween(130)) + shrinkVertically(tween(130), shrinkTowards = Alignment.Top) +
                        scaleOut(tween(130), targetScale = 0.96f),
                ) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = AetherCardShape,
                        color = VeloxColors.GlassBase.copy(alpha = 0.72f),
                        border = BorderStroke(1.dp, GlassCardBorderBrush),
                    ) {
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .background(FluentGlassFillBrush)
                                .padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                        Text(
                            text = tr("Potenza PC"),
                            style = MaterialTheme.typography.labelLarge,
                            color = VeloxColors.TextSecondary,
                        )

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            val lockSelected = pendingPowerAction == FfiRemotePowerAction.LOCK
                            Surface(
                                onClick = {
                                    pendingPowerAction = if (lockSelected) null else FfiRemotePowerAction.LOCK
                                },
                                modifier = Modifier
                                    .weight(1f)
                                    .heightIn(min = 48.dp),
                                shape = AetherPillShape,
                                color = if (lockSelected) {
                                    VeloxColors.AmberContainer
                                } else {
                                    VeloxColors.SlateContainer
                                },
                                border = BorderStroke(
                                    1.dp,
                                    if (lockSelected) VeloxColors.AmberBorder else VeloxColors.SlateBorder,
                                ),
                            ) {
                                Box(
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 12.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        text = tr("Blocca PC"),
                                        style = MaterialTheme.typography.labelLarge,
                                        color = if (lockSelected) VeloxColors.Amber else VeloxColors.TextPrimary,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }

                            val sleepSelected = pendingPowerAction == FfiRemotePowerAction.SLEEP
                            Surface(
                                onClick = {
                                    pendingPowerAction = if (sleepSelected) null else FfiRemotePowerAction.SLEEP
                                },
                                modifier = Modifier
                                    .weight(1f)
                                    .heightIn(min = 48.dp),
                                shape = AetherPillShape,
                                color = if (sleepSelected) {
                                    VeloxColors.RoseContainer
                                } else {
                                    VeloxColors.SlateContainer
                                },
                                border = BorderStroke(
                                    1.dp,
                                    if (sleepSelected) VeloxColors.RoseBorder else VeloxColors.SlateBorder,
                                ),
                            ) {
                                Box(
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 12.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        text = tr("Sospendi PC"),
                                        style = MaterialTheme.typography.labelLarge,
                                        color = if (sleepSelected) VeloxColors.RoseOnContainer else VeloxColors.TextPrimary,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                        }

                        AnimatedVisibility(
                            visible = pendingPowerAction != null,
                            enter = fadeIn(tween(160)) + expandVertically(tween(160), expandFrom = Alignment.Top) +
                                scaleIn(tween(160), initialScale = 0.96f),
                            exit = fadeOut(tween(130)) + shrinkVertically(tween(130), shrinkTowards = Alignment.Top) +
                                scaleOut(tween(130), targetScale = 0.96f),
                        ) {
                            val action = pendingPowerAction ?: lastPendingPowerAction
                            if (action != null) {
                                val isSleep = action == FfiRemotePowerAction.SLEEP
                                val promptText = if (isSleep) {
                                    tr("Confermi Sospendi?")
                                } else {
                                    tr("Confermi Blocca?")
                                }
                                Surface(
                                    modifier = Modifier.fillMaxWidth(),
                                    shape = RoundedCornerShape(16.dp),
                                    color = if (isSleep) VeloxColors.RoseContainer else VeloxColors.AmberContainer,
                                    border = BorderStroke(
                                        1.dp,
                                        if (isSleep) VeloxColors.RoseBorder else VeloxColors.AmberBorder,
                                    ),
                                ) {
                                    Column(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .padding(10.dp),
                                        verticalArrangement = Arrangement.spacedBy(8.dp),
                                    ) {
                                        Text(
                                            text = promptText,
                                            style = MaterialTheme.typography.bodySmall.copy(
                                                fontWeight = FontWeight.SemiBold,
                                            ),
                                            color = if (isSleep) {
                                                VeloxColors.RoseOnContainer
                                            } else {
                                                VeloxColors.Amber
                                            },
                                            maxLines = 2,
                                            overflow = TextOverflow.Ellipsis,
                                        )

                                        Row(
                                            modifier = Modifier.fillMaxWidth(),
                                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                                        ) {
                                            Surface(
                                                onClick = { pendingPowerAction = null },
                                                modifier = Modifier
                                                    .weight(1f)
                                                    .heightIn(min = 48.dp),
                                                shape = AetherPillShape,
                                                color = VeloxColors.Obsidian.copy(alpha = 0.55f),
                                                border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                            ) {
                                                Box(
                                                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                                                    contentAlignment = Alignment.Center,
                                                ) {
                                                    Text(
                                                        text = tr("Annulla"),
                                                        style = MaterialTheme.typography.labelMedium,
                                                        color = VeloxColors.TextPrimary,
                                                        maxLines = 1,
                                                        softWrap = false,
                                                    )
                                                }
                                            }

                                            Surface(
                                                onClick = {
                                                    pendingPowerAction = null
                                                    onSendPowerAction(action)
                                                },
                                                modifier = Modifier
                                                    .weight(1f)
                                                    .heightIn(min = 48.dp),
                                                shape = AetherPillShape,
                                                color = if (isSleep) VeloxColors.Rose else VeloxColors.Amber,
                                            ) {
                                                Box(
                                                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                                                    contentAlignment = Alignment.Center,
                                                ) {
                                                    Text(
                                                        text = tr("Sì"),
                                                        style = MaterialTheme.typography.labelMedium.copy(
                                                            fontWeight = FontWeight.Bold,
                                                        ),
                                                        color = VeloxColors.CyanDeep,
                                                        maxLines = 1,
                                                        softWrap = false,
                                                    )
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        }
                    }
                }
            }

            // Collapsible Clipboard History section (closed by default, ReZume 1-tap Open URL)
            val visibleClipboardHistory = remember(clipboardHistory) {
                clipboardHistory.take(MAX_VISIBLE_CLIPBOARD_HISTORY)
            }
            var historyNowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
            LaunchedEffect(clipboardHistoryExpanded, visibleClipboardHistory) {
                if (clipboardHistoryExpanded) {
                    historyNowMs = System.currentTimeMillis()
                }
            }
            val historySummary = if (visibleClipboardHistory.isEmpty()) {
                null
            } else {
                "${visibleClipboardHistory.size}"
            }
            PanelSectionToggleRow(
                title = tr("Cronologia Appunti"),
                summary = historySummary,
                expanded = clipboardHistoryExpanded,
                onClick = { clipboardHistoryExpanded = !clipboardHistoryExpanded },
            )

            AnimatedVisibility(
                visible = clipboardHistoryExpanded,
                enter = fadeIn(tween(160)) + expandVertically(tween(160), expandFrom = Alignment.Top) +
                    scaleIn(tween(160), initialScale = 0.96f),
                exit = fadeOut(tween(130)) + shrinkVertically(tween(130), shrinkTowards = Alignment.Top) +
                    scaleOut(tween(130), targetScale = 0.96f),
            ) {
                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = AetherCardShape,
                    color = VeloxColors.GlassBase.copy(alpha = 0.72f),
                    border = BorderStroke(1.dp, GlassCardBorderBrush),
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(FluentGlassFillBrush)
                            .padding(10.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                    if (visibleClipboardHistory.isEmpty()) {
                        Text(
                            text = tr("Nessun appunto recente"),
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.TextMuted,
                            modifier = Modifier.padding(horizontal = 4.dp, vertical = 6.dp),
                        )
                    } else {
                        val openLinkOnPcDesc = tr("Apri link sul PC")
                        val clearHistoryDesc = tr("Svuota cronologia appunti")
                        visibleClipboardHistory.forEach { item ->
                            key(item.id) {
                                val validUrl = remember(item.id, item.text, hostPlatform) {
                                    if (hostPlatform != FfiPlatform.ANDROID) {
                                        ActiveClientSession.validateHttpUrlSafe(item.text)
                                    } else {
                                        null
                                    }
                                }
                                val sourceBadge = item.sourceDevice
                                    ?: if (item.fromRemote) tr("PC") else tr("Telefono")
                                val relativeTime = formatRelativeClipboardTime(
                                    timestampMs = item.timestampMs,
                                    nowMs = historyNowMs,
                                )
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Surface(
                                        onClick = {
                                            onSendHistoryClip(item.text)
                                            onDismiss()
                                        },
                                        modifier = Modifier
                                            .weight(1f)
                                            .heightIn(min = 48.dp),
                                        shape = RoundedCornerShape(10.dp),
                                        color = VeloxColors.SlateContainer,
                                        border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
                                    ) {
                                        Column(
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .padding(horizontal = 10.dp, vertical = 8.dp),
                                            verticalArrangement = Arrangement.spacedBy(4.dp),
                                        ) {
                                            Row(
                                                modifier = Modifier.fillMaxWidth(),
                                                verticalAlignment = Alignment.CenterVertically,
                                                horizontalArrangement = Arrangement.SpaceBetween,
                                            ) {
                                                Surface(
                                                    modifier = Modifier.widthIn(max = 172.dp),
                                                    shape = RoundedCornerShape(6.dp),
                                                    color = if (item.fromRemote) {
                                                        VeloxColors.IndigoContainer
                                                    } else {
                                                        VeloxColors.SlateElevated
                                                    },
                                                    border = BorderStroke(
                                                        1.dp,
                                                        if (item.fromRemote) {
                                                            VeloxColors.IndigoBorder
                                                        } else {
                                                            VeloxColors.SlateBorder
                                                        },
                                                    ),
                                                ) {
                                                    Text(
                                                        text = sourceBadge,
                                                        style = MaterialTheme.typography.labelSmall,
                                                        color = if (item.fromRemote) {
                                                            VeloxColors.Indigo
                                                        } else {
                                                            VeloxColors.TextSecondary
                                                        },
                                                        maxLines = 1,
                                                        overflow = TextOverflow.Ellipsis,
                                                        modifier = Modifier.padding(
                                                            horizontal = 6.dp,
                                                            vertical = 2.dp,
                                                        ),
                                                    )
                                                }
                                                Spacer(modifier = Modifier.size(6.dp))
                                                Text(
                                                    text = relativeTime,
                                                    style = MaterialTheme.typography.labelSmall,
                                                    color = VeloxColors.TextMuted,
                                                    maxLines = 1,
                                                    softWrap = false,
                                                )
                                            }
                                            Text(
                                                text = item.preview,
                                                style = MaterialTheme.typography.bodySmall,
                                                color = VeloxColors.TextPrimary,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                    }

                                    if (validUrl != null) {
                                        Surface(
                                            onClick = {
                                                onOpenUrlOnPc(validUrl)
                                                onDismiss()
                                            },
                                            modifier = Modifier
                                                .heightIn(min = 48.dp)
                                                .widthIn(min = 48.dp)
                                                .semantics { contentDescription = openLinkOnPcDesc },
                                            shape = AetherPillShape,
                                            color = VeloxColors.Cyan,
                                            border = BorderStroke(1.dp, VeloxColors.GlassHighlight),
                                        ) {
                                            Box(
                                                modifier = Modifier.padding(
                                                    horizontal = 12.dp,
                                                    vertical = 12.dp,
                                                ),
                                                contentAlignment = Alignment.Center,
                                            ) {
                                                Text(
                                                    text = tr("Apri su PC"),
                                                    style = MaterialTheme.typography.labelMedium.copy(
                                                        fontWeight = FontWeight.Bold,
                                                    ),
                                                    color = VeloxColors.CyanDeep,
                                                    maxLines = 1,
                                                    softWrap = false,
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.End,
                        ) {
                            Surface(
                                onClick = { ClipboardHistoryStore.clear() },
                                modifier = Modifier
                                    .heightIn(min = 48.dp)
                                    .semantics { contentDescription = clearHistoryDesc },
                                shape = AetherPillShape,
                                color = Color.Transparent,
                            ) {
                                Box(
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 12.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        text = tr("Svuota"),
                                        style = MaterialTheme.typography.labelMedium,
                                        color = VeloxColors.TextMuted,
                                        maxLines = 1,
                                    )
                                }
                            }
                        }
                    }
                    }
                }
            }

            // Collapsible Advanced section (Quality selector + Stats HUD toggle)
            val advSummary = buildString {
                append(qualityProfileShortLabel(qualityProfile))
                if (showStatsHud) append(" · Stats")
            }
            PanelSectionToggleRow(
                title = tr("Avanzate"),
                summary = advSummary,
                expanded = advancedExpanded,
                onClick = { advancedExpanded = !advancedExpanded },
            )

            AnimatedVisibility(
                visible = advancedExpanded,
                enter = fadeIn(tween(160)) + expandVertically(tween(160), expandFrom = Alignment.Top) +
                    scaleIn(tween(160), initialScale = 0.96f),
                exit = fadeOut(tween(130)) + shrinkVertically(tween(130), shrinkTowards = Alignment.Top) +
                    scaleOut(tween(130), targetScale = 0.96f),
            ) {
                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = AetherCardShape,
                    color = VeloxColors.GlassBase.copy(alpha = 0.72f),
                    border = BorderStroke(1.dp, GlassCardBorderBrush),
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(FluentGlassFillBrush)
                            .padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                    Text(
                        text = tr("Qualità video"),
                        style = MaterialTheme.typography.labelLarge,
                        color = VeloxColors.TextSecondary,
                    )

                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        val profiles = listOf(
                            FfiQualityProfile.AUTO,
                            FfiQualityProfile.CELLULAR_LOW,
                            FfiQualityProfile.BALANCED,
                            FfiQualityProfile.LAN_ULTRA,
                            FfiQualityProfile.ULTRA120,
                        )
                        profiles.forEach { profile ->
                            QuickKeyChip(
                                label = qualityProfileShortLabel(profile),
                                active = qualityProfile == profile,
                                onClick = { onSelectQualityProfile(profile) },
                            )
                        }
                    }

                    HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

                    Surface(
                        onClick = onToggleStatsHud,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 48.dp),
                        shape = RoundedCornerShape(10.dp),
                        color = Color.Transparent,
                    ) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 4.dp, vertical = 4.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = tr("Mostra statistiche"),
                                    style = MaterialTheme.typography.labelLarge,
                                    color = VeloxColors.TextPrimary,
                                )
                                Text(
                                    text = tr("Latenza, FPS e bitrate in sovraimpressione"),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VeloxColors.TextMuted,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Spacer(modifier = Modifier.size(8.dp))
                            Switch(
                                checked = showStatsHud,
                                onCheckedChange = { onToggleStatsHud() },
                                colors = SwitchDefaults.colors(
                                    checkedThumbColor = VeloxColors.CyanDeep,
                                    checkedTrackColor = VeloxColors.Cyan,
                                    uncheckedThumbColor = VeloxColors.TextSecondary,
                                    uncheckedTrackColor = VeloxColors.SlateContainer,
                                    uncheckedBorderColor = VeloxColors.SlateBorder,
                                ),
                            )
                        }
                    }
                    }
                }
            }

            HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

            // Clearly separated red Disconnect pill button
            Surface(
                onClick = {
                    onDismiss()
                    onDisconnectClick()
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 48.dp),
                shape = AetherPillShape,
                color = VeloxColors.RoseContainer,
                border = BorderStroke(1.dp, VeloxColors.RoseBorder),
            ) {
                Box(
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = tr("Disconnetti"),
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.RoseOnContainer,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

/**
 * Compact native-EditText IME input strip anchored above the Android soft keyboard.
 *
 * Streams Gboard / Samsung / SwiftKey composing deltas, committed Unicode text (including
 * Italian accented letters & emoji), Backspace/Delete, Enter/Tab, sticky Ctrl/Alt shortcuts,
 * and Bluetooth/USB hardware key events instantaneously without any sentinel hacks.
 */
@Composable
fun CompactImeInputBar(
    session: VeloxClientHandleInterface,
    modifierHeld: Boolean,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
    ctrlSticky: Boolean = false,
    altSticky: Boolean = false,
) {
    val hostView = LocalView.current
    val effectiveModifierHeld = modifierHeld || ctrlSticky || altSticky
    val latestSession by rememberUpdatedState(session)
    val latestModifierHeld by rememberUpdatedState(effectiveModifierHeld)
    val latestCtrlSticky by rememberUpdatedState(ctrlSticky)
    val latestAltSticky by rememberUpdatedState(altSticky)
    val latestOnClose by rememberUpdatedState(onClose)
    val editTextHolder = remember { arrayOfNulls<RemoteImeEditText>(1) }

    val hideKeyboardSafely: () -> Unit = {
        val editText = editTextHolder[0]
        val hadEditTextToken = editText?.windowToken != null
        editText?.hideKeyboard()
        if (!hadEditTextToken) {
            val hostToken = hostView.windowToken
            if (hostToken != null) {
                hostView.context
                    .getSystemService(InputMethodManager::class.java)
                    ?.hideSoftInputFromWindow(hostToken, 0)
            }
        }
    }

    DisposableEffect(hostView) {
        onDispose {
            hideKeyboardSafely()
            editTextHolder[0] = null
        }
    }

    Surface(
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 8.dp, vertical = 6.dp),
        shape = RoundedCornerShape(22.dp),
        color = VeloxColors.GlassBase.copy(alpha = 0.94f),
        border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(horizontal = 8.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            val targetHint = if (effectiveModifierHeld) {
                tr("Tasto modificatore attivo…")
            } else {
                tr("Scrivi sul PC…")
            }
            AndroidView(
                factory = { ctx ->
                    RemoteImeEditText(
                        context = ctx,
                        sessionProvider = { latestSession },
                        modifierHeldProvider = { latestModifierHeld },
                        ctrlStickyProvider = { latestCtrlSticky },
                        altStickyProvider = { latestAltSticky },
                    ).also { view ->
                        editTextHolder[0] = view
                    }
                },
                update = { view ->
                    view.sessionProvider = { latestSession }
                    view.modifierHeldProvider = { latestModifierHeld }
                    view.ctrlStickyProvider = { latestCtrlSticky }
                    view.altStickyProvider = { latestAltSticky }
                    if (view.hint?.toString() != targetHint) {
                        view.hint = targetHint
                    }
                },
                modifier = Modifier
                    .weight(1f)
                    .heightIn(min = 48.dp),
            )

            QuickKeyChip(
                label = "Bksp",
                onClick = {
                    KeyMapper.sendTap(latestSession, KeyMapper.BACKSPACE)
                    editTextHolder[0]?.onExternalBackspace()
                },
            )
            QuickKeyChip(
                label = "↵",
                onClick = {
                    KeyMapper.sendTap(latestSession, KeyMapper.ENTER)
                    editTextHolder[0]?.clearAndResetIme()
                },
            )
            QuickKeyChip(
                label = "✕",
                onClick = {
                    hideKeyboardSafely()
                    latestOnClose()
                },
            )
        }
    }
}

private class RemoteImeEditText(
    context: Context,
    var sessionProvider: () -> VeloxClientHandleInterface,
    var modifierHeldProvider: () -> Boolean,
    var ctrlStickyProvider: () -> Boolean,
    var altStickyProvider: () -> Boolean,
) : EditText(context) {

    private val density = resources.displayMetrics.density
    private val strokePx = (1f * density).roundToInt().coerceAtLeast(1)
    private val bgDrawable = GradientDrawable().apply {
        shape = GradientDrawable.RECTANGLE
        cornerRadius = 14f * density
        setColor(VeloxColors.InputSurface.toArgb())
        setStroke(strokePx, VeloxColors.Cyan.toArgb())
    }

    private var activeConnection: RemoteInputConnection? = null
    private var pendingAutoShow = true

    private val showImeRunnable = Runnable {
        if (!isAttachedToWindow) return@Runnable
        if (!hasFocus()) {
            requestFocus()
        }
        if (showImeCompat()) {
            pendingAutoShow = false
        }
    }

    private val fallbackShowRunnable = Runnable {
        pendingAutoShow = false
        if (!isAttachedToWindow) return@Runnable
        val imm = inputMethodManager()
        if (!hasFocus()) {
            requestFocus()
            showImeCompat()
        } else if (imm == null || !imm.isActive(this)) {
            showImeCompat()
        }
    }

    private val restartInputRunnable = Runnable {
        if (isAttachedToWindow && hasFocus()) {
            inputMethodManager()?.restartInput(this)
        }
    }

    init {
        background = bgDrawable
        setTextColor(VeloxColors.TextPrimary.toArgb())
        setHintTextColor(VeloxColors.TextMuted.toArgb())
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 14f)
        typeface = Typeface.MONOSPACE
        gravity = Gravity.CENTER_VERTICAL or Gravity.START
        val padH = (12f * density).roundToInt()
        val padV = (10f * density).roundToInt()
        setPadding(padH, padV, padH, padV)
        minHeight = (48f * density).roundToInt()
        maxLines = 1
        setHorizontallyScrolling(true)
        ellipsize = null
        isFocusable = true
        isFocusableInTouchMode = true
        showSoftInputOnFocus = true
        importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_NORMAL
        imeOptions = EditorInfo.IME_ACTION_SEND or
            EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_FULLSCREEN
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (pendingAutoShow) {
            requestKeyboardOpen()
        }
    }

    override fun onWindowFocusChanged(hasWindowFocus: Boolean) {
        super.onWindowFocusChanged(hasWindowFocus)
        if (hasWindowFocus && pendingAutoShow) {
            requestKeyboardOpen()
        }
    }

    override fun onFocusChanged(focused: Boolean, direction: Int, previouslyFocusedRect: Rect?) {
        super.onFocusChanged(focused, direction, previouslyFocusedRect)
        bgDrawable.setStroke(
            strokePx,
            if (focused) VeloxColors.Cyan.toArgb() else VeloxColors.SlateBorder.toArgb(),
        )
        if (focused) {
            val len = text?.length ?: 0
            if (selectionStart != len || selectionEnd != len) {
                setSelection(len)
            }
        }
    }

    override fun onDetachedFromWindow() {
        pendingAutoShow = false
        removeCallbacks(showImeRunnable)
        removeCallbacks(fallbackShowRunnable)
        removeCallbacks(restartInputRunnable)
        val token = windowToken
        if (token != null) {
            inputMethodManager()?.hideSoftInputFromWindow(token, 0)
        }
        activeConnection = null
        super.onDetachedFromWindow()
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        val base = super.onCreateInputConnection(outAttrs) ?: return null
        outAttrs.imeOptions = (outAttrs.imeOptions and EditorInfo.IME_MASK_ACTION.inv()) or
            EditorInfo.IME_ACTION_SEND or
            EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_FULLSCREEN
        return RemoteInputConnection(base, this).also { conn ->
            activeConnection = conn
        }
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        if (event != null && handleRemoteKeyEvent(event)) {
            return true
        }
        return super.onKeyDown(keyCode, event)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent?): Boolean {
        if (event != null && isHandledRemoteKeyEvent(event)) {
            return true
        }
        return super.onKeyUp(keyCode, event)
    }

    fun requestKeyboardOpen() {
        removeCallbacks(showImeRunnable)
        removeCallbacks(fallbackShowRunnable)
        post(showImeRunnable)
        postDelayed(fallbackShowRunnable, IME_SHOW_FALLBACK_DELAY_MS)
    }

    fun hideKeyboard() {
        pendingAutoShow = false
        removeCallbacks(showImeRunnable)
        removeCallbacks(fallbackShowRunnable)
        removeCallbacks(restartInputRunnable)
        val token = windowToken
        if (token != null) {
            inputMethodManager()?.hideSoftInputFromWindow(token, 0)
        }
        clearFocus()
    }

    fun clearAndResetIme() {
        activeConnection?.resetComposing()
        text?.let { editable ->
            BaseInputConnection.removeComposingSpans(editable)
            editable.clear()
        }
        scheduleRestartInput()
    }

    fun scheduleRestartInput() {
        removeCallbacks(restartInputRunnable)
        post(restartInputRunnable)
    }

    fun onExternalBackspace() {
        val wasComposing = activeConnection?.onExternalBackspace() ?: false
        if (wasComposing) {
            activeConnection?.resetComposing()
        }
        deleteOneVisualGraphemeBeforeCursor(removeComposingSpans = wasComposing)
        if (wasComposing) {
            scheduleRestartInput()
        }
    }

    fun onConnectionClosed(connection: RemoteInputConnection) {
        if (activeConnection === connection) {
            activeConnection = null
        }
    }

    fun deleteOneVisualGraphemeBeforeCursor(removeComposingSpans: Boolean = false) {
        val editable = text ?: return
        val cursor = Selection.getSelectionStart(editable).coerceIn(0, editable.length)
        if (cursor > 0) {
            val start = previousGraphemeBoundary(editable, cursor)
            editable.delete(start, cursor)
        }
        if (removeComposingSpans) {
            BaseInputConnection.removeComposingSpans(editable)
        }
    }

    fun trimVisualBufferIfNeeded() {
        val editable = text ?: return
        if (editable.length <= MAX_EDITTEXT_BUFFER_CHARS) return
        val rawCut = (editable.length - KEEP_EDITTEXT_BUFFER_CHARS).coerceIn(0, editable.length)
        val cutIndex = nextGraphemeBoundary(editable, rawCut)
        if (cutIndex in 1 until editable.length) {
            editable.delete(0, cutIndex)
        }
    }

    fun handleRemoteKeyEvent(event: KeyEvent): Boolean {
        if (!isHandledRemoteKeyEvent(event)) {
            return false
        }
        if (event.action != KeyEvent.ACTION_DOWN) {
            return true
        }
        val session = sessionProvider()
        val conn = activeConnection
        val ctrlSticky = ctrlStickyProvider()
        val altSticky = altStickyProvider()

        when (event.keyCode) {
            KeyEvent.KEYCODE_DEL -> {
                val wasComposing = conn?.onExternalBackspace() ?: false
                if (wasComposing) {
                    conn?.resetComposing()
                }
                deleteOneVisualGraphemeBeforeCursor(removeComposingSpans = wasComposing)
                if (wasComposing) {
                    scheduleRestartInput()
                }
                sendKeyTapWithHardwareModifiers(session, KeyMapper.BACKSPACE, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_FORWARD_DEL -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.DELETE, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.ENTER, event, ctrlSticky, altSticky)
                clearAndResetIme()
                return true
            }

            KeyEvent.KEYCODE_TAB -> {
                conn?.resetComposing()
                sendKeyTapWithHardwareModifiers(session, KeyMapper.TAB, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_ESCAPE -> {
                conn?.resetComposing()
                sendKeyTapWithHardwareModifiers(session, KeyMapper.ESC, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_DPAD_UP -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.UP, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_DPAD_DOWN -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.DOWN, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_DPAD_LEFT -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.LEFT, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_DPAD_RIGHT -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.RIGHT, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_MOVE_HOME -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.HOME, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_MOVE_END -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.END, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_PAGE_UP -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.PGUP, event, ctrlSticky, altSticky)
                return true
            }

            KeyEvent.KEYCODE_PAGE_DOWN -> {
                sendKeyTapWithHardwareModifiers(session, KeyMapper.PGDN, event, ctrlSticky, altSticky)
                return true
            }
        }

        // Physical keyboard Ctrl/Alt shortcut (e.g. Bluetooth keyboard Ctrl+C / Alt+F4).
        if (event.isCtrlPressed || event.isAltPressed) {
            val baseChar = event.getUnicodeChar(0)
            val mapped = if (baseChar in 1..127) KeyMapper.asciiToPcKey(baseChar.toChar()) else null
            if (mapped != null) {
                conn?.resetComposing()
                sendKeyTapWithHardwareModifiers(session, mapped, event, ctrlSticky, altSticky)
                return true
            }
        }

        // Printable Unicode character arriving via hardware keyboard or raw KeyEvent.
        val unicode = event.unicodeChar
        if (unicode != 0 &&
            (unicode and KeyCharacterMap.COMBINING_ACCENT) == 0 &&
            !Character.isISOControl(unicode)
        ) {
            val textChunk = String(Character.toChars(unicode))
            conn?.resetComposing()
            val consumedShortcut = dispatchRemoteText(session, modifierHeldProvider(), textChunk)
            if (consumedShortcut) {
                clearAndResetIme()
            } else {
                text?.append(textChunk)
                trimVisualBufferIfNeeded()
            }
            return true
        }

        return false
    }

    fun isHandledRemoteKeyEvent(event: KeyEvent): Boolean {
        when (event.keyCode) {
            KeyEvent.KEYCODE_DEL,
            KeyEvent.KEYCODE_FORWARD_DEL,
            KeyEvent.KEYCODE_ENTER,
            KeyEvent.KEYCODE_NUMPAD_ENTER,
            KeyEvent.KEYCODE_TAB,
            KeyEvent.KEYCODE_ESCAPE,
            KeyEvent.KEYCODE_DPAD_UP,
            KeyEvent.KEYCODE_DPAD_DOWN,
            KeyEvent.KEYCODE_DPAD_LEFT,
            KeyEvent.KEYCODE_DPAD_RIGHT,
            KeyEvent.KEYCODE_MOVE_HOME,
            KeyEvent.KEYCODE_MOVE_END,
            KeyEvent.KEYCODE_PAGE_UP,
            KeyEvent.KEYCODE_PAGE_DOWN,
            -> return true
        }
        if (event.isCtrlPressed || event.isAltPressed) {
            val baseChar = event.getUnicodeChar(0)
            if (baseChar in 1..127 && KeyMapper.asciiToPcKey(baseChar.toChar()) != null) {
                return true
            }
        }
        val unicode = event.unicodeChar
        return unicode != 0 &&
            (unicode and KeyCharacterMap.COMBINING_ACCENT) == 0 &&
            !Character.isISOControl(unicode)
    }

    private fun showImeCompat(): Boolean {
        val shown = inputMethodManager()?.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT) == true
        if (!shown && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            windowInsetsController?.show(WindowInsets.Type.ime())
        }
        return shown
    }

    private fun inputMethodManager(): InputMethodManager? =
        context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
}

private class RemoteInputConnection(
    target: InputConnection,
    private val editText: RemoteImeEditText,
) : InputConnectionWrapper(target, true) {

    private var composingBuffer: String = ""
    private var batchEditDepth: Int = 0
    private var pendingClearAfterBatch: Boolean = false
    private var isHandlingDelete: Boolean = false

    fun resetComposing() {
        composingBuffer = ""
    }

    /**
     * Trims one grapheme cluster from the composing buffer on external Backspace and returns
     * true when a composing buffer was active prior to the trim.
     */
    fun onExternalBackspace(): Boolean {
        if (composingBuffer.isEmpty()) return false
        composingBuffer = dropLastGraphemes(composingBuffer, 1)
        return true
    }

    override fun beginBatchEdit(): Boolean {
        batchEditDepth += 1
        return super.beginBatchEdit()
    }

    override fun endBatchEdit(): Boolean {
        val result = super.endBatchEdit()
        batchEditDepth = (batchEditDepth - 1).coerceAtLeast(0)
        if (batchEditDepth == 0) {
            if (pendingClearAfterBatch) {
                pendingClearAfterBatch = false
                editText.clearAndResetIme()
            } else if (composingBuffer.isEmpty()) {
                editText.trimVisualBufferIfNeeded()
            }
        }
        return result
    }

    override fun setComposingRegion(start: Int, end: Int): Boolean {
        val editable = editText.text
        if (editable != null) {
            val s = minOf(start, end).coerceIn(0, editable.length)
            val e = maxOf(start, end).coerceIn(0, editable.length)
            if (e == editable.length) {
                composingBuffer = editable.subSequence(s, e).toString()
                return super.setComposingRegion(start, end)
            }
            composingBuffer = ""
            BaseInputConnection.removeComposingSpans(editable)
            Selection.setSelection(editable, editable.length)
            return true
        }
        composingBuffer = ""
        return super.setComposingRegion(start, end)
    }

    override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean {
        val consumedShortcut = applyComposingDelta(text?.toString().orEmpty())
        if (consumedShortcut) {
            if (batchEditDepth == 0) {
                composingBuffer = ""
                editText.clearAndResetIme()
            } else {
                pendingClearAfterBatch = true
            }
            return true
        }
        return super.setComposingText(text, newCursorPosition)
    }

    override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
        val committed = text?.toString().orEmpty()
        val consumedShortcut = applyComposingDelta(committed)
        composingBuffer = ""

        if (consumedShortcut) {
            if (batchEditDepth == 0) {
                editText.clearAndResetIme()
            } else {
                pendingClearAfterBatch = true
            }
            return true
        }

        val visualText: CharSequence = if (committed.length > MAX_EDITTEXT_BUFFER_CHARS) {
            safeTailChars(committed, KEEP_EDITTEXT_BUFFER_CHARS)
        } else {
            text ?: ""
        }
        val result = super.commitText(visualText, newCursorPosition)
        if (committed.endsWith('\n') || committed.endsWith('\r')) {
            if (batchEditDepth == 0) {
                editText.clearAndResetIme()
            } else {
                pendingClearAfterBatch = true
            }
        } else if (batchEditDepth == 0) {
            editText.trimVisualBufferIfNeeded()
        }
        return result
    }

    override fun finishComposingText(): Boolean {
        composingBuffer = ""
        return super.finishComposingText()
    }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        if (isHandlingDelete) {
            return super.deleteSurroundingText(beforeLength, afterLength)
        }
        isHandlingDelete = true
        try {
            val beforeGraphemes = computeDeletedGraphemesBefore(beforeLength)
            val afterGraphemes = computeDeletedGraphemesAfter(afterLength)
            dispatchDeletes(beforeGraphemes, afterGraphemes)
            return super.deleteSurroundingText(beforeLength, afterLength)
        } finally {
            isHandlingDelete = false
        }
    }

    override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean {
        if (isHandlingDelete) {
            return super.deleteSurroundingTextInCodePoints(beforeLength, afterLength)
        }
        isHandlingDelete = true
        try {
            val beforeGraphemes = computeDeletedGraphemesBeforeCodePoints(beforeLength)
            val afterGraphemes = computeDeletedGraphemesAfterCodePoints(afterLength)
            dispatchDeletes(beforeGraphemes, afterGraphemes)
            return super.deleteSurroundingTextInCodePoints(beforeLength, afterLength)
        } finally {
            isHandlingDelete = false
        }
    }

    override fun sendKeyEvent(event: KeyEvent?): Boolean {
        if (event != null && editText.handleRemoteKeyEvent(event)) {
            return true
        }
        return super.sendKeyEvent(event)
    }

    override fun performEditorAction(editorAction: Int): Boolean {
        return when (editorAction) {
            EditorInfo.IME_ACTION_SEND,
            EditorInfo.IME_ACTION_DONE,
            EditorInfo.IME_ACTION_GO,
            EditorInfo.IME_ACTION_SEARCH,
            EditorInfo.IME_ACTION_NEXT,
            EditorInfo.IME_ACTION_UNSPECIFIED,
            -> {
                composingBuffer = ""
                KeyMapper.sendTap(editText.sessionProvider(), KeyMapper.ENTER)
                editText.clearAndResetIme()
                true
            }

            else -> super.performEditorAction(editorAction)
        }
    }

    override fun closeConnection() {
        composingBuffer = ""
        batchEditDepth = 0
        pendingClearAfterBatch = false
        editText.onConnectionClosed(this)
        super.closeConnection()
    }

    private fun applyComposingDelta(nextText: String): Boolean {
        val lcp = commonGraphemePrefixEndIndex(composingBuffer, nextText)
        val removedCount = if (lcp < composingBuffer.length) {
            countGraphemeClusters(composingBuffer, lcp, composingBuffer.length)
                .coerceAtMost(MAX_COMPOSING_BACKSPACE_BURST)
        } else {
            0
        }
        val session = editText.sessionProvider()
        repeat(removedCount) {
            KeyMapper.sendTap(session, KeyMapper.BACKSPACE)
        }
        val added = nextText.substring(lcp)
        val consumedShortcut = if (added.isNotEmpty()) {
            dispatchRemoteText(session, editText.modifierHeldProvider(), added)
        } else {
            false
        }
        composingBuffer = if (consumedShortcut && batchEditDepth == 0) "" else nextText
        return consumedShortcut
    }

    private fun dispatchDeletes(beforeGraphemes: Int, afterGraphemes: Int) {
        val session = editText.sessionProvider()
        if (beforeGraphemes > 0) {
            val clampedBefore = beforeGraphemes.coerceAtMost(MAX_DELETE_BURST)
            if (composingBuffer.isNotEmpty()) {
                composingBuffer = dropLastGraphemes(composingBuffer, clampedBefore)
            }
            repeat(clampedBefore) {
                KeyMapper.sendTap(session, KeyMapper.BACKSPACE)
            }
        }
        if (afterGraphemes > 0) {
            val clampedAfter = afterGraphemes.coerceAtMost(MAX_DELETE_BURST)
            repeat(clampedAfter) {
                KeyMapper.sendTap(session, KeyMapper.DELETE)
            }
        }
    }

    private fun computeDeletedGraphemesBefore(beforeLength: Int): Int {
        if (beforeLength <= 0) return 0
        val editable = editText.text ?: return beforeLength
        val selStart = Selection.getSelectionStart(editable).coerceIn(0, editable.length)
        if (selStart == 0) return beforeLength
        return if (beforeLength <= selStart) {
            countGraphemeClusters(editable, selStart - beforeLength, selStart)
        } else {
            countGraphemeClusters(editable, 0, selStart) + (beforeLength - selStart)
        }
    }

    private fun computeDeletedGraphemesAfter(afterLength: Int): Int {
        if (afterLength <= 0) return 0
        val editable = editText.text ?: return afterLength
        val selEnd = Selection.getSelectionEnd(editable).coerceIn(0, editable.length)
        val available = editable.length - selEnd
        if (available <= 0) return afterLength
        return if (afterLength <= available) {
            countGraphemeClusters(editable, selEnd, selEnd + afterLength)
        } else {
            countGraphemeClusters(editable, selEnd, editable.length) + (afterLength - available)
        }
    }

    private fun computeDeletedGraphemesBeforeCodePoints(beforeCodePoints: Int): Int {
        if (beforeCodePoints <= 0) return 0
        val editable = editText.text ?: return beforeCodePoints
        val selStart = Selection.getSelectionStart(editable).coerceIn(0, editable.length)
        if (selStart == 0) return beforeCodePoints
        var pos = selStart
        var remaining = beforeCodePoints
        while (pos > 0 && remaining > 0) {
            val cp = Character.codePointBefore(editable, pos)
            pos -= Character.charCount(cp)
            remaining -= 1
        }
        return countGraphemeClusters(editable, pos, selStart) + remaining
    }

    private fun computeDeletedGraphemesAfterCodePoints(afterCodePoints: Int): Int {
        if (afterCodePoints <= 0) return 0
        val editable = editText.text ?: return afterCodePoints
        val selEnd = Selection.getSelectionEnd(editable).coerceIn(0, editable.length)
        if (selEnd >= editable.length) return afterCodePoints
        var pos = selEnd
        var remaining = afterCodePoints
        while (pos < editable.length && remaining > 0) {
            val cp = Character.codePointAt(editable, pos)
            pos += Character.charCount(cp)
            remaining -= 1
        }
        return countGraphemeClusters(editable, selEnd, pos) + remaining
    }
}

private fun sendKeyTapWithHardwareModifiers(
    session: VeloxClientHandleInterface,
    key: PcKey,
    event: KeyEvent,
    ctrlSticky: Boolean,
    altSticky: Boolean,
) {
    val pressCtrl = event.isCtrlPressed && !ctrlSticky
    val pressAlt = event.isAltPressed && !altSticky
    val pressShift = event.isShiftPressed
    if (pressCtrl) KeyMapper.sendKeyState(session, KeyMapper.LCTRL, pressed = true)
    if (pressAlt) KeyMapper.sendKeyState(session, KeyMapper.LALT, pressed = true)
    if (pressShift) KeyMapper.sendKeyState(session, KeyMapper.LSHIFT, pressed = true)
    KeyMapper.sendTap(session, key)
    if (pressShift) KeyMapper.sendKeyState(session, KeyMapper.LSHIFT, pressed = false)
    if (pressAlt) KeyMapper.sendKeyState(session, KeyMapper.LALT, pressed = false)
    if (pressCtrl) KeyMapper.sendKeyState(session, KeyMapper.LCTRL, pressed = false)
}

/**
 * Dispatches text to the remote host. Returns true when a sticky Ctrl/Alt modifier consumed
 * the input as a hardware shortcut scan code (so callers can reset the local staging buffer).
 */
private fun dispatchRemoteText(
    session: VeloxClientHandleInterface,
    modifierHeld: Boolean,
    raw: String,
): Boolean {
    if (raw.isEmpty()) return false
    if (modifierHeld) {
        if (raw.length == 1) {
            val mapped = KeyMapper.asciiToPcKey(raw[0])
            if (mapped != null) {
                KeyMapper.sendTap(session, mapped)
                return true
            }
        } else {
            var consumedAny = false
            for (ch in raw) {
                val mapped = KeyMapper.asciiToPcKey(ch)
                if (mapped != null) {
                    KeyMapper.sendTap(session, mapped)
                    consumedAny = true
                }
            }
            if (consumedAny) {
                return true
            }
        }
    }

    val chunk = StringBuilder()
    fun flushChunk() {
        if (chunk.isNotEmpty()) {
            safeSendTextChunked(session, chunk.toString())
            chunk.setLength(0)
        }
    }

    var i = 0
    while (i < raw.length) {
        val cp = raw.codePointAt(i)
        val charCount = Character.charCount(cp)
        when (cp) {
            '\r'.code -> {
                flushChunk()
                KeyMapper.sendTap(session, KeyMapper.ENTER)
                i += if (i + 1 < raw.length && raw[i + 1] == '\n') 2 else 1
            }

            '\n'.code -> {
                flushChunk()
                KeyMapper.sendTap(session, KeyMapper.ENTER)
                i += 1
            }

            '\t'.code -> {
                flushChunk()
                KeyMapper.sendTap(session, KeyMapper.TAB)
                i += 1
            }

            0x08 -> {
                flushChunk()
                KeyMapper.sendTap(session, KeyMapper.BACKSPACE)
                i += 1
            }

            else -> {
                val isLoneSurrogate = charCount == 1 && Character.isSurrogate(raw[i])
                if (!Character.isISOControl(cp) && !isLoneSurrogate) {
                    chunk.appendCodePoint(cp)
                }
                i += charCount
            }
        }
    }
    flushChunk()
    return false
}

private fun safeSendTextChunked(session: VeloxClientHandleInterface, text: String) {
    var offset = 0
    while (offset < text.length) {
        var end = (offset + MAX_TEXT_PACKET_UTF16).coerceAtMost(text.length)
        if (end < text.length && Character.isHighSurrogate(text[end - 1])) {
            end -= 1
        }
        if (end <= offset) {
            end = (offset + Character.charCount(text.codePointAt(offset))).coerceAtMost(text.length)
        }
        val slice = text.substring(offset, end)
        if (slice.isNotEmpty()) {
            try {
                session.sendTextInput(slice)
            } catch (_: IllegalStateException) {
                return
            }
        }
        offset = end
    }
}

private fun commonGraphemePrefixEndIndex(a: String, b: String): Int {
    if (a.isEmpty() || b.isEmpty()) return 0
    val itA = BreakIterator.getCharacterInstance().apply { setText(a) }
    val itB = BreakIterator.getCharacterInstance().apply { setText(b) }
    var pos = 0
    while (true) {
        val nextA = itA.next()
        val nextB = itB.next()
        if (nextA == BreakIterator.DONE || nextB == BreakIterator.DONE) break
        val lenA = nextA - pos
        val lenB = nextB - pos
        if (lenA != lenB) break
        if (!a.regionMatches(pos, b, pos, lenA)) break
        pos = nextA
    }
    return pos
}

private fun countGraphemeClusters(text: CharSequence, start: Int, end: Int): Int {
    val s = start.coerceIn(0, text.length)
    val e = end.coerceIn(s, text.length)
    if (s >= e) return 0
    val it = BreakIterator.getCharacterInstance()
    it.setText(text.subSequence(s, e).toString())
    var count = 0
    var boundary = it.first()
    while (boundary != BreakIterator.DONE) {
        val next = it.next()
        if (next != BreakIterator.DONE) {
            count += 1
        }
        boundary = next
    }
    return count
}

private fun previousGraphemeBoundary(text: CharSequence, offset: Int): Int {
    val clamped = offset.coerceIn(0, text.length)
    if (clamped <= 0) return 0
    val it = BreakIterator.getCharacterInstance()
    it.setText(text.toString())
    val prev = it.preceding(clamped)
    return if (prev == BreakIterator.DONE) 0 else prev
}

private fun dropLastGraphemes(s: String, count: Int): String {
    if (s.isEmpty() || count <= 0) return s
    val it = BreakIterator.getCharacterInstance()
    it.setText(s)
    var end = it.last()
    var remaining = count
    while (end > 0 && remaining > 0) {
        val prev = it.previous()
        if (prev == BreakIterator.DONE) {
            end = 0
            break
        }
        end = prev
        remaining -= 1
    }
    return s.substring(0, end)
}

private fun nextGraphemeBoundary(text: CharSequence, offset: Int): Int {
    val clamped = offset.coerceIn(0, text.length)
    if (clamped <= 0 || clamped >= text.length) return clamped
    val it = BreakIterator.getCharacterInstance()
    it.setText(text.toString())
    if (it.isBoundary(clamped)) return clamped
    val next = it.following(clamped)
    return if (next == BreakIterator.DONE) text.length else next
}

private fun safeTailChars(s: String, keepChars: Int): String {
    if (s.length <= keepChars) return s
    val rawStart = (s.length - keepChars).coerceIn(0, s.length)
    val start = nextGraphemeBoundary(s, rawStart)
    return s.substring(start)
}

@Composable
private fun QuickActionTile(
    title: String,
    subtitle: String,
    active: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    isWarning: Boolean = false,
    isLiveDanger: Boolean = false,
    showIndicatorDot: Boolean = false,
    trailingBadgeText: String? = null,
) {
    val targetContainerColor: Color
    val targetBorderColor: Color
    val targetTitleColor: Color
    val targetSubtitleColor: Color
    val dotColor: Color
    when {
        isLiveDanger -> {
            targetContainerColor = VeloxColors.RoseContainer.copy(alpha = 0.88f)
            targetBorderColor = VeloxColors.RoseBorder
            targetTitleColor = VeloxColors.RoseOnContainer
            targetSubtitleColor = VeloxColors.Rose.copy(alpha = 0.90f)
            dotColor = VeloxColors.Rose
        }

        isWarning -> {
            targetContainerColor = VeloxColors.AmberContainer.copy(alpha = 0.88f)
            targetBorderColor = VeloxColors.AmberBorder
            targetTitleColor = VeloxColors.Amber
            targetSubtitleColor = VeloxColors.Amber.copy(alpha = 0.82f)
            dotColor = VeloxColors.Amber
        }

        active -> {
            targetContainerColor = VeloxColors.CyanContainer.copy(alpha = 0.82f)
            targetBorderColor = VeloxColors.CyanBorder
            targetTitleColor = VeloxColors.CyanOnContainer
            targetSubtitleColor = VeloxColors.CyanOnContainer.copy(alpha = 0.80f)
            dotColor = VeloxColors.Cyan
        }

        else -> {
            targetContainerColor = VeloxColors.GlassBase.copy(alpha = 0.78f)
            targetBorderColor = VeloxColors.SlateBorder
            targetTitleColor = VeloxColors.TextPrimary
            targetSubtitleColor = VeloxColors.TextSecondary
            dotColor = VeloxColors.Cyan
        }
    }

    val containerColor by animateColorAsState(
        targetValue = targetContainerColor,
        animationSpec = tween(durationMillis = 160),
        label = "quick_tile_bg",
    )
    val borderColor by animateColorAsState(
        targetValue = targetBorderColor,
        animationSpec = tween(durationMillis = 160),
        label = "quick_tile_border",
    )
    val titleColor by animateColorAsState(
        targetValue = targetTitleColor,
        animationSpec = tween(durationMillis = 160),
        label = "quick_tile_title",
    )
    val subtitleColor by animateColorAsState(
        targetValue = targetSubtitleColor,
        animationSpec = tween(durationMillis = 160),
        label = "quick_tile_subtitle",
    )
    val borderWidth by animateDpAsState(
        targetValue = if (active || isLiveDanger || isWarning) 1.25.dp else 1.dp,
        animationSpec = tween(durationMillis = 160),
        label = "quick_tile_border_w",
    )

    Surface(
        onClick = onClick,
        modifier = modifier.heightIn(min = 56.dp),
        shape = RoundedCornerShape(16.dp),
        color = containerColor,
        border = if (!isLiveDanger && !isWarning && !active) {
            BorderStroke(borderWidth, GlassCardBorderBrush)
        } else if (active && !isLiveDanger && !isWarning) {
            BorderStroke(borderWidth, GlassCardBorderActiveBrush)
        } else {
            BorderStroke(borderWidth, borderColor)
        },
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(if (active) FluentGlassElevatedFillBrush else FluentGlassFillBrush)
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (showIndicatorDot) {
                    Box(
                        modifier = Modifier
                            .size(7.dp)
                            .background(dotColor, CircleShape),
                    )
                }
                Text(
                    text = title,
                    style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                    color = titleColor,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                if (!trailingBadgeText.isNullOrBlank()) {
                    Surface(
                        shape = AetherPillShape,
                        color = if (isLiveDanger) VeloxColors.Rose else VeloxColors.Cyan,
                    ) {
                        Text(
                            text = trailingBadgeText,
                            style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Bold),
                            color = VeloxColors.CyanDeep,
                            maxLines = 1,
                            modifier = Modifier.padding(horizontal = 6.dp, vertical = 1.dp),
                        )
                    }
                }
            }
            Text(
                text = subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = subtitleColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun PanelSectionToggleRow(
    title: String,
    summary: String?,
    expanded: Boolean,
    onClick: () -> Unit,
) {
    val containerColor by animateColorAsState(
        targetValue = if (expanded) {
            VeloxColors.GlassBase.copy(alpha = 0.86f)
        } else {
            VeloxColors.GlassBase.copy(alpha = 0.68f)
        },
        animationSpec = tween(durationMillis = 160),
        label = "section_toggle_bg",
    )
    val borderWidth by animateDpAsState(
        targetValue = if (expanded) 1.25.dp else 1.dp,
        animationSpec = tween(durationMillis = 160),
        label = "section_toggle_border_w",
    )

    Surface(
        onClick = onClick,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp),
        shape = RoundedCornerShape(16.dp),
        color = containerColor,
        border = BorderStroke(
            width = borderWidth,
            brush = if (expanded) GlassCardBorderActiveBrush else GlassCardBorderBrush,
        ),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(if (expanded) FluentGlassElevatedFillBrush else FluentGlassFillBrush)
                .padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.labelLarge,
                color = VeloxColors.TextPrimary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (!summary.isNullOrBlank()) {
                    Text(
                        text = summary,
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.CyanOnContainer,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Text(
                    text = if (expanded) "▴" else "▾",
                    style = MaterialTheme.typography.labelLarge,
                    color = VeloxColors.TextSecondary,
                )
            }
        }
    }
}

@Composable
private fun QuickKeyChip(
    label: String,
    active: Boolean = false,
    isDanger: Boolean = false,
    onClick: () -> Unit,
) {
    val targetContainerColor: Color
    val targetBorderColor: Color
    val targetTextColor: Color
    when {
        isDanger -> {
            targetContainerColor = VeloxColors.RoseContainer
            targetBorderColor = VeloxColors.RoseBorder
            targetTextColor = VeloxColors.RoseOnContainer
        }

        active -> {
            targetContainerColor = AetherActivePillFill
            targetBorderColor = AetherActivePillBorder
            targetTextColor = VeloxColors.CyanOnContainer
        }

        else -> {
            targetContainerColor = VeloxColors.GlassBase.copy(alpha = 0.80f)
            targetBorderColor = VeloxColors.SlateBorder
            targetTextColor = VeloxColors.TextPrimary
        }
    }

    val containerColor by animateColorAsState(
        targetValue = targetContainerColor,
        animationSpec = tween(durationMillis = 160),
        label = "quick_chip_bg",
    )
    val borderColor by animateColorAsState(
        targetValue = targetBorderColor,
        animationSpec = tween(durationMillis = 160),
        label = "quick_chip_border",
    )
    val textColor by animateColorAsState(
        targetValue = targetTextColor,
        animationSpec = tween(durationMillis = 160),
        label = "quick_chip_text",
    )

    Surface(
        onClick = onClick,
        modifier = Modifier
            .heightIn(min = 44.dp)
            .widthIn(min = 48.dp),
        shape = AetherPillShape,
        color = containerColor,
        border = if (!isDanger && !active) {
            BorderStroke(1.dp, GlassCardBorderBrush)
        } else {
            BorderStroke(1.dp, borderColor)
        },
    ) {
        Box(
            modifier = Modifier
                .background(if (active) FluentGlassElevatedFillBrush else FluentGlassFillBrush)
                .padding(horizontal = 14.dp, vertical = 10.dp),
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

private fun formatRelativeClipboardTime(timestampMs: Long, nowMs: Long): String {
    val deltaSec = ((nowMs - timestampMs) / 1_000L).coerceAtLeast(0L)
    return when {
        deltaSec < 10L -> tr("Ora")
        deltaSec < 60L -> trf("%ds fa", deltaSec.toInt())
        deltaSec < 3_600L -> trf("%dm fa", (deltaSec / 60L).toInt())
        deltaSec < 86_400L -> trf("%dh fa", (deltaSec / 3_600L).toInt())
        else -> trf("%dg fa", (deltaSec / 86_400L).toInt())
    }
}

private fun qualityProfileShortLabel(profile: FfiQualityProfile): String = when (profile) {
    FfiQualityProfile.AUTO -> "Auto"
    FfiQualityProfile.CELLULAR_LOW -> "4G"
    FfiQualityProfile.BALANCED -> "1080p"
    FfiQualityProfile.LAN_ULTRA -> "Ultra"
    FfiQualityProfile.ULTRA120 -> "120 FPS"
}
