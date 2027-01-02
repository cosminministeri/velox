package com.velox.remote.host

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.SystemClock
import com.velox.remote.bridge.InboundFriendSecret
import com.velox.remote.bridge.SavedFriend
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiFriendRequestDecision
import com.velox.remote.ffi.FfiIncomingFriendRequest
import com.velox.remote.ffi.PhoneFriendRequestCallback
import com.velox.remote.ffi.VeloxFriendInboxHandle
import com.velox.remote.ffi.decryptWolRelayPayloadFfi
import com.velox.remote.ffi.defaultPort
import com.velox.remote.ffi.deriveVeloxId
import com.velox.remote.ffi.generateFriendSecretFfi
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import java.io.File
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.SocketException
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutionException
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.abs
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

/**
 * Lightweight best-effort UDP `:47986` (`VLXDISC1`) discovery responder shared by both
 * [AndroidFriendInbox] (while Velox app is open in foreground) and [VeloxScreenHostService]
 * (while Phone Host streaming is active) so Windows/Android peers can always resolve this
 * phone's `Username#12345` tag over private LAN and Tailscale CGNAT.
 */
internal class VeloxUdpDiscoveryResponder(
    private val context: Context,
    private val hostPort: Int,
    private val hostVeloxId: String,
    private val hostName: String,
    private val certSha256: String,
    private val isStillActive: () -> Boolean,
) {
    private val running = AtomicBoolean(false)

    @Volatile
    private var socket: DatagramSocket? = null
    private var workerThread: Thread? = null

    fun start(): Boolean {
        if (!running.compareAndSet(false, true)) return socket != null
        val sock = try {
            DatagramSocket(null).apply {
                reuseAddress = true
                bind(InetSocketAddress(InetAddress.getByName("0.0.0.0"), DISCOVERY_UDP_PORT))
            }
        } catch (_: SocketException) {
            running.set(false)
            return false
        } catch (_: SecurityException) {
            running.set(false)
            return false
        } catch (_: IllegalArgumentException) {
            running.set(false)
            return false
        }
        socket = sock

        val thread = Thread(
            { runLoop(sock) },
            "velox-phone-udp-discovery",
        ).apply {
            isDaemon = true
        }
        workerThread = thread
        thread.start()
        return true
    }

    fun stop() {
        running.set(false)
        val s = socket
        socket = null
        if (s != null) {
            try {
                s.close()
            } catch (_: RuntimeException) {
                // Best-effort close.
            }
        }
        val t = workerThread
        workerThread = null
        t?.interrupt()
        if (t != null && t !== Thread.currentThread()) {
            try {
                t.join(250L)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }
    }

    private fun runLoop(sock: DatagramSocket) {
        val rxBuf = ByteArray(256)
        val packet = DatagramPacket(rxBuf, rxBuf.size)
        val lastReplyMsByIp = HashMap<String, Long>()
        var cachedIps: List<String> = emptyList()
        var cachedIpsAtMs = 0L
        var cachedBattery: Pair<Int?, Boolean> = null to false
        var cachedBatteryAtMs = 0L

        try {
            while (running.get() && isStillActive() && !sock.isClosed) {
                packet.setData(rxBuf, 0, rxBuf.size)
                try {
                    sock.receive(packet)
                } catch (_: IOException) {
                    break
                } catch (_: SecurityException) {
                    break
                }

                if (!running.get() || !isStillActive()) break
                if (packet.length != DISCOVERY_MAGIC_BYTES.size) continue
                if (!matchesMagic(packet.data, packet.offset)) continue

                val senderIp = extractIpv4FromInetAddress(packet.address) ?: continue
                if (!isAllowedDiscoverySourceIpv4(senderIp)) continue

                val nowMs = SystemClock.elapsedRealtime()
                if (cachedIps.isEmpty() || nowMs - cachedIpsAtMs > DISCOVERY_IP_CACHE_TTL_MS) {
                    cachedIps = NetworkAddressProbe.discoverLocalIpv4Addresses()
                    cachedIpsAtMs = nowMs
                }
                // Never reply to probes originating from this same device (loopback or own NICs).
                if (senderIp.startsWith("127.") || senderIp == "0.0.0.0" || senderIp in cachedIps) {
                    continue
                }

                val prevReply = lastReplyMsByIp[senderIp]
                if (prevReply != null && nowMs - prevReply < DISCOVERY_RATE_LIMIT_MS) {
                    continue
                }
                if (lastReplyMsByIp.size >= MAX_DISCOVERY_RATE_TRACKED_IPS && senderIp !in lastReplyMsByIp) {
                    lastReplyMsByIp.entries.removeAll { (_, ts) -> nowMs - ts > 10_000L }
                    if (lastReplyMsByIp.size >= MAX_DISCOVERY_RATE_TRACKED_IPS) {
                        lastReplyMsByIp.clear()
                    }
                }
                lastReplyMsByIp[senderIp] = nowMs

                if (cachedBatteryAtMs == 0L || nowMs - cachedBatteryAtMs > DISCOVERY_BATTERY_CACHE_TTL_MS) {
                    cachedBattery = readLocalBatteryStatus(context)
                    cachedBatteryAtMs = nowMs
                }

                val tsIp = cachedIps.firstOrNull { isTailscaleCgnatIpv4(it) }
                val lanIp = cachedIps.firstOrNull { isPrivateLanIpv4(it) }
                val primaryIp = tsIp ?: lanIp ?: cachedIps.firstOrNull()
                val announcedName = VeloxPrefs.getDeviceName(context).ifBlank { hostName }
                val userTag = VeloxPrefs.getSavedUserTag(context)
                    ?: VeloxPrefs.getOrCreateUserTag(context, certSha256, announcedName)

                val hostJson = JSONObject()
                    .put("name", announcedName)
                    .put("os", "android")
                    .put("port", hostPort)
                    .put("online", true)
                    .put("velox", true)
                    .put("velox_id", hostVeloxId)
                    .put("user_tag", userTag)
                val (batteryPct, isCharging) = cachedBattery
                if (batteryPct != null) {
                    hostJson.put("bat", batteryPct)
                    hostJson.put("chg", isCharging)
                }
                if (primaryIp != null) {
                    hostJson.put("ip", primaryIp)
                }
                if (lanIp != null) {
                    hostJson.put("lan_ip", lanIp)
                }
                val rootJson = JSONObject()
                    .put("v", 1)
                    .put("host", hostJson)
                    .put("peers", JSONArray())

                val payload = rootJson.toString().toByteArray(Charsets.UTF_8)
                val replyPacket = DatagramPacket(payload, payload.size, packet.address, packet.port)
                try {
                    sock.send(replyPacket)
                } catch (_: IOException) {
                    // Best-effort UDP reply.
                } catch (_: SecurityException) {
                    // Best-effort UDP reply.
                }
            }
        } finally {
            try {
                if (!sock.isClosed) sock.close()
            } catch (_: RuntimeException) {
                // Ignore close error.
            }
        }
    }

    private fun matchesMagic(data: ByteArray, offset: Int): Boolean {
        if (offset < 0 || offset + DISCOVERY_MAGIC_BYTES.size > data.size) return false
        for (i in DISCOVERY_MAGIC_BYTES.indices) {
            if (data[offset + i] != DISCOVERY_MAGIC_BYTES[i]) return false
        }
        return true
    }

    private fun extractIpv4FromInetAddress(addr: InetAddress?): String? =
        when (addr) {
            is Inet4Address -> {
                val b = addr.address
                if (b.size == 4) {
                    "${b[0].toInt() and 0xFF}.${b[1].toInt() and 0xFF}.${b[2].toInt() and 0xFF}.${b[3].toInt() and 0xFF}"
                } else {
                    null
                }
            }

            is Inet6Address -> {
                val b = addr.address
                if (b.size == 16 &&
                    b[0] == 0.toByte() && b[1] == 0.toByte() && b[2] == 0.toByte() && b[3] == 0.toByte() &&
                    b[4] == 0.toByte() && b[5] == 0.toByte() && b[6] == 0.toByte() && b[7] == 0.toByte() &&
                    b[8] == 0.toByte() && b[9] == 0.toByte() &&
                    (b[10].toInt() and 0xFF) == 0xFF && (b[11].toInt() and 0xFF) == 0xFF
                ) {
                    "${b[12].toInt() and 0xFF}.${b[13].toInt() and 0xFF}.${b[14].toInt() and 0xFF}.${b[15].toInt() and 0xFF}"
                } else {
                    null
                }
            }

            else -> null
        }

    private companion object {
        private const val DISCOVERY_UDP_PORT = 47_986
        private const val DISCOVERY_RATE_LIMIT_MS = 50L
        private const val DISCOVERY_IP_CACHE_TTL_MS = 5_000L
        private const val DISCOVERY_BATTERY_CACHE_TTL_MS = 15_000L
        private const val MAX_DISCOVERY_RATE_TRACKED_IPS = 128
        private val DISCOVERY_MAGIC_BYTES: ByteArray = "VLXDISC1".toByteArray(Charsets.US_ASCII)

        private fun readLocalBatteryStatus(context: Context): Pair<Int?, Boolean> {
            val appCtx = context.applicationContext ?: context
            var pct: Int? = null
            var charging = false
            try {
                val intent = appCtx.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
                if (intent != null) {
                    val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
                    val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
                    if (level >= 0 && scale > 0) {
                        pct = ((level * 100) / scale).coerceIn(0, 100)
                    }
                    val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
                    val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
                    charging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
                        status == BatteryManager.BATTERY_STATUS_FULL ||
                        plugged != 0
                }
            } catch (_: RuntimeException) {
                // Best-effort battery read.
            }
            if (pct == null) {
                try {
                    val bm = appCtx.getSystemService(BatteryManager::class.java)
                    if (bm != null) {
                        val cap = bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
                        if (cap in 0..100) {
                            pct = cap
                        }
                        if (!charging && bm.isCharging) {
                            charging = true
                        }
                    }
                } catch (_: RuntimeException) {
                    // Best-effort BatteryManager fallback.
                }
            }
            return pct to charging
        }

        private fun isAllowedDiscoverySourceIpv4(ip: String): Boolean {
            val parts = ip.split('.')
            if (parts.size != 4) return false
            val b0 = parts[0].toIntOrNull() ?: return false
            val b1 = parts[1].toIntOrNull() ?: return false
            return b0 == 127 ||
                b0 == 10 ||
                (b0 == 172 && b1 in 16..31) ||
                (b0 == 192 && b1 == 168) ||
                (b0 == 100 && b1 in 64..127)
        }

        private fun isPrivateLanIpv4(ip: String): Boolean {
            val parts = ip.split('.')
            if (parts.size != 4) return false
            val b0 = parts[0].toIntOrNull() ?: return false
            val b1 = parts[1].toIntOrNull() ?: return false
            return b0 == 10 || (b0 == 172 && b1 in 16..31) || (b0 == 192 && b1 == 168)
        }

        private fun isTailscaleCgnatIpv4(ip: String): Boolean {
            val parts = ip.split('.')
            if (parts.size != 4) return false
            val b0 = parts[0].toIntOrNull() ?: return false
            val b1 = parts[1].toIntOrNull() ?: return false
            return b0 == 100 && b1 in 64..127
        }
    }
}

/**
 * Always-ready foreground Friend Inbox & Presence manager for Android.
 *
 * Whenever the Velox Android app is open (either on `ConnectScreen` or actively streaming a PC
 * in `StreamScreen`), this manager runs:
 * - UDP `:47986` (`VLXDISC1`) responder advertising this phone's live `Username#12345` tag.
 * - Fail-closed QUIC `:47984` [VeloxFriendInboxHandle] accepting encrypted TLS 1.3
 *   `ControlMessage::FriendRequest` handshakes while unconditionally rejecting all streaming
 *   sessions.
 *
 * When the user starts `Share Phone` ([VeloxScreenHostService]), this manager synchronously
 * releases both ports before `VeloxPhoneHostHandle` binds, and automatically resumes when
 * `Share Phone` stops (if Velox is still open in foreground). When Velox is backgrounded/closed,
 * both sockets are closed immediately (zero background battery drain, strict opt-in hosting).
 */
object AndroidFriendInbox {

    private class PendingDecisionSlot(
        val requestId: Long,
        val latch: CountDownLatch = CountDownLatch(1),
        @Volatile var accepted: Boolean = false,
        @Volatile var access: String = "ask_approval",
    )

    private const val DEFAULT_PORT_FALLBACK = 47_984
    private const val FRIEND_REQUEST_WAIT_SECONDS = 45L
    private const val SUSPEND_WAIT_MS = 1_500L
    private const val RETRY_BIND_DELAY_MS = 160L
    private const val CONFIG_CHANGE_GRACE_MS = 500L
    private const val WOL_FRESHNESS_WINDOW_SEC = 60L
    private const val RECENT_WOL_TTL_MS = 120_000L
    private const val RECENT_WOL_CAP = 128

    @Volatile
    private var appContext: Context? = null

    private val recentWolLock = Any()
    private val recentWolIds = LinkedHashMap<String, Long>()

    private val controlExecutor = Executors.newSingleThreadScheduledExecutor { runnable ->
        Thread(runnable, "velox-friend-inbox-ctrl").apply { isDaemon = true }
    }

    private val startedActivities = AtomicInteger(0)
    private val suspendedByScreenHost = AtomicBoolean(false)
    private val inboxGeneration = AtomicLong(0L)

    // Accessed exclusively on `controlExecutor`.
    private var activeInboxGeneration: Long = 0L
    private var inboxHandle: VeloxFriendInboxHandle? = null
    private var discoveryResponder: VeloxUdpDiscoveryResponder? = null
    private var pendingDeferredStop: ScheduledFuture<*>? = null

    private fun isAppInForeground(): Boolean = startedActivities.get() > 0

    private fun cancelDeferredStopOnControlThread() {
        pendingDeferredStop?.cancel(false)
        pendingDeferredStop = null
    }

    private val friendRequestLock = Any()
    private val friendRequestSeq = AtomicLong(0L)
    private var activePendingSlot: PendingDecisionSlot? = null

    private val _pendingFriendRequest = MutableStateFlow<PendingIncomingFriendRequest?>(null)
    val pendingFriendRequest: StateFlow<PendingIncomingFriendRequest?> = _pendingFriendRequest.asStateFlow()

    private val _friendsUpdatedVersion = MutableStateFlow(0L)
    val friendsUpdatedVersion: StateFlow<Long> = _friendsUpdatedVersion.asStateFlow()

    private val _lastAcceptedFriendBanner = MutableStateFlow<String?>(null)
    val lastAcceptedFriendBanner: StateFlow<String?> = _lastAcceptedFriendBanner.asStateFlow()

    fun consumeAcceptedFriendBanner() {
        _lastAcceptedFriendBanner.value = null
    }

    fun onAppForegrounded(context: Context) {
        val appCtx = context.applicationContext ?: context
        appContext = appCtx
        startedActivities.incrementAndGet()
        controlExecutor.execute {
            cancelDeferredStopOnControlThread()
            if (isAppInForeground() && !suspendedByScreenHost.get()) {
                startListenersOnControlThread(appCtx)
            }
        }
    }

    fun onAppBackgrounded(isConfigChange: Boolean = false) {
        val remaining = startedActivities.updateAndGet { cur -> (cur - 1).coerceAtLeast(0) }
        if (remaining == 0) {
            controlExecutor.execute {
                cancelDeferredStopOnControlThread()
                if (!isAppInForeground()) {
                    if (isConfigChange) {
                        pendingDeferredStop = controlExecutor.schedule(
                            {
                                pendingDeferredStop = null
                                if (!isAppInForeground()) {
                                    stopListenersOnControlThread(
                                        cancelPrompt = !suspendedByScreenHost.get(),
                                    )
                                }
                            },
                            CONFIG_CHANGE_GRACE_MS,
                            TimeUnit.MILLISECONDS,
                        )
                    } else {
                        stopListenersOnControlThread(cancelPrompt = !suspendedByScreenHost.get())
                    }
                }
            }
        }
    }

    /**
     * Synchronously stops the inbox QUIC (`:47984`) and UDP discovery (`:47986`) sockets so
     * [VeloxScreenHostService] can immediately bind the exact same ports with zero `EADDRINUSE`.
     */
    fun suspendForScreenHost() {
        suspendedByScreenHost.set(true)
        inboxGeneration.incrementAndGet()
        cancelPendingFriendRequest()
        val future = controlExecutor.submit {
            stopListenersOnControlThread(cancelPrompt = true)
        }
        try {
            future.get(SUSPEND_WAIT_MS, TimeUnit.MILLISECONDS)
        } catch (_: TimeoutException) {
            // Best-effort bounded wait.
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        } catch (_: ExecutionException) {
            // Ignore control task exception.
        } catch (_: RuntimeException) {
            // Ignore control task error.
        }
    }

    /**
     * Resumes the foreground friend inbox after [VeloxScreenHostService] has released its ports.
     */
    fun resumeAfterScreenHost(context: Context) {
        val appCtx = context.applicationContext ?: context
        appContext = appCtx
        suspendedByScreenHost.set(false)
        controlExecutor.execute {
            if (isAppInForeground() && !suspendedByScreenHost.get()) {
                startListenersOnControlThread(appCtx)
            }
        }
    }

    fun respondToFriendRequest(
        requestId: Long,
        accepted: Boolean,
        access: String = "ask_approval",
    ) {
        synchronized(friendRequestLock) {
            val slot = activePendingSlot
            if (slot != null && slot.requestId == requestId) {
                slot.accepted = accepted
                slot.access = access
                slot.latch.countDown()
            }
            if (_pendingFriendRequest.value?.requestId == requestId) {
                _pendingFriendRequest.value = null
            }
        }
    }

    fun cancelPendingFriendRequest() {
        synchronized(friendRequestLock) {
            val slot = activePendingSlot
            if (slot != null) {
                slot.accepted = false
                slot.latch.countDown()
                activePendingSlot = null
            }
            _pendingFriendRequest.value = null
        }
    }

    internal suspend fun dispatchWolRequestsIfReady(
        myVeloxId: String,
        wolRequests: List<CloudRawWolItem>,
        context: Context? = null,
    ): Int {
        if (wolRequests.isEmpty()) return 0
        val ctx = (context ?: appContext)?.applicationContext ?: return 0
        appContext = ctx
        return handleIncomingCloudWolRequests(ctx, myVeloxId, wolRequests)
    }

    /**
     * Authenticates, anti-replay checks (`recentWolIds`, cap 128, ±60s freshness), decrypts via
     * authorized inbound friend grants ONLY, and broadcasts local LAN Wake-on-LAN Magic Packets
     * on [Dispatchers.IO]. Never throws or crashes inbox polling.
     */
    suspend fun handleIncomingCloudWolRequests(
        context: Context,
        myVeloxId: String,
        wolRequests: List<CloudRawWolItem>,
    ): Int = withContext(Dispatchers.IO) {
        if (wolRequests.isEmpty()) return@withContext 0
        val appCtx = context.applicationContext ?: context
        appContext = appCtx
        val cleanMyId = myVeloxId.trim().uppercase(Locale.US)
        if (cleanMyId.isEmpty()) return@withContext 0

        val inboundGrants = VeloxPrefs.getInboundFriendSecrets(appCtx)
        if (inboundGrants.isEmpty()) return@withContext 0

        val localLanHint = try {
            NetworkAddressProbe.discoverLocalIpv4Addresses().firstOrNull { isPrivateLanIpv4(it) }
        } catch (_: RuntimeException) {
            null
        }

        var sentCount = 0
        val nowSec = System.currentTimeMillis() / 1_000L

        for (wol in wolRequests) {
            val cleanWolId = wol.wolId.trim()
            val cleanFromId = wol.fromVeloxId.trim().uppercase(Locale.US)
            val cleanEnc = wol.encryptedPayload.trim()
            if (cleanWolId.isEmpty() ||
                cleanFromId.isEmpty() ||
                cleanFromId == cleanMyId ||
                cleanEnc.isEmpty()
            ) {
                continue
            }
            if (wol.createdAt <= 0L || abs(nowSec - wol.createdAt) > WOL_FRESHNESS_WINDOW_SEC) {
                continue
            }

            val wolKey = cleanWolId.lowercase(Locale.US)
            val alreadySeen = synchronized(recentWolLock) {
                val nowElapsed = SystemClock.elapsedRealtime()
                val iter = recentWolIds.entries.iterator()
                while (iter.hasNext()) {
                    if (nowElapsed - iter.next().value > RECENT_WOL_TTL_MS) {
                        iter.remove()
                    }
                }
                recentWolIds.containsKey(wolKey)
            }
            if (alreadySeen) continue

            val invId = "INV-" + cleanFromId.removePrefix("VLX-")
            val candidateSecrets = ArrayList<String>(32)
            val seenSecrets = HashSet<String>()
            fun addCandidateSecret(rawSecret: String) {
                if (candidateSecrets.size >= 32) return
                val cleanSecret = rawSecret.trim()
                if (cleanSecret.isNotEmpty() && seenSecrets.add(cleanSecret)) {
                    candidateSecrets.add(cleanSecret)
                }
            }
            for (grant in inboundGrants) {
                val grantId = grant.veloxId.trim()
                if (grantId.equals(cleanFromId, ignoreCase = true) ||
                    grantId.equals(invId, ignoreCase = true)
                ) {
                    addCandidateSecret(grant.secret)
                }
            }
            // Fallback across remaining inbound grants (legacy INV-* grants), capped at 32.
            for (grant in inboundGrants) {
                if (candidateSecrets.size >= 32) break
                addCandidateSecret(grant.secret)
            }
            if (candidateSecrets.isEmpty()) continue

            var targetMac: String? = null
            for (secret in candidateSecrets) {
                val decrypted = try {
                    decryptWolRelayPayloadFfi(
                        sharedSecret = secret,
                        fromId = cleanFromId,
                        bridgeId = cleanMyId,
                        wolId = cleanWolId,
                        encryptedB64 = cleanEnc,
                    ).trim().takeIf { it.isNotEmpty() }
                } catch (_: FfiException) {
                    null
                } catch (_: LinkageError) {
                    return@withContext sentCount
                } catch (_: RuntimeException) {
                    null
                }
                if (decrypted != null) {
                    targetMac = decrypted
                    break
                }
            }
            val validatedMac = targetMac ?: continue

            val acceptedForProcessing = synchronized(recentWolLock) {
                val nowElapsed = SystemClock.elapsedRealtime()
                val iter = recentWolIds.entries.iterator()
                while (iter.hasNext()) {
                    if (nowElapsed - iter.next().value > RECENT_WOL_TTL_MS) {
                        iter.remove()
                    }
                }
                if (recentWolIds.containsKey(wolKey)) {
                    false
                } else {
                    while (recentWolIds.size >= RECENT_WOL_CAP) {
                        val oldestKey = recentWolIds.keys.firstOrNull() ?: break
                        recentWolIds.remove(oldestKey)
                    }
                    recentWolIds[wolKey] = nowElapsed
                    true
                }
            }
            if (!acceptedForProcessing) continue

            val lanResult = try {
                LanWolSender.sendMagicPacket(appCtx, validatedMac, localLanHint)
            } catch (_: RuntimeException) {
                LanWolResult(sentCount = 0, hadWifiOrLanNetwork = false, error = null)
            }
            if (lanResult.sent) {
                sentCount += 1
            }
        }
        sentCount
    }

    internal fun isSelfIncomingFriendRequest(
        hostCertSha256: String,
        hostVeloxId: String?,
        fromCertSha256: String?,
        fromVeloxId: String?,
    ): Boolean {
        val cleanHostCert = hostCertSha256.trim()
        val cleanFromCert = fromCertSha256?.trim().orEmpty()
        if (cleanHostCert.isNotEmpty() &&
            cleanFromCert.isNotEmpty() &&
            cleanFromCert.equals(cleanHostCert, ignoreCase = true)
        ) {
            return true
        }
        val cleanHostVid = hostVeloxId?.trim().orEmpty()
        val cleanFromVid = fromVeloxId?.trim().orEmpty()
        return cleanHostVid.isNotEmpty() &&
            cleanFromVid.isNotEmpty() &&
            cleanFromVid.equals(cleanHostVid, ignoreCase = true)
    }

    /**
     * Unified, security-hardened handler for encrypted incoming TLS 1.3 friend requests shared by
     * both [AndroidFriendInbox] (app foreground) and [VeloxScreenHostService] (Share Phone).
     */
    internal fun handleIncomingFriendRequest(
        context: Context,
        hostCertSha256: String,
        req: FfiIncomingFriendRequest,
        isStillActive: () -> Boolean,
        onFriendSaved: (() -> Unit)? = null,
        showNotification: ((PendingIncomingFriendRequest) -> Unit)? = null,
        cancelNotification: (() -> Unit)? = null,
    ): FfiFriendRequestDecision {
        val appCtx = context.applicationContext ?: context
        appContext = appCtx
        I18n.init(appCtx)
        fun reject(reason: String) = FfiFriendRequestDecision(
            accepted = false,
            access = "",
            hostTag = "",
            hostVeloxId = "",
            hostName = "",
            hostOs = "",
            grantedSecret = "",
            rejectReason = reason,
        )

        if (!isStillActive()) {
            return reject(tr("Velox non pronto sul telefono."))
        }
        val hostCert = hostCertSha256.trim()
        if (hostCert.length != 64) {
            return reject(tr("Certificato telefono non disponibile."))
        }
        if (isSelfIncomingFriendRequest(
                hostCertSha256 = hostCert,
                hostVeloxId = null,
                fromCertSha256 = req.fromCertSha256,
                fromVeloxId = req.fromVeloxId,
            )
        ) {
            return reject(tr("Non puoi collegarti a questo stesso dispositivo."))
        }
        val hostVeloxId = try {
            deriveVeloxId(hostCert).trim()
        } catch (_: LinkageError) {
            return reject(tr("Core nativo non disponibile."))
        } catch (_: RuntimeException) {
            return reject(tr("Velox ID telefono non disponibile."))
        }
        if (isSelfIncomingFriendRequest(
                hostCertSha256 = hostCert,
                hostVeloxId = hostVeloxId,
                fromCertSha256 = req.fromCertSha256,
                fromVeloxId = req.fromVeloxId,
            )
        ) {
            return reject(tr("Non puoi collegarti a questo stesso dispositivo."))
        }

        val requestId = friendRequestSeq.incrementAndGet()
        val slot = PendingDecisionSlot(requestId = requestId)
        val safeTag = VeloxPrefs.sanitizeDisplayText(req.fromTag, 32) ?: req.fromVeloxId
        val safeName = VeloxPrefs.sanitizeDisplayText(req.fromName, 64) ?: safeTag
        val safeOs = VeloxPrefs.sanitizeDisplayText(req.fromOs, 24) ?: "windows"
        val safeRemote = VeloxPrefs.sanitizeDisplayText(req.remoteAddr, 64) ?: ""
        val safeCode = VeloxPrefs.sanitizeDisplayText(req.securityCode, 32) ?: ""
        val pendingInfo = PendingIncomingFriendRequest(
            requestId = requestId,
            fromTag = safeTag,
            fromVeloxId = req.fromVeloxId,
            fromName = safeName,
            fromOs = safeOs,
            remoteAddr = safeRemote,
            securityCode = safeCode,
        )

        synchronized(friendRequestLock) {
            if (activePendingSlot != null) {
                return reject(tr("Un'altra richiesta di amicizia è già in attesa."))
            }
            activePendingSlot = slot
            _pendingFriendRequest.value = pendingInfo
        }

        return try {
            showNotification?.invoke(pendingInfo)

            val responded = try {
                slot.latch.await(FRIEND_REQUEST_WAIT_SECONDS, TimeUnit.SECONDS)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                false
            }

            if (!isStillActive()) {
                return reject(tr("Velox chiuso sul telefono."))
            }
            if (!responded) {
                return reject(tr("Richiesta scaduta sul telefono."))
            }
            if (!slot.accepted) {
                return reject(tr("Richiesta rifiutata."))
            }

            val hostName = VeloxPrefs.getDeviceName(appCtx)
            val hostTag = VeloxPrefs.getOrCreateUserTag(appCtx, hostCert, hostName)

            // Security [B1]: ALWAYS mint a unique per-friend 80-bit secret; NEVER leak personalKey/PIN.
            val uniqueSecret = try {
                generateFriendSecretFfi()
            } catch (_: FfiException) {
                return reject(tr("Impossibile generare la chiave amico."))
            } catch (_: LinkageError) {
                return reject(tr("Core nativo non disponibile."))
            } catch (_: RuntimeException) {
                return reject(tr("Impossibile generare la chiave amico."))
            }
            val chosenAccess = when (slot.access) {
                "unattended", "view_only", "ask_approval" -> slot.access
                else -> "ask_approval"
            }

            val remoteIp = extractRemoteIpHost(req.remoteAddr)
            val fallbackLanIp = remoteIp?.takeIf { isPrivateLanIpv4(it) }
            val fallbackTsIp = remoteIp?.takeIf { isTailscaleCgnatIpv4(it) }
            val savedSender = SavedFriend(
                veloxId = req.fromVeloxId,
                name = safeName,
                certSha256 = req.fromCertSha256,
                friendSecret = req.proposedSecret,
                access = "ask_approval",
                os = safeOs,
                port = req.fromPort.toInt().takeIf { it in 1..65_535 } ?: DEFAULT_PORT_FALLBACK,
                lanIp = req.fromLanIp?.trim()?.takeIf { it.isNotEmpty() } ?: fallbackLanIp,
                publicEndpoint = null,
                tailscaleIp = req.fromTailscaleIp?.trim()?.takeIf { it.isNotEmpty() } ?: fallbackTsIp,
                signalingServer = VeloxPrefs.getSignalingServer(appCtx).takeIf { it.isNotBlank() },
                userTag = safeTag,
            )
            VeloxPrefs.upsertSavedFriend(appCtx, savedSender)
            VeloxPrefs.saveInboundFriendSecret(
                appCtx,
                InboundFriendSecret(
                    veloxId = req.fromVeloxId,
                    userTag = safeTag,
                    name = safeName,
                    secret = uniqueSecret,
                    access = chosenAccess,
                ),
            )
            onFriendSaved?.invoke()
            _lastAcceptedFriendBanner.value = trf("✓ %s aggiunto ai tuoi dispositivi", safeName)
            _friendsUpdatedVersion.value = _friendsUpdatedVersion.value + 1L

            FfiFriendRequestDecision(
                accepted = true,
                access = chosenAccess,
                hostTag = hostTag,
                hostVeloxId = hostVeloxId,
                hostName = hostName,
                hostOs = "android",
                grantedSecret = uniqueSecret,
                rejectReason = "",
            )
        } catch (_: LinkageError) {
            reject(tr("Core nativo non disponibile."))
        } catch (_: RuntimeException) {
            reject(tr("Errore interno durante la richiesta."))
        } finally {
            synchronized(friendRequestLock) {
                if (activePendingSlot === slot) {
                    activePendingSlot = null
                }
                if (_pendingFriendRequest.value?.requestId == requestId) {
                    _pendingFriendRequest.value = null
                }
            }
            cancelNotification?.invoke()
        }
    }

    private fun startListenersOnControlThread(appCtx: Context) {
        if (!isAppInForeground() || suspendedByScreenHost.get()) return
        if (inboxHandle != null && discoveryResponder != null) return

        // Ensure real persistent ECDSA P-256 identity & Username#12345 exist before advertising.
        val ensuredCert = VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx).orEmpty()
        val identityDir = File(appCtx.filesDir, VeloxPrefs.PHONE_HOST_IDENTITY_DIR_NAME)
            .apply { mkdirs() }
            .absolutePath
        val bindPort = try {
            defaultPort()
        } catch (_: LinkageError) {
            DEFAULT_PORT_FALLBACK.toUShort()
        } catch (_: RuntimeException) {
            DEFAULT_PORT_FALLBACK.toUShort()
        }

        val hostName = VeloxPrefs.getDeviceName(appCtx)

        // Only advance `inboxGeneration` when creating a fresh QUIC handle so retrying UDP
        // `:47986` discovery never invalidates an already-live QUIC inbox callback.
        val generation = if (inboxHandle == null) {
            inboxGeneration.incrementAndGet().also { activeInboxGeneration = it }
        } else {
            activeInboxGeneration
        }

        if (inboxHandle == null) {
            val certRef = AtomicReference(ensuredCert)
            val cb = object : PhoneFriendRequestCallback {
                override fun onFriendRequest(req: FfiIncomingFriendRequest): FfiFriendRequestDecision {
                    return handleIncomingFriendRequest(
                        context = appCtx,
                        hostCertSha256 = certRef.get(),
                        req = req,
                        isStillActive = {
                            isAppInForeground() &&
                                !suspendedByScreenHost.get() &&
                                inboxGeneration.get() == generation
                        },
                    )
                }
            }

            var started = tryStartInboxHandle(bindPort, identityDir, cb)
            if (started == null && isAppInForeground() && !suspendedByScreenHost.get()) {
                // Brief retry if VeloxScreenHostService just released UDP :47984 milliseconds ago.
                try {
                    Thread.sleep(RETRY_BIND_DELAY_MS)
                } catch (_: InterruptedException) {
                    Thread.currentThread().interrupt()
                    return
                }
                if (isAppInForeground() && !suspendedByScreenHost.get()) {
                    started = tryStartInboxHandle(bindPort, identityDir, cb)
                }
            }
            if (started == null) {
                return
            }
            val startedCert = try {
                started.certSha256().trim()
            } catch (_: RuntimeException) {
                ""
            }
            if (startedCert.length == 64) {
                certRef.set(startedCert)
            }
            if (!isAppInForeground() || suspendedByScreenHost.get() || inboxGeneration.get() != generation) {
                closeInboxHandleSafely(started)
                return
            }
            inboxHandle = started
        }

        val handle = inboxHandle ?: return
        val certSha = try {
            handle.certSha256().trim()
        } catch (_: RuntimeException) {
            ""
        }
        val port = try {
            handle.localPort().toInt()
        } catch (_: RuntimeException) {
            bindPort.toInt()
        }

        if (certSha.length == 64) {
            VeloxPrefs.savePhoneHostCertSha256(appCtx, certSha)
            VeloxPrefs.getOrCreateUserTag(appCtx, certSha, hostName)
            val hostVeloxId = try {
                deriveVeloxId(certSha)
            } catch (_: LinkageError) {
                ""
            } catch (_: RuntimeException) {
                ""
            }
            if (hostVeloxId.isNotEmpty() && discoveryResponder == null) {
                val responder = VeloxUdpDiscoveryResponder(
                    context = appCtx,
                    hostPort = port,
                    hostVeloxId = hostVeloxId,
                    hostName = hostName,
                    certSha256 = certSha,
                    isStillActive = {
                        isAppInForeground() &&
                            !suspendedByScreenHost.get() &&
                            inboxGeneration.get() == generation
                    },
                )
                var bound = responder.start()
                if (!bound && isAppInForeground() && !suspendedByScreenHost.get()) {
                    try {
                        Thread.sleep(RETRY_BIND_DELAY_MS)
                    } catch (_: InterruptedException) {
                        Thread.currentThread().interrupt()
                        return
                    }
                    if (isAppInForeground() && !suspendedByScreenHost.get() && inboxGeneration.get() == generation) {
                        bound = responder.start()
                    }
                }
                if (bound) {
                    discoveryResponder = responder
                }
            }
        }
    }

    private fun stopListenersOnControlThread(cancelPrompt: Boolean) {
        cancelDeferredStopOnControlThread()
        inboxGeneration.incrementAndGet()
        activeInboxGeneration = 0L
        if (cancelPrompt) {
            cancelPendingFriendRequest()
        }
        val resp = discoveryResponder
        discoveryResponder = null
        resp?.stop()

        val handle = inboxHandle
        inboxHandle = null
        if (handle != null) {
            closeInboxHandleSafely(handle)
        }
    }

    private fun tryStartInboxHandle(
        bindPort: UShort,
        identityDir: String,
        callback: PhoneFriendRequestCallback,
    ): VeloxFriendInboxHandle? = try {
        VeloxFriendInboxHandle.start(
            bindPort = bindPort,
            identityDir = identityDir,
            callback = callback,
        )
    } catch (_: FfiException) {
        null
    } catch (_: LinkageError) {
        null
    } catch (_: RuntimeException) {
        null
    }

    private fun closeInboxHandleSafely(handle: VeloxFriendInboxHandle) {
        try {
            handle.stop()
        } catch (_: IllegalStateException) {
            // Already stopped.
        } catch (_: RuntimeException) {
            // Ignore teardown errors.
        }
        try {
            handle.close()
        } catch (_: IllegalStateException) {
            // Already closed.
        } catch (_: RuntimeException) {
            // Ignore teardown errors.
        }
    }

    private fun extractRemoteIpHost(remoteAddr: String): String? {
        val trimmed = remoteAddr.trim()
        if (trimmed.isEmpty()) return null
        if (trimmed.startsWith('[')) {
            val close = trimmed.indexOf(']')
            return if (close > 1) trimmed.substring(1, close).trim().takeIf { it.isNotEmpty() } else null
        }
        val colonIdx = trimmed.lastIndexOf(':')
        return if (colonIdx > 0 && trimmed.indexOf(':') == colonIdx) {
            trimmed.substring(0, colonIdx).trim().takeIf { it.isNotEmpty() }
        } else {
            trimmed
        }
    }

    private fun parseIpv4Octets(ip: String): IntArray? {
        val parts = ip.split('.')
        if (parts.size != 4) return null
        val out = IntArray(4)
        for (i in 0 until 4) {
            val v = parts[i].toIntOrNull() ?: return null
            if (v !in 0..255) return null
            out[i] = v
        }
        return out
    }

    private fun isPrivateLanIpv4(ip: String): Boolean {
        val o = parseIpv4Octets(ip) ?: return false
        return o[0] == 10 || (o[0] == 172 && o[1] in 16..31) || (o[0] == 192 && o[1] == 168)
    }

    private fun isTailscaleCgnatIpv4(ip: String): Boolean {
        val o = parseIpv4Octets(ip) ?: return false
        return o[0] == 100 && o[1] in 64..127
    }
}
