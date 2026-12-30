package com.velox.remote.host

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/**
 * Structured outcome of an Android network-bound LAN Wake-on-LAN attempt so callers know
 * honestly whether a real Wi-Fi/Ethernet network was available (zero false positives on 4G/5G).
 */
data class LanWolResult(
    val sentCount: Int,
    val hadWifiOrLanNetwork: Boolean,
    val error: String? = null,
) {
    val sent: Boolean get() = sentCount > 0 && hadWifiOrLanNetwork
}

/**
 * Pure-Android Wake-on-LAN Magic Packet sender that explicitly binds each `DatagramSocket` to
 * every connected `TRANSPORT_WIFI` / `TRANSPORT_ETHERNET` [Network] via [Network.bindSocket]
 * (bypassing cellular default routes and Tailscale/VPN `tun0`), computes real per-interface IPv4
 * subnet broadcast addresses from `LinkAddress.prefixLength`, and transmits 3 spaced bursts
 * (`20ms` interval) across UDP ports `9` and `7`.
 *
 * Zero external dependencies, `0%` background/idle overhead.
 */
object LanWolSender {
    private const val MAGIC_PACKET_LEN = 102
    private const val WOL_PORT_PRIMARY = 9
    private const val WOL_PORT_SECONDARY = 7
    private const val BURST_COUNT = 3
    private const val BURST_DELAY_MS = 20L
    private const val LIMITED_BROADCAST_IP = "255.255.255.255"

    private data class BoundLanSender(
        val socket: DatagramSocket,
        val targets: List<InetSocketAddress>,
    )

    suspend fun sendMagicPacket(
        context: Context,
        mac: String,
        ipHint: String? = null,
    ): LanWolResult = withContext(Dispatchers.IO) {
        val appCtx = context.applicationContext ?: context
        I18n.init(appCtx)

        val macBytes = parseMacBytes(mac)
            ?: return@withContext LanWolResult(
                sentCount = 0,
                hadWifiOrLanNetwork = false,
                error = tr("Indirizzo MAC non valido."),
            )
        val magicPacket = buildMagicPacket(macBytes)

        val cm = appCtx.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            ?: return@withContext LanWolResult(
                sentCount = 0,
                hadWifiOrLanNetwork = false,
                error = tr("Nessuna rete Wi-Fi o LAN attiva."),
            )

        val lanNetworks = collectConnectedWifiOrEthernetNetworks(cm)
        if (lanNetworks.isEmpty()) {
            return@withContext LanWolResult(
                sentCount = 0,
                hadWifiOrLanNetwork = false,
                error = tr("Nessuna rete Wi-Fi o LAN attiva."),
            )
        }

        val parsedHint = parsePrivateOrLinkLocalIpv4Hint(ipHint)
        val boundSenders = ArrayList<BoundLanSender>(lanNetworks.size)
        var lastError: String? = null

        try {
            for (network in lanNetworks) {
                val targets = buildTargetsForNetwork(cm, network, parsedHint)
                if (targets.isEmpty()) continue
                var rawSocket: DatagramSocket? = null
                val ds = try {
                    val sock = DatagramSocket()
                    rawSocket = sock
                    network.bindSocket(sock)
                    sock.broadcast = true
                    sock
                } catch (e: IOException) {
                    runCatching { rawSocket?.close() }
                    lastError = e.message ?: "bindSocket failed"
                    null
                } catch (e: SecurityException) {
                    runCatching { rawSocket?.close() }
                    lastError = e.message ?: "bindSocket denied"
                    null
                } catch (e: RuntimeException) {
                    runCatching { rawSocket?.close() }
                    lastError = e.message ?: "socket init failed"
                    null
                } ?: continue
                boundSenders.add(BoundLanSender(socket = ds, targets = targets))
            }

            if (boundSenders.isEmpty()) {
                return@withContext LanWolResult(
                    sentCount = 0,
                    hadWifiOrLanNetwork = true,
                    error = lastError ?: tr("Invio Magic Packet LAN non riuscito."),
                )
            }

            var sentCount = 0
            for (burst in 0 until BURST_COUNT) {
                if (burst > 0) {
                    delay(BURST_DELAY_MS)
                }
                for (sender in boundSenders) {
                    for (target in sender.targets) {
                        try {
                            val dp = DatagramPacket(magicPacket, magicPacket.size, target)
                            sender.socket.send(dp)
                            sentCount += 1
                        } catch (e: IOException) {
                            lastError = e.message ?: "UDP send failed"
                        } catch (e: SecurityException) {
                            lastError = e.message ?: "UDP send denied"
                        } catch (e: RuntimeException) {
                            lastError = e.message ?: "UDP send error"
                        }
                    }
                }
            }

            if (sentCount > 0) {
                LanWolResult(
                    sentCount = sentCount,
                    hadWifiOrLanNetwork = true,
                    error = null,
                )
            } else {
                LanWolResult(
                    sentCount = 0,
                    hadWifiOrLanNetwork = true,
                    error = lastError ?: tr("Invio Magic Packet LAN non riuscito."),
                )
            }
        } finally {
            for (sender in boundSenders) {
                try {
                    sender.socket.close()
                } catch (_: RuntimeException) {
                    // Best-effort close.
                }
            }
        }
    }

