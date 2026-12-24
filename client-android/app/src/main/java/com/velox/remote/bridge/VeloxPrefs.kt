package com.velox.remote.bridge

import android.content.Context

data class SavedHostEndpoint(
    val host: String,
    val port: Int,
    val certSha256: String?,
    val codecName: String?,
    val profileName: String?,
)

/**
 * Private on-device persistence for unattended personal access keys and last-connected endpoint.
 */
object VeloxPrefs {
    private const val PREFS_NAME = "velox_device_prefs"
    private const val KEY_PERSONAL_ACCESS_KEY = "personal_access_key"
    private const val KEY_LAST_HOST = "last_host"
    private const val KEY_LAST_PORT = "last_port"
    private const val KEY_LAST_CERT_PIN = "last_cert_pin"
    private const val KEY_LAST_CODEC = "last_codec"
    private const val KEY_LAST_PROFILE = "last_profile"

    fun normalizeAccessKey(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length < 4 || trimmed.length > 64) return null
        if (trimmed.any { it.isISOControl() }) return null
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

    fun getLastHost(context: Context): SavedHostEndpoint? {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val host = prefs.getString(KEY_LAST_HOST, null)?.trim().orEmpty()
        if (host.isEmpty()) return null
        val port = prefs.getInt(KEY_LAST_PORT, 47984).takeIf { it in 1..65_535 } ?: 47984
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
}
