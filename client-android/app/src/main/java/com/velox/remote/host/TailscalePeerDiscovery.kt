package com.velox.remote.host

import android.content.Context
import android.util.Base64
import com.velox.remote.bridge.DiscoveredPeer
import com.velox.remote.bridge.VeloxPrefs
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.isActive
import kotlinx.coroutines.job
import kotlinx.coroutines.withContext
import org.json.JSONException
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.HttpURLConnection
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.net.NetworkInterface
import java.net.SocketException
import java.net.SocketTimeoutException
import java.net.URL
import java.time.OffsetDateTime
import java.time.format.DateTimeParseException
import java.util.Locale

/**
 * Fault-tolerant multi-source discovery for Velox peers across Wi-Fi LAN and Tailscale VPN:
 * - Source A: Velox UDP discovery (`:47986`, magic `VLXDISC1`) via LAN broadcast + unicast seed/cached probes
 *   (including Round 2 unicast probes for newly learned Tailscale peers).
 * - Source B: Optional Tailscale REST API (`https://api.tailscale.com/api/v2/tailnet/-/devices`) when an API key is set.
 * - Source C: Merge with cached peers so offline devices remain visible without duplicates.
 */
object TailscalePeerDiscovery {
    private const val DISCOVERY_PORT = 47986
    private const val DEFAULT_VELOX_PORT = 47984
    private const val DISCOVERY_MAGIC = "VLXDISC1"
    private const val MAX_PACKET_BYTES = 2048
    private const val MAX_PACKETS_PER_ROUND = 32
    private const val ROUND1_SO_TIMEOUT_MS = 350
    private const val ROUND1_WINDOW_MS = 750L
    private const val ROUND2_SO_TIMEOUT_MS = 250
    private const val ROUND2_WINDOW_MS = 400L
    private const val MAX_ROUND1_UNICAST_TARGETS = 48
    private const val MAX_ROUND2_UNICAST_TARGETS = 16
    private const val MAX_PARSED_PEERS_PER_PACKET = 128
    private const val MAX_API_DEVICES = 256
    private const val MAX_API_RESPONSE_BYTES = 512 * 1024
    private const val API_TIMEOUT_MS = 4_000
    private const val ONLINE_RECENCY_MS = 5 * 60_000L
    private const val CLOCK_SKEW_TOLERANCE_MS = 60_000L
    private const val MAX_RETURNED_PEERS = 32
    private const val TAILSCALE_DEVICES_URL = "https://api.tailscale.com/api/v2/tailnet/-/devices"

    private val MAGIC_BYTES: ByteArray = DISCOVERY_MAGIC.toByteArray(Charsets.US_ASCII)

    private data class UdpRoundResult(
        val confirmedHosts: List<DiscoveredPeer>,
        val announcedPeers: List<DiscoveredPeer>,
    )

    private class PeerSlot(
        var name: String,
        var ip: String,
        var lanIp: String?,
        var os: String,
        var port: Int,
        var online: Boolean,
        var veloxActive: Boolean,
        var userTag: String?,
        var authority: Int, // 3 = confirmed Velox UDP host, 2 = API / UDP peer list, 1 = cached
    )

    suspend fun findPeerByUserTag(
        context: Context,
        targetTag: String,
        cachedPeers: List<DiscoveredPeer>,
    ): DiscoveredPeer? {
        val cleanTarget = VeloxPrefs.sanitizeUserTag(targetTag)
            ?: targetTag.trim().takeIf { it.isNotEmpty() }
            ?: return null

        fun pickBestMatch(pool: List<DiscoveredPeer>): DiscoveredPeer? =
            pool.asSequence()
                .filter { it.userTag?.equals(cleanTarget, ignoreCase = true) == true && it.ip.isNotBlank() }
                .sortedWith(
                    compareByDescending<DiscoveredPeer> { it.veloxActive }
                        .thenByDescending { it.online },
                )
                .firstOrNull()

        pickBestMatch(cachedPeers)?.let { return it }

        val appCtx = context.applicationContext ?: context
        val discovered = withContext(Dispatchers.IO) {
            val selfIps = NetworkAddressProbe.discoverLocalIpv4Addresses().toSet()
            val savedPeers = VeloxPrefs.getSavedPeers(appCtx)
            val savedFriends = VeloxPrefs.getSavedFriends(appCtx)
            val lastHost = VeloxPrefs.getLastHost(appCtx)?.host
            val tsKey = VeloxPrefs.getTailscaleApiKey(appCtx)

            val seeds = buildSet {
                lastHost?.let { add(it) }
                savedFriends.forEach { friend ->
                    friend.tailscaleIp?.let { add(it) }
                    friend.lanIp?.let { add(it) }
                }
                savedPeers.forEach { peer ->
                    add(peer.ip)
                    peer.lanIp?.let { add(it) }
                }
            }
            discoverPeers(
                selfIps = selfIps,
                seedIps = seeds,
                cachedPeers = (cachedPeers + savedPeers).distinctBy { it.ip.lowercase(Locale.US) },
                tailscaleApiKey = tsKey,
            )
        }
        if (discovered.isNotEmpty()) {
            withContext(Dispatchers.IO) {
                VeloxPrefs.savePeers(appCtx, discovered)
            }
        }
        return pickBestMatch(discovered)
    }

