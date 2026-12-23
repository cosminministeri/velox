package com.velox.remote.ui

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.provider.Settings
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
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
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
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
import androidx.compose.material3.Text
import androidx.compose.material3.TextFieldColors
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.velox.remote.bridge.CoreDiagnostics
import com.velox.remote.bridge.SelfTestResult
import com.velox.remote.bridge.VeloxBridge
import com.velox.remote.host.NetworkAddressProbe
import com.velox.remote.host.VeloxAccessibilityService
import com.velox.remote.host.VeloxScreenHostService
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxTheme
import java.util.Locale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private const val DEFAULT_PORT_FALLBACK = "47984"
private const val SELF_TEST_PAYLOAD_BYTES = 65_536
private const val MODE_CONNECT = 0
private const val MODE_SHARE_PHONE = 1

private sealed interface DiagnosticsUiState {
    data object Loading : DiagnosticsUiState
    data class Loaded(val diagnostics: CoreDiagnostics) : DiagnosticsUiState
    data class Error(val diagnostics: CoreDiagnostics) : DiagnosticsUiState
}

private enum class RemoteInputStatus {
    ACTIVE,
    ENABLED_RESTART,
    NOT_ENABLED,
}

private val SelfTestResultSaver: Saver<SelfTestResult?, Any> = listSaver<SelfTestResult?, Any?>(
    save = { result ->
        if (result == null) {
            emptyList()
        } else {
            listOf(
                result.ok,
                result.fragmentCount,
                result.bytesVerified,
                result.requestedBytes,
                result.elapsedMs,
                result.summary,
                result.errorMessage,
            )
        }
    },
    restore = ::restoreSelfTestResult,
)

private fun restoreSelfTestResult(saved: List<Any?>): SelfTestResult? {
    if (saved.size < 7) return null
    val ok = saved[0] as? Boolean ?: return null
    val fragmentCount = saved[1] as? Int ?: return null
    val bytesVerified = saved[2] as? Int ?: return null
    val requestedBytes = saved[3] as? Int ?: return null
    val elapsedMs = saved[4] as? Double ?: return null
    val summary = saved[5] as? String ?: return null
    val errorMessage = saved[6] as? String
    return SelfTestResult(
        ok = ok,
        fragmentCount = fragmentCount,
        bytesVerified = bytesVerified,
        requestedBytes = requestedBytes,
        elapsedMs = elapsedMs,
        summary = summary,
        errorMessage = errorMessage,
    )
}

