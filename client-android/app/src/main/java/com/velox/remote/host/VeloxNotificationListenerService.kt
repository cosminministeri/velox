package com.velox.remote.host

import android.app.Notification
import android.app.PendingIntent
import android.app.RemoteInput
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import androidx.core.app.NotificationManagerCompat
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiAetherNotificationAction
import com.velox.remote.ffi.FfiAetherNotificationBridge
import java.lang.ref.WeakReference
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap

/**
 * Lightweight, leak-free static bridge between [VeloxNotificationListenerService] and the
 * currently connected [com.velox.remote.bridge.ActiveClientSession].
 *
 * Strictly zero-idle-cost: when no PC session is registered (or the user opted out in Settings),
 * [activeSinkOrNull] returns `null` in O(1) and all notification callbacks return immediately.
 */
object VeloxNotificationBridgeBus {

    fun interface BridgeSink {
        fun onLocalNotificationEvent(notification: FfiAetherNotificationBridge)
    }

    private val lock = Any()

    @Volatile
    private var activeSinkRef: WeakReference<BridgeSink>? = null

    @Volatile
    private var activeSessionId: Long = 0L

    @Volatile
    private var activeServiceRef: WeakReference<VeloxNotificationListenerService>? = null

    fun registerSession(sessionId: Long, sink: BridgeSink) {
        synchronized(lock) {
            activeSessionId = sessionId
            activeSinkRef = WeakReference(sink)
        }
    }

    fun unregisterSession(sessionId: Long) {
        val serviceToClear = synchronized(lock) {
            if (activeSessionId == sessionId || activeSinkRef?.get() == null) {
                activeSessionId = 0L
                activeSinkRef = null
                activeServiceRef?.get()
            } else {
                null
            }
        }
        serviceToClear?.clearTrackedNotifications()
    }

    fun clearIfDisabled() {
        val serviceToClear = synchronized(lock) {
            activeSessionId = 0L
            activeSinkRef = null
            activeServiceRef?.get()
        }
        serviceToClear?.clearTrackedNotifications()
    }

    fun activeSinkOrNull(): BridgeSink? = activeSinkRef?.get()

    internal fun attachService(service: VeloxNotificationListenerService) {
        synchronized(lock) {
            activeServiceRef = WeakReference(service)
        }
    }

    internal fun detachService(service: VeloxNotificationListenerService) {
        synchronized(lock) {
            if (activeServiceRef?.get() === service) {
                activeServiceRef = null
            }
        }
    }

    fun handleRemoteAction(notification: FfiAetherNotificationBridge): Boolean {
        if (activeSinkRef?.get() == null) return false
        val service = activeServiceRef?.get() ?: return false
        return service.applyRemoteNotificationAction(notification)
    }

    internal fun activeServiceOrNull(): VeloxNotificationListenerService? = activeServiceRef?.get()
}

/**
 * Opt-in Android Notification Bridge (`NotificationV2`) forwarding notifications from the phone
 * to a connected Velox PC and executing PC-initiated Dismiss & QuickReply actions natively.
 *
 * Privacy & Zero-Idle-Cost guarantees:
 * - Default OFF in [VeloxPrefs.isNotificationBridgeEnabled].
 * - O(1) immediate return in [onNotificationPosted] / [onNotificationRemoved] whenever no active
 *   PC session has opted into the bridge (0% CPU / battery while idle).
 * - Filters out Velox's own notifications, ongoing/foreground/group-summary notifications,
 *   lockscreen-secret notifications (`VISIBILITY_SECRET`), and empty notifications.
 */
class VeloxNotificationListenerService : NotificationListenerService() {

    private data class TrackedNotification(
        val shortId: String,
        val sbnKey: String,
        val appName: String,
        val packageName: String,
        val replyPendingIntent: PendingIntent?,
        val remoteInput: RemoteInput?,
    )

