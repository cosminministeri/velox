mod audio;
mod clipboard;
pub mod cloud_punch;
mod decode;
pub mod file_dialog;
mod gamepad;
mod i18n;
mod input_map;
mod overlay_d2d;
mod probe;
mod render_d3d11;
mod render_d3d12;
mod target;
mod window;

use std::collections::HashSet;
use std::ffi::OsString;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, Mutex, Once};
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;
use velox_core::abr::QualityProfile;
use velox_core::cloud_signaling::{
    parse_universal_connect_input, UniversalConnectTarget, DEFAULT_CLOUD_SIGNALING_URL,
};
use velox_core::i18n::{set_ui_language, UiLanguage};
use velox_core::file_sync::{
    ensure_no_reparse_in_path_chain, generate_transfer_id, handle_incoming_file_sync_stream,
    is_forbidden_sensitive_transfer_path, request_list_dir, request_pull_stream,
    request_pull_stream_legacy, scan_paths_for_transfer, scan_paths_for_transfer_with_filter,
    send_push_stream, send_push_stream_legacy, validate_safe_drop_paths, FileSyncError,
    FileTransferCancelToken, FileTransferDirection, FileTransferProgress, IncomingFileSyncConfig,
    PathAllowFilter, ProgressCallback, PushAck, ReceivedPullResult, ReceivedPushResult,
    ScannedBundle,
};
use velox_core::friends::{FriendEntry, FriendsStore};
use velox_core::packetizer::{packetize_frame, FrameReassembler, PacketizerError};
use velox_core::protocol::{
    decode_message, encode_message, validate_safe_http_url, AetherDeviceTelemetry, AetherDropKind,
    AetherDropMessage, AetherNetworkKind, AetherRezumeHandoff, AetherRezumeKind, AndroidAction,
    ChromaMode, ClipboardPayload, CodecId, ControlMessage, InputEvent, MediaKind, PlatformKind,
    ProtocolError, ResolutionRequestMode, SystemCommand, TouchPhase,
    AETHER_CONTROL_SCHEMA_VERSION,
};
use velox_core::security::{normalize_fingerprint, parse_extended_pairing_uri, SecurityError};
use velox_core::settings::GraphicsEngine;
use velox_core::transport::{
    ClientConnectOptions, ClientEvent, QuicClientSession, TransportError,
};
use velox_core::wol::normalize_mac_address;
use velox_core::{
    resolve_canonical_relay_token, CORE_VERSION, DEFAULT_PORT, MAX_DATAGRAM_PAYLOAD,
    PROTOCOL_VERSION, RELAY_TOKEN_LEN,
};
use velox_signaling::client::{punch_and_lookup_on_socket, register_peer};
use velox_signaling::protocol::{
    generate_auth_token, validate_peer_id, SignalingError, DEFAULT_SIGNALING_PORT,
};

use crate::audio::{AudioPlayer, MicCapturer};
use crate::clipboard::{
    encode_dib_to_clipboard_payload, prepare_remote_clipboard, MAX_CLIPBOARD_AUTO_PUSH_BYTES,
    MAX_CLIPBOARD_AUTO_PUSH_FILES,
};
use crate::decode::mf_hw::MfVideoDecoder;
use crate::file_dialog::default_client_receive_dir;
use crate::gamepad::GamepadManager;
use crate::i18n::{pick, tr};
use crate::overlay_d2d::OverlayResolutionChoice;
use crate::probe::{init_dpi_awareness, probe_capabilities};
use crate::target::{parse_target, TargetEndpoint, TargetParseError};
use crate::window::{
    run_viewer_window, FileSyncCommand, LiveClientSession, ViewerWindowConfig, WindowError,
    WindowHandle,
};

const SELF_TEST_FRAME_LEN: usize = 4096;
const SELF_TEST_FRAME_ID: u32 = 1;
const SELF_TEST_TIMESTAMP_US: u32 = 16_667;
const VIDEO_DECODE_QUEUE_CAP: usize = 8;
const KEYFRAME_RETRY_COOLDOWN: Duration = Duration::from_millis(500);
const DROP_KEYFRAME_COOLDOWN: Duration = Duration::from_millis(1000);
const MAX_CANDIDATE_ENDPOINTS: usize = 8;
const LAN_FAST_TIMEOUT: Duration = Duration::from_millis(2_500);
const TAILSCALE_FAST_TIMEOUT: Duration = Duration::from_millis(3_000);
const IPV6_DIRECT_FAST_TIMEOUT: Duration = Duration::from_millis(3_000);
const SIGNALING_TIMEOUT: Duration = Duration::from_secs(3);
const VIEWER_LOG_MAX_BYTES: u64 = 128 * 1024;
#[cfg(windows)]
const FRIENDS_FILENAME: &str = "friends.json";
#[cfg(windows)]
const PORTABLE_MARKER_FILENAME: &str = "velox.portable";
#[cfg(windows)]
const PORTABLE_DATA_DIRNAME: &str = "velox-data";
const MAX_WOL_PERSISTS_PER_SESSION: u8 = 4;
/// Auto-reconnect backoff schedule for transient Wi-Fi <-> 5G drops (4 attempts, ~15s max).
const RECONNECT_BACKOFF_SECS: [u64; 4] = [1, 2, 4, 6];

const USAGE: &str = "\
velox-client - Velox native Windows remote viewer client (PC->PC & PC->Android)

USAGE:
    velox-client [OPTIONS]

OPTIONS:
    --check                       Run GPU/Media Foundation probe and protocol self-test (default)
    --connect <host[:port]>       Connect to a remote Windows PC or Android Phone host
    --endpoints <ep1,ep2,...>     Ordered comma-separated fallback endpoints (max 8; LAN tried first)
    --signaling <host[:port]>     Optional P2P signaling server (default port: 47985)
    --peer-id <VLX-XXXX-XXXX>     Remote Velox peer ID for P2P UDP hole-punching via signaling
    --cloud-url <https://...>     Cloud Signaling base URL for global STUN hole-punching
    --cloud-from-id <VLX-XXXX-XXXX>
                                  Local Velox ID for Cloud Signaling STUN hole-punching
    --cloud-target-id <VLX-XXXX-XXXX>
                                  Remote host Velox ID for Cloud Signaling STUN hole-punching
    --pair <velox://pair|qr?...>  Connect using a Velox pairing or QR URI
    --pin <XXXX-XXXX>             Pairing code for host authentication
    --fp <64hex>                  Expected host TLS 1.3 SHA-256 certificate fingerprint
    --codec <h264|hevc|av1>       Preferred video codec (default: h264)
    --profile <auto|cellular|balanced|ultra|ultra120>
                                  Adaptive bitrate & resolution profile (default: auto)
    --chroma <420|444>            Chroma subsampling mode: 420 (default) or 444 sharp text
    --privacy-mode                Blank remote Windows host screen during session (default: off)
    --relay <host:port>           Optional E2E UDP relay fallback (or primary when no direct target)
    --relay-token <token|pass>    128-bit hex relay token or passphrase (or set VELOX_RELAY_TOKEN)
    --fullscreen                  Start in borderless fullscreen (default: windowed; F11 toggles)
    --renderer <d3d11|d3d12>      Graphics engine: DirectX 11 (default) or DirectX 12 native
    --vsync                       Enable DirectX VSync presentation (default: off for lowest latency)
    --no-immersive                Disable Windows system-key capture (Win/Alt+Tab) by default
    --no-overlay                  Hide the discreet top-left V overlay button (Ctrl+Shift+M still opens menu)
    --no-hud                      Disable live telemetry stats in the window titlebar
    --relative-mouse              Enable Raw Input relative mouse mode for 3D/FPS apps by default
    --fec                         Enable opt-in Reed-Solomon FEC video datagrams (default: off, pure MoQ)
    --no-fec                      Disable Reed-Solomon FEC video packet protection (default)
    --resolution-mode <keep|match|1080p|1440p>
                                  Optional host display resolution mode requested upon connect (default: keep)
    --lang <it|en>                UI language: Italian (it) or English (en) (alias: --language)
    --no-audio                    Disable WASAPI remote audio playback
    --dry-run                     Validate target/options and probe locally without connecting
    -h, --help                    Print this help message and exit";

#[cfg(windows)]
#[repr(C)]
struct WinSystemPowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetSystemPowerStatus(lp_system_power_status: *mut WinSystemPowerStatus) -> i32;
}

/// Reads laptop battery percentage & charging flag via `kernel32!GetSystemPowerStatus`.
/// Returns `(None, false)` on desktop PCs without a system battery or on non-Windows targets.
fn read_local_power_telemetry() -> (Option<u8>, bool) {
    #[cfg(windows)]
    {
        let mut status = WinSystemPowerStatus {
            ac_line_status: 255,
            battery_flag: 255,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: u32::MAX,
            battery_full_life_time: u32::MAX,
        };
        // SAFETY: `status` is a properly initialized `SYSTEM_POWER_STATUS` output buffer.
        if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
            return (None, false);
        }
        let no_battery = (status.battery_flag & 0x80) != 0 || status.battery_flag == 0xFF;
        if no_battery || status.battery_life_percent > 100 {
            return (None, false);
        }
        let charging = (status.battery_flag & 0x08) != 0 || status.ac_line_status == 1;
        (Some(status.battery_life_percent), charging)
    }
    #[cfg(not(windows))]
    {
        (None, false)
    }
}

