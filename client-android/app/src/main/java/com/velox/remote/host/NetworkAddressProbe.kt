package com.velox.remote.host

import java.net.Inet4Address
import java.net.NetworkInterface
import java.net.SocketException
import java.util.Locale

/**
 * Pure network-interface probe for discovering active, non-loopback local IPv4 addresses.
 *
 * Intended to be invoked off the main thread (e.g., on `Dispatchers.IO`).
 */
fun discoverLocalIpv4Addresses(): List<String> = NetworkAddressProbe.discoverLocalIpv4Addresses()

object NetworkAddressProbe {

    private val EXCLUDED_INTERFACE_PREFIXES = listOf(
        "rmnet",
        "v4-rmnet",
        "ccmni",
        "pdp",
        "dummy",
        "clat",
        "tun",
        "ppp",
        "sit",
        "ip6tnl",
        "lo",
    )

    private data class CandidateAddress(
        val address: String,
        val priority: Int,
    )

    fun discoverLocalIpv4Addresses(): List<String> {
        val interfaces = try {
            NetworkInterface.getNetworkInterfaces()
        } catch (_: SocketException) {
            return emptyList()
        } catch (_: SecurityException) {
            return emptyList()
        } catch (_: NullPointerException) {
            return emptyList()
        } ?: return emptyList()

        val candidates = mutableListOf<CandidateAddress>()
        while (interfaces.hasMoreElements()) {
            val networkInterface = interfaces.nextElement() ?: continue
            val interfaceName = networkInterface.name.orEmpty().lowercase(Locale.US)
            if (EXCLUDED_INTERFACE_PREFIXES.any { interfaceName.startsWith(it) }) {
                continue
            }

            val isOverlayVpnInterface = interfaceName.startsWith("tailscale") ||
                interfaceName.startsWith("wg")

            val isActiveUsable = try {
                networkInterface.isUp &&
                    !networkInterface.isLoopback &&
                    !networkInterface.isVirtual &&
                    (isOverlayVpnInterface || !networkInterface.isPointToPoint)
            } catch (_: SocketException) {
                false
            } catch (_: SecurityException) {
                false
            } catch (_: NullPointerException) {
                false
            }
            if (!isActiveUsable) continue

            val isPreferredLanInterface = interfaceName.startsWith("wlan") ||
                interfaceName.startsWith("eth") ||
                interfaceName.startsWith("en") ||
                interfaceName.startsWith("ap") ||
                interfaceName.startsWith("swlan")

            val addresses = try {
                networkInterface.inetAddresses
            } catch (_: SecurityException) {
                null
            } catch (_: NullPointerException) {
                null
            } ?: continue

            while (addresses.hasMoreElements()) {
                val inetAddress = addresses.nextElement() ?: continue
                if (inetAddress !is Inet4Address) continue
                if (inetAddress.isLoopbackAddress ||
                    inetAddress.isLinkLocalAddress ||
                    inetAddress.isAnyLocalAddress ||
                    inetAddress.isMulticastAddress
                ) {
                    continue
                }
                val hostAddress = inetAddress.hostAddress?.trim().orEmpty()
                if (hostAddress.isEmpty()) continue

                val priority = when {
                    isPreferredLanInterface && inetAddress.isSiteLocalAddress -> 0
                    inetAddress.isSiteLocalAddress -> 1
                    isPreferredLanInterface -> 2
                    isOverlayVpnInterface -> 3
                    else -> 4
                }
                candidates += CandidateAddress(address = hostAddress, priority = priority)
            }
        }

        return candidates
            .sortedWith(compareBy<CandidateAddress> { it.priority }.thenBy { it.address })
            .map { it.address }
            .distinct()
    }
}
