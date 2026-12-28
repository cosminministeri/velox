package com.velox.remote.tile

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.SystemClock
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import com.velox.remote.MainActivity
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import java.security.MessageDigest
import java.security.SecureRandom

const val ACTION_SEND_CLIPBOARD_QUICK = "com.velox.remote.action.SEND_CLIPBOARD_QUICK"

/**
 * Lightweight process-local bridge allowing `MainActivity` / `ActiveClientSession` to publish
 * active streaming host state for [VeloxClipboardTileService] and authorize single-use Quick
 * Settings clipboard push intents via a short-lived 128-bit CSPRNG token.
 */
object VeloxTileBridge {
    const val EXTRA_QUICK_CLIPBOARD_TOKEN = "com.velox.remote.extra.QUICK_CLIPBOARD_TOKEN"

    private const val QUICK_CLIPBOARD_TOKEN_BYTES = 16
    private const val QUICK_CLIPBOARD_TOKEN_TTL_MS = 15_000L
    private const val HEX_CHARS = "0123456789abcdef"

    private val stateLock = Any()
    private val tokenLock = Any()
    private val secureRandom = SecureRandom()

    @Volatile
    var activeHostLabel: String? = null

    private var activeSessionOwnerId: Long? = null
    private var pendingQuickClipboardToken: String? = null
    private var pendingQuickClipboardExpiryMs: Long = 0L

    fun hasActiveSession(): Boolean = !activeHostLabel.isNullOrBlank()

    fun setActiveSession(sessionId: Long, hostLabel: String?, context: Context? = null) {
        val cleanLabel = hostLabel?.takeIf { it.isNotBlank() }
        synchronized(stateLock) {
            activeSessionOwnerId = if (cleanLabel != null) sessionId else null
            activeHostLabel = cleanLabel
        }
        if (context != null) {
            requestTileUpdate(context)
        }
    }

    fun clearActiveSessionIfOwner(
        sessionId: Long,
        hostLabel: String,
        context: Context? = null,
    ): Boolean {
        val cleared = synchronized(stateLock) {
            val ownerMatches = activeSessionOwnerId == sessionId
            val legacyLabelMatches = activeSessionOwnerId == null && activeHostLabel == hostLabel
            if (ownerMatches || legacyLabelMatches) {
                activeSessionOwnerId = null
                activeHostLabel = null
                true
            } else {
                false
            }
        }
        if (cleared && context != null) {
            requestTileUpdate(context)
        }
        return cleared
    }

    fun clearActiveSession(context: Context? = null) {
        synchronized(stateLock) {
            activeSessionOwnerId = null
            activeHostLabel = null
        }
        if (context != null) {
            requestTileUpdate(context)
        }
    }

    fun issueQuickClipboardToken(): String {
        val bytes = ByteArray(QUICK_CLIPBOARD_TOKEN_BYTES)
        secureRandom.nextBytes(bytes)
        val sb = StringBuilder(bytes.size * 2)
        for (b in bytes) {
            val v = b.toInt() and 0xFF
            sb.append(HEX_CHARS[v ushr 4])
            sb.append(HEX_CHARS[v and 0x0F])
        }
        val token = sb.toString()
        synchronized(tokenLock) {
            pendingQuickClipboardToken = token
            pendingQuickClipboardExpiryMs =
                SystemClock.elapsedRealtime() + QUICK_CLIPBOARD_TOKEN_TTL_MS
        }
        return token
    }

    fun consumeQuickClipboardToken(candidate: String?): Boolean {
        synchronized(tokenLock) {
            val expected = pendingQuickClipboardToken ?: return false
            val now = SystemClock.elapsedRealtime()
            if (now > pendingQuickClipboardExpiryMs) {
                pendingQuickClipboardToken = null
                pendingQuickClipboardExpiryMs = 0L
                return false
            }
            if (candidate.isNullOrEmpty() || candidate.length > QUICK_CLIPBOARD_TOKEN_BYTES * 2) {
                return false
            }
            val matches = MessageDigest.isEqual(
                expected.toByteArray(Charsets.UTF_8),
                candidate.toByteArray(Charsets.UTF_8),
            )
            if (matches) {
                pendingQuickClipboardToken = null
                pendingQuickClipboardExpiryMs = 0L
            }
            return matches
        }
    }

