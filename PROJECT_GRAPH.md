# PROJECT_GRAPH.md — Velox (Native Bidirectional Low-Latency Remote Desktop)

> Mappa di navigazione del progetto (aggiornare a ogni aggiunta/spostamento di moduli, simboli pubblici o dipendenze).

## 0. Stato Progetto & Matrice Dispositivi
- **Stato attuale:** **TUTTE LE FASI 1–5 IMPLEMENTATE, VERIFICATE & AUDITATE (PASS — `v0.7.2`, `161/161` test Rust OK)**
  - **Windows Desktop App & Service (`Velox.exe`, `~9.5 MB` single-exe GUI + `VeloxService` `SYSTEM` / `velox-host.exe` CLI):** App desktop nativa **GPU Direct2D + DirectWrite** widescreen stile Parsec (`Velox v0.7.2`, `860×550` DIPs ottimizzata a 100/125/150% DPI su 1080p, zero WebView/Electron, zero dropdown bianchi Win32, zero PowerShell):
    - **UI Flagship Direct2D (`ui_d2d.rs` + `tray.rs`):** sidebar sinistra (`272 DIP`) con emblema vettoriale Velox + aurora glow + **badge cliccabile 1-click** (`● SYSTEM+UAC · Controllo totale` quando attivo, oppure **`Attiva Admin + UAC (1-click) →`** / **`Riavvia Servizio SYSTEM+UAC →`** con UAC nativo, `ModalOpenGuard` + cooldown 800ms) + card `QUESTO PC` (`Velox ID` cliccabile, badge rete, chip `PIN`, CTA gradiente `+ Invita Amico`, `Chiave Personale`, barra `Aggiorna`/`Tray`/`Chiudi`); area principale con **griglia 2 colonne scrollabile di Card Dispositivi stile Parsec** (icone vettoriali PC/Android/Ospite, pallino online smeraldo con halo, badge rotta colorati, pulsante diretto 1-click `Avvia ▶`, rimozione `×`), **pillole segmentate anti-aliased** `Qualità` (`4G`/`Auto`/`Ultra`) & `Codec` (`H.264`/`HEVC`), dock `Connessione Rapida` con focus ring ciano e modali Direct2D con selettore permessi a pillole.
    - **Self-Installer Nativo Zero-PowerShell (`Velox.exe --install-service`) & Servizio `NT AUTHORITY\SYSTEM` (`VeloxService` in `C:\Program Files\Velox`):** 1-click dalla UI o CLI (`ShellExecuteW("runas")` ancorato alla Dashboard): abilita `SeTakeOwnership`/`SeBackup`/`SeRestore`, blocca l'handle del binario reale via `QueryFullProcessImageNameW` (zero rename-swap TOCTOU, compatibile `Velox (1).exe` e OneDrive Cloud), chiude istanze precedenti, installa atomicamente in `C:\Program Files\Velox\Velox.exe`, blinda Owner (`SYSTEM`/`Administrators`) + DACL protetti handle-based (`SetSecurityInfo` 2-passi) su `Program Files\Velox`, `ProgramData\Velox` e `updates\` (con purge di eventuali file/sottocartelle pre-piantati non-trusted), migra in sicurezza config/segreti, imposta `SoftwareSASGeneration=3` via Registry Win32, apre Firewall (`netsh.exe` System32), registra/aggiorna `VeloxService` (`LocalSystem`, `AUTO_START`, failure actions anche non-crash, preservando parametri custom tramite `QueryServiceConfigW` allineato a 8B), aggiorna `Velox.lnk` via COM `IShellLinkW`, attende `Global\VeloxSystemHostAlive` e riapre `Velox.exe` in `● SYSTEM+UAC · Controllo totale`.
    - **Lista Amici stile Parsec & P2P Zero-Tailscale:** `Velox ID` permanente (`VLX-XXXX-XXXX`), `friends.json` con rollback atomico `N1` e permessi (`Libero` / `Chiedi conferma` con popup `WTSSendMessageW`/`MessageBoxTimeoutW` 25s / `Solo vista` con blocco input + clipboard), NAT traversal **STUN RFC 5389 + UPnP IGD** automatico + **Signaling P2P (`velox-signaling`)** con UDP hole-punching sullo stesso socket `47984` (`VeloxMuxUdpSocket`) + Tailscale fallback opzionale.
    - **Media & Auto-Updater (`v0.7.1` Service-Preserving):** DXGI `DuplicateOutput1` + GPU `ID3D11VideoProcessor` resize+BT.709 NV12 -> NVENC **H.264 High Profile** (8×8 DCT) / **HEVC**, `QualityVsSpeed=50`, VBV `500 ms` (`~3.8–4.4 ms` su RTX 3090), isteresi `set_bitrate` ≥ 5%, coda host `video_tx(2)` -> MoQ Per-GOP Uni-Streams + BBR + finestre QUIC `2 MiB`/`4 MiB` + ABR Queuing-Delay (finestra scorrevole 20 tick BBR + isteresi 2 tick); WASAPI Loopback -> Opus; Win32 `SendInput`; auto-updater in-app 1-click (`TCP 47987` + GitHub fallback + staging `%LOCALAPPDATA%\Velox` in service mode + supporto OTS-UAC con guardia anti-UNC/SystemDrive pre-I/O + aggiornamento atomico prioritario di `C:\Program Files\Velox\Velox.exe` + attesa 10s su `VeloxSystemHostAlive` + `MOVEFILE_DELAY_UNTIL_REBOOT` per transizioni legacy).
  - **Windows Client (`velox-client.exe` & embedded `Velox.exe --viewer`):** Viewer nativo Win32 zero-WebView con renderer hardware Direct3D 11 (`< 1 ms`), `LanUltra` `2560×1440` nativo (senza clamp a 1080p/1200p), coda decode `8` con reset IDR su drop, hook tastiera lock-free **`WH_KEYBOARD_LL`** (`Win`/`Alt+Tab`/`Win+X`/`Ctrl+Shift+Esc`/`Alt+F4`, `Ctrl+Alt+End`→`SendCtrlAltDel`, `Ctrl+Alt+1/2/3` switch live bitrate ABR con esclusione `AltGr` + release modificatori, `Ctrl+Alt+Shift+Q`/`G`), HUD titlebar arricchita (`risoluzione · codec · profilo · fps · Mb/s · ms`), connessione multi-endpoint ordinata (`LAN` → `Signaling P2P` → `Pubblico UPnP` → `Tailscale`).
  - **P2P Signaling Server (`velox-signaling.exe`, `~2.2 MB`):** Server STUN/Signaling UDP self-hosted con `Register` (`auth_token` `subtle::ConstantTimeEq`), `Lookup`, `PunchNotify` e `CheckPresence` autenticato con redazione IP (`0.0.0.0:0`), rate-limit + quota per IP.
  - **Android Dual-Mode App (`app-debug.apk` `~14.6 MB` / `app-release-unsigned.apk` R8 `~5.6 MB`, `v0.7.2` `versionCode = 9`, `0` errori `lintDebug`, `0` warning Kotlin):**
    - **Viewer (`Connect` -> `StreamScreen`):** design flagship **Midnight Obsidian + Aurora** con emblema vettoriale Velox, **pulsante 1-tap `↻ Aggiorna` / `⬆ vX.Y.Z` sempre visibile in cima nell'header** (`MinimalHeader` + `UpdateNoticePill` inline chiudibile + `collectUpdatePeerIps`/`refreshPeers` inclusivi di `friends`), card dispositivi stile Parsec con avatar OS Canvas + pulsante 1-tap `▶` quick-connect, CTA a gradiente ciano-sky, selettore 1-tap **Qualità + Codec (`H.264`/`HEVC`)** persistito in `VeloxPrefs`, `LAN_ULTRA` `2560×1440@60`, switching dinamico `activeCodec` anti-schermo nero su fallback H.264/Phone Host, `TextureView` frame-locked Zoom 1x–5x & Pan, `StatsHudBadge` a pillola traslucida RTT color-coded sotto `QuickKeyBar`, `QuickKeyBar` con `Tastiera` 1-tap + **`Win+X`** e **`Ctrl+Alt+Del`**, **Amici e Miei PC** con badge rotta colorati (`LAN`/`P2P`/`Pub`/`TS`) e hint `velox://pair`, `AppUpdater` in-app 1-tap (timeout Tailscale 4G/5G `2.5s`/`3.0s`), `ClipboardSync`.
    - **Phone Host (`Share Phone`):** `MediaProjection` + `ScreenEncoder` H.264 HW (`Welcome` forza `H264` su `PlatformKind::Android`) -> QUIC + `VeloxAccessibilityService` rootless + hero `Velox ID` e `Invita Amico`.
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
│   ├── core/                                   # Crate `velox-core` (43 unit/integration test)
│   │   └── src/
│   │       ├── lib.rs                          # CORE_VERSION, PROTOCOL_VERSION(1), VIDEO_HEADER_LEN(16), MAX_DATAGRAM_PAYLOAD(1120), MAX_FRAME_BYTES(8MiB), MAX_FRAGMENTS(7490), DEFAULT_PORT(47984), export `friends` & `nat`
│   │       ├── protocol.rs                     # VideoPacketHeader(16B BE), ControlMessage(Hello/Welcome/RequestKeyframe/BitrateHint/Ping/Pong/Disconnect), InputEvent(Mouse/Key/Touch/AndroidAction/TextInput/SystemCommand::SendCtrlAltDel), ClipboardPayload, PairingPayload, .validate(), encode/decode
│   │       ├── nat.rs                          # RFC 5389 STUN (`discover_public_endpoint_stun`, `discover_public_endpoint_on_socket`) + UPnP IGD SSDP/SOAP (`try_upnp_map_udp_port`, `try_upnp_unmap_udp_port`, anti-SSRF RFC1918 + check `src.ip() == location.ip`)
│   │       ├── friends.rs                      # Lista Amici Parsec-style: `derive_velox_id` (`VLX-XXXX-XXXX`), `generate_friend_secret`, `FriendAccess` (`Unattended`/`AskApproval`/`ViewOnly`), `FriendEntry`, `FriendsStore` (JSON atomico zero-dep, `find_by_secret` constant-time), `encode_friend_code`/`decode_friend_code` (`velox://friend?...`), `ordered_connect_candidates` (LAN → Pubblico → Tailscale)
│   │       ├── packetizer.rs                   # packetize_frame, packetize_frame_with_mtu, AssembledFrame, FrameReassembler (sparse HashMap anti-DoS, cap globale 16MiB, namespace (MediaKind, frame_id), replay guard)
│   │       ├── security.rs                     # HostIdentity (ECDSA P-256, load_or_generate atomico + 0o600), PinnedCertVerifier (TLS 1.3, subtle::ConstantTimeEq), BBR, `initial_rtt(20ms)`, `QUIC_DATAGRAM_BUFFER_BYTES(128 KiB)`, `send_window(2 MiB)`, `stream_receive_window(2 MiB)`, `receive_window(4 MiB)`, `QUIC_MAX_MTU(1250)`, pairing code/URI
│   │       ├── abr.rs                          # QualityProfile(Auto 1080p60 12M [4–30M] | CellularLow 720p30 3M [1–6M] | Balanced 1080p60 15M [6–25M] | LanUltra 1440p60 25M [14–50M]), AbrController (Queuing-Delay con finestra scorrevole BBR 20 tick + isteresi 2 tick + reset su `set_profile`)
│   │       ├── audio.rs                        # OpusAudioEncoder, OpusAudioDecoder (pure-Rust `mousiki` 48kHz stereo LowDelay), clipboard_hash (FNV-1a)
│   │       ├── stats.rs                        # SessionStats
│   │       └── transport.rs                    # `VeloxMuxUdpSocket` (QUIC + Signaling + UDP punch 47984 con `raw_send_socket`), `QuicHostServer` (MoQ Per-GOP uni-streams, timeout `200ms`/`280ms`, `Welcome` forza `H264` su `PlatformKind::Android`, `set_auth_hook` + `HostAuthDecision` + blocco input & clipboard su `AllowViewOnly`, `set_reject_loopback_clients`), `QuicClientSession` (telemetria `conn.rtt()` BBR primario, `connect_with_socket`, `open_timeout` 2.5s / `APPROVAL_WAIT_TIMEOUT` 35s)
│   ├── core-ffi/                               # Crate `velox-core-ffi` (UniFFI 0.28, android_cleaner = true, 4 test)
│   │   ├── uniffi.toml                         # package com.velox.remote.ffi, android = true, android_cleaner = true
│   │   └── src/
│   │       ├── lib.rs                          # VeloxClientHandle (`connect`, `connect_via_signaling` su singolo UDP socket bucato, `send_ctrl_alt_del`), VeloxPhoneHostHandle, `FfiFriendInfo`, `derive_velox_id`, `generate_friend_secret_ffi`, `encode_friend_code_ffi`, `decode_friend_code_ffi`, `discover_public_endpoint_stun_ffi`, `lookup_peer_signaling_ffi`
│   │       └── bin/uniffi_bindgen.rs           # Runner CLI (`--features cli`)
│   ├── signaling/                              # Crate `velox-signaling` (bin `velox-signaling`, 13 test)
│   │   └── src/
│   │       ├── lib.rs / main.rs                # CLI (`--bind`, `--help`, Ctrl+C) + test integrazione
│   │       ├── protocol.rs                     # SignalMessage (Register, Lookup, PeerFound, PunchNotify, CheckPresence, PresenceStatus), cap 1024B, max 32 peer
│   │       ├── server.rs                       # SignalingServer (subtle::ConstantTimeEq auth, rate-limit 30/s/IP, quota 8/IP, anti-reflection Lookup, CheckPresence con IP mascherato `0.0.0.0:0`)
│   │       └── client.rs                       # register_peer, lookup_peer, recv_punch_notify, send_udp_punch_burst, check_presence(_on_socket), punch_and_lookup_on_socket
│   ├── host-windows/                           # Crate `velox-host-windows` (lib + bin `Velox` GUI/Service & `velox-host` CLI, 62 test)
│   │   ├── build.rs / assets/{velox.rc,velox.ico} # Compila risorsa PE Windows (icona multi-res 16..256px + VS_VERSION_INFO 0.7.2.0) via `llvm-windres`
│   │   └── src/
│   │       ├── lib.rs                          # Core host runtime (`run_cli`, `run_gui_app`, `--service`/`--system-host`/`--install-service`, coda `video_tx(2)`, isteresi `set_bitrate` ≥ 5%, Companion Dashboard read-only su `host_cert.der`, NAT UPnP+STUN, signaling task mux 47984, Friends `auth_hook` + popup, `release_all_modifiers`, `set_reject_loopback_clients`)
│   │       ├── service.rs                      # Servizio Windows `VeloxService` (`StartServiceCtrlDispatcherW` Session 0 → `--system-host` Session 1 `SYSTEM`) + Self-Installer nativo zero-PowerShell (`run_install_service_cli`, `launch_install_service_elevated`, `installed_service_exe_path`, `system_drive_letter`, `apply_protected_handle_security` 2-passi + `GetSecurityInfo` owner check + `purge_untrusted_subtree`, `open_verified_source_exe_handle` via `QueryFullProcessImageNameW`, `query_existing_service_args`, `RegSetValueExW` `SoftwareSASGeneration=3`, `netsh.exe`/`schtasks.exe` via `GetSystemDirectoryW`, `IShellLinkW`), `sync_thread_to_active_input_desktop`, `inject_ctrl_alt_del_sas`, `live_status.json` + `live_pin.secret`, SCM control
│   │       ├── main.rs                         # Entrypoint CLI `velox-host.exe`
│   │       ├── bin/velox_app.rs                # Entrypoint Windows GUI/Service `Velox.exe` (`windows_subsystem = "windows"`)
│   │       ├── discovery.rs                    # Responder UDP `0.0.0.0:47986` (`VLXDISC1`, `<=1150B` JSON con `app_version`, `update_port`, `velox_id` opzionale)
│   │       ├── updater.rs                      # In-App Auto-Updater Windows (`0.7.2`, `DEFAULT_ANDROID_VERSION_CODE=9`) + Peer HTTP Server TCP `47987` (anti-reparse/symlink anche su `File` aperto, anti-Slowloris, SHA-256 cached; client pull parallelo 2s Tailscale/loopback + WinHTTP GitHub fallback; `--apply-update` con staging `%LOCALAPPDATA%\Velox` in service mode, anti-UNC/SystemDrive pre-I/O OTS-UAC, swap prioritario `C:\Program Files\Velox\Velox.exe`, attesa 10s `VeloxSystemHostAlive`, `MOVEFILE_DELAY_UNTIL_REBOOT` legacy fallback)
│   │       ├── probe.rs                        # DPI v2, LoadLibraryExW SYSTEM32|DATAFILE su nvEncodeAPI64.dll
│   │       ├── capture/dxgi.rs                 # DxgiCapturer (`DuplicateOutput1` + `E_ACCESSDENIED` UAC/Winlogon `sync_thread_to_active_input_desktop`, backoff 60ms anti-busy-spin, GPU `ID3D11VideoProcessor` resize+BT.709 NV12)
│   │       ├── encode/mf_hw.rs                 # MfHardwareEncoder (`encode_nv12` + `encode_bgra`, NVENC async MFT H.264 **High Profile** / HEVC CBR, `QualityVsSpeed=50`, VBV `500 ms`)
│   │       ├── input/win32.rs                  # SendInput (sync Secure Desktop in `SYSTEM`, `SystemCommand::SendCtrlAltDel` -> `SendSAS`, `release_all_modifiers`, scancode hardware Enter/Tab/Backspace, batching UTF-16 surrogate-safe)
│   │       ├── audio/wasapi.rs                 # WASAPI Loopback -> 48kHz stereo resampler -> OpusAudioEncoder
│   │       ├── clipboard.rs                    # Win32 CF_UNICODETEXT RAII + ClipboardSyncTracker
│   │       ├── ui_d2d.rs                       # Renderer GPU Direct2D + DirectWrite (`ID2D1DCRenderTarget` `ALPHA_MODE_IGNORE` ClearType + fallback software + retry su `EndDraw`, DIB 32bpp double-buffered, widescreen `860×550` DIPs, aurora radial glow, emblema vettoriale Velox, status pill cliccabile `InstallOrElevateService` con freccia hover, card Parsec 2 colonne scrollabili, icone vettoriali PC/Phone/Key/Copy/Play/Refresh, pillole segmentate `Qualità`/`Codec`, CTA gradiente, modali Direct2D, hit-test `HitRegion` single-source-of-truth)
│   │       └── tray.rs                         # Controller Dashboard Direct2D (`Velox v0.7.2`, `is_system_active` live, 1-click `InstallOrElevateService` con `ModalOpenGuard` + cooldown 800ms, `close_all_existing_dashboard_windows` 2-fasi, zero ComboBox/Button Win32, solo 3 `EDIT` scuri con focus ring ciano, hover/cursor/wheel, `restore_pin_if_matches_friend`, rollback `N1` su `friends.json`, fallback GDI d'emergenza, viewer `--viewer` + fallback in-process) + System Tray
│   └── client-windows/                         # Crate `velox-client-windows` (lib `velox_client_windows` + bin `velox-client`, 39 test)
│       ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.7.2.0) via `llvm-windres`
│       └── src/
│           ├── lib.rs                          # Core viewer runtime (`run_cli`, `run_viewer_in_process`, `negotiate_client_resolution` nativo `2560×1440` su `LanUltra`, coda decode `8` + `drop_occurred` reset IDR, multi-path `LAN → Signaling P2P → Pubblico → Tailscale`)
│           ├── main.rs                         # Thin wrapper CLI `velox-client.exe`
│           ├── target.rs                       # TargetEndpoint, parse_target
│           ├── probe.rs                        # DXGI hardware GPU preferita + mfplat.dll probe + DPI v2
│           ├── decode/mf_hw.rs                 # MfVideoDecoder (H.264/HEVC -> raw NV12)
│           ├── render_d3d11.rs                 # Hardware Direct3D 11 `D3d11VideoRenderer` (`IDXGISwapChain1` + `ID3D11VideoProcessor`, `< 1ms/frame`)
│           ├── input_map.rs                    # `compute_letterbox_rect`, `should_intercept_system_key` (include `Ctrl+Alt+1/2/3` con esclusione `AltGr`), `RemoteModifierTracker`, `format_hud_title_with_grab` (`risoluzione · codec · profilo · fps · Mb/s · ms`), traduzione PC->PC & PC->Android
│           ├── audio.rs                        # WASAPI Render + OpusAudioDecoder
│           ├── clipboard.rs                    # Win32 clipboard sync
│           └── window.rs                       # Win32 Viewer Window (`VeloxNativeViewerWindowClass_{seq}`, `WH_KEYBOARD_LL` lock-free + `WM_APP_SET_PROFILE` + `active_codec`/`active_profile` atomici, release modificatori su hotkey/focus-loss/close/CAD, D3D11 diretto + fallback GDI)
└── client-android/                             # App Android nativa Dual-Mode (AGP 8.10.1, Kotlin 2.1.21, Compose BOM 2025.04.01, NDK 27.2.12479018)
    └── app/
        ├── build.gradle.kts / proguard-rules.pro
        └── src/main/
            ├── AndroidManifest.xml             # `REQUEST_INSTALL_PACKAGES`, `FileProvider` (`${applicationId}.fileprovider`), `usesCleartextTraffic` (ristretto a RFC1918/CGNAT in `AppUpdater`)
            ├── res/xml/file_paths.xml          # `<cache-path name="velox_updates" path="updates/" />`
            └── java/com/velox/remote/
                ├── MainActivity.kt             # ConnectScreen <-> StreamScreen, retainedSession su configChanges
                ├── ffi/velox_core_ffi.kt       # [generato] Binding UniFFI Kotlin (`android_cleaner = true`)
                ├── bridge/
                │   ├── VeloxBridge.kt          # Diagnostics async/retryable, parsePairingUriSafe, self-test
                │   ├── ActiveClientSession.kt  # Sink holder atomico (`sinkLock`), `activeCodec: StateFlow<FfiCodec>` (re-init automatico su fallback HEVC→H.264), `connect` + `connectViaSignaling` (stesso UDP socket), `sendCtrlAltDel()`, PTS unwrap, throttled IDR, off-UI teardown
                │   ├── ClipboardSync.kt        # ClipboardManager monitor sequenziato (`pendingRemoteSeq`) anti-loop
                │   └── VeloxPrefs.kt           # Persistenza privata (`MODE_PRIVATE`, `peersLock`, `friendsLock`) Chiave Personale, `preferredCodec` (`h264`/`hevc`), `SavedFriend` (cap 64, toString oscurato), `signalingServer`, `clientPeerId`, `phoneHostCertSha256`, ultimo host, cache dispositivi Tailscale/LAN, Tailscale API Key e GitHub Token opzionale
                ├── update/
                │   └── AppUpdater.kt           # Auto-Updater in-app 1-tap: `UpdateCheckResult` (`Available`/`UpToDate`/`Error`), probe PC Tailscale/LAN TCP `47987` (timeout 2.5s/3.0s 4G/Tailscale, SHA-256 obbligatorio) + GitHub Releases fallback (stripping Auth su redirect), verifica ZIP magic + SHA-256 + `packageName`/`versionCode`/certificati firma API 26–35 + `FileProvider` installer
                ├── video/HardwareDecoder.kt    # MediaCodec low-latency (`val codec: FfiCodec`) + KEY_MAX_INPUT_SIZE + crop-* + recovery
                ├── audio/AudioPlayer.kt        # AudioTrack low-latency + ERROR_DEAD_OBJECT recovery
                ├── input/
                │   ├── KeyMapper.kt            # Win32 Set-1 scancodes + punteggiatura dev + combo
                │   └── TouchController.kt      # Trackpad 1/2/3 dita (tap 12dp/320ms + hold 18ms race-free) vs Direct Touch + Pinch-to-Zoom 1x-5x & Pan
                ├── host/
                │   ├── VeloxAccessibilityService.kt # Rootless PC->Android (`maximumWindowMetrics` / `Display.getRealMetrics`, API 28+ LockScreen guard)
                │   ├── ScreenEncoder.kt        # MediaProjection + MediaCodec H.264 HW surface encoder (SPS/PPS prepend, strict teardown)
                │   ├── VeloxScreenHostService.kt # FGS mediaProjection (`teardownScope` off-main, `sessionGeneration`, RemoteInputRouter)
                │   ├── NetworkAddressProbe.kt  # LAN + Android VpnService `tun*` (Tailscale 100.64.0.0/10 & WireGuard privati) IPv4 discovery (filtra cellulare/dummy)
                │   └── TailscalePeerDiscovery.kt # Discovery multi-sorgente (UDP `:47986` broadcast LAN + unicast Tailscale 2-round solo RFC1918/CGNAT + Tailscale REST API opzionale cancellabile + merge anti-collisione)
                └── ui/
                    ├── theme/VeloxTheme.kt     # Dark theme Midnight Obsidian (`#070B12`) + Electric Cyan/Sky/Indigo WCAG AA+ (>= 5.57:1)
                    ├── ConnectScreen.kt        # Flagship UI v0.7.2 (sfondo Aurora radial glow, `VeloxBrandMark` Canvas, `MinimalHeader` con pulsante 1-tap `↻ Aggiorna`/`⬆ vX.Y.Z` sempre visibile + `UpdateNoticePill` chiudibile + `friends` prioritari in `collectUpdatePeerIps`/`refreshPeers`, `ModePillSwitch`, `VeloxGradientButton`, card dispositivi stile Parsec con avatar OS Canvas + quick-connect 1-tap `▶` race-free, `QualityAndCodecPanel` 1-tap `Auto`/`4G`/`Bilanciata`/`Ultra 1440p` + `H.264`/`HEVC`, `UpdateBannerCard`, `+ Amico` con guida `velox://pair`, `ShareCard` hero `Velox ID`)
                    ├── StreamScreen.kt         # TextureView frame-locked zoom/pan, `activeCodec` dynamic decoder re-init (guardia `Lifecycle.State.STARTED`), `StatsHudBadge` a pillola traslucida color-coded RTT sotto `QuickKeyBar` (`safeDrawing`), `onSendCtrlAltDel`, IME insets, BackHandler, VirtualCursor
                    └── QuickKeyBar.kt          # Barra top con pill 1-tap `Tastiera`, barra dev collassabile con **`Win+X`** e **`Ctrl+Alt+Del`**, sticky Ctrl/Alt, `CompactImeInputBar` nativo (`RemoteImeEditText` + `RemoteInputConnection` + `BreakIterator`), barra Android Host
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
