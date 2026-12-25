package com.velox.remote.input

import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.PointerId
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.isSecondaryPressed
import androidx.compose.ui.input.pointer.pointerInput
import com.velox.remote.ffi.FfiMouseButton
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.ffi.FfiTouchPhase
import com.velox.remote.ffi.VeloxClientHandleInterface
import kotlinx.coroutines.Job
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt

enum class InputMode {
    TRACKPAD,
    DIRECT_TOUCH,
}

/**
 * Computed letterboxed video bounds inside the viewport before zoom/pan transform.
 */
data class VideoViewportGeometry(
    val viewportWidth: Float,
    val viewportHeight: Float,
    val fittedWidth: Float,
    val fittedHeight: Float,
    val letterboxLeft: Float,
    val letterboxTop: Float,
) {
    val centerX: Float get() = viewportWidth * 0.5f
    val centerY: Float get() = viewportHeight * 0.5f

    companion object {
        fun compute(
            viewportWidth: Float,
            viewportHeight: Float,
            videoWidth: Int,
            videoHeight: Int,
        ): VideoViewportGeometry {
            val vw = viewportWidth.coerceAtLeast(1f)
            val vh = viewportHeight.coerceAtLeast(1f)
            val aspect = if (videoWidth > 0 && videoHeight > 0) {
                videoWidth.toFloat() / videoHeight.toFloat()
            } else {
                16f / 9f
            }

            val viewportAspect = vw / vh
            val fittedW: Float
            val fittedH: Float
            if (viewportAspect > aspect) {
                fittedH = vh
                fittedW = vh * aspect
            } else {
                fittedW = vw
                fittedH = vw / aspect
            }
            return VideoViewportGeometry(
                viewportWidth = vw,
                viewportHeight = vh,
                fittedWidth = fittedW.coerceAtLeast(1f),
                fittedHeight = fittedH.coerceAtLeast(1f),
                letterboxLeft = (vw - fittedW) * 0.5f,
                letterboxTop = (vh - fittedH) * 0.5f,
            )
        }
    }
}

/**
 * Holds viewport zoom/pan transform, active input mode, and virtual trackpad cursor state.
 */
@Stable
class TouchControllerState(
    initialInputMode: InputMode = InputMode.TRACKPAD,
) {
    var scale by mutableFloatStateOf(MIN_SCALE)
        private set
    var panX by mutableFloatStateOf(0f)
        private set
    var panY by mutableFloatStateOf(0f)
        private set

    var inputMode by mutableStateOf(initialInputMode)
    var cursorXNorm by mutableFloatStateOf(0.5f)
        private set
    var cursorYNorm by mutableFloatStateOf(0.5f)
        private set
    var isDraggingLeftButton by mutableStateOf(false)
        internal set

    internal var lastSingleTapUpMs: Long = 0L
    internal var lastSingleTapPos: Offset = Offset.Zero
    internal var lastStylusUpMs: Long = Long.MIN_VALUE

    val isZoomed: Boolean
        get() = scale > ZOOM_RESET_THRESHOLD

    fun resetZoom() {
        scale = MIN_SCALE
        panX = 0f
        panY = 0f
    }

    fun updateCursorNorm(xNorm: Float, yNorm: Float) {
        if (xNorm.isFinite()) cursorXNorm = xNorm.coerceIn(0f, 1f)
        if (yNorm.isFinite()) cursorYNorm = yNorm.coerceIn(0f, 1f)
    }

    /**
     * Converts a screen-space pointer [Offset] through inverse zoom/pan and letterbox geometry
     * into normalized `[0f, 1f]` video coordinates.
     */
    fun screenToVideoNorm(
        screenPos: Offset,
        geometry: VideoViewportGeometry,
    ): Offset {
        val safeScale = scale.coerceAtLeast(MIN_SCALE)
        val unzoomedX = geometry.centerX + (screenPos.x - geometry.centerX - panX) / safeScale
        val unzoomedY = geometry.centerY + (screenPos.y - geometry.centerY - panY) / safeScale
        val u = ((unzoomedX - geometry.letterboxLeft) / geometry.fittedWidth).coerceIn(0f, 1f)
        val v = ((unzoomedY - geometry.letterboxTop) / geometry.fittedHeight).coerceIn(0f, 1f)
        return Offset(u, v)
    }

    /**
     * Projects normalized `[0f, 1f]` video coordinates to screen-space coordinates for rendering
     * the virtual cursor indicator over the transformed video surface.
     */
    fun videoNormToScreen(
        xNorm: Float,
        yNorm: Float,
        geometry: VideoViewportGeometry,
    ): Offset {
        val unzoomedX = geometry.letterboxLeft + xNorm.coerceIn(0f, 1f) * geometry.fittedWidth
        val unzoomedY = geometry.letterboxTop + yNorm.coerceIn(0f, 1f) * geometry.fittedHeight
        val screenX = geometry.centerX + (unzoomedX - geometry.centerX) * scale + panX
        val screenY = geometry.centerY + (unzoomedY - geometry.centerY) * scale + panY
        return Offset(screenX, screenY)
    }

    /**
     * Applies focal-point pinch zoom and pan update with bounds clamping.
     */
    fun applyPinchAndPan(
        prevCentroid: Offset,
        currCentroid: Offset,
        zoomFactor: Float,
        geometry: VideoViewportGeometry,
    ) {
        if (!zoomFactor.isFinite() || zoomFactor <= 0f) return
        val oldScale = scale
        val newScale = (oldScale * zoomFactor).coerceIn(MIN_SCALE, MAX_SCALE)
        val actualFactor = newScale / oldScale

        val rawPanX = (currCentroid.x - geometry.centerX) -
            ((prevCentroid.x - geometry.centerX) - panX) * actualFactor
        val rawPanY = (currCentroid.y - geometry.centerY) -
            ((prevCentroid.y - geometry.centerY) - panY) * actualFactor

        scale = newScale
        clampPan(rawPanX, rawPanY, geometry)
    }

    fun clampToGeometry(geometry: VideoViewportGeometry) {
        clampPan(panX, panY, geometry)
    }

    private fun clampPan(
        candidateX: Float,
        candidateY: Float,
        geometry: VideoViewportGeometry,
    ) {
        if (scale <= MIN_SCALE + 0.001f) {
            panX = 0f
            panY = 0f
            return
        }
        val maxPanX = ((geometry.fittedWidth * scale - geometry.viewportWidth) * 0.5f)
            .coerceAtLeast(0f)
        val maxPanY = ((geometry.fittedHeight * scale - geometry.viewportHeight) * 0.5f)
            .coerceAtLeast(0f)
        panX = candidateX.coerceIn(-maxPanX, maxPanX)
        panY = candidateY.coerceIn(-maxPanY, maxPanY)
    }

    companion object {
        const val MIN_SCALE = 1f
        const val MAX_SCALE = 5f
        const val ZOOM_RESET_THRESHOLD = 1.05f
    }
}