    internal fun revokeQuickClipboardToken(token: String) {
        synchronized(tokenLock) {
            if (pendingQuickClipboardToken == token) {
                pendingQuickClipboardToken = null
                pendingQuickClipboardExpiryMs = 0L
            }
        }
    }

    fun requestTileUpdate(context: Context) {
        val appContext = context.applicationContext ?: context
        try {
            TileService.requestListeningState(
                appContext,
                ComponentName(appContext, VeloxClipboardTileService::class.java),
            )
        } catch (_: SecurityException) {
            // Tile service unavailable on restricted/managed profiles.
        } catch (_: IllegalArgumentException) {
            // Component unavailable.
        } catch (_: IllegalStateException) {
            // System service unavailable.
        }
    }
}

/**
 * Android Quick Settings Tile ("Appunti Velox") for 1-tap clipboard push to the active remote PC.
 *
 * Because Android 10–15 restricts background services from reading the primary clipboard without
 * UI window focus, tapping the tile brings [MainActivity] forward with
 * [ACTION_SEND_CLIPBOARD_QUICK] so it can safely read and dispatch the clipboard once focused.
 */
class VeloxClipboardTileService : TileService() {

    override fun onCreate() {
        super.onCreate()
        I18n.init(this)
    }

    override fun onTileAdded() {
        super.onTileAdded()
        I18n.init(this)
        updateTileState()
    }

    override fun onStartListening() {
        super.onStartListening()
        I18n.init(this)
        updateTileState()
    }

    override fun onClick() {
        super.onClick()
        I18n.init(this)
        if (isLocked) {
            unlockAndRun { launchQuickClipboardActivity() }
        } else {
            launchQuickClipboardActivity()
        }
    }

    private fun updateTileState() {
        I18n.init(this)
        val tile = qsTile ?: return
        val active = VeloxTileBridge.hasActiveSession()
        val label = tr(TILE_LABEL)
        val subtitle = if (active) tr(SUBTITLE_SEND) else tr(SUBTITLE_OPEN)
        tile.state = if (active) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        tile.label = label
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            tile.subtitle = subtitle
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            tile.contentDescription = "$label, $subtitle"
        }
        try {
            tile.updateTile()
        } catch (_: IllegalStateException) {
            // Tile detached concurrently.
        } catch (_: SecurityException) {
            // System rejected tile update.
        }
    }

    private fun launchQuickClipboardActivity() {
        val token = VeloxTileBridge.issueQuickClipboardToken()
        val launchIntent = Intent(this, MainActivity::class.java).apply {
            action = ACTION_SEND_CLIPBOARD_QUICK
            putExtra(VeloxTileBridge.EXTRA_QUICK_CLIPBOARD_TOKEN, token)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        }
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                val pendingIntent = PendingIntent.getActivity(
                    this,
                    TILE_REQUEST_CODE,
                    launchIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
                startActivityAndCollapse(pendingIntent)
            } else {
                launchLegacyActivityAndCollapse(launchIntent)
            }
        } catch (_: ActivityNotFoundException) {
            VeloxTileBridge.revokeQuickClipboardToken(token)
        } catch (_: SecurityException) {
            VeloxTileBridge.revokeQuickClipboardToken(token)
        } catch (_: IllegalStateException) {
            VeloxTileBridge.revokeQuickClipboardToken(token)
        }
    }

    @Suppress("DEPRECATION")
    @SuppressLint("StartActivityAndCollapseDeprecated")
    private fun launchLegacyActivityAndCollapse(launchIntent: Intent) {
        startActivityAndCollapse(launchIntent)
    }

    companion object {
        const val ACTION_SEND_CLIPBOARD_QUICK = com.velox.remote.tile.ACTION_SEND_CLIPBOARD_QUICK
        private const val TILE_LABEL = "Appunti Velox"
        private const val SUBTITLE_SEND = "Invia appunti al PC"
        private const val SUBTITLE_OPEN = "Apri Velox"
        private const val TILE_REQUEST_CODE = 0x564C
    }
}
