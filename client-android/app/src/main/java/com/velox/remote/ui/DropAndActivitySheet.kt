package com.velox.remote.ui

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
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
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.bridge.AetherActivityCategory
import com.velox.remote.bridge.AetherActivityItem
import com.velox.remote.bridge.AetherActivityStore
import com.velox.remote.ffi.FfiAetherDropKind
import com.velox.remote.ffi.FfiAetherDropMessage
import com.velox.remote.ffi.validateHttpUrlFfi
import com.velox.remote.i18n.tr
import com.velox.remote.ui.theme.AetherActivePillBorder
import com.velox.remote.ui.theme.AetherActivePillFill
import com.velox.remote.ui.theme.AetherCardShape
import com.velox.remote.ui.theme.AetherPillShape
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.FluentGlassFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxCtaDisabledGradient
import com.velox.remote.ui.theme.VeloxCtaGradient
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlinx.coroutines.delay

enum class DropActivityTab {
    DROP,
    ACTIVITY,
}

private enum class ActivityFilter {
    ALL,
    CLIPBOARD,
    DROP,
    FILE,
}

/**
 * Unified Aether Glass Bottom Sheet hosting the cross-device **Drop** chat and the searchable
 * **Activity** timeline (Clipboard + Drop + File transfers). Works both during an active session
 * and from the Home screen.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DropAndActivitySheet(
    initialTab: DropActivityTab,
    activeSession: ActiveClientSession?,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    var selectedTab by rememberSaveable(initialTab) { mutableStateOf(initialTab) }
    var feedbackBanner by remember { mutableStateOf<String?>(null) }

    val dropMessages by (activeSession?.dropMessages ?: AetherActivityStore.dropMessages)
        .collectAsState()
    val localDropIds by AetherActivityStore.localDropMessageIds.collectAsState()
    val activityItems by (activeSession?.activityItems ?: AetherActivityStore.activityItems)
        .collectAsState()

    LaunchedEffect(feedbackBanner) {
        if (feedbackBanner != null) {
            delay(2_200L)
            feedbackBanner = null
        }
    }

    val copyToClipboard: (String) -> Unit = { text ->
        if (copyTextSafe(context, text)) {
            feedbackBanner = tr("Copiato negli appunti")
        }
    }

    val openSafeUrl: (String) -> Unit = { rawUrl ->
        val valid = validateUrlSafeForUi(rawUrl)
        if (valid != null) {
            val outcome = openUrlInBrowser(context, valid)
            if (outcome != null) {
                feedbackBanner = outcome
            }
        } else {
            feedbackBanner = tr("Impossibile aprire il link sul telefono")
        }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        shape = RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
        containerColor = VeloxColors.GlassBase.copy(alpha = 0.96f),
        contentColor = VeloxColors.TextPrimary,
        dragHandle = {
            Box(
                modifier = Modifier
                    .padding(top = 10.dp, bottom = 6.dp)
                    .size(width = 40.dp, height = 4.dp)
                    .clip(CircleShape)
                    .background(VeloxColors.SlateBorder),
            )
        },
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding()
                .padding(horizontal = 16.dp, vertical = 6.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            // Top bar: Segmented tabs (Drop | Activity) + Close button
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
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
                        SheetSegmentPill(
                            label = tr("Drop"),
                            badgeCount = dropMessages.size.takeIf { it > 0 },
                            selected = selectedTab == DropActivityTab.DROP,
                            onClick = { selectedTab = DropActivityTab.DROP },
                            modifier = Modifier.weight(1f),
                        )
                        SheetSegmentPill(
                            label = tr("Activity"),
                            badgeCount = activityItems.size.takeIf { it > 0 },
                            selected = selectedTab == DropActivityTab.ACTIVITY,
                            onClick = { selectedTab = DropActivityTab.ACTIVITY },
                            modifier = Modifier.weight(1f),
                        )
                    }
                }

                val closeDesc = tr("Chiudi Drop e Activity")
                Surface(
                    onClick = onDismiss,
                    modifier = Modifier
                        .size(44.dp)
                        .semantics { contentDescription = closeDesc },
                    shape = CircleShape,
                    color = VeloxColors.SlateContainer,
                    border = BorderStroke(1.dp, GlassCardBorderBrush),
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Text(
                            text = "✕",
                            style = MaterialTheme.typography.labelLarge,
                            color = VeloxColors.TextPrimary,
                        )
                    }
                }
            }

            feedbackBanner?.let { msg ->
                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = AetherPillShape,
                    color = VeloxColors.CyanContainer,
                    border = BorderStroke(1.dp, VeloxColors.CyanBorder),
                ) {
                    Text(
                        text = msg,
                        style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                        color = VeloxColors.CyanOnContainer,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
                    )
                }
            }

            when (selectedTab) {
                DropActivityTab.DROP -> DropTabContent(
                    messages = dropMessages,
                    localDropIds = localDropIds,
                    canSend = activeSession != null && !activeSession.isClosed,
                    onSendText = { text ->
                        val ok = activeSession?.sendDropText(text) == true
                        if (!ok) {
                            feedbackBanner = tr("Impossibile inviare il messaggio Drop")
                        }
                        ok
                    },
                    onCopy = copyToClipboard,
                    onOpenUrl = openSafeUrl,
                )

                DropActivityTab.ACTIVITY -> ActivityTabContent(
                    items = activityItems,
                    onCopy = copyToClipboard,
                    onOpenUrl = openSafeUrl,
                )
            }

            Spacer(modifier = Modifier.height(6.dp))
        }
    }
}

@Composable
private fun DropTabContent(
    messages: List<FfiAetherDropMessage>,
    localDropIds: Set<String>,
    canSend: Boolean,
    onSendText: (String) -> Boolean,
    onCopy: (String) -> Unit,
    onOpenUrl: (String) -> Unit,
) {
    var draft by rememberSaveable { mutableStateOf("") }
    val listState = rememberLazyListState()

    LaunchedEffect(messages.size) {
        if (messages.isNotEmpty()) {
            listState.animateScrollToItem(messages.lastIndex)
        }
    }

    val submitDraft: () -> Unit = {
        val text = draft.trim()
        if (text.isNotEmpty() && canSend) {
            if (onSendText(text)) {
                draft = ""
            }
        }
    }

    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        if (messages.isEmpty()) {
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 180.dp),
                shape = AetherCardShape,
                color = VeloxColors.SlateContainer.copy(alpha = 0.72f),
                border = BorderStroke(1.dp, GlassCardBorderBrush),
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(FluentGlassFillBrush)
                        .padding(horizontal = 20.dp, vertical = 28.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = tr("Nessun messaggio Drop ancora"),
                        style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.TextPrimary,
                    )
                    Text(
                        text = tr("Invia testo o link rapidi tra i tuoi dispositivi connessi."),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextSecondary,
                    )
                }
            }
        } else {
            LazyColumn(
                state = listState,
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 180.dp, max = 360.dp),
                contentPadding = PaddingValues(vertical = 4.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(
                    items = messages,
                    key = { it.messageId },
                ) { msg ->
                    val isLocal = msg.messageId in localDropIds
                    DropBubbleCard(
                        message = msg,
                        isLocal = isLocal,
                        onCopy = { onCopy(msg.text.ifBlank { msg.fileName.orEmpty() }) },
                        onOpenUrl = if (msg.kind == FfiAetherDropKind.LINK) {
                            { onOpenUrl(msg.text) }
                        } else {
                            null
                        },
                    )
                }
            }
        }

        if (!canSend) {
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(14.dp),
                color = VeloxColors.SlateContainer,
                border = BorderStroke(1.dp, GlassCardBorderBrush),
            ) {
                Text(
                    text = tr("Connettiti a un PC per inviare nuovi messaggi Drop"),
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                )
            }
        }

        // Bottom composer row (360dp-safe)
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedTextField(
                value = draft,
                onValueChange = { if (it.length <= 4_096) draft = it },
                enabled = canSend,
                placeholder = {
                    Text(
                        text = tr("Scrivi un messaggio o incolla un link..."),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextMuted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                },
                maxLines = 3,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                keyboardActions = KeyboardActions(onSend = { submitDraft() }),
                shape = RoundedCornerShape(18.dp),
                colors = OutlinedTextFieldDefaults.colors(
                    focusedBorderColor = VeloxColors.Cyan,
                    unfocusedBorderColor = VeloxColors.SlateBorder,
                    disabledBorderColor = VeloxColors.SlateBorderSubtle,
                    focusedContainerColor = VeloxColors.InputSurface,
                    unfocusedContainerColor = VeloxColors.InputSurface,
                    disabledContainerColor = VeloxColors.SlateContainer,
                    focusedTextColor = VeloxColors.TextPrimary,
                    unfocusedTextColor = VeloxColors.TextPrimary,
                    disabledTextColor = VeloxColors.TextMuted,
                    cursorColor = VeloxColors.Cyan,
                ),
                modifier = Modifier.weight(1f),
            )

            val sendEnabled = canSend && draft.isNotBlank()
            Surface(
                onClick = submitDraft,
                enabled = sendEnabled,
                modifier = Modifier
                    .heightIn(min = 48.dp)
                    .widthIn(min = 72.dp),
                shape = AetherPillShape,
                color = Color.Transparent,
                border = if (sendEnabled) {
                    BorderStroke(1.dp, VeloxColors.GlassHighlight)
                } else {
                    BorderStroke(1.dp, GlassCardBorderBrush)
                },
            ) {
                Box(
                    modifier = Modifier
                        .background(if (sendEnabled) VeloxCtaGradient else VeloxCtaDisabledGradient)
                        .padding(horizontal = 16.dp, vertical = 12.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = tr("Invia"),
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.CyanDeep,
                        maxLines = 1,
                        softWrap = false,
                    )
                }
            }
        }
    }
}

@Composable
private fun DropBubbleCard(
    message: FfiAetherDropMessage,
    isLocal: Boolean,
    onCopy: () -> Unit,
    onOpenUrl: (() -> Unit)?,
) {
    val timeLabel = remember(message.timestampUnix) {
        formatShortTime(message.timestampUnix.toLong() * 1_000L)
    }
    val senderLabel = if (isLocal) {
        "${tr("Tu")} · ${message.senderDevice}"
    } else {
        message.senderDevice
    }
    val kindBadge = when (message.kind) {
        FfiAetherDropKind.LINK -> tr("Link")
        FfiAetherDropKind.FILE_NOTICE -> tr("Allegato")
        FfiAetherDropKind.IMAGE_NOTICE -> tr("Immagine")
        FfiAetherDropKind.TEXT -> null
    }
    val bubbleBg = if (isLocal) {
        VeloxColors.CyanContainer.copy(alpha = 0.88f)
    } else {
        VeloxColors.GlassCard.copy(alpha = 0.90f)
    }
    val bubbleBorder = if (isLocal) GlassCardBorderActiveBrush else GlassCardBorderBrush

    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = if (isLocal) Alignment.End else Alignment.Start,
    ) {
        Surface(
            modifier = Modifier.fillMaxWidth(0.92f),
            shape = RoundedCornerShape(
                topStart = 18.dp,
                topEnd = 18.dp,
                bottomStart = if (isLocal) 18.dp else 6.dp,
                bottomEnd = if (isLocal) 6.dp else 18.dp,
            ),
            color = bubbleBg,
            border = BorderStroke(1.dp, bubbleBorder),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(if (isLocal) FluentGlassElevatedFillBrush else FluentGlassFillBrush)
                    .padding(horizontal = 13.dp, vertical = 10.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Row(
                        modifier = Modifier.weight(1f),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = senderLabel,
                            style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                            color = if (isLocal) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false),
                        )
                        if (kindBadge != null) {
                            Surface(
                                shape = AetherPillShape,
                                color = AetherActivePillFill,
                                border = BorderStroke(1.dp, AetherActivePillBorder),
                            ) {
                                Text(
                                    text = kindBadge,
                                    style = MaterialTheme.typography.labelSmall,
                                    color = VeloxColors.CyanOnContainer,
                                    maxLines = 1,
                                    modifier = Modifier.padding(horizontal = 7.dp, vertical = 2.dp),
                                )
                            }
                        }
                    }
                    Text(
                        text = timeLabel,
                        style = MaterialTheme.typography.labelSmall,
                        color = VeloxColors.TextMuted,
                        maxLines = 1,
                    )
                }

                val bodyText = when {
                    message.fileName != null && message.text.isBlank() -> message.fileName.orEmpty()
                    message.fileName != null && message.text != message.fileName ->
                        "${message.fileName}\n${message.text}"
                    else -> message.text
                }
                Text(
                    text = bodyText,
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (isLocal) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary,
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (onOpenUrl != null) {
                        ActionMiniPill(
                            label = tr("Apri"),
                            contentDesc = tr("Apri link"),
                            highlighted = true,
                            onClick = onOpenUrl,
                        )
                    }
                    ActionMiniPill(
                        label = tr("Copia"),
                        contentDesc = tr("Copia testo"),
                        highlighted = false,
                        onClick = onCopy,
                    )
                }
            }
        }
    }
}

@Composable
private fun ActivityTabContent(
    items: List<AetherActivityItem>,
    onCopy: (String) -> Unit,
    onOpenUrl: (String) -> Unit,
) {
    var query by rememberSaveable { mutableStateOf("") }
    var filter by rememberSaveable { mutableStateOf(ActivityFilter.ALL) }

    val filtered = remember(items, query, filter) {
        val needle = query.trim().lowercase(Locale.ROOT)
        items.filter { item ->
            val catOk = when (filter) {
                ActivityFilter.ALL -> true
                ActivityFilter.CLIPBOARD -> item.category == AetherActivityCategory.CLIPBOARD
                ActivityFilter.DROP -> item.category == AetherActivityCategory.DROP
                ActivityFilter.FILE -> item.category == AetherActivityCategory.FILE
            }
            if (!catOk) return@filter false
            if (needle.isEmpty()) return@filter true
            item.title.lowercase(Locale.ROOT).contains(needle) ||
                item.body.lowercase(Locale.ROOT).contains(needle) ||
                item.sourceDevice.lowercase(Locale.ROOT).contains(needle)
        }
    }

    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        OutlinedTextField(
            value = query,
            onValueChange = { if (it.length <= 128) query = it },
            singleLine = true,
            placeholder = {
                Text(
                    text = tr("Cerca in Activity..."),
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextMuted,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            },
            trailingIcon = if (query.isNotEmpty()) {
                {
                    Surface(
                        onClick = { query = "" },
                        shape = CircleShape,
                        color = VeloxColors.SlateContainer,
                        modifier = Modifier.size(28.dp),
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            Text(
                                text = "✕",
                                style = MaterialTheme.typography.labelSmall,
                                color = VeloxColors.TextSecondary,
                            )
                        }
                    }
                }
            } else {
                null
            },
            shape = AetherPillShape,
            colors = OutlinedTextFieldDefaults.colors(
                focusedBorderColor = VeloxColors.Cyan,
                unfocusedBorderColor = VeloxColors.SlateBorder,
                focusedContainerColor = VeloxColors.InputSurface,
                unfocusedContainerColor = VeloxColors.InputSurface,
                focusedTextColor = VeloxColors.TextPrimary,
                unfocusedTextColor = VeloxColors.TextPrimary,
                cursorColor = VeloxColors.Cyan,
            ),
            modifier = Modifier.fillMaxWidth(),
        )

        // Filter pills row (horizontally scrollable for 360dp safety)
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            FilterChipPill(
                label = tr("Tutti"),
                selected = filter == ActivityFilter.ALL,
                onClick = { filter = ActivityFilter.ALL },
            )
            FilterChipPill(
                label = tr("Appunti"),
                selected = filter == ActivityFilter.CLIPBOARD,
                onClick = { filter = ActivityFilter.CLIPBOARD },
            )
            FilterChipPill(
                label = tr("Drop"),
                selected = filter == ActivityFilter.DROP,
                onClick = { filter = ActivityFilter.DROP },
            )
            FilterChipPill(
                label = tr("File"),
                selected = filter == ActivityFilter.FILE,
                onClick = { filter = ActivityFilter.FILE },
            )
        }

        if (filtered.isEmpty()) {
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 180.dp),
                shape = AetherCardShape,
                color = VeloxColors.SlateContainer.copy(alpha = 0.72f),
                border = BorderStroke(1.dp, GlassCardBorderBrush),
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .background(FluentGlassFillBrush)
                        .padding(horizontal = 20.dp, vertical = 28.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = if (items.isEmpty()) {
                            tr("Nessuna attività recente")
                        } else {
                            tr("Nessun risultato trovato")
                        },
                        style = MaterialTheme.typography.titleSmall.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.TextPrimary,
                    )
                    Text(
                        text = tr("Appunti, messaggi Drop e file trasferiti appariranno qui."),
                        style = MaterialTheme.typography.bodySmall,
                        color = VeloxColors.TextSecondary,
                    )
                }
            }
        } else {
            LazyColumn(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 180.dp, max = 380.dp),
                contentPadding = PaddingValues(vertical = 4.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(
                    items = filtered,
                    key = { it.id },
                ) { entry ->
                    ActivityItemCard(
                        item = entry,
                        onCopy = { onCopy(entry.body) },
                        onOpenUrl = entry.urlOrNull?.let { url -> { onOpenUrl(url) } },
                    )
                }
            }
        }
    }
}

@Composable
private fun ActivityItemCard(
    item: AetherActivityItem,
    onCopy: () -> Unit,
    onOpenUrl: (() -> Unit)?,
) {
    val categoryLabel = when (item.category) {
        AetherActivityCategory.CLIPBOARD -> tr("Appunti")
        AetherActivityCategory.DROP -> tr("Drop")
        AetherActivityCategory.FILE -> tr("File")
    }
    val categoryColor = when (item.category) {
        AetherActivityCategory.CLIPBOARD -> VeloxColors.CyanOnContainer
        AetherActivityCategory.DROP -> VeloxColors.VioletOnContainer
        AetherActivityCategory.FILE -> VeloxColors.EmeraldOnContainer
    }
    val categoryBg = when (item.category) {
        AetherActivityCategory.CLIPBOARD -> VeloxColors.CyanContainer
        AetherActivityCategory.DROP -> VeloxColors.VioletContainer
        AetherActivityCategory.FILE -> VeloxColors.EmeraldContainer
    }
    val timeLabel = remember(item.timestampMs) { formatShortTime(item.timestampMs) }

    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(16.dp),
        color = VeloxColors.GlassCard.copy(alpha = 0.88f),
        border = BorderStroke(1.dp, GlassCardBorderBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassFillBrush)
                .padding(horizontal = 13.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Row(
                    modifier = Modifier.weight(1f),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    Surface(
                        shape = AetherPillShape,
                        color = categoryBg,
                    ) {
                        Text(
                            text = categoryLabel,
                            style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                            color = categoryColor,
                            maxLines = 1,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                        )
                    }
                    if (item.sourceDevice.isNotBlank()) {
                        Text(
                            text = item.sourceDevice,
                            style = MaterialTheme.typography.labelSmall,
                            color = VeloxColors.TextSecondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                Text(
                    text = timeLabel,
                    style = MaterialTheme.typography.labelSmall,
                    color = VeloxColors.TextMuted,
                    maxLines = 1,
                )
            }

            Text(
                text = item.title,
                style = MaterialTheme.typography.bodyMedium,
                color = VeloxColors.TextPrimary,
                maxLines = 3,
                overflow = TextOverflow.Ellipsis,
            )

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
            ) {
                if (onOpenUrl != null) {
                    ActionMiniPill(
                        label = tr("Apri"),
                        contentDesc = tr("Apri link"),
                        highlighted = true,
                        onClick = onOpenUrl,
                    )
                }
                ActionMiniPill(
                    label = tr("Copia"),
                    contentDesc = tr("Copia testo"),
                    highlighted = false,
                    onClick = onCopy,
                )
            }
        }
    }
}

@Composable
private fun SheetSegmentPill(
    label: String,
    badgeCount: Int?,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        onClick = onClick,
        modifier = modifier.heightIn(min = 42.dp),
        shape = AetherPillShape,
        color = if (selected) AetherActivePillFill else Color.Transparent,
        border = if (selected) BorderStroke(1.dp, AetherActivePillBorder) else null,
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                color = if (selected) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
            )
            if (badgeCount != null && badgeCount > 0) {
                Surface(
                    shape = CircleShape,
                    color = if (selected) VeloxColors.Cyan else VeloxColors.SlateContainer,
                ) {
                    Text(
                        text = if (badgeCount > 99) "99+" else badgeCount.toString(),
                        style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Bold),
                        color = if (selected) VeloxColors.CyanDeep else VeloxColors.TextSecondary,
                        maxLines = 1,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 1.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun FilterChipPill(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    Surface(
        onClick = onClick,
        modifier = Modifier.heightIn(min = 38.dp),
        shape = AetherPillShape,
        color = if (selected) AetherActivePillFill else VeloxColors.SlateContainer,
        border = if (selected) {
            BorderStroke(1.dp, AetherActivePillBorder)
        } else {
            BorderStroke(1.dp, GlassCardBorderBrush)
        },
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold),
                color = if (selected) VeloxColors.CyanOnContainer else VeloxColors.TextSecondary,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

@Composable
private fun ActionMiniPill(
    label: String,
    contentDesc: String,
    highlighted: Boolean,
    onClick: () -> Unit,
) {
    Surface(
        onClick = onClick,
        modifier = Modifier
            .heightIn(min = 34.dp)
            .semantics { contentDescription = contentDesc },
        shape = AetherPillShape,
        color = if (highlighted) AetherActivePillFill else VeloxColors.SlateContainer,
        border = if (highlighted) {
            BorderStroke(1.dp, AetherActivePillBorder)
        } else {
            BorderStroke(1.dp, GlassCardBorderBrush)
        },
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.SemiBold),
                color = if (highlighted) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary,
                maxLines = 1,
                softWrap = false,
            )
        }
    }
}

private fun formatShortTime(timestampMs: Long): String {
    if (timestampMs <= 0L) return ""
    return try {
        SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(timestampMs))
    } catch (_: RuntimeException) {
        ""
    }
}

private fun copyTextSafe(context: Context, text: String): Boolean {
    if (text.isBlank()) return false
    return try {
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
            ?: return false
        cm.setPrimaryClip(ClipData.newPlainText("Velox", text))
        true
    } catch (_: SecurityException) {
        false
    } catch (_: RuntimeException) {
        false
    }
}

private fun validateUrlSafeForUi(rawUrl: String): String? {
    val trimmed = rawUrl.trim()
    if (trimmed.isEmpty() || trimmed.any { it.isWhitespace() || it.isISOControl() }) return null
    return try {
        validateHttpUrlFfi(trimmed)
    } catch (_: LinkageError) {
        if ((trimmed.startsWith("https://", ignoreCase = true) ||
                trimmed.startsWith("http://", ignoreCase = true)) &&
            trimmed.all { it.code in 0x21..0x7E }
        ) {
            trimmed
        } else {
            null
        }
    } catch (_: RuntimeException) {
        null
    }
}

private fun openUrlInBrowser(context: Context, url: String): String? {
    return try {
        val intent = Intent(Intent.ACTION_VIEW, url.toUri()).apply {
            addCategory(Intent.CATEGORY_BROWSABLE)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(intent)
        null
    } catch (_: ActivityNotFoundException) {
        tr("Nessun browser disponibile per aprire il link")
    } catch (_: SecurityException) {
        tr("Impossibile aprire il link sul telefono")
    } catch (_: RuntimeException) {
        tr("Impossibile aprire il link sul telefono")
    }
}
