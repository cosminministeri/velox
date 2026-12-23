package com.velox.remote.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.velox.remote.ffi.FfiAndroidAction
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.ffi.FfiQualityProfile
import com.velox.remote.ffi.VeloxClientHandleInterface
import com.velox.remote.input.InputMode
import com.velox.remote.input.KeyMapper
import com.velox.remote.input.TouchControllerState
import com.velox.remote.ui.theme.VeloxColors
import java.util.Locale

private const val IME_SENTINEL_A = "\u200B"
private const val IME_SENTINEL_B = "\u200C"

/**
 * Collapsible floating developer quick-action bar overlaid on top of the live video stream.
 *
 * Uses dark translucent obsidian glass matching [VeloxColors], WCAG AA contrast (>= 4.5:1),
 * and minimum 48dp touch targets across every interactive pill and key.
 */
@Composable
fun QuickKeyBar(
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
    modifier: Modifier = Modifier,
) {
    var expanded by remember { mutableStateOf(false) }

    val sendAndroidActionSafe: (FfiAndroidAction) -> Unit = { action ->
        try {
            session.sendAndroidAction(action)
        } catch (_: IllegalStateException) {
            // Session already closed.
        }
    }

    Column(
        modifier = modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        // Collapse / Expand pill handle (min 48dp touch target)
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Surface(
                onClick = { expanded = !expanded },
                modifier = Modifier
                    .heightIn(min = 48.dp)
                    .widthIn(min = 48.dp),
                shape = RoundedCornerShape(24.dp),
                color = VeloxColors.Obsidian.copy(alpha = 0.88f),
                border = BorderStroke(
                    width = 1.dp,
                    color = if (expanded) VeloxColors.CyanBorder else VeloxColors.SlateBorder,
                ),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    val modeShort = if (touchState.inputMode == InputMode.TRACKPAD) "Trackpad" else "Touch"
                    val modifierBadge = buildString {
                        if (ctrlSticky) append(" · Ctrl")
                        if (altSticky) append(" · Alt")
                    }
                    Text(
                        text = if (expanded) {
                            "Controls ▴"
                        } else {
                            "$modeShort$modifierBadge ▾"
                        },
                        style = MaterialTheme.typography.labelLarge,
                        color = if (expanded) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            if (!expanded && touchState.isZoomed) {
                QuickGlassPill(
                    label = String.format(Locale.US, "Reset %.1f×", touchState.scale),
                    active = true,
                    onClick = { touchState.resetZoom() },
                )
            }
        }

        AnimatedVisibility(
            visible = expanded,
            enter = fadeIn() + expandVertically(expandFrom = Alignment.Top),
            exit = fadeOut() + shrinkVertically(shrinkTowards = Alignment.Top),
        ) {
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 8.dp),
                shape = RoundedCornerShape(16.dp),
                color = VeloxColors.Obsidian.copy(alpha = 0.90f),
                border = BorderStroke(1.dp, VeloxColors.SlateBorder),
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 10.dp, vertical = 10.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    // Row 1: Mode switch, Zoom reset, Quality selector, Stats HUD, Disconnect
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        QuickGlassPill(
                            label = if (touchState.inputMode == InputMode.TRACKPAD) {
                                "Mode: Trackpad"
                            } else {
                                "Mode: Direct Touch"
                            },
                            active = true,
                            onClick = {
                                touchState.inputMode = if (touchState.inputMode == InputMode.TRACKPAD) {
                                    InputMode.DIRECT_TOUCH
                                } else {
                                    InputMode.TRACKPAD
                                }
                            },
                        )

                        if (touchState.isZoomed) {
                            QuickGlassPill(
                                label = String.format(Locale.US, "Reset %.1f×", touchState.scale),
                                active = true,
                                onClick = { touchState.resetZoom() },
                            )
                        }

                        QuickGlassPill(
                            label = "Quality: ${qualityProfileShortLabel(qualityProfile)}",
                            active = false,
                            onClick = {
                                onSelectQualityProfile(nextQualityProfile(qualityProfile))
                            },
                        )

                        QuickGlassPill(
                            label = if (showStatsHud) "HUD: On" else "HUD: Off",
                            active = showStatsHud,
                            onClick = onToggleStatsHud,
                        )

                        QuickGlassPill(
                            label = "Disconnect",
                            active = false,
                            isDanger = true,
                            onClick = onDisconnectClick,
                        )
                    }

                    if (hostPlatform == FfiPlatform.ANDROID) {
                        // Row 2 (Android Host): Native Android navigation controls
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            QuickGlassPill(
                                label = "Back",
                                active = false,
                                onClick = { sendAndroidActionSafe(FfiAndroidAction.BACK) },
                            )
                            QuickGlassPill(
                                label = "Home",
                                active = false,
                                onClick = { sendAndroidActionSafe(FfiAndroidAction.HOME) },
                            )
                            QuickGlassPill(
                                label = "Recents",
                                active = false,
                                onClick = { sendAndroidActionSafe(FfiAndroidAction.RECENTS) },
                            )
                            QuickGlassPill(
                                label = "Notifications",
                                active = false,
                                onClick = { sendAndroidActionSafe(FfiAndroidAction.NOTIFICATIONS) },
                            )
                            QuickGlassPill(
                                label = "Lock Screen",
                                active = false,
                                onClick = { sendAndroidActionSafe(FfiAndroidAction.LOCK_SCREEN) },
                            )
                        }
                    } else {
                        // Row 2 (PC Host): Scrollable developer keyboard strip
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
                                label = "Alt+Tab",
                                onClick = {
                                    KeyMapper.sendCombo(session, KeyMapper.LALT, KeyMapper.TAB)
                                    onClearAltSticky()
                                },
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
                                label = "Enter",
                                onClick = { KeyMapper.sendTap(session, KeyMapper.ENTER) },
                            )
                            QuickKeyChip(
                                label = "Del",
                                onClick = { KeyMapper.sendTap(session, KeyMapper.DELETE) },
                            )
                            QuickKeyChip(
                                label = if (showImeBar) "Hide KB" else "Keyboard",
                                active = showImeBar,
                                onClick = { onToggleImeBar(!showImeBar) },
                            )
                        }
                    }
                }
            }
        }
    }
}

