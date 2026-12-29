# ROADMAP_AETHER.md — Velox "Aether Glass" Suite Roadmap

Trasformazione di **Velox** in una suite nativa Rust/Direct2D + Kotlin/Jetpack Compose con qualità visiva **Aether Glass** e ricchezza funzionale completa stile TwinDesk, preservando tutti i vantaggi nativi di Velox (`0%` CPU a riposo, bassa latenza UDP/QUIC, Zero-Copy VRAM DX11/DX12, P2P/Relay, zero Electron/WebView).

## Stato degli Sprint

| Sprint | Obiettivo | Stato |
|---|---|---|
| **Sprint 1** | **UI Windows Aether Glass (`ui_d2d.rs` + `tray.rs`) + Estensione Schema Protocollo Condiviso** (varianti tipizzate e versionate backward-compatible per `Clipboard`, `FileTransfer`, `MediaControl`, `Telemetry`, `RemoteInput`, `Kvm`, `Rezume`, `Notification` + unit test) | `DONE` |
| **Sprint 2** | **Fase 1:** Clipboard Sync bidirezionale con cronologia evoluta + Drag & Drop File Transfer + Media/Volume Control | `PENDING` |
| **Sprint 3** | **Fase 2:** Floating Toolbar a scomparsa sullo streaming + Telemetria live nelle card (batteria/ping/rete + WoL) + Android Touchpad/Remote/Gamepad senza video | `PENDING` |
| **Sprint 4** | **Fase 3:** KVM multi-monitor (edge switching evoluto) + ReZume (handoff URL/contenuti) + Bridge notifiche Android → Windows | `PENDING` |
| **Sprint 5** | **Parità UI Android Aether Glass (Jetpack Compose)** + fix & verifica completa CI GitHub Actions (Rust/Android) | `PENDING` |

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
- **UI Windows Aether Glass (`crates/host-windows/src/ui_d2d.rs`, `tray.rs`, `i18n/{dashboard_table.rs,tray_table.rs}`):**
  - Frameless Titlebar integrata (`WM_NCCALCSIZE` con fix massimizzazione + `DwmExtendFrameIntoClientArea` + `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`), controlli `—`, `□`, `×` in alto a destra e drag/doppio-click `HTCAPTION` su tutta la fascia alta.
  - Sfondo Aether Glass condiviso continuo (`#151518` + doppio gradiente radiale `#0A84FF` `0.13 → 0.0` top-left e `#5E5CE6` `0.09 → 0.0` bottom-right) su tutta la finestra senza stacchi tra sidebar e stage.
  - Sidebar sinistra (`220 DIP`, divisore `rgba(255,255,255,0.07)`): header Velox `18pt Bold` + stato cliccabile `● Pronto · Visibile`, Device Tiles `radius 18px` (`rgba(255,255,255,0.06)` / selezionata `rgba(10,132,255,0.20)`) con mini-silhouette PC/smartphone accesa/spenta + `+ Aggiungi dispositivo`, navigazione inferiore (`Panoramica`, `Condividi / QR`, `Impostazioni`, righe `36 DIP`, `radius 14px`, estensibile agli Sprint 2–4).
  - Stage Principale: header `24pt Bold` + sottotitolo `#98989D` + pillola ricerca `Ctrl+K`, Hero Card `"PC ↔ Dispositivo"` (`radius 20px`, `rgba(235,242,255,0.062)`, specular rim `1px` `rgba(255,255,255,0.09)`) con silhouette Questo PC ↔ linea connessione (tratteggiata a riposo; gradiente `#32D74B → #0A84FF` con impulso luminoso scorrevole + badge `P2P · X ms` quando connesso) ↔ silhouette dispositivo selezionato + pillole `radius 999px` (`Connetti` `#6EB5FF` testo `#101114` / `Disconnetti` `#FF453A`, `Accendi (WoL)`, `Rimuovi`), e Card Controlli Rapidi (`radius 20px`, righe `46 DIP`: switch visibilità `38×22`, segmented control qualità `Fluido / Bilanciato / Nitido`, copia rapida Tag/QR).
  - Quiet-When-Idle (`0%` CPU a riposo), DPI scaling `100%/125%/150%` e hit-testing completo.
- **Audit Chiusura Sprint 1 (`PASS`):** `cargo clippy --workspace --all-targets -- -D warnings` (0 warning), `cargo test --workspace` (`411/411` PASS), Audit Ostile Round 1 + Round 2 (`VERDETTO: PASS`, 0 `[BLOCCANTE]`/`[ALTO]`/`[MEDIO]`), verifica visiva live su Windows 11 (`1020×650`, `IdleCpuDelta3s = 0.0156s` ≈ `0%` CPU a riposo).
