package com.velox.remote.host

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.IntentCompat
import com.velox.remote.MainActivity
import com.velox.remote.R
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Android 14/15-compliant foreground service skeleton for rootless MediaProjection screen hosting.
 *
 * Refuses to promote to a `mediaProjection` foreground service unless a valid user-consent
 * result code (`Activity.RESULT_OK`) and consent `Intent` are supplied, avoiding `SecurityException`
 * on API 34+.
 */
class VeloxScreenHostService : Service() {

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopHostSession()
            return START_NOT_STICKY
        }

        if (intent == null || intent.action != ACTION_START) {
            if (!_isRunning.value) {
                stopSelf(startId)
            }
            return START_NOT_STICKY
        }

        val resultCode = intent.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED)
        val resultData = IntentCompat.getParcelableExtra(
            intent,
            EXTRA_RESULT_DATA,
            Intent::class.java,
        )

        if (resultCode != Activity.RESULT_OK || resultData == null) {
            if (!_isRunning.value) {
                stopSelf(startId)
            }
            return START_NOT_STICKY
        }

        ensureNotificationChannel()
        val notification = buildOngoingNotification()
        val foregroundServiceType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        } else {
            0
        }

        val promoted = try {
            ServiceCompat.startForeground(
                this,
                NOTIFICATION_ID,
                notification,
                foregroundServiceType,
            )
            true
        } catch (_: SecurityException) {
            false
        } catch (_: IllegalStateException) {
            false
        }

        if (!promoted) {
            if (!_isRunning.value) {
                _isRunning.value = false
                stopSelf(startId)
            }
            return START_NOT_STICKY
        }

        _isRunning.value = true
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        _isRunning.value = false
        super.onDestroy()
    }

    private fun stopHostSession() {
        _isRunning.value = false
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun ensureNotificationChannel() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            NOTIFICATION_CHANNEL_ID,
            getString(R.string.screen_host_channel_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = getString(R.string.screen_host_channel_description)
            setShowBadge(false)
        }
        manager.createNotificationChannel(channel)
    }

    private fun buildOngoingNotification(): Notification {
        val openAppIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openAppPendingIntent = PendingIntent.getActivity(
            this,
            REQUEST_CODE_OPEN_APP,
            openAppIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val stopPendingIntent = PendingIntent.getService(
            this,
            REQUEST_CODE_STOP_HOST,
            createStopIntent(this),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        return NotificationCompat.Builder(this, NOTIFICATION_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_velox)
            .setContentTitle(getString(R.string.screen_host_notification_title))
            .setContentText(getString(R.string.screen_host_notification_text))
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setContentIntent(openAppPendingIntent)
            .addAction(
                0,
                getString(R.string.screen_host_notification_stop),
                stopPendingIntent,
            )
            .build()
    }

    companion object {
        const val ACTION_START = "com.velox.remote.host.action.START_SCREEN_HOST"
        const val ACTION_STOP = "com.velox.remote.host.action.STOP_SCREEN_HOST"
        const val EXTRA_RESULT_CODE = "com.velox.remote.host.extra.RESULT_CODE"
        const val EXTRA_RESULT_DATA = "com.velox.remote.host.extra.RESULT_DATA"

        const val NOTIFICATION_CHANNEL_ID = "velox_screen_host"
        private const val NOTIFICATION_ID = 47_985
        private const val REQUEST_CODE_OPEN_APP = 1001
        private const val REQUEST_CODE_STOP_HOST = 1002

        private val _isRunning = MutableStateFlow(false)
        val isRunning: StateFlow<Boolean> = _isRunning.asStateFlow()

        fun startHost(
            context: Context,
            resultCode: Int,
            resultData: Intent?,
        ): Boolean {
            if (resultCode != Activity.RESULT_OK || resultData == null) {
                return false
            }
            return try {
                context.startService(createStartIntent(context, resultCode, resultData)) != null
            } catch (_: IllegalStateException) {
                false
            } catch (_: SecurityException) {
                false
            }
        }

        fun createStartIntent(
            context: Context,
            resultCode: Int,
            resultData: Intent,
        ): Intent = Intent(context, VeloxScreenHostService::class.java).apply {
            action = ACTION_START
            putExtra(EXTRA_RESULT_CODE, resultCode)
            putExtra(EXTRA_RESULT_DATA, resultData)
        }

        fun createStopIntent(context: Context): Intent =
            Intent(context, VeloxScreenHostService::class.java).apply {
                action = ACTION_STOP
            }
    }
}
