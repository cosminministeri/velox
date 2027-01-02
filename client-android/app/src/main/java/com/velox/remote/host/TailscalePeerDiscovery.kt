package com.velox.remote.host

import android.content.Context
import android.os.SystemClock
import android.util.Base64
import com.velox.remote.bridge.DiscoveredPeer
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.buildMdnsQueryFfi
import com.velox.remote.ffi.parseMdnsAnnouncementFfi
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
import java.net.MulticastSocket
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
    private const val LIMITED_BROADCAST_IP = "255.255.255.255"
    private const val DEFAULT_VELOX_PORT = 47984
    private const val MDNS_MULTICAST_IP = "224.0.0.251"
    private const val MDNS_PORT = 5353
    private const val MDNS_SO_TIMEOUT_MS = 250
    private const val MDNS_WINDOW_MS = 650L
    private const val DISCOVERY_MAGIC = "VLXDISC1"
    private const val MAX_PACKET_BYTES = 2048
    private const val MAX_PACKETS_PER_ROUND = 32
    private const val ROUND1_SO_TIMEOUT_MS = 350
    private const val ROUND1_WINDOW_MS = 750L
    private const val ROUND2_SO_TIMEOUT_MS = 250
    private const val ROUND2_WINDOW_MS = 400L
    private const val MAX_ROUND1_UNICAST_TARGETS = 48
    private const val MAX_ROUND2_UNICAST_TARGETS = 16
    private const val MAX_LAN_BROADCAST_SOCKETS = 8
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
        val learnedSelfIps: Set<String> = emptySet(),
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
        var veloxId: String?,
        var macAddress: String?,
        var batteryPct: Int?,
        var charging: Boolean,
        var rttMs: Int?,
        var authority: Int, // 3 = confirmed Velox UDP/mDNS host, 2 = API / UDP peer list, 1 = cached
    )

    internal data class UsbTetherSubnet(
        val localIp: String,
        val networkInt: Int,
        val maskInt: Int,
    )

    private data class LanBroadcastInterface(
        val localAddress: Inet4Address,
        val localIp: String,
        val broadcastTargets: Set<String>,
        val networkInt: Int,
        val maskInt: Int,
    )

    private val SEARCH_WHITESPACE_REGEX = Regex("\\s+")

    /**
     * Multi-token case-insensitive device search matching against readable device name and optional user tag.
     * Blank queries match everything (`true`).
     */
    fun matchesDeviceSearch(
        query: String,
        name: String,
        userTag: String? = null,
    ): Boolean {
        val trimmed = query.trim()
        if (trimmed.isEmpty()) return true
        val haystack = buildString(name.length + (userTag?.length ?: 0) + 1) {
            append(name.lowercase(Locale.ROOT))
            if (!userTag.isNullOrBlank()) {
                append(' ')
                append(userTag.lowercase(Locale.ROOT))
            }
        }
        val tokens = trimmed.lowercase(Locale.ROOT)
            .split(SEARCH_WHITESPACE_REGEX)
            .filter { it.isNotEmpty() }
        return tokens.all { token -> haystack.contains(token) }
    }

    suspend fun findPeerByUserTag(
        context: Context,
        targetTag: String,
        cachedPeers: List<DiscoveredPeer>,
        includeSavedCache: Boolean = true,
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

        if (includeSavedCache) {
            pickBestMatch(cachedPeers)?.let { return it }
        }

        val appCtx = context.applicationContext ?: context
        val selfUserTag = withContext(Dispatchers.IO) { VeloxPrefs.getSavedUserTag(appCtx) }
        if (!selfUserTag.isNullOrBlank() && cleanTarget.equals(selfUserTag, ignoreCase = true)) {
            return null
        }

        val discovered = withContext(Dispatchers.IO) {
            val selfIps = NetworkAddressProbe.discoverLocalIpv4Addresses().toSet()
            val selfVeloxId = (
                VeloxPrefs.getPhoneHostCertSha256(appCtx)
                    ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx)
                )
                ?.takeIf { it.length == 64 }
                ?.let { cert ->
                    try {
                        com.velox.remote.ffi.deriveVeloxId(cert).trim().uppercase(Locale.US)
                    } catch (_: LinkageError) {
                        null
                    } catch (_: RuntimeException) {
                        null
                    }
                }
            val savedPeers = if (includeSavedCache) VeloxPrefs.getSavedPeers(appCtx) else emptyList()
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
            val effectiveCachedPeers = if (includeSavedCache) {
                (cachedPeers + savedPeers).distinctBy { it.ip.lowercase(Locale.US) }
            } else {
                emptyList()
            }
            discoverPeers(
                selfIps = selfIps,
                seedIps = seeds,
                cachedPeers = effectiveCachedPeers,
                tailscaleApiKey = tsKey,
                includeSavedCache = includeSavedCache,
                selfVeloxId = selfVeloxId,
                selfUserTag = selfUserTag,
            )
        }
        if (includeSavedCache && discovered.isNotEmpty()) {
            withContext(Dispatchers.IO) {
                VeloxPrefs.savePeers(appCtx, discovered)
            }
        }
        return pickBestMatch(discovered)
    }

    internal fun isSelfPeerIdentity(
        veloxId: String?,
        userTag: String?,
        ip: String?,
        lanIp: String?,
        selfIps: Set<String>,
        selfVeloxId: String?,
        selfUserTag: String?,
    ): Boolean {
        val cleanSelfVid = sanitizeVeloxId(selfVeloxId)
        val cleanPeerVid = sanitizeVeloxId(veloxId)
        if (cleanSelfVid != null && cleanPeerVid != null && cleanPeerVid.equals(cleanSelfVid, ignoreCase = true)) {
            return true
        }
        val cleanSelfTag = VeloxPrefs.sanitizeUserTag(selfUserTag)
        val cleanPeerTag = VeloxPrefs.sanitizeUserTag(userTag)
        if (cleanSelfTag != null && cleanPeerTag != null && cleanPeerTag.equals(cleanSelfTag, ignoreCase = true)) {
            return true
        }
        fun isSelfAddr(raw: String?): Boolean {
            val norm = raw?.trim()?.lowercase(Locale.US)?.takeIf { it.isNotEmpty() } ?: return false
            if (norm == "localhost" || norm == "::1" || norm == "0.0.0.0" || norm.startsWith("127.")) {
                return true
            }
            val ipv4 = normalizeIpv4(norm) ?: norm
            return ipv4 in selfIps
        }
        return isSelfAddr(ip) || isSelfAddr(lanIp)
    }

    suspend fun discoverPeers(
        selfIps: Set<String>,
        seedIps: Set<String>,
        cachedPeers: List<DiscoveredPeer>,
        tailscaleApiKey: String?,
        includeSavedCache: Boolean = true,
        selfVeloxId: String? = null,
        selfUserTag: String? = null,
    ): List<DiscoveredPeer> = withContext(Dispatchers.IO) {
        val usbSubnets = collectUsbTetheringSubnets()
        val cleanSelfIps = (
            selfIps.mapNotNull { normalizeIpv4(it) } +
                usbSubnets.map { it.localIp } +
                "127.0.0.1"
            ).toSet()
        val cleanSelfVeloxId = sanitizeVeloxId(selfVeloxId)
        val cleanSelfUserTag = VeloxPrefs.sanitizeUserTag(selfUserTag)
        val phoneHasTailscale = cleanSelfIps.any { isTailscaleCgnatIpv4(it) }
        val normalizedApiKey = VeloxPrefs.normalizeTailscaleApiKey(tailscaleApiKey)
        val effectiveCachedPeers = if (includeSavedCache) {
            cachedPeers.filterNot { cached ->
                isSelfPeerIdentity(
                    veloxId = cached.veloxId,
                    userTag = cached.userTag,
                    ip = cached.ip,
                    lanIp = cached.lanIp,
                    selfIps = cleanSelfIps,
                    selfVeloxId = cleanSelfVeloxId,
                    selfUserTag = cleanSelfUserTag,
                )
            }
        } else {
            emptyList()
        }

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
        effectiveCachedPeers.forEach { peer ->
            addUnicastCandidate(peer.ip, allowTailscale = phoneHasTailscale)
            addUnicastCandidate(peer.lanIp, allowTailscale = phoneHasTailscale)
        }

        val probedIps = HashSet<String>(round1UnicastTargets)

        val (round1Result, mdnsPeers, apiPeers) = coroutineScope {
            val apiDeferred = if (normalizedApiKey != null) {
                async { fetchTailscaleApiDevices(normalizedApiKey, cleanSelfIps) }
            } else {
                null
            }
            val mdnsDeferred = async {
                runMdnsProbeRound(
                    selfIps = cleanSelfIps,
                    selfVeloxId = cleanSelfVeloxId,
                    selfUserTag = cleanSelfUserTag,
                )
            }
            val r1 = runUdpProbeRound(
                unicastTargets = round1UnicastTargets,
                includeBroadcast = true,
                selfIps = cleanSelfIps,
                selfVeloxId = cleanSelfVeloxId,
                selfUserTag = cleanSelfUserTag,
                phoneHasTailscale = phoneHasTailscale,
                usbSubnets = usbSubnets,
                soTimeoutMs = ROUND1_SO_TIMEOUT_MS,
                windowMs = ROUND1_WINDOW_MS,
            )
            val mdns = mdnsDeferred.await()
            val api = apiDeferred?.await().orEmpty()
            Triple(r1, mdns, api)
        }

        currentCoroutineContext().ensureActive()

        val allKnownSelfIps = LinkedHashSet<String>(cleanSelfIps).apply {
            addAll(round1Result.learnedSelfIps)
        }

        // Round 2: probe any newly discovered peer IPs (from UDP peers list or Tailscale API)
        // that were not already probed in Round 1 and not already confirmed Velox-active.
        val confirmedIps = HashSet<String>()
        var sawTailscaleReply = phoneHasTailscale
        (round1Result.confirmedHosts + mdnsPeers).forEach { host ->
            confirmedIps.add(host.ip)
            if (isTailscaleCgnatIpv4(host.ip)) sawTailscaleReply = true
            host.lanIp?.let { confirmedIps.add(it) }
        }

        val round2Candidates = LinkedHashSet<String>()
        val candidatePool = (round1Result.announcedPeers + apiPeers)
            .sortedByDescending { it.online }

        for (peer in candidatePool) {
            if (round2Candidates.size >= MAX_ROUND2_UNICAST_TARGETS) break
            if (isSelfPeerIdentity(
                    veloxId = peer.veloxId,
                    userTag = peer.userTag,
                    ip = peer.ip,
                    lanIp = peer.lanIp,
                    selfIps = allKnownSelfIps,
                    selfVeloxId = cleanSelfVeloxId,
                    selfUserTag = cleanSelfUserTag,
                )
            ) {
                continue
            }
            val ip = normalizeIpv4(peer.ip) ?: continue
            if (ip in allKnownSelfIps || ip in probedIps || ip in confirmedIps) continue
            if (!isAllowedDiscoveryIpv4(ip)) continue
            if (!sawTailscaleReply && isTailscaleCgnatIpv4(ip)) continue
            round2Candidates.add(ip)
        }

        val round2Result = if (round2Candidates.isNotEmpty() && currentCoroutineContext().isActive) {
            runUdpProbeRound(
                unicastTargets = round2Candidates,
                includeBroadcast = false,
                selfIps = allKnownSelfIps,
                selfVeloxId = cleanSelfVeloxId,
                selfUserTag = cleanSelfUserTag,
                phoneHasTailscale = phoneHasTailscale,
                usbSubnets = usbSubnets,
                soTimeoutMs = ROUND2_SO_TIMEOUT_MS,
                windowMs = ROUND2_WINDOW_MS,
            )
        } else {
            UdpRoundResult(emptyList(), emptyList())
        }
        allKnownSelfIps.addAll(round2Result.learnedSelfIps)

        mergePeers(
            confirmedHosts = round1Result.confirmedHosts + mdnsPeers + round2Result.confirmedHosts,
            announcedPeers = round1Result.announcedPeers + round2Result.announcedPeers + apiPeers,
            cachedPeers = effectiveCachedPeers,
            selfIps = allKnownSelfIps,
            selfVeloxId = cleanSelfVeloxId,
            selfUserTag = cleanSelfUserTag,
        )
    }

    /**
     * Best-effort RFC 6762 one-shot LAN mDNS discovery (`224.0.0.251:5353`, `_velox._udp.local.`).
     * Never throws on networks or OEMs that block multicast.
     */
    private suspend fun runMdnsProbeRound(
        selfIps: Set<String>,
        selfVeloxId: String?,
        selfUserTag: String?,
    ): List<DiscoveredPeer> {
        val queryBytes = try {
            buildMdnsQueryFfi()
        } catch (_: LinkageError) {
            return emptyList()
        } catch (_: RuntimeException) {
            return emptyList()
        }
        if (queryBytes.isEmpty()) return emptyList()

        val multicastAddr = try {
            val raw = parseIpv4Bytes(MDNS_MULTICAST_IP) ?: return emptyList()
            InetAddress.getByAddress(raw)
        } catch (_: IllegalArgumentException) {
            return emptyList()
        }

        val socket = try {
            MulticastSocket().apply {
                soTimeout = MDNS_SO_TIMEOUT_MS
                try {
                    timeToLive = 1
                } catch (_: IOException) {
                    // Best-effort TTL.
                }
            }
        } catch (_: IOException) {
            return emptyList()
        } catch (_: SecurityException) {
            return emptyList()
        }

        val found = ArrayList<DiscoveredPeer>()
        try {
            var anySent = false
            val queryPacket = DatagramPacket(queryBytes, queryBytes.size, multicastAddr, MDNS_PORT)
            val mdnsSentAtMs = SystemClock.elapsedRealtime()

            // Best-effort send across active LAN IPv4 interfaces (Wi-Fi / Ethernet) first so
            // Tailscale/cellular default routes don't swallow LAN multicast probes.
            val lanInterfaces = collectMulticastLanInterfaces()
            for (iface in lanInterfaces) {
                try {
                    socket.networkInterface = iface
                    socket.send(queryPacket)
                    anySent = true
                } catch (_: IOException) {
                    // Ignore per-interface multicast block.
                } catch (_: SecurityException) {
                    // Ignore permission restrictions.
                } catch (_: IllegalArgumentException) {
                    // Ignore incompatible interface.
                }
            }

            if (!anySent) {
                try {
                    socket.send(queryPacket)
                    anySent = true
                } catch (_: IOException) {
                    // Multicast blocked on this network.
                } catch (_: SecurityException) {
                    // Multicast blocked on this network.
                }
            }

            if (!anySent) return emptyList()

            val buf = ByteArray(MAX_PACKET_BYTES)
            val rxPacket = DatagramPacket(buf, buf.size)
            val deadlineNs = System.nanoTime() + MDNS_WINDOW_MS * 1_000_000L
            var receivedCount = 0

            while (receivedCount < MAX_PACKETS_PER_ROUND && currentCoroutineContext().isActive) {
                val remainingMs = (deadlineNs - System.nanoTime()) / 1_000_000L
                if (remainingMs <= 0L) break

                try {
                    socket.soTimeout = remainingMs.coerceAtMost(MDNS_SO_TIMEOUT_MS.toLong()).toInt().coerceAtLeast(1)
                    rxPacket.setData(buf, 0, buf.size)
                    socket.receive(rxPacket)
                } catch (_: SocketTimeoutException) {
                    continue
                } catch (_: IOException) {
                    break
                } catch (_: SecurityException) {
                    break
                }

                val receivedAtMs = SystemClock.elapsedRealtime()
                val measuredRttMs = (receivedAtMs - mdnsSentAtMs).coerceIn(0L, 9_999L).toInt()

                receivedCount += 1
                val len = rxPacket.length
                val offset = rxPacket.offset
                if (len < 12 || offset < 0 || offset + len > buf.size) continue

                val senderIp = extractIpv4FromInetAddress(rxPacket.address)
                if (senderIp != null && senderIp in selfIps) continue

                val payload = buf.copyOfRange(offset, offset + len)
                val parsed = try {
                    parseMdnsAnnouncementFfi(payload)
                } catch (_: LinkageError) {
                    break
                } catch (_: RuntimeException) {
                    null
                } ?: continue

                val rawAnnouncedIp = normalizeIpv4(parsed.ipv4)
                val rawSenderIp = senderIp?.let(::normalizeIpv4)
                val peerUserTag = VeloxPrefs.sanitizeUserTag(parsed.userTag)
                val peerVeloxId = sanitizeVeloxId(parsed.veloxId)
                if (isSelfPeerIdentity(
                        veloxId = peerVeloxId,
                        userTag = peerUserTag,
                        ip = rawAnnouncedIp,
                        lanIp = rawSenderIp,
                        selfIps = selfIps,
                        selfVeloxId = selfVeloxId,
                        selfUserTag = selfUserTag,
                    )
                ) {
                    continue
                }
                val announcedIp = rawAnnouncedIp?.takeIf { isAllowedDiscoveryIpv4(it) }
                val fallbackSenderIp = rawSenderIp?.takeIf { isAllowedDiscoveryIpv4(it) }
                val peerIp = announcedIp ?: fallbackSenderIp ?: continue

                val peerName = sanitizeLabel(parsed.name, 64) ?: peerIp
                val peerOs = sanitizeLabel(parsed.os, 24)?.lowercase(Locale.US) ?: "windows"
                val peerPort = parsed.port.toInt().takeIf { it in 1..65_535 } ?: DEFAULT_VELOX_PORT
                val peerMacAddress = VeloxPrefs.normalizeMacAddress(parsed.macAddress)

                found.add(
                    DiscoveredPeer(
                        name = peerName,
                        ip = peerIp,
                        lanIp = null,
                        os = peerOs,
                        port = peerPort,
                        online = true,
                        veloxActive = true,
                        userTag = peerUserTag,
                        veloxId = peerVeloxId,
                        macAddress = peerMacAddress,
                        rttMs = measuredRttMs,
                    ),
                )
            }
        } finally {
            try {
                socket.close()
            } catch (_: RuntimeException) {
                // Ignore close failures.
            }
        }
        return found
    }

    private fun isUsbTetheringInterface(ifNameLower: String): Boolean =
        ifNameLower.startsWith("rndis") ||
            ifNameLower.startsWith("usb") ||
            ifNameLower.startsWith("ncm")

    private fun collectUsbTetheringSubnets(): List<UsbTetherSubnet> {
        val subnets = ArrayList<UsbTetherSubnet>()
        try {
            val ifaces = NetworkInterface.getNetworkInterfaces()
            while (ifaces != null && ifaces.hasMoreElements()) {
                val iface = ifaces.nextElement() ?: continue
                val ifName = iface.name.orEmpty().lowercase(Locale.US)
                if (!isUsbTetheringInterface(ifName)) continue
                val isUp = try {
                    iface.isUp && !iface.isLoopback
                } catch (_: SocketException) {
                    false
                } catch (_: SecurityException) {
                    false
                }
                if (!isUp) continue
                for (ifAddr in iface.interfaceAddresses.orEmpty()) {
                    val ipv4 = (ifAddr?.address as? Inet4Address)?.hostAddress?.let(::normalizeIpv4)
                        ?: continue
                    if (!isAllowedDiscoveryIpv4(ipv4) || isTailscaleCgnatIpv4(ipv4)) continue
                    val ipInt = ipv4ToInt(ipv4) ?: continue
                    val prefix = ifAddr.networkPrefixLength.toInt().takeIf { it in 8..30 } ?: 24
                    val maskInt = (-1) shl (32 - prefix)
                    subnets.add(
                        UsbTetherSubnet(
                            localIp = ipv4,
                            networkInt = ipInt and maskInt,
                            maskInt = maskInt,
                        ),
                    )
                }
            }
        } catch (_: SocketException) {
            // Best-effort USB tethering enumeration.
        } catch (_: SecurityException) {
            // Best-effort USB tethering enumeration.
        } catch (_: NullPointerException) {
            // Best-effort USB tethering enumeration.
        }
        return subnets
    }

    private fun isOnUsbTetheringSubnet(ipv4: String, usbSubnets: List<UsbTetherSubnet>): Boolean {
        if (usbSubnets.isEmpty()) return false
        val ipInt = ipv4ToInt(ipv4) ?: return false
        return usbSubnets.any { (ipInt and it.maskInt) == it.networkInt }
    }

    private fun collectMulticastLanInterfaces(): List<NetworkInterface> {
        val usbResult = ArrayList<NetworkInterface>()
        val lanResult = ArrayList<NetworkInterface>()
        try {
            val ifaces = NetworkInterface.getNetworkInterfaces()
            while (ifaces != null && ifaces.hasMoreElements()) {
                val iface = ifaces.nextElement() ?: continue
                val ifName = iface.name.orEmpty().lowercase(Locale.US)
                if (ifName.startsWith("tailscale") ||
                    ifName.startsWith("wg") ||
                    ifName.startsWith("tun") ||
                    ifName.startsWith("rmnet") ||
                    ifName.startsWith("ccmni")
                ) {
                    continue
                }
                val isUsbTether = isUsbTetheringInterface(ifName)
                val usable = try {
                    iface.isUp &&
                        !iface.isLoopback &&
                        (isUsbTether || !iface.isPointToPoint) &&
                        iface.supportsMulticast()
                } catch (_: SocketException) {
                    false
                } catch (_: SecurityException) {
                    false
                }
                if (!usable) continue
                val hasPrivateIpv4 = iface.interfaceAddresses.orEmpty().any { addr ->
                    val ipv4 = (addr?.address as? Inet4Address)?.hostAddress?.let(::normalizeIpv4)
                    ipv4 != null && isAllowedDiscoveryIpv4(ipv4) && !isTailscaleCgnatIpv4(ipv4)
                }
                if (hasPrivateIpv4) {
                    if (isUsbTether) {
                        usbResult.add(iface)
                    } else {
                        lanResult.add(iface)
                    }
                }
            }
        } catch (_: SocketException) {
            // Best-effort enumeration.
        } catch (_: SecurityException) {
            // Best-effort enumeration.
        } catch (_: NullPointerException) {
            // Best-effort enumeration.
        }
        return usbResult + lanResult
    }

    private suspend fun runUdpProbeRound(
        unicastTargets: Set<String>,
        includeBroadcast: Boolean,
        selfIps: Set<String>,
        selfVeloxId: String?,
        selfUserTag: String?,
        phoneHasTailscale: Boolean,
        usbSubnets: List<UsbTetherSubnet>,
        soTimeoutMs: Int,
        windowMs: Long,
    ): UdpRoundResult {
        val broadcastTargets = if (includeBroadcast) collectBroadcastTargets(selfIps) else emptySet()
        val lanInterfaces = if (includeBroadcast) collectLanBroadcastInterfaces(selfIps) else emptyList()
        if (broadcastTargets.isEmpty() && unicastTargets.isEmpty() && lanInterfaces.isEmpty()) {
            return UdpRoundResult(emptyList(), emptyList())
        }

        val effectiveSelfIps = if (lanInterfaces.isEmpty()) {
            selfIps
        } else {
            selfIps + lanInterfaces.map { it.localIp }
        }

        if (lanInterfaces.isEmpty()) {
            return runSingleSocketProbe(
                localBindAddress = null,
                enableBroadcast = includeBroadcast,
                broadcastTargets = broadcastTargets,
                unicastTargets = unicastTargets,
                selfIps = effectiveSelfIps,
                selfVeloxId = selfVeloxId,
                selfUserTag = selfUserTag,
                phoneHasTailscale = phoneHasTailscale,
                usbSubnets = usbSubnets,
                soTimeoutMs = soTimeoutMs,
                windowMs = windowMs,
            )
        }

        val results = coroutineScope {
            val tasks = ArrayList<kotlinx.coroutines.Deferred<UdpRoundResult>>(lanInterfaces.size + 1)

            // Generic socket: sends 255.255.255.255 + subnet broadcasts + all unicast targets (incl. Tailscale).
            if (broadcastTargets.isNotEmpty() || unicastTargets.isNotEmpty()) {
                tasks.add(
                    async {
                        runSingleSocketProbe(
                            localBindAddress = null,
                            enableBroadcast = includeBroadcast,
                            broadcastTargets = broadcastTargets,
                            unicastTargets = unicastTargets,
                            selfIps = effectiveSelfIps,
                            selfVeloxId = selfVeloxId,
                            selfUserTag = selfUserTag,
                            phoneHasTailscale = phoneHasTailscale,
                            usbSubnets = usbSubnets,
                            soTimeoutMs = soTimeoutMs,
                            windowMs = windowMs,
                        )
                    },
                )
            }

            // Per-NIC sockets bound explicitly to each local LAN/Wi-Fi IPv4 address so Android VPN /
            // Tailscale default routes cannot swallow LAN directed subnet or limited broadcast probes/replies.
            for (lanIface in lanInterfaces) {
                val matchingLanUnicasts = unicastTargets.filter { targetIp ->
                    isOnSubnet(targetIp, lanIface.networkInt, lanIface.maskInt)
                }
                tasks.add(
                    async {
                        runSingleSocketProbe(
                            localBindAddress = lanIface.localAddress,
                            enableBroadcast = true,
                            broadcastTargets = lanIface.broadcastTargets,
                            unicastTargets = matchingLanUnicasts,
                            selfIps = effectiveSelfIps,
                            selfVeloxId = selfVeloxId,
                            selfUserTag = selfUserTag,
                            phoneHasTailscale = phoneHasTailscale,
                            usbSubnets = usbSubnets,
                            soTimeoutMs = soTimeoutMs,
                            windowMs = windowMs,
                        )
                    },
                )
            }

            tasks.map { it.await() }
        }

        val confirmedHosts = ArrayList<DiscoveredPeer>()
        val announcedPeers = ArrayList<DiscoveredPeer>()
        val learnedSelfIps = LinkedHashSet<String>()
        for (res in results) {
            confirmedHosts.addAll(res.confirmedHosts)
            announcedPeers.addAll(res.announcedPeers)
            learnedSelfIps.addAll(res.learnedSelfIps)
        }
        return UdpRoundResult(
            confirmedHosts = confirmedHosts,
            announcedPeers = announcedPeers,
            learnedSelfIps = learnedSelfIps,
        )
    }

    private suspend fun runSingleSocketProbe(
        localBindAddress: Inet4Address?,
        enableBroadcast: Boolean,
        broadcastTargets: Collection<String>,
        unicastTargets: Collection<String>,
        selfIps: Set<String>,
        selfVeloxId: String?,
        selfUserTag: String?,
        phoneHasTailscale: Boolean,
        usbSubnets: List<UsbTetherSubnet>,
        soTimeoutMs: Int,
        windowMs: Long,
    ): UdpRoundResult {
        if (broadcastTargets.isEmpty() && unicastTargets.isEmpty()) {
            return UdpRoundResult(emptyList(), emptyList())
        }

        val socket = openUdpSocket(
            localAddr = localBindAddress,
            soTimeoutMs = soTimeoutMs,
            enableBroadcast = enableBroadcast,
        ) ?: return UdpRoundResult(emptyList(), emptyList())

        val confirmedHosts = ArrayList<DiscoveredPeer>()
        val announcedPeers = ArrayList<DiscoveredPeer>()
        val learnedSelfIps = LinkedHashSet<String>()
        var cancelHandle: kotlinx.coroutines.DisposableHandle? = null

        try {
            cancelHandle = currentCoroutineContext().job.invokeOnCompletion { cause ->
                if (cause != null) {
                    closeSocketQuietly(socket)
                }
            }

            val unicastSentAtMs = HashMap<String, Long>(unicastTargets.size)
            val sentUnicastTargets = HashSet<String>()
            for (targetIp in unicastTargets) {
                val sentAt = SystemClock.elapsedRealtime()
                if (sendProbePacket(socket, targetIp)) {
                    sentUnicastTargets.add(targetIp)
                    unicastSentAtMs[targetIp] = sentAt
                }
            }

            var anyBroadcastSent = false
            var broadcastSentAtMs = 0L
            for (bcastIp in broadcastTargets) {
                val sentAt = SystemClock.elapsedRealtime()
                if (sendProbePacket(socket, bcastIp)) {
                    if (!anyBroadcastSent) {
                        broadcastSentAtMs = sentAt
                    }
                    anyBroadcastSent = true
                }
            }

            if (!anyBroadcastSent && sentUnicastTargets.isEmpty()) {
                currentCoroutineContext().ensureActive()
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
                    currentCoroutineContext().ensureActive()
                    break
                } catch (_: SecurityException) {
                    break
                }

                val receivedAtMs = SystemClock.elapsedRealtime()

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

                val sentAtMs = senderIp?.let { unicastSentAtMs[it] }
                    ?: broadcastSentAtMs.takeIf { it > 0L }
                val measuredRttMs = sentAtMs?.let {
                    (receivedAtMs - it).coerceIn(0L, 9_999L).toInt()
                }

                val payload = String(packet.data, packet.offset, len, Charsets.UTF_8)
                parseDiscoveryReply(
                    jsonText = payload,
                    senderIp = senderIp,
                    measuredRttMs = measuredRttMs,
                    selfIps = selfIps,
                    selfVeloxId = selfVeloxId,
                    selfUserTag = selfUserTag,
                    phoneHasTailscale = phoneHasTailscale,
                    usbSubnets = usbSubnets,
                    confirmedHostsOut = confirmedHosts,
                    announcedPeersOut = announcedPeers,
                    learnedSelfIpsOut = learnedSelfIps,
                )
            }
        } finally {
            cancelHandle?.dispose()
            closeSocketQuietly(socket)
        }

        currentCoroutineContext().ensureActive()
        return UdpRoundResult(
            confirmedHosts = confirmedHosts,
            announcedPeers = announcedPeers,
            learnedSelfIps = learnedSelfIps,
        )
    }

    private fun openUdpSocket(
        localAddr: Inet4Address?,
        soTimeoutMs: Int,
        enableBroadcast: Boolean,
    ): DatagramSocket? {
        val socket = try {
            if (localAddr != null) DatagramSocket(0, localAddr) else DatagramSocket()
        } catch (_: SocketException) {
            return null
        } catch (_: SecurityException) {
            return null
        }
        return try {
            socket.soTimeout = soTimeoutMs
            socket.broadcast = enableBroadcast
            socket
        } catch (_: SocketException) {
            closeSocketQuietly(socket)
            null
        } catch (_: SecurityException) {
            closeSocketQuietly(socket)
            null
        }
    }

    private fun closeSocketQuietly(socket: DatagramSocket) {
        try {
            socket.close()
        } catch (_: RuntimeException) {
            // Ignore close failures.
        }
    }

    internal data class DiscoveryHostEntry(
        val ip: String? = null,
        val lanIp: String? = null,
        val name: String? = null,
        val os: String? = null,
        val port: Int = DEFAULT_VELOX_PORT,
        val velox: Boolean = true,
        val online: Boolean = true,
        val userTag: String? = null,
        val veloxId: String? = null,
        val mac: String? = null,
        val batteryPct: Int? = null,
        val charging: Boolean = false,
    )

    internal data class DiscoveryPeerEntry(
        val ip: String? = null,
        val lanIp: String? = null,
        val name: String? = null,
        val os: String? = null,
        val port: Int = DEFAULT_VELOX_PORT,
        val online: Boolean = false,
        val userTag: String? = null,
        val veloxId: String? = null,
        val mac: String? = null,
        val batteryPct: Int? = null,
        val charging: Boolean = false,
    )

    internal fun parseDiscoveryReply(
        jsonText: String,
        senderIp: String?,
        measuredRttMs: Int?,
        selfIps: Set<String>,
        selfVeloxId: String? = null,
        selfUserTag: String? = null,
        phoneHasTailscale: Boolean,
        usbSubnets: List<UsbTetherSubnet>,
        confirmedHostsOut: MutableList<DiscoveredPeer>,
        announcedPeersOut: MutableList<DiscoveredPeer>,
        learnedSelfIpsOut: MutableSet<String>? = null,
    ) {
        val root = try {
            JSONObject(jsonText)
        } catch (_: JSONException) {
            return
        }
        if (root.optInt("v", 0) != 1) return

        val hostEntry = root.optJSONObject("host")?.let { hostObj ->
            DiscoveryHostEntry(
                ip = hostObj.optNonNullString("ip"),
                lanIp = hostObj.optNonNullString("lan_ip"),
                name = hostObj.optNonNullString("name"),
                os = hostObj.optNonNullString("os"),
                port = hostObj.optInt("port", DEFAULT_VELOX_PORT),
                velox = hostObj.optBoolean("velox", true),
                online = hostObj.optBoolean("online", true),
                userTag = hostObj.optNonNullString("user_tag"),
                veloxId = hostObj.optNonNullString("velox_id"),
                mac = hostObj.optNonNullString("mac"),
                batteryPct = hostObj.optBatteryPct("bat"),
                charging = hostObj.optBoolean("chg", false),
            )
        }
        val peerEntries = root.optJSONArray("peers")?.let { peersArray ->
            val limit = minOf(peersArray.length(), MAX_PARSED_PEERS_PER_PACKET)
            buildList(limit) {
                for (i in 0 until limit) {
                    val obj = peersArray.optJSONObject(i) ?: continue
                    add(
                        DiscoveryPeerEntry(
                            ip = obj.optNonNullString("ip"),
                            lanIp = obj.optNonNullString("lan_ip"),
                            name = obj.optNonNullString("name"),
                            os = obj.optNonNullString("os"),
                            port = obj.optInt("port", DEFAULT_VELOX_PORT),
                            online = obj.optBoolean("online", false),
                            userTag = obj.optNonNullString("user_tag"),
                            veloxId = obj.optNonNullString("velox_id"),
                            mac = obj.optNonNullString("mac"),
                            batteryPct = obj.optBatteryPct("bat"),
                            charging = obj.optBoolean("chg", false),
                        ),
                    )
                }
            }
        } ?: emptyList()

        processDiscoveryPayload(
            hostEntry = hostEntry,
            peerEntries = peerEntries,
            senderIp = senderIp,
            measuredRttMs = measuredRttMs,
            selfIps = selfIps,
            selfVeloxId = selfVeloxId,
            selfUserTag = selfUserTag,
            phoneHasTailscale = phoneHasTailscale,
            usbSubnets = usbSubnets,
            confirmedHostsOut = confirmedHostsOut,
            announcedPeersOut = announcedPeersOut,
            learnedSelfIpsOut = learnedSelfIpsOut,
        )
    }

    internal fun processDiscoveryPayload(
        hostEntry: DiscoveryHostEntry?,
        peerEntries: List<DiscoveryPeerEntry>,
        senderIp: String?,
        measuredRttMs: Int?,
        selfIps: Set<String>,
        selfVeloxId: String? = null,
        selfUserTag: String? = null,
        phoneHasTailscale: Boolean,
        usbSubnets: List<UsbTetherSubnet>,
        confirmedHostsOut: MutableList<DiscoveredPeer>,
        announcedPeersOut: MutableList<DiscoveredPeer>,
        learnedSelfIpsOut: MutableSet<String>? = null,
    ) {
        if (hostEntry != null) {
            val rawSenderIp = senderIp?.let(::normalizeIpv4)
            val rawHostIp = hostEntry.ip?.let(::normalizeIpv4)
            val rawLanIp = hostEntry.lanIp?.let(::normalizeIpv4)
            val hostUserTag = VeloxPrefs.sanitizeUserTag(hostEntry.userTag)
            val hostVeloxId = sanitizeVeloxId(hostEntry.veloxId)

            // Reject the entire host descriptor whenever ANY reported IP or cryptographic/tag
            // identity matches this local device (prevents dual-NIC / Tailscale self-echo!).
            val hostIsSelf = (rawSenderIp != null && (rawSenderIp in selfIps || rawSenderIp.startsWith("127."))) ||
                isSelfPeerIdentity(
                    veloxId = hostVeloxId,
                    userTag = hostUserTag,
                    ip = rawHostIp,
                    lanIp = rawLanIp,
                    selfIps = selfIps,
                    selfVeloxId = selfVeloxId,
                    selfUserTag = selfUserTag,
                )

            if (hostIsSelf) {
                rawSenderIp?.let { learnedSelfIpsOut?.add(it) }
                rawHostIp?.let { learnedSelfIpsOut?.add(it) }
                rawLanIp?.let { learnedSelfIpsOut?.add(it) }
            } else {
                val validSenderIp = rawSenderIp?.takeIf { isAllowedDiscoveryIpv4(it) }
                val validHostIp = rawHostIp?.takeIf { isAllowedDiscoveryIpv4(it) }
                val validLanIp = rawLanIp?.takeIf { isAllowedDiscoveryIpv4(it) }
                val reportedVelox = hostEntry.velox
                val reportedOnline = hostEntry.online

                // Prefer direct USB tethering link when available (zero-latency wired path),
                // otherwise prefer proven-reachable Tailscale CGNAT senderIp or upgrade LAN reply
                // to Tailscale IP when Tailscale is active on this phone.
                val candidatePrimary = when {
                    validSenderIp != null && isOnUsbTetheringSubnet(validSenderIp, usbSubnets) -> validSenderIp
                    validSenderIp != null && isTailscaleCgnatIpv4(validSenderIp) -> validSenderIp
                    phoneHasTailscale && validHostIp != null && isTailscaleCgnatIpv4(validHostIp) -> validHostIp
                    validSenderIp != null -> validSenderIp
                    validLanIp != null -> validLanIp
                    else -> validHostIp
                }

                if (candidatePrimary != null) {
                    val secondaryIp = listOfNotNull(validHostIp, validLanIp, validSenderIp)
                        .firstOrNull { it != candidatePrimary }

                    val hostName = sanitizeLabel(hostEntry.name, 64) ?: candidatePrimary
                    val hostOs = sanitizeLabel(hostEntry.os, 24)?.lowercase(Locale.US) ?: "windows"
                    val hostPort = hostEntry.port
                        .takeIf { it in 1..65_535 } ?: DEFAULT_VELOX_PORT
                    val hostMac = VeloxPrefs.normalizeMacAddress(hostEntry.mac)
                    val hostBatteryPct = hostEntry.batteryPct?.takeIf { it in 0..100 }
                    val hostCharging = hostEntry.charging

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
                            veloxId = hostVeloxId,
                            macAddress = hostMac,
                            batteryPct = hostBatteryPct,
                            charging = hostCharging,
                            rttMs = measuredRttMs,
                        ),
                    )
                }
            }
        }

        val limit = minOf(peerEntries.size, MAX_PARSED_PEERS_PER_PACKET)
        for (i in 0 until limit) {
            val obj = peerEntries[i]
            val peerIp = obj.ip?.let(::normalizeIpv4) ?: continue
            val rawPeerLanIp = obj.lanIp?.let(::normalizeIpv4)
            val peerUserTag = VeloxPrefs.sanitizeUserTag(obj.userTag)
            val peerVeloxId = sanitizeVeloxId(obj.veloxId)
            if (isSelfPeerIdentity(
                    veloxId = peerVeloxId,
                    userTag = peerUserTag,
                    ip = peerIp,
                    lanIp = rawPeerLanIp,
                    selfIps = selfIps,
                    selfVeloxId = selfVeloxId,
                    selfUserTag = selfUserTag,
                )
            ) {
                learnedSelfIpsOut?.add(peerIp)
                rawPeerLanIp?.let { learnedSelfIpsOut?.add(it) }
                continue
            }
            if (!isAllowedDiscoveryIpv4(peerIp)) continue

            val peerLanIp = rawPeerLanIp
                ?.takeIf { it != peerIp && isAllowedDiscoveryIpv4(it) }
            val peerName = sanitizeLabel(obj.name, 64) ?: peerIp
            val peerOs = sanitizeLabel(obj.os, 24)?.lowercase(Locale.US) ?: "windows"
            val peerPort = obj.port
                .takeIf { it in 1..65_535 } ?: DEFAULT_VELOX_PORT
            // Never trust third-party "velox":true assertions in peers[]; Round 2 probes verify it.
            val peerOnline = obj.online
            val peerMac = VeloxPrefs.normalizeMacAddress(obj.mac)
            val peerBatteryPct = obj.batteryPct?.takeIf { it in 0..100 }
            val peerCharging = obj.charging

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
                    veloxId = peerVeloxId,
                    macAddress = peerMac,
                    batteryPct = peerBatteryPct,
                    charging = peerCharging,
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

    internal fun mergePeers(
        confirmedHosts: List<DiscoveredPeer>,
        announcedPeers: List<DiscoveredPeer>,
        cachedPeers: List<DiscoveredPeer>,
        selfIps: Set<String>,
        selfVeloxId: String? = null,
        selfUserTag: String? = null,
    ): List<DiscoveredPeer> {
        val slots = ArrayList<PeerSlot>()

        fun findMatchingSlot(ip: String, lanIp: String?, veloxId: String?): PeerSlot? {
            if (veloxId != null) {
                slots.firstOrNull { it.veloxId?.equals(veloxId, ignoreCase = true) == true }
                    ?.let { return it }
            }
            val ipIsTs = isTailscaleCgnatIpv4(ip)
            return slots.firstOrNull { slot ->
                if (veloxId != null &&
                    slot.veloxId != null &&
                    !slot.veloxId.equals(veloxId, ignoreCase = true)
                ) {
                    // Never merge two distinct Velox identities even if they share a private LAN IP.
                    false
                } else if (ipIsTs && isTailscaleCgnatIpv4(slot.ip) && !slot.ip.equals(ip, ignoreCase = true)) {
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
            val cleanUserTag = VeloxPrefs.sanitizeUserTag(peer.userTag)
            val cleanVeloxId = sanitizeVeloxId(peer.veloxId)
            val rawIp = peer.ip.trim().takeIf { it.isNotEmpty() } ?: return
            val rawLanIp = peer.lanIp?.trim()?.takeIf { it.isNotEmpty() }
            if (isSelfPeerIdentity(
                    veloxId = cleanVeloxId,
                    userTag = cleanUserTag,
                    ip = rawIp,
                    lanIp = rawLanIp,
                    selfIps = selfIps,
                    selfVeloxId = selfVeloxId,
                    selfUserTag = selfUserTag,
                )
            ) {
                return
            }
            val cleanIp = rawIp
            val cleanLanIp = rawLanIp?.takeIf { !it.equals(cleanIp, ignoreCase = true) }
            val cleanName = sanitizeLabel(peer.name, 64) ?: cleanIp
            val cleanOs = sanitizeLabel(peer.os, 24)?.lowercase(Locale.US) ?: "windows"
            val cleanPort = peer.port.takeIf { it in 1..65_535 } ?: DEFAULT_VELOX_PORT
            val cleanMac = VeloxPrefs.normalizeMacAddress(peer.macAddress)
            val cleanBatteryPct = peer.batteryPct?.takeIf { it in 0..100 }
            val cleanCharging = cleanBatteryPct != null && peer.charging
            val cleanRttMs = if (authority >= 3) peer.rttMs?.takeIf { it in 0..9_999 } else null
            // Only direct host UDP/mDNS replies (authority >= 3) can assert live Velox availability.
            val liveVelox = authority >= 3 && peer.veloxActive
            val liveOnline = authority >= 2 && (peer.online || liveVelox)

            val existing = findMatchingSlot(cleanIp, cleanLanIp, cleanVeloxId)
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
                        veloxId = cleanVeloxId,
                        macAddress = cleanMac,
                        batteryPct = cleanBatteryPct,
                        charging = cleanCharging,
                        rttMs = cleanRttMs,
                        authority = authority,
                    ),
                )
                return
            }

            existing.veloxActive = existing.veloxActive || liveVelox
            existing.online = existing.online || liveOnline || existing.veloxActive
            if (cleanRttMs != null) {
                val prevRtt = existing.rttMs
                existing.rttMs = if (prevRtt == null) cleanRttMs else minOf(prevRtt, cleanRttMs)
            }
            if (cleanBatteryPct != null && (existing.batteryPct == null || authority >= existing.authority)) {
                existing.batteryPct = cleanBatteryPct
                existing.charging = cleanCharging
            }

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
                if (cleanVeloxId != null) existing.veloxId = cleanVeloxId
                if (cleanMac != null) existing.macAddress = cleanMac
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
                if (existing.veloxId == null && cleanVeloxId != null) {
                    existing.veloxId = cleanVeloxId
                }
                if (existing.macAddress == null && cleanMac != null) {
                    existing.macAddress = cleanMac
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
            .filterNot { slot ->
                isSelfPeerIdentity(
                    veloxId = slot.veloxId,
                    userTag = slot.userTag,
                    ip = slot.ip,
                    lanIp = slot.lanIp,
                    selfIps = selfIps,
                    selfVeloxId = selfVeloxId,
                    selfUserTag = selfUserTag,
                )
            }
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
                    veloxId = slot.veloxId,
                    macAddress = slot.macAddress,
                    batteryPct = slot.batteryPct,
                    charging = slot.charging,
                    rttMs = slot.rttMs,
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

    private fun isExcludedLanInterfaceName(ifNameLower: String): Boolean =
        ifNameLower.startsWith("tailscale") ||
            ifNameLower.startsWith("wg") ||
            ifNameLower.startsWith("tun") ||
            ifNameLower.startsWith("tap") ||
            ifNameLower.startsWith("ppp") ||
            ifNameLower.startsWith("vpn") ||
            ifNameLower.startsWith("rmnet") ||
            ifNameLower.startsWith("ccmni") ||
            ifNameLower.startsWith("lo") ||
            ifNameLower.startsWith("dummy") ||
            ifNameLower.startsWith("ipsec") ||
            ifNameLower.startsWith("v4-")

    private fun isValidLanBroadcastTarget(ip: String?): Boolean =
        ip != null &&
            ip != "0.0.0.0" &&
            !ip.startsWith("127.") &&
            !isTailscaleCgnatIpv4(ip)

    private fun isPrivateLanIpv4(ip: String): Boolean =
        isAllowedDiscoveryIpv4(ip) && !isTailscaleCgnatIpv4(ip)

    private fun isOnSubnet(ipv4: String, networkInt: Int, maskInt: Int): Boolean {
        val ipInt = ipv4ToInt(ipv4) ?: return false
        return (ipInt and maskInt) == networkInt
    }

    private fun collectLanBroadcastInterfaces(selfIps: Set<String>): List<LanBroadcastInterface> {
        val usbResult = ArrayList<LanBroadcastInterface>()
        val lanResult = ArrayList<LanBroadcastInterface>()
        val seenLocalIps = HashSet<String>()

        try {
            val ifaces = NetworkInterface.getNetworkInterfaces()
            while (ifaces != null && ifaces.hasMoreElements()) {
                val iface = ifaces.nextElement() ?: continue
                val ifName = iface.name.orEmpty().lowercase(Locale.US)
                if (isExcludedLanInterfaceName(ifName)) continue

                val isUsbTether = isUsbTetheringInterface(ifName)
                val usable = try {
                    iface.isUp && !iface.isLoopback && (isUsbTether || !iface.isPointToPoint)
                } catch (_: SocketException) {
                    false
                } catch (_: SecurityException) {
                    false
                }
                if (!usable) continue

                for (ifAddr in iface.interfaceAddresses.orEmpty()) {
                    val inet4 = ifAddr?.address as? Inet4Address ?: continue
                    val localIp = extractIpv4FromInetAddress(inet4)?.let(::normalizeIpv4) ?: continue
                    if (!isPrivateLanIpv4(localIp)) continue
                    if (!seenLocalIps.add(localIp)) continue

                    val ipInt = ipv4ToInt(localIp) ?: continue
                    val prefix = ifAddr.networkPrefixLength.toInt().takeIf { it in 8..30 } ?: 24
                    val maskInt = (-1) shl (32 - prefix)
                    val networkInt = ipInt and maskInt

                    val bcastTargets = LinkedHashSet<String>()
                    (ifAddr.broadcast as? Inet4Address)?.hostAddress
                        ?.let(::normalizeIpv4)
                        ?.takeIf(::isValidLanBroadcastTarget)
                        ?.let { bcastTargets.add(it) }
                    computeSubnetBroadcast(localIp, prefix.toShort())
                        ?.takeIf(::isValidLanBroadcastTarget)
                        ?.let { bcastTargets.add(it) }
                    if (bcastTargets.isEmpty()) continue
                    bcastTargets.add(LIMITED_BROADCAST_IP)

                    val entry = LanBroadcastInterface(
                        localAddress = inet4,
                        localIp = localIp,
                        broadcastTargets = bcastTargets,
                        networkInt = networkInt,
                        maskInt = maskInt,
                    )
                    if (isUsbTether) {
                        usbResult.add(entry)
                    } else {
                        lanResult.add(entry)
                    }
                }
            }
        } catch (_: SocketException) {
            // Best-effort LAN interface enumeration.
        } catch (_: SecurityException) {
            // Best-effort LAN interface enumeration.
        } catch (_: NullPointerException) {
            // Best-effort LAN interface enumeration.
        }

        // Fallback for OEMs where NetworkInterface hides Wi-Fi but ConnectivityManager provided selfIps.
        for (rawSelfIp in selfIps) {
            val localIp = normalizeIpv4(rawSelfIp) ?: continue
            if (!isPrivateLanIpv4(localIp) || !seenLocalIps.add(localIp)) continue
            val bytes = parseIpv4Bytes(localIp) ?: continue
            val inet4 = try {
                InetAddress.getByAddress(bytes) as? Inet4Address
            } catch (_: IllegalArgumentException) {
                null
            } ?: continue
            val ipInt = ipv4ToInt(localIp) ?: continue
            val maskInt = (-1) shl 8 // /24 fallback
            val networkInt = ipInt and maskInt
            val bcast = computeSubnetBroadcast(localIp, 24)
                ?.takeIf(::isValidLanBroadcastTarget) ?: continue
            lanResult.add(
                LanBroadcastInterface(
                    localAddress = inet4,
                    localIp = localIp,
                    broadcastTargets = linkedSetOf(bcast, LIMITED_BROADCAST_IP),
                    networkInt = networkInt,
                    maskInt = maskInt,
                ),
            )
        }

        return (usbResult + lanResult).take(MAX_LAN_BROADCAST_SOCKETS)
    }

    private fun collectBroadcastTargets(selfIps: Set<String>): Set<String> {
        val targets = LinkedHashSet<String>()
        val coveredSelfIps = HashSet<String>()
        targets.add(LIMITED_BROADCAST_IP)

        try {
            val ifaces = NetworkInterface.getNetworkInterfaces()
            while (ifaces != null && ifaces.hasMoreElements()) {
                val iface = ifaces.nextElement() ?: continue
                val ifName = iface.name.orEmpty().lowercase(Locale.US)
                if (isExcludedLanInterfaceName(ifName)) {
                    continue
                }
                val isUsbTether = isUsbTetheringInterface(ifName)
                val usable = try {
                    iface.isUp && !iface.isLoopback && (isUsbTether || !iface.isPointToPoint)
                } catch (_: SocketException) {
                    false
                } catch (_: SecurityException) {
                    false
                }
                if (!usable) continue
                for (ifAddr in iface.interfaceAddresses.orEmpty()) {
                    val localIpv4 = (ifAddr?.address as? Inet4Address)?.hostAddress?.let(::normalizeIpv4)
                    if (localIpv4 == null || !isPrivateLanIpv4(localIpv4)) continue
                    var addedForAddr = false
                    (ifAddr.broadcast as? Inet4Address)?.hostAddress
                        ?.let(::normalizeIpv4)
                        ?.takeIf(::isValidLanBroadcastTarget)
                        ?.let {
                            targets.add(it)
                            addedForAddr = true
                        }
                    computeSubnetBroadcast(localIpv4, ifAddr.networkPrefixLength)
                        ?.takeIf(::isValidLanBroadcastTarget)
                        ?.let {
                            targets.add(it)
                            addedForAddr = true
                        }
                    if (addedForAddr) {
                        coveredSelfIps.add(localIpv4)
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

        // Fallback /24 subnet broadcast for RFC1918 LAN self IPs not already enumerated via NetworkInterface.
        for (rawSelfIp in selfIps) {
            val selfIp = normalizeIpv4(rawSelfIp) ?: continue
            if (selfIp in coveredSelfIps || !isPrivateLanIpv4(selfIp)) continue
            computeSubnetBroadcast(selfIp, 24)
                ?.takeIf(::isValidLanBroadcastTarget)
                ?.let { targets.add(it) }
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

    private fun ipv4ToInt(ipv4: String): Int? {
        val bytes = parseIpv4Bytes(ipv4) ?: return null
        return ((bytes[0].toInt() and 0xFF) shl 24) or
            ((bytes[1].toInt() and 0xFF) shl 16) or
            ((bytes[2].toInt() and 0xFF) shl 8) or
            (bytes[3].toInt() and 0xFF)
    }

    private fun computeSubnetBroadcast(ipv4: String, prefixLen: Short): String? {
        val prefix = prefixLen.toInt().takeIf { it in 8..30 } ?: 24
        val ipInt = ipv4ToInt(ipv4) ?: return null
        val mask = (-1) shl (32 - prefix)
        val bcast = ipInt or mask.inv()
        return "${(bcast ushr 24) and 0xFF}.${(bcast ushr 16) and 0xFF}.${(bcast ushr 8) and 0xFF}.${bcast and 0xFF}"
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

    private fun sanitizeVeloxId(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 64) return null
        if (!trimmed.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '-' || it == '_' }) {
            return null
        }
        return trimmed
    }

    private fun JSONObject.optNonNullString(key: String): String? {
        if (!has(key) || isNull(key)) return null
        return optString(key, "").trim().takeIf { it.isNotEmpty() }
    }

    private fun JSONObject.optBatteryPct(key: String): Int? {
        if (!has(key) || isNull(key)) return null
        val value = optInt(key, -1)
        return value.takeIf { it in 0..100 }
    }
}
