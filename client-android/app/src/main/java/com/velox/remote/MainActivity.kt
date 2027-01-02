package com.velox.remote

import android.Manifest
import android.annotation.SuppressLint
import android.app.KeyguardManager
import android.app.PictureInPictureParams
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Rect
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.util.Rational
import android.view.KeyEvent
import android.view.MotionEvent
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.core.content.IntentCompat
import androidx.core.net.toUri
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.bridge.ClipboardHistoryStore
import com.velox.remote.bridge.CompanionDemoteResult
import com.velox.remote.bridge.CompanionLinkState
import com.velox.remote.bridge.CompanionSessionManager
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiAetherRemoteCaptureMode
import com.velox.remote.ffi.FfiAetherRemoteInputMode
import com.velox.remote.ffi.FfiAetherRezumeHandoff
import com.velox.remote.ffi.FfiPlatform
import com.velox.remote.host.AndroidFriendInbox
import com.velox.remote.host.PendingRemoteCaptureBridge
import com.velox.remote.host.PhoneDataBridge
import com.velox.remote.host.VeloxPhoneLinkService
import com.velox.remote.network.BiometricUnlockChallenge
import com.velox.remote.network.PendingCompanionV3PromptBridge
import com.velox.remote.network.WebcamForegroundRequest
import com.velox.remote.network.WebcamPermissionRequest
import com.velox.remote.ui.PhoneLinkPermissionsSnapshot
import com.velox.remote.host.RemoteCaptureRequest
import com.velox.remote.host.VeloxScreenHostService
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import com.velox.remote.input.GamepadController
import com.velox.remote.tile.ACTION_SEND_CLIPBOARD_QUICK
import com.velox.remote.tile.VeloxTileBridge
import com.velox.remote.ui.ConnectScreen
import com.velox.remote.ui.IncomingConnectionApprovalDialog
import com.velox.remote.ui.IncomingFriendRequestDialog
import com.velox.remote.ui.LanguagePickerScreen
import com.velox.remote.ui.RemoteControllerScreen
import com.velox.remote.ui.StreamScreen
import com.velox.remote.ui.theme.AetherPillShape
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxTheme
import com.velox.remote.ui.theme.VeloxThemeStore
import com.velox.remote.update.AppUpdater
import com.velox.remote.widget.VeloxQuickWidgetProvider
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.getAndUpdate
import kotlinx.coroutines.launch
import java.io.File
import java.util.Locale

/**
 * Shared state holder for Home Screen Widget 1-tap actions (`connect` | `controller` | `wol`).
 */
object PendingWidgetActionBridge {
    val pendingAction = MutableStateFlow<String?>(null)

    @Synchronized
    fun setPendingAction(action: String) {
        val clean = action.trim().lowercase(Locale.US)
        if (clean != VeloxQuickWidgetProvider.WIDGET_ACTION_CONNECT &&
            clean != VeloxQuickWidgetProvider.WIDGET_ACTION_CONTROLLER &&
            clean != VeloxQuickWidgetProvider.WIDGET_ACTION_WOL
        ) {
            return
        }
        pendingAction.value = clean
    }

    @Synchronized
    fun consumePendingAction(): String? = pendingAction.getAndUpdate { null }
}

/**
 * Shared state holder for `velox://` deep links received via Android's system camera,
 * Google Lens, or browser (`ACTION_VIEW`) while [ConnectScreen] is initializing or foregrounding.
 */
object PendingDeepLinkBridge {
    val pendingUri = MutableStateFlow<String?>(null)

    @Synchronized
    fun setPendingUri(uri: String) {
        val clean = uri.trim()
        if (clean.isEmpty()) return
        pendingUri.value = clean
    }

    @Synchronized
    fun consumePendingUri(): String? = pendingUri.getAndUpdate { null }
}

/**
 * Shared state holder for files or text received via Android's system Share Sheet
 * (`ACTION_SEND` / `ACTION_SEND_MULTIPLE`) while no streaming session is active yet.
 */
object PendingShareBridge {
    val pendingUris = MutableStateFlow<List<Uri>>(emptyList())
    val pendingText = MutableStateFlow<String?>(null)
    val pendingIsUrl = MutableStateFlow(false)

    @Synchronized
    fun setPendingFiles(uris: List<Uri>) {
        if (uris.isEmpty()) return
        pendingText.value = null
        pendingIsUrl.value = false
        pendingUris.value = uris
    }

    @Synchronized
    fun setPendingText(text: String, isUrl: Boolean = false) {
        val clean = text.trim()
        if (clean.isEmpty()) return
        pendingUris.value = emptyList()
        pendingText.value = clean
        pendingIsUrl.value = isUrl
    }

    @Synchronized
    fun consumePendingUris(): List<Uri> = pendingUris.getAndUpdate { emptyList() }

    @Synchronized
    fun consumePendingText(): String? {
        pendingIsUrl.value = false
        return pendingText.getAndUpdate { null }
    }

    @Synchronized
    fun consumePendingTextWithFlag(): Pair<String, Boolean>? {
        val text = pendingText.getAndUpdate { null } ?: return null
        val isUrl = pendingIsUrl.getAndUpdate { false }
        return text to isUrl
    }

    @Synchronized
    fun clearAll() {
        pendingUris.value = emptyList()
        pendingText.value = null
        pendingIsUrl.value = false
    }

    fun hasPendingShare(): Boolean =
        pendingUris.value.isNotEmpty() || !pendingText.value.isNullOrEmpty()
}

class MainActivity : ComponentActivity() {

    private var activeSession by mutableStateOf<ActiveClientSession?>(null)
    private var activeSessionFromCompanion by mutableStateOf(false)
    private var lastReconnectFactory: (suspend () -> Result<ActiveClientSession>)? = null
    private var pendingHomeMessage by mutableStateOf<String?>(null)
    private var pendingQuickClipboardSend: Boolean = false
    private val _isInPipMode = MutableStateFlow(false)
    val isInPipMode: StateFlow<Boolean> = _isInPipMode.asStateFlow()
    private val teardownScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val gamepadController by lazy { GamepadController(applicationContext) }
    private var lastPhoneLinkPermSnapshot: PhoneLinkPermissionsSnapshot? = null
    private var activeBiometricCancelSignal: CancellationSignal? = null
    private var activeBiometricChallenge: BiometricUnlockChallenge? = null
    private var activeBiometricRotationSuppressor: java.util.concurrent.atomic.AtomicBoolean? = null

    private data class ActiveRemoteCapture(
        val sessionId: Long,
        val requestId: String,
        val mode: FfiAetherRemoteCaptureMode,
        val outputFile: File,
    )

    private val takeRemotePictureLauncher = registerForActivityResult(
        ActivityResultContracts.TakePicture(),
    ) { captured ->
        val cap = activeRemoteCapture
        activeRemoteCapture = null
        if (cap == null) {
            restoreAutoPipIfActive()
            return@registerForActivityResult
        }
        val live = (activeSession ?: retainedSession ?: CompanionSessionManager.currentSession())
            ?.takeIf { !it.isClosed && it.disconnectReason.value == null && it.sessionId == cap.sessionId }
        restoreAutoPipIfActive(live ?: activeSession ?: retainedSession)
        if (captured && cap.outputFile.isFile && cap.outputFile.length() > 0L && live != null) {
            live.streamCapturedRemotePhoto(cap.requestId, cap.outputFile, cap.mode)
        } else {
            runCatching { cap.outputFile.delete() }
            live?.notifyRemotePhotoStatus(
                requestId = cap.requestId,
                ok = false,
                detail = if (captured) "empty_capture" else "cancelled",
            )
        }
    }

