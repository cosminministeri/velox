mod audio;
mod capture;
pub mod clipboard;
pub mod cloud_signaling;
mod discovery;
pub mod display_mgr;
mod encode;
pub mod file_sync_host;
#[allow(dead_code)]
mod i18n;
pub mod input;
pub mod ios_ancs;
pub mod kvm;
pub mod laser_overlay;
pub mod media_control;
pub mod notchie;
#[cfg(windows)]
mod phone_hub;
pub mod privacy;
mod probe;
pub mod service;
mod session_badge;
pub mod telemetry;
mod tray;
#[cfg(windows)]
mod ui_d2d;
pub mod updater;
pub mod webcam_window;

use std::collections::HashMap;
use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;
use velox_core::audio::clipboard_hash;
use velox_core::clipboard_history::{build_aether_clipboard_payload, ClipboardHistory};
use velox_core::file_sync::{
    ensure_no_reparse_in_path_chain, generate_transfer_id, is_forbidden_sensitive_transfer_path,
    scan_paths_for_transfer_with_filter, send_push_stream_legacy, send_push_stream_with_scope,
    validate_safe_drop_paths, validate_single_name, FileSyncError, FileTransferProgress,
    FsSecurityScope, PathAllowFilter,
};
use velox_core::drop_store::{DropEntry, DropStore, DROP_STORE_FILENAME};
use velox_core::friends::{
    derive_security_check_code, derive_velox_id, format_user_tag, generate_friend_secret,
    generate_unique_discriminator, sanitize_username, FriendAccess, FriendEntry, FriendsStore,
};
use velox_core::nat::{
    discover_public_endpoint_stun, try_upnp_map_udp_port, try_upnp_unmap_udp_port, UpnpMapping,
};
use velox_core::packetizer::{packetize_frame, FrameReassembler, PacketizerError};
use velox_core::protocol::{
    validate_safe_http_url, AetherCallState, AetherCompanionPacket, AetherCompanionPayload,
    AetherDeviceTelemetry, AetherDriveEntry, AetherDropKind, AetherDropMessage,
    AetherFileTransferAction, AetherFileTransferControl, AetherKvmAction, AetherKvmControl,
    AetherKvmEdge, AetherMediaControl, AetherNotificationAction, AetherNotificationBridge,
    AetherPhoneAction, AetherPhoneControl, AetherPhoneData, AetherPhoneDataPayload,
    AetherRemoteInputMode, AetherRezumeHandoff, AetherRezumeKind, ChromaMode, ClipboardPayload,
    CodecId, DeviceCapabilities, DisplayInfo, InputEvent, MediaKind, MouseButton, PairingPayload,
    PlatformKind, RemoteMediaAction, RemotePowerAction, ResolutionRequestMode,
    AETHER_COMPANION_V3_SCHEMA_VERSION, AETHER_CONTROL_SCHEMA_VERSION, MAX_AETHER_APP_NAME_BYTES,
    MAX_AETHER_CONTACTS_LIMIT,
    MAX_AETHER_DROP_TEXT_BYTES, MAX_AETHER_ID_BYTES, MAX_AETHER_KVM_MONITORS,
    MAX_AETHER_NOTIFICATION_BODY_BYTES, MAX_AETHER_PACKAGE_NAME_BYTES,
    MAX_AETHER_PHOTO_FULL_TOTAL_BYTES, MAX_AETHER_PHOTO_LIST_ITEMS, MAX_AETHER_REPLY_TEXT_BYTES,
    MAX_AETHER_REZUME_PAYLOAD_BYTES, MAX_AETHER_ROOT_NAME_BYTES, MAX_AETHER_SMS_THREADS,
    MAX_AETHER_TITLE_BYTES, MAX_DISPLAYS,
};
use velox_core::web_portal::{
    WebPortalHostBridge, WebPortalHostStatus, MAX_WEB_PORTAL_UPLOAD_BYTES,
};
use velox_core::security::{encode_pairing_uri, sha256_hex, HostIdentity};
use velox_core::settings::{ResolutionMode, ShareDisplayMode, VeloxSettings, SETTINGS_FILENAME};
use velox_core::transport::{
    normalize_persistent_access_key, resolve_canonical_relay_token, AccessLevel,
    ConnectedClientInfo, FriendRequestDecision, HostAuthDecision, HostAuthHook, HostEvent,
    HostFriendRequestHook, HostSessionConfig, IncomingAuthRequest, IncomingFriendRequest,
    QuicHostServer, SecurityAuditEvent, SecurityAuditKind, RELAY_TOKEN_LEN,
};
use velox_core::{CORE_VERSION, DEFAULT_PORT, MAX_DATAGRAM_PAYLOAD, PROTOCOL_VERSION};
use velox_signaling::protocol::{
    decode_signal, encode_signal, generate_auth_token, SignalMessage, DEFAULT_SIGNALING_PORT,
    PUNCH_DATAGRAM_MAGIC, SIGNAL_AUTH_TOKEN_LEN,
};

use crate::audio::wasapi::{
    start_wasapi_loopback_with_self_exclusion_flag, AudioPacket, HostMicRenderer, WasapiHandle,
};
#[cfg(windows)]
use crate::capture::dxgi::D3d11Nv12CaptureOutcome;
use crate::capture::dxgi::{
    compute_target_stream_dims, CaptureError, DxgiCapturer, Nv12CaptureOutcome,
};
use crate::clipboard::{HostClipboardDaemon, LocalClipboardEvent};
use crate::file_sync_host::ClipboardFilePushGuard;
use crate::discovery::{start_discovery_responder_with_controls, DiscoveryConfig};
use crate::display_mgr::{
    display_rect_for_index, enumerate_displays, DisplayRect, DisplayResolutionGuard,
};
use crate::encode::mf_hw::{
    align_even_dimensions, detect_annexb_keyframe, probe_hw_encoder_support, MfHardwareEncoder,
};
use crate::input::gamepad::ViGEmManager;
use crate::input::win32::{
    inject_input_on_display, is_current_process_elevated, release_all_modifiers,
};
use crate::privacy::PrivacyCurtain;
use crate::probe::{init_dpi_awareness, probe_capabilities};
use crate::service::ServiceLiveStatus;
use crate::tray::{activate_existing_dashboard, start_tray, TrayConfig};

pub(crate) const FRIENDS_FILENAME: &str = "friends.json";
pub(crate) const SIGNALING_CONF_FILENAME: &str = "signaling.conf";

const SELF_TEST_FRAME_LEN: usize = 4096;
const SELF_TEST_FRAME_ID: u32 = 1;
const SELF_TEST_TIMESTAMP_US: u32 = 16_667;

const DEFAULT_FPS: u8 = 60;
const DEFAULT_BITRATE_KBPS: u32 = 15_000;
const MIN_BITRATE_KBPS: u32 = 300;
const MAX_BITRATE_KBPS: u32 = 150_000;
const ENCODE_TEST_FRAMES: usize = 5;
const DXGI_CAPTURE_TIMEOUT_MS: u32 = 8;
const DROP_KEYFRAME_COOLDOWN: Duration = Duration::from_millis(800);
const UPNP_LEASE_SECS: u32 = 3_600;
const UPNP_RENEW_INTERVAL: Duration = Duration::from_secs(1_800);
const SIGNALING_REGISTER_INTERVAL: Duration = Duration::from_secs(25);
const LIVE_STATUS_SYNC_INTERVAL: Duration = Duration::from_secs(2);
const SETTINGS_RELOAD_INTERVAL: Duration = Duration::from_secs(2);
const HOST_TELEMETRY_INTERVAL: Duration = Duration::from_secs(1);
#[cfg(windows)]
const APPROVAL_TIMEOUT_SECS: u32 = 25;
#[cfg(windows)]
const FRIEND_REQUEST_PROMPT_TIMEOUT_SECS: u32 = 45;

/// Resolves a sensible sanitized Windows username for the default Parsec-style `Username#12345`
/// tag. When running under `NT AUTHORITY\SYSTEM`, inspects the active interactive user profile
/// folder name first (avoiding machine-account `$` names or `SYSTEM`).
pub(crate) fn default_windows_username() -> String {
    if service::is_running_as_system() {
        if let Some(profile_name) = service::resolve_active_user_profile_dir()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        {
            let trimmed = profile_name.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("systemprofile") {
                return sanitize_username(trimmed);
            }
        }
    }
    if let Ok(user) = std::env::var("USERNAME") {
        let trimmed = user.trim();
        if !trimmed.is_empty()
            && !trimmed.ends_with('$')
            && !trimmed.eq_ignore_ascii_case("SYSTEM")
        {
            return sanitize_username(trimmed);
        }
    }
    if let Ok(comp) = std::env::var("COMPUTERNAME") {
        let trimmed = comp.trim();
        if !trimmed.is_empty() {
            return sanitize_username(trimmed);
        }
    }
    sanitize_username("")
}

/// Shared live network & NAT traversal state exposed to the Dashboard UI and `live_status.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HostNetworkSnapshot {
    pub lan_ip: String,
    pub tailscale_ip: Option<String>,
    pub public_endpoint: Option<String>,
    pub upnp_active: bool,
    pub signaling_status: String,
    pub signaling_server: Option<String>,
}

const USAGE: &str = "\
velox-host - Velox native Windows remote desktop host

USAGE:
    velox-host [OPTIONS]

OPTIONS:
    --check                 Run host capability probe and packetizer self-test
    --encode-test           Run live DXGI + Media Foundation H.264 encode smoke test
    --serve                 Start native QUIC streaming host server
      --port <u16>          UDP port to bind (default: 47984)
      --codec <h264|hevc|av1> Default video codec (default: h264)
      --fps <u8>            Target capture FPS, 1..=240 (default: 60)
      --bitrate-kbps <u32>  Initial video bitrate in kbps (default: 15000)
      --no-pairing          Disable pairing PIN validation on Hello
      --no-tray             Disable Windows system tray icon
      --no-audio            Disable WASAPI loopback Opus audio streaming
    --service               Run as Windows SCM NT AUTHORITY\\SYSTEM service supervisor
    --system-host           Run headless interactive Session-1 SYSTEM host (spawned by --service)
    --install-service       Install/repair VeloxService (NT AUTHORITY\\SYSTEM) natively without PowerShell
    --uninstall-service     Stop and delete VeloxService, scheduled task, and firewall rules (Admin)
      --silent              Suppress Win32 error dialogs during --install-service / --uninstall-service
      --purge-config        Also remove C:\\ProgramData\\Velox config/keys during --uninstall-service
    -h, --help              Print this help message and exit";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ServeOptions {
    port: u16,
    codec: CodecId,
    fps: u8,
    fps_explicit: bool,
    bitrate_kbps: u32,
    bitrate_explicit: bool,
    require_pairing: bool,
    enable_tray: bool,
    enable_audio: bool,
    show_dashboard_on_start: bool,
    system_host_mode: bool,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            codec: CodecId::H264,
            fps: DEFAULT_FPS,
            fps_explicit: false,
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            bitrate_explicit: false,
            require_pairing: true,
            enable_tray: true,
            enable_audio: true,
            show_dashboard_on_start: false,
            system_host_mode: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RunMode {
    Default,
    Check,
    Help,
    EncodeTest,
    Serve(ServeOptions),
}

impl RunMode {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Check => "check",
            Self::Help => "help",
            Self::EncodeTest => "encode-test",
            Self::Serve(_) => "serve",
        }
    }
}

#[derive(Debug, Error)]
enum HostError {
    #[error("unknown CLI argument: {0} (supported: --check, --encode-test, --serve, -h, --help)")]
    UnknownArgument(String),
    #[error("invalid CLI option value for {flag}: {detail}")]
    InvalidOptionValue { flag: &'static str, detail: String },
    #[error("packetizer self-test failed: {0}")]
    Packetizer(#[from] PacketizerError),
    #[error("packetizer self-test failed: {0}")]
    SelfTestMismatch(&'static str),
    #[error("encode smoke test failed: {0}")]
    EncodeTest(String),
    #[error("host runtime failed: {0}")]
    Runtime(String),
}

const DIAGNOSTIC_LOG_FILENAME: &str = "velox.log";
const DIAGNOSTIC_LOG_BACKUP: &str = "velox.log.1";
const DIAGNOSTIC_LOG_MAX_BYTES: u64 = 256 * 1024;

struct DiagnosticLogSink {
    dir: PathBuf,
    log_path: PathBuf,
    backup_path: PathBuf,
    is_program_data: bool,
}

impl DiagnosticLogSink {
    fn open_file_no_reparse(path: &Path, create: bool, append: bool, truncate: bool) -> Option<std::fs::File> {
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
            // FILE_FLAG_OPEN_REPARSE_POINT: never follow a reparse point / symlink on open.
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

    fn open_in_dir(dir: PathBuf, create_dir: bool, is_program_data: bool) -> Option<Self> {
        if is_symlink_or_reparse_point(&dir) {
            return None;
        }
        if create_dir {
            std::fs::create_dir_all(&dir).ok()?;
            if is_symlink_or_reparse_point(&dir) {
                return None;
            }
        } else if !dir.is_dir() {
            return None;
        }

        let log_path = dir.join(DIAGNOSTIC_LOG_FILENAME);
        let backup_path = dir.join(DIAGNOSTIC_LOG_BACKUP);
        if is_symlink_or_reparse_point(&log_path) || is_symlink_or_reparse_point(&backup_path) {
            return None;
        }

        let sink = Self {
            dir,
            log_path,
            backup_path,
            is_program_data,
        };

        let mut created_fresh = false;
        match std::fs::symlink_metadata(&sink.log_path) {
            Ok(meta) => {
                if meta.len() >= DIAGNOSTIC_LOG_MAX_BYTES {
                    sink.rotate_locked();
                    created_fresh = true;
                }
            }
            Err(_) => {
                created_fresh = true;
            }
        }

        // Probe writability before selecting this log destination (anti-reparse).
        Self::open_file_no_reparse(&sink.log_path, true, true, false)?;
        if created_fresh && sink.is_program_data {
            // Keep ProgramData diagnostic logs strictly SYSTEM + Administrators only (like security_audit.log).
            let _ = service::restrict_file_to_system_and_admins(&sink.log_path);
        }
        Some(sink)
    }

    fn open_default() -> Option<Self> {
        // 1. Prefer existing hardened C:\ProgramData\Velox\velox.log (never create ProgramData\Velox
        //    with weak inherited ACLs here; service::ensure_safe_dir_with_dacl creates it with SDDL).
        let program_data_dir = std::env::var_os("PROGRAMDATA")
            .filter(|v| !v.is_empty())
            .map(|p| PathBuf::from(p).join("Velox"))
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData\Velox"));
        if let Some(sink) = Self::open_in_dir(program_data_dir, false, true) {
            return Some(sink);
        }

        // 2. Fallback to %APPDATA%\Velox\velox.log, then %LOCALAPPDATA%\Velox\velox.log.
        for env_key in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
                let dir = PathBuf::from(base).join("Velox");
                if let Some(sink) = Self::open_in_dir(dir, true, false) {
                    return Some(sink);
                }
            }
        }
        None
    }

    fn rotate_locked(&self) {
        if is_symlink_or_reparse_point(&self.log_path)
            || is_symlink_or_reparse_point(&self.backup_path)
        {
            return;
        }
        let _ = std::fs::remove_file(&self.backup_path);
        if std::fs::rename(&self.log_path, &self.backup_path).is_err() {
            // If another Velox process briefly holds the file, truncate so it never grows past cap.
            let _ = Self::open_file_no_reparse(&self.log_path, false, false, true);
        } else if self.is_program_data {
            let _ = service::restrict_file_to_system_and_admins(&self.backup_path);
        }
    }

    fn append_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty()
            || is_symlink_or_reparse_point(&self.dir)
            || is_symlink_or_reparse_point(&self.log_path)
            || is_symlink_or_reparse_point(&self.backup_path)
        {
            return;
        }
        let mut created_fresh = false;
        match std::fs::symlink_metadata(&self.log_path) {
            Ok(meta) => {
                if meta.len().saturating_add(bytes.len() as u64) > DIAGNOSTIC_LOG_MAX_BYTES {
                    self.rotate_locked();
                    created_fresh = true;
                }
            }
            Err(_) => {
                created_fresh = true;
            }
        }
        if let Some(mut file) = Self::open_file_no_reparse(&self.log_path, true, true, false) {
            let _ = std::io::Write::write_all(&mut file, bytes);
            if created_fresh && self.is_program_data {
                let _ = service::restrict_file_to_system_and_admins(&self.log_path);
            }
        }
    }
}

struct DiagnosticTeeMakeWriter {
    log_file: Option<Arc<Mutex<DiagnosticLogSink>>>,
}

struct DiagnosticTeeWriter {
    log_file: Option<Arc<Mutex<DiagnosticLogSink>>>,
    buf: Vec<u8>,
}

impl std::io::Write for DiagnosticTeeWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for DiagnosticTeeWriter {
    fn drop(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let _ = std::io::Write::write_all(&mut std::io::stderr(), &self.buf);
        if let Some(ref sink) = self.log_file {
            if let Ok(mut guard) = sink.lock() {
                guard.append_bytes(&self.buf);
            }
        }
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for DiagnosticTeeMakeWriter {
    type Writer = DiagnosticTeeWriter;

    fn make_writer(&'a self) -> Self::Writer {
        DiagnosticTeeWriter {
            log_file: self.log_file.clone(),
            buf: Vec::with_capacity(256),
        }
    }
}

fn init_tracing() {
    static TRACING_INITIALIZED: AtomicBool = AtomicBool::new(false);
    if TRACING_INITIALIZED.swap(true, Ordering::AcqRel) {
        return;
    }
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let log_file = DiagnosticLogSink::open_default().map(|s| Arc::new(Mutex::new(s)));
    let writer = DiagnosticTeeMakeWriter { log_file };
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_ansi(false)
        .with_writer(writer)
        .try_init();
}

fn print_usage() {
    println!("{USAGE}");
}

fn next_utf8_value<I>(iter: &mut I, flag: &'static str) -> Result<String, HostError>
where
    I: Iterator<Item = OsString>,
{
    let raw = iter.next().ok_or_else(|| HostError::InvalidOptionValue {
        flag,
        detail: "missing value".to_owned(),
    })?;
    raw.into_string()
        .map_err(|bad| HostError::InvalidOptionValue {
            flag,
            detail: format!("non-UTF-8 value: {}", bad.to_string_lossy()),
        })
}

fn parse_serve_args<I>(mut iter: I) -> Result<ServeOptions, HostError>
where
    I: Iterator<Item = OsString>,
{
    let mut opts = ServeOptions::default();

    while let Some(arg) = iter.next() {
        let Some(flag) = arg.to_str() else {
            return Err(HostError::UnknownArgument(
                arg.to_string_lossy().into_owned(),
            ));
        };

        match flag {
            "--port" => {
                let raw = next_utf8_value(&mut iter, "--port")?;
                let port = raw.parse::<u16>().map_err(|_| HostError::InvalidOptionValue {
                    flag: "--port",
                    detail: format!("expected 1..=65535, got '{raw}'"),
                })?;
                if port == 0 {
                    return Err(HostError::InvalidOptionValue {
                        flag: "--port",
                        detail: "port must be > 0".to_owned(),
                    });
                }
                opts.port = port;
            }
            "--codec" => {
                let raw = next_utf8_value(&mut iter, "--codec")?;
                opts.codec = match raw.to_ascii_lowercase().as_str() {
                    "h264" | "avc" => CodecId::H264,
                    "hevc" | "h265" => CodecId::Hevc,
                    "av1" | "av01" => CodecId::Av1,
                    _ => {
                        return Err(HostError::InvalidOptionValue {
                            flag: "--codec",
                            detail: format!("expected 'h264', 'hevc', or 'av1', got '{raw}'"),
                        });
                    }
                };
            }
            "--fps" => {
                let raw = next_utf8_value(&mut iter, "--fps")?;
                let fps = raw.parse::<u8>().map_err(|_| HostError::InvalidOptionValue {
                    flag: "--fps",
                    detail: format!("expected 1..=240, got '{raw}'"),
                })?;
                if !(1..=240).contains(&fps) {
                    return Err(HostError::InvalidOptionValue {
                        flag: "--fps",
                        detail: format!("expected 1..=240, got '{fps}'"),
                    });
                }
                opts.fps = fps;
                opts.fps_explicit = true;
            }
            "--bitrate-kbps" => {
                let raw = next_utf8_value(&mut iter, "--bitrate-kbps")?;
                let kbps = raw
                    .parse::<u32>()
                    .map_err(|_| HostError::InvalidOptionValue {
                        flag: "--bitrate-kbps",
                        detail: format!("expected integer kbps, got '{raw}'"),
                    })?;
                if !(MIN_BITRATE_KBPS..=MAX_BITRATE_KBPS).contains(&kbps) {
                    return Err(HostError::InvalidOptionValue {
                        flag: "--bitrate-kbps",
                        detail: format!(
                            "expected {MIN_BITRATE_KBPS}..={MAX_BITRATE_KBPS}, got '{kbps}'"
                        ),
                    });
                }
                opts.bitrate_kbps = kbps;
                opts.bitrate_explicit = true;
            }
            "--no-pairing" => opts.require_pairing = false,
            "--no-tray" => opts.enable_tray = false,
            "--no-audio" => opts.enable_audio = false,
            "--gui" => opts.show_dashboard_on_start = true,
            "--minimized" => opts.show_dashboard_on_start = false,
            "--autostart" | "--portable" | "--no-elevate" => {}
            "--cleanup-staged" => {
                if iter.next().is_none() {
                    return Err(HostError::InvalidOptionValue {
                        flag: "--cleanup-staged",
                        detail: "missing value".to_owned(),
                    });
                }
            }
            other => return Err(HostError::UnknownArgument(other.to_owned())),
        }
    }

    Ok(opts)
}

fn parse_args<I, S>(args: I) -> Result<RunMode, HostError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut iter = args.into_iter().skip(1).map(Into::into);
    match iter.next() {
        None => Ok(RunMode::Default),
        Some(arg) => match arg.to_str() {
            Some("--check") => match iter.next() {
                None => Ok(RunMode::Check),
                Some(extra) => Err(HostError::UnknownArgument(
                    extra.to_string_lossy().into_owned(),
                )),
            },
            Some("-h" | "--help") => match iter.next() {
                None => Ok(RunMode::Help),
                Some(extra) => Err(HostError::UnknownArgument(
                    extra.to_string_lossy().into_owned(),
                )),
            },
            Some("--encode-test") => match iter.next() {
                None => Ok(RunMode::EncodeTest),
                Some(extra) => Err(HostError::UnknownArgument(
                    extra.to_string_lossy().into_owned(),
                )),
            },
            Some("--serve") => Ok(RunMode::Serve(parse_serve_args(iter)?)),
            _ => Err(HostError::UnknownArgument(
                arg.to_string_lossy().into_owned(),
            )),
        },
    }
}

fn verify_packetizer_roundtrip() -> Result<usize, HostError> {
    let payload: Vec<u8> = (0..SELF_TEST_FRAME_LEN)
        .map(|idx| ((idx.wrapping_mul(29) ^ 0x5A) & 0xFF) as u8)
        .collect();

    let datagrams = packetize_frame(
        SELF_TEST_FRAME_ID,
        SELF_TEST_TIMESTAMP_US,
        MediaKind::Video,
        CodecId::H264,
        true,
        &payload,
    )?;

    let expected_fragments = SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD);
    if datagrams.len() != expected_fragments {
        return Err(HostError::SelfTestMismatch("unexpected fragment count"));
    }

    let mut reassembler = FrameReassembler::default();
    let mut assembled = None;
    // Feed datagrams in reverse order so out-of-order reassembly is verified on the host.
    for datagram in datagrams.iter().rev() {
        if let Some(frame) = reassembler.push_datagram(datagram)? {
            if assembled.is_some() {
                return Err(HostError::SelfTestMismatch(
                    "reassembler emitted duplicate frames",
                ));
            }
            assembled = Some(frame);
        }
    }

    let frame = assembled.ok_or(HostError::SelfTestMismatch(
        "reassembler did not produce a complete frame",
    ))?;

    if frame.frame_id != SELF_TEST_FRAME_ID
        || frame.timestamp_us != SELF_TEST_TIMESTAMP_US
        || frame.media != MediaKind::Video
        || frame.codec != CodecId::H264
        || !frame.is_keyframe
        || frame.payload != payload
    {
        return Err(HostError::SelfTestMismatch(
            "reassembled frame metadata or payload mismatch",
        ));
    }

    if reassembler.pending_count() != 0 || reassembler.buffered_bytes() != 0 {
        return Err(HostError::SelfTestMismatch(
            "reassembler left pending frames or buffered bytes after completion",
        ));
    }

    Ok(datagrams.len())
}

fn build_synthetic_bgra(width: u32, height: u32, frame_idx: usize) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut buf = vec![0u8; w * h * 4];
    let shift = (frame_idx * 37) as u8;
    for y in 0..h {
        let g = ((y * 255) / h.max(1)) as u8;
        let row = &mut buf[y * w * 4..(y + 1) * w * 4];
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let r = (((x * 255) / w.max(1)) as u8).wrapping_add(shift);
            let b = shift.wrapping_mul(3);
            px[0] = b;
            px[1] = g;
            px[2] = r;
            px[3] = 255;
        }
    }
    buf
}

fn run_encode_test() -> Result<(), HostError> {
    init_dpi_awareness();
    let _timer_guard = HighResTimerGuard::activate();

    let mut capturer = match DxgiCapturer::new() {
        Ok(c) => Some(c),
        Err(err) => {
            tracing::warn!(
                error = %err,
                "DXGI capture unavailable; falling back to synthetic BGRA test frames"
            );
            None
        }
    };

    let mut packets = Vec::new();
    let mut zero_copy_used = false;
    let mut used_gpu_vp = false;
    let mut capture_source = "synthetic";
    let mut total_cap_ms = 0.0f64;
    let mut total_enc_ms = 0.0f64;
    let mut timed_frames = 0usize;

    // 1. Try true Zero-Copy VRAM path (DXGI -> GPU VideoProcessor 8-slot NV12 ring -> NVENC MFT).
    #[cfg(windows)]
    let zero_copy_summary: Option<(CodecId, &'static str, u32, u32, usize)> = 'zc: {
        let Some(ref mut cap) = capturer else {
            break 'zc None;
        };
        let Some(d3d_dev) = cap.d3d11_device().cloned() else {
            break 'zc None;
        };

        let mut first_frame = None;
        let mut first_cap_ms = 0.0f64;
        for _ in 0..6 {
            let t0 = Instant::now();
            match cap.capture_frame_d3d11_nv12(250, 1920, 1080) {
                Ok(D3d11Nv12CaptureOutcome::Frame {
                    texture,
                    width,
                    height,
                }) => {
                    first_cap_ms = t0.elapsed().as_secs_f64() * 1_000.0;
                    first_frame = Some((texture, width, height));
                    break;
                }
                Ok(D3d11Nv12CaptureOutcome::Timeout) => continue,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "DXGI D3D11 zero-copy capture unavailable; testing CPU NV12 path"
                    );
                    break 'zc None;
                }
            }
        }

        let Some((first_tex, first_w, first_h)) = first_frame else {
            break 'zc None;
        };
        let Ok((enc_w, enc_h)) = align_even_dimensions(first_w, first_h) else {
            break 'zc None;
        };
        let mut encoder = match MfHardwareEncoder::new_with_d3d11(
            CodecId::H264,
            enc_w,
            enc_h,
            60,
            8_000,
            Some(&d3d_dev),
        ) {
            Ok(enc) => enc,
            Err(err) => {
                tracing::warn!(error = %err, "zero-copy encoder init failed; falling back to CPU NV12 path");
                break 'zc None;
            }
        };

        if !encoder.is_zero_copy() {
            tracing::warn!(
                "encoder did not accept D3D11 device manager (zero_copy=false); falling back to CPU NV12 path"
            );
            drop(encoder);
            break 'zc None;
        }

        zero_copy_used = true;
        used_gpu_vp = true;
        capture_source = "dxgi-d3d11-zerocopy";
        let backend = if encoder.is_hardware() {
            "hardware"
        } else {
            "software"
        };

        let mut last_tex = first_tex;
        let mut produced_frames = 0usize;
        for idx in 0..ENCODE_TEST_FRAMES {
            let (tex, cap_ms) = if idx == 0 {
                (last_tex.clone(), first_cap_ms)
            } else {
                let t0 = Instant::now();
                match cap.capture_frame_d3d11_nv12(250, 1920, 1080) {
                    Ok(D3d11Nv12CaptureOutcome::Frame {
                        texture,
                        width,
                        height,
                    }) if (width, height) == (first_w, first_h) => {
                        last_tex = texture.clone();
                        (texture, t0.elapsed().as_secs_f64() * 1_000.0)
                    }
                    Ok(D3d11Nv12CaptureOutcome::Timeout) => (last_tex.clone(), 0.0),
                    Ok(D3d11Nv12CaptureOutcome::Frame { .. }) => (last_tex.clone(), 0.0),
                    Err(err) => {
                        tracing::warn!(error = %err, "zero-copy capture failed mid-test");
                        break;
                    }
                }
            };

            let ts_100ns = (idx as i64) * 166_667;
            let enc_t0 = Instant::now();
            match encoder.encode_d3d11_nv12(&tex, ts_100ns, idx == 0) {
                Ok(produced) => {
                    let enc_ms = enc_t0.elapsed().as_secs_f64() * 1_000.0;
                    total_cap_ms += cap_ms;
                    total_enc_ms += enc_ms;
                    timed_frames += 1;
                    produced_frames += 1;
                    tracing::info!(
                        frame = idx,
                        zero_copy = true,
                        capture_ms = format_args!("{cap_ms:.2}"),
                        encode_ms = format_args!("{enc_ms:.2}"),
                        total_ms = format_args!("{:.2}", cap_ms + enc_ms),
                        packets = produced.len(),
                        "encode-test frame timing"
                    );
                    packets.extend(produced);
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "zero-copy encode_d3d11_nv12 failed; falling back to CPU NV12 path"
                    );
                    packets.clear();
                    total_cap_ms = 0.0;
                    total_enc_ms = 0.0;
                    timed_frames = 0;
                    zero_copy_used = false;
                    drop(encoder);
                    break 'zc None;
                }
            }
        }

        if let Ok(flushed) = encoder.flush() {
            packets.extend(flushed);
        }
        let codec = encoder.codec();
        let (dim_w, dim_h) = encoder.dimensions();
        // Drop encoder BEFORE capturer releases the shared `ID3D11Device`.
        drop(encoder);
        Some((codec, backend, dim_w, dim_h, produced_frames))
    };

    #[cfg(not(windows))]
    let zero_copy_summary: Option<(CodecId, &'static str, u32, u32, usize)> = None;

    let (encoder_codec, backend, dim_w, dim_h, input_frames) =
        if let Some(summary) = zero_copy_summary {
            summary
        } else {
            let mut nv12_frames: Vec<(u32, u32, Vec<u8>, f64)> =
                Vec::with_capacity(ENCODE_TEST_FRAMES);

            if let Some(ref mut cap) = capturer {
                let mut scratch = Vec::new();
                for attempt in 0..(ENCODE_TEST_FRAMES + 4) {
                    if nv12_frames.len() >= ENCODE_TEST_FRAMES {
                        break;
                    }
                    let t0 = Instant::now();
                    match cap.capture_frame_nv12(250, 1920, 1080, &mut scratch) {
                        Ok(Nv12CaptureOutcome::Frame {
                            width,
                            height,
                            used_gpu_vp: gpu_vp,
                        }) => {
                            let cap_ms = t0.elapsed().as_secs_f64() * 1_000.0;
                            capture_source = if gpu_vp {
                                "dxgi-gpu-nv12"
                            } else {
                                "dxgi-cpu-nv12"
                            };
                            used_gpu_vp = gpu_vp;
                            if nv12_frames.is_empty()
                                || (width, height) == (nv12_frames[0].0, nv12_frames[0].1)
                            {
                                nv12_frames.push((width, height, scratch.clone(), cap_ms));
                            }
                        }
                        Ok(Nv12CaptureOutcome::Timeout) => {
                            if let Some((w, h, data, _)) = nv12_frames.last().cloned() {
                                nv12_frames.push((w, h, data, 0.0));
                            } else if attempt + 1 >= ENCODE_TEST_FRAMES + 4 {
                                tracing::warn!(
                                    "DXGI timed out before first frame; using synthetic fallback"
                                );
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "DXGI NV12 frame capture failed; using synthetic fallback"
                            );
                            break;
                        }
                    }
                }
            }

            if !nv12_frames.is_empty() {
                let (first_w, first_h, _, _) = nv12_frames[0];
                let (enc_w, enc_h) = align_even_dimensions(first_w, first_h)
                    .map_err(|e| HostError::EncodeTest(e.to_string()))?;

                let mut encoder = MfHardwareEncoder::new(CodecId::H264, enc_w, enc_h, 60, 8_000)
                    .map_err(|e| HostError::EncodeTest(e.to_string()))?;
                let backend = if encoder.is_hardware() {
                    "hardware"
                } else {
                    "software"
                };

                for (idx, (w, h, nv12, cap_ms)) in nv12_frames.iter().enumerate() {
                    let ts_100ns = (idx as i64) * 166_667;
                    let enc_t0 = Instant::now();
                    let produced = encoder
                        .encode_nv12(nv12, *w, *h, ts_100ns, idx == 0)
                        .map_err(|e| HostError::EncodeTest(e.to_string()))?;
                    let enc_ms = enc_t0.elapsed().as_secs_f64() * 1_000.0;
                    total_cap_ms += *cap_ms;
                    total_enc_ms += enc_ms;
                    timed_frames += 1;
                    tracing::info!(
                        frame = idx,
                        zero_copy = false,
                        capture_ms = format_args!("{cap_ms:.2}"),
                        encode_ms = format_args!("{enc_ms:.2}"),
                        total_ms = format_args!("{:.2}", cap_ms + enc_ms),
                        used_gpu_vp,
                        packets = produced.len(),
                        "encode-test frame timing"
                    );
                    packets.extend(produced);
                }
                let flushed = encoder
                    .flush()
                    .map_err(|e| HostError::EncodeTest(e.to_string()))?;
                packets.extend(flushed);

                let codec = encoder.codec();
                let (dw, dh) = encoder.dimensions();
                (codec, backend, dw, dh, nv12_frames.len())
            } else {
                capture_source = "synthetic";
                let w = 1280u32;
                let h = 720u32;
                let stride = (w as usize) * 4;
                let mut encoder = MfHardwareEncoder::new(CodecId::H264, w, h, 60, 8_000)
                    .map_err(|e| HostError::EncodeTest(e.to_string()))?;
                let backend = if encoder.is_hardware() {
                    "hardware"
                } else {
                    "software"
                };

                for idx in 0..ENCODE_TEST_FRAMES {
                    let bgra = build_synthetic_bgra(w, h, idx);
                    let ts_100ns = (idx as i64) * 166_667;
                    let enc_t0 = Instant::now();
                    let produced = encoder
                        .encode_bgra(&bgra, w, h, stride, ts_100ns, idx == 0)
                        .map_err(|e| HostError::EncodeTest(e.to_string()))?;
                    let enc_ms = enc_t0.elapsed().as_secs_f64() * 1_000.0;
                    total_enc_ms += enc_ms;
                    timed_frames += 1;
                    tracing::info!(
                        frame = idx,
                        zero_copy = false,
                        capture_ms = format_args!("0.00"),
                        encode_ms = format_args!("{enc_ms:.2}"),
                        total_ms = format_args!("{enc_ms:.2}"),
                        packets = produced.len(),
                        "encode-test synthetic frame timing"
                    );
                    packets.extend(produced);
                }
                let flushed = encoder
                    .flush()
                    .map_err(|e| HostError::EncodeTest(e.to_string()))?;
                packets.extend(flushed);

                let codec = encoder.codec();
                let (dw, dh) = encoder.dimensions();
                (codec, backend, dw, dh, ENCODE_TEST_FRAMES)
            }
        };

    drop(capturer);

    let total_bytes: usize = packets.iter().map(|p| p.data.len()).sum();
    let annexb_keyframe = packets
        .iter()
        .any(|p| detect_annexb_keyframe(encoder_codec, &p.data));
    let any_keyframe = annexb_keyframe || packets.iter().any(|p| p.is_keyframe);
    let denom = timed_frames.max(1) as f64;
    let avg_capture_ms = total_cap_ms / denom;
    let avg_encode_ms = total_enc_ms / denom;

    tracing::info!(
        backend,
        zero_copy = zero_copy_used,
        capture_source,
        used_gpu_vp,
        codec = ?encoder_codec,
        resolution = %format!("{dim_w}x{dim_h}"),
        input_frames,
        avg_capture_ms = format_args!("{avg_capture_ms:.2}"),
        avg_encode_ms = format_args!("{avg_encode_ms:.2}"),
        avg_total_ms = format_args!("{:.2}", avg_capture_ms + avg_encode_ms),
        output_packets = packets.len(),
        total_bytes,
        annexb_keyframe,
        "velox-host encode smoke test complete"
    );

    if packets.is_empty() || total_bytes == 0 {
        return Err(HostError::EncodeTest(
            "encoder emitted zero compressed bytes".to_owned(),
        ));
    }
    if !any_keyframe {
        return Err(HostError::EncodeTest(
            "no H.264 Annex-B keyframe detected in encoded output".to_owned(),
        ));
    }

    Ok(())
}

fn is_dir_writable(dir: &std::path::Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".velox-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn select_writable_identity_dir(candidates: &[PathBuf]) -> Result<PathBuf, HostError> {
    for candidate in candidates {
        if is_dir_writable(candidate) {
            return Ok(candidate.clone());
        }
        tracing::warn!(
            path = %candidate.display(),
            "identity directory candidate is not writable; trying next fallback"
        );
    }
    Err(HostError::Runtime(
        "no writable host identity directory found (checked %APPDATA%\\Velox, %LOCALAPPDATA%\\Velox, and ./.velox-identity)"
            .to_owned(),
    ))
}

fn host_identity_dir() -> Result<PathBuf, HostError> {
    if service::is_portable_mode() {
        let dir = service::portable_data_dir().ok_or_else(|| {
            HostError::Runtime(
                "portable data directory (<exe_dir>\\velox-data) is unavailable or unsafe (reparse/symlink)"
                    .to_owned(),
            )
        })?;
        return select_writable_identity_dir(&[dir]);
    }
    let mut candidates = Vec::with_capacity(4);
    if let Some(shared_dir) = service::shared_service_config_dir() {
        candidates.push(shared_dir);
    }
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(appdata).join("Velox"));
    }
    if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(local_appdata).join("Velox"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(".velox-identity"));
    }
    select_writable_identity_dir(&candidates)
}

static UPLOAD_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn path_is_symlink_or_reparse(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn remove_regular_file_safe(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !path_is_symlink_or_reparse(path) && meta.file_type().is_file() {
        let _ = std::fs::remove_file(path);
    }
}

fn remove_user_downloads_temp_file_safe(path: &Path) {
    // Never remove user-controlled paths as `NT AUTHORITY\SYSTEM` if impersonation fails.
    let Ok(_imp) = service::impersonate_active_console_user() else {
        return;
    };
    // Never delete through a poisoned/swapped reparse parent directory.
    let Some(parent) = path.parent() else {
        return;
    };
    if ensure_no_reparse_in_path_chain(parent).is_err() {
        return;
    }
    remove_regular_file_safe(path);
}

/// Resolves and validates the active interactive user's profile directory.
/// MUST be called BEFORE `service::impersonate_active_console_user()` because
/// `WTSQueryUserToken` requires `SE_TCB_NAME` (held by `NT AUTHORITY\SYSTEM`, not the
/// impersonated standard user token).
fn resolve_safe_active_user_profile_dir() -> Result<PathBuf, String> {
    let running_as_system = service::is_running_as_system();
    let profile = service::resolve_active_user_profile_dir().or_else(|| {
        if running_as_system {
            None
        } else {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        }
    });
    let profile_dir =
        profile.ok_or_else(|| "active user profile directory unavailable".to_owned())?;
    if file_sync_host::is_forbidden_browse_path(&profile_dir) {
        return Err("refusing forbidden profile path".to_owned());
    }
    ensure_no_reparse_in_path_chain(&profile_dir)
        .map_err(|e| format!("unsafe user profile path: {e}"))?;
    Ok(profile_dir)
}

fn verify_opened_regular_file_handle(file: &std::fs::File) -> Result<(), String> {
    let meta = file
        .metadata()
        .map_err(|e| format!("failed to query opened file handle metadata: {e}"))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err("refusing opened reparse point handle".to_owned());
        }
    }
    if !meta.file_type().is_file() {
        return Err("refusing non-regular file handle".to_owned());
    }
    Ok(())
}

/// Resolves `<UserDownloads>\Velox` (or `<UserDownloads>\Velox\<subdir>`) with strict
/// anti-reparse verification across every path component. Caller MUST already hold
/// [`service::impersonate_active_console_user`] on the current thread when running as `SYSTEM`.
fn resolve_velox_downloads_dir_in_scope(
    profile_dir: &Path,
    subdir: Option<&str>,
) -> Result<PathBuf, String> {
    ensure_no_reparse_in_path_chain(profile_dir)
        .map_err(|e| format!("unsafe user profile path: {e}"))?;

    let downloads = profile_dir.join("Downloads");
    let onedrive_downloads = profile_dir.join("OneDrive").join("Downloads");
    let base_parent = if downloads.exists() {
        ensure_no_reparse_in_path_chain(&downloads)
            .map_err(|e| format!("unsafe Downloads directory: {e}"))?;
        if downloads.is_dir() {
            downloads
        } else {
            return Err("Downloads path is not a directory".to_owned());
        }
    } else if onedrive_downloads.exists() {
        ensure_no_reparse_in_path_chain(&onedrive_downloads)
            .map_err(|e| format!("unsafe OneDrive Downloads directory: {e}"))?;
        if onedrive_downloads.is_dir() {
            onedrive_downloads
        } else {
            return Err("OneDrive Downloads path is not a directory".to_owned());
        }
    } else {
        std::fs::create_dir_all(&downloads)
            .map_err(|e| format!("failed to create Downloads directory: {e}"))?;
        ensure_no_reparse_in_path_chain(&downloads)
            .map_err(|e| format!("unsafe Downloads directory after create: {e}"))?;
        downloads
    };

    let mut target = base_parent.join("Velox");
    if target.exists() {
        if path_is_symlink_or_reparse(&target) || !target.is_dir() {
            return Err("refusing symlink/reparse Velox downloads folder".to_owned());
        }
    } else {
        std::fs::create_dir_all(&target)
            .map_err(|e| format!("failed to create Velox downloads dir: {e}"))?;
    }
    ensure_no_reparse_in_path_chain(&target)
        .map_err(|e| format!("unsafe Velox downloads path: {e}"))?;

    if let Some(sub) = subdir {
        validate_single_name(sub).map_err(|e| format!("invalid subdir name: {e}"))?;
        target = target.join(sub);
        if target.exists() {
            if path_is_symlink_or_reparse(&target) || !target.is_dir() {
                return Err("refusing symlink/reparse Velox subdirectory".to_owned());
            }
        } else {
            std::fs::create_dir_all(&target)
                .map_err(|e| format!("failed to create Velox subdir: {e}"))?;
        }
        ensure_no_reparse_in_path_chain(&target)
            .map_err(|e| format!("unsafe Velox subdir path: {e}"))?;
    }
    Ok(target)
}

/// Resolves `<UserDownloads>\Velox` (or `<UserDownloads>\Velox\<subdir>`) with strict
/// anti-reparse verification across every path component under console user impersonation.
#[allow(dead_code)]
pub(crate) fn resolve_velox_downloads_dir(subdir: Option<&str>) -> Result<PathBuf, String> {
    let profile_dir = resolve_safe_active_user_profile_dir()?;
    let _imp = service::impersonate_active_console_user()
        .map_err(|e| format!("impersonation failed: {e}"))?;
    resolve_velox_downloads_dir_in_scope(&profile_dir, subdir)
}

/// Opens a new temporary file inside `<UserDownloads>\Velox[\<subdir>]` while keeping
/// [`service::impersonate_active_console_user`] alive for the entire directory check + open +
/// handle verification sequence (anti-LPE + anti-TOCTOU via `FILE_FLAG_OPEN_REPARSE_POINT`).
pub(crate) fn open_user_downloads_temp_file_safe(
    subdir: Option<&str>,
    tmp_name: &str,
) -> Result<(PathBuf, PathBuf, std::fs::File), String> {
    validate_single_name(tmp_name).map_err(|e| format!("invalid temp filename: {e}"))?;
    let profile_dir = resolve_safe_active_user_profile_dir()?;
    let _imp = service::impersonate_active_console_user()
        .map_err(|e| format!("impersonation failed: {e}"))?;
    let dest_dir = resolve_velox_downloads_dir_in_scope(&profile_dir, subdir)?;
    ensure_no_reparse_in_path_chain(&dest_dir)
        .map_err(|e| format!("unsafe downloads directory before open: {e}"))?;

    let part_path = dest_dir.join(tmp_name);
    if path_is_symlink_or_reparse(&part_path) {
        return Err("refusing symlink/reparse temp path".to_owned());
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts
        .open(&part_path)
        .map_err(|e| format!("create temp file failed: {e}"))?;
    if let Err(err) = verify_opened_regular_file_handle(&file) {
        drop(file);
        if ensure_no_reparse_in_path_chain(&dest_dir).is_ok() {
            remove_regular_file_safe(&part_path);
        }
        return Err(err);
    }
    Ok((dest_dir, part_path, file))
}

/// Atomically commits `part_path` inside `<UserDownloads>\Velox[\<subdir>]` to a unique final
/// filename while holding [`service::impersonate_active_console_user`] across re-verification
/// (`ensure_no_reparse_in_path_chain` + `!path_is_symlink_or_reparse(&part_path)`), unique path
/// selection, and `std::fs::rename`.
pub(crate) fn commit_user_downloads_temp_file_safe(
    subdir: Option<&str>,
    part_path: &Path,
    clean_file_name: &str,
) -> Result<PathBuf, String> {
    validate_single_name(clean_file_name).map_err(|e| format!("invalid filename: {e}"))?;
    let _imp = service::impersonate_active_console_user()
        .map_err(|e| format!("impersonation failed: {e}"))?;

    let Some(dest_dir) = part_path.parent() else {
        return Err("invalid temp file parent directory".to_owned());
    };
    if let Some(sub) = subdir {
        validate_single_name(sub).map_err(|e| format!("invalid subdir name: {e}"))?;
        if dest_dir.file_name().and_then(|n| n.to_str()) != Some(sub) {
            return Err("temp file directory mismatch".to_owned());
        }
    }

    // Re-verify the full directory chain BEFORE touching `part_path` or `final_path`; if a
    // junction/reparse point was swapped in, fail closed immediately without deleting through it.
    ensure_no_reparse_in_path_chain(dest_dir)
        .map_err(|e| format!("unsafe downloads directory before commit: {e}"))?;
    let part_meta = std::fs::symlink_metadata(part_path);
    if path_is_symlink_or_reparse(part_path)
        || !part_meta.is_ok_and(|m| m.file_type().is_file())
    {
        return Err("refusing symlink/reparse or non-regular temp file on commit".to_owned());
    }

    let final_path = match choose_unique_destination_path(dest_dir, clean_file_name) {
        Ok(p) => p,
        Err(err) => {
            remove_regular_file_safe(part_path);
            return Err(err);
        }
    };
    if path_is_symlink_or_reparse(&final_path) {
        remove_regular_file_safe(part_path);
        return Err("refusing symlink/reparse destination path".to_owned());
    }
    if let Err(err) = std::fs::rename(part_path, &final_path) {
        remove_regular_file_safe(part_path);
        return Err(format!("finalize file rename failed: {err}"));
    }
    Ok(final_path)
}

/// Chooses a non-clobbering path inside `dir` for a validated single filename (`file (1).ext`).
pub(crate) fn choose_unique_destination_path(
    dir: &Path,
    clean_name: &str,
) -> Result<PathBuf, String> {
    validate_single_name(clean_name).map_err(|e| format!("invalid filename: {e}"))?;
    let direct = dir.join(clean_name);
    if std::fs::symlink_metadata(&direct).is_err() {
        return Ok(direct);
    }
    let path_obj = Path::new(clean_name);
    let stem = path_obj
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let ext = path_obj.extension().and_then(|e| e.to_str());
    for n in 1u32..=999 {
        let candidate_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({n}).{e}"),
            _ => format!("{stem} ({n})"),
        };
        if validate_single_name(&candidate_name).is_err() {
            continue;
        }
        let candidate = dir.join(&candidate_name);
        if std::fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err("too many colliding filenames in destination directory".to_owned())
}

#[cfg(windows)]
fn capture_primary_screen_jpeg_wic(max_width: u32, quality: u8) -> Option<Vec<u8>> {
    use windows::core::{Interface, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{BOOL, HGLOBAL, HWND};
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
        SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
        SRCCOPY,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
        GUID_WICPixelFormat32bppBGRA, IWICBitmapFrameEncode, IWICBitmapSource,
        IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache,
        WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        CreateStreamOnHGlobal, GetHGlobalFromStream, IPropertyBag2, PROPBAG2,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, STREAM_SEEK_END,
    };
    use windows::core::VARIANT;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    struct ComStaGuard(bool);
    impl ComStaGuard {
        fn init() -> Self {
            // SAFETY: Matches `CoUninitialize` on drop strictly when `CoInitializeEx` succeeds.
            let ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            Self(ok)
        }
    }
    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Paired with successful `CoInitializeEx` on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct ScreenDcGuard(HDC);
    impl Drop for ScreenDcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: Releases screen DC acquired via `GetDC(HWND(0))`.
                unsafe {
                    let _ = ReleaseDC(HWND::default(), self.0);
                }
            }
        }
    }

    struct MemDcGuard(HDC);
    impl Drop for MemDcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: Deletes memory DC created via `CreateCompatibleDC`.
                unsafe {
                    let _ = DeleteDC(self.0);
                }
            }
        }
    }

    struct SelectedDibGuard {
        mem_dc: HDC,
        prev: HGDIOBJ,
        bmp: HBITMAP,
    }
    impl Drop for SelectedDibGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.mem_dc.is_invalid() && !self.prev.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.prev);
                }
                if !self.bmp.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.bmp.0));
                }
            }
        }
    }

    struct GlobalLockGuard {
        hglobal: HGLOBAL,
        ptr: *const core::ffi::c_void,
    }
    impl GlobalLockGuard {
        fn lock(hglobal: HGLOBAL) -> Option<Self> {
            let ptr = unsafe { GlobalLock(hglobal) };
            if ptr.is_null() {
                None
            } else {
                Some(Self { hglobal, ptr })
            }
        }
    }
    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = GlobalUnlock(self.hglobal);
            }
        }
    }

    let src_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let src_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    if src_w <= 0 || src_h <= 0 || src_w > 7680 || src_h > 4320 {
        return None;
    }
    let src_w_u32 = src_w as u32;
    let src_h_u32 = src_h as u32;
    let stride = src_w_u32.checked_mul(4)?;
    let byte_len = (stride as usize).checked_mul(src_h_u32 as usize)?;

    let screen_dc = ScreenDcGuard(unsafe { GetDC(HWND::default()) });
    if screen_dc.0.is_invalid() {
        return None;
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_invalid() {
        return None;
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: src_w,
            biHeight: -src_h, // Top-down 32bpp BGRA
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let bmp = unsafe {
        CreateDIBSection(
            mem_dc.0,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        )
    }
    .ok()?;
    if bmp.is_invalid() || bits_ptr.is_null() {
        if !bmp.is_invalid() {
            // SAFETY: Release valid `HBITMAP` if `CreateDIBSection` returned null pixel bits.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(bmp.0));
            }
        }
        return None;
    }
    let prev = unsafe { SelectObject(mem_dc.0, HGDIOBJ(bmp.0)) };
    let dib_guard = SelectedDibGuard {
        mem_dc: mem_dc.0,
        prev,
        bmp,
    };

    unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            src_w,
            src_h,
            screen_dc.0,
            0,
            0,
            SRCCOPY,
        )
    }
    .ok()?;

    // SAFETY: `bits_ptr` points to a `src_w * src_h * 4` byte DIB owned by `dib_guard`.
    let bgra_pixels = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) }.to_vec();
    drop(dib_guard);
    drop(mem_dc);
    drop(screen_dc);

    let _com = ComStaGuard::init();
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let wic_bmp = unsafe {
        factory.CreateBitmapFromMemory(
            src_w_u32,
            src_h_u32,
            &GUID_WICPixelFormat32bppBGRA,
            stride,
            &bgra_pixels,
        )
    }
    .ok()?;

    let clamped_max_w = max_width.clamp(160, 1920);
    let (dst_w, dst_h) = if src_w_u32 > clamped_max_w {
        let scaled_h = (((src_h_u32 as u64) * (clamped_max_w as u64)) / (src_w_u32 as u64))
            .max(1) as u32;
        (clamped_max_w, scaled_h)
    } else {
        (src_w_u32, src_h_u32)
    };

    let mut source: IWICBitmapSource = wic_bmp.cast().ok()?;
    if dst_w != src_w_u32 || dst_h != src_h_u32 {
        let scaler = unsafe { factory.CreateBitmapScaler() }.ok()?;
        unsafe {
            scaler.Initialize(&source, dst_w, dst_h, WICBitmapInterpolationModeFant)
        }
        .ok()?;
        source = scaler.cast().ok()?;
    }

    let converter = unsafe { factory.CreateFormatConverter() }.ok()?;
    unsafe {
        converter.Initialize(
            &source,
            &GUID_WICPixelFormat24bppBGR,
            WICBitmapDitherTypeNone,
            None::<&IWICPalette>,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
    }
    .ok()?;
    let conv_source: IWICBitmapSource = converter.cast().ok()?;

    let out_stream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), BOOL(1)) }.ok()?;
    let encoder =
        unsafe { factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null()) }.ok()?;
    unsafe { encoder.Initialize(&out_stream, WICBitmapEncoderNoCache) }.ok()?;

    let mut frame_encode: Option<IWICBitmapFrameEncode> = None;
    let mut prop_bag: Option<IPropertyBag2> = None;
    unsafe { encoder.CreateNewFrame(&mut frame_encode, &mut prop_bag) }.ok()?;
    let frame_encode = frame_encode?;

    if let Some(ref bag) = prop_bag {
        let mut name_utf16: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
        let prop = PROPBAG2 {
            pstrName: PWSTR::from_raw(name_utf16.as_mut_ptr()),
            ..Default::default()
        };
        let q_f32 = (quality.clamp(20, 95) as f32) / 100.0;
        let val = VARIANT::from(q_f32);
        let _ = unsafe { bag.Write(1, &prop, &val) };
        let _ = PCWSTR::from_raw(name_utf16.as_ptr());
    }

    unsafe { frame_encode.Initialize(prop_bag.as_ref()) }.ok()?;
    unsafe { frame_encode.SetSize(dst_w, dst_h) }.ok()?;
    let mut pixel_fmt = GUID_WICPixelFormat24bppBGR;
    unsafe { frame_encode.SetPixelFormat(&mut pixel_fmt) }.ok()?;
    unsafe { frame_encode.WriteSource(&conv_source, std::ptr::null()) }.ok()?;
    unsafe { frame_encode.Commit() }.ok()?;
    unsafe { encoder.Commit() }.ok()?;

    let mut end_pos = 0u64;
    unsafe { out_stream.Seek(0, STREAM_SEEK_END, Some(&mut end_pos)) }.ok()?;
    let exact_len = usize::try_from(end_pos).ok()?;
    if exact_len == 0 || exact_len > 8 * 1024 * 1024 {
        return None;
    }

    let hglobal = unsafe { GetHGlobalFromStream(&out_stream) }.ok()?;
    let alloc_size = unsafe { GlobalSize(hglobal) };
    let copy_len = exact_len.min(alloc_size);
    let locked = GlobalLockGuard::lock(hglobal)?;
    // SAFETY: `locked.ptr` is valid for `copy_len <= alloc_size` bytes while locked.
    let jpeg_bytes =
        unsafe { std::slice::from_raw_parts(locked.ptr.cast::<u8>(), copy_len) }.to_vec();
    drop(locked);
    drop(out_stream);
    Some(jpeg_bytes)
}

#[cfg(not(windows))]
fn capture_primary_screen_jpeg_wic(_max_width: u32, _quality: u8) -> Option<Vec<u8>> {
    None
}

/// Native Windows implementation of [`WebPortalHostBridge`] powering Velox Web zero-install access.
///
/// Strictly event-driven (0% CPU idle): screen JPEG capture executes only when an authenticated
/// browser requests a live frame; all power/clipboard/file operations enforce anti-reparse and
/// rate-limit invariants.
pub(crate) struct WindowsWebPortalBridge {
    config_dir: PathBuf,
    device_name: Arc<RwLock<String>>,
    last_power_action: Mutex<Option<Instant>>,
}

impl WindowsWebPortalBridge {
    pub(crate) fn new(config_dir: PathBuf, device_name: Arc<RwLock<String>>) -> Self {
        Self {
            config_dir,
            device_name,
            last_power_action: Mutex::new(None),
        }
    }

    fn primary_display_rect() -> Option<DisplayRect> {
        display_rect_for_index(0)
    }
}

impl WebPortalHostBridge for WindowsWebPortalBridge {
    fn host_name(&self) -> String {
        self.device_name
            .read()
            .ok()
            .map(|s| s.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Velox PC".to_owned())
    }

    fn capture_screen_jpeg(&self, max_width: u32, quality: u8) -> Option<Vec<u8>> {
        capture_primary_screen_jpeg_wic(max_width, quality)
    }

    fn inject_mouse_move_norm(&self, x_norm: f32, y_norm: f32) {
        if !x_norm.is_finite() || !y_norm.is_finite() {
            return;
        }
        let xn = (x_norm.clamp(0.0, 1.0) * 65_535.0).round() as u16;
        let yn = (y_norm.clamp(0.0, 1.0) * 65_535.0).round() as u16;
        inject_input_on_display(
            &InputEvent::MouseMoveAbs {
                x_norm: xn,
                y_norm: yn,
            },
            Self::primary_display_rect(),
        );
    }

    fn inject_mouse_delta(&self, dx: i32, dy: i32) {
        let clamped_dx = dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let clamped_dy = dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        inject_input_on_display(
            &InputEvent::MouseMoveRel {
                dx: clamped_dx,
                dy: clamped_dy,
            },
            Self::primary_display_rect(),
        );
    }

    fn inject_mouse_button(&self, button: u8, down: bool) {
        let mb = match button {
            0 => MouseButton::Left,
            1 => MouseButton::Right,
            2 => MouseButton::Middle,
            3 => MouseButton::Back,
            4 => MouseButton::Forward,
            _ => return,
        };
        inject_input_on_display(
            &InputEvent::MouseButton {
                button: mb,
                pressed: down,
            },
            Self::primary_display_rect(),
        );
    }

    fn inject_mouse_scroll(&self, delta_y: i32) {
        let dy = delta_y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        inject_input_on_display(
            &InputEvent::MouseScroll { dx: 0, dy },
            Self::primary_display_rect(),
        );
    }

    fn inject_text(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        inject_input_on_display(
            &InputEvent::TextInput {
                text: text.to_owned(),
            },
            Self::primary_display_rect(),
        );
    }

    fn inject_media_action(&self, action: &str) {
        match action.trim().to_ascii_lowercase().as_str() {
            "play_pause" | "play" | "pause" => {
                let _ = inject_remote_media_action(RemoteMediaAction::PlayPause);
            }
            "next" | "next_track" => {
                let _ = inject_remote_media_action(RemoteMediaAction::NextTrack);
            }
            "prev" | "previous" | "prev_track" => {
                let _ = inject_remote_media_action(RemoteMediaAction::PrevTrack);
            }
            "vol_up" | "volume_up" => {
                let _ = inject_remote_media_action(RemoteMediaAction::VolumeUp);
            }
            "vol_down" | "volume_down" => {
                let _ = inject_remote_media_action(RemoteMediaAction::VolumeDown);
            }
            "mute" | "volume_mute" => {
                let currently_muted = crate::media_control::read_host_volume_state()
                    .is_some_and(|v| v.muted);
                let _ = crate::media_control::apply_host_volume_state(None, Some(!currently_muted));
            }
            _ => {}
        }
    }

    fn set_volume_pct(&self, pct: u8) {
        let _ = crate::media_control::apply_host_volume_state(Some(pct.min(100)), Some(false));
    }

    fn trigger_power_action(&self, action: &str) {
        let mapped = match action.trim().to_ascii_lowercase().as_str() {
            "lock" => RemotePowerAction::Lock,
            "sleep" => RemotePowerAction::Sleep,
            _ => return,
        };
        let now = Instant::now();
        if let Ok(mut guard) = self.last_power_action.lock() {
            if guard.is_some_and(|prev| now.saturating_duration_since(prev) < Duration::from_secs(2))
            {
                append_power_action_audit_log(
                    &self.config_dir,
                    None,
                    false,
                    "Velox Web",
                    mapped,
                    "rate_limited",
                );
                return;
            }
            *guard = Some(now);
        }
        match execute_remote_power_action(mapped) {
            Ok(outcome) => {
                append_power_action_audit_log(
                    &self.config_dir,
                    None,
                    false,
                    "Velox Web",
                    mapped,
                    outcome,
                );
            }
            Err(err) => {
                append_power_action_audit_log(
                    &self.config_dir,
                    None,
                    false,
                    "Velox Web",
                    mapped,
                    &err,
                );
            }
        }
    }

    fn read_clipboard_text(&self) -> Option<String> {
        crate::clipboard::read_local_clipboard_text_safe()
    }

    fn write_clipboard_text(&self, text: &str) -> Result<(), String> {
        if crate::clipboard::write_local_clipboard_text_safe(text) {
            Ok(())
        } else {
            Err("failed to write clipboard text".to_owned())
        }
    }

    fn list_drop_messages(&self) -> Vec<DropEntry> {
        let path = self.config_dir.join(DROP_STORE_FILENAME);
        DropStore::load_from_path(&path)
            .entries_newest_first()
            .to_vec()
    }

    fn send_drop_text(&self, sender_label: &str, text: &str) -> Result<DropEntry, String> {
        let clean_text = sanitize_aether_multiline(text, MAX_AETHER_DROP_TEXT_BYTES);
        if clean_text.trim().is_empty() {
            return Err("empty drop message".to_owned());
        }
        let clean_sender = sanitize_aether_single_line(
            if sender_label.trim().is_empty() {
                "Velox Web"
            } else {
                sender_label
            },
            64,
        );
        let ts_ms = current_unix_ms_u64();
        let ts_secs = ts_ms / 1000;
        let msg_id = format!("web-drop-{ts_ms}-{}", UPLOAD_TMP_SEQ.fetch_add(1, Ordering::Relaxed));
        let kind = if clean_text.trim().starts_with("http://")
            || clean_text.trim().starts_with("https://")
        {
            AetherDropKind::Link
        } else {
            AetherDropKind::Text
        };
        let entry = DropEntry {
            message_id: msg_id.clone(),
            sender_device: clean_sender.clone(),
            target_device: None,
            kind,
            text: clean_text.clone(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: ts_secs,
            from_self: false,
        };
        let store_path = self.config_dir.join(DROP_STORE_FILENAME);
        let mut store = DropStore::load_from_path(&store_path);
        store.add_entry(entry.clone());
        let _ = service::write_drop_history_protected(&self.config_dir, &store);

        let drop_msg = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: msg_id,
            sender_device: clean_sender,
            target_device: None,
            kind,
            text: clean_text,
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: ts_secs,
        };
        if drop_msg.validate().is_ok() {
            let _ = service::write_drop_push_request(&self.config_dir, &drop_msg);
        }
        Ok(entry)
    }

    fn save_uploaded_file(&self, file_name: &str, bytes: &[u8]) -> Result<String, String> {
        if bytes.is_empty() || bytes.len() > MAX_WEB_PORTAL_UPLOAD_BYTES {
            return Err("upload size out of bounds".to_owned());
        }
        validate_single_name(file_name).map_err(|e| format!("invalid filename: {e}"))?;
        let seq = UPLOAD_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".velox-web-up.{}.{seq}.tmp", std::process::id());
        let (_dest_dir, tmp_path, mut f) = open_user_downloads_temp_file_safe(None, &tmp_name)?;
        {
            use std::io::Write as _;
            if let Err(err) = f.write_all(bytes) {
                drop(f);
                remove_user_downloads_temp_file_safe(&tmp_path);
                return Err(format!("write temp upload failed: {err}"));
            }
            let _ = f.sync_all();
        }
        drop(f);
        let final_path = commit_user_downloads_temp_file_safe(None, &tmp_path, file_name)?;
        let saved_name = final_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(file_name);
        let clean_file_name = sanitize_aether_single_line(saved_name, 160);
        if !clean_file_name.is_empty() {
            let ts_ms = current_unix_ms_u64();
            let ts_secs = ts_ms / 1000;
            let msg_id = format!(
                "web-file-{ts_ms}-{}",
                UPLOAD_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
            );
            let file_size = Some(bytes.len() as u64);
            let entry = DropEntry {
                message_id: msg_id.clone(),
                sender_device: "Velox Web".to_owned(),
                target_device: None,
                kind: AetherDropKind::FileNotice,
                text: String::new(),
                file_name: Some(clean_file_name.clone()),
                file_size,
                sha256_hex: None,
                timestamp_unix: ts_secs,
                from_self: false,
            };
            let store_path = self.config_dir.join(DROP_STORE_FILENAME);
            let mut store = DropStore::load_from_path(&store_path);
            store.add_entry(entry);
            let _ = service::write_drop_history_protected(&self.config_dir, &store);

            let drop_msg = AetherDropMessage {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                message_id: msg_id,
                sender_device: "Velox Web".to_owned(),
                target_device: None,
                kind: AetherDropKind::FileNotice,
                text: String::new(),
                file_name: Some(clean_file_name),
                file_size,
                sha256_hex: None,
                timestamp_unix: ts_secs,
            };
            if drop_msg.validate().is_ok() {
                let _ = service::write_drop_push_request(&self.config_dir, &drop_msg);
            }
        }
        Ok(final_path.to_string_lossy().into_owned())
    }

    fn read_status_summary(&self) -> WebPortalHostStatus {
        let vol = crate::media_control::read_host_volume_state();
        let np = crate::media_control::read_local_now_playing()
            .or_else(|| service::read_now_playing_ipc(&self.config_dir));
        let pwr = crate::telemetry::read_host_power_telemetry();
        WebPortalHostStatus {
            host_name: self.host_name(),
            volume_pct: vol.map(|v| v.level_percent.min(100)).unwrap_or(50),
            muted: vol.is_some_and(|v| v.muted),
            now_playing_title: np.as_ref().map(|p| p.title.clone()).filter(|s| !s.is_empty()),
            now_playing_artist: np.as_ref().map(|p| p.artist.clone()).filter(|s| !s.is_empty()),
            is_playing: np.is_some_and(|p| p.is_playing),
            battery_pct: pwr.battery_pct,
            charging: pwr.battery_pct.map(|_| pwr.charging),
        }
    }
}

struct PartialPhotoDownload {
    part_path: PathBuf,
    file_name: String,
    total_size: u64,
    received_offset: u64,
    file: std::fs::File,
    hasher: Sha256,
    started_at: Instant,
}

fn abort_partial_photo_download(dl: PartialPhotoDownload) {
    let part = dl.part_path;
    drop(dl.file);
    remove_user_downloads_temp_file_safe(&part);
}

/// Verifies EOF size and mandatory SHA-256 integrity for `PhotoFullChunk`.
/// Accepts `0 < received_offset <= total_size` when SHA-256 matches so Android 10–15 EXIF GPS
/// redaction (which can make the streamed body slightly smaller than `MediaStore.SIZE`) succeeds.
fn validate_photo_eof_integrity(
    total_size: u64,
    received_offset: u64,
    computed_sha256_hex: &str,
    expected_sha256_hex: Option<&str>,
) -> Result<(), &'static str> {
    if total_size == 0 || received_offset == 0 || received_offset > total_size {
        return Err("Dimensione foto ricevuta non valida");
    }
    let Some(exp) = expected_sha256_hex else {
        return Err("Verifica integrità SHA-256 foto mancante");
    };
    if exp.len() != 64 || !constant_time_hex_eq_ascii(computed_sha256_hex, exp) {
        return Err("Verifica integrità SHA-256 foto fallita");
    }
    Ok(())
}

fn constant_time_hex_eq_ascii(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (ba, bb) in a.bytes().zip(b.bytes()) {
        diff |= ba.to_ascii_lowercase() ^ bb.to_ascii_lowercase();
    }
    diff == 0
}

fn probe_outbound_ipv4(target: &str) -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect(target).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_unspecified() && !v4.is_loopback() => Some(v4),
        _ => None,
    }
}

fn is_tailscale_cgnat(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    a == 100 && (64..=127).contains(&b)
}

/// Discovers the local Tailscale overlay IPv4 (`100.64.0.0/10`) without transmitting packets.
pub(crate) fn discover_tailscale_ipv4() -> Option<String> {
    probe_outbound_ipv4("100.100.100.100:53")
        .filter(|&v4| is_tailscale_cgnat(v4))
        .map(|v4| v4.to_string())
}

fn is_excluded_vpn_adapter(friendly: &str, desc: &str) -> bool {
    const VPN_TOKENS: &[&str] = &[
        "tailscale",
        "wireguard",
        "wintun",
        "tap-",
        "openvpn",
        "nordlynx",
        "zerotier",
        "radmin",
        "hamachi",
    ];
    let friendly_lower = friendly.to_ascii_lowercase();
    let desc_lower = desc.to_ascii_lowercase();
    VPN_TOKENS
        .iter()
        .any(|tok| friendly_lower.contains(tok) || desc_lower.contains(tok))
}

fn is_excluded_virtual_or_vpn_adapter(friendly: &str, desc: &str) -> bool {
    if is_excluded_vpn_adapter(friendly, desc) {
        return true;
    }
    const VIRTUAL_TOKENS: &[&str] = &[
        "hyper-v",
        "vethernet",
        "wsl",
        "vmware",
        "virtualbox",
    ];
    let friendly_lower = friendly.to_ascii_lowercase();
    let desc_lower = desc.to_ascii_lowercase();
    VIRTUAL_TOKENS
        .iter()
        .any(|tok| friendly_lower.contains(tok) || desc_lower.contains(tok))
}

/// Active local physical Windows LAN IPv4 adapter descriptor, including real subnet prefix,
/// normalized unicast physical MAC address (`AA:BB:CC:DD:EE:FF`) when available, and whether the
/// adapter is wired Ethernet (`IF_TYPE_ETHERNET_CSMACD == 6`) vs wireless (`IF_TYPE_IEEE80211 == 71`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalLanInterface {
    pub ip: Ipv4Addr,
    pub prefix_len: u8,
    pub mac_address: Option<String>,
    pub is_ethernet: bool,
}

/// Enumerates active physical Windows LAN IPv4 adapters along with their real `OnLinkPrefixLength`
/// (`1..=30`, fallback `24`), normalized physical MAC address, and wired Ethernet vs Wi-Fi flag via
/// `iphlpapi.dll!GetAdaptersAddresses`, excluding loopback, tunnels, VPN/virtual NICs, link-local,
/// public WAN, and Tailscale CGNAT (`100.64.0.0/10`) addresses.
///
/// Deduplicated by IPv4 address and capped at 8 entries, with the primary outbound LAN interface
/// ordered first when present.
pub fn discover_local_lan_adapters() -> Vec<LocalLanInterface> {
    const MAX_LAN_IFACES: usize = 8;

    #[cfg(windows)]
    let mut ifaces: Vec<LocalLanInterface> = {
        const AF_INET: u32 = 2;
        const GAA_FLAG_SKIP_ANYCAST: u32 = 0x0002;
        const GAA_FLAG_SKIP_MULTICAST: u32 = 0x0004;
        const GAA_FLAG_SKIP_DNS_SERVER: u32 = 0x0008;
        const ERROR_SUCCESS: u32 = 0;
        const ERROR_BUFFER_OVERFLOW: u32 = 111;
        const IF_OPER_STATUS_UP: u32 = 1;
        const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
        const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
        const IF_TYPE_TUNNEL: u32 = 131;
        const MAX_ADAPTERS_WALK: usize = 256;
        const MAX_UNICAST_WALK: usize = 64;
        const MAX_BUF_BYTES: usize = 4 * 1024 * 1024;

        #[repr(C)]
        struct SockaddrIn {
            sin_family: u16,
            sin_port: u16,
            sin_addr: [u8; 4],
            sin_zero: [u8; 8],
        }

        #[repr(C)]
        struct SocketAddress {
            lp_sockaddr: *const SockaddrIn,
            i_sockaddr_length: i32,
        }

        #[repr(C)]
        struct IpAdapterUnicastAddressLh {
            length: u32,
            flags: u32,
            next: *const IpAdapterUnicastAddressLh,
            address: SocketAddress,
            prefix_origin: i32,
            suffix_origin: i32,
            dad_state: i32,
            valid_lifetime: u32,
            preferred_lifetime: u32,
            lease_lifetime: u32,
            on_link_prefix_length: u8,
        }

        #[repr(C)]
        struct IpAdapterAddressesLhPrefix {
            length: u32,
            if_index: u32,
            next: *const IpAdapterAddressesLhPrefix,
            adapter_name: *const u8,
            first_unicast_address: *const IpAdapterUnicastAddressLh,
            first_anycast_address: *const core::ffi::c_void,
            first_multicast_address: *const core::ffi::c_void,
            first_dns_server_address: *const core::ffi::c_void,
            dns_suffix: *const u16,
            description: *const u16,
            friendly_name: *const u16,
            physical_address: [u8; 8],
            physical_address_length: u32,
            flags: u32,
            mtu: u32,
            if_type: u32,
            oper_status: u32,
        }

        #[link(name = "iphlpapi")]
        extern "system" {
            fn GetAdaptersAddresses(
                family: u32,
                flags: u32,
                reserved: *mut core::ffi::c_void,
                adapter_addresses: *mut core::ffi::c_void,
                size_pointer: *mut u32,
            ) -> u32;
        }

        unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
            if ptr.is_null() {
                return String::new();
            }
            let mut len = 0usize;
            while len < 512 && *ptr.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
        }

        let mut out: Vec<LocalLanInterface> = Vec::new();
        let mut vm_fallback: Vec<LocalLanInterface> = Vec::new();
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut buf_bytes: u32 = 16_384;
        let mut buf: Vec<u64> = vec![0u64; (buf_bytes as usize).div_ceil(8)];
        let mut status = ERROR_BUFFER_OVERFLOW;

        for _ in 0..4 {
            let mut size_param = buf_bytes;
            // SAFETY: `buf` is 8-byte aligned with at least `size_param` writable bytes.
            status = unsafe {
                GetAdaptersAddresses(
                    AF_INET,
                    flags,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut size_param,
                )
            };
            if status == ERROR_SUCCESS {
                break;
            }
            if status != ERROR_BUFFER_OVERFLOW
                || size_param == 0
                || (size_param as usize) > MAX_BUF_BYTES
            {
                break;
            }
            buf_bytes = size_param.saturating_add(1024);
            buf.resize((buf_bytes as usize).div_ceil(8), 0u64);
        }

        if status == ERROR_SUCCESS && !buf.is_empty() {
            let min_adapter_len = std::mem::size_of::<IpAdapterAddressesLhPrefix>();
            let min_unicast_prefix_len =
                std::mem::offset_of!(IpAdapterUnicastAddressLh, on_link_prefix_length) + 1;
            let mut cur = buf.as_ptr().cast::<IpAdapterAddressesLhPrefix>();
            let mut adapters_walked = 0usize;

            while !cur.is_null() && adapters_walked < MAX_ADAPTERS_WALK && out.len() < MAX_LAN_IFACES
            {
                adapters_walked += 1;
                // SAFETY: `cur` points within the OS-populated `IP_ADAPTER_ADDRESSES_LH` buffer.
                let adapter = unsafe { &*cur };
                if (adapter.length as usize) < min_adapter_len {
                    break;
                }
                let next_adapter = adapter.next;

                let is_up = adapter.oper_status == IF_OPER_STATUS_UP;
                let is_excluded_type = adapter.if_type == IF_TYPE_SOFTWARE_LOOPBACK
                    || adapter.if_type == IF_TYPE_TUNNEL;
                if is_up && !is_excluded_type {
                    // SAFETY: Windows initializes `friendly_name` and `description` as NUL-terminated UTF-16 or NULL.
                    let friendly = unsafe { wide_ptr_to_string(adapter.friendly_name) };
                    let desc = unsafe { wide_ptr_to_string(adapter.description) };
                    let is_physical_lan = !is_excluded_virtual_or_vpn_adapter(&friendly, &desc);
                    let is_non_vpn_vm_nic =
                        !is_physical_lan && !is_excluded_vpn_adapter(&friendly, &desc);
                    if is_physical_lan || is_non_vpn_vm_nic {
                        let is_ethernet = adapter.if_type == IF_TYPE_ETHERNET_CSMACD;
                        let mac_address = if adapter.physical_address_length == 6 {
                            let pa = adapter.physical_address;
                            let raw_mac = format!(
                                "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                                pa[0], pa[1], pa[2], pa[3], pa[4], pa[5]
                            );
                            velox_core::wol::normalize_mac_address(&raw_mac)
                        } else {
                            None
                        };
                        let (target_list, cap) = if is_physical_lan {
                            (&mut out, MAX_LAN_IFACES)
                        } else {
                            (&mut vm_fallback, 32)
                        };
                        let mut ucur = adapter.first_unicast_address;
                        let mut unicast_walked = 0usize;
                        while !ucur.is_null()
                            && unicast_walked < MAX_UNICAST_WALK
                            && target_list.len() < cap
                        {
                            unicast_walked += 1;
                            // SAFETY: `ucur` points to a valid `IP_ADAPTER_UNICAST_ADDRESS` node.
                            let uni = unsafe { &*ucur };
                            let next_uni = uni.next;
                            if !uni.address.lp_sockaddr.is_null()
                                && uni.address.i_sockaddr_length
                                    >= std::mem::size_of::<SockaddrIn>() as i32
                            {
                                // SAFETY: `lp_sockaddr` has at least `size_of::<SockaddrIn>()` readable bytes.
                                let sin = unsafe { &*uni.address.lp_sockaddr };
                                if u32::from(sin.sin_family) == AF_INET {
                                    let ip = Ipv4Addr::from(sin.sin_addr);
                                    if ip.is_private()
                                        && !ip.is_loopback()
                                        && !ip.is_link_local()
                                        && !is_tailscale_cgnat(ip)
                                        && !target_list.iter().any(|existing| existing.ip == ip)
                                    {
                                        let prefix_len = if (uni.length as usize)
                                            >= min_unicast_prefix_len
                                            && (1..=30).contains(&uni.on_link_prefix_length)
                                        {
                                            uni.on_link_prefix_length
                                        } else {
                                            24
                                        };
                                        target_list.push(LocalLanInterface {
                                            ip,
                                            prefix_len,
                                            mac_address: mac_address.clone(),
                                            is_ethernet,
                                        });
                                    }
                                }
                            }
                            ucur = next_uni;
                        }
                    }
                }
                cur = next_adapter;
            }
        }
        // Inside Windows VMs (Hyper-V/Azure, VMware, VirtualBox guests) where no physical NIC
        // exists, allow the active default-route guest NIC so LAN discovery still works without
        // ever promoting VPN tunnels or host-only virtual switches on bare-metal PCs.
        if out.is_empty() && !vm_fallback.is_empty() {
            if let Some(primary_v4) = probe_outbound_ipv4("192.0.2.1:80")
                .or_else(|| probe_outbound_ipv4("8.8.8.8:80"))
            {
                if let Some(entry) = vm_fallback.into_iter().find(|e| e.ip == primary_v4) {
                    out.push(entry);
                }
            }
        }
        out
    };

    #[cfg(not(windows))]
    let mut ifaces: Vec<LocalLanInterface> = Vec::new();

    // Keep the primary default-route outbound LAN interface at index 0 when enumerated.
    if ifaces.len() > 1 {
        for probe_target in ["192.0.2.1:80", "8.8.8.8:80"] {
            if let Some(primary_v4) = probe_outbound_ipv4(probe_target) {
                if let Some(pos) = ifaces.iter().position(|e| e.ip == primary_v4) {
                    if pos > 0 {
                        let entry = ifaces.remove(pos);
                        ifaces.insert(0, entry);
                    }
                    break;
                }
            }
        }
    }

    ifaces.truncate(MAX_LAN_IFACES);
    ifaces
}

/// Enumerates active physical Windows LAN IPv4 interfaces along with their real `OnLinkPrefixLength`
/// (`1..=30`, fallback `24`).
pub fn discover_local_lan_ifaces() -> Vec<(Ipv4Addr, u8)> {
    discover_local_lan_adapters()
        .into_iter()
        .map(|a| (a.ip, a.prefix_len))
        .collect()
}

/// Builds per-NIC [`velox_core::WolLanInterface`] targets (`local_ip`, real `subnet_broadcast`)
/// from active physical Windows LAN adapters for multi-NIC Wake-on-LAN transmission.
pub fn discover_local_wol_interfaces() -> Vec<velox_core::WolLanInterface> {
    discover_local_lan_adapters()
        .into_iter()
        .filter_map(|a| {
            velox_core::compute_ipv4_subnet_broadcast(a.ip, a.prefix_len).map(|subnet_broadcast| {
                velox_core::WolLanInterface {
                    local_ip: a.ip,
                    subnet_broadcast,
                }
            })
        })
        .collect()
}

/// Discovers local outbound LAN IPv4 address(es) without transmitting any packets.
///
/// Prefers real active LAN adapters enumerated via [`discover_local_lan_ifaces`], falling back to
/// outbound UDP route probes only when adapter enumeration returns empty.
pub(crate) fn discover_local_lan_ips() -> Vec<String> {
    let mut ips: Vec<String> = discover_local_lan_ifaces()
        .into_iter()
        .map(|(ip, _)| ip.to_string())
        .collect();
    if !ips.is_empty() {
        return ips;
    }
    for probe_target in ["192.0.2.1:80", "8.8.8.8:80", "10.255.255.255:1"] {
        if let Some(v4) = probe_outbound_ipv4(probe_target) {
            if is_tailscale_cgnat(v4) {
                continue;
            }
            let s = v4.to_string();
            if !ips.contains(&s) {
                ips.push(s);
            }
        }
    }
    if ips.is_empty() {
        ips.push(Ipv4Addr::LOCALHOST.to_string());
    }
    ips
}

const fn codec_to_u8(codec: CodecId) -> u8 {
    match codec {
        CodecId::H264 => 1,
        CodecId::Hevc => 2,
        CodecId::Av1 => 4,
        CodecId::Opus => 1,
    }
}

const fn codec_from_u8(val: u8) -> CodecId {
    match val {
        2 => CodecId::Hevc,
        4 => CodecId::Av1,
        _ => CodecId::H264,
    }
}

const fn chroma_to_u8(mode: ChromaMode) -> u8 {
    match mode {
        ChromaMode::Standard420 => 0,
        ChromaMode::Sharp444 => 1,
    }
}

const fn chroma_from_u8(val: u8) -> ChromaMode {
    match val {
        1 => ChromaMode::Sharp444,
        _ => ChromaMode::Standard420,
    }
}

const RELAY_E2E_LOCATION: &str = "Relay E2E (WAN)";
const RELAY_E2E_CLIENT_IP: &str = "Relay E2E";

/// Returns `true` iff at least one currently connected client holds `AccessLevel::FullControl`.
fn has_full_control_client(clients: &[ConnectedClientInfo]) -> bool {
    clients
        .iter()
        .any(|c| c.access_level == AccessLevel::FullControl)
}

fn client_name_matches_target(client_name: &str, target_name: &str) -> bool {
    let a = client_name.trim();
    let b = target_name.trim();
    !a.is_empty() && !b.is_empty() && a.eq_ignore_ascii_case(b)
}

/// Selects only the connected `client_id`s matching a targeted disconnect request so
/// disconnecting one card in a multi-client session leaves all other connected clients untouched.
fn select_matching_client_ids(
    clients: &[ConnectedClientInfo],
    req: &service::IpcKickClientRequest,
) -> Vec<u64> {
    if let Some(cid) = req.target_client_id.filter(|&id| id > 0) {
        if clients.iter().any(|c| c.client_id == cid) {
            return vec![cid];
        }
    }
    let Some(target_name) = req
        .target_client_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };
    clients
        .iter()
        .filter(|c| client_name_matches_target(&c.client_name, target_name))
        .map(|c| c.client_id)
        .collect()
}

async fn kick_matching_connected_clients(
    server: &QuicHostServer,
    req: &service::IpcKickClientRequest,
) -> usize {
    let clients = server.connected_clients_info().await;
    let target_ids = select_matching_client_ids(&clients, req);
    let mut kicked = 0usize;
    for cid in target_ids {
        if server.kick_client(cid).await {
            kicked += 1;
        }
    }
    kicked
}

const fn make_companion_v3(payload: AetherCompanionPayload) -> AetherCompanionPacket {
    AetherCompanionPacket {
        schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
        payload,
    }
}

fn constant_time_eq_16(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= std::hint::black_box(a[i] ^ b[i]);
    }
    std::hint::black_box(diff) == 0
}

fn generate_csprng_16() -> Result<[u8; 16], String> {
    let mut out = [0u8; 16];
    #[cfg(windows)]
    {
        use windows::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        // SAFETY: `out` is a valid 16-byte mutable stack buffer; system-preferred CSPRNG requires no handle.
        let status = unsafe {
            BCryptGenRandom(
                BCRYPT_ALG_HANDLE::default(),
                &mut out,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status.is_err() {
            return Err(format!("BCryptGenRandom failed: {status:?}"));
        }
        Ok(out)
    }
    #[cfg(not(windows))]
    {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0u128, |d| d.as_nanos());
        let mut hasher = Sha256::new();
        hasher.update(nanos.to_le_bytes());
        hasher.update(std::process::id().to_le_bytes());
        let digest = hasher.finalize();
        out.copy_from_slice(&digest[..16]);
        Ok(out)
    }
}

/// Resolves the active user's `Velox Drive` directory via [`file_sync_host::resolve_velox_drive_dir`]
/// under active console user impersonation with full anti-reparse verification and returns
/// `(drive_root, scanned_manifest)`.
fn resolve_and_scan_user_velox_drive() -> Result<(PathBuf, Vec<AetherDriveEntry>), String> {
    let drive_dir = file_sync_host::resolve_velox_drive_dir()
        .ok_or_else(|| "Velox Drive directory unavailable".to_owned())?;
    let _imp = service::impersonate_active_console_user()
        .map_err(|e| format!("VeloxDrive user impersonation failed: {e}"))?;
    if let Some(parent) = drive_dir.parent() {
        ensure_no_reparse_in_path_chain(parent)
            .map_err(|e| format!("unsafe Velox Drive parent directory: {e}"))?;
    }
    let entries = velox_core::velox_drive::scan_drive_directory(&drive_dir)?;
    ensure_no_reparse_in_path_chain(&drive_dir)
        .map_err(|e| format!("unsafe Velox Drive directory: {e}"))?;
    Ok((drive_dir, entries))
}

/// Validates and streams a single requested `VeloxDrive` file (`rel_path`) to `client_id`
/// over `open_file_transfer_stream_to(client_id)` under active-user impersonation, preserving
/// full nested subfolder `rel_path` inside a collision-free `VeloxDriveSync-{tid}` bundle.
async fn push_velox_drive_file_to_client(
    server: Arc<QuicHostServer>,
    client_id: u64,
    rel_path: String,
    shutdown: Arc<AtomicBool>,
) -> Result<(), String> {
    let clean_rel = velox_core::velox_drive::validate_drive_rel_path(&rel_path)?;
    let tid = generate_transfer_id();
    let clean_for_scan = clean_rel.clone();

    let bundle = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let drive_root = file_sync_host::resolve_velox_drive_dir()
            .ok_or_else(|| "Velox Drive directory unavailable".to_owned())?;
        let _imp = service::impersonate_active_console_user()
            .map_err(|e| format!("VeloxDrive pull impersonation failed: {e}"))?;
        ensure_no_reparse_in_path_chain(&drive_root)
            .map_err(|e| format!("unsafe Velox Drive root: {e}"))?;
        let mut target_path = drive_root;
        for seg in clean_for_scan.split('/') {
            target_path.push(seg);
            velox_core::file_sync::ensure_no_reparse_or_symlink(&target_path)
                .map_err(|e| format!("unsafe Velox Drive segment: {e}"))?;
        }
        ensure_no_reparse_in_path_chain(&target_path)
            .map_err(|e| format!("unsafe Velox Drive file path: {e}"))?;
        if is_forbidden_sensitive_transfer_path(&target_path)
            || file_sync_host::is_forbidden_nested_browse_or_pull_path(&target_path)
        {
            return Err("requested Velox Drive file path is forbidden".to_owned());
        }
        let meta = std::fs::symlink_metadata(&target_path)
            .map_err(|e| format!("requested Velox Drive file does not exist: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("requested Velox Drive entry is not a regular file".to_owned());
        }
        let size = meta.len();
        Ok(velox_core::file_sync::ScannedBundle {
            root_name: format!("VeloxDriveSync-{tid}"),
            is_project: true,
            files: vec![velox_core::file_sync::ScannedFile {
                abs_path: target_path,
                rel_path: clean_for_scan,
                size,
            }],
            total_bytes: size,
            excluded_dirs_count: 0,
        })
    })
    .await
    .map_err(|e| format!("Velox Drive scan join error: {e}"))??;

    if bundle.files.is_empty() {
        return Err("Velox Drive bundle empty".to_owned());
    }

    let (send, recv) = server
        .open_file_transfer_stream_to(client_id)
        .await
        .map_err(|e| format!("open_file_transfer_stream_to failed: {e}"))?;
    let scope: Arc<dyn FsSecurityScope> = Arc::new(HostFilePushFsScope);
    match send_push_stream_with_scope(
        send,
        recv,
        tid,
        &bundle,
        false,
        false,
        Some(Arc::clone(&shutdown)),
        None,
        Some(Arc::clone(&scope)),
    )
    .await
    {
        Ok(_) => Ok(()),
        Err(FileSyncError::ResumeHandshakeUnsupported) => {
            let (send2, recv2) = server
                .open_file_transfer_stream_to(client_id)
                .await
                .map_err(|e| format!("fallback open_file_transfer_stream_to failed: {e}"))?;
            send_push_stream_legacy(
                send2,
                recv2,
                tid,
                &bundle,
                false,
                false,
                Some(shutdown),
                None,
                Some(scope),
            )
            .await
            .map(|_| ())
            .map_err(|e| format!("legacy Velox Drive push failed: {e}"))
        }
        Err(err) => Err(format!("Velox Drive push failed: {err}")),
    }
}

async fn send_pc_notification_to_connected_phones(
    server: &QuicHostServer,
    notif_id: String,
    title: String,
    body: String,
) {
    let clients = server.connected_clients_info().await;
    let clean_title = sanitize_aether_single_line(&title, MAX_AETHER_TITLE_BYTES);
    let clean_body = sanitize_aether_single_line(&body, MAX_AETHER_NOTIFICATION_BODY_BYTES);
    if clean_title.is_empty() && clean_body.is_empty() {
        return;
    }
    let pkt = make_companion_v3(AetherCompanionPayload::PcNotification {
        id: sanitize_aether_single_line(&notif_id, MAX_AETHER_ID_BYTES),
        app_name: "Velox PC".to_owned(),
        title: if clean_title.is_empty() {
            "Velox".to_owned()
        } else {
            clean_title
        },
        body: clean_body,
        timestamp_unix: current_unix_ms_u64() / 1000,
    });
    if pkt.validate().is_err() {
        return;
    }
    for c in clients {
        if c.platform == PlatformKind::Android && c.access_level == AccessLevel::FullControl {
            let _ = server.send_companion_v3_to(c.client_id, pkt.clone()).await;
        }
    }
}

/// Classifies a peer's origin respecting the `is_relayed` trust boundary.
///
/// SECURITY: Relayed peers connect to the host through a local loopback UDP bridge (`127.0.0.1`),
/// so when `is_relayed == true` we MUST always classify them as untrusted WAN (`Relay E2E (WAN)`,
/// `is_local = false`, `client_ip = "Relay E2E"`) — NEVER `"Questo PC (Localhost)"`.
///
/// Returns `(client_ip_label, location_label, is_local)`.
fn classify_peer_origin(remote_addr: SocketAddr, is_relayed: bool) -> (String, String, bool) {
    if is_relayed {
        return (
            RELAY_E2E_CLIENT_IP.to_owned(),
            RELAY_E2E_LOCATION.to_owned(),
            false,
        );
    }
    let ip = remote_addr.ip();
    match updater::resolve_client_location_local(ip) {
        Some(local_loc) => (ip.to_string(), local_loc, true),
        None => (
            ip.to_string(),
            crate::i18n::tr("Rete esterna (WAN)").to_owned(),
            false,
        ),
    }
}

/// Resolves the canonical 16-byte `RLY1` UDP relay session token from `VELOX_RELAY_TOKEN` env var
/// (32-char hex literal or passphrase) or deterministically from the host's pinned TLS `cert_sha256`.
fn resolve_host_relay_token(cert_sha256: &str) -> Option<[u8; RELAY_TOKEN_LEN]> {
    let env_token = std::env::var("VELOX_RELAY_TOKEN").ok();
    resolve_canonical_relay_token(env_token.as_deref(), Some(cert_sha256), None)
}

fn sync_host_udp_relay(
    server: &Arc<QuicHostServer>,
    relay_generation: &Arc<AtomicU64>,
    relay_bridge_addrs: &Arc<Mutex<Vec<SocketAddr>>>,
    relay_server: Option<&str>,
    cert_sha256: &str,
) {
    let my_gen = relay_generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    server.disable_udp_relay();
    let Some(raw) = relay_server.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(token) = resolve_host_relay_token(cert_sha256) else {
        tracing::warn!("cannot enable opt-in E2E UDP relay bridge: empty relay token and cert_sha256");
        return;
    };
    let endpoint = raw.to_owned();
    let srv = Arc::clone(server);
    let gen_ref = Arc::clone(relay_generation);
    let bridges_ref = Arc::clone(relay_bridge_addrs);
    tokio::spawn(async move {
        let resolved = match endpoint.parse::<SocketAddr>() {
            Ok(addr) => Ok(addr),
            Err(_) => tokio::net::lookup_host(&endpoint)
                .await
                .and_then(|mut it| {
                    it.next().ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "relay host resolved to zero addresses",
                        )
                    })
                }),
        };
        if gen_ref.load(Ordering::Acquire) != my_gen {
            return;
        }
        match resolved {
            Ok(addr) => match srv.enable_udp_relay(addr, token).await {
                Ok(bridge_local) => {
                    if gen_ref.load(Ordering::Acquire) != my_gen {
                        srv.disable_udp_relay();
                        return;
                    }
                    if let Ok(mut guard) = bridges_ref.lock() {
                        if !guard.contains(&bridge_local) {
                            if guard.len() >= 8 {
                                guard.remove(0);
                            }
                            guard.push(bridge_local);
                        }
                    }
                    tracing::info!(
                        relay_addr = %addr,
                        bridge_local = %bridge_local,
                        "enabled opt-in E2E UDP relay bridge on host"
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        relay = %endpoint,
                        error = %err,
                        "failed to start opt-in E2E UDP relay bridge"
                    );
                }
            },
            Err(err) => {
                tracing::warn!(
                    relay = %endpoint,
                    error = %err,
                    "failed to resolve configured UDP relay server"
                );
            }
        }
    });
}

fn build_multi_client_badge_info(
    clients: &[ConnectedClientInfo],
    fallback: Option<&session_badge::RemoteSessionBadgeInfo>,
) -> Option<session_badge::RemoteSessionBadgeInfo> {
    let first = clients.first()?;
    let (peer_ip_str, default_location, _is_local) =
        classify_peer_origin(first.peer_addr, first.is_relayed);
    let plat_label = match first.platform {
        PlatformKind::Windows => "Windows",
        PlatformKind::Android => "Android",
    };
    let location = if first.is_relayed {
        default_location
    } else {
        fallback
            .filter(|fb| fb.client_ip == peer_ip_str && !fb.location.is_empty())
            .map(|fb| fb.location.clone())
            .unwrap_or(default_location)
    };
    let all_view_only = !has_full_control_client(clients);
    let client_names: Vec<String> = clients
        .iter()
        .take(4)
        .map(|c| c.client_name.clone())
        .collect();

    Some(session_badge::RemoteSessionBadgeInfo {
        client_name: first.client_name.clone(),
        client_ip: peer_ip_str,
        client_platform: plat_label.to_owned(),
        view_only: all_view_only,
        location,
        connected_count: u8::try_from(clients.len().min(u8::MAX as usize)).unwrap_or(1),
        client_names,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ActiveClientTelemetryState {
    rtt_ms: Option<u16>,
    battery_pct: Option<u8>,
    charging: bool,
    network_kind: Option<String>,
}

fn compute_active_client_telemetry(
    primary: &ConnectedClientInfo,
    reported: Option<AetherDeviceTelemetry>,
    server_rtt_ms: Option<u16>,
    prefer_server_rtt: bool,
) -> ActiveClientTelemetryState {
    let rtt_ms = if prefer_server_rtt {
        server_rtt_ms.or_else(|| reported.and_then(|t| t.rtt_ms))
    } else {
        reported.and_then(|t| t.rtt_ms).or(server_rtt_ms)
    };
    let battery_pct = reported.and_then(|t| t.battery_pct).filter(|&b| b <= 100);
    let charging = reported.is_some_and(|t| t.charging);
    let network_kind = reported
        .and_then(|t| telemetry::network_kind_badge_label(t.network_kind))
        .or_else(|| {
            let fallback_kind =
                telemetry::classify_peer_network_kind(primary.peer_addr.ip(), primary.is_relayed);
            telemetry::network_kind_badge_label(fallback_kind)
        })
        .map(str::to_owned);
    ActiveClientTelemetryState {
        rtt_ms,
        battery_pct,
        charging,
        network_kind,
    }
}

fn active_client_telemetry_changed(
    prev: &ActiveClientTelemetryState,
    next: &ActiveClientTelemetryState,
) -> bool {
    let rtt_changed = match (prev.rtt_ms, next.rtt_ms) {
        (Some(a), Some(b)) => a.abs_diff(b) >= 2,
        (None, None) => false,
        _ => true,
    };
    rtt_changed
        || prev.battery_pct != next.battery_pct
        || prev.charging != next.charging
        || prev.network_kind != next.network_kind
}

struct EncodedVideoOut {
    codec: CodecId,
    timestamp_us: u32,
    is_keyframe: bool,
    data: Vec<u8>,
}

struct VideoPipelineState {
    server: Arc<QuicHostServer>,
    shutdown: Arc<AtomicBool>,
    client_active: Arc<AtomicBool>,
    kvm_only_mode: Arc<AtomicBool>,
    force_keyframe: Arc<AtomicBool>,
    target_bitrate_kbps: Arc<AtomicU32>,
    target_max_width: Arc<AtomicU32>,
    target_max_height: Arc<AtomicU32>,
    target_fps: Arc<AtomicU8>,
    active_codec: Arc<AtomicU8>,
    active_chroma: Arc<AtomicU8>,
    active_display_index: Arc<AtomicU8>,
    last_capture_us: Arc<AtomicU32>,
    last_encode_us: Arc<AtomicU32>,
    zero_copy_active: Arc<AtomicBool>,
    start_instant: Instant,
}

/// RAII guard activating 1ms Windows multimedia timer resolution only while a stream is active,
/// eliminating default 15.6ms `thread::sleep` jitter without burning idle laptop battery.
#[cfg(windows)]
struct HighResTimerGuard {
    period_ms: u32,
}

#[cfg(windows)]
impl HighResTimerGuard {
    fn activate() -> Self {
        use windows::Win32::Media::timeBeginPeriod;
        // SAFETY: Balanced symmetrically by `timeEndPeriod(1)` in `Drop` when return == 0.
        let ok = unsafe { timeBeginPeriod(1) } == 0;
        if !ok {
            tracing::debug!("timeBeginPeriod(1) returned non-zero");
        }
        Self {
            period_ms: if ok { 1 } else { 0 },
        }
    }
}

#[cfg(windows)]
impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        if self.period_ms != 0 {
            use windows::Win32::Media::timeEndPeriod;
            // SAFETY: Matches the successful `timeBeginPeriod(self.period_ms)` call.
            let _ = unsafe { timeEndPeriod(self.period_ms) };
        }
    }
}

#[cfg(not(windows))]
struct HighResTimerGuard;

#[cfg(not(windows))]
impl HighResTimerGuard {
    fn activate() -> Self {
        Self
    }
}

fn load_persistent_access_key(identity_dir: &std::path::Path) -> Option<String> {
    let path = identity_dir.join("access.key");
    let raw = std::fs::read_to_string(path).ok()?;
    normalize_persistent_access_key(Some(&raw))
}

pub(crate) fn apply_shared_read_acl_if_needed(path: &Path) {
    if service::shared_service_config_dir().is_some()
        && (service::is_running_as_system() || is_current_process_elevated())
    {
        service::allow_authenticated_users_read(path);
    }
}

pub(crate) fn apply_shared_secret_acl_if_needed(path: &Path) {
    if service::shared_service_config_dir().is_some()
        && (service::is_running_as_system() || is_current_process_elevated())
    {
        let _ = service::restrict_file_to_system_and_admins(path);
    }
}

pub(crate) fn format_config_write_error(err: &std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        crate::i18n::tr("Servizio protetto: riapri Velox come Amministratore per salvare.")
            .to_owned()
    } else {
        err.to_string()
    }
}

fn save_persistent_access_key(
    identity_dir: &std::path::Path,
    key: Option<&str>,
) -> std::io::Result<Option<String>> {
    let path = identity_dir.join("access.key");
    match normalize_persistent_access_key(key) {
        Some(normalized) => {
            std::fs::create_dir_all(identity_dir)?;
            let tmp = identity_dir.join(format!("access.key.{}.tmp", std::process::id()));
            std::fs::write(&tmp, normalized.as_bytes())?;
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            std::fs::rename(&tmp, &path)?;
            if service::shared_service_config_dir().is_some() {
                let _ = service::restrict_file_to_system_and_admins(&path);
            }
            Ok(Some(normalized))
        }
        None => {
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            Ok(None)
        }
    }
}

/// Validates and normalizes a `velox-signaling` endpoint (`host`, `host:port`, or `[ipv6]:port`).
pub(crate) fn normalize_signaling_server(raw: Option<&str>) -> Option<String> {
    let first_line = raw?.lines().map(str::trim).find(|line| !line.is_empty())?;
    if first_line.len() > 256
        || first_line
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@'))
    {
        return None;
    }

    if let Ok(sock) = first_line.parse::<SocketAddr>() {
        return (sock.port() != 0 && !sock.ip().is_unspecified()).then(|| sock.to_string());
    }
    if let Ok(v4) = first_line.parse::<Ipv4Addr>() {
        return (!v4.is_unspecified()).then(|| format!("{v4}:{DEFAULT_SIGNALING_PORT}"));
    }
    if let Ok(v6) = first_line.parse::<Ipv6Addr>() {
        return (!v6.is_unspecified()).then(|| format!("[{v6}]:{DEFAULT_SIGNALING_PORT}"));
    }
    if let Some(rest) = first_line.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let v6: Ipv6Addr = host.parse().ok()?;
        if v6.is_unspecified() {
            return None;
        }
        if after.is_empty() {
            return Some(format!("[{v6}]:{DEFAULT_SIGNALING_PORT}"));
        }
        let port_str = after.strip_prefix(':')?;
        if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let port = port_str.parse::<u16>().ok().filter(|&p| p != 0)?;
        return Some(format!("[{v6}]:{port}"));
    }

    if let Some((host, port_str)) = first_line.rsplit_once(':') {
        if host.is_empty()
            || host.contains(':')
            || port_str.is_empty()
            || !port_str.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let port = port_str.parse::<u16>().ok().filter(|&p| p != 0)?;
        return Some(format!("{host}:{port}"));
    }

    Some(format!("{first_line}:{DEFAULT_SIGNALING_PORT}"))
}

pub(crate) fn load_signaling_server(identity_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(identity_dir.join(SIGNALING_CONF_FILENAME)).ok()?;
    normalize_signaling_server(Some(&raw))
}

pub(crate) fn save_signaling_server(
    identity_dir: &Path,
    raw: Option<&str>,
) -> std::io::Result<Option<String>> {
    let path = identity_dir.join(SIGNALING_CONF_FILENAME);
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        return Ok(None);
    }
    let normalized = normalize_signaling_server(Some(trimmed)).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            crate::i18n::tr("indirizzo signaling non valido (es. mia-vps.example:47985)"),
        )
    })?;
    std::fs::create_dir_all(identity_dir)?;
    let tmp = identity_dir.join(format!("{SIGNALING_CONF_FILENAME}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, format!("{normalized}\n").as_bytes())?;
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    std::fs::rename(&tmp, &path)?;
    apply_shared_read_acl_if_needed(&path);
    Ok(Some(normalized))
}

fn file_stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

#[cfg(any(windows, test))]
fn is_unsafe_prompt_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{2028}'
                | '\u{2029}'
                | '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

#[cfg(any(windows, test))]
fn sanitize_prompt_label(raw: &str, fallback: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|&c| !is_unsafe_prompt_char(c))
        .take(max_chars)
        .collect();
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned
    }
}

#[cfg(any(windows, test))]
fn build_approval_prompt_body(friend_name: &str, client_name: &str) -> String {
    let clean_friend = sanitize_prompt_label(friend_name, crate::i18n::tr("Amico"), 64);
    let clean_client =
        sanitize_prompt_label(client_name, crate::i18n::tr("dispositivo remoto"), 64);
    crate::i18n::pick(
        format!(
            "{clean_friend} ({clean_client}) vuole collegarsi a questo PC.\n\n\
             Sì = Accetta (Controllo completo)\n\
             No = Accetta (Solo vista)\n\
             Annulla = Rifiuta"
        ),
        format!(
            "{clean_friend} ({clean_client}) wants to connect to this PC.\n\n\
             Yes = Accept (Full control)\n\
             No = Accept (View only)\n\
             Cancel = Decline"
        ),
    )
}

#[cfg(any(windows, test))]
fn build_friend_request_prompt_body(
    req: &IncomingFriendRequest,
    already_known: bool,
) -> String {
    let raw_name = sanitize_prompt_label(&req.from_name, "", 40);
    let clean_name = if raw_name.is_empty() {
        sanitize_prompt_label(&req.from_tag, crate::i18n::tr("Un dispositivo"), 40)
    } else {
        raw_name
    };
    let clean_code = sanitize_prompt_label(&req.security_code, "----", 16);
    let known_note = if already_known {
        crate::i18n::tr("\n(Dispositivo già salvato — aggiornerà il permesso)")
    } else {
        ""
    };
    crate::i18n::pick(
        format!(
            "\"{clean_name}\" vuole collegarsi a questo PC.\n\
             Codice di sicurezza: {clean_code}{known_note}\n\n\
             Sì = Consenti sempre e salva tra \"I miei dispositivi\"\n\
             No = Chiedi conferma ogni volta\n\
             Annulla = Rifiuta"
        ),
        format!(
            "\"{clean_name}\" wants to connect to this PC.\n\
             Security code: {clean_code}{known_note}\n\n\
             Yes = Always allow and save in \"My devices\"\n\
             No = Ask confirmation every time\n\
             Cancel = Decline"
        ),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(windows)]
enum YesNoCancelChoice {
    Yes,
    No,
    Cancel,
    Busy,
    NoSession,
}

#[cfg(windows)]
static APPROVAL_LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();

#[cfg(windows)]
fn generate_approval_request_id() -> String {
    use std::fmt::Write as _;
    use std::sync::atomic::AtomicU64;

    static FALLBACK_SEQ: AtomicU64 = AtomicU64::new(1);
    let bytes = if let Ok(tok) = generate_auth_token() {
        [
            tok[0], tok[1], tok[2], tok[3], tok[4], tok[5], tok[6], tok[7],
        ]
    } else {
        let nanos = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let mix = nanos
            ^ ((std::process::id() as u64).rotate_left(17))
            ^ FALLBACK_SEQ.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        mix.to_le_bytes()
    };
    let mut out = String::with_capacity(16);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(windows)]
fn show_yes_no_cancel_prompt_locked(
    title: &str,
    body: &str,
    use_wts: bool,
    timeout_secs: u32,
) -> YesNoCancelChoice {
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE, HWND};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::RemoteDesktop::{
        WTSGetActiveConsoleSessionId, WTSSendMessageW, WTS_CURRENT_SERVER_HANDLE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        IDNO, IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNOCANCEL,
        MESSAGEBOX_RESULT,
    };

    struct LibraryGuard(HMODULE);
    impl Drop for LibraryGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `LibraryGuard` owns the `HMODULE` returned by `LoadLibraryExW`.
                unsafe {
                    let _ = FreeLibrary(self.0);
                }
            }
        }
    }

    let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let body_wide: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
    let style = MB_YESNOCANCEL | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND;

    if use_wts {
        // SAFETY: Side-effect-free query of the active interactive Windows console session ID.
        let session_id = unsafe { WTSGetActiveConsoleSessionId() };
        if session_id == 0xFFFF_FFFF {
            tracing::warn!("no active console user session for host approval prompt");
            return YesNoCancelChoice::NoSession;
        }
        let title_bytes = ((title_wide.len().saturating_sub(1)) * 2) as u32;
        let body_bytes = ((body_wide.len().saturating_sub(1)) * 2) as u32;
        let mut response = MESSAGEBOX_RESULT(0);
        // SAFETY: `title_wide` and `body_wide` are valid UTF-16 buffers with exact byte lengths.
        let res = unsafe {
            WTSSendMessageW(
                WTS_CURRENT_SERVER_HANDLE,
                session_id,
                PCWSTR::from_raw(title_wide.as_ptr()),
                title_bytes,
                PCWSTR::from_raw(body_wide.as_ptr()),
                body_bytes,
                style,
                timeout_secs,
                &mut response,
                true,
            )
        };
        return match res {
            Ok(()) if response == IDYES => YesNoCancelChoice::Yes,
            Ok(()) if response == IDNO => YesNoCancelChoice::No,
            Ok(()) => YesNoCancelChoice::Cancel,
            Err(err) => {
                tracing::warn!(error = %err, session_id, "WTSSendMessageW prompt failed");
                YesNoCancelChoice::Cancel
            }
        };
    }

    let user32_wide: Vec<u16> = "user32.dll"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Loads `user32.dll` exclusively from System32 to avoid DLL hijacking.
    let Ok(module) = (unsafe {
        LoadLibraryExW(
            PCWSTR::from_raw(user32_wide.as_ptr()),
            HANDLE::default(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }) else {
        return YesNoCancelChoice::Cancel;
    };
    let lib_guard = LibraryGuard(module);
    // SAFETY: `lib_guard.0` is a valid `HMODULE`; `c"MessageBoxTimeoutW"` is NUL-terminated ASCII.
    let Some(proc_addr) =
        (unsafe { GetProcAddress(lib_guard.0, PCSTR::from_raw(c"MessageBoxTimeoutW".as_ptr().cast())) })
    else {
        tracing::warn!("user32.dll!MessageBoxTimeoutW not found; denying request");
        return YesNoCancelChoice::Cancel;
    };

    type MessageBoxTimeoutWFn =
        unsafe extern "system" fn(HWND, PCWSTR, PCWSTR, u32, u16, u32) -> i32;
    // SAFETY: Exact Win32 ABI signature of `user32.dll!MessageBoxTimeoutW`.
    let msg_box_timeout: MessageBoxTimeoutWFn = unsafe {
        std::mem::transmute::<unsafe extern "system" fn() -> isize, MessageBoxTimeoutWFn>(proc_addr)
    };
    // SAFETY: Valid null-terminated UTF-16 strings and bounded timeout in milliseconds.
    let result = unsafe {
        msg_box_timeout(
            HWND::default(),
            PCWSTR::from_raw(body_wide.as_ptr()),
            PCWSTR::from_raw(title_wide.as_ptr()),
            style.0,
            0,
            timeout_secs.saturating_mul(1_000),
        )
    };
    if result == IDYES.0 {
        YesNoCancelChoice::Yes
    } else if result == IDNO.0 {
        YesNoCancelChoice::No
    } else {
        YesNoCancelChoice::Cancel
    }
}

#[cfg(windows)]
fn prompt_via_in_app_dashboard_or_wts(
    config_dir: &Path,
    mut req: service::PendingApprovalRequest,
    fallback_title: &str,
    fallback_body: &str,
    use_wts: bool,
    timeout_secs: u32,
    notify_ui: &(dyn Fn() + Send + Sync),
) -> YesNoCancelChoice {
    struct PendingApprovalCleanupGuard<'a>(&'a Path);
    impl Drop for PendingApprovalCleanupGuard<'_> {
        fn drop(&mut self) {
            service::clear_pending_approval_files(self.0);
        }
    }

    let lock = APPROVAL_LOCK.get_or_init(|| Mutex::new(()));
    let Ok(_guard) = lock.try_lock() else {
        return YesNoCancelChoice::Busy;
    };

    let now_unix = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    req.request_id = generate_approval_request_id();
    req.expires_unix = now_unix.saturating_add(u64::from(timeout_secs));

    service::clear_pending_approval_files(config_dir);
    let _cleanup_guard = PendingApprovalCleanupGuard(config_dir);

    let ev_req = service::create_or_open_admin_event(service::EVENT_APPROVAL_REQUEST);
    let ev_ack = service::create_or_open_admin_event(service::EVENT_APPROVAL_ACK);
    let ev_dec = service::create_or_open_admin_event(service::EVENT_APPROVAL_DECISION);
    if let Some(ref h) = ev_ack {
        let _ = service::reset_admin_event(h);
    }
    if let Some(ref h) = ev_dec {
        let _ = service::reset_admin_event(h);
    }
    service::reset_in_process_approval_ack();

    if let Err(err) = service::write_pending_approval(config_dir, &req) {
        tracing::warn!(
            error = %err,
            "failed to write pending_approval.json; falling back to native WTS/MessageBox prompt"
        );
        return show_yes_no_cancel_prompt_locked(
            fallback_title,
            fallback_body,
            use_wts,
            timeout_secs,
        );
    }

    if let Some(ref h) = ev_req {
        let _ = service::signal_event_handle(h);
    } else {
        let _ = service::signal_admin_event(service::EVENT_APPROVAL_REQUEST);
    }
    notify_ui();

    let map_choice = |choice: service::ApprovalDecisionKind| match choice {
        service::ApprovalDecisionKind::Yes => YesNoCancelChoice::Yes,
        service::ApprovalDecisionKind::No => YesNoCancelChoice::No,
        service::ApprovalDecisionKind::Cancel => YesNoCancelChoice::Cancel,
    };

    // Wait up to 1500ms for the live Velox Dashboard to ACK that it is showing the Direct2D modal.
    let start = Instant::now();
    let ack_deadline = Duration::from_millis(1_500);
    let mut acked = false;
    while start.elapsed() < ack_deadline {
        if let Some(dec) = service::read_pending_decision(config_dir) {
            if dec.request_id == req.request_id {
                return map_choice(dec.choice);
            }
        }
        if service::take_in_process_approval_ack() {
            acked = true;
            break;
        }
        let rem_ms = ack_deadline
            .saturating_sub(start.elapsed())
            .as_millis()
            .min(100) as u32;
        if rem_ms == 0 {
            break;
        }
        if let Some(ref h) = ev_ack {
            if service::wait_admin_event(h, rem_ms) {
                acked = true;
                break;
            }
        } else {
            std::thread::sleep(Duration::from_millis(u64::from(rem_ms.min(50))));
        }
    }

    if !acked {
        if let Some(dec) = service::read_pending_decision(config_dir) {
            if dec.request_id == req.request_id {
                return map_choice(dec.choice);
            }
        }
        if service::take_in_process_approval_ack() {
            acked = true;
        }
    }

    if acked {
        tracing::info!(
            request_id = %req.request_id,
            "Velox Dashboard ACKed in-app approval modal; waiting for user decision"
        );
        let total_timeout = Duration::from_secs(u64::from(timeout_secs));
        while start.elapsed() < total_timeout {
            if let Some(dec) = service::read_pending_decision(config_dir) {
                if dec.request_id == req.request_id {
                    return map_choice(dec.choice);
                }
            }
            let rem_ms = total_timeout
                .saturating_sub(start.elapsed())
                .as_millis()
                .min(150) as u32;
            if rem_ms == 0 {
                break;
            }
            if let Some(ref h) = ev_dec {
                let _ = service::wait_admin_event(h, rem_ms);
            } else {
                std::thread::sleep(Duration::from_millis(u64::from(rem_ms)));
            }
        }
        if let Some(dec) = service::read_pending_decision(config_dir) {
            if dec.request_id == req.request_id {
                return map_choice(dec.choice);
            }
        }
        return YesNoCancelChoice::Cancel;
    }

    // No live Dashboard ACKed within 1.5s (closed / locked screen / headless): clear pending file
    // first so a newly opened Dashboard will not show a duplicate prompt, then fall back to WTS.
    service::clear_pending_approval_files(config_dir);
    tracing::info!(
        request_id = %req.request_id,
        "no live Dashboard ACK within 1.5s; falling back to native WTS/MessageBox approval prompt"
    );
    show_yes_no_cancel_prompt_locked(fallback_title, fallback_body, use_wts, timeout_secs)
}

#[cfg(windows)]
fn prompt_friend_approval(
    config_dir: &Path,
    friend_name: &str,
    friend_tag: Option<&str>,
    client_name: &str,
    location: &str,
    use_wts: bool,
    notify_ui: &(dyn Fn() + Send + Sync),
) -> HostAuthDecision {
    let title = crate::i18n::tr("Richiesta di connessione Velox");
    let clean_location =
        sanitize_prompt_label(location, crate::i18n::tr("Rete esterna (WAN)"), 64);
    let body = format!(
        "{}\n\n{}: {clean_location}",
        build_approval_prompt_body(friend_name, client_name),
        crate::i18n::tr("Provenienza")
    );
    let clean_friend = sanitize_prompt_label(friend_name, crate::i18n::tr("Amico"), 48);
    let clean_client = sanitize_prompt_label(client_name, "", 32);
    let display_from = if clean_client.is_empty() || clean_client.eq_ignore_ascii_case(&clean_friend)
    {
        clean_friend
    } else {
        format!("{clean_friend} ({clean_client})")
    };
    let req = service::PendingApprovalRequest {
        request_id: String::new(),
        is_friend_request: false,
        from_name: display_from,
        from_tag: friend_tag
            .map(|t| sanitize_prompt_label(t, "", 48))
            .unwrap_or_default(),
        security_code: String::new(),
        location: clean_location,
        already_known: true,
        expires_unix: 0,
    };
    match prompt_via_in_app_dashboard_or_wts(
        config_dir,
        req,
        title,
        &body,
        use_wts,
        APPROVAL_TIMEOUT_SECS,
        notify_ui,
    ) {
        YesNoCancelChoice::Yes => HostAuthDecision::AllowFullControl,
        YesNoCancelChoice::No => HostAuthDecision::AllowViewOnly,
        YesNoCancelChoice::Busy => {
            HostAuthDecision::Deny("another approval prompt is already active".to_owned())
        }
        YesNoCancelChoice::NoSession => {
            HostAuthDecision::Deny("no active user session on host".to_owned())
        }
        YesNoCancelChoice::Cancel => {
            HostAuthDecision::Deny("connection rejected by host".to_owned())
        }
    }
}

#[cfg(not(windows))]
fn prompt_friend_approval(
    _config_dir: &Path,
    _friend_name: &str,
    _friend_tag: Option<&str>,
    _client_name: &str,
    _location: &str,
    _use_wts: bool,
    _notify_ui: &(dyn Fn() + Send + Sync),
) -> HostAuthDecision {
    HostAuthDecision::Deny("connection rejected by host".to_owned())
}

#[cfg(windows)]
fn prompt_incoming_friend_request(
    config_dir: &Path,
    req: &IncomingFriendRequest,
    location: &str,
    already_known: bool,
    use_wts: bool,
    notify_ui: &(dyn Fn() + Send + Sync),
) -> Result<FriendAccess, String> {
    let title = crate::i18n::tr("Velox — Richiesta di connessione");
    let clean_location =
        sanitize_prompt_label(location, crate::i18n::tr("Rete esterna (WAN)"), 64);
    let body = format!(
        "{}\n\n{}: {clean_location}",
        build_friend_request_prompt_body(req, already_known),
        crate::i18n::tr("Provenienza")
    );
    let raw_name = sanitize_prompt_label(&req.from_name, "", 48);
    let from_name = if raw_name.is_empty() {
        sanitize_prompt_label(&req.from_tag, crate::i18n::tr("Un dispositivo"), 48)
    } else {
        raw_name
    };
    let pending = service::PendingApprovalRequest {
        request_id: String::new(),
        is_friend_request: true,
        from_name,
        from_tag: sanitize_prompt_label(&req.from_tag, "", 48),
        security_code: derive_security_check_code(&req.from_cert_sha256),
        location: clean_location,
        already_known,
        expires_unix: 0,
    };
    match prompt_via_in_app_dashboard_or_wts(
        config_dir,
        pending,
        title,
        &body,
        use_wts,
        FRIEND_REQUEST_PROMPT_TIMEOUT_SECS,
        notify_ui,
    ) {
        YesNoCancelChoice::Yes => Ok(FriendAccess::Unattended),
        YesNoCancelChoice::No => Ok(FriendAccess::AskApproval),
        YesNoCancelChoice::Busy => {
            Err(crate::i18n::tr("Altra richiesta già attiva sull'host").to_owned())
        }
        YesNoCancelChoice::NoSession => {
            Err(crate::i18n::tr("Nessuna sessione utente attiva sull'host").to_owned())
        }
        YesNoCancelChoice::Cancel => {
            Err(crate::i18n::tr("Richiesta rifiutata dall'utente").to_owned())
        }
    }
}

#[cfg(not(windows))]
fn prompt_incoming_friend_request(
    _config_dir: &Path,
    _req: &IncomingFriendRequest,
    _location: &str,
    _already_known: bool,
    _use_wts: bool,
    _notify_ui: &(dyn Fn() + Send + Sync),
) -> Result<FriendAccess, String> {
    Err(crate::i18n::tr("Richiesta rifiutata dall'utente").to_owned())
}

struct NatUpnpTaskConfig {
    host_port: u16,
    initial_lan_ip: String,
    network_snapshot: Arc<Mutex<HostNetworkSnapshot>>,
    upnp_active: Arc<AtomicBool>,
    live_status_dirty: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    notify_ui: Arc<dyn Fn() + Send + Sync>,
}

const SECURITY_AUDIT_LOG_FILENAME: &str = "security_audit.log";
const SECURITY_AUDIT_LOG_BACKUP: &str = "security_audit.log.1";
const MAX_SECURITY_AUDIT_LOG_BYTES: u64 = 512 * 1024;

fn is_symlink_or_reparse_point(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn sanitize_audit_field(raw: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_control() || ch == '"' || ch == '\r' || ch == '\n' {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "-".to_owned()
    } else {
        out
    }
}

fn append_security_audit_line(id_dir: &Path, line: &str) {
    use std::io::Write;
    let log_path = id_dir.join(SECURITY_AUDIT_LOG_FILENAME);
    let backup_path = id_dir.join(SECURITY_AUDIT_LOG_BACKUP);
    if is_symlink_or_reparse_point(id_dir)
        || is_symlink_or_reparse_point(&log_path)
        || is_symlink_or_reparse_point(&backup_path)
    {
        tracing::warn!(
            path = %log_path.display(),
            "refusing to write security_audit.log through symlink/reparse point"
        );
        return;
    }

    let mut existed = false;
    if let Ok(meta) = std::fs::symlink_metadata(&log_path) {
        if meta.len() >= MAX_SECURITY_AUDIT_LOG_BYTES {
            let _ = std::fs::remove_file(&backup_path);
            if std::fs::rename(&log_path, &backup_path).is_err() {
                let _ = std::fs::remove_file(&log_path);
            } else {
                let _ = service::restrict_file_to_system_and_admins(&backup_path);
            }
        } else {
            existed = true;
        }
    }

    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let _ = file.write_all(line.as_bytes());
        if !existed {
            let _ = service::restrict_file_to_system_and_admins(&log_path);
        }
    }
}

fn format_audit_remote(remote_addr: Option<SocketAddr>, is_relayed: bool) -> String {
    if is_relayed {
        RELAY_E2E_LOCATION.to_owned()
    } else {
        remote_addr
            .map(|a| a.to_string())
            .unwrap_or_else(|| "unknown".to_owned())
    }
}

fn append_security_audit_log(id_dir: &Path, ev: &SecurityAuditEvent, is_relayed: bool) {
    let kind_str = match ev.kind {
        SecurityAuditKind::AuthAllowed => "AUTH_ALLOW",
        SecurityAuditKind::AuthDenied => "AUTH_DENY",
        SecurityAuditKind::RateLimited => "RATE_LIMIT",
        SecurityAuditKind::LoopbackRejected => "LOOPBACK_REJECT",
        SecurityAuditKind::ClientKicked => "CLIENT_KICKED",
        SecurityAuditKind::FriendRequest => "FRIEND_REQ",
    };
    let ts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let remote = format_audit_remote(Some(ev.remote_addr), is_relayed);
    let client = sanitize_audit_field(&ev.client_name, 64);
    let method = sanitize_audit_field(&ev.method, 32);
    let detail = sanitize_audit_field(&ev.detail, 128);
    let line = format!(
        "[{ts}] {kind_str} remote={remote} client=\"{client}\" method={method} detail=\"{detail}\"\n"
    );
    append_security_audit_line(id_dir, &line);
}

fn append_power_action_audit_log(
    id_dir: &Path,
    remote_addr: Option<SocketAddr>,
    is_relayed: bool,
    client_name: &str,
    action: RemotePowerAction,
    outcome: &str,
) {
    let ts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let remote = format_audit_remote(remote_addr, is_relayed);
    let client = sanitize_audit_field(client_name, 64);
    let action_name = match action {
        RemotePowerAction::Lock => "lock",
        RemotePowerAction::Sleep => "sleep",
    };
    let detail = sanitize_audit_field(outcome, 128);
    let line = format!(
        "[{ts}] POWER_ACTION remote={remote} client=\"{client}\" method={action_name} detail=\"{detail}\"\n"
    );
    append_security_audit_line(id_dir, &line);
}

fn append_open_url_audit_log(
    id_dir: &Path,
    remote_addr: Option<SocketAddr>,
    is_relayed: bool,
    client_name: &str,
    url: &str,
    outcome: &str,
) {
    let ts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let remote = format_audit_remote(remote_addr, is_relayed);
    let client = sanitize_audit_field(client_name, 64);
    let safe_url = sanitize_audit_field(url, 128);
    let detail = sanitize_audit_field(outcome, 128);
    let line = format!(
        "[{ts}] OPEN_URL remote={remote} client=\"{client}\" url=\"{safe_url}\" detail=\"{detail}\"\n"
    );
    append_security_audit_line(id_dir, &line);
}

const MEDIA_ACTION_MAX_PER_SEC: usize = 12;
const MEDIA_ACTION_WINDOW: Duration = Duration::from_secs(1);
const OPEN_URL_COOLDOWN: Duration = Duration::from_millis(1500);

/// Sliding-window rate limiter protecting `SendInput` against remote media-key floods.
struct MediaActionRateLimiter {
    recent: std::collections::VecDeque<Instant>,
}

impl MediaActionRateLimiter {
    fn new() -> Self {
        Self {
            recent: std::collections::VecDeque::with_capacity(MEDIA_ACTION_MAX_PER_SEC),
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        while self
            .recent
            .front()
            .is_some_and(|prev| now.saturating_duration_since(*prev) >= MEDIA_ACTION_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() >= MEDIA_ACTION_MAX_PER_SEC {
            return false;
        }
        self.recent.push_back(now);
        true
    }
}

fn media_action_virtual_key(action: RemoteMediaAction) -> u16 {
    match action {
        RemoteMediaAction::PlayPause => 0xB3,  // VK_MEDIA_PLAY_PAUSE
        RemoteMediaAction::NextTrack => 0xB0,  // VK_MEDIA_NEXT_TRACK
        RemoteMediaAction::PrevTrack => 0xB1,  // VK_MEDIA_PREV_TRACK
        RemoteMediaAction::Stop => 0xB2,       // VK_MEDIA_STOP
        RemoteMediaAction::VolumeUp => 0xAF,   // VK_VOLUME_UP
        RemoteMediaAction::VolumeDown => 0xAE, // VK_VOLUME_DOWN
    }
}

pub(crate) fn inject_remote_media_action(action: RemoteMediaAction) -> bool {
    let vk = media_action_virtual_key(action);
    #[cfg(windows)]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
            KEYEVENTF_KEYUP, VIRTUAL_KEY,
        };

        if service::is_running_as_system() {
            let _ = service::sync_thread_to_active_input_desktop();
        }

        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: KEYBD_EVENT_FLAGS(0),
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
        ];

        // SAFETY: `inputs` holds 2 initialized `INPUT` structs matching `size_of::<INPUT>()`.
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            tracing::debug!(?action, vk, "SendInput for remote media key returned 0");
            return false;
        }
        true
    }

    #[cfg(not(windows))]
    {
        let _ = vk;
        false
    }
}

#[cfg(windows)]
struct WinKernelHandleGuard(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for WinKernelHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: Closes a valid Win32 kernel handle owned by this guard.
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
struct UserEnvBlockGuard(*mut std::ffi::c_void);

#[cfg(windows)]
impl UserEnvBlockGuard {
    fn create(token: windows::Win32::Foundation::HANDLE) -> Option<Self> {
        use windows::Win32::System::Environment::CreateEnvironmentBlock;
        let mut env: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: Allocates the interactive user's environment block freed in `Drop`.
        unsafe { CreateEnvironmentBlock(&mut env, token, false) }.ok()?;
        if env.is_null() {
            return None;
        }
        Some(Self(env))
    }

    fn as_ptr(&self) -> *const std::ffi::c_void {
        self.0 as *const std::ffi::c_void
    }
}

#[cfg(windows)]
impl Drop for UserEnvBlockGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `CreateEnvironmentBlock`.
            unsafe {
                let _ = windows::Win32::System::Environment::DestroyEnvironmentBlock(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn open_active_console_user_token() -> Result<WinKernelHandleGuard, String> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{
        DuplicateTokenEx, SecurityIdentification, TokenPrimary, TOKEN_ACCESS_MASK,
    };
    use windows::Win32::System::RemoteDesktop::{
        WTSGetActiveConsoleSessionId, WTSQueryUserToken,
    };
    const TOKEN_MAXIMUM_ALLOWED: TOKEN_ACCESS_MASK = TOKEN_ACCESS_MASK(0x0200_0000);

    // SAFETY: Queries the active physical console session ID.
    let session_id = unsafe { WTSGetActiveConsoleSessionId() };
    if session_id == u32::MAX {
        return Err("nessuna sessione console attiva".to_owned());
    }

    let mut user_token_raw = HANDLE::default();
    // SAFETY: Requires `SE_TCB_NAME` (held by `NT AUTHORITY\SYSTEM`).
    unsafe { WTSQueryUserToken(session_id, &mut user_token_raw) }
        .map_err(|e| format!("WTSQueryUserToken(session={session_id}) failed: {e}"))?;
    let user_token = WinKernelHandleGuard(user_token_raw);

    let mut primary_raw = HANDLE::default();
    // SAFETY: Duplicates the interactive user token into a primary token for `CreateProcessAsUserW`.
    unsafe {
        DuplicateTokenEx(
            user_token.0,
            TOKEN_MAXIMUM_ALLOWED,
            None,
            SecurityIdentification,
            TokenPrimary,
            &mut primary_raw,
        )
    }
    .map_err(|e| format!("DuplicateTokenEx(console user) failed: {e}"))?;
    Ok(WinKernelHandleGuard(primary_raw))
}

#[cfg(windows)]
fn lock_workstation_for_active_console_user() -> Result<(), String> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::Threading::{
        CreateProcessAsUserW, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
    };

    let primary_token = open_active_console_user_token()?;

    let mut sys_dir_buf = [0u16; 260];
    // SAFETY: Resolves the real `%SystemRoot%\System32` directory (prevents PATH hijacking).
    let sys_len = unsafe { GetSystemDirectoryW(Some(&mut sys_dir_buf)) } as usize;
    if sys_len == 0 || sys_len >= sys_dir_buf.len() {
        return Err("GetSystemDirectoryW failed".to_owned());
    }
    let sys_dir = String::from_utf16_lossy(&sys_dir_buf[..sys_len]);
    let exe_path = format!("{sys_dir}\\rundll32.exe");
    let cmd_line = format!("\"{exe_path}\" user32.dll,LockWorkStation");

    let exe_wide: Vec<u16> = exe_path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut cmd_wide: Vec<u16> = cmd_line.encode_utf16().chain(std::iter::once(0)).collect();
    let mut desktop_wide: Vec<u16> = "winsta0\\default"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR::from_raw(desktop_wide.as_mut_ptr()),
        ..Default::default()
    };
    let mut proc_info = PROCESS_INFORMATION::default();

    // SAFETY: All wide buffers, `startup`, and `primary_token` remain valid for the duration of the call.
    unsafe {
        CreateProcessAsUserW(
            primary_token.0,
            PCWSTR::from_raw(exe_wide.as_ptr()),
            PWSTR::from_raw(cmd_wide.as_mut_ptr()),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &startup,
            &mut proc_info,
        )
    }
    .map_err(|e| format!("CreateProcessAsUserW(LockWorkStation) failed: {e}"))?;

    let _t = WinKernelHandleGuard(proc_info.hThread);
    let _p = WinKernelHandleGuard(proc_info.hProcess);
    Ok(())
}

/// Formats the absolute `%SystemRoot%\System32\rundll32.exe` executable path and command line
/// invoking `%SystemRoot%\System32\url.dll,FileProtocolHandler <clean_url>` without relying on
/// `PATH` or current-directory DLL search.
fn format_rundll_open_url_cmdline(sys_dir: &str, clean_url: &str) -> (String, String) {
    let trimmed_dir = sys_dir.trim_end_matches(['\\', '/']);
    let exe_path = format!("{trimmed_dir}\\rundll32.exe");
    let url_dll = format!("{trimmed_dir}\\url.dll");
    let cmd_line = if url_dll.chars().any(char::is_whitespace) {
        format!("\"{exe_path}\" \"{url_dll}\",FileProtocolHandler {clean_url}")
    } else {
        format!("\"{exe_path}\" {url_dll},FileProtocolHandler {clean_url}")
    };
    (exe_path, cmd_line)
}

#[cfg(windows)]
struct ResolvedRundllOpenUrl {
    exe_wide: Vec<u16>,
    cmd_wide: Vec<u16>,
    sys_dir_wide: Vec<u16>,
}

#[cfg(windows)]
fn resolve_system32_rundll_open_url(clean_url: &str) -> Result<ResolvedRundllOpenUrl, String> {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut sys_dir_buf = [0u16; 260];
    // SAFETY: Resolves the real `%SystemRoot%\System32` directory (prevents PATH/DLL hijacking).
    let sys_len = unsafe { GetSystemDirectoryW(Some(&mut sys_dir_buf)) } as usize;
    if sys_len == 0 || sys_len >= sys_dir_buf.len() {
        return Err("GetSystemDirectoryW failed".to_owned());
    }
    let sys_dir = String::from_utf16_lossy(&sys_dir_buf[..sys_len]);
    let (exe_path, cmd_line) = format_rundll_open_url_cmdline(&sys_dir, clean_url);

    let exe_wide: Vec<u16> = exe_path.encode_utf16().chain(std::iter::once(0)).collect();
    let cmd_wide: Vec<u16> = cmd_line.encode_utf16().chain(std::iter::once(0)).collect();
    let sys_dir_wide: Vec<u16> = sys_dir.encode_utf16().chain(std::iter::once(0)).collect();
    Ok(ResolvedRundllOpenUrl {
        exe_wide,
        cmd_wide,
        sys_dir_wide,
    })
}

/// Opens a strictly validated HTTP/HTTPS URL in the active user's default browser.
///
/// **CRITICAL SECURITY GUARANTEES (Zero-SYSTEM & Zero-Elevated Browser):**
/// - When Velox runs as `NT AUTHORITY\SYSTEM` (or SID membership is uncertain, fail-closed):
///   NEVER invokes `ShellExecuteW` and NEVER inherits the `SYSTEM` environment block
///   (`UserEnvBlockGuard::create` is mandatory/fail-closed). Spawns
///   `%SystemRoot%\System32\rundll32.exe %SystemRoot%\System32\url.dll,FileProtocolHandler <url>`
///   with `lpCurrentDirectory = %SystemRoot%\System32` strictly under the active console user's
///   primary token via `CreateProcessAsUserW`.
/// - When Velox runs in Companion Mode as an elevated Administrator process:
///   NEVER calls `ShellExecuteW` (which would launch an Administrator browser). Instead
///   de-elevates strictly to Explorer's Medium-integrity desktop token via
///   `GetShellWindow` -> `DuplicateTokenEx` -> `CreateProcessWithTokenW` (fail-closed if
///   de-elevation fails).
/// - Calls `ShellExecuteW` ONLY when confirmed non-SYSTEM and non-elevated.
pub(crate) fn execute_remote_open_url(raw_url: &str) -> Result<&'static str, String> {
    let clean_url = validate_safe_http_url(raw_url)
        .map_err(|e| format!("URL rifiutato dalla validazione di sicurezza: {e}"))?;
    if clean_url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '\\'))
    {
        return Err("URL contiene caratteri vietati per la riga di comando".to_owned());
    }

    #[cfg(windows)]
    {
        use windows::core::{w, PCWSTR, PWSTR};
        use windows::Win32::Foundation::{HANDLE, HWND};
        use windows::Win32::Security::{
            DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ADJUST_DEFAULT,
            TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
        };
        use windows::Win32::System::Threading::{
            CreateProcessAsUserW, CreateProcessWithTokenW, OpenProcess, OpenProcessToken,
            CREATE_NO_WINDOW, CREATE_PROCESS_LOGON_FLAGS, CREATE_UNICODE_ENVIRONMENT,
            PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
        };
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetShellWindow, GetWindowThreadProcessId, SW_SHOWNORMAL,
        };

        if service::is_running_as_system_or_uncertain() {
            let primary_token = open_active_console_user_token()?;
            let env_block = UserEnvBlockGuard::create(primary_token.0).ok_or_else(|| {
                "CreateEnvironmentBlock(console user) failed: refusing to launch browser with SYSTEM environment".to_owned()
            })?;
            let ResolvedRundllOpenUrl {
                exe_wide,
                mut cmd_wide,
                sys_dir_wide,
            } = resolve_system32_rundll_open_url(&clean_url)?;

            let mut desktop_wide: Vec<u16> = "winsta0\\default"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let startup = STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                lpDesktop: PWSTR::from_raw(desktop_wide.as_mut_ptr()),
                ..Default::default()
            };
            let mut proc_info = PROCESS_INFORMATION::default();

            // SAFETY: Spawns `%SystemRoot%\System32\rundll32.exe` strictly under the interactive
            // console user's primary token and user environment block (NEVER `NT AUTHORITY\SYSTEM`),
            // with `lpCurrentDirectory = %SystemRoot%\System32` and valid NUL-terminated buffers.
            unsafe {
                CreateProcessAsUserW(
                    primary_token.0,
                    PCWSTR::from_raw(exe_wide.as_ptr()),
                    PWSTR::from_raw(cmd_wide.as_mut_ptr()),
                    None,
                    None,
                    false,
                    CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                    Some(env_block.as_ptr()),
                    PCWSTR::from_raw(sys_dir_wide.as_ptr()),
                    &startup,
                    &mut proc_info,
                )
            }
            .map_err(|e| format!("CreateProcessAsUserW(OpenUrl) failed: {e}"))?;

            let _t = WinKernelHandleGuard(proc_info.hThread);
            let _p = WinKernelHandleGuard(proc_info.hProcess);
            Ok("opened_via_console_user")
        } else if service::is_process_elevated() {
            // SAFETY: Queries the interactive shell window (`explorer.exe`, Medium integrity).
            let shell_hwnd = unsafe { GetShellWindow() };
            if shell_hwnd.0.is_null() {
                return Err(
                    "GetShellWindow returned null: refusing to open URL from elevated process"
                        .to_owned(),
                );
            }
            let mut shell_pid = 0u32;
            // SAFETY: `shell_hwnd` is non-null; receives Explorer's process ID.
            unsafe {
                GetWindowThreadProcessId(shell_hwnd, Some(&mut shell_pid));
            }
            if shell_pid == 0 {
                return Err(
                    "GetWindowThreadProcessId(shell) returned PID 0: refusing elevated browser"
                        .to_owned(),
                );
            }
            // SAFETY: Minimal query-only handle to Explorer, closed automatically by `WinKernelHandleGuard`.
            let shell_proc_raw =
                unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid) }
                    .map_err(|e| format!("OpenProcess(shell pid={shell_pid}) failed: {e}"))?;
            let shell_proc = WinKernelHandleGuard(shell_proc_raw);

            let mut shell_token_raw = HANDLE::default();
            // SAFETY: Opens Explorer's access token solely for duplication into a primary token.
            unsafe { OpenProcessToken(shell_proc.0, TOKEN_DUPLICATE, &mut shell_token_raw) }
                .map_err(|e| format!("OpenProcessToken(shell) failed: {e}"))?;
            let shell_token = WinKernelHandleGuard(shell_token_raw);

            let mut medium_token_raw = HANDLE::default();
            let desired_access = TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID;
            // SAFETY: Duplicates Explorer's Medium-integrity token as a primary token.
            unsafe {
                DuplicateTokenEx(
                    shell_token.0,
                    desired_access,
                    None,
                    SecurityImpersonation,
                    TokenPrimary,
                    &mut medium_token_raw,
                )
            }
            .map_err(|e| format!("DuplicateTokenEx(shell medium token) failed: {e}"))?;
            let medium_token = WinKernelHandleGuard(medium_token_raw);

            let ResolvedRundllOpenUrl {
                exe_wide,
                mut cmd_wide,
                sys_dir_wide,
            } = resolve_system32_rundll_open_url(&clean_url)?;
            let startup = STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                ..Default::default()
            };
            let mut proc_info = PROCESS_INFORMATION::default();

            // SAFETY: Spawns `%SystemRoot%\System32\rundll32.exe` strictly under Explorer's
            // Medium-integrity token so the browser NEVER starts elevated as Administrator.
            unsafe {
                CreateProcessWithTokenW(
                    medium_token.0,
                    CREATE_PROCESS_LOGON_FLAGS(0),
                    PCWSTR::from_raw(exe_wide.as_ptr()),
                    PWSTR::from_raw(cmd_wide.as_mut_ptr()),
                    CREATE_NO_WINDOW,
                    None,
                    PCWSTR::from_raw(sys_dir_wide.as_ptr()),
                    &startup,
                    &mut proc_info,
                )
            }
            .map_err(|e| format!("CreateProcessWithTokenW(OpenUrl de-elevated) failed: {e}"))?;

            let _t = WinKernelHandleGuard(proc_info.hThread);
            let _p = WinKernelHandleGuard(proc_info.hProcess);
            Ok("opened_deelevated")
        } else {
            let url_wide: Vec<u16> = clean_url
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: Confirmed non-SYSTEM and non-elevated interactive user; `url_wide` is
            // NUL-terminated and strictly validated as `http://` or `https://`.
            let res = unsafe {
                ShellExecuteW(
                    HWND::default(),
                    w!("open"),
                    PCWSTR::from_raw(url_wide.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
            };
            if (res.0 as isize) > 32 {
                Ok("opened_direct")
            } else {
                Err(format!("ShellExecuteW failed with code {}", res.0 as isize))
            }
        }
    }

    #[cfg(not(windows))]
    {
        let _ = clean_url;
        Err("remote open_url is only supported on Windows hosts".to_owned())
    }
}

#[cfg(windows)]
fn enable_shutdown_privilege_best_effort() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows::Win32::Security::{
        AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
        SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = HANDLE::default();
    // SAFETY: Opens the current process token with privilege-adjust access.
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    }
    .is_err()
    {
        return;
    }

    let mut luid = LUID::default();
    if unsafe { LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut luid) }.is_ok() {
        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // SAFETY: `tp` contains 1 valid `LUID_AND_ATTRIBUTES` entry matching `PrivilegeCount = 1`.
        let _ = unsafe { AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None) };
    }

    // SAFETY: Closes the token handle opened above.
    unsafe {
        let _ = CloseHandle(token);
    }
}

/// Executes a remote `Lock` or `Sleep` power action on Windows (caller must already have enforced
/// non-`ViewOnly` authorization in `transport.rs` and should invoke this on a dedicated OS thread).
fn execute_remote_power_action(action: RemotePowerAction) -> Result<&'static str, String> {
    release_all_modifiers();

    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn LockWorkStation() -> i32;
        }
        #[link(name = "powrprof")]
        extern "system" {
            fn SetSuspendState(
                hibernate: u8,
                force_critical: u8,
                disable_wake_event: u8,
            ) -> u8;
        }

        match action {
            RemotePowerAction::Lock => {
                if service::is_running_as_system() {
                    if let Ok(()) = lock_workstation_for_active_console_user() {
                        return Ok("locked_via_console_user");
                    }
                    let _ = service::sync_thread_to_active_input_desktop();
                }
                // SAFETY: Standard Win32 workstation lock call with no pointer arguments.
                if unsafe { LockWorkStation() } != 0 {
                    Ok("locked_direct")
                } else {
                    Err("LockWorkStation returned FALSE".to_owned())
                }
            }
            RemotePowerAction::Sleep => {
                enable_shutdown_privilege_best_effort();
                // SAFETY: Requests graceful Sleep (hibernate=0, force=0, disable_wake=0 so WoL stays armed).
                if unsafe { SetSuspendState(0, 0, 0) } != 0 {
                    Ok("suspended_sleep")
                } else {
                    Err("SetSuspendState(Sleep) returned FALSE".to_owned())
                }
            }
        }
    }

    #[cfg(not(windows))]
    {
        let _ = action;
        Err("remote power actions are only supported on Windows hosts".to_owned())
    }
}

fn current_unix_secs_u64() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn current_unix_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn record_host_clipboard_history_entry(
    history: &Arc<Mutex<ClipboardHistory>>,
    config_dir: &Path,
    text: &str,
    from_remote: bool,
    source_device: Option<&str>,
) {
    let snapshot: Option<Vec<service::IpcClipboardHistoryItem>> = {
        let Ok(mut guard) = history.lock() else {
            return;
        };
        if guard
            .push_text_with_source(text, from_remote, current_unix_secs_u64(), source_device)
            .is_some()
        {
            Some(
                guard
                    .entries()
                    .iter()
                    .map(|e| service::IpcClipboardHistoryItem {
                        text: e.text.clone(),
                        from_remote: e.from_remote,
                        source_device: e.source_device.clone(),
                        timestamp_unix: e.timestamp_unix,
                    })
                    .collect(),
            )
        } else {
            None
        }
    };
    if let Some(items) = snapshot {
        if let Err(err) = service::write_clipboard_history_ipc(config_dir, &items) {
            tracing::debug!(error = %err, "failed to update clipboard_history.json IPC");
        }
    }
}

fn clear_host_clipboard_history(history: &Arc<Mutex<ClipboardHistory>>, config_dir: &Path) {
    if let Ok(mut guard) = history.lock() {
        guard.clear();
    }
    service::clear_clipboard_history_ipc(config_dir);
}

fn capture_media_control_snapshot_sync(
    config_dir: &Path,
    volume_override: Option<media_control::HostVolumeState>,
) -> AetherMediaControl {
    let vol = volume_override.or_else(media_control::read_host_volume_state);
    let playback =
        service::read_now_playing_ipc(config_dir).or_else(media_control::read_local_now_playing);
    media_control::build_media_control_snapshot(vol, playback)
}

fn is_local_media_playing_fresh(config_dir: &Path) -> bool {
    media_control::read_local_now_playing()
        .or_else(|| service::read_now_playing_ipc(config_dir))
        .is_some_and(|np| np.is_playing)
}

async fn capture_media_control_snapshot_async(
    config_dir: PathBuf,
    volume_override: Option<media_control::HostVolumeState>,
) -> AetherMediaControl {
    tokio::task::spawn_blocking(move || {
        capture_media_control_snapshot_sync(&config_dir, volume_override)
    })
    .await
    .unwrap_or_else(|_| media_control::build_media_control_snapshot(volume_override, None))
}

fn sanitize_aether_root_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_AETHER_ROOT_NAME_BYTES));
    for ch in raw.trim().chars() {
        if ch.is_control()
            || matches!(
                ch,
                '/' | '\\'
                    | ':'
                    | '\u{00AD}'
                    | '\u{061C}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{FEFF}'
            )
        {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_AETHER_ROOT_NAME_BYTES {
            break;
        }
        out.push(ch);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "files".to_owned()
    } else {
        trimmed.to_owned()
    }
}

const MAX_REZUME_INBOX_ITEMS: usize = 10;
const MAX_BRIDGED_NOTIFICATIONS: usize = 25;

fn is_disallowed_aether_format_or_bidi(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn sanitize_aether_single_line(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.trim().chars() {
        if ch.is_control() || is_disallowed_aether_format_or_bidi(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn sanitize_aether_multiline(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.chars() {
        let disallowed_ctrl = ch.is_control() && !matches!(ch, '\n' | '\r' | '\t');
        if disallowed_ctrl || is_disallowed_aether_format_or_bidi(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn sanitize_aether_package_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_AETHER_PACKAGE_NAME_BYTES));
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() || is_disallowed_aether_format_or_bidi(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_AETHER_PACKAGE_NAME_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}

/// Pure helper computing physical virtual-desktop cursor coordinates for an incoming
/// `KvmV2` `EdgeEnter` or `WarpCursor` control message.
///
/// Selects `display_rects[display_index]` (clamped to `display_rects.len() - 1`) and places
/// the cursor along the edge **opposite** `edge` at normalized offset `norm_pos` (`0..=65535`),
/// inset slightly so local edge triggers do not immediately bounce back. When `edge` is `None`,
/// centers the cursor on the target display.
pub(crate) fn compute_kvm_warp_cursor_coords(
    display_rects: &[DisplayRect],
    display_index: u8,
    edge: Option<AetherKvmEdge>,
    norm_pos: u16,
) -> Option<(i32, i32)> {
    if display_rects.is_empty() {
        return None;
    }
    let idx = usize::from(display_index).min(display_rects.len() - 1);
    let rect = display_rects[idx];
    let width = rect.right.saturating_sub(rect.left);
    let height = rect.bottom.saturating_sub(rect.top);
    if width <= 0 || height <= 0 {
        return None;
    }

    let max_x = rect.right - 1;
    let max_y = rect.bottom - 1;
    let w_span = (width - 1).max(0) as f64;
    let h_span = (height - 1).max(0) as f64;
    let frac = (f64::from(norm_pos) / 65_535.0).clamp(0.0, 1.0);
    let inset_x = kvm::LOCAL_REENTRY_INSET_PX.min((width / 2).max(0));
    let inset_y = kvm::LOCAL_REENTRY_INSET_PX.min((height / 2).max(0));

    let (x, y) = match edge {
        // Remote exited Right -> enters host Left edge at vertical `norm_pos`.
        Some(AetherKvmEdge::Right) => (
            (rect.left + inset_x).min(max_x),
            (rect.top + (frac * h_span).round() as i32).clamp(rect.top, max_y),
        ),
        // Remote exited Left -> enters host Right edge at vertical `norm_pos`.
        Some(AetherKvmEdge::Left) => (
            (max_x - inset_x).max(rect.left),
            (rect.top + (frac * h_span).round() as i32).clamp(rect.top, max_y),
        ),
        // Remote exited Bottom -> enters host Top edge at horizontal `norm_pos`.
        Some(AetherKvmEdge::Bottom) => (
            (rect.left + (frac * w_span).round() as i32).clamp(rect.left, max_x),
            (rect.top + inset_y).min(max_y),
        ),
        // Remote exited Top -> enters host Bottom edge at horizontal `norm_pos`.
        Some(AetherKvmEdge::Top) => (
            (rect.left + (frac * w_span).round() as i32).clamp(rect.left, max_x),
            (max_y - inset_y).max(rect.top),
        ),
        None => (rect.left + width / 2, rect.top + height / 2),
    };
    Some((x, y))
}

fn set_host_cursor_pos(x: i32, y: i32) {
    #[cfg(windows)]
    {
        if service::is_running_as_system() {
            let _ = service::sync_thread_to_active_input_desktop();
        }
        // SAFETY: Win32 `SetCursorPos` takes physical screen coordinates by value.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos(x, y) };
    }
    #[cfg(not(windows))]
    {
        let _ = (x, y);
    }
}

/// Builds a validated `http://`/`https://` URL to open locally for an incoming `RezumeV2`
/// `Url` or `MediaTimestamp` handoff.
///
/// Strictly validates both input and output through [`validate_safe_http_url`], rejecting
/// dangerous schemes (`javascript:`, `file:`, etc.), Unicode tricks, and non-URL payloads.
/// For `MediaTimestamp` with `position_secs > 0`, appends `?t=<secs>` or `&t=<secs>` before
/// any `#fragment` unless a `t=` query parameter is already present.
pub(crate) fn build_rezume_open_url(handoff: &AetherRezumeHandoff) -> Option<String> {
    if !matches!(
        handoff.kind,
        AetherRezumeKind::Url | AetherRezumeKind::MediaTimestamp
    ) {
        return None;
    }
    let clean_url = validate_safe_http_url(&handoff.payload).ok()?;
    if handoff.kind == AetherRezumeKind::MediaTimestamp {
        if let Some(secs) = handoff.position_secs.filter(|&s| s > 0) {
            let (base, frag) = match clean_url.find('#') {
                Some(pos) => (&clean_url[..pos], &clean_url[pos..]),
                None => (clean_url.as_str(), ""),
            };
            let has_t_param = base.split_once('?').is_some_and(|(_, query)| {
                query
                    .split('&')
                    .any(|pair| pair.strip_prefix("t=").is_some() || pair.strip_prefix("T=").is_some())
            });
            if !has_t_param {
                let sep = if base.ends_with('?') || base.ends_with('&') {
                    ""
                } else if base.contains('?') {
                    "&"
                } else {
                    "?"
                };
                let candidate = format!("{base}{sep}t={secs}{frag}");
                return validate_safe_http_url(&candidate).ok();
            }
        }
    }
    Some(clean_url)
}

/// Deduplicates by `handoff_id` and inserts a ReZume handoff item at the front of the ring
/// (capped at [`MAX_REZUME_INBOX_ITEMS`]).
pub(crate) fn upsert_rezume_inbox_item(
    inbox: &mut Vec<service::IpcRezumeItem>,
    item: service::IpcRezumeItem,
) {
    inbox.retain(|existing| existing.handoff_id != item.handoff_id);
    inbox.insert(0, item);
    inbox.truncate(MAX_REZUME_INBOX_ITEMS);
}

/// Applies an incoming `NotificationV2` event to the host's bridged notification inbox
/// (cap [`MAX_BRIDGED_NOTIFICATIONS`], ordered newest-first, control/Bidi sanitized).
/// Returns `true` when the inbox changed and should be persisted to IPC.
pub(crate) fn apply_bridged_notification_event(
    inbox: &mut Vec<service::IpcBridgedNotification>,
    notification: &AetherNotificationBridge,
    source_device: &str,
    fallback_ts_ms: u64,
) -> bool {
    match notification.action {
        AetherNotificationAction::Posted | AetherNotificationAction::Updated => {
            let clean_app =
                sanitize_aether_single_line(&notification.app_name, MAX_AETHER_APP_NAME_BYTES);
            let clean_pkg = sanitize_aether_package_name(&notification.package_name);
            let clean_title =
                sanitize_aether_single_line(&notification.title, MAX_AETHER_TITLE_BYTES);
            let clean_body = sanitize_aether_multiline(
                &notification.body,
                MAX_AETHER_NOTIFICATION_BODY_BYTES,
            );
            let clean_source = sanitize_aether_single_line(source_device, MAX_AETHER_ID_BYTES);
            let ts_ms = if notification.timestamp_ms == 0 {
                fallback_ts_ms
            } else {
                notification.timestamp_ms
            };
            inbox.retain(|existing| existing.notification_id != notification.notification_id);
            inbox.insert(
                0,
                service::IpcBridgedNotification {
                    notification_id: notification.notification_id.clone(),
                    app_name: clean_app,
                    package_name: clean_pkg,
                    title: clean_title,
                    body: clean_body,
                    timestamp_ms: ts_ms,
                    source_device: clean_source,
                },
            );
            inbox.sort_by_key(|a| std::cmp::Reverse(a.timestamp_ms));
            inbox.truncate(MAX_BRIDGED_NOTIFICATIONS);
            true
        }
        AetherNotificationAction::Dismissed => {
            let before = inbox.len();
            inbox.retain(|existing| existing.notification_id != notification.notification_id);
            inbox.len() != before
        }
        AetherNotificationAction::QuickReply => false,
    }
}

struct ScopedHostFilePushImpersonation(
    #[allow(dead_code)] crate::service::ActiveUserImpersonationGuard,
);

// SAFETY: Constructed and dropped synchronously on the same `spawn_blocking` OS thread inside
// `FsSecurityScope::enter` (never sent across `.await` points).
unsafe impl Send for ScopedHostFilePushImpersonation {}

struct HostFilePushFsScope;

impl FsSecurityScope for HostFilePushFsScope {
    fn enter(&self) -> Result<Box<dyn Send>, FileSyncError> {
        let guard = crate::service::impersonate_active_console_user().map_err(|err| {
            FileSyncError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                err,
            ))
        })?;
        Ok(Box::new(ScopedHostFilePushImpersonation(guard)))
    }
}

type ActiveHostFilePushSlot = Arc<Mutex<Option<(String, Arc<AtomicBool>)>>>;
type PendingHostVolumeSlot = Arc<Mutex<Option<(Option<u8>, Option<bool>)>>>;

struct ActiveHostFilePushSlotGuard {
    slot: ActiveHostFilePushSlot,
    transfer_id: String,
}

impl Drop for ActiveHostFilePushSlotGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.lock() {
            if guard
                .as_ref()
                .is_some_and(|(id, _)| id == &self.transfer_id)
            {
                *guard = None;
            }
        }
    }
}

async fn execute_host_file_push_request(
    server: Arc<QuicHostServer>,
    config_dir: PathBuf,
    req: service::HostFilePushRequest,
    active_slot: ActiveHostFilePushSlot,
    shutdown: Arc<AtomicBool>,
) {
    let clients = server.connected_clients_info().await;
    let requested_lower = req.target_client_name.trim().to_ascii_lowercase();
    let target_client = if requested_lower.is_empty() {
        clients
            .iter()
            .find(|c| c.access_level == AccessLevel::FullControl)
            .cloned()
    } else {
        clients
            .iter()
            .find(|c| {
                c.access_level == AccessLevel::FullControl
                    && c.client_name.trim().to_ascii_lowercase() == requested_lower
            })
            .cloned()
    };

    let Some(target_client) = target_client else {
        let err_msg = if requested_lower.is_empty() {
            crate::i18n::pick(
                "Nessun dispositivo connesso disponibile per l'invio file",
                "No connected full-control device available for file transfer",
            )
            .to_owned()
        } else {
            crate::i18n::pick(
                "Dispositivo destinatario non connesso o in sola lettura",
                "Target device is no longer connected or is view-only",
            )
            .to_owned()
        };
        let _ = service::write_host_file_push_status(
            &config_dir,
            &service::HostFilePushStatus {
                active: false,
                target_client_name: req.target_client_name,
                root_name: String::new(),
                bytes_sent: 0,
                total_bytes: 0,
                files_done: 0,
                total_files: 0,
                finished: true,
                error: Some(err_msg),
            },
        );
        return;
    };

    let target_name = target_client.client_name.clone();
    let target_client_id = target_client.client_id;
    let transfer_id_num = generate_transfer_id();
    let transfer_id_str = format!("hpush-{transfer_id_num:016x}");
    let cancel_flag = Arc::new(AtomicBool::new(false));

    {
        let Ok(mut guard) = active_slot.lock() else {
            return;
        };
        if guard.is_some() {
            let _ = service::write_host_file_push_status(
                &config_dir,
                &service::HostFilePushStatus {
                    active: false,
                    target_client_name: target_name,
                    root_name: String::new(),
                    bytes_sent: 0,
                    total_bytes: 0,
                    files_done: 0,
                    total_files: 0,
                    finished: true,
                    error: Some(
                        crate::i18n::pick(
                            "Un altro trasferimento file è già in corso",
                            "Another file transfer is already in progress",
                        )
                        .to_owned(),
                    ),
                },
            );
            return;
        }
        *guard = Some((transfer_id_str.clone(), Arc::clone(&cancel_flag)));
    }
    let _slot_guard = ActiveHostFilePushSlotGuard {
        slot: Arc::clone(&active_slot),
        transfer_id: transfer_id_str.clone(),
    };

    // Consume any stale cancel signal before starting the new transfer.
    service::reset_host_file_push_cancel();

    let fs_scope: Arc<dyn FsSecurityScope> = Arc::new(HostFilePushFsScope);
    let scan_scope = Arc::clone(&fs_scope);
    let raw_paths_for_scan = req.paths.clone();
    let scan_res = tokio::task::spawn_blocking(move || {
        let _guard = scan_scope.enter()?;
        let validated_paths = validate_safe_drop_paths(&raw_paths_for_scan)?;
        for p in &validated_paths {
            if file_sync_host::is_forbidden_nested_browse_or_pull_path(p)
                || is_forbidden_sensitive_transfer_path(p)
            {
                return Err(FileSyncError::InvalidPath {
                    path: p.to_string_lossy().into_owned(),
                    reason: "protected system, Velox, or credential path disallowed",
                });
            }
        }
        let path_filter: PathAllowFilter = Arc::new(|p: &Path| {
            !file_sync_host::is_forbidden_nested_browse_or_pull_path(p)
                && !is_forbidden_sensitive_transfer_path(p)
        });
        scan_paths_for_transfer_with_filter(&validated_paths, true, Some(&path_filter))
    })
    .await;

    let bundle = match scan_res {
        Ok(Ok(b)) if !b.files.is_empty() => b,
        Ok(Ok(_)) => {
            let _ = service::write_host_file_push_status(
                &config_dir,
                &service::HostFilePushStatus {
                    active: false,
                    target_client_name: target_name,
                    root_name: String::new(),
                    bytes_sent: 0,
                    total_bytes: 0,
                    files_done: 0,
                    total_files: 0,
                    finished: true,
                    error: Some(
                        crate::i18n::pick(
                            "Nessun file valido trovato nei percorsi selezionati",
                            "No valid files found in the selected paths",
                        )
                        .to_owned(),
                    ),
                },
            );
            return;
        }
        Ok(Err(err)) => {
            let err_msg = match err {
                FileSyncError::InvalidPath { .. } => crate::i18n::pick(
                    "Percorso non valido o protetto",
                    "Invalid or protected path",
                )
                .to_owned(),
                other => crate::i18n::pick(
                    format!("Errore scansione file: {other}"),
                    format!("File scan error: {other}"),
                ),
            };
            let _ = service::write_host_file_push_status(
                &config_dir,
                &service::HostFilePushStatus {
                    active: false,
                    target_client_name: target_name,
                    root_name: String::new(),
                    bytes_sent: 0,
                    total_bytes: 0,
                    files_done: 0,
                    total_files: 0,
                    finished: true,
                    error: Some(err_msg),
                },
            );
            return;
        }
        Err(_) => {
            let _ = service::write_host_file_push_status(
                &config_dir,
                &service::HostFilePushStatus {
                    active: false,
                    target_client_name: target_name,
                    root_name: String::new(),
                    bytes_sent: 0,
                    total_bytes: 0,
                    files_done: 0,
                    total_files: 0,
                    finished: true,
                    error: Some(
                        crate::i18n::pick("Scansione file interrotta", "File scan interrupted")
                            .to_owned(),
                    ),
                },
            );
            return;
        }
    };

    let total_files = u32::try_from(bundle.files.len()).unwrap_or(u32::MAX);
    let total_bytes = bundle.total_bytes;
    let safe_root_name = sanitize_aether_root_name(&bundle.root_name);

    let _ = service::write_host_file_push_status(
        &config_dir,
        &service::HostFilePushStatus {
            active: true,
            target_client_name: target_name.clone(),
            root_name: bundle.root_name.clone(),
            bytes_sent: 0,
            total_bytes,
            files_done: 0,
            total_files,
            finished: false,
            error: None,
        },
    );

    let offer_ctrl = AetherFileTransferControl {
        schema_version: AETHER_CONTROL_SCHEMA_VERSION,
        transfer_id: transfer_id_str.clone(),
        action: AetherFileTransferAction::Offer,
        root_name: safe_root_name.clone(),
        total_files,
        total_bytes,
        transferred_bytes: 0,
        sha256_hex: None,
    };
    let _ = server
        .send_file_transfer_v2(offer_ctrl, Some(target_client_id))
        .await;

    let (send, recv) = match server.open_file_transfer_stream_to(target_client_id).await {
        Ok(pair) => pair,
        Err(err) => {
            let cancel_ctrl = AetherFileTransferControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                transfer_id: transfer_id_str.clone(),
                action: AetherFileTransferAction::Cancel,
                root_name: safe_root_name,
                total_files,
                total_bytes,
                transferred_bytes: 0,
                sha256_hex: None,
            };
            let _ = server
                .send_file_transfer_v2(cancel_ctrl, Some(target_client_id))
                .await;
            let _ = service::write_host_file_push_status(
                &config_dir,
                &service::HostFilePushStatus {
                    active: false,
                    target_client_name: target_name,
                    root_name: bundle.root_name,
                    bytes_sent: 0,
                    total_bytes,
                    files_done: 0,
                    total_files,
                    finished: true,
                    error: Some(crate::i18n::pick(
                        format!("Canale file non disponibile: {err}"),
                        format!("File transfer stream unavailable: {err}"),
                    )),
                },
            );
            return;
        }
    };

    // Lightweight watcher propagating shutdown or Dashboard cancel events into `cancel_flag`.
    let watcher_cancel = Arc::clone(&cancel_flag);
    let watcher_shutdown = Arc::clone(&shutdown);
    let cancel_watcher = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(50));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !watcher_cancel.load(Ordering::Acquire) {
            tick.tick().await;
            if watcher_shutdown.load(Ordering::Relaxed) || service::poll_host_file_push_cancel() {
                watcher_cancel.store(true, Ordering::SeqCst);
                break;
            }
        }
    });

    let prog_dir = config_dir.clone();
    let prog_target = target_name.clone();
    let prog_root = bundle.root_name.clone();
    let prog_safe_root = safe_root_name.clone();
    let prog_tid = transfer_id_str.clone();
    let prog_server = Arc::clone(&server);
    let prog_rt = tokio::runtime::Handle::current();
    let last_bytes_sent = Arc::new(AtomicU64::new(0));
    let last_files_done = Arc::new(AtomicU32::new(0));
    let cb_bytes_sent = Arc::clone(&last_bytes_sent);
    let cb_files_done = Arc::clone(&last_files_done);
    let last_prog_emit = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));
    let progress_cb: velox_core::file_sync::ProgressCallback = Arc::new(
        move |prog: FileTransferProgress| {
            let clamped_bytes = if total_bytes > 0 {
                prog.bytes_done.min(total_bytes)
            } else {
                prog.bytes_done
            };
            let clamped_files = prog.files_done.min(total_files);
            cb_bytes_sent.store(clamped_bytes, Ordering::Relaxed);
            cb_files_done.store(clamped_files, Ordering::Relaxed);

            let should_emit = prog.finished
                || clamped_files == total_files
                || last_prog_emit.lock().ok().is_some_and(|mut ts| {
                    if ts.elapsed() >= Duration::from_millis(150) {
                        *ts = Instant::now();
                        true
                    } else {
                        false
                    }
                });
            if !should_emit {
                return;
            }
            let _ = service::write_host_file_push_status(
                &prog_dir,
                &service::HostFilePushStatus {
                    active: !prog.finished,
                    target_client_name: prog_target.clone(),
                    root_name: prog_root.clone(),
                    bytes_sent: clamped_bytes,
                    total_bytes,
                    files_done: clamped_files,
                    total_files,
                    finished: prog.finished,
                    error: prog.error.clone(),
                },
            );
            if !prog.finished {
                let ctrl = AetherFileTransferControl {
                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                    transfer_id: prog_tid.clone(),
                    action: AetherFileTransferAction::Progress,
                    root_name: prog_safe_root.clone(),
                    total_files,
                    total_bytes,
                    transferred_bytes: clamped_bytes,
                    sha256_hex: None,
                };
                let srv = Arc::clone(&prog_server);
                prog_rt.spawn(async move {
                    let _ = srv.send_file_transfer_v2(ctrl, Some(target_client_id)).await;
                });
            }
        },
    );

    let push_res = match send_push_stream_with_scope(
        send,
        recv,
        transfer_id_num,
        &bundle,
        true,
        false,
        Some(Arc::clone(&cancel_flag)),
        Some(Arc::clone(&progress_cb)),
        Some(Arc::clone(&fs_scope)),
    )
    .await
    {
        Err(FileSyncError::ResumeHandshakeUnsupported)
            if !cancel_flag.load(Ordering::Acquire) && !shutdown.load(Ordering::Relaxed) =>
        {
            match server.open_file_transfer_stream_to(target_client_id).await {
                Ok((legacy_send, legacy_recv)) => {
                    send_push_stream_legacy(
                        legacy_send,
                        legacy_recv,
                        transfer_id_num,
                        &bundle,
                        true,
                        false,
                        Some(Arc::clone(&cancel_flag)),
                        Some(Arc::clone(&progress_cb)),
                        Some(Arc::clone(&fs_scope)),
                    )
                    .await
                }
                Err(stream_err) => Err(FileSyncError::Io(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    stream_err.to_string(),
                ))),
            }
        }
        other => other,
    };

    cancel_watcher.abort();

    match push_res {
        Ok(_ack) => {
            let _ = service::write_host_file_push_status(
                &config_dir,
                &service::HostFilePushStatus {
                    active: false,
                    target_client_name: target_name,
                    root_name: bundle.root_name,
                    bytes_sent: total_bytes,
                    total_bytes,
                    files_done: total_files,
                    total_files,
                    finished: true,
                    error: None,
                },
            );
            let done_ctrl = AetherFileTransferControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                transfer_id: transfer_id_str,
                action: AetherFileTransferAction::Completed,
                root_name: safe_root_name,
                total_files,
                total_bytes,
                transferred_bytes: total_bytes,
                sha256_hex: None,
            };
            let _ = server
                .send_file_transfer_v2(done_ctrl, Some(target_client_id))
                .await;
            tracing::info!(
                transfer_id = transfer_id_num,
                files = total_files,
                total_bytes,
                "Dashboard host-to-client file push completed"
            );
        }
        Err(err) => {
            let cancelled =
                matches!(err, FileSyncError::Cancelled) || cancel_flag.load(Ordering::Acquire);
            let err_text = if cancelled {
                crate::i18n::pick("Trasferimento annullato", "Transfer cancelled").to_owned()
            } else {
                crate::i18n::pick(
                    format!("Trasferimento fallito: {err}"),
                    format!("Transfer failed: {err}"),
                )
            };
            let sent_so_far = last_bytes_sent.load(Ordering::Relaxed).min(total_bytes);
            let files_so_far = last_files_done.load(Ordering::Relaxed).min(total_files);
            let _ = service::write_host_file_push_status(
                &config_dir,
                &service::HostFilePushStatus {
                    active: false,
                    target_client_name: target_name,
                    root_name: bundle.root_name,
                    bytes_sent: sent_so_far,
                    total_bytes,
                    files_done: files_so_far,
                    total_files,
                    finished: true,
                    error: Some(err_text),
                },
            );
            let cancel_ctrl = AetherFileTransferControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                transfer_id: transfer_id_str,
                action: AetherFileTransferAction::Cancel,
                root_name: safe_root_name,
                total_files,
                total_bytes,
                transferred_bytes: sent_so_far,
                sha256_hex: None,
            };
            let _ = server
                .send_file_transfer_v2(cancel_ctrl, Some(target_client_id))
                .await;
            tracing::warn!(
                transfer_id = transfer_id_num,
                cancelled,
                error = %err,
                "Dashboard host-to-client file push ended unsuccessfully"
            );
        }
    }
}

fn spawn_nat_upnp_thread(cfg: NatUpnpTaskConfig) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("velox-nat-upnp".to_owned())
        .spawn(move || {
            let NatUpnpTaskConfig {
                host_port,
                initial_lan_ip,
                network_snapshot,
                upnp_active,
                live_status_dirty,
                shutdown,
                notify_ui,
            } = cfg;
            let mut active_mapping: Option<UpnpMapping> = None;

            loop {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }

                let lan_ip = discover_local_lan_ips()
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| initial_lan_ip.clone());

                let mut mapped_port = host_port;
                let mut ext_ip_from_upnp: Option<String> = None;
                let mut mapped_ok = false;

                match try_upnp_map_udp_port(
                    &lan_ip,
                    host_port,
                    host_port,
                    UPNP_LEASE_SECS,
                    Duration::from_secs(2),
                ) {
                    Ok(mapping) => {
                        tracing::info!(
                            external_port = mapping.external_port,
                            internal = %format!("{}:{}", mapping.internal_ip, mapping.internal_port),
                            external_ip = %mapping.external_ip.as_deref().unwrap_or("unknown"),
                            "UPnP IGD UDP port mapping active"
                        );
                        mapped_port = mapping.external_port;
                        ext_ip_from_upnp = mapping.external_ip.clone();
                        active_mapping = Some(mapping);
                        mapped_ok = true;
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "UPnP IGD UDP port mapping unavailable");
                        active_mapping = None;
                    }
                }

                upnp_active.store(mapped_ok, Ordering::Release);

                let discovered_public = if let Some(ref ext_ip) = ext_ip_from_upnp {
                    if let Ok(ip) = ext_ip.parse::<IpAddr>() {
                        Some(SocketAddr::new(ip, mapped_port).to_string())
                    } else {
                        Some(format!("{ext_ip}:{mapped_port}"))
                    }
                } else if !shutdown.load(Ordering::Relaxed) {
                    match discover_public_endpoint_stun(None, Duration::from_secs(2)) {
                        Ok(stun_addr) => {
                            let ep = SocketAddr::new(stun_addr.ip(), mapped_port).to_string();
                            tracing::info!(
                                public_endpoint = %ep,
                                upnp_active = mapped_ok,
                                "discovered public endpoint via STUN"
                            );
                            Some(ep)
                        }
                        Err(err) => {
                            tracing::debug!(error = %err, "STUN public endpoint discovery unavailable");
                            None
                        }
                    }
                } else {
                    None
                };

                let changed = if let Ok(mut snap) = network_snapshot.lock() {
                    let prev_ep = snap.public_endpoint.clone();
                    let prev_upnp = snap.upnp_active;
                    snap.lan_ip = lan_ip;
                    snap.upnp_active = mapped_ok;
                    if discovered_public.is_some() {
                        snap.public_endpoint = discovered_public;
                    }
                    snap.public_endpoint != prev_ep || snap.upnp_active != prev_upnp
                } else {
                    false
                };

                if changed {
                    live_status_dirty.store(true, Ordering::Release);
                    notify_ui();
                }

                let renew_deadline = Instant::now() + UPNP_RENEW_INTERVAL;
                while Instant::now() < renew_deadline && !shutdown.load(Ordering::Relaxed) {
                    let remaining = renew_deadline.saturating_duration_since(Instant::now());
                    std::thread::sleep(remaining.min(Duration::from_millis(250)));
                }
            }

            if let Some(ref mapping) = active_mapping {
                match try_upnp_unmap_udp_port(mapping, Duration::from_millis(800)) {
                    Ok(()) => tracing::info!(
                        external_port = mapping.external_port,
                        "UPnP IGD UDP port mapping removed on shutdown"
                    ),
                    Err(err) => tracing::debug!(
                        error = %err,
                        "best-effort UPnP unmap on shutdown did not complete"
                    ),
                }
            }
        })
        .ok()
}

fn update_signaling_status_state(
    network_snapshot: &Arc<Mutex<HostNetworkSnapshot>>,
    live_status_dirty: &Arc<AtomicBool>,
    notify_ui: &Arc<dyn Fn() + Send + Sync>,
    status: &str,
    observed_public_ep: Option<String>,
) {
    let changed = if let Ok(mut snap) = network_snapshot.lock() {
        let mut diff = false;
        if snap.signaling_status != status {
            snap.signaling_status = status.to_owned();
            diff = true;
        }
        if snap.public_endpoint.is_none() {
            if let Some(ep) = observed_public_ep {
                snap.public_endpoint = Some(ep);
                diff = true;
            }
        }
        diff
    } else {
        false
    };
    if changed {
        live_status_dirty.store(true, Ordering::Release);
        notify_ui();
    }
}

/// Derives a deterministic, secret-backed 16-byte signaling auth token from `host_key.der`
/// (`SHA-256(host_key_der || b":velox-sig-auth-v1")[..16]`) so this host can seamlessly reclaim
/// its `Username#12345` tag across restarts while preventing hijacking by third parties.
/// Falls back to a random token only if `host_key.der` cannot be read or hashes to all zeros.
fn derive_persistent_signaling_auth_token(
    id_dir: &Path,
) -> Result<[u8; SIGNAL_AUTH_TOKEN_LEN], velox_signaling::protocol::SignalingError> {
    if let Ok(key_der) = std::fs::read(id_dir.join("host_key.der")) {
        if !key_der.is_empty() {
            let mut hasher = Sha256::new();
            hasher.update(&key_der);
            hasher.update(b":velox-sig-auth-v1");
            let digest = hasher.finalize();
            let mut token = [0u8; SIGNAL_AUTH_TOKEN_LEN];
            token.copy_from_slice(&digest[..SIGNAL_AUTH_TOKEN_LEN]);
            if token.iter().any(|&b| b != 0) {
                return Ok(token);
            }
        }
    }
    generate_auth_token()
}

struct SignalingTaskConfig {
    server: Arc<QuicHostServer>,
    signaling_rx: Option<mpsc::Receiver<(SocketAddr, Vec<u8>)>>,
    velox_id: String,
    auth_token: [u8; SIGNAL_AUTH_TOKEN_LEN],
    user_tag: Arc<RwLock<Option<String>>>,
    settings_path: PathBuf,
    host_port: u16,
    signaling_server_cfg: Arc<Mutex<Option<String>>>,
    network_snapshot: Arc<Mutex<HostNetworkSnapshot>>,
    live_status_dirty: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    notify_ui: Arc<dyn Fn() + Send + Sync>,
}

fn spawn_signaling_task(cfg: SignalingTaskConfig) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let SignalingTaskConfig {
            server,
            signaling_rx,
            velox_id,
            auth_token,
            user_tag,
            settings_path,
            host_port,
            signaling_server_cfg,
            network_snapshot,
            live_status_dirty,
            shutdown,
            notify_ui,
        } = cfg;
        let Some(mut signaling_rx) = signaling_rx else {
            tracing::warn!("QuicHostServer signaling mux channel unavailable");
            return;
        };

        while !shutdown.load(Ordering::Relaxed) {
            let current_cfg = signaling_server_cfg.lock().ok().and_then(|g| g.clone());
            let Some(sig_addr_str) = current_cfg else {
                server.set_signaling_peer(None);
                update_signaling_status_state(
                    &network_snapshot,
                    &live_status_dirty,
                    &notify_ui,
                    "",
                    None,
                );
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            };

            if !server.is_accepting_connections() {
                server.set_signaling_peer(None);
                update_signaling_status_state(
                    &network_snapshot,
                    &live_status_dirty,
                    &notify_ui,
                    "Offline",
                    None,
                );
                tokio::select! {
                    maybe_pkt = signaling_rx.recv() => {
                        if maybe_pkt.is_none() {
                            return;
                        }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
                continue;
            }

            let server_is_v6 = server.local_addr().is_ipv6();
            let resolved = match tokio::net::lookup_host(sig_addr_str.as_str()).await {
                Ok(addrs) => {
                    let mut chosen: Option<SocketAddr> = None;
                    for addr in addrs {
                        if (!addr.is_ipv6() || server_is_v6)
                            && (chosen.is_none() || addr.is_ipv4())
                        {
                            chosen = Some(addr);
                            if addr.is_ipv4() {
                                break;
                            }
                        }
                    }
                    chosen
                }
                Err(err) => {
                    tracing::debug!(
                        server = %sig_addr_str,
                        error = %err,
                        "failed to resolve velox-signaling server"
                    );
                    None
                }
            };

            let Some(server_addr) = resolved else {
                server.set_signaling_peer(None);
                update_signaling_status_state(
                    &network_snapshot,
                    &live_status_dirty,
                    &notify_ui,
                    "Offline",
                    None,
                );
                for _ in 0..20 {
                    if shutdown.load(Ordering::Relaxed) {
                        return;
                    }
                    if signaling_server_cfg
                        .lock()
                        .ok()
                        .and_then(|g| g.clone())
                        .as_deref()
                        != Some(sig_addr_str.as_str())
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                continue;
            };

            // Route signaling datagrams from `server_addr` through the SAME UDP 47984 socket
            // owned by `QuicHostServer` so NAT mappings and UDP hole-punching share port 47984!
            server.set_signaling_peer(Some(server_addr));

            while !shutdown.load(Ordering::Relaxed) {
                if signaling_server_cfg
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .as_deref()
                    != Some(sig_addr_str.as_str())
                {
                    break;
                }
                if !server.is_accepting_connections() {
                    server.set_signaling_peer(None);
                    update_signaling_status_state(
                        &network_snapshot,
                        &live_status_dirty,
                        &notify_ui,
                        "Offline",
                        None,
                    );
                    break;
                }

                let lan_ip = network_snapshot
                    .lock()
                    .ok()
                    .map(|s| s.lan_ip.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| Ipv4Addr::LOCALHOST.to_string());
                let local_ip: IpAddr = lan_ip
                    .parse()
                    .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
                let local_quic_addr = SocketAddr::new(local_ip, host_port);

                let current_tag_snapshot = user_tag.read().ok().and_then(|g| g.clone());
                let sent_register_tag = current_tag_snapshot.is_some();
                let register_msg = match current_tag_snapshot.as_ref() {
                    Some(tag) => SignalMessage::RegisterTag {
                        peer_id: velox_id.clone(),
                        user_tag: tag.clone(),
                        local_addr: local_quic_addr,
                        auth_token,
                    },
                    None => SignalMessage::Register {
                        peer_id: velox_id.clone(),
                        local_addr: local_quic_addr,
                        auth_token,
                    },
                };
                let Ok(reg_bytes) = encode_signal(&register_msg) else {
                    tracing::warn!("failed to encode velox-signaling Register message");
                    break;
                };
                if let Err(err) = server.send_raw_udp(server_addr, &reg_bytes) {
                    tracing::debug!(
                        server = %sig_addr_str,
                        error = %err,
                        "velox-signaling raw UDP register send failed"
                    );
                    update_signaling_status_state(
                        &network_snapshot,
                        &live_status_dirty,
                        &notify_ui,
                        "Offline",
                        None,
                    );
                    for _ in 0..40 {
                        if shutdown.load(Ordering::Relaxed) {
                            server.set_signaling_peer(None);
                            return;
                        }
                        if signaling_server_cfg
                            .lock()
                            .ok()
                            .and_then(|g| g.clone())
                            .as_deref()
                            != Some(sig_addr_str.as_str())
                            || !server.is_accepting_connections()
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    continue;
                }

                let mut registered_ok = false;
                let mut fallback_legacy_sent = false;
                let mut active_registered_tag = current_tag_snapshot;
                let fallback_deadline = Instant::now() + Duration::from_millis(1500);
                let reg_deadline = Instant::now() + Duration::from_secs(4);
                let next_reg = Instant::now() + SIGNALING_REGISTER_INTERVAL;

                while Instant::now() < next_reg && !shutdown.load(Ordering::Relaxed) {
                    if signaling_server_cfg
                        .lock()
                        .ok()
                        .and_then(|g| g.clone())
                        .as_deref()
                        != Some(sig_addr_str.as_str())
                    {
                        break;
                    }
                    if !server.is_accepting_connections() {
                        break;
                    }
                    // Immediately re-register if the user renamed their `Username#12345` tag.
                    if user_tag.read().ok().and_then(|g| g.clone()) != active_registered_tag {
                        break;
                    }

                    let tick_wait = next_reg
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(250));
                    if tick_wait.is_zero() {
                        break;
                    }

                    tokio::select! {
                        maybe_pkt = signaling_rx.recv() => {
                            let Some((src, data)) = maybe_pkt else {
                                server.set_signaling_peer(None);
                                return;
                            };
                            if src != server_addr {
                                continue;
                            }
                            match decode_signal(&data) {
                                Ok(SignalMessage::TagRegistered {
                                    peer_id,
                                    user_tag: assigned_tag,
                                    observed_addr,
                                    ..
                                }) if peer_id == velox_id => {
                                    registered_ok = true;
                                    if active_registered_tag.as_deref() != Some(assigned_tag.as_str()) {
                                        tracing::info!(
                                            previous = %active_registered_tag.as_deref().unwrap_or("none"),
                                            assigned = %assigned_tag,
                                            "velox-signaling resolved global user_tag collision; adopting assigned tag"
                                        );
                                        let mut updated_settings = VeloxSettings::load(&settings_path);
                                        if updated_settings.adopt_server_assigned_tag(&assigned_tag) {
                                            if let Err(err) = updated_settings.save_atomic(&settings_path) {
                                                tracing::warn!(error = %err, "failed to persist server-assigned user_tag");
                                            } else {
                                                apply_shared_read_acl_if_needed(&settings_path);
                                            }
                                        }
                                        if let Ok(mut slot) = user_tag.write() {
                                            *slot = Some(assigned_tag.clone());
                                        }
                                        active_registered_tag = Some(assigned_tag);
                                        live_status_dirty.store(true, Ordering::Release);
                                        notify_ui();
                                    }
                                    let fallback_pub = (!observed_addr.ip().is_unspecified()
                                        && !observed_addr.ip().is_loopback())
                                    .then(|| observed_addr.to_string());
                                    update_signaling_status_state(
                                        &network_snapshot,
                                        &live_status_dirty,
                                        &notify_ui,
                                        "Online P2P",
                                        fallback_pub,
                                    );
                                }
                                Ok(SignalMessage::Registered { peer_id, observed_addr, .. })
                                    if peer_id == velox_id =>
                                {
                                    registered_ok = true;
                                    let fallback_pub = (!observed_addr.ip().is_unspecified()
                                        && !observed_addr.ip().is_loopback())
                                    .then(|| observed_addr.to_string());
                                    update_signaling_status_state(
                                        &network_snapshot,
                                        &live_status_dirty,
                                        &notify_ui,
                                        "Online P2P",
                                        fallback_pub,
                                    );
                                }
                                Ok(SignalMessage::PunchNotify {
                                    from_peer_id,
                                    from_public_addr,
                                    from_local_addr,
                                }) => {
                                    if !server.is_accepting_connections() {
                                        tracing::debug!(
                                            from_peer = %from_peer_id,
                                            "ignoring PunchNotify while host_accepting_connections is false"
                                        );
                                        continue;
                                    }
                                    tracing::info!(
                                        from_peer = %from_peer_id,
                                        from_public = %from_public_addr,
                                        from_local = %from_local_addr,
                                        host_port,
                                        "received PunchNotify on QUIC mux socket; punching UDP port"
                                    );
                                    for idx in 0..4u8 {
                                        if !server.is_accepting_connections() {
                                            break;
                                        }
                                        if !from_public_addr.is_ipv6() || server_is_v6 {
                                            let _ = server.send_raw_udp(
                                                from_public_addr,
                                                PUNCH_DATAGRAM_MAGIC,
                                            );
                                        }
                                        if idx < 2
                                            && from_local_addr != from_public_addr
                                            && from_local_addr.port() != 0
                                            && (!from_local_addr.is_ipv6() || server_is_v6)
                                        {
                                            let _ = server.send_raw_udp(
                                                from_local_addr,
                                                PUNCH_DATAGRAM_MAGIC,
                                            );
                                        }
                                        if idx < 3 && !shutdown.load(Ordering::Relaxed) {
                                            tokio::time::sleep(Duration::from_millis(30)).await;
                                        }
                                    }
                                }
                                Ok(SignalMessage::Error { message }) => {
                                    if sent_register_tag
                                        && !registered_ok
                                        && !fallback_legacy_sent
                                        && server.is_accepting_connections()
                                    {
                                        tracing::debug!(
                                            server = %sig_addr_str,
                                            error = %message,
                                            "RegisterTag rejected by signaling server; falling back to legacy Register"
                                        );
                                        let legacy_msg = SignalMessage::Register {
                                            peer_id: velox_id.clone(),
                                            local_addr: local_quic_addr,
                                            auth_token,
                                        };
                                        if let Ok(bytes) = encode_signal(&legacy_msg) {
                                            let _ = server.send_raw_udp(server_addr, &bytes);
                                        }
                                        fallback_legacy_sent = true;
                                    } else {
                                        tracing::debug!(
                                            server = %sig_addr_str,
                                            error = %message,
                                            "velox-signaling server error"
                                        );
                                        update_signaling_status_state(
                                            &network_snapshot,
                                            &live_status_dirty,
                                            &notify_ui,
                                            "Offline",
                                            None,
                                        );
                                    }
                                }
                                _ => {}
                            }
                        }
                        _ = tokio::time::sleep(tick_wait) => {
                            if sent_register_tag
                                && !registered_ok
                                && !fallback_legacy_sent
                                && server.is_accepting_connections()
                                && Instant::now() >= fallback_deadline
                            {
                                tracing::debug!(
                                    server = %sig_addr_str,
                                    "no TagRegistered reply within 1.5s; falling back to legacy Register"
                                );
                                let legacy_msg = SignalMessage::Register {
                                    peer_id: velox_id.clone(),
                                    local_addr: local_quic_addr,
                                    auth_token,
                                };
                                if let Ok(bytes) = encode_signal(&legacy_msg) {
                                    let _ = server.send_raw_udp(server_addr, &bytes);
                                }
                                fallback_legacy_sent = true;
                            } else if !registered_ok && Instant::now() >= reg_deadline {
                                update_signaling_status_state(
                                    &network_snapshot,
                                    &live_status_dirty,
                                    &notify_ui,
                                    "Offline",
                                    None,
                                );
                                // Back off briefly before next registration attempt.
                                for _ in 0..24 {
                                    if shutdown.load(Ordering::Relaxed) {
                                        server.set_signaling_peer(None);
                                        return;
                                    }
                                    if signaling_server_cfg
                                        .lock()
                                        .ok()
                                        .and_then(|g| g.clone())
                                        .as_deref()
                                        != Some(sig_addr_str.as_str())
                                        || !server.is_accepting_connections()
                                    {
                                        break;
                                    }
                                    tokio::time::sleep(Duration::from_millis(250)).await;
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
        server.set_signaling_peer(None);
    })
}

const CLOUD_REGISTER_INTERVAL: Duration = Duration::from_secs(25);
const CLOUD_STUN_INTERVAL: Duration = Duration::from_secs(45);
const CLOUD_INBOX_POLL_INTERVAL: Duration = Duration::from_millis(1_500);
const CLOUD_CONNECT_CODE_PUBLISH_INTERVAL: Duration = Duration::from_secs(180);
const CLOUD_IPV6_STUN_CACHE_TTL: Duration = Duration::from_secs(60);
const CLOUD_PUNCH_MAX_CLOCK_SKEW_SECS: u64 = 60;
const CLOUD_RECENT_PUNCH_CAP: usize = 64;
const CLOUD_RECENT_WOL_CAP: usize = 128;
const CLOUD_PUNCH_FRESH_STUN_MAX_AGE: Duration = Duration::from_secs(20);
const CLOUD_PUNCH_BG_WAVES: usize = 25;
const CLOUD_PUNCH_BG_INTERVAL: Duration = Duration::from_millis(120);
const MAX_CONCURRENT_BG_PUNCHES: usize = 8;

async fn refresh_cached_ipv6_endpoint(
    server_is_v6: bool,
    host_port: u16,
    cached_pub_v6: &mut Option<String>,
    last_ipv6_stun_at: &mut Option<Instant>,
) {
    if !server_is_v6 || host_port == 0 {
        *cached_pub_v6 = None;
        return;
    }
    if last_ipv6_stun_at.is_some_and(|t| t.elapsed() < CLOUD_IPV6_STUN_CACHE_TTL) {
        return;
    }
    *last_ipv6_stun_at = Some(Instant::now());
    let res = tokio::task::spawn_blocking(move || {
        velox_core::nat::discover_public_ipv6_endpoint_stun(
            velox_core::nat::DEFAULT_STUN_SERVERS,
            Duration::from_millis(900),
        )
    })
    .await;
    match res {
        Ok(Ok(mapped)) => {
            let ep = SocketAddr::new(mapped.ip(), host_port).to_string();
            if cached_pub_v6.as_deref() != Some(ep.as_str()) {
                tracing::info!(
                    public_ipv6_endpoint = %ep,
                    "discovered global IPv6 endpoint via STUN"
                );
            }
            *cached_pub_v6 = Some(ep);
        }
        Ok(Err(err)) => {
            tracing::debug!(
                error = %err,
                "IPv6 STUN endpoint unavailable (IPv4-only network)"
            );
            *cached_pub_v6 = None;
        }
        Err(_) => {}
    }
}

struct CloudSignalingTaskConfig {
    server: Arc<QuicHostServer>,
    stun_rx: Option<mpsc::Receiver<(SocketAddr, Vec<u8>)>>,
    id_dir: PathBuf,
    friends_path: PathBuf,
    friends_store: Arc<RwLock<FriendsStore>>,
    velox_id: String,
    cert_sha256: String,
    user_tag: Arc<RwLock<Option<String>>>,
    device_name: Arc<RwLock<String>>,
    fallback_host_name: String,
    host_port: u16,
    cloud_signaling_url_cfg: Arc<Mutex<Option<String>>>,
    network_snapshot: Arc<Mutex<HostNetworkSnapshot>>,
    live_status_dirty: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    notify_ui: Arc<dyn Fn() + Send + Sync>,
}

fn current_unix_secs_host() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn spawn_cloud_signaling_task(cfg: CloudSignalingTaskConfig) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        use std::collections::{HashSet, VecDeque};
        use velox_core::cloud_signaling::{
            derive_mutual_security_code, normalize_access_code, validate_inbox_pubkey_b64,
            CloudConnectCodePayload, CloudPunchPayload, PendingCloudFriendRequest,
        };
        use velox_core::friends::{format_user_tag, parse_user_tag, FriendAccess, FriendEntry};
        use velox_core::nat::DEFAULT_STUN_SERVERS;
        use velox_core::security::constant_time_eq;
        use velox_core::settings::sanitize_device_name;

        let CloudSignalingTaskConfig {
            server,
            mut stun_rx,
            id_dir,
            friends_path,
            friends_store,
            velox_id,
            cert_sha256,
            user_tag,
            device_name,
            fallback_host_name,
            host_port,
            cloud_signaling_url_cfg,
            network_snapshot,
            live_status_dirty,
            shutdown,
            notify_ui,
        } = cfg;

        let id_dir_init = id_dir.clone();
        let init_res = tokio::task::spawn_blocking(move || {
            let kp = cloud_signaling::load_or_create_inbox_keypair(&id_dir_init)?;
            let tok = cloud_signaling::load_or_create_cloud_owner_token(&id_dir_init)?;
            let existing_pending = service::load_pending_cloud_friend_requests(&id_dir_init);
            Ok::<_, String>((kp, tok, existing_pending))
        })
        .await;

        let (inbox_keypair, owner_token, existing_pending) = match init_res {
            Ok(Ok(triple)) => triple,
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "Global Cloud Signaling identity init failed; disabled");
                return;
            }
            Err(err) => {
                tracing::warn!(error = %err, "Global Cloud Signaling init task failed; disabled");
                return;
            }
        };

        let mut seen_request_ids: HashSet<String> = existing_pending
            .into_iter()
            .map(|r| r.request_id)
            .collect();
        let mut recent_punch_ids: VecDeque<String> = VecDeque::with_capacity(CLOUD_RECENT_PUNCH_CAP);
        let mut recent_wol_ids: VecDeque<String> = VecDeque::with_capacity(CLOUD_RECENT_WOL_CAP);
        let active_bg_punches = Arc::new(AtomicUsize::new(0));

        let mut registered_url: Option<String> = None;
        let mut last_reg_at: Option<Instant> = None;
        let mut last_reg_sig: Option<(String, String, String, bool)> = None;
        let mut last_stun_at: Option<Instant> = None;
        let mut cached_pub_v6: Option<String> = None;
        let mut last_ipv6_stun_at: Option<Instant> = None;
        let mut last_code_pub_at: Option<Instant> = None;
        let mut last_code_pub_sig: Option<String> = None;
        let mut last_poll_at: Option<Instant> = None;

        let server_is_v6 = server.local_addr().is_ipv6();
        let velox_id_upper = velox_id.trim().to_ascii_uppercase();
        let cert_lower = cert_sha256.trim().to_ascii_lowercase();

        let unregister_best_effort = |prev_url: String, vid: String, tok: String| async move {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                tokio::task::spawn_blocking(move || {
                    let _ = cloud_signaling::cloud_unregister(&prev_url, &vid, &tok);
                }),
            )
            .await;
        };

        while !shutdown.load(Ordering::Relaxed) {
            let cloud_url = cloud_signaling_url_cfg.lock().ok().and_then(|g| g.clone());
            let accepting = server.is_accepting_connections();

            let Some(url) = cloud_url else {
                if let Some(prev_url) = registered_url.take() {
                    unregister_best_effort(prev_url, velox_id_upper.clone(), owner_token.clone())
                        .await;
                }
                last_reg_at = None;
                last_reg_sig = None;
                last_code_pub_at = None;
                last_code_pub_sig = None;
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            };

            if registered_url.as_deref() != Some(url.as_str()) {
                if let Some(prev_url) = registered_url.take() {
                    unregister_best_effort(prev_url, velox_id_upper.clone(), owner_token.clone())
                        .await;
                }
                last_reg_at = None;
                last_reg_sig = None;
                last_code_pub_at = None;
                last_code_pub_sig = None;
            }

            // 1. Live STUN on the real active QUIC UDP socket (:47984) at startup and every 45s
            //    (only needed while accepting connections).
            if accepting && last_stun_at.is_none_or(|t| t.elapsed() >= CLOUD_STUN_INTERVAL) {
                last_stun_at = Some(Instant::now());
                if let Some(ref mut rx) = stun_rx {
                    match server
                        .discover_live_stun_endpoint_with_rx(
                            rx,
                            DEFAULT_STUN_SERVERS,
                            Duration::from_secs(2),
                        )
                        .await
                    {
                        Ok(mapped)
                            if !mapped.ip().is_unspecified()
                                && !mapped.ip().is_loopback()
                                && mapped.port() != 0 =>
                        {
                            let pub_str = mapped.to_string();
                            let changed = network_snapshot.lock().is_ok_and(|mut snap| {
                                if snap.public_endpoint.as_deref() != Some(pub_str.as_str()) {
                                    snap.public_endpoint = Some(pub_str.clone());
                                    true
                                } else {
                                    false
                                }
                            });
                            if changed {
                                tracing::info!(
                                    public_endpoint = %pub_str,
                                    "live STUN on active QUIC socket discovered public endpoint"
                                );
                                live_status_dirty.store(true, Ordering::Release);
                                notify_ui();
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::debug!(error = %err, "live STUN on active QUIC socket unavailable");
                        }
                    }
                }
            }

            // 1b. Best-effort global IPv6 STUN discovery (cached 60s) when listening dual-stack.
            if accepting {
                refresh_cached_ipv6_endpoint(
                    server_is_v6,
                    host_port,
                    &mut cached_pub_v6,
                    &mut last_ipv6_stun_at,
                )
                .await;
            }

            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            // 2. Register / heartbeat in Global Cloud Directory (every 25s or on name/tag change).
            let current_tag_opt = user_tag
                .read()
                .ok()
                .and_then(|g| g.clone())
                .and_then(|raw| parse_user_tag(&raw).map(|(u, c)| format_user_tag(&u, &c)));
            let current_name = device_name
                .read()
                .ok()
                .map(|g| sanitize_device_name(&g))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    let s = sanitize_device_name(&fallback_host_name);
                    if s.is_empty() {
                        "Velox PC".to_owned()
                    } else {
                        s
                    }
                });

            if let Some(ref tag_str) = current_tag_opt {
                let reg_sig = (url.clone(), tag_str.clone(), current_name.clone(), accepting);
                let reg_due = last_reg_at.is_none_or(|t| t.elapsed() >= CLOUD_REGISTER_INTERVAL)
                    || last_reg_sig.as_ref() != Some(&reg_sig);
                if reg_due {
                    let u = url.clone();
                    let vid = velox_id_upper.clone();
                    let tag = tag_str.clone();
                    let dname = current_name.clone();
                    let cert = cert_lower.clone();
                    let pubk = inbox_keypair.public_key_b64.clone();
                    let tok = owner_token.clone();
                    let reg_res = tokio::task::spawn_blocking(move || {
                        cloud_signaling::cloud_register(
                            &u, &vid, &tag, &dname, "windows", &cert, &pubk, &tok, accepting,
                        )
                    })
                    .await;
                    match reg_res {
                        Ok(Ok(())) => {
                            registered_url = Some(url.clone());
                            last_reg_at = Some(Instant::now());
                            last_reg_sig = Some(reg_sig);
                        }
                        Ok(Err(err)) => {
                            tracing::debug!(error = %err, "Global Cloud register failed");
                            last_reg_at =
                                Some(Instant::now() - CLOUD_REGISTER_INTERVAL + Duration::from_secs(10));
                        }
                        Err(_) => {
                            last_reg_at =
                                Some(Instant::now() - CLOUD_REGISTER_INTERVAL + Duration::from_secs(10));
                        }
                    }
                }
            }

            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            // 3. Publish active 8-char pairing PIN encrypted with itself so anyone worldwide can
            //    connect by typing the Access Code shown in the QR modal (only while accepting).
            if !accepting {
                last_code_pub_at = None;
                last_code_pub_sig = None;
            } else if registered_url.is_some() {
                if let Some(norm_pin) = normalize_access_code(server.pairing_code()) {
                    let snap = network_snapshot
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let lan_ip = (!snap.lan_ip.trim().is_empty()
                        && snap.lan_ip.trim() != "127.0.0.1")
                        .then(|| snap.lan_ip.trim().to_owned());
                    let cc_payload = CloudConnectCodePayload {
                        velox_id: velox_id_upper.clone(),
                        user_tag: current_tag_opt.clone(),
                        host_name: current_name.clone(),
                        host_os: "windows".to_owned(),
                        cert_sha256: cert_lower.clone(),
                        lan_ip,
                        tailscale_ip: snap.tailscale_ip.clone(),
                        pub_addr: snap.public_endpoint.clone(),
                        pub_v6: cached_pub_v6.clone(),
                        port: host_port,
                        pin: norm_pin.clone(),
                        mac: discovery::discover_primary_lan_mac(),
                    };
                    let code_sig = cc_payload.to_json_string();
                    let code_due = last_code_pub_at
                        .is_none_or(|t| t.elapsed() >= CLOUD_CONNECT_CODE_PUBLISH_INTERVAL)
                        || last_code_pub_sig.as_deref() != Some(code_sig.as_str());
                    if code_due {
                        if let Ok((code_hash, ct)) =
                            cloud_signaling::encrypt_connect_code_payload(&norm_pin, &cc_payload)
                        {
                            let u = url.clone();
                            let vid = velox_id_upper.clone();
                            let tok = owner_token.clone();
                            let pub_res = tokio::task::spawn_blocking(move || {
                                cloud_signaling::cloud_publish_connect_code(
                                    &u, &vid, &tok, &code_hash, &ct,
                                )
                            })
                            .await;
                            match pub_res {
                                Ok(Ok(())) => {
                                    last_code_pub_at = Some(Instant::now());
                                    last_code_pub_sig = Some(code_sig);
                                }
                                Ok(Err(err)) => {
                                    tracing::debug!(error = %err, "Global Cloud connect-code publish failed");
                                    last_code_pub_at = Some(
                                        Instant::now()
                                            - CLOUD_CONNECT_CODE_PUBLISH_INTERVAL
                                            + Duration::from_secs(20),
                                    );
                                }
                                Err(_) => {
                                    last_code_pub_at = Some(
                                        Instant::now()
                                            - CLOUD_CONNECT_CODE_PUBLISH_INTERVAL
                                            + Duration::from_secs(20),
                                    );
                                }
                            }
                        }
                    }
                }
            }

            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            // 4. Poll authenticated Cloud Inbox every 1.5s (friend_requests, friend_responses, punches).
            if registered_url.is_some()
                && last_poll_at.is_none_or(|t| t.elapsed() >= CLOUD_INBOX_POLL_INTERVAL)
            {
                last_poll_at = Some(Instant::now());
                let u = url.clone();
                let vid = velox_id_upper.clone();
                let tok = owner_token.clone();
                let poll_res = tokio::task::spawn_blocking(move || {
                    cloud_signaling::cloud_poll_inbox(&u, &vid, &tok)
                })
                .await;

                if let Ok(Ok(poll)) = poll_res {
                    // 4a. Incoming E2E-encrypted Friend Requests -> persist into pending_friend_requests.json
                    //     (NEVER auto-removed; remain visible in Home banner until user accepts or denies).
                    let mut new_pending: Vec<PendingCloudFriendRequest> = Vec::new();
                    for req in poll.friend_requests {
                        if seen_request_ids.contains(&req.request_id)
                            || req.from_velox_id.eq_ignore_ascii_case(&velox_id_upper)
                        {
                            continue;
                        }
                        let dir_handled = id_dir.clone();
                        let rid_handled = req.request_id.clone();
                        let already_handled = tokio::task::spawn_blocking(move || {
                            service::is_cloud_friend_request_handled(&dir_handled, &rid_handled)
                        })
                        .await
                        .unwrap_or(false);
                        if already_handled {
                            if seen_request_ids.len() >= 256 {
                                seen_request_ids.clear();
                            }
                            seen_request_ids.insert(req.request_id);
                            continue;
                        }
                        let Ok(valid_from_pub) = validate_inbox_pubkey_b64(&req.from_inbox_pubkey)
                        else {
                            continue;
                        };
                        let Ok(decrypted) = cloud_signaling::decrypt_friend_request_payload(
                            &inbox_keypair.private_key_b64,
                            &req.from_velox_id,
                            &velox_id_upper,
                            &req.request_id,
                            &req.encrypted_payload,
                        ) else {
                            tracing::debug!(
                                request_id = %req.request_id,
                                from = %req.from_velox_id,
                                "failed to decrypt incoming cloud friend request"
                            );
                            continue;
                        };

                        let sec_code =
                            derive_mutual_security_code(&req.from_cert_sha256, &cert_lower);
                        let clean_name = {
                            let s = sanitize_device_name(&req.from_name);
                            if s.is_empty() {
                                req.from_tag.clone()
                            } else {
                                s
                            }
                        };
                        let port = if decrypted.port == 0 {
                            velox_core::DEFAULT_PORT
                        } else {
                            decrypted.port
                        };
                        new_pending.push(PendingCloudFriendRequest {
                            request_id: req.request_id.clone(),
                            from_velox_id: req.from_velox_id.trim().to_ascii_uppercase(),
                            from_tag: req.from_tag,
                            from_name: clean_name,
                            from_os: if req.from_os.trim().is_empty() {
                                "unknown".to_owned()
                            } else {
                                req.from_os
                            },
                            from_cert_sha256: req.from_cert_sha256.trim().to_ascii_lowercase(),
                            from_inbox_pubkey: valid_from_pub,
                            security_code: sec_code,
                            proposed_secret: decrypted.proposed_secret,
                            from_lan_ip: decrypted.lan_ip,
                            from_tailscale_ip: decrypted.tailscale_ip,
                            from_pub_addr: decrypted.pub_addr,
                            from_port: port,
                            created_at: req.created_at,
                        });
                        if seen_request_ids.len() >= 256 {
                            seen_request_ids.clear();
                        }
                        seen_request_ids.insert(req.request_id);
                    }

                    if !new_pending.is_empty() {
                        let dir_for_save = id_dir.clone();
                        let save_ok = tokio::task::spawn_blocking(move || {
                            service::with_friends_store_lock(|| {
                                let mut current =
                                    service::load_pending_cloud_friend_requests(&dir_for_save);
                                let mut added = false;
                                for item in new_pending {
                                    if service::is_cloud_friend_request_handled(
                                        &dir_for_save,
                                        &item.request_id,
                                    ) {
                                        continue;
                                    }
                                    if current.iter().any(|p| p.request_id == item.request_id) {
                                        continue;
                                    }
                                    current.retain(|p| {
                                        !p.from_velox_id.eq_ignore_ascii_case(&item.from_velox_id)
                                    });
                                    current.insert(0, item);
                                    added = true;
                                }
                                if added {
                                    service::save_pending_cloud_friend_requests(
                                        &dir_for_save,
                                        &current,
                                    )?;
                                }
                                Ok::<bool, String>(added)
                            })
                        })
                        .await;
                        if matches!(save_ok, Ok(Ok(true))) {
                            tracing::info!("persisted new incoming Global Cloud friend request(s)");
                            live_status_dirty.store(true, Ordering::Release);
                            notify_ui();
                        }
                    }

                    // 4b. Incoming Friend Responses -> auto-save accepted friend into friends.json,
                    //     ack on server, and emit toast so Dashboard refreshes immediately.
                    if !poll.friend_responses.is_empty() {
                        let mut ack_ids: Vec<String> =
                            Vec::with_capacity(poll.friend_responses.len());
                        let mut any_toast = false;

                        for resp in poll.friend_responses {
                            ack_ids.push(resp.request_id.clone());

                            // [B3] Anti-injection: ONLY accept responses for request_ids we actually
                            // sent to this exact host_velox_id (recorded in sent_friend_requests.json).
                            let dir_sent = id_dir.clone();
                            let rid_sent = resp.request_id.clone();
                            let host_vid_sent = resp.host_velox_id.clone();
                            let was_solicited = tokio::task::spawn_blocking(move || {
                                service::consume_sent_cloud_friend_request(
                                    &dir_sent,
                                    &rid_sent,
                                    &host_vid_sent,
                                )
                            })
                            .await
                            .unwrap_or(false);
                            if !was_solicited {
                                tracing::warn!(
                                    request_id = %resp.request_id,
                                    host_velox_id = %resp.host_velox_id,
                                    "discarded unsolicited or mismatched cloud friend_response (anti-injection)"
                                );
                                continue;
                            }

                            let host_label = if !resp.host_tag.trim().is_empty() {
                                resp.host_tag.trim().to_owned()
                            } else if !resp.host_name.trim().is_empty() {
                                resp.host_name.trim().to_owned()
                            } else {
                                resp.host_velox_id.clone()
                            };

                            if resp.accepted {
                                let Ok(decrypted) =
                                    cloud_signaling::decrypt_friend_response_payload(
                                        &inbox_keypair.private_key_b64,
                                        &resp.host_velox_id,
                                        &velox_id_upper,
                                        &resp.request_id,
                                        &resp.encrypted_payload,
                                    )
                                else {
                                    tracing::debug!(
                                        request_id = %resp.request_id,
                                        "failed to decrypt cloud friend response"
                                    );
                                    continue;
                                };

                                let access = FriendAccess::parse_str(&resp.access)
                                    .unwrap_or(FriendAccess::AskApproval);
                                let canonical_tag = parse_user_tag(&resp.host_tag)
                                    .map(|(u, c)| format_user_tag(&u, &c));
                                let clean_name = {
                                    let s = sanitize_device_name(&resp.host_name);
                                    if s.is_empty() {
                                        host_label.clone()
                                    } else {
                                        s
                                    }
                                };
                                let host_vid = resp.host_velox_id.trim().to_ascii_uppercase();
                                let entry_port = if decrypted.port == 0 {
                                    velox_core::DEFAULT_PORT
                                } else {
                                    decrypted.port
                                };
                                let valid_host_pub =
                                    validate_inbox_pubkey_b64(&resp.host_inbox_pubkey).ok();

                                let new_entry = FriendEntry {
                                    velox_id: host_vid.clone(),
                                    user_tag: canonical_tag,
                                    name: clean_name,
                                    cert_sha256: resp.host_cert_sha256.trim().to_ascii_lowercase(),
                                    friend_secret: decrypted.granted_secret,
                                    access,
                                    os: if resp.host_os.trim().is_empty() {
                                        "windows".to_owned()
                                    } else {
                                        resp.host_os.trim().to_ascii_lowercase()
                                    },
                                    port: entry_port,
                                    lan_ip: decrypted.lan_ip,
                                    public_endpoint: decrypted.pub_addr,
                                    tailscale_ip: decrypted.tailscale_ip,
                                    signaling_server: None,
                                    mac_address: decrypted
                                        .mac
                                        .as_deref()
                                        .and_then(velox_core::wol::normalize_mac_address),
                                    inbox_pubkey: valid_host_pub,
                                };

                                let fpath = friends_path.clone();
                                let fstore = Arc::clone(&friends_store);
                                let dir_toast = id_dir.clone();
                                let toast_msg = crate::i18n::pick(
                                    format!(
                                        "{host_label} ha accettato la tua richiesta di amicizia!"
                                    ),
                                    format!("{host_label} accepted your friend request!"),
                                );
                                let save_res = tokio::task::spawn_blocking(move || {
                                    service::with_friends_store_lock(|| {
                                        let mut staged = if fpath.is_file() {
                                            FriendsStore::load(&fpath)
                                        } else {
                                            fstore
                                                .read()
                                                .map(|g| g.clone())
                                                .unwrap_or_default()
                                        };
                                        let mut merged = new_entry;
                                        if let Some(prev) = staged.find_by_id(&merged.velox_id) {
                                            if merged.mac_address.is_none() {
                                                merged.mac_address = prev.mac_address.clone();
                                            }
                                            if merged.signaling_server.is_none() {
                                                merged.signaling_server =
                                                    prev.signaling_server.clone();
                                            }
                                        }
                                        staged.upsert(merged)?;
                                        staged
                                            .save(&fpath)
                                            .map_err(|e| format_config_write_error(&e))?;
                                        apply_shared_secret_acl_if_needed(&fpath);
                                        if let Ok(mut guard) = fstore.write() {
                                            *guard = staged;
                                        }
                                        let _ = service::write_cloud_friend_toast(
                                            &dir_toast, &toast_msg, false,
                                        );
                                        Ok::<(), String>(())
                                    })
                                })
                                .await;
                                if matches!(save_res, Ok(Ok(()))) {
                                    tracing::info!(
                                        host = %host_vid,
                                        "saved accepted Global Cloud friend into friends.json"
                                    );
                                    any_toast = true;
                                }
                            } else {
                                let dir_toast = id_dir.clone();
                                let fpath = friends_path.clone();
                                let fstore = Arc::clone(&friends_store);
                                let host_vid = resp.host_velox_id.trim().to_ascii_uppercase();
                                let toast_msg = crate::i18n::pick(
                                    format!(
                                        "{host_label} ha rifiutato la tua richiesta di amicizia."
                                    ),
                                    format!("{host_label} declined your friend request."),
                                );
                                let _ = tokio::task::spawn_blocking(move || {
                                    let _ = service::with_friends_store_lock(|| {
                                        let mut staged = if fpath.is_file() {
                                            FriendsStore::load(&fpath)
                                        } else {
                                            fstore.read().map(|g| g.clone()).unwrap_or_default()
                                        };
                                        let inv_id = format!(
                                            "INV-{}",
                                            host_vid.strip_prefix("VLX-").unwrap_or(&host_vid)
                                        );
                                        // Only clean up pre-staged INV-* if not already a saved friend.
                                        if staged.find_by_id(&host_vid).is_none()
                                            && staged.remove(&inv_id)
                                        {
                                            let _ = staged.save(&fpath);
                                            apply_shared_secret_acl_if_needed(&fpath);
                                            if let Ok(mut guard) = fstore.write() {
                                                *guard = staged;
                                            }
                                        }
                                        let _ = service::write_cloud_friend_toast(
                                            &dir_toast, &toast_msg, true,
                                        );
                                        Ok::<(), String>(())
                                    });
                                })
                                .await;
                                any_toast = true;
                            }
                        }

                        if !ack_ids.is_empty() {
                            let u = url.clone();
                            let vid = velox_id_upper.clone();
                            let tok = owner_token.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                let _ = cloud_signaling::cloud_ack_responses(
                                    &u, &vid, &tok, &ack_ids,
                                );
                            })
                            .await;
                        }
                        if any_toast {
                            live_status_dirty.store(true, Ordering::Release);
                            notify_ui();
                        }
                    }

                    // 4c. Incoming E2E-encrypted UDP Hole-Punch requests:
                    //     decrypt with matching inbound INV-* secret OR active pairing PIN, verify ±60s
                    //     anti-replay timestamp, validate target IP & lockout, refresh live STUN if stale,
                    //     fire immediate multi-port burst on real QUIC socket (auto allowlisting ONLY
                    //     client_pub.ip() on Stealth Blackhole), reply PunchAck, and spawn 3s simultaneous
                    //     multi-port background punch! Ignored completely while `!accepting`.
                    if accepting && !poll.punches.is_empty() {
                        let now_unix = current_unix_secs_host();
                        let active_pin_norm = normalize_access_code(server.pairing_code());

                        for punch in poll.punches {
                            if recent_punch_ids.iter().any(|id| id == &punch.punch_id) {
                                continue;
                            }
                            let from_vid_upper = punch.from_velox_id.trim().to_ascii_uppercase();
                            let inv_id = format!(
                                "INV-{}",
                                from_vid_upper
                                    .strip_prefix("VLX-")
                                    .unwrap_or(&from_vid_upper)
                            );

                            // [M2] Inbound secrets ONLY: all `INV-*` entries (peer-specific `INV-<suffix>`
                            // first, then guest invites `INV-<random>`, capped at 32) + active PIN.
                            // Outbound `VLX-*` entries are NEVER used to authenticate incoming punches.
                            let mut candidate_secrets: Vec<(String, bool)> = friends_store
                                .read()
                                .map(|store| {
                                    let mut secrets: Vec<(String, bool)> = Vec::new();
                                    for e in store
                                        .entries
                                        .iter()
                                        .filter(|e| e.velox_id.eq_ignore_ascii_case(&inv_id))
                                    {
                                        if secrets.len() >= 32 {
                                            break;
                                        }
                                        secrets.push((e.friend_secret.clone(), false));
                                    }
                                    for e in store.entries.iter().filter(|e| {
                                        e.velox_id.starts_with("INV-")
                                            && !e.velox_id.eq_ignore_ascii_case(&inv_id)
                                    }) {
                                        if secrets.len() >= 32 {
                                            break;
                                        }
                                        secrets.push((e.friend_secret.clone(), false));
                                    }
                                    secrets
                                })
                                .unwrap_or_default();
                            if let Some(ref pin) = active_pin_norm {
                                candidate_secrets.push((pin.clone(), true));
                            }

                            let mut matched: Option<(String, CloudPunchPayload)> = None;
                            for (secret, is_pin) in candidate_secrets {
                                let Ok(payload) = cloud_signaling::decrypt_punch_payload(
                                    &secret,
                                    &from_vid_upper,
                                    &velox_id_upper,
                                    &punch.punch_id,
                                    &punch.encrypted_payload,
                                ) else {
                                    continue;
                                };
                                if is_pin {
                                    let Some(ref expected_pin) = active_pin_norm else {
                                        continue;
                                    };
                                    let Some(provided_pin) = payload
                                        .pin
                                        .as_deref()
                                        .and_then(normalize_access_code)
                                    else {
                                        continue;
                                    };
                                    if !constant_time_eq(
                                        provided_pin.as_bytes(),
                                        expected_pin.as_bytes(),
                                    ) {
                                        continue;
                                    }
                                }
                                matched = Some((secret, payload));
                                break;
                            }

                            let Some((matched_secret, payload)) = matched else {
                                tracing::debug!(
                                    punch_id = %punch.punch_id,
                                    from = %from_vid_upper,
                                    "rejected unauthenticated cloud punch request"
                                );
                                continue;
                            };

                            if now_unix.abs_diff(payload.ts_unix) > CLOUD_PUNCH_MAX_CLOCK_SKEW_SECS
                            {
                                tracing::debug!(
                                    punch_id = %punch.punch_id,
                                    ts_unix = payload.ts_unix,
                                    now_unix,
                                    "rejected stale/replayed cloud punch outside ±60s window"
                                );
                                continue;
                            }

                            if recent_punch_ids.len() >= CLOUD_RECENT_PUNCH_CAP {
                                recent_punch_ids.pop_front();
                            }
                            recent_punch_ids.push_back(punch.punch_id.clone());

                            let client_pub_v4 = payload
                                .pub_addr
                                .as_deref()
                                .and_then(|pub_str| {
                                    match velox_core::cloud_signaling::validate_punch_target_addr(
                                        pub_str,
                                        false,
                                    ) {
                                        Ok(addr) if !addr.is_ipv6() || server_is_v6 => Some(addr),
                                        Ok(_) => None,
                                        Err(err) => {
                                            tracing::warn!(
                                                punch_id = %punch.punch_id,
                                                from = %from_vid_upper,
                                                error = %err,
                                                "rejected invalid cloud punch target address"
                                            );
                                            None
                                        }
                                    }
                                })
                                .filter(|addr| {
                                    if server.is_ip_locked_out(addr.ip()) {
                                        tracing::warn!(
                                            punch_id = %punch.punch_id,
                                            from = %from_vid_upper,
                                            client_ip = %addr.ip(),
                                            "rejected cloud punch from locked-out/blocked IP"
                                        );
                                        false
                                    } else {
                                        true
                                    }
                                });
                            let client_pub_v6 = payload
                                .pub_v6
                                .as_deref()
                                .and_then(|v6_str| {
                                    match velox_core::cloud_signaling::validate_punch_target_addr(
                                        v6_str,
                                        false,
                                    ) {
                                        Ok(addr) if addr.is_ipv6() && server_is_v6 => Some(addr),
                                        Ok(_) => None,
                                        Err(err) => {
                                            tracing::warn!(
                                                punch_id = %punch.punch_id,
                                                from = %from_vid_upper,
                                                error = %err,
                                                "rejected invalid cloud punch IPv6 target address"
                                            );
                                            None
                                        }
                                    }
                                })
                                .filter(|addr| {
                                    if server.is_ip_locked_out(addr.ip()) {
                                        tracing::warn!(
                                            punch_id = %punch.punch_id,
                                            from = %from_vid_upper,
                                            client_ip = %addr.ip(),
                                            "rejected cloud IPv6 punch from locked-out/blocked IP"
                                        );
                                        false
                                    } else {
                                        true
                                    }
                                });

                            let mut punch_targets: Vec<SocketAddr> = Vec::new();
                            let mut punched_ips: Vec<IpAddr> = Vec::new();
                            if let Some(addr) = client_pub_v4 {
                                punched_ips.push(addr.ip());
                                punch_targets.extend(velox_core::nat::punch_neighbor_targets(addr));
                            }
                            if let Some(v6_addr) = client_pub_v6 {
                                if !punched_ips.contains(&v6_addr.ip()) {
                                    punched_ips.push(v6_addr.ip());
                                }
                                if !punch_targets.contains(&v6_addr) {
                                    punch_targets.push(v6_addr);
                                }
                            }
                            if punch_targets.is_empty() {
                                continue;
                            }

                            // 1) Mandatory fresh STUN BEFORE sending punch_ack so the client always
                            //    receives a live, un-expired NAT port mapping.
                            let mut snap = network_snapshot
                                .lock()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            let stun_stale = snap.public_endpoint.is_none()
                                || last_stun_at
                                    .is_none_or(|t| t.elapsed() >= CLOUD_PUNCH_FRESH_STUN_MAX_AGE);
                            if stun_stale {
                                if let Some(ref mut rx) = stun_rx {
                                    if let Ok(mapped) = server
                                        .discover_live_stun_endpoint_with_rx(
                                            rx,
                                            DEFAULT_STUN_SERVERS,
                                            Duration::from_millis(1200),
                                        )
                                        .await
                                    {
                                        if !mapped.ip().is_unspecified()
                                            && !mapped.ip().is_loopback()
                                            && mapped.port() != 0
                                        {
                                            let pub_str = mapped.to_string();
                                            let changed = snap.public_endpoint.as_deref()
                                                != Some(pub_str.as_str());
                                            snap.public_endpoint = Some(pub_str.clone());
                                            if let Ok(mut guard) = network_snapshot.lock() {
                                                guard.public_endpoint = Some(pub_str);
                                            }
                                            last_stun_at = Some(Instant::now());
                                            if changed {
                                                live_status_dirty.store(true, Ordering::Release);
                                                notify_ui();
                                            }
                                        }
                                    }
                                }
                            }
                            refresh_cached_ipv6_endpoint(
                                server_is_v6,
                                host_port,
                                &mut cached_pub_v6,
                                &mut last_ipv6_stun_at,
                            )
                            .await;
                            if !server.is_accepting_connections()
                                || shutdown.load(Ordering::Relaxed)
                            {
                                continue;
                            }

                            // 2) Immediate 2-wave multi-port burst across IPv4 neighbor ports
                            //    (+1..+4 / -1..-2) and global IPv6 target (also allowlists peer
                            //    IPs on the Pre-QUIC Stealth Blackhole via `send_raw_udp`).
                            let initial_client_count = server.connected_client_count().await;
                            tracing::info!(
                                from = %from_vid_upper,
                                client_pub_v4 = ?client_pub_v4,
                                client_pub_v6 = ?client_pub_v6,
                                target_ports = punch_targets.len(),
                                "received authenticated Global Cloud punch; firing multi-port burst + 3s simultaneous punch"
                            );
                            for wave in 0..2u8 {
                                if !server.is_accepting_connections()
                                    || shutdown.load(Ordering::Relaxed)
                                {
                                    break;
                                }
                                for &target in &punch_targets {
                                    let _ = server.send_raw_udp(target, PUNCH_DATAGRAM_MAGIC);
                                }
                                if wave == 0 {
                                    tokio::time::sleep(Duration::from_millis(25)).await;
                                }
                            }
                            if !server.is_accepting_connections()
                                || shutdown.load(Ordering::Relaxed)
                            {
                                continue;
                            }

                            // 3) Post punch_ack immediately with fresh IPv4 and/or IPv6 endpoints.
                            if snap.public_endpoint.is_some() || cached_pub_v6.is_some() {
                                let ack_payload = CloudPunchPayload {
                                    pub_addr: snap.public_endpoint.clone(),
                                    pub_v6: cached_pub_v6.clone(),
                                    lan_ip: (!snap.lan_ip.trim().is_empty()
                                        && snap.lan_ip.trim() != "127.0.0.1")
                                        .then(|| snap.lan_ip.trim().to_owned()),
                                    tailscale_ip: snap.tailscale_ip.clone(),
                                    port: host_port,
                                    ts_unix: current_unix_secs_host(),
                                    pin: None,
                                };
                                if let Ok(ct_ack) = cloud_signaling::encrypt_punch_ack_payload(
                                    &matched_secret,
                                    &velox_id_upper,
                                    &from_vid_upper,
                                    &punch.punch_id,
                                    &ack_payload,
                                ) {
                                    let u = url.clone();
                                    let pid = punch.punch_id.clone();
                                    let vid = velox_id_upper.clone();
                                    let tok = owner_token.clone();
                                    let target = from_vid_upper.clone();
                                    let _ = tokio::task::spawn_blocking(move || {
                                        let _ = cloud_signaling::cloud_send_punch_ack(
                                            &u, &pid, &vid, &tok, &target, &ct_ack,
                                        );
                                    })
                                    .await;
                                }
                            }

                            // 4) Simultaneous background punch: continue firing waves every 120ms
                            //    for 3.0s (25 waves) so packets overlap with the client's QUIC
                            //    handshake after it receives punch_ack 300-700ms later.
                            if active_bg_punches.fetch_add(1, Ordering::AcqRel)
                                < MAX_CONCURRENT_BG_PUNCHES
                            {
                                let bg_server = Arc::clone(&server);
                                let bg_shutdown = Arc::clone(&shutdown);
                                let bg_active = Arc::clone(&active_bg_punches);
                                tokio::spawn(async move {
                                    struct BgPunchGuard(Arc<AtomicUsize>);
                                    impl Drop for BgPunchGuard {
                                        fn drop(&mut self) {
                                            self.0.fetch_sub(1, Ordering::AcqRel);
                                        }
                                    }
                                    let _guard = BgPunchGuard(bg_active);
                                    for wave in 0..CLOUD_PUNCH_BG_WAVES {
                                        if !bg_server.is_accepting_connections()
                                            || bg_shutdown.load(Ordering::Relaxed)
                                            || punched_ips
                                                .iter()
                                                .all(|ip| bg_server.is_ip_locked_out(*ip))
                                            || bg_server.connected_client_count().await
                                                > initial_client_count
                                        {
                                            break;
                                        }
                                        for &target in &punch_targets {
                                            let _ = bg_server
                                                .send_raw_udp(target, PUNCH_DATAGRAM_MAGIC);
                                        }
                                        if wave + 1 < CLOUD_PUNCH_BG_WAVES {
                                            tokio::time::sleep(CLOUD_PUNCH_BG_INTERVAL).await;
                                        }
                                    }
                                });
                            } else {
                                active_bg_punches.fetch_sub(1, Ordering::AcqRel);
                            }
                        }
                    }

                    // 4d. Incoming E2E-encrypted Remote Wake-on-LAN LAN Bridge requests:
                    //     strictly authenticated against inbound `INV-*` friend grants ONLY
                    //     (never unknown peers, never outbound `VLX-*` entries, never pairing PIN),
                    //     deduplicated via `recent_wol_ids` (cap 128), and bounded by ±60s skew.
                    if !poll.wol_requests.is_empty() {
                        let now_unix = current_unix_secs_host();
                        let lan_hint = network_snapshot
                            .lock()
                            .ok()
                            .map(|g| g.lan_ip.trim().to_owned())
                            .filter(|s| !s.is_empty() && s != "127.0.0.1");

                        for wol in poll.wol_requests {
                            if recent_wol_ids.iter().any(|id| id == &wol.wol_id) {
                                continue;
                            }
                            let from_vid_upper = wol.from_velox_id.trim().to_ascii_uppercase();
                            if from_vid_upper.is_empty() || from_vid_upper == velox_id_upper {
                                continue;
                            }
                            let inv_id = format!(
                                "INV-{}",
                                from_vid_upper
                                    .strip_prefix("VLX-")
                                    .unwrap_or(&from_vid_upper)
                            );

                            let candidate_secrets: Vec<String> = friends_store
                                .read()
                                .map(|store| {
                                    let mut secrets: Vec<String> = Vec::new();
                                    for e in store
                                        .entries
                                        .iter()
                                        .filter(|e| e.velox_id.eq_ignore_ascii_case(&inv_id))
                                    {
                                        if secrets.len() >= 32 {
                                            break;
                                        }
                                        secrets.push(e.friend_secret.clone());
                                    }
                                    for e in store.entries.iter().filter(|e| {
                                        e.velox_id.starts_with("INV-")
                                            && !e.velox_id.eq_ignore_ascii_case(&inv_id)
                                    }) {
                                        if secrets.len() >= 32 {
                                            break;
                                        }
                                        secrets.push(e.friend_secret.clone());
                                    }
                                    secrets
                                })
                                .unwrap_or_default();

                            let mut decrypted_payload = None;
                            for secret in candidate_secrets {
                                if let Ok(payload) =
                                    velox_core::cloud_signaling::decrypt_wol_relay_payload(
                                        &secret,
                                        &from_vid_upper,
                                        &velox_id_upper,
                                        &wol.wol_id,
                                        &wol.encrypted_payload,
                                    )
                                {
                                    decrypted_payload = Some(payload);
                                    break;
                                }
                            }

                            let Some(payload) = decrypted_payload else {
                                tracing::debug!(
                                    wol_id = %wol.wol_id,
                                    from = %from_vid_upper,
                                    "rejected unauthenticated cloud WoL relay request"
                                );
                                continue;
                            };

                            if now_unix.abs_diff(payload.ts_unix) > CLOUD_PUNCH_MAX_CLOCK_SKEW_SECS
                            {
                                tracing::debug!(
                                    wol_id = %wol.wol_id,
                                    ts_unix = payload.ts_unix,
                                    now_unix,
                                    "rejected stale/replayed cloud WoL relay outside ±60s window"
                                );
                                continue;
                            }

                            if recent_wol_ids.len() >= CLOUD_RECENT_WOL_CAP {
                                recent_wol_ids.pop_front();
                            }
                            recent_wol_ids.push_back(wol.wol_id.clone());

                            let mac = payload.target_mac;
                            let hint = lan_hint.clone();
                            let wol_id_log = wol.wol_id;
                            let from_log = from_vid_upper;
                            let send_res = tokio::task::spawn_blocking(move || {
                                let ip_hint = hint
                                    .as_deref()
                                    .and_then(|raw| raw.trim().parse::<Ipv4Addr>().ok());
                                let wol_ifaces = discover_local_wol_interfaces();
                                velox_core::send_wake_on_lan_on_interfaces(
                                    &mac,
                                    ip_hint,
                                    &wol_ifaces,
                                )
                            })
                            .await;
                            match send_res {
                                Ok(Ok(sent_count)) => {
                                    tracing::info!(
                                        wol_id = %wol_id_log,
                                        from = %from_log,
                                        sent_count,
                                        "relayed authenticated remote Wake-on-LAN Magic Packet onto local LAN"
                                    );
                                }
                                Ok(Err(err)) => {
                                    tracing::warn!(
                                        wol_id = %wol_id_log,
                                        from = %from_log,
                                        error = %err,
                                        "failed to transmit local Wake-on-LAN packet for remote bridge request"
                                    );
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        wol_id = %wol_id_log,
                                        from = %from_log,
                                        error = %err,
                                        "remote WoL bridge task panicked"
                                    );
                                }
                            }
                        }
                    }
                }
            }

            tokio::time::sleep(Duration::from_millis(250)).await;
        }

        if let Some(prev_url) = registered_url.take() {
            unregister_best_effort(prev_url, velox_id_upper, owner_token).await;
        }
    })
}

#[cfg(windows)]
fn set_display_keep_awake(active: bool) {
    use windows::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    };
    let flags = if active {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: Standard Win32 power-state hint for the calling video thread.
    unsafe {
        let _ = SetThreadExecutionState(flags);
    }
}

#[cfg(not(windows))]
fn set_display_keep_awake(_active: bool) {}

fn run_video_pipeline_thread(
    state: VideoPipelineState,
    video_tx: mpsc::Sender<EncodedVideoOut>,
    cursor_tx: mpsc::Sender<velox_core::CursorShapeData>,
) {
    let mut capturer: Option<DxgiCapturer> = None;
    let mut encoder: Option<MfHardwareEncoder> = None;
    let mut applied_bitrate_kbps = state.target_bitrate_kbps.load(Ordering::Relaxed);
    let mut nv12_buf: Vec<u8> = Vec::new();
    let mut cached_nv12_dims: Option<(u32, u32)> = None;
    #[cfg(windows)]
    let mut cached_d3d11_frame: Option<(
        windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
        u32,
        u32,
    )> = None;
    #[cfg(windows)]
    let mut zero_copy_disabled = false;
    #[cfg(windows)]
    let mut zero_copy_succeeded_once = false;
    #[cfg(windows)]
    let mut consecutive_zc_errors: u8 = 0;
    #[cfg(windows)]
    let mut zc_capturer_resets: u8 = 0;
    let mut cached_req_caps: (u32, u32) = (0, 0);
    let mut encoded_frame_seq: u64 = 0;
    let mut last_drop_keyframe_req: Option<Instant> = None;
    let mut keep_awake_active = false;
    let mut high_res_timer: Option<HighResTimerGuard> = None;

    while !state.shutdown.load(Ordering::Relaxed) {
        let client_idle = !state.client_active.load(Ordering::Relaxed);
        let kvm_only = state.kvm_only_mode.load(Ordering::Acquire);
        if client_idle || kvm_only {
            // Release GPU capture, encoder, and 1ms timer while idle or in KVM-only mode
            // for ~0% GPU & power usage (Input/Clipboard/Media/OpenUrl/Ag-Sync stay 100% live).
            high_res_timer = None;
            if keep_awake_active {
                set_display_keep_awake(false);
                keep_awake_active = false;
            }
            if encoder.is_some() || capturer.is_some() {
                // Always drop encoder and cached VRAM textures BEFORE dropping `capturer` (`ID3D11Device`).
                encoder = None;
                #[cfg(windows)]
                {
                    cached_d3d11_frame = None;
                    zero_copy_disabled = false;
                    zero_copy_succeeded_once = false;
                }
                capturer = None;
                cached_nv12_dims = None;
                nv12_buf.clear();
                nv12_buf.shrink_to(0);
                encoded_frame_seq = 0;
                last_drop_keyframe_req = None;
                state.zero_copy_active.store(false, Ordering::Release);
                state.last_capture_us.store(0, Ordering::Relaxed);
                state.last_encode_us.store(0, Ordering::Relaxed);
                if kvm_only && !client_idle {
                    tracing::info!("KVM-only mode active; paused DXGI capture and hardware encoder (0% GPU)");
                } else {
                    tracing::info!("no active client; paused DXGI capture and hardware encoder");
                }
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }

        if high_res_timer.is_none() {
            high_res_timer = Some(HighResTimerGuard::activate());
        }
        if !keep_awake_active {
            set_display_keep_awake(true);
            keep_awake_active = true;
        }

        let tick_start = Instant::now();
        let active_fps = state.target_fps.load(Ordering::Acquire).clamp(1, 240);
        let frame_interval = Duration::from_nanos(1_000_000_000u64 / u64::from(active_fps));
        let synth_frame_dur_100ns = (10_000_000i64 / i64::from(active_fps)).max(1);
        let dxgi_timeout_ms = if active_fps >= 90 {
            4
        } else {
            DXGI_CAPTURE_TIMEOUT_MS
        };
        let req_max_w = state.target_max_width.load(Ordering::Acquire);
        let req_max_h = state.target_max_height.load(Ordering::Acquire);
        if cached_req_caps != (req_max_w, req_max_h) {
            cached_nv12_dims = None;
            #[cfg(windows)]
            {
                cached_d3d11_frame = None;
            }
            cached_req_caps = (req_max_w, req_max_h);
        }

        let desired_display = state.active_display_index.load(Ordering::Acquire);
        if capturer
            .as_ref()
            .is_some_and(|cap| cap.display_index() != desired_display)
        {
            tracing::info!(
                target_display = desired_display,
                "switching DXGI capturer to requested display"
            );
            // Drop encoder and cached VRAM texture BEFORE dropping `capturer` (`ID3D11Device`).
            encoder = None;
            #[cfg(windows)]
            {
                cached_d3d11_frame = None;
                zero_copy_disabled = false;
                zero_copy_succeeded_once = false;
                consecutive_zc_errors = 0;
                zc_capturer_resets = 0;
            }
            capturer = None;
            cached_nv12_dims = None;
            encoded_frame_seq = 0;
            state.zero_copy_active.store(false, Ordering::Release);
            state.force_keyframe.store(true, Ordering::Release);
        }

        if capturer.is_none() {
            match DxgiCapturer::new_for_display(desired_display) {
                Ok(cap) => {
                    tracing::info!(
                        display_index = cap.display_index(),
                        "DXGI desktop duplication initialized"
                    );
                    capturer = Some(cap);
                }
                Err(err) if desired_display != 0 => {
                    tracing::warn!(
                        display_index = desired_display,
                        error = %err,
                        "DXGI capture init failed for secondary display; falling back to primary display 0"
                    );
                    state.active_display_index.store(0, Ordering::Release);
                    match DxgiCapturer::new_for_display(0) {
                        Ok(cap) => capturer = Some(cap),
                        Err(err0) => {
                            tracing::warn!(
                                error = %err0,
                                "DXGI primary capture init failed; retrying in 500ms"
                            );
                            std::thread::sleep(Duration::from_millis(500));
                            continue;
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "DXGI capture init failed; retrying in 500ms");
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
        }

        let Some(ref mut cap) = capturer else {
            continue;
        };

        // Preferred path on Windows: Zero-Copy VRAM DXGI -> D3D11 VideoProcessor NV12 ring -> NVENC MFT.
        #[cfg(windows)]
        let ran_zero_copy_tick = if !zero_copy_disabled {
            let cap_t0 = Instant::now();
            match cap.capture_frame_d3d11_nv12(dxgi_timeout_ms, req_max_w, req_max_h) {
                Ok(D3d11Nv12CaptureOutcome::Frame {
                    texture,
                    width,
                    height,
                }) => {
                    if let Some(shape) = cap.take_cursor_shape() {
                        let _ = cursor_tx.try_send(shape);
                    }
                    let cap_us = cap_t0
                        .elapsed()
                        .as_micros()
                        .min(u128::from(u32::MAX)) as u32;
                    state.last_capture_us.store(cap_us, Ordering::Relaxed);
                    cached_d3d11_frame = Some((texture.clone(), width, height));
                    let d3d_dev = cap.d3d11_device().cloned();
                    match encode_and_dispatch_d3d11(
                        &state,
                        &mut encoder,
                        &mut applied_bitrate_kbps,
                        &mut encoded_frame_seq,
                        &mut last_drop_keyframe_req,
                        &mut zero_copy_succeeded_once,
                        &mut consecutive_zc_errors,
                        active_fps,
                        synth_frame_dur_100ns,
                        width,
                        height,
                        &texture,
                        d3d_dev.as_ref(),
                        &video_tx,
                    ) {
                        ZeroCopyDispatchOutcome::Ok => {
                            zc_capturer_resets = 0;
                        }
                        ZeroCopyDispatchOutcome::RetryEncoder => {}
                        ZeroCopyDispatchOutcome::ResetCapturer => {
                            encoder = None;
                            cached_d3d11_frame = None;
                            capturer = None;
                            consecutive_zc_errors = 0;
                            zc_capturer_resets = zc_capturer_resets.saturating_add(1);
                            state.zero_copy_active.store(false, Ordering::Release);
                            state.force_keyframe.store(true, Ordering::Release);
                            if zc_capturer_resets >= 2 {
                                tracing::warn!(
                                    "repeated zero-copy capturer resets; degrading cleanly to CPU NV12 path"
                                );
                                zero_copy_disabled = true;
                            } else {
                                std::thread::sleep(Duration::from_millis(50));
                            }
                            continue;
                        }
                        ZeroCopyDispatchOutcome::DegradeToCpu => {
                            zero_copy_disabled = true;
                            cached_d3d11_frame = None;
                            consecutive_zc_errors = 0;
                            state.zero_copy_active.store(false, Ordering::Release);
                            // Read back this already-captured VRAM frame so even a static desktop
                            // delivers frame 0 immediately on CPU fallback without waiting for a repaint.
                            if cap
                                .readback_d3d11_nv12(&texture, width, height, &mut nv12_buf)
                                .is_ok()
                            {
                                cached_nv12_dims = Some((width, height));
                                encode_and_dispatch_nv12(
                                    &state,
                                    &mut encoder,
                                    &mut applied_bitrate_kbps,
                                    &mut encoded_frame_seq,
                                    &mut last_drop_keyframe_req,
                                    active_fps,
                                    synth_frame_dur_100ns,
                                    width,
                                    height,
                                    &nv12_buf,
                                    &video_tx,
                                );
                            } else {
                                state.force_keyframe.store(true, Ordering::Release);
                            }
                        }
                    }
                    true
                }
                Ok(D3d11Nv12CaptureOutcome::Timeout) => {
                    if let Some(shape) = cap.take_cursor_shape() {
                        let _ = cursor_tx.try_send(shape);
                    }
                    if state.force_keyframe.load(Ordering::Acquire) {
                        if let Some((ref tex, w, h)) = cached_d3d11_frame {
                            let d3d_dev = cap.d3d11_device().cloned();
                            match encode_and_dispatch_d3d11(
                                &state,
                                &mut encoder,
                                &mut applied_bitrate_kbps,
                                &mut encoded_frame_seq,
                                &mut last_drop_keyframe_req,
                                &mut zero_copy_succeeded_once,
                                &mut consecutive_zc_errors,
                                active_fps,
                                synth_frame_dur_100ns,
                                w,
                                h,
                                tex,
                                d3d_dev.as_ref(),
                                &video_tx,
                            ) {
                                ZeroCopyDispatchOutcome::Ok => {
                                    zc_capturer_resets = 0;
                                }
                                ZeroCopyDispatchOutcome::RetryEncoder => {}
                                ZeroCopyDispatchOutcome::ResetCapturer => {
                                    encoder = None;
                                    cached_d3d11_frame = None;
                                    capturer = None;
                                    consecutive_zc_errors = 0;
                                    zc_capturer_resets = zc_capturer_resets.saturating_add(1);
                                    state.zero_copy_active.store(false, Ordering::Release);
                                    state.force_keyframe.store(true, Ordering::Release);
                                    if zc_capturer_resets >= 2 {
                                        zero_copy_disabled = true;
                                    } else {
                                        std::thread::sleep(Duration::from_millis(50));
                                    }
                                    continue;
                                }
                                ZeroCopyDispatchOutcome::DegradeToCpu => {
                                    zero_copy_disabled = true;
                                    cached_d3d11_frame = None;
                                    consecutive_zc_errors = 0;
                                    state.zero_copy_active.store(false, Ordering::Release);
                                    state.force_keyframe.store(true, Ordering::Release);
                                }
                            }
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    }
                    true
                }
                Err(CaptureError::VideoProcessorUnavailable(reason)) => {
                    tracing::warn!(
                        reason = %reason,
                        "DXGI zero-copy GPU VideoProcessor unavailable; switching cleanly to CPU NV12 fallback"
                    );
                    zero_copy_disabled = true;
                    cached_d3d11_frame = None;
                    if encoder.as_ref().is_some_and(|e| e.is_zero_copy()) {
                        encoder = None;
                    }
                    state.zero_copy_active.store(false, Ordering::Release);
                    state.force_keyframe.store(true, Ordering::Release);
                    false
                }
                Err(err) => {
                    tracing::warn!(error = %err, "DXGI zero-copy capture error; resetting capturer");
                    encoder = None;
                    cached_d3d11_frame = None;
                    capturer = None;
                    cached_nv12_dims = None;
                    zero_copy_disabled = false;
                    zero_copy_succeeded_once = false;
                    state.zero_copy_active.store(false, Ordering::Release);
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
            }
        } else {
            false
        };

        #[cfg(not(windows))]
        let ran_zero_copy_tick = false;

        if !ran_zero_copy_tick {
            state.zero_copy_active.store(false, Ordering::Release);
            let cap_t0 = Instant::now();
            let capture_res = cap.capture_frame_nv12(
                dxgi_timeout_ms,
                req_max_w,
                req_max_h,
                &mut nv12_buf,
            );
            match capture_res {
                Ok(Nv12CaptureOutcome::Frame { width, height, .. }) => {
                    if let Some(shape) = cap.take_cursor_shape() {
                        let _ = cursor_tx.try_send(shape);
                    }
                    let cap_us = cap_t0
                        .elapsed()
                        .as_micros()
                        .min(u128::from(u32::MAX)) as u32;
                    state.last_capture_us.store(cap_us, Ordering::Relaxed);
                    cached_nv12_dims = Some((width, height));
                    encode_and_dispatch_nv12(
                        &state,
                        &mut encoder,
                        &mut applied_bitrate_kbps,
                        &mut encoded_frame_seq,
                        &mut last_drop_keyframe_req,
                        active_fps,
                        synth_frame_dur_100ns,
                        width,
                        height,
                        &nv12_buf,
                        &video_tx,
                    );
                }
                Ok(Nv12CaptureOutcome::Timeout) => {
                    if let Some(shape) = cap.take_cursor_shape() {
                        let _ = cursor_tx.try_send(shape);
                    }
                    if state.force_keyframe.load(Ordering::Acquire) {
                        if let Some((w, h)) = cached_nv12_dims {
                            encode_and_dispatch_nv12(
                                &state,
                                &mut encoder,
                                &mut applied_bitrate_kbps,
                                &mut encoded_frame_seq,
                                &mut last_drop_keyframe_req,
                                active_fps,
                                synth_frame_dur_100ns,
                                w,
                                h,
                                &nv12_buf,
                                &video_tx,
                            );
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "DXGI capture error; resetting capturer");
                    encoder = None;
                    #[cfg(windows)]
                    {
                        cached_d3d11_frame = None;
                        zero_copy_disabled = false;
                        zero_copy_succeeded_once = false;
                    }
                    capturer = None;
                    cached_nv12_dims = None;
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
            }
        }

        let elapsed = tick_start.elapsed();
        if elapsed < frame_interval {
            let remaining = frame_interval - elapsed;
            // High-precision 120 FPS (8.33ms) pacing: sleep coarse chunk leaving 1.5ms margin so
            // Windows scheduler jitter never turns 120 FPS into 105 FPS, then yield cleanly.
            if active_fps >= 90 && remaining > Duration::from_micros(2_000) {
                std::thread::sleep(remaining - Duration::from_micros(1_500));
            } else if remaining > Duration::from_micros(1_500) {
                std::thread::sleep(remaining);
            }
            while tick_start.elapsed() < frame_interval && !state.shutdown.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
        }
    }

    drop(high_res_timer);
    if keep_awake_active {
        set_display_keep_awake(false);
    }
    // Explicitly drop encoder & VRAM textures BEFORE capturer (`ID3D11Device`) on thread shutdown.
    drop(encoder);
    #[cfg(windows)]
    drop(cached_d3d11_frame);
    drop(capturer);
}

#[cfg(windows)]
enum ZeroCopyDispatchOutcome {
    Ok,
    RetryEncoder,
    ResetCapturer,
    DegradeToCpu,
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn encode_and_dispatch_d3d11(
    state: &VideoPipelineState,
    encoder: &mut Option<MfHardwareEncoder>,
    applied_bitrate_kbps: &mut u32,
    encoded_frame_seq: &mut u64,
    last_drop_keyframe_req: &mut Option<Instant>,
    zero_copy_succeeded_once: &mut bool,
    consecutive_zc_errors: &mut u8,
    active_fps: u8,
    synth_frame_dur_100ns: i64,
    width: u32,
    height: u32,
    texture: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    d3d11_device: Option<&windows::Win32::Graphics::Direct3D11::ID3D11Device>,
    video_tx: &mpsc::Sender<EncodedVideoOut>,
) -> ZeroCopyDispatchOutcome {
    let Ok((even_w, even_h)) = align_even_dimensions(width, height) else {
        return ZeroCopyDispatchOutcome::RetryEncoder;
    };

    let desired_codec = codec_from_u8(state.active_codec.load(Ordering::Acquire));
    let desired_chroma = chroma_from_u8(state.active_chroma.load(Ordering::Acquire));
    let desired_bitrate = state.target_bitrate_kbps.load(Ordering::Relaxed);

    let needs_reinit = match encoder.as_ref() {
        Some(enc) => {
            !enc.is_zero_copy()
                || enc.codec() != desired_codec
                || enc.requested_chroma() != desired_chroma
                || enc.dimensions() != (even_w, even_h)
                || enc.fps() != u32::from(active_fps)
        }
        None => true,
    };

    let mut fresh_encoder = false;
    if needs_reinit {
        *encoder = None;
        let init_res = MfHardwareEncoder::new_with_options(
            desired_codec,
            even_w,
            even_h,
            active_fps,
            desired_bitrate,
            desired_chroma,
            d3d11_device,
        );

        match init_res {
            Ok(enc) => {
                if enc.codec() != desired_codec {
                    state
                        .active_codec
                        .store(codec_to_u8(enc.codec()), Ordering::Release);
                }
                state.server.set_live_video_codec(Some(enc.codec()));
                let backend = if enc.is_hardware() {
                    "hardware"
                } else {
                    "software"
                };
                let is_zc = enc.is_zero_copy();
                tracing::info!(
                    backend,
                    zero_copy = is_zc,
                    codec = ?enc.codec(),
                    chroma = ?desired_chroma,
                    native_444 = enc.native_444_active(),
                    resolution = %format!("{even_w}x{even_h}"),
                    fps = active_fps,
                    bitrate_kbps = desired_bitrate,
                    "Media Foundation video encoder started"
                );
                *applied_bitrate_kbps = desired_bitrate;
                *encoder = Some(enc);
                fresh_encoder = true;
                if !is_zc {
                    return ZeroCopyDispatchOutcome::DegradeToCpu;
                }
            }
            Err(err) => {
                *consecutive_zc_errors = consecutive_zc_errors.saturating_add(1);
                tracing::error!(
                    error = %err,
                    previously_succeeded = *zero_copy_succeeded_once,
                    consecutive_errors = *consecutive_zc_errors,
                    "failed to initialize Media Foundation encoder"
                );
                if !*zero_copy_succeeded_once {
                    return ZeroCopyDispatchOutcome::DegradeToCpu;
                } else if *consecutive_zc_errors >= 3 {
                    return ZeroCopyDispatchOutcome::ResetCapturer;
                }
                std::thread::sleep(Duration::from_millis(200));
                return ZeroCopyDispatchOutcome::RetryEncoder;
            }
        }
    }

    let Some(ref mut enc) = encoder else {
        return ZeroCopyDispatchOutcome::RetryEncoder;
    };
    if !enc.is_zero_copy() {
        return ZeroCopyDispatchOutcome::DegradeToCpu;
    }

    state.zero_copy_active.store(true, Ordering::Release);

    if desired_bitrate.abs_diff(*applied_bitrate_kbps) >= (*applied_bitrate_kbps / 20).max(500) {
        enc.set_bitrate_kbps(desired_bitrate);
        *applied_bitrate_kbps = desired_bitrate;
        tracing::debug!(bitrate_kbps = desired_bitrate, "updated encoder target bitrate");
    }

    let force_kf = fresh_encoder || state.force_keyframe.swap(false, Ordering::AcqRel);
    let synth_ts_100ns = (*encoded_frame_seq as i64).saturating_mul(synth_frame_dur_100ns);
    *encoded_frame_seq = encoded_frame_seq.wrapping_add(1);
    let wire_ts_us = (state.start_instant.elapsed().as_micros() & 0xFFFF_FFFF) as u32;

    let enc_t0 = Instant::now();
    match enc.encode_d3d11_nv12(texture, synth_ts_100ns, force_kf) {
        Ok(packets) => {
            let enc_us = enc_t0
                .elapsed()
                .as_micros()
                .min(u128::from(u32::MAX)) as u32;
            state.last_encode_us.store(enc_us, Ordering::Relaxed);
            *zero_copy_succeeded_once = true;
            *consecutive_zc_errors = 0;
            for pkt in packets {
                if pkt.data.is_empty() {
                    continue;
                }
                let item = EncodedVideoOut {
                    codec: enc.codec(),
                    timestamp_us: wire_ts_us,
                    is_keyframe: pkt.is_keyframe,
                    data: pkt.data,
                };
                if video_tx.try_send(item).is_err() {
                    let can_request = last_drop_keyframe_req
                        .is_none_or(|prev| prev.elapsed() >= DROP_KEYFRAME_COOLDOWN);
                    if can_request {
                        *last_drop_keyframe_req = Some(Instant::now());
                        state.force_keyframe.store(true, Ordering::Release);
                    }
                }
            }
            ZeroCopyDispatchOutcome::Ok
        }
        Err(err) => {
            *consecutive_zc_errors = consecutive_zc_errors.saturating_add(1);
            tracing::warn!(
                error = %err,
                previously_succeeded = *zero_copy_succeeded_once,
                consecutive_errors = *consecutive_zc_errors,
                "zero-copy frame encode failed"
            );
            *encoder = None;
            *encoded_frame_seq = 0;
            state.force_keyframe.store(true, Ordering::Release);
            if !*zero_copy_succeeded_once {
                ZeroCopyDispatchOutcome::DegradeToCpu
            } else if *consecutive_zc_errors >= 3 {
                ZeroCopyDispatchOutcome::ResetCapturer
            } else {
                ZeroCopyDispatchOutcome::RetryEncoder
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_and_dispatch_nv12(
    state: &VideoPipelineState,
    encoder: &mut Option<MfHardwareEncoder>,
    applied_bitrate_kbps: &mut u32,
    encoded_frame_seq: &mut u64,
    last_drop_keyframe_req: &mut Option<Instant>,
    active_fps: u8,
    synth_frame_dur_100ns: i64,
    width: u32,
    height: u32,
    nv12: &[u8],
    video_tx: &mpsc::Sender<EncodedVideoOut>,
) {
    let Ok((even_w, even_h)) = align_even_dimensions(width, height) else {
        return;
    };

    let desired_codec = codec_from_u8(state.active_codec.load(Ordering::Acquire));
    let desired_chroma = chroma_from_u8(state.active_chroma.load(Ordering::Acquire));
    let desired_bitrate = state.target_bitrate_kbps.load(Ordering::Relaxed);

    let needs_reinit = match encoder.as_ref() {
        Some(enc) => {
            enc.is_zero_copy()
                || enc.codec() != desired_codec
                || enc.requested_chroma() != desired_chroma
                || enc.dimensions() != (even_w, even_h)
                || enc.fps() != u32::from(active_fps)
        }
        None => true,
    };

    let mut fresh_encoder = false;
    if needs_reinit {
        *encoder = None;
        let init_res = MfHardwareEncoder::new_with_options(
            desired_codec,
            even_w,
            even_h,
            active_fps,
            desired_bitrate,
            desired_chroma,
            None,
        );

        match init_res {
            Ok(enc) => {
                if enc.codec() != desired_codec {
                    state
                        .active_codec
                        .store(codec_to_u8(enc.codec()), Ordering::Release);
                }
                state.server.set_live_video_codec(Some(enc.codec()));
                let backend = if enc.is_hardware() {
                    "hardware"
                } else {
                    "software"
                };
                tracing::info!(
                    backend,
                    zero_copy = false,
                    codec = ?enc.codec(),
                    chroma = ?desired_chroma,
                    native_444 = enc.native_444_active(),
                    resolution = %format!("{even_w}x{even_h}"),
                    fps = active_fps,
                    bitrate_kbps = desired_bitrate,
                    "Media Foundation video encoder started"
                );
                *applied_bitrate_kbps = desired_bitrate;
                *encoder = Some(enc);
                fresh_encoder = true;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize Media Foundation encoder");
                std::thread::sleep(Duration::from_millis(500));
                return;
            }
        }
    }

    let Some(ref mut enc) = encoder else {
        return;
    };

    if desired_bitrate.abs_diff(*applied_bitrate_kbps) >= (*applied_bitrate_kbps / 20).max(500) {
        enc.set_bitrate_kbps(desired_bitrate);
        *applied_bitrate_kbps = desired_bitrate;
        tracing::debug!(bitrate_kbps = desired_bitrate, "updated encoder target bitrate");
    }

    let force_kf = fresh_encoder || state.force_keyframe.swap(false, Ordering::AcqRel);
    // Feed steady synthetic monotonic timestamps to NVENC so static-to-moving idle gaps never
    // cause VBV rate-control QP pumping / brightness flashes, while tagging wire packets with
    // real wall-clock microseconds for accurate playback timing.
    let synth_ts_100ns = (*encoded_frame_seq as i64).saturating_mul(synth_frame_dur_100ns);
    *encoded_frame_seq = encoded_frame_seq.wrapping_add(1);
    let wire_ts_us = (state.start_instant.elapsed().as_micros() & 0xFFFF_FFFF) as u32;

    let enc_t0 = Instant::now();
    match enc.encode_nv12(nv12, even_w, even_h, synth_ts_100ns, force_kf) {
        Ok(packets) => {
            let enc_us = enc_t0
                .elapsed()
                .as_micros()
                .min(u128::from(u32::MAX)) as u32;
            state.last_encode_us.store(enc_us, Ordering::Relaxed);
            for pkt in packets {
                if pkt.data.is_empty() {
                    continue;
                }
                tracing::trace!(
                    encoder_pts_100ns = pkt.timestamp_100ns,
                    wire_ts_us,
                    is_keyframe = pkt.is_keyframe,
                    bytes = pkt.data.len(),
                    "dispatched encoded video packet"
                );
                let item = EncodedVideoOut {
                    codec: enc.codec(),
                    timestamp_us: wire_ts_us,
                    is_keyframe: pkt.is_keyframe,
                    data: pkt.data,
                };
                if video_tx.try_send(item).is_err() {
                    // Drop congested frame instead of queuing latency; throttle recovery keyframes
                    // to avoid keyframe storms during sustained backpressure.
                    let can_request = last_drop_keyframe_req
                        .is_none_or(|prev| prev.elapsed() >= DROP_KEYFRAME_COOLDOWN);
                    if can_request {
                        *last_drop_keyframe_req = Some(Instant::now());
                        state.force_keyframe.store(true, Ordering::Release);
                    }
                }
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "frame encode failed; resetting encoder");
            *encoder = None;
            *encoded_frame_seq = 0;
            state.force_keyframe.store(true, Ordering::Release);
        }
    }
}

fn clamp_display_index(requested: u8, displays: &[DisplayInfo]) -> u8 {
    if displays.iter().any(|d| d.index == requested) {
        requested
    } else {
        displays.first().map_or(0, |d| d.index)
    }
}

fn resolve_target_resolution(
    override_mode: Option<ResolutionRequestMode>,
    settings_mode: ResolutionMode,
    client_dims: Option<(u16, u16)>,
) -> Option<(u16, u16)> {
    if let Some(req) = override_mode {
        return match req {
            ResolutionRequestMode::KeepHost => None,
            ResolutionRequestMode::MatchClient { width, height }
            | ResolutionRequestMode::Fixed { width, height } => Some((width, height)),
        };
    }
    match settings_mode {
        ResolutionMode::KeepHost => None,
        ResolutionMode::MatchClient => client_dims.filter(|&(w, h)| w > 0 && h > 0),
        ResolutionMode::Fixed1080p => Some((1920, 1080)),
        ResolutionMode::Fixed1440p => Some((2560, 1440)),
    }
}

fn spawn_wasapi_instance(
    exclude_process: Option<String>,
    audio_muted: &Arc<AtomicBool>,
    audio_tx: &mpsc::Sender<AudioPacket>,
    client_active: &Arc<AtomicBool>,
    self_pid_excluded: Arc<AtomicBool>,
    start_instant: Instant,
) -> Option<WasapiHandle> {
    // Use a dedicated per-instance stop flag so live settings hot-reload can restart WASAPI
    // without setting the host's global `shutdown` atomic.
    let instance_stop = Arc::new(AtomicBool::new(false));
    match start_wasapi_loopback_with_self_exclusion_flag(
        exclude_process,
        Arc::clone(audio_muted),
        audio_tx.clone(),
        instance_stop,
        Arc::clone(client_active),
        self_pid_excluded,
        start_instant,
    ) {
        Ok(handle) => Some(handle),
        Err(err) => {
            tracing::warn!(error = %err, "WASAPI audio thread failed to start");
            None
        }
    }
}

fn run_serve(opts: ServeOptions) -> Result<(), HostError> {
    init_dpi_awareness();
    let caps = probe_capabilities();

    let id_dir = host_identity_dir()?;
    let identity = HostIdentity::load_or_generate(&id_dir)
        .map_err(|e| HostError::Runtime(format!("identity load/generate failed: {e}")))?;
    if service::is_running_as_system() {
        let _ = service::restrict_file_to_system_and_admins(&id_dir.join("host_key.der"));
        service::allow_authenticated_users_read(&id_dir.join("host_cert.der"));
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| HostError::Runtime(format!("tokio runtime build failed: {e}")))?;

    rt.block_on(async move {
        let settings_path = id_dir.join(SETTINGS_FILENAME);
        let settings_present_at_start = settings_path.exists();
        let mut current_settings = VeloxSettings::load(&settings_path);
        crate::i18n::set_ui_language(current_settings.ui_language);
        let mut last_settings_stamp = file_stamp(&settings_path);

        let mut host_max_fps = if opts.fps_explicit {
            opts.fps
        } else if settings_present_at_start {
            current_settings.host_fps
        } else {
            opts.fps
        }
        .max(1);
        let mut host_max_bitrate_kbps = if opts.bitrate_explicit {
            opts.bitrate_kbps
        } else if settings_present_at_start {
            current_settings.host_max_bitrate_kbps
        } else {
            opts.bitrate_kbps
        }
        .clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);

        let mut displays_cache = enumerate_displays();
        let initial_display = clamp_display_index(current_settings.host_display_index, &displays_cache);
        let (width, height) = if let Some(d) = displays_cache.iter().find(|d| d.index == initial_display) {
            (d.width, d.height)
        } else if caps.has_valid_display() {
            (
                u16::try_from(caps.primary_width).unwrap_or(1920),
                u16::try_from(caps.primary_height).unwrap_or(1080),
            )
        } else {
            (1920, 1080)
        };

        let host_cfg = HostSessionConfig {
            host_platform: PlatformKind::Windows,
            capabilities: DeviceCapabilities {
                supports_touch: true,
                supports_mouse_keyboard: true,
                supports_clipboard: true,
            },
            default_codec: opts.codec,
            width,
            height,
            fps: host_max_fps,
            require_pairing_code: opts.require_pairing,
        };

        let std_sock = match velox_core::bind_dual_stack_udp(opts.port) {
            Ok(sock) => sock,
            Err(err) => {
                tracing::debug!(
                    port = opts.port,
                    error = %err,
                    "dual-stack UDP bind failed; falling back to IPv4 0.0.0.0"
                );
                UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], opts.port)))
                    .map_err(|e| HostError::Runtime(format!("QUIC UDP socket bind failed: {e}")))?
            }
        };
        let (server, mut event_rx) =
            QuicHostServer::bind_with_socket(std_sock, identity, host_cfg)
                .await
                .map_err(|e| HostError::Runtime(format!("QUIC server bind failed: {e}")))?;
        let server = Arc::new(server);
        let (has_hw_av1, has_hw_hevc) = probe_hw_encoder_support();
        server.set_host_av1_encode_supported(has_hw_av1);
        server.set_host_hevc_encode_supported(has_hw_hevc);
        tracing::info!(
            hw_av1_encode = has_hw_av1,
            hw_hevc_encode = has_hw_hevc,
            "probed Media Foundation hardware encoder capabilities"
        );

        let relay_generation = Arc::new(AtomicU64::new(0));
        let relay_bridge_addrs: Arc<Mutex<Vec<SocketAddr>>> = Arc::new(Mutex::new(Vec::new()));
        server.set_fec_enabled(current_settings.host_fec_enabled);
        server.set_allow_public_wan(current_settings.host_allow_public_wan);
        server.set_accepting_connections(current_settings.host_accepting_connections);
        server.set_max_clients(usize::from(current_settings.host_max_clients));
        sync_host_udp_relay(
            &server,
            &relay_generation,
            &relay_bridge_addrs,
            current_settings.relay_server.as_deref(),
            server.cert_sha256(),
        );

        let audit_log_dir = id_dir.clone();
        let audit_log_lock = Arc::new(Mutex::new(()));
        let audit_log_lock_for_cb = Arc::clone(&audit_log_lock);
        let relay_bridges_for_audit = Arc::clone(&relay_bridge_addrs);
        server.set_security_audit_callback(Some(Arc::new(move |ev: SecurityAuditEvent| {
            let is_relayed = ev.method.starts_with("relay")
                || relay_bridges_for_audit
                    .lock()
                    .ok()
                    .is_some_and(|g| g.contains(&ev.remote_addr));
            let _guard = audit_log_lock_for_cb.lock().ok();
            append_security_audit_log(&audit_log_dir, &ev, is_relayed);
        })));

        let running_as_system = service::is_running_as_system();
        if running_as_system {
            server.set_reject_loopback_clients(true);
        }
        let _system_alive_guard = if opts.system_host_mode {
            service::create_system_host_alive_guard()
        } else {
            None
        };

        let velox_id = derive_velox_id(server.cert_sha256());

        let initial_access_key = load_persistent_access_key(&id_dir);
        if let Some(ref key) = initial_access_key {
            server.set_persistent_access_key(Some(key));
        }

        let friends_path = id_dir.join(FRIENDS_FILENAME);
        let friends_store = Arc::new(RwLock::new(FriendsStore::load(&friends_path)));
        let startup_avoid_tags: Vec<String> = friends_store
            .read()
            .ok()
            .map(|s| s.entries.iter().filter_map(|e| e.user_tag.clone()).collect())
            .unwrap_or_default();
        if current_settings.ensure_user_tag(
            server.cert_sha256(),
            &default_windows_username(),
            &startup_avoid_tags,
        ) {
            if let Err(err) = current_settings.save_atomic(&settings_path) {
                tracing::warn!(error = %err, "failed to persist initial user_tag to settings.json");
            } else {
                apply_shared_read_acl_if_needed(&settings_path);
                last_settings_stamp = file_stamp(&settings_path);
            }
        }
        let active_user_tag: Arc<RwLock<Option<String>>> =
            Arc::new(RwLock::new(current_settings.current_user_tag()));
        let tray_notifier_slot: Arc<Mutex<Option<crate::tray::TrayStatusNotifier>>> =
            Arc::new(Mutex::new(None));
        let tray_notifier_slot_for_cb = Arc::clone(&tray_notifier_slot);
        let notify_ui: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Ok(guard) = tray_notifier_slot_for_cb.lock() {
                if let Some(ref notifier) = *guard {
                    notifier.notify_status_changed();
                }
            }
        });

        let friends_for_auth = Arc::clone(&friends_store);
        let id_dir_for_auth = id_dir.clone();
        let notify_ui_for_auth = Arc::clone(&notify_ui);
        let use_wts_for_auth = opts.system_host_mode || running_as_system;
        let auth_hook: HostAuthHook = Arc::new(move |req: IncomingAuthRequest| {
            let matched = friends_for_auth
                .read()
                .ok()
                .and_then(|store| store.find_by_secret(&req.provided_code).cloned());
            let Some(friend) = matched else {
                return HostAuthDecision::Deny("invalid pairing code".to_owned());
            };
            let (remote_label, location, _is_local) =
                classify_peer_origin(req.remote_addr, req.is_relayed);
            match friend.access {
                FriendAccess::Unattended => {
                    tracing::info!(
                        friend_name = %friend.name,
                        velox_id = %friend.velox_id,
                        client_name = %req.client_name,
                        remote = %remote_label,
                        is_relayed = req.is_relayed,
                        "authorized friend connection (Unattended)"
                    );
                    HostAuthDecision::AllowFullControl
                }
                FriendAccess::ViewOnly => {
                    tracing::info!(
                        friend_name = %friend.name,
                        velox_id = %friend.velox_id,
                        client_name = %req.client_name,
                        remote = %remote_label,
                        is_relayed = req.is_relayed,
                        "authorized friend connection (ViewOnly)"
                    );
                    HostAuthDecision::AllowViewOnly
                }
                FriendAccess::AskApproval => {
                    tracing::info!(
                        friend_name = %friend.name,
                        velox_id = %friend.velox_id,
                        client_name = %req.client_name,
                        remote = %remote_label,
                        is_relayed = req.is_relayed,
                        location = %location,
                        "prompting host user for friend connection approval"
                    );
                    prompt_friend_approval(
                        &id_dir_for_auth,
                        &friend.name,
                        friend.user_tag.as_deref(),
                        &req.client_name,
                        &location,
                        use_wts_for_auth,
                        notify_ui_for_auth.as_ref(),
                    )
                }
            }
        });
        server.set_auth_hook(Some(auth_hook));

        let lan_ips = discover_local_lan_ips();
        let primary_lan_ip = lan_ips
            .first()
            .cloned()
            .unwrap_or_else(|| Ipv4Addr::LOCALHOST.to_string());
        let pairing_uri = server
            .pairing_uri(&primary_lan_ip)
            .map_err(|e| HostError::Runtime(format!("pairing URI generation failed: {e}")))?;
        let tailscale_ip = discover_tailscale_ipv4();
        let tailscale_uri = tailscale_ip
            .as_deref()
            .and_then(|ip| server.pairing_uri(ip).ok());
        let initial_signaling_server = load_signaling_server(&id_dir);

        let elevated = is_current_process_elevated() || running_as_system;
        tracing::info!(
            app_version = updater::APP_VERSION,
            version = CORE_VERSION,
            protocol = PROTOCOL_VERSION,
            velox_id = %velox_id,
            bind_addr = %server.local_addr(),
            lan_ips = %lan_ips.join(", "),
            tailscale_ip = %tailscale_ip.as_deref().unwrap_or("none"),
            signaling_server = %initial_signaling_server.as_deref().unwrap_or("none"),
            cert_sha256 = %server.cert_sha256(),
            has_pairing_code = !server.pairing_code().is_empty(),
            codec = ?opts.codec,
            resolution = %format!("{width}x{height}"),
            fps = host_max_fps,
            bitrate_kbps = host_max_bitrate_kbps,
            require_pairing = opts.require_pairing,
            has_persistent_access_key = server.has_persistent_access_key(),
            elevated,
            running_as_system,
            system_host_mode = opts.system_host_mode,
            "Velox Windows Host listening"
        );
        if !elevated {
            tracing::warn!(
                "velox-host is running without Administrator privileges: Windows UIPI will block mouse/keyboard input whenever an Administrator window is in the foreground (run scripts/install-host-elevated.ps1 once to enable elevated host mode)"
            );
        }

        let shutdown = Arc::new(AtomicBool::new(false));
        let client_active = Arc::new(AtomicBool::new(false));
        let kvm_only_mode = Arc::new(AtomicBool::new(false));
        let force_keyframe = Arc::new(AtomicBool::new(true));
        let target_bitrate_kbps = Arc::new(AtomicU32::new(host_max_bitrate_kbps));
        let target_max_width = Arc::new(AtomicU32::new(0));
        let target_max_height = Arc::new(AtomicU32::new(0));
        let target_fps = Arc::new(AtomicU8::new(host_max_fps));
        let active_codec = Arc::new(AtomicU8::new(codec_to_u8(opts.codec)));
        let active_chroma = Arc::new(AtomicU8::new(chroma_to_u8(ChromaMode::Standard420)));
        let active_display_index = Arc::new(AtomicU8::new(initial_display));
        let last_capture_us = Arc::new(AtomicU32::new(0));
        let last_encode_us = Arc::new(AtomicU32::new(0));
        let zero_copy_active = Arc::new(AtomicBool::new(false));
        let audio_muted = Arc::new(AtomicBool::new(!current_settings.host_audio_enabled));
        let mut client_audio_muted = false;
        let mut active_display_rect: Option<DisplayRect> = display_rect_for_index(initial_display);
        let mut resolution_guard: Option<DisplayResolutionGuard> = None;
        let mut active_res_override: Option<ResolutionRequestMode> = None;
        let mut connected_client_max_dims: Option<(u16, u16)> = None;
        let mut connected_client_max_fps: u8 = 0;
        let upnp_active = Arc::new(AtomicBool::new(false));
        let live_status_dirty = Arc::new(AtomicBool::new(true));
        let start_instant = Instant::now();

        let network_snapshot = Arc::new(Mutex::new(HostNetworkSnapshot {
            lan_ip: primary_lan_ip.clone(),
            tailscale_ip: tailscale_ip.clone(),
            public_endpoint: None,
            upnp_active: false,
            signaling_status: String::new(),
            signaling_server: initial_signaling_server.clone(),
        }));
        let signaling_server_cfg = Arc::new(Mutex::new(initial_signaling_server.clone()));

        let server_for_key = Arc::clone(&server);
        let id_dir_for_key = id_dir.clone();
        let on_access_key_saved: Arc<dyn Fn(Option<String>) -> Result<bool, String> + Send + Sync> =
            Arc::new(move |raw| match save_persistent_access_key(&id_dir_for_key, raw.as_deref()) {
                Ok(saved) => {
                    let active = server_for_key.set_persistent_access_key(saved.as_deref());
                    Ok(active)
                }
                Err(err) => Err(format_config_write_error(&err)),
            });

        let id_dir_for_sig = id_dir.clone();
        let sig_cfg_for_save = Arc::clone(&signaling_server_cfg);
        let snap_for_sig_save = Arc::clone(&network_snapshot);
        let dirty_for_sig_save = Arc::clone(&live_status_dirty);
        let on_signaling_saved: crate::tray::SignalingSaveCallback =
            Arc::new(move |raw| match save_signaling_server(&id_dir_for_sig, raw.as_deref()) {
                Ok(saved) => {
                    if let Ok(mut guard) = sig_cfg_for_save.lock() {
                        *guard = saved.clone();
                    }
                    if let Ok(mut snap) = snap_for_sig_save.lock() {
                        snap.signaling_server = saved.clone();
                        if saved.is_none() {
                            snap.signaling_status.clear();
                        }
                    }
                    dirty_for_sig_save.store(true, Ordering::Release);
                    Ok(saved)
                }
                Err(err) => Err(format_config_write_error(&err)),
            });

        let host_name = std::env::var("COMPUTERNAME")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Velox-PC".to_owned());
        let active_device_name: Arc<RwLock<String>> = Arc::new(RwLock::new(
            current_settings.effective_device_name(&host_name),
        ));
        let host_accepting_connections: Arc<AtomicBool> =
            Arc::new(AtomicBool::new(current_settings.host_accepting_connections));

        let friends_for_req = Arc::clone(&friends_store);
        let id_dir_for_req = id_dir.clone();
        let friends_path_for_req = friends_path.clone();
        let active_tag_for_req = Arc::clone(&active_user_tag);
        let sig_cfg_for_req = Arc::clone(&signaling_server_cfg);
        let velox_id_for_req = velox_id.clone();
        let device_name_for_req = Arc::clone(&active_device_name);
        let fallback_host_name_for_req = host_name.clone();
        let cert_for_req = server.cert_sha256().to_owned();
        let notify_ui_for_req = Arc::clone(&notify_ui);
        let friend_request_hook: HostFriendRequestHook = Arc::new(move |req: IncomingFriendRequest| {
            if is_self_incoming_friend_request(
                &req.from_cert_sha256,
                &req.from_velox_id,
                &cert_for_req,
                &velox_id_for_req,
            ) {
                tracing::warn!(
                    from_velox_id = %req.from_velox_id,
                    from_tag = %req.from_tag,
                    remote = %req.remote_addr,
                    "rejecting self-loop incoming FriendRequest"
                );
                return FriendRequestDecision::Reject(
                    crate::i18n::tr("Non puoi collegarti a questo stesso dispositivo.").to_owned(),
                );
            }
            let (remote_label, location, _is_local) =
                classify_peer_origin(req.remote_addr, req.is_relayed);
            let already_known = service::with_friends_store_lock(|| {
                FriendsStore::load(&friends_path_for_req)
                    .entries
                    .iter()
                    .any(|e| {
                        !e.velox_id.starts_with("INV-")
                            && !e.os.eq_ignore_ascii_case("invite")
                            && e.cert_sha256.eq_ignore_ascii_case(&req.from_cert_sha256)
                    })
            });
            tracing::info!(
                from_tag = %req.from_tag,
                from_name = %req.from_name,
                from_velox_id = %req.from_velox_id,
                remote = %remote_label,
                is_relayed = req.is_relayed,
                location = %location,
                already_known,
                "incoming encrypted connection request; prompting host user"
            );
            let chosen_access = match prompt_incoming_friend_request(
                &id_dir_for_req,
                &req,
                &location,
                already_known,
                use_wts_for_auth,
                notify_ui_for_req.as_ref(),
            ) {
                Ok(access) => access,
                Err(reason) => return FriendRequestDecision::Reject(reason),
            };
            let granted_secret = match generate_friend_secret() {
                Ok(secret) => secret,
                Err(err) => {
                    tracing::error!(error = %err, "failed to generate CSPRNG friend secret");
                    return FriendRequestDecision::Reject(
                        "Errore interno generazione credenziali".to_owned(),
                    );
                }
            };
            let host_tag = active_tag_for_req
                .read()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_else(|| {
                    let fallback_u = default_windows_username();
                    let code = generate_unique_discriminator(&cert_for_req, &fallback_u, &[], &[]);
                    format_user_tag(&fallback_u, &code)
                });
            let effective_port = if req.from_port == 0 {
                DEFAULT_PORT
            } else {
                req.from_port
            };
            let mut effective_lan_ip = req.from_lan_ip.clone();
            let mut effective_ts_ip = req.from_tailscale_ip.clone();
            if !req.is_relayed {
                if let IpAddr::V4(v4) = req.remote_addr.ip() {
                    let o = v4.octets();
                    let is_ts = o[0] == 100 && (o[1] & 0xC0) == 0x40;
                    if is_ts && effective_ts_ip.is_none() {
                        effective_ts_ip = Some(v4.to_string());
                    } else if v4.is_private() && effective_lan_ip.is_none() {
                        effective_lan_ip = Some(v4.to_string());
                    }
                }
            }
            let current_sig = sig_cfg_for_req.lock().ok().and_then(|g| g.clone());
            let clean_from_vid = req.from_velox_id.trim();
            let inv_suffix: String = clean_from_vid
                .strip_prefix("VLX-")
                .unwrap_or(clean_from_vid)
                .chars()
                .take(60)
                .collect();
            let invite_velox_id = format!("INV-{inv_suffix}");

            let local_invite = FriendEntry {
                velox_id: invite_velox_id,
                user_tag: Some(req.from_tag.clone()),
                name: req.from_name.clone(),
                cert_sha256: req.from_cert_sha256.clone(),
                friend_secret: granted_secret.clone(),
                access: chosen_access,
                os: "invite".to_owned(),
                port: effective_port,
                lan_ip: effective_lan_ip.clone(),
                public_endpoint: None,
                tailscale_ip: effective_ts_ip.clone(),
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            };
            let remote_friend = FriendEntry {
                velox_id: req.from_velox_id.clone(),
                user_tag: Some(req.from_tag.clone()),
                name: req.from_name.clone(),
                cert_sha256: req.from_cert_sha256.clone(),
                friend_secret: req.proposed_secret.clone(),
                access: chosen_access,
                os: req.from_os.clone(),
                port: effective_port,
                lan_ip: effective_lan_ip,
                public_endpoint: None,
                tailscale_ip: effective_ts_ip,
                signaling_server: current_sig,
                mac_address: None,
                inbox_pubkey: None,
            };

            let save_res = service::with_friends_store_lock(|| {
                let mut staged = if friends_path_for_req.is_file() {
                    FriendsStore::load(&friends_path_for_req)
                } else {
                    friends_for_req
                        .read()
                        .map(|g| g.clone())
                        .unwrap_or_default()
                };
                staged.upsert(local_invite)?;
                staged.upsert(remote_friend)?;
                staged
                    .save(&friends_path_for_req)
                    .map_err(|e| format_config_write_error(&e))?;
                apply_shared_secret_acl_if_needed(&friends_path_for_req);
                if let Ok(mut guard) = friends_for_req.write() {
                    *guard = staged;
                }
                Ok::<(), String>(())
            });
            if let Err(err) = save_res {
                tracing::error!(error = %err, "failed to persist accepted friend request");
                return FriendRequestDecision::Reject(
                    "Errore salvataggio amico sull'host".to_owned(),
                );
            }

            notify_ui_for_req();
            tracing::info!(
                from_tag = %req.from_tag,
                access = ?chosen_access,
                "accepted mutual friend request and persisted credentials"
            );
            let live_host_name = device_name_for_req
                .read()
                .ok()
                .map(|g| g.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| fallback_host_name_for_req.clone());
            FriendRequestDecision::Accept {
                access: chosen_access,
                host_tag,
                host_velox_id: velox_id_for_req.clone(),
                host_name: live_host_name,
                host_os: "windows".to_owned(),
                granted_secret,
            }
        });
        server.set_friend_request_hook(Some(friend_request_hook));

        let discovery_handle = match start_discovery_responder_with_controls(
            DiscoveryConfig {
                host_name: host_name.clone(),
                velox_id: Some(velox_id.clone()),
                user_tag: Arc::clone(&active_user_tag),
                lan_ip: primary_lan_ip.clone(),
                tailscale_ip: tailscale_ip.clone(),
                port: server.local_addr().port(),
                shutdown: Arc::clone(&shutdown),
            },
            Arc::clone(&active_device_name),
            Arc::clone(&host_accepting_connections),
        ) {
            Ok(handle) => Some(handle),
            Err(err) => {
                tracing::warn!(error = %err, "Velox UDP discovery responder unavailable");
                None
            }
        };

        let update_server_handle = updater::start_update_server(
            id_dir.join("updates"),
            tailscale_ip.as_deref(),
            Arc::clone(&shutdown),
        );

        let server_for_disconnect = Arc::clone(&server);
        let manual_kick_tracker: Arc<Mutex<(Option<Instant>, std::collections::HashSet<u64>)>> =
            Arc::new(Mutex::new((None, std::collections::HashSet::new())));
        let kick_tracker_for_badge = Arc::clone(&manual_kick_tracker);
        let rt_for_disconnect = tokio::runtime::Handle::current();
        let on_disconnect_client: crate::tray::DisconnectClientCallback = Arc::new(move |mode| {
            if let Ok(mut guard) = kick_tracker_for_badge.lock() {
                guard.0 = Some(Instant::now());
            }
            let srv = Arc::clone(&server_for_disconnect);
            rt_for_disconnect.spawn(async move {
                match mode {
                    session_badge::BadgeKickMode::KickNow => {
                        let _ = srv.kick_active_client("Espulso dall'host", None).await;
                    }
                    session_badge::BadgeKickMode::KickAndBlock5m => {
                        let _ = srv
                            .kick_active_client(
                                "Espulso dall'host (bloccato 5 min)",
                                Some(Duration::from_secs(300)),
                            )
                            .await;
                    }
                }
            });
        });

        let server_for_target_disconnect = Arc::clone(&server);
        let kick_tracker_for_target = Arc::clone(&manual_kick_tracker);
        let rt_for_target_disconnect = tokio::runtime::Handle::current();
        let on_disconnect_target: crate::tray::DisconnectTargetCallback = Arc::new(move |req| {
            if let Some(cid) = req.target_client_id {
                if let Ok(mut guard) = kick_tracker_for_target.lock() {
                    guard.1.insert(cid);
                }
            }
            let tracker_async = Arc::clone(&kick_tracker_for_target);
            let srv = Arc::clone(&server_for_target_disconnect);
            rt_for_target_disconnect.spawn(async move {
                let clients = srv.connected_clients_info().await;
                for cid in select_matching_client_ids(&clients, &req) {
                    if let Ok(mut guard) = tracker_async.lock() {
                        guard.1.insert(cid);
                    }
                }
                let kicked = kick_matching_connected_clients(&srv, &req).await;
                tracing::info!(
                    target_client_id = ?req.target_client_id,
                    target_client_name = ?req.target_client_name,
                    kicked,
                    "handled targeted per-client disconnect request"
                );
            });
            Ok(())
        });

        let server_for_accepting = Arc::clone(&server);
        let accepting_flag_for_cb = Arc::clone(&host_accepting_connections);
        let dirty_for_accepting = Arc::clone(&live_status_dirty);
        let on_accepting_connections_changed: crate::tray::AcceptingConnectionsCallback =
            Arc::new(move |accepting: bool| {
                accepting_flag_for_cb.store(accepting, Ordering::Release);
                server_for_accepting.set_accepting_connections(accepting);
                dirty_for_accepting.store(true, Ordering::Release);
            });

        let active_client_info: Arc<Mutex<Option<(session_badge::RemoteSessionBadgeInfo, u64)>>> =
            Arc::new(Mutex::new(None));
        let active_client_telemetry: Arc<Mutex<ActiveClientTelemetryState>> =
            Arc::new(Mutex::new(ActiveClientTelemetryState::default()));
        let mut local_mac = discovery::discover_primary_lan_mac().unwrap_or_default();

        let tray_handle = if opts.enable_tray && !opts.system_host_mode {
            start_tray(TrayConfig {
                host_name: host_name.clone(),
                active_device_name: Arc::clone(&active_device_name),
                velox_id: velox_id.clone(),
                initial_user_tag: active_user_tag.read().ok().and_then(|g| g.clone()),
                active_user_tag: Arc::clone(&active_user_tag),
                cert_sha256: server.cert_sha256().to_owned(),
                pairing_uri: pairing_uri.clone(),
                tailscale_uri,
                lan_ip: primary_lan_ip.clone(),
                tailscale_ip: tailscale_ip.clone(),
                port: server.local_addr().port(),
                pairing_code: server.pairing_code().to_owned(),
                fps: host_max_fps,
                elevated,
                running_as_system,
                companion_service_mode: false,
                live_status_dir: None,
                show_on_start: opts.show_dashboard_on_start,
                config_dir: id_dir.clone(),
                initial_access_key,
                initial_signaling_server,
                friends_store: Arc::clone(&friends_store),
                network_snapshot: Arc::clone(&network_snapshot),
                on_access_key_saved: Some(on_access_key_saved),
                on_signaling_saved: Some(on_signaling_saved),
                on_disconnect_client: Some(on_disconnect_client),
                on_disconnect_target: Some(on_disconnect_target),
                on_accepting_connections_changed: Some(on_accepting_connections_changed),
                shutdown: Arc::clone(&shutdown),
            })
        } else {
            None
        };

        if let Ok(mut guard) = tray_notifier_slot.lock() {
            *guard = tray_handle.as_ref().map(|t| t.status_notifier());
        }

        // Fortress Stealth Policy: NEVER ask the home router via UPnP to open a public WAN port
        // automatically unless `host_allow_public_wan` is explicitly enabled in settings.json.
        let nat_upnp_thread = if current_settings.host_allow_public_wan {
            spawn_nat_upnp_thread(NatUpnpTaskConfig {
                host_port: server.local_addr().port(),
                initial_lan_ip: primary_lan_ip.clone(),
                network_snapshot: Arc::clone(&network_snapshot),
                upnp_active: Arc::clone(&upnp_active),
                live_status_dirty: Arc::clone(&live_status_dirty),
                shutdown: Arc::clone(&shutdown),
                notify_ui: Arc::clone(&notify_ui),
            })
        } else {
            tracing::info!(
                "Fortress stealth mode active: UPnP port forwarding disabled; unsolicited public WAN UDP packets are silently dropped pre-QUIC"
            );
            None
        };

        let raw_signaling_rx = server.take_signaling_rx();
        let (legacy_signaling_rx, stun_rx, signaling_demux_task) = match raw_signaling_rx {
            Some(mut raw_rx) => {
                let (legacy_tx, legacy_rx) = mpsc::channel::<(SocketAddr, Vec<u8>)>(64);
                let (stun_tx, stun_rx) = mpsc::channel::<(SocketAddr, Vec<u8>)>(32);
                let demux_shutdown = Arc::clone(&shutdown);
                let demux_handle = tokio::spawn(async move {
                    while let Some((src, data)) = raw_rx.recv().await {
                        if demux_shutdown.load(Ordering::Relaxed) {
                            break;
                        }
                        if velox_core::nat::is_stun_binding_success(&data) {
                            let _ = stun_tx.try_send((src, data));
                        } else {
                            let _ = legacy_tx.try_send((src, data));
                        }
                    }
                });
                (Some(legacy_rx), Some(stun_rx), Some(demux_handle))
            }
            None => (None, None, None),
        };
        let signaling_auth_token = derive_persistent_signaling_auth_token(&id_dir)
            .unwrap_or([0xA5u8; SIGNAL_AUTH_TOKEN_LEN]);
        let signaling_task = spawn_signaling_task(SignalingTaskConfig {
            server: Arc::clone(&server),
            signaling_rx: legacy_signaling_rx,
            velox_id: velox_id.clone(),
            auth_token: signaling_auth_token,
            user_tag: Arc::clone(&active_user_tag),
            settings_path: settings_path.clone(),
            host_port: server.local_addr().port(),
            signaling_server_cfg: Arc::clone(&signaling_server_cfg),
            network_snapshot: Arc::clone(&network_snapshot),
            live_status_dirty: Arc::clone(&live_status_dirty),
            shutdown: Arc::clone(&shutdown),
            notify_ui: Arc::clone(&notify_ui),
        });

        let cloud_signaling_url_cfg: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(
            current_settings
                .effective_cloud_signaling_url()
                .map(ToOwned::to_owned),
        ));
        let cloud_signaling_task = spawn_cloud_signaling_task(CloudSignalingTaskConfig {
            server: Arc::clone(&server),
            stun_rx,
            id_dir: id_dir.clone(),
            friends_path: friends_path.clone(),
            friends_store: Arc::clone(&friends_store),
            velox_id: velox_id.clone(),
            cert_sha256: server.cert_sha256().to_owned(),
            user_tag: Arc::clone(&active_user_tag),
            device_name: Arc::clone(&active_device_name),
            fallback_host_name: host_name.clone(),
            host_port: server.local_addr().port(),
            cloud_signaling_url_cfg: Arc::clone(&cloud_signaling_url_cfg),
            network_snapshot: Arc::clone(&network_snapshot),
            live_status_dirty: Arc::clone(&live_status_dirty),
            shutdown: Arc::clone(&shutdown),
            notify_ui: Arc::clone(&notify_ui),
        });

        let publish_live_status = || {
            let snap = network_snapshot
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let active_client_snap = active_client_info
                .lock()
                .ok()
                .and_then(|g| g.clone());
            let active_tel_snap = active_client_telemetry
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let (
                active_client_name,
                active_client_ip,
                active_client_platform,
                active_client_view_only,
                active_client_location,
                active_client_since_unix,
                active_client_count,
                active_client_names,
                active_client_rtt_ms,
                active_client_battery_pct,
                active_client_charging,
                active_client_network_kind,
            ) = match active_client_snap {
                Some((info, since)) => (
                    Some(info.client_name),
                    Some(info.client_ip),
                    Some(info.client_platform),
                    info.view_only,
                    Some(info.location),
                    Some(since),
                    info.connected_count.max(1),
                    info.client_names,
                    active_tel_snap.rtt_ms,
                    active_tel_snap.battery_pct,
                    active_tel_snap.charging,
                    active_tel_snap.network_kind,
                ),
                None => (
                    None,
                    None,
                    None,
                    false,
                    None,
                    None,
                    0,
                    Vec::new(),
                    None,
                    None,
                    false,
                    None,
                ),
            };
            let status = ServiceLiveStatus {
                pid: std::process::id(),
                port: server.local_addr().port(),
                pairing_code: server.pairing_code().to_owned(),
                cert_sha256: server.cert_sha256().to_owned(),
                velox_id: velox_id.clone(),
                user_tag: active_user_tag.read().ok().and_then(|g| g.clone()),
                device_name: active_device_name
                    .read()
                    .ok()
                    .map(|g| g.clone())
                    .unwrap_or_else(|| host_name.clone()),
                host_accepting_connections: host_accepting_connections.load(Ordering::Acquire),
                lan_ip: snap.lan_ip,
                tailscale_ip: snap.tailscale_ip,
                public_endpoint: snap.public_endpoint,
                upnp_active: snap.upnp_active,
                signaling_status: snap.signaling_status,
                running_as_system,
                active_client_name,
                active_client_ip,
                active_client_platform,
                active_client_view_only,
                active_client_location,
                active_client_since_unix,
                active_client_count,
                active_client_names,
                active_client_rtt_ms,
                active_client_battery_pct,
                active_client_charging,
                active_client_network_kind,
            };
            service::write_live_status(&id_dir, &status);
        };
        if opts.system_host_mode {
            publish_live_status();
            live_status_dirty.store(false, Ordering::Release);
        }

        // Audio loopback capture -> QUIC audio datagrams (supports live per-app echo cancel & mute).
        // When host loopback audio is disabled, no loopback exists so HostMicRenderer cannot loop.
        let self_pid_loopback_excluded = Arc::new(AtomicBool::new(!opts.enable_audio));
        let (audio_tx, mut audio_rx) = mpsc::channel::<AudioPacket>(16);
        let mut wasapi_handle: Option<WasapiHandle> = if opts.enable_audio {
            spawn_wasapi_instance(
                current_settings.host_audio_exclude_process.clone(),
                &audio_muted,
                &audio_tx,
                &client_active,
                Arc::clone(&self_pid_loopback_excluded),
                start_instant,
            )
        } else {
            None
        };
        let audio_tx_template = if opts.enable_audio {
            Some(audio_tx)
        } else {
            drop(audio_tx);
            None
        };

        let audio_server = Arc::clone(&server);
        let audio_task = tokio::spawn(async move {
            let mut audio_frame_id = 1u32;
            while let Some(pkt) = audio_rx.recv().await {
                if !audio_server.has_client().await {
                    continue;
                }
                if let Err(err) = audio_server
                    .send_media_frame(
                        audio_frame_id,
                        pkt.timestamp_us,
                        MediaKind::Audio,
                        CodecId::Opus,
                        false,
                        &pkt.opus,
                    )
                    .await
                {
                    tracing::warn!(
                        frame_id = audio_frame_id,
                        bytes = pkt.opus.len(),
                        error = %err,
                        "failed to send audio media frame"
                    );
                }
                audio_frame_id = audio_frame_id.wrapping_add(1).max(1);
            }
        });

        // Video capture + hardware encode -> QUIC video transport (capacity 4 = ~66ms burst cushion
        // for mobile/WAN BBR pacing without adding latency on uncongested links).
        let (video_tx, mut video_rx) = mpsc::channel::<EncodedVideoOut>(4);
        let (cursor_tx, mut cursor_rx) = mpsc::channel::<velox_core::CursorShapeData>(8);
        let video_state = VideoPipelineState {
            server: Arc::clone(&server),
            shutdown: Arc::clone(&shutdown),
            client_active: Arc::clone(&client_active),
            kvm_only_mode: Arc::clone(&kvm_only_mode),
            force_keyframe: Arc::clone(&force_keyframe),
            target_bitrate_kbps: Arc::clone(&target_bitrate_kbps),
            target_max_width: Arc::clone(&target_max_width),
            target_max_height: Arc::clone(&target_max_height),
            target_fps: Arc::clone(&target_fps),
            active_codec: Arc::clone(&active_codec),
            active_chroma: Arc::clone(&active_chroma),
            active_display_index: Arc::clone(&active_display_index),
            last_capture_us: Arc::clone(&last_capture_us),
            last_encode_us: Arc::clone(&last_encode_us),
            zero_copy_active: Arc::clone(&zero_copy_active),
            start_instant,
        };
        let video_thread = std::thread::Builder::new()
            .name("velox-video".to_owned())
            .spawn(move || run_video_pipeline_thread(video_state, video_tx, cursor_tx))
            .map_err(|e| HostError::Runtime(format!("failed to spawn video thread: {e}")))?;

        let cursor_server = Arc::clone(&server);
        let cursor_task = tokio::spawn(async move {
            while let Some(shape) = cursor_rx.recv().await {
                let _ = cursor_server.send_cursor_shape(shape).await;
            }
        });

        let video_server = Arc::clone(&server);
        let video_force_kf = Arc::clone(&force_keyframe);
        let video_kvm_only = Arc::clone(&kvm_only_mode);
        let video_task = tokio::spawn(async move {
            let mut video_frame_id = 1u32;
            while let Some(frame) = video_rx.recv().await {
                if !video_server.has_client().await || video_kvm_only.load(Ordering::Acquire) {
                    continue;
                }
                if let Err(err) = video_server
                    .send_media_frame(
                        video_frame_id,
                        frame.timestamp_us,
                        MediaKind::Video,
                        frame.codec,
                        frame.is_keyframe,
                        &frame.data,
                    )
                    .await
                {
                    tracing::warn!(
                        frame_id = video_frame_id,
                        codec = ?frame.codec,
                        is_keyframe = frame.is_keyframe,
                        bytes = frame.data.len(),
                        error = %err,
                        "failed to send video media frame; requesting recovery keyframe"
                    );
                    video_force_kf.store(true, Ordering::Release);
                }
                video_frame_id = video_frame_id.wrapping_add(1).max(1);
            }
        });

        // Dedicated Win32 clipboard message-window daemon (instant WM_CLIPBOARDUPDATE, WIC PNG/DIB,
        // CF_HDROP files, and UAC/Winlogon desktop-switch recovery for VeloxService).
        let (clipboard_daemon, clipboard_handle, clip_event_rx) = match HostClipboardDaemon::start()
        {
            Ok((daemon, rx)) => {
                let handle = daemon.handle();
                (Some(daemon), Some(handle), Some(rx))
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to start HostClipboardDaemon; clipboard sync disabled");
                (None, None, None)
            }
        };

        let velox_drive_enabled_flag =
            Arc::new(AtomicBool::new(current_settings.velox_drive_enabled));
        let (drive_sync_done_tx, mut drive_sync_done_rx) =
            mpsc::unbounded_channel::<(u32, String)>();
        let drive_merged_tx = drive_sync_done_tx.clone();
        let on_velox_drive_merged: Option<Arc<dyn Fn(u32) + Send + Sync>> =
            Some(Arc::new(move |merged_count: u32| {
                if merged_count > 0 {
                    let msg = crate::i18n::pick(
                        format!("Velox Drive aggiornato (+{merged_count} file)"),
                        format!("Velox Drive updated (+{merged_count} files)"),
                    );
                    let _ = drive_merged_tx.send((merged_count, msg));
                }
            }));

        // Register bidirectional Ag-Sync QUIC 0x05 handler (Push -> desktop receive dir + CF_HDROP,
        // VeloxDrive -> additive per-file merge into Velox Drive, ListDir/Pull -> active user's safe
        // folders excluding ProgramData\Velox and AppData).
        server.set_file_sync_handler(Some(file_sync_host::build_host_file_sync_handler(
            clipboard_handle.clone(),
            Arc::clone(&velox_drive_enabled_flag),
            on_velox_drive_merged,
            Arc::clone(&shutdown),
        )));

        let host_clipboard_history: Arc<Mutex<ClipboardHistory>> =
            Arc::new(Mutex::new(ClipboardHistory::new()));
        service::clear_clipboard_history_ipc(&id_dir);
        service::clear_host_file_push_status(&id_dir);
        service::clear_notifications_and_rezume_ipc(&id_dir);

        let clip_server = Arc::clone(&server);
        let clip_shutdown = Arc::clone(&shutdown);
        let clip_push_guard = Arc::new(ClipboardFilePushGuard::new());
        let clip_history_for_task = Arc::clone(&host_clipboard_history);
        let clip_id_dir = id_dir.clone();
        let clip_device_name = Arc::clone(&active_device_name);
        let clipboard_task = tokio::spawn(async move {
            let Some(mut rx) = clip_event_rx else {
                return;
            };
            while let Some(ev) = rx.recv().await {
                if clip_shutdown.load(Ordering::Relaxed) {
                    break;
                }
                if !clip_server.has_client().await {
                    continue;
                }
                match ev {
                    LocalClipboardEvent::Payload(payload) => {
                        let text_copy = match &payload {
                            ClipboardPayload::Text { content, .. } => Some(content.clone()),
                            _ => None,
                        };
                        if let Err(err) = clip_server.send_clipboard(payload).await {
                            tracing::warn!(error = %err, "failed to send clipboard payload");
                        }
                        if let Some(text) = text_copy {
                            let source_name = clip_device_name
                                .read()
                                .ok()
                                .map(|g| g.clone())
                                .unwrap_or_else(|| "Windows PC".to_owned());
                            if let Some(v2_payload) = build_aether_clipboard_payload(
                                &text,
                                &source_name,
                                current_unix_ms_u64(),
                            ) {
                                let _ = clip_server.send_clipboard_v2(v2_payload).await;
                            }
                            record_host_clipboard_history_entry(
                                &clip_history_for_task,
                                &clip_id_dir,
                                &text,
                                false,
                                Some(&source_name),
                            );
                        }
                    }
                    LocalClipboardEvent::FilesCopied { paths, hash } => {
                        let srv = Arc::clone(&clip_server);
                        let guard = Arc::clone(&clip_push_guard);
                        let sd = Arc::clone(&clip_shutdown);
                        tokio::spawn(async move {
                            file_sync_host::push_clipboard_files_to_client(
                                srv, paths, hash, guard, sd,
                            )
                            .await;
                        });
                    }
                }
            }
        });

        // Main event & shutdown coordination loop.
        let mut shutdown_poll = tokio::time::interval(Duration::from_millis(100));
        shutdown_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut telemetry_poll = tokio::time::interval(HOST_TELEMETRY_INTERVAL);
        telemetry_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_live_sync = Instant::now();
        let mut last_settings_poll = Instant::now();
        let mut last_media_poll = Instant::now();
        let mut last_telemetry_v2_broadcast = Instant::now();
        let mut last_ipc_request_poll = Instant::now();
        let mut peer_telemetry: HashMap<u64, AetherDeviceTelemetry> = HashMap::new();
        let mut rezume_inbox: Vec<service::IpcRezumeItem> = Vec::new();
        let mut drop_inbox = DropStore::new();
        let mut bridged_notifications: Vec<service::IpcBridgedNotification> = Vec::new();
        let mut bridged_notification_owners: HashMap<String, u64> = HashMap::new();
        let mut phone_state_client_id: Option<u64> = None;
        let mut phone_data_state: Option<service::PhoneDataStateIpc> = None;
        let mut partial_photo_downloads: HashMap<(u64, String), PartialPhotoDownload> =
            HashMap::new();
        let mut prev_call_state_by_client: HashMap<u64, AetherCallState> = HashMap::new();
        let mut call_pause_owner_client_id: Option<u64> = None;
        let mut last_media_snapshot_reply_at: Option<Instant> = None;
        let last_media_snapshot: Arc<Mutex<Option<AetherMediaControl>>> =
            Arc::new(Mutex::new(None));
        let media_poll_in_flight = Arc::new(AtomicBool::new(false));
        let media_snapshot_in_flight = Arc::new(AtomicBool::new(false));
        let active_host_file_push: ActiveHostFilePushSlot = Arc::new(Mutex::new(None));
        let mut live_sync_count: u64 = 0;
        let access_key_path = id_dir.join("access.key");
        let signaling_conf_path = id_dir.join(SIGNALING_CONF_FILENAME);
        let mut last_access_key_stamp = file_stamp(&access_key_path);
        let mut last_friends_stamp = file_stamp(&friends_path);
        let mut last_signaling_stamp = file_stamp(&signaling_conf_path);
        let mut active_client_remote: Option<(SocketAddr, String, bool)> = None;
        let mut last_power_action: Option<Instant> = None;
        let power_action_in_flight = Arc::new(AtomicBool::new(false));
        let mut media_action_limiter = MediaActionRateLimiter::new();
        let mut last_open_url: Option<Instant> = None;
        let open_url_in_flight = Arc::new(AtomicBool::new(false));
        let pending_host_volume: PendingHostVolumeSlot = Arc::new(Mutex::new(None));
        let host_volume_worker_running = Arc::new(AtomicBool::new(false));
        let mut privacy_curtain: Option<PrivacyCurtain> = None;
        let server_for_rumble = Arc::clone(&server);
        let rt_for_rumble = tokio::runtime::Handle::current();
        let mut vigem_manager = ViGEmManager::new(Some(Arc::new(move |idx, large, small| {
            let srv = Arc::clone(&server_for_rumble);
            rt_for_rumble.spawn(async move {
                let _ = srv.send_gamepad_rumble(idx, large, small).await;
            });
        })));
        let mic_renderer =
            HostMicRenderer::spawn_with_loopback_exclusion(Arc::clone(&self_pid_loopback_excluded));
        let laser_overlay = laser_overlay::LaserOverlayController::new();
        let mut active_virtual_display: Option<display_mgr::VirtualDisplaySession> = None;
        let mut prev_display_before_vdd: Option<u8> = None;
        let mut companion_v3_state = service::CompanionV3StateIpc {
            vigem_available: crate::input::gamepad::is_vigem_available(),
            virtual_display_installed: display_mgr::is_virtual_display_adapter_installed(),
            updated_unix: current_unix_ms_u64() / 1000,
            ..Default::default()
        };
        let _ = service::ensure_companion_v3_cmd_file_initialized(&id_dir);
        let _ = service::write_companion_v3_state_ipc(&id_dir, &companion_v3_state);
        let vigem_install_in_flight = Arc::new(AtomicBool::new(false));
        let (vigem_install_tx, mut vigem_install_rx) =
            mpsc::unbounded_channel::<(Result<(), String>, Option<u64>, bool)>();
        let mut requested_app_icons: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut gamepad_active_clients: std::collections::HashSet<u64> =
            std::collections::HashSet::new();
        let mut connected_android_clients: std::collections::HashSet<u64> =
            std::collections::HashSet::new();
        let mut webcam_active_client_id: Option<u64> = None;
        let mut webcam_shm_publisher: Option<service::WebcamShmPublisher> = None;
        let mut pending_biometric_challenge: Option<([u8; 16], Instant, u64)> = None;
        let mut near_lock_deadline: Option<Instant> = None;
        let ctrl_c = tokio::signal::ctrl_c();
        tokio::pin!(ctrl_c);

        loop {
            tokio::select! {
                _ = &mut ctrl_c => {
                    tracing::info!("Ctrl+C received; shutting down Velox Host");
                    shutdown.store(true, Ordering::SeqCst);
                    break;
                }
                _ = async {
                    if let Some(dl) = near_lock_deadline {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(dl)).await;
                    }
                }, if near_lock_deadline.is_some() => {
                    near_lock_deadline = None;
                    if connected_android_clients.is_empty()
                        && current_settings.near_lock_on_phone_disconnect
                        && current_settings.host_accepting_connections
                        && !shutdown.load(Ordering::Relaxed)
                    {
                        companion_v3_state.near_lock_trigger_seq =
                            companion_v3_state.near_lock_trigger_seq.saturating_add(1);
                        companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                        let _ = service::write_companion_v3_state_ipc(&id_dir, &companion_v3_state);
                        tracing::info!(
                            seq = companion_v3_state.near_lock_trigger_seq,
                            "Near-Lock 5s grace expired with zero connected Android phones; triggering Near-Lock"
                        );
                    }
                }
                Some((install_res, req_cid, auto_plug_after)) = vigem_install_rx.recv() => {
                    companion_v3_state.vigem_installing = false;
                    companion_v3_state.vigem_available = crate::input::gamepad::is_vigem_available();
                    match install_res {
                        Ok(()) if companion_v3_state.vigem_available => {
                            if auto_plug_after {
                                match vigem_manager.plug_controller(0) {
                                    Ok(()) => {
                                        if let Some(cid) = req_cid.or(phone_state_client_id) {
                                            gamepad_active_clients.insert(cid);
                                            let _ = server
                                                .send_companion_v3_to(
                                                    cid,
                                                    make_companion_v3(
                                                        AetherCompanionPayload::GamepadModeRequest {
                                                            enabled: true,
                                                            controller_idx: 0,
                                                        },
                                                    ),
                                                )
                                                .await;
                                        }
                                        companion_v3_state.gamepad_plugged =
                                            vigem_manager.is_controller_plugged(0);
                                        companion_v3_state.gamepad_mode_active = true;
                                        companion_v3_state.last_gamepad_status = Some(
                                            crate::i18n::tr("Controller Xbox 360 attivo")
                                                .to_owned(),
                                        );
                                    }
                                    Err(err) => {
                                        companion_v3_state.gamepad_plugged = false;
                                        companion_v3_state.last_gamepad_status = Some(err);
                                    }
                                }
                            } else {
                                companion_v3_state.last_gamepad_status = Some(
                                    crate::i18n::tr("Driver Xbox (ViGEmBus) pronto").to_owned(),
                                );
                            }
                        }
                        Ok(()) => {
                            companion_v3_state.last_gamepad_status = Some(
                                crate::i18n::tr("Driver Xbox installato, riavvio richiesto")
                                    .to_owned(),
                            );
                        }
                        Err(err) => {
                            companion_v3_state.last_gamepad_status = Some(err);
                        }
                    }
                    companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                    let _ = service::write_companion_v3_state_ipc(&id_dir, &companion_v3_state);
                }
                Some((synced_count, status_msg)) = drive_sync_done_rx.recv() => {
                    companion_v3_state.drive_last_sync_unix = Some(current_unix_ms_u64() / 1000);
                    companion_v3_state.drive_synced_files = synced_count;
                    companion_v3_state.drive_status = Some(status_msg);
                    companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                    let _ = service::write_companion_v3_state_ipc(&id_dir, &companion_v3_state);
                }
                _ = telemetry_poll.tick() => {
                    if client_active.load(Ordering::Relaxed) && server.has_client().await {
                        let capture_us = last_capture_us.load(Ordering::Relaxed);
                        let encode_us = last_encode_us.load(Ordering::Relaxed);
                        let act_disp = active_display_index
                            .load(Ordering::Acquire)
                            .min((MAX_DISPLAYS - 1) as u8);
                        let disp_count = u8::try_from(displays_cache.len())
                            .unwrap_or(1)
                            .clamp(1, MAX_DISPLAYS as u8);
                        let zc = zero_copy_active.load(Ordering::Acquire);
                        let fec = server.is_fec_active_for_client();
                        let _ = server
                            .send_host_telemetry(capture_us, encode_us, act_disp, disp_count, zc, fec)
                            .await;
                    }
                }
                _ = shutdown_poll.tick() => {
                    if opts.system_host_mode && service::poll_system_host_stop_event() {
                        tracing::info!("VeloxService stop event signaled; shutting down --system-host");
                        shutdown.store(true, Ordering::SeqCst);
                        break;
                    }
                    if shutdown.load(Ordering::Relaxed) {
                        tracing::info!("shutdown signal received; stopping Velox Host");
                        break;
                    }
                    // Clean up Privacy Curtain handle immediately if dismissed locally via Ctrl+Alt+P.
                    if privacy_curtain.as_ref().is_some_and(|c| !c.is_active()) {
                        privacy_curtain = None;
                    }

                    // Event-driven CompanionV3 IPC commands (zero disk I/O when idle unless signaled,
                    // plus periodic fallback while a session is active). Works even with 0 clients
                    // so 1-click `InstallVigemDriver` executes immediately from Settings/Phone view.
                    let active_session_now = client_active.load(Ordering::Relaxed);
                    let companion_cmd_signaled = service::poll_companion_v3_cmd_event();
                    if companion_cmd_signaled
                        || (active_session_now
                            && last_ipc_request_poll.elapsed() >= Duration::from_millis(300))
                    {
                        let cmds = service::take_companion_v3_commands(&id_dir);
                        if !cmds.is_empty() {
                            let mut state_dirty = false;
                            let connected_snapshot = server.connected_clients_info().await;
                            let resolve_phone_cid = |preferred: Option<u64>| -> Option<u64> {
                                let is_android_full_control = |c: &velox_core::transport::ConnectedClientInfo| {
                                    c.access_level == AccessLevel::FullControl
                                        && (connected_android_clients.contains(&c.client_id)
                                            || c.platform == PlatformKind::Android)
                                };
                                preferred
                                    .filter(|cid| {
                                        connected_snapshot
                                            .iter()
                                            .any(|c| c.client_id == *cid && is_android_full_control(c))
                                    })
                                    .or_else(|| {
                                        phone_state_client_id.filter(|cid| {
                                            connected_snapshot
                                                .iter()
                                                .any(|c| c.client_id == *cid && is_android_full_control(c))
                                        })
                                    })
                                    .or_else(|| {
                                        connected_snapshot
                                            .iter()
                                            .find(|c| is_android_full_control(c))
                                            .map(|c| c.client_id)
                                    })
                            };

                            for env in cmds {
                                let target_cid = resolve_phone_cid(env.target_client_id);
                                match env.command {
                                    service::IpcCompanionV3Command::SetGamepadMode { enabled } => {
                                        if enabled {
                                            let avail = crate::input::gamepad::is_vigem_available();
                                            companion_v3_state.vigem_available = avail;
                                            if avail {
                                                match vigem_manager.plug_controller(0) {
                                                    Ok(()) => {
                                                        if let Some(cid) = target_cid {
                                                            gamepad_active_clients.insert(cid);
                                                            let _ = server
                                                                .send_companion_v3_to(
                                                                    cid,
                                                                    make_companion_v3(
                                                                        AetherCompanionPayload::GamepadModeRequest {
                                                                            enabled: true,
                                                                            controller_idx: 0,
                                                                        },
                                                                    ),
                                                                )
                                                                .await;
                                                        }
                                                        companion_v3_state.gamepad_plugged =
                                                            vigem_manager.is_controller_plugged(0);
                                                        companion_v3_state.gamepad_mode_active = true;
                                                        companion_v3_state.last_gamepad_status = Some(
                                                            crate::i18n::tr(
                                                                "Controller Xbox 360 attivo",
                                                            )
                                                            .to_owned(),
                                                        );
                                                    }
                                                    Err(err) => {
                                                        companion_v3_state.gamepad_plugged = false;
                                                        companion_v3_state.gamepad_mode_active =
                                                            false;
                                                        companion_v3_state.last_gamepad_status =
                                                            Some(err);
                                                    }
                                                }
                                                state_dirty = true;
                                            } else if !vigem_install_in_flight
                                                .swap(true, Ordering::AcqRel)
                                            {
                                                companion_v3_state.vigem_installing = true;
                                                companion_v3_state.last_gamepad_status = Some(
                                                    crate::i18n::tr(
                                                        "Installazione driver Xbox (ViGEmBus)…",
                                                    )
                                                    .to_owned(),
                                                );
                                                state_dirty = true;
                                                let tx = vigem_install_tx.clone();
                                                let flag = Arc::clone(&vigem_install_in_flight);
                                                drop(tokio::task::spawn_blocking(move || {
                                                    let res = crate::input::gamepad::install_vigem_bus_driver_verified();
                                                    flag.store(false, Ordering::Release);
                                                    let _ = tx.send((res, target_cid, true));
                                                }));
                                            }
                                        } else {
                                            gamepad_active_clients.clear();
                                            vigem_manager.unplug_controller(0);
                                            if let Some(cid) = target_cid {
                                                let _ = server
                                                    .send_companion_v3_to(
                                                        cid,
                                                        make_companion_v3(
                                                            AetherCompanionPayload::GamepadModeRequest {
                                                                enabled: false,
                                                                controller_idx: 0,
                                                            },
                                                        ),
                                                    )
                                                    .await;
                                            }
                                            companion_v3_state.gamepad_plugged = false;
                                            companion_v3_state.gamepad_mode_active = false;
                                            companion_v3_state.last_gamepad_status = None;
                                            state_dirty = true;
                                        }
                                    }
                                    service::IpcCompanionV3Command::InstallVigemDriver => {
                                        let avail = crate::input::gamepad::is_vigem_available();
                                        companion_v3_state.vigem_available = avail;
                                        if avail {
                                            companion_v3_state.last_gamepad_status = Some(
                                                crate::i18n::tr("Driver Xbox (ViGEmBus) già attivo")
                                                    .to_owned(),
                                            );
                                            state_dirty = true;
                                        } else if !vigem_install_in_flight
                                            .swap(true, Ordering::AcqRel)
                                        {
                                            companion_v3_state.vigem_installing = true;
                                            companion_v3_state.last_gamepad_status = Some(
                                                crate::i18n::tr(
                                                    "Installazione driver Xbox (ViGEmBus)…",
                                                )
                                                .to_owned(),
                                            );
                                            state_dirty = true;
                                            let tx = vigem_install_tx.clone();
                                            let flag = Arc::clone(&vigem_install_in_flight);
                                            drop(tokio::task::spawn_blocking(move || {
                                                let res = crate::input::gamepad::install_vigem_bus_driver_verified();
                                                flag.store(false, Ordering::Release);
                                                let _ = tx.send((res, target_cid, false));
                                            }));
                                        }
                                    }
                                    service::IpcCompanionV3Command::SetWebcamMode {
                                        enabled,
                                        front_camera,
                                    } => {
                                        if let Some(cid) = target_cid {
                                            if enabled && webcam_shm_publisher.is_none() {
                                                if let Ok(pub_handle) =
                                                    service::WebcamShmPublisher::open_or_create()
                                                {
                                                    webcam_shm_publisher = Some(pub_handle);
                                                }
                                            }
                                            let pkt = make_companion_v3(
                                                AetherCompanionPayload::WebcamControl {
                                                    enabled,
                                                    front_camera,
                                                    max_dim: 1280,
                                                    fps: 24,
                                                },
                                            );
                                            let _ = server.send_companion_v3_to(cid, pkt).await;
                                            webcam_active_client_id = enabled.then_some(cid);
                                            companion_v3_state.webcam_active = enabled;
                                            companion_v3_state.webcam_front = front_camera;
                                        } else {
                                            webcam_active_client_id = None;
                                            companion_v3_state.webcam_active = false;
                                        }
                                        state_dirty = true;
                                    }
                                    service::IpcCompanionV3Command::CallControl { action } => {
                                        if let Some(cid) = target_cid {
                                            let pkt = make_companion_v3(
                                                AetherCompanionPayload::CallControl { action },
                                            );
                                            let _ = server.send_companion_v3_to(cid, pkt).await;
                                        }
                                    }
                                    service::IpcCompanionV3Command::RequestPhoneApps => {
                                        if let Some(cid) = target_cid {
                                            let pkt = make_companion_v3(
                                                AetherCompanionPayload::PhoneAppsRequest,
                                            );
                                            let _ = server.send_companion_v3_to(cid, pkt).await;
                                        }
                                    }
                                    service::IpcCompanionV3Command::LaunchPhoneApp {
                                        package_name,
                                    } => {
                                        if let Some(cid) = target_cid {
                                            let pkt = make_companion_v3(
                                                AetherCompanionPayload::LaunchPhoneApp {
                                                    package_name,
                                                    mirror_window: false,
                                                },
                                            );
                                            if pkt.validate().is_ok() {
                                                let _ = server.send_companion_v3_to(cid, pkt).await;
                                            }
                                        }
                                    }
                                    service::IpcCompanionV3Command::RequestBiometricVerify {
                                        reason,
                                    } => {
                                        if let Some(cid) = target_cid {
                                            if let Ok(nonce) = generate_csprng_16() {
                                                let pkt = make_companion_v3(
                                                    AetherCompanionPayload::BiometricUnlockRequest {
                                                        challenge_nonce: nonce,
                                                        reason,
                                                    },
                                                );
                                                if pkt.validate().is_ok() {
                                                    pending_biometric_challenge =
                                                        Some((nonce, Instant::now(), cid));
                                                    companion_v3_state.biometric_status = Some(
                                                        format!(
                                                            "pending:{}",
                                                            current_unix_ms_u64() / 1000
                                                        ),
                                                    );
                                                    state_dirty = true;
                                                    let _ =
                                                        server.send_companion_v3_to(cid, pkt).await;
                                                }
                                            }
                                        }
                                    }
                                    service::IpcCompanionV3Command::TriggerVeloxDriveSync => {
                                        if let Some(cid) = target_cid {
                                            companion_v3_state.drive_status = Some(
                                                crate::i18n::tr("Sincronizzazione in corso…")
                                                    .to_owned(),
                                            );
                                            state_dirty = true;
                                            let _ = server
                                                .send_companion_v3_to(
                                                    cid,
                                                    make_companion_v3(
                                                        AetherCompanionPayload::DriveManifestRequest,
                                                    ),
                                                )
                                                .await;
                                        }
                                    }
                                }
                            }
                            if state_dirty {
                                companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                let _ = service::write_companion_v3_state_ipc(
                                    &id_dir,
                                    &companion_v3_state,
                                );
                            }
                        }
                    }

                    // Active-session-only (Quiet-When-Idle: 0% CPU and 0 I/O when 0 clients):
                    // 1) Dashboard clipboard push IPC (`clipboard_push.json` / `CLIPBOARD_PUSH_EVENT`)
                    // 2) Dashboard host-to-client file push IPC (`host_file_push.json` / cancel event)
                    // 3) 1.5s diff-based `MediaControlV2` volume + Now Playing push.
                    if client_active.load(Ordering::Relaxed) {
                        let periodic_ipc =
                            last_ipc_request_poll.elapsed() >= Duration::from_millis(300);
                        if periodic_ipc {
                            last_ipc_request_poll = Instant::now();
                        }

                        if service::poll_clipboard_push_event() || periodic_ipc {
                            if let Some((clip_text, req_source)) =
                                service::take_clipboard_push_request(&id_dir)
                            {
                                let effective_source = if req_source.trim().is_empty() {
                                    active_device_name
                                        .read()
                                        .ok()
                                        .map(|g| g.clone())
                                        .unwrap_or_else(|| host_name.clone())
                                } else {
                                    req_source
                                };
                                let legacy_payload = ClipboardPayload::Text {
                                    hash: clipboard_hash(&clip_text),
                                    content: clip_text.clone(),
                                };
                                let _ = server.send_clipboard(legacy_payload).await;
                                if let Some(v2_payload) = build_aether_clipboard_payload(
                                    &clip_text,
                                    &effective_source,
                                    current_unix_ms_u64(),
                                ) {
                                    let _ = server.send_clipboard_v2(v2_payload).await;
                                }
                                record_host_clipboard_history_entry(
                                    &host_clipboard_history,
                                    &id_dir,
                                    &clip_text,
                                    false,
                                    Some(&effective_source),
                                );
                            }
                        }

                        if service::poll_host_file_push_cancel() {
                            if let Ok(guard) = active_host_file_push.lock() {
                                if let Some((_, ref flag)) = *guard {
                                    flag.store(true, Ordering::SeqCst);
                                }
                            }
                        }

                        if service::poll_host_file_push_event() || periodic_ipc {
                            if let Some(push_req) = service::take_host_file_push_request(&id_dir) {
                                let srv = Arc::clone(&server);
                                let cfg_dir = id_dir.clone();
                                let slot = Arc::clone(&active_host_file_push);
                                let sd = Arc::clone(&shutdown);
                                tokio::spawn(async move {
                                    execute_host_file_push_request(srv, cfg_dir, push_req, slot, sd)
                                        .await;
                                });
                            }
                        }

                        if service::poll_rezume_push_event() || periodic_ipc {
                            if let Some(item) = service::take_rezume_push_request(&id_dir) {
                                let effective_source = if item.source_device.trim().is_empty() {
                                    active_device_name
                                        .read()
                                        .ok()
                                        .map(|g| g.clone())
                                        .unwrap_or_else(|| host_name.clone())
                                } else {
                                    item.source_device.clone()
                                };
                                let handoff = AetherRezumeHandoff {
                                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                    handoff_id: item.handoff_id,
                                    kind: item.kind,
                                    title: item.title,
                                    payload: item.payload,
                                    position_secs: item.position_secs,
                                    source_device: sanitize_aether_single_line(
                                        &effective_source,
                                        MAX_AETHER_ID_BYTES,
                                    ),
                                };
                                if handoff.validate().is_ok() {
                                    if let Err(err) = server.send_rezume_v2(handoff, None).await {
                                        tracing::debug!(
                                            error = %err,
                                            "failed to forward host ReZume push to clients"
                                        );
                                    }
                                }
                            }
                        }

                        if service::poll_drop_push_event() || periodic_ipc {
                            if let Some(mut drop_msg) = service::take_drop_push_request(&id_dir) {
                                if drop_msg.sender_device.trim().is_empty() {
                                    let effective_sender = active_device_name
                                        .read()
                                        .ok()
                                        .map(|g| g.clone())
                                        .unwrap_or_else(|| host_name.clone());
                                    drop_msg.sender_device = sanitize_aether_single_line(
                                        &effective_sender,
                                        MAX_AETHER_ID_BYTES,
                                    );
                                }
                                if drop_msg.timestamp_unix == 0 {
                                    drop_msg.timestamp_unix = current_unix_ms_u64() / 1000;
                                }
                                if drop_msg.validate().is_ok() {
                                    if drop_inbox.add_entry(DropEntry::from_message(&drop_msg, true)) {
                                        if let Err(err) =
                                            service::write_drop_inbox_ipc(&id_dir, &drop_inbox)
                                        {
                                            tracing::debug!(
                                                error = %err,
                                                "failed to persist drop_inbox.json after host push"
                                            );
                                        }
                                    }
                                    if current_settings.pc_to_phone_notifications
                                        && drop_msg.kind == AetherDropKind::FileNotice
                                        && drop_msg.sender_device == "Velox Web"
                                    {
                                        if let Some(ref fname) = drop_msg.file_name {
                                            send_pc_notification_to_connected_phones(
                                                &server,
                                                drop_msg.message_id.clone(),
                                                crate::i18n::tr("File ricevuto su PC").to_owned(),
                                                fname.clone(),
                                            )
                                            .await;
                                        }
                                    }
                                    let send_res = if let Some(ref target_name) =
                                        drop_msg.target_device
                                    {
                                        let needle = target_name.trim();
                                        let snapshot = server.connected_clients_info().await;
                                        let target_client_id = snapshot
                                            .iter()
                                            .find(|c| c.client_name.eq_ignore_ascii_case(needle))
                                            .map(|c| c.client_id);
                                        if let Some(cid) = target_client_id {
                                            server.send_drop_v2_to(cid, drop_msg).await
                                        } else {
                                            tracing::debug!(
                                                target_device = needle,
                                                "targeted host DropV2 recipient not connected; skipping broadcast fallback"
                                            );
                                            Ok(0)
                                        }
                                    } else {
                                        server.send_drop_v2(drop_msg).await
                                    };
                                    if let Err(err) = send_res {
                                        tracing::debug!(
                                            error = %err,
                                            "failed to forward host DropV2 push to clients"
                                        );
                                    }
                                }
                            }
                        }

                        if service::poll_kick_client_req_event() || periodic_ipc {
                            if let Some(req) = service::take_kick_client_request(&id_dir) {
                                if let Some(cid) = req.target_client_id {
                                    if let Ok(mut guard) = manual_kick_tracker.lock() {
                                        guard.1.insert(cid);
                                    }
                                }
                                let tracker_async = Arc::clone(&manual_kick_tracker);
                                let srv = Arc::clone(&server);
                                tokio::spawn(async move {
                                    let clients = srv.connected_clients_info().await;
                                    for cid in select_matching_client_ids(&clients, &req) {
                                        if let Ok(mut guard) = tracker_async.lock() {
                                            guard.1.insert(cid);
                                        }
                                    }
                                    let kicked = kick_matching_connected_clients(&srv, &req).await;
                                    tracing::info!(
                                        target_client_id = ?req.target_client_id,
                                        target_client_name = ?req.target_client_name,
                                        kicked,
                                        "kicked targeted client per Dashboard IPC request"
                                    );
                                });
                            }
                        }

                        if service::poll_phone_action_event() || periodic_ipc {
                            if let Some(req) = service::take_phone_action_request(&id_dir) {
                                let ts = if req.timestamp_unix == 0 {
                                    current_unix_ms_u64() / 1000
                                } else {
                                    req.timestamp_unix
                                };
                                let ctrl = AetherPhoneControl {
                                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                    action: req.action,
                                    timestamp_unix: ts,
                                };
                                if ctrl.validate().is_ok() {
                                    let target_cid = req.target_client_id.or(phone_state_client_id);
                                    let send_res = if let Some(cid) = target_cid {
                                        server.send_phone_control_v2_to(cid, ctrl).await
                                    } else {
                                        server.send_phone_control_v2(ctrl).await
                                    };
                                    if let Err(err) = send_res {
                                        tracing::debug!(
                                            error = %err,
                                            "failed to forward host PhoneControlV2 action"
                                        );
                                    }
                                }
                            }
                        }

                        if service::poll_phone_data_req_event() || periodic_ipc {
                            if let Some(req) = service::take_phone_data_request(&id_dir) {
                                if req.data.validate().is_ok() {
                                    let target_cid = req
                                        .target_client_id
                                        .or_else(|| phone_data_state.as_ref().map(|s| s.client_id))
                                        .or(phone_state_client_id);
                                    let send_res = if let Some(cid) = target_cid {
                                        server.send_phone_data_v2_to(cid, req.data).await
                                    } else {
                                        server.send_phone_data_v2(req.data).await
                                    };
                                    if let Err(err) = send_res {
                                        tracing::debug!(
                                            error = %err,
                                            "failed to forward host PhoneDataV2 request"
                                        );
                                    }
                                }
                            }
                        }

                        if service::poll_notification_action_event() || periodic_ipc {
                            if let Some(action) = service::take_notification_action_request(&id_dir)
                            {
                                let existing_meta = bridged_notifications
                                    .iter()
                                    .find(|n| n.notification_id == action.notification_id)
                                    .cloned();
                                let owner_client_id = bridged_notification_owners
                                    .get(&action.notification_id)
                                    .copied();
                                if let Some(ref reply_raw) = action.reply_text {
                                    let clean_reply = sanitize_aether_multiline(
                                        reply_raw,
                                        MAX_AETHER_REPLY_TEXT_BYTES,
                                    );
                                    if !clean_reply.trim().is_empty() {
                                        if let Some(target_cid) = owner_client_id {
                                            let msg = AetherNotificationBridge {
                                                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                                notification_id: action.notification_id.clone(),
                                                action: AetherNotificationAction::QuickReply,
                                                app_name: existing_meta
                                                    .as_ref()
                                                    .map(|m| m.app_name.clone())
                                                    .unwrap_or_default(),
                                                package_name: existing_meta
                                                    .as_ref()
                                                    .map(|m| m.package_name.clone())
                                                    .unwrap_or_default(),
                                                title: existing_meta
                                                    .as_ref()
                                                    .map(|m| m.title.clone())
                                                    .unwrap_or_default(),
                                                body: String::new(),
                                                timestamp_ms: current_unix_ms_u64(),
                                                reply_text: Some(clean_reply),
                                            };
                                            if msg.validate().is_ok() {
                                                let _ = server
                                                    .send_notification_v2(msg, Some(target_cid))
                                                    .await;
                                            }
                                        }
                                    }
                                }
                                if action.dismiss {
                                    let before = bridged_notifications.len();
                                    bridged_notifications
                                        .retain(|n| n.notification_id != action.notification_id);
                                    bridged_notification_owners.remove(&action.notification_id);
                                    if bridged_notifications.len() != before {
                                        let _ = service::write_notifications_inbox_ipc(
                                            &id_dir,
                                            &bridged_notifications,
                                        );
                                    }
                                    if let Some(target_cid) = owner_client_id {
                                        let msg = AetherNotificationBridge {
                                            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                            notification_id: action.notification_id,
                                            action: AetherNotificationAction::Dismissed,
                                            app_name: existing_meta
                                                .as_ref()
                                                .map(|m| m.app_name.clone())
                                                .unwrap_or_default(),
                                            package_name: existing_meta
                                                .as_ref()
                                                .map(|m| m.package_name.clone())
                                                .unwrap_or_default(),
                                            title: String::new(),
                                            body: String::new(),
                                            timestamp_ms: current_unix_ms_u64(),
                                            reply_text: None,
                                        };
                                        if msg.validate().is_ok() {
                                            let _ = server
                                                .send_notification_v2(msg, Some(target_cid))
                                                .await;
                                        }
                                    }
                                }
                            }
                        }

                        if last_media_poll.elapsed() >= Duration::from_millis(1500)
                            && media_poll_in_flight
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_ok()
                        {
                            last_media_poll = Instant::now();
                            let srv = Arc::clone(&server);
                            let cfg_dir = id_dir.clone();
                            let last_snap = Arc::clone(&last_media_snapshot);
                            let in_flight = Arc::clone(&media_poll_in_flight);
                            tokio::spawn(async move {
                                struct ResetFlag(Arc<AtomicBool>);
                                impl Drop for ResetFlag {
                                    fn drop(&mut self) {
                                        self.0.store(false, Ordering::Release);
                                    }
                                }
                                let _reset = ResetFlag(in_flight);
                                let clients = srv.connected_clients_info().await;
                                if !has_full_control_client(&clients) {
                                    return;
                                }
                                let snap = capture_media_control_snapshot_async(cfg_dir, None).await;
                                let changed = last_snap.lock().ok().is_some_and(|mut slot| {
                                    if slot.as_ref() != Some(&snap) {
                                        *slot = Some(snap.clone());
                                        true
                                    } else {
                                        false
                                    }
                                });
                                if changed {
                                    let _ = srv.send_media_control_v2(snap, None).await;
                                }
                            });
                        }

                        // 3.0s Quiet-When-Idle TelemetryV2 broadcast (0% CPU/polling with 0 clients).
                        if last_telemetry_v2_broadcast.elapsed() >= Duration::from_secs(3) {
                            last_telemetry_v2_broadcast = Instant::now();
                            let connected_clients = server.connected_clients_info().await;
                            if !connected_clients.is_empty() {
                                let rtt_snapshot = server.client_rtts_snapshot().await;
                                let wol_capable = !local_mac.is_empty();
                                for client in &connected_clients {
                                    if client.access_level != AccessLevel::FullControl {
                                        continue;
                                    }
                                    let rtt_ms = rtt_snapshot
                                        .iter()
                                        .find(|(id, _, _, _)| *id == client.client_id)
                                        .map(|(_, _, rtt, _)| *rtt);
                                    let net_kind = telemetry::classify_peer_network_kind(
                                        client.peer_addr.ip(),
                                        client.is_relayed,
                                    );
                                    let host_snap = telemetry::build_host_telemetry_snapshot(
                                        rtt_ms,
                                        net_kind,
                                        wol_capable,
                                    );
                                    let _ = server
                                        .send_telemetry_v2(host_snap, Some(client.client_id))
                                        .await;
                                }
                                peer_telemetry.retain(|id, _| {
                                    connected_clients.iter().any(|c| c.client_id == *id)
                                });
                                if let Some(primary) = connected_clients.first() {
                                    let live_rtt_ms = rtt_snapshot
                                        .iter()
                                        .find(|(id, _, _, _)| *id == primary.client_id)
                                        .map(|(_, _, rtt, _)| *rtt);
                                    let reported = peer_telemetry.get(&primary.client_id).copied();
                                    let next = compute_active_client_telemetry(
                                        primary,
                                        reported,
                                        live_rtt_ms,
                                        true,
                                    );
                                    let changed =
                                        active_client_telemetry.lock().ok().is_some_and(|mut guard| {
                                            if active_client_telemetry_changed(&guard, &next) {
                                                *guard = next;
                                                true
                                            } else {
                                                false
                                            }
                                        });
                                    if changed {
                                        live_status_dirty.store(true, Ordering::Release);
                                    }
                                }
                            }
                        }
                    }

                    // Hot-reload `settings.json` every ~2s on mtime change in both GUI and Service mode.
                    if last_settings_poll.elapsed() >= SETTINGS_RELOAD_INTERVAL {
                        last_settings_poll = Instant::now();
                        let settings_stamp = file_stamp(&settings_path);
                        if settings_stamp != last_settings_stamp {
                            last_settings_stamp = settings_stamp;
                            let new_settings = VeloxSettings::load(&settings_path);
                            crate::i18n::set_ui_language(new_settings.ui_language);
                            server.set_fec_enabled(new_settings.host_fec_enabled);
                            server.set_allow_public_wan(new_settings.host_allow_public_wan);
                            server.set_accepting_connections(
                                new_settings.host_accepting_connections,
                            );
                            server.set_max_clients(usize::from(new_settings.host_max_clients));
                            if new_settings.relay_server != current_settings.relay_server {
                                sync_host_udp_relay(
                                    &server,
                                    &relay_generation,
                                    &relay_bridge_addrs,
                                    new_settings.relay_server.as_deref(),
                                    server.cert_sha256(),
                                );
                            }
                            if new_settings.host_privacy_mode_default
                                != current_settings.host_privacy_mode_default
                                && client_active.load(Ordering::Relaxed)
                            {
                                if new_settings.host_privacy_mode_default {
                                    let clients = server.connected_clients_info().await;
                                    let has_full_control = has_full_control_client(&clients);
                                    if has_full_control && privacy_curtain.is_none() {
                                        match PrivacyCurtain::enable(None) {
                                            Ok(curtain) => privacy_curtain = Some(curtain),
                                            Err(err) => tracing::warn!(
                                                error = %err,
                                                "failed to enable Privacy Mode Curtain on settings reload"
                                            ),
                                        }
                                    }
                                } else {
                                    privacy_curtain = None;
                                }
                            }
                            let prev_accepting = host_accepting_connections.swap(
                                new_settings.host_accepting_connections,
                                Ordering::AcqRel,
                            );
                            velox_drive_enabled_flag
                                .store(new_settings.velox_drive_enabled, Ordering::Release);
                            if !new_settings.near_lock_on_phone_disconnect
                                || !new_settings.host_accepting_connections
                            {
                                near_lock_deadline = None;
                            }
                            let new_effective_name =
                                new_settings.effective_device_name(&host_name);
                            let name_changed = active_device_name
                                .write()
                                .ok()
                                .is_some_and(|mut slot| {
                                    if *slot != new_effective_name {
                                        *slot = new_effective_name.clone();
                                        true
                                    } else {
                                        false
                                    }
                                });
                            if name_changed
                                || prev_accepting != new_settings.host_accepting_connections
                            {
                                live_status_dirty.store(true, Ordering::Release);
                                notify_ui();
                            }

                            host_max_fps = new_settings.host_fps.max(1);
                            host_max_bitrate_kbps = new_settings
                                .host_max_bitrate_kbps
                                .clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);

                            if client_active.load(Ordering::Relaxed) {
                                let min_fps = 15u8.min(host_max_fps);
                                let new_fps = if connected_client_max_fps == 0 {
                                    host_max_fps
                                } else {
                                    connected_client_max_fps.clamp(min_fps, host_max_fps)
                                };
                                target_fps.store(new_fps, Ordering::Release);
                                let cur_kbps = target_bitrate_kbps.load(Ordering::Relaxed);
                                if cur_kbps > host_max_bitrate_kbps {
                                    target_bitrate_kbps
                                        .store(host_max_bitrate_kbps, Ordering::Relaxed);
                                }
                            } else {
                                target_fps.store(host_max_fps, Ordering::Release);
                                target_bitrate_kbps.store(host_max_bitrate_kbps, Ordering::Relaxed);
                            }

                            audio_muted.store(
                                !new_settings.host_audio_enabled || client_audio_muted,
                                Ordering::Release,
                            );

                            if new_settings.host_audio_exclude_process
                                != current_settings.host_audio_exclude_process
                            {
                                if let Some(ref tx_ref) = audio_tx_template {
                                    if let Some(old_wasapi) = wasapi_handle.take() {
                                        old_wasapi.stop();
                                    }
                                    self_pid_loopback_excluded.store(false, Ordering::Release);
                                    wasapi_handle = spawn_wasapi_instance(
                                        new_settings.host_audio_exclude_process.clone(),
                                        &audio_muted,
                                        tx_ref,
                                        &client_active,
                                        Arc::clone(&self_pid_loopback_excluded),
                                        start_instant,
                                    );
                                }
                            }

                            let display_changed = new_settings.host_display_index
                                != current_settings.host_display_index;
                            let res_mode_changed = new_settings.host_resolution_mode
                                != current_settings.host_resolution_mode;
                            let share_mode_changed = new_settings.share_display_mode
                                != current_settings.share_display_mode;
                            let new_user_tag = new_settings.current_user_tag();
                            let prev_user_tag = current_settings.current_user_tag();

                            current_settings = new_settings;

                            if share_mode_changed {
                                companion_v3_state.virtual_display_installed =
                                    display_mgr::is_virtual_display_adapter_installed();
                                if current_settings.share_display_mode == ShareDisplayMode::Mirror {
                                    if active_virtual_display.take().is_some() {
                                        displays_cache = enumerate_displays();
                                        let restored = clamp_display_index(
                                            prev_display_before_vdd
                                                .take()
                                                .unwrap_or(current_settings.host_display_index),
                                            &displays_cache,
                                        );
                                        active_display_index.store(restored, Ordering::Release);
                                        active_display_rect = display_rect_for_index(restored);
                                        force_keyframe.store(true, Ordering::Release);
                                        if client_active.load(Ordering::Relaxed)
                                            && !displays_cache.is_empty()
                                        {
                                            let _ = server
                                                .send_display_list(
                                                    displays_cache.clone(),
                                                    restored,
                                                )
                                                .await;
                                        }
                                    }
                                    companion_v3_state.virtual_display_active = false;
                                } else if client_active.load(Ordering::Relaxed)
                                    && !kvm_only_mode.load(Ordering::Acquire)
                                    && active_virtual_display.is_none()
                                    && companion_v3_state.virtual_display_installed
                                {
                                    let (cw, ch) = connected_client_max_dims.unwrap_or((1920, 1080));
                                    let vw = if cw >= 640 { cw } else { 1920 };
                                    let vh = if ch >= 480 { ch } else { 1080 };
                                    let vfps = u16::from(target_fps.load(Ordering::Acquire).max(60));
                                    if let Ok(vdd_sess) =
                                        display_mgr::VirtualDisplaySession::create_extended(
                                            vw, vh, vfps,
                                        )
                                    {
                                        prev_display_before_vdd =
                                            Some(active_display_index.load(Ordering::Acquire));
                                        let new_disp = vdd_sess.display_index();
                                        active_virtual_display = Some(vdd_sess);
                                        displays_cache = enumerate_displays();
                                        let safe_disp =
                                            clamp_display_index(new_disp, &displays_cache);
                                        active_display_index.store(safe_disp, Ordering::Release);
                                        active_display_rect = display_rect_for_index(safe_disp);
                                        force_keyframe.store(true, Ordering::Release);
                                        companion_v3_state.virtual_display_active = true;
                                        if !displays_cache.is_empty() {
                                            let _ = server
                                                .send_display_list(
                                                    displays_cache.clone(),
                                                    safe_disp,
                                                )
                                                .await;
                                        }
                                    }
                                }
                                companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                let _ = service::write_companion_v3_state_ipc(
                                    &id_dir,
                                    &companion_v3_state,
                                );
                            }

                            if let Ok(mut cloud_slot) = cloud_signaling_url_cfg.lock() {
                                *cloud_slot = current_settings
                                    .effective_cloud_signaling_url()
                                    .map(ToOwned::to_owned);
                            }

                            if new_user_tag != prev_user_tag {
                                if let Ok(mut slot) = active_user_tag.write() {
                                    *slot = new_user_tag.clone();
                                }
                                live_status_dirty.store(true, Ordering::Release);
                                notify_ui();
                            }

                            if display_changed || res_mode_changed {
                                displays_cache = enumerate_displays();
                                let cur_disp = if display_changed {
                                    let clamped = clamp_display_index(
                                        current_settings.host_display_index,
                                        &displays_cache,
                                    );
                                    active_display_index.store(clamped, Ordering::Release);
                                    clamped
                                } else {
                                    active_display_index.load(Ordering::Acquire)
                                };

                                if res_mode_changed {
                                    active_res_override = None;
                                }

                                if client_active.load(Ordering::Relaxed) {
                                    resolution_guard = None;
                                    if let Some((rw, rh)) = resolve_target_resolution(
                                        active_res_override,
                                        current_settings.host_resolution_mode,
                                        connected_client_max_dims,
                                    ) {
                                        match DisplayResolutionGuard::apply_resolution(
                                            cur_disp, rw, rh,
                                        ) {
                                            Ok(guard) => {
                                                let (aw, ah) = guard.applied_dimensions();
                                                resolution_guard = Some(guard);
                                                if res_mode_changed {
                                                    target_max_width
                                                        .store(u32::from(aw), Ordering::Release);
                                                    target_max_height
                                                        .store(u32::from(ah), Ordering::Release);
                                                }
                                            }
                                            Err(err) => {
                                                tracing::warn!(
                                                    display = cur_disp,
                                                    requested = %format!("{rw}x{rh}"),
                                                    error = %err,
                                                    "failed to adapt host display resolution from settings"
                                                );
                                            }
                                        }
                                    } else if res_mode_changed {
                                        let (cw, ch) = connected_client_max_dims.unwrap_or((0, 0));
                                        target_max_width.store(u32::from(cw), Ordering::Release);
                                        target_max_height.store(u32::from(ch), Ordering::Release);
                                    }
                                    displays_cache = enumerate_displays();
                                    let safe_disp = clamp_display_index(cur_disp, &displays_cache);
                                    active_display_rect = display_rect_for_index(safe_disp);
                                    force_keyframe.store(true, Ordering::Release);
                                    if !displays_cache.is_empty() {
                                        let _ = server
                                            .send_display_list(displays_cache.clone(), safe_disp)
                                            .await;
                                    }
                                } else {
                                    active_display_rect = display_rect_for_index(cur_disp);
                                }
                            }

                            tracing::info!(
                                host_fps = current_settings.host_fps,
                                max_bitrate_kbps = current_settings.host_max_bitrate_kbps,
                                resolution_mode = ?current_settings.host_resolution_mode,
                                display_index = current_settings.host_display_index,
                                audio_enabled = current_settings.host_audio_enabled,
                                audio_exclude = %current_settings.host_audio_exclude_process.as_deref().unwrap_or("none"),
                                self_pid_loopback_excluded = wasapi_handle.as_ref().is_some_and(WasapiHandle::is_self_pid_excluded),
                                fec_enabled = current_settings.host_fec_enabled,
                                "hot-reloaded settings.json live"
                            );
                        }
                    }

                    if opts.system_host_mode {
                        // Drain both kick events unconditionally so neither remains armed for the
                        // next tick, and spawn `kick_active_client` off the `event_rx` drain loop
                        // so a flooded `event_tx` channel can NEVER self-deadlock `--system-host`.
                        let kick_block = service::poll_kick_and_block_active_client();
                        let kick_only = service::poll_kick_active_client();
                        if !client_active.load(Ordering::Relaxed)
                            && service::poll_kick_client_req_event()
                        {
                            let _ = service::take_kick_client_request(&id_dir);
                        }
                        if kick_block {
                            if let Ok(mut guard) = manual_kick_tracker.lock() {
                                guard.0 = Some(Instant::now());
                            }
                            // Failsafe: immediately disable Privacy Curtain, gamepads & mic on kick.
                            privacy_curtain = None;
                            vigem_manager.release_all();
                            mic_renderer.reset();
                            tracing::info!("kicking & blocking active guest (5m) per controlled-PC badge request");
                            let srv = Arc::clone(&server);
                            tokio::spawn(async move {
                                let _ = srv
                                    .kick_active_client(
                                        "Espulso dall'host (bloccato 5 min)",
                                        Some(Duration::from_secs(300)),
                                    )
                                    .await;
                            });
                        } else if kick_only {
                            if let Ok(mut guard) = manual_kick_tracker.lock() {
                                guard.0 = Some(Instant::now());
                            }
                            privacy_curtain = None;
                            vigem_manager.release_all();
                            mic_renderer.reset();
                            tracing::info!("kicking active remote client per controlled-PC badge request");
                            let srv = Arc::clone(&server);
                            tokio::spawn(async move {
                                let _ = srv.kick_active_client("Espulso dall'host", None).await;
                            });
                        }
                        let dirty = live_status_dirty.swap(false, Ordering::AcqRel);
                        let periodic = last_live_sync.elapsed() >= LIVE_STATUS_SYNC_INTERVAL;
                        if periodic {
                            last_live_sync = Instant::now();
                            live_sync_count = live_sync_count.wrapping_add(1);

                            let key_stamp = file_stamp(&access_key_path);
                            if key_stamp != last_access_key_stamp {
                                last_access_key_stamp = key_stamp;
                                let reloaded = load_persistent_access_key(&id_dir);
                                server.set_persistent_access_key(reloaded.as_deref());
                                tracing::info!(
                                    has_key = reloaded.is_some(),
                                    "hot-reloaded access.key in --system-host mode"
                                );
                            }

                            let friends_stamp = file_stamp(&friends_path);
                            if friends_stamp != last_friends_stamp {
                                last_friends_stamp = friends_stamp;
                                let reloaded = FriendsStore::load(&friends_path);
                                let count = reloaded.entries.len();
                                if let Ok(mut guard) = friends_store.write() {
                                    *guard = reloaded;
                                }
                                tracing::info!(
                                    friends = count,
                                    "hot-reloaded friends.json in --system-host mode"
                                );
                            }

                            let sig_stamp = file_stamp(&signaling_conf_path);
                            if sig_stamp != last_signaling_stamp {
                                last_signaling_stamp = sig_stamp;
                                let reloaded = load_signaling_server(&id_dir);
                                if let Ok(mut guard) = signaling_server_cfg.lock() {
                                    *guard = reloaded.clone();
                                }
                                if let Ok(mut snap) = network_snapshot.lock() {
                                    snap.signaling_server = reloaded.clone();
                                    if reloaded.is_none() {
                                        snap.signaling_status.clear();
                                    }
                                }
                                tracing::info!(
                                    signaling = %reloaded.as_deref().unwrap_or("none"),
                                    "hot-reloaded signaling.conf in --system-host mode"
                                );
                            }

                            if live_sync_count.is_multiple_of(5) {
                                let fresh_lan = discover_local_lan_ips()
                                    .into_iter()
                                    .next()
                                    .unwrap_or_else(|| Ipv4Addr::LOCALHOST.to_string());
                                let fresh_ts = discover_tailscale_ipv4();
                                if local_mac.is_empty() {
                                    if let Some(mac) = discovery::discover_primary_lan_mac() {
                                        local_mac = mac;
                                    }
                                }
                                if let Ok(mut snap) = network_snapshot.lock() {
                                    snap.lan_ip = fresh_lan;
                                    snap.tailscale_ip = fresh_ts;
                                }
                            }
                        }
                        if dirty || periodic {
                            publish_live_status();
                        }
                    }
                }
                maybe_event = event_rx.recv() => {
                    let Some(event) = maybe_event else {
                        break;
                    };
                    match event {
                        HostEvent::ClientConnected(peer) => {
                            let connected_clients = server.connected_clients_info().await;
                            let connected_count = connected_clients.len().max(1);
                            // Automatically push this PC's physical Ethernet-priority MAC + LAN IP
                            // to every newly authenticated client over QUIC (`HostWolInfo`) so it
                            // persists Wake-on-LAN metadata even when paired over Tailscale/Cloud.
                            if let Some(host_mac) = discovery::discover_primary_lan_mac() {
                                local_mac = host_mac.clone();
                                let host_lan_ip = network_snapshot
                                    .lock()
                                    .ok()
                                    .map(|snap| snap.lan_ip.trim().to_owned())
                                    .filter(|ip| {
                                        ip.parse::<Ipv4Addr>()
                                            .is_ok_and(|v4| v4.is_private() && !v4.is_loopback())
                                    });
                                let target_cid = connected_clients
                                    .iter()
                                    .rev()
                                    .find(|c| {
                                        c.peer_addr == peer.remote_addr
                                            && c.client_name == peer.client_name
                                    })
                                    .or_else(|| {
                                        connected_clients
                                            .iter()
                                            .rev()
                                            .find(|c| c.peer_addr == peer.remote_addr)
                                    })
                                    .or_else(|| connected_clients.last())
                                    .map(|c| c.client_id);
                                if let Some(client_id) = target_cid {
                                    let _ = server
                                        .send_host_wol_info_to(client_id, host_mac, host_lan_ip)
                                        .await;
                                }
                            }
                            let full_control_count = connected_clients
                                .iter()
                                .filter(|c| c.access_level == AccessLevel::FullControl)
                                .count();
                            let has_full_control = if connected_clients.is_empty() {
                                !peer.view_only
                            } else {
                                full_control_count > 0
                            };
                            let is_first_client =
                                !client_active.load(Ordering::Relaxed) || connected_count <= 1;

                            if is_first_client {
                                let chosen = match peer.preferred_codec {
                                    CodecId::H264 | CodecId::Hevc | CodecId::Av1 => {
                                        peer.preferred_codec
                                    }
                                    CodecId::Opus => opts.codec,
                                };
                                client_audio_muted = false;
                                audio_muted
                                    .store(!current_settings.host_audio_enabled, Ordering::Release);
                                active_res_override = None;
                                connected_client_max_dims =
                                    Some((peer.max_width, peer.max_height));
                                connected_client_max_fps = peer.max_fps;

                                let min_fps = 15u8.min(host_max_fps);
                                let negotiated_fps = if peer.max_fps == 0 {
                                    host_max_fps
                                } else {
                                    peer.max_fps.clamp(min_fps, host_max_fps)
                                };

                                displays_cache = enumerate_displays();
                                let mut active_disp = clamp_display_index(
                                    current_settings.host_display_index,
                                    &displays_cache,
                                );
                                // Auto-Extend Virtual Display (`ShareDisplayMode::Extend`): when a
                                // video-streaming client connects (`max_width > 0 && max_height > 0`)
                                // and Parsec VDD is installed, plug a 2nd extended virtual monitor.
                                let vdd_installed =
                                    display_mgr::is_virtual_display_adapter_installed();
                                companion_v3_state.virtual_display_installed = vdd_installed;
                                if current_settings.share_display_mode == ShareDisplayMode::Extend
                                    && vdd_installed
                                    && active_virtual_display.is_none()
                                    && peer.max_width >= 640
                                    && peer.max_height >= 480
                                    && peer.max_fps > 0
                                {
                                    match display_mgr::VirtualDisplaySession::create_extended(
                                        peer.max_width,
                                        peer.max_height,
                                        u16::from(negotiated_fps),
                                    ) {
                                        Ok(vdd_sess) => {
                                            prev_display_before_vdd = Some(active_disp);
                                            active_disp = vdd_sess.display_index();
                                            active_virtual_display = Some(vdd_sess);
                                            displays_cache = enumerate_displays();
                                            active_disp =
                                                clamp_display_index(active_disp, &displays_cache);
                                            companion_v3_state.virtual_display_active = true;
                                            companion_v3_state.updated_unix =
                                                current_unix_ms_u64() / 1000;
                                            let _ = service::write_companion_v3_state_ipc(
                                                &id_dir,
                                                &companion_v3_state,
                                            );
                                        }
                                        Err(err) => {
                                            tracing::warn!(
                                                error = %err,
                                                "auto-extend VirtualDisplaySession unavailable; falling back to Mirror"
                                            );
                                        }
                                    }
                                }
                                active_display_index.store(active_disp, Ordering::Release);

                                // Apply configured host resolution adaptation (restored cleanly on disconnect).
                                resolution_guard = None;
                                if let Some((rw, rh)) = resolve_target_resolution(
                                    None,
                                    current_settings.host_resolution_mode,
                                    connected_client_max_dims,
                                ) {
                                    match DisplayResolutionGuard::apply_resolution_with_fps(
                                        active_disp,
                                        rw,
                                        rh,
                                        u32::from(negotiated_fps),
                                    ) {
                                        Ok(guard) => {
                                            resolution_guard = Some(guard);
                                            displays_cache = enumerate_displays();
                                        }
                                        Err(err) => {
                                            tracing::warn!(
                                                display = active_disp,
                                                requested = %format!("{rw}x{rh}"),
                                                error = %err,
                                                "host resolution adaptation unavailable; keeping native resolution"
                                            );
                                        }
                                    }
                                }
                                let safe_disp = clamp_display_index(active_disp, &displays_cache);
                                active_display_index.store(safe_disp, Ordering::Release);
                                active_display_rect = display_rect_for_index(safe_disp);

                                if !displays_cache.is_empty() {
                                    if let Err(err) = server
                                        .send_display_list(displays_cache.clone(), safe_disp)
                                        .await
                                    {
                                        tracing::debug!(
                                            error = %err,
                                            "failed to send initial DisplayList"
                                        );
                                    }
                                }

                                let (disp_w, disp_h) = displays_cache
                                    .iter()
                                    .find(|d| d.index == safe_disp)
                                    .map(|d| (u32::from(d.width), u32::from(d.height)))
                                    .unwrap_or((u32::from(width), u32::from(height)));

                                let (peer_w, peer_h) =
                                    (u32::from(peer.max_width), u32::from(peer.max_height));
                                let (req_max_w, req_max_h) =
                                    match current_settings.host_resolution_mode {
                                        ResolutionMode::Fixed1080p => (
                                            if peer_w == 0 { 1920 } else { peer_w.min(1920) },
                                            if peer_h == 0 { 1080 } else { peer_h.min(1080) },
                                        ),
                                        ResolutionMode::Fixed1440p => (
                                            if peer_w == 0 { 2560 } else { peer_w.min(2560) },
                                            if peer_h == 0 { 1440 } else { peer_h.min(1440) },
                                        ),
                                        ResolutionMode::KeepHost | ResolutionMode::MatchClient => {
                                            (peer_w, peer_h)
                                        }
                                    };
                                let (stream_w, stream_h) = compute_target_stream_dims(
                                    disp_w,
                                    disp_h,
                                    req_max_w,
                                    req_max_h,
                                );
                                tracing::info!(
                                    client_name = %peer.client_name,
                                    client_platform = ?peer.client_platform,
                                    remote_addr = %peer.remote_addr,
                                    codec = ?chosen,
                                    active_display = safe_disp,
                                    display_count = displays_cache.len(),
                                    requested_max = %format!("{req_max_w}x{req_max_h}@{negotiated_fps}fps"),
                                    stream_target = %format!("{stream_w}x{stream_h}@{negotiated_fps}fps"),
                                    "client connected; activating stream"
                                );
                                let initial_kbps = if stream_w <= 1280 {
                                    2_500
                                } else if stream_w <= 1920 {
                                    8_000
                                } else {
                                    host_max_bitrate_kbps
                                }
                                .min(host_max_bitrate_kbps)
                                .clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);
                                target_max_width.store(req_max_w, Ordering::Release);
                                target_max_height.store(req_max_h, Ordering::Release);
                                target_fps.store(negotiated_fps, Ordering::Release);
                                target_bitrate_kbps.store(initial_kbps, Ordering::Release);
                                active_codec.store(codec_to_u8(chosen), Ordering::Release);
                                active_chroma.store(
                                    chroma_to_u8(ChromaMode::Standard420),
                                    Ordering::Release,
                                );
                                kvm_only_mode.store(false, Ordering::Release);
                            } else {
                                let safe_disp = clamp_display_index(
                                    active_display_index.load(Ordering::Acquire),
                                    &displays_cache,
                                );
                                if !displays_cache.is_empty() {
                                    let _ = server
                                        .send_display_list(displays_cache.clone(), safe_disp)
                                        .await;
                                }
                                tracing::info!(
                                    client_name = %peer.client_name,
                                    client_platform = ?peer.client_platform,
                                    remote_addr = %peer.remote_addr,
                                    is_relayed = peer.is_relayed,
                                    connected_count,
                                    "additional multi-client guest joined live fan-out stream"
                                );
                            }

                            // Enable default Privacy Curtain ONLY when a FullControl client is present
                            // (on initial session start or when the first FullControl client joins
                            // alongside existing ViewOnly spectators).
                            let first_full_control_joined =
                                !peer.view_only && (is_first_client || full_control_count == 1);
                            if current_settings.host_privacy_mode_default
                                && has_full_control
                                && first_full_control_joined
                                && privacy_curtain.is_none()
                            {
                                match PrivacyCurtain::enable(None) {
                                    Ok(curtain) => privacy_curtain = Some(curtain),
                                    Err(err) => tracing::warn!(
                                        error = %err,
                                        "default Privacy Mode Curtain could not be enabled; continuing with visible monitor"
                                    ),
                                }
                            }

                            force_keyframe.store(true, Ordering::Release);
                            client_active.store(true, Ordering::SeqCst);
                            if peer.client_platform == PlatformKind::Android {
                                near_lock_deadline = None;
                            }
                            if let Some(ref clip) = clipboard_handle {
                                clip.sync_baseline();
                            }
                            if !peer.view_only {
                                let target_cid = connected_clients
                                    .iter()
                                    .rev()
                                    .find(|c| {
                                        c.access_level == AccessLevel::FullControl
                                            && c.peer_addr == peer.remote_addr
                                            && c.client_name == peer.client_name
                                    })
                                    .map(|c| c.client_id);
                                if let Some(cid) = target_cid {
                                    let initial_rtt = server.client_rtt_ms(cid).await;
                                    let initial_net_kind = telemetry::classify_peer_network_kind(
                                        peer.remote_addr.ip(),
                                        peer.is_relayed,
                                    );
                                    let host_tel = telemetry::build_host_telemetry_snapshot(
                                        initial_rtt,
                                        initial_net_kind,
                                        !local_mac.is_empty(),
                                    );
                                    let _ = server.send_telemetry_v2(host_tel, Some(cid)).await;
                                    let kvm_mc = u8::try_from(displays_cache.len())
                                        .unwrap_or(1)
                                        .clamp(1, MAX_AETHER_KVM_MONITORS);
                                    let kvm_disp = active_display_index
                                        .load(Ordering::Acquire)
                                        .min(kvm_mc.saturating_sub(1));
                                    let _ = server
                                        .send_kvm_v2(
                                            AetherKvmControl {
                                                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                                action: AetherKvmAction::TopologySync,
                                                edge: None,
                                                display_index: kvm_disp,
                                                norm_pos: 0,
                                                monitor_count: kvm_mc,
                                            },
                                            Some(cid),
                                        )
                                        .await;
                                    // Instant `t = 0 ms` Phone Link Auto-Sync on `ClientConnected`
                                    // strictly for `PlatformKind::Android` clients (NEVER sent to
                                    // `PlatformKind::Windows` desktop viewers!).
                                    if peer.client_platform == PlatformKind::Android {
                                        connected_android_clients.insert(cid);
                                        near_lock_deadline = None;
                                        let now_ms = current_unix_ms_u64();
                                        let now_secs = now_ms / 1000;
                                        let _ = server
                                            .send_phone_control_v2_to(
                                                cid,
                                                AetherPhoneControl {
                                                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                                    action: AetherPhoneAction::RequestState,
                                                    timestamp_unix: now_secs,
                                                },
                                            )
                                            .await;
                                        let _ = server
                                            .send_phone_data_v2_to(
                                                cid,
                                                AetherPhoneData {
                                                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                                    request_id: format!("autosync-photos-{cid}"),
                                                    payload: AetherPhoneDataPayload::RequestPhotoList {
                                                        album: None,
                                                        offset: 0,
                                                        limit: 40.min(MAX_AETHER_PHOTO_LIST_ITEMS) as u8,
                                                    },
                                                    timestamp_unix: now_secs,
                                                },
                                            )
                                            .await;
                                        let _ = server
                                            .send_phone_data_v2_to(
                                                cid,
                                                AetherPhoneData {
                                                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                                    request_id: format!("autosync-sms-{cid}"),
                                                    payload: AetherPhoneDataPayload::RequestSmsThreads {
                                                        limit: 30.min(MAX_AETHER_SMS_THREADS) as u8,
                                                    },
                                                    timestamp_unix: now_secs,
                                                },
                                            )
                                            .await;
                                        let _ = server
                                            .send_phone_data_v2_to(
                                                cid,
                                                AetherPhoneData {
                                                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                                    request_id: format!("autosync-contacts-{cid}"),
                                                    payload: AetherPhoneDataPayload::RequestContacts {
                                                        query: String::new(),
                                                        limit: 150.min(MAX_AETHER_CONTACTS_LIMIT) as u8,
                                                    },
                                                    timestamp_unix: now_secs,
                                                },
                                            )
                                            .await;
                                        let _ = server
                                            .send_companion_v3_to(
                                                cid,
                                                make_companion_v3(
                                                    AetherCompanionPayload::PhoneAppsRequest,
                                                ),
                                            )
                                            .await;
                                        if current_settings.velox_drive_enabled
                                            && current_settings.velox_drive_auto_sync
                                        {
                                            let _ = server
                                                .send_companion_v3_to(
                                                    cid,
                                                    make_companion_v3(
                                                        AetherCompanionPayload::DriveManifestRequest,
                                                    ),
                                                )
                                                .await;
                                        }
                                    }
                                }
                                let srv = Arc::clone(&server);
                                let cfg_dir = id_dir.clone();
                                let last_snap = Arc::clone(&last_media_snapshot);
                                tokio::spawn(async move {
                                    let snap =
                                        capture_media_control_snapshot_async(cfg_dir, None).await;
                                    if let Ok(mut slot) = last_snap.lock() {
                                        *slot = Some(snap.clone());
                                    }
                                    let _ = srv.send_media_control_v2(snap, target_cid).await;
                                });
                            }
                            if is_first_client {
                                last_telemetry_v2_broadcast = Instant::now();
                            }
                            peer_telemetry.retain(|id, _| {
                                connected_clients.iter().any(|c| c.client_id == *id)
                            });
                            let initial_active_tel = if let Some(primary) = connected_clients.first()
                            {
                                let primary_rtt = server.client_rtt_ms(primary.client_id).await;
                                let reported = peer_telemetry.get(&primary.client_id).copied();
                                compute_active_client_telemetry(primary, reported, primary_rtt, false)
                            } else {
                                ActiveClientTelemetryState {
                                    rtt_ms: None,
                                    battery_pct: None,
                                    charging: false,
                                    network_kind: telemetry::network_kind_badge_label(
                                        telemetry::classify_peer_network_kind(
                                            peer.remote_addr.ip(),
                                            peer.is_relayed,
                                        ),
                                    )
                                    .map(str::to_owned),
                                }
                            };
                            if let Ok(mut guard) = active_client_telemetry.lock() {
                                *guard = initial_active_tel;
                            }
                            let peer_ip = peer.remote_addr.ip();
                            let (peer_ip_str, initial_loc, is_local) =
                                classify_peer_origin(peer.remote_addr, peer.is_relayed);
                            active_client_remote = Some((
                                peer.remote_addr,
                                peer.client_name.clone(),
                                peer.is_relayed,
                            ));
                            let plat_label = match peer.client_platform {
                                PlatformKind::Windows => "Windows",
                                PlatformKind::Android => "Android",
                            };
                            let prev_badge = active_client_info
                                .lock()
                                .ok()
                                .and_then(|g| g.as_ref().map(|(b, _)| b.clone()));
                            let badge_info =
                                build_multi_client_badge_info(&connected_clients, prev_badge.as_ref())
                                    .unwrap_or_else(|| session_badge::RemoteSessionBadgeInfo {
                                        client_name: peer.client_name.clone(),
                                        client_ip: peer_ip_str.clone(),
                                        client_platform: plat_label.to_owned(),
                                        view_only: peer.view_only,
                                        location: initial_loc,
                                        connected_count: connected_count.min(u8::MAX as usize) as u8,
                                        client_names: vec![peer.client_name.clone()],
                                    });
                            let since_unix = SystemTime::now()
                                .duration_since(SystemTime::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            if let Ok(mut guard) = active_client_info.lock() {
                                *guard = Some((badge_info.clone(), since_unix));
                            }
                            live_status_dirty.store(true, Ordering::Release);
                            if opts.system_host_mode {
                                publish_live_status();
                                live_status_dirty.store(false, Ordering::Release);
                            }
                            if let Some(ref tray) = tray_handle {
                                tray.set_connected_session(Some(badge_info.clone()));
                            }
                            // Only for direct public WAN IPs (NEVER relayed loopback bridges):
                            // resolve city/country asynchronously without blocking QUIC.
                            if !peer.is_relayed && !is_local {
                                let info_slot = Arc::clone(&active_client_info);
                                let dirty_flag = Arc::clone(&live_status_dirty);
                                let ui_notify = Arc::clone(&notify_ui);
                                let expected_ip = peer_ip_str;
                                let tray_session_slot = tray_handle.as_ref().map(|t| t.connected_session_slot());
                                let _ = std::thread::Builder::new()
                                    .name("velox-geoip".to_owned())
                                    .spawn(move || {
                                        let resolved = updater::lookup_client_location(peer_ip);
                                        let mut updated_info = None;
                                        if let Ok(mut guard) = info_slot.lock() {
                                            if let Some((ref mut cur, _)) = *guard {
                                                if cur.client_ip == expected_ip {
                                                    cur.location = resolved;
                                                    updated_info = Some(cur.clone());
                                                }
                                            }
                                        }
                                        if let Some(info) = updated_info {
                                            if let Some(ref slot) = tray_session_slot {
                                                if let Ok(mut g) = slot.lock() {
                                                    *g = Some(info);
                                                }
                                            }
                                            dirty_flag.store(true, Ordering::Release);
                                            ui_notify();
                                        }
                                    });
                            }
                        }
                        HostEvent::Input(ev) => {
                            inject_input_on_display(&ev, active_display_rect);
                        }
                        HostEvent::KeyframeRequested => {
                            tracing::debug!("keyframe requested by client");
                            force_keyframe.store(true, Ordering::Release);
                        }
                        HostEvent::BitrateHint { target_kbps } => {
                            let clamped = target_kbps
                                .min(host_max_bitrate_kbps)
                                .clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS);
                            target_bitrate_kbps.store(clamped, Ordering::Relaxed);
                        }
                        HostEvent::ClipboardReceived(payload) => match payload {
                            ClipboardPayload::Text { content, hash } => {
                                let text_for_hist = content.clone();
                                if let Some(ref clip) = clipboard_handle {
                                    // Await completion on the dedicated Win32 clipboard thread (bounded 180ms)
                                    // so a subsequent `HostEvent::Input(Ctrl+V)` never races ahead of SetClipboardData.
                                    let _ = clip
                                        .apply_remote_sync(
                                            ClipboardPayload::Text { content, hash },
                                            Duration::from_millis(180),
                                        )
                                        .await;
                                }
                                let source_name = active_client_remote
                                    .as_ref()
                                    .map(|(_, name, _)| name.as_str());
                                record_host_clipboard_history_entry(
                                    &host_clipboard_history,
                                    &id_dir,
                                    &text_for_hist,
                                    true,
                                    source_name,
                                );
                            }
                            ClipboardPayload::ImagePng { .. } => {
                                if let Some(ref clip) = clipboard_handle {
                                    let _ = clip
                                        .apply_remote_sync(payload, Duration::from_millis(180))
                                        .await;
                                }
                            }
                            ClipboardPayload::Files {
                                transfer_id,
                                names,
                                total_bytes,
                                ..
                            } => {
                                tracing::info!(
                                    transfer_id,
                                    files = names.len(),
                                    total_bytes,
                                    "received remote clipboard file metadata (CF_HDROP applied on Ag-Sync stream commit)"
                                );
                            }
                        },
                        HostEvent::ClipboardV2 { client_id, payload } => {
                            if payload.validate().is_ok()
                                && !payload.sensitive_redacted
                                && !payload.content_utf8.is_empty()
                                && payload.mime.starts_with("text/")
                            {
                                let legacy_payload = ClipboardPayload::Text {
                                    hash: clipboard_hash(&payload.content_utf8),
                                    content: payload.content_utf8.clone(),
                                };
                                if let Some(ref clip) = clipboard_handle {
                                    let _ = clip
                                        .apply_remote_sync(
                                            legacy_payload.clone(),
                                            Duration::from_millis(180),
                                        )
                                        .await;
                                }
                                let connected_clients = server.connected_clients_info().await;
                                let fallback_client_name = connected_clients
                                    .iter()
                                    .find(|c| c.client_id == client_id)
                                    .map(|c| c.client_name.as_str())
                                    .or_else(|| {
                                        active_client_remote
                                            .as_ref()
                                            .map(|(_, name, _)| name.as_str())
                                    });
                                let source_name = if !payload.source_device.trim().is_empty() {
                                    Some(payload.source_device.as_str())
                                } else {
                                    fallback_client_name
                                };
                                record_host_clipboard_history_entry(
                                    &host_clipboard_history,
                                    &id_dir,
                                    &payload.content_utf8,
                                    true,
                                    source_name,
                                );
                                // Multi-client fan-out: forward ClipboardV2 excluding sender + legacy fallback
                                // to other FullControl peers when more than one client is connected.
                                let has_other_full_control_peers = connected_clients
                                    .iter()
                                    .any(|c| {
                                        c.access_level == AccessLevel::FullControl
                                            && c.client_id != client_id
                                    });
                                if has_other_full_control_peers {
                                    let _ = server
                                        .send_clipboard_v2_except(payload, Some(client_id))
                                        .await;
                                    let _ = server
                                        .send_clipboard_except(legacy_payload, Some(client_id))
                                        .await;
                                }
                            }
                        }
                        HostEvent::ClientDisconnected { reason } => {
                            tracing::info!(reason = %reason, "client disconnected");
                            release_all_modifiers();
                            let remaining_clients = server.connected_clients_info().await;
                            let mut companion_state_changed = false;

                            // Near-Lock detection (`5s` grace window, `0%` idle polling): arm
                            // `near_lock_deadline` ONLY when the last authenticated Android phone
                            // disconnects unexpectedly while `near_lock_on_phone_disconnect` and
                            // `host_accepting_connections` are both `true` — NEVER on manual kick
                            // or service/host shutdown!
                            let lost_android_cids: Vec<u64> = connected_android_clients
                                .iter()
                                .copied()
                                .filter(|cid| !remaining_clients.iter().any(|c| c.client_id == *cid))
                                .collect();
                            let was_android_phone = !lost_android_cids.is_empty();
                            if was_android_phone {
                                let mut was_manual_kick = reason.contains("Espulso");
                                if let Ok(mut guard) = manual_kick_tracker.lock() {
                                    if guard
                                        .0
                                        .is_some_and(|t| t.elapsed() < Duration::from_secs(6))
                                    {
                                        was_manual_kick = true;
                                    }
                                    for cid in &lost_android_cids {
                                        if guard.1.remove(cid) {
                                            was_manual_kick = true;
                                        }
                                    }
                                }
                                for cid in &lost_android_cids {
                                    connected_android_clients.remove(cid);
                                    gamepad_active_clients.remove(cid);
                                }
                                let host_stopping = shutdown.load(Ordering::Relaxed);
                                if connected_android_clients.is_empty()
                                    && current_settings.near_lock_on_phone_disconnect
                                    && current_settings.host_accepting_connections
                                    && !was_manual_kick
                                    && !host_stopping
                                {
                                    near_lock_deadline =
                                        Some(Instant::now() + Duration::from_secs(5));
                                    tracing::info!(
                                        "last authenticated Android phone disconnected; arming 5s Near-Lock grace window"
                                    );
                                }
                            }

                            // Clean up virtual Xbox 360 gamepad & webcam if their owning client left.
                            gamepad_active_clients
                                .retain(|cid| remaining_clients.iter().any(|c| c.client_id == *cid));
                            if gamepad_active_clients.is_empty()
                                && (companion_v3_state.gamepad_plugged
                                    || companion_v3_state.gamepad_mode_active
                                    || vigem_manager.is_controller_plugged(0))
                            {
                                vigem_manager.unplug_controller(0);
                                companion_v3_state.gamepad_plugged = false;
                                companion_v3_state.gamepad_mode_active = false;
                                companion_v3_state.last_gamepad_status = None;
                                companion_state_changed = true;
                            }
                            if webcam_active_client_id.is_some_and(|wcid| {
                                !remaining_clients.iter().any(|c| c.client_id == wcid)
                            }) {
                                webcam_active_client_id = None;
                                companion_v3_state.webcam_active = false;
                                companion_state_changed = true;
                            }
                            if pending_biometric_challenge.is_some_and(|(_, _, bcid)| {
                                !remaining_clients.iter().any(|c| c.client_id == bcid)
                            }) {
                                pending_biometric_challenge = None;
                            }
                            // Multi-client CompanionV3 state isolation: when zero Android phones
                            // remain connected (even if a Windows desktop viewer is still active),
                            // always clear phone-only app list, icon request cache, and webcam state.
                            if connected_android_clients.is_empty() {
                                if !companion_v3_state.phone_apps.is_empty() {
                                    companion_v3_state.phone_apps.clear();
                                    companion_state_changed = true;
                                }
                                requested_app_icons.clear();
                                if companion_v3_state.webcam_active
                                    || webcam_active_client_id.is_some()
                                {
                                    companion_v3_state.webcam_active = false;
                                    webcam_active_client_id = None;
                                    companion_state_changed = true;
                                }
                                pending_biometric_challenge = None;
                            }

                            let has_full_control = has_full_control_client(&remaining_clients);
                            if !has_full_control {
                                // MANDATORY MULTI-CLIENT FAILSAFE: whenever NO FullControl client
                                // remains (even if ViewOnly spectators are still connected!), always
                                // disable Privacy Curtain, unplug virtual gamepads, reset host mic,
                                // and exit KVM-only mode.
                                privacy_curtain = None;
                                vigem_manager.release_all();
                                gamepad_active_clients.clear();
                                companion_v3_state.gamepad_plugged = false;
                                companion_v3_state.gamepad_mode_active = false;
                                mic_renderer.reset();
                                let prev_kvm = kvm_only_mode.swap(false, Ordering::AcqRel);
                                if prev_kvm && !remaining_clients.is_empty() {
                                    force_keyframe.store(true, Ordering::Release);
                                }
                            }
                            prev_call_state_by_client
                                .retain(|cid, _| remaining_clients.iter().any(|c| c.client_id == *cid));
                            if call_pause_owner_client_id.is_some_and(|owner_cid| {
                                !remaining_clients.iter().any(|c| c.client_id == owner_cid)
                            }) {
                                call_pause_owner_client_id = None;
                            }
                            if phone_state_client_id.is_some_and(|pid| {
                                !remaining_clients.iter().any(|c| c.client_id == pid)
                            }) {
                                phone_state_client_id = None;
                                service::clear_phone_state_ipc(&id_dir);
                            }
                            let stale_photo_keys: Vec<(u64, String)> = partial_photo_downloads
                                .keys()
                                .filter(|(cid, _)| {
                                    !remaining_clients.iter().any(|c| c.client_id == *cid)
                                })
                                .cloned()
                                .collect();
                            for key in stale_photo_keys {
                                if let Some(dl) = partial_photo_downloads.remove(&key) {
                                    abort_partial_photo_download(dl);
                                }
                            }
                            if phone_data_state.as_ref().is_some_and(|st| {
                                !remaining_clients.iter().any(|c| c.client_id == st.client_id)
                            }) {
                                phone_data_state = None;
                                service::clear_phone_data_state_ipc(&id_dir);
                            }
                            if remaining_clients.is_empty() {
                                phone_state_client_id = None;
                                phone_data_state = None;
                                for (_, dl) in partial_photo_downloads.drain() {
                                    abort_partial_photo_download(dl);
                                }
                                prev_call_state_by_client.clear();
                                call_pause_owner_client_id = None;
                                peer_telemetry.clear();
                                if let Ok(mut guard) = active_client_telemetry.lock() {
                                    *guard = ActiveClientTelemetryState::default();
                                }
                                clear_host_clipboard_history(&host_clipboard_history, &id_dir);
                                if let Ok(mut snap) = last_media_snapshot.lock() {
                                    *snap = None;
                                }
                                if let Ok(guard) = active_host_file_push.lock() {
                                    if let Some((_, ref flag)) = *guard {
                                        flag.store(true, Ordering::SeqCst);
                                    }
                                }
                                bridged_notifications.clear();
                                bridged_notification_owners.clear();
                                rezume_inbox.clear();
                                drop_inbox.clear();
                                requested_app_icons.clear();
                                active_virtual_display = None;
                                prev_display_before_vdd = None;
                                companion_v3_state.virtual_display_active = false;
                                companion_v3_state.phone_apps.clear();
                                companion_v3_state.webcam_active = false;
                                companion_v3_state.gamepad_plugged = false;
                                companion_v3_state.gamepad_mode_active = false;
                                service::clear_pending_session_ipc_files(&id_dir);
                                companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                let _ = service::write_companion_v3_state_ipc(
                                    &id_dir,
                                    &companion_v3_state,
                                );
                                server.set_live_video_codec(None);
                                active_chroma.store(
                                    chroma_to_u8(ChromaMode::Standard420),
                                    Ordering::Release,
                                );
                                resolution_guard = None;
                                active_res_override = None;
                                connected_client_max_dims = None;
                                connected_client_max_fps = 0;
                                client_audio_muted = false;
                                audio_muted.store(
                                    !current_settings.host_audio_enabled,
                                    Ordering::Release,
                                );
                                client_active.store(false, Ordering::SeqCst);
                                target_max_width.store(0, Ordering::Release);
                                target_max_height.store(0, Ordering::Release);
                                target_fps.store(host_max_fps, Ordering::Release);
                                target_bitrate_kbps.store(host_max_bitrate_kbps, Ordering::Relaxed);
                                displays_cache = enumerate_displays();
                                let cur_disp = clamp_display_index(
                                    active_display_index.load(Ordering::Acquire),
                                    &displays_cache,
                                );
                                active_display_rect = display_rect_for_index(cur_disp);
                                if let Ok(mut guard) = active_client_info.lock() {
                                    *guard = None;
                                }
                                active_client_remote = None;
                                live_status_dirty.store(true, Ordering::Release);
                                if opts.system_host_mode {
                                    publish_live_status();
                                    live_status_dirty.store(false, Ordering::Release);
                                }
                                if let Some(ref tray) = tray_handle {
                                    tray.set_connected_session(None);
                                }
                            } else {
                                peer_telemetry.retain(|id, _| {
                                    remaining_clients.iter().any(|c| c.client_id == *id)
                                });
                                let before_notifs = bridged_notifications.len();
                                bridged_notification_owners.retain(|_, owner_id| {
                                    remaining_clients.iter().any(|c| c.client_id == *owner_id)
                                });
                                bridged_notifications.retain(|n| {
                                    bridged_notification_owners.contains_key(&n.notification_id)
                                });
                                if bridged_notifications.len() != before_notifs {
                                    let _ = service::write_notifications_inbox_ipc(
                                        &id_dir,
                                        &bridged_notifications,
                                    );
                                }
                                if let Some(primary) = remaining_clients.first() {
                                    let primary_rtt = server.client_rtt_ms(primary.client_id).await;
                                    let reported = peer_telemetry.get(&primary.client_id).copied();
                                    let next_tel = compute_active_client_telemetry(
                                        primary,
                                        reported,
                                        primary_rtt,
                                        false,
                                    );
                                    if let Ok(mut guard) = active_client_telemetry.lock() {
                                        *guard = next_tel;
                                    }
                                }
                                let prev_badge = active_client_info
                                    .lock()
                                    .ok()
                                    .and_then(|g| g.as_ref().map(|(b, _)| b.clone()));
                                if let Some(updated_badge) = build_multi_client_badge_info(
                                    &remaining_clients,
                                    prev_badge.as_ref(),
                                ) {
                                    if let Some(first) = remaining_clients.first() {
                                        active_client_remote = Some((
                                            first.peer_addr,
                                            first.client_name.clone(),
                                            first.is_relayed,
                                        ));
                                    }
                                    if let Ok(mut guard) = active_client_info.lock() {
                                        let since = guard.as_ref().map(|(_, s)| *s).unwrap_or(0);
                                        *guard = Some((updated_badge.clone(), since));
                                    }
                                    live_status_dirty.store(true, Ordering::Release);
                                    if opts.system_host_mode {
                                        publish_live_status();
                                        live_status_dirty.store(false, Ordering::Release);
                                    }
                                    if let Some(ref tray) = tray_handle {
                                        tray.set_connected_session(Some(updated_badge));
                                    }
                                }
                                if companion_state_changed {
                                    companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                    let _ = service::write_companion_v3_state_ipc(
                                        &id_dir,
                                        &companion_v3_state,
                                    );
                                }
                            }
                        }
                        HostEvent::SwitchDisplayRequested(idx) => {
                            displays_cache = enumerate_displays();
                            if displays_cache.iter().any(|d| d.index == idx) {
                                // Restore previous monitor before switching away.
                                resolution_guard = None;
                                active_display_index.store(idx, Ordering::Release);
                                if let Some((rw, rh)) = resolve_target_resolution(
                                    active_res_override,
                                    current_settings.host_resolution_mode,
                                    connected_client_max_dims,
                                ) {
                                    if let Ok(guard) =
                                        DisplayResolutionGuard::apply_resolution(idx, rw, rh)
                                    {
                                        resolution_guard = Some(guard);
                                        displays_cache = enumerate_displays();
                                    }
                                }
                                let safe_idx = clamp_display_index(idx, &displays_cache);
                                active_display_index.store(safe_idx, Ordering::Release);
                                active_display_rect = display_rect_for_index(safe_idx);
                                force_keyframe.store(true, Ordering::Release);
                                tracing::info!(
                                    display_index = safe_idx,
                                    display_count = displays_cache.len(),
                                    "switched active capture display per client request"
                                );
                                if !displays_cache.is_empty() {
                                    let _ = server
                                        .send_display_list(displays_cache.clone(), safe_idx)
                                        .await;
                                }
                            } else {
                                let cur = clamp_display_index(
                                    active_display_index.load(Ordering::Acquire),
                                    &displays_cache,
                                );
                                tracing::warn!(
                                    requested = idx,
                                    available = displays_cache.len(),
                                    "ignoring out-of-range SwitchDisplayRequested"
                                );
                                if !displays_cache.is_empty() {
                                    let _ = server
                                        .send_display_list(displays_cache.clone(), cur)
                                        .await;
                                }
                            }
                        }
                        HostEvent::ResolutionModeRequested(req_mode) => {
                            active_res_override = Some(req_mode);
                            let cur_disp = active_display_index.load(Ordering::Acquire);
                            resolution_guard = None;
                            match req_mode {
                                ResolutionRequestMode::KeepHost => {
                                    let (cw, ch) = connected_client_max_dims.unwrap_or((0, 0));
                                    target_max_width.store(u32::from(cw), Ordering::Release);
                                    target_max_height.store(u32::from(ch), Ordering::Release);
                                    tracing::info!(
                                        display = cur_disp,
                                        "restored host native display resolution per client request"
                                    );
                                }
                                ResolutionRequestMode::MatchClient { width: rw, height: rh }
                                | ResolutionRequestMode::Fixed { width: rw, height: rh } => {
                                    match DisplayResolutionGuard::apply_resolution(
                                        cur_disp, rw, rh,
                                    ) {
                                        Ok(guard) => {
                                            let (aw, ah) = guard.applied_dimensions();
                                            resolution_guard = Some(guard);
                                            target_max_width
                                                .store(u32::from(aw), Ordering::Release);
                                            target_max_height
                                                .store(u32::from(ah), Ordering::Release);
                                        }
                                        Err(err) => {
                                            tracing::warn!(
                                                display = cur_disp,
                                                requested = %format!("{rw}x{rh}"),
                                                error = %err,
                                                "ResolutionModeRequested display switch rejected; clamping stream scale instead"
                                            );
                                            target_max_width
                                                .store(u32::from(rw), Ordering::Release);
                                            target_max_height
                                                .store(u32::from(rh), Ordering::Release);
                                        }
                                    }
                                }
                            }
                            displays_cache = enumerate_displays();
                            let safe_disp = clamp_display_index(cur_disp, &displays_cache);
                            active_display_rect = display_rect_for_index(safe_disp);
                            force_keyframe.store(true, Ordering::Release);
                            if !displays_cache.is_empty() {
                                let _ = server
                                    .send_display_list(displays_cache.clone(), safe_disp)
                                    .await;
                            }
                        }
                        HostEvent::AudioMuteChanged(muted) => {
                            client_audio_muted = muted;
                            audio_muted.store(
                                !current_settings.host_audio_enabled || client_audio_muted,
                                Ordering::Release,
                            );
                            tracing::info!(
                                client_muted = muted,
                                host_audio_enabled = current_settings.host_audio_enabled,
                                "updated host audio mute state"
                            );
                        }
                        HostEvent::PowerAction(action) => {
                            let now = Instant::now();
                            if last_power_action
                                .is_some_and(|prev| now.saturating_duration_since(prev) < Duration::from_secs(2))
                                || power_action_in_flight
                                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                    .is_err()
                            {
                                tracing::debug!(
                                    ?action,
                                    "ignoring duplicate/rapid remote power action during cooldown"
                                );
                                continue;
                            }
                            last_power_action = Some(now);
                            let (remote_addr, client_name, is_relayed) = active_client_remote
                                .as_ref()
                                .map(|(addr, name, relayed)| (Some(*addr), name.clone(), *relayed))
                                .unwrap_or_else(|| (None, "unknown".to_owned(), false));
                            tracing::info!(
                                ?action,
                                remote = %format_audit_remote(remote_addr, is_relayed),
                                is_relayed,
                                client = %client_name,
                                "received authorized remote power action"
                            );
                            let audit_dir = id_dir.clone();
                            let audit_lock = Arc::clone(&audit_log_lock);
                            // Flush audit entry immediately BEFORE invoking Sleep/Lock so it persists even across suspend.
                            {
                                let _guard = audit_lock.lock().ok();
                                append_power_action_audit_log(
                                    &audit_dir,
                                    remote_addr,
                                    is_relayed,
                                    &client_name,
                                    action,
                                    "requested",
                                );
                            }
                            let in_flight_flag = Arc::clone(&power_action_in_flight);
                            let spawn_res = std::thread::Builder::new()
                                .name("velox-power-action".to_owned())
                                .spawn(move || {
                                    struct ResetFlagGuard(Arc<AtomicBool>);
                                    impl Drop for ResetFlagGuard {
                                        fn drop(&mut self) {
                                            self.0.store(false, Ordering::Release);
                                        }
                                    }
                                    let _reset = ResetFlagGuard(in_flight_flag);
                                    match execute_remote_power_action(action) {
                                        Ok(detail) => {
                                            tracing::info!(
                                                ?action,
                                                detail,
                                                "remote power action executed"
                                            );
                                            let _guard = audit_lock.lock().ok();
                                            append_power_action_audit_log(
                                                &audit_dir,
                                                remote_addr,
                                                is_relayed,
                                                &client_name,
                                                action,
                                                detail,
                                            );
                                        }
                                        Err(err) => {
                                            tracing::warn!(
                                                ?action,
                                                error = %err,
                                                "remote power action failed"
                                            );
                                            let _guard = audit_lock.lock().ok();
                                            append_power_action_audit_log(
                                                &audit_dir,
                                                remote_addr,
                                                is_relayed,
                                                &client_name,
                                                action,
                                                &format!("failed:{err}"),
                                            );
                                        }
                                    }
                                });
                            if spawn_res.is_err() {
                                power_action_in_flight.store(false, Ordering::Release);
                            }
                        }
                        HostEvent::SetHostVolume {
                            level_percent,
                            muted,
                        } => {
                            let req_vol = media_control::normalize_requested_volume_percent(Some(
                                level_percent,
                            ));
                            let req_mute = Some(muted);
                            if let Ok(mut slot) = pending_host_volume.lock() {
                                let (prev_vol, prev_mute) = slot.unwrap_or((None, None));
                                *slot = Some((req_vol.or(prev_vol), req_mute.or(prev_mute)));
                            }
                            if host_volume_worker_running
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_ok()
                            {
                                let slot_arc = Arc::clone(&pending_host_volume);
                                let running_arc = Arc::clone(&host_volume_worker_running);
                                let srv_arc = Arc::clone(&server);
                                let cfg_dir = id_dir.clone();
                                let last_snap_arc = Arc::clone(&last_media_snapshot);
                                let rt_handle = tokio::runtime::Handle::current();
                                tokio::task::spawn_blocking(move || loop {
                                    let next = slot_arc.lock().ok().and_then(|mut g| g.take());
                                    let Some((opt_pct, opt_muted)) = next else {
                                        running_arc.store(false, Ordering::Release);
                                        let has_more =
                                            slot_arc.lock().ok().is_some_and(|g| g.is_some());
                                        if has_more
                                            && running_arc
                                                .compare_exchange(
                                                    false,
                                                    true,
                                                    Ordering::AcqRel,
                                                    Ordering::Acquire,
                                                )
                                                .is_ok()
                                        {
                                            continue;
                                        }
                                        break;
                                    };
                                    let applied_vol =
                                        media_control::apply_host_volume_state(opt_pct, opt_muted);
                                    if applied_vol.is_none() {
                                        tracing::debug!(
                                            level_percent = ?opt_pct,
                                            muted = ?opt_muted,
                                            "host volume update skipped/failed"
                                        );
                                    }
                                    let snap =
                                        capture_media_control_snapshot_sync(&cfg_dir, applied_vol);
                                    if let Ok(mut slot) = last_snap_arc.lock() {
                                        *slot = Some(snap.clone());
                                    }
                                    let srv = Arc::clone(&srv_arc);
                                    rt_handle.spawn(async move {
                                        let _ = srv.send_media_control_v2(snap, None).await;
                                    });
                                });
                            }
                        }
                        HostEvent::MediaAction(action) => {
                            let now = Instant::now();
                            if !media_action_limiter.allow(now) {
                                tracing::debug!(
                                    ?action,
                                    "rate-limited rapid remote MediaAction (>12/sec)"
                                );
                                continue;
                            }
                            let _ = inject_remote_media_action(action);
                            let allow_snapshot_reply = last_media_snapshot_reply_at.is_none_or(
                                |prev| now.saturating_duration_since(prev) >= Duration::from_millis(150),
                            );
                            if allow_snapshot_reply
                                && media_snapshot_in_flight
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_ok()
                            {
                                last_media_snapshot_reply_at = Some(now);
                                let srv = Arc::clone(&server);
                                let cfg_dir = id_dir.clone();
                                let last_snap = Arc::clone(&last_media_snapshot);
                                let in_flight = Arc::clone(&media_snapshot_in_flight);
                                tokio::spawn(async move {
                                    struct ResetFlag(Arc<AtomicBool>);
                                    impl Drop for ResetFlag {
                                        fn drop(&mut self) {
                                            self.0.store(false, Ordering::Release);
                                        }
                                    }
                                    let _reset = ResetFlag(in_flight);
                                    let snap =
                                        capture_media_control_snapshot_async(cfg_dir, None).await;
                                    if let Ok(mut slot) = last_snap.lock() {
                                        *slot = Some(snap.clone());
                                    }
                                    let _ = srv.send_media_control_v2(snap, None).await;
                                });
                            }
                        }
                        HostEvent::MediaControlV2 { client_id, control } => {
                            if control.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid MediaControlV2");
                                continue;
                            }
                            let now = Instant::now();
                            let req_vol = media_control::normalize_requested_volume_percent(
                                control.volume_percent,
                            );
                            let req_mute = control.muted;
                            let mut cmd_rate_limited = false;
                            if let Some(action) = control.command {
                                if media_action_limiter.allow(now) {
                                    let _ = inject_remote_media_action(action);
                                } else {
                                    cmd_rate_limited = true;
                                    tracing::debug!(
                                        client_id,
                                        ?action,
                                        "rate-limited rapid MediaControlV2 command (>12/sec)"
                                    );
                                }
                            }
                            if cmd_rate_limited && req_vol.is_none() && req_mute.is_none() {
                                continue;
                            }
                            if req_vol.is_some() || req_mute.is_some() {
                                // Serialize & coalesce rapid volume/mute updates through the same
                                // single WASAPI worker so rapid slider drags never reorder.
                                if let Ok(mut slot) = pending_host_volume.lock() {
                                    let (prev_vol, prev_mute) = slot.unwrap_or((None, None));
                                    *slot = Some((req_vol.or(prev_vol), req_mute.or(prev_mute)));
                                }
                                if host_volume_worker_running
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_ok()
                                {
                                    let slot_arc = Arc::clone(&pending_host_volume);
                                    let running_arc = Arc::clone(&host_volume_worker_running);
                                    let srv_arc = Arc::clone(&server);
                                    let cfg_dir = id_dir.clone();
                                    let last_snap_arc = Arc::clone(&last_media_snapshot);
                                    let rt_handle = tokio::runtime::Handle::current();
                                    tokio::task::spawn_blocking(move || loop {
                                        let next =
                                            slot_arc.lock().ok().and_then(|mut g| g.take());
                                        let Some((opt_pct, opt_muted)) = next else {
                                            running_arc.store(false, Ordering::Release);
                                            let has_more =
                                                slot_arc.lock().ok().is_some_and(|g| g.is_some());
                                            if has_more
                                                && running_arc
                                                    .compare_exchange(
                                                        false,
                                                        true,
                                                        Ordering::AcqRel,
                                                        Ordering::Acquire,
                                                    )
                                                    .is_ok()
                                            {
                                                continue;
                                            }
                                            break;
                                        };
                                        let applied_vol = media_control::apply_host_volume_state(
                                            opt_pct, opt_muted,
                                        );
                                        let snap = capture_media_control_snapshot_sync(
                                            &cfg_dir,
                                            applied_vol,
                                        );
                                        if let Ok(mut slot) = last_snap_arc.lock() {
                                            *slot = Some(snap.clone());
                                        }
                                        let srv = Arc::clone(&srv_arc);
                                        rt_handle.spawn(async move {
                                            let _ = srv.send_media_control_v2(snap, None).await;
                                        });
                                    });
                                }
                            } else {
                                // Anti-DoS guard: rate-limit snapshot-only replies (>= 150ms) and
                                // allow at most one blocking WASAPI/SMTC query in flight at a time.
                                let allow_snapshot_reply = last_media_snapshot_reply_at.is_none_or(
                                    |prev| {
                                        now.saturating_duration_since(prev)
                                            >= Duration::from_millis(150)
                                    },
                                );
                                if allow_snapshot_reply
                                    && media_snapshot_in_flight
                                        .compare_exchange(
                                            false,
                                            true,
                                            Ordering::AcqRel,
                                            Ordering::Acquire,
                                        )
                                        .is_ok()
                                {
                                    last_media_snapshot_reply_at = Some(now);
                                    let srv = Arc::clone(&server);
                                    let cfg_dir = id_dir.clone();
                                    let last_snap = Arc::clone(&last_media_snapshot);
                                    let in_flight = Arc::clone(&media_snapshot_in_flight);
                                    tokio::spawn(async move {
                                        struct ResetFlag(Arc<AtomicBool>);
                                        impl Drop for ResetFlag {
                                            fn drop(&mut self) {
                                                self.0.store(false, Ordering::Release);
                                            }
                                        }
                                        let _reset = ResetFlag(in_flight);
                                        let snap =
                                            capture_media_control_snapshot_async(cfg_dir, None)
                                                .await;
                                        if let Ok(mut slot) = last_snap.lock() {
                                            *slot = Some(snap.clone());
                                        }
                                        let _ = srv.send_media_control_v2(snap, None).await;
                                    });
                                }
                            }
                        }
                        HostEvent::FileTransferV2 { client_id, control } => {
                            tracing::info!(
                                client_id,
                                transfer_id = %control.transfer_id,
                                action = ?control.action,
                                root = %control.root_name,
                                transferred_bytes = control.transferred_bytes,
                                total_bytes = control.total_bytes,
                                "received FileTransferV2 control message"
                            );
                            if control.action == AetherFileTransferAction::Cancel {
                                if let Ok(guard) = active_host_file_push.lock() {
                                    if let Some((ref active_tid, ref flag)) = *guard {
                                        if active_tid == &control.transfer_id {
                                            flag.store(true, Ordering::SeqCst);
                                        }
                                    }
                                }
                            } else if control.action == AetherFileTransferAction::Completed
                                && current_settings.pc_to_phone_notifications
                                && !file_sync_host::is_velox_drive_root_name(&control.root_name)
                            {
                                let is_our_outbound = active_host_file_push
                                    .lock()
                                    .ok()
                                    .and_then(|g| g.as_ref().map(|(tid, _)| tid.clone()))
                                    .is_some_and(|tid| tid == control.transfer_id);
                                if !is_our_outbound {
                                    send_pc_notification_to_connected_phones(
                                        &server,
                                        format!("ft-{}", control.transfer_id),
                                        crate::i18n::tr("Trasferimento completato su PC")
                                            .to_owned(),
                                        control.root_name.clone(),
                                    )
                                    .await;
                                }
                            }
                        }
                        HostEvent::TelemetryV2 {
                            client_id,
                            client_name,
                            telemetry,
                        } => {
                            if telemetry.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid TelemetryV2");
                                continue;
                            }
                            tracing::trace!(
                                client_id,
                                client = %client_name,
                                battery_pct = ?telemetry.battery_pct,
                                charging = telemetry.charging,
                                rtt_ms = ?telemetry.rtt_ms,
                                network = ?telemetry.network_kind,
                                "received client TelemetryV2"
                            );
                            let connected_clients = server.connected_clients_info().await;
                            peer_telemetry.retain(|id, _| {
                                connected_clients.iter().any(|c| c.client_id == *id)
                            });
                            if connected_clients.iter().any(|c| c.client_id == client_id) {
                                peer_telemetry.insert(client_id, telemetry);
                            }
                            if let Some(primary) = connected_clients.first() {
                                let reported = peer_telemetry.get(&primary.client_id).copied();
                                let fallback_rtt = if reported.and_then(|t| t.rtt_ms).is_none() {
                                    server.client_rtt_ms(primary.client_id).await
                                } else {
                                    None
                                };
                                let next = compute_active_client_telemetry(
                                    primary,
                                    reported,
                                    fallback_rtt,
                                    false,
                                );
                                let changed =
                                    active_client_telemetry.lock().ok().is_some_and(|mut guard| {
                                        if active_client_telemetry_changed(&guard, &next) {
                                            *guard = next;
                                            true
                                        } else {
                                            false
                                        }
                                    });
                                if changed {
                                    live_status_dirty.store(true, Ordering::Release);
                                    if opts.system_host_mode {
                                        publish_live_status();
                                        live_status_dirty.store(false, Ordering::Release);
                                    }
                                }
                            }
                        }
                        HostEvent::RemoteInputV2 {
                            client_id,
                            control,
                            all_video_paused,
                        } => {
                            if control.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid RemoteInputV2");
                                continue;
                            }
                            let prev = kvm_only_mode.swap(all_video_paused, Ordering::AcqRel);
                            if prev && !all_video_paused {
                                force_keyframe.store(true, Ordering::Release);
                            }
                            // Manage Auto-Extend Virtual Display across 0% video Companion <-> Stream transitions.
                            if all_video_paused {
                                if active_virtual_display.take().is_some() {
                                    displays_cache = enumerate_displays();
                                    let restored = clamp_display_index(
                                        prev_display_before_vdd
                                            .take()
                                            .unwrap_or(current_settings.host_display_index),
                                        &displays_cache,
                                    );
                                    active_display_index.store(restored, Ordering::Release);
                                    active_display_rect = display_rect_for_index(restored);
                                    companion_v3_state.virtual_display_active = false;
                                    companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                    let _ = service::write_companion_v3_state_ipc(
                                        &id_dir,
                                        &companion_v3_state,
                                    );
                                }
                            } else if current_settings.share_display_mode == ShareDisplayMode::Extend
                                && active_virtual_display.is_none()
                                && display_mgr::is_virtual_display_adapter_installed()
                            {
                                let (cw, ch) = connected_client_max_dims.unwrap_or((1920, 1080));
                                let vw = if cw >= 640 { cw } else { 1920 };
                                let vh = if ch >= 480 { ch } else { 1080 };
                                let vfps = u16::from(target_fps.load(Ordering::Acquire).max(60));
                                if let Ok(vdd_sess) =
                                    display_mgr::VirtualDisplaySession::create_extended(vw, vh, vfps)
                                {
                                    prev_display_before_vdd =
                                        Some(active_display_index.load(Ordering::Acquire));
                                    let new_disp = vdd_sess.display_index();
                                    active_virtual_display = Some(vdd_sess);
                                    displays_cache = enumerate_displays();
                                    let safe_disp = clamp_display_index(new_disp, &displays_cache);
                                    active_display_index.store(safe_disp, Ordering::Release);
                                    active_display_rect = display_rect_for_index(safe_disp);
                                    force_keyframe.store(true, Ordering::Release);
                                    companion_v3_state.virtual_display_installed = true;
                                    companion_v3_state.virtual_display_active = true;
                                    companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                    let _ = service::write_companion_v3_state_ipc(
                                        &id_dir,
                                        &companion_v3_state,
                                    );
                                    if !displays_cache.is_empty() {
                                        let _ = server
                                            .send_display_list(displays_cache.clone(), safe_disp)
                                            .await;
                                    }
                                }
                            }

                            // True Windows Gamepad/Joystick Recognition: plug virtual Xbox 360
                            // controller (`0`) immediately on `GamepadOnly`, or auto-install ViGEmBus!
                            if control.mode == AetherRemoteInputMode::GamepadOnly {
                                let avail = crate::input::gamepad::is_vigem_available();
                                companion_v3_state.vigem_available = avail;
                                if avail {
                                    match vigem_manager.plug_controller(0) {
                                        Ok(()) => {
                                            gamepad_active_clients.insert(client_id);
                                            companion_v3_state.gamepad_plugged =
                                                vigem_manager.is_controller_plugged(0);
                                            companion_v3_state.gamepad_mode_active = true;
                                            companion_v3_state.last_gamepad_status = Some(
                                                crate::i18n::tr("Controller Xbox 360 attivo")
                                                    .to_owned(),
                                            );
                                            let _ = server
                                                .send_companion_v3_to(
                                                    client_id,
                                                    make_companion_v3(
                                                        AetherCompanionPayload::GamepadModeRequest {
                                                            enabled: true,
                                                            controller_idx: 0,
                                                        },
                                                    ),
                                                )
                                                .await;
                                        }
                                        Err(err) => {
                                            companion_v3_state.gamepad_plugged = false;
                                            companion_v3_state.last_gamepad_status = Some(err);
                                        }
                                    }
                                    companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                    let _ = service::write_companion_v3_state_ipc(
                                        &id_dir,
                                        &companion_v3_state,
                                    );
                                } else if !vigem_install_in_flight.swap(true, Ordering::AcqRel) {
                                    companion_v3_state.vigem_installing = true;
                                    companion_v3_state.last_gamepad_status = Some(
                                        crate::i18n::tr("Installazione driver Xbox (ViGEmBus)…")
                                            .to_owned(),
                                    );
                                    companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                    let _ = service::write_companion_v3_state_ipc(
                                        &id_dir,
                                        &companion_v3_state,
                                    );
                                    let tx = vigem_install_tx.clone();
                                    let flag = Arc::clone(&vigem_install_in_flight);
                                    drop(tokio::task::spawn_blocking(move || {
                                        let res =
                                            crate::input::gamepad::install_vigem_bus_driver_verified();
                                        flag.store(false, Ordering::Release);
                                        let _ = tx.send((res, Some(client_id), true));
                                    }));
                                }
                            } else if gamepad_active_clients.remove(&client_id)
                                && gamepad_active_clients.is_empty()
                            {
                                vigem_manager.unplug_controller(0);
                                companion_v3_state.gamepad_plugged = false;
                                companion_v3_state.gamepad_mode_active = false;
                                companion_v3_state.last_gamepad_status = None;
                                companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                let _ = service::write_companion_v3_state_ipc(
                                    &id_dir,
                                    &companion_v3_state,
                                );
                            }
                            tracing::info!(
                                client_id,
                                mode = ?control.mode,
                                video_enabled = control.video_enabled,
                                haptics_enabled = control.haptics_enabled,
                                all_video_paused,
                                prev,
                                "updated host RemoteInputV2 mode"
                            );
                            if let Err(err) =
                                server.send_remote_input_v2(control, Some(client_id)).await
                            {
                                tracing::debug!(
                                    client_id,
                                    error = %err,
                                    "failed to send RemoteInputV2 acknowledgement"
                                );
                            }
                        }
                        HostEvent::OpenUrl(raw_url) => {
                            let clean_url = match validate_safe_http_url(&raw_url) {
                                Ok(u) => u,
                                Err(err) => {
                                    tracing::warn!(
                                        error = %err,
                                        "rejected unsafe remote OpenUrl on host"
                                    );
                                    continue;
                                }
                            };
                            let now = Instant::now();
                            if last_open_url.is_some_and(|prev| {
                                now.saturating_duration_since(prev) < OPEN_URL_COOLDOWN
                            }) || open_url_in_flight
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_err()
                            {
                                tracing::debug!(
                                    "ignoring duplicate/rapid remote OpenUrl during 1.5s cooldown"
                                );
                                continue;
                            }
                            last_open_url = Some(now);
                            let (remote_addr, client_name, is_relayed) = active_client_remote
                                .as_ref()
                                .map(|(addr, name, relayed)| (Some(*addr), name.clone(), *relayed))
                                .unwrap_or_else(|| (None, "unknown".to_owned(), false));
                            let safe_url_origin = clean_url
                                .split(['?', '#'])
                                .next()
                                .map(|base| {
                                    if let Some(scheme_end) = base.find("://") {
                                        let rest = &base[scheme_end + 3..];
                                        let host_end = rest.find('/').unwrap_or(rest.len());
                                        &base[..scheme_end + 3 + host_end]
                                    } else {
                                        base
                                    }
                                })
                                .unwrap_or("http://redacted");
                            tracing::info!(
                                remote = %format_audit_remote(remote_addr, is_relayed),
                                is_relayed,
                                client = %client_name,
                                url_origin = %safe_url_origin,
                                "received authorized remote OpenUrl"
                            );
                            let audit_dir = id_dir.clone();
                            let audit_lock = Arc::clone(&audit_log_lock);
                            {
                                let _guard = audit_lock.lock().ok();
                                append_open_url_audit_log(
                                    &audit_dir,
                                    remote_addr,
                                    is_relayed,
                                    &client_name,
                                    &clean_url,
                                    "requested",
                                );
                            }
                            let in_flight_flag = Arc::clone(&open_url_in_flight);
                            let spawn_res = std::thread::Builder::new()
                                .name("velox-open-url".to_owned())
                                .spawn(move || {
                                    struct ResetFlagGuard(Arc<AtomicBool>);
                                    impl Drop for ResetFlagGuard {
                                        fn drop(&mut self) {
                                            self.0.store(false, Ordering::Release);
                                        }
                                    }
                                    let _reset = ResetFlagGuard(in_flight_flag);
                                    match execute_remote_open_url(&clean_url) {
                                        Ok(detail) => {
                                            tracing::info!(
                                                detail,
                                                "remote OpenUrl executed safely"
                                            );
                                            let _guard = audit_lock.lock().ok();
                                            append_open_url_audit_log(
                                                &audit_dir,
                                                remote_addr,
                                                is_relayed,
                                                &client_name,
                                                &clean_url,
                                                detail,
                                            );
                                        }
                                        Err(err) => {
                                            tracing::warn!(
                                                error = %err,
                                                "remote OpenUrl failed"
                                            );
                                            let _guard = audit_lock.lock().ok();
                                            append_open_url_audit_log(
                                                &audit_dir,
                                                remote_addr,
                                                is_relayed,
                                                &client_name,
                                                &clean_url,
                                                &format!("failed:{err}"),
                                            );
                                        }
                                    }
                                });
                            if spawn_res.is_err() {
                                open_url_in_flight.store(false, Ordering::Release);
                            }
                        }
                        HostEvent::SessionModeChanged { kvm_only } => {
                            let prev = kvm_only_mode.swap(kvm_only, Ordering::AcqRel);
                            if prev && !kvm_only {
                                force_keyframe.store(true, Ordering::Release);
                            }
                            tracing::info!(
                                kvm_only,
                                prev,
                                "updated host session video mode (KVM-only toggle)"
                            );
                        }
                        HostEvent::PrivacyModeChanged { enabled } => {
                            if enabled {
                                // Failsafe: enable Privacy Curtain ONLY when at least one
                                // FullControl client is currently connected (never for ViewOnly/0).
                                let clients = server.connected_clients_info().await;
                                if !has_full_control_client(&clients) {
                                    privacy_curtain = None;
                                } else if privacy_curtain.is_none() {
                                    match PrivacyCurtain::enable(None) {
                                        Ok(curtain) => {
                                            privacy_curtain = Some(curtain);
                                            tracing::info!("enabled Privacy Mode Curtain per remote request");
                                        }
                                        Err(err) => {
                                            tracing::warn!(
                                                error = %err,
                                                "remote Privacy Mode Curtain rejected (failsafe: keeping display visible)"
                                            );
                                        }
                                    }
                                }
                            } else if privacy_curtain.take().is_some() {
                                tracing::info!("disabled Privacy Mode Curtain per remote request");
                            }
                        }
                        HostEvent::ChromaModeChanged { mode } => {
                            let prev = chroma_from_u8(
                                active_chroma.swap(chroma_to_u8(mode), Ordering::AcqRel),
                            );
                            if prev != mode {
                                force_keyframe.store(true, Ordering::Release);
                                tracing::info!(
                                    chroma = ?mode,
                                    "updated host encoder chroma mode per client request"
                                );
                            }
                        }
                        HostEvent::GamepadState(gp_state) => {
                            if let Err(err) = vigem_manager.update_state(gp_state) {
                                tracing::trace!(
                                    controller_idx = gp_state.controller_idx,
                                    error = %err,
                                    "virtual gamepad update skipped"
                                );
                            }
                        }
                        HostEvent::MicAudioPacket { seq, opus_data } => {
                            mic_renderer.push_packet(seq, opus_data);
                        }
                        HostEvent::LaserPing {
                            client_name,
                            x_norm,
                            y_norm,
                            color_idx,
                        } => {
                            let target_rect = active_display_rect
                                .unwrap_or_else(laser_overlay::virtual_screen_rect);
                            let (screen_x, screen_y) =
                                laser_overlay::map_norm_to_screen_point(x_norm, y_norm, target_rect);
                            tracing::trace!(
                                client = %client_name,
                                screen_x,
                                screen_y,
                                color_idx,
                                "received co-op laser ping"
                            );
                            laser_overlay.trigger(screen_x, screen_y, color_idx);
                        }
                        HostEvent::KvmV2 { client_id, control } => {
                            if control.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid KvmV2");
                                continue;
                            }
                            match control.action {
                                AetherKvmAction::TopologySync => {
                                    displays_cache = enumerate_displays();
                                    let monitor_count = u8::try_from(displays_cache.len())
                                        .unwrap_or(1)
                                        .clamp(1, MAX_AETHER_KVM_MONITORS);
                                    let active_display = active_display_index
                                        .load(Ordering::Acquire)
                                        .min(monitor_count.saturating_sub(1));
                                    if let Err(err) = server
                                        .send_kvm_v2(
                                            AetherKvmControl {
                                                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                                action: AetherKvmAction::TopologySync,
                                                edge: None,
                                                display_index: active_display,
                                                norm_pos: 0,
                                                monitor_count,
                                            },
                                            Some(client_id),
                                        )
                                        .await
                                    {
                                        tracing::debug!(
                                            client_id,
                                            error = %err,
                                            "failed to reply to KvmV2 TopologySync"
                                        );
                                    }
                                }
                                AetherKvmAction::EdgeEnter | AetherKvmAction::WarpCursor => {
                                    let displays = enumerate_displays();
                                    let monitor_count = u8::try_from(displays.len())
                                        .unwrap_or(1)
                                        .clamp(1, MAX_AETHER_KVM_MONITORS);
                                    let target_idx =
                                        control.display_index.min(monitor_count.saturating_sub(1));
                                    let target_rect = displays
                                        .get(usize::from(target_idx))
                                        .and_then(|d| display_rect_for_index(d.index))
                                        .or_else(|| display_rect_for_index(target_idx))
                                        .or(active_display_rect);
                                    if let Some(rect) = target_rect {
                                        if kvm_only_mode.load(Ordering::Acquire) {
                                            active_display_index
                                                .store(target_idx, Ordering::Release);
                                            active_display_rect = Some(rect);
                                        }
                                        if let Some((cx, cy)) = compute_kvm_warp_cursor_coords(
                                            &[rect],
                                            0,
                                            control.edge,
                                            control.norm_pos,
                                        ) {
                                            set_host_cursor_pos(cx, cy);
                                        }
                                    }
                                }
                                AetherKvmAction::EdgeExit => {
                                    tracing::trace!(
                                        client_id,
                                        display = control.display_index,
                                        "received KvmV2 EdgeExit"
                                    );
                                }
                            }
                        }
                        HostEvent::RezumeV2 {
                            client_id,
                            client_name,
                            handoff,
                        } => {
                            if handoff.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid RezumeV2");
                                continue;
                            }
                            let raw_source = if handoff.source_device.trim().is_empty() {
                                client_name.as_str()
                            } else {
                                handoff.source_device.as_str()
                            };
                            let sanitized_payload = match handoff.kind {
                                AetherRezumeKind::TextNote => sanitize_aether_multiline(
                                    &handoff.payload,
                                    MAX_AETHER_REZUME_PAYLOAD_BYTES,
                                ),
                                _ => handoff.payload.clone(),
                            };
                            let ipc_item = service::IpcRezumeItem {
                                handoff_id: handoff.handoff_id.clone(),
                                kind: handoff.kind,
                                title: sanitize_aether_single_line(
                                    &handoff.title,
                                    MAX_AETHER_TITLE_BYTES,
                                ),
                                payload: sanitized_payload,
                                position_secs: handoff.position_secs,
                                source_device: sanitize_aether_single_line(
                                    raw_source,
                                    MAX_AETHER_ID_BYTES,
                                ),
                            };
                            upsert_rezume_inbox_item(&mut rezume_inbox, ipc_item);
                            if let Err(err) =
                                service::write_rezume_inbox_ipc(&id_dir, &rezume_inbox)
                            {
                                tracing::debug!(
                                    error = %err,
                                    "failed to persist rezume_inbox.json"
                                );
                            }
                            if let Some(clean_url) = build_rezume_open_url(&handoff) {
                                let now = Instant::now();
                                if last_open_url.is_some_and(|prev| {
                                    now.saturating_duration_since(prev) < OPEN_URL_COOLDOWN
                                }) || open_url_in_flight
                                    .compare_exchange(
                                        false,
                                        true,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_err()
                                {
                                    tracing::debug!(
                                        client_id,
                                        "skipping auto-open for rapid RezumeV2 during cooldown"
                                    );
                                    continue;
                                }
                                last_open_url = Some(now);
                                let clients_snapshot = server.connected_clients_info().await;
                                let (remote_addr, is_relayed) = clients_snapshot
                                    .iter()
                                    .find(|c| c.client_id == client_id)
                                    .map(|c| (Some(c.peer_addr), c.is_relayed))
                                    .or_else(|| {
                                        active_client_remote
                                            .as_ref()
                                            .map(|(addr, _, relayed)| (Some(*addr), *relayed))
                                    })
                                    .unwrap_or((None, false));
                                let audit_dir = id_dir.clone();
                                let audit_lock = Arc::clone(&audit_log_lock);
                                let audit_client = client_name.clone();
                                {
                                    let _guard = audit_lock.lock().ok();
                                    append_open_url_audit_log(
                                        &audit_dir,
                                        remote_addr,
                                        is_relayed,
                                        &audit_client,
                                        &clean_url,
                                        "rezume_requested",
                                    );
                                }
                                let in_flight_flag = Arc::clone(&open_url_in_flight);
                                tokio::task::spawn_blocking(move || {
                                    struct ResetFlagGuard(Arc<AtomicBool>);
                                    impl Drop for ResetFlagGuard {
                                        fn drop(&mut self) {
                                            self.0.store(false, Ordering::Release);
                                        }
                                    }
                                    let _reset = ResetFlagGuard(in_flight_flag);
                                    match execute_remote_open_url(&clean_url) {
                                        Ok(detail) => {
                                            tracing::info!(
                                                detail,
                                                "RezumeV2 URL opened safely in Medium Integrity"
                                            );
                                            let _guard = audit_lock.lock().ok();
                                            append_open_url_audit_log(
                                                &audit_dir,
                                                remote_addr,
                                                is_relayed,
                                                &audit_client,
                                                &clean_url,
                                                detail,
                                            );
                                        }
                                        Err(err) => {
                                            tracing::warn!(
                                                error = %err,
                                                "RezumeV2 URL open failed"
                                            );
                                            let _guard = audit_lock.lock().ok();
                                            append_open_url_audit_log(
                                                &audit_dir,
                                                remote_addr,
                                                is_relayed,
                                                &audit_client,
                                                &clean_url,
                                                &format!("rezume_failed:{err}"),
                                            );
                                        }
                                    }
                                });
                            }
                        }
                        HostEvent::NotificationV2 {
                            client_id,
                            client_name,
                            notification,
                        } => {
                            if notification.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid NotificationV2");
                                continue;
                            }
                            if let Some(&owner_id) =
                                bridged_notification_owners.get(&notification.notification_id)
                            {
                                if owner_id != client_id {
                                    tracing::debug!(
                                        client_id,
                                        owner_id,
                                        "blocking cross-client NotificationV2 mutation"
                                    );
                                    continue;
                                }
                            }
                            if apply_bridged_notification_event(
                                &mut bridged_notifications,
                                &notification,
                                &client_name,
                                current_unix_ms_u64(),
                            ) {
                                match notification.action {
                                    AetherNotificationAction::Posted
                                    | AetherNotificationAction::Updated => {
                                        bridged_notification_owners
                                            .insert(notification.notification_id.clone(), client_id);
                                        bridged_notification_owners.retain(|id, _| {
                                            bridged_notifications
                                                .iter()
                                                .any(|n| n.notification_id == *id)
                                        });
                                    }
                                    AetherNotificationAction::Dismissed => {
                                        bridged_notification_owners
                                            .remove(&notification.notification_id);
                                    }
                                    AetherNotificationAction::QuickReply => {}
                                }
                                if let Err(err) = service::write_notifications_inbox_ipc(
                                    &id_dir,
                                    &bridged_notifications,
                                ) {
                                    tracing::debug!(
                                        error = %err,
                                        "failed to persist notifications_inbox.json"
                                    );
                                }
                            }
                            // Automatic App Icon Fetch on `NotificationV2(Posted)`:
                            if notification.action == AetherNotificationAction::Posted {
                                let pkg = notification.package_name.trim();
                                if !pkg.is_empty()
                                    && service::sanitize_phone_icon_filename(pkg).is_some()
                                    && !service::has_cached_phone_icon(&id_dir, pkg)
                                    && !requested_app_icons.contains(pkg)
                                {
                                    if requested_app_icons.len() >= 256 {
                                        requested_app_icons.clear();
                                    }
                                    requested_app_icons.insert(pkg.to_owned());
                                    let pkt =
                                        make_companion_v3(AetherCompanionPayload::RequestAppIcon {
                                            package_name: pkg.to_owned(),
                                        });
                                    if pkt.validate().is_ok() {
                                        let _ = server.send_companion_v3_to(client_id, pkt).await;
                                    }
                                }
                            }
                            // Auto-OTP 2FA: extract one-time codes from incoming `Posted` notifications
                            // and copy them using password-manager-safe clipboard formats (NEVER log
                            // raw OTP digits or persist them to disk).
                            if notification.action == AetherNotificationAction::Posted
                                && current_settings.auto_otp_copy
                            {
                                if let Some(otp_code) = velox_core::otp::extract_otp_code(
                                    &notification.title,
                                    &notification.body,
                                    &notification.app_name,
                                ) {
                                    let otp_app = sanitize_aether_single_line(
                                        &notification.app_name,
                                        MAX_AETHER_APP_NAME_BYTES,
                                    );
                                    let otp_dir = id_dir.clone();
                                    let otp_ts = current_unix_ms_u64() / 1000;
                                    drop(tokio::task::spawn_blocking(move || {
                                        if crate::clipboard::write_sensitive_clipboard_text_safe(
                                            &otp_code,
                                        ) {
                                            tracing::info!(
                                                app_name = %otp_app,
                                                "Auto-OTP 2FA code copied securely to clipboard"
                                            );
                                            let _ = service::write_otp_toast_ipc(
                                                &otp_dir, &otp_app, otp_ts,
                                            );
                                        }
                                    }));
                                }
                            }
                        }
                        HostEvent::DropV2 {
                            client_id,
                            device_name,
                            message,
                        } => {
                            if message.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid DropV2");
                                continue;
                            }
                            let raw_sender = if message.sender_device.trim().is_empty() {
                                device_name.as_str()
                            } else {
                                message.sender_device.as_str()
                            };
                            let sanitized_text = match message.kind {
                                AetherDropKind::Text
                                | AetherDropKind::FileNotice
                                | AetherDropKind::ImageNotice => sanitize_aether_multiline(
                                    &message.text,
                                    MAX_AETHER_DROP_TEXT_BYTES,
                                ),
                                AetherDropKind::Link => message.text.clone(),
                            };
                            let clean_msg = AetherDropMessage {
                                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                message_id: message.message_id.clone(),
                                sender_device: sanitize_aether_single_line(
                                    raw_sender,
                                    MAX_AETHER_ID_BYTES,
                                ),
                                target_device: message.target_device.as_deref().map(|t| {
                                    sanitize_aether_single_line(t, MAX_AETHER_ID_BYTES)
                                }).filter(|t| !t.is_empty()),
                                kind: message.kind,
                                text: sanitized_text,
                                file_name: message.file_name.clone(),
                                file_size: message.file_size,
                                sha256_hex: message.sha256_hex.clone(),
                                timestamp_unix: if message.timestamp_unix == 0 {
                                    current_unix_ms_u64() / 1000
                                } else {
                                    message.timestamp_unix
                                },
                            };
                            if clean_msg.validate().is_err() {
                                continue;
                            }
                            if drop_inbox.add_entry(DropEntry::from_message(&clean_msg, false)) {
                                if let Err(err) =
                                    service::write_drop_inbox_ipc(&id_dir, &drop_inbox)
                                {
                                    tracing::debug!(
                                        error = %err,
                                        "failed to persist drop_inbox.json"
                                    );
                                }
                            }
                            if clean_msg.target_device.is_none() {
                                if let Err(err) =
                                    server.send_drop_v2_except(client_id, clean_msg).await
                                {
                                    tracing::debug!(
                                        error = %err,
                                        "failed to fan-out DropV2 to sibling peers"
                                    );
                                }
                            } else if let Some(ref target_name) = clean_msg.target_device {
                                let needle = target_name.trim();
                                let snapshot = server.connected_clients_info().await;
                                if let Some(target_cid) = snapshot
                                    .iter()
                                    .find(|c| {
                                        c.client_id != client_id
                                            && c.client_name.eq_ignore_ascii_case(needle)
                                    })
                                    .map(|c| c.client_id)
                                {
                                    let _ = server.send_drop_v2_to(target_cid, clean_msg).await;
                                }
                            }
                        }
                        HostEvent::PhoneControlV2 {
                            client_id,
                            device_name,
                            control,
                        } => {
                            if control.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid PhoneControlV2");
                                continue;
                            }
                            match control.action {
                                AetherPhoneAction::StateReport {
                                    dnd_enabled,
                                    torch_on,
                                    ringer_mode,
                                    media_volume_pct,
                                    call_state,
                                    caller_label,
                                    battery_pct,
                                    charging,
                                    storage_used_gb,
                                    storage_total_gb,
                                    network_label,
                                } => {
                                    let prev_state = prev_call_state_by_client
                                        .insert(client_id, call_state)
                                        .unwrap_or(AetherCallState::Idle);
                                    let other_client_in_call = prev_call_state_by_client
                                        .iter()
                                        .any(|(&cid, st)| {
                                            cid != client_id && *st != AetherCallState::Idle
                                        });
                                    if !(call_state == AetherCallState::Idle
                                        && other_client_in_call)
                                    {
                                        phone_state_client_id = Some(client_id);
                                        let clean_dev = sanitize_aether_single_line(
                                            &device_name,
                                            MAX_AETHER_ID_BYTES,
                                        );
                                        let ipc_state = service::AetherPhoneStateIpc {
                                            client_id,
                                            device_name: clean_dev,
                                            dnd_enabled,
                                            torch_on,
                                            ringer_mode,
                                            media_volume_pct: media_volume_pct.min(100),
                                            call_state,
                                            caller_label: caller_label.map(|s| {
                                                sanitize_aether_single_line(
                                                    &s,
                                                    MAX_AETHER_ID_BYTES,
                                                )
                                            }),
                                            battery_pct: battery_pct.map(|b| b.min(100)),
                                            charging,
                                            storage_used_gb,
                                            storage_total_gb,
                                            network_label: network_label.map(|s| {
                                                sanitize_aether_single_line(&s, 32)
                                            }),
                                            updated_unix: current_unix_ms_u64() / 1000,
                                        };
                                        if let Err(err) =
                                            service::write_phone_state_ipc(&id_dir, &ipc_state)
                                        {
                                            tracing::debug!(
                                                error = %err,
                                                "failed to persist phone_state.json"
                                            );
                                        }
                                    }

                                    // Call Pause via SMTC: pause local media on incoming/active
                                    // call, resume ONLY if Velox paused it for this exact client
                                    // and media is still paused when the call ends.
                                    let was_idle = prev_state == AetherCallState::Idle;
                                    let is_in_call = matches!(
                                        call_state,
                                        AetherCallState::Ringing | AetherCallState::Offhook
                                    );
                                    if current_settings.call_pause_media {
                                        if was_idle
                                            && is_in_call
                                            && call_pause_owner_client_id.is_none()
                                        {
                                            let np_dir = id_dir.clone();
                                            let is_playing = tokio::task::spawn_blocking(move || {
                                                is_local_media_playing_fresh(&np_dir)
                                            })
                                            .await
                                            .unwrap_or(false);
                                            if is_playing {
                                                let _ = inject_remote_media_action(
                                                    RemoteMediaAction::PlayPause,
                                                );
                                                call_pause_owner_client_id = Some(client_id);
                                                tracing::info!(
                                                    client_id,
                                                    "paused local media on incoming/active phone call"
                                                );
                                            }
                                        } else if !was_idle
                                            && call_state == AetherCallState::Idle
                                            && call_pause_owner_client_id == Some(client_id)
                                        {
                                            call_pause_owner_client_id = None;
                                            let np_dir = id_dir.clone();
                                            let is_playing_now =
                                                tokio::task::spawn_blocking(move || {
                                                    is_local_media_playing_fresh(&np_dir)
                                                })
                                                .await
                                                .unwrap_or(true);
                                            if !is_playing_now {
                                                let _ = inject_remote_media_action(
                                                    RemoteMediaAction::PlayPause,
                                                );
                                                tracing::info!(
                                                    client_id,
                                                    "resumed local media after phone call ended"
                                                );
                                            } else {
                                                tracing::info!(
                                                    client_id,
                                                    "skipping auto-resume after phone call: local media already playing"
                                                );
                                            }
                                        }
                                    } else if call_state == AetherCallState::Idle
                                        && call_pause_owner_client_id == Some(client_id)
                                    {
                                        call_pause_owner_client_id = None;
                                    }
                                }
                                AetherPhoneAction::FollowDndSync { enabled } => {
                                    tracing::debug!(
                                        client_id,
                                        enabled,
                                        follow_phone_dnd = current_settings.follow_phone_dnd,
                                        "received FollowDndSync from connected phone"
                                    );
                                    if phone_state_client_id.is_none()
                                        || phone_state_client_id == Some(client_id)
                                    {
                                        phone_state_client_id = Some(client_id);
                                        let now_secs = current_unix_ms_u64() / 1000;
                                        let mut st = service::read_phone_state_ipc(&id_dir)
                                            .filter(|existing| existing.client_id == client_id)
                                            .unwrap_or_else(|| service::AetherPhoneStateIpc {
                                                client_id,
                                                device_name: sanitize_aether_single_line(
                                                    &device_name,
                                                    MAX_AETHER_ID_BYTES,
                                                ),
                                                dnd_enabled: enabled,
                                                torch_on: false,
                                                ringer_mode: velox_core::protocol::AetherRingerMode::Normal,
                                                media_volume_pct: 50,
                                                call_state: AetherCallState::Idle,
                                                caller_label: None,
                                                battery_pct: None,
                                                charging: false,
                                                storage_used_gb: None,
                                                storage_total_gb: None,
                                                network_label: None,
                                                updated_unix: now_secs,
                                            });
                                        st.dnd_enabled = enabled;
                                        st.updated_unix = now_secs;
                                        let _ = service::write_phone_state_ipc(&id_dir, &st);
                                    }
                                }
                                other => {
                                    tracing::debug!(
                                        client_id,
                                        action = ?other,
                                        "ignoring host-directed PhoneControlV2 action from client"
                                    );
                                }
                            }
                        }
                        HostEvent::PhoneDataV2 {
                            client_id,
                            device_name,
                            data,
                        } => {
                            if data.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid PhoneDataV2");
                                continue;
                            }
                            let clean_dev = sanitize_aether_single_line(
                                &device_name,
                                MAX_AETHER_ID_BYTES,
                            );
                            let now_secs = current_unix_ms_u64() / 1000;
                            let state = phone_data_state.get_or_insert_with(|| {
                                service::PhoneDataStateIpc {
                                    client_id,
                                    device_name: clean_dev.clone(),
                                    sms_threads: Vec::new(),
                                    sms_permission_missing: false,
                                    photos: Vec::new(),
                                    photos_total_count: 0,
                                    photos_permission_missing: false,
                                    contacts: Vec::new(),
                                    contacts_permission_missing: false,
                                    last_sms_result: None,
                                    last_photo_status: None,
                                    last_saved_photo_path: None,
                                    saved_photo_ids: Vec::new(),
                                    updated_unix: now_secs,
                                }
                            });
                            if state.client_id != client_id {
                                *state = service::PhoneDataStateIpc {
                                    client_id,
                                    device_name: clean_dev.clone(),
                                    sms_threads: Vec::new(),
                                    sms_permission_missing: false,
                                    photos: Vec::new(),
                                    photos_total_count: 0,
                                    photos_permission_missing: false,
                                    contacts: Vec::new(),
                                    contacts_permission_missing: false,
                                    last_sms_result: None,
                                    last_photo_status: None,
                                    last_saved_photo_path: None,
                                    saved_photo_ids: Vec::new(),
                                    updated_unix: now_secs,
                                };
                            } else if !clean_dev.is_empty() {
                                state.device_name = clean_dev;
                            }

                            let mut should_persist = false;
                            match data.payload {
                                AetherPhoneDataPayload::SmsThreadsResponse {
                                    threads,
                                    permission_missing,
                                } => {
                                    state.sms_threads = threads;
                                    state.sms_permission_missing = permission_missing;
                                    state.updated_unix = now_secs;
                                    should_persist = true;
                                }
                                AetherPhoneDataPayload::PhotoListResponse {
                                    items,
                                    total_count,
                                    permission_missing,
                                } => {
                                    let mut keep_thumbs = Vec::with_capacity(items.len());
                                    let mut ipc_photos = Vec::with_capacity(items.len());
                                    for item in items.into_iter().take(24) {
                                        let thumb_file = if !item.thumb_jpeg.is_empty() {
                                            match service::write_phone_thumb_safe(
                                                &id_dir,
                                                &item.photo_id,
                                                &item.thumb_jpeg,
                                            ) {
                                                Ok(fname) => {
                                                    keep_thumbs.push(fname.clone());
                                                    Some(fname)
                                                }
                                                Err(err) => {
                                                    tracing::debug!(
                                                        error = %err,
                                                        photo_id = %item.photo_id,
                                                        "skipped invalid phone thumbnail"
                                                    );
                                                    None
                                                }
                                            }
                                        } else {
                                            None
                                        };
                                        ipc_photos.push(service::PhonePhotoItemIpc {
                                            photo_id: item.photo_id,
                                            file_name: item.file_name,
                                            album: item.album,
                                            width: item.width,
                                            height: item.height,
                                            size_bytes: item.size_bytes,
                                            timestamp_unix: item.timestamp_unix,
                                            thumb_file,
                                        });
                                    }
                                    service::prune_phone_thumbs_except(&id_dir, &keep_thumbs);
                                    state.photos = ipc_photos;
                                    state.photos_total_count = total_count;
                                    state.photos_permission_missing = permission_missing;
                                    state.updated_unix = now_secs;
                                    should_persist = true;
                                }
                                AetherPhoneDataPayload::ContactsResponse {
                                    contacts,
                                    permission_missing,
                                } => {
                                    state.contacts = contacts;
                                    state.contacts_permission_missing = permission_missing;
                                    state.updated_unix = now_secs;
                                    should_persist = true;
                                }
                                AetherPhoneDataPayload::SendSmsResult { ok, detail } => {
                                    state.last_sms_result = Some((ok, detail));
                                    state.updated_unix = now_secs;
                                    should_persist = true;
                                }
                                AetherPhoneDataPayload::RemotePhotoStatus { ok, detail } => {
                                    if !ok {
                                        let orphan_keys: Vec<(u64, String)> =
                                            partial_photo_downloads
                                                .keys()
                                                .filter(|(cid, _)| *cid == client_id)
                                                .cloned()
                                                .collect();
                                        for k in orphan_keys {
                                            if let Some(dl) = partial_photo_downloads.remove(&k) {
                                                abort_partial_photo_download(dl);
                                            }
                                        }
                                    }
                                    state.last_photo_status = Some((ok, detail));
                                    state.updated_unix = now_secs;
                                    should_persist = true;
                                }
                                AetherPhoneDataPayload::PhotoFullChunk {
                                    photo_id,
                                    file_name,
                                    total_size,
                                    offset,
                                    data: chunk_bytes,
                                    eof,
                                    sha256_hex: expected_sha,
                                } => {
                                    // Evict stale partial downloads older than 120s.
                                    let expired_keys: Vec<(u64, String)> = partial_photo_downloads
                                        .iter()
                                        .filter(|(_, dl)| {
                                            dl.started_at.elapsed() > Duration::from_secs(120)
                                        })
                                        .map(|(k, _)| k.clone())
                                        .collect();
                                    for k in expired_keys {
                                        if let Some(dl) = partial_photo_downloads.remove(&k) {
                                            abort_partial_photo_download(dl);
                                        }
                                    }

                                    let key = (client_id, photo_id.clone());
                                    let mut fail_reason: Option<String> = None;
                                    let mut finished = false;

                                    if total_size == 0
                                        || total_size > MAX_AETHER_PHOTO_FULL_TOTAL_BYTES
                                        || validate_single_name(&file_name).is_err()
                                    {
                                        if let Some(dl) = partial_photo_downloads.remove(&key) {
                                            abort_partial_photo_download(dl);
                                        }
                                        fail_reason = Some(format!(
                                            "Metadati foto non validi ({photo_id})"
                                        ));
                                    } else {
                                        if offset == 0 {
                                            if let Some(prev) = partial_photo_downloads.remove(&key) {
                                                abort_partial_photo_download(prev);
                                            }
                                            if partial_photo_downloads.len() >= 4 {
                                                tracing::warn!(
                                                    "ignoring PhotoFullChunk: too many concurrent photo downloads"
                                                );
                                                fail_reason = Some(format!(
                                                    "Troppi download foto contemporanei ({file_name})"
                                                ));
                                            } else {
                                                let seq = UPLOAD_TMP_SEQ
                                                    .fetch_add(1, Ordering::Relaxed);
                                                let tmp_name = format!(
                                                    ".velox-photo.{}.{seq}.part",
                                                    std::process::id()
                                                );
                                                match open_user_downloads_temp_file_safe(
                                                    Some("Photos"),
                                                    &tmp_name,
                                                ) {
                                                    Ok((_dest_dir, part_path, file)) => {
                                                        partial_photo_downloads.insert(
                                                            key.clone(),
                                                            PartialPhotoDownload {
                                                                part_path,
                                                                file_name: file_name.clone(),
                                                                total_size,
                                                                received_offset: 0,
                                                                file,
                                                                hasher: Sha256::new(),
                                                                started_at: Instant::now(),
                                                            },
                                                        );
                                                    }
                                                    Err(err) => {
                                                        fail_reason = Some(format!(
                                                            "Cartella foto non disponibile ({file_name}): {err}"
                                                        ));
                                                    }
                                                }
                                            }
                                        }

                                        if fail_reason.is_none() {
                                            if let Some(dl) = partial_photo_downloads.get_mut(&key) {
                                                if dl.total_size != total_size
                                                    || dl.file_name != file_name
                                                    || dl.received_offset != offset
                                                    || offset
                                                        .saturating_add(chunk_bytes.len() as u64)
                                                        > dl.total_size
                                                {
                                                    fail_reason = Some(format!(
                                                        "Download foto interrotto ({file_name})"
                                                    ));
                                                } else {
                                                    use std::io::Write as _;
                                                    if !chunk_bytes.is_empty() {
                                                        if dl.file.write_all(&chunk_bytes).is_err() {
                                                            fail_reason = Some(format!(
                                                                "Errore scrittura foto ({file_name})"
                                                            ));
                                                        } else {
                                                            dl.hasher.update(&chunk_bytes);
                                                            dl.received_offset = dl
                                                                .received_offset
                                                                .saturating_add(
                                                                    chunk_bytes.len() as u64,
                                                                );
                                                        }
                                                    }
                                                    if fail_reason.is_none() && eof {
                                                        if dl.received_offset > 0
                                                            && dl.received_offset <= dl.total_size
                                                        {
                                                            finished = true;
                                                        } else {
                                                            fail_reason = Some(format!(
                                                                "Download foto incompleto ({file_name})"
                                                            ));
                                                        }
                                                    }
                                                }
                                            } else {
                                                fail_reason = Some(format!(
                                                    "Sequenza download foto interrotta ({file_name})"
                                                ));
                                            }
                                        }
                                    }

                                    if let Some(reason) = fail_reason {
                                        if let Some(dl) = partial_photo_downloads.remove(&key) {
                                            abort_partial_photo_download(dl);
                                        }
                                        state.last_photo_status = Some((false, reason));
                                        state.updated_unix = now_secs;
                                        should_persist = true;
                                    } else if finished {
                                        if let Some(dl) = partial_photo_downloads.remove(&key) {
                                            let digest = dl.hasher.finalize();
                                            let mut computed_hex = String::with_capacity(64);
                                            for b in digest {
                                                let _ = std::fmt::Write::write_fmt(
                                                    &mut computed_hex,
                                                    format_args!("{b:02x}"),
                                                );
                                            }
                                            let _ = dl.file.sync_all();
                                            let part_path = dl.part_path;
                                            let clean_fname = dl.file_name;
                                            let total_sz = dl.total_size;
                                            let recv_sz = dl.received_offset;
                                            drop(dl.file);

                                            if let Err(err_msg) = validate_photo_eof_integrity(
                                                total_sz,
                                                recv_sz,
                                                &computed_hex,
                                                expected_sha.as_deref(),
                                            ) {
                                                remove_user_downloads_temp_file_safe(&part_path);
                                                state.last_photo_status = Some((
                                                    false,
                                                    format!("{err_msg} ({clean_fname})"),
                                                ));
                                                state.updated_unix = now_secs;
                                                should_persist = true;
                                            } else {
                                                match commit_user_downloads_temp_file_safe(
                                                    Some("Photos"),
                                                    &part_path,
                                                    &clean_fname,
                                                ) {
                                                    Ok(final_path) => {
                                                        if !state
                                                            .saved_photo_ids
                                                            .iter()
                                                            .any(|id| id == &photo_id)
                                                        {
                                                            if state.saved_photo_ids.len() >= 128 {
                                                                state.saved_photo_ids.remove(0);
                                                            }
                                                            state
                                                                .saved_photo_ids
                                                                .push(photo_id.clone());
                                                        }
                                                        let saved_str = final_path
                                                            .to_string_lossy()
                                                            .into_owned();
                                                        state.last_saved_photo_path =
                                                            Some(saved_str);
                                                        state.last_photo_status = Some((
                                                            true,
                                                            format!("Salvata: {clean_fname}"),
                                                        ));
                                                        state.updated_unix = now_secs;
                                                        should_persist = true;
                                                    }
                                                    Err(err) => {
                                                        state.last_photo_status = Some((
                                                            false,
                                                            format!(
                                                                "Salvataggio foto non riuscito ({clean_fname}): {err}"
                                                            ),
                                                        ));
                                                        state.updated_unix = now_secs;
                                                        should_persist = true;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                other => {
                                    tracing::debug!(
                                        client_id,
                                        payload = ?other,
                                        "ignoring host-directed PhoneDataV2 payload from client"
                                    );
                                }
                            }
                            if should_persist {
                                if let Err(err) =
                                    service::write_phone_data_state_ipc(&id_dir, state)
                                {
                                    tracing::debug!(
                                        error = %err,
                                        "failed to persist phone_data_state.json"
                                    );
                                }
                            }
                        }
                        HostEvent::CompanionV3 {
                            client_id,
                            device_name,
                            packet,
                        } => {
                            if !connected_android_clients.contains(&client_id) {
                                tracing::debug!(
                                    client_id,
                                    "ignoring CompanionV3 packet from non-Android client"
                                );
                                continue;
                            }
                            if packet.validate().is_err() {
                                tracing::debug!(client_id, "ignoring invalid CompanionV3 packet");
                                continue;
                            }
                            match packet.payload {
                                AetherCompanionPayload::AppIconReport {
                                    package_name,
                                    png_bytes,
                                } => {
                                    match service::save_phone_app_icon_png(
                                        &id_dir,
                                        &package_name,
                                        &png_bytes,
                                    ) {
                                        Ok(_) => {
                                            // Signal UI state refresh so Notifications / Phone Hub / Apps
                                            // decode the newly cached 36x36 WIC PNG immediately.
                                            companion_v3_state.updated_unix =
                                                current_unix_ms_u64() / 1000;
                                            let _ = service::write_companion_v3_state_ipc(
                                                &id_dir,
                                                &companion_v3_state,
                                            );
                                        }
                                        Err(err) => {
                                            tracing::debug!(
                                                client_id,
                                                package = %package_name,
                                                error = %err,
                                                "rejected invalid AppIconReport PNG"
                                            );
                                        }
                                    }
                                }
                                AetherCompanionPayload::WebcamJpegFrame {
                                    seq: _,
                                    width: _,
                                    height: _,
                                    jpeg_bytes,
                                } => {
                                    if !companion_v3_state.webcam_active
                                        || webcam_active_client_id != Some(client_id)
                                    {
                                        tracing::trace!(
                                            client_id,
                                            active = companion_v3_state.webcam_active,
                                            owner = ?webcam_active_client_id,
                                            "dropping unsolicited WebcamJpegFrame from non-active client"
                                        );
                                        continue;
                                    }
                                    if webcam_shm_publisher.is_none() {
                                        match service::WebcamShmPublisher::open_or_create() {
                                            Ok(pub_handle) => {
                                                webcam_shm_publisher = Some(pub_handle);
                                            }
                                            Err(err) => {
                                                tracing::warn!(
                                                    error = %err,
                                                    "failed to initialize VeloxWebcamShm publisher"
                                                );
                                            }
                                        }
                                    }
                                    if let Some(ref pub_handle) = webcam_shm_publisher {
                                        let _ = pub_handle.publish_frame(
                                            &jpeg_bytes,
                                            0,
                                            companion_v3_state.webcam_front,
                                            current_unix_ms_u64(),
                                        );
                                    }
                                }
                                AetherCompanionPayload::PhoneAppsReport { apps } => {
                                    tracing::info!(
                                        client_id,
                                        phone = %device_name,
                                        app_count = apps.len(),
                                        "received PhoneAppsReport from Companion phone"
                                    );
                                    let mut missing_pkgs = Vec::new();
                                    for app in &apps {
                                        if missing_pkgs.len() >= 40 {
                                            break;
                                        }
                                        let pkg = app.package_name.trim();
                                        if !pkg.is_empty()
                                            && service::sanitize_phone_icon_filename(pkg).is_some()
                                            && !service::has_cached_phone_icon(&id_dir, pkg)
                                            && !requested_app_icons.contains(pkg)
                                        {
                                            if requested_app_icons.len() >= 256 {
                                                requested_app_icons.clear();
                                            }
                                            requested_app_icons.insert(pkg.to_owned());
                                            missing_pkgs.push(pkg.to_owned());
                                        }
                                    }
                                    companion_v3_state.phone_apps = apps;
                                    companion_v3_state.updated_unix = current_unix_ms_u64() / 1000;
                                    let _ = service::write_companion_v3_state_ipc(
                                        &id_dir,
                                        &companion_v3_state,
                                    );
                                    if !missing_pkgs.is_empty() {
                                        let srv = Arc::clone(&server);
                                        tokio::spawn(async move {
                                            for pkg in missing_pkgs {
                                                let pkt = make_companion_v3(
                                                    AetherCompanionPayload::RequestAppIcon {
                                                        package_name: pkg,
                                                    },
                                                );
                                                if pkt.validate().is_ok() {
                                                    let _ =
                                                        srv.send_companion_v3_to(client_id, pkt)
                                                            .await;
                                                }
                                            }
                                        });
                                    }
                                }
                                AetherCompanionPayload::BiometricUnlockResponse {
                                    challenge_nonce,
                                    approved,
                                } => {
                                    let Some((_, _, expected_cid)) =
                                        pending_biometric_challenge.as_ref()
                                    else {
                                        continue;
                                    };
                                    if *expected_cid != client_id {
                                        tracing::debug!(
                                            client_id,
                                            expected_cid = *expected_cid,
                                            "ignoring BiometricUnlockResponse from non-challenged client"
                                        );
                                        continue;
                                    }
                                    let now_secs = current_unix_ms_u64() / 1000;
                                    let matched = pending_biometric_challenge
                                        .take()
                                        .is_some_and(|(expected, issued_at, exp_cid)| {
                                            exp_cid == client_id
                                                && issued_at.elapsed() <= Duration::from_secs(60)
                                                && constant_time_eq_16(&expected, &challenge_nonce)
                                        });
                                    companion_v3_state.biometric_status = Some(if matched && approved {
                                        format!("verified:{now_secs}")
                                    } else {
                                        format!("rejected:{now_secs}")
                                    });
                                    companion_v3_state.updated_unix = now_secs;
                                    let _ = service::write_companion_v3_state_ipc(
                                        &id_dir,
                                        &companion_v3_state,
                                    );
                                }
                                AetherCompanionPayload::DriveManifestRequest => {
                                    if current_settings.velox_drive_enabled {
                                        let srv = Arc::clone(&server);
                                        tokio::spawn(async move {
                                            let res = tokio::task::spawn_blocking(
                                                resolve_and_scan_user_velox_drive,
                                            )
                                            .await;
                                            if let Ok(Ok((_, entries))) = res {
                                                let pkt = make_companion_v3(
                                                    AetherCompanionPayload::DriveManifestReport {
                                                        entries,
                                                    },
                                                );
                                                if pkt.validate().is_ok() {
                                                    let _ =
                                                        srv.send_companion_v3_to(client_id, pkt)
                                                            .await;
                                                }
                                            }
                                        });
                                    }
                                }
                                AetherCompanionPayload::DriveManifestReport {
                                    entries: remote_entries,
                                } => {
                                    if current_settings.velox_drive_enabled {
                                        let srv = Arc::clone(&server);
                                        let sd = Arc::clone(&shutdown);
                                        let done_tx = drive_sync_done_tx.clone();
                                        tokio::spawn(async move {
                                            let scan_res = tokio::task::spawn_blocking(
                                                resolve_and_scan_user_velox_drive,
                                            )
                                            .await;
                                            let Ok(Ok((_, local_entries))) = scan_res else {
                                                let _ = done_tx.send((
                                                    0,
                                                    crate::i18n::tr(
                                                        "Cartella Velox Drive non disponibile",
                                                    )
                                                    .to_owned(),
                                                ));
                                                return;
                                            };
                                            let plan =
                                                velox_core::velox_drive::compute_drive_sync_plan(
                                                    &local_entries,
                                                    &remote_entries,
                                                );
                                            let mut actions_count = 0u32;
                                            for (idx, rel_pull) in plan
                                                .files_to_pull
                                                .into_iter()
                                                .take(64)
                                                .enumerate()
                                            {
                                                if sd.load(Ordering::Relaxed) {
                                                    break;
                                                }
                                                if idx >= 32 {
                                                    tokio::time::sleep(Duration::from_millis(85))
                                                        .await;
                                                }
                                                let pkt = make_companion_v3(
                                                    AetherCompanionPayload::DrivePullFile {
                                                        rel_path: rel_pull,
                                                    },
                                                );
                                                if pkt.validate().is_ok()
                                                    && srv
                                                        .send_companion_v3_to(client_id, pkt)
                                                        .await
                                                        .is_ok()
                                                {
                                                    actions_count =
                                                        actions_count.saturating_add(1);
                                                }
                                            }
                                            for rel_push in plan.files_to_push.into_iter().take(64)
                                            {
                                                if push_velox_drive_file_to_client(
                                                    Arc::clone(&srv),
                                                    client_id,
                                                    rel_push,
                                                    Arc::clone(&sd),
                                                )
                                                .await
                                                .is_ok()
                                                {
                                                    actions_count =
                                                        actions_count.saturating_add(1);
                                                }
                                            }
                                            let total_synced =
                                                (local_entries.len() as u32).max(actions_count);
                                            let msg = crate::i18n::pick(
                                                format!(
                                                    "Velox Drive allineato ({total_synced} file)"
                                                ),
                                                format!(
                                                    "Velox Drive synced ({total_synced} files)"
                                                ),
                                            );
                                            let _ = done_tx.send((total_synced, msg));
                                        });
                                    }
                                }
                                AetherCompanionPayload::DrivePullFile { rel_path } => {
                                    if current_settings.velox_drive_enabled {
                                        let srv = Arc::clone(&server);
                                        let sd = Arc::clone(&shutdown);
                                        tokio::spawn(async move {
                                            if let Err(err) = push_velox_drive_file_to_client(
                                                srv, client_id, rel_path, sd,
                                            )
                                            .await
                                            {
                                                tracing::debug!(
                                                    client_id,
                                                    error = %err,
                                                    "VeloxDrive pull file transfer ended"
                                                );
                                            }
                                        });
                                    }
                                }
                                _ => {
                                    tracing::trace!(
                                        client_id,
                                        "ignoring host-directed CompanionV3 variant from client"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        // Graceful shutdown order: unconditionally tear down Privacy Curtain, laser overlay,
        // virtual gamepads, mic renderer, and display resolution BEFORE stopping network & threads.
        if let Ok(guard) = active_host_file_push.lock() {
            if let Some((_, ref flag)) = *guard {
                flag.store(true, Ordering::SeqCst);
            }
        }
        bridged_notifications.clear();
        bridged_notification_owners.clear();
        rezume_inbox.clear();
        drop_inbox.clear();
        for (_, dl) in partial_photo_downloads.drain() {
            abort_partial_photo_download(dl);
        }
        clear_host_clipboard_history(&host_clipboard_history, &id_dir);
        service::clear_pending_session_ipc_files(&id_dir);
        drop(privacy_curtain);
        drop(laser_overlay);
        drop(active_virtual_display);
        vigem_manager.release_all();
        drop(mic_renderer);
        drop(resolution_guard);
        server.set_live_video_codec(None);
        relay_generation.fetch_add(1, Ordering::AcqRel);
        server.disable_udp_relay();
        shutdown.store(true, Ordering::SeqCst);
        client_active.store(false, Ordering::SeqCst);
        server.set_file_sync_handler(None);
        server.shutdown().await;

        // Allow cloud_signaling_task up to 2.5s to send clean /api/v1/unregister on shutdown.
        let mut cloud_signaling_task = cloud_signaling_task;
        if tokio::time::timeout(Duration::from_millis(2500), &mut cloud_signaling_task)
            .await
            .is_err()
        {
            cloud_signaling_task.abort();
        }
        if let Some(demux_task) = signaling_demux_task {
            demux_task.abort();
        }
        signaling_task.abort();
        clipboard_task.abort();
        drop(audio_tx_template);
        audio_task.abort();
        video_task.abort();
        cursor_task.abort();

        if let Some(daemon) = clipboard_daemon {
            daemon.stop();
        }
        if let Some(discovery) = discovery_handle {
            discovery.stop();
        }
        if let Some(update_server) = update_server_handle {
            update_server.stop();
        }
        if let Some(tray) = tray_handle {
            tray.stop();
        }
        if let Some(wasapi) = wasapi_handle {
            wasapi.stop();
        }
        if let Some(nat_thread) = nat_upnp_thread {
            let _ = nat_thread.join();
        }
        let _ = video_thread.join();

        tracing::info!("Velox Host exited cleanly");
        Ok(())
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ServiceDispatch {
    WindowsService(Vec<OsString>),
    SystemHost(Vec<OsString>),
    InstallService(Vec<OsString>),
    UninstallService(Vec<OsString>),
}

fn detect_service_dispatch(raw_args: &[OsString]) -> Option<ServiceDispatch> {
    let first = raw_args.first()?.to_str()?;
    match first {
        "--service" => Some(ServiceDispatch::WindowsService(raw_args[1..].to_vec())),
        "--system-host" => Some(ServiceDispatch::SystemHost(raw_args[1..].to_vec())),
        "--install-service" => Some(ServiceDispatch::InstallService(raw_args[1..].to_vec())),
        "--uninstall-service" => Some(ServiceDispatch::UninstallService(raw_args[1..].to_vec())),
        _ => None,
    }
}

fn try_dispatch_service_modes(raw_args: &[OsString]) -> Option<ExitCode> {
    match detect_service_dispatch(raw_args)? {
        ServiceDispatch::WindowsService(forwarded_args) => {
            init_tracing();
            Some(service::run_windows_service_dispatcher(forwarded_args))
        }
        ServiceDispatch::InstallService(rest_args) => {
            init_tracing();
            Some(service::run_install_service_cli(&rest_args))
        }
        ServiceDispatch::UninstallService(rest_args) => {
            init_tracing();
            Some(service::run_uninstall_service_cli(&rest_args))
        }
        ServiceDispatch::SystemHost(rest_args) => {
            init_tracing();
            init_dpi_awareness();
            updater::cleanup_staged_updater_if_requested(&rest_args);
            let sanitized = updater::strip_cleanup_staged_args(&rest_args);
            let mut opts = match parse_serve_args(
                sanitized
                    .into_iter()
                    .filter(|a| a.to_str() != Some("--serve")),
            ) {
                Ok(o) => o,
                Err(err) => {
                    tracing::error!(error = %err, "invalid arguments for --system-host");
                    return Some(ExitCode::FAILURE);
                }
            };
            opts.enable_tray = false;
            opts.show_dashboard_on_start = false;
            opts.system_host_mode = true;
            Some(match run_serve(opts) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    tracing::error!(error = %err, "Velox --system-host error");
                    ExitCode::FAILURE
                }
            })
        }
    }
}

fn run_companion_dashboard(starts_minimized: bool, explicit_gui: bool) -> ExitCode {
    let config_dir = match service::shared_service_config_dir() {
        Some(dir) => dir,
        None => match host_identity_dir() {
            Ok(dir) => dir,
            Err(err) => {
                tracing::error!(error = %err, "companion dashboard failed to locate config directory");
                return ExitCode::FAILURE;
            }
        },
    };
    let effective_settings = crate::tray::load_effective_settings_for_startup(&config_dir);
    crate::i18n::set_ui_language(effective_settings.ui_language);
    let live_status_dir = config_dir.clone();
    let live = service::read_live_status(&live_status_dir);

    let fallback_lan_ip = discover_local_lan_ips()
        .into_iter()
        .next()
        .unwrap_or_else(|| Ipv4Addr::LOCALHOST.to_string());
    let fallback_ts_ip = discover_tailscale_ipv4();
    let port = live.as_ref().map_or(DEFAULT_PORT, |s| s.port);
    let lan_ip = live
        .as_ref()
        .map(|s| s.lan_ip.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_lan_ip);
    let tailscale_ip = live
        .as_ref()
        .and_then(|s| s.tailscale_ip.clone())
        .or(fallback_ts_ip);
    let cert_sha256 = live
        .as_ref()
        .map(|s| s.cert_sha256.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::fs::read(live_status_dir.join("host_cert.der"))
                .or_else(|_| std::fs::read(config_dir.join("host_cert.der")))
                .ok()
                .filter(|bytes| !bytes.is_empty())
                .map(|bytes| sha256_hex(&bytes))
        })
        .unwrap_or_default();
    let velox_id = live
        .as_ref()
        .map(|s| s.velox_id.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if cert_sha256.is_empty() {
                "VLX-SYNC-WAIT".to_owned()
            } else {
                derive_velox_id(&cert_sha256)
            }
        });
    let pairing_code = live
        .as_ref()
        .map(|s| s.pairing_code.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "----".to_owned());

    let make_uri = |host: &str| -> String {
        if cert_sha256.is_empty() || pairing_code == "----" {
            format!("{host}:{port}")
        } else {
            encode_pairing_uri(&PairingPayload {
                host: host.to_owned(),
                port,
                cert_sha256: cert_sha256.clone(),
                pairing_code: pairing_code.clone(),
            })
            .unwrap_or_else(|_| format!("{host}:{port}"))
        }
    };
    let pairing_uri = make_uri(&lan_ip);
    let tailscale_uri = tailscale_ip.as_deref().map(make_uri);

    let initial_access_key = load_persistent_access_key(&config_dir);
    let initial_signaling_server = load_signaling_server(&config_dir);
    let friends_store = Arc::new(RwLock::new(FriendsStore::load(
        &config_dir.join(FRIENDS_FILENAME),
    )));
    let network_snapshot = Arc::new(Mutex::new(HostNetworkSnapshot {
        lan_ip: lan_ip.clone(),
        tailscale_ip: tailscale_ip.clone(),
        public_endpoint: live.as_ref().and_then(|s| s.public_endpoint.clone()),
        upnp_active: live.as_ref().is_some_and(|s| s.upnp_active),
        signaling_status: live
            .as_ref()
            .map(|s| s.signaling_status.clone())
            .unwrap_or_default(),
        signaling_server: initial_signaling_server.clone(),
    }));

    let id_dir_for_key = config_dir.clone();
    let on_access_key_saved: crate::tray::AccessKeySaveCallback = Arc::new(move |raw| {
        save_persistent_access_key(&id_dir_for_key, raw.as_deref())
            .map(|saved| saved.is_some())
            .map_err(|e| format_config_write_error(&e))
    });

    let id_dir_for_sig = config_dir.clone();
    let snap_for_sig = Arc::clone(&network_snapshot);
    let on_signaling_saved: crate::tray::SignalingSaveCallback =
        Arc::new(move |raw| match save_signaling_server(&id_dir_for_sig, raw.as_deref()) {
            Ok(saved) => {
                if let Ok(mut snap) = snap_for_sig.lock() {
                    snap.signaling_server = saved.clone();
                    if saved.is_none() {
                        snap.signaling_status.clear();
                    }
                }
                Ok(saved)
            }
            Err(err) => Err(format_config_write_error(&err)),
        });

    let host_name = std::env::var("COMPUTERNAME")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Velox-PC".to_owned());

    let shutdown = Arc::new(AtomicBool::new(false));
    tracing::info!(
        config_dir = %config_dir.display(),
        live_status_dir = %live_status_dir.display(),
        velox_id = %velox_id,
        "VeloxService active; launching Dashboard in Companion Mode (zero port bindings)"
    );

    let show_on_start = !starts_minimized && (explicit_gui || !effective_settings.start_minimized);
    let initial_user_tag = live
        .as_ref()
        .and_then(|s| s.user_tag.clone())
        .or_else(|| effective_settings.current_user_tag());
    let active_user_tag = Arc::new(RwLock::new(initial_user_tag.clone()));
    let initial_device_name = live
        .as_ref()
        .map(|s| s.device_name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| effective_settings.effective_device_name(&host_name));
    let active_device_name = Arc::new(RwLock::new(initial_device_name));

    let kick_ipc_dir = config_dir.clone();
    let on_disconnect_target: crate::tray::DisconnectTargetCallback =
        Arc::new(move |req| service::write_kick_client_request(&kick_ipc_dir, &req));
    let on_disconnect_client: crate::tray::DisconnectClientCallback = Arc::new(|mode| {
        match mode {
            session_badge::BadgeKickMode::KickNow => {
                let _ = service::signal_kick_active_client();
            }
            session_badge::BadgeKickMode::KickAndBlock5m => {
                let _ = service::signal_kick_and_block_active_client();
            }
        }
    });

    let Some(tray_handle) = start_tray(TrayConfig {
        host_name,
        active_device_name,
        velox_id,
        initial_user_tag,
        active_user_tag,
        cert_sha256,
        pairing_uri,
        tailscale_uri,
        lan_ip,
        tailscale_ip,
        port,
        pairing_code,
        fps: effective_settings.host_fps.max(1),
        elevated: service::is_running_as_admin(),
        running_as_system: live.as_ref().is_none_or(|s| s.running_as_system),
        companion_service_mode: true,
        live_status_dir: Some(live_status_dir),
        show_on_start,
        config_dir,
        initial_access_key,
        initial_signaling_server,
        friends_store,
        network_snapshot,
        on_access_key_saved: Some(on_access_key_saved),
        on_signaling_saved: Some(on_signaling_saved),
        on_disconnect_client: Some(on_disconnect_client),
        on_disconnect_target: Some(on_disconnect_target),
        on_accepting_connections_changed: None,
        shutdown,
    }) else {
        tracing::error!("failed to start Companion Dashboard window thread");
        return ExitCode::FAILURE;
    };

    tray_handle.wait();
    ExitCode::SUCCESS
}

fn try_dispatch_embedded_viewer() -> Option<ExitCode> {
    let mut raw = std::env::args_os();
    let argv0 = raw.next().unwrap_or_else(|| OsString::from("velox-client"));
    let first = raw.next()?;
    if first.to_str() != Some("--viewer") {
        return None;
    }
    let mut forwarded = vec![argv0];
    forwarded.extend(raw);
    Some(velox_client_windows::run_cli_from_args(forwarded))
}

pub fn run_cli() -> ExitCode {
    let cli_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = updater::run_apply_update_cli(&cli_args) {
        return code;
    }
    if let Some(code) = try_dispatch_embedded_viewer() {
        return code;
    }
    if let Some(code) = try_dispatch_service_modes(&cli_args) {
        return code;
    }
    init_tracing();
    updater::cleanup_staged_updater_if_requested(&cli_args);

    let argv0 = std::env::args_os()
        .next()
        .unwrap_or_else(|| OsString::from("velox-host"));
    let mut sanitized_args = vec![argv0];
    sanitized_args.extend(updater::strip_cleanup_staged_args(&cli_args));

    let mode = match parse_args(sanitized_args) {
        Ok(mode) => mode,
        Err(err) => {
            tracing::error!(error = %err, "invalid command-line arguments");
            return ExitCode::FAILURE;
        }
    };

    match mode {
        RunMode::Help => {
            print_usage();
            ExitCode::SUCCESS
        }
        RunMode::EncodeTest => match run_encode_test() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(error = %err, "velox-host encode smoke test failed");
                ExitCode::FAILURE
            }
        },
        RunMode::Serve(opts) => match run_serve(opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(error = %err, "velox-host server error");
                ExitCode::FAILURE
            }
        },
        RunMode::Default | RunMode::Check => {
            init_dpi_awareness();
            let caps = probe_capabilities();
            let resolution = format!("{}x{}", caps.primary_width, caps.primary_height);

            match verify_packetizer_roundtrip() {
                Ok(fragments) => {
                    tracing::info!(
                        mode = mode.as_str(),
                        version = CORE_VERSION,
                        protocol = PROTOCOL_VERSION,
                        default_port = DEFAULT_PORT,
                        resolution = %resolution,
                        display_ready = caps.has_valid_display(),
                        nvenc_ready = caps.nvenc_dll_available,
                        self_test = "ok",
                        fragments,
                        "velox-host ready"
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    tracing::error!(
                        mode = mode.as_str(),
                        version = CORE_VERSION,
                        protocol = PROTOCOL_VERSION,
                        default_port = DEFAULT_PORT,
                        resolution = %resolution,
                        display_ready = caps.has_valid_display(),
                        nvenc_ready = caps.nvenc_dll_available,
                        self_test = "failed",
                        error = %err,
                        "velox-host self-test failed"
                    );
                    ExitCode::FAILURE
                }
            }
        }
    }
}

/// Entry point for the native Windows desktop GUI application (`Velox.exe`).
/// If Velox is already running in the tray (even elevated), focuses the existing window and exits.
/// Silent logon autostart arbitration. Returns `Some(code)` when this process must exit
/// (already running, disabled in Task Manager, or elevated launch delegated to `VeloxService`).
fn handle_logon_autostart(in_service_mode: bool) -> Option<ExitCode> {
    let elevated = is_current_process_elevated();
    if service::user_startup_entry_state() == service::UserStartupEntryState::DisabledByUser {
        // Task Manager → "Disabilitato" always wins over the elevated scheduled task.
        if elevated {
            service::remove_autostart_task();
        }
        tracing::info!("Velox autostart disabled by user in Task Manager; exiting");
        return Some(ExitCode::SUCCESS);
    }
    if crate::tray::dashboard_window_exists() {
        return Some(ExitCode::SUCCESS);
    }
    if elevated {
        return None;
    }
    // Non-elevated `HKCU\...\Run` path: give the elevated `VeloxAutostart` task time to win.
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(250));
        if crate::tray::dashboard_window_exists() {
            return Some(ExitCode::SUCCESS);
        }
    }
    if in_service_mode {
        // `VeloxService` may still be starting right after logon: retry the zero-UAC delegation.
        for _ in 0..40 {
            if crate::tray::dashboard_window_exists() {
                return Some(ExitCode::SUCCESS);
            }
            if service::request_elevated_ui_launch() {
                tracing::info!("logon autostart delegated elevated Velox UI launch to VeloxService");
                return Some(ExitCode::SUCCESS);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    None
}

/// Extracts an Explorer context-menu CLI action (`--send-file <path>` or `--qr-share <path>`)
/// from command-line arguments.
fn parse_explorer_cli_action(args: &[OsString]) -> Option<(service::ExplorerActionKind, String)> {
    let mut i = 0usize;
    while i < args.len() {
        match args[i].to_str() {
            Some("--send-file") => {
                let raw = args.get(i + 1)?.to_string_lossy().trim().to_owned();
                if raw.is_empty() {
                    return None;
                }
                return Some((service::ExplorerActionKind::SendFile, raw));
            }
            Some("--qr-share") => {
                let raw = args.get(i + 1)?.to_string_lossy().trim().to_owned();
                if raw.is_empty() {
                    return None;
                }
                return Some((service::ExplorerActionKind::QrShare, raw));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Removes `--send-file <path>` and `--qr-share <path>` pairs from CLI args before passing
/// remaining flags to `parse_serve_args`.
fn strip_explorer_cli_args(args: &[OsString]) -> Vec<OsString> {
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0usize;
    while i < args.len() {
        if matches!(args[i].to_str(), Some("--send-file" | "--qr-share")) {
            i += 2;
            continue;
        }
        out.push(args[i].clone());
        i += 1;
    }
    out
}

/// Handles Windows Explorer context-menu invocations (`--send-file <path>` / `--qr-share <path>`).
///
/// Validates and writes `explorer_action.json` in `%LOCALAPPDATA%\Velox` and signals
/// `Global\VeloxExplorerAction`. If a Velox Dashboard is already running, focuses it and
/// returns `Some(ExitCode::SUCCESS)`. If the Dashboard is not running yet, returns `None` so
/// `run_gui_app()` launches the Dashboard and processes `explorer_action.json` on startup.
pub fn try_handle_explorer_cli_action(args: &[OsString]) -> Option<ExitCode> {
    let (kind, raw_path) = parse_explorer_cli_action(args)?;
    if let Err(err) = service::write_explorer_action(kind, &raw_path) {
        tracing::warn!(error = %err, kind = ?kind, "Explorer context-menu action rejected");
        return Some(ExitCode::FAILURE);
    }

    if crate::tray::dashboard_window_exists() {
        let _ = service::signal_show_existing_ui_event();
        if !activate_existing_dashboard() {
            let _ = service::request_elevated_ui_launch();
        }
        return Some(ExitCode::SUCCESS);
    }

    // Dashboard is not open yet: let `run_gui_app()` launch it cleanly so it picks up
    // `explorer_action.json` immediately on startup.
    None
}

pub fn run_gui_app() -> ExitCode {
    let raw_args: Vec<OsString> = strip_explorer_cli_args(
        &std::env::args_os().skip(1).collect::<Vec<_>>(),
    );
    let portable_flag = raw_args.iter().any(|a| a.to_str() == Some("--portable"));
    service::init_portable_mode(portable_flag);
    let portable_mode = service::is_portable_mode();

    if let Some(code) = updater::run_apply_update_cli(&raw_args) {
        return code;
    }
    if let Some(code) = try_dispatch_embedded_viewer() {
        return code;
    }
    if !portable_mode {
        if let Some(code) = try_dispatch_service_modes(&raw_args) {
            return code;
        }
    }
    init_tracing();
    init_dpi_awareness();
    updater::cleanup_staged_updater_if_requested(&raw_args);

    let explicit_gui = raw_args.iter().any(|a| a.to_str() == Some("--gui"));
    let starts_minimized = raw_args
        .iter()
        .any(|a| a.to_str() == Some("--minimized"));
    let no_elevate = raw_args
        .iter()
        .any(|a| a.to_str() == Some("--no-elevate"))
        || portable_mode;

    let autostart_launch = raw_args
        .iter()
        .any(|a| a.to_str() == Some(service::AUTOSTART_ARG));

    let in_service_mode = !portable_mode
        && (service::is_system_host_running()
            || (service::shared_service_config_dir().is_some()
                && service::is_velox_service_installed()));

    if let Some(early_dir) = service::shared_service_config_dir()
        .filter(|_| in_service_mode)
        .or_else(|| host_identity_dir().ok())
    {
        let early_settings = crate::tray::load_effective_settings_for_startup(&early_dir);
        crate::i18n::set_ui_language(early_settings.ui_language);
    }

    // Windows logon autostart (`VeloxAutostart` task and/or visible `HKCU\...\Run\Velox` entry).
    if autostart_launch && !service::is_running_as_system() && !portable_mode {
        if let Some(code) = handle_logon_autostart(in_service_mode) {
            return code;
        }
    }

    // Always open Velox as Administrator by default:
    // 1. When VeloxService is installed, ask VeloxService via `Global\VeloxRequestUiLaunch` to
    //    spawn (or focus) the installed `Velox.exe` using the console Administrator's linked
    //    elevated token -> ZERO UAC prompt every time!
    // 2. When running non-service & non-portable, request elevation once via `runas` (unless `--no-elevate`).
    // 3. In Portable Edition (`--portable` or sibling `velox.portable`), skip elevation completely
    //    and run GUI + embedded companion host directly with zero UAC / zero installation!
    if !portable_mode
        && !is_current_process_elevated()
        && !service::is_running_as_system()
        && !no_elevate
    {
        if in_service_mode {
            if service::request_elevated_ui_launch() {
                tracing::info!(
                    "delegated elevated Velox UI launch/focus to VeloxService (zero UAC)"
                );
                return ExitCode::SUCCESS;
            }
        } else {
            let mut forward = Vec::with_capacity(raw_args.len() + 1);
            forward.extend(raw_args.iter().cloned());
            forward.push(OsString::from("--no-elevate"));
            if service::launch_current_exe_elevated_uac(&forward).is_ok() {
                return ExitCode::SUCCESS;
            }
        }
    }

    if !starts_minimized && activate_existing_dashboard() {
        return ExitCode::SUCCESS;
    }

    if in_service_mode {
        // Acquire `Global\VeloxUiActive` BEFORE waiting for `--system-host` so `VeloxService`
        // wakes from dormant standby and starts hosting strictly while this app is open.
        // Dropping `_ui_presence_guard` when Velox closes immediately shuts down `--system-host`.
        let _ui_presence_guard = service::acquire_ui_presence_guard();
        if !service::is_system_host_running() {
            for _ in 0..35 {
                std::thread::sleep(Duration::from_millis(100));
                if service::is_system_host_running() {
                    break;
                }
            }
        }
        return run_companion_dashboard(starts_minimized, explicit_gui);
    }

    let sanitized_gui_args = updater::strip_cleanup_staged_args(&raw_args);
    let mut opts = match parse_serve_args(
        sanitized_gui_args
            .into_iter()
            .filter(|a| a.to_str() != Some("--serve")),
    ) {
        Ok(o) => o,
        Err(err) => {
            tracing::error!(error = %err, "invalid arguments for Velox.exe");
            return ExitCode::FAILURE;
        }
    };
    let startup_settings = host_identity_dir()
        .ok()
        .map(|d| crate::tray::load_effective_settings_for_startup(&d))
        .unwrap_or_default();
    crate::i18n::set_ui_language(startup_settings.ui_language);
    opts.enable_tray = true;
    opts.show_dashboard_on_start =
        !starts_minimized && (explicit_gui || !startup_settings.start_minimized);

    match run_serve(opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(error = %err, "Velox desktop app error");
            ExitCode::FAILURE
        }
    }
}

/// Defense-in-depth self-loop check for direct QUIC `FriendRequest` packets:
/// rejects any request whose `from_cert_sha256` or `from_velox_id` matches the local host
/// (case-insensitive, non-empty).
fn is_self_incoming_friend_request(
    req_cert_sha256: &str,
    req_velox_id: &str,
    local_cert_sha256: &str,
    local_velox_id: &str,
) -> bool {
    let local_cert = local_cert_sha256.trim();
    let req_cert = req_cert_sha256.trim();
    if !local_cert.is_empty() && !req_cert.is_empty() && local_cert.eq_ignore_ascii_case(req_cert) {
        return true;
    }
    let local_vid = local_velox_id.trim();
    let req_vid = req_velox_id.trim();
    !local_vid.is_empty() && !req_vid.is_empty() && local_vid.eq_ignore_ascii_case(req_vid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packetizer_roundtrip_self_test_passes() {
        let fragments =
            verify_packetizer_roundtrip().expect("4096-byte out-of-order roundtrip succeeds");
        assert!(
            fragments > 1,
            "self-test must span multiple fragments to verify out-of-order reassembly"
        );
        assert_eq!(fragments, SELF_TEST_FRAME_LEN.div_ceil(MAX_DATAGRAM_PAYLOAD));
    }

    #[test]
    fn parse_args_handles_default_check_help_and_invalid() {
        let default_mode = parse_args(["velox-host"]).expect("default args");
        assert_eq!(default_mode, RunMode::Default);

        let check_mode = parse_args(["velox-host", "--check"]).expect("--check arg");
        assert_eq!(check_mode, RunMode::Check);

        let short_help = parse_args(["velox-host", "-h"]).expect("-h arg");
        assert_eq!(short_help, RunMode::Help);

        let long_help = parse_args(["velox-host", "--help"]).expect("--help arg");
        assert_eq!(long_help, RunMode::Help);

        let enc_mode = parse_args(["velox-host", "--encode-test"]).expect("--encode-test arg");
        assert_eq!(enc_mode, RunMode::EncodeTest);

        assert!(matches!(
            parse_args(["velox-host", "--unknown"]),
            Err(HostError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-host", "--check", "extra"]),
            Err(HostError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-host", "--help", "extra"]),
            Err(HostError::UnknownArgument(_))
        ));
        assert!(matches!(
            parse_args(["velox-host", "--encode-test", "extra"]),
            Err(HostError::UnknownArgument(_))
        ));
    }

    #[test]
    fn parse_args_handles_serve_options_and_validation() {
        let default_serve = parse_args(["velox-host", "--serve"]).expect("default serve");
        assert_eq!(default_serve, RunMode::Serve(ServeOptions::default()));

        let custom_serve = parse_args([
            "velox-host",
            "--serve",
            "--port",
            "50000",
            "--codec",
            "hevc",
            "--fps",
            "120",
            "--bitrate-kbps",
            "25000",
            "--no-pairing",
            "--no-tray",
            "--no-audio",
        ])
        .expect("custom serve");
        assert_eq!(
            custom_serve,
            RunMode::Serve(ServeOptions {
                port: 50_000,
                codec: CodecId::Hevc,
                fps: 120,
                fps_explicit: true,
                bitrate_kbps: 25_000,
                bitrate_explicit: true,
                require_pairing: false,
                enable_tray: false,
                enable_audio: false,
                show_dashboard_on_start: false,
                system_host_mode: false,
            })
        );

        assert!(matches!(
            parse_args(["velox-host", "--serve", "--port", "0"]),
            Err(HostError::InvalidOptionValue { flag: "--port", .. })
        ));
        assert_eq!(
            parse_args(["velox-host", "--serve", "--codec", "av1"]).expect("av1 codec arg"),
            RunMode::Serve(ServeOptions {
                codec: CodecId::Av1,
                ..ServeOptions::default()
            })
        );
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--codec", "vp9"]),
            Err(HostError::InvalidOptionValue {
                flag: "--codec",
                ..
            })
        ));
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--fps", "0"]),
            Err(HostError::InvalidOptionValue { flag: "--fps", .. })
        ));
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--bitrate-kbps", "50"]),
            Err(HostError::InvalidOptionValue {
                flag: "--bitrate-kbps",
                ..
            })
        ));
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--port"]),
            Err(HostError::InvalidOptionValue { flag: "--port", .. })
        ));
        assert_eq!(
            parse_args([
                "velox-host",
                "--serve",
                "--cleanup-staged",
                "C:\\Temp\\Velox-staged.exe",
            ])
            .expect("cleanup-staged serve arg"),
            RunMode::Serve(ServeOptions::default())
        );
        assert!(matches!(
            parse_args(["velox-host", "--serve", "--cleanup-staged"]),
            Err(HostError::InvalidOptionValue {
                flag: "--cleanup-staged",
                ..
            })
        ));

        let stripped_cli = updater::strip_cleanup_staged_args(&[
            OsString::from("--check"),
            OsString::from("--cleanup-staged"),
            OsString::from("C:\\Velox\\Velox-staged.exe"),
        ]);
        let mut argv = vec![OsString::from("velox-host")];
        argv.extend(stripped_cli);
        assert_eq!(parse_args(argv).expect("check after strip"), RunMode::Check);
    }

    #[cfg(windows)]
    #[test]
    fn parse_args_handles_invalid_utf16_without_panicking() {
        use std::os::windows::ffi::OsStringExt;

        let invalid_utf16 = OsString::from_wide(&[0xD800]);
        let err = parse_args([OsString::from("velox-host"), invalid_utf16])
            .expect_err("invalid UTF-16 arg should return UnknownArgument error");
        assert!(matches!(err, HostError::UnknownArgument(_)));

        let invalid_opt = OsString::from_wide(&[0xD800]);
        let err2 = parse_args([
            OsString::from("velox-host"),
            OsString::from("--serve"),
            OsString::from("--port"),
            invalid_opt,
        ])
        .expect_err("invalid UTF-16 option value should return InvalidOptionValue");
        assert!(matches!(
            err2,
            HostError::InvalidOptionValue { flag: "--port", .. }
        ));
    }

    #[test]
    fn select_writable_identity_dir_rejects_empty_and_unwritable_candidates() {
        assert!(matches!(
            select_writable_identity_dir(&[]),
            Err(HostError::Runtime(_))
        ));

        let impossible = PathBuf::from("nonexistent\0invalid");
        assert!(matches!(
            select_writable_identity_dir(&[impossible]),
            Err(HostError::Runtime(_))
        ));
    }

    #[test]
    fn normalize_and_persist_signaling_server_conf() {
        assert_eq!(
            normalize_signaling_server(Some("mia-vps.example")),
            Some("mia-vps.example:47985".to_owned())
        );
        assert_eq!(
            normalize_signaling_server(Some("  203.0.113.10:48000 \n# comment")),
            Some("203.0.113.10:48000".to_owned())
        );
        assert_eq!(
            normalize_signaling_server(Some("2001:db8::1")),
            Some("[2001:db8::1]:47985".to_owned())
        );
        assert_eq!(
            normalize_signaling_server(Some("[2001:db8::1]:47999")),
            Some("[2001:db8::1]:47999".to_owned())
        );

        for invalid in [
            "",
            "   ",
            "host:0",
            "host:99999",
            "host/path:47985",
            "user@host:47985",
            "bad host:47985",
            "0.0.0.0",
            "0.0.0.0:47985",
            "[::]:47985",
        ] {
            assert_eq!(
                normalize_signaling_server(Some(invalid)),
                None,
                "expected invalid signaling server '{invalid}' to be rejected"
            );
        }

        let tmp_dir = std::env::temp_dir().join(format!(
            "velox-sig-conf-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let saved = save_signaling_server(&tmp_dir, Some("sig.velox.test")).expect("save");
        assert_eq!(saved.as_deref(), Some("sig.velox.test:47985"));
        assert_eq!(
            load_signaling_server(&tmp_dir).as_deref(),
            Some("sig.velox.test:47985")
        );

        let cleared = save_signaling_server(&tmp_dir, Some("   ")).expect("clear");
        assert_eq!(cleared, None);
        assert_eq!(load_signaling_server(&tmp_dir), None);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn service_mode_dispatch_and_approval_prompt_sanitization() {
        assert_eq!(
            detect_service_dispatch(&[
                OsString::from("--service"),
                OsString::from("--port"),
                OsString::from("47984"),
            ]),
            Some(ServiceDispatch::WindowsService(vec![
                OsString::from("--port"),
                OsString::from("47984"),
            ]))
        );
        assert_eq!(
            detect_service_dispatch(&[
                OsString::from("--system-host"),
                OsString::from("--no-audio"),
            ]),
            Some(ServiceDispatch::SystemHost(vec![OsString::from(
                "--no-audio"
            )]))
        );
        assert_eq!(
            detect_service_dispatch(&[
                OsString::from("--install-service"),
                OsString::from("--no-relaunch"),
            ]),
            Some(ServiceDispatch::InstallService(vec![OsString::from(
                "--no-relaunch"
            )]))
        );
        assert_eq!(
            detect_service_dispatch(&[
                OsString::from("--uninstall-service"),
                OsString::from("--silent"),
                OsString::from("--purge-config"),
            ]),
            Some(ServiceDispatch::UninstallService(vec![
                OsString::from("--silent"),
                OsString::from("--purge-config"),
            ]))
        );
        assert_eq!(
            detect_service_dispatch(&[OsString::from("--serve")]),
            None
        );

        let body = build_approval_prompt_body("Marco\r\nEvil", "\x07Laptop-Win");
        assert!(body.contains("MarcoEvil (Laptop-Win)"));
        assert!(body.contains("Sì = Accetta (Controllo completo)"));
        assert!(body.contains("No = Accetta (Solo vista)"));
        assert!(body.contains("Annulla = Rifiuta"));

        let req = IncomingFriendRequest {
            remote_addr: SocketAddr::from((Ipv4Addr::new(100, 64, 0, 10), 51234)),
            from_tag: "AliceLaptop#73910\r\n\u{202E}EVIL\u{2066}\u{2028}".to_owned(),
            from_velox_id: "VLX-7391-ABCD".to_owned(),
            from_name: "Portatile-Lavoro\r\n\u{202E}SPOOF\u{2066}\u{2028}".to_owned(),
            from_os: "windows\x07\u{200F}\u{061C}".to_owned(),
            from_port: 47984,
            from_lan_ip: Some("192.168.1.40".to_owned()),
            from_tailscale_ip: Some("100.64.0.10".to_owned()),
            from_cert_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_owned(),
            proposed_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
            security_code: "A3F9-8B2C".to_owned(),
            is_relayed: false,
        };
        let req_body = build_friend_request_prompt_body(&req, false);
        assert!(req_body.contains("\"Portatile-LavoroSPOOF\" vuole collegarsi a questo PC."));
        assert!(!req_body.contains('\u{202E}'));
        assert!(!req_body.contains('\u{2066}'));
        assert!(!req_body.contains('\u{2028}'));
        assert!(!req_body.contains('\u{200F}'));
        assert!(!req_body.contains('\u{061C}'));
        assert!(!req_body.contains("Dispositivo già salvato"));
        assert!(req_body.contains("Codice di sicurezza: A3F9-8B2C"));
        assert!(req_body.contains("Sì = Consenti sempre e salva tra \"I miei dispositivi\""));
        assert!(req_body.contains("No = Chiedi conferma ogni volta"));
        assert!(req_body.contains("Annulla = Rifiuta"));

        let known_body = build_friend_request_prompt_body(&req, true);
        assert!(known_body.contains("(Dispositivo già salvato — aggiornerà il permesso)"));

        // Verify deterministic signaling auth token stability across restarts & sensitivity to key.
        let tmp_tok_dir = std::env::temp_dir().join(format!(
            "velox-sig-tok-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_tok_dir);
        std::fs::create_dir_all(&tmp_tok_dir).expect("mkdir");
        std::fs::write(tmp_tok_dir.join("host_key.der"), b"dummy-private-key-der-v1")
            .expect("write key");
        let t1 = derive_persistent_signaling_auth_token(&tmp_tok_dir).expect("token 1");
        let t2 = derive_persistent_signaling_auth_token(&tmp_tok_dir).expect("token 2");
        assert_eq!(t1, t2);
        assert!(t1.iter().any(|&b| b != 0));
        std::fs::write(tmp_tok_dir.join("host_key.der"), b"different-private-key-der-v2")
            .expect("write key 2");
        let t3 = derive_persistent_signaling_auth_token(&tmp_tok_dir).expect("token 3");
        assert_ne!(t1, t3);
        let _ = std::fs::remove_dir_all(&tmp_tok_dir);

        let def_user = default_windows_username();
        assert!(velox_core::friends::validate_username(&def_user).is_ok());
    }

    #[test]
    fn power_action_audit_log_sanitizes_fields_and_appends_cleanly() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "velox-power-audit-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp_dir).expect("mkdir");

        let addr: SocketAddr = "192.168.1.44:51234".parse().expect("addr");
        append_power_action_audit_log(
            &tmp_dir,
            Some(addr),
            false,
            "Pixel\"Evil\r\nFAKE",
            RemotePowerAction::Lock,
            "requested",
        );
        append_power_action_audit_log(
            &tmp_dir,
            None,
            false,
            "Phone",
            RemotePowerAction::Sleep,
            "suspended_sleep",
        );
        let loopback_bridge: SocketAddr = "127.0.0.1:54321".parse().expect("loopback");
        append_power_action_audit_log(
            &tmp_dir,
            Some(loopback_bridge),
            true,
            "RelayedPhone",
            RemotePowerAction::Lock,
            "requested",
        );

        let content = std::fs::read_to_string(tmp_dir.join(SECURITY_AUDIT_LOG_FILENAME))
            .expect("read security_audit.log");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3, "CRLF injection must never split audit lines");
        assert!(lines[0].contains("POWER_ACTION remote=192.168.1.44:51234"));
        assert!(lines[0].contains("client=\"PixelEvilFAKE\""));
        assert!(lines[0].contains("method=lock detail=\"requested\""));
        assert!(lines[1].contains("POWER_ACTION remote=unknown"));
        assert!(lines[1].contains("method=sleep detail=\"suspended_sleep\""));
        assert!(lines[2].contains("POWER_ACTION remote=Relay E2E (WAN)"));
        assert!(!lines[2].contains("127.0.0.1"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn media_action_rate_limiter_vk_mapping_and_open_url_audit_guards_work() {
        assert_eq!(media_action_virtual_key(RemoteMediaAction::PlayPause), 0xB3);
        assert_eq!(media_action_virtual_key(RemoteMediaAction::NextTrack), 0xB0);
        assert_eq!(media_action_virtual_key(RemoteMediaAction::PrevTrack), 0xB1);
        assert_eq!(media_action_virtual_key(RemoteMediaAction::Stop), 0xB2);
        assert_eq!(media_action_virtual_key(RemoteMediaAction::VolumeUp), 0xAF);
        assert_eq!(media_action_virtual_key(RemoteMediaAction::VolumeDown), 0xAE);

        let mut limiter = MediaActionRateLimiter::new();
        let t0 = Instant::now();
        for i in 0..MEDIA_ACTION_MAX_PER_SEC {
            assert!(
                limiter.allow(t0 + Duration::from_millis((i as u64) * 50)),
                "action #{i} within 12/sec budget must be allowed"
            );
        }
        assert!(
            !limiter.allow(t0 + Duration::from_millis(700)),
            "13th action within 1s must be rate-limited"
        );
        assert!(
            limiter.allow(t0 + Duration::from_millis(1005)),
            "action after 1s window slides must succeed"
        );

        // Dangerous schemes are always rejected before touching ShellExecuteW/CreateProcessAsUserW.
        assert!(execute_remote_open_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(execute_remote_open_url("javascript:alert(1)").is_err());
        assert!(execute_remote_open_url("https://example.com/\"&calc").is_err());

        // Absolute rundll32 + url.dll command line formatting prevents CWD/PATH DLL hijacking.
        let (exe, cmd) =
            format_rundll_open_url_cmdline(r"C:\Windows\System32", "https://example.com/ok");
        assert_eq!(exe, r"C:\Windows\System32\rundll32.exe");
        assert_eq!(
            cmd,
            r#""C:\Windows\System32\rundll32.exe" C:\Windows\System32\url.dll,FileProtocolHandler https://example.com/ok"#
        );
        let (exe_sp, cmd_sp) =
            format_rundll_open_url_cmdline(r"C:\Win Dir\System32\", "https://example.com/ok");
        assert_eq!(exe_sp, r"C:\Win Dir\System32\rundll32.exe");
        assert_eq!(
            cmd_sp,
            r#""C:\Win Dir\System32\rundll32.exe" "C:\Win Dir\System32\url.dll",FileProtocolHandler https://example.com/ok"#
        );

        // Audit log for OpenUrl sanitizes CRLF and quotes cleanly.
        let tmp_dir = std::env::temp_dir().join(format!(
            "velox-openurl-audit-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp_dir).expect("mkdir");
        let addr: SocketAddr = "100.70.1.2:41234".parse().expect("addr");
        append_open_url_audit_log(
            &tmp_dir,
            Some(addr),
            false,
            "Pixel\r\nBad",
            "https://example.com/ok",
            "opened_via_console_user",
        );
        let content = std::fs::read_to_string(tmp_dir.join(SECURITY_AUDIT_LOG_FILENAME))
            .expect("read security_audit.log");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("OPEN_URL remote=100.70.1.2:41234"));
        assert!(lines[0].contains("client=\"PixelBad\""));
        assert!(lines[0].contains("url=\"https://example.com/ok\""));
        assert!(lines[0].contains("detail=\"opened_via_console_user\""));
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn multi_client_full_control_and_relayed_trust_boundary_are_enforced() {
        let loopback_bridge: SocketAddr = "127.0.0.1:59123".parse().expect("loopback");
        let lan_peer: SocketAddr = "192.168.1.50:49000".parse().expect("lan");

        // Relayed peer arriving over loopback UDP bridge MUST be classified as WAN ("Relay E2E (WAN)"),
        // NEVER "Questo PC (Localhost)".
        let (relayed_ip, relayed_loc, relayed_local) = classify_peer_origin(loopback_bridge, true);
        assert_eq!(relayed_ip, "Relay E2E");
        assert_eq!(relayed_loc, "Relay E2E (WAN)");
        assert!(!relayed_local);

        let (direct_lo_ip, direct_lo_loc, direct_lo_local) =
            classify_peer_origin(loopback_bridge, false);
        assert_eq!(direct_lo_ip, "127.0.0.1");
        assert_eq!(direct_lo_loc, "Questo PC (Localhost)");
        assert!(direct_lo_local);

        let view_only_relayed = ConnectedClientInfo {
            client_id: 1,
            client_name: "Spectator".to_owned(),
            peer_addr: loopback_bridge,
            platform: PlatformKind::Android,
            access_level: AccessLevel::ViewOnly,
            is_relayed: true,
        };
        let full_control_lan = ConnectedClientInfo {
            client_id: 2,
            client_name: "AdminPC".to_owned(),
            peer_addr: lan_peer,
            platform: PlatformKind::Windows,
            access_level: AccessLevel::FullControl,
            is_relayed: false,
        };

        assert!(!has_full_control_client(&[]));
        assert!(!has_full_control_client(std::slice::from_ref(
            &view_only_relayed
        )));
        assert!(has_full_control_client(&[
            view_only_relayed.clone(),
            full_control_lan.clone()
        ]));

        let badge = build_multi_client_badge_info(std::slice::from_ref(&view_only_relayed), None)
            .expect("badge");
        assert_eq!(badge.client_ip, "Relay E2E");
        assert_eq!(badge.location, "Relay E2E (WAN)");
        assert!(badge.view_only);

        // Security audit log for relayed event must NEVER log 127.0.0.1.
        let tmp_dir = std::env::temp_dir().join(format!(
            "velox-relay-audit-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp_dir).expect("mkdir");
        append_security_audit_log(
            &tmp_dir,
            &SecurityAuditEvent {
                kind: SecurityAuditKind::AuthAllowed,
                remote_addr: loopback_bridge,
                client_name: "RemoteGuest".to_owned(),
                method: "friend_or_approval".to_owned(),
                detail: "view_only".to_owned(),
            },
            true,
        );
        let audit_text = std::fs::read_to_string(tmp_dir.join(SECURITY_AUDIT_LOG_FILENAME))
            .expect("read security_audit.log");
        assert!(audit_text.contains("remote=Relay E2E (WAN)"));
        assert!(!audit_text.contains("127.0.0.1"));
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn lan_adapter_filter_excludes_vpn_and_virtual_nics_and_allows_physical() {
        assert!(is_excluded_vpn_adapter("Tailscale", "Tailscale Tunnel"));
        assert!(is_excluded_vpn_adapter("wg0", "WireGuard Tunnel"));
        assert!(!is_excluded_vpn_adapter(
            "Ethernet",
            "Microsoft Hyper-V Network Adapter"
        ));
        assert!(is_excluded_virtual_or_vpn_adapter(
            "Ethernet",
            "Microsoft Hyper-V Network Adapter"
        ));
        assert!(is_excluded_virtual_or_vpn_adapter("Tailscale", "Tailscale Tunnel"));
        assert!(is_excluded_virtual_or_vpn_adapter("wg0", "WireGuard Tunnel"));
        assert!(is_excluded_virtual_or_vpn_adapter("vEthernet (WSL)", "Hyper-V Virtual Ethernet Adapter"));
        assert!(is_excluded_virtual_or_vpn_adapter("VMware Network Adapter VMnet8", ""));
        assert!(is_excluded_virtual_or_vpn_adapter("Ethernet 2", "VirtualBox Host-Only Ethernet Adapter"));
        assert!(is_excluded_virtual_or_vpn_adapter("ZeroTier One", "ZeroTier Virtual Port"));
        assert!(is_excluded_virtual_or_vpn_adapter("NordLynx", "Wintun Userspace Tunnel"));
        assert!(is_excluded_virtual_or_vpn_adapter("OpenVPN", "TAP-Windows Adapter V9"));
        assert!(is_excluded_virtual_or_vpn_adapter("Radmin VPN", "LogMeIn Hamachi"));

        assert!(!is_excluded_virtual_or_vpn_adapter(
            "Ethernet",
            "Realtek PCIe 2.5GbE Family Controller"
        ));
        assert!(!is_excluded_virtual_or_vpn_adapter(
            "Wi-Fi",
            "Intel(R) Wi-Fi 6E AX211 160MHz"
        ));

        let ifaces = discover_local_lan_ifaces();
        assert!(ifaces.len() <= 8);
        for &(ip, prefix) in &ifaces {
            assert!(ip.is_private() && !ip.is_loopback() && !ip.is_link_local());
            assert!(!is_tailscale_cgnat(ip));
            assert!((1..=30).contains(&prefix));
        }

        // On Windows hosts with an active non-CGNAT private outbound LAN route, verify
        // `GetAdaptersAddresses` actually returns at least one interface (not an empty fallback).
        #[cfg(windows)]
        {
            if let Some(out_v4) = probe_outbound_ipv4("192.0.2.1:80")
                .or_else(|| probe_outbound_ipv4("8.8.8.8:80"))
            {
                if out_v4.is_private() && !is_tailscale_cgnat(out_v4) {
                    assert!(
                        !ifaces.is_empty(),
                        "GetAdaptersAddresses returned empty despite active LAN route {out_v4}"
                    );
                }
            }
        }
    }

    #[test]
    fn diagnostic_log_sink_appends_and_rotates_at_256kib() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "velox-diag-log-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let mut sink =
            DiagnosticLogSink::open_in_dir(tmp_dir.clone(), true, false).expect("open diag log");

        let chunk = vec![b'A'; 100 * 1024];
        sink.append_bytes(&chunk);
        sink.append_bytes(&chunk);
        assert!(tmp_dir.join(DIAGNOSTIC_LOG_FILENAME).is_file());
        assert!(!tmp_dir.join(DIAGNOSTIC_LOG_BACKUP).exists());

        // Third 100 KiB write crosses 256 KiB cap -> rotates existing 200 KiB to velox.log.1
        // and starts a fresh velox.log containing the new entry.
        sink.append_bytes(b"ROTATED_LINE\n");
        let filler = vec![b'B'; 70 * 1024];
        sink.append_bytes(&filler);

        let cur_meta =
            std::fs::metadata(tmp_dir.join(DIAGNOSTIC_LOG_FILENAME)).expect("cur velox.log");
        let bak_meta =
            std::fs::metadata(tmp_dir.join(DIAGNOSTIC_LOG_BACKUP)).expect("backup velox.log.1");
        assert!(cur_meta.len() < DIAGNOSTIC_LOG_MAX_BYTES);
        assert!(bak_meta.len() >= 200 * 1024);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn sanitize_aether_root_name_strips_separators_bidi_and_dot_traversal() {
        assert_eq!(sanitize_aether_root_name(".."), "files");
        assert_eq!(sanitize_aether_root_name("."), "files");
        assert_eq!(sanitize_aether_root_name("   \u{202E}  "), "files");
        assert_eq!(
            sanitize_aether_root_name(r"C:\Users\Alice\report.pdf"),
            "CUsersAlicereport.pdf"
        );
        let long = "📁".repeat(100);
        let clean = sanitize_aether_root_name(&long);
        assert!(clean.len() <= MAX_AETHER_ROOT_NAME_BYTES);
        assert!(!clean.is_empty());
    }

    #[test]
    fn host_clipboard_history_ipc_sync_and_clear_roundtrip() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "velox-host-clip-hist-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
        let hist = Arc::new(Mutex::new(ClipboardHistory::new()));

        record_host_clipboard_history_entry(&hist, &tmp_dir, "local clip", false, Some("Work-PC"));
        record_host_clipboard_history_entry(
            &hist,
            &tmp_dir,
            "remote clip",
            true,
            Some("Pixel 9"),
        );

        let loaded = service::read_clipboard_history_ipc(&tmp_dir);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].text, "remote clip");
        assert!(loaded[0].from_remote);
        assert_eq!(loaded[0].source_device.as_deref(), Some("Pixel 9"));
        assert_eq!(loaded[1].text, "local clip");
        assert!(!loaded[1].from_remote);
        assert_eq!(loaded[1].source_device.as_deref(), Some("Work-PC"));

        clear_host_clipboard_history(&hist, &tmp_dir);
        assert!(service::read_clipboard_history_ipc(&tmp_dir).is_empty());
        assert!(hist.lock().expect("lock hist").is_empty());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn active_client_telemetry_hysteresis_and_network_fallback() {
        let primary = ConnectedClientInfo {
            client_id: 7,
            client_name: "Pixel-9".to_owned(),
            peer_addr: SocketAddr::from(([100, 64, 1, 20], 54321)),
            platform: PlatformKind::Android,
            access_level: AccessLevel::FullControl,
            is_relayed: false,
        };

        // 1. Unknown network_kind + None rtt_ms fall back to classify_peer_network_kind ("TS") + server RTT.
        let reported = AetherDeviceTelemetry {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            battery_pct: Some(62),
            charging: true,
            rtt_ms: None,
            network_kind: velox_core::AetherNetworkKind::Unknown,
            cpu_pct: None,
            gpu_pct: None,
            wol_capable: false,
        };
        let s1 = compute_active_client_telemetry(&primary, Some(reported), Some(14), false);
        assert_eq!(s1.rtt_ms, Some(14));
        assert_eq!(s1.battery_pct, Some(62));
        assert!(s1.charging);
        assert_eq!(s1.network_kind.as_deref(), Some("TS"));

        // 2. +/-1ms jitter must NOT trigger live_status dirty writes; >= 2ms delta MUST.
        let s_jitter = ActiveClientTelemetryState {
            rtt_ms: Some(15),
            ..s1.clone()
        };
        assert!(!active_client_telemetry_changed(&s1, &s_jitter));

        let s_delta = ActiveClientTelemetryState {
            rtt_ms: Some(16),
            ..s1.clone()
        };
        assert!(active_client_telemetry_changed(&s1, &s_delta));

        // 3. Explicit Cellular label overrides peer IP classification; live server RTT preferred on 3s tick.
        let reported_5g = AetherDeviceTelemetry {
            rtt_ms: Some(50),
            network_kind: velox_core::AetherNetworkKind::Cellular,
            ..reported
        };
        let s_from_event =
            compute_active_client_telemetry(&primary, Some(reported_5g), Some(28), false);
        assert_eq!(s_from_event.rtt_ms, Some(50));
        assert_eq!(s_from_event.network_kind.as_deref(), Some("5G"));

        let s_from_tick =
            compute_active_client_telemetry(&primary, Some(reported_5g), Some(28), true);
        assert_eq!(s_from_tick.rtt_ms, Some(28));
        assert_eq!(s_from_tick.network_kind.as_deref(), Some("5G"));
        assert!(active_client_telemetry_changed(&s1, &s_from_tick));
    }

    #[test]
    fn select_matching_client_ids_kicks_only_targeted_client_in_multiclient() {
        let laptop = ConnectedClientInfo {
            client_id: 1,
            client_name: "Work-Laptop".to_owned(),
            peer_addr: SocketAddr::from(([192, 168, 1, 20], 50001)),
            platform: PlatformKind::Windows,
            access_level: AccessLevel::FullControl,
            is_relayed: false,
        };
        let phone = ConnectedClientInfo {
            client_id: 2,
            client_name: "Pixel 9 Pro".to_owned(),
            peer_addr: SocketAddr::from(([192, 168, 1, 21], 50002)),
            platform: PlatformKind::Android,
            access_level: AccessLevel::FullControl,
            is_relayed: false,
        };
        let clients = vec![laptop, phone];

        // 1. Kicking Phone by explicit client_id + name kicks ONLY client_id=2 (Laptop untouched).
        let phone_req = service::IpcKickClientRequest {
            target_client_id: Some(2),
            target_client_name: Some("Pixel 9 Pro".to_owned()),
        };
        assert_eq!(select_matching_client_ids(&clients, &phone_req), vec![2]);

        // 2. Kicking Laptop by case-insensitive name kicks ONLY client_id=1 (Phone untouched).
        let laptop_req = service::IpcKickClientRequest {
            target_client_id: None,
            target_client_name: Some("  work-laptop ".to_owned()),
        };
        assert_eq!(select_matching_client_ids(&clients, &laptop_req), vec![1]);

        // 3. Stale client_id falls back cleanly to exact case-insensitive name match.
        let stale_id_req = service::IpcKickClientRequest {
            target_client_id: Some(99),
            target_client_name: Some("pixel 9 pro".to_owned()),
        };
        assert_eq!(select_matching_client_ids(&clients, &stale_id_req), vec![2]);

        // 4. Unknown / already-disconnected device kicks 0 clients (never falls back to kick-all!).
        let unknown_req = service::IpcKickClientRequest {
            target_client_id: Some(99),
            target_client_name: Some("Old-Tablet".to_owned()),
        };
        assert!(select_matching_client_ids(&clients, &unknown_req).is_empty());

        // 5. Substring name must NOT match another peer.
        let partial_req = service::IpcKickClientRequest {
            target_client_id: None,
            target_client_name: Some("Laptop".to_owned()),
        };
        assert!(select_matching_client_ids(&clients, &partial_req).is_empty());
    }

    #[test]
    fn compute_kvm_warp_cursor_coords_maps_opposite_edges_and_clamps_displays() {
        assert_eq!(
            compute_kvm_warp_cursor_coords(&[], 0, Some(AetherKvmEdge::Right), 32_768),
            None
        );

        let rects = [
            DisplayRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            DisplayRect {
                left: 1920,
                top: 400,
                right: 3840,
                bottom: 1480,
            },
        ];

        // Exited Right -> enters host Left edge with inset at vertical norm_pos.
        let (rx, ry) =
            compute_kvm_warp_cursor_coords(&rects, 0, Some(AetherKvmEdge::Right), 32_768)
                .expect("right->left");
        assert_eq!(rx, kvm::LOCAL_REENTRY_INSET_PX);
        assert!((ry - 540).abs() <= 1);

        // Exited Left -> enters host Right edge at top corner (norm_pos = 0).
        let (lx, ly) =
            compute_kvm_warp_cursor_coords(&rects, 0, Some(AetherKvmEdge::Left), 0)
                .expect("left->right");
        assert_eq!(lx, 1919 - kvm::LOCAL_REENTRY_INSET_PX);
        assert_eq!(ly, 0);

        // Exited Top -> enters host Bottom edge at rightmost corner (norm_pos = 65535).
        let (tx, ty) =
            compute_kvm_warp_cursor_coords(&rects, 0, Some(AetherKvmEdge::Top), 65_535)
                .expect("top->bottom");
        assert_eq!(tx, 1919);
        assert_eq!(ty, 1079 - kvm::LOCAL_REENTRY_INSET_PX);

        // Exited Bottom -> enters host Top edge centered.
        let (bx, by) =
            compute_kvm_warp_cursor_coords(&rects, 0, Some(AetherKvmEdge::Bottom), 32_768)
                .expect("bottom->top");
        assert!((bx - 960).abs() <= 1);
        assert_eq!(by, kvm::LOCAL_REENTRY_INSET_PX);

        // Target second offset display (display_index = 1) + out-of-range clamp (display_index = 9).
        let (m1x, m1y) =
            compute_kvm_warp_cursor_coords(&rects, 1, Some(AetherKvmEdge::Right), 32_768)
                .expect("mon1 right->left");
        assert_eq!(m1x, 1920 + kvm::LOCAL_REENTRY_INSET_PX);
        assert!((m1y - 940).abs() <= 1);

        let (clamped_x, clamped_y) =
            compute_kvm_warp_cursor_coords(&rects, 9, None, 0).expect("clamped center");
        assert_eq!((clamped_x, clamped_y), (1920 + 960, 400 + 540));
    }

    #[test]
    fn build_rezume_open_url_handles_timestamps_fragments_and_rejects_unsafe_urls() {
        let mk = |kind: AetherRezumeKind, payload: &str, position_secs: Option<u32>| {
            AetherRezumeHandoff {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                handoff_id: "rez-test".to_owned(),
                kind,
                title: "Test".to_owned(),
                payload: payload.to_owned(),
                position_secs,
                source_device: "Pixel-9".to_owned(),
            }
        };

        // Plain valid HTTPS URL.
        assert_eq!(
            build_rezume_open_url(&mk(AetherRezumeKind::Url, "https://example.com/article", None))
                .as_deref(),
            Some("https://example.com/article")
        );

        // MediaTimestamp appends `?t=` when no query string exists.
        assert_eq!(
            build_rezume_open_url(&mk(
                AetherRezumeKind::MediaTimestamp,
                "https://youtu.be/dQw4w9WgXcQ",
                Some(95)
            ))
            .as_deref(),
            Some("https://youtu.be/dQw4w9WgXcQ?t=95")
        );

        // MediaTimestamp appends `&t=` when query string already exists.
        assert_eq!(
            build_rezume_open_url(&mk(
                AetherRezumeKind::MediaTimestamp,
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                Some(125)
            ))
            .as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=125")
        );

        // MediaTimestamp inserts before `#fragment` cleanly.
        assert_eq!(
            build_rezume_open_url(&mk(
                AetherRezumeKind::MediaTimestamp,
                "https://example.com/watch?v=1#comments",
                Some(42)
            ))
            .as_deref(),
            Some("https://example.com/watch?v=1&t=42#comments")
        );

        // Existing `t=` query param is not duplicated.
        assert_eq!(
            build_rezume_open_url(&mk(
                AetherRezumeKind::MediaTimestamp,
                "https://youtu.be/abc?t=30",
                Some(99)
            ))
            .as_deref(),
            Some("https://youtu.be/abc?t=30")
        );

        // Rejects dangerous schemes, Unicode best-fit tricks, shell metacharacters, and non-URL kinds.
        assert_eq!(
            build_rezume_open_url(&mk(AetherRezumeKind::Url, "javascript:alert(1)", None)),
            None
        );
        assert_eq!(
            build_rezume_open_url(&mk(
                AetherRezumeKind::Url,
                "file:///C:/Windows/System32/cmd.exe",
                None
            )),
            None
        );
        assert_eq!(
            build_rezume_open_url(&mk(
                AetherRezumeKind::Url,
                "https://example.com/\u{FF02}calc",
                None
            )),
            None
        );
        assert_eq!(
            build_rezume_open_url(&mk(
                AetherRezumeKind::MediaTimestamp,
                "spotify:track:12345",
                Some(40)
            )),
            None
        );
        assert_eq!(
            build_rezume_open_url(&mk(
                AetherRezumeKind::TextNote,
                "https://example.com/note",
                None
            )),
            None
        );
        assert_eq!(
            build_rezume_open_url(&mk(
                AetherRezumeKind::FilePath,
                "Documents/report.pdf",
                None
            )),
            None
        );
    }

    #[test]
    fn bridged_notifications_upsert_sanitize_dismiss_and_rezume_inbox_cap() {
        let mut inbox: Vec<service::IpcBridgedNotification> = Vec::new();

        // 1. Posted notification sanitizes control & Bidi chars and inserts cleanly.
        let n1 = AetherNotificationBridge {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            notification_id: "0|com.whatsapp|1".to_owned(),
            action: AetherNotificationAction::Posted,
            app_name: "WhatsApp\u{202E}\x07".to_owned(),
            package_name: "com.whatsapp \u{200E}".to_owned(),
            title: "Marco\u{202E}\r\n".to_owned(),
            body: "Ciao!\nArrivo\u{202E} subito\x00".to_owned(),
            timestamp_ms: 1_700_000_001_000,
            reply_text: None,
        };
        assert!(apply_bridged_notification_event(
            &mut inbox,
            &n1,
            "Pixel\u{202E} 9",
            999
        ));
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].app_name, "WhatsApp");
        assert_eq!(inbox[0].package_name, "com.whatsapp");
        assert_eq!(inbox[0].title, "Marco");
        assert_eq!(inbox[0].body, "Ciao!\nArrivo subito");
        assert_eq!(inbox[0].source_device, "Pixel 9");

        // 2. Updated notification with same ID upserts in place (no duplicate).
        let n1_upd = AetherNotificationBridge {
            action: AetherNotificationAction::Updated,
            body: "Messaggio aggiornato".to_owned(),
            timestamp_ms: 1_700_000_002_000,
            ..n1.clone()
        };
        assert!(apply_bridged_notification_event(
            &mut inbox,
            &n1_upd,
            "Pixel 9",
            999
        ));
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].body, "Messaggio aggiornato");

        // 3. Cap at 25 newest-first.
        for i in 2..=30u64 {
            let n = AetherNotificationBridge {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                notification_id: format!("n-{i}"),
                action: AetherNotificationAction::Posted,
                app_name: "Mail".to_owned(),
                package_name: "com.mail".to_owned(),
                title: format!("Msg {i}"),
                body: format!("Body {i}"),
                timestamp_ms: 1_700_000_000_000 + i * 1000,
                reply_text: None,
            };
            assert!(apply_bridged_notification_event(&mut inbox, &n, "Pixel 9", 0));
        }
        assert_eq!(inbox.len(), MAX_BRIDGED_NOTIFICATIONS);
        assert_eq!(inbox[0].notification_id, "n-30");
        assert_eq!(inbox[24].notification_id, "n-6");

        // 4. Dismiss removes matching ID; dismissing missing ID returns false; inbound QuickReply ignored.
        let dismiss = AetherNotificationBridge {
            action: AetherNotificationAction::Dismissed,
            notification_id: "n-30".to_owned(),
            ..n1.clone()
        };
        assert!(apply_bridged_notification_event(
            &mut inbox,
            &dismiss,
            "Pixel 9",
            0
        ));
        assert_eq!(inbox.len(), MAX_BRIDGED_NOTIFICATIONS - 1);
        assert_eq!(inbox[0].notification_id, "n-29");
        assert!(!apply_bridged_notification_event(
            &mut inbox,
            &dismiss,
            "Pixel 9",
            0
        ));

        let quick_reply = AetherNotificationBridge {
            action: AetherNotificationAction::QuickReply,
            notification_id: "n-29".to_owned(),
            reply_text: Some("ok".to_owned()),
            ..n1
        };
        assert!(!apply_bridged_notification_event(
            &mut inbox,
            &quick_reply,
            "Pixel 9",
            0
        ));

        // 5. ReZume inbox deduplicates by handoff_id and caps at 10 newest-first.
        let mut rez_inbox = Vec::new();
        for i in 0..15u32 {
            upsert_rezume_inbox_item(
                &mut rez_inbox,
                service::IpcRezumeItem {
                    handoff_id: format!("h-{i}"),
                    kind: AetherRezumeKind::Url,
                    title: format!("Title {i}"),
                    payload: format!("https://example.com/{i}"),
                    position_secs: None,
                    source_device: "Pixel 9".to_owned(),
                },
            );
        }
        assert_eq!(rez_inbox.len(), MAX_REZUME_INBOX_ITEMS);
        assert_eq!(rez_inbox[0].handoff_id, "h-14");
        upsert_rezume_inbox_item(
            &mut rez_inbox,
            service::IpcRezumeItem {
                handoff_id: "h-10".to_owned(),
                kind: AetherRezumeKind::Url,
                title: "Updated 10".to_owned(),
                payload: "https://example.com/10".to_owned(),
                position_secs: None,
                source_device: "Pixel 9".to_owned(),
            },
        );
        assert_eq!(rez_inbox.len(), MAX_REZUME_INBOX_ITEMS);
        assert_eq!(rez_inbox[0].handoff_id, "h-10");
        assert_eq!(rez_inbox[0].title, "Updated 10");
    }

    #[test]
    fn photo_eof_integrity_accepts_exif_redacted_size_and_requires_sha256() {
        let valid_sha = "a".repeat(64);
        let valid_sha_upper = "A".repeat(64);
        let wrong_sha = "b".repeat(64);

        // Exact size + matching SHA-256 passes.
        assert!(validate_photo_eof_integrity(1000, 1000, &valid_sha, Some(&valid_sha)).is_ok());
        // Android 10-15 EXIF GPS redaction: streamed length < MediaStore.SIZE with matching SHA-256 passes.
        assert!(validate_photo_eof_integrity(1000, 940, &valid_sha, Some(&valid_sha_upper)).is_ok());
        // Missing SHA-256 MUST fail when total_size > 0.
        assert!(validate_photo_eof_integrity(1000, 1000, &valid_sha, None).is_err());
        // Wrong or truncated SHA-256 MUST fail.
        assert!(validate_photo_eof_integrity(1000, 1000, &valid_sha, Some(&wrong_sha)).is_err());
        assert!(validate_photo_eof_integrity(1000, 1000, &valid_sha, Some("abcd")).is_err());
        // Zero received bytes or oversized stream MUST fail.
        assert!(validate_photo_eof_integrity(1000, 0, &valid_sha, Some(&valid_sha)).is_err());
        assert!(validate_photo_eof_integrity(1000, 1001, &valid_sha, Some(&valid_sha)).is_err());
        assert!(validate_photo_eof_integrity(0, 0, &valid_sha, Some(&valid_sha)).is_err());

        // Invalid names are rejected before any filesystem I/O.
        assert!(open_user_downloads_temp_file_safe(Some("Photos"), "..").is_err());
        assert!(open_user_downloads_temp_file_safe(Some("Photos"), "a\\b.tmp").is_err());
        assert!(
            commit_user_downloads_temp_file_safe(
                Some("Photos"),
                Path::new("nonexistent.part"),
                "../evil.jpg",
            )
            .is_err()
        );
    }

    #[test]
    fn incoming_friend_request_rejects_self_cert_or_velox_id() {
        let self_cert = "a1b2c3d4".repeat(8);
        let self_cert_upper = self_cert.to_ascii_uppercase();
        let other_cert = "f0e1d2c3".repeat(8);

        assert!(is_self_incoming_friend_request(
            &self_cert_upper,
            "VLX-OTHE-9999",
            &self_cert,
            "VLX-SELF-0001",
        ));
        assert!(is_self_incoming_friend_request(
            &other_cert,
            "vlx-self-0001",
            &self_cert,
            "VLX-SELF-0001",
        ));
        assert!(!is_self_incoming_friend_request(
            &other_cert,
            "VLX-REMO-2222",
            &self_cert,
            "VLX-SELF-0001",
        ));
        // Empty fields must not trigger false-positive self matches.
        assert!(!is_self_incoming_friend_request("", "", "", ""));
    }
}
