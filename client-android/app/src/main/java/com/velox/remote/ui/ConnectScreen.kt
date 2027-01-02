package com.velox.remote.ui

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContextWrapper
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.net.toUri
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.qrcode.QRCodeWriter
import com.velox.remote.PendingDeepLinkBridge
import com.velox.remote.PendingShareBridge
import com.velox.remote.PendingWidgetActionBridge
import com.velox.remote.widget.VeloxQuickWidgetProvider
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.bridge.AetherActivityStore
import com.velox.remote.bridge.CompanionLinkState
import com.velox.remote.bridge.CompanionSessionManager
import com.velox.remote.bridge.CoreDiagnostics
import com.velox.remote.bridge.DiscoveredPeer
import com.velox.remote.bridge.InboundFriendSecret
import com.velox.remote.bridge.PairingParseResult
import com.velox.remote.bridge.PendingCloudFriendRequest
import com.velox.remote.bridge.SavedFriend
import com.velox.remote.bridge.SavedHostEndpoint
import com.velox.remote.bridge.SelfTestResult
import com.velox.remote.bridge.VeloxBridge
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiAetherRemoteInputMode
import com.velox.remote.ffi.FfiCodec
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiFriendInfo
import com.velox.remote.ffi.FfiFriendRequestOutcome
import com.velox.remote.ffi.FfiQualityProfile
import com.velox.remote.ffi.VeloxPunchSocketHandle
import com.velox.remote.ffi.decodeFriendCodeFfi
import com.velox.remote.ffi.deriveSecurityCodeFfi
import com.velox.remote.ffi.deriveVeloxId
import com.velox.remote.ffi.encodeFriendCodeFfi
import com.velox.remote.ffi.generateFriendSecretFfi
import com.velox.remote.ffi.normalizeAccessCodeFfi
import com.velox.remote.ffi.parseExtendedPairingUriFfi
import com.velox.remote.ffi.parseUserTagFfi
import com.velox.remote.ffi.parseVeloxQrUriFfi
import com.velox.remote.ffi.sendFriendRequestFfi
import com.velox.remote.ffi.sendFriendRequestViaSignalingFfi
import com.velox.remote.host.AndroidFriendInbox
import com.velox.remote.host.CloudPeerSummary
import com.velox.remote.host.CloudSendFriendRequestResult
import com.velox.remote.host.CloudSendFriendResponseResult
import com.velox.remote.host.CloudSignalingClient
import com.velox.remote.host.LanWolResult
import com.velox.remote.host.LanWolSender
import com.velox.remote.host.NetworkAddressProbe
import com.velox.remote.host.PendingConnectionApproval
import com.velox.remote.host.PendingIncomingFriendRequest
import com.velox.remote.host.PhoneDataBridge
import com.velox.remote.host.PhoneHostUiState
import com.velox.remote.host.PhoneQuickActionsBridge
import com.velox.remote.host.TailscalePeerDiscovery
import com.velox.remote.host.VeloxAccessibilityService
import com.velox.remote.host.VeloxNotificationBridgeBus
import com.velox.remote.host.VeloxNotificationListenerService
import com.velox.remote.host.VeloxScreenHostService
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import com.velox.remote.ui.theme.AetherAccentCatalog
import com.velox.remote.ui.theme.AetherActivePillBorder
import com.velox.remote.ui.theme.AetherActivePillFill
import com.velox.remote.ui.theme.AetherCardShape
import com.velox.remote.ui.theme.AetherPillShape
import com.velox.remote.ui.theme.DesktopIconGradient
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.FluentGlassFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.LocalAetherPalette
import com.velox.remote.ui.theme.MobileIconGradient
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxCtaDisabledGradient
import com.velox.remote.ui.theme.VeloxCtaGradient
import com.velox.remote.ui.theme.VeloxTheme
import com.velox.remote.ui.theme.VeloxThemeStore
import com.velox.remote.ui.theme.aetherGlassBackdrop
import com.velox.remote.update.AppUpdater
import com.velox.remote.update.AvailableAppUpdate
import com.velox.remote.update.InstallResult
import com.velox.remote.update.UpdateCheckResult
import com.velox.remote.update.UpdateInstallBus
import com.velox.remote.update.UpdateInstallEvent
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.io.IOException
import java.util.Locale
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

private const val DEFAULT_PORT = "47984"
private const val DEFAULT_PORT_INT = 47_984
private const val SELF_TEST_BYTES = 65_536
private const val PAIRING_URI_SCHEME = "velox://"
private const val QR_URI_PREFIX = "velox://qr?"
private const val PAIR_URI_PREFIX = "velox://pair"
private const val FRIEND_URI_PREFIX = "velox://friend?"
private const val PAIR_LINK_IN_FRIEND_DIALOG_HINT =
    "Questo è un link temporaneo (velox://pair). Puoi incollarlo in Connessione manuale oppure scansionare il QR dal PC."

private sealed interface DiagnosticsState {
    data object Loading : DiagnosticsState
    data class Ready(val info: CoreDiagnostics) : DiagnosticsState
    data class Error(val message: String) : DiagnosticsState
}

private sealed interface FriendCodeDecodeResult {
    data class Success(val friend: SavedFriend) : FriendCodeDecodeResult
    data class Error(val message: String) : FriendCodeDecodeResult
}

private sealed interface EndpointAttemptResult {
    data object Skipped : EndpointAttemptResult
    data class Connected(val session: ActiveClientSession, val connectedHost: String) : EndpointAttemptResult
    data class TerminalFailure(val message: String, val rawMessage: String = "") : EndpointAttemptResult
    data class NetworkFailure(
        val rawMessage: String,
        val isSymmetricNat: Boolean = false,
    ) : EndpointAttemptResult
}

private data class PendingPairingUi(
    val targetName: String,
    val securityCode: String,
)

private data class SavedDeviceUiItem(
    val friend: SavedFriend,
    val displayName: String,
    val isOnline: Boolean,
    val livePeer: DiscoveredPeer?,
)

private enum class UniversalInputKind {
    ACCESS_CODE,
    QR_URI,
    PAIR_URI,
    FRIEND_URI,
}

private data class DetectedUniversalInput(
    val kind: UniversalInputKind,
    val normalizedValue: String,
    val title: String,
    val subtitle: String,
)

private data class CloudSessionIdentity(
    val baseUrl: String,
    val veloxId: String,
    val userTag: String,
    val displayName: String,
    val certSha256: String,
    val inboxPrivkey: String,
    val inboxPubkey: String,
    val ownerToken: String,
)

private data class LoadedConnectPrefs(
    val deviceName: String,
    val savedKey: String?,
    val savedHost: SavedHostEndpoint?,
    val savedPreferredCodec: String,
    val savedPeers: List<DiscoveredPeer>,
    val savedFriends: List<SavedFriend>,
    val savedSignalingServer: String,
    val savedRelayServer: String,
    val savedPhoneCertSha256: String?,
    val savedUserTag: String?,
    val savedTsKey: String?,
    val savedGitHubToken: String?,
    val statsHudEnabled: Boolean,
    val sharpChroma444Enabled: Boolean,
    val notificationBridgeEnabled: Boolean,
    val companionAutoLinkEnabled: Boolean,
    val companionAutoHostId: String?,
    val pcToPhoneNotificationsEnabled: Boolean,
    val veloxDriveEnabled: Boolean,
    val cloudSignalingEnabled: Boolean,
    val cloudSignalingUrl: String,
    val pendingCloudRequests: List<PendingCloudFriendRequest>,
)

@Composable
fun ConnectScreen(
    onSessionConnected: (ActiveClientSession) -> Unit = {},
    onPromoteCompanionToSession: (ActiveClientSession) -> Unit = {},
    onCompanionSessionAttached: (ActiveClientSession) -> Unit = {},
    onRegisterReconnectFactory: (((suspend () -> Result<ActiveClientSession>)?) -> Unit)? = null,
    externalErrorMessage: String? = null,
    onConsumeExternalError: () -> Unit = {},
    initialDiagnostics: CoreDiagnostics? = null,
    onLoadDiagnostics: () -> CoreDiagnostics = { VeloxBridge.loadDiagnostics() },
    onRunSelfTest: (Int) -> SelfTestResult = { bytes -> VeloxBridge.runSelfTest(bytes) },
    initialLocalIps: List<String>? = null,
    onDiscoverLocalIps: () -> List<String> = { NetworkAddressProbe.discoverLocalIpv4Addresses() },
    initialAccessibilityEnabled: Boolean? = null,
    initialModeIndex: Int = 0,
    initialPeers: List<DiscoveredPeer>? = null,
    initialFriends: List<SavedFriend>? = null,
    initialUserTag: String? = null,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()
    val activeLang = I18n.language

    // Core native status
    var retryCounter by remember { mutableIntStateOf(0) }
    var diagState by remember(initialDiagnostics) {
        mutableStateOf<DiagnosticsState>(
            when {
                initialDiagnostics == null -> DiagnosticsState.Loading
                initialDiagnostics.loaded -> DiagnosticsState.Ready(initialDiagnostics)
                else -> DiagnosticsState.Error(initialDiagnostics.errorMessage ?: tr("Core non pronto"))
            },
        )
    }

    LaunchedEffect(initialDiagnostics, retryCounter) {
        if (initialDiagnostics != null && retryCounter == 0) return@LaunchedEffect
        diagState = DiagnosticsState.Loading
        val loaded = withContext(Dispatchers.IO) { onLoadDiagnostics() }
        diagState = if (loaded.loaded) {
            DiagnosticsState.Ready(loaded)
        } else {
            DiagnosticsState.Error(loaded.errorMessage ?: tr("Libreria nativa non trovata"))
        }
    }

    // Home UI state
    var searchQuery by rememberSaveable { mutableStateOf("") }
    var showQrScanner by rememberSaveable { mutableStateOf(false) }
    var showShareSheet by rememberSaveable { mutableStateOf(false) }
    var dropActivityTab by rememberSaveable { mutableStateOf<DropActivityTab?>(null) }
    var showConnectCodeDialog by rememberSaveable { mutableStateOf(false) }
    var showSettings by rememberSaveable { mutableStateOf(initialModeIndex == 1) }
    var showAdvanced by rememberSaveable { mutableStateOf(false) }
    var showEditDeviceNameDialog by rememberSaveable { mutableStateOf(false) }
    var showEditUsernameDialog by rememberSaveable { mutableStateOf(false) }
    var showAddFriendDialog by rememberSaveable { mutableStateOf(false) }
    var showPhoneLinkSetupSheet by rememberSaveable { mutableStateOf(false) }
    var prefilledFriendInput by remember { mutableStateOf("") }
    var pendingDeleteFriend by remember { mutableStateOf<SavedFriend?>(null) }
    val searchFocusRequester = remember { FocusRequester() }
    val keyboardController = LocalSoftwareKeyboardController.current

    // Global Cloud Signaling state
    var cloudSignalingEnabled by rememberSaveable { mutableStateOf(true) }
    var cloudSignalingUrl by rememberSaveable { mutableStateOf(VeloxPrefs.defaultCloudSignalingUrlSafe()) }
    var pendingCloudRequests by remember { mutableStateOf<List<PendingCloudFriendRequest>>(emptyList()) }
    var cloudPresence by remember { mutableStateOf<Map<String, CloudPeerSummary>>(emptyMap()) }
    var cloudSearchResults by remember { mutableStateOf<List<CloudPeerSummary>>(emptyList()) }
    var cloudSearching by remember { mutableStateOf(false) }
    var addingCloudPeerId by remember { mutableStateOf<String?>(null) }
    var respondingCloudRequestId by remember { mutableStateOf<String?>(null) }
    val notifiedCloudRequestIds = remember { HashSet<String>() }

    // Device identity & prefs
    var prefsLoaded by rememberSaveable { mutableStateOf(false) }
    var deviceName by rememberSaveable { mutableStateOf(fallbackDeviceModelName()) }
    var localUserTag by rememberSaveable { mutableStateOf(initialUserTag) }
    var phoneCertSha256 by rememberSaveable { mutableStateOf<String?>(null) }

    // Manual/Advanced form state
    var hostInput by rememberSaveable { mutableStateOf("") }
    var portText by rememberSaveable { mutableStateOf(DEFAULT_PORT) }
    var pinInput by rememberSaveable { mutableStateOf("") }
    var certPin by rememberSaveable { mutableStateOf<String?>(null) }
    var selectedCodecName by rememberSaveable { mutableStateOf(FfiCodec.H264.name) }
    var selectedProfileName by rememberSaveable { mutableStateOf(FfiQualityProfile.AUTO.name) }
    var statsHudEnabled by rememberSaveable { mutableStateOf(false) }
    var sharpChroma444Enabled by rememberSaveable { mutableStateOf(false) }
    var notificationBridgeEnabled by rememberSaveable { mutableStateOf(false) }
    var companionAutoLinkEnabled by rememberSaveable { mutableStateOf(true) }
    var companionAutoHostId by rememberSaveable { mutableStateOf<String?>(null) }
    var pcToPhoneNotificationsEnabled by rememberSaveable { mutableStateOf(true) }
    var veloxDriveEnabled by rememberSaveable { mutableStateOf(false) }
    var manualCompanionDisconnected by rememberSaveable { mutableStateOf(false) }
    var autoCompanionTriggeredForId by remember { mutableStateOf<String?>(null) }
    val companionState by CompanionSessionManager.state.collectAsState()
    val liveCompanionSession = (companionState as? CompanionLinkState.Connected)?.session
        ?.takeUnless { it.isClosed || it.disconnectReason.value != null }
    var isNotifListenerGranted by remember { mutableStateOf(false) }
    var hasPhotosPerm by remember { mutableStateOf(PhoneDataBridge.hasPhotosPermission(context)) }
    var photosPermPermanentlyDenied by rememberSaveable { mutableStateOf(false) }
    var hasSmsPerm by remember { mutableStateOf(PhoneDataBridge.hasSmsPermission(context)) }
    var hasContactsPerm by remember { mutableStateOf(PhoneDataBridge.hasContactsPermission(context)) }
    var hasDndPolicyPerm by remember { mutableStateOf(PhoneQuickActionsBridge.hasNotificationPolicyAccess(context)) }

    // Connection & 1-tap pairing state
    var isConnecting by remember { mutableStateOf(false) }
    var activeConnectJob by remember { mutableStateOf<Job?>(null) }
    var connectingDeviceKey by remember { mutableStateOf<String?>(null) }
    var wakingDeviceKey by remember { mutableStateOf<String?>(null) }
    var connectError by remember { mutableStateOf<String?>(null) }
    var homeNotice by remember { mutableStateOf<String?>(null) }
    var pendingPairing by remember { mutableStateOf<PendingPairingUi?>(null) }
    var searchingTagInFlight by remember { mutableStateOf<String?>(null) }
    var pairingJob by remember { mutableStateOf<Job?>(null) }
    var parseJob by remember { mutableStateOf<Job?>(null) }
    var wolRefreshJob by remember { mutableStateOf<Job?>(null) }
    var manualNotice by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(homeNotice) {
        if (homeNotice != null) {
            delay(4_500L)
            homeNotice = null
        }
    }

    LaunchedEffect(externalErrorMessage) {
        val msg = externalErrorMessage?.takeIf { it.isNotBlank() }
        if (msg != null) {
            connectError = msg
            onConsumeExternalError()
        }
    }

    // Friends & discovered peers (Quiet-When-Idle: only run scans while Lifecycle is RESUMED)
    var friends by remember(initialFriends) { mutableStateOf(initialFriends.orEmpty()) }
    var peers by remember(initialPeers) { mutableStateOf(initialPeers.orEmpty()) }
    var peersLoading by remember { mutableStateOf(false) }
    var peerScanJob by remember { mutableStateOf<Job?>(null) }
    var peerScanSeq by remember { mutableIntStateOf(0) }
    var lastSavedHostIp by rememberSaveable { mutableStateOf<String?>(null) }
    var isLifecycleResumed by remember(lifecycleOwner) {
        mutableStateOf(lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))
    }
    var pendingPeerRefreshOnResume by remember { mutableStateOf(false) }

    // Advanced keys & signaling
    var personalKeySaved by rememberSaveable { mutableStateOf<String?>(null) }
    var keyNotice by remember { mutableStateOf<String?>(null) }
    var keyError by remember { mutableStateOf<String?>(null) }
    var signalingServerInput by rememberSaveable { mutableStateOf("") }
    var signalingServerSaved by rememberSaveable { mutableStateOf("") }
    var signalingNotice by remember { mutableStateOf<String?>(null) }
    var signalingError by remember { mutableStateOf<String?>(null) }
    var relayServerInput by rememberSaveable { mutableStateOf("") }
    var relayServerSaved by rememberSaveable { mutableStateOf("") }
    var relayNotice by remember { mutableStateOf<String?>(null) }
    var relayError by remember { mutableStateOf<String?>(null) }
    var tailscaleApiKeyInput by rememberSaveable { mutableStateOf("") }
    var tailscaleApiKeySaved by rememberSaveable { mutableStateOf<String?>(null) }
    var tailscaleKeyNotice by remember { mutableStateOf<String?>(null) }
    var tailscaleKeyError by remember { mutableStateOf<String?>(null) }
    var githubTokenInput by rememberSaveable { mutableStateOf("") }
    var githubTokenSaved by rememberSaveable { mutableStateOf<String?>(null) }
    var githubTokenNotice by remember { mutableStateOf<String?>(null) }
    var githubTokenError by remember { mutableStateOf<String?>(null) }

    // Diagnostics self-test
    var isTesting by remember { mutableStateOf(false) }
    var selfTestResult by remember { mutableStateOf<SelfTestResult?>(null) }

    // In-app updater state (errors shown in Settings and visibly in Home on install failure)
    val mainHandler = remember { Handler(Looper.getMainLooper()) }
    DisposableEffect(mainHandler) {
        onDispose {
            mainHandler.removeCallbacksAndMessages(null)
            pairingJob?.cancel()
            parseJob?.cancel()
            peerScanJob?.cancel()
            wolRefreshJob?.cancel()
        }
    }
    val installedVersion = remember(context) { AppUpdater.getInstalledVersion(context).first }
    var availableUpdate by remember { mutableStateOf<AvailableAppUpdate?>(null) }
    var updateChecking by remember { mutableStateOf(false) }
    var updateCheckNotice by remember { mutableStateOf<String?>(null) }
    var updateCheckIsError by remember { mutableStateOf(false) }
    var updateDownloading by remember { mutableStateOf(false) }
    var updateDownloadProgress by remember { mutableIntStateOf(0) }
    var updateStatusText by remember { mutableStateOf<String?>(null) }
    var updateErrorText by remember { mutableStateOf<String?>(null) }
    var downloadedApkFile by remember { mutableStateOf<File?>(null) }
    var downloadedApkKey by remember { mutableStateOf<String?>(null) }
    var updateCheckJob by remember { mutableStateOf<Job?>(null) }
    var updateCheckSeq by remember { mutableIntStateOf(0) }
    var autoUpdateChecked by rememberSaveable { mutableStateOf(false) }

    val installEvent by UpdateInstallBus.events.collectAsState()
    LaunchedEffect(installEvent) {
        when (val event = installEvent) {
            UpdateInstallEvent.PendingConfirmation -> {
                updateErrorText = null
                updateStatusText = tr("Conferma l'installazione su Android...")
            }

            UpdateInstallEvent.Succeeded -> {
                updateErrorText = null
                updateStatusText = tr("Aggiornamento installato!")
                availableUpdate = null
                downloadedApkFile = null
                downloadedApkKey = null
                UpdateInstallBus.clear()
            }

            is UpdateInstallEvent.Failed -> {
                updateStatusText = null
                updateErrorText = event.message
                downloadedApkFile = null
                downloadedApkKey = null
                UpdateInstallBus.clear()
            }

            UpdateInstallEvent.Idle, null -> Unit
        }
    }

    val pendingDeepLink by PendingDeepLinkBridge.pendingUri.collectAsState()
    val pendingWidgetAction by PendingWidgetActionBridge.pendingAction.collectAsState()
    val pendingShareUris by PendingShareBridge.pendingUris.collectAsState()
    val pendingShareText by PendingShareBridge.pendingText.collectAsState()
    val pendingShareIsUrl by PendingShareBridge.pendingIsUrl.collectAsState()
    val pendingShareHasValidUrl = remember(pendingShareText, pendingShareIsUrl) {
        pendingShareIsUrl || ActiveClientSession.validateHttpUrlSafe(pendingShareText) != null
    }

    DisposableEffect(Unit) {
        onDispose {
            updateCheckJob?.cancel()
        }
    }

    fun collectUpdatePeerIps(
        peerList: List<DiscoveredPeer>,
        extraHostIp: String? = null,
    ): List<String> {
        val ips = LinkedHashSet<String>()
        extraHostIp?.trim()?.takeIf { it.isNotEmpty() }?.let { ips.add(it) }
        extractHostAndPort(hostInput, portText)?.first?.trim()?.takeIf { it.isNotEmpty() }?.let {
            ips.add(it)
        }
        lastSavedHostIp?.trim()?.takeIf { it.isNotEmpty() }?.let { ips.add(it) }
        for (friend in friends) {
            friend.tailscaleIp?.trim()?.takeIf { it.isNotEmpty() }?.let { ips.add(it) }
            friend.lanIp?.trim()?.takeIf { it.isNotEmpty() }?.let { ips.add(it) }
            friend.publicEndpoint?.trim()?.takeIf { it.isNotEmpty() }?.let { ep ->
                extractHostAndPort(ep, friend.port.toString())?.first?.trim()
                    ?.takeIf { it.isNotEmpty() }
                    ?.let { ips.add(it) }
            }
        }
        for (peer in peerList) {
            if (peer.ip.isNotBlank()) ips.add(peer.ip.trim())
            peer.lanIp?.trim()?.takeIf { it.isNotEmpty() }?.let { ips.add(it) }
        }
        return ips.toList()
    }

    fun checkForAppUpdates(
        manual: Boolean,
        peerList: List<DiscoveredPeer> = peers,
        extraHostIp: String? = null,
        tokenOverride: String? = githubTokenSaved,
    ) {
        if (initialPeers != null) return
        if (!manual && !lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) {
            return
        }
        updateCheckJob?.cancel()
        val checkToken = updateCheckSeq + 1
        updateCheckSeq = checkToken
        updateChecking = true
        if (manual) {
            updateCheckNotice = null
            updateCheckIsError = false
            updateErrorText = null
            updateStatusText = null
        }
        val candidateIps = collectUpdatePeerIps(peerList, extraHostIp)
        updateCheckJob = scope.launch {
            try {
                val result = AppUpdater.checkForUpdate(
                    context = context,
                    peerIps = candidateIps,
                    githubToken = tokenOverride,
                )
                if (updateCheckSeq == checkToken) {
                    when (result) {
                        is UpdateCheckResult.Available -> {
                            val found = result.update
                            val sameUpdate = availableUpdate?.downloadUrl == found.downloadUrl &&
                                availableUpdate?.versionName == found.versionName
                            availableUpdate = found
                            if (!sameUpdate) {
                                updateErrorText = null
                                updateStatusText = null
                            }
                            if (manual) {
                                updateCheckIsError = false
                                updateCheckNotice = trf("Disponibile v%s (%s)", found.versionName, found.sourceLabel)
                            }
                        }

                        UpdateCheckResult.UpToDate -> {
                            if (manual) {
                                if (!updateDownloading) {
                                    availableUpdate = null
                                }
                                updateCheckIsError = false
                                updateCheckNotice = trf("App già aggiornata (v%s)", installedVersion)
                            }
                        }

                        is UpdateCheckResult.Error -> {
                            if (manual) {
                                updateCheckIsError = true
                                updateCheckNotice = result.message
                            }
                        }
                    }
                }
            } finally {
                if (updateCheckSeq == checkToken) {
                    updateChecking = false
                }
            }
        }
    }

    fun triggerUpdateInstall() {
        val update = availableUpdate ?: return
        if (updateDownloading) return
        updateCheckNotice = null
        updateCheckIsError = false
        val cacheKey = "${update.downloadUrl}|${update.sha256.orEmpty()}|${update.versionName}"
        val cachedFile = downloadedApkFile?.takeIf {
            downloadedApkKey == cacheKey && it.isFile && it.length() >= 4L
        }
        if (cachedFile != null) {
            when (
                val res = AppUpdater.launchApkInstall(
                    context = context,
                    apkFile = cachedFile,
                    expectedVersionName = update.versionName,
                    expectedSha256 = update.sha256,
                )
            ) {
                InstallResult.Launched -> {
                    updateErrorText = null
                    updateStatusText = tr("Installer aperto")
                }

                InstallResult.NeedsInstallPermission -> {
                    updateErrorText = null
                    updateStatusText = trf("Abilita 'Origini sconosciute' e ritocca Installa v%s", update.versionName)
                }

                is InstallResult.Error -> {
                    downloadedApkFile = null
                    downloadedApkKey = null
                    updateStatusText = null
                    updateErrorText = res.message
                }
            }
            return
        }

        updateDownloading = true
        updateDownloadProgress = 0
        updateErrorText = null
        updateStatusText = null
        val tokenSnapshot = githubTokenSaved

        scope.launch {
            try {
                val apkFile = AppUpdater.downloadUpdate(
                    context = context,
                    update = update,
                    githubToken = tokenSnapshot,
                    onProgress = { pct ->
                        mainHandler.post {
                            if (updateDownloading) {
                                updateDownloadProgress = pct
                            }
                        }
                    },
                )
                when (
                    val res = AppUpdater.launchApkInstall(
                        context = context,
                        apkFile = apkFile,
                        expectedVersionName = update.versionName,
                        expectedSha256 = update.sha256,
                    )
                ) {
                    InstallResult.Launched -> {
                        downloadedApkFile = apkFile
                        downloadedApkKey = cacheKey
                        updateErrorText = null
                        updateStatusText = tr("Installer aperto")
                    }

                    InstallResult.NeedsInstallPermission -> {
                        downloadedApkFile = apkFile
                        downloadedApkKey = cacheKey
                        updateErrorText = null
                        updateStatusText = trf("Abilita 'Origini sconosciute' e ritocca Installa v%s", update.versionName)
                    }

                    is InstallResult.Error -> {
                        downloadedApkFile = null
                        downloadedApkKey = null
                        updateStatusText = null
                        updateErrorText = res.message
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: IOException) {
                updateStatusText = null
                updateErrorText = e.message?.takeIf { it.isNotBlank() }
                    ?: tr("Download aggiornamento fallito.")
            } catch (e: RuntimeException) {
                updateStatusText = null
                updateErrorText = e.message?.takeIf { it.isNotBlank() }
                    ?: tr("Errore durante l'aggiornamento.")
            } finally {
                updateDownloading = false
            }
        }
    }

    // Local NIC IPv4s probed at startup and refreshed on peer scans (also used by anti-self-device filters & Share UI)
    var localIps by remember(initialLocalIps) { mutableStateOf(initialLocalIps.orEmpty()) }
    var ipProbed by remember(initialLocalIps) { mutableStateOf(initialLocalIps != null) }
    LaunchedEffect(Unit) {
        if (!ipProbed) {
            localIps = withContext(Dispatchers.IO) { onDiscoverLocalIps() }
            ipProbed = true
        }
    }

    fun refreshPeers(
        extraSeeds: Set<String> = emptySet(),
        cachedOverride: List<DiscoveredPeer>? = null,
        apiKeyOverride: String? = tailscaleApiKeySaved,
        githubTokenOverride: String? = githubTokenSaved,
    ) {
        if (initialPeers != null) return
        if (!lifecycleOwner.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) {
            pendingPeerRefreshOnResume = true
            return
        }
        pendingPeerRefreshOnResume = false
        peerScanJob?.cancel()
        val scanToken = peerScanSeq + 1
        peerScanSeq = scanToken
        peersLoading = true
        val currentHostSeed = extractHostAndPort(hostInput, portText)?.first
        val baselineCached = cachedOverride ?: peers
        val seeds = buildSet {
            lastSavedHostIp?.let { add(it) }
            currentHostSeed?.let { add(it) }
            for (friend in friends) {
                friend.tailscaleIp?.trim()?.takeIf { it.isNotEmpty() }?.let { add(it) }
                friend.lanIp?.trim()?.takeIf { it.isNotEmpty() }?.let { add(it) }
            }
            addAll(extraSeeds)
        }
        peerScanJob = scope.launch {
            try {
                val (discovered, freshLocalIps) = withContext(Dispatchers.IO) {
                    val selfIps = onDiscoverLocalIps().toSet()
                    val selfCert = VeloxPrefs.getPhoneHostCertSha256(context)
                        ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(context)
                    val selfVeloxId = selfCert?.takeIf { it.length == 64 }?.let { cert ->
                        try {
                            deriveVeloxId(cert).trim().uppercase(Locale.US)
                        } catch (_: LinkageError) {
                            null
                        } catch (_: RuntimeException) {
                            null
                        }
                    }
                    val selfUserTag = VeloxPrefs.getSavedUserTag(context)
                    val peersResult = TailscalePeerDiscovery.discoverPeers(
                        selfIps = selfIps,
                        seedIps = seeds,
                        cachedPeers = baselineCached,
                        tailscaleApiKey = apiKeyOverride,
                        selfVeloxId = selfVeloxId,
                        selfUserTag = selfUserTag,
                    )
                    peersResult to selfIps.toList()
                }
                if (freshLocalIps.isNotEmpty()) {
                    localIps = freshLocalIps
                    ipProbed = true
                }
                if (peerScanSeq == scanToken) {
                    peers = discovered
                    if (discovered.isNotEmpty()) {
                        withContext(Dispatchers.IO) {
                            VeloxPrefs.savePeers(context, discovered)
                        }
                    }
                    if (!autoUpdateChecked) {
                        autoUpdateChecked = true
                        checkForAppUpdates(
                            manual = false,
                            peerList = discovered.ifEmpty { baselineCached },
                            extraHostIp = extraSeeds.firstOrNull(),
                            tokenOverride = githubTokenOverride,
                        )
                    }
                }
            } finally {
                if (peerScanSeq == scanToken) {
                    peersLoading = false
                }
            }
        }
    }

    LaunchedEffect(context) {
        val loaded = withContext(Dispatchers.IO) {
            LoadedConnectPrefs(
                deviceName = VeloxPrefs.getDeviceName(context),
                savedKey = VeloxPrefs.getPersonalAccessKey(context),
                savedHost = VeloxPrefs.getLastHost(context),
                savedPreferredCodec = VeloxPrefs.getPreferredCodec(context),
                savedPeers = VeloxPrefs.getSavedPeers(context),
                savedFriends = VeloxPrefs.getSavedFriends(context),
                savedSignalingServer = VeloxPrefs.getSignalingServer(context),
                savedRelayServer = VeloxPrefs.getRelayServer(context),
                savedPhoneCertSha256 = VeloxPrefs.getPhoneHostCertSha256(context),
                savedUserTag = VeloxPrefs.getSavedUserTag(context),
                savedTsKey = VeloxPrefs.getTailscaleApiKey(context),
                savedGitHubToken = VeloxPrefs.getGitHubToken(context),
                statsHudEnabled = VeloxPrefs.isStatsHudEnabled(context),
                sharpChroma444Enabled = VeloxPrefs.isSharpChroma444Enabled(context),
                notificationBridgeEnabled = VeloxPrefs.isNotificationBridgeEnabled(context),
                companionAutoLinkEnabled = VeloxPrefs.isCompanionAutoLinkEnabled(context),
                companionAutoHostId = VeloxPrefs.getCompanionAutoHostId(context),
                pcToPhoneNotificationsEnabled = VeloxPrefs.isPcToPhoneNotificationsEnabled(context),
                veloxDriveEnabled = VeloxPrefs.isVeloxDriveEnabled(context),
                cloudSignalingEnabled = VeloxPrefs.isCloudSignalingEnabled(context),
                cloudSignalingUrl = VeloxPrefs.getCloudSignalingUrl(context),
                pendingCloudRequests = VeloxPrefs.getPendingCloudFriendRequests(context),
            )
        }

        deviceName = loaded.deviceName
        personalKeySaved = loaded.savedKey
        lastSavedHostIp = loaded.savedHost?.host
        signalingServerSaved = loaded.savedSignalingServer
        relayServerSaved = loaded.savedRelayServer
        tailscaleApiKeySaved = loaded.savedTsKey
        githubTokenSaved = loaded.savedGitHubToken
        statsHudEnabled = loaded.statsHudEnabled
        sharpChroma444Enabled = loaded.sharpChroma444Enabled
        notificationBridgeEnabled = loaded.notificationBridgeEnabled
        companionAutoLinkEnabled = loaded.companionAutoLinkEnabled
        companionAutoHostId = loaded.companionAutoHostId
        pcToPhoneNotificationsEnabled = loaded.pcToPhoneNotificationsEnabled
        veloxDriveEnabled = loaded.veloxDriveEnabled
        cloudSignalingEnabled = loaded.cloudSignalingEnabled
        cloudSignalingUrl = loaded.cloudSignalingUrl
        pendingCloudRequests = loaded.pendingCloudRequests
        for (req in loaded.pendingCloudRequests) {
            notifiedCloudRequestIds.add(req.requestId.lowercase(Locale.US))
        }

        if (initialUserTag == null && loaded.savedUserTag != null) {
            localUserTag = loaded.savedUserTag
        }
        if (loaded.savedPhoneCertSha256 != null && phoneCertSha256 == null) {
            phoneCertSha256 = loaded.savedPhoneCertSha256
        }
        if (initialFriends == null) {
            friends = loaded.savedFriends
        }

        if (!prefsLoaded) {
            prefsLoaded = true
            selectedCodecName = when (loaded.savedPreferredCodec) {
                VeloxPrefs.CODEC_HEVC -> FfiCodec.HEVC.name
                VeloxPrefs.CODEC_AV1 -> FfiCodec.AV1.name
                else -> FfiCodec.H264.name
            }
            if (loaded.savedSignalingServer.isNotEmpty() && signalingServerInput.isEmpty()) {
                signalingServerInput = loaded.savedSignalingServer
            }
            if (loaded.savedRelayServer.isNotEmpty() && relayServerInput.isEmpty()) {
                relayServerInput = loaded.savedRelayServer
            }
            if (loaded.savedTsKey != null && tailscaleApiKeyInput.isEmpty()) {
                tailscaleApiKeyInput = loaded.savedTsKey
            }
            if (loaded.savedGitHubToken != null && githubTokenInput.isEmpty()) {
                githubTokenInput = loaded.savedGitHubToken
            }
            if (loaded.savedHost != null && hostInput.isEmpty()) {
                hostInput = loaded.savedHost.host
                portText = loaded.savedHost.port.toString()
                if (certPin == null) certPin = loaded.savedHost.certSha256
                loaded.savedHost.profileName?.let { p ->
                    if (FfiQualityProfile.entries.any { it.name == p }) selectedProfileName = p
                }
            }
            if (loaded.savedKey != null && pinInput.isEmpty()) {
                pinInput = loaded.savedKey
            }
        }

        if (initialPeers == null) {
            if (peers.isEmpty() && loaded.savedPeers.isNotEmpty()) {
                peers = loaded.savedPeers
            }
            refreshPeers(
                extraSeeds = setOfNotNull(loaded.savedHost?.host),
                cachedOverride = loaded.savedPeers,
                apiKeyOverride = loaded.savedTsKey,
                githubTokenOverride = loaded.savedGitHubToken,
            )
        }
    }

    val selectedCodec = remember(selectedCodecName) {
        FfiCodec.entries.firstOrNull { it.name == selectedCodecName } ?: FfiCodec.H264
    }
    val selectedProfile = remember(selectedProfileName) {
        FfiQualityProfile.entries.firstOrNull { it.name == selectedProfileName }
            ?: FfiQualityProfile.AUTO
    }

    // Phone-Host & Inbox reactive flows
    val phoneHostState by VeloxScreenHostService.uiState.collectAsState()
    val isHostRunning by VeloxScreenHostService.isRunning.collectAsState()
    val serviceFriendsVersion by AndroidFriendInbox.friendsUpdatedVersion.collectAsState()
    val acceptedFriendBanner by AndroidFriendInbox.lastAcceptedFriendBanner.collectAsState()
    val hostActive = isHostRunning || phoneHostState.isRunning

    LaunchedEffect(acceptedFriendBanner) {
        val msg = acceptedFriendBanner
        if (msg != null) {
            homeNotice = msg
            AndroidFriendInbox.consumeAcceptedFriendBanner()
        }
    }

    LaunchedEffect(serviceFriendsVersion) {
        if (serviceFriendsVersion > 0L && initialFriends == null) {
            friends = withContext(Dispatchers.IO) {
                VeloxPrefs.getSavedFriends(context)
            }
        }
    }

    LaunchedEffect(phoneHostState.certSha256) {
        val liveCert = phoneHostState.certSha256.trim()
        if (liveCert.length == 64) {
            val saved = withContext(Dispatchers.IO) {
                VeloxPrefs.savePhoneHostCertSha256(context, liveCert)
            }
            if (saved != null) {
                phoneCertSha256 = saved
            }
        }
    }

    val effectivePhoneCert = phoneHostState.certSha256.trim().takeIf { it.length == 64 } ?: phoneCertSha256
    val localVeloxIdUpper = remember(effectivePhoneCert) {
        effectivePhoneCert?.trim()?.takeIf { it.length == 64 }?.let { cert ->
            try {
                deriveVeloxId(cert).trim().uppercase(Locale.US)
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
        }
    }

    LaunchedEffect(effectivePhoneCert, diagState) {
        if (diagState !is DiagnosticsState.Ready) return@LaunchedEffect
        val resolvedCert = effectivePhoneCert ?: if (initialDiagnostics == null) {
            withContext(Dispatchers.IO) {
                VeloxPrefs.getOrCreateDeviceIdentitySha256(context)
            }?.also { phoneCertSha256 = it }
        } else {
            null
        }
        if (initialUserTag == null && localUserTag == null) {
            val generated = withContext(Dispatchers.IO) {
                VeloxPrefs.getOrCreateUserTag(
                    context = context,
                    certSha256 = resolvedCert.orEmpty(),
                    fallbackName = deviceName,
                )
            }
            localUserTag = generated
        }
    }

    suspend fun ensureCloudRegistered(
        appCtx: android.content.Context,
        baseUrlOverride: String = cloudSignalingUrl,
        accepting: Boolean = VeloxScreenHostService.isRunning.value,
    ): CloudSessionIdentity? = withContext(Dispatchers.IO) {
        val cert = effectivePhoneCert?.trim()?.takeIf { it.length == 64 }
            ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx)
            ?: return@withContext null
        val veloxId = try {
            deriveVeloxId(cert).trim().uppercase(Locale.US)
        } catch (_: LinkageError) {
            return@withContext null
        } catch (_: RuntimeException) {
            return@withContext null
        }
        val currentName = VeloxPrefs.getDeviceName(appCtx)
        val currentTag = VeloxPrefs.getSavedUserTag(appCtx)
            ?: VeloxPrefs.getOrCreateUserTag(appCtx, cert, currentName)
        val keypair = try {
            VeloxPrefs.getOrCreateInboxKeypair(appCtx)
        } catch (_: FfiException) {
            return@withContext null
        } catch (_: LinkageError) {
            return@withContext null
        } catch (_: RuntimeException) {
            return@withContext null
        }
        val ownerToken = VeloxPrefs.getOrCreateCloudOwnerToken(appCtx)
        val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrlOverride)
            ?: VeloxPrefs.getCloudSignalingUrl(appCtx)

        CloudSignalingClient.register(
            baseUrl = cleanBase,
            veloxId = veloxId,
            userTag = currentTag,
            displayName = currentName,
            certSha256 = cert,
            inboxPubkey = keypair.publicKeyB64,
            ownerToken = ownerToken,
            accepting = accepting,
            os = "android",
        )

        CloudSessionIdentity(
            baseUrl = cleanBase,
            veloxId = veloxId,
            userTag = currentTag,
            displayName = currentName,
            certSha256 = cert,
            inboxPrivkey = keypair.privateKeyB64,
            inboxPubkey = keypair.publicKeyB64,
            ownerToken = ownerToken,
        )
    }

    // Quiet-When-Idle Cloud Signaling loop: ONLY active while Lifecycle is RESUMED
    // (heartbeat every 25s, saved-friends presence every 20s, encrypted inbox poll every 3s).
    LaunchedEffect(
        isLifecycleResumed,
        isHostRunning,
        cloudSignalingEnabled,
        cloudSignalingUrl,
        diagState,
        effectivePhoneCert,
        localUserTag,
        deviceName,
    ) {
        if (!isLifecycleResumed ||
            !cloudSignalingEnabled ||
            diagState !is DiagnosticsState.Ready ||
            initialPeers != null
        ) {
            return@LaunchedEffect
        }
        val appCtx = context.applicationContext ?: context
        val initialPending = withContext(Dispatchers.IO) {
            VeloxPrefs.getPendingCloudFriendRequests(appCtx)
        }
        pendingCloudRequests = initialPending
        for (req in initialPending) {
            notifiedCloudRequestIds.add(req.requestId.lowercase(Locale.US))
        }

        val identity = ensureCloudRegistered(
            appCtx,
            cloudSignalingUrl,
            accepting = VeloxScreenHostService.isRunning.value,
        ) ?: return@LaunchedEffect
        var lastRegisterMs = SystemClock.elapsedRealtime()
        var lastPresenceMs = 0L

        while (isActive) {
            val nowMs = SystemClock.elapsedRealtime()

            // 1. Poll encrypted Cloud Inbox (friend_requests, friend_responses, punches) every 3s
            val poll = CloudSignalingClient.pollInbox(
                baseUrl = identity.baseUrl,
                veloxId = identity.veloxId,
                ownerToken = identity.ownerToken,
                myCertSha256 = identity.certSha256,
                myInboxPrivkeyB64 = identity.inboxPrivkey,
                context = appCtx,
            )
            if (poll != null) {
                if (poll.needsReregister) {
                    CloudSignalingClient.register(
                        baseUrl = identity.baseUrl,
                        veloxId = identity.veloxId,
                        userTag = localUserTag ?: identity.userTag,
                        displayName = deviceName.ifBlank { identity.displayName },
                        certSha256 = identity.certSha256,
                        inboxPubkey = identity.inboxPubkey,
                        ownerToken = identity.ownerToken,
                        accepting = VeloxScreenHostService.isRunning.value,
                        os = "android",
                    )
                    lastRegisterMs = SystemClock.elapsedRealtime()
                } else {
                    // Forward any incoming cloud punches if Phone Host is running
                    if (poll.punches.isNotEmpty() && VeloxScreenHostService.isRunning.value) {
                        for (punch in poll.punches) {
                            launch(Dispatchers.IO) {
                                VeloxScreenHostService.handleIncomingCloudPunch(
                                    fromVeloxId = punch.fromVeloxId,
                                    punchId = punch.punchId,
                                    encryptedPayload = punch.encryptedPayload,
                                    context = appCtx,
                                )
                            }
                        }
                    }

                    // Merge incoming cloud friend requests & trigger Android system notification for new ones
                    if (poll.friendRequests.isNotEmpty()) {
                        val handledIds = withContext(Dispatchers.IO) {
                            VeloxPrefs.getHandledCloudFriendRequestIds(appCtx)
                        }
                        val existingPersisted = withContext(Dispatchers.IO) {
                            VeloxPrefs.getPendingCloudFriendRequests(appCtx)
                        }
                        val existingIds = existingPersisted.map { it.requestId.lowercase(Locale.US) }.toSet()
                        val merged = ArrayList(existingPersisted)
                        var changed = false
                        for (req in poll.friendRequests) {
                            val reqKey = req.requestId.lowercase(Locale.US)
                            if (reqKey in handledIds) continue
                            if (reqKey !in existingIds) {
                                merged.add(0, req)
                                changed = true
                                if (notifiedCloudRequestIds.add(reqKey)) {
                                    CloudSignalingClient.notifyIncomingFriendRequest(
                                        context = appCtx,
                                        fromName = req.fromName,
                                        fromTag = req.fromTag,
                                        securityCode = req.securityCode,
                                    )
                                }
                            }
                        }
                        if (changed) {
                            val persisted = withContext(Dispatchers.IO) {
                                VeloxPrefs.savePendingCloudFriendRequests(appCtx, merged)
                            }
                            pendingCloudRequests = persisted
                        } else if (existingPersisted != pendingCloudRequests) {
                            pendingCloudRequests = existingPersisted
                        }
                    }

                    // Process accepted/rejected friend responses and ack them on the server
                    if (poll.friendResponses.isNotEmpty()) {
                        val ackIds = ArrayList<String>(poll.friendResponses.size)
                        var latestNotice: String? = null
                        var friendsChanged = false
                        for (resp in poll.friendResponses) {
                            ackIds.add(resp.requestId)
                            val savedProposedSecret = withContext(Dispatchers.IO) {
                                VeloxPrefs.consumePendingSentRequest(
                                    appCtx,
                                    resp.requestId,
                                    resp.hostVeloxId,
                                )
                            }
                            if (savedProposedSecret == null) {
                                // [B3] Unsolicited or hostVeloxId-mismatched response: discard silently.
                                continue
                            }
                            if (resp.accepted && !resp.grantedSecret.isNullOrBlank()) {
                                val newFriend = SavedFriend(
                                    veloxId = resp.hostVeloxId,
                                    name = resp.hostName,
                                    certSha256 = resp.hostCertSha256,
                                    friendSecret = resp.grantedSecret,
                                    access = resp.access,
                                    os = resp.hostOs,
                                    port = resp.hostPort,
                                    lanIp = resp.hostLanIp,
                                    publicEndpoint = resp.hostPubAddr,
                                    tailscaleIp = resp.hostTailscaleIp,
                                    signalingServer = signalingServerSaved.takeIf { it.isNotBlank() },
                                    userTag = resp.hostTag,
                                    macAddress = VeloxPrefs.normalizeMacAddress(resp.hostMacAddress),
                                    inboxPubkey = resp.hostInboxPubkey.takeIf { it.isNotBlank() },
                                )
                                val updatedFriends = withContext(Dispatchers.IO) {
                                    val savedList = VeloxPrefs.upsertSavedFriend(appCtx, newFriend)
                                    VeloxPrefs.saveInboundFriendSecret(
                                        appCtx,
                                        InboundFriendSecret(
                                            veloxId = resp.hostVeloxId,
                                            userTag = resp.hostTag,
                                            name = resp.hostName,
                                            secret = savedProposedSecret,
                                            access = "ask_approval",
                                        ),
                                    )
                                    VeloxScreenHostService.syncInboundFriendGrants(appCtx)
                                    savedList
                                }
                                friends = updatedFriends
                                friendsChanged = true
                                latestNotice = trf("✓ %s (%s) ha accettato la tua richiesta!", resp.hostName, resp.hostTag)
                            } else if (!resp.accepted) {
                                latestNotice = trf("%s ha rifiutato la richiesta di amicizia.", resp.hostTag)
                            }
                        }
                        if (latestNotice != null) {
                            homeNotice = latestNotice
                        }
                        CloudSignalingClient.ackResponses(
                            baseUrl = identity.baseUrl,
                            veloxId = identity.veloxId,
                            ownerToken = identity.ownerToken,
                            responseIds = ackIds,
                        )
                        if (friendsChanged) {
                            lastPresenceMs = 0L
                        }
                    }
                }
            }

            // 2. Refresh worldwide online presence for saved friends every 20s
            val currentFriendIds = friends
                .mapNotNull { it.veloxId.trim().uppercase(Locale.US).takeIf { id -> id.isNotEmpty() } }
                .distinct()
                .take(32)
            if (currentFriendIds.isNotEmpty() &&
                (lastPresenceMs == 0L || nowMs - lastPresenceMs >= 20_000L)
            ) {
                val presenceMap = CloudSignalingClient.fetchPresence(
                    baseUrl = identity.baseUrl,
                    veloxId = identity.veloxId,
                    ownerToken = identity.ownerToken,
                    peerIds = currentFriendIds,
                )
                lastPresenceMs = SystemClock.elapsedRealtime()
                if (presenceMap.isNotEmpty()) {
                    cloudPresence = presenceMap
                    val updatedWithPubkeys = withContext(Dispatchers.IO) {
                        var latest: List<SavedFriend>? = null
                        for ((vid, summary) in presenceMap) {
                            val res = VeloxPrefs.updateSavedFriendInboxPubkey(
                                context = appCtx,
                                veloxId = vid,
                                inboxPubkey = summary.inboxPubkey,
                                userTag = summary.userTag,
                            )
                            if (res != null) latest = res
                        }
                        latest
                    }
                    if (updatedWithPubkeys != null) {
                        val currentIds = friends.map { it.veloxId.lowercase(Locale.US) }.toSet()
                        val reconciled = updatedWithPubkeys.filter {
                            it.veloxId.lowercase(Locale.US) in currentIds
                        }
                        if (reconciled != friends) {
                            friends = reconciled
                        }
                    }
                }
            }

            // 3. Renew directory presence heartbeat every 25s
            if (SystemClock.elapsedRealtime() - lastRegisterMs >= 25_000L) {
                CloudSignalingClient.register(
                    baseUrl = identity.baseUrl,
                    veloxId = identity.veloxId,
                    userTag = localUserTag ?: identity.userTag,
                    displayName = deviceName.ifBlank { identity.displayName },
                    certSha256 = identity.certSha256,
                    inboxPubkey = identity.inboxPubkey,
                    ownerToken = identity.ownerToken,
                    accepting = VeloxScreenHostService.isRunning.value,
                    os = "android",
                )
                lastRegisterMs = SystemClock.elapsedRealtime()
            }

            delay(3_000L)
        }
    }

    // Debounced (400ms) worldwide directory search when typing >= 3 chars in Home search bar
    LaunchedEffect(searchQuery, cloudSignalingEnabled, cloudSignalingUrl, diagState) {
        val trimmed = searchQuery.trim()
        if (!cloudSignalingEnabled ||
            diagState !is DiagnosticsState.Ready ||
            initialPeers != null ||
            trimmed.length < 3 ||
            trimmed.startsWith(PAIRING_URI_SCHEME, ignoreCase = true)
        ) {
            cloudSearchResults = emptyList()
            cloudSearching = false
            return@LaunchedEffect
        }
        cloudSearching = true
        try {
            delay(400L)
            val results = CloudSignalingClient.search(cloudSignalingUrl, trimmed)
            cloudSearchResults = results
        } finally {
            cloudSearching = false
        }
    }

    // Silently persist newly discovered/updated MAC addresses onto matching saved devices for Wake-on-LAN
    LaunchedEffect(peers, friends) {
        if (initialFriends != null || initialPeers != null) return@LaunchedEffect
        if (peers.isEmpty() || friends.isEmpty()) return@LaunchedEffect

        val updatesByVeloxId = LinkedHashMap<String, String>()
        for (friend in friends) {
            val matchedPeer = peers
                .asSequence()
                .filter { peer ->
                    val hasValidMac = VeloxPrefs.normalizeMacAddress(peer.macAddress) != null
                    if (!hasValidMac || !peerMatchesFriend(peer, friend)) {
                        false
                    } else {
                        val sameVeloxId = !peer.veloxId.isNullOrBlank() &&
                            peer.veloxId.equals(friend.veloxId, ignoreCase = true)
                        sameVeloxId || peer.veloxActive || peer.online
                    }
                }
                .sortedWith(
                    compareByDescending<DiscoveredPeer> { it.veloxActive }
                        .thenByDescending { it.online }
                        .thenBy { it.ip.lowercase(Locale.US) },
                )
                .firstOrNull()
            val discoveredMac = VeloxPrefs.normalizeMacAddress(matchedPeer?.macAddress)
            val savedMac = VeloxPrefs.normalizeMacAddress(friend.macAddress)
            if (discoveredMac != null && !discoveredMac.equals(savedMac, ignoreCase = true)) {
                updatesByVeloxId[friend.veloxId] = discoveredMac
            }
        }
        if (updatesByVeloxId.isEmpty()) return@LaunchedEffect

        val updatedList = withContext(Dispatchers.IO) {
            var latestUpdated: List<SavedFriend>? = null
            for ((veloxId, newMac) in updatesByVeloxId) {
                val res = VeloxPrefs.updateSavedFriendMacAddress(context, veloxId, newMac)
                if (res != null) {
                    latestUpdated = res
                }
            }
            latestUpdated
        }
        if (updatedList != null) {
            // Reconcile against live Compose state so an item removed right before IO resumed
            // is never resurrected in UI.
            val currentIds = friends.map { it.veloxId.lowercase(Locale.US) }.toSet()
            val reconciled = updatedList.filter { it.veloxId.lowercase(Locale.US) in currentIds }
            if (reconciled != friends) {
                friends = reconciled
            }
        }
    }

    fun triggerWakeOnLan(friend: SavedFriend) {
        val mac = VeloxPrefs.normalizeMacAddress(friend.macAddress) ?: return
        val itemKey = "friend:${friend.veloxId}"
        if (diagState !is DiagnosticsState.Ready || isConnecting || pendingPairing != null || wakingDeviceKey != null) {
            return
        }

        wakingDeviceKey = itemKey
        connectError = null
        val lanHint = friend.lanIp?.trim()?.takeIf { it.isNotEmpty() }
        val targetName = friend.name.ifBlank { "PC" }
        val targetVeloxId = friend.veloxId.trim().takeIf { it.isNotEmpty() }
        val cloudEnabledSnapshot = cloudSignalingEnabled
        val appCtx = context.applicationContext ?: context

        scope.launch {
            try {
                val (lanResult, cloudResult) = withContext(Dispatchers.IO) {
                    coroutineScope {
                        val lanDeferred = async {
                            try {
                                LanWolSender.sendMagicPacket(appCtx, mac, lanHint)
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: RuntimeException) {
                                LanWolResult(
                                    sentCount = 0,
                                    hadWifiOrLanNetwork = false,
                                    error = VeloxBridge.formatFfiError(e),
                                )
                            }
                        }
                        val cloudDeferred = async {
                            if (!cloudEnabledSnapshot) {
                                null
                            } else {
                                try {
                                    CloudSignalingClient.sendWolRelayViaOnlineFriend(
                                        context = appCtx,
                                        targetMac = mac,
                                        excludeVeloxId = targetVeloxId,
                                    )
                                } catch (e: CancellationException) {
                                    throw e
                                } catch (e: RuntimeException) {
                                    Result.failure(e)
                                }
                            }
                        }
                        lanDeferred.await() to cloudDeferred.await()
                    }
                }
                val lanOk = lanResult.sent
                val bridgeName = cloudResult?.getOrNull()?.trim()?.takeIf { it.isNotEmpty() }
                val cloudErr = cloudResult?.exceptionOrNull()?.message?.takeIf { it.isNotBlank() }
                when {
                    lanOk && bridgeName != null -> {
                        homeNotice = trf(
                            "Segnale di accensione inviato a %s (LAN + tramite %s)...",
                            targetName,
                            bridgeName,
                        )
                    }

                    bridgeName != null -> {
                        homeNotice = trf(
                            "Segnale di accensione inviato a %s tramite %s...",
                            targetName,
                            bridgeName,
                        )
                    }

                    lanOk -> {
                        homeNotice = trf("Segnale di accensione inviato a %s...", targetName)
                    }

                    !lanResult.hadWifiOrLanNetwork -> {
                        connectError = cloudErr ?: tr("Nessun Wi-Fi o ponte casa online")
                    }

                    else -> {
                        connectError = lanResult.error ?: cloudErr
                            ?: trf("Impossibile inviare il segnale di accensione a %s.", targetName)
                    }
                }
                if (lanOk || bridgeName != null) {
                    wolRefreshJob?.cancel()
                    wolRefreshJob = scope.launch {
                        delay(4_000L)
                        refreshPeers(extraSeeds = setOfNotNull(lanHint, friend.tailscaleIp))
                    }
                }
            } finally {
                if (wakingDeviceKey == itemKey) {
                    wakingDeviceKey = null
                }
            }
        }
    }

    fun removeFriend(friend: SavedFriend) {
        scope.launch {
            val updated = withContext(Dispatchers.IO) {
                val remaining = VeloxPrefs.removeSavedFriend(context, friend.veloxId)
                VeloxPrefs.removeInboundFriendSecret(context, friend.veloxId)
                VeloxScreenHostService.syncInboundFriendGrants(context)
                remaining
            }
            friends = updated
            if (certPin?.equals(friend.certSha256, ignoreCase = true) == true) {
                certPin = null
            }
        }
    }

    fun launchConnection(
        activeFriend: SavedFriend?,
        manualEndpoint: Pair<String, Int>?,
        targetCertPin: String?,
        explicitPin: String,
        deviceKey: String? = null,
        extraLivePeer: DiscoveredPeer? = null,
        preferredHost: String? = null,
        extraDirectCandidates: List<Pair<String, Int>> = emptyList(),
        cloudPunchPinOpt: String? = null,
        fallbackAccessCodeOnNetworkFailure: String? = null,
        onFallbackAccessCode: ((String) -> Unit)? = null,
        onInvalidPairingFallback: (() -> Unit)? = null,
        initialRemoteMode: FfiAetherRemoteInputMode = FfiAetherRemoteInputMode.FULL_STREAM,
        companionBackgroundMode: Boolean = false,
    ) {
        if (diagState !is DiagnosticsState.Ready || isConnecting) return
        if (activeFriend == null && manualEndpoint == null && extraDirectCandidates.isEmpty()) return

        val selfCertForConnect = effectivePhoneCert
        val selfVidForConnect = selfCertForConnect?.trim()?.takeIf { it.length == 64 }?.let { cert ->
            try {
                deriveVeloxId(cert).trim().uppercase(Locale.US)
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
        }
        val selfIpsForConnect = localIps.toSet()
        val candidateIpsForConnect = buildList {
            manualEndpoint?.first?.let(::add)
            preferredHost?.let(::add)
            extraDirectCandidates.forEach { add(it.first) }
            if (activeFriend != null) {
                activeFriend.lanIp?.let(::add)
                activeFriend.tailscaleIp?.let(::add)
            }
            if (extraLivePeer != null) {
                add(extraLivePeer.ip)
                extraLivePeer.lanIp?.let(::add)
            }
        }
        if (VeloxPrefs.isSelfDeviceIdentity(
                veloxId = activeFriend?.veloxId ?: extraLivePeer?.veloxId,
                certSha256 = targetCertPin ?: activeFriend?.certSha256,
                userTag = activeFriend?.userTag ?: extraLivePeer?.userTag,
                candidateIps = candidateIpsForConnect,
                selfVeloxId = selfVidForConnect,
                selfCertSha256 = selfCertForConnect,
                selfUserTag = localUserTag,
                selfIps = selfIpsForConnect,
            )
        ) {
            connectError = tr("Non puoi collegarti a questo stesso dispositivo.")
            return
        }

        isConnecting = true
        connectingDeviceKey = deviceKey
        connectError = null

        val companionTargetId = activeFriend?.veloxId?.trim().orEmpty()
        val companionTargetName = activeFriend?.name?.trim()?.takeIf { it.isNotEmpty() }
            ?: extraLivePeer?.name?.trim()?.takeIf { it.isNotEmpty() }
            ?: manualEndpoint?.first?.trim()?.takeIf { it.isNotEmpty() }
            ?: extraDirectCandidates.firstOrNull()?.first?.trim()?.takeIf { it.isNotEmpty() }
            ?: "PC"
        val companionConnectingGen = if (companionBackgroundMode) {
            manualCompanionDisconnected = false
            CompanionSessionManager.setConnecting(companionTargetId, companionTargetName)
        } else {
            -1L
        }

        val clientName = deviceName.ifBlank { fallbackDeviceModelName() }
        val codecSnapshot = selectedCodec
        val profileSnapshot = selectedProfile
        val globalSignalingSnapshot = signalingServerSaved
        val relayServerSnapshot = relayServerSaved
        val cloudEnabledSnapshot = cloudSignalingEnabled
        val cloudUrlSnapshot = cloudSignalingUrl
        val phoneCertSnapshot = effectivePhoneCert
        val personalKeySnapshot = personalKeySaved
        val appContext = context.applicationContext ?: context
        val reconnectSpec = FriendOrManualReconnectSpec(
            activeFriend = activeFriend,
            manualEndpoint = manualEndpoint,
            targetCertPin = targetCertPin,
            explicitPin = explicitPin,
            personalKeySaved = personalKeySnapshot,
            extraLivePeer = extraLivePeer,
            preferredHost = preferredHost,
            extraDirectCandidates = extraDirectCandidates.toList(),
            cloudPunchPinOpt = cloudPunchPinOpt,
            clientName = clientName,
            preferredCodec = codecSnapshot,
            profile = profileSnapshot,
            globalSignalingServer = globalSignalingSnapshot,
            relayServer = relayServerSnapshot,
            cloudSignalingEnabled = cloudEnabledSnapshot,
            cloudSignalingUrl = cloudUrlSnapshot,
            phoneCertSha256 = phoneCertSnapshot,
        )
        val reconnectFactory: suspend () -> Result<ActiveClientSession> = {
            reconnectFriendOrManualSession(
                appContext = appContext,
                spec = reconnectSpec,
                onDiscoverLocalIps = onDiscoverLocalIps,
            )
        }
        val deliverConnected: (ActiveClientSession) -> Unit = { connectedSession ->
            if (companionBackgroundMode) {
                if (manualCompanionDisconnected ||
                    (companionConnectingGen > 0L && !CompanionSessionManager.isGenerationCurrent(companionConnectingGen))
                ) {
                    activeConnectJob?.cancel()
                    scope.launch(NonCancellable + Dispatchers.IO) {
                        connectedSession.closeSession()
                    }
                } else {
                    val resolvedHostId = companionTargetId.ifBlank {
                        val certFp = runCatching { connectedSession.welcome.peerCertSha256 }.getOrNull()
                            ?: targetCertPin
                        certFp?.trim()?.takeIf { it.length == 64 }?.let { fp ->
                            runCatching { deriveVeloxId(fp) }.getOrNull()
                        }.orEmpty()
                    }
                    val matchedFriendName = resolvedHostId.takeIf { it.isNotBlank() }?.let { id ->
                        friends.firstOrNull { it.veloxId.equals(id, ignoreCase = true) }
                            ?.name
                            ?.trim()
                            ?.takeIf { it.isNotEmpty() && !isRawIpLiteralString(it) }
                    }
                    val sessionHostLabel = connectedSession.hostLabel.trim().takeIf {
                        it.isNotEmpty() && !isRawIpLiteralString(it)
                    }
                    val resolvedHostName = companionTargetName.trim()
                        .takeIf {
                            it.isNotEmpty() &&
                                !isRawIpLiteralString(it) &&
                                !it.equals("PC", ignoreCase = true)
                        }
                        ?: matchedFriendName
                        ?: sessionHostLabel
                        ?: companionTargetName.trim().ifEmpty { connectedSession.hostLabel.trim().ifEmpty { "PC" } }
                    val attached = CompanionSessionManager.attachConnectedSession(
                        context = appContext,
                        hostVeloxId = resolvedHostId,
                        hostName = resolvedHostName,
                        session = connectedSession,
                        reconnectFactory = reconnectFactory,
                        expectedGeneration = companionConnectingGen,
                    )
                    if (attached) {
                        if (resolvedHostId.isNotBlank()) {
                            companionAutoHostId = resolvedHostId
                            scope.launch(Dispatchers.IO) {
                                VeloxPrefs.setCompanionAutoHostId(appContext, resolvedHostId)
                            }
                        }
                        homeNotice = trf("✓ Telefono collegato a %s in background (0%% video)", resolvedHostName)
                        onCompanionSessionAttached(connectedSession)
                    }
                }
            } else {
                if (initialRemoteMode != FfiAetherRemoteInputMode.FULL_STREAM) {
                    connectedSession.setRemoteInputMode(initialRemoteMode)
                }
                onRegisterReconnectFactory?.invoke(reconnectFactory)
                onSessionConnected(connectedSession)
            }
        }

        activeConnectJob?.cancel()
        var launchedJobRef: Job? = null
        val launchedJob = scope.launch {
            val pendingSession = AtomicReference<ActiveClientSession?>(null)
            var triggerFallbackAccessCode: String? = null
            var triggerInvalidPairingFallback = false

            fun handleTerminalFailure(res: EndpointAttemptResult.TerminalFailure) {
                if (onInvalidPairingFallback != null && isRevokedOrInvalidPairingError(res.rawMessage)) {
                    triggerInvalidPairingFallback = true
                } else {
                    connectError = res.message
                }
            }

            suspend fun attemptRelayFallback(
                relayCertSha: String?,
                relayCode: String?,
                relayHostLabel: String?,
            ): EndpointAttemptResult {
                if (relayServerSnapshot.isBlank()) return EndpointAttemptResult.Skipped
                val tokenSeed = relayCertSha?.trim()?.lowercase(Locale.US)
                    ?.takeIf { it.length == 64 }
                    ?: relayCode?.trim()?.takeIf { it.isNotEmpty() }
                    ?: return EndpointAttemptResult.Skipped
                val tokenHex = ActiveClientSession.deriveRelayTokenHexSafe(tokenSeed)
                    ?: return EndpointAttemptResult.Skipped
                return withContext(Dispatchers.IO) {
                    try {
                        val connected = ActiveClientSession.connectViaRelay(
                            relayAddr = relayServerSnapshot,
                            sessionTokenHex = tokenHex,
                            certSha256 = relayCertSha,
                            pairingCode = relayCode,
                            clientName = clientName,
                            preferredCodec = codecSnapshot,
                            profile = profileSnapshot,
                            hostLabel = relayHostLabel,
                            context = context,
                        )
                        pendingSession.set(connected)
                        if (!isActive) throw CancellationException("Cancelled")
                        EndpointAttemptResult.Connected(connected, "")
                    } catch (e: CancellationException) {
                        val leaked = pendingSession.getAndSet(null)
                        if (leaked != null) {
                            withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                        }
                        throw e
                    } catch (e: FfiException) {
                        val raw = VeloxBridge.formatFfiError(e)
                        if (isTerminalAuthOrRejectionError(raw)) {
                            EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw), raw)
                        } else {
                            EndpointAttemptResult.NetworkFailure(raw)
                        }
                    } catch (e: LinkageError) {
                        EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                    } catch (e: RuntimeException) {
                        val raw = VeloxBridge.formatFfiError(e)
                        if (isTerminalAuthOrRejectionError(raw)) {
                            EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw), raw)
                        } else {
                            EndpointAttemptResult.NetworkFailure(raw)
                        }
                    }
                }
            }

            suspend fun attemptEndpoint(
                host: String,
                port: Int,
                code: String?,
                triedEndpoints: MutableSet<String>,
            ): EndpointAttemptResult {
                val key = "${host.lowercase(Locale.US)}:$port"
                if (!triedEndpoints.add(key)) return EndpointAttemptResult.Skipped
                return withContext(Dispatchers.IO) {
                    try {
                        val connected = ActiveClientSession.connect(
                            host = host,
                            port = port,
                            certSha256 = targetCertPin,
                            pairingCode = code,
                            clientName = clientName,
                            preferredCodec = codecSnapshot,
                            profile = profileSnapshot,
                            context = context,
                        )
                        pendingSession.set(connected)
                        if (!isActive) throw CancellationException("Cancelled")
                        VeloxPrefs.saveLastHost(
                            context = context,
                            endpoint = SavedHostEndpoint(
                                host = host,
                                port = port,
                                certSha256 = targetCertPin ?: connected.welcome.peerCertSha256,
                                codecName = codecSnapshot.name,
                                profileName = profileSnapshot.name,
                            ),
                        )
                        VeloxPrefs.upsertConnectedPeer(
                            context = context,
                            host = host,
                            port = port,
                        )
                        EndpointAttemptResult.Connected(connected, host)
                    } catch (e: CancellationException) {
                        val leaked = pendingSession.getAndSet(null)
                        if (leaked != null) {
                            withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                        }
                        throw e
                    } catch (e: FfiException) {
                        val raw = VeloxBridge.formatFfiError(e)
                        if (isTerminalAuthOrRejectionError(raw)) {
                            EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw), raw)
                        } else {
                            EndpointAttemptResult.NetworkFailure(raw)
                        }
                    } catch (e: LinkageError) {
                        EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                    } catch (e: RuntimeException) {
                        val raw = VeloxBridge.formatFfiError(e)
                        if (isTerminalAuthOrRejectionError(raw)) {
                            EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw), raw)
                        } else {
                            EndpointAttemptResult.NetworkFailure(raw)
                        }
                    }
                }
            }

            try {
                if (activeFriend != null) {
                    val friendCode = explicitPin.trim()
                        .takeIf { it.isNotEmpty() && !it.startsWith(PAIRING_URI_SCHEME, ignoreCase = true) }
                        ?: activeFriend.friendSecret
                    val triedEndpoints = HashSet<String>()
                    var lastNetworkError: String? = null
                    var symmetricNatDetected = false

                    // 0. If we JUST completed pairing/QR on a specific reachable IP (e.g. Tailscale on 4G),
                    // try that proven-reachable IP immediately before trying stored LAN IPs.
                    val provenEp = preferredHost?.let { parseEndpointHostPort(it, activeFriend.port) }
                    if (provenEp != null) {
                        when (val res = attemptEndpoint(provenEp.first, provenEp.second, friendCode, triedEndpoints)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                lastSavedHostIp = res.connectedHost
                                deliverConnected(res.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                handleTerminalFailure(res)
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> lastNetworkError = res.rawMessage
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }

                    // 0b. Explicit ordered candidates (e.g. extended velox://pair: LAN -> Tailscale -> pub -> host)
                    for ((candHost, candPort) in extraDirectCandidates) {
                        when (val res = attemptEndpoint(candHost, candPort, friendCode, triedEndpoints)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                lastSavedHostIp = res.connectedHost
                                deliverConnected(res.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                handleTerminalFailure(res)
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> lastNetworkError = res.rawMessage
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }

                    // 1. Freshly discovered live LAN IP (handles DHCP IP changes transparently)
                    val liveLanCandidates = listOfNotNull(
                        extraLivePeer?.lanIp?.takeUnless { isTailscaleCgnatIp(it) },
                        extraLivePeer?.ip?.takeUnless { isTailscaleCgnatIp(it) },
                        activeFriend.lanIp,
                    )
                    for (lanRaw in liveLanCandidates) {
                        val lanEp = parseEndpointHostPort(lanRaw, extraLivePeer?.port ?: activeFriend.port)
                            ?: continue
                        when (val res = attemptEndpoint(lanEp.first, lanEp.second, friendCode, triedEndpoints)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                lastSavedHostIp = res.connectedHost
                                deliverConnected(res.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                handleTerminalFailure(res)
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> lastNetworkError = res.rawMessage
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }

                    // 2. Tailscale direct path (preferred before public IP / NAT punch)
                    val tsCandidates = listOfNotNull(
                        extraLivePeer?.ip?.takeIf { isTailscaleCgnatIp(it) },
                        extraLivePeer?.lanIp?.takeIf { isTailscaleCgnatIp(it) },
                        activeFriend.tailscaleIp,
                    )
                    for (tsRaw in tsCandidates) {
                        val tsEp = parseEndpointHostPort(tsRaw, extraLivePeer?.port ?: activeFriend.port)
                            ?: continue
                        when (val res = attemptEndpoint(tsEp.first, tsEp.second, friendCode, triedEndpoints)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                lastSavedHostIp = res.connectedHost
                                deliverConnected(res.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                handleTerminalFailure(res)
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> lastNetworkError = res.rawMessage
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }

                    // 3. P2P Signaling + UDP hole-punching
                    val effectiveSignaling = activeFriend.signalingServer?.takeIf { it.isNotBlank() }
                        ?: globalSignalingSnapshot.takeIf { it.isNotBlank() }
                    if (effectiveSignaling != null) {
                        val signalingResult = withContext(Dispatchers.IO) {
                            try {
                                val selfId = phoneCertSnapshot?.let { cert ->
                                    try {
                                        deriveVeloxId(cert)
                                    } catch (_: LinkageError) {
                                        null
                                    } catch (_: RuntimeException) {
                                        null
                                    }
                                } ?: VeloxPrefs.getOrCreateClientPeerId(context)
                                val target = negotiatedProfileTarget(profileSnapshot)
                                val connected = ActiveClientSession.connectViaSignaling(
                                    signalingAddr = effectiveSignaling,
                                    selfId = selfId,
                                    targetPeerId = activeFriend.veloxId,
                                    expectedCertSha256 = targetCertPin,
                                    pairingCode = friendCode,
                                    clientName = clientName,
                                    preferredCodec = codecSnapshot,
                                    profile = profileSnapshot,
                                    maxWidth = target.maxWidth,
                                    maxHeight = target.maxHeight,
                                    maxFps = target.maxFps,
                                    context = context,
                                )
                                pendingSession.set(connected)
                                if (!isActive) throw CancellationException("Cancelled")
                                EndpointAttemptResult.Connected(connected, "")
                            } catch (e: CancellationException) {
                                val leaked = pendingSession.getAndSet(null)
                                if (leaked != null) {
                                    withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                                }
                                throw e
                            } catch (e: FfiException) {
                                val raw = VeloxBridge.formatFfiError(e)
                                if (isTerminalAuthOrRejectionError(raw)) {
                                    EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw), raw)
                                } else {
                                    EndpointAttemptResult.NetworkFailure(raw)
                                }
                            } catch (e: LinkageError) {
                                EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                            } catch (e: RuntimeException) {
                                val raw = VeloxBridge.formatFfiError(e)
                                if (isTerminalAuthOrRejectionError(raw)) {
                                    EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw), raw)
                                } else {
                                    EndpointAttemptResult.NetworkFailure(raw)
                                }
                            }
                        }
                        when (signalingResult) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                deliverConnected(signalingResult.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                handleTerminalFailure(signalingResult)
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> lastNetworkError = signalingResult.rawMessage
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }

                    // 4. Direct public IP endpoint
                    val pubEp = activeFriend.publicEndpoint?.let { parseEndpointHostPort(it, activeFriend.port) }
                    if (pubEp != null) {
                        when (val res = attemptEndpoint(pubEp.first, pubEp.second, friendCode, triedEndpoints)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                lastSavedHostIp = res.connectedHost
                                deliverConnected(res.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                handleTerminalFailure(res)
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> lastNetworkError = res.rawMessage
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }

                    // 5. Global Cloud Signaling STUN Hole-Punching P2P (works across separate NATs worldwide)
                    if (cloudEnabledSnapshot &&
                        activeFriend.veloxId.isNotBlank() &&
                        friendCode.isNotBlank()
                    ) {
                        val cloudPunchResult = withContext(Dispatchers.IO) {
                            val appCtx = context.applicationContext ?: context
                            val identity = ensureCloudRegistered(
                                appCtx,
                                cloudUrlSnapshot,
                                accepting = VeloxScreenHostService.isRunning.value,
                            ) ?: return@withContext EndpointAttemptResult.Skipped
                            val localIps = onDiscoverLocalIps()
                            val myLanIp = localIps.firstOrNull { isPrivateLanIp(it) }
                            val myTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }
                            val resolvedPunchPin = cloudPunchPinOpt?.trim()?.takeIf { it.isNotEmpty() }
                                ?.let { parseAccessCodeSafe(it) ?: it }
                            val punchSharedSecret = resolvedPunchPin ?: friendCode
                            val punchSocket = try {
                                VeloxPunchSocketHandle()
                            } catch (e: FfiException) {
                                return@withContext EndpointAttemptResult.NetworkFailure(
                                    VeloxBridge.formatFfiError(e),
                                )
                            } catch (_: LinkageError) {
                                return@withContext EndpointAttemptResult.Skipped
                            } catch (e: RuntimeException) {
                                return@withContext EndpointAttemptResult.NetworkFailure(
                                    VeloxBridge.formatFfiError(e),
                                )
                            }
                            val isSymNat = runCatching { punchSocket.natIsSymmetric() }.getOrDefault(false)
                            try {
                                val hostPubAddr = CloudSignalingClient.performClientCloudPunch(
                                    baseUrl = identity.baseUrl,
                                    fromId = identity.veloxId,
                                    ownerToken = identity.ownerToken,
                                    targetId = activeFriend.veloxId,
                                    sharedSecret = punchSharedSecret,
                                    punchSocket = punchSocket,
                                    pinOpt = resolvedPunchPin,
                                    lanIp = myLanIp,
                                    tailscaleIp = myTsIp,
                                ) ?: return@withContext EndpointAttemptResult.NetworkFailure(
                                    tr("Host non raggiungibile tramite Cloud P2P."),
                                    isSymmetricNat = isSymNat,
                                )
                                val punchedEp = parseEndpointHostPort(hostPubAddr, activeFriend.port)
                                    ?: return@withContext EndpointAttemptResult.NetworkFailure(
                                        tr("Indirizzo P2P remoto non valido."),
                                        isSymmetricNat = isSymNat,
                                    )
                                val connected = ActiveClientSession.connectWithPunchSocket(
                                    punchSocket = punchSocket,
                                    host = punchedEp.first,
                                    port = punchedEp.second,
                                    certSha256 = targetCertPin,
                                    pairingCode = friendCode,
                                    clientName = clientName,
                                    preferredCodec = codecSnapshot,
                                    profile = profileSnapshot,
                                    context = context,
                                )
                                pendingSession.set(connected)
                                if (!isActive) throw CancellationException("Cancelled")
                                EndpointAttemptResult.Connected(connected, punchedEp.first)
                            } catch (e: CancellationException) {
                                val leaked = pendingSession.getAndSet(null)
                                if (leaked != null) {
                                    withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                                }
                                throw e
                            } catch (e: FfiException) {
                                val raw = VeloxBridge.formatFfiError(e)
                                if (isTerminalAuthOrRejectionError(raw)) {
                                    EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw), raw)
                                } else {
                                    EndpointAttemptResult.NetworkFailure(raw, isSymmetricNat = isSymNat)
                                }
                            } catch (e: LinkageError) {
                                EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                            } catch (e: RuntimeException) {
                                val raw = VeloxBridge.formatFfiError(e)
                                if (isTerminalAuthOrRejectionError(raw)) {
                                    EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw), raw)
                                } else {
                                    EndpointAttemptResult.NetworkFailure(raw, isSymmetricNat = isSymNat)
                                }
                            } finally {
                                try {
                                    punchSocket.close()
                                } catch (_: RuntimeException) {
                                    // Best-effort native handle release.
                                }
                            }
                        }
                        when (cloudPunchResult) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                deliverConnected(cloudPunchResult.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                handleTerminalFailure(cloudPunchResult)
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> {
                                lastNetworkError = cloudPunchResult.rawMessage
                                if (cloudPunchResult.isSymmetricNat) {
                                    symmetricNatDetected = true
                                }
                            }
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }

                    // 6. Optional E2E UDP Relay fallback (`RLY1`) when direct & NAT punch both fail
                    if (relayServerSnapshot.isNotBlank()) {
                        when (val relayRes = attemptRelayFallback(targetCertPin, friendCode, activeFriend.name)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                deliverConnected(relayRes.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                handleTerminalFailure(relayRes)
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> lastNetworkError = relayRes.rawMessage
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }

                    val fallbackCode = fallbackAccessCodeOnNetworkFailure?.trim()?.takeIf { it.isNotEmpty() }
                    if (fallbackCode != null && cloudEnabledSnapshot && onFallbackAccessCode != null) {
                        triggerFallbackAccessCode = fallbackCode
                    } else if (symmetricNatDetected && relayServerSnapshot.isBlank()) {
                        connectError = tr("NAT simmetrico rilevato (4G/5G CGNAT): la connessione diretta è bloccata dall'operatore. Attiva Tailscale o imposta un Server Relay UDP nelle Impostazioni.")
                    } else {
                        connectError = lastNetworkError?.let { friendlyConnectError(it) }
                            ?: trf("%s non è raggiungibile al momento.", activeFriend.name)
                    }
                } else {
                    val directList = if (extraDirectCandidates.isNotEmpty()) {
                        extraDirectCandidates
                    } else {
                        listOfNotNull(manualEndpoint)
                    }
                    if (directList.isEmpty()) return@launch
                    val targetCode = explicitPin.trim()
                        .takeIf { it.isNotEmpty() && !it.startsWith(PAIRING_URI_SCHEME, ignoreCase = true) }
                        ?: personalKeySaved
                    val triedEndpoints = HashSet<String>()
                    var lastNetworkError: String? = null
                    for ((targetHost, targetPort) in directList) {
                        when (val res = attemptEndpoint(targetHost, targetPort, targetCode, triedEndpoints)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                lastSavedHostIp = res.connectedHost
                                deliverConnected(res.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                connectError = res.message
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> {
                                lastNetworkError = res.rawMessage
                            }

                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }
                    if (relayServerSnapshot.isNotBlank()) {
                        when (val relayRes = attemptRelayFallback(targetCertPin, targetCode, directList.firstOrNull()?.first)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                deliverConnected(relayRes.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                connectError = relayRes.message
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> {
                                lastNetworkError = relayRes.rawMessage
                            }

                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }
                    val fallbackCode = fallbackAccessCodeOnNetworkFailure?.trim()?.takeIf { it.isNotEmpty() }
                    if (fallbackCode != null && cloudEnabledSnapshot && onFallbackAccessCode != null) {
                        triggerFallbackAccessCode = fallbackCode
                    } else {
                        connectError = lastNetworkError?.let { friendlyConnectError(it) }
                            ?: tr("Dispositivo non raggiungibile al momento.")
                    }
                }
            } catch (e: CancellationException) {
                val leaked = pendingSession.getAndSet(null)
                if (leaked != null) {
                    withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                }
                throw e
            } finally {
                if (activeConnectJob === launchedJobRef) {
                    activeConnectJob = null
                }
                CompanionSessionManager.clearConnectingIfGeneration(companionConnectingGen)
                isConnecting = false
                connectingDeviceKey = null
            }
            val fallbackToRun = triggerFallbackAccessCode
            if (triggerInvalidPairingFallback && onInvalidPairingFallback != null) {
                onInvalidPairingFallback()
            } else if (fallbackToRun != null && onFallbackAccessCode != null) {
                onFallbackAccessCode(fallbackToRun)
            }
        }
        launchedJobRef = launchedJob
        if (launchedJob.isActive) {
            activeConnectJob = launchedJob
        }
    }

    /**
     * Unified 1-tap pairing & instant connect flow used by BOTH:
     * - Tapping "Connetti" on an unsaved PC found in the network
     * - Scanning a `velox://qr?...` QR code (with pinned `expectedCertSha256`)
     */
    fun startZeroFrictionPairAndConnect(
        targetDisplayName: String,
        endpoints: List<Pair<String, Int>>,
        expectedCertSha256: String?,
        fallbackLanIp: String?,
        fallbackTailscaleIp: String?,
        fallbackUserTag: String?,
        fallbackMacAddress: String? = null,
        targetVeloxId: String? = null,
        initialRemoteMode: FfiAetherRemoteInputMode = FfiAetherRemoteInputMode.FULL_STREAM,
        companionBackgroundMode: Boolean = false,
    ) {
        if (diagState !is DiagnosticsState.Ready || isConnecting || pendingPairing != null) return
        val distinctEndpoints = endpoints
            .mapNotNull { (h, p) ->
                val cleanHost = h.trim()
                val cleanPort = p.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
                if (cleanHost.isEmpty()) null else cleanHost to cleanPort
            }
            .distinctBy { "${it.first.lowercase(Locale.US)}:${it.second}" }
        if (distinctEndpoints.isEmpty()) {
            connectError = trf("Nessun indirizzo raggiungibile per %s.", targetDisplayName)
            return
        }

        pairingJob?.cancel()
        connectError = null
        val cleanTargetName = VeloxPrefs.sanitizeDisplayText(targetDisplayName, 64) ?: "PC"
        val phonePort = phoneHostState.localPort.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
        val globalSignalingSnapshot = signalingServerSaved

        pairingJob = scope.launch {
            try {
                val appCtx = context.applicationContext ?: context
                val senderCert = withContext(Dispatchers.IO) {
                    effectivePhoneCert?.trim()?.takeIf { it.length == 64 }
                        ?: VeloxPrefs.getPhoneHostCertSha256(appCtx)
                        ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx)
                }
                if (senderCert == null) {
                    connectError = tr("Identità del dispositivo non ancora pronta. Riprova tra un attimo.")
                    return@launch
                }
                val requesterName = withContext(Dispatchers.IO) { VeloxPrefs.getDeviceName(appCtx) }
                deviceName = requesterName
                val senderTag = localUserTag ?: withContext(Dispatchers.IO) {
                    VeloxPrefs.getOrCreateUserTag(appCtx, senderCert, requesterName)
                }.also { localUserTag = it }

                val senderVeloxId = withContext(Dispatchers.Default) { deriveVeloxId(senderCert) }
                val localIps = withContext(Dispatchers.IO) { onDiscoverLocalIps() }
                val resolvedTargetVeloxId = targetVeloxId?.trim()?.takeIf { it.isNotEmpty() }
                    ?: expectedCertSha256?.trim()?.takeIf { it.length == 64 }?.let { cert ->
                        try {
                            deriveVeloxId(cert).trim().uppercase(Locale.US)
                        } catch (_: LinkageError) {
                            null
                        } catch (_: RuntimeException) {
                            null
                        }
                    }
                val candidateIps = buildList {
                    distinctEndpoints.forEach { add(it.first) }
                    fallbackLanIp?.trim()?.takeIf { it.isNotEmpty() }?.let(::add)
                    fallbackTailscaleIp?.trim()?.takeIf { it.isNotEmpty() }?.let(::add)
                }
                if (VeloxPrefs.isSelfDeviceIdentity(
                        veloxId = resolvedTargetVeloxId,
                        certSha256 = expectedCertSha256,
                        userTag = fallbackUserTag,
                        candidateIps = candidateIps,
                        selfVeloxId = senderVeloxId,
                        selfCertSha256 = senderCert,
                        selfUserTag = senderTag,
                        selfIps = localIps.toSet(),
                    )
                ) {
                    connectError = tr("Non puoi collegarti a questo stesso dispositivo.")
                    return@launch
                }

                val secCode = withContext(Dispatchers.Default) {
                    try {
                        deriveSecurityCodeFfi(senderCert)
                    } catch (_: LinkageError) {
                        ""
                    } catch (_: RuntimeException) {
                        ""
                    }
                }
                val senderTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }
                val senderLanIp = localIps.firstOrNull { isPrivateLanIp(it) }
                val proposedSecret = withContext(Dispatchers.IO) { generateFriendSecretFfi() }

                pendingPairing = PendingPairingUi(
                    targetName = cleanTargetName,
                    securityCode = secCode,
                )

                var outcome: FfiFriendRequestOutcome? = null
                var connectedIp: String? = null
                for ((host, port) in distinctEndpoints) {
                    val res = withContext(Dispatchers.IO) {
                        sendFriendRequestFfi(
                            host = host,
                            port = port.toUShort(),
                            expectedCertSha256 = expectedCertSha256,
                            fromTag = senderTag,
                            fromVeloxId = senderVeloxId,
                            fromName = requesterName,
                            fromOs = "android",
                            fromPort = phonePort.toUShort(),
                            fromLanIp = senderLanIp,
                            fromTailscaleIp = senderTsIp,
                            fromCertSha256 = senderCert,
                            proposedSecret = proposedSecret,
                        )
                    }
                    outcome = res
                    if (res.accepted) {
                        connectedIp = host
                        break
                    }
                    if (isDeliberateFriendRejection(res.error) || isCertificatePinMismatch(res.error)) {
                        break
                    }
                }

                val finalOutcome = outcome
                val returnedFriend = finalOutcome?.friend
                if (finalOutcome != null && finalOutcome.accepted && returnedFriend != null) {
                    val base = returnedFriend.toSavedFriend()
                    val effectiveName = base.name.takeIf { it.isNotBlank() && !isRawIpv4String(it) }
                        ?: cleanTargetName
                    val resolvedLan = base.lanIp
                        ?: connectedIp?.takeIf { isPrivateLanIp(it) }
                        ?: fallbackLanIp?.takeIf { isPrivateLanIp(it) }
                    val resolvedTs = base.tailscaleIp
                        ?: connectedIp?.takeIf { isTailscaleCgnatIp(it) }
                        ?: fallbackTailscaleIp?.takeIf { isTailscaleCgnatIp(it) }
                    val resolvedMac = VeloxPrefs.normalizeMacAddress(base.macAddress)
                        ?: VeloxPrefs.normalizeMacAddress(fallbackMacAddress)
                        ?: peers.firstOrNull { peer ->
                            peerMatchesFriend(peer, base) &&
                                VeloxPrefs.normalizeMacAddress(peer.macAddress) != null
                        }?.macAddress?.let { VeloxPrefs.normalizeMacAddress(it) }
                    val enrichedFriend = base.copy(
                        name = effectiveName,
                        userTag = base.userTag ?: fallbackUserTag,
                        lanIp = resolvedLan,
                        tailscaleIp = resolvedTs,
                        signalingServer = base.signalingServer
                            ?: globalSignalingSnapshot.takeIf { it.isNotBlank() },
                        macAddress = resolvedMac,
                    )
                    val updatedList = withContext(Dispatchers.IO) {
                        val existingInboundAccess = VeloxPrefs.getInboundFriendSecrets(appCtx)
                            .firstOrNull { it.veloxId.equals(enrichedFriend.veloxId, ignoreCase = true) }
                            ?.access
                            ?: "ask_approval"
                        val inboundGrant = InboundFriendSecret(
                            veloxId = enrichedFriend.veloxId,
                            userTag = enrichedFriend.userTag,
                            name = enrichedFriend.name,
                            secret = proposedSecret,
                            access = existingInboundAccess,
                        )
                        val saved = VeloxPrefs.saveFriend(appCtx, enrichedFriend)
                        VeloxPrefs.saveInboundFriendSecret(appCtx, inboundGrant)
                        VeloxScreenHostService.syncInboundFriendGrants(appCtx)
                        saved
                    }
                    friends = updatedList
                    val persisted = updatedList.firstOrNull {
                        it.veloxId.equals(enrichedFriend.veloxId, ignoreCase = true)
                    } ?: enrichedFriend

                    pendingPairing = null
                    homeNotice = trf("✓ %s salvato nei tuoi dispositivi", persisted.name)
                    launchConnection(
                        activeFriend = persisted,
                        manualEndpoint = null,
                        targetCertPin = persisted.certSha256,
                        explicitPin = persisted.friendSecret,
                        deviceKey = "friend:${persisted.veloxId}",
                        preferredHost = connectedIp,
                        initialRemoteMode = initialRemoteMode,
                        companionBackgroundMode = companionBackgroundMode,
                    )
                } else {
                    pendingPairing = null
                    connectError = friendlyFriendRequestError(finalOutcome?.error, cleanTargetName)
                }
            } catch (e: CancellationException) {
                pendingPairing = null
                throw e
            } catch (e: FfiException) {
                pendingPairing = null
                connectError = VeloxBridge.formatFfiError(e)
            } catch (e: LinkageError) {
                pendingPairing = null
                connectError = VeloxBridge.formatFfiError(e)
            } catch (e: RuntimeException) {
                pendingPairing = null
                connectError = VeloxBridge.formatFfiError(e)
            }
        }
    }

    fun connectWithAccessCode(
        rawCode: String,
        expectedCertSha256: String? = null,
        companionBackgroundMode: Boolean = false,
    ) {
        val normalized = parseAccessCodeSafe(rawCode) ?: run {
            connectError = tr("Codice di accesso non valido (usa 8 caratteri, es. ABCD-1234).")
            return
        }
        if (diagState !is DiagnosticsState.Ready || isConnecting || pendingPairing != null) return

        isConnecting = true
        connectingDeviceKey = "code:$normalized"
        connectError = null

        val companionConnectingGen = if (companionBackgroundMode) {
            manualCompanionDisconnected = false
            CompanionSessionManager.setConnecting("", normalized)
        } else {
            -1L
        }
        var resolvedCompanionVeloxId = ""
        var resolvedCompanionHostName = ""

        val clientName = deviceName.ifBlank { fallbackDeviceModelName() }
        val codecSnapshot = selectedCodec
        val profileSnapshot = selectedProfile
        val relayServerSnapshot = relayServerSaved
        val cloudUrlSnapshot = cloudSignalingUrl
        val cloudEnabledSnapshot = cloudSignalingEnabled
        val appContext = context.applicationContext ?: context
        val accessCodeSpec = AccessCodeReconnectSpec(
            normalizedCode = normalized,
            expectedCertSha256 = expectedCertSha256,
            clientName = clientName,
            preferredCodec = codecSnapshot,
            profile = profileSnapshot,
            relayServer = relayServerSnapshot,
            cloudSignalingUrl = cloudUrlSnapshot,
        )
        val accessCodeReconnectFactory: suspend () -> Result<ActiveClientSession> = {
            reconnectAccessCodeSession(
                appContext = appContext,
                spec = accessCodeSpec,
                onDiscoverLocalIps = onDiscoverLocalIps,
            )
        }
        val deliverAccessCodeConnected: (ActiveClientSession) -> Unit = { connectedSession ->
            if (companionBackgroundMode) {
                if (manualCompanionDisconnected ||
                    (companionConnectingGen > 0L && !CompanionSessionManager.isGenerationCurrent(companionConnectingGen))
                ) {
                    activeConnectJob?.cancel()
                    scope.launch(NonCancellable + Dispatchers.IO) {
                        connectedSession.closeSession()
                    }
                } else {
                    val hostId = resolvedCompanionVeloxId.ifBlank {
                        val certFp = runCatching { connectedSession.welcome.peerCertSha256 }.getOrNull()
                            ?: expectedCertSha256
                        certFp?.trim()?.takeIf { it.length == 64 }?.let { fp ->
                            runCatching { deriveVeloxId(fp) }.getOrNull()
                        }.orEmpty()
                    }
                    val matchedFriendName = hostId.takeIf { it.isNotBlank() }?.let { id ->
                        friends.firstOrNull { it.veloxId.equals(id, ignoreCase = true) }
                            ?.name
                            ?.trim()
                            ?.takeIf { it.isNotEmpty() && !isRawIpLiteralString(it) }
                    }
                    val sessionHostLabel = connectedSession.hostLabel.trim().takeIf {
                        it.isNotEmpty() && !isRawIpLiteralString(it)
                    }
                    val hostLabel = resolvedCompanionHostName.trim()
                        .takeIf { it.isNotEmpty() && !isRawIpLiteralString(it) }
                        ?: matchedFriendName
                        ?: sessionHostLabel
                        ?: resolvedCompanionHostName.trim()
                            .ifEmpty { connectedSession.hostLabel.trim().ifEmpty { normalized } }
                    val attached = CompanionSessionManager.attachConnectedSession(
                        context = appContext,
                        hostVeloxId = hostId,
                        hostName = hostLabel,
                        session = connectedSession,
                        reconnectFactory = accessCodeReconnectFactory,
                        expectedGeneration = companionConnectingGen,
                    )
                    if (attached) {
                        if (hostId.isNotBlank()) {
                            companionAutoHostId = hostId
                            scope.launch(Dispatchers.IO) {
                                VeloxPrefs.setCompanionAutoHostId(appContext, hostId)
                            }
                        }
                        homeNotice = trf("✓ Telefono collegato a %s in background (0%% video)", hostLabel)
                        onCompanionSessionAttached(connectedSession)
                    }
                }
            } else {
                onRegisterReconnectFactory?.invoke(accessCodeReconnectFactory)
                onSessionConnected(connectedSession)
            }
        }

        activeConnectJob?.cancel()
        var launchedJobRef: Job? = null
        val launchedJob = scope.launch {
            val pendingSession = AtomicReference<ActiveClientSession?>(null)
            try {
                if (!cloudEnabledSnapshot) {
                    connectError = tr("Attiva 'Directory Globale' in Impostazioni → Avanzate per usare i codici di accesso.")
                    return@launch
                }
                val resolved = CloudSignalingClient.lookupConnectCode(cloudUrlSnapshot, normalized)
                if (resolved == null) {
                    connectError = trf("Codice %s non trovato o scaduto. Controlla il codice sull'altro dispositivo.", normalized)
                    return@launch
                }
                val selfIdentity = resolveSelfDeviceIdentity(
                    appContext = appContext,
                    knownCertSha256 = effectivePhoneCert,
                    knownVeloxId = localVeloxIdUpper,
                    knownUserTag = localUserTag,
                    onDiscoverLocalIps = onDiscoverLocalIps,
                )
                if (VeloxPrefs.isSelfDeviceIdentity(
                        veloxId = resolved.veloxId,
                        certSha256 = resolved.certSha256,
                        userTag = null,
                        candidateIps = listOfNotNull(resolved.lanIp, resolved.tailscaleIp).map { raw ->
                            parseEndpointHostPort(raw, resolved.port)?.first ?: raw
                        },
                        selfVeloxId = selfIdentity.veloxId,
                        selfCertSha256 = selfIdentity.certSha256,
                        selfUserTag = selfIdentity.userTag,
                        selfIps = selfIdentity.localIps,
                    )
                ) {
                    connectError = tr("Non puoi collegarti a questo stesso dispositivo.")
                    return@launch
                }
                resolvedCompanionVeloxId = resolved.veloxId.trim()
                resolvedCompanionHostName = resolved.hostName.trim()
                val pinnedCert = expectedCertSha256?.trim()?.takeIf { it.isNotEmpty() }
                if (pinnedCert != null && !resolved.certSha256.trim().equals(pinnedCert, ignoreCase = true)) {
                    connectError = tr("Il certificato del PC non corrisponde al QR Code scansionato.")
                    return@launch
                }
                resolved.macAddress?.let { resolvedMac ->
                    val updatedList = withContext(Dispatchers.IO) {
                        VeloxPrefs.updateSavedFriendMacAddress(appContext, resolved.veloxId, resolvedMac)
                    }
                    if (updatedList != null) {
                        val currentIds = friends.map { it.veloxId.lowercase(Locale.US) }.toSet()
                        val reconciled = updatedList.filter { it.veloxId.lowercase(Locale.US) in currentIds }
                        if (reconciled != friends) {
                            friends = reconciled
                        }
                    }
                }

                val tried = HashSet<String>()
                var lastNetworkError: String? = null

                // 1. Try direct LAN and Tailscale first for lowest latency
                val directCandidates = listOfNotNull(
                    resolved.lanIp?.trim()?.takeIf { it.isNotEmpty() },
                    resolved.tailscaleIp?.trim()?.takeIf { it.isNotEmpty() },
                )
                for (hostRaw in directCandidates) {
                    val ep = parseEndpointHostPort(hostRaw, resolved.port) ?: continue
                    val key = "${ep.first.lowercase(Locale.US)}:${ep.second}"
                    if (!tried.add(key)) continue
                    val res = withContext(Dispatchers.IO) {
                        try {
                            val connected = ActiveClientSession.connect(
                                host = ep.first,
                                port = ep.second,
                                certSha256 = resolved.certSha256,
                                pairingCode = resolved.pin,
                                clientName = clientName,
                                preferredCodec = codecSnapshot,
                                profile = profileSnapshot,
                                context = context,
                            )
                            pendingSession.set(connected)
                            if (!isActive) throw CancellationException("Cancelled")
                            EndpointAttemptResult.Connected(connected, ep.first)
                        } catch (e: CancellationException) {
                            val leaked = pendingSession.getAndSet(null)
                            if (leaked != null) {
                                withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                            }
                            throw e
                        } catch (e: FfiException) {
                            val raw = VeloxBridge.formatFfiError(e)
                            if (isTerminalAuthOrRejectionError(raw)) {
                                EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                            } else {
                                EndpointAttemptResult.NetworkFailure(raw)
                            }
                        } catch (e: LinkageError) {
                            EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                        } catch (e: RuntimeException) {
                            val raw = VeloxBridge.formatFfiError(e)
                            if (isTerminalAuthOrRejectionError(raw)) {
                                EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                            } else {
                                EndpointAttemptResult.NetworkFailure(raw)
                            }
                        }
                    }
                    when (res) {
                        is EndpointAttemptResult.Connected -> {
                            pendingSession.set(null)
                            searchQuery = ""
                            deliverAccessCodeConnected(res.session)
                            return@launch
                        }

                        is EndpointAttemptResult.TerminalFailure -> {
                            connectError = res.message
                            return@launch
                        }

                        is EndpointAttemptResult.NetworkFailure -> lastNetworkError = res.rawMessage
                        EndpointAttemptResult.Skipped -> Unit
                    }
                }

                // 2. Fallback to Cloud STUN Hole-Punching P2P using VeloxPunchSocketHandle
                val punchResult = withContext(Dispatchers.IO) {
                    val appCtx = context.applicationContext ?: context
                    val identity = ensureCloudRegistered(
                        appCtx,
                        cloudUrlSnapshot,
                        accepting = VeloxScreenHostService.isRunning.value,
                    )
                    val localIps = onDiscoverLocalIps()
                    val myLanIp = localIps.firstOrNull { isPrivateLanIp(it) }
                    val myTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }
                    val punchSocket = try {
                        VeloxPunchSocketHandle()
                    } catch (e: FfiException) {
                        return@withContext EndpointAttemptResult.NetworkFailure(VeloxBridge.formatFfiError(e))
                    } catch (e: LinkageError) {
                        return@withContext EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                    } catch (e: RuntimeException) {
                        return@withContext EndpointAttemptResult.NetworkFailure(VeloxBridge.formatFfiError(e))
                    }
                    val isSymNat = runCatching { punchSocket.natIsSymmetric() }.getOrDefault(false)
                    try {
                        val ackPubAddr = if (identity != null) {
                            CloudSignalingClient.performClientCloudPunch(
                                baseUrl = identity.baseUrl,
                                fromId = identity.veloxId,
                                ownerToken = identity.ownerToken,
                                targetId = resolved.veloxId,
                                sharedSecret = resolved.pin,
                                punchSocket = punchSocket,
                                pinOpt = resolved.pin,
                                lanIp = myLanIp,
                                tailscaleIp = myTsIp,
                            )
                        } else {
                            null
                        }
                        val targetPubAddr = ackPubAddr ?: resolved.pubAddr?.trim()
                            ?.takeIf { CloudSignalingClient.isSafePunchTargetAddr(it) }
                            ?.also {
                            try {
                                punchSocket.sendPunchBurst(it)
                            } catch (_: FfiException) {
                                // Best-effort direct punch burst to advertised STUN endpoint.
                            } catch (_: LinkageError) {
                                // Best-effort direct punch burst to advertised STUN endpoint.
                            } catch (_: RuntimeException) {
                                // Best-effort direct punch burst to advertised STUN endpoint.
                            }
                        } ?: return@withContext EndpointAttemptResult.NetworkFailure(
                            trf("%s non raggiungibile tramite Cloud P2P.", resolved.hostName),
                            isSymmetricNat = isSymNat,
                        )
                        val ep = parseEndpointHostPort(targetPubAddr, resolved.port)
                            ?: return@withContext EndpointAttemptResult.NetworkFailure(
                                tr("Indirizzo P2P non valido."),
                                isSymmetricNat = isSymNat,
                            )
                        val connected = ActiveClientSession.connectWithPunchSocket(
                            punchSocket = punchSocket,
                            host = ep.first,
                            port = ep.second,
                            certSha256 = resolved.certSha256,
                            pairingCode = resolved.pin,
                            clientName = clientName,
                            preferredCodec = codecSnapshot,
                            profile = profileSnapshot,
                            context = context,
                        )
                        pendingSession.set(connected)
                        if (!isActive) throw CancellationException("Cancelled")
                        EndpointAttemptResult.Connected(connected, ep.first)
                    } catch (e: CancellationException) {
                        val leaked = pendingSession.getAndSet(null)
                        if (leaked != null) {
                            withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                        }
                        throw e
                    } catch (e: FfiException) {
                        val raw = VeloxBridge.formatFfiError(e)
                        if (isTerminalAuthOrRejectionError(raw)) {
                            EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                        } else {
                            EndpointAttemptResult.NetworkFailure(raw, isSymmetricNat = isSymNat)
                        }
                    } catch (e: LinkageError) {
                        EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                    } catch (e: RuntimeException) {
                        val raw = VeloxBridge.formatFfiError(e)
                        if (isTerminalAuthOrRejectionError(raw)) {
                            EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                        } else {
                            EndpointAttemptResult.NetworkFailure(raw, isSymmetricNat = isSymNat)
                        }
                    } finally {
                        try {
                            punchSocket.close()
                        } catch (_: RuntimeException) {
                            // Best-effort cleanup.
                        }
                    }
                }

                when (punchResult) {
                    is EndpointAttemptResult.Connected -> {
                        pendingSession.set(null)
                        searchQuery = ""
                        deliverAccessCodeConnected(punchResult.session)
                    }

                    is EndpointAttemptResult.TerminalFailure -> {
                        connectError = punchResult.message
                    }

                    is EndpointAttemptResult.NetworkFailure,
                    EndpointAttemptResult.Skipped -> {
                        val punchFailure = punchResult as? EndpointAttemptResult.NetworkFailure
                        val punchErr = punchFailure?.rawMessage
                        val punchSymNat = punchFailure?.isSymmetricNat == true
                        var fallbackConnected = false
                        var terminalErr: String? = null
                        var relayErr: String? = null
                        if (relayServerSnapshot.isNotBlank()) {
                            val tokenSeed = resolved.certSha256.trim().lowercase(Locale.US)
                                .takeIf { it.length == 64 }
                                ?: resolved.pin
                            val tokenHex = ActiveClientSession.deriveRelayTokenHexSafe(tokenSeed)
                            if (tokenHex != null) {
                                val relayRes = withContext(Dispatchers.IO) {
                                    try {
                                        val connected = ActiveClientSession.connectViaRelay(
                                            relayAddr = relayServerSnapshot,
                                            sessionTokenHex = tokenHex,
                                            certSha256 = resolved.certSha256,
                                            pairingCode = resolved.pin,
                                            clientName = clientName,
                                            preferredCodec = codecSnapshot,
                                            profile = profileSnapshot,
                                            hostLabel = resolved.hostName,
                                            context = context,
                                        )
                                        pendingSession.set(connected)
                                        if (!isActive) throw CancellationException("Cancelled")
                                        EndpointAttemptResult.Connected(connected, "")
                                    } catch (e: CancellationException) {
                                        val leaked = pendingSession.getAndSet(null)
                                        if (leaked != null) {
                                            withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                                        }
                                        throw e
                                    } catch (e: FfiException) {
                                        val raw = VeloxBridge.formatFfiError(e)
                                        if (isTerminalAuthOrRejectionError(raw)) {
                                            EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                                        } else {
                                            EndpointAttemptResult.NetworkFailure(raw)
                                        }
                                    } catch (e: LinkageError) {
                                        EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                                    } catch (e: RuntimeException) {
                                        val raw = VeloxBridge.formatFfiError(e)
                                        if (isTerminalAuthOrRejectionError(raw)) {
                                            EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                                        } else {
                                            EndpointAttemptResult.NetworkFailure(raw)
                                        }
                                    }
                                }
                                when (relayRes) {
                                    is EndpointAttemptResult.Connected -> {
                                        pendingSession.set(null)
                                        searchQuery = ""
                                        fallbackConnected = true
                                        deliverAccessCodeConnected(relayRes.session)
                                    }
                                    is EndpointAttemptResult.TerminalFailure -> terminalErr = relayRes.message
                                    is EndpointAttemptResult.NetworkFailure -> relayErr = relayRes.rawMessage
                                    EndpointAttemptResult.Skipped -> Unit
                                }
                            }
                        }
                        if (!fallbackConnected) {
                            connectError = when {
                                terminalErr != null -> terminalErr
                                punchSymNat && relayServerSnapshot.isBlank() -> tr("NAT simmetrico rilevato (4G/5G CGNAT): la connessione diretta è bloccata dall'operatore. Attiva Tailscale o imposta un Server Relay UDP nelle Impostazioni.")
                                else -> (relayErr ?: punchErr ?: lastNetworkError)?.let { friendlyConnectError(it) }
                                    ?: trf("%s non raggiungibile.", resolved.hostName)
                            }
                        }
                    }
                }
            } catch (e: CancellationException) {
                val leaked = pendingSession.getAndSet(null)
                if (leaked != null) {
                    withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                }
                throw e
            } finally {
                if (activeConnectJob === launchedJobRef) {
                    activeConnectJob = null
                }
                CompanionSessionManager.clearConnectingIfGeneration(companionConnectingGen)
                isConnecting = false
                connectingDeviceKey = null
            }
        }
        launchedJobRef = launchedJob
        if (launchedJob.isActive) {
            activeConnectJob = launchedJob
        }
    }

    fun sendCloudFriendRequestToPeer(peer: CloudPeerSummary) {
        if (diagState !is DiagnosticsState.Ready ||
            isConnecting ||
            pendingPairing != null ||
            addingCloudPeerId != null
        ) {
            return
        }
        connectError = null
        addingCloudPeerId = peer.veloxId
        val phonePort = phoneHostState.localPort.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
        val cloudUrlSnapshot = cloudSignalingUrl

        scope.launch {
            try {
                val appCtx = context.applicationContext ?: context
                val identity = ensureCloudRegistered(
                    appCtx,
                    cloudUrlSnapshot,
                    accepting = VeloxScreenHostService.isRunning.value,
                )
                if (identity == null) {
                    connectError = tr("Identità del dispositivo non ancora pronta. Riprova tra un attimo.")
                    return@launch
                }
                val proposedSecret = withContext(Dispatchers.IO) { generateFriendSecretFfi() }
                val localIps = withContext(Dispatchers.IO) { onDiscoverLocalIps() }
                val myLanIp = localIps.firstOrNull { isPrivateLanIp(it) }
                val myTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }

                when (
                    val res = CloudSignalingClient.sendFriendRequest(
                        baseUrl = identity.baseUrl,
                        fromVeloxId = identity.veloxId,
                        fromCertSha256 = identity.certSha256,
                        ownerToken = identity.ownerToken,
                        targetTag = peer.userTag,
                        targetPeer = peer,
                        proposedSecret = proposedSecret,
                        lanIp = myLanIp,
                        tailscaleIp = myTsIp,
                        pubAddr = null,
                        port = phonePort,
                    )
                ) {
                    is CloudSendFriendRequestResult.Sent -> {
                        withContext(Dispatchers.IO) {
                            VeloxPrefs.savePendingSentRequest(
                                appCtx,
                                res.requestId,
                                res.target.veloxId,
                                proposedSecret,
                            )
                        }
                        homeNotice = trf("Richiesta inviata a %s · Codice %s — apparirà come notifica sul suo Velox", res.target.userTag, res.securityCode)
                        searchQuery = ""
                    }

                    is CloudSendFriendRequestResult.Error -> {
                        connectError = res.message
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: FfiException) {
                connectError = VeloxBridge.formatFfiError(e)
            } catch (e: LinkageError) {
                connectError = VeloxBridge.formatFfiError(e)
            } catch (e: RuntimeException) {
                connectError = VeloxBridge.formatFfiError(e)
            } finally {
                if (addingCloudPeerId == peer.veloxId) {
                    addingCloudPeerId = null
                }
            }
        }
    }

    fun respondToCloudFriendRequest(
        req: PendingCloudFriendRequest,
        accepted: Boolean,
        access: String = "ask_approval",
    ) {
        if (respondingCloudRequestId != null) return
        respondingCloudRequestId = req.requestId
        connectError = null
        val phonePort = phoneHostState.localPort.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
        val cloudUrlSnapshot = cloudSignalingUrl
        val globalSigSnapshot = signalingServerSaved

        scope.launch {
            try {
                val appCtx = context.applicationContext ?: context
                val identity = ensureCloudRegistered(
                    appCtx,
                    cloudUrlSnapshot,
                    accepting = VeloxScreenHostService.isRunning.value,
                )
                if (identity == null) {
                    connectError = tr("Identità del dispositivo non ancora pronta. Riprova tra un attimo.")
                    return@launch
                }

                val grantedSecret = if (accepted) {
                    withContext(Dispatchers.IO) { generateFriendSecretFfi() }
                } else {
                    null
                }
                val localIps = if (accepted) withContext(Dispatchers.IO) { onDiscoverLocalIps() } else emptyList()
                val myLanIp = localIps.firstOrNull { isPrivateLanIp(it) }
                val myTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }

                val sendResult = CloudSignalingClient.sendFriendResponse(
                    baseUrl = identity.baseUrl,
                    hostVeloxId = identity.veloxId,
                    ownerToken = identity.ownerToken,
                    requestId = req.requestId,
                    fromVeloxId = req.fromVeloxId,
                    fromInboxPubkey = req.fromInboxPubkey,
                    accepted = accepted,
                    access = access,
                    grantedSecret = grantedSecret,
                    lanIp = myLanIp,
                    tailscaleIp = myTsIp,
                    pubAddr = null,
                    port = phonePort,
                )
                when (sendResult) {
                    is CloudSendFriendResponseResult.Error -> {
                        connectError = if (accepted) {
                            tr("Impossibile inviare la risposta. Verifica la connessione Internet e riprova.")
                        } else {
                            tr("Impossibile rifiutare la richiesta. Verifica la connessione Internet e riprova.")
                        }
                        return@launch
                    }

                    CloudSendFriendResponseResult.RequestNotFound -> {
                        val remainingReqs = pendingCloudRequests.filterNot {
                            it.requestId.equals(req.requestId, ignoreCase = true)
                        }
                        val persistedReqs = withContext(Dispatchers.IO) {
                            VeloxPrefs.recordHandledCloudFriendRequestId(appCtx, req.requestId)
                            VeloxPrefs.savePendingCloudFriendRequests(appCtx, remainingReqs)
                        }
                        pendingCloudRequests = persistedReqs
                        if (accepted) {
                            connectError = trf("La richiesta di %s è scaduta o già gestita.", req.fromTag)
                        } else {
                            homeNotice = trf("Richiesta di %s rifiutata.", req.fromTag)
                        }
                        return@launch
                    }

                    CloudSendFriendResponseResult.Sent -> Unit
                }

                val remainingReqs = pendingCloudRequests.filterNot {
                    it.requestId.equals(req.requestId, ignoreCase = true)
                }
                val persistedReqs = withContext(Dispatchers.IO) {
                    VeloxPrefs.recordHandledCloudFriendRequestId(appCtx, req.requestId)
                    VeloxPrefs.savePendingCloudFriendRequests(appCtx, remainingReqs)
                }
                pendingCloudRequests = persistedReqs

                if (accepted && grantedSecret != null) {
                    val savedSender = SavedFriend(
                        veloxId = req.fromVeloxId,
                        name = req.fromName,
                        certSha256 = req.fromCertSha256,
                        friendSecret = req.proposedSecret,
                        access = "ask_approval",
                        os = req.fromOs,
                        port = req.fromPort,
                        lanIp = req.fromLanIp,
                        publicEndpoint = req.fromPubAddr,
                        tailscaleIp = req.fromTailscaleIp,
                        signalingServer = globalSigSnapshot.takeIf { it.isNotBlank() },
                        userTag = req.fromTag,
                        inboxPubkey = req.fromInboxPubkey,
                    )
                    val updatedFriends = withContext(Dispatchers.IO) {
                        val saved = VeloxPrefs.upsertSavedFriend(appCtx, savedSender)
                        VeloxPrefs.saveInboundFriendSecret(
                            appCtx,
                            InboundFriendSecret(
                                veloxId = req.fromVeloxId,
                                userTag = req.fromTag,
                                name = req.fromName,
                                secret = grantedSecret,
                                access = access,
                            ),
                        )
                        VeloxScreenHostService.syncInboundFriendGrants(appCtx)
                        saved
                    }
                    friends = updatedFriends
                    homeNotice = trf("✓ %s (%s) aggiunto ai tuoi dispositivi", req.fromName, req.fromTag)
                } else {
                    homeNotice = trf("Richiesta di %s rifiutata.", req.fromTag)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: FfiException) {
                connectError = VeloxBridge.formatFfiError(e)
            } catch (e: LinkageError) {
                connectError = VeloxBridge.formatFfiError(e)
            } catch (e: RuntimeException) {
                connectError = VeloxBridge.formatFfiError(e)
            } finally {
                if (respondingCloudRequestId == req.requestId) {
                    respondingCloudRequestId = null
                }
            }
        }
    }

    fun startTagFriendRequestFromHome(rawTag: String) {
        if (diagState !is DiagnosticsState.Ready || isConnecting || pendingPairing != null || searchingTagInFlight != null) {
            return
        }
        val trimmed = rawTag.trim()
        if (trimmed.isEmpty()) return

        val parsed = try {
            parseUserTagFfi(trimmed)
        } catch (_: LinkageError) {
            null
        } catch (_: RuntimeException) {
            null
        }
        val targetTag = parsed?.normalized ?: VeloxPrefs.sanitizeUserTag(trimmed) ?: return
        if (!localUserTag.isNullOrBlank() && targetTag.equals(localUserTag, ignoreCase = true)) {
            connectError = tr("Non puoi aggiungere te stesso.")
            return
        }

        pairingJob?.cancel()
        connectError = null
        searchingTagInFlight = targetTag
        val phonePort = phoneHostState.localPort.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
        val globalSignalingSnapshot = signalingServerSaved
        val cloudEnabledSnapshot = cloudSignalingEnabled
        val cloudUrlSnapshot = cloudSignalingUrl
        val cachedPeersSnapshot = peers

        pairingJob = scope.launch {
            try {
                val appCtx = context.applicationContext ?: context
                val senderCert = withContext(Dispatchers.IO) {
                    effectivePhoneCert?.trim()?.takeIf { it.length == 64 }
                        ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx)
                }
                if (senderCert == null) {
                    connectError = tr("Identità del dispositivo non ancora pronta. Riprova tra un attimo.")
                    return@launch
                }
                val requesterName = withContext(Dispatchers.IO) { VeloxPrefs.getDeviceName(appCtx) }
                deviceName = requesterName
                val senderTag = localUserTag ?: withContext(Dispatchers.IO) {
                    VeloxPrefs.getOrCreateUserTag(appCtx, senderCert, requesterName)
                }.also { localUserTag = it }
                if (targetTag.equals(senderTag, ignoreCase = true)) {
                    connectError = tr("Non puoi aggiungere te stesso.")
                    return@launch
                }

                val senderVeloxId = withContext(Dispatchers.Default) { deriveVeloxId(senderCert) }
                val localIps = withContext(Dispatchers.IO) { onDiscoverLocalIps() }
                val senderTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }
                val senderLanIp = localIps.firstOrNull { isPrivateLanIp(it) }
                val proposedSecret = withContext(Dispatchers.IO) { generateFriendSecretFfi() }

                // 0. Try Global Cloud Signaling E2E first when enabled (works worldwide, even if peer is offline!)
                if (cloudEnabledSnapshot) {
                    val identity = ensureCloudRegistered(
                        appCtx,
                        cloudUrlSnapshot,
                        accepting = VeloxScreenHostService.isRunning.value,
                    )
                    if (identity != null) {
                        val cloudRes = CloudSignalingClient.sendFriendRequest(
                            baseUrl = identity.baseUrl,
                            fromVeloxId = identity.veloxId,
                            fromCertSha256 = identity.certSha256,
                            ownerToken = identity.ownerToken,
                            targetTag = targetTag,
                            targetPeer = null,
                            proposedSecret = proposedSecret,
                            lanIp = senderLanIp,
                            tailscaleIp = senderTsIp,
                            pubAddr = null,
                            port = phonePort,
                        )
                        when (cloudRes) {
                            is CloudSendFriendRequestResult.Sent -> {
                                withContext(Dispatchers.IO) {
                                    VeloxPrefs.savePendingSentRequest(
                                        appCtx,
                                        cloudRes.requestId,
                                        cloudRes.target.veloxId,
                                        proposedSecret,
                                    )
                                }
                                searchQuery = ""
                                homeNotice = trf("Richiesta inviata a %s · Codice %s — apparirà come notifica sul suo Velox", cloudRes.target.userTag, cloudRes.securityCode)
                                return@launch
                            }

                            is CloudSendFriendRequestResult.Error -> {
                                if (cloudRes.code == "cannot_add_self" || cloudRes.code == "rate_limited") {
                                    connectError = cloudRes.message
                                    return@launch
                                }
                                // Otherwise fall back cleanly to direct LAN / Tailscale / UDP Signaling below.
                            }
                        }
                    }
                }

                val secCode = withContext(Dispatchers.Default) {
                    try {
                        deriveSecurityCodeFfi(senderCert)
                    } catch (_: LinkageError) {
                        ""
                    } catch (_: RuntimeException) {
                        ""
                    }
                }

                suspend fun sendDirect(host: String, port: Int): FfiFriendRequestOutcome =
                    withContext(Dispatchers.IO) {
                        sendFriendRequestFfi(
                            host = host,
                            port = port.takeIf { it in 1..65_535 }?.toUShort() ?: DEFAULT_PORT_INT.toUShort(),
                            expectedCertSha256 = null,
                            fromTag = senderTag,
                            fromVeloxId = senderVeloxId,
                            fromName = requesterName,
                            fromOs = "android",
                            fromPort = phonePort.toUShort(),
                            fromLanIp = senderLanIp,
                            fromTailscaleIp = senderTsIp,
                            fromCertSha256 = senderCert,
                            proposedSecret = proposedSecret,
                        )
                    }

                val hadCachedMatch = cachedPeersSnapshot.any {
                    it.userTag?.equals(targetTag, ignoreCase = true) == true
                }
                var matchedPeer = TailscalePeerDiscovery.findPeerByUserTag(
                    context = appCtx,
                    targetTag = targetTag,
                    cachedPeers = cachedPeersSnapshot,
                )

                var outcome: FfiFriendRequestOutcome? = null

                if (matchedPeer != null) {
                    val targetLabel = matchedPeer.name.takeIf { it.isNotBlank() && !isRawIpv4String(it) } ?: targetTag
                    pendingPairing = PendingPairingUi(
                        targetName = targetLabel,
                        securityCode = secCode,
                    )
                    outcome = sendDirect(matchedPeer.ip, matchedPeer.port)

                    if (!outcome.accepted && !isDeliberateFriendRejection(outcome.error)) {
                        val altLan = matchedPeer.lanIp?.takeIf {
                            it.isNotBlank() && !it.equals(matchedPeer.ip, ignoreCase = true)
                        }
                        if (altLan != null) {
                            outcome = sendDirect(altLan, matchedPeer.port)
                        }
                    }

                    if (!outcome.accepted &&
                        (hadCachedMatch || !matchedPeer.veloxActive) &&
                        !isDeliberateFriendRejection(outcome.error)
                    ) {
                        pendingPairing = null
                        val freshPeer = TailscalePeerDiscovery.findPeerByUserTag(
                            context = appCtx,
                            targetTag = targetTag,
                            cachedPeers = emptyList(),
                            includeSavedCache = false,
                        )
                        if (freshPeer != null && freshPeer.veloxActive) {
                            val previousIp = matchedPeer.ip
                            val previousPort = matchedPeer.port
                            val previousLanIp = matchedPeer.lanIp
                            val retryPrimary = !freshPeer.ip.equals(previousIp, ignoreCase = true) ||
                                freshPeer.port != previousPort
                            val retryAltLan = freshPeer.lanIp
                                ?.takeIf { it.isNotBlank() && !it.equals(freshPeer.ip, ignoreCase = true) }
                                ?.takeUnless { candidate ->
                                    freshPeer.port == previousPort && (
                                        candidate.equals(previousIp, ignoreCase = true) ||
                                            (previousLanIp != null && candidate.equals(previousLanIp, ignoreCase = true))
                                        )
                                }
                            if (retryPrimary || retryAltLan != null) {
                                matchedPeer = freshPeer
                                val freshLabel = freshPeer.name.takeIf { it.isNotBlank() && !isRawIpv4String(it) } ?: targetTag
                                pendingPairing = PendingPairingUi(
                                    targetName = freshLabel,
                                    securityCode = secCode,
                                )
                                if (retryPrimary) {
                                    outcome = sendDirect(freshPeer.ip, freshPeer.port)
                                }
                                if (retryAltLan != null &&
                                    !outcome.accepted &&
                                    !isDeliberateFriendRejection(outcome.error)
                                ) {
                                    outcome = sendDirect(retryAltLan, freshPeer.port)
                                }
                            }
                        } else {
                            // Stale cached entry is not reachable on this network; treat as not found on LAN/Tailscale.
                            outcome = null
                        }
                    }
                }

                if ((outcome == null || (!outcome.accepted && !isDeliberateFriendRejection(outcome.error))) &&
                    globalSignalingSnapshot.isNotBlank()
                ) {
                    pendingPairing = PendingPairingUi(
                        targetName = targetTag,
                        securityCode = secCode,
                    )
                    outcome = withContext(Dispatchers.IO) {
                        sendFriendRequestViaSignalingFfi(
                            signalingServer = globalSignalingSnapshot,
                            targetTag = targetTag,
                            fromTag = senderTag,
                            fromVeloxId = senderVeloxId,
                            fromName = requesterName,
                            fromOs = "android",
                            fromPort = phonePort.toUShort(),
                            fromLanIp = senderLanIp,
                            fromTailscaleIp = senderTsIp,
                            fromCertSha256 = senderCert,
                            proposedSecret = proposedSecret,
                        )
                    }
                }

                pendingPairing = null
                if (outcome == null) {
                    connectError = formatTagNotFoundError(targetTag, globalSignalingSnapshot)
                    return@launch
                }

                val returnedFriend = outcome.friend
                if (outcome.accepted && returnedFriend != null) {
                    val baseFriend = returnedFriend.toSavedFriend()
                    val peerSnapshot = matchedPeer
                    val effectiveName = baseFriend.name.takeIf { it.isNotBlank() && !isRawIpv4String(it) }
                        ?: peerSnapshot?.name?.takeIf { it.isNotBlank() && !isRawIpv4String(it) }
                        ?: targetTag
                    val peerLan = peerSnapshot?.lanIp?.takeIf { isPrivateLanIp(it) }
                        ?: peerSnapshot?.ip?.takeIf { isPrivateLanIp(it) }
                    val peerTs = peerSnapshot?.ip?.takeIf { isTailscaleCgnatIp(it) }
                        ?: peerSnapshot?.lanIp?.takeIf { isTailscaleCgnatIp(it) }
                    val resolvedMac = VeloxPrefs.normalizeMacAddress(baseFriend.macAddress)
                        ?: VeloxPrefs.normalizeMacAddress(peerSnapshot?.macAddress)
                        ?: peers.firstOrNull { peer ->
                            peerMatchesFriend(peer, baseFriend) &&
                                VeloxPrefs.normalizeMacAddress(peer.macAddress) != null
                        }?.macAddress?.let { VeloxPrefs.normalizeMacAddress(it) }
                    val enrichedFriend = baseFriend.copy(
                        name = effectiveName,
                        userTag = baseFriend.userTag ?: targetTag,
                        lanIp = baseFriend.lanIp ?: peerLan,
                        tailscaleIp = baseFriend.tailscaleIp ?: peerTs,
                        signalingServer = baseFriend.signalingServer
                            ?: globalSignalingSnapshot.takeIf { it.isNotBlank() },
                        macAddress = resolvedMac,
                    )
                    val inboundGrant = InboundFriendSecret(
                        veloxId = enrichedFriend.veloxId,
                        userTag = enrichedFriend.userTag ?: targetTag,
                        name = enrichedFriend.name,
                        secret = proposedSecret,
                        access = "ask_approval",
                    )
                    val updatedList = withContext(Dispatchers.IO) {
                        val saved = VeloxPrefs.saveFriend(appCtx, enrichedFriend)
                        VeloxPrefs.saveInboundFriendSecret(appCtx, inboundGrant)
                        VeloxScreenHostService.syncInboundFriendGrants(appCtx)
                        saved
                    }
                    friends = updatedList
                    searchQuery = ""
                    homeNotice = trf("✓ %s aggiunto ai tuoi dispositivi", enrichedFriend.name)
                    refreshPeers(extraSeeds = setOfNotNull(enrichedFriend.tailscaleIp, enrichedFriend.lanIp))
                } else {
                    connectError = friendlyFriendRequestError(outcome.error, targetTag)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: FfiException) {
                connectError = VeloxBridge.formatFfiError(e)
            } catch (e: LinkageError) {
                connectError = VeloxBridge.formatFfiError(e)
            } catch (e: RuntimeException) {
                connectError = VeloxBridge.formatFfiError(e)
            } finally {
                pendingPairing = null
                searchingTagInFlight = null
            }
        }
    }

    fun handlePeerConnectTap(
        peer: DiscoveredPeer,
        initialRemoteMode: FfiAetherRemoteInputMode = FfiAetherRemoteInputMode.FULL_STREAM,
        companionBackgroundMode: Boolean = false,
    ) {
        if (diagState !is DiagnosticsState.Ready || isConnecting || pendingPairing != null) return
        val endpoints = buildList {
            if (peer.ip.isNotBlank()) add(peer.ip.trim() to peer.port)
            peer.lanIp?.trim()?.takeIf { it.isNotEmpty() && !it.equals(peer.ip, ignoreCase = true) }?.let {
                add(it to peer.port)
            }
        }
        val lanIp = listOfNotNull(peer.lanIp, peer.ip).firstOrNull { isPrivateLanIp(it) }
        val tsIp = listOfNotNull(peer.ip, peer.lanIp).firstOrNull { isTailscaleCgnatIp(it) }
        startZeroFrictionPairAndConnect(
            targetDisplayName = peer.name,
            endpoints = endpoints,
            expectedCertSha256 = null,
            fallbackLanIp = lanIp,
            fallbackTailscaleIp = tsIp,
            fallbackUserTag = peer.userTag,
            fallbackMacAddress = peer.macAddress,
            targetVeloxId = peer.veloxId,
            initialRemoteMode = initialRemoteMode,
            companionBackgroundMode = companionBackgroundMode,
        )
    }

    fun handleScannedQrUri(rawUri: String) {
        val trimmed = rawUri.trim()
        if (trimmed.isEmpty()) return
        if (diagState !is DiagnosticsState.Ready) {
            connectError = tr("Velox si sta ancora avviando, riprova tra un attimo.")
            return
        }
        if (isConnecting || pendingPairing != null) {
            homeNotice = tr("Connessione già in corso. Attendi un attimo prima di aprire un altro QR.")
            return
        }
        connectError = null
        val isCompanionQr = runCatching {
            trimmed.toUri().getQueryParameter("mode").equals("companion", ignoreCase = true)
        }.getOrDefault(false)
        if (isCompanionQr &&
            !VeloxPrefs.isPhoneLinkOnboardingDone(context) &&
            !PhoneLinkPermissionsSnapshot.capture(context).allCoreGranted
        ) {
            showPhoneLinkSetupSheet = true
        }

        when {
            trimmed.startsWith(QR_URI_PREFIX, ignoreCase = true) -> {
                scope.launch {
                    val target = try {
                        withContext(Dispatchers.Default) { parseVeloxQrUriFfi(trimmed) }
                    } catch (e: FfiException) {
                        connectError = trf("QR Code non valido: %s", VeloxBridge.formatFfiError(e))
                        return@launch
                    } catch (e: LinkageError) {
                        connectError = VeloxBridge.formatFfiError(e)
                        return@launch
                    } catch (e: RuntimeException) {
                        connectError = tr("QR Code non valido.")
                        return@launch
                    }

                    val localIps = withContext(Dispatchers.IO) { onDiscoverLocalIps() }
                    val phoneHasLan = localIps.any { isPrivateLanIp(it) }
                    val phoneHasTs = localIps.any { isTailscaleCgnatIp(it) }
                    val port = target.port.toInt().takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
                    val lan = target.lanIp?.trim()?.takeIf { it.isNotEmpty() }
                    val ts = target.tailscaleIp?.trim()?.takeIf { it.isNotEmpty() }
                    val cleanTargetId = target.veloxId.trim().takeIf { it.isNotEmpty() }
                    val cleanCert = target.certSha256.trim().takeIf { it.length == 64 }
                    val selfIdentity = resolveSelfDeviceIdentity(
                        appContext = context.applicationContext ?: context,
                        knownCertSha256 = effectivePhoneCert,
                        knownVeloxId = localVeloxIdUpper,
                        knownUserTag = localUserTag,
                        knownLocalIps = localIps.toSet(),
                        onDiscoverLocalIps = onDiscoverLocalIps,
                    )
                    if (VeloxPrefs.isSelfDeviceIdentity(
                            veloxId = cleanTargetId,
                            certSha256 = cleanCert,
                            userTag = target.userTag,
                            candidateIps = listOfNotNull(lan, ts),
                            selfVeloxId = selfIdentity.veloxId,
                            selfCertSha256 = selfIdentity.certSha256,
                            selfUserTag = selfIdentity.userTag,
                            selfIps = selfIdentity.localIps,
                        )
                    ) {
                        connectError = tr("Non puoi collegarti a questo stesso dispositivo.")
                        return@launch
                    }

                    val orderedEndpoints = if (phoneHasLan || !phoneHasTs) {
                        listOfNotNull(lan?.let { it to port }, ts?.let { it to port })
                    } else {
                        listOfNotNull(ts?.let { it to port }, lan?.let { it to port })
                    }

                    if (orderedEndpoints.isEmpty()) {
                        connectError = trf("Il QR Code di %s non contiene un indirizzo di rete valido.", target.name)
                        return@launch
                    }

                    val cleanMac = VeloxPrefs.normalizeMacAddress(target.macAddress)
                    val existingSaved = cleanTargetId?.let { vid ->
                        friends.firstOrNull { it.veloxId.equals(vid, ignoreCase = true) }
                    }
                    val savedCert = existingSaved?.certSha256?.trim()?.takeIf { it.length == 64 }
                    val certMatches = cleanCert == null || savedCert == null || cleanCert.equals(savedCert, ignoreCase = true)

                    if (existingSaved != null && existingSaved.friendSecret.isNotBlank() && certMatches) {
                        val mergedName = target.name.trim()
                            .takeIf { it.isNotEmpty() && !isRawIpLiteralString(it) }
                            ?: existingSaved.name
                        val merged = existingSaved.copy(
                            name = mergedName,
                            port = port,
                            lanIp = lan ?: existingSaved.lanIp,
                            tailscaleIp = ts ?: existingSaved.tailscaleIp,
                            userTag = target.userTag ?: existingSaved.userTag,
                            macAddress = cleanMac ?: existingSaved.macAddress,
                        )
                        if (merged != existingSaved) {
                            val savedList = withContext(Dispatchers.IO) {
                                VeloxPrefs.saveFriend(context, merged)
                            }
                            friends = savedList
                        }
                        val alreadyLinkedId = CompanionSessionManager.connectedHostVeloxId()
                        if (alreadyLinkedId != null && alreadyLinkedId.equals(merged.veloxId, ignoreCase = true)) {
                            if (isCompanionQr) {
                                homeNotice = trf("✓ %s già collegato in background (0%% video)", merged.name)
                                return@launch
                            }
                            val promoted = CompanionSessionManager.promoteToInteractive(
                                FfiAetherRemoteInputMode.FULL_STREAM,
                            )
                            if (promoted != null) {
                                onPromoteCompanionToSession(promoted)
                                return@launch
                            }
                        }
                        launchConnection(
                            activeFriend = merged,
                            manualEndpoint = null,
                            targetCertPin = cleanCert ?: savedCert,
                            explicitPin = merged.friendSecret,
                            deviceKey = "friend:${merged.veloxId}",
                            extraDirectCandidates = orderedEndpoints,
                            companionBackgroundMode = isCompanionQr,
                            onInvalidPairingFallback = {
                                startZeroFrictionPairAndConnect(
                                    targetDisplayName = merged.name,
                                    endpoints = orderedEndpoints,
                                    expectedCertSha256 = cleanCert ?: savedCert,
                                    fallbackLanIp = lan,
                                    fallbackTailscaleIp = ts,
                                    fallbackUserTag = target.userTag ?: merged.userTag,
                                    fallbackMacAddress = cleanMac ?: merged.macAddress,
                                    targetVeloxId = merged.veloxId,
                                    companionBackgroundMode = isCompanionQr,
                                )
                            },
                        )
                        return@launch
                    }

                    startZeroFrictionPairAndConnect(
                        targetDisplayName = target.name,
                        endpoints = orderedEndpoints,
                        expectedCertSha256 = cleanCert,
                        fallbackLanIp = lan,
                        fallbackTailscaleIp = ts,
                        fallbackUserTag = target.userTag,
                        fallbackMacAddress = cleanMac,
                        targetVeloxId = cleanTargetId,
                        companionBackgroundMode = isCompanionQr,
                    )
                }
            }

            trimmed.startsWith(FRIEND_URI_PREFIX, ignoreCase = true) -> {
                scope.launch {
                    when (val res = withContext(Dispatchers.Default) { decodeFriendCodeSafe(trimmed) }) {
                        is FriendCodeDecodeResult.Success -> {
                            val selfIdentity = resolveSelfDeviceIdentity(
                                appContext = context.applicationContext ?: context,
                                knownCertSha256 = effectivePhoneCert,
                                knownVeloxId = localVeloxIdUpper,
                                knownUserTag = localUserTag,
                                onDiscoverLocalIps = onDiscoverLocalIps,
                            )
                            if (VeloxPrefs.isSelfDeviceIdentity(
                                    veloxId = res.friend.veloxId,
                                    certSha256 = res.friend.certSha256,
                                    userTag = res.friend.userTag,
                                    candidateIps = listOfNotNull(res.friend.lanIp, res.friend.tailscaleIp),
                                    selfVeloxId = selfIdentity.veloxId,
                                    selfCertSha256 = selfIdentity.certSha256,
                                    selfUserTag = selfIdentity.userTag,
                                    selfIps = selfIdentity.localIps,
                                )
                            ) {
                                connectError = tr("Non puoi collegarti a questo stesso dispositivo.")
                                return@launch
                            }
                            val updated = withContext(Dispatchers.IO) {
                                VeloxPrefs.saveFriend(context, res.friend)
                            }
                            friends = updated
                            val persisted = updated.firstOrNull {
                                it.veloxId.equals(res.friend.veloxId, ignoreCase = true)
                            } ?: res.friend
                            homeNotice = trf("✓ %s salvato nei tuoi dispositivi", persisted.name)
                            launchConnection(
                                activeFriend = persisted,
                                manualEndpoint = null,
                                targetCertPin = persisted.certSha256,
                                explicitPin = persisted.friendSecret,
                                deviceKey = "friend:${persisted.veloxId}",
                            )
                        }

                        is FriendCodeDecodeResult.Error -> {
                            connectError = res.message
                        }
                    }
                }
            }

            trimmed.startsWith(PAIR_URI_PREFIX, ignoreCase = true) -> {
                scope.launch {
                    val ext = withContext(Dispatchers.Default) {
                        try {
                            parseExtendedPairingUriFfi(trimmed)
                        } catch (_: FfiException) {
                            null
                        } catch (_: LinkageError) {
                            null
                        } catch (_: RuntimeException) {
                            null
                        }
                    }
                    if (ext != null) {
                        val basePort = ext.port.toInt().takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
                        val rawHost = ext.host.trim()
                        val cleanCert = ext.certSha256.trim().takeIf { it.isNotEmpty() }
                        val cleanCode = ext.pairingCode.trim()
                        val cleanLan = ext.lanIp?.trim()?.takeIf { it.isNotEmpty() }
                        val cleanTs = ext.tailscaleIp?.trim()?.takeIf { it.isNotEmpty() }
                        val cleanPub = ext.publicEndpoint?.trim()?.takeIf { it.isNotEmpty() }
                        val cleanVeloxId = ext.veloxId?.trim()?.takeIf { it.isNotEmpty() }
                            ?.uppercase(Locale.US)
                        val cleanTag = ext.userTag?.trim()?.takeIf { it.isNotEmpty() }
                        val cleanMac = VeloxPrefs.normalizeMacAddress(ext.macAddress)
                        val selfIdentity = resolveSelfDeviceIdentity(
                            appContext = context.applicationContext ?: context,
                            knownCertSha256 = effectivePhoneCert,
                            knownVeloxId = localVeloxIdUpper,
                            knownUserTag = localUserTag,
                            onDiscoverLocalIps = onDiscoverLocalIps,
                        )
                        val candidatePairIps = listOfNotNull(cleanLan, cleanTs, cleanPub, rawHost)
                            .mapNotNull { raw ->
                                parseEndpointHostPort(raw, basePort)?.first ?: raw.takeIf { it.isNotEmpty() }
                            }
                        if (VeloxPrefs.isSelfDeviceIdentity(
                                veloxId = cleanVeloxId,
                                certSha256 = cleanCert,
                                userTag = cleanTag,
                                candidateIps = candidatePairIps,
                                selfVeloxId = selfIdentity.veloxId,
                                selfCertSha256 = selfIdentity.certSha256,
                                selfUserTag = selfIdentity.userTag,
                                selfIps = selfIdentity.localIps,
                            )
                        ) {
                            connectError = tr("Non puoi collegarti a questo stesso dispositivo.")
                            return@launch
                        }
                        if (cleanVeloxId != null && cleanMac != null) {
                            val updatedList = withContext(Dispatchers.IO) {
                                VeloxPrefs.updateSavedFriendMacAddress(context, cleanVeloxId, cleanMac)
                            }
                            if (updatedList != null) {
                                val currentIds = friends.map { it.veloxId.lowercase(Locale.US) }.toSet()
                                val reconciled = updatedList.filter { it.veloxId.lowercase(Locale.US) in currentIds }
                                if (reconciled != friends) {
                                    friends = reconciled
                                }
                            }
                        }

                        val orderedCandidates = ArrayList<Pair<String, Int>>(4)
                        val seenCandidates = HashSet<String>()
                        fun addCandidate(raw: String?) {
                            val ep = raw?.let { parseEndpointHostPort(it, basePort) } ?: return
                            val key = "${ep.first.lowercase(Locale.US)}:${ep.second}"
                            if (seenCandidates.add(key)) {
                                orderedCandidates.add(ep)
                            }
                        }
                        // Ordered multi-path: LAN -> Tailscale -> publicEndpoint -> host:port
                        addCandidate(cleanLan)
                        addCandidate(cleanTs)
                        addCandidate(cleanPub)
                        addCandidate(rawHost)

                        val existingSaved = cleanVeloxId?.let { vid ->
                            friends.firstOrNull { it.veloxId.equals(vid, ignoreCase = true) }
                        }
                        val primaryEp = orderedCandidates.firstOrNull() ?: (rawHost to basePort)
                        hostInput = primaryEp.first
                        portText = primaryEp.second.toString()
                        certPin = existingSaved?.certSha256?.trim()?.takeIf { it.isNotEmpty() } ?: cleanCert
                        pinInput = existingSaved?.friendSecret?.trim()?.takeIf { it.isNotEmpty() } ?: cleanCode
                        val targetLabel = existingSaved?.name?.trim()
                            ?.takeIf { it.isNotEmpty() && !isRawIpLiteralString(it) }
                            ?: cleanTag
                            ?: rawHost.takeIf { it.isNotEmpty() && !isRawIpLiteralString(it) }
                            ?: cleanVeloxId
                            ?: "PC"
                        homeNotice = trf("Connessione diretta a %s...", targetLabel)
                        val fallbackAccessCode = parseAccessCodeSafe(cleanCode)

                        if (cleanVeloxId != null) {
                            val resolvedTarget = if (existingSaved != null) {
                                val merged = existingSaved.copy(
                                    lanIp = cleanLan ?: existingSaved.lanIp,
                                    tailscaleIp = cleanTs ?: existingSaved.tailscaleIp,
                                    publicEndpoint = cleanPub ?: existingSaved.publicEndpoint,
                                    macAddress = cleanMac ?: existingSaved.macAddress,
                                    userTag = cleanTag ?: existingSaved.userTag,
                                )
                                if (merged != existingSaved) {
                                    val savedList = withContext(Dispatchers.IO) {
                                        VeloxPrefs.saveFriend(context, merged)
                                    }
                                    friends = savedList
                                }
                                merged
                            } else {
                                SavedFriend(
                                    veloxId = cleanVeloxId,
                                    name = targetLabel,
                                    certSha256 = cleanCert.orEmpty(),
                                    friendSecret = cleanCode,
                                    access = "ask_approval",
                                    os = "windows",
                                    port = basePort,
                                    lanIp = cleanLan,
                                    publicEndpoint = cleanPub,
                                    tailscaleIp = cleanTs,
                                    signalingServer = null,
                                    userTag = cleanTag,
                                    macAddress = cleanMac,
                                )
                            }
                            val effectiveCertPin = existingSaved?.certSha256?.trim()?.takeIf { it.isNotEmpty() }
                                ?: cleanCert
                            val effectivePin = existingSaved?.friendSecret?.trim()?.takeIf { it.isNotEmpty() }
                                ?: cleanCode
                            val effectiveCloudPunchPin = if (existingSaved != null &&
                                existingSaved.friendSecret.isNotBlank()
                            ) {
                                null
                            } else {
                                cleanCode
                            }
                            launchConnection(
                                activeFriend = resolvedTarget,
                                manualEndpoint = null,
                                targetCertPin = effectiveCertPin,
                                explicitPin = effectivePin,
                                deviceKey = if (existingSaved != null) "friend:${resolvedTarget.veloxId}" else null,
                                extraDirectCandidates = orderedCandidates,
                                cloudPunchPinOpt = effectiveCloudPunchPin,
                                fallbackAccessCodeOnNetworkFailure = fallbackAccessCode,
                                onFallbackAccessCode = { code ->
                                    connectWithAccessCode(
                                        rawCode = code,
                                        expectedCertSha256 = effectiveCertPin,
                                        companionBackgroundMode = isCompanionQr,
                                    )
                                },
                                companionBackgroundMode = isCompanionQr,
                            )
                        } else {
                            launchConnection(
                                activeFriend = null,
                                manualEndpoint = primaryEp,
                                targetCertPin = cleanCert,
                                explicitPin = cleanCode,
                                extraDirectCandidates = orderedCandidates,
                                fallbackAccessCodeOnNetworkFailure = fallbackAccessCode,
                                onFallbackAccessCode = { code ->
                                    connectWithAccessCode(
                                        rawCode = code,
                                        expectedCertSha256 = cleanCert,
                                        companionBackgroundMode = isCompanionQr,
                                    )
                                },
                                companionBackgroundMode = isCompanionQr,
                            )
                        }
                    } else {
                        when (val res = withContext(Dispatchers.Default) { VeloxBridge.parsePairingUriSafe(trimmed) }) {
                            is PairingParseResult.Success -> {
                                val info = res.info
                                val port = info.port.toInt().takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
                                val cleanCert = info.certSha256.trim().takeIf { it.isNotEmpty() }
                                val selfIdentity = resolveSelfDeviceIdentity(
                                    appContext = context.applicationContext ?: context,
                                    knownCertSha256 = effectivePhoneCert,
                                    knownVeloxId = localVeloxIdUpper,
                                    knownUserTag = localUserTag,
                                    onDiscoverLocalIps = onDiscoverLocalIps,
                                )
                                if (VeloxPrefs.isSelfDeviceIdentity(
                                        certSha256 = cleanCert,
                                        candidateIps = listOf(info.host),
                                        selfVeloxId = selfIdentity.veloxId,
                                        selfCertSha256 = selfIdentity.certSha256,
                                        selfUserTag = selfIdentity.userTag,
                                        selfIps = selfIdentity.localIps,
                                    )
                                ) {
                                    connectError = tr("Non puoi collegarti a questo stesso dispositivo.")
                                    return@launch
                                }
                                hostInput = info.host
                                portText = port.toString()
                                certPin = cleanCert
                                pinInput = info.pairingCode
                                homeNotice = trf("Connessione diretta a %s...", info.host)
                                launchConnection(
                                    activeFriend = null,
                                    manualEndpoint = info.host to port,
                                    targetCertPin = cleanCert,
                                    explicitPin = info.pairingCode,
                                    fallbackAccessCodeOnNetworkFailure = parseAccessCodeSafe(info.pairingCode),
                                    onFallbackAccessCode = { code ->
                                        connectWithAccessCode(
                                            rawCode = code,
                                            expectedCertSha256 = cleanCert,
                                            companionBackgroundMode = isCompanionQr,
                                        )
                                    },
                                    companionBackgroundMode = isCompanionQr,
                                )
                            }

                            is PairingParseResult.Error -> {
                                connectError = res.message
                            }
                        }
                    }
                }
            }

            else -> {
                val accessCode = parseAccessCodeSafe(trimmed)
                if (accessCode != null) {
                    connectWithAccessCode(accessCode)
                } else {
                    connectError = tr("Codice o link non riconosciuto. Usa un codice di 8 caratteri, un link velox:// o il QR Code.")
                }
            }
        }
    }

    fun handleUniversalConnectInput(rawInput: String) {
        val trimmed = rawInput.trim()
        if (trimmed.isEmpty()) return
        val accessCode = parseAccessCodeSafe(trimmed)
        if (accessCode != null) {
            connectWithAccessCode(accessCode)
            return
        }
        if (trimmed.startsWith(PAIRING_URI_SCHEME, ignoreCase = true)) {
            searchQuery = ""
            handleScannedQrUri(trimmed)
        }
    }

    // Dispatch external `velox://` deep links opened via system camera / Google Lens / browser.
    // Wait until native diagnostics and persisted user preferences are loaded so cloud settings,
    // device name, and codec preferences are respected on cold starts.
    LaunchedEffect(pendingDeepLink, diagState, prefsLoaded) {
        if (pendingDeepLink == null || diagState !is DiagnosticsState.Ready || !prefsLoaded) {
            return@LaunchedEffect
        }
        val uri = PendingDeepLinkBridge.consumePendingUri() ?: return@LaunchedEffect
        when {
            uri.startsWith(PAIR_URI_PREFIX, ignoreCase = true) ||
                uri.startsWith(QR_URI_PREFIX, ignoreCase = true) -> {
                showQrScanner = false
                showConnectCodeDialog = false
                showAddFriendDialog = false
                prefilledFriendInput = ""
                showSettings = false
                handleScannedQrUri(uri)
            }

            uri.startsWith(FRIEND_URI_PREFIX, ignoreCase = true) -> {
                // Anti-silent-add security: never persist an external friend link without explicit confirmation.
                showQrScanner = false
                showConnectCodeDialog = false
                showSettings = false
                prefilledFriendInput = uri
                showAddFriendDialog = true
            }
        }
    }

    // Keep Home Screen widget synced when saved friends change (0% background polling).
    LaunchedEffect(friends, prefsLoaded) {
        if (prefsLoaded) {
            VeloxQuickWidgetProvider.refreshAll(context)
        }
    }

    // Dispatch 1-tap Home Screen Widget actions (connect | controller | wol) once ready.
    LaunchedEffect(pendingWidgetAction, diagState, prefsLoaded) {
        if (pendingWidgetAction == null || diagState !is DiagnosticsState.Ready || !prefsLoaded) {
            return@LaunchedEffect
        }
        val widgetAction = PendingWidgetActionBridge.consumePendingAction() ?: return@LaunchedEffect
        val targetFriend = VeloxQuickWidgetProvider.resolveFavoritePc(context)
            ?: friends.firstOrNull { !it.os.equals("android", ignoreCase = true) }
            ?: friends.firstOrNull()
        val livePeer = targetFriend?.let { friend ->
            peers.firstOrNull { peerMatchesFriend(it, friend) }
        }

        when (widgetAction) {
            VeloxQuickWidgetProvider.WIDGET_ACTION_CONNECT -> {
                val linkedId = CompanionSessionManager.connectedHostVeloxId()
                if (targetFriend != null &&
                    linkedId != null &&
                    linkedId.equals(targetFriend.veloxId, ignoreCase = true)
                ) {
                    val promoted = CompanionSessionManager.promoteToInteractive(
                        FfiAetherRemoteInputMode.FULL_STREAM,
                    )
                    if (promoted != null) {
                        onPromoteCompanionToSession(promoted)
                        return@LaunchedEffect
                    }
                }
                if (targetFriend != null) {
                    launchConnection(
                        activeFriend = targetFriend,
                        manualEndpoint = null,
                        targetCertPin = targetFriend.certSha256,
                        explicitPin = targetFriend.friendSecret,
                        deviceKey = "friend:${targetFriend.veloxId}",
                        extraLivePeer = livePeer,
                        initialRemoteMode = FfiAetherRemoteInputMode.FULL_STREAM,
                    )
                } else {
                    val lastEp = VeloxPrefs.getLastHost(context)
                    if (lastEp != null) {
                        launchConnection(
                            activeFriend = null,
                            manualEndpoint = lastEp.host to lastEp.port,
                            targetCertPin = lastEp.certSha256,
                            explicitPin = pinInput,
                            initialRemoteMode = FfiAetherRemoteInputMode.FULL_STREAM,
                        )
                    } else {
                        homeNotice = tr("Salva prima un PC per usare il widget Velox.")
                    }
                }
            }

            VeloxQuickWidgetProvider.WIDGET_ACTION_CONTROLLER -> {
                val linkedId = CompanionSessionManager.connectedHostVeloxId()
                if (targetFriend != null &&
                    linkedId != null &&
                    linkedId.equals(targetFriend.veloxId, ignoreCase = true)
                ) {
                    val promoted = CompanionSessionManager.promoteToInteractive(
                        FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                    )
                    if (promoted != null) {
                        onPromoteCompanionToSession(promoted)
                        return@LaunchedEffect
                    }
                }
                if (targetFriend != null) {
                    launchConnection(
                        activeFriend = targetFriend,
                        manualEndpoint = null,
                        targetCertPin = targetFriend.certSha256,
                        explicitPin = targetFriend.friendSecret,
                        deviceKey = "friend:${targetFriend.veloxId}",
                        extraLivePeer = livePeer,
                        initialRemoteMode = FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                    )
                } else {
                    val lastEp = VeloxPrefs.getLastHost(context)
                    if (lastEp != null) {
                        launchConnection(
                            activeFriend = null,
                            manualEndpoint = lastEp.host to lastEp.port,
                            targetCertPin = lastEp.certSha256,
                            explicitPin = pinInput,
                            initialRemoteMode = FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                        )
                    } else {
                        homeNotice = tr("Salva prima un PC per usare il widget Velox.")
                    }
                }
            }

            VeloxQuickWidgetProvider.WIDGET_ACTION_WOL -> {
                if (targetFriend != null && VeloxPrefs.normalizeMacAddress(targetFriend.macAddress) != null) {
                    triggerWakeOnLan(targetFriend)
                } else {
                    homeNotice = tr("Nessun indirizzo MAC salvato per Wake-on-LAN.")
                }
            }
        }
    }

    // Parse manual URI pasted in Advanced -> Connessione manuale
    fun tryAutoParseManualUri(raw: String) {
        val trimmed = raw.trim()
        if (!trimmed.startsWith(PAIRING_URI_SCHEME, ignoreCase = true)) return
        parseJob?.cancel()
        parseJob = scope.launch {
            when {
                trimmed.startsWith(QR_URI_PREFIX, ignoreCase = true) -> {
                    showSettings = false
                    handleScannedQrUri(trimmed)
                }

                trimmed.startsWith(FRIEND_URI_PREFIX, ignoreCase = true) -> {
                    when (val res = withContext(Dispatchers.Default) { decodeFriendCodeSafe(trimmed) }) {
                        is FriendCodeDecodeResult.Success -> {
                            val selfIdentity = resolveSelfDeviceIdentity(
                                appContext = context.applicationContext ?: context,
                                knownCertSha256 = effectivePhoneCert,
                                knownVeloxId = localVeloxIdUpper,
                                knownUserTag = localUserTag,
                                onDiscoverLocalIps = onDiscoverLocalIps,
                            )
                            if (VeloxPrefs.isSelfDeviceIdentity(
                                    veloxId = res.friend.veloxId,
                                    certSha256 = res.friend.certSha256,
                                    userTag = res.friend.userTag,
                                    candidateIps = listOfNotNull(res.friend.lanIp, res.friend.tailscaleIp),
                                    selfVeloxId = selfIdentity.veloxId,
                                    selfCertSha256 = selfIdentity.certSha256,
                                    selfUserTag = selfIdentity.userTag,
                                    selfIps = selfIdentity.localIps,
                                )
                            ) {
                                connectError = tr("Non puoi collegarti a questo stesso dispositivo.")
                                manualNotice = null
                                return@launch
                            }
                            val updated = withContext(Dispatchers.IO) {
                                VeloxPrefs.saveFriend(context, res.friend)
                            }
                            friends = updated
                            manualNotice = trf("Dispositivo salvato: %s", res.friend.name)
                        }

                        is FriendCodeDecodeResult.Error -> {
                            connectError = res.message
                            manualNotice = null
                        }
                    }
                }

                else -> {
                    when (val res = withContext(Dispatchers.Default) { VeloxBridge.parsePairingUriSafe(trimmed) }) {
                        is PairingParseResult.Success -> {
                            val info = res.info
                            hostInput = info.host
                            portText = info.port.toInt().toString()
                            certPin = info.certSha256.trim().takeIf { it.isNotEmpty() }
                            pinInput = info.pairingCode
                            connectError = null
                            manualNotice = trf("Link riconosciuto: %s:%s", info.host, info.port.toString())
                        }

                        is PairingParseResult.Error -> {
                            connectError = res.message
                            manualNotice = null
                        }
                    }
                }
            }
        }
    }

    // Refresh Share Phone local IPs when opening Settings / Share / Host if not yet probed
    LaunchedEffect(showSettings, showShareSheet, hostActive) {
        if ((showSettings || showShareSheet || hostActive) && !ipProbed) {
            localIps = withContext(Dispatchers.IO) { onDiscoverLocalIps() }
            ipProbed = true
        }
    }

    val isA11yConnected by VeloxAccessibilityService.isConnected.collectAsState()
    var isA11yEnabled by remember(initialAccessibilityEnabled) {
        mutableStateOf(initialAccessibilityEnabled ?: false)
    }
    var resumeTick by remember { mutableIntStateOf(0) }
    var shareNotice by remember { mutableStateOf<String?>(null) }
    var shareError by remember { mutableStateOf<String?>(null) }
    var askedNotifPerm by rememberSaveable { mutableStateOf(false) }
    var copyingFriendInvite by remember { mutableStateOf(false) }
    var copyInviteJob by remember { mutableStateOf<Job?>(null) }

    DisposableEffect(Unit) {
        onDispose { copyInviteJob?.cancel() }
    }

    DisposableEffect(lifecycleOwner, initialAccessibilityEnabled) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_RESUME -> {
                    isLifecycleResumed = true
                    resumeTick += 1
                }

                Lifecycle.Event.ON_PAUSE -> {
                    isLifecycleResumed = false
                }

                Lifecycle.Event.ON_STOP -> {
                    isLifecycleResumed = false
                    // Quiet-When-Idle: halt discovery/refresh background work when app leaves foreground.
                    if (peerScanJob?.isActive == true) {
                        pendingPeerRefreshOnResume = true
                    }
                    peerScanJob?.cancel()
                    peerScanJob = null
                    peersLoading = false
                    wolRefreshJob?.cancel()
                    wolRefreshJob = null
                    if (!updateDownloading) {
                        updateCheckJob?.cancel()
                        updateCheckJob = null
                        updateChecking = false
                    }
                }

                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(isLifecycleResumed, pendingPeerRefreshOnResume, prefsLoaded) {
        if (isLifecycleResumed && pendingPeerRefreshOnResume && prefsLoaded && initialPeers == null) {
            refreshPeers()
        }
    }

    LaunchedEffect(context, initialAccessibilityEnabled, isA11yConnected, resumeTick) {
        if (initialAccessibilityEnabled != null) {
            isA11yEnabled = initialAccessibilityEnabled
        } else {
            val appCtx = context.applicationContext ?: context
            isA11yEnabled = withContext(Dispatchers.IO) {
                VeloxAccessibilityService.isEnabledInSettings(appCtx)
            }
        }
        val appCtx = context.applicationContext ?: context
        isNotifListenerGranted = withContext(Dispatchers.IO) {
            VeloxNotificationListenerService.isPermissionGranted(appCtx)
        }
        hasPhotosPerm = PhoneDataBridge.hasPhotosPermission(appCtx)
        if (hasPhotosPerm) {
            photosPermPermanentlyDenied = false
        }
        hasSmsPerm = PhoneDataBridge.hasSmsPermission(appCtx)
        hasContactsPerm = PhoneDataBridge.hasContactsPermission(appCtx)
        hasDndPolicyPerm = PhoneQuickActionsBridge.hasNotificationPolicyAccess(appCtx)
        if (prefsLoaded && resumeTick > 0) {
            val latestFriends = withContext(Dispatchers.IO) {
                VeloxPrefs.getSavedFriends(appCtx)
            }
            if (latestFriends != friends) {
                friends = latestFriends
            }
        }
    }

    val mediaProjectionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        if (result.resultCode == Activity.RESULT_OK && result.data != null) {
            val ok = VeloxScreenHostService.startHost(context, result.resultCode, result.data)
            shareError = if (ok) null else tr("Impossibile avviare la condivisione schermo.")
        } else {
            shareError = tr("Permesso condivisione schermo annullato.")
        }
    }

    val launchMediaProjectionConsent: () -> Unit = {
        val mgr = context.getSystemService(MediaProjectionManager::class.java)
        if (mgr == null) {
            shareError = tr("Condivisione schermo non disponibile su questo dispositivo.")
        } else {
            try {
                shareError = null
                mediaProjectionLauncher.launch(mgr.createScreenCaptureIntent())
            } catch (_: ActivityNotFoundException) {
                shareError = tr("Impossibile aprire la finestra di consenso schermo.")
            } catch (_: SecurityException) {
                shareError = tr("Permesso cattura schermo bloccato dal sistema.")
            }
        }
    }

    val notifPermLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { _ ->
        launchMediaProjectionConsent()
    }

    val startShareFlow: () -> Unit = {
        shareNotice = null
        shareError = null
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !askedNotifPerm &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            askedNotifPerm = true
            notifPermLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
        } else {
            launchMediaProjectionConsent()
        }
    }

    val openAccessibility: () -> Unit = {
        val intent = Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS).apply {
            addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
            if (context !is Activity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        try {
            context.startActivity(intent)
        } catch (_: RuntimeException) {
            shareError = tr("Impossibile aprire le impostazioni Accessibilità.")
        }
    }

    val openNotificationListenerSettings: () -> Unit = {
        val intent = Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS).apply {
            addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
            if (context !is Activity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        try {
            context.startActivity(intent)
        } catch (_: RuntimeException) {
            homeNotice = tr("Impossibile aprire l'accesso alle notifiche di Android.")
        }
    }

    val openAppPermissionSettings: () -> Unit = {
        val intent = Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.fromParts("package", context.packageName, null),
        ).apply {
            addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
            if (context !is Activity) addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        try {
            context.startActivity(intent)
        } catch (_: RuntimeException) {
            homeNotice = tr("Impossibile aprire le impostazioni dei permessi.")
        }
    }

    val photosPermLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestMultiplePermissions(),
    ) { results ->
        val appCtx = context.applicationContext ?: context
        hasPhotosPerm = results.values.any { it } || PhoneDataBridge.hasPhotosPermission(appCtx)
        if (hasPhotosPerm) {
            photosPermPermanentlyDenied = false
        } else {
            var ctx = context
            while (ctx is ContextWrapper && ctx !is Activity) {
                ctx = ctx.baseContext
            }
            val act = ctx as? Activity
            val canShowRationale = act == null ||
                PhoneDataBridge.photosPermissionsToRequest().any { perm ->
                    ActivityCompat.shouldShowRequestPermissionRationale(act, perm)
                }
            photosPermPermanentlyDenied = !canShowRationale
            homeNotice = tr("Permesso Foto non concesso. Puoi abilitarlo nelle impostazioni di Android.")
        }
    }

    val sendSmsPermLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { _ ->
        val appCtx = context.applicationContext ?: context
        hasSmsPerm = PhoneDataBridge.hasSmsPermission(appCtx)
        if (!hasSmsPerm) {
            homeNotice = tr("Permessi SMS non completi. Puoi abilitarli nelle impostazioni di Android.")
        }
    }

    val readSmsPermLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        val appCtx = context.applicationContext ?: context
        val hasSend = PhoneDataBridge.hasPermission(appCtx, Manifest.permission.SEND_SMS)
        if (granted && !hasSend) {
            sendSmsPermLauncher.launch(Manifest.permission.SEND_SMS)
        } else {
            hasSmsPerm = PhoneDataBridge.hasSmsPermission(appCtx)
            if (!hasSmsPerm) {
                homeNotice = tr("Permessi SMS non completi. Puoi abilitarli nelle impostazioni di Android.")
            }
        }
    }

    val contactsPermLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        val appCtx = context.applicationContext ?: context
        hasContactsPerm = granted || PhoneDataBridge.hasContactsPermission(appCtx)
        if (!hasContactsPerm) {
            homeNotice = tr("Permesso Contatti non concesso. Puoi abilitarlo nelle impostazioni di Android.")
        }
    }

    val requestPhotosPermission: () -> Unit = {
        val appCtx = context.applicationContext ?: context
        val hasFullPhotos = PhoneDataBridge.hasFullPhotosPermission(appCtx)
        val hasAnyPhotos = PhoneDataBridge.hasPhotosPermission(appCtx)
        val hasPartialPhotos = Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
            hasAnyPhotos && !hasFullPhotos
        when {
            hasPartialPhotos -> {
                // Android 14+ partial access: relaunch runtime picker so the user can select
                // additional photos or upgrade to full access instead of jumping to App Settings.
                photosPermPermanentlyDenied = false
                photosPermLauncher.launch(PhoneDataBridge.photosPermissionsToRequest())
            }
            hasFullPhotos || photosPermPermanentlyDenied -> {
                openAppPermissionSettings()
            }
            else -> {
                photosPermLauncher.launch(PhoneDataBridge.photosPermissionsToRequest())
            }
        }
    }

    val requestSmsPermission: () -> Unit = {
        val appCtx = context.applicationContext ?: context
        when {
            PhoneDataBridge.hasSmsPermission(appCtx) -> openAppPermissionSettings()
            !PhoneDataBridge.hasPermission(appCtx, Manifest.permission.READ_SMS) ->
                readSmsPermLauncher.launch(Manifest.permission.READ_SMS)
            else -> sendSmsPermLauncher.launch(Manifest.permission.SEND_SMS)
        }
    }

    val requestContactsPermission: () -> Unit = {
        val appCtx = context.applicationContext ?: context
        if (PhoneDataBridge.hasContactsPermission(appCtx)) {
            openAppPermissionSettings()
        } else {
            contactsPermLauncher.launch(Manifest.permission.READ_CONTACTS)
        }
    }

    val requestDndPolicyPermission: () -> Unit = {
        try {
            context.startActivity(
                Intent(Settings.ACTION_NOTIFICATION_POLICY_ACCESS_SETTINGS),
            )
        } catch (_: ActivityNotFoundException) {
            homeNotice = tr("Impossibile aprire le impostazioni Non Disturbare.")
        } catch (_: SecurityException) {
            homeNotice = tr("Impossibile aprire le impostazioni Non Disturbare.")
        } catch (_: RuntimeException) {
            homeNotice = tr("Impossibile aprire le impostazioni Non Disturbare.")
        }
    }

    val copyShareUri: () -> Unit = {
        val primaryIp = localIps.firstOrNull()
        val uri = primaryIp?.let { VeloxScreenHostService.buildPairingUri(it) }
        if (uri == null) {
            shareNotice = tr("Nessun indirizzo di rete attivo trovato.")
        } else {
            val cb = context.getSystemService(ClipboardManager::class.java)
            try {
                cb?.setPrimaryClip(ClipData.newPlainText("Velox Link", uri))
                shareNotice = tr("Link copiato negli appunti")
            } catch (_: RuntimeException) {
                shareNotice = tr("Copia negli appunti bloccata.")
            }
        }
    }

    val copyLocalUserTag: () -> Unit = {
        val tag = localUserTag
        if (!tag.isNullOrBlank()) {
            val cb = context.getSystemService(ClipboardManager::class.java)
            try {
                cb?.setPrimaryClip(ClipData.newPlainText("Velox Tag", tag))
                homeNotice = trf("Tag copiato: %s", tag)
            } catch (_: RuntimeException) {
                connectError = tr("Copia negli appunti bloccata.")
            }
        }
    }

    val copyFriendInvite: () -> Unit = invite@{
        if (copyingFriendInvite) return@invite
        val cert = effectivePhoneCert
        if (cert == null) {
            shareError = tr("Identità del dispositivo non ancora pronta.")
            return@invite
        }
        val keyCandidate = personalKeySaved?.takeIf {
            it.length >= 4 && !it.any { c -> c.isWhitespace() || c.isISOControl() }
        }
        val pinCandidate = phoneHostState.pairingCode.trim().takeIf {
            it.length >= 4 && !it.any { c -> c.isWhitespace() || c.isISOControl() }
        }
        val secret = keyCandidate ?: pinCandidate
        if (secret == null) {
            shareError = tr("Avvia prima la condivisione schermo o imposta una Chiave Personale in Avanzate.")
            return@invite
        }
        val accessMode = if (keyCandidate != null) "unattended" else "ask_approval"
        val port = phoneHostState.localPort.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
        val ipsSnapshot = localIps
        val signalingSnapshot = signalingServerSaved.takeIf { it.isNotBlank() }
        val nameSnapshot = deviceName
        val tagSnapshot = localUserTag

        copyInviteJob?.cancel()
        copyingFriendInvite = true
        shareError = null
        shareNotice = null

        copyInviteJob = scope.launch {
            try {
                val encodedUri = withContext(Dispatchers.IO) {
                    val refreshedIps = ipsSnapshot.ifEmpty { onDiscoverLocalIps() }
                    val tailscaleIp = refreshedIps.firstOrNull { isTailscaleCgnatIp(it) }
                    val lanIp = refreshedIps.firstOrNull { isPrivateLanIp(it) }
                    val veloxId = deriveVeloxId(cert)
                    val resolvedTag = tagSnapshot ?: VeloxPrefs.getOrCreateUserTag(context, cert, nameSnapshot)
                    encodeFriendCodeFfi(
                        FfiFriendInfo(
                            veloxId = veloxId,
                            userTag = resolvedTag,
                            name = nameSnapshot,
                            certSha256 = cert,
                            friendSecret = secret,
                            access = accessMode,
                            os = "android",
                            port = port.toUShort(),
                            lanIp = lanIp,
                            publicEndpoint = null,
                            tailscaleIp = tailscaleIp,
                            signalingServer = signalingSnapshot,
                            macAddress = null,
                        ),
                    )
                }
                val cb = context.getSystemService(ClipboardManager::class.java)
                try {
                    cb?.setPrimaryClip(ClipData.newPlainText("Velox Invite", encodedUri))
                    shareNotice = tr("Invito copiato negli appunti")
                } catch (_: RuntimeException) {
                    shareError = tr("Copia negli appunti bloccata.")
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: FfiException) {
                shareError = VeloxBridge.formatFfiError(e)
            } catch (e: LinkageError) {
                shareError = VeloxBridge.formatFfiError(e)
            } catch (e: RuntimeException) {
                shareError = VeloxBridge.formatFfiError(e)
            } finally {
                copyingFriendInvite = false
            }
        }
    }

    val savePersonalKeyFromPin: () -> Unit = {
        val trimmed = pinInput.trim()
        if (trimmed.isNotEmpty() && trimmed.length < 4) {
            keyError = tr("Usa almeno 4 caratteri (o lascia vuoto per rimuovere).")
            keyNotice = null
        } else if (trimmed.length > 64 || trimmed.any { it.isISOControl() }) {
            keyError = tr("Massimo 64 caratteri.")
            keyNotice = null
        } else {
            keyError = null
            val saved = VeloxPrefs.savePersonalAccessKey(context, trimmed.ifEmpty { null })
            personalKeySaved = saved
            VeloxScreenHostService.applyLiveAccessKey(saved)
            keyNotice = if (saved != null) tr("Chiave Personale salvata.") else tr("Chiave Personale rimossa.")
        }
    }

    val saveSignalingServer: () -> Unit = {
        val trimmed = signalingServerInput.trim()
        if (trimmed.isEmpty()) {
            signalingError = null
            VeloxPrefs.saveSignalingServer(context, "")
            signalingServerSaved = ""
            signalingServerInput = ""
            signalingNotice = tr("Server Signaling rimosso.")
        } else {
            val normalized = VeloxPrefs.normalizeSignalingServer(trimmed)
            if (normalized == null) {
                signalingError = tr("Indirizzo non valido (usa host:porta, senza spazi).")
                signalingNotice = null
            } else {
                signalingError = null
                val saved = VeloxPrefs.saveSignalingServer(context, normalized)
                signalingServerSaved = saved
                signalingServerInput = saved
                signalingNotice = trf("Signaling salvato: %s", saved)
            }
        }
    }

    val saveRelayServer: () -> Unit = {
        val trimmed = relayServerInput.trim()
        if (trimmed.isEmpty()) {
            relayError = null
            VeloxPrefs.saveRelayServer(context, "")
            relayServerSaved = ""
            relayServerInput = ""
            relayNotice = tr("Server Relay rimosso.")
        } else {
            val normalized = VeloxPrefs.normalizeRelayServer(trimmed)
            if (normalized == null) {
                relayError = tr("Indirizzo non valido (usa host:porta, es. relay.esempio.it:47988).")
                relayNotice = null
            } else {
                relayError = null
                val saved = VeloxPrefs.saveRelayServer(context, normalized)
                relayServerSaved = saved
                relayServerInput = saved
                relayNotice = trf("Relay salvato: %s", saved)
            }
        }
    }

    val saveTailscaleApiKey: () -> Unit = {
        val trimmed = tailscaleApiKeyInput.trim()
        if (trimmed.isNotEmpty() && trimmed.length < 8) {
            tailscaleKeyError = tr("Usa almeno 8 caratteri (o lascia vuoto per rimuovere).")
            tailscaleKeyNotice = null
        } else if (trimmed.length > 160 || trimmed.any { it.isISOControl() || it.isWhitespace() }) {
            tailscaleKeyError = tr("Chiave non valida (8–160 caratteri, senza spazi).")
            tailscaleKeyNotice = null
        } else {
            tailscaleKeyError = null
            val saved = VeloxPrefs.saveTailscaleApiKey(context, trimmed.ifEmpty { null })
            tailscaleApiKeySaved = saved
            tailscaleApiKeyInput = saved.orEmpty()
            tailscaleKeyNotice = if (saved != null) tr("API Key salvata · ricerca avviata") else tr("API Key rimossa.")
            refreshPeers(apiKeyOverride = saved)
        }
    }

    val saveGitHubToken: () -> Unit = {
        val trimmed = githubTokenInput.trim()
        if (trimmed.isNotEmpty() && trimmed.length < 8) {
            githubTokenError = tr("Usa almeno 8 caratteri (o lascia vuoto per rimuovere).")
            githubTokenNotice = null
        } else if (trimmed.length > 200 || trimmed.any { it.isISOControl() || it.isWhitespace() }) {
            githubTokenError = tr("Token non valido (8–200 caratteri, senza spazi).")
            githubTokenNotice = null
        } else {
            githubTokenError = null
            val saved = VeloxPrefs.saveGitHubToken(context, trimmed.ifEmpty { null })
            githubTokenSaved = saved
            githubTokenInput = saved.orEmpty()
            githubTokenNotice = if (saved != null) tr("Token salvato.") else tr("Token rimosso.")
            checkForAppUpdates(manual = false, tokenOverride = saved)
        }
    }

    val selfIpsSet = remember(localIps) { localIps.toSet() }

    LaunchedEffect(effectivePhoneCert, localVeloxIdUpper, localUserTag, selfIpsSet) {
        if (initialFriends != null) return@LaunchedEffect
        if (effectivePhoneCert == null && localVeloxIdUpper == null && localUserTag == null) {
            return@LaunchedEffect
        }
        val pruned = withContext(Dispatchers.IO) {
            VeloxPrefs.pruneSelfFromSavedDevices(
                context = context,
                selfCertSha256 = effectivePhoneCert,
                selfVeloxId = localVeloxIdUpper,
                selfUserTag = localUserTag,
                selfIps = selfIpsSet,
            )
        }
        if (pruned.size != friends.size) {
            friends = pruned
        }
        val filteredLivePeers = peers.filterNot { peer ->
            VeloxPrefs.isSelfDeviceIdentity(
                veloxId = peer.veloxId,
                userTag = peer.userTag,
                candidateIps = listOfNotNull(peer.ip, peer.lanIp),
                selfVeloxId = localVeloxIdUpper,
                selfCertSha256 = effectivePhoneCert,
                selfUserTag = localUserTag,
                selfIps = selfIpsSet,
            )
        }
        if (filteredLivePeers.size != peers.size) {
            peers = filteredLivePeers
        }
    }

    // Deduplicated & sorted "I miei dispositivi" (Online first — local LAN/TS OR global Cloud Presence!)
    val savedDevices = remember(
        friends,
        peers,
        cloudPresence,
        activeLang,
        localVeloxIdUpper,
        effectivePhoneCert,
        localUserTag,
        selfIpsSet,
    ) {
        val deduped = ArrayList<SavedFriend>(friends.size)
        val seenKeys = HashSet<String>()
        for (friend in friends) {
            if (VeloxPrefs.isLocalGuestInvite(friend)) continue
            if (VeloxPrefs.isSelfDeviceIdentity(
                    veloxId = friend.veloxId,
                    certSha256 = friend.certSha256,
                    userTag = friend.userTag,
                    candidateIps = emptyList(),
                    selfVeloxId = localVeloxIdUpper,
                    selfCertSha256 = effectivePhoneCert,
                    selfUserTag = localUserTag,
                    selfIps = emptySet(),
                )
            ) {
                continue
            }
            val idKey = friend.veloxId.lowercase(Locale.US)
            val certKey = friend.certSha256.lowercase(Locale.US)
            if (seenKeys.add("id:$idKey") && seenKeys.add("cert:$certKey")) {
                deduped.add(friend)
            }
        }
        deduped
            .map { friend ->
                val matched = findLivePeerForFriend(friend, peers)
                val localOnline = matched != null && (matched.veloxActive || matched.online)
                val cloudSummary = cloudPresence[friend.veloxId.trim().uppercase(Locale.US)]
                val cloudOnline = cloudSummary?.online == true
                val cleanDisplayName = matched?.name?.takeIf { !isRawIpv4String(it) }
                    ?: cloudSummary?.displayName?.takeIf { it.isNotBlank() && !isRawIpv4String(it) }
                    ?: friend.name.takeIf { it.isNotBlank() }
                    ?: tr("Dispositivo")
                SavedDeviceUiItem(
                    friend = friend,
                    displayName = cleanDisplayName,
                    isOnline = localOnline || cloudOnline,
                    livePeer = matched,
                )
            }
            .sortedWith(
                compareByDescending<SavedDeviceUiItem> { it.friend.isFavorite }
                    .thenByDescending { it.isOnline }
                    .thenBy { it.displayName.lowercase(Locale.ROOT) },
            )
    }

    val filteredSavedDevices = remember(savedDevices, searchQuery) {
        if (searchQuery.isBlank()) {
            savedDevices
        } else {
            savedDevices.filter { item ->
                TailscalePeerDiscovery.matchesDeviceSearch(
                    query = searchQuery,
                    name = item.displayName,
                    userTag = item.friend.userTag,
                )
            }
        }
    }

    // "Trovati in rete": ONLY active Velox devices not already in "I miei dispositivi"
    // (when user actively searches, also searches discovered/cached peers by name/tag)
    val visibleNetworkPeers = remember(
        peers,
        friends,
        searchQuery,
        localVeloxIdUpper,
        effectivePhoneCert,
        localUserTag,
        selfIpsSet,
    ) {
        val isSearching = searchQuery.isNotBlank()
        val seenKeys = HashSet<String>()
        peers
            .asSequence()
            .filterNot { peer ->
                VeloxPrefs.isSelfDeviceIdentity(
                    veloxId = peer.veloxId,
                    userTag = peer.userTag,
                    candidateIps = listOfNotNull(peer.ip, peer.lanIp),
                    selfVeloxId = localVeloxIdUpper,
                    selfCertSha256 = effectivePhoneCert,
                    selfUserTag = localUserTag,
                    selfIps = selfIpsSet,
                )
            }
            .filterNot { peer -> matchesAnySavedFriend(peer, friends) }
            .filter { peer ->
                if (!isSearching) {
                    peer.veloxActive
                } else {
                    TailscalePeerDiscovery.matchesDeviceSearch(
                        query = searchQuery,
                        name = peer.name,
                        userTag = peer.userTag,
                    )
                }
            }
            .filter { peer ->
                val dedupKey = peer.veloxId?.lowercase(Locale.US)
                    ?: peer.userTag?.lowercase(Locale.US)
                    ?: peer.ip.lowercase(Locale.US)
                seenKeys.add(dedupKey)
            }
            .sortedWith(
                compareByDescending<DiscoveredPeer> { it.veloxActive }
                    .thenByDescending { it.online }
                    .thenBy { it.name.lowercase(Locale.ROOT) },
            )
            .toList()
    }

    val visibleCloudPeers = remember(
        cloudSearchResults,
        friends,
        localUserTag,
        localVeloxIdUpper,
        effectivePhoneCert,
    ) {
        val seenIds = HashSet<String>()
        cloudSearchResults
            .asSequence()
            .filterNot { peer ->
                VeloxPrefs.isSelfDeviceIdentity(
                    veloxId = peer.veloxId,
                    certSha256 = peer.certSha256,
                    userTag = peer.userTag,
                    selfVeloxId = localVeloxIdUpper,
                    selfCertSha256 = effectivePhoneCert,
                    selfUserTag = localUserTag,
                )
            }
            .filterNot { peer ->
                friends.any { saved ->
                    saved.veloxId.equals(peer.veloxId, ignoreCase = true) ||
                        saved.certSha256.equals(peer.certSha256, ignoreCase = true) ||
                        (!saved.userTag.isNullOrBlank() && saved.userTag.equals(peer.userTag, ignoreCase = true))
                }
            }
            .filter { seenIds.add(it.veloxId.uppercase(Locale.US)) }
            .toList()
    }

    val detectedUniversalInput = remember(
        searchQuery,
        activeLang,
        localVeloxIdUpper,
        effectivePhoneCert,
        localUserTag,
        selfIpsSet,
    ) {
        detectUniversalConnectInput(searchQuery, strictHomeBarHeuristic = true)?.takeUnless { candidate ->
            candidate.kind != UniversalInputKind.ACCESS_CODE &&
                isSelfUniversalUri(
                    uri = candidate.normalizedValue,
                    selfVeloxId = localVeloxIdUpper,
                    selfCertSha256 = effectivePhoneCert,
                    selfUserTag = localUserTag,
                    selfIps = selfIpsSet,
                )
        }
    }

    val quickAddUserTag = remember(
        searchQuery,
        savedDevices,
        visibleNetworkPeers,
        visibleCloudPeers,
        localUserTag,
        detectedUniversalInput,
    ) {
        if (detectedUniversalInput != null) return@remember null
        val validTag = VeloxPrefs.sanitizeUserTag(searchQuery) ?: return@remember null
        if (localUserTag?.equals(validTag, ignoreCase = true) == true) return@remember null
        val existsInSaved = savedDevices.any {
            it.friend.userTag?.equals(validTag, ignoreCase = true) == true
        }
        val existsInNetwork = visibleNetworkPeers.any {
            it.userTag?.equals(validTag, ignoreCase = true) == true
        }
        val existsInCloud = visibleCloudPeers.any {
            it.userTag.equals(validTag, ignoreCase = true)
        }
        if (existsInSaved || existsInNetwork || existsInCloud) null else validTag
    }

    val canInitiateAction = diagState is DiagnosticsState.Ready &&
        !isConnecting &&
        pendingPairing == null &&
        searchingTagInFlight == null &&
        addingCloudPeerId == null
    val parsedManualEndpoint = remember(hostInput, portText) { extractHostAndPort(hostInput, portText) }

    // Auto-link in background Companion mode (0% video) once per launch when the remembered PC is online.
    LaunchedEffect(
        diagState,
        prefsLoaded,
        companionAutoLinkEnabled,
        companionAutoHostId,
        savedDevices,
        companionState,
        canInitiateAction,
        manualCompanionDisconnected,
    ) {
        if (!prefsLoaded ||
            !companionAutoLinkEnabled ||
            manualCompanionDisconnected ||
            !canInitiateAction ||
            companionState !is CompanionLinkState.Disconnected
        ) {
            return@LaunchedEffect
        }
        val onlineIdsLower = savedDevices
            .asSequence()
            .filter { it.isOnline && !isMobileOs(it.friend.os) }
            .map { it.friend.veloxId.trim().lowercase(Locale.US) }
            .toSet()
        val preferredFriend = CompanionSessionManager.resolvePreferredAutoLinkFriend(
            friends = savedDevices.map { it.friend },
            autoHostId = companionAutoHostId,
            onlineVeloxIdsLower = onlineIdsLower,
        ) ?: return@LaunchedEffect
        val targetId = preferredFriend.veloxId.trim()
        if (targetId.isEmpty()) return@LaunchedEffect
        if (autoCompanionTriggeredForId?.equals(targetId, ignoreCase = true) == true) {
            return@LaunchedEffect
        }
        val match = savedDevices.firstOrNull { item ->
            item.friend.veloxId.equals(targetId, ignoreCase = true) &&
                item.isOnline &&
                !isMobileOs(item.friend.os)
        } ?: return@LaunchedEffect
        autoCompanionTriggeredForId = targetId
        val livePeer = peers.firstOrNull { peerMatchesFriend(it, match.friend) }
        launchConnection(
            activeFriend = match.friend,
            manualEndpoint = null,
            targetCertPin = match.friend.certSha256,
            explicitPin = match.friend.friendSecret,
            deviceKey = "friend:${match.friend.veloxId}",
            extraLivePeer = livePeer,
            companionBackgroundMode = true,
        )
    }
    val homeScrollState = rememberScrollState()
    val activeShareUri = remember(hostActive, localIps, phoneHostState.pairingCode, phoneHostState.localPort) {
        if (!hostActive) null else localIps.firstOrNull()?.let { VeloxScreenHostService.buildPairingUri(it) }
    }

    // Remembered last non-null payloads so AnimatedVisibility exit transitions never flash empty
    var lastFeedback by remember { mutableStateOf<Pair<String, Boolean>?>(null) }
    val activeConnectError = connectError
    val activeHomeNotice = homeNotice
    val currentFeedback: Pair<String, Boolean>? = when {
        activeConnectError != null -> activeConnectError to true
        activeHomeNotice != null -> activeHomeNotice to false
        else -> null
    }
    if (currentFeedback != null) lastFeedback = currentFeedback

    var lastUpdateFeedback by remember { mutableStateOf<Pair<String, Boolean>?>(null) }
    val activeUpdateError = updateErrorText
    val activeUpdateStatus = updateStatusText
    val currentUpdateFeedback: Pair<String, Boolean>? = when {
        activeUpdateError != null -> activeUpdateError to true
        activeUpdateStatus != null -> activeUpdateStatus to false
        else -> null
    }
    if (currentUpdateFeedback != null) lastUpdateFeedback = currentUpdateFeedback

    var lastPendingCloudRequests by remember { mutableStateOf<List<PendingCloudFriendRequest>>(emptyList()) }
    if (pendingCloudRequests.isNotEmpty()) lastPendingCloudRequests = pendingCloudRequests

    var lastUniversalInput by remember { mutableStateOf<DetectedUniversalInput?>(null) }
    if (detectedUniversalInput != null) lastUniversalInput = detectedUniversalInput

    var lastQuickAddTag by remember { mutableStateOf<String?>(null) }
    if (quickAddUserTag != null) lastQuickAddTag = quickAddUserTag

    var lastCloudPeers by remember { mutableStateOf<List<CloudPeerSummary>>(emptyList()) }
    if (visibleCloudPeers.isNotEmpty()) lastCloudPeers = visibleCloudPeers

    BackHandler(enabled = showSettings) {
        showSettings = false
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .aetherGlassBackdrop(),
    ) {
        if (!showSettings) {
            Scaffold(
                modifier = Modifier.fillMaxSize(),
                containerColor = Color.Transparent,
                contentWindowInsets = WindowInsets.safeDrawing,
            ) { innerPadding ->
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(innerPadding)
                        .consumeWindowInsets(innerPadding)
                        .verticalScroll(homeScrollState)
                        .padding(horizontal = 18.dp, vertical = 16.dp),
                    contentAlignment = Alignment.TopCenter,
                ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .widthIn(max = 520.dp),
                    verticalArrangement = Arrangement.spacedBy(18.dp),
                ) {
                    // ZONA 1 — Header Minimale: Emblema + nome telefono + stato umano + Condividi / QR + Impostazioni
                    ZeroFrictionHeader(
                        deviceName = deviceName,
                        hostActive = hostActive,
                        diagState = diagState,
                        availableUpdateVersion = availableUpdate?.versionName,
                        updateDownloading = updateDownloading,
                        updateDownloadProgress = updateDownloadProgress,
                        onRetryCore = { retryCounter += 1 },
                        onOpenShareSheet = { showShareSheet = true },
                        onUpdateClick = { triggerUpdateInstall() },
                        onOpenSettings = { showSettings = true },
                    )

                    // ZONA 2 — Barra Unica "Cerca o Aggiungi" + QR 1-tap
                    SearchAndQrRow(
                        query = searchQuery,
                        focusRequester = searchFocusRequester,
                        onQueryChange = { searchQuery = it },
                        onClearQuery = { searchQuery = "" },
                        onQrClick = { showQrScanner = true },
                        onSearchAction = when {
                            detectedUniversalInput != null && canInitiateAction -> {
                                { handleUniversalConnectInput(detectedUniversalInput.normalizedValue) }
                            }
                            quickAddUserTag != null && canInitiateAction -> {
                                { startTagFriendRequestFromHome(quickAddUserTag) }
                            }
                            else -> null
                        },
                    )

                    // Compact 1-tap Aether Glass pills for Drop Chat & Unified Activity Feed
                    HomeDropActivityQuickStrip(
                        onOpenDrop = { dropActivityTab = DropActivityTab.DROP },
                        onOpenActivity = { dropActivityTab = DropActivityTab.ACTIVITY },
                    )

                    // Immediate friendly human progress status during active connection or tag search
                    AnimatedVisibility(
                        visible = (isConnecting || searchingTagInFlight != null) && pendingPairing == null,
                        enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        val liveStatusMessage = if (searchingTagInFlight != null) {
                            tr("Sto cercando il PC...")
                        } else {
                            tr("Connessione in corso...")
                        }
                        ActiveStatusStrip(message = liveStatusMessage)
                    }

                    // Discreet transient feedback toast (fade + scale)
                    AnimatedVisibility(
                        visible = currentFeedback != null,
                        enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        val shown = currentFeedback ?: lastFeedback
                        if (shown != null) {
                            FeedbackBanner(
                                message = shown.first,
                                isError = shown.second,
                                onDismiss = {
                                    if (shown.second) connectError = null else homeNotice = null
                                },
                            )
                        }
                    }

                    // Surface real updater errors / install status on Home so failures never disappear silently
                    AnimatedVisibility(
                        visible = currentUpdateFeedback != null,
                        enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        val shown = currentUpdateFeedback ?: lastUpdateFeedback
                        if (shown != null) {
                            FeedbackBanner(
                                message = shown.first,
                                isError = shown.second,
                                onDismiss = {
                                    if (shown.second) updateErrorText = null else updateStatusText = null
                                },
                            )
                        }
                    }

                    // Active background Phone Link / Companion banner (0% video, survives screen lock)
                    AnimatedVisibility(
                        visible = companionState !is CompanionLinkState.Disconnected,
                        enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        val shownCompanion = companionState
                        if (shownCompanion !is CompanionLinkState.Disconnected) {
                            CompanionStatusCard(
                                state = shownCompanion,
                                onOpenScreen = {
                                    val promoted = CompanionSessionManager.promoteToInteractive(
                                        FfiAetherRemoteInputMode.FULL_STREAM,
                                    )
                                    if (promoted != null) {
                                        onPromoteCompanionToSession(promoted)
                                    }
                                },
                                onOpenController = {
                                    val promoted = CompanionSessionManager.promoteToInteractive(
                                        FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                                    )
                                    if (promoted != null) {
                                        onPromoteCompanionToSession(promoted)
                                    }
                                },
                                onOpenDrop = {
                                    dropActivityTab = DropActivityTab.DROP
                                },
                                onDisconnect = {
                                    manualCompanionDisconnected = true
                                    activeConnectJob?.cancel()
                                    CompanionSessionManager.disconnect(context)
                                    homeNotice = tr("Telefono scollegato dal PC")
                                },
                            )
                        }
                    }

                    // Android Share Sheet pending payload banner
                    AnimatedVisibility(
                        visible = pendingShareUris.isNotEmpty() || !pendingShareText.isNullOrBlank(),
                        enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        PendingShareBanner(
                            pendingFileCount = pendingShareUris.size,
                            isUrl = pendingShareUris.isEmpty() && pendingShareHasValidUrl,
                            onDismiss = { PendingShareBridge.clearAll() },
                        )
                    }

                    // Persistent incoming Cloud Friend Requests banner at top of Home
                    AnimatedVisibility(
                        visible = pendingCloudRequests.isNotEmpty(),
                        enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        val shownRequests = pendingCloudRequests.ifEmpty { lastPendingCloudRequests }
                        if (shownRequests.isNotEmpty()) {
                            PendingCloudFriendRequestsCard(
                                requests = shownRequests,
                                respondingRequestId = respondingCloudRequestId,
                                onAcceptUnattended = { req ->
                                    respondToCloudFriendRequest(req, accepted = true, access = "unattended")
                                },
                                onAcceptAskApproval = { req ->
                                    respondToCloudFriendRequest(req, accepted = true, access = "ask_approval")
                                },
                                onReject = { req ->
                                    respondToCloudFriendRequest(req, accepted = false)
                                },
                            )
                        }
                    }

                    // 1-tap Connect from pasted Access Code (XXXX-XXXX) or velox:// link
                    val universalInput = detectedUniversalInput
                    AnimatedVisibility(
                        visible = universalInput != null,
                        enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        val shownUniversal = universalInput ?: lastUniversalInput
                        if (shownUniversal != null) {
                            UniversalConnectCard(
                                input = shownUniversal,
                                isConnectingThis = isConnecting && connectingDeviceKey?.startsWith("code:") == true,
                                enabled = canInitiateAction,
                                onConnectClick = { handleUniversalConnectInput(shownUniversal.normalizedValue) },
                            )
                        }
                    }

                    // Worldwide search results ("Trovati nel mondo")
                    AnimatedVisibility(
                        visible = cloudSearching || visibleCloudPeers.isNotEmpty(),
                        enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        val shownCloudPeers = visibleCloudPeers.ifEmpty {
                            if (cloudSearching) emptyList() else lastCloudPeers
                        }
                        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                            SectionHeaderRow(
                                title = tr("Trovati nel mondo"),
                                showRefresh = cloudSearching,
                                isRefreshing = cloudSearching,
                                onRefreshClick = {},
                            )
                            if (shownCloudPeers.isNotEmpty()) {
                                for (cloudPeer in shownCloudPeers) {
                                    key("cloud_${cloudPeer.veloxId}") {
                                        CloudPeerSearchCard(
                                            peer = cloudPeer,
                                            isAdding = addingCloudPeerId == cloudPeer.veloxId,
                                            enabled = canInitiateAction,
                                            onAddClick = { sendCloudFriendRequestToPeer(cloudPeer) },
                                        )
                                    }
                                }
                            } else if (cloudSearching) {
                                Surface(
                                    modifier = Modifier.fillMaxWidth(),
                                    shape = AetherCardShape,
                                    color = VeloxColors.GlassBase.copy(alpha = 0.68f),
                                    border = BorderStroke(1.dp, GlassCardBorderBrush),
                                ) {
                                    Text(
                                        text = tr("Sto cercando il PC..."),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = VeloxColors.TextSecondary,
                                        modifier = Modifier
                                            .background(FluentGlassFillBrush)
                                            .padding(horizontal = 16.dp, vertical = 14.dp),
                                    )
                                }
                            }
                        }
                    }

                    // ZONA 3 — Lista Dispositivi Ariosa (4 elementi) oppure Empty State Guidato
                    val hasAnySaved = savedDevices.isNotEmpty()
                    val hasAnyFilteredSaved = filteredSavedDevices.isNotEmpty()
                    val hasAnyNetwork = visibleNetworkPeers.isNotEmpty()
                    val hasAnyCloud = visibleCloudPeers.isNotEmpty() || cloudSearching

                    if (!hasAnySaved && !hasAnyNetwork && !hasAnyCloud && universalInput == null && searchQuery.isBlank()) {
                        EmptyDevicesState(
                            isScanning = peersLoading,
                            onScanQrClick = { showQrScanner = true },
                            onFindFriendClick = {
                                runCatching { searchFocusRequester.requestFocus() }
                                keyboardController?.show()
                            },
                        )
                    } else if (searchQuery.isNotBlank() &&
                        !hasAnyFilteredSaved &&
                        !hasAnyNetwork &&
                        !hasAnyCloud &&
                        universalInput == null &&
                        quickAddUserTag == null
                    ) {
                        EmptySearchState(
                            query = searchQuery,
                            onClearSearch = { searchQuery = "" },
                        )
                    } else {
                        AnimatedVisibility(
                            visible = quickAddUserTag != null,
                            enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                            exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                        ) {
                            val shownTag = quickAddUserTag ?: lastQuickAddTag
                            if (shownTag != null) {
                                SearchTagRequestCard(
                                    tag = shownTag,
                                    isSearching = searchingTagInFlight?.equals(shownTag, ignoreCase = true) == true,
                                    enabled = canInitiateAction,
                                    onSendRequest = { startTagFriendRequestFromHome(shownTag) },
                                )
                            }
                        }

                        if (hasAnyFilteredSaved) {
                            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                SectionHeaderRow(title = tr("I miei dispositivi"))
                                for (item in filteredSavedDevices) {
                                    key("saved_${item.friend.veloxId}") {
                                        val itemKey = "friend:${item.friend.veloxId}"
                                        val isMobileDevice = isMobileOs(item.friend.os)
                                        val canWakeOffline = !item.isOnline &&
                                            VeloxPrefs.normalizeMacAddress(item.friend.macAddress) != null
                                        val livePeer = item.livePeer
                                        val netBadge = when {
                                            livePeer != null && isPrivateLanIp(livePeer.ip) -> "LAN"
                                            livePeer != null && isTailscaleCgnatIp(livePeer.ip) -> "TS"
                                            livePeer?.lanIp?.let { isPrivateLanIp(it) } == true -> "LAN"
                                            else -> null
                                        }
                                        val isCompanionLinkedThis = (companionState as? CompanionLinkState.Connected)
                                            ?.let { c ->
                                                !c.session.isClosed &&
                                                    c.session.disconnectReason.value == null &&
                                                    c.hostVeloxId.equals(item.friend.veloxId, ignoreCase = true)
                                            } == true
                                        DeviceHomeCard(
                                            name = item.displayName,
                                            isMobile = isMobileDevice,
                                            isOnline = item.isOnline || isCompanionLinkedThis,
                                            isFavorite = item.friend.isFavorite,
                                            onToggleFavoriteClick = {
                                                val fid = item.friend.veloxId
                                                scope.launch {
                                                    val nowFav = withContext(Dispatchers.IO) {
                                                        VeloxPrefs.toggleFavoriteFriend(context, fid)
                                                    }
                                                    friends = withContext(Dispatchers.IO) {
                                                        VeloxPrefs.getSavedFriends(context)
                                                    }
                                                    homeNotice = if (nowFav) {
                                                        trf("★ %s aggiunto ai Preferiti", item.displayName)
                                                    } else {
                                                        trf("%s rimosso dai Preferiti", item.displayName)
                                                    }
                                                }
                                            },
                                            rttMs = livePeer?.rttMs,
                                            networkBadge = netBadge,
                                            batteryPct = livePeer?.batteryPct,
                                            charging = livePeer?.charging == true,
                                            isConnectingThis = isConnecting && connectingDeviceKey == itemKey,
                                            isWakingThis = wakingDeviceKey == itemKey,
                                            isCompanionLinkedThis = isCompanionLinkedThis,
                                            connectEnabled = canInitiateAction,
                                            onConnectClick = {
                                                if (isCompanionLinkedThis) {
                                                    val promoted = CompanionSessionManager.promoteToInteractive(
                                                        FfiAetherRemoteInputMode.FULL_STREAM,
                                                    )
                                                    if (promoted != null) {
                                                        onPromoteCompanionToSession(promoted)
                                                        return@DeviceHomeCard
                                                    }
                                                }
                                                launchConnection(
                                                    activeFriend = item.friend,
                                                    manualEndpoint = null,
                                                    targetCertPin = item.friend.certSha256,
                                                    explicitPin = item.friend.friendSecret,
                                                    deviceKey = itemKey,
                                                    extraLivePeer = livePeer,
                                                )
                                            },
                                            onCompanionClick = if ((item.isOnline || isCompanionLinkedThis) && !isMobileDevice) {
                                                {
                                                    if (isCompanionLinkedThis) {
                                                        manualCompanionDisconnected = true
                                                        CompanionSessionManager.disconnect(context)
                                                        homeNotice = tr("Telefono scollegato dal PC")
                                                    } else {
                                                        if (!VeloxPrefs.isPhoneLinkOnboardingDone(context) &&
                                                            !PhoneLinkPermissionsSnapshot.capture(context).allCoreGranted
                                                        ) {
                                                            showPhoneLinkSetupSheet = true
                                                        }
                                                        launchConnection(
                                                            activeFriend = item.friend,
                                                            manualEndpoint = null,
                                                            targetCertPin = item.friend.certSha256,
                                                            explicitPin = item.friend.friendSecret,
                                                            deviceKey = itemKey,
                                                            extraLivePeer = livePeer,
                                                            companionBackgroundMode = true,
                                                        )
                                                    }
                                                }
                                            } else {
                                                null
                                            },
                                            onControllerClick = if ((item.isOnline || isCompanionLinkedThis) && !isMobileDevice) {
                                                {
                                                    if (isCompanionLinkedThis) {
                                                        val promoted = CompanionSessionManager.promoteToInteractive(
                                                            FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                                                        )
                                                        if (promoted != null) {
                                                            onPromoteCompanionToSession(promoted)
                                                            return@DeviceHomeCard
                                                        }
                                                    }
                                                    launchConnection(
                                                        activeFriend = item.friend,
                                                        manualEndpoint = null,
                                                        targetCertPin = item.friend.certSha256,
                                                        explicitPin = item.friend.friendSecret,
                                                        deviceKey = itemKey,
                                                        extraLivePeer = livePeer,
                                                        initialRemoteMode = FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                                                    )
                                                }
                                            } else {
                                                null
                                            },
                                            onWakeClick = if (canWakeOffline && !isCompanionLinkedThis) {
                                                { triggerWakeOnLan(item.friend) }
                                            } else {
                                                null
                                            },
                                            onRemoveClick = { pendingDeleteFriend = item.friend },
                                        )
                                    }
                                }
                            }
                        }

                        if (hasAnyNetwork || searchQuery.isBlank()) {
                            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                SectionHeaderRow(
                                    title = tr("Trovati in rete"),
                                    showRefresh = true,
                                    isRefreshing = peersLoading,
                                    onRefreshClick = { refreshPeers() },
                                )
                                if (hasAnyNetwork) {
                                    for (peer in visibleNetworkPeers) {
                                        key("peer_${peer.veloxId ?: peer.ip}") {
                                            val peerKey = "peer:${peer.ip}"
                                            val isPeerMobile = isMobileOs(peer.os)
                                            val isPeerOnline = peer.veloxActive || peer.online
                                            val peerNetBadge = when {
                                                isPrivateLanIp(peer.ip) -> "LAN"
                                                isTailscaleCgnatIp(peer.ip) -> "TS"
                                                peer.lanIp?.let { isPrivateLanIp(it) } == true -> "LAN"
                                                else -> null
                                            }
                                            val isPeerCompanionLinked = (companionState as? CompanionLinkState.Connected)
                                                ?.let { c ->
                                                    !c.session.isClosed &&
                                                        c.session.disconnectReason.value == null &&
                                                        !peer.veloxId.isNullOrBlank() &&
                                                        c.hostVeloxId.equals(peer.veloxId, ignoreCase = true)
                                                } == true
                                            DeviceHomeCard(
                                                name = peer.name,
                                                isMobile = isPeerMobile,
                                                isOnline = isPeerOnline || isPeerCompanionLinked,
                                                rttMs = peer.rttMs,
                                                networkBadge = peerNetBadge,
                                                batteryPct = peer.batteryPct,
                                                charging = peer.charging,
                                                isConnectingThis = isConnecting && connectingDeviceKey == peerKey,
                                                isCompanionLinkedThis = isPeerCompanionLinked,
                                                connectEnabled = canInitiateAction,
                                                onConnectClick = {
                                                    if (isPeerCompanionLinked) {
                                                        val promoted = CompanionSessionManager.promoteToInteractive(
                                                            FfiAetherRemoteInputMode.FULL_STREAM,
                                                        )
                                                        if (promoted != null) {
                                                            onPromoteCompanionToSession(promoted)
                                                            return@DeviceHomeCard
                                                        }
                                                    }
                                                    handlePeerConnectTap(peer)
                                                },
                                                onCompanionClick = if ((isPeerOnline || isPeerCompanionLinked) && !isPeerMobile) {
                                                    {
                                                        if (isPeerCompanionLinked) {
                                                            manualCompanionDisconnected = true
                                                            CompanionSessionManager.disconnect(context)
                                                            homeNotice = tr("Telefono scollegato dal PC")
                                                        } else {
                                                            if (!VeloxPrefs.isPhoneLinkOnboardingDone(context) &&
                                                                !PhoneLinkPermissionsSnapshot.capture(context).allCoreGranted
                                                            ) {
                                                                showPhoneLinkSetupSheet = true
                                                            }
                                                            handlePeerConnectTap(
                                                                peer = peer,
                                                                companionBackgroundMode = true,
                                                            )
                                                        }
                                                    }
                                                } else {
                                                    null
                                                },
                                                onControllerClick = if ((isPeerOnline || isPeerCompanionLinked) && !isPeerMobile) {
                                                    {
                                                        if (isPeerCompanionLinked) {
                                                            val promoted = CompanionSessionManager.promoteToInteractive(
                                                                FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                                                            )
                                                            if (promoted != null) {
                                                                onPromoteCompanionToSession(promoted)
                                                                return@DeviceHomeCard
                                                            }
                                                        }
                                                        handlePeerConnectTap(
                                                            peer = peer,
                                                            initialRemoteMode = FfiAetherRemoteInputMode.TOUCHPAD_ONLY,
                                                        )
                                                    }
                                                } else {
                                                    null
                                                },
                                                onRemoveClick = null,
                                            )
                                        }
                                    }
                                } else {
                                    Surface(
                                        modifier = Modifier.fillMaxWidth(),
                                        shape = AetherCardShape,
                                        color = VeloxColors.GlassBase.copy(alpha = 0.66f),
                                        border = BorderStroke(1.dp, GlassCardBorderBrush),
                                    ) {
                                        Text(
                                            text = if (peersLoading) {
                                                tr("Sto cercando il PC...")
                                            } else {
                                                tr("Nessun altro PC attivo trovato. Apri Velox sul PC o inquadra il QR.")
                                            },
                                            style = MaterialTheme.typography.bodySmall,
                                            color = VeloxColors.TextSecondary,
                                            modifier = Modifier
                                                .background(FluentGlassFillBrush)
                                                .padding(horizontal = 16.dp, vertical = 14.dp),
                                        )
                                    }
                                }
                            }
                        }
                    }

                    Spacer(modifier = Modifier.height(14.dp))
                }
            }
        }
        } else {
            SettingsOverlayScreen(
                settingsNotice = homeNotice,
                onDismissSettingsNotice = { homeNotice = null },
                deviceName = deviceName,
                onEditDeviceNameClick = { showEditDeviceNameDialog = true },
                hostActive = hostActive,
                phoneHostState = phoneHostState,
                isA11yEnabled = isA11yEnabled,
                shareNotice = shareNotice,
                shareError = shareError,
                copyingFriendInvite = copyingFriendInvite,
                onStartShare = startShareFlow,
                onStopShare = {
                    shareNotice = null
                    shareError = null
                    VeloxScreenHostService.stopHost(context)
                },
                onOpenAccessibility = openAccessibility,
                onOpenPhoneLinkSetup = { showPhoneLinkSetupSheet = true },
                companionAutoLinkEnabled = companionAutoLinkEnabled,
                onToggleCompanionAutoLink = { enabled ->
                    companionAutoLinkEnabled = enabled
                    if (enabled) {
                        manualCompanionDisconnected = false
                        autoCompanionTriggeredForId = null
                    }
                    scope.launch(Dispatchers.IO) {
                        val appCtx = context.applicationContext ?: context
                        VeloxPrefs.setCompanionAutoLinkEnabled(appCtx, enabled)
                    }
                },
                pcToPhoneNotificationsEnabled = pcToPhoneNotificationsEnabled,
                onTogglePcToPhoneNotifications = { enabled ->
                    pcToPhoneNotificationsEnabled = enabled
                    scope.launch(Dispatchers.IO) {
                        val appCtx = context.applicationContext ?: context
                        VeloxPrefs.setPcToPhoneNotificationsEnabled(appCtx, enabled)
                    }
                },
                veloxDriveEnabled = veloxDriveEnabled,
                onToggleVeloxDrive = { enabled ->
                    veloxDriveEnabled = enabled
                    scope.launch(Dispatchers.IO) {
                        val appCtx = context.applicationContext ?: context
                        VeloxPrefs.setVeloxDriveEnabled(appCtx, enabled)
                        if (enabled) {
                            ActiveClientSession.currentOrCompanion?.triggerVeloxDriveSyncNow()
                        }
                    }
                },
                onSyncVeloxDriveNow = {
                    val live = ActiveClientSession.currentOrCompanion
                    if (live != null) {
                        if (!veloxDriveEnabled) {
                            veloxDriveEnabled = true
                            scope.launch(Dispatchers.IO) {
                                val appCtx = context.applicationContext ?: context
                                VeloxPrefs.setVeloxDriveEnabled(appCtx, true)
                                live.triggerVeloxDriveSyncNow()
                            }
                        } else {
                            live.triggerVeloxDriveSyncNow()
                        }
                        homeNotice = tr("Sincronizzazione Velox Drive avviata")
                    } else {
                        homeNotice = tr("Collega prima un PC per sincronizzare Velox Drive.")
                    }
                },
                notificationBridgeEnabled = notificationBridgeEnabled,
                isNotifListenerGranted = isNotifListenerGranted,
                onToggleNotificationBridge = { enabled ->
                    notificationBridgeEnabled = enabled
                    scope.launch(Dispatchers.IO) {
                        val appCtx = context.applicationContext ?: context
                        VeloxPrefs.setNotificationBridgeEnabled(appCtx, enabled)
                        if (!enabled) {
                            VeloxNotificationBridgeBus.clearIfDisabled()
                        }
                    }
                },
                onOpenNotificationListenerSettings = openNotificationListenerSettings,
                hasPhotosPermission = hasPhotosPerm,
                hasSmsPermission = hasSmsPerm,
                hasContactsPermission = hasContactsPerm,
                hasDndPolicyPermission = hasDndPolicyPerm,
                onRequestPhotosPermission = requestPhotosPermission,
                onRequestSmsPermission = requestSmsPermission,
                onRequestContactsPermission = requestContactsPermission,
                onRequestDndPolicyPermission = requestDndPolicyPermission,
                onCopyShareUri = copyShareUri,
                onCopyFriendInvite = copyFriendInvite,
                installedVersion = installedVersion,
                availableUpdate = availableUpdate,
                updateChecking = updateChecking,
                updateDownloading = updateDownloading,
                updateDownloadProgress = updateDownloadProgress,
                updateStatusText = updateStatusText ?: updateCheckNotice?.takeUnless { updateCheckIsError },
                updateErrorText = updateErrorText ?: updateCheckNotice?.takeIf { updateCheckIsError },
                onCheckUpdates = { checkForAppUpdates(manual = true) },
                onInstallUpdate = { triggerUpdateInstall() },
                showAdvanced = showAdvanced,
                onToggleAdvanced = { showAdvanced = !showAdvanced },
                selectedProfile = selectedProfile,
                onSelectProfile = { selectedProfileName = it.name },
                selectedCodec = selectedCodec,
                onSelectCodec = { codec ->
                    selectedCodecName = codec.name
                    val prefVal = when (codec) {
                        FfiCodec.HEVC -> VeloxPrefs.CODEC_HEVC
                        FfiCodec.AV1 -> VeloxPrefs.CODEC_AV1
                        FfiCodec.H264 -> VeloxPrefs.CODEC_H264
                    }
                    scope.launch(Dispatchers.IO) { VeloxPrefs.savePreferredCodec(context, prefVal) }
                },
                statsHudEnabled = statsHudEnabled,
                onToggleStatsHud = { enabled ->
                    statsHudEnabled = enabled
                    scope.launch(Dispatchers.IO) { VeloxPrefs.setStatsHudEnabled(context, enabled) }
                },
                sharpChroma444Enabled = sharpChroma444Enabled,
                onToggleSharpChroma444 = { enabled ->
                    sharpChroma444Enabled = enabled
                    scope.launch(Dispatchers.IO) { VeloxPrefs.setSharpChroma444Enabled(context, enabled) }
                },
                cloudSignalingEnabled = cloudSignalingEnabled,
                onToggleCloudSignaling = { enabled ->
                    cloudSignalingEnabled = enabled
                    scope.launch(Dispatchers.IO) {
                        val appCtx = context.applicationContext ?: context
                        VeloxPrefs.setCloudSignalingEnabled(appCtx, enabled)
                        if (!enabled) {
                            val cert = effectivePhoneCert?.trim()?.takeIf { it.length == 64 }
                                ?: VeloxPrefs.getPhoneHostCertSha256(appCtx)
                            val vid = cert?.let {
                                try {
                                    deriveVeloxId(it)
                                } catch (_: LinkageError) {
                                    null
                                } catch (_: RuntimeException) {
                                    null
                                }
                            }
                            if (!vid.isNullOrBlank()) {
                                val tok = VeloxPrefs.getOrCreateCloudOwnerToken(appCtx)
                                CloudSignalingClient.unregister(cloudSignalingUrl, vid, tok)
                            }
                        }
                    }
                    if (!enabled) {
                        cloudPresence = emptyMap()
                        cloudSearchResults = emptyList()
                    }
                },
                hostInput = hostInput,
                onHostInputChange = { next ->
                    val cleaned = next.replace("\r", "").replace("\n", "")
                    hostInput = cleaned
                    manualNotice = null
                    if (cleaned.trim().startsWith(PAIRING_URI_SCHEME, ignoreCase = true)) {
                        tryAutoParseManualUri(cleaned)
                    }
                },
                pinInput = pinInput,
                onPinInputChange = { next ->
                    val cleaned = next.replace("\r", "").replace("\n", "")
                    pinInput = cleaned
                    keyError = null
                    keyNotice = null
                    if (cleaned.trim().startsWith(PAIRING_URI_SCHEME, ignoreCase = true)) {
                        tryAutoParseManualUri(cleaned)
                    }
                },
                portText = portText,
                onPortTextChange = { raw ->
                    portText = raw.filter { it.isDigit() }.take(5)
                },
                manualNotice = manualNotice,
                keyNotice = keyNotice,
                keyError = keyError,
                canManualConnect = canInitiateAction && parsedManualEndpoint != null,
                onSavePersonalKey = savePersonalKeyFromPin,
                onManualConnect = {
                    val endpoint = parsedManualEndpoint ?: return@SettingsOverlayScreen
                    showSettings = false
                    launchConnection(
                        activeFriend = null,
                        manualEndpoint = endpoint,
                        targetCertPin = certPin,
                        explicitPin = pinInput,
                    )
                },
                localUserTag = localUserTag,
                onCopyUserTag = copyLocalUserTag,
                onEditUserTag = { showEditUsernameDialog = true },
                onAddByTagClick = {
                    prefilledFriendInput = ""
                    showAddFriendDialog = true
                },
                signalingServerInput = signalingServerInput,
                onSignalingInputChange = {
                    signalingServerInput = it.replace("\r", "").replace("\n", "")
                    signalingError = null
                    signalingNotice = null
                },
                signalingNotice = signalingNotice,
                signalingError = signalingError,
                onSaveSignalingServer = saveSignalingServer,
                relayServerInput = relayServerInput,
                onRelayInputChange = {
                    relayServerInput = it.replace("\r", "").replace("\n", "")
                    relayError = null
                    relayNotice = null
                },
                relayNotice = relayNotice,
                relayError = relayError,
                onSaveRelayServer = saveRelayServer,
                tailscaleApiKeyInput = tailscaleApiKeyInput,
                onTailscaleKeyChange = {
                    tailscaleApiKeyInput = it.replace("\r", "").replace("\n", "")
                    tailscaleKeyError = null
                    tailscaleKeyNotice = null
                },
                tailscaleKeyNotice = tailscaleKeyNotice,
                tailscaleKeyError = tailscaleKeyError,
                onSaveTailscaleKey = saveTailscaleApiKey,
                githubTokenInput = githubTokenInput,
                onGitHubTokenChange = {
                    githubTokenInput = it.replace("\r", "").replace("\n", "")
                    githubTokenError = null
                    githubTokenNotice = null
                },
                githubTokenNotice = githubTokenNotice,
                githubTokenError = githubTokenError,
                onSaveGitHubToken = saveGitHubToken,
                certPin = certPin,
                onClearCertPin = { certPin = null },
                diagState = diagState,
                isTesting = isTesting,
                selfTestResult = selfTestResult,
                onRunSelfTest = {
                    if (isTesting || diagState !is DiagnosticsState.Ready) return@SettingsOverlayScreen
                    isTesting = true
                    scope.launch {
                        try {
                            selfTestResult = withContext(Dispatchers.IO) {
                                onRunSelfTest(SELF_TEST_BYTES)
                            }
                        } finally {
                            isTesting = false
                        }
                    }
                },
                onClose = { showSettings = false },
            )
        }
    }

    // Condividi / QR Sheet (Tag #XXXXX + Share Phone + QR + Code Entry)
    if (showShareSheet) {
        ShareAndQrSheet(
            deviceName = deviceName,
            userTag = localUserTag,
            hostActive = hostActive,
            shareUri = activeShareUri,
            pairingCode = phoneHostState.pairingCode,
            isA11yEnabled = isA11yEnabled,
            shareNotice = shareNotice,
            shareError = shareError,
            copyingFriendInvite = copyingFriendInvite,
            onCopyTag = copyLocalUserTag,
            onEditTag = {
                showShareSheet = false
                showEditUsernameDialog = true
            },
            onStartShare = startShareFlow,
            onStopShare = {
                shareNotice = null
                shareError = null
                VeloxScreenHostService.stopHost(context)
            },
            onCopyShareUri = copyShareUri,
            onCopyFriendInvite = copyFriendInvite,
            onOpenAccessibility = openAccessibility,
            onOpenQrScanner = {
                showShareSheet = false
                showQrScanner = true
            },
            onOpenConnectCode = {
                showShareSheet = false
                showConnectCodeDialog = true
            },
            onDismiss = { showShareSheet = false },
        )
    }

    // Unified Drop Chat & Activity Feed Bottom Sheet
    val homeDropActivityTab = dropActivityTab
    if (homeDropActivityTab != null) {
        DropAndActivitySheet(
            initialTab = homeDropActivityTab,
            activeSession = liveCompanionSession,
            onDismiss = { dropActivityTab = null },
        )
    }

    // Guided Windows Phone Link ("Collegamento al Telefono") Onboarding & Setup Sheet
    if (showPhoneLinkSetupSheet) {
        PhoneLinkSetupSheet(
            onDismiss = { showPhoneLinkSetupSheet = false },
            onPermissionsUpdated = { snap ->
                hasPhotosPerm = snap.galleryGranted
                hasSmsPerm = PhoneDataBridge.hasSmsPermission(context)
                hasContactsPerm = PhoneDataBridge.hasContactsPermission(context)
                isNotifListenerGranted = snap.notificationListenerEnabled
                notificationBridgeEnabled = VeloxPrefs.isNotificationBridgeEnabled(context)
            },
        )
    }

    // QR Code Scanner Modal
    if (showQrScanner) {
        QrScannerDialog(
            onQrScanned = { scanned ->
                showQrScanner = false
                handleScannedQrUri(scanned)
            },
            onDismiss = { showQrScanner = false },
        )
    }

    // Connect by 8-char Access Code or velox:// link Dialog
    if (showConnectCodeDialog) {
        ConnectByCodeDialog(
            enabled = canInitiateAction,
            onDismiss = { showConnectCodeDialog = false },
            onConnectInput = { rawInput ->
                showConnectCodeDialog = false
                handleUniversalConnectInput(rawInput)
            },
        )
    }

    // Waiting for PC confirmation dialog (1-tap network pair, tag request & QR pair)
    val activePairing = pendingPairing
    if (activePairing != null) {
        WaitingForPcApprovalDialog(
            pairing = activePairing,
            onCancel = {
                pairingJob?.cancel()
                pendingPairing = null
                searchingTagInFlight = null
            },
        )
    }

    // Confirm remove saved device dialog
    val toDelete = pendingDeleteFriend
    if (toDelete != null) {
        AlertDialog(
            onDismissRequest = { pendingDeleteFriend = null },
            containerColor = VeloxColors.SlateSurface,
            titleContentColor = VeloxColors.TextPrimary,
            textContentColor = VeloxColors.TextSecondary,
            shape = AetherCardShape,
            title = {
                Text(
                    text = tr("Rimuovere dispositivo?"),
                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                )
            },
            text = {
                Text(
                    text = trf("Vuoi rimuovere «%s» dai tuoi dispositivi salvati?", toDelete.name),
                    style = MaterialTheme.typography.bodyMedium,
                    color = VeloxColors.TextSecondary,
                )
            },
            confirmButton = {
                Button(
                    onClick = {
                        pendingDeleteFriend = null
                        removeFriend(toDelete)
                    },
                    modifier = Modifier.heightIn(min = 44.dp),
                    shape = AetherPillShape,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VeloxColors.Rose,
                        contentColor = VeloxColors.CyanDeep,
                    ),
                ) {
                    Text(tr("Rimuovi"), style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold))
                }
            },
            dismissButton = {
                TextButton(
                    onClick = { pendingDeleteFriend = null },
                    modifier = Modifier.heightIn(min = 44.dp),
                ) {
                    Text(tr("Annulla"), color = VeloxColors.TextSecondary)
                }
            },
        )
    }

    // Edit Device Name Dialog (Impostazioni -> Generale)
    if (showEditDeviceNameDialog) {
        EditDeviceNameDialog(
            currentName = deviceName,
            onDismiss = { showEditDeviceNameDialog = false },
            onSave = { rawName ->
                showEditDeviceNameDialog = false
                scope.launch {
                    val saved = withContext(Dispatchers.IO) {
                        VeloxPrefs.setDeviceName(context, rawName)
                    }
                    deviceName = saved
                    homeNotice = trf("Nome dispositivo aggiornato: %s", saved)
                }
            },
        )
    }

    // Edit Username#12345 Tag Dialog (Impostazioni -> Avanzate)
    if (showEditUsernameDialog) {
        EditUsernameDialog(
            currentTag = localUserTag.orEmpty(),
            effectiveCertSha256 = effectivePhoneCert.orEmpty(),
            onDismiss = { showEditUsernameDialog = false },
            onTagUpdated = { newTag ->
                localUserTag = newTag
                showEditUsernameDialog = false
                homeNotice = trf("Tag aggiornato: %s", newTag)
            },
        )
    }

    // Add Friend by Tag or legacy link Dialog (Impostazioni -> Avanzate or external velox://friend? deep link)
    if (showAddFriendDialog) {
        AddFriendDialog(
            initialInput = prefilledFriendInput,
            localUserTag = localUserTag,
            localDeviceName = deviceName,
            effectiveCertSha256 = effectivePhoneCert,
            localPhonePort = phoneHostState.localPort.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT,
            cachedPeers = peers,
            globalSignalingServer = signalingServerSaved,
            cloudSignalingEnabled = cloudSignalingEnabled,
            cloudSignalingUrl = cloudSignalingUrl,
            onDiscoverLocalIps = onDiscoverLocalIps,
            onDismiss = {
                showAddFriendDialog = false
                prefilledFriendInput = ""
            },
            onCloudRequestSent = { banner ->
                showAddFriendDialog = false
                prefilledFriendInput = ""
                homeNotice = banner
            },
            onSaveFriend = { friend, inboundGrant, banner ->
                showAddFriendDialog = false
                prefilledFriendInput = ""
                scope.launch {
                    val selfIdentity = resolveSelfDeviceIdentity(
                        appContext = context.applicationContext ?: context,
                        knownCertSha256 = effectivePhoneCert,
                        knownVeloxId = localVeloxIdUpper,
                        knownUserTag = localUserTag,
                        onDiscoverLocalIps = onDiscoverLocalIps,
                    )
                    if (VeloxPrefs.isSelfDeviceIdentity(
                            veloxId = friend.veloxId,
                            certSha256 = friend.certSha256,
                            userTag = friend.userTag,
                            candidateIps = listOfNotNull(friend.lanIp, friend.tailscaleIp),
                            selfVeloxId = selfIdentity.veloxId,
                            selfCertSha256 = selfIdentity.certSha256,
                            selfUserTag = selfIdentity.userTag,
                            selfIps = selfIdentity.localIps,
                        )
                    ) {
                        connectError = tr("Non puoi collegarti a questo stesso dispositivo.")
                        return@launch
                    }
                    val updated = withContext(Dispatchers.IO) {
                        val saved = VeloxPrefs.saveFriend(context, friend)
                        if (inboundGrant != null) {
                            VeloxPrefs.saveInboundFriendSecret(context, inboundGrant)
                            VeloxScreenHostService.syncInboundFriendGrants(context)
                        }
                        saved
                    }
                    friends = updated
                    if (banner != null) {
                        homeNotice = banner
                    }
                }
            },
        )
    }
}

@Composable
private fun ZeroFrictionHeader(
    deviceName: String,
    hostActive: Boolean,
    diagState: DiagnosticsState,
    availableUpdateVersion: String?,
    updateDownloading: Boolean,
    updateDownloadProgress: Int,
    onRetryCore: () -> Unit,
    onOpenShareSheet: () -> Unit,
    onUpdateClick: () -> Unit,
    onOpenSettings: () -> Unit,
) {
    val sharePillBg by animateColorAsState(
        targetValue = if (hostActive) {
            VeloxColors.EmeraldContainer.copy(alpha = 0.86f)
        } else {
            VeloxColors.GlassBase.copy(alpha = 0.78f)
        },
        animationSpec = tween(durationMillis = 160),
        label = "header_share_bg",
    )
    val sharePillTextColor by animateColorAsState(
        targetValue = if (hostActive) VeloxColors.EmeraldOnContainer else VeloxColors.TextPrimary,
        animationSpec = tween(durationMillis = 160),
        label = "header_share_text",
    )
    val sharePillBorderWidth by animateDpAsState(
        targetValue = if (hostActive) 1.25.dp else 1.dp,
        animationSpec = tween(durationMillis = 160),
        label = "header_share_border_w",
    )
    val sharePillDesc = tr("Condividi o mostra QR e Tag")
    val isCompactHeader = LocalConfiguration.current.screenWidthDp < 380

    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(if (isCompactHeader) 8.dp else 10.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(if (isCompactHeader) 9.dp else 11.dp),
                modifier = Modifier.weight(1f),
            ) {
                VeloxBrandMark(modifier = Modifier.size(if (isCompactHeader) 34.dp else 38.dp))
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = deviceName.ifBlank { "Velox" },
                        style = MaterialTheme.typography.titleMedium.copy(
                            fontSize = 18.sp,
                            lineHeight = 22.sp,
                            fontWeight = FontWeight.Bold,
                            letterSpacing = (-0.2).sp,
                        ),
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (diagState is DiagnosticsState.Error) {
                        Surface(
                            onClick = onRetryCore,
                            shape = RoundedCornerShape(999.dp),
                            color = VeloxColors.AmberContainer,
                            border = BorderStroke(1.dp, VeloxColors.AmberBorder),
                        ) {
                            Text(
                                text = tr("Riprova"),
                                style = MaterialTheme.typography.labelSmall,
                                color = VeloxColors.Amber,
                                modifier = Modifier.padding(horizontal = 9.dp, vertical = 3.dp),
                            )
                        }
                    } else {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            if (hostActive) {
                                StatusDot(isOnline = true)
                            }
                            Text(
                                text = if (hostActive) {
                                    tr("Condivisione attiva")
                                } else {
                                    tr("Pronto per connetterti")
                                },
                                style = MaterialTheme.typography.bodySmall.copy(
                                    fontWeight = if (hostActive) FontWeight.SemiBold else FontWeight.Normal,
                                ),
                                color = if (hostActive) VeloxColors.Emerald else VeloxColors.TextSecondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }

            // Compact Share / QR Aether Glass pill (opens ShareAndQrSheet with Tag + Share + QR)
            Surface(
                onClick = onOpenShareSheet,
                modifier = Modifier
                    .heightIn(min = 46.dp)
                    .semantics { contentDescription = sharePillDesc },
                shape = AetherPillShape,
                color = sharePillBg,
                border = if (hostActive) {
                    BorderStroke(sharePillBorderWidth, VeloxColors.EmeraldBorder)
                } else {
                    BorderStroke(sharePillBorderWidth, GlassCardBorderBrush)
                },
            ) {
                Row(
                    modifier = Modifier
                        .background(if (hostActive) FluentGlassElevatedFillBrush else FluentGlassFillBrush)
                        .padding(
                            horizontal = if (isCompactHeader) 12.dp else 14.dp,
                            vertical = 10.dp,
                        ),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    if (hostActive) {
                        Box(
                            modifier = Modifier
                                .size(7.dp)
                                .background(VeloxColors.Emerald, CircleShape),
                        )
                    }
                    Text(
                        text = if (isCompactHeader) tr("QR") else tr("Condividi / QR"),
                        style = MaterialTheme.typography.labelLarge.copy(
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                            fontFamily = FontFamily.SansSerif,
                        ),
                        color = sharePillTextColor,
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            // 48x48dp Aether Glass circular Gear button
            val settingsContentDesc = tr("Impostazioni")
            Surface(
                onClick = onOpenSettings,
                modifier = Modifier
                    .size(48.dp)
                    .semantics { contentDescription = settingsContentDesc },
                shape = CircleShape,
                color = VeloxColors.GlassBase.copy(alpha = 0.80f),
                border = BorderStroke(1.dp, GlassCardBorderBrush),
            ) {
                Box(
                    modifier = Modifier.background(FluentGlassElevatedFillBrush),
                    contentAlignment = Alignment.Center,
                ) {
                    GearGlyphIcon(
                        tint = VeloxColors.TextPrimary,
                        modifier = Modifier.size(22.dp),
                    )
                }
            }
        }

        // Update pill ONLY when an update is truly available or actively downloading
        var lastKnownUpdateVersion by remember { mutableStateOf<String?>(null) }
        if (availableUpdateVersion != null) lastKnownUpdateVersion = availableUpdateVersion
        AnimatedVisibility(
            visible = updateDownloading || availableUpdateVersion != null,
            enter = fadeIn(tween(160)) + expandVertically(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
            exit = fadeOut(tween(130)) + shrinkVertically(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
        ) {
            val displayVersion = availableUpdateVersion ?: lastKnownUpdateVersion.orEmpty()
            Surface(
                onClick = onUpdateClick,
                enabled = !updateDownloading,
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 46.dp),
                shape = AetherPillShape,
                color = VeloxColors.CyanContainer.copy(alpha = 0.86f),
                border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(FluentGlassElevatedFillBrush)
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.weight(1f),
                    ) {
                        if (updateDownloading) {
                            CircularProgressIndicator(
                                modifier = Modifier.size(15.dp),
                                strokeWidth = 2.dp,
                                color = VeloxColors.Cyan,
                            )
                            Text(
                                text = trf("Download aggiornamento %d%%", updateDownloadProgress),
                                style = MaterialTheme.typography.labelLarge,
                                color = VeloxColors.CyanOnContainer,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        } else {
                            Text(
                                text = trf("Aggiorna · v%s", displayVersion),
                                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.CyanOnContainer,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    if (!updateDownloading) {
                        Text(
                            text = "⬆",
                            style = MaterialTheme.typography.labelLarge,
                            color = VeloxColors.Cyan,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun HomeDropActivityQuickStrip(
    onOpenDrop: () -> Unit,
    onOpenActivity: () -> Unit,
) {
    val dropMessages by AetherActivityStore.dropMessages.collectAsState()
    val activityItems by AetherActivityStore.activityItems.collectAsState()

    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        HomeQuickPillButton(
            label = tr("Drop"),
            badgeCount = dropMessages.size.takeIf { it > 0 },
            onClick = onOpenDrop,
            modifier = Modifier.weight(1f),
        )
        HomeQuickPillButton(
            label = tr("Activity"),
            badgeCount = activityItems.size.takeIf { it > 0 },
            onClick = onOpenActivity,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun HomeQuickPillButton(
    label: String,
    badgeCount: Int?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        onClick = onClick,
        modifier = modifier.heightIn(min = 44.dp),
        shape = AetherPillShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.78f),
        border = BorderStroke(1.dp, GlassCardBorderBrush),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(horizontal = 14.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.CenterHorizontally),
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                color = VeloxColors.TextPrimary,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
            )
            if (badgeCount != null && badgeCount > 0) {
                Surface(
                    shape = CircleShape,
                    color = AetherActivePillFill,
                    border = BorderStroke(1.dp, AetherActivePillBorder),
                ) {
                    Text(
                        text = if (badgeCount > 99) "99+" else badgeCount.toString(),
                        style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.CyanOnContainer,
                        maxLines = 1,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 1.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun ActiveStatusStrip(message: String) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(22.dp),
        color = VeloxColors.CyanContainer.copy(alpha = 0.82f),
        border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            CircularProgressIndicator(
                modifier = Modifier.size(16.dp),
                strokeWidth = 2.dp,
                color = VeloxColors.Cyan,
            )
            Text(
                text = message,
                style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.SemiBold),
                color = VeloxColors.CyanOnContainer,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ShareAndQrSheet(
    deviceName: String,
    userTag: String?,
    hostActive: Boolean,
    shareUri: String?,
    pairingCode: String,
    isA11yEnabled: Boolean,
    shareNotice: String?,
    shareError: String?,
    copyingFriendInvite: Boolean,
    onCopyTag: () -> Unit,
    onEditTag: () -> Unit,
    onStartShare: () -> Unit,
    onStopShare: () -> Unit,
    onCopyShareUri: () -> Unit,
    onCopyFriendInvite: () -> Unit,
    onOpenAccessibility: () -> Unit,
    onOpenQrScanner: () -> Unit,
    onOpenConnectCode: () -> Unit,
    onDismiss: () -> Unit,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val closeSheetDesc = tr("Chiudi pannello condivisione")
    val copyTagDesc = tr("Copia il tuo Tag Velox")
    val editTagDesc = tr("Modifica il tuo Tag")

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = VeloxColors.GlassBase.copy(alpha = 0.96f),
        contentColor = VeloxColors.TextPrimary,
        scrimColor = Color.Black.copy(alpha = 0.65f),
        shape = RoundedCornerShape(topStart = 20.dp, topEnd = 20.dp),
        dragHandle = {
            Box(
                modifier = Modifier
                    .padding(top = 12.dp, bottom = 8.dp)
                    .size(width = 40.dp, height = 4.dp)
                    .clip(CircleShape)
                    .background(VeloxColors.GlassBorderTop),
            )
        },
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding()
                .verticalScroll(rememberScrollState())
                .padding(start = 18.dp, end = 18.dp, top = 4.dp, bottom = 22.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            // Sheet Header
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = tr("Condividi / QR"),
                        style = MaterialTheme.typography.titleMedium.copy(
                            fontSize = 18.sp,
                            fontWeight = FontWeight.Bold,
                        ),
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = deviceName.ifBlank { "Velox" },
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Surface(
                    onClick = onDismiss,
                    modifier = Modifier
                        .size(48.dp)
                        .semantics { contentDescription = closeSheetDesc },
                    shape = CircleShape,
                    color = VeloxColors.GlassBase.copy(alpha = 0.80f),
                    border = BorderStroke(1.dp, GlassCardBorderBrush),
                ) {
                    Box(
                        modifier = Modifier.background(FluentGlassElevatedFillBrush),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = "✕",
                            style = MaterialTheme.typography.labelLarge,
                            color = VeloxColors.TextSecondary,
                        )
                    }
                }
            }

            // 1. Personal Tag Card (moved cleanly from Home into this sheet)
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = AetherCardShape,
                color = VeloxColors.GlassBase.copy(alpha = 0.80f),
                border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(FluentGlassFillBrush)
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Text(
                        text = tr("Il tuo Tag"),
                        style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                        color = VeloxColors.TextSecondary,
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Surface(
                            onClick = onCopyTag,
                            enabled = !userTag.isNullOrBlank(),
                            modifier = Modifier
                                .weight(1f)
                                .heightIn(min = 48.dp)
                                .semantics { contentDescription = copyTagDesc },
                            shape = AetherPillShape,
                            color = VeloxColors.Obsidian.copy(alpha = 0.72f),
                            border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                        ) {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 16.dp, vertical = 12.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Text(
                                    text = userTag ?: tr("Generazione..."),
                                    style = MaterialTheme.typography.titleSmall.copy(
                                        fontSize = 15.sp,
                                        fontWeight = FontWeight.Bold,
                                    ),
                                    color = VeloxColors.Cyan,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.weight(1f),
                                )
                                Spacer(modifier = Modifier.width(8.dp))
                                Text(
                                    text = tr("Copia"),
                                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                                    color = VeloxColors.CyanOnContainer,
                                    maxLines = 1,
                                    softWrap = false,
                                )
                            }
                        }

                        Surface(
                            onClick = onEditTag,
                            modifier = Modifier
                                .size(48.dp)
                                .semantics { contentDescription = editTagDesc },
                            shape = CircleShape,
                            color = VeloxColors.GlassBase.copy(alpha = 0.84f),
                            border = BorderStroke(1.dp, GlassCardBorderBrush),
                        ) {
                            Box(
                                modifier = Modifier.background(FluentGlassElevatedFillBrush),
                                contentAlignment = Alignment.Center,
                            ) {
                                EditPencilIcon(
                                    tint = VeloxColors.Cyan,
                                    modifier = Modifier.size(19.dp),
                                )
                            }
                        }
                    }
                    Text(
                        text = tr("Condividi questo Tag con un amico per farti aggiungere da qualsiasi rete."),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextSecondary,
                    )
                }
            }

            // 2. Share This Phone + Live QR Code when active
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = AetherCardShape,
                color = VeloxColors.GlassBase.copy(alpha = 0.80f),
                border = if (hostActive) {
                    BorderStroke(1.dp, VeloxColors.EmeraldBorder)
                } else {
                    BorderStroke(1.dp, GlassCardBorderBrush)
                },
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(FluentGlassFillBrush)
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Column(
                            modifier = Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                text = tr("Condividi questo telefono"),
                                style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.TextPrimary,
                            )
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                StatusDot(isOnline = hostActive)
                                Text(
                                    text = if (hostActive) tr("Condivisione attiva") else tr("Disattiva"),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = if (hostActive) VeloxColors.Emerald else VeloxColors.TextMuted,
                                )
                            }
                        }
                    }

                    Button(
                        onClick = { if (hostActive) onStopShare() else onStartShare() },
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 50.dp),
                        shape = AetherPillShape,
                        colors = if (hostActive) {
                            ButtonDefaults.buttonColors(
                                containerColor = VeloxColors.Rose,
                                contentColor = VeloxColors.CyanDeep,
                            )
                        } else {
                            ButtonDefaults.buttonColors(
                                containerColor = VeloxColors.Cyan,
                                contentColor = VeloxColors.CyanDeep,
                            )
                        },
                    ) {
                        Text(
                            text = if (hostActive) tr("Ferma condivisione") else tr("Avvia condivisione"),
                            style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                        )
                    }

                    AnimatedVisibility(
                        visible = hostActive,
                        enter = fadeIn(tween(160)) + expandVertically(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + shrinkVertically(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        Column(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            if (!shareUri.isNullOrBlank()) {
                                Surface(
                                    shape = RoundedCornerShape(16.dp),
                                    color = Color.White,
                                ) {
                                    QrCodeMatrixCanvas(
                                        payload = shareUri,
                                        modifier = Modifier
                                            .padding(10.dp)
                                            .size(164.dp),
                                    )
                                }
                            }
                            if (pairingCode.isNotBlank()) {
                                Text(
                                    text = trf("PIN sessione: %s", pairingCode),
                                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.Cyan,
                                )
                            }
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                OutlinedButton(
                                    onClick = onCopyShareUri,
                                    modifier = Modifier
                                        .weight(1f)
                                        .heightIn(min = 46.dp),
                                    shape = AetherPillShape,
                                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                                ) {
                                    Text(tr("Copia link"), style = MaterialTheme.typography.labelMedium, color = VeloxColors.Cyan)
                                }
                                OutlinedButton(
                                    onClick = onCopyFriendInvite,
                                    enabled = !copyingFriendInvite,
                                    modifier = Modifier
                                        .weight(1f)
                                        .heightIn(min = 46.dp),
                                    shape = AetherPillShape,
                                    border = BorderStroke(1.dp, VeloxColors.GlassBorderTop),
                                ) {
                                    Text(
                                        text = if (copyingFriendInvite) "..." else tr("Invito amico"),
                                        style = MaterialTheme.typography.labelMedium,
                                        color = VeloxColors.TextPrimary,
                                    )
                                }
                            }
                        }
                    }

                    if (!isA11yEnabled) {
                        HorizontalDivider(color = VeloxColors.SlateBorderSubtle)
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = tr("Controllo touch da PC"),
                                    style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                                    color = VeloxColors.TextPrimary,
                                )
                                Text(
                                    text = tr("Necessaria per toccare il telefono dal PC"),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VeloxColors.TextMuted,
                                )
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            OutlinedButton(
                                onClick = onOpenAccessibility,
                                modifier = Modifier.heightIn(min = 44.dp),
                                shape = AetherPillShape,
                                border = BorderStroke(1.dp, VeloxColors.AmberBorder),
                            ) {
                                Text(tr("Abilita"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.Amber)
                            }
                        }
                    }

                    if (shareNotice != null) {
                        Text(text = shareNotice, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Emerald)
                    }
                    if (shareError != null) {
                        Text(text = shareError, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                    }
                }
            }

            // 3. Quick connect shortcuts (Scan PC QR or Enter 8-char code)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedButton(
                    onClick = onOpenQrScanner,
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = 48.dp),
                    shape = AetherPillShape,
                    border = BorderStroke(1.dp, AetherActivePillBorder),
                    colors = ButtonDefaults.outlinedButtonColors(
                        containerColor = AetherActivePillFill,
                        contentColor = VeloxColors.CyanOnContainer,
                    ),
                ) {
                    Text(
                        text = tr("Scansiona QR"),
                        style = MaterialTheme.typography.labelLarge,
                        color = VeloxColors.CyanOnContainer,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                OutlinedButton(
                    onClick = onOpenConnectCode,
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = 48.dp),
                    shape = AetherPillShape,
                    border = BorderStroke(1.dp, VeloxColors.GlassBorderTop),
                ) {
                    Text(
                        text = tr("Inserisci codice"),
                        style = MaterialTheme.typography.labelLarge,
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
private fun QrCodeMatrixCanvas(
    payload: String,
    modifier: Modifier = Modifier,
) {
    val matrix = remember(payload) {
        try {
            QRCodeWriter().encode(
                payload,
                BarcodeFormat.QR_CODE,
                1,
                1,
                mapOf(EncodeHintType.MARGIN to 1),
            )
        } catch (_: Exception) {
            null
        }
    }
    if (matrix != null) {
        Canvas(modifier = modifier) {
            val cols = matrix.width
            val rows = matrix.height
            if (cols <= 0 || rows <= 0 || size.width <= 0f || size.height <= 0f) return@Canvas
            val cellW = size.width / cols.toFloat()
            val cellH = size.height / rows.toFloat()
            for (y in 0 until rows) {
                for (x in 0 until cols) {
                    if (matrix.get(x, y)) {
                        drawRect(
                            color = VeloxColors.CyanDeep,
                            topLeft = Offset(x * cellW, y * cellH),
                            size = Size(cellW + 0.5f, cellH + 0.5f),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun SearchAndQrRow(
    query: String,
    focusRequester: FocusRequester,
    onQueryChange: (String) -> Unit,
    onClearQuery: () -> Unit,
    onQrClick: () -> Unit,
    onSearchAction: (() -> Unit)? = null,
) {
    val clearSearchDesc = tr("Cancella ricerca")
    val scanQrDesc = tr("Scansiona QR Code")
    var isFocused by remember { mutableStateOf(false) }

    val unfocusedBorderColor by animateColorAsState(
        targetValue = if (query.isNotBlank()) {
            VeloxColors.Cyan.copy(alpha = 0.45f)
        } else {
            VeloxColors.GlassBorderTop
        },
        animationSpec = tween(durationMillis = 160),
        label = "search_border_color",
    )
    val searchContainerColor by animateColorAsState(
        targetValue = if (isFocused) {
            VeloxColors.InputSurface
        } else {
            VeloxColors.InputSurface.copy(alpha = 0.88f)
        },
        animationSpec = tween(durationMillis = 160),
        label = "search_bg_color",
    )

    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        OutlinedTextField(
            value = query,
            onValueChange = { onQueryChange(it.replace("\r", "").replace("\n", "")) },
            singleLine = true,
            placeholder = {
                Text(
                    text = tr("Cerca un dispositivo o scrivi Nome#12345..."),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            },
            leadingIcon = {
                SearchGlyphIcon(
                    tint = if (isFocused) VeloxColors.Cyan else VeloxColors.TextSecondary,
                    modifier = Modifier.size(20.dp),
                )
            },
            trailingIcon = if (query.isNotEmpty()) {
                {
                    Surface(
                        onClick = onClearQuery,
                        modifier = Modifier
                            .size(40.dp)
                            .semantics { contentDescription = clearSearchDesc },
                        shape = CircleShape,
                        color = Color.Transparent,
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            Text(
                                text = "×",
                                style = MaterialTheme.typography.titleMedium.copy(
                                    fontSize = 20.sp,
                                    fontWeight = FontWeight.Medium,
                                ),
                                color = VeloxColors.TextSecondary,
                            )
                        }
                    }
                }
            } else {
                null
            },
            keyboardOptions = KeyboardOptions(
                keyboardType = KeyboardType.Text,
                imeAction = ImeAction.Search,
            ),
            keyboardActions = KeyboardActions(
                onSearch = { onSearchAction?.invoke() },
            ),
            modifier = Modifier
                .weight(1f)
                .heightIn(min = 54.dp)
                .focusRequester(focusRequester)
                .onFocusChanged { isFocused = it.isFocused },
            shape = AetherPillShape,
            colors = OutlinedTextFieldDefaults.colors(
                focusedBorderColor = VeloxColors.Cyan,
                unfocusedBorderColor = unfocusedBorderColor,
                focusedContainerColor = searchContainerColor,
                unfocusedContainerColor = searchContainerColor,
                focusedTextColor = VeloxColors.TextPrimary,
                unfocusedTextColor = VeloxColors.TextPrimary,
                focusedPlaceholderColor = VeloxColors.TextMuted,
                unfocusedPlaceholderColor = VeloxColors.TextMuted,
            ),
        )

        // Prominent 1-tap circular QR Scanner pill right alongside the protagonist search bar
        Surface(
            onClick = onQrClick,
            modifier = Modifier
                .size(54.dp)
                .semantics { contentDescription = scanQrDesc },
            shape = CircleShape,
            color = VeloxColors.GlassBase.copy(alpha = 0.86f),
            border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(DesktopIconGradient),
                contentAlignment = Alignment.Center,
            ) {
                QrViewfinderIcon(
                    tint = VeloxColors.Cyan,
                    modifier = Modifier.size(25.dp),
                )
            }
        }
    }
}

@Composable
private fun PendingCloudFriendRequestsCard(
    requests: List<PendingCloudFriendRequest>,
    respondingRequestId: String?,
    onAcceptUnattended: (PendingCloudFriendRequest) -> Unit,
    onAcceptAskApproval: (PendingCloudFriendRequest) -> Unit,
    onReject: (PendingCloudFriendRequest) -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = AetherCardShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.80f),
        border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text(
                    text = trf("Richieste di amicizia (%d)", requests.size),
                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.Cyan,
                )
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = VeloxColors.CyanContainer,
                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                ) {
                    Text(
                        text = tr("In attesa"),
                        style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                        color = VeloxColors.Cyan,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
                    )
                }
            }

            for ((index, req) in requests.withIndex()) {
                if (index > 0) {
                    HorizontalDivider(color = VeloxColors.SlateBorderSubtle)
                }
                val isBusy = respondingRequestId != null
                val isThisBusy = respondingRequestId == req.requestId
                Column(
                    modifier = Modifier.fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(40.dp)
                                .clip(RoundedCornerShape(11.dp))
                                .background(VeloxColors.CyanContainer),
                            contentAlignment = Alignment.Center,
                        ) {
                            DeviceOsIcon(
                                isMobile = isMobileOs(req.fromOs),
                                tint = VeloxColors.Cyan,
                                modifier = Modifier.size(20.dp),
                            )
                        }
                        Column(
                            modifier = Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                text = req.fromName,
                                style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.TextPrimary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = req.fromTag,
                                style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                                color = VeloxColors.Cyan,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        if (req.securityCode.isNotBlank()) {
                            Surface(
                                shape = RoundedCornerShape(8.dp),
                                color = VeloxColors.Obsidian,
                                border = BorderStroke(1.dp, VeloxColors.EmeraldBorder),
                            ) {
                                Text(
                                    text = trf("Codice: %s", req.securityCode),
                                    style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.Emerald,
                                    maxLines = 1,
                                    softWrap = false,
                                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                                )
                            }
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Button(
                            onClick = { onAcceptUnattended(req) },
                            enabled = !isBusy,
                            modifier = Modifier
                                .weight(1.25f)
                                .heightIn(min = 44.dp),
                            shape = AetherPillShape,
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = VeloxColors.Emerald,
                                contentColor = VeloxColors.CyanDeep,
                            ),
                        ) {
                            if (isThisBusy) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(16.dp),
                                    strokeWidth = 2.dp,
                                    color = VeloxColors.CyanDeep,
                                )
                            } else {
                                Text(
                                    text = tr("Accetta (Libero)"),
                                    style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold),
                                    maxLines = 1,
                                    softWrap = false,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }

                        OutlinedButton(
                            onClick = { onAcceptAskApproval(req) },
                            enabled = !isBusy,
                            modifier = Modifier
                                .weight(1f)
                                .heightIn(min = 44.dp),
                            shape = AetherPillShape,
                            border = BorderStroke(1.dp, AetherActivePillBorder),
                            colors = ButtonDefaults.outlinedButtonColors(
                                containerColor = AetherActivePillFill,
                                contentColor = VeloxColors.CyanOnContainer,
                            ),
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 8.dp),
                        ) {
                            Text(
                                text = tr("Conferma"),
                                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                                color = VeloxColors.CyanOnContainer,
                                maxLines = 1,
                                softWrap = false,
                            )
                        }
                    }

                    OutlinedButton(
                        onClick = { onReject(req) },
                        enabled = !isBusy,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 44.dp),
                        shape = AetherPillShape,
                        border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                    ) {
                        Text(
                            text = tr("Rifiuta"),
                            style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                            color = VeloxColors.Rose,
                            maxLines = 1,
                            softWrap = false,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun UniversalConnectCard(
    input: DetectedUniversalInput,
    isConnectingThis: Boolean,
    enabled: Boolean,
    onConnectClick: () -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = AetherCardShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.80f),
        border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(
                    text = tr("Connetti da Codice / Link"),
                    style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                    color = VeloxColors.Cyan,
                )
                Text(
                    text = input.title,
                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = input.subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            VeloxGradientCtaButton(
                label = if (isConnectingThis) tr("Connessione in corso...") else tr("Connetti"),
                loading = isConnectingThis,
                enabled = enabled && !isConnectingThis,
                onClick = onConnectClick,
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
private fun CloudPeerSearchCard(
    peer: CloudPeerSummary,
    isAdding: Boolean,
    enabled: Boolean,
    onAddClick: () -> Unit,
) {
    val isMobilePeer = isMobileOs(peer.os)
    val avatarTint = when {
        !peer.online -> VeloxColors.TextMuted
        isMobilePeer -> VeloxColors.Violet
        else -> VeloxColors.Cyan
    }

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(20.dp),
        color = VeloxColors.GlassBase.copy(alpha = 0.78f),
        border = BorderStroke(1.dp, if (peer.online) GlassCardBorderActiveBrush else GlassCardBorderBrush),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(horizontal = 16.dp, vertical = 14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(46.dp)
                    .clip(RoundedCornerShape(13.dp))
                    .then(
                        if (peer.online) {
                            Modifier
                                .background(if (isMobilePeer) MobileIconGradient else DesktopIconGradient)
                                .border(
                                    1.dp,
                                    if (isMobilePeer) VeloxColors.VioletBorder else VeloxColors.CyanBorder,
                                    RoundedCornerShape(13.dp),
                                )
                        } else {
                            Modifier
                                .background(VeloxColors.ElevatedSurface)
                                .border(1.dp, GlassCardBorderBrush, RoundedCornerShape(13.dp))
                        },
                    ),
                contentAlignment = Alignment.Center,
            ) {
                DeviceOsIcon(
                    isMobile = isMobilePeer,
                    tint = avatarTint,
                    modifier = Modifier.size(22.dp),
                )
            }

            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = peer.displayName,
                    style = MaterialTheme.typography.titleSmall.copy(
                        fontSize = 16.sp,
                        fontWeight = FontWeight.Bold,
                    ),
                    color = VeloxColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = peer.userTag,
                    style = MaterialTheme.typography.labelMedium,
                    color = VeloxColors.Cyan,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    StatusDot(isOnline = peer.online)
                    Text(
                        text = if (peer.online) tr("Online") else tr("Offline"),
                        style = MaterialTheme.typography.bodySmall,
                        color = if (peer.online) VeloxColors.Emerald else VeloxColors.TextMuted,
                        maxLines = 1,
                    )
                }
            }

            Button(
                onClick = onAddClick,
                enabled = enabled && !isAdding,
                modifier = Modifier.heightIn(min = 44.dp),
                shape = AetherPillShape,
                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp),
                colors = ButtonDefaults.buttonColors(
                    containerColor = VeloxColors.Cyan,
                    contentColor = VeloxColors.CyanDeep,
                ),
            ) {
                if (isAdding) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(16.dp),
                        strokeWidth = 2.dp,
                        color = VeloxColors.CyanDeep,
                    )
                } else {
                    Text(
                        text = tr("+ Aggiungi"),
                        style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Bold),
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

@Composable
private fun ConnectByCodeDialog(
    enabled: Boolean,
    onDismiss: () -> Unit,
    onConnectInput: (String) -> Unit,
) {
    val context = LocalContext.current
    val activeLang = I18n.language
    var rawInput by remember { mutableStateOf("") }
    var clipboardHint by remember { mutableStateOf<String?>(null) }
    val detected = remember(rawInput, activeLang) { detectUniversalConnectInput(rawInput) }

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = VeloxColors.SlateSurface,
        titleContentColor = VeloxColors.TextPrimary,
        textContentColor = VeloxColors.TextSecondary,
        shape = AetherCardShape,
        title = {
            Text(
                text = tr("Connetti da Codice / Link"),
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
            )
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = tr("Inserisci un Codice di Accesso a 8 caratteri (es. ABCD-1234) oppure incolla un link velox://..."),
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                )

                OutlinedTextField(
                    value = rawInput,
                    onValueChange = {
                        rawInput = it.replace("\r", "").replace("\n", "")
                        clipboardHint = null
                    },
                    singleLine = false,
                    maxLines = 3,
                    label = { Text(tr("Codice o link Velox")) },
                    placeholder = { Text(tr("ABCD-1234 oppure velox://...")) },
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Ascii,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Done,
                    ),
                    keyboardActions = KeyboardActions(
                        onDone = {
                            if (enabled && detected != null) {
                                onConnectInput(detected.normalizedValue)
                            }
                        },
                    ),
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(12.dp),
                    colors = veloxFieldColors(),
                )

                OutlinedButton(
                    onClick = {
                        val cb = context.getSystemService(ClipboardManager::class.java)
                        val pasted = try {
                            cb?.primaryClip
                                ?.takeIf { it.itemCount > 0 }
                                ?.getItemAt(0)
                                ?.coerceToText(context)
                                ?.toString()
                                ?.trim()
                        } catch (_: RuntimeException) {
                            null
                        }
                        if (!pasted.isNullOrEmpty()) {
                            rawInput = pasted.replace("\r", "").replace("\n", "")
                            clipboardHint = null
                        } else {
                            clipboardHint = tr("Appunti vuoti o non accessibili.")
                        }
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 44.dp),
                    shape = AetherPillShape,
                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                ) {
                    Text(
                        text = tr("Incolla dagli appunti"),
                        style = MaterialTheme.typography.labelLarge,
                        color = VeloxColors.Cyan,
                    )
                }

                if (clipboardHint != null) {
                    Text(
                        text = clipboardHint.orEmpty(),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.Amber,
                    )
                }

                if (detected != null) {
                    Text(
                        text = "✓ ${detected.title}",
                        style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                        color = VeloxColors.Emerald,
                    )
                } else if (rawInput.trim().isNotEmpty()) {
                    Text(
                        text = tr("Inserisci 8 caratteri alfanumerici (es. ABCD-1234) o un link velox://..."),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextMuted,
                    )
                }
            }
        },
        confirmButton = {
            Button(
                onClick = { detected?.let { onConnectInput(it.normalizedValue) } },
                enabled = enabled && detected != null,
                modifier = Modifier.heightIn(min = 44.dp),
                shape = AetherPillShape,
                colors = ButtonDefaults.buttonColors(
                    containerColor = VeloxColors.Cyan,
                    contentColor = VeloxColors.CyanDeep,
                    disabledContainerColor = VeloxColors.SlateElevated,
                    disabledContentColor = VeloxColors.TextMuted,
                ),
            ) {
                Text(
                    text = tr("Connetti"),
                    style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                )
            }
        },
        dismissButton = {
            TextButton(
                onClick = onDismiss,
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text(tr("Annulla"), color = VeloxColors.TextSecondary)
            }
        },
    )
}

@Composable
private fun SectionHeaderRow(
    title: String,
    showRefresh: Boolean = false,
    isRefreshing: Boolean = false,
    onRefreshClick: (() -> Unit)? = null,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 2.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            text = title,
            style = MaterialTheme.typography.titleSmall.copy(
                fontWeight = FontWeight.SemiBold,
                letterSpacing = 0.2.sp,
            ),
            color = VeloxColors.TextSecondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )

        if (showRefresh && onRefreshClick != null) {
            val refreshDevicesDesc = tr("Aggiorna dispositivi in rete")
            Surface(
                onClick = onRefreshClick,
                enabled = !isRefreshing,
                modifier = Modifier
                    .size(44.dp)
                    .semantics { contentDescription = refreshDevicesDesc },
                shape = CircleShape,
                color = Color.Transparent,
            ) {
                Box(contentAlignment = Alignment.Center) {
                    if (isRefreshing) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(18.dp),
                            strokeWidth = 2.dp,
                            color = VeloxColors.Cyan,
                        )
                    } else {
                        Text(
                            text = "↻",
                            style = MaterialTheme.typography.titleMedium.copy(
                                fontSize = 20.sp,
                                fontWeight = FontWeight.SemiBold,
                            ),
                            color = VeloxColors.Cyan,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun DeviceHomeCard(
    name: String,
    isMobile: Boolean,
    isOnline: Boolean,
    isConnectingThis: Boolean,
    connectEnabled: Boolean,
    onConnectClick: () -> Unit,
    onRemoveClick: (() -> Unit)?,
    isFavorite: Boolean = false,
    onToggleFavoriteClick: (() -> Unit)? = null,
    rttMs: Int? = null,
    networkBadge: String? = null,
    batteryPct: Int? = null,
    charging: Boolean = false,
    isCompanionLinkedThis: Boolean = false,
    onCompanionClick: (() -> Unit)? = null,
    onControllerClick: (() -> Unit)? = null,
    isWakingThis: Boolean = false,
    onWakeClick: (() -> Unit)? = null,
) {
    var hasDpadFocusWithin by remember { mutableStateOf(false) }
    val cardBorderBrush = when {
        hasDpadFocusWithin -> Brush.linearGradient(listOf(VeloxColors.Cyan, VeloxColors.CyanOnContainer))
        isOnline -> GlassCardBorderActiveBrush
        else -> GlassCardBorderBrush
    }
    val cardBaseColor by animateColorAsState(
        targetValue = if (isOnline) {
            VeloxColors.GlassBase.copy(alpha = 0.80f)
        } else {
            VeloxColors.GlassBase.copy(alpha = 0.68f)
        },
        animationSpec = tween(durationMillis = 160),
        label = "device_card_bg",
    )
    val cardBorderWidth by animateDpAsState(
        targetValue = when {
            hasDpadFocusWithin -> 2.dp
            isOnline -> 1.25.dp
            else -> 1.dp
        },
        animationSpec = tween(durationMillis = 160),
        label = "device_card_border_w",
    )
    val avatarTint by animateColorAsState(
        targetValue = when {
            !isOnline -> VeloxColors.TextMuted
            isMobile -> VeloxColors.Violet
            else -> VeloxColors.Cyan
        },
        animationSpec = tween(durationMillis = 160),
        label = "device_avatar_tint",
    )
    val statusTextColor by animateColorAsState(
        targetValue = if (isOnline) VeloxColors.Emerald else VeloxColors.TextMuted,
        animationSpec = tween(durationMillis = 160),
        label = "device_status_text",
    )
    val showWakeAction = !isOnline && onWakeClick != null

    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .onFocusChanged { hasDpadFocusWithin = it.hasFocus },
        shape = AetherCardShape,
        color = cardBaseColor,
        border = BorderStroke(cardBorderWidth, cardBorderBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(if (isOnline) FluentGlassElevatedFillBrush else FluentGlassFillBrush)
                .padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                // Element 1: Clear device medallion icon (PC or Phone)
                Box(
                    modifier = Modifier
                        .size(50.dp)
                        .clip(RoundedCornerShape(15.dp))
                        .then(
                            if (isOnline) {
                                Modifier
                                    .background(if (isMobile) MobileIconGradient else DesktopIconGradient)
                                    .border(
                                        width = 1.dp,
                                        color = if (isMobile) VeloxColors.VioletBorder else VeloxColors.CyanBorder,
                                        shape = RoundedCornerShape(15.dp),
                                    )
                            } else {
                                Modifier
                                    .background(VeloxColors.GlassBase.copy(alpha = 0.84f))
                                    .border(
                                        width = 1.dp,
                                        brush = GlassCardBorderBrush,
                                        shape = RoundedCornerShape(15.dp),
                                    )
                            },
                        ),
                    contentAlignment = Alignment.Center,
                ) {
                    DeviceOsIcon(
                        isMobile = isMobile,
                        tint = avatarTint,
                        modifier = Modifier.size(25.dp),
                    )
                }

                // Elements 2 & 3: Large crisp device name + compact live telemetry badges (zero raw IPs)
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Text(
                        text = name,
                        style = MaterialTheme.typography.titleMedium.copy(
                            fontSize = 18.sp,
                            lineHeight = 22.sp,
                            fontWeight = FontWeight.Bold,
                        ),
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )

                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        StatusDot(isOnline = isOnline)
                        val statusSummary = if (!isOnline) {
                            tr("Offline")
                        } else {
                            when {
                                rttMs != null && networkBadge != null ->
                                    trf("Online · %d ms · %s", rttMs, networkBadge)
                                rttMs != null ->
                                    trf("Online · %d ms", rttMs)
                                networkBadge != null ->
                                    trf("Online · %s", networkBadge)
                                else ->
                                    tr("Online")
                            }
                        }
                        Text(
                            text = statusSummary,
                            style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.SemiBold),
                            color = statusTextColor,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        if (isOnline && batteryPct != null) {
                            val clampedBat = batteryPct.coerceIn(0, 100)
                            val batColor = when {
                                charging -> VeloxColors.Emerald
                                clampedBat <= 20 -> VeloxColors.Rose
                                clampedBat <= 40 -> VeloxColors.Amber
                                else -> VeloxColors.CyanOnContainer
                            }
                            Surface(
                                shape = RoundedCornerShape(999.dp),
                                color = VeloxColors.SlateContainer.copy(alpha = 0.90f),
                                border = BorderStroke(1.dp, GlassCardBorderBrush),
                            ) {
                                Text(
                                    text = if (charging) "${clampedBat}%⚡" else "${clampedBat}%",
                                    style = MaterialTheme.typography.labelSmall.copy(
                                        fontSize = 10.5.sp,
                                        fontWeight = FontWeight.Bold,
                                    ),
                                    color = batColor,
                                    maxLines = 1,
                                    softWrap = false,
                                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                                )
                            }
                        }
                    }
                }

                if (onToggleFavoriteClick != null) {
                    var favFocused by remember { mutableStateOf(false) }
                    val favoriteDesc = if (isFavorite) {
                        trf("Rimuovi %s dai Preferiti", name)
                    } else {
                        trf("Aggiungi %s ai Preferiti", name)
                    }
                    Surface(
                        onClick = onToggleFavoriteClick,
                        modifier = Modifier
                            .size(44.dp)
                            .onFocusChanged { favFocused = it.isFocused }
                            .semantics { contentDescription = favoriteDesc },
                        shape = CircleShape,
                        color = Color.Transparent,
                        border = if (favFocused) BorderStroke(2.dp, VeloxColors.Cyan) else null,
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            Text(
                                text = if (isFavorite) "★" else "☆",
                                style = MaterialTheme.typography.titleMedium.copy(
                                    fontSize = 20.sp,
                                    fontWeight = FontWeight.Bold,
                                ),
                                color = if (isFavorite) {
                                    Color(0xFFFFD60A)
                                } else {
                                    VeloxColors.TextMuted.copy(alpha = 0.78f)
                                },
                            )
                        }
                    }
                }

                if (onRemoveClick != null) {
                    val removeDeviceDesc = trf("Rimuovi %s", name)
                    Surface(
                        onClick = onRemoveClick,
                        modifier = Modifier
                            .size(44.dp)
                            .semantics { contentDescription = removeDeviceDesc },
                        shape = CircleShape,
                        color = Color.Transparent,
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            Text(
                                text = "×",
                                style = MaterialTheme.typography.titleMedium.copy(
                                    fontSize = 20.sp,
                                    fontWeight = FontWeight.Medium,
                                ),
                                color = VeloxColors.TextMuted.copy(alpha = 0.78f),
                            )
                        }
                    }
                }
            }

            // Element 4: Primary Aether Sky pill CTA (+ Companion Phone Link & Controller pills on Online PC cards)
            when {
                isOnline && !isMobile && (onCompanionClick != null || onControllerClick != null) -> {
                    Column(
                        modifier = Modifier.fillMaxWidth(),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        VeloxGradientCtaButton(
                            label = when {
                                isConnectingThis -> tr("Connessione in corso...")
                                isCompanionLinkedThis -> tr("Schermo PC")
                                else -> tr("Connetti")
                            },
                            loading = isConnectingThis,
                            enabled = connectEnabled && !isConnectingThis,
                            onClick = onConnectClick,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            if (onCompanionClick != null) {
                                var companionFocused by remember { mutableStateOf(false) }
                                val companionDesc = if (isCompanionLinkedThis) {
                                    tr("Collegato in background (0% video) — tocca per scollegare")
                                } else {
                                    tr("Collega telefono in background (0% video)")
                                }
                                OutlinedButton(
                                    onClick = onCompanionClick,
                                    enabled = connectEnabled && !isConnectingThis,
                                    modifier = Modifier
                                        .weight(1f)
                                        .heightIn(min = 44.dp)
                                        .onFocusChanged { companionFocused = it.isFocused }
                                        .semantics { contentDescription = companionDesc },
                                    shape = AetherPillShape,
                                    border = BorderStroke(
                                        if (companionFocused) 2.dp else 1.dp,
                                        when {
                                            companionFocused -> VeloxColors.Cyan
                                            isCompanionLinkedThis -> VeloxColors.EmeraldBorder
                                            else -> AetherActivePillBorder
                                        },
                                    ),
                                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 10.dp),
                                    colors = ButtonDefaults.outlinedButtonColors(
                                        containerColor = if (isCompanionLinkedThis) {
                                            VeloxColors.EmeraldContainer.copy(alpha = 0.85f)
                                        } else {
                                            AetherActivePillFill
                                        },
                                        contentColor = if (isCompanionLinkedThis) {
                                            VeloxColors.Emerald
                                        } else {
                                            VeloxColors.CyanOnContainer
                                        },
                                        disabledContainerColor = VeloxColors.GlassBase.copy(alpha = 0.45f),
                                        disabledContentColor = VeloxColors.TextMuted,
                                    ),
                                ) {
                                    Text(
                                        text = if (isCompanionLinkedThis) tr("Collegato ✓") else tr("Collega"),
                                        maxLines = 1,
                                        softWrap = false,
                                        overflow = TextOverflow.Ellipsis,
                                        style = MaterialTheme.typography.labelLarge.copy(
                                            fontSize = 13.5.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        ),
                                    )
                                }
                            }
                            if (onControllerClick != null) {
                                var controllerFocused by remember { mutableStateOf(false) }
                                val controllerDesc = tr("Modalità Controller (senza video)")
                                OutlinedButton(
                                    onClick = onControllerClick,
                                    enabled = connectEnabled && !isConnectingThis,
                                    modifier = Modifier
                                        .weight(1f)
                                        .heightIn(min = 44.dp)
                                        .onFocusChanged { controllerFocused = it.isFocused }
                                        .semantics { contentDescription = controllerDesc },
                                    shape = AetherPillShape,
                                    border = if (controllerFocused) {
                                        BorderStroke(2.dp, VeloxColors.Cyan)
                                    } else {
                                        BorderStroke(1.dp, GlassCardBorderBrush)
                                    },
                                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 10.dp),
                                    colors = ButtonDefaults.outlinedButtonColors(
                                        containerColor = VeloxColors.GlassBase.copy(alpha = 0.72f),
                                        contentColor = VeloxColors.TextPrimary,
                                        disabledContainerColor = VeloxColors.GlassBase.copy(alpha = 0.45f),
                                        disabledContentColor = VeloxColors.TextMuted,
                                    ),
                                ) {
                                    Text(
                                        text = tr("Controller"),
                                        maxLines = 1,
                                        softWrap = false,
                                        overflow = TextOverflow.Ellipsis,
                                        style = MaterialTheme.typography.labelLarge.copy(
                                            fontSize = 13.5.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        ),
                                    )
                                }
                            }
                        }
                    }
                }

                isOnline -> {
                    VeloxGradientCtaButton(
                        label = if (isConnectingThis) tr("Connessione in corso...") else tr("Connetti"),
                        loading = isConnectingThis,
                        enabled = connectEnabled && !isConnectingThis,
                        onClick = onConnectClick,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }

                showWakeAction -> {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Button(
                            onClick = { onWakeClick?.invoke() },
                            enabled = connectEnabled && !isWakingThis && !isConnectingThis,
                            modifier = Modifier
                                .weight(1f)
                                .heightIn(min = 50.dp),
                            shape = AetherPillShape,
                            border = BorderStroke(1.dp, VeloxColors.AmberBorder),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 14.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = VeloxColors.AmberContainer.copy(alpha = 0.88f),
                                contentColor = VeloxColors.Amber,
                                disabledContainerColor = VeloxColors.AmberContainer.copy(alpha = 0.50f),
                                disabledContentColor = VeloxColors.Amber.copy(alpha = 0.65f),
                            ),
                        ) {
                            if (isWakingThis) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(17.dp),
                                    strokeWidth = 2.dp,
                                    color = VeloxColors.Amber,
                                )
                                Spacer(modifier = Modifier.width(6.dp))
                                Text(
                                    text = tr("Avvio..."),
                                    maxLines = 1,
                                    softWrap = false,
                                    overflow = TextOverflow.Ellipsis,
                                    style = MaterialTheme.typography.labelLarge.copy(
                                        fontSize = 14.sp,
                                        fontWeight = FontWeight.Bold,
                                    ),
                                )
                            } else {
                                Text(
                                    text = tr("Accendi"),
                                    maxLines = 1,
                                    softWrap = false,
                                    overflow = TextOverflow.Ellipsis,
                                    style = MaterialTheme.typography.labelLarge.copy(
                                        fontSize = 14.sp,
                                        fontWeight = FontWeight.Bold,
                                    ),
                                )
                            }
                        }

                        OutlinedButton(
                            onClick = onConnectClick,
                            enabled = connectEnabled && !isConnectingThis,
                            modifier = Modifier
                                .weight(1f)
                                .heightIn(min = 50.dp),
                            shape = AetherPillShape,
                            border = BorderStroke(1.dp, GlassCardBorderBrush),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 14.dp),
                            colors = ButtonDefaults.outlinedButtonColors(
                                containerColor = VeloxColors.GlassBase.copy(alpha = 0.72f),
                                contentColor = VeloxColors.TextPrimary,
                            ),
                        ) {
                            if (isConnectingThis) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(16.dp),
                                    strokeWidth = 2.dp,
                                    color = VeloxColors.Cyan,
                                )
                            } else {
                                Text(
                                    text = tr("Connetti"),
                                    maxLines = 1,
                                    softWrap = false,
                                    overflow = TextOverflow.Ellipsis,
                                    style = MaterialTheme.typography.labelLarge.copy(
                                        fontSize = 14.sp,
                                        fontWeight = FontWeight.SemiBold,
                                    ),
                                )
                            }
                        }
                    }
                }

                else -> {
                    Button(
                        onClick = onConnectClick,
                        enabled = connectEnabled && !isConnectingThis,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 50.dp),
                        shape = AetherPillShape,
                        border = BorderStroke(1.dp, GlassCardBorderBrush),
                        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = VeloxColors.ElevatedSurface.copy(alpha = 0.86f),
                            contentColor = VeloxColors.TextPrimary,
                            disabledContainerColor = VeloxColors.SlateContainer,
                            disabledContentColor = VeloxColors.TextMuted,
                        ),
                    ) {
                        if (isConnectingThis) {
                            CircularProgressIndicator(
                                modifier = Modifier.size(18.dp),
                                strokeWidth = 2.dp,
                                color = VeloxColors.Cyan,
                            )
                            Spacer(modifier = Modifier.width(10.dp))
                            Text(
                                text = tr("Connessione in corso..."),
                                style = MaterialTheme.typography.labelLarge.copy(
                                    fontSize = 15.sp,
                                    fontWeight = FontWeight.Bold,
                                ),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        } else {
                            Text(
                                text = tr("Connetti"),
                                style = MaterialTheme.typography.labelLarge.copy(
                                    fontSize = 15.sp,
                                    fontWeight = FontWeight.Bold,
                                ),
                                maxLines = 1,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun CompanionStatusCard(
    state: CompanionLinkState,
    onOpenScreen: () -> Unit,
    onOpenController: () -> Unit,
    onOpenDrop: () -> Unit,
    onDisconnect: () -> Unit,
) {
    val isConnected = state is CompanionLinkState.Connected
    val isReconnecting = state is CompanionLinkState.Reconnecting
    val hostName = when (state) {
        is CompanionLinkState.Connected -> state.hostName
        is CompanionLinkState.Connecting -> state.hostName
        is CompanionLinkState.Reconnecting -> state.hostName
        CompanionLinkState.Disconnected -> ""
    }.ifBlank { "PC" }

    val borderColor = when {
        isConnected -> VeloxColors.EmeraldBorder
        isReconnecting -> VeloxColors.AmberBorder
        else -> AetherActivePillBorder
    }
    val accentColor = when {
        isConnected -> VeloxColors.Emerald
        isReconnecting -> VeloxColors.Amber
        else -> VeloxColors.Cyan
    }
    val titleText = when (state) {
        is CompanionLinkState.Connected -> trf("Collegato a %s", hostName)
        is CompanionLinkState.Connecting -> trf("Collegamento a %s…", hostName)
        is CompanionLinkState.Reconnecting -> trf("Riconnessione a %s…", hostName)
        CompanionLinkState.Disconnected -> ""
    }
    val subtitleText = when (state) {
        is CompanionLinkState.Connected ->
            tr("Companion attivo (0% video) · Foto, SMS, Notifiche, Drop")
        is CompanionLinkState.Connecting ->
            tr("Companion in avvio (0% video)")
        is CompanionLinkState.Reconnecting -> trf(
            "Tentativo %d/%d · In attesa della rete",
            state.attempt,
            CompanionSessionManager.MAX_RECONNECT_ATTEMPTS,
        )
        CompanionLinkState.Disconnected -> ""
    }

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = AetherCardShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.86f),
        border = BorderStroke(1.25.dp, borderColor),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                if (isConnected) {
                    StatusDot(isOnline = true)
                } else {
                    CircularProgressIndicator(
                        modifier = Modifier.size(16.dp),
                        strokeWidth = 2.dp,
                        color = accentColor,
                    )
                }
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = titleText,
                        style = MaterialTheme.typography.titleSmall.copy(
                            fontSize = 15.sp,
                            fontWeight = FontWeight.Bold,
                        ),
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = subtitleText,
                        style = MaterialTheme.typography.bodySmall,
                        color = accentColor,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            if (isConnected) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    VeloxGradientCtaButton(
                        label = tr("Schermo PC"),
                        loading = false,
                        enabled = true,
                        onClick = onOpenScreen,
                        modifier = Modifier.weight(1f),
                    )
                    OutlinedButton(
                        onClick = onOpenController,
                        modifier = Modifier
                            .weight(1f)
                            .heightIn(min = 50.dp),
                        shape = AetherPillShape,
                        border = BorderStroke(1.dp, AetherActivePillBorder),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
                        colors = ButtonDefaults.outlinedButtonColors(
                            containerColor = AetherActivePillFill,
                            contentColor = VeloxColors.CyanOnContainer,
                        ),
                    ) {
                        Text(
                            text = tr("Controller"),
                            maxLines = 1,
                            softWrap = false,
                            overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.labelLarge.copy(
                                fontSize = 13.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            ),
                        )
                    }
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    OutlinedButton(
                        onClick = onOpenDrop,
                        modifier = Modifier
                            .weight(1f)
                            .heightIn(min = 42.dp),
                        shape = AetherPillShape,
                        border = BorderStroke(1.dp, GlassCardBorderBrush),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
                        colors = ButtonDefaults.outlinedButtonColors(
                            containerColor = VeloxColors.GlassBase.copy(alpha = 0.72f),
                            contentColor = VeloxColors.TextPrimary,
                        ),
                    ) {
                        Text(
                            text = tr("Drop"),
                            maxLines = 1,
                            softWrap = false,
                            style = MaterialTheme.typography.labelLarge.copy(
                                fontSize = 13.sp,
                                fontWeight = FontWeight.SemiBold,
                            ),
                        )
                    }
                    OutlinedButton(
                        onClick = onDisconnect,
                        modifier = Modifier
                            .weight(1f)
                            .heightIn(min = 42.dp),
                        shape = AetherPillShape,
                        border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
                        colors = ButtonDefaults.outlinedButtonColors(
                            containerColor = VeloxColors.RoseContainer.copy(alpha = 0.70f),
                            contentColor = VeloxColors.Rose,
                        ),
                    ) {
                        Text(
                            text = tr("Disconnetti"),
                            maxLines = 1,
                            softWrap = false,
                            overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.labelLarge.copy(
                                fontSize = 13.sp,
                                fontWeight = FontWeight.SemiBold,
                            ),
                        )
                    }
                }
            } else {
                OutlinedButton(
                    onClick = onDisconnect,
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 42.dp),
                    shape = AetherPillShape,
                    border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
                    colors = ButtonDefaults.outlinedButtonColors(
                        containerColor = VeloxColors.RoseContainer.copy(alpha = 0.70f),
                        contentColor = VeloxColors.Rose,
                    ),
                ) {
                    Text(
                        text = tr("Disconnetti"),
                        maxLines = 1,
                        softWrap = false,
                        style = MaterialTheme.typography.labelLarge.copy(
                            fontSize = 13.sp,
                            fontWeight = FontWeight.SemiBold,
                        ),
                    )
                }
            }
        }
    }
}

@Composable
private fun VeloxGradientCtaButton(
    label: String,
    loading: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val active = enabled && !loading
    var isFocused by remember { mutableStateOf(false) }
    Box(
        modifier = modifier
            .heightIn(min = 50.dp)
            .clip(AetherPillShape)
            .background(if (active) VeloxCtaGradient else VeloxCtaDisabledGradient)
            .border(
                width = if (isFocused) 2.dp else 1.dp,
                color = if (isFocused) Color.White else VeloxColors.GlassHighlight,
                shape = AetherPillShape,
            )
            .onFocusChanged { isFocused = it.isFocused }
            .clickable(
                enabled = active,
                role = Role.Button,
                onClick = onClick,
            )
            .padding(horizontal = 18.dp, vertical = 13.dp),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.Center,
        ) {
            if (loading) {
                CircularProgressIndicator(
                    modifier = Modifier.size(18.dp),
                    strokeWidth = 2.2.dp,
                    color = VeloxColors.CyanDeep,
                )
                Spacer(modifier = Modifier.width(10.dp))
            }
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge.copy(
                    fontSize = 15.sp,
                    fontWeight = FontWeight.Bold,
                ),
                color = VeloxColors.CyanDeep,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun StatusDot(isOnline: Boolean) {
    val dotSize by animateDpAsState(
        targetValue = if (isOnline) 14.dp else 12.dp,
        animationSpec = tween(durationMillis = 160),
        label = "status_dot_size",
    )
    val dotColor by animateColorAsState(
        targetValue = if (isOnline) VeloxColors.Emerald else VeloxColors.TextMuted,
        animationSpec = tween(durationMillis = 160),
        label = "status_dot_color",
    )
    Canvas(modifier = Modifier.size(dotSize)) {
        val outerR = size.minDimension / 2f
        if (isOnline) {
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(VeloxColors.EmeraldGlow, Color.Transparent),
                    center = center,
                    radius = outerR.coerceAtLeast(1f),
                ),
                radius = outerR,
            )
            drawCircle(
                color = dotColor,
                radius = (outerR * 0.56f).coerceAtLeast(2f),
            )
        } else {
            val stroke = 1.6.dp.toPx()
            drawCircle(
                color = dotColor,
                radius = (outerR * 0.62f - stroke / 2f).coerceAtLeast(1.5f),
                style = Stroke(width = stroke),
            )
        }
    }
}

@Composable
private fun SearchTagRequestCard(
    tag: String,
    isSearching: Boolean,
    enabled: Boolean,
    onSendRequest: () -> Unit,
) {
    Surface(
        onClick = onSendRequest,
        enabled = enabled && !isSearching,
        modifier = Modifier.fillMaxWidth(),
        shape = AetherCardShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.80f),
        border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(48.dp)
                        .clip(RoundedCornerShape(14.dp))
                        .background(DesktopIconGradient)
                        .border(1.dp, VeloxColors.CyanBorder, RoundedCornerShape(14.dp)),
                    contentAlignment = Alignment.Center,
                ) {
                    SearchGlyphIcon(
                        tint = VeloxColors.Cyan,
                        modifier = Modifier.size(22.dp),
                    )
                }

                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(3.dp),
                ) {
                    Text(
                        text = trf("Cerca e aggiungi \"%s\"", tag),
                        style = MaterialTheme.typography.titleMedium.copy(
                            fontSize = 17.sp,
                            lineHeight = 22.sp,
                            fontWeight = FontWeight.Bold,
                        ),
                        color = VeloxColors.TextPrimary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = tr("Invia richiesta di amicizia via Directory Globale, Wi-Fi/LAN o Tailscale"),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextSecondary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            VeloxGradientCtaButton(
                label = if (isSearching) tr("Sto cercando il PC...") else tr("Invia richiesta"),
                loading = isSearching,
                enabled = enabled && !isSearching,
                onClick = onSendRequest,
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

@Composable
private fun EmptyDevicesState(
    isScanning: Boolean,
    onScanQrClick: () -> Unit,
    onFindFriendClick: () -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = AetherCardShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.78f),
        border = BorderStroke(1.dp, GlassCardBorderBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(horizontal = 24.dp, vertical = 30.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(62.dp)
                    .clip(RoundedCornerShape(18.dp))
                    .background(DesktopIconGradient)
                    .border(1.dp, VeloxColors.CyanBorder, RoundedCornerShape(18.dp)),
                contentAlignment = Alignment.Center,
            ) {
                DeviceOsIcon(
                    isMobile = false,
                    tint = VeloxColors.Cyan,
                    modifier = Modifier.size(31.dp),
                )
            }

            Text(
                text = tr("Nessun dispositivo ancora collegato"),
                style = MaterialTheme.typography.titleMedium.copy(
                    fontSize = 19.sp,
                    lineHeight = 25.sp,
                    fontWeight = FontWeight.Bold,
                ),
                color = VeloxColors.TextPrimary,
                textAlign = TextAlign.Center,
            )

            Text(
                text = tr("Aggiungi un PC o telefono con il QR Code, oppure cerca un amico con Nome#12345."),
                style = MaterialTheme.typography.bodyMedium,
                color = VeloxColors.TextSecondary,
                textAlign = TextAlign.Center,
            )

            AnimatedVisibility(
                visible = isScanning,
                enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(14.dp),
                        strokeWidth = 2.dp,
                        color = VeloxColors.Cyan,
                    )
                    Text(
                        text = tr("Sto cercando il PC..."),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.CyanOnContainer,
                    )
                }
            }

            Spacer(modifier = Modifier.height(4.dp))

            // Primary Aether Sky Pill CTA 1: Aggiungi con QR
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 52.dp)
                    .clip(AetherPillShape)
                    .background(VeloxCtaGradient)
                    .border(1.dp, VeloxColors.GlassHighlight, AetherPillShape)
                    .clickable(role = Role.Button, onClick = onScanQrClick)
                    .padding(horizontal = 18.dp, vertical = 14.dp),
                contentAlignment = Alignment.Center,
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.Center,
                ) {
                    QrViewfinderIcon(
                        tint = VeloxColors.CyanDeep,
                        modifier = Modifier.size(20.dp),
                    )
                    Spacer(modifier = Modifier.width(10.dp))
                    Text(
                        text = tr("Aggiungi con QR"),
                        style = MaterialTheme.typography.labelLarge.copy(
                            fontSize = 15.sp,
                            fontWeight = FontWeight.Bold,
                        ),
                        color = VeloxColors.CyanDeep,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            // Secondary Glass Pill CTA 2: Cerca amico (Nome#12345)
            Surface(
                onClick = onFindFriendClick,
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 50.dp),
                shape = AetherPillShape,
                color = VeloxColors.GlassBase.copy(alpha = 0.82f),
                border = BorderStroke(1.dp, GlassCardBorderBrush),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(FluentGlassElevatedFillBrush)
                        .padding(horizontal = 16.dp, vertical = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.Center,
                ) {
                    SearchGlyphIcon(
                        tint = VeloxColors.Cyan,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(modifier = Modifier.width(10.dp))
                    Text(
                        text = tr("Cerca amico (Nome#12345)"),
                        style = MaterialTheme.typography.labelLarge.copy(
                            fontSize = 15.sp,
                            fontWeight = FontWeight.SemiBold,
                        ),
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
private fun EmptySearchState(
    query: String,
    onClearSearch: () -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = AetherCardShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.78f),
        border = BorderStroke(1.dp, GlassCardBorderBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(22.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                text = trf("Nessun dispositivo trovato per «%s»", query),
                style = MaterialTheme.typography.bodyMedium,
                color = VeloxColors.TextSecondary,
                textAlign = TextAlign.Center,
            )
            OutlinedButton(
                onClick = onClearSearch,
                modifier = Modifier.heightIn(min = 48.dp),
                shape = AetherPillShape,
                border = BorderStroke(1.dp, AetherActivePillBorder),
                colors = ButtonDefaults.outlinedButtonColors(
                    containerColor = AetherActivePillFill,
                    contentColor = VeloxColors.CyanOnContainer,
                ),
            ) {
                Text(
                    text = tr("Cancella ricerca"),
                    style = MaterialTheme.typography.labelLarge,
                    color = VeloxColors.CyanOnContainer,
                )
            }
        }
    }
}

@Composable
private fun PendingShareBanner(
    pendingFileCount: Int,
    isUrl: Boolean = false,
    onDismiss: () -> Unit,
) {
    val message = when {
        pendingFileCount == 1 -> tr("1 file pronto da inviare al PC — tocca Connetti su un dispositivo")
        pendingFileCount > 1 -> trf("%d file pronti da inviare al PC — tocca Connetti su un dispositivo", pendingFileCount)
        isUrl -> tr("Link pronto da aprire sul PC — tocca Connetti")
        else -> tr("Testo pronto da inviare al PC — tocca Connetti su un dispositivo")
    }
    val dismissShareDesc = tr("Annulla condivisione in attesa")

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(22.dp),
        color = VeloxColors.CyanContainer.copy(alpha = 0.86f),
        border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(start = 14.dp, end = 4.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(8.dp)
                    .background(VeloxColors.Cyan, CircleShape),
            )
            Text(
                text = message,
                style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                color = VeloxColors.CyanOnContainer,
                modifier = Modifier.weight(1f),
            )
            Surface(
                onClick = onDismiss,
                modifier = Modifier
                    .size(40.dp)
                    .semantics { contentDescription = dismissShareDesc },
                shape = CircleShape,
                color = Color.Transparent,
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Text(
                        text = "×",
                        style = MaterialTheme.typography.titleMedium,
                        color = VeloxColors.CyanOnContainer,
                    )
                }
            }
        }
    }
}

@Composable
private fun FeedbackBanner(
    message: String,
    isError: Boolean,
    onDismiss: () -> Unit,
) {
    val bg = if (isError) VeloxColors.RoseContainer else VeloxColors.EmeraldContainer
    val border = if (isError) VeloxColors.RoseBorder else VeloxColors.EmeraldBorder
    val fg = if (isError) VeloxColors.RoseOnContainer else VeloxColors.EmeraldOnContainer

    val closeNoticeDesc = tr("Chiudi avviso")
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(22.dp),
        color = bg.copy(alpha = 0.88f),
        border = BorderStroke(1.dp, border),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(start = 14.dp, end = 4.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = message,
                style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                color = fg,
                modifier = Modifier.weight(1f),
            )
            Surface(
                onClick = onDismiss,
                modifier = Modifier
                    .size(40.dp)
                    .semantics { contentDescription = closeNoticeDesc },
                shape = CircleShape,
                color = Color.Transparent,
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Text(
                        text = "×",
                        style = MaterialTheme.typography.titleMedium,
                        color = fg,
                    )
                }
            }
        }
    }
}

@Composable
private fun WaitingForPcApprovalDialog(
    pairing: PendingPairingUi,
    onCancel: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onCancel,
        containerColor = VeloxColors.SlateSurface,
        titleContentColor = VeloxColors.TextPrimary,
        textContentColor = VeloxColors.TextSecondary,
        shape = RoundedCornerShape(20.dp),
        title = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                CircularProgressIndicator(
                    modifier = Modifier.size(20.dp),
                    strokeWidth = 2.5.dp,
                    color = VeloxColors.Cyan,
                )
                Text(
                    text = tr("Conferma sul PC"),
                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.TextPrimary,
                )
            }
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    text = tr("In attesa che l'altro dispositivo accetti..."),
                    style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.SemiBold),
                    color = VeloxColors.CyanOnContainer,
                )
                val boldPrimary = SpanStyle(
                    fontWeight = FontWeight.Bold,
                    color = VeloxColors.TextPrimary,
                )
                val boldCode = SpanStyle(
                    fontWeight = FontWeight.Bold,
                    color = VeloxColors.Emerald,
                )
                Text(
                    text = buildAnnotatedString {
                        append(tr("Sul PC "))
                        withStyle(boldPrimary) { append(pairing.targetName) }
                        append(tr(" è apparsa una finestra di conferma in Velox. "))
                        if (pairing.securityCode.isNotBlank()) {
                            append(tr("Verifica che il codice "))
                            withStyle(boldCode) { append(pairing.securityCode) }
                            append(tr(" sia uguale e premi "))
                        } else {
                            append(tr("Premi "))
                        }
                        withStyle(boldPrimary) { append(tr("Consenti")) }
                        append(tr(" sul PC."))
                    },
                    style = MaterialTheme.typography.bodyMedium,
                    color = VeloxColors.TextSecondary,
                )
                if (pairing.securityCode.isNotBlank()) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        color = VeloxColors.Obsidian,
                        border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                    ) {
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 14.dp, vertical = 10.dp),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                text = tr("CODICE DI SICUREZZA"),
                                style = MaterialTheme.typography.labelSmall,
                                color = VeloxColors.TextMuted,
                            )
                            Text(
                                text = pairing.securityCode,
                                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.Emerald,
                            )
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = onCancel,
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text(tr("Annulla"), color = VeloxColors.TextSecondary)
            }
        },
    )
}

@Composable
private fun SettingsOverlayScreen(
    settingsNotice: String?,
    onDismissSettingsNotice: () -> Unit,
    deviceName: String,
    onEditDeviceNameClick: () -> Unit,
    hostActive: Boolean,
    phoneHostState: PhoneHostUiState,
    isA11yEnabled: Boolean,
    shareNotice: String?,
    shareError: String?,
    copyingFriendInvite: Boolean,
    onStartShare: () -> Unit,
    onStopShare: () -> Unit,
    onOpenAccessibility: () -> Unit,
    onOpenPhoneLinkSetup: () -> Unit,
    companionAutoLinkEnabled: Boolean,
    onToggleCompanionAutoLink: (Boolean) -> Unit,
    pcToPhoneNotificationsEnabled: Boolean,
    onTogglePcToPhoneNotifications: (Boolean) -> Unit,
    veloxDriveEnabled: Boolean,
    onToggleVeloxDrive: (Boolean) -> Unit,
    onSyncVeloxDriveNow: () -> Unit,
    notificationBridgeEnabled: Boolean,
    isNotifListenerGranted: Boolean,
    onToggleNotificationBridge: (Boolean) -> Unit,
    onOpenNotificationListenerSettings: () -> Unit,
    hasPhotosPermission: Boolean,
    hasSmsPermission: Boolean,
    hasContactsPermission: Boolean,
    hasDndPolicyPermission: Boolean,
    onRequestPhotosPermission: () -> Unit,
    onRequestSmsPermission: () -> Unit,
    onRequestContactsPermission: () -> Unit,
    onRequestDndPolicyPermission: () -> Unit,
    onCopyShareUri: () -> Unit,
    onCopyFriendInvite: () -> Unit,
    installedVersion: String,
    availableUpdate: AvailableAppUpdate?,
    updateChecking: Boolean,
    updateDownloading: Boolean,
    updateDownloadProgress: Int,
    updateStatusText: String?,
    updateErrorText: String?,
    onCheckUpdates: () -> Unit,
    onInstallUpdate: () -> Unit,
    showAdvanced: Boolean,
    onToggleAdvanced: () -> Unit,
    selectedProfile: FfiQualityProfile,
    onSelectProfile: (FfiQualityProfile) -> Unit,
    selectedCodec: FfiCodec,
    onSelectCodec: (FfiCodec) -> Unit,
    statsHudEnabled: Boolean,
    onToggleStatsHud: (Boolean) -> Unit,
    sharpChroma444Enabled: Boolean,
    onToggleSharpChroma444: (Boolean) -> Unit,
    cloudSignalingEnabled: Boolean,
    onToggleCloudSignaling: (Boolean) -> Unit,
    hostInput: String,
    onHostInputChange: (String) -> Unit,
    pinInput: String,
    onPinInputChange: (String) -> Unit,
    portText: String,
    onPortTextChange: (String) -> Unit,
    manualNotice: String?,
    keyNotice: String?,
    keyError: String?,
    canManualConnect: Boolean,
    onSavePersonalKey: () -> Unit,
    onManualConnect: () -> Unit,
    localUserTag: String?,
    onCopyUserTag: () -> Unit,
    onEditUserTag: () -> Unit,
    onAddByTagClick: () -> Unit,
    signalingServerInput: String,
    onSignalingInputChange: (String) -> Unit,
    signalingNotice: String?,
    signalingError: String?,
    onSaveSignalingServer: () -> Unit,
    relayServerInput: String,
    onRelayInputChange: (String) -> Unit,
    relayNotice: String?,
    relayError: String?,
    onSaveRelayServer: () -> Unit,
    tailscaleApiKeyInput: String,
    onTailscaleKeyChange: (String) -> Unit,
    tailscaleKeyNotice: String?,
    tailscaleKeyError: String?,
    onSaveTailscaleKey: () -> Unit,
    githubTokenInput: String,
    onGitHubTokenChange: (String) -> Unit,
    githubTokenNotice: String?,
    githubTokenError: String?,
    onSaveGitHubToken: () -> Unit,
    certPin: String?,
    onClearCertPin: () -> Unit,
    diagState: DiagnosticsState,
    isTesting: Boolean,
    selfTestResult: SelfTestResult?,
    onRunSelfTest: () -> Unit,
    onClose: () -> Unit,
) {
    Box(
        modifier = Modifier.fillMaxSize(),
    ) {
        Scaffold(
            modifier = Modifier.fillMaxSize(),
            containerColor = Color.Transparent,
            contentWindowInsets = WindowInsets.safeDrawing,
        ) { innerPadding ->
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(innerPadding)
                    .consumeWindowInsets(innerPadding)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 18.dp, vertical = 16.dp),
                contentAlignment = Alignment.TopCenter,
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .widthIn(max = 520.dp),
                    verticalArrangement = Arrangement.spacedBy(16.dp),
                ) {
                    // Settings Header
                    val backToHomeDesc = tr("Torna alla Home")
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Surface(
                            onClick = onClose,
                            modifier = Modifier
                                .size(48.dp)
                                .semantics { contentDescription = backToHomeDesc },
                            shape = CircleShape,
                            color = VeloxColors.GlassBase.copy(alpha = 0.80f),
                            border = BorderStroke(1.dp, GlassCardBorderBrush),
                        ) {
                            Box(
                                modifier = Modifier.background(FluentGlassElevatedFillBrush),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = "←",
                                    style = MaterialTheme.typography.titleMedium.copy(
                                        fontSize = 20.sp,
                                        fontWeight = FontWeight.Bold,
                                    ),
                                    color = VeloxColors.TextPrimary,
                                )
                            }
                        }

                        Text(
                            text = tr("Impostazioni"),
                            style = MaterialTheme.typography.headlineMedium.copy(
                                fontSize = 22.sp,
                                lineHeight = 28.sp,
                                fontWeight = FontWeight.Bold,
                            ),
                            color = VeloxColors.TextPrimary,
                        )
                    }

                    if (settingsNotice != null) {
                        FeedbackBanner(
                            message = settingsNotice,
                            isError = false,
                            onDismiss = onDismissSettingsNotice,
                        )
                    }

                    // PART 1: GENERALE
                    SectionHeaderRow(title = tr("Generale"))

                    // 0. Lingua / Language (istantaneo tramite I18n.language)
                    val currentLanguage = I18n.language
                    val settingsContext = LocalContext.current
                    SettingsCard {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                text = tr("Lingua"),
                                style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.TextPrimary,
                                modifier = Modifier.widthIn(min = 68.dp),
                            )
                            Surface(
                                modifier = Modifier.weight(1f),
                                shape = AetherPillShape,
                                color = VeloxColors.Obsidian,
                                border = BorderStroke(1.dp, GlassCardBorderBrush),
                            ) {
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(3.dp),
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    SegmentedOptionPill(
                                        label = "Italiano",
                                        selected = currentLanguage == I18n.Lang.IT,
                                        onClick = { I18n.setLanguage(settingsContext, I18n.Lang.IT) },
                                        modifier = Modifier.weight(1f),
                                    )
                                    SegmentedOptionPill(
                                        label = "English",
                                        selected = currentLanguage == I18n.Lang.EN,
                                        onClick = { I18n.setLanguage(settingsContext, I18n.Lang.EN) },
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                            }
                        }
                    }

                    // 0b. Aspetto (Tema, Stile, Colore accento — aggiornamento live istantaneo)
                    val appearance by VeloxThemeStore.config.collectAsState()
                    SettingsCard {
                        Text(
                            text = tr("Aspetto"),
                            style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                            color = VeloxColors.TextPrimary,
                        )

                        // Tema: Scuro | Chiaro | Sistema
                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(
                                text = tr("Tema"),
                                style = MaterialTheme.typography.labelMedium,
                                color = VeloxColors.TextSecondary,
                            )
                            Surface(
                                modifier = Modifier.fillMaxWidth(),
                                shape = AetherPillShape,
                                color = VeloxColors.Obsidian,
                                border = BorderStroke(1.dp, GlassCardBorderBrush),
                            ) {
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(3.dp),
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    SegmentedOptionPill(
                                        label = tr("Scuro"),
                                        selected = appearance.themeMode == VeloxPrefs.THEME_DARK,
                                        onClick = {
                                            VeloxThemeStore.setThemeMode(
                                                settingsContext,
                                                VeloxPrefs.THEME_DARK,
                                            )
                                        },
                                        modifier = Modifier.weight(1f),
                                    )
                                    SegmentedOptionPill(
                                        label = tr("Chiaro"),
                                        selected = appearance.themeMode == VeloxPrefs.THEME_LIGHT,
                                        onClick = {
                                            VeloxThemeStore.setThemeMode(
                                                settingsContext,
                                                VeloxPrefs.THEME_LIGHT,
                                            )
                                        },
                                        modifier = Modifier.weight(1f),
                                    )
                                    SegmentedOptionPill(
                                        label = tr("Sistema"),
                                        selected = appearance.themeMode == VeloxPrefs.THEME_SYSTEM,
                                        onClick = {
                                            VeloxThemeStore.setThemeMode(
                                                settingsContext,
                                                VeloxPrefs.THEME_SYSTEM,
                                            )
                                        },
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                            }
                        }

                        // Stile: Aether Glass | Semplice
                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(
                                text = tr("Stile"),
                                style = MaterialTheme.typography.labelMedium,
                                color = VeloxColors.TextSecondary,
                            )
                            Surface(
                                modifier = Modifier.fillMaxWidth(),
                                shape = AetherPillShape,
                                color = VeloxColors.Obsidian,
                                border = BorderStroke(1.dp, GlassCardBorderBrush),
                            ) {
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(3.dp),
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    SegmentedOptionPill(
                                        label = tr("Aether Glass"),
                                        selected = appearance.styleMode == VeloxPrefs.STYLE_GLASS,
                                        onClick = {
                                            VeloxThemeStore.setStyleMode(
                                                settingsContext,
                                                VeloxPrefs.STYLE_GLASS,
                                            )
                                        },
                                        modifier = Modifier.weight(1f),
                                    )
                                    SegmentedOptionPill(
                                        label = tr("Semplice"),
                                        selected = appearance.styleMode == VeloxPrefs.STYLE_SIMPLE,
                                        onClick = {
                                            VeloxThemeStore.setStyleMode(
                                                settingsContext,
                                                VeloxPrefs.STYLE_SIMPLE,
                                            )
                                        },
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                            }
                        }

                        // Colore accento: 6 swatches (360dp-safe, 44dp touch targets)
                        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(
                                text = tr("Colore accento"),
                                style = MaterialTheme.typography.labelMedium,
                                color = VeloxColors.TextSecondary,
                            )
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                val isDarkPalette = LocalAetherPalette.current.isDark
                                for (spec in AetherAccentCatalog) {
                                    val selected = appearance.accentColor == spec.key
                                    val swatchColor = if (isDarkPalette) spec.primary else spec.lightPrimary
                                    val swatchName = if (currentLanguage == I18n.Lang.EN) {
                                        spec.labelEn
                                    } else {
                                        spec.labelIt
                                    }
                                    val swatchDesc = trf("Accento %s", swatchName)
                                    Surface(
                                        onClick = {
                                            VeloxThemeStore.setAccentColor(
                                                settingsContext,
                                                spec.key,
                                            )
                                        },
                                        modifier = Modifier
                                            .size(44.dp)
                                            .semantics { contentDescription = swatchDesc },
                                        shape = CircleShape,
                                        color = if (selected) {
                                            swatchColor.copy(alpha = 0.22f)
                                        } else {
                                            Color.Transparent
                                        },
                                        border = BorderStroke(
                                            width = if (selected) 2.dp else 1.dp,
                                            color = if (selected) swatchColor else VeloxColors.SlateBorder,
                                        ),
                                    ) {
                                        Box(contentAlignment = Alignment.Center) {
                                            Box(
                                                modifier = Modifier
                                                    .size(26.dp)
                                                    .clip(CircleShape)
                                                    .background(swatchColor),
                                                contentAlignment = Alignment.Center,
                                            ) {
                                                if (selected) {
                                                    Text(
                                                        text = "✓",
                                                        style = MaterialTheme.typography.labelMedium.copy(
                                                            fontWeight = FontWeight.Bold,
                                                        ),
                                                        color = VeloxColors.CyanDeep,
                                                    )
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // 1. Nome di questo dispositivo
                    SettingsCard {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = tr("Nome di questo dispositivo"),
                                    style = MaterialTheme.typography.labelMedium,
                                    color = VeloxColors.TextSecondary,
                                )
                                Text(
                                    text = deviceName,
                                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            OutlinedButton(
                                onClick = onEditDeviceNameClick,
                                modifier = Modifier.heightIn(min = 44.dp),
                                shape = AetherPillShape,
                                border = BorderStroke(1.dp, AetherActivePillBorder),
                                colors = ButtonDefaults.outlinedButtonColors(
                                    containerColor = AetherActivePillFill,
                                    contentColor = VeloxColors.CyanOnContainer,
                                ),
                            ) {
                                Text(tr("Modifica"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.CyanOnContainer)
                            }
                        }
                    }

                    // 2. Condividi questo telefono (Share Phone)
                    SettingsCard {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = tr("Condividi questo telefono"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    StatusDot(isOnline = hostActive)
                                    Text(
                                        text = if (hostActive) tr("Condivisione attiva") else tr("Disattiva"),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = if (hostActive) VeloxColors.Emerald else VeloxColors.TextMuted,
                                    )
                                }
                            }
                        }

                        Button(
                            onClick = { if (hostActive) onStopShare() else onStartShare() },
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 48.dp),
                            shape = AetherPillShape,
                            colors = if (hostActive) {
                                ButtonDefaults.buttonColors(
                                    containerColor = VeloxColors.Rose,
                                    contentColor = VeloxColors.CyanDeep,
                                )
                            } else {
                                ButtonDefaults.buttonColors(
                                    containerColor = VeloxColors.Cyan,
                                    contentColor = VeloxColors.CyanDeep,
                                )
                            },
                        ) {
                            Text(
                                text = if (hostActive) tr("Ferma condivisione") else tr("Avvia condivisione"),
                                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                            )
                        }

                        if (hostActive) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                OutlinedButton(
                                    onClick = onCopyShareUri,
                                    modifier = Modifier
                                        .weight(1f)
                                        .heightIn(min = 44.dp),
                                    shape = AetherPillShape,
                                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                                ) {
                                    Text(tr("Copia link"), style = MaterialTheme.typography.labelMedium, color = VeloxColors.Cyan)
                                }
                                OutlinedButton(
                                    onClick = onCopyFriendInvite,
                                    enabled = !copyingFriendInvite,
                                    modifier = Modifier
                                        .weight(1f)
                                        .heightIn(min = 44.dp),
                                    shape = AetherPillShape,
                                    border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                ) {
                                    Text(
                                        text = if (copyingFriendInvite) "..." else tr("Invito amico"),
                                        style = MaterialTheme.typography.labelMedium,
                                        color = VeloxColors.TextPrimary,
                                    )
                                }
                            }
                            if (phoneHostState.pairingCode.isNotBlank()) {
                                Text(
                                    text = trf("PIN sessione: %s", phoneHostState.pairingCode),
                                    style = MaterialTheme.typography.labelMedium,
                                    color = VeloxColors.Cyan,
                                )
                            }
                        }

                        HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = tr("Controllo touch da PC"),
                                    style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                                    color = VeloxColors.TextPrimary,
                                )
                                Text(
                                    text = if (isA11yEnabled) {
                                        tr("Accessibilità attiva")
                                    } else {
                                        tr("Necessaria per toccare il telefono dal PC")
                                    },
                                    style = MaterialTheme.typography.bodySmall,
                                    color = if (isA11yEnabled) VeloxColors.Emerald else VeloxColors.TextMuted,
                                )
                            }
                            if (!isA11yEnabled) {
                                Spacer(modifier = Modifier.width(8.dp))
                                OutlinedButton(
                                    onClick = onOpenAccessibility,
                                    modifier = Modifier.heightIn(min = 44.dp),
                                    shape = AetherPillShape,
                                    border = BorderStroke(1.dp, VeloxColors.AmberBorder),
                                ) {
                                    Text(tr("Abilita"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.Amber)
                                }
                            }
                        }

                        if (shareNotice != null) {
                            Text(text = shareNotice, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Emerald)
                        }
                        if (shareError != null) {
                            Text(text = shareError, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                        }
                    }

                    // 2a-bis. Auto-collega al PC (Companion in background, 0% video)
                    SettingsCard {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = tr("Configura Collegamento al Telefono"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )
                                Text(
                                    text = tr("Permessi guidati e sincronizzazione istantanea Foto, SMS, Contatti, Chiamate e Notifiche."),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VeloxColors.TextSecondary,
                                )
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            var setupFocused by remember { mutableStateOf(false) }
                            OutlinedButton(
                                onClick = onOpenPhoneLinkSetup,
                                modifier = Modifier
                                    .heightIn(min = 44.dp)
                                    .onFocusChanged { setupFocused = it.isFocused },
                                shape = AetherPillShape,
                                border = BorderStroke(
                                    if (setupFocused) 2.dp else 1.dp,
                                    if (setupFocused) VeloxColors.Cyan else VeloxColors.CyanBorder,
                                ),
                            ) {
                                Text(
                                    text = tr("Configura"),
                                    style = MaterialTheme.typography.labelLarge,
                                    color = VeloxColors.Cyan,
                                )
                            }
                        }

                        HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = tr("Collega automaticamente al PC (Companion)"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    StatusDot(isOnline = companionAutoLinkEnabled)
                                    Text(
                                        text = if (companionAutoLinkEnabled) tr("Attivo") else tr("Disattivo"),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = if (companionAutoLinkEnabled) VeloxColors.Emerald else VeloxColors.TextMuted,
                                    )
                                }
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            Switch(
                                checked = companionAutoLinkEnabled,
                                onCheckedChange = onToggleCompanionAutoLink,
                                colors = SwitchDefaults.colors(
                                    checkedThumbColor = VeloxColors.CyanDeep,
                                    checkedTrackColor = VeloxColors.Cyan,
                                    uncheckedThumbColor = VeloxColors.TextSecondary,
                                    uncheckedTrackColor = VeloxColors.SlateContainer,
                                    uncheckedBorderColor = VeloxColors.SlateBorder,
                                ),
                            )
                        }
                        Text(
                            text = tr("Collega il telefono in background (0% video, 0% GPU) all'ultimo PC associato quando è online, per Foto, SMS, Notifiche, Drop e Quick Actions."),
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.TextSecondary,
                        )
                    }

                    // 2a-ter. Notifiche PC -> Telefono & Velox Drive (v0.26.0 Companion V3)
                    SettingsCard {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = tr("Notifiche PC → Telefono"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    StatusDot(isOnline = pcToPhoneNotificationsEnabled)
                                    Text(
                                        text = if (pcToPhoneNotificationsEnabled) tr("Attivo") else tr("Disattivo"),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = if (pcToPhoneNotificationsEnabled) VeloxColors.Emerald else VeloxColors.TextMuted,
                                    )
                                }
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            Switch(
                                checked = pcToPhoneNotificationsEnabled,
                                onCheckedChange = onTogglePcToPhoneNotifications,
                                colors = SwitchDefaults.colors(
                                    checkedThumbColor = VeloxColors.CyanDeep,
                                    checkedTrackColor = VeloxColors.Cyan,
                                    uncheckedThumbColor = VeloxColors.TextSecondary,
                                    uncheckedTrackColor = VeloxColors.SlateContainer,
                                    uncheckedBorderColor = VeloxColors.SlateBorder,
                                ),
                            )
                        }
                        Text(
                            text = tr("Ricevi sul telefono gli avvisi e le notifiche inoltrate dal PC Velox collegato."),
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.TextSecondary,
                        )

                        HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = tr("Velox Drive"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    StatusDot(isOnline = veloxDriveEnabled)
                                    Text(
                                        text = if (veloxDriveEnabled) tr("Attivo") else tr("Disattivo"),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = if (veloxDriveEnabled) VeloxColors.Emerald else VeloxColors.TextMuted,
                                    )
                                }
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            Switch(
                                checked = veloxDriveEnabled,
                                onCheckedChange = onToggleVeloxDrive,
                                colors = SwitchDefaults.colors(
                                    checkedThumbColor = VeloxColors.CyanDeep,
                                    checkedTrackColor = VeloxColors.Cyan,
                                    uncheckedThumbColor = VeloxColors.TextSecondary,
                                    uncheckedTrackColor = VeloxColors.SlateContainer,
                                    uncheckedBorderColor = VeloxColors.SlateBorder,
                                ),
                            )
                        }
                        Text(
                            text = tr("Cartella condivisa bidirezionale automatica (Android/data/com.velox.remote/files/VeloxDrive) con il PC collegato."),
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.TextSecondary,
                        )
                        var syncDriveFocused by remember { mutableStateOf(false) }
                        OutlinedButton(
                            onClick = onSyncVeloxDriveNow,
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 44.dp)
                                .onFocusChanged { syncDriveFocused = it.isFocused },
                            shape = AetherPillShape,
                            border = BorderStroke(
                                if (syncDriveFocused) 2.dp else 1.dp,
                                if (syncDriveFocused) VeloxColors.Cyan else VeloxColors.CyanBorder,
                            ),
                        ) {
                            Text(
                                text = tr("Sincronizza ora"),
                                style = MaterialTheme.typography.labelLarge,
                                color = VeloxColors.Cyan,
                            )
                        }
                    }

                    // 2b. Bridge Notifiche verso PC (opt-in privacy-first)
                    SettingsCard {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = tr("Bridge Notifiche verso PC"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )
                                val bridgeActive = notificationBridgeEnabled && isNotifListenerGranted
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    StatusDot(isOnline = bridgeActive)
                                    Text(
                                        text = when {
                                            bridgeActive -> tr("Attivo")
                                            notificationBridgeEnabled -> tr("Permesso richiesto")
                                            else -> tr("Disattivo")
                                        },
                                        style = MaterialTheme.typography.bodySmall,
                                        color = when {
                                            bridgeActive -> VeloxColors.Emerald
                                            notificationBridgeEnabled -> VeloxColors.Amber
                                            else -> VeloxColors.TextMuted
                                        },
                                    )
                                }
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            Switch(
                                checked = notificationBridgeEnabled,
                                onCheckedChange = onToggleNotificationBridge,
                                colors = SwitchDefaults.colors(
                                    checkedThumbColor = VeloxColors.CyanDeep,
                                    checkedTrackColor = VeloxColors.Cyan,
                                    uncheckedThumbColor = VeloxColors.TextSecondary,
                                    uncheckedTrackColor = VeloxColors.SlateContainer,
                                    uncheckedBorderColor = VeloxColors.SlateBorder,
                                ),
                            )
                        }

                        Text(
                            text = tr("Mostra le notifiche del telefono sul PC connesso con risposta rapida e chiusura sincronizzata."),
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.TextSecondary,
                        )

                        if (!isNotifListenerGranted) {
                            HorizontalDivider(color = VeloxColors.SlateBorderSubtle)
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Text(
                                    text = tr("Consenti l'accesso alle notifiche di Android per attivare il bridge."),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = if (notificationBridgeEnabled) VeloxColors.Amber else VeloxColors.TextMuted,
                                    modifier = Modifier.weight(1f),
                                )
                                Spacer(modifier = Modifier.width(8.dp))
                                OutlinedButton(
                                    onClick = onOpenNotificationListenerSettings,
                                    modifier = Modifier.heightIn(min = 44.dp),
                                    shape = AetherPillShape,
                                    border = BorderStroke(
                                        1.dp,
                                        if (notificationBridgeEnabled) VeloxColors.AmberBorder else VeloxColors.CyanBorder,
                                    ),
                                ) {
                                    Text(
                                        text = tr("Abilita"),
                                        style = MaterialTheme.typography.labelLarge,
                                        color = if (notificationBridgeEnabled) VeloxColors.Amber else VeloxColors.Cyan,
                                    )
                                }
                            }
                        }
                    }

                    // 2c. Integrazione Telefono (Foto, SMS, Contatti, DND — opt-in granulare)
                    SettingsCard {
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text(
                                text = tr("Integrazione Telefono (Foto, SMS, Contatti, DND)"),
                                style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.TextPrimary,
                            )
                            Text(
                                text = tr("Concedi solo ciò che vuoi condividere con il PC connesso. Nessuna attività in background a riposo."),
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.TextSecondary,
                            )
                        }

                        Column(
                            modifier = Modifier.fillMaxWidth(),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                PhoneDataPermissionPill(
                                    label = tr("Foto"),
                                    granted = hasPhotosPermission,
                                    onClick = onRequestPhotosPermission,
                                    modifier = Modifier.weight(1f),
                                )
                                PhoneDataPermissionPill(
                                    label = tr("SMS"),
                                    granted = hasSmsPermission,
                                    onClick = onRequestSmsPermission,
                                    modifier = Modifier.weight(1f),
                                )
                            }
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                PhoneDataPermissionPill(
                                    label = tr("Contatti"),
                                    granted = hasContactsPermission,
                                    onClick = onRequestContactsPermission,
                                    modifier = Modifier.weight(1f),
                                )
                                PhoneDataPermissionPill(
                                    label = tr("Non Disturbare"),
                                    granted = hasDndPolicyPermission,
                                    onClick = onRequestDndPolicyPermission,
                                    modifier = Modifier.weight(1f),
                                )
                            }
                        }
                    }

                    // 3. Aggiornamenti app (all update errors stay strictly here)
                    SettingsCard {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = tr("Aggiornamenti app"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )
                                Text(
                                    text = trf("Versione installata: v%s", installedVersion),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VeloxColors.TextSecondary,
                                )
                            }
                        }

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            OutlinedButton(
                                onClick = onCheckUpdates,
                                enabled = !updateChecking && !updateDownloading,
                                modifier = Modifier
                                    .weight(1f)
                                    .heightIn(min = 46.dp),
                                shape = AetherPillShape,
                                border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                            ) {
                                if (updateChecking) {
                                    CircularProgressIndicator(
                                        modifier = Modifier.size(16.dp),
                                        strokeWidth = 2.dp,
                                        color = VeloxColors.Cyan,
                                    )
                                    Spacer(modifier = Modifier.width(8.dp))
                                    Text(tr("Controllo..."), style = MaterialTheme.typography.labelLarge, color = VeloxColors.TextSecondary)
                                } else {
                                    Text(tr("Controlla aggiornamenti"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.TextPrimary)
                                }
                            }

                            if (availableUpdate != null) {
                                Button(
                                    onClick = onInstallUpdate,
                                    enabled = !updateDownloading,
                                    modifier = Modifier.heightIn(min = 46.dp),
                                    shape = AetherPillShape,
                                    colors = ButtonDefaults.buttonColors(
                                        containerColor = VeloxColors.Cyan,
                                        contentColor = VeloxColors.CyanDeep,
                                    ),
                                ) {
                                    Text(
                                        text = if (updateDownloading) "$updateDownloadProgress%" else trf("Installa v%s", availableUpdate.versionName),
                                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                                    )
                                }
                            }
                        }

                        if (updateStatusText != null) {
                            Text(
                                text = updateStatusText,
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.Emerald,
                            )
                        }
                        if (updateErrorText != null) {
                            Text(
                                text = updateErrorText,
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.Rose,
                            )
                        }
                    }

                    // PART 2: AVANZATE (COLLAPSED BY DEFAULT)
                    val advToggleBg by animateColorAsState(
                        targetValue = if (showAdvanced) {
                            VeloxColors.GlassBase.copy(alpha = 0.86f)
                        } else {
                            VeloxColors.GlassBase.copy(alpha = 0.74f)
                        },
                        animationSpec = tween(durationMillis = 160),
                        label = "settings_adv_bg",
                    )
                    Surface(
                        onClick = onToggleAdvanced,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 54.dp),
                        shape = AetherCardShape,
                        color = advToggleBg,
                        border = BorderStroke(
                            1.dp,
                            if (showAdvanced) GlassCardBorderActiveBrush else GlassCardBorderBrush,
                        ),
                    ) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .background(if (showAdvanced) FluentGlassElevatedFillBrush else FluentGlassFillBrush)
                                .padding(horizontal = 16.dp, vertical = 14.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Text(
                                text = if (showAdvanced) "▾ ${tr("Avanzate")}" else "▸ ${tr("Avanzate")}",
                                style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.TextPrimary,
                            )
                            Text(
                                text = if (showAdvanced) tr("Nascondi") else tr("Video, IP manuale, rete"),
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.TextMuted,
                            )
                        }
                    }

                    AnimatedVisibility(
                        visible = showAdvanced,
                        enter = fadeIn(tween(160)) + expandVertically(tween(160)) +
                            scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + shrinkVertically(tween(130)) +
                            scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
                            // Quality, Codec, Chroma 4:4:4 & Stats HUD (default OFF)
                            QualityAndCodecPanel(
                                selectedProfile = selectedProfile,
                                onSelectProfile = onSelectProfile,
                                selectedCodec = selectedCodec,
                                onSelectCodec = onSelectCodec,
                                showStatsHud = statsHudEnabled,
                                onToggleStatsHud = onToggleStatsHud,
                                sharpChroma444Enabled = sharpChroma444Enabled,
                                onToggleSharpChroma444 = onToggleSharpChroma444,
                            )

                            // Connessione manuale
                            SettingsCard {
                                Text(
                                    text = tr("Connessione manuale"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )

                                OutlinedTextField(
                                    value = hostInput,
                                    onValueChange = onHostInputChange,
                                    singleLine = true,
                                    label = { Text(tr("IP PC o Link velox://")) },
                                    placeholder = { Text(tr("es. 192.168.1.10 oppure velox://pair?...")) },
                                    keyboardOptions = KeyboardOptions(
                                        keyboardType = KeyboardType.Ascii,
                                        autoCorrectEnabled = false,
                                        imeAction = ImeAction.Next,
                                    ),
                                    modifier = Modifier.fillMaxWidth(),
                                    shape = RoundedCornerShape(12.dp),
                                    colors = veloxFieldColors(),
                                )

                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                ) {
                                    OutlinedTextField(
                                        value = pinInput,
                                        onValueChange = onPinInputChange,
                                        singleLine = true,
                                        label = { Text(tr("Chiave Personale o PIN")) },
                                        placeholder = { Text(tr("Opzionale")) },
                                        visualTransformation = PasswordVisualTransformation(),
                                        keyboardOptions = KeyboardOptions(
                                            keyboardType = KeyboardType.Password,
                                            autoCorrectEnabled = false,
                                            imeAction = ImeAction.Next,
                                        ),
                                        modifier = Modifier.weight(1.7f),
                                        shape = RoundedCornerShape(12.dp),
                                        colors = veloxFieldColors(),
                                    )

                                    OutlinedTextField(
                                        value = portText,
                                        onValueChange = onPortTextChange,
                                        singleLine = true,
                                        label = { Text(tr("Porta UDP")) },
                                        keyboardOptions = KeyboardOptions(
                                            keyboardType = KeyboardType.Number,
                                            imeAction = ImeAction.Done,
                                        ),
                                        modifier = Modifier.weight(1f),
                                        shape = RoundedCornerShape(12.dp),
                                        colors = veloxFieldColors(),
                                    )
                                }

                                if (manualNotice != null) {
                                    Text(text = manualNotice, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Emerald)
                                }
                                if (keyNotice != null) {
                                    Text(text = keyNotice, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Emerald)
                                }
                                if (keyError != null) {
                                    Text(text = keyError, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                                }

                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    OutlinedButton(
                                        onClick = onSavePersonalKey,
                                        modifier = Modifier.heightIn(min = 46.dp),
                                        shape = AetherPillShape,
                                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                    ) {
                                        Text(tr("Salva chiave"), style = MaterialTheme.typography.labelMedium, color = VeloxColors.TextPrimary)
                                    }
                                    Button(
                                        onClick = onManualConnect,
                                        enabled = canManualConnect,
                                        modifier = Modifier
                                            .weight(1f)
                                            .heightIn(min = 48.dp),
                                        shape = AetherPillShape,
                                        colors = ButtonDefaults.buttonColors(
                                            containerColor = VeloxColors.Cyan,
                                            contentColor = VeloxColors.CyanDeep,
                                            disabledContainerColor = VeloxColors.SlateElevated,
                                            disabledContentColor = VeloxColors.TextMuted,
                                        ),
                                    ) {
                                        Text(
                                            text = tr("Connetti manualmente"),
                                            style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                }
                            }

                            // Il tuo Tag + Aggiungi per Tag o link
                            SettingsCard {
                                Text(
                                    text = tr("Il tuo Tag"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                ) {
                                    Text(
                                        text = localUserTag ?: tr("Generazione..."),
                                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                                        color = VeloxColors.Cyan,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                        modifier = Modifier.weight(1f),
                                    )
                                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                        OutlinedButton(
                                            onClick = onCopyUserTag,
                                            enabled = !localUserTag.isNullOrBlank(),
                                            modifier = Modifier.heightIn(min = 44.dp),
                                            shape = AetherPillShape,
                                            border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                                        ) {
                                            Text(tr("Copia"), style = MaterialTheme.typography.labelMedium, color = VeloxColors.Cyan)
                                        }
                                        OutlinedButton(
                                            onClick = onEditUserTag,
                                            modifier = Modifier.heightIn(min = 44.dp),
                                            shape = AetherPillShape,
                                            border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                                        ) {
                                            Text(tr("Modifica"), style = MaterialTheme.typography.labelMedium, color = VeloxColors.TextPrimary)
                                        }
                                    }
                                }
                                OutlinedButton(
                                    onClick = onAddByTagClick,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .heightIn(min = 46.dp),
                                    shape = AetherPillShape,
                                    border = BorderStroke(1.dp, AetherActivePillBorder),
                                    colors = ButtonDefaults.outlinedButtonColors(
                                        containerColor = AetherActivePillFill,
                                        contentColor = VeloxColors.CyanOnContainer,
                                    ),
                                ) {
                                    Text(
                                        text = tr("+ Aggiungi per Tag o link"),
                                        style = MaterialTheme.typography.labelLarge,
                                        color = VeloxColors.CyanOnContainer,
                                    )
                                }
                            }

                            // Signaling, Tailscale API Key, GitHub Token, TLS Pin, Diagnostics
                            SettingsCard {
                                Text(
                                    text = tr("Rete, Sicurezza e Diagnostica"),
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                    color = VeloxColors.TextPrimary,
                                )

                                // Directory Globale (Ricerca nel mondo)
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .heightIn(min = 48.dp),
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Column(
                                        modifier = Modifier.weight(1f),
                                        verticalArrangement = Arrangement.spacedBy(2.dp),
                                    ) {
                                        Text(
                                            text = tr("Directory Globale (Ricerca nel mondo)"),
                                            style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.SemiBold),
                                            color = VeloxColors.TextPrimary,
                                        )
                                        Text(
                                            text = tr("Ricerca per Tag/nome, notifiche amicizia E2E e connessione P2P mondiale"),
                                            style = MaterialTheme.typography.labelSmall,
                                            color = VeloxColors.TextMuted,
                                        )
                                    }
                                    Spacer(modifier = Modifier.width(8.dp))
                                    Switch(
                                        checked = cloudSignalingEnabled,
                                        onCheckedChange = onToggleCloudSignaling,
                                        colors = SwitchDefaults.colors(
                                            checkedThumbColor = VeloxColors.CyanDeep,
                                            checkedTrackColor = VeloxColors.Cyan,
                                            checkedBorderColor = VeloxColors.Cyan,
                                            uncheckedThumbColor = VeloxColors.TextSecondary,
                                            uncheckedTrackColor = VeloxColors.Obsidian,
                                            uncheckedBorderColor = VeloxColors.SlateBorder,
                                        ),
                                    )
                                }

                                HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

                                // Signaling P2P
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    OutlinedTextField(
                                        value = signalingServerInput,
                                        onValueChange = onSignalingInputChange,
                                        singleLine = true,
                                        label = { Text(tr("Server Signaling P2P")) },
                                        placeholder = { Text("host:47985") },
                                        keyboardOptions = KeyboardOptions(
                                            keyboardType = KeyboardType.Ascii,
                                            autoCorrectEnabled = false,
                                            imeAction = ImeAction.Done,
                                        ),
                                        modifier = Modifier.weight(1f),
                                        shape = RoundedCornerShape(12.dp),
                                        colors = veloxFieldColors(),
                                    )
                                    OutlinedButton(
                                        onClick = onSaveSignalingServer,
                                        modifier = Modifier.heightIn(min = 48.dp),
                                        shape = AetherPillShape,
                                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                    ) {
                                        Text(tr("Salva"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.TextPrimary)
                                    }
                                }
                                if (signalingNotice != null) {
                                    Text(text = signalingNotice, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Emerald)
                                }
                                if (signalingError != null) {
                                    Text(text = signalingError, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                                }

                                // Server Relay UDP (opzionale)
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    OutlinedTextField(
                                        value = relayServerInput,
                                        onValueChange = onRelayInputChange,
                                        singleLine = true,
                                        label = { Text(tr("Server Relay UDP (opzionale)")) },
                                        placeholder = { Text("host:47988") },
                                        keyboardOptions = KeyboardOptions(
                                            keyboardType = KeyboardType.Ascii,
                                            autoCorrectEnabled = false,
                                            imeAction = ImeAction.Done,
                                        ),
                                        modifier = Modifier.weight(1f),
                                        shape = RoundedCornerShape(12.dp),
                                        colors = veloxFieldColors(),
                                    )
                                    OutlinedButton(
                                        onClick = onSaveRelayServer,
                                        modifier = Modifier.heightIn(min = 48.dp),
                                        shape = AetherPillShape,
                                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                    ) {
                                        Text(tr("Salva"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.TextPrimary)
                                    }
                                }
                                if (relayNotice != null) {
                                    Text(text = relayNotice, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Emerald)
                                }
                                if (relayError != null) {
                                    Text(text = relayError, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                                }

                                // Tailscale API Key
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    OutlinedTextField(
                                        value = tailscaleApiKeyInput,
                                        onValueChange = onTailscaleKeyChange,
                                        singleLine = true,
                                        label = { Text(tr("Tailscale API Key")) },
                                        placeholder = { Text("tskey-api-...") },
                                        visualTransformation = PasswordVisualTransformation(),
                                        keyboardOptions = KeyboardOptions(
                                            keyboardType = KeyboardType.Password,
                                            autoCorrectEnabled = false,
                                            imeAction = ImeAction.Done,
                                        ),
                                        modifier = Modifier.weight(1f),
                                        shape = RoundedCornerShape(12.dp),
                                        colors = veloxFieldColors(),
                                    )
                                    OutlinedButton(
                                        onClick = onSaveTailscaleKey,
                                        modifier = Modifier.heightIn(min = 48.dp),
                                        shape = AetherPillShape,
                                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                    ) {
                                        Text(tr("Salva"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.TextPrimary)
                                    }
                                }
                                if (tailscaleKeyNotice != null) {
                                    Text(text = tailscaleKeyNotice, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Emerald)
                                }
                                if (tailscaleKeyError != null) {
                                    Text(text = tailscaleKeyError, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                                }

                                // GitHub Token
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    OutlinedTextField(
                                        value = githubTokenInput,
                                        onValueChange = onGitHubTokenChange,
                                        singleLine = true,
                                        label = { Text(tr("GitHub Token")) },
                                        placeholder = { Text("ghp_...") },
                                        visualTransformation = PasswordVisualTransformation(),
                                        keyboardOptions = KeyboardOptions(
                                            keyboardType = KeyboardType.Password,
                                            autoCorrectEnabled = false,
                                            imeAction = ImeAction.Done,
                                        ),
                                        modifier = Modifier.weight(1f),
                                        shape = RoundedCornerShape(12.dp),
                                        colors = veloxFieldColors(),
                                    )
                                    OutlinedButton(
                                        onClick = onSaveGitHubToken,
                                        modifier = Modifier.heightIn(min = 48.dp),
                                        shape = AetherPillShape,
                                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                    ) {
                                        Text(tr("Salva"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.TextPrimary)
                                    }
                                }
                                if (githubTokenNotice != null) {
                                    Text(text = githubTokenNotice, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Emerald)
                                }
                                if (githubTokenError != null) {
                                    Text(text = githubTokenError, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                                }

                                HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

                                // Certificato TLS salvato
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                ) {
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(
                                            text = tr("Certificato TLS salvato"),
                                            style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                                            color = VeloxColors.TextPrimary,
                                        )
                                        Text(
                                            text = if (!certPin.isNullOrBlank()) {
                                                "${certPin.take(16)}..."
                                            } else {
                                                tr("Nessuno")
                                            },
                                            style = MaterialTheme.typography.labelSmall,
                                            color = VeloxColors.TextMuted,
                                        )
                                    }
                                    if (!certPin.isNullOrBlank()) {
                                        TextButton(
                                            onClick = onClearCertPin,
                                            modifier = Modifier.heightIn(min = 44.dp),
                                        ) {
                                            Text(tr("Rimuovi"), color = VeloxColors.Rose)
                                        }
                                    }
                                }

                                HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

                                // Test Diagnostica Nativa (64 KB)
                                OutlinedButton(
                                    onClick = onRunSelfTest,
                                    enabled = !isTesting && diagState is DiagnosticsState.Ready,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .heightIn(min = 46.dp),
                                    shape = AetherPillShape,
                                    border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                ) {
                                    if (isTesting) {
                                        CircularProgressIndicator(
                                            modifier = Modifier.size(16.dp),
                                            strokeWidth = 2.dp,
                                            color = VeloxColors.Cyan,
                                        )
                                        Spacer(modifier = Modifier.width(8.dp))
                                        Text(tr("Test in corso..."), style = MaterialTheme.typography.labelLarge, color = VeloxColors.TextSecondary)
                                    } else {
                                        Text(tr("Test Diagnostica Nativa (64 KB)"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.TextPrimary)
                                    }
                                }

                                if (selfTestResult != null) {
                                    Text(
                                        text = if (selfTestResult.ok) {
                                            selfTestResult.summary.ifBlank {
                                                trf(
                                                    "✓ OK · %d B · %d frammenti · %.1f ms",
                                                    selfTestResult.bytesVerified,
                                                    selfTestResult.fragmentCount,
                                                    selfTestResult.elapsedMs,
                                                )
                                            }
                                        } else {
                                            trf("✗ Fallito: %s", selfTestResult.errorMessage ?: tr("errore sconosciuto"))
                                        },
                                        style = MaterialTheme.typography.bodySmall,
                                        color = if (selfTestResult.ok) VeloxColors.Emerald else VeloxColors.Rose,
                                    )
                                }
                            }
                        }
                    }

                    Spacer(modifier = Modifier.height(16.dp))
                }
            }
        }
    }
}

@Composable
private fun PhoneDataPermissionPill(
    label: String,
    granted: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val bgColor = if (granted) VeloxColors.EmeraldContainer else VeloxColors.SlateContainer
    val borderColor = if (granted) VeloxColors.EmeraldBorder else VeloxColors.SlateBorder
    val textColor = if (granted) VeloxColors.EmeraldOnContainer else VeloxColors.TextPrimary
    val pillDesc = if (granted) {
        trf("%s: permesso attivo", label)
    } else {
        trf("%s: richiedi permesso", label)
    }
    Surface(
        onClick = onClick,
        modifier = modifier
            .heightIn(min = 44.dp)
            .semantics { contentDescription = pillDesc },
        shape = AetherPillShape,
        color = bgColor,
        border = BorderStroke(1.dp, borderColor),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(5.dp, Alignment.CenterHorizontally),
        ) {
            StatusDot(isOnline = granted)
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium.copy(
                    fontWeight = if (granted) FontWeight.Bold else FontWeight.SemiBold,
                ),
                color = textColor,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun SettingsCard(
    content: @Composable () -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(20.dp),
        color = VeloxColors.GlassBase.copy(alpha = 0.78f),
        border = BorderStroke(1.dp, GlassCardBorderBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            content()
        }
    }
}

@Composable
private fun QualityAndCodecPanel(
    selectedProfile: FfiQualityProfile,
    onSelectProfile: (FfiQualityProfile) -> Unit,
    selectedCodec: FfiCodec,
    onSelectCodec: (FfiCodec) -> Unit,
    showStatsHud: Boolean,
    onToggleStatsHud: (Boolean) -> Unit,
    sharpChroma444Enabled: Boolean,
    onToggleSharpChroma444: (Boolean) -> Unit,
) {
    val target = remember(selectedProfile) { negotiatedProfileTarget(selectedProfile) }
    val codecLabel = when (selectedCodec) {
        FfiCodec.H264 -> "H.264"
        FfiCodec.HEVC -> "HEVC"
        FfiCodec.AV1 -> "AV1"
    }
    val summaryLabel = "${target.maxHeight}p · ${target.maxFps}fps · $codecLabel"

    SettingsCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = tr("Qualità video"),
                style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextPrimary,
            )
            Surface(
                shape = RoundedCornerShape(999.dp),
                color = VeloxColors.CyanContainer,
                border = BorderStroke(1.dp, VeloxColors.CyanBorder),
            ) {
                Text(
                    text = summaryLabel,
                    style = MaterialTheme.typography.labelSmall,
                    color = VeloxColors.Cyan,
                    maxLines = 1,
                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
                )
            }
        }

        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(18.dp),
            color = VeloxColors.Obsidian,
            border = BorderStroke(1.dp, GlassCardBorderBrush),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(4.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    SegmentedOptionPill(
                        label = "Auto",
                        selected = selectedProfile == FfiQualityProfile.AUTO,
                        onClick = { onSelectProfile(FfiQualityProfile.AUTO) },
                        modifier = Modifier.weight(1f),
                    )
                    SegmentedOptionPill(
                        label = "4G",
                        selected = selectedProfile == FfiQualityProfile.CELLULAR_LOW,
                        onClick = { onSelectProfile(FfiQualityProfile.CELLULAR_LOW) },
                        modifier = Modifier.weight(1f),
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    SegmentedOptionPill(
                        label = "1080p",
                        selected = selectedProfile == FfiQualityProfile.BALANCED,
                        onClick = { onSelectProfile(FfiQualityProfile.BALANCED) },
                        modifier = Modifier.weight(1f),
                    )
                    SegmentedOptionPill(
                        label = "Ultra",
                        selected = selectedProfile == FfiQualityProfile.LAN_ULTRA,
                        onClick = { onSelectProfile(FfiQualityProfile.LAN_ULTRA) },
                        modifier = Modifier.weight(1f),
                    )
                }
                SegmentedOptionPill(
                    label = "Ultra 120 FPS",
                    selected = selectedProfile == FfiQualityProfile.ULTRA120,
                    onClick = { onSelectProfile(FfiQualityProfile.ULTRA120) },
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "Codec",
                style = MaterialTheme.typography.labelMedium,
                color = VeloxColors.TextSecondary,
                modifier = Modifier.widthIn(min = 50.dp),
            )
            Surface(
                modifier = Modifier.weight(1f),
                shape = AetherPillShape,
                color = VeloxColors.Obsidian,
                border = BorderStroke(1.dp, GlassCardBorderBrush),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(3.dp),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    SegmentedOptionPill(
                        label = "H.264",
                        selected = selectedCodec == FfiCodec.H264,
                        onClick = { onSelectCodec(FfiCodec.H264) },
                        modifier = Modifier.weight(1f),
                    )
                    SegmentedOptionPill(
                        label = "HEVC",
                        selected = selectedCodec == FfiCodec.HEVC,
                        onClick = { onSelectCodec(FfiCodec.HEVC) },
                        modifier = Modifier.weight(1f),
                    )
                    SegmentedOptionPill(
                        label = "AV1",
                        selected = selectedCodec == FfiCodec.AV1,
                        onClick = { onSelectCodec(FfiCodec.AV1) },
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }

        HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 44.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = tr("Nitidezza 4:4:4"),
                    style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                    color = VeloxColors.TextPrimary,
                )
                Text(
                    text = tr("Testo e codice ultra-nitidi (4:4:4 Testo)"),
                    style = MaterialTheme.typography.labelSmall,
                    color = VeloxColors.TextMuted,
                )
            }
            Spacer(modifier = Modifier.width(8.dp))
            Switch(
                checked = sharpChroma444Enabled,
                onCheckedChange = onToggleSharpChroma444,
                colors = SwitchDefaults.colors(
                    checkedThumbColor = VeloxColors.CyanDeep,
                    checkedTrackColor = VeloxColors.Cyan,
                    checkedBorderColor = VeloxColors.Cyan,
                    uncheckedThumbColor = VeloxColors.TextSecondary,
                    uncheckedTrackColor = VeloxColors.Obsidian,
                    uncheckedBorderColor = VeloxColors.SlateBorder,
                ),
            )
        }

        HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 44.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = tr("Mostra statistiche a schermo"),
                style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                color = VeloxColors.TextPrimary,
                modifier = Modifier.weight(1f),
            )
            Spacer(modifier = Modifier.width(8.dp))
            Switch(
                checked = showStatsHud,
                onCheckedChange = onToggleStatsHud,
                colors = SwitchDefaults.colors(
                    checkedThumbColor = VeloxColors.CyanDeep,
                    checkedTrackColor = VeloxColors.Cyan,
                    checkedBorderColor = VeloxColors.Cyan,
                    uncheckedThumbColor = VeloxColors.TextSecondary,
                    uncheckedTrackColor = VeloxColors.Obsidian,
                    uncheckedBorderColor = VeloxColors.SlateBorder,
                ),
            )
        }
    }
}

@Composable
private fun SegmentedOptionPill(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val bgColor by animateColorAsState(
        targetValue = if (selected) AetherActivePillFill else Color.Transparent,
        animationSpec = tween(durationMillis = 160),
        label = "seg_pill_bg",
    )
    val textColor by animateColorAsState(
        targetValue = if (selected) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
        animationSpec = tween(durationMillis = 160),
        label = "seg_pill_text",
    )
    val borderWidth by animateDpAsState(
        targetValue = if (selected) 1.dp else 0.dp,
        animationSpec = tween(durationMillis = 160),
        label = "seg_pill_border_w",
    )

    Surface(
        onClick = onClick,
        modifier = modifier.heightIn(min = 44.dp),
        shape = AetherPillShape,
        color = bgColor,
        border = if (selected) BorderStroke(borderWidth, AetherActivePillBorder) else null,
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .then(if (selected) Modifier.background(FluentGlassElevatedFillBrush) else Modifier)
                .padding(horizontal = 10.dp, vertical = 6.dp),
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium.copy(
                    fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                ),
                color = textColor,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun EditDeviceNameDialog(
    currentName: String,
    onDismiss: () -> Unit,
    onSave: (String) -> Unit,
) {
    var input by remember { mutableStateOf(currentName.take(VeloxPrefs.MAX_DEVICE_NAME_CHARS)) }

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = VeloxColors.SlateSurface,
        titleContentColor = VeloxColors.TextPrimary,
        textContentColor = VeloxColors.TextSecondary,
        shape = AetherCardShape,
        title = {
            Text(
                text = tr("Nome di questo dispositivo"),
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
            )
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = tr("Questo nome verrà mostrato sul PC quando ti colleghi."),
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                )
                OutlinedTextField(
                    value = input,
                    onValueChange = {
                        input = it.replace("\r", "").replace("\n", "").take(VeloxPrefs.MAX_DEVICE_NAME_CHARS)
                    },
                    singleLine = true,
                    label = { Text(tr("Nome dispositivo")) },
                    placeholder = { Text(tr("es. Pixel 8")) },
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Text,
                        imeAction = ImeAction.Done,
                    ),
                    keyboardActions = KeyboardActions(onDone = { onSave(input) }),
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(12.dp),
                    colors = veloxFieldColors(),
                )
            }
        },
        confirmButton = {
            Button(
                onClick = { onSave(input) },
                modifier = Modifier.heightIn(min = 44.dp),
                shape = AetherPillShape,
                colors = ButtonDefaults.buttonColors(
                    containerColor = VeloxColors.Cyan,
                    contentColor = VeloxColors.CyanDeep,
                ),
            ) {
                Text(tr("Salva"), style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold))
            }
        },
        dismissButton = {
            TextButton(
                onClick = onDismiss,
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text(tr("Annulla"), color = VeloxColors.TextSecondary)
            }
        },
    )
}

@Composable
private fun EditUsernameDialog(
    currentTag: String,
    effectiveCertSha256: String,
    onDismiss: () -> Unit,
    onTagUpdated: (String) -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val initialName = remember(currentTag) { currentTag.substringBefore('#', "").trim() }
    val currentCode = remember(currentTag) { currentTag.substringAfter('#', "").takeIf { it.length == 5 } }

    var usernameInput by remember { mutableStateOf(initialName) }
    var saving by remember { mutableStateOf(false) }
    var errorMessage by remember { mutableStateOf<String?>(null) }

    fun submitUsername() {
        if (saving) return
        val candidate = usernameInput.trim()
        if (candidate.length < 3) {
            errorMessage = tr("Inserisci uno username (3–24 caratteri).")
            return
        }
        saving = true
        errorMessage = null
        scope.launch {
            try {
                val result = withContext(Dispatchers.IO) {
                    VeloxPrefs.updateUsername(
                        context = context,
                        newUsername = candidate,
                        certSha256 = effectiveCertSha256,
                    )
                }
                result.fold(
                    onSuccess = { newTag -> onTagUpdated(newTag) },
                    onFailure = { err ->
                        errorMessage = err.message?.takeIf { it.isNotBlank() } ?: tr("Username non valido.")
                    },
                )
            } finally {
                saving = false
            }
        }
    }

    AlertDialog(
        onDismissRequest = { if (!saving) onDismiss() },
        containerColor = VeloxColors.SlateSurface,
        titleContentColor = VeloxColors.TextPrimary,
        textContentColor = VeloxColors.TextSecondary,
        shape = AetherCardShape,
        title = {
            Text(
                text = tr("Personalizza il tuo Tag"),
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
            )
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = if (currentCode != null) {
                        trf("Scegli il tuo Username. Il codice #%s viene mantenuto se disponibile.", currentCode)
                    } else {
                        tr("Scegli il tuo Username Velox (lettere, numeri, '_' o '-', 3–24 caratteri).")
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                )

                OutlinedTextField(
                    value = usernameInput,
                    onValueChange = { raw ->
                        usernameInput = raw.replace("\r", "").replace("\n", "").take(24)
                        errorMessage = null
                    },
                    singleLine = true,
                    enabled = !saving,
                    label = { Text(tr("Username")) },
                    placeholder = { Text(tr("es. Nome")) },
                    suffix = currentCode?.let { code ->
                        {
                            Text(
                                text = "#$code",
                                style = MaterialTheme.typography.labelLarge,
                                color = VeloxColors.Cyan,
                            )
                        }
                    },
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Ascii,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Done,
                    ),
                    keyboardActions = KeyboardActions(onDone = { submitUsername() }),
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(12.dp),
                    colors = veloxFieldColors(),
                )

                if (errorMessage != null) {
                    Text(
                        text = errorMessage.orEmpty(),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.Rose,
                    )
                }
            }
        },
        confirmButton = {
            Button(
                onClick = { submitUsername() },
                enabled = !saving && usernameInput.trim().length >= 3,
                modifier = Modifier.heightIn(min = 44.dp),
                shape = AetherPillShape,
                colors = ButtonDefaults.buttonColors(
                    containerColor = VeloxColors.Cyan,
                    contentColor = VeloxColors.CyanDeep,
                    disabledContainerColor = VeloxColors.SlateElevated,
                    disabledContentColor = VeloxColors.TextMuted,
                ),
            ) {
                if (saving) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(16.dp),
                        strokeWidth = 2.dp,
                        color = VeloxColors.CyanDeep,
                    )
                } else {
                    Text(tr("Salva"), style = MaterialTheme.typography.labelLarge)
                }
            }
        },
        dismissButton = {
            TextButton(
                onClick = onDismiss,
                enabled = !saving,
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text(tr("Annulla"), color = VeloxColors.TextSecondary)
            }
        },
    )
}

@Composable
internal fun IncomingFriendRequestDialog(
    request: PendingIncomingFriendRequest,
    onAccept: (access: String) -> Unit,
    onReject: () -> Unit,
) {
    val safeName = VeloxPrefs.sanitizeDisplayText(request.fromName, 64)
        ?: VeloxPrefs.sanitizeDisplayText(request.fromTag, 32)
        ?: request.fromVeloxId
    val safeCode = VeloxPrefs.sanitizeDisplayText(request.securityCode, 32).orEmpty()

    AlertDialog(
        onDismissRequest = onReject,
        containerColor = VeloxColors.SlateSurface,
        titleContentColor = VeloxColors.TextPrimary,
        textContentColor = VeloxColors.TextSecondary,
        shape = RoundedCornerShape(20.dp),
        title = {
            Text(
                text = tr("Richiesta di collegamento"),
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextPrimary,
            )
        },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    text = trf("«%s» vuole connettersi a questo dispositivo.", safeName),
                    style = MaterialTheme.typography.bodyMedium,
                    color = VeloxColors.TextPrimary,
                )

                if (safeCode.isNotBlank()) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        color = VeloxColors.Obsidian,
                        border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                    ) {
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 12.dp, vertical = 10.dp),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                text = tr("CODICE DI SICUREZZA"),
                                style = MaterialTheme.typography.labelSmall,
                                color = VeloxColors.TextMuted,
                            )
                            Text(
                                text = safeCode,
                                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.Emerald,
                            )
                        }
                    }
                }

                Column(
                    modifier = Modifier.fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Button(
                        onClick = { onAccept("unattended") },
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 48.dp),
                        shape = AetherPillShape,
                        colors = ButtonDefaults.buttonColors(
                            containerColor = VeloxColors.Emerald,
                            contentColor = VeloxColors.CyanDeep,
                        ),
                    ) {
                        Text(
                            text = tr("Consenti sempre"),
                            style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                        )
                    }

                    OutlinedButton(
                        onClick = { onAccept("ask_approval") },
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 48.dp),
                        shape = AetherPillShape,
                        border = BorderStroke(1.dp, AetherActivePillBorder),
                        colors = ButtonDefaults.outlinedButtonColors(
                            containerColor = AetherActivePillFill,
                            contentColor = VeloxColors.CyanOnContainer,
                        ),
                    ) {
                        Text(
                            text = tr("Chiedi ogni volta"),
                            style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                            color = VeloxColors.CyanOnContainer,
                        )
                    }
                }
            }
        },
        confirmButton = {},
        dismissButton = {
            TextButton(
                onClick = onReject,
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text(tr("Rifiuta"), color = VeloxColors.Rose)
            }
        },
    )
}

@Composable
internal fun IncomingConnectionApprovalDialog(
    approval: PendingConnectionApproval,
    onDecision: (String) -> Unit,
) {
    val safeName = VeloxPrefs.sanitizeDisplayText(approval.clientName, 64) ?: tr("Dispositivo")
    val safeHint = VeloxPrefs.sanitizeDisplayText(approval.securityHint, 128).orEmpty()

    AlertDialog(
        onDismissRequest = { onDecision("deny") },
        containerColor = VeloxColors.SlateSurface,
        titleContentColor = VeloxColors.TextPrimary,
        textContentColor = VeloxColors.TextSecondary,
        shape = RoundedCornerShape(20.dp),
        title = {
            Text(
                text = tr("Richiesta di connessione"),
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextPrimary,
            )
        },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    text = trf("«%s» vuole connettersi a questo dispositivo.", safeName),
                    style = MaterialTheme.typography.bodyMedium,
                    color = VeloxColors.TextPrimary,
                )
                if (safeHint.isNotBlank()) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        color = VeloxColors.Obsidian,
                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                    ) {
                        Text(
                            text = safeHint,
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.TextSecondary,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                        )
                    }
                }
                OutlinedButton(
                    onClick = { onDecision("view_only") },
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 46.dp),
                    shape = AetherPillShape,
                    border = BorderStroke(1.dp, AetherActivePillBorder),
                    colors = ButtonDefaults.outlinedButtonColors(
                        containerColor = AetherActivePillFill,
                        contentColor = VeloxColors.CyanOnContainer,
                    ),
                ) {
                    Text(
                        text = tr("Solo vista (senza tocco)"),
                        style = MaterialTheme.typography.labelLarge,
                        color = VeloxColors.CyanOnContainer,
                    )
                }
            }
        },
        confirmButton = {
            Button(
                onClick = { onDecision("allow") },
                modifier = Modifier.heightIn(min = 44.dp),
                shape = AetherPillShape,
                colors = ButtonDefaults.buttonColors(
                    containerColor = VeloxColors.Emerald,
                    contentColor = VeloxColors.CyanDeep,
                ),
            ) {
                Text(tr("Consenti"), style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold))
            }
        },
        dismissButton = {
            TextButton(
                onClick = { onDecision("deny") },
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text(tr("Rifiuta"), color = VeloxColors.Rose)
            }
        },
    )
}

@Composable
private fun AddFriendDialog(
    initialInput: String = "",
    localUserTag: String?,
    localDeviceName: String,
    effectiveCertSha256: String?,
    localPhonePort: Int,
    cachedPeers: List<DiscoveredPeer>,
    globalSignalingServer: String,
    cloudSignalingEnabled: Boolean,
    cloudSignalingUrl: String,
    onDiscoverLocalIps: () -> List<String>,
    onDismiss: () -> Unit,
    onCloudRequestSent: (String) -> Unit,
    onSaveFriend: (SavedFriend, InboundFriendSecret?, String?) -> Unit,
) {
    val context = LocalContext.current
    val dialogScope = rememberCoroutineScope()
    var rawCode by remember(initialInput) { mutableStateOf(initialInput) }
    var decodedFriend by remember { mutableStateOf<SavedFriend?>(null) }
    var decodeError by remember { mutableStateOf<String?>(null) }
    var pairUriNotice by remember { mutableStateOf<String?>(null) }
    var clipboardHint by remember { mutableStateOf<String?>(null) }
    var isDecoding by remember { mutableStateOf(false) }

    var isSendingRequest by remember { mutableStateOf(false) }
    var requestStatusText by remember { mutableStateOf<String?>(null) }
    var requestError by remember { mutableStateOf<String?>(null) }
    var sendJob by remember { mutableStateOf<Job?>(null) }

    DisposableEffect(Unit) {
        onDispose { sendJob?.cancel() }
    }

    val isLegacyUriInput = remember(rawCode) {
        rawCode.trim().startsWith(PAIRING_URI_SCHEME, ignoreCase = true)
    }

    val activeLang = I18n.language
    LaunchedEffect(rawCode, activeLang, effectiveCertSha256, localUserTag) {
        val trimmed = rawCode.trim()
        requestError = null
        if (trimmed.isEmpty()) {
            decodedFriend = null
            decodeError = null
            pairUriNotice = null
            isDecoding = false
            return@LaunchedEffect
        }
        if (trimmed.startsWith(PAIR_URI_PREFIX, ignoreCase = true)) {
            decodedFriend = null
            decodeError = null
            pairUriNotice = tr(PAIR_LINK_IN_FRIEND_DIALOG_HINT)
            isDecoding = false
            return@LaunchedEffect
        }
        pairUriNotice = null
        if (!trimmed.startsWith(PAIRING_URI_SCHEME, ignoreCase = true)) {
            decodedFriend = null
            decodeError = null
            isDecoding = false
            return@LaunchedEffect
        }
        isDecoding = true
        try {
            when (val res = withContext(Dispatchers.Default) { decodeFriendCodeSafe(trimmed) }) {
                is FriendCodeDecodeResult.Success -> {
                    val selfIdentity = resolveSelfDeviceIdentity(
                        appContext = context.applicationContext ?: context,
                        knownCertSha256 = effectiveCertSha256,
                        knownUserTag = localUserTag,
                        onDiscoverLocalIps = onDiscoverLocalIps,
                    )
                    if (VeloxPrefs.isSelfDeviceIdentity(
                            veloxId = res.friend.veloxId,
                            certSha256 = res.friend.certSha256,
                            userTag = res.friend.userTag,
                            candidateIps = listOfNotNull(res.friend.lanIp, res.friend.tailscaleIp),
                            selfVeloxId = selfIdentity.veloxId,
                            selfCertSha256 = selfIdentity.certSha256,
                            selfUserTag = selfIdentity.userTag,
                            selfIps = selfIdentity.localIps,
                        )
                    ) {
                        decodedFriend = null
                        decodeError = tr("Non puoi collegarti a questo stesso dispositivo.")
                    } else {
                        decodedFriend = res.friend
                        decodeError = null
                    }
                }

                is FriendCodeDecodeResult.Error -> {
                    decodedFriend = null
                    decodeError = res.message
                }
            }
        } finally {
            isDecoding = false
        }
    }

    fun submitTagFriendRequest() {
        if (isSendingRequest) return
        val trimmed = rawCode.trim()
        if (trimmed.isEmpty()) return

        val parsed = try {
            parseUserTagFfi(trimmed)
        } catch (_: LinkageError) {
            null
        } catch (_: RuntimeException) {
            null
        }
        val targetTag = parsed?.normalized ?: VeloxPrefs.sanitizeUserTag(trimmed)
        if (targetTag == null) {
            requestError = tr("Formato non valido. Usa Nome#12345.")
            return
        }
        if (!localUserTag.isNullOrBlank() && targetTag.equals(localUserTag, ignoreCase = true)) {
            requestError = tr("Non puoi aggiungere te stesso.")
            return
        }

        sendJob?.cancel()
        isSendingRequest = true
        requestError = null
        requestStatusText = trf("Ricerca %s...", targetTag)

        sendJob = dialogScope.launch {
            try {
                val appCtx = context.applicationContext ?: context
                val senderCert = withContext(Dispatchers.IO) {
                    effectiveCertSha256?.trim()?.takeIf { it.length == 64 }
                        ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx)
                }
                if (senderCert == null) {
                    requestError = tr("Certificato dispositivo non ancora pronto. Riprova tra un istante.")
                    return@launch
                }
                val senderName = localDeviceName.ifBlank { fallbackDeviceModelName() }
                val senderTag = localUserTag ?: withContext(Dispatchers.IO) {
                    VeloxPrefs.getOrCreateUserTag(appCtx, senderCert, senderName)
                }
                if (targetTag.equals(senderTag, ignoreCase = true)) {
                    requestError = tr("Non puoi aggiungere te stesso.")
                    return@launch
                }

                val mySecCode = withContext(Dispatchers.Default) {
                    try {
                        deriveSecurityCodeFfi(senderCert)
                    } catch (_: LinkageError) {
                        ""
                    } catch (_: RuntimeException) {
                        ""
                    }
                }
                val waitingText = if (mySecCode.isNotBlank()) {
                    trf("Sul PC %s è apparsa una finestra di conferma in Velox. Verifica che il codice %s sia uguale e premi Consenti sul PC.", targetTag, mySecCode)
                } else {
                    trf("Sul PC %s è apparsa una finestra di conferma in Velox. Premi Consenti sul PC.", targetTag)
                }

                val senderVeloxId = withContext(Dispatchers.Default) { deriveVeloxId(senderCert) }
                val senderPort = (localPhonePort.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT).toUShort()
                val localIps = withContext(Dispatchers.IO) { onDiscoverLocalIps() }
                val senderTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }
                val senderLanIp = localIps.firstOrNull { isPrivateLanIp(it) }
                val proposedSecret = withContext(Dispatchers.IO) { generateFriendSecretFfi() }

                // 0. Try Global Cloud Signaling E2E first when enabled
                if (cloudSignalingEnabled) {
                    val cloudSent = withContext(Dispatchers.IO) {
                        val kp = try {
                            VeloxPrefs.getOrCreateInboxKeypair(appCtx)
                        } catch (_: FfiException) {
                            null
                        } catch (_: LinkageError) {
                            null
                        } catch (_: RuntimeException) {
                            null
                        }
                        if (kp == null) {
                            null
                        } else {
                            val token = VeloxPrefs.getOrCreateCloudOwnerToken(appCtx)
                            val myIdUpper = senderVeloxId.trim().uppercase(Locale.US)
                            CloudSignalingClient.register(
                                baseUrl = cloudSignalingUrl,
                                veloxId = myIdUpper,
                                userTag = senderTag,
                                displayName = senderName,
                                certSha256 = senderCert,
                                inboxPubkey = kp.publicKeyB64,
                                ownerToken = token,
                                accepting = VeloxScreenHostService.isRunning.value,
                                os = "android",
                            )
                            CloudSignalingClient.sendFriendRequest(
                                baseUrl = cloudSignalingUrl,
                                fromVeloxId = myIdUpper,
                                fromCertSha256 = senderCert,
                                ownerToken = token,
                                targetTag = targetTag,
                                targetPeer = null,
                                proposedSecret = proposedSecret,
                                lanIp = senderLanIp,
                                tailscaleIp = senderTsIp,
                                pubAddr = null,
                                port = senderPort.toInt(),
                            )
                        }
                    }
                    when (cloudSent) {
                        is CloudSendFriendRequestResult.Sent -> {
                            withContext(Dispatchers.IO) {
                                VeloxPrefs.savePendingSentRequest(
                                    appCtx,
                                    cloudSent.requestId,
                                    cloudSent.target.veloxId,
                                    proposedSecret,
                                )
                            }
                            onCloudRequestSent(
                                trf("Richiesta inviata a %s · Codice %s — apparirà come notifica sul suo Velox", cloudSent.target.userTag, cloudSent.securityCode),
                            )
                            return@launch
                        }

                        is CloudSendFriendRequestResult.Error -> {
                            if (cloudSent.code == "cannot_add_self" || cloudSent.code == "rate_limited") {
                                requestError = cloudSent.message
                                return@launch
                            }
                            // Fall back to direct LAN / Tailscale / UDP Signaling below.
                        }

                        null -> Unit
                    }
                }

                suspend fun sendDirect(host: String, port: Int): FfiFriendRequestOutcome =
                    withContext(Dispatchers.IO) {
                        sendFriendRequestFfi(
                            host = host,
                            port = port.takeIf { it in 1..65_535 }?.toUShort() ?: DEFAULT_PORT_INT.toUShort(),
                            expectedCertSha256 = null,
                            fromTag = senderTag,
                            fromVeloxId = senderVeloxId,
                            fromName = senderName,
                            fromOs = "android",
                            fromPort = senderPort,
                            fromLanIp = senderLanIp,
                            fromTailscaleIp = senderTsIp,
                            fromCertSha256 = senderCert,
                            proposedSecret = proposedSecret,
                        )
                    }

                val hadCachedMatch = cachedPeers.any {
                    it.userTag?.equals(targetTag, ignoreCase = true) == true
                }
                var matchedPeer = TailscalePeerDiscovery.findPeerByUserTag(
                    context = appCtx,
                    targetTag = targetTag,
                    cachedPeers = cachedPeers,
                )

                var outcome: FfiFriendRequestOutcome? = null

                if (matchedPeer != null) {
                    requestStatusText = waitingText
                    outcome = sendDirect(matchedPeer.ip, matchedPeer.port)

                    if (!outcome.accepted && !isDeliberateFriendRejection(outcome.error)) {
                        val altLan = matchedPeer.lanIp?.takeIf {
                            it.isNotBlank() && !it.equals(matchedPeer.ip, ignoreCase = true)
                        }
                        if (altLan != null) {
                            outcome = sendDirect(altLan, matchedPeer.port)
                        }
                    }

                    if (!outcome.accepted &&
                        (hadCachedMatch || !matchedPeer.veloxActive) &&
                        !isDeliberateFriendRejection(outcome.error)
                    ) {
                        requestStatusText = trf("Ricerca aggiornata per %s...", targetTag)
                        val freshPeer = TailscalePeerDiscovery.findPeerByUserTag(
                            context = appCtx,
                            targetTag = targetTag,
                            cachedPeers = emptyList(),
                            includeSavedCache = false,
                        )
                        if (freshPeer != null && freshPeer.veloxActive) {
                            val previousIp = matchedPeer.ip
                            val previousPort = matchedPeer.port
                            val previousLanIp = matchedPeer.lanIp
                            val retryPrimary = !freshPeer.ip.equals(previousIp, ignoreCase = true) ||
                                freshPeer.port != previousPort
                            val retryAltLan = freshPeer.lanIp
                                ?.takeIf { it.isNotBlank() && !it.equals(freshPeer.ip, ignoreCase = true) }
                                ?.takeUnless { candidate ->
                                    freshPeer.port == previousPort && (
                                        candidate.equals(previousIp, ignoreCase = true) ||
                                            (previousLanIp != null && candidate.equals(previousLanIp, ignoreCase = true))
                                        )
                                }
                            if (retryPrimary || retryAltLan != null) {
                                matchedPeer = freshPeer
                                requestStatusText = waitingText
                                if (retryPrimary) {
                                    outcome = sendDirect(freshPeer.ip, freshPeer.port)
                                }
                                if (retryAltLan != null &&
                                    !outcome.accepted &&
                                    !isDeliberateFriendRejection(outcome.error)
                                ) {
                                    outcome = sendDirect(retryAltLan, freshPeer.port)
                                }
                            }
                        } else {
                            // Stale cached entry is not reachable on this network; treat as not found on LAN/Tailscale.
                            outcome = null
                        }
                    }
                }

                if ((outcome == null || (!outcome.accepted && !isDeliberateFriendRejection(outcome.error))) &&
                    globalSignalingServer.isNotBlank()
                ) {
                    requestStatusText = waitingText
                    outcome = withContext(Dispatchers.IO) {
                        sendFriendRequestViaSignalingFfi(
                            signalingServer = globalSignalingServer,
                            targetTag = targetTag,
                            fromTag = senderTag,
                            fromVeloxId = senderVeloxId,
                            fromName = senderName,
                            fromOs = "android",
                            fromPort = senderPort,
                            fromLanIp = senderLanIp,
                            fromTailscaleIp = senderTsIp,
                            fromCertSha256 = senderCert,
                            proposedSecret = proposedSecret,
                        )
                    }
                }

                if (outcome == null) {
                    requestError = formatTagNotFoundError(targetTag, globalSignalingServer)
                    return@launch
                }

                val returnedFriend = outcome.friend
                if (outcome.accepted && returnedFriend != null) {
                    val baseFriend = returnedFriend.toSavedFriend()
                    val peerSnapshot = matchedPeer
                    val peerLan = peerSnapshot?.lanIp?.takeIf { isPrivateLanIp(it) }
                        ?: peerSnapshot?.ip?.takeIf { isPrivateLanIp(it) }
                    val peerTs = peerSnapshot?.ip?.takeIf { isTailscaleCgnatIp(it) }
                        ?: peerSnapshot?.lanIp?.takeIf { isTailscaleCgnatIp(it) }
                    val enrichedFriend = baseFriend.copy(
                        userTag = baseFriend.userTag ?: targetTag,
                        lanIp = baseFriend.lanIp ?: peerLan,
                        tailscaleIp = baseFriend.tailscaleIp ?: peerTs,
                        signalingServer = baseFriend.signalingServer
                            ?: globalSignalingServer.takeIf { it.isNotBlank() },
                        macAddress = baseFriend.macAddress ?: peerSnapshot?.macAddress,
                    )
                    val inboundGrant = InboundFriendSecret(
                        veloxId = enrichedFriend.veloxId,
                        userTag = enrichedFriend.userTag ?: targetTag,
                        name = enrichedFriend.name,
                        secret = proposedSecret,
                        access = "ask_approval",
                    )
                    onSaveFriend(
                        enrichedFriend,
                        inboundGrant,
                        trf("✓ %s aggiunto ai tuoi dispositivi", enrichedFriend.name),
                    )
                } else {
                    requestError = friendlyFriendRequestError(outcome.error, targetTag)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: FfiException) {
                requestError = VeloxBridge.formatFfiError(e)
            } catch (e: LinkageError) {
                requestError = VeloxBridge.formatFfiError(e)
            } catch (e: RuntimeException) {
                requestError = VeloxBridge.formatFfiError(e)
            } finally {
                isSendingRequest = false
                requestStatusText = null
            }
        }
    }

    AlertDialog(
        onDismissRequest = {
            sendJob?.cancel()
            onDismiss()
        },
        containerColor = VeloxColors.SlateSurface,
        titleContentColor = VeloxColors.TextPrimary,
        textContentColor = VeloxColors.TextSecondary,
        shape = AetherCardShape,
        title = {
            Text(
                text = tr("Aggiungi per Tag o link"),
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
            )
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = tr("Inserisci il Tag del PC (es. Nome#12345) oppure incolla un link velox://friend?..."),
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                )

                OutlinedTextField(
                    value = rawCode,
                    onValueChange = {
                        rawCode = it.replace("\r", "").replace("\n", "")
                        clipboardHint = null
                    },
                    enabled = !isSendingRequest,
                    maxLines = 3,
                    label = { Text(tr("Tag o link")) },
                    placeholder = { Text(tr("Nome#12345")) },
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Ascii,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Done,
                    ),
                    keyboardActions = KeyboardActions(
                        onDone = {
                            val legacy = decodedFriend
                            if (legacy != null) {
                                onSaveFriend(
                                    legacy,
                                    null,
                                    trf("✓ %s aggiunto ai tuoi dispositivi", legacy.name),
                                )
                            } else if (!isLegacyUriInput && pairUriNotice == null) {
                                submitTagFriendRequest()
                            }
                        },
                    ),
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(12.dp),
                    colors = veloxFieldColors(),
                )

                OutlinedButton(
                    onClick = {
                        val cb = context.getSystemService(ClipboardManager::class.java)
                        val pasted = try {
                            cb?.primaryClip
                                ?.takeIf { it.itemCount > 0 }
                                ?.getItemAt(0)
                                ?.coerceToText(context)
                                ?.toString()
                                ?.trim()
                        } catch (_: RuntimeException) {
                            null
                        }
                        if (!pasted.isNullOrEmpty()) {
                            rawCode = pasted.replace("\r", "").replace("\n", "")
                            clipboardHint = null
                        } else {
                            clipboardHint = tr("Appunti vuoti o non accessibili.")
                        }
                    },
                    enabled = !isSendingRequest,
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 44.dp),
                    shape = AetherPillShape,
                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                ) {
                    Text(tr("Incolla dagli appunti"), style = MaterialTheme.typography.labelLarge, color = VeloxColors.Cyan)
                }

                if (clipboardHint != null) {
                    Text(text = clipboardHint.orEmpty(), style = MaterialTheme.typography.bodySmall, color = VeloxColors.Amber)
                }

                if (isSendingRequest && requestStatusText != null) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        color = VeloxColors.CyanContainer,
                        border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                    ) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 12.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            CircularProgressIndicator(
                                modifier = Modifier.size(16.dp),
                                strokeWidth = 2.dp,
                                color = VeloxColors.Cyan,
                            )
                            Text(
                                text = requestStatusText.orEmpty(),
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.Cyan,
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }
                }

                if (pairUriNotice != null) {
                    Text(text = pairUriNotice.orEmpty(), style = MaterialTheme.typography.bodySmall, color = VeloxColors.Amber)
                }

                val preview = decodedFriend
                if (preview != null) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        color = VeloxColors.EmeraldContainer,
                        border = BorderStroke(1.dp, VeloxColors.EmeraldBorder),
                    ) {
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 12.dp, vertical = 10.dp),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                text = preview.name,
                                style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                                color = VeloxColors.EmeraldOnContainer,
                            )
                            Text(
                                text = tr("Pronto da salvare nei tuoi dispositivi"),
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.Emerald,
                            )
                        }
                    }
                } else if (requestError != null && !isSendingRequest) {
                    Text(text = requestError.orEmpty(), style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                } else if (decodeError != null && !isDecoding) {
                    Text(text = decodeError.orEmpty(), style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                }
            }
        },
        confirmButton = {
            if (isLegacyUriInput) {
                Button(
                    onClick = {
                        decodedFriend?.let { friend ->
                            onSaveFriend(
                                friend,
                                null,
                                trf("✓ %s aggiunto ai tuoi dispositivi", friend.name),
                            )
                        }
                    },
                    enabled = decodedFriend != null && !isDecoding && !isSendingRequest,
                    modifier = Modifier.heightIn(min = 44.dp),
                    shape = AetherPillShape,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VeloxColors.Cyan,
                        contentColor = VeloxColors.CyanDeep,
                        disabledContainerColor = VeloxColors.SlateElevated,
                        disabledContentColor = VeloxColors.TextMuted,
                    ),
                ) {
                    Text(tr("Salva"), style = MaterialTheme.typography.labelLarge)
                }
            } else {
                Button(
                    onClick = { submitTagFriendRequest() },
                    enabled = rawCode.trim().isNotEmpty() && !isSendingRequest && pairUriNotice == null,
                    modifier = Modifier.heightIn(min = 44.dp),
                    shape = AetherPillShape,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VeloxColors.Cyan,
                        contentColor = VeloxColors.CyanDeep,
                        disabledContainerColor = VeloxColors.SlateElevated,
                        disabledContentColor = VeloxColors.TextMuted,
                    ),
                ) {
                    Text(
                        text = if (isSendingRequest) tr("Attesa...") else tr("Invia richiesta"),
                        style = MaterialTheme.typography.labelLarge,
                    )
                }
            }
        },
        dismissButton = {
            TextButton(
                onClick = {
                    sendJob?.cancel()
                    onDismiss()
                },
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text(tr("Annulla"), color = VeloxColors.TextSecondary)
            }
        },
    )
}

// ============================================================================
// Vector / Canvas Icons (aligned with Windows flagship Aether Glass)
// ============================================================================

@Composable
private fun VeloxBrandMark(modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val radius = CornerRadius(w * 0.28f, h * 0.28f)
        drawRoundRect(
            brush = Brush.linearGradient(
                colors = listOf(VeloxColors.HyperBlue, VeloxColors.Indigo),
                start = Offset.Zero,
                end = Offset(w, h),
            ),
            cornerRadius = radius,
        )
        val borderWidth = 1.dp.toPx()
        val halfBorder = borderWidth / 2f
        drawRoundRect(
            color = Color.White.copy(alpha = 0.22f),
            topLeft = Offset(halfBorder, halfBorder),
            size = Size((w - borderWidth).coerceAtLeast(0f), (h - borderWidth).coerceAtLeast(0f)),
            cornerRadius = CornerRadius(
                (radius.x - halfBorder).coerceAtLeast(0f),
                (radius.y - halfBorder).coerceAtLeast(0f),
            ),
            style = Stroke(width = borderWidth),
        )
        val boltPath = Path().apply {
            moveTo(w * 0.19f, h * 0.22f)
            lineTo(w * 0.35f, h * 0.22f)
            lineTo(w * 0.48f, h * 0.55f)
            lineTo(w * 0.64f, h * 0.20f)
            lineTo(w * 0.81f, h * 0.20f)
            lineTo(w * 0.62f, h * 0.48f)
            lineTo(w * 0.74f, h * 0.48f)
            lineTo(w * 0.44f, h * 0.82f)
            close()
        }
        drawPath(path = boltPath, color = VeloxColors.TextPrimary)
    }
}

@Composable
private fun GearGlyphIcon(
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val cx = w / 2f
        val cy = h / 2f
        val outerR = minOf(w, h) * 0.44f
        val innerR = minOf(w, h) * 0.30f
        val stroke = (minOf(w, h) * 0.10f).coerceAtLeast(1.6.dp.toPx())

        drawCircle(
            color = tint,
            radius = innerR,
            center = Offset(cx, cy),
            style = Stroke(width = stroke),
        )
        drawCircle(
            color = tint,
            radius = minOf(w, h) * 0.10f,
            center = Offset(cx, cy),
        )
        val teeth = 8
        for (i in 0 until teeth) {
            val angle = (i * (2.0 * PI / teeth))
            val cosA = cos(angle).toFloat()
            val sinA = sin(angle).toFloat()
            drawLine(
                color = tint,
                start = Offset(cx + cosA * (innerR + stroke * 0.15f), cy + sinA * (innerR + stroke * 0.15f)),
                end = Offset(cx + cosA * outerR, cy + sinA * outerR),
                strokeWidth = stroke * 1.05f,
                cap = StrokeCap.Round,
            )
        }
    }
}

@Composable
private fun EditPencilIcon(
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val stroke = (minOf(w, h) * 0.11f).coerceAtLeast(1.5.dp.toPx())
        val pencilPath = Path().apply {
            moveTo(w * 0.18f, h * 0.82f)
            lineTo(w * 0.24f, h * 0.62f)
            lineTo(w * 0.68f, h * 0.18f)
            lineTo(w * 0.82f, h * 0.32f)
            lineTo(w * 0.38f, h * 0.76f)
            close()
        }
        drawPath(
            path = pencilPath,
            color = tint,
            style = Stroke(width = stroke, join = StrokeJoin.Round, cap = StrokeCap.Round),
        )
        drawLine(
            color = tint,
            start = Offset(w * 0.58f, h * 0.28f),
            end = Offset(w * 0.72f, h * 0.42f),
            strokeWidth = stroke,
            cap = StrokeCap.Round,
        )
    }
}

@Composable
private fun SearchGlyphIcon(
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val stroke = (minOf(w, h) * 0.11f).coerceAtLeast(1.6.dp.toPx())
        val radius = minOf(w, h) * 0.31f
        val center = Offset(w * 0.44f, h * 0.44f)
        drawCircle(
            color = tint,
            radius = radius,
            center = center,
            style = Stroke(width = stroke),
        )
        drawLine(
            color = tint,
            start = Offset(center.x + radius * 0.72f, center.y + radius * 0.72f),
            end = Offset(w * 0.86f, h * 0.86f),
            strokeWidth = stroke * 1.1f,
            cap = StrokeCap.Round,
        )
    }
}

@Composable
private fun QrViewfinderIcon(
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val stroke = (minOf(w, h) * 0.095f).coerceAtLeast(1.7.dp.toPx())
        val m = minOf(w, h) * 0.12f
        val arm = minOf(w, h) * 0.24f

        // 4 corner viewfinder brackets
        // Top-left
        drawLine(tint, Offset(m, m + arm), Offset(m, m), stroke, cap = StrokeCap.Round)
        drawLine(tint, Offset(m, m), Offset(m + arm, m), stroke, cap = StrokeCap.Round)
        // Top-right
        drawLine(tint, Offset(w - m - arm, m), Offset(w - m, m), stroke, cap = StrokeCap.Round)
        drawLine(tint, Offset(w - m, m), Offset(w - m, m + arm), stroke, cap = StrokeCap.Round)
        // Bottom-left
        drawLine(tint, Offset(m, h - m - arm), Offset(m, h - m), stroke, cap = StrokeCap.Round)
        drawLine(tint, Offset(m, h - m), Offset(m + arm, h - m), stroke, cap = StrokeCap.Round)
        // Bottom-right
        drawLine(tint, Offset(w - m - arm, h - m), Offset(w - m, h - m), stroke, cap = StrokeCap.Round)
        drawLine(tint, Offset(w - m, h - m), Offset(w - m, h - m - arm), stroke, cap = StrokeCap.Round)

        // Inner QR blocks
        val cell = minOf(w, h) * 0.16f
        drawRoundRect(
            color = tint,
            topLeft = Offset(w * 0.30f, h * 0.30f),
            size = Size(cell, cell),
            cornerRadius = CornerRadius(cell * 0.22f, cell * 0.22f),
        )
        drawRoundRect(
            color = tint,
            topLeft = Offset(w * 0.54f, h * 0.30f),
            size = Size(cell, cell),
            cornerRadius = CornerRadius(cell * 0.22f, cell * 0.22f),
        )
        drawRoundRect(
            color = tint,
            topLeft = Offset(w * 0.30f, h * 0.54f),
            size = Size(cell, cell),
            cornerRadius = CornerRadius(cell * 0.22f, cell * 0.22f),
        )
        drawCircle(
            color = tint,
            radius = cell * 0.34f,
            center = Offset(w * 0.62f, h * 0.62f),
        )
    }
}

@Composable
private fun DeviceOsIcon(
    isMobile: Boolean,
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val stroke = (w * 0.095f).coerceAtLeast(1.5.dp.toPx())
        if (isMobile) {
            drawRoundRect(
                color = tint,
                topLeft = Offset(w * 0.25f, h * 0.10f),
                size = Size(w * 0.50f, h * 0.80f),
                cornerRadius = CornerRadius(w * 0.13f, w * 0.13f),
                style = Stroke(width = stroke, join = StrokeJoin.Round),
            )
            drawLine(
                color = tint,
                start = Offset(w * 0.43f, h * 0.21f),
                end = Offset(w * 0.57f, h * 0.21f),
                strokeWidth = stroke * 0.9f,
                cap = StrokeCap.Round,
            )
            drawLine(
                color = tint,
                start = Offset(w * 0.40f, h * 0.79f),
                end = Offset(w * 0.60f, h * 0.79f),
                strokeWidth = stroke * 0.95f,
                cap = StrokeCap.Round,
            )
        } else {
            drawRoundRect(
                color = tint,
                topLeft = Offset(w * 0.11f, h * 0.16f),
                size = Size(w * 0.78f, h * 0.52f),
                cornerRadius = CornerRadius(w * 0.10f, w * 0.10f),
                style = Stroke(width = stroke, join = StrokeJoin.Round),
            )
            drawLine(
                color = tint,
                start = Offset(w * 0.50f, h * 0.68f),
                end = Offset(w * 0.50f, h * 0.83f),
                strokeWidth = stroke,
                cap = StrokeCap.Round,
            )
            drawLine(
                color = tint,
                start = Offset(w * 0.30f, h * 0.84f),
                end = Offset(w * 0.70f, h * 0.84f),
                strokeWidth = stroke,
                cap = StrokeCap.Round,
            )
        }
    }
}

@Composable
private fun veloxFieldColors() = OutlinedTextFieldDefaults.colors(
    focusedBorderColor = VeloxColors.Cyan,
    unfocusedBorderColor = VeloxColors.GlassBorderTop,
    focusedContainerColor = VeloxColors.InputSurface,
    unfocusedContainerColor = VeloxColors.InputSurface.copy(alpha = 0.88f),
    focusedTextColor = VeloxColors.TextPrimary,
    unfocusedTextColor = VeloxColors.TextPrimary,
    focusedLabelColor = VeloxColors.Cyan,
    unfocusedLabelColor = VeloxColors.TextSecondary,
    focusedPlaceholderColor = VeloxColors.TextMuted,
    unfocusedPlaceholderColor = VeloxColors.TextMuted,
)

// ============================================================================
// Pure helpers & Compose-independent Wi-Fi <-> 5G Roaming Reconnect engine
// ============================================================================

private data class FriendOrManualReconnectSpec(
    val activeFriend: SavedFriend?,
    val manualEndpoint: Pair<String, Int>?,
    val targetCertPin: String?,
    val explicitPin: String,
    val personalKeySaved: String?,
    val extraLivePeer: DiscoveredPeer?,
    val preferredHost: String?,
    val extraDirectCandidates: List<Pair<String, Int>>,
    val cloudPunchPinOpt: String?,
    val clientName: String,
    val preferredCodec: FfiCodec,
    val profile: FfiQualityProfile,
    val globalSignalingServer: String,
    val relayServer: String,
    val cloudSignalingEnabled: Boolean,
    val cloudSignalingUrl: String,
    val phoneCertSha256: String?,
)

private data class AccessCodeReconnectSpec(
    val normalizedCode: String,
    val expectedCertSha256: String?,
    val clientName: String,
    val preferredCodec: FfiCodec,
    val profile: FfiQualityProfile,
    val relayServer: String,
    val cloudSignalingUrl: String,
)

private suspend fun ensureCloudRegisteredStandalone(
    appCtx: android.content.Context,
    baseUrlOverride: String,
    phoneCertHint: String?,
): CloudSessionIdentity? = withContext(Dispatchers.IO) {
    val cert = phoneCertHint?.trim()?.takeIf { it.length == 64 }
        ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx)
        ?: return@withContext null
    val veloxId = try {
        deriveVeloxId(cert).trim().uppercase(Locale.US)
    } catch (_: LinkageError) {
        return@withContext null
    } catch (_: RuntimeException) {
        return@withContext null
    }
    val currentName = VeloxPrefs.getDeviceName(appCtx)
    val currentTag = VeloxPrefs.getSavedUserTag(appCtx)
        ?: VeloxPrefs.getOrCreateUserTag(appCtx, cert, currentName)
    val keypair = try {
        VeloxPrefs.getOrCreateInboxKeypair(appCtx)
    } catch (_: FfiException) {
        return@withContext null
    } catch (_: LinkageError) {
        return@withContext null
    } catch (_: RuntimeException) {
        return@withContext null
    }
    val ownerToken = VeloxPrefs.getOrCreateCloudOwnerToken(appCtx)
    val cleanBase = VeloxPrefs.normalizeCloudSignalingUrl(baseUrlOverride)
        ?: VeloxPrefs.getCloudSignalingUrl(appCtx)

    CloudSignalingClient.register(
        baseUrl = cleanBase,
        veloxId = veloxId,
        userTag = currentTag,
        displayName = currentName,
        certSha256 = cert,
        inboxPubkey = keypair.publicKeyB64,
        ownerToken = ownerToken,
        accepting = VeloxScreenHostService.isRunning.value,
        os = "android",
    )

    CloudSessionIdentity(
        baseUrl = cleanBase,
        veloxId = veloxId,
        userTag = currentTag,
        displayName = currentName,
        certSha256 = cert,
        inboxPrivkey = keypair.privateKeyB64,
        inboxPubkey = keypair.publicKeyB64,
        ownerToken = ownerToken,
    )
}

private suspend fun reconnectFriendOrManualSession(
    appContext: android.content.Context,
    spec: FriendOrManualReconnectSpec,
    onDiscoverLocalIps: () -> List<String>,
): Result<ActiveClientSession> = withContext(Dispatchers.IO) {
    val pendingSession = AtomicReference<ActiveClientSession?>(null)

    suspend fun tryDirect(
        host: String,
        port: Int,
        code: String?,
        tried: MutableSet<String>,
    ): EndpointAttemptResult {
        val epKey = "${host.lowercase(Locale.US)}:$port"
        if (!tried.add(epKey)) return EndpointAttemptResult.Skipped
        return try {
            val connected = ActiveClientSession.connect(
                host = host,
                port = port,
                certSha256 = spec.targetCertPin,
                pairingCode = code,
                clientName = spec.clientName,
                preferredCodec = spec.preferredCodec,
                profile = spec.profile,
                context = appContext,
            )
            pendingSession.set(connected)
            if (!isActive) throw CancellationException("Cancelled")
            EndpointAttemptResult.Connected(connected, host)
        } catch (e: CancellationException) {
            val leaked = pendingSession.getAndSet(null)
            if (leaked != null) {
                withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
            }
            throw e
        } catch (e: FfiException) {
            val raw = VeloxBridge.formatFfiError(e)
            if (isTerminalAuthOrRejectionError(raw)) {
                EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
            } else {
                EndpointAttemptResult.NetworkFailure(raw)
            }
        } catch (e: LinkageError) {
            EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
        } catch (e: RuntimeException) {
            val raw = VeloxBridge.formatFfiError(e)
            if (isTerminalAuthOrRejectionError(raw)) {
                EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
            } else {
                EndpointAttemptResult.NetworkFailure(raw)
            }
        }
    }

    suspend fun tryRelay(
        relayCertSha: String?,
        relayCode: String?,
        relayHostLabel: String?,
    ): EndpointAttemptResult {
        if (spec.relayServer.isBlank()) return EndpointAttemptResult.Skipped
        val tokenSeed = relayCertSha?.trim()?.lowercase(Locale.US)
            ?.takeIf { it.length == 64 }
            ?: relayCode?.trim()?.takeIf { it.isNotEmpty() }
            ?: return EndpointAttemptResult.Skipped
        val tokenHex = ActiveClientSession.deriveRelayTokenHexSafe(tokenSeed)
            ?: return EndpointAttemptResult.Skipped
        return try {
            val connected = ActiveClientSession.connectViaRelay(
                relayAddr = spec.relayServer,
                sessionTokenHex = tokenHex,
                certSha256 = relayCertSha,
                pairingCode = relayCode,
                clientName = spec.clientName,
                preferredCodec = spec.preferredCodec,
                profile = spec.profile,
                hostLabel = relayHostLabel,
                context = appContext,
            )
            pendingSession.set(connected)
            if (!isActive) throw CancellationException("Cancelled")
            EndpointAttemptResult.Connected(connected, "")
        } catch (e: CancellationException) {
            val leaked = pendingSession.getAndSet(null)
            if (leaked != null) {
                withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
            }
            throw e
        } catch (e: FfiException) {
            val raw = VeloxBridge.formatFfiError(e)
            if (isTerminalAuthOrRejectionError(raw)) {
                EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
            } else {
                EndpointAttemptResult.NetworkFailure(raw)
            }
        } catch (e: LinkageError) {
            EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
        } catch (e: RuntimeException) {
            val raw = VeloxBridge.formatFfiError(e)
            if (isTerminalAuthOrRejectionError(raw)) {
                EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
            } else {
                EndpointAttemptResult.NetworkFailure(raw)
            }
        }
    }

    try {
        val friend = spec.activeFriend
        val tried = HashSet<String>()
        var lastError: String? = null

        if (friend != null) {
            val code = spec.explicitPin.trim()
                .takeIf { it.isNotEmpty() && !it.startsWith(PAIRING_URI_SCHEME, ignoreCase = true) }
                ?: friend.friendSecret

            // 1. Ordered LAN -> Tailscale -> explicit candidates (handles Wi-Fi <-> 5G seamlessly)
            val orderedEndpoints = buildList {
                spec.preferredHost?.let { parseEndpointHostPort(it, friend.port) }?.let { add(it) }
                addAll(spec.extraDirectCandidates)
                listOfNotNull(
                    spec.extraLivePeer?.lanIp?.takeUnless { isTailscaleCgnatIp(it) },
                    spec.extraLivePeer?.ip?.takeUnless { isTailscaleCgnatIp(it) },
                    friend.lanIp,
                ).forEach { raw ->
                    parseEndpointHostPort(raw, spec.extraLivePeer?.port ?: friend.port)?.let { add(it) }
                }
                listOfNotNull(
                    spec.extraLivePeer?.ip?.takeIf { isTailscaleCgnatIp(it) },
                    spec.extraLivePeer?.lanIp?.takeIf { isTailscaleCgnatIp(it) },
                    friend.tailscaleIp,
                ).forEach { raw ->
                    parseEndpointHostPort(raw, spec.extraLivePeer?.port ?: friend.port)?.let { add(it) }
                }
            }
            for ((h, p) in orderedEndpoints) {
                when (val res = tryDirect(h, p, code, tried)) {
                    is EndpointAttemptResult.Connected -> {
                        pendingSession.set(null)
                        return@withContext Result.success(res.session)
                    }

                    is EndpointAttemptResult.TerminalFailure -> {
                        return@withContext Result.failure(TerminalReconnectException(res.message))
                    }

                    is EndpointAttemptResult.NetworkFailure -> lastError = res.rawMessage
                    EndpointAttemptResult.Skipped -> Unit
                }
            }

            // 2. P2P Signaling server if configured
            val effectiveSignaling = friend.signalingServer?.takeIf { it.isNotBlank() }
                ?: spec.globalSignalingServer.takeIf { it.isNotBlank() }
            if (effectiveSignaling != null) {
                val sigRes = try {
                    val selfId = spec.phoneCertSha256?.let { cert ->
                        try {
                            deriveVeloxId(cert)
                        } catch (_: LinkageError) {
                            null
                        } catch (_: RuntimeException) {
                            null
                        }
                    } ?: VeloxPrefs.getOrCreateClientPeerId(appContext)
                    val target = negotiatedProfileTarget(spec.profile)
                    val connected = ActiveClientSession.connectViaSignaling(
                        signalingAddr = effectiveSignaling,
                        selfId = selfId,
                        targetPeerId = friend.veloxId,
                        expectedCertSha256 = spec.targetCertPin,
                        pairingCode = code,
                        clientName = spec.clientName,
                        preferredCodec = spec.preferredCodec,
                        profile = spec.profile,
                        maxWidth = target.maxWidth,
                        maxHeight = target.maxHeight,
                        maxFps = target.maxFps,
                        context = appContext,
                    )
                    pendingSession.set(connected)
                    if (!isActive) throw CancellationException("Cancelled")
                    EndpointAttemptResult.Connected(connected, "")
                } catch (e: CancellationException) {
                    val leaked = pendingSession.getAndSet(null)
                    if (leaked != null) {
                        withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                    }
                    throw e
                } catch (e: FfiException) {
                    val raw = VeloxBridge.formatFfiError(e)
                    if (isTerminalAuthOrRejectionError(raw)) {
                        EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                    } else {
                        EndpointAttemptResult.NetworkFailure(raw)
                    }
                } catch (e: LinkageError) {
                    EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                } catch (e: RuntimeException) {
                    val raw = VeloxBridge.formatFfiError(e)
                    if (isTerminalAuthOrRejectionError(raw)) {
                        EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                    } else {
                        EndpointAttemptResult.NetworkFailure(raw)
                    }
                }
                when (sigRes) {
                    is EndpointAttemptResult.Connected -> {
                        pendingSession.set(null)
                        return@withContext Result.success(sigRes.session)
                    }

                    is EndpointAttemptResult.TerminalFailure -> {
                        return@withContext Result.failure(TerminalReconnectException(sigRes.message))
                    }

                    is EndpointAttemptResult.NetworkFailure -> lastError = sigRes.rawMessage
                    EndpointAttemptResult.Skipped -> Unit
                }
            }

            // 3. Direct public endpoint
            val pubEp = friend.publicEndpoint?.let { parseEndpointHostPort(it, friend.port) }
            if (pubEp != null) {
                when (val res = tryDirect(pubEp.first, pubEp.second, code, tried)) {
                    is EndpointAttemptResult.Connected -> {
                        pendingSession.set(null)
                        return@withContext Result.success(res.session)
                    }

                    is EndpointAttemptResult.TerminalFailure -> {
                        return@withContext Result.failure(TerminalReconnectException(res.message))
                    }

                    is EndpointAttemptResult.NetworkFailure -> lastError = res.rawMessage
                    EndpointAttemptResult.Skipped -> Unit
                }
            }

            // 4. Global Cloud STUN Hole-Punching (primary path when roaming onto 4G/5G)
            if (spec.cloudSignalingEnabled && friend.veloxId.isNotBlank() && code.isNotBlank()) {
                val identity = ensureCloudRegisteredStandalone(
                    appCtx = appContext,
                    baseUrlOverride = spec.cloudSignalingUrl,
                    phoneCertHint = spec.phoneCertSha256,
                )
                if (identity != null) {
                    val localIps = onDiscoverLocalIps()
                    val myLanIp = localIps.firstOrNull { isPrivateLanIp(it) }
                    val myTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }
                    val resolvedPunchPin = spec.cloudPunchPinOpt?.trim()?.takeIf { it.isNotEmpty() }
                        ?.let { parseAccessCodeSafe(it) ?: it }
                    val punchSharedSecret = resolvedPunchPin ?: code
                    val punchSocket = try {
                        VeloxPunchSocketHandle()
                    } catch (_: Throwable) {
                        null
                    }
                    if (punchSocket != null) {
                        val punchRes = try {
                            val hostPubAddr = CloudSignalingClient.performClientCloudPunch(
                                baseUrl = identity.baseUrl,
                                fromId = identity.veloxId,
                                ownerToken = identity.ownerToken,
                                targetId = friend.veloxId,
                                sharedSecret = punchSharedSecret,
                                punchSocket = punchSocket,
                                pinOpt = resolvedPunchPin,
                                lanIp = myLanIp,
                                tailscaleIp = myTsIp,
                            )
                            val punchedEp = hostPubAddr?.let { parseEndpointHostPort(it, friend.port) }
                            if (punchedEp != null) {
                                val connected = ActiveClientSession.connectWithPunchSocket(
                                    punchSocket = punchSocket,
                                    host = punchedEp.first,
                                    port = punchedEp.second,
                                    certSha256 = spec.targetCertPin,
                                    pairingCode = code,
                                    clientName = spec.clientName,
                                    preferredCodec = spec.preferredCodec,
                                    profile = spec.profile,
                                    context = appContext,
                                )
                                pendingSession.set(connected)
                                if (!isActive) throw CancellationException("Cancelled")
                                EndpointAttemptResult.Connected(connected, punchedEp.first)
                            } else {
                                EndpointAttemptResult.NetworkFailure(tr("Host non raggiungibile tramite Cloud P2P."))
                            }
                        } catch (e: CancellationException) {
                            val leaked = pendingSession.getAndSet(null)
                            if (leaked != null) {
                                withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                            }
                            throw e
                        } catch (e: FfiException) {
                            val raw = VeloxBridge.formatFfiError(e)
                            if (isTerminalAuthOrRejectionError(raw)) {
                                EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                            } else {
                                EndpointAttemptResult.NetworkFailure(raw)
                            }
                        } catch (e: LinkageError) {
                            EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                        } catch (e: RuntimeException) {
                            val raw = VeloxBridge.formatFfiError(e)
                            if (isTerminalAuthOrRejectionError(raw)) {
                                EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                            } else {
                                EndpointAttemptResult.NetworkFailure(raw)
                            }
                        } finally {
                            try {
                                punchSocket.close()
                            } catch (_: RuntimeException) {
                                // Best-effort native cleanup.
                            }
                        }
                        when (punchRes) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                return@withContext Result.success(punchRes.session)
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                return@withContext Result.failure(TerminalReconnectException(punchRes.message))
                            }

                            is EndpointAttemptResult.NetworkFailure -> lastError = punchRes.rawMessage
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }
                }
            }

            // 5. Optional E2E UDP Relay fallback
            when (val relayRes = tryRelay(spec.targetCertPin, code, friend.name)) {
                is EndpointAttemptResult.Connected -> {
                    pendingSession.set(null)
                    return@withContext Result.success(relayRes.session)
                }

                is EndpointAttemptResult.TerminalFailure -> {
                    return@withContext Result.failure(TerminalReconnectException(relayRes.message))
                }

                is EndpointAttemptResult.NetworkFailure -> lastError = relayRes.rawMessage
                EndpointAttemptResult.Skipped -> Unit
            }

            Result.failure(
                IOException(
                    lastError?.let { friendlyConnectError(it) }
                        ?: trf("%s non è raggiungibile al momento.", friend.name),
                ),
            )
        } else {
            val directList = if (spec.extraDirectCandidates.isNotEmpty()) {
                spec.extraDirectCandidates
            } else {
                listOfNotNull(spec.manualEndpoint)
            }
            val code = spec.explicitPin.trim()
                .takeIf { it.isNotEmpty() && !it.startsWith(PAIRING_URI_SCHEME, ignoreCase = true) }
                ?: spec.personalKeySaved
            for ((h, p) in directList) {
                when (val res = tryDirect(h, p, code, tried)) {
                    is EndpointAttemptResult.Connected -> {
                        pendingSession.set(null)
                        return@withContext Result.success(res.session)
                    }

                    is EndpointAttemptResult.TerminalFailure -> {
                        return@withContext Result.failure(TerminalReconnectException(res.message))
                    }

                    is EndpointAttemptResult.NetworkFailure -> lastError = res.rawMessage
                    EndpointAttemptResult.Skipped -> Unit
                }
            }
            when (val relayRes = tryRelay(spec.targetCertPin, code, directList.firstOrNull()?.first)) {
                is EndpointAttemptResult.Connected -> {
                    pendingSession.set(null)
                    return@withContext Result.success(relayRes.session)
                }

                is EndpointAttemptResult.TerminalFailure -> {
                    return@withContext Result.failure(TerminalReconnectException(relayRes.message))
                }

                is EndpointAttemptResult.NetworkFailure -> lastError = relayRes.rawMessage
                EndpointAttemptResult.Skipped -> Unit
            }
            Result.failure(
                IOException(
                    lastError?.let { friendlyConnectError(it) }
                        ?: tr("Dispositivo non raggiungibile al momento."),
                ),
            )
        }
    } catch (e: CancellationException) {
        val leaked = pendingSession.getAndSet(null)
        if (leaked != null) {
            withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
        }
        throw e
    }
}

private suspend fun reconnectAccessCodeSession(
    appContext: android.content.Context,
    spec: AccessCodeReconnectSpec,
    onDiscoverLocalIps: () -> List<String>,
): Result<ActiveClientSession> = withContext(Dispatchers.IO) {
    val pendingSession = AtomicReference<ActiveClientSession?>(null)
    try {
        val resolved = CloudSignalingClient.lookupConnectCode(spec.cloudSignalingUrl, spec.normalizedCode)
            ?: return@withContext Result.failure(
                IOException(
                    trf(
                        "Codice %s non trovato o scaduto. Controlla il codice sull'altro dispositivo.",
                        spec.normalizedCode,
                    ),
                ),
            )
        val selfIdentity = resolveSelfDeviceIdentity(
            appContext = appContext,
            onDiscoverLocalIps = onDiscoverLocalIps,
        )
        if (VeloxPrefs.isSelfDeviceIdentity(
                veloxId = resolved.veloxId,
                certSha256 = resolved.certSha256,
                userTag = null,
                candidateIps = listOfNotNull(resolved.lanIp, resolved.tailscaleIp).map { raw ->
                    parseEndpointHostPort(raw, resolved.port)?.first ?: raw
                },
                selfVeloxId = selfIdentity.veloxId,
                selfCertSha256 = selfIdentity.certSha256,
                selfUserTag = selfIdentity.userTag,
                selfIps = selfIdentity.localIps,
            )
        ) {
            return@withContext Result.failure(
                TerminalReconnectException(tr("Non puoi collegarti a questo stesso dispositivo.")),
            )
        }
        val pinnedCert = spec.expectedCertSha256?.trim()?.takeIf { it.isNotEmpty() }
        if (pinnedCert != null && !resolved.certSha256.trim().equals(pinnedCert, ignoreCase = true)) {
            return@withContext Result.failure(
                TerminalReconnectException(tr("Il certificato del PC non corrisponde al QR Code scansionato.")),
            )
        }
        resolved.macAddress?.let { resolvedMac ->
            VeloxPrefs.updateSavedFriendMacAddress(appContext, resolved.veloxId, resolvedMac)
        }

        val tried = HashSet<String>()
        var lastError: String? = null
        val directCandidates = resolved.directConnectCandidates()
        for (hostRaw in directCandidates) {
            val ep = parseEndpointHostPort(hostRaw, resolved.port) ?: continue
            val epKey = "${ep.first.lowercase(Locale.US)}:${ep.second}"
            if (!tried.add(epKey)) continue
            val res = try {
                val connected = ActiveClientSession.connect(
                    host = ep.first,
                    port = ep.second,
                    certSha256 = resolved.certSha256,
                    pairingCode = resolved.pin,
                    clientName = spec.clientName,
                    preferredCodec = spec.preferredCodec,
                    profile = spec.profile,
                    context = appContext,
                )
                pendingSession.set(connected)
                if (!isActive) throw CancellationException("Cancelled")
                EndpointAttemptResult.Connected(connected, ep.first)
            } catch (e: CancellationException) {
                val leaked = pendingSession.getAndSet(null)
                if (leaked != null) {
                    withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                }
                throw e
            } catch (e: FfiException) {
                val raw = VeloxBridge.formatFfiError(e)
                if (isTerminalAuthOrRejectionError(raw)) {
                    EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                } else {
                    EndpointAttemptResult.NetworkFailure(raw)
                }
            } catch (e: LinkageError) {
                EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
            } catch (e: RuntimeException) {
                val raw = VeloxBridge.formatFfiError(e)
                if (isTerminalAuthOrRejectionError(raw)) {
                    EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                } else {
                    EndpointAttemptResult.NetworkFailure(raw)
                }
            }
            when (res) {
                is EndpointAttemptResult.Connected -> {
                    pendingSession.set(null)
                    return@withContext Result.success(res.session)
                }

                is EndpointAttemptResult.TerminalFailure -> {
                    return@withContext Result.failure(TerminalReconnectException(res.message))
                }

                is EndpointAttemptResult.NetworkFailure -> lastError = res.rawMessage
                EndpointAttemptResult.Skipped -> Unit
            }
        }

        // Cloud STUN Hole-Punching fallback
        val identity = ensureCloudRegisteredStandalone(
            appCtx = appContext,
            baseUrlOverride = spec.cloudSignalingUrl,
            phoneCertHint = null,
        )
        val localIps = onDiscoverLocalIps()
        val myLanIp = localIps.firstOrNull { isPrivateLanIp(it) }
        val myTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }
        val punchSocket = try {
            VeloxPunchSocketHandle()
        } catch (_: Throwable) {
            null
        }
        if (punchSocket != null) {
            val punchRes = try {
                val ackPubAddr = if (identity != null) {
                    CloudSignalingClient.performClientCloudPunch(
                        baseUrl = identity.baseUrl,
                        fromId = identity.veloxId,
                        ownerToken = identity.ownerToken,
                        targetId = resolved.veloxId,
                        sharedSecret = resolved.pin,
                        punchSocket = punchSocket,
                        pinOpt = resolved.pin,
                        lanIp = myLanIp,
                        tailscaleIp = myTsIp,
                    )
                } else {
                    null
                }
                val targetPubAddr = ackPubAddr ?: resolved.pubAddr?.trim()
                    ?.takeIf { CloudSignalingClient.isSafePunchTargetAddr(it) }
                    ?.also {
                        try {
                            punchSocket.sendPunchBurst(it)
                        } catch (_: Throwable) {
                            // Best-effort punch burst.
                        }
                    }
                val ep = targetPubAddr?.let { parseEndpointHostPort(it, resolved.port) }
                if (ep != null) {
                    val connected = ActiveClientSession.connectWithPunchSocket(
                        punchSocket = punchSocket,
                        host = ep.first,
                        port = ep.second,
                        certSha256 = resolved.certSha256,
                        pairingCode = resolved.pin,
                        clientName = spec.clientName,
                        preferredCodec = spec.preferredCodec,
                        profile = spec.profile,
                        context = appContext,
                    )
                    pendingSession.set(connected)
                    if (!isActive) throw CancellationException("Cancelled")
                    EndpointAttemptResult.Connected(connected, ep.first)
                } else {
                    EndpointAttemptResult.NetworkFailure(
                        trf("%s non raggiungibile tramite Cloud P2P.", resolved.hostName),
                    )
                }
            } catch (e: CancellationException) {
                val leaked = pendingSession.getAndSet(null)
                if (leaked != null) {
                    withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                }
                throw e
            } catch (e: FfiException) {
                val raw = VeloxBridge.formatFfiError(e)
                if (isTerminalAuthOrRejectionError(raw)) {
                    EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                } else {
                    EndpointAttemptResult.NetworkFailure(raw)
                }
            } catch (e: LinkageError) {
                EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
            } catch (e: RuntimeException) {
                val raw = VeloxBridge.formatFfiError(e)
                if (isTerminalAuthOrRejectionError(raw)) {
                    EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                } else {
                    EndpointAttemptResult.NetworkFailure(raw)
                }
            } finally {
                try {
                    punchSocket.close()
                } catch (_: RuntimeException) {
                    // Best-effort cleanup.
                }
            }
            when (punchRes) {
                is EndpointAttemptResult.Connected -> {
                    pendingSession.set(null)
                    return@withContext Result.success(punchRes.session)
                }

                is EndpointAttemptResult.TerminalFailure -> {
                    return@withContext Result.failure(TerminalReconnectException(punchRes.message))
                }

                is EndpointAttemptResult.NetworkFailure -> lastError = punchRes.rawMessage
                EndpointAttemptResult.Skipped -> Unit
            }
        }

        // Optional Relay fallback
        if (spec.relayServer.isNotBlank()) {
            val tokenSeed = resolved.certSha256.trim().lowercase(Locale.US)
                .takeIf { it.length == 64 }
                ?: resolved.pin
            val tokenHex = ActiveClientSession.deriveRelayTokenHexSafe(tokenSeed)
            if (tokenHex != null) {
                val relayRes = try {
                    val connected = ActiveClientSession.connectViaRelay(
                        relayAddr = spec.relayServer,
                        sessionTokenHex = tokenHex,
                        certSha256 = resolved.certSha256,
                        pairingCode = resolved.pin,
                        clientName = spec.clientName,
                        preferredCodec = spec.preferredCodec,
                        profile = spec.profile,
                        hostLabel = resolved.hostName,
                        context = appContext,
                    )
                    pendingSession.set(connected)
                    if (!isActive) throw CancellationException("Cancelled")
                    EndpointAttemptResult.Connected(connected, "")
                } catch (e: CancellationException) {
                    val leaked = pendingSession.getAndSet(null)
                    if (leaked != null) {
                        withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                    }
                    throw e
                } catch (e: FfiException) {
                    val raw = VeloxBridge.formatFfiError(e)
                    if (isTerminalAuthOrRejectionError(raw)) {
                        EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                    } else {
                        EndpointAttemptResult.NetworkFailure(raw)
                    }
                } catch (e: LinkageError) {
                    EndpointAttemptResult.TerminalFailure(VeloxBridge.formatFfiError(e))
                } catch (e: RuntimeException) {
                    val raw = VeloxBridge.formatFfiError(e)
                    if (isTerminalAuthOrRejectionError(raw)) {
                        EndpointAttemptResult.TerminalFailure(friendlyConnectError(raw))
                    } else {
                        EndpointAttemptResult.NetworkFailure(raw)
                    }
                }
                when (relayRes) {
                    is EndpointAttemptResult.Connected -> {
                        pendingSession.set(null)
                        return@withContext Result.success(relayRes.session)
                    }

                    is EndpointAttemptResult.TerminalFailure -> {
                        return@withContext Result.failure(TerminalReconnectException(relayRes.message))
                    }

                    is EndpointAttemptResult.NetworkFailure -> lastError = relayRes.rawMessage
                    EndpointAttemptResult.Skipped -> Unit
                }
            }
        }

        Result.failure(
            IOException(
                lastError?.let { friendlyConnectError(it) }
                    ?: trf("%s non raggiungibile.", resolved.hostName),
            ),
        )
    } catch (e: CancellationException) {
        val leaked = pendingSession.getAndSet(null)
        if (leaked != null) {
            withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
        }
        throw e
    }
}

private fun fallbackDeviceModelName(): String =
    VeloxPrefs.sanitizeDisplayText(Build.MODEL, 48) ?: "Velox Android"

private fun parseAccessCodeSafe(raw: String): String? {
    val trimmed = raw.trim()
    if (trimmed.length !in 8..16 || trimmed.contains('#') || trimmed.contains("://")) return null
    return try {
        normalizeAccessCodeFfi(trimmed)
    } catch (_: LinkageError) {
        val alnum = trimmed.filter { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' }
        val validChars = trimmed.all {
            it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '-' || it == ' '
        }
        if (validChars && !trimmed.startsWith('-') && !trimmed.endsWith('-') && alnum.length == 8) {
            val upper = alnum.uppercase(Locale.US)
            "${upper.substring(0, 4)}-${upper.substring(4, 8)}"
        } else {
            null
        }
    } catch (_: RuntimeException) {
        null
    }
}

private data class ResolvedSelfDeviceIdentity(
    val certSha256: String?,
    val veloxId: String?,
    val userTag: String?,
    val localIps: Set<String>,
)

private suspend fun resolveSelfDeviceIdentity(
    appContext: android.content.Context,
    knownCertSha256: String? = null,
    knownVeloxId: String? = null,
    knownUserTag: String? = null,
    knownLocalIps: Set<String>? = null,
    onDiscoverLocalIps: () -> List<String>,
): ResolvedSelfDeviceIdentity = withContext(Dispatchers.IO) {
    val cert = knownCertSha256?.trim()?.takeIf { it.length == 64 }
        ?: VeloxPrefs.getPhoneHostCertSha256(appContext)
        ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(appContext)
    val veloxId = knownVeloxId?.trim()?.takeIf { it.isNotEmpty() }?.uppercase(Locale.US)
        ?: cert?.let { c ->
            try {
                deriveVeloxId(c).trim().uppercase(Locale.US)
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
        }
    val userTag = knownUserTag?.trim()?.takeIf { it.isNotEmpty() }
        ?: VeloxPrefs.getSavedUserTag(appContext)
    val ips = knownLocalIps ?: onDiscoverLocalIps().toSet()
    ResolvedSelfDeviceIdentity(
        certSha256 = cert,
        veloxId = veloxId,
        userTag = userTag,
        localIps = ips,
    )
}

private fun isSelfUniversalUri(
    uri: String,
    selfVeloxId: String?,
    selfCertSha256: String?,
    selfUserTag: String?,
    selfIps: Set<String>,
): Boolean {
    val trimmed = uri.trim()
    if (trimmed.isEmpty()) return false
    return when {
        trimmed.startsWith(QR_URI_PREFIX, ignoreCase = true) -> {
            val target = try {
                parseVeloxQrUriFfi(trimmed)
            } catch (_: FfiException) {
                null
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            } ?: return false
            VeloxPrefs.isSelfDeviceIdentity(
                veloxId = target.veloxId,
                certSha256 = target.certSha256,
                userTag = target.userTag,
                candidateIps = listOfNotNull(target.lanIp, target.tailscaleIp),
                selfVeloxId = selfVeloxId,
                selfCertSha256 = selfCertSha256,
                selfUserTag = selfUserTag,
                selfIps = selfIps,
            )
        }

        trimmed.startsWith(PAIR_URI_PREFIX, ignoreCase = true) -> {
            val ext = try {
                parseExtendedPairingUriFfi(trimmed)
            } catch (_: FfiException) {
                null
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
            if (ext != null) {
                val basePort = ext.port.toInt().takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
                val ips = listOfNotNull(ext.lanIp, ext.tailscaleIp, ext.publicEndpoint, ext.host)
                    .mapNotNull { raw ->
                        parseEndpointHostPort(raw, basePort)?.first ?: raw.trim().takeIf { it.isNotEmpty() }
                    }
                VeloxPrefs.isSelfDeviceIdentity(
                    veloxId = ext.veloxId,
                    certSha256 = ext.certSha256,
                    userTag = ext.userTag,
                    candidateIps = ips,
                    selfVeloxId = selfVeloxId,
                    selfCertSha256 = selfCertSha256,
                    selfUserTag = selfUserTag,
                    selfIps = selfIps,
                )
            } else {
                when (val basic = VeloxBridge.parsePairingUriSafe(trimmed)) {
                    is PairingParseResult.Success -> VeloxPrefs.isSelfDeviceIdentity(
                        certSha256 = basic.info.certSha256,
                        candidateIps = listOf(basic.info.host),
                        selfVeloxId = selfVeloxId,
                        selfCertSha256 = selfCertSha256,
                        selfUserTag = selfUserTag,
                        selfIps = selfIps,
                    )

                    is PairingParseResult.Error -> false
                }
            }
        }

        trimmed.startsWith(FRIEND_URI_PREFIX, ignoreCase = true) -> {
            when (val res = decodeFriendCodeSafe(trimmed)) {
                is FriendCodeDecodeResult.Success -> VeloxPrefs.isSelfDeviceIdentity(
                    veloxId = res.friend.veloxId,
                    certSha256 = res.friend.certSha256,
                    userTag = res.friend.userTag,
                    candidateIps = listOfNotNull(res.friend.lanIp, res.friend.tailscaleIp),
                    selfVeloxId = selfVeloxId,
                    selfCertSha256 = selfCertSha256,
                    selfUserTag = selfUserTag,
                    selfIps = selfIps,
                )

                is FriendCodeDecodeResult.Error -> false
            }
        }

        else -> false
    }
}

private fun detectUniversalConnectInput(
    raw: String,
    strictHomeBarHeuristic: Boolean = false,
): DetectedUniversalInput? {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return null
    return when {
        trimmed.startsWith(QR_URI_PREFIX, ignoreCase = true) -> DetectedUniversalInput(
            kind = UniversalInputKind.QR_URI,
            normalizedValue = trimmed,
            title = tr("Link QR Velox"),
            subtitle = tr("Tocca Connetti per associare e avviare subito la sessione"),
        )

        trimmed.startsWith(PAIR_URI_PREFIX, ignoreCase = true) -> DetectedUniversalInput(
            kind = UniversalInputKind.PAIR_URI,
            normalizedValue = trimmed,
            title = tr("Link di collegamento temporaneo"),
            subtitle = tr("Tocca Connetti per aprire subito il desktop remoto"),
        )

        trimmed.startsWith(FRIEND_URI_PREFIX, ignoreCase = true) -> DetectedUniversalInput(
            kind = UniversalInputKind.FRIEND_URI,
            normalizedValue = trimmed,
            title = tr("Link invito amico Velox"),
            subtitle = tr("Salva il dispositivo nei tuoi dispositivi e connettiti subito"),
        )

        else -> {
            val code = parseAccessCodeSafe(trimmed) ?: return null
            if (strictHomeBarHeuristic) {
                val hasSeparator = '-' in trimmed || ' ' in trimmed
                val hasDigit = trimmed.any { it in '0'..'9' }
                val allUppercase = trimmed.none { it in 'a'..'z' }
                if (!hasSeparator && !hasDigit && !allUppercase) {
                    return null
                }
            }
            DetectedUniversalInput(
                kind = UniversalInputKind.ACCESS_CODE,
                normalizedValue = code,
                title = trf("Codice di accesso: %s", code),
                subtitle = tr("Connessione cifrata diretta o P2P nel mondo (STUN)"),
            )
        }
    }
}

private fun isMobileOs(os: String): Boolean {
    val lower = os.trim().lowercase(Locale.US)
    return "android" in lower || "ios" in lower || "phone" in lower || "mobile" in lower
}

private fun isRawIpv4String(text: String): Boolean {
    val parts = text.trim().split('.')
    if (parts.size != 4) return false
    return parts.all { p ->
        p.isNotEmpty() && p.length <= 3 && p.all { it in '0'..'9' } && (p.toIntOrNull() ?: -1) in 0..255
    }
}

private fun isRawIpLiteralString(text: String): Boolean {
    val trimmed = text.trim()
    if (trimmed.isEmpty()) return false
    if (isRawIpv4String(trimmed)) return true
    val beforePort = trimmed.substringBeforeLast(':')
    if (beforePort.length < trimmed.length && isRawIpv4String(beforePort)) return true
    if (trimmed.startsWith("[")) return true
    if (trimmed.count { it == ':' } >= 2) return true
    return false
}

private fun isRevokedOrInvalidPairingError(raw: String): Boolean {
    val lower = raw.lowercase(Locale.US)
    if ("certificate" in lower || "fingerprint" in lower || "host paused" in lower || "host shutdown" in lower) {
        return false
    }
    return "invalid pairing" in lower || "invalid pin" in lower || "unauthorized" in lower
}

private fun isPrivateLanIp(ip: String): Boolean {
    val parts = ip.trim().split('.')
    if (parts.size != 4) return false
    val b0 = parts[0].toIntOrNull() ?: return false
    val b1 = parts[1].toIntOrNull() ?: return false
    val b2 = parts[2].toIntOrNull() ?: return false
    val b3 = parts[3].toIntOrNull() ?: return false
    if (b2 !in 0..255 || b3 !in 0..255) return false
    return b0 == 10 || (b0 == 172 && b1 in 16..31) || (b0 == 192 && b1 == 168)
}

private fun isTailscaleCgnatIp(ip: String): Boolean {
    val parts = ip.trim().split('.')
    if (parts.size != 4) return false
    val b0 = parts[0].toIntOrNull() ?: return false
    val b1 = parts[1].toIntOrNull() ?: return false
    val b2 = parts[2].toIntOrNull() ?: return false
    val b3 = parts[3].toIntOrNull() ?: return false
    if (b2 !in 0..255 || b3 !in 0..255) return false
    return b0 == 100 && b1 in 64..127
}

private fun peerMatchesFriend(peer: DiscoveredPeer, friend: SavedFriend): Boolean {
    val peerId = peer.veloxId?.trim().orEmpty()
    val friendId = friend.veloxId.trim()
    if (peerId.isNotEmpty() && friendId.isNotEmpty()) {
        return peerId.equals(friendId, ignoreCase = true)
    }
    if (!peer.userTag.isNullOrBlank() && !friend.userTag.isNullOrBlank() &&
        peer.userTag.equals(friend.userTag, ignoreCase = true)
    ) {
        return true
    }
    if (!friend.tailscaleIp.isNullOrBlank() &&
        (peer.ip.equals(friend.tailscaleIp, ignoreCase = true) ||
            peer.lanIp?.equals(friend.tailscaleIp, ignoreCase = true) == true)
    ) {
        return true
    }
    if (!friend.lanIp.isNullOrBlank() &&
        (peer.ip.equals(friend.lanIp, ignoreCase = true) ||
            peer.lanIp?.equals(friend.lanIp, ignoreCase = true) == true)
    ) {
        return true
    }
    if (peer.veloxActive && !isRawIpv4String(peer.name) &&
        peer.name.trim().equals(friend.name.trim(), ignoreCase = true)
    ) {
        return true
    }
    return false
}

private fun findLivePeerForFriend(
    friend: SavedFriend,
    peers: List<DiscoveredPeer>,
): DiscoveredPeer? =
    peers
        .asSequence()
        .filter { peerMatchesFriend(it, friend) }
        .sortedWith(
            compareByDescending<DiscoveredPeer> { it.veloxActive }
                .thenByDescending { it.online },
        )
        .firstOrNull()

private fun matchesAnySavedFriend(
    peer: DiscoveredPeer,
    friends: List<SavedFriend>,
): Boolean = friends.any { friend -> peerMatchesFriend(peer, friend) }

private fun decodeFriendCodeSafe(uri: String): FriendCodeDecodeResult {
    val trimmed = uri.trim()
    if (trimmed.isEmpty()) {
        return FriendCodeDecodeResult.Error(tr("Codice vuoto."))
    }
    return try {
        val info = decodeFriendCodeFfi(trimmed)
        FriendCodeDecodeResult.Success(info.toSavedFriend())
    } catch (e: CancellationException) {
        throw e
    } catch (e: FfiException) {
        FriendCodeDecodeResult.Error(VeloxBridge.formatFfiError(e))
    } catch (e: LinkageError) {
        FriendCodeDecodeResult.Error(VeloxBridge.formatFfiError(e))
    } catch (e: RuntimeException) {
        FriendCodeDecodeResult.Error(VeloxBridge.formatFfiError(e))
    }
}

private fun isDeliberateFriendRejection(error: String?): Boolean {
    val lower = error?.lowercase(Locale.US).orEmpty()
    return "host paused" in lower ||
        "rifiutat" in lower ||
        "rejected" in lower ||
        "denied" in lower ||
        "altra richiesta" in lower ||
        "rate limit" in lower ||
        "tropp" in lower
}

private fun isCertificatePinMismatch(error: String?): Boolean {
    val lower = error?.lowercase(Locale.US).orEmpty()
    return "certificate" in lower || "fingerprint" in lower || "tls" in lower
}

private fun formatTagNotFoundError(tag: String, signalingServer: String): String =
    if (signalingServer.isBlank()) {
        trf(
            "%s non trovato su questa rete Wi-Fi/LAN. Se l'altro PC è su un'altra rete Internet senza Tailscale, usate Tailscale oppure configurate un server Signaling in Impostazioni → Avanzate.",
            tag,
        )
    } else {
        trf("%s non trovato sulla rete. Verifica che Velox sia aperto sull'altro dispositivo.", tag)
    }

private fun friendlyFriendRequestError(raw: String?, targetName: String): String {
    val trimmed = raw?.trim().orEmpty()
    val lower = trimmed.lowercase(Locale.US)
    return when {
        trimmed.isEmpty() -> trf("Collegamento rifiutato da %s.", targetName)
        "host paused" in lower ->
            trf("%s è in pausa (non accetta connessioni).", targetName)
        "scadut" in lower || "approval timed out" in lower ->
            trf("Tempo scaduto: nessuna conferma su %s.", targetName)
        "timed out" in lower || "timeout" in lower ->
            trf("%s non raggiungibile. Verifica che Velox sia aperto sul PC.", targetName)
        "certificate" in lower || "fingerprint" in lower ->
            tr("Certificato di sicurezza diverso: scansiona di nuovo il QR Code dal PC.")
        "not found" in lower || "non trovato" in lower ->
            trf("%s non trovato sulla rete.", targetName)
        "rate limit" in lower ->
            tr("Troppi tentativi: attendi qualche minuto prima di riprovare.")
        else -> trimmed
    }
}

private fun FfiFriendInfo.toSavedFriend(): SavedFriend = SavedFriend(
    veloxId = veloxId,
    name = name,
    certSha256 = certSha256,
    friendSecret = friendSecret,
    access = access,
    os = os,
    port = port.toInt().takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT,
    lanIp = lanIp?.trim()?.takeIf { it.isNotEmpty() },
    publicEndpoint = publicEndpoint?.trim()?.takeIf { it.isNotEmpty() },
    tailscaleIp = tailscaleIp?.trim()?.takeIf { it.isNotEmpty() },
    signalingServer = signalingServer?.trim()?.takeIf { it.isNotEmpty() },
    userTag = userTag?.trim()?.takeIf { it.isNotEmpty() },
    macAddress = VeloxPrefs.normalizeMacAddress(macAddress),
)

private fun parseEndpointHostPort(rawEndpoint: String, fallbackPort: Int): Pair<String, Int>? {
    val safePort = fallbackPort.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT
    return extractHostAndPort(rawEndpoint, safePort.toString())
}

private fun negotiatedProfileTarget(profile: FfiQualityProfile): ActiveClientSession.VideoProfileTarget =
    when (profile) {
        FfiQualityProfile.LAN_ULTRA -> ActiveClientSession.VideoProfileTarget(
            maxWidth = 2560,
            maxHeight = 1440,
            maxFps = 60,
        )

        else -> ActiveClientSession.profileTarget(profile)
    }

private fun isTerminalAuthOrRejectionError(raw: String): Boolean {
    val lower = raw.lowercase(Locale.US)
    return "host paused" in lower ||
        "host shutdown" in lower ||
        "host client limit reached" in lower ||
        "no active user session" in lower ||
        "approvazione richiesta sul telefono" in lower ||
        "replaced by new session" in lower ||
        "protocol mismatch" in lower ||
        "invalid pairing" in lower ||
        "rejected" in lower ||
        "rate limit" in lower ||
        "too many failed" in lower ||
        "access denied" in lower ||
        "denied" in lower ||
        "approval timed out" in lower ||
        "another approval prompt" in lower ||
        "certificate" in lower ||
        "fingerprint" in lower
}

private fun extractHostAndPort(rawHost: String, fallbackPortText: String): Pair<String, Int>? {
    val trimmed = rawHost.trim()
    if (trimmed.isEmpty() || trimmed.startsWith(PAIRING_URI_SCHEME, ignoreCase = true)) return null
    val fallbackPort = fallbackPortText.trim().toIntOrNull()?.takeIf { it in 1..65_535 } ?: DEFAULT_PORT_INT

    if (trimmed.startsWith("[")) {
        val close = trimmed.indexOf(']')
        if (close <= 1) return null
        val host = trimmed.substring(1, close).trim()
        val tail = trimmed.substring(close + 1)
        val port = if (tail.startsWith(":")) {
            tail.drop(1).toIntOrNull()?.takeIf { it in 1..65_535 } ?: return null
        } else {
            fallbackPort
        }
        return if (host.isNotEmpty()) host to port else null
    }

    val colonCount = trimmed.count { it == ':' }
    if (colonCount == 1) {
        val idx = trimmed.indexOf(':')
        val host = trimmed.substring(0, idx).trim()
        val port = trimmed.substring(idx + 1).trim().toIntOrNull()?.takeIf { it in 1..65_535 } ?: return null
        return if (host.isNotEmpty()) host to port else null
    }
    return trimmed to fallbackPort
}

private fun friendlyConnectError(raw: String): String {
    val lower = raw.lowercase(Locale.US)
    return when {
        "host paused" in lower -> tr("Il PC è in pausa (non accetta connessioni).")
        "invalid pairing" in lower -> tr("Chiave o PIN errati.")
        "rate limit" in lower || "too many failed" in lower -> tr("Troppi tentativi: attendi 30 secondi.")
        "approval timed out" in lower -> tr("Tempo scaduto: nessuna conferma sul PC.")
        "another approval prompt" in lower -> tr("Un'altra richiesta è già aperta sul PC.")
        "access denied" in lower || "rejected" in lower || "denied" in lower ->
            tr("Connessione rifiutata dal PC.")
        "timed out" in lower || "timeout" in lower -> tr("PC non raggiungibile. Verifica che Velox sia aperto.")
        "certificate" in lower || "fingerprint" in lower -> tr("Certificato TLS cambiato: ricollega il PC con il QR Code.")
        else -> raw
    }
}

@Preview(showBackground = true, widthDp = 390, heightDp = 820)
@Composable
private fun ConnectZeroFrictionPreview() {
    VeloxTheme {
        ConnectScreen(
            initialDiagnostics = CoreDiagnostics(true, "0.22.0", 1, 1120, 47984, null),
            initialLocalIps = listOf("192.168.1.44"),
            initialAccessibilityEnabled = true,
            initialUserTag = "Alice#12345",
            initialFriends = listOf(
                SavedFriend(
                    veloxId = "VLX-4F9A-82C1",
                    name = "PC-Fisso-Casa",
                    certSha256 = "a".repeat(64),
                    friendSecret = "preview-secret",
                    access = "unattended",
                    os = "windows",
                    port = 47984,
                    lanIp = "192.168.1.10",
                    tailscaleIp = "100.64.0.10",
                    userTag = "StudioPC#90123",
                ),
            ),
            initialPeers = listOf(
                DiscoveredPeer(
                    name = "PC-Fisso-Casa",
                    ip = "192.168.1.10",
                    os = "windows",
                    port = 47984,
                    online = true,
                    veloxActive = true,
                    userTag = "StudioPC#90123",
                    veloxId = "VLX-4F9A-82C1",
                ),
                DiscoveredPeer(
                    name = "Portatile-Ufficio",
                    ip = "192.168.1.25",
                    os = "windows",
                    port = 47984,
                    online = true,
                    veloxActive = true,
                    veloxId = "VLX-99AA-11BB",
                ),
            ),
        )
    }
}
