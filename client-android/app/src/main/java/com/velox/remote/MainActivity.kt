package com.velox.remote

import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.IntentCompat
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.host.AndroidFriendInbox
import com.velox.remote.host.VeloxScreenHostService
import com.velox.remote.ui.ConnectScreen
import com.velox.remote.ui.IncomingConnectionApprovalDialog
import com.velox.remote.ui.IncomingFriendRequestDialog
import com.velox.remote.ui.StreamScreen
import com.velox.remote.ui.theme.VeloxTheme
import com.velox.remote.update.AppUpdater
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.getAndUpdate
import kotlinx.coroutines.launch

/**
 * Shared state holder for files or text received via Android's system Share Sheet
 * (`ACTION_SEND` / `ACTION_SEND_MULTIPLE`) while no streaming session is active yet.
 */
object PendingShareBridge {
    val pendingUris = MutableStateFlow<List<Uri>>(emptyList())
    val pendingText = MutableStateFlow<String?>(null)

    fun setPendingFiles(uris: List<Uri>) {
        if (uris.isEmpty()) return
        pendingText.value = null
        pendingUris.value = uris
    }

    fun setPendingText(text: String) {
        val clean = text.trim()
        if (clean.isEmpty()) return
        pendingUris.value = emptyList()
        pendingText.value = clean
    }

    fun consumePendingUris(): List<Uri> = pendingUris.getAndUpdate { emptyList() }

    fun consumePendingText(): String? = pendingText.getAndUpdate { null }

    fun clearAll() {
        pendingUris.value = emptyList()
        pendingText.value = null
    }

    fun hasPendingShare(): Boolean =
        pendingUris.value.isNotEmpty() || !pendingText.value.isNullOrEmpty()
}

class MainActivity : ComponentActivity() {