/// Classifies an optional target host literal into an [`AetherNetworkKind`] hint (`Lan`,
/// `Tailscale`, or `Unknown` for WAN/hostname) for periodic `TelemetryV2` snapshots.
fn classify_client_network_kind_host(host: Option<&str>) -> AetherNetworkKind {
    let Some(raw) = host else {
        return AetherNetworkKind::Unknown;
    };
    let trimmed = raw.trim().trim_start_matches('[').trim_end_matches(']');
    let Ok(ip) = trimmed.parse::<std::net::IpAddr>() else {
        return AetherNetworkKind::Unknown;
    };
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            if a == 100 && (64..=127).contains(&b) {
                AetherNetworkKind::Tailscale
            } else if v4.is_private() || v4.is_loopback() || v4.is_link_local() {
                AetherNetworkKind::Lan
            } else {
                AetherNetworkKind::Unknown
            }
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                let [a, b, ..] = v4.octets();
                if a == 100 && (64..=127).contains(&b) {
                    AetherNetworkKind::Tailscale
                } else if v4.is_private() || v4.is_loopback() || v4.is_link_local() {
                    AetherNetworkKind::Lan
                } else {
                    AetherNetworkKind::Unknown
                }
            } else if v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local() {
                AetherNetworkKind::Lan
            } else {
                AetherNetworkKind::Unknown
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResolutionCliMode {
    Keep,
    Match,
    P1080,
    P1440,
}

impl ResolutionCliMode {
    fn to_protocol_mode(self, client_w: i32, client_h: i32) -> Option<ResolutionRequestMode> {
        match self {
            Self::Keep => None,
            Self::Match => {
                let width = if client_w > 0 {
                    client_w.clamp(640, 7680) as u16
                } else {
                    1920
                };
                let height = if client_h > 0 {
                    client_h.clamp(480, 4320) as u16
                } else {
                    1080
                };
                Some(ResolutionRequestMode::MatchClient { width, height })
            }
            Self::P1080 => Some(ResolutionRequestMode::Fixed {
                width: 1920,
                height: 1080,
            }),
            Self::P1440 => Some(ResolutionRequestMode::Fixed {
                width: 2560,
                height: 1440,
            }),
        }
    }

    const fn to_overlay_choice(self) -> OverlayResolutionChoice {
        match self {
            Self::Keep | Self::P1440 => OverlayResolutionChoice::KeepHost,
            Self::Match => OverlayResolutionChoice::MatchClient,
            Self::P1080 => OverlayResolutionChoice::Fixed1080p,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ConnectOptions {
    endpoint: Option<TargetEndpoint>,
    endpoints: Vec<TargetEndpoint>,
    signaling: Option<TargetEndpoint>,
    peer_id: Option<String>,
    cloud_url: Option<String>,
    cloud_from_id: Option<String>,
    cloud_target_id: Option<String>,
    relay: Option<TargetEndpoint>,
    relay_token: Option<String>,
    pairing_code: Option<String>,
    cert_sha256: Option<String>,
    preferred_codec: CodecId,
    profile: QualityProfile,
    chroma_mode: ChromaMode,
    privacy_mode: bool,
    enable_audio: bool,
    /// Must remain `false` by default (Velox opens windowed!).
    fullscreen: bool,
    graphics_engine: GraphicsEngine,
    vsync: bool,
    immersive: bool,
    show_overlay_button: bool,
    show_stats_hud: bool,
    relative_mouse: bool,
    fec_enabled: bool,
    resolution_mode: ResolutionCliMode,
    language: Option<UiLanguage>,
    dry_run: bool,
}

#[cfg(test)]
impl ConnectOptions {
    fn from_endpoint(endpoint: TargetEndpoint) -> Self {
        Self {
            endpoint: Some(endpoint),
            endpoints: Vec::new(),
            signaling: None,
            peer_id: None,
            cloud_url: None,
            cloud_from_id: None,
            cloud_target_id: None,
            relay: None,
            relay_token: None,
            pairing_code: None,
            cert_sha256: None,
            preferred_codec: CodecId::H264,
            profile: QualityProfile::Auto,
            chroma_mode: ChromaMode::Standard420,
            privacy_mode: false,
            enable_audio: true,
            fullscreen: false,
            graphics_engine: GraphicsEngine::DirectX11,
            vsync: false,
            immersive: true,
            show_overlay_button: true,
            show_stats_hud: true,
            relative_mouse: false,
            fec_enabled: false,
            resolution_mode: ResolutionCliMode::Keep,
            language: None,
            dry_run: false,
        }
    }

    const fn is_windowed_default(&self) -> bool {
        !self.fullscreen
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RunMode {
    Default,
    Check,
    Connect(Box<ConnectOptions>),
    Help,
}

impl RunMode {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Check => "check",
            Self::Connect(_) => "connect",
            Self::Help => "help",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SelfTestSummary {
    fragments: usize,
    control_messages: usize,
    input_events: usize,
}

#[derive(Debug, Error)]
enum ClientError {
    #[error(
        "unknown CLI argument: {0} (run with --help to view supported options)"
    )]
    UnknownArgument(String),
    #[error("--connect requires a <host[:port]> target argument")]
    MissingConnectTarget,
    #[error("missing value for CLI option: {0}")]
    MissingOptionValue(&'static str),
    #[error("--connect target argument is not valid UTF-8")]
    InvalidTargetEncoding,
    #[error("invalid CLI option encoding for {0}")]
    InvalidOptionEncoding(&'static str),
    #[error("cannot specify both --connect and --pair")]
    ConflictingTarget,
    #[error("invalid connect target: {0}")]
    InvalidTarget(#[from] TargetParseError),
    #[error("invalid --endpoints list: {0}")]
    InvalidEndpoints(&'static str),
    #[error("too many --endpoints candidates ({count}); maximum allowed is {max}")]
    TooManyEndpoints { count: usize, max: usize },
    #[error("P2P signaling error: {0}")]
    Signaling(#[from] SignalingError),
    #[error("invalid cloud signaling option: {0}")]
    InvalidCloudOption(String),
    #[error("cloud STUN hole-punching error: {0}")]
    CloudPunch(String),
    #[error(
        "{}",
        tr(
            "NAT simmetrico rilevato (4G/CGNAT o router restrittivo): la connessione diretta è bloccata dalla rete. Usa Tailscale oppure configura un Server Relay UDP nelle Impostazioni."
        )
    )]
    SymmetricNatBlocked,
    #[error("invalid pairing URI or fingerprint: {0}")]
    Security(#[from] SecurityError),
    #[error("invalid --pin value (must be non-empty without control characters)")]
    InvalidPin,
    #[error("invalid --codec value '{0}' (expected: h264, hevc, or av1)")]
    InvalidCodec(String),
    #[error("invalid --profile value '{0}' (expected: auto, cellular, balanced, ultra, or ultra120)")]
    InvalidProfile(String),
    #[error("invalid --chroma value '{0}' (expected: 420 or 444)")]
    InvalidChromaMode(String),
    #[error("invalid UDP relay option: {0}")]
    InvalidRelayOption(String),
    #[error("invalid --resolution-mode value '{0}' (expected: keep, match, 1080p, or 1440p)")]
    InvalidResolutionMode(String),
    #[error("invalid --lang/--language value '{0}' (expected: it or en)")]
    InvalidLanguage(String),
    #[error("packetizer self-test failed: {0}")]
    Packetizer(#[from] PacketizerError),
    #[error("protocol self-test failed: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("self-test verification failed: {0}")]
    SelfTestMismatch(&'static str),
    #[error("failed to initialize async runtime: {0}")]
    Runtime(String),
    #[error("failed to resolve target '{target}': {detail}")]
    Resolve { target: String, detail: String },
    #[error("QUIC transport error: {0}")]
    Transport(#[from] TransportError),
    #[error("viewer window error: {0}")]
    Window(#[from] WindowError),
}

fn viewer_log_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .map(|p| p.join("AppData").join("Local"))
        });
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_STATE_HOME")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty());

    base.map(|dir| dir.join("Velox").join("velox-viewer.log"))
}

fn rotated_log_backup_path(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".1");
    PathBuf::from(backup)
}

fn is_symlink_or_reparse_point(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if (meta.file_attributes() & 0x0400) != 0 {
            return true;
        }
    }
    false
}

fn open_log_file_no_reparse(
    path: &Path,
    create: bool,
    append: bool,
    truncate: bool,
) -> Option<std::fs::File> {
    if is_symlink_or_reparse_point(path) {
        return None;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(create);
    if append {
        opts.append(true);
    }
    if truncate {
        opts.truncate(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        // FILE_FLAG_OPEN_REPARSE_POINT: never follow a symlink/junction when running elevated.
        opts.custom_flags(0x0020_0000);
    }
    let file = opts.open(path).ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if let Ok(meta) = file.metadata() {
            if (meta.file_attributes() & 0x0400) != 0 {
                return None;
            }
        }
    }
    Some(file)
}

struct RotatingLogFile {
    path: PathBuf,
    max_bytes: u64,
    written_bytes: u64,
    file: Option<std::fs::File>,
}

impl RotatingLogFile {
    fn open(path: PathBuf, max_bytes: u64) -> Option<Self> {
        if let Some(parent) = path.parent() {
            if is_symlink_or_reparse_point(parent) {
                return None;
            }
            if std::fs::create_dir_all(parent).is_err() {
                return None;
            }
            if is_symlink_or_reparse_point(parent) {
                return None;
            }
        }
        let backup = rotated_log_backup_path(&path);
        if is_symlink_or_reparse_point(&path) || is_symlink_or_reparse_point(&backup) {
            return None;
        }
        if max_bytes > 0 {
            if let Ok(meta) = std::fs::symlink_metadata(&path) {
                if meta.len() >= max_bytes {
                    let _ = std::fs::remove_file(&backup);
                    if std::fs::rename(&path, &backup).is_err() {
                        let _ = open_log_file_no_reparse(&path, false, false, true);
                    }
                }
            }
        }
        let file = open_log_file_no_reparse(&path, true, true, false)?;
        let written_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        Some(Self {
            path,
            max_bytes,
            written_bytes,
            file: Some(file),
        })
    }

    fn rotate_in_place(&mut self) -> bool {
        self.file = None;
        let backup = rotated_log_backup_path(&self.path);
        if self
            .path
            .parent()
            .is_some_and(is_symlink_or_reparse_point)
            || is_symlink_or_reparse_point(&self.path)
            || is_symlink_or_reparse_point(&backup)
        {
            return false;
        }
        let _ = std::fs::remove_file(&backup);
        if std::fs::rename(&self.path, &backup).is_err() {
            // If a second viewer window holds velox-viewer.log, truncate in place and keep logging.
            if let Some(file) = open_log_file_no_reparse(&self.path, true, false, true) {
                self.written_bytes = 0;
                self.file = Some(file);
                return true;
            }
            return false;
        }
        match open_log_file_no_reparse(&self.path, true, true, false) {
            Some(file) => {
                self.written_bytes = 0;
                self.file = Some(file);
                true
            }
            None => false,
        }
    }

    fn write_chunk(&mut self, buf: &[u8]) {
        use std::io::Write as _;
        if buf.is_empty() || self.max_bytes == 0 {
            return;
        }
        let chunk_len = buf.len() as u64;
        if self.written_bytes.saturating_add(chunk_len) > self.max_bytes && !self.rotate_in_place()
        {
            return;
        }
        if chunk_len > self.max_bytes {
            return;
        }
        if let Some(ref mut f) = self.file {
            if f.write_all(buf).is_ok() {
                self.written_bytes = self.written_bytes.saturating_add(chunk_len);
            }
        }
    }

    fn flush(&mut self) {
        use std::io::Write as _;
        if let Some(ref mut f) = self.file {
            let _ = f.flush();
        }
    }
}

#[derive(Clone)]
struct ViewerLogMakeWriter {
    log_file: Option<Arc<Mutex<RotatingLogFile>>>,
}

struct ViewerTeeWriter {
    log_file: Option<Arc<Mutex<RotatingLogFile>>>,
}

impl std::io::Write for ViewerTeeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        if let Some(ref log) = self.log_file {
            if let Ok(mut guard) = log.lock() {
                guard.write_chunk(buf);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        if let Some(ref log) = self.log_file {
            if let Ok(mut guard) = log.lock() {
                guard.flush();
            }
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for ViewerLogMakeWriter {
    type Writer = ViewerTeeWriter;

    fn make_writer(&'a self) -> Self::Writer {
        ViewerTeeWriter {
            log_file: self.log_file.clone(),
        }
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Self::Writer {
        let persist = matches!(
            *meta.level(),
            tracing::Level::ERROR | tracing::Level::WARN | tracing::Level::INFO
        );
        ViewerTeeWriter {
            log_file: if persist { self.log_file.clone() } else { None },
        }
    }
}

fn init_tracing() {
    static TRACING_INIT: Once = Once::new();
    TRACING_INIT.call_once(|| {
        let env_filter =
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
        let log_file = if cfg!(test) {
            None
        } else {
            viewer_log_path()
                .and_then(|path| RotatingLogFile::open(path, VIEWER_LOG_MAX_BYTES))
                .map(|rot| Arc::new(Mutex::new(rot)))
        };
        let make_writer = ViewerLogMakeWriter { log_file };
        let _ = tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .with_ansi(false)
            .with_writer(make_writer)
            .try_init();
    });
}

fn print_usage() {
    println!("{USAGE}");
}

fn parse_codec_arg(raw: &str) -> Result<CodecId, ClientError> {
    match CodecId::parse_str(raw) {
        Some(codec) if codec.is_video() => Ok(codec),
        _ => Err(ClientError::InvalidCodec(raw.to_owned())),
    }
}

fn parse_profile_arg(raw: &str) -> Result<QualityProfile, ClientError> {
    if let Some(profile) = QualityProfile::parse_str(raw) {
        return Ok(profile);
    }
    match raw.trim().to_ascii_lowercase().as_str() {
        "cellular-low" | "low" | "5g" => Ok(QualityProfile::CellularLow),
        "lan-ultra" | "lan" => Ok(QualityProfile::LanUltra),
        "ultra-120" | "120hz" => Ok(QualityProfile::Ultra120),
        _ => Err(ClientError::InvalidProfile(raw.to_owned())),
    }
}

fn parse_chroma_arg(raw: &str) -> Result<ChromaMode, ClientError> {
    ChromaMode::parse_str(raw).ok_or_else(|| ClientError::InvalidChromaMode(raw.to_owned()))
}

fn parse_relay_token_arg(raw: &str) -> Result<String, ClientError> {
    if raw.chars().any(char::is_control) {
        return Err(ClientError::InvalidRelayOption(
            "relay token must not contain control characters".to_owned(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ClientError::InvalidRelayOption(
            "relay token must not be empty".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn parse_resolution_mode_arg(raw: &str) -> Result<ResolutionCliMode, ClientError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "keep" | "host" => Ok(ResolutionCliMode::Keep),
        "match" | "client" | "adapt" => Ok(ResolutionCliMode::Match),
        "1080p" | "1920x1080" => Ok(ResolutionCliMode::P1080),
        "1440p" | "2560x1440" => Ok(ResolutionCliMode::P1440),
        _ => Err(ClientError::InvalidResolutionMode(raw.to_owned())),
    }
}

fn parse_language_arg(raw: &str) -> Result<UiLanguage, ClientError> {
    UiLanguage::parse_str(raw).ok_or_else(|| ClientError::InvalidLanguage(raw.to_owned()))
}

fn extract_language_hint(args: &[OsString]) -> Option<UiLanguage> {
    let mut iter = args.iter().skip(1);
    let mut found = None;
    while let Some(arg_os) = iter.next() {
        let Some(arg) = arg_os.to_str() else {
            continue;
        };
        if arg == "--lang" || arg == "--language" {
            if let Some(raw) = iter.next().and_then(|v| v.to_str()) {
                if let Some(lang) = UiLanguage::parse_str(raw) {
                    found = Some(lang);
                }
            }
        } else if let Some(raw) = arg
            .strip_prefix("--lang=")
            .or_else(|| arg.strip_prefix("--language="))
        {
            if let Some(lang) = UiLanguage::parse_str(raw) {
                found = Some(lang);
            }
        }
    }
    found
}

fn validate_pin(raw: &str) -> Result<String, ClientError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.chars().any(char::is_control)
    {
        return Err(ClientError::InvalidPin);
    }
    Ok(trimmed.to_owned())
}

fn parse_endpoints_arg(raw: &str) -> Result<(usize, Vec<TargetEndpoint>), ClientError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ClientError::InvalidEndpoints(
            "--endpoints list must not be empty",
        ));
    }
    let parts: Vec<&str> = trimmed.split(',').collect();
    if parts.len() > MAX_CANDIDATE_ENDPOINTS {
        return Err(ClientError::TooManyEndpoints {
            count: parts.len(),
            max: MAX_CANDIDATE_ENDPOINTS,
        });
    }
    let mut parsed = Vec::with_capacity(parts.len());
    for part in &parts {
        let ep = parse_target(part, DEFAULT_PORT)?;
        if !parsed.contains(&ep) {
            parsed.push(ep);
        }
    }
    Ok((parts.len(), parsed))
}

fn parse_peer_id_arg(raw: &str) -> Result<String, ClientError> {
    let trimmed = raw.trim();
    validate_peer_id(trimmed)?;
    Ok(trimmed.to_owned())
}

fn has_prefix_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn apply_pair_uri_arg(
    raw: &str,
    endpoint: &mut Option<TargetEndpoint>,
    endpoints: &mut Vec<TargetEndpoint>,
    cert_sha256: &mut Option<String>,
    pairing_code: &mut Option<String>,
    cloud_target_id: &mut Option<String>,
) -> Result<(), ClientError> {
    if endpoint.is_some() {
        return Err(ClientError::ConflictingTarget);
    }
    if raw.chars().any(char::is_control) {
        return Err(ClientError::Security(SecurityError::InvalidPairingUri(
            "pairing URI contains control characters".to_owned(),
        )));
    }
    let trimmed = raw.trim();
    if has_prefix_ignore_ascii_case(trimmed, "velox://pair?") {
        let ext = parse_extended_pairing_uri(trimmed)?;
        let mut candidates: Vec<TargetEndpoint> = Vec::with_capacity(4);
        let mut push_unique = |ep: TargetEndpoint| {
            if !candidates.contains(&ep) {
                candidates.push(ep);
            }
        };

        if let Some(ref lan) = ext.lan_ip {
            if let Ok(parsed_ep) = parse_target(lan, ext.base.port) {
                push_unique(TargetEndpoint {
                    host: parsed_ep.host,
                    port: ext.base.port,
                });
            }
        }
        if let Some(ref ts) = ext.tailscale_ip {
            if let Ok(parsed_ep) = parse_target(ts, ext.base.port) {
                push_unique(TargetEndpoint {
                    host: parsed_ep.host,
                    port: ext.base.port,
                });
            }
        }
        if let Some(ref pub_ep) = ext.public_endpoint {
            if let Ok(parsed_ep) = parse_target(pub_ep, ext.base.port) {
                push_unique(parsed_ep);
            }
        }
        let base_ep = parse_target(&ext.base.host, ext.base.port)?;
        push_unique(TargetEndpoint {
            host: base_ep.host,
            port: ext.base.port,
        });

        // Order LAN candidates first, then Tailscale, then Public/WAN while keeping
        // relative order within each tier.
        candidates.sort_by_key(|ep| {
            if is_lan_host(&ep.host) {
                0u8
            } else if is_tailscale_host(&ep.host) {
                1u8
            } else {
                2u8
            }
        });

        let mut cand_iter = candidates.into_iter();
        if let Some(primary) = cand_iter.next() {
            endpoints.retain(|e| e != &primary);
            *endpoint = Some(primary);
        }
        for ep in cand_iter {
            if endpoint.as_ref() != Some(&ep)
                && !endpoints.contains(&ep)
                && endpoints.len() < MAX_CANDIDATE_ENDPOINTS
            {
                endpoints.push(ep);
            }
        }

        if cert_sha256.is_none() {
            *cert_sha256 = Some(ext.base.cert_sha256);
        }
        if pairing_code.is_none() {
            *pairing_code = Some(ext.base.pairing_code);
        }
        if cloud_target_id.is_none() {
            if let Some(ref vid) = ext.velox_id {
                if cloud_punch::is_valid_velox_id(vid) {
                    *cloud_target_id = Some(vid.to_ascii_uppercase());
                }
            }
        }
        return Ok(());
    }

    let parsed = parse_universal_connect_input(trimmed)
        .map_err(|err| ClientError::Security(SecurityError::InvalidPairingUri(err)))?;
    match parsed {
        UniversalConnectTarget::QrUri(qr) => {
            if let Some(ref lan) = qr.lan_ip {
                let parsed_ep = parse_target(lan, qr.port)?;
                *endpoint = Some(TargetEndpoint {
                    host: parsed_ep.host,
                    port: qr.port,
                });
            }
            if let Some(ref ts) = qr.tailscale_ip {
                let parsed_ep = parse_target(ts, qr.port)?;
                let ts_ep = TargetEndpoint {
                    host: parsed_ep.host,
                    port: qr.port,
                };
                if endpoint.is_none() {
                    *endpoint = Some(ts_ep);
                } else if endpoint.as_ref() != Some(&ts_ep)
                    && !endpoints.contains(&ts_ep)
                    && endpoints.len() < MAX_CANDIDATE_ENDPOINTS
                {
                    endpoints.push(ts_ep);
                }
            }
            if cert_sha256.is_none() {
                *cert_sha256 = Some(normalize_fingerprint(&qr.cert_sha256)?);
            }
            if cloud_target_id.is_none() && cloud_punch::is_valid_velox_id(&qr.velox_id) {
                *cloud_target_id = Some(qr.velox_id.to_ascii_uppercase());
            }
            Ok(())
        }
        UniversalConnectTarget::PairUri(_)
        | UniversalConnectTarget::FriendCode(_)
        | UniversalConnectTarget::AccessCode(_) => Err(ClientError::Security(
            SecurityError::InvalidPairingUri("expected velox://pair or velox://qr URI".to_owned()),
        )),
    }
}

fn take_opt_str<I>(
    iter: &mut I,
    flag: &'static str,
    missing_is_connect_target: bool,
) -> Result<String, ClientError>
where
    I: Iterator<Item = OsString>,
{
    let val = iter.next().ok_or(if missing_is_connect_target {
        ClientError::MissingConnectTarget
    } else {
        ClientError::MissingOptionValue(flag)
    })?;
    val.to_str()
        .map(ToOwned::to_owned)
        .ok_or(if missing_is_connect_target {
            ClientError::InvalidTargetEncoding
        } else {
            ClientError::InvalidOptionEncoding(flag)
        })
}

fn parse_args<I, S>(args: I) -> Result<RunMode, ClientError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().skip(1).map(Into::into);
    let Some(first) = iter.next() else {
        return Ok(RunMode::Default);
    };

    let Some(first_str) = first.to_str() else {
        return Err(ClientError::UnknownArgument(
            first.to_string_lossy().into_owned(),
        ));
    };

    let mut endpoint: Option<TargetEndpoint> = None;
    let mut endpoints: Vec<TargetEndpoint> = Vec::new();
    let mut raw_endpoints_count: usize = 0;
    let mut signaling: Option<TargetEndpoint> = None;
    let mut peer_id: Option<String> = None;
    let mut cloud_url: Option<String> = None;
    let mut cloud_from_id: Option<String> = None;
    let mut cloud_target_id: Option<String> = None;
    let mut relay: Option<TargetEndpoint> = None;
    let mut relay_token: Option<String> = None;
    let mut pairing_code: Option<String> = None;
    let mut cert_sha256: Option<String> = None;
    let mut preferred_codec = CodecId::H264;
    let mut profile = QualityProfile::Auto;
    let mut chroma_mode = ChromaMode::Standard420;
    let mut privacy_mode = false;
    let mut enable_audio = true;
    let mut fullscreen = false;
    let mut graphics_engine = GraphicsEngine::DirectX11;
    let mut vsync = false;
    let mut immersive = true;
    let mut show_overlay_button = true;
    let mut show_stats_hud = true;
    let mut relative_mouse = false;
    let mut fec_enabled = false;
    let mut resolution_mode = ResolutionCliMode::Keep;
    let mut language: Option<UiLanguage> = None;
    let mut dry_run = false;
    let mut check_requested = false;
    let mut help_requested = false;
    let mut has_non_mode_connect_flag = false;

    let _ = first_str;
    let mut current = Some(first);
    while let Some(arg_os) = current.take().or_else(|| iter.next()) {
        let Some(arg) = arg_os.to_str() else {
            return Err(ClientError::UnknownArgument(
                arg_os.to_string_lossy().into_owned(),
            ));
        };

        if arg == "--check" {
            if help_requested || has_non_mode_connect_flag || check_requested {
                return Err(ClientError::UnknownArgument(arg.to_owned()));
            }
            check_requested = true;
            continue;
        } else if arg == "-h" || arg == "--help" {
            if check_requested || has_non_mode_connect_flag || help_requested {
                return Err(ClientError::UnknownArgument(arg.to_owned()));
            }
            help_requested = true;
            continue;
        } else if arg == "--lang" {
            let raw = take_opt_str(&mut iter, "--lang", false)?;
            language = Some(parse_language_arg(&raw)?);
            continue;
        } else if let Some(raw) = arg.strip_prefix("--lang=") {
            language = Some(parse_language_arg(raw)?);
            continue;
        } else if arg == "--language" {
            let raw = take_opt_str(&mut iter, "--language", false)?;
            language = Some(parse_language_arg(&raw)?);
            continue;
        } else if let Some(raw) = arg.strip_prefix("--language=") {
            language = Some(parse_language_arg(raw)?);
            continue;
        }

        if check_requested || help_requested {
            return Err(ClientError::UnknownArgument(arg.to_owned()));
        }
        has_non_mode_connect_flag = true;

        if arg == "--connect" {
            if endpoint.is_some() {
                return Err(ClientError::ConflictingTarget);
            }
            let raw = take_opt_str(&mut iter, "--connect", true)?;
            endpoint = Some(parse_target(&raw, DEFAULT_PORT)?);
        } else if let Some(raw) = arg.strip_prefix("--connect=") {
            if endpoint.is_some() {
                return Err(ClientError::ConflictingTarget);
            }
            endpoint = Some(parse_target(raw, DEFAULT_PORT)?);
        } else if arg == "--endpoints" {
            let raw = take_opt_str(&mut iter, "--endpoints", false)?;
            let (raw_count, batch) = parse_endpoints_arg(&raw)?;
            raw_endpoints_count = raw_endpoints_count.saturating_add(raw_count);
            if raw_endpoints_count > MAX_CANDIDATE_ENDPOINTS {
                return Err(ClientError::TooManyEndpoints {
                    count: raw_endpoints_count,
                    max: MAX_CANDIDATE_ENDPOINTS,
                });
            }
            for ep in batch {
                if !endpoints.contains(&ep) {
                    endpoints.push(ep);
                }
            }
        } else if let Some(raw) = arg.strip_prefix("--endpoints=") {
            let (raw_count, batch) = parse_endpoints_arg(raw)?;
            raw_endpoints_count = raw_endpoints_count.saturating_add(raw_count);
            if raw_endpoints_count > MAX_CANDIDATE_ENDPOINTS {
                return Err(ClientError::TooManyEndpoints {
                    count: raw_endpoints_count,
                    max: MAX_CANDIDATE_ENDPOINTS,
                });
            }
            for ep in batch {
                if !endpoints.contains(&ep) {
                    endpoints.push(ep);
                }
            }
        } else if arg == "--signaling" {
            let raw = take_opt_str(&mut iter, "--signaling", false)?;
            signaling = Some(parse_target(&raw, DEFAULT_SIGNALING_PORT)?);
        } else if let Some(raw) = arg.strip_prefix("--signaling=") {
            signaling = Some(parse_target(raw, DEFAULT_SIGNALING_PORT)?);
        } else if arg == "--peer-id" {
            let raw = take_opt_str(&mut iter, "--peer-id", false)?;
            peer_id = Some(parse_peer_id_arg(&raw)?);
        } else if let Some(raw) = arg.strip_prefix("--peer-id=") {
            peer_id = Some(parse_peer_id_arg(raw)?);
        } else if arg == "--cloud-url" {
            let raw = take_opt_str(&mut iter, "--cloud-url", false)?;
            cloud_url = Some(
                cloud_punch::validate_cloud_base_url(&raw)
                    .map_err(ClientError::InvalidCloudOption)?,
            );
        } else if let Some(raw) = arg.strip_prefix("--cloud-url=") {
            cloud_url = Some(
                cloud_punch::validate_cloud_base_url(raw)
                    .map_err(ClientError::InvalidCloudOption)?,
            );
        } else if arg == "--cloud-from-id" {
            let raw = take_opt_str(&mut iter, "--cloud-from-id", false)?;
            cloud_from_id = Some(
                cloud_punch::normalize_velox_id(&raw)
                    .map_err(ClientError::InvalidCloudOption)?,
            );
        } else if let Some(raw) = arg.strip_prefix("--cloud-from-id=") {
            cloud_from_id = Some(
                cloud_punch::normalize_velox_id(raw)
                    .map_err(ClientError::InvalidCloudOption)?,
            );
        } else if arg == "--cloud-target-id" {
            let raw = take_opt_str(&mut iter, "--cloud-target-id", false)?;
            cloud_target_id = Some(
                cloud_punch::normalize_velox_id(&raw)
                    .map_err(ClientError::InvalidCloudOption)?,
            );
        } else if let Some(raw) = arg.strip_prefix("--cloud-target-id=") {
            cloud_target_id = Some(
                cloud_punch::normalize_velox_id(raw)
                    .map_err(ClientError::InvalidCloudOption)?,
            );
        } else if arg == "--pair" {
            let raw = take_opt_str(&mut iter, "--pair", false)?;
            apply_pair_uri_arg(
                &raw,
                &mut endpoint,
                &mut endpoints,
                &mut cert_sha256,
                &mut pairing_code,
                &mut cloud_target_id,
            )?;
        } else if let Some(raw) = arg.strip_prefix("--pair=") {
            apply_pair_uri_arg(
                raw,
                &mut endpoint,
                &mut endpoints,
                &mut cert_sha256,
                &mut pairing_code,
                &mut cloud_target_id,
            )?;
        } else if arg == "--pin" {
            let raw = take_opt_str(&mut iter, "--pin", false)?;
            pairing_code = Some(validate_pin(&raw)?);
        } else if let Some(raw) = arg.strip_prefix("--pin=") {
            pairing_code = Some(validate_pin(raw)?);
        } else if arg == "--fp" {
            let raw = take_opt_str(&mut iter, "--fp", false)?;
            cert_sha256 = Some(normalize_fingerprint(&raw)?);
        } else if let Some(raw) = arg.strip_prefix("--fp=") {
            cert_sha256 = Some(normalize_fingerprint(raw)?);
        } else if arg == "--codec" {
            let raw = take_opt_str(&mut iter, "--codec", false)?;
            preferred_codec = parse_codec_arg(&raw)?;
        } else if let Some(raw) = arg.strip_prefix("--codec=") {
            preferred_codec = parse_codec_arg(raw)?;
        } else if arg == "--profile" {
            let raw = take_opt_str(&mut iter, "--profile", false)?;
            profile = parse_profile_arg(&raw)?;
        } else if let Some(raw) = arg.strip_prefix("--profile=") {
            profile = parse_profile_arg(raw)?;
        } else if arg == "--chroma" {
            let raw = take_opt_str(&mut iter, "--chroma", false)?;
            chroma_mode = parse_chroma_arg(&raw)?;
        } else if let Some(raw) = arg.strip_prefix("--chroma=") {
            chroma_mode = parse_chroma_arg(raw)?;
        } else if arg == "--privacy-mode" {
            privacy_mode = true;
        } else if arg == "--relay" {
            let raw = take_opt_str(&mut iter, "--relay", false)?;
            relay = Some(parse_target(&raw, DEFAULT_PORT)?);
        } else if let Some(raw) = arg.strip_prefix("--relay=") {
            relay = Some(parse_target(raw, DEFAULT_PORT)?);
        } else if arg == "--relay-token" {
            let raw = take_opt_str(&mut iter, "--relay-token", false)?;
            relay_token = Some(parse_relay_token_arg(&raw)?);
        } else if let Some(raw) = arg.strip_prefix("--relay-token=") {
            relay_token = Some(parse_relay_token_arg(raw)?);
        } else if arg == "--no-audio" {
            enable_audio = false;
        } else if arg == "--fullscreen" {
            fullscreen = true;
        } else if arg == "--renderer" {
            let raw = take_opt_str(&mut iter, "--renderer", false)?;
            graphics_engine = GraphicsEngine::parse_str(&raw).ok_or_else(|| {
                ClientError::UnknownArgument(format!("--renderer {raw} (use d3d11 or d3d12)"))
            })?;
        } else if let Some(raw) = arg.strip_prefix("--renderer=") {
            graphics_engine = GraphicsEngine::parse_str(raw).ok_or_else(|| {
                ClientError::UnknownArgument(format!("--renderer={raw} (use d3d11 or d3d12)"))
            })?;
        } else if arg == "--vsync" {
            vsync = true;
        } else if arg == "--no-immersive" {
            immersive = false;
        } else if arg == "--no-overlay" {
            show_overlay_button = false;
        } else if arg == "--no-hud" {
            show_stats_hud = false;
        } else if arg == "--relative-mouse" {
            relative_mouse = true;
        } else if arg == "--fec" {
            fec_enabled = true;
        } else if arg == "--no-fec" {
            fec_enabled = false;
        } else if arg == "--resolution-mode" {
            let raw = take_opt_str(&mut iter, "--resolution-mode", false)?;
            resolution_mode = parse_resolution_mode_arg(&raw)?;
        } else if let Some(raw) = arg.strip_prefix("--resolution-mode=") {
            resolution_mode = parse_resolution_mode_arg(raw)?;
        } else if arg == "--dry-run" {
            dry_run = true;
        } else {
            return Err(ClientError::UnknownArgument(arg.to_owned()));
        }
    }

    if help_requested {
        return Ok(RunMode::Help);
    }
    if check_requested {
        return Ok(RunMode::Check);
    }

    if relay_token.is_some() && relay.is_none() {
        return Err(ClientError::InvalidRelayOption(
            "--relay-token requires --relay <host:port>".to_owned(),
        ));
    }

    let has_direct = endpoint.is_some() || !endpoints.is_empty();
    let has_p2p = signaling.is_some() && peer_id.is_some();
    let has_cloud_punch = cloud_from_id.is_some() && cloud_target_id.is_some();
    let has_relay = relay.is_some();
    if !has_direct && !has_p2p && !has_cloud_punch && !has_relay {
        return Err(ClientError::MissingConnectTarget);
    }

    Ok(RunMode::Connect(Box::new(ConnectOptions {
        endpoint,
        endpoints,
        signaling,
        peer_id,
        cloud_url,
        cloud_from_id,
        cloud_target_id,
        relay,
        relay_token,
        pairing_code,
        cert_sha256,
        preferred_codec,
        profile,
        chroma_mode,
        privacy_mode,
        enable_audio,
        fullscreen,
        graphics_engine,
        vsync,
        immersive,
        show_overlay_button,
        show_stats_hud,
        relative_mouse,
        fec_enabled,
        resolution_mode,
        language,
        dry_run,
    })))
}

fn verify_packetizer_roundtrip() -> Result<usize, ClientError> {
    let payload: Vec<u8> = (0..SELF_TEST_FRAME_LEN)
        .map(|idx| ((idx.wrapping_mul(29) ^ 0x5A) & 0xFF) as u8)
        .collect();

    let datagrams = packetize_frame(
        SELF_TEST_FRAME_ID,
        SELF_TEST_TIMESTAMP_US,
        MediaKind::Video,
        CodecId::Hevc,
        true,
        &payload,
    )?;

    let expected_fragments = SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD);
    if datagrams.len() != expected_fragments {
        return Err(ClientError::SelfTestMismatch("unexpected fragment count"));
    }

    let mut reassembler = FrameReassembler::default();
    let mut assembled = None;
    // Feed datagrams in reverse order to verify out-of-order reassembly on the viewer.
    for datagram in datagrams.iter().rev() {
        if let Some(frame) = reassembler.push_datagram(datagram)? {
            if assembled.is_some() {
                return Err(ClientError::SelfTestMismatch(
                    "reassembler emitted duplicate frames",
                ));
            }
            assembled = Some(frame);
        }
    }

    let frame = assembled.ok_or(ClientError::SelfTestMismatch(
        "reassembler did not produce a complete frame",
    ))?;

    if frame.frame_id != SELF_TEST_FRAME_ID
        || frame.timestamp_us != SELF_TEST_TIMESTAMP_US
        || frame.media != MediaKind::Video
        || frame.codec != CodecId::Hevc
        || !frame.is_keyframe
        || frame.payload != payload
    {
        return Err(ClientError::SelfTestMismatch(
            "reassembled frame metadata or payload mismatch",
        ));
    }

    if reassembler.pending_count() != 0 || reassembler.buffered_bytes() != 0 {
        return Err(ClientError::SelfTestMismatch(
            "reassembler left pending frames or buffered bytes after completion",
        ));
    }

    Ok(datagrams.len())
}

fn verify_protocol_roundtrip() -> Result<(usize, usize), ClientError> {
    // Verify Windows viewer Hello handshake contract (works for both PC->PC and PC->Android).
    let hello = ControlMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_platform: PlatformKind::Windows,
        client_name: "velox-client-windows".to_owned(),
        preferred_codec: CodecId::Hevc,
        max_width: 2560,
        max_height: 1440,
        max_fps: 120,
        pairing_code: None,
    };

    let wire_hello = encode_message(&hello)?;
    let decoded_hello: ControlMessage = decode_message(&wire_hello)?;
    if decoded_hello != hello {
        return Err(ClientError::SelfTestMismatch(
            "decoded ControlMessage::Hello mismatch",
        ));
    }

    let mut trailing_wire = wire_hello;
    trailing_wire.push(0xFF);
    if !matches!(
        decode_message::<ControlMessage>(&trailing_wire),
        Err(ProtocolError::TrailingBytes(1))
    ) {
        return Err(ClientError::SelfTestMismatch(
            "control decoder failed to reject trailing byte",
        ));
    }

    // Verify Touch and AndroidAction input contracts for PC->Android and PC->PC control.
    let input_events = [
        InputEvent::Touch {
            pointer_id: 0,
            phase: TouchPhase::Down,
            x_norm: 32_768,
            y_norm: 16_384,
        },
        InputEvent::Touch {
            pointer_id: 0,
            phase: TouchPhase::Move,
            x_norm: 36_000,
            y_norm: 20_000,
        },
        InputEvent::Touch {
            pointer_id: 0,
            phase: TouchPhase::Up,
            x_norm: 36_000,
            y_norm: 20_000,
        },
        InputEvent::AndroidAction {
            action: AndroidAction::Back,
        },
        InputEvent::AndroidAction {
            action: AndroidAction::Home,
        },
        InputEvent::SystemCommand {
            command: SystemCommand::SendCtrlAltDel,
        },
    ];

    let input_count = input_events.len();
    for event in input_events {
        let wire = encode_message(&event)?;
        let decoded: InputEvent = decode_message(&wire)?;
        if decoded != event {
            return Err(ClientError::SelfTestMismatch(
                "decoded InputEvent mismatch",
            ));
        }
    }

    Ok((1, input_count))
}

fn run_self_tests() -> Result<SelfTestSummary, ClientError> {
    let fragments = verify_packetizer_roundtrip()?;
    let (control_messages, input_events) = verify_protocol_roundtrip()?;
    Ok(SelfTestSummary {
        fragments,
        control_messages,
        input_events,
    })
}

fn local_client_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
        .unwrap_or_else(|| "velox-client-windows".to_owned())
}

async fn resolve_endpoint(endpoint: &TargetEndpoint) -> Result<SocketAddr, ClientError> {
    let mut addrs = tokio::net::lookup_host((endpoint.host.as_str(), endpoint.port))
        .await
        .map_err(|err| ClientError::Resolve {
            target: endpoint.to_string(),
            detail: err.to_string(),
        })?;
    let mut fallback_v6 = None;
    for addr in &mut addrs {
        if addr.is_ipv4() {
            return Ok(addr);
        }
        if fallback_v6.is_none() {
            fallback_v6 = Some(addr);
        }
    }
    fallback_v6.ok_or_else(|| ClientError::Resolve {
        target: endpoint.to_string(),
        detail: "no addresses returned by DNS resolver".to_owned(),
    })
}

/// Executes a resumable `v0.18` Ag-Sync push stream and transparently falls back to the `v0.17`
/// legacy wire protocol on a fresh `0x05` stream if the remote host returns
/// [`FileSyncError::ResumeHandshakeUnsupported`].
async fn send_push_with_v017_fallback(
    sess: &QuicClientSession,
    transfer_id: u64,
    bundle: &ScannedBundle,
    smart_exclude: bool,
    place_in_clipboard: bool,
    cancel_token: FileTransferCancelToken,
    on_progress: ProgressCallback,
) -> Result<PushAck, FileSyncError> {
    let (send, recv) = sess
        .open_file_transfer_stream()
        .await
        .map_err(|err| {
            FileSyncError::Protocol(pick(
                format!("Connessione stream: {err}"),
                format!("Stream connection: {err}"),
            ))
        })?;

    match send_push_stream(
        send,
        recv,
        transfer_id,
        bundle,
        smart_exclude,
        place_in_clipboard,
        Some(Arc::clone(&cancel_token)),
        Some(Arc::clone(&on_progress)),
    )
    .await
    {
        Err(FileSyncError::ResumeHandshakeUnsupported) => {
            if cancel_token.load(Ordering::Acquire) {
                return Err(FileSyncError::Cancelled);
            }
            tracing::info!(
                transfer_id,
                "remote host rejected v0.18 resumable push handshake; falling back to v0.17 legacy stream"
            );
            let (legacy_send, legacy_recv) =
                sess.open_file_transfer_stream().await.map_err(|err| {
                    FileSyncError::Protocol(pick(
                        format!("Connessione stream fallback: {err}"),
                        format!("Fallback stream connection: {err}"),
                    ))
                })?;
            send_push_stream_legacy(
                legacy_send,
                legacy_recv,
                transfer_id,
                bundle,
                smart_exclude,
                place_in_clipboard,
                Some(cancel_token),
                Some(on_progress),
                None,
            )
            .await
        }
        other => other,
    }
}

/// Executes a resumable `v0.18` Ag-Sync pull stream and transparently falls back to the `v0.17`
/// legacy wire protocol on a fresh `0x05` stream if the remote host returns
/// [`FileSyncError::ResumeHandshakeUnsupported`].
async fn request_pull_with_v017_fallback(
    sess: &QuicClientSession,
    transfer_id: u64,
    remote_path: &str,
    smart_exclude: bool,
    dest_dir: &Path,
    cancel_token: FileTransferCancelToken,
    on_progress: ProgressCallback,
) -> Result<ReceivedPullResult, FileSyncError> {
    let (send, recv) = sess
        .open_file_transfer_stream()
        .await
        .map_err(|err| {
            FileSyncError::Protocol(pick(
                format!("Connessione stream: {err}"),
                format!("Stream connection: {err}"),
            ))
        })?;

    match request_pull_stream(
        send,
        recv,
        transfer_id,
        remote_path,
        smart_exclude,
        dest_dir,
        Some(Arc::clone(&cancel_token)),
        Some(Arc::clone(&on_progress)),
    )
    .await
    {
        Err(FileSyncError::ResumeHandshakeUnsupported) => {
            if cancel_token.load(Ordering::Acquire) {
                return Err(FileSyncError::Cancelled);
            }
            tracing::info!(
                transfer_id,
                "remote host rejected v0.18 resumable pull handshake; falling back to v0.17 legacy stream"
            );
            let (legacy_send, legacy_recv) =
                sess.open_file_transfer_stream().await.map_err(|err| {
                    FileSyncError::Protocol(pick(
                        format!("Connessione stream fallback: {err}"),
                        format!("Fallback stream connection: {err}"),
                    ))
                })?;
            request_pull_stream_legacy(
                legacy_send,
                legacy_recv,
                transfer_id,
                remote_path,
                smart_exclude,
                dest_dir,
                Some(cancel_token),
                Some(on_progress),
            )
            .await
        }
        other => other,
    }
}

struct EncodedVideoPacket {
    codec: CodecId,
    timestamp_us: u32,
    is_keyframe: bool,
    payload: Vec<u8>,
}

fn spawn_video_decoder_thread(
    initial_codec: CodecId,
    initial_width: u16,
    initial_height: u16,
    window_handle: WindowHandle,
    live_session: Arc<LiveClientSession>,
) -> (
    mpsc::SyncSender<EncodedVideoPacket>,
    Arc<AtomicBool>,
    Option<thread::JoinHandle<()>>,
) {
    let (tx, rx) = mpsc::sync_channel::<EncodedVideoPacket>(VIDEO_DECODE_QUEUE_CAP);
    let drop_occurred = Arc::new(AtomicBool::new(false));
    let drop_flag = Arc::clone(&drop_occurred);
    let join = thread::Builder::new()
        .name("velox-mf-decoder".to_owned())
        .spawn(move || {
            #[cfg(windows)]
            let (mut active_d3d11_gen, initial_d3d11) =
                window_handle.wait_d3d11_device(Duration::from_millis(1_500));

            let mut failed_codec: Option<CodecId> = None;
            #[cfg(windows)]
            let mut decoder = match MfVideoDecoder::new_with_d3d11(
                initial_codec,
                initial_width,
                initial_height,
                initial_d3d11.as_ref(),
                active_d3d11_gen,
            ) {
                Ok(dec) => Some(dec),
                Err(err) => {
                    tracing::error!(
                        codec = ?initial_codec,
                        error = %err,
                        "failed to initialize Media Foundation video decoder"
                    );
                    if initial_codec == CodecId::Av1 {
                        window_handle.set_file_transfer_toast(tr(
                            "Decoder AV1 HW non disponibile su questa GPU",
                        ));
                    }
                    failed_codec = Some(initial_codec);
                    None
                }
            };
            #[cfg(not(windows))]
            let mut decoder = match MfVideoDecoder::new(initial_codec, initial_width, initial_height)
            {
                Ok(dec) => Some(dec),
                Err(err) => {
                    tracing::error!(
                        codec = ?initial_codec,
                        error = %err,
                        "failed to initialize Media Foundation video decoder"
                    );
                    if initial_codec == CodecId::Av1 {
                        window_handle.set_file_transfer_toast(tr(
                            "Decoder AV1 HW non disponibile su questa GPU",
                        ));
                    }
                    failed_codec = Some(initial_codec);
                    None
                }
            };
            let mut seen_keyframe = false;
            let mut last_keyframe_req: Option<Instant> = None;

            while let Ok(pkt) = rx.recv() {
                if drop_flag.swap(false, Ordering::AcqRel) && !pkt.is_keyframe {
                    // A prior frame was dropped due to queue pressure; skip orphaned P-frames
                    // until the requested IDR arrives so the decoder never corrupts references.
                    seen_keyframe = false;
                }
                if !seen_keyframe && !pkt.is_keyframe {
                    if last_keyframe_req.is_none_or(|t| t.elapsed() >= KEYFRAME_RETRY_COOLDOWN) {
                        last_keyframe_req = Some(Instant::now());
                        let _ = live_session.current().request_keyframe();
                    }
                    continue;
                }
                if pkt.is_keyframe {
                    seen_keyframe = true;
                }

                #[cfg(windows)]
                let d3d11_changed = {
                    let (latest_gen, _) = window_handle.current_d3d11_device();
                    latest_gen != active_d3d11_gen
                };
                #[cfg(not(windows))]
                let d3d11_changed = false;

                let needs_reinit =
                    d3d11_changed || decoder.as_ref().is_none_or(|d| d.codec() != pkt.codec);
                if needs_reinit && (d3d11_changed || failed_codec != Some(pkt.codec)) {
                    #[cfg(windows)]
                    let reinit_res = {
                        let (latest_gen, dev) = window_handle.current_d3d11_device();
                        active_d3d11_gen = latest_gen;
                        MfVideoDecoder::new_with_d3d11(
                            pkt.codec,
                            initial_width,
                            initial_height,
                            dev.as_ref(),
                            active_d3d11_gen,
                        )
                    };
                    #[cfg(not(windows))]
                    let reinit_res = MfVideoDecoder::new(pkt.codec, initial_width, initial_height);

                    match reinit_res {
                        Ok(dec) => {
                            failed_codec = None;
                            decoder = Some(dec);
                            window_handle.set_codec(pkt.codec);
                            if d3d11_changed {
                                seen_keyframe = pkt.is_keyframe;
                                if !seen_keyframe {
                                    let _ = live_session.current().request_keyframe();
                                    continue;
                                }
                            }
                        }
                        Err(err) => {
                            tracing::error!(
                                codec = ?pkt.codec,
                                error = %err,
                                "failed to reinitialize Media Foundation video decoder"
                            );
                            if pkt.codec == CodecId::Av1 {
                                window_handle.set_file_transfer_toast(tr(
                                    "Decoder AV1 HW non disponibile su questa GPU",
                                ));
                            }
                            failed_codec = Some(pkt.codec);
                            continue;
                        }
                    }
                }

                if let Some(ref mut dec) = decoder {
                    match dec.decode_frame(&pkt.payload, pkt.timestamp_us) {
                        Ok(frames) => {
                            // Present only the newest frame if the decoder emitted a burst.
                            if let Some(latest) = frames.into_iter().last() {
                                window_handle.present_frame(latest);
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                codec = ?pkt.codec,
                                is_keyframe = pkt.is_keyframe,
                                error = %err,
                                "video frame decode error; requesting keyframe"
                            );
                            dec.flush();
                            seen_keyframe = false;
                            if last_keyframe_req
                                .is_none_or(|t| t.elapsed() >= KEYFRAME_RETRY_COOLDOWN)
                            {
                                last_keyframe_req = Some(Instant::now());
                                let _ = live_session.current().request_keyframe();
                            }
                        }
                    }
                }
            }
        })
        .ok();
    (tx, drop_occurred, join)
}

/// Computes the negotiated `(max_width, max_height)` advertised in `ControlMessage::Hello`.
///
/// For `QualityProfile::LanUltra`, always returns the full profile target (`2560x1440`) without
/// clamping down to the local monitor so the host streams native 1:1 1440p without double-scaling
/// blurriness. All other profiles clamp to the client's physical monitor resolution.
fn negotiate_client_resolution(
    primary_width: i32,
    primary_height: i32,
    profile: QualityProfile,
) -> (u16, u16) {
    let profile_params = profile.params();
    let target_w = profile_params.target_width;
    let target_h = profile_params.target_height;
    if matches!(profile, QualityProfile::LanUltra | QualityProfile::Ultra120) {
        return (target_w, target_h);
    }
    let max_width = if primary_width > 0 {
        (primary_width.clamp(640, i32::from(u16::MAX)) as u16)
            .min(target_w)
            .max(640)
    } else {
        target_w
    };
    let max_height = if primary_height > 0 {
        (primary_height.clamp(480, i32::from(u16::MAX)) as u16)
            .min(target_h)
            .max(480)
    } else {
        target_h
    };
    (max_width, max_height)
}

/// Returns `true` when `host` is a local LAN / RFC 1918 / loopback / link-local IP literal
/// (explicitly excluding Tailscale CGNAT `100.64.0.0/10` and public Internet addresses).
fn is_lan_host(host: &str) -> bool {
    let ip_part = host.split_once('%').map_or(host, |(ip, _)| ip);
    if let Ok(v4) = ip_part.parse::<Ipv4Addr>() {
        return v4.is_private() || v4.is_loopback() || v4.is_link_local();
    }
    if let Ok(v6) = ip_part.parse::<Ipv6Addr>() {
        if let Some(mapped) = v6.to_ipv4_mapped() {
            return mapped.is_private() || mapped.is_loopback() || mapped.is_link_local();
        }
        let seg0 = v6.segments()[0];
        return v6.is_loopback() || (seg0 & 0xFE00) == 0xFC00 || (seg0 & 0xFFC0) == 0xFE80;
    }
    false
}

/// Returns `true` when `host` is a Tailscale CGNAT IPv4 (`100.64.0.0/10`) or
/// Tailscale ULA IPv6 (`fd7a:115c:a1e0::/48`) literal.
fn is_tailscale_host(host: &str) -> bool {
    let ip_part = host.split_once('%').map_or(host, |(ip, _)| ip);
    if let Ok(v4) = ip_part.parse::<Ipv4Addr>() {
        let [a, b, _, _] = v4.octets();
        return a == 100 && (b & 0xC0) == 64;
    }
    if let Ok(v6) = ip_part.parse::<Ipv6Addr>() {
        if let Some(mapped) = v6.to_ipv4_mapped() {
            let [a, b, _, _] = mapped.octets();
            return a == 100 && (b & 0xC0) == 64;
        }
        let segs = v6.segments();
        return segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0;
    }
    false
}

/// Ordered multi-path connection plan:
/// 1. First LAN RFC1918 candidate (fast 2.5s timeout if fallbacks exist)
/// 2. Optional Cloud STUN hole-punching (`--cloud-url` / `--cloud-from-id` / `--cloud-target-id`,
///    after any local Tailscale candidate)
/// 3. Optional P2P signaling + UDP hole-punching (`--signaling` + `--peer-id`)
/// 4. Remaining direct candidates in order (e.g. Public UPnP -> Tailscale)
#[derive(Debug, Clone, PartialEq, Eq)]
struct ConnectionPlan {
    lan_fast_candidate: Option<TargetEndpoint>,
    p2p_signaling: Option<(TargetEndpoint, String)>,
    cloud_punch_configured: bool,
    remaining_candidates: Vec<TargetEndpoint>,
    relay: Option<TargetEndpoint>,
}

impl ConnectionPlan {
    fn has_fallbacks_after_lan(&self) -> bool {
        self.p2p_signaling.is_some()
            || self.cloud_punch_configured
            || !self.remaining_candidates.is_empty()
            || self.relay.is_some()
    }
}

fn build_connection_plan(opts: &ConnectOptions) -> ConnectionPlan {
    let mut direct: Vec<TargetEndpoint> = Vec::with_capacity(1 + opts.endpoints.len());
    if let Some(ref ep) = opts.endpoint {
        direct.push(ep.clone());
    }
    for ep in &opts.endpoints {
        if !direct.contains(ep) {
            direct.push(ep.clone());
        }
    }

    let lan_fast_candidate = direct
        .iter()
        .position(|ep| is_lan_host(&ep.host))
        .map(|idx| direct.remove(idx));

    let p2p_signaling = match (&opts.signaling, &opts.peer_id) {
        (Some(sig), Some(pid)) => Some((sig.clone(), pid.clone())),
        _ => None,
    };

    let cloud_punch_configured = opts.cloud_from_id.is_some() && opts.cloud_target_id.is_some();

    ConnectionPlan {
        lan_fast_candidate,
        p2p_signaling,
        cloud_punch_configured,
        remaining_candidates: direct,
        relay: opts.relay.clone(),
    }
}

/// Resolves the 128-bit UDP relay session token via [`resolve_canonical_relay_token`] with
/// precedence matching Host, Tray, and Android:
/// 1. Explicit `--relay-token <32-hex|passphrase>` CLI flag
/// 2. `VELOX_RELAY_TOKEN` environment variable (keeps secret tokens out of process command line)
/// 3. Host pinned TLS `cert_sha256` (from `--fp` or `--pair velox://pair|qr?...`)
/// 4. Fallback pairing code (`--pin` or `--pair` `&code=...`)
fn resolve_relay_token_with_env(
    opts: &ConnectOptions,
    env_token: Option<&str>,
) -> Result<[u8; RELAY_TOKEN_LEN], ClientError> {
    let explicit = opts
        .relay_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_token.map(str::trim).filter(|s| !s.is_empty()));
    resolve_canonical_relay_token(
        explicit,
        opts.cert_sha256.as_deref(),
        opts.pairing_code.as_deref(),
    )
    .ok_or_else(|| {
        ClientError::InvalidRelayOption(
            "--relay requires --relay-token, VELOX_RELAY_TOKEN env var, --fp/--pair cert fingerprint, or --pin"
                .to_owned(),
        )
    })
}

fn resolve_relay_token(opts: &ConnectOptions) -> Result<[u8; RELAY_TOKEN_LEN], ClientError> {
    let env_token = std::env::var("VELOX_RELAY_TOKEN").ok();
    resolve_relay_token_with_env(opts, env_token.as_deref())
}

async fn connect_via_relay_endpoint(
    relay_ep: &TargetEndpoint,
    opts: &ConnectOptions,
    hello: &ControlMessage,
) -> Result<(QuicClientSession, tokio::sync::mpsc::Receiver<ClientEvent>), ClientError> {
    let token = resolve_relay_token(opts)?;
    let relay_addr = resolve_endpoint(relay_ep).await?;
    tracing::info!(
        relay = %relay_ep,
        resolved = %relay_addr,
        codec = ?opts.preferred_codec,
        profile = ?opts.profile,
        pinned_tls = opts.cert_sha256.is_some(),
        "connecting to Velox host via E2E RLY1 UDP relay"
    );
    QuicClientSession::connect_via_udp_relay(
        relay_addr,
        token,
        opts.cert_sha256.as_deref(),
        hello.clone(),
        opts.profile,
    )
    .await
    .map_err(ClientError::Transport)
}

/// Returns `true` when the remote host explicitly rejected authentication, denied approval,
/// failed TLS certificate/fingerprint pinning, or rate-limited the client. Callers must stop
/// immediately without retrying fallback IPs so we never spam approval popups or worsen host
/// rate-limit lockouts.
fn is_non_retryable_auth_error(err: &TransportError) -> bool {
    match err {
        TransportError::PairingRejected | TransportError::Security(_) => true,
        TransportError::Handshake(reason) => {
            let lower = reason.to_ascii_lowercase();
            lower.contains("invalid pairing code")
                || lower.contains("rejected by host")
                || lower.contains("rate limited")
                || lower.contains("too many failed")
                || lower.contains("access denied")
                || lower.contains("approval timed out")
                || lower.contains("denied by host")
                || lower.contains("another approval prompt")
                || lower.contains("certificate")
                || lower.contains("fingerprint")
        }
        TransportError::Connection(reason) => {
            let lower = reason.to_ascii_lowercase();
            lower.contains("certificate") || lower.contains("fingerprint")
        }
        _ => false,
    }
}

/// Returns `true` when a disconnect reason or error message indicates an explicit server
/// rejection, authentication/PIN failure, kick/block, or user-initiated shutdown — cases where
/// transparent auto-reconnect MUST NEVER run.
fn is_explicit_non_retryable_disconnect_reason(reason: &str) -> bool {
    let lower = reason.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const DENY_KEYWORDS: &[&str] = &[
        "rifiutat",
        "kick",
        "espuls",
        "auth",
        "pin",
        "bloccat",
        "rejected",
        "kicked",
        "unauthorized",
        "denied",
        "invalid",
        "banned",
        "rate limit",
        "too many failed",
        "certificate",
        "fingerprint",
        "approval timed out",
        "another approval prompt",
        "host paused",
        "host shutdown",
        "host client limit reached",
        "no active user session",
        "approvazione richiesta sul telefono",
        "replaced by new session",
        "protocol mismatch",
        "condivisione schermo non attiva",
        "disconnesso dall'host",
        "disconnected by host",
        "viewer closed",
        "ctrl-c",
        "client closed",
    ];
    DENY_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

/// Decides whether an unexpected mid-session disconnect should trigger transparent auto-reconnect
/// (Wi-Fi <-> 5G roaming, `ConnectionLost`, `TimedOut`, `Reset`, socket loss).
fn should_auto_reconnect_on_disconnect(
    reason: &str,
    user_requested_close: bool,
    reconnect_cancelled: bool,
) -> bool {
    if user_requested_close || reconnect_cancelled {
        return false;
    }
    !is_explicit_non_retryable_disconnect_reason(reason)
}

/// Returns `true` when a reconnect attempt's `ClientError` is a terminal auth/kick/cert rejection
/// that must immediately abort remaining backoff attempts.
fn is_non_retryable_connect_error(err: &ClientError) -> bool {
    match err {
        ClientError::Transport(t_err) if is_non_retryable_auth_error(t_err) => true,
        ClientError::Security(_) | ClientError::InvalidPin => true,
        other => is_explicit_non_retryable_disconnect_reason(&other.to_string()),
    }
}

fn detect_local_socket_addr_for(remote: SocketAddr, port: u16) -> Option<SocketAddr> {
    if port == 0 {
        return None;
    }
    let probe_bind: SocketAddr = if remote.is_ipv6() {
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
    } else {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
    };
    let probe = std::net::UdpSocket::bind(probe_bind).ok()?;
    probe.connect(remote).ok()?;
    let ip = probe.local_addr().ok()?.ip();
    Some(SocketAddr::new(ip, port))
}

fn detect_local_lan_ip() -> Option<String> {
    let addr =
        detect_local_socket_addr_for(SocketAddr::from((Ipv4Addr::new(1, 1, 1, 1), 53)), DEFAULT_PORT)?;
    match addr.ip() {
        std::net::IpAddr::V4(v4) if v4.is_private() => Some(v4.to_string()),
        _ => None,
    }
}

fn detect_local_tailscale_ip() -> Option<String> {
    let addr = detect_local_socket_addr_for(
        SocketAddr::from((Ipv4Addr::new(100, 100, 100, 100), 53)),
        DEFAULT_PORT,
    )?;
    match addr.ip() {
        std::net::IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            if a == 100 && (b & 0xC0) == 64 {
                Some(v4.to_string())
            } else {
                None
            }
        }
        std::net::IpAddr::V6(_) => None,
    }
}

enum CloudPunchSetup {
    NotConfigured,
    MissingSecrets(&'static str),
    Ready(cloud_punch::CloudPunchConfig),
}

fn resolve_cloud_punch_setup_with_env(
    opts: &ConnectOptions,
    owner_token_env: Option<&str>,
    punch_secret_env: Option<&str>,
) -> CloudPunchSetup {
    let (Some(ref from_velox_id), Some(ref target_velox_id)) =
        (&opts.cloud_from_id, &opts.cloud_target_id)
    else {
        return CloudPunchSetup::NotConfigured;
    };

    let Some(owner_token) = owner_token_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        return CloudPunchSetup::MissingSecrets(
            "VELOX_CLOUD_OWNER_TOKEN environment variable is not set",
        );
    };

    let normalized_pin = opts
        .pairing_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let shared_secret = punch_secret_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| normalized_pin.clone());
    let Some(shared_secret) = shared_secret else {
        return CloudPunchSetup::MissingSecrets(
            "VELOX_CLOUD_PUNCH_SECRET environment variable and --pin are both unset",
        );
    };

    let cloud_url = opts
        .cloud_url
        .as_deref()
        .unwrap_or(DEFAULT_CLOUD_SIGNALING_URL)
        .to_owned();

    CloudPunchSetup::Ready(cloud_punch::CloudPunchConfig {
        cloud_url,
        from_velox_id: from_velox_id.clone(),
        owner_token,
        target_velox_id: target_velox_id.clone(),
        shared_secret,
        local_lan_ip: detect_local_lan_ip(),
        local_tailscale_ip: detect_local_tailscale_ip(),
        pin_opt: normalized_pin,
    })
}

fn resolve_cloud_punch_setup(opts: &ConnectOptions) -> CloudPunchSetup {
    let owner_token_env = std::env::var("VELOX_CLOUD_OWNER_TOKEN").ok();
    let punch_secret_env = std::env::var("VELOX_CLOUD_PUNCH_SECRET").ok();
    resolve_cloud_punch_setup_with_env(
        opts,
        owner_token_env.as_deref(),
        punch_secret_env.as_deref(),
    )
}

fn classify_cloud_punch_quic_error(err: TransportError, nat_symmetric: bool) -> ClientError {
    if is_non_retryable_auth_error(&err) {
        ClientError::Transport(err)
    } else if nat_symmetric {
        ClientError::SymmetricNatBlocked
    } else {
        ClientError::Transport(err)
    }
}

fn finalize_fallback_error(
    last_err: Option<ClientError>,
    symmetric_nat_detected: bool,
    relay_configured: bool,
) -> ClientError {
    if symmetric_nat_detected && !relay_configured {
        return ClientError::SymmetricNatBlocked;
    }
    last_err.unwrap_or(ClientError::MissingConnectTarget)
}

async fn connect_ipv6_direct_p2p(
    prebound_v6_sock: Option<std::net::UdpSocket>,
    v6_addr: SocketAddr,
    cert_sha256: Option<&str>,
    hello: &ControlMessage,
    profile: QualityProfile,
    fec_enabled: bool,
    fast_timeout: Option<Duration>,
) -> Result<(QuicClientSession, tokio::sync::mpsc::Receiver<ClientEvent>), TransportError> {
    // Reuse the exact `[::]:P` STUN-punched socket when available (RFC 6092 stateful IPv6 CPE
    // firewalls), falling back to a fresh `[::]:0` socket and firing a short pinhole burst.
    let v6_sock = prebound_v6_sock
        .or_else(|| std::net::UdpSocket::bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))).ok())
        .inspect(|sock| {
            for _ in 0..3 {
                let _ = sock.send_to(cloud_punch::VELOX_PUNCH_MAGIC, v6_addr);
            }
        });
    let mut cfg = ClientConnectOptions {
        fec_enabled,
        ..ClientConnectOptions::default()
    };
    if let Some(timeout) = fast_timeout {
        cfg.open_timeout = timeout;
    }
    QuicClientSession::connect_with_config(
        v6_sock,
        v6_addr,
        cert_sha256,
        hello.clone(),
        profile,
        cfg,
    )
    .await
}

async fn connect_via_cloud_stun_punch(
    cfg: cloud_punch::CloudPunchConfig,
    cert_sha256: Option<&str>,
    hello: &ControlMessage,
    profile: QualityProfile,
    fec_enabled: bool,
    tried_direct_addrs: &mut HashSet<SocketAddr>,
) -> Result<(QuicClientSession, tokio::sync::mpsc::Receiver<ClientEvent>), ClientError> {
    let target_id = cfg.target_velox_id.clone();
    let punch_result = tokio::task::spawn_blocking(move || {
        cloud_punch::prepare_cloud_punched_socket_with_diagnostics(&cfg)
    })
    .await
    .map_err(|err| {
        ClientError::CloudPunch(format!("cloud STUN punch worker aborted: {err}"))
    })?;

    let cloud_punch::CloudPunchPrepared {
        socket: prebound_sock,
        mut v6_socket,
        host_pub_addr,
        host_pub_v6,
        nat_behavior,
        nat_symmetric,
    } = punch_result.map_err(ClientError::CloudPunch)?;
    tried_direct_addrs.insert(host_pub_addr);

    let distinct_v6 = host_pub_v6.filter(|v6| *v6 != host_pub_addr);

    // When IPv4 is behind symmetric CGNAT and the host advertised a global IPv6 endpoint, try
    // 0-hop direct IPv6 FIRST to bypass IPv4 CGNAT completely!
    if nat_symmetric {
        if let Some(v6_addr) = distinct_v6 {
            tried_direct_addrs.insert(v6_addr);
            tracing::info!(
                target_velox_id = %target_id,
                host_pub_v6 = %v6_addr,
                "attempting 0-hop direct IPv6 P2P first to bypass IPv4 symmetric NAT/CGNAT"
            );
            match connect_ipv6_direct_p2p(
                v6_socket.take(),
                v6_addr,
                cert_sha256,
                hello,
                profile,
                fec_enabled,
                Some(IPV6_DIRECT_FAST_TIMEOUT),
            )
            .await
            {
                Ok(pair) => return Ok(pair),
                Err(err) if is_non_retryable_auth_error(&err) => {
                    return Err(ClientError::Transport(err));
                }
                Err(err) => {
                    tracing::warn!(
                        target_velox_id = %target_id,
                        host_pub_v6 = %v6_addr,
                        error = %err,
                        "direct IPv6 P2P attempt failed; falling back to punched IPv4 socket"
                    );
                }
            }
        }
    }

    tracing::info!(
        target_velox_id = %target_id,
        host_pub_addr = %host_pub_addr,
        host_pub_v6 = ?distinct_v6,
        nat_behavior = ?nat_behavior,
        nat_symmetric,
        pinned_tls = cert_sha256.is_some(),
        "connecting QUIC over pre-bound cloud STUN hole-punched socket"
    );

    let attempt = if fec_enabled {
        QuicClientSession::connect_with_config(
            Some(prebound_sock),
            host_pub_addr,
            cert_sha256,
            hello.clone(),
            profile,
            ClientConnectOptions {
                fec_enabled: true,
                ..ClientConnectOptions::default()
            },
        )
        .await
    } else {
        QuicClientSession::connect_on_socket(
            prebound_sock,
            host_pub_addr,
            cert_sha256,
            hello.clone(),
            profile,
        )
        .await
    };

    match attempt {
        Ok(pair) => Ok(pair),
        Err(err) if is_non_retryable_auth_error(&err) => Err(ClientError::Transport(err)),
        Err(v4_err) => {
            // If IPv4 punch failed and we haven't tried the host's global IPv6 target yet, try it
            // directly (0-hop IPv6 bypasses IPv4 NAT/firewall drops).
            if !nat_symmetric {
                if let Some(v6_addr) = distinct_v6 {
                    tried_direct_addrs.insert(v6_addr);
                    tracing::info!(
                        target_velox_id = %target_id,
                        host_pub_v6 = %v6_addr,
                        v4_error = %v4_err,
                        "IPv4 cloud punch failed; attempting direct dual-stack IPv6 P2P target"
                    );
                    match connect_ipv6_direct_p2p(
                        v6_socket.take(),
                        v6_addr,
                        cert_sha256,
                        hello,
                        profile,
                        fec_enabled,
                        None,
                    )
                    .await
                    {
                        Ok(pair) => return Ok(pair),
                        Err(err) if is_non_retryable_auth_error(&err) => {
                            return Err(ClientError::Transport(err));
                        }
                        Err(v6_err) => {
                            tracing::warn!(
                                target_velox_id = %target_id,
                                host_pub_v6 = %v6_addr,
                                error = %v6_err,
                                "direct dual-stack IPv6 P2P fallback also failed"
                            );
                        }
                    }
                }
            }

            let classified = classify_cloud_punch_quic_error(v4_err, nat_symmetric);
            if matches!(classified, ClientError::SymmetricNatBlocked) {
                tracing::warn!(
                    target_velox_id = %target_id,
                    host_pub_addr = %host_pub_addr,
                    nat_behavior = ?nat_behavior,
                    "QUIC P2P connect failed after cloud punch under symmetric NAT"
                );
            }
            Err(classified)
        }
    }
}

async fn connect_via_p2p_signaling(
    signaling_ep: &TargetEndpoint,
    target_peer_id: &str,
    cert_sha256: Option<&str>,
    hello: &ControlMessage,
    profile: QualityProfile,
    fec_enabled: bool,
    tried_direct_addrs: &HashSet<SocketAddr>,
) -> Result<(QuicClientSession, tokio::sync::mpsc::Receiver<ClientEvent>), ClientError> {
    let signaling_addr = resolve_endpoint(signaling_ep).await?;
    let bind_addr: SocketAddr = if signaling_addr.is_ipv6() {
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
    } else {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
    };
    let std_socket = std::net::UdpSocket::bind(bind_addr).map_err(TransportError::Io)?;
    std_socket.set_nonblocking(true).map_err(TransportError::Io)?;
    let bound_local = std_socket.local_addr().map_err(TransportError::Io)?;
    let advertised_local =
        detect_local_socket_addr_for(signaling_addr, bound_local.port()).unwrap_or(bound_local);
    let tokio_socket = tokio::net::UdpSocket::from_std(std_socket).map_err(TransportError::Io)?;

    let auth_token = generate_auth_token()?;
    let requester_id = format!(
        "velox-viewer-{:02x}{:02x}{:02x}{:02x}",
        auth_token[0], auth_token[1], auth_token[2], auth_token[3]
    );

    let observed_addr = register_peer(
        &tokio_socket,
        signaling_addr,
        &requester_id,
        advertised_local,
        auth_token,
        SIGNALING_TIMEOUT,
    )
    .await?;

    tracing::info!(
        signaling = %signaling_addr,
        requester_id = %requester_id,
        observed_addr = %observed_addr,
        target_peer_id = %target_peer_id,
        "registered on Velox signaling server; punching UDP pinhole"
    );

    let candidates = punch_and_lookup_on_socket(
        &tokio_socket,
        signaling_addr,
        &requester_id,
        auth_token,
        target_peer_id,
        SIGNALING_TIMEOUT,
    )
    .await?;

    let punched_socket = tokio_socket.into_std().map_err(TransportError::Io)?;
    let socket_is_v6 = punched_socket
        .local_addr()
        .map_err(TransportError::Io)?
        .is_ipv6();
    let mut punched_slot = Some(punched_socket);
    let mut last_err: Option<ClientError> = None;

    for candidate in candidates {
        let punched_for_attempt = if candidate.is_ipv6() == socket_is_v6 {
            punched_slot.take()
        } else {
            None
        };
        let reused_punched_socket = punched_for_attempt.is_some();
        if !reused_punched_socket && tried_direct_addrs.contains(&candidate) {
            continue;
        }
        tracing::info!(
            target_peer_id = %target_peer_id,
            candidate = %candidate,
            reused_punched_socket,
            "attempting P2P QUIC connection to signaled peer"
        );
        let connect_cfg = ClientConnectOptions {
            fec_enabled,
            ..ClientConnectOptions::default()
        };
        let attempt = QuicClientSession::connect_with_config(
            punched_for_attempt,
            candidate,
            cert_sha256,
            hello.clone(),
            profile,
            connect_cfg,
        )
        .await;

        match attempt {
            Ok(pair) => return Ok(pair),
            Err(err) => {
                if is_non_retryable_auth_error(&err) {
                    return Err(ClientError::Transport(err));
                }
                tracing::warn!(
                    target_peer_id = %target_peer_id,
                    candidate = %candidate,
                    error = %err,
                    "signaled P2P candidate failed"
                );
                last_err = Some(ClientError::Transport(err));
            }
        }
    }

    Err(last_err.unwrap_or_else(|| {
        ClientError::Signaling(SignalingError::PeerNotFound(target_peer_id.to_owned()))
    }))
}

async fn connect_with_fallbacks(
    opts: &ConnectOptions,
    hello: &ControlMessage,
) -> Result<(QuicClientSession, tokio::sync::mpsc::Receiver<ClientEvent>), ClientError> {
    let plan = build_connection_plan(opts);
    let mut tried_direct_addrs: HashSet<SocketAddr> = HashSet::new();
    let mut last_err: Option<ClientError> = None;
    let mut symmetric_nat_detected = false;

    // 1. First LAN (RFC1918/local) candidate: fast 2.5s probe when fallbacks exist, normal otherwise.
    if let Some(ref lan_ep) = plan.lan_fast_candidate {
        let has_fallbacks = plan.has_fallbacks_after_lan();
        match resolve_endpoint(lan_ep).await {
            Ok(addr) => {
                tried_direct_addrs.insert(addr);
                tracing::info!(
                    target = %lan_ep,
                    resolved = %addr,
                    fast_lan_timeout_ms = if has_fallbacks { LAN_FAST_TIMEOUT.as_millis() as u64 } else { 0 },
                    codec = ?opts.preferred_codec,
                    profile = ?opts.profile,
                    pinned_tls = opts.cert_sha256.is_some(),
                    "connecting to Velox host over LAN QUIC"
                );
                let connect_cfg = if has_fallbacks {
                    // Bounds ONLY QUIC connect + Hello to 2.5s while preserving the full 35s
                    // interactive host approval window when the LAN host IS reachable.
                    ClientConnectOptions {
                        open_timeout: LAN_FAST_TIMEOUT,
                        fec_enabled: opts.fec_enabled,
                    }
                } else {
                    ClientConnectOptions {
                        fec_enabled: opts.fec_enabled,
                        ..ClientConnectOptions::default()
                    }
                };
                let attempt = QuicClientSession::connect_with_config(
                    None,
                    addr,
                    opts.cert_sha256.as_deref(),
                    hello.clone(),
                    opts.profile,
                    connect_cfg,
                )
                .await;

                match attempt {
                    Ok(pair) => return Ok(pair),
                    Err(err) => {
                        if is_non_retryable_auth_error(&err) {
                            return Err(ClientError::Transport(err));
                        }
                        if has_fallbacks {
                            tracing::warn!(
                                target = %lan_ep,
                                resolved = %addr,
                                error = %err,
                                "LAN candidate unreachable; continuing with fallback path"
                            );
                        }
                        last_err = Some(ClientError::Transport(err));
                    }
                }
            }
            Err(err) => {
                if !has_fallbacks {
                    return Err(err);
                }
                tracing::warn!(
                    target = %lan_ep,
                    error = %err,
                    "LAN target resolution failed; continuing with fallback path"
                );
                last_err = Some(err);
            }
        }
    }

    // 2. When Cloud STUN hole-punching is active, try any remaining fast local candidates
    //    (additional LAN NICs -> Tailscale) BEFORE crossing public WAN via Cloud Signaling.
    let cloud_setup = resolve_cloud_punch_setup(opts);
    if let CloudPunchSetup::Ready(cloud_cfg) = cloud_setup {
        let local_fast_candidates: Vec<&TargetEndpoint> = plan
            .remaining_candidates
            .iter()
            .filter(|ep| is_lan_host(&ep.host))
            .chain(
                plan.remaining_candidates
                    .iter()
                    .filter(|ep| is_tailscale_host(&ep.host)),
            )
            .collect();

        for ep in local_fast_candidates {
            let addr = match resolve_endpoint(ep).await {
                Ok(addr) => addr,
                Err(err) => {
                    tracing::warn!(
                        target = %ep,
                        error = %err,
                        "local/Tailscale candidate resolution failed; continuing before cloud punch"
                    );
                    continue;
                }
            };
            if !tried_direct_addrs.insert(addr) {
                continue;
            }
            let open_timeout = if is_lan_host(&ep.host) {
                LAN_FAST_TIMEOUT
            } else {
                TAILSCALE_FAST_TIMEOUT
            };
            tracing::info!(
                target = %ep,
                resolved = %addr,
                open_timeout_ms = open_timeout.as_millis() as u64,
                pinned_tls = opts.cert_sha256.is_some(),
                "connecting to Velox host over local/Tailscale QUIC before cloud STUN punch"
            );
            match QuicClientSession::connect_with_config(
                None,
                addr,
                opts.cert_sha256.as_deref(),
                hello.clone(),
                opts.profile,
                ClientConnectOptions {
                    open_timeout,
                    fec_enabled: opts.fec_enabled,
                },
            )
            .await
            {
                Ok(pair) => return Ok(pair),
                Err(err) => {
                    if is_non_retryable_auth_error(&err) {
                        return Err(ClientError::Transport(err));
                    }
                    tracing::warn!(
                        target = %ep,
                        resolved = %addr,
                        error = %err,
                        "local/Tailscale candidate unreachable; continuing to cloud STUN punch"
                    );
                }
            }
        }

        // 2b. Global Cloud Signaling STUN Hole-Punching (reuses exact punched UDP socket).
        match connect_via_cloud_stun_punch(
            cloud_cfg,
            opts.cert_sha256.as_deref(),
            hello,
            opts.profile,
            opts.fec_enabled,
            &mut tried_direct_addrs,
        )
        .await
        {
            Ok(pair) => return Ok(pair),
            Err(ClientError::Transport(err)) if is_non_retryable_auth_error(&err) => {
                return Err(ClientError::Transport(err));
            }
            Err(ClientError::SymmetricNatBlocked) => {
                symmetric_nat_detected = true;
                tracing::warn!(
                    "cloud STUN hole-punching blocked by symmetric NAT; trying remaining fallback endpoints"
                );
                last_err = Some(ClientError::SymmetricNatBlocked);
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "cloud STUN hole-punching failed; trying remaining fallback endpoints"
                );
                last_err = Some(err);
            }
        }
    } else if let CloudPunchSetup::MissingSecrets(reason) = cloud_setup {
        tracing::warn!(
            reason = %reason,
            "cloud STUN hole-punching configured but skipped due to missing env credentials"
        );
        if last_err.is_none() {
            last_err = Some(ClientError::CloudPunch(reason.to_owned()));
        }
    }

    // 3. P2P Signaling + UDP hole-punching (if --signaling and --peer-id are both provided).
    if let Some((ref signaling_ep, ref target_peer_id)) = plan.p2p_signaling {
        match connect_via_p2p_signaling(
            signaling_ep,
            target_peer_id,
            opts.cert_sha256.as_deref(),
            hello,
            opts.profile,
            opts.fec_enabled,
            &tried_direct_addrs,
        )
        .await
        {
            Ok(pair) => return Ok(pair),
            Err(ClientError::Transport(err)) if is_non_retryable_auth_error(&err) => {
                return Err(ClientError::Transport(err));
            }
            Err(err) => {
                tracing::warn!(
                    signaling = %signaling_ep,
                    peer_id = %target_peer_id,
                    error = %err,
                    "P2P signaling path failed; trying remaining endpoints"
                );
                last_err = Some(err);
            }
        }
    }

    // 3. Remaining direct candidates in order (e.g. Public UPnP -> Tailscale).
    for ep in &plan.remaining_candidates {
        let addr = match resolve_endpoint(ep).await {
            Ok(addr) => addr,
            Err(err) => {
                tracing::warn!(
                    target = %ep,
                    error = %err,
                    "candidate endpoint resolution failed; trying next fallback"
                );
                last_err = Some(err);
                continue;
            }
        };
        if !tried_direct_addrs.insert(addr) {
            continue;
        }
        tracing::info!(
            target = %ep,
            resolved = %addr,
            codec = ?opts.preferred_codec,
            profile = ?opts.profile,
            pinned_tls = opts.cert_sha256.is_some(),
            "connecting to Velox host over QUIC"
        );
        match QuicClientSession::connect_with_config(
            None,
            addr,
            opts.cert_sha256.as_deref(),
            hello.clone(),
            opts.profile,
            ClientConnectOptions {
                fec_enabled: opts.fec_enabled,
                ..ClientConnectOptions::default()
            },
        )
        .await
        {
            Ok(pair) => return Ok(pair),
            Err(err) => {
                if is_non_retryable_auth_error(&err) {
                    return Err(ClientError::Transport(err));
                }
                tracing::warn!(
                    target = %ep,
                    resolved = %addr,
                    error = %err,
                    "candidate endpoint failed; trying next fallback"
                );
                last_err = Some(ClientError::Transport(err));
            }
        }
    }

    // 4. E2E UDP Relay (`--relay` primary when no direct target, or fallback when direct paths fail).
    if let Some(ref relay_ep) = plan.relay {
        match connect_via_relay_endpoint(relay_ep, opts, hello).await {
            Ok(pair) => return Ok(pair),
            Err(ClientError::Transport(err)) if is_non_retryable_auth_error(&err) => {
                return Err(ClientError::Transport(err));
            }
            Err(err) => {
                tracing::warn!(
                    relay = %relay_ep,
                    error = %err,
                    "E2E UDP relay connection failed"
                );
                last_err = Some(err);
            }
        }
    }

    Err(finalize_fallback_error(
        last_err,
        symmetric_nat_detected,
        plan.relay.is_some(),
    ))
}

struct CancelRegistrationGuard {
    key: u64,
    cancels: Arc<Mutex<Vec<(u64, FileTransferCancelToken)>>>,
    outgoing_flag: Option<Arc<AtomicBool>>,
}

impl Drop for CancelRegistrationGuard {
    fn drop(&mut self) {
        if let Some(ref flag) = self.outgoing_flag {
            flag.store(false, Ordering::Release);
        }
        if let Ok(mut list) = self.cancels.lock() {
            list.retain(|(k, _)| *k != self.key);
        }
    }
}

fn install_incoming_file_sync_handler(
    session: &QuicClientSession,
    wh_incoming: WindowHandle,
    cancels_in: Arc<Mutex<Vec<(u64, FileTransferCancelToken)>>>,
    key_gen_in: Arc<AtomicU64>,
) {
    session.set_file_sync_handler(Some(Arc::new(move |send, recv| {
        let wh = wh_incoming.clone();
        let cancels = Arc::clone(&cancels_in);
        let key_gen = Arc::clone(&key_gen_in);
        Box::pin(async move {
            let receive_dir = default_client_receive_dir();
            if let Err(err) = std::fs::create_dir_all(&receive_dir) {
                tracing::warn!(
                    dir = %receive_dir.display(),
                    error = %err,
                    "failed to ensure client receive dir exists"
                );
            }

            let cancel_token: FileTransferCancelToken = Arc::new(AtomicBool::new(false));
            let key = key_gen.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut list) = cancels.lock() {
                list.push((key, Arc::clone(&cancel_token)));
            }
            let _guard = CancelRegistrationGuard {
                key,
                cancels,
                outgoing_flag: None,
            };

            let wh_prog = wh.clone();
            let wh_done = wh.clone();
            let cfg = IncomingFileSyncConfig {
                receive_dir: Some(receive_dir),
                allow_push: true,
                allow_browse_and_pull: false,
                allowed_browse_roots: None,
                path_filter: None,
                cancel: Some(cancel_token),
                on_progress: Some(Arc::new(move |prog: FileTransferProgress| {
                    wh_prog.update_file_transfer_progress(prog);
                })),
                on_push_received: Some(Arc::new(move |res: ReceivedPushResult| {
                    let saved_first = res.saved_paths.first().cloned();
                    if res.place_in_clipboard && !res.saved_paths.is_empty() {
                        let paths: Vec<PathBuf> =
                            res.saved_paths.iter().map(PathBuf::from).collect();
                        wh_done.apply_remote_clipboard_files(paths);
                        wh_done.set_file_transfer_success(
                            res.root_name,
                            saved_first,
                            res.files_count,
                            res.total_bytes,
                            res.excluded_dirs_count,
                            Some(tr("✓ File copiati da Host: premi Ctrl+V sul PC").to_owned()),
                        );
                    } else {
                        wh_done.set_file_transfer_success(
                            res.root_name,
                            saved_first,
                            res.files_count,
                            res.total_bytes,
                            res.excluded_dirs_count,
                            None,
                        );
                    }
                })),
                fs_scope: None,
            };

            if let Err(err) = handle_incoming_file_sync_stream(send, recv, cfg).await {
                match err {
                    FileSyncError::Cancelled => {
                        wh.set_file_transfer_error(tr("Trasferimento annullato"));
                    }
                    other => {
                        tracing::warn!(error = %other, "incoming Host -> Client Ag-Sync stream failed");
                        wh.set_file_transfer_error(pick(
                            format!("Ricezione fallita: {other}"),
                            format!("Receive failed: {other}"),
                        ));
                    }
                }
            }
        })
    })));
}

fn run_connect_session(opts: ConnectOptions) -> Result<(), ClientError> {
    if let Some(lang) = opts.language {
        set_ui_language(lang);
    }
    init_dpi_awareness();
    let caps = probe_capabilities();
    let resolution = format!("{}x{}", caps.primary_width, caps.primary_height);
    let dxgi_adapter = caps.dxgi_adapter_name.as_deref().unwrap_or("unavailable");

    if opts.dry_run {
        let primary_target = opts
            .endpoint
            .as_ref()
            .or_else(|| opts.endpoints.first())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if opts.cloud_from_id.is_some() && opts.cloud_target_id.is_some() {
                    "cloud-punch".to_owned()
                } else if let Some(ref relay) = opts.relay {
                    format!("relay:{relay}")
                } else {
                    "p2p-only".to_owned()
                }
            });
        let signaling_str = opts
            .signaling
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "none".to_owned());
        let relay_str = opts
            .relay
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "none".to_owned());
        let has_relay_token = opts
            .relay_token
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty())
            || std::env::var("VELOX_RELAY_TOKEN")
                .ok()
                .is_some_and(|v| !v.trim().is_empty());
        tracing::info!(
            mode = "connect",
            dry_run = true,
            version = CORE_VERSION,
            protocol = PROTOCOL_VERSION,
            target = %primary_target,
            candidate_endpoints = opts.endpoints.len(),
            signaling = %signaling_str,
            peer_id = opts.peer_id.as_deref().unwrap_or("none"),
            cloud_url = opts.cloud_url.as_deref().unwrap_or("none"),
            cloud_from_id = opts.cloud_from_id.as_deref().unwrap_or("none"),
            cloud_target_id = opts.cloud_target_id.as_deref().unwrap_or("none"),
            relay = %relay_str,
            has_relay_token,
            codec = ?opts.preferred_codec,
            profile = ?opts.profile,
            chroma = %opts.chroma_mode,
            privacy_mode = opts.privacy_mode,
            audio_enabled = opts.enable_audio,
            windowed = !opts.fullscreen,
            vsync = opts.vsync,
            immersive = opts.immersive,
            overlay_button = opts.show_overlay_button,
            stats_hud = opts.show_stats_hud,
            relative_mouse = opts.relative_mouse,
            fec_enabled = opts.fec_enabled,
            resolution_mode = ?opts.resolution_mode,
            has_pin = opts.pairing_code.is_some(),
            has_cert_pin = opts.cert_sha256.is_some(),
            resolution = %resolution,
            display_ready = caps.has_valid_display(),
            dxgi_adapter = %dxgi_adapter,
            media_foundation_ready = caps.media_foundation_available,
            "velox-client dry-run validation succeeded"
        );
        return Ok(());
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| ClientError::Runtime(err.to_string()))?;

    let profile_params = opts.profile.params();
    let (max_width, max_height) =
        negotiate_client_resolution(caps.primary_width, caps.primary_height, opts.profile);

    let hello = ControlMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_platform: PlatformKind::Windows,
        client_name: local_client_name(),
        preferred_codec: opts.preferred_codec,
        max_width,
        max_height,
        max_fps: profile_params.target_fps,
        pairing_code: opts.pairing_code.clone(),
    };

    let (session, mut client_events) =
        rt.block_on(async { connect_with_fallbacks(&opts, &hello).await })?;

    let session = Arc::new(session);
    let live_session = Arc::new(LiveClientSession::new(Arc::clone(&session)));
    let welcome = session.welcome().clone();
    tracing::info!(
        host_platform = ?welcome.host_platform,
        codec = ?welcome.selected_codec,
        stream = %format!("{}x{}@{}fps", welcome.width, welcome.height, welcome.fps),
        supports_touch = welcome.capabilities.supports_touch,
        supports_mouse_keyboard = welcome.capabilities.supports_mouse_keyboard,
        supports_clipboard = welcome.capabilities.supports_clipboard,
        peer_cert_sha256 = welcome.peer_cert_sha256.as_deref().unwrap_or("unknown"),
        "QUIC session established"
    );

    // Request an immediate keyframe so playback starts cleanly.
    let _ = session.request_keyframe();

    // If the user explicitly requested a host display resolution mode (`match`/`1080p`/`1440p`),
    // send it immediately after handshake.
    if let Some(req_mode) = opts
        .resolution_mode
        .to_protocol_mode(caps.primary_width, caps.primary_height)
    {
        if let Err(err) = session.request_resolution_mode(req_mode) {
            tracing::warn!(mode = ?req_mode, error = %err, "failed to send initial resolution mode");
        } else {
            tracing::info!(mode = ?req_mode, "sent initial host resolution mode");
        }
    }

    // Apply initial CLI chroma mode (`--chroma 444`) and Windows host privacy mode (`--privacy-mode`).
    let mut active_chroma_mode = ChromaMode::Standard420;
    let mut active_privacy_mode = false;
    rt.block_on(async {
        if opts.chroma_mode != ChromaMode::Standard420 {
            match session.set_chroma_mode(opts.chroma_mode).await {
                Ok(()) => {
                    active_chroma_mode = opts.chroma_mode;
                    tracing::info!(chroma = %opts.chroma_mode, "sent initial chroma subsampling mode");
                }
                Err(err) => {
                    tracing::warn!(chroma = %opts.chroma_mode, error = %err, "failed to send initial chroma mode");
                }
            }
        }
        if opts.privacy_mode && welcome.host_platform == PlatformKind::Windows {
            match session.set_privacy_mode(true).await {
                Ok(()) => {
                    active_privacy_mode = true;
                    tracing::info!("enabled initial Windows host privacy mode");
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to enable initial privacy mode");
                }
            }
        }
    });

    let window_handle = WindowHandle::new(
        welcome.host_platform,
        welcome.width,
        welcome.height,
        welcome.selected_codec,
        opts.profile,
        opts.immersive,
        opts.show_stats_hud,
        opts.fec_enabled,
    );
    if active_chroma_mode != ChromaMode::Standard420 {
        window_handle.set_chroma_mode(active_chroma_mode);
    }
    if active_privacy_mode {
        window_handle.set_privacy_mode_active(true);
    }
    let (video_tx, video_drop_flag, video_thread) = spawn_video_decoder_thread(
        welcome.selected_codec,
        welcome.width,
        welcome.height,
        window_handle.clone(),
        Arc::clone(&live_session),
    );
    let audio_player = if opts.enable_audio {
        Some(AudioPlayer::spawn())
    } else {
        None
    };
    let audio_mute_flag = audio_player.as_ref().map(AudioPlayer::mute_flag);

    // Privacy-strict client microphone capturer (DEFAULT OFF; opens WASAPI eCapture ONLY when toggled ON).
    let wh_mic_status = window_handle.clone();
    let mic_capturer = MicCapturer::spawn(
        Arc::clone(&session),
        Some(Arc::new(move |msg: &str| {
            wh_mic_status.set_file_transfer_toast(msg.to_owned());
        })),
    );
    let mic_enabled_flag = Some(mic_capturer.enabled_flag());
    let mic_wake_fn = Some(mic_capturer.wake_notifier());
    let mic_slot: Arc<Mutex<Option<MicCapturer>>> = Arc::new(Mutex::new(Some(mic_capturer)));

    // 120 Hz XInput gamepad passthrough + rumble feedback manager bound to viewer focus state.
    let window_focus_flag = Arc::new(AtomicBool::new(false));
    let gamepad_slot: Arc<Mutex<Arc<GamepadManager>>> = Arc::new(Mutex::new(Arc::new(
        GamepadManager::spawn(Arc::clone(&session), Arc::clone(&window_focus_flag)),
    )));

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let pump_live_session = Arc::clone(&live_session);
    let pump_window = window_handle.clone();
    let supports_clipboard = welcome.capabilities.supports_clipboard;

    // Track all active transfer cancellation tokens independently by unique key so concurrent
    // incoming host pushes and client-initiated uploads/downloads can never clobber each other's
    // cancellation token or `outgoing_in_flight` guard.
    let active_cancels: Arc<Mutex<Vec<(u64, FileTransferCancelToken)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let next_cancel_key = Arc::new(AtomicU64::new(1));
    let outgoing_in_flight = Arc::new(AtomicBool::new(false));

    // Register incoming Host -> Client Ag-Sync handler (`allow_push = true`,
    // `allow_browse_and_pull = false` for local client privacy by default).
    install_incoming_file_sync_handler(
        &session,
        window_handle.clone(),
        Arc::clone(&active_cancels),
        Arc::clone(&next_cancel_key),
    );

    // Offload WIC PNG -> DIB decoding onto Tokio's blocking pool with latest-wins coalescing,
    // then hand the pre-decoded clipboard item to the viewer UI thread so `OpenClipboard` ALWAYS
    // uses the viewer's real owner `HWND` and never stalls video rendering.
    let (clip_tx, mut clip_rx) = watch::channel::<Option<ClipboardPayload>>(None);
    let clip_handle = if supports_clipboard {
        let wh_clip = window_handle.clone();
        Some(rt.spawn(async move {
            while clip_rx.changed().await.is_ok() {
                let Some(payload) = clip_rx.borrow_and_update().clone() else {
                    continue;
                };
                let prepared =
                    tokio::task::spawn_blocking(move || prepare_remote_clipboard(payload)).await;
                match prepared {
                    Ok(Ok(Some(item))) => wh_clip.enqueue_remote_clipboard(item),
                    Ok(Ok(None)) => {}
                    Ok(Err(err)) => {
                        tracing::debug!(error = %err, "failed to prepare remote clipboard payload");
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "remote clipboard decode task aborted");
                    }
                }
            }
        }))
    } else {
        drop(clip_rx);
        None
    };

    // Outbound Ag-Sync & control worker handling Drag&Drop, PickFiles/Folder, Ctrl+C CF_HDROP
    // auto-push, remote directory browsing (`ListDir`), remote download (`PullStart`),
    // Privacy/Chroma toggles, and Co-op Laser Pings.
    let (file_sync_tx, mut file_sync_rx) =
        tokio::sync::mpsc::unbounded_channel::<FileSyncCommand>();
    let mut file_sync_handle = {
        let fs_session = Arc::clone(&live_session);
        let fs_window = window_handle.clone();
        let fs_cancels = Arc::clone(&active_cancels);
        let fs_key_gen = Arc::clone(&next_cancel_key);
        let fs_in_flight = Arc::clone(&outgoing_in_flight);
        let latest_dib_seq = Arc::new(AtomicU64::new(0));
        let mut fs_shutdown_rx = shutdown_tx.subscribe();
        rt.spawn(async move {
            loop {
                tokio::select! {
                    res = fs_shutdown_rx.changed() => {
                        if res.is_err() || *fs_shutdown_rx.borrow() {
                            if let Ok(list) = fs_cancels.lock() {
                                for (_, token) in list.iter() {
                                    token.store(true, Ordering::SeqCst);
                                }
                            }
                            break;
                        }
                    }
                    maybe_cmd = file_sync_rx.recv() => {
                        let Some(cmd) = maybe_cmd else {
                            break;
                        };
                        match cmd {
                            FileSyncCommand::CancelActiveTransfer => {
                                if let Ok(list) = fs_cancels.lock() {
                                    for (_, token) in list.iter() {
                                        token.store(true, Ordering::SeqCst);
                                    }
                                }
                            }
                            FileSyncCommand::SetPrivacyMode(enabled) => {
                                let sess = fs_session.current();
                                let wh = fs_window.clone();
                                tokio::spawn(async move {
                                    if let Err(err) = sess.set_privacy_mode(enabled).await {
                                        tracing::warn!(
                                            enabled,
                                            error = %err,
                                            "failed to send SetPrivacyMode to host"
                                        );
                                        wh.set_file_transfer_toast(pick(
                                            format!("Privacy Mode fallita: {err}"),
                                            format!("Privacy Mode failed: {err}"),
                                        ));
                                    }
                                });
                            }
                            FileSyncCommand::SetChromaMode(mode) => {
                                let sess = fs_session.current();
                                let wh = fs_window.clone();
                                tokio::spawn(async move {
                                    if let Err(err) = sess.set_chroma_mode(mode).await {
                                        tracing::warn!(
                                            mode = ?mode,
                                            error = %err,
                                            "failed to send SetChromaMode to host"
                                        );
                                        wh.set_file_transfer_toast(pick(
                                            format!("Cambio nitidezza fallito: {err}"),
                                            format!("Sharpness switch failed: {err}"),
                                        ));
                                    }
                                });
                            }
                            FileSyncCommand::SendLaserPing {
                                x_norm,
                                y_norm,
                                color_idx,
                            } => {
                                let sess = fs_session.current();
                                tokio::spawn(async move {
                                    if let Err(err) =
                                        sess.send_laser_ping(x_norm, y_norm, color_idx).await
                                    {
                                        tracing::debug!(
                                            x_norm,
                                            y_norm,
                                            color_idx,
                                            error = %err,
                                            "failed to send co-op laser ping to host"
                                        );
                                    }
                                });
                            }
                            FileSyncCommand::SendClipboardV2(payload) => {
                                let sess = fs_session.current();
                                tokio::spawn(async move {
                                    if let Err(err) = sess.send_clipboard_v2(payload).await {
                                        tracing::debug!(
                                            error = %err,
                                            "failed to send ClipboardV2 payload to host"
                                        );
                                    }
                                });
                            }
                            FileSyncCommand::EncodeAndSendDib { dib_bytes } => {
                                let seq = latest_dib_seq.fetch_add(1, Ordering::AcqRel) + 1;
                                let latest_seq = Arc::clone(&latest_dib_seq);
                                let sess = fs_session.current();
                                let wh = fs_window.clone();
                                tokio::spawn(async move {
                                    let encoded = tokio::task::spawn_blocking(move || {
                                        encode_dib_to_clipboard_payload(&dib_bytes)
                                    })
                                    .await;
                                    if latest_seq.load(Ordering::Acquire) != seq {
                                        return;
                                    }
                                    match encoded {
                                        Ok(Ok(payload)) => {
                                            wh.record_sent_clipboard_hash(payload.content_hash());
                                            if let Err(err) = sess.send_clipboard(payload) {
                                                tracing::debug!(
                                                    error = %err,
                                                    "failed to send WIC-encoded clipboard PNG"
                                                );
                                            }
                                        }
                                        Ok(Err(err)) => {
                                            tracing::debug!(
                                                error = %err,
                                                "failed to encode local CF_DIB clipboard to PNG"
                                            );
                                        }
                                        Err(err) => {
                                            tracing::debug!(
                                                error = %err,
                                                "local CF_DIB encoding task aborted"
                                            );
                                        }
                                    }
                                });
                            }
                            FileSyncCommand::ListRemoteDir { path } => {
                                fs_window.set_remote_dir_loading(true);
                                let sess = fs_session.current();
                                let wh = fs_window.clone();
                                tokio::spawn(async move {
                                    match sess.open_file_transfer_stream().await {
                                        Ok((send, recv)) => {
                                            match request_list_dir(send, recv, &path).await {
                                                Ok(resp) => wh.update_remote_dir(resp),
                                                Err(err) => wh.set_remote_dir_error(pick(
                                                    format!("Errore browse: {err}"),
                                                    format!("Browse error: {err}"),
                                                )),
                                            }
                                        }
                                        Err(err) => wh.set_remote_dir_error(pick(
                                            format!("Stream non disponibile: {err}"),
                                            format!("Stream unavailable: {err}"),
                                        )),
                                    }
                                });
                            }
                            FileSyncCommand::PushPaths {
                                paths,
                                smart_exclude,
                                place_in_clipboard,
                                clipboard_limits,
                                from_drop,
                            } => {
                                if fs_in_flight
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_err()
                                {
                                    fs_window.set_file_transfer_toast(tr(
                                        "Trasferimento già in corso: attendi o annulla",
                                    ));
                                    continue;
                                }
                                let sess = fs_session.current();
                                let wh = fs_window.clone();
                                let cancels = Arc::clone(&fs_cancels);
                                let key = fs_key_gen.fetch_add(1, Ordering::Relaxed);
                                let in_flight_flag = Arc::clone(&fs_in_flight);
                                tokio::spawn(async move {
                                    let cancel_token: FileTransferCancelToken =
                                        Arc::new(AtomicBool::new(false));
                                    if let Ok(mut list) = cancels.lock() {
                                        list.push((key, Arc::clone(&cancel_token)));
                                    }
                                    let _guard = CancelRegistrationGuard {
                                        key,
                                        cancels,
                                        outgoing_flag: Some(in_flight_flag),
                                    };

                                    let scan_res = tokio::task::spawn_blocking(move || {
                                        scan_client_push_paths(&paths, smart_exclude, from_drop)
                                    })
                                    .await;
                                    let bundle = match scan_res {
                                        Ok(Ok(b)) => b,
                                        Ok(Err(err)) => {
                                            wh.set_file_transfer_error(pick(
                                                format!("Scansione: {err}"),
                                                format!("Scan: {err}"),
                                            ));
                                            return;
                                        }
                                        Err(err) => {
                                            wh.set_file_transfer_error(pick(
                                                format!("Scansione interrotta: {err}"),
                                                format!("Scan interrupted: {err}"),
                                            ));
                                            return;
                                        }
                                    };

                                    if clipboard_limits
                                        && (bundle.total_bytes > MAX_CLIPBOARD_AUTO_PUSH_BYTES
                                            || bundle.files.len() > MAX_CLIPBOARD_AUTO_PUSH_FILES)
                                    {
                                        wh.set_file_transfer_toast(tr(
                                            "File appunti > 256 MiB: trascina sulla finestra",
                                        ));
                                        return;
                                    }

                                    let transfer_id = generate_transfer_id();
                                    let total_files =
                                        u32::try_from(bundle.files.len()).unwrap_or(u32::MAX);
                                    wh.update_file_transfer_progress(FileTransferProgress {
                                        transfer_id,
                                        direction: FileTransferDirection::Upload,
                                        root_name: bundle.root_name.clone(),
                                        current_file: String::new(),
                                        files_done: 0,
                                        total_files,
                                        bytes_done: 0,
                                        total_bytes: bundle.total_bytes,
                                        bytes_per_sec: 0,
                                        excluded_dirs: bundle.excluded_dirs_count,
                                        finished: false,
                                        success: false,
                                        saved_path: None,
                                        error: None,
                                    });

                                    let wh_prog = wh.clone();
                                    let on_progress: ProgressCallback = Arc::new(move |prog| {
                                        wh_prog.update_file_transfer_progress(prog);
                                    });
                                    let res = send_push_with_v017_fallback(
                                        &sess,
                                        transfer_id,
                                        &bundle,
                                        smart_exclude,
                                        place_in_clipboard,
                                        cancel_token,
                                        on_progress,
                                    )
                                    .await;

                                    match res {
                                        Ok(ack) if ack.ok => {
                                            let toast = if place_in_clipboard {
                                                Some(
                                                    tr("✓ File pronti per Ctrl+V su Host")
                                                        .to_owned(),
                                                )
                                            } else {
                                                None
                                            };
                                            wh.set_file_transfer_success(
                                                bundle.root_name,
                                                ack.saved_paths.first().cloned(),
                                                total_files,
                                                bundle.total_bytes,
                                                bundle.excluded_dirs_count,
                                                toast,
                                            );
                                        }
                                        Ok(ack) => {
                                            wh.set_file_transfer_error(
                                                ack.error.unwrap_or_else(|| {
                                                    tr("Host ha rifiutato il trasferimento")
                                                        .to_owned()
                                                }),
                                            );
                                        }
                                        Err(FileSyncError::Cancelled) => {
                                            wh.set_file_transfer_error(tr(
                                                "Trasferimento annullato",
                                            ));
                                        }
                                        Err(err) => {
                                            wh.set_file_transfer_error(pick(
                                                format!("Invio fallito: {err}"),
                                                format!("Upload failed: {err}"),
                                            ));
                                        }
                                    }
                                });
                            }
                            FileSyncCommand::PullRemotePath {
                                remote_path,
                                smart_exclude,
                            } => {
                                if fs_in_flight
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_err()
                                {
                                    fs_window.set_file_transfer_toast(tr(
                                        "Trasferimento già in corso: attendi o annulla",
                                    ));
                                    continue;
                                }
                                let sess = fs_session.current();
                                let wh = fs_window.clone();
                                let cancels = Arc::clone(&fs_cancels);
                                let key = fs_key_gen.fetch_add(1, Ordering::Relaxed);
                                let in_flight_flag = Arc::clone(&fs_in_flight);
                                tokio::spawn(async move {
                                    let cancel_token: FileTransferCancelToken =
                                        Arc::new(AtomicBool::new(false));
                                    if let Ok(mut list) = cancels.lock() {
                                        list.push((key, Arc::clone(&cancel_token)));
                                    }
                                    let _guard = CancelRegistrationGuard {
                                        key,
                                        cancels,
                                        outgoing_flag: Some(in_flight_flag),
                                    };

                                    let dest_dir = default_client_receive_dir();
                                    if let Err(err) = std::fs::create_dir_all(&dest_dir) {
                                        wh.set_file_transfer_error(pick(
                                            format!("Cartella Ricevuti: {err}"),
                                            format!("Received folder: {err}"),
                                        ));
                                        return;
                                    }
                                    let transfer_id = generate_transfer_id();

                                    let display_name = remote_path
                                        .rsplit(['\\', '/'])
                                        .find(|s| !s.is_empty())
                                        .unwrap_or(&remote_path)
                                        .to_owned();
                                    wh.update_file_transfer_progress(FileTransferProgress {
                                        transfer_id,
                                        direction: FileTransferDirection::Download,
                                        root_name: display_name,
                                        current_file: String::new(),
                                        files_done: 0,
                                        total_files: 0,
                                        bytes_done: 0,
                                        total_bytes: 0,
                                        bytes_per_sec: 0,
                                        excluded_dirs: 0,
                                        finished: false,
                                        success: false,
                                        saved_path: None,
                                        error: None,
                                    });

                                    let wh_prog = wh.clone();
                                    let on_progress: ProgressCallback = Arc::new(move |prog| {
                                        wh_prog.update_file_transfer_progress(prog);
                                    });
                                    match request_pull_with_v017_fallback(
                                        &sess,
                                        transfer_id,
                                        &remote_path,
                                        smart_exclude,
                                        &dest_dir,
                                        cancel_token,
                                        on_progress,
                                    )
                                    .await
                                    {
                                        Ok(res) => {
                                            let saved_first = res.saved_paths.first().cloned();
                                            let toast = if !res.saved_paths.is_empty() {
                                                let paths: Vec<PathBuf> = res
                                                    .saved_paths
                                                    .iter()
                                                    .map(PathBuf::from)
                                                    .collect();
                                                wh.apply_remote_clipboard_files(paths);
                                                Some(
                                                    tr(
                                                        "✓ Scaricato dal PC remoto — pronto per Ctrl+V!",
                                                    )
                                                    .to_owned(),
                                                )
                                            } else {
                                                None
                                            };
                                            wh.set_file_transfer_success(
                                                res.root_name,
                                                saved_first,
                                                res.files_count,
                                                res.total_bytes,
                                                res.excluded_dirs_count,
                                                toast,
                                            );
                                        }
                                        Err(FileSyncError::Cancelled) => {
                                            wh.set_file_transfer_error(tr("Download annullato"));
                                        }
                                        Err(err) => {
                                            wh.set_file_transfer_error(pick(
                                                format!("Download fallito: {err}"),
                                                format!("Download failed: {err}"),
                                            ));
                                        }
                                    }
                                });
                            }
                        }
                    }
                }
            }
        })
    };

    let pump_gamepad = Arc::clone(&gamepad_slot);
    let pump_mic = Arc::clone(&mic_slot);
    let pump_focus_flag = Arc::clone(&window_focus_flag);
    let pump_audio_mute = audio_mute_flag.clone();
    let pump_cancels = Arc::clone(&active_cancels);
    let pump_cancel_key = Arc::clone(&next_cancel_key);
    let reconnect_opts = opts.clone();
    let reconnect_hello = hello.clone();
    let reconnect_host_platform = welcome.host_platform;
    let mut pump_handle = rt.spawn(async move {
        let mut last_drop_idr: Option<Instant> = None;
        let mut last_persisted_wol: Option<(String, Option<String>)> = None;
        let mut wol_updates_this_session: u8 = 0;
        let cancel_notify = pump_window.reconnect_cancel_notify();
        let ctrl_c = tokio::signal::ctrl_c();
        tokio::pin!(ctrl_c);
        let client_net_kind = classify_client_network_kind_host(
            reconnect_opts
                .endpoint
                .as_ref()
                .or_else(|| reconnect_opts.endpoints.first())
                .map(|ep| ep.host.as_str()),
        );
        let mut telemetry_v2_tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(3),
            Duration::from_secs(15),
        );
        telemetry_v2_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            let disconnect_reason: Option<String> = tokio::select! {
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                    None
                }
                _ = &mut ctrl_c => {
                    tracing::info!("Ctrl+C received; closing Velox viewer");
                    pump_window.mark_user_close_requested();
                    pump_live_session.current().disconnect("ctrl-c");
                    pump_window.request_close();
                    break;
                }
                _ = telemetry_v2_tick.tick() => {
                    let sess = pump_live_session.current();
                    let (battery_pct, charging) = read_local_power_telemetry();
                    let snapshot = AetherDeviceTelemetry {
                        schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                        battery_pct,
                        charging,
                        rtt_ms: Some(sess.current_rtt_ms()),
                        network_kind: client_net_kind,
                        cpu_pct: None,
                        gpu_pct: None,
                        wol_capable: false,
                    };
                    tokio::spawn(async move {
                        let _ = sess.send_telemetry_v2(snapshot).await;
                    });
                    None
                }
                maybe_event = client_events.recv() => {
                    match maybe_event {
                        None => Some("connection lost".to_owned()),
                        Some(ClientEvent::VideoFrame(frame)) => {
                            let work = EncodedVideoPacket {
                                codec: frame.codec,
                                timestamp_us: frame.timestamp_us,
                                is_keyframe: frame.is_keyframe,
                                payload: frame.payload,
                            };
                            if let Err(TrySendError::Full(dropped)) = video_tx.try_send(work) {
                                video_drop_flag.store(true, Ordering::Release);
                                tracing::debug!(
                                    is_keyframe = dropped.is_keyframe,
                                    "video decode queue full; dropped encoded frame"
                                );
                                if last_drop_idr
                                    .is_none_or(|t| t.elapsed() >= DROP_KEYFRAME_COOLDOWN)
                                {
                                    last_drop_idr = Some(Instant::now());
                                    let _ = pump_live_session.current().request_keyframe();
                                }
                            }
                            None
                        }
                        Some(ClientEvent::AudioFrame(frame)) => {
                            if let Some(ref player) = audio_player {
                                player.push_opus_packet(frame.payload);
                            }
                            None
                        }
                        Some(ClientEvent::ClipboardReceived(payload)) => {
                            if supports_clipboard {
                                let _ = clip_tx.send(Some(payload));
                            }
                            None
                        }
                        Some(ClientEvent::Stats(stats)) => {
                            pump_window.update_stats(stats);
                            None
                        }
                        Some(ClientEvent::Disconnected { reason }) => Some(reason),
                        Some(ClientEvent::DisplayListUpdated {
                            displays,
                            active_index,
                        }) => {
                            pump_window.update_displays(displays, active_index);
                            None
                        }
                        Some(ClientEvent::HostTelemetryUpdated {
                            capture_us,
                            encode_us,
                            active_display,
                            display_count,
                            zero_copy,
                            fec_active,
                        }) => {
                            pump_window.update_host_telemetry(
                                capture_us,
                                encode_us,
                                active_display,
                                display_count,
                                zero_copy,
                                fec_active,
                            );
                            None
                        }
                        Some(ClientEvent::GamepadRumble {
                            controller_idx,
                            large_motor,
                            small_motor,
                        }) => {
                            if let Ok(gp) = pump_gamepad.lock() {
                                gp.apply_rumble(controller_idx, large_motor, small_motor);
                            }
                            None
                        }
                        Some(ClientEvent::CursorShape(shape)) => {
                            pump_window.update_cursor_shape(shape);
                            None
                        }
                        Some(ClientEvent::LaserPing {
                            x_norm,
                            y_norm,
                            color_idx,
                        }) => {
                            pump_window.push_laser_ping(x_norm, y_norm, color_idx);
                            None
                        }
                        Some(ClientEvent::ClipboardV2(payload)) => {
                            if supports_clipboard
                                && !payload.sensitive_redacted
                                && !payload.content_utf8.is_empty()
                                && payload.mime.starts_with("text/")
                            {
                                let source = (!payload.source_device.trim().is_empty())
                                    .then_some(payload.source_device);
                                pump_window.enqueue_remote_clipboard_text_v2(
                                    payload.content_utf8,
                                    source,
                                );
                            }
                            None
                        }
                        Some(ClientEvent::FileTransferV2(ctrl)) => {
                            tracing::debug!(
                                transfer_id = %ctrl.transfer_id,
                                action = ?ctrl.action,
                                root = %ctrl.root_name,
                                transferred = ctrl.transferred_bytes,
                                total = ctrl.total_bytes,
                                "received FileTransferV2 control update from host"
                            );
                            None
                        }
                        Some(ClientEvent::MediaControlV2(ctrl)) => {
                            if let Some(ref pb) = ctrl.playback_state {
                                tracing::debug!(
                                    is_playing = pb.is_playing,
                                    title = %pb.title,
                                    artist = %pb.artist,
                                    "received MediaControlV2 playback state from host"
                                );
                            } else {
                                tracing::debug!(
                                    command = ?ctrl.command,
                                    volume_percent = ?ctrl.volume_percent,
                                    muted = ?ctrl.muted,
                                    "received MediaControlV2 control update from host"
                                );
                            }
                            None
                        }
                        Some(ClientEvent::TelemetryV2(tel)) => {
                            tracing::debug!(
                                battery_pct = ?tel.battery_pct,
                                charging = tel.charging,
                                rtt_ms = ?tel.rtt_ms,
                                network_kind = ?tel.network_kind,
                                "received TelemetryV2 snapshot from host"
                            );
                            pump_window.update_host_device_telemetry(tel);
                            None
                        }
                        Some(ClientEvent::RemoteInputV2(ctrl)) => {
                            tracing::debug!(
                                mode = ?ctrl.mode,
                                video_enabled = ctrl.video_enabled,
                                haptics_enabled = ctrl.haptics_enabled,
                                "received RemoteInputV2 acknowledgement from host"
                            );
                            None
                        }
                        Some(ClientEvent::KvmV2(ctrl)) => {
                            tracing::debug!(
                                action = ?ctrl.action,
                                edge = ?ctrl.edge,
                                display_index = ctrl.display_index,
                                monitor_count = ctrl.monitor_count,
                                norm_pos = ctrl.norm_pos,
                                "received KvmV2 multi-monitor topology/edge control update"
                            );
                            None
                        }
                        Some(ClientEvent::RezumeV2(handoff)) => {
                            tracing::debug!(
                                handoff_id = %handoff.handoff_id,
                                kind = ?handoff.kind,
                                source = %handoff.source_device,
                                position_secs = ?handoff.position_secs,
                                "received RezumeV2 continuity handoff from host"
                            );
                            let outcome =
                                process_incoming_rezume_v2(&handoff, supports_clipboard);
                            if let Some(clip_text) = outcome.clipboard_text {
                                pump_window.enqueue_remote_clipboard_text_v2(
                                    clip_text,
                                    outcome.source_device,
                                );
                            }
                            if let Some(toast) = outcome.toast {
                                pump_window.set_file_transfer_toast(toast);
                            }
                            None
                        }
                        Some(ClientEvent::NotificationV2(notif)) => {
                            tracing::debug!(
                                notification_id = %notif.notification_id,
                                action = ?notif.action,
                                app_name = %notif.app_name,
                                package_name = %notif.package_name,
                                "received NotificationV2 bridge event from host"
                            );
                            None
                        }
                        Some(ClientEvent::DropV2(drop_msg)) => {
                            tracing::debug!(
                                message_id = %drop_msg.message_id,
                                kind = ?drop_msg.kind,
                                sender = %drop_msg.sender_device,
                                "received DropV2 message from host"
                            );
                            let outcome =
                                process_incoming_drop_v2(&drop_msg, supports_clipboard);
                            if let Some(clip_text) = outcome.clipboard_text {
                                pump_window.enqueue_remote_clipboard_text_v2(
                                    clip_text,
                                    outcome.source_device,
                                );
                            }
                            if let Some(toast) = outcome.toast {
                                pump_window.set_file_transfer_toast(toast);
                            }
                            None
                        }
                        Some(ClientEvent::PhoneControlV2(phone_ctrl)) => {
                            tracing::debug!(
                                action = ?phone_ctrl.action,
                                timestamp_unix = phone_ctrl.timestamp_unix,
                                "received PhoneControlV2 event in Windows viewer (ignored)"
                            );
                            None
                        }
                        Some(ClientEvent::PhoneDataV2(phone_data)) => {
                            tracing::debug!(
                                request_id = %phone_data.request_id,
                                timestamp_unix = phone_data.timestamp_unix,
                                "received PhoneDataV2 event in Windows viewer (ignored)"
                            );
                            None
                        }
                        Some(ClientEvent::CompanionV3(packet)) => {
                            tracing::debug!(
                                schema_version = packet.schema_version,
                                "received CompanionV3 event in Windows viewer (ignored)"
                            );
                            None
                        }
                        Some(ClientEvent::HostWolInfo {
                            mac_address,
                            lan_ip,
                        }) => {
                            if let Some(canonical_mac) = normalize_mac_address(&mac_address) {
                                let clean_lan_ip = validate_wol_lan_ip(lan_ip.as_deref());
                                let wol_key = (canonical_mac.clone(), clean_lan_ip.clone());
                                if last_persisted_wol.as_ref() != Some(&wol_key)
                                    && wol_updates_this_session < MAX_WOL_PERSISTS_PER_SESSION
                                {
                                    last_persisted_wol = Some(wol_key);
                                    wol_updates_this_session =
                                        wol_updates_this_session.saturating_add(1);
                                    let target_velox_id = reconnect_opts
                                        .cloud_target_id
                                        .clone()
                                        .or_else(|| reconnect_opts.peer_id.clone());
                                    let peer_cert_sha256 = pump_live_session
                                        .current()
                                        .welcome()
                                        .peer_cert_sha256
                                        .clone()
                                        .or_else(|| reconnect_opts.cert_sha256.clone());
                                    tokio::task::spawn_blocking(move || {
                                        let Some(friends_path) = default_friends_store_path()
                                        else {
                                            return;
                                        };
                                        match persist_host_wol_info_to_friends_file(
                                            &friends_path,
                                            target_velox_id.as_deref(),
                                            peer_cert_sha256.as_deref(),
                                            &canonical_mac,
                                            clean_lan_ip.as_deref(),
                                        ) {
                                            Ok(true) => {
                                                tracing::info!(
                                                    mac = %canonical_mac,
                                                    lan_ip = clean_lan_ip.as_deref().unwrap_or("none"),
                                                    "persisted learned HostWolInfo metadata into friends.json"
                                                );
                                            }
                                            Ok(false) => {
                                                tracing::debug!(
                                                    mac = %canonical_mac,
                                                    lan_ip = clean_lan_ip.as_deref().unwrap_or("none"),
                                                    "HostWolInfo received; friends.json unchanged"
                                                );
                                            }
                                            Err(err) => {
                                                tracing::debug!(
                                                    error = %err,
                                                    "skipped persisting HostWolInfo into friends.json"
                                                );
                                            }
                                        }
                                    });
                                }
                            } else {
                                tracing::debug!("ignoring HostWolInfo with invalid MAC address");
                            }
                            None
                        }
                    }
                }
            };

            let Some(reason) = disconnect_reason else {
                continue;
            };

            if !should_auto_reconnect_on_disconnect(
                &reason,
                pump_window.is_user_close_requested(),
                pump_window.is_reconnect_cancelled(),
            ) {
                tracing::info!(
                    reason = %reason,
                    "remote host disconnected (non-retryable or user closed); closing viewer"
                );
                pump_window.request_close();
                break;
            }

            // Transient network / roaming drop (Wi-Fi <-> 5G): keep the ViewerWindow alive and
            // run exponential backoff `1s -> 2s -> 4s -> 6s` (4 attempts) with instant Esc abort.
            tracing::warn!(
                reason = %reason,
                "transient network disconnect detected; starting transparent auto-reconnect"
            );

            if let Ok(list) = pump_cancels.lock() {
                for (_, token) in list.iter() {
                    token.store(true, Ordering::SeqCst);
                }
            }
            let old_sess = pump_live_session.current();
            old_sess.set_file_sync_handler(None);
            old_sess.disconnect("reconnecting");

            // Zero any active gamepad vibration immediately while offline.
            if let Ok(gp) = pump_gamepad.lock() {
                for slot in 0..4u8 {
                    gp.apply_rumble(slot, 0, 0);
                }
            }

            let total_attempts = RECONNECT_BACKOFF_SECS.len() as u8;
            let mut reconnected_events: Option<tokio::sync::mpsc::Receiver<ClientEvent>> = None;

            for (idx, &delay_secs) in RECONNECT_BACKOFF_SECS.iter().enumerate() {
                let attempt = (idx + 1) as u8;
                if pump_window.is_user_close_requested()
                    || pump_window.is_reconnect_cancelled()
                    || *shutdown_rx.borrow()
                {
                    break;
                }

                pump_window.set_reconnecting(Some((attempt, total_attempts)));
                tracing::info!(
                    attempt,
                    total_attempts,
                    backoff_secs = delay_secs,
                    "waiting before auto-reconnect attempt"
                );

                // Register cancel waiter BEFORE checking atomic flags so wakeups can never be lost.
                let sleep_cancelled = {
                    let cancel_fut = cancel_notify.notified();
                    tokio::pin!(cancel_fut);
                    cancel_fut.as_mut().enable();
                    if pump_window.is_user_close_requested()
                        || pump_window.is_reconnect_cancelled()
                        || *shutdown_rx.borrow()
                    {
                        true
                    } else {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(delay_secs)) => false,
                            _ = cancel_fut => true,
                            res = shutdown_rx.changed() => res.is_err() || *shutdown_rx.borrow(),
                            _ = &mut ctrl_c => {
                                pump_window.mark_user_close_requested();
                                true
                            }
                        }
                    }
                };
                if sleep_cancelled {
                    tracing::info!(attempt, "auto-reconnect cancelled by user during backoff");
                    break;
                }

                // Attempt full multi-path reconnection (LAN -> Tailscale -> IPv6 -> Cloud Punch -> Relay).
                let attempt_res = {
                    let cancel_fut = cancel_notify.notified();
                    tokio::pin!(cancel_fut);
                    cancel_fut.as_mut().enable();
                    if pump_window.is_user_close_requested()
                        || pump_window.is_reconnect_cancelled()
                        || *shutdown_rx.borrow()
                    {
                        None
                    } else {
                        tokio::select! {
                            res = connect_with_fallbacks(&reconnect_opts, &reconnect_hello) => Some(res),
                            _ = cancel_fut => None,
                            _ = shutdown_rx.changed() => None,
                            _ = &mut ctrl_c => {
                                pump_window.mark_user_close_requested();
                                None
                            }
                        }
                    }
                };

                let Some(connect_res) = attempt_res else {
                    tracing::info!(attempt, "auto-reconnect aborted by user during dial");
                    break;
                };

                match connect_res {
                    Ok((new_session, new_events)) => {
                        if pump_window.is_user_close_requested()
                            || pump_window.is_reconnect_cancelled()
                            || *shutdown_rx.borrow()
                        {
                            new_session.disconnect("reconnect cancelled");
                            break;
                        }

                        let new_session = Arc::new(new_session);
                        let new_welcome = new_session.welcome().clone();
                        install_incoming_file_sync_handler(
                            &new_session,
                            pump_window.clone(),
                            Arc::clone(&pump_cancels),
                            Arc::clone(&pump_cancel_key),
                        );

                        let replaced = pump_live_session.replace(Arc::clone(&new_session));
                        replaced.set_file_sync_handler(None);
                        replaced.disconnect("replaced by auto-reconnect");

                        // Re-attach GamepadManager to the fresh QUIC session off the async worker.
                        let new_gp = Arc::new(GamepadManager::spawn(
                            Arc::clone(&new_session),
                            Arc::clone(&pump_focus_flag),
                        ));
                        let prev_gp = pump_gamepad
                            .lock()
                            .ok()
                            .map(|mut guard| std::mem::replace(&mut *guard, new_gp));
                        if let Some(old_gp) = prev_gp {
                            let _ = tokio::task::spawn_blocking(move || old_gp.stop()).await;
                        }

                        // Re-attach MicCapturer preserving the user's live ON/OFF toggle state.
                        let prev_mic = pump_mic.lock().ok().and_then(|mut g| g.take());
                        let was_mic_enabled = prev_mic
                            .as_ref()
                            .is_some_and(|m| m.enabled_flag().load(Ordering::Acquire));
                        if let Some(mut old_mic) = prev_mic {
                            let _ = tokio::task::spawn_blocking(move || old_mic.stop()).await;
                        }
                        let wh_mic_re = pump_window.clone();
                        let new_mic = MicCapturer::spawn(
                            Arc::clone(&new_session),
                            Some(Arc::new(move |msg: &str| {
                                wh_mic_re.set_file_transfer_toast(msg.to_owned());
                            })),
                        );
                        let new_mic_flag = new_mic.enabled_flag();
                        let new_mic_wake = new_mic.wake_notifier();
                        if was_mic_enabled {
                            new_mic_flag.store(true, Ordering::Release);
                            new_mic_wake();
                        }
                        pump_window.swap_mic_binding(new_mic_flag, new_mic_wake);
                        if let Ok(mut guard) = pump_mic.lock() {
                            *guard = Some(new_mic);
                        }

                        // Force clean IDR resync in the video decoder and re-apply live prefs.
                        video_drop_flag.store(true, Ordering::Release);
                        pump_window.set_codec(new_welcome.selected_codec);
                        let _ = new_session.request_keyframe();

                        let (saved_profile, saved_chroma, saved_privacy, saved_display) =
                            pump_window.live_session_prefs();
                        let _ = new_session.set_quality_profile(saved_profile);
                        if let Some(ref mute_flag) = pump_audio_mute {
                            let muted = mute_flag.load(Ordering::Relaxed);
                            if muted {
                                let _ = new_session.set_audio_mute(true);
                            }
                        }
                        if saved_display != 0 {
                            let _ = new_session.switch_display(saved_display);
                        }
                        if saved_chroma != ChromaMode::Standard420 {
                            let _ = new_session.set_chroma_mode(saved_chroma).await;
                        }
                        if saved_privacy && reconnect_host_platform == PlatformKind::Windows {
                            let _ = new_session.set_privacy_mode(true).await;
                        }

                        pump_window.set_reconnecting(None);
                        pump_window.set_file_transfer_toast(tr("✓ Riconnesso automaticamente"));
                        tracing::info!(
                            attempt,
                            codec = ?new_welcome.selected_codec,
                            "auto-reconnect succeeded; session channels re-attached"
                        );
                        reconnected_events = Some(new_events);
                        break;
                    }
                    Err(err) => {
                        if is_non_retryable_connect_error(&err) {
                            tracing::error!(
                                attempt,
                                error = %err,
                                "auto-reconnect rejected by host/auth; aborting retries immediately"
                            );
                            break;
                        }
                        tracing::warn!(
                            attempt,
                            total_attempts,
                            error = %err,
                            "auto-reconnect attempt failed"
                        );
                    }
                }
            }

            if let Some(new_events) = reconnected_events {
                client_events = new_events;
                continue;
            }

            pump_window.set_reconnecting(None);
            pump_window.request_close();
            break;
        }
        // Explicitly drop channels and player inside the task so background workers exit cleanly.
        drop(video_tx);
        drop(clip_tx);
        drop(audio_player);
    });

    let window_result = run_viewer_window(
        ViewerWindowConfig {
            host_platform: welcome.host_platform,
            capabilities: welcome.capabilities,
            initial_video_width: welcome.width,
            initial_video_height: welcome.height,
            initial_codec: welcome.selected_codec,
            initial_profile: opts.profile,
            screen_width: caps.primary_width,
            screen_height: caps.primary_height,
            start_fullscreen: opts.fullscreen,
            initial_vsync: opts.vsync,
            preferred_graphics_engine: opts.graphics_engine,
            initial_immersive: opts.immersive,
            show_overlay_button: opts.show_overlay_button,
            show_stats_hud: opts.show_stats_hud,
            initial_relative_mouse: opts.relative_mouse,
            initial_resolution_choice: opts.resolution_mode.to_overlay_choice(),
            initial_chroma_mode: active_chroma_mode,
            initial_privacy_mode: active_privacy_mode,
            audio_mute_flag,
            mic_enabled_flag,
            mic_wake_fn,
            window_focus_flag: Arc::clone(&window_focus_flag),
            session: Arc::clone(&live_session),
            file_sync_tx,
        },
        window_handle.clone(),
    );

    // Ensure any active auto-reconnect loop wakes and aborts immediately on viewer window close.
    window_handle.mark_user_close_requested();
    window_focus_flag.store(false, Ordering::Release);
    let _ = shutdown_tx.send(true);

    let active_sess = live_session.current();
    active_sess.set_file_sync_handler(None);
    if let Ok(list) = active_cancels.lock() {
        for (_, token) in list.iter() {
            token.store(true, Ordering::SeqCst);
        }
    }
    active_sess.disconnect("viewer closed");
    rt.block_on(async {
        if tokio::time::timeout(Duration::from_secs(2), &mut pump_handle)
            .await
            .is_err()
        {
            pump_handle.abort();
            let _ = tokio::time::timeout(Duration::from_millis(500), &mut pump_handle).await;
        }
        // If auto-reconnect swapped in a brand-new session right before shutdown finished, ensure
        // it also receives a clean Disconnect frame and detaches its file-sync handler.
        let final_sess = live_session.current();
        if !Arc::ptr_eq(&final_sess, &active_sess) {
            final_sess.set_file_sync_handler(None);
            final_sess.disconnect("viewer closed");
        }
        if tokio::time::timeout(Duration::from_secs(1), &mut file_sync_handle)
            .await
            .is_err()
        {
            file_sync_handle.abort();
        }
        if let Some(mut handle) = clip_handle {
            if tokio::time::timeout(Duration::from_secs(1), &mut handle)
                .await
                .is_err()
            {
                handle.abort();
            }
        }
    });
    if let Ok(mut guard) = mic_slot.lock() {
        if let Some(mut mic) = guard.take() {
            mic.stop();
        }
    }
    if let Ok(gp) = gamepad_slot.lock() {
        gp.stop();
    }
    if let Some(thread) = video_thread {
        let _ = thread.join();
    }
    rt.shutdown_timeout(Duration::from_secs(2));

    window_result?;
    Ok(())
}

