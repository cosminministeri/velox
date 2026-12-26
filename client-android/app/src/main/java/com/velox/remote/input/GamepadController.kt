package com.velox.remote.input

import android.content.Context
import android.os.Build
import android.os.CombinedVibration
import android.os.VibrationEffect
import android.os.VibratorManager
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import androidx.annotation.RequiresApi
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.ffi.FfiGamepadRumble
import com.velox.remote.ffi.FfiGamepadState
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Translates Bluetooth / USB Android gamepads (`SOURCE_GAMEPAD` / `SOURCE_JOYSTICK`) into
 * XInput-compatible [FfiGamepadState] datagrams and drives haptic rumble feedback via
 * `VibratorManager` (API 31+) with guaranteed stop on disconnect/backgrounding.
 */
class GamepadController(context: Context) {

    private val appContext: Context = context.applicationContext ?: context
    private val lock = Any()
    private val slotDeviceIds = IntArray(MAX_CONTROLLERS) { INVALID_DEVICE_ID }
    private val slots = Array(MAX_CONTROLLERS) { ControllerSlotState() }

    private class ControllerSlotState {
        var keyButtons: Int = 0
        var hatDpadButtons: Int = 0
        var digitalL2: Boolean = false
        var digitalR2: Boolean = false
        var analogLTrigger: Int = 0
        var analogRTrigger: Int = 0
        var thumbLx: Short = 0
        var thumbLy: Short = 0
        var thumbRx: Short = 0
        var thumbRy: Short = 0
        var lastSentState: FfiGamepadState? = null

        fun buildState(controllerIdx: Int): FfiGamepadState {
            val combinedButtons = (keyButtons or hatDpadButtons) and 0xFFFF
            val lt = if (analogLTrigger > 0) analogLTrigger else if (digitalL2) 255 else 0
            val rt = if (analogRTrigger > 0) analogRTrigger else if (digitalR2) 255 else 0
            return FfiGamepadState(
                controllerIdx = controllerIdx.toUByte(),
                buttons = combinedButtons.toUShort(),
                leftTrigger = lt.coerceIn(0, 255).toUByte(),
                rightTrigger = rt.coerceIn(0, 255).toUByte(),
                thumbLx = thumbLx,
                thumbLy = thumbLy,
                thumbRx = thumbRx,
                thumbRy = thumbRy,
            )
        }

        fun reset() {
            keyButtons = 0
            hatDpadButtons = 0
            digitalL2 = false
            digitalR2 = false
            analogLTrigger = 0
            analogRTrigger = 0
            thumbLx = 0
            thumbLy = 0
            thumbRx = 0
            thumbRy = 0
            lastSentState = null
        }
    }

    /**
     * Intercepts mapped gamepad buttons while a streaming session is active.
     * Leaves system keys (volume, back, keyboard input) untouched.
     */
    fun handleKeyEvent(event: KeyEvent, session: ActiveClientSession): Boolean {
        if (session.isClosed || session.disconnectReason.value != null) return false
        val action = event.action
        if (action != KeyEvent.ACTION_DOWN && action != KeyEvent.ACTION_UP) return false
        if (!isGamepadKeyEvent(event)) return false

        val keyCode = event.keyCode
        val buttonBit = mapKeyCodeToXInputBit(keyCode)
        val isL2 = keyCode == KeyEvent.KEYCODE_BUTTON_L2
        val isR2 = keyCode == KeyEvent.KEYCODE_BUTTON_R2
        if (buttonBit == 0 && !isL2 && !isR2) return false

        if (action == KeyEvent.ACTION_DOWN && event.repeatCount > 0) {
            return true
        }

        val stateToSend: FfiGamepadState? = synchronized(lock) {
            val slotIdx = resolveSlotLocked(event.deviceId) ?: return false
            val slot = slots[slotIdx]
            val pressed = action == KeyEvent.ACTION_DOWN
            when {
                buttonBit != 0 -> {
                    slot.keyButtons = if (pressed) {
                        slot.keyButtons or buttonBit
                    } else {
                        slot.keyButtons and buttonBit.inv()
                    }
                }
                isL2 -> slot.digitalL2 = pressed
                isR2 -> slot.digitalR2 = pressed
            }
            val next = slot.buildState(slotIdx)
            if (next != slot.lastSentState) {
                slot.lastSentState = next
                next
            } else {
                null
            }
        }

        if (stateToSend != null) {
            session.sendGamepadState(stateToSend)
        }
        return true
    }