    private val trackedLock = Any()
    private val keyToShortId = HashMap<String, String>(64)
    private val trackedById = object : LinkedHashMap<String, TrackedNotification>(64, 0.75f, true) {
        override fun removeEldestEntry(
            eldest: MutableMap.MutableEntry<String, TrackedNotification>?,
        ): Boolean {
            if (size > MAX_TRACKED_NOTIFICATIONS) {
                eldest?.value?.sbnKey?.let { keyToShortId.remove(it) }
                return true
            }
            return false
        }
    }
    private val appLabelCache = ConcurrentHashMap<String, String>()

    override fun onCreate() {
        super.onCreate()
        VeloxNotificationBridgeBus.attachService(this)
    }

    override fun onListenerConnected() {
        super.onListenerConnected()
        VeloxNotificationBridgeBus.attachService(this)
    }

    override fun onListenerDisconnected() {
        clearTrackedNotifications()
        VeloxNotificationBridgeBus.detachService(this)
        super.onListenerDisconnected()
    }

    override fun onDestroy() {
        clearTrackedNotifications()
        VeloxNotificationBridgeBus.detachService(this)
        super.onDestroy()
    }

    override fun onNotificationPosted(sbn: StatusBarNotification?) {
        val sink = VeloxNotificationBridgeBus.activeSinkOrNull() ?: return
        VeloxNotificationBridgeBus.attachService(this)
        val statusBarNotif = sbn ?: return
        val appCtx = applicationContext ?: return
        if (!VeloxPrefs.isNotificationBridgeEnabled(appCtx)) return

        val bridged = buildAndTrackNotification(statusBarNotif, appCtx, forcePostedAction = false)
            ?: return
        sink.onLocalNotificationEvent(bridged)
    }

    internal fun snapshotActiveNotificationsLocked(maxCount: Int): List<FfiAetherNotificationBridge> {
        val limit = maxCount.coerceIn(1, MAX_TRACKED_NOTIFICATIONS)
        val appCtx = applicationContext ?: return emptyList()
        val rawActive = try {
            activeNotifications
        } catch (_: SecurityException) {
            null
        } catch (_: RuntimeException) {
            null
        } ?: return emptyList()

        val sorted = rawActive.sortedByDescending { it?.postTime ?: 0L }
        val result = ArrayList<FfiAetherNotificationBridge>(minOf(limit, sorted.size))
        for (sbn in sorted) {
            if (result.size >= limit) break
            val statusBarNotif = sbn ?: continue
            val bridged = buildAndTrackNotification(
                statusBarNotif = statusBarNotif,
                appCtx = appCtx,
                forcePostedAction = true,
            ) ?: continue
            result.add(bridged)
        }
        return result
    }