/**
 * Compact IME text-input strip anchored above the Android soft keyboard.
 *
 * Uses a zero-width sentinel so pressing Backspace on the phone keyboard reliably emits
 * Win32 Backspace scan codes, while typed text dispatches via `sendTextInput` (or mapped
 * Set-1 scan codes when a sticky Ctrl/Alt modifier is active).
 */
@Composable
fun CompactImeInputBar(
    session: VeloxClientHandleInterface,
    modifierHeld: Boolean,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val focusRequester = remember { FocusRequester() }
    var activeSentinel by remember { mutableStateOf(IME_SENTINEL_A) }
    var fieldValue by remember {
        mutableStateOf(
            TextFieldValue(
                text = IME_SENTINEL_A,
                selection = TextRange(IME_SENTINEL_A.length),
            ),
        )
    }

    val resetToNextSentinel: () -> Unit = {
        val next = if (activeSentinel == IME_SENTINEL_A) IME_SENTINEL_B else IME_SENTINEL_A
        activeSentinel = next
        fieldValue = TextFieldValue(
            text = next,
            selection = TextRange(next.length),
        )
    }

    LaunchedEffect(Unit) {
        try {
            focusRequester.requestFocus()
        } catch (_: IllegalStateException) {
            // Focus tree not attached yet.
        }
    }

    val safeSendText: (String) -> Unit = { text ->
        if (text.isNotEmpty()) {
            try {
                session.sendTextInput(text)
            } catch (_: IllegalStateException) {
                // Session closed.
            }
        }
    }

    Surface(
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 8.dp, vertical = 6.dp),
        shape = RoundedCornerShape(14.dp),
        color = VeloxColors.Obsidian.copy(alpha = 0.94f),
        border = BorderStroke(1.dp, VeloxColors.CyanBorder),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            OutlinedTextField(
                value = fieldValue,
                onValueChange = { incoming ->
                    val newText = incoming.text
                    when {
                        newText.isEmpty() -> {
                            KeyMapper.sendTap(session, KeyMapper.BACKSPACE)
                            resetToNextSentinel()
                        }

                        incoming.composition != null -> {
                            // Wait for OEM IME composing span to commit before dispatching.
                            fieldValue = incoming
                        }

                        newText == activeSentinel -> {
                            if (fieldValue.text != activeSentinel ||
                                fieldValue.composition != null ||
                                incoming.selection != TextRange(activeSentinel.length)
                            ) {
                                resetToNextSentinel()
                            }
                        }

                        else -> {
                            val cleaned = newText
                                .replace(IME_SENTINEL_A, "")
                                .replace(IME_SENTINEL_B, "")
                            if (cleaned.isNotEmpty()) {
                                if (modifierHeld && cleaned.length == 1) {
                                    val mapped = KeyMapper.asciiToPcKey(cleaned[0])
                                    if (mapped != null) {
                                        KeyMapper.sendTap(session, mapped)
                                    } else {
                                        safeSendText(cleaned)
                                    }
                                } else {
                                    var segmentStart = 0
                                    for (i in cleaned.indices) {
                                        when (cleaned[i]) {
                                            '\n', '\r' -> {
                                                if (i > segmentStart) {
                                                    safeSendText(cleaned.substring(segmentStart, i))
                                                }
                                                KeyMapper.sendTap(session, KeyMapper.ENTER)
                                                segmentStart = i + 1
                                            }

                                            '\t' -> {
                                                if (i > segmentStart) {
                                                    safeSendText(cleaned.substring(segmentStart, i))
                                                }
                                                KeyMapper.sendTap(session, KeyMapper.TAB)
                                                segmentStart = i + 1
                                            }
                                        }
                                    }
                                    if (segmentStart < cleaned.length) {
                                        safeSendText(cleaned.substring(segmentStart))
                                    }
                                }
                            }
                            resetToNextSentinel()
                        }
                    }
                },
                modifier = Modifier
                    .weight(1f)
                    .focusRequester(focusRequester)
                    .onPreviewKeyEvent { keyEvent ->
                        if (keyEvent.key == Key.Backspace) {
                            if (keyEvent.type == KeyEventType.KeyDown) {
                                KeyMapper.sendTap(session, KeyMapper.BACKSPACE)
                                resetToNextSentinel()
                            }
                            true
                        } else {
                            false
                        }
                    },
                singleLine = true,
                visualTransformation = VisualTransformation.None,
                placeholder = {
                    Text(
                        text = if (modifierHeld) {
                            "Modifier held · tap key…"
                        } else {
                            "Type to send to remote host…"
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextMuted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                },
                textStyle = MaterialTheme.typography.bodyMedium.copy(
                    fontFamily = FontFamily.Monospace,
                    color = VeloxColors.TextPrimary,
                ),
                keyboardOptions = KeyboardOptions(
                    keyboardType = KeyboardType.Password,
                    autoCorrectEnabled = false,
                    imeAction = ImeAction.Send,
                ),
                keyboardActions = KeyboardActions(
                    onSend = { KeyMapper.sendTap(session, KeyMapper.ENTER) },
                    onDone = { KeyMapper.sendTap(session, KeyMapper.ENTER) },
                ),
                shape = RoundedCornerShape(10.dp),
                colors = OutlinedTextFieldDefaults.colors(
                    focusedBorderColor = VeloxColors.Cyan,
                    unfocusedBorderColor = VeloxColors.SlateBorder,
                    focusedTextColor = VeloxColors.TextPrimary,
                    unfocusedTextColor = VeloxColors.TextPrimary,
                    cursorColor = VeloxColors.Cyan,
                    focusedContainerColor = VeloxColors.SlateSurface,
                    unfocusedContainerColor = VeloxColors.SlateSurface,
                ),
            )

            QuickKeyChip(
                label = "Bksp",
                onClick = { KeyMapper.sendTap(session, KeyMapper.BACKSPACE) },
            )
            QuickKeyChip(
                label = "↵",
                onClick = { KeyMapper.sendTap(session, KeyMapper.ENTER) },
            )
            QuickKeyChip(
                label = "✕",
                onClick = onClose,
            )
        }
    }
}

