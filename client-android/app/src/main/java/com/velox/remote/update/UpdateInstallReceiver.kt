package com.velox.remote.update

import android.content.ActivityNotFoundException
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import androidx.core.content.IntentCompat
import com.velox.remote.i18n.I18n
import com.velox.remote.i18n.tr
import com.velox.remote.i18n.trf
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

sealed interface UpdateInstallEvent {
    data object Idle : UpdateInstallEvent
    data object PendingConfirmation : UpdateInstallEvent
    data object Succeeded : UpdateInstallEvent
    data class Failed(val message: String) : UpdateInstallEvent
}

object UpdateInstallBus {
    private val _events = MutableStateFlow<UpdateInstallEvent?>(null)
    val events: StateFlow<UpdateInstallEvent?> = _events.asStateFlow()

    internal fun publish(event: UpdateInstallEvent) {
        _events.value = event
    }

    fun reset() {
        _events.value = UpdateInstallEvent.Idle
    }

    fun clear() {
        _events.value = null
    }
}

/**
 * Receives explicit [PackageInstaller.Session.commit] status broadcasts so Velox always
 * surfaces Android confirmation prompts, successes, or concrete install failure reasons
 * instead of failing silently.
 */
class UpdateInstallReceiver : BroadcastReceiver() {

    override fun onReceive(context: Context, intent: Intent?) {
        if (intent == null || !intent.hasExtra(PackageInstaller.EXTRA_STATUS)) return
        I18n.init(context)

        val status = intent.getIntExtra(
            PackageInstaller.EXTRA_STATUS,
            PackageInstaller.STATUS_FAILURE,
        )
        val statusMsg = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)
            ?.trim()
            ?.takeIf { it.isNotEmpty() }

        when (status) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                val confirmIntent = IntentCompat.getParcelableExtra(
                    intent,
                    Intent.EXTRA_INTENT,
                    Intent::class.java,
                )
                if (confirmIntent == null) {
                    UpdateInstallBus.publish(
                        UpdateInstallEvent.Failed(
                            tr("Impossibile aprire la finestra di conferma installazione Android."),
                        ),
                    )
                    return
                }
                confirmIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                UpdateInstallBus.publish(UpdateInstallEvent.PendingConfirmation)
                try {
                    context.startActivity(confirmIntent)
                } catch (_: ActivityNotFoundException) {
                    UpdateInstallBus.publish(
                        UpdateInstallEvent.Failed(
                            tr("Installer di sistema Android non disponibile."),
                        ),
                    )
                } catch (_: SecurityException) {
                    UpdateInstallBus.publish(
                        UpdateInstallEvent.Failed(
                            tr("Conferma installazione bloccata dal sistema."),
                        ),
                    )
                } catch (_: RuntimeException) {
                    UpdateInstallBus.publish(
                        UpdateInstallEvent.Failed(
                            tr("Impossibile avviare la conferma installazione Android."),
                        ),
                    )
                }
            }

            PackageInstaller.STATUS_SUCCESS -> {
                AppUpdater.clearPendingInstall()
                AppUpdater.cleanupUpdateCache(context)
                UpdateInstallBus.publish(UpdateInstallEvent.Succeeded)
            }

            PackageInstaller.STATUS_FAILURE_ABORTED -> {
                UpdateInstallBus.publish(
                    UpdateInstallEvent.Failed(tr("Installazione annullata.")),
                )
            }

            PackageInstaller.STATUS_FAILURE_CONFLICT -> {
                UpdateInstallBus.publish(
                    UpdateInstallEvent.Failed(
                        tr("Conflitto firma/pacchetto: disinstalla la vecchia versione di Velox e installa l'APK aggiornato."),
                    ),
                )
            }

            PackageInstaller.STATUS_FAILURE_STORAGE -> {
                UpdateInstallBus.publish(
                    UpdateInstallEvent.Failed(
                        tr("Spazio di archiviazione insufficiente per installare l'aggiornamento."),
                    ),
                )
            }

            PackageInstaller.STATUS_FAILURE_BLOCKED -> {
                UpdateInstallBus.publish(
                    UpdateInstallEvent.Failed(
                        tr("Installazione bloccata da Android / Play Protect. Tocca 'Ulteriori dettagli -> Installa comunque'."),
                    ),
                )
            }

            PackageInstaller.STATUS_FAILURE_INCOMPATIBLE -> {
                UpdateInstallBus.publish(
                    UpdateInstallEvent.Failed(tr("APK incompatibile con questo dispositivo.")),
                )
            }

            PackageInstaller.STATUS_FAILURE_INVALID -> {
                UpdateInstallBus.publish(
                    UpdateInstallEvent.Failed(tr("File APK corrotto o non valido.")),
                )
            }

            else -> {
                val detail = statusMsg ?: trf("codice %d", status)
                UpdateInstallBus.publish(
                    UpdateInstallEvent.Failed(trf("Installazione fallita: %s", detail)),
                )
            }
        }
    }

    companion object {
        const val ACTION_INSTALL_RESULT = "com.velox.remote.action.UPDATE_INSTALL_RESULT"
    }
}