    /**
     * Intercepts analog sticks, triggers, and D-pad HAT axes from connected gamepads.
     */
    fun handleGenericMotionEvent(event: MotionEvent, session: ActiveClientSession): Boolean {
        if (session.isClosed || session.disconnectReason.value != null) return false
        if (event.actionMasked != MotionEvent.ACTION_MOVE) return false
        if (!isGamepadOrJoystickSource(event.source)) return false

        val device = event.device
        val src = event.source
        val rawLx = event.getAxisValue(MotionEvent.AXIS_X)
        val rawLy = event.getAxisValue(MotionEvent.AXIS_Y)
        val rawRx = readRightStickAxis(device, event, src, MotionEvent.AXIS_Z, MotionEvent.AXIS_RX)
        val rawRy = readRightStickAxis(device, event, src, MotionEvent.AXIS_RZ, MotionEvent.AXIS_RY)

        val rawLt = maxOf(
            event.getAxisValue(MotionEvent.AXIS_LTRIGGER),
            event.getAxisValue(MotionEvent.AXIS_BRAKE),
        )
        val rawRt = maxOf(
            event.getAxisValue(MotionEvent.AXIS_RTRIGGER),
            event.getAxisValue(MotionEvent.AXIS_GAS),
        )

        val hatX = event.getAxisValue(MotionEvent.AXIS_HAT_X)
        val hatY = event.getAxisValue(MotionEvent.AXIS_HAT_Y)

        val hatBits = computeHatDpadBits(hatX, hatY)
        val lx = normalizeAxisToShort(rawLx, invert = false)
        val ly = normalizeAxisToShort(rawLy, invert = true)
        val rx = normalizeAxisToShort(rawRx, invert = false)
        val ry = normalizeAxisToShort(rawRy, invert = true)
        val lt = normalizeTriggerToByte(rawLt)
        val rt = normalizeTriggerToByte(rawRt)

        val stateToSend: FfiGamepadState? = synchronized(lock) {
            val slotIdx = resolveSlotLocked(event.deviceId) ?: return false
            val slot = slots[slotIdx]
            slot.hatDpadButtons = hatBits
            slot.analogLTrigger = lt
            slot.analogRTrigger = rt
            slot.thumbLx = lx
            slot.thumbLy = ly
            slot.thumbRx = rx
            slot.thumbRy = ry
            val next = slot.buildState(slotIdx)
            if (next != slot.lastSentState) {
                slot.lastSentState = next
                next
            } else {
                null
            }
        }

        if (stateToSend != null) {
            session.sendGamepadState(stateToSend)
        }
        return true
    }

