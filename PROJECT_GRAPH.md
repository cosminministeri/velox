# PROJECT_GRAPH.md — Velox (Native Bidirectional Low-Latency Remote Desktop)

> Mappa di navigazione del progetto (aggiornare a ogni aggiunta/spostamento di moduli, simboli pubblici o dipendenze).

## 0. Stato Progetto & Matrice Dispositivi
- **Stato attuale:** **TUTTE LE FASI 1–5 + PARSEC KILLER + AG-SYNC BIDIREZIONALE + HOSTING OPT-IN + FORTRESS SECURITY + ALWAYS-ADMIN ZERO-UAC + DIRECTX 12 OPZIONALE + KICK & KICK+BLOCCA OSPITI DAL BADGE `v0.14.1` IMPLEMENTATE, VERIFICATE & AUDITATE (PASS — `v0.14.1`, `240/240` test Rust OK, `0` warning Clippy/Inno, `0` errori `lintDebug`)**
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
  - **Windows Desktop App & Service (`Velox.exe`, `~12.59 MB` single-exe GUI + `VeloxService` `SYSTEM` / `velox-host.exe` CLI):** App desktop nativa **GPU Direct2D + DirectWrite** widescreen stile Parsec (`Velox v0.14.1`, `860×550` DIPs, apertura **in finestra di default**, sempre elevata Admin zero-UAC, zero WebView/Electron, zero PowerShell):
    - **UI Flagship Direct2D + Impostazioni (`ui_d2d.rs` + `tray.rs`):** sidebar sinistra (`272 DIP`) con emblema Velox + aurora glow + badge cliccabile 1-click (`● SYSTEM+UAC · Controllo totale` / `Attiva Admin + UAC (1-click) →`) + card `QUESTO PC` + griglia 2 colonne Card Dispositivi (`Avvia ▶`) e vista nativa **`⚙ Impostazioni`** (`Host` + `Client`, `settings.json` con hot-reload 2s in `VeloxService` e fallback locale Companion Mode).
    - **Ag-Sync Integrato Bidirezionale & Rich Clipboard Istantanea (`v0.10.0`, `file_sync.rs` + `file_sync_host.rs` + `clipboard.rs`):**
      - **Trasferimento File & Progetti PC ↔ PC e Android ↔ PC sul tunnel QUIC `0x05`** (zero porte extra, `Semaphore(4)`): **Smart Exclude Ag-Sync** (`node_modules`, `target`, `.gradle`, `dist`, `build`, `.next`, `.venv`, mantenendo `.git`, `.agent`, `.env`, `.sqlite`), verifica **SHA-256**, staging atomico RAII + backup `.velox-backups/`, `ImpersonateLoggedOnUser` RAII in `VeloxService` `SYSTEM`.
      - **Hardening NTFS Reparse & Browsing Bidirezionale Completo (`v0.10.0`):** whitelist fail-closed del tag reparse via `FindFirstFileW` (`IO_REPARSE_TAG_CLOUD*`, `IO_REPARSE_TAG_ONEDRIVE`, `IO_REPARSE_TAG_WOF` consentiti -> supporto completo **OneDrive / Known Folder Move**; symlink `0xA000_000C`, junction NTFS `0xA000_0003` e tag sconosciuti sempre bloccati su **tutti gli antenati root→target**), browsing sicuro di `Desktop`, **`OneDrive / Desktop`**, `Documenti`, `Download`, **dischi fissi secondari `D:\`..`Z:\`** (verifica `QueryDosDeviceW` anti-`subst` + canonical root) e cartelle top-level non di sistema su `C:\`, con **`PathAllowFilter` (`is_forbidden_nested_browse_or_pull_path`)** applicato su `ListDir`/`PullStart`/`walk_dir_iterative` (blocca sempre `ProgramData`, `Windows`, `AppData`, `.ssh`, `.aws`, `.gnupg`, `.kube`, `.docker`, ecc. preservando `.git`/`.agent`/`.env`).
      - **Clipboard Istantanea Bulletproof (`Ctrl+C` ↔ `Ctrl+V`):** `HostClipboardDaemon` (`HWND_MESSAGE`, `WM_CLIPBOARDUPDATE` < 1 ms, `apply_remote_sync(180ms)`, validazione `CF_HDROP` sotto `ActiveUserFsScope` + pre-validazione lessicale anti-UNC/NT-device/ADS in `push_clipboard_files_to_client`), **Testo 2 MiB + Immagini PNG/DIB 8 MiB + File `CF_HDROP` bidirezionali** (Host `Ctrl+C` → Client `Ctrl+V` anche su OneDrive/D:\ + auto-clipboard `CF_HDROP` anche dopo download `PullRemotePath`!).
    - **Self-Installer & Uninstaller Nativo (`Velox.exe --install-service` / `--uninstall-service`), Lista Amici & P2P, Media Zero-Copy VRAM (`3.23 ms` encode / `5.75 ms` totali su RTX 3090 HDR), Multi-Monitor, `MatchClient` RAII, WASAPI Echo Cancel, MoQ Per-GOP Uni-Streams di default + FEC opt-in, Auto-Updater P2P + GitHub `Velox-Setup.exe` SHA-256 obbligatorio (`0.10.0`, `DEFAULT_ANDROID_VERSION_CODE=13`).**
  - **Windows Client (`velox-client.exe` & embedded `Velox.exe --viewer`):** Viewer nativo Win32 **in finestra di default** con **motore selezionabile DirectX 11 / DirectX 12** (`--renderer d3d11|d3d12`, **Zero-Copy VRAM MF Decoder → `D3d11VideoRenderer` / `D3d12VideoRenderer`** `< 1 ms`), **Drag & Drop diretto (`WM_DROPFILES`)**, **Overlay Direct2D (`Ctrl+Shift+M` / `Ctrl+Shift+F`)** con **pillola collassata 1-click `V` + `⇄ File`** + **toast auto-dismiss 6s visibile anche a menu chiuso**, vista **`File & Progetti`** (`INVIA → PC CONTROLLATO` + `SCARICA ← PC CONTROLLATO` con **click diretto sull'intera riga del file**, `↓` su cartelle, retry automatico browse e **auto-clipboard `CF_HDROP` dopo ogni download**), Clipboard istantanea, Relative Mouse (`Ctrl+Shift+R`), Multi-Monitor (`Ctrl+Shift+D`), `WH_KEYBOARD_LL`, HUD `Enc · Dec · Net ms · DX12 · ZC · FEC`.
  - **P2P Signaling Server (`velox-signaling.exe`, `~2.18 MB`):** Server STUN/Signaling UDP self-hosted.
  - **Android Dual-Mode App (`app-debug.apk` `~21.4 MB` / `app-release-unsigned.apk` R8 `~6.82 MB`, `v0.14.1` `versionCode = 18`, `0` errori `lintDebug`, `0` warning Kotlin):**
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
│   └── velox.iss                               # **Wizard unico Windows Inno Setup 6 (`Velox-Setup.exe`)**: `PrivilegesRequired=admin`, stop pulito `VeloxService`, installa `%ProgramFiles%\Velox\Velox.exe`, `--install-service --silent --no-relaunch --no-desktop-shortcut`, `[UninstallRun]` `--uninstall-service --silent`, 0 warning
├── scripts/
│   ├── build-android-ffi.ps1                   # Build arm64-v8a (-P 26) + uniffi-bindgen Kotlin
│   ├── build-installer.ps1                     # Compila release `Velox.exe` + `ISCC.exe installer\velox.iss` -> `target\release\Velox-Setup.exe` + SHA-256
│   └── install-host-elevated.ps1               # Script CLI opzionale dev/enterprise (sostituito nelle release da `Velox-Setup.exe`)
├── crates/
│   ├── core/                                   # Crate `velox-core` (76 unit/integration test)
│   │   └── src/
│   │       ├── lib.rs                          # CORE_VERSION, PROTOCOL_VERSION(1), VIDEO_HEADER_LEN(16), MAX_DATAGRAM_PAYLOAD(1120), MAX_FRAME_BYTES(8MiB), MAX_FRAGMENTS(7490), DEFAULT_PORT(47984), export `fec`, `file_sync`, `settings`, `friends`, `nat`
│   │       ├── protocol.rs                     # VideoPacketHeader(16B BE), DisplayInfo, ResolutionRequestMode, ControlMessage(Hello..SetAudioMute), InputEvent(MouseMoveRel), **Rich `ClipboardPayload::{Text(2 MiB), ImagePng(8 MiB), Files}`** (`content_hash`, `encode/decode_message_with_limit`), PairingPayload
│   │       ├── file_sync.rs                    # **Ag-Sync engine nativo (`v0.10.0`)**: `is_excluded_project_dir`, `sanitize_rel_path`, `validate_host_browse_path_lexical`, `is_allowed_windows_reparse_tag` + `win_reparse` (`FindFirstFileW` zero-dep: consente Cloud/OneDrive/WOF, blocca symlink/junction/sconosciuti su tutti gli antenati root→target), `PathAllowFilter` + `list_local_dir_with_filter` (`OneDrive / Desktop`, `Disco (D:)`, filtro volume clutter) + `scan_paths_for_transfer_with_filter`, `StagingCommitter`, `handle_incoming_file_sync_stream`
│   │       ├── fec.rs                          # Reed-Solomon sistematico GF(256) (`0x11D`, matrice di Cauchy, Gauss-Jordan 0-RTT recovery), `FEC_DATAGRAM_MAGIC(0xFE)`, `FEC_MAX_FRAME_BYTES(48 KiB)`, `FecVideoEncoder`, `FecVideoDecoder` (cap anti-DoS)
│   │       ├── settings.rs                     # `VeloxSettings` (+ `client_graphics_engine: GraphicsEngine` default `DirectX11`, `auto_start_windows: bool` default `true`, `close_to_tray: bool` default `false`, `host_allow_public_wan: bool` default `false`), `GraphicsEngine::{DirectX11, DirectX12}`, `SETTINGS_FILENAME("settings.json")`, `ResolutionMode`, JSON atomico zero-dep, default `client_windowed_default = true`
│   │       ├── nat.rs                          # RFC 5389 STUN + UPnP IGD SSDP/SOAP (anti-SSRF; opt-in solo con `host_allow_public_wan=true`)
│   │       ├── friends.rs                      # Lista Amici Parsec-style (`VLX-XXXX-XXXX`, `FriendsStore` con deduplicazione `RemoteFriend` preservando `INV-*`, `velox://friend?...`)
│   │       ├── packetizer.rs                   # packetize_frame, FrameReassembler (anti-DoS 16MiB)
│   │       ├── security.rs                     # HostIdentity ECDSA P-256, TLS 1.3 cert pinning, BBR, finestre QUIC 2/4 MiB, `QUIC_DATAGRAM_BUFFER_BYTES(1 MiB)`
│   │       ├── abr.rs                          # QualityProfile (Auto/4G/Balanced/Ultra 1440p), AbrController Queuing-Delay
│   │       ├── audio.rs                        # OpusAudioEncoder/Decoder (`mousiki` pure-Rust 48kHz), clipboard_hash
│   │       ├── stats.rs                        # SessionStats
│   │       └── transport.rs                    # **`VeloxMuxUdpSocket` con pre-QUIC WAN stealth blackhole** (`is_trusted_local_or_tailscale_ip`, `allow_public_wan=false`, `punched_wan_peers`/`authenticated_wan_ip`), **`PairingRateLimiter` esponenziale (`30s→60m`) + global anti-botnet lockout (`15/5m`) + `block_ip_for` (Kick+Blocca clamp 24h, enforce incondizionato pre-accept/handshake/punch) + `150ms` delay + Personal Key bloccata da WAN**, **`SecurityAuditCallback`/`SecurityAuditKind::ClientKicked`**, `ConnectedPeerInfo::view_only`, `QuicHostServer::kick_active_client`/`disconnect_active_client` (emissione sicura `HostEvent::ClientDisconnected`), `STREAM_TAG_FILE_TRANSFER(0x05)` `Semaphore(4)`, MoQ Per-GOP Uni-Streams + FEC opt-in
│   ├── core-ffi/                               # Crate `velox-core-ffi` (UniFFI 0.28, android_cleaner = true, 5 test)
│   │   ├── uniffi.toml                         # package com.velox.remote.ffi, android = true, android_cleaner = true
│   │   └── src/
│   │       ├── lib.rs                          # `is_excluded_project_dir_ffi`, `FfiRemoteDirEntry/Listing`, `FfiFileTransferStatus`, `FfiUploadEntry`, `ClientSessionCallback` & `PhoneHostCallback` (`on_clipboard_image`, `on_file_received`), `VeloxClientHandle` (fail-closed `set_file_receive_dir`, `send_clipboard_image`, `send_paths`, `send_staged_entries`, `list_remote_dir`, `pull_remote_path`, `cancel/get_file_transfer_status`), `VeloxPhoneHostHandle` (file sync sandboxato + clipboard immagini)
│   │       └── bin/uniffi_bindgen.rs           # Runner CLI (`--features cli`)
│   ├── signaling/                              # Crate `velox-signaling` (bin `velox-signaling`, 13 test)
│   │   └── src/
│   │       ├── lib.rs / main.rs                # CLI (`--bind`, `--help`, Ctrl+C) + test integrazione
│   │       ├── protocol.rs                     # SignalMessage (Register, Lookup, PeerFound, PunchNotify, CheckPresence, PresenceStatus)
│   │       ├── server.rs                       # SignalingServer (subtle::ConstantTimeEq, rate-limit, anti-reflection, IP redaction)
│   │       └── client.rs                       # register_peer, lookup_peer, send_udp_punch_burst, check_presence
│   ├── host-windows/                           # Crate `velox-host-windows` (lib + bin `Velox` GUI/Service & `velox-host` CLI, 93 test)
│   │   ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.14.1.0) via `llvm-windres`
│   │   └── src/
│   │       ├── lib.rs                          # Core host runtime (`run_cli`, `run_gui_app` con delega Admin zero-UAC `request_elevated_ui_launch` + `acquire_ui_presence_guard` opt-in, `run_companion_dashboard`, `--install-service`, `--uninstall-service`, **Fortress Stealth + `security_audit.log`**, tracking `active_client_info` + Geo-IP WAN asincrono + `poll_kick_active_client`, Zero-Copy VRAM dispatch, `HostClipboardDaemon`, `file_sync_host`, `settings.json` hot-reload 2s)
│   │       ├── file_sync_host.rs               # **Ag-Sync Host Windows (`v0.10.0`)**: `ActiveUserFsScope`, `host_receive_dir` (Desktop / `OneDrive\Desktop` Known Folder Move), `host_browse_roots` (Desktop, `OneDrive\Desktop`/`Documents`, dischi fissi `D:\`..`Z:\` con `QueryDosDeviceW` anti-`subst`, cartelle utente top-level `C:\`), `is_forbidden_nested_browse_or_pull_path` cablato in `IncomingFileSyncConfig.path_filter`, `push_clipboard_files_to_client` con pre-validazione lessicale anti-UNC/NT-device/ADS + post-canonicalize
│   │       ├── display_mgr.rs                  # Multi-monitor Win32 (`enumerate_displays`, `resolve_dxgi_output`, `apply_display_mode` + RAII `DisplayResolutionGuard`)
│   │       ├── service.rs                      # Servizio Windows `VeloxService` (`LocalSystem`) **opt-in standby** (`Global\VeloxUiActive` + `Global\VeloxUiWake`), **Always-Admin Zero-UAC** (`Global\VeloxRequestUiLaunch` → verifica `TokenElevationTypeLimited`/`Full` + `TokenLinkedToken` + `Global\VeloxShowExistingUi`), **Scheduled Task `VeloxAutostart`** (`configure_windows_autostart`, `AtLogOn`, `S-1-5-32-544`, `HighestAvailable`), **`Global\VeloxKickClient` + `Global\VeloxKickBlockClient`** (`UI_KICK_EVENT_SDDL` `EVENT_MODIFY_STATE` only), `ServiceLiveStatus` (+ `active_client_*`), **Firewall Fortress (`LocalSubnet` + `100.64.0.0/10` ONLY)**, DACL `SECRET_FILES` (+ `security_audit.log*`)
│   │       ├── session_badge.rs                # **Badge Flottante PC Controllato (`v0.14.1`)**: finestra Direct2D `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` (`312×34` pillola con tasto inline 1-click **`Kick`** + DirectWrite ellipsis trimming), click -> scheda espansa (`336×204`: `Nome PC`, `IP`, `Posizione`, `Modalità`, **`Kick ospite`** + **`Kick & Blocca (5m)`**, `BadgeKickMode`)
│   │       ├── main.rs / bin/velox_app.rs      # Entrypoint CLI `velox-host.exe` & GUI/Service `Velox.exe`
│   │       ├── discovery.rs                    # Responder UDP `0.0.0.0:47986` (`VLXDISC1`)
│   │       ├── updater.rs                      # In-App Auto-Updater Windows (`0.14.1`, `DEFAULT_ANDROID_VERSION_CODE=18`, **Minor & Major Update** via GitHub HTTPS o Peer Tailscale `Velox-Setup.exe` con SHA-256 obbligatorio, `is_major_update`, `save_github_token`/`has_github_token`, Geo-IP privacy-safe `resolve_client_location_local`/`lookup_client_location`, Peer HTTP Server bindato ESCLUSIVAMENTE `<tailscale_ip>:47987`)
│   │       ├── probe.rs                        # DPI v2, nvEncodeAPI64.dll probe
│   │       ├── capture/dxgi.rs                 # DxgiCapturer (`DuplicateOutput1` skip 1-frame warmup FP16, multi-monitor, Zero-Copy VRAM ring 8-slot, `CheckVideoProcessorFormatConversion` HDR10, fallback CPU `sdr_white`+`hdr_lut`)
│   │       ├── encode/mf_hw.rs                 # MfHardwareEncoder (`IMFDXGIDeviceManager` Zero-Copy VRAM `encode_d3d11_nv12`, H.264 High / HEVC)
│   │       ├── input/win32.rs                  # SendInput (`inject_input_on_display` `MOUSEEVENTF_VIRTUALDESK` + `MouseMoveRel`, Secure Desktop `SYSTEM`, `SendSAS`)
│   │       ├── audio/wasapi.rs                 # WASAPI Loopback + Process Loopback Exclude (Discord/Teams) -> Opus
│   │       ├── clipboard.rs                    # **`HostClipboardDaemon`** (thread OS dedicato `HWND_MESSAGE` su `WinSta0\Default`, `WM_CLIPBOARDUPDATE` < 1 ms, `apply_remote_sync(180ms)`, `CF_HDROP` delegato a `ActiveUserFsScope`, Text 2 MiB + WIC PNG/DIB + `CF_HDROP`)
│   │       ├── ui_d2d.rs                       # Renderer GPU Direct2D + DirectWrite (banner cliccabile in evidenza Minor/Major Update all'avvio, tasto 1-click **`Kick`** nella card `QUESTO PC` a peer connesso, pulsante **`Gen`** 80-bit + avviso chiave corta, vista `⚙ Impostazioni` Host 9 righe + Client 8 righe con **`Motore Grafico` `DirectX 11`/`DirectX 12`**)
│   │       └── tray.rs                         # Controller Dashboard Direct2D (`Velox v0.14.1`, `HostSessionBadgeWindow`, `DashboardHit::KickActiveClient`, `poll_show_existing_ui_event`, `SettingClientGraphicsEngine` -> `--renderer d3d12`, `SettingAutoStartWindows`, `ConfigureGitHubToken`, `GenerateStrongAccessKey`, `WM_CLOSE` governato da `close_to_tray`, deduplicazione dispositivi `build_unified_combo_entries`)
│   └── client-windows/                         # Crate `velox-client-windows` (lib `velox_client_windows` + bin `velox-client`, 53 test)
│       ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.14.1.0) via `llvm-windres`
│       └── src/
│           ├── lib.rs                          # Core viewer runtime (**windowed di default**, `--renderer <d3d11|d3d12>`, incoming Host push + **`PullRemotePath` -> auto-clipboard `CF_HDROP`**, worker `FileSyncCommand`, `active_d3d11_gen` anti-TDR, multi-path)
│           ├── file_dialog.rs                  # **Dialoghi COM Win32** (`pick_files_to_send`, `pick_folder_to_send` `FOS_PICKFOLDERS` su STA dedicato, `open_folder_in_explorer`, `default_client_receive_dir`)
│           ├── main.rs / target.rs / probe.rs  # CLI, TargetEndpoint, DXGI/DPI probe
│           ├── decode/mf_hw.rs                 # MfVideoDecoder (`IMFDXGIDeviceManager` Zero-Copy VRAM `DecodedFrame::D3d11Nv12 { device_generation }` + fallback CPU)
│           ├── render_d3d11.rs                 # D3D11 `IDXGISwapChain1` + `ID3D11VideoProcessor` Zero-Copy (`< 1ms`, `set_vsync`, TDR recovery)
│           ├── render_d3d12.rs                 # **Native DirectX 12 Video Renderer (`v0.14.0`)**: `D3d12VideoRenderer` (`ID3D12Device`, `IDXGISwapChain3` Waitable 1-frame + `ALLOW_TEARING`, shader HLSL BT.709 NV12 anti-bleed, double-buffered `CpuNv12` upload, GPU-to-GPU Zero-Copy D3D11→D3D12 `SHARED_NTHANDLE` + shared fence obbligatoria + `Flush()` + barriere `COMMON<->PSR`) + `VideoRenderer::{D3d11(Box), D3d12(Box)}` con fallback automatico a DX11
│           ├── overlay_d2d.rs                  # **Overlay Direct2D (`v0.10.0`)**: toolbar collassata **`V` + `⇄ File`** (`102 DIP`) + **toast pill 6s (`296 DIP`)** visibile a menu chiuso, vista `Main` + **`File & Progetti`** (`INVIA → PC CONTROLLATO` + `SCARICA ← PC CONTROLLATO` con click full-row su file + `↓` su cartelle)
│           ├── input_map.rs                    # `Ctrl+Shift+M/F/D/R/I`, `Ctrl+Alt+End`, `Ctrl+Alt+1/2/3`, `HudTelemetry` (+ `dx12_active` -> badge `DX12`), traduzione PC/Android
│           ├── audio.rs                        # WASAPI Render + `audio_mute_flag` + Opus
│           ├── clipboard.rs                    # **Rich Clipboard Client** (`OpenClipboard(Some(owner_hwnd))`, `LocalReadOutcome::Busy`, Text 2 MiB + `"PNG"` + `RawDib` offload off-UI WIC + `CF_HDROP` + `Preferred DropEffect=COPY`)
│           └── window.rs                       # Win32 Viewer (**windowed di default**, `VideoRenderer` DX11/DX12 con degradazione sicura DX12→DX11 su errore runtime e reset `dx12_active`, `TransferStatusSlot` toast TTL 6s, `remote_dir_loaded_once` retry intelligente, `WM_CLIPBOARDUPDATE`, pre-paste barrier 40ms, `WM_DROPFILES`, `WM_MOUSEWHEEL` su Overlay Files, `WM_INPUT` Relative Mouse, `WH_KEYBOARD_LL`)
└── client-android/                             # App Android nativa Dual-Mode (AGP 8.10.1, Kotlin 2.1.21, Compose BOM 2025.04.01, NDK 27.2.12479018, `v0.14.1` `versionCode = 18`)
    └── app/
        ├── build.gradle.kts / proguard-rules.pro
        └── src/main/
            ├── AndroidManifest.xml             # `REQUEST_INSTALL_PACKAGES`, `FileProvider`, `usesCleartextTraffic` RFC1918/CGNAT
            ├── res/xml/file_paths.xml          # `velox_updates`, `velox_clipboard`, `velox_downloads`, `velox_app_downloads`, `velox_internal_downloads`
            └── java/com/velox/remote/
                ├── MainActivity.kt             # ConnectScreen <-> StreamScreen, `ActiveClientSession.configureAppContext`, **`onWindowFocusChanged(true)` → sync clipboard Android 10–15**
                ├── ffi/velox_core_ffi.kt       # [generato] Binding UniFFI Kotlin v0.9.0 (`isExcludedProjectDirFfi`, `FfiRemoteDirEntry/Listing`, `FfiFileTransferStatus`, `PhoneHostCallback` estesa)
                ├── bridge/
                │   ├── VeloxBridge.kt          # Diagnostics, parsePairingUriSafe, self-test
                │   ├── ActiveClientSession.kt  # `FileSyncStorage` (Scoped Storage + `MediaStore.Downloads`/`MediaScanner`), `setFileReceiveDir` sincrono pre-`welcome()`, `sendFilesFromUris`/`sendProjectFolderFromTreeUri` (`DocumentsContract` + `CopyOutcome` zero skip + `isExcludedProjectDirFfi`), `listRemoteDir`, `pullRemotePath`, `cancelFileTransfer`, `sendClipboardNow`, `onClipboardImage`/`onFileReceived`, polling 1 Hz telemetria/displays
                │   ├── ClipboardSync.kt        # **Rich Clipboard Android 10–15** (Text 2 MiB + Immagini PNG 8 MiB via `FileProvider` `ClipData.newUri` + `androidx.core.graphics.scale` + `syncOnWindowFocus()` 120ms + `forceSendLocalClipboard()`)
                │   └── VeloxPrefs.kt           # Persistenza privata (`MODE_PRIVATE`), `preferredCodec`, `showStatsHud`, `SavedFriend`, `signalingServer`, cache peers
                ├── update/AppUpdater.kt        # Auto-Updater in-app 1-tap (P2P `:47987` + GitHub, verifica SHA-256 + firma APK)
                ├── video/HardwareDecoder.kt    # MediaCodec low-latency (`decodeMs` EMA zero-alloc, `INPUT_DEQUEUE_TIMEOUT_US=12ms` + retry `drainOutputLocked` su P-frame/IDR, `KEYFRAME_DEQUEUE_TIMEOUT_US=25ms`)
                ├── audio/AudioPlayer.kt        # AudioTrack low-latency + `setMuted()`
                ├── input/{KeyMapper.kt,TouchController.kt} # Set-1 scancodes, Trackpad 1/2/3 dita, Direct Touch, Pinch-to-Zoom 1x–5x
                ├── host/
                │   ├── VeloxAccessibilityService.kt # Rootless PC->Android
                │   ├── ScreenEncoder.kt        # MediaProjection + MediaCodec H.264 HW
                │   ├── VeloxScreenHostService.kt # FGS mediaProjection + **`onFileReceived` → `MediaStore.Downloads` + notifica + `onClipboardImage` + `setFileReceiveDir` sandboxato**
                │   ├── NetworkAddressProbe.kt  # LAN + VPN `tun*` Tailscale/WireGuard discovery
                │   └── TailscalePeerDiscovery.kt # Discovery multi-sorgente UDP `:47986` + API opzionale
                └── ui/
                    ├── theme/VeloxTheme.kt     # Midnight Obsidian + Electric Cyan WCAG AA+
                    ├── ConnectScreen.kt        # Flagship UI v0.9.0 (`↻ Aggiorna`, card 1-tap `▶`, 1440p + H.264/HEVC, `Mostra Stats HUD`, Amici, `ShareCard`)
                    ├── FileTransferSheet.kt    # **Bottom Sheet Ag-Sync Compose** (tab `Invia al PC` File/Foto/Cartella Progetto + `Smart Exclude` · tab `Sfoglia PC` con download `↓` 1-tap · Progress card live + `Annulla`/`Apri` · layout compatto landscape `LazyColumn` singola)
                    ├── StreamScreen.kt         # TextureView Zoom/Pan, `StatsHudBadge`, wiring `FileTransferSheet` (`OpenMultipleDocuments`/`OpenDocumentTree`), banner `transferNotice`
                    └── QuickKeyBar.kt          # Barra top con `Tastiera`, **`File` (Ag-Sync)**, **`Appunti` (1-tap)**, **`M1/2`**, **`Audio`/`Muto`**, barra dev `Win+X` & `Ctrl+Alt+Del`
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
- **Build Wizard Unico Windows (`Velox-Setup.exe`):** `.\scripts\build-installer.ps1 -Version 0.14.1`
- **Avvio Host PC (Tray + DXGI + NVENC + Audio + Clipboard):** `.\target\release\velox-host.exe --serve`
- **Smoke Test Live DXGI + NVENC:** `.\target\release\velox-host.exe --encode-test`
- **Avvio Viewer PC (PC->PC o PC->Android):** `.\target\release\velox-client.exe --pair "velox://pair?..."` (oppure `--connect <ip[:port]> --pin <XXXX-XXXX>`)
- **Avvio Signaling P2P self-hosted:** `.\target\release\velox-signaling.exe --bind 0.0.0.0:47985`
- **Build Core Android (`.so` ARM64 + UniFFI):** `.\scripts\build-android-ffi.ps1`
- **Build APK Debug + Release R8 + Lint:** `cd client-android; .\gradlew.bat assembleDebug assembleRelease lintDebug`
- **Installazione APK via ADB:** `& "$env:ANDROID_HOME\platform-tools\adb.exe" install -r client-android\app\build\outputs\apk\debug\app-debug.apk`
