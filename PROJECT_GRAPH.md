# PROJECT_GRAPH.md — Velox (Native Bidirectional Low-Latency Remote Desktop)

> Mappa di navigazione del progetto (aggiornare a ogni aggiunta/spostamento di moduli, simboli pubblici o dipendenze).

## 0. Stato Progetto & Matrice Dispositivi
- **Stato attuale:** **TUTTE LE FASI 1–5 + PARSEC KILLER `v0.8.0` + AG-SYNC & RICH CLIPBOARD `v0.9.1` IMPLEMENTATE, VERIFICATE & AUDITATE (PASS — `v0.9.1`, `220/220` test Rust OK)**
  - **Windows Desktop App & Service (`Velox.exe`, `~11.47 MB` single-exe GUI + `VeloxService` `SYSTEM` / `velox-host.exe` CLI):** App desktop nativa **GPU Direct2D + DirectWrite** widescreen stile Parsec (`Velox v0.9.1`, `860×550` DIPs, apertura **in finestra di default**, zero WebView/Electron, zero PowerShell):
    - **UI Flagship Direct2D + Impostazioni (`ui_d2d.rs` + `tray.rs`):** sidebar sinistra (`272 DIP`) con emblema Velox + aurora glow + badge cliccabile 1-click (`● SYSTEM+UAC · Controllo totale` / `Attiva Admin + UAC (1-click) →`) + card `QUESTO PC` + griglia 2 colonne Card Dispositivi (`Avvia ▶`) e vista nativa **`⚙ Impostazioni`** (`Host` + `Client`, `settings.json` con hot-reload 2s in `VeloxService` e fallback locale Companion Mode).
    - **Ag-Sync Integrato & Rich Clipboard Istantanea (`v0.9.0`, `file_sync.rs` + `file_sync_host.rs` + `clipboard.rs`):**
      - **Trasferimento File & Progetti sul tunnel QUIC `0x05`** (zero porte extra, zero codici pairing in sessione, `Semaphore(4)`): **Smart Exclude Ag-Sync** (`node_modules`, `target`, `.gradle`, `dist`, `build`, `.next`, `.venv`, ecc. mantenendo `.git`, `.agent`, `.env`, `.sqlite`), verifica **SHA-256** per ogni file, staging atomico RAII + **backup preventivo** `.velox-backups/`, serializzazione `COMMIT_LOCK` + `EXDEV`-only fallback, pre-validazione lessicale anti-SMB/UNC/NT-Device/Zip-Slip/reparse-point + **`ImpersonateLoggedOnUser` RAII (`RevertToSelf`)** in `VeloxService` `SYSTEM` (zero LPE, salva e sfoglia nel vero profilo utente `Desktop\Velox Received` / `Desktop`/`Documenti`/`Download` via `WTSQueryUserToken` + `GetUserProfileDirectoryW`, fail-closed senza utente attivo, esclusione `ProgramData\Velox` e `AppData`).
      - **Clipboard Istantanea Bulletproof (`Ctrl+C` ↔ `Ctrl+V`):** thread OS dedicato `HostClipboardDaemon` con `HWND_MESSAGE` reale (`OpenClipboard(Some(hwnd))`), `AddClipboardFormatListener` (`WM_CLIPBOARDUPDATE` < 1 ms), applicazione sincrona `apply_remote_sync(180ms)` via `oneshot`, buffering UAC/desktop-switch, supporto **Testo 2 MiB + Immagini PNG/DIB (Windows WIC nativo + `trim_png_to_iend`) + File `CF_HDROP`** (auto-push `Ctrl+C` file ≤ 256 MiB / 2000 file con inserimento `CF_HDROP` + `Preferred DropEffect = COPY` sul peer per `Ctrl+V` reale in Esplora File!).
    - **Self-Installer Nativo Zero-PowerShell (`Velox.exe --install-service`) & `VeloxService` (`SYSTEM`), Lista Amici & P2P, Media Zero-Copy VRAM (`3.23 ms` encode / `5.75 ms` totali su RTX 3090 HDR), Multi-Monitor, `MatchClient` RAII, WASAPI Echo Cancel, MoQ Per-GOP Uni-Streams di default + FEC opt-in con barriera anti-sorpasso & `1 MiB` datagram buffer, `video_tx(4)` + `DROP_KEYFRAME_COOLDOWN=800ms`, Auto-Updater P2P (`0.9.1`, `DEFAULT_ANDROID_VERSION_CODE=12`).**
  - **Windows Client (`velox-client.exe` & embedded `Velox.exe --viewer`):** Viewer nativo Win32 **in finestra di default** con **Zero-Copy D3D11 MF Decoder → `IDXGISwapChain1`** (`< 1 ms`), **Drag & Drop diretto (`WM_DROPFILES`)** sulla finestra per inviare file/progetti, **Overlay Direct2D (`Ctrl+Shift+M` / `Ctrl+Shift+F`)** con vista completa **`File & Progetti (Ag-Sync)`** (`Invia File →`, `Invia Progetto →` via COM `IFileOpenDialog`, toggle `Smart Exclude`, barra progresso live/Annulla/Apri Ricevuti, **Browser remoto con `WM_MOUSEWHEEL` + download `↓` 1-click**), **Clipboard istantanea** (`AddClipboardFormatListener` + `OpenClipboard(owner_hwnd)` + Sync-on-Focus/Connect + pre-paste flush `Ctrl+V` con barriera 40ms a caldo + offload WIC `dib_to_png` off-UI + `CF_HDROP`), Relative Mouse (`Ctrl+Shift+R`), Multi-Monitor (`Ctrl+Shift+D`), `WH_KEYBOARD_LL`, HUD `Enc · Dec · Net ms · ZC · FEC`.
  - **P2P Signaling Server (`velox-signaling.exe`, `~2.18 MB`):** Server STUN/Signaling UDP self-hosted.
  - **Android Dual-Mode App (`app-debug.apk` `~20.27 MB` / `app-release-unsigned.apk` R8 `~6.45 MB`, `v0.9.1` `versionCode = 12`, `0` errori `lintDebug`, `0` warning Kotlin):**
    - **Viewer (`Connect` -> `StreamScreen`):** design flagship **Midnight Obsidian + Aurora**, pulsante 1-tap `↻ Aggiorna`, Stats HUD stile Parsec, **Multi-Monitor `M1/2`**, **Audio/Muto**, **pill `File` → `FileTransferSheet` (Ag-Sync)** (invio File/Foto/Video `OpenMultipleDocuments` & intere Cartelle Progetto `OpenDocumentTree` + `DocumentsContract` con **Smart Exclude**, sfoglia & scarica dal PC in `Download/Velox/` con `MediaStore.Downloads`, progresso live, layout compatto landscape), **pill 1-tap `Appunti`** + sync automatico su `onWindowFocusChanged(true)` (Android 10–15) + **Immagini PNG clipboard via `FileProvider`**.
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
├── scripts/
│   ├── build-android-ffi.ps1                   # Build arm64-v8a (-P 26) + uniffi-bindgen Kotlin
│   └── install-host-elevated.ps1               # Setup 1-click Servizio Windows `VeloxService` (`LocalSystem` in `%ProgramFiles%\Velox` ACL `/inheritance:r`, `C:\ProgramData\Velox` blindato, `SoftwareSASGeneration=3` per Ctrl+Alt+Del, migrazione config da `%APPDATA%\Velox`, Firewall UDP 47984/47986 + TCP 47987, shortcut Desktop) + `-TaskOnly` + `-Uninstall`
├── crates/
│   ├── core/                                   # Crate `velox-core` (69 unit/integration test)
│   │   └── src/
│   │       ├── lib.rs                          # CORE_VERSION, PROTOCOL_VERSION(1), VIDEO_HEADER_LEN(16), MAX_DATAGRAM_PAYLOAD(1120), MAX_FRAME_BYTES(8MiB), MAX_FRAGMENTS(7490), DEFAULT_PORT(47984), export `fec`, `file_sync`, `settings`, `friends`, `nat`
│   │       ├── protocol.rs                     # VideoPacketHeader(16B BE), DisplayInfo, ResolutionRequestMode, ControlMessage(Hello..SetAudioMute), InputEvent(MouseMoveRel), **Rich `ClipboardPayload::{Text(2 MiB), ImagePng(8 MiB), Files}`** (`content_hash`, `encode/decode_message_with_limit`), PairingPayload
│   │       ├── file_sync.rs                    # **Ag-Sync engine nativo**: `is_excluded_project_dir`, `sanitize_rel_path`, `validate_host_browse_path_lexical` (anti-SMB/UNC/NT-Device/ADS/traversal), `ensure_no_reparse_or_symlink` (anti-junction NTFS `0x0400`), `FsSecurityScope` trait, `scan_paths_for_transfer`, `StagingCommitter` (RAII + `COMMIT_LOCK` + `EXDEV`-only fallback + `.velox-backups/`), streaming chunk 64 KiB + SHA-256 (`send_push_stream_with_scope`, `receive_push_stream`, `request_list_dir`, `request_pull_stream`, `handle_incoming_file_sync_stream`)
│   │       ├── fec.rs                          # Reed-Solomon sistematico GF(256) (`0x11D`, matrice di Cauchy, Gauss-Jordan 0-RTT recovery), `FEC_DATAGRAM_MAGIC(0xFE)`, `FEC_MAX_FRAME_BYTES(48 KiB)`, `FecVideoEncoder`, `FecVideoDecoder` (cap anti-DoS)
│   │       ├── settings.rs                     # `VeloxSettings`, `SETTINGS_FILENAME("settings.json")`, `ResolutionMode`, JSON atomico zero-dep, default `client_windowed_default = true`
│   │       ├── nat.rs                          # RFC 5389 STUN + UPnP IGD SSDP/SOAP (anti-SSRF)
│   │       ├── friends.rs                      # Lista Amici Parsec-style (`VLX-XXXX-XXXX`, `FriendsStore`, `velox://friend?...`)
│   │       ├── packetizer.rs                   # packetize_frame, FrameReassembler (anti-DoS 16MiB)
│   │       ├── security.rs                     # HostIdentity ECDSA P-256, TLS 1.3 cert pinning, BBR, finestre QUIC 2/4 MiB, `QUIC_DATAGRAM_BUFFER_BYTES(1 MiB)`
│   │       ├── abr.rs                          # QualityProfile (Auto/4G/Balanced/Ultra 1440p), AbrController Queuing-Delay
│   │       ├── audio.rs                        # OpusAudioEncoder/Decoder (`mousiki` pure-Rust 48kHz), clipboard_hash
│   │       ├── stats.rs                        # SessionStats
│   │       └── transport.rs                    # `VeloxMuxUdpSocket`, `STREAM_TAG_FILE_TRANSFER(0x05)`, `Semaphore(4)` concorrenza file-sync, apertura EAGER `STREAM_TAG_CLIPBOARD(0x03)` (cap `MAX_CLIPBOARD_MESSAGE_BYTES`), `QuicHostServer`/`QuicClientSession::{set_file_sync_handler, open_file_transfer_stream}`, gating `AllowViewOnly` su `0x02`/`0x03`/`0x05`, **MoQ Per-GOP Uni-Streams di default (`fec_enabled=false`) + FEC opt-in `<=16 KiB` con barriera `last_stream_frame_at` RTT-adaptive, `VIDEO_REORDER_MAX_BUFFERED=12`/`45ms`, `KEYFRAME_REQ_COOLDOWN=750ms`**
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
│   ├── host-windows/                           # Crate `velox-host-windows` (lib + bin `Velox` GUI/Service & `velox-host` CLI, 85 test)
│   │   ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.9.0.0) via `llvm-windres`
│   │   └── src/
│   │       ├── lib.rs                          # Core host runtime (`run_cli`, `run_gui_app`, `run_companion_dashboard`, `--install-service`, Zero-Copy VRAM dispatch, `HostClipboardDaemon` + `apply_remote_sync(180ms)` + auto-push `FilesCopied`, `file_sync_host` handler, `settings.json` hot-reload 2s, `DisplayResolutionGuard`, NAT UPnP+STUN, signaling mux 47984)
│   │       ├── file_sync_host.rs               # **Ag-Sync Host Windows**: `ActiveUserFsScope` (`ImpersonateLoggedOnUser` RAII), `host_receive_dir` fail-closed in `SYSTEM` (`<Profile>\Desktop\Velox Received`), `host_browse_roots` (esclude `ProgramData\Velox`, `AppData`, dot-dir), `build_host_file_sync_handler` (`CF_HDROP` su `place_in_clipboard`), `push_clipboard_files_to_client` (≤256 MiB / 2000 file)
│   │       ├── display_mgr.rs                  # Multi-monitor Win32 (`enumerate_displays`, `resolve_dxgi_output`, `apply_display_mode` + RAII `DisplayResolutionGuard`)
│   │       ├── service.rs                      # Servizio Windows `VeloxService` (`LocalSystem`), `--install-service` nativo zero-PowerShell, **`resolve_active_user_profile_dir` (`WTSQueryUserToken` + `GetUserProfileDirectoryW`)**, **`impersonate_active_console_user` (`ImpersonateLoggedOnUser` + RAII `RevertToSelf`)**, `is_thread_on_active_input_desktop`, `sync_thread_to_active_input_desktop`, `inject_ctrl_alt_del_sas`
│   │       ├── main.rs / bin/velox_app.rs      # Entrypoint CLI `velox-host.exe` & GUI/Service `Velox.exe`
│   │       ├── discovery.rs                    # Responder UDP `0.0.0.0:47986` (`VLXDISC1`)
│   │       ├── updater.rs                      # In-App Auto-Updater Windows (`0.9.1`, `DEFAULT_ANDROID_VERSION_CODE=12`) + Peer HTTP Server TCP `47987`
│   │       ├── probe.rs                        # DPI v2, nvEncodeAPI64.dll probe
│   │       ├── capture/dxgi.rs                 # DxgiCapturer (`DuplicateOutput1` skip 1-frame warmup FP16, multi-monitor, Zero-Copy VRAM ring 8-slot, `CheckVideoProcessorFormatConversion` HDR10, fallback CPU `sdr_white`+`hdr_lut`)
│   │       ├── encode/mf_hw.rs                 # MfHardwareEncoder (`IMFDXGIDeviceManager` Zero-Copy VRAM `encode_d3d11_nv12`, H.264 High / HEVC)
│   │       ├── input/win32.rs                  # SendInput (`inject_input_on_display` `MOUSEEVENTF_VIRTUALDESK` + `MouseMoveRel`, Secure Desktop `SYSTEM`, `SendSAS`)
│   │       ├── audio/wasapi.rs                 # WASAPI Loopback + Process Loopback Exclude (Discord/Teams) -> Opus
│   │       ├── clipboard.rs                    # **`HostClipboardDaemon`** (thread OS dedicato `HWND_MESSAGE` su `WinSta0\Default`, `AddClipboardFormatListener` `WM_CLIPBOARDUPDATE` < 1 ms, `OpenClipboard(Some(hwnd))`, `apply_remote_sync(180ms)`, `ReadClipboardOutcome::Busy`, `trim_png_to_iend`, buffering UAC `VecDeque(8)`, **Text 2 MiB + WIC PNG/DIB `64MiB+4K` + `CF_HDROP` + `Preferred DropEffect=COPY`**)
│   │       ├── ui_d2d.rs                       # Renderer GPU Direct2D + DirectWrite (`Velox v0.9.0`, vista `⚙ Impostazioni` Host/Client, card Parsec 2 colonne)
│   │       └── tray.rs                         # Controller Dashboard Direct2D (`Velox v0.9.0`, Companion Mode, `InstallOrElevateService`, `friends.json`, System Tray)
│   └── client-windows/                         # Crate `velox-client-windows` (lib `velox_client_windows` + bin `velox-client`, 48 test)
│       ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.9.0.0) via `llvm-windres`
│       └── src/
│           ├── lib.rs                          # Core viewer runtime (**windowed di default**, `set_file_sync_handler` incoming Host push → `CF_HDROP`, worker `FileSyncCommand::{PushPaths,ListRemoteDir,PullRemotePath,CancelActiveTransfer,EncodeAndSendDib}` con `latest_dib_seq`, `active_d3d11_gen` anti-TDR, multi-path)
│           ├── file_dialog.rs                  # **Dialoghi COM Win32** (`pick_files_to_send`, `pick_folder_to_send` `FOS_PICKFOLDERS` su STA dedicato, `open_folder_in_explorer`, `default_client_receive_dir`)
│           ├── main.rs / target.rs / probe.rs  # CLI, TargetEndpoint, DXGI/DPI probe
│           ├── decode/mf_hw.rs                 # MfVideoDecoder (`IMFDXGIDeviceManager` Zero-Copy VRAM `DecodedFrame::D3d11Nv12 { device_generation }` + fallback CPU)
│           ├── render_d3d11.rs                 # D3D11 `IDXGISwapChain1` + `ID3D11VideoProcessor` Zero-Copy (`< 1ms`, `set_vsync`, TDR recovery)
│           ├── overlay_d2d.rs                  # **Overlay Direct2D (`Ctrl+Shift+M` / `Ctrl+Shift+F`)**: vista `Main` + vista **`File & Progetti (Ag-Sync)`** (`360 DIP`, `Invia File`/`Invia Progetto`, `Smart Exclude`, barra progresso live + `Annulla` + `Apri Ricevuti`, **Browser Remoto** con `contains_screen_point` per `WM_MOUSEWHEEL` + download `↓`), badge con mini progress pill
│           ├── input_map.rs                    # `Ctrl+Shift+M/F/D/R/I`, `Ctrl+Alt+End`, `Ctrl+Alt+1/2/3`, `HudTelemetry`, traduzione PC/Android
│           ├── audio.rs                        # WASAPI Render + `audio_mute_flag` + Opus
│           ├── clipboard.rs                    # **Rich Clipboard Client** (`OpenClipboard(Some(owner_hwnd))`, `LocalReadOutcome::Busy` + `6×5ms`, Text 2 MiB + `"PNG"` `trim_png_to_iend` + `RawDib` offload off-UI WIC + `CF_HDROP` hash ordinato + `Preferred DropEffect=COPY`)
│           └── window.rs                       # Win32 Viewer (**windowed di default**, `AddClipboardFormatListener` `WM_CLIPBOARDUPDATE`, Sync-on-Focus/Connect, pre-paste flush `Ctrl+V` con barriera 40ms su `SentTextOrImage`, **`DragAcceptFiles` + `WM_DROPFILES`**, `WM_MOUSEWHEEL` su Overlay Files, `WM_INPUT` Relative Mouse, `WM_DPICHANGED`, `WH_KEYBOARD_LL`)
└── client-android/                             # App Android nativa Dual-Mode (AGP 8.10.1, Kotlin 2.1.21, Compose BOM 2025.04.01, NDK 27.2.12479018, `v0.9.0` `versionCode = 11`)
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
- **Avvio Host PC (Tray + DXGI + NVENC + Audio + Clipboard):** `.\target\release\velox-host.exe --serve`
- **Smoke Test Live DXGI + NVENC:** `.\target\release\velox-host.exe --encode-test`
- **Avvio Viewer PC (PC->PC o PC->Android):** `.\target\release\velox-client.exe --pair "velox://pair?..."` (oppure `--connect <ip[:port]> --pin <XXXX-XXXX>`)
- **Avvio Signaling P2P self-hosted:** `.\target\release\velox-signaling.exe --bind 0.0.0.0:47985`
- **Build Core Android (`.so` ARM64 + UniFFI):** `.\scripts\build-android-ffi.ps1`
- **Build APK Debug + Release R8 + Lint:** `cd client-android; .\gradlew.bat assembleDebug assembleRelease lintDebug`
- **Installazione APK via ADB:** `& "$env:ANDROID_HOME\platform-tools\adb.exe" install -r client-android\app\build\outputs\apk\debug\app-debug.apk`
