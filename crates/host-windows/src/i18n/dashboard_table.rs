//! English strings for `ui_d2d.rs` + `session_badge.rs` (owned by the Dashboard UI agent).

pub(super) fn lookup(italian: &str) -> Option<&'static str> {
    Some(match italian {
        // ── Home Header, Navigation Rail, Share Stage, Active Dock, Search & Empty States ────
        "Dispositivi" => "Devices",
        "Appunti" => "Clipboard",
        "Cronologia sincronizzata · protetta da password manager" => {
            "Synced history · password manager protected"
        }
        "Cancella tutto" => "Clear all",
        "Nessun appunto recente" => "No recent clips",
        "Copia testo su questo PC o su un dispositivo connesso per vederlo qui" => {
            "Copy text on this PC or a connected device to see it here"
        }
        "Copia" => "Copy",
        "Invia" => "Send",
        "Apri" => "Open",
        "Notifiche" => "Notifications",
        "Bridge notifiche Android · risposte rapide dal PC" => {
            "Android notification bridge · quick replies from PC"
        }
        "REZUME RICEVUTI" => "RECEIVED REZUME",
        "ReZume →" => "ReZume →",
        "Nessuna notifica dal telefono" => "No notifications from your phone",
        "Collega il tuo Android e attiva il Bridge Notifiche nelle impostazioni dell'app" => {
            "Connect your Android and enable Notification Bridge in the app settings"
        }
        "Rispondi" => "Reply",
        "Ignora" => "Dismiss",
        "LA TUA RISPOSTA" => "YOUR REPLY",
        "La risposta viene inviata subito al telefono Android connesso." => {
            "Your reply is sent right away to the connected Android phone."
        }
        "Invia risposta" => "Send reply",
        "I miei dispositivi" => "My devices",
        "Invisibile" => "Invisible",
        "Aggiungi un PC o un telefono per iniziare" => "Add a PC or phone to get started",
        "Cerca un PC o un amico per nome..." => "Search a PC or friend by name...",
        "Connesso" => "Connected",
        "Aggiungi dispositivo" => "Add device",
        "Per nome, codice o QR" => "By name, code, or QR",
        "Inquadra il QR dal telefono o condividi il codice rapido" => {
            "Scan the QR from your phone or share the quick code"
        }
        "Inquadra con la fotocamera o con Velox" => "Scan with your camera or Velox",
        "CODICE DI ACCESSO RAPIDO" => "QUICK ACCESS CODE",
        "Panoramica" => "Overview",
        "Pronto · Visibile" => "Ready · Visible",
        "+ Aggiungi dispositivo" => "+ Add device",
        "Questo PC" => "This PC",
        "P2P · Attivo" => "P2P · Active",
        "Nessun dispositivo selezionato" => "No device selected",
        "Nessun dispositivo" => "No devices",
        "Aggiungi con QR o cerca un amico" => "Add with QR or search for a friend",
        "+ Aggiungi con QR" => "+ Add with QR",
        "Accendi (WoL)" => "Wake (WoL)",
        "Rimuovi" => "Remove",
        "Visibilità PC" => "PC Visibility",
        "Permetti ai tuoi dispositivi di trovarti" => "Allow your devices to find you",
        "Qualità streaming" => "Streaming quality",
        "Fluido" => "Smooth",
        "Bilanciato" => "Balanced",
        "Nitido" => "Sharp",
        "Il tuo Tag" => "Your Tag",
        "Mostra QR" => "Show QR",
        "Condividi il QR Code, il Tag o il codice di accesso" => {
            "Share the QR Code, Tag, or access code"
        }
        "Preferenze e opzioni avanzate" => "Preferences and advanced options",
        "I tuoi dispositivi" => "Your devices",
        "Condividi questo PC" => "Share this PC",
        "Impostazioni" => "Settings",
        "QUESTO PC" => "THIS PC",
        "IL TUO TAG AMICO" => "YOUR FRIEND TAG",
        "Rinomina" => "Rename",
        "Copia Tag" => "Copy Tag",
        "Pronto per la connessione" => "Ready to connect",
        "Visibile ai tuoi dispositivi" => "Visible to your devices",
        "Visibile · Pronto" => "Visible · Ready",
        "Pronto" => "Ready",
        "Condividi / QR" => "Share / QR",
        "In pausa" => "Paused",
        "Disconnetti" => "Disconnect",
        "Cerca o Nome#12345..." => "Search or Name#12345...",
        "Clicca per connetterti" => "Click to connect",
        "Chiunque abbia questo codice o inquadri il QR può richiedere l'accesso." => {
            "Anyone with this code or QR can request access to this PC."
        }
        "Cerca un dispositivo o scrivi Nome#12345..." => {
            "Search a device or type Name#12345..."
        }
        "Cerca amici (Nome#12345 o nome) ovunque, o incolla link / codice..." => {
            "Search friends (Name#12345 or name) anywhere, or paste link / code..."
        }
        "Codice / Link" => "Code / Link",
        "TROVATI NEL MONDO" => "FOUND WORLDWIDE",
        "Ricerca nella directory globale in corso..." => "Searching global directory...",
        "AMICI & I MIEI DISPOSITIVI" => "FRIENDS & MY DEVICES",
        "Premi Invio nella barra di ricerca o clicca sopra per inviare subito una richiesta di amicizia" => {
            "Press Enter in the search bar or click above to send a friend request"
        }
        "Online · In rete" => "Online · On network",
        "Offline · In rete" => "Offline · On network",
        "Offline · WoL pronto" => "Offline · WoL ready",
        "Connetti" => "Connect",
        "Accendi" => "Wake",
        "Nessun dispositivo corrisponde alla ricerca" => "No devices match your search",
        "Controlla il nome digitato oppure premi Aggiorna per ripetere la scansione" => {
            "Check the name you typed or click Refresh to scan again"
        }
        "Nessun dispositivo ancora collegato" => "No devices connected yet",
        "Aggiungi un telefono o PC con il QR Code, oppure cerca un amico con Nome#12345." => {
            "Add a phone or PC with a QR Code, or search for a friend with Name#12345."
        }
        "Aggiungi con QR" => "Add with QR",
        "Cerca amico (Nome#12345)" => "Find friend (Name#12345)",
        "Nessun dispositivo trovato al momento" => "No devices found yet",
        "Apri Velox sull'altro PC o telefono, oppure premi QR Code in alto per abbinare il telefono" => {
            "Open Velox on your other PC or phone, or click QR Code above to pair your phone"
        }
        "Pulisci ricerca" => "Clear search",
        "Cerca dispositivi" => "Scan for devices",

        // ── QR Modal, Friend Requests, Search CTA & Approval Modal ───────────────────────────
        "Inquadra o condividi l'accesso" => "Scan or share access",
        "Inquadra con la fotocamera o con Velox per accedere subito" => {
            "Scan with your camera or Velox to connect instantly"
        }
        "Preparazione QR Code in corso..." => "Preparing QR Code...",
        "CODICE DI ACCESSO (VALE OVUNQUE)" => "ACCESS CODE (WORKS ANYWHERE)",
        "Copia Codice" => "Copy Code",
        "Copia Link" => "Copy Link",
        "Chiudi" => "Close",
        "Richiesta di amicizia" => "Friend request",
        "Accetta (Libero)" => "Accept (Auto)",
        "Conferma" => "Ask first",
        "Rifiuta" => "Deny",
        "+ Aggiungi Amico" => "+ Add Friend",
        "Consegna E2E globale (Internet) e locale (LAN / Tailscale)" => {
            "Global E2E delivery (Internet) & local (LAN / Tailscale)"
        }
        "Rete esterna (WAN)" => "External network (WAN)",
        "Richiesta di connessione" => "Connection Request",
        "Vuole collegarsi · aggiornerà il permesso" => {
            "Wants to connect · will update permission"
        }
        "Vuole aggiungerti agli amici" => "Wants to add you as a friend",
        "Vuole connettersi a questo PC" => "Wants to connect to this PC",
        "CODICE DI SICUREZZA" => "SECURITY CODE",
        "Controlla che questo codice sia uguale sull'altro dispositivo" => {
            "Verify this code matches on the other device"
        }
        "Dispositivo già riconosciuto" => "Recognized device",
        "Scegli se consentire controllo completo, solo vista o rifiutare." => {
            "Choose full control, view only, or deny."
        }
        "Consenti sempre" => "Always allow",
        "Chiedi ogni volta" => "Ask every time",
        "Controllo completo" => "Full control",
        "Solo vista" => "View only",

        // ── Settings — General & Accordion ───────────────────────────────────────────────────
        "← Indietro" => "← Back",
        "GENERALE" => "GENERAL",
        "Lingua" => "Language",
        "Lingua dell'interfaccia" => "Interface language",
        "Avvio automatico con Windows" => "Start automatically with Windows",
        "Avvia Velox automaticamente all'accensione (senza UAC)" => {
            "Launch Velox at startup (no UAC prompt)"
        }
        "Quando chiudi la finestra (X)" => "When closing window (X)",
        "Scegli se chiudere del tutto o restare nell'area di notifica" => {
            "Quit completely or stay running in the system tray"
        }
        "Chiudi del tutto" => "Quit completely",
        "Rimani nel Tray" => "Minimize to Tray",
        "Audio del PC" => "PC Audio",
        "Trasmetti l'audio di questo PC durante la connessione" => {
            "Stream this PC's audio during sessions"
        }
        "Aggiornamenti" => "Updates",
        "Permessi Amministratore + UAC" => "Admin & UAC Permissions",
        "Controllo completo su finestre Admin e Ctrl+Alt+Canc" => {
            "Full control over Admin windows & Ctrl+Alt+Del"
        }
        "Attivi" => "Active",
        "▾ Avanzate" => "▾ Advanced",
        "▸ Avanzate" => "▸ Advanced",
        "Video, codec, connessione manuale, Tag e rete" => {
            "Video, codec, manual connect, Tag & network"
        }
        "Nascondi" => "Hide",
        "Mostra" => "Show",

        // ── Settings — Advanced (Video & Performance) ────────────────────────────────────────
        "VIDEO & PRESTAZIONI" => "VIDEO & PERFORMANCE",
        "Frequenza fotogrammi cattura desktop" => "Desktop capture frame rate",
        "Limite massimo di banda video" => "Maximum video bandwidth limit",
        "Escludi chat vocale dall'audio del PC" => "Exclude voice chat from PC audio",
        "Esclude discord.exe" => "Excludes discord.exe",
        "Esclude ms-teams.exe" => "Excludes ms-teams.exe",
        "Qualità" => "Quality",
        "Profilo risoluzione e banda del viewer" => "Viewer resolution & bandwidth preset",
        "Codec Video" => "Video Codec",
        "Compressione hardware NVENC / MF (AV1 fallback auto)" => {
            "Hardware encoding NVENC / MF (auto AV1 fallback)"
        }
        "Motore grafico" => "Graphics Engine",
        "Renderer video PC Zero-Copy VRAM" => "Zero-Copy VRAM PC video renderer",
        "FPS Host" => "Host FPS",
        "FPS Target" => "Target FPS",
        "Fluidità richiesta dal viewer (120 FPS = Ultra120)" => {
            "Viewer target smoothness (120 FPS = Ultra120)"
        }
        "Nitidezza Testo" => "Text Clarity",
        "Sottocampionamento croma per codice / UI (fallback auto)" => {
            "Chroma subsampling for code / UI (auto fallback)"
        }
        "4:4:4 Testo" => "4:4:4 Sharp Text",
        "Privacy Mode (Schermo Nero PC)" => "Privacy Mode (Blank Host Screen)",
        "Oscura il monitor locale in sessione (Ctrl+Alt+P per uscire)" => {
            "Blanks local monitor in session (Ctrl+Alt+P to exit)"
        }
        "Disattivo" => "Off",
        "Attivo" => "On",
        "Bitrate max" => "Max Bitrate",
        "Risoluzione Host" => "Host Resolution",
        "Adattamento display durante la sessione" => "Display scaling during session",
        "Originale" => "Native",
        "Adatta" => "Match",
        "Sincronizzazione verticale del viewer" => "Viewer vertical sync",
        "OFF (Latenza min)" => "OFF (Low latency)",
        "Correzione pacchetti persi (Wi-Fi / 4G)" => "Lost packet recovery (Wi-Fi / 4G)",
        "Avvia viewer in finestra" => "Launch Viewer Windowed",
        "Modalità apertura alla connessione" => "Window mode on connect",
        "In finestra" => "Windowed",
        "Schermo intero" => "Fullscreen",
        "Mostra Stats HUD" => "Show Stats HUD",
        "Telemetria latenza Enc / Dec / Net ms" => "Enc / Dec / Net latency telemetry (ms)",
        "Nascosto" => "Hidden",
        "Visibile" => "Visible",
        "Mouse relativo" => "Relative Mouse",
        "Cursore bloccato per giochi FPS / 3D" => "Locked cursor for FPS / 3D games",
        "Escludi app audio" => "Exclude Audio App",
        "Nessuna" => "None",
        "Accesso pubblico WAN" => "Public WAN Access",
        "Apre porta router via UPnP (OFF = Stealth)" => {
            "Opens router port via UPnP (OFF = Stealth)"
        }
        "OFF (Sicuro)" => "OFF (Safe)",
        "Directory Globale (Ricerca nel mondo)" => "Global Directory (Worldwide Search)",
        "Trova amici e connettiti ovunque (E2E zero-knowledge)" => {
            "Find friends & connect anywhere (E2E zero-knowledge)"
        }
        "OFF (Solo LAN)" => "OFF (LAN only)",
        "ON (Globale)" => "ON (Global)",

        // ── Settings — Advanced (Manual Connect & Network) ───────────────────────────────────
        "CONNESSIONE MANUALE & RETE" => "MANUAL CONNECT & NETWORK",
        "Connessione manuale (IP / Link / PIN)" => "Manual Connection (IP / Link / PIN)",
        "Collega un PC tramite indirizzo IP, link velox:// o PIN" => {
            "Connect to a PC via IP address, velox:// link, or PIN"
        }
        "Apri manuale" => "Open Manual",
        "Aggiungi per Tag o Codice" => "Add by Tag or Code",
        "Modifica" => "Edit",
        "+ Aggiungi" => "+ Add",
        "Chiave Personale attiva · accesso rapido su LAN/Tailscale" => {
            "Personal Key active · quick access on LAN/Tailscale"
        }
        "Chiave Personale non impostata · PIN e inviti ospite" => {
            "Personal Key not set · PIN & guest invites"
        }
        "Chiave Personale & Ospiti" => "Personal Key & Guests",
        "Chiave & PIN" => "Key & PIN",
        "+ Invita Ospite" => "+ Invite Guest",
        "Server Signaling P2P" => "P2P Signaling Server",
        "Configura" => "Configure",
        "Opzionale per ricevere aggiornamenti da repository privati" => {
            "Optional for updates from private repositories"
        }
        "Imposta da appunti" => "Set from clipboard",
        "Bordo KVM (Mouse condiviso)" => "Edge KVM (Shared Mouse)",
        "Passa mouse, tastiera e appunti al bordo schermo (Ctrl+Alt+S / Esc×3)" => {
            "Move mouse, keyboard & clipboard at edge (Ctrl+Alt+S / Esc×3)"
        }
        "Bordo Sinistro" => "Left Edge",
        "Bordo Destro" => "Right Edge",
        "Bordo Superiore" => "Top Edge",
        "Bordo Inferiore" => "Bottom Edge",
        "Dispositivo KVM" => "KVM Target Device",
        "Max Client Simultanei" => "Max Simultaneous Clients",
        "Multi-client fan-out contemporaneo (clicca per ciclare 1–4)" => {
            "Concurrent multi-client fan-out (click to cycle 1–4)"
        }
        "Server Relay UDP" => "UDP Relay Server",
        "Relay attivo (rimuovi)" => "Relay active (remove)",
        "Driver opzionali" => "Optional Drivers",
        "Display Virtuale" => "Virtual Display",
        "Driver monitor virtuale 1-click (headless, 20:9, 120Hz)" => {
            "1-click virtual monitor driver (headless, 20:9, 120Hz)"
        }
        "Installa Display Virtuale" => "Install Virtual Display",
        "Chiavi ospite attive (clicca × per revocare):" => {
            "Active guest keys (click × to revoke):"
        }
        "Ripristina predefiniti" => "Reset to Defaults",

        // ── Standalone Direct2D Modal Dialogs ────────────────────────────────────────────────
        "Max 32 caratteri · lascia vuoto per usare il nome di Windows." => {
            "Max 32 chars · leave empty to use the Windows PC name."
        }
        "Salva nome" => "Save Name",
        "Annulla" => "Cancel",
        "CODICE 8 CARATTERI (XXXX-XXXX), LINK VELOX:// O IP" => {
            "8-CHAR CODE (XXXX-XXXX), VELOX:// LINK, OR IP"
        }
        "PIN O CHIAVE PERSONALE (OPZIONALE CON LINK / CODICE)" => {
            "PIN OR PERSONAL KEY (OPTIONAL WITH LINK / CODE)"
        }
        "CHIAVE PERSONALE FISSA (SOLO LAN / TAILSCALE)" => {
            "STATIC PERSONAL KEY (LAN / TAILSCALE ONLY)"
        }
        "Copia PIN" => "Copy PIN",
        "Salva Chiave Personale" => "Save Personal Key",
        "PERMESSO DI ACCESSO" => "ACCESS PERMISSION",
        "Chiedi conferma" => "Ask approval",
        "Libero" => "Unattended",
        "Connessione immediata senza popup di conferma su questo PC." => {
            "Instant connection without a confirmation popup on this PC."
        }
        "Può vedere lo schermo, ma mouse, tastiera e appunti sono bloccati." => {
            "Can view the screen, but mouse, keyboard & clipboard are blocked."
        }
        "Mostra un popup di conferma ad ogni tentativo di accesso." => {
            "Shows a confirmation popup on every connection attempt."
        }
        "Crea e Copia Codice Invito" => "Create & Copy Invite Code",
        "TAG AMICO (ES. NOME#12345) O CODICE INVITO" => {
            "FRIEND TAG (E.G. NAME#12345) OR INVITE CODE"
        }
        "Invia Richiesta" => "Send Request",
        "SERVER SIGNALING P2P (OPZIONALE, ES. HOST:47985)" => {
            "P2P SIGNALING SERVER (OPTIONAL, E.G. HOST:47985)"
        }
        "Salva Server" => "Save Server",
        "NUOVO USERNAME (3–24 CARATTERI: A-Z, 0-9, _, -)" => {
            "NEW USERNAME (3–24 CHARS: A-Z, 0-9, _, -)"
        }
        "Il codice a 5 cifre (#XXXXX) resta univoco e i vecchi codici non si ripetono mai." => {
            "The 5-digit code (#XXXXX) stays unique and old codes are never reused."
        }
        "Salva Username" => "Save Username",

        // ── Floating Session Indicator Badge (session_badge.rs) ──────────────────────────────
        "Dispositivo remoto" => "Remote device",
        "OSSERVAZIONE REMOTA ATTIVA" => "REMOTE VIEWING ACTIVE",
        "CONTROLLO REMOTO ATTIVO" => "REMOTE CONTROL ACTIVE",
        "Nome PC" => "PC Name",
        "Indirizzo IP" => "IP Address",
        "Posizione" => "Location",
        "Modalità" => "Mode",
        "Solo osservazione" => "View only",
        "Kick ospite" => "Kick guest",
        "Kick & Blocca (5m)" => "Kick & Block (5m)",

        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::lookup;

    #[test]
    fn dashboard_table_translates_core_ui_and_badge_keys() {
        let samples = [
            ("Panoramica", "Overview"),
            ("Appunti", "Clipboard"),
            ("Cancella tutto", "Clear all"),
            ("Nessun appunto recente", "No recent clips"),
            (
                "Cronologia sincronizzata · protetta da password manager",
                "Synced history · password manager protected",
            ),
            (
                "Copia testo su questo PC o su un dispositivo connesso per vederlo qui",
                "Copy text on this PC or a connected device to see it here",
            ),
            ("Copia", "Copy"),
            ("Invia", "Send"),
            ("Apri", "Open"),
            ("Notifiche", "Notifications"),
            (
                "Bridge notifiche Android · risposte rapide dal PC",
                "Android notification bridge · quick replies from PC",
            ),
            ("REZUME RICEVUTI", "RECEIVED REZUME"),
            ("ReZume →", "ReZume →"),
            (
                "Nessuna notifica dal telefono",
                "No notifications from your phone",
            ),
            ("Rispondi", "Reply"),
            ("Ignora", "Dismiss"),
            ("LA TUA RISPOSTA", "YOUR REPLY"),
            ("Invia risposta", "Send reply"),
            ("Pronto · Visibile", "Ready · Visible"),
            ("+ Aggiungi dispositivo", "+ Add device"),
            ("Questo PC", "This PC"),
            ("P2P · Attivo", "P2P · Active"),
            ("Nessun dispositivo selezionato", "No device selected"),
            ("+ Aggiungi con QR", "+ Add with QR"),
            ("Accendi (WoL)", "Wake (WoL)"),
            ("Offline · WoL pronto", "Offline · WoL ready"),
            ("Rimuovi", "Remove"),
            ("Visibilità PC", "PC Visibility"),
            (
                "Permetti ai tuoi dispositivi di trovarti",
                "Allow your devices to find you",
            ),
            ("Qualità streaming", "Streaming quality"),
            ("Fluido", "Smooth"),
            ("Bilanciato", "Balanced"),
            ("Nitido", "Sharp"),
            ("Il tuo Tag", "Your Tag"),
            ("Mostra QR", "Show QR"),
            (
                "Condividi il QR Code, il Tag o il codice di accesso",
                "Share the QR Code, Tag, or access code",
            ),
            (
                "Preferenze e opzioni avanzate",
                "Preferences and advanced options",
            ),
            ("I tuoi dispositivi", "Your devices"),
            ("Condividi questo PC", "Share this PC"),
            ("Impostazioni", "Settings"),
            ("Lingua", "Language"),
            ("Lingua dell'interfaccia", "Interface language"),
            ("Visibile · Pronto", "Visible · Ready"),
            ("Pronto", "Ready"),
            ("Condividi / QR", "Share / QR"),
            ("Cerca o Nome#12345...", "Search or Name#12345..."),
            ("Clicca per connetterti", "Click to connect"),
            ("IL TUO TAG AMICO", "YOUR FRIEND TAG"),
            (
                "Chiunque abbia questo codice o inquadri il QR può richiedere l'accesso.",
                "Anyone with this code or QR can request access to this PC.",
            ),
            (
                "Cerca un dispositivo o scrivi Nome#12345...",
                "Search a device or type Name#12345...",
            ),
            (
                "Nessun dispositivo ancora collegato",
                "No devices connected yet",
            ),
            (
                "Aggiungi un telefono o PC con il QR Code, oppure cerca un amico con Nome#12345.",
                "Add a phone or PC with a QR Code, or search for a friend with Name#12345.",
            ),
            ("Aggiungi con QR", "Add with QR"),
            ("Cerca amico (Nome#12345)", "Find friend (Name#12345)"),
            ("QUESTO PC", "THIS PC"),
            ("Accendi", "Wake"),
            ("Connetti", "Connect"),
            ("Bordo Sinistro", "Left Edge"),
            ("CONTROLLO REMOTO ATTIVO", "REMOTE CONTROL ACTIVE"),
            ("Kick & Blocca (5m)", "Kick & Block (5m)"),
            ("Display Virtuale", "Virtual Display"),
            ("Installa Display Virtuale", "Install Virtual Display"),
            (
                "Driver monitor virtuale 1-click (headless, 20:9, 120Hz)",
                "1-click virtual monitor driver (headless, 20:9, 120Hz)",
            ),
        ];
        for (it, en) in samples {
            assert_eq!(lookup(it), Some(en));
        }
        assert_eq!(lookup("__nonexistent_key__"), None);
    }
}

