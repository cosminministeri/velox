# ROADMAP_AETHER.md — Velox "Aether Glass" Suite Roadmap

Trasformazione di **Velox** in una suite nativa Rust/Direct2D + Kotlin/Jetpack Compose con qualità visiva **Aether Glass** e ricchezza funzionale completa stile TwinDesk, preservando tutti i vantaggi nativi di Velox (`0%` CPU a riposo, bassa latenza UDP/QUIC, Zero-Copy VRAM DX11/DX12, P2P/Relay, zero Electron/WebView).

## Stato degli Sprint

| Sprint | Obiettivo | Stato |
|---|---|---|
| **Sprint 1** | **UI Windows "Griglia Parsec × Aether Glass" (`ui_d2d.rs` + `tray.rs`) + Estensione Schema Protocollo Condiviso** (varianti tipizzate e versionate backward-compatible per `Clipboard`, `FileTransfer`, `MediaControl`, `Telemetry`, `RemoteInput`, `Kvm`, `Rezume`, `Notification` + unit test) | `DONE` |
| **Sprint 2** | **Fase 1:** Clipboard Sync bidirezionale + cronologia, Drag & Drop File sulle card con progress bar, Media & Volume Control da telefono | `DONE` |
| **Sprint 3** | **Fase 2:** Floating Toolbar a scomparsa sullo streaming, Telemetria live (batteria/ping/rete + WoL), modalità Android Touchpad / Telecomando / Gamepad senza video | `PENDING` |
| **Sprint 4** | **Fase 3:** KVM multi-monitor (edge switching), ReZume (handoff link/contenuti), bridge Notifiche Android → Windows | `PENDING` |
| **Sprint 5** | **Parità UI Android Aether Glass (Jetpack Compose)** + fix completo CI GitHub Actions (Rust/Android) | `PENDING` |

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
