# ROADMAP_AETHER.md — Velox "Aether Glass" Suite Roadmap

Trasformazione di **Velox** in una suite nativa Rust/Direct2D + Kotlin/Jetpack Compose con qualità visiva **Aether Glass** e ricchezza funzionale completa stile TwinDesk, preservando tutti i vantaggi nativi di Velox (`0%` CPU a riposo, bassa latenza UDP/QUIC, Zero-Copy VRAM DX11/DX12, P2P/Relay, zero Electron/WebView).

## Stato degli Sprint

| Sprint | Obiettivo | Stato |
|---|---|---|
| **Sprint 1** | **UI Windows "Griglia Parsec × Aether Glass" (`ui_d2d.rs` + `tray.rs`) + Estensione Schema Protocollo Condiviso** (varianti tipizzate e versionate backward-compatible per `Clipboard`, `FileTransfer`, `MediaControl`, `Telemetry`, `RemoteInput`, `Kvm`, `Rezume`, `Notification` + unit test) | `DONE` |
| **Sprint 2** | **Fase 1:** Clipboard Sync bidirezionale + cronologia, Drag & Drop File sulle card con progress bar, Media & Volume Control da telefono | `DONE` |
| **Sprint 3** | **Fase 2:** Floating Toolbar a scomparsa sullo streaming, Telemetria live (batteria/ping/rete + WoL), modalità Android Touchpad / Telecomando / Gamepad senza video | `DONE` |
| **Sprint 4** | **Fase 3:** KVM multi-monitor (edge switching), ReZume (handoff link/contenuti), bridge Notifiche Android → Windows | `DONE` |
| **Sprint 5** | **Parità UI Android Aether Glass (Jetpack Compose)** + fix completo CI GitHub Actions (Rust/Android) | `DONE` |

---

## Dettaglio Sprint 1 (Completato — In attesa di OK visivo)

- **Protocollo Condiviso (`crates/core/src/protocol.rs`, `crates/core/src/lib.rs`):**
  - Canali di controllo versionati (`AETHER_CONTROL_SCHEMA_VERSION = 1`) e backward-compatible (`postcard` append-only oltre il tag `24` esistente `LaserPing`, nessuna rottura sui peer v0.22.0):
    - `Clipboard` (`ClipboardSyncV2` — cronologia/metadati/origine),
    - `FileTransfer` (`FileTransferControlV2` — manifest drag-and-drop / stato / pausa-ripresa),
    - `MediaControl` (`MediaControlV2` — comandi + stato playback/volume/titolo-artista),
    - `Telemetry` (`DeviceTelemetry` — batteria %, ricarica, RTT ms, tipo rete, CPU/GPU %),
    - `RemoteInput` (`RemoteInputControl` — modalità video-less Touchpad/Remote/Gamepad/Laser),
    - `Kvm` (`KvmControl` — topologia monitor, edge-switch enter/exit, target display),
    - `Rezume` (`RezumeHandoff` — handoff strutturato URL/testo/media con timestamp e titolo),
    - `Notification` (`NotificationBridge` — bridge notifiche Android → Windows: Posted/Dismissed/Reply).
  - Validazione rigorosa dei campi (lunghezze massime, anti-DoS, zero panic) + unit test di roundtrip serializzazione/deserializzazione e compatibilità.
