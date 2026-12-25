# PROJECT_GRAPH.md — Velox (Native Bidirectional Low-Latency Remote Desktop)

> Mappa di navigazione del progetto (aggiornare a ogni aggiunta/spostamento di moduli, simboli pubblici o dipendenze).

## 0. Stato Progetto & Matrice Dispositivi
- **Stato attuale:** **TUTTE LE FASI 1–5 + PARSEC KILLER + AG-SYNC BIDIREZIONALE + HOSTING OPT-IN + FORTRESS SECURITY + ALWAYS-ADMIN ZERO-UAC + DIRECTX 12 OPZIONALE + KICK/BLOCCA DAL BADGE + SISTEMA AMICI `Username#12345` + ZERO-FRICTION UI PC/ANDROID + QR CODE NATIVO + mDNS/UDP RICERCA PER NOME + TWINDESK KILLER (`fx2` RESUMABLE CHUNKED TRANSFER, SOFTWARE KVM EDGE-CROSSING, `tdv2` INPUT DATAGRAM LANE, DSCP QoS, WAKE-ON-LAN, MEDIA REMOTE, REZUME `OpenUrl` ZERO-SYSTEM-BROWSER, CRONOLOGIA APPUNTI 20 CLIP, PASSWORD-SAFE CLIPBOARD, ANDROID QUICK SETTINGS TILE, STYLUS/S-PEN, `Ctrl+K`, QUIET-WHEN-IDLE, BULLETPROOF `PackageInstaller` & ZERO-STALE P2P UPDATER) (`v0.18.0`) IMPLEMENTATE, VERIFICATE & AUDITATE (2 ROUND AUDIT OSTILE ISOLATO PASS — `v0.18.0`, `307/307` test Rust OK, `0` warning Clippy/Inno/Kotlin, `0` errori `lintDebug`)**
  - **TwinDesk Killer Engine (`v0.18.0`, `clipboard_history.rs`, `file_sync.rs`, `kvm.rs`, `protocol.rs`, `settings.rs`, `transport.rs`, `lib.rs`, `updater.rs`, `tray.rs`, `ui_d2d.rs`, `overlay_d2d.rs`, `window.rs`, `VeloxClipboardTileService.kt`, `ClipboardHistoryStore.kt`, `TouchController.kt`, `MainActivity.kt`, `QuickKeyBar.kt`):**
    - **`fx2`-Beater Resumable Chunked Transfer (`file_sync.rs` + `file_sync_host.rs` + `client-windows` + `core-ffi`):** trasferimenti interrotti di file `>= 256 KiB` salvano `.velox-resume/<sha256>.part` verificati con handle `File` anti-TOCTOU/reparse (`VerifiedLocalResume` sotto `RESUME_LOCK`) e riprendono dal byte esatto con verifica SHA-256 prefisso + SHA-256 finale + fallback automatico `v0.17` (`ResumeHandshakeUnsupported` -> `send_push_stream_legacy`/`request_pull_stream_legacy`).
    - **Software KVM Edge-Crossing (`kvm.rs` + `settings.rs::KvmEdge` + `HostEvent::SessionModeChanged { kvm_only }`):** attraversa il bordo configurato dello schermo (`virtual_screen_rect()` multi-monitor safe, anti-bounce `80ms`, `SetCursorPos` verificato prima dell'aggancio) per controllare un altro PC/Android con **solo Mouse + Tastiera + Appunti (`0%` GPU video encoding, `< 1 ms` LAN su datagrammi `tdv2` + `CoalescedMouseSlot` lock-free + canale discreto unbounded anti-drop + `catch_unwind` su hook LL)**. Rientro garantito via bordo opposto, `Ctrl+Alt+S` (tracciamento `KvmModifierState` pre-swallow con esclusione `AltGr`), `Esc×3` o disconnect.
    - **ReZume URL Handoff (`OpenUrl`), Media Remote & Cronologia Appunti (20 clip):** `validate_safe_http_url` strettamente US-ASCII stampabile + `%[0-9A-Fa-f]{2}` (immune a Unicode best-fit su `url.dll!FileProtocolHandlerA` e `%ENV%`), aperto sul PC **mai come `SYSTEM` né Administrator** (token utente console con `UserEnvBlockGuard` obbligatorio o de-elevazione Medium da token Explorer via `CreateProcessWithTokenW` + path assoluto `{sys_dir}\url.dll`); Media Remote (`⏮ ⏯ ⏭` via `SendInput` con rate-limit 12/s); Cronologia Appunti 20 elementi (password-safe fail-closed su Host, Client e Android, svuotata su disconnect, accessibile in Windows Overlay `Ctrl+Shift+M` → `Cronologia Appunti` e Android `QuickControlsPanel` con chip `Apri` ReZume solo verso PC).
    - **Android Native Power-Ups & Windows `Ctrl+K` / Quiet-When-Idle / Zero-Stale P2P:** Quick Settings Tile Android (`VeloxClipboardTileService` protetto da token CSPRNG 128-bit single-use TTL 15s in `VeloxTileBridge` + reset su disconnect per `sessionId`), supporto nativo **Stylus / S-Pen** (`TouchController.kt`, precisione 1:1 sub-pixel + barrel button destro + palm rejection `220ms`), `Ctrl+K` Quick Command Palette su Dashboard Windows (`/qr`, `/pausa`, `/impostazioni`, `/rinomina`, `/aggiorna`, `/kvm` + `Invio`), **Quiet-When-Idle** (0% polling/repaint a finestra minimizzata/background), e fix definitivo `resolve_windows_serve_binary` (serve sempre `current_exe()` prima di `updates/Velox.exe`).
  - **Zero-Friction UI & Ricerca Automatica per Nome + QR Code Nativo (`v0.17.0`, `qr.rs`, `mdns.rs`, `settings.rs`, `discovery.rs`, `ui_d2d.rs`, `tray.rs`, `QrScannerDialog.kt`, `ConnectScreen.kt`, `StreamScreen.kt`, `QuickKeyBar.kt`):**
    - **Home Zero-Attrito (PC + Android):** rimossi IP raw, porte, bitrate, codec, tag/chiavi, badge `LAN`/`TS`, log e debug dalla schermata principale (tutto organizzato in **`⚙ Impostazioni → Avanzate`** collassabile di default). La Home mostra solo: barra di ricerca dispositivi in tempo reale + pulsante **QR Code** (Direct2D pixel-perfect ISO 18004 su PC; Camera2 + ZXing offline `com.google.zxing:core:3.5.3` su Android) + card pulite grandi (`Nome`, pallino verde/grigio `Online`/`Offline`, pulsante grande **`Connetti`**). Su PC: barra compatta **"Questo PC"** con nome modificabile (`device_name`), toggle reale **"Pronto per la connessione" ON/OFF** (`host_accepting_connections` applicato su `QuicHostServer`, discovery LAN/mDNS e `velox-signaling`), modal QR e sessione collegata con `Disconnetti`.
    - **Auto-Discovery per Nome (LAN UDP `:47986` + mDNS `_velox._udp.local.` `224.0.0.251:5353` + Tailscale + USB Tethering):** annuncio automatico del nome leggibile modificabile su tutte le schede LAN (`IP_MULTICAST_IF` per-interfaccia + regola Firewall Fortress `UDP 5353` `LocalSubnet`), filtro `matches_device_search_query` in tempo reale su *I miei dispositivi* e *Trovati in rete*, **primo collegamento in 1 tap** (`FriendRequest` TLS 1.3 con codice anti-MITM → conferma sul PC → salvataggio automatico + streaming immediato; identità `velox_id` distinte mai fuse su collisioni RFC1918).
    - **Android `StreamScreen` pulito + Safe-Area Notch:** schermo intero pulito con `WindowInsets.displayCutout` + `WindowInsets.safeDrawing`, telemetria nascosta di default (`isStatsHudEnabled = false`), e **un solo bottone discreto flottante** draggabile con snap ai bordi che apre `QuickControlsPanel`.
  - **TwinDesk Engineering Superpowers (`v0.17.0`, `wol.rs`, `protocol.rs`, `transport.rs`, `clipboard.rs`, `ClipboardSync.kt`, `lib.rs`, `MainActivity.kt`, `AppUpdater.kt`, `UpdateInstallReceiver.kt`, `updater.rs`):**
    - **`tdv2`-Style Zero-HoL Input Datagram Lane & DSCP QoS:** movimenti mouse inviati su datagrammi QUIC cifrati da 13 byte (`[0x49, seq, x_norm, y_norm]`) con retransmit automatico posizione finale a `+8ms`/`+24ms`, fence FIFO prima di click/tasti, scarto out-of-order, blocco `ViewOnly` e marcatura socket best-effort **DSCP CS4 (`0x80`)**.
    - **Wake-on-LAN 1-Tap (`wol.rs` + `SendARP`):** rilevamento automatico MAC address LAN via `SendARP` (4-byte aligned), auto-salvataggio atomico in `friends.json`/`VeloxPrefs` (`updateSavedFriendMacAddress`), doppio bottone affiancato **`Accendi`** + **`Connetti`** sulle card Offline con MAC salvato (sia PC sia Android) per accendere in LAN senza mai precludere connessioni remote Tailscale/WAN.
    - **Azioni PC da Remoto (`PowerAction::{Lock, Sleep}` + `SetHostVolume`):** controllo Volume PC (con sentinel `HOST_VOLUME_KEEP_LEVEL = 255` affinché `Muto` non alteri mai il livello audio di Windows, applicato via WASAPI `IAudioEndpointVolume` COM RAII) e **`Blocca PC` / `Sospendi PC`** con conferma inline 2-step, blocco `ViewOnly`, cooldown 2s e audit log.
    - **Clipboard Password-Manager Safe:** skip automatico dei segreti protetti da password manager su Windows (`ExcludeClipboardContentFromMonitorProcessing`, `Clipboard Viewer Ignore`, `CanIncludeInClipboardHistory == 0`, `CanUploadToCloudClipboard == 0`) e Android (`ClipDescription.EXTRA_IS_SENSITIVE` + chiave legacy).
    - **Android Share Sheet (`Condividi → Invia al PC con Velox`):** `ACTION_SEND` / `ACTION_SEND_MULTIPLE` su `MainActivity` (`singleTop`, filtro rigoroso anti-`file://` e anti-bypass `userId@` del proprio `FileProvider`, chiusura automatica cross-task post-staging tramite `onStagingFinished`, banner `PendingShareBridge` in Home).
    - **Bulletproof Android Updater (`PackageInstaller` Session API + `android_meta.json`):** server P2P `:47987` espone `android_*` solo se `updates/android_meta.json` combacia con lo SHA-256 reale dell'APK (mai più APK vecchi spacciati per nuove versioni); lato Android `AppUpdater.kt` rifiuta `archiveVersionCode <= currentVersionCode`, verifica `expectedVersionName` e firma, usa `PackageInstaller.Session` + `UpdateInstallReceiver` (`UpdateInstallBus`) con diagnostica reale in italiano e auto-ripresa su `ON_RESUME` dopo *"Origini sconosciute"*.
  - **Sistema Amici Parsec-Style `Username#12345` Non Ripetibile (`v0.15.0`, `friends.rs`, `settings.rs`, `protocol.rs`, `transport.rs`, `signaling`, `core-ffi`, `discovery.rs`, `service.rs`, `lib.rs`, `ui_d2d.rs`, `tray.rs`, `installer/velox.iss`, `client-android`):**
    - **Identità `Username#XXXXX` univoca e mai ripetibile:** username personalizzabile (`3–24` caratteri ASCII) direttamente durante il **Wizard di installazione Windows** (`installer/velox.iss` pagina custom *"Scegli il tuo Username Velox"* → `--username`, saltata su aggiornamenti silenziosi per preservare il tag esistente) o modificabile in qualsiasi momento da Windows (`Modifica` nella card `QUESTO PC`) e Android (`EditUsernameDialog`). Il codice a **5 cifre (`#00000`–`#99999`)** viene generato via permutazione biiettiva CSPRNG a periodo completo (`(seed + step * 79_193) % 100_000`) con cronologia permanente `retired_tags` (cap 32) + registro anti-collisione su `velox-signaling` (`TagOwner` legato a `owner_token` persistente anti-hijacking, rate-limit rename `3/10m` e anti-enumerazione `10/5m`).
    - **Richieste di Amicizia Live Cifrate su TLS 1.3 (`ControlMessage::{FriendRequest, FriendRequestResponse}`):** basta digitare **`Cosmin#48291`** in **`+ Aggiungi Amico`** (su PC Windows o Android) → risoluzione automatica via LAN broadcast / Tailscale (`VLXDISC1` con `"user_tag"` su PC e Android Phone Host) o Signaling P2P (`LookupByTag` con `requester_id` effimero) → connessione TLS 1.3 con verifica reale del certificato leaf SHA-256 + codice visivo anti-MITM (`XXXX-XXXX` mostrato su entrambi i lati) → popup nativo di accettazione sul ricevente (`Libero` / `Conferma` / `Rifiuta`, sanitizzato contro Unicode Bidi) → scambio automatico di segreti CSPRNG 80-bit unici per-amico (accesso inbound mittente sempre bloccato su `AskApproval`, zero privilege escalation; auth inbound reale su Android Phone Host via `FfiInboundFriendGrant` + `PhoneConnectionApprovalCallback`; lock cross-processo `Global\VeloxFriendsLock` su Windows). Retrocompatibilità totale con link `velox://friend?...`.
  - **Motore Grafico DirectX 12 Selezionabile su PC (`v0.14.0`, `settings.rs`, `render_d3d12.rs`, `window.rs`, `lib.rs`, `input_map.rs`, `ui_d2d.rs`, `tray.rs`):**
    - Enum `GraphicsEngine::{DirectX11, DirectX12}` (`client_graphics_engine` in `settings.json`, default `DirectX11`), selettore **`Motore Grafico` (`DirectX 11` / `DirectX 12`)** in **`⚙ Impostazioni → Client (Viewer)`** (8 righe), flag CLI `--renderer <d3d11|d3d12>` su `velox-client` / `Velox.exe --viewer`, e badge live **`DX12`** in titlebar HUD & Overlay stats (`HudTelemetry::dx12_active`).
    - Renderer nativo **DirectX 12 (`crates/client-windows/src/render_d3d12.rs`, `D3d12VideoRenderer` + enum unificato `VideoRenderer`):** `ID3D12Device` + `ID3D12CommandQueue` + `IDXGISwapChain3` (`FRAME_LATENCY_WAITABLE_OBJECT` `SetMaximumFrameLatency(1)` con wait 16ms + `ALLOW_TEARING` con fallback difensivo `DXGI_ERROR_INVALID_CALL`), shader HLSL BT.709 NV12→RGB compilato via `D3DCompile` con clamp half-texel anti-bleed `1920x1080/1088` (8 root constants), upload buffer doppio (`BUFFER_COUNT = 2`) per `CpuNv12` con replicazione padding dispari, **Zero-Copy GPU-to-GPU Media Foundation D3D11→D3D12** sullo stesso adapter LUID con `SHARED_NTHANDLE`, shared fence `ID3D11Fence`/`ID3D12Fence` obbligatoria + `d11_context.Flush()` anti-deadlock + barriere esplicite `COMMON <-> PIXEL_SHADER_RESOURCE`, probe upfront in `new()` con fallback automatico pulito a DirectX 11 (anche su TDR/errori runtime in `window.rs`).
  - **Apertura Sempre Admin (Zero UAC) + Avvio Automatico con Windows Configurabile (`v0.13.0`, `service.rs`, `lib.rs`, `ui_d2d.rs`, `tray.rs`):**
    - **`VeloxAutostart` Scheduled Task (`AtLogOn`, `GroupId=S-1-5-32-544`, `RunLevel=HighestAvailable`, batteria OK):** avvia automaticamente Velox come Amministratore all'accensione di Windows senza prompt UAC; attivabile/disattivabile in tempo reale in **`⚙ Impostazioni → Host → Avvio con Windows`** (`VeloxSettings::auto_start_windows`, default `true`).
    - **Apertura manuale sempre elevata (Zero UAC, Zero LPE):** cliccando l'icona di `Velox.exe` da Explorer (token Medium), `run_gui_app()` segnala `Global\VeloxRequestUiLaunch` a `VeloxService`, che verifica `TokenElevationTypeLimited`/`Full` sul console user (rifiutando utenti non-Admin -> zero LPE!), estrae il `TokenLinkedToken` elevato dell'utente e avvia `C:\Program Files\Velox\Velox.exe --gui` come utente Administrator (o segnala `Global\VeloxShowExistingUi` per focalizzare la finestra già aperta).
  - **Aggiornamenti In-App completi (Minor & Major Update) + Check Automatico GitHub all'Avvio (`v0.13.0`, `updater.rs`, `ui_d2d.rs`, `tray.rs`, `AppUpdater.kt`, `ConnectScreen.kt`):**
    - Check automatico all'avvio su GitHub Releases + Peer Tailscale (`:47987`) con **banner cliccabile in evidenza** in cima alla Dashboard Windows e su Android (con tag esplicito **`MAJOR UPDATE`** quando cambia la versione major, es. `1.0.0`).
    - Fix critico `is_installer` in `parse_peer_manifest_update` + download diretto `Velox-Setup.exe` (via HTTPS GitHub o Peer Tailscale con SHA-256 obbligatorio) + installazione silenziosa senza UAC (perché Velox gira già da Admin) + pulsante **`GitHub Token`** in `⚙ Impostazioni` per repo privati.
  - **Badge Flottante sul PC Controllato con Kick & Kick+Blocca (`v0.14.1`, `session_badge.rs`, `service.rs`, `lib.rs`, `tray.rs`, `ui_d2d.rs`, `transport.rs`):**
    - Pillola flottante Direct2D `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` (`312×34` DIP) in alto al centro sul PC controllato (**`● Controllato da <Nome PC> ▾`** / **`● Osservato da <Nome PC> ▾`**) con **tasto 1-click inline `Kick`** direttamente sulla pillola (oltre al mini tasto **`Kick`** nella card `QUESTO PC` della Dashboard quando un dispositivo è connesso).
    - Al click si espande (`336×204` DIP) mostrando **Nome PC & piattaforma**, **Indirizzo IP**, **Posizione** (LAN / Tailscale / Geo-IP WAN asincrono), **Modalità** e 2 azioni immediate: **`Kick ospite`** (`Global\VeloxKickClient`, espulsione istantanea) e **`Kick & Blocca (5m)`** (`Global\VeloxKickBlockClient`, espulsione + blocco IP 5 minuti in `PairingRateLimiter` con enforce incondizionato pre-accept/handshake/hole-punch, emissione garantita `HostEvent::ClientDisconnected`, `SecurityAuditKind::ClientKicked` e SDDL `EVENT_MODIFY_STATE` anti-signal-theft).
  - **Fortress Security Hardening (`v0.12.0` — Stealth Blackhole, Anti-Botnet, Zero-UPnP & Firewall Zero-Exposure):**
    - **Pre-QUIC Stealth Blackhole (`crates/core/src/transport.rs`, `VeloxMuxUdpSocket::poll_recv`):** con `host_allow_public_wan = false` (default), qualsiasi pacchetto UDP non richiesto da IP Internet pubblici (WAN) viene droppato silenziosamente (0 byte di risposta, invisibile a `zmap`/scanner) prima ancora che Quinn/TLS 1.3 lo elabori — sia su Host Windows sia su Android `Share Phone`. Supporta allowlist dinamica selettiva (`punched_wan_peers` TTL 120s / `authenticated_wan_ip`) solo per amici autenticati via signaling P2P.
    - **Anti-Brute-Force Militare & Blocco Chiave Personale da WAN (`transport.rs`):** backoff esponenziale per-IP (`30s → 2m → 10m → 30m → 60m`, strike retention 2h) + **lockout globale anti-botnet** (`≥15` errori su tutti gli IP in 5 min → 5 min blocco totale) + delay anti-timing `150ms` + **Chiave Personale vietata su IP WAN pubblici** (accettata solo da LAN/Tailscale; su WAN solo segreto Amico 80-bit o PIN effimero).
    - **Zero UPnP Automatico & Windows Firewall Blindato (`settings.rs`, `lib.rs`, `service.rs`, `updater.rs`):** `host_allow_public_wan: bool = false` disabilita `spawn_nat_upnp_thread` di default (nessuna porta aperta sul router); Windows Firewall limita `UDP 47984/47986` solo a `LocalSubnet` (`Private,Domain`) e `100.64.0.0/10` (`Tailscale`), **zero regole `Any/Any`**, e `TCP 47987` (P2P updater) binda **esclusivamente `<tailscale_ip>:47987`** (MAI `0.0.0.0:47987`, disattivato se Tailscale è spento, rimossa regola LAN TCP `47987`).
    - **Audit Log Tamper-Protected & Generatore Chiave 80-Bit (`lib.rs`, `service.rs`, `ui_d2d.rs`, `tray.rs`):** `SecurityAuditCallback` scrive `C:\ProgramData\Velox\security_audit.log` (rotazione `512 KiB`, anti-reparse/symlink, DACL `SYSTEM+Admins` only); pulsante 1-click **`Gen`** nella card `CHIAVE PERSONALE` (genera & copia chiave CSPRNG 80-bit `XXXX-XXXX-XXXX-XXXX`) + avviso ambra su chiavi `< 8` caratteri.
  - **Single-File Windows Wizard Installer (`Velox-Setup.exe`, `~5.12 MB`, `installer/velox.iss` + `scripts/build-installer.ps1`):** Installer grafico unico Inno Setup 6 (`PrivilegesRequired=admin`, LZMA2/max, 0 warning): arresta pulitamente `VeloxService`/istanze precedenti senza ritardi né `SC_ACTION_RESTART`, installa `C:\Program Files\Velox\Velox.exe`, esegue `Velox.exe --install-service --silent --no-relaunch --no-desktop-shortcut` (Servizio `SYSTEM` in standby opt-in + UAC + Lock Screen + `SendSAS` + ACL blindate + Firewall Fortress), crea collegamento Desktop unico + Menu Start, registra disinstallazione pulita via `Velox.exe --uninstall-service --silent` e avvia Velox automaticamente. GitHub Releases pubblica **solo 2 file**: `Velox-Setup.exe` e `Velox-Android.apk` (zero `.zip`, zero `.bat`, zero `.ps1`).
  - **Hosting Rigorosamente Opt-In ("Solo se entrambi hanno Velox aperto") + Scelta `Chiusura (X)` (`v0.11.0`):** `VeloxService` (`LocalSystem`) crea il mutex `Global\VeloxUiActive` + auto-reset event `Global\VeloxUiWake` (`IU` `SYNCHRONIZE|MUTEX_MODIFY_STATE` / `EVENT_MODIFY_STATE`) e resta **dormiente a 0 porte aperte** finché l'utente non apre `Velox.exe` (`UiPresenceGuard`). In `⚙ Impostazioni → Host` è configurabile **`Chiusura finestra (X)`** (`close_to_tray`, default **`Chiudi del tutto`** → chiude subito Velox e ferma `--system-host` in < 100ms; oppure **`Rimani nel Tray`**).
  - **Deduplicazione Rigorosa Dispositivi Accessibili (Windows + Android, `v0.11.0`):** 1 sola card per dispositivo fisico (`Libero` > `Conferma` > `Solo vista`); quando esiste accesso `Libero` (`Unattended`) per un dispositivo, vengono nascosti automaticamente duplicati `Ospite` (`INV-*`), versioni a privilegio inferiore e peer raw Tailscale/LAN dello stesso dispositivo (mantenendo lo stato `Online` unificato e i segreti `INV-*` intatti su disco).
  - **Windows Desktop App & Service (`Velox.exe`, `~13.17 MB` single-exe GUI + `VeloxService` `SYSTEM` / `velox-host.exe` CLI):** App desktop nativa **GPU Direct2D + DirectWrite** widescreen stile Parsec (`Velox v0.15.0`, `860×550` DIPs, apertura **in finestra di default**, sempre elevata Admin zero-UAC, zero WebView/Electron, zero PowerShell):
    - **UI Flagship Direct2D + Impostazioni (`ui_d2d.rs` + `tray.rs`):** sidebar sinistra (`272 DIP`) con emblema Velox + aurora glow + badge cliccabile 1-click (`● SYSTEM+UAC · Controllo totale` / `Attiva Admin + UAC (1-click) →`) + card `QUESTO PC` + griglia 2 colonne Card Dispositivi (`Avvia ▶`) e vista nativa **`⚙ Impostazioni`** (`Host` + `Client`, `settings.json` con hot-reload 2s in `VeloxService` e fallback locale Companion Mode).
    - **Ag-Sync Integrato Bidirezionale & Rich Clipboard Istantanea (`v0.10.0`, `file_sync.rs` + `file_sync_host.rs` + `clipboard.rs`):**
      - **Trasferimento File & Progetti PC ↔ PC e Android ↔ PC sul tunnel QUIC `0x05`** (zero porte extra, `Semaphore(4)`): **Smart Exclude Ag-Sync** (`node_modules`, `target`, `.gradle`, `dist`, `build`, `.next`, `.venv`, mantenendo `.git`, `.agent`, `.env`, `.sqlite`), verifica **SHA-256**, staging atomico RAII + backup `.velox-backups/`, `ImpersonateLoggedOnUser` RAII in `VeloxService` `SYSTEM`.
      - **Hardening NTFS Reparse & Browsing Bidirezionale Completo (`v0.10.0`):** whitelist fail-closed del tag reparse via `FindFirstFileW` (`IO_REPARSE_TAG_CLOUD*`, `IO_REPARSE_TAG_ONEDRIVE`, `IO_REPARSE_TAG_WOF` consentiti -> supporto completo **OneDrive / Known Folder Move**; symlink `0xA000_000C`, junction NTFS `0xA000_0003` e tag sconosciuti sempre bloccati su **tutti gli antenati root→target**), browsing sicuro di `Desktop`, **`OneDrive / Desktop`**, `Documenti`, `Download`, **dischi fissi secondari `D:\`..`Z:\`** (verifica `QueryDosDeviceW` anti-`subst` + canonical root) e cartelle top-level non di sistema su `C:\`, con **`PathAllowFilter` (`is_forbidden_nested_browse_or_pull_path`)** applicato su `ListDir`/`PullStart`/`walk_dir_iterative` (blocca sempre `ProgramData`, `Windows`, `AppData`, `.ssh`, `.aws`, `.gnupg`, `.kube`, `.docker`, ecc. preservando `.git`/`.agent`/`.env`).
      - **Clipboard Istantanea Bulletproof (`Ctrl+C` ↔ `Ctrl+V`):** `HostClipboardDaemon` (`HWND_MESSAGE`, `WM_CLIPBOARDUPDATE` < 1 ms, `apply_remote_sync(180ms)`, validazione `CF_HDROP` sotto `ActiveUserFsScope` + pre-validazione lessicale anti-UNC/NT-device/ADS in `push_clipboard_files_to_client`), **Testo 2 MiB + Immagini PNG/DIB 8 MiB + File `CF_HDROP` bidirezionali** (Host `Ctrl+C` → Client `Ctrl+V` anche su OneDrive/D:\ + auto-clipboard `CF_HDROP` anche dopo download `PullRemotePath`!).
    - **Self-Installer & Uninstaller Nativo (`Velox.exe --install-service` / `--uninstall-service`), Lista Amici & P2P, Media Zero-Copy VRAM (`3.23 ms` encode / `5.75 ms` totali su RTX 3090 HDR), Multi-Monitor, `MatchClient` RAII, WASAPI Echo Cancel, MoQ Per-GOP Uni-Streams di default + FEC opt-in, Auto-Updater P2P + GitHub `Velox-Setup.exe` SHA-256 obbligatorio (`0.10.0`, `DEFAULT_ANDROID_VERSION_CODE=13`).**
  - **Windows Client (`velox-client.exe` & embedded `Velox.exe --viewer`):** Viewer nativo Win32 **in finestra di default** con **motore selezionabile DirectX 11 / DirectX 12** (`--renderer d3d11|d3d12`, **Zero-Copy VRAM MF Decoder → `D3d11VideoRenderer` / `D3d12VideoRenderer`** `< 1 ms`), **Drag & Drop diretto (`WM_DROPFILES`)**, **Overlay Direct2D (`Ctrl+Shift+M` / `Ctrl+Shift+F`)** con **pillola collassata 1-click `V` + `⇄ File`** + **toast auto-dismiss 6s visibile anche a menu chiuso**, vista **`File & Progetti`** (`INVIA → PC CONTROLLATO` + `SCARICA ← PC CONTROLLATO` con **click diretto sull'intera riga del file**, `↓` su cartelle, retry automatico browse e **auto-clipboard `CF_HDROP` dopo ogni download**), Clipboard istantanea, Relative Mouse (`Ctrl+Shift+R`), Multi-Monitor (`Ctrl+Shift+D`), `WH_KEYBOARD_LL`, HUD `Enc · Dec · Net ms · DX12 · ZC · FEC`.
  - **P2P Signaling Server (`velox-signaling.exe`, `~2.18 MB`):** Server STUN/Signaling UDP self-hosted.
  - **Android Dual-Mode App (`app-debug.apk` `~16.7 MB` / `app-release-unsigned.apk` R8 `~7.22 MB`, `v0.16.0` `versionCode = 22`, `0` errori `lintDebug`, `0` warning Kotlin):**
    - **Viewer (`Connect` -> `StreamScreen` · PC e Android ↔ Android):** design flagship **Midnight Obsidian + Aurora**, **deduplicazione dispositivi** (`dedupedFriends` / `dedupedPeers`), pulsante 1-tap `↻ Aggiorna`, Stats HUD stile Parsec, **Multi-Monitor `M1/2`**, **Audio/Muto**, **Tastiera IME attiva anche per Android ↔ Android** (`TextInput`) + barra `Back`/`Home`/`Recents`/`Notifications`/`Lock Screen`, **pill `File` → `FileTransferSheet` (Ag-Sync)**, **pill 1-tap `Appunti`** + sync su `onWindowFocusChanged(true)` + **Immagini PNG clipboard via `FileProvider`**.
    - **Phone Host (`Share Phone`):** `MediaProjection` + `ScreenEncoder` H.264 HW + `VeloxAccessibilityService` rootless + **ricezione file da PC (`onFileReceived` → `MediaStore.Downloads` + notifica) & immagini clipboard (`onClipboardImage`) + browse/pull sandboxato**.
- **Ambiente configurato (zero-UAC user-space):**
  - GPU: NVIDIA RTX 3090 (24 GB, driver `621.47`, monitor `2560x1440` HDR), `nvEncodeAPI64.dll` + `mfplat.dll` verificati.
  - Rust: `rustc 1.100.1` (`stable-x86_64-pc-windows-gnullvm` + `aarch64-linux-android`), `cargo-ndk 4.1.2`.
  - C/C++ & Android: `llvm-mingw` (`clang 23.1.8`, `lld`, `llvm-dlltool`), `CMake 4.5.2`, `Temurin JDK 17.0.21`, `Gradle 8.11.1`, `Android SDK` (`android-35`/`36`, `adb 37.0.3`, `NDK 27.2.12479018`), `gh 2.108.0`.

| Fase | Obiettivo | Stato |
|---|---|---|
| **Fase 1** | Toolchain, monorepo bidirezionale (`core`, `core-ffi`, `host-windows`, `client-windows`, `client-android`) | `DONE` |
| **Fase 2** | Streaming LAN: DXGI (SDR+HDR) + MF/NVENC / Android `MediaProjection`+`MediaCodec` -> QUIC Datagrams -> `TextureView`/`MediaCodec` & Windows Viewer | `DONE` |
| **Fase 3** | Controlli & Input bidirezionali: Trackpad 1/2/3 dita, Touch Diretto, Pinch-to-Zoom/Pan, `QuickKeyBar` + IME, Win32 `SendInput`, Android `AccessibilityService` | `DONE` |
| **Fase 4** | Audio WASAPI <-> Pure-Rust Opus (`mousiki`) <-> `AudioTrack`, Clipboard sync bidirezionale, TLS 1.3 cert-pinning + Pairing PIN/URI `velox://pair?...`, System Tray | `DONE` |
| **Fase 5** | ABR AIMD (`AbrController`), Quality Profiles (`Auto`/`4G`/`Balanced`/`Ultra`), Signaling/STUN P2P self-hosted (`crates/signaling`), hardening sicurezza & audit | `DONE` |

---

## 1. Mappa File & Simboli Principali

```text
Parsec ma Meglio/
├── .agent/rules/protocollo-rigido.md           # Regole operative Always-On
├── .gitignore / Cargo.toml / Cargo.lock        # Workspace Rust (5 crate)
├── README.md                                   # Showcase GitHub (banner, screenshot reali Windows/Android, Mermaid, benchmark, quick start)
├── PROJECT_GRAPH.md                            # Questa mappa
├── docs/assets/                                # `hero-banner.png`, `velox-icon.png`, `windows-dashboard.png`, `android-connect.png`, `android-share.png`
├── installer/
│   └── velox.iss                               # **Wizard unico Windows Inno Setup 6 (`Velox-Setup.exe`, `v0.15.0`)**: `PrivilegesRequired=admin`, pagina custom *"Scegli il tuo Username Velox"* (`--username`, saltata in `/VERYSILENT`), stop pulito `VeloxService`, installa `%ProgramFiles%\Velox\Velox.exe`, `--install-service --silent --no-relaunch --no-desktop-shortcut`, `[UninstallRun]` `--uninstall-service --silent`, 0 warning
├── scripts/
│   ├── build-android-ffi.ps1                   # Build arm64-v8a (-P 26) + uniffi-bindgen Kotlin
│   ├── build-installer.ps1                     # Compila release `Velox.exe` + `ISCC.exe installer\velox.iss` -> `target\release\Velox-Setup.exe` + SHA-256
│   └── install-host-elevated.ps1               # Script CLI opzionale dev/enterprise (sostituito nelle release da `Velox-Setup.exe`)
├── crates/
│   ├── core/                                   # Crate `velox-core` (113 unit/integration test)
│   │   └── src/
│   │       ├── lib.rs                          # CORE_VERSION, PROTOCOL_VERSION(1), VIDEO_HEADER_LEN(16), MAX_DATAGRAM_PAYLOAD(1120), MAX_FRAME_BYTES(8MiB), MAX_FRAGMENTS(7490), DEFAULT_PORT(47984), export `fec`, `file_sync`, `settings`, `friends`, `nat`, `qr`, `mdns`, `wol`, `clipboard_history`
│   │       ├── clipboard_history.rs            # **Cronologia Appunti Sicura (`v0.18.0`, zero-dep)**: `ClipboardHistory` cap 20, 64 KiB, dedup SHA-256, preview single-line 96 char anti-Bidi
│   │       ├── qr.rs                           # Pure-Rust ISO/IEC 18004 QR Encoder (zero-dep): v1..=16 Byte EC-M, GF(256) RS, `build_velox_qr_uri`/`parse_velox_qr_uri`
│   │       ├── mdns.rs                         # Pure-Rust mDNS Codec (zero-dep): `_velox._udp.local.` (`224.0.0.251:5353`), PTR/SRV/TXT/A, anti-compression-loop
│   │       ├── wol.rs                          # Pure-Rust Wake-on-LAN (zero-dep): `normalize_mac_address`, `build_wol_magic_packet` (102B), `send_wake_on_lan` (solo LAN/RFC1918)
│   │       ├── protocol.rs                     # VideoPacketHeader(16B BE), ControlMessage(Hello..SetHostVolume + **`MediaAction(RemoteMediaAction)` [17]**, **`OpenUrl` [18] `validate_safe_http_url` strict US-ASCII `%[0-9A-Fa-f]{2}`**, **`SetSessionMode { kvm_only }` [19]**), `tdv2` 13B Mouse Datagram (`0x49`), Rich `ClipboardPayload`
│   │       ├── file_sync.rs                    # **Ag-Sync `fx2`-Beater Resumable Engine (`v0.18.0`)**: `.velox-resume/<sha256>.part` con handle `File` anti-TOCTOU/reparse (`VerifiedLocalResume`), prefix+full SHA-256, `PushStartResumable`/`PullStartResumable` + fallback `v0.17` (`send_push_stream_legacy`/`request_pull_stream_legacy`), Smart Exclude, `StagingCommitter`
│   │       ├── fec.rs                          # Reed-Solomon sistematico GF(256) (`0x11D`, matrice di Cauchy, Gauss-Jordan 0-RTT recovery)
│   │       ├── settings.rs                     # `VeloxSettings` (+ **`kvm_edge: KvmEdge`**, **`kvm_target_velox_id`**, `device_name`, `host_accepting_connections`, `client_show_stats_hud = false`, `user_name`, `client_graphics_engine`, `auto_start_windows`, `close_to_tray`, `host_allow_public_wan`), JSON atomico zero-dep
│   │       ├── nat.rs                          # RFC 5389 STUN + UPnP IGD SSDP/SOAP (opt-in solo con `host_allow_public_wan=true`)
│   │       ├── friends.rs                      # Lista Amici (`Username#12345`, `FriendEntry` + `mac_address` WoL, `FriendsStore`, `velox://friend?...`)
│   │       ├── packetizer.rs                   # packetize_frame, FrameReassembler (anti-DoS 16MiB)
│   │       ├── security.rs                     # HostIdentity ECDSA P-256, TLS 1.3 cert pinning, BBR, finestre QUIC 2/4 MiB
│   │       ├── abr.rs                          # QualityProfile (Auto/4G/Balanced/Ultra 1440p), AbrController Queuing-Delay
│   │       ├── audio.rs                        # OpusAudioEncoder/Decoder (`mousiki` pure-Rust 48kHz), clipboard_hash
│   │       ├── stats.rs                        # SessionStats
│   │       └── transport.rs                    # `VeloxMuxUdpSocket` (Stealth Blackhole WAN + DSCP CS4 `0x80`), `QuicHostServer::set_accepting_connections`, `tdv2` 13B Mouse Datagram Lane (+8ms/+24ms retransmit + click FIFO fence), **`HostEvent::{PowerAction, SetHostVolume, MediaAction, OpenUrl, SessionModeChanged}`** (`ViewOnly`-blocked), `QuicClientSession::{send_media_action, send_open_url, set_kvm_only_mode}`
│   ├── core-ffi/                               # Crate `velox-core-ffi` (UniFFI 0.28, android_cleaner = true, 8 test)
│   │   ├── uniffi.toml                         # package com.velox.remote.ffi, android = true, android_cleaner = true
│   │   └── src/
│   │       ├── lib.rs                          # **`v0.18.0` FFI**: `FfiRemoteMediaAction`, `validate_http_url_ffi`, `VeloxClientHandle::{send_media_action, send_open_url, set_kvm_only_mode, send_power_action, set_host_volume}`, `parse_velox_qr_uri_ffi`, mDNS/WoL FFI, `VeloxFriendInboxHandle`, Ag-Sync resumable + fallback v0.17
│   │       └── bin/uniffi_bindgen.rs           # Runner CLI (`--features cli`)
│   ├── signaling/                              # Crate `velox-signaling` (bin `velox-signaling`, 16 test)
│   │   └── src/
│   │       ├── lib.rs / main.rs                # CLI (`--bind`, `--help`, Ctrl+C) + test integrazione
│   │       ├── protocol.rs                     # SignalMessage (Register..PresenceStatus + **`RegisterTag`, `TagRegistered`, `LookupByTag`, `PeerFoundByTag`** `v0.15.0`)
│   │       ├── server.rs                       # SignalingServer (subtle::ConstantTimeEq, **TagOwner legato a `owner_token` anti-hijack, `ever_issued_tags` non ripetibile, rate-limit rename 3/10m & anti-enumerazione 10/5m**)
│   │       └── client.rs                       # register_peer, `register_peer_with_tag`, lookup_peer, `lookup_peer_by_tag`, `punch_and_lookup_by_tag_on_socket`, send_udp_punch_burst, check_presence
│   ├── host-windows/                           # Crate `velox-host-windows` (lib + bin `Velox` GUI/Service & `velox-host` CLI, 113 test)
│   │   ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.18.0.0) via `llvm-windres`
│   │   └── src/
│   │       ├── kvm.rs                          # **Native Software KVM Edge-Crossing (`v0.18.0`)**: `EdgeKvmController`, `WH_MOUSE_LL`/`WH_KEYBOARD_LL` con `catch_unwind` + `PeekMessageW` anti-deadlock + `virtual_screen_rect()` multi-monitor + `SetCursorPos` verificato + `KvmModifierState` (`Ctrl+Alt+S` anti-AltGr) + `Esc×3` + `CoalescedMouseSlot` lock-free + canale discreto unbounded + `tdv2` 0% GPU
│   │       ├── lib.rs                          # Core host runtime (`run_cli`, `run_gui_app`, `HostEvent::{PowerAction, SetHostVolume, MediaAction(SendInput 12/s), OpenUrl(Zero-SYSTEM-Browser + Medium Explorer token de-elevation), SessionModeChanged(kvm_only 0% GPU)}`, Zero-Copy VRAM, `HostClipboardDaemon`, `file_sync_host`)
│   │       ├── file_sync_host.rs               # Ag-Sync Host Windows + fallback `ResumeHandshakeUnsupported` -> `send_push_stream_legacy` (`v0.18.0`)
│   │       ├── display_mgr.rs                  # Multi-monitor Win32 (`enumerate_displays`, `resolve_dxgi_output`, `apply_display_mode` + RAII `DisplayResolutionGuard`)
│   │       ├── service.rs                      # Servizio Windows `VeloxService` (`LocalSystem`) opt-in standby, Always-Admin Zero-UAC, `is_running_as_system_or_uncertain()` & `is_process_elevated()` fail-closed, `VeloxAutostart`, Firewall Fortress (+ `UDP 5353` mDNS `LocalSubnet`), `ServiceLiveStatus`
│   │       ├── session_badge.rs                # Badge Flottante PC Controllato (`312×34` pillola con `Kick` + scheda espansa `Kick & Blocca (5m)`)
│   │       ├── main.rs / bin/velox_app.rs      # Entrypoint CLI `velox-host.exe` & GUI/Service `Velox.exe`
│   │       ├── discovery.rs                    # Responder UDP `:47986` (`VLXDISC1` + `mac` via `SendARP` 4B-aligned) + mDNS `_velox._udp.local.` (`224.0.0.251:5353`) + `discover_lan_and_mdns_peers` + `matches_device_search_query`
│   │       ├── updater.rs                      # In-App Auto-Updater Windows (`0.18.0`, `DEFAULT_ANDROID_VERSION_CODE=24`), **fix zero-stale `resolve_windows_serve_binary` (preferisce sempre `current_exe()`)**, `android_meta.json` SHA-256 su Peer `<tailscale_ip>:47987`
│   │       ├── probe.rs                        # DPI v2, nvEncodeAPI64.dll probe
│   │       ├── capture/dxgi.rs                 # DxgiCapturer Zero-Copy VRAM ring 8-slot HDR/SDR
│   │       ├── encode/mf_hw.rs                 # MfHardwareEncoder NVENC Zero-Copy VRAM (H.264 High / HEVC)
│   │       ├── input/win32.rs                  # SendInput (`MOUSEEVENTF_VIRTUALDESK` + `MouseMoveRel`, Secure Desktop `SYSTEM`, `SendSAS`)
│   │       ├── audio/wasapi.rs                 # WASAPI Loopback + Process Loopback Exclude -> Opus
│   │       ├── clipboard.rs                    # `HostClipboardDaemon` + **Password-Manager Safe Clipboard fail-closed** (`read_privacy_safe_clipboard_text()` single-lock per KVM)
│   │       ├── ui_d2d.rs                       # Zero-Friction UI GPU Direct2D (`v0.18.0`, `860×560` DIP, hint `Ctrl+K`, righe `Bordo KVM` & `Dispositivo KVM` in `Impostazioni → Avanzate`, Modal QR pixel-perfect)
│   │       └── tray.rs                         # Controller Dashboard Direct2D (`v0.18.0`, **`Ctrl+K` Quick Command Palette**, **Quiet-When-Idle**, `EdgeKvmController` lifecycle, `WM_DPICHANGED`, ricerca live LAN+mDNS+Tailscale, 1-tap pair-on-connect, WoL)
│   └── client-windows/                         # Crate `velox-client-windows` (lib `velox_client_windows` + bin `velox-client`, 57 test)
│       ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.18.0.0) via `llvm-windres`
│       └── src/
│           ├── lib.rs                          # Core viewer runtime (windowed default, `--renderer d3d11|d3d12`, **fallback `fx2` resumable v0.17**, `PullRemotePath` -> auto-clipboard `CF_HDROP`)
│           ├── file_dialog.rs                  # Dialoghi COM Win32 (`pick_files_to_send`, `pick_folder_to_send`)
│           ├── main.rs / target.rs / probe.rs  # CLI, TargetEndpoint, DXGI/DPI probe
│           ├── decode/mf_hw.rs                 # MfVideoDecoder Zero-Copy VRAM D3D11
│           ├── render_d3d11.rs / render_d3d12.rs # Native DirectX 11 & DirectX 12 Video Renderers (`< 1ms`, Waitable SwapChain, Zero-Copy)
│           ├── overlay_d2d.rs                  # Overlay Direct2D (`v0.18.0`): toolbar `V` + `⇄ File`, vista `Main`, `File & Progetti` e **`OverlayView::Clipboard` (Cronologia Appunti 20 clip + chip `Apri` ReZume solo su host PC)**
│           ├── input_map.rs                    # `Ctrl+Shift+M/F/D/R/I`, `Ctrl+Alt+End`, `Ctrl+Alt+1/2/3`, `HudTelemetry`
│           ├── audio.rs                        # WASAPI Render + `audio_mute_flag` + Opus
│           ├── clipboard.rs                    # Rich Clipboard Client + **Password-Manager Safe fail-closed (`v0.18.0`)**
│           └── window.rs                       # Win32 Viewer (`ClipboardHistory`, `OpenHistoryUrl` bloccato su Android host, `WM_MOUSEWHEEL` su Files & Clipboard, `WM_DROPFILES`, `WM_INPUT`, `WH_KEYBOARD_LL`)
└── client-android/                             # App Android nativa Dual-Mode (AGP 8.10.1, Kotlin 2.1.21, Compose BOM 2025.04.01, `zxing:core:3.5.3`, NDK 27.2.12479018, `v0.18.0` `versionCode = 24`)
    └── app/
        ├── build.gradle.kts / proguard-rules.pro
        └── src/main/
            ├── AndroidManifest.xml             # `CAMERA`, `REQUEST_INSTALL_PACKAGES`, `FileProvider`, `UpdateInstallReceiver`, **`VeloxClipboardTileService` (`QS_TILE`)**, Share Sheet `ACTION_SEND`/`ACTION_SEND_MULTIPLE` (`singleTop`)
            ├── res/xml/file_paths.xml          # `velox_updates`, `velox_clipboard`, `velox_downloads`, `velox_app_downloads`, `velox_internal_downloads`
            └── java/com/velox/remote/
                ├── MainActivity.kt             # ConnectScreen <-> StreamScreen, **`ACTION_SEND_CLIPBOARD_QUICK` con token CSPRNG single-use**, **ReZume Share Sheet URL handoff**, pulizia `ClipboardHistoryStore` & Tile per `sessionId`, Share Sheet anti-`userId@`
                ├── ffi/velox_core_ffi.kt       # [generato] Binding UniFFI Kotlin v0.18.0 (`FfiRemoteMediaAction`, `validateHttpUrlFfi`, `sendMediaAction`, `sendOpenUrl`, `setKvmOnlyMode`, QR/mDNS/WoL/Power/Volume, Ag-Sync resumable)
                ├── tile/
                │   └── VeloxClipboardTileService.kt # **Quick Settings Tile Android (`v0.18.0`)**: `VeloxTileBridge` con token CSPRNG 128-bit single-use TTL 15s + ownership `sessionId`, API 26–35 (`startActivityAndCollapse(PendingIntent)` API 34+ + `unlockAndRun`)
                ├── bridge/
                │   ├── VeloxBridge.kt          # Diagnostics, parsePairingUriSafe, self-test
                │   ├── ActiveClientSession.kt  # Ag-Sync (`onStagingFinished`), **`sendMediaAction`**, **`sendOpenUrl`**, **`setKvmOnlyMode`**, `sendPowerAction`, `setHostVolume`, cleanup Tile + `ClipboardHistoryStore` in `onDisconnected`/`closeSession`
                │   ├── ClipboardHistoryStore.kt # **Cronologia Appunti Android (`v0.18.0`)**: 20 clip, dedup SHA-256, preview single-line 96 char anti-Bidi, zero password manager, svuotata su disconnect
                │   ├── ClipboardSync.kt        # Rich Clipboard Android 10–15 + Password-Manager Safe (`EXTRA_IS_SENSITIVE`) + registrazione in `ClipboardHistoryStore`
                │   └── VeloxPrefs.kt           # Persistenza privata (`MODE_PRIVATE`), `deviceName`, `isStatsHudEnabled = false`, `macAddress` + `updateSavedFriendMacAddress` atomico
                ├── update/{AppUpdater.kt,UpdateInstallReceiver.kt} # Bulletproof `PackageInstaller` Session API + `UpdateInstallBus` + verifica stretta `versionCode`/firma
                ├── video/HardwareDecoder.kt    # MediaCodec low-latency + idle output drainer `4ms`/`10ms`/`20ms`
                ├── audio/AudioPlayer.kt        # AudioTrack low-latency + `setMuted()`
                ├── input/
                │   ├── KeyMapper.kt            # Set-1 scancodes
                │   └── TouchController.kt      # Trackpad 1/2/3 dita, Direct Touch, Pinch-to-Zoom 1x–5x + **Stylus/S-Pen nativo (`v0.18.0`: precisione 1:1, barrel right-click, palm rejection 220ms)**
                ├── host/{AndroidFriendInbox.kt,VeloxAccessibilityService.kt,ScreenEncoder.kt,VeloxScreenHostService.kt,NetworkAddressProbe.kt,TailscalePeerDiscovery.kt}
                └── ui/
                    ├── theme/VeloxTheme.kt     # Midnight Obsidian + Electric Cyan WCAG AA+
                    ├── QrScannerDialog.kt      # Scanner QR Nativo Camera2 + ZXing offline
                    ├── ConnectScreen.kt        # Home Zero-Friction + **Quiet-When-Idle (`RESUMED`-only)** + banner ReZume URL + `Accendi`/`Connetti` WoL + `Impostazioni → Avanzate`
                    ├── FileTransferSheet.kt    # Bottom Sheet Ag-Sync Compose
                    ├── StreamScreen.kt         # Schermo Pulito + Safe-Area Notch (`displayCutout` + `safeDrawing`) + unico bottone flottante draggabile
                    └── QuickKeyBar.kt          # `QuickControlsPanel`: Tastiera, Trackpad/Touch, File, Appunti, Audio, Monitor, Tasti PC/Android, **`Azioni PC` (Media Remote `⏮ ⏯ ⏭` + Volume/Muto + Blocca/Sospendi)**, **`Cronologia Appunti` + ReZume `Apri`**, Avanzate, Disconnetti