@Composable
fun ConnectScreen(
    initialDiagnostics: CoreDiagnostics? = null,
    onLoadDiagnostics: () -> CoreDiagnostics = { VeloxBridge.loadDiagnostics() },
    onRunSelfTest: (Int) -> SelfTestResult = { bytes -> VeloxBridge.runSelfTest(bytes) },
    initialLocalIps: List<String>? = null,
    onDiscoverLocalIps: () -> List<String> = { NetworkAddressProbe.discoverLocalIpv4Addresses() },
    initialAccessibilityEnabled: Boolean? = null,
    initialModeIndex: Int = MODE_CONNECT,
) {
    var selectedMode by rememberSaveable {
        mutableIntStateOf(initialModeIndex.coerceIn(MODE_CONNECT, MODE_SHARE_PHONE))
    }

    var retryCounter by remember { mutableIntStateOf(0) }
    var diagnosticsState by remember(initialDiagnostics) {
        mutableStateOf<DiagnosticsUiState>(
            when {
                initialDiagnostics == null -> DiagnosticsUiState.Loading
                initialDiagnostics.loaded -> DiagnosticsUiState.Loaded(initialDiagnostics)
                else -> DiagnosticsUiState.Error(initialDiagnostics)
            },
        )
    }

    LaunchedEffect(initialDiagnostics, retryCounter) {
        if (initialDiagnostics != null && retryCounter == 0) return@LaunchedEffect
        diagnosticsState = DiagnosticsUiState.Loading
        val loaded = withContext(Dispatchers.IO) {
            onLoadDiagnostics()
        }
        diagnosticsState = if (loaded.loaded) {
            DiagnosticsUiState.Loaded(loaded)
        } else {
            DiagnosticsUiState.Error(loaded)
        }
    }

    var hostIp by rememberSaveable { mutableStateOf("") }
    var portText by rememberSaveable { mutableStateOf(DEFAULT_PORT_FALLBACK) }
    var portEdited by rememberSaveable { mutableStateOf(false) }

    val loadedDiagnostics = (diagnosticsState as? DiagnosticsUiState.Loaded)?.diagnostics
    LaunchedEffect(loadedDiagnostics) {
        if (loadedDiagnostics != null && loadedDiagnostics.loaded && !portEdited) {
            val nativePort = loadedDiagnostics.defaultPort
            if (nativePort in 1..65_535) {
                portText = nativePort.toString()
            }
        }
    }

    val hostUdpPort = loadedDiagnostics
        ?.defaultPort
        ?.takeIf { it in 1..65_535 }
        ?.toString()
        ?: DEFAULT_PORT_FALLBACK

    var localIps by remember(initialLocalIps) { mutableStateOf(initialLocalIps.orEmpty()) }
    var hasProbedIps by remember(initialLocalIps) { mutableStateOf(initialLocalIps != null) }
    var isProbingIps by remember { mutableStateOf(false) }
    var ipRefreshCounter by remember(initialLocalIps) { mutableIntStateOf(0) }
    var lastProbedRefreshCounter by remember(initialLocalIps) { mutableIntStateOf(0) }

    LaunchedEffect(selectedMode, initialLocalIps, ipRefreshCounter) {
        if (selectedMode != MODE_SHARE_PHONE) return@LaunchedEffect
        if (hasProbedIps && ipRefreshCounter == lastProbedRefreshCounter) return@LaunchedEffect
        val targetRefreshCounter = ipRefreshCounter
        isProbingIps = true
        try {
            localIps = withContext(Dispatchers.IO) {
                onDiscoverLocalIps()
            }
            hasProbedIps = true
            lastProbedRefreshCounter = targetRefreshCounter
        } finally {
            isProbingIps = false
        }
    }

    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val isAccessibilityConnected by VeloxAccessibilityService.isConnected.collectAsState()
    val isScreenHostRunning by VeloxScreenHostService.isRunning.collectAsState()
    var isAccessibilityEnabledInSettings by remember(initialAccessibilityEnabled) {
        mutableStateOf(initialAccessibilityEnabled ?: false)
    }
    var resumeCounter by remember { mutableIntStateOf(0) }
    var isOpeningSettings by remember { mutableStateOf(false) }
    var settingsLaunchError by remember { mutableStateOf<String?>(null) }

    DisposableEffect(lifecycleOwner, initialAccessibilityEnabled) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                isOpeningSettings = false
                settingsLaunchError = null
                if (initialAccessibilityEnabled == null) {
                    resumeCounter += 1
                }
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
        }
    }

    LaunchedEffect(context, initialAccessibilityEnabled, isAccessibilityConnected, resumeCounter) {
        if (initialAccessibilityEnabled != null) {
            isAccessibilityEnabledInSettings = initialAccessibilityEnabled
            return@LaunchedEffect
        }
        val appContext = context.applicationContext ?: context
        isAccessibilityEnabledInSettings = withContext(Dispatchers.IO) {
            VeloxAccessibilityService.isEnabledInSettings(appContext)
        }
    }

    val remoteInputStatus = when {
        isAccessibilityConnected -> RemoteInputStatus.ACTIVE
        isAccessibilityEnabledInSettings -> RemoteInputStatus.ENABLED_RESTART
        else -> RemoteInputStatus.NOT_ENABLED
    }

    val refreshLocalIps: () -> Unit = {
        if (!isProbingIps) {
            ipRefreshCounter += 1
        }
    }

    val openAccessibilitySettings: () -> Unit = {
        if (!isOpeningSettings) {
            isOpeningSettings = true
            settingsLaunchError = null
            val intent = Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS).apply {
                addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
                if (context !is Activity) {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
            }
            try {
                context.startActivity(intent)
            } catch (_: ActivityNotFoundException) {
                isOpeningSettings = false
                settingsLaunchError = "Accessibility settings are unavailable on this device."
            } catch (_: SecurityException) {
                isOpeningSettings = false
                settingsLaunchError = "Unable to open Accessibility settings on this device."
            }
        }
    }

    var isTesting by remember { mutableStateOf(false) }
    var selfTestResult by rememberSaveable(stateSaver = SelfTestResultSaver) {
        mutableStateOf<SelfTestResult?>(null)
    }

    val scope = rememberCoroutineScope()

    val retryDiagnosticsLoad: () -> Unit = {
        if (diagnosticsState is DiagnosticsUiState.Error) {
            diagnosticsState = DiagnosticsUiState.Loading
            retryCounter += 1
        }
    }

    val runSelfTest: () -> Unit = {
        if (!isTesting && diagnosticsState is DiagnosticsUiState.Loaded) {
            isTesting = true
            scope.launch {
                try {
                    selfTestResult = withContext(Dispatchers.Default) {
                        onRunSelfTest(SELF_TEST_PAYLOAD_BYTES)
                    }
                } finally {
                    isTesting = false
                }
            }
        }
    }

    val onHostIpChange: (String) -> Unit = { raw ->
        hostIp = raw.replace("\r", "").replace("\n", "")
    }

    val onPortTextChange: (String) -> Unit = { raw ->
        portEdited = true
        portText = raw.filter { it in '0'..'9' }.take(5)
    }

    val trimmedHost = hostIp.trim()
    val hostError = remember(trimmedHost) {
        validateHostInput(trimmedHost)
    }

    val parsedPort = portText.toIntOrNull()
    val isPortValid = parsedPort != null && parsedPort in 1..65_535
    val portError = remember(portText, isPortValid) {
        when {
            portText.isEmpty() -> "Port is required (1–65535)"
            !isPortValid -> "Port must be between 1 and 65535"
            else -> null
        }
    }

    Scaffold(
        modifier = Modifier.fillMaxSize(),
        containerColor = MaterialTheme.colorScheme.background,
        contentWindowInsets = WindowInsets.safeDrawing,
    ) { innerPadding ->
        BoxWithConstraints(
            modifier = Modifier
                .fillMaxSize()
                .padding(innerPadding)
                .consumeWindowInsets(innerPadding),
        ) {
            val isWideLayout = maxWidth >= 720.dp
            val fontScale = LocalDensity.current.fontScale
            val stackInputFields = maxWidth < 420.dp
            val stackEndpointTiles = if (isWideLayout) {
                maxWidth < 932.dp || fontScale >= 1.3f
            } else {
                maxWidth < 420.dp || fontScale >= 1.3f
            }

            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp, vertical = 20.dp),
                contentAlignment = Alignment.TopCenter,
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .widthIn(max = if (isWideLayout) 1040.dp else 560.dp),
                    verticalArrangement = Arrangement.spacedBy(18.dp),
                ) {
                    VeloxHeader(
                        diagnosticsState = diagnosticsState,
                        onRetryClick = retryDiagnosticsLoad,
                    )

                    DualModeSelector(
                        selectedMode = selectedMode,
                        onSelectMode = { mode -> selectedMode = mode },
                    )

                    if (selectedMode == MODE_CONNECT) {
                        if (isWideLayout) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(16.dp),
                                verticalAlignment = Alignment.Top,
                            ) {
                                DirectLanConnectionCard(
                                    hostIp = hostIp,
                                    onHostIpChange = onHostIpChange,
                                    hostError = hostError,
                                    portText = portText,
                                    onPortTextChange = onPortTextChange,
                                    portError = portError,
                                    stackInputFields = false,
                                    modifier = Modifier.weight(1f),
                                )

                                NativeDiagnosticsCard(
                                    diagnosticsState = diagnosticsState,
                                    isTesting = isTesting,
                                    selfTestResult = selfTestResult,
                                    onRunSelfTestClick = runSelfTest,
                                    modifier = Modifier.weight(1f),
                                )
                            }
                        } else {
                            DirectLanConnectionCard(
                                hostIp = hostIp,
                                onHostIpChange = onHostIpChange,
                                hostError = hostError,
                                portText = portText,
                                onPortTextChange = onPortTextChange,
                                portError = portError,
                                stackInputFields = stackInputFields,
                                modifier = Modifier.fillMaxWidth(),
                            )

                            NativeDiagnosticsCard(
                                diagnosticsState = diagnosticsState,
                                isTesting = isTesting,
                                selfTestResult = selfTestResult,
                                onRunSelfTestClick = runSelfTest,
                                modifier = Modifier.fillMaxWidth(),
                            )
                        }
                    } else {
                        PhoneHostCard(
                            localIps = localIps,
                            isProbingIps = isProbingIps || !hasProbedIps,
                            hostUdpPort = hostUdpPort,
                            remoteInputStatus = remoteInputStatus,
                            isOpeningSettings = isOpeningSettings,
                            isScreenHostRunning = isScreenHostRunning,
                            settingsLaunchError = settingsLaunchError,
                            isWideLayout = isWideLayout,
                            stackEndpointTiles = stackEndpointTiles,
                            onRefreshIpsClick = refreshLocalIps,
                            onOpenAccessibilitySettingsClick = openAccessibilitySettings,
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun DualModeSelector(
    selectedMode: Int,
    onSelectMode: (Int) -> Unit,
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
                .selectableGroup()
                .padding(4.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            ModeSegmentTab(
                label = "Connect",
                selected = selectedMode == MODE_CONNECT,
                onClick = { onSelectMode(MODE_CONNECT) },
                modifier = Modifier.weight(1f),
            )
            ModeSegmentTab(
                label = "Share Phone",
                selected = selectedMode == MODE_SHARE_PHONE,
                onClick = { onSelectMode(MODE_SHARE_PHONE) },
                modifier = Modifier.weight(1f),
            )
        }
    }
}

@Composable
private fun ModeSegmentTab(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        selected = selected,
        onClick = onClick,
        modifier = modifier
            .heightIn(min = 48.dp)
            .semantics { role = Role.Tab },
        shape = RoundedCornerShape(10.dp),
        color = if (selected) VeloxColors.CyanContainer else Color.Transparent,
        contentColor = if (selected) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
        border = if (selected) BorderStroke(1.dp, VeloxColors.CyanBorder) else null,
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 12.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge.copy(
                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                ),
                color = if (selected) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
                textAlign = TextAlign.Center,
                softWrap = true,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun PhoneHostCard(
    localIps: List<String>,
    isProbingIps: Boolean,
    hostUdpPort: String,
    remoteInputStatus: RemoteInputStatus,
    isOpeningSettings: Boolean,
    isScreenHostRunning: Boolean,
    settingsLaunchError: String?,
    isWideLayout: Boolean,
    stackEndpointTiles: Boolean,
    onRefreshIpsClick: () -> Unit,
    onOpenAccessibilitySettingsClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    VeloxCard(modifier = modifier) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = "This Device (Phone Host)",
                    style = MaterialTheme.typography.titleMedium,
                    color = VeloxColors.TextPrimary,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = "Rootless Android Host · MediaProjection + Accessibility",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            Spacer(modifier = Modifier.width(8.dp))

            if (isScreenHostRunning) {
                StatusBadge(
                    label = "ACTIVE",
                    textColor = VeloxColors.Emerald,
                    containerColor = VeloxColors.EmeraldContainer,
                    borderColor = VeloxColors.EmeraldBorder,
                )
            } else {
                StatusBadge(
                    label = "PHASE 2",
                    textColor = VeloxColors.Amber,
                    containerColor = VeloxColors.AmberContainer,
                    borderColor = VeloxColors.AmberBorder,
                )
            }
        }

        if (isWideLayout) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalAlignment = Alignment.Top,
            ) {
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    PhoneHostEndpointSection(
                        localIps = localIps,
                        isProbingIps = isProbingIps,
                        hostUdpPort = hostUdpPort,
                        stackEndpointTiles = stackEndpointTiles,
                        onRefreshIpsClick = onRefreshIpsClick,
                    )
                    ScreenCaptureReadinessSection(
                        isScreenHostRunning = isScreenHostRunning,
                    )
                }

                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    RemoteInputSection(
                        remoteInputStatus = remoteInputStatus,
                        isOpeningSettings = isOpeningSettings,
                        settingsLaunchError = settingsLaunchError,
                        onOpenAccessibilitySettingsClick = onOpenAccessibilitySettingsClick,
                    )
                    RootlessAndroidNote()
                }
            }
        } else {
            PhoneHostEndpointSection(
                localIps = localIps,
                isProbingIps = isProbingIps,
                hostUdpPort = hostUdpPort,
                stackEndpointTiles = stackEndpointTiles,
                onRefreshIpsClick = onRefreshIpsClick,
            )

            RemoteInputSection(
                remoteInputStatus = remoteInputStatus,
                isOpeningSettings = isOpeningSettings,
                settingsLaunchError = settingsLaunchError,
                onOpenAccessibilitySettingsClick = onOpenAccessibilitySettingsClick,
            )

            ScreenCaptureReadinessSection(
                isScreenHostRunning = isScreenHostRunning,
            )

            RootlessAndroidNote()
        }
    }
}