private enum class GesturePhase {
    PENDING_ONE_FINGER,
    TRACKPAD_MOVE,
    TRACKPAD_LEFT_DRAG,
    DIRECT_ONE_FINGER,
    STYLUS_ACTIVE,
    PALM_REJECTED,
    TWO_FINGER_DECIDING,
    TWO_FINGER_SCROLL,
    TWO_FINGER_PINCH_PAN,
    THREE_FINGER_SWIPE,
}

/**
 * Multi-touch remote control gesture handler supporting Trackpad and Direct Touch modes,
 * native Stylus / S-Pen 1:1 sub-pixel input with barrel-button right-click and palm rejection,
 * focal-point pinch-to-zoom & pan, 2-finger scroll/right-click, double-tap-and-hold drag,
 * and 3-finger Alt+Tab / Win+Tab swipes.
 */
fun Modifier.veloxTouchInput(
    state: TouchControllerState,
    session: VeloxClientHandleInterface,
    hostPlatform: FfiPlatform,
    geometryProvider: () -> VideoViewportGeometry,
    density: Float,
    onAltReleased: () -> Unit = {},
): Modifier = pointerInput(state, session, hostPlatform) {
    // Non-consuming Stylus / S-Pen air-hover cursor tracking (1:1 sub-pixel precision).
    var lastHoverX: UShort? = null
    var lastHoverY: UShort? = null
    awaitPointerEventScope {
        while (true) {
            val event = awaitPointerEvent(PointerEventPass.Main)
            if (event.changes.any { it.pressed } || event.type == PointerEventType.Exit) {
                lastHoverX = null
                lastHoverY = null
                continue
            }
            if (event.type == PointerEventType.Move || event.type == PointerEventType.Enter) {
                val stylusHover = event.changes.firstOrNull { it.type.isStylusOrEraser() }
                if (stylusHover != null) {
                    val geom = geometryProvider()
                    val norm = state.screenToVideoNorm(stylusHover.position, geom)
                    state.updateCursorNorm(norm.x, norm.y)
                    if (hostPlatform != FfiPlatform.ANDROID) {
                        val xU16 = normToUShort(norm.x)
                        val yU16 = normToUShort(norm.y)
                        if (xU16 != lastHoverX || yU16 != lastHoverY) {
                            safeSendMouseAbs(session, xU16, yU16)
                            lastHoverX = xU16
                            lastHoverY = yU16
                        }
                    }
                }
            }
        }
    }
}.pointerInput(state, session, hostPlatform, density) {
    val safeDensity = density.coerceAtLeast(1f)
    val tapSlopPx = 12f * safeDensity
    val directDragSlopPx = 8f * safeDensity
    val doubleTapSlopPx = 46f * safeDensity
    val pinchSlopPx = 14f * safeDensity
    val scrollSlopPx = 10f * safeDensity
    val threeFingerSwipePx = 38f * safeDensity

    coroutineScope {
        val clickScope = this
        var pendingReleaseJob: Job? = null
        var pendingReleaseButton: FfiMouseButton? = null

        fun flushPendingRelease() {
            val pendingBtn = pendingReleaseButton
            pendingReleaseJob?.cancel()
            pendingReleaseJob = null
            pendingReleaseButton = null
            if (pendingBtn != null) {
                safeSendMouseButton(session, pendingBtn, false)
            }
        }

        fun sendSyntheticClick(button: FfiMouseButton, xU16: UShort?, yU16: UShort?) {
            flushPendingRelease()
            if (xU16 != null && yU16 != null) {
                safeSendMouseAbs(session, xU16, yU16)
            }
            safeSendMouseButton(session, button, true)
            pendingReleaseButton = button
            pendingReleaseJob = clickScope.launch {
                delay(SYNTHETIC_CLICK_HOLD_MS)
                pendingReleaseButton = null
                pendingReleaseJob = null
                safeSendMouseButton(session, button, false)
            }
        }

        try {
            awaitEachGesture {
        val firstDown = awaitFirstDown(requireUnconsumed = false)
        val initialEvent = currentEvent
        initialEvent.changes.forEach { it.consume() }

        val initialStylus = initialEvent.changes.firstOrNull {
            it.pressed && it.type.isStylusOrEraser()
        }
        val initialPrimary = initialStylus ?: firstDown

        val startTimeMs = initialPrimary.uptimeMillis
        val firstDownPos = initialPrimary.position
        var lastMoveTimeMs = startTimeMs
        var lastSinglePos = firstDownPos

        val isRejectedPalmDown =
            initialStylus == null &&
                firstDown.type == PointerType.Touch &&
                isWithinPalmRejectionWindow(firstDown.uptimeMillis, state.lastStylusUpMs)

        if (!isRejectedPalmDown) {
            flushPendingRelease()
        }

        val isPotentialDoubleTapDrag =
            initialStylus == null &&
                !isRejectedPalmDown &&
                state.inputMode == InputMode.TRACKPAD &&
                (startTimeMs - state.lastSingleTapUpMs) in 1L..DOUBLE_TAP_TIMEOUT_MS &&
                (firstDownPos - state.lastSingleTapPos).getDistance() <= doubleTapSlopPx

        var phase = when {
            initialStylus != null -> GesturePhase.STYLUS_ACTIVE
            isRejectedPalmDown -> GesturePhase.PALM_REJECTED
            state.inputMode == InputMode.DIRECT_TOUCH -> GesturePhase.DIRECT_ONE_FINGER
            else -> GesturePhase.PENDING_ONE_FINGER
        }

        var directMousePressed = false
        var directTouchSentDown = false
        var directDownNorm = Offset.Zero

        var activeStylusPointerId: PointerId? = initialStylus?.id
        var stylusMousePressed = false
        var stylusPressedButton: FfiMouseButton? = null
        var stylusTouchSentDown = false

        var twoFingerStartDist = 0f
        var twoFingerStartCentroid = Offset.Zero
        var twoFingerPrevDist = 0f
        var twoFingerPrevCentroid = Offset.Zero
        var twoFingerStartTimeMs = startTimeMs
        var scrollAccumX = 0f
        var scrollAccumY = 0f

        var threeFingerStartCentroid = Offset.Zero
        var threeFingerFired = false
        var prevActiveCount = initialEvent.changes.count { it.pressed }.coerceAtLeast(1)

        fun beginStylusStroke(stylusChange: PointerInputChange, secondaryPressed: Boolean) {
            val geom = geometryProvider()
            val norm = state.screenToVideoNorm(stylusChange.position, geom)
            state.updateCursorNorm(norm.x, norm.y)
            val xU16 = normToUShort(norm.x)
            val yU16 = normToUShort(norm.y)
            activeStylusPointerId = stylusChange.id
            lastSinglePos = stylusChange.position
            lastMoveTimeMs = stylusChange.uptimeMillis
            if (hostPlatform == FfiPlatform.ANDROID && !secondaryPressed) {
                safeSendTouch(session, 0.toUByte(), FfiTouchPhase.DOWN, xU16, yU16)
                stylusTouchSentDown = true
                stylusMousePressed = false
                stylusPressedButton = null
            } else {
                val btn = if (secondaryPressed) FfiMouseButton.RIGHT else FfiMouseButton.LEFT
                safeSendMouseAbs(session, xU16, yU16)
                safeSendMouseButton(session, btn, true)
                stylusMousePressed = true
                stylusPressedButton = btn
                stylusTouchSentDown = false
            }
        }

        fun finishStylusStroke(upPos: Offset, upTimeMs: Long) {
            val geom = geometryProvider()
            val norm = state.screenToVideoNorm(upPos, geom)
            state.updateCursorNorm(norm.x, norm.y)
            val xU16 = normToUShort(norm.x)
            val yU16 = normToUShort(norm.y)
            if (stylusTouchSentDown) {
                safeSendTouch(session, 0.toUByte(), FfiTouchPhase.UP, xU16, yU16)
                stylusTouchSentDown = false
            }
            if (stylusMousePressed) {
                val btn = stylusPressedButton ?: FfiMouseButton.LEFT
                safeSendMouseAbs(session, xU16, yU16)
                safeSendMouseButton(session, btn, false)
                stylusMousePressed = false
                stylusPressedButton = null
            }
            activeStylusPointerId = null
            lastMoveTimeMs = upTimeMs
            state.lastStylusUpMs = upTimeMs
        }

        if (phase == GesturePhase.STYLUS_ACTIVE && initialStylus != null) {
            beginStylusStroke(initialStylus, initialEvent.buttons.isSecondaryPressed)
        } else if (phase == GesturePhase.DIRECT_ONE_FINGER) {
            val geom = geometryProvider()
            val norm = state.screenToVideoNorm(firstDownPos, geom)
            directDownNorm = norm
            state.updateCursorNorm(norm.x, norm.y)
            val xU16 = normToUShort(norm.x)
            val yU16 = normToUShort(norm.y)
            if (hostPlatform == FfiPlatform.ANDROID) {
                safeSendTouch(session, 0.toUByte(), FfiTouchPhase.DOWN, xU16, yU16)
                directTouchSentDown = true
            } else {
                safeSendMouseAbs(session, xU16, yU16)
            }
        }

        try {
            while (true) {
                val event = awaitPointerEvent()
                val pressed = event.changes.filter { it.pressed }
                val activeCount = pressed.size

                // Stylus stroke owns the stream exclusively and rejects all concurrent palm touches.
                if (phase == GesturePhase.STYLUS_ACTIVE) {
                    val trackedStylus =
                        event.changes.firstOrNull { it.id == activeStylusPointerId }
                            ?: event.changes.firstOrNull { it.type.isStylusOrEraser() }

                    if (trackedStylus != null && trackedStylus.pressed) {
                        activeStylusPointerId = trackedStylus.id
                        val geom = geometryProvider()
                        val norm = state.screenToVideoNorm(trackedStylus.position, geom)
                        state.updateCursorNorm(norm.x, norm.y)
                        val xU16 = normToUShort(norm.x)
                        val yU16 = normToUShort(norm.y)
                        if (stylusTouchSentDown) {
                            safeSendTouch(session, 0.toUByte(), FfiTouchPhase.MOVE, xU16, yU16)
                        } else {
                            safeSendMouseAbs(session, xU16, yU16)
                        }
                        lastSinglePos = trackedStylus.position
                        lastMoveTimeMs = trackedStylus.uptimeMillis
                        prevActiveCount = activeCount
                        event.changes.forEach { it.consume() }
                        continue
                    } else {
                        val upPos = trackedStylus?.position ?: lastSinglePos
                        val upTimeMs = trackedStylus?.uptimeMillis
                            ?: event.changes.firstOrNull()?.uptimeMillis
                            ?: lastMoveTimeMs
                        finishStylusStroke(upPos, upTimeMs)
                        prevActiveCount = activeCount
                        event.changes.forEach { it.consume() }
                        if (activeCount == 0) {
                            break
                        }
                        // A palm is still resting on screen: suppress it until lift or next stylus touch.
                        phase = GesturePhase.PALM_REJECTED
                        continue
                    }
                }

                // If a stylus touches down while a palm or finger gesture is active, stylus wins immediately.
                val pressedStylus = pressed.firstOrNull { it.type.isStylusOrEraser() }
                if (pressedStylus != null) {
                    cancelActiveOneFingerDrag(
                        state = state,
                        session = session,
                        hostPlatform = hostPlatform,
                        directMousePressed = directMousePressed,
                        directTouchSentDown = directTouchSentDown,
                    )
                    directMousePressed = false
                    directTouchSentDown = false
                    flushPendingRelease()
                    phase = GesturePhase.STYLUS_ACTIVE
                    beginStylusStroke(pressedStylus, event.buttons.isSecondaryPressed)
                    prevActiveCount = activeCount
                    event.changes.forEach { it.consume() }
                    continue
                }

                if (phase == GesturePhase.PALM_REJECTED) {
                    prevActiveCount = activeCount
                    event.changes.forEach { it.consume() }
                    if (activeCount == 0) {
                        break
                    }
                    continue
                }

                if (activeCount == 0) {
                    val lastUp = event.changes.firstOrNull()
                    val upTimeMs = lastUp?.uptimeMillis ?: lastMoveTimeMs
                    val elapsedMs = upTimeMs - startTimeMs
                    val upPos = lastUp?.position ?: lastSinglePos

                    when (phase) {
                        GesturePhase.PENDING_ONE_FINGER -> {
                            // Quick 1-finger tap in Trackpad mode -> Left Click with hold duration
                            if (elapsedMs <= TAP_TIMEOUT_MS) {
                                sendSyntheticClick(
                                    button = FfiMouseButton.LEFT,
                                    xU16 = normToUShort(state.cursorXNorm),
                                    yU16 = normToUShort(state.cursorYNorm),
                                )
                                state.lastSingleTapUpMs = upTimeMs
                                state.lastSingleTapPos = upPos
                            }
                        }

                        GesturePhase.TRACKPAD_LEFT_DRAG -> {
                            safeSendMouseButton(session, FfiMouseButton.LEFT, false)
                            state.isDraggingLeftButton = false
                        }

                        GesturePhase.DIRECT_ONE_FINGER -> {
                            val geom = geometryProvider()
                            val norm = state.screenToVideoNorm(upPos, geom)
                            state.updateCursorNorm(norm.x, norm.y)
                            val xU16 = normToUShort(norm.x)
                            val yU16 = normToUShort(norm.y)
                            if (hostPlatform == FfiPlatform.ANDROID) {
                                if (directTouchSentDown) {
                                    safeSendTouch(session, 0.toUByte(), FfiTouchPhase.UP, xU16, yU16)
                                    directTouchSentDown = false
                                }
                            } else {
                                if (directMousePressed) {
                                    safeSendMouseAbs(session, xU16, yU16)
                                    safeSendMouseButton(session, FfiMouseButton.LEFT, false)
                                    directMousePressed = false
                                } else {
                                    sendSyntheticClick(
                                        button = FfiMouseButton.LEFT,
                                        xU16 = xU16,
                                        yU16 = yU16,
                                    )
                                }
                            }
                        }

                        GesturePhase.TWO_FINGER_DECIDING -> {
                            // 2-finger quick tap -> Right Click with hold duration
                            val twoElapsed = upTimeMs - twoFingerStartTimeMs
                            if (twoElapsed <= TWO_FINGER_TAP_TIMEOUT_MS) {
                                val xU16 = if (state.inputMode == InputMode.TRACKPAD) {
                                    normToUShort(state.cursorXNorm)
                                } else {
                                    null
                                }
                                val yU16 = if (state.inputMode == InputMode.TRACKPAD) {
                                    normToUShort(state.cursorYNorm)
                                } else {
                                    null
                                }
                                sendSyntheticClick(
                                    button = FfiMouseButton.RIGHT,
                                    xU16 = xU16,
                                    yU16 = yU16,
                                )
                            }
                        }

                        else -> Unit
                    }

                    prevActiveCount = activeCount
                    event.changes.forEach { it.consume() }
                    break
                }

                // Transition to 3-finger swipe when 3+ fingers are active.
                if (activeCount >= 3 && phase != GesturePhase.THREE_FINGER_SWIPE) {
                    cancelActiveOneFingerDrag(
                        state = state,
                        session = session,
                        hostPlatform = hostPlatform,
                        directMousePressed = directMousePressed,
                        directTouchSentDown = directTouchSentDown,
                    )
                    directMousePressed = false
                    directTouchSentDown = false

                    phase = GesturePhase.THREE_FINGER_SWIPE
                    threeFingerStartCentroid = centroidOf(pressed)
                    threeFingerFired = false
                } else if (activeCount == 2 &&
                    phase != GesturePhase.TWO_FINGER_DECIDING &&
                    phase != GesturePhase.TWO_FINGER_SCROLL &&
                    phase != GesturePhase.TWO_FINGER_PINCH_PAN &&
                    phase != GesturePhase.THREE_FINGER_SWIPE
                ) {
                    // Transition from 1-finger to 2-finger gesture cleanly.
                    cancelActiveOneFingerDrag(
                        state = state,
                        session = session,
                        hostPlatform = hostPlatform,
                        directMousePressed = directMousePressed,
                        directTouchSentDown = directTouchSentDown,
                    )
                    directMousePressed = false
                    directTouchSentDown = false

                    val p0 = pressed[0].position
                    val p1 = pressed[1].position
                    twoFingerStartDist = (p0 - p1).getDistance().coerceAtLeast(1f)
                    twoFingerPrevDist = twoFingerStartDist
                    twoFingerStartCentroid = (p0 + p1) * 0.5f
                    twoFingerPrevCentroid = twoFingerStartCentroid
                    twoFingerStartTimeMs = pressed[0].uptimeMillis
                    scrollAccumX = 0f
                    scrollAccumY = 0f
                    phase = GesturePhase.TWO_FINGER_DECIDING
                }

                when (phase) {
                    GesturePhase.PENDING_ONE_FINGER -> {
                        val pointer = pressed[0]
                        val travel = (pointer.position - firstDownPos).getDistance()
                        if (travel > tapSlopPx) {
                            if (isPotentialDoubleTapDrag) {
                                flushPendingRelease()
                                phase = GesturePhase.TRACKPAD_LEFT_DRAG
                                state.isDraggingLeftButton = true
                                safeSendMouseAbs(
                                    session,
                                    normToUShort(state.cursorXNorm),
                                    normToUShort(state.cursorYNorm),
                                )
                                safeSendMouseButton(session, FfiMouseButton.LEFT, true)
                            } else {
                                phase = GesturePhase.TRACKPAD_MOVE
                            }
                            applyTrackpadMove(
                                state = state,
                                session = session,
                                delta = pointer.position - lastSinglePos,
                                dtMs = (pointer.uptimeMillis - lastMoveTimeMs).coerceAtLeast(1L),
                                geometry = geometryProvider(),
                                density = safeDensity,
                            )
                            lastSinglePos = pointer.position
                            lastMoveTimeMs = pointer.uptimeMillis
                        }
                    }

                    GesturePhase.TRACKPAD_MOVE,
                    GesturePhase.TRACKPAD_LEFT_DRAG -> {
                        val pointer = pressed[0]
                        val delta = pointer.position - lastSinglePos
                        if (delta != Offset.Zero) {
                            applyTrackpadMove(
                                state = state,
                                session = session,
                                delta = delta,
                                dtMs = (pointer.uptimeMillis - lastMoveTimeMs).coerceAtLeast(1L),
                                geometry = geometryProvider(),
                                density = safeDensity,
                            )
                            lastSinglePos = pointer.position
                            lastMoveTimeMs = pointer.uptimeMillis
                        }
                    }

                    GesturePhase.DIRECT_ONE_FINGER -> {
                        val pointer = pressed[0]
                        val geom = geometryProvider()
                        val norm = state.screenToVideoNorm(pointer.position, geom)
                        state.updateCursorNorm(norm.x, norm.y)
                        val xU16 = normToUShort(norm.x)
                        val yU16 = normToUShort(norm.y)

                        if (hostPlatform == FfiPlatform.ANDROID) {
                            safeSendTouch(session, 0.toUByte(), FfiTouchPhase.MOVE, xU16, yU16)
                        } else {
                            if (!directMousePressed &&
                                (pointer.position - firstDownPos).getDistance() > directDragSlopPx
                            ) {
                                flushPendingRelease()
                                safeSendMouseAbs(
                                    session,
                                    normToUShort(directDownNorm.x),
                                    normToUShort(directDownNorm.y),
                                )
                                safeSendMouseButton(session, FfiMouseButton.LEFT, true)
                                directMousePressed = true
                            }
                            safeSendMouseAbs(session, xU16, yU16)
                        }
                        lastSinglePos = pointer.position
                        lastMoveTimeMs = pointer.uptimeMillis
                    }

                    GesturePhase.TWO_FINGER_DECIDING -> {
                        if (activeCount >= 2) {
                            val p0 = pressed[0].position
                            val p1 = pressed[1].position
                            val currDist = (p0 - p1).getDistance().coerceAtLeast(1f)
                            val currCentroid = (p0 + p1) * 0.5f
                            val distDelta = abs(currDist - twoFingerStartDist)
                            val centroidTravel = (currCentroid - twoFingerStartCentroid).getDistance()
                            val pinchRatioDelta = abs(currDist / twoFingerStartDist - 1f)

                            if (state.inputMode == InputMode.DIRECT_TOUCH) {
                                if (distDelta > directDragSlopPx || centroidTravel > directDragSlopPx) {
                                    phase = GesturePhase.TWO_FINGER_PINCH_PAN
                                    state.applyPinchAndPan(
                                        prevCentroid = twoFingerPrevCentroid,
                                        currCentroid = currCentroid,
                                        zoomFactor = currDist / twoFingerPrevDist,
                                        geometry = geometryProvider(),
                                    )
                                    twoFingerPrevDist = currDist
                                    twoFingerPrevCentroid = currCentroid
                                }
                            } else {
                                // Trackpad mode: pinch zooms smoothly, parallel drag scrolls.
                                when {
                                    distDelta > pinchSlopPx && pinchRatioDelta > 0.08f -> {
                                        phase = GesturePhase.TWO_FINGER_PINCH_PAN
                                        state.applyPinchAndPan(
                                            prevCentroid = twoFingerPrevCentroid,
                                            currCentroid = currCentroid,
                                            zoomFactor = currDist / twoFingerPrevDist,
                                            geometry = geometryProvider(),
                                        )
                                        twoFingerPrevDist = currDist
                                        twoFingerPrevCentroid = currCentroid
                                    }

                                    centroidTravel > scrollSlopPx -> {
                                        phase = GesturePhase.TWO_FINGER_SCROLL
                                        val delta = currCentroid - twoFingerPrevCentroid
                                        val sent = emitScrollDelta(
                                            session = session,
                                            accumX = scrollAccumX + delta.x,
                                            accumY = scrollAccumY + delta.y,
                                            density = safeDensity,
                                        )
                                        scrollAccumX = sent.first
                                        scrollAccumY = sent.second
                                        twoFingerPrevDist = currDist
                                        twoFingerPrevCentroid = currCentroid
                                    }
                                }
                            }
                        }
                    }

                    GesturePhase.TWO_FINGER_SCROLL -> {
                        if (activeCount >= 2) {
                            val p0 = pressed[0].position
                            val p1 = pressed[1].position
                            val currCentroid = (p0 + p1) * 0.5f
                            val currDist = (p0 - p1).getDistance().coerceAtLeast(1f)
                            if (prevActiveCount < 2) {
                                // Re-anchor cleanly if the second finger lifted and landed again.
                                twoFingerPrevCentroid = currCentroid
                                twoFingerPrevDist = currDist
                            } else {
                                val delta = currCentroid - twoFingerPrevCentroid
                                val sent = emitScrollDelta(
                                    session = session,
                                    accumX = scrollAccumX + delta.x,
                                    accumY = scrollAccumY + delta.y,
                                    density = safeDensity,
                                )
                                scrollAccumX = sent.first
                                scrollAccumY = sent.second
                                twoFingerPrevCentroid = currCentroid
                                twoFingerPrevDist = currDist
                            }
                        }
                    }

                    GesturePhase.TWO_FINGER_PINCH_PAN -> {
                        if (activeCount >= 2) {
                            val p0 = pressed[0].position
                            val p1 = pressed[1].position
                            val currDist = (p0 - p1).getDistance().coerceAtLeast(1f)
                            val currCentroid = (p0 + p1) * 0.5f
                            if (prevActiveCount < 2) {
                                // Re-anchor cleanly to avoid zoom jump when second finger re-lands.
                                twoFingerPrevDist = currDist
                                twoFingerPrevCentroid = currCentroid
                            } else {
                                val zoomFactor = currDist / twoFingerPrevDist.coerceAtLeast(1f)
                                state.applyPinchAndPan(
                                    prevCentroid = twoFingerPrevCentroid,
                                    currCentroid = currCentroid,
                                    zoomFactor = zoomFactor,
                                    geometry = geometryProvider(),
                                )
                                twoFingerPrevDist = currDist
                                twoFingerPrevCentroid = currCentroid
                            }
                        }
                    }

                    GesturePhase.THREE_FINGER_SWIPE -> {
                        if (activeCount >= 3 && !threeFingerFired) {
                            val currCentroid = centroidOf(pressed)
                            val delta = currCentroid - threeFingerStartCentroid
                            if (delta.getDistance() >= threeFingerSwipePx) {
                                threeFingerFired = true
                                if (abs(delta.x) >= abs(delta.y)) {
                                    // 3-finger horizontal swipe -> Alt+Tab
                                    KeyMapper.sendCombo(session, KeyMapper.LALT, KeyMapper.TAB)
                                    onAltReleased()
                                } else if (delta.y < 0f) {
                                    // 3-finger swipe up -> Win+Tab
                                    KeyMapper.sendCombo(session, KeyMapper.LWIN, KeyMapper.TAB)
                                }
                            }
                        }
                    }

                    GesturePhase.STYLUS_ACTIVE,
                    GesturePhase.PALM_REJECTED -> Unit
                }

                prevActiveCount = activeCount
                event.changes.forEach { it.consume() }
            }
        } finally {
            // Guarantee mouse buttons or Android touch are never stuck down if gesture cancels.
            if (state.isDraggingLeftButton || directMousePressed) {
                safeSendMouseButton(session, FfiMouseButton.LEFT, false)
                state.isDraggingLeftButton = false
            }
            val cancelledActiveStylus = stylusMousePressed || stylusTouchSentDown
            if (stylusMousePressed) {
                val btn = stylusPressedButton ?: FfiMouseButton.LEFT
                safeSendMouseButton(session, btn, false)
                stylusMousePressed = false
                stylusPressedButton = null
            }
            if (cancelledActiveStylus) {
                state.lastStylusUpMs = lastMoveTimeMs
            }
            if (directTouchSentDown || stylusTouchSentDown) {
                safeSendTouch(
                    session = session,
                    pointerId = 0.toUByte(),
                    phase = FfiTouchPhase.CANCEL,
                    xNorm = normToUShort(state.cursorXNorm),
                    yNorm = normToUShort(state.cursorYNorm),
                )
            }
        }
            }
        } finally {
            flushPendingRelease()
        }
    }
}