    private val remoteCameraPermLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        val pending = pendingCameraPermCapture
        pendingCameraPermCapture = null
        if (pending == null) {
            restoreAutoPipIfActive()
            return@registerForActivityResult
        }
        val live = (activeSession ?: retainedSession ?: CompanionSessionManager.currentSession())
            ?.takeIf { !it.isClosed && it.disconnectReason.value == null && it.sessionId == pending.sessionId }
        if (live == null) {
            restoreAutoPipIfActive()
            return@registerForActivityResult
        }
        if (granted) {
            launchTakeRemotePicture(pending, live)
        } else {
            restoreAutoPipIfActive(live)
            live.notifyRemotePhotoStatus(
                requestId = pending.requestId,
                ok = false,
                detail = "camera_permission_denied",
            )
        }
    }

    private val webcamCameraPermLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        val pending = pendingWebcamPermRequest
        pendingWebcamPermRequest = null
        restoreAutoPipIfActive()
        if (pending == null || !granted) return@registerForActivityResult
        if (PendingCompanionV3PromptBridge.isActivityForeground()) {
            val live = resolveLiveSessionForPrompt(pending.sessionId)
                ?: return@registerForActivityResult
            live.resumeWebcamAfterPermissionGrant(pending)
        } else {
            // ActivityResult can fire moments before `onResume()`; defer into
            // `PendingCompanionV3PromptBridge` so `onResume()` opens Camera2 in RESUMED state
            // without flashing a background foreground notification.
            PendingCompanionV3PromptBridge.submitWebcamForegroundRequest(
                WebcamForegroundRequest(
                    sessionId = pending.sessionId,
                    frontCamera = pending.frontCamera,
                    maxDim = pending.maxDim,
                    fps = pending.fps,
                ),
            )
        }
    }

    private val legacyConfirmCredentialLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val challenge = activeLegacyBiometricChallenge
        activeLegacyBiometricChallenge = null
        restoreAutoPipIfActive()
        if (challenge == null) return@registerForActivityResult
        val live = (activeSession ?: retainedSession ?: CompanionSessionManager.currentSession())
            ?.takeIf { !it.isClosed && it.disconnectReason.value == null && it.sessionId == challenge.sessionId }
        live?.respondBiometricUnlock(
            challengeNonce = challenge.challengeNonce,
            approved = result.resultCode == RESULT_OK,
        )
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        I18n.init(this)
        VeloxThemeStore.init(this)
        ActiveClientSession.configureAppContext(applicationContext)
        lastPhoneLinkPermSnapshot = PhoneLinkPermissionsSnapshot.capture(applicationContext)
        if (activeSession == null && retainedSession != null) {
            activeSession = retainedSession
            retainedSession = null
            lastReconnectFactory = retainedReconnectFactory
            retainedReconnectFactory = null
            activeSessionFromCompanion = CompanionSessionManager.isOwnedSession(activeSession)
        }
        activeSession?.let {
            it.initializeContext(applicationContext)
            liveSessionRef = it
            syncQuickSettingsTile(it)
        }
        val launchedFromHistory =
            ((intent?.flags ?: 0) and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0
        if (savedInstanceState == null && !launchedFromHistory) {
            handleIncomingIntent(intent)
        }
        if (isFinishing) return
        val initialDark = VeloxThemeStore.isEffectiveDark()
        window.decorView.setBackgroundColor(
            if (initialDark) AETHER_CANVAS_ARGB else AETHER_CANVAS_LIGHT_ARGB,
        )
        enableEdgeToEdge(
            statusBarStyle = if (initialDark) {
                SystemBarStyle.dark(Color.TRANSPARENT)
            } else {
                SystemBarStyle.light(Color.TRANSPARENT, Color.TRANSPARENT)
            },
            navigationBarStyle = if (initialDark) {
                SystemBarStyle.dark(Color.TRANSPARENT)
            } else {
                SystemBarStyle.light(Color.TRANSPARENT, Color.TRANSPARENT)
            },
        )
        setContent {
            val appearance by VeloxThemeStore.config.collectAsState()
            val systemDark = isSystemInDarkTheme()
            val effectiveDark = when (VeloxPrefs.normalizeUiThemeMode(appearance.themeMode)) {
                VeloxPrefs.THEME_LIGHT -> false
                VeloxPrefs.THEME_SYSTEM -> systemDark
                else -> true
            }
            LaunchedEffect(effectiveDark) {
                window.decorView.setBackgroundColor(
                    if (effectiveDark) AETHER_CANVAS_ARGB else AETHER_CANVAS_LIGHT_ARGB,
                )
                enableEdgeToEdge(
                    statusBarStyle = if (effectiveDark) {
                        SystemBarStyle.dark(Color.TRANSPARENT)
                    } else {
                        SystemBarStyle.light(Color.TRANSPARENT, Color.TRANSPARENT)
                    },
                    navigationBarStyle = if (effectiveDark) {
                        SystemBarStyle.dark(Color.TRANSPARENT)
                    } else {
                        SystemBarStyle.light(Color.TRANSPARENT, Color.TRANSPARENT)
                    },
                )
            }
            VeloxTheme(
                themeMode = appearance.themeMode,
                styleMode = appearance.styleMode,
                accentColor = appearance.accentColor,
            ) {
                var languageChosen by remember { mutableStateOf(I18n.isChosen(this@MainActivity)) }
                val currentSession = activeSession
                val inPipMode by isInPipMode.collectAsState()
                val pendingFriendReq by AndroidFriendInbox.pendingFriendRequest.collectAsState()
                val pendingConnApproval by VeloxScreenHostService.pendingConnectionApproval.collectAsState()
                val pendingRemoteCapture by PendingRemoteCaptureBridge.pendingRequest.collectAsState()
                val pendingBiometric by PendingCompanionV3PromptBridge.pendingBiometric.collectAsState()
                val pendingWebcamPerm by PendingCompanionV3PromptBridge.pendingWebcamPerm.collectAsState()
                val pendingWebcamForeground by PendingCompanionV3PromptBridge.pendingWebcamForeground.collectAsState()
                val companionState by CompanionSessionManager.state.collectAsState()
                val companionSession = (companionState as? CompanionLinkState.Connected)?.session
                    ?.takeUnless { it.isClosed || it.disconnectReason.value != null }

                LaunchedEffect(pendingRemoteCapture, currentSession, companionSession) {
                    val peeked = pendingRemoteCapture ?: return@LaunchedEffect
                    val live = resolveLiveSessionForPrompt(peeked.sessionId, currentSession, companionSession)
                        ?: return@LaunchedEffect
                    val req = PendingRemoteCaptureBridge.consumePendingRequest() ?: return@LaunchedEffect
                    if (req.sessionId != live.sessionId) return@LaunchedEffect
                    handleRemoteCaptureRequest(req, live)
                }

                LaunchedEffect(pendingBiometric, currentSession, companionSession) {
                    val peeked = pendingBiometric ?: return@LaunchedEffect
                    if (activeBiometricCancelSignal != null || activeLegacyBiometricChallenge != null) {
                        return@LaunchedEffect
                    }
                    val live = resolveLiveSessionForPrompt(peeked.sessionId, currentSession, companionSession)
                        ?: return@LaunchedEffect
                    val challenge = PendingCompanionV3PromptBridge.consumeBiometricChallengeForSession(
                        sessionId = live.sessionId,
                        expectedHex = peeked.challengeHex,
                    ) ?: return@LaunchedEffect
                    handleBiometricUnlockChallenge(challenge, live)
                }

                LaunchedEffect(pendingWebcamPerm, currentSession, companionSession) {
                    val peeked = pendingWebcamPerm ?: return@LaunchedEffect
                    if (pendingWebcamPermRequest != null) return@LaunchedEffect
                    val live = resolveLiveSessionForPrompt(peeked.sessionId, currentSession, companionSession)
                        ?: return@LaunchedEffect
                    val req = PendingCompanionV3PromptBridge.consumeWebcamPermissionRequestForSession(
                        sessionId = live.sessionId,
                    ) ?: return@LaunchedEffect
                    handleWebcamPermissionRequest(req, live)
                }

                LaunchedEffect(pendingWebcamForeground, currentSession, companionSession) {
                    val peeked = pendingWebcamForeground ?: return@LaunchedEffect
                    if (!PendingCompanionV3PromptBridge.isActivityForeground()) return@LaunchedEffect
                    val live = resolveLiveSessionForPrompt(peeked.sessionId, currentSession, companionSession)
                        ?: return@LaunchedEffect
                    val req = PendingCompanionV3PromptBridge.consumeWebcamForegroundRequestForSession(
                        sessionId = live.sessionId,
                    ) ?: return@LaunchedEffect
                    live.resumeWebcamFromForeground(req)
                }

                if (!languageChosen && currentSession == null) {
                    LanguagePickerScreen(
                        onLanguageSelected = { selected ->
                            I18n.setLanguage(this@MainActivity, selected)
                            languageChosen = true
                        },
                    )
                } else if (currentSession == null) {
                    LaunchedEffect(Unit) {
                        updatePipParams(autoEnter = false, videoSize = 16 to 9)
                    }
                    val companionIncomingRezume = companionSession?.incomingRezume?.collectAsState()?.value
                    var lastCompanionRezume by remember { mutableStateOf<FfiAetherRezumeHandoff?>(null) }
                    if (companionIncomingRezume != null) {
                        lastCompanionRezume = companionIncomingRezume
                    }
                    Box(modifier = Modifier.fillMaxSize()) {
                        ConnectScreen(
                            onSessionConnected = { newSession ->
                                pendingHomeMessage = null
                                newSession.initializeContext(applicationContext)
                                if (!CompanionSessionManager.isOwnedSession(newSession) &&
                                    CompanionSessionManager.state.value !is CompanionLinkState.Disconnected
                                ) {
                                    CompanionSessionManager.disconnect(applicationContext)
                                }
                                val previous = activeSession
                                if (previous != null && previous !== newSession) {
                                    activeSession = null
                                    closeSessionAsync(previous, clearTileAndHistory = false)
                                }
                                activeSessionFromCompanion = false
                                activeSession = newSession
                                liveSessionRef = newSession
                                syncQuickSettingsTile(newSession)
                                VeloxQuickWidgetProvider.refreshAll(applicationContext)
                                dispatchPendingShareToSession(newSession)
                            },
                            onPromoteCompanionToSession = { promotedSession ->
                                pendingHomeMessage = null
                                promotedSession.initializeContext(applicationContext)
                                lastReconnectFactory = CompanionSessionManager.currentReconnectFactory()
                                val previous = activeSession
                                if (previous != null && previous !== promotedSession) {
                                    activeSession = null
                                    if (!CompanionSessionManager.isOwnedSession(previous)) {
                                        closeSessionAsync(previous, clearTileAndHistory = false)
                                    }
                                }
                                activeSessionFromCompanion = true
                                activeSession = promotedSession
                                liveSessionRef = promotedSession
                                syncQuickSettingsTile(promotedSession)
                                VeloxQuickWidgetProvider.refreshAll(applicationContext)
                                dispatchPendingShareToSession(promotedSession)
                            },
                            onCompanionSessionAttached = { attached ->
                                dispatchPendingShareToSession(attached)
                            },
                            onRegisterReconnectFactory = { factory ->
                                lastReconnectFactory = factory
                            },
                            externalErrorMessage = pendingHomeMessage,
                            onConsumeExternalError = { pendingHomeMessage = null },
                        )

                        AnimatedVisibility(
                            visible = companionIncomingRezume != null,
                            enter = fadeIn(tween(150)) + slideInVertically(tween(170)) { -it / 2 },
                            exit = fadeOut(tween(130)) + slideOutVertically(tween(150)) { -it / 2 },
                            modifier = Modifier
                                .align(Alignment.TopCenter)
                                .zIndex(12f)
                                .statusBarsPadding()
                                .displayCutoutPadding()
                                .padding(horizontal = 12.dp, vertical = 10.dp),
                        ) {
                            val handoff = companionIncomingRezume ?: lastCompanionRezume
                            if (handoff != null) {
                                IncomingRezumeBanner(
                                    handoff = handoff,
                                    onOpen = {
                                        companionSession?.dismissIncomingRezume()
                                        openIncomingRezumeUrl(handoff)
                                    },
                                    onDismiss = {
                                        companionSession?.dismissIncomingRezume()
                                    },
                                )
                            }
                        }
                    }
                } else {
                    key(currentSession) {
                        LaunchedEffect(currentSession, companionState, activeSessionFromCompanion) {
                            if (currentSession.isClosed ||
                                (activeSessionFromCompanion && companionState is CompanionLinkState.Disconnected)
                            ) {
                                gamepadController.resetAllStates(currentSession)
                                lastReconnectFactory = null
                                retainedReconnectFactory = null
                                activeSessionFromCompanion = false
                                if (activeSession === currentSession) {
                                    activeSession = null
                                }
                                if (liveSessionRef === currentSession) {
                                    liveSessionRef = null
                                }
                                syncQuickSettingsTile(null)
                            }
                        }
                        val remoteMode by currentSession.remoteInputMode.collectAsState()
                        val streamVideoSize by currentSession.videoSize.collectAsState()
                        val streamDisconnectReason by currentSession.disconnectReason.collectAsState()
                        LaunchedEffect(currentSession, remoteMode, streamVideoSize, streamDisconnectReason) {
                            val canAutoPip = streamDisconnectReason == null &&
                                !currentSession.isClosed &&
                                remoteMode == FfiAetherRemoteInputMode.FULL_STREAM &&
                                activeRemoteCapture == null &&
                                pendingCameraPermCapture == null
                            updatePipParams(autoEnter = canAutoPip, videoSize = streamVideoSize)
                        }
                        val handleExitSession: () -> Unit = {
                            lastReconnectFactory = null
                            retainedReconnectFactory = null
                            activeSessionFromCompanion = false
                            if (activeSession === currentSession) {
                                activeSession = null
                            }
                            if (liveSessionRef === currentSession) {
                                liveSessionRef = null
                            }
                            if (CompanionSessionManager.isOwnedSession(currentSession)) {
                                gamepadController.resetAllStates(currentSession)
                                currentSession.setGamepadRumbleCallback(null)
                                currentSession.stopMicCapture()
                                currentSession.detachDecoder()
                                currentSession.detachAudioPlayer()
                                when (
                                    CompanionSessionManager.demoteBackToCompanion(
                                        applicationContext,
                                        currentSession,
                                    )
                                ) {
                                    CompanionDemoteResult.DEMOTED_LIVE -> {
                                        pendingHomeMessage = tr("Resti collegato in background (Companion · 0% video)")
                                    }

                                    CompanionDemoteResult.BACKGROUND_RECOVERY_STARTED -> {
                                        pendingHomeMessage = tr("Riconnessione Companion in background…")
                                    }

                                    CompanionDemoteResult.TERMINATED -> Unit
                                }
                            } else {
                                closeSessionAsync(currentSession)
                            }
                        }
                        val handleReconnectExit: (String) -> Unit = { exitMessage ->
                            lastReconnectFactory = null
                            retainedReconnectFactory = null
                            activeSessionFromCompanion = false
                            if (activeSession === currentSession) {
                                activeSession = null
                            }
                            if (liveSessionRef === currentSession) {
                                liveSessionRef = null
                            }
                            if (CompanionSessionManager.isOwnedSession(currentSession)) {
                                gamepadController.resetAllStates(currentSession)
                                currentSession.setGamepadRumbleCallback(null)
                                currentSession.stopMicCapture()
                                currentSession.detachDecoder()
                                currentSession.detachAudioPlayer()
                                val canHandOffToCompanion = currentSession.lastDisconnectWasNetworkDrop.value &&
                                    !CompanionSessionManager.isTerminalReason(exitMessage) &&
                                    !currentSession.isClosed
                                if (canHandOffToCompanion) {
                                    when (
                                        CompanionSessionManager.demoteBackToCompanion(
                                            applicationContext,
                                            currentSession,
                                        )
                                    ) {
                                        CompanionDemoteResult.DEMOTED_LIVE -> {
                                            pendingHomeMessage = tr(
                                                "Resti collegato in background (Companion · 0% video)",
                                            )
                                        }

                                        CompanionDemoteResult.BACKGROUND_RECOVERY_STARTED -> {
                                            pendingHomeMessage = tr("Riconnessione Companion in background…")
                                        }

                                        CompanionDemoteResult.TERMINATED -> {
                                            if (exitMessage.isNotBlank()) {
                                                pendingHomeMessage = exitMessage
                                            }
                                            if (CompanionSessionManager.state.value !is CompanionLinkState.Disconnected) {
                                                CompanionSessionManager.disconnect(applicationContext)
                                            }
                                        }
                                    }
                                } else {
                                    if (exitMessage.isNotBlank()) {
                                        pendingHomeMessage = exitMessage
                                    }
                                    CompanionSessionManager.disconnect(applicationContext)
                                }
                            } else {
                                if (exitMessage.isNotBlank()) {
                                    pendingHomeMessage = exitMessage
                                }
                                closeSessionAsync(currentSession)
                            }
                        }
                        val handleReconnected: (ActiveClientSession) -> Unit = { reconnectedSession ->
                            pendingHomeMessage = null
                            reconnectedSession.initializeContext(applicationContext)
                            val desiredMode = currentSession.remoteInputMode.value
                            if (desiredMode != FfiAetherRemoteInputMode.FULL_STREAM) {
                                reconnectedSession.setRemoteInputMode(desiredMode)
                            }
                            if (CompanionSessionManager.isOwnedSession(currentSession)) {
                                CompanionSessionManager.replacePromotedSession(
                                    applicationContext,
                                    previousSession = currentSession,
                                    newSession = reconnectedSession,
                                )
                            }
                            val previous = activeSession
                            activeSession = reconnectedSession
                            liveSessionRef = reconnectedSession
                            syncQuickSettingsTile(reconnectedSession)
                            if (previous != null && previous !== reconnectedSession) {
                                closeSessionAsync(previous, clearTileAndHistory = false)
                            }
                        }

                        val incomingRezume by currentSession.incomingRezume.collectAsState()
                        Box(modifier = Modifier.fillMaxSize()) {
                            if (remoteMode == FfiAetherRemoteInputMode.FULL_STREAM) {
                                StreamScreen(
                                    session = currentSession,
                                    gamepadController = gamepadController,
                                    isInPipMode = inPipMode,
                                    onEnterPip = if (supportsPip()) {
                                        { enterStreamPip() }
                                    } else {
                                        null
                                    },
                                    onOpenRemoteController = {
                                        currentSession.setRemoteInputMode(
                                            FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                                        )
                                    },
                                    onReconnectAttempt = lastReconnectFactory,
                                    onReconnectSucceeded = handleReconnected,
                                    onReconnectExitWithMessage = handleReconnectExit,
                                    onExitStream = handleExitSession,
                                )
                            } else {
                                RemoteControllerScreen(
                                    session = currentSession,
                                    gamepadController = gamepadController,
                                    onSwitchToFullStream = {
                                        currentSession.setRemoteInputMode(
                                            FfiAetherRemoteInputMode.FULL_STREAM,
                                        )
                                    },
                                    onReconnectAttempt = lastReconnectFactory,
                                    onReconnectSucceeded = handleReconnected,
                                    onReconnectExitWithMessage = handleReconnectExit,
                                    onExitSession = handleExitSession,
                                )
                            }

                            AnimatedVisibility(
                                visible = incomingRezume != null && !inPipMode,
                                enter = fadeIn(tween(150)) + slideInVertically(tween(170)) { -it / 2 },
                                exit = fadeOut(tween(130)) + slideOutVertically(tween(150)) { -it / 2 },
                                modifier = Modifier
                                    .align(Alignment.TopCenter)
                                    .zIndex(12f)
                                    .statusBarsPadding()
                                    .displayCutoutPadding()
                                    .padding(horizontal = 12.dp, vertical = 10.dp),
                            ) {
                                incomingRezume?.let { handoff ->
                                    IncomingRezumeBanner(
                                        handoff = handoff,
                                        onOpen = {
                                            currentSession.dismissIncomingRezume()
                                            openIncomingRezumeUrl(handoff)
                                        },
                                        onDismiss = {
                                            currentSession.dismissIncomingRezume()
                                        },
                                    )
                                }
                            }
                        }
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
            handleIncomingIntent(intent)
        }
    }

    override fun onStart() {
        super.onStart()
        AndroidFriendInbox.onAppForegrounded(applicationContext)
    }

    override fun onResume() {
        super.onResume()
        PendingRemoteCaptureBridge.setActivityForeground(true)
        PendingCompanionV3PromptBridge.setActivityForeground(true)
        _isInPipMode.value = isInPictureInPictureMode
        AppUpdater.resumePendingInstallIfPermitted(this)
        dispatchPendingCompanionPromptsOnResume()

        val currentPermSnap = PhoneLinkPermissionsSnapshot.capture(applicationContext)
        val prevPermSnap = lastPhoneLinkPermSnapshot
        lastPhoneLinkPermSnapshot = currentPermSnap
        if (prevPermSnap != null) {
            val newlyGranted = (!prevPermSnap.galleryGranted && currentPermSnap.galleryGranted) ||
                (!prevPermSnap.smsGranted && currentPermSnap.smsGranted) ||
                (!prevPermSnap.contactsAndCallsGranted && currentPermSnap.contactsAndCallsGranted) ||
                (!prevPermSnap.postNotificationsGranted && currentPermSnap.postNotificationsGranted) ||
                (!prevPermSnap.notificationListenerEnabled && currentPermSnap.notificationListenerEnabled)
            if (newlyGranted) {
                if (!prevPermSnap.notificationListenerEnabled && currentPermSnap.notificationListenerEnabled) {
                    VeloxPrefs.setNotificationBridgeEnabled(applicationContext, true)
                }
                ActiveClientSession.currentOrCompanion?.triggerImmediatePhoneLinkSync()
            }
        }
    }

    override fun onPause() {
        PendingRemoteCaptureBridge.setActivityForeground(false)
        PendingCompanionV3PromptBridge.setActivityForeground(false)
        super.onPause()
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            // Android 12+ enters PiP automatically via setAutoEnterEnabled(true).
            return
        }
        val live = activeSession?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        if (live != null &&
            activeRemoteCapture == null &&
            pendingCameraPermCapture == null &&
            live.remoteInputMode.value == FfiAetherRemoteInputMode.FULL_STREAM &&
            !_isInPipMode.value
        ) {
            enterStreamPip()
        }
    }

    override fun onPictureInPictureModeChanged(
        isInPictureInPictureMode: Boolean,
        newConfig: Configuration,
    ) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        _isInPipMode.value = isInPictureInPictureMode
    }

    private fun buildPipParams(
        autoEnter: Boolean,
        videoSize: Pair<Int, Int>,
    ): PictureInPictureParams {
        val (rawW, rawH) = videoSize
        val aspectRatio = if (rawW > 0 && rawH > 0) {
            val ratioFloat = rawW.toFloat() / rawH.toFloat()
            if (ratioFloat in 0.42f..2.38f) {
                Rational(rawW, rawH)
            } else {
                Rational(16, 9)
            }
        } else {
            Rational(16, 9)
        }
        val builder = PictureInPictureParams.Builder()
            .setAspectRatio(aspectRatio)
        val decor = window?.decorView
        if (decor != null && decor.width > 0 && decor.height > 0) {
            builder.setSourceRectHint(Rect(0, 0, decor.width, decor.height))
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setAutoEnterEnabled(autoEnter)
            builder.setSeamlessResizeEnabled(true)
        }
        return builder.build()
    }

    private fun updatePipParams(
        autoEnter: Boolean,
        videoSize: Pair<Int, Int>,
    ) {
        if (!supportsPip()) return
        try {
            setPictureInPictureParams(buildPipParams(autoEnter = autoEnter, videoSize = videoSize))
        } catch (_: IllegalStateException) {
            // Activity not in a state that accepts PiP params yet.
        } catch (_: SecurityException) {
            // PiP disabled by system/device policy.
        }
    }

    fun enterStreamPip(): Boolean {
        if (!supportsPip()) return false
        val live = activeSession?.takeUnless { it.isClosed || it.disconnectReason.value != null }
            ?: return false
        if (live.remoteInputMode.value != FfiAetherRemoteInputMode.FULL_STREAM) return false
        return try {
            enterPictureInPictureMode(
                buildPipParams(autoEnter = true, videoSize = live.videoSize.value),
            )
        } catch (_: IllegalStateException) {
            false
        } catch (_: SecurityException) {
            false
        }
    }

    private fun supportsPip(): Boolean =
        packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

    @SuppressLint("RestrictedApi")
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        val live = activeSession?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        if (live != null && gamepadController.handleKeyEvent(event, live)) {
            return true
        }
        return super.dispatchKeyEvent(event)
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        val live = activeSession?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        if (live != null && gamepadController.handleGenericMotionEvent(event, live)) {
            return true
        }
        return super.dispatchGenericMotionEvent(event)
    }

    override fun onStop() {
        if (isChangingConfigurations) {
            requeueActiveBiometricForConfigChange()
        }
        gamepadController.stopAllRumble()
        AndroidFriendInbox.onAppBackgrounded(isConfigChange = isChangingConfigurations)
        super.onStop()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            val handledQuickSend = consumePendingQuickClipboardSend()
            if (!handledQuickSend) {
                (activeSession ?: retainedSession ?: CompanionSessionManager.currentSession())
                    ?.syncClipboardOnFocus()
            }
            VeloxScreenHostService.syncClipboardOnFocus()
        }
    }

    private fun restoreAutoPipIfActive(
        session: ActiveClientSession? = activeSession ?: retainedSession,
    ) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val live = session?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        val canAutoPip = live != null &&
            activeRemoteCapture == null &&
            pendingCameraPermCapture == null &&
            live.remoteInputMode.value == FfiAetherRemoteInputMode.FULL_STREAM
        updatePipParams(
            autoEnter = canAutoPip,
            videoSize = live?.videoSize?.value ?: (16 to 9),
        )
    }

    override fun onDestroy() {
        if (isChangingConfigurations) {
            requeueActiveBiometricForConfigChange()
        }
        val keepForActivityRecreation = isChangingConfigurations ||
            (!isFinishing && (
                activeRemoteCapture != null ||
                    pendingCameraPermCapture != null ||
                    pendingWebcamPermRequest != null ||
                    activeLegacyBiometricChallenge != null
                ))
        val session = activeSession
        activeSession = null
        activeSessionFromCompanion = false
        if (session != null) {
            if (keepForActivityRecreation) {
                retainedSession = session
                retainedReconnectFactory = lastReconnectFactory
            } else if (CompanionSessionManager.isOwnedSession(session)) {
                if (retainedSession === session) {
                    retainedSession = null
                }
                if (liveSessionRef === session) {
                    liveSessionRef = null
                }
                retainedReconnectFactory = null
                lastReconnectFactory = null
                gamepadController.resetAllStates(session)
                session.setGamepadRumbleCallback(null)
                session.stopMicCapture()
                session.detachDecoder()
                session.detachAudioPlayer()
                CompanionSessionManager.demoteBackToCompanion(applicationContext, session)
            } else {
                if (retainedSession === session) {
                    retainedSession = null
                }
                retainedReconnectFactory = null
                lastReconnectFactory = null
                closeSessionAsync(session)
            }
        } else if (!keepForActivityRecreation) {
            retainedReconnectFactory = null
            lastReconnectFactory = null
        }
        if (!keepForActivityRecreation) {
            activeRemoteCapture?.let { runCatching { it.outputFile.delete() } }
            activeRemoteCapture = null
            pendingCameraPermCapture = null
            pendingWebcamPermRequest = null
            activeLegacyBiometricChallenge = null
            activeBiometricChallenge = null
            activeBiometricRotationSuppressor = null
            runCatching { activeBiometricCancelSignal?.cancel() }
            activeBiometricCancelSignal = null
        }
        super.onDestroy()
    }

    private fun resolveLiveSessionForPrompt(
        targetSessionId: Long,
        currentOverride: ActiveClientSession? = activeSession,
        companionOverride: ActiveClientSession? = CompanionSessionManager.currentSession(),
    ): ActiveClientSession? {
        val primary = (currentOverride ?: retainedSession ?: companionOverride)
            ?.takeIf { !it.isClosed && it.disconnectReason.value == null }
        if (primary != null && primary.sessionId == targetSessionId) {
            return primary
        }
        return listOfNotNull(
            currentOverride,
            retainedSession,
            companionOverride,
            CompanionSessionManager.currentSession(),
        ).firstOrNull { candidate ->
            !candidate.isClosed &&
                candidate.disconnectReason.value == null &&
                candidate.sessionId == targetSessionId
        }
    }

    private fun dispatchPendingCompanionPromptsOnResume() {
        PendingCompanionV3PromptBridge.peekWebcamForegroundRequest()?.let { peeked ->
            val live = resolveLiveSessionForPrompt(peeked.sessionId)
            if (live != null) {
                val req = PendingCompanionV3PromptBridge.consumeWebcamForegroundRequestForSession(
                    sessionId = live.sessionId,
                )
                if (req != null) {
                    live.resumeWebcamFromForeground(req)
                }
            }
        }
        if (activeBiometricCancelSignal == null && activeLegacyBiometricChallenge == null) {
            PendingCompanionV3PromptBridge.peekBiometricChallenge()?.let { peeked ->
                val live = resolveLiveSessionForPrompt(peeked.sessionId)
                if (live != null) {
                    val challenge = PendingCompanionV3PromptBridge.consumeBiometricChallengeForSession(
                        sessionId = live.sessionId,
                        expectedHex = peeked.challengeHex,
                    )
                    if (challenge != null) {
                        handleBiometricUnlockChallenge(challenge, live)
                    }
                }
            }
        }
        if (pendingWebcamPermRequest == null) {
            PendingCompanionV3PromptBridge.peekWebcamPermissionRequest()?.let { peeked ->
                val live = resolveLiveSessionForPrompt(peeked.sessionId)
                if (live != null) {
                    val req = PendingCompanionV3PromptBridge.consumeWebcamPermissionRequestForSession(
                        sessionId = live.sessionId,
                    )
                    if (req != null) {
                        handleWebcamPermissionRequest(req, live)
                    }
                }
            }
        }
    }

    private fun requeueActiveBiometricForConfigChange() {
        val signal = activeBiometricCancelSignal ?: return
        val challenge = activeBiometricChallenge ?: return
        activeBiometricRotationSuppressor?.set(true)
        activeBiometricChallenge = null
        activeBiometricCancelSignal = null
        activeBiometricRotationSuppressor = null
        PendingCompanionV3PromptBridge.submitBiometricChallenge(challenge)
        runCatching { signal.cancel() }
    }

    private fun handleRemoteCaptureRequest(
        request: RemoteCaptureRequest,
        session: ActiveClientSession,
    ) {
        if (activeRemoteCapture != null || pendingCameraPermCapture != null) {
            session.notifyRemotePhotoStatus(
                requestId = request.requestId,
                ok = false,
                detail = "camera_busy",
            )
            return
        }
        val hasCameraPerm = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.CAMERA,
        ) == PackageManager.PERMISSION_GRANTED
        if (!hasCameraPerm) {
            pendingCameraPermCapture = request
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                updatePipParams(autoEnter = false, videoSize = session.videoSize.value)
            }
            try {
                remoteCameraPermLauncher.launch(Manifest.permission.CAMERA)
            } catch (_: RuntimeException) {
                pendingCameraPermCapture = null
                restoreAutoPipIfActive(session)
                session.notifyRemotePhotoStatus(
                    requestId = request.requestId,
                    ok = false,
                    detail = "camera_permission_denied",
                )
            }
            return
        }
        launchTakeRemotePicture(request, session)
    }

    private fun launchTakeRemotePicture(
        request: RemoteCaptureRequest,
        session: ActiveClientSession,
    ) {
        val dir = File(cacheDir, PhoneDataBridge.CAMERA_CAPTURE_CACHE_SUBDIR)
        if (!dir.exists() && !dir.mkdirs()) {
            restoreAutoPipIfActive(session)
            session.notifyRemotePhotoStatus(
                requestId = request.requestId,
                ok = false,
                detail = "cache_unavailable",
            )
            return
        }
        PhoneDataBridge.cleanupCameraCacheDir(applicationContext)
        val outFile = File(dir, "velox_remote_${System.currentTimeMillis()}.jpg")
        val uri = try {
            FileProvider.getUriForFile(this, "${packageName}.fileprovider", outFile)
        } catch (_: IllegalArgumentException) {
            runCatching { outFile.delete() }
            restoreAutoPipIfActive(session)
            session.notifyRemotePhotoStatus(
                requestId = request.requestId,
                ok = false,
                detail = "fileprovider_error",
            )
            return
        }
        activeRemoteCapture = ActiveRemoteCapture(
            sessionId = request.sessionId,
            requestId = request.requestId,
            mode = request.mode,
            outputFile = outFile,
        )
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            updatePipParams(autoEnter = false, videoSize = session.videoSize.value)
        }
        try {
            takeRemotePictureLauncher.launch(uri)
        } catch (_: ActivityNotFoundException) {
            activeRemoteCapture = null
            runCatching { outFile.delete() }
            restoreAutoPipIfActive(session)
            session.notifyRemotePhotoStatus(
                requestId = request.requestId,
                ok = false,
                detail = "camera_unavailable",
            )
        } catch (_: SecurityException) {
            activeRemoteCapture = null
            runCatching { outFile.delete() }
            restoreAutoPipIfActive(session)
            session.notifyRemotePhotoStatus(
                requestId = request.requestId,
                ok = false,
                detail = "camera_permission_denied",
            )
        } catch (_: RuntimeException) {
            activeRemoteCapture = null
            runCatching { outFile.delete() }
            restoreAutoPipIfActive(session)
            session.notifyRemotePhotoStatus(
                requestId = request.requestId,
                ok = false,
                detail = "camera_unavailable",
            )
        }
    }

    private fun handleWebcamPermissionRequest(
        request: WebcamPermissionRequest,
        session: ActiveClientSession,
    ) {
        val hasCameraPerm = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.CAMERA,
        ) == PackageManager.PERMISSION_GRANTED
        if (hasCameraPerm) {
            session.resumeWebcamAfterPermissionGrant(request)
            return
        }
        if (pendingWebcamPermRequest != null) return
        pendingWebcamPermRequest = request
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            updatePipParams(autoEnter = false, videoSize = session.videoSize.value)
        }
        try {
            webcamCameraPermLauncher.launch(Manifest.permission.CAMERA)
        } catch (_: RuntimeException) {
            pendingWebcamPermRequest = null
            restoreAutoPipIfActive(session)
        }
    }

    private fun handleBiometricUnlockChallenge(
        challenge: BiometricUnlockChallenge,
        session: ActiveClientSession,
    ) {
        val keyguard = getSystemService(KeyguardManager::class.java)
        if (keyguard == null || !keyguard.isDeviceSecure) {
            session.respondBiometricUnlock(challenge.challengeNonce, approved = false)
            return
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            updatePipParams(autoEnter = false, videoSize = session.videoSize.value)
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            launchNativeBiometricPromptApi28(challenge, session)
        } else {
            launchLegacyConfirmDeviceCredential(challenge, session)
        }
    }

    private fun launchNativeBiometricPromptApi28(
        challenge: BiometricUnlockChallenge,
        session: ActiveClientSession,
    ) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) {
            launchLegacyConfirmDeviceCredential(challenge, session)
            return
        }
        activeBiometricRotationSuppressor?.set(true)
        runCatching { activeBiometricCancelSignal?.cancel() }
        val cancelSignal = CancellationSignal()
        val suppressedForConfigChange = java.util.concurrent.atomic.AtomicBoolean(false)
        activeBiometricCancelSignal = cancelSignal
        activeBiometricChallenge = challenge
        activeBiometricRotationSuppressor = suppressedForConfigChange
        val executor = ContextCompat.getMainExecutor(this)
        val completed = java.util.concurrent.atomic.AtomicBoolean(false)

        fun clearActiveTrackingIfMine() {
            if (activeBiometricCancelSignal === cancelSignal) {
                activeBiometricCancelSignal = null
                activeBiometricChallenge = null
                activeBiometricRotationSuppressor = null
            }
        }

        fun finishOnce(approved: Boolean) {
            if (!completed.compareAndSet(false, true)) return
            clearActiveTrackingIfMine()
            if (suppressedForConfigChange.get() && !approved) {
                // Cancelled due to Activity configuration change / rotation after re-queuing
                // `challenge` in `PendingCompanionV3PromptBridge`: do NOT reject on the PC!
                return
            }
            if (approved) {
                PendingCompanionV3PromptBridge.consumeBiometricChallengeForSession(
                    sessionId = session.sessionId,
                    expectedHex = challenge.challengeHex,
                )
            }
            restoreAutoPipIfActive(session)
            session.respondBiometricUnlock(challenge.challengeNonce, approved = approved)
        }

        try {
            val builder = BiometricPrompt.Builder(this)
                .setTitle(tr("Conferma sblocco PC con impronta"))
                .setDescription(challenge.reason)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                builder.setAllowedAuthenticators(
                    BiometricManager.Authenticators.BIOMETRIC_STRONG or
                        BiometricManager.Authenticators.BIOMETRIC_WEAK or
                        BiometricManager.Authenticators.DEVICE_CREDENTIAL,
                )
            } else if (Build.VERSION.SDK_INT == Build.VERSION_CODES.Q) {
                @Suppress("DEPRECATION")
                builder.setDeviceCredentialAllowed(true)
            } else {
                builder.setNegativeButton(tr("Annulla"), executor) { _, _ ->
                    finishOnce(false)
                }
            }
            val prompt = builder.build()
            prompt.authenticate(
                cancelSignal,
                executor,
                object : BiometricPrompt.AuthenticationCallback() {
                    override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult?) {
                        finishOnce(true)
                    }

                    override fun onAuthenticationError(errorCode: Int, errString: CharSequence?) {
                        if (suppressedForConfigChange.get()) {
                            completed.set(true)
                            clearActiveTrackingIfMine()
                            return
                        }
                        if (Build.VERSION.SDK_INT == Build.VERSION_CODES.P &&
                            (errorCode == BiometricPrompt.BIOMETRIC_ERROR_NO_BIOMETRICS ||
                                errorCode == BiometricPrompt.BIOMETRIC_ERROR_HW_NOT_PRESENT) &&
                            completed.compareAndSet(false, true)
                        ) {
                            clearActiveTrackingIfMine()
                            launchLegacyConfirmDeviceCredential(challenge, session)
                            return
                        }
                        finishOnce(false)
                    }
                },
            )
        } catch (_: RuntimeException) {
            if (completed.compareAndSet(false, true)) {
                clearActiveTrackingIfMine()
                launchLegacyConfirmDeviceCredential(challenge, session)
            }
        }
    }

    private fun launchLegacyConfirmDeviceCredential(
        challenge: BiometricUnlockChallenge,
        session: ActiveClientSession,
    ) {
        val keyguard = getSystemService(KeyguardManager::class.java)
        @Suppress("DEPRECATION")
        val confirmIntent = keyguard?.createConfirmDeviceCredentialIntent(
            tr("Conferma sblocco PC con impronta"),
            challenge.reason,
        )
        if (confirmIntent == null) {
            restoreAutoPipIfActive(session)
            session.respondBiometricUnlock(challenge.challengeNonce, approved = false)
            return
        }
        activeLegacyBiometricChallenge = challenge
        try {
            legacyConfirmCredentialLauncher.launch(confirmIntent)
        } catch (_: RuntimeException) {
            activeLegacyBiometricChallenge = null
            restoreAutoPipIfActive(session)
            session.respondBiometricUnlock(challenge.challengeNonce, approved = false)
        }
    }

    private fun handleIncomingIntent(incoming: Intent?) {
        if (incoming == null) return
        if (incoming.action == VeloxPhoneLinkService.ACTION_OPEN_GAMEPAD) {
            setIntent(Intent(Intent.ACTION_MAIN))
            VeloxPhoneLinkService.setPcGamepadQuickOpenRequested(applicationContext, false)
            val current = activeSession?.takeUnless { it.isClosed || it.disconnectReason.value != null }
            if (current != null) {
                current.setRemoteInputMode(FfiAetherRemoteInputMode.GAMEPAD_ONLY)
                current.sendNeutralGamepadState(0)
            } else {
                val promoted = CompanionSessionManager.promoteToInteractive(
                    FfiAetherRemoteInputMode.GAMEPAD_ONLY,
                )
                if (promoted != null) {
                    pendingHomeMessage = null
                    promoted.initializeContext(applicationContext)
                    promoted.sendNeutralGamepadState(0)
                    lastReconnectFactory = CompanionSessionManager.currentReconnectFactory()
                    activeSessionFromCompanion = true
                    activeSession = promoted
                    liveSessionRef = promoted
                    syncQuickSettingsTile(promoted)
                    VeloxQuickWidgetProvider.refreshAll(applicationContext)
                }
            }
            return
        }
        if (incoming.action == PendingCompanionV3PromptBridge.ACTION_BIOMETRIC_UNLOCK ||
            incoming.action == PendingCompanionV3PromptBridge.ACTION_WEBCAM_PERMISSION ||
            incoming.action == PendingCompanionV3PromptBridge.ACTION_WEBCAM_FOREGROUND
        ) {
            setIntent(Intent(Intent.ACTION_MAIN))
            return
        }
        val widgetAction = try {
            incoming.getStringExtra(VeloxQuickWidgetProvider.EXTRA_WIDGET_ACTION)
                ?.trim()
                ?.lowercase(Locale.US)
        } catch (_: RuntimeException) {
            null
        }
        if (!widgetAction.isNullOrEmpty()) {
            val widgetToken = try {
                incoming.getStringExtra(VeloxQuickWidgetProvider.EXTRA_WIDGET_TOKEN)
            } catch (_: RuntimeException) {
                null
            }
            setIntent(Intent(Intent.ACTION_MAIN))
            if (!VeloxPrefs.isValidWidgetAuthToken(this, widgetToken)) {
                return
            }
            handleWidgetActionIntent(widgetAction)
            return
        }
        if (incoming.action == ACTION_SEND_CLIPBOARD_QUICK) {
            // Clear processed action so recreation never re-triggers clipboard push.
            setIntent(Intent(Intent.ACTION_MAIN))
            val token = incoming.getStringExtra(VeloxTileBridge.EXTRA_QUICK_CLIPBOARD_TOKEN)
            if (!VeloxTileBridge.consumeQuickClipboardToken(token)) {
                return
            }
            pendingQuickClipboardSend = true
            if (hasWindowFocus()) {
                consumePendingQuickClipboardSend()
            }
            return
        }
        if (incoming.action == Intent.ACTION_VIEW) {
            handleDeepLinkIntent(incoming)
            return
        }
        handleShareIntent(incoming)
    }

    private fun handleWidgetActionIntent(widgetAction: String) {
        if (widgetAction != VeloxQuickWidgetProvider.WIDGET_ACTION_CONNECT &&
            widgetAction != VeloxQuickWidgetProvider.WIDGET_ACTION_CONTROLLER &&
            widgetAction != VeloxQuickWidgetProvider.WIDGET_ACTION_WOL
        ) {
            return
        }
        val sameActivitySession = (activeSession ?: retainedSession)
            ?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        val crossTaskSession = if (sameActivitySession == null) {
            liveSessionRef?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        } else {
            null
        }
        if (sameActivitySession != null || crossTaskSession != null) {
            Toast.makeText(
                applicationContext,
                tr("Sessione Velox già attiva."),
                Toast.LENGTH_SHORT,
            ).show()
            if (crossTaskSession != null && !isFinishing && !isDestroyed) {
                finish()
            }
            return
        }
        PendingWidgetActionBridge.setPendingAction(widgetAction)
    }

    private fun handleDeepLinkIntent(incoming: Intent) {
        // Clear processed deep-link intent immediately so rotation/recreation never replays it.
        setIntent(Intent(Intent.ACTION_MAIN))
        val data = incoming.data ?: return
        if (!data.scheme.equals(DEEP_LINK_SCHEME, ignoreCase = true)) return
        val host = data.host?.lowercase(Locale.US) ?: return
        if (host !in ALLOWED_DEEP_LINK_HOSTS) return
        if (data.userInfo != null || data.port != -1) return
        val raw = data.toString().trim()
        if (raw.length !in MIN_DEEP_LINK_LEN..MAX_DEEP_LINK_LEN) return
        if (raw.any { it.code < 0x20 || it.code == 0x7F }) return

        val sameActivitySession = (activeSession ?: retainedSession)
            ?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        val crossTaskSession = if (sameActivitySession == null) {
            liveSessionRef?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        } else {
            null
        }
        if (sameActivitySession != null || crossTaskSession != null) {
            Toast.makeText(
                applicationContext,
                tr("Chiudi prima la sessione attiva per aprire un nuovo QR/link Velox."),
                Toast.LENGTH_LONG,
            ).show()
            if (crossTaskSession != null && !isFinishing && !isDestroyed) {
                finish()
            }
            return
        }
        PendingDeepLinkBridge.setPendingUri(raw)
    }

    private fun consumePendingQuickClipboardSend(): Boolean {
        if (!pendingQuickClipboardSend) return false
        pendingQuickClipboardSend = false

        val sameActivitySession = (activeSession ?: retainedSession)
            ?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        val crossTaskSession = if (sameActivitySession == null) {
            (liveSessionRef ?: CompanionSessionManager.currentSession())
                ?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        } else {
            null
        }
        val targetSession = sameActivitySession ?: crossTaskSession ?: return false

        val sent = targetSession.sendClipboardNow(applicationContext)
        val toastText = when {
            sent -> tr("Appunti inviati al PC")
            !sessionSupportsClipboard(targetSession) -> tr("Appunti non supportati dall'host")
            else -> tr("Appunti vuoti")
        }
        Toast.makeText(applicationContext, toastText, Toast.LENGTH_SHORT).show()
        if (crossTaskSession != null && !isFinishing && !isDestroyed) {
            finish()
        }
        return true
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
        val sharedSubject = if (sharedText != null) {
            incoming.getCharSequenceExtra(Intent.EXTRA_SUBJECT)?.toString()
                ?.trim()
                ?.take(160)
                .orEmpty()
        } else {
            ""
        }

        // Clear processed share intent so activity recreation never re-dispatches the same payload.
        setIntent(Intent(Intent.ACTION_MAIN))

        val sameActivitySession = (activeSession ?: retainedSession)
            ?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        val crossTaskSession = if (sameActivitySession == null) {
            (liveSessionRef ?: CompanionSessionManager.currentSession())
                ?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        } else {
            null
        }
        val targetSession = sameActivitySession ?: crossTaskSession
        if (uris.isNotEmpty()) {
            if (targetSession != null) {
                if (crossTaskSession != null) {
                    Toast.makeText(
                        applicationContext,
                        tr("Invio file alla sessione Velox attiva…"),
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
            val validUrl = ActiveClientSession.validateHttpUrlSafe(sharedText)
            if (targetSession != null) {
                if (validUrl != null && !isAndroidHost(targetSession)) {
                    val opened = targetSession.sendRezumeUrl(validUrl, title = sharedSubject)
                    if (crossTaskSession != null) {
                        if (opened) {
                            Toast.makeText(
                                applicationContext,
                                tr("ReZume inviato al PC"),
                                Toast.LENGTH_SHORT,
                            ).show()
                        }
                        if (!isFinishing && !isDestroyed) {
                            finish()
                        }
                    }
                } else {
                    val sent = sendSharedTextToSession(targetSession, sharedText)
                    if (crossTaskSession != null) {
                        Toast.makeText(
                            applicationContext,
                            if (sent) tr("Testo inviato alla sessione Velox attiva") else tr("Appunti non supportati dall'host"),
                            Toast.LENGTH_SHORT,
                        ).show()
                        if (!isFinishing && !isDestroyed) {
                            finish()
                        }
                    }
                }
            } else {
                if (validUrl != null) {
                    PendingShareBridge.setPendingText(validUrl, isUrl = true)
                } else {
                    PendingShareBridge.setPendingText(sharedText, isUrl = false)
                }
            }
        }
    }

    private fun dispatchPendingShareToSession(session: ActiveClientSession) {
        val uris = PendingShareBridge.consumePendingUris()
        if (uris.isNotEmpty()) {
            session.sendFilesFromUris(uris, smartExclude = true)
        }
        val pending = PendingShareBridge.consumePendingTextWithFlag()
        if (pending != null) {
            val (text, isUrl) = pending
            val validUrl = if (isUrl) ActiveClientSession.validateHttpUrlSafe(text) else null
            if (validUrl != null && !isAndroidHost(session)) {
                session.sendRezumeUrl(validUrl)
            } else {
                sendSharedTextToSession(session, text)
            }
        }
    }

    private fun openIncomingRezumeUrl(handoff: FfiAetherRezumeHandoff) {
        val safeUrl = ActiveClientSession.validateHttpUrlSafe(handoff.payload) ?: return
        val intent = Intent(Intent.ACTION_VIEW, safeUrl.toUri()).apply {
            addCategory(Intent.CATEGORY_BROWSABLE)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        try {
            startActivity(intent)
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(
                applicationContext,
                tr("Nessun browser disponibile per aprire il link"),
                Toast.LENGTH_SHORT,
            ).show()
        } catch (_: SecurityException) {
            Toast.makeText(
                applicationContext,
                tr("Impossibile aprire il link sul telefono"),
                Toast.LENGTH_SHORT,
            ).show()
        }
    }

    private fun sendSharedTextToSession(session: ActiveClientSession, text: String): Boolean {
        if (!sessionSupportsClipboard(session)) {
            session.showNotice(tr("Appunti non supportati dall'host"))
            return false
        }
        session.sendClipboardSafe(text)
        ClipboardHistoryStore.record(text, fromRemote = false)
        session.showNotice(tr("Testo condiviso inviato al PC"))
        return true
    }

    private fun sessionSupportsClipboard(session: ActiveClientSession): Boolean = try {
        session.welcome.supportsClipboard
    } catch (_: UninitializedPropertyAccessException) {
        false
    }

    private fun isAndroidHost(session: ActiveClientSession): Boolean = try {
        session.welcome.hostPlatform == FfiPlatform.ANDROID
    } catch (_: UninitializedPropertyAccessException) {
        false
    }

    private fun syncQuickSettingsTile(session: ActiveClientSession?) {
        val live = session?.takeUnless { it.isClosed || it.disconnectReason.value != null }
        if (live != null) {
            VeloxTileBridge.setActiveSession(live.sessionId, live.hostLabel, applicationContext)
        } else {
            VeloxTileBridge.clearActiveSession(applicationContext)
        }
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

    private fun closeSessionAsync(
        session: ActiveClientSession,
        clearTileAndHistory: Boolean = true,
    ) {
        if (liveSessionRef === session) {
            liveSessionRef = null
        }
        if (clearTileAndHistory && activeSession == null && liveSessionRef == null) {
            syncQuickSettingsTile(null)
            ClipboardHistoryStore.clear()
        }
        // Release hardware decoder/audio/mic/rumble synchronously on caller thread if needed,
        // then complete native QUIC disconnect off the main thread.
        gamepadController.resetAllStates(session)
        session.setGamepadRumbleCallback(null)
        session.stopMicCapture()
        session.detachDecoder()
        session.detachAudioPlayer()
        session.detachClipboardSync()
        teardownScope.launch {
            session.closeSession()
        }
    }

    private companion object {
        private const val AETHER_CANVAS_ARGB = 0xFF151518.toInt()
        private const val AETHER_CANVAS_LIGHT_ARGB = 0xFFF3F5FA.toInt()
        private const val DEEP_LINK_SCHEME = "velox"
        private val ALLOWED_DEEP_LINK_HOSTS = setOf("pair", "qr", "friend")
        private const val MIN_DEEP_LINK_LEN = 10
        private const val MAX_DEEP_LINK_LEN = 1_024
        private const val MAX_SHARED_URIS = 64
        private const val MAX_SHARED_TEXT_CHARS = 2_097_152
        private const val MAX_SHARED_TEXT_UTF8_BYTES = 2_097_152
        private var retainedSession: ActiveClientSession? = null
        private var retainedReconnectFactory: (suspend () -> Result<ActiveClientSession>)? = null
        private var activeRemoteCapture: ActiveRemoteCapture? = null
        private var pendingCameraPermCapture: RemoteCaptureRequest? = null
        private var pendingWebcamPermRequest: WebcamPermissionRequest? = null
        private var activeLegacyBiometricChallenge: BiometricUnlockChallenge? = null

        @Volatile
        private var liveSessionRef: ActiveClientSession? = null
    }
}

@Composable
private fun IncomingRezumeBanner(
    handoff: FfiAetherRezumeHandoff,
    onOpen: () -> Unit,
    onDismiss: () -> Unit,
) {
    val displayTitle = remember(handoff.handoffId, handoff.title, handoff.payload) {
        handoff.title.trim().ifBlank {
            try {
                handoff.payload.toUri().host?.removePrefix("www.")?.takeIf { it.isNotBlank() }
                    ?: handoff.payload
            } catch (_: RuntimeException) {
                handoff.payload
            }
        }
    }
    val openDesc = tr("Apri link ReZume")
    val dismissDesc = tr("Chiudi ReZume")

    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .widthIn(max = 460.dp),
        shape = AetherPillShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.92f),
        border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
        shadowElevation = 10.dp,
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassElevatedFillBrush)
                .padding(start = 16.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = trf("ReZume dal PC: %s", displayTitle),
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                color = VeloxColors.TextPrimary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Surface(
                onClick = onOpen,
                modifier = Modifier
                    .heightIn(min = 44.dp)
                    .widthIn(min = 60.dp)
                    .semantics { contentDescription = openDesc },
                shape = AetherPillShape,
                color = VeloxColors.Cyan,
                border = BorderStroke(1.dp, VeloxColors.GlassHighlight),
            ) {
                Box(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = tr("Apri"),
                        style = MaterialTheme.typography.labelMedium.copy(
                            fontWeight = FontWeight.Bold,
                        ),
                        color = VeloxColors.CyanDeep,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
            Surface(
                onClick = onDismiss,
                modifier = Modifier
                    .size(44.dp)
                    .semantics { contentDescription = dismissDesc },
                shape = CircleShape,
                color = VeloxColors.GlassBase.copy(alpha = 0.78f),
                border = BorderStroke(1.dp, GlassCardBorderBrush),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = "×",
                        style = MaterialTheme.typography.titleMedium.copy(
                            fontWeight = FontWeight.Bold,
                        ),
                        color = VeloxColors.TextSecondary,
                    )
                }
            }
        }
    }
}
