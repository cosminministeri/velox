package com.velox.remote.bridge

import android.content.Context
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.util.Locale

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
    private const val PREFS_NAME = "velox_device_prefs"
    private const val KEY_PERSONAL_ACCESS_KEY = "personal_access_key"
    private const val KEY_LAST_HOST = "last_host"
    private const val KEY_LAST_PORT = "last_port"
    private const val KEY_LAST_CERT_PIN = "last_cert_pin"
    private const val KEY_LAST_CODEC = "last_codec"
    private const val KEY_LAST_PROFILE = "last_profile"
    private const val KEY_SAVED_PEERS = "saved_discovered_peers"
    private const val KEY_TAILSCALE_API_KEY = "tailscale_api_key"
    private const val KEY_GITHUB_TOKEN = "github_token"
    private const val MAX_SAVED_PEERS = 32
    private const val DEFAULT_PORT = 47984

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