private fun applyTrackpadMove(
    state: TouchControllerState,
    session: VeloxClientHandleInterface,
    delta: Offset,
    dtMs: Long,
    geometry: VideoViewportGeometry,
    density: Float,
) {
    val distPx = hypot(delta.x.toDouble(), delta.y.toDouble()).toFloat()
    val speedDpPerSec = (distPx / density) / (dtMs.toFloat() / 1000f)
    // Smooth acceleration scaled inversely by zoom level for fine precision when zoomed in.
    val accelGain = (0.8f + (speedDpPerSec / 550f).coerceIn(0f, 1.8f)) /
        state.scale.coerceAtLeast(TouchControllerState.MIN_SCALE)

    val nextX = (state.cursorXNorm + (delta.x * accelGain) / geometry.fittedWidth).coerceIn(0f, 1f)
    val nextY = (state.cursorYNorm + (delta.y * accelGain) / geometry.fittedHeight).coerceIn(0f, 1f)
    state.updateCursorNorm(nextX, nextY)
    safeSendMouseAbs(session, normToUShort(nextX), normToUShort(nextY))
}

private fun emitScrollDelta(
    session: VeloxClientHandleInterface,
    accumX: Float,
    accumY: Float,
    density: Float,
): Pair<Float, Float> {
    val pxPerStep = 6f * density
    val stepsX = (accumX / pxPerStep).toInt()
    val stepsY = (accumY / pxPerStep).toInt()
    if (stepsX != 0 || stepsY != 0) {
        val dx = (stepsX * SCROLL_UNIT_PER_STEP)
            .coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt())
            .toShort()
        val dy = (stepsY * SCROLL_UNIT_PER_STEP)
            .coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt())
            .toShort()
        safeSendMouseScroll(session, dx, dy)
        return (accumX - stepsX * pxPerStep) to (accumY - stepsY * pxPerStep)
    }
    return accumX to accumY
}

