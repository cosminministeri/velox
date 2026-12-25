package com.velox.remote.bridge

import android.content.Context
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.security.SecureRandom
import java.util.Locale

data class SavedFriend(
    val veloxId: String,
    val name: String,
    val certSha256: String,
    val friendSecret: String,
    val access: String = "ask_approval",
    val os: String = "windows",
    val port: Int = 47984,
    val lanIp: String? = null,
    val publicEndpoint: String? = null,
    val tailscaleIp: String? = null,
    val signalingServer: String? = null,
) {
    override fun toString(): String =
        "SavedFriend(veloxId=$veloxId, name=$name, access=$access, os=$os, port=$port)"
}

data class SavedHostEndpoint(
    val host: String,
    val port: Int,
    val certSha256: String?,
    val codecName: String?,
    val profileName: String?,
)

data class DiscoveredPeer(
    val name: String,
    val ip: String,
    val lanIp: String? = null,
    val os: String = "windows",
    val port: Int = 47984,
    val online: Boolean = false,
    val veloxActive: Boolean = false,
)

/**
 * Private on-device persistence for unattended personal access keys, discovered peers,
 * optional Tailscale API key, and last-connected endpoint.
 */
object VeloxPrefs {
    private val peersLock = Any()
    private val friendsLock = Any()
    private val peerIdLock = Any()
    private const val PREFS_NAME = "velox_device_prefs"
    private const val KEY_PERSONAL_ACCESS_KEY = "personal_access_key"
    private const val KEY_LAST_HOST = "last_host"
    private const val KEY_LAST_PORT = "last_port"
    private const val KEY_LAST_CERT_PIN = "last_cert_pin"
    private const val KEY_LAST_CODEC = "last_codec"
    private const val KEY_PREFERRED_CODEC = "preferred_codec"
    private const val KEY_LAST_PROFILE = "last_profile"
    private const val KEY_SAVED_PEERS = "saved_discovered_peers"
    private const val KEY_SAVED_FRIENDS = "saved_friends"
    private const val KEY_SIGNALING_SERVER = "signaling_server"
    private const val KEY_PHONE_HOST_CERT_SHA256 = "phone_host_cert_sha256"
    private const val KEY_CLIENT_PEER_ID = "client_peer_id"
    private const val KEY_TAILSCALE_API_KEY = "tailscale_api_key"
    private const val KEY_GITHUB_TOKEN = "github_token"
    private const val KEY_STATS_HUD_ENABLED = "stats_hud_enabled"
    private const val MAX_SAVED_PEERS = 32
    private const val MAX_SAVED_FRIENDS = 64
    private const val DEFAULT_PORT = 47984
    const val DEFAULT_SIGNALING_PORT = 47985
    const val CODEC_H264 = "h264"
    const val CODEC_HEVC = "hevc"

    fun normalizePreferredCodec(raw: String?): String =
        when (raw?.trim()?.lowercase(Locale.US)) {
            CODEC_HEVC, "h265", "h.265" -> CODEC_HEVC
            else -> CODEC_H264
        }

    fun getPreferredCodec(context: Context): String {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizePreferredCodec(prefs.getString(KEY_PREFERRED_CODEC, null))
    }

    fun savePreferredCodec(context: Context, codec: String): String {
        val normalized = normalizePreferredCodec(codec)
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().putString(KEY_PREFERRED_CODEC, normalized).apply()
        return normalized
    }