    suspend fun discoverPeers(
        selfIps: Set<String>,
        seedIps: Set<String>,
        cachedPeers: List<DiscoveredPeer>,
        tailscaleApiKey: String?,
    ): List<DiscoveredPeer> = withContext(Dispatchers.IO) {
        val cleanSelfIps = selfIps.mapNotNull { normalizeIpv4(it) }.toSet()
        val phoneHasTailscale = cleanSelfIps.any { isTailscaleCgnatIpv4(it) }
        val normalizedApiKey = VeloxPrefs.normalizeTailscaleApiKey(tailscaleApiKey)

        val round1UnicastTargets = LinkedHashSet<String>()
        fun addUnicastCandidate(raw: String?, allowTailscale: Boolean) {
            if (round1UnicastTargets.size >= MAX_ROUND1_UNICAST_TARGETS) return
            val ip = normalizeIpv4(raw) ?: return
            if (ip in cleanSelfIps || !isAllowedDiscoveryIpv4(ip)) return
            if (!allowTailscale && isTailscaleCgnatIpv4(ip)) return
            round1UnicastTargets.add(ip)
        }

        // Seed IPs explicitly entered/used by the user may still be probed on Tailscale even if
        // an OEM hides tun0 from NetworkInterface; cached peer lists skip CGNAT when Tailscale is off.
        seedIps.forEach { addUnicastCandidate(it, allowTailscale = true) }
        cachedPeers.forEach { peer ->
            addUnicastCandidate(peer.ip, allowTailscale = phoneHasTailscale)
            addUnicastCandidate(peer.lanIp, allowTailscale = phoneHasTailscale)
        }

        val probedIps = HashSet<String>(round1UnicastTargets)

        val (round1Result, apiPeers) = coroutineScope {
            val apiDeferred = if (normalizedApiKey != null) {
                async { fetchTailscaleApiDevices(normalizedApiKey, cleanSelfIps) }
            } else {
                null
            }
            val r1 = runUdpProbeRound(
                unicastTargets = round1UnicastTargets,
                includeBroadcast = true,
                selfIps = cleanSelfIps,
                phoneHasTailscale = phoneHasTailscale,
                soTimeoutMs = ROUND1_SO_TIMEOUT_MS,
                windowMs = ROUND1_WINDOW_MS,
            )
            val api = apiDeferred?.await().orEmpty()
            r1 to api
        }

        currentCoroutineContext().ensureActive()

        // Round 2: probe any newly discovered peer IPs (from UDP peers list or Tailscale API)
        // that were not already probed in Round 1 and not already confirmed Velox-active.
        val confirmedIps = HashSet<String>()
        var sawTailscaleReply = phoneHasTailscale
        round1Result.confirmedHosts.forEach { host ->
            confirmedIps.add(host.ip)
            if (isTailscaleCgnatIpv4(host.ip)) sawTailscaleReply = true
            host.lanIp?.let { confirmedIps.add(it) }
        }

        val round2Candidates = LinkedHashSet<String>()
        val candidatePool = (round1Result.announcedPeers + apiPeers)
            .sortedByDescending { it.online }

        for (peer in candidatePool) {
            if (round2Candidates.size >= MAX_ROUND2_UNICAST_TARGETS) break
            val ip = normalizeIpv4(peer.ip) ?: continue
            if (ip in cleanSelfIps || ip in probedIps || ip in confirmedIps) continue
            if (!isAllowedDiscoveryIpv4(ip)) continue
            if (!sawTailscaleReply && isTailscaleCgnatIpv4(ip)) continue
            round2Candidates.add(ip)
        }

        val round2Result = if (round2Candidates.isNotEmpty() && currentCoroutineContext().isActive) {
            runUdpProbeRound(
                unicastTargets = round2Candidates,
                includeBroadcast = false,
                selfIps = cleanSelfIps,
                phoneHasTailscale = phoneHasTailscale,
                soTimeoutMs = ROUND2_SO_TIMEOUT_MS,
                windowMs = ROUND2_WINDOW_MS,
            )
        } else {
            UdpRoundResult(emptyList(), emptyList())
        }

        mergePeers(
            confirmedHosts = round1Result.confirmedHosts + round2Result.confirmedHosts,
            announcedPeers = round1Result.announcedPeers + round2Result.announcedPeers + apiPeers,
            cachedPeers = cachedPeers,
            selfIps = cleanSelfIps,
        )
    }

