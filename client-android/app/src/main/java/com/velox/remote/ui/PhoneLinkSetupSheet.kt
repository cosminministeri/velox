package com.velox.remote.ui

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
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
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.velox.remote.bridge.ActiveClientSession
import com.velox.remote.bridge.VeloxPrefs
import com.velox.remote.host.PhoneDataBridge
import com.velox.remote.host.VeloxNotificationListenerService
import com.velox.remote.i18n.tr
import com.velox.remote.ui.theme.AetherCardShape
import com.velox.remote.ui.theme.AetherPillShape
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxCtaGradient

/**
 * Snapshot of Android permissions powering Velox's Windows Phone Link ("Collegamento al Telefono")
 * instant `t = 0 ms` experience.
 */
data class PhoneLinkPermissionsSnapshot(
    val galleryGranted: Boolean,
    val smsGranted: Boolean,
    val contactsAndCallsGranted: Boolean,
    val postNotificationsGranted: Boolean,
    val notificationListenerEnabled: Boolean,
) {
    val notificationsReady: Boolean
        get() = postNotificationsGranted && notificationListenerEnabled

    val allCoreGranted: Boolean
        get() = galleryGranted && smsGranted && contactsAndCallsGranted && notificationsReady

    companion object {
        fun capture(context: Context): PhoneLinkPermissionsSnapshot {
            val appCtx = context.applicationContext ?: context
            val gallery = PhoneDataBridge.hasPhotosPermission(appCtx)
            val sms = hasPerm(appCtx, Manifest.permission.READ_SMS)
            val contactsCalls = hasPerm(appCtx, Manifest.permission.READ_CONTACTS) &&
                hasPerm(appCtx, Manifest.permission.READ_PHONE_STATE) &&
                hasPerm(appCtx, Manifest.permission.ANSWER_PHONE_CALLS)
            val postNotif = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                hasPerm(appCtx, Manifest.permission.POST_NOTIFICATIONS)
            } else {
                true
            }
            val listener = VeloxNotificationListenerService.isNotificationAccessEnabled(appCtx)
            return PhoneLinkPermissionsSnapshot(
                galleryGranted = gallery,
                smsGranted = sms,
                contactsAndCallsGranted = contactsCalls,
                postNotificationsGranted = postNotif,
                notificationListenerEnabled = listener,
            )
        }

        fun missingRuntimePermissions(context: Context): Array<String> {
            val appCtx = context.applicationContext ?: context
            val needed = LinkedHashSet<String>(8)
            if (!PhoneDataBridge.hasPhotosPermission(appCtx)) {
                PhoneDataBridge.photosPermissionsToRequest().forEach { needed.add(it) }
            }
            if (!hasPerm(appCtx, Manifest.permission.READ_SMS)) {
                needed.add(Manifest.permission.READ_SMS)
            }
            if (!hasPerm(appCtx, Manifest.permission.SEND_SMS)) {
                needed.add(Manifest.permission.SEND_SMS)
            }
            if (!hasPerm(appCtx, Manifest.permission.READ_CONTACTS)) {
                needed.add(Manifest.permission.READ_CONTACTS)
            }
            if (!hasPerm(appCtx, Manifest.permission.READ_PHONE_STATE)) {
                needed.add(Manifest.permission.READ_PHONE_STATE)
            }
            if (!hasPerm(appCtx, Manifest.permission.ANSWER_PHONE_CALLS)) {
                needed.add(Manifest.permission.ANSWER_PHONE_CALLS)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                !hasPerm(appCtx, Manifest.permission.POST_NOTIFICATIONS)
            ) {
                needed.add(Manifest.permission.POST_NOTIFICATIONS)
            }
            return needed.toTypedArray()
        }

        private fun hasPerm(context: Context, permission: String): Boolean =
            ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED
    }
}

