package com.velox.remote.host

import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import androidx.core.content.ContextCompat
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.Ringtone
import android.media.RingtoneManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.StatFs
import com.velox.remote.ffi.FfiAetherCallState
import com.velox.remote.ffi.FfiAetherPhoneActionKind
import com.velox.remote.ffi.FfiAetherPhoneControl
import com.velox.remote.ffi.FfiAetherRingerMode
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Executes incoming `PhoneControlV2` commands sent from a paired Velox PC and captures live
 * Android device state snapshots (`STATE_REPORT`) with zero idle overhead and defensive guards
 * around optional hardware (flash) and system policy permissions (DND).
 */
class PhoneQuickActionsBridge(
    context: Context,
    private val sendStateReport: (FfiAetherPhoneControl) -> Unit,
    private val dispatchAsync: ((() -> Unit) -> Unit)? = null,
) {
    private val appContext: Context = context.applicationContext ?: context
    private val mainHandler = Handler(Looper.getMainLooper())
    private val ringLock = Any()
    private val dndReceiverLock = Any()
    private val disposed = AtomicBoolean(false)
    private val torchOn = AtomicBoolean(false)

    @Volatile
    private var lastObservedDnd: Boolean = readDndEnabled()

    @Volatile
    private var dndReceiverRegistered: Boolean = false

    @Volatile
    private var activeRingtone: Ringtone? = null
    private var ringStopRunnable: Runnable? = null
    private var ringGeneration: Long = 0L

    private val dndChangeReceiver = object : BroadcastReceiver() {
        override fun onReceive(ctx: Context?, intent: Intent?) {
            if (disposed.get()) return
            if (intent?.action != NotificationManager.ACTION_INTERRUPTION_FILTER_CHANGED) return
            val dndNow = readDndEnabled()
            val prev = lastObservedDnd
            lastObservedDnd = dndNow
            if (dndNow == prev) return
            val emitBlock = {
                if (!disposed.get()) {
                    sendStateReport(buildFollowDndSync(dndNow))
                    sendStateReport(captureStateReport())
                }
            }
            val asyncDispatcher = dispatchAsync
            if (asyncDispatcher != null) {
                asyncDispatcher(emitBlock)
            } else {
                emitBlock()
            }
        }
    }

    init {
        registerDndReceiver()
    }

    private fun registerDndReceiver() {
        synchronized(dndReceiverLock) {
            if (disposed.get() || dndReceiverRegistered) return
            try {
                ContextCompat.registerReceiver(
                    appContext,
                    dndChangeReceiver,
                    IntentFilter(NotificationManager.ACTION_INTERRUPTION_FILTER_CHANGED),
                    ContextCompat.RECEIVER_NOT_EXPORTED,
                )
                dndReceiverRegistered = true
            } catch (_: SecurityException) {
                // Restricted by platform policy.
            } catch (_: RuntimeException) {
                // Defensive guard against vendor receiver limits.
            }
        }
    }

    private fun unregisterDndReceiver() {
        synchronized(dndReceiverLock) {
            if (!dndReceiverRegistered) return
            dndReceiverRegistered = false
            try {
                appContext.unregisterReceiver(dndChangeReceiver)
            } catch (_: IllegalArgumentException) {
                // Already unregistered.
            } catch (_: RuntimeException) {
                // Best-effort cleanup.
            }
        }
    }

    /**
     * Executes an incoming host command safely and immediately replies with a fresh `STATE_REPORT`.
     */
    fun handleIncomingCommand(control: FfiAetherPhoneControl) {
        if (disposed.get()) return
        when (control.actionKind) {
            FfiAetherPhoneActionKind.REQUEST_STATE -> {
                sendCurrentState()
                return
            }

            FfiAetherPhoneActionKind.RING_PHONE -> startRing()
            FfiAetherPhoneActionKind.STOP_RING -> stopRing()
            FfiAetherPhoneActionKind.SET_TORCH -> applyTorch(control.enabled)
            FfiAetherPhoneActionKind.SET_DND,
            FfiAetherPhoneActionKind.FOLLOW_DND_SYNC,
            -> applyDnd(control.enabled)

            FfiAetherPhoneActionKind.SET_RINGER_MODE -> applyRingerMode(control.ringerMode)
            FfiAetherPhoneActionKind.SET_MEDIA_VOLUME -> applyMediaVolume(control.mediaVolumePct.toInt())
            FfiAetherPhoneActionKind.STATE_REPORT -> return
        }
        sendCurrentState()
    }

    fun sendCurrentState() {
        if (disposed.get()) return
        sendStateReport(captureStateReport())
    }

    fun stopRing() {
        synchronized(ringLock) {
            ringGeneration += 1L
            ringStopRunnable?.let { mainHandler.removeCallbacks(it) }
            ringStopRunnable = null
            val current = activeRingtone
            activeRingtone = null
            current?.let { prev ->
                runCatching {
                    if (prev.isPlaying) {
                        prev.stop()
                    }
                }
            }
        }
    }

    private fun stopRingIfGeneration(expectedGen: Long) {
        synchronized(ringLock) {
            if (ringGeneration != expectedGen) return
            ringStopRunnable = null
            val current = activeRingtone
            activeRingtone = null
            current?.let { prev ->
                runCatching {
                    if (prev.isPlaying) {
                        prev.stop()
                    }
                }
            }
        }
    }

    fun dispose() {
        if (!disposed.compareAndSet(false, true)) return
        unregisterDndReceiver()
        stopRing()
    }

    fun buildFollowDndSync(enabled: Boolean): FfiAetherPhoneControl {
        val nowUnix = (System.currentTimeMillis() / 1_000L).coerceAtLeast(0L).toULong()
        return FfiAetherPhoneControl(
            schemaVersion = SCHEMA_VERSION_V1,
            actionKind = FfiAetherPhoneActionKind.FOLLOW_DND_SYNC,
            enabled = enabled,
            ringerMode = readRingerMode(),
            mediaVolumePct = readMediaVolumePct().coerceIn(0, 100).toUByte(),
            callState = readCallState(),
            callerLabel = null,
            dndEnabled = enabled,
            torchOn = torchOn.get(),
            batteryPct = null,
            charging = false,
            storageUsedGb = null,
            storageTotalGb = null,
            networkLabel = null,
            timestampUnix = nowUnix,
        )
    }

    fun captureStateReport(): FfiAetherPhoneControl {
        val dndEnabled = readDndEnabled()
        val ringerMode = readRingerMode()
        val mediaVolumePct = readMediaVolumePct()
        val callState = readCallState()
        val (batteryPct, charging) = readBatterySnapshot()
        val (storageUsedGb, storageTotalGb) = readStorageGbSnapshot()
        val networkLabel = readNetworkLabel()
        val nowUnix = (System.currentTimeMillis() / 1_000L).coerceAtLeast(0L).toULong()

        return FfiAetherPhoneControl(
            schemaVersion = SCHEMA_VERSION_V1,
            actionKind = FfiAetherPhoneActionKind.STATE_REPORT,
            enabled = false,
            ringerMode = ringerMode,
            mediaVolumePct = mediaVolumePct.coerceIn(0, 100).toUByte(),
            callState = callState,
            callerLabel = null,
            dndEnabled = dndEnabled,
            torchOn = torchOn.get(),
            batteryPct = batteryPct?.coerceIn(0, 100)?.toUByte(),
            charging = charging,
            storageUsedGb = storageUsedGb?.coerceIn(0, 65_535)?.toUShort(),
            storageTotalGb = storageTotalGb?.coerceIn(0, 65_535)?.toUShort(),
            networkLabel = networkLabel,
            timestampUnix = nowUnix,
        )
    }

    private fun startRing() {
        stopRing()
        if (disposed.get()) return
        val uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_ALARM)
            ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
            ?: return
        val ringtone = try {
            RingtoneManager.getRingtone(appContext, uri)
        } catch (_: RuntimeException) {
            null
        } ?: return

        try {
            ringtone.audioAttributes = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_ALARM)
                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                .build()
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                ringtone.isLooping = true
            }
        } catch (_: RuntimeException) {
            // Optional audio attributes/looping unsupported on device.
        }

        synchronized(ringLock) {
            ringGeneration += 1L
            val expectedGen = ringGeneration
            ringStopRunnable?.let { mainHandler.removeCallbacks(it) }
            ringStopRunnable = null
            activeRingtone?.let { prev ->
                runCatching {
                    if (prev.isPlaying) {
                        prev.stop()
                    }
                }
            }
            activeRingtone = null
            if (disposed.get()) return
            activeRingtone = ringtone
            try {
                ringtone.play()
            } catch (_: RuntimeException) {
                activeRingtone = null
                return
            }
            val stopTask = Runnable { stopRingIfGeneration(expectedGen) }
            ringStopRunnable = stopTask
            mainHandler.postDelayed(stopTask, MAX_RING_DURATION_MS)
        }
    }

    private fun applyTorch(enabled: Boolean) {
        val cameraManager = appContext.getSystemService(Context.CAMERA_SERVICE) as? CameraManager
            ?: return
        val cameraId = findBackCameraWithFlash(cameraManager) ?: return
        try {
            cameraManager.setTorchMode(cameraId, enabled)
            torchOn.set(enabled)
        } catch (_: CameraAccessException) {
            // Camera busy or unavailable.
        } catch (_: SecurityException) {
            // Camera torch denied by system policy.
        } catch (_: IllegalArgumentException) {
            // Camera ID does not support flash unit.
        } catch (_: RuntimeException) {
            // Defensive guard for vendor HAL quirks.
        }
    }

    private fun findBackCameraWithFlash(cameraManager: CameraManager): String? {
        val ids = try {
            cameraManager.cameraIdList
        } catch (_: CameraAccessException) {
            return null
        } catch (_: RuntimeException) {
            return null
        }
        var fallbackWithFlash: String? = null
        for (id in ids) {
            val chars = try {
                cameraManager.getCameraCharacteristics(id)
            } catch (_: CameraAccessException) {
                continue
            } catch (_: RuntimeException) {
                continue
            }
            val hasFlash = chars.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
            if (!hasFlash) continue
            val facing = chars.get(CameraCharacteristics.LENS_FACING)
            if (facing == CameraCharacteristics.LENS_FACING_BACK) {
                return id
            }
            if (fallbackWithFlash == null) {
                fallbackWithFlash = id
            }
        }
        return fallbackWithFlash
    }

    private fun applyDnd(enabled: Boolean) {
        val nm = appContext.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            ?: return
        try {
            if (!nm.isNotificationPolicyAccessGranted) return
            val targetFilter = if (enabled) {
                NotificationManager.INTERRUPTION_FILTER_PRIORITY
            } else {
                NotificationManager.INTERRUPTION_FILTER_ALL
            }
            nm.setInterruptionFilter(targetFilter)
        } catch (_: SecurityException) {
            // Notification policy access not granted.
        } catch (_: RuntimeException) {
            // Defensive guard for OS/vendor error.
        }
    }

    private fun applyRingerMode(mode: FfiAetherRingerMode) {
        val audio = appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
        val androidMode = when (mode) {
            FfiAetherRingerMode.NORMAL -> AudioManager.RINGER_MODE_NORMAL
            FfiAetherRingerMode.VIBRATE -> AudioManager.RINGER_MODE_VIBRATE
            FfiAetherRingerMode.SILENT -> AudioManager.RINGER_MODE_SILENT
        }
        try {
            audio.ringerMode = androidMode
        } catch (_: SecurityException) {
            // Changing to/from SILENT requires Notification Policy access on Android 7+.
        } catch (_: RuntimeException) {
            // Defensive guard.
        }
    }

    private fun applyMediaVolume(levelPct: Int) {
        val audio = appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
        try {
            val maxVol = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
            if (maxVol <= 0) return
            val clampedPct = levelPct.coerceIn(0, 100)
            val target = ((clampedPct * maxVol) + 50) / 100
            audio.setStreamVolume(AudioManager.STREAM_MUSIC, target.coerceIn(0, maxVol), 0)
        } catch (_: SecurityException) {
            // Restricted by DND/admin policy.
        } catch (_: RuntimeException) {
            // Defensive guard.
        }
    }

    private fun readDndEnabled(): Boolean {
        val nm = appContext.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            ?: return false
        return try {
            val filter = nm.currentInterruptionFilter
            filter != NotificationManager.INTERRUPTION_FILTER_ALL &&
                filter != NotificationManager.INTERRUPTION_FILTER_UNKNOWN
        } catch (_: RuntimeException) {
            false
        }
    }

    private fun readRingerMode(): FfiAetherRingerMode {
        val audio = appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
            ?: return FfiAetherRingerMode.NORMAL
        return try {
            when (audio.ringerMode) {
                AudioManager.RINGER_MODE_SILENT -> FfiAetherRingerMode.SILENT
                AudioManager.RINGER_MODE_VIBRATE -> FfiAetherRingerMode.VIBRATE
                else -> FfiAetherRingerMode.NORMAL
            }
        } catch (_: RuntimeException) {
            FfiAetherRingerMode.NORMAL
        }
    }

    private fun readMediaVolumePct(): Int {
        val audio = appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return 0
        return try {
            val maxVol = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
            if (maxVol <= 0) return 0
            val curVol = audio.getStreamVolume(AudioManager.STREAM_MUSIC).coerceIn(0, maxVol)
            ((curVol * 100) + (maxVol / 2)) / maxVol
        } catch (_: RuntimeException) {
            0
        }
    }

    private fun readCallState(): FfiAetherCallState {
        val audio = appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
            ?: return FfiAetherCallState.IDLE
        return try {
            when (audio.mode) {
                AudioManager.MODE_RINGTONE -> FfiAetherCallState.RINGING
                AudioManager.MODE_IN_CALL,
                AudioManager.MODE_IN_COMMUNICATION,
                -> FfiAetherCallState.OFFHOOK
                else -> FfiAetherCallState.IDLE
            }
        } catch (_: RuntimeException) {
            FfiAetherCallState.IDLE
        }
    }

    private fun readBatterySnapshot(): Pair<Int?, Boolean> {
        return try {
            val intent = appContext.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
                ?: return null to false
            val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
            val pct = if (level >= 0 && scale > 0) {
                ((level * 100) / scale).coerceIn(0, 100)
            } else {
                null
            }
            val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
            val charging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
                status == BatteryManager.BATTERY_STATUS_FULL
            pct to charging
        } catch (_: RuntimeException) {
            null to false
        }
    }

    private fun readStorageGbSnapshot(): Pair<Int?, Int?> {
        return try {
            val stat = StatFs(Environment.getDataDirectory().path)
            val totalBytes = stat.totalBytes
            val availBytes = stat.availableBytes
            if (totalBytes <= 0L) return null to null
            val bytesPerGb = 1_000_000_000L
            val totalGb = (totalBytes / bytesPerGb).toInt().coerceAtLeast(1)
            val availGb = (availBytes / bytesPerGb).toInt().coerceIn(0, totalGb)
            val usedGb = (totalGb - availGb).coerceIn(0, totalGb)
            usedGb to totalGb
        } catch (_: RuntimeException) {
            null to null
        }
    }

    private fun readNetworkLabel(): String? {
        val cm = appContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            ?: return null
        return try {
            val active = cm.activeNetwork ?: return null
            val caps = cm.getNetworkCapabilities(active) ?: return null
            when {
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "Wi-Fi"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "Ethernet"
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> {
                    if (caps.linkDownstreamBandwidthKbps >= 150_000) "5G" else "4G"
                }

                caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) -> "VPN"
                else -> null
            }
        } catch (_: SecurityException) {
            null
        } catch (_: RuntimeException) {
            null
        }
    }

    companion object {
        private const val SCHEMA_VERSION_V1: UByte = 1u
        private const val MAX_RING_DURATION_MS = 10_000L

        fun hasNotificationPolicyAccess(context: Context): Boolean {
            val nm = (context.applicationContext ?: context)
                .getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
                ?: return false
            return try {
                nm.isNotificationPolicyAccessGranted
            } catch (_: RuntimeException) {
                false
            }
        }
    }
}
