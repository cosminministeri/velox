use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use velox_core::abr::QualityProfile;
use velox_core::audio::{clipboard_hash, OpusAudioDecoder, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
use velox_core::file_sync::{
    generate_transfer_id, handle_incoming_file_sync_stream, is_excluded_project_dir,
    request_list_dir, request_pull_stream, sanitize_rel_path, scan_paths_for_transfer,
    send_push_stream, validate_single_name, FileTransferCancelToken, FileTransferDirection,
    FileTransferProgress, IncomingFileSyncConfig, ScannedBundle, ScannedFile, MAX_TRANSFER_FILES,
    MAX_TRANSFER_TOTAL_BYTES,
};
use velox_core::friends::{
    decode_friend_code, derive_velox_id as core_derive_velox_id, encode_friend_code,
    generate_friend_secret, FriendAccess, FriendEntry,
};
use velox_core::nat::discover_public_endpoint_stun;
use velox_core::packetizer::{packetize_frame, FrameReassembler};
use velox_core::protocol::{
    AndroidAction, ClipboardPayload, CodecId, ControlMessage, DeviceCapabilities, InputEvent,
    MediaKind, MouseButton, PlatformKind, SystemCommand, TouchPhase,
};
use velox_core::security::{decode_pairing_uri, HostIdentity};
use velox_core::transport::{
    ClientEvent, HostEvent, HostSessionConfig, QuicClientSession, QuicHostServer,
};
use velox_core::{CORE_VERSION, DEFAULT_PORT, MAX_DATAGRAM_PAYLOAD, PROTOCOL_VERSION};
use velox_signaling::{
    generate_auth_token, punch_and_lookup_on_socket, register_peer, validate_peer_id,
    DEFAULT_SIGNALING_PORT,
};

uniffi::setup_scaffolding!();

const MAX_SELF_TEST_BYTES: u32 = 262_144;
const SELF_TEST_FRAME_ID: u32 = 1;
const SELF_TEST_TIMESTAMP_US: u32 = 16_666;
const CALLBACK_CHANNEL_CAP: usize = 64;
const HOST_VIDEO_QUEUE_CAP: usize = 4;
const HOST_CLIPBOARD_QUEUE_CAP: usize = 32;
const _: () = assert!(MAX_DATAGRAM_PAYLOAD <= u16::MAX as usize);

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    loop {
        match rx.changed().await {
            Ok(()) => {
                if *rx.borrow() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

enum ClientCallbackMsg {
    VideoFrame(FfiVideoFrame),
    AudioOpus(Vec<u8>),
    Clipboard(String),
    ClipboardImage {
        width: u32,
        height: u32,
        png_bytes: Vec<u8>,
    },
    FileReceived {
        root_name: String,
        saved_path: String,
        files_count: u32,
    },
    Stats(FfiSessionStats),
    Disconnected(String),
}

fn send_reliable_client_cb(cb_tx: &SyncSender<ClientCallbackMsg>, msg: ClientCallbackMsg) {
    if let Err(TrySendError::Full(unsent)) = cb_tx.try_send(msg) {
        let tx = cb_tx.clone();
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(unsent);
        });
    }
}

struct TransferState {
    status: FfiFileTransferStatus,
    cancel: Option<FileTransferCancelToken>,
}

impl Default for TransferState {
    fn default() -> Self {
        Self {
            status: FfiFileTransferStatus::idle(),
            cancel: None,
        }
    }
}

fn begin_tracked_transfer(
    state: &Arc<Mutex<TransferState>>,
    transfer_id: u64,
    is_upload: bool,
    root_name: String,
) -> Result<FileTransferCancelToken, FfiError> {
    let mut guard = state.lock().map_err(|_| FfiError::FileSyncError {
        detail: "transfer state lock poisoned".to_owned(),
    })?;
    if guard.status.active && !guard.status.finished {
        return Err(FfiError::FileSyncError {
            detail: "another file transfer is already in progress".to_owned(),
        });
    }
    let cancel = Arc::new(AtomicBool::new(false));
    guard.status = FfiFileTransferStatus {
        active: true,
        transfer_id,
        is_upload,
        root_name,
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
    };
    guard.cancel = Some(Arc::clone(&cancel));
    Ok(cancel)
}

fn update_tracked_progress(state: &Arc<Mutex<TransferState>>, p: FileTransferProgress) {
    if let Ok(mut guard) = state.lock() {
        if guard.status.transfer_id == p.transfer_id || !guard.status.active {
            guard.status = FfiFileTransferStatus {
                active: !p.finished,
                transfer_id: p.transfer_id,
                is_upload: p.direction == FileTransferDirection::Upload,
                root_name: p.root_name,
                current_file: p.current_file,
                files_done: p.files_done,
                total_files: p.total_files,
                bytes_done: p.bytes_done,
                total_bytes: p.total_bytes,
                bytes_per_sec: p.bytes_per_sec,
                excluded_dirs: p.excluded_dirs,
                finished: p.finished,
                success: p.success,
                saved_path: p.saved_path,
                error: p.error,
            };
            if p.finished {
                guard.cancel = None;
            }
        }
    }
}

fn finish_tracked_transfer_error(
    state: &Arc<Mutex<TransferState>>,
    transfer_id: u64,
    err_msg: String,
) {
    if let Ok(mut guard) = state.lock() {
        if guard.status.transfer_id == transfer_id {
            guard.status.active = false;
            guard.status.finished = true;
            guard.status.success = false;
            guard.status.error = Some(err_msg);
            guard.cancel = None;
        }
    }
}

fn finish_tracked_transfer_ok(
    state: &Arc<Mutex<TransferState>>,
    transfer_id: u64,
    saved_path: Option<String>,
) {
    if let Ok(mut guard) = state.lock() {
        if guard.status.transfer_id == transfer_id {
            guard.status.active = false;
            guard.status.finished = true;
            guard.status.success = true;
            if saved_path.is_some() {
                guard.status.saved_path = saved_path;
            }
            guard.status.error = None;
            guard.cancel = None;
        }
    }
}

enum PhoneHostCallbackMsg {
    ClientConnected {
        client_name: String,
        client_platform: FfiPlatform,
    },
    RemoteInput(FfiRemoteInput),
    KeyframeRequested,
    BitrateHint(u32),
    Clipboard(String),
    ClipboardImage {
        width: u32,
        height: u32,
        png_bytes: Vec<u8>,
    },
    FileReceived {
        root_name: String,
        saved_path: String,
        files_count: u32,
    },
    ClientDisconnected(String),
}

fn send_reliable_phone_host_cb(cb_tx: &SyncSender<PhoneHostCallbackMsg>, msg: PhoneHostCallbackMsg) {
    if let Err(TrySendError::Full(unsent)) = cb_tx.try_send(msg) {
        let tx = cb_tx.clone();
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(unsent);
        });
    }
}

struct OutboundVideoFrame {
    frame_id: u32,
    timestamp_us: u32,
    codec: CodecId,
    is_keyframe: bool,
    data: Vec<u8>,
}

static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();

fn shared_runtime() -> Result<&'static Runtime, FfiError> {
    let res = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("velox-quic")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
    });
    match res {
        Ok(rt) => Ok(rt),
        Err(msg) => Err(FfiError::RuntimeInit {
            detail: msg.clone(),
        }),
    }
}