    private suspend fun runUdpProbeRound(
        unicastTargets: Set<String>,
        includeBroadcast: Boolean,
        selfIps: Set<String>,
        phoneHasTailscale: Boolean,
        soTimeoutMs: Int,
        windowMs: Long,
    ): UdpRoundResult {
        val broadcastTargets = if (includeBroadcast) collectBroadcastTargets(selfIps) else emptySet()
        if (broadcastTargets.isEmpty() && unicastTargets.isEmpty()) {
            return UdpRoundResult(emptyList(), emptyList())
        }

        val confirmedHosts = ArrayList<DiscoveredPeer>()
        val announcedPeers = ArrayList<DiscoveredPeer>()

        val socket = try {
            DatagramSocket().apply {
                soTimeout = soTimeoutMs
                broadcast = includeBroadcast
            }
        } catch (_: SocketException) {
            return UdpRoundResult(emptyList(), emptyList())
        } catch (_: SecurityException) {
            return UdpRoundResult(emptyList(), emptyList())
        }

        try {
            var anyBroadcastSent = false
            for (bcastIp in broadcastTargets) {
                if (sendProbePacket(socket, bcastIp)) {
                    anyBroadcastSent = true
                }
            }

            val sentUnicastTargets = HashSet<String>()
            for (targetIp in unicastTargets) {
                if (sendProbePacket(socket, targetIp)) {
                    sentUnicastTargets.add(targetIp)
                }
            }

            if (!anyBroadcastSent && sentUnicastTargets.isEmpty()) {
                return UdpRoundResult(emptyList(), emptyList())
            }

            val repliedSenders = HashSet<String>()
            val buf = ByteArray(MAX_PACKET_BYTES)
            val packet = DatagramPacket(buf, buf.size)
            val deadlineNs = System.nanoTime() + windowMs * 1_000_000L
            var receivedCount = 0

            while (receivedCount < MAX_PACKETS_PER_ROUND && currentCoroutineContext().isActive) {
                val remainingMs = (deadlineNs - System.nanoTime()) / 1_000_000L
                if (remainingMs <= 0L) break

                // Pure unicast round (or broadcast failed on cellular): exit early once every target replied.
                if (!anyBroadcastSent &&
                    sentUnicastTargets.isNotEmpty() &&
                    repliedSenders.containsAll(sentUnicastTargets)
                ) {
                    break
                }

                try {
                    socket.soTimeout = remainingMs.coerceAtMost(soTimeoutMs.toLong()).toInt().coerceAtLeast(1)
                    packet.setData(buf, 0, buf.size)
                    socket.receive(packet)
                } catch (_: SocketTimeoutException) {
                    continue
                } catch (_: IOException) {
                    break
                } catch (_: SecurityException) {
                    break
                }

                receivedCount += 1
                val len = packet.length
                if (len <= 0 || len > MAX_PACKET_BYTES) continue
                // Ignore echoed discovery probe packets.
                if (len == MAGIC_BYTES.size && matchesMagic(packet.data, packet.offset)) continue

                val senderIp = extractIpv4FromInetAddress(packet.address)
                if (senderIp != null) {
                    if (senderIp in selfIps) continue
                    repliedSenders.add(senderIp)
                }

                val payload = String(packet.data, packet.offset, len, Charsets.UTF_8)
                parseDiscoveryReply(
                    jsonText = payload,
                    senderIp = senderIp,
                    selfIps = selfIps,
                    phoneHasTailscale = phoneHasTailscale,
                    confirmedHostsOut = confirmedHosts,
                    announcedPeersOut = announcedPeers,
                )
            }
        } finally {
            try {
                socket.close()
            } catch (_: RuntimeException) {
                // Ignore close failures.
            }
        }

        return UdpRoundResult(
            confirmedHosts = confirmedHosts,
            announcedPeers = announcedPeers,
        )
    }

