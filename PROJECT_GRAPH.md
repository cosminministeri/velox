# PROJECT_GRAPH.md — Velox (Native Bidirectional Low-Latency Remote Desktop)

> Mappa di navigazione del progetto (aggiornare a ogni aggiunta/spostamento di moduli, simboli pubblici o dipendenze).

## 0. Stato Progetto & Matrice Dispositivi
- **Stato attuale:** **TUTTE LE FASI 1–5 + PARSEC KILLER `v0.8.0` IMPLEMENTATE, VERIFICATE & AUDITATE (PASS — `v0.8.0`, `191/191` test Rust OK)**
  - **Windows Desktop App & Service (`Velox.exe`, `~10.16 MB` single-exe GUI + `VeloxService` `SYSTEM` / `velox-host.exe` CLI):** App desktop nativa **GPU Direct2D + DirectWrite** widescreen stile Parsec (`Velox v0.8.0`, `860×550` DIPs ottimizzata a 100/125/150% DPI su 1080p, apertura **in finestra di default**, zero WebView/Electron, zero dropdown bianchi Win32, zero PowerShell):
    - **UI Flagship Direct2D + Impostazioni (`ui_d2d.rs` + `tray.rs`):** sidebar sinistra (`272 DIP`) con emblema vettoriale Velox + aurora glow + **badge cliccabile 1-click** (`● SYSTEM+UAC · Controllo totale` / `Attiva Admin + UAC (1-click) →`) + card `QUESTO PC` (`Velox ID`, badge rete, chip `PIN`, `+ Invita Amico`, `Chiave Personale`, barra `⚙ Impostazioni`/`Aggiorna`/`Tray`/`Chiudi`); area principale switchabile tra **griglia 2 colonne scrollabile di Card Dispositivi stile Parsec** (`Avvia ▶`, `×`, pillole `Qualità`/`Codec`, dock `Connessione Rapida`) e **vista nativa Direct2D `⚙ Impostazioni`** con 2 tab (`Host` — FPS 30/60/120/144, Bitrate 10–80M, Risoluzione `Mantieni`/`Adatta al Client`/`1080p`/`1440p`, Audio, Echo Cancel Discord/Teams, FEC RS-GF256, Avvio visibile/Tray; `Client` — Apertura `In finestra (consigliato)`/Schermo intero, VSync, Immersive Keys, Bottone Overlay, Stats HUD, Relative Mouse, FEC Client) + `Ripristina predefiniti`, salvataggio atomico `settings.json` con hot-reload 2s in `VeloxService` e fallback locale `%APPDATA%\Velox\client_settings.json` in Companion Mode.
    - **Self-Installer Nativo Zero-PowerShell (`Velox.exe --install-service`) & Servizio `NT AUTHORITY\SYSTEM` (`VeloxService` in `C:\Program Files\Velox`):** 1-click dalla UI o CLI (`ShellExecuteW("runas")`): abilita privilegi, blocca l'handle reale via `QueryFullProcessImageNameW`, installa atomicamente in `C:\Program Files\Velox\Velox.exe`, blinda Owner + DACL protetti (`SetSecurityInfo` 2-passi) su `Program Files\Velox`, `ProgramData\Velox` (incluso `settings.json` in `MIGRATE_FILES`/`PUBLIC_READ_FILES`) e `updates\`, imposta `SoftwareSASGeneration=3`, apre Firewall, registra/avvia `VeloxService` (`LocalSystem`) e `Velox.lnk`.
    - **Lista Amici stile Parsec & P2P Zero-Tailscale:** `Velox ID` permanente (`VLX-XXXX-XXXX`), `friends.json` con rollback atomico `N1` e permessi (`Libero` / `Chiedi conferma` / `Solo vista` con blocco input + clipboard + `SwitchDisplay`/`RequestResolutionMode`/`SetAudioMute`), NAT traversal **STUN RFC 5389 + UPnP IGD** + **Signaling P2P (`velox-signaling`)** con UDP hole-punching su porta `47984` (`VeloxMuxUdpSocket`) + Tailscale opzionale.
    - **Media Zero-Copy VRAM, Multi-Monitor, Echo Cancel & Hybrid FEC (`v0.8.0`):** cattura DXGI `DuplicateOutput1` (skip 1-frame warmup `FP16` → `B8G8R8A8_UNORM`) + **`ID3D11VideoProcessor` GPU 8-slot VRAM NV12 ring → NVENC MFT Zero-Copy (`IMFDXGIDeviceManager` + `MFCreateDXGISurfaceBuffer`)** (`avg_capture_ms=2.52 ms`, `avg_encode_ms=3.23 ms`, `avg_total_ms=5.75 ms` misurati su RTX 3090 HDR, zero PCIe readback, degradazione sicura a CPU NV12 + tone-mapper `sdr_white` su FP16 persistente/TDR); **Multi-Monitor** (`display_mgr.rs`, `SwitchDisplay` live + `inject_input_on_display` `MOUSEEVENTF_VIRTUALDESK` + `MouseMoveRel`) + **`MatchClient` risoluzione host** con RAII `DisplayResolutionGuard`; **WASAPI Process Loopback Exclude** (Discord/Teams echo cancellation su Windows 10 20348+/11); trasporto **Hybrid MoQ Per-GOP Uni-Streams + Reed-Solomon GF(256) FEC Datagrams (`0xFE`, 0-RTT recovery)** retrocompatibile con `v0.7.x` + telemetria `HostTelemetry` 1 Hz (`Enc / Cap / ZC / FEC`); auto-updater in-app 1-click (`TCP 47987` + GitHub, service-preserving).
  - **Windows Client (`velox-client.exe` & embedded `Velox.exe --viewer`):** Viewer nativo Win32 **in finestra di default** (`fullscreen=false`, zero-WebView) con **Zero-Copy D3D11 MF Decoder (`IMFDXGIDeviceManager` + guardia `device_generation` anti-TDR) → `ID3D11VideoProcessor` → `IDXGISwapChain1`** (`< 1 ms`, VSync ON/OFF configurabile), **Overlay Menu nativo Direct2D in-sessione** (`overlay_d2d.rs`, `Ctrl+Shift+M` + badge discreto `28×28` DIP `V` nascosto durante Relative Mouse, monitor switcher, qualità, audio mute, risoluzione, Immersive/VSync/Relative Mouse, `Ctrl+Alt+Del`), **Relative Mouse Raw Input** (`WM_INPUT` + `ClipCursor` + `Ctrl+Shift+R`), hook tastiera lock-free **`WH_KEYBOARD_LL`** (`Ctrl+Shift+M/D/R/I`, `Ctrl+Alt+End`, `Ctrl+Alt+1/2/3`, `Win`/`Alt+Tab`), HUD telemetria `Enc · Dec · Net ms · ZC · FEC`, supporto `WM_DPICHANGED`, connessione multi-endpoint (`LAN → P2P → Pubblico → Tailscale`).
  - **P2P Signaling Server (`velox-signaling.exe`, `~2.18 MB`):** Server STUN/Signaling UDP self-hosted con `Register` (`subtle::ConstantTimeEq`), `Lookup`, `PunchNotify`, `CheckPresence` con redazione IP, rate-limit + quota per IP.
  - **Android Dual-Mode App (`app-debug.apk` `~15.20 MB` / `app-release-unsigned.apk` R8 `~5.78 MB`, `v0.8.0` `versionCode = 10`, `0` errori `lintDebug`, `0` warning Kotlin):**
    - **Viewer (`Connect` -> `StreamScreen`):** design flagship **Midnight Obsidian + Aurora**, pulsante 1-tap `↻ Aggiorna` / `⬆ vX.Y.Z` sempre visibile in cima, toggle **`Mostra Stats HUD`** persistito in `VeloxPrefs`, **Stats HUD stile Parsec** (`Enc · Dec · Net ms · ZC · FEC` con `decodeMs` zero-alloc EMA), **Multi-Monitor pill `M1/2`** & **Audio Mute toggle** in `QuickKeyBar` (+ `Tastiera` 1-tap, `Win+X`, `Ctrl+Alt+Del`), card dispositivi 1-tap `▶`, **Qualità 1440p + Codec `H.264`/`HEVC`**, `TextureView` frame-locked Zoom 1x–5x & Pan, Amici + `AppUpdater` 1-tap + `ClipboardSync`.
    - **Phone Host (`Share Phone`):** `MediaProjection` + `ScreenEncoder` H.264 HW -> QUIC + `VeloxAccessibilityService` rootless + hero `Velox ID` e `Invita Amico`.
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
│   ├── core/                                   # Crate `velox-core` (58 unit/integration test)
│   │   └── src/
│   │       ├── lib.rs                          # CORE_VERSION, PROTOCOL_VERSION(1), VIDEO_HEADER_LEN(16), MAX_DATAGRAM_PAYLOAD(1120), MAX_FRAME_BYTES(8MiB), MAX_FRAGMENTS(7490), DEFAULT_PORT(47984), export `fec`, `settings`, `friends`, `nat`
│   │       ├── protocol.rs                     # VideoPacketHeader(16B BE), DisplayInfo, ResolutionRequestMode, ControlMessage(Hello/Welcome/RequestKeyframe/BitrateHint/Ping/Pong/Disconnect + v0.8.0 ClientCapabilities/DisplayList/SwitchDisplay/HostTelemetry/RequestResolutionMode/SetAudioMute), InputEvent(MouseMoveRel inclusa), ClipboardPayload, PairingPayload, .validate(), encode/decode
│   │       ├── fec.rs                          # Reed-Solomon sistematico GF(256) (`0x11D`, matrice di Cauchy, Gauss-Jordan 0-RTT recovery), `FEC_DATAGRAM_MAGIC(0xFE)`, `FEC_MAX_FRAME_BYTES(48 KiB)`, `FecVideoEncoder`, `FecVideoDecoder` (cap anti-DoS)
│   │       ├── settings.rs                     # `VeloxSettings`, `SETTINGS_FILENAME("settings.json")`, `ResolutionMode` (`KeepHost`/`MatchClient`/`Fixed1080p`/`Fixed1440p`), JSON atomico zero-dep, default `client_windowed_default = true`
│   │       ├── nat.rs                          # RFC 5389 STUN (`discover_public_endpoint_stun`, `discover_public_endpoint_on_socket`) + UPnP IGD SSDP/SOAP (`try_upnp_map_udp_port`, `try_upnp_unmap_udp_port`, anti-SSRF RFC1918 + check `src.ip() == location.ip`)
│   │       ├── friends.rs                      # Lista Amici Parsec-style: `derive_velox_id` (`VLX-XXXX-XXXX`), `generate_friend_secret`, `FriendAccess` (`Unattended`/`AskApproval`/`ViewOnly`), `FriendEntry`, `FriendsStore` (JSON atomico zero-dep, `find_by_secret` constant-time), `encode_friend_code`/`decode_friend_code` (`velox://friend?...`), `ordered_connect_candidates` (LAN → Pubblico → Tailscale)
│   │       ├── packetizer.rs                   # packetize_frame, packetize_frame_with_mtu, AssembledFrame, FrameReassembler (sparse HashMap anti-DoS, cap globale 16MiB, namespace (MediaKind, frame_id), replay guard)
│   │       ├── security.rs                     # HostIdentity (ECDSA P-256, load_or_generate atomico + 0o600), PinnedCertVerifier (TLS 1.3, subtle::ConstantTimeEq), BBR, `initial_rtt(20ms)`, `QUIC_DATAGRAM_BUFFER_BYTES(128 KiB)`, `send_window(2 MiB)`, `stream_receive_window(2 MiB)`, `receive_window(4 MiB)`, `QUIC_MAX_MTU(1250)`, pairing code/URI
│   │       ├── abr.rs                          # QualityProfile(Auto 1080p60 12M [4–30M] | CellularLow 720p30 3M [1–6M] | Balanced 1080p60 15M [6–25M] | LanUltra 1440p60 25M [14–50M]), AbrController (Queuing-Delay con finestra scorrevole BBR 20 tick + isteresi 2 tick + reset su `set_profile`)
│   │       ├── audio.rs                        # OpusAudioEncoder, OpusAudioDecoder (pure-Rust `mousiki` 48kHz stereo LowDelay), clipboard_hash (FNV-1a)
│   │       ├── stats.rs                        # SessionStats
│   │       └── transport.rs                    # `VeloxMuxUdpSocket` (QUIC + Signaling + UDP punch 47984), `QuicHostServer` (Hybrid MoQ Per-GOP Uni-Streams + FEC RS-GF256 Datagrams `0xFE` su frame ≤ 48 KiB, `Welcome` forza `H264` su Android, `set_auth_hook` + ViewOnly gating su input/clipboard/display/res/mute), `QuicClientSession` (`VideoReorderBuffer` + `InFlightStreamFrameGuard`, `send_client_capabilities`, `send_switch_display`, `send_request_resolution_mode`, `send_set_audio_mute`, `ClientEvent::{DisplayListUpdated, HostTelemetryUpdated}`, `conn.rtt()` BBR)
│   ├── core-ffi/                               # Crate `velox-core-ffi` (UniFFI 0.28, android_cleaner = true, 4 test)
│   │   ├── uniffi.toml                         # package com.velox.remote.ffi, android = true, android_cleaner = true
│   │   └── src/
│   │       ├── lib.rs                          # VeloxClientHandle (`connect`, `connect_via_signaling`, `send_ctrl_alt_del`, `switch_display`, `set_audio_mute`, `get_displays`, `get_active_display`, `get_host_telemetry`), `FfiDisplayInfo`, `FfiHostTelemetry`, VeloxPhoneHostHandle, `FfiFriendInfo`, `derive_velox_id`, `encode/decode_friend_code_ffi`, `discover_public_endpoint_stun_ffi`, `lookup_peer_signaling_ffi`
│   │       └── bin/uniffi_bindgen.rs           # Runner CLI (`--features cli`)
│   ├── signaling/                              # Crate `velox-signaling` (bin `velox-signaling`, 13 test)
│   │   └── src/
│   │       ├── lib.rs / main.rs                # CLI (`--bind`, `--help`, Ctrl+C) + test integrazione
│   │       ├── protocol.rs                     # SignalMessage (Register, Lookup, PeerFound, PunchNotify, CheckPresence, PresenceStatus), cap 1024B, max 32 peer
│   │       ├── server.rs                       # SignalingServer (subtle::ConstantTimeEq auth, rate-limit 30/s/IP, quota 8/IP, anti-reflection Lookup, CheckPresence con IP mascherato `0.0.0.0:0`)
│   │       └── client.rs                       # register_peer, lookup_peer, recv_punch_notify, send_udp_punch_burst, check_presence(_on_socket), punch_and_lookup_on_socket
│   ├── host-windows/                           # Crate `velox-host-windows` (lib + bin `Velox` GUI/Service & `velox-host` CLI, 74 test)
│   │   ├── build.rs / assets/{velox.rc,velox.ico} # Compila risorsa PE Windows (icona multi-res 16..256px + VS_VERSION_INFO 0.8.0.0) via `llvm-windres`
│   │   └── src/
│   │       ├── lib.rs                          # Core host runtime (`run_cli`, `run_gui_app`, `run_companion_dashboard`, `--service`/`--system-host`/`--install-service`, Zero-Copy VRAM dispatch `ZeroCopyDispatchOutcome::{Ok,RetryEncoder,ResetCapturer,DegradeToCpu}`, `settings.json` hot-reload 2s, CLI `fps_explicit`/`bitrate_explicit`, `start_minimized` startup honor, telemetria `HostTelemetry` 1 Hz, `DisplayResolutionGuard`, `SwitchDisplay`, `SetAudioMute`, NAT UPnP+STUN, signaling mux 47984, Friends `auth_hook`)
│   │       ├── display_mgr.rs                  # Multi-monitor Win32 (`enumerate_displays`, `resolve_dxgi_output`, `apply_display_mode` `CDS_FULLSCREEN` + RAII `DisplayResolutionGuard` rollback garantito su disconnect/drop)
│   │       ├── service.rs                      # Servizio Windows `VeloxService` (`StartServiceCtrlDispatcherW` Session 0 → `--system-host` Session 1 `SYSTEM`) + Self-Installer nativo zero-PowerShell (`run_install_service_cli`, `launch_install_service_elevated`, `MIGRATE_FILES`/`PUBLIC_READ_FILES` incluso `settings.json`, `apply_protected_handle_security` 2-passi, `SoftwareSASGeneration=3`, Firewall, `IShellLinkW`), `sync_thread_to_active_input_desktop`, `inject_ctrl_alt_del_sas`, `live_status.json` + `live_pin.secret`
│   │       ├── main.rs                         # Entrypoint CLI `velox-host.exe`
│   │       ├── bin/velox_app.rs                # Entrypoint Windows GUI/Service `Velox.exe` (`windows_subsystem = "windows"`)
│   │       ├── discovery.rs                    # Responder UDP `0.0.0.0:47986` (`VLXDISC1`, `<=1150B` JSON con `app_version`, `update_port`, `velox_id` opzionale)
│   │       ├── updater.rs                      # In-App Auto-Updater Windows (`0.8.0`, `DEFAULT_ANDROID_VERSION_CODE=10`) + Peer HTTP Server TCP `47987` (anti-reparse/symlink, anti-Slowloris, SHA-256 cached; client pull parallelo 2s Tailscale/loopback + GitHub fallback; `--apply-update` service-preserving su `C:\Program Files\Velox\Velox.exe`)
│   │       ├── probe.rs                        # DPI v2, LoadLibraryExW SYSTEM32|DATAFILE su nvEncodeAPI64.dll
│   │       ├── capture/dxgi.rs                 # DxgiCapturer (`DuplicateOutput1` con skip 1-frame warmup `FP16` → `B8G8R8A8_UNORM`, multi-monitor `new_for_display`, `E_ACCESSDENIED` UAC/Winlogon desktop sync, **Zero-Copy VRAM `capture_frame_d3d11_nv12` su ring pool 8-slot** + `CheckVideoProcessorFormatConversion` HDR10 + fallback CPU `sdr_white` + `hdr_lut` su FP16 persistente)
│   │       ├── encode/mf_hw.rs                 # MfHardwareEncoder (`new_with_d3d11` + `IMFDXGIDeviceManager` + `MFCreateDXGISurfaceBuffer` Zero-Copy VRAM `encode_d3d11_nv12`, + `encode_nv12`/`encode_bgra`, NVENC async MFT H.264 High / HEVC CBR, `QualityVsSpeed=50`, VBV `500 ms`)
│   │       ├── input/win32.rs                  # SendInput (`inject_input_on_display` multi-monitor `MOUSEEVENTF_VIRTUALDESK` + `MouseMoveRel` relativo, sync Secure Desktop `SYSTEM`, `SendCtrlAltDel` -> `SendSAS`, `release_all_modifiers`, batching UTF-16)
│   │       ├── audio/wasapi.rs                 # WASAPI Loopback + **Process Loopback Exclude** (Discord/Teams echo cancellation via `ActivateAudioInterfaceAsync`, COM `IAgileObject` manuale + `RawBlobPropVariant`, retry su PID transitori) -> 48kHz stereo resampler -> OpusAudioEncoder
│   │       ├── clipboard.rs                    # Win32 CF_UNICODETEXT RAII + ClipboardSyncTracker
│   │       ├── ui_d2d.rs                       # Renderer GPU Direct2D + DirectWrite (`Velox v0.8.0`, widescreen `860×550` DIPs, aurora glow, emblema Velox, status pill 1-click `InstallOrElevateService`, griglia card Parsec 2 colonne, **vista nativa `⚙ Impostazioni`** tab `Host` (7 righe) / `Client` (7 righe) + `Ripristina predefiniti`, pillole `Qualità`/`Codec`, modali Direct2D, hit-test `HitRegion`)
│   │       └── tray.rs                         # Controller Dashboard Direct2D (`Velox v0.8.0`, `load_effective_settings_for_startup`, `overlay_host_settings`/`overlay_client_settings`/`overlay_user_local_settings`, Companion Mode fallback `%APPDATA%\Velox\client_settings.json`, inoltro flag viewer `--vsync`/`--no-immersive`/`--no-overlay`/`--no-hud`/`--relative-mouse`/`--no-fec` mantenendo **windowed di default**, `InstallOrElevateService`, `friends.json` rollback `N1`, System Tray)
│   └── client-windows/                         # Crate `velox-client-windows` (lib `velox_client_windows` + bin `velox-client`, 42 test)
│       ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.8.0.0) via `llvm-windres`
│       └── src/
│           ├── lib.rs                          # Core viewer runtime (`run_cli`, `run_viewer_in_process`, **windowed di default**, parsing flag v0.8.0, `negotiate_client_resolution`, coda decode `8` + IDR reset, `active_d3d11_gen` TDR tracking, multi-path `LAN → P2P → Pubblico → Tailscale`)
│           ├── main.rs                         # Thin wrapper CLI `velox-client.exe`
│           ├── target.rs                       # TargetEndpoint, parse_target
│           ├── probe.rs                        # DXGI hardware GPU preferita + mfplat.dll probe + DPI v2
│           ├── decode/mf_hw.rs                 # MfVideoDecoder (`new_with_d3d11` + `IMFDXGIDeviceManager` Zero-Copy VRAM `DecodedFrame::D3d11Nv12 { device_generation }` + fallback CPU NV12, H.264/HEVC)
│           ├── render_d3d11.rs                 # Hardware Direct3D 11 `D3d11VideoRenderer` (`IDXGISwapChain1` + `ID3D11VideoProcessor` Zero-Copy input texture + CPU staging fallback, `set_vsync`, TDR recovery con incremento `generation`, `< 1ms/frame`)
│           ├── overlay_d2d.rs                  # **Overlay Menu Nativo Direct2D in-sessione** (finestra layered `WS_EX_LAYERED`, `28×28` DIP badge `V` + pannello 296 DIP: stats `Enc/Dec/Net/ZC/FEC`, Monitor switcher, Profilo qualità, Risoluzione, Audio Mute, Immersive/VSync/Relative Mouse, `Ctrl+Alt+Del`, Disconnetti)
│           ├── input_map.rs                    # `compute_letterbox_rect`, `should_intercept_system_key` (`Ctrl+Shift+M/D/R/I`, `Ctrl+Alt+End`, `Ctrl+Alt+1/2/3` con esclusione `AltGr`), `RemoteModifierTracker`, `HudTelemetry`, `format_hud_title_with_grab` (`Enc · Dec · Net ms · ZC · FEC`), traduzione PC->PC & PC->Android
│           ├── audio.rs                        # WASAPI Render + `audio_mute_flag` atomic + OpusAudioDecoder
│           ├── clipboard.rs                    # Win32 clipboard sync
│           └── window.rs                       # Win32 Viewer Window (**windowed di default**, `WM_INPUT` Raw Input Relative Mouse + `ClipCursor` + `sync_relative_mouse` → `sync_overlay`, filtro `current_d3d11_generation()` anti-TDR, `WM_DPICHANGED` + `NativeOverlay`, `WH_KEYBOARD_LL` lock-free, D3D11 Zero-Copy + fallback GDI)
└── client-android/                             # App Android nativa Dual-Mode (AGP 8.10.1, Kotlin 2.1.21, Compose BOM 2025.04.01, NDK 27.2.12479018, `v0.8.0` `versionCode = 10`)
    └── app/
        ├── build.gradle.kts / proguard-rules.pro
        └── src/main/
            ├── AndroidManifest.xml             # `REQUEST_INSTALL_PACKAGES`, `FileProvider` (`${applicationId}.fileprovider`), `usesCleartextTraffic` (ristretto a RFC1918/CGNAT in `AppUpdater`)
            ├── res/xml/file_paths.xml          # `<cache-path name="velox_updates" path="updates/" />`
            └── java/com/velox/remote/
                ├── MainActivity.kt             # ConnectScreen <-> StreamScreen, retainedSession su configChanges
                ├── ffi/velox_core_ffi.kt       # [generato] Binding UniFFI Kotlin v0.8.0 (`android_cleaner = true`, `FfiDisplayInfo`, `FfiHostTelemetry`)
                ├── bridge/
                │   ├── VeloxBridge.kt          # Diagnostics async/retryable, parsePairingUriSafe, self-test
                │   ├── ActiveClientSession.kt  # Sink holder atomico (`sinkLock`), `activeCodec: StateFlow<FfiCodec>`, polling IO 1 Hz `displays`/`activeDisplayIndex`/`hostTelemetry`, `switchDisplay()`, `toggleAudioMute()`, `connect` + `connectViaSignaling`, `sendCtrlAltDel()`, PTS unwrap, throttled IDR, off-UI teardown
                │   ├── ClipboardSync.kt        # ClipboardManager monitor sequenziato (`pendingRemoteSeq`) anti-loop
                │   └── VeloxPrefs.kt           # Persistenza privata (`MODE_PRIVATE`, `peersLock`, `friendsLock`) Chiave Personale, `preferredCodec` (`h264`/`hevc`), `showStatsHud`, `SavedFriend` (cap 64, toString oscurato), `signalingServer`, `clientPeerId`, `phoneHostCertSha256`, ultimo host, cache dispositivi Tailscale/LAN, Tailscale API Key e GitHub Token opzionale
                ├── update/
                │   └── AppUpdater.kt           # Auto-Updater in-app 1-tap: `UpdateCheckResult` (`Available`/`UpToDate`/`Error`), probe PC Tailscale/LAN TCP `47987` (timeout 2.5s/3.0s 4G/Tailscale, SHA-256 obbligatorio) + GitHub Releases fallback, verifica ZIP magic + SHA-256 + `packageName`/`versionCode`/certificati firma API 26–35 + `FileProvider` installer
                ├── video/HardwareDecoder.kt    # MediaCodec low-latency (`val codec: FfiCodec`, `decodeMs` EMA zero-alloc) + KEY_MAX_INPUT_SIZE + crop-* + recovery
                ├── audio/AudioPlayer.kt        # AudioTrack low-latency + `setMuted()` + ERROR_DEAD_OBJECT recovery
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
                    ├── ConnectScreen.kt        # Flagship UI v0.8.0 (Aurora glow, `VeloxBrandMark`, `MinimalHeader` `↻ Aggiorna`/`⬆ vX.Y.Z` sempre visibile, `UpdateNoticePill`, card dispositivi Parsec 1-tap `▶`, `QualityAndCodecPanel` 1440p + `H.264`/`HEVC` + toggle `Mostra Stats HUD`, `+ Amico`, `ShareCard` hero `Velox ID`)
                    ├── StreamScreen.kt         # TextureView frame-locked zoom/pan, `activeCodec` dynamic decoder re-init, **Parsec-style `StatsHudBadge`** (`Enc · Dec · Net ms · ZC · FEC`, toggleabile), `onSwitchDisplay`, `onToggleAudioMute`, `onSendCtrlAltDel`, IME insets, BackHandler, VirtualCursor
                    └── QuickKeyBar.kt          # Barra top con pill 1-tap `Tastiera`, **pill Multi-Monitor `M1/2`**, **toggle `Audio`/`Muto`**, barra dev collassabile con **`Win+X`** e **`Ctrl+Alt+Del`**, sticky Ctrl/Alt, `CompactImeInputBar` nativo (`RemoteImeEditText`), barra Android Host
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
