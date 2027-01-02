package com.velox.remote.host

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
import androidx.core.content.ContextCompat
import com.velox.remote.MainActivity
import com.velox.remote.R
import com.velox.remote.bridge.CompanionLinkState
import com.velox.remote.bridge.CompanionSessionManager
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch

/**
 * Android 8–15 compliant `remoteMessaging` foreground service that keeps Velox's video-less
 * Companion link (`0%` video, `0%` audio, `kvm_only = true`) alive in the background across
 * app switches and screen locks.
 *
 * Uses a silent `IMPORTANCE_LOW` notification channel with zero polling (event-driven
 * [CompanionSessionManager.state] observer) and degrades gracefully if the OS restricts
 * background foreground-service promotion.
 */
class VeloxPhoneLinkService : Service() {

    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var stateObserverJob: Job? = null

    override fun onCreate() {
        super.onCreate()
        I18n.init(this)
        ensureNotificationChannel(this)
        serviceRunning.set(true)
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        fgsStartPending.set(false)
        I18n.init(this)
        ensureNotificationChannel(this)

        if (intent?.action == ACTION_DISCONNECT) {
            promoteToForegroundSafe(buildNotification(this, CompanionLinkState.Disconnected))
            CompanionSessionManager.disconnect(applicationContext)
            stopForegroundAndSelf(startId)
            return START_NOT_STICKY
        }

        val currentState = CompanionSessionManager.state.value
        val promoted = promoteToForegroundSafe(buildNotification(this, currentState))
        if (!promoted) {
            serviceRunning.set(false)
            stopSelf(startId)
            return START_NOT_STICKY
        }

        if (currentState is CompanionLinkState.Disconnected) {
            stopForegroundAndSelf(startId)
            return START_NOT_STICKY
        }

        serviceRunning.set(true)
        ensureStateObserverStarted()
        return START_NOT_STICKY
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
            super.onTimeout(startId, fgsType)
        }
        CompanionSessionManager.disconnect(applicationContext)
        stopForegroundAndSelf(startId)
    }

    override fun onDestroy() {
        serviceRunning.set(false)
        stateObserverJob?.cancel()
        stateObserverJob = null
        serviceScope.cancel()
        super.onDestroy()
    }

    private fun ensureStateObserverStarted() {
        if (stateObserverJob?.isActive == true) return
        stateObserverJob = serviceScope.launch {
            CompanionSessionManager.state.collectLatest { linkState ->
                if (linkState is CompanionLinkState.Disconnected) {
                    stopForegroundAndSelf(startId = null)
                    return@collectLatest
                }
                updateNotificationSafe(this@VeloxPhoneLinkService, linkState)
            }
        }
    }

    private fun promoteToForegroundSafe(notification: Notification): Boolean {
        val foregroundServiceType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING
        } else {
            0
        }
        return try {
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
    }

    private fun stopForegroundAndSelf(startId: Int?) {
        serviceRunning.set(false)
        try {
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        } catch (_: RuntimeException) {
            // Best-effort removal.
        }
        if (startId != null) {
            stopSelf(startId)
        } else {
            stopSelf()
        }
    }

    companion object {
        const val NOTIFICATION_CHANNEL_ID = "velox_phone_link"
        const val NOTIFICATION_ID = 47_990

        const val ACTION_START = "com.velox.remote.action.PHONE_LINK_START"
        const val ACTION_DISCONNECT = "com.velox.remote.action.PHONE_LINK_DISCONNECT"
        const val ACTION_OPEN_GAMEPAD = "com.velox.remote.action.PHONE_LINK_OPEN_GAMEPAD"

        private const val REQUEST_CODE_OPEN_APP = 47_991
        private const val REQUEST_CODE_DISCONNECT = 47_992
        private const val REQUEST_CODE_OPEN_GAMEPAD = 47_993

        private val serviceRunning = AtomicBoolean(false)
        private val fgsStartPending = AtomicBoolean(false)
        private val pcGamepadQuickOpenActive = AtomicBoolean(false)

        fun setPcGamepadQuickOpenRequested(context: Context, enabled: Boolean) {
            pcGamepadQuickOpenActive.set(enabled)
            refreshNotification(context)
        }

        /**
         * Starts [VeloxPhoneLinkService] as a foreground service if not already running, or
         * refreshes its notification in place. Safely absorbs Android 12+ background FGS start
         * restrictions (`ForegroundServiceStartNotAllowedException` / `IllegalStateException` /
         * `SecurityException`) so the in-process session never crashes.
         */
        fun startOrUpdate(context: Context) {
            val appCtx = context.applicationContext ?: context
            val currentState = CompanionSessionManager.state.value
            if (currentState is CompanionLinkState.Disconnected) {
                stop(appCtx)
                return
            }
            if (serviceRunning.get()) {
                updateNotificationSafe(appCtx, currentState)
                return
            }
            val startIntent = Intent(appCtx, VeloxPhoneLinkService::class.java).apply {
                action = ACTION_START
            }
            fgsStartPending.set(true)
            try {
                ContextCompat.startForegroundService(appCtx, startIntent)
            } catch (_: SecurityException) {
                fgsStartPending.set(false)
                // Restricted by OS policy: keep session alive in-process without crashing.
            } catch (_: IllegalStateException) {
                fgsStartPending.set(false)
                // Covers ForegroundServiceStartNotAllowedException on API 31+.
            } catch (_: RuntimeException) {
                fgsStartPending.set(false)
                // Defensive fallback on OEM ROMs.
            }
        }

        /**
         * Updates the active foreground notification text immediately when already running.
         */
        fun refreshNotification(context: Context) {
            if (!serviceRunning.get()) return
            val appCtx = context.applicationContext ?: context
            val currentState = CompanionSessionManager.state.value
            if (currentState is CompanionLinkState.Disconnected) {
                stop(appCtx)
                return
            }
            updateNotificationSafe(appCtx, currentState)
        }

        /**
         * Stops [VeloxPhoneLinkService] cleanly without throwing if not running.
         */
        fun stop(context: Context) {
            val appCtx = context.applicationContext ?: context
            serviceRunning.set(false)
            pcGamepadQuickOpenActive.set(false)
            if (!fgsStartPending.get()) {
                try {
                    val stopIntent = Intent(appCtx, VeloxPhoneLinkService::class.java)
                    appCtx.stopService(stopIntent)
                } catch (_: RuntimeException) {
                    // Best-effort stop.
                }
            }
            val manager = appCtx.getSystemService(NotificationManager::class.java)
            try {
                manager?.cancel(NOTIFICATION_ID)
            } catch (_: RuntimeException) {
                // Best-effort cancel.
            }
        }

        private fun ensureNotificationChannel(context: Context) {
            I18n.init(context)
            val manager = context.getSystemService(NotificationManager::class.java) ?: return
            val channel = NotificationChannel(
                NOTIFICATION_CHANNEL_ID,
                tr("Velox Companion"),
                NotificationManager.IMPORTANCE_LOW,
            ).apply {
                description = tr(
                    "Mantiene il telefono collegato al PC in background (0% video) per Foto, SMS, Notifiche, Drop, Appunti e Quick Actions.",
                )
                setShowBadge(false)
                setSound(null, null)
                enableVibration(false)
                enableLights(false)
            }
            manager.createNotificationChannel(channel)
        }

        private fun updateNotificationSafe(
            context: Context,
            linkState: CompanionLinkState,
        ) {
            val manager = context.getSystemService(NotificationManager::class.java) ?: return
            ensureNotificationChannel(context)
            try {
                manager.notify(NOTIFICATION_ID, buildNotification(context, linkState))
            } catch (_: SecurityException) {
                // POST_NOTIFICATIONS denied on Android 13+; foreground service keeps running.
            } catch (_: RuntimeException) {
                // Defensive fallback.
            }
        }

        private fun buildNotification(
            context: Context,
            linkState: CompanionLinkState,
        ): Notification {
            I18n.init(context)
            val openAppIntent = Intent(context, MainActivity::class.java).apply {
                flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
            }
            val openPendingIntent = PendingIntent.getActivity(
                context,
                REQUEST_CODE_OPEN_APP,
                openAppIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )

            val disconnectIntent = Intent(context, VeloxPhoneLinkService::class.java).apply {
                action = ACTION_DISCONNECT
            }
            val disconnectPendingIntent = PendingIntent.getService(
                context,
                REQUEST_CODE_DISCONNECT,
                disconnectIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )

            val (title, body) = when (linkState) {
                is CompanionLinkState.Connected -> {
                    if (linkState.promotedToUi) {
                        pcGamepadQuickOpenActive.set(false)
                    }
                    val host = linkState.hostName.ifBlank { "PC" }
                    trf("Collegato a %s", host) to when {
                        linkState.promotedToUi ->
                            tr("Sessione attiva · Foto, SMS, Notifiche, Drop")
                        pcGamepadQuickOpenActive.get() ->
                            tr("Gamepad Xbox 360 attivo sul PC · Tocca per aprire i controlli")
                        else ->
                            tr("Companion attivo (0% video) · Foto, SMS, Notifiche, Drop")
                    }
                }

                is CompanionLinkState.Reconnecting -> {
                    val host = linkState.hostName.ifBlank { "PC" }
                    trf("Riconnessione a %s…", host) to trf(
                        "Tentativo %d/%d · In attesa della rete",
                        linkState.attempt,
                        CompanionSessionManager.MAX_RECONNECT_ATTEMPTS,
                    )
                }

                is CompanionLinkState.Connecting -> {
                    val host = linkState.hostName.ifBlank { "PC" }
                    trf("Collegamento a %s…", host) to tr("Companion in avvio (0% video)")
                }

                CompanionLinkState.Disconnected -> {
                    tr("Velox Companion") to tr("Disconnessione in corso…")
                }
            }

            val showGamepadAction = linkState is CompanionLinkState.Connected &&
                !linkState.promotedToUi &&
                pcGamepadQuickOpenActive.get()
            val gamepadPendingIntent = if (showGamepadAction) {
                val gamepadIntent = Intent(context, MainActivity::class.java).apply {
                    action = ACTION_OPEN_GAMEPAD
                    flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
                }
                PendingIntent.getActivity(
                    context,
                    REQUEST_CODE_OPEN_GAMEPAD,
                    gamepadIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
            } else {
                null
            }

            val builder = NotificationCompat.Builder(context, NOTIFICATION_CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_stat_velox)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(NotificationCompat.BigTextStyle().bigText(body))
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setSilent(true)
                .setCategory(NotificationCompat.CATEGORY_SERVICE)
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .setContentIntent(gamepadPendingIntent ?: openPendingIntent)

            if (gamepadPendingIntent != null) {
                builder.addAction(0, tr("Apri Gamepad"), gamepadPendingIntent)
            } else {
                builder.addAction(0, tr("Apri"), openPendingIntent)
            }
            builder.addAction(0, tr("Disconnetti"), disconnectPendingIntent)
            return builder.build()
        }
    }
}