@Composable
private fun PhoneHostEndpointSection(
    localIps: List<String>,
    isProbingIps: Boolean,
    hostUdpPort: String,
    stackEndpointTiles: Boolean,
    onRefreshIpsClick: () -> Unit,
) {
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = "Host LAN Endpoint",
                    style = MaterialTheme.typography.titleSmall,
                    color = VeloxColors.TextPrimary,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = "Enter this IP & UDP port from a Windows PC or Android client",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            Spacer(modifier = Modifier.width(8.dp))

            OutlinedButton(
                onClick = onRefreshIpsClick,
                enabled = !isProbingIps,
                modifier = Modifier
                    .heightIn(min = 48.dp)
                    .widthIn(min = 48.dp),
                shape = RoundedCornerShape(10.dp),
                border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp),
                colors = ButtonDefaults.outlinedButtonColors(
                    containerColor = VeloxColors.Obsidian,
                    contentColor = VeloxColors.CyanOnContainer,
                    disabledContainerColor = VeloxColors.Obsidian,
                    disabledContentColor = VeloxColors.TextSecondary,
                ),
            ) {
                if (isProbingIps) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(14.dp),
                        strokeWidth = 2.dp,
                        color = VeloxColors.Cyan,
                    )
                    Spacer(modifier = Modifier.width(8.dp))
                }
                Text(
                    text = "Refresh",
                    style = MaterialTheme.typography.labelLarge,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        if (stackEndpointTiles) {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                LocalIpTile(
                    localIps = localIps,
                    isProbingIps = isProbingIps,
                    modifier = Modifier.fillMaxWidth(),
                )
                MetricTile(
                    label = "HOST UDP PORT",
                    value = hostUdpPort,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        } else {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(IntrinsicSize.Min),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                LocalIpTile(
                    localIps = localIps,
                    isProbingIps = isProbingIps,
                    modifier = Modifier
                        .weight(1.75f)
                        .fillMaxHeight(),
                )
                MetricTile(
                    label = "HOST UDP PORT",
                    value = hostUdpPort,
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight(),
                )
            }
        }
    }
}

