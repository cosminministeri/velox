package com.velox.remote.bridge

import android.content.Context
import android.os.Build
import androidx.core.content.edit
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiInboxKeypair
import com.velox.remote.ffi.defaultCloudSignalingUrlFfi
import com.velox.remote.ffi.defaultRelayPort
import com.velox.remote.ffi.ensureHostIdentityCertSha256Ffi
import com.velox.remote.ffi.generateInboxKeypairFfi
import com.velox.remote.ffi.generateOwnerTokenFfi
import com.velox.remote.ffi.generateUniqueUserTagFfi
import com.velox.remote.ffi.parseUserTagFfi
import com.velox.remote.ffi.sanitizeDeviceNameFfi
import com.velox.remote.ffi.sanitizeUsernameFfi
import com.velox.remote.ffi.validateUsernameFfi
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import com.velox.remote.widget.VeloxQuickWidgetProvider
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.io.File
import java.net.MalformedURLException
import java.net.URL
import java.security.MessageDigest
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
    val userTag: String? = null,
    val macAddress: String? = null,
    val inboxPubkey: String? = null,
    val isFavorite: Boolean = false,
) {
    override fun toString(): String =
        "SavedFriend(veloxId=$veloxId, userTag=$userTag, name=$name, access=$access, os=$os, port=$port, isFavorite=$isFavorite)"
}

data class PendingCloudFriendRequest(
    val requestId: String,
    val fromVeloxId: String,
    val fromTag: String,
    val fromName: String,
    val fromOs: String,
    val fromCertSha256: String,
    val fromInboxPubkey: String,
    val securityCode: String,
    val proposedSecret: String,
    val fromLanIp: String? = null,
    val fromTailscaleIp: String? = null,
    val fromPubAddr: String? = null,
    val fromPort: Int = 47984,
    val createdAt: Long = 0L,
) {
    override fun toString(): String =
        "PendingCloudFriendRequest(requestId=$requestId, fromVeloxId=$fromVeloxId, fromTag=$fromTag, fromName=$fromName)"
}

data class InboundFriendSecret(
    val veloxId: String,
    val userTag: String? = null,
    val name: String,
    val secret: String,
    val access: String = "ask_approval",
) {
    override fun toString(): String =
        "InboundFriendSecret(veloxId=$veloxId, userTag=$userTag, name=$name, access=$access)"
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
    val userTag: String? = null,
    val veloxId: String? = null,
    val macAddress: String? = null,
    val batteryPct: Int? = null,
    val charging: Boolean = false,
    val rttMs: Int? = null,
)

/**
 * Private on-device persistence for unattended personal access keys, discovered peers,
 * optional Tailscale API key, and last-connected endpoint.
 */
object VeloxPrefs {
    private val peersLock = Any()
    private val friendsLock = Any()
    private val peerIdLock = Any()
    private val userTagLock = Any()
    private val deviceNameLock = Any()
    private val inboundSecretsLock = Any()
    private val cloudCredsLock = Any()
    private val pendingCloudRequestsLock = Any()
    private const val PREFS_NAME = "velox_device_prefs"
    private const val KEY_DEVICE_NAME = "device_name"
    private const val KEY_PERSONAL_ACCESS_KEY = "personal_access_key"
    private const val KEY_LAST_HOST = "last_host"
    private const val KEY_LAST_PORT = "last_port"
    private const val KEY_LAST_CERT_PIN = "last_cert_pin"
    private const val KEY_LAST_CODEC = "last_codec"
    private const val KEY_PREFERRED_CODEC = "preferred_codec"
    private const val KEY_LAST_PROFILE = "last_profile"
    private const val KEY_SAVED_PEERS = "saved_discovered_peers"
    private const val KEY_SAVED_FRIENDS = "saved_friends"
    private const val KEY_INBOUND_FRIEND_SECRETS = "inbound_friend_secrets"
    private const val KEY_SIGNALING_SERVER = "signaling_server"
    private const val KEY_RELAY_SERVER = "relay_server"
    private const val KEY_SHARP_CHROMA_444 = "sharp_chroma_444"
    private const val KEY_CLOUD_SIGNALING_ENABLED = "cloud_signaling_enabled"
    private const val KEY_CLOUD_SIGNALING_URL = "cloud_signaling_url"
    private const val KEY_CLOUD_INBOX_PRIVKEY = "cloud_inbox_privkey"
    private const val KEY_CLOUD_INBOX_PUBKEY = "cloud_inbox_pubkey"
    private const val KEY_CLOUD_OWNER_TOKEN = "cloud_owner_token"
    private const val KEY_PENDING_CLOUD_FRIEND_REQUESTS = "pending_cloud_friend_requests"
    private const val KEY_SENT_CLOUD_REQUEST_SECRETS = "sent_cloud_request_secrets"
    private const val KEY_HANDLED_CLOUD_FRIEND_REQUEST_IDS = "handled_cloud_friend_request_ids"
    private const val KEY_PHONE_HOST_CERT_SHA256 = "phone_host_cert_sha256"
    private const val KEY_CLIENT_PEER_ID = "client_peer_id"
    private const val KEY_USER_NAME = "user_name"
    private const val KEY_USER_TAG_CODE = "user_tag_code"
    private const val KEY_RETIRED_TAGS = "retired_user_tags"
    private const val KEY_USERNAME_SETUP_DONE = "username_setup_done"
    private const val KEY_TAILSCALE_API_KEY = "tailscale_api_key"
    private const val KEY_GITHUB_TOKEN = "github_token"
    private const val KEY_STATS_HUD_ENABLED = "stats_hud_enabled"
    private const val KEY_NOTIFICATION_BRIDGE_ENABLED = "notification_bridge_enabled"
    private const val KEY_COMPANION_AUTO_LINK_ENABLED = "companion_auto_link_enabled"
    private const val KEY_COMPANION_AUTO_HOST_ID = "companion_auto_host_id"
    private const val KEY_PHONE_LINK_ONBOARDING_DONE = "phone_link_onboarding_done"
    private const val KEY_PC_TO_PHONE_NOTIFICATIONS_ENABLED = "pc_to_phone_notifications_enabled"
    private const val KEY_VELOX_DRIVE_ENABLED = "velox_drive_enabled"
    private const val KEY_UI_THEME_MODE = "ui_theme_mode"
    private const val KEY_UI_STYLE_MODE = "ui_style_mode"
    private const val KEY_UI_ACCENT_COLOR = "ui_accent_color"
    private const val KEY_DECK_TILES = "remote_deck_tiles_v1"
    private const val KEY_WIDGET_AUTH_TOKEN = "widget_auth_token_v1"
    private val deckTilesLock = Any()
    private val widgetAuthTokenLock = Any()
    private const val HEX_CHARS = "0123456789abcdef"
    private const val MAX_SAVED_PEERS = 32
    private const val MAX_SAVED_FRIENDS = 64
    private const val MAX_INBOUND_SECRETS = 64
    private const val MAX_PENDING_CLOUD_REQUESTS = 32
    private const val MAX_SENT_CLOUD_REQUESTS = 64
    private const val SENT_CLOUD_REQUEST_TTL_SEC = 48L * 3_600L
    private const val MAX_HANDLED_CLOUD_REQUEST_IDS = 64
    private const val HANDLED_CLOUD_REQUEST_TTL_SEC = 24L * 3_600L
    private const val MAX_RETIRED_TAGS = 32

    private data class SentCloudRequestEntry(
        val targetVeloxId: String,
        val proposedSecret: String,
        val createdAt: Long,
    )
    private const val DEFAULT_PORT = 47984
    private const val FALLBACK_CLOUD_SIGNALING_URL = "https://velox-signaling.vercel.app"
    const val MAX_DEVICE_NAME_CHARS = 32
    const val PHONE_HOST_IDENTITY_DIR_NAME = "velox_phone_host"
    const val DEFAULT_SIGNALING_PORT = 47985
    const val DEFAULT_RELAY_PORT = 47988
    const val CODEC_H264 = "h264"
    const val CODEC_HEVC = "hevc"
    const val CODEC_AV1 = "av1"

    const val THEME_DARK = "dark"
    const val THEME_LIGHT = "light"
    const val THEME_SYSTEM = "system"

    const val STYLE_GLASS = "glass"
    const val STYLE_SIMPLE = "simple"

    const val ACCENT_SKY = "sky"
    const val ACCENT_INDIGO = "indigo"
    const val ACCENT_EMERALD = "emerald"
    const val ACCENT_AMBER = "amber"
    const val ACCENT_ROSE = "rose"
    const val ACCENT_VIOLET = "violet"

    fun normalizeUiThemeMode(raw: String?): String =
        when (raw?.trim()?.lowercase(Locale.US)) {
            THEME_LIGHT -> THEME_LIGHT
            THEME_SYSTEM -> THEME_SYSTEM
            else -> THEME_DARK
        }

    fun normalizeUiStyleMode(raw: String?): String =
        when (raw?.trim()?.lowercase(Locale.US)) {
            STYLE_SIMPLE -> STYLE_SIMPLE
            else -> STYLE_GLASS
        }

    fun normalizeUiAccentColor(raw: String?): String =
        when (raw?.trim()?.lowercase(Locale.US)) {
            ACCENT_INDIGO -> ACCENT_INDIGO
            ACCENT_EMERALD -> ACCENT_EMERALD
            ACCENT_AMBER -> ACCENT_AMBER
            ACCENT_ROSE -> ACCENT_ROSE
            ACCENT_VIOLET -> ACCENT_VIOLET
            else -> ACCENT_SKY
        }

    fun getUiThemeMode(context: Context): String {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizeUiThemeMode(prefs.getString(KEY_UI_THEME_MODE, null))
    }

