package com.velox.remote.ui

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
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
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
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
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.bridge.CoreDiagnostics
import com.velox.remote.bridge.DiscoveredPeer
import com.velox.remote.bridge.InboundFriendSecret
import com.velox.remote.bridge.PairingParseResult
import com.velox.remote.bridge.SavedFriend
import com.velox.remote.bridge.SavedHostEndpoint
import com.velox.remote.bridge.SelfTestResult
import com.velox.remote.bridge.VeloxBridge
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.ffi.FfiCodec
import com.velox.remote.ffi.FfiException
import com.velox.remote.ffi.FfiFriendInfo
import com.velox.remote.ffi.FfiFriendRequestOutcome
import com.velox.remote.ffi.FfiQualityProfile
import com.velox.remote.ffi.decodeFriendCodeFfi
import com.velox.remote.ffi.deriveSecurityCodeFfi
import com.velox.remote.ffi.deriveVeloxId
import com.velox.remote.ffi.encodeFriendCodeFfi
import com.velox.remote.ffi.generateFriendSecretFfi
import com.velox.remote.ffi.parseUserTagFfi
import com.velox.remote.ffi.sendFriendRequestFfi
import com.velox.remote.ffi.sendFriendRequestViaSignalingFfi
import com.velox.remote.host.NetworkAddressProbe
import com.velox.remote.host.PendingConnectionApproval
import com.velox.remote.host.PendingIncomingFriendRequest
import com.velox.remote.host.PhoneHostUiState
import com.velox.remote.host.TailscalePeerDiscovery
import com.velox.remote.host.VeloxAccessibilityService
import com.velox.remote.host.VeloxScreenHostService
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxTheme
import com.velox.remote.update.AppUpdater
import com.velox.remote.update.AvailableAppUpdate
import com.velox.remote.update.InstallResult
import com.velox.remote.update.UpdateCheckResult
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.io.IOException
import java.util.Locale
import java.util.concurrent.atomic.AtomicReference

private const val DEFAULT_PORT = "47984"
private const val SELF_TEST_BYTES = 65_536
private const val MODE_CONNECT = 0
private const val MODE_SHARE = 1
private const val PAIRING_URI_SCHEME = "velox://"
private const val PAIR_URI_PREFIX = "velox://pair"
private const val FRIEND_URI_PREFIX = "velox://friend?"
private const val PAIR_LINK_IN_FRIEND_DIALOG_HINT =
    "Link rapido (velox://pair): sul PC da aggiungere clicca 'Invita Amico' per creare un codice permanente."

private val RoutePubText = Color(0xFF38BDF8)
private val RoutePubContainer = Color(0xFF0A2438)
private val RoutePubBorder = Color(0xFF164C73)

private val ActiveCyanGradientStart = Color(0xFF0F3646)
private val ShareHeroGradientTop = Color(0xFF0A1424)
private val ShareHeroGradientMid = Color(0xFF0C1D30)
private val ShareHeroGradientEnd = Color(0xFF111830)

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
    data class TerminalFailure(val message: String) : EndpointAttemptResult
    data class NetworkFailure(val rawMessage: String) : EndpointAttemptResult
}

private data class LoadedConnectPrefs(
    val savedKey: String?,
    val savedHost: SavedHostEndpoint?,
    val savedPreferredCodec: String,
    val savedPeers: List<DiscoveredPeer>,
    val savedFriends: List<SavedFriend>,
    val savedSignalingServer: String,
    val savedPhoneCertSha256: String?,
    val savedUserTag: String?,
    val usernameSetupDone: Boolean,
    val savedTsKey: String?,
    val savedGitHubToken: String?,
    val statsHudEnabled: Boolean,
)