@Composable
private fun LocalIpTile(
    localIps: List<String>,
    isProbingIps: Boolean,
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(10.dp),
        color = VeloxColors.SlateContainer,
        border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 10.dp, vertical = 9.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                text = if (localIps.size > 1) "LOCAL LAN IPS" else "LOCAL LAN IP",
                style = MaterialTheme.typography.labelSmall,
                color = VeloxColors.TextMuted,
                softWrap = true,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )

            when {
                isProbingIps -> {
                    Text(
                        text = "Detecting LAN IP…",
                        style = MaterialTheme.typography.labelMedium,
                        color = VeloxColors.CyanOnContainer,
                        softWrap = true,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                localIps.isEmpty() -> {
                    Text(
                        text = "No active LAN IPv4",
                        style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                        color = VeloxColors.Amber,
                        softWrap = true,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                else -> {
                    val displayedIps = localIps.take(4)
                    displayedIps.forEachIndexed { index, ip ->
                        Text(
                            text = ip,
                            style = MaterialTheme.typography.labelMedium.copy(
                                fontWeight = if (index == 0) FontWeight.SemiBold else FontWeight.Medium,
                            ),
                            color = if (index == 0) VeloxColors.TextPrimary else VeloxColors.TextSecondary,
                            softWrap = true,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    if (localIps.size > 4) {
                        Text(
                            text = "+${localIps.size - 4} more interface(s)",
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.TextMuted,
                            softWrap = true,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun RemoteInputSection(
    remoteInputStatus: RemoteInputStatus,
    isOpeningSettings: Boolean,
    settingsLaunchError: String?,
    onOpenAccessibilitySettingsClick: () -> Unit,
) {
    val isActive = remoteInputStatus == RemoteInputStatus.ACTIVE
    val cardBorderColor = when (remoteInputStatus) {
        RemoteInputStatus.ACTIVE -> VeloxColors.EmeraldBorder
        RemoteInputStatus.ENABLED_RESTART -> VeloxColors.AmberBorder
        RemoteInputStatus.NOT_ENABLED -> VeloxColors.SlateBorderSubtle
    }
    val badgeLabel = when (remoteInputStatus) {
        RemoteInputStatus.ACTIVE -> "Active"
        RemoteInputStatus.ENABLED_RESTART -> "Enabled (Restart)"
        RemoteInputStatus.NOT_ENABLED -> "Not Enabled"
    }
    val badgeTextColor = if (isActive) VeloxColors.Emerald else VeloxColors.Amber
    val badgeContainerColor = if (isActive) VeloxColors.EmeraldContainer else VeloxColors.AmberContainer
    val badgeBorderColor = if (isActive) VeloxColors.EmeraldBorder else VeloxColors.AmberBorder
    val descriptionText = when (remoteInputStatus) {
        RemoteInputStatus.ACTIVE ->
            "Velox Remote Input is active and ready to inject touch gestures when Phone Host starts."
        RemoteInputStatus.ENABLED_RESTART ->
            "Velox Remote Input is enabled in Android Settings, but the service is not connected. Toggle it off and on in Accessibility Settings to reconnect."
        RemoteInputStatus.NOT_ENABLED ->
            "Enable Velox Remote Input in Android Accessibility Settings to allow PC touch and navigation control."
    }

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
        color = VeloxColors.Obsidian,
        border = BorderStroke(
            width = 1.dp,
            color = cardBorderColor,
        ),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = "Remote Input (Accessibility Service)",
                        style = MaterialTheme.typography.titleSmall,
                        color = VeloxColors.TextPrimary,
                        softWrap = true,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = "Rootless touch, swipe & Back/Home/Recents",
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextSecondary,
                        softWrap = true,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                Spacer(modifier = Modifier.width(8.dp))

                StatusBadge(
                    label = badgeLabel,
                    textColor = badgeTextColor,
                    containerColor = badgeContainerColor,
                    borderColor = badgeBorderColor,
                )
            }

            Text(
                text = descriptionText,
                style = MaterialTheme.typography.bodySmall,
                color = VeloxColors.TextSecondary,
            )

            OutlinedButton(
                onClick = onOpenAccessibilitySettingsClick,
                enabled = !isOpeningSettings,
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 48.dp),
                shape = RoundedCornerShape(10.dp),
                border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp),
                colors = ButtonDefaults.outlinedButtonColors(
                    containerColor = if (isActive) {
                        VeloxColors.SlateContainer
                    } else {
                        VeloxColors.CyanContainer
                    },
                    contentColor = VeloxColors.CyanOnContainer,
                    disabledContainerColor = VeloxColors.SlateContainer,
                    disabledContentColor = VeloxColors.TextSecondary,
                ),
            ) {
                Text(
                    text = "Open Accessibility Settings",
                    style = MaterialTheme.typography.labelLarge,
                    textAlign = TextAlign.Center,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            if (!settingsLaunchError.isNullOrBlank()) {
                Text(
                    text = settingsLaunchError,
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.Rose,
                )
            }
        }
    }
}

@Composable
private fun ScreenCaptureReadinessSection(
    isScreenHostRunning: Boolean,
) {
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(12.dp),
            color = VeloxColors.Obsidian,
            border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(
                        modifier = Modifier.weight(1f),
                        verticalArrangement = Arrangement.spacedBy(2.dp),
                    ) {
                        Text(
                            text = "Screen Capture",
                            style = MaterialTheme.typography.titleSmall,
                            color = VeloxColors.TextPrimary,
                            softWrap = true,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            text = "MediaProjection + Hardware H.264/HEVC",
                            style = MaterialTheme.typography.bodySmall,
                            color = VeloxColors.TextSecondary,
                            softWrap = true,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }

                    Spacer(modifier = Modifier.width(8.dp))

                    StatusBadge(
                        label = if (isScreenHostRunning) "Active" else "PHASE 2",
                        textColor = if (isScreenHostRunning) VeloxColors.Emerald else VeloxColors.Amber,
                        containerColor = if (isScreenHostRunning) {
                            VeloxColors.EmeraldContainer
                        } else {
                            VeloxColors.AmberContainer
                        },
                        borderColor = if (isScreenHostRunning) {
                            VeloxColors.EmeraldBorder
                        } else {
                            VeloxColors.AmberBorder
                        },
                    )
                }

                Text(
                    text = "Android 14/15 mediaProjection foreground service is ready for Phase 2 hardware encoding over QUIC.",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                )
            }
        }

        Button(
            onClick = {},
            enabled = false,
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp),
            shape = RoundedCornerShape(12.dp),
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            colors = ButtonDefaults.buttonColors(
                disabledContainerColor = VeloxColors.SlateElevated,
                disabledContentColor = VeloxColors.TextSecondary,
            ),
        ) {
            Text(
                text = "Start Phone Host · Available in Phase 2",
                style = MaterialTheme.typography.labelLarge,
                textAlign = TextAlign.Center,
                softWrap = true,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun RootlessAndroidNote() {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(10.dp),
        color = VeloxColors.Obsidian,
        border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
    ) {
        Text(
            text = "Rootless Android note: Android displays a system screen-share consent prompt when hosting starts. Protected apps using FLAG_SECURE (banking, password managers) remain hidden by Android OS.",
            style = MaterialTheme.typography.bodySmall,
            color = VeloxColors.TextSecondary,
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
        )
    }
}

@Composable
private fun VeloxHeader(
    diagnosticsState: DiagnosticsUiState,
    onRetryClick: () -> Unit,
) {
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = "Velox",
                    style = MaterialTheme.typography.headlineMedium,
                    color = VeloxColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = "Native Low-Latency Remote Desktop",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            Spacer(modifier = Modifier.width(12.dp))

            StatusBadge(
                label = "PHASE 1",
                textColor = VeloxColors.Cyan,
                containerColor = VeloxColors.CyanContainer,
                borderColor = VeloxColors.CyanBorder,
            )
        }

        NativeStatusPill(
            diagnosticsState = diagnosticsState,
            onRetryClick = onRetryClick,
        )
    }
}

@Composable
private fun NativeStatusPill(
    diagnosticsState: DiagnosticsUiState,
    onRetryClick: () -> Unit,
) {
    val containerColor = when (diagnosticsState) {
        DiagnosticsUiState.Loading -> VeloxColors.CyanContainer
        is DiagnosticsUiState.Loaded -> VeloxColors.EmeraldContainer
        is DiagnosticsUiState.Error -> VeloxColors.RoseContainer
    }
    val borderColor = when (diagnosticsState) {
        DiagnosticsUiState.Loading -> VeloxColors.CyanBorder
        is DiagnosticsUiState.Loaded -> VeloxColors.EmeraldBorder
        is DiagnosticsUiState.Error -> VeloxColors.RoseBorder
    }

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp),
        color = containerColor,
        border = BorderStroke(1.dp, borderColor),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            when (diagnosticsState) {
                DiagnosticsUiState.Loading -> {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(14.dp),
                            strokeWidth = 2.dp,
                            color = VeloxColors.Cyan,
                        )
                        Text(
                            text = "Loading Rust Core FFI…",
                            style = MaterialTheme.typography.labelMedium,
                            color = VeloxColors.CyanOnContainer,
                            softWrap = true,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }

                is DiagnosticsUiState.Loaded -> {
                    val diagnostics = diagnosticsState.diagnostics
                    val normalizedVersion = diagnostics.coreVersion.removePrefix("v").removePrefix("V")
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(8.dp)
                                .clip(CircleShape)
                                .background(VeloxColors.Emerald),
                        )
                        Text(
                            text = "Rust Core v$normalizedVersion · Proto v${diagnostics.protocolVersion} · MTU ${diagnostics.maxPayload}B",
                            style = MaterialTheme.typography.labelMedium,
                            color = VeloxColors.EmeraldOnContainer,
                            softWrap = true,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }

                is DiagnosticsUiState.Error -> {
                    val diagnostics = diagnosticsState.diagnostics
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(8.dp)
                                .clip(CircleShape)
                                .background(VeloxColors.Rose),
                        )
                        Text(
                            text = "Rust Core FFI Unavailable",
                            style = MaterialTheme.typography.labelMedium,
                            color = VeloxColors.RoseOnContainer,
                            softWrap = true,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f),
                        )
                    }

                    if (!diagnostics.errorMessage.isNullOrBlank()) {
                        Text(
                            text = diagnostics.errorMessage,
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            color = VeloxColors.Rose,
                            maxLines = 3,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }

                    OutlinedButton(
                        onClick = onRetryClick,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 48.dp),
                        shape = RoundedCornerShape(10.dp),
                        border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp),
                        colors = ButtonDefaults.outlinedButtonColors(
                            containerColor = VeloxColors.Obsidian,
                            contentColor = VeloxColors.RoseOnContainer,
                        ),
                    ) {
                        Text(
                            text = "Retry Loading Native Core",
                            style = MaterialTheme.typography.labelLarge,
                            textAlign = TextAlign.Center,
                            softWrap = true,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun DirectLanConnectionCard(
    hostIp: String,
    onHostIpChange: (String) -> Unit,
    hostError: String?,
    portText: String,
    onPortTextChange: (String) -> Unit,
    portError: String?,
    stackInputFields: Boolean,
    modifier: Modifier = Modifier,
) {
    val focusManager = LocalFocusManager.current
    val fieldColors = OutlinedTextFieldDefaults.colors(
        focusedBorderColor = VeloxColors.Cyan,
        unfocusedBorderColor = VeloxColors.SlateBorder,
        errorBorderColor = VeloxColors.Rose,
        focusedLabelColor = VeloxColors.Cyan,
        unfocusedLabelColor = VeloxColors.TextSecondary,
        errorLabelColor = VeloxColors.Rose,
        focusedTextColor = VeloxColors.TextPrimary,
        unfocusedTextColor = VeloxColors.TextPrimary,
        errorTextColor = VeloxColors.TextPrimary,
        cursorColor = VeloxColors.Cyan,
        errorCursorColor = VeloxColors.Rose,
        focusedContainerColor = VeloxColors.Obsidian,
        unfocusedContainerColor = VeloxColors.Obsidian,
        errorContainerColor = VeloxColors.Obsidian,
        focusedSupportingTextColor = VeloxColors.TextSecondary,
        unfocusedSupportingTextColor = VeloxColors.TextSecondary,
        errorSupportingTextColor = VeloxColors.Rose,
    )

    VeloxCard(modifier = modifier) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = "Direct LAN Connection",
                    style = MaterialTheme.typography.titleMedium,
                    color = VeloxColors.TextPrimary,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = "Windows PC or Android Host · QUIC UDP",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            Spacer(modifier = Modifier.width(8.dp))

            StatusBadge(
                label = "PHASE 2",
                textColor = VeloxColors.Amber,
                containerColor = VeloxColors.AmberContainer,
                borderColor = VeloxColors.AmberBorder,
            )
        }

        if (stackInputFields) {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                HostIpField(
                    value = hostIp,
                    onValueChange = onHostIpChange,
                    errorText = hostError,
                    onNext = { focusManager.moveFocus(FocusDirection.Next) },
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
                PortField(
                    value = portText,
                    onValueChange = onPortTextChange,
                    errorText = portError,
                    onDone = { focusManager.clearFocus() },
                    colors = fieldColors,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        } else {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalAlignment = Alignment.Top,
            ) {
                HostIpField(
                    value = hostIp,
                    onValueChange = onHostIpChange,
                    errorText = hostError,
                    onNext = { focusManager.moveFocus(FocusDirection.Next) },
                    colors = fieldColors,
                    modifier = Modifier.weight(1.75f),
                )
                PortField(
                    value = portText,
                    onValueChange = onPortTextChange,
                    errorText = portError,
                    onDone = { focusManager.clearFocus() },
                    colors = fieldColors,
                    modifier = Modifier.weight(1f),
                )
            }
        }

        Button(
            onClick = {},
            enabled = false,
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp),
            shape = RoundedCornerShape(12.dp),
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            colors = ButtonDefaults.buttonColors(
                disabledContainerColor = VeloxColors.SlateElevated,
                disabledContentColor = VeloxColors.TextSecondary,
            ),
        ) {
            Text(
                text = "Start LAN Stream · Available in Phase 2",
                style = MaterialTheme.typography.labelLarge,
                textAlign = TextAlign.Center,
                softWrap = true,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }

        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(10.dp),
            color = VeloxColors.Obsidian,
            border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
        ) {
            Text(
                text = "Connect to a Windows PC or another Android Host over LAN. Phase 2 enables zero-copy hardware H.264/HEVC streaming over QUIC datagrams to MediaCodec SurfaceView.",
                style = MaterialTheme.typography.bodySmall,
                color = VeloxColors.TextSecondary,
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            )
        }
    }
}

@Composable
private fun NativeDiagnosticsCard(
    diagnosticsState: DiagnosticsUiState,
    isTesting: Boolean,
    selfTestResult: SelfTestResult?,
    onRunSelfTestClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val loadedDiagnostics = (diagnosticsState as? DiagnosticsUiState.Loaded)?.diagnostics
    val isLoading = diagnosticsState is DiagnosticsUiState.Loading
    val isLoaded = loadedDiagnostics != null

    val badgeLabel = when (diagnosticsState) {
        DiagnosticsUiState.Loading -> "LOADING"
        is DiagnosticsUiState.Loaded -> "READY"
        is DiagnosticsUiState.Error -> "OFFLINE"
    }
    val badgeTextColor = when (diagnosticsState) {
        DiagnosticsUiState.Loading -> VeloxColors.Cyan
        is DiagnosticsUiState.Loaded -> VeloxColors.Emerald
        is DiagnosticsUiState.Error -> VeloxColors.Rose
    }
    val badgeContainerColor = when (diagnosticsState) {
        DiagnosticsUiState.Loading -> VeloxColors.CyanContainer
        is DiagnosticsUiState.Loaded -> VeloxColors.EmeraldContainer
        is DiagnosticsUiState.Error -> VeloxColors.RoseContainer
    }
    val badgeBorderColor = when (diagnosticsState) {
        DiagnosticsUiState.Loading -> VeloxColors.CyanBorder
        is DiagnosticsUiState.Loaded -> VeloxColors.EmeraldBorder
        is DiagnosticsUiState.Error -> VeloxColors.RoseBorder
    }

    VeloxCard(modifier = modifier) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = "Native FFI Diagnostics",
                    style = MaterialTheme.typography.titleMedium,
                    color = VeloxColors.TextPrimary,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = "UniFFI · libvelox_core_ffi.so (arm64-v8a)",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            Spacer(modifier = Modifier.width(8.dp))

            StatusBadge(
                label = badgeLabel,
                textColor = badgeTextColor,
                containerColor = badgeContainerColor,
                borderColor = badgeBorderColor,
            )
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .height(IntrinsicSize.Min),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            MetricTile(
                label = "PROTO",
                value = when {
                    loadedDiagnostics != null -> "v${loadedDiagnostics.protocolVersion}"
                    isLoading -> "…"
                    else -> "—"
                },
                modifier = Modifier
                    .weight(1f)
                    .fillMaxHeight(),
            )
            MetricTile(
                label = "MTU",
                value = when {
                    loadedDiagnostics != null -> "${loadedDiagnostics.maxPayload}B"
                    isLoading -> "…"
                    else -> "—"
                },
                modifier = Modifier
                    .weight(1f)
                    .fillMaxHeight(),
            )
            MetricTile(
                label = "PORT",
                value = when {
                    loadedDiagnostics != null -> "${loadedDiagnostics.defaultPort}"
                    isLoading -> "…"
                    else -> "—"
                },
                modifier = Modifier
                    .weight(1f)
                    .fillMaxHeight(),
            )
        }

        Button(
            onClick = onRunSelfTestClick,
            enabled = isLoaded && !isTesting,
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 48.dp),
            shape = RoundedCornerShape(12.dp),
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            colors = ButtonDefaults.buttonColors(
                containerColor = VeloxColors.Cyan,
                contentColor = VeloxColors.CyanDeep,
                disabledContainerColor = VeloxColors.SlateElevated,
                disabledContentColor = VeloxColors.TextSecondary,
            ),
        ) {
            if (isLoading || isTesting) {
                CircularProgressIndicator(
                    modifier = Modifier.size(18.dp),
                    strokeWidth = 2.dp,
                    color = VeloxColors.Cyan,
                )
                Spacer(modifier = Modifier.width(10.dp))
                Text(
                    text = if (isLoading) "Loading Native Core…" else "Running Packetizer Self-Test…",
                    style = MaterialTheme.typography.labelLarge,
                    textAlign = TextAlign.Center,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            } else {
                Text(
                    text = "Run Packetizer Self-Test (64 KB)",
                    style = MaterialTheme.typography.labelLarge,
                    textAlign = TextAlign.Center,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }

        if (selfTestResult != null) {
            SelfTestResultPanel(result = selfTestResult)
        } else {
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(10.dp),
                color = VeloxColors.Obsidian,
                border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
            ) {
                Text(
                    text = "Executes Rust MTU fragmentation and full-frame reassembly verification across JNI on Dispatchers.Default.",
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                )
            }
        }
    }
}

@Composable
private fun SelfTestResultPanel(result: SelfTestResult) {
    val accent = if (result.ok) VeloxColors.Emerald else VeloxColors.Rose
    val container = if (result.ok) VeloxColors.EmeraldContainer else VeloxColors.RoseContainer
    val border = if (result.ok) VeloxColors.EmeraldBorder else VeloxColors.RoseBorder
    val formattedLatency = String.format(Locale.US, "%.2f ms", result.elapsedMs)

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
        color = VeloxColors.Obsidian,
        border = BorderStroke(1.dp, border),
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
                StatusBadge(
                    label = if (result.ok) "SELF-TEST PASS" else "SELF-TEST FAIL",
                    textColor = accent,
                    containerColor = container,
                    borderColor = border,
                )
                Spacer(modifier = Modifier.width(8.dp))
                val payloadLabel = if (result.requestedBytes >= 1024 && result.requestedBytes % 1024 == 0) {
                    "${result.requestedBytes / 1024} KB"
                } else {
                    "${result.requestedBytes} B"
                }
                Text(
                    text = "$payloadLabel JNI Round-Trip",
                    style = MaterialTheme.typography.labelSmall,
                    color = VeloxColors.TextSecondary,
                    textAlign = TextAlign.End,
                    softWrap = true,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
            }

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(IntrinsicSize.Min),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                MetricTile(
                    label = "FRAGMENTS",
                    value = result.fragmentCount.toString(),
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight(),
                )
                MetricTile(
                    label = "VERIFIED",
                    value = formatByteCount(result.bytesVerified),
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight(),
                )
                MetricTile(
                    label = "LATENCY",
                    value = formattedLatency,
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxHeight(),
                )
            }

            if (result.summary.isNotBlank() || !result.errorMessage.isNullOrBlank()) {
                HorizontalDivider(color = VeloxColors.SlateBorderSubtle)
                Text(
                    text = result.errorMessage ?: result.summary,
                    style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                    color = if (result.ok) VeloxColors.TextSecondary else VeloxColors.Rose,
                )
            }
        }
    }
}

