<div align="center">

<img src="docs/assets/hero-banner.png" alt="Velox — Native Ultra-Low-Latency Bidirectional Remote Desktop" width="100%" />

<br />

[![Release](https://img.shields.io/badge/Release-v0.26.1-6EB5FF?style=for-the-badge&labelColor=151518)](https://github.com/cosminministeri/velox/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-Native_Core_%26_Windows-F97316?style=for-the-badge&logo=rust&logoColor=white&labelColor=0F172A)](crates/core)
[![Kotlin](https://img.shields.io/badge/Kotlin-Jetpack_Compose_Android-7F52FF?style=for-the-badge&logo=kotlin&logoColor=white&labelColor=0F172A)](client-android)
[![Transport](https://img.shields.io/badge/Transport-MoQ_%2B_RS--GF256_FEC_%2B_BBR-34D399?style=for-the-badge&labelColor=0F172A)](#architettura-end-to-end)
[![GPU](https://img.shields.io/badge/GPU-Zero--Copy_DXGI_%2B_NVENC_%2B_DX11%2FDX12-38BDF8?style=for-the-badge&labelColor=0F172A)](#benchmark-reali-misurati)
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

| Caratteristica | **Velox v0.26.1 (Anti-Self-Device · `★ Preferiti` Zero-Account · Collegamento al Telefono `t = 0 ms` Full Auto-Sync · Kernel Xbox 360 Gamepad + Giroscopio · Tray `Phone Hub` · `Velox Camera` Webcam `24 fps` · Virtual Display `Estendi` · `Velox Drive` · Biometria & Android TV)** | Client tradizionali (Electron / Cloud) |
|---|---|---|
| **Collegamento al Telefono `t = 0 ms` + Tray `Phone Hub` + `Velox Camera`** | **Onboarding guidato 1-tap stile Windows `"Collegamento al Telefono"`** (`PhoneLinkSetupSheet`) con **sincronizzazione istantanea a `t = 0 ms`** di **Galleria/Foto, SMS, Contatti, Chiamate (`Rispondi`/`Rifiuta`/`Silenzia`), Notifiche attive con icone app reali `36×36` e App installate (`Avvia`)** · **Control Center `Phone Hub`** cliccando l'icona Tray (`0%` CPU nascosto) · **Telefono come Webcam PC `24 fps`** (`Velox Camera` Direct2D + stream loopback `127.0.0.1/mjpeg` per OBS/Discord/Zoom/Teams) · **`★ Preferiti` Zero-Account**, **`Velox Drive`** bidirezionale, **Near-Lock** + **Sblocco Biometrico** e **Android TV** | Richiedono account cloud Microsoft/terzi, mirroring video acceso o più app separate |
| **Vero Gamepad Xbox 360 Kernel (`joy.cpl` / XInput) + Virtual Display `Estendi`** | **Backend pure-Rust Direct Kernel `ViGEmBus` IOCTL** (zero `ViGEmClient.dll` richiesta + installer 1-click verificato SHA-256 & Authenticode): attivando **`🎮 Gamepad`** da PC o telefono, Windows riconosce istantaneamente **`Controller (Xbox 360 For Windows)`** in `joy.cpl`, Steam e giochi, con **sterzo a Giroscopio** + Rumble · **Modalità `Estendi (2° Monitor)`** automatica via `Parsec Virtual Display Adapter` | Gamepad non visti da Windows finché non si installano tool manuali o solo mirroring schermo |
| **Phone Link / Companion Background (`0%` Video, `0%` GPU)** | **Collegamento smartphone permanente in background (`VeloxPhoneLinkService` + `CompanionSessionManager`)**: resta collegato al PC anche a schermo spento o in altre app per **Foto, SMS, Contatti, Scatto Remoto, Notifiche, Auto-OTP 2FA, Call Pause, Quick Actions, Drop, Appunti e Notchie**, con **QR Companion diretto** nella scheda `Telefono` del PC, promozione `0 ms` a `Schermo PC`/`Controller` e auto-riconnessione intelligente | Richiedono mirroring video acceso o cloud esterni |
| **Aether Glass UI (Windows Direct2D + Android Jetpack Compose)** | **Estetica flagship unificata `#151518` + doppio bloom radiale `#0A84FF`/`#5E5CE6`**: Frameless Titlebar Windows 11 fusa sul vetro, sidebar ultra-snella a 4 voci (`Dispositivi`, `Appunti`, `Condividi`, `Impostazioni`), card vetro `20dp` con top specular rim `1px`, pillole CTA `#6EB5FF`/`#101114` (AAA 8.8:1), **0% CPU a riposo** e parità totale su Android | Interfacce Electron pesanti o disallineate tra desktop e mobile |
| **Clipboard V2 + Drag & Drop sulle Card + Media & Volume Live** | **Cronologia Appunti sincronizzata (`Appunti`)** event-driven protetta da password manager · **Drag & Drop UIPI-safe direttamente sulle Card Dispositivi** con progress bar inline e trasferimento `0% GPU` · **Controllo Media & Volume PC live** (WASAPI + WinRT SMTC Now Playing sincronizzato su Android) | Trasferimenti separati o nessun controllo media/volume sincronizzato |
| **Floating Toolbar, Telemetria Live & Controller Android `0% GPU`** | **Floating Toolbar Aether Glass a scomparsa** sullo streaming PC & Android · **Telemetria live su card** (`● Online · X ms · LAN/TS` + pillola batteria vettoriale + WoL) · **Modalità Controller Android senza video (`0% GPU` sul PC)** con switch istantaneo senza disconnessione tra **Touchpad**, **Telecomando** e **Gamepad Xbox 360** | Streaming video acceso anche solo per telecomando/touchpad |
| **KVM Multi-Monitor, ReZume Bidirezionale & Bridge Notifiche** | **KVM Edge-Crossing multi-monitor** (zero falsi trigger su cornici interne, warp cursore `KvmV2`) · **ReZume Handoff** bidirezionale URL/MediaTimestamp/Note (Medium Integrity sul PC, banner sicuro su Android) · **Bridge Notifiche Android → Windows** opt-in (`0%` idle, **`Rispondi`** con `RemoteInput` nativo + **`Ignora`** sincronizzato) | Solo screen sharing senza continuità multi-dispositivo |
| **Dual-Stack IPv6 P2P & Auto-Reconnect Wi-Fi ↔ 5G** | **Connessioni P2P 0-hop dirette via IPv6 globale (`[::]:47984`)** su fibra/5G con bypass automatico di CGNAT IPv4 (riuso socket `[::]:P` RFC 6092 + Stealth Blackhole IPv4/IPv6) · **Auto-Reconnect trasparente** su cadute Wi-Fi↔5G (`Riconnessione in corso…`, backoff `1s→6s` senza chiudere la finestra; mai su chiusura manuale, `Esc`, kick o rifiuto auth) | Disconnessioni improvvise o dipendenza da relay su 5G/CGNAT |
| **Cursore Hardware 0ms, Laser Co-op, Smart IME Zoom & Remote WoL** | **Forma cursore Windows reale 0ms** (`GetFramePointerShape` → `HCURSOR` Win32 / `ImageBitmap` Android) · **Puntatore Laser Co-op (`Alt+Click` / `Ctrl+Shift+L` / Android)** clic-through `WDA_EXCLUDEFROMCAPTURE` (anche `ViewOnly`, rate-limited) · **Smart Auto-Zoom Android su tastiera Gboard** (`WindowInsets.ime`) · **Wake-on-LAN Remoto E2E** via dispositivo bridge nella LAN domestica + **CI GitHub Actions & script 1-comando Oracle Cloud Free Relay** | Cursore laggoso, nessun laser co-op, tastiera che copre lo schermo o WoL solo in LAN |
| **Bilingue Italiano / English + Scelta all'Installazione** | **Scelta lingua integrata al primo avvio / installazione**: dialog iniziale *"Seleziona lingua"* nell'installer Windows (`Velox-Setup.exe`, preservata sugli aggiornamenti automatici) + schermata **Scegli la lingua / Choose your language** al primo avvio Android + selettore istantaneo `Lingua` in `Impostazioni` su entrambe le piattaforme (Dashboard, Tray, Viewer, Overlay, notifiche, Tile e risorse Android) | Interfaccia fissa o cambio lingua con riavvio |
| **Cross-Network P2P Potenziato (Multi-Port Punch & NAT Probe)** | **Firewall P2P `edge=yes` protetto da Stealth Blackhole**, refresh STUN pre-ack `<20s`, polling inbox `1.5s`, **punching simultaneo multi-porta (`[-2..+4]`, 3.0s sull'host + 8 wave sui client)**, rilevamento automatico **NAT Simmetrico** con diagnostica chiara e log diagnostici rotanti (`velox.log`, zero segreti) | Timeout silenti dietro NAT o porte aperte senza protezione |
| **Global Zero-Token Auto-Updater & E2E UDP Relay (`RLY1`)** | **Aggiornamenti In-App globali senza Tailscale e senza Token GitHub** via `https://velox-signaling.vercel.app/api/v1/latest-release` (cache 180s + SHA-256 obbligatorio pre-install su PC e Android) · **Fallback E2E UDP Relay (`RLY1`)** integrato in `velox-signaling` (`--enable-relay`, 100% QUIC/TLS 1.3 opaco anche dietro Double Symmetric NAT / CGNAT) | Rate-limit GitHub o relay cloud a pagamento |
| **Zero-Driver Privacy Mode, Multi-Client (4x) & Virtual Display** | **Schermo Nero sul PC controllato senza driver kernel** (`SetWindowDisplayAffinity` fail-closed + uscita di emergenza locale **`Ctrl+Alt+P`** + disattivazione automatica su disconnect/0 `FullControl`) · **Co-op / Pair Programming fino a 4 client simultanei** con 1 solo encode GPU, audio mute indipendente per-client e badge multi-ospite · **Rilevamento Virtual Display Driver** (`IddSampleDriver`/`MttVDD`/`Parsec VDD`) + 120Hz / `20:9` | Privacy Mode solo in piani Warp a pagamento |
| **120 FPS Nativo, AV1 HW, Nitidezza 4:4:4, Gamepad & Microfono** | **Profilo `Ultra 120 FPS`** (`2560×1440@120fps`, Waitable SwapChain `<= 8ms` DX11/DX12, Android `Surface.setFrameRate(120f)` API 30+) · **Codec HW AV1** (`AV1 → HEVC → H.264` fallback garantito) + **Nitidezza Testo 4:4:4** · **Gamepad Passthrough Xbox/PS5 + Rumble** (`xinput1_4.dll` 120Hz / Android BT+USB → `ViGEmClient.dll` Xbox 360 virtuale) · **Microfono Bidirezionale Opus 48kHz** (default OFF, AEC `VOICE_COMMUNICATION`, routing VB-Cable + guardia anti-Larsen) | Limitati a 60 FPS / H.264 o senza Mic/Gamepad nativi |
| **Ricerca Mondiale Amici (`Nome#12345`), Notifiche & Codice 8-char** | **Directory Globale Zero-Knowledge 24/7 (`https://velox-signaling.vercel.app`, `fra1`)**: cerca amici ovunque nel mondo per **`Nome#12345`** o nome direttamente dalla barra Home (zero Tailscale obbligatorio, zero IP esposti), **Tag `#XXXXX` sempre visibile in Home** con copia 1-click, **notifiche persistenti `Richieste di amicizia`** in Home + Modal Direct2D / notifica Android cifrate **E2E X25519 + AES-256-GCM**, **Codice di Accesso 8-char (`XXXX-XXXX`)** & link universali (`velox://pair|qr|friend`) con **STUN Hole-Punching P2P** (zero video sul server!) | Account obbligatori, VPN manuale o relay proprietari |
| **Approvazione In-App & Discovery Wi-Fi Pubblica/Privata** | **Finestra modale GPU Direct2D nativa dentro Velox** per approvare le connessioni (`CODICE DI SICUREZZA` grande, badge rete `LAN`/`Tailscale`/`WAN`, 3 tasti immediati, restore + flash + beep, fallback `WTSSendMessageW` su Lock Screen/UAC) · **Firewall LAN `LocalSubnet` attivo su Wi-Fi/Ethernet sia Pubbliche sia Private** (zero esposizione WAN) + **broadcast per-NIC reale** (`GetAdaptersAddresses` + Android multi-NIC) + **ricerca diretta `Username#12345` dalla barra Home** | Popup invisibili, blocchi Firewall su Wi-Fi "Pubbliche" o VPN che rompe la LAN |
| **Software KVM Bordo Schermo & Trasferimenti `fx2` Riprendibili** | **Attraversa il bordo dello schermo** per controllare un altro PC/telefono con **solo Mouse + Tastiera + Appunti (`0%` GPU, `< 1 ms` LAN su `tdv2`, multi-monitor safe, `Ctrl+Alt+S` + `Esc×3`)** · **Ag-Sync `fx2` Riprendibile** (checkpoint `.velox-resume` anti-TOCTOU con SHA-256 prefisso+finale: se un file da GB si interrompe riprende dal byte esatto) · **`Ctrl+K` Quick Command Palette** + **Quiet-When-Idle (0% CPU a riposo)** | Electron 250–500 MB RAM o trasferimenti che ripartono da 0% |
| **ReZume URL, Media Remote, Cronologia Appunti, Quick Tile & Stylus** | **ReZume `Apri sul PC`** (condividi un link da Chrome/YouTube sul telefono → si apre nel browser del PC, **mai come `SYSTEM`/Admin**, de-elevato al token utente Medium!) · **Media Remote (`⏮ ⏯ ⏭`)** · **Cronologia Appunti (20 clip)** password-safe su Windows Overlay e Android · **Quick Settings Tile Android** (protetto da token CSPRNG single-use) · **Supporto nativo S-Pen / Stylus** (1:1 + tasto destro + palm rejection 220ms) | Nessun ReZume sicuro, nessun Tile Android o browser lanciati da Admin |
|---|---|---|
| **Interfaccia Zero-Attrito & Discovery Automatico per Nome** | **Home ultra-pulita PC + Android** (solo barra di ricerca in tempo reale + pulsante **QR Code** + card grandi con Nome, pallino Online/Offline e bottone **`Connetti`**; tutti i parametri tecnici nascosti in **`⚙ Impostazioni → Avanzate`**) · **Auto-Discovery LAN mDNS (`_velox._udp.local`) + UDP Broadcast + Tailscale + USB Tethering** con nome PC modificabile e toggle reale **"Pronto per la connessione" ON/OFF** · **primo collegamento in 1 tap o QR Code** con conferma sul PC e salvataggio automatico | Interfacce affollate di IP/porte, account cloud o Electron pesante |
| **Input Lane `tdv2`, Wake-on-LAN, Azioni PC & Share Sheet** | **Movimenti mouse su datagrammi QUIC da 13B** (zero Head-of-Line blocking, retransmit `+8ms/+24ms` + click fence + **DSCP CS4 QoS**) · **Wake-on-LAN 1-tap (`Accendi` + `Connetti`)** con MAC rilevato via `SendARP` · **`Blocca PC`, `Sospendi PC` e Volume PC** dal telefono · **Clipboard sicura Password-Manager** (skip automatico Bitwarden/1Password/KeePass/Windows Hello) · **Android Share Sheet (`Condividi → Invia al PC con Velox`)** · **Streaming Android pulito + Safe-Area Notch** con singolo bottone flottante | Mouse bloccato dietro file/video, nessun WoL o clipboard che esporta password |
|---|---|---|
| **Aggiunta Amici stile Parsec (`Username#12345`)** | **Username personalizzabile durante l'installazione** (e modificabile in app) + **codice a 5 cifre `#XXXXX` generato automaticamente in modo univoco e mai ripetibile** · aggiungi PC o smartphone digitando solo **`Nome#12345`** → richiesta live cifrata TLS 1.3 con codice anti-MITM e approvazione 1-click (`Libero` / `Conferma` / `Rifiuta`) | Account cloud obbligatori o link complessi da copiare manualmente |
| **Motore Grafico Client PC (DirectX 11 / DirectX 12)** | **Scelta diretta in `⚙ Impostazioni → Client (Viewer) → Motore Grafico`**: **DirectX 11** *(default)* oppure **DirectX 12 nativo** (`ID3D12Device`, `IDXGISwapChain3` Waitable 1-frame + `ALLOW_TEARING`, shader HLSL BT.709 anti-bleed e **Zero-Copy GPU-to-GPU D3D11→D3D12** con shared fence, fallback automatico a DX11 e badge live **`DX12`** in HUD/Overlay) | Solo un backend fisso o compositing browser/WebGL |
| **Sempre Admin (Zero UAC), Avvio Windows & Badge Kick Live** | **Si apre sempre come Amministratore senza UAC** (sia all'accensione di Windows con `VeloxAutostart` attivabile/disattivabile in `⚙ Impostazioni`, sia cliccando l'icona) · **Badge flottante sul PC controllato** (`● Controllato/Osservato da <Nome> ▾` + tasto 1-click **`Kick`** inline) con popup al click: **Nome PC, Indirizzo IP, Posizione** (LAN / Tailscale / Geo-IP WAN) e tasti **`Kick ospite`** + **`Kick & Blocca (5m)`** (oltre al tasto **`Kick`** nella Dashboard) | UAC ripetuti o nessuna indicazione visiva / kick rapido sul PC controllato |
| **Sicurezza Fortress & Stealth** | **Invisibile su Internet pubblico (Blackhole pre-QUIC 0-byte)** · **Zero UPnP automatico sul router** · **Windows Firewall blindato solo LAN `LocalSubnet` + Tailscale `100.64.0.0/10`** (zero regole `Any/Any`) · **P2P Updater bindato SOLO su IP Tailscale** (mai `0.0.0.0`) · **Backoff esponenziale `30s→60m` + blocco globale anti-botnet** · **Chiave Personale vietata su WAN** + generatore **80-bit `Gen`** + `security_audit.log` blindato | Porte pubbliche esposte, account cloud centralizzati o UPnP silenzioso |
| **Installazione & Privacy Opt-In** | **1 solo Wizard Windows (`Velox-Setup.exe`, ~5.1 MB)** + **1 APK Android (`Velox-Android.apk`)** · **Hosting attivo SOLO quando Velox è aperto** (a programma chiuso 0 porte aperte e 0 connessioni accettate) · scelta in `⚙ Impostazioni` tra **Chiudi del tutto** (default) o **Rimani nel Tray** · lista dispositivi pulita (1 sola card per PC/telefono) | Servizi sempre esposti in background o Electron 150–400 MB RAM |
| **Ag-Sync Integrato Bidirezionale (PC ↔ PC · Android ↔ PC)** | **Sposta file & interi progetti in ENTRAMBE le direzioni** sul tunnel QUIC `0x05`: **Controllore → Controllato** (Drag & Drop, `Ctrl+C`/`Ctrl+V`, `Invia File/Progetto`) e **Controllato → Controllore** (`Ctrl+C` sul PC controllato → `Ctrl+V` sul PC controllore con toast live, oppure click 1-tap su pillola **`⇄ File` → `SCARICA ← PC CONTROLLATO`** su `Desktop`, **`OneDrive / Desktop`**, `Documenti`, `Download`, **dischi `D:\`..`Z:\`** con auto-copia `CF_HDROP`!) · **Smart Exclude**, **SHA-256** + **backup `.velox-backups/`** | Limiti dimensione, monodirezionali o upload su cloud terzi |
| **Appunti Istantanei (`Ctrl+C` ↔ `Ctrl+V`)** | **Bidirezionali PC ↔ PC e Android ↔ PC** via `WM_CLIPBOARDUPDATE` + flush pre-`Ctrl+V` + `apply_remote_sync`: **Testo (2 MiB)**, **Immagini/Screenshot PNG & DIB (8 MiB, WIC nativo)** e **File `CF_HDROP`** (copi file in Esplora File su PC A e li incolli realmente su PC B!) | Spesso solo testo con ritardi o rotto con servizio Admin |
| **Account / Cloud** | **Zero account**, **Lista Amici stile Parsec** (`Velox ID`) su **LAN / STUN+UPnP / Signaling P2P** (+ Tailscale opzionale) | Account obbligatorio e relay proprietari |
| **Controllo Admin & UAC** | **1-Click Zero PowerShell (`Attiva Admin + UAC`)** → Servizio Windows `SYSTEM` (`VeloxService`): clicca finestre Admin, popup UAC, Lock Screen + `Ctrl+Alt+Del` (`SendSAS`) + hook `Win`/`Alt+Tab` + **Relative Mouse `WM_INPUT`** (`Ctrl+Shift+R`) | Spesso bloccato su UAC o richiede versioni a pagamento |
| **Pipeline Host PC** | **100% Zero-Copy VRAM**: DXGI `DuplicateOutput1` → `ID3D11VideoProcessor` (8-slot NV12 ring) → **NVENC MFT (`IMFDXGIDeviceManager`)** (**`3.23 ms`** encode · **`5.75 ms`** totali su RTX 3090 HDR) + **Multi-Monitor** + **`MatchClient`** risoluzione RAII | Cattura CPU / copie PCIe pesanti |
| **Pipeline Client PC** | **DirectX 11 o DirectX 12 nativi selezionabili** · Zero-Copy VRAM MF Decoder → `D3d11VideoRenderer` / `D3d12VideoRenderer` (`< 1 ms`, Waitable SwapChain, VSync ON/OFF, **Ultra `2560×1440`** nativo, guardia TDR) + HUD `Enc · Dec · Net ms · DX12 · ZC · FEC` | GDI / WebGL / compositing browser |
| **Trasporto Video & Audio** | **Hybrid MoQ Per-GOP Uni-Streams + Reed-Solomon GF(256) FEC Datagrams (0-RTT recovery)** + BBR + ABR Queuing-Delay + **WASAPI Echo Cancellation** (esclude Discord/Teams) | TCP HoL-blocking o UDP raw senza FEC |
| **Aggiornamenti** | **Auto-Updater In-App 1-Tap (Minor & Major Update, Windows + Android)**: check automatico su GitHub & Tailscale all'avvio con **banner cliccabile in evidenza**, download & installazione diretta di `Velox-Setup.exe` / `Velox-Android.apk` (SHA-256 obbligatorio, zero UAC, zero browser) | Download manuali o updater Electron pesanti |
| **Bidirezionalità** | **PC ↔ PC**, **Android ↔ PC** e **Android ↔ Android** (rootless `MediaProjection` + `Accessibility`, Direct Touch, Tastiera IME + `Back`/`Home`/`Recents`) | Spesso solo monodirezionale |
| **UX Smartphone** | Design Midnight Obsidian + Aurora, card dispositivi 1-tap `▶`, **Stats HUD stile Parsec** (`Enc/Dec/Net/ZC/FEC`), **Multi-Monitor `M1/2`** & **Audio Mute** in `QuickKeyBar`, **Qualità 1440p + H.264/HEVC**, Trackpad 1/2/3 dita, Touch diretto, **Pinch-to-Zoom 1x–5x**, `Tastiera` Gboard + `Win+X` & `Ctrl+Alt+Del` | Cursore scomodo su schermi piccoli |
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
      <sub>Home Zero-Attrito GPU Direct2D · Nome modificabile + <code>Pronto ON/OFF</code> + <code>QR Code</code> nativo · Ricerca per nome mDNS/LAN · Viewer DX11/DX12</sub>
    </td>
    <td align="center" width="28%">
      <img src="docs/assets/android-connect.png" alt="Velox Android — Tab Connetti" width="235" />
      <br />
      <strong>Android — Connetti</strong><br />
      <sub>Home Zero-Attrito con ricerca per nome + scanner QR nativo offline · Card grandi <code>Connetti</code> / <code>Accendi</code> WoL · Stream pulito Safe-Area Notch</sub>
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
        CAP["DXGI DuplicateOutput1 (Multi-Monitor)<br/>+ ID3D11VideoProcessor 8-Slot VRAM Ring<br/>(Zero-Copy Resize + BT.709 NV12)"]
        ENC["Hardware NVENC MFT (IMFDXGIDeviceManager)<br/>Zero-Copy VRAM · H.264 High / HEVC<br/>3.23 ms encode · 0 PCIe readback"]
        AUD_IN["WASAPI Loopback + Echo Cancel<br/>(Exclude Discord/Teams) → Opus 48kHz"]
        INP_IN["Win32 SendInput (Multi-Monitor + Rel)<br/>/ Android AccessibilityService"]
        CAP --> ENC
    end

    subgraph QUIC["velox-core · QUIC / TLS 1.3 + BBR (UDP 47984)"]
        MOQ["Video: Hybrid MoQ Per-GOP Uni-Streams<br/>+ Reed-Solomon GF(256) FEC Datagrams (0xFE)"]
        DG["Audio: QUIC Datagrams<br/>(1 pacchetto Opus · 128 KB cap)"]
        BI["Input, Display, Telemetry & Clipboard<br/>(Bi-Streams affidabili · anti-loop hash)"]
        SEC["ECDSA P-256 · Cert Pinning SHA-256<br/>Chiave Personale / PIN + Rate Limiter"]
    end

    subgraph CLIENT["Client Windows (In finestra · Overlay D2D) / Android"]
        DEC["Zero-Copy D3D11 MF H.264/HEVC Decoder<br/>/ Android MediaCodec Low-Latency"]
        REN["DirectX 11 / DirectX 12 Native Renderer (&lt; 1 ms)<br/>Waitable SwapChain + Zero-Copy VRAM + Overlay D2D<br/>/ Android TextureView Zoom 1x–5x + Stats HUD"]
        AUD_OUT["WASAPI Render / AudioTrack (Mute 1-tap)"]
        UI_IN["Raw Mouse (Ctrl+Shift+R) + WH_KEYBOARD_LL<br/>/ Trackpad 1-2-3 dita + QuickKeyBar"]
        DEC --> REN
    end

    ENC --> MOQ --> DEC
    AUD_IN --> DG --> AUD_OUT
    UI_IN --> BI --> INP_IN
```

### Scelte tecniche chiave (Velox v0.22.0 — Obsidian Glass Studio, Dual-Stack IPv6 P2P, Cursore 0ms, Auto-Reconnect, Smart Auto-Zoom IME, Laser Co-op & Remote WoL)
- **Software KVM Edge-Crossing (`kvm.rs` — 0% GPU, `< 1 ms` LAN):** in **`⚙ Impostazioni → Avanzate`** imposta un bordo schermo (`Destro / Sinistro / Superiore / Inferiore`) e il PC/telefono target. Spingendo il mouse oltre il bordo esterno (multi-monitor safe via `virtual_screen_rect`, anti-bounce `80ms`), Velox apre una sessione `kvm_only` (**0% encoding video DXGI/NVENC**), trasmette il mouse su datagrammi QUIC `tdv2` da 13 byte con slot atomico `CoalescedMouseSlot` (zero drop a 1000–8000 Hz) + tastiera + clipboard privacy-safe. Rientro istantaneo dal bordo opposto, `Ctrl+Alt+S` (immune ad `AltGr`) o `Esc×3`.
- **Trasferimenti File Riprendibili `fx2` (`file_sync.rs`):** ogni file `>= 256 KiB` interrotto viene conservato in `.velox-resume/` (handle `File` verificato anti-TOCTOU/reparse); al riavvio mittente e ricevente verificano lo SHA-256 del prefisso e trasmettono solo i byte rimanenti (con fallback automatico per peer `v0.17`).
- **ReZume URL Handoff (`OpenUrl`) Zero-SYSTEM-Browser & Cronologia Appunti (20 clip):** `validate_safe_http_url` impone US-ASCII stampabile + `%[0-9A-Fa-f]{2}` rigoroso (bloccando Unicode best-fit e `%ENV%`); su Windows l'URL viene aperto **sempre nel token utente Medium** (de-elevato via token Explorer in Companion Mode, o `CreateProcessAsUserW` con `UserEnvBlockGuard` obbligatorio in `SYSTEM` — mai browser elevati). Cronologia degli ultimi 20 appunti accessibile sia su Windows Overlay (`Ctrl+Shift+M` → `Cronologia Appunti`) sia su Android (`QuickControlsPanel`), svuotata automaticamente alla disconnessione e 100% blindata contro password manager.
- **Android Power-Ups + Windows `Ctrl+K` / Quiet-When-Idle / Zero-Stale P2P:** **Quick Settings Tile** Android (`Appunti Velox`, autenticato con token CSPRNG 128-bit single-use TTL 15s), **Media Remote (`⏮ ⏯ ⏭`)**, **Stylus / S-Pen** nativo con palm rejection `220ms`, **`Ctrl+K`** sulla Dashboard Windows (`/qr`, `/pausa`, `/impostazioni`, `/rinomina`, `/aggiorna`, `/kvm` + `Invio`), **Quiet-When-Idle** (0% CPU/batteria a riposo), e fix definitivo `resolve_windows_serve_binary` (il server P2P serve sempre l'eseguibile in esecuzione `current_exe()`, mai copie obsolete).
- **Interfaccia Zero-Attrito, QR Code Nativo & Auto-Discovery mDNS/UDP (`qr.rs`, `mdns.rs`, `ui_d2d.rs`, `QrScannerDialog.kt`, `ConnectScreen.kt`, `StreamScreen.kt`):**
  - La Home PC e Android mostra solo **barra di ricerca per nome**, **QR Code** (encoder ISO/IEC 18004 puro Rust renderizzato pixel-perfect in Direct2D su PC; scanner Camera2 + ZXing offline su Android) e **card grandi con Nome, pallino Online/Offline e pulsante `Connetti`** — spostando tutte le opzioni tecniche dentro **`⚙ Impostazioni → Avanzate`**.
  - Auto-discovery simultaneo su **LAN UDP Broadcast (`:47986`)**, **mDNS (`_velox._udp.local.` su `224.0.0.251:5353`, regola Firewall `LocalSubnet`)**, **Tailscale** e **USB Tethering** con nome PC modificabile e interruttore reale **"Pronto per la connessione" ON/OFF** (sospende QUIC, discovery e Signaling). Primo collegamento in **1 tap** o via QR con verifica certificato TLS 1.3 SHA-256 e conferma sul PC.
  - Su Android durante lo streaming: schermo intero pulito con adattamento automatico **notch/cutout/safe-area** (`displayCutout` + `safeDrawing`), telemetria spenta di default e **un solo bottone discreto flottante** draggabile per tastiera, trackpad/touch, file, appunti, azioni PC e disconnessione.
- **Punti di Forza TwinDesk in Nativo Rust/Kotlin (Zero Electron):**
  - **Input Lane `tdv2` Zero-HoL & DSCP QoS:** movimenti mouse su datagrammi QUIC da 13 byte (`0x49`) con sequenza monotonica, ritrasmissione posizione finale a `+8ms`/`+24ms`, click fence FIFO e priorità **DSCP CS4 (`0x80`)**.
  - **Wake-on-LAN 1-Tap & Azioni PC Remote:** rilevamento automatico MAC LAN via `SendARP`, tasti **`Accendi` + `Connetti`** affiancati sulle card Offline, e sezione collassabile **`Azioni PC`** su Android (**Volume PC** + **Muto** senza alterare il livello Windows, **`Blocca PC`** e **`Sospendi PC`** con conferma 2-step e audit log).
  - **Clipboard Password-Manager Safe & Android Share Sheet:** salta automaticamente segreti copiati da password manager (Windows `ExcludeClipboardContentFromMonitorProcessing` / `Clipboard Viewer Ignore` / `CanIncludeInClipboardHistory==0` / `CanUploadToCloudClipboard==0` e Android `EXTRA_IS_SENSITIVE`); condivisione file/foto/link da qualsiasi app Android verso il PC tramite **`Condividi → Invia al PC con Velox`**.
  - **Updater Android Blindato (`PackageInstaller` Session API + `android_meta.json`):** verifica rigorosa `versionCode` + firma + SHA-256 `android_meta.json` lato server P2P, installazione nativa via `PackageInstaller.Session` con esiti reali e auto-ripresa dopo *"Origini sconosciute"*.
- **Sistema Amici Parsec-Style (`Username#12345` non ripetibile):**
  - Durante l'installazione con **`Velox-Setup.exe`** scegli direttamente il tuo **Username** (modificabile anche in seguito da Windows e Android); Velox genera automaticamente un **codice univoco a 5 cifre (`#XXXXX`)** tramite permutazione biiettiva CSPRNG a periodo completo su `00000..99999` con cronologia `retired_tags` e registro anti-collisione su `velox-signaling` (garantendo combinazioni mai ripetibili e protette da hijacking).
  - Per aggiungere un amico non servono più link lunghi: apri **`+ Aggiungi Amico`** su PC o smartphone, digita **`Nome#12345`** e clicca **`Invia Richiesta`**. Velox risolve automaticamente il dispositivo su LAN, Tailscale o Signaling P2P, apre un canale **TLS 1.3** con verifica reale del certificato leaf SHA-256 + codice di controllo `XXXX-XXXX` su entrambi gli schermi e mostra il popup di accettazione (`Libero` / `Conferma` / `Rifiuta`) scambiando automaticamente segreti 80-bit unici per-amico (mantenendo anche il fallback per link `velox://friend?...`).
- **Motore Grafico DirectX 12 Selezionabile (`render_d3d12.rs`):** in **`⚙ Impostazioni → Client (Viewer) → Motore Grafico`** (oppure via CLI `--renderer d3d12`) puoi passare al motore **DirectX 12** completamente nativo: `ID3D12Device` + `ID3D12CommandQueue` + `IDXGISwapChain3` con **`FRAME_LATENCY_WAITABLE_OBJECT` (`SetMaximumFrameLatency(1)`)** e **`DXGI_PRESENT_ALLOW_TEARING`**, shader **HLSL BT.709 NV12→RGB** con clamping half-texel anti-bleed `1920x1080/1088`, doppio upload buffer per frame CPU e **Zero-Copy GPU-to-GPU D3D11→D3D12** (`SHARED_NTHANDLE` + `ID3D11Fence`/`ID3D12Fence` sullo stesso adapter LUID + barriere esplicite `COMMON ↔ PIXEL_SHADER_RESOURCE`). Se una GPU o un driver non supporta il percorso DX12 condiviso, Velox fa **fallback automatico e trasparente a DirectX 11** senza mai mostrare schermate nere. Quando DX12 è attivo compare il badge **`DX12`** nella barra del titolo e nell'Overlay.
- **Sempre Amministratore di Default (Zero UAC) & Avvio Automatico con Windows:**
  - `Velox-Setup.exe` registra il task **`VeloxAutostart`** (`AtLogOn`, `BUILTIN\Administrators`, `RunLevel=HighestAvailable`, attivo anche a batteria) che accende Velox automaticamente all'avvio di Windows come Amministratore senza UAC — attivabile o disattivabile in tempo reale in **`⚙ Impostazioni → Host → Avvio con Windows`**.
  - Anche riaprendo manualmente Velox dall'icona Desktop/Start, `VeloxService` rileva `Global\VeloxRequestUiLaunch`, verifica rigorosamente che l'utente console sia un Amministratore reale (`TokenElevationTypeLimited`/`Full` — **rifiutato per utenti standard, zero LPE!**) e avvia `C:\Program Files\Velox\Velox.exe` col suo `TokenLinkedToken` elevato senza mostrare alcun popup UAC.
- **Badge Flottante sul PC Controllato con Kick & Kick+Blocca (`session_badge.rs` + Dashboard):** appena qualcuno controlla o osserva il PC, compare in alto al centro una pillola discreta Direct2D (`WS_EX_NOACTIVATE`, non ruba mai il focus): **`● Controllato da <Nome PC> ▾`** (o **`● Osservato da <Nome PC> ▾`**) con **tasto 1-click `Kick` direttamente sulla pillola** (e mini tasto **`Kick`** nella card `QUESTO PC` della Dashboard). Cliccando la pillola si apre la scheda dettagli con **Nome PC & OS**, **Indirizzo IP**, **Posizione** (`Rete locale (LAN)`, `Rete privata Tailscale` o città/paese Geo-IP su WAN) e i pulsanti **`Kick ospite`** (espulsione istantanea) e **`Kick & Blocca (5m)`** (espulsione + ban temporaneo 5 minuti dell'IP su QUIC e hole-punching, registrato in `security_audit.log`).
- **Check Automatico GitHub all'Avvio & Major Update Direttamente In-App:** all'apertura su Windows e Android Velox controlla automaticamente GitHub Releases e peer Tailscale (`:47987`) e mostra un **banner cliccabile in cima alla finestra** (con tag **`MAJOR UPDATE`** per salti di major version, es. `v1.0.0`). Con 1 click scarica `Velox-Setup.exe` (o `Velox-Android.apk`), verifica SHA-256 e installa tutto in autonomia senza mai aprire il browser; in `⚙ Impostazioni` è presente anche il pulsante **`GitHub Token`** per repo privati.
- **Architettura Fortress Security (`v0.12.0` — Superficie d'Attacco Zero su Internet):**
  - **Pre-QUIC Stealth Blackhole (`VeloxMuxUdpSocket`):** con `host_allow_public_wan = false` (default), ogni pacchetto UDP non richiesto da IP Internet pubblici (WAN) viene scartato silenziosamente con **0 byte di risposta** prima ancora che QUIC/TLS 1.3 lo veda — rendendo sia l'host Windows sia Android `Share Phone` completamente muti e invisibili agli scanner globali (`zmap`, `masscan`, Shodan). Con Signaling P2P attivo, consente esclusivamente il singolo IP dell'amico autenticato durante l'hole-punching (`punched_wan_peers` TTL 120s).
  - **Zero UPnP Automatico & Windows Firewall Zero-Exposure:** UPnP IGD è **disattivato di default** (nessun buco silenzioso aperto sul router di casa). Le regole Windows Firewall autorizzano `UDP 47984/47986` esclusivamente su **`LocalSubnet` (`Private,Domain`)** e **`100.64.0.0/10` (Tailscale)** — zero regole `Profile=Any / Remote=Any`. Il server aggiornamenti P2P `TCP 47987` binda **esclusivamente `<tailscale_ip>:47987`** (mai `0.0.0.0`, spento se Tailscale non è attivo, nessuna regola LAN TCP).
  - **Anti-Brute-Force Militare & Chiavi Crittografiche 80-bit:** backoff esponenziale per-IP (`30s → 2m → 10m → 30m → 60m`) + **lockout globale anti-botnet** (`≥ 15` errori su tutti gli IP in 5 minuti → 5 minuti di blocco globale) + `150 ms` anti-timing delay. La **Chiave Personale** è **bloccata a livello di codice da qualsiasi IP WAN pubblico** (su WAN funzionano solo segreti Amico da 80 bit o PIN effimero di sessione). Nella sidebar è presente il pulsante 1-click **`Gen`** (genera e copia una chiave CSPRNG 80-bit `XXXX-XXXX-XXXX-XXXX`) e un avviso ambra su chiavi corte `< 8` caratteri.
  - **Audit Log Tamper-Protected:** ogni accesso riuscito, rifiutato, rate-limit o loopback bloccato viene registrato in `C:\ProgramData\Velox\security_audit.log` (rotazione automatica a `512 KiB`, anti-symlink/reparse, DACL stretta `SYSTEM + Administrators` only).
- **Hosting Rigorosamente Opt-In ("Solo a Velox aperto") + Scelta `Chiusura (X)`:** `VeloxService` (`SYSTEM`, necessario per UAC/Admin/Lock Screen/`Ctrl+Alt+Del`) resta **dormiente a 0 porte aperte** finché non apri `Velox.exe` (`Global\VeloxUiActive`). Da **`⚙ Impostazioni → Host → Chiusura finestra (X)`** puoi scegliere **`Chiudi del tutto`** (default: chiudendo la finestra si spegne subito anche l'hosting remoto) oppure **`Rimani nel Tray`**.
- **Lista Dispositivi Pulita & Deduplicata (Windows + Android):** ogni dispositivo fisico compare **una sola volta** (se hai accesso **`Libero`**, eventuali vecchie voci **`Ospite`**, duplicati a privilegio inferiore o duplicati Tailscale/LAN vengono nascosti automaticamente mantenendo lo stato `Online` unificato).
- **Android ↔ Android Completo:** oltre a PC ↔ PC e Android ↔ PC, puoi controllare uno smartphone Android da un altro smartphone Android con Direct Touch, **Tastiera IME (`TextInput`)**, barra navigazione nativa (`Back`/`Home`/`Recents`/`Notifications`/`Lock Screen`), File Ag-Sync e Clipboard.
- **Installer Wizard Unico (`Velox-Setup.exe`):** un solo eseguibile grafico guidato Inno Setup 6 (`~4.9 MB`) senza `.zip`, `.bat` o `.ps1`: arresta pulitamente eventuali versioni precedenti, installa `Velox.exe` in `C:\Program Files\Velox\Velox.exe`, configura automaticamente il servizio `VeloxService` (`LocalSystem`, Admin + UAC + Lock Screen + `Ctrl+Alt+Del`), apre il Windows Firewall, crea il collegamento sul Desktop + voce di disinstallazione pulita in *Impostazioni Windows → App* (`Velox.exe --uninstall-service`) e apre subito Velox.
- **Ag-Sync Bidirezionale Completo (Controllore ↔ Controllato & Android ↔ PC):** sullo stream QUIC `0x05` (`Semaphore(4)`) sposti file e interi progetti in **entrambe le direzioni**:
  - **Controllore → Controllato:** trascina file/cartelle sulla finestra Viewer (`WM_DROPFILES`), premi `Ctrl+C` → `Ctrl+V`, oppure clicca la pillola sempre visibile **`⇄ File`** (`Ctrl+Shift+F`) → `Invia File →` / `Invia Progetto →`.
  - **Controllato → Controllore:** premi **`Ctrl+C`** su qualsiasi file/cartella nel PC controllato (inclusi **OneDrive**, `Desktop`, `Download`, `D:\`) → Velox lo trasferisce automaticamente con toast visibile **`✓ File copiati da Host: premi Ctrl+V sul PC`**; oppure clicca **`⇄ File`** → **`SCARICA ← PC CONTROLLATO`** (sfoglia `Desktop`, **`OneDrive / Desktop`**, `Documenti`, `Download`, dischi locali fissi **`D:\`..`Z:\`** e clicca direttamente qualsiasi file o **`↓`** su una cartella: salva in `Downloads\Velox Received` **e** mette subito i file negli appunti `CF_HDROP` per incollarli con `Ctrl+V`!).
  - **Smart Exclude & Sicurezza Zero-LPE:** salta `node_modules`, `target`, `.gradle`, `dist`, `build`, `.next`, `.venv` preservando `.git`, `.agent`, `.env`, `.sqlite`; verifica **SHA-256** in streaming 64 KiB + backup `.velox-backups/`; in modalità `SYSTEM` esegue tutto sotto `ImpersonateLoggedOnUser` RAII, riconosce tag OneDrive/Cloud (`FindFirstFileW`) bloccando fail-closed symlink/junction NTFS lungo tutti gli antenati, drive virtuali `subst` (`QueryDosDeviceW`), percorsi UNC/NT-device e directory sensibili (`ProgramData`, `Windows`, `AppData`, `.ssh`, `.aws`, `.gnupg`, `.kube`, `.docker`).
- **Appunti Ricchi Istantanei (`Ctrl+C` ↔ `Ctrl+V` — Testo, Screenshot PNG & File `CF_HDROP`):** `HostClipboardDaemon` dedicato su `WinSta0\Default` (`OpenClipboard(Some(hwnd))` reale + `AddClipboardFormatListener` `WM_CLIPBOARDUPDATE` < 1 ms + `apply_remote_sync(180ms)`), apertura eager dello stream `0x03`, Sync-on-Focus + pre-paste flush su `Ctrl+V` (barriera 40 ms a caldo), **Testo 2 MiB**, **Immagini PNG/DIB 8 MiB** via Windows WIC nativo (offload asincrono) e **File `CF_HDROP`** (copi file/cartelle con `Ctrl+C` su PC A → trasferimento automatico + `CF_HDROP` pronto per `Ctrl+V` in Esplora File su PC B!). Su Android: sync su `onWindowFocusChanged(true)` (Android 10–15), pill 1-tap **`Appunti`** in `QuickKeyBar` e immagini PNG via `FileProvider`.
- **Zero-Copy VRAM End-to-End (Host & Client):** lato Host, `DxgiCapturer` (`DuplicateOutput1` con skip automatico del 1° frame warmup FP16 su Windows 11 HDR) scrive direttamente in un **ring pool VRAM a 8 slot NV12** tramite `ID3D11VideoProcessor` e consegna la texture GPU a **NVENC MFT** via `IMFDXGIDeviceManager` + `MFCreateDXGISurfaceBuffer` (**zero copie PCIe**, **`3.23 ms`** encode e **`5.75 ms`** totali su RTX 3090 HDR). Lato Client Windows, il decoder Media Foundation decodifica direttamente in VRAM D3D11 con guardia `device_generation` anti-TDR e consegna la texture a `IDXGISwapChain1` (`< 1 ms`, VSync ON/OFF).
- **Sempre in Finestra di Default + Pannello `⚙ Impostazioni` + Overlay Nativo Direct2D (`Ctrl+Shift+M`):** sia la Dashboard che il Viewer continuano ad aprirsi **in finestra di default** (non invasivo rispetto a Parsec; `F11` o impostazione per schermo intero). La Dashboard integra una vista nativa Direct2D **`⚙ Impostazioni`** (`Host` + `Client`, salvataggio atomico `settings.json` con hot-reload 2s nel servizio `SYSTEM`) e il Viewer offre un **Overlay Direct2D layered** (`Ctrl+Shift+M` + badge discreto `V` `28×28` DIP) per cambiare monitor, profilo, risoluzione, VSync, Immersive, Relative Mouse, Audio Mute o inviare `Ctrl+Alt+Del` al volo.
- **Multi-Monitor, Risoluzione `MatchClient` (RAII), Relative Mouse & WASAPI Echo Cancel:** enumerazione di tutti i monitor dell'host con switch live (`Ctrl+Shift+D`, Overlay Windows o pill `M1/2` su Android) e `SendInput` `MOUSEEVENTF_VIRTUALDESK`; cambio risoluzione host sicuro con ripristino garantito alla disconnessione (`DisplayResolutionGuard`); **Relative Mouse** hardware (`WM_INPUT` + `ClipCursor`, `Ctrl+Shift+R`) per giochi FPS/3D e CAD; **WASAPI Process Loopback Exclude** per escludere automaticamente Discord o Microsoft Teams dallo stream audio.
- **Hybrid MoQ + Reed-Solomon GF(256) FEC (`crates/core/src/fec.rs`):** i frame video ≤ 48 KiB viaggiano su QUIC Datagrams protetti da shard di parità **Reed-Solomon GF(256)** (matrice di Cauchy, recovery 0-RTT senza ritrasmissioni su Wi-Fi/4G con packet loss), mentre i keyframe/frame grandi usano **Media-over-QUIC Per-GOP Uni-Streams** con `VideoReorderBuffer` (100% retrocompatibile con `v0.7.x`).
- **Telemetria Parsec-Style Live (`Enc · Dec · Net ms · ZC · FEC`):** sia il Viewer Windows (titlebar + Overlay) sia Android (`StatsHudBadge` + toggle *Mostra Stats HUD*) mostrano in tempo reale millisecondi di encoding host, decoding client, RTT rete, stato Zero-Copy (`ZC`) e stato `FEC`.
- **Self-Installer Nativo 1-Click Zero-PowerShell (`Velox.exe --install-service`) & Auto-Updater In-App 1-Tap:** un solo click sul badge **`Attiva Admin + UAC (1-click) →`** installa `VeloxService` (`NT AUTHORITY\SYSTEM`) in `C:\Program Files\Velox\Velox.exe` con UAC/Lock Screen/`SendSAS` permanenti; su Windows e Android il pulsante **`↻ Aggiorna`** aggiorna 1-tap via P2P Tailscale/LAN (`TCP 47987`) o GitHub preservando sempre `● SYSTEM+UAC`.
- **Lista Amici stile Parsec & P2P senza Tailscale:** `Velox ID` permanente (`VLX-XXXX-XXXX`), permessi granulari (**Libero**, **Chiedi conferma** 25s, **Solo vista** con blocco input/clipboard/display/risoluzione/audio), routing automatico **LAN → Signaling P2P hole-punching (`47984`) → Pubblico (STUN/UPnP) → Tailscale**.

---

## Benchmark Reali Misurati

Misurazioni eseguite su hardware reale (**NVIDIA RTX 3090**, monitor primario **2560×1440 HDR**, Windows 11, release `velox-host.exe --encode-test`):

| Metrica | Risultato misurato | Note |
|---|---|---|
| **Cattura DXGI + GPU Resize (1440p→1080p) + BT.709 NV12 Zero-Copy** | **`2.52 ms`** *(media)* | `ID3D11VideoProcessor` su ring pool VRAM 8-slot (`zero_copy=true`, 0 copie PCIe) |
| **Encoding Hardware NVENC H.264 High Zero-Copy (1080p60 CBR)** | **`3.23 ms`** *(3.10–3.49 ms steady)* | Media Foundation Async MFT via `IMFDXGIDeviceManager`, High Profile, `QvS=50`, 0 B-frames |
| **Latenza Totale Pipeline Host (Cattura + Resize + NV12 + NVENC)** | **`5.75 ms`** | Intera pipeline 100% in VRAM GPU (`dxgi-d3d11-zerocopy`) |
| **Rendering Client Windows (DirectX 11 / DirectX 12 Zero-Copy)** | **`< 1 ms`** | `IDXGISwapChain1` (DX11) o `IDXGISwapChain3` Waitable 1-frame + `ALLOW_TEARING` + HLSL BT.709 (DX12), VSync ON/OFF |
| **Dimensione Wizard Windows (`Velox-Setup.exe`)** | **`~5.32 MB`** | Installer grafico unico Inno Setup 6 (scelta Username + `Velox.exe` compresso LZMA2 + Edge-KVM + `fx2` Resume + Modal Approvazione Direct2D + DX11/DX12 + Firewall LAN `LocalSubnet` Public/Private) |
| **Dimensione APK Android (`Velox-Android.apk`)** | **`~25 MB`** | ARM64-v8a nativo (`libvelox_core_ffi.so` via UniFFI con Aether Glass, Phone Link `t=0ms`, `★ Preferiti`, Gamepad + Giroscopio, `Camera2` Webcam, `Velox Drive`, Biometria, Android TV, AV1, 120 FPS, Mic Opus, E2E Relay `RLY1`), firmato `v0.26.0` / `versionCode 35` |
| **Qualità & Verifica automatica** | **`568+` test Rust + `10` JUnit OK** | `0` warning `clippy -D warnings` · CI GitHub Actions 3/3 verde (Node 24, Windows MSVC, Android API 35) · `0` warning Inno · `0` errori `lintDebug` · Audit Carbon High 3-Round `PASS` |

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

Nella pagina **[Releases](https://github.com/cosminministeri/velox/releases/latest)** trovi **solo 2 file** — niente `.zip`, niente `.bat`, niente script PowerShell:

- **`Velox-Setup.exe`** → per qualsiasi **PC Windows** (sia PC fisso da controllare sia portatile controllore)
- **`Velox-Android.apk`** → per qualsiasi **smartphone Android**

### 1. Windows (PC fisso e Portatile — Unico Wizard Guidato)
1. Scarica **`Velox-Setup.exe`** (`~5.05 MB`), fai doppio click e **scegli il tuo Username** nel wizard (il codice univoco `#XXXXX` viene generato automaticamente).
2. Il wizard fa **tutto automaticamente**:
   - installa `Velox.exe` in `C:\Program Files\Velox\Velox.exe` (aggiornando eventuali versioni precedenti senza riavvio e preservando il tuo `Username#XXXXX`),
   - installa e avvia **`VeloxService`** (`NT AUTHORITY\SYSTEM`, **Admin + UAC + Schermata di blocco + `Ctrl+Alt+Del`** permanenti),
   - configura le regole **Windows Firewall** (`UDP 47984/47986`, `TCP 47987`),
   - crea il collegamento **Velox** sul Desktop e la disinstallazione pulita in *Impostazioni Windows → App*,
   - apre subito Velox in **`● SYSTEM+UAC · Controllo totale`**.
3. Per aggiungere un amico clicca **`+ Aggiungi Amico`**, scrivi il suo tag **`Username#12345`** e premi **`Invia Richiesta`** — appena accetta, premi **`Avvia ▶`** sulla sua card!

### 2. Smartphone Android
1. Installa **`Velox-Android.apk`** (`v0.26.1`, `versionCode 36`) dalla Release (puoi installarlo direttamente sopra versioni precedenti compilate dallo stesso PC senza perdere Amici, Preferiti, Username#XXXXX, Chiave Personale o permessi).
2. **Per controllare il PC:** apri il tab **Connetti**, tocca **`+ Amico`** e scrivi il tag **`Username#12345`** del tuo PC (oppure tocca **`▶`** su una card già salvata), scegli qualità/codec (`Auto`/`Ultra 1440p`, `H.264`/`HEVC`) e premi **Connetti**.
3. **Per controllare il telefono dal PC (senza root):** apri il tab **Condividi**, salva la stessa **Chiave Personale** (o crea un invito Amico), abilita **Controllo Touch da PC** nelle impostazioni Accessibilità di Android e premi **Avvia Condivisione**.

### 3. Aggiornamenti In-App 1-Tap (Windows & Android)
- **Windows:** premi **`Aggiorna`** (o **`⬆ vX.Y.Z`** nella sidebar) per scaricare via P2P Tailscale/LAN (`:47987`) o direttamente **`Velox-Setup.exe`** da GitHub (con verifica **SHA-256 obbligatoria**) e aggiornare silenziosamente preservando sempre **`● SYSTEM+UAC`**.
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
| **File, Appunti, Tastiera, Monitor & Admin** | **`File`** (Bottom Sheet Ag-Sync: invia file/foto/progetti con Smart Exclude o sfoglia & scarica dal PC) · **`Appunti`** (1-tap sync testo & immagini PNG) · **`Tastiera`** 1-tap · **Multi-Monitor `M1/2`** · **Audio/Muto** · **Stats HUD** · **`Win+X`** · **`Ctrl+Alt+Del`** |

### Viewer Windows (`Velox.exe --viewer` / `velox-client.exe` — in finestra di default)
| Scorciatoia | Azione |
|---|---|
| **`⇄ File`** *(pillola in alto a sinistra)* o **`Ctrl + Shift + F`** | Apre **`File & Progetti (Ag-Sync)`**: **`INVIA → PC CONTROLLATO`** (Drag & Drop / File / Progetto con Smart Exclude) e **`SCARICA ← PC CONTROLLATO`** (click diretto su file o `↓` su cartelle di `Desktop`, `OneDrive / Desktop`, `Documenti`, `Download`, `D:\`..`Z:\` con auto-copia `CF_HDROP`!) |
| **`Ctrl + C` / `Ctrl + V`** *(Testo, Screenshot, File)* | Sincronizzazione istantanea bidirezionale tra PC locale e PC remoto (inclusi **screenshot PNG/DIB** e **file/cartelle `CF_HDROP`** in Esplora File!) |
| **`Ctrl + Shift + M`** *(o badge `V`)* | Apre/chiude l'**Overlay Menu nativo Direct2D** (Monitor, Qualità, Risoluzione, Audio Mute, VSync, Immersive, Relative Mouse, `File & Progetti`, `Ctrl+Alt+Del`) |
| **`Ctrl + Shift + L`** *(o `Alt + Click`)* | Attiva/disattiva **Puntatore Laser Co-op** / invia un ping luminoso sul PC controllato e sugli altri viewer (funziona anche in Solo Vista) |
| **`Ctrl + Shift + D`** | Cambia monitor remoto (**Multi-Monitor** live) |
| **`Ctrl + Shift + R`** | Attiva/disattiva **Relative Mouse** hardware (`WM_INPUT` + `ClipCursor`, per giochi FPS/3D e CAD) |
| **`Ctrl + Shift + I`** *(o `Ctrl+Alt+Shift+G`)* | Attiva/disattiva **Immersive Keys** (`[Keys: Remote]` / `[Keys: Local]`) |
| **`Win`, `Alt+Tab`, `Win+X`, `Ctrl+Shift+Esc`, `Alt+F4`** | Inoltrati direttamente al **PC remoto** mentre il viewer è in primo piano (`WH_KEYBOARD_LL`) |
| **`Ctrl + Alt + End`** | Invia **`Ctrl + Alt + Del`** (`SendSAS`) al PC remoto |
| **`Ctrl + Alt + 1 / 2 / 3`** | Cambia live il target bitrate ABR (`1` = 4G, `2` = Auto, `3` = Ultra; `AltGr` escluso) |
| **`Ctrl + Alt + Shift + Q`** | Chiude la finestra viewer rilasciando tutti i modificatori |
| **`F11`** | Attiva/disattiva schermo intero borderless (default: **in finestra**) |
| **`Ctrl + Alt + K`** | Forza un keyframe IDR istantaneo |
| **PC → Android** | Click/drag tradotti in gesture touch reali (`dispatchGesture`), tasto destro = *Indietro*, tasto centrale / shortcut = *Home / Recenti*, digitazione diretta via `TextInput` |

---

## Sicurezza & Privacy (Fortress v0.12.0)

- **Invisibilità totale su Internet (Pre-QUIC Stealth Blackhole + Zero UPnP):** UPnP è disattivato di default (`host_allow_public_wan = false`) così Velox non apre mai porte sul router; a livello socket `VeloxMuxUdpSocket` droppa silenziosamente (0 byte di risposta) qualsiasi datagramma UDP proveniente da IP WAN pubblici prima ancora del layer QUIC/TLS 1.3 (proteggendo sia Windows sia Android `Share Phone`).
- **Windows Firewall Zero-Exposure & Updater Tailscale-Only:** le regole Windows Firewall limitano `UDP 47984/47986` solo a `LocalSubnet` (`Private,Domain`) e `100.64.0.0/10` (`Tailscale`), eliminando qualsiasi regola `Profile=Any / Remote=Any`. Il server aggiornamenti P2P `TCP 47987` binda esclusivamente `<tailscale_ip>:47987` (mai `0.0.0.0`, chiuso su localhost e LAN).
- **Crittografia End-to-End obbligatoria & Certificate Pinning SHA-256:** tutto il traffico video, audio, input, file Ag-Sync e clipboard passa su **QUIC + TLS 1.3** (`rustls` + `ring`) con identità host **ECDSA P-256** generata localmente e pinning SHA-256 verificato in tempo costante (`subtle::ConstantTimeEq`).
- **Anti-Brute-Force Esponenziale + Anti-Botnet Globale + Blocco Chiave Personale da WAN:** lockout esponenziale per-IP (`30s → 2m → 10m → 30m → 60m`), blocco globale anti-botnet (`≥15` errori distribuiti in 5 min → 5 min lockout), delay anti-timing `150 ms`, divieto assoluto di usare la Chiave Personale da IP WAN pubblici e generatore 1-click **`Gen`** CSPRNG da **80 bit** (`XXXX-XXXX-XXXX-XXXX`).
- **Zero Account Cloud, Hardening `SYSTEM` & Audit Log:** nessuna telemetria, nessun server di terze parti. In modalità `VeloxService`, chiavi, segreti e `security_audit.log` risiedono in `C:\ProgramData\Velox` con Owner `Administrators`/`SYSTEM` e DACL blindate (`SetSecurityInfo` anti-TOCTOU su `host_key.der`, `access.key`, `friends.json`, `live_pin.secret`, `security_audit.log`, `updates\`), con blocco connessioni loopback QUIC anti-LPE e hosting opt-in attivo solo a Velox aperto. Su Android le app protette da `FLAG_SECURE` restano schermate dall'OS e `AppUpdater` valida SHA-256 + firma APK prima dell'installazione.

---

## Struttura Monorepo

```text
velox/
├── Cargo.toml                        # Workspace Rust (5 crate)
├── PROJECT_GRAPH.md                  # Mappa completa moduli, simboli e comandi
├── docs/assets/                      # Banner, icona e screenshot reali
├── installer/
│   └── velox.iss                     # Wizard grafico unico Windows (Inno Setup 6 -> Velox-Setup.exe)
├── scripts/
│   ├── build-android-ffi.ps1         # Compila libvelox_core_ffi.so (ARM64) + UniFFI Kotlin
│   ├── build-installer.ps1           # Compila Velox.exe + Velox-Setup.exe (Inno Setup 6)
│   └── install-host-elevated.ps1     # Script CLI opzionale dev/enterprise
├── crates/
│   ├── core/                         # Motore condiviso: QUIC/MoQ + BBR, Opus, ABR Queuing-Delay, STUN/UPnP, Friends, TLS 1.3
│   ├── core-ffi/                     # Bridge UniFFI 0.28 per Android (callback thread dedicati)
│   ├── host-windows/                 # Velox.exe (GPU Direct2D UI + VeloxService SYSTEM + --install-service + DXGI NV12 + NVENC + WASAPI + Updater P2P)
│   ├── client-windows/               # Viewer Windows hardware DirectX 11 / DirectX 12 NV12 + hook WH_KEYBOARD_LL (anche incorporato in Velox.exe)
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
# 1. Lint rigoroso & suite completa test Rust (536 test, inclusi GPU reale DX12, Velox Web WS, Dual-Stack IPv6, Cursore, Laser, WoL Multi-NIC, Amici Tag & Signaling)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 2. Compila eseguibili Windows Release + Wizard unico Velox-Setup.exe (Inno Setup 6)
.\scripts\build-installer.ps1 -Version 0.24.0

# 3. Oppure installa/aggiorna il servizio Windows SYSTEM+UAC direttamente da CLI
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
