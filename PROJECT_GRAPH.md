# PROJECT_GRAPH.md — Velox (Native Bidirectional Low-Latency Remote Desktop)

> Mappa di navigazione del progetto (aggiornare a ogni aggiunta/spostamento di moduli, simboli pubblici o dipendenze).

## 0. Stato Progetto & Matrice Dispositivi
- **Stato attuale:** **Fase 1 COMPLETATA & ESTESA A FULL-MATRIX BIDIREZIONALE** — Tutti e 4 i target nativi compilati e verificati:
  - `velox-host.exe` (`~1.59 MB`, Windows Host: RTX 3090 NVENC pronto)
  - `velox-client.exe` (`~1.65 MB`, Windows Viewer: DXGI `RTX 3090` + Media Foundation pronti)
  - `libvelox_core_ffi.so` (`~572 KB` unstripped su disco / `382 KB` stripped dentro APK `arm64-v8a`, `-P 26`)
  - `app-debug.apk` (`10.87 MB`) / `app-release-unsigned.apk` (`1.57 MB` R8 Full Mode, `0` lint issue — Android Dual-Mode Viewer + Phone-Host)
- **Matrice di controllo supportata (100% nativa, zero Electron/WebView):**
  - **Android -> Windows PC:** `client-android` (Connect) -> `host-windows`
  - **Windows PC -> Windows PC:** `client-windows` -> `host-windows`
  - **Windows PC -> Android Phone:** `client-windows` -> `client-android` (Share Phone: `MediaProjection` + `AccessibilityService` senza root)
  - **Android -> Android:** supportato dallo stesso protocollo simmetrico (`Connect` <-> `Share Phone`)