@Composable
private fun VeloxCard(
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(18.dp),
        color = VeloxColors.SlateSurface,
        border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            content()
        }
    }
}

@Composable
private fun MetricTile(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(10.dp),
        color = VeloxColors.SlateContainer,
        border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp, vertical = 9.dp),
            verticalArrangement = Arrangement.spacedBy(3.dp),
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall,
                color = VeloxColors.TextMuted,
                softWrap = true,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = value,
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                color = VeloxColors.TextPrimary,
                softWrap = true,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun StatusBadge(
    label: String,
    textColor: Color,
    containerColor: Color,
    borderColor: Color,
) {
    Surface(
        shape = RoundedCornerShape(8.dp),
        color = containerColor,
        border = BorderStroke(1.dp, borderColor),
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = textColor,
            textAlign = TextAlign.Center,
            softWrap = true,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
        )
    }
}

@Composable
private fun HostIpField(
    value: String,
    onValueChange: (String) -> Unit,
    errorText: String?,
    onNext: () -> Unit,
    colors: TextFieldColors,
    modifier: Modifier = Modifier,
) {
    OutlinedTextField(
        value = value,
        onValueChange = onValueChange,
        modifier = modifier,
        label = { Text("Host IP") },
        placeholder = {
            Text(
                text = "192.168.1.x",
                color = VeloxColors.TextMuted,
                fontFamily = FontFamily.Monospace,
            )
        },
        isError = errorText != null,
        supportingText = errorText?.let { message ->
            {
                Text(
                    text = message,
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.Rose,
                )
            }
        },
        singleLine = true,
        textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
        keyboardOptions = KeyboardOptions(
            keyboardType = KeyboardType.Ascii,
            imeAction = ImeAction.Next,
        ),
        keyboardActions = KeyboardActions(onNext = { onNext() }),
        shape = RoundedCornerShape(12.dp),
        colors = colors,
    )
}