    private fun buildAndTrackNotification(
        statusBarNotif: StatusBarNotification,
        appCtx: Context,
        forcePostedAction: Boolean,
    ): FfiAetherNotificationBridge? {
        val rawPkg = statusBarNotif.packageName ?: return null
        if (rawPkg == appCtx.packageName) return null

        val notification = statusBarNotif.notification ?: return null
        if (statusBarNotif.isOngoing) return null
        val flags = notification.flags
        if ((flags and Notification.FLAG_ONGOING_EVENT) != 0) return null
        if ((flags and Notification.FLAG_FOREGROUND_SERVICE) != 0) return null
        if ((flags and Notification.FLAG_GROUP_SUMMARY) != 0) return null
        if (notification.visibility == Notification.VISIBILITY_SECRET) return null

        val extras = notification.extras
        val rawTitle = extras?.getCharSequence(Notification.EXTRA_TITLE)?.toString()
            ?.takeIf { it.isNotBlank() }
            ?: extras?.getCharSequence(Notification.EXTRA_CONVERSATION_TITLE)?.toString()
            ?: ""
        val rawBody = extras?.getCharSequence(Notification.EXTRA_BIG_TEXT)?.toString()
            ?.takeIf { it.isNotBlank() }
            ?: extras?.getCharSequence(Notification.EXTRA_TEXT)?.toString()
                ?.takeIf { it.isNotBlank() }
            ?: extras?.getCharSequence(Notification.EXTRA_SUB_TEXT)?.toString()
            ?: ""

        val title = sanitizeSingleLineUtf8(rawTitle, MAX_TITLE_BYTES)
        val body = sanitizeMultiLineUtf8(rawBody, MAX_BODY_BYTES)
        if (title.isBlank() && body.isBlank()) return null

        val safePkg = sanitizePackageName(rawPkg)
        if (safePkg.isEmpty()) return null
        val appName = resolveAppName(appCtx, rawPkg)
        val sbnKey = statusBarNotif.key ?: return null
        val shortId = deriveSafeNotificationId(sbnKey)
        val (replyIntent, remoteInput) = extractReplyAction(notification)

        val wasTracked = synchronized(trackedLock) {
            val existed = trackedById.containsKey(shortId)
            trackedById[shortId] = TrackedNotification(
                shortId = shortId,
                sbnKey = sbnKey,
                appName = appName,
                packageName = safePkg,
                replyPendingIntent = replyIntent,
                remoteInput = remoteInput,
            )
            keyToShortId[sbnKey] = shortId
            existed
        }

        val timestampMs = statusBarNotif.postTime
            .takeIf { it > 0L }
            ?: System.currentTimeMillis().coerceAtLeast(0L)

        return FfiAetherNotificationBridge(
            notificationId = shortId,
            action = if (!forcePostedAction && wasTracked) {
                FfiAetherNotificationAction.UPDATED
            } else {
                FfiAetherNotificationAction.POSTED
            },
            appName = appName,
            packageName = safePkg,
            title = title,
            body = body,
            timestampMs = timestampMs.toULong(),
            replyText = null,
        )
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification?) {
        val sink = VeloxNotificationBridgeBus.activeSinkOrNull() ?: return
        val statusBarNotif = sbn ?: return
        val sbnKey = statusBarNotif.key ?: return

        val tracked = synchronized(trackedLock) {
            val shortId = keyToShortId.remove(sbnKey) ?: return
            trackedById.remove(shortId)
        } ?: return

        val appCtx = applicationContext ?: return
        if (!VeloxPrefs.isNotificationBridgeEnabled(appCtx)) return

        sink.onLocalNotificationEvent(
            FfiAetherNotificationBridge(
                notificationId = tracked.shortId,
                action = FfiAetherNotificationAction.DISMISSED,
                appName = tracked.appName,
                packageName = tracked.packageName,
                title = "",
                body = "",
                timestampMs = System.currentTimeMillis().coerceAtLeast(0L).toULong(),
                replyText = null,
            ),
        )
    }

    internal fun clearTrackedNotifications() {
        synchronized(trackedLock) {
            trackedById.clear()
            keyToShortId.clear()
        }
    }

    internal fun applyRemoteNotificationAction(notif: FfiAetherNotificationBridge): Boolean {
        val appCtx = applicationContext ?: return false
        if (!VeloxPrefs.isNotificationBridgeEnabled(appCtx)) return false

        val tracked = synchronized(trackedLock) {
            trackedById[notif.notificationId]
        } ?: return false

        return when (notif.action) {
            FfiAetherNotificationAction.DISMISSED -> {
                synchronized(trackedLock) {
                    trackedById.remove(tracked.shortId)
                    keyToShortId.remove(tracked.sbnKey)
                }
                try {
                    cancelNotification(tracked.sbnKey)
                    true
                } catch (_: SecurityException) {
                    false
                } catch (_: RuntimeException) {
                    false
                }
            }

            FfiAetherNotificationAction.QUICK_REPLY -> {
                val replyText = notif.replyText?.trim()?.takeIf { it.isNotEmpty() } ?: return false
                val pendingIntent = tracked.replyPendingIntent ?: return false
                val remoteInput = tracked.remoteInput ?: return false
                val fillInIntent = Intent()
                val results = Bundle().apply {
                    putCharSequence(remoteInput.resultKey, replyText)
                }
                RemoteInput.addResultsToIntent(arrayOf(remoteInput), fillInIntent, results)
                try {
                    pendingIntent.send(appCtx, 0, fillInIntent)
                    true
                } catch (_: PendingIntent.CanceledException) {
                    false
                } catch (_: SecurityException) {
                    false
                } catch (_: RuntimeException) {
                    false
                }
            }

            FfiAetherNotificationAction.POSTED,
            FfiAetherNotificationAction.UPDATED,
            -> false
        }
    }

