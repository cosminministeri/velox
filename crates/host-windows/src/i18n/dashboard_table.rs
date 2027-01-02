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

        // ── TwinDesk × Aether Glass: Sidebar, Theme, Activity, Drop, Zero-Install QR Share ──
        "Condividi" => "Share",
        "Tutti i dispositivi" => "All devices",
        "Invia file" => "Send files",
        "Rilascia file qui" => "Drop files here",
        "Tema" => "Theme",
        "Aspetto chiaro, scuro o automatico con Windows" => {
            "Light, dark, or automatic Windows appearance"
        }
        "Scuro" => "Dark",
        "Chiaro" => "Light",
        "Sistema" => "System",
        "Stile" => "Style",
        "Superfici Glass con aurora oppure Simple minimale" => {
            "Frosted Glass with aurora or clean flat Simple"
        }
        "Accento" => "Accent",
        "Colore principale di pulsanti, pillole attive e Drop" => {
            "Primary accent for buttons, active pills, and Drop"
        }
        "Cronologia unificata di Appunti, Notifiche, File e Drop" => {
            "Unified timeline of Clipboard, Notifications, Files, and Drop"
        }
        "Tutti" => "All",
        "File" => "Files",
        "Chiamata" => "Call",
        "Filtra attività..." => "Filter activity...",
        "Nessuna attività recente" => "No recent activity",
        "Appunti, notifiche, file e messaggi Drop appariranno qui in ordine cronologico" => {
            "Clipboard items, notifications, files, and Drop messages will appear here chronologically"
        }
        "A: Tutti" => "To: All",
        "Invia note, link e file istantaneamente a tutti i tuoi dispositivi connessi" => {
            "Send notes, links, and files instantly across all your connected devices"
        }
        "Nessun messaggio Drop" => "No Drop messages yet",
        "Scrivi un messaggio qui sotto o allega un file per condividerlo con i tuoi dispositivi" => {
            "Type a message below or attach a file to share it with your devices"
        }
        "+ File" => "+ File",
        "Scrivi un messaggio o incolla un link per Drop..." => {
            "Type a message or paste a link for Drop..."
        }
        "Inquadra il QR dal telefono o condividi file e testo senza app" => {
            "Scan the QR from your phone or share files and text with no app required"
        }
        "CONDIVIDI FILE O TESTO VIA QR (SENZA APP)" => "SHARE FILE OR TEXT VIA QR (NO APP)",
        "Genera un QR temporaneo sulla tua rete LAN: qualsiasi telefono può scaricare il file o copiare il testo dal browser." => {
            "Generate a temporary LAN QR code: any phone can download the file or copy text right in the browser."
        }
        "Scegli file…" => "Choose file…",
        "Condividi appunti" => "Share clipboard",
        "CONDIVISIONE QR ATTIVA (SENZA APP)" => "QR SHARE ACTIVE (NO APP)",
        "CONDIVISIONE FILE VIA QR (SENZA APP)" => "FILE QR SHARE ACTIVE (NO APP)",
        "Copia link" => "Copy link",
        "Ferma" => "Stop",

        // ── Fase B: Phone Quick Actions, Notification Mute & General Intelligence Settings ──
        "Squilla" => "Ring",
        "Torcia" => "Torch",
        "Suoneria" => "Ringer",
        "Vibra" => "Vibrate",
        "Silenzioso" => "Silent",
        "Silenzia" => "Mute",
        "Riattiva" => "Unmute",
        "Auto-OTP 2FA" => "Auto-OTP 2FA",
        "Copia automaticamente i codici 2FA ricevuti dal telefono negli appunti" => {
            "Automatically copy 2FA codes received from your phone to clipboard"
        }
        "Pausa media su chiamata" => "Pause media on call",
        "Metti in pausa musica o video su questo PC durante le chiamate" => {
            "Pause music or video on this PC during phone calls"
        }
        "Avvisi batteria" => "Battery alerts",
        "Notifica quando il telefono connesso è scarico (≤15%) o carico (100%)" => {
            "Notify when the connected phone is low (≤15%) or fully charged (100%)"
        }
        "Menu click destro Explorer" => "Explorer right-click menu",
        "Aggiungi «Invia con Velox» e «Condividi via QR» al menu di Windows" => {
            "Add «Send with Velox» and «Share via QR» to the Windows context menu"
        }

        // Fase B2 — Telefono (Foto/Messaggi/Contatti), Velox Web, Notchie & KVM Pro
        "Telefono" => "Phone",
        "Foto" => "Photos",
        "Messaggi" => "Messages",
        "Contatti" => "Contacts",
        "Aggiorna" => "Refresh",
        "Backup nuove" => "Backup new",
        "Backup…" => "Backing up…",
        "Scatta foto" => "Take photo",
        "Scansiona doc" => "Scan doc",
        "Salva" => "Save",
        "Salvata" => "Saved",
        "Chiama" => "Call",
        "Scrivi un SMS…" => "Type an SMS…",
        "Connetti il tuo telefono Android per accedere a foto, SMS e contatti" => {
            "Connect your Android phone to browse photos, SMS, and contacts"
        }
        "Nessun telefono collegato" => "No phone connected",
        "Collega il tuo smartphone Android con Velox per sfogliare foto, inviare SMS e avviare chiamate direttamente dal PC." => {
            "Connect your Android phone with Velox to browse photos, send SMS, and place calls directly from your PC."
        }
        "Permesso Foto richiesto sul telefono" => "Photos permission required on phone",
        "Apri Velox sul telefono Android e consenti l'accesso a Foto e media, poi clicca Aggiorna." => {
            "Open Velox on your Android phone and allow Photos & media access, then click Refresh."
        }
        "Nessuna foto caricata" => "No photos loaded",
        "Clicca Aggiorna per caricare le ultime foto dal telefono oppure usa Scatta foto." => {
            "Click Refresh to load recent photos from your phone or use Take photo."
        }
        "Permesso SMS richiesto sul telefono" => "SMS permission required on phone",
        "Apri Velox sul telefono Android e consenti lettura/invio SMS, poi clicca Aggiorna." => {
            "Open Velox on your Android phone and allow SMS read/send access, then click Refresh."
        }
        "Nessun messaggio. Clicca Aggiorna." => "No messages. Click Refresh.",
        "Seleziona una conversazione SMS a sinistra" => "Select an SMS conversation on the left",
        "Permesso Contatti richiesto sul telefono" => "Contacts permission required on phone",
        "Apri Velox sul telefono Android e consenti l'accesso ai Contatti, poi clicca Aggiorna." => {
            "Open Velox on your Android phone and allow Contacts access, then click Refresh."
        }
        "Nessun contatto caricato" => "No contacts loaded",
        "Clicca Aggiorna per sincronizzare la rubrica dal tuo telefono." => {
            "Click Refresh to sync contacts from your phone."
        }
        "Modalità Invisibile attiva: riattiva Online nella barra laterale per accettare nuove connessioni." => {
            "Invisible mode is active: switch back to Online in the sidebar to accept new connections."
        }
        "VELOX WEB — IPHONE, MAC & LINUX (SENZA APP)" => {
            "VELOX WEB — IPHONE, MAC & LINUX (NO APP)"
        }
        "Apri schermo live, touchpad, audio, appunti, Drop e caricamento file da qualsiasi browser in rete LAN (zero installazione)." => {
            "Open live screen, touchpad, audio, clipboard, Drop, and file upload from any browser on your LAN (zero install)."
        }
        "Avvia Velox Web" => "Start Velox Web",
        "Avvio Velox Web…" => "Starting Velox Web…",
        "VELOX WEB ATTIVO — IPHONE, MAC & LINUX" => "VELOX WEB ACTIVE — IPHONE, MAC & LINUX",
        "Nessun browser connesso" => "No browsers connected",
        "1 browser connesso" => "1 browser connected",
        "Notchie (Dynamic Island)" => "Notchie (Dynamic Island)",
        "Pillola flottante in alto con media, telefono e scaffale file (Ctrl+Alt+N)" => {
            "Top floating pill with media, phone controls, and file shelf (Ctrl+Alt+N)"
        }
        "Segui Non Disturbare telefono" => "Follow phone Do Not Disturb",
        "Silenzia i popup di Velox sul PC quando il telefono è in Non Disturbare" => {
            "Silence Velox popups on this PC while your phone is in Do Not Disturb"
        }
        "Resistenza bordo KVM" => "KVM Edge Resistance",
        "Ritardo al bordo schermo per evitare passaggi accidentali" => {
            "Dwell delay at screen edge to prevent accidental crossings"
        }
        "Protezione arrivo KVM" => "KVM Arrival Guard",
        "Tempo di grazia dopo l'arrivo prima del rientro sul bordo opposto" => {
            "Grace cooldown after arriving before returning across the opposite edge"
        }
        "Salto rapido KVM (Ctrl+Alt+J)" => "KVM Quick Jump (Ctrl+Alt+J)",
        "Salta istantaneamente al dispositivo KVM con Ctrl+Alt+J" => {
            "Jump instantly to the KVM device with Ctrl+Alt+J"
        }
        "Inquadra con Velox Android" => "Scan with Velox Android",
        "Collega il tuo smartphone Android" => "Link your Android smartphone",
        "Apri Velox su Android e tocca «Collega» sotto questo PC (background, 0% video) oppure inquadra il QR." => {
            "Open Velox on Android and tap \"Link\" under this PC (background, 0% video) or scan the QR."
        }
        "Apri Velox su Android, inquadra questo QR oppure tocca «Collega» sotto questo PC per restare collegato in background (0% video)." => {
            "Open Velox on Android, scan this QR, or tap \"Link\" under this PC to stay linked in the background (0% video)."
        }
        "Copia codice" => "Copy code",
        "Condividi & Web" => "Share & Web",
        "Collega telefono" => "Link phone",
        "Apri Telefono" => "Open Phone",

        // ── v0.26.0: Favorites, Phone Hub, Gamepad, Webcam, App Launcher, Extend & Settings ──
        "Preferiti" => "Favorites",
        "Aggiungi ai Preferiti" => "Add to Favorites",
        "Rimuovi dai Preferiti" => "Remove from Favorites",
        "Dashboard →" => "Dashboard →",
        "iPhone rilevato · Usa Velox Web" => "iPhone detected · Use Velox Web",
        "Chiamata in arrivo" => "Incoming call",
        "Chiamata attiva" => "Active call",
        "Accetta" => "Answer",
        "Declina" => "Decline",
        "Gamepad" => "Gamepad",
        "🎮 Gamepad" => "🎮 Gamepad",
        "Controller Xbox 360 attivo" => "Xbox 360 Controller active",
        "Controller Xbox 360 pronto" => "Xbox 360 Controller ready",
        "Installa driver Xbox" => "Install Xbox driver",
        "Installazione driver…" => "Installing driver…",
        "Webcam" => "Webcam",
        "📷 Webcam" => "📷 Webcam",
        "Velox Camera attiva" => "Velox Camera active",
        "Fotocamera telefono → PC" => "Phone camera → PC",
        "App" => "Apps",
        "Cerca app sul telefono…" => "Search apps on phone…",
        "Avvia" => "Launch",
        "Nessuna app trovata sul telefono" => "No apps found on phone",
        "Clicca Aggiorna per caricare l'elenco delle app installate sul telefono." => {
            "Click Refresh to load the list of apps installed on your phone."
        }
        "Lancia via KVM" => "KVM Flick",
        "Modalità Schermo" => "Screen Mode",
        "Scegli se duplicare il monitor principale o creare un 2° monitor esteso virtuale" => {
            "Mirror your primary monitor or plug an extended 2nd virtual monitor"
        }
        "Specchia" => "Mirror",
        "Estendi (2° Monitor)" => "Extend (2nd Monitor)",
        "Parsec VDD rilevato" => "Parsec VDD detected",
        "Parsec VDD non installato" => "Parsec VDD not installed",
        "2° Monitor attivo" => "2nd Monitor active",
        "Mappa Monitor KVM" => "KVM Monitor Map",
        "Clicca il lato attorno a Questo PC dove si trova l'altro schermo" => {
            "Click the side around This PC where your other screen sits"
        }
        "Sinistra" => "Left",
        "Destra" => "Right",
        "Alto" => "Top",
        "Basso" => "Bottom",
        "Off" => "Off",
        "Notifiche PC → Telefono" => "PC → Phone Notifications",
        "Invia una notifica al telefono quando un trasferimento file su PC termina" => {
            "Notify your phone when an incoming file transfer finishes on this PC"
        }
        "Blocco automatico PC (Near-Lock)" => "Auto-lock PC (Near-Lock)",
        "Blocca Windows automaticamente se il telefono collegato si disconnette all'improvviso" => {
            "Automatically lock Windows if your linked phone disconnects unexpectedly"
        }
        "Velox Drive" => "Velox Drive",
        "Sincronizza automaticamente Documents\\Velox Drive con il telefono (P2P anti-reparse)" => {
            "Automatically sync Documents\\Velox Drive with your phone (anti-reparse P2P)"
        }
        "Sincronizza ora" => "Sync now",
        "Apri cartella" => "Open folder",
        "Verifica Impronta Telefono" => "Verify Phone Fingerprint",
        "Richiedi conferma biometrica sul telefono collegato (sfida CSPRNG 60s)" => {
            "Request biometric confirmation on the linked phone (60s CSPRNG challenge)"
        }
        "Verifica ora" => "Verify now",
        "In attesa…" => "Pending…",
        "Verificato ✓" => "Verified ✓",
        "Rifiutato ✕" => "Rejected ✕",
        "Trascina file qui per inviarli subito al telefono" => {
            "Drop files here to send right to your phone"
        }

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
            ("Inquadra con Velox Android", "Scan with Velox Android"),
            (
                "Collega il tuo smartphone Android",
                "Link your Android smartphone",
            ),
            ("Copia codice", "Copy code"),
            ("Condividi & Web", "Share & Web"),
            ("Collega telefono", "Link phone"),
            ("Apri Telefono", "Open Phone"),
        ];
        for (it, en) in samples {
            assert_eq!(lookup(it), Some(en));
        }
        assert_eq!(lookup("__nonexistent_key__"), None);
    }
}