    fun setUiThemeMode(context: Context, mode: String): String {
        val normalized = normalizeUiThemeMode(mode)
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putString(KEY_UI_THEME_MODE, normalized) }
        return normalized
    }

    fun getUiStyleMode(context: Context): String {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizeUiStyleMode(prefs.getString(KEY_UI_STYLE_MODE, null))
    }

    fun setUiStyleMode(context: Context, style: String): String {
        val normalized = normalizeUiStyleMode(style)
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putString(KEY_UI_STYLE_MODE, normalized) }
        return normalized
    }

    fun getUiAccentColor(context: Context): String {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizeUiAccentColor(prefs.getString(KEY_UI_ACCENT_COLOR, null))
    }

    fun setUiAccentColor(context: Context, accent: String): String {
        val normalized = normalizeUiAccentColor(accent)
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putString(KEY_UI_ACCENT_COLOR, normalized) }
        return normalized
    }

    fun normalizePreferredCodec(raw: String?): String =
        when (raw?.trim()?.lowercase(Locale.US)) {
            CODEC_HEVC, "h265", "h.265" -> CODEC_HEVC
            CODEC_AV1, "av01" -> CODEC_AV1
            else -> CODEC_H264
        }

    fun isSharpChroma444Enabled(context: Context): Boolean {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_SHARP_CHROMA_444, false)
    }

    fun setSharpChroma444Enabled(context: Context, enabled: Boolean) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putBoolean(KEY_SHARP_CHROMA_444, enabled) }
    }

    /**
     * Opt-in privacy-first toggle for forwarding Android notifications to a connected Velox PC
     * (`NotificationV2`). Strictly `false` by default.
     */
    fun isNotificationBridgeEnabled(context: Context): Boolean {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_NOTIFICATION_BRIDGE_ENABLED, false)
    }

    fun setNotificationBridgeEnabled(context: Context, enabled: Boolean) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putBoolean(KEY_NOTIFICATION_BRIDGE_ENABLED, enabled) }
    }

    /**
     * Automatically re-establishes the background Companion link (0% video) to the last linked PC
     * when opening Velox and that PC is online. Enabled (`true`) by default.
     */
    fun isCompanionAutoLinkEnabled(context: Context): Boolean {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_COMPANION_AUTO_LINK_ENABLED, true)
    }

    fun setCompanionAutoLinkEnabled(context: Context, enabled: Boolean) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putBoolean(KEY_COMPANION_AUTO_LINK_ENABLED, enabled) }
    }

    fun getCompanionAutoHostId(context: Context): String? {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return sanitizeVeloxId(prefs.getString(KEY_COMPANION_AUTO_HOST_ID, null))
    }

    fun setCompanionAutoHostId(context: Context, veloxId: String?) {
        val clean = sanitizeVeloxId(veloxId)
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit {
            if (clean != null) {
                putString(KEY_COMPANION_AUTO_HOST_ID, clean)
            } else {
                remove(KEY_COMPANION_AUTO_HOST_ID)
            }
        }
    }

    fun isPhoneLinkOnboardingDone(context: Context): Boolean {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_PHONE_LINK_ONBOARDING_DONE, false)
    }

    fun setPhoneLinkOnboardingDone(context: Context, done: Boolean) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putBoolean(KEY_PHONE_LINK_ONBOARDING_DONE, done) }
    }

    fun isPcToPhoneNotificationsEnabled(context: Context): Boolean {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_PC_TO_PHONE_NOTIFICATIONS_ENABLED, true)
    }

    fun setPcToPhoneNotificationsEnabled(context: Context, enabled: Boolean) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putBoolean(KEY_PC_TO_PHONE_NOTIFICATIONS_ENABLED, enabled) }
    }

    fun isVeloxDriveEnabled(context: Context): Boolean {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_VELOX_DRIVE_ENABLED, false)
    }

    fun setVeloxDriveEnabled(context: Context, enabled: Boolean) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putBoolean(KEY_VELOX_DRIVE_ENABLED, enabled) }
    }

    fun defaultRelayPortSafe(): Int = try {
        defaultRelayPort().toInt().takeIf { it in 1..65_535 } ?: DEFAULT_RELAY_PORT
    } catch (_: LinkageError) {
        DEFAULT_RELAY_PORT
    } catch (_: RuntimeException) {
        DEFAULT_RELAY_PORT
    }

    /**
     * Validates and normalizes an optional E2E UDP relay server address to `host:port`
     * (or `[ipv6]:port`), defaulting to [defaultRelayPortSafe] (`47988`) if port is omitted.
     */
    fun normalizeRelayServer(raw: String?): String? =
        normalizeHostPortEndpoint(raw, defaultPort = defaultRelayPortSafe())

    fun getRelayServer(context: Context): String {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizeRelayServer(prefs.getString(KEY_RELAY_SERVER, null)).orEmpty()
    }

    fun saveRelayServer(context: Context, addr: String): String {
        val normalized = normalizeRelayServer(addr)
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit {
            if (normalized != null) {
                putString(KEY_RELAY_SERVER, normalized)
            } else {
                remove(KEY_RELAY_SERVER)
            }
        }
        return normalized.orEmpty()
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
        return prefs.getBoolean(KEY_STATS_HUD_ENABLED, false)
    }

    fun setStatsHudEnabled(context: Context, enabled: Boolean) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().putBoolean(KEY_STATS_HUD_ENABLED, enabled).apply()
    }

    fun getDeviceName(context: Context): String = synchronized(deviceNameLock) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val saved = sanitizeDeviceNameSafe(prefs.getString(KEY_DEVICE_NAME, null).orEmpty())
        if (saved.isNotEmpty()) return@synchronized saved
        defaultDeviceName()
    }

    fun setDeviceName(context: Context, raw: String): String = synchronized(deviceNameLock) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val sanitized = sanitizeDeviceNameSafe(raw)
        if (sanitized.isEmpty()) {
            prefs.edit { remove(KEY_DEVICE_NAME) }
            defaultDeviceName()
        } else {
            prefs.edit { putString(KEY_DEVICE_NAME, sanitized) }
            sanitized
        }
    }

    private fun defaultDeviceName(): String {
        val model = Build.MODEL.orEmpty()
        return sanitizeDeviceNameSafe(model).ifEmpty { "Velox Android" }
    }

    private fun sanitizeDeviceNameSafe(raw: String): String {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return ""
        val viaFfi = try {
            sanitizeDeviceNameFfi(trimmed).trim()
        } catch (_: LinkageError) {
            null
        } catch (_: RuntimeException) {
            null
        }
        if (viaFfi != null) {
            return viaFfi.take(MAX_DEVICE_NAME_CHARS).trim()
        }
        val sb = StringBuilder(minOf(trimmed.length, MAX_DEVICE_NAME_CHARS))
        var lastWasSpace = false
        for (ch in trimmed) {
            if (isUnsafeDisplayChar(ch)) continue
            if (ch.isWhitespace()) {
                if (sb.isNotEmpty() && !lastWasSpace) {
                    if (sb.length >= MAX_DEVICE_NAME_CHARS) break
                    sb.append(' ')
                    lastWasSpace = true
                }
            } else {
                if (sb.length >= MAX_DEVICE_NAME_CHARS) break
                sb.append(ch)
                lastWasSpace = false
            }
        }
        return sb.toString().trim()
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
    fun normalizeSignalingServer(raw: String?): String? =
        normalizeHostPortEndpoint(raw, defaultPort = DEFAULT_SIGNALING_PORT)

    private fun normalizeHostPortEndpoint(raw: String?, defaultPort: Int): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 256) return null
        if (trimmed.any {
                it.isISOControl() || it.isWhitespace() || it == '/' || it == '?' || it == '#' ||
                    it == '@' || it == '\\' || it == '"'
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
                tail.isEmpty() -> defaultPort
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
            if (host.isEmpty() || host.startsWith('.') || host.endsWith('.') || ".." in host ||
                portStr.isEmpty() || !portStr.all { it in '0'..'9' }
            ) {
                return null
            }
            val port = portStr.toIntOrNull()?.takeIf { it in 1..65_535 } ?: return null
            return "$host:$port"
        }
        if (trimmed.startsWith('.') || trimmed.endsWith('.') || ".." in trimmed) return null
        return "$trimmed:$defaultPort"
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

    fun defaultCloudSignalingUrlSafe(): String {
        val fromCore = try {
            defaultCloudSignalingUrlFfi()
        } catch (_: LinkageError) {
            null
        } catch (_: RuntimeException) {
            null
        }
        return normalizeCloudSignalingUrl(fromCore) ?: FALLBACK_CLOUD_SIGNALING_URL
    }

    /**
     * Strictly validates and normalizes an HTTPS-only Cloud Signaling base URL (no credentials,
     * query string, fragment, dot-dot segments, or whitespace).
     */
    fun normalizeCloudSignalingUrl(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 256) return null
        if (trimmed.any { it.isISOControl() || it.isWhitespace() || it == '\\' }) return null
        if (!trimmed.startsWith("https://", ignoreCase = true)) return null
        val canonicalScheme = "https://" + trimmed.substring(8)
        val noTrailingSlash = canonicalScheme.trimEnd('/')
        if (noTrailingSlash.length <= "https://".length) return null
        if ('@' in noTrailingSlash || '?' in noTrailingSlash || '#' in noTrailingSlash) return null
        val parsed = try {
            URL(noTrailingSlash)
        } catch (_: MalformedURLException) {
            return null
        }
        if (!parsed.protocol.equals("https", ignoreCase = true)) return null
        val host = parsed.host?.trim().orEmpty()
        if (host.isEmpty() || parsed.userInfo != null || parsed.query != null || parsed.ref != null) {
            return null
        }
        val path = parsed.path.orEmpty()
        if (path.split('/').any { it == ".." }) return null
        return noTrailingSlash
    }

    fun isCloudSignalingEnabled(context: Context): Boolean {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_CLOUD_SIGNALING_ENABLED, true)
    }

    fun setCloudSignalingEnabled(context: Context, enabled: Boolean) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putBoolean(KEY_CLOUD_SIGNALING_ENABLED, enabled) }
    }

    fun getCloudSignalingUrl(context: Context): String {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return normalizeCloudSignalingUrl(prefs.getString(KEY_CLOUD_SIGNALING_URL, null))
            ?: defaultCloudSignalingUrlSafe()
    }

    fun setCloudSignalingUrl(context: Context, rawUrl: String?): String {
        val normalized = normalizeCloudSignalingUrl(rawUrl)
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit {
            if (normalized != null) {
                putString(KEY_CLOUD_SIGNALING_URL, normalized)
            } else {
                remove(KEY_CLOUD_SIGNALING_URL)
            }
        }
        return normalized ?: defaultCloudSignalingUrlSafe()
    }

    /**
     * Loads or generates the persistent X25519 keypair used for zero-knowledge E2E Cloud Inbox
     * encryption/decryption. Stored exclusively in private app preferences (`MODE_PRIVATE`).
     */
    @Throws(FfiException::class)
    fun getOrCreateInboxKeypair(context: Context): FfiInboxKeypair = synchronized(cloudCredsLock) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val savedPriv = sanitizeInboxKeyB64(prefs.getString(KEY_CLOUD_INBOX_PRIVKEY, null))
        val savedPub = sanitizeInboxKeyB64(prefs.getString(KEY_CLOUD_INBOX_PUBKEY, null))
        if (savedPriv != null && savedPub != null) {
            return@synchronized FfiInboxKeypair(
                privateKeyB64 = savedPriv,
                publicKeyB64 = savedPub,
            )
        }
        val generated = generateInboxKeypairFfi()
        prefs.edit {
            putString(KEY_CLOUD_INBOX_PRIVKEY, generated.privateKeyB64.trim())
            putString(KEY_CLOUD_INBOX_PUBKEY, generated.publicKeyB64.trim())
        }
        generated
    }

    /**
     * Loads or generates the 192-bit CSPRNG owner token authenticating this device against
     * Velox Cloud Signaling (`X-Velox-Token` / `owner_token`).
     */
    fun getOrCreateCloudOwnerToken(context: Context): String = synchronized(cloudCredsLock) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val existing = sanitizeCloudOwnerToken(prefs.getString(KEY_CLOUD_OWNER_TOKEN, null))
        if (existing != null) return@synchronized existing

        val generated = try {
            sanitizeCloudOwnerToken(generateOwnerTokenFfi())
        } catch (_: FfiException) {
            null
        } catch (_: LinkageError) {
            null
        } catch (_: RuntimeException) {
            null
        } ?: generateFallbackHexToken48()

        prefs.edit { putString(KEY_CLOUD_OWNER_TOKEN, generated) }
        generated
    }

    fun getPendingCloudFriendRequests(context: Context): List<PendingCloudFriendRequest> =
        synchronized(pendingCloudRequestsLock) {
            val prefs = (context.applicationContext ?: context)
                .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val raw = prefs.getString(KEY_PENDING_CLOUD_FRIEND_REQUESTS, null)?.trim().orEmpty()
            if (raw.isEmpty()) return emptyList()
            val array = try {
                JSONArray(raw)
            } catch (_: JSONException) {
                return emptyList()
            }
            val (handledMap, handledPruned) = readHandledCloudRequestIdsLocked(prefs)
            if (handledPruned) {
                persistHandledCloudRequestIdsLocked(prefs, handledMap)
            }
            val limit = minOf(array.length(), MAX_PENDING_CLOUD_REQUESTS)
            val out = ArrayList<PendingCloudFriendRequest>(limit)
            val seenIds = HashSet<String>()
            for (i in 0 until limit) {
                val obj = array.optJSONObject(i) ?: continue
                val candidate = PendingCloudFriendRequest(
                    requestId = obj.optNonNullString("requestId") ?: continue,
                    fromVeloxId = obj.optNonNullString("fromVeloxId") ?: continue,
                    fromTag = obj.optNonNullString("fromTag") ?: continue,
                    fromName = obj.optNonNullString("fromName") ?: "",
                    fromOs = obj.optNonNullString("fromOs") ?: "windows",
                    fromCertSha256 = obj.optNonNullString("fromCertSha256") ?: continue,
                    fromInboxPubkey = obj.optNonNullString("fromInboxPubkey") ?: continue,
                    securityCode = obj.optNonNullString("securityCode") ?: "",
                    proposedSecret = obj.optNonNullString("proposedSecret") ?: continue,
                    fromLanIp = obj.optNonNullString("fromLanIp"),
                    fromTailscaleIp = obj.optNonNullString("fromTailscaleIp"),
                    fromPubAddr = obj.optNonNullString("fromPubAddr"),
                    fromPort = obj.optInt("fromPort", DEFAULT_PORT),
                    createdAt = obj.optLong("createdAt", 0L),
                )
                val sanitized = sanitizePendingCloudRequest(candidate) ?: continue
                val key = sanitized.requestId.lowercase(Locale.US)
                if (key in handledMap) continue
                if (seenIds.add(key)) {
                    out.add(sanitized)
                }
            }
            out
        }

    fun savePendingCloudFriendRequests(
        context: Context,
        list: List<PendingCloudFriendRequest>,
    ): List<PendingCloudFriendRequest> = synchronized(pendingCloudRequestsLock) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val (handledMap, handledPruned) = readHandledCloudRequestIdsLocked(prefs)
        if (handledPruned) {
            persistHandledCloudRequestIdsLocked(prefs, handledMap)
        }
        val seenIds = HashSet<String>()
        val sanitizedList = ArrayList<PendingCloudFriendRequest>(minOf(list.size, MAX_PENDING_CLOUD_REQUESTS))
        val array = JSONArray()
        for (item in list) {
            if (sanitizedList.size >= MAX_PENDING_CLOUD_REQUESTS) break
            val clean = sanitizePendingCloudRequest(item) ?: continue
            val key = clean.requestId.lowercase(Locale.US)
            if (key in handledMap) continue
            if (!seenIds.add(key)) continue
            sanitizedList.add(clean)
            val obj = JSONObject()
                .put("requestId", clean.requestId)
                .put("fromVeloxId", clean.fromVeloxId)
                .put("fromTag", clean.fromTag)
                .put("fromName", clean.fromName)
                .put("fromOs", clean.fromOs)
                .put("fromCertSha256", clean.fromCertSha256)
                .put("fromInboxPubkey", clean.fromInboxPubkey)
                .put("securityCode", clean.securityCode)
                .put("proposedSecret", clean.proposedSecret)
                .put("fromPort", clean.fromPort)
                .put("createdAt", clean.createdAt)
            clean.fromLanIp?.let { obj.put("fromLanIp", it) }
            clean.fromTailscaleIp?.let { obj.put("fromTailscaleIp", it) }
            clean.fromPubAddr?.let { obj.put("fromPubAddr", it) }
            array.put(obj)
        }
        prefs.edit {
            if (array.length() > 0) {
                putString(KEY_PENDING_CLOUD_FRIEND_REQUESTS, array.toString())
            } else {
                remove(KEY_PENDING_CLOUD_FRIEND_REQUESTS)
            }
        }
        sanitizedList
    }

    /**
     * Remembers `(requestId, targetVeloxId, proposedSecret, createdAt)` for an outgoing cloud
     * friend request (TTL 48h, cap 64) so unsolicited or spoofed `friend_responses` from a
     * different `host_velox_id` can never inject a saved friend or inbound secret.
     */
    fun savePendingSentRequest(
        context: Context,
        requestId: String,
        targetVeloxId: String,
        proposedSecret: String,
    ) = synchronized(pendingCloudRequestsLock) {
        val cleanId = sanitizeHexId(requestId)?.lowercase(Locale.US) ?: return
        val cleanTargetId = sanitizeVeloxId(targetVeloxId)?.uppercase(Locale.US) ?: return
        val cleanSecret = sanitizeFriendSecret(proposedSecret) ?: return
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val (existing, _) = readSentRequestsLocked(prefs)
        val nowSec = System.currentTimeMillis() / 1_000L
        existing.remove(cleanId)
        existing[cleanId] = SentCloudRequestEntry(
            targetVeloxId = cleanTargetId,
            proposedSecret = cleanSecret,
            createdAt = nowSec,
        )
        while (existing.size > MAX_SENT_CLOUD_REQUESTS) {
            val oldestKey = existing.keys.firstOrNull() ?: break
            existing.remove(oldestKey)
        }
        persistSentRequestsLocked(prefs, existing)
    }

    /**
     * Consumes and returns the `proposedSecret` for `requestId` ONLY if BOTH `requestId` and
     * `targetVeloxId.equals(hostVeloxId, ignoreCase = true)` match an unexpired outgoing request.
     * Leaves the entry untouched if `hostVeloxId` does not match, preventing third-party DoS.
     */
    fun consumePendingSentRequest(
        context: Context,
        requestId: String,
        hostVeloxId: String,
    ): String? = synchronized(pendingCloudRequestsLock) {
        val cleanId = sanitizeHexId(requestId)?.lowercase(Locale.US) ?: return null
        val cleanHostId = sanitizeVeloxId(hostVeloxId)?.uppercase(Locale.US) ?: return null
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val (existing, pruned) = readSentRequestsLocked(prefs)
        val entry = existing[cleanId]
        if (entry == null || !entry.targetVeloxId.equals(cleanHostId, ignoreCase = true)) {
            if (pruned) {
                persistSentRequestsLocked(prefs, existing)
            }
            return null
        }
        existing.remove(cleanId)
        persistSentRequestsLocked(prefs, existing)
        entry.proposedSecret
    }

    /**
     * Records a cloud friend `requestId` as already handled (accepted/denied/expired) with a 24h
     * TTL (cap 64) so overlapping or stale `/api/v1/inbox` polls can never resurrect it.
     */
    fun recordHandledCloudFriendRequestId(context: Context, requestId: String) =
        synchronized(pendingCloudRequestsLock) {
            val cleanId = sanitizeHexId(requestId)?.lowercase(Locale.US) ?: return
            val prefs = (context.applicationContext ?: context)
                .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val (existing, _) = readHandledCloudRequestIdsLocked(prefs)
            val nowSec = System.currentTimeMillis() / 1_000L
            existing.remove(cleanId)
            existing[cleanId] = nowSec
            while (existing.size > MAX_HANDLED_CLOUD_REQUEST_IDS) {
                val oldestKey = existing.keys.firstOrNull() ?: break
                existing.remove(oldestKey)
            }
            persistHandledCloudRequestIdsLocked(prefs, existing)
        }

    fun getHandledCloudFriendRequestIds(context: Context): Set<String> =
        synchronized(pendingCloudRequestsLock) {
            val prefs = (context.applicationContext ?: context)
                .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val (existing, pruned) = readHandledCloudRequestIdsLocked(prefs)
            if (pruned) {
                persistHandledCloudRequestIdsLocked(prefs, existing)
            }
            existing.keys.toSet()
        }

    private fun readSentRequestsLocked(
        prefs: android.content.SharedPreferences,
    ): Pair<LinkedHashMap<String, SentCloudRequestEntry>, Boolean> {
        val raw = prefs.getString(KEY_SENT_CLOUD_REQUEST_SECRETS, null)?.trim().orEmpty()
        val map = LinkedHashMap<String, SentCloudRequestEntry>()
        if (raw.isEmpty()) return map to false
        val obj = try {
            JSONObject(raw)
        } catch (_: JSONException) {
            return map to true
        }
        val nowSec = System.currentTimeMillis() / 1_000L
        var pruned = false
        val keys = obj.keys()
        while (keys.hasNext()) {
            val rawKey = keys.next()
            val cleanId = sanitizeHexId(rawKey)?.lowercase(Locale.US)
            val entryObj = obj.optJSONObject(rawKey)
            if (cleanId == null || entryObj == null) {
                pruned = true
                continue
            }
            val targetId = sanitizeVeloxId(entryObj.optNonNullString("targetVeloxId"))
                ?.uppercase(Locale.US)
            val secret = sanitizeFriendSecret(entryObj.optNonNullString("proposedSecret"))
            val createdAt = entryObj.optLong("createdAt", 0L)
            if (targetId == null ||
                secret == null ||
                createdAt <= 0L ||
                nowSec - createdAt > SENT_CLOUD_REQUEST_TTL_SEC
            ) {
                pruned = true
                continue
            }
            if (map.size >= MAX_SENT_CLOUD_REQUESTS) {
                pruned = true
                continue
            }
            map[cleanId] = SentCloudRequestEntry(
                targetVeloxId = targetId,
                proposedSecret = secret,
                createdAt = createdAt,
            )
        }
        return map to pruned
    }

    private fun persistSentRequestsLocked(
        prefs: android.content.SharedPreferences,
        map: Map<String, SentCloudRequestEntry>,
    ) {
        if (map.isEmpty()) {
            prefs.edit { remove(KEY_SENT_CLOUD_REQUEST_SECRETS) }
            return
        }
        val obj = JSONObject()
        for ((k, v) in map) {
            obj.put(
                k,
                JSONObject()
                    .put("targetVeloxId", v.targetVeloxId)
                    .put("proposedSecret", v.proposedSecret)
                    .put("createdAt", v.createdAt),
            )
        }
        prefs.edit { putString(KEY_SENT_CLOUD_REQUEST_SECRETS, obj.toString()) }
    }

    private fun readHandledCloudRequestIdsLocked(
        prefs: android.content.SharedPreferences,
    ): Pair<LinkedHashMap<String, Long>, Boolean> {
        val raw = prefs.getString(KEY_HANDLED_CLOUD_FRIEND_REQUEST_IDS, null)?.trim().orEmpty()
        val map = LinkedHashMap<String, Long>()
        if (raw.isEmpty()) return map to false
        val obj = try {
            JSONObject(raw)
        } catch (_: JSONException) {
            return map to true
        }
        val nowSec = System.currentTimeMillis() / 1_000L
        var pruned = false
        val keys = obj.keys()
        while (keys.hasNext()) {
            val rawKey = keys.next()
            val cleanId = sanitizeHexId(rawKey)?.lowercase(Locale.US)
            val handledAt = obj.optLong(rawKey, 0L)
            if (cleanId == null ||
                handledAt <= 0L ||
                nowSec - handledAt > HANDLED_CLOUD_REQUEST_TTL_SEC
            ) {
                pruned = true
                continue
            }
            if (map.size >= MAX_HANDLED_CLOUD_REQUEST_IDS) {
                pruned = true
                continue
            }
            map[cleanId] = handledAt
        }
        return map to pruned
    }

    private fun persistHandledCloudRequestIdsLocked(
        prefs: android.content.SharedPreferences,
        map: Map<String, Long>,
    ) {
        if (map.isEmpty()) {
            prefs.edit { remove(KEY_HANDLED_CLOUD_FRIEND_REQUEST_IDS) }
            return
        }
        val obj = JSONObject()
        for ((k, v) in map) {
            obj.put(k, v)
        }
        prefs.edit { putString(KEY_HANDLED_CLOUD_FRIEND_REQUEST_IDS, obj.toString()) }
    }

    fun updateSavedFriendInboxPubkey(
        context: Context,
        veloxId: String,
        inboxPubkey: String,
        userTag: String? = null,
    ): List<SavedFriend>? = synchronized(friendsLock) {
        val cleanId = veloxId.trim()
        val cleanPubkey = sanitizeInboxKeyB64(inboxPubkey) ?: return null
        val cleanTag = sanitizeUserTag(userTag)
        if (cleanId.isEmpty()) return null
        val existing = getSavedFriends(context)
        var changed = false
        val updated = existing.map { item ->
            if (item.veloxId.equals(cleanId, ignoreCase = true)) {
                val needPubkey = item.inboxPubkey != cleanPubkey
                val needTag = cleanTag != null && item.userTag != cleanTag
                if (needPubkey || needTag) {
                    changed = true
                    item.copy(
                        inboxPubkey = cleanPubkey,
                        userTag = cleanTag ?: item.userTag,
                    )
                } else {
                    item
                }
            } else {
                item
            }
        }
        if (!changed) return null
        persistFriendsLocked(context, updated)
        updated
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

    /**
     * Ensures the persistent ECDSA P-256 Phone Host TLS identity exists in `filesDir/velox_phone_host`
     * and returns its real SHA-256 fingerprint (cached in [KEY_PHONE_HOST_CERT_SHA256]).
     * Returns `null` if the native core is not loaded yet; never fabricates a random dummy cert.
     */
    fun getOrCreateDeviceIdentitySha256(context: Context): String? {
        val appCtx = context.applicationContext ?: context
        getPhoneHostCertSha256(appCtx)?.let { return it }
        return synchronized(peerIdLock) {
            getPhoneHostCertSha256(appCtx)?.let { return@synchronized it }
            val identityDir = File(appCtx.filesDir, PHONE_HOST_IDENTITY_DIR_NAME)
                .apply { mkdirs() }
                .absolutePath
            val ensured = try {
                ensureHostIdentityCertSha256Ffi(identityDir)
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
            val normalized = sanitizeFingerprint(ensured) ?: return@synchronized null
            savePhoneHostCertSha256(appCtx, normalized)
            normalized
        }
    }

    fun getSavedUserTag(context: Context): String? = synchronized(userTagLock) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val storedName = sanitizeStoredUsername(prefs.getString(KEY_USER_NAME, null))
        val storedCode = sanitizeCode5(prefs.getString(KEY_USER_TAG_CODE, null))
        if (storedName != null && storedCode != null) "$storedName#$storedCode" else null
    }

    fun getRetiredTags(context: Context): List<String> = synchronized(userTagLock) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        readRetiredTagsLocked(prefs)
    }

    fun hasCompletedUsernameSetup(context: Context): Boolean {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_USERNAME_SETUP_DONE, false)
    }

    fun markUsernameSetupDone(context: Context) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { putBoolean(KEY_USERNAME_SETUP_DONE, true) }
    }

    fun getOrCreateUserTag(
        context: Context,
        certSha256: String,
        fallbackName: String,
    ): String {
        val appCtx = context.applicationContext ?: context
        val friendTagsSnapshot = getSavedFriends(appCtx).mapNotNull { it.userTag }
        return synchronized(userTagLock) {
            val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val storedName = sanitizeStoredUsername(prefs.getString(KEY_USER_NAME, null))
            val storedCode = sanitizeCode5(prefs.getString(KEY_USER_TAG_CODE, null))
            if (storedName != null && storedCode != null) {
                return@synchronized "$storedName#$storedCode"
            }

            val effectiveCert = sanitizeFingerprint(certSha256)
                ?: getOrCreateDeviceIdentitySha256(appCtx)
                ?: ""
            val retiredTags = readRetiredTagsLocked(prefs)
            val avoidTags = (friendTagsSnapshot + retiredTags).distinct()
            val avoidCodes = retiredTags.mapNotNull { extractCode5(it) }.distinct()

            val cleanBase = try {
                sanitizeUsernameFfi(fallbackName)
            } catch (_: LinkageError) {
                fallbackSanitizeUsername(fallbackName)
            } catch (_: RuntimeException) {
                fallbackSanitizeUsername(fallbackName)
            }

            val generatedTag = try {
                generateUniqueUserTagFfi(cleanBase, effectiveCert, avoidTags, avoidCodes)
            } catch (_: LinkageError) {
                return@synchronized "$cleanBase#00000"
            } catch (_: RuntimeException) {
                return@synchronized "$cleanBase#00000"
            }

            val sanitized = sanitizeUserTag(generatedTag)
            val splitIdx = sanitized?.lastIndexOf('#') ?: -1
            if (sanitized != null && splitIdx > 0) {
                val finalName = sanitized.substring(0, splitIdx)
                val finalCode = sanitized.substring(splitIdx + 1)
                prefs.edit {
                    putString(KEY_USER_NAME, finalName)
                    putString(KEY_USER_TAG_CODE, finalCode)
                }
                sanitized
            } else {
                generatedTag
            }
        }
    }

    fun updateUsername(
        context: Context,
        newUsername: String,
        certSha256: String,
    ): Result<String> {
        val appCtx = context.applicationContext ?: context
        val validation = try {
            validateUsernameFfi(newUsername)
        } catch (e: LinkageError) {
            return Result.failure(IllegalStateException(trf("Core nativo non pronto: %s", e.message ?: "LinkageError")))
        } catch (e: RuntimeException) {
            return Result.failure(IllegalStateException(e.message ?: tr("Errore validazione username")))
        }

        if (!validation.ok) {
            return Result.failure(IllegalArgumentException(friendlyUsernameError(validation.error)))
        }
        val validName = validation.value
        val friendTagsSnapshot = getSavedFriends(appCtx).mapNotNull { it.userTag }

        return synchronized(userTagLock) {
            val prefs = appCtx.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val oldName = sanitizeStoredUsername(prefs.getString(KEY_USER_NAME, null))
            val oldCode = sanitizeCode5(prefs.getString(KEY_USER_TAG_CODE, null))
            val existingRetired = readRetiredTagsLocked(prefs)

            if (oldName == validName && oldCode != null) {
                prefs.edit { putBoolean(KEY_USERNAME_SETUP_DONE, true) }
                return@synchronized Result.success("$oldName#$oldCode")
            }

            val oldTag = if (oldName != null && oldCode != null) "$oldName#$oldCode" else null
            val updatedRetired = ArrayList<String>(existingRetired.size + 1)
            updatedRetired.addAll(existingRetired)
            if (oldTag != null && !oldName.equals(validName, ignoreCase = true)) {
                if (updatedRetired.none { it.equals(oldTag, ignoreCase = true) }) {
                    updatedRetired.add(oldTag)
                }
            }
            val cappedRetired = if (updatedRetired.size > MAX_RETIRED_TAGS) {
                updatedRetired.takeLast(MAX_RETIRED_TAGS)
            } else {
                updatedRetired
            }

            val candidateTag = oldCode?.let { "$validName#$it" }
            val collidesWithFriend = candidateTag != null &&
                friendTagsSnapshot.any { it.equals(candidateTag, ignoreCase = true) }
            val collidesWithRetired = candidateTag != null &&
                cappedRetired.any { it.equals(candidateTag, ignoreCase = true) }

            val finalCode = if (oldCode != null && !collidesWithFriend && !collidesWithRetired) {
                oldCode
            } else {
                val effectiveCert = sanitizeFingerprint(certSha256)
                    ?: getOrCreateDeviceIdentitySha256(appCtx)
                    ?: ""
                val avoidTags = (friendTagsSnapshot + cappedRetired + listOfNotNull(oldTag)).distinct()
                val avoidCodes = (cappedRetired.mapNotNull { extractCode5(it) } + listOfNotNull(oldCode)).distinct()
                val generated = try {
                    generateUniqueUserTagFfi(validName, effectiveCert, avoidTags, avoidCodes)
                } catch (e: LinkageError) {
                    return@synchronized Result.failure(
                        IllegalStateException(trf("Core nativo non pronto: %s", e.message ?: "LinkageError")),
                    )
                } catch (e: RuntimeException) {
                    return@synchronized Result.failure(
                        IllegalStateException(e.message ?: tr("Impossibile generare un nuovo tag")),
                    )
                }
                val parsedCode = try {
                    parseUserTagFfi(generated)?.code5
                } catch (_: RuntimeException) {
                    null
                } ?: extractCode5(generated)
                sanitizeCode5(parsedCode) ?: return@synchronized Result.failure(
                    IllegalStateException(tr("Formato tag generato non valido.")),
                )
            }

            val retiredJson = JSONArray()
            for (tag in cappedRetired) {
                retiredJson.put(tag)
            }
            prefs.edit {
                putString(KEY_USER_NAME, validName)
                putString(KEY_USER_TAG_CODE, finalCode)
                putBoolean(KEY_USERNAME_SETUP_DONE, true)
                if (retiredJson.length() > 0) {
                    putString(KEY_RETIRED_TAGS, retiredJson.toString())
                } else {
                    remove(KEY_RETIRED_TAGS)
                }
            }

            Result.success("$validName#$finalCode")
        }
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
        parseSavedFriendsJson(raw)
    }

    internal fun parseSavedFriendsJson(raw: String): List<SavedFriend> {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return emptyList()
        val parsedObjects = SimpleJsonObjectArrayCodec.parseArrayOfObjects(trimmed, MAX_SAVED_FRIENDS)
            ?: return emptyList()
        val out = ArrayList<SavedFriend>(minOf(parsedObjects.size, MAX_SAVED_FRIENDS))
        val seenIds = HashSet<String>()
        for (fields in parsedObjects) {
            if (out.size >= MAX_SAVED_FRIENDS) break
            val candidate = SavedFriend(
                veloxId = fields.nonBlankString("veloxId") ?: continue,
                name = fields.nonBlankString("name") ?: "",
                certSha256 = fields.nonBlankString("certSha256") ?: continue,
                friendSecret = fields.nonBlankString("friendSecret") ?: continue,
                access = fields.nonBlankString("access") ?: "ask_approval",
                os = fields.nonBlankString("os") ?: "windows",
                port = fields.intOrDefault("port", DEFAULT_PORT),
                lanIp = fields.nonBlankString("lanIp"),
                publicEndpoint = fields.nonBlankString("publicEndpoint"),
                tailscaleIp = fields.nonBlankString("tailscaleIp"),
                signalingServer = fields.nonBlankString("signalingServer"),
                userTag = fields.nonBlankString("userTag"),
                macAddress = fields.nonBlankString("macAddress") ?: fields.nonBlankString("mac"),
                inboxPubkey = fields.nonBlankString("inboxPubkey"),
                isFavorite = fields.booleanOrDefault("isFavorite", false),
            )
            val sanitized = sanitizeFriend(candidate) ?: continue
            if (seenIds.add(sanitized.veloxId.lowercase(Locale.US))) {
                out.add(sanitized)
            }
        }
        return out
    }

    private fun accessRank(access: String): Int = when (access.trim().lowercase(Locale.US)) {
        "unattended" -> 3
        "ask_approval", "ask" -> 2
        else -> 1
    }

    internal fun isLocalGuestInvite(friend: SavedFriend): Boolean =
        friend.veloxId.startsWith("INV-", ignoreCase = true) ||
            friend.os.equals("invite", ignoreCase = true)

    /**
     * Returns `true` when any supplied device identity or endpoint belongs to the local device
     * itself (`veloxId`, `certSha256`, `userTag`, loopback address, or active local NIC IP).
     *
     * Cryptographic-identity safety: when both `selfVeloxId` and `veloxId` (or `selfCertSha256`
     * and `certSha256`) are present and explicitly DIFFERENT, a stale RFC 1918 LAN IP collision
     * (e.g. router DHCP lease reuse after a PC went offline) will NOT misclassify a distinct
     * remote device as self. Loopback (`127.*`, `::1`, `localhost`) is always rejected when
     * `candidateIps` are checked.
     */
    fun isSelfDeviceIdentity(
        veloxId: String? = null,
        certSha256: String? = null,
        userTag: String? = null,
        candidateIps: Collection<String> = emptyList(),
        selfVeloxId: String? = null,
        selfCertSha256: String? = null,
        selfUserTag: String? = null,
        selfIps: Set<String> = emptySet(),
    ): Boolean {
        val cleanSelfVid = selfVeloxId?.trim()?.takeIf { it.isNotEmpty() }
        val cleanVid = veloxId?.trim()?.takeIf { it.isNotEmpty() }
        if (cleanSelfVid != null && cleanVid != null && cleanVid.equals(cleanSelfVid, ignoreCase = true)) {
            return true
        }
        val cleanSelfCert = sanitizeFingerprint(selfCertSha256)
        val cleanCert = sanitizeFingerprint(certSha256)
        if (cleanSelfCert != null && cleanCert != null && cleanCert.equals(cleanSelfCert, ignoreCase = true)) {
            return true
        }
        val cleanSelfTag = sanitizeUserTag(selfUserTag)
        val cleanTag = sanitizeUserTag(userTag)
        if (cleanSelfTag != null && cleanTag != null && cleanTag.equals(cleanSelfTag, ignoreCase = true)) {
            return true
        }

        val hasDistinctRemoteCryptoId =
            (cleanSelfVid != null && cleanVid != null && !cleanVid.equals(cleanSelfVid, ignoreCase = true)) ||
                (cleanSelfCert != null && cleanCert != null && !cleanCert.equals(cleanSelfCert, ignoreCase = true))

        val normalizedSelfIps = selfIps
            .asSequence()
            .map { it.trim().trim('[', ']').lowercase(Locale.US) }
            .filter { it.isNotEmpty() }
            .toSet()
        for (raw in candidateIps) {
            val host = raw.trim().trim('[', ']').lowercase(Locale.US)
            if (host.isEmpty()) continue
            if (host == "localhost" ||
                host == "::1" ||
                host == "0:0:0:0:0:0:0:1" ||
                host == "0.0.0.0" ||
                host.startsWith("127.") ||
                host.startsWith("::ffff:127.")
            ) {
                return true
            }
            if (!hasDistinctRemoteCryptoId && host in normalizedSelfIps) {
                return true
            }
        }
        return false
    }

    /**
     * Removes any non-invite saved friend or cached peer that matches this device's own identity
     * (self-healing cleanup for devices accidentally saved prior to v0.26.1).
     */
    fun pruneSelfFromSavedDevices(
        context: Context,
        selfCertSha256: String?,
        selfVeloxId: String?,
        selfUserTag: String?,
        selfIps: Set<String> = emptySet(),
    ): List<SavedFriend> = synchronized(friendsLock) {
        val existing = getSavedFriends(context)
        val cleaned = existing.filterNot { item ->
            !isLocalGuestInvite(item) && isSelfDeviceIdentity(
                veloxId = item.veloxId,
                certSha256 = item.certSha256,
                userTag = item.userTag,
                candidateIps = emptyList(),
                selfVeloxId = selfVeloxId,
                selfCertSha256 = selfCertSha256,
                selfUserTag = selfUserTag,
                selfIps = emptySet(),
            )
        }
        if (cleaned.size != existing.size) {
            persistFriendsLocked(context, cleaned)
        }
        val savedPeers = getSavedPeers(context)
        val cleanedPeers = savedPeers.filterNot { peer ->
            isSelfDeviceIdentity(
                veloxId = peer.veloxId,
                userTag = peer.userTag,
                candidateIps = listOfNotNull(peer.ip, peer.lanIp),
                selfVeloxId = selfVeloxId,
                selfCertSha256 = selfCertSha256,
                selfUserTag = selfUserTag,
                selfIps = selfIps,
            )
        }
        if (cleanedPeers.size != savedPeers.size) {
            savePeers(context, cleanedPeers)
        }
        cleaned
    }

    fun saveFriend(context: Context, friend: SavedFriend): List<SavedFriend> =
        upsertSavedFriend(context, friend)

    fun upsertSavedFriend(context: Context, friend: SavedFriend): List<SavedFriend> =
        synchronized(friendsLock) {
            val existing = getSavedFriends(context)
            if (!isLocalGuestInvite(friend)) {
                val ownCert = getPhoneHostCertSha256(context)
                    ?: getOrCreateDeviceIdentitySha256(context)
                val ownTag = getSavedUserTag(context)
                val ownVid = ownCert?.takeIf { it.length == 64 }?.let { c ->
                    try {
                        com.velox.remote.ffi.deriveVeloxId(c).trim().uppercase(Locale.US)
                    } catch (_: LinkageError) {
                        null
                    } catch (_: RuntimeException) {
                        null
                    }
                }
                if (isSelfDeviceIdentity(
                        veloxId = friend.veloxId,
                        certSha256 = friend.certSha256,
                        userTag = friend.userTag,
                        selfVeloxId = ownVid,
                        selfCertSha256 = ownCert,
                        selfUserTag = ownTag,
                    )
                ) {
                    return existing
                }
            }
            val capped = mergeUpsertSavedFriendList(existing, friend) ?: return existing
            persistFriendsLocked(context, capped)
            capped
        }

    internal fun mergeUpsertSavedFriendList(
        existing: List<SavedFriend>,
        friend: SavedFriend,
    ): List<SavedFriend>? {
        val sanitized = sanitizeFriend(friend) ?: return null
        val incomingIsInvite = isLocalGuestInvite(sanitized)
        val incomingRank = accessRank(sanitized.access)
        val updated = ArrayList<SavedFriend>(minOf(existing.size + 1, MAX_SAVED_FRIENDS))
        var mergedSanitized = sanitized
        var replacedIndex = -1
        for (item in existing) {
            val sameVeloxId = item.veloxId.equals(sanitized.veloxId, ignoreCase = true)
            val samePhysicalCert = !incomingIsInvite && !isLocalGuestInvite(item) &&
                item.certSha256.equals(sanitized.certSha256, ignoreCase = true)
            if (sameVeloxId || samePhysicalCert) {
                mergedSanitized = mergedSanitized.copy(
                    userTag = mergedSanitized.userTag ?: item.userTag,
                    lanIp = mergedSanitized.lanIp ?: item.lanIp,
                    tailscaleIp = mergedSanitized.tailscaleIp ?: item.tailscaleIp,
                    publicEndpoint = mergedSanitized.publicEndpoint ?: item.publicEndpoint,
                    signalingServer = mergedSanitized.signalingServer ?: item.signalingServer,
                    macAddress = mergedSanitized.macAddress ?: item.macAddress,
                    inboxPubkey = mergedSanitized.inboxPubkey ?: item.inboxPubkey,
                    isFavorite = mergedSanitized.isFavorite || item.isFavorite,
                )
                if (replacedIndex < 0) {
                    updated.add(mergedSanitized)
                    replacedIndex = updated.lastIndex
                } else {
                    updated[replacedIndex] = mergedSanitized
                }
                continue
            }
            // If saving a full "Libero" (unattended) remote device, drop superseded duplicate
            // remote entries for the exact same physical device (by cert, unique Tailscale IP, or name;
            // never solely by private RFC1918 LAN IP which can collide across separate home networks).
            if (!incomingIsInvite && sanitized.access.equals("unattended", ignoreCase = true) && !isLocalGuestInvite(item)) {
                val sameTs = !item.tailscaleIp.isNullOrBlank() &&
                    item.tailscaleIp.equals(sanitized.tailscaleIp, ignoreCase = true)
                val sameName = item.name.trim().equals(sanitized.name.trim(), ignoreCase = true)
                if ((sameTs || sameName) && accessRank(item.access) <= incomingRank) {
                    val mergedTag = mergedSanitized.userTag ?: item.userTag
                    val mergedMac = mergedSanitized.macAddress ?: item.macAddress
                    val mergedInbox = mergedSanitized.inboxPubkey ?: item.inboxPubkey
                    val mergedFavorite = mergedSanitized.isFavorite || item.isFavorite
                    if (mergedTag != mergedSanitized.userTag ||
                        mergedMac != mergedSanitized.macAddress ||
                        mergedInbox != mergedSanitized.inboxPubkey ||
                        mergedFavorite != mergedSanitized.isFavorite
                    ) {
                        mergedSanitized = mergedSanitized.copy(
                            userTag = mergedTag,
                            macAddress = mergedMac,
                            inboxPubkey = mergedInbox,
                            isFavorite = mergedFavorite,
                        )
                        if (replacedIndex >= 0) {
                            updated[replacedIndex] = mergedSanitized
                        }
                    }
                    continue
                }
            }
            updated.add(item)
        }
        if (replacedIndex < 0) {
            updated.add(0, mergedSanitized)
        }
        return if (updated.size > MAX_SAVED_FRIENDS) {
            updated.subList(0, MAX_SAVED_FRIENDS).toList()
        } else {
            updated
        }
    }

    /**
     * Toggles [SavedFriend.isFavorite] for the friend matching [friendKey] (matched by `veloxId`,
     * optional `"friend:<veloxId>"` key, `userTag`, or `certSha256`), persists atomically, refreshes
     * Home Screen widgets, and returns the new favorite state (`false` if not found).
     */
    fun toggleFavoriteFriend(context: Context, friendKey: String): Boolean {
        val appCtx = context.applicationContext ?: context
        val toggledState = synchronized(friendsLock) {
            val existing = getSavedFriends(appCtx)
            val (updated, newFav) = toggleFavoriteInList(existing, friendKey) ?: return@synchronized null
            persistFriendsLocked(appCtx, updated)
            newFav
        } ?: return false
        VeloxQuickWidgetProvider.refreshAll(appCtx)
        return toggledState
    }

    internal fun toggleFavoriteInList(
        existing: List<SavedFriend>,
        friendKey: String,
    ): Pair<List<SavedFriend>, Boolean>? {
        val raw = friendKey.trim()
        if (raw.isEmpty()) return null
        val normalizedKey = if (raw.startsWith("friend:", ignoreCase = true)) {
            raw.substring("friend:".length).trim()
        } else {
            raw
        }
        if (normalizedKey.isEmpty()) return null

        var matchedNewState: Boolean? = null
        val updated = existing.map { item ->
            if (matchedNewState == null && matchesFriendKey(item, normalizedKey)) {
                val nextFav = !item.isFavorite
                matchedNewState = nextFav
                item.copy(isFavorite = nextFav)
            } else {
                item
            }
        }
        val newFav = matchedNewState ?: return null
        return updated to newFav
    }

    private fun matchesFriendKey(friend: SavedFriend, cleanKey: String): Boolean =
        friend.veloxId.equals(cleanKey, ignoreCase = true) ||
            (!friend.userTag.isNullOrBlank() && friend.userTag.equals(cleanKey, ignoreCase = true)) ||
            friend.certSha256.equals(cleanKey, ignoreCase = true)

    /**
     * Atomically updates `macAddress` on an already-saved friend inside `friendsLock`.
     * Never resurrects or inserts a friend that was removed concurrently; returns `null` if
     * the friend no longer exists or already has the same normalized MAC.
     */
    fun updateSavedFriendMacAddress(
        context: Context,
        veloxId: String,
        macAddress: String,
    ): List<SavedFriend>? =
        synchronized(friendsLock) {
            val cleanId = veloxId.trim()
            val cleanMac = normalizeMacAddress(macAddress) ?: return null
            if (cleanId.isEmpty()) return null
            val existing = getSavedFriends(context)
            var changed = false
            val updated = existing.map { item ->
                if (item.veloxId.equals(cleanId, ignoreCase = true)) {
                    val currentMac = normalizeMacAddress(item.macAddress)
                    if (!cleanMac.equals(currentMac, ignoreCase = true)) {
                        changed = true
                        item.copy(macAddress = cleanMac)
                    } else {
                        item
                    }
                } else {
                    item
                }
            }
            if (!changed) return null
            persistFriendsLocked(context, updated)
            updated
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
            removeInboundFriendSecret(context, cleanId)
            remaining
        }

    fun getInboundFriendSecrets(context: Context): List<InboundFriendSecret> =
        synchronized(inboundSecretsLock) {
            val prefs = (context.applicationContext ?: context)
                .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val raw = prefs.getString(KEY_INBOUND_FRIEND_SECRETS, null)?.trim().orEmpty()
            if (raw.isEmpty()) return emptyList()
            val array = try {
                JSONArray(raw)
            } catch (_: JSONException) {
                return emptyList()
            }
            val out = ArrayList<InboundFriendSecret>(minOf(array.length(), MAX_INBOUND_SECRETS))
            val seenIds = HashSet<String>()
            val limit = minOf(array.length(), MAX_INBOUND_SECRETS)
            for (i in 0 until limit) {
                val obj = array.optJSONObject(i) ?: continue
                val cleanId = sanitizeVeloxId(obj.optNonNullString("veloxId")) ?: continue
                val cleanSecret = sanitizeFriendSecret(obj.optNonNullString("secret")) ?: continue
                val cleanName = sanitizeLabel(obj.optNonNullString("name"), 128) ?: cleanId
                val cleanTag = sanitizeUserTag(obj.optNonNullString("userTag"))
                val cleanAccess = normalizeFriendAccess(obj.optNonNullString("access"))
                if (seenIds.add(cleanId.lowercase(Locale.US))) {
                    out.add(
                        InboundFriendSecret(
                            veloxId = cleanId,
                            userTag = cleanTag,
                            name = cleanName,
                            secret = cleanSecret,
                            access = cleanAccess,
                        ),
                    )
                }
            }
            out
        }

    fun saveInboundFriendSecret(context: Context, grant: InboundFriendSecret) =
        synchronized(inboundSecretsLock) {
            val cleanId = sanitizeVeloxId(grant.veloxId) ?: return
            val cleanSecret = sanitizeFriendSecret(grant.secret) ?: return
            val cleanName = sanitizeLabel(grant.name, 128) ?: cleanId
            val cleanTag = sanitizeUserTag(grant.userTag)
            val cleanAccess = normalizeFriendAccess(grant.access)
            val sanitized = InboundFriendSecret(
                veloxId = cleanId,
                userTag = cleanTag,
                name = cleanName,
                secret = cleanSecret,
                access = cleanAccess,
            )
            val existing = getInboundFriendSecrets(context)
            val updated = ArrayList<InboundFriendSecret>(minOf(existing.size + 1, MAX_INBOUND_SECRETS))
            var replaced = false
            for (item in existing) {
                if (item.veloxId.equals(cleanId, ignoreCase = true)) {
                    updated.add(sanitized.copy(userTag = sanitized.userTag ?: item.userTag))
                    replaced = true
                } else {
                    updated.add(item)
                }
            }
            if (!replaced) {
                updated.add(0, sanitized)
            }
            persistInboundSecretsLocked(context, updated.take(MAX_INBOUND_SECRETS))
        }

    fun removeInboundFriendSecret(context: Context, veloxId: String) =
        synchronized(inboundSecretsLock) {
            val cleanId = veloxId.trim()
            if (cleanId.isEmpty()) return
            val existing = getInboundFriendSecrets(context)
            val remaining = existing.filterNot { it.veloxId.equals(cleanId, ignoreCase = true) }
            if (remaining.size != existing.size) {
                persistInboundSecretsLocked(context, remaining)
            }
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
                    userTag = obj.optNonNullString("userTag"),
                    veloxId = obj.optNonNullString("veloxId"),
                    macAddress = obj.optNonNullString("macAddress") ?: obj.optNonNullString("mac"),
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
            if (sanitized.userTag != null) {
                obj.put("userTag", sanitized.userTag)
            }
            if (sanitized.veloxId != null) {
                obj.put("veloxId", sanitized.veloxId)
            }
            if (sanitized.macAddress != null) {
                obj.put("macAddress", sanitized.macAddress)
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
        val serialized = serializeSavedFriendsJson(friends)
        prefs.edit {
            if (serialized.isNotEmpty()) {
                putString(KEY_SAVED_FRIENDS, serialized)
            } else {
                remove(KEY_SAVED_FRIENDS)
            }
        }
    }

    internal fun serializeSavedFriendsJson(friends: List<SavedFriend>): String {
        val capped = friends.take(MAX_SAVED_FRIENDS)
        if (capped.isEmpty()) return ""
        val sb = StringBuilder(capped.size * 220)
        sb.append('[')
        for ((index, friend) in capped.withIndex()) {
            if (index > 0) sb.append(',')
            sb.append('{')
            SimpleJsonObjectArrayCodec.appendStringField(sb, "veloxId", friend.veloxId, first = true)
            SimpleJsonObjectArrayCodec.appendStringField(sb, "name", friend.name)
            SimpleJsonObjectArrayCodec.appendStringField(sb, "certSha256", friend.certSha256)
            SimpleJsonObjectArrayCodec.appendStringField(sb, "friendSecret", friend.friendSecret)
            SimpleJsonObjectArrayCodec.appendStringField(sb, "access", friend.access)
            SimpleJsonObjectArrayCodec.appendStringField(sb, "os", friend.os)
            SimpleJsonObjectArrayCodec.appendIntField(sb, "port", friend.port)
            SimpleJsonObjectArrayCodec.appendBooleanField(sb, "isFavorite", friend.isFavorite)
            friend.lanIp?.let { SimpleJsonObjectArrayCodec.appendStringField(sb, "lanIp", it) }
            friend.publicEndpoint?.let { SimpleJsonObjectArrayCodec.appendStringField(sb, "publicEndpoint", it) }
            friend.tailscaleIp?.let { SimpleJsonObjectArrayCodec.appendStringField(sb, "tailscaleIp", it) }
            friend.signalingServer?.let { SimpleJsonObjectArrayCodec.appendStringField(sb, "signalingServer", it) }
            friend.userTag?.let { SimpleJsonObjectArrayCodec.appendStringField(sb, "userTag", it) }
            friend.macAddress?.let { SimpleJsonObjectArrayCodec.appendStringField(sb, "macAddress", it) }
            friend.inboxPubkey?.let { SimpleJsonObjectArrayCodec.appendStringField(sb, "inboxPubkey", it) }
            sb.append('}')
        }
        sb.append(']')
        return sb.toString()
    }

    private fun persistInboundSecretsLocked(context: Context, grants: List<InboundFriendSecret>) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val array = JSONArray()
        for (grant in grants.take(MAX_INBOUND_SECRETS)) {
            val obj = JSONObject()
                .put("veloxId", grant.veloxId)
                .put("name", grant.name)
                .put("secret", grant.secret)
                .put("access", grant.access)
            grant.userTag?.let { obj.put("userTag", it) }
            array.put(obj)
        }
        prefs.edit {
            if (array.length() > 0) {
                putString(KEY_INBOUND_FRIEND_SECRETS, array.toString())
            } else {
                remove(KEY_INBOUND_FRIEND_SECRETS)
            }
        }
    }

    private fun readRetiredTagsLocked(prefs: android.content.SharedPreferences): List<String> {
        val raw = prefs.getString(KEY_RETIRED_TAGS, null)?.trim().orEmpty()
        if (raw.isEmpty()) return emptyList()
        val array = try {
            JSONArray(raw)
        } catch (_: JSONException) {
            return emptyList()
        }
        val out = ArrayList<String>(minOf(array.length(), MAX_RETIRED_TAGS))
        val seen = HashSet<String>()
        val limit = minOf(array.length(), MAX_RETIRED_TAGS)
        for (i in 0 until limit) {
            if (array.isNull(i)) continue
            val tag = sanitizeUserTag(array.optString(i, "")) ?: continue
            if (seen.add(tag.lowercase(Locale.US))) {
                out.add(tag)
            }
        }
        return out
    }

    fun sanitizeUserTag(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 32) return null
        if (trimmed.any { it.isISOControl() || it.isWhitespace() }) return null
        val hashIdx = trimmed.lastIndexOf('#')
        if (hashIdx <= 0 || hashIdx != trimmed.indexOf('#')) return null
        val name = sanitizeStoredUsername(trimmed.substring(0, hashIdx)) ?: return null
        val code = sanitizeCode5(trimmed.substring(hashIdx + 1)) ?: return null
        return "$name#$code"
    }

    private fun sanitizeStoredUsername(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length < 3 || trimmed.length > 24) return null
        val first = trimmed[0]
        if (first !in 'a'..'z' && first !in 'A'..'Z' && first !in '0'..'9') return null
        if (!trimmed.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '_' || it == '-' }) {
            return null
        }
        return trimmed
    }

    private fun sanitizeCode5(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length != 5 || !trimmed.all { it in '0'..'9' }) return null
        return trimmed
    }

    private fun extractCode5(tag: String): String? {
        val idx = tag.lastIndexOf('#')
        if (idx < 0 || idx + 1 >= tag.length) return null
        return sanitizeCode5(tag.substring(idx + 1))
    }

    private fun fallbackSanitizeUsername(raw: String): String {
        val filtered = buildString(24) {
            for (ch in raw.trim()) {
                if (ch in 'a'..'z' || ch in 'A'..'Z' || ch in '0'..'9' || ch == '_' || ch == '-') {
                    append(ch)
                    if (length >= 24) break
                }
            }
        }.trimStart('_', '-')
        return if (filtered.length >= 3) filtered else "VeloxUser"
    }

    private fun friendlyUsernameError(raw: String?): String {
        val lower = raw?.lowercase(Locale.US).orEmpty()
        return when {
            "3..=24" in lower || "2..=24" in lower || "characters" in lower || "empty" in lower ->
                tr("Lo username deve avere tra 3 e 24 caratteri.")
            "start with" in lower ->
                tr("Lo username deve iniziare con una lettera o un numero.")
            "control" in lower ->
                tr("Lo username contiene caratteri non consentiti.")
            else ->
                tr("Usa solo lettere, numeri, '_' o '-' (3–24 caratteri).")
        }
    }

    private fun isUnsafeDisplayChar(ch: Char): Boolean =
        ch.isISOControl() ||
            ch == '\u2028' ||
            ch == '\u2029' ||
            ch == '\u061C' ||
            ch == '\u200E' ||
            ch == '\u200F' ||
            ch in '\u202A'..'\u202E' ||
            ch in '\u2066'..'\u2069'

    fun sanitizeDisplayText(raw: String?, maxLen: Int = 128): String? {
        val cleaned = raw?.trim()
            ?.filterNot(::isUnsafeDisplayChar)
            ?.take(maxLen)
            ?.trim()
            .orEmpty()
        return cleaned.takeIf { it.isNotEmpty() }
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

    fun normalizeMacAddress(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length != 17) return null
        val sep = trimmed[2]
        if (sep != ':' && sep != '-') return null
        val octets = IntArray(6)
        for (i in 0 until 6) {
            val base = i * 3
            if (i > 0 && trimmed[base - 1] != sep) return null
            val hi = hexDigitValue(trimmed[base]) ?: return null
            val lo = hexDigitValue(trimmed[base + 1]) ?: return null
            octets[i] = (hi shl 4) or lo
        }
        // Reject all-zero, broadcast (FF:FF:FF:FF:FF:FF), and IEEE 802 multicast addresses (LSB of first octet == 1).
        if (octets.all { it == 0 }) return null
        if (octets.all { it == 0xFF }) return null
        if ((octets[0] and 0x01) != 0) return null
        return buildString(17) {
            for (i in 0 until 6) {
                if (i > 0) append(':')
                val v = octets[i]
                append(UPPER_HEX_CHARS[v ushr 4])
                append(UPPER_HEX_CHARS[v and 0x0F])
            }
        }
    }

    private fun hexDigitValue(ch: Char): Int? = when (ch) {
        in '0'..'9' -> ch - '0'
        in 'a'..'f' -> ch - 'a' + 10
        in 'A'..'F' -> ch - 'A' + 10
        else -> null
    }

    private const val UPPER_HEX_CHARS = "0123456789ABCDEF"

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
            userTag = sanitizeUserTag(friend.userTag),
            macAddress = normalizeMacAddress(friend.macAddress),
            inboxPubkey = sanitizeInboxKeyB64(friend.inboxPubkey),
            isFavorite = friend.isFavorite,
        )
    }

    private fun sanitizePendingCloudRequest(
        req: PendingCloudFriendRequest,
    ): PendingCloudFriendRequest? {
        val cleanReqId = sanitizeHexId(req.requestId) ?: return null
        val cleanFromId = sanitizeVeloxId(req.fromVeloxId) ?: return null
        val cleanTag = sanitizeUserTag(req.fromTag) ?: return null
        val cleanCert = sanitizeFingerprint(req.fromCertSha256) ?: return null
        val cleanPubkey = sanitizeInboxKeyB64(req.fromInboxPubkey) ?: return null
        val cleanSecret = sanitizeFriendSecret(req.proposedSecret) ?: return null
        val cleanName = sanitizeLabel(req.fromName, 64) ?: cleanTag
        val cleanOs = sanitizeLabel(req.fromOs, 24)?.lowercase(Locale.US) ?: "windows"
        val cleanSecCode = sanitizeDisplayText(req.securityCode, 24).orEmpty()
        val cleanPort = req.fromPort.takeIf { it in 1..65_535 } ?: DEFAULT_PORT
        return PendingCloudFriendRequest(
            requestId = cleanReqId,
            fromVeloxId = cleanFromId,
            fromTag = cleanTag,
            fromName = cleanName,
            fromOs = cleanOs,
            fromCertSha256 = cleanCert,
            fromInboxPubkey = cleanPubkey,
            securityCode = cleanSecCode,
            proposedSecret = cleanSecret,
            fromLanIp = sanitizeEndpointToken(req.fromLanIp),
            fromTailscaleIp = sanitizeEndpointToken(req.fromTailscaleIp),
            fromPubAddr = sanitizeEndpointToken(req.fromPubAddr),
            fromPort = cleanPort,
            createdAt = req.createdAt.coerceAtLeast(0L),
        )
    }

    private fun sanitizeHexId(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length !in 12..64) return null
        if (!trimmed.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) return null
        return trimmed
    }

    fun sanitizeInboxKeyB64(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length !in 16..128) return null
        if (!trimmed.all {
                it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' ||
                    it == '+' || it == '/' || it == '=' || it == '_' || it == '-'
            }
        ) {
            return null
        }
        return trimmed
    }

    private fun sanitizeCloudOwnerToken(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.length !in 32..128) return null
        if (!trimmed.all {
                it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '_' || it == '-'
            }
        ) {
            return null
        }
        return trimmed
    }

    private fun generateFallbackHexToken48(): String {
        val bytes = ByteArray(24)
        SecureRandom().nextBytes(bytes)
        return buildString(48) {
            for (b in bytes) {
                val v = b.toInt() and 0xFF
                append(LOWER_HEX_CHARS[v ushr 4])
                append(LOWER_HEX_CHARS[v and 0x0F])
            }
        }
    }

    private const val LOWER_HEX_CHARS = "0123456789abcdef"

    private fun sanitizeHostToken(raw: String?): String? {
        val trimmed = raw?.trim().orEmpty()
        if (trimmed.isEmpty() || trimmed.length > 64) return null
        if (trimmed.any { it.isISOControl() || it.isWhitespace() }) return null
        return trimmed
    }

    private fun sanitizeLabel(raw: String?, maxLen: Int): String? =
        sanitizeDisplayText(raw, maxLen)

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
            userTag = sanitizeUserTag(peer.userTag),
            veloxId = sanitizeVeloxId(peer.veloxId),
            macAddress = normalizeMacAddress(peer.macAddress),
            batteryPct = peer.batteryPct?.takeIf { it in 0..100 },
            charging = peer.batteryPct?.let { it in 0..100 } == true && peer.charging,
            rttMs = peer.rttMs?.takeIf { it in 0..9_999 },
        )
    }

    private fun JSONObject.optNonNullString(key: String): String? {
        if (!has(key) || isNull(key)) return null
        return optString(key, "").trim().takeIf { it.isNotEmpty() }
    }

    /**
     * Persists custom Deck tile overrides (`slotIndex -> (actionId, customLabel)`), max 12 slots.
     */
    fun getDeckTileOverrides(context: Context): Map<Int, Pair<String, String>> =
        synchronized(deckTilesLock) {
            val prefs = (context.applicationContext ?: context)
                .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val raw = prefs.getString(KEY_DECK_TILES, null)?.trim().orEmpty()
            if (raw.isEmpty()) return emptyMap()
            val obj = try {
                JSONObject(raw)
            } catch (_: JSONException) {
                return emptyMap()
            }
            val result = LinkedHashMap<Int, Pair<String, String>>()
            val keys = obj.keys()
            while (keys.hasNext()) {
                val k = keys.next()
                val slot = k.toIntOrNull() ?: continue
                if (slot !in 0..11) continue
                val entry = obj.optJSONObject(k) ?: continue
                val actionId = entry.optNonNullString("actionId")?.take(32) ?: continue
                if (!actionId.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '_' }) {
                    continue
                }
                val label = sanitizeDisplayText(entry.optString("label", ""), 24).orEmpty()
                result[slot] = actionId to label
            }
            result
        }

    fun saveDeckTileOverride(
        context: Context,
        slotIndex: Int,
        actionId: String,
        customLabel: String,
    ): Map<Int, Pair<String, String>> = synchronized(deckTilesLock) {
        if (slotIndex !in 0..11) return getDeckTileOverrides(context)
        val cleanAction = actionId.trim().take(32)
        if (cleanAction.isEmpty() ||
            !cleanAction.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '_' }
        ) {
            return getDeckTileOverrides(context)
        }
        val cleanLabel = sanitizeDisplayText(customLabel, 24).orEmpty()
        val current = LinkedHashMap(getDeckTileOverrides(context))
        current[slotIndex] = cleanAction to cleanLabel
        persistDeckTileOverridesLocked(context, current)
        current
    }

    fun resetDeckTileOverrides(context: Context) = synchronized(deckTilesLock) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit { remove(KEY_DECK_TILES) }
    }

    private fun persistDeckTileOverridesLocked(
        context: Context,
        overrides: Map<Int, Pair<String, String>>,
    ) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        if (overrides.isEmpty()) {
            prefs.edit { remove(KEY_DECK_TILES) }
            return
        }
        val root = JSONObject()
        for ((slot, pair) in overrides) {
            if (slot !in 0..11) continue
            root.put(
                slot.toString(),
                JSONObject()
                    .put("actionId", pair.first)
                    .put("label", pair.second),
            )
        }
        prefs.edit { putString(KEY_DECK_TILES, root.toString()) }
    }

    fun getOrCreateWidgetAuthToken(context: Context): String = synchronized(widgetAuthTokenLock) {
        val prefs = (context.applicationContext ?: context)
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val existing = prefs.getString(KEY_WIDGET_AUTH_TOKEN, null)?.trim().orEmpty()
        if (existing.length == 64 && existing.all { it in '0'..'9' || it in 'a'..'f' }) {
            return existing
        }
        val bytes = ByteArray(32)
        SecureRandom().nextBytes(bytes)
        val sb = StringBuilder(64)
        for (b in bytes) {
            val v = b.toInt() and 0xFF
            sb.append(HEX_CHARS[v ushr 4])
            sb.append(HEX_CHARS[v and 0x0F])
        }
        val created = sb.toString()
        prefs.edit { putString(KEY_WIDGET_AUTH_TOKEN, created) }
        created
    }

    fun isValidWidgetAuthToken(context: Context, candidate: String?): Boolean {
        if (candidate.isNullOrEmpty() || candidate.length != 64) return false
        val stored = synchronized(widgetAuthTokenLock) {
            val prefs = (context.applicationContext ?: context)
                .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            prefs.getString(KEY_WIDGET_AUTH_TOKEN, null)?.trim().orEmpty()
        }
        if (stored.length != 64) return false
        return MessageDigest.isEqual(
            stored.toByteArray(Charsets.UTF_8),
            candidate.toByteArray(Charsets.UTF_8),
        )
    }
}