#[derive(Debug, Error, uniffi::Error)]
pub enum FfiError {
    #[error("runtime initialization failed: {detail}")]
    RuntimeInit { detail: String },
    #[error("invalid address: {detail}")]
    InvalidAddress { detail: String },
    #[error("connection failed: {detail}")]
    ConnectionFailed { detail: String },
    #[error("invalid pairing URI: {detail}")]
    InvalidPairingUri { detail: String },
    #[error("host error: {detail}")]
    HostError { detail: String },
    #[error("file sync error: {detail}")]
    FileSyncError { detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiCodec {
    H264,
    Hevc,
}

impl From<FfiCodec> for CodecId {
    fn from(value: FfiCodec) -> Self {
        match value {
            FfiCodec::H264 => CodecId::H264,
            FfiCodec::Hevc => CodecId::Hevc,
        }
    }
}

impl From<CodecId> for FfiCodec {
    fn from(value: CodecId) -> Self {
        match value {
            CodecId::Hevc => FfiCodec::Hevc,
            CodecId::H264 | CodecId::Opus => FfiCodec::H264,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiPlatform {
    Windows,
    Android,
}

impl From<PlatformKind> for FfiPlatform {
    fn from(value: PlatformKind) -> Self {
        match value {
            PlatformKind::Windows => Self::Windows,
            PlatformKind::Android => Self::Android,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiQualityProfile {
    Auto,
    CellularLow,
    Balanced,
    LanUltra,
}

impl From<FfiQualityProfile> for QualityProfile {
    fn from(value: FfiQualityProfile) -> Self {
        match value {
            FfiQualityProfile::Auto => Self::Auto,
            FfiQualityProfile::CellularLow => Self::CellularLow,
            FfiQualityProfile::Balanced => Self::Balanced,
            FfiQualityProfile::LanUltra => Self::LanUltra,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiMouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl From<FfiMouseButton> for MouseButton {
    fn from(value: FfiMouseButton) -> Self {
        match value {
            FfiMouseButton::Left => Self::Left,
            FfiMouseButton::Right => Self::Right,
            FfiMouseButton::Middle => Self::Middle,
            FfiMouseButton::Back => Self::Back,
            FfiMouseButton::Forward => Self::Forward,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiTouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

impl From<FfiTouchPhase> for TouchPhase {
    fn from(value: FfiTouchPhase) -> Self {
        match value {
            FfiTouchPhase::Down => Self::Down,
            FfiTouchPhase::Move => Self::Move,
            FfiTouchPhase::Up => Self::Up,
            FfiTouchPhase::Cancel => Self::Cancel,
        }
    }
}

impl From<TouchPhase> for FfiTouchPhase {
    fn from(value: TouchPhase) -> Self {
        match value {
            TouchPhase::Down => Self::Down,
            TouchPhase::Move => Self::Move,
            TouchPhase::Up => Self::Up,
            TouchPhase::Cancel => Self::Cancel,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAndroidAction {
    Back,
    Home,
    Recents,
    Notifications,
    LockScreen,
}

impl From<FfiAndroidAction> for AndroidAction {
    fn from(value: FfiAndroidAction) -> Self {
        match value {
            FfiAndroidAction::Back => Self::Back,
            FfiAndroidAction::Home => Self::Home,
            FfiAndroidAction::Recents => Self::Recents,
            FfiAndroidAction::Notifications => Self::Notifications,
            FfiAndroidAction::LockScreen => Self::LockScreen,
        }
    }
}

impl From<AndroidAction> for FfiAndroidAction {
    fn from(value: AndroidAction) -> Self {
        match value {
            AndroidAction::Back => Self::Back,
            AndroidAction::Home => Self::Home,
            AndroidAction::Recents => Self::Recents,
            AndroidAction::Notifications => Self::Notifications,
            AndroidAction::LockScreen => Self::LockScreen,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ProbeReport {
    pub ok: bool,
    pub fragment_count: u32,
    pub bytes_verified: u32,
    pub summary: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiPairingInfo {
    pub host: String,
    pub port: u16,
    pub cert_sha256: String,
    pub pairing_code: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiFriendInfo {
    pub velox_id: String,
    pub name: String,
    pub cert_sha256: String,
    pub friend_secret: String,
    pub access: String,
    pub os: String,
    pub port: u16,
    pub lan_ip: Option<String>,
    pub public_endpoint: Option<String>,
    pub tailscale_ip: Option<String>,
    pub signaling_server: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiWelcomeInfo {
    pub host_platform: FfiPlatform,
    pub supports_touch: bool,
    pub supports_mouse_keyboard: bool,
    pub supports_clipboard: bool,
    pub selected_codec: FfiCodec,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    pub peer_cert_sha256: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiVideoFrame {
    pub frame_id: u32,
    pub timestamp_us: u32,
    pub codec: FfiCodec,
    pub is_keyframe: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSessionStats {
    pub rtt_ms: f32,
    pub fps: f32,
    pub bitrate_kbps: u32,
    pub packet_loss_pct: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiDisplayInfo {
    pub index: u8,
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, uniffi::Record)]
pub struct FfiHostTelemetry {
    pub capture_us: u32,
    pub encode_us: u32,
    pub active_display: u8,
    pub display_count: u8,
    pub zero_copy: bool,
    pub fec_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiRemoteDirEntry {
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiRemoteDirListing {
    pub current_path: String,
    pub parent_path: Option<String>,
    pub entries: Vec<FfiRemoteDirEntry>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiFileTransferStatus {
    pub active: bool,
    pub transfer_id: u64,
    pub is_upload: bool,
    pub root_name: String,
    pub current_file: String,
    pub files_done: u32,
    pub total_files: u32,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub bytes_per_sec: u64,
    pub excluded_dirs: u32,
    pub finished: bool,
    pub success: bool,
    pub saved_path: Option<String>,
    pub error: Option<String>,
}

impl FfiFileTransferStatus {
    fn idle() -> Self {
        Self {
            active: false,
            transfer_id: 0,
            is_upload: false,
            root_name: String::new(),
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
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiClipboardImage {
    pub width: u32,
    pub height: u32,
    pub png_bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiUploadEntry {
    pub local_path: String,
    pub rel_path: String,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiRemoteInput {
    Touch {
        pointer_id: u8,
        phase: FfiTouchPhase,
        x_norm: u16,
        y_norm: u16,
    },
    AndroidAction {
        action: FfiAndroidAction,
    },
    TextInput {
        text: String,
    },
    MouseMoveAbs {
        x_norm: u16,
        y_norm: u16,
    },
    MouseButton {
        button: FfiMouseButton,
        pressed: bool,
    },
    MouseScroll {
        dx: i16,
        dy: i16,
    },
}

#[uniffi::export(callback_interface)]
pub trait ClientSessionCallback: Send + Sync {
    fn on_video_frame(&self, frame: FfiVideoFrame);
    fn on_audio_pcm(&self, pcm_le_bytes: Vec<u8>, sample_rate: u32, channels: u8);
    fn on_clipboard(&self, text: String);
    fn on_clipboard_image(&self, width: u32, height: u32, png_bytes: Vec<u8>);
    fn on_file_received(&self, root_name: String, saved_path: String, files_count: u32);
    fn on_stats(&self, stats: FfiSessionStats);
    fn on_disconnected(&self, reason: String);
}

#[uniffi::export(callback_interface)]
pub trait PhoneHostCallback: Send + Sync {
    fn on_client_connected(&self, client_name: String, client_platform: FfiPlatform);
    fn on_remote_input(&self, input: FfiRemoteInput);
    fn on_keyframe_requested(&self);
    fn on_bitrate_hint(&self, target_kbps: u32);
    fn on_clipboard(&self, text: String);
    fn on_clipboard_image(&self, width: u32, height: u32, png_bytes: Vec<u8>);
    fn on_file_received(&self, root_name: String, saved_path: String, files_count: u32);
    fn on_client_disconnected(&self, reason: String);
}

#[derive(uniffi::Object)]
pub struct VeloxClientHandle {
    session: Arc<QuicClientSession>,
    welcome: FfiWelcomeInfo,
    displays: Arc<RwLock<(Vec<FfiDisplayInfo>, u8)>>,
    host_telemetry: Arc<RwLock<FfiHostTelemetry>>,
    file_receive_dir: Arc<RwLock<Option<PathBuf>>>,
    transfer_state: Arc<Mutex<TransferState>>,
    cb_tx: SyncSender<ClientCallbackMsg>,
}

fn resolve_socket_addr(host: &str, port: u16) -> Result<SocketAddr, FfiError> {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.is_empty() || port == 0 {
        return Err(FfiError::InvalidAddress {
            detail: "empty host or port 0".to_owned(),
        });
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    (trimmed, port)
        .to_socket_addrs()
        .map_err(|e| FfiError::InvalidAddress {
            detail: e.to_string(),
        })?
        .next()
        .ok_or_else(|| FfiError::InvalidAddress {
            detail: format!("could not resolve host {trimmed}"),
        })
}

fn resolve_host_port_addr(raw: &str, default_port: u16) -> Result<SocketAddr, FfiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FfiError::InvalidAddress {
            detail: "empty signaling address".to_owned(),
        });
    }
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        if sock.port() == 0 {
            return Err(FfiError::InvalidAddress {
                detail: "port must be non-zero".to_owned(),
            });
        }
        return Ok(sock);
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((host, port_part)) = rest.split_once("]:") {
            let port = port_part.parse::<u16>().map_err(|_| FfiError::InvalidAddress {
                detail: format!("invalid port in {trimmed}"),
            })?;
            return resolve_socket_addr(host, port);
        }
        return resolve_socket_addr(trimmed, default_port);
    }
    if let Some((host, port_part)) = trimmed.rsplit_once(':') {
        if !host.contains(':') {
            let port = port_part.parse::<u16>().map_err(|_| FfiError::InvalidAddress {
                detail: format!("invalid port in {trimmed}"),
            })?;
            return resolve_socket_addr(host, port);
        }
    }
    resolve_socket_addr(trimmed, default_port)
}

fn finish_client_session(
    rt: &'static Runtime,
    session: QuicClientSession,
    mut events: mpsc::Receiver<ClientEvent>,
    callback: Box<dyn ClientSessionCallback>,
) -> Result<Arc<VeloxClientHandle>, FfiError> {
    let w = session.welcome();
    let welcome = FfiWelcomeInfo {
        host_platform: w.host_platform.into(),
        supports_touch: w.capabilities.supports_touch,
        supports_mouse_keyboard: w.capabilities.supports_mouse_keyboard,
        supports_clipboard: w.capabilities.supports_clipboard,
        selected_codec: w.selected_codec.into(),
        width: w.width,
        height: w.height,
        fps: w.fps,
        peer_cert_sha256: w.peer_cert_sha256.clone(),
    };

    let session = Arc::new(session);
    let displays: Arc<RwLock<(Vec<FfiDisplayInfo>, u8)>> = Arc::new(RwLock::new((Vec::new(), 0)));
    let host_telemetry: Arc<RwLock<FfiHostTelemetry>> =
        Arc::new(RwLock::new(FfiHostTelemetry::default()));
    let file_receive_dir: Arc<RwLock<Option<PathBuf>>> = Arc::new(RwLock::new(None));
    let transfer_state: Arc<Mutex<TransferState>> = Arc::new(Mutex::new(TransferState::default()));
    let displays_rx = Arc::clone(&displays);
    let telemetry_rx = Arc::clone(&host_telemetry);
    let cb: Arc<dyn ClientSessionCallback> = Arc::from(callback);
    let (cb_tx, cb_rx) = sync_channel::<ClientCallbackMsg>(CALLBACK_CHANNEL_CAP);
    let cb_tx_handle = cb_tx.clone();

    std::thread::Builder::new()
        .name("velox-client-cb".to_owned())
        .spawn(move || {
            let mut opus_dec = OpusAudioDecoder::new().ok();
            while let Ok(msg) = cb_rx.recv() {
                match msg {
                    ClientCallbackMsg::VideoFrame(frame) => cb.on_video_frame(frame),
                    ClientCallbackMsg::AudioOpus(payload) => {
                        if let Some(ref mut dec) = opus_dec {
                            if let Ok(pcm) = dec.decode_i16(&payload) {
                                let mut bytes = Vec::with_capacity(pcm.len() * 2);
                                for sample in pcm {
                                    bytes.extend_from_slice(&sample.to_le_bytes());
                                }
                                cb.on_audio_pcm(bytes, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as u8);
                            }
                        }
                    }
                    ClientCallbackMsg::Clipboard(text) => cb.on_clipboard(text),
                    ClientCallbackMsg::ClipboardImage {
                        width,
                        height,
                        png_bytes,
                    } => cb.on_clipboard_image(width, height, png_bytes),
                    ClientCallbackMsg::FileReceived {
                        root_name,
                        saved_path,
                        files_count,
                    } => cb.on_file_received(root_name, saved_path, files_count),
                    ClientCallbackMsg::Stats(stats) => cb.on_stats(stats),
                    ClientCallbackMsg::Disconnected(reason) => {
                        cb.on_disconnected(reason);
                        break;
                    }
                }
            }
        })
        .map_err(|e| {
            session.disconnect("callback thread init failed");
            FfiError::RuntimeInit {
                detail: format!("failed to spawn client callback thread: {e}"),
            }
        })?;

    // Register inbound Host -> Client file sync handler (e.g. Ctrl+C files pushed from PC).
    // Fail-closed: if `file_receive_dir` is not configured by Android, rejects incoming push
    // cleanly with `"file receive directory not configured"` instead of writing to `temp_dir()`.
    {
        let rx_dir_slot = Arc::clone(&file_receive_dir);
        let state_slot = Arc::clone(&transfer_state);
        let cb_tx_file = cb_tx.clone();
        session.set_file_sync_handler(Some(Arc::new(move |send, recv| {
            let maybe_dir = rx_dir_slot.read().ok().and_then(|g| g.clone());
            let allow_push = maybe_dir.is_some();
            let state_prog = Arc::clone(&state_slot);
            let cb_tx_done = cb_tx_file.clone();
            Box::pin(async move {
                let _ = handle_incoming_file_sync_stream(
                    send,
                    recv,
                    IncomingFileSyncConfig {
                        receive_dir: maybe_dir,
                        allow_push,
                        allow_browse_and_pull: false,
                        allowed_browse_roots: None,
                        path_filter: None,
                        cancel: None,
                        on_progress: Some(Arc::new(move |p| {
                            update_tracked_progress(&state_prog, p);
                        })),
                        on_push_received: Some(Arc::new(move |res| {
                            let saved_path = res.saved_paths.first().cloned().unwrap_or_default();
                            send_reliable_client_cb(
                                &cb_tx_done,
                                ClientCallbackMsg::FileReceived {
                                    root_name: res.root_name,
                                    saved_path,
                                    files_count: res.files_count,
                                },
                            );
                        })),
                        fs_scope: None,
                    },
                )
                .await;
            })
        })));
    }

    let session_for_events = Arc::clone(&session);
    rt.spawn(async move {
        let mut last_drop_idr: Option<Instant> = None;
        while let Some(ev) = events.recv().await {
            match ev {
                ClientEvent::VideoFrame(frame) => {
                    if cb_tx
                        .try_send(ClientCallbackMsg::VideoFrame(FfiVideoFrame {
                            frame_id: frame.frame_id,
                            timestamp_us: frame.timestamp_us,
                            codec: frame.codec.into(),
                            is_keyframe: frame.is_keyframe,
                            data: frame.payload,
                        }))
                        .is_err()
                    {
                        let should_req = last_drop_idr
                            .is_none_or(|prev| prev.elapsed() >= Duration::from_millis(750));
                        if should_req {
                            last_drop_idr = Some(Instant::now());
                            let _ = session_for_events.request_keyframe();
                        }
                    }
                }
                ClientEvent::AudioFrame(frame) => {
                    let _ = cb_tx.try_send(ClientCallbackMsg::AudioOpus(frame.payload));
                }
                ClientEvent::ClipboardReceived(payload) => match payload {
                    ClipboardPayload::Text { content, .. } => {
                        let _ = cb_tx.try_send(ClientCallbackMsg::Clipboard(content));
                    }
                    ClipboardPayload::ImagePng {
                        width,
                        height,
                        png_bytes,
                        ..
                    } => {
                        send_reliable_client_cb(
                            &cb_tx,
                            ClientCallbackMsg::ClipboardImage {
                                width,
                                height,
                                png_bytes,
                            },
                        );
                    }
                    ClipboardPayload::Files { .. } => {
                        // Actual files arrive over QUIC 0x05 stream and fire `on_file_received` once committed.
                    }
                },
                ClientEvent::Stats(s) => {
                    let _ = cb_tx.try_send(ClientCallbackMsg::Stats(FfiSessionStats {
                        rtt_ms: s.rtt_ms,
                        fps: s.fps,
                        bitrate_kbps: s.bitrate_kbps,
                        packet_loss_pct: s.packet_loss_pct,
                    }));
                }
                ClientEvent::DisplayListUpdated {
                    displays: list,
                    active_index,
                } => {
                    let mapped: Vec<FfiDisplayInfo> = list
                        .into_iter()
                        .map(|d| FfiDisplayInfo {
                            index: d.index,
                            name: d.name,
                            width: d.width,
                            height: d.height,
                            is_primary: d.is_primary,
                        })
                        .collect();
                    if let Ok(mut guard) = displays_rx.write() {
                        *guard = (mapped, active_index);
                    }
                }
                ClientEvent::HostTelemetryUpdated {
                    capture_us,
                    encode_us,
                    active_display,
                    display_count,
                    zero_copy,
                    fec_active,
                } => {
                    if let Ok(mut guard) = telemetry_rx.write() {
                        *guard = FfiHostTelemetry {
                            capture_us,
                            encode_us,
                            active_display,
                            display_count,
                            zero_copy,
                            fec_active,
                        };
                    }
                }
                ClientEvent::Disconnected { reason } => {
                    send_reliable_client_cb(&cb_tx, ClientCallbackMsg::Disconnected(reason));
                    break;
                }
            }
        }
    });

    Ok(Arc::new(VeloxClientHandle {
        session,
        welcome,
        displays,
        host_telemetry,
        file_receive_dir,
        transfer_state,
        cb_tx: cb_tx_handle,
    }))
}

#[uniffi::export]
impl VeloxClientHandle {
    #[uniffi::constructor]
    #[allow(clippy::too_many_arguments)]
    pub fn connect(
        host: String,
        port: u16,
        cert_sha256: Option<String>,
        pairing_code: Option<String>,
        client_name: String,
        preferred_codec: FfiCodec,
        profile: FfiQualityProfile,
        callback: Box<dyn ClientSessionCallback>,
    ) -> Result<Arc<Self>, FfiError> {
        let rt = shared_runtime()?;
        let server_addr = resolve_socket_addr(&host, port)?;
        let prof: QualityProfile = profile.into();
        let params = prof.params();

        let sanitized_name = if client_name.trim().is_empty() {
            "Android-Client".to_owned()
        } else {
            client_name.trim().chars().take(64).collect()
        };
        let clean_pin = pairing_code
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty());

        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: sanitized_name,
            preferred_codec: preferred_codec.into(),
            max_width: params.target_width,
            max_height: params.target_height,
            max_fps: params.target_fps,
            pairing_code: clean_pin,
        };

        let (session, events) = rt
            .block_on(QuicClientSession::connect(
                server_addr,
                cert_sha256.as_deref(),
                hello,
                prof,
            ))
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })?;

        finish_client_session(rt, session, events, callback)
    }

    /// Connects P2P via a Velox signaling server using a SINGLE UDP socket for `Register`,
    /// `Lookup` + UDP hole-punch burst, and the subsequent QUIC session (preserving the
    /// exact NAT port pinhole opened during hole-punching).
    #[uniffi::constructor]
    #[allow(clippy::too_many_arguments)]
    pub fn connect_via_signaling(
        signaling_addr: String,
        self_id: String,
        target_peer_id: String,
        expected_cert_sha256: Option<String>,
        pairing_code: Option<String>,
        client_name: String,
        preferred_codec: FfiCodec,
        profile: FfiQualityProfile,
        max_width: u16,
        max_height: u16,
        max_fps: u8,
        callback: Box<dyn ClientSessionCallback>,
    ) -> Result<Arc<Self>, FfiError> {
        let rt = shared_runtime()?;
        let server_addr = resolve_host_port_addr(&signaling_addr, DEFAULT_SIGNALING_PORT)?;
        let self_id_clean = self_id.trim().to_owned();
        let target_clean = target_peer_id.trim().to_owned();
        validate_peer_id(&self_id_clean).map_err(|e| FfiError::InvalidAddress {
            detail: e.to_string(),
        })?;
        validate_peer_id(&target_clean).map_err(|e| FfiError::InvalidAddress {
            detail: e.to_string(),
        })?;
        let auth_token = generate_auth_token().map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })?;

        let prof: QualityProfile = profile.into();
        let params = prof.params();
        let width = if max_width == 0 {
            params.target_width
        } else {
            max_width.clamp(320, 16_384)
        };
        let height = if max_height == 0 {
            params.target_height
        } else {
            max_height.clamp(240, 16_384)
        };
        let fps = if max_fps == 0 {
            params.target_fps
        } else {
            max_fps.clamp(15, 240)
        };

        let sanitized_name = if client_name.trim().is_empty() {
            "Android-Client".to_owned()
        } else {
            client_name.trim().chars().take(64).collect()
        };
        let clean_pin = pairing_code
            .map(|c| c.trim().to_owned())
            .filter(|c| !c.is_empty());

        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: sanitized_name,
            preferred_codec: preferred_codec.into(),
            max_width: width,
            max_height: height,
            max_fps: fps,
            pairing_code: clean_pin,
        };

        let (session, events) = rt.block_on(async move {
            let bind_addr = if server_addr.is_ipv6() {
                SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
            } else {
                SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
            };
            let socket = tokio::net::UdpSocket::bind(bind_addr).await.map_err(|e| {
                FfiError::ConnectionFailed {
                    detail: format!("failed to bind P2P UDP socket: {e}"),
                }
            })?;
            let local_port = socket
                .local_addr()
                .map(|a| a.port())
                .unwrap_or(DEFAULT_PORT)
                .max(1);
            let local_hint = if server_addr.is_ipv6() {
                SocketAddr::from((Ipv6Addr::LOCALHOST, local_port))
            } else {
                SocketAddr::from((Ipv4Addr::LOCALHOST, local_port))
            };

            let signaling_deadline = Instant::now() + Duration::from_secs(4);
            register_peer(
                &socket,
                server_addr,
                &self_id_clean,
                local_hint,
                auth_token,
                Duration::from_secs(2),
            )
            .await
            .map_err(|e| FfiError::ConnectionFailed {
                detail: format!("signaling register failed: {e}"),
            })?;

            let lookup_budget = signaling_deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(500));
            let candidates = punch_and_lookup_on_socket(
                &socket,
                server_addr,
                &self_id_clean,
                auth_token,
                &target_clean,
                lookup_budget,
            )
            .await
            .map_err(|e| FfiError::ConnectionFailed {
                detail: format!("signaling lookup failed: {e}"),
            })?;

            let target_addr = *candidates.first().ok_or_else(|| FfiError::ConnectionFailed {
                detail: "signaling lookup returned no peer candidates".to_owned(),
            })?;

            let std_sock = socket.into_std().map_err(|e| FfiError::ConnectionFailed {
                detail: format!("failed to hand off punched UDP socket: {e}"),
            })?;

            QuicClientSession::connect_with_socket(
                std_sock,
                target_addr,
                expected_cert_sha256.as_deref(),
                hello,
                prof,
            )
            .await
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
        })?;

        finish_client_session(rt, session, events, callback)
    }

    pub fn welcome(&self) -> FfiWelcomeInfo {
        self.welcome.clone()
    }

    pub fn send_mouse_abs(&self, x_norm: u16, y_norm: u16) {
        let _ = self
            .session
            .send_input(InputEvent::MouseMoveAbs { x_norm, y_norm });
    }

    pub fn send_mouse_rel(&self, dx: i16, dy: i16) {
        let _ = self.session.send_input(InputEvent::MouseMoveRel { dx, dy });
    }

    pub fn send_mouse_button(&self, button: FfiMouseButton, pressed: bool) {
        let _ = self.session.send_input(InputEvent::MouseButton {
            button: button.into(),
            pressed,
        });
    }

    pub fn send_mouse_scroll(&self, dx: i16, dy: i16) {
        let _ = self.session.send_input(InputEvent::MouseScroll { dx, dy });
    }

    pub fn send_key(&self, scan_code: u16, extended: bool, pressed: bool) {
        let _ = self.session.send_input(InputEvent::Key {
            scan_code,
            extended,
            pressed,
        });
    }

    pub fn send_touch(&self, pointer_id: u8, phase: FfiTouchPhase, x_norm: u16, y_norm: u16) {
        let _ = self.session.send_input(InputEvent::Touch {
            pointer_id,
            phase: phase.into(),
            x_norm,
            y_norm,
        });
    }

    pub fn send_android_action(&self, action: FfiAndroidAction) {
        let _ = self.session.send_input(InputEvent::AndroidAction {
            action: action.into(),
        });
    }

    pub fn send_text_input(&self, text: String) {
        let _ = self.session.send_input(InputEvent::TextInput { text });
    }

    pub fn send_ctrl_alt_del(&self) -> Result<(), FfiError> {
        self.session
            .send_input(InputEvent::SystemCommand {
                command: SystemCommand::SendCtrlAltDel,
            })
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    pub fn send_clipboard(&self, text: String) {
        let hash = clipboard_hash(&text);
        let _ = self
            .session
            .send_clipboard(ClipboardPayload::Text { hash, content: text });
    }

    pub fn send_clipboard_image(
        &self,
        width: u32,
        height: u32,
        png_bytes: Vec<u8>,
    ) -> Result<(), FfiError> {
        let mut payload = ClipboardPayload::ImagePng {
            hash: 0,
            width,
            height,
            png_bytes,
        };
        payload.validate().map_err(|e| FfiError::FileSyncError {
            detail: e.to_string(),
        })?;
        let computed = payload.content_hash();
        if let ClipboardPayload::ImagePng { ref mut hash, .. } = payload {
            *hash = computed;
        }
        self.session
            .send_clipboard(payload)
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    /// Configures the local destination folder where files pushed by the Host are saved.
    pub fn set_file_receive_dir(&self, dir: String) {
        let trimmed = dir.trim();
        if let Ok(mut guard) = self.file_receive_dir.write() {
            if trimmed.is_empty() {
                *guard = None;
            } else {
                *guard = Some(PathBuf::from(trimmed));
            }
        }
    }

    /// Scans `local_paths` (applying Ag-Sync Smart Exclude when `smart_exclude == true`) and
    /// streams them asynchronously to the Host over QUIC stream `0x05`. Returns `transfer_id`.
    pub fn send_paths(
        &self,
        local_paths: Vec<String>,
        root_name: String,
        smart_exclude: bool,
    ) -> Result<u64, FfiError> {
        if local_paths.is_empty() {
            return Err(FfiError::FileSyncError {
                detail: "no local paths supplied".to_owned(),
            });
        }
        let override_root = if root_name.trim().is_empty() {
            None
        } else {
            Some(
                validate_single_name(root_name.trim()).map_err(|e| FfiError::FileSyncError {
                    detail: e.to_string(),
                })?,
            )
        };
        let rt = shared_runtime()?;
        let transfer_id = generate_transfer_id();
        let initial_label = override_root
            .clone()
            .unwrap_or_else(|| "Uploading...".to_owned());
        let cancel = begin_tracked_transfer(&self.transfer_state, transfer_id, true, initial_label)?;

        let paths: Vec<PathBuf> = local_paths.into_iter().map(PathBuf::from).collect();
        let session = Arc::clone(&self.session);
        let state = Arc::clone(&self.transfer_state);

        rt.spawn(async move {
            let scan_res = tokio::task::spawn_blocking(move || {
                scan_paths_for_transfer(&paths, smart_exclude)
            })
            .await;

            let mut bundle = match scan_res {
                Ok(Ok(b)) => b,
                Ok(Err(err)) => {
                    finish_tracked_transfer_error(&state, transfer_id, err.to_string());
                    return;
                }
                Err(err) => {
                    finish_tracked_transfer_error(
                        &state,
                        transfer_id,
                        format!("scan task failed: {err}"),
                    );
                    return;
                }
            };

            if let Some(custom_root) = override_root {
                bundle.root_name = custom_root;
            }

            if let Ok(mut guard) = state.lock() {
                if guard.status.transfer_id == transfer_id {
                    guard.status.root_name = bundle.root_name.clone();
                    guard.status.total_files = bundle.files.len() as u32;
                    guard.status.total_bytes = bundle.total_bytes;
                    guard.status.excluded_dirs = bundle.excluded_dirs_count;
                }
            }

            let (send, recv) = match session.open_file_transfer_stream().await {
                Ok(s) => s,
                Err(err) => {
                    finish_tracked_transfer_error(&state, transfer_id, err.to_string());
                    return;
                }
            };

            let state_cb = Arc::clone(&state);
            match send_push_stream(
                send,
                recv,
                transfer_id,
                &bundle,
                smart_exclude,
                false,
                Some(cancel),
                Some(Arc::new(move |p| update_tracked_progress(&state_cb, p))),
            )
            .await
            {
                Ok(ack) => {
                    finish_tracked_transfer_ok(&state, transfer_id, ack.saved_paths.first().cloned());
                }
                Err(err) => {
                    finish_tracked_transfer_error(&state, transfer_id, err.to_string());
                }
            }
        });

        Ok(transfer_id)
    }

    /// Streams pre-staged local entries (e.g. Android SAF `DocumentFile` cache copies with
    /// explicit relative paths) asynchronously to the Host over QUIC stream `0x05`.
    pub fn send_staged_entries(
        &self,
        root_name: String,
        is_project: bool,
        smart_exclude: bool,
        excluded_dirs_count: u32,
        entries: Vec<FfiUploadEntry>,
    ) -> Result<u64, FfiError> {
        let valid_root =
            validate_single_name(root_name.trim()).map_err(|e| FfiError::FileSyncError {
                detail: e.to_string(),
            })?;
        if !is_project && entries.is_empty() {
            return Err(FfiError::FileSyncError {
                detail: "entries list cannot be empty for non-project upload".to_owned(),
            });
        }
        if entries.len() > MAX_TRANSFER_FILES {
            return Err(FfiError::FileSyncError {
                detail: format!("entries exceed max limit of {MAX_TRANSFER_FILES}"),
            });
        }

        let mut seen_lower: HashSet<String> = HashSet::with_capacity(entries.len());
        for entry in &entries {
            sanitize_rel_path(&entry.rel_path).map_err(|e| FfiError::FileSyncError {
                detail: e.to_string(),
            })?;
            if !seen_lower.insert(entry.rel_path.to_ascii_lowercase()) {
                return Err(FfiError::FileSyncError {
                    detail: format!("duplicate relative path '{}'", entry.rel_path),
                });
            }
        }

        let rt = shared_runtime()?;
        let transfer_id = generate_transfer_id();
        let cancel =
            begin_tracked_transfer(&self.transfer_state, transfer_id, true, valid_root.clone())?;
        let session = Arc::clone(&self.session);
        let state = Arc::clone(&self.transfer_state);

        rt.spawn(async move {
            let build_res = tokio::task::spawn_blocking(move || -> Result<ScannedBundle, String> {
                let mut files = Vec::with_capacity(entries.len());
                let mut total_bytes = 0u64;
                for e in entries {
                    let abs_path = PathBuf::from(&e.local_path);
                    let meta = std::fs::symlink_metadata(&abs_path)
                        .map_err(|err| format!("failed to stat '{}': {err}", e.local_path))?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err(format!(
                            "staged entry '{}' is not a regular file",
                            e.rel_path
                        ));
                    }
                    let size = meta.len();
                    total_bytes = total_bytes
                        .checked_add(size)
                        .ok_or_else(|| "total transfer size overflow".to_owned())?;
                    if total_bytes > MAX_TRANSFER_TOTAL_BYTES {
                        return Err(format!(
                            "total transfer size exceeds {MAX_TRANSFER_TOTAL_BYTES} bytes"
                        ));
                    }
                    files.push(ScannedFile {
                        abs_path,
                        rel_path: e.rel_path,
                        size,
                    });
                }
                files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
                Ok(ScannedBundle {
                    root_name: valid_root,
                    is_project,
                    files,
                    total_bytes,
                    excluded_dirs_count,
                })
            })
            .await;

            let bundle = match build_res {
                Ok(Ok(b)) => b,
                Ok(Err(detail)) => {
                    finish_tracked_transfer_error(&state, transfer_id, detail);
                    return;
                }
                Err(err) => {
                    finish_tracked_transfer_error(
                        &state,
                        transfer_id,
                        format!("staged scan task failed: {err}"),
                    );
                    return;
                }
            };

            if let Ok(mut guard) = state.lock() {
                if guard.status.transfer_id == transfer_id {
                    guard.status.total_files = bundle.files.len() as u32;
                    guard.status.total_bytes = bundle.total_bytes;
                    guard.status.excluded_dirs = bundle.excluded_dirs_count;
                }
            }

            let (send, recv) = match session.open_file_transfer_stream().await {
                Ok(s) => s,
                Err(err) => {
                    finish_tracked_transfer_error(&state, transfer_id, err.to_string());
                    return;
                }
            };

            let state_cb = Arc::clone(&state);
            match send_push_stream(
                send,
                recv,
                transfer_id,
                &bundle,
                smart_exclude,
                false,
                Some(cancel),
                Some(Arc::new(move |p| update_tracked_progress(&state_cb, p))),
            )
            .await
            {
                Ok(ack) => {
                    finish_tracked_transfer_ok(&state, transfer_id, ack.saved_paths.first().cloned());
                }
                Err(err) => {
                    finish_tracked_transfer_error(&state, transfer_id, err.to_string());
                }
            }
        });

        Ok(transfer_id)
    }

    /// Queries the Host's remote filesystem (`""` lists Desktop, Documents, Downloads, Home & drives).
    pub fn list_remote_dir(&self, path: String) -> Result<FfiRemoteDirListing, FfiError> {
        let rt = shared_runtime()?;
        let session = Arc::clone(&self.session);
        rt.block_on(async move {
            let fut = async {
                let (send, recv) =
                    session
                        .open_file_transfer_stream()
                        .await
                        .map_err(|e| FfiError::ConnectionFailed {
                            detail: e.to_string(),
                        })?;
                let resp = request_list_dir(send, recv, &path)
                    .await
                    .map_err(|e| FfiError::FileSyncError {
                        detail: e.to_string(),
                    })?;
                Ok::<FfiRemoteDirListing, FfiError>(FfiRemoteDirListing {
                    current_path: resp.current_path,
                    parent_path: resp.parent_path,
                    entries: resp
                        .entries
                        .into_iter()
                        .map(|e| FfiRemoteDirEntry {
                            name: e.name,
                            full_path: e.full_path,
                            is_dir: e.is_dir,
                            size: e.size,
                            modified_unix: e.modified_unix,
                        })
                        .collect(),
                    error: resp.error,
                })
            };
            tokio::time::timeout(Duration::from_secs(15), fut)
                .await
                .map_err(|_| FfiError::FileSyncError {
                    detail: "list_remote_dir timed out".to_owned(),
                })?
        })
    }

    /// Downloads a remote file or project folder from the Host into `dest_dir` asynchronously
    /// with atomic staging, SHA-256 verification, and `.velox-backups/` protection.
    pub fn pull_remote_path(
        &self,
        remote_path: String,
        dest_dir: String,
        smart_exclude: bool,
    ) -> Result<u64, FfiError> {
        let remote_clean = remote_path.trim().to_owned();
        let dest_clean = dest_dir.trim().to_owned();
        if remote_clean.is_empty() || dest_clean.is_empty() {
            return Err(FfiError::FileSyncError {
                detail: "remote_path and dest_dir must be non-empty".to_owned(),
            });
        }
        let rt = shared_runtime()?;
        let transfer_id = generate_transfer_id();
        let label = PathBuf::from(&remote_clean)
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| "Downloading...".to_owned());
        let cancel = begin_tracked_transfer(&self.transfer_state, transfer_id, false, label)?;

        let session = Arc::clone(&self.session);
        let state = Arc::clone(&self.transfer_state);
        let cb_tx = self.cb_tx.clone();
        let dest_path = PathBuf::from(dest_clean);

        rt.spawn(async move {
            let (send, recv) = match session.open_file_transfer_stream().await {
                Ok(s) => s,
                Err(err) => {
                    finish_tracked_transfer_error(&state, transfer_id, err.to_string());
                    return;
                }
            };
            let state_cb = Arc::clone(&state);
            match request_pull_stream(
                send,
                recv,
                transfer_id,
                &remote_clean,
                smart_exclude,
                &dest_path,
                Some(cancel),
                Some(Arc::new(move |p| update_tracked_progress(&state_cb, p))),
            )
            .await
            {
                Ok(pulled) => {
                    let saved = pulled.saved_paths.first().cloned().unwrap_or_default();
                    finish_tracked_transfer_ok(&state, transfer_id, Some(saved.clone()));
                    send_reliable_client_cb(
                        &cb_tx,
                        ClientCallbackMsg::FileReceived {
                            root_name: pulled.root_name,
                            saved_path: saved,
                            files_count: pulled.files_count,
                        },
                    );
                }
                Err(err) => {
                    finish_tracked_transfer_error(&state, transfer_id, err.to_string());
                }
            }
        });

        Ok(transfer_id)
    }

    pub fn cancel_file_transfer(&self) {
        if let Ok(guard) = self.transfer_state.lock() {
            if let Some(ref cancel) = guard.cancel {
                cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn get_file_transfer_status(&self) -> FfiFileTransferStatus {
        self.transfer_state
            .lock()
            .map(|g| g.status.clone())
            .unwrap_or_else(|_| FfiFileTransferStatus::idle())
    }

    pub fn request_keyframe(&self) {
        let _ = self.session.request_keyframe();
    }

    pub fn set_quality_profile(&self, profile: FfiQualityProfile) -> u32 {
        self.session
            .set_quality_profile(profile.into())
            .unwrap_or(0)
    }

    pub fn switch_display(&self, display_index: u8) -> Result<(), FfiError> {
        self.session
            .switch_display(display_index)
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    pub fn set_audio_mute(&self, muted: bool) -> Result<(), FfiError> {
        self.session
            .set_audio_mute(muted)
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    pub fn get_displays(&self) -> Vec<FfiDisplayInfo> {
        self.displays
            .read()
            .map(|g| g.0.clone())
            .unwrap_or_default()
    }

    pub fn get_active_display(&self) -> u8 {
        self.displays.read().map(|g| g.1).unwrap_or(0)
    }

    pub fn get_host_telemetry(&self) -> FfiHostTelemetry {
        self.host_telemetry
            .read()
            .map(|g| *g)
            .unwrap_or_default()
    }

    pub fn disconnect(&self) {
        self.session.disconnect("client disconnected");
    }
}

impl Drop for VeloxClientHandle {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[derive(uniffi::Object)]
pub struct VeloxPhoneHostHandle {
    server: Arc<QuicHostServer>,
    video_tx: mpsc::Sender<OutboundVideoFrame>,
    clipboard_tx: mpsc::Sender<ClipboardPayload>,
    file_receive_dir: Arc<RwLock<Option<PathBuf>>>,
    transfer_state: Arc<Mutex<TransferState>>,
    active_cancels: Arc<Mutex<Vec<Weak<AtomicBool>>>>,
    shutdown_tx: watch::Sender<bool>,
}

#[uniffi::export]
impl VeloxPhoneHostHandle {
    #[uniffi::constructor]
    pub fn start(
        bind_port: u16,
        width: u16,
        height: u16,
        fps: u8,
        require_pairing: bool,
        identity_dir: String,
        callback: Box<dyn PhoneHostCallback>,
    ) -> Result<Arc<Self>, FfiError> {
        let rt = shared_runtime()?;
        let identity = if identity_dir.trim().is_empty() {
            HostIdentity::generate(&["velox.local", "localhost"])
        } else {
            HostIdentity::load_or_generate(&PathBuf::from(identity_dir.trim()))
        }
        .map_err(|e| FfiError::HostError {
            detail: e.to_string(),
        })?;

        let bind_addr = SocketAddr::from(([0, 0, 0, 0], bind_port));
        let cfg = HostSessionConfig {
            host_platform: PlatformKind::Android,
            capabilities: DeviceCapabilities {
                supports_touch: true,
                supports_mouse_keyboard: false,
                supports_clipboard: true,
            },
            default_codec: CodecId::H264,
            width: width.clamp(320, 4096),
            height: height.clamp(320, 4096),
            fps: fps.clamp(15, 120),
            require_pairing_code: require_pairing,
        };

        let (server, mut events) = rt
            .block_on(async { QuicHostServer::bind(bind_addr, identity, cfg) })
            .map_err(|e| FfiError::HostError {
                detail: e.to_string(),
            })?;

        let server = Arc::new(server);
        let file_receive_dir: Arc<RwLock<Option<PathBuf>>> = Arc::new(RwLock::new(None));
        let transfer_state: Arc<Mutex<TransferState>> =
            Arc::new(Mutex::new(TransferState::default()));
        let active_cancels: Arc<Mutex<Vec<Weak<AtomicBool>>>> = Arc::new(Mutex::new(Vec::new()));

        let cb: Arc<dyn PhoneHostCallback> = Arc::from(callback);
        let (cb_tx, cb_rx) = sync_channel::<PhoneHostCallbackMsg>(CALLBACK_CHANNEL_CAP);

        std::thread::Builder::new()
            .name("velox-host-cb".to_owned())
            .spawn(move || {
                while let Ok(msg) = cb_rx.recv() {
                    match msg {
                        PhoneHostCallbackMsg::ClientConnected {
                            client_name,
                            client_platform,
                        } => cb.on_client_connected(client_name, client_platform),
                        PhoneHostCallbackMsg::RemoteInput(input) => cb.on_remote_input(input),
                        PhoneHostCallbackMsg::KeyframeRequested => cb.on_keyframe_requested(),
                        PhoneHostCallbackMsg::BitrateHint(target_kbps) => {
                            cb.on_bitrate_hint(target_kbps)
                        }
                        PhoneHostCallbackMsg::Clipboard(text) => cb.on_clipboard(text),
                        PhoneHostCallbackMsg::ClipboardImage {
                            width,
                            height,
                            png_bytes,
                        } => cb.on_clipboard_image(width, height, png_bytes),
                        PhoneHostCallbackMsg::FileReceived {
                            root_name,
                            saved_path,
                            files_count,
                        } => cb.on_file_received(root_name, saved_path, files_count),
                        PhoneHostCallbackMsg::ClientDisconnected(reason) => {
                            cb.on_client_disconnected(reason)
                        }
                    }
                }
            })
            .map_err(|e| {
                server.shutdown_nonblocking();
                FfiError::HostError {
                    detail: format!("failed to spawn host callback thread: {e}"),
                }
            })?;

        // Register Phone Host Ag-Sync handler scoped strictly to `file_receive_dir`
        // (never exposes `identity_dir` or private app storage). Dispatches `on_file_received`
        // exclusively onto the dedicated `velox-host-cb` OS thread.
        {
            let dir_slot = Arc::clone(&file_receive_dir);
            let state_slot = Arc::clone(&transfer_state);
            let cancels_slot = Arc::clone(&active_cancels);
            let cb_tx_file = cb_tx.clone();
            server.set_file_sync_handler(Some(Arc::new(move |send, recv| {
                let maybe_dir = dir_slot.read().ok().and_then(|g| g.clone());
                let state_prog = Arc::clone(&state_slot);
                let cb_tx_done = cb_tx_file.clone();
                let cancel_tok = Arc::new(AtomicBool::new(false));
                if let Ok(mut list) = cancels_slot.lock() {
                    list.retain(|w| w.strong_count() > 0);
                    list.push(Arc::downgrade(&cancel_tok));
                }
                Box::pin(async move {
                    let allowed_roots = maybe_dir.as_ref().map(|d| vec![d.clone()]);
                    let has_dir = maybe_dir.is_some();
                    let _ = handle_incoming_file_sync_stream(
                        send,
                        recv,
                        IncomingFileSyncConfig {
                            receive_dir: maybe_dir,
                            allow_push: has_dir,
                            allow_browse_and_pull: has_dir,
                            allowed_browse_roots: allowed_roots,
                            path_filter: None,
                            cancel: Some(cancel_tok),
                            on_progress: Some(Arc::new(move |p| {
                                update_tracked_progress(&state_prog, p);
                            })),
                            on_push_received: Some(Arc::new(move |res| {
                                let saved_path =
                                    res.saved_paths.first().cloned().unwrap_or_default();
                                send_reliable_phone_host_cb(
                                    &cb_tx_done,
                                    PhoneHostCallbackMsg::FileReceived {
                                        root_name: res.root_name,
                                        saved_path,
                                        files_count: res.files_count,
                                    },
                                );
                            })),
                            fs_scope: None,
                        },
                    )
                    .await;
                })
            })));
        }

        let (video_tx, mut video_rx) = mpsc::channel::<OutboundVideoFrame>(HOST_VIDEO_QUEUE_CAP);
        let (clipboard_tx, mut clipboard_rx) =
            mpsc::channel::<ClipboardPayload>(HOST_CLIPBOARD_QUEUE_CAP);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let srv_out = Arc::clone(&server);
        let mut sd_out = shutdown_rx.clone();
        rt.spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut sd_out) => break,
                    maybe_frame = video_rx.recv() => {
                        let Some(frame) = maybe_frame else { break; };
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_out) => break,
                            _ = srv_out.send_media_frame(
                                frame.frame_id,
                                frame.timestamp_us,
                                MediaKind::Video,
                                frame.codec,
                                frame.is_keyframe,
                                &frame.data,
                            ) => {}
                        }
                    }
                    maybe_clip = clipboard_rx.recv() => {
                        let Some(payload) = maybe_clip else { break; };
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_out) => break,
                            _ = srv_out.send_clipboard(payload) => {}
                        }
                    }
                }
            }
        });

        let mut sd_evt = shutdown_rx;
        rt.spawn(async move {
            loop {
                let ev = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_evt) => break,
                    maybe = events.recv() => {
                        let Some(ev) = maybe else { break; };
                        ev
                    }
                };
                match ev {
                    HostEvent::ClientConnected(info) => {
                        let msg = PhoneHostCallbackMsg::ClientConnected {
                            client_name: info.client_name,
                            client_platform: info.client_platform.into(),
                        };
                        if let Err(TrySendError::Full(unsent)) = cb_tx.try_send(msg) {
                            let tx = cb_tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let _ = tx.send(unsent);
                            });
                        }
                    }
                    HostEvent::Input(input) => {
                        let mapped = match input {
                            InputEvent::Touch {
                                pointer_id,
                                phase,
                                x_norm,
                                y_norm,
                            } => Some(FfiRemoteInput::Touch {
                                pointer_id,
                                phase: phase.into(),
                                x_norm,
                                y_norm,
                            }),
                            InputEvent::AndroidAction { action } => {
                                Some(FfiRemoteInput::AndroidAction {
                                    action: action.into(),
                                })
                            }
                            InputEvent::TextInput { text } => {
                                Some(FfiRemoteInput::TextInput { text })
                            }
                            InputEvent::MouseMoveAbs { x_norm, y_norm } => {
                                Some(FfiRemoteInput::MouseMoveAbs { x_norm, y_norm })
                            }
                            InputEvent::MouseButton { button, pressed } => {
                                let ffi_btn = match button {
                                    MouseButton::Left => FfiMouseButton::Left,
                                    MouseButton::Right => FfiMouseButton::Right,
                                    MouseButton::Middle => FfiMouseButton::Middle,
                                    MouseButton::Back => FfiMouseButton::Back,
                                    MouseButton::Forward => FfiMouseButton::Forward,
                                };
                                Some(FfiRemoteInput::MouseButton {
                                    button: ffi_btn,
                                    pressed,
                                })
                            }
                            InputEvent::MouseScroll { dx, dy } => {
                                Some(FfiRemoteInput::MouseScroll { dx, dy })
                            }
                            InputEvent::MouseMoveRel { .. }
                            | InputEvent::Key { .. }
                            | InputEvent::SystemCommand { .. } => None,
                        };
                        if let Some(m) = mapped {
                            let _ = cb_tx.try_send(PhoneHostCallbackMsg::RemoteInput(m));
                        }
                    }
                    HostEvent::KeyframeRequested => {
                        let _ = cb_tx.try_send(PhoneHostCallbackMsg::KeyframeRequested);
                    }
                    HostEvent::BitrateHint { target_kbps } => {
                        let _ = cb_tx.try_send(PhoneHostCallbackMsg::BitrateHint(target_kbps));
                    }
                    HostEvent::ClipboardReceived(payload) => match payload {
                        ClipboardPayload::Text { content, .. } => {
                            let _ = cb_tx.try_send(PhoneHostCallbackMsg::Clipboard(content));
                        }
                        ClipboardPayload::ImagePng {
                            width,
                            height,
                            png_bytes,
                            ..
                        } => {
                            send_reliable_phone_host_cb(
                                &cb_tx,
                                PhoneHostCallbackMsg::ClipboardImage {
                                    width,
                                    height,
                                    png_bytes,
                                },
                            );
                        }
                        ClipboardPayload::Files { .. } => {}
                    },
                    HostEvent::ClientDisconnected { reason } => {
                        let msg = PhoneHostCallbackMsg::ClientDisconnected(reason);
                        if let Err(TrySendError::Full(unsent)) = cb_tx.try_send(msg) {
                            let tx = cb_tx.clone();
                            tokio::task::spawn_blocking(move || {
                                let _ = tx.send(unsent);
                            });
                        }
                    }
                    HostEvent::SwitchDisplayRequested(_)
                    | HostEvent::ResolutionModeRequested(_)
                    | HostEvent::AudioMuteChanged(_) => {}
                }
            }
        });

        Ok(Arc::new(Self {
            server,
            video_tx,
            clipboard_tx,
            file_receive_dir,
            transfer_state,
            active_cancels,
            shutdown_tx,
        }))
    }

    pub fn local_port(&self) -> u16 {
        self.server.local_addr().port()
    }

    pub fn cert_sha256(&self) -> String {
        self.server.cert_sha256().to_owned()
    }

    pub fn pairing_code(&self) -> String {
        self.server.pairing_code().to_owned()
    }

    /// Sets or clears a permanent personal access key (4..=64 printable chars) accepted alongside
    /// the one-time pairing PIN so PCs/phones can connect unattended without reading a new PIN.
    pub fn set_access_key(&self, access_key: Option<String>) -> bool {
        self.server.set_persistent_access_key(access_key.as_deref())
    }

    pub fn pairing_uri(&self, advertised_host: String) -> Result<String, FfiError> {
        self.server
            .pairing_uri(advertised_host.trim())
            .map_err(|e| FfiError::HostError {
                detail: e.to_string(),
            })
    }

    pub fn push_video_frame(
        &self,
        frame_id: u32,
        timestamp_us: u32,
        codec: FfiCodec,
        is_keyframe: bool,
        data: Vec<u8>,
    ) -> bool {
        if *self.shutdown_tx.borrow() {
            return false;
        }
        self.video_tx
            .try_send(OutboundVideoFrame {
                frame_id,
                timestamp_us,
                codec: codec.into(),
                is_keyframe,
                data,
            })
            .is_ok()
    }

    pub fn send_clipboard(&self, text: String) {
        if *self.shutdown_tx.borrow() {
            return;
        }
        let hash = clipboard_hash(&text);
        let _ = self
            .clipboard_tx
            .try_send(ClipboardPayload::Text { hash, content: text });
    }

    pub fn send_clipboard_image(
        &self,
        width: u32,
        height: u32,
        png_bytes: Vec<u8>,
    ) -> Result<(), FfiError> {
        if *self.shutdown_tx.borrow() {
            return Err(FfiError::HostError {
                detail: "phone host is stopped".to_owned(),
            });
        }
        let mut payload = ClipboardPayload::ImagePng {
            hash: 0,
            width,
            height,
            png_bytes,
        };
        payload.validate().map_err(|e| FfiError::FileSyncError {
            detail: e.to_string(),
        })?;
        let computed = payload.content_hash();
        if let ClipboardPayload::ImagePng { ref mut hash, .. } = payload {
            *hash = computed;
        }
        self.clipboard_tx
            .try_send(payload)
            .map_err(|_| FfiError::HostError {
                detail: "clipboard channel busy or closed".to_owned(),
            })
    }

    /// Configures the directory on the phone used for receiving files from PC and serving
    /// `ListDir`/`PullStart` requests (strictly sandboxed inside this folder).
    pub fn set_file_receive_dir(&self, dir: String) {
        let trimmed = dir.trim();
        if let Ok(mut guard) = self.file_receive_dir.write() {
            if trimmed.is_empty() {
                *guard = None;
            } else {
                *guard = Some(PathBuf::from(trimmed));
            }
        }
    }

    pub fn cancel_file_transfer(&self) {
        if let Ok(mut list) = self.active_cancels.lock() {
            list.retain(|w| {
                if let Some(tok) = w.upgrade() {
                    tok.store(true, Ordering::Relaxed);
                    true
                } else {
                    false
                }
            });
        }
    }

    pub fn get_file_transfer_status(&self) -> FfiFileTransferStatus {
        self.transfer_state
            .lock()
            .map(|g| g.status.clone())
            .unwrap_or_else(|_| FfiFileTransferStatus::idle())
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
        self.server.shutdown_nonblocking();
    }
}

impl Drop for VeloxPhoneHostHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[uniffi::export]
pub fn core_version() -> String {
    CORE_VERSION.to_owned()
}

#[uniffi::export]
pub fn protocol_version() -> u16 {
    PROTOCOL_VERSION
}

#[uniffi::export]
pub fn max_datagram_payload() -> u16 {
    MAX_DATAGRAM_PAYLOAD as u16
}

#[uniffi::export]
pub fn default_port() -> u16 {
    DEFAULT_PORT
}

#[uniffi::export]
pub fn is_excluded_project_dir_ffi(name: String) -> bool {
    is_excluded_project_dir(&name)
}

#[uniffi::export]
pub fn parse_pairing_uri(uri: String) -> Result<FfiPairingInfo, FfiError> {
    let p = decode_pairing_uri(&uri).map_err(|e| FfiError::InvalidPairingUri {
        detail: e.to_string(),
    })?;
    Ok(FfiPairingInfo {
        host: p.host,
        port: p.port,
        cert_sha256: p.cert_sha256,
        pairing_code: p.pairing_code,
    })
}

#[uniffi::export]
pub fn derive_velox_id(cert_sha256: String) -> String {
    core_derive_velox_id(&cert_sha256)
}

#[uniffi::export]
pub fn generate_friend_secret_ffi() -> Result<String, FfiError> {
    generate_friend_secret().map_err(|e| FfiError::HostError {
        detail: e.to_string(),
    })
}

#[uniffi::export]
pub fn encode_friend_code_ffi(info: FfiFriendInfo) -> Result<String, FfiError> {
    let access = if info.access.trim().is_empty() {
        FriendAccess::AskApproval
    } else {
        FriendAccess::parse_str(&info.access).ok_or_else(|| FfiError::InvalidPairingUri {
            detail: format!("invalid friend access mode '{}'", info.access),
        })?
    };
    let entry = FriendEntry {
        velox_id: info.velox_id,
        name: info.name,
        cert_sha256: info.cert_sha256,
        friend_secret: info.friend_secret,
        access,
        os: info.os,
        port: info.port,
        lan_ip: info.lan_ip,
        public_endpoint: info.public_endpoint,
        tailscale_ip: info.tailscale_ip,
        signaling_server: info.signaling_server,
    };
    encode_friend_code(&entry).map_err(|e| FfiError::InvalidPairingUri {
        detail: e.to_string(),
    })
}

#[uniffi::export]
pub fn decode_friend_code_ffi(uri: String) -> Result<FfiFriendInfo, FfiError> {
    let entry = decode_friend_code(&uri).map_err(|e| FfiError::InvalidPairingUri {
        detail: e.to_string(),
    })?;
    Ok(FfiFriendInfo {
        velox_id: entry.velox_id,
        name: entry.name,
        cert_sha256: entry.cert_sha256,
        friend_secret: entry.friend_secret,
        access: entry.access.as_str().to_owned(),
        os: entry.os,
        port: entry.port,
        lan_ip: entry.lan_ip,
        public_endpoint: entry.public_endpoint,
        tailscale_ip: entry.tailscale_ip,
        signaling_server: entry.signaling_server,
    })
}

#[uniffi::export]
pub fn discover_public_endpoint_stun_ffi(timeout_ms: u32) -> Result<String, FfiError> {
    let clamped_ms = u64::from(timeout_ms.clamp(200, 15_000));
    let addr = discover_public_endpoint_stun(None, Duration::from_millis(clamped_ms)).map_err(
        |detail| FfiError::ConnectionFailed { detail },
    )?;
    Ok(addr.to_string())
}

#[uniffi::export]
pub fn lookup_peer_signaling_ffi(
    signaling_addr: String,
    self_id: String,
    target_peer_id: String,
    timeout_ms: u32,
) -> Result<String, FfiError> {
    let server_addr = resolve_host_port_addr(&signaling_addr, DEFAULT_SIGNALING_PORT)?;
    let self_id_clean = self_id.trim().to_owned();
    let target_clean = target_peer_id.trim().to_owned();
    validate_peer_id(&self_id_clean).map_err(|e| FfiError::InvalidAddress {
        detail: e.to_string(),
    })?;
    validate_peer_id(&target_clean).map_err(|e| FfiError::InvalidAddress {
        detail: e.to_string(),
    })?;

    let token = generate_auth_token().map_err(|e| FfiError::ConnectionFailed {
        detail: e.to_string(),
    })?;
    let total_ms = u64::from(timeout_ms.clamp(300, 15_000));
    let step_timeout = Duration::from_millis((total_ms / 2).max(150));
    let rt = shared_runtime()?;

    rt.block_on(async move {
        let bind_addr = if server_addr.is_ipv6() {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
        } else {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        };
        let socket = tokio::net::UdpSocket::bind(bind_addr)
            .await
            .map_err(|e| FfiError::ConnectionFailed {
                detail: format!("failed to bind signaling UDP socket: {e}"),
            })?;
        let local_port = socket.local_addr().map(|a| a.port()).unwrap_or(DEFAULT_PORT).max(1);
        let local_hint = if server_addr.is_ipv6() {
            SocketAddr::from((Ipv6Addr::LOCALHOST, local_port))
        } else {
            SocketAddr::from((Ipv4Addr::LOCALHOST, local_port))
        };

        register_peer(
            &socket,
            server_addr,
            &self_id_clean,
            local_hint,
            token,
            step_timeout,
        )
        .await
        .map_err(|e| FfiError::ConnectionFailed {
            detail: format!("signaling register failed: {e}"),
        })?;

        let candidates = punch_and_lookup_on_socket(
            &socket,
            server_addr,
            &self_id_clean,
            token,
            &target_clean,
            step_timeout,
        )
        .await
        .map_err(|e| FfiError::ConnectionFailed {
            detail: format!("signaling lookup failed: {e}"),
        })?;

        candidates
            .first()
            .map(ToString::to_string)
            .ok_or_else(|| FfiError::ConnectionFailed {
                detail: "signaling lookup returned no endpoints".to_owned(),
            })
    })
}

#[uniffi::export]
pub fn run_packetizer_self_test(payload_bytes: u32) -> ProbeReport {
    if payload_bytes == 0 || payload_bytes > MAX_SELF_TEST_BYTES {
        return ProbeReport {
            ok: false,
            fragment_count: 0,
            bytes_verified: 0,
            summary: format!("payload_bytes must be within 1..={MAX_SELF_TEST_BYTES}"),
        };
    }

    let len = payload_bytes as usize;
    let payload: Vec<u8> = (0..len)
        .map(|i| (i.wrapping_mul(37).wrapping_add(13) & 0xFF) as u8)
        .collect();

    let mut packets = match packetize_frame(
        SELF_TEST_FRAME_ID,
        SELF_TEST_TIMESTAMP_US,
        MediaKind::Video,
        CodecId::Hevc,
        true,
        &payload,
    ) {
        Ok(pkts) => pkts,
        Err(err) => {
            return ProbeReport {
                ok: false,
                fragment_count: 0,
                bytes_verified: 0,
                summary: format!("packetize failed: {err}"),
            };
        }
    };

    let Ok(fragment_count) = u32::try_from(packets.len()) else {
        return ProbeReport {
            ok: false,
            fragment_count: 0,
            bytes_verified: 0,
            summary: "fragment count overflow".to_owned(),
        };
    };
    packets.reverse();

    let mut reassembler = FrameReassembler::default();
    let mut assembled = None;
    for (idx, packet) in packets.iter().enumerate() {
        match reassembler.push_datagram(packet) {
            Ok(Some(frame)) => {
                if assembled.is_some() || idx + 1 != packets.len() {
                    return ProbeReport {
                        ok: false,
                        fragment_count,
                        bytes_verified: 0,
                        summary: "unexpected premature or duplicate frame assembly".to_owned(),
                    };
                }
                assembled = Some(frame);
            }
            Ok(None) => {}
            Err(err) => {
                return ProbeReport {
                    ok: false,
                    fragment_count,
                    bytes_verified: 0,
                    summary: format!("reassemble failed: {err}"),
                };
            }
        }
    }

    if reassembler.pending_count() != 0 || reassembler.buffered_bytes() != 0 {
        return ProbeReport {
            ok: false,
            fragment_count,
            bytes_verified: 0,
            summary: "reassembler leaked pending state after frame completion".to_owned(),
        };
    }

    match assembled {
        Some(frame)
            if frame.frame_id == SELF_TEST_FRAME_ID
                && frame.timestamp_us == SELF_TEST_TIMESTAMP_US
                && frame.media == MediaKind::Video
                && frame.codec == CodecId::Hevc
                && frame.is_keyframe
                && frame.payload == payload =>
        {
            ProbeReport {
                ok: true,
                fragment_count,
                bytes_verified: payload_bytes,
                summary: format!(
                    "Verified {payload_bytes} B across {fragment_count} out-of-order datagrams"
                ),
            }
        }
        Some(_) => ProbeReport {
            ok: false,
            fragment_count,
            bytes_verified: 0,
            summary: "frame metadata or payload mismatch after reassembly".to_owned(),
        },
        None => ProbeReport {
            ok: false,
            fragment_count,
            bytes_verified: 0,
            summary: "frame did not complete reassembly".to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_self_test_succeeds_and_validates_bounds() {
        let report = run_packetizer_self_test(65_536);
        assert!(report.ok);
        assert_eq!(report.bytes_verified, 65_536);
        assert!(report.fragment_count > 1);

        let single = run_packetizer_self_test(100);
        assert!(single.ok);
        assert_eq!(single.fragment_count, 1);

        let zero = run_packetizer_self_test(0);
        assert!(!zero.ok);

        let oversized = run_packetizer_self_test(MAX_SELF_TEST_BYTES + 1);
        assert!(!oversized.ok);
    }

    #[test]
    fn ffi_friend_helpers_roundtrip_and_validate() {
        let fp = "a1b2c3d4".to_owned() + &"f".repeat(56);
        let velox_id = derive_velox_id(fp.clone());
        assert_eq!(velox_id, "VLX-A1B2-C3D4");

        let secret = generate_friend_secret_ffi().expect("secret");
        assert_eq!(secret.len(), 19);

        let info = FfiFriendInfo {
            velox_id: velox_id.clone(),
            name: "Android Pixel 9".to_owned(),
            cert_sha256: fp,
            friend_secret: secret,
            access: "unattended".to_owned(),
            os: "android".to_owned(),
            port: 47984,
            lan_ip: Some("192.168.1.44".to_owned()),
            public_endpoint: Some("203.0.113.5:51234".to_owned()),
            tailscale_ip: None,
            signaling_server: Some("sig.velox.example:47985".to_owned()),
        };
        let uri = encode_friend_code_ffi(info.clone()).expect("encode ffi friend");
        let decoded = decode_friend_code_ffi(uri).expect("decode ffi friend");
        assert_eq!(decoded.velox_id, info.velox_id);
        assert_eq!(decoded.name, info.name);
        assert_eq!(decoded.cert_sha256, info.cert_sha256);
        assert_eq!(decoded.friend_secret, info.friend_secret);
        assert_eq!(decoded.access, "unattended");
        assert_eq!(decoded.lan_ip, info.lan_ip);
        assert_eq!(decoded.public_endpoint, info.public_endpoint);
        assert_eq!(decoded.signaling_server, info.signaling_server);

        let mut bad_access = info;
        bad_access.access = "superuser".to_owned();
        assert!(encode_friend_code_ffi(bad_access).is_err());
    }

    #[test]
    fn ffi_signaling_lookup_roundtrip_on_loopback() {
        let rt = shared_runtime().expect("runtime");
        let (server_addr, host_public_addr, shutdown_tx, server_task, _host_sock) =
            rt.block_on(async {
                let server = velox_signaling::SignalingServer::bind(
                    SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                    velox_signaling::SignalingServerConfig::default(),
                )
                .await
                .expect("bind signaling");
                let server_addr = server.local_addr();
                let (sd_tx, sd_rx) = watch::channel(false);
                let task = tokio::spawn(server.run(sd_rx));

                let host_sock = tokio::net::UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                    .await
                    .expect("host sock");
                let host_public = host_sock.local_addr().expect("host public");
                let host_tok = generate_auth_token().expect("host tok");
                register_peer(
                    &host_sock,
                    server_addr,
                    "VLX-HOST-0001",
                    SocketAddr::from((Ipv4Addr::new(192, 168, 1, 10), 47984)),
                    host_tok,
                    Duration::from_secs(2),
                )
                .await
                .expect("host registers");
                (server_addr, host_public, sd_tx, task, host_sock)
            });

        let resolved = lookup_peer_signaling_ffi(
            server_addr.to_string(),
            "VLX-PHONE-0002".to_owned(),
            "VLX-HOST-0001".to_owned(),
            2000,
        )
        .expect("ffi signaling lookup succeeds");
        assert_eq!(resolved, host_public_addr.to_string());

        let _ = shutdown_tx.send(true);
        let _ = rt.block_on(server_task);
    }

    struct NoopClientCallback;
    impl ClientSessionCallback for NoopClientCallback {
        fn on_video_frame(&self, _frame: FfiVideoFrame) {}
        fn on_audio_pcm(&self, _pcm_le_bytes: Vec<u8>, _sample_rate: u32, _channels: u8) {}
        fn on_clipboard(&self, _text: String) {}
        fn on_clipboard_image(&self, _width: u32, _height: u32, _png_bytes: Vec<u8>) {}
        fn on_file_received(&self, _root_name: String, _saved_path: String, _files_count: u32) {}
        fn on_stats(&self, _stats: FfiSessionStats) {}
        fn on_disconnected(&self, _reason: String) {}
    }

    #[test]
    fn ffi_connect_via_signaling_reuses_same_punched_socket_with_muxed_host() {
        let rt = shared_runtime().expect("runtime");
        let (server_addr, host_fp, host_server, mut host_events, shutdown_tx, sig_task) =
            rt.block_on(async {
                let sig = velox_signaling::SignalingServer::bind(
                    SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                    velox_signaling::SignalingServerConfig::default(),
                )
                .await
                .expect("bind signaling");
                let sig_addr = sig.local_addr();
                let (sd_tx, sd_rx) = watch::channel(false);
                let sig_task = tokio::spawn(sig.run(sd_rx));

                let identity =
                    HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
                let fp = identity.cert_sha256.clone();
                let (host, host_events) = QuicHostServer::bind(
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
                .expect("bind mux host");

                // Host registers with signaling over its EXACT QUIC UDP socket via VeloxMuxUdpSocket.
                host.set_signaling_peer(Some(sig_addr));
                let mut sig_rx = host.take_signaling_rx().expect("take sig rx");
                let host_tok = generate_auth_token().expect("host tok");
                let reg_pkt = velox_signaling::encode_signal(&velox_signaling::SignalMessage::Register {
                    peer_id: "VLX-MUX-HOST".to_owned(),
                    local_addr: host.local_addr(),
                    auth_token: host_tok,
                })
                .expect("encode register");
                host.send_raw_udp(sig_addr, &reg_pkt)
                    .expect("host sends register on QUIC socket");
                let (from, reply_bytes) =
                    tokio::time::timeout(Duration::from_secs(2), sig_rx.recv())
                        .await
                        .expect("host registered timeout")
                        .expect("host registered reply");
                assert_eq!(from, sig_addr);
                assert!(matches!(
                    velox_signaling::decode_signal(&reply_bytes),
                    Ok(velox_signaling::SignalMessage::Registered { .. })
                ));

                (sig_addr, fp, host, host_events, sd_tx, sig_task)
            });

        let client = VeloxClientHandle::connect_via_signaling(
            server_addr.to_string(),
            "VLX-ANDROID-01".to_owned(),
            "VLX-MUX-HOST".to_owned(),
            Some(host_fp),
            None,
            "Pixel-P2P".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Auto,
            1920,
            1080,
            60,
            Box::new(NoopClientCallback),
        )
        .expect("connect_via_signaling succeeds on punched socket");

        assert_eq!(client.welcome().width, 1920);
        client.send_ctrl_alt_del().expect("send ctrl-alt-del");
        client.switch_display(1).expect("switch_display");

        rt.block_on(async {
            host_server
                .send_display_list(
                    vec![
                        velox_core::protocol::DisplayInfo {
                            index: 0,
                            name: "Main".to_owned(),
                            width: 1920,
                            height: 1080,
                            is_primary: true,
                        },
                        velox_core::protocol::DisplayInfo {
                            index: 1,
                            name: "Second".to_owned(),
                            width: 2560,
                            height: 1440,
                            is_primary: false,
                        },
                    ],
                    1,
                )
                .await
                .expect("send display list");
            host_server
                .send_host_telemetry(900, 3100, 1, 2, true, true)
                .await
                .expect("send host telemetry");

            let mut got_cad = false;
            let mut got_switch = false;
            tokio::time::timeout(Duration::from_secs(2), async {
                while !(got_cad && got_switch) {
                    match host_events.recv().await {
                        Some(HostEvent::Input(InputEvent::SystemCommand {
                            command: SystemCommand::SendCtrlAltDel,
                        })) => got_cad = true,
                        Some(HostEvent::SwitchDisplayRequested(1)) => got_switch = true,
                        Some(_) => {}
                        None => break,
                    }
                }
            })
            .await
            .expect("host receives ctrl-alt-del and switch_display");
            assert!(got_cad && got_switch);

            tokio::time::timeout(Duration::from_secs(2), async {
                while client.get_displays().len() != 2
                    || client.get_host_telemetry().encode_us != 3100
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("ffi client caches displays and telemetry");
            assert_eq!(client.get_active_display(), 1);
            let tele = client.get_host_telemetry();
            assert_eq!(tele.capture_us, 900);
            assert_eq!(tele.encode_us, 3100);
            assert_eq!(tele.display_count, 2);
            assert!(tele.zero_copy && tele.fec_active);

            host_server.shutdown().await;
        });

        client.disconnect();
        let _ = shutdown_tx.send(true);
        let _ = rt.block_on(sig_task);
    }

    type RecordedImages = Arc<Mutex<Vec<(u32, u32, Vec<u8>)>>>;
    type RecordedFiles = Arc<Mutex<Vec<(String, String, u32)>>>;

    struct RecordingClientCallback {
        images: RecordedImages,
        files: RecordedFiles,
    }
    impl ClientSessionCallback for RecordingClientCallback {
        fn on_video_frame(&self, _frame: FfiVideoFrame) {}
        fn on_audio_pcm(&self, _pcm_le_bytes: Vec<u8>, _sample_rate: u32, _channels: u8) {}
        fn on_clipboard(&self, _text: String) {}
        fn on_clipboard_image(&self, width: u32, height: u32, png_bytes: Vec<u8>) {
            if let Ok(mut g) = self.images.lock() {
                g.push((width, height, png_bytes));
            }
        }
        fn on_file_received(&self, root_name: String, saved_path: String, files_count: u32) {
            if let Ok(mut g) = self.files.lock() {
                g.push((root_name, saved_path, files_count));
            }
        }
        fn on_stats(&self, _stats: FfiSessionStats) {}
        fn on_disconnected(&self, _reason: String) {}
    }

    struct RecordingPhoneHostCallback {
        images: RecordedImages,
        files: RecordedFiles,
    }
    impl PhoneHostCallback for RecordingPhoneHostCallback {
        fn on_client_connected(&self, _client_name: String, _client_platform: FfiPlatform) {}
        fn on_remote_input(&self, _input: FfiRemoteInput) {}
        fn on_keyframe_requested(&self) {}
        fn on_bitrate_hint(&self, _target_kbps: u32) {}
        fn on_clipboard(&self, _text: String) {}
        fn on_clipboard_image(&self, width: u32, height: u32, png_bytes: Vec<u8>) {
            if let Ok(mut g) = self.images.lock() {
                g.push((width, height, png_bytes));
            }
        }
        fn on_file_received(&self, root_name: String, saved_path: String, files_count: u32) {
            if let Ok(mut g) = self.files.lock() {
                g.push((root_name, saved_path, files_count));
            }
        }
        fn on_client_disconnected(&self, _reason: String) {}
    }

    #[test]
    fn ffi_ag_sync_and_rich_clipboard_end_to_end_between_client_and_phone_host() {
        let base = std::env::temp_dir().join(format!(
            "velox_ffi_sync_test_{}_{}",
            std::process::id(),
            generate_transfer_id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let host_rx_dir = base.join("phone_rx");
        let client_pull_dir = base.join("client_pull");
        let proj_src = base.join("src_proj/AndroidApp");
        std::fs::create_dir_all(&host_rx_dir).expect("host rx");
        std::fs::create_dir_all(&client_pull_dir).expect("client pull");
        std::fs::create_dir_all(proj_src.join("src")).expect("src");
        std::fs::create_dir_all(proj_src.join("node_modules/a")).expect("nm");
        std::fs::write(proj_src.join("src/app.kt"), b"fun main() {}").expect("app.kt");
        std::fs::write(proj_src.join(".env"), b"API=123").expect(".env");
        std::fs::write(proj_src.join("node_modules/a/skip.js"), b"skip").expect("skip");

        let host_images: RecordedImages = Arc::new(Mutex::new(Vec::new()));
        let host_files: RecordedFiles = Arc::new(Mutex::new(Vec::new()));
        let host = VeloxPhoneHostHandle::start(
            0,
            1080,
            2400,
            60,
            false,
            String::new(),
            Box::new(RecordingPhoneHostCallback {
                images: Arc::clone(&host_images),
                files: Arc::clone(&host_files),
            }),
        )
        .expect("start phone host");
        host.set_file_receive_dir(host_rx_dir.to_string_lossy().into_owned());

        let images = Arc::new(Mutex::new(Vec::new()));
        let files = Arc::new(Mutex::new(Vec::new()));
        let client = VeloxClientHandle::connect(
            "127.0.0.1".to_owned(),
            host.local_port(),
            Some(host.cert_sha256()),
            None,
            "FFI-Tester".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Auto,
            Box::new(RecordingClientCallback {
                images: Arc::clone(&images),
                files: Arc::clone(&files),
            }),
        )
        .expect("connect ffi client");

        // 0. Fail-closed check: pushing Host -> Client while client `file_receive_dir` is unset
        // must fail cleanly with "file receive directory not configured" instead of writing temp_dir.
        let rt = shared_runtime().expect("rt");
        let probe_file = base.join("unconfigured_push.txt");
        std::fs::write(&probe_file, b"nope").expect("probe");
        let probe_bundle = scan_paths_for_transfer(std::slice::from_ref(&probe_file), false)
            .expect("scan probe");
        let fail_closed_res = rt.block_on(async {
            let (s, r) = host
                .server
                .open_file_transfer_stream()
                .await
                .expect("open host->client stream");
            send_push_stream(s, r, generate_transfer_id(), &probe_bundle, false, false, None, None)
                .await
        });
        assert!(
            fail_closed_res
                .as_ref()
                .err()
                .is_some_and(|e| e.to_string().contains("file receive directory not configured")),
            "expected fail-closed error on unconfigured client receive_dir, got: {fail_closed_res:?}"
        );

        // 1. send_paths with smart_exclude = true
        assert!(is_excluded_project_dir_ffi("node_modules".to_owned()));
        assert!(!is_excluded_project_dir_ffi(".git".to_owned()));
        let tid = client
            .send_paths(
                vec![proj_src.to_string_lossy().into_owned()],
                String::new(),
                true,
            )
            .expect("send_paths");
        assert!(tid > 0);

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let st = client.get_file_transfer_status();
            if st.transfer_id == tid && st.finished {
                assert!(st.success, "send_paths failed: {:?}", st.error);
                assert_eq!(st.excluded_dirs, 1);
                break;
            }
            assert!(Instant::now() < deadline, "send_paths timed out");
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(host_rx_dir.join("AndroidApp/src/app.kt").is_file());
        assert!(host_rx_dir.join("AndroidApp/.env").is_file());
        assert!(!host_rx_dir.join("AndroidApp/node_modules").exists());

        // 2. send_staged_entries (Android SAF style)
        let staged_file = base.join("cache_blob_1.tmp");
        std::fs::write(&staged_file, b"staged payload bytes").expect("write staged");
        let tid2 = client
            .send_staged_entries(
                "SafBundle".to_owned(),
                true,
                true,
                2,
                vec![FfiUploadEntry {
                    local_path: staged_file.to_string_lossy().into_owned(),
                    rel_path: "nested/hello.txt".to_owned(),
                }],
            )
            .expect("send_staged_entries");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let st = client.get_file_transfer_status();
            if st.transfer_id == tid2 && st.finished {
                assert!(st.success, "send_staged_entries failed: {:?}", st.error);
                break;
            }
            assert!(Instant::now() < deadline, "send_staged_entries timed out");
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            std::fs::read(host_rx_dir.join("SafBundle/nested/hello.txt")).expect("read staged"),
            b"staged payload bytes"
        );

        // 3. list_remote_dir + pull_remote_path
        let listing = client
            .list_remote_dir(host_rx_dir.to_string_lossy().into_owned())
            .expect("list_remote_dir");
        assert!(listing.error.is_none());
        assert!(listing.entries.iter().any(|e| e.name == "SafBundle" && e.is_dir));

        let tid3 = client
            .pull_remote_path(
                host_rx_dir.join("SafBundle").to_string_lossy().into_owned(),
                client_pull_dir.to_string_lossy().into_owned(),
                true,
            )
            .expect("pull_remote_path");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let st = client.get_file_transfer_status();
            if st.transfer_id == tid3 && st.finished {
                assert!(st.success, "pull_remote_path failed: {:?}", st.error);
                break;
            }
            assert!(Instant::now() < deadline, "pull_remote_path timed out");
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            std::fs::read(client_pull_dir.join("SafBundle/nested/hello.txt")).expect("pulled"),
            b"staged payload bytes"
        );

        // 4. Rich Clipboard Image from Phone Host -> Client callback + Client -> Phone Host validation
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0x42; 512]);
        assert!(client.send_clipboard_image(10, 10, b"bad".to_vec()).is_err());
        client
            .send_clipboard_image(64, 64, png.clone())
            .expect("client send png");
        host.send_clipboard_image(320, 240, png.clone())
            .expect("host send png");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let got_img = !images.lock().expect("lock").is_empty();
            let got_file = !files.lock().expect("lock").is_empty();
            let host_got_img = !host_images.lock().expect("lock").is_empty();
            let host_got_files = host_files.lock().expect("lock").len() >= 2;
            if got_img && got_file && host_got_img && host_got_files {
                break;
            }
            assert!(Instant::now() < deadline, "callbacks timed out");
            std::thread::sleep(Duration::from_millis(15));
        }
        let rec_imgs = images.lock().expect("lock");
        assert_eq!(rec_imgs[0], (320, 240, png.clone()));
        let rec_files = files.lock().expect("lock");
        assert_eq!(rec_files[0].0, "SafBundle");
        assert_eq!(rec_files[0].2, 1);

        let rec_host_imgs = host_images.lock().expect("lock");
        assert_eq!(rec_host_imgs[0], (64, 64, png));
        let rec_host_files = host_files.lock().expect("lock");
        assert!(rec_host_files.iter().any(|f| f.0 == "AndroidApp" && f.2 == 2));
        assert!(rec_host_files.iter().any(|f| f.0 == "SafBundle" && f.2 == 1));

        client.disconnect();
        host.stop();
        let _ = std::fs::remove_dir_all(&base);
    }
}