- **UI Windows "Griglia Parsec × Aether Glass" (`crates/host-windows/src/ui_d2d.rs`, `tray.rs`, `i18n/{dashboard_table.rs,tray_table.rs}`):**
  - **Frameless Titlebar integrata**: `WM_NCCALCSIZE` con fix massimizzazione + `DwmExtendFrameIntoClientArea` + `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`, controlli `—`, `□`, `×` fusi sul vetro in alto a destra e drag/doppio-click `HTCAPTION` su tutta la fascia alta (fix riga 0 Win10 `DibDoubleBuffer::make_top_row_opaque`).
  - **Sfondo Aether Glass continuo**: base `#151518` + doppio gradiente radiale morbido `#0A84FF` (`14% → 0%`) top-left e `#5E5CE6` (`11% → 0%`) bottom-right condiviso tra sidebar e stage, zero stacchi e zero grigio piatto.
  - **Sidebar ultra-snella di sola navigazione (`204 DIP`)**: logo Velox, pillola compatta cliccabile `Online` / `Invisibile` con mini-switch, 3 voci pillola (`Dispositivi`, `Condividi questo PC`, `Impostazioni`) — eliminata la lista dispositivi in sidebar (zero doppie selezioni blu).
  - **Home stile Parsec (`"I miei dispositivi"`)**: barra di ricerca protagonista a piena larghezza (`44 DIP`, `Ctrl+K`) + refresh circolare, banner compatto solo a sessione attiva, griglia responsiva `2–3` colonne di card in vetro (`radius: 20px`, `rgba(235,242,255,0.062)`, specular rim superiore `1px`, silhouette PC/smartphone accesa/spenta, pallino `Online`/`Offline`, 1 sola pillola CTA `#6EB5FF` con testo `#101114`, menu contestuale discreto `⋮` per `Rinomina`/`Rimuovi`/`Accendi`/`Disconnetti`) + card tratteggiata `+ Aggiungi dispositivo` direttamente in griglia. Eliminate Hero Card ridondante e duplicati.
  - **Schermata `Condividi questo PC` semplificata**: unica card centrale con QR Code grande + `CODICE DI ACCESSO RAPIDO` (`Copia Codice` + `Copia Link`), con Nome PC (`Rinomina`) e Tag amico (`Copia Tag`) nel footer discreto in basso.
  - **Schermata `Impostazioni`**: `Qualità streaming` (`Fluido / Bilanciato / Nitido`) promossa in `GENERALE` (7 righe, zero duplicati in `Avanzate`), pillole segmentate attive con highlight blu-vetro Aether, `▸ Avanzate` collassata di default.
  - **Quiet-When-Idle**: `0ms` CPU a riposo (`IdleCpuDelta3s = 0ms`), DPI scaling `100%/125%/150%/200%` (`EDIT` `s(22)`), scroll clamped su resize/DPI/wheel e hit-testing completo.
- **Audit Chiusura Sprint 1 (`PASS`):** `cargo clippy --workspace --all-targets -- -D warnings` (0 warning), `cargo test --workspace` (`411/411` PASS), Audit Ostile Round 1 + Round 2 (`VERDETTO: PASS`, 0 `[BLOCCANTE]`/`[ALTO]`/`[MEDIO]`, chiusi anche i 5 `[BASSO]`), verifica visiva live di tutte e 3 le schermate su Windows 11 (`1020×650`, `IdleCpuDelta3s = 0ms`).

---

## Dettaglio Sprint 2 (Completato & Auditato)

- **Core Transport & Security (`crates/core/src/{transport.rs, clipboard_history.rs, file_sync.rs}`):**
  - Cablati `ClipboardV2`, `FileTransferV2` e `MediaControlV2` bidirezionali su `QuicHostServer` e `QuicClientSession` con enforcement `ViewOnly` (ingress e egress), `open_file_transfer_stream_to(client_id)` anti-wrong-recipient in multi-client, `send_clipboard_except` anti-eco, `ClipboardHistoryEntry::source_device` + `build_aether_clipboard_payload`, e validazione condivisa UIPI-safe `validate_safe_drop_paths` + `ensure_no_reparse_in_path_chain` + `is_forbidden_sensitive_transfer_path`.
- **Host Windows Core, SMTC Media & IPC (`crates/host-windows/src/{media_control.rs, lib.rs, service.rs, clipboard.rs}`):**
  - Nuovo `media_control.rs`: lettura/scrittura WASAPI `IAudioEndpointVolume` con COM RAII + lettura Windows Now Playing WinRT SMTC (`GlobalSystemMediaTransportControlsSessionManager`, bounded `<= 120ms`, zero nuovi crate esterni), rate-limit `150ms` + guard in-flight anti-DoS, diff poll `1.5s` strettamente **Quiet-When-Idle** (`0%` CPU con 0 client).
  - `clipboard.rs`: esportati `read_local_clipboard_text_safe`, `write_local_clipboard_text_safe`, `write_sensitive_clipboard_text_safe` (imposta i 4 formati privacy Windows + fail-closed `EmptyClipboard` per escludere Chiavi/PIN/URI dalla cronologia).
  - `service.rs`: 5 nuovi canali IPC blindati `SYSTEM+Admins` anti-reparse (`now_playing.json`, `clipboard_history.json`, `clipboard_push.json`, `host_file_push.json`, `host_file_push_status.json`) + `clear_pending_session_ipc_files` su disconnect/shutdown/uninstall.