/**
 * Pure-Kotlin RFC-8259 JSON codec for flat object arrays (`[{"k":"v","n":47984,"b":true}, ...]`),
 * 100% compatible with legacy `org.json.JSONArray`/`JSONObject` strings and JVM unit tests.
 */
internal object SimpleJsonObjectArrayCodec {

    class ParsedObject(private val values: Map<String, Any?>) {
        fun nonBlankString(key: String): String? {
            val v = values[key] ?: return null
            val s = when (v) {
                is String -> v
                is Number, is Boolean -> v.toString()
                else -> return null
            }.trim()
            return s.takeIf { it.isNotEmpty() }
        }

        fun intOrDefault(key: String, defaultValue: Int): Int {
            return when (val v = values[key]) {
                is Number -> v.toInt()
                is String -> v.trim().toIntOrNull() ?: defaultValue
                else -> defaultValue
            }
        }

        fun booleanOrDefault(key: String, defaultValue: Boolean): Boolean {
            return when (val v = values[key]) {
                is Boolean -> v
                is String -> when (v.trim().lowercase(Locale.US)) {
                    "true", "1" -> true
                    "false", "0" -> false
                    else -> defaultValue
                }
                is Number -> v.toInt() != 0
                else -> defaultValue
            }
        }
    }

    fun appendStringField(sb: StringBuilder, key: String, value: String, first: Boolean = false) {
        if (!first) sb.append(',')
        appendJsonQuoted(sb, key)
        sb.append(':')
        appendJsonQuoted(sb, value)
    }

