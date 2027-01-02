//! English strings for `tray.rs` (owned by the Tray/Controller agent).

pub(super) fn lookup(italian: &str) -> Option<&'static str> {
    Some(match italian {
        // Settings & persistence feedback
        "Impostazioni salvate" => "Settings saved",
        "Servizio protetto: apri Velox come Admin per salvare impostazioni Host" => {
            "Protected service: open Velox as Admin to save Host settings"
        }
        "Preferenze Client salvate localmente (per impostazioni Host serve Admin)" => {
            "Client preferences saved locally (Admin required for Host settings)"
        }
        "Impostazioni ripristinate ai valori predefiniti" => "Settings restored to defaults",
        "Avvio automatico con Windows attivato" => "Start automatically with Windows enabled",
        "Avvio automatico con Windows disattivato" => "Start automatically with Windows disabled",
        "Chiave Personale aggiornata." => "Personal Key updated.",
        "GitHub Token salvato! Controllo aggiornamenti..." => {
            "GitHub Token saved! Checking for updates..."
        }
        "GitHub Token rimosso." => "GitHub Token removed.",
        "Copia prima un PAT GitHub (ghp_/github_pat_) e clicca qui." => {
            "Copy a GitHub PAT (ghp_/github_pat_) first, then click here."
        }
        "Salva prima almeno un dispositivo per selezionarlo nel KVM." => {
            "Save at least one device first to select it for KVM."
        }
        "Server Relay UDP rimosso." => "UDP Relay Server removed.",
        "Copia prima un indirizzo host:porta (es. relay.esempio.com:47988) negli appunti." => {
            "Copy a host:port address (e.g. relay.example.com:47988) to the clipboard first."
        }

        // Guest access levels & status labels
        "Rinomina" => "Rename",
        "Rimuovi" => "Remove",
        "Invia file…" => "Send files…",
        "Accendi (WoL)" => "Wake (WoL)",
        "Offline · WoL pronto" => "Offline · WoL ready",
        "Disconnetti" => "Disconnect",
        "Questo PC" => "This PC",
        "Dispositivo remoto" => "Remote device",
        "ora" => "now",

        // Card Drag & Drop File Transfer & Clipboard Tab feedback
        "Trascina il file sopra la card di un dispositivo online" => {
            "Drop files onto an online device card"
        }
        "Il dispositivo è offline: accendilo o connettiti prima di inviare file." => {
            "Device is offline: wake or connect it before sending files."
        }
        "Collega prima questo dispositivo (1 click su Connetti) per inviare file direttamente." => {
            "Pair this device first (click Connect) to send files directly."
        }
        "Trasferimento già in corso su questo dispositivo." => {
            "A transfer is already in progress for this device."
        }
        "Invio in corso…" => "Sending…",
        "Connessione…" => "Connecting…",
        "Annullamento…" => "Cancelling…",
        "✓ Inviato" => "✓ Sent",
        "Invio annullato" => "Transfer cancelled",
        "Invio non riuscito" => "Transfer failed",
        "File non valido o non accessibile." => "Invalid or inaccessible file.",
        "Cronologia appunti svuotata" => "Clipboard history cleared",
        "Copiato negli appunti" => "Copied to clipboard",
        "Inviato al dispositivo" => "Sent to device",
        "Nessun dispositivo connesso a questo PC." => "No device connected to this PC.",
        "Impossibile inviare l'appunto al dispositivo." => {
            "Unable to send clip to device."
        }
        "Link aperto nel browser" => "Link opened in browser",
        "URL non valido o bloccato per sicurezza." => "Invalid or unsafe URL blocked.",
        "Impossibile aprire il link." => "Unable to open link.",
        "ReZume inviato al dispositivo" => "ReZume sent to device",
        "Impossibile inviare ReZume al dispositivo." => {
            "Unable to send ReZume to device."
        }
        "Appunto" => "Note",
        "App" => "App",
        "Notifica Android" => "Android Notification",
        "Nuova notifica dal telefono" => "New notification from your phone",
        "Rispondi" => "Reply",
        "Risposta rapida" => "Quick reply",
        "Risposta rapida — Velox" => "Quick reply — Velox",
        "Invia una risposta rapida alla notifica" => {
            "Send a quick reply to this notification"
        }
        "La risposta viene inviata subito al telefono Android connesso." => {
            "Your reply is sent right away to the connected Android phone."
        }
        "Inserisci un messaggio di risposta." => "Enter a reply message.",
        "Risposta inviata al telefono" => "Reply sent to phone",
        "Impossibile inviare la risposta al telefono." => {
            "Unable to send reply to phone."
        }
        "Notifica ignorata" => "Notification dismissed",
        "Rinomina dispositivo" => "Rename device",
        "Rinomina dispositivo — Velox" => "Rename device — Velox",
        "Scegli un nome per riconoscere questo dispositivo" => {
            "Choose a name to recognize this device"
        }
        "Max 32 caratteri · lascia vuoto per usare il nome di Windows." => {
            "Max 32 characters · leave empty to use the Windows PC name."
        }
        "Max 32 caratteri · visibile solo su questo dispositivo." => {
            "Max 32 characters · visible only on this device."
        }
        "Inserisci un nome valido." => "Enter a valid name.",
        "Dispositivo non trovato." => "Device not found.",
        "Libero" => "Unattended",
        "Conferma" => "Ask approval",
        "Solo vista" => "View only",
        "Pronto" => "Ready",
        "In pausa" => "Paused",
        "Rilevato" => "Detected",
        "Non installato" => "Not installed",
        "Attivo" => "Active",
        "Dispositivo" => "Device",
        "Rete locale" => "Local network",
        "Virtual Display: Verifica... · ViGEm Gamepad: Verifica..." => {
            "Virtual Display: Checking... · ViGEm Gamepad: Checking..."
        }

        // Universal connect CTA & Home search
        "Connetti da Link Velox" => "Connect via Velox Link",
        "Connetti da Link" => "Connect via Link",
        "Premi Invio o clicca per avviare subito la sessione" => {
            "Press Enter or click to start the session now"
        }
        "Risoluzione E2E globale (LAN, Tailscale o Internet)" => {
            "Global E2E resolution (LAN, Tailscale, or Internet)"
        }
        "Connetti" => "Connect",
        "Nessun dispositivo trovato per questa ricerca." => "No device found for this search.",
        "Link o codice di accesso non riconosciuto." => "Unrecognized link or access code.",

        // Add-friend validation & store errors
        "Non puoi aggiungere te stesso agli amici." => "You cannot add yourself as a friend.",
        "Non puoi aggiungere il tuo stesso Tag." => "You cannot add your own Tag.",
        "Link rapido (velox://pair): usa 'Connessione manuale (IP / Link / PIN)' in Avanzate." => {
            "Quick link (velox://pair): use 'Manual connection (IP / Link / PIN)' in Advanced."
        }
        "Inserisci un tag valido (es. Nome#12345) oppure un link velox://friend?..." => {
            "Enter a valid tag (e.g. Name#12345) or a velox://friend?... link"
        }
        "lock friends_store fallito" => "Failed to lock friends store",

        // Launch, QR & invite errors
        "Nessun indirizzo disponibile per questo dispositivo." => {
            "No address available for this device."
        }
        "Link Velox senza alcun indirizzo raggiungibile." => "Velox link has no reachable address.",
        "Link QR Velox non valido." => "Invalid Velox QR link.",
        "Codice di accesso non ancora pronto." => "Access code is not ready yet.",
        "Indirizzo di rete non ancora pronto." => "Network address is not ready yet.",
        "Identità di rete non ancora pronta: riprova tra 2 secondi." => {
            "Network identity not ready yet: try again in 2 seconds."
        }
        "Collega questo PC a Wi-Fi, Ethernet o Tailscale per generare il QR Code." => {
            "Connect this PC to Wi-Fi, Ethernet, or Tailscale to generate the QR Code."
        }
        "Identità host non pronta: attendi 2 secondi e riprova." => {
            "Host identity not ready: wait 2 seconds and try again."
        }
        "Inserisci l'indirizzo IP o il link velox://." => {
            "Enter the IP address or velox:// link."
        }

        // Viewer failure summaries
        "Il dispositivo è in pausa (non accetta connessioni)." => {
            "Device is paused (not accepting connections)."
        }
        "Connessione rifiutata o scaduta sul dispositivo remoto." => {
            "Connection rejected or timed out on the remote device."
        }
        "PIN o chiave non validi." => "Invalid PIN or access key.",
        "Troppi tentativi: attendi 30 secondi e riprova." => {
            "Too many attempts: wait 30 seconds and try again."
        }
        "Dispositivo non raggiungibile: verifica che Velox sia aperto." => {
            "Device unreachable: check that Velox is open."
        }
        "Connessione chiusa." => "Connection closed.",
        "Connessione fallita: verifica che il dispositivo sia online." => {
            "Connection failed: check that the device is online."
        }

        // Updater & peer discovery
        "Download..." => "Downloading...",
        "Controllo..." => "Checking...",
        "Download aggiornamento in corso..." => "Downloading update...",
        "Controlla aggiornamenti" => "Check for updates",
        "Sto cercando i dispositivi..." => "Looking for devices...",
        "Connessione in corso..." => "Connecting...",
        "In attesa che l'altro dispositivo accetti..." => {
            "Waiting for the other device to accept..."
        }
        "Ricerca dispositivi in corso..." => "Searching for devices...",
        "Errore avvio scansione dispositivi." => "Failed to start device scan.",
        "Controllo aggiornamenti..." => "Checking for updates...",
        "Impossibile avviare il controllo aggiornamenti." => "Unable to start update check.",
        "Riavvio per installare aggiornamento..." => "Restarting to install update...",
        "Impossibile avviare il download aggiornamento." => "Unable to start update download.",
        "Scansione completata: nessun dispositivo online trovato." => {
            "Scan complete: no online devices found."
        }
        "Scansione completata: 1 dispositivo pronto." => "Scan complete: 1 device ready.",

        // Cloud signaling & access code resolution
        "Avvia Velox come Amministratore per usare Directory Globale e Amici." => {
            "Run Velox as Administrator to use Global Directory and Friends."
        }
        "Risoluzione codice di accesso già in corso..." => {
            "Access code resolution already in progress..."
        }
        "Attiva 'Directory Globale' in Impostazioni → Avanzate per usare i codici di accesso." => {
            "Enable 'Global Directory' in Settings → Advanced to use access codes."
        }
        "Codice di accesso non valido (attesi 8 caratteri)." => {
            "Invalid access code (8 characters expected)."
        }
        "Verifica crittografica codice fallita (cert mismatch)." => {
            "Cryptographic code verification failed (cert mismatch)."
        }
        "Verifica crittografica codice fallita (velox_id mismatch)." => {
            "Cryptographic code verification failed (velox_id mismatch)."
        }
        "Verifica crittografica codice fallita (pin mismatch)." => {
            "Cryptographic code verification failed (pin mismatch)."
        }
        "Certificato del codice non corrisponde al link Velox." => {
            "Code certificate does not match the Velox link."
        }
        "Impossibile avviare la ricerca del codice." => "Unable to start code lookup.",

        // Modals (headers, subtitles, window titles, validation, clipboard)
        "Rinomina questo PC" => "Rename this PC",
        "Scegli un nome leggibile visibile agli altri dispositivi" => {
            "Choose a readable name visible to other devices"
        }
        "Connetti con Codice / Link" => "Connect with Code / Link",
        "Incolla un codice 8 caratteri (XXXX-XXXX), un link velox:// o un IP" => {
            "Paste an 8-character code (XXXX-XXXX), a velox:// link, or an IP"
        }
        "Chiave Personale & PIN" => "Personal Key & PIN",
        "Imposta una chiave fissa per collegarti senza PIN (lascia vuoto per rimuovere)" => {
            "Set a fixed key to connect without a PIN (leave empty to remove)"
        }
        "Invita un Ospite" => "Invite a Guest",
        "Scegli un nome e il livello di accesso su questo PC" => {
            "Choose a name and access level for this PC"
        }
        "Aggiungi per Tag o Codice" => "Add by Tag or Code",
        "Inserisci un Tag (es. Nome#12345), un link velox://friend o il Signaling P2P" => {
            "Enter a Tag (e.g. Name#12345), a velox://friend link, or P2P Signaling"
        }
        "Scegli il tuo nome visibile agli amici" => "Choose your name visible to friends",
        "Modifica Username Velox" => "Edit Velox Username",
        "Direct2D non disponibile" => "Direct2D unavailable",
        "[ Chiudi ]" => "[ Close ]",
        "Chiave forte 80-bit salvata e copiata!" => "Strong 80-bit key saved and copied!",
        "Chiave forte 80-bit salvata!" => "Strong 80-bit key saved!",
        "Chiave rimossa." => "Key removed.",
        "Chiave generata (premi Salva)." => "Key generated (press Save).",
        "Errore copia negli appunti." => "Failed to copy to clipboard.",
        "Link rapido copiato negli appunti!" => "Quick link copied to clipboard!",
        "Link di accesso completo copiato negli appunti!" => "Full access link copied to clipboard!",
        "Link LAN copiato!" => "LAN link copied!",
        "Inserisci un codice XXXX-XXXX, un link velox:// oppure un IP." => {
            "Enter an XXXX-XXXX code, a velox:// link, or an IP."
        }
        "Minimo 4 caratteri (oppure lascia vuoto per rimuovere)." => {
            "Minimum 4 characters (or leave empty to remove)."
        }
        "Chiave salvata (consigliato usare 'Gen 80-bit')." => {
            "Key saved (recommended: use 'Gen 80-bit')."
        }
        "Chiave Personale salvata!" => "Personal Key saved!",
        "Chiave Personale rimossa (solo PIN)." => "Personal Key removed (PIN only).",
        "Username non valido: usa 3–24 caratteri (lettere, numeri, _ o -)." => {
            "Invalid username: use 3–24 characters (letters, numbers, _ or -)."
        }
        "Server Signaling rimosso." => "Signaling server removed.",
        "Rinomina PC — Velox" => "Rename PC — Velox",
        "Connessione manuale — Velox" => "Manual connection — Velox",
        "Chiave Personale — Velox" => "Personal Key — Velox",
        "Invita Ospite — Velox" => "Invite Guest — Velox",
        "Aggiungi per Tag — Velox" => "Add by Tag — Velox",
        "Modifica Username — Velox" => "Edit Username — Velox",

        // KVM & Dashboard ViewModel strings
        "Seleziona un dispositivo salvato per attivare il KVM." => {
            "Select a saved device to enable KVM."
        }
        "Software KVM disattivato." => "Software KVM disabled.",
        "Disattivo" => "Off",
        "Bordo Sinistro" => "Left Edge",
        "Bordo Destro" => "Right Edge",
        "Bordo Superiore" => "Top Edge",
        "Bordo Inferiore" => "Bottom Edge",
        "Riavvia Servizio" => "Restart Service",
        "Attiva Servizio UAC" => "Enable UAC Service",
        "Attiva Admin + UAC" => "Enable Admin + UAC",
        "Non configurato (opzionale)" => "Not configured (optional)",
        "Nessun PC salvato" => "No saved PC",
        "Seleziona PC..." => "Select PC...",
        "Salva prima un dispositivo per usare il mouse condiviso" => {
            "Save a device first to use shared mouse"
        }
        "Clicca per ciclare tra i dispositivi salvati" => {
            "Click to cycle through saved devices"
        }
        "Non configurato (opzionale · copia host:porta)" => {
            "Not configured (optional · copy host:port)"
        }
        "Velox: Direct2D non disponibile" => "Velox: Direct2D unavailable",
        "[ Esci ]" => "[ Exit ]",

        // Pair-on-connect, friend requests & host actions
        "Una richiesta di connessione è già in corso..." => {
            "A connection request is already in progress..."
        }
        "Velox si sta avviando, riprova tra 2 secondi." => {
            "Velox is starting up, try again in 2 seconds."
        }
        "Errore generazione credenziali sicure." => "Error generating secure credentials.",
        "Impossibile inviare la richiesta." => "Unable to send request.",
        "Una richiesta è già in corso, attendi qualche secondo." => {
            "A request is already in progress, wait a few seconds."
        }
        "Identità non ancora pronta: riprova tra 2 secondi." => {
            "Identity not ready yet: try again in 2 seconds."
        }
        "Errore generazione credenziali." => "Error generating credentials.",
        "Elaborazione richiesta già in corso..." => "Request is already being processed...",
        "Identità host non pronta." => "Host identity not ready.",
        "Impossibile rispondere alla richiesta." => "Unable to respond to request.",
        "Dispositivo pronto e visibile" => "Device ready and visible",
        "Condivisione in pausa" => "Sharing paused",
        "Questo PC è pronto per ricevere connessioni." => {
            "This PC is ready to accept connections."
        }
        "Connessioni in entrata messe in pausa." => "Incoming connections paused.",
        "Dispositivo disconnesso." => "Device disconnected.",
        "Qualità streaming aggiornata." => "Streaming quality updated.",
        "Voce già rimossa." => "Entry already removed.",
        "Attivazione permessi Admin + UAC..." => "Enabling Admin + UAC permissions...",
        "Apertura pagina Virtual Display Driver…" => "Opening Virtual Display Driver release page…",
        "Impossibile aprire la pagina Virtual Display Driver." => {
            "Unable to open the Virtual Display Driver page."
        }

        // System tray context menu
        "Apri Velox" => "Open Velox",
        "Invita Ospite..." => "Invite Guest...",
        "Copia Link Tailscale" => "Copy Tailscale Link",
        "Copia Link" => "Copy Link",
        "Copia Link LAN" => "Copy LAN Link",
        "Copia PIN" => "Copy PIN",
        "Chiudi Velox" => "Close Velox",
        "Esci" => "Exit",

        // TwinDesk × Aether Glass: Theme, Activity, Drop, Zero-Install QR Share & Palette
        "Tema: Scuro" => "Theme: Dark",
        "Tema: Chiaro" => "Theme: Light",
        "Tema: Sistema" => "Theme: System",
        "Stile: Glass" => "Style: Glass",
        "Stile: Simple" => "Style: Simple",
        "In riproduzione" => "Now playing",
        "Inviato via Drop" => "Sent via Drop",
        "Salvato in Drop (nessun dispositivo connesso)" => {
            "Saved in Drop (no connected device)"
        }
        "Salvato in Drop localmente" => "Saved locally in Drop",
        "Cronologia Drop svuotata" => "Drop history cleared",
        "Collega questo PC alla rete locale (Wi-Fi o Ethernet) per condividere via QR." => {
            "Connect this PC to local network (Wi-Fi or Ethernet) to share via QR."
        }
        "Impossibile avviare il server QR locale." => "Unable to start local QR share server.",
        "Contenuto sensibile protetto: non condivisibile via QR." => {
            "Protected sensitive content cannot be shared via QR."
        }
        "Appunti condivisi" => "Shared clipboard",
        "Gli appunti sono vuoti o protetti." => "Clipboard is empty or protected.",
        "Link QR copiato negli appunti!" => "QR share link copied to clipboard!",
        "Condivisione QR fermata." => "QR share stopped.",
        "Condivisione QR pronta sulla rete locale!" => "QR share ready on local network!",

        // ── Fase B: Explorer Context Menu, Auto-OTP, Battery Alerts & Phone Quick Actions ───
        "Invia con Velox" => "Send with Velox",
        "Condividi via QR (Velox)" => "Share via QR (Velox)",
        "Invia cartella con Velox" => "Send folder with Velox",
        "Telefono" => "Phone",
        "Codice 2FA copiato" => "2FA code copied",
        "Batteria telefono scarica" => "Phone battery low",
        "Batteria telefono carica" => "Phone battery full",
        "Impossibile inviare il comando al telefono." => "Could not send command to phone.",
        "Squillo inviato al telefono" => "Ring sent to phone",
        "Squillo interrotto" => "Phone ring stopped",
        "Non disturbare attivato sul telefono" => "Do Not Disturb enabled on phone",
        "Non disturbare disattivato sul telefono" => "Do Not Disturb disabled on phone",
        "Torcia accesa sul telefono" => "Phone flashlight turned on",
        "Torcia spenta sul telefono" => "Phone flashlight turned off",
        "Suoneria telefono: Normale" => "Phone ringer: Normal",
        "Suoneria telefono: Vibrazione" => "Phone ringer: Vibrate",
        "Suoneria telefono: Silenzioso" => "Phone ringer: Silent",
        "Menu click destro Explorer attivato" => "Explorer right-click menu enabled",
        "Menu click destro Explorer rimosso" => "Explorer right-click menu removed",

        // Fase B2 — Velox Web, Telefono (PhoneDataV2), Notchie & KVM Pro
        "Collega questo PC alla rete locale (Wi-Fi o Ethernet) per avviare Velox Web." => {
            "Connect this PC to your local network (Wi-Fi or Ethernet) to start Velox Web."
        }
        "Impossibile avviare Velox Web." => "Unable to start Velox Web.",
        "Velox Web avviato — inquadra il QR o inserisci il codice dal browser." => {
            "Velox Web started — scan the QR or enter the code from any browser."
        }
        "Velox Web fermato." => "Velox Web stopped.",
        "Link Velox Web copiato negli appunti" => "Velox Web link copied to clipboard",
        "Codice Velox Web copiato negli appunti" => "Velox Web code copied to clipboard",
        "Inquadra il QR o apri l'indirizzo dal browser su iPhone, Mac o Linux." => {
            "Scan the QR or open the URL in a browser on iPhone, Mac, or Linux."
        }
        "Nessun telefono collegato al momento." => "No phone connected right now.",
        "Aggiornamento dati telefono richiesto…" => "Requested phone data refresh…",
        "Download foto richiesto dal telefono…" => "Requested full photo download from phone…",
        "Tutte le foto visibili sono già state salvate." => {
            "All visible photos have already been saved."
        }
        "Fotocamera remota richiesta sul telefono…" => "Remote camera requested on phone…",
        "Scansione documento richiesta sul telefono…" => "Document scan requested on phone…",
        "SMS inviato al telefono…" => "SMS sent to phone…",
        "Seleziona una conversazione e scrivi un messaggio." => {
            "Select a conversation and type a message."
        }
        "Chiamata avviata sul telefono" => "Call started on phone",
        "Notchie attivato (Ctrl+Alt+N per espandere)" => {
            "Notchie enabled (Ctrl+Alt+N to expand)"
        }
        "Notchie disattivato" => "Notchie disabled",
        "Impostazioni KVM aggiornate." => "KVM settings updated.",
        "Apri Velox sul telefono per usare la fotocamera remota" => {
            "Open Velox on your phone to use the remote camera"
        }
        "Fotocamera aperta sul telefono" => "Camera opened on phone",
        "Fotocamera non disponibile sul telefono" => "Camera unavailable on phone",
        "Permesso fotocamera negato sul telefono" => "Camera permission denied on phone",
        "Foto ricevuta dal telefono" => "Photo received from phone",
        "Caricamento foto dal telefono non riuscito" => "Photo upload from phone failed",
        "Permesso SMS mancante sul telefono" => "SMS permission missing on phone",
        "Numero destinatario non valido" => "Invalid recipient number",
        "Operazione completata" => "Operation completed",
        "Operazione non riuscita" => "Operation failed",
        "QR di collegamento aggiornato." => "Link QR code refreshed.",

        // ── v0.26.0: Favorites, Phone Hub, Gamepad, Webcam, Velox Drive, Biometric & Near-Lock ─
        "Preferiti" => "Favorites",
        "Aggiungi ai Preferiti" => "Add to Favorites",
        "Rimuovi dai Preferiti" => "Remove from Favorites",
        "Aggiunto ai Preferiti ★" => "Added to Favorites ★",
        "Rimosso dai Preferiti" => "Removed from Favorites",
        "Controller Xbox 360 attivo" => "Xbox 360 Controller active",
        "Driver Xbox (ViGEmBus) pronto" => "Xbox driver (ViGEmBus) ready",
        "Driver Xbox (ViGEmBus) già attivo" => "Xbox driver (ViGEmBus) already active",
        "Driver Xbox installato, riavvio richiesto" => "Xbox driver installed, reboot required",
        "Installazione driver Xbox (ViGEmBus)…" => "Installing Xbox driver (ViGEmBus)…",
        "Modalità Gamepad Xbox attivata" => "Xbox Gamepad mode enabled",
        "Modalità Gamepad Xbox disattivata" => "Xbox Gamepad mode disabled",
        "Velox Camera attiva · URL MJPEG copiato" => "Velox Camera active · MJPEG URL copied",
        "Velox Camera disattivata" => "Velox Camera disabled",
        "Chiamata accettata sul telefono" => "Call answered on phone",
        "Chiamata rifiutata sul telefono" => "Call declined on phone",
        "Suoneria chiamata silenziata" => "Call ringer silenced",
        "Avvio app richiesto sul telefono…" => "Requested app launch on phone…",
        "Aggiornamento elenco app richiesto…" => "Requested phone app list refresh…",
        "Verifica impronta inviata al telefono…" => "Fingerprint verification sent to phone…",
        "Sincronizzazione in corso…" => "Sync in progress…",
        "Sincronizzazione Velox Drive avviata…" => "Velox Drive sync started…",
        "Cartella Velox Drive non disponibile" => "Velox Drive folder unavailable",
        "Cartella Velox Drive aperta" => "Velox Drive folder opened",
        "Impossibile aprire la cartella Velox Drive." => "Unable to open Velox Drive folder.",
        "File ricevuti su PC" => "Files received on PC",
        "File ricevuto su PC" => "File received on PC",
        "Trasferimento completato su PC" => "Transfer completed on PC",
        "File pronti per il lancio sul bordo KVM" => "Files staged for KVM edge flick",
        "Modalità schermo aggiornata: Specchia" => "Screen mode updated: Mirror",
        "Modalità schermo aggiornata: Estendi (2° Monitor)" => {
            "Screen mode updated: Extend (2nd Monitor)"
        }
        "Notifiche PC → Telefono attivate" => "PC → Phone notifications enabled",
        "Notifiche PC → Telefono disattivate" => "PC → Phone notifications disabled",
        "Non puoi collegarti a questo stesso dispositivo." => {
            "You cannot connect to this same device."
        }
        "Near-Lock attivato (blocco PC su disconnessione telefono)" => {
            "Near-Lock enabled (locks PC when phone disconnects)"
        }
        "Near-Lock disattivato" => "Near-Lock disabled",
        "Velox Drive attivato" => "Velox Drive enabled",
        "Velox Drive disattivato" => "Velox Drive disabled",
        "File pronti per il lancio KVM sul bordo schermo" => {
            "Files ready for KVM edge flick"
        }
        "Nessun telefono collegato" => "No phone linked",
        "Sincronizzazione cartella disattivata" => "Folder sync disabled",
        "Cartella Documents\\Velox Drive pronta" => "Documents\\Velox Drive folder ready",
        "Identità verificata dal telefono" => "Identity verified by phone",
        "In attesa di impronta sul telefono…" => "Waiting for fingerprint on phone…",
        "Verifica biometrica rifiutata" => "Biometric verification rejected",
        "Richiedi conferma impronta sul telefono collegato" => {
            "Request fingerprint confirmation on linked phone"
        }
        "Risposta chiamata inviata al telefono…" => "Call answer sent to phone…",
        "Installazione driver Xbox ViGEm in corso…" => "Installing Xbox ViGEm driver…",
        "Installazione driver Xbox ViGEm avviata…" => "Xbox ViGEm driver installation started…",
        "Controller Xbox 360 scollegato" => "Xbox 360 Controller unplugged",
        "Modalità schermo impostata su Specchia" => "Screen mode set to Mirror",
        "Modalità Estendi attiva (2° monitor automatico alla connessione)" => {
            "Extend mode active (auto 2nd monitor on connect)"
        }
        "Modalità Estendi selezionata · Installa Virtual Display nelle Impostazioni" => {
            "Extend mode selected · Install Virtual Display in Settings"
        }
        "Near-Lock attivo: il PC si bloccherà se il telefono si disconnette" => {
            "Near-Lock active: PC will lock if your phone disconnects"
        }
        "Cartella Velox Drive aperta in Esplora file" => {
            "Velox Drive folder opened in File Explorer"
        }
        "Richiesta verifica impronta inviata al telefono…" => {
            "Fingerprint verification request sent to phone…"
        }

        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::lookup;

    #[test]
    fn tray_table_entries_are_non_empty_and_cover_core_ui() {
        let probes = [
            "Impostazioni salvate",
            "Apri Velox",
            "Esci",
            "Chiudi Velox",
            "Invita Ospite...",
            "Copia Link Tailscale",
            "Copia Link",
            "Copia Link LAN",
            "Copia PIN",
            "Pronto",
            "In pausa",
            "Libero",
            "Conferma",
            "Solo vista",
            "Rinomina questo PC",
            "Connetti con Codice / Link",
            "Chiave Personale & PIN",
            "Invita un Ospite",
            "Aggiungi per Tag o Codice",
            "Modifica Username Velox",
            "Controlla aggiornamenti",
            "Sto cercando i dispositivi...",
            "Connessione in corso...",
            "In attesa che l'altro dispositivo accetti...",
            "Dispositivo pronto e visibile",
            "Condivisione in pausa",
            "Qualità streaming aggiornata.",
            "Disattivo",
            "Bordo Destro",
            "Bordo Sinistro",
            "Bordo Superiore",
            "Bordo Inferiore",
            "Avvia Velox come Amministratore per usare Directory Globale e Amici.",
            "Apertura pagina Virtual Display Driver…",
            "Impossibile aprire la pagina Virtual Display Driver.",
            "Invia file…",
            "Offline · WoL pronto",
            "Trascina il file sopra la card di un dispositivo online",
            "Il dispositivo è offline: accendilo o connettiti prima di inviare file.",
            "Collega prima questo dispositivo (1 click su Connetti) per inviare file direttamente.",
            "Trasferimento già in corso su questo dispositivo.",
            "Invio in corso…",
            "Connessione…",
            "Annullamento…",
            "✓ Inviato",
            "Invio annullato",
            "Invio non riuscito",
            "Cronologia appunti svuotata",
            "Copiato negli appunti",
            "Inviato al dispositivo",
            "Link aperto nel browser",
            "ReZume inviato al dispositivo",
            "Impossibile inviare ReZume al dispositivo.",
            "Notifica Android",
            "Risposta rapida — Velox",
            "Risposta inviata al telefono",
            "Notifica ignorata",
            "Questo PC",
            "Dispositivo remoto",
            "ora",
            "QR di collegamento aggiornato.",
        ];
        for key in probes {
            let en = lookup(key).unwrap_or_else(|| panic!("missing tray_table key: {key}"));
            assert!(!en.trim().is_empty(), "empty translation for {key}");
        }
    }
}