    private fun resolveAppName(context: Context, packageName: String): String {
        appLabelCache[packageName]?.let { return it }
        val resolved = try {
            val pm = context.packageManager
            val appInfo = pm.getApplicationInfo(packageName, 0)
            pm.getApplicationLabel(appInfo)?.toString().orEmpty()
        } catch (_: PackageManager.NameNotFoundException) {
            ""
        } catch (_: RuntimeException) {
            ""
        }
        val clean = sanitizeSingleLineUtf8(resolved, MAX_APP_NAME_BYTES)
            .ifBlank { sanitizeSingleLineUtf8(packageName.substringAfterLast('.'), MAX_APP_NAME_BYTES) }
        if (appLabelCache.size >= MAX_APP_LABEL_CACHE) {
            appLabelCache.clear()
        }
        appLabelCache[packageName] = clean
        return clean
    }

    private fun extractReplyAction(notification: Notification): Pair<PendingIntent?, RemoteInput?> {
        val actions = notification.actions ?: return null to null
        var freeFormFallback: Pair<PendingIntent?, RemoteInput?> = null to null
        var anyFallback: Pair<PendingIntent?, RemoteInput?> = null to null
        for (action in actions) {
            val intent = action?.actionIntent ?: continue
            val inputs = action.remoteInputs ?: continue
            val isSemanticReply = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P &&
                action.semanticAction == Notification.Action.SEMANTIC_ACTION_REPLY
            for (input in inputs) {
                if (input == null || input.resultKey.isNullOrEmpty()) continue
                if (isSemanticReply && input.allowFreeFormInput) {
                    return intent to input
                }
                if (input.allowFreeFormInput && freeFormFallback.first == null) {
                    freeFormFallback = intent to input
                }
                if (anyFallback.first == null) {
                    anyFallback = intent to input
                }
            }
        }
        return if (freeFormFallback.first != null) freeFormFallback else anyFallback
    }