    fun appendIntField(sb: StringBuilder, key: String, value: Int, first: Boolean = false) {
        if (!first) sb.append(',')
        appendJsonQuoted(sb, key)
        sb.append(':').append(value)
    }

    fun appendBooleanField(sb: StringBuilder, key: String, value: Boolean, first: Boolean = false) {
        if (!first) sb.append(',')
        appendJsonQuoted(sb, key)
        sb.append(':').append(if (value) "true" else "false")
    }

    private fun appendJsonQuoted(sb: StringBuilder, raw: String) {
        sb.append('"')
        for (ch in raw) {
            when (ch) {
                '"' -> sb.append("\\\"")
                '\\' -> sb.append("\\\\")
                '\b' -> sb.append("\\b")
                '\u000C' -> sb.append("\\f")
                '\n' -> sb.append("\\n")
                '\r' -> sb.append("\\r")
                '\t' -> sb.append("\\t")
                else -> {
                    if (ch.code < 0x20) {
                        val hex = "0123456789abcdef"
                        sb.append("\\u00")
                        sb.append(hex[(ch.code ushr 4) and 0x0F])
                        sb.append(hex[ch.code and 0x0F])
                    } else {
                        sb.append(ch)
                    }
                }
            }
        }
        sb.append('"')
    }

    fun parseArrayOfObjects(raw: String, maxItems: Int): List<ParsedObject>? {
        val scanner = Scanner(raw)
        scanner.skipWs()
        if (!scanner.consumeIf('[')) return null
        val result = ArrayList<ParsedObject>(minOf(maxItems, 16))
        scanner.skipWs()
        if (scanner.consumeIf(']')) return result

        while (true) {
            scanner.skipWs()
            if (scanner.peek() == '{') {
                val obj = scanner.readObject() ?: return null
                if (result.size < maxItems) {
                    result.add(ParsedObject(obj))
                }
            } else {
                if (!scanner.skipAnyValue()) return null
            }
            scanner.skipWs()
            if (scanner.consumeIf(',')) continue
            if (scanner.consumeIf(']')) break
            return null
        }
        return result
    }

