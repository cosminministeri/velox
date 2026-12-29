//! Viewer (client-windows) UI translations (Italian literal key -> English text).

#[allow(unused_imports)]
pub(crate) use velox_core::i18n::{is_english, pick};

fn lookup(italian: &str) -> Option<&'static str> {
    Some(match italian {
        // Cross-network P2P / NAT diagnostics
        "NAT simmetrico rilevato (4G/CGNAT o router restrittivo): la connessione diretta è bloccata dalla rete. Usa Tailscale oppure configura un Server Relay UDP nelle Impostazioni." => {
            "Symmetric NAT detected (4G/CGNAT or strict router): direct P2P is blocked by your network. Use Tailscale or configure a UDP Relay Server in Settings."
        }

        // File dialogs
        "Velox Ag-Sync — Seleziona file da inviare" => "Velox Ag-Sync — Select files to send",
        "Velox Ag-Sync — Seleziona cartella progetto da inviare" => {
            "Velox Ag-Sync — Select project folder to send"
        }

        // Microphone / audio / video hardware status toasts
        "Microfono scollegato" => "Microphone disconnected",
        "Microfono non disponibile" => "Microphone unavailable",
        "Decoder AV1 HW non disponibile su questa GPU" => {
            "Hardware AV1 decoder unavailable on this GPU"
        }

        // Window titlebar & overlay HUD
        "In attesa stream..." => "Waiting for stream...",
        "[Tasti: Remoto]" => "[Keys: Remote]",
        "[Tasti: Locale]" => "[Keys: Local]",
        "Ctrl+Shift+I=Immersivo" => "Ctrl+Shift+I=Immersive",

        // Overlay collapsed bar & main menu
        "⇄ File" => "⇄ Files",
        "Appunti" => "Clipboard",
        "Schermo intero" => "Fullscreen",
        "QUALITÀ" => "QUALITY",
        "MONITOR" => "DISPLAY",
        "RISOLUZIONE HOST" => "HOST RESOLUTION",
        "CONTROLLI RAPIDI" => "QUICK CONTROLS",
        "Adatta" => "Match",
        "Muto" => "Muted",
        "Mouse Relativo (Ctrl+Shift+R)" => "Relative Mouse (Ctrl+Shift+R)",
        "Tasti Immersivi (Ctrl+Shift+I)" => "Immersive Keys (Ctrl+Shift+I)",
        "Microfono" => "Microphone",
        "Nitidezza 4:4:4" => "Sharpness 4:4:4",
        "Schermo Nero PC (Privacy)" => "Blank Host Screen (Privacy)",
        "Puntatore Laser (Ctrl+Shift+L)" => "Laser Pointer (Ctrl+Shift+L)",
        "Laser" => "Laser",
        "Finestra / Fullscreen (F11)" => "Window / Fullscreen (F11)",
        "Finestra" => "Window",
        "File & Progetti (Ag-Sync) →" => "Files & Projects (Ag-Sync) →",
        "Cronologia Appunti →" => "Clipboard History →",
        "Disconnetti" => "Disconnect",

        // Overlay Files & Projects (Ag-Sync) view
        "← Indietro" => "← Back",
        "File & Progetti" => "Files & Projects",
        "Trascina qui, usa Ctrl+C/V o scegli file/progetto" => {
            "Drop here, use Ctrl+C/V, or pick files/project"
        }
        "INVIA → PC CONTROLLATO" => "SEND → REMOTE PC",
        "STATO TRASFERIMENTO" => "TRANSFER STATUS",
        "↑ Invio" => "↑ Upload",
        "Preparazione trasferimento..." => "Preparing transfer...",
        "✓ Salvato (SHA-256 OK)" => "✓ Saved (SHA-256 OK)",
        "Trasferimento non riuscito" => "Transfer failed",
        "Riprova o controlla i permessi della cartella" => "Retry or check folder permissions",
        "Ag-Sync pronto · SHA-256 + backup automatico" => {
            "Ag-Sync ready · SHA-256 + auto backup"
        }
        "Pronto per invio o download Ag-Sync" => "Ready to send or download via Ag-Sync",
        "SHA-256 · staging atomico · backup automatico" => {
            "SHA-256 · atomic staging · auto backup"
        }
        "SCARICA ← PC CONTROLLATO" => "DOWNLOAD ← REMOTE PC",
        "Clicca una cartella per aprirla · clicca un file o ↓ per scaricare" => {
            "Click a folder to open · click a file or ↓ to download"
        }
        "Clicca un file per scaricarlo (Ctrl+V) · clicca cartella o ↓" => {
            "Click a file to download (Ctrl+V) · click folder or ↓"
        }
        "Radici Host" => "Host Roots",
        "Caricamento cartella remota..." => "Loading remote folder...",
        "Premi 'Radici / Aggiorna' per sfogliare il PC controllato" => {
            "Click 'Roots / Refresh' to browse remote PC"
        }
        "Invia File →" => "Send Files →",
        "Invia Progetto →" => "Send Project →",
        "OFF · tutto" => "OFF · all",
        "Annulla" => "Cancel",
        "Apri Ricevuti" => "Open Received",
        "Apri Cartella Ricevuti" => "Open Received Folder",
        "Radici / Aggiorna" => "Roots / Refresh",
        "↑ Su" => "↑ Up",

        // Overlay Clipboard History & OpenUrl view
        "Cronologia Appunti" => "Clipboard History",
        "Cronologia Appunti (ultimi 20)" => "Clipboard History (last 20)",
        "Clicca per inviare al PC · Apri apre i link sul PC remoto" => {
            "Click to send to PC · Open launches links on remote PC"
        }
        "Clicca un appunto per inviarlo al dispositivo remoto" => {
            "Click an item to send it to the remote device"
        }
        "Nessun appunto in cronologia (copia testo su PC o Host)" => {
            "No clipboard history yet (copy text locally or on Host)"
        }
        "→ Tu" => "→ You",
        "Apri" => "Open",
        "Svuota" => "Clear",

        // Clipboard / transfer / overlay toasts
        "Cronologia appunti svuotata" => "Clipboard history cleared",
        "Appunti remoti non supportati" => "Remote clipboard not supported",
        "Appunto inviato al PC" => "Clip sent to PC",
        "Errore invio appunto" => "Failed to send clip",
        "Link aperto sul PC" => "Link opened on PC",
        "Impossibile aprire link sul PC" => "Could not open link on PC",
        "URL non sicuro bloccato" => "Unsafe URL blocked",
        "✓ File copiati da Host: premi Ctrl+V sul PC" => {
            "✓ Files copied from Host: press Ctrl+V on PC"
        }
        "Trasferimento annullato" => "Transfer cancelled",
        "Trasferimento già in corso: attendi o annulla" => {
            "Transfer already in progress: wait or cancel"
        }
        "File appunti > 256 MiB: trascina sulla finestra" => {
            "Clipboard files > 256 MiB: drag onto window"
        }
        "✓ File pronti per Ctrl+V su Host" => "✓ Files ready for Ctrl+V on Host",
        "Host ha rifiutato il trasferimento" => "Host rejected the transfer",
        "✓ Scaricato dal PC remoto — pronto per Ctrl+V!" => {
            "✓ Downloaded from remote PC — ready for Ctrl+V!"
        }
        "Download annullato" => "Download cancelled",

        // Co-op Laser Pointer & Auto-Reconnect / Roaming (v0.22.0)
        "Laser attivo · clic o Alt+Clic sul video" => {
            "Laser active · click or Alt+Click on video"
        }
        "Laser disattivato" => "Laser disabled",
        "✓ Riconnesso automaticamente" => "✓ Reconnected automatically",
        "Riconnessione annullata" => "Reconnection cancelled",
        "Esc · annulla" => "Esc · cancel",
        "Connessione persa: riconnessione non riuscita" => {
            "Connection lost: reconnection failed"
        }

        // ReZume v2 handoff toasts (Sprint 4B)
        "ReZume: link pronto in Cronologia Appunti" => {
            "ReZume: link ready in Clipboard History"
        }
        "ReZume: nota aggiunta in Cronologia Appunti" => {
            "ReZume: note added to Clipboard History"
        }
        "ReZume ricevuto (Solo Vista): apertura disattivata" => {
            "ReZume received (View-Only): open disabled"
        }

        _ => return None,
    })
}