    companion object {
        private const val MAX_TRACKED_NOTIFICATIONS = 200
        private const val MAX_APP_LABEL_CACHE = 128
        private const val MAX_APP_NAME_BYTES = 80
        private const val MAX_PACKAGE_NAME_BYTES = 128
        private const val MAX_TITLE_BYTES = 160
        private const val MAX_BODY_BYTES = 512

        fun isPermissionGranted(context: Context): Boolean {
            val appCtx = context.applicationContext ?: context
            return try {
                NotificationManagerCompat.getEnabledListenerPackages(appCtx)
                    .contains(appCtx.packageName)
            } catch (_: RuntimeException) {
                false
            }
        }

        fun isNotificationAccessEnabled(context: Context): Boolean =
            isPermissionGranted(context)

        /**
         * Returns a sanitized snapshot of currently active non-ongoing, non-secret, non-self
         * notifications from the live [VeloxNotificationListenerService] (also tracking their
         * `RemoteInput` / dismiss keys so PC quick-reply & dismiss work immediately at `t = 0 ms`).
         */
        fun snapshotActiveNotifications(maxCount: Int = 15): List<FfiAetherNotificationBridge> {
            val service = VeloxNotificationBridgeBus.activeServiceOrNull() ?: return emptyList()
            return service.snapshotActiveNotificationsLocked(maxCount)
        }

        private fun isDisallowedFormatOrBidi(cp: Int): Boolean =
            cp == 0x2028 ||
                cp == 0x2029 ||
                cp == 0x061C ||
                cp == 0x200E ||
                cp == 0x200F ||
                cp in 0x202A..0x202E ||
                cp in 0x2066..0x2069

        internal fun sanitizeSingleLineUtf8(raw: String, maxBytes: Int): String {
            if (raw.isEmpty() || maxBytes <= 0) return ""
            val sb = StringBuilder(minOf(raw.length, maxBytes))
            var idx = 0
            var lastWasSpace = true
            while (idx < raw.length) {
                val cp = raw.codePointAt(idx)
                idx += Character.charCount(cp)
                if (cp == '\n'.code || cp == '\r'.code || cp == '\t'.code || cp == ' '.code) {
                    if (!lastWasSpace) {
                        sb.append(' ')
                        lastWasSpace = true
                    }
                    continue
                }
                if (Character.getType(cp) == Character.CONTROL.toInt() || isDisallowedFormatOrBidi(cp)) {
                    continue
                }
                sb.appendCodePoint(cp)
                lastWasSpace = false
            }
            return truncateUtf8ByCodePoints(sb.toString().trim(), maxBytes)
        }

        internal fun sanitizeMultiLineUtf8(raw: String, maxBytes: Int): String {
            if (raw.isEmpty() || maxBytes <= 0) return ""
            val sb = StringBuilder(minOf(raw.length, maxBytes))
            var idx = 0
            while (idx < raw.length) {
                val cp = raw.codePointAt(idx)
                idx += Character.charCount(cp)
                val allowedWs = cp == '\n'.code || cp == '\r'.code || cp == '\t'.code
                if (!allowedWs &&
                    (Character.getType(cp) == Character.CONTROL.toInt() || isDisallowedFormatOrBidi(cp))
                ) {
                    continue
                }
                sb.appendCodePoint(cp)
            }
            return truncateUtf8ByCodePoints(sb.toString().trim(), maxBytes)
        }

        internal fun sanitizePackageName(raw: String): String {
            if (raw.isEmpty()) return ""
            val sb = StringBuilder(minOf(raw.length, MAX_PACKAGE_NAME_BYTES))
            var idx = 0
            while (idx < raw.length) {
                val cp = raw.codePointAt(idx)
                idx += Character.charCount(cp)
                if (Character.isWhitespace(cp) ||
                    Character.getType(cp) == Character.CONTROL.toInt() ||
                    isDisallowedFormatOrBidi(cp)
                ) {
                    continue
                }
                sb.appendCodePoint(cp)
            }
            return truncateUtf8ByCodePoints(sb.toString(), MAX_PACKAGE_NAME_BYTES)
        }

        internal fun deriveSafeNotificationId(sbnKey: String): String {
            val digest = MessageDigest.getInstance("SHA-256")
                .digest(sbnKey.toByteArray(Charsets.UTF_8))
            val sb = StringBuilder(34)
            sb.append("n_")
            for (i in 0 until 16) {
                val v = digest[i].toInt() and 0xFF
                sb.append(HEX_CHARS[v ushr 4])
                sb.append(HEX_CHARS[v and 0x0F])
            }
            return sb.toString()
        }

        internal fun truncateUtf8ByCodePoints(text: String, maxBytes: Int): String {
            if (text.isEmpty() || maxBytes <= 0) return ""
            if (text.toByteArray(Charsets.UTF_8).size <= maxBytes) return text
            val sb = StringBuilder()
            var usedBytes = 0
            var idx = 0
            while (idx < text.length) {
                val cp = text.codePointAt(idx)
                val charCount = Character.charCount(cp)
                val utf8Len = when {
                    cp <= 0x7F -> 1
                    cp <= 0x7FF -> 2
                    cp <= 0xFFFF -> 3
                    else -> 4
                }
                if (usedBytes + utf8Len > maxBytes) break
                sb.appendCodePoint(cp)
                usedBytes += utf8Len
                idx += charCount
            }
            return sb.toString().trimEnd()
        }

        private val HEX_CHARS = charArrayOf(
            '0', '1', '2', '3', '4', '5', '6', '7',
            '8', '9', 'a', 'b', 'c', 'd', 'e', 'f',
        )
    }
}