/// Scans outbound paths for Ag-Sync upload. When `from_drop` is true (UIPI-allowed `WM_DROPFILES`
/// into a potentially elevated viewer), enforces strict `validate_safe_drop_paths` +
/// `is_forbidden_sensitive_transfer_path` filtering to prevent system/credential exfiltration.
fn scan_client_push_paths(
    paths: &[PathBuf],
    smart_exclude: bool,
    from_drop: bool,
) -> Result<ScannedBundle, FileSyncError> {
    if !from_drop {
        return scan_paths_for_transfer(paths, smart_exclude);
    }
    let mut raw_strings = Vec::with_capacity(paths.len());
    for p in paths {
        let Some(s) = p.to_str() else {
            return Err(FileSyncError::InvalidPath {
                path: p.to_string_lossy().into_owned(),
                reason: "non-UTF-8 path rejected on drop",
            });
        };
        raw_strings.push(s.to_owned());
    }
    let validated = validate_safe_drop_paths(&raw_strings)?;
    let filter: PathAllowFilter = Arc::new(|p: &Path| !is_forbidden_sensitive_transfer_path(p));
    scan_paths_for_transfer_with_filter(&validated, smart_exclude, Some(&filter))
}

pub fn run_cli() -> ExitCode {
    run_cli_from_args(std::env::args_os())
}

