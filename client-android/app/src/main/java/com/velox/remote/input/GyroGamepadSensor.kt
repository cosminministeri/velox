package com.velox.remote.input

import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.Build
import android.view.Surface
import android.view.WindowManager
import kotlin.math.atan2
import kotlin.math.hypot
import kotlin.math.roundToInt
import kotlin.math.sign

/**
 * Event-driven gyroscope / accelerometer tilt steering sensor for Xbox 360 virtual gamepad mode.
 *
 * Strictly zero-idle-cost (`0%` battery when disabled or paused):
 * - Registers a [SensorEventListener] ONLY while started (`gyroEnabled && lifecycle == RESUMED`).
 * - Prefers [Sensor.TYPE_GAME_ROTATION_VECTOR] (drift-free, immune to linear hand shake) and
 *   cleanly falls back to low-pass smoothed [Sensor.TYPE_ACCELEROMETER] on devices without a gyro.
 * - Adapts automatically to all 4 display rotations (`ROTATION_0`, `90`, `180`, `270`) and
 *   supports instant zero-offset calibration via [recenter].
 */
class GyroGamepadSensor(
    context: Context,
    private val onSteerChanged: (Short) -> Unit,
) : SensorEventListener {

    private val appContext: Context = context.applicationContext ?: context
    private val sensorManager: SensorManager? =
        appContext.getSystemService(Context.SENSOR_SERVICE) as? SensorManager
    private val gameRotationSensor: Sensor? =
        sensorManager?.getDefaultSensor(Sensor.TYPE_GAME_ROTATION_VECTOR)
    private val accelerometerSensor: Sensor? =
        sensorManager?.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)

    private val rotationMatrix = FloatArray(9)
    private var registered = false
    private var hasBaseline = false
    private var baselineTiltDeg = 0f
    private var lastRawTiltDeg = 0f
    private var hasRawSample = false
    private var smoothedAccelX = 0f
    private var smoothedAccelY = 0f
    private var smoothedAccelZ = 0f
    private var hasAccelSample = false
    private var lastEmittedSteer: Short = 0

    val isAvailable: Boolean
        get() = gameRotationSensor != null || accelerometerSensor != null

    /**
     * Registers the underlying sensor listener (`SENSOR_DELAY_GAME`) if available and not yet active.
     */
    fun start(): Boolean {
        if (registered) return true
        val manager = sensorManager ?: return false
        val targetSensor = gameRotationSensor ?: accelerometerSensor ?: return false
        hasBaseline = false
        hasRawSample = false
        hasAccelSample = false
        lastEmittedSteer = 0
        val ok = try {
            manager.registerListener(this, targetSensor, SensorManager.SENSOR_DELAY_GAME)
        } catch (_: RuntimeException) {
            false
        }
        registered = ok
        return ok
    }

    /**
     * Immediately unregisters the hardware listener (`0%` battery idle) and resets steer to `0`.
     */
    fun stop() {
        if (registered) {
            registered = false
            try {
                sensorManager?.unregisterListener(this)
            } catch (_: RuntimeException) {
                // Defensive cleanup.
            }
        }
        hasBaseline = false
        hasRawSample = false
        hasAccelSample = false
        if (lastEmittedSteer != 0.toShort()) {
            lastEmittedSteer = 0
            onSteerChanged(0)
        }
    }

    /**
     * Recalibrates the neutral `0` steering center to the current phone hold angle.
     */
    fun recenter() {
        if (hasRawSample) {
            baselineTiltDeg = lastRawTiltDeg
            hasBaseline = true
        } else {
            hasBaseline = false
        }
        if (lastEmittedSteer != 0.toShort()) {
            lastEmittedSteer = 0
            onSteerChanged(0)
        }
    }

    override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit

    override fun onSensorChanged(event: SensorEvent?) {
        if (!registered || event == null) return
        val upVector = extractSkyUpVectorInDeviceAxes(event) ?: return
        val ux = upVector[0]
        val uy = upVector[1]
        val uz = upVector[2]

        val displayRotation = readDisplayRotation()
        val (upRight, upTop) = when (displayRotation) {
            Surface.ROTATION_90 -> -uy to ux
            Surface.ROTATION_180 -> -ux to -uy
            Surface.ROTATION_270 -> uy to -ux
            else -> ux to uy
        }

        val planarMag = hypot(upTop, uz)
        if (!upRight.isFinite() || !planarMag.isFinite() || (planarMag < 1e-3f && kotlin.math.abs(upRight) < 1e-3f)) {
            return
        }

        // Steering right (clockwise like a steering wheel) tilts the screen's right axis downward
        // relative to the sky/up vector (upRight < 0 -> -upRight > 0 -> positive steerX).
        val tiltRad = atan2(-upRight, planarMag.coerceAtLeast(1e-4f))
        val tiltDeg = Math.toDegrees(tiltRad.toDouble()).toFloat()
        if (!tiltDeg.isFinite()) return

        lastRawTiltDeg = tiltDeg
        hasRawSample = true
        if (!hasBaseline) {
            baselineTiltDeg = tiltDeg
            hasBaseline = true
        }

        val deltaDeg = normalizeAngleDeltaDeg(tiltDeg - baselineTiltDeg)
        val steer = mapTiltDegToSteerShort(deltaDeg)
        if (steer != lastEmittedSteer) {
            lastEmittedSteer = steer
            onSteerChanged(steer)
        }
    }

    private fun extractSkyUpVectorInDeviceAxes(event: SensorEvent): FloatArray? {
        return when (event.sensor?.type) {
            Sensor.TYPE_GAME_ROTATION_VECTOR -> {
                if (event.values.size < 3) return null
                try {
                    SensorManager.getRotationMatrixFromVector(rotationMatrix, event.values)
                } catch (_: IllegalArgumentException) {
                    return null
                }
                // Row 2 of R (R[6], R[7], R[8]) is world +Z (sky/up) projected onto device axes.
                floatArrayOf(rotationMatrix[6], rotationMatrix[7], rotationMatrix[8])
            }

            Sensor.TYPE_ACCELEROMETER -> {
                if (event.values.size < 3) return null
                val ax = event.values[0]
                val ay = event.values[1]
                val az = event.values[2]
                if (!ax.isFinite() || !ay.isFinite() || !az.isFinite()) return null
                if (!hasAccelSample) {
                    smoothedAccelX = ax
                    smoothedAccelY = ay
                    smoothedAccelZ = az
                    hasAccelSample = true
                } else {
                    smoothedAccelX += ACCEL_LPF_ALPHA * (ax - smoothedAccelX)
                    smoothedAccelY += ACCEL_LPF_ALPHA * (ay - smoothedAccelY)
                    smoothedAccelZ += ACCEL_LPF_ALPHA * (az - smoothedAccelZ)
                }
                val norm = kotlin.math.sqrt(
                    smoothedAccelX * smoothedAccelX +
                        smoothedAccelY * smoothedAccelY +
                        smoothedAccelZ * smoothedAccelZ,
                )
                if (norm < 1.0f) return null
                floatArrayOf(smoothedAccelX / norm, smoothedAccelY / norm, smoothedAccelZ / norm)
            }

            else -> null
        }
    }

    private fun readDisplayRotation(): Int {
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                appContext.display?.rotation ?: readLegacyDisplayRotation()
            } else {
                readLegacyDisplayRotation()
            }
        } catch (_: UnsupportedOperationException) {
            // ApplicationContext is non-visual; use WindowManager defaultDisplay safely.
            readLegacyDisplayRotation()
        } catch (_: RuntimeException) {
            Surface.ROTATION_0
        }
    }

    @Suppress("DEPRECATION")
    private fun readLegacyDisplayRotation(): Int {
        val wm = appContext.getSystemService(Context.WINDOW_SERVICE) as? WindowManager
        return wm?.defaultDisplay?.rotation ?: Surface.ROTATION_0
    }

    companion object {
        const val DEFAULT_DEADZONE_DEG: Float = 4.0f
        const val DEFAULT_SATURATION_DEG: Float = 32.0f
        private const val ACCEL_LPF_ALPHA: Float = 0.25f

        internal fun normalizeAngleDeltaDeg(rawDeltaDeg: Float): Float {
            if (!rawDeltaDeg.isFinite()) return 0f
            var d = rawDeltaDeg % 360f
            if (d > 180f) d -= 360f
            if (d < -180f) d += 360f
            return d
        }

        /**
         * Maps calibrated roll tilt in degrees to an XInput `thumbLx` `Short` (`-32767..+32767`)
         * with a crisp deadzone (`~4°`) and smooth blended linear+cubic saturation (`~32°`).
         */
        internal fun mapTiltDegToSteerShort(
            deltaDeg: Float,
            deadzoneDeg: Float = DEFAULT_DEADZONE_DEG,
            saturationDeg: Float = DEFAULT_SATURATION_DEG,
        ): Short {
            if (!deltaDeg.isFinite() || !deadzoneDeg.isFinite() || !saturationDeg.isFinite()) {
                return 0
            }
            val safeDeadzone = deadzoneDeg.coerceAtLeast(0f)
            val safeSaturation = saturationDeg.coerceAtLeast(safeDeadzone + 1f)
            val absDeg = kotlin.math.abs(deltaDeg)
            if (absDeg <= safeDeadzone) return 0
            val t = ((absDeg - safeDeadzone) / (safeSaturation - safeDeadzone)).coerceIn(0f, 1f)
            // Smooth precision curve: 75% linear + 25% cubic for fine center control without sluggishness.
            val curved = (0.75f * t + 0.25f * t * t * t).coerceIn(0f, 1f)
            val signed = sign(deltaDeg) * curved
            val scaled = (signed * 32_767f).roundToInt().coerceIn(-32_767, 32_767)
            return scaled.toShort()
        }
    }
}