/**
 * Guided Aether Glass bottom sheet for Windows Phone Link ("Collegamento al Telefono").
 *
 * Shown automatically once when linking to a PC (`Collega` or `&mode=companion` QR) if core
 * permissions are missing, and accessible anytime from `ConnectScreen` Settings.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PhoneLinkSetupSheet(
    onDismiss: () -> Unit,
    onPermissionsUpdated: (PhoneLinkPermissionsSnapshot) -> Unit = {},
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

    var snapshot by remember { mutableStateOf(PhoneLinkPermissionsSnapshot.capture(context)) }

    fun refreshSnapshot(triggerSyncIfChanged: Boolean) {
        val prev = snapshot
        val next = PhoneLinkPermissionsSnapshot.capture(context)
        snapshot = next
        onPermissionsUpdated(next)
        if (next.notificationListenerEnabled && !VeloxPrefs.isNotificationBridgeEnabled(context)) {
            VeloxPrefs.setNotificationBridgeEnabled(context, true)
        }
        if (triggerSyncIfChanged && next != prev) {
            ActiveClientSession.currentOrCompanion?.triggerImmediatePhoneLinkSync()
        }
    }

    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                refreshSnapshot(triggerSyncIfChanged = true)
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
        }
    }

    val openNotificationListenerSettings: () -> Unit = {
        VeloxPrefs.setNotificationBridgeEnabled(context, true)
        val intent = Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        runCatching { context.startActivity(intent) }
    }

    val batchPermissionsLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        VeloxPrefs.setPhoneLinkOnboardingDone(context, true)
        val updated = PhoneLinkPermissionsSnapshot.capture(context)
        snapshot = updated
        onPermissionsUpdated(updated)
        if (updated.notificationListenerEnabled) {
            VeloxPrefs.setNotificationBridgeEnabled(context, true)
        }
        ActiveClientSession.currentOrCompanion?.triggerImmediatePhoneLinkSync()
        if (updated.allCoreGranted) {
            onDismiss()
        }
    }

    ModalBottomSheet(
        onDismissRequest = {
            VeloxPrefs.setPhoneLinkOnboardingDone(context, true)
            onDismiss()
        },
        sheetState = sheetState,
        shape = RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
        containerColor = VeloxColors.ElevatedSurface,
        contentColor = VeloxColors.TextPrimary,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                text = tr("Configura Collegamento al Telefono"),
                style = MaterialTheme.typography.titleLarge.copy(
                    fontSize = 20.sp,
                    fontWeight = FontWeight.Bold,
                ),
                color = VeloxColors.TextPrimary,
            )

            Text(
                text = tr("Sincronizza istantaneamente Foto, SMS, Contatti, Chiamate e Notifiche con il tuo PC Windows a 0% consumo in standby."),
                style = MaterialTheme.typography.bodyMedium,
                color = VeloxColors.TextSecondary,
            )

            PhoneLinkPermissionRow(
                title = tr("Galleria & Foto"),
                subtitle = tr("Anteprime istantanee e download foto recenti sul PC"),
                granted = snapshot.galleryGranted,
            )

            PhoneLinkPermissionRow(
                title = tr("Messaggi SMS"),
                subtitle = tr("Conversazioni recenti e invio SMS dal PC"),
                granted = snapshot.smsGranted,
            )

            PhoneLinkPermissionRow(
                title = tr("Contatti & Chiamate"),
                subtitle = tr("Rubrica, avviso chiamate e risposta/rifiuto dal PC"),
                granted = snapshot.contactsAndCallsGranted,
            )

            PhoneLinkPermissionRow(
                title = tr("Notifiche & Risposte rapide"),
                subtitle = if (snapshot.notificationListenerEnabled) {
                    tr("Bridge notifiche attivo con risposta rapida dal PC")
                } else {
                    tr("Richiede anche l'Accesso alle notifiche di Android")
                },
                granted = snapshot.notificationsReady,
            )

            if (!snapshot.notificationListenerEnabled) {
                var listenerFocused by remember { mutableStateOf(false) }
                OutlinedButton(
                    onClick = openNotificationListenerSettings,
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 46.dp)
                        .onFocusChanged { listenerFocused = it.isFocused },
                    shape = AetherPillShape,
                    border = BorderStroke(
                        width = if (listenerFocused) 2.dp else 1.dp,
                        color = if (listenerFocused) VeloxColors.Cyan else VeloxColors.CyanBorder,
                    ),
                    colors = ButtonDefaults.outlinedButtonColors(
                        containerColor = VeloxColors.GlassBase.copy(alpha = 0.78f),
                        contentColor = VeloxColors.Cyan,
                    ),
                ) {
                    Text(
                        text = tr("Abilita Accesso alle notifiche"),
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
                    )
                }
            }

            Spacer(modifier = Modifier.height(2.dp))

            var primaryFocused by remember { mutableStateOf(false) }
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 52.dp)
                    .clip(AetherPillShape)
                    .background(VeloxCtaGradient)
                    .border(
                        width = if (primaryFocused) 2.dp else 1.dp,
                        color = if (primaryFocused) Color.White else VeloxColors.GlassHighlight,
                        shape = AetherPillShape,
                    )
                    .onFocusChanged { primaryFocused = it.isFocused }
                    .clickable(
                        role = Role.Button,
                        onClick = {
                            VeloxPrefs.setPhoneLinkOnboardingDone(context, true)
                            val missing = PhoneLinkPermissionsSnapshot.missingRuntimePermissions(context)
                            if (missing.isNotEmpty()) {
                                batchPermissionsLauncher.launch(missing)
                            } else {
                                ActiveClientSession.currentOrCompanion?.triggerImmediatePhoneLinkSync()
                                if (!snapshot.notificationListenerEnabled) {
                                    openNotificationListenerSettings()
                                } else {
                                    onDismiss()
                                }
                            }
                        },
                    )
                    .padding(horizontal = 18.dp, vertical = 14.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = if (snapshot.allCoreGranted) {
                        tr("Sincronizzazione completa attiva ✓")
                    } else {
                        tr("Attiva sincronizzazione completa")
                    },
                    style = MaterialTheme.typography.labelLarge.copy(
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Bold,
                    ),
                    color = VeloxColors.CyanDeep,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            var laterFocused by remember { mutableStateOf(false) }
            TextButton(
                onClick = {
                    VeloxPrefs.setPhoneLinkOnboardingDone(context, true)
                    onDismiss()
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 44.dp)
                    .onFocusChanged { laterFocused = it.isFocused }
                    .then(
                        if (laterFocused) {
                            Modifier.border(2.dp, VeloxColors.Cyan, AetherPillShape)
                        } else {
                            Modifier
                        },
                    ),
                shape = AetherPillShape,
                contentPadding = PaddingValues(horizontal = 16.dp, vertical = 10.dp),
            ) {
                Text(
                    text = if (snapshot.allCoreGranted ||
                        snapshot.galleryGranted ||
                        snapshot.smsGranted ||
                        snapshot.contactsAndCallsGranted
                    ) {
                        tr("Continua")
                    } else {
                        tr("Più tardi")
                    },
                    style = MaterialTheme.typography.labelLarge,
                    color = VeloxColors.TextSecondary,
                )
            }

            Spacer(modifier = Modifier.height(6.dp))
        }
    }
}

@Composable
private fun PhoneLinkPermissionRow(
    title: String,
    subtitle: String,
    granted: Boolean,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = AetherCardShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.80f),
        border = BorderStroke(
            width = 1.dp,
            color = if (granted) VeloxColors.EmeraldBorder else VeloxColors.SlateBorderSubtle,
        ),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(30.dp)
                    .clip(CircleShape)
                    .background(
                        if (granted) {
                            VeloxColors.EmeraldContainer
                        } else {
                            VeloxColors.SlateContainer
                        },
                    )
                    .border(
                        width = 1.dp,
                        color = if (granted) VeloxColors.EmeraldBorder else VeloxColors.SlateBorder,
                        shape = CircleShape,
                    ),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = if (granted) "✓" else "•",
                    style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                    color = if (granted) VeloxColors.Emerald else VeloxColors.TextMuted,
                )
            }

            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.Bold),
                    color = VeloxColors.TextPrimary,
                )
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = VeloxColors.TextSecondary,
                )
            }
        }
    }
}