/// Runs a viewer session directly in-process (e.g. as an automatic fallback when `Velox.exe`
/// cannot re-spawn itself due to OneDrive/reparse attributes, moved binaries, or antivirus rules).
/// `args` must include the leading program-name element (`argv[0]`), matching `run_cli_from_args`.
pub fn run_viewer_in_process<I, T>(args: I) -> Result<(), String>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    init_tracing();
    let args_vec: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if let Some(lang) = extract_language_hint(&args_vec) {
        set_ui_language(lang);
    }
    let mode = parse_args(args_vec).map_err(|err| err.to_string())?;
    match mode {
        RunMode::Connect(opts) => run_connect_session(*opts).map_err(|err| err.to_string()),
        RunMode::Help => {
            print_usage();
            Ok(())
        }
        RunMode::Default | RunMode::Check => {
            run_self_tests().map(|_| ()).map_err(|err| err.to_string())
        }
    }
}

pub fn run_cli_from_args<I, T>(args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    init_tracing();
    let args_vec: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if let Some(lang) = extract_language_hint(&args_vec) {
        set_ui_language(lang);
    }

    let mode = match parse_args(args_vec) {
        Ok(mode) => mode,
        Err(err) => {
            tracing::error!(error = %err, "invalid command-line arguments");
            return ExitCode::FAILURE;
        }
    };

    let mode_name = mode.as_str();
    match mode {
        RunMode::Help => {
            print_usage();
            ExitCode::SUCCESS
        }
        RunMode::Default | RunMode::Check => {
            init_dpi_awareness();
            let caps = probe_capabilities();
            let resolution = format!("{}x{}", caps.primary_width, caps.primary_height);
            let dxgi_adapter = caps.dxgi_adapter_name.as_deref().unwrap_or("unavailable");

            match run_self_tests() {
                Ok(summary) => {
                    tracing::info!(
                        mode = mode_name,
                        version = CORE_VERSION,
                        protocol = PROTOCOL_VERSION,
                        default_port = DEFAULT_PORT,
                        resolution = %resolution,
                        display_ready = caps.has_valid_display(),
                        dxgi_adapter = %dxgi_adapter,
                        media_foundation_ready = caps.media_foundation_available,
                        self_test = "ok",
                        fragments = summary.fragments,
                        control_messages_verified = summary.control_messages,
                        input_events_verified = summary.input_events,
                        "velox-client ready"
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    tracing::error!(
                        mode = mode_name,
                        version = CORE_VERSION,
                        protocol = PROTOCOL_VERSION,
                        default_port = DEFAULT_PORT,
                        resolution = %resolution,
                        display_ready = caps.has_valid_display(),
                        dxgi_adapter = %dxgi_adapter,
                        media_foundation_ready = caps.media_foundation_available,
                        self_test = "failed",
                        error = %err,
                        "velox-client self-test failed"
                    );
                    ExitCode::FAILURE
                }
            }
        }
        RunMode::Connect(opts) => match run_connect_session(*opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(mode = mode_name, error = %err, "velox-client session failed");
                ExitCode::FAILURE
            }
        },
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct RezumeClientOutcome {
    clipboard_text: Option<String>,
    source_device: Option<String>,
    toast: Option<String>,
}

fn sanitize_rezume_label(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::new();
    let mut last_was_space = false;
    for ch in raw.chars() {
        let is_bidi = matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        );
        if ch.is_control() || is_bidi {
            continue;
        }
        if ch.is_whitespace() {
            if !cleaned.is_empty() && !last_was_space {
                cleaned.push(' ');
                last_was_space = true;
            }
        } else {
            cleaned.push(ch);
            last_was_space = false;
        }
    }
    let trimmed = cleaned.trim();
    let mut out = String::new();
    for (idx, ch) in trimmed.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn format_rezume_position(secs: u32) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Processes an incoming Aether v2 ReZume handoff (`ClientEvent::RezumeV2`) safely:
/// - Validates HTTP(S) URLs strictly via `validate_safe_http_url` (never auto-opens on ViewOnly
///   or without explicit user click in Clipboard History).
/// - Inserts validated `Url`, `MediaTimestamp` (with safe HTTP(S) URL), and `TextNote` into the
///   viewer's `clipboard_history` when `supports_clipboard` is enabled.
/// - Emits a sanitized bilingual overlay toast so the user can open links in 1 click.
fn process_incoming_rezume_v2(
    handoff: &AetherRezumeHandoff,
    supports_clipboard: bool,
) -> RezumeClientOutcome {
    let source = {
        let clean = sanitize_rezume_label(&handoff.source_device, 32);
        (!clean.is_empty()).then_some(clean)
    };
    match handoff.kind {
        AetherRezumeKind::Url | AetherRezumeKind::MediaTimestamp => {
            let Ok(safe_url) = validate_safe_http_url(&handoff.payload) else {
                tracing::debug!(
                    handoff_id = %handoff.handoff_id,
                    kind = ?handoff.kind,
                    "ignoring RezumeV2 handoff without safe HTTP(S) URL"
                );
                return RezumeClientOutcome::default();
            };
            if !supports_clipboard {
                let toast = match source.as_deref() {
                    Some(src) => pick(
                        format!("ReZume da {src} (Solo Vista): apertura disattivata"),
                        format!("ReZume from {src} (View-Only): open disabled"),
                    ),
                    None => tr("ReZume ricevuto (Solo Vista): apertura disattivata").to_owned(),
                };
                return RezumeClientOutcome {
                    clipboard_text: None,
                    source_device: None,
                    toast: Some(toast),
                };
            }
            let pos_suffix = handoff
                .position_secs
                .map(|s| format!(" ({})", format_rezume_position(s)))
                .unwrap_or_default();
            let toast = match source.as_deref() {
                Some(src) => pick(
                    format!("ReZume da {src}{pos_suffix}: link pronto in Appunti"),
                    format!("ReZume from {src}{pos_suffix}: link ready in Clipboard"),
                ),
                None if !pos_suffix.is_empty() => pick(
                    format!("ReZume{pos_suffix}: link pronto in Cronologia Appunti"),
                    format!("ReZume{pos_suffix}: link ready in Clipboard History"),
                ),
                None => tr("ReZume: link pronto in Cronologia Appunti").to_owned(),
            };
            RezumeClientOutcome {
                clipboard_text: Some(safe_url),
                source_device: source,
                toast: Some(toast),
            }
        }
        AetherRezumeKind::TextNote => {
            if !supports_clipboard || handoff.payload.trim().is_empty() {
                return RezumeClientOutcome::default();
            }
            let toast = match source.as_deref() {
                Some(src) => pick(
                    format!("ReZume da {src}: nota aggiunta agli Appunti"),
                    format!("ReZume from {src}: note added to Clipboard"),
                ),
                None => tr("ReZume: nota aggiunta in Cronologia Appunti").to_owned(),
            };
            RezumeClientOutcome {
                clipboard_text: Some(handoff.payload.clone()),
                source_device: source,
                toast: Some(toast),
            }
        }
        AetherRezumeKind::FilePath => RezumeClientOutcome::default(),
    }
}

/// Processes an incoming Aether v2 Drop message (`ClientEvent::DropV2`) safely without blocking:
/// - Sanitizes sender & preview text (strips control/Bidi chars, bounds preview length).
/// - Emits a non-intrusive bilingual overlay toast (`Drop da <sender>: <preview>`).
/// - For `Text` and validated `Link`, enqueues text into the viewer clipboard/activity pipeline
///   when `supports_clipboard` is enabled.
fn process_incoming_drop_v2(
    msg: &AetherDropMessage,
    supports_clipboard: bool,
) -> RezumeClientOutcome {
    if msg.validate().is_err() {
        tracing::debug!(
            message_id = %msg.message_id,
            "ignoring invalid DropV2 message"
        );
        return RezumeClientOutcome::default();
    }
    let sender = {
        let clean = sanitize_rezume_label(&msg.sender_device, 28);
        if clean.is_empty() {
            None
        } else {
            Some(clean)
        }
    };
    let preview = match msg.kind {
        AetherDropKind::Text => sanitize_rezume_label(&msg.text, 64),
        AetherDropKind::Link => match validate_safe_http_url(&msg.text) {
            Ok(safe) => sanitize_rezume_label(&safe, 64),
            Err(_) => return RezumeClientOutcome::default(),
        },
        AetherDropKind::FileNotice | AetherDropKind::ImageNotice => {
            let fname = msg
                .file_name
                .as_deref()
                .map(|n| sanitize_rezume_label(n, 48))
                .filter(|n| !n.is_empty());
            match fname {
                Some(name) => name,
                None => sanitize_rezume_label(&msg.text, 64),
            }
        }
    };
    if preview.is_empty() {
        return RezumeClientOutcome::default();
    }
    let toast = match sender.as_deref() {
        Some(src) => pick(
            format!("Drop da {src}: {preview}"),
            format!("Drop from {src}: {preview}"),
        ),
        None => format!("Drop: {preview}"),
    };
    let clipboard_text = if supports_clipboard {
        match msg.kind {
            AetherDropKind::Text => {
                let trimmed = msg.text.trim();
                (!trimmed.is_empty()).then(|| msg.text.clone())
            }
            AetherDropKind::Link => validate_safe_http_url(&msg.text).ok(),
            AetherDropKind::FileNotice | AetherDropKind::ImageNotice => None,
        }
    } else {
        None
    };
    RezumeClientOutcome {
        clipboard_text,
        source_device: sender,
        toast: Some(toast),
    }
}

/// Validates an optional `HostWolInfo.lan_ip` string, accepting strictly private (`RFC 1918`)
/// or link-local (`169.254.0.0/16`) IPv4 literals with no whitespace or control characters.
fn validate_wol_lan_ip(raw: Option<&str>) -> Option<String> {
    let text = raw?;
    if text.trim() != text || text.chars().any(char::is_control) {
        return None;
    }
    let ip = text.parse::<Ipv4Addr>().ok()?;
    if !ip.is_private() && !ip.is_link_local() {
        return None;
    }
    Some(ip.to_string())
}

fn is_local_guest_invite_entry(entry: &FriendEntry) -> bool {
    entry.velox_id.starts_with("INV-") || entry.os.eq_ignore_ascii_case("invite")
}

#[cfg(windows)]
fn known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};

    // SAFETY: Queries Windows Known Folder API directly (immune to environment variable spoofing).
    unsafe {
        let pwstr =
            SHGetKnownFolderPath(folder_id, KF_FLAG_DEFAULT, HANDLE::default()).ok()?;
        let text = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        text.filter(|s| !s.is_empty()).map(PathBuf::from)
    }
}