    private fun parseDiscoveryReply(
        jsonText: String,
        senderIp: String?,
        selfIps: Set<String>,
        phoneHasTailscale: Boolean,
        confirmedHostsOut: MutableList<DiscoveredPeer>,
        announcedPeersOut: MutableList<DiscoveredPeer>,
    ) {
        val root = try {
            JSONObject(jsonText)
        } catch (_: JSONException) {
            return
        }
        if (root.optInt("v", 0) != 1) return

        val hostObj = root.optJSONObject("host")
        if (hostObj != null) {
            val validSenderIp = senderIp?.let(::normalizeIpv4)
                ?.takeIf { it !in selfIps && isAllowedDiscoveryIpv4(it) }
            val validHostIp = hostObj.optNonNullString("ip")?.let(::normalizeIpv4)
                ?.takeIf { it !in selfIps && isAllowedDiscoveryIpv4(it) }
            val validLanIp = hostObj.optNonNullString("lan_ip")?.let(::normalizeIpv4)
                ?.takeIf { it !in selfIps && isAllowedDiscoveryIpv4(it) }
            val reportedVelox = hostObj.optBoolean("velox", true)
            val reportedOnline = hostObj.optBoolean("online", true)

            // Prefer proven-reachable senderIp on Tailscale CGNAT or when phone is LAN-only;
            // upgrade a LAN broadcast reply to Tailscale IP only when phone has Tailscale active.
            val candidatePrimary = when {
                validSenderIp != null && isTailscaleCgnatIpv4(validSenderIp) -> validSenderIp
                phoneHasTailscale && validHostIp != null && isTailscaleCgnatIpv4(validHostIp) -> validHostIp
                validSenderIp != null -> validSenderIp
                validLanIp != null -> validLanIp
                else -> validHostIp
            }

            if (candidatePrimary != null) {
                val secondaryIp = listOfNotNull(validHostIp, validLanIp, validSenderIp)
                    .firstOrNull { it != candidatePrimary }

                val hostName = sanitizeLabel(hostObj.optNonNullString("name"), 64) ?: candidatePrimary
                val hostOs = sanitizeLabel(hostObj.optNonNullString("os"), 24)?.lowercase(Locale.US) ?: "windows"
                val hostPort = hostObj.optInt("port", DEFAULT_VELOX_PORT)
                    .takeIf { it in 1..65_535 } ?: DEFAULT_VELOX_PORT
                val hostUserTag = VeloxPrefs.sanitizeUserTag(hostObj.optNonNullString("user_tag"))

                confirmedHostsOut.add(
                    DiscoveredPeer(
                        name = hostName,
                        ip = candidatePrimary,
                        lanIp = secondaryIp,
                        os = hostOs,
                        port = hostPort,
                        online = reportedOnline || reportedVelox,
                        veloxActive = reportedVelox,
                        userTag = hostUserTag,
                    ),
                )
            }
        }

        val peersArray = root.optJSONArray("peers") ?: return
        val limit = minOf(peersArray.length(), MAX_PARSED_PEERS_PER_PACKET)
        for (i in 0 until limit) {
            val obj = peersArray.optJSONObject(i) ?: continue
            val peerIp = obj.optNonNullString("ip")?.let(::normalizeIpv4) ?: continue
            if (peerIp in selfIps || !isAllowedDiscoveryIpv4(peerIp)) continue

            val peerLanIp = obj.optNonNullString("lan_ip")
                ?.let(::normalizeIpv4)
                ?.takeIf { it != peerIp && it !in selfIps && isAllowedDiscoveryIpv4(it) }
            val peerName = sanitizeLabel(obj.optNonNullString("name"), 64) ?: peerIp
            val peerOs = sanitizeLabel(obj.optNonNullString("os"), 24)?.lowercase(Locale.US) ?: "windows"
            val peerPort = obj.optInt("port", DEFAULT_VELOX_PORT)
                .takeIf { it in 1..65_535 } ?: DEFAULT_VELOX_PORT
            // Never trust third-party "velox":true assertions in peers[]; Round 2 probes verify it.
            val peerOnline = obj.optBoolean("online", false)
            val peerUserTag = VeloxPrefs.sanitizeUserTag(obj.optNonNullString("user_tag"))

            announcedPeersOut.add(
                DiscoveredPeer(
                    name = peerName,
                    ip = peerIp,
                    lanIp = peerLanIp,
                    os = peerOs,
                    port = peerPort,
                    online = peerOnline,
                    veloxActive = false,
                    userTag = peerUserTag,
                ),
            )
        }
    }