private fun cancelActiveOneFingerDrag(
    state: TouchControllerState,
    session: VeloxClientHandleInterface,
    hostPlatform: FfiPlatform,
    directMousePressed: Boolean,
    directTouchSentDown: Boolean,
) {
    if (state.isDraggingLeftButton || directMousePressed) {
        safeSendMouseButton(session, FfiMouseButton.LEFT, false)
        state.isDraggingLeftButton = false
    }
    if (hostPlatform == FfiPlatform.ANDROID && directTouchSentDown) {
        safeSendTouch(
            session = session,
            pointerId = 0.toUByte(),
            phase = FfiTouchPhase.CANCEL,
            xNorm = normToUShort(state.cursorXNorm),
            yNorm = normToUShort(state.cursorYNorm),
        )
    }
}

private fun centroidOf(changes: List<PointerInputChange>): Offset {
    if (changes.isEmpty()) return Offset.Zero
    var sumX = 0f
    var sumY = 0f
    for (c in changes) {
        sumX += c.position.x
        sumY += c.position.y
    }
    val inv = 1f / changes.size.toFloat()
    return Offset(sumX * inv, sumY * inv)
}

fun normToUShort(normalized: Float): UShort {
    val clamped = if (normalized.isFinite()) normalized.coerceIn(0f, 1f) else 0f
    return (clamped * 65_535f).roundToInt().coerceIn(0, 65_535).toUShort()
}