@Composable
private fun QuickGlassPill(
    label: String,
    active: Boolean,
    isDanger: Boolean = false,
    onClick: () -> Unit,
) {
    val containerColor: Color
    val borderColor: Color
    val textColor: Color
    when {
        isDanger -> {
            containerColor = VeloxColors.RoseContainer
            borderColor = VeloxColors.RoseBorder
            textColor = VeloxColors.RoseOnContainer
        }

        active -> {
            containerColor = VeloxColors.CyanContainer
            borderColor = VeloxColors.CyanBorder
            textColor = VeloxColors.CyanOnContainer
        }

        else -> {
            containerColor = VeloxColors.SlateElevated
            borderColor = VeloxColors.SlateBorder
            textColor = VeloxColors.TextPrimary
        }
    }

    Surface(
        onClick = onClick,
        modifier = Modifier
            .heightIn(min = 48.dp)
            .widthIn(min = 48.dp),
        shape = RoundedCornerShape(12.dp),
        color = containerColor,
        border = BorderStroke(1.dp, borderColor),
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 12.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                color = textColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun QuickKeyChip(
    label: String,
    active: Boolean = false,
    onClick: () -> Unit,
) {
    val containerColor = if (active) VeloxColors.CyanContainer else VeloxColors.SlateContainer
    val borderColor = if (active) VeloxColors.Cyan else VeloxColors.SlateBorder
    val textColor = if (active) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary

    Surface(
        onClick = onClick,
        modifier = Modifier
            .heightIn(min = 48.dp)
            .widthIn(min = 48.dp),
        shape = RoundedCornerShape(10.dp),
        color = containerColor,
        border = BorderStroke(1.dp, borderColor),
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 12.dp),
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

private fun qualityProfileShortLabel(profile: FfiQualityProfile): String = when (profile) {
    FfiQualityProfile.AUTO -> "Auto"
    FfiQualityProfile.CELLULAR_LOW -> "4G"
    FfiQualityProfile.BALANCED -> "Balanced"
    FfiQualityProfile.LAN_ULTRA -> "Ultra"
}

private fun nextQualityProfile(current: FfiQualityProfile): FfiQualityProfile = when (current) {
    FfiQualityProfile.AUTO -> FfiQualityProfile.CELLULAR_LOW
    FfiQualityProfile.CELLULAR_LOW -> FfiQualityProfile.BALANCED
    FfiQualityProfile.BALANCED -> FfiQualityProfile.LAN_ULTRA
    FfiQualityProfile.LAN_ULTRA -> FfiQualityProfile.AUTO
}
