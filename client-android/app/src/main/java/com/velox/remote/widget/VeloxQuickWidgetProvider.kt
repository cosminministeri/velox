package com.velox.remote.widget

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.widget.RemoteViews
import android.widget.Toast
import com.velox.remote.MainActivity
import com.velox.remote.R
import com.velox.remote.bridge.SavedFriend
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.deriveVeloxId
import com.velox.remote.host.CloudSignalingClient
import com.velox.remote.host.LanWolResult
import com.velox.remote.host.LanWolSender
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import java.util.Locale
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

/**
 * Native zero-dependency Home Screen widget (`0%` background polling, `updatePeriodMillis = 0`)
 * giving 1-tap access to Connect, video-less Controller, and Wake-on-LAN for the favorite/last PC.
 */
class VeloxQuickWidgetProvider : AppWidgetProvider() {

    override fun onUpdate(
        context: Context,
        appWidgetManager: AppWidgetManager,
        appWidgetIds: IntArray,
    ) {
        for (widgetId in appWidgetIds) {
            appWidgetManager.updateAppWidget(widgetId, buildRemoteViews(context))
        }
    }

    override fun onReceive(context: Context, intent: Intent) {
        super.onReceive(context, intent)
        if (intent.action == ACTION_WIDGET_WOL) {
            val appCtx = context.applicationContext ?: context
            val token = try {
                intent.getStringExtra(EXTRA_WIDGET_TOKEN)
            } catch (_: RuntimeException) {
                null
            }
            if (!VeloxPrefs.isValidWidgetAuthToken(appCtx, token)) {
                return
            }
            handleWidgetWol(appCtx)
        }
    }

