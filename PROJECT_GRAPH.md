# PROJECT_GRAPH.md — Velox (Native Bidirectional Low-Latency Remote Desktop)

> Mappa di navigazione del progetto (aggiornare a ogni aggiunta/spostamento di moduli, simboli pubblici o dipendenze).

## 0. Stato Progetto & Matrice Dispositivi
- **Stato attuale:** **TUTTE LE FASI 1–5 IMPLEMENTATE, VERIFICATE & AUDITATE (PASS)**
  - **Windows Desktop App & Host (`Velox.exe`, `~8.30 MB` single-exe GUI zero-console / `velox-host.exe` CLI):** App desktop nativa Win32 dark-mode minimalista all-in-one (`Velox v0.4.1`, `480×606` DIPs, zero WebView/Electron, zero dipendenze esterne, viewer D3D11 `--viewer` integrato + fallback automatico **in-process** su thread dedicato immune a OneDrive/reparse/file spostati, **auto-updater in-app 1-click** via peer Tailscale/LAN TCP `47987` parallelo 2s + WinHTTP GitHub Releases fallback con verifica SHA-256 e sostituzione atomica `.bak`/`.new` con rollback e preservazione argomenti CLI, handover versioni `(major,minor,patch)` via `WaitForSingleObject`, icona `V` custom), DXGI Desktop Duplication (`DuplicateOutput1` SDR BGRA8) + **GPU `ID3D11VideoProcessor` resize + BT.709 BGRA→NV12 (`~4.5 ms`)** con negoziazione risoluzione/FPS client (`1080p60` Auto / `720p30` 4G / `1440p60` Ultra) + `HighResTimerGuard` (`timeBeginPeriod(1)`) -> Media Foundation Hardware NVENC H.264/HEVC MFT (`encode_nv12` `~2.4 ms`, CBR + VBV 250ms + `QualityVsSpeed=0` + 5s GOP) -> **Media-over-QUIC Per-GOP Uni-Streams + BBR** (`128 KB` datagram buffer); WASAPI Loopback -> Pure-Rust Opus datagrams; Win32 `SendInput` (UIPI-aware, scancode hardware Enter/Tab/Backspace + batching UTF-16 surrogate-safe); Win32 Clipboard sync.
  - **Windows Client (`velox-client.exe` & embedded `Velox.exe --viewer`):** Viewer nativo Win32 zero-WebView con **renderer hardware Direct3D 11 (`IDXGISwapChain1` `FLIP_DISCARD`, `Present(0,0)` + `ID3D11VideoProcessor` diretto da NV12 `< 1 ms`, recovery TDR automatico e fallback GDI `COLORONCOLOR`)** + Media Foundation H.264/HEVC Decoder raw NV12 + WASAPI Render Opus + Clipboard sync + Input translator automatico **PC -> PC** e **PC -> Android** (`Touch`, `AndroidAction`, `TextInput`).
  - **P2P Signaling Server (`velox-signaling.exe`, `~2.21 MB`):** Server STUN/Signaling UDP self-hosted con autenticazione `auth_token` (`subtle::ConstantTimeEq`), rate-limit + quota per IP, lookup autenticato anti-reflection e UDP hole-punching (`PunchNotify`).
  - **Android Dual-Mode App (`app-debug.apk` `14.26 MB` / `app-release-unsigned.apk` `~5.3 MB` R8 Full Mode, `v0.4.0` `versionCode = 5`, `0` errori `lintDebug`, `0` warning Kotlin):**
    - **Viewer (`Connect` -> `StreamScreen`):** `TextureView` frame-locked con `Modifier.graphicsLayer` Pinch-to-Zoom 1x–5x & Pan, `HardwareDecoder` (`MediaCodec` low-latency + latest-frame output drain + `crop-*` fix + auto-recovery), `AudioPlayer` (`AudioTrack` low-latency + `ERROR_DEAD_OBJECT` recovery), `TouchController` (Trackpad 1/2/3 dita vs Direct Touch), `QuickKeyBar` developer con pill 1-tap **`Tastiera`** sempre visibile + `CompactImeInputBar` basato su `RemoteImeEditText` / `RemoteInputConnection` nativo (autocorrezione Gboard, accenti italiani, emoji `BreakIterator`, tastiere Bluetooth/USB, `WindowInsetsController` API 30+), `AppUpdater` in-app 1-tap (peer PC Tailscale/LAN TCP `47987` + GitHub Releases fallback, SHA-256 + verifica firma certificato APK + `FileProvider`), `ClipboardSync`, Pairing PIN/URI (`velox://pair?...`), Quality Profiles (`Auto` 1080p60 / `4G` 720p30 / `Balanced` 1080p60 / `Ultra` 1440p60) su **MoQ QUIC + BBR**.
    - **Phone Host (`Share Phone`):** `MediaProjection` + `ScreenEncoder` (`MediaCodec` H.264 HW surface encoder, 4 Mbps CBR + `KEY_LATENCY=1` API 30+ + `KEY_I_FRAME_INTERVAL=5`, SPS/PPS prepending, ABR/IDR) -> `VeloxPhoneHostHandle` QUIC + `VeloxAccessibilityService` (`maximumWindowMetrics` / `Display.getRealMetrics`, `dispatchGesture`, global actions) senza root.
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
│   └── install-host-elevated.ps1               # Setup 1-click Task Scheduler elevato su Velox.exe (repo o cartella standalone) + Firewall UDP 47984 + Discovery UDP 47986 + Updater TCP 47987 (LAN Private/Domain + Tailscale 100.64.0.0/10) + shortcut Desktop + -Uninstall
├── crates/
│   ├── core/                                   # Crate `velox-core` (25 unit/integration test)
│   │   └── src/
│   │       ├── lib.rs                          # CORE_VERSION, PROTOCOL_VERSION(1), VIDEO_HEADER_LEN(16), MAX_DATAGRAM_PAYLOAD(1120), MAX_FRAME_BYTES(8MiB), MAX_FRAGMENTS(7490), DEFAULT_PORT(47984)
│   │       ├── protocol.rs                     # VideoPacketHeader(16B BE), ControlMessage(Hello+pairing_code/Welcome/RequestKeyframe/BitrateHint/Ping/Pong/Disconnect), InputEvent(Mouse/Key/Touch/AndroidAction/TextInput), ClipboardPayload, PairingPayload, .validate(), encode_message/decode_message (cap 128 KiB)
│   │       ├── packetizer.rs                   # packetize_frame, packetize_frame_with_mtu, AssembledFrame, FrameReassembler (sparse HashMap anti-DoS, cap globale 16MiB, namespace (MediaKind, frame_id), replay guard)
│   │       ├── security.rs                     # HostIdentity (ECDSA P-256, load_or_generate atomico + 0o600), PinnedCertVerifier (TLS 1.3, subtle::ConstantTimeEq), BBR congestion control, `initial_rtt(20ms)`, `QUIC_DATAGRAM_BUFFER_BYTES(128 KiB)`, `send_window(512 KiB)`, `QUIC_MAX_MTU(1250 Tailscale/4G-safe)`, generate_pairing_code, encode_pairing_uri/decode_pairing_uri
│   │       ├── abr.rs                          # QualityProfile(Auto 1080p60 8Mbps | CellularLow 720p30 2.5Mbps | Balanced 1080p60 10Mbps | LanUltra 1440p60 20Mbps), AbrController (AIMD)
│   │       ├── audio.rs                        # OpusAudioEncoder, OpusAudioDecoder (pure-Rust `mousiki` 48kHz stereo LowDelay), clipboard_hash (FNV-1a)
│   │       ├── stats.rs                        # SessionStats
│   │       └── transport.rs                    # QuicHostServer (Media-over-QUIC per-GOP uni-streams `STREAM_TAG_VIDEO=0x04` con `set_priority` + drop P-frame orfani + coalescing header + timeout 150ms reset, Audio su QUIC datagram, Drop, shutdown_nonblocking, Semaphore(8), PairingRateLimiter, persistent_access_key), QuicClientSession (Task 8 MoQ uni-stream reader con `delivery_gate` anti-reorder + `active_gop_id` CAS cutover, initial profile `BitrateHint`, live `conn.rtt()`, 8-task watch shutdown)
│   ├── core-ffi/                               # Crate `velox-core-ffi` (UniFFI 0.28, android_cleaner = true)
│   │   ├── uniffi.toml                         # package com.velox.remote.ffi, android = true, android_cleaner = true
│   │   └── src/
│   │       ├── lib.rs                          # VeloxClientHandle, VeloxPhoneHostHandle (bounded video/clipboard channels, dedicated OS callback threads, set_access_key live, non-blocking stop, Drop), ClientSessionCallback, PhoneHostCallback, parse_pairing_uri, run_packetizer_self_test
│   │       └── bin/uniffi_bindgen.rs           # Runner CLI (`--features cli`)
│   ├── signaling/                              # Crate `velox-signaling` (bin `velox-signaling`, 12 test)
│   │   └── src/
│   │       ├── lib.rs / main.rs                # CLI (`--bind`, `--help`, Ctrl+C) + test integrazione
│   │       ├── protocol.rs                     # SignalMessage (Register+auth_token, Lookup+requester_token, PeerFound, PunchNotify), cap 1024B
│   │       ├── server.rs                       # SignalingServer (subtle::ConstantTimeEq auth, rate-limit 30/s/IP, quota 8/IP, anti-reflection Lookup)
│   │       └── client.rs                       # register_peer, lookup_peer, recv_punch_notify, send_udp_punch_burst
│   ├── host-windows/                           # Crate `velox-host-windows` (lib + bin `Velox` GUI & `velox-host` CLI, 39 test)
│   │   ├── build.rs / assets/{velox.rc,velox.ico} # Compila risorsa PE Windows (icona multi-res 16..256px + VS_VERSION_INFO 0.4.1.0) via `llvm-windres`
│   │   └── src/
│   │       ├── lib.rs                          # Core host runtime (`run_cli`, `run_gui_app`, dispatch `--apply-update`/`--cleanup-staged`/`--viewer`, `start_update_server`, `HighResTimerGuard` `timeBeginPeriod(1)`, negoziazione dinamica risoluzione/FPS/bitrate, zero-sleep su DXGI Timeout, steady synthetic NVENC PTS, `SetThreadExecutionState` keep-awake, persistent `access.key`)
│   │       ├── main.rs                         # Entrypoint CLI `velox-host.exe`
│   │       ├── bin/velox_app.rs                # Entrypoint Windows GUI `Velox.exe` (`windows_subsystem = "windows"`, single-exe host + embedded D3D11 viewer, version-aware single-instance handover)
│   │       ├── discovery.rs                    # Responder UDP `0.0.0.0:47986` (`VLXDISC1`, `<=1150B` JSON zero-dipendenze con `app_version` + `update_port`, refresh dinamico IP+Tailscale ogni 10s, rate-limit per-IP, payload separato Tailscale/loopback con `peers[]` vs LAN senza inventario Tailnet)
│   │       ├── updater.rs                      # In-App Auto-Updater Windows + Peer HTTP Server TCP `47987` (`/velox-update/{manifest.json,Velox.exe,Velox-Android.apk}`, `is_readable_file` anti-OneDrive/reparse, anti-Slowloris, filtro IP privati, SHA-256 cached; client pull parallelo 2s Tailscale/loopback + WinHTTP TLS GitHub Releases fallback con stripping Authorization su redirect; `--apply-update` atomico `.bak`/`.new` con rollback, validazione `Velox-staged.exe` + preservazione argomenti CLI)
│   │       ├── probe.rs                        # DPI v2, LoadLibraryExW SYSTEM32|DATAFILE su nvEncodeAPI64.dll
│   │       ├── capture/dxgi.rs                 # DxgiCapturer (`IDXGIOutput5::DuplicateOutput1` locked `B8G8R8A8_UNORM` + `GpuNv12Pipeline` `ID3D11VideoProcessor` resize+BT.709 BGRA→NV12 su GPU `~4.5ms` + `compute_target_stream_dims` + fallback CPU bilineare/HDR LUT)
│   │       ├── encode/mf_hw.rs                 # MfHardwareEncoder (`encode_nv12` direct fast-path + `encode_bgra`, NVENC async MFT CBR + VBV 250ms + `QualityVsSpeed=0` + 5s GOP + VUI BT.709 limited-range + sync fallback, dynamic bitrate+VBV ABR/IDR)
│   │       ├── input/win32.rs                  # SendInput (primario senza VIRTUALDESK, scancode hardware Enter/Tab/Backspace in `TextInput`, `split_send_input_batches` UTF-16 surrogate-pair-safe, touch->mouse), is_current_process_elevated & WARN UIPI finestre Admin
│   │       ├── audio/wasapi.rs                 # WASAPI Loopback -> 48kHz stereo resampler -> OpusAudioEncoder
│   │       ├── clipboard.rs                    # Win32 CF_UNICODETEXT RAII + ClipboardSyncTracker (hash su contenuto, commit solo su successo)
│   │       └── tray.rs                         # Native Dark Win32 Dashboard minimalista (`Velox v0.4.1`, `VeloxHostDashboardClass`, 480×606 DIPs, bottone header `Aggiorna` / `⬆ vX.Y.Z` con check startup silenzioso + IP target nei candidati, handover patch `(major,minor,patch)` via `WaitForSingleObject`, dropdown `Auto (1080p)`/`4G (720p)`/`Ultra (1440p)`, viewer integrato via `current_exe() --viewer` con fallback automatico `launch_viewer_in_process`) + System Tray
│   └── client-windows/                         # Crate `velox-client-windows` (lib `velox_client_windows` + bin `velox-client`, 32 test)
│       ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.4.1.0) via `llvm-windres`
│       └── src/
│           ├── lib.rs                          # Core viewer runtime (`run_cli`, `run_cli_from_args`, `run_viewer_in_process`, `negotiate_client_resolution`, coda decode cap 8) incorporato in `Velox.exe`
│           ├── main.rs                         # Thin wrapper CLI `velox-client.exe` -> `velox_client_windows::run_cli()`
│           ├── target.rs                       # TargetEndpoint, parse_target (IPv4/hostname/IPv6+%zone, filtro non-routable/IPv4-mapped)
│           ├── probe.rs                        # DXGI hardware GPU preferita + mfplat.dll probe + DPI v2
│           ├── decode/mf_hw.rs                 # MfVideoDecoder (H.264/HEVC -> raw NV12 `DecodedFrame` con crop aperture, `to_bgra()` lazy solo per fallback GDI)
│           ├── render_d3d11.rs                 # Hardware Direct3D 11 `D3d11VideoRenderer` (`IDXGISwapChain1` `FLIP_DISCARD`, `Present(0,0)`, upload NV12 staging->default, `ID3D11VideoProcessor` BT.709->sRGB + letterbox `#0B111E`, `< 1ms/frame`)
│           ├── input_map.rs                    # compute_letterbox_rect (PC + Android portrait), traduzione input PC->PC & PC->Android
│           ├── audio.rs                        # WASAPI Render + OpusAudioDecoder + RenderBufferGuard + device-invalidation reconnect
│           ├── clipboard.rs                    # Win32 clipboard sync (`spawn_blocking`)
│           └── window.rs                       # Win32 Viewer Window (`VeloxNativeViewerWindowClass_{seq}` unica per istanza, `RefCell<WindowState>` re-entrancy-safe, `d3d11_in_use` guard, presentazione D3D11 diretta su `WM_APP_NEW_FRAME`, recovery TDR con backoff 1s, fallback GDI `COLORONCOLOR`, F11, HUD title)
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
                │   ├── ActiveClientSession.kt  # Sink holder atomico (`sinkLock`), PTS unwrap, throttled IDR, off-UI teardown
                │   ├── ClipboardSync.kt        # ClipboardManager monitor sequenziato (`pendingRemoteSeq`) anti-loop
                │   └── VeloxPrefs.kt           # Persistenza privata (`MODE_PRIVATE`, `peersLock`) Chiave Personale, ultimo host, cache dispositivi Tailscale/LAN (`DiscoveredPeer`), Tailscale API Key e GitHub Token opzionale
                ├── update/
                │   └── AppUpdater.kt           # Auto-Updater in-app 1-tap: `UpdateCheckResult` (`Available`/`UpToDate`/`Error`), probe PC Tailscale/LAN TCP `47987` (SHA-256 obbligatorio) + GitHub Releases fallback (stripping Auth su redirect), verifica ZIP magic + SHA-256 + `packageName`/`versionCode`/certificati firma API 26–35 + `FileProvider` installer
                ├── video/HardwareDecoder.kt    # MediaCodec low-latency + KEY_MAX_INPUT_SIZE + crop-* + recovery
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
                    ├── theme/VeloxTheme.kt     # Dark theme WCAG AA (>= 5.9:1)
                    ├── ConnectScreen.kt        # UI minimalista a 2 tab (`Connetti`: banner in-app `UpdateBannerCard` 1-tap, selettore live **Dispositivi Tailscale / LAN** con `↻ Aggiorna`, IP/URI + Chiave/PIN + auto-reset TLS pin + `Opzioni avanzate` con controllo aggiornamenti manuale, GitHub Token e Tailscale API Key; `Condividi`: Share Phone, Controllo Touch e Chiave Personale)
                    ├── StreamScreen.kt         # TextureView frame-locked zoom/pan, IME + safeDrawing insets, BackHandler chiude tastiera, decoder auto-recovery, VirtualCursor, StatsHUD
                    └── QuickKeyBar.kt          # Barra top con pill 1-tap `Tastiera` sempre visibile, barra dev collassabile, sticky Ctrl/Alt, `CompactImeInputBar` nativo (`RemoteImeEditText` + `RemoteInputConnection` + `BreakIterator` grapheme + `WindowInsetsController`), barra Android Host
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