- **Ambiente configurato (zero-UAC user-space):**
  - GPU: NVIDIA RTX 3090 (24 GB, driver `621.47`), `nvEncodeAPI64.dll` (`nvenc_ready=true`), `mfplat.dll` (`media_foundation_ready=true`), monitor `2560x1440` (Per-Monitor DPI v2).
  - Rust: `rustc 1.100.1` (`stable-x86_64-pc-windows-gnullvm` + `aarch64-linux-android`), `cargo-ndk 4.1.2`.
  - C/C++: `llvm-mingw` (`clang 23.1.8`, `lld`, `llvm-dlltool`), `cmake 4.5.2` in `%LOCALAPPDATA%\Tools\`.
  - Android: `Temurin JDK 17.0.21`, `Gradle 8.11.1`, `Android SDK` (`android-35`/`36`, `adb 37.0.3`), `NDK 27.2.12479018`.

| Fase | Obiettivo | Stato |
|---|---|---|
| **Fase 1** | Toolchain, monorepo bidirezionale (`core`, `core-ffi`, `host-windows`, `client-windows`, `client-android` dual-mode) | `DONE` |
| **Fase 2** | MVP Streaming LAN: DXGI+NVENC / Android MediaProjection+MediaCodec -> QUIC Datagrams -> MediaCodec / Windows D3D11 | `NEXT` |
| **Fase 3** | Controlli & Input bidirezionali: Android Trackpad/Touch/Zoom -> Win32 `SendInput`; PC Mouse/Tastiera -> Win32 `SendInput` & Android `AccessibilityService` | `PENDING` |
| **Fase 4** | Audio WASAPI/Android -> Opus, Clipboard sync, TLS 1.3 cert-pinning + Pairing QR/PIN | `PENDING` |
| **Fase 5** | Rete remota 4G/5G: Adaptive Bitrate (ABR), profili risoluzione, Signaling/STUN P2P | `PENDING` |

---

## 1. Mappa File & Simboli Attuali

```text
Parsec ma Meglio/
├── .agent/rules/protocollo-rigido.md         # Regole operative Always-On
├── .gitignore                                # Ignora target/, build/, .gradle/, .kotlin/, .so/kt generati (traccia Cargo.lock)
├── PROJECT_GRAPH.md                          # Questa mappa
├── Cargo.toml                                # Workspace root: velox-core, velox-core-ffi, velox-host-windows, velox-client-windows
├── Cargo.lock                                # Dipendenze Rust bloccate
├── scripts/
│   └── build-android-ffi.ps1                 # Build arm64-v8a (-P 26) + uniffi-bindgen Kotlin
├── crates/
│   ├── core/                                 # Crate `velox-core`
│   │   ├── Cargo.toml                        # serde, postcard, thiserror
│   │   └── src/
│   │       ├── lib.rs                        # CORE_VERSION, PROTOCOL_VERSION(1), VIDEO_HEADER_LEN(16), MAX_DATAGRAM_PAYLOAD(1180), MAX_FRAME_BYTES(8MiB), MAX_FRAGMENTS(7109), DEFAULT_PORT(47984)
│   │       ├── protocol.rs                   # MediaKind, CodecId, PlatformKind(Windows|Android), DeviceCapabilities, VideoPacketHeader(16B BE), ControlMessage(Hello/Welcome con PlatformKind+Capabilities), MouseButton, TouchPhase, AndroidAction(Back/Home/Recents/Notifications/LockScreen), InputEvent(Mouse/Key/Touch/AndroidAction/TextInput), ClipboardPayload, PairingPayload, encode_message/decode_message
│   │       ├── packetizer.rs                 # packetize_frame, AssembledFrame, FrameReassembler (sparse HashMap anti-DoS, cap 16MiB, namespace (MediaKind, frame_id), replay guard)
│   │       └── stats.rs                      # SessionStats
│   ├── core-ffi/                             # Crate `velox-core-ffi` (cdylib + lib + bin uniffi-bindgen)
│   │   ├── Cargo.toml / uniffi.toml          # Kotlin package `com.velox.remote.ffi`, cdylib `velox_core_ffi`
│   │   └── src/
│   │       ├── lib.rs                        # ProbeReport, core_version, protocol_version, max_datagram_payload, default_port, run_packetizer_self_test
│   │       └── bin/uniffi_bindgen.rs         # Runner CLI UniFFI (`--features cli`)
│   ├── host-windows/                         # Crate `velox-host-windows` (bin `velox-host`)
│   │   ├── Cargo.toml                        # velox-core, thiserror, tracing, tracing-subscriber, windows 0.58
│   │   └── src/
│   │       ├── main.rs                       # CLI (`--check`, `--help`, `args_os`), tracing, out-of-order self-test
│   │       └── probe.rs                      # init_dpi_awareness (Per-Monitor v2), HostCapabilities, probe_capabilities (LoadLibraryExW SYSTEM32|DATAFILE su nvEncodeAPI64.dll)
│   └── client-windows/                       # Crate `velox-client-windows` (bin `velox-client`, PC->PC & PC->Android)
│       ├── Cargo.toml                        # velox-core, thiserror, tracing, tracing-subscriber, windows 0.58 (+ Win32_Graphics_Dxgi)
│       └── src/
│           ├── main.rs                       # CLI (`--check`, `--connect <host[:port]>`, `--help`, `args_os`), packetizer + protocol/Touch/AndroidAction self-test
│           ├── target.rs                     # TargetEndpoint, TargetParseError, parse_target (IPv4, hostname, IPv6 + %zone)
│           └── probe.rs                      # init_dpi_awareness, ClientCapabilities, probe_capabilities (DXGI adapter + LoadLibraryExW su mfplat.dll)
└── client-android/                           # App Android nativa Dual-Mode (AGP 8.10.1, Kotlin 2.1.21, Compose BOM 2025.04.01, NDK 27.2.12479018)
    ├── settings.gradle.kts / build.gradle.kts / gradle.properties / gradlew.bat
    └── app/
        ├── build.gradle.kts                  # com.velox.remote, minSdk 26, targetSdk 35, arm64-v8a, R8 minify/shrink, JNA 5.15.0@aar
        ├── proguard-rules.pro                # Regole R8 Full Mode per JNA + com.velox.remote.ffi.**
        └── src/main/
            ├── AndroidManifest.xml           # INTERNET, ACCESS_NETWORK_STATE, FOREGROUND_SERVICE(_MEDIA_PROJECTION), POST_NOTIFICATIONS, MainActivity, VeloxAccessibilityService, VeloxScreenHostService
            ├── res/                          # values/, drawable/, mipmap-anydpi-v26/, xml/velox_accessibility_service.xml
            ├── jniLibs/arm64-v8a/            # [generato] libvelox_core_ffi.so
            └── java/com/velox/remote/
                ├── MainActivity.kt           # enableEdgeToEdge + VeloxTheme + ConnectScreen
                ├── ffi/                      # [generato] velox_core_ffi.kt (UniFFI)
                ├── bridge/VeloxBridge.kt     # Wrapper async-safe su com.velox.remote.ffi (retryable)
                ├── host/
                │   ├── VeloxAccessibilityService.kt  # Controllo rootless PC->Android (WeakReference, StateFlow isConnected, dispatchNormalizedTap/Swipe, performSystemAction)
                │   ├── VeloxScreenHostService.kt     # Foreground Service Android 14/15 mediaProjection (rifiuta avvio senza token consenso)
                │   └── NetworkAddressProbe.kt        # Discovery IPv4 LAN locale (invocato off-UI-thread su Dispatchers.IO)
                └── ui/
                    ├── theme/VeloxTheme.kt   # Tema dark WCAG AA (>= 5.9:1)
                    └── ConnectScreen.kt      # Dual-mode tab `Connect` (Viewer PC/Android) + `Share Phone` (Phone Host LAN IP, Accessibility live status + Settings shortcut, MediaProjection readiness)
