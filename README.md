<div align="center">

<img src="docs/assets/hero-banner.png" alt="Velox — Native Ultra-Low-Latency Bidirectional Remote Desktop" width="100%" />

<br />

[![Release](https://img.shields.io/github/v/release/cosminministeri/velox?style=for-the-badge&color=22D3EE&labelColor=0F172A)](https://github.com/cosminministeri/velox/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-Native_Core_%26_Windows-F97316?style=for-the-badge&logo=rust&logoColor=white&labelColor=0F172A)](crates/core)
[![Kotlin](https://img.shields.io/badge/Kotlin-Jetpack_Compose_Android-7F52FF?style=for-the-badge&logo=kotlin&logoColor=white&labelColor=0F172A)](client-android)
[![Transport](https://img.shields.io/badge/Transport-Media--over--QUIC_%2B_BBR-34D399?style=for-the-badge&labelColor=0F172A)](#architettura-end-to-end)
[![GPU](https://img.shields.io/badge/GPU-DXGI_%2B_NVENC_%2B_D3D11-38BDF8?style=for-the-badge&labelColor=0F172A)](#benchmark-reali-misurati)
[![Zero Electron](https://img.shields.io/badge/Zero_Electron-Zero_WebView-10B981?style=for-the-badge&labelColor=0F172A)](#perché-velox)
[![License: MIT](https://img.shields.io/badge/License-MIT-94A3B8?style=for-the-badge&labelColor=0F172A)](Cargo.toml)

<br />

**Desktop remoto personale bidirezionale ad altissima velocità e bassissima latenza.**  
100% nativo in **Rust (Windows)** e **Kotlin + Jetpack Compose (Android)** — **zero Electron, zero WebView, zero account esterni, zero server cloud di terze parti.**

[Scarica l'ultima Release](#-download--quick-start) · [Interfaccia Reale](#-interfaccia-reale) · [Architettura](#-architettura-end-to-end) · [Benchmark](#-benchmark-reali-misurati) · [Controlli](#-controlli--scorciatoie) · [Compila da Sorgenti](#-compilazione-da-sorgenti)

</div>

---

## Perché Velox

Velox nasce per sostituire soluzioni pesanti o vincolate a cloud esterni con un programma personale leggerissimo, controllabile al 100%, ottimizzato sia per **PC ↔ PC** sia per usare il PC da smartphone (e controllare lo smartphone dal PC senza root).

| Caratteristica | **Velox v0.7.2** | Client tradizionali (Electron / Cloud) |
|---|---|---|
| **Runtime** | **100% nativo** (`Velox.exe` singolo ~9.5 MB GPU Direct2D+DirectWrite, zero DLL esterne) | 150–400 MB RAM + browser Chromium |
| **Account / Cloud** | **Zero account**, **Lista Amici stile Parsec** (`Velox ID`) su **LAN / STUN+UPnP / Signaling P2P** (+ Tailscale opzionale) | Account obbligatorio e relay proprietari |
| **Controllo Admin & UAC** | **1-Click Zero PowerShell (`Attiva Admin + UAC`)** → Servizio Windows `SYSTEM` (`VeloxService`): clicca finestre Admin, popup UAC, Lock Screen + `Ctrl+Alt+Del` (`SendSAS`) + hook `Win`/`Alt+Tab` | Spesso bloccato su UAC o richiede versioni a pagamento |
| **Aggiornamenti** | **Auto-Updater In-App 1-Tap (Windows + Android)**: pulsante **`↻ Aggiorna`** sempre visibile in cima su entrambi i sistemi, pull P2P Tailscale/LAN (`:47987`) + GitHub Releases, preserva sempre `SYSTEM+UAC` | Download manuali o updater Electron pesanti |
| **Trasporto Video** | **Media-over-QUIC Per-GOP Uni-Streams + BBR + ABR Queuing-Delay** (finestre QUIC `2–4 MiB`, zero spirale keyframe su WAN/4G) | TCP HoL-blocking o UDP raw vulnerabile al packet loss |
| **Pipeline Host PC** | **DXGI `DuplicateOutput1` + `ID3D11VideoProcessor` GPU NV12 + NVENC H.264 High / HEVC** (`3.8–4.4 ms` encode) | Cattura CPU / conversioni software pesanti |
| **Pipeline Client PC** | **Direct3D 11 `IDXGISwapChain1` (`FLIP_DISCARD`) + `ID3D11VideoProcessor`** (`< 1 ms`, **Ultra `2560×1440`** nativo) | GDI / WebGL / compositing browser |
| **Bidirezionalità** | **PC → PC**, **Android → PC** e **PC → Android** (rootless `MediaProjection` + `Accessibility`) | Spesso solo monodirezionale |
| **UX Smartphone** | Design Midnight Obsidian + Aurora, card dispositivi stile Parsec 1-tap `▶`, **Qualità + Codec H.264/HEVC**, Trackpad 1/2/3 dita, Touch diretto, **Pinch-to-Zoom 1x–5x**, pill 1-tap **Tastiera** Gboard + **`Win+X`** & **`Ctrl+Alt+Del`** | Cursore scomodo su schermi piccoli |
| **Accesso Unattended** | **Chiave Personale fissa** + Inviti Amico (`Libero` / `Chiedi conferma` / `Solo vista`) + PIN monouso + TLS 1.3 SHA-256 Pinning | Richiede login/approvazione continua |

---

## Interfaccia Reale

<div align="center">
<table>
  <tr>
    <td align="center" width="44%">
      <img src="docs/assets/windows-dashboard.png" alt="Velox — App Desktop Windows Nativa" width="380" />
      <br />
      <strong>Windows Desktop App (<code>Velox.exe</code>)</strong><br />
      <sub>GPU Direct2D + DirectWrite widescreen stile Parsec · 1-Click <code>Attiva Admin + UAC</code> · Griglia card dispositivi · Viewer D3D11 integrato</sub>
    </td>
    <td align="center" width="28%">
      <img src="docs/assets/android-connect.png" alt="Velox Android — Tab Connetti" width="235" />
      <br />
      <strong>Android — Connetti</strong><br />
      <sub>Pulsante <code>↻ Aggiorna</code> 1-tap in cima · Card dispositivi 1-tap <code>▶</code> · Qualità 1440p &amp; Codec H.264/HEVC</sub>
    </td>
    <td align="center" width="28%">
      <img src="docs/assets/android-share.png" alt="Velox Android — Tab Condividi" width="235" />
      <br />
      <strong>Android — Condividi</strong><br />
      <sub>Phone Host rootless · Hero <code>Velox ID</code> &amp; Invita Amico · Controllo Touch da PC · Chiave Personale</sub>
    </td>
  </tr>
</table>
</div>

---

## Architettura End-to-End

```mermaid
flowchart LR
    subgraph HOST["Host Windows / Android Phone Host"]
        CAP["DXGI DuplicateOutput1<br/>+ ID3D11VideoProcessor<br/>(Resize + BT.709 BGRA→NV12 GPU)"]
        ENC["Hardware NVENC MFT<br/>H.264 High / HEVC CBR<br/>VBV 500ms · QvS 50 · 0 B-frames"]
        AUD_IN["WASAPI Loopback<br/>→ Pure-Rust Opus 48kHz"]
        INP_IN["Win32 SendInput (UIPI-safe)<br/>/ Android AccessibilityService"]
        CAP --> ENC
    end

    subgraph QUIC["velox-core · QUIC / TLS 1.3 + BBR (UDP 47984)"]
        MOQ["Video: Per-GOP QUIC Uni-Streams<br/>(priorità crescente · reset su congestione)"]
        DG["Audio: QUIC Datagrams<br/>(1 pacchetto Opus · 128 KB cap)"]
        BI["Input & Clipboard: Bi-Streams<br/>(affidabili · anti-loop hash)"]
        SEC["ECDSA P-256 · Cert Pinning SHA-256<br/>Chiave Personale / PIN + Rate Limiter"]
    end

    subgraph CLIENT["Client Windows (Velox.exe --viewer) / Client Android"]
        DEC["MF H.264/HEVC → Raw NV12<br/>/ Android MediaCodec Low-Latency"]
        REN["D3D11 IDXGISwapChain1 (FLIP_DISCARD)<br/>+ ID3D11VideoProcessor (&lt; 1 ms)<br/>/ TextureView Zoom 1x–5x"]
        AUD_OUT["WASAPI Render / AudioTrack"]
        UI_IN["Mouse/Tastiera / Trackpad 1-2-3 dita<br/>+ QuickKeyBar Dev"]
        DEC --> REN
    end

    ENC --> MOQ --> DEC
    AUD_IN --> DG --> AUD_OUT
    UI_IN --> BI --> INP_IN
```

### Scelte tecniche chiave (Velox v0.7.2)
- **Self-Installer Nativo 1-Click Zero-PowerShell (`Velox.exe --install-service`):** un solo click sul badge **`Attiva Admin + UAC (1-click) →`** (con prompt UAC nativo di Windows) installa `Velox.exe` in `C:\Program Files\Velox\Velox.exe`, blinda Owner + ACL (`SYSTEM`/`Administrators`) su `Program Files\Velox` e `C:\ProgramData\Velox`, imposta `SoftwareSASGeneration = 3`, apre il Firewall (`UDP 47984/47986`, `TCP 47987`), registra/avvia **`VeloxService`** (`NT AUTHORITY\SYSTEM`) e crea `Desktop\Velox.lnk`. Ogni aggiornamento in-app successivo aggiorna atomicamente `C:\Program Files\Velox\Velox.exe` preservando sempre `● SYSTEM+UAC · Controllo totale`.
- **Auto-Updater In-App 1-Tap su Windows & Android (`v0.7.2`):** sia su Windows che su Android (pillola **`↻ Aggiorna`** / **`⬆ vX.Y.Z`** sempre visibile nell'header principale) l'app interroga in parallelo i PC Velox raggiungibili su Tailscale/LAN (`TCP 47987`, inclusi gli IP degli **Amici salvati**) e GitHub Releases, verifica **SHA-256 + firma certificato** e applica l'aggiornamento con 1 tap.
- **Interfaccia GPU Direct2D + DirectWrite (`Velox.exe`) & Flagship Compose Android:** dashboard widescreen `860×550` DIPs stile Parsec renderizzata via **Direct2D + DirectWrite ClearType** (zero Electron, zero WebView, zero dropdown bianchi Win32) con sidebar host (`Velox ID`, stato `● SYSTEM+UAC`, PIN 1-click), **griglia 2 colonne scrollabile di card dispositivi** con icone vettoriali PC/Android/Ospite e tasto diretto **`Avvia ▶`**, pillole segmentate `Qualità`/`Codec` e UI Android coordinata Midnight Obsidian + Aurora con 1-tap quick-connect.
- **ABR Queuing-Delay + Finestre QUIC WAN `2 MiB` + H.264 High / HEVC:** l'ABR usa la variazione di queuing delay (`rtt_ms - min_rtt_ms` su finestra scorrevole BBR 20 tick con isteresi 2 tick) invece di soglie RTT fisse, mantenendo 1440p60 / 1080p60 cristallini anche su link WAN/Tailscale da `70–100 ms`; finestre QUIC alzate a `2 MiB` (`4 MiB` conn), NVENC in **H.264 High Profile** (8×8 DCT) o **HEVC** selezionabile 1-tap con `QualityVsSpeed=50` e VBV `500 ms`.
- **Servizio Windows `SYSTEM` + Secure Desktop UAC + `WH_KEYBOARD_LL`:** `VeloxService` avvia `--system-host` nella sessione console attiva con switch dinamico `OpenInputDesktop`/`SetThreadDesktop` (`Default` ↔ `Winlogon` UAC & Lock Screen) e `sas.dll!SendSAS` per `Ctrl+Alt+Del`. Lato viewer Windows, un hook `WH_KEYBOARD_LL` lock-free inoltra `Win`, `Alt+Tab`, `Win+X`, `Ctrl+Shift+Esc` e `Alt+F4` al PC remoto.
- **Lista Amici stile Parsec & P2P senza Tailscale:** ogni dispositivo genera un `Velox ID` permanente (`VLX-XXXX-XXXX`) derivato dal certificato ECDSA P-256. Con **Invita Amico** (`velox://friend?...`) imposti permessi per amico (**Libero**, **Chiedi conferma** con popup nativo stile Parsec 25s, o **Solo vista** con blocco input e clipboard). La connessione sceglie automaticamente **LAN → Signaling P2P hole-punching (`VeloxMuxUdpSocket` sulla stessa porta `47984`) → Pubblico (STUN RFC 5389 + UPnP IGD) → Tailscale (fallback opzionale)**.
- **Media-over-QUIC Per-GOP Uni-Streams (`STREAM_TAG_VIDEO = 0x04`):** ogni GOP viaggia su uno stream QUIC unidirezionale dedicato con priorità crescente (`set_priority`) + BBR + GPU `ID3D11VideoProcessor` su host e client (`< 1 ms`).
- **Tastiera Smartphone Nativa (`RemoteImeEditText`):** pulsante `Tastiera` 1-tap con autocorrezione/swipe Gboard, `BreakIterator` grapheme per accenti italiani ed emoji, scancode hardware Win32 + tasti Admin **`Win+X`** e **`Ctrl+Alt+Del`**.

---

## Benchmark Reali Misurati

Misurazioni eseguite su hardware reale (**NVIDIA RTX 3090**, monitor primario **2560×1440 HDR**, Windows 11):

| Metrica | Risultato misurato | Note |
|---|---|---|
| **Cattura DXGI + GPU Resize (1440p→1080p) + GPU BT.709 NV12** | **`4.49 ms`** | `ID3D11VideoProcessor` su GPU (zero conversione CPU) |
| **Encoding Hardware NVENC H.264 High (1080p60 CBR)** | **`3.76–4.37 ms`** | Media Foundation Async MFT, High Profile 8×8 DCT, `QvS=50`, 0 B-frames, VBV `500 ms` |
| **Rendering Client Windows (NV12 → SwapChain)** | **`< 1 ms`** | `IDXGISwapChain1` (`FLIP_DISCARD`, `Present(0, 0)`) |
| **Dimensione `Velox.exe` (All-in-One Host + Service + Viewer + Updater)** | **`~9.5 MB`** | Singolo file portatile, 0 DLL esterne (solo Windows OS), zero PowerShell |
| **Dimensione APK Android Release (R8 Full Mode)** | **`~5.6 MB`** | ARM64-v8a nativo (`libvelox_core_ffi.so` via UniFFI), Debug firmato `~14.6 MB` |
| **Qualità & Verifica automatica** | **`161/161` test OK** | `0` warning `clippy -D warnings` · `0` errori `lintDebug` |

---

## Profili di Qualità & ABR Adattivo

Il client negozia automaticamente risoluzione, FPS, codec (`H.264`/`HEVC`) e bitrate iniziale nell'`Hello` / `BitrateHint` e regola il bitrate in tempo reale con **ABR Queuing-Delay (finestra scorrevole BBR 20 tick + isteresi 2 tick)**:

| Profilo | Risoluzione Target | FPS | Bitrate Iniziale | Range ABR | Caso d'uso consigliato |
|---|---|---|---|---|---|
| **`Auto (1080p)`** *(default)* | `1920 × 1080` | `60` | `12 Mbps` | `4 – 30 Mbps` | Uso quotidiano LAN / Wi-Fi / Tailscale |
| **`4G (720p)`** | `1280 × 720` | `30` | `3 Mbps` | `1 – 6 Mbps` | Rete mobile 4G/5G o banda ridotta |
| **`Bilanciata`** | `1920 × 1080` | `60` | `15 Mbps` | `6 – 25 Mbps` | Wi-Fi / WAN stabile ad alta nitidezza testo |
| **`Ultra (1440p)`** | `2560 × 1440` *(nativo)* | `60` | `25 Mbps` | `14 – 50 Mbps` | LAN Gigabit / WAN veloce, streaming 1:1 senza downscale |

---

## Download & Quick Start

Scarica i binari pronti all'uso dalla pagina **[Releases](https://github.com/cosminministeri/velox/releases/latest)**:

### 1. Windows — PC da controllare (Zero PowerShell · 1-Click Nativo!)
1. Scarica direttamente il singolo file **`Velox.exe`** (`~9.5 MB`, zero installazione, zero PowerShell) e aprilo con doppio click.
2. Clicca il badge **`Attiva Admin + UAC (1-click) →`** in alto a sinistra e premi **Sì** sul prompt UAC nativo di Windows:
   - `Velox.exe` installa e avvia automaticamente **`VeloxService`** (`NT AUTHORITY\SYSTEM`) in `C:\Program Files\Velox\Velox.exe`, abilita UAC / Lock Screen / `Ctrl+Alt+Del` (`SoftwareSASGeneration`), apre il Firewall (`UDP 47984/47986`, `TCP 47987`), crea il collegamento sul Desktop e si riapre subito in **`● SYSTEM+UAC · Controllo totale`** — **permanente** anche dopo riavvii e futuri aggiornamenti in-app!
3. Imposta una **Chiave Personale** (min. 4 caratteri) nella sidebar sinistra e premi **Salva** (oppure usa **`+ Invita Amico`**).

### 2. Windows — Secondo PC / Portatile (Portatile 1-Click)
1. Scarica direttamente **`Velox.exe`** e fai doppio click (opzionalmente clicca **`Attiva Admin + UAC (1-click) →`** se vuoi controllarlo anche da remoto).
2. Clicca **`Avvia ▶`** direttamente sulla card del tuo PC nella griglia dispositivi (o inserisci IP + **Chiave Personale** in *Connessione Rapida*).

### 3. Smartphone Android
1. Installa **`Velox-Android.apk`** (`v0.7.2`, `versionCode 9`) dalla Release (puoi installarlo direttamente sopra versioni precedenti compilate dallo stesso PC senza perdere Amici, Chiave Personale o permessi).
2. **Per controllare il PC:** apri il tab **Connetti**, tocca **`▶`** sulla card del tuo PC (o incolla il link `velox://friend?...` / `velox://pair?...`), scegli qualità/codec (`Auto`/`Ultra 1440p`, `H.264`/`HEVC`) e premi **Connetti**.
3. **Per controllare il telefono dal PC (senza root):** apri il tab **Condividi**, salva la stessa **Chiave Personale** (o crea un invito Amico), abilita **Controllo Touch da PC** nelle impostazioni Accessibilità di Android e premi **Avvia Condivisione**.

### 4. Aggiornamenti In-App 1-Tap (Windows & Android)
- **Windows:** premi **`Aggiorna`** (o **`⬆ vX.Y.Z`** nella sidebar) per scaricare via P2P Tailscale/LAN o GitHub, verificare via SHA-256 e aggiornare atomicamente `C:\Program Files\Velox\Velox.exe` preservando automaticamente il servizio **`● SYSTEM+UAC`**.
- **Android:** tocca il pulsante **`↻ Aggiorna`** sempre visibile in alto a destra nell'header (che diventa verde **`⬆ vX.Y.Z`** appena è pronta una nuova build). L'app interroga i tuoi PC Velox su Tailscale/LAN (`:47987`, inclusi i PC salvati in *Amici*) o GitHub Releases, verifica **SHA-256 + firma certificato APK** e apre direttamente l'installer di sistema di Android — zero download manuali per gli aggiornamenti futuri!

> **Suggerimento Android 13+ (Accessibilità con "Impostazioni con limitazioni"):** se Android blocca l'attivazione del servizio di Accessibilità per APK sideloadati, vai in *Impostazioni → App → Velox → menu `⋮` in alto a destra → Consenti impostazioni con limitazioni*, poi attiva *Velox Remote Input*.

---

## Controlli & Scorciatoie

### Smartphone Android (`StreamScreen`)
| Controllo / Gesture | Azione |
|---|---|
| **Modalità Trackpad** *(default)* | 1 dito muove il cursore · Tap 1 dito = Click sinistro · Tap 2 dita = Click destro · Scroll 2 dita = Rotella · Doppio tap + trascina = Drag |
| **Modalità Touch Diretto** | Tocco diretto sulle coordinate esatte dello schermo del PC |
| **Pinch-to-Zoom & Pan** | Zoom fluido **1× – 5×** con due dita per leggere codice, terminali e UI piccole |
| **Tastiera & Tasti Admin** | Pill **`Tastiera`** 1-tap (Gboard, accenti, emoji, Bluetooth/USB) · **`Win+X`** (menu Admin) · **`Ctrl+Alt+Del`** (`SendSAS`) · `Esc`, `Tab`, `Ctrl`/`Alt` (sticky), `Win`, `Alt+Tab`, frecce, `Ctrl+C`/`Ctrl+V` |

### Viewer Windows (`Velox.exe --viewer` / `velox-client.exe`)
| Scorciatoia | Azione |
|---|---|
| **`Win`, `Alt+Tab`, `Win+X`, `Ctrl+Shift+Esc`, `Alt+F4`** | Inoltrati direttamente al **PC remoto** mentre il viewer è in primo piano (`WH_KEYBOARD_LL`) |
| **`Ctrl + Alt + End`** | Invia **`Ctrl + Alt + Del`** (`SendSAS`) al PC remoto |
| **`Ctrl + Alt + 1 / 2 / 3`** | Cambia live il target bitrate ABR (`1` = 4G, `2` = Auto, `3` = Ultra; `AltGr` escluso) |
| **`Ctrl + Alt + Shift + G`** | Attiva/disattiva la cattura tasti sistema (`[Keys: Remote]` / `[Keys: Local]`) |
| **`Ctrl + Alt + Shift + Q`** | Chiude la finestra viewer rilasciando tutti i modificatori |
| **`F11`** | Attiva/disattiva schermo intero borderless |
| **`Ctrl + Alt + K`** | Forza un keyframe IDR istantaneo |
| **PC → Android** | Click/drag tradotti in gesture touch reali (`dispatchGesture`), tasto destro = *Indietro*, tasto centrale / shortcut = *Home / Recenti*, digitazione diretta via `TextInput` |

---

## Sicurezza & Privacy

- **Crittografia End-to-End obbligatoria:** tutto il traffico video, audio, input e clipboard passa su **QUIC + TLS 1.3** (`rustls` + `ring`) con identità host **ECDSA P-256** generata localmente.
- **Certificate Pinning SHA-256:** il link `velox://pair?...` include il fingerprint SHA-256 del certificato host verificato in tempo costante (`subtle::ConstantTimeEq`), prevenendo attacchi MITM.
- **Protezione brute-force:** rate limiter per-IP lato host (blocco automatico di 30 secondi dopo 5 codici errati consecutivi).
- **Zero server di terze parti & Hardening Windows `SYSTEM`:** nessuna telemetria, nessun login cloud. In modalità Servizio Windows (`VeloxService`), chiavi e segreti risiedono in `C:\ProgramData\Velox` con Owner `Administrators`/`SYSTEM` e DACL protette (`SetSecurityInfo` anti-TOCTOU su `host_key.der`, `access.key`, `friends.json`, `live_pin.secret`, `updates\`), con blocco connessioni loopback QUIC anti-LPE; su Android le preferenze usano `SharedPreferences` `MODE_PRIVATE` e `AppUpdater` valida SHA-256 + firma certificato prima dell'installazione.
- **Privacy su Android:** le app protette da `FLAG_SECURE` (banking, password manager) restano schermate a livello di sistema operativo Android.

---

## Struttura Monorepo

```text
velox/
├── Cargo.toml                        # Workspace Rust (5 crate)
├── PROJECT_GRAPH.md                  # Mappa completa moduli, simboli e comandi
├── docs/assets/                      # Banner, icona e screenshot reali
├── scripts/
│   ├── build-android-ffi.ps1         # Compila libvelox_core_ffi.so (ARM64) + UniFFI Kotlin
│   └── install-host-elevated.ps1     # Script opzionale CLI enterprise (fallback di `Velox.exe --install-service`)
├── crates/
│   ├── core/                         # Motore condiviso: QUIC/MoQ + BBR, Opus, ABR Queuing-Delay, STUN/UPnP, Friends, TLS 1.3
│   ├── core-ffi/                     # Bridge UniFFI 0.28 per Android (callback thread dedicati)
│   ├── host-windows/                 # Velox.exe (GPU Direct2D UI + VeloxService SYSTEM + --install-service + DXGI NV12 + NVENC + WASAPI + Updater P2P)
│   ├── client-windows/               # Viewer Windows hardware D3D11 NV12 + hook WH_KEYBOARD_LL (anche incorporato in Velox.exe)
│   └── signaling/                    # Micro-server STUN / UDP hole-punching P2P self-hosted opzionale
└── client-android/                   # App Android nativa Kotlin + Jetpack Compose (Viewer + Phone Host + 1-Tap Updater)
```

---

## Compilazione da Sorgenti

### Prerequisiti
- **Rust** (`stable`, target `x86_64-pc-windows-gnullvm` + `aarch64-linux-android`) + `cargo-ndk`
- **Windows:** `llvm-mingw` (include `llvm-windres` per icona PE e risorse)
- **Android:** JDK 17, Gradle 8.11+, Android SDK (API 35/36) e NDK `27.2.12479018`

### Comandi principali

```powershell
# 1. Lint rigoroso & suite completa test Rust (161 test)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 2. Compila eseguibili Windows Release (con icona PE incorporata)
cargo build --release --bin Velox --bin velox-host --bin velox-client --bin velox-signaling

# 3. Installa/aggiorna il servizio Windows SYSTEM+UAC nativamente (zero PowerShell)
.\target\release\Velox.exe --install-service

# 4. Smoke test live DXGI GPU NV12 + NVENC (misura ms reali)
.\target\release\velox-host.exe --encode-test

# 5. Ricompila libreria nativa ARM64 + binding Kotlin UniFFI
.\scripts\build-android-ffi.ps1

# 6. Compila APK Debug, Release R8 e esegui Android Lint
cd client-android
.\gradlew.bat :app:assembleDebug :app:assembleRelease :app:lintDebug --no-daemon
```

> Per la mappa tecnica dettagliata di ogni file, simbolo pubblico e grafo dipendenze consulta **[PROJECT_GRAPH.md](PROJECT_GRAPH.md)**.