@Composable
private fun PortField(
    value: String,
    onValueChange: (String) -> Unit,
    errorText: String?,
    onDone: () -> Unit,
    colors: TextFieldColors,
    modifier: Modifier = Modifier,
) {
    OutlinedTextField(
        value = value,
        onValueChange = onValueChange,
        modifier = modifier,
        label = { Text("Port") },
        placeholder = {
            Text(
                text = "UDP",
                color = VeloxColors.TextMuted,
                fontFamily = FontFamily.Monospace,
            )
        },
        isError = errorText != null,
        supportingText = errorText?.let { message ->
            {
                Text(
                    text = message,
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.Rose,
                )
            }
        },
        singleLine = true,
        textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
        keyboardOptions = KeyboardOptions(
            keyboardType = KeyboardType.Number,
            imeAction = ImeAction.Done,
        ),
        keyboardActions = KeyboardActions(onDone = { onDone() }),
        shape = RoundedCornerShape(12.dp),
        colors = colors,
    )
}

private fun validateHostInput(trimmedHost: String): String? {
    if (trimmedHost.isEmpty()) return null
    if (trimmedHost.any { it.isWhitespace() }) {
        return "Host address cannot contain spaces"
    }
    if (trimmedHost.startsWith('[') || trimmedHost.endsWith(']')) {
        if (!trimmedHost.startsWith('[') || !trimmedHost.endsWith(']') || trimmedHost.length <= 2) {
            return "Enter a valid bracketed IPv6 address (e.g. [::1])"
        }
        val inner = trimmedHost.substring(1, trimmedHost.length - 1)
        return if (isValidIpv6(inner)) {
            null
        } else {
            "Enter a valid IPv6 address (e.g. [::1] or [fe80::1%wlan0])"
        }
    }
    if (trimmedHost.contains(':')) {
        return if (isValidIpv6(trimmedHost)) {
            null
        } else {
            "Enter a valid IPv6 address (e.g. ::1 or fe80::1%wlan0)"
        }
    }
    if (trimmedHost.all { it in '0'..'9' || it == '.' }) {
        return if (isValidIpv4(trimmedHost)) {
            null
        } else {
            "Enter a valid IPv4 address (octets 0–255)"
        }
    }
    return if (isValidHostname(trimmedHost)) {
        null
    } else {
        "Enter a valid IPv4/IPv6 address or hostname"
    }
}