    private fun handleWidgetWol(appCtx: Context) {
        I18n.init(appCtx)
        val targetPc = resolveFavoritePc(appCtx)
        val mac = VeloxPrefs.normalizeMacAddress(targetPc?.macAddress)
        if (targetPc == null || mac == null) {
            val openIntent = Intent(appCtx, MainActivity::class.java).apply {
                action = ACTION_OPEN_WIDGET
                putExtra(EXTRA_WIDGET_ACTION, WIDGET_ACTION_WOL)
                putExtra(EXTRA_WIDGET_TOKEN, VeloxPrefs.getOrCreateWidgetAuthToken(appCtx))
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            }
            try {
                appCtx.startActivity(openIntent)
            } catch (_: RuntimeException) {
                Handler(Looper.getMainLooper()).post {
                    Toast.makeText(
                        appCtx,
                        tr("Nessun indirizzo MAC salvato per Wake-on-LAN."),
                        Toast.LENGTH_SHORT,
                    ).show()
                }
            }
            return
        }

        val pendingResult = goAsync()
        val pcName = targetPc.name.ifBlank { "PC" }
        val lanHint = targetPc.lanIp?.trim()?.takeIf { it.isNotEmpty() }
        val targetVeloxId = targetPc.veloxId.trim().takeIf { it.isNotEmpty() }
        wolScope.launch {
            val message = try {
                val cloudEnabled = VeloxPrefs.isCloudSignalingEnabled(appCtx)
                val (lanResult, cloudResult) = coroutineScope {
                    val lanDeferred = async {
                        try {
                            LanWolSender.sendMagicPacket(appCtx, mac, lanHint)
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: RuntimeException) {
                            LanWolResult(sentCount = 0, hadWifiOrLanNetwork = false, error = e.message)
                        }
                    }
                    val cloudDeferred = async {
                        if (!cloudEnabled) {
                            null
                        } else {
                            try {
                                CloudSignalingClient.sendWolRelayViaOnlineFriend(
                                    context = appCtx,
                                    targetMac = mac,
                                    excludeVeloxId = targetVeloxId,
                                )
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: RuntimeException) {
                                Result.failure(e)
                            }
                        }
                    }
                    lanDeferred.await() to cloudDeferred.await()
                }
                val bridgeName = cloudResult?.getOrNull()?.trim()?.takeIf { it.isNotEmpty() }
                when {
                    lanResult.sent && bridgeName != null ->
                        trf("Accensione inviata via LAN e ponte casa (%s)", bridgeName)
                    lanResult.sent ->
                        tr("Accensione inviata via LAN")
                    bridgeName != null ->
                        tr("Accensione inoltrata via ponte casa")
                    !lanResult.hadWifiOrLanNetwork ->
                        tr("Nessun Wi-Fi o ponte casa online")
                    else ->
                        trf("Impossibile inviare Wake-on-LAN a %s", pcName)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (_: RuntimeException) {
                trf("Impossibile inviare Wake-on-LAN a %s", pcName)
            } finally {
                // PendingResult finished on main thread below.
            }
            Handler(Looper.getMainLooper()).post {
                try {
                    Toast.makeText(appCtx, message, Toast.LENGTH_SHORT).show()
                } finally {
                    pendingResult.finish()
                }
            }
        }
    }

    companion object {
        const val EXTRA_WIDGET_ACTION = "com.velox.remote.EXTRA_WIDGET_ACTION"
        const val EXTRA_WIDGET_TOKEN = "com.velox.remote.EXTRA_WIDGET_TOKEN"
        const val WIDGET_ACTION_CONNECT = "connect"
        const val WIDGET_ACTION_CONTROLLER = "controller"
        const val WIDGET_ACTION_WOL = "wol"

        private const val ACTION_OPEN_WIDGET = "com.velox.remote.ACTION_WIDGET_LAUNCH"
        private const val ACTION_WIDGET_WOL = "com.velox.remote.ACTION_WIDGET_WOL"
        private const val REQ_CONNECT = 7101
        private const val REQ_CONTROLLER = 7102
        private const val REQ_WOL = 7103

        private val wolScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

        private fun resolveSelfIdentity(appCtx: Context): Triple<String?, String?, String?> {
            val selfCert = VeloxPrefs.getPhoneHostCertSha256(appCtx)
                ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx)
            val selfVeloxId = selfCert?.takeIf { it.length == 64 }?.let { cert ->
                try {
                    deriveVeloxId(cert).trim().uppercase(Locale.US)
                } catch (_: LinkageError) {
                    null
                } catch (_: RuntimeException) {
                    null
                }
            }
            val selfUserTag = VeloxPrefs.getSavedUserTag(appCtx)
            return Triple(selfCert, selfVeloxId, selfUserTag)
        }

        internal fun selectFavoritePc(
            friends: List<SavedFriend>,
            lastHost: String?,
            lastCertSha256: String?,
            selfCertSha256: String?,
            selfVeloxId: String?,
            selfUserTag: String?,
        ): SavedFriend? {
            val remoteFriends = friends.filter { friend ->
                !VeloxPrefs.isLocalGuestInvite(friend) &&
                    !VeloxPrefs.isSelfDeviceIdentity(
                        veloxId = friend.veloxId,
                        certSha256 = friend.certSha256,
                        userTag = friend.userTag,
                        selfVeloxId = selfVeloxId,
                        selfCertSha256 = selfCertSha256,
                        selfUserTag = selfUserTag,
                        selfIps = emptySet(),
                    )
            }
            if (remoteFriends.isEmpty()) return null
            val pcs = remoteFriends.filter { !it.os.equals("android", ignoreCase = true) }
            val candidates = if (pcs.isNotEmpty()) pcs else remoteFriends
            val cleanLastHost = lastHost?.trim().orEmpty()
            val cleanLastCert = lastCertSha256?.trim().orEmpty()
            val favoriteCandidates = candidates.filter { it.isFavorite }
            val pool = if (favoriteCandidates.isNotEmpty()) favoriteCandidates else candidates
            if (cleanLastCert.isNotEmpty()) {
                pool.firstOrNull {
                    it.certSha256.equals(cleanLastCert, ignoreCase = true)
                }?.let { return it }
            }
            if (cleanLastHost.isNotEmpty()) {
                pool.firstOrNull {
                    it.lanIp.equals(cleanLastHost, ignoreCase = true) ||
                        it.tailscaleIp.equals(cleanLastHost, ignoreCase = true)
                }?.let { return it }
            }
            return pool.firstOrNull()
        }

        fun resolveFavoritePc(context: Context): SavedFriend? {
            val appCtx = context.applicationContext ?: context
            val (selfCert, selfVeloxId, selfUserTag) = resolveSelfIdentity(appCtx)
            val lastEndpoint = VeloxPrefs.getLastHost(appCtx)
            return selectFavoritePc(
                friends = VeloxPrefs.getSavedFriends(appCtx),
                lastHost = lastEndpoint?.host,
                lastCertSha256 = lastEndpoint?.certSha256,
                selfCertSha256 = selfCert,
                selfVeloxId = selfVeloxId,
                selfUserTag = selfUserTag,
            )
        }

        fun refreshAll(context: Context) {
            val appCtx = context.applicationContext ?: context
            val manager = AppWidgetManager.getInstance(appCtx) ?: return
            val component = ComponentName(appCtx, VeloxQuickWidgetProvider::class.java)
            val ids = try {
                manager.getAppWidgetIds(component)
            } catch (_: RuntimeException) {
                return
            }
            if (ids.isEmpty()) return
            val views = buildRemoteViews(appCtx)
            for (id in ids) {
                try {
                    manager.updateAppWidget(id, views)
                } catch (_: RuntimeException) {
                    // Best-effort update.
                }
            }
        }

        private fun buildRemoteViews(context: Context): RemoteViews {
            val appCtx = context.applicationContext ?: context
            I18n.init(appCtx)
            val views = RemoteViews(appCtx.packageName, R.layout.widget_velox_quick)
            val (selfCert, selfVeloxId, selfUserTag) = resolveSelfIdentity(appCtx)
            val lastEndpoint = VeloxPrefs.getLastHost(appCtx)
            val favoritePc = selectFavoritePc(
                friends = VeloxPrefs.getSavedFriends(appCtx),
                lastHost = lastEndpoint?.host,
                lastCertSha256 = lastEndpoint?.certSha256,
                selfCertSha256 = selfCert,
                selfVeloxId = selfVeloxId,
                selfUserTag = selfUserTag,
            )
            val safeLastHost = lastEndpoint?.takeUnless { endpoint ->
                VeloxPrefs.isSelfDeviceIdentity(
                    certSha256 = endpoint.certSha256,
                    candidateIps = listOf(endpoint.host),
                    selfVeloxId = selfVeloxId,
                    selfCertSha256 = selfCert,
                    selfUserTag = selfUserTag,
                    selfIps = emptySet(),
                )
            }?.host?.takeIf { it.isNotBlank() }
            val pcLabel = favoritePc?.name?.takeIf { it.isNotBlank() }
                ?: safeLastHost
                ?: appCtx.getString(R.string.widget_default_pc_label)

            views.setTextViewText(R.id.widget_pc_name, pcLabel)
            views.setTextViewText(R.id.widget_btn_connect, tr("Connetti"))
            views.setTextViewText(R.id.widget_btn_controller, tr("Controller"))
            views.setTextViewText(R.id.widget_btn_wol, tr("Accendi"))

            val widgetToken = VeloxPrefs.getOrCreateWidgetAuthToken(appCtx)
            views.setOnClickPendingIntent(
                R.id.widget_btn_connect,
                activityPendingIntent(appCtx, WIDGET_ACTION_CONNECT, REQ_CONNECT, widgetToken),
            )
            views.setOnClickPendingIntent(
                R.id.widget_btn_controller,
                activityPendingIntent(appCtx, WIDGET_ACTION_CONTROLLER, REQ_CONTROLLER, widgetToken),
            )

            val wolIntent = Intent(appCtx, VeloxQuickWidgetProvider::class.java).apply {
                action = ACTION_WIDGET_WOL
                putExtra(EXTRA_WIDGET_TOKEN, widgetToken)
            }
            val wolPending = PendingIntent.getBroadcast(
                appCtx,
                REQ_WOL,
                wolIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            views.setOnClickPendingIntent(R.id.widget_btn_wol, wolPending)
            return views
        }

        private fun activityPendingIntent(
            context: Context,
            widgetAction: String,
            requestCode: Int,
            widgetToken: String,
        ): PendingIntent {
            val launchIntent = Intent(context, MainActivity::class.java).apply {
                action = ACTION_OPEN_WIDGET
                putExtra(EXTRA_WIDGET_ACTION, widgetAction)
                putExtra(EXTRA_WIDGET_TOKEN, widgetToken)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            }
            return PendingIntent.getActivity(
                context,
                requestCode,
                launchIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }
    }
}