    private suspend fun fetchTailscaleApiDevices(
        apiKey: String,
        selfIps: Set<String>,
    ): List<DiscoveredPeer> {
        var conn: HttpURLConnection? = null
        var cancelHandle: kotlinx.coroutines.DisposableHandle? = null
        try {
            val url = URL(TAILSCALE_DEVICES_URL)
            val http = (url.openConnection() as? HttpURLConnection) ?: return emptyList()
            conn = http
            cancelHandle = currentCoroutineContext().job.invokeOnCompletion { cause ->
                if (cause != null) {
                    try {
                        http.disconnect()
                    } catch (_: RuntimeException) {
                        // Best-effort abort on coroutine cancellation.
                    }
                }
            }
            http.requestMethod = "GET"
            http.connectTimeout = API_TIMEOUT_MS
            http.readTimeout = API_TIMEOUT_MS
            http.useCaches = false
            http.instanceFollowRedirects = false
            val authToken = Base64.encodeToString(
                "$apiKey:".toByteArray(Charsets.UTF_8),
                Base64.NO_WRAP,
            )
            http.setRequestProperty("Authorization", "Basic $authToken")
            http.setRequestProperty("Accept", "application/json")

            val status = http.responseCode
            if (status !in 200..299) return emptyList()

            val body = http.inputStream.use { input ->
                val out = ByteArrayOutputStream()
                val chunk = ByteArray(4096)
                var total = 0
                while (currentCoroutineContext().isActive) {
                    val read = input.read(chunk)
                    if (read <= 0) break
                    if (total + read > MAX_API_RESPONSE_BYTES) {
                        out.write(chunk, 0, MAX_API_RESPONSE_BYTES - total)
                        break
                    }
                    out.write(chunk, 0, read)
                    total += read
                }
                out.toString(Charsets.UTF_8.name())
            }
            currentCoroutineContext().ensureActive()

            return parseTailscaleApiResponse(body, selfIps)
        } catch (_: IOException) {
            return emptyList()
        } catch (_: SecurityException) {
            return emptyList()
        } catch (_: IllegalArgumentException) {
            return emptyList()
        } finally {
            cancelHandle?.dispose()
            conn?.disconnect()
        }
    }