```

---

## 2. Grafo delle Dipendenze

```text
client-android (Viewer + Phone Host)      crates/client-windows (PC Viewer)
        │  UniFFI (.so, OS cb thread)            │
        ▼                                        │
   crates/core-ffi                               │
        │                                        │
        └──────────────► crates/core ◄───────────┘
                        (QUIC/TLS1.3,            ▲
                         Packetizer 1120B,       │
                         Opus, ABR, Proto)       │
                                ▲                │
                                │                │
                     crates/host-windows ──► crates/client-windows (embedded --viewer)
                              │
                              ▼
                        crates/core ◄─────────── crates/signaling (STUN/Punch P2P)
```

---

## 3. Comandi Principali (Verificati)
- **Lint & Test Rust:** `cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace`
- **Build Release Windows:** `cargo build -p velox-host-windows -p velox-client-windows -p velox-signaling --release`
- **Build Wizard Unico Windows (`Velox-Setup.exe`):** `.\scripts\build-installer.ps1 -Version 0.15.0`
- **Avvio Host PC (Tray + DXGI + NVENC + Audio + Clipboard):** `.\target\release\velox-host.exe --serve`
- **Smoke Test Live DXGI + NVENC:** `.\target\release\velox-host.exe --encode-test`
- **Avvio Viewer PC (PC->PC o PC->Android):** `.\target\release\velox-client.exe --pair "velox://pair?..."` (oppure `--connect <ip[:port]> --pin <XXXX-XXXX>`)
- **Avvio Signaling P2P self-hosted:** `.\target\release\velox-signaling.exe --bind 0.0.0.0:47985`
- **Build Core Android (`.so` ARM64 + UniFFI):** `.\scripts\build-android-ffi.ps1`
- **Build APK Debug + Release R8 + Lint:** `cd client-android; .\gradlew.bat assembleDebug assembleRelease lintDebug`
- **Installazione APK via ADB:** `& "$env:ANDROID_HOME\platform-tools\adb.exe" install -r client-android\app\build\outputs\apk\debug\app-debug.apk`