    private class Scanner(private val src: String) {
        private var pos: Int = 0

        fun skipWs() {
            while (pos < src.length && src[pos].isWhitespace()) {
                pos += 1
            }
        }

        fun peek(): Char? = if (pos < src.length) src[pos] else null

        fun consumeIf(expected: Char): Boolean {
            if (pos < src.length && src[pos] == expected) {
                pos += 1
                return true
            }
            return false
        }

        fun readObject(): Map<String, Any?>? {
            if (!consumeIf('{')) return null
            skipWs()
            val map = LinkedHashMap<String, Any?>()
            if (consumeIf('}')) return map
            while (true) {
                skipWs()
                val key = readString() ?: return null
                skipWs()
                if (!consumeIf(':')) return null
                skipWs()
                val (ok, value) = readScalarOrSkipComplex()
                if (!ok) return null
                map[key] = value
                skipWs()
                if (consumeIf(',')) continue
                if (consumeIf('}')) break
                return null
            }
            return map
        }

        fun readString(): String? {
            if (!consumeIf('"')) return null
            val sb = StringBuilder()
            while (pos < src.length) {
                val ch = src[pos++]
                if (ch == '"') return sb.toString()
                if (ch == '\\') {
                    if (pos >= src.length) return null
                    when (val esc = src[pos++]) {
                        '"', '\\', '/' -> sb.append(esc)
                        'b' -> sb.append('\b')
                        'f' -> sb.append('\u000C')
                        'n' -> sb.append('\n')
                        'r' -> sb.append('\r')
                        't' -> sb.append('\t')
                        'u' -> {
                            if (pos + 4 > src.length) return null
                            val hex = src.substring(pos, pos + 4)
                            val code = hex.toIntOrNull(16) ?: return null
                            sb.append(code.toChar())
                            pos += 4
                        }
                        else -> return null
                    }
                } else {
                    sb.append(ch)
                }
            }
            return null
        }