    private fun parseTailscaleApiResponse(
        body: String,
        selfIps: Set<String>,
    ): List<DiscoveredPeer> {
        val root = try {
            JSONObject(body)
        } catch (_: JSONException) {
            return emptyList()
        }
        val devices = root.optJSONArray("devices") ?: return emptyList()
        val nowMs = System.currentTimeMillis()
        val result = ArrayList<DiscoveredPeer>()
        val limit = minOf(devices.length(), MAX_API_DEVICES)

        for (i in 0 until limit) {
            val obj = devices.optJSONObject(i) ?: continue
            val addresses = obj.optJSONArray("addresses") ?: continue

            var preferredCgnatIp: String? = null
            var preferred100Ip: String? = null
            var fallbackIpv4: String? = null
            var isSelfDevice = false

            for (j in 0 until addresses.length()) {
                val rawAddr = if (addresses.isNull(j)) null else addresses.optString(j, "")
                val ipv4 = normalizeIpv4(rawAddr) ?: continue
                if (ipv4 in selfIps) {
                    isSelfDevice = true
                    break
                }
                if (!isAllowedDiscoveryIpv4(ipv4)) continue
                if (preferredCgnatIp == null && isTailscaleCgnatIpv4(ipv4)) {
                    preferredCgnatIp = ipv4
                } else if (preferred100Ip == null && ipv4.startsWith("100.")) {
                    preferred100Ip = ipv4
                } else if (fallbackIpv4 == null) {
                    fallbackIpv4 = ipv4
                }
            }
            if (isSelfDevice) continue

            val ip = preferredCgnatIp ?: preferred100Ip ?: fallbackIpv4 ?: continue
            val rawHostname = obj.optNonNullString("hostname")
                ?: obj.optNonNullString("name")?.substringBefore('.')?.trim()
            val name = sanitizeLabel(rawHostname, 64) ?: ip
            val os = sanitizeLabel(obj.optNonNullString("os"), 24)?.lowercase(Locale.US) ?: "windows"

            val online = if (obj.has("connectedToControl") && !obj.isNull("connectedToControl")) {
                obj.optBoolean("connectedToControl", false)
            } else {
                isRecentlySeen(obj.optNonNullString("lastSeen"), nowMs)
            }

            result.add(
                DiscoveredPeer(
                    name = name,
                    ip = ip,
                    lanIp = null,
                    os = os,
                    port = DEFAULT_VELOX_PORT,
                    online = online,
                    veloxActive = false,
                ),
            )
        }
        return result
    }

    private fun isRecentlySeen(lastSeenIso: String?, nowMs: Long): Boolean {
        if (lastSeenIso.isNullOrBlank()) return false
        return try {
            val seenMs = OffsetDateTime.parse(lastSeenIso.trim()).toInstant().toEpochMilli()
            val ageMs = nowMs - seenMs
            ageMs in -CLOCK_SKEW_TOLERANCE_MS..ONLINE_RECENCY_MS
        } catch (_: DateTimeParseException) {
            false
        } catch (_: ArithmeticException) {
            false
        }
    }