    /**
     * Applies XInput rumble motor intensities (`0..255`) to the target controller's
     * [VibratorManager] on Android 12+ (API 31+), falling back safely to the device vibrator.
     */
    fun applyRumble(rumble: FfiGamepadRumble) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val idx = rumble.controllerIdx.toInt()
        if (idx !in 0 until MAX_CONTROLLERS) return
        val large = rumble.largeMotor.toInt().coerceIn(0, 255)
        val small = rumble.smallMotor.toInt().coerceIn(0, 255)
        val deviceId = synchronized(lock) { slotDeviceIds[idx] }
        applyRumbleApi31(deviceId, large, small)
    }

    /**
     * Immediately stops all active vibration on tracked controllers and on the local device.
     */
    fun stopAllRumble() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val deviceIds = synchronized(lock) { slotDeviceIds.copyOf() }
        stopAllRumbleApi31(deviceIds)
    }

    /**
     * Stops rumble and sends neutral zeroed states for any active controllers (e.g. on pause/exit)
     * so no button or stick ever stays latched on the remote host.
     */
    fun resetAllStates(session: ActiveClientSession?) {
        stopAllRumble()
        val neutralStates = ArrayList<FfiGamepadState>()
        synchronized(lock) {
            for (i in 0 until MAX_CONTROLLERS) {
                val slot = slots[i]
                val prev = slot.lastSentState
                if (prev != null && !isNeutralState(prev)) {
                    neutralStates.add(neutralState(i))
                }
                slot.reset()
                slotDeviceIds[i] = INVALID_DEVICE_ID
            }
        }
        if (session != null && !session.isClosed && session.disconnectReason.value == null) {
            for (state in neutralStates) {
                session.sendGamepadState(state)
            }
        }
    }

    private fun resolveSlotLocked(deviceId: Int): Int? {
        if (deviceId < 0) return null
        for (i in 0 until MAX_CONTROLLERS) {
            if (slotDeviceIds[i] == deviceId) return i
        }
        for (i in 0 until MAX_CONTROLLERS) {
            if (slotDeviceIds[i] == INVALID_DEVICE_ID) {
                slotDeviceIds[i] = deviceId
                slots[i].reset()
                return i
            }
        }
        // Recycle any slot whose Bluetooth/USB controller has been disconnected.
        for (i in 0 until MAX_CONTROLLERS) {
            val trackedId = slotDeviceIds[i]
            if (trackedId != INVALID_DEVICE_ID && InputDevice.getDevice(trackedId) == null) {
                slotDeviceIds[i] = deviceId
                slots[i].reset()
                return i
            }
        }
        return null
    }

    private fun isGamepadKeyEvent(event: KeyEvent): Boolean {
        if (isGamepadOrJoystickSource(event.source)) return true
        val devSources = event.device?.sources ?: 0
        return isGamepadOrJoystickSource(devSources)
    }

    private fun readRightStickAxis(
        device: InputDevice?,
        event: MotionEvent,
        source: Int,
        primaryAxis: Int,
        fallbackAxis: Int,
    ): Float {
        if (device != null && device.getMotionRange(primaryAxis, source) != null) {
            return event.getAxisValue(primaryAxis)
        }
        if (device != null && device.getMotionRange(fallbackAxis, source) != null) {
            return event.getAxisValue(fallbackAxis)
        }
        val primary = event.getAxisValue(primaryAxis)
        return if (abs(primary) >= STICK_DEADZONE) primary else event.getAxisValue(fallbackAxis)
    }

    @RequiresApi(Build.VERSION_CODES.S)
    private fun applyRumbleApi31(deviceId: Int, largeMotor: Int, smallMotor: Int) {
        val controllerManager = if (deviceId != INVALID_DEVICE_ID) {
            try {
                InputDevice.getDevice(deviceId)?.vibratorManager
                    ?.takeIf { it.vibratorIds.isNotEmpty() }
            } catch (_: RuntimeException) {
                null
            }
        } else {
            null
        }
        val targetManager = controllerManager ?: try {
            appContext.getSystemService(VibratorManager::class.java)
        } catch (_: RuntimeException) {
            null
        } ?: return

        try {
            if (largeMotor == 0 && smallMotor == 0) {
                targetManager.cancel()
                return
            }
            val ids = targetManager.vibratorIds
            if (ids.size >= 2) {
                val parallel = CombinedVibration.startParallel()
                var added = false
                if (largeMotor > 0) {
                    parallel.addVibrator(
                        ids[0],
                        VibrationEffect.createOneShot(RUMBLE_DURATION_MS, largeMotor),
                    )
                    added = true
                } else {
                    try {
                        targetManager.getVibrator(ids[0]).cancel()
                    } catch (_: RuntimeException) {
                        // Best-effort single motor cancel.
                    }
                }
                if (smallMotor > 0) {
                    parallel.addVibrator(
                        ids[1],
                        VibrationEffect.createOneShot(RUMBLE_DURATION_MS, smallMotor),
                    )
                    added = true
                } else {
                    try {
                        targetManager.getVibrator(ids[1]).cancel()
                    } catch (_: RuntimeException) {
                        // Best-effort single motor cancel.
                    }
                }
                if (added) {
                    targetManager.vibrate(parallel.combine())
                } else {
                    targetManager.cancel()
                }
            } else {
                val amplitude = maxOf(largeMotor, smallMotor).coerceIn(1, 255)
                val combined = CombinedVibration.createParallel(
                    VibrationEffect.createOneShot(RUMBLE_DURATION_MS, amplitude),
                )
                targetManager.vibrate(combined)
            }
        } catch (_: SecurityException) {
            // VIBRATE permission unavailable or restricted by OEM policy.
        } catch (_: IllegalArgumentException) {
            // Amplitude or effect unsupported by device vibrator.
        } catch (_: IllegalStateException) {
            // Vibrator service temporarily unavailable.
        } catch (_: RuntimeException) {
            // Best-effort rumble safety guard.
        }
    }

    @RequiresApi(Build.VERSION_CODES.S)
    private fun stopAllRumbleApi31(deviceIds: IntArray) {
        for (deviceId in deviceIds) {
            if (deviceId == INVALID_DEVICE_ID) continue
            try {
                val vm = InputDevice.getDevice(deviceId)?.vibratorManager
                if (vm != null && vm.vibratorIds.isNotEmpty()) {
                    vm.cancel()
                }
            } catch (_: RuntimeException) {
                // Best-effort controller rumble cancel.
            }
        }
        try {
            appContext.getSystemService(VibratorManager::class.java)?.cancel()
        } catch (_: SecurityException) {
            // Best-effort device vibrator cancel.
        } catch (_: RuntimeException) {
            // Best-effort device vibrator cancel.
        }
    }

    companion object {
        const val MAX_CONTROLLERS = 4
        const val STICK_DEADZONE = 0.06f
        private const val HAT_THRESHOLD = 0.5f
        private const val INVALID_DEVICE_ID = -1
        private const val RUMBLE_DURATION_MS = 1_500L

        const val XINPUT_DPAD_UP = 0x0001
        const val XINPUT_DPAD_DOWN = 0x0002
        const val XINPUT_DPAD_LEFT = 0x0004
        const val XINPUT_DPAD_RIGHT = 0x0008
        const val XINPUT_START = 0x0010
        const val XINPUT_BACK = 0x0020
        const val XINPUT_LEFT_THUMB = 0x0040
        const val XINPUT_RIGHT_THUMB = 0x0080
        const val XINPUT_LEFT_SHOULDER = 0x0100
        const val XINPUT_RIGHT_SHOULDER = 0x0200
        const val XINPUT_A = 0x1000
        const val XINPUT_B = 0x2000
        const val XINPUT_X = 0x4000
        const val XINPUT_Y = 0x8000

        fun isGamepadOrJoystickSource(source: Int): Boolean =
            (source and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD ||
                (source and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK

        internal fun mapKeyCodeToXInputBit(keyCode: Int): Int = when (keyCode) {
            KeyEvent.KEYCODE_DPAD_UP -> XINPUT_DPAD_UP
            KeyEvent.KEYCODE_DPAD_DOWN -> XINPUT_DPAD_DOWN
            KeyEvent.KEYCODE_DPAD_LEFT -> XINPUT_DPAD_LEFT
            KeyEvent.KEYCODE_DPAD_RIGHT -> XINPUT_DPAD_RIGHT
            KeyEvent.KEYCODE_BUTTON_START -> XINPUT_START
            KeyEvent.KEYCODE_BUTTON_SELECT -> XINPUT_BACK
            KeyEvent.KEYCODE_BUTTON_THUMBL -> XINPUT_LEFT_THUMB
            KeyEvent.KEYCODE_BUTTON_THUMBR -> XINPUT_RIGHT_THUMB
            KeyEvent.KEYCODE_BUTTON_L1 -> XINPUT_LEFT_SHOULDER
            KeyEvent.KEYCODE_BUTTON_R1 -> XINPUT_RIGHT_SHOULDER
            KeyEvent.KEYCODE_BUTTON_A -> XINPUT_A
            KeyEvent.KEYCODE_BUTTON_B -> XINPUT_B
            KeyEvent.KEYCODE_BUTTON_X -> XINPUT_X
            KeyEvent.KEYCODE_BUTTON_Y -> XINPUT_Y
            else -> 0
        }

        internal fun computeHatDpadBits(hatX: Float, hatY: Float): Int {
            var bits = 0
            if (hatX.isFinite()) {
                if (hatX < -HAT_THRESHOLD) bits = bits or XINPUT_DPAD_LEFT
                else if (hatX > HAT_THRESHOLD) bits = bits or XINPUT_DPAD_RIGHT
            }
            if (hatY.isFinite()) {
                if (hatY < -HAT_THRESHOLD) bits = bits or XINPUT_DPAD_UP
                else if (hatY > HAT_THRESHOLD) bits = bits or XINPUT_DPAD_DOWN
            }
            return bits
        }

        internal fun normalizeAxisToShort(raw: Float, invert: Boolean = false): Short {
            if (!raw.isFinite()) return 0
            val value = (if (invert) -raw else raw).coerceIn(-1f, 1f)
            val absVal = abs(value)
            if (absVal < STICK_DEADZONE) return 0
            val scaled = ((absVal - STICK_DEADZONE) / (1f - STICK_DEADZONE)).coerceIn(0f, 1f)
            val signed = if (value < 0f) -scaled else scaled
            val intVal = if (signed < 0f) {
                (signed * 32_768f).roundToInt()
            } else {
                (signed * 32_767f).roundToInt()
            }
            return intVal.coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt()).toShort()
        }

        internal fun normalizeTriggerToByte(raw: Float): Int {
            if (!raw.isFinite() || raw <= 0f) return 0
            return (raw.coerceIn(0f, 1f) * 255f).roundToInt().coerceIn(0, 255)
        }

        private fun neutralState(controllerIdx: Int): FfiGamepadState = FfiGamepadState(
            controllerIdx = controllerIdx.toUByte(),
            buttons = 0u,
            leftTrigger = 0u,
            rightTrigger = 0u,
            thumbLx = 0,
            thumbLy = 0,
            thumbRx = 0,
            thumbRy = 0,
        )

        private fun isNeutralState(state: FfiGamepadState): Boolean =
            state.buttons == 0u.toUShort() &&
                state.leftTrigger == 0u.toUByte() &&
                state.rightTrigger == 0u.toUByte() &&
                state.thumbLx == 0.toShort() &&
                state.thumbLy == 0.toShort() &&
                state.thumbRx == 0.toShort() &&
                state.thumbRy == 0.toShort()
    }
}