        private fun readScalarOrSkipComplex(): Pair<Boolean, Any?> {
            val c = peek() ?: return false to null
            return when (c) {
                '"' -> {
                    val s = readString() ?: return false to null
                    true to s
                }
                't' -> {
                    if (src.startsWith("true", pos)) {
                        pos += 4
                        true to true
                    } else {
                        false to null
                    }
                }
                'f' -> {
                    if (src.startsWith("false", pos)) {
                        pos += 5
                        true to false
                    } else {
                        false to null
                    }
                }
                'n' -> {
                    if (src.startsWith("null", pos)) {
                        pos += 4
                        true to null
                    } else {
                        false to null
                    }
                }
                '{', '[' -> skipAnyValue() to null
                else -> {
                    val start = pos
                    while (pos < src.length) {
                        val ch = src[pos]
                        if (ch == ',' || ch == '}' || ch == ']' || ch.isWhitespace()) break
                        pos += 1
                    }
                    if (pos == start) return false to null
                    val token = src.substring(start, pos)
                    val num: Number = token.toLongOrNull()
                        ?: token.toDoubleOrNull()
                        ?: return false to null
                    true to num
                }
            }
        }

        fun skipAnyValue(depth: Int = 0): Boolean {
            if (depth > 16) return false
            skipWs()
            val c = peek() ?: return false
            when (c) {
                '"' -> return readString() != null
                '{' -> {
                    pos += 1
                    skipWs()
                    if (consumeIf('}')) return true
                    while (true) {
                        skipWs()
                        if (readString() == null) return false
                        skipWs()
                        if (!consumeIf(':')) return false
                        if (!skipAnyValue(depth + 1)) return false
                        skipWs()
                        if (consumeIf(',')) continue
                        if (consumeIf('}')) return true
                        return false
                    }
                }
                '[' -> {
                    pos += 1
                    skipWs()
                    if (consumeIf(']')) return true
                    while (true) {
                        if (!skipAnyValue(depth + 1)) return false
                        skipWs()
                        if (consumeIf(',')) continue
                        if (consumeIf(']')) return true
                        return false
                    }
                }
                else -> return readScalarOrSkipComplex().first
            }
        }
    }
}
