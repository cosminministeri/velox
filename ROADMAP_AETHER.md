# ROADMAP_AETHER.md — Velox "Aether Glass" Suite Roadmap

Trasformazione di **Velox** in una suite nativa Rust/Direct2D + Kotlin/Jetpack Compose con qualità visiva **Aether Glass** e ricchezza funzionale completa stile TwinDesk, preservando tutti i vantaggi nativi di Velox (`0%` CPU a riposo, bassa latenza UDP/QUIC, Zero-Copy VRAM DX11/DX12, P2P/Relay, zero Electron/WebView).

## Stato degli Sprint

| Sprint | Obiettivo | Stato |
|---|---|---|
| **Sprint 1** | **UI Windows "Griglia Parsec × Aether Glass" (`ui_d2d.rs` + `tray.rs`) + Estensione Schema Protocollo Condiviso** (varianti tipizzate e versionate backward-compatible per `Clipboard`, `FileTransfer`, `MediaControl`, `Telemetry`, `RemoteInput`, `Kvm`, `Rezume`, `Notification` + unit test) | `DONE` |
| **Sprint 2** | **Fase 1:** Clipboard Sync bidirezionale + cronologia, Drag & Drop File sulle card con progress bar, Media & Volume Control da telefono | `PENDING` |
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