    private var activeSession by mutableStateOf<ActiveClientSession?>(null)
    private val teardownScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ActiveClientSession.configureAppContext(applicationContext)
        if (activeSession == null && retainedSession != null) {
            activeSession = retainedSession
            retainedSession = null
        }
        activeSession?.let {
            it.initializeContext(applicationContext)
            liveSessionRef = it
        }
        val launchedFromHistory =
            ((intent?.flags ?: 0) and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0
        if (savedInstanceState == null && !launchedFromHistory) {
            handleShareIntent(intent)
        }
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        setContent {
            VeloxTheme {
                val currentSession = activeSession
                val pendingFriendReq by AndroidFriendInbox.pendingFriendRequest.collectAsState()
                val pendingConnApproval by VeloxScreenHostService.pendingConnectionApproval.collectAsState()

                if (currentSession == null) {
                    ConnectScreen(
                        onSessionConnected = { newSession ->
                            newSession.initializeContext(applicationContext)
                            val previous = activeSession
                            activeSession = newSession
                            liveSessionRef = newSession
                            dispatchPendingShareToSession(newSession)
                            if (previous != null && previous !== newSession) {
                                closeSessionAsync(previous)
                            }
                        },
                    )
                } else {
                    key(currentSession) {
                        StreamScreen(
                            session = currentSession,
                            onExitStream = {
                                if (activeSession === currentSession) {
                                    activeSession = null
                                }
                                if (liveSessionRef === currentSession) {
                                    liveSessionRef = null
                                }
                                closeSessionAsync(currentSession)
                            },
                        )
                    }
                }

                // Render incoming Friend Requests & Connection Approvals above BOTH ConnectScreen
                // and StreamScreen so requests sent from a PC while streaming appear immediately.
                val incomingReq = pendingFriendReq
                if (incomingReq != null) {
                    IncomingFriendRequestDialog(
                        request = incomingReq,
                        onAccept = { access ->
                            AndroidFriendInbox.respondToFriendRequest(
                                requestId = incomingReq.requestId,
                                accepted = true,
                                access = access,
                            )
                        },
                        onReject = {
                            AndroidFriendInbox.respondToFriendRequest(
                                requestId = incomingReq.requestId,
                                accepted = false,
                            )
                        },
                    )
                }

                val incomingConn = pendingConnApproval
                if (incomingConn != null) {
                    IncomingConnectionApprovalDialog(
                        approval = incomingConn,
                        onDecision = { decision ->
                            VeloxScreenHostService.respondToConnectionApproval(
                                approvalId = incomingConn.approvalId,
                                decision = decision,
                            )
                        },
                    )
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        val launchedFromHistory =
            (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0
        if (!launchedFromHistory) {
            handleShareIntent(intent)
        }
    }

    override fun onStart() {
        super.onStart()
        AndroidFriendInbox.onAppForegrounded(applicationContext)
    }

    override fun onResume() {
        super.onResume()
        AppUpdater.resumePendingInstallIfPermitted(this)
    }

    override fun onStop() {
        AndroidFriendInbox.onAppBackgrounded(isConfigChange = isChangingConfigurations)
        super.onStop()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            (activeSession ?: retainedSession)?.syncClipboardOnFocus()
            VeloxScreenHostService.syncClipboardOnFocus()
        }
    }

    override fun onDestroy() {
        val session = activeSession
        activeSession = null
        if (session != null) {
            if (isChangingConfigurations) {
                retainedSession = session
            } else {
                if (retainedSession === session) {
                    retainedSession = null
                }
                closeSessionAsync(session)
            }
        }
        super.onDestroy()
    }

    private fun handleShareIntent(incoming: Intent?) {
        if (incoming == null) return
        val action = incoming.action ?: return
        if (action != Intent.ACTION_SEND && action != Intent.ACTION_SEND_MULTIPLE) return

        val uris = extractSafeSharedUris(incoming, action)
        val sharedText = if (uris.isEmpty() && action == Intent.ACTION_SEND) {
            extractSafeSharedText(incoming)
        } else {
            null
        }

        // Clear processed share intent so activity recreation never re-dispatches the same payload.
        setIntent(Intent(Intent.ACTION_MAIN))

        val sameActivitySession = activeSession ?: retainedSession
        val crossTaskSession = if (sameActivitySession == null) liveSessionRef else null
        val targetSession = sameActivitySession ?: crossTaskSession
        if (uris.isNotEmpty()) {
            if (targetSession != null) {
                if (crossTaskSession != null) {
                    Toast.makeText(
                        applicationContext,
                        "Invio file alla sessione Velox attiva…",
                        Toast.LENGTH_SHORT,
                    ).show()
                    targetSession.sendFilesFromUris(
                        uris = uris,
                        smartExclude = true,
                        onStagingFinished = {
                            runOnUiThread {
                                if (!isFinishing && !isDestroyed) {
                                    finish()
                                }
                            }
                        },
                    )
                } else {
                    targetSession.sendFilesFromUris(uris, smartExclude = true)
                }
            } else {
                PendingShareBridge.setPendingFiles(uris)
            }
            return
        }

        if (sharedText != null) {
            if (targetSession != null) {
                val sent = sendSharedTextToSession(targetSession, sharedText)
                if (crossTaskSession != null) {
                    Toast.makeText(
                        applicationContext,
                        if (sent) "Testo inviato alla sessione Velox attiva" else "Appunti non supportati dall'host",
                        Toast.LENGTH_SHORT,
                    ).show()
                    finish()
                }
            } else {
                PendingShareBridge.setPendingText(sharedText)
            }
        }
    }

    private fun dispatchPendingShareToSession(session: ActiveClientSession) {
        val uris = PendingShareBridge.consumePendingUris()
        if (uris.isNotEmpty()) {
            session.sendFilesFromUris(uris, smartExclude = true)
        }
        val text = PendingShareBridge.consumePendingText()
        if (text != null) {
            sendSharedTextToSession(session, text)
        }
    }

    private fun sendSharedTextToSession(session: ActiveClientSession, text: String): Boolean {
        val supportsClipboard = try {
            session.welcome.supportsClipboard
        } catch (_: UninitializedPropertyAccessException) {
            false
        }
        if (!supportsClipboard) {
            session.showNotice("Appunti non supportati dall'host")
            return false
        }
        session.sendClipboardSafe(text)
        session.showNotice("Testo condiviso inviato al PC")
        return true
    }

    private fun extractSafeSharedUris(intent: Intent, action: String): List<Uri> {
        val raw = LinkedHashSet<Uri>()
        if (action == Intent.ACTION_SEND) {
            IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                ?.let { raw.add(it) }
        } else if (action == Intent.ACTION_SEND_MULTIPLE) {
            IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                ?.forEach { uri ->
                    if (raw.size < MAX_SHARED_URIS) {
                        raw.add(uri)
                    }
                }
        }
        if (raw.isEmpty()) {
            val clip = intent.clipData
            if (clip != null) {
                val count = minOf(clip.itemCount, MAX_SHARED_URIS)
                for (i in 0 until count) {
                    clip.getItemAt(i)?.uri?.let { raw.add(it) }
                }
            }
        }
        val ownPackage = applicationContext.packageName
        val ownProviderAuthority = "$ownPackage.fileprovider"
        val ownPackagePrefix = "$ownPackage."
        return raw.asSequence()
            .filter { uri ->
                // Only accept content:// URIs from external providers; reject file://, multi-user
                // `userId@` authorities (which Android strips in ContentProvider.getAuthorityWithoutUserId),
                // empty/blank authorities, and any authority belonging to Velox itself.
                if (!uri.scheme.equals("content", ignoreCase = true)) return@filter false
                val authority = uri.authority?.trim().orEmpty()
                if (authority.isEmpty() || authority.contains('@') || uri.userInfo != null) {
                    return@filter false
                }
                val normalizedAuth = authority.substringAfterLast('@').substringBefore(':')
                val host = uri.host?.trim().orEmpty()
                if (normalizedAuth.equals(ownProviderAuthority, ignoreCase = true) ||
                    normalizedAuth.startsWith(ownPackagePrefix, ignoreCase = true) ||
                    host.equals(ownProviderAuthority, ignoreCase = true) ||
                    host.startsWith(ownPackagePrefix, ignoreCase = true)
                ) {
                    return@filter false
                }
                true
            }
            .take(MAX_SHARED_URIS)
            .toList()
    }

    private fun extractSafeSharedText(intent: Intent): String? {
        val raw = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
            ?: intent.getStringExtra(Intent.EXTRA_TEXT)
            ?: return null
        if (raw.isBlank() ||
            raw.length > MAX_SHARED_TEXT_CHARS ||
            raw.indexOf('\u0000') >= 0
        ) {
            return null
        }
        if (raw.toByteArray(Charsets.UTF_8).size > MAX_SHARED_TEXT_UTF8_BYTES) {
            return null
        }
        return raw
    }

    private fun closeSessionAsync(session: ActiveClientSession) {
        if (liveSessionRef === session) {
            liveSessionRef = null
        }
        // Release hardware decoder/audio synchronously on caller thread if needed,
        // then complete native QUIC disconnect off the main thread.
        session.detachDecoder()
        session.detachAudioPlayer()
        session.detachClipboardSync()
        teardownScope.launch {
            session.closeSession()
        }
    }

    private companion object {
        private const val MAX_SHARED_URIS = 64
        private const val MAX_SHARED_TEXT_CHARS = 2_097_152
        private const val MAX_SHARED_TEXT_UTF8_BYTES = 2_097_152
        private var retainedSession: ActiveClientSession? = null

        @Volatile
        private var liveSessionRef: ActiveClientSession? = null
    }
}