    fun isStatsHudEnabled(context: Context): Boolean {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_STATS_HUD_ENABLED, true)
    }

    fun setStatsHudEnabled(context: Context, enabled: Boolean) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().putBoolean(KEY_STATS_HUD_ENABLED, enabled).apply()
    }

    fun normalizeAccessKey(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length < 4 || trimmed.length > 64) return null
        if (trimmed.any { it.isISOControl() }) return null
        return trimmed
    }

    fun normalizeTailscaleApiKey(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length < 8 || trimmed.length > 160) return null
        if (trimmed.any { it.isISOControl() || it.isWhitespace() }) return null
        return trimmed
    }

    fun normalizeGitHubToken(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length < 8 || trimmed.length > 200) return null
        if (trimmed.any { it.isISOControl() || it.isWhitespace() }) return null
        return trimmed
    }

    /**
     * Validates and normalizes a P2P signaling server address to `host:port` (or `[ipv6]:port`).
     * Returns `null` if blank or malformed (whitespace, control chars, URI delimiters, invalid port).
     */
    fun normalizeSignalingServer(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 256) return null
        if (trimmed.any {
                it.isISOControl() || it.isWhitespace() || it == '/' || it == '?' || it == '#' || it == '@'
            }
        ) {
            return null
        }

        if (trimmed.startsWith('[')) {
            val close = trimmed.indexOf(']')
            if (close <= 1) return null
            val host = trimmed.substring(1, close)
            if (host.isEmpty() || !host.contains(':')) return null
            val tail = trimmed.substring(close + 1)
            val port = when {
                tail.isEmpty() -> DEFAULT_SIGNALING_PORT
                tail.startsWith(':') -> {
                    val portStr = tail.drop(1)
                    if (portStr.isEmpty() || !portStr.all { it in '0'..'9' }) return null
                    portStr.toIntOrNull()?.takeIf { it in 1..65_535 } ?: return null
                }

                else -> return null
            }
            return "[$host]:$port"
        }

        val colonCount = trimmed.count { it == ':' }
        if (colonCount > 1) return null
        if (colonCount == 1) {
            val idx = trimmed.indexOf(':')
            val host = trimmed.substring(0, idx)
            val portStr = trimmed.substring(idx + 1)
            if (host.isEmpty() || portStr.isEmpty() || !portStr.all { it in '0'..'9' }) return null
            val port = portStr.toIntOrNull()?.takeIf { it in 1..65_535 } ?: return null
            return "$host:$port"
        }
        return "$trimmed:$DEFAULT_SIGNALING_PORT"
    }

    fun getSignalingServer(context: Context): String {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizeSignalingServer(prefs.getString(KEY_SIGNALING_SERVER, null)).orEmpty()
    }

    fun saveSignalingServer(context: Context, addr: String): String {
        val normalized = normalizeSignalingServer(addr)
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().apply {
            if (normalized != null) {
                putString(KEY_SIGNALING_SERVER, normalized)
            } else {
                remove(KEY_SIGNALING_SERVER)
            }
        }.apply()
        return normalized.orEmpty()
    }

    fun getPhoneHostCertSha256(context: Context): String? {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return sanitizeFingerprint(prefs.getString(KEY_PHONE_HOST_CERT_SHA256, null))
    }

    fun savePhoneHostCertSha256(context: Context, certSha256: String?): String? {
        val normalized = sanitizeFingerprint(certSha256) ?: return null
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().putString(KEY_PHONE_HOST_CERT_SHA256, normalized).apply()
        return normalized
    }

    fun getOrCreateClientPeerId(context: Context): String = synchronized(peerIdLock) {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val existing = sanitizeVeloxId(prefs.getString(KEY_CLIENT_PEER_ID, null))
        if (existing != null) return existing
        val bytes = ByteArray(4)
        SecureRandom().nextBytes(bytes)
        val hex = buildString(8) {
            for (b in bytes) {
                append(String.format(Locale.US, "%02X", b.toInt() and 0xFF))
            }
        }
        val generated = "VLX-${hex.substring(0, 4)}-${hex.substring(4, 8)}"
        prefs.edit().putString(KEY_CLIENT_PEER_ID, generated).apply()
        generated
    }

    fun getSavedFriends(context: Context): List<SavedFriend> = synchronized(friendsLock) {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val raw = prefs.getString(KEY_SAVED_FRIENDS, null)?.trim().orEmpty()
        if (raw.isEmpty()) return emptyList()
        val array = try {
            JSONArray(raw)
        } catch (_: JSONException) {
            return emptyList()
        }
        val out = ArrayList<SavedFriend>(minOf(array.length(), MAX_SAVED_FRIENDS))
        val seenIds = HashSet<String>()
        val limit = minOf(array.length(), MAX_SAVED_FRIENDS)
        for (i in 0 until limit) {
            val obj = array.optJSONObject(i) ?: continue
            val candidate = SavedFriend(
                veloxId = obj.optNonNullString("veloxId") ?: continue,
                name = obj.optNonNullString("name") ?: "",
                certSha256 = obj.optNonNullString("certSha256") ?: continue,
                friendSecret = obj.optNonNullString("friendSecret") ?: continue,
                access = obj.optNonNullString("access") ?: "ask_approval",
                os = obj.optNonNullString("os") ?: "windows",
                port = obj.optInt("port", DEFAULT_PORT),
                lanIp = obj.optNonNullString("lanIp"),
                publicEndpoint = obj.optNonNullString("publicEndpoint"),
                tailscaleIp = obj.optNonNullString("tailscaleIp"),
                signalingServer = obj.optNonNullString("signalingServer"),
            )
            val sanitized = sanitizeFriend(candidate) ?: continue
            if (seenIds.add(sanitized.veloxId.lowercase(Locale.US))) {
                out.add(sanitized)
            }
        }
        out
    }

    private fun accessRank(access: String): Int = when (access.trim().lowercase(Locale.US)) {
        "unattended" -> 3
        "ask_approval", "ask" -> 2
        else -> 1
    }

    private fun isLocalGuestInvite(friend: SavedFriend): Boolean =
        friend.veloxId.startsWith("INV-", ignoreCase = true) ||
            friend.os.equals("invite", ignoreCase = true)

    fun upsertSavedFriend(context: Context, friend: SavedFriend): List<SavedFriend> =
        synchronized(friendsLock) {
            val existing = getSavedFriends(context)
            val sanitized = sanitizeFriend(friend) ?: return existing
            val incomingIsInvite = isLocalGuestInvite(sanitized)
            val incomingRank = accessRank(sanitized.access)
            val updated = ArrayList<SavedFriend>(minOf(existing.size + 1, MAX_SAVED_FRIENDS))
            var replaced = false
            for (item in existing) {
                if (item.veloxId.equals(sanitized.veloxId, ignoreCase = true)) {
                    updated.add(sanitized)
                    replaced = true
                    continue
                }
                // If saving a full "Libero" (unattended) remote device, drop superseded duplicate
                // remote entries for the exact same physical device (by cert, unique Tailscale IP, or name;
                // never solely by private RFC1918 LAN IP which can collide across separate home networks).
                if (!incomingIsInvite && sanitized.access.equals("unattended", ignoreCase = true) && !isLocalGuestInvite(item)) {
                    val sameCert = item.certSha256.equals(sanitized.certSha256, ignoreCase = true)
                    val sameTs = !item.tailscaleIp.isNullOrBlank() &&
                        item.tailscaleIp.equals(sanitized.tailscaleIp, ignoreCase = true)
                    val sameName = item.name.trim().equals(sanitized.name.trim(), ignoreCase = true)
                    if ((sameCert || sameTs || sameName) && accessRank(item.access) <= incomingRank) {
                        continue
                    }
                }
                updated.add(item)
            }
            if (!replaced) {
                updated.add(0, sanitized)
            }
            val capped = if (updated.size > MAX_SAVED_FRIENDS) {
                updated.subList(0, MAX_SAVED_FRIENDS).toList()
            } else {
                updated
            }
            persistFriendsLocked(context, capped)
            capped
        }

    fun removeSavedFriend(context: Context, veloxId: String): List<SavedFriend> =
        synchronized(friendsLock) {
            val cleanId = veloxId.trim()
            val existing = getSavedFriends(context)
            if (cleanId.isEmpty()) return existing
            val remaining = existing.filterNot { it.veloxId.equals(cleanId, ignoreCase = true) }
            if (remaining.size != existing.size) {
                persistFriendsLocked(context, remaining)
            }
            remaining
        }

    fun getPersonalAccessKey(context: Context): String? {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizeAccessKey(prefs.getString(KEY_PERSONAL_ACCESS_KEY, null))
    }

    fun savePersonalAccessKey(context: Context, raw: String?): String? {
        val normalized = normalizeAccessKey(raw)
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().apply {
            if (normalized != null) {
                putString(KEY_PERSONAL_ACCESS_KEY, normalized)
            } else {
                remove(KEY_PERSONAL_ACCESS_KEY)
            }
        }.apply()
        return normalized
    }

    fun getTailscaleApiKey(context: Context): String? {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizeTailscaleApiKey(prefs.getString(KEY_TAILSCALE_API_KEY, null))
    }

    fun saveTailscaleApiKey(context: Context, key: String?): String? {
        val normalized = normalizeTailscaleApiKey(key)
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().apply {
            if (normalized != null) {
                putString(KEY_TAILSCALE_API_KEY, normalized)
            } else {
                remove(KEY_TAILSCALE_API_KEY)
            }
        }.apply()
        return normalized
    }

    fun getGitHubToken(context: Context): String? {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizeGitHubToken(prefs.getString(KEY_GITHUB_TOKEN, null))
    }

    fun saveGitHubToken(context: Context, token: String?): String? {
        val normalized = normalizeGitHubToken(token)
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().apply {
            if (normalized != null) {
                putString(KEY_GITHUB_TOKEN, normalized)
            } else {
                remove(KEY_GITHUB_TOKEN)
            }
        }.apply()
        return normalized
    }

    fun getSavedPeers(context: Context): List<DiscoveredPeer> = synchronized(peersLock) {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val raw = prefs.getString(KEY_SAVED_PEERS, null)?.trim().orEmpty()
        if (raw.isEmpty()) return emptyList()
        val array = try {
            JSONArray(raw)
        } catch (_: JSONException) {
            return emptyList()
        }
        val out = ArrayList<DiscoveredPeer>(minOf(array.length(), MAX_SAVED_PEERS))
        val seenIps = HashSet<String>()
        val limit = minOf(array.length(), MAX_SAVED_PEERS)
        for (i in 0 until limit) {
            val obj = array.optJSONObject(i) ?: continue
            val ip = obj.optNonNullString("ip") ?: continue
            val sanitized = sanitizePeer(
                DiscoveredPeer(
                    name = obj.optNonNullString("name") ?: ip,
                    ip = ip,
                    lanIp = obj.optNonNullString("lanIp"),
                    os = obj.optNonNullString("os") ?: "windows",
                    port = obj.optInt("port", DEFAULT_PORT),
                    online = false,
                    veloxActive = false,
                ),
            ) ?: continue
            if (seenIps.add(sanitized.ip.lowercase(Locale.US))) {
                out.add(sanitized)
            }
        }
        out
    }

    fun savePeers(context: Context, peers: List<DiscoveredPeer>) = synchronized(peersLock) {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val seenIps = HashSet<String>()
        val array = JSONArray()
        for (peer in peers) {
            if (array.length() >= MAX_SAVED_PEERS) break
            val sanitized = sanitizePeer(peer) ?: continue
            if (!seenIps.add(sanitized.ip.lowercase(Locale.US))) continue
            val obj = JSONObject()
                .put("name", sanitized.name)
                .put("ip", sanitized.ip)
                .put("os", sanitized.os)
                .put("port", sanitized.port)
            if (sanitized.lanIp != null) {
                obj.put("lanIp", sanitized.lanIp)
            }
            array.put(obj)
        }
        prefs.edit().apply {
            if (array.length() > 0) {
                putString(KEY_SAVED_PEERS, array.toString())
            } else {
                remove(KEY_SAVED_PEERS)
            }
        }.apply()
    }

    fun upsertConnectedPeer(context: Context, host: String, port: Int) = synchronized(peersLock) {
        val cleanHost = sanitizeHostToken(host) ?: return
        val cleanPort = port.takeIf { it in 1..65_535 } ?: DEFAULT_PORT
        val existing = getSavedPeers(context)
        val updated = ArrayList<DiscoveredPeer>(existing.size + 1)
        var matched = false
        for (peer in existing) {
            if (peer.ip.equals(cleanHost, ignoreCase = true)) {
                updated.add(peer.copy(port = cleanPort))
                matched = true
            } else if (peer.lanIp?.equals(cleanHost, ignoreCase = true) == true) {
                updated.add(peer)
                matched = true
            } else {
                updated.add(peer)
            }
        }
        if (!matched) {
            updated.add(
                0,
                DiscoveredPeer(
                    name = cleanHost,
                    ip = cleanHost,
                    lanIp = null,
                    os = "windows",
                    port = cleanPort,
                    online = false,
                    veloxActive = false,
                ),
            )
        }
        savePeers(context, updated)
    }

    fun getLastHost(context: Context): SavedHostEndpoint? {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val host = prefs.getString(KEY_LAST_HOST, null)?.trim().orEmpty()
        if (host.isEmpty()) return null
        val port = prefs.getInt(KEY_LAST_PORT, DEFAULT_PORT).takeIf { it in 1..65_535 } ?: DEFAULT_PORT
        val certPin = prefs.getString(KEY_LAST_CERT_PIN, null)?.trim()?.takeIf { it.length == 64 }
        val codec = prefs.getString(KEY_LAST_CODEC, null)?.trim()?.takeIf { it.isNotEmpty() }
        val profile = prefs.getString(KEY_LAST_PROFILE, null)?.trim()?.takeIf { it.isNotEmpty() }
        return SavedHostEndpoint(
            host = host,
            port = port,
            certSha256 = certPin,
            codecName = codec,
            profileName = profile,
        )
    }

    fun saveLastHost(context: Context, endpoint: SavedHostEndpoint) {
        val trimmedHost = endpoint.host.trim()
        if (trimmedHost.isEmpty()) return
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit()
            .putString(KEY_LAST_HOST, trimmedHost)
            .putInt(KEY_LAST_PORT, endpoint.port.coerceIn(1, 65_535))
            .putString(KEY_LAST_CERT_PIN, endpoint.certSha256?.trim().orEmpty())
            .putString(KEY_LAST_CODEC, endpoint.codecName.orEmpty())
            .putString(KEY_LAST_PROFILE, endpoint.profileName.orEmpty())
            .apply()
    }

    private fun persistFriendsLocked(context: Context, friends: List<SavedFriend>) {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val array = JSONArray()
        for (friend in friends.take(MAX_SAVED_FRIENDS)) {
            val obj = JSONObject()
                .put("veloxId", friend.veloxId)
                .put("name", friend.name)
                .put("certSha256", friend.certSha256)
                .put("friendSecret", friend.friendSecret)
                .put("access", friend.access)
                .put("os", friend.os)
                .put("port", friend.port)
            friend.lanIp?.let { obj.put("lanIp", it) }
            friend.publicEndpoint?.let { obj.put("publicEndpoint", it) }
            friend.tailscaleIp?.let { obj.put("tailscaleIp", it) }
            friend.signalingServer?.let { obj.put("signalingServer", it) }
            array.put(obj)
        }
        prefs.edit().apply {
            if (array.length() > 0) {
                putString(KEY_SAVED_FRIENDS, array.toString())
            } else {
                remove(KEY_SAVED_FRIENDS)
            }
        }.apply()
    }

    private fun sanitizeVeloxId(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 64) return null
        if (!trimmed.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '-' || it == '_' }) {
            return null
        }
        return trimmed
    }

    private fun sanitizeFingerprint(raw: String?): String? {
        val trimmed = raw?.trim()?.lowercase(Locale.US).orEmpty()
        if (trimmed.length != 64) return null
        if (!trimmed.all { it in '0'..'9' || it in 'a'..'f' }) return null
        return trimmed
    }

    private fun sanitizeFriendSecret(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length < 4 || trimmed.length > 128) return null
        if (trimmed.any { it.isISOControl() || it.isWhitespace() }) return null
        return trimmed
    }

    private fun sanitizeEndpointToken(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 256) return null
        if (trimmed.any {
                it.isISOControl() || it.isWhitespace() || it == '/' || it == '?' || it == '#' || it == '@'
            }
        ) {
            return null
        }
        return trimmed
    }

    private fun normalizeFriendAccess(raw: String?): String =
        when (raw?.trim()?.lowercase(Locale.US)) {
            "unattended" -> "unattended"
            "view_only", "viewonly" -> "view_only"
            else -> "ask_approval"
        }

    private fun sanitizeFriend(friend: SavedFriend): SavedFriend? {
        val cleanId = sanitizeVeloxId(friend.veloxId) ?: return null
        val cleanCert = sanitizeFingerprint(friend.certSha256) ?: return null
        val cleanSecret = sanitizeFriendSecret(friend.friendSecret) ?: return null
        val cleanName = sanitizeLabel(friend.name, 128) ?: cleanId
        val cleanOs = sanitizeLabel(friend.os, 32)?.lowercase(Locale.US) ?: "windows"
        val cleanPort = friend.port.takeIf { it in 1..65_535 } ?: DEFAULT_PORT
        return SavedFriend(
            veloxId = cleanId,
            name = cleanName,
            certSha256 = cleanCert,
            friendSecret = cleanSecret,
            access = normalizeFriendAccess(friend.access),
            os = cleanOs,
            port = cleanPort,
            lanIp = sanitizeEndpointToken(friend.lanIp),
            publicEndpoint = sanitizeEndpointToken(friend.publicEndpoint),
            tailscaleIp = sanitizeEndpointToken(friend.tailscaleIp),
            signalingServer = friend.signalingServer?.let {
                normalizeSignalingServer(it) ?: sanitizeEndpointToken(it)
            },
        )
    }

    private fun sanitizeHostToken(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 64) return null
        if (trimmed.any { it.isISOControl() || it.isWhitespace() }) return null
        return trimmed
    }

    private fun sanitizeLabel(raw: String?, maxLen: Int): String? {
        val cleaned = raw?.trim()
            ?.filterNot { it.isISOControl() }
            ?.take(maxLen)
            ?.trim()
            .orEmpty()
        return cleaned.takeIf { it.isNotEmpty() }
    }

    private fun sanitizePeer(peer: DiscoveredPeer): DiscoveredPeer? {
        val cleanIp = sanitizeHostToken(peer.ip) ?: return null
        val cleanName = sanitizeLabel(peer.name, 64) ?: cleanIp
        val cleanLanIp = sanitizeHostToken(peer.lanIp)
            ?.takeUnless { it.equals(cleanIp, ignoreCase = true) }
        val cleanOs = sanitizeLabel(peer.os, 24)?.lowercase(Locale.US) ?: "windows"
        val cleanPort = peer.port.takeIf { it in 1..65_535 } ?: DEFAULT_PORT
        return DiscoveredPeer(
            name = cleanName,
            ip = cleanIp,
            lanIp = cleanLanIp,
            os = cleanOs,
            port = cleanPort,
            online = peer.online,
            veloxActive = peer.veloxActive,
        )
    }

    private fun JSONObject.optNonNullString(key: String): String? {
        if (!has(key) || isNull(key)) return null
        return optString(key, "").trim().takeIf { it.isNotEmpty() }
    }
}