    internal fun parseMacBytes(raw: String): ByteArray? {
        val canonical = VeloxPrefs.normalizeMacAddress(raw) ?: return null
        val out = ByteArray(6)
        for (i in 0 until 6) {
            val base = i * 3
            val v = canonical.substring(base, base + 2).toIntOrNull(16) ?: return null
            out[i] = v.toByte()
        }
        return out
    }

    internal fun buildMagicPacket(macBytes: ByteArray): ByteArray {
        val packet = ByteArray(MAGIC_PACKET_LEN)
        for (i in 0 until 6) {
            packet[i] = 0xFF.toByte()
        }
        for (rep in 0 until 16) {
            val offset = 6 + rep * 6
            for (j in 0 until 6) {
                packet[offset + j] = macBytes[j]
            }
        }
        return packet
    }

    private fun collectConnectedWifiOrEthernetNetworks(cm: ConnectivityManager): List<Network> {
        val candidates = LinkedHashSet<Network>()
        try {
            cm.activeNetwork?.let { candidates.add(it) }
        } catch (_: SecurityException) {
            // Fall through to allNetworks.
        } catch (_: RuntimeException) {
            // Ignore platform quirk.
        }
        @Suppress("DEPRECATION")
        try {
            cm.allNetworks.forEach { net ->
                if (net != null) {
                    candidates.add(net)
                }
            }
        } catch (_: SecurityException) {
            // Best-effort enumeration.
        } catch (_: RuntimeException) {
            // Best-effort enumeration.
        }

        val usable = ArrayList<Network>(candidates.size)
        for (net in candidates) {
            val caps = try {
                cm.getNetworkCapabilities(net)
            } catch (_: SecurityException) {
                null
            } catch (_: RuntimeException) {
                null
            } ?: continue

            val isWifiOrEth = caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
                caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
            if (!isWifiOrEth) continue
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue
            if (caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) continue

            val linkProps = try {
                cm.getLinkProperties(net)
            } catch (_: SecurityException) {
                null
            } catch (_: RuntimeException) {
                null
            } ?: continue

            val hasLanIpv4 = linkProps.linkAddresses.any { linkAddr ->
                val v4 = linkAddr.address as? Inet4Address ?: return@any false
                isAllowedLanIpv4(v4)
            }
            if (hasLanIpv4) {
                usable.add(net)
            }
        }
        return usable
    }

