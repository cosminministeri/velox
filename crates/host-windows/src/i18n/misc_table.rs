//! English strings for `lib.rs`, `service.rs`, `updater.rs`, `privacy.rs`, `kvm.rs`,
//! and `cloud_signaling.rs` user-facing messages.

pub(super) fn lookup(italian: &str) -> Option<&'static str> {
    Some(match italian {
        "Connetti" => "Connect",

        // Network / Location labels (`updater.rs`, `lib.rs`)
        "Questo PC (Localhost)" => "This PC (Localhost)",
        "Rete privata Tailscale" => "Private Tailscale Network",
        "Rete locale (LAN)" => "Local Network (LAN)",
        "Rete esterna (WAN)" => "External Network (WAN)",

        // Host approval & friend request dialogs (`lib.rs`)
        "Richiesta di connessione Velox" => "Velox Connection Request",
        "Velox — Richiesta di connessione" => "Velox — Connection Request",
        "Provenienza" => "Origin",
        "Amico" => "Friend",
        "dispositivo remoto" => "remote device",
        "Un dispositivo" => "A device",
        "\n(Dispositivo già salvato — aggiornerà il permesso)" => {
            "\n(Device already saved — will update permission)"
        }
        "Altra richiesta già attiva sull'host" => "Another request is already active on the host",
        "Nessuna sessione utente attiva sull'host" => "No active user session on the host",
        "Richiesta rifiutata dall'utente" => "Request declined by user",
        "Servizio protetto: riapri Velox come Amministratore per salvare." => {
            "Protected service: reopen Velox as Administrator to save."
        }
        "indirizzo signaling non valido (es. mia-vps.example:47985)" => {
            "invalid signaling address (e.g. my-vps.example:47985)"
        }

        // Windows Service install/uninstall & autostart (`service.rs`)
        "Velox — Installazione Servizio" => "Velox — Service Installation",
        "Velox — Disinstallazione Servizio" => "Velox — Service Uninstallation",
        "Installazione servizio disponibile solo su Windows." => {
            "Service installation is only available on Windows."
        }
        "Privilegi Amministratore richiesti per configurare l'avvio automatico." => {
            "Administrator privileges required to configure autostart."
        }
        "Privilegi Amministratore richiesti per installare VeloxService." => {
            "Administrator privileges required to install VeloxService."
        }
        "Privilegi Amministratore richiesti per disinstallare VeloxService." => {
            "Administrator privileges required to uninstall VeloxService."
        }
        "Privilegi di Amministratore richiesti per disinstallare VeloxService." => {
            "Administrator privileges required to uninstall VeloxService."
        }
        "Impossibile ottenere i privilegi di Amministratore (UAC annullato o negato)." => {
            "Unable to obtain Administrator privileges (UAC cancelled or denied)."
        }
        "VeloxService è marcato per la rimozione: chiudi services.msc o riavvia il PC e riprova." => {
            "VeloxService is marked for deletion: close services.msc or restart your PC and try again."
        }
        "VeloxService è avviato ma non ha inizializzato il canale di presenza UI entro 3s." => {
            "VeloxService started but did not initialize the UI presence channel within 3s."
        }
        "eseguibile sorgente non è un eseguibile Windows valido" => {
            "source executable is not a valid Windows executable"
        }

        // Privacy Mode (`privacy.rs`)
        "inizializzazione Privacy Mode interrotta inaspettatamente" => {
            "Privacy Mode initialization interrupted unexpectedly"
        }
        "GetModuleHandleW fallito per Privacy Mode" => "GetModuleHandleW failed for Privacy Mode",
        "RegisterClassExW fallito per VeloxPrivacyCurtainWnd" => {
            "RegisterClassExW failed for VeloxPrivacyCurtainWnd"
        }

        // Software KVM (`kvm.rs`)
        "Sinistra" => "Left",
        "Destra" => "Right",
        "Alto" => "Top",
        "Basso" => "Bottom",
        "connessione non riuscita" => "connection failed",
        "KVM: impossibile inizializzare runtime di rete." => {
            "KVM: unable to initialize network runtime."
        }
        "KVM disattivato (Ctrl+Alt+S) · cursore locale" => {
            "KVM disabled (Ctrl+Alt+S) · local cursor"
        }
        "KVM uscita di emergenza (Esc×3) · cursore locale" => {
            "KVM emergency exit (Esc×3) · local cursor"
        }
        "KVM arrestato." => "KVM stopped.",
        "Bordo KVM disattivo." => "KVM edge disabled.",
        "Timeout avvio hook KVM." => "KVM hook startup timed out.",

        // Updater (`updater.rs`)
        "Token GitHub non valido (spazi o caratteri di controllo)." => {
            "Invalid GitHub token (whitespace or control characters)."
        }
        "nessuna release su GitHub (404)" => "no release found on GitHub (404)",
        "GitHub 404 (repo privato o nessuna release)" => "GitHub 404 (private repo or no release)",
        "nessun PC host v0.4+ raggiungibile su Tailscale (GitHub privato)" => {
            "no Velox v0.4+ host PC reachable on Tailscale (private GitHub)"
        }
        "nessuna sorgente di aggiornamento raggiungibile" => "no update source reachable",
        "controllo Velox Cloud disponibile solo su Windows" => {
            "Velox Cloud update check is only available on Windows"
        }
        "controllo GitHub disponibile solo su Windows" => {
            "GitHub update check is only available on Windows"
        }
        "elevazione UAC disponibile solo su Windows" => {
            "UAC elevation is only available on Windows"
        }
        "Cartella %LOCALAPPDATA%\\Velox non disponibile." => {
            "%LOCALAPPDATA%\\Velox folder is unavailable."
        }
        "Impossibile creare %LOCALAPPDATA%\\Velox per lo staging." => {
            "Unable to create %LOCALAPPDATA%\\Velox for staging."
        }
        "Cartella %LOCALAPPDATA%\\Velox non sicura (symlink o reparse point)." => {
            "%LOCALAPPDATA%\\Velox folder is unsafe (symlink or reparse point)."
        }
        "File temporaneo di aggiornamento non sicuro (symlink/reparse)." => {
            "Temporary update file is unsafe (symlink/reparse)."
        }
        "Impossibile scrivere file temporaneo di aggiornamento." => {
            "Unable to write temporary update file."
        }
        "Cartella di installazione non scrivibile." => "Installation folder is not writable.",
        "SHA-256 obbligatorio per l'installer Velox-Setup.exe" => {
            "SHA-256 is required for the Velox-Setup.exe installer"
        }
        "download installer consentito solo via HTTPS o peer Tailscale" => {
            "installer download is only allowed via HTTPS or a Tailscale peer"
        }
        "download installer HTTP bloccato per IP non Tailscale" => {
            "HTTP installer download blocked for non-Tailscale IP"
        }
        "percorso installer peer non consentito" => "disallowed peer installer path",
        "download HTTP consentito solo da IP peer Tailscale/loopback" => {
            "HTTP download is only allowed from a Tailscale/loopback peer IP"
        }
        "download HTTP bloccato per IP non Tailscale/loopback" => {
            "HTTP download blocked for non-Tailscale/loopback IP"
        }
        "percorso aggiornamento peer non consentito" => "disallowed peer update path",
        "SHA-256 obbligatorio per aggiornamenti peer HTTP" => {
            "SHA-256 is required for HTTP peer updates"
        }
        "file aggiornamento troppo grande" => "update file is too large",
        "file scaricato non è un eseguibile Windows valido" => {
            "downloaded file is not a valid Windows executable"
        }
        "verifica SHA-256 fallita: file corrotto o alterato" => {
            "SHA-256 verification failed: file is corrupted or tampered"
        }
        "URL download cloud rifiutato: prefisso GitHub Releases ufficiale non valido" => {
            "cloud download URL rejected: invalid official GitHub Releases prefix"
        }

        // Cloud Signaling (`cloud_signaling.rs`)
        "codice di accesso non trovato o scaduto" => "access code not found or expired",
        "hash codice di accesso non valido" => "invalid access code hash",
        "URL Cloud Signaling contiene caratteri non validi" => {
            "Cloud Signaling URL contains invalid characters"
        }
        "URL Cloud Signaling base non valido" => "invalid Cloud Signaling base URL",
        "connessione Cloud Signaling non riuscita" => "Cloud Signaling connection failed",
        "apertura richiesta HTTPS fallita" => "failed to open HTTPS request",
        "risposta Cloud Signaling supera il limite di 64 KiB" => {
            "Cloud Signaling response exceeds 64 KiB limit"
        }
        "risposta Cloud Signaling non UTF-8 valida" => {
            "Cloud Signaling response is not valid UTF-8"
        }

        _ => return None,
    })
}