    private fun mergePeers(
        confirmedHosts: List<DiscoveredPeer>,
        announcedPeers: List<DiscoveredPeer>,
        cachedPeers: List<DiscoveredPeer>,
        selfIps: Set<String>,
    ): List<DiscoveredPeer> {
        val slots = ArrayList<PeerSlot>()

        fun findMatchingSlot(ip: String, lanIp: String?): PeerSlot? {
            val ipIsTs = isTailscaleCgnatIpv4(ip)
            return slots.firstOrNull { slot ->
                if (ipIsTs && isTailscaleCgnatIpv4(slot.ip) && !slot.ip.equals(ip, ignoreCase = true)) {
                    // Never collapse two distinct Tailscale hosts even if they share a LAN subnet IP.
                    false
                } else {
                    slot.ip.equals(ip, ignoreCase = true) ||
                        (slot.lanIp != null && slot.lanIp.equals(ip, ignoreCase = true)) ||
                        (lanIp != null && slot.ip.equals(lanIp, ignoreCase = true))
                }
            }
        }

        fun mergeOne(peer: DiscoveredPeer, authority: Int) {
            val cleanIp = peer.ip.trim().takeIf { it.isNotEmpty() && it !in selfIps } ?: return
            val cleanLanIp = peer.lanIp?.trim()
                ?.takeIf { it.isNotEmpty() && it !in selfIps && !it.equals(cleanIp, ignoreCase = true) }
            val cleanName = sanitizeLabel(peer.name, 64) ?: cleanIp
            val cleanOs = sanitizeLabel(peer.os, 24)?.lowercase(Locale.US) ?: "windows"
            val cleanPort = peer.port.takeIf { it in 1..65_535 } ?: DEFAULT_VELOX_PORT
            val cleanUserTag = VeloxPrefs.sanitizeUserTag(peer.userTag)
            // Only direct host UDP replies (authority >= 3) can assert live Velox availability.
            val liveVelox = authority >= 3 && peer.veloxActive
            val liveOnline = authority >= 2 && (peer.online || liveVelox)

            val existing = findMatchingSlot(cleanIp, cleanLanIp)
            if (existing == null) {
                slots.add(
                    PeerSlot(
                        name = cleanName,
                        ip = cleanIp,
                        lanIp = cleanLanIp,
                        os = cleanOs,
                        port = cleanPort,
                        online = liveOnline,
                        veloxActive = liveVelox,
                        userTag = cleanUserTag,
                        authority = authority,
                    ),
                )
                return
            }

            existing.veloxActive = existing.veloxActive || liveVelox
            existing.online = existing.online || liveOnline || existing.veloxActive

            if (authority > existing.authority) {
                val previousIp = existing.ip
                existing.ip = cleanIp
                existing.lanIp = cleanLanIp
                    ?: previousIp.takeUnless { it.equals(cleanIp, ignoreCase = true) }
                    ?: existing.lanIp?.takeUnless { it.equals(cleanIp, ignoreCase = true) }
                if (!isRawIpLabel(cleanName) || isRawIpLabel(existing.name)) {
                    existing.name = cleanName
                }
                if (cleanOs.isNotEmpty()) existing.os = cleanOs
                existing.port = cleanPort
                if (cleanUserTag != null) existing.userTag = cleanUserTag
                existing.authority = authority
            } else {
                if (existing.lanIp == null) {
                    existing.lanIp = cleanLanIp
                        ?: cleanIp.takeUnless { it.equals(existing.ip, ignoreCase = true) }
                }
                if (isRawIpLabel(existing.name) && !isRawIpLabel(cleanName)) {
                    existing.name = cleanName
                }
                if ((existing.os == "unknown" || existing.os.isEmpty()) && cleanOs.isNotEmpty()) {
                    existing.os = cleanOs
                }
                if (existing.authority < 3 && cleanPort != DEFAULT_VELOX_PORT) {
                    existing.port = cleanPort
                }
                if (existing.userTag == null && cleanUserTag != null) {
                    existing.userTag = cleanUserTag
                }
            }
        }

        // Order: highest authority first so primary IP / name / port come from live Velox hosts.
        confirmedHosts.forEach { mergeOne(it, authority = 3) }
        announcedPeers.forEach { mergeOne(it, authority = 2) }
        cachedPeers.forEach { cached ->
            mergeOne(cached.copy(online = false, veloxActive = false), authority = 1)
        }

        return slots
            .asSequence()
            .filter { it.ip !in selfIps }
            .map { slot ->
                DiscoveredPeer(
                    name = slot.name,
                    ip = slot.ip,
                    lanIp = slot.lanIp?.takeUnless { it in selfIps || it.equals(slot.ip, ignoreCase = true) },
                    os = slot.os,
                    port = slot.port,
                    online = slot.online || slot.veloxActive,
                    veloxActive = slot.veloxActive,
                    userTag = slot.userTag,
                )
            }
            .sortedWith(
                compareByDescending<DiscoveredPeer> { it.veloxActive }
                    .thenByDescending { it.online }
                    .thenBy { it.name.lowercase(Locale.US) }
                    .thenBy { it.ip },
            )
            .take(MAX_RETURNED_PEERS)
            .toList()
    }

    private fun sendProbePacket(socket: DatagramSocket, ipv4: String): Boolean {
        val bytes = parseIpv4Bytes(ipv4) ?: return false
        return try {
            val addr = InetAddress.getByAddress(bytes)
            val packet = DatagramPacket(MAGIC_BYTES, MAGIC_BYTES.size, addr, DISCOVERY_PORT)
            socket.send(packet)
            true
        } catch (_: IOException) {
            false
        } catch (_: SecurityException) {
            false
        } catch (_: IllegalArgumentException) {
            false
        }
    }