```

---

## 2. Grafo delle Dipendenze tra Moduli

```text
client-android (Viewer + Phone Host)      crates/client-windows (PC Viewer)
        │  UniFFI (.so)                          │
        ▼                                        │
   crates/core-ffi                               │
        │                                        │
        └──────────────► crates/core ◄───────────┘
                        (Protocollo 16B,         ▲
                         Packetizer anti-DoS,    │
                         Touch/Mouse/Key/Ctrl)   │
                                ▲                │
                                │                │
                     crates/host-windows (PC Host)
```

---

## 3. Contratti di Protocollo (Simmetrici Windows <-> Android)
- **Datagramma Media (Header 16B BE):** `type_flags` (`MediaKind` + `is_keyframe` + `is_end_of_frame`, bit `0xC0` riservati rigettati), `CodecId` (`H264|Hevc|Opus`), `frame_id: u32`, `frag_idx`/`frag_count` (`1..=7109`), `timestamp_us: u32`, `payload_len` (`1..=1180`).
- **Stream Affidabili (`postcard` strict, reject trailing bytes):**
  - `ControlMessage`: `Hello { client_platform, ... }`, `Welcome { host_platform, capabilities, ... }`, `RequestKeyframe`, `BitrateHint`, `Ping`/`Pong`, `Disconnect`.
  - `InputEvent`: `MouseMoveAbs`, `MouseMoveRel`, `MouseButton`, `MouseScroll`, `Key` (PC host) + `Touch { pointer_id, phase, x_norm, y_norm }`, `AndroidAction { Back|Home|Recents|Notifications|LockScreen }`, `TextInput` (Android host / IME).
  - `ClipboardPayload`, `PairingPayload`.

---

## 4. Comandi Verificati
- **Lint Rust:** `cargo clippy --workspace --all-targets -- -D warnings`
- **Test Rust:** `cargo test --workspace` (35 unit test)
- **Build & Smoke Test Windows (Host + Client):**
  `cargo build -p velox-host-windows -p velox-client-windows --release; .\target\release\velox-host.exe --check; .\target\release\velox-client.exe --check`
- **Build Core Android (`.so` ARM64 + UniFFI Kotlin):** `.\scripts\build-android-ffi.ps1`
- **Build APK Debug + Release (R8) + Lint:** `cd client-android; .\gradlew.bat assembleDebug assembleRelease lintDebug`
- **Installazione APK via ADB:** `& "$env:ANDROID_HOME\platform-tools\adb.exe" install -r client-android\app\build\outputs\apk\debug\app-debug.apk`
