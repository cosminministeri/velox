# PROJECT_GRAPH.md — Velox (Native Bidirectional Low-Latency Remote Desktop)

> Mappa di navigazione del progetto (aggiornare a ogni aggiunta/spostamento di moduli, simboli pubblici o dipendenze).

## 0. Stato Progetto & Matrice Dispositivi
- **Stato attuale:** **TUTTE LE FASI 1–5 IMPLEMENTATE, VERIFICATE & AUDITATE (PASS)**
  - **Windows Desktop App & Service (`Velox.exe`, `~9.37 MB` single-exe GUI + `VeloxService` `SYSTEM` / `velox-host.exe` CLI):** App desktop nativa Win32 dark-mode all-in-one (`Velox v0.5.0`, `480×680` DIPs, zero WebView/Electron, zero dipendenze esterne):
    - **Servizio Windows `NT AUTHORITY\SYSTEM` (`VeloxService` in `C:\Program Files\Velox`):** supervisore Session 0 → `--system-host` in Session 1 con switch dinamico `OpenInputDesktop`/`SetThreadDesktop` (`Default` ↔ `Winlogon` UAC Secure Desktop & Lock Screen), `SendSAS` (`Ctrl+Alt+Del`), Companion Dashboard (`● SYSTEM+UAC`) con `C:\ProgramData\Velox` blindato (`host_key.der`/`access.key`/`friends.json`/`live_pin.secret`/`updates\` solo SYSTEM+Admins) e blocco connessioni loopback QUIC anti-LPE.
    - **Lista Amici stile Parsec & P2P Zero-Tailscale:** `Velox ID` permanente (`VLX-XXXX-XXXX`), `friends.json` con permessi (`Libero` / `Chiedi conferma` con popup `WTSSendMessageW`/`MessageBoxTimeoutW` 25s / `Solo vista` con blocco input + clipboard), NAT traversal **STUN RFC 5389 + UPnP IGD** automatico + **Signaling P2P (`velox-signaling`)** con UDP hole-punching sullo stesso socket `47984` (`VeloxMuxUdpSocket`) + Tailscale fallback opzionale.
    - **Media & Auto-Updater:** DXGI `DuplicateOutput1` + GPU `ID3D11VideoProcessor` resize+BT.709 NV12 (`~4.5 ms`) -> NVENC (`~2.4 ms`) -> MoQ Per-GOP Uni-Streams + BBR; WASAPI Loopback -> Opus; Win32 `SendInput` (scancode hardware + batching UTF-16 surrogate-safe + `release_all_modifiers` su disconnessione); auto-updater in-app 1-click (`TCP 47987` anti-reparse + WinHTTP GitHub fallback + stop/swap/start `VeloxService` con UAC e rollback); viewer D3D11 `--viewer` + fallback in-process.
  - **Windows Client (`velox-client.exe` & embedded `Velox.exe --viewer`):** Viewer nativo Win32 zero-WebView con renderer hardware Direct3D 11 (`< 1 ms`), hook tastiera lock-free **`WH_KEYBOARD_LL`** (inoltra `Win`, `Alt+Tab`, `Win+X`, `Ctrl+Shift+Esc`, `Alt+F4` + `Ctrl+Alt+End` → `SendCtrlAltDel`, `Ctrl+Alt+Shift+Q` chiude, `Ctrl+Alt+Shift+G` toggle grab, `RemoteModifierTracker` anti-tasti incastrati), connessione multi-endpoint ordinata (`LAN` → `Signaling P2P` hole-punch stesso socket → `Pubblico UPnP` → `Tailscale`).
  - **P2P Signaling Server (`velox-signaling.exe`, `~2.2 MB`):** Server STUN/Signaling UDP self-hosted con `Register` (`auth_token` `subtle::ConstantTimeEq`), `Lookup`, `PunchNotify` e `CheckPresence` autenticato con redazione IP (`0.0.0.0:0`), rate-limit + quota per IP.
  - **Android Dual-Mode App (`app-debug.apk` `18.7 MB` / `app-release-unsigned.apk` R8, `v0.5.0` `versionCode = 6`, `0` errori `lintDebug`, `0` warning Kotlin):**
    - **Viewer (`Connect` -> `StreamScreen`):** `TextureView` frame-locked Zoom 1x–5x & Pan, `HardwareDecoder` + `AudioPlayer`, `TouchController`, `QuickKeyBar` con pill 1-tap `Tastiera` (`RemoteImeEditText`/`BreakIterator`) + tasti Admin **`Win+X`** e **`Ctrl+Alt+Del`** (`SendSAS`), **Amici e Miei PC** (`+ Amico` codice `velox://friend?...`, connessione multi-endpoint `LAN → connectViaSignaling P2P stesso socket → Pubblico → Tailscale`), `AppUpdater` in-app 1-tap, `ClipboardSync`.
    - **Phone Host (`Share Phone`):** `MediaProjection` + `ScreenEncoder` H.264 HW -> QUIC + `VeloxAccessibilityService` rootless + `Velox ID` permanente e `Copia Invito Amico`.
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
│   ├── core/                                   # Crate `velox-core` (40 unit/integration test)
│   │   └── src/
│   │       ├── lib.rs                          # CORE_VERSION, PROTOCOL_VERSION(1), VIDEO_HEADER_LEN(16), MAX_DATAGRAM_PAYLOAD(1120), MAX_FRAME_BYTES(8MiB), MAX_FRAGMENTS(7490), DEFAULT_PORT(47984), export `friends` & `nat`
│   │       ├── protocol.rs                     # VideoPacketHeader(16B BE), ControlMessage(Hello/Welcome/RequestKeyframe/BitrateHint/Ping/Pong/Disconnect), InputEvent(Mouse/Key/Touch/AndroidAction/TextInput/SystemCommand::SendCtrlAltDel), ClipboardPayload, PairingPayload, .validate(), encode/decode
│   │       ├── nat.rs                          # RFC 5389 STUN (`discover_public_endpoint_stun`, `discover_public_endpoint_on_socket`) + UPnP IGD SSDP/SOAP (`try_upnp_map_udp_port`, `try_upnp_unmap_udp_port`, anti-SSRF RFC1918 + check `src.ip() == location.ip`)
│   │       ├── friends.rs                      # Lista Amici Parsec-style: `derive_velox_id` (`VLX-XXXX-XXXX`), `generate_friend_secret`, `FriendAccess` (`Unattended`/`AskApproval`/`ViewOnly`), `FriendEntry`, `FriendsStore` (JSON atomico zero-dep, `find_by_secret` constant-time), `encode_friend_code`/`decode_friend_code` (`velox://friend?...`), `ordered_connect_candidates` (LAN → Pubblico → Tailscale)
│   │       ├── packetizer.rs                   # packetize_frame, packetize_frame_with_mtu, AssembledFrame, FrameReassembler (sparse HashMap anti-DoS, cap globale 16MiB, namespace (MediaKind, frame_id), replay guard)
│   │       ├── security.rs                     # HostIdentity (ECDSA P-256, load_or_generate atomico + 0o600), PinnedCertVerifier (TLS 1.3, subtle::ConstantTimeEq), BBR, `initial_rtt(20ms)`, `QUIC_DATAGRAM_BUFFER_BYTES(128 KiB)`, `send_window(512 KiB)`, `QUIC_MAX_MTU(1250)`, pairing code/URI
│   │       ├── abr.rs                          # QualityProfile(Auto 1080p60 8Mbps | CellularLow 720p30 2.5Mbps | Balanced 1080p60 10Mbps | LanUltra 1440p60 20Mbps), AbrController (AIMD)
│   │       ├── audio.rs                        # OpusAudioEncoder, OpusAudioDecoder (pure-Rust `mousiki` 48kHz stereo LowDelay), clipboard_hash (FNV-1a)
│   │       ├── stats.rs                        # SessionStats
│   │       └── transport.rs                    # `VeloxMuxUdpSocket` (QUIC + Signaling + UDP punch sulla stessa porta 47984 con `raw_send_socket`), `QuicHostServer` (MoQ Per-GOP uni-streams, `set_auth_hook` + `HostAuthDecision` + blocco input & clipboard su `AllowViewOnly`, `set_reject_loopback_clients`, `bind_with_socket`, `set_signaling_peer`/`send_raw_udp`/`take_signaling_rx`), `QuicClientSession` (`connect_with_socket`, `connect_with_options` con `open_timeout` separato da `APPROVAL_WAIT_TIMEOUT` 35s)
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
│   ├── host-windows/                           # Crate `velox-host-windows` (lib + bin `Velox` GUI/Service & `velox-host` CLI, 56 test)
│   │   ├── build.rs / assets/{velox.rc,velox.ico} # Compila risorsa PE Windows (icona multi-res 16..256px + VS_VERSION_INFO 0.5.0.0) via `llvm-windres`
│   │   └── src/
│   │       ├── lib.rs                          # Core host runtime (`run_cli`, `run_gui_app`, `--service`/`--system-host`, Companion Dashboard read-only su `host_cert.der` senza split-brain, NAT UPnP+STUN, signaling task su `QuicHostServer` mux 47984, Friends `auth_hook` + popup `WTSSendMessageW`/`MessageBoxTimeoutW`, `release_all_modifiers` su disconnect, `set_reject_loopback_clients` in SYSTEM)
│   │       ├── service.rs                      # Servizio Windows `VeloxService` (`StartServiceCtrlDispatcherW` Session 0 → `--system-host` Session 1 `SYSTEM`), `sync_thread_to_active_input_desktop` (TLS `OWNED_THREAD_DESKTOP` `Default` ↔ `Winlogon` UAC/Lock), `inject_ctrl_alt_del_sas` (`sas.dll!SendSAS`), `restrict_file_to_system_and_admins`, `allow_authenticated_users_read`, `live_status.json` + `live_pin.secret`, SCM `is_velox_service_installed`/`stop_velox_service`/`start_velox_service`
│   │       ├── main.rs                         # Entrypoint CLI `velox-host.exe`
│   │       ├── bin/velox_app.rs                # Entrypoint Windows GUI/Service `Velox.exe` (`windows_subsystem = "windows"`)
│   │       ├── discovery.rs                    # Responder UDP `0.0.0.0:47986` (`VLXDISC1`, `<=1150B` JSON con `app_version`, `update_port`, `velox_id` opzionale)
│   │       ├── updater.rs                      # In-App Auto-Updater Windows + Peer HTTP Server TCP `47987` (anti-reparse/symlink anche su `File` aperto, anti-Slowloris, SHA-256 cached; client pull parallelo 2s Tailscale/loopback + WinHTTP GitHub fallback; `--apply-update` + `--service-restart` UAC `ShellExecuteW("runas")`, stop/swap/start `VeloxService` + attesa `VeloxSystemHostAlive`)
│   │       ├── probe.rs                        # DPI v2, LoadLibraryExW SYSTEM32|DATAFILE su nvEncodeAPI64.dll
│   │       ├── capture/dxgi.rs                 # DxgiCapturer (`DuplicateOutput1` + `E_ACCESSDENIED` UAC/Winlogon `sync_thread_to_active_input_desktop`, backoff 60ms anti-busy-spin, GPU `ID3D11VideoProcessor` resize+BT.709 NV12)
│   │       ├── encode/mf_hw.rs                 # MfHardwareEncoder (`encode_nv12` + `encode_bgra`, NVENC async MFT CBR + VBV 250ms)
│   │       ├── input/win32.rs                  # SendInput (sync Secure Desktop in `SYSTEM`, `SystemCommand::SendCtrlAltDel` -> `SendSAS`, `release_all_modifiers`, scancode hardware Enter/Tab/Backspace, batching UTF-16 surrogate-safe)
│   │       ├── audio/wasapi.rs                 # WASAPI Loopback -> 48kHz stereo resampler -> OpusAudioEncoder
│   │       ├── clipboard.rs                    # Win32 CF_UNICODETEXT RAII + ClipboardSyncTracker
│   │       └── tray.rs                         # Native Dark Win32 Dashboard (`Velox v0.5.0`, 480×680 DIPs, badge `● SYSTEM+UAC`/`● Admin`/`Non Admin`, `Velox ID` + `Invita Amico` + `Copia Link`, combo `AMICI & DISPOSITIVI` con presenza Signaling autenticata + `+ Amico`/`−`/`↻`, `friends.json` ACL SYSTEM+Admins, viewer `--viewer` + fallback in-process) + System Tray
│   └── client-windows/                         # Crate `velox-client-windows` (lib `velox_client_windows` + bin `velox-client`, 38 test)
│       ├── build.rs / assets/{velox.rc,velox.ico} # Risorsa PE Windows (icona multi-res + VS_VERSION_INFO 0.5.0.0) via `llvm-windres`
│       └── src/
│           ├── lib.rs                          # Core viewer runtime (`run_cli`, `run_cli_from_args`, `run_viewer_in_process`, `--endpoints`/`--signaling`/`--peer-id`, connessione multi-path LAN `open_timeout 2.5s` → Signaling P2P hole-punch → Pubblico → Tailscale)
│           ├── main.rs                         # Thin wrapper CLI `velox-client.exe`
│           ├── target.rs                       # TargetEndpoint, parse_target
│           ├── probe.rs                        # DXGI hardware GPU preferita + mfplat.dll probe + DPI v2
│           ├── decode/mf_hw.rs                 # MfVideoDecoder (H.264/HEVC -> raw NV12)
│           ├── render_d3d11.rs                 # Hardware Direct3D 11 `D3d11VideoRenderer` (`IDXGISwapChain1` + `ID3D11VideoProcessor`, `< 1ms/frame`)
│           ├── input_map.rs                    # `compute_letterbox_rect`, `should_intercept_system_key`, `RemoteModifierTracker` (8 modificatori), `format_hud_title_with_grab`, traduzione PC->PC & PC->Android
│           ├── audio.rs                        # WASAPI Render + OpusAudioDecoder
│           ├── clipboard.rs                    # Win32 clipboard sync
│           └── window.rs                       # Win32 Viewer Window (`VeloxNativeViewerWindowClass_{seq}`, `WH_KEYBOARD_LL` lock-free anti-loop per `Win`/`Alt+Tab`/`Ctrl+Shift+Esc`/`Alt+F4` + `Ctrl+Alt+End`→`SendCtrlAltDel` + `Ctrl+Alt+Shift+Q`/`G`, release 8 modificatori su focus loss/close/CAD, D3D11 diretto + fallback GDI)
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
                │   ├── ActiveClientSession.kt  # Sink holder atomico (`sinkLock`), `connect` + `connectViaSignaling` (stesso UDP socket), `sendCtrlAltDel()`, PTS unwrap, throttled IDR, off-UI teardown
                │   ├── ClipboardSync.kt        # ClipboardManager monitor sequenziato (`pendingRemoteSeq`) anti-loop
                │   └── VeloxPrefs.kt           # Persistenza privata (`MODE_PRIVATE`, `peersLock`, `friendsLock`) Chiave Personale, `SavedFriend` (cap 64, toString oscurato), `signalingServer`, `clientPeerId`, `phoneHostCertSha256`, ultimo host, cache dispositivi Tailscale/LAN, Tailscale API Key e GitHub Token opzionale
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
                    ├── ConnectScreen.kt        # UI minimalista a 2 tab (`Connetti`: banner in-app `UpdateBannerCard`, sezione **Amici e Miei PC** con `+ Amico` modal `velox://friend?...` e connessione multi-endpoint LAN → Signaling P2P → Pubblico → Tailscale, selettore live Dispositivi Tailscale/LAN, `Opzioni avanzate` con Server Signaling P2P + Aggiornamenti + Token; `Condividi`: `Velox ID` + `Copia Invito Amico`, Share Phone, Controllo Touch e Chiave Personale)
                    ├── StreamScreen.kt         # TextureView frame-locked zoom/pan, `onSendCtrlAltDel`, IME + safeDrawing insets, BackHandler chiude tastiera, decoder auto-recovery, VirtualCursor, StatsHUD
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