#[cfg(windows)]
fn is_portable_mode_active() -> bool {
    if std::env::args_os().any(|arg| arg == "--portable") {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let marker = dir.join(PORTABLE_MARKER_FILENAME);
    let Ok(meta) = std::fs::symlink_metadata(&marker) else {
        return false;
    };
    meta.file_type().is_file() && !is_symlink_or_reparse_point(&marker)
}

/// Resolves the canonical `friends.json` path matching `velox-host-windows` (`default_config_dir`):
/// - Portable Edition (`--portable` or sibling `velox.portable`): `<exe_dir>\velox-data\friends.json`
///   (with fail-closed fallback to `%LOCALAPPDATA%\Velox-Portable\friends.json` if `<exe_dir>` fails
///   anti-reparse checks).
/// - Standard installation: `%ProgramData%\Velox\friends.json`.
fn default_friends_store_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramData};

        if is_portable_mode_active() {
            if let Ok(exe) = std::env::current_exe() {
                if let Some(exe_dir) = exe.parent() {
                    if ensure_no_reparse_in_path_chain(exe_dir).is_ok() {
                        let data_dir = exe_dir.join(PORTABLE_DATA_DIRNAME);
                        if data_dir.is_dir()
                            && !is_symlink_or_reparse_point(&data_dir)
                            && ensure_no_reparse_in_path_chain(&data_dir).is_ok()
                        {
                            return Some(data_dir.join(FRIENDS_FILENAME));
                        }
                    }
                }
            }
            let local_base = known_folder_path(&FOLDERID_LocalAppData).or_else(|| {
                std::env::var_os("LOCALAPPDATA")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })?;
            if ensure_no_reparse_in_path_chain(&local_base).is_ok() {
                let candidate = local_base.join("Velox-Portable");
                if candidate.is_dir()
                    && !is_symlink_or_reparse_point(&candidate)
                    && ensure_no_reparse_in_path_chain(&candidate).is_ok()
                {
                    return Some(candidate.join(FRIENDS_FILENAME));
                }
            }
            return None;
        }

        let program_data = known_folder_path(&FOLDERID_ProgramData)
            .or_else(|| {
                std::env::var_os("PROGRAMDATA")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        Some(program_data.join("Velox").join(FRIENDS_FILENAME))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

static FRIENDS_STORE_INPROC_LOCK: Mutex<()> = Mutex::new(());

#[cfg(windows)]
struct WinFriendsLockGuard {
    handle: windows::Win32::Foundation::HANDLE,
    held: bool,
}

#[cfg(windows)]
impl Drop for WinFriendsLockGuard {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::ReleaseMutex;

        if self.held && !self.handle.is_invalid() {
            // SAFETY: `self.handle` is a valid mutex owned by this thread (`WAIT_OBJECT_0` / `WAIT_ABANDONED`).
            unsafe {
                let _ = ReleaseMutex(self.handle);
            }
        }
        if !self.handle.is_invalid() {
            // SAFETY: `self.handle` is an owned Win32 HANDLE opened/created by this guard.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Serializes read-modify-write access to `friends.json` both in-process and cross-process
/// (`Global\VeloxFriendsLock` shared with `VeloxService` & Dashboard, falling back to
/// `Local\VeloxFriendsLock` for unprivileged/portable runs). Fails closed on lock timeout.
fn with_friends_store_lock<T>(f: impl FnOnce() -> T) -> Result<T, &'static str> {
    let _inproc = FRIENDS_STORE_INPROC_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{
            CreateMutexW, OpenMutexW, WaitForSingleObject, SYNCHRONIZATION_ACCESS_RIGHTS,
            SYNCHRONIZATION_SYNCHRONIZE,
        };

        const FRIENDS_LOCK_TIMEOUT_MS: u32 = 3_000;
        const MUTEX_MODIFY_STATE_MASK: u32 = 0x0001;

        let to_wide = |s: &str| -> Vec<u16> {
            std::ffi::OsStr::new(s)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };

        let global_name = to_wide("Global\\VeloxFriendsLock");
        let access =
            SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE_MASK);
        // SAFETY: `global_name` is NUL-terminated UTF-16; `OpenMutexW` never creates a weakly-ACL'd Global mutex.
        let handle = unsafe { OpenMutexW(access, false, PCWSTR::from_raw(global_name.as_ptr())) }
            .ok()
            .filter(|h| !h.is_invalid())
            .or_else(|| {
                let local_name = to_wide("Local\\VeloxFriendsLock");
                // SAFETY: `local_name` is NUL-terminated UTF-16; default DACL for non-admin/portable runs.
                unsafe { CreateMutexW(None, false, PCWSTR::from_raw(local_name.as_ptr())) }
                    .ok()
                    .filter(|h| !h.is_invalid())
            });

        let _os_guard = if let Some(h) = handle {
            // SAFETY: `h` is a valid mutex HANDLE; bounded 3s wait avoids deadlocks.
            let wait_res = unsafe { WaitForSingleObject(h, FRIENDS_LOCK_TIMEOUT_MS) };
            if wait_res == WAIT_OBJECT_0 || wait_res == WAIT_ABANDONED {
                if wait_res == WAIT_ABANDONED {
                    tracing::warn!(
                        "acquired abandoned VeloxFriendsLock mutex in viewer; continuing safely"
                    );
                }
                Some(WinFriendsLockGuard {
                    handle: h,
                    held: true,
                })
            } else {
                // SAFETY: `h` was not acquired, close handle without releasing mutex.
                unsafe {
                    let _ = CloseHandle(h);
                }
                return Err("timed out waiting for VeloxFriendsLock");
            }
        } else {
            None
        };

        Ok(f())
    }
    #[cfg(not(windows))]
    {
        Ok(f())
    }
}

fn find_matching_wol_friend_index(
    store: &FriendsStore,
    target_velox_id: Option<&str>,
    peer_cert_sha256: Option<&str>,
) -> Option<usize> {
    let clean_target_id = target_velox_id
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(raw_fp) = peer_cert_sha256.map(str::trim).filter(|s| !s.is_empty()) {
        // Cryptographic binding: when the live TLS 1.3 leaf certificate fingerprint is known,
        // NEVER let a peer update a friend entry whose stored `cert_sha256` differs.
        let norm_fp = normalize_fingerprint(raw_fp).ok()?;
        if let Some(vid) = clean_target_id {
            if let Some(idx) = store.entries.iter().position(|entry| {
                !is_local_guest_invite_entry(entry)
                    && entry.cert_sha256.eq_ignore_ascii_case(&norm_fp)
                    && entry.velox_id.eq_ignore_ascii_case(vid)
            }) {
                return Some(idx);
            }
        }
        return store.entries.iter().position(|entry| {
            !is_local_guest_invite_entry(entry)
                && entry.cert_sha256.eq_ignore_ascii_case(&norm_fp)
        });
    }

    let vid = clean_target_id?;
    store.entries.iter().position(|entry| {
        !is_local_guest_invite_entry(entry) && entry.velox_id.eq_ignore_ascii_case(vid)
    })
}

/// Safely persists learned `HostWolInfo` (`mac_address` and optional `lan_ip` if empty) into an
/// existing matching remote friend entry inside `path` under cross-process lock and atomic save.
///
/// Security & reliability invariants:
/// - Never creates `friends.json` if absent; returns `Ok(false)`.
/// - Rejects symlinks/reparse points on the parent chain, target file, and atomic `.tmp` sibling.
/// - Never touches `INV-*` / `"invite"` inbound guest entries.
/// - When `peer_cert_sha256` is known, binds the update strictly to the matching certificate.
/// - Skips disk writes when neither `mac_address` nor an empty `lan_ip` changed.
fn persist_host_wol_info_to_friends_file(
    path: &Path,
    target_velox_id: Option<&str>,
    peer_cert_sha256: Option<&str>,
    mac_address: &str,
    lan_ip: Option<&str>,
) -> Result<bool, String> {
    let Some(canonical_mac) = normalize_mac_address(mac_address) else {
        return Ok(false);
    };
    let clean_lan_ip = validate_wol_lan_ip(lan_ip);

    if target_velox_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
        && peer_cert_sha256
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
    {
        return Ok(false);
    }

    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err("friends store path has no parent directory".to_owned());
    };

    with_friends_store_lock(|| -> Result<bool, String> {
        ensure_no_reparse_in_path_chain(parent)
            .map_err(|err| format!("friends store parent failed anti-reparse check: {err}"))?;

        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(format!("failed to inspect friends store: {err}")),
        };
        if !meta.file_type().is_file() || is_symlink_or_reparse_point(path) {
            return Err("friends store is not a regular non-reparse file".to_owned());
        }

        let pid = std::process::id();
        let tmp_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => format!("{name}.{pid}.tmp"),
            None => format!("velox_friends.{pid}.tmp"),
        };
        let tmp_path = path.with_file_name(tmp_name);
        if is_symlink_or_reparse_point(&tmp_path) {
            return Err("friends store temp path is a symlink or reparse point".to_owned());
        }

        let mut store = FriendsStore::load(path);
        let Some(idx) =
            find_matching_wol_friend_index(&store, target_velox_id, peer_cert_sha256)
        else {
            return Ok(false);
        };

        let entry = &mut store.entries[idx];
        let mut changed = false;
        if entry.mac_address.as_deref() != Some(canonical_mac.as_str()) {
            entry.mac_address = Some(canonical_mac);
            changed = true;
        }
        if let Some(valid_lan_ip) = clean_lan_ip {
            if entry
                .lan_ip
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                entry.lan_ip = Some(valid_lan_ip);
                changed = true;
            }
        }
        if !changed {
            return Ok(false);
        }

        entry
            .validate()
            .map_err(|err| format!("updated friend entry failed validation: {err}"))?;
        store
            .save(path)
            .map_err(|err| format!("failed to save friends store atomically: {err}"))?;
        Ok(true)
    })
    .map_err(str::to_owned)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use velox_core::protocol::PairingPayload;
    use velox_core::security::encode_pairing_uri;

    #[test]
    fn self_tests_verify_packetizer_and_protocol_contracts() {
        let summary = run_self_tests().expect("packetizer and protocol self-tests succeed");
        assert!(
            summary.fragments > 1,
            "self-test must span multiple fragments to verify out-of-order reassembly"
        );
        assert_eq!(
            summary.fragments,
            SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD)
        );
        assert_eq!(summary.control_messages, 1);
        assert!(summary.input_events >= 5);
    }

    #[test]
    fn parse_args_handles_default_check_connect_help_and_errors() {
        let default_mode = parse_args(["velox-client"]).expect("default args");
        assert_eq!(default_mode, RunMode::Default);
        assert_eq!(default_mode.as_str(), "default");

        let check_mode = parse_args(["velox-client", "--check"]).expect("--check arg");
        assert_eq!(check_mode, RunMode::Check);
        assert_eq!(check_mode.as_str(), "check");

        let short_help = parse_args(["velox-client", "-h"]).expect("-h arg");
        assert_eq!(short_help, RunMode::Help);
        assert_eq!(short_help.as_str(), "help");

        let long_help = parse_args(["velox-client", "--help"]).expect("--help arg");
        assert_eq!(long_help, RunMode::Help);

        let connect_default_port =
            parse_args(["velox-client", "--connect", "192.168.1.50"]).expect("--connect IPv4");
        assert_eq!(
            connect_default_port,
            RunMode::Connect(Box::new(ConnectOptions::from_endpoint(TargetEndpoint {
                host: "192.168.1.50".to_owned(),
                port: DEFAULT_PORT,
            })))
        );
        assert_eq!(connect_default_port.as_str(), "connect");

        let connect_ipv6 =
            parse_args(["velox-client", "--connect", "[fe80::1%wlan0]:47984"])
                .expect("--connect bracketed IPv6");
        assert_eq!(
            connect_ipv6,
            RunMode::Connect(Box::new(ConnectOptions::from_endpoint(TargetEndpoint {
                host: "fe80::1%wlan0".to_owned(),
                port: 47984,
            })))
        );

        let connect_unbracketed_ipv6 =
            parse_args(["velox-client", "--connect", "::1"]).expect("--connect unbracketed IPv6");
        assert_eq!(
            connect_unbracketed_ipv6,
            RunMode::Connect(Box::new(ConnectOptions::from_endpoint(TargetEndpoint {
                host: "::1".to_owned(),
                port: DEFAULT_PORT,
            })))
        );

        let connect_equals = parse_args(["velox-client", "--connect=phone.local:50000"])
            .expect("--connect= form");
        assert_eq!(
            connect_equals,
            RunMode::Connect(Box::new(ConnectOptions::from_endpoint(TargetEndpoint {
                host: "phone.local".to_owned(),
                port: 50000,
            })))
        );

        assert!(matches!(
            parse_args(["velox-client", "--connect"]),
            Err(ClientError::MissingConnectTarget)
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "192.168.1.50:0"]),
            Err(ClientError::InvalidTarget(TargetParseError::ZeroPort))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect="]),
            Err(ClientError::InvalidTarget(TargetParseError::EmptyHost))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "192.168.1.50", "extra"]),
            Err(ClientError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect=192.168.1.50", "extra"]),
            Err(ClientError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--unknown"]),
            Err(ClientError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--check", "extra"]),
            Err(ClientError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--help", "extra"]),
            Err(ClientError::UnknownArgument(_))
        ));
    }

    #[test]
    fn parse_args_handles_pair_uri_and_advanced_connect_options() {
        let fp = "a1b2c3d4".repeat(8);
        let uri = encode_pairing_uri(&PairingPayload {
            host: "192.168.1.77".to_owned(),
            port: 47984,
            cert_sha256: fp.clone(),
            pairing_code: "ABCD-2345".to_owned(),
        })
        .expect("encode pairing uri");

        let paired = parse_args([
            "velox-client",
            "--pair",
            &uri,
            "--codec",
            "hevc",
            "--profile",
            "ultra",
            "--no-audio",
            "--dry-run",
        ])
        .expect("parse --pair with options");

        assert_eq!(
            paired,
            RunMode::Connect(Box::new(ConnectOptions {
                endpoint: Some(TargetEndpoint {
                    host: "192.168.1.77".to_owned(),
                    port: 47984,
                }),
                endpoints: Vec::new(),
                signaling: None,
                peer_id: None,
                cloud_url: None,
                cloud_from_id: None,
                cloud_target_id: None,
                relay: None,
                relay_token: None,
                pairing_code: Some("ABCD-2345".to_owned()),
                cert_sha256: Some(fp.clone()),
                preferred_codec: CodecId::Hevc,
                profile: QualityProfile::LanUltra,
                chroma_mode: ChromaMode::Standard420,
                privacy_mode: false,
                enable_audio: false,
                fullscreen: false,
                graphics_engine: GraphicsEngine::DirectX11,
                vsync: false,
                immersive: true,
                show_overlay_button: true,
                show_stats_hud: true,
                relative_mouse: false,
                fec_enabled: false,
                resolution_mode: ResolutionCliMode::Keep,
                language: None,
                dry_run: true,
            }))
        );

        let manual = parse_args([
            "velox-client",
            "--connect",
            "10.0.0.5:48000",
            "--pin=WXYZ-9876",
            &format!("--fp={}", fp.to_ascii_uppercase()),
            "--codec=h264",
            "--profile=cellular",
        ])
        .expect("parse manual connect options");
        assert_eq!(
            manual,
            RunMode::Connect(Box::new(ConnectOptions {
                endpoint: Some(TargetEndpoint {
                    host: "10.0.0.5".to_owned(),
                    port: 48000,
                }),
                endpoints: Vec::new(),
                signaling: None,
                peer_id: None,
                cloud_url: None,
                cloud_from_id: None,
                cloud_target_id: None,
                relay: None,
                relay_token: None,
                pairing_code: Some("WXYZ-9876".to_owned()),
                cert_sha256: Some(fp),
                preferred_codec: CodecId::H264,
                profile: QualityProfile::CellularLow,
                chroma_mode: ChromaMode::Standard420,
                privacy_mode: false,
                enable_audio: true,
                fullscreen: false,
                graphics_engine: GraphicsEngine::DirectX11,
                vsync: false,
                immersive: true,
                show_overlay_button: true,
                show_stats_hud: true,
                relative_mouse: false,
                fec_enabled: false,
                resolution_mode: ResolutionCliMode::Keep,
                language: None,
                dry_run: false,
            }))
        );

        assert!(matches!(
            parse_args(["velox-client", "--connect", "1.2.3.4", "--pair", &uri]),
            Err(ClientError::ConflictingTarget)
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "1.2.3.4", "--codec", "vp9"]),
            Err(ClientError::InvalidCodec(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "1.2.3.4", "--profile", "8k"]),
            Err(ClientError::InvalidProfile(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "1.2.3.4", "--fp", "short"]),
            Err(ClientError::Security(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--pair", "https://bad.uri"]),
            Err(ClientError::Security(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--dry-run"]),
            Err(ClientError::MissingConnectTarget)
        ));
    }

    #[test]
    fn negotiate_client_resolution_clamps_monitor_by_profile_target() {
        // 1920x1200 laptop: Auto -> 1920x1080, 4G -> 1280x720, Balanced -> 1920x1080,
        // Ultra -> full native 2560x1440 profile target without downscale clamping.
        assert_eq!(
            negotiate_client_resolution(1920, 1200, QualityProfile::Auto),
            (1920, 1080)
        );
        assert_eq!(
            negotiate_client_resolution(1920, 1200, QualityProfile::CellularLow),
            (1280, 720)
        );
        assert_eq!(
            negotiate_client_resolution(1920, 1200, QualityProfile::Balanced),
            (1920, 1080)
        );
        assert_eq!(
            negotiate_client_resolution(1920, 1200, QualityProfile::LanUltra),
            (2560, 1440)
        );
        assert_eq!(
            negotiate_client_resolution(1920, 1200, QualityProfile::Ultra120),
            (2560, 1440)
        );
        // 4K display under Ultra caps at profile target 2560x1440.
        assert_eq!(
            negotiate_client_resolution(3840, 2160, QualityProfile::LanUltra),
            (2560, 1440)
        );
        // Smaller laptop display respects native dimensions for non-Ultra profiles,
        // while Ultra always requests the full 2560x1440 stream.
        assert_eq!(
            negotiate_client_resolution(1366, 768, QualityProfile::Auto),
            (1366, 768)
        );
        assert_eq!(
            negotiate_client_resolution(1366, 768, QualityProfile::LanUltra),
            (2560, 1440)
        );
        // Headless fallback uses profile targets directly.
        assert_eq!(
            negotiate_client_resolution(0, 0, QualityProfile::Balanced),
            (1920, 1080)
        );
    }

    #[cfg(windows)]
    #[test]
    fn parse_args_handles_invalid_utf16_without_panicking() {
        use std::os::windows::ffi::OsStringExt;

        let invalid_flag = OsString::from_wide(&[0xD800]);
        let err = parse_args([OsString::from("velox-client"), invalid_flag])
            .expect_err("invalid UTF-16 flag should return UnknownArgument error");
        assert!(matches!(err, ClientError::UnknownArgument(_)));

        let invalid_target = OsString::from_wide(&[0xD800]);
        let err = parse_args([
            OsString::from("velox-client"),
            OsString::from("--connect"),
            invalid_target,
        ])
        .expect_err("invalid UTF-16 connect target should return InvalidTargetEncoding error");
        assert!(matches!(err, ClientError::InvalidTargetEncoding));
    }

    #[test]
    fn run_viewer_in_process_handles_check_and_invalid_args_cleanly() {
        assert!(run_viewer_in_process(["velox-viewer", "--check"]).is_ok());
        let err = run_viewer_in_process(["velox-viewer", "--connect"])
            .expect_err("missing connect target must return descriptive Err");
        assert!(err.contains("--connect"));
    }

    #[test]
    fn parse_args_handles_multi_endpoints_signaling_and_peer_id() {
        let multi = parse_args([
            "velox-client",
            "--endpoints",
            "192.168.1.3:47984,95.245.10.20:47984,100.64.0.10",
            "--signaling",
            "signal.velox.example:47985",
            "--peer-id",
            "VLX-ABCD-1234",
            "--pin",
            "1234-5678",
        ])
        .expect("parse multi-endpoint + P2P signaling options");

        assert_eq!(
            multi,
            RunMode::Connect(Box::new(ConnectOptions {
                endpoint: None,
                endpoints: vec![
                    TargetEndpoint {
                        host: "192.168.1.3".to_owned(),
                        port: 47984,
                    },
                    TargetEndpoint {
                        host: "95.245.10.20".to_owned(),
                        port: 47984,
                    },
                    TargetEndpoint {
                        host: "100.64.0.10".to_owned(),
                        port: DEFAULT_PORT,
                    },
                ],
                signaling: Some(TargetEndpoint {
                    host: "signal.velox.example".to_owned(),
                    port: 47985,
                }),
                peer_id: Some("VLX-ABCD-1234".to_owned()),
                cloud_url: None,
                cloud_from_id: None,
                cloud_target_id: None,
                relay: None,
                relay_token: None,
                pairing_code: Some("1234-5678".to_owned()),
                cert_sha256: None,
                preferred_codec: CodecId::H264,
                profile: QualityProfile::Auto,
                chroma_mode: ChromaMode::Standard420,
                privacy_mode: false,
                enable_audio: true,
                fullscreen: false,
                graphics_engine: GraphicsEngine::DirectX11,
                vsync: false,
                immersive: true,
                show_overlay_button: true,
                show_stats_hud: true,
                relative_mouse: false,
                fec_enabled: false,
                resolution_mode: ResolutionCliMode::Keep,
                language: None,
                dry_run: false,
            }))
        );

        // Pure P2P signaling mode (no --connect and no --endpoints) with default signaling port.
        let p2p_only = parse_args([
            "velox-client",
            "--signaling=203.0.113.5",
            "--peer-id=VLX-9999-AAAA",
        ])
        .expect("parse pure P2P options");
        assert_eq!(
            p2p_only,
            RunMode::Connect(Box::new(ConnectOptions {
                endpoint: None,
                endpoints: Vec::new(),
                signaling: Some(TargetEndpoint {
                    host: "203.0.113.5".to_owned(),
                    port: DEFAULT_SIGNALING_PORT,
                }),
                peer_id: Some("VLX-9999-AAAA".to_owned()),
                cloud_url: None,
                cloud_from_id: None,
                cloud_target_id: None,
                relay: None,
                relay_token: None,
                pairing_code: None,
                cert_sha256: None,
                preferred_codec: CodecId::H264,
                profile: QualityProfile::Auto,
                chroma_mode: ChromaMode::Standard420,
                privacy_mode: false,
                enable_audio: true,
                fullscreen: false,
                graphics_engine: GraphicsEngine::DirectX11,
                vsync: false,
                immersive: true,
                show_overlay_button: true,
                show_stats_hud: true,
                relative_mouse: false,
                fec_enabled: false,
                resolution_mode: ResolutionCliMode::Keep,
                language: None,
                dry_run: false,
            }))
        );

        // Exactly 8 endpoints succeeds; 9 endpoints fails max limit.
        let eight = (1..=8)
            .map(|i| format!("192.168.1.{i}:47984"))
            .collect::<Vec<_>>()
            .join(",");
        let parsed_eight =
            parse_args(["velox-client", &format!("--endpoints={eight}")]).expect("8 endpoints valid");
        if let RunMode::Connect(opts) = parsed_eight {
            assert_eq!(opts.endpoints.len(), 8);
        } else {
            panic!("expected RunMode::Connect");
        }

        let nine = (1..=9)
            .map(|i| format!("192.168.1.{i}:47984"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(matches!(
            parse_args(["velox-client", "--endpoints", &nine]),
            Err(ClientError::TooManyEndpoints { count: 9, max: 8 })
        ));

        // Invalid/empty endpoints, invalid peer-id, and incomplete P2P-only flags fail cleanly.
        assert!(matches!(
            parse_args(["velox-client", "--endpoints", ""]),
            Err(ClientError::InvalidEndpoints(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--endpoints", "192.168.1.3,"]),
            Err(ClientError::InvalidTarget(TargetParseError::EmptyHost))
        ));
        assert!(matches!(
            parse_args([
                "velox-client",
                "--signaling",
                "203.0.113.5:47985",
                "--peer-id",
                "bad peer!"
            ]),
            Err(ClientError::Signaling(SignalingError::InvalidPeerId(_)))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--signaling", "203.0.113.5:47985"]),
            Err(ClientError::MissingConnectTarget)
        ));
        assert!(matches!(
            parse_args(["velox-client", "--peer-id", "VLX-1111-2222"]),
            Err(ClientError::MissingConnectTarget)
        ));
    }

    #[test]
    fn connection_plan_orders_lan_then_p2p_then_remaining_candidates() {
        let RunMode::Connect(opts) = parse_args([
            "velox-client",
            "--endpoints",
            "95.245.10.20:47984,192.168.1.3:47984,100.64.0.10:47984",
            "--signaling",
            "203.0.113.5:47985",
            "--peer-id",
            "VLX-ABCD-1234",
        ])
        .expect("parse multi-path opts") else {
            panic!("expected Connect");
        };

        let plan = build_connection_plan(&opts);
        assert_eq!(
            plan.lan_fast_candidate,
            Some(TargetEndpoint {
                host: "192.168.1.3".to_owned(),
                port: 47984,
            })
        );
        assert!(plan.has_fallbacks_after_lan());
        assert_eq!(
            plan.p2p_signaling,
            Some((
                TargetEndpoint {
                    host: "203.0.113.5".to_owned(),
                    port: 47985,
                },
                "VLX-ABCD-1234".to_owned(),
            ))
        );
        assert_eq!(
            plan.remaining_candidates,
            vec![
                TargetEndpoint {
                    host: "95.245.10.20".to_owned(),
                    port: 47984,
                },
                TargetEndpoint {
                    host: "100.64.0.10".to_owned(),
                    port: 47984,
                },
            ]
        );

        // Single LAN endpoint has no fallbacks (uses full normal handshake timeout).
        let single_lan = ConnectOptions::from_endpoint(TargetEndpoint {
            host: "192.168.1.3".to_owned(),
            port: 47984,
        });
        let lan_plan = build_connection_plan(&single_lan);
        assert!(lan_plan.lan_fast_candidate.is_some());
        assert!(!lan_plan.has_fallbacks_after_lan());

        // Tailscale CGNAT (100.64.0.0/10) is NOT classified as RFC1918 LAN.
        assert!(!is_lan_host("100.64.0.10"));
        assert!(!is_lan_host("95.245.10.20"));
        assert!(is_lan_host("192.168.1.3"));
        assert!(is_lan_host("10.0.0.5"));
        assert!(is_lan_host("172.16.4.2"));
        assert!(is_lan_host("127.0.0.1"));
        assert!(is_lan_host("fe80::1%wlan0"));
    }

    #[test]
    fn parse_args_handles_universal_qr_uri_and_cloud_punch_flags() {
        use velox_core::qr::{build_velox_qr_uri, QrPairTarget};

        let fp = "a1b2c3d4".repeat(8);
        let qr_uri = build_velox_qr_uri(&QrPairTarget {
            velox_id: "VLX-A1B2-C3D4".to_owned(),
            name: "Studio PC".to_owned(),
            cert_sha256: fp.clone(),
            lan_ip: Some("192.168.1.40".to_owned()),
            tailscale_ip: Some("100.64.12.34".to_owned()),
            port: 47984,
            user_tag: Some("Alex#12345".to_owned()),
            mac_address: None,
        })
        .expect("build velox://qr URI");

        // 1. `--pair "velox://qr?..."` populates LAN endpoint, Tailscale fallback, cert fingerprint,
        //    and cloud_target_id (`qr.velox_id`).
        let RunMode::Connect(qr_opts) = parse_args([
            "velox-client",
            "--pair",
            &qr_uri,
            "--cloud-url",
            DEFAULT_CLOUD_SIGNALING_URL,
            "--cloud-from-id",
            "vlx-9988-7766",
            "--pin",
            "ABCD-1234",
        ])
        .expect("parse --pair velox://qr with cloud flags") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            qr_opts.endpoint,
            Some(TargetEndpoint {
                host: "192.168.1.40".to_owned(),
                port: 47984,
            })
        );
        assert_eq!(
            qr_opts.endpoints,
            vec![TargetEndpoint {
                host: "100.64.12.34".to_owned(),
                port: 47984,
            }]
        );
        assert_eq!(qr_opts.cert_sha256.as_deref(), Some(fp.as_str()));
        assert_eq!(
            qr_opts.cloud_url.as_deref(),
            Some(DEFAULT_CLOUD_SIGNALING_URL)
        );
        assert_eq!(qr_opts.cloud_from_id.as_deref(), Some("VLX-9988-7766"));
        assert_eq!(qr_opts.cloud_target_id.as_deref(), Some("VLX-A1B2-C3D4"));
        assert_eq!(qr_opts.pairing_code.as_deref(), Some("ABCD-1234"));

        let qr_plan = build_connection_plan(&qr_opts);
        assert!(qr_plan.cloud_punch_configured);
        assert!(qr_plan.has_fallbacks_after_lan());
        assert!(is_tailscale_host("100.64.12.34"));
        assert!(is_tailscale_host("fd7a:115c:a1e0::1"));
        assert!(!is_tailscale_host("192.168.1.40"));
        assert!(!is_tailscale_host("95.245.10.20"));

        // 2. Pure cloud-only mode (two separate homes, zero direct endpoints) using `--flag=value`.
        let RunMode::Connect(cloud_only) = parse_args([
            "velox-client",
            &format!("--cloud-url={DEFAULT_CLOUD_SIGNALING_URL}/"),
            "--cloud-from-id=VLX-1111-2222",
            "--cloud-target-id=VLX-3333-4444",
            &format!("--fp={fp}"),
            "--pin=9999-8888",
        ])
        .expect("parse pure cloud-only args") else {
            panic!("expected RunMode::Connect");
        };
        assert!(cloud_only.endpoint.is_none());
        assert!(cloud_only.endpoints.is_empty());
        assert_eq!(
            cloud_only.cloud_url.as_deref(),
            Some(DEFAULT_CLOUD_SIGNALING_URL)
        );
        assert_eq!(cloud_only.cloud_from_id.as_deref(), Some("VLX-1111-2222"));
        assert_eq!(cloud_only.cloud_target_id.as_deref(), Some("VLX-3333-4444"));
        assert!(build_connection_plan(&cloud_only).cloud_punch_configured);

        // 3. Tailscale-only QR URI sets primary endpoint to Tailscale IP and still captures velox_id.
        let fp_ts = "beefcafe".repeat(8);
        let qr_ts_only = build_velox_qr_uri(&QrPairTarget {
            velox_id: "VLX-BEEF-CAFE".to_owned(),
            name: "Remote Laptop".to_owned(),
            cert_sha256: fp_ts,
            lan_ip: None,
            tailscale_ip: Some("100.100.1.2".to_owned()),
            port: 47984,
            user_tag: None,
            mac_address: None,
        })
        .expect("build ts-only qr");
        let RunMode::Connect(ts_opts) =
            parse_args(["velox-client", &format!("--pair={qr_ts_only}")])
                .expect("parse ts-only --pair=velox://qr")
        else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            ts_opts.endpoint,
            Some(TargetEndpoint {
                host: "100.100.1.2".to_owned(),
                port: 47984,
            })
        );
        assert!(ts_opts.endpoints.is_empty());
        assert_eq!(ts_opts.cloud_target_id.as_deref(), Some("VLX-BEEF-CAFE"));

        // Explicit --cloud-target-id passed before --pair takes precedence over QR velox_id.
        let RunMode::Connect(override_opts) = parse_args([
            "velox-client",
            "--cloud-target-id",
            "VLX-0000-FFFF",
            "--pair",
            &qr_ts_only,
        ])
        .expect("explicit --cloud-target-id before --pair") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            override_opts.cloud_target_id.as_deref(),
            Some("VLX-0000-FFFF")
        );

        // Non-pair/qr inputs passed to --pair fail cleanly with ClientError::Security.
        assert!(matches!(
            parse_args(["velox-client", "--pair", "ABCD-1234"]),
            Err(ClientError::Security(_))
        ));

        // 4. Reject invalid cloud URLs (plain external http://), bad Velox IDs, and incomplete flags.
        assert!(matches!(
            parse_args([
                "velox-client",
                "--cloud-url",
                "http://evil.example",
                "--cloud-from-id",
                "VLX-1111-2222",
                "--cloud-target-id",
                "VLX-3333-4444",
            ]),
            Err(ClientError::InvalidCloudOption(_))
        ));
        assert!(matches!(
            parse_args([
                "velox-client",
                "--cloud-url",
                DEFAULT_CLOUD_SIGNALING_URL,
                "--cloud-from-id",
                "NOT-A-VELOX-ID",
                "--cloud-target-id",
                "VLX-3333-4444",
            ]),
            Err(ClientError::InvalidCloudOption(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--cloud-url", DEFAULT_CLOUD_SIGNALING_URL]),
            Err(ClientError::MissingConnectTarget)
        ));
        assert!(matches!(
            parse_args(["velox-client", "--cloud-from-id", "VLX-1111-2222"]),
            Err(ClientError::MissingConnectTarget)
        ));
    }

    #[test]
    fn parse_args_extracts_extended_pair_uri_endpoints_cloud_target_and_pin_fallback() {
        let fp = "a1b2c3d4".repeat(8);
        let extended_uri = format!(
            "velox://pair?host=100.64.0.10&port=47984&fp={fp}&code=ABCD-1234&lan=192.168.1.20&ts=100.64.0.10&pub=203.0.113.5:51234&id=VLX-BEEF-CAFE&tag=Alice%2312345"
        );

        let RunMode::Connect(opts) = parse_args([
            "velox-client",
            "--pair",
            &extended_uri,
            "--cloud-from-id",
            "vlx-1111-2222",
        ])
        .expect("parse extended velox://pair URI") else {
            panic!("expected RunMode::Connect");
        };

        // LAN must be ordered first, followed by deduplicated Tailscale, then Public WAN.
        assert_eq!(
            opts.endpoint,
            Some(TargetEndpoint {
                host: "192.168.1.20".to_owned(),
                port: 47984,
            })
        );
        assert_eq!(
            opts.endpoints,
            vec![
                TargetEndpoint {
                    host: "100.64.0.10".to_owned(),
                    port: 47984,
                },
                TargetEndpoint {
                    host: "203.0.113.5".to_owned(),
                    port: 51234,
                },
            ]
        );
        assert_eq!(opts.cert_sha256.as_deref(), Some(fp.as_str()));
        assert_eq!(opts.pairing_code.as_deref(), Some("ABCD-1234"));
        assert_eq!(opts.cloud_from_id.as_deref(), Some("VLX-1111-2222"));
        assert_eq!(opts.cloud_target_id.as_deref(), Some("VLX-BEEF-CAFE"));

        let plan = build_connection_plan(&opts);
        assert_eq!(
            plan.lan_fast_candidate,
            Some(TargetEndpoint {
                host: "192.168.1.20".to_owned(),
                port: 47984,
            })
        );
        assert_eq!(
            plan.remaining_candidates,
            vec![
                TargetEndpoint {
                    host: "100.64.0.10".to_owned(),
                    port: 47984,
                },
                TargetEndpoint {
                    host: "203.0.113.5".to_owned(),
                    port: 51234,
                },
            ]
        );
        assert!(plan.cloud_punch_configured);
        assert!(plan.has_fallbacks_after_lan());

        // When VELOX_CLOUD_PUNCH_SECRET is unset, Cloud STUN Punch falls back to pairing_code
        // for both shared_secret and pin_opt whenever VELOX_CLOUD_OWNER_TOKEN is set.
        match resolve_cloud_punch_setup_with_env(&opts, Some("tok_owner_0123456789abcdef"), None) {
            CloudPunchSetup::Ready(cfg) => {
                assert_eq!(cfg.from_velox_id, "VLX-1111-2222");
                assert_eq!(cfg.target_velox_id, "VLX-BEEF-CAFE");
                assert_eq!(cfg.owner_token, "tok_owner_0123456789abcdef");
                assert_eq!(cfg.shared_secret, "ABCD-1234");
                assert_eq!(cfg.pin_opt.as_deref(), Some("ABCD-1234"));
            }
            other => panic!(
                "expected CloudPunchSetup::Ready, got {}",
                match other {
                    CloudPunchSetup::NotConfigured => "NotConfigured",
                    CloudPunchSetup::MissingSecrets(r) => r,
                    CloudPunchSetup::Ready(_) => "Ready",
                }
            ),
        }

        // Explicit --cloud-target-id passed before --pair takes precedence over &id=...
        let RunMode::Connect(override_opts) = parse_args([
            "velox-client",
            "--cloud-target-id",
            "VLX-0000-9999",
            "--pair",
            &extended_uri,
        ])
        .expect("parse extended pair with explicit cloud-target-id") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            override_opts.cloud_target_id.as_deref(),
            Some("VLX-0000-9999")
        );
    }

    #[test]
    fn auth_rejection_classifier_stops_fallback_on_credentials_but_retries_network() {
        assert!(is_non_retryable_auth_error(&TransportError::PairingRejected));
        assert!(is_non_retryable_auth_error(&TransportError::Handshake(
            "invalid pairing code".to_owned()
        )));
        assert!(is_non_retryable_auth_error(&TransportError::Handshake(
            "Connection rejected by host".to_owned()
        )));
        assert!(is_non_retryable_auth_error(&TransportError::Handshake(
            "pairing rate limited".to_owned()
        )));
        assert!(is_non_retryable_auth_error(&TransportError::Handshake(
            "host approval timed out".to_owned()
        )));
        assert!(is_non_retryable_auth_error(&TransportError::Handshake(
            "another approval prompt is already active".to_owned()
        )));
        assert!(is_non_retryable_auth_error(&TransportError::Handshake(
            "peer certificate mismatch".to_owned()
        )));
        assert!(is_non_retryable_auth_error(&TransportError::Handshake(
            "unexpected host fingerprint".to_owned()
        )));
        assert!(is_non_retryable_auth_error(&TransportError::Connection(
            "invalid peer certificate: fingerprint mismatch".to_owned()
        )));

        // Network/timeout failures MUST remain retryable across fallback endpoints.
        assert!(!is_non_retryable_auth_error(&TransportError::Handshake(
            "QUIC client handshake timed out".to_owned()
        )));
        assert!(!is_non_retryable_auth_error(&TransportError::Handshake(
            "LAN fast-path timed out".to_owned()
        )));
        assert!(!is_non_retryable_auth_error(&TransportError::Connection(
            "timed out".to_owned()
        )));
    }

    #[test]
    fn parse_args_v08_flags_keep_windowed_default_and_parse_all_options() {
        // Default connect MUST open WINDOWED (`fullscreen == false`) with FEC, HUD, Overlay, Immersive ON
        // and VSync/Relative Mouse OFF.
        let RunMode::Connect(defaults) =
            parse_args(["velox-client", "--connect", "192.168.1.50"]).expect("default connect")
        else {
            panic!("expected RunMode::Connect");
        };
        assert!(defaults.is_windowed_default());
        assert!(!defaults.fullscreen);
        assert!(!defaults.vsync);
        assert!(defaults.immersive);
        assert!(defaults.show_overlay_button);
        assert!(defaults.show_stats_hud);
        assert!(!defaults.relative_mouse);
        assert!(!defaults.fec_enabled);
        assert_eq!(defaults.resolution_mode, ResolutionCliMode::Keep);
        assert_eq!(
            defaults.resolution_mode.to_protocol_mode(2560, 1440),
            None
        );

        // Explicitly enabling/disabling every v0.8.0+ flag.
        let RunMode::Connect(custom) = parse_args([
            "velox-client",
            "--connect",
            "192.168.1.50",
            "--fullscreen",
            "--vsync",
            "--no-immersive",
            "--no-overlay",
            "--no-hud",
            "--relative-mouse",
            "--fec",
            "--resolution-mode",
            "1440p",
        ])
        .expect("parse all v0.8.0 flags") else {
            panic!("expected RunMode::Connect");
        };
        assert!(custom.fullscreen);
        assert!(!custom.is_windowed_default());
        assert!(custom.vsync);
        assert!(!custom.immersive);
        assert!(!custom.show_overlay_button);
        assert!(!custom.show_stats_hud);
        assert!(custom.relative_mouse);
        assert!(custom.fec_enabled);
        assert_eq!(custom.resolution_mode, ResolutionCliMode::P1440);
        assert_eq!(
            custom.resolution_mode.to_protocol_mode(1920, 1080),
            Some(ResolutionRequestMode::Fixed {
                width: 2560,
                height: 1440,
            })
        );

        // Equals-form --resolution-mode variants.
        let RunMode::Connect(res_match) = parse_args([
            "velox-client",
            "--connect=192.168.1.50",
            "--resolution-mode=match",
        ])
        .expect("parse --resolution-mode=match") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            res_match.resolution_mode.to_protocol_mode(1920, 1200),
            Some(ResolutionRequestMode::MatchClient {
                width: 1920,
                height: 1200,
            })
        );
        let RunMode::Connect(res_1080) = parse_args([
            "velox-client",
            "--connect=192.168.1.50",
            "--resolution-mode=1080p",
        ])
        .expect("parse --resolution-mode=1080p") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            res_1080.resolution_mode.to_protocol_mode(2560, 1440),
            Some(ResolutionRequestMode::Fixed {
                width: 1920,
                height: 1080,
            })
        );

        // Invalid resolution mode fails cleanly.
        assert!(matches!(
            parse_args([
                "velox-client",
                "--connect",
                "192.168.1.50",
                "--resolution-mode",
                "8k"
            ]),
            Err(ClientError::InvalidResolutionMode(_))
        ));
        assert!(matches!(
            parse_args([
                "velox-client",
                "--connect",
                "192.168.1.50",
                "--resolution-mode"
            ]),
            Err(ClientError::MissingOptionValue("--resolution-mode"))
        ));
    }

    #[test]
    fn cli_parses_graphics_renderer_option() {
        // Default is DirectX 11.
        let RunMode::Connect(def) =
            parse_args(["velox-client", "--connect", "192.168.1.50"]).expect("default renderer")
        else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(def.graphics_engine, GraphicsEngine::DirectX11);

        // Space-separated and equals-form aliases for DirectX 12 / DirectX 11.
        let RunMode::Connect(dx12_a) = parse_args([
            "velox-client",
            "--connect",
            "192.168.1.50",
            "--renderer",
            "d3d12",
        ])
        .expect("parse --renderer d3d12") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(dx12_a.graphics_engine, GraphicsEngine::DirectX12);

        let RunMode::Connect(dx12_b) =
            parse_args(["velox-client", "--connect=192.168.1.50", "--renderer=dx12"])
                .expect("parse --renderer=dx12")
        else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(dx12_b.graphics_engine, GraphicsEngine::DirectX12);

        let RunMode::Connect(dx11) = parse_args([
            "velox-client",
            "--connect=192.168.1.50",
            "--renderer=d3d11",
        ])
        .expect("parse --renderer=d3d11") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(dx11.graphics_engine, GraphicsEngine::DirectX11);

        assert!(matches!(
            parse_args([
                "velox-client",
                "--connect",
                "192.168.1.50",
                "--renderer",
                "vulkan"
            ]),
            Err(ClientError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args([
                "velox-client",
                "--connect",
                "192.168.1.50",
                "--renderer"
            ]),
            Err(ClientError::MissingOptionValue("--renderer"))
        ));
    }

    #[test]
    fn parse_args_v020_av1_ultra120_chroma_privacy_and_relay_options() {
        let token_hex = "0123456789abcdef0123456789abcdef";
        let expected_token: [u8; RELAY_TOKEN_LEN] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab,
            0xcd, 0xef,
        ];

        // 1. Direct + all v0.20 flags (`--codec av1`, `--profile ultra120`, `--chroma 444`,
        //    `--privacy-mode`, `--relay`, `--relay-token`).
        let RunMode::Connect(opts) = parse_args([
            "velox-client",
            "--connect",
            "192.168.1.50:47984",
            "--codec",
            "av1",
            "--profile",
            "ultra120",
            "--chroma",
            "444",
            "--privacy-mode",
            "--relay",
            "relay.velox.example:47990",
            "--relay-token",
            token_hex,
        ])
        .expect("parse all v0.20 flags") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(opts.preferred_codec, CodecId::Av1);
        assert_eq!(opts.profile, QualityProfile::Ultra120);
        assert_eq!(opts.profile.target_fps(), 120);
        assert_eq!(opts.chroma_mode, ChromaMode::Sharp444);
        assert!(opts.privacy_mode);
        assert_eq!(
            opts.relay,
            Some(TargetEndpoint {
                host: "relay.velox.example".to_owned(),
                port: 47990,
            })
        );
        assert_eq!(opts.relay_token.as_deref(), Some(token_hex));
        let plan = build_connection_plan(&opts);
        assert!(plan.has_fallbacks_after_lan());
        assert_eq!(plan.relay, opts.relay);
        assert_eq!(
            resolve_relay_token_with_env(&opts, None).expect("explicit cli token"),
            expected_token
        );
        assert_eq!(
            resolve_relay_token_with_env(&opts, Some("ignored-env-pass"))
                .expect("cli token overrides env"),
            resolve_canonical_relay_token(Some(token_hex), None, None).unwrap()
        );

        // 2. Relay-only mode using `VELOX_RELAY_TOKEN` env var (both 32-hex and passphrase).
        let RunMode::Connect(relay_env_opts) = parse_args([
            "velox-client",
            "--relay=203.0.113.10:47990",
            "--codec=av1",
            "--profile=ultra120",
            "--chroma=420",
        ])
        .expect("parse relay-only mode") else {
            panic!("expected RunMode::Connect");
        };
        assert!(relay_env_opts.endpoint.is_none());
        assert_eq!(relay_env_opts.chroma_mode, ChromaMode::Standard420);
        assert!(!relay_env_opts.privacy_mode);
        assert_eq!(
            resolve_relay_token_with_env(&relay_env_opts, Some(&token_hex.to_ascii_uppercase()))
                .expect("env 32-hex VELOX_RELAY_TOKEN"),
            resolve_canonical_relay_token(Some(&token_hex.to_ascii_uppercase()), None, None)
                .unwrap()
        );
        assert_eq!(
            resolve_relay_token_with_env(&relay_env_opts, Some("  my-host-relay-pass  "))
                .expect("env passphrase VELOX_RELAY_TOKEN"),
            resolve_canonical_relay_token(Some("my-host-relay-pass"), None, None).unwrap()
        );
        assert!(matches!(
            resolve_relay_token_with_env(&relay_env_opts, None),
            Err(ClientError::InvalidRelayOption(_))
        ));

        // 3. Explicit CLI passphrase + all-zero 32-hex both match canonical derivation.
        let RunMode::Connect(relay_pass_opts) = parse_args([
            "velox-client",
            "--relay",
            "203.0.113.10:47990",
            "--relay-token",
            "  shared-secret-passphrase  ",
        ])
        .expect("parse relay + passphrase") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            relay_pass_opts.relay_token.as_deref(),
            Some("shared-secret-passphrase")
        );
        assert_eq!(
            resolve_relay_token_with_env(&relay_pass_opts, None).expect("cli passphrase"),
            resolve_canonical_relay_token(Some("shared-secret-passphrase"), None, None).unwrap()
        );

        let zero_hex = "00000000000000000000000000000000";
        let RunMode::Connect(relay_zero_opts) = parse_args([
            "velox-client",
            "--relay",
            "203.0.113.10:47990",
            "--relay-token",
            zero_hex,
        ])
        .expect("parse relay + all-zero hex") else {
            panic!("expected RunMode::Connect");
        };
        let zero_resolved =
            resolve_relay_token_with_env(&relay_zero_opts, None).expect("zero hex derives non-zero");
        assert!(zero_resolved.iter().any(|&b| b != 0));
        assert_eq!(
            zero_resolved,
            resolve_canonical_relay_token(Some(zero_hex), None, None).unwrap()
        );

        // 4. `--fp` uppercase and lowercase match canonical token identically and override `--pin`.
        let fp_lower = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
        let fp_upper = fp_lower.to_ascii_uppercase();
        let RunMode::Connect(relay_fp_upper) = parse_args([
            "velox-client",
            "--relay",
            "203.0.113.10:47990",
            "--fp",
            &fp_upper,
            "--pin",
            "ABCD-9999",
        ])
        .expect("parse relay + uppercase --fp") else {
            panic!("expected RunMode::Connect");
        };
        let RunMode::Connect(relay_fp_lower) = parse_args([
            "velox-client",
            "--relay",
            "203.0.113.10:47990",
            "--fp",
            fp_lower,
        ])
        .expect("parse relay + lowercase --fp") else {
            panic!("expected RunMode::Connect");
        };
        let tok_fp_upper =
            resolve_relay_token_with_env(&relay_fp_upper, None).expect("token from upper --fp");
        let tok_fp_lower =
            resolve_relay_token_with_env(&relay_fp_lower, None).expect("token from lower --fp");
        assert_eq!(tok_fp_upper, tok_fp_lower);
        assert_eq!(
            tok_fp_upper,
            resolve_canonical_relay_token(None, Some(&fp_upper), Some("ABCD-9999")).unwrap()
        );
        assert_eq!(
            tok_fp_lower,
            resolve_canonical_relay_token(None, Some(fp_lower), None).unwrap()
        );

        // 5. `--pair velox://pair?...` passes extracted `cert_sha256` as 2nd arg so relay token
        //    matches Host (derived from cert_sha256, not from pairing code).
        let pair_uri = format!(
            "velox://pair?host=100.64.0.10&port=47984&fp={fp_upper}&code=ABCD-1234"
        );
        let RunMode::Connect(pair_relay_opts) = parse_args([
            "velox-client",
            "--pair",
            &pair_uri,
            "--relay",
            "203.0.113.10:47990",
        ])
        .expect("parse --pair + --relay") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(pair_relay_opts.cert_sha256.as_deref(), Some(fp_lower));
        assert_eq!(pair_relay_opts.pairing_code.as_deref(), Some("ABCD-1234"));
        let pair_tok =
            resolve_relay_token_with_env(&pair_relay_opts, None).expect("token from --pair");
        assert_eq!(
            pair_tok,
            resolve_canonical_relay_token(None, Some(fp_lower), Some("ABCD-1234")).unwrap()
        );
        assert_ne!(
            pair_tok,
            resolve_canonical_relay_token(None, None, Some("ABCD-1234")).unwrap()
        );
        // Env passphrase still overrides `--pair` cert_sha256 (matching Host).
        assert_eq!(
            resolve_relay_token_with_env(&pair_relay_opts, Some("override-pass"))
                .expect("env overrides --pair"),
            resolve_canonical_relay_token(Some("override-pass"), Some(fp_lower), Some("ABCD-1234"))
                .unwrap()
        );

        // 6. `--pair velox://qr?...` also passes extracted `cert_sha256` to canonical resolver.
        let qr_uri = velox_core::qr::build_velox_qr_uri(&velox_core::qr::QrPairTarget {
            velox_id: "VLX-AABB-CCDD".to_owned(),
            name: "Relay Host".to_owned(),
            cert_sha256: fp_upper.clone(),
            lan_ip: Some("192.168.1.40".to_owned()),
            tailscale_ip: None,
            port: 47984,
            user_tag: None,
            mac_address: None,
        })
        .expect("encode qr uri");
        let RunMode::Connect(qr_relay_opts) = parse_args([
            "velox-client",
            "--pair",
            &qr_uri,
            "--relay",
            "203.0.113.10:47990",
        ])
        .expect("parse --pair qr + --relay") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            resolve_relay_token_with_env(&qr_relay_opts, None).expect("token from --pair qr"),
            resolve_canonical_relay_token(None, Some(fp_lower), None).unwrap()
        );

        // 7. Relay with `--pin` only derives deterministic session token via canonical fallback.
        let RunMode::Connect(relay_pin_opts) = parse_args([
            "velox-client",
            "--relay",
            "203.0.113.10:47990",
            "--pin",
            "ABCD-9999",
        ])
        .expect("parse relay + pin") else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            resolve_relay_token_with_env(&relay_pin_opts, None).expect("derived pin fallback"),
            resolve_canonical_relay_token(None, None, Some("ABCD-9999")).unwrap()
        );

        // 8. Error validation for invalid chroma, opus video codec, empty/control relay token,
        //    and --relay-token without --relay.
        assert!(matches!(
            parse_args(["velox-client", "--connect", "1.2.3.4", "--codec", "opus"]),
            Err(ClientError::InvalidCodec(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "1.2.3.4", "--chroma", "422"]),
            Err(ClientError::InvalidChromaMode(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--relay-token", token_hex]),
            Err(ClientError::InvalidRelayOption(_))
        ));
        assert!(matches!(
            parse_args([
                "velox-client",
                "--relay",
                "203.0.113.10:47990",
                "--relay-token",
                "   "
            ]),
            Err(ClientError::InvalidRelayOption(_))
        ));
        assert!(matches!(
            parse_args([
                "velox-client",
                "--relay",
                "203.0.113.10:47990",
                "--relay-token",
                "bad\ntoken"
            ]),
            Err(ClientError::InvalidRelayOption(_))
        ));
    }

    #[test]
    fn resumable_push_and_pull_fall_back_transparently_to_v017_legacy() {
        use std::sync::atomic::AtomicUsize;
        use velox_core::file_sync::{compute_resume_key, VELOX_RESUME_DIR};
        use velox_core::protocol::DeviceCapabilities;
        use velox_core::security::HostIdentity;
        use velox_core::transport::{HostSessionConfig, QuicHostServer};

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        rt.block_on(async {
            let unique = generate_transfer_id();
            let base_dir = std::env::temp_dir().join(format!("velox-client-v017-fallback-{unique}"));
            let src_dir = base_dir.join("src");
            let host_recv_dir = base_dir.join("host_recv");
            let pull_dst_dir = base_dir.join("pull_dst");
            std::fs::create_dir_all(&src_dir).expect("create src_dir");
            std::fs::create_dir_all(&host_recv_dir).expect("create host_recv_dir");
            std::fs::create_dir_all(&pull_dst_dir).expect("create pull_dst_dir");

            // 300 KiB payload (>= 256 KiB threshold so `send_push_stream` attempts PushStartResumable).
            let payload: Vec<u8> = (0usize..(300 * 1024))
                .map(|i| ((i.wrapping_mul(31) ^ 0xA5) & 0xFF) as u8)
                .collect();
            let src_file = src_dir.join("big_v017_fallback.bin");
            std::fs::write(&src_file, &payload).expect("write src file");

            let identity = HostIdentity::generate(&["localhost"]).expect("host identity");
            let cert_fp = identity.cert_sha256.clone();
            let (server, _host_events) = QuicHostServer::bind(
                SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                identity,
                HostSessionConfig {
                    host_platform: PlatformKind::Windows,
                    capabilities: DeviceCapabilities {
                        supports_touch: false,
                        supports_mouse_keyboard: true,
                        supports_clipboard: true,
                    },
                    default_codec: CodecId::H264,
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    require_pairing_code: false,
                },
            )
            .expect("bind loopback host");
            let addr = server.local_addr();

            // Simulate a v0.17 host: streams #1 (resumable push) and #3 (resumable pull) close
            // immediately without replying (simulating unrecognized v0.18 message tag), while
            // streams #2 and #4 run full legacy `handle_incoming_file_sync_stream`.
            let stream_counter = Arc::new(AtomicUsize::new(0));
            let counter_clone = Arc::clone(&stream_counter);
            let recv_dir_clone = host_recv_dir.clone();
            let browse_root = src_dir.clone();
            server.set_file_sync_handler(Some(Arc::new(move |mut send, mut recv| {
                let n = counter_clone.fetch_add(1, Ordering::AcqRel) + 1;
                let recv_dir = recv_dir_clone.clone();
                let root = browse_root.clone();
                Box::pin(async move {
                    if n == 1 || n == 3 {
                        // Read the incoming v0.18 framed header just like a real v0.17 host does
                        // before failing to deserialize the unknown discriminant and closing `send`.
                        let mut len_buf = [0u8; 4];
                        if recv.read_exact(&mut len_buf).await.is_ok() {
                            let msg_len = u32::from_be_bytes(len_buf) as usize;
                            let mut body = vec![0u8; msg_len.min(64 * 1024)];
                            let _ = recv.read_exact(&mut body).await;
                        }
                        let _ = send.finish();
                        return;
                    }
                    let cfg = IncomingFileSyncConfig {
                        receive_dir: Some(recv_dir),
                        allow_push: true,
                        allow_browse_and_pull: true,
                        allowed_browse_roots: Some(vec![root]),
                        path_filter: None,
                        cancel: None,
                        on_progress: None,
                        on_push_received: None,
                        fs_scope: None,
                    };
                    let _ = handle_incoming_file_sync_stream(send, recv, cfg).await;
                })
            })));

            let hello = ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "velox-client-test".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: None,
            };
            let (client, _client_events) =
                QuicClientSession::connect(addr, Some(&cert_fp), hello, QualityProfile::Auto)
                    .await
                    .expect("connect loopback client");

            let bundle = scan_paths_for_transfer(std::slice::from_ref(&src_file), false)
                .expect("scan push bundle");
            let noop_progress: ProgressCallback = Arc::new(|_| {});

            // 1. Resumable push fails with ResumeHandshakeUnsupported on stream #1 and succeeds
            // transparently via `send_push_stream_legacy` on stream #2.
            let ack = send_push_with_v017_fallback(
                &client,
                generate_transfer_id(),
                &bundle,
                false,
                false,
                Arc::new(AtomicBool::new(false)),
                Arc::clone(&noop_progress),
            )
            .await
            .expect("push fallback to v0.17 legacy must succeed");
            assert!(ack.ok);
            let pushed_bytes = std::fs::read(host_recv_dir.join("big_v017_fallback.bin"))
                .expect("read pushed file");
            assert_eq!(pushed_bytes, payload);

            // 2. Seed a `.velox-resume/*.part` file in `pull_dst_dir` so `request_pull_stream`
            // triggers `PullStartResumable` on stream #3, gets `ResumeHandshakeUnsupported`, and
            // transparently falls back to `request_pull_stream_legacy` on stream #4.
            let resume_dir = pull_dst_dir.join(VELOX_RESUME_DIR);
            std::fs::create_dir_all(&resume_dir).expect("create resume dir");
            let key = compute_resume_key("big_v017_fallback.bin", payload.len() as u64);
            std::fs::write(resume_dir.join(format!("{key}.part")), &payload[..64 * 1024])
                .expect("seed partial resume file");

            let pulled = request_pull_with_v017_fallback(
                &client,
                generate_transfer_id(),
                &src_file.to_string_lossy(),
                false,
                &pull_dst_dir,
                Arc::new(AtomicBool::new(false)),
                noop_progress,
            )
            .await
            .expect("pull fallback to v0.17 legacy must succeed");
            assert_eq!(pulled.files_count, 1);
            let pulled_bytes = std::fs::read(pull_dst_dir.join("big_v017_fallback.bin"))
                .expect("read pulled file");
            assert_eq!(pulled_bytes, payload);

            assert_eq!(
                stream_counter.load(Ordering::Acquire),
                4,
                "expected 2 resumable probes + 2 legacy fallback streams"
            );

            client.disconnect("test-done");
            server.shutdown().await;
            let _ = std::fs::remove_dir_all(&base_dir);
        });
    }

    #[test]
    fn parse_args_handles_lang_and_language_flags_and_preserves_default_when_omitted() {
        use crate::i18n::TestLanguageGuard;

        // Omitted -> language is None (does not overwrite caller's active language).
        let RunMode::Connect(default_opts) =
            parse_args(["velox-client", "--connect", "192.168.1.50"]).expect("default connect")
        else {
            panic!("expected Connect");
        };
        assert_eq!(default_opts.language, None);

        // `--lang en` and `--lang=it`
        let RunMode::Connect(en_opts) = parse_args([
            "velox-client",
            "--connect",
            "192.168.1.50",
            "--lang",
            "en",
        ])
        .expect("parse --lang en") else {
            panic!("expected Connect");
        };
        assert_eq!(en_opts.language, Some(UiLanguage::English));

        let RunMode::Connect(it_eq_opts) = parse_args([
            "velox-client",
            "--lang=it",
            "--connect=192.168.1.50",
        ])
        .expect("parse --lang=it before --connect") else {
            panic!("expected Connect");
        };
        assert_eq!(it_eq_opts.language, Some(UiLanguage::Italian));

        // Alias `--language en` and `--language=en-US`
        let RunMode::Connect(alias_opts) = parse_args([
            "velox-client",
            "--language",
            "english",
            "--connect",
            "192.168.1.50",
        ])
        .expect("parse --language english") else {
            panic!("expected Connect");
        };
        assert_eq!(alias_opts.language, Some(UiLanguage::English));

        let RunMode::Connect(alias_eq_opts) = parse_args([
            "velox-client",
            "--connect",
            "192.168.1.50",
            "--language=en-US",
        ])
        .expect("parse --language=en-US") else {
            panic!("expected Connect");
        };
        assert_eq!(alias_eq_opts.language, Some(UiLanguage::English));

        // Works with --check and --help too.
        assert_eq!(
            parse_args(["velox-client", "--lang", "en", "--check"]).expect("--lang en --check"),
            RunMode::Check
        );
        assert_eq!(
            parse_args(["velox-client", "--check", "--language=it"]).expect("--check --language=it"),
            RunMode::Check
        );
        assert_eq!(
            parse_args(["velox-client", "--lang=en", "--help"]).expect("--lang=en --help"),
            RunMode::Help
        );

        // Rejects unknown languages, missing values, or --lang alone without a connect target.
        assert!(matches!(
            parse_args(["velox-client", "--connect", "192.168.1.50", "--lang", "fr"]),
            Err(ClientError::InvalidLanguage(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "192.168.1.50", "--language=de"]),
            Err(ClientError::InvalidLanguage(_))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "192.168.1.50", "--lang"]),
            Err(ClientError::MissingOptionValue("--lang"))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--connect", "192.168.1.50", "--language"]),
            Err(ClientError::MissingOptionValue("--language"))
        ));
        assert!(matches!(
            parse_args(["velox-client", "--lang", "en"]),
            Err(ClientError::MissingConnectTarget)
        ));

        // Embedded `run_viewer_in_process`: explicit `--lang` switches UI language; omitted preserves it.
        {
            let _guard = TestLanguageGuard::set(UiLanguage::English);
            assert!(run_viewer_in_process(["velox-viewer", "--check"]).is_ok());
            assert_eq!(velox_core::i18n::ui_language(), UiLanguage::English);

            assert!(run_viewer_in_process(["velox-viewer", "--lang", "it", "--check"]).is_ok());
            assert_eq!(velox_core::i18n::ui_language(), UiLanguage::Italian);

            assert!(run_viewer_in_process(["velox-viewer", "--language=en", "--check"]).is_ok());
            assert_eq!(velox_core::i18n::ui_language(), UiLanguage::English);
        }
    }

    #[test]
    fn symmetric_nat_error_classification_and_bilingual_messages() {
        use crate::i18n::TestLanguageGuard;

        // Network/timeout error + nat_symmetric=true -> SymmetricNatBlocked.
        let sym_err = classify_cloud_punch_quic_error(
            TransportError::Handshake("QUIC client handshake timed out".to_owned()),
            true,
        );
        assert!(matches!(sym_err, ClientError::SymmetricNatBlocked));

        // Auth rejection MUST NOT be masked as SymmetricNatBlocked even under symmetric NAT.
        let auth_err = classify_cloud_punch_quic_error(TransportError::PairingRejected, true);
        assert!(matches!(
            auth_err,
            ClientError::Transport(TransportError::PairingRejected)
        ));

        // Non-symmetric NAT keeps original TransportError.
        let normal_err = classify_cloud_punch_quic_error(
            TransportError::Connection("timed out".to_owned()),
            false,
        );
        assert!(matches!(normal_err, ClientError::Transport(_)));

        // Without relay, symmetric NAT diagnostic is preserved even if a later direct candidate timed out.
        let preserved = finalize_fallback_error(
            Some(ClientError::Transport(TransportError::Connection(
                "timed out".to_owned(),
            ))),
            true,
            false,
        );
        assert!(matches!(preserved, ClientError::SymmetricNatBlocked));

        // Exact IT & EN messages.
        {
            let _it = TestLanguageGuard::set(UiLanguage::Italian);
            assert_eq!(
                ClientError::SymmetricNatBlocked.to_string(),
                "NAT simmetrico rilevato (4G/CGNAT o router restrittivo): la connessione diretta è bloccata dalla rete. Usa Tailscale oppure configura un Server Relay UDP nelle Impostazioni."
            );
        }
        {
            let _en = TestLanguageGuard::set(UiLanguage::English);
            assert_eq!(
                ClientError::SymmetricNatBlocked.to_string(),
                "Symmetric NAT detected (4G/CGNAT or strict router): direct P2P is blocked by your network. Use Tailscale or configure a UDP Relay Server in Settings."
            );
        }
    }

    #[test]
    fn rotating_viewer_log_rotates_on_startup_and_enforces_size_cap() {
        let unique = generate_transfer_id();
        let dir = std::env::temp_dir().join(format!("velox-viewer-log-test-{unique}"));
        let log_path = dir.join("velox-viewer.log");
        let backup_path = rotated_log_backup_path(&log_path);
        assert_eq!(
            backup_path.file_name().and_then(|n| n.to_str()),
            Some("velox-viewer.log.1")
        );

        std::fs::create_dir_all(&dir).expect("create temp log dir");
        // Seed an oversized pre-existing log (> 128 byte test cap) to verify startup rotation.
        std::fs::write(&log_path, vec![b'A'; 200]).expect("seed oversized log");

        let mut rot = RotatingLogFile::open(log_path.clone(), 128).expect("open rotating log");
        assert!(backup_path.is_file(), "oversized log must rotate to .1 at startup");
        assert_eq!(
            std::fs::metadata(&backup_path).expect("backup meta").len(),
            200
        );
        assert_eq!(
            std::fs::metadata(&log_path).expect("fresh log meta").len(),
            0
        );

        // Write two 80-byte entries -> second entry triggers runtime rotation to `.1` so live file stays <= 128 bytes.
        rot.write_chunk(&[b'B'; 80]);
        rot.flush();
        assert_eq!(std::fs::metadata(&log_path).expect("meta1").len(), 80);

        rot.write_chunk(&[b'C'; 80]);
        rot.flush();
        drop(rot);

        assert_eq!(std::fs::read(&backup_path).expect("read .1"), vec![b'B'; 80]);
        assert_eq!(std::fs::read(&log_path).expect("read active"), vec![b'C'; 80]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_reconnect_classifier_blocks_manual_close_esc_and_auth_kick_reasons() {
        assert_eq!(RECONNECT_BACKOFF_SECS, [1, 2, 4, 6]);

        // NEVER reconnect on manual window close or Esc cancel.
        assert!(!should_auto_reconnect_on_disconnect("ConnectionLost", true, false));
        assert!(!should_auto_reconnect_on_disconnect("TimedOut", false, true));

        // NEVER reconnect on explicit server rejection, kick, auth, PIN, or block messages.
        for non_retryable in [
            "Connessione rifiutata dall'host",
            "Client kicked by host",
            "Utente espulso dalla sessione",
            "Auth failure",
            "PIN errato",
            "IP bloccato per 5 minuti",
            "Connection REJECTED",
            "Session KICKED",
            "Unauthorized access",
            "Permission denied",
            "Invalid pairing code",
            "Certificate fingerprint mismatch",
            "Host paused (not accepting connections)",
            "host shutdown",
            "replaced by new session",
            "protocol mismatch",
            "Host client limit reached (max 4)",
            "no active user session on host",
            "Approvazione richiesta sul telefono",
        ] {
            assert!(
                !should_auto_reconnect_on_disconnect(non_retryable, false, false),
                "must NEVER auto-reconnect for reason: {non_retryable}"
            );
        }

        // YES reconnect on transient network / Wi-Fi <-> 5G roaming drops.
        for transient in [
            "ConnectionLost",
            "TimedOut",
            "timed out",
            "connection reset by peer",
            "network unreachable",
            "socket closed unexpectedly",
            "",
        ] {
            assert!(
                should_auto_reconnect_on_disconnect(transient, false, false),
                "must auto-reconnect for transient drop: {transient:?}"
            );
        }

        assert!(is_non_retryable_connect_error(&ClientError::Transport(
            TransportError::PairingRejected
        )));
        assert!(is_non_retryable_connect_error(&ClientError::InvalidPin));
        assert!(!is_non_retryable_connect_error(&ClientError::Transport(
            TransportError::Connection("timed out".to_owned())
        )));
    }

    #[test]
    fn dropped_paths_from_uipi_reject_sensitive_unc_and_ads_targets() {
        for bad in [
            r"\\evil-server\share\payload.txt",
            r"C:\ProgramData\Velox\friends.json",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Users\Alice\.ssh\id_ed25519",
            r"C:\Users\Alice\AppData\Roaming\secret.txt",
            r"C:\Temp\doc.txt:hidden_ads",
        ] {
            let err = scan_client_push_paths(&[PathBuf::from(bad)], true, true);
            assert!(
                err.is_err(),
                "from_drop=true must reject unsafe/sensitive path: {bad}"
            );
        }
    }

    #[test]
    fn rezume_v2_handler_validates_urls_and_respects_view_only_and_text_notes() {
        let url_handoff = AetherRezumeHandoff {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            handoff_id: "rz-1".to_owned(),
            kind: AetherRezumeKind::Url,
            title: "Docs".to_owned(),
            payload: "https://example.com/guide".to_owned(),
            position_secs: None,
            source_device: "Pixel 9".to_owned(),
        };

        // FullControl / clipboard enabled: enqueues safe URL into clipboard history + toast.
        let full = process_incoming_rezume_v2(&url_handoff, true);
        assert_eq!(
            full.clipboard_text.as_deref(),
            Some("https://example.com/guide")
        );
        assert_eq!(full.source_device.as_deref(), Some("Pixel 9"));
        assert!(full.toast.as_deref().is_some_and(|t| t.contains("ReZume")));

        // ViewOnly (`supports_clipboard = false`): never enqueues clipboard or auto-opens.
        let view_only = process_incoming_rezume_v2(&url_handoff, false);
        assert!(view_only.clipboard_text.is_none());
        assert!(view_only.toast.is_some());

        // Unsafe URL is strictly rejected.
        let mut unsafe_url = url_handoff.clone();
        unsafe_url.payload = "javascript:alert(1)".to_owned();
        let rejected = process_incoming_rezume_v2(&unsafe_url, true);
        assert!(rejected.clipboard_text.is_none());
        assert!(rejected.toast.is_none());

        // MediaTimestamp with valid HTTPS URL includes formatted timestamp in toast.
        let media = AetherRezumeHandoff {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            handoff_id: "rz-2".to_owned(),
            kind: AetherRezumeKind::MediaTimestamp,
            title: "Demo Video".to_owned(),
            payload: "https://youtu.be/abc123".to_owned(),
            position_secs: Some(125),
            source_device: "Pixel 9".to_owned(),
        };
        let media_out = process_incoming_rezume_v2(&media, true);
        assert_eq!(
            media_out.clipboard_text.as_deref(),
            Some("https://youtu.be/abc123")
        );
        assert!(media_out.toast.as_deref().is_some_and(|t| t.contains("02:05")));

        // TextNote adds to clipboard history when clipboard is supported, ignored on ViewOnly.
        let note = AetherRezumeHandoff {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            handoff_id: "rz-3".to_owned(),
            kind: AetherRezumeKind::TextNote,
            title: "Appunto".to_owned(),
            payload: "Ricorda la build release".to_owned(),
            position_secs: None,
            source_device: "Workstation".to_owned(),
        };
        let note_ok = process_incoming_rezume_v2(&note, true);
        assert_eq!(
            note_ok.clipboard_text.as_deref(),
            Some("Ricorda la build release")
        );
        assert!(note_ok.toast.is_some());
        let note_vo = process_incoming_rezume_v2(&note, false);
        assert!(note_vo.clipboard_text.is_none());
        assert!(note_vo.toast.is_none());

        // FilePath never auto-opens or pollutes clipboard.
        let fp = AetherRezumeHandoff {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            handoff_id: "rz-4".to_owned(),
            kind: AetherRezumeKind::FilePath,
            title: "secret".to_owned(),
            payload: r"C:\Windows\System32\calc.exe".to_owned(),
            position_secs: None,
            source_device: "Remote".to_owned(),
        };
        let fp_out = process_incoming_rezume_v2(&fp, true);
        assert!(fp_out.clipboard_text.is_none());
        assert!(fp_out.toast.is_none());
    }

    #[test]
    fn process_incoming_drop_v2_sanitizes_preview_and_respects_clipboard_gate() {
        let text_msg = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "drp-1".to_owned(),
            sender_device: "Pixel 9".to_owned(),
            target_device: None,
            kind: AetherDropKind::Text,
            text: "Hello from Drop".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 1_700_000_001,
        };
        let out = process_incoming_drop_v2(&text_msg, true);
        assert_eq!(out.clipboard_text.as_deref(), Some("Hello from Drop"));
        assert!(out.toast.as_deref().is_some_and(|t| t.contains("Pixel 9")));
        let out_vo = process_incoming_drop_v2(&text_msg, false);
        assert!(out_vo.clipboard_text.is_none());
        assert!(out_vo.toast.is_some());

        // Bidi spoofing in sender_device is rejected fail-closed by wire validation.
        let bidi_msg = AetherDropMessage {
            sender_device: "Pixel\u{202E}9".to_owned(),
            ..text_msg
        };
        let bidi_out = process_incoming_drop_v2(&bidi_msg, true);
        assert!(bidi_out.clipboard_text.is_none());
        assert!(bidi_out.toast.is_none());

        let link_msg = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "drp-2".to_owned(),
            sender_device: "Workstation".to_owned(),
            target_device: None,
            kind: AetherDropKind::Link,
            text: "https://example.com/docs".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 1_700_000_002,
        };
        let link_out = process_incoming_drop_v2(&link_msg, true);
        assert_eq!(
            link_out.clipboard_text.as_deref(),
            Some("https://example.com/docs")
        );

        let bad_link = AetherDropMessage {
            text: "javascript:alert(1)".to_owned(),
            ..link_msg
        };
        let bad_out = process_incoming_drop_v2(&bad_link, true);
        assert!(bad_out.clipboard_text.is_none());
        assert!(bad_out.toast.is_none());

        let file_msg = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "drp-3".to_owned(),
            sender_device: "Pixel 9".to_owned(),
            target_device: None,
            kind: AetherDropKind::FileNotice,
            text: String::new(),
            file_name: Some("report.pdf".to_owned()),
            file_size: Some(4096),
            sha256_hex: None,
            timestamp_unix: 1_700_000_003,
        };
        let file_out = process_incoming_drop_v2(&file_msg, true);
        assert!(file_out.clipboard_text.is_none());
        assert!(file_out
            .toast
            .as_deref()
            .is_some_and(|t| t.contains("report.pdf")));
    }

    #[test]
    fn qr_pair_target_mac_roundtrip_and_cli_pair_parsing() {
        use velox_core::qr::{build_velox_qr_uri, parse_velox_qr_uri, QrPairTarget};

        let fp = "cafe1234".repeat(8);
        let uri = build_velox_qr_uri(&QrPairTarget {
            velox_id: "VLX-CAFE-1234".to_owned(),
            name: "Gaming Rig".to_owned(),
            cert_sha256: fp.clone(),
            lan_ip: Some("192.168.1.77".to_owned()),
            tailscale_ip: Some("100.64.2.9".to_owned()),
            port: 47984,
            user_tag: Some("Cosmin#42424".to_owned()),
            mac_address: Some("d8-bb-c1-00-12-34".to_owned()),
        })
        .expect("build velox://qr URI with mac");
        assert!(
            uri.contains("&mac=D8:BB:C1:00:12:34"),
            "URI must encode canonical uppercase MAC: {uri}"
        );

        let parsed = parse_velox_qr_uri(&uri).expect("parse velox://qr URI with mac");
        assert_eq!(parsed.mac_address.as_deref(), Some("D8:BB:C1:00:12:34"));
        assert_eq!(parsed.velox_id, "VLX-CAFE-1234");

        let RunMode::Connect(opts) = parse_args(["velox-client", "--pair", &uri])
            .expect("parse --pair velox://qr with &mac=")
        else {
            panic!("expected RunMode::Connect");
        };
        assert_eq!(
            opts.endpoint,
            Some(TargetEndpoint {
                host: "192.168.1.77".to_owned(),
                port: 47984,
            })
        );
        assert_eq!(opts.cert_sha256.as_deref(), Some(fp.as_str()));
        assert_eq!(opts.cloud_target_id.as_deref(), Some("VLX-CAFE-1234"));
    }

    #[test]
    fn persist_host_wol_info_updates_matching_friend_safely_and_respects_invariants() {
        use velox_core::friends::FriendAccess;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let tmp_dir = std::env::temp_dir().join(format!(
            "velox-client-wol-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_dir).expect("create test temp dir");
        let friends_path = tmp_dir.join("friends.json");

        let host_fp = "11223344".repeat(8);
        let other_fp = "99887766".repeat(8);

        // 1. Absent friends.json must be a safe no-op and must NOT create the file.
        let absent = persist_host_wol_info_to_friends_file(
            &friends_path,
            Some("VLX-1122-3344"),
            Some(&host_fp),
            "aa-bb-cc-dd-ee-ff",
            Some("192.168.1.50"),
        )
        .expect("absent file returns Ok(false)");
        assert!(!absent);
        assert!(!friends_path.exists());

        // Populate friends store with a remote host (missing MAC & LAN IP), an inbound INV-* entry
        // sharing the same cert fingerprint, and another friend with a pre-existing LAN IP.
        let mut store = FriendsStore::default();
        store
            .upsert(FriendEntry {
                velox_id: "INV-1122-3344".to_owned(),
                user_tag: None,
                name: "Inbound Guest".to_owned(),
                cert_sha256: host_fp.clone(),
                friend_secret: "secret_invite_token".to_owned(),
                access: FriendAccess::ViewOnly,
                os: "invite".to_owned(),
                port: 47984,
                lan_ip: None,
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            })
            .expect("upsert invite");
        store
            .upsert(FriendEntry {
                velox_id: "VLX-1122-3344".to_owned(),
                user_tag: Some("Studio#12345".to_owned()),
                name: "Studio PC".to_owned(),
                cert_sha256: host_fp.clone(),
                friend_secret: "secret_remote_host".to_owned(),
                access: FriendAccess::Unattended,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: None,
                public_endpoint: None,
                tailscale_ip: Some("100.64.0.10".to_owned()),
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            })
            .expect("upsert remote host");
        store
            .upsert(FriendEntry {
                velox_id: "VLX-9988-7766".to_owned(),
                user_tag: Some("Laptop#54321".to_owned()),
                name: "Work Laptop".to_owned(),
                cert_sha256: other_fp.clone(),
                friend_secret: "secret_other_host".to_owned(),
                access: FriendAccess::Unattended,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.10.20".to_owned()),
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            })
            .expect("upsert second host");
        store.save(&friends_path).expect("save initial store");

        // 2. Mismatched peer TLS cert must NOT overwrite VLX-1122-3344 even if velox_id matches.
        let spoofed = persist_host_wol_info_to_friends_file(
            &friends_path,
            Some("VLX-1122-3344"),
            Some(&"deadbeef".repeat(8)),
            "02:11:22:33:44:55",
            Some("192.168.1.99"),
        )
        .expect("mismatched cert returns Ok(false)");
        assert!(!spoofed);

        // 3. Invalid MAC is safely ignored; public/loopback LAN IP is ignored while valid MAC persists.
        assert!(!persist_host_wol_info_to_friends_file(
            &friends_path,
            Some("VLX-1122-3344"),
            Some(&host_fp),
            "not-a-mac",
            Some("192.168.1.50"),
        )
        .expect("invalid MAC returns Ok(false)"));

        let updated_mac_only = persist_host_wol_info_to_friends_file(
            &friends_path,
            None,
            Some(&host_fp),
            "d8-bb-c1-00-12-34",
            Some("8.8.8.8"),
        )
        .expect("persist valid MAC ignoring public LAN IP");
        assert!(updated_mac_only);
        let after_step3 = FriendsStore::load(&friends_path);
        let host_entry = after_step3
            .find_by_id("VLX-1122-3344")
            .expect("remote host entry present");
        assert_eq!(host_entry.mac_address.as_deref(), Some("D8:BB:C1:00:12:34"));
        assert_eq!(host_entry.lan_ip, None, "public IP must not be persisted");
        let inv_entry = after_step3
            .find_by_id("INV-1122-3344")
            .expect("invite entry untouched");
        assert_eq!(inv_entry.mac_address, None, "INV-* must never be mutated");

        // 4. Receiving private LAN IP fills empty lan_ip; re-receiving identical metadata is a no-op.
        let filled_lan = persist_host_wol_info_to_friends_file(
            &friends_path,
            Some("VLX-1122-3344"),
            Some(&host_fp),
            "D8:BB:C1:00:12:34",
            Some("192.168.1.50"),
        )
        .expect("fill empty lan_ip");
        assert!(filled_lan);
        let after_step4 = FriendsStore::load(&friends_path);
        assert_eq!(
            after_step4
                .find_by_id("VLX-1122-3344")
                .expect("host")
                .lan_ip
                .as_deref(),
            Some("192.168.1.50")
        );

        let idempotent = persist_host_wol_info_to_friends_file(
            &friends_path,
            Some("VLX-1122-3344"),
            Some(&host_fp),
            "d8:bb:c1:00:12:34",
            Some("192.168.1.99"),
        )
        .expect("existing lan_ip preserved and same MAC is no-op");
        assert!(!idempotent);
        assert_eq!(
            FriendsStore::load(&friends_path)
                .find_by_id("VLX-1122-3344")
                .expect("host")
                .lan_ip
                .as_deref(),
            Some("192.168.1.50"),
            "non-empty lan_ip must never be overwritten"
        );

        // 5. Fallback match by `target_velox_id` when `peer_cert_sha256` is None preserves existing lan_ip.
        let by_id = persist_host_wol_info_to_friends_file(
            &friends_path,
            Some("vlx-9988-7766"),
            None,
            "02:aa:bb:cc:dd:ee",
            Some("10.0.0.5"),
        )
        .expect("match by velox_id fallback");
        assert!(by_id);
        let after_step5 = FriendsStore::load(&friends_path);
        let other = after_step5.find_by_id("VLX-9988-7766").expect("other host");
        assert_eq!(other.mac_address.as_deref(), Some("02:AA:BB:CC:DD:EE"));
        assert_eq!(other.lan_ip.as_deref(), Some("192.168.10.20"));

        // 6. validate_wol_lan_ip rejects loopback, public, IPv6, whitespace, and control chars.
        assert_eq!(
            validate_wol_lan_ip(Some("169.254.10.20")).as_deref(),
            Some("169.254.10.20")
        );
        for bad_ip in [
            "127.0.0.1",
            "8.8.8.8",
            "100.64.0.1",
            " 192.168.1.1",
            "192.168.1.1\n",
            "::1",
            "not-an-ip",
        ] {
            assert_eq!(
                validate_wol_lan_ip(Some(bad_ip)),
                None,
                "validate_wol_lan_ip must reject {bad_ip:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