/// Translates an Italian UI literal into the active UI language.
pub(crate) fn tr(italian: &'static str) -> &'static str {
    velox_core::i18n::tr_with(italian, lookup)
}

#[cfg(test)]
pub(crate) struct TestLanguageGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev: velox_core::i18n::UiLanguage,
}

#[cfg(test)]
impl TestLanguageGuard {
    pub(crate) fn set(lang: velox_core::i18n::UiLanguage) -> Self {
        static TEST_I18N_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let lock = TEST_I18N_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev = velox_core::i18n::ui_language();
        velox_core::i18n::set_ui_language(lang);
        Self { _lock: lock, prev }
    }
}

#[cfg(test)]
impl Drop for TestLanguageGuard {
    fn drop(&mut self) {
        velox_core::i18n::set_ui_language(self.prev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velox_core::i18n::UiLanguage;

    #[test]
    fn translations_switch_cleanly_between_italian_and_english() {
        {
            let _it = TestLanguageGuard::set(UiLanguage::Italian);
            assert_eq!(tr("Disconnetti"), "Disconnetti");
            assert_eq!(tr("QUALITÀ"), "QUALITÀ");
            assert_eq!(
                tr("NAT simmetrico rilevato (4G/CGNAT o router restrittivo): la connessione diretta è bloccata dalla rete. Usa Tailscale oppure configura un Server Relay UDP nelle Impostazioni."),
                "NAT simmetrico rilevato (4G/CGNAT o router restrittivo): la connessione diretta è bloccata dalla rete. Usa Tailscale oppure configura un Server Relay UDP nelle Impostazioni."
            );
            assert_eq!(pick("ciao", "hello"), "ciao");
        }
        {
            let _en = TestLanguageGuard::set(UiLanguage::English);
            assert_eq!(tr("Disconnetti"), "Disconnect");
            assert_eq!(tr("Appunti"), "Clipboard");
            assert_eq!(tr("Schermo intero"), "Fullscreen");
            assert_eq!(tr("QUALITÀ"), "QUALITY");
            assert_eq!(tr("Microfono"), "Microphone");
            assert_eq!(
                tr("Mouse Relativo (Ctrl+Shift+R)"),
                "Relative Mouse (Ctrl+Shift+R)"
            );
            assert_eq!(
                tr("Tasti Immersivi (Ctrl+Shift+I)"),
                "Immersive Keys (Ctrl+Shift+I)"
            );
            assert_eq!(tr("Esc · annulla"), "Esc · cancel");
            assert_eq!(tr("Nitidezza 4:4:4"), "Sharpness 4:4:4");
            assert_eq!(tr("Schermo Nero PC (Privacy)"), "Blank Host Screen (Privacy)");
            assert_eq!(
                tr("Puntatore Laser (Ctrl+Shift+L)"),
                "Laser Pointer (Ctrl+Shift+L)"
            );
            assert_eq!(
                tr("✓ Riconnesso automaticamente"),
                "✓ Reconnected automatically"
            );
            assert_eq!(
                tr("Laser attivo · clic o Alt+Clic sul video"),
                "Laser active · click or Alt+Click on video"
            );
            assert_eq!(tr("Laser disattivato"), "Laser disabled");
            assert_eq!(
                tr("File & Progetti (Ag-Sync) →"),
                "Files & Projects (Ag-Sync) →"
            );
            assert_eq!(
                tr("Cronologia Appunti →"),
                "Clipboard History →"
            );
            assert_eq!(
                tr("ReZume: link pronto in Cronologia Appunti"),
                "ReZume: link ready in Clipboard History"
            );
            assert_eq!(
                tr("ReZume: nota aggiunta in Cronologia Appunti"),
                "ReZume: note added to Clipboard History"
            );
            assert_eq!(
                tr("ReZume ricevuto (Solo Vista): apertura disattivata"),
                "ReZume received (View-Only): open disabled"
            );
            assert_eq!(
                tr("NAT simmetrico rilevato (4G/CGNAT o router restrittivo): la connessione diretta è bloccata dalla rete. Usa Tailscale oppure configura un Server Relay UDP nelle Impostazioni."),
                "Symmetric NAT detected (4G/CGNAT or strict router): direct P2P is blocked by your network. Use Tailscale or configure a UDP Relay Server in Settings."
            );
            assert_eq!(pick("ciao", "hello"), "hello");
        }
    }
}