@Composable
fun ConnectScreen(
    onSessionConnected: (ActiveClientSession) -> Unit = {},
    initialDiagnostics: CoreDiagnostics? = null,
    onLoadDiagnostics: () -> CoreDiagnostics = { VeloxBridge.loadDiagnostics() },
    onRunSelfTest: (Int) -> SelfTestResult = { bytes -> VeloxBridge.runSelfTest(bytes) },
    initialLocalIps: List<String>? = null,
    onDiscoverLocalIps: () -> List<String> = { NetworkAddressProbe.discoverLocalIpv4Addresses() },
    initialAccessibilityEnabled: Boolean? = null,
    initialModeIndex: Int = MODE_CONNECT,
    initialPeers: List<DiscoveredPeer>? = null,
    initialFriends: List<SavedFriend>? = null,
    initialUserTag: String? = null,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val scope = rememberCoroutineScope()

    var selectedMode by rememberSaveable {
        mutableIntStateOf(initialModeIndex.coerceIn(MODE_CONNECT, MODE_SHARE))
    }

    // Core native status
    var retryCounter by remember { mutableIntStateOf(0) }
    var diagState by remember(initialDiagnostics) {
        mutableStateOf<DiagnosticsState>(
            when {
                initialDiagnostics == null -> DiagnosticsState.Loading
                initialDiagnostics.loaded -> DiagnosticsState.Ready(initialDiagnostics)
                else -> DiagnosticsState.Error(initialDiagnostics.errorMessage ?: "Core non pronto")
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
            DiagnosticsState.Error(loaded.errorMessage ?: "Libreria nativa non trovata")
        }
    }

    // Connect form state (minimal: Address/Link + Key/PIN + collapsible Advanced)
    var hostInput by rememberSaveable { mutableStateOf("") }
    var portText by rememberSaveable { mutableStateOf(DEFAULT_PORT) }
    var pinInput by rememberSaveable { mutableStateOf("") }
    var certPin by rememberSaveable { mutableStateOf<String?>(null) }
    var selectedCodecName by rememberSaveable { mutableStateOf(FfiCodec.H264.name) }
    var selectedProfileName by rememberSaveable { mutableStateOf(FfiQualityProfile.AUTO.name) }
    var statsHudEnabled by rememberSaveable { mutableStateOf(true) }
    var showAdvanced by rememberSaveable { mutableStateOf(false) }

    var isConnecting by remember { mutableStateOf(false) }
    var connectStatus by remember { mutableStateOf<String?>(null) }
    var connectError by remember { mutableStateOf<String?>(null) }
    var autoFillNotice by remember { mutableStateOf<String?>(null) }
    var parseJob by remember { mutableStateOf<Job?>(null) }

    // Parsec-style saved Friends, Username#12345 tag & P2P Signaling Server state
    var friends by remember(initialFriends) { mutableStateOf(initialFriends.orEmpty()) }
    var selectedFriendId by rememberSaveable { mutableStateOf<String?>(null) }
    var showAddFriendDialog by rememberSaveable { mutableStateOf(false) }
    var showEditUsernameDialog by rememberSaveable { mutableStateOf(false) }
    var localUserTag by rememberSaveable { mutableStateOf(initialUserTag) }
    var usernameSetupDone by rememberSaveable { mutableStateOf(true) }
    var tagBannerMessage by remember { mutableStateOf<String?>(null) }
    var signalingServerInput by rememberSaveable { mutableStateOf("") }
    var signalingServerSaved by rememberSaveable { mutableStateOf("") }
    var signalingNotice by remember { mutableStateOf<String?>(null) }
    var signalingError by remember { mutableStateOf<String?>(null) }
    var phoneCertSha256 by rememberSaveable { mutableStateOf<String?>(null) }
    var phoneVeloxId by remember { mutableStateOf<String?>(null) }
    var copyingFriendInvite by remember { mutableStateOf(false) }
    var copyInviteJob by remember { mutableStateOf<Job?>(null) }

    LaunchedEffect(tagBannerMessage) {
        if (tagBannerMessage != null) {
            delay(4_500L)
            tagBannerMessage = null
        }
    }

    // Advanced self-test state
    var isTesting by remember { mutableStateOf(false) }
    var selfTestResult by remember { mutableStateOf<SelfTestResult?>(null) }

    // Persistent Personal Access Key, last host, Tailscale API key & discovered peers
    var prefsLoaded by rememberSaveable { mutableStateOf(false) }
    var personalKeyInput by rememberSaveable { mutableStateOf("") }
    var personalKeySaved by rememberSaveable { mutableStateOf<String?>(null) }
    var keyNotice by remember { mutableStateOf<String?>(null) }
    var keyError by remember { mutableStateOf<String?>(null) }
    var lastSavedHostIp by rememberSaveable { mutableStateOf<String?>(null) }

    var peers by remember(initialPeers) { mutableStateOf(initialPeers.orEmpty()) }
    var peersLoading by remember { mutableStateOf(false) }
    var peerScanJob by remember { mutableStateOf<Job?>(null) }
    var peerScanSeq by remember { mutableIntStateOf(0) }
    var tailscaleApiKeyInput by rememberSaveable { mutableStateOf("") }
    var tailscaleApiKeySaved by rememberSaveable { mutableStateOf<String?>(null) }
    var tailscaleKeyNotice by remember { mutableStateOf<String?>(null) }
    var tailscaleKeyError by remember { mutableStateOf<String?>(null) }

    // In-app self-updater state (Tailscale/LAN PC + GitHub Releases)
    val mainHandler = remember { Handler(Looper.getMainLooper()) }
    DisposableEffect(mainHandler) {
        onDispose { mainHandler.removeCallbacksAndMessages(null) }
    }
    val installedVersion = remember(context) { AppUpdater.getInstalledVersion(context).first }
    var githubTokenInput by rememberSaveable { mutableStateOf("") }
    var githubTokenSaved by rememberSaveable { mutableStateOf<String?>(null) }
    var githubTokenNotice by remember { mutableStateOf<String?>(null) }
    var githubTokenError by remember { mutableStateOf<String?>(null) }

    var availableUpdate by remember { mutableStateOf<AvailableAppUpdate?>(null) }
    var updateChecking by remember { mutableStateOf(false) }
    var updateCheckNotice by remember { mutableStateOf<String?>(null) }
    var updateCheckIsError by remember { mutableStateOf(false) }
    var updateDownloading by remember { mutableStateOf(false) }
    var updateDownloadProgress by remember { mutableIntStateOf(0) }
    var updateBannerStatus by remember { mutableStateOf<String?>(null) }
    var updateBannerError by remember { mutableStateOf<String?>(null) }
    var downloadedApkFile by remember { mutableStateOf<File?>(null) }
    var downloadedApkKey by remember { mutableStateOf<String?>(null) }
    var updateCheckJob by remember { mutableStateOf<Job?>(null) }
    var updateCheckSeq by remember { mutableIntStateOf(0) }
    var autoUpdateChecked by rememberSaveable { mutableStateOf(false) }

    fun collectUpdatePeerIps(
        peerList: List<DiscoveredPeer>,
        extraHostIp: String? = null,
    ): List<String> {
        val ips = LinkedHashSet<String>()
        // Prioritize explicitly selected/known hosts and trusted friends before general scan results
        // so MAX_PEER_PROBES never drops the user's primary PC.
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
        updateCheckJob?.cancel()
        val checkToken = updateCheckSeq + 1
        updateCheckSeq = checkToken
        updateChecking = true
        if (manual) {
            updateCheckNotice = null
            updateCheckIsError = false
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
                                updateBannerError = null
                                updateBannerStatus = null
                            }
                            if (manual) {
                                updateCheckIsError = false
                                updateCheckNotice = "Disponibile v${found.versionName} (${found.sourceLabel})"
                            }
                        }

                        UpdateCheckResult.UpToDate -> {
                            if (manual) {
                                if (!updateDownloading) {
                                    availableUpdate = null
                                }
                                updateCheckIsError = false
                                updateCheckNotice = "App già aggiornata (v$installedVersion)"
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
        val cacheKey = "${update.downloadUrl}|${update.sha256.orEmpty()}|${update.versionName}"
        val cachedFile = downloadedApkFile?.takeIf {
            downloadedApkKey == cacheKey && it.isFile && it.length() >= 4L
        }
        if (cachedFile != null) {
            when (val res = AppUpdater.launchApkInstall(context, cachedFile)) {
                InstallResult.Launched -> {
                    updateBannerError = null
                    updateBannerStatus = "Installer aperto"
                }

                InstallResult.NeedsInstallPermission -> {
                    updateBannerError = null
                    updateBannerStatus = "Abilita 'Origini sconosciute' e ritocca Aggiorna"
                }

                is InstallResult.Error -> {
                    downloadedApkFile = null
                    downloadedApkKey = null
                    updateBannerStatus = null
                    updateBannerError = res.message
                }
            }
            return
        }

        updateDownloading = true
        updateDownloadProgress = 0
        updateBannerError = null
        updateBannerStatus = null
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
                when (val res = AppUpdater.launchApkInstall(context, apkFile)) {
                    InstallResult.Launched -> {
                        downloadedApkFile = apkFile
                        downloadedApkKey = cacheKey
                        updateBannerError = null
                        updateBannerStatus = "Installer aperto"
                    }

                    InstallResult.NeedsInstallPermission -> {
                        downloadedApkFile = apkFile
                        downloadedApkKey = cacheKey
                        updateBannerError = null
                        updateBannerStatus = "Abilita 'Origini sconosciute' e ritocca Aggiorna"
                    }

                    is InstallResult.Error -> {
                        downloadedApkFile = null
                        downloadedApkKey = null
                        updateBannerStatus = null
                        updateBannerError = res.message
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: IOException) {
                updateBannerStatus = null
                updateBannerError = e.message?.takeIf { it.isNotBlank() }
                    ?: "Download aggiornamento fallito."
            } catch (e: RuntimeException) {
                updateBannerStatus = null
                updateBannerError = e.message?.takeIf { it.isNotBlank() }
                    ?: "Errore durante l'aggiornamento."
            } finally {
                updateDownloading = false
            }
        }
    }

    fun refreshPeers(
        extraSeeds: Set<String> = emptySet(),
        cachedOverride: List<DiscoveredPeer>? = null,
        apiKeyOverride: String? = tailscaleApiKeySaved,
        githubTokenOverride: String? = githubTokenSaved,
    ) {
        if (initialPeers != null) return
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
                val discovered = withContext(Dispatchers.IO) {
                    val selfIps = onDiscoverLocalIps().toSet()
                    TailscalePeerDiscovery.discoverPeers(
                        selfIps = selfIps,
                        seedIps = seeds,
                        cachedPeers = baselineCached,
                        tailscaleApiKey = apiKeyOverride,
                    )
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
                savedKey = VeloxPrefs.getPersonalAccessKey(context),
                savedHost = VeloxPrefs.getLastHost(context),
                savedPreferredCodec = VeloxPrefs.getPreferredCodec(context),
                savedPeers = VeloxPrefs.getSavedPeers(context),
                savedFriends = VeloxPrefs.getSavedFriends(context),
                savedSignalingServer = VeloxPrefs.getSignalingServer(context),
                savedPhoneCertSha256 = VeloxPrefs.getPhoneHostCertSha256(context),
                savedUserTag = VeloxPrefs.getSavedUserTag(context),
                usernameSetupDone = VeloxPrefs.hasCompletedUsernameSetup(context),
                savedTsKey = VeloxPrefs.getTailscaleApiKey(context),
                savedGitHubToken = VeloxPrefs.getGitHubToken(context),
                statsHudEnabled = VeloxPrefs.isStatsHudEnabled(context),
            )
        }
        val savedKey = loaded.savedKey
        val savedHost = loaded.savedHost
        val savedPreferredCodec = loaded.savedPreferredCodec
        val savedPeers = loaded.savedPeers
        val savedFriends = loaded.savedFriends
        val savedSignaling = loaded.savedSignalingServer
        val savedPhoneCert = loaded.savedPhoneCertSha256
        val savedTsKey = loaded.savedTsKey
        val savedGhToken = loaded.savedGitHubToken

        personalKeySaved = savedKey
        lastSavedHostIp = savedHost?.host
        signalingServerSaved = savedSignaling
        tailscaleApiKeySaved = savedTsKey
        githubTokenSaved = savedGhToken
        statsHudEnabled = loaded.statsHudEnabled
        if (initialUserTag == null && loaded.savedUserTag != null) {
            localUserTag = loaded.savedUserTag
        }
        if (initialDiagnostics == null) {
            usernameSetupDone = loaded.usernameSetupDone
        }
        if (savedPhoneCert != null && phoneCertSha256 == null) {
            phoneCertSha256 = savedPhoneCert
        }
        if (initialFriends == null) {
            friends = savedFriends
        }

        if (!prefsLoaded) {
            prefsLoaded = true
            selectedCodecName = if (savedPreferredCodec == VeloxPrefs.CODEC_HEVC) {
                FfiCodec.HEVC.name
            } else {
                FfiCodec.H264.name
            }
            if (savedKey != null && personalKeyInput.isEmpty()) {
                personalKeyInput = savedKey
            }
            if (savedSignaling.isNotEmpty() && signalingServerInput.isEmpty()) {
                signalingServerInput = savedSignaling
            }
            if (savedTsKey != null && tailscaleApiKeyInput.isEmpty()) {
                tailscaleApiKeyInput = savedTsKey
            }
            if (savedGhToken != null && githubTokenInput.isEmpty()) {
                githubTokenInput = savedGhToken
            }
            if (savedHost != null && hostInput.isEmpty()) {
                hostInput = savedHost.host
                portText = savedHost.port.toString()
                if (certPin == null) certPin = savedHost.certSha256
                savedHost.profileName?.let { p ->
                    if (FfiQualityProfile.entries.any { it.name == p }) selectedProfileName = p
                }
            }
            if (savedKey != null && pinInput.isEmpty()) {
                pinInput = savedKey
            }
        }

        if (initialPeers == null) {
            if (peers.isEmpty() && savedPeers.isNotEmpty()) {
                peers = savedPeers
            }
            refreshPeers(
                extraSeeds = setOfNotNull(savedHost?.host),
                cachedOverride = savedPeers,
                apiKeyOverride = savedTsKey,
                githubTokenOverride = savedGhToken,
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

    val selectedFriend = remember(friends, selectedFriendId) {
        val targetId = selectedFriendId ?: return@remember null
        friends.firstOrNull { it.veloxId.equals(targetId, ignoreCase = true) }
    }

    // Share Phone (Phone-Host) state (hoisted so effectivePhoneCert is available for signaling & Share tab)
    val phoneHostState by VeloxScreenHostService.uiState.collectAsState()
    val isHostRunning by VeloxScreenHostService.isRunning.collectAsState()
    val pendingIncomingRequest by VeloxScreenHostService.pendingFriendRequest.collectAsState()
    val pendingConnectionApproval by VeloxScreenHostService.pendingConnectionApproval.collectAsState()
    val serviceFriendsVersion by VeloxScreenHostService.friendsUpdatedVersion.collectAsState()
    val hostActive = isHostRunning || phoneHostState.isRunning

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
                    fallbackName = defaultDeviceUsername(),
                )
            }
            localUserTag = generated
        }
        if (resolvedCert == null) {
            phoneVeloxId = null
            return@LaunchedEffect
        }
        phoneVeloxId = withContext(Dispatchers.Default) {
            try {
                deriveVeloxId(resolvedCert)
            } catch (_: LinkageError) {
                null
            } catch (_: RuntimeException) {
                null
            }
        }
    }

    fun selectFriend(friend: SavedFriend, noticePrefix: String = "Amico selezionato") {
        parseJob?.cancel()
        selectedFriendId = friend.veloxId
        hostInput = friend.lanIp
            ?: friend.publicEndpoint
            ?: friend.tailscaleIp
            ?: friend.veloxId
        portText = friend.port.toString()
        certPin = friend.certSha256
        pinInput = friend.friendSecret
        connectError = null
        val displayId = friend.userTag ?: friend.veloxId
        autoFillNotice = "$noticePrefix: ${friend.name} ($displayId)"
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
            if (selectedFriendId?.equals(friend.veloxId, ignoreCase = true) == true) {
                selectedFriendId = null
                if (certPin?.equals(friend.certSha256, ignoreCase = true) == true) {
                    certPin = null
                }
                if (pinInput == friend.friendSecret) {
                    pinInput = personalKeySaved.orEmpty()
                }
                autoFillNotice = null
            }
        }
    }

    // Parse velox://friend?... OR velox://pair?... pasted into EITHER Address or Key/PIN field!
    fun tryAutoParseUri(raw: String) {
        val trimmed = raw.trim()
        if (!trimmed.startsWith(PAIRING_URI_SCHEME, ignoreCase = true)) return
        parseJob?.cancel()
        parseJob = scope.launch {
            if (trimmed.startsWith(FRIEND_URI_PREFIX, ignoreCase = true)) {
                when (val res = withContext(Dispatchers.Default) { decodeFriendCodeSafe(trimmed) }) {
                    is FriendCodeDecodeResult.Success -> {
                        val updated = withContext(Dispatchers.IO) {
                            VeloxPrefs.upsertSavedFriend(context, res.friend)
                        }
                        friends = updated
                        val persisted = updated.firstOrNull {
                            it.veloxId.equals(res.friend.veloxId, ignoreCase = true)
                        } ?: res.friend
                        selectFriend(persisted, "Amico salvato")
                    }

                    is FriendCodeDecodeResult.Error -> {
                        connectError = res.message
                        autoFillNotice = null
                    }
                }
            } else {
                when (val res = withContext(Dispatchers.Default) { VeloxBridge.parsePairingUriSafe(trimmed) }) {
                    is PairingParseResult.Success -> {
                        val info = res.info
                        selectedFriendId = null
                        hostInput = info.host
                        portText = info.port.toInt().toString()
                        certPin = info.certSha256.trim().takeIf { it.isNotEmpty() }
                        pinInput = info.pairingCode
                        connectError = null
                        autoFillNotice = "Link riconosciuto: ${info.host}:${info.port}"
                    }

                    is PairingParseResult.Error -> {
                        connectError = res.message
                        autoFillNotice = null
                    }
                }
            }
        }
    }

    fun selectPeer(peer: DiscoveredPeer): Pair<String?, String> {
        parseJob?.cancel()
        val prevFriend = selectedFriend
        selectedFriendId = null
        val nextPin = if (prevFriend != null && pinInput == prevFriend.friendSecret) {
            personalKeySaved.orEmpty()
        } else {
            pinInput
        }
        pinInput = nextPin
        val previous = extractHostAndPort(hostInput, portText)
        val previousHost = previous?.first ?: hostInput.trim()
        val previousPort = previous?.second
        val nextCertPin = if (prevFriend != null ||
            !peer.ip.equals(previousHost, ignoreCase = true) ||
            previousPort != peer.port
        ) {
            null
        } else {
            certPin
        }
        certPin = nextCertPin
        hostInput = peer.ip
        portText = peer.port.toString()
        autoFillNotice = "Selezionato: ${peer.name} (${peer.ip})"
        connectError = null
        return nextCertPin to nextPin
    }

    val parsedEndpoint = remember(hostInput, portText) {
        extractHostAndPort(hostInput, portText)
    }

    val selectedFriendHasEndpoint = remember(selectedFriend, signalingServerSaved) {
        selectedFriend != null && hasAnyFriendEndpoint(selectedFriend, signalingServerSaved)
    }

    val canQuickConnect = diagState is DiagnosticsState.Ready && !isConnecting

    val canConnect = canQuickConnect &&
        if (selectedFriend != null) selectedFriendHasEndpoint else parsedEndpoint != null

    fun launchConnection(
        activeFriend: SavedFriend?,
        manualEndpoint: Pair<String, Int>?,
        targetCertPin: String?,
        explicitPin: String,
    ) {
        if (diagState !is DiagnosticsState.Ready || isConnecting) return
        if (activeFriend == null && manualEndpoint == null) return

        isConnecting = true
        connectStatus = null
        connectError = null

        val clientName = Build.MODEL?.trim().takeUnless { it.isNullOrEmpty() } ?: "Velox Android"
        val codecSnapshot = selectedCodec
        val profileSnapshot = selectedProfile
        val globalSignalingSnapshot = signalingServerSaved
        val phoneCertSnapshot = effectivePhoneCert

        scope.launch {
            val pendingSession = AtomicReference<ActiveClientSession?>(null)

            suspend fun attemptEndpoint(
                statusLabel: String,
                host: String,
                port: Int,
                code: String?,
                triedEndpoints: MutableSet<String>,
            ): EndpointAttemptResult {
                val key = "${host.lowercase(Locale.US)}:$port"
                if (!triedEndpoints.add(key)) return EndpointAttemptResult.Skipped
                connectStatus = statusLabel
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
            }

            try {
                if (activeFriend != null) {
                    val friendCode = explicitPin.trim()
                        .takeIf { it.isNotEmpty() && !it.startsWith(PAIRING_URI_SCHEME, ignoreCase = true) }
                        ?: activeFriend.friendSecret
                    val triedEndpoints = HashSet<String>()
                    var lastNetworkError: String? = null

                    // 1. LAN direct endpoint (instant local network connection, zero Tailscale)
                    val lanEp = activeFriend.lanIp?.let { parseEndpointHostPort(it, activeFriend.port) }
                    if (lanEp != null) {
                        when (val res = attemptEndpoint("LAN...", lanEp.first, lanEp.second, friendCode, triedEndpoints)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                lastSavedHostIp = res.connectedHost
                                onSessionConnected(res.session)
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

                    // 2. P2P Signaling + UDP hole-punching + QUIC on the SAME UDP socket (direct over 4G/CGNAT)
                    val effectiveSignaling = activeFriend.signalingServer?.takeIf { it.isNotBlank() }
                        ?: globalSignalingSnapshot.takeIf { it.isNotBlank() }
                    if (effectiveSignaling != null) {
                        connectStatus = "P2P Signaling..."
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
                        when (signalingResult) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                onSessionConnected(signalingResult.session)
                                return@launch
                            }

                            is EndpointAttemptResult.TerminalFailure -> {
                                connectError = signalingResult.message
                                return@launch
                            }

                            is EndpointAttemptResult.NetworkFailure -> lastNetworkError = signalingResult.rawMessage
                            EndpointAttemptResult.Skipped -> Unit
                        }
                    }

                    // 3. Direct public IP endpoint (STUN / UPnP, zero Tailscale & zero VPS)
                    val pubEp = activeFriend.publicEndpoint?.let { parseEndpointHostPort(it, activeFriend.port) }
                    if (pubEp != null) {
                        when (val res = attemptEndpoint("IP pubblico...", pubEp.first, pubEp.second, friendCode, triedEndpoints)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                lastSavedHostIp = res.connectedHost
                                onSessionConnected(res.session)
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

                    // 4. Optional automatic Tailscale fallback if configured
                    val tsEp = activeFriend.tailscaleIp?.let { parseEndpointHostPort(it, activeFriend.port) }
                    if (tsEp != null) {
                        when (val res = attemptEndpoint("Tailscale...", tsEp.first, tsEp.second, friendCode, triedEndpoints)) {
                            is EndpointAttemptResult.Connected -> {
                                pendingSession.set(null)
                                lastSavedHostIp = res.connectedHost
                                onSessionConnected(res.session)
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

                    connectError = lastNetworkError?.let { friendlyConnectError(it) }
                        ?: "Nessun endpoint raggiungibile per ${activeFriend.name}."
                } else {
                    val (targetHost, targetPort) = manualEndpoint ?: return@launch
                    val targetCode = explicitPin.trim()
                        .takeIf { it.isNotEmpty() && !it.startsWith(PAIRING_URI_SCHEME, ignoreCase = true) }
                        ?: personalKeySaved
                    when (val res = attemptEndpoint("Connessione...", targetHost, targetPort, targetCode, HashSet())) {
                        is EndpointAttemptResult.Connected -> {
                            pendingSession.set(null)
                            lastSavedHostIp = res.connectedHost
                            onSessionConnected(res.session)
                        }

                        is EndpointAttemptResult.TerminalFailure -> {
                            connectError = res.message
                        }

                        is EndpointAttemptResult.NetworkFailure -> {
                            connectError = friendlyConnectError(res.rawMessage)
                        }

                        EndpointAttemptResult.Skipped -> Unit
                    }
                }
            } catch (e: CancellationException) {
                val leaked = pendingSession.getAndSet(null)
                if (leaked != null) {
                    withContext(NonCancellable + Dispatchers.IO) { leaked.closeSession() }
                }
                throw e
            } finally {
                isConnecting = false
                connectStatus = null
            }
        }
    }

    val startConnection: () -> Unit = {
        if (canConnect) {
            launchConnection(
                activeFriend = selectedFriend,
                manualEndpoint = parsedEndpoint,
                targetCertPin = certPin,
                explicitPin = pinInput,
            )
        }
    }

    val quickConnectFriend: (SavedFriend) -> Unit = quick@{ friend ->
        if (diagState !is DiagnosticsState.Ready || isConnecting) return@quick
        selectFriend(friend)
        if (!hasAnyFriendEndpoint(friend, signalingServerSaved)) return@quick
        launchConnection(
            activeFriend = friend,
            manualEndpoint = null,
            targetCertPin = friend.certSha256,
            explicitPin = friend.friendSecret,
        )
    }

    val quickConnectPeer: (DiscoveredPeer) -> Unit = quick@{ peer ->
        if (diagState !is DiagnosticsState.Ready || isConnecting) return@quick
        val peerHost = peer.ip.trim()
        if (peerHost.isEmpty()) return@quick
        val peerPort = peer.port.takeIf { it in 1..65_535 } ?: 47_984
        val (nextCertPin, nextPin) = selectPeer(peer)
        launchConnection(
            activeFriend = null,
            manualEndpoint = peerHost to peerPort,
            targetCertPin = nextCertPin,
            explicitPin = nextPin,
        )
    }

    var localIps by remember(initialLocalIps) { mutableStateOf(initialLocalIps.orEmpty()) }
    var ipProbed by remember(initialLocalIps) { mutableStateOf(initialLocalIps != null) }
    var ipRefreshing by remember { mutableStateOf(false) }
    var ipRefreshTick by remember(initialLocalIps) { mutableIntStateOf(0) }

    LaunchedEffect(selectedMode, ipRefreshTick) {
        if (selectedMode != MODE_SHARE) return@LaunchedEffect
        if (ipProbed && ipRefreshTick == 0) return@LaunchedEffect
        ipRefreshing = true
        try {
            localIps = withContext(Dispatchers.IO) { onDiscoverLocalIps() }
            ipProbed = true
        } finally {
            ipRefreshing = false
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

    DisposableEffect(lifecycleOwner, initialAccessibilityEnabled) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME && initialAccessibilityEnabled == null) {
                resumeTick += 1
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }

    LaunchedEffect(context, initialAccessibilityEnabled, isA11yConnected, resumeTick) {
        if (initialAccessibilityEnabled != null) {
            isA11yEnabled = initialAccessibilityEnabled
            return@LaunchedEffect
        }
        val appCtx = context.applicationContext ?: context
        isA11yEnabled = withContext(Dispatchers.IO) {
            VeloxAccessibilityService.isEnabledInSettings(appCtx)
        }
    }

    val mediaProjectionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        if (result.resultCode == Activity.RESULT_OK && result.data != null) {
            val ok = VeloxScreenHostService.startHost(context, result.resultCode, result.data)
            shareError = if (ok) null else "Impossibile avviare la condivisione schermo."
        } else {
            shareError = "Permesso condivisione schermo annullato."
        }
    }

    val launchMediaProjectionConsent: () -> Unit = {
        val mgr = context.getSystemService(MediaProjectionManager::class.java)
        if (mgr == null) {
            shareError = "MediaProjection non disponibile su questo dispositivo."
        } else {
            try {
                shareError = null
                mediaProjectionLauncher.launch(mgr.createScreenCaptureIntent())
            } catch (_: ActivityNotFoundException) {
                shareError = "Impossibile aprire la finestra di consenso schermo."
            } catch (_: SecurityException) {
                shareError = "Permesso cattura schermo bloccato dal sistema."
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
            shareError = "Impossibile aprire le impostazioni Accessibilità."
        }
    }

    val copyShareUri: () -> Unit = {
        val primaryIp = localIps.firstOrNull()
        val uri = primaryIp?.let { VeloxScreenHostService.buildPairingUri(it) }
        if (uri == null) {
            shareNotice = "Nessun IP attivo trovato."
        } else {
            val cb = context.getSystemService(ClipboardManager::class.java)
            try {
                cb?.setPrimaryClip(ClipData.newPlainText("Velox Link", uri))
                shareNotice = "Link copiato ($primaryIp)"
            } catch (_: RuntimeException) {
                shareNotice = "Copia negli appunti bloccata."
            }
        }
    }

    val copyLocalUserTag: () -> Unit = {
        val tag = localUserTag
        if (!tag.isNullOrBlank()) {
            val cb = context.getSystemService(ClipboardManager::class.java)
            try {
                cb?.setPrimaryClip(ClipData.newPlainText("Velox Tag", tag))
                tagBannerMessage = "Tag copiato: $tag"
                if (selectedMode == MODE_SHARE) {
                    shareNotice = "Tag copiato: $tag"
                }
            } catch (_: RuntimeException) {
                if (selectedMode == MODE_SHARE) {
                    shareError = "Copia negli appunti bloccata."
                }
            }
        }
    }

    val copyFriendInvite: () -> Unit = invite@{
        if (copyingFriendInvite) return@invite
        val cert = effectivePhoneCert
        if (cert == null) {
            shareNotice = null
            shareError = "Avvia prima la condivisione almeno una volta per generare il Velox ID."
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
            shareNotice = null
            shareError = "Imposta una Chiave Personale (senza spazi) o avvia la condivisione."
            return@invite
        }
        val accessMode = if (keyCandidate != null) "unattended" else "ask_approval"
        val port = phoneHostState.localPort.takeIf { it in 1..65_535 } ?: 47_984
        val ipsSnapshot = localIps
        val signalingSnapshot = signalingServerSaved.takeIf { it.isNotBlank() }
        val deviceName = defaultDeviceUsername()
        val tagSnapshot = localUserTag

        copyInviteJob?.cancel()
        copyingFriendInvite = true
        shareError = null
        shareNotice = null

        copyInviteJob = scope.launch {
            try {
                val (derivedId, encodedUri) = withContext(Dispatchers.IO) {
                    val refreshedIps = ipsSnapshot.ifEmpty { onDiscoverLocalIps() }
                    val tailscaleIp = refreshedIps.firstOrNull { isTailscaleCgnatIp(it) }
                    val lanIp = refreshedIps.firstOrNull { !isTailscaleCgnatIp(it) }
                    val veloxId = deriveVeloxId(cert)
                    val resolvedTag = tagSnapshot ?: VeloxPrefs.getOrCreateUserTag(context, cert, deviceName)
                    val encoded = encodeFriendCodeFfi(
                        FfiFriendInfo(
                            veloxId = veloxId,
                            userTag = resolvedTag,
                            name = deviceName,
                            certSha256 = cert,
                            friendSecret = secret,
                            access = accessMode,
                            os = "android",
                            port = port.toUShort(),
                            lanIp = lanIp,
                            publicEndpoint = null,
                            tailscaleIp = tailscaleIp,
                            signalingServer = signalingSnapshot,
                        ),
                    )
                    veloxId to encoded
                }
                val cb = context.getSystemService(ClipboardManager::class.java)
                try {
                    cb?.setPrimaryClip(ClipData.newPlainText("Velox Friend Invite", encodedUri))
                    shareNotice = "Invito Amico copiato ($derivedId)"
                } catch (_: RuntimeException) {
                    shareError = "Copia negli appunti bloccata."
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

    val saveSignalingServer: () -> Unit = {
        val trimmed = signalingServerInput.trim()
        if (trimmed.isEmpty()) {
            signalingError = null
            VeloxPrefs.saveSignalingServer(context, "")
            signalingServerSaved = ""
            signalingServerInput = ""
            signalingNotice = "Server Signaling rimosso."
        } else {
            val normalized = VeloxPrefs.normalizeSignalingServer(trimmed)
            if (normalized == null) {
                signalingError = "Indirizzo non valido (usa host:porta, senza spazi)."
                signalingNotice = null
            } else {
                signalingError = null
                val saved = VeloxPrefs.saveSignalingServer(context, normalized)
                signalingServerSaved = saved
                signalingServerInput = saved
                signalingNotice = "Signaling salvato: $saved"
            }
        }
    }

    val savePersonalKey: () -> Unit = {
        val trimmed = personalKeyInput.trim()
        if (trimmed.isNotEmpty() && trimmed.length < 4) {
            keyError = "Usa almeno 4 caratteri (o lascia vuoto)."
            keyNotice = null
        } else if (trimmed.length > 64 || trimmed.any { it.isISOControl() }) {
            keyError = "Massimo 64 caratteri."
            keyNotice = null
        } else {
            keyError = null
            val saved = VeloxPrefs.savePersonalAccessKey(context, trimmed.ifEmpty { null })
            personalKeySaved = saved
            personalKeyInput = saved.orEmpty()
            VeloxScreenHostService.applyLiveAccessKey(saved)
            if (saved != null && pinInput.isBlank()) pinInput = saved
            keyNotice = if (saved != null) "Chiave salvata!" else "Chiave rimossa."
        }
    }

    val saveTailscaleApiKey: () -> Unit = {
        val trimmed = tailscaleApiKeyInput.trim()
        if (trimmed.isNotEmpty() && trimmed.length < 8) {
            tailscaleKeyError = "Usa almeno 8 caratteri (o lascia vuoto per rimuovere)."
            tailscaleKeyNotice = null
        } else if (trimmed.length > 160 || trimmed.any { it.isISOControl() || it.isWhitespace() }) {
            tailscaleKeyError = "Chiave non valida (8–160 caratteri, senza spazi)."
            tailscaleKeyNotice = null
        } else {
            tailscaleKeyError = null
            val saved = VeloxPrefs.saveTailscaleApiKey(context, trimmed.ifEmpty { null })
            tailscaleApiKeySaved = saved
            tailscaleApiKeyInput = saved.orEmpty()
            tailscaleKeyNotice = if (saved != null) {
                "API Key salvata · scansione avviata"
            } else {
                "API Key rimossa."
            }
            refreshPeers(apiKeyOverride = saved)
        }
    }

    val saveGitHubToken: () -> Unit = {
        val trimmed = githubTokenInput.trim()
        if (trimmed.isNotEmpty() && trimmed.length < 8) {
            githubTokenError = "Usa almeno 8 caratteri (o lascia vuoto per rimuovere)."
            githubTokenNotice = null
        } else if (trimmed.length > 200 || trimmed.any { it.isISOControl() || it.isWhitespace() }) {
            githubTokenError = "Token non valido (8–200 caratteri, senza spazi)."
            githubTokenNotice = null
        } else {
            githubTokenError = null
            val saved = VeloxPrefs.saveGitHubToken(context, trimmed.ifEmpty { null })
            githubTokenSaved = saved
            githubTokenInput = saved.orEmpty()
            githubTokenNotice = if (saved != null) {
                "Token salvato"
            } else {
                "Token rimosso."
            }
            checkForAppUpdates(manual = false, tokenOverride = saved)
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .veloxAuroraBackground(),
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
                    .padding(horizontal = 16.dp, vertical = 16.dp),
                contentAlignment = Alignment.TopCenter,
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .widthIn(max = 520.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    // Flagship brand header with Canvas emblem, version tag and always-visible Update CTA
                    val activeUpdate = availableUpdate
                    MinimalHeader(
                        diagState = diagState,
                        installedVersion = installedVersion,
                        availableUpdateVersion = activeUpdate?.versionName,
                        updateChecking = updateChecking,
                        updateDownloading = updateDownloading,
                        updateDownloadProgress = updateDownloadProgress,
                        onRetry = { retryCounter += 1 },
                        onUpdatePillClick = {
                            if (activeUpdate != null) {
                                triggerUpdateInstall()
                            } else {
                                checkForAppUpdates(manual = true)
                            }
                        },
                    )

                    if (activeUpdate != null) {
                        UpdateBannerCard(
                            update = activeUpdate,
                            isMajor = AppUpdater.isMajorUpdate(installedVersion, activeUpdate.versionName),
                            isDownloading = updateDownloading,
                            progress = updateDownloadProgress,
                            statusText = updateBannerStatus,
                            errorText = updateBannerError,
                            onUpdateClick = { triggerUpdateInstall() },
                        )
                    } else {
                        val notice = updateCheckNotice
                        if (notice != null) {
                            UpdateNoticePill(
                                message = notice,
                                isError = updateCheckIsError,
                                onDismiss = { updateCheckNotice = null },
                            )
                        }
                    }

                    // Modern segmented 2-tab switch
                    ModePillSwitch(
                        selectedMode = selectedMode,
                        onSelect = { selectedMode = it },
                    )

                    val activeTagBanner = tagBannerMessage
                    if (activeTagBanner != null) {
                        UpdateNoticePill(
                            message = activeTagBanner,
                            isError = false,
                            onDismiss = { tagBannerMessage = null },
                        )
                    }

                    if (selectedMode == MODE_CONNECT) {
                        if (localUserTag != null) {
                            UserTagProfileBar(
                                userTag = localUserTag.orEmpty(),
                                showSetupHint = !usernameSetupDone && initialDiagnostics == null,
                                onCopyTag = copyLocalUserTag,
                                onEditTag = { showEditUsernameDialog = true },
                                onDismissSetupHint = {
                                    usernameSetupDone = true
                                    scope.launch(Dispatchers.IO) {
                                        VeloxPrefs.markUsernameSetupDone(context)
                                    }
                                },
                            )
                        }

                        val currentSelectedHost = parsedEndpoint?.first ?: hostInput.trim().takeIf { it.isNotEmpty() }
                        ConnectCard(
                            friends = friends,
                            selectedFriendId = selectedFriend?.veloxId,
                            globalSignalingServer = signalingServerSaved,
                            canQuickConnect = canQuickConnect,
                            onAddFriendClick = { showAddFriendDialog = true },
                            onSelectFriend = { friend -> selectFriend(friend) },
                            onQuickConnectFriend = quickConnectFriend,
                            onRemoveFriend = { friend -> removeFriend(friend) },
                            peers = peers,
                            peersLoading = peersLoading,
                            selectedPeerIp = if (selectedFriend == null) currentSelectedHost else null,
                            onRefreshPeers = { refreshPeers() },
                            onSelectPeer = { peer -> selectPeer(peer) },
                            onQuickConnectPeer = quickConnectPeer,
                            hostInput = hostInput,
                            onHostChange = { raw ->
                                val clean = raw.replace("\r", "").replace("\n", "")
                                if (clean != hostInput &&
                                    !clean.trim().startsWith(PAIRING_URI_SCHEME, ignoreCase = true)
                                ) {
                                    selectedFriendId = null
                                    certPin = null
                                }
                                hostInput = clean
                                connectError = null
                                autoFillNotice = null
                                tryAutoParseUri(clean)
                            },
                            pinInput = pinInput,
                            onPinChange = { raw ->
                                val clean = raw.replace("\r", "").replace("\n", "")
                                pinInput = clean
                                connectError = null
                                autoFillNotice = null
                                tryAutoParseUri(clean)
                            },
                            certPin = certPin,
                            onClearCertPin = { certPin = null },
                            autoFillNotice = autoFillNotice,
                            friendMissingEndpointNotice = if (selectedFriend != null && !selectedFriendHasEndpoint) {
                                "Aggiungi un Server Signaling P2P in Opzioni avanzate per raggiungere ${selectedFriend.name}."
                            } else {
                                null
                            },
                            connectError = connectError,
                            canConnect = canConnect,
                            isConnecting = isConnecting,
                            connectStatus = connectStatus,
                            onConnect = startConnection,
                            showAdvanced = showAdvanced,
                            onToggleAdvanced = { showAdvanced = !showAdvanced },
                            portText = portText,
                            onPortChange = { portText = it.filter { ch -> ch in '0'..'9' }.take(5) },
                            selectedCodec = selectedCodec,
                            onSelectCodec = { codec ->
                                selectedCodecName = codec.name
                                val prefValue = if (codec == FfiCodec.HEVC) {
                                    VeloxPrefs.CODEC_HEVC
                                } else {
                                    VeloxPrefs.CODEC_H264
                                }
                                scope.launch(Dispatchers.IO) {
                                    VeloxPrefs.savePreferredCodec(context, prefValue)
                                }
                            },
                            selectedProfile = selectedProfile,
                            onSelectProfile = { selectedProfileName = it.name },
                            showStatsHud = statsHudEnabled,
                            onToggleStatsHud = { enabled ->
                                statsHudEnabled = enabled
                                VeloxPrefs.setStatsHudEnabled(context, enabled)
                            },
                            signalingServerInput = signalingServerInput,
                            signalingServerSaved = signalingServerSaved.isNotEmpty(),
                            signalingNotice = signalingNotice,
                            signalingError = signalingError,
                            onSignalingServerChange = {
                                signalingServerInput = it.replace("\r", "").replace("\n", "").take(256)
                                signalingError = null
                                signalingNotice = null
                            },
                            onSaveSignalingServer = saveSignalingServer,
                            tailscaleApiKeyInput = tailscaleApiKeyInput,
                            tailscaleApiKeySaved = tailscaleApiKeySaved != null,
                            tailscaleKeyNotice = tailscaleKeyNotice,
                            tailscaleKeyError = tailscaleKeyError,
                            onTailscaleApiKeyChange = {
                                tailscaleApiKeyInput = it.replace("\r", "").replace("\n", "").take(160)
                                tailscaleKeyError = null
                                tailscaleKeyNotice = null
                            },
                            onSaveTailscaleApiKey = saveTailscaleApiKey,
                            installedVersion = installedVersion,
                            updateChecking = updateChecking,
                            updateDownloading = updateDownloading,
                            updateCheckNotice = updateCheckNotice,
                            updateCheckIsError = updateCheckIsError,
                            onCheckUpdates = { checkForAppUpdates(manual = true) },
                            githubTokenInput = githubTokenInput,
                            githubTokenSaved = githubTokenSaved != null,
                            githubTokenNotice = githubTokenNotice,
                            githubTokenError = githubTokenError,
                            onGitHubTokenChange = {
                                githubTokenInput = it.replace("\r", "").replace("\n", "").take(200)
                                githubTokenError = null
                                githubTokenNotice = null
                            },
                            onSaveGitHubToken = saveGitHubToken,
                            isTesting = isTesting,
                            selfTestResult = selfTestResult,
                            canSelfTest = diagState is DiagnosticsState.Ready,
                            onRunSelfTest = {
                                if (!isTesting) {
                                    isTesting = true
                                    scope.launch {
                                        try {
                                            selfTestResult = withContext(Dispatchers.Default) {
                                                onRunSelfTest(SELF_TEST_BYTES)
                                            }
                                        } finally {
                                            isTesting = false
                                        }
                                    }
                                }
                            },
                        )
                    } else {
                        ShareCard(
                            localIps = localIps,
                            ipRefreshing = ipRefreshing || !ipProbed,
                            onRefreshIp = { if (!ipRefreshing) ipRefreshTick += 1 },
                            hostState = phoneHostState.copy(isRunning = hostActive),
                            localUserTag = localUserTag,
                            onCopyUserTag = copyLocalUserTag,
                            onEditUserTag = { showEditUsernameDialog = true },
                            phoneVeloxId = phoneVeloxId,
                            copyingFriendInvite = copyingFriendInvite,
                            canStart = diagState is DiagnosticsState.Ready,
                            shareError = shareError ?: phoneHostState.errorMessage,
                            shareNotice = shareNotice,
                            onStart = startShareFlow,
                            onStop = {
                                shareNotice = null
                                shareError = null
                                VeloxScreenHostService.stopHost(context)
                            },
                            onCopyLink = copyShareUri,
                            onCopyFriendInvite = copyFriendInvite,
                            a11yActive = isA11yConnected,
                            a11yEnabledInSettings = isA11yEnabled,
                            onOpenAccessibility = openAccessibility,
                            personalKeyInput = personalKeyInput,
                            personalKeySaved = personalKeySaved != null,
                            keyNotice = keyNotice,
                            keyError = keyError,
                            onPersonalKeyChange = {
                                personalKeyInput = it.replace("\r", "").replace("\n", "").take(64)
                                keyError = null
                                keyNotice = null
                            },
                            onSavePersonalKey = savePersonalKey,
                        )
                    }
                }
            }
        }
    }

    if (showAddFriendDialog) {
        AddFriendDialog(
            localUserTag = localUserTag,
            effectiveCertSha256 = effectivePhoneCert,
            localPhonePort = phoneHostState.localPort.takeIf { it in 1..65_535 } ?: 47_984,
            cachedPeers = peers,
            globalSignalingServer = signalingServerSaved,
            onDiscoverLocalIps = onDiscoverLocalIps,
            onDismiss = { showAddFriendDialog = false },
            onSaveFriend = { friend, inboundSecret, bannerText ->
                showAddFriendDialog = false
                scope.launch {
                    val updated = withContext(Dispatchers.IO) {
                        val list = VeloxPrefs.upsertSavedFriend(context, friend)
                        if (inboundSecret != null) {
                            VeloxPrefs.saveInboundFriendSecret(context, inboundSecret)
                            VeloxScreenHostService.syncInboundFriendGrants(context)
                        }
                        list
                    }
                    friends = updated
                    val persisted = updated.firstOrNull {
                        it.veloxId.equals(friend.veloxId, ignoreCase = true)
                    } ?: friend
                    selectFriend(persisted, "Amico aggiunto")
                    if (!bannerText.isNullOrBlank()) {
                        tagBannerMessage = bannerText
                    }
                }
            },
        )
    }

    if (showEditUsernameDialog) {
        EditUsernameDialog(
            currentTag = localUserTag.orEmpty(),
            effectiveCertSha256 = effectivePhoneCert.orEmpty(),
            onDismiss = { showEditUsernameDialog = false },
            onTagUpdated = { newTag ->
                localUserTag = newTag
                usernameSetupDone = true
                showEditUsernameDialog = false
                tagBannerMessage = "Tag aggiornato: $newTag"
            },
        )
    }

    val incomingReq = pendingIncomingRequest
    if (incomingReq != null) {
        IncomingFriendRequestDialog(
            request = incomingReq,
            onAccept = {
                VeloxScreenHostService.respondToFriendRequest(
                    requestId = incomingReq.requestId,
                    accepted = true,
                )
                tagBannerMessage = "✓ ${VeloxPrefs.sanitizeDisplayText(incomingReq.fromTag, 32) ?: incomingReq.fromVeloxId} aggiunto agli amici!"
            },
            onReject = {
                VeloxScreenHostService.respondToFriendRequest(
                    requestId = incomingReq.requestId,
                    accepted = false,
                )
            },
        )
    }

    val incomingConn = pendingConnectionApproval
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

@Composable
private fun MinimalHeader(
    diagState: DiagnosticsState,
    installedVersion: String,
    availableUpdateVersion: String?,
    updateChecking: Boolean,
    updateDownloading: Boolean,
    updateDownloadProgress: Int,
    onRetry: () -> Unit,
    onUpdatePillClick: () -> Unit,
) {
    val coreDotColor = when (diagState) {
        is DiagnosticsState.Ready -> VeloxColors.Emerald
        DiagnosticsState.Loading -> VeloxColors.Cyan
        is DiagnosticsState.Error -> VeloxColors.Rose
    }

    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            modifier = Modifier.weight(1f),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            VeloxBrandMark(modifier = Modifier.size(36.dp))
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(1.dp),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    Text(
                        text = "Velox",
                        modifier = Modifier.weight(1f, fill = false),
                        style = MaterialTheme.typography.headlineMedium.copy(
                            fontSize = 24.sp,
                            lineHeight = 28.sp,
                            fontWeight = FontWeight.Bold,
                            letterSpacing = (-0.6).sp,
                        ),
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Surface(
                        shape = RoundedCornerShape(999.dp),
                        color = VeloxColors.SlateContainer,
                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp),
                            modifier = Modifier.padding(horizontal = 7.dp, vertical = 2.dp),
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(6.dp)
                                    .clip(CircleShape)
                                    .background(coreDotColor),
                            )
                            Text(
                                text = "v$installedVersion",
                                style = MaterialTheme.typography.labelSmall,
                                color = VeloxColors.TextSecondary,
                                maxLines = 1,
                                softWrap = false,
                            )
                        }
                    }
                }
                Text(
                    text = "Desktop remoto a bassa latenza",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        Spacer(modifier = Modifier.width(8.dp))

        if (diagState is DiagnosticsState.Error) {
            Surface(
                onClick = onRetry,
                modifier = Modifier.heightIn(min = 44.dp),
                shape = RoundedCornerShape(999.dp),
                color = VeloxColors.RoseContainer,
                border = BorderStroke(1.dp, VeloxColors.RoseBorder),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                ) {
                    Text(
                        text = "Riprova",
                        style = MaterialTheme.typography.labelMedium,
                        color = VeloxColors.Rose,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        } else {
            val hasUpdate = availableUpdateVersion != null && !updateDownloading
            val pillEnabled = !updateChecking && !updateDownloading
            val pillBg = when {
                hasUpdate -> VeloxColors.Emerald
                else -> VeloxColors.CyanContainer
            }
            val pillBorder = when {
                hasUpdate -> VeloxColors.Emerald
                else -> VeloxColors.CyanBorder
            }
            val pillTextColor = when {
                hasUpdate -> VeloxColors.Obsidian
                else -> VeloxColors.Cyan
            }
            val pillLabel = when {
                updateDownloading -> "$updateDownloadProgress%"
                updateChecking -> "Controllo..."
                availableUpdateVersion != null -> "⬆ v$availableUpdateVersion"
                else -> "↻ Aggiorna"
            }
            val pillDesc = when {
                availableUpdateVersion != null -> "Installa aggiornamento Velox $availableUpdateVersion"
                else -> "Controlla aggiornamenti app Velox"
            }

            Surface(
                onClick = onUpdatePillClick,
                enabled = pillEnabled,
                modifier = Modifier
                    .heightIn(min = 44.dp)
                    .semantics { contentDescription = pillDesc },
                shape = RoundedCornerShape(999.dp),
                color = pillBg,
                border = BorderStroke(1.dp, pillBorder),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                ) {
                    if (updateChecking || updateDownloading) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(13.dp),
                            strokeWidth = 2.dp,
                            color = VeloxColors.Cyan,
                        )
                    }
                    Text(
                        text = pillLabel,
                        style = MaterialTheme.typography.labelMedium.copy(
                            fontWeight = if (hasUpdate) FontWeight.Bold else FontWeight.SemiBold,
                        ),
                        color = pillTextColor,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

@Composable
private fun UpdateNoticePill(
    message: String,
    isError: Boolean,
    onDismiss: () -> Unit,
) {
    val bg = if (isError) VeloxColors.RoseContainer else VeloxColors.EmeraldContainer
    val border = if (isError) VeloxColors.RoseBorder else VeloxColors.EmeraldBorder
    val textColor = if (isError) VeloxColors.RoseOnContainer else VeloxColors.EmeraldOnContainer
    val accentColor = if (isError) VeloxColors.Rose else VeloxColors.Emerald

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
        color = bg,
        border = BorderStroke(1.dp, border),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 12.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(accentColor),
            )
            Text(
                text = message,
                style = MaterialTheme.typography.bodySmall,
                color = textColor,
                maxLines = 3,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            TextButton(
                onClick = onDismiss,
                modifier = Modifier
                    .heightIn(min = 44.dp)
                    .widthIn(min = 44.dp)
                    .semantics { contentDescription = "Chiudi notifica aggiornamento" },
                contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp),
            ) {
                Text(
                    text = "×",
                    style = MaterialTheme.typography.titleSmall,
                    color = accentColor,
                )
            }
        }
    }
}

@Composable
private fun UpdateBannerCard(
    update: AvailableAppUpdate,
    isMajor: Boolean,
    isDownloading: Boolean,
    progress: Int,
    statusText: String?,
    errorText: String?,
    onUpdateClick: () -> Unit,
) {
    val subtitleText = when {
        isDownloading -> "Download $progress%..."
        errorText != null -> errorText
        statusText != null -> statusText
        else -> "via ${update.sourceLabel}"
    }
    val subtitleColor = when {
        isDownloading -> VeloxColors.Cyan
        errorText != null -> VeloxColors.RoseOnContainer
        statusText != null -> VeloxColors.Amber
        else -> VeloxColors.Emerald
    }

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp),
        color = VeloxColors.EmeraldContainer,
        border = BorderStroke(1.dp, VeloxColors.EmeraldBorder),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = if (isMajor) {
                        "MAJOR UPDATE v${update.versionName} disponibile"
                    } else {
                        "Aggiornamento v${update.versionName} disponibile"
                    },
                    style = MaterialTheme.typography.titleSmall,
                    color = VeloxColors.EmeraldOnContainer,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = subtitleText,
                    style = MaterialTheme.typography.bodySmall,
                    color = subtitleColor,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Button(
                onClick = onUpdateClick,
                enabled = !isDownloading,
                modifier = Modifier.heightIn(min = 44.dp),
                shape = RoundedCornerShape(10.dp),
                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
                colors = ButtonDefaults.buttonColors(
                    containerColor = VeloxColors.Emerald,
                    contentColor = VeloxColors.Obsidian,
                    disabledContainerColor = VeloxColors.SlateElevated,
                    disabledContentColor = VeloxColors.TextMuted,
                ),
            ) {
                if (isDownloading) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(16.dp),
                        strokeWidth = 2.dp,
                        color = VeloxColors.Cyan,
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(
                        text = "$progress%",
                        style = MaterialTheme.typography.labelLarge,
                        maxLines = 1,
                        softWrap = false,
                    )
                } else {
                    Text(
                        text = "Aggiorna",
                        style = MaterialTheme.typography.labelLarge,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

@Composable
private fun SmallPill(
    text: String,
    dotColor: Color,
    bg: Color,
    border: Color,
    textColor: Color,
) {
    Surface(
        shape = RoundedCornerShape(999.dp),
        color = bg,
        border = BorderStroke(1.dp, border),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .background(dotColor, CircleShape),
            )
            Text(
                text = text,
                style = MaterialTheme.typography.labelMedium,
                color = textColor,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

@Composable
private fun ModePillSwitch(
    selectedMode: Int,
    onSelect: (Int) -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp),
        color = VeloxColors.SlateSurface,
        border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(4.dp),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            listOf(MODE_CONNECT to "Connetti", MODE_SHARE to "Condividi").forEach { (idx, label) ->
                val active = selectedMode == idx
                val pillShape = RoundedCornerShape(10.dp)
                val bgModifier = if (active) {
                    Modifier.background(
                        brush = Brush.horizontalGradient(
                            colors = listOf(ActiveCyanGradientStart, VeloxColors.CyanContainer),
                        ),
                    )
                } else {
                    Modifier
                }
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .clip(pillShape)
                        .then(bgModifier),
                ) {
                    Surface(
                        onClick = { onSelect(idx) },
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 44.dp),
                        shape = pillShape,
                        color = Color.Transparent,
                        border = if (active) BorderStroke(1.dp, VeloxColors.CyanBorder) else null,
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier.padding(horizontal = 10.dp),
                        ) {
                            Text(
                                text = label,
                                style = MaterialTheme.typography.labelLarge.copy(
                                    fontWeight = if (active) FontWeight.Bold else FontWeight.Medium,
                                ),
                                color = if (active) VeloxColors.Cyan else VeloxColors.TextSecondary,
                                maxLines = 1,
                                softWrap = false,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun VeloxGradientButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    loading: Boolean = false,
    loadingText: String? = null,
    minHeight: Dp = 52.dp,
) {
    val shape = RoundedCornerShape(14.dp)
    val isInteractive = enabled && !loading
    val bgModifier = when {
        isInteractive -> Modifier.background(
            brush = Brush.horizontalGradient(
                colors = listOf(VeloxColors.Cyan, VeloxColors.Sky),
            ),
        )

        loading -> Modifier.background(VeloxColors.CyanContainer)
        else -> Modifier.background(VeloxColors.SlateElevated)
    }
    val border = when {
        isInteractive -> BorderStroke(1.dp, VeloxColors.CyanGlow)
        loading -> BorderStroke(1.dp, VeloxColors.CyanBorder)
        else -> BorderStroke(1.dp, VeloxColors.SlateBorderSubtle)
    }

    Box(
        modifier = modifier
            .fillMaxWidth()
            .clip(shape)
            .then(bgModifier),
    ) {
        Surface(
            onClick = onClick,
            enabled = isInteractive,
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = minHeight),
            shape = shape,
            color = Color.Transparent,
            border = border,
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = minHeight)
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                horizontalArrangement = Arrangement.Center,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (loading) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(18.dp),
                        strokeWidth = 2.2.dp,
                        color = VeloxColors.Cyan,
                    )
                    Spacer(modifier = Modifier.width(10.dp))
                    Text(
                        text = loadingText ?: text,
                        style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.CyanOnContainer,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                } else {
                    Text(
                        text = text,
                        style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                        color = if (isInteractive) VeloxColors.CyanDeep else VeloxColors.TextMuted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
private fun ConnectCard(
    friends: List<SavedFriend>,
    selectedFriendId: String?,
    globalSignalingServer: String,
    canQuickConnect: Boolean,
    onAddFriendClick: () -> Unit,
    onSelectFriend: (SavedFriend) -> Unit,
    onQuickConnectFriend: (SavedFriend) -> Unit,
    onRemoveFriend: (SavedFriend) -> Unit,
    peers: List<DiscoveredPeer>,
    peersLoading: Boolean,
    selectedPeerIp: String?,
    onRefreshPeers: () -> Unit,
    onSelectPeer: (DiscoveredPeer) -> Unit,
    onQuickConnectPeer: (DiscoveredPeer) -> Unit,
    hostInput: String,
    onHostChange: (String) -> Unit,
    pinInput: String,
    onPinChange: (String) -> Unit,
    certPin: String?,
    onClearCertPin: () -> Unit,
    autoFillNotice: String?,
    friendMissingEndpointNotice: String?,
    connectError: String?,
    canConnect: Boolean,
    isConnecting: Boolean,
    connectStatus: String?,
    onConnect: () -> Unit,
    showAdvanced: Boolean,
    onToggleAdvanced: () -> Unit,
    portText: String,
    onPortChange: (String) -> Unit,
    selectedCodec: FfiCodec,
    onSelectCodec: (FfiCodec) -> Unit,
    selectedProfile: FfiQualityProfile,
    onSelectProfile: (FfiQualityProfile) -> Unit,
    showStatsHud: Boolean,
    onToggleStatsHud: (Boolean) -> Unit,
    signalingServerInput: String,
    signalingServerSaved: Boolean,
    signalingNotice: String?,
    signalingError: String?,
    onSignalingServerChange: (String) -> Unit,
    onSaveSignalingServer: () -> Unit,
    tailscaleApiKeyInput: String,
    tailscaleApiKeySaved: Boolean,
    tailscaleKeyNotice: String?,
    tailscaleKeyError: String?,
    onTailscaleApiKeyChange: (String) -> Unit,
    onSaveTailscaleApiKey: () -> Unit,
    installedVersion: String,
    updateChecking: Boolean,
    updateDownloading: Boolean,
    updateCheckNotice: String?,
    updateCheckIsError: Boolean,
    onCheckUpdates: () -> Unit,
    githubTokenInput: String,
    githubTokenSaved: Boolean,
    githubTokenNotice: String?,
    githubTokenError: String?,
    onGitHubTokenChange: (String) -> Unit,
    onSaveGitHubToken: () -> Unit,
    isTesting: Boolean,
    selfTestResult: SelfTestResult?,
    canSelfTest: Boolean,
    onRunSelfTest: () -> Unit,
) {
    var showAllFriends by remember { mutableStateOf(false) }
    var showAllPeers by remember { mutableStateOf(false) }

    // Deduplicate saved friends (1 card per physical device; Libero supersedes Conferma/Vista/Ospite)
    // and suppress redundant Tailscale/LAN peers that already appear as a saved Friend card.
    val dedupedFriends = remember(friends) {
        fun rank(access: String): Int = when (access.trim().lowercase(Locale.US)) {
            "unattended" -> 3
            "ask_approval", "ask" -> 2
            else -> 1
        }
        fun isGuest(f: SavedFriend): Boolean =
            f.veloxId.startsWith("INV-", ignoreCase = true) || f.os.equals("invite", ignoreCase = true)

        val remote = ArrayList<SavedFriend>(friends.size)
        val guests = ArrayList<SavedFriend>()
        for (f in friends) {
            if (isGuest(f)) {
                guests.add(f)
                continue
            }
            val normName = f.name.trim().lowercase(Locale.US)
            val normTag = f.userTag?.trim()?.lowercase(Locale.US).orEmpty()
            val idx = remote.indexOfFirst { ex ->
                ex.veloxId.equals(f.veloxId, ignoreCase = true) ||
                    ex.certSha256.equals(f.certSha256, ignoreCase = true) ||
                    (normTag.isNotEmpty() && ex.userTag?.trim()?.lowercase(Locale.US) == normTag) ||
                    (!ex.tailscaleIp.isNullOrBlank() && ex.tailscaleIp.equals(f.tailscaleIp, ignoreCase = true)) ||
                    (normName.isNotEmpty() && ex.name.trim().lowercase(Locale.US) == normName)
            }
            if (idx >= 0) {
                val ex = remote[idx]
                if (rank(f.access) > rank(ex.access)) {
                    remote[idx] = f.copy(
                        userTag = f.userTag ?: ex.userTag,
                        lanIp = f.lanIp ?: ex.lanIp,
                        tailscaleIp = f.tailscaleIp ?: ex.tailscaleIp,
                        publicEndpoint = f.publicEndpoint ?: ex.publicEndpoint,
                        signalingServer = f.signalingServer ?: ex.signalingServer,
                    )
                } else {
                    remote[idx] = ex.copy(
                        userTag = ex.userTag ?: f.userTag,
                        lanIp = ex.lanIp ?: f.lanIp,
                        tailscaleIp = ex.tailscaleIp ?: f.tailscaleIp,
                        publicEndpoint = ex.publicEndpoint ?: f.publicEndpoint,
                        signalingServer = ex.signalingServer ?: f.signalingServer,
                    )
                }
            } else {
                remote.add(f)
            }
        }
        val unattendedNames = remote
            .filter { it.access.equals("unattended", ignoreCase = true) }
            .mapTo(HashSet()) { it.name.trim().lowercase(Locale.US) }
        val keptGuests = guests.filterNot { g ->
            val n = g.name.trim().lowercase(Locale.US)
            n.isNotEmpty() && n in unattendedNames
        }
        remote + keptGuests
    }

    val onlineFriendIds = remember(dedupedFriends, peers) {
        if (dedupedFriends.isEmpty() || peers.isEmpty()) {
            emptySet()
        } else {
            val activeIps = HashSet<String>(peers.size * 2)
            val activeNames = HashSet<String>(peers.size)
            val activeTags = HashSet<String>(peers.size)
            for (peer in peers) {
                if (peer.veloxActive || peer.online) {
                    activeIps.add(peer.ip.lowercase(Locale.US))
                    peer.lanIp?.let { activeIps.add(it.lowercase(Locale.US)) }
                    peer.name.trim().lowercase(Locale.US).takeIf { it.isNotEmpty() }?.let { activeNames.add(it) }
                    peer.userTag?.trim()?.lowercase(Locale.US)?.takeIf { it.isNotEmpty() }?.let { activeTags.add(it) }
                }
            }
            if (activeIps.isEmpty() && activeNames.isEmpty() && activeTags.isEmpty()) {
                emptySet()
            } else {
                dedupedFriends.mapNotNullTo(HashSet()) { friend ->
                    val lanMatch = friend.lanIp?.lowercase(Locale.US)?.let { it in activeIps } == true
                    val tsMatch = friend.tailscaleIp?.lowercase(Locale.US)?.let { it in activeIps } == true
                    val tagMatch = friend.userTag?.trim()?.lowercase(Locale.US)?.let { it.isNotEmpty() && it in activeTags } == true
                    val nameMatch = friend.name.trim().lowercase(Locale.US).let { it.isNotEmpty() && it in activeNames }
                    if (lanMatch || tsMatch || tagMatch || nameMatch) friend.veloxId.lowercase(Locale.US) else null
                }
            }
        }
    }

    val dedupedPeers = remember(dedupedFriends, peers) {
        if (dedupedFriends.isEmpty()) {
            peers
        } else {
            val friendIps = HashSet<String>(dedupedFriends.size * 2)
            val friendNames = HashSet<String>(dedupedFriends.size)
            val friendTags = HashSet<String>(dedupedFriends.size)
            for (f in dedupedFriends) {
                f.lanIp?.trim()?.lowercase(Locale.US)?.takeIf { it.isNotEmpty() }?.let { friendIps.add(it) }
                f.tailscaleIp?.trim()?.lowercase(Locale.US)?.takeIf { it.isNotEmpty() }?.let { friendIps.add(it) }
                f.name.trim().lowercase(Locale.US).takeIf { it.isNotEmpty() }?.let { friendNames.add(it) }
                f.userTag?.trim()?.lowercase(Locale.US)?.takeIf { it.isNotEmpty() }?.let { friendTags.add(it) }
            }
            peers.filterNot { peer ->
                val ipMatch = peer.ip.trim().lowercase(Locale.US) in friendIps ||
                    peer.lanIp?.trim()?.lowercase(Locale.US)?.let { it in friendIps } == true
                val tagMatch = peer.userTag?.trim()?.lowercase(Locale.US)?.let { it.isNotEmpty() && it in friendTags } == true
                val nameMatch = peer.name.trim().lowercase(Locale.US).let { it.isNotEmpty() && it in friendNames }
                ipMatch || tagMatch || nameMatch
            }
        }
    }

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(18.dp),
        color = VeloxColors.SlateSurface,
        border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            // Parsec-style Friends & Own PCs section (zero-Tailscale multi-endpoint)
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(
                        modifier = Modifier.weight(1f),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = "Amici e Miei PC",
                            style = MaterialTheme.typography.titleSmall,
                            color = VeloxColors.TextPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        if (dedupedFriends.isNotEmpty()) {
                            Surface(
                                shape = RoundedCornerShape(999.dp),
                                color = VeloxColors.SlateElevated,
                                border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                            ) {
                                Text(
                                    text = dedupedFriends.size.toString(),
                                    style = MaterialTheme.typography.labelSmall,
                                    color = VeloxColors.TextSecondary,
                                    maxLines = 1,
                                    softWrap = false,
                                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 1.dp),
                                )
                            }
                        }
                    }
                    Spacer(modifier = Modifier.width(8.dp))
                    OutlinedButton(
                        onClick = onAddFriendClick,
                        modifier = Modifier.heightIn(min = 44.dp),
                        shape = RoundedCornerShape(10.dp),
                        border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                    ) {
                        Text(
                            text = "+ Amico",
                            style = MaterialTheme.typography.labelLarge,
                            color = VeloxColors.Cyan,
                            maxLines = 1,
                            softWrap = false,
                        )
                    }
                }

                if (dedupedFriends.isNotEmpty()) {
                    val visibleFriends = if (showAllFriends || dedupedFriends.size <= 4) {
                        dedupedFriends
                    } else {
                        dedupedFriends.take(4)
                    }
                    visibleFriends.forEach { friend ->
                        key(friend.veloxId.lowercase(Locale.US)) {
                            val isSelected = selectedFriendId != null &&
                                friend.veloxId.equals(selectedFriendId, ignoreCase = true)
                            val isFriendOnline = friend.veloxId.lowercase(Locale.US) in onlineFriendIds
                            FriendRow(
                                friend = friend,
                                globalSignalingServer = globalSignalingServer,
                                isOnline = isFriendOnline,
                                selected = isSelected,
                                canQuickConnect = canQuickConnect,
                                isConnecting = isConnecting && isSelected,
                                onSelect = { onSelectFriend(friend) },
                                onQuickConnect = { onQuickConnectFriend(friend) },
                                onRemove = { onRemoveFriend(friend) },
                            )
                        }
                    }
                    if (dedupedFriends.size > 4) {
                        TextButton(
                            onClick = { showAllFriends = !showAllFriends },
                            modifier = Modifier
                                .align(Alignment.CenterHorizontally)
                                .heightIn(min = 44.dp),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        ) {
                            Text(
                                text = if (showAllFriends) {
                                    "Mostra meno"
                                } else {
                                    "Mostra tutti (${dedupedFriends.size})"
                                },
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.TextSecondary,
                            )
                        }
                    }
                } else {
                    Text(
                        text = "Nessun amico salvato · tocca + Amico e inserisci un tag (es. Cosmin#48291)",
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextMuted,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "Dispositivi Tailscale / LAN",
                        style = MaterialTheme.typography.titleSmall,
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Spacer(modifier = Modifier.width(8.dp))
                    OutlinedButton(
                        onClick = onRefreshPeers,
                        enabled = !peersLoading,
                        modifier = Modifier.heightIn(min = 44.dp),
                        shape = RoundedCornerShape(10.dp),
                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                    ) {
                        Text(
                            text = if (peersLoading) "Scansione..." else "↻ Aggiorna",
                            style = MaterialTheme.typography.bodySmall,
                            color = if (peersLoading) VeloxColors.TextMuted else VeloxColors.TextPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }

                if (dedupedPeers.isNotEmpty()) {
                    val visiblePeers = if (showAllPeers || dedupedPeers.size <= 4) dedupedPeers else dedupedPeers.take(4)
                    visiblePeers.forEach { peer ->
                        key("${peer.ip.lowercase(Locale.US)}:${peer.port}") {
                            val isSelected = selectedPeerIp != null &&
                                peer.ip.equals(selectedPeerIp, ignoreCase = true)
                            PeerRow(
                                peer = peer,
                                selected = isSelected,
                                canQuickConnect = canQuickConnect,
                                isConnecting = isConnecting && isSelected,
                                onSelect = { onSelectPeer(peer) },
                                onQuickConnect = { onQuickConnectPeer(peer) },
                            )
                        }
                    }
                    if (dedupedPeers.size > 4) {
                        TextButton(
                            onClick = { showAllPeers = !showAllPeers },
                            modifier = Modifier
                                .align(Alignment.CenterHorizontally)
                                .heightIn(min = 44.dp),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        ) {
                            Text(
                                text = if (showAllPeers) {
                                    "Mostra meno"
                                } else {
                                    "Mostra tutti (${dedupedPeers.size})"
                                },
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.TextSecondary,
                            )
                        }
                    }
                } else {
                    Text(
                        text = if (peersLoading) {
                            "Ricerca dispositivi su Tailscale e LAN..."
                        } else if (dedupedFriends.isNotEmpty() && peers.isNotEmpty()) {
                            "Tutti i dispositivi rilevati sono già in Amici e Miei PC."
                        } else {
                            "Nessun dispositivo trovato · tocca Aggiorna o inserisci l'IP"
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextMuted,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            HorizontalDivider(color = VeloxColors.SlateBorderSubtle)

            OutlinedTextField(
                value = hostInput,
                onValueChange = onHostChange,
                singleLine = true,
                label = { Text("IP PC o Link velox://") },
                placeholder = { Text("es. 100.70.188.79") },
                keyboardOptions = KeyboardOptions(
                    keyboardType = KeyboardType.Uri,
                    imeAction = ImeAction.Next,
                ),
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(12.dp),
                colors = veloxFieldColors(),
            )

            OutlinedTextField(
                value = pinInput,
                onValueChange = onPinChange,
                singleLine = true,
                label = { Text("Chiave Personale o PIN") },
                placeholder = { Text("Imposta la chiave fissa o incolla il PIN") },
                keyboardOptions = KeyboardOptions(
                    keyboardType = KeyboardType.Text,
                    imeAction = ImeAction.Done,
                ),
                keyboardActions = KeyboardActions(onDone = { if (canConnect) onConnect() }),
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(12.dp),
                colors = veloxFieldColors(),
            )

            // 1-tap Quality Profile + H.264 / HEVC Codec selector
            QualityAndCodecPanel(
                selectedProfile = selectedProfile,
                onSelectProfile = onSelectProfile,
                selectedCodec = selectedCodec,
                onSelectCodec = onSelectCodec,
                showStatsHud = showStatsHud,
                onToggleStatsHud = onToggleStatsHud,
            )

            if (certPin != null) {
                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(10.dp),
                    color = VeloxColors.EmeraldContainer,
                    border = BorderStroke(1.dp, VeloxColors.EmeraldBorder),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 12.dp, end = 6.dp, top = 4.dp, bottom = 4.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(
                            modifier = Modifier.weight(1f),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            KeyLockIcon(
                                tint = VeloxColors.Emerald,
                                modifier = Modifier.size(15.dp),
                            )
                            Text(
                                text = "TLS verificato (${certPin.take(8)}…)",
                                style = MaterialTheme.typography.labelMedium,
                                color = VeloxColors.Emerald,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        TextButton(
                            onClick = onClearCertPin,
                            modifier = Modifier.heightIn(min = 44.dp),
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                        ) {
                            Text("Rimuovi", color = VeloxColors.TextPrimary)
                        }
                    }
                }
            }

            if (autoFillNotice != null) {
                Text(
                    text = autoFillNotice,
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.Emerald,
                )
            }

            if (friendMissingEndpointNotice != null) {
                Text(
                    text = friendMissingEndpointNotice,
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.Amber,
                )
            }

            if (connectError != null) {
                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(10.dp),
                    color = VeloxColors.RoseContainer,
                    border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                ) {
                    Text(
                        text = connectError,
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.RoseOnContainer,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                    )
                }
            }

            VeloxGradientButton(
                text = "Connetti",
                onClick = onConnect,
                enabled = canConnect,
                loading = isConnecting,
                loadingText = connectStatus ?: "Connessione...",
                minHeight = 54.dp,
            )

            // Collapsible Advanced Settings (hidden by default for zero visual clutter)
            TextButton(
                onClick = onToggleAdvanced,
                modifier = Modifier
                    .align(Alignment.CenterHorizontally)
                    .heightIn(min = 44.dp),
            ) {
                Text(
                    text = if (showAdvanced) "Nascondi opzioni avanzate ▲" else "Opzioni avanzate ▾",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                )
            }

            AnimatedVisibility(visible = showAdvanced) {
                Column(
                    modifier = Modifier.fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    OutlinedTextField(
                        value = portText,
                        onValueChange = onPortChange,
                        singleLine = true,
                        label = { Text("Porta UDP") },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        colors = veloxFieldColors(),
                    )

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = "Server Signaling P2P (opzionale)",
                            style = MaterialTheme.typography.labelMedium,
                            color = VeloxColors.TextSecondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        if (signalingServerSaved) {
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = "Attivo",
                                style = MaterialTheme.typography.labelSmall,
                                color = VeloxColors.Emerald,
                            )
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        OutlinedTextField(
                            value = signalingServerInput,
                            onValueChange = onSignalingServerChange,
                            singleLine = true,
                            placeholder = { Text("es. sig.velox.example:47985") },
                            keyboardOptions = KeyboardOptions(
                                keyboardType = KeyboardType.Uri,
                                autoCorrectEnabled = false,
                                imeAction = ImeAction.Done,
                            ),
                            keyboardActions = KeyboardActions(onDone = { onSaveSignalingServer() }),
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                            colors = veloxFieldColors(),
                        )
                        Button(
                            onClick = onSaveSignalingServer,
                            modifier = Modifier.heightIn(min = 54.dp),
                            shape = RoundedCornerShape(12.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = VeloxColors.SlateElevated,
                                contentColor = VeloxColors.TextPrimary,
                            ),
                        ) {
                            Text("Salva", maxLines = 1, softWrap = false)
                        }
                    }

                    Text(
                        text = "Facoltativo: connette i tuoi Amici P2P su 4G/CGNAT senza Tailscale",
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextMuted,
                    )

                    if (signalingError != null) {
                        Text(
                            text = signalingError,
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.Rose,
                        )
                    } else if (signalingNotice != null) {
                        Text(
                            text = signalingNotice,
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.Emerald,
                        )
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = "Tailscale API Key (opzionale)",
                            style = MaterialTheme.typography.labelMedium,
                            color = VeloxColors.TextSecondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        if (tailscaleApiKeySaved) {
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = "Attiva",
                                style = MaterialTheme.typography.labelSmall,
                                color = VeloxColors.Emerald,
                            )
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        OutlinedTextField(
                            value = tailscaleApiKeyInput,
                            onValueChange = onTailscaleApiKeyChange,
                            singleLine = true,
                            placeholder = { Text("tskey-api-...") },
                            visualTransformation = PasswordVisualTransformation(),
                            keyboardOptions = KeyboardOptions(
                                keyboardType = KeyboardType.Password,
                                autoCorrectEnabled = false,
                                imeAction = ImeAction.Done,
                            ),
                            keyboardActions = KeyboardActions(onDone = { onSaveTailscaleApiKey() }),
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                            colors = veloxFieldColors(),
                        )
                        Button(
                            onClick = onSaveTailscaleApiKey,
                            modifier = Modifier.heightIn(min = 54.dp),
                            shape = RoundedCornerShape(12.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = VeloxColors.SlateElevated,
                                contentColor = VeloxColors.TextPrimary,
                            ),
                        ) {
                            Text("Salva", maxLines = 1, softWrap = false)
                        }
                    }

                    Text(
                        text = "Facoltativa: mostra tutti i dispositivi Tailscale anche a PC spenti",
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextMuted,
                    )

                    if (tailscaleKeyError != null) {
                        Text(
                            text = tailscaleKeyError,
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.Rose,
                        )
                    } else if (tailscaleKeyNotice != null) {
                        Text(
                            text = tailscaleKeyNotice,
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.Emerald,
                        )
                    }

                    OutlinedButton(
                        onClick = onCheckUpdates,
                        enabled = !updateChecking && !updateDownloading,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 44.dp),
                        shape = RoundedCornerShape(10.dp),
                        border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                    ) {
                        Text(
                            text = if (updateChecking) {
                                "Controllo aggiornamenti..."
                            } else {
                                "Controlla aggiornamenti (v$installedVersion)"
                            },
                            color = VeloxColors.Cyan,
                            style = MaterialTheme.typography.bodySmall,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }

                    if (updateCheckNotice != null) {
                        Text(
                            text = updateCheckNotice,
                            style = MaterialTheme.typography.bodySmall,
                            color = if (updateCheckIsError) VeloxColors.Rose else VeloxColors.Emerald,
                        )
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = "GitHub Token (opzionale)",
                            style = MaterialTheme.typography.labelMedium,
                            color = VeloxColors.TextSecondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        if (githubTokenSaved) {
                            Spacer(modifier = Modifier.width(8.dp))
                            Text(
                                text = "Attivo",
                                style = MaterialTheme.typography.labelSmall,
                                color = VeloxColors.Emerald,
                            )
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        OutlinedTextField(
                            value = githubTokenInput,
                            onValueChange = onGitHubTokenChange,
                            singleLine = true,
                            placeholder = { Text("github_pat_... / ghp_...") },
                            visualTransformation = PasswordVisualTransformation(),
                            keyboardOptions = KeyboardOptions(
                                keyboardType = KeyboardType.Password,
                                autoCorrectEnabled = false,
                                imeAction = ImeAction.Done,
                            ),
                            keyboardActions = KeyboardActions(onDone = { onSaveGitHubToken() }),
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                            colors = veloxFieldColors(),
                        )
                        Button(
                            onClick = onSaveGitHubToken,
                            modifier = Modifier.heightIn(min = 54.dp),
                            shape = RoundedCornerShape(12.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = VeloxColors.SlateElevated,
                                contentColor = VeloxColors.TextPrimary,
                            ),
                        ) {
                            Text("Salva", maxLines = 1, softWrap = false)
                        }
                    }

                    Text(
                        text = "Solo per aggiornamenti da GitHub a PC spenti",
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextMuted,
                    )

                    if (githubTokenError != null) {
                        Text(
                            text = githubTokenError,
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.Rose,
                        )
                    } else if (githubTokenNotice != null) {
                        Text(
                            text = githubTokenNotice,
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.Emerald,
                        )
                    }

                    OutlinedButton(
                        onClick = onRunSelfTest,
                        enabled = canSelfTest && !isTesting,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 44.dp),
                        shape = RoundedCornerShape(10.dp),
                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                    ) {
                        Text(
                            text = if (isTesting) "Test in corso..." else "Test Diagnostica Nativa (64 KB)",
                            color = VeloxColors.TextSecondary,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }

                    if (selfTestResult != null) {
                        Text(
                            text = if (selfTestResult.ok) {
                                "OK · ${selfTestResult.fragmentCount} frammenti in ${"%.1f".format(selfTestResult.elapsedMs)} ms"
                            } else {
                                selfTestResult.errorMessage ?: selfTestResult.summary
                            },
                            style = MaterialTheme.typography.labelMedium,
                            color = if (selfTestResult.ok) VeloxColors.Emerald else VeloxColors.Rose,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ShareCard(
    localIps: List<String>,
    ipRefreshing: Boolean,
    onRefreshIp: () -> Unit,
    hostState: PhoneHostUiState,
    localUserTag: String?,
    onCopyUserTag: () -> Unit,
    onEditUserTag: () -> Unit,
    phoneVeloxId: String?,
    copyingFriendInvite: Boolean,
    canStart: Boolean,
    shareError: String?,
    shareNotice: String?,
    onStart: () -> Unit,
    onStop: () -> Unit,
    onCopyLink: () -> Unit,
    onCopyFriendInvite: () -> Unit,
    a11yActive: Boolean,
    a11yEnabledInSettings: Boolean,
    onOpenAccessibility: () -> Unit,
    personalKeyInput: String,
    personalKeySaved: Boolean,
    keyNotice: String?,
    keyError: String?,
    onPersonalKeyChange: (String) -> Unit,
    onSavePersonalKey: () -> Unit,
) {
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // 1. Primary Share Hero Card
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(18.dp),
            color = VeloxColors.SlateSurface,
            border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                // Dark Hero Box with subtle gradient for Username#12345 Tag + Velox ID + IP badge + Invite CTA
                val heroShape = RoundedCornerShape(14.dp)
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(heroShape)
                        .background(
                            brush = Brush.linearGradient(
                                colors = listOf(
                                    ShareHeroGradientTop,
                                    ShareHeroGradientMid,
                                    ShareHeroGradientEnd,
                                ),
                            ),
                        ),
                ) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = heroShape,
                        color = Color.Transparent,
                        border = BorderStroke(
                            width = 1.dp,
                            color = if (localUserTag != null || phoneVeloxId != null) {
                                VeloxColors.CyanBorder
                            } else {
                                VeloxColors.SlateBorder
                            },
                        ),
                    ) {
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(14.dp),
                            verticalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(
                                    text = "IL TUO TAG VELOX",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = VeloxColors.TextSecondary,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.weight(1f),
                                )
                                if (hostState.isRunning) {
                                    Spacer(modifier = Modifier.width(8.dp))
                                    SmallPill(
                                        text = "LIVE",
                                        dotColor = VeloxColors.Emerald,
                                        bg = VeloxColors.EmeraldContainer,
                                        border = VeloxColors.EmeraldBorder,
                                        textColor = VeloxColors.Emerald,
                                    )
                                }
                            }

                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Surface(
                                    onClick = onCopyUserTag,
                                    enabled = !localUserTag.isNullOrBlank(),
                                    modifier = Modifier
                                        .weight(1f)
                                        .semantics {
                                            contentDescription = localUserTag?.let {
                                                "Copia il tuo tag Velox $it"
                                            } ?: "Tag Velox in caricamento"
                                        },
                                    shape = RoundedCornerShape(12.dp),
                                    color = Color.Transparent,
                                ) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                                        modifier = Modifier.padding(vertical = 2.dp),
                                    ) {
                                        Surface(
                                            modifier = Modifier.size(38.dp),
                                            shape = RoundedCornerShape(11.dp),
                                            color = VeloxColors.CyanContainer,
                                            border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                                        ) {
                                            Box(contentAlignment = Alignment.Center) {
                                                DeviceOsIcon(
                                                    isMobile = true,
                                                    tint = VeloxColors.Cyan,
                                                    modifier = Modifier.size(20.dp),
                                                )
                                            }
                                        }
                                        Column(
                                            modifier = Modifier.weight(1f),
                                            verticalArrangement = Arrangement.spacedBy(2.dp),
                                        ) {
                                            Text(
                                                text = localUserTag ?: "Generazione...",
                                                style = MaterialTheme.typography.titleMedium.copy(
                                                    fontWeight = FontWeight.Bold,
                                                ),
                                                color = if (localUserTag != null) VeloxColors.Cyan else VeloxColors.TextMuted,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                            Text(
                                                text = phoneVeloxId?.let { "ID: $it · Tocca per copiare" }
                                                    ?: "Tocca per copiare · Avvia per ID",
                                                style = MaterialTheme.typography.labelSmall,
                                                color = VeloxColors.TextMuted,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                            )
                                        }
                                    }
                                }
                                if (localUserTag != null) {
                                    Spacer(modifier = Modifier.width(8.dp))
                                    OutlinedButton(
                                        onClick = onEditUserTag,
                                        modifier = Modifier.heightIn(min = 44.dp),
                                        shape = RoundedCornerShape(10.dp),
                                        border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                                        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                                    ) {
                                        Text(
                                            text = "Modifica",
                                            style = MaterialTheme.typography.labelMedium,
                                            color = VeloxColors.Cyan,
                                            maxLines = 1,
                                            softWrap = false,
                                        )
                                    }
                                }
                            }

                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                val hasIp = !ipRefreshing && localIps.isNotEmpty()
                                val ipLabel = when {
                                    ipRefreshing -> "Rilevamento IP..."
                                    localIps.isEmpty() -> "Nessun IP LAN/TS"
                                    else -> localIps.first()
                                }
                                Surface(
                                    modifier = Modifier.weight(1f),
                                    shape = RoundedCornerShape(10.dp),
                                    color = VeloxColors.Obsidian,
                                    border = BorderStroke(
                                        width = 1.dp,
                                        color = if (hasIp) VeloxColors.EmeraldBorder else VeloxColors.AmberBorder,
                                    ),
                                ) {
                                    Row(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .padding(horizontal = 10.dp, vertical = 8.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(7.dp),
                                    ) {
                                        Box(
                                            modifier = Modifier
                                                .size(7.dp)
                                                .background(
                                                    color = if (hasIp) VeloxColors.Emerald else VeloxColors.Amber,
                                                    shape = CircleShape,
                                                ),
                                        )
                                        Text(
                                            text = ipLabel,
                                            style = MaterialTheme.typography.labelMedium.copy(
                                                fontWeight = FontWeight.SemiBold,
                                            ),
                                            color = if (hasIp) VeloxColors.Emerald else VeloxColors.Amber,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                }
                                Spacer(modifier = Modifier.width(8.dp))
                                OutlinedButton(
                                    onClick = onRefreshIp,
                                    modifier = Modifier.heightIn(min = 44.dp),
                                    shape = RoundedCornerShape(10.dp),
                                    border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                                ) {
                                    Text(
                                        text = "↻ IP",
                                        style = MaterialTheme.typography.labelMedium,
                                        color = VeloxColors.TextPrimary,
                                        maxLines = 1,
                                        softWrap = false,
                                    )
                                }
                            }

                            if (phoneVeloxId != null) {
                                VeloxGradientButton(
                                    text = "Invita Amico",
                                    onClick = onCopyFriendInvite,
                                    enabled = !copyingFriendInvite,
                                    loading = copyingFriendInvite,
                                    loadingText = "Preparazione invito...",
                                    minHeight = 50.dp,
                                )
                            } else {
                                Text(
                                    text = "Avvia la condivisione una volta per generare il Velox ID permanente e invitare amici.",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VeloxColors.TextMuted,
                                )
                            }
                        }
                    }
                }

                if (hostState.isRunning) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        color = VeloxColors.Obsidian,
                        border = BorderStroke(1.dp, VeloxColors.EmeraldBorder),
                    ) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 14.dp, vertical = 12.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = hostState.connectedClient?.let { "Connesso: $it" }
                                        ?: "In attesa del PC",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VeloxColors.Emerald,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                if (hostState.pairingCode.isNotEmpty()) {
                                    Text(
                                        text = "PIN: ${hostState.pairingCode}",
                                        style = MaterialTheme.typography.titleMedium,
                                        color = VeloxColors.Cyan,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                            Spacer(modifier = Modifier.width(8.dp))
                            OutlinedButton(
                                onClick = onCopyLink,
                                modifier = Modifier.heightIn(min = 44.dp),
                                shape = RoundedCornerShape(10.dp),
                                border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                            ) {
                                Text(
                                    text = "Copia Link",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VeloxColors.Cyan,
                                    maxLines = 1,
                                    softWrap = false,
                                )
                            }
                        }
                    }
                }

                if (shareError != null) {
                    Text(
                        text = shareError,
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.Rose,
                    )
                } else if (shareNotice != null) {
                    Text(
                        text = shareNotice,
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.Emerald,
                    )
                }

                if (hostState.isRunning) {
                    Button(
                        onClick = onStop,
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(54.dp),
                        shape = RoundedCornerShape(14.dp),
                        border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = VeloxColors.RoseContainer,
                            contentColor = VeloxColors.Rose,
                        ),
                    ) {
                        Text(
                            text = "Ferma Condivisione",
                            style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                        )
                    }
                } else {
                    VeloxGradientButton(
                        text = "Avvia Condivisione",
                        onClick = onStart,
                        enabled = canStart,
                        minHeight = 54.dp,
                    )
                }
            }
        }

        // 2. Compact Touch Control (Accessibility) Card
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(16.dp),
            color = VeloxColors.SlateSurface,
            border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 14.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "Controllo Touch da PC",
                        style = MaterialTheme.typography.titleSmall,
                        color = VeloxColors.TextPrimary,
                    )
                    Text(
                        text = when {
                            a11yActive -> "Attivo"
                            a11yEnabledInSettings -> "Abilitato (riavvia se non risponde)"
                            else -> "Necessario per cliccare dal PC"
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = if (a11yActive) VeloxColors.Emerald else VeloxColors.TextSecondary,
                    )
                }
                Spacer(modifier = Modifier.width(12.dp))
                if (a11yActive) {
                    SmallPill(
                        text = "ON",
                        dotColor = VeloxColors.Emerald,
                        bg = VeloxColors.EmeraldContainer,
                        border = VeloxColors.EmeraldBorder,
                        textColor = VeloxColors.Emerald,
                    )
                } else {
                    OutlinedButton(
                        onClick = onOpenAccessibility,
                        modifier = Modifier.heightIn(min = 44.dp),
                        shape = RoundedCornerShape(10.dp),
                        border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                    ) {
                        Text(
                            text = "Attiva",
                            style = MaterialTheme.typography.labelLarge,
                            color = VeloxColors.Cyan,
                            maxLines = 1,
                            softWrap = false,
                        )
                    }
                }
            }
        }

        // 3. Compact Permanent Personal Access Key Card
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(16.dp),
            color = VeloxColors.SlateSurface,
            border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(
                        modifier = Modifier.weight(1f),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        KeyLockIcon(
                            tint = if (personalKeySaved) VeloxColors.Emerald else VeloxColors.Cyan,
                            modifier = Modifier.size(16.dp),
                        )
                        Text(
                            text = "Chiave Personale",
                            style = MaterialTheme.typography.titleSmall,
                            color = VeloxColors.TextPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Spacer(modifier = Modifier.width(8.dp))
                    SmallPill(
                        text = if (personalKeySaved) "Attiva" else "Non impostata",
                        dotColor = if (personalKeySaved) VeloxColors.Emerald else VeloxColors.Amber,
                        bg = if (personalKeySaved) VeloxColors.EmeraldContainer else VeloxColors.AmberContainer,
                        border = if (personalKeySaved) VeloxColors.EmeraldBorder else VeloxColors.AmberBorder,
                        textColor = if (personalKeySaved) VeloxColors.Emerald else VeloxColors.Amber,
                    )
                }
                Text(
                    text = "Imposta la stessa chiave di Velox sul PC per collegarti sempre senza PIN.",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    OutlinedTextField(
                        value = personalKeyInput,
                        onValueChange = onPersonalKeyChange,
                        singleLine = true,
                        placeholder = { Text("Min. 4 caratteri") },
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                        keyboardActions = KeyboardActions(onDone = { onSavePersonalKey() }),
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(12.dp),
                        colors = veloxFieldColors(),
                    )
                    Button(
                        onClick = onSavePersonalKey,
                        modifier = Modifier.height(54.dp),
                        shape = RoundedCornerShape(12.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = VeloxColors.SlateElevated,
                            contentColor = VeloxColors.TextPrimary,
                        ),
                    ) {
                        Text("Salva")
                    }
                }
                if (keyError != null) {
                    Text(keyError, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Rose)
                } else if (keyNotice != null) {
                    Text(keyNotice, style = MaterialTheme.typography.bodySmall, color = VeloxColors.Emerald)
                }
            }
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
) {
    val target = remember(selectedProfile) { negotiatedProfileTarget(selectedProfile) }
    val codecLabel = if (selectedCodec == FfiCodec.HEVC) "HEVC" else "H.264"
    val summaryLabel = "${target.maxHeight}p · ${target.maxFps}fps · $codecLabel"
    val summaryHighlighted = selectedCodec == FfiCodec.HEVC || selectedProfile == FfiQualityProfile.LAN_ULTRA

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp),
        color = VeloxColors.SlateContainer,
        border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "Qualità",
                    style = MaterialTheme.typography.labelLarge,
                    color = VeloxColors.TextPrimary,
                    maxLines = 1,
                )
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = if (summaryHighlighted) VeloxColors.CyanContainer else VeloxColors.Obsidian,
                    border = BorderStroke(
                        width = 1.dp,
                        color = if (summaryHighlighted) VeloxColors.CyanBorder else VeloxColors.SlateBorderSubtle,
                    ),
                ) {
                    Text(
                        text = summaryLabel,
                        style = MaterialTheme.typography.labelSmall,
                        color = if (summaryHighlighted) VeloxColors.Cyan else VeloxColors.TextSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
                    )
                }
            }

            // Compact 2x2 segmented pill tray (zero overflow at 360dp)
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(12.dp),
                color = VeloxColors.Obsidian,
                border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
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
                            label = "Bilanciata",
                            selected = selectedProfile == FfiQualityProfile.BALANCED,
                            onClick = { onSelectProfile(FfiQualityProfile.BALANCED) },
                            modifier = Modifier.weight(1f),
                        )
                        SegmentedOptionPill(
                            label = "Ultra 1440p",
                            selected = selectedProfile == FfiQualityProfile.LAN_ULTRA,
                            onClick = { onSelectProfile(FfiQualityProfile.LAN_ULTRA) },
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(modifier = Modifier.widthIn(min = 50.dp)) {
                    Text(
                        text = "Codec",
                        style = MaterialTheme.typography.labelMedium,
                        color = VeloxColors.TextSecondary,
                        maxLines = 1,
                        softWrap = false,
                    )
                    if (selectedCodec == FfiCodec.HEVC) {
                        Text(
                            text = "H.265",
                            style = MaterialTheme.typography.labelSmall,
                            color = VeloxColors.Cyan,
                            maxLines = 1,
                            softWrap = false,
                        )
                    }
                }

                Surface(
                    modifier = Modifier.weight(1f),
                    shape = RoundedCornerShape(12.dp),
                    color = VeloxColors.Obsidian,
                    border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(3.dp),
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        listOf(
                            FfiCodec.H264 to "H.264",
                            FfiCodec.HEVC to "HEVC",
                        ).forEach { (codec, label) ->
                            SegmentedOptionPill(
                                label = label,
                                selected = selectedCodec == codec,
                                onClick = { onSelectCodec(codec) },
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }
                }
            }

            if (selectedCodec == FfiCodec.HEVC) {
                Text(
                    text = "HEVC (H.265) attivo · 35–45% più nitido a parità di banda 4G/Tailscale",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.CyanOnContainer,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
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
                    text = "Mostra Stats HUD (Enc/Dec/Net)",
                    style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.Medium),
                    color = VeloxColors.TextSecondary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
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
}

@Composable
private fun FriendRow(
    friend: SavedFriend,
    globalSignalingServer: String,
    isOnline: Boolean,
    selected: Boolean,
    canQuickConnect: Boolean,
    isConnecting: Boolean,
    onSelect: () -> Unit,
    onQuickConnect: () -> Unit,
    onRemove: () -> Unit,
) {
    val accessVisuals = friendAccessVisuals(friend.access)
    val routeBadges = remember(friend, globalSignalingServer) {
        friendRouteBadges(friend, globalSignalingServer)
    }
    val statusDotColor = when {
        routeBadges.isEmpty() -> VeloxColors.Amber
        isOnline -> VeloxColors.Emerald
        else -> VeloxColors.Cyan
    }

    Surface(
        onClick = onSelect,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 64.dp),
        shape = RoundedCornerShape(14.dp),
        color = if (selected) VeloxColors.CyanContainer.copy(alpha = 0.72f) else VeloxColors.SlateContainer,
        border = BorderStroke(
            width = if (selected) 1.5.dp else 1.dp,
            color = if (selected) VeloxColors.Cyan else VeloxColors.SlateBorderSubtle,
        ),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 10.dp, end = 6.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            DeviceAvatarBadge(
                isMobile = isMobileOs(friend.os),
                statusDotColor = statusDotColor,
                showHalo = isOnline,
                selected = selected,
            )

            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(3.dp),
            ) {
                Text(
                    text = friend.name,
                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                val friendTag = friend.userTag?.trim()?.takeIf { it.isNotEmpty() }
                if (friendTag != null) {
                    Text(
                        text = buildAnnotatedString {
                            withStyle(SpanStyle(color = VeloxColors.Cyan, fontWeight = FontWeight.SemiBold)) {
                                append(friendTag)
                            }
                            withStyle(SpanStyle(color = VeloxColors.TextMuted)) {
                                append(" · ")
                                append(friend.veloxId)
                            }
                        },
                        style = MaterialTheme.typography.labelSmall,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                } else {
                    Text(
                        text = friend.veloxId,
                        style = MaterialTheme.typography.labelSmall,
                        color = VeloxColors.TextMuted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                RouteBadgeStrip(
                    badges = routeBadges,
                    trailingAccess = accessVisuals,
                )
            }

            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                QuickConnectPlayButton(
                    enabled = canQuickConnect && routeBadges.isNotEmpty(),
                    connecting = isConnecting,
                    contentDesc = "Connetti a ${friend.name}",
                    onClick = onQuickConnect,
                )
                Surface(
                    onClick = onRemove,
                    modifier = Modifier
                        .size(44.dp)
                        .semantics { contentDescription = "Rimuovi ${friend.name}" },
                    shape = RoundedCornerShape(10.dp),
                    color = Color.Transparent,
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Text(
                            text = "✕",
                            style = MaterialTheme.typography.labelLarge,
                            color = VeloxColors.TextMuted,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun RouteBadgeStrip(
    badges: List<FriendRouteBadge>,
    trailingAccess: FriendAccessVisuals? = null,
) {
    Row(
        modifier = Modifier.horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (badges.isEmpty()) {
            Surface(
                shape = RoundedCornerShape(6.dp),
                color = VeloxColors.SlateElevated,
                border = BorderStroke(1.dp, VeloxColors.SlateBorder),
            ) {
                Text(
                    text = "Solo ID",
                    style = MaterialTheme.typography.labelSmall,
                    color = VeloxColors.TextMuted,
                    maxLines = 1,
                    softWrap = false,
                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                )
            }
        } else {
            badges.forEach { badge ->
                Surface(
                    shape = RoundedCornerShape(6.dp),
                    color = badge.bgColor,
                    border = BorderStroke(1.dp, badge.borderColor),
                ) {
                    Text(
                        text = badge.label,
                        style = MaterialTheme.typography.labelSmall,
                        color = badge.textColor,
                        maxLines = 1,
                        softWrap = false,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            }
        }
        if (trailingAccess != null) {
            Surface(
                shape = RoundedCornerShape(6.dp),
                color = trailingAccess.bgColor,
                border = BorderStroke(1.dp, trailingAccess.borderColor),
            ) {
                Text(
                    text = trailingAccess.label,
                    style = MaterialTheme.typography.labelSmall,
                    color = trailingAccess.textColor,
                    maxLines = 1,
                    softWrap = false,
                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                )
            }
        }
    }
}

@Composable
private fun UserTagProfileBar(
    userTag: String,
    showSetupHint: Boolean,
    onCopyTag: () -> Unit,
    onEditTag: () -> Unit,
    onDismissSetupHint: () -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(16.dp),
        color = VeloxColors.SlateSurface,
        border = BorderStroke(1.dp, VeloxColors.CyanBorder),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Surface(
                    onClick = onCopyTag,
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = 44.dp)
                        .semantics { contentDescription = "Copia il tuo tag Velox $userTag" },
                    shape = RoundedCornerShape(10.dp),
                    color = VeloxColors.CyanContainer.copy(alpha = 0.55f),
                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                        verticalArrangement = Arrangement.spacedBy(1.dp),
                    ) {
                        Text(
                            text = "IL TUO TAG · TOCCA PER COPIARE",
                            style = MaterialTheme.typography.labelSmall,
                            color = VeloxColors.TextSecondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            text = userTag,
                            style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                            color = VeloxColors.Cyan,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                Spacer(modifier = Modifier.width(8.dp))
                OutlinedButton(
                    onClick = onEditTag,
                    modifier = Modifier.heightIn(min = 44.dp),
                    shape = RoundedCornerShape(10.dp),
                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Text(
                        text = "Modifica",
                        style = MaterialTheme.typography.labelMedium,
                        color = VeloxColors.Cyan,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }

            if (showSetupHint) {
                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(10.dp),
                    color = VeloxColors.Obsidian,
                    border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 10.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text(
                            text = "Personalizza il tuo nome Velox per farti aggiungere dagli amici.",
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.TextSecondary,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                        Surface(
                            onClick = onDismissSetupHint,
                            modifier = Modifier
                                .size(44.dp)
                                .semantics { contentDescription = "Chiudi suggerimento username" },
                            shape = RoundedCornerShape(10.dp),
                            color = Color.Transparent,
                        ) {
                            Box(contentAlignment = Alignment.Center) {
                                Text(
                                    text = "✕",
                                    style = MaterialTheme.typography.labelLarge,
                                    color = VeloxColors.TextMuted,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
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
    val initialName = remember(currentTag) {
        currentTag.substringBefore('#', "").trim()
    }
    val currentCode = remember(currentTag) {
        currentTag.substringAfter('#', "").takeIf { it.length == 5 }
    }

    var usernameInput by remember { mutableStateOf(initialName) }
    var saving by remember { mutableStateOf(false) }
    var errorMessage by remember { mutableStateOf<String?>(null) }

    fun submitUsername() {
        if (saving) return
        val candidate = usernameInput.trim()
        if (candidate.length < 3) {
            errorMessage = "Inserisci uno username (3–24 caratteri)."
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
                        errorMessage = err.message?.takeIf { it.isNotBlank() }
                            ?: "Username non valido."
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
        shape = RoundedCornerShape(18.dp),
        title = {
            Text(
                text = "Personalizza il tuo Tag",
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextPrimary,
            )
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = if (currentCode != null) {
                        "Scegli il tuo Username. Il codice #$currentCode viene mantenuto se libero o rigenerato senza ripetizioni."
                    } else {
                        "Scegli il tuo Username Velox (lettere, numeri, '_' o '-', 3–24 caratteri)."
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
                    label = { Text("Username") },
                    placeholder = { Text("es. Cosmin") },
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
                shape = RoundedCornerShape(10.dp),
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
                    Text("Salva", style = MaterialTheme.typography.labelLarge)
                }
            }
        },
        dismissButton = {
            TextButton(
                onClick = onDismiss,
                enabled = !saving,
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text("Annulla", color = VeloxColors.TextSecondary)
            }
        },
    )
}

@Composable
private fun IncomingFriendRequestDialog(
    request: PendingIncomingFriendRequest,
    onAccept: () -> Unit,
    onReject: () -> Unit,
) {
    val safeTag = VeloxPrefs.sanitizeDisplayText(request.fromTag, 32) ?: request.fromVeloxId
    val safeName = VeloxPrefs.sanitizeDisplayText(request.fromName, 64) ?: safeTag
    val safeOs = VeloxPrefs.sanitizeDisplayText(request.fromOs, 24) ?: "windows"
    val safeRemote = VeloxPrefs.sanitizeDisplayText(request.remoteAddr, 64) ?: ""
    val safeCode = VeloxPrefs.sanitizeDisplayText(request.securityCode, 32) ?: ""

    AlertDialog(
        onDismissRequest = onReject,
        containerColor = VeloxColors.SlateSurface,
        titleContentColor = VeloxColors.TextPrimary,
        textContentColor = VeloxColors.TextSecondary,
        shape = RoundedCornerShape(18.dp),
        title = {
            Text(
                text = "Richiesta di amicizia",
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextPrimary,
            )
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = safeTag,
                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.Cyan,
                )
                Text(
                    text = "$safeName ($safeOs) · $safeRemote",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                )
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
                            text = "CODICE DI SICUREZZA",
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
        },
        confirmButton = {
            Button(
                onClick = onAccept,
                modifier = Modifier.heightIn(min = 44.dp),
                shape = RoundedCornerShape(10.dp),
                colors = ButtonDefaults.buttonColors(
                    containerColor = VeloxColors.Emerald,
                    contentColor = VeloxColors.Obsidian,
                ),
            ) {
                Text("Accetta", style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold))
            }
        },
        dismissButton = {
            TextButton(
                onClick = onReject,
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text("Rifiuta", color = VeloxColors.Rose)
            }
        },
    )
}

@Composable
private fun IncomingConnectionApprovalDialog(
    approval: PendingConnectionApproval,
    onDecision: (String) -> Unit,
) {
    val safeName = VeloxPrefs.sanitizeDisplayText(approval.clientName, 64) ?: "Dispositivo"
    val safeRemote = VeloxPrefs.sanitizeDisplayText(approval.remoteAddr, 64) ?: ""
    val safeHint = VeloxPrefs.sanitizeDisplayText(approval.securityHint, 128) ?: ""

    AlertDialog(
        onDismissRequest = { onDecision("deny") },
        containerColor = VeloxColors.SlateSurface,
        titleContentColor = VeloxColors.TextPrimary,
        textContentColor = VeloxColors.TextSecondary,
        shape = RoundedCornerShape(18.dp),
        title = {
            Text(
                text = "Richiesta di connessione",
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextPrimary,
            )
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = safeName,
                    style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.Cyan,
                )
                if (safeRemote.isNotBlank()) {
                    Text(
                        text = safeRemote,
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextSecondary,
                    )
                }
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
                        .heightIn(min = 44.dp),
                    shape = RoundedCornerShape(10.dp),
                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                ) {
                    Text("Solo vista (senza touch)", style = MaterialTheme.typography.labelLarge, color = VeloxColors.Cyan)
                }
            }
        },
        confirmButton = {
            Button(
                onClick = { onDecision("allow") },
                modifier = Modifier.heightIn(min = 44.dp),
                shape = RoundedCornerShape(10.dp),
                colors = ButtonDefaults.buttonColors(
                    containerColor = VeloxColors.Emerald,
                    contentColor = VeloxColors.Obsidian,
                ),
            ) {
                Text("Accetta", style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold))
            }
        },
        dismissButton = {
            TextButton(
                onClick = { onDecision("deny") },
                modifier = Modifier.heightIn(min = 44.dp),
            ) {
                Text("Rifiuta", color = VeloxColors.Rose)
            }
        },
    )
}

@Composable
private fun AddFriendDialog(
    localUserTag: String?,
    effectiveCertSha256: String?,
    localPhonePort: Int,
    cachedPeers: List<DiscoveredPeer>,
    globalSignalingServer: String,
    onDiscoverLocalIps: () -> List<String>,
    onDismiss: () -> Unit,
    onSaveFriend: (SavedFriend, InboundFriendSecret?, String?) -> Unit,
) {
    val context = LocalContext.current
    val dialogScope = rememberCoroutineScope()
    var rawCode by remember { mutableStateOf("") }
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

    LaunchedEffect(rawCode) {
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
            pairUriNotice = PAIR_LINK_IN_FRIEND_DIALOG_HINT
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
                    decodedFriend = res.friend
                    decodeError = null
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
            requestError = "Formato non valido. Usa Nome#12345 (es. Cosmin#48291)."
            return
        }
        if (!localUserTag.isNullOrBlank() && targetTag.equals(localUserTag, ignoreCase = true)) {
            requestError = "Non puoi aggiungere te stesso."
            return
        }

        sendJob?.cancel()
        isSendingRequest = true
        requestError = null
        requestStatusText = "Ricerca $targetTag..."

        sendJob = dialogScope.launch {
            try {
                val appCtx = context.applicationContext ?: context
                val senderCert = withContext(Dispatchers.IO) {
                    effectiveCertSha256?.trim()?.takeIf { it.length == 64 }
                        ?: VeloxPrefs.getOrCreateDeviceIdentitySha256(appCtx)
                }
                if (senderCert == null) {
                    requestError = "Certificato dispositivo non ancora pronto. Riprova tra un istante."
                    return@launch
                }
                val senderName = defaultDeviceUsername()
                val senderTag = localUserTag ?: withContext(Dispatchers.IO) {
                    VeloxPrefs.getOrCreateUserTag(appCtx, senderCert, senderName)
                }
                if (targetTag.equals(senderTag, ignoreCase = true)) {
                    requestError = "Non puoi aggiungere te stesso."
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
                    "In attesa di accettazione da $targetTag...\nCodice sicurezza: $mySecCode"
                } else {
                    "In attesa di accettazione da $targetTag..."
                }

                val senderVeloxId = withContext(Dispatchers.Default) { deriveVeloxId(senderCert) }
                val senderPort = (localPhonePort.takeIf { it in 1..65_535 } ?: 47_984).toUShort()
                val localIps = withContext(Dispatchers.IO) { onDiscoverLocalIps() }
                val senderTsIp = localIps.firstOrNull { isTailscaleCgnatIp(it) }
                val senderLanIp = localIps.firstOrNull { !isTailscaleCgnatIp(it) }
                val proposedSecret = withContext(Dispatchers.IO) { generateFriendSecretFfi() }

                suspend fun sendDirect(host: String, port: Int): FfiFriendRequestOutcome =
                    withContext(Dispatchers.IO) {
                        sendFriendRequestFfi(
                            host = host,
                            port = port.takeIf { it in 1..65_535 }?.toUShort() ?: 47_984.toUShort(),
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

                    if (!outcome.accepted && !matchedPeer.veloxActive && !isDeliberateFriendRejection(outcome.error)) {
                        requestStatusText = "Ricerca aggiornata per $targetTag..."
                        val freshPeer = TailscalePeerDiscovery.findPeerByUserTag(
                            context = appCtx,
                            targetTag = targetTag,
                            cachedPeers = emptyList(),
                        )
                        if (freshPeer != null && !freshPeer.ip.equals(matchedPeer.ip, ignoreCase = true)) {
                            matchedPeer = freshPeer
                            requestStatusText = waitingText
                            outcome = sendDirect(freshPeer.ip, freshPeer.port)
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
                    requestError = "$targetTag non trovato su LAN o Tailscale. Verifica che Velox sia aperto sull'altro dispositivo (oppure configura un server Signaling P2P)."
                    return@launch
                }

                val returnedFriend = outcome.friend
                if (outcome.accepted && returnedFriend != null) {
                    val baseFriend = returnedFriend.toSavedFriend()
                    val peerSnapshot = matchedPeer
                    val peerLan = peerSnapshot?.lanIp?.takeUnless { isTailscaleCgnatIp(it) }
                        ?: peerSnapshot?.ip?.takeUnless { isTailscaleCgnatIp(it) }
                    val peerTs = peerSnapshot?.ip?.takeIf { isTailscaleCgnatIp(it) }
                        ?: peerSnapshot?.lanIp?.takeIf { isTailscaleCgnatIp(it) }
                    val enrichedFriend = baseFriend.copy(
                        userTag = baseFriend.userTag ?: targetTag,
                        lanIp = baseFriend.lanIp ?: peerLan,
                        tailscaleIp = baseFriend.tailscaleIp ?: peerTs,
                        signalingServer = baseFriend.signalingServer
                            ?: globalSignalingServer.takeIf { it.isNotBlank() },
                    )
                    val displayTag = enrichedFriend.userTag ?: targetTag
                    // Security [B3]: NEVER copy remote peer's `outcome.access` into Android's own inbound grant.
                    // Always enforce `ask_approval` for inbound PC -> Phone control.
                    val inboundGrant = InboundFriendSecret(
                        veloxId = enrichedFriend.veloxId,
                        userTag = displayTag,
                        name = enrichedFriend.name,
                        secret = proposedSecret,
                        access = "ask_approval",
                    )
                    onSaveFriend(
                        enrichedFriend,
                        inboundGrant,
                        "✓ $displayTag aggiunto agli amici!",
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
        shape = RoundedCornerShape(18.dp),
        title = {
            Text(
                text = "Aggiungi Amico",
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextPrimary,
            )
        },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = "Inserisci il tag del tuo amico (es. Cosmin#48291) oppure incolla un codice velox://friend?...",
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
                    label = { Text("Tag amico (es. Cosmin#48291)") },
                    placeholder = { Text("Cosmin#48291") },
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
                                    "✓ ${legacy.userTag ?: legacy.name} aggiunto agli amici!",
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
                            clipboardHint = "Appunti vuoti o non accessibili."
                        }
                    },
                    enabled = !isSendingRequest,
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 44.dp),
                    shape = RoundedCornerShape(10.dp),
                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                ) {
                    Text(
                        text = "Incolla dagli appunti",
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
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        color = VeloxColors.AmberContainer,
                        border = BorderStroke(1.dp, VeloxColors.AmberBorder),
                    ) {
                        Text(
                            text = pairUriNotice.orEmpty(),
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.Amber,
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                        )
                    }
                }

                val preview = decodedFriend
                if (preview != null) {
                    val (badgeLabel, badgeTextColor, badgeBg, badgeBorder) = friendAccessVisuals(preview.access)
                    val previewRoutes = remember(preview, globalSignalingServer) {
                        friendRouteBadges(preview, globalSignalingServer)
                    }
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
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(
                                    text = preview.name,
                                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.SemiBold),
                                    color = VeloxColors.EmeraldOnContainer,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.weight(1f),
                                )
                                Spacer(modifier = Modifier.width(8.dp))
                                Surface(
                                    shape = RoundedCornerShape(999.dp),
                                    color = badgeBg,
                                    border = BorderStroke(1.dp, badgeBorder),
                                ) {
                                    Text(
                                        text = badgeLabel,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = badgeTextColor,
                                        maxLines = 1,
                                        softWrap = false,
                                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                                    )
                                }
                            }
                            Text(
                                text = listOfNotNull(preview.userTag, preview.veloxId, preview.os)
                                    .joinToString(" · "),
                                style = MaterialTheme.typography.labelMedium,
                                color = VeloxColors.Emerald,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            RouteBadgeStrip(badges = previewRoutes)
                        }
                    }
                } else if (requestError != null && !isSendingRequest) {
                    Text(
                        text = requestError.orEmpty(),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.Rose,
                    )
                } else if (decodeError != null && !isDecoding) {
                    Text(
                        text = decodeError.orEmpty(),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.Rose,
                    )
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
                                "✓ ${friend.userTag ?: friend.name} aggiunto agli amici!",
                            )
                        }
                    },
                    enabled = decodedFriend != null && !isDecoding && !isSendingRequest,
                    modifier = Modifier.heightIn(min = 44.dp),
                    shape = RoundedCornerShape(10.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VeloxColors.Cyan,
                        contentColor = VeloxColors.CyanDeep,
                        disabledContainerColor = VeloxColors.SlateElevated,
                        disabledContentColor = VeloxColors.TextMuted,
                    ),
                ) {
                    Text("Salva", style = MaterialTheme.typography.labelLarge)
                }
            } else {
                Button(
                    onClick = { submitTagFriendRequest() },
                    enabled = rawCode.trim().isNotEmpty() && !isSendingRequest && pairUriNotice == null,
                    modifier = Modifier.heightIn(min = 44.dp),
                    shape = RoundedCornerShape(10.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = VeloxColors.Cyan,
                        contentColor = VeloxColors.CyanDeep,
                        disabledContainerColor = VeloxColors.SlateElevated,
                        disabledContentColor = VeloxColors.TextMuted,
                    ),
                ) {
                    Text(
                        text = if (isSendingRequest) "Attesa..." else "Invia Richiesta",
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
                Text("Annulla", color = VeloxColors.TextSecondary)
            }
        },
    )
}

private data class FriendRouteBadge(
    val label: String,
    val textColor: Color,
    val bgColor: Color,
    val borderColor: Color,
)

private data class FriendAccessVisuals(
    val label: String,
    val textColor: Color,
    val bgColor: Color,
    val borderColor: Color,
)

private fun friendAccessVisuals(access: String): FriendAccessVisuals =
    when (access.trim().lowercase(Locale.US)) {
        "unattended" -> FriendAccessVisuals(
            label = "Libero",
            textColor = VeloxColors.Emerald,
            bgColor = VeloxColors.EmeraldContainer,
            borderColor = VeloxColors.EmeraldBorder,
        )

        "view_only", "viewonly" -> FriendAccessVisuals(
            label = "Vista",
            textColor = VeloxColors.CyanOnContainer,
            bgColor = VeloxColors.CyanContainer,
            borderColor = VeloxColors.CyanBorder,
        )

        else -> FriendAccessVisuals(
            label = "Conferma",
            textColor = VeloxColors.Amber,
            bgColor = VeloxColors.AmberContainer,
            borderColor = VeloxColors.AmberBorder,
        )
    }

@Composable
private fun PeerRow(
    peer: DiscoveredPeer,
    selected: Boolean,
    canQuickConnect: Boolean,
    isConnecting: Boolean,
    onSelect: () -> Unit,
    onQuickConnect: () -> Unit,
) {
    val isLive = peer.veloxActive || peer.online
    val dotColor = if (isLive) VeloxColors.Emerald else VeloxColors.TextMuted
    val peerBadges = remember(peer) { peerRouteBadges(peer) }

    Surface(
        onClick = onSelect,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 64.dp),
        shape = RoundedCornerShape(14.dp),
        color = if (selected) VeloxColors.CyanContainer.copy(alpha = 0.72f) else VeloxColors.SlateContainer,
        border = BorderStroke(
            width = if (selected) 1.5.dp else 1.dp,
            color = if (selected) VeloxColors.Cyan else VeloxColors.SlateBorderSubtle,
        ),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 10.dp, end = 8.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            DeviceAvatarBadge(
                isMobile = isMobileOs(peer.os),
                statusDotColor = dotColor,
                showHalo = isLive,
                selected = selected,
            )
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(3.dp),
            ) {
                Text(
                    text = peer.name,
                    style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                val peerTag = peer.userTag?.trim()?.takeIf { it.isNotEmpty() }
                if (peerTag != null) {
                    Text(
                        text = buildAnnotatedString {
                            withStyle(SpanStyle(color = VeloxColors.Cyan, fontWeight = FontWeight.SemiBold)) {
                                append(peerTag)
                            }
                            withStyle(SpanStyle(color = VeloxColors.TextSecondary)) {
                                append(" · ")
                                append(peer.ip)
                            }
                        },
                        style = MaterialTheme.typography.labelSmall,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                } else {
                    Text(
                        text = peer.ip,
                        style = MaterialTheme.typography.labelSmall,
                        color = VeloxColors.TextSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                RouteBadgeStrip(badges = peerBadges)
            }
            QuickConnectPlayButton(
                enabled = canQuickConnect && peer.ip.isNotBlank(),
                connecting = isConnecting,
                contentDesc = "Connetti a ${peer.name}",
                onClick = onQuickConnect,
            )
        }
    }
}

@Composable
private fun DeviceAvatarBadge(
    isMobile: Boolean,
    statusDotColor: Color,
    showHalo: Boolean,
    selected: Boolean,
) {
    Box(
        modifier = Modifier.size(38.dp),
        contentAlignment = Alignment.Center,
    ) {
        Surface(
            modifier = Modifier.size(38.dp),
            shape = RoundedCornerShape(11.dp),
            color = if (selected) VeloxColors.CyanContainer else VeloxColors.SlateElevated,
            border = BorderStroke(
                width = 1.dp,
                color = if (selected) VeloxColors.CyanBorder else VeloxColors.SlateBorder,
            ),
        ) {
            Box(contentAlignment = Alignment.Center) {
                DeviceOsIcon(
                    isMobile = isMobile,
                    tint = if (selected) VeloxColors.Cyan else VeloxColors.TextSecondary,
                    modifier = Modifier.size(20.dp),
                )
            }
        }
        Box(
            modifier = Modifier
                .align(Alignment.BottomEnd)
                .size(13.dp),
            contentAlignment = Alignment.Center,
        ) {
            if (showHalo) {
                Box(
                    modifier = Modifier
                        .size(13.dp)
                        .background(statusDotColor.copy(alpha = 0.28f), CircleShape),
                )
            }
            Box(
                modifier = Modifier
                    .size(8.dp)
                    .background(VeloxColors.Obsidian, CircleShape)
                    .padding(1.2.dp)
                    .background(statusDotColor, CircleShape),
            )
        }
    }
}

@Composable
private fun QuickConnectPlayButton(
    enabled: Boolean,
    connecting: Boolean,
    contentDesc: String,
    onClick: () -> Unit,
) {
    val activeStyle = enabled || connecting
    Surface(
        onClick = onClick,
        enabled = enabled && !connecting,
        modifier = Modifier
            .size(44.dp)
            .semantics { contentDescription = contentDesc },
        shape = RoundedCornerShape(12.dp),
        color = if (activeStyle) VeloxColors.CyanContainer else VeloxColors.SlateElevated,
        border = BorderStroke(
            width = 1.dp,
            color = if (activeStyle) VeloxColors.CyanBorder else VeloxColors.SlateBorderSubtle,
        ),
    ) {
        Box(contentAlignment = Alignment.Center) {
            if (connecting) {
                CircularProgressIndicator(
                    modifier = Modifier.size(16.dp),
                    strokeWidth = 2.dp,
                    color = VeloxColors.Cyan,
                )
            } else {
                PlayGlyphIcon(
                    tint = if (enabled) VeloxColors.Cyan else VeloxColors.TextMuted,
                    modifier = Modifier.size(14.dp),
                )
            }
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
    val pillShape = RoundedCornerShape(9.dp)
    val bgModifier = if (selected) {
        Modifier.background(
            brush = Brush.horizontalGradient(
                colors = listOf(ActiveCyanGradientStart, VeloxColors.CyanContainer),
            ),
        )
    } else {
        Modifier
    }
    Box(
        modifier = modifier
            .clip(pillShape)
            .then(bgModifier),
    ) {
        Surface(
            onClick = onClick,
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 44.dp),
            shape = pillShape,
            color = Color.Transparent,
            border = if (selected) BorderStroke(1.25.dp, VeloxColors.Cyan) else null,
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 8.dp),
                horizontalArrangement = Arrangement.Center,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (selected) {
                    Box(
                        modifier = Modifier
                            .size(5.dp)
                            .background(VeloxColors.Cyan, CircleShape),
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                }
                Text(
                    text = label,
                    style = MaterialTheme.typography.labelLarge.copy(
                        fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                    ),
                    color = if (selected) VeloxColors.Cyan else VeloxColors.TextSecondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

private fun Modifier.veloxAuroraBackground(): Modifier = this
    .background(VeloxColors.Obsidian)
    .drawBehind {
        if (size.width <= 0f || size.height <= 0f) return@drawBehind
        val cyanCenter = Offset(x = size.width * 0.12f, y = size.height * 0.04f)
        val cyanRadius = (size.width * 0.92f).coerceAtLeast(1f)
        drawRect(
            brush = Brush.radialGradient(
                colors = listOf(
                    VeloxColors.Cyan.copy(alpha = 0.11f),
                    VeloxColors.Cyan.copy(alpha = 0.03f),
                    Color.Transparent,
                ),
                center = cyanCenter,
                radius = cyanRadius,
            ),
        )
        val indigoCenter = Offset(x = size.width * 0.90f, y = size.height * 0.08f)
        val indigoRadius = (size.width * 0.85f).coerceAtLeast(1f)
        drawRect(
            brush = Brush.radialGradient(
                colors = listOf(
                    VeloxColors.Indigo.copy(alpha = 0.07f),
                    VeloxColors.Indigo.copy(alpha = 0.02f),
                    Color.Transparent,
                ),
                center = indigoCenter,
                radius = indigoRadius,
            ),
        )
    }

@Composable
private fun VeloxBrandMark(modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val radius = CornerRadius(w * 0.28f, h * 0.28f)
        drawRoundRect(
            brush = Brush.linearGradient(
                colors = listOf(VeloxColors.Cyan, VeloxColors.Sky),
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
        drawPath(path = boltPath, color = VeloxColors.CyanDeep)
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
private fun PlayGlyphIcon(
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val path = Path().apply {
            moveTo(w * 0.27f, h * 0.15f)
            lineTo(w * 0.87f, h * 0.50f)
            lineTo(w * 0.27f, h * 0.85f)
            close()
        }
        drawPath(path = path, color = tint)
    }
}

@Composable
private fun KeyLockIcon(
    tint: Color,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val stroke = (w * 0.11f).coerceAtLeast(1.4.dp.toPx())
        drawArc(
            color = tint,
            startAngle = 180f,
            sweepAngle = 180f,
            useCenter = false,
            topLeft = Offset(w * 0.28f, h * 0.12f),
            size = Size(w * 0.44f, h * 0.44f),
            style = Stroke(width = stroke, cap = StrokeCap.Round),
        )
        drawLine(
            color = tint,
            start = Offset(w * 0.28f, h * 0.34f),
            end = Offset(w * 0.28f, h * 0.46f),
            strokeWidth = stroke,
            cap = StrokeCap.Round,
        )
        drawLine(
            color = tint,
            start = Offset(w * 0.72f, h * 0.34f),
            end = Offset(w * 0.72f, h * 0.46f),
            strokeWidth = stroke,
            cap = StrokeCap.Round,
        )
        drawRoundRect(
            color = tint,
            topLeft = Offset(w * 0.18f, h * 0.45f),
            size = Size(w * 0.64f, h * 0.43f),
            cornerRadius = CornerRadius(w * 0.12f, w * 0.12f),
            style = Stroke(width = stroke, join = StrokeJoin.Round),
        )
        drawCircle(
            color = tint,
            radius = w * 0.08f,
            center = Offset(w * 0.50f, h * 0.66f),
        )
    }
}

private fun isMobileOs(os: String): Boolean {
    val lower = os.trim().lowercase(Locale.US)
    return "android" in lower || "ios" in lower || "phone" in lower || "mobile" in lower
}

private fun peerRouteBadges(peer: DiscoveredPeer): List<FriendRouteBadge> {
    val badges = ArrayList<FriendRouteBadge>(3)
    when {
        peer.veloxActive -> badges.add(
            FriendRouteBadge(
                label = "Velox",
                textColor = VeloxColors.Cyan,
                bgColor = VeloxColors.CyanContainer,
                borderColor = VeloxColors.CyanBorder,
            ),
        )

        peer.online -> badges.add(
            FriendRouteBadge(
                label = "Online",
                textColor = VeloxColors.Emerald,
                bgColor = VeloxColors.EmeraldContainer,
                borderColor = VeloxColors.EmeraldBorder,
            ),
        )

        else -> badges.add(
            FriendRouteBadge(
                label = "Offline",
                textColor = VeloxColors.TextMuted,
                bgColor = VeloxColors.SlateElevated,
                borderColor = VeloxColors.SlateBorderSubtle,
            ),
        )
    }
    val ipIsTailscale = isTailscaleCgnatIp(peer.ip)
    if (!peer.lanIp.isNullOrBlank() || (!ipIsTailscale && peer.ip.isNotBlank())) {
        badges.add(
            FriendRouteBadge(
                label = "LAN",
                textColor = VeloxColors.Emerald,
                bgColor = VeloxColors.EmeraldContainer,
                borderColor = VeloxColors.EmeraldBorder,
            ),
        )
    }
    if (ipIsTailscale) {
        badges.add(
            FriendRouteBadge(
                label = "TS",
                textColor = VeloxColors.Indigo,
                bgColor = VeloxColors.IndigoContainer,
                borderColor = VeloxColors.IndigoBorder,
            ),
        )
    }
    return badges
}

@Composable
private fun veloxFieldColors() = OutlinedTextFieldDefaults.colors(
    focusedBorderColor = VeloxColors.Cyan,
    unfocusedBorderColor = VeloxColors.SlateBorder,
    focusedContainerColor = VeloxColors.Obsidian,
    unfocusedContainerColor = VeloxColors.Obsidian,
    focusedTextColor = VeloxColors.TextPrimary,
    unfocusedTextColor = VeloxColors.TextPrimary,
    focusedLabelColor = VeloxColors.Cyan,
    unfocusedLabelColor = VeloxColors.TextSecondary,
    focusedPlaceholderColor = VeloxColors.TextMuted,
    unfocusedPlaceholderColor = VeloxColors.TextMuted,
)

private fun decodeFriendCodeSafe(uri: String): FriendCodeDecodeResult {
    val trimmed = uri.trim()
    if (trimmed.isEmpty()) {
        return FriendCodeDecodeResult.Error("Codice amico vuoto.")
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

private fun defaultDeviceUsername(): String =
    VeloxPrefs.sanitizeDisplayText(Build.MODEL, 64) ?: "VeloxAndroid"

private fun isDeliberateFriendRejection(error: String?): Boolean {
    val lower = error?.lowercase(Locale.US).orEmpty()
    return "rifiutat" in lower ||
        "rejected" in lower ||
        "denied" in lower ||
        "altra richiesta" in lower ||
        "rate limit" in lower ||
        "tropp" in lower
}

private fun friendlyFriendRequestError(raw: String?, targetTag: String): String {
    val trimmed = raw?.trim().orEmpty()
    val lower = trimmed.lowercase(Locale.US)
    return when {
        trimmed.isEmpty() -> "Richiesta rifiutata da $targetTag."
        "scadut" in lower || "approval timed out" in lower ->
            "Richiesta scaduta: nessuna risposta da $targetTag."
        "timed out" in lower || "timeout" in lower ->
            "$targetTag non raggiungibile (verifica che Velox sia attivo)."
        "not found" in lower || "non trovato" in lower ->
            "$targetTag non trovato sul server di signaling."
        "rate limit" in lower ->
            "Troppi tentativi: attendi qualche minuto prima di riprovare."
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
    port = port.toInt().takeIf { it in 1..65_535 } ?: 47_984,
    lanIp = lanIp?.trim()?.takeIf { it.isNotEmpty() },
    publicEndpoint = publicEndpoint?.trim()?.takeIf { it.isNotEmpty() },
    tailscaleIp = tailscaleIp?.trim()?.takeIf { it.isNotEmpty() },
    signalingServer = signalingServer?.trim()?.takeIf { it.isNotEmpty() },
    userTag = userTag?.trim()?.takeIf { it.isNotEmpty() },
)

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

private fun parseEndpointHostPort(rawEndpoint: String, fallbackPort: Int): Pair<String, Int>? {
    val safePort = fallbackPort.takeIf { it in 1..65_535 } ?: 47_984
    return extractHostAndPort(rawEndpoint, safePort.toString())
}

private fun hasAnyFriendEndpoint(friend: SavedFriend, globalSignalingServer: String): Boolean {
    if (friend.lanIp?.let { parseEndpointHostPort(it, friend.port) } != null) return true
    if (!friend.signalingServer.isNullOrBlank() || globalSignalingServer.isNotBlank()) return true
    if (friend.publicEndpoint?.let { parseEndpointHostPort(it, friend.port) } != null) return true
    if (friend.tailscaleIp?.let { parseEndpointHostPort(it, friend.port) } != null) return true
    return false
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

private fun friendRouteBadges(
    friend: SavedFriend,
    globalSignalingServer: String,
): List<FriendRouteBadge> {
    val badges = ArrayList<FriendRouteBadge>(4)
    if (!friend.lanIp.isNullOrBlank()) {
        badges.add(
            FriendRouteBadge(
                label = "LAN",
                textColor = VeloxColors.Emerald,
                bgColor = VeloxColors.EmeraldContainer,
                borderColor = VeloxColors.EmeraldBorder,
            ),
        )
    }
    if (!friend.signalingServer.isNullOrBlank() || globalSignalingServer.isNotBlank()) {
        badges.add(
            FriendRouteBadge(
                label = "P2P",
                textColor = VeloxColors.Cyan,
                bgColor = VeloxColors.CyanContainer,
                borderColor = VeloxColors.CyanBorder,
            ),
        )
    }
    if (!friend.publicEndpoint.isNullOrBlank()) {
        badges.add(
            FriendRouteBadge(
                label = "Pub",
                textColor = RoutePubText,
                bgColor = RoutePubContainer,
                borderColor = RoutePubBorder,
            ),
        )
    }
    if (!friend.tailscaleIp.isNullOrBlank()) {
        badges.add(
            FriendRouteBadge(
                label = "TS",
                textColor = VeloxColors.Indigo,
                bgColor = VeloxColors.IndigoContainer,
                borderColor = VeloxColors.IndigoBorder,
            ),
        )
    }
    return badges
}

private fun isTerminalAuthOrRejectionError(raw: String): Boolean {
    val lower = raw.lowercase(Locale.US)
    return "invalid pairing" in lower ||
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
    val fallbackPort = fallbackPortText.trim().toIntOrNull()?.takeIf { it in 1..65_535 } ?: 47984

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
        "invalid pairing" in lower -> "Chiave Personale o PIN errati."
        "rate limit" in lower || "too many failed" in lower -> "Troppi tentativi: attendi 30 secondi."
        "approval timed out" in lower -> "Richiesta di approvazione scaduta sull'host."
        "another approval prompt" in lower -> "Un'altra richiesta di approvazione è già attiva sull'host."
        "access denied" in lower || "rejected" in lower || "denied" in lower ->
            "Connessione rifiutata dall'host."
        "timed out" in lower || "timeout" in lower -> "Dispositivo non raggiungibile (controlla IP e Velox attivo)."
        "certificate" in lower || "fingerprint" in lower -> "Certificato TLS diverso: rimuovi TLS Pin o copia il link nuovo."
        else -> raw
    }
}

@Preview(showBackground = true, widthDp = 390, heightDp = 820)
@Composable
private fun ConnectMinimalPreview() {
    VeloxTheme {
        ConnectScreen(
            initialDiagnostics = CoreDiagnostics(true, "0.15.0", 1, 1120, 47984, null),
            initialLocalIps = listOf("100.123.217.67"),
            initialAccessibilityEnabled = true,
            initialUserTag = "Cosmin#48291",
            initialFriends = listOf(
                SavedFriend(
                    veloxId = "VLX-4F9A-82C1",
                    name = "DESKTOP-RTX3090",
                    certSha256 = "a".repeat(64),
                    friendSecret = "preview-secret",
                    access = "unattended",
                    os = "windows",
                    port = 47984,
                    lanIp = "192.168.1.10",
                    publicEndpoint = "203.0.113.10:47984",
                    tailscaleIp = "100.70.188.79",
                    signalingServer = "sig.velox.example:47985",
                    userTag = "StudioPC#90123",
                ),
            ),
            initialPeers = listOf(
                DiscoveredPeer(
                    name = "DESKTOP-RTX3090",
                    ip = "100.70.188.79",
                    lanIp = "192.168.1.10",
                    os = "windows",
                    port = 47984,
                    online = true,
                    veloxActive = true,
                    userTag = "StudioPC#90123",
                ),
            ),
        )
    }
}