private fun safeSendMouseAbs(
    session: VeloxClientHandleInterface,
    xNorm: UShort,
    yNorm: UShort,
) {
    try {
        session.sendMouseAbs(xNorm, yNorm)
    } catch (_: IllegalStateException) {
        // Session already closed.
    }
}

private fun safeSendMouseButton(
    session: VeloxClientHandleInterface,
    button: FfiMouseButton,
    pressed: Boolean,
) {
    try {
        session.sendMouseButton(button, pressed)
    } catch (_: IllegalStateException) {
        // Session already closed.
    }
}

private fun safeSendMouseScroll(
    session: VeloxClientHandleInterface,
    dx: Short,
    dy: Short,
) {
    try {
        session.sendMouseScroll(dx, dy)
    } catch (_: IllegalStateException) {
        // Session already closed.
    }
}

private fun safeSendTouch(
    session: VeloxClientHandleInterface,
    pointerId: UByte,
    phase: FfiTouchPhase,
    xNorm: UShort,
    yNorm: UShort,
) {
    try {
        session.sendTouch(pointerId, phase, xNorm, yNorm)
    } catch (_: IllegalStateException) {
        // Session already closed.
    }
}

private fun PointerType.isStylusOrEraser(): Boolean =
    this == PointerType.Stylus || this == PointerType.Eraser

private fun isWithinPalmRejectionWindow(eventUptimeMs: Long, lastStylusUpMs: Long): Boolean {
    if (lastStylusUpMs == Long.MIN_VALUE) return false
    val delta = eventUptimeMs - lastStylusUpMs
    return delta in 0L until STYLUS_PALM_REJECT_WINDOW_MS
}

private const val TAP_TIMEOUT_MS = 320L
private const val DOUBLE_TAP_TIMEOUT_MS = 300L
private const val TWO_FINGER_TAP_TIMEOUT_MS = 320L
private const val SYNTHETIC_CLICK_HOLD_MS = 18L
private const val SCROLL_UNIT_PER_STEP = 28
private const val STYLUS_PALM_REJECT_WINDOW_MS = 220L
