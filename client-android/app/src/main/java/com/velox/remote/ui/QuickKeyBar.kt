package com.velox.remote.ui

import android.content.Context
import android.graphics.Rect
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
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
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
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
import com.velox.remote.ffi.FfiAndroidAction
import com.velox.remote.ffi.FfiDisplayInfo
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.ffi.FfiQualityProfile
import com.velox.remote.ffi.VeloxClientHandleInterface
import com.velox.remote.input.InputMode
import com.velox.remote.input.KeyMapper
import com.velox.remote.input.PcKey
import com.velox.remote.input.TouchControllerState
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
    onSendCtrlAltDel: () -> Unit = {},
    displays: List<FfiDisplayInfo> = emptyList(),
    activeDisplayIndex: Int = 0,
    audioMuted: Boolean = false,
    onSwitchDisplay: (Int) -> Unit = {},
    onToggleAudioMute: () -> Unit = {},
    fileTransferActive: Boolean = false,
    onOpenFileTransfer: () -> Unit = {},
    onSendClipboardNow: () -> Unit = {},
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
        // Collapse / Expand pill handle + 1-tap Keyboard toggle (min 48dp touch targets)
        Row(
            modifier = Modifier
                .padding(horizontal = 8.dp)
                .horizontalScroll(rememberScrollState()),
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
                        if (audioMuted) append(" · Muto")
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

            if (hostPlatform != FfiPlatform.ANDROID) {
                Surface(
                    onClick = { onToggleImeBar(!showImeBar) },
                    modifier = Modifier
                        .heightIn(min = 48.dp)
                        .widthIn(min = 48.dp),
                    shape = RoundedCornerShape(24.dp),
                    color = if (showImeBar) {
                        VeloxColors.CyanContainer.copy(alpha = 0.94f)
                    } else {
                        VeloxColors.Obsidian.copy(alpha = 0.88f)
                    },
                    border = BorderStroke(
                        width = 1.dp,
                        color = if (showImeBar) VeloxColors.Cyan else VeloxColors.SlateBorder,
                    ),
                ) {
                    Box(
                        modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = "Tastiera",
                            style = MaterialTheme.typography.labelLarge,
                            color = if (showImeBar) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }

            Surface(
                onClick = onOpenFileTransfer,
                modifier = Modifier
                    .heightIn(min = 48.dp)
                    .widthIn(min = 48.dp)
                    .semantics {
                        contentDescription = if (fileTransferActive) {
                            "Trasferimento file attivo, apri pannello"
                        } else {
                            "Apri trasferimento file e progetti"
                        }
                    },
                shape = RoundedCornerShape(24.dp),
                color = if (fileTransferActive) {
                    VeloxColors.CyanContainer.copy(alpha = 0.96f)
                } else {
                    VeloxColors.Obsidian.copy(alpha = 0.88f)
                },
                border = BorderStroke(
                    width = 1.dp,
                    color = if (fileTransferActive) VeloxColors.Cyan else VeloxColors.SlateBorder,
                ),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    if (fileTransferActive) {
                        Box(
                            modifier = Modifier
                                .size(7.dp)
                                .background(VeloxColors.Cyan, CircleShape),
                        )
                    }
                    Text(
                        text = "File",
                        style = MaterialTheme.typography.labelLarge,
                        color = if (fileTransferActive) {
                            VeloxColors.CyanOnContainer
                        } else {
                            VeloxColors.TextPrimary
                        },
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            Surface(
                onClick = onSendClipboardNow,
                modifier = Modifier
                    .heightIn(min = 48.dp)
                    .widthIn(min = 48.dp)
                    .semantics {
                        contentDescription = "Invia subito appunti locali al PC"
                    },
                shape = RoundedCornerShape(24.dp),
                color = VeloxColors.Obsidian.copy(alpha = 0.88f),
                border = BorderStroke(1.dp, VeloxColors.SlateBorder),
            ) {
                Box(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = "Appunti",
                        style = MaterialTheme.typography.labelLarge,
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            if (displays.size > 1) {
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
                val monitorLabel = "M$displayNumber/${displays.size}"
                Surface(
                    onClick = { onSwitchDisplay(nextDisplay.index.toInt()) },
                    modifier = Modifier
                        .heightIn(min = 48.dp)
                        .widthIn(min = 48.dp)
                        .semantics {
                            contentDescription = "Cambia monitor $displayNumber di ${displays.size}"
                        },
                    shape = RoundedCornerShape(24.dp),
                    color = VeloxColors.CyanContainer.copy(alpha = 0.92f),
                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                ) {
                    Box(
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = monitorLabel,
                            style = MaterialTheme.typography.labelLarge,
                            color = VeloxColors.CyanOnContainer,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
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
                            label = if (audioMuted) "Muto" else "Audio",
                            active = !audioMuted,
                            isWarning = audioMuted,
                            onClick = onToggleAudioMute,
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
                                label = "Win+X",
                                onClick = {
                                    KeyMapper.sendCombo(session, KeyMapper.LWIN, KeyMapper.X)
                                },
                            )
                            QuickKeyChip(
                                label = "Ctrl+Alt+Del",
                                isDanger = true,
                                onClick = onSendCtrlAltDel,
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
                    val targetHint = if (effectiveModifierHeld) {
                        "Modifier held · tap key…"
                    } else {
                        "Scrivi sul PC…"
                    }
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
        cornerRadius = 10f * density
        setColor(VeloxColors.SlateSurface.toArgb())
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
private fun QuickGlassPill(
    label: String,
    active: Boolean,
    isDanger: Boolean = false,
    isWarning: Boolean = false,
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

        isWarning -> {
            containerColor = VeloxColors.AmberContainer
            borderColor = VeloxColors.AmberBorder
            textColor = VeloxColors.Amber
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
            borderColor = VeloxColors.Cyan
            textColor = VeloxColors.CyanOnContainer
        }

        else -> {
            containerColor = VeloxColors.SlateContainer
            borderColor = VeloxColors.SlateBorder
            textColor = VeloxColors.TextPrimary
        }
    }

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