    private fun collectBroadcastTargets(selfIps: Set<String>): Set<String> {
        val targets = LinkedHashSet<String>()
        targets.add("255.255.255.255")

        try {
            val ifaces = NetworkInterface.getNetworkInterfaces()
            while (ifaces != null && ifaces.hasMoreElements()) {
                val iface = ifaces.nextElement() ?: continue
                val ifName = iface.name.orEmpty().lowercase(Locale.US)
                if (ifName.startsWith("tailscale") || ifName.startsWith("wg") || ifName.startsWith("tun")) {
                    continue
                }
                val usable = try {
                    iface.isUp && !iface.isLoopback && !iface.isPointToPoint
                } catch (_: SocketException) {
                    false
                } catch (_: SecurityException) {
                    false
                }
                if (!usable) continue
                for (ifAddr in iface.interfaceAddresses.orEmpty()) {
                    val bcast = ifAddr?.broadcast as? Inet4Address ?: continue
                    val bcastIp = normalizeIpv4(bcast.hostAddress) ?: continue
                    if (bcastIp != "0.0.0.0" &&
                        !bcastIp.startsWith("127.") &&
                        !isTailscaleCgnatIpv4(bcastIp)
                    ) {
                        targets.add(bcastIp)
                    }
                }
            }
        } catch (_: SocketException) {
            // Best-effort subnet broadcast enumeration.
        } catch (_: SecurityException) {
            // Best-effort subnet broadcast enumeration.
        } catch (_: NullPointerException) {
            // Best-effort subnet broadcast enumeration.
        }

        // Fallback /24 subnet broadcast for RFC1918 LAN self IPs.
        for (selfIp in selfIps) {
            val octets = parseIpv4Bytes(selfIp) ?: continue
            val b0 = octets[0].toInt() and 0xFF
            val b1 = octets[1].toInt() and 0xFF
            val b2 = octets[2].toInt() and 0xFF
            val isPrivateLan = b0 == 10 ||
                (b0 == 172 && b1 in 16..31) ||
                (b0 == 192 && b1 == 168)
            if (isPrivateLan) {
                targets.add("$b0.$b1.$b2.255")
            }
        }

        return targets
    }

    private fun matchesMagic(data: ByteArray, offset: Int): Boolean {
        if (offset < 0 || offset + MAGIC_BYTES.size > data.size) return false
        for (i in MAGIC_BYTES.indices) {
            if (data[offset + i] != MAGIC_BYTES[i]) return false
        }
        return true
    }

    private fun extractIpv4FromInetAddress(addr: InetAddress?): String? {
        return when (addr) {
            is Inet4Address -> {
                val b = addr.address
                if (b.size == 4) {
                    "${b[0].toInt() and 0xFF}.${b[1].toInt() and 0xFF}.${b[2].toInt() and 0xFF}.${b[3].toInt() and 0xFF}"
                } else {
                    normalizeIpv4(addr.hostAddress)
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
    }

    private fun parseIpv4Bytes(raw: String?): ByteArray? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length < 7 || trimmed.length > 15) return null
        val parts = trimmed.split('.')
        if (parts.size != 4) return null
        val out = ByteArray(4)
        for (i in 0 until 4) {
            val p = parts[i]
            if (p.isEmpty() || p.length > 3) return null
            if (p.length > 1 && p[0] == '0') return null
            var value = 0
            for (ch in p) {
                if (ch !in '0'..'9') return null
                value = value * 10 + (ch - '0')
            }
            if (value !in 0..255) return null
            out[i] = value.toByte()
        }
        return out
    }

    private fun normalizeIpv4(raw: String?): String? {
        val bytes = parseIpv4Bytes(raw) ?: return null
        return "${bytes[0].toInt() and 0xFF}.${bytes[1].toInt() and 0xFF}.${bytes[2].toInt() and 0xFF}.${bytes[3].toInt() and 0xFF}"
    }

    private fun isTailscaleCgnatIpv4(ip: String): Boolean {
        val bytes = parseIpv4Bytes(ip) ?: return false
        val b0 = bytes[0].toInt() and 0xFF
        val b1 = bytes[1].toInt() and 0xFF
        return b0 == 100 && b1 in 64..127
    }

    private fun isAllowedDiscoveryIpv4(ip: String): Boolean {
        val bytes = parseIpv4Bytes(ip) ?: return false
        val b0 = bytes[0].toInt() and 0xFF
        val b1 = bytes[1].toInt() and 0xFF
        // Strictly restrict discovery & UDP probing to RFC1918 LAN + Tailscale CGNAT (100.64.0.0/10).
        if (b0 == 10) return true
        if (b0 == 172 && b1 in 16..31) return true
        if (b0 == 192 && b1 == 168) return true
        if (b0 == 100 && b1 in 64..127) return true
        return false
    }

    private fun isRawIpLabel(label: String): Boolean = parseIpv4Bytes(label) != null

    private fun sanitizeLabel(raw: String?, maxLen: Int): String? =
        VeloxPrefs.sanitizeDisplayText(raw, maxLen)

    private fun JSONObject.optNonNullString(key: String): String? {
        if (!has(key) || isNull(key)) return null
        return optString(key, "").trim().takeIf { it.isNotEmpty() }
    }
}