- **Dashboard Windows Drag & Drop + Scheda `Appunti` + Viewer (`ui_d2d.rs`, `tray.rs`, `i18n/*`, `crates/client-windows`):**
  - `DragAcceptFiles` + `ChangeWindowMessageFilterEx` (`WM_DROPFILES`/`WM_COPYDATA`/`0x0049`) UIPI-safe su Dashboard e Viewer con `DropHandleGuard` RAII e hardening `validate_safe_drop_paths`.
  - Drag & Drop mirato direttamente sulle Card Dispositivi (`device_card_index_at_point`) + voce `Invia file…` nel menu `⋮`: Case A (IPC verso client connesso via `open_file_transfer_stream_to`) e Case B (sessione QUIC headless `0% GPU` con `FileTransferV2`, drain eventi e cancel bidirezionale), con progress bar Aether Glass inline (`CardTransferVm`) + `×` annulla.
  - Nuova scheda **`Appunti`** (`NavView::Clipboard`, sidebar a 4 voci) con ascolto event-driven `AddClipboardFormatListener` (`0%` CPU a riposo), filtro anti-segreti, merge IPC sessione, azioni `Copia` / `Invia` / `Apri` (off-UI-thread Medium Integrity) / `Cancella tutto`.
  - Publisher SMTC Now Playing heartbeat `6s` solo con `active_client_count > 0` (`0%` CPU a riposo).
  - Viewer Windows aggiornato a `ClipboardV2` (`source_device` nell'overlay `Cronologia Appunti`), `FileTransferV2`, `MediaControlV2` e drop hardening.
- **UniFFI & Android (`crates/core-ffi`, `client-android`):**
  - Esposti `FfiAetherClipboard`, `FfiAetherMediaControl`, `FfiAetherMediaPlaybackState`, `FfiAetherFileTransferControl`, callback v2 e `sendClipboardV2Text`/`sendMediaControlV2`; `.so` ARM64 e `velox_core_ffi.kt` rigenerati.
  - Scheda dedicata **Media & Volume PC** in `QuickControlsPanel` (Now Playing live con clear su stop, `⏮ ⏯ ⏭`, slider volume `0–100%` sincronizzato con finestra grazia `350ms` anti-jitter, `Muto`/`Riattiva`, ramo mutuamente esclusivo `useV2 = hasLiveSync` per retrocompatibilità `v0.22.0` senza doppi toggle).
  - Cronologia Appunti Android arricchita con badge dispositivo di origine e timestamp relativo IT/EN.
- **Audit Chiusura Sprint 2 (`PASS`):** `cargo clippy --workspace --all-targets -- -D warnings` (0 warning), `cargo test --workspace` (`428/428` PASS), Gradle `:app:assembleDebug :app:lintDebug` (0 errori), Audit Ostile Indipendente 3 round (`VERDETTO: PASS`, chiusi 2 `[BLOCCANTE]`, 6 `[ALTO]`, 5 `[MEDIO]`, 2 `[BASSO]`), verifica visiva live di tutte e 4 le schermate (`1020×650`, `IdleCpuDelta3s = 15.62ms`).

---

## Dettaglio Sprint 3 (Completato & Auditato)

- **Core Transport & Multi-Client Video-Less Pause (`crates/core/src/transport.rs`):**
  - Cablati `TelemetryV2` (tag `28`) e `RemoteInputV2` (tag `29`) bidirezionali con gate `ViewOnly` (nessun client `ViewOnly` può pausare/riprendere il video o leggere telemetria host), `ActiveClient::video_paused` per-client (un client `TouchpadOnly`/`RemoteMedia`/`GamepadOnly` riceve `0` byte video mentre altri peer possono continuare a vedere lo stream; `all_clients_video_paused()` mette in pausa DXGI+NVENC a `0%` GPU su disconnect, eviction e `kick_client_with_reason`), `client_rtt_ms`, `client_rtts_snapshot`, `current_rtt_ms`, e rate-limit `>= 1s` su `TelemetryV2` inbound.
- **Host Windows Telemetry & Discovery (`crates/host-windows/src/{telemetry.rs, discovery.rs, service.rs, lib.rs}`):**
  - Nuovo `telemetry.rs`: `read_host_power_telemetry()` via `GetSystemPowerStatus` (desktop senza batteria -> `None`), `classify_peer_network_kind`, `network_kind_badge_label` (`LAN`/`Wi-Fi`/`5G`/`TS`/`Relay`), `build_host_telemetry_snapshot`.
  - `discovery.rs`: `VLXDISC1` annuncia `"bat"`/`"chg"` (cachato `10s`, omesso sui fissi) e misura RTT UDP reale (`DiscoveredNamePeer::{battery_pct, charging, rtt_ms}`).
  - `service.rs` & `lib.rs`: esteso `ServiceLiveStatus` con `active_client_{rtt_ms, battery_pct, charging, network_kind}`; broadcast `TelemetryV2` ogni `3.0s` solo con client connessi (`0%` CPU a riposo); gestione `HostEvent::RemoteInputV2` (`kvm_only_mode = all_video_paused`, `force_keyframe` su ripresa video, ack `send_remote_input_v2`).
- **Floating Toolbar a Scomparsa & Telemetria Card Windows (`crates/client-windows/{overlay_d2d.rs,window.rs,lib.rs,i18n.rs}`, `crates/host-windows/{ui_d2d.rs,tray.rs,i18n/*}`):**
  - Viewer Windows: Floating Toolbar Aether Glass top-center a scomparsa (`3.0s` auto-hide one-shot → handle `48×5 DIP`, reveal fluido `150ms` su hotzone alta `y <= 18 DIP` o `Ctrl+Shift+M`, bloccato in Relative Mouse `Ctrl+Shift+R`, `0%` CPU a riposo), pillole 1-click (`V`, `RTT · FPS`, `File`, `Appunti`, `Audio`, `Mic`, `Laser`, `Monitor`, `F11`, `Disconnetti`) con breakpoint compatto `< 680 DIP`.
  - Dashboard Windows: card dispositivi con telemetria ariosa `● Online · X ms · LAN/TS` (zero IP grezzi), mini-pill batteria vettoriale `XX%⚡` solo su dispositivi con batteria, e stato `Offline · WoL pronto` con pulsante `Accendi`.
- **UniFFI & Android Sprint 3 (`crates/core-ffi`, `client-android`):**
  - Esposti `FfiAetherNetworkKind`, `FfiAetherDeviceTelemetry`, `FfiAetherRemoteInputMode`, `FfiAetherRemoteInputControl`, callback & metodi `sendTelemetryV2`/`sendRemoteInputV2`/`getCurrentRttMs`; `.so` ARM64 e `velox_core_ffi.kt` rigenerati.
  - Discovery & Card Android (`VeloxScreenHostService`/`AndroidFriendInbox`/`TailscalePeerDiscovery`/`ConnectScreen`): annuncio batteria, ping RTT reale, badge telemetria sulle card e pulsante rapido **`Controller`** sulle card PC Windows per avviare direttamente senza video (`0% GPU` PC).
  - `StreamScreen.kt`: Floating Toolbar Aether/Fluent Glass top-center a scomparsa (`3.5s` → handle `52×6.dp`, `displayCutout` + `safeDrawing`) con switch 1-tap verso `Controller`.
  - Nuovo `RemoteControllerScreen.kt` + `MainActivity.kt` + `ActiveClientSession.kt`: switch istantaneo senza disconnessione QUIC (preservato anche durante roaming auto-reconnect), 3 modalità native **Touchpad** (multi-touch + `Click SX`/`DX` con rilascio su `ON_PAUSE`/`ON_STOP`), **Telecomando** (D-Pad circolare + `OK`, Media & Volume PC live con throttling/snap, 2-tap `Blocca`/`Sospendi PC`), **Gamepad** (Xbox 360 virtuale multi-touch `0x47` con stick LS/RS + D-Pad + ABXY + LT/LB/RT/RB + rumble reale + neutralizzazione garantita su `ON_PAUSE`/`ON_STOP`/dispose).
- **Audit Chiusura Sprint 3 (`PASS`):** `cargo clippy --workspace --all-targets -- -D warnings` (0 warning), `cargo test --workspace` (`438/438` PASS), `scripts/build-android-ffi.ps1` + Gradle `:app:assembleDebug :app:lintDebug` (`BUILD SUCCESSFUL`, 0 errori), Audit Ostile (chiusi 2 `[ALTO]` + 1 `[MEDIO]`), deploy live `Velox.exe` + verifica visiva Dashboard (`● Online · 56 ms · TS`, `[::]:47984` e `0.0.0.0:47986` attivi).

---

## Dettaglio Sprint 4 (Completato & Auditato)

- **Core Transport (`crates/core/src/transport.rs`):**
  - Cablati gli ultimi 3 canali Aether v2 (`KvmV2` tag `30`, `RezumeV2` tag `31`, `NotificationV2` tag `32`) su `QuicHostServer` e `QuicClientSession` con gate `ViewOnly`, validazione anti-DoS e rate-limit per client (`300ms` ReZume, `150ms` Notifiche). Zero varianti Aether differite rimaste.
- **Host Windows KVM Multi-Monitor, ReZume & Notification IPC (`crates/host-windows/src/{kvm.rs, service.rs, lib.rs}`):**
  - `kvm.rs`: supporto multi-monitor completo (`outer_desktop_edge_cross_allowed`, `KvmEdgeState::on_mouse_move_monitors`, `EnumDisplayMonitors` con primario a indice `0`, zero falsi trigger sulle cornici interne tra monitor orizzontali/verticali/sfalsati, restore esatto sul monitor di uscita) + trasmissione `KvmV2` (`TopologySync`/`EdgeEnter`/`WarpCursor`/`EdgeExit`).
  - `service.rs`: 4 nuovi canali IPC blindati `SYSTEM+Admins` anti-reparse (`notifications_inbox.json`, `notification_action.json` + `Global\VeloxNotificationAction`, `rezume_inbox.json`, `rezume_push.json` + `Global\VeloxRezumePush`) registrati in `SECRET_FILES` e `clear_pending_session_ipc_files`.
  - `lib.rs`: `KvmV2` cursor warp fisico (`compute_kvm_warp_cursor_coords`), `RezumeV2` (inbox cap 10, `build_rezume_open_url` con gestione `?t=`/`&t=` prima di `#fragment` + `execute_remote_open_url` Medium Integrity + audit log + sanitizzazione Bidi su `TextNote`), `NotificationV2` (inbox cap 25 con ownership strict per `client_id`: `QuickReply` e `Dismissed` instradati solo al client proprietario senza broadcast multi-client, anti-spoof cross-client e pruning automatico su disconnect parziale/totale).
- **Dashboard Windows Notifiche/ReZume & Viewer (`ui_d2d.rs`, `tray.rs`, `i18n/*`, `crates/client-windows`):**
  - Sidebar snella invariata a 4 voci con pallino blu Aether discreto su `Appunti` quando ci sono notifiche Android attive; sotto-schede segmentate **`Appunti | Notifiche (N)`** dentro `NavView::Clipboard`.
  - Sotto-scheda `Appunti`: pillola **`ReZume →`** su ogni clip con client connesso + sezione **`REZUME RICEVUTI`** (`Apri` con preservazione `MediaTimestamp` `?t=<secs>` off-UI-thread, `Copia`).
  - Sotto-scheda `Notifiche`: card notifiche Android sanitizzate (`app_name`, `source_device`, titolo/corpo, **`Rispondi`** tramite modale Direct2D Aether Glass `QuickReplyNotification`, **`Ignora`** sincronizzato), polling IPC strettamente Quiet-When-Idle su `file_mtime_stamp`, e Windows Tray Balloon rate-limited `>= 3s`.
  - Viewer Windows: gestione completa di `KvmV2`, `RezumeV2` (toast + cronologia appunti nel rispetto di `ViewOnly`) e `NotificationV2`.
- **UniFFI & Android (`crates/core-ffi`, `client-android`):**
  - Esposti `FfiAetherRezumeKind`/`FfiAetherRezumeHandoff`/`FfiAetherNotificationAction`/`FfiAetherNotificationBridge`, callback e metodi su `VeloxClientHandle`; `.so` ARM64 e `velox_core_ffi.kt` rigenerati.
  - Nuovo `VeloxNotificationListenerService.kt` + `VeloxNotificationBridgeBus`: opt-in privacy-first (default `false` in `Impostazioni → Generale`), `O(1)` `0%` CPU/batteria a riposo, filtri anti-ongoing/foreground/group-summary/`VISIBILITY_SECRET`/self, esecuzione nativa `DISMISSED` (`cancelNotification`) e `QUICK_REPLY` (`RemoteInput` `PendingIntent` con priorità `SEMANTIC_ACTION_REPLY`).
  - ReZume bidirezionale Android: `Apri su PC` + Android Share Sheet `ACTION_SEND` (`RezumeV2(URL)` con fallback `v0.22.0`), banner flottante `IncomingRezumeBanner` (`Apri`/`×`, zero auto-apertura silenziosa) per URL dal PC e copia sicura su Main Looper per `TEXT_NOTE`.
- **Audit Chiusura Sprint 4 (`PASS`):** `cargo clippy --workspace --all-targets -- -D warnings` (0 warning), `cargo test --workspace` (`450/450` PASS), Gradle `:app:assembleDebug :app:lintDebug` (0 errori), Audit Ostile (chiusi 1 `[ALTO]` isolamento `client_id` su `QuickReply`/`Dismissed` + 2 `[MEDIO]` sanitizzazione `TextNote` host e preservazione `MediaTimestamp` su `OpenRezumeItem`).

---

## Dettaglio Sprint 5 (Completato & Auditato)

- **Parità UI Android "Aether Glass" (`client-android/app/src/main/java/com/velox/remote/ui/{theme/VeloxTheme.kt,ConnectScreen.kt,LanguagePickerScreen.kt,StreamScreen.kt,QuickKeyBar.kt,RemoteControllerScreen.kt,FileTransferSheet.kt,QrScannerDialog.kt}`, `MainActivity.kt`):**
  - Palette & Sfondo Aether Glass allineati al 100% con il flagship Windows `ui_d2d.rs`: base `#151518` + `Modifier.aetherGlassBackdrop()` con `drawWithCache` (zero allocazioni per-frame, `0%` overhead a riposo: bagliori radiali top-left `#0A84FF 14%→0%` e bottom-right `#5E5CE6 11%→0%`), superfici frosted `#EBF2FF` (`6.2%` riposo / `9.5%` elevato), top specular rim `1.dp`, accento morbido **Aether Sky `#6EB5FF`** con inchiostro `#101114` (contrasto 8.8:1 AAA), pillole attive vetro-blu (`#6EB5FF @ 22%` + bordo `48%`), semantici Apple/Aether (`#32D74B`, `#FF453A`, `#FF9F0A`, `#BF5AF2`).
  - Geometria coerente (`AetherCardShape = 20.dp`, `AetherPillShape = 999.dp`) su tutte le card, barra di ricerca protagonista, CTA primari/secondari, chip stato, segmenti, sheet, `IncomingRezumeBanner` e Floating Toolbar; `VeloxBrandMark` `#0A84FF → #5E5CE6`; `enableEdgeToEdge` su sfondo `#151518`; micro-animazioni finite `140–170ms`, Home Zero-Attrito intatta, safe-area & `360dp`-safe.
- **Fix Completo CI GitHub Actions & Build Hygiene (`.github/workflows/ci.yml`, `crates/client-windows/src/render_d3d12.rs`, `crates/{host,client}-windows/build.rs`):**
  - Aggiornate le GitHub Actions deprecate (Node 20 → Node 24) a versioni major verificate (`actions/checkout@v7`, `actions/setup-node@v7`, `actions/setup-java@v6`, `gradle/actions/setup-gradle@v6`).
  - Sostituito `android-actions/setup-android@v3` (rotto sul pacchetto legacy `tools`) con step bash deterministico su `$ANDROID_HOME` (accettazione licenze + installazione `platform-tools`, `platforms;android-35`, `build-tools;35.0.0`) + `chmod +x ./gradlew` e `--no-daemon --stacktrace`.
  - Fix test headless CI in `render_d3d12.rs`: `d3d12_renderer_initializes_and_renders_nv12_frame_on_real_gpu` salta pulitamente con cleanup `HWND` su VM headless senza GPU DX12/D3D11 interop (`0x887A0004` / `DXGI_ERROR_UNSUPPORTED` / `CI`) senza mai mascherare errori reali di compilazione HLSL/PSO, e continua a eseguire tutte le asserzioni Zero-Copy + `CpuNv12` su GPU reali.
  - Supporto MSVC `rc.exe` aggiunto in `crates/host-windows/build.rs` e `crates/client-windows/build.rs` (ricerca `PATH` + `WindowsSdkDir` + `Windows Kits\10\bin\*\<arch>\rc.exe`, link `.res`), preservando `llvm-windres` su `gnullvm` locale.
- **Audit Chiusura Sprint 5 (`PASS`):** `node --test signaling-cloud/test/signaling.test.mjs` (`2/2`), `cargo clippy --workspace --all-targets -- -D warnings` (0 warning), `cargo test --workspace -- --test-threads=2` (`450/450` PASS, incluso DX12 su GPU reale), Gradle `:app:assembleDebug :app:lintDebug` (0 errori, 0 nuovi warning lint), deploy live `Velox.exe` + verifica visiva 3 schermate Windows (`1020×650`, `IdleCpuDelta3s = 15.63 ms`).