    private fun buildTargetsForNetwork(
        cm: ConnectivityManager,
        network: Network,
        ipHint: Inet4Address?,
    ): List<InetSocketAddress> {
        val targets = ArrayList<InetSocketAddress>(10)
        val seen = HashSet<String>()

        fun addTarget(addr: InetAddress, port: Int) {
            val host = addr.hostAddress ?: return
            val key = "$host:$port"
            if (seen.add(key)) {
                targets.add(InetSocketAddress(addr, port))
            }
        }

        val limitedBcast = try {
            InetAddress.getByName(LIMITED_BROADCAST_IP)
        } catch (_: IOException) {
            null
        }
        if (limitedBcast != null) {
            addTarget(limitedBcast, WOL_PORT_PRIMARY)
            addTarget(limitedBcast, WOL_PORT_SECONDARY)
        }

        val linkProps = try {
            cm.getLinkProperties(network)
        } catch (_: SecurityException) {
            null
        } catch (_: RuntimeException) {
            null
        }
        if (linkProps != null) {
            for (linkAddr in linkProps.linkAddresses) {
                val v4 = linkAddr.address as? Inet4Address ?: continue
                if (!isAllowedLanIpv4(v4)) continue
                val subnetBcast = computeIpv4SubnetBroadcast(v4, linkAddr.prefixLength)
                if (subnetBcast != null) {
                    addTarget(subnetBcast, WOL_PORT_PRIMARY)
                    addTarget(subnetBcast, WOL_PORT_SECONDARY)
                }
            }
        }

        if (ipHint != null && isAllowedLanIpv4(ipHint)) {
            val hintBcast = computeIpv4SubnetBroadcast(ipHint, 24)
            if (hintBcast != null) {
                addTarget(hintBcast, WOL_PORT_PRIMARY)
                addTarget(hintBcast, WOL_PORT_SECONDARY)
            }
            addTarget(ipHint, WOL_PORT_PRIMARY)
        }

        return targets
    }

    internal fun computeIpv4SubnetBroadcast(addr: Inet4Address, prefixLength: Int): Inet4Address? {
        if (prefixLength !in 1..31) return null
        val ipInt = ipv4BytesToInt(addr.address) ?: return null
        if (!isAllowedLanIpv4Int(ipInt)) return null
        val maskInt = (-1) shl (32 - prefixLength)
        val bcastInt = ipInt or maskInt.inv()
        if (!isAllowedLanIpv4Int(bcastInt)) return null
        val bytes = byteArrayOf(
            ((bcastInt ushr 24) and 0xFF).toByte(),
            ((bcastInt ushr 16) and 0xFF).toByte(),
            ((bcastInt ushr 8) and 0xFF).toByte(),
            (bcastInt and 0xFF).toByte(),
        )
        return try {
            InetAddress.getByAddress(bytes) as? Inet4Address
        } catch (_: IOException) {
            null
        }
    }

    internal fun parsePrivateOrLinkLocalIpv4Hint(raw: String?): Inet4Address? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.any { it.isISOControl() }) return null
        val hostPart = trimmed.substringBefore(':').trim()
        val parts = hostPart.split('.')
        if (parts.size != 4) return null
        val bytes = ByteArray(4)
        for (i in 0 until 4) {
            val part = parts[i]
            if (part.isEmpty() || part.length > 3 || !part.all { it.isDigit() }) return null
            val v = part.toIntOrNull() ?: return null
            if (v !in 0..255) return null
            bytes[i] = v.toByte()
        }
        val ipInt = ipv4BytesToInt(bytes) ?: return null
        if (!isAllowedLanIpv4Int(ipInt)) return null
        return try {
            InetAddress.getByAddress(bytes) as? Inet4Address
        } catch (_: IOException) {
            null
        }
    }

    private fun isAllowedLanIpv4(addr: Inet4Address): Boolean {
        val ipInt = ipv4BytesToInt(addr.address) ?: return false
        return isAllowedLanIpv4Int(ipInt)
    }

    private fun ipv4BytesToInt(bytes: ByteArray): Int? {
        if (bytes.size != 4) return null
        return ((bytes[0].toInt() and 0xFF) shl 24) or
            ((bytes[1].toInt() and 0xFF) shl 16) or
            ((bytes[2].toInt() and 0xFF) shl 8) or
            (bytes[3].toInt() and 0xFF)
    }

    private fun isAllowedLanIpv4Int(ipInt: Int): Boolean {
        val b0 = (ipInt ushr 24) and 0xFF
        val b1 = (ipInt ushr 16) and 0xFF
        return b0 == 10 ||
            (b0 == 172 && b1 in 16..31) ||
            (b0 == 192 && b1 == 168) ||
            (b0 == 169 && b1 == 254)
    }
}