private fun isValidIpv4(host: String): Boolean {
    val parts = host.split('.')
    if (parts.size != 4) return false
    return parts.all { part ->
        if (part.isEmpty() || part.length > 3) return@all false
        if (part.length > 1 && part[0] == '0') return@all false
        if (!part.all { it in '0'..'9' }) return@all false
        val octet = part.toIntOrNull() ?: return@all false
        octet in 0..255
    }
}

private fun isValidIpv6(input: String): Boolean {
    if (input.isEmpty()) return false
    val percentIdx = input.indexOf('%')
    val address = if (percentIdx != -1) {
        if (input.indexOf('%', percentIdx + 1) != -1) return false
        val zoneId = input.substring(percentIdx + 1)
        if (zoneId.isEmpty() || !zoneId.all { isZoneIdChar(it) }) return false
        input.substring(0, percentIdx)
    } else {
        input
    }

    if (address.isEmpty() || !address.contains(':') || address.contains(":::")) return false

    val doubleColonIdx = address.indexOf("::")
    val leftGroups: List<String>
    val rightGroups: List<String>

    if (doubleColonIdx != -1) {
        if (address.indexOf("::", doubleColonIdx + 2) != -1) return false
        val leftPart = address.substring(0, doubleColonIdx)
        val rightPart = address.substring(doubleColonIdx + 2)
        if (leftPart.startsWith(':') || leftPart.endsWith(':') ||
            rightPart.startsWith(':') || rightPart.endsWith(':')
        ) {
            return false
        }
        leftGroups = if (leftPart.isEmpty()) emptyList() else leftPart.split(':')
        rightGroups = if (rightPart.isEmpty()) emptyList() else rightPart.split(':')
    } else {
        if (address.startsWith(':') || address.endsWith(':')) return false
        leftGroups = address.split(':')
        rightGroups = emptyList()
    }

    var totalHextets = 0
    val hasTrailingIpv4 = if (doubleColonIdx != -1) {
        rightGroups.isNotEmpty() && rightGroups.last().contains('.')
    } else {
        leftGroups.isNotEmpty() && leftGroups.last().contains('.')
    }

    val leftToCheck = if (hasTrailingIpv4 && doubleColonIdx == -1) {
        if (!isValidIpv4(leftGroups.last())) return false
        totalHextets += 2
        leftGroups.dropLast(1)
    } else {
        leftGroups
    }

    val rightToCheck = if (hasTrailingIpv4 && doubleColonIdx != -1) {
        if (!isValidIpv4(rightGroups.last())) return false
        totalHextets += 2
        rightGroups.dropLast(1)
    } else {
        rightGroups
    }

    for (group in leftToCheck) {
        if (!isHexGroup(group)) return false
        totalHextets += 1
    }
    for (group in rightToCheck) {
        if (!isHexGroup(group)) return false
        totalHextets += 1
    }

    return if (doubleColonIdx != -1) {
        totalHextets <= 7
    } else {
        totalHextets == 8
    }
}

