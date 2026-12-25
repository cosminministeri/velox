package com.velox.remote

import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.host.VeloxScreenHostService
import com.velox.remote.ui.ConnectScreen
import com.velox.remote.ui.StreamScreen
import com.velox.remote.ui.theme.VeloxTheme
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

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
        activeSession?.initializeContext(applicationContext)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        setContent {
            VeloxTheme {
                val currentSession = activeSession
                if (currentSession == null) {
                    ConnectScreen(
                        onSessionConnected = { newSession ->
                            newSession.initializeContext(applicationContext)
                            val previous = activeSession
                            activeSession = newSession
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
                                closeSessionAsync(currentSession)
                            },
                        )
                    }
                }
            }
        }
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

    private fun closeSessionAsync(session: ActiveClientSession) {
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
        private var retainedSession: ActiveClientSession? = null
    }
}
