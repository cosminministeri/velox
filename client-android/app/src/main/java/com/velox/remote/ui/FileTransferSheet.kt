package com.velox.remote.ui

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
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.velox.remote.ffi.FfiFileTransferStatus
import com.velox.remote.ffi.FfiRemoteDirEntry
import com.velox.remote.ffi.FfiRemoteDirListing
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.FluentGlassFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxCtaGradient
import java.util.Locale

private val SheetBg = VeloxColors.GlassBase.copy(alpha = 0.96f)
private val SheetCardBg = VeloxColors.GlassBase.copy(alpha = 0.80f)

/**
 * Midnight Obsidian + Electric Cyan modal sheet for bidirectional Ag-Sync file & project transfers
 * and live remote PC filesystem browsing.
 *
 * Uses a single unified [LazyColumn] with adaptive compact spacing when `screenHeightDp < 500`
 * so smartphone landscape screens (360–410dp height) never clip the remote file list or progress UI.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FileTransferSheet(
    transferStatus: FfiFileTransferStatus,
    remoteDirListing: FfiRemoteDirListing?,
    remoteDirLoading: Boolean,
    smartExclude: Boolean,
    onSmartExcludeChange: (Boolean) -> Unit,
    onPickFiles: () -> Unit,
    onPickProjectFolder: () -> Unit,
    onNavigateRemoteDir: (String) -> Unit,
    onPullRemotePath: (String, Boolean) -> Unit,
    onCancelTransfer: () -> Unit,
    onDismissTransferStatus: () -> Unit,
    onOpenReceivedFolder: (String?) -> Unit,
    onDismiss: () -> Unit,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    var selectedTab by rememberSaveable { mutableIntStateOf(0) }
    val containerHeightDp = with(LocalDensity.current) {
        LocalWindowInfo.current.containerSize.height.toDp()
    }
    val isCompactHeight = containerHeightDp < 500.dp

    LaunchedEffect(selectedTab, remoteDirListing, remoteDirLoading) {
        if (selectedTab == 1 && remoteDirListing == null && !remoteDirLoading) {
            onNavigateRemoteDir("")
        }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = SheetBg,
        contentColor = VeloxColors.TextPrimary,
        scrimColor = Color.Black.copy(alpha = 0.65f),
        shape = RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
        dragHandle = if (isCompactHeight) {
            {
                Box(
                    modifier = Modifier
                        .padding(top = 8.dp, bottom = 4.dp)
                        .size(width = 36.dp, height = 4.dp)
                        .clip(CircleShape)
                        .background(VeloxColors.GlassBorderTop),
                )
            }
        } else {
            {
                Box(
                    modifier = Modifier
                        .padding(top = 12.dp, bottom = 8.dp)
                        .size(width = 40.dp, height = 4.dp)
                        .clip(CircleShape)
                        .background(VeloxColors.GlassBorderTop),
                )
            }
        },
    ) {
        val verticalGap = if (isCompactHeight) 8.dp else 12.dp
        val currentPath = remoteDirListing?.currentPath.orEmpty()
        val parentPath = remoteDirListing?.parentPath

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding(),
            contentPadding = PaddingValues(
                start = 16.dp,
                end = 16.dp,
                top = if (isCompactHeight) 2.dp else 4.dp,
                bottom = if (isCompactHeight) 12.dp else 18.dp,
            ),
            verticalArrangement = Arrangement.spacedBy(verticalGap),
        ) {
            // Header
            item(key = "header") {
                val closePanelDesc = tr("Chiudi pannello file")
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = tr("Ag-Sync · File & Progetti"),
                            style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                            color = VeloxColors.TextPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        if (!isCompactHeight) {
                            Text(
                                text = tr("Trasferimento bidirezionale QUIC verificato SHA-256"),
                                style = MaterialTheme.typography.bodySmall,
                                color = VeloxColors.TextSecondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    Surface(
                        onClick = onDismiss,
                        modifier = Modifier
                            .size(48.dp)
                            .semantics { contentDescription = closePanelDesc },
                        shape = CircleShape,
                        color = SheetCardBg,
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
            }

            // 2-Tab Segmented Switcher + animated Transfer Progress Card (zero phantom gap when idle)
            item(key = "tabs") {
                Column(modifier = Modifier.fillMaxWidth()) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(14.dp),
                        color = VeloxColors.Obsidian,
                        border = BorderStroke(1.dp, GlassCardBorderBrush),
                    ) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(4.dp),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            SheetSegmentTab(
                                label = tr("Invia al PC"),
                                selected = selectedTab == 0,
                                compact = isCompactHeight,
                                onClick = { selectedTab = 0 },
                                modifier = Modifier.weight(1f),
                            )
                            SheetSegmentTab(
                                label = tr("Sfoglia PC"),
                                selected = selectedTab == 1,
                                compact = isCompactHeight,
                                onClick = { selectedTab = 1 },
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }

                    AnimatedVisibility(
                        visible = transferStatus.active || transferStatus.finished,
                        enter = fadeIn(tween(160)) + expandVertically(tween(160)) +
                            scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + shrinkVertically(tween(130)) +
                            scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        Column(modifier = Modifier.fillMaxWidth()) {
                            Spacer(modifier = Modifier.height(verticalGap))
                            TransferProgressCard(
                                status = transferStatus,
                                compact = isCompactHeight,
                                onCancel = onCancelTransfer,
                                onDismissFinished = onDismissTransferStatus,
                                onOpenFolder = { onOpenReceivedFolder(transferStatus.savedPath) },
                            )
                        }
                    }
                }
            }

            if (selectedTab == 0) {
                item(key = "send_tab") {
                    SendToPcContent(
                        smartExclude = smartExclude,
                        transferBusy = transferStatus.active,
                        compact = isCompactHeight,
                        onSmartExcludeChange = onSmartExcludeChange,
                        onPickFiles = onPickFiles,
                        onPickProjectFolder = onPickProjectFolder,
                    )
                }
            } else {
                // Breadcrumb + Up + Refresh + Smart Exclude
                item(key = "browse_header") {
                    BrowsePcHeader(
                        currentPath = currentPath,
                        parentPath = parentPath,
                        smartExclude = smartExclude,
                        compact = isCompactHeight,
                        onSmartExcludeChange = onSmartExcludeChange,
                        onNavigate = onNavigateRemoteDir,
                    )
                }

                when {
                    remoteDirLoading -> {
                        item(key = "browse_loading") {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .heightIn(min = if (isCompactHeight) 110.dp else 180.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Column(
                                    horizontalAlignment = Alignment.CenterHorizontally,
                                    verticalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    CircularProgressIndicator(
                                        modifier = Modifier.size(28.dp),
                                        color = VeloxColors.Cyan,
                                        strokeWidth = 2.5.dp,
                                    )
                                    Text(
                                        text = tr("Caricamento file PC…"),
                                        style = MaterialTheme.typography.bodySmall,
                                        color = VeloxColors.TextSecondary,
                                    )
                                }
                            }
                        }
                    }

                    !remoteDirListing?.error.isNullOrBlank() -> {
                        item(key = "browse_error") {
                            Column(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = 12.dp),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                Text(
                                    text = remoteDirListing?.error.orEmpty(),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = VeloxColors.Rose,
                                    textAlign = TextAlign.Center,
                                )
                                OutlinedButton(
                                    onClick = { onNavigateRemoteDir(currentPath) },
                                    modifier = Modifier.heightIn(min = 48.dp),
                                    shape = RoundedCornerShape(10.dp),
                                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                                ) {
                                    Text(
                                        text = tr("Riprova"),
                                        color = VeloxColors.Cyan,
                                    )
                                }
                            }
                        }
                    }

                    remoteDirListing == null || remoteDirListing.entries.isEmpty() -> {
                        item(key = "browse_empty") {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .heightIn(min = if (isCompactHeight) 96.dp else 160.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = tr("Nessun file in questa cartella"),
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = VeloxColors.TextMuted,
                                )
                            }
                        }
                    }

                    else -> {
                        items(
                            items = remoteDirListing.entries,
                            key = { "entry:${it.fullPath}" },
                        ) { entry ->
                            RemoteEntryRow(
                                entry = entry,
                                compact = isCompactHeight,
                                canDownload = !isDriveRootPath(entry.fullPath),
                                downloadEnabled = !transferStatus.active,
                                onOpenDir = { onNavigateRemoteDir(entry.fullPath) },
                                onDownload = { onPullRemotePath(entry.fullPath, smartExclude) },
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SheetSegmentTab(
    label: String,
    selected: Boolean,
    compact: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val containerColor by animateColorAsState(
        targetValue = if (selected) VeloxColors.CyanContainer.copy(alpha = 0.86f) else Color.Transparent,
        animationSpec = tween(durationMillis = 160),
        label = "sheet_tab_bg",
    )
    val labelColor by animateColorAsState(
        targetValue = if (selected) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
        animationSpec = tween(durationMillis = 160),
        label = "sheet_tab_text",
    )
    val borderWidth by animateDpAsState(
        targetValue = if (selected) 1.25.dp else 0.dp,
        animationSpec = tween(durationMillis = 160),
        label = "sheet_tab_border_w",
    )

    Surface(
        onClick = onClick,
        modifier = modifier.heightIn(min = 48.dp),
        shape = RoundedCornerShape(11.dp),
        color = containerColor,
        border = if (selected) BorderStroke(borderWidth, GlassCardBorderActiveBrush) else null,
    ) {
        Box(
            modifier = Modifier
                .then(if (selected) Modifier.background(FluentGlassElevatedFillBrush) else Modifier)
                .padding(
                    horizontal = 12.dp,
                    vertical = if (compact) 8.dp else 10.dp,
                ),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                color = labelColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun TransferProgressCard(
    status: FfiFileTransferStatus,
    compact: Boolean,
    onCancel: () -> Unit,
    onDismissFinished: () -> Unit,
    onOpenFolder: () -> Unit,
) {
    val directionLabel = if (status.isUpload) tr("↑ Invio") else "↓ Download"
    val accentColor by animateColorAsState(
        targetValue = when {
            status.active -> VeloxColors.Cyan
            status.success -> VeloxColors.Emerald
            else -> VeloxColors.Rose
        },
        animationSpec = tween(durationMillis = 160),
        label = "transfer_accent",
    )
    val borderColor by animateColorAsState(
        targetValue = when {
            status.active -> VeloxColors.CyanBorder
            status.success -> VeloxColors.EmeraldBorder
            else -> VeloxColors.RoseBorder
        },
        animationSpec = tween(durationMillis = 160),
        label = "transfer_border",
    )

    val progressFraction = when {
        status.finished && status.success -> 1f
        status.totalBytes > 0uL ->
            (status.bytesDone.toDouble() / status.totalBytes.toDouble()).toFloat().coerceIn(0f, 1f)
        status.totalFiles > 0u ->
            (status.filesDone.toFloat() / status.totalFiles.toFloat()).coerceIn(0f, 1f)
        else -> null
    }

    val detailText = when {
        status.finished && status.success ->
            status.savedPath?.takeIf { it.isNotBlank() }?.let { trf("Salvato: %s", it) }
                ?: tr("Completato (SHA-256)")
        status.finished && !status.success ->
            status.error?.takeIf { it.isNotBlank() } ?: tr("Trasferimento interrotto")
        status.currentFile.isNotBlank() -> status.currentFile
        else -> tr("Sincronizzazione stream…")
    }

    val filesLabel = if (status.totalFiles > 0u) {
        trf("file %d/%d", status.filesDone.toLong(), status.totalFiles.toLong())
    } else {
        formatByteSize(status.bytesDone)
    }

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(16.dp),
        color = SheetCardBg,
        border = BorderStroke(1.dp, borderColor),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(horizontal = 12.dp, vertical = if (compact) 8.dp else 12.dp),
            verticalArrangement = Arrangement.spacedBy(if (compact) 6.dp else 8.dp),
        ) {
            // Row 1: Direction badge + root name + speed/count
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Surface(
                    shape = RoundedCornerShape(8.dp),
                    color = accentColor.copy(alpha = 0.16f),
                    border = BorderStroke(1.dp, borderColor),
                ) {
                    Text(
                        text = directionLabel,
                        style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Bold),
                        color = accentColor,
                        modifier = Modifier.padding(horizontal = 7.dp, vertical = 3.dp),
                    )
                }
                Text(
                    text = status.rootName.ifBlank { tr("Trasferimento") },
                    style = MaterialTheme.typography.titleSmall,
                    color = VeloxColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                if (status.active && status.bytesPerSec > 0uL) {
                    Text(
                        text = formatTransferSpeed(status.bytesPerSec),
                        style = MaterialTheme.typography.labelMedium,
                        color = VeloxColors.Cyan,
                        maxLines = 1,
                    )
                }
                if (compact) {
                    Text(
                        text = filesLabel,
                        style = MaterialTheme.typography.labelSmall,
                        color = VeloxColors.TextMuted,
                        maxLines = 1,
                    )
                }
            }

            if (progressFraction != null) {
                LinearProgressIndicator(
                    progress = { progressFraction },
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(if (compact) 5.dp else 6.dp)
                        .clip(RoundedCornerShape(999.dp)),
                    color = accentColor,
                    trackColor = VeloxColors.Obsidian,
                )
            } else {
                LinearProgressIndicator(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(if (compact) 5.dp else 6.dp)
                        .clip(RoundedCornerShape(999.dp)),
                    color = accentColor,
                    trackColor = VeloxColors.Obsidian,
                )
            }

            if (compact) {
                // Compact Row 2: detail + optional Smart Exclude chip + inline action button
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    val compactMeta = buildString {
                        append(detailText)
                        if (status.excludedDirs > 0u) {
                            append(" · -${status.excludedDirs} dir")
                        }
                    }
                    Text(
                        text = compactMeta,
                        style = MaterialTheme.typography.bodySmall,
                        color = if (status.finished && !status.success) VeloxColors.Rose else VeloxColors.TextSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    if (status.active) {
                        OutlinedButton(
                            onClick = onCancel,
                            modifier = Modifier.heightIn(min = 48.dp),
                            shape = RoundedCornerShape(10.dp),
                            border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                            colors = ButtonDefaults.outlinedButtonColors(
                                containerColor = VeloxColors.RoseContainer,
                                contentColor = VeloxColors.RoseOnContainer,
                            ),
                        ) {
                            Text(
                                text = tr("Annulla"),
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                    } else {
                        if (status.success && !status.isUpload) {
                            OutlinedButton(
                                onClick = onOpenFolder,
                                modifier = Modifier.heightIn(min = 48.dp),
                                shape = RoundedCornerShape(10.dp),
                                border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 6.dp),
                                colors = ButtonDefaults.outlinedButtonColors(
                                    containerColor = VeloxColors.CyanContainer,
                                    contentColor = VeloxColors.CyanOnContainer,
                                ),
                            ) {
                                Text(
                                    text = tr("Apri"),
                                    style = MaterialTheme.typography.labelLarge,
                                )
                            }
                        }
                        Button(
                            onClick = onDismissFinished,
                            modifier = Modifier.heightIn(min = 48.dp),
                            shape = RoundedCornerShape(10.dp),
                            contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = if (status.success) VeloxColors.Emerald else VeloxColors.SlateElevated,
                                contentColor = if (status.success) VeloxColors.Obsidian else VeloxColors.TextPrimary,
                            ),
                        ) {
                            Text(
                                text = "OK",
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                    }
                }
            } else {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Text(
                        text = detailText,
                        style = MaterialTheme.typography.bodySmall,
                        color = if (status.finished && !status.success) VeloxColors.Rose else VeloxColors.TextSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Spacer(modifier = Modifier.size(8.dp))
                    Text(
                        text = filesLabel,
                        style = MaterialTheme.typography.labelSmall,
                        color = VeloxColors.TextMuted,
                        maxLines = 1,
                    )
                }

                if (status.excludedDirs > 0u) {
                    Surface(
                        shape = RoundedCornerShape(8.dp),
                        color = VeloxColors.EmeraldContainer,
                        border = BorderStroke(1.dp, VeloxColors.EmeraldBorder),
                    ) {
                        val skippedLabel = if (status.excludedDirs == 1u) {
                            tr("Smart Exclude: 1 cartella saltata")
                        } else {
                            trf("Smart Exclude: %d cartelle saltate", status.excludedDirs.toLong())
                        }
                        Text(
                            text = skippedLabel,
                            style = MaterialTheme.typography.labelSmall,
                            color = VeloxColors.EmeraldOnContainer,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                        )
                    }
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.End,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (status.active) {
                        OutlinedButton(
                            onClick = onCancel,
                            modifier = Modifier.heightIn(min = 48.dp),
                            shape = RoundedCornerShape(10.dp),
                            border = BorderStroke(1.dp, VeloxColors.RoseBorder),
                            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 10.dp),
                            colors = ButtonDefaults.outlinedButtonColors(
                                containerColor = VeloxColors.RoseContainer,
                                contentColor = VeloxColors.RoseOnContainer,
                            ),
                        ) {
                            Text(
                                text = tr("Annulla"),
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                    } else {
                        if (status.success && !status.isUpload) {
                            OutlinedButton(
                                onClick = onOpenFolder,
                                modifier = Modifier
                                    .heightIn(min = 48.dp)
                                    .padding(end = 8.dp),
                                shape = RoundedCornerShape(10.dp),
                                border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 10.dp),
                                colors = ButtonDefaults.outlinedButtonColors(
                                    containerColor = VeloxColors.CyanContainer,
                                    contentColor = VeloxColors.CyanOnContainer,
                                ),
                            ) {
                                Text(
                                    text = tr("Apri cartella"),
                                    style = MaterialTheme.typography.labelLarge,
                                )
                            }
                        }
                        Button(
                            onClick = onDismissFinished,
                            modifier = Modifier.heightIn(min = 48.dp),
                            shape = RoundedCornerShape(10.dp),
                            contentPadding = PaddingValues(horizontal = 18.dp, vertical = 10.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = if (status.success) VeloxColors.Emerald else VeloxColors.SlateElevated,
                                contentColor = if (status.success) VeloxColors.Obsidian else VeloxColors.TextPrimary,
                            ),
                        ) {
                            Text(
                                text = "OK",
                                style = MaterialTheme.typography.labelLarge,
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SendToPcContent(
    smartExclude: Boolean,
    transferBusy: Boolean,
    compact: Boolean,
    onSmartExcludeChange: (Boolean) -> Unit,
    onPickFiles: () -> Unit,
    onPickProjectFolder: () -> Unit,
) {
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(if (compact) 8.dp else 12.dp),
    ) {
        // Smart Exclude Toggle Card
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(16.dp),
            color = SheetCardBg,
            border = BorderStroke(1.dp, GlassCardBorderBrush),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(FluentGlassFillBrush)
                    .padding(horizontal = 14.dp, vertical = if (compact) 8.dp else 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "Smart Exclude Ag-Sync",
                        style = MaterialTheme.typography.titleSmall,
                        color = VeloxColors.TextPrimary,
                    )
                    Text(
                        text = tr("Escludi node_modules, target, .gradle, dist, .venv"),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextSecondary,
                        maxLines = if (compact) 1 else 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Switch(
                    checked = smartExclude,
                    onCheckedChange = onSmartExcludeChange,
                    colors = SwitchDefaults.colors(
                        checkedThumbColor = VeloxColors.CyanDeep,
                        checkedTrackColor = VeloxColors.Cyan,
                        uncheckedThumbColor = VeloxColors.TextSecondary,
                        uncheckedTrackColor = VeloxColors.Obsidian,
                        uncheckedBorderColor = VeloxColors.SlateBorder,
                    ),
                )
            }
        }

        // Primary Gradient CTA: Send Files / Photos / Videos
        val primaryBrush = if (transferBusy) {
            Brush.horizontalGradient(listOf(VeloxColors.SlateElevated, VeloxColors.SlateElevated))
        } else {
            VeloxCtaGradient
        }
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = if (compact) 48.dp else 52.dp)
                .clip(RoundedCornerShape(14.dp))
                .background(primaryBrush)
                .border(1.dp, VeloxColors.GlassHighlight, RoundedCornerShape(14.dp))
                .clickable(enabled = !transferBusy, onClick = onPickFiles)
                .padding(horizontal = 16.dp, vertical = if (compact) 10.dp else 14.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = tr("Invia File / Foto / Video"),
                style = MaterialTheme.typography.labelLarge.copy(
                    fontWeight = FontWeight.Bold,
                    fontSize = 15.sp,
                ),
                color = if (transferBusy) VeloxColors.TextMuted else VeloxColors.CyanDeep,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }

        // Secondary CTA: Send Whole Project Folder
        OutlinedButton(
            onClick = onPickProjectFolder,
            enabled = !transferBusy,
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = if (compact) 48.dp else 50.dp),
            shape = RoundedCornerShape(14.dp),
            border = BorderStroke(
                width = 1.dp,
                color = if (transferBusy) VeloxColors.SlateBorderSubtle else VeloxColors.CyanBorder,
            ),
            contentPadding = PaddingValues(
                horizontal = 16.dp,
                vertical = if (compact) 10.dp else 14.dp,
            ),
            colors = ButtonDefaults.outlinedButtonColors(
                containerColor = SheetCardBg,
                contentColor = VeloxColors.CyanOnContainer,
                disabledContainerColor = VeloxColors.Obsidian,
                disabledContentColor = VeloxColors.TextMuted,
            ),
        ) {
            Text(
                text = tr("Invia Intera Cartella Progetto"),
                style = MaterialTheme.typography.labelLarge,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }

        // Security & Smart Sync Info Card
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(12.dp),
            color = VeloxColors.Obsidian.copy(alpha = 0.72f),
            border = BorderStroke(1.dp, VeloxColors.SlateBorderSubtle),
        ) {
            Text(
                text = tr("Mantiene .git, .agent, .env, .sqlite · Verifica SHA-256 + backup automatico .velox-backups/ sul PC."),
                style = MaterialTheme.typography.bodySmall,
                color = VeloxColors.TextSecondary,
                modifier = Modifier.padding(horizontal = 12.dp, vertical = if (compact) 8.dp else 10.dp),
            )
        }
    }
}

@Composable
private fun BrowsePcHeader(
    currentPath: String,
    parentPath: String?,
    smartExclude: Boolean,
    compact: Boolean,
    onSmartExcludeChange: (Boolean) -> Unit,
    onNavigate: (String) -> Unit,
) {
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(if (compact) 4.dp else 8.dp),
    ) {
        // Breadcrumb + Up + Refresh bar
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(14.dp),
            color = SheetCardBg,
            border = BorderStroke(1.dp, GlassCardBorderBrush),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(FluentGlassFillBrush)
                    .padding(horizontal = 8.dp, vertical = if (compact) 4.dp else 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                if (parentPath != null) {
                    Surface(
                        onClick = { onNavigate(parentPath) },
                        modifier = Modifier
                            .heightIn(min = 48.dp)
                            .widthIn(min = 48.dp),
                        shape = RoundedCornerShape(10.dp),
                        color = VeloxColors.Obsidian,
                        border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                    ) {
                        Box(
                            modifier = Modifier.padding(horizontal = 10.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = tr("← Su"),
                                style = MaterialTheme.typography.labelLarge,
                                color = VeloxColors.Cyan,
                                maxLines = 1,
                            )
                        }
                    }
                }

                Text(
                    text = currentPath.ifBlank { tr("Risorse PC") },
                    style = MaterialTheme.typography.labelMedium,
                    color = VeloxColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier
                        .weight(1f)
                        .padding(horizontal = 6.dp),
                )

                val refreshDirDesc = tr("Aggiorna cartella remota")
                Surface(
                    onClick = { onNavigate(currentPath) },
                    modifier = Modifier
                        .size(48.dp)
                        .semantics { contentDescription = refreshDirDesc },
                    shape = RoundedCornerShape(10.dp),
                    color = VeloxColors.Obsidian,
                    border = BorderStroke(1.dp, VeloxColors.SlateBorder),
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Text(
                            text = "↻",
                            style = MaterialTheme.typography.titleMedium,
                            color = VeloxColors.Cyan,
                        )
                    }
                }
            }
        }

        // Compact Smart Exclude Toggle for remote folder pulls
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = tr("Smart Exclude (salta build/dipendenze)"),
                style = MaterialTheme.typography.bodySmall,
                color = VeloxColors.TextSecondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Switch(
                checked = smartExclude,
                onCheckedChange = onSmartExcludeChange,
                colors = SwitchDefaults.colors(
                    checkedThumbColor = VeloxColors.CyanDeep,
                    checkedTrackColor = VeloxColors.Cyan,
                    uncheckedThumbColor = VeloxColors.TextSecondary,
                    uncheckedTrackColor = VeloxColors.Obsidian,
                    uncheckedBorderColor = VeloxColors.SlateBorder,
                ),
            )
        }
    }
}

@Composable
private fun RemoteEntryRow(
    entry: FfiRemoteDirEntry,
    compact: Boolean,
    canDownload: Boolean,
    downloadEnabled: Boolean,
    onOpenDir: () -> Unit,
    onDownload: () -> Unit,
) {
    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .clickable(enabled = entry.isDir, onClick = onOpenDir),
        shape = RoundedCornerShape(14.dp),
        color = SheetCardBg,
        border = BorderStroke(1.dp, GlassCardBorderBrush),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(
                    start = 12.dp,
                    end = 6.dp,
                    top = if (compact) 4.dp else 6.dp,
                    bottom = if (compact) 4.dp else 6.dp,
                ),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            EntryTypeIcon(
                isDir = entry.isDir,
                modifier = Modifier.size(22.dp),
            )

            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = entry.name,
                    style = MaterialTheme.typography.bodyMedium.copy(
                        fontWeight = if (entry.isDir) FontWeight.SemiBold else FontWeight.Normal,
                    ),
                    color = VeloxColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = if (entry.isDir) tr("Cartella") else formatByteSize(entry.size),
                    style = MaterialTheme.typography.labelSmall,
                    color = VeloxColors.TextMuted,
                    maxLines = 1,
                )
            }

            if (canDownload) {
                val downloadEntryDesc = trf("Scarica %s", entry.name)
                Surface(
                    onClick = onDownload,
                    enabled = downloadEnabled,
                    modifier = Modifier
                        .size(48.dp)
                        .semantics { contentDescription = downloadEntryDesc },
                    shape = RoundedCornerShape(10.dp),
                    color = if (downloadEnabled) VeloxColors.CyanContainer else VeloxColors.Obsidian,
                    border = BorderStroke(
                        width = 1.dp,
                        color = if (downloadEnabled) VeloxColors.CyanBorder else VeloxColors.SlateBorderSubtle,
                    ),
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Text(
                            text = "↓",
                            style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                            color = if (downloadEnabled) VeloxColors.CyanOnContainer else VeloxColors.TextMuted,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun EntryTypeIcon(
    isDir: Boolean,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val stroke = Stroke(width = 1.8.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round)
        if (isDir) {
            val folderPath = Path().apply {
                moveTo(w * 0.12f, h * 0.28f)
                lineTo(w * 0.12f, h * 0.80f)
                lineTo(w * 0.88f, h * 0.80f)
                lineTo(w * 0.88f, h * 0.36f)
                lineTo(w * 0.48f, h * 0.36f)
                lineTo(w * 0.38f, h * 0.24f)
                lineTo(w * 0.16f, h * 0.24f)
                close()
            }
            drawPath(folderPath, color = VeloxColors.Cyan.copy(alpha = 0.20f))
            drawPath(folderPath, color = VeloxColors.Cyan, style = stroke)
        } else {
            drawRoundRect(
                color = VeloxColors.SlateElevated,
                topLeft = Offset(w * 0.20f, h * 0.14f),
                size = Size(w * 0.60f, h * 0.72f),
                cornerRadius = CornerRadius(3.dp.toPx(), 3.dp.toPx()),
            )
            drawRoundRect(
                color = VeloxColors.TextSecondary,
                topLeft = Offset(w * 0.20f, h * 0.14f),
                size = Size(w * 0.60f, h * 0.72f),
                cornerRadius = CornerRadius(3.dp.toPx(), 3.dp.toPx()),
                style = stroke,
            )
            drawLine(
                color = VeloxColors.TextMuted,
                start = Offset(w * 0.34f, h * 0.44f),
                end = Offset(w * 0.66f, h * 0.44f),
                strokeWidth = 1.5.dp.toPx(),
                cap = StrokeCap.Round,
            )
            drawLine(
                color = VeloxColors.TextMuted,
                start = Offset(w * 0.34f, h * 0.60f),
                end = Offset(w * 0.58f, h * 0.60f),
                strokeWidth = 1.5.dp.toPx(),
                cap = StrokeCap.Round,
            )
        }
    }
}

private fun isDriveRootPath(path: String): Boolean {
    val trimmed = path.trim()
    if (trimmed == "/" || trimmed == "\\") return true
    return trimmed.length <= 3 && trimmed.length >= 2 && trimmed[1] == ':'
}

private fun formatByteSize(bytes: ULong): String {
    val value = bytes.toDouble()
    return when {
        value >= 1_073_741_824.0 -> String.format(Locale.US, "%.2f GB", value / 1_073_741_824.0)
        value >= 1_048_576.0 -> String.format(Locale.US, "%.1f MB", value / 1_048_576.0)
        value >= 1_024.0 -> String.format(Locale.US, "%.1f KB", value / 1_024.0)
        else -> "$bytes B"
    }
}

private fun formatTransferSpeed(bytesPerSec: ULong): String {
    val value = bytesPerSec.toDouble()
    return when {
        value >= 1_048_576.0 -> String.format(Locale.US, "%.1f MB/s", value / 1_048_576.0)
        value >= 1_024.0 -> String.format(Locale.US, "%.0f KB/s", value / 1_024.0)
        else -> "$bytesPerSec B/s"
    }
}