private fun isHexGroup(group: String): Boolean {
    if (group.length !in 1..4) return false
    return group.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }
}

private fun isZoneIdChar(ch: Char): Boolean {
    return ch in '0'..'9' || ch in 'a'..'z' || ch in 'A'..'Z' ||
        ch == '-' || ch == '_' || ch == '.' || ch == '~'
}

private fun isValidHostname(host: String): Boolean {
    if (host.length !in 1..253) return false
    if (host.startsWith('.') || host.endsWith('.')) return false
    val labels = host.split('.')
    if (labels.any { it.isEmpty() }) return false
    for (label in labels) {
        if (label.length !in 1..63) return false
        if (!isAsciiAlphanumeric(label.first()) || !isAsciiAlphanumeric(label.last())) {
            return false
        }
        if (!label.all { isAsciiAlphanumeric(it) || it == '-' }) {
            return false
        }
    }
    if (labels.size > 1 && labels.last().all { it in '0'..'9' }) {
        return false
    }
    return true
}

private fun isAsciiAlphanumeric(ch: Char): Boolean {
    return ch in '0'..'9' || ch in 'a'..'z' || ch in 'A'..'Z'
}

private fun formatByteCount(bytes: Int): String = String.format(Locale.US, "%,d B", bytes)

@Preview(showBackground = true, backgroundColor = 0xFF0B0F17, widthDp = 412, heightDp = 892)
@Composable
private fun ConnectScreenPortraitPreview() {
    VeloxTheme {
        ConnectScreen(
            initialDiagnostics = CoreDiagnostics(
                loaded = true,
                coreVersion = "0.1.0",
                protocolVersion = 1,
                maxPayload = 1180,
                defaultPort = 47_984,
                errorMessage = null,
            ),
            initialLocalIps = listOf("192.168.1.42"),
            initialAccessibilityEnabled = true,
            onRunSelfTest = { bytes ->
                SelfTestResult(
                    ok = true,
                    fragmentCount = 56,
                    bytesVerified = bytes,
                    requestedBytes = bytes,
                    elapsedMs = 0.42,
                    summary = "Verified 56 fragments (65536 bytes)",
                )
            },
        )
    }
}

@Preview(showBackground = true, backgroundColor = 0xFF0B0F17, widthDp = 412, heightDp = 892)
@Composable
private fun SharePhonePortraitPreview() {
    VeloxTheme {
        ConnectScreen(
            initialDiagnostics = CoreDiagnostics(
                loaded = true,
                coreVersion = "0.1.0",
                protocolVersion = 1,
                maxPayload = 1180,
                defaultPort = 47_984,
                errorMessage = null,
            ),
            initialLocalIps = listOf("192.168.1.42", "100.88.12.5"),
            initialAccessibilityEnabled = false,
            initialModeIndex = MODE_SHARE_PHONE,
        )
    }
}

@Preview(showBackground = true, backgroundColor = 0xFF0B0F17, widthDp = 892, heightDp = 412)
@Composable
private fun ConnectScreenLandscapePreview() {
    VeloxTheme {
        ConnectScreen(
            initialDiagnostics = CoreDiagnostics(
                loaded = false,
                coreVersion = "unavailable",
                protocolVersion = 0,
                maxPayload = 0,
                defaultPort = 0,
                errorMessage = "UnsatisfiedLinkError: dlopen failed: library \"libvelox_core_ffi.so\" not found",
            ),
            initialLocalIps = emptyList(),
            initialAccessibilityEnabled = false,
            onRunSelfTest = { bytes ->
                SelfTestResult(
                    ok = false,
                    fragmentCount = 0,
                    bytesVerified = 0,
                    requestedBytes = bytes,
                    elapsedMs = 0.05,
                    summary = "Native self-test execution failed",
                    errorMessage = "UnsatisfiedLinkError: libvelox_core_ffi.so not loaded",
                )
            },
        )
    }
}
