use std::collections::{HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use velox_core::abr::QualityProfile;
use velox_core::audio::{
    clipboard_hash, OpusAudioDecoder, OpusMonoEncoder, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE,
    MIC_DEFAULT_BITRATE_BPS, MIC_FRAME_PCM_LE_BYTES,
};
use velox_core::clipboard_history::{
    build_aether_clipboard_payload, sanitize_clipboard_source_device,
};
use velox_core::cloud_signaling::{
    decrypt_with_inbox_privkey, decrypt_with_shared_secret, decrypt_wol_relay_payload,
    derive_mutual_security_code, encrypt_to_inbox_pubkey, encrypt_with_shared_secret,
    encrypt_wol_relay_payload, generate_inbox_keypair, generate_owner_token, hash_connect_code,
    normalize_access_code, validate_punch_target_addr, CloudWolRelayPayload,
    DEFAULT_CLOUD_SIGNALING_URL,
};
use velox_core::file_sync::{
    generate_transfer_id, handle_incoming_file_sync_stream, is_excluded_project_dir,
    request_list_dir, request_pull_stream, request_pull_stream_legacy, sanitize_rel_path,
    scan_paths_for_transfer, send_push_stream, send_push_stream_legacy, validate_single_name,
    FileSyncError, FileTransferCancelToken, FileTransferDirection, FileTransferProgress,
    IncomingFileSyncConfig, ScannedBundle, ScannedFile, MAX_TRANSFER_FILES,
    MAX_TRANSFER_TOTAL_BYTES,
};
use velox_core::friends::{
    decode_friend_code, derive_security_check_code, derive_velox_id as core_derive_velox_id,
    encode_friend_code, format_user_tag, generate_friend_secret, generate_unique_discriminator,
    parse_user_tag, sanitize_username, validate_username, FriendAccess, FriendEntry,
};
use velox_core::mdns::{build_mdns_query_packet, parse_mdns_packet, MdnsPacket};
use velox_core::nat::{
    discover_public_endpoint_stun, discover_public_ipv6_endpoint_stun,
    probe_nat_behavior_on_socket, punch_neighbor_targets, NatBehavior, DEFAULT_STUN_SERVERS,
};
use velox_core::packetizer::{packetize_frame, FrameReassembler};
use velox_core::protocol::{
    validate_safe_http_url, AetherCallControlAction, AetherCallState, AetherClipboardPayload,
    AetherCompanionPacket, AetherCompanionPayload, AetherContactEntry, AetherDeviceTelemetry,
    AetherDriveEntry, AetherDropKind, AetherDropMessage, AetherFileTransferAction,
    AetherFileTransferControl, AetherMediaControl, AetherMediaPlaybackState, AetherNetworkKind,
    AetherNotificationAction, AetherNotificationBridge, AetherPhoneAction, AetherPhoneAppEntry,
    AetherPhoneControl, AetherPhoneData, AetherPhoneDataPayload, AetherPhotoItem,
    AetherRemoteCaptureMode, AetherRemoteInputControl, AetherRemoteInputMode, AetherRezumeHandoff,
    AetherRezumeKind, AetherRingerMode, AetherSmsMessage, AetherSmsThread, AndroidAction,
    ChromaMode, ClipboardPayload, CodecId, ControlMessage, CursorShapeData, DeviceCapabilities,
    GamepadState, InputEvent, MediaKind, MouseButton, PlatformKind, RemoteMediaAction,
    RemotePowerAction, SystemCommand, TouchPhase, AETHER_CONTROL_SCHEMA_VERSION,
    HOST_VOLUME_KEEP_LEVEL,
};
use velox_core::velox_drive::{
    compute_drive_sync_plan, scan_drive_directory, validate_drive_rel_path, DriveSyncPlan,
};
use velox_core::qr::parse_velox_qr_uri;
use velox_core::security::{
    constant_time_eq, decode_pairing_uri, parse_extended_pairing_uri, HostIdentity,
};
use velox_core::settings::sanitize_device_name;
use velox_core::transport::{
    derive_relay_session_token, generate_relay_session_token, is_trusted_local_or_tailscale_ip,
    ClientEvent, FriendRequestDecision, HostAuthDecision, HostEvent, HostSessionConfig,
    OutgoingFriendRequest, QuicClientSession, QuicHostServer, RELAY_TOKEN_LEN,
};
use velox_core::wol::{
    normalize_mac_address, send_wake_on_lan, send_wake_on_lan_on_interfaces, WolLanInterface,
};
use velox_core::{CORE_VERSION, DEFAULT_PORT, MAX_DATAGRAM_PAYLOAD, PROTOCOL_VERSION};
use velox_signaling::client::{lookup_peer_by_tag, punch_and_lookup_by_tag_on_socket};
use velox_signaling::protocol::validate_user_tag as validate_signaling_user_tag;
use velox_signaling::{
    generate_auth_token, punch_and_lookup_on_socket, register_peer, validate_peer_id,
    DEFAULT_RELAY_PORT, DEFAULT_SIGNALING_PORT,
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

#[derive(Clone)]
struct HostWolInfoPayload {
    mac_address: String,
    lan_ip: Option<String>,
}

type HostWolInfoSlot = Arc<Mutex<CallbackSlot<HostWolInfoPayload, dyn HostWolInfoCallback>>>;

const MAX_COMPANION_V3_UNSEEN_QUEUE: usize = 32;

struct QueuedCallbackSlot<T, C: ?Sized> {
    callback: Option<Arc<C>>,
    unseen_queue: VecDeque<T>,
}

impl<T, C: ?Sized> QueuedCallbackSlot<T, C> {
    fn new() -> Self {
        Self {
            callback: None,
            unseen_queue: VecDeque::new(),
        }
    }

    fn push_or_has_callback(&mut self, item: &T) -> bool
    where
        T: Clone,
    {
        if self.callback.is_some() {
            true
        } else {
            if self.unseen_queue.len() >= MAX_COMPANION_V3_UNSEEN_QUEUE {
                self.unseen_queue.pop_front();
            }
            self.unseen_queue.push_back(item.clone());
            false
        }
    }

    fn clear(&mut self) {
        self.callback = None;
        self.unseen_queue.clear();
    }
}

type NotificationV2Slot =
    Arc<Mutex<QueuedCallbackSlot<FfiAetherNotificationBridge, dyn NotificationV2Callback>>>;
type PhoneControlV2Slot =
    Arc<Mutex<QueuedCallbackSlot<FfiAetherPhoneControl, dyn PhoneControlV2Callback>>>;
type PhoneDataV2Slot = Arc<Mutex<QueuedCallbackSlot<FfiAetherPhoneData, dyn PhoneDataV2Callback>>>;
type CompanionV3Slot =
    Arc<Mutex<QueuedCallbackSlot<FfiAetherCompanionPacket, dyn CompanionV3Callback>>>;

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
    GamepadRumble(FfiGamepadRumble),
    CursorShape(FfiCursorShape),
    LaserPing(FfiLaserPing),
    ClipboardV2(FfiAetherClipboard),
    MediaControlV2(FfiAetherMediaControl),
    FileTransferV2(FfiAetherFileTransferControl),
    TelemetryV2(FfiAetherDeviceTelemetry),
    RemoteInputV2(FfiAetherRemoteInputControl),
    RezumeV2(FfiAetherRezumeHandoff),
    NotificationV2(FfiAetherNotificationBridge),
    DropV2(FfiAetherDropMessage),
    PhoneControlV2(FfiAetherPhoneControl),
    PhoneDataV2(FfiAetherPhoneData),
    HostWolInfo {
        mac_address: String,
        lan_ip: Option<String>,
    },
    CompanionV3(FfiAetherCompanionPacket),
    Disconnected(String),
}

struct CallbackSlot<T, C: ?Sized> {
    callback: Option<Arc<C>>,
    latest: Option<T>,
    unseen: bool,
    dedup_key: Option<(String, u64)>,
}

impl<T, C: ?Sized> CallbackSlot<T, C> {
    fn new() -> Self {
        Self {
            callback: None,
            latest: None,
            unseen: false,
            dedup_key: None,
        }
    }

    fn clear(&mut self) {
        self.callback = None;
        self.latest = None;
        self.unseen = false;
        self.dedup_key = None;
    }
}

fn merge_media_control_v2(
    prev: Option<&FfiAetherMediaControl>,
    next: &FfiAetherMediaControl,
) -> FfiAetherMediaControl {
    match prev {
        Some(p) => {
            // Authoritative host state snapshots (`command == None`) define the current
            // playback_state directly: `None` clears any previously playing track when the
            // media player stops or closes on the PC.
            let playback_state = if next.command.is_none() {
                next.playback_state.clone()
            } else {
                next.playback_state
                    .clone()
                    .or_else(|| p.playback_state.clone())
            };
            FfiAetherMediaControl {
                command: next.command.or(p.command),
                volume_percent: next.volume_percent.or(p.volume_percent),
                muted: next.muted.or(p.muted),
                playback_state,
            }
        }
        None => next.clone(),
    }
}

fn send_to_client_cb_blocking_fallback(
    cb_tx: &SyncSender<ClientCallbackMsg>,
    msg: ClientCallbackMsg,
) {
    if let Err(TrySendError::Full(unsent)) = cb_tx.try_send(msg) {
        if let Ok(rt) = shared_runtime() {
            let tx = cb_tx.clone();
            rt.spawn_blocking(move || {
                let _ = tx.send(unsent);
            });
        }
    }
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
    #[error("crypto error: {detail}")]
    CryptoError { detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiCodec {
    H264,
    Hevc,
    Av1,
}

impl From<FfiCodec> for CodecId {
    fn from(value: FfiCodec) -> Self {
        match value {
            FfiCodec::H264 => CodecId::H264,
            FfiCodec::Hevc => CodecId::Hevc,
            FfiCodec::Av1 => CodecId::Av1,
        }
    }
}

impl From<CodecId> for FfiCodec {
    fn from(value: CodecId) -> Self {
        match value {
            CodecId::Hevc => FfiCodec::Hevc,
            CodecId::Av1 => FfiCodec::Av1,
            CodecId::H264 | CodecId::Opus => FfiCodec::H264,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiChromaMode {
    Standard420,
    Sharp444,
}

impl From<FfiChromaMode> for ChromaMode {
    fn from(value: FfiChromaMode) -> Self {
        match value {
            FfiChromaMode::Standard420 => ChromaMode::Standard420,
            FfiChromaMode::Sharp444 => ChromaMode::Sharp444,
        }
    }
}

impl From<ChromaMode> for FfiChromaMode {
    fn from(value: ChromaMode) -> Self {
        match value {
            ChromaMode::Standard420 => FfiChromaMode::Standard420,
            ChromaMode::Sharp444 => FfiChromaMode::Sharp444,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiGamepadState {
    pub controller_idx: u8,
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

impl From<FfiGamepadState> for GamepadState {
    fn from(value: FfiGamepadState) -> Self {
        Self {
            controller_idx: value.controller_idx,
            buttons: value.buttons,
            left_trigger: value.left_trigger,
            right_trigger: value.right_trigger,
            thumb_lx: value.thumb_lx,
            thumb_ly: value.thumb_ly,
            thumb_rx: value.thumb_rx,
            thumb_ry: value.thumb_ry,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiGamepadRumble {
    pub controller_idx: u8,
    pub large_motor: u8,
    pub small_motor: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiCursorShape {
    pub visible: bool,
    pub width: u16,
    pub height: u16,
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    pub shape_hash: u64,
    pub rgba: Vec<u8>,
}

impl From<CursorShapeData> for FfiCursorShape {
    fn from(value: CursorShapeData) -> Self {
        Self {
            visible: value.visible,
            width: value.width,
            height: value.height,
            hotspot_x: value.hotspot_x,
            hotspot_y: value.hotspot_y,
            shape_hash: value.shape_hash,
            rgba: value.rgba,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiLaserPing {
    pub x_norm: u16,
    pub y_norm: u16,
    pub color_idx: u8,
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
    Ultra120,
}

impl From<FfiQualityProfile> for QualityProfile {
    fn from(value: FfiQualityProfile) -> Self {
        match value {
            FfiQualityProfile::Auto => Self::Auto,
            FfiQualityProfile::CellularLow => Self::CellularLow,
            FfiQualityProfile::Balanced => Self::Balanced,
            FfiQualityProfile::LanUltra => Self::LanUltra,
            FfiQualityProfile::Ultra120 => Self::Ultra120,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiRemotePowerAction {
    Lock,
    Sleep,
}

impl From<FfiRemotePowerAction> for RemotePowerAction {
    fn from(value: FfiRemotePowerAction) -> Self {
        match value {
            FfiRemotePowerAction::Lock => Self::Lock,
            FfiRemotePowerAction::Sleep => Self::Sleep,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiRemoteMediaAction {
    PlayPause,
    NextTrack,
    PrevTrack,
    Stop,
    VolumeUp,
    VolumeDown,
}

impl From<FfiRemoteMediaAction> for RemoteMediaAction {
    fn from(value: FfiRemoteMediaAction) -> Self {
        match value {
            FfiRemoteMediaAction::PlayPause => Self::PlayPause,
            FfiRemoteMediaAction::NextTrack => Self::NextTrack,
            FfiRemoteMediaAction::PrevTrack => Self::PrevTrack,
            FfiRemoteMediaAction::Stop => Self::Stop,
            FfiRemoteMediaAction::VolumeUp => Self::VolumeUp,
            FfiRemoteMediaAction::VolumeDown => Self::VolumeDown,
        }
    }
}

impl From<RemoteMediaAction> for FfiRemoteMediaAction {
    fn from(value: RemoteMediaAction) -> Self {
        match value {
            RemoteMediaAction::PlayPause => Self::PlayPause,
            RemoteMediaAction::NextTrack => Self::NextTrack,
            RemoteMediaAction::PrevTrack => Self::PrevTrack,
            RemoteMediaAction::Stop => Self::Stop,
            RemoteMediaAction::VolumeUp => Self::VolumeUp,
            RemoteMediaAction::VolumeDown => Self::VolumeDown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherClipboard {
    pub entry_id: String,
    pub mime: String,
    pub content_utf8: String,
    pub sha256_hex: String,
    pub source_device: String,
    pub timestamp_ms: u64,
    pub sensitive_redacted: bool,
}

impl From<AetherClipboardPayload> for FfiAetherClipboard {
    fn from(value: AetherClipboardPayload) -> Self {
        Self {
            entry_id: value.entry_id,
            mime: value.mime,
            content_utf8: value.content_utf8,
            sha256_hex: value.sha256_hex,
            source_device: sanitize_clipboard_source_device(&value.source_device),
            timestamp_ms: value.timestamp_ms,
            sensitive_redacted: value.sensitive_redacted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherMediaPlaybackState {
    pub is_playing: bool,
    pub title: String,
    pub artist: String,
    pub position_ms: u64,
    pub duration_ms: u64,
}

impl From<AetherMediaPlaybackState> for FfiAetherMediaPlaybackState {
    fn from(value: AetherMediaPlaybackState) -> Self {
        Self {
            is_playing: value.is_playing,
            title: value.title,
            artist: value.artist,
            position_ms: value.position_ms,
            duration_ms: value.duration_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherMediaControl {
    pub command: Option<FfiRemoteMediaAction>,
    pub volume_percent: Option<u8>,
    pub muted: Option<bool>,
    pub playback_state: Option<FfiAetherMediaPlaybackState>,
}

impl From<AetherMediaControl> for FfiAetherMediaControl {
    fn from(value: AetherMediaControl) -> Self {
        Self {
            command: value.command.map(Into::into),
            volume_percent: value.volume_percent,
            muted: value.muted,
            playback_state: value.playback_state.map(Into::into),
        }
    }
}

fn aether_file_transfer_action_str(action: AetherFileTransferAction) -> &'static str {
    match action {
        AetherFileTransferAction::Offer => "offer",
        AetherFileTransferAction::Accept => "accept",
        AetherFileTransferAction::Reject => "reject",
        AetherFileTransferAction::Pause => "pause",
        AetherFileTransferAction::Resume => "resume",
        AetherFileTransferAction::Cancel => "cancel",
        AetherFileTransferAction::Progress => "progress",
        AetherFileTransferAction::Completed => "completed",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherFileTransferControl {
    pub transfer_id: String,
    pub action: String,
    pub root_name: String,
    pub total_files: u32,
    pub total_bytes: u64,
    pub transferred_bytes: u64,
    pub sha256_hex: Option<String>,
}

impl From<AetherFileTransferControl> for FfiAetherFileTransferControl {
    fn from(value: AetherFileTransferControl) -> Self {
        Self {
            transfer_id: value.transfer_id,
            action: aether_file_transfer_action_str(value.action).to_owned(),
            root_name: value.root_name,
            total_files: value.total_files,
            total_bytes: value.total_bytes,
            transferred_bytes: value.transferred_bytes,
            sha256_hex: value.sha256_hex,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherNetworkKind {
    Unknown,
    Lan,
    Wifi,
    Cellular,
    Tailscale,
    Relay,
}

impl From<AetherNetworkKind> for FfiAetherNetworkKind {
    fn from(value: AetherNetworkKind) -> Self {
        match value {
            AetherNetworkKind::Unknown => Self::Unknown,
            AetherNetworkKind::Lan => Self::Lan,
            AetherNetworkKind::Wifi => Self::Wifi,
            AetherNetworkKind::Cellular => Self::Cellular,
            AetherNetworkKind::Tailscale => Self::Tailscale,
            AetherNetworkKind::Relay => Self::Relay,
        }
    }
}

impl From<FfiAetherNetworkKind> for AetherNetworkKind {
    fn from(value: FfiAetherNetworkKind) -> Self {
        match value {
            FfiAetherNetworkKind::Unknown => Self::Unknown,
            FfiAetherNetworkKind::Lan => Self::Lan,
            FfiAetherNetworkKind::Wifi => Self::Wifi,
            FfiAetherNetworkKind::Cellular => Self::Cellular,
            FfiAetherNetworkKind::Tailscale => Self::Tailscale,
            FfiAetherNetworkKind::Relay => Self::Relay,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherDeviceTelemetry {
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub rtt_ms: Option<u16>,
    pub network_kind: FfiAetherNetworkKind,
    pub cpu_pct: Option<u8>,
    pub gpu_pct: Option<u8>,
    pub wol_capable: bool,
}

impl From<AetherDeviceTelemetry> for FfiAetherDeviceTelemetry {
    fn from(value: AetherDeviceTelemetry) -> Self {
        Self {
            battery_pct: value.battery_pct,
            charging: value.charging,
            rtt_ms: value.rtt_ms,
            network_kind: value.network_kind.into(),
            cpu_pct: value.cpu_pct,
            gpu_pct: value.gpu_pct,
            wol_capable: value.wol_capable,
        }
    }
}

impl From<FfiAetherDeviceTelemetry> for AetherDeviceTelemetry {
    fn from(value: FfiAetherDeviceTelemetry) -> Self {
        Self {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            battery_pct: value.battery_pct,
            charging: value.charging,
            rtt_ms: value.rtt_ms,
            network_kind: value.network_kind.into(),
            cpu_pct: value.cpu_pct,
            gpu_pct: value.gpu_pct,
            wol_capable: value.wol_capable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherRemoteInputMode {
    FullStream,
    TouchpadOnly,
    RemoteMedia,
    GamepadOnly,
}

impl From<AetherRemoteInputMode> for FfiAetherRemoteInputMode {
    fn from(value: AetherRemoteInputMode) -> Self {
        match value {
            AetherRemoteInputMode::FullStream => Self::FullStream,
            AetherRemoteInputMode::TouchpadOnly => Self::TouchpadOnly,
            AetherRemoteInputMode::RemoteMedia => Self::RemoteMedia,
            AetherRemoteInputMode::GamepadOnly => Self::GamepadOnly,
        }
    }
}

impl From<FfiAetherRemoteInputMode> for AetherRemoteInputMode {
    fn from(value: FfiAetherRemoteInputMode) -> Self {
        match value {
            FfiAetherRemoteInputMode::FullStream => Self::FullStream,
            FfiAetherRemoteInputMode::TouchpadOnly => Self::TouchpadOnly,
            FfiAetherRemoteInputMode::RemoteMedia => Self::RemoteMedia,
            FfiAetherRemoteInputMode::GamepadOnly => Self::GamepadOnly,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherRemoteInputControl {
    pub mode: FfiAetherRemoteInputMode,
    pub video_enabled: bool,
    pub haptics_enabled: bool,
}

impl From<AetherRemoteInputControl> for FfiAetherRemoteInputControl {
    fn from(value: AetherRemoteInputControl) -> Self {
        Self {
            mode: value.mode.into(),
            video_enabled: value.video_enabled,
            haptics_enabled: value.haptics_enabled,
        }
    }
}

impl From<FfiAetherRemoteInputControl> for AetherRemoteInputControl {
    fn from(value: FfiAetherRemoteInputControl) -> Self {
        Self {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            mode: value.mode.into(),
            video_enabled: value.video_enabled,
            haptics_enabled: value.haptics_enabled,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherRezumeKind {
    Url,
    MediaTimestamp,
    TextNote,
    FilePath,
}

impl From<AetherRezumeKind> for FfiAetherRezumeKind {
    fn from(value: AetherRezumeKind) -> Self {
        match value {
            AetherRezumeKind::Url => Self::Url,
            AetherRezumeKind::MediaTimestamp => Self::MediaTimestamp,
            AetherRezumeKind::TextNote => Self::TextNote,
            AetherRezumeKind::FilePath => Self::FilePath,
        }
    }
}

impl From<FfiAetherRezumeKind> for AetherRezumeKind {
    fn from(value: FfiAetherRezumeKind) -> Self {
        match value {
            FfiAetherRezumeKind::Url => Self::Url,
            FfiAetherRezumeKind::MediaTimestamp => Self::MediaTimestamp,
            FfiAetherRezumeKind::TextNote => Self::TextNote,
            FfiAetherRezumeKind::FilePath => Self::FilePath,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherRezumeHandoff {
    pub handoff_id: String,
    pub kind: FfiAetherRezumeKind,
    pub title: String,
    pub payload: String,
    pub position_secs: Option<u32>,
    pub source_device: String,
}

impl From<AetherRezumeHandoff> for FfiAetherRezumeHandoff {
    fn from(value: AetherRezumeHandoff) -> Self {
        Self {
            handoff_id: value.handoff_id,
            kind: value.kind.into(),
            title: value.title,
            payload: value.payload,
            position_secs: value.position_secs,
            source_device: value.source_device,
        }
    }
}

impl From<FfiAetherRezumeHandoff> for AetherRezumeHandoff {
    fn from(value: FfiAetherRezumeHandoff) -> Self {
        Self {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            handoff_id: value.handoff_id,
            kind: value.kind.into(),
            title: value.title,
            payload: value.payload,
            position_secs: value.position_secs,
            source_device: value.source_device,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherNotificationAction {
    Posted,
    Updated,
    Dismissed,
    QuickReply,
}

impl From<AetherNotificationAction> for FfiAetherNotificationAction {
    fn from(value: AetherNotificationAction) -> Self {
        match value {
            AetherNotificationAction::Posted => Self::Posted,
            AetherNotificationAction::Updated => Self::Updated,
            AetherNotificationAction::Dismissed => Self::Dismissed,
            AetherNotificationAction::QuickReply => Self::QuickReply,
        }
    }
}

impl From<FfiAetherNotificationAction> for AetherNotificationAction {
    fn from(value: FfiAetherNotificationAction) -> Self {
        match value {
            FfiAetherNotificationAction::Posted => Self::Posted,
            FfiAetherNotificationAction::Updated => Self::Updated,
            FfiAetherNotificationAction::Dismissed => Self::Dismissed,
            FfiAetherNotificationAction::QuickReply => Self::QuickReply,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherNotificationBridge {
    pub notification_id: String,
    pub action: FfiAetherNotificationAction,
    pub app_name: String,
    pub package_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub reply_text: Option<String>,
}

impl From<AetherNotificationBridge> for FfiAetherNotificationBridge {
    fn from(value: AetherNotificationBridge) -> Self {
        Self {
            notification_id: value.notification_id,
            action: value.action.into(),
            app_name: value.app_name,
            package_name: value.package_name,
            title: value.title,
            body: value.body,
            timestamp_ms: value.timestamp_ms,
            reply_text: value.reply_text,
        }
    }
}

impl From<FfiAetherNotificationBridge> for AetherNotificationBridge {
    fn from(value: FfiAetherNotificationBridge) -> Self {
        Self {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            notification_id: value.notification_id,
            action: value.action.into(),
            app_name: value.app_name,
            package_name: value.package_name,
            title: value.title,
            body: value.body,
            timestamp_ms: value.timestamp_ms,
            reply_text: value.reply_text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherDropKind {
    Text,
    Link,
    FileNotice,
    ImageNotice,
}

impl From<AetherDropKind> for FfiAetherDropKind {
    fn from(value: AetherDropKind) -> Self {
        match value {
            AetherDropKind::Text => Self::Text,
            AetherDropKind::Link => Self::Link,
            AetherDropKind::FileNotice => Self::FileNotice,
            AetherDropKind::ImageNotice => Self::ImageNotice,
        }
    }
}

impl From<FfiAetherDropKind> for AetherDropKind {
    fn from(value: FfiAetherDropKind) -> Self {
        match value {
            FfiAetherDropKind::Text => Self::Text,
            FfiAetherDropKind::Link => Self::Link,
            FfiAetherDropKind::FileNotice => Self::FileNotice,
            FfiAetherDropKind::ImageNotice => Self::ImageNotice,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherDropMessage {
    pub schema_version: u8,
    pub message_id: String,
    pub sender_device: String,
    pub target_device: Option<String>,
    pub kind: FfiAetherDropKind,
    pub text: String,
    pub file_name: Option<String>,
    pub file_size: Option<u64>,
    pub sha256_hex: Option<String>,
    pub timestamp_unix: u64,
}

impl From<AetherDropMessage> for FfiAetherDropMessage {
    fn from(value: AetherDropMessage) -> Self {
        Self {
            schema_version: value.schema_version,
            message_id: value.message_id,
            sender_device: value.sender_device,
            target_device: value.target_device,
            kind: value.kind.into(),
            text: value.text,
            file_name: value.file_name,
            file_size: value.file_size,
            sha256_hex: value.sha256_hex,
            timestamp_unix: value.timestamp_unix,
        }
    }
}

impl From<FfiAetherDropMessage> for AetherDropMessage {
    fn from(value: FfiAetherDropMessage) -> Self {
        Self {
            schema_version: value.schema_version,
            message_id: value.message_id,
            sender_device: value.sender_device,
            target_device: value.target_device,
            kind: value.kind.into(),
            text: value.text,
            file_name: value.file_name,
            file_size: value.file_size,
            sha256_hex: value.sha256_hex,
            timestamp_unix: value.timestamp_unix,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherRingerMode {
    Normal,
    Vibrate,
    Silent,
}

impl From<AetherRingerMode> for FfiAetherRingerMode {
    fn from(value: AetherRingerMode) -> Self {
        match value {
            AetherRingerMode::Normal => Self::Normal,
            AetherRingerMode::Vibrate => Self::Vibrate,
            AetherRingerMode::Silent => Self::Silent,
        }
    }
}

impl From<FfiAetherRingerMode> for AetherRingerMode {
    fn from(value: FfiAetherRingerMode) -> Self {
        match value {
            FfiAetherRingerMode::Normal => Self::Normal,
            FfiAetherRingerMode::Vibrate => Self::Vibrate,
            FfiAetherRingerMode::Silent => Self::Silent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherCallState {
    Idle,
    Ringing,
    Offhook,
}

impl From<AetherCallState> for FfiAetherCallState {
    fn from(value: AetherCallState) -> Self {
        match value {
            AetherCallState::Idle => Self::Idle,
            AetherCallState::Ringing => Self::Ringing,
            AetherCallState::Offhook => Self::Offhook,
        }
    }
}

impl From<FfiAetherCallState> for AetherCallState {
    fn from(value: FfiAetherCallState) -> Self {
        match value {
            FfiAetherCallState::Idle => Self::Idle,
            FfiAetherCallState::Ringing => Self::Ringing,
            FfiAetherCallState::Offhook => Self::Offhook,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherPhoneActionKind {
    RequestState,
    RingPhone,
    StopRing,
    SetDnd,
    SetTorch,
    SetRingerMode,
    SetMediaVolume,
    FollowDndSync,
    StateReport,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherPhoneControl {
    pub schema_version: u8,
    pub action_kind: FfiAetherPhoneActionKind,
    pub enabled: bool,
    pub ringer_mode: FfiAetherRingerMode,
    pub media_volume_pct: u8,
    pub call_state: FfiAetherCallState,
    pub caller_label: Option<String>,
    pub dnd_enabled: bool,
    pub torch_on: bool,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub storage_used_gb: Option<u16>,
    pub storage_total_gb: Option<u16>,
    pub network_label: Option<String>,
    pub timestamp_unix: u64,
}

impl From<AetherPhoneControl> for FfiAetherPhoneControl {
    fn from(value: AetherPhoneControl) -> Self {
        let mut out = Self {
            schema_version: value.schema_version,
            action_kind: FfiAetherPhoneActionKind::RequestState,
            enabled: false,
            ringer_mode: FfiAetherRingerMode::Normal,
            media_volume_pct: 0,
            call_state: FfiAetherCallState::Idle,
            caller_label: None,
            dnd_enabled: false,
            torch_on: false,
            battery_pct: None,
            charging: false,
            storage_used_gb: None,
            storage_total_gb: None,
            network_label: None,
            timestamp_unix: value.timestamp_unix,
        };
        match value.action {
            AetherPhoneAction::RequestState => {
                out.action_kind = FfiAetherPhoneActionKind::RequestState;
            }
            AetherPhoneAction::RingPhone => {
                out.action_kind = FfiAetherPhoneActionKind::RingPhone;
            }
            AetherPhoneAction::StopRing => {
                out.action_kind = FfiAetherPhoneActionKind::StopRing;
            }
            AetherPhoneAction::SetDnd { enabled } => {
                out.action_kind = FfiAetherPhoneActionKind::SetDnd;
                out.enabled = enabled;
            }
            AetherPhoneAction::SetTorch { enabled } => {
                out.action_kind = FfiAetherPhoneActionKind::SetTorch;
                out.enabled = enabled;
            }
            AetherPhoneAction::SetRingerMode { mode } => {
                out.action_kind = FfiAetherPhoneActionKind::SetRingerMode;
                out.ringer_mode = mode.into();
            }
            AetherPhoneAction::SetMediaVolume { level_pct } => {
                out.action_kind = FfiAetherPhoneActionKind::SetMediaVolume;
                out.media_volume_pct = level_pct;
            }
            AetherPhoneAction::FollowDndSync { enabled } => {
                out.action_kind = FfiAetherPhoneActionKind::FollowDndSync;
                out.enabled = enabled;
            }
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
                out.action_kind = FfiAetherPhoneActionKind::StateReport;
                out.dnd_enabled = dnd_enabled;
                out.torch_on = torch_on;
                out.ringer_mode = ringer_mode.into();
                out.media_volume_pct = media_volume_pct;
                out.call_state = call_state.into();
                out.caller_label = caller_label;
                out.battery_pct = battery_pct;
                out.charging = charging;
                out.storage_used_gb = storage_used_gb;
                out.storage_total_gb = storage_total_gb;
                out.network_label = network_label;
            }
        }
        out
    }
}

impl From<FfiAetherPhoneControl> for AetherPhoneControl {
    fn from(value: FfiAetherPhoneControl) -> Self {
        let action = match value.action_kind {
            FfiAetherPhoneActionKind::RequestState => AetherPhoneAction::RequestState,
            FfiAetherPhoneActionKind::RingPhone => AetherPhoneAction::RingPhone,
            FfiAetherPhoneActionKind::StopRing => AetherPhoneAction::StopRing,
            FfiAetherPhoneActionKind::SetDnd => AetherPhoneAction::SetDnd {
                enabled: value.enabled,
            },
            FfiAetherPhoneActionKind::SetTorch => AetherPhoneAction::SetTorch {
                enabled: value.enabled,
            },
            FfiAetherPhoneActionKind::SetRingerMode => AetherPhoneAction::SetRingerMode {
                mode: value.ringer_mode.into(),
            },
            FfiAetherPhoneActionKind::SetMediaVolume => AetherPhoneAction::SetMediaVolume {
                level_pct: value.media_volume_pct,
            },
            FfiAetherPhoneActionKind::FollowDndSync => AetherPhoneAction::FollowDndSync {
                enabled: value.enabled,
            },
            FfiAetherPhoneActionKind::StateReport => AetherPhoneAction::StateReport {
                dnd_enabled: value.dnd_enabled,
                torch_on: value.torch_on,
                ringer_mode: value.ringer_mode.into(),
                media_volume_pct: value.media_volume_pct,
                call_state: value.call_state.into(),
                caller_label: value.caller_label,
                battery_pct: value.battery_pct,
                charging: value.charging,
                storage_used_gb: value.storage_used_gb,
                storage_total_gb: value.storage_total_gb,
                network_label: value.network_label,
            },
        };
        Self {
            schema_version: value.schema_version,
            action,
            timestamp_unix: value.timestamp_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherSmsMessage {
    pub id: String,
    pub address: String,
    pub contact_name: Option<String>,
    pub body: String,
    pub incoming: bool,
    pub timestamp_unix: u64,
}

impl From<AetherSmsMessage> for FfiAetherSmsMessage {
    fn from(value: AetherSmsMessage) -> Self {
        Self {
            id: value.id,
            address: value.address,
            contact_name: value.contact_name,
            body: value.body,
            incoming: value.incoming,
            timestamp_unix: value.timestamp_unix,
        }
    }
}

impl From<FfiAetherSmsMessage> for AetherSmsMessage {
    fn from(value: FfiAetherSmsMessage) -> Self {
        Self {
            id: value.id,
            address: value.address,
            contact_name: value.contact_name,
            body: value.body,
            incoming: value.incoming,
            timestamp_unix: value.timestamp_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherSmsThread {
    pub thread_id: String,
    pub address: String,
    pub contact_name: Option<String>,
    pub snippet: String,
    pub unread_count: u16,
    pub timestamp_unix: u64,
    pub messages: Vec<FfiAetherSmsMessage>,
}

impl From<AetherSmsThread> for FfiAetherSmsThread {
    fn from(value: AetherSmsThread) -> Self {
        Self {
            thread_id: value.thread_id,
            address: value.address,
            contact_name: value.contact_name,
            snippet: value.snippet,
            unread_count: value.unread_count,
            timestamp_unix: value.timestamp_unix,
            messages: value.messages.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<FfiAetherSmsThread> for AetherSmsThread {
    fn from(value: FfiAetherSmsThread) -> Self {
        Self {
            thread_id: value.thread_id,
            address: value.address,
            contact_name: value.contact_name,
            snippet: value.snippet,
            unread_count: value.unread_count,
            timestamp_unix: value.timestamp_unix,
            messages: value.messages.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherPhotoItem {
    pub photo_id: String,
    pub file_name: String,
    pub album: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub timestamp_unix: u64,
    pub thumb_jpeg: Vec<u8>,
}

impl From<AetherPhotoItem> for FfiAetherPhotoItem {
    fn from(value: AetherPhotoItem) -> Self {
        Self {
            photo_id: value.photo_id,
            file_name: value.file_name,
            album: value.album,
            width: value.width,
            height: value.height,
            size_bytes: value.size_bytes,
            timestamp_unix: value.timestamp_unix,
            thumb_jpeg: value.thumb_jpeg,
        }
    }
}

impl From<FfiAetherPhotoItem> for AetherPhotoItem {
    fn from(value: FfiAetherPhotoItem) -> Self {
        Self {
            photo_id: value.photo_id,
            file_name: value.file_name,
            album: value.album,
            width: value.width,
            height: value.height,
            size_bytes: value.size_bytes,
            timestamp_unix: value.timestamp_unix,
            thumb_jpeg: value.thumb_jpeg,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherContactEntry {
    pub contact_id: String,
    pub display_name: String,
    pub phone_number: String,
}

impl From<AetherContactEntry> for FfiAetherContactEntry {
    fn from(value: AetherContactEntry) -> Self {
        Self {
            contact_id: value.contact_id,
            display_name: value.display_name,
            phone_number: value.phone_number,
        }
    }
}

impl From<FfiAetherContactEntry> for AetherContactEntry {
    fn from(value: FfiAetherContactEntry) -> Self {
        Self {
            contact_id: value.contact_id,
            display_name: value.display_name,
            phone_number: value.phone_number,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherRemoteCaptureMode {
    Photo,
    DocumentScan,
}

impl From<AetherRemoteCaptureMode> for FfiAetherRemoteCaptureMode {
    fn from(value: AetherRemoteCaptureMode) -> Self {
        match value {
            AetherRemoteCaptureMode::Photo => Self::Photo,
            AetherRemoteCaptureMode::DocumentScan => Self::DocumentScan,
        }
    }
}

impl From<FfiAetherRemoteCaptureMode> for AetherRemoteCaptureMode {
    fn from(value: FfiAetherRemoteCaptureMode) -> Self {
        match value {
            FfiAetherRemoteCaptureMode::Photo => Self::Photo,
            FfiAetherRemoteCaptureMode::DocumentScan => Self::DocumentScan,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherPhoneDataKind {
    RequestSmsThreads,
    SmsThreadsResponse,
    SendSms,
    SendSmsResult,
    RequestPhotoList,
    PhotoListResponse,
    RequestPhotoFull,
    PhotoFullChunk,
    RequestContacts,
    ContactsResponse,
    DialPhone,
    TakeRemotePhoto,
    RemotePhotoStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherPhoneData {
    pub schema_version: u8,
    pub request_id: String,
    pub kind: FfiAetherPhoneDataKind,
    pub limit: u8,
    pub offset: u32,
    pub total_count: u32,
    pub ok: bool,
    pub permission_missing: bool,
    pub detail: String,
    pub address: String,
    pub body: String,
    pub album: Option<String>,
    pub photo_id: String,
    pub file_name: String,
    pub total_size: u64,
    pub chunk_offset: u64,
    pub chunk_data: Vec<u8>,
    pub eof: bool,
    pub sha256_hex: Option<String>,
    pub query: String,
    pub phone_number: String,
    pub capture_mode: FfiAetherRemoteCaptureMode,
    pub threads: Vec<FfiAetherSmsThread>,
    pub items: Vec<FfiAetherPhotoItem>,
    pub contacts: Vec<FfiAetherContactEntry>,
    pub timestamp_unix: u64,
}

impl From<AetherPhoneData> for FfiAetherPhoneData {
    fn from(value: AetherPhoneData) -> Self {
        let mut out = Self {
            schema_version: value.schema_version,
            request_id: value.request_id,
            kind: FfiAetherPhoneDataKind::RequestSmsThreads,
            limit: 0,
            offset: 0,
            total_count: 0,
            ok: false,
            permission_missing: false,
            detail: String::new(),
            address: String::new(),
            body: String::new(),
            album: None,
            photo_id: String::new(),
            file_name: String::new(),
            total_size: 0,
            chunk_offset: 0,
            chunk_data: Vec::new(),
            eof: false,
            sha256_hex: None,
            query: String::new(),
            phone_number: String::new(),
            capture_mode: FfiAetherRemoteCaptureMode::Photo,
            threads: Vec::new(),
            items: Vec::new(),
            contacts: Vec::new(),
            timestamp_unix: value.timestamp_unix,
        };
        match value.payload {
            AetherPhoneDataPayload::RequestSmsThreads { limit } => {
                out.kind = FfiAetherPhoneDataKind::RequestSmsThreads;
                out.limit = limit;
            }
            AetherPhoneDataPayload::SmsThreadsResponse {
                threads,
                permission_missing,
            } => {
                out.kind = FfiAetherPhoneDataKind::SmsThreadsResponse;
                out.threads = threads.into_iter().map(Into::into).collect();
                out.permission_missing = permission_missing;
            }
            AetherPhoneDataPayload::SendSms { address, body } => {
                out.kind = FfiAetherPhoneDataKind::SendSms;
                out.address = address;
                out.body = body;
            }
            AetherPhoneDataPayload::SendSmsResult { ok, detail } => {
                out.kind = FfiAetherPhoneDataKind::SendSmsResult;
                out.ok = ok;
                out.detail = detail;
            }
            AetherPhoneDataPayload::RequestPhotoList {
                album,
                offset,
                limit,
            } => {
                out.kind = FfiAetherPhoneDataKind::RequestPhotoList;
                out.album = album;
                out.offset = offset;
                out.limit = limit;
            }
            AetherPhoneDataPayload::PhotoListResponse {
                items,
                total_count,
                permission_missing,
            } => {
                out.kind = FfiAetherPhoneDataKind::PhotoListResponse;
                out.items = items.into_iter().map(Into::into).collect();
                out.total_count = total_count;
                out.permission_missing = permission_missing;
            }
            AetherPhoneDataPayload::RequestPhotoFull { photo_id } => {
                out.kind = FfiAetherPhoneDataKind::RequestPhotoFull;
                out.photo_id = photo_id;
            }
            AetherPhoneDataPayload::PhotoFullChunk {
                photo_id,
                file_name,
                total_size,
                offset,
                data,
                eof,
                sha256_hex,
            } => {
                out.kind = FfiAetherPhoneDataKind::PhotoFullChunk;
                out.photo_id = photo_id;
                out.file_name = file_name;
                out.total_size = total_size;
                out.chunk_offset = offset;
                out.chunk_data = data;
                out.eof = eof;
                out.sha256_hex = sha256_hex;
            }
            AetherPhoneDataPayload::RequestContacts { query, limit } => {
                out.kind = FfiAetherPhoneDataKind::RequestContacts;
                out.query = query;
                out.limit = limit;
            }
            AetherPhoneDataPayload::ContactsResponse {
                contacts,
                permission_missing,
            } => {
                out.kind = FfiAetherPhoneDataKind::ContactsResponse;
                out.contacts = contacts.into_iter().map(Into::into).collect();
                out.permission_missing = permission_missing;
            }
            AetherPhoneDataPayload::DialPhone { phone_number } => {
                out.kind = FfiAetherPhoneDataKind::DialPhone;
                out.phone_number = phone_number;
            }
            AetherPhoneDataPayload::TakeRemotePhoto { mode } => {
                out.kind = FfiAetherPhoneDataKind::TakeRemotePhoto;
                out.capture_mode = mode.into();
            }
            AetherPhoneDataPayload::RemotePhotoStatus { ok, detail } => {
                out.kind = FfiAetherPhoneDataKind::RemotePhotoStatus;
                out.ok = ok;
                out.detail = detail;
            }
        }
        out
    }
}

impl From<FfiAetherPhoneData> for AetherPhoneData {
    fn from(value: FfiAetherPhoneData) -> Self {
        let payload = match value.kind {
            FfiAetherPhoneDataKind::RequestSmsThreads => {
                AetherPhoneDataPayload::RequestSmsThreads { limit: value.limit }
            }
            FfiAetherPhoneDataKind::SmsThreadsResponse => {
                AetherPhoneDataPayload::SmsThreadsResponse {
                    threads: value.threads.into_iter().map(Into::into).collect(),
                    permission_missing: value.permission_missing,
                }
            }
            FfiAetherPhoneDataKind::SendSms => AetherPhoneDataPayload::SendSms {
                address: value.address,
                body: value.body,
            },
            FfiAetherPhoneDataKind::SendSmsResult => AetherPhoneDataPayload::SendSmsResult {
                ok: value.ok,
                detail: value.detail,
            },
            FfiAetherPhoneDataKind::RequestPhotoList => AetherPhoneDataPayload::RequestPhotoList {
                album: value.album,
                offset: value.offset,
                limit: value.limit,
            },
            FfiAetherPhoneDataKind::PhotoListResponse => {
                AetherPhoneDataPayload::PhotoListResponse {
                    items: value.items.into_iter().map(Into::into).collect(),
                    total_count: value.total_count,
                    permission_missing: value.permission_missing,
                }
            }
            FfiAetherPhoneDataKind::RequestPhotoFull => AetherPhoneDataPayload::RequestPhotoFull {
                photo_id: value.photo_id,
            },
            FfiAetherPhoneDataKind::PhotoFullChunk => AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: value.photo_id,
                file_name: value.file_name,
                total_size: value.total_size,
                offset: value.chunk_offset,
                data: value.chunk_data,
                eof: value.eof,
                sha256_hex: value.sha256_hex,
            },
            FfiAetherPhoneDataKind::RequestContacts => AetherPhoneDataPayload::RequestContacts {
                query: value.query,
                limit: value.limit,
            },
            FfiAetherPhoneDataKind::ContactsResponse => AetherPhoneDataPayload::ContactsResponse {
                contacts: value.contacts.into_iter().map(Into::into).collect(),
                permission_missing: value.permission_missing,
            },
            FfiAetherPhoneDataKind::DialPhone => AetherPhoneDataPayload::DialPhone {
                phone_number: value.phone_number,
            },
            FfiAetherPhoneDataKind::TakeRemotePhoto => AetherPhoneDataPayload::TakeRemotePhoto {
                mode: value.capture_mode.into(),
            },
            FfiAetherPhoneDataKind::RemotePhotoStatus => {
                AetherPhoneDataPayload::RemotePhotoStatus {
                    ok: value.ok,
                    detail: value.detail,
                }
            }
        };
        Self {
            schema_version: value.schema_version,
            request_id: value.request_id,
            payload,
            timestamp_unix: value.timestamp_unix,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherCallControlAction {
    Answer,
    Reject,
    SilenceRinger,
}

impl From<AetherCallControlAction> for FfiAetherCallControlAction {
    fn from(value: AetherCallControlAction) -> Self {
        match value {
            AetherCallControlAction::Answer => Self::Answer,
            AetherCallControlAction::Reject => Self::Reject,
            AetherCallControlAction::SilenceRinger => Self::SilenceRinger,
        }
    }
}

impl From<FfiAetherCallControlAction> for AetherCallControlAction {
    fn from(value: FfiAetherCallControlAction) -> Self {
        match value {
            FfiAetherCallControlAction::Answer => Self::Answer,
            FfiAetherCallControlAction::Reject => Self::Reject,
            FfiAetherCallControlAction::SilenceRinger => Self::SilenceRinger,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherPhoneAppEntry {
    pub package_name: String,
    pub label: String,
}

impl From<AetherPhoneAppEntry> for FfiAetherPhoneAppEntry {
    fn from(value: AetherPhoneAppEntry) -> Self {
        Self {
            package_name: value.package_name,
            label: value.label,
        }
    }
}

impl From<FfiAetherPhoneAppEntry> for AetherPhoneAppEntry {
    fn from(value: FfiAetherPhoneAppEntry) -> Self {
        Self {
            package_name: value.package_name,
            label: value.label,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherDriveEntry {
    pub rel_path: String,
    pub size_bytes: u64,
    pub mtime_unix: u64,
    pub sha256_hex: String,
}

impl From<AetherDriveEntry> for FfiAetherDriveEntry {
    fn from(value: AetherDriveEntry) -> Self {
        Self {
            rel_path: value.rel_path,
            size_bytes: value.size_bytes,
            mtime_unix: value.mtime_unix,
            sha256_hex: value.sha256_hex,
        }
    }
}

impl From<FfiAetherDriveEntry> for AetherDriveEntry {
    fn from(value: FfiAetherDriveEntry) -> Self {
        Self {
            rel_path: value.rel_path,
            size_bytes: value.size_bytes,
            mtime_unix: value.mtime_unix,
            sha256_hex: value.sha256_hex,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiDriveSyncPlan {
    pub files_to_pull: Vec<String>,
    pub files_to_push: Vec<String>,
}

impl From<DriveSyncPlan> for FfiDriveSyncPlan {
    fn from(value: DriveSyncPlan) -> Self {
        Self {
            files_to_pull: value.files_to_pull,
            files_to_push: value.files_to_push,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiAetherCompanionKind {
    RequestAppIcon,
    AppIconReport,
    CallControl,
    PcNotification,
    GamepadModeRequest,
    PhoneAppsRequest,
    PhoneAppsReport,
    LaunchPhoneApp,
    WebcamControl,
    WebcamJpegFrame,
    BiometricUnlockRequest,
    BiometricUnlockResponse,
    DriveManifestRequest,
    DriveManifestReport,
    DrivePullFile,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiAetherCompanionPacket {
    pub schema_version: u8,
    pub kind: FfiAetherCompanionKind,
    pub package_name: String,
    pub png_bytes: Vec<u8>,
    pub call_action: FfiAetherCallControlAction,
    pub notification_id: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_unix: u64,
    pub enabled: bool,
    pub controller_idx: u8,
    pub apps: Vec<FfiAetherPhoneAppEntry>,
    pub mirror_window: bool,
    pub front_camera: bool,
    pub max_dim: u16,
    pub fps: u8,
    pub seq: u32,
    pub width: u16,
    pub height: u16,
    pub jpeg_bytes: Vec<u8>,
    pub challenge_nonce: Vec<u8>,
    pub reason: String,
    pub approved: bool,
    pub drive_entries: Vec<FfiAetherDriveEntry>,
    pub rel_path: String,
}

impl From<AetherCompanionPacket> for FfiAetherCompanionPacket {
    fn from(value: AetherCompanionPacket) -> Self {
        let mut out = Self {
            schema_version: value.schema_version,
            kind: FfiAetherCompanionKind::PhoneAppsRequest,
            package_name: String::new(),
            png_bytes: Vec::new(),
            call_action: FfiAetherCallControlAction::Answer,
            notification_id: String::new(),
            app_name: String::new(),
            title: String::new(),
            body: String::new(),
            timestamp_unix: 0,
            enabled: false,
            controller_idx: 0,
            apps: Vec::new(),
            mirror_window: false,
            front_camera: false,
            max_dim: 0,
            fps: 0,
            seq: 0,
            width: 0,
            height: 0,
            jpeg_bytes: Vec::new(),
            challenge_nonce: Vec::new(),
            reason: String::new(),
            approved: false,
            drive_entries: Vec::new(),
            rel_path: String::new(),
        };
        match value.payload {
            AetherCompanionPayload::RequestAppIcon { package_name } => {
                out.kind = FfiAetherCompanionKind::RequestAppIcon;
                out.package_name = package_name;
            }
            AetherCompanionPayload::AppIconReport {
                package_name,
                png_bytes,
            } => {
                out.kind = FfiAetherCompanionKind::AppIconReport;
                out.package_name = package_name;
                out.png_bytes = png_bytes;
            }
            AetherCompanionPayload::CallControl { action } => {
                out.kind = FfiAetherCompanionKind::CallControl;
                out.call_action = action.into();
            }
            AetherCompanionPayload::PcNotification {
                id,
                app_name,
                title,
                body,
                timestamp_unix,
            } => {
                out.kind = FfiAetherCompanionKind::PcNotification;
                out.notification_id = id;
                out.app_name = app_name;
                out.title = title;
                out.body = body;
                out.timestamp_unix = timestamp_unix;
            }
            AetherCompanionPayload::GamepadModeRequest {
                enabled,
                controller_idx,
            } => {
                out.kind = FfiAetherCompanionKind::GamepadModeRequest;
                out.enabled = enabled;
                out.controller_idx = controller_idx;
            }
            AetherCompanionPayload::PhoneAppsRequest => {
                out.kind = FfiAetherCompanionKind::PhoneAppsRequest;
            }
            AetherCompanionPayload::PhoneAppsReport { apps } => {
                out.kind = FfiAetherCompanionKind::PhoneAppsReport;
                out.apps = apps.into_iter().map(Into::into).collect();
            }
            AetherCompanionPayload::LaunchPhoneApp {
                package_name,
                mirror_window,
            } => {
                out.kind = FfiAetherCompanionKind::LaunchPhoneApp;
                out.package_name = package_name;
                out.mirror_window = mirror_window;
            }
            AetherCompanionPayload::WebcamControl {
                enabled,
                front_camera,
                max_dim,
                fps,
            } => {
                out.kind = FfiAetherCompanionKind::WebcamControl;
                out.enabled = enabled;
                out.front_camera = front_camera;
                out.max_dim = max_dim;
                out.fps = fps;
            }
            AetherCompanionPayload::WebcamJpegFrame {
                seq,
                width,
                height,
                jpeg_bytes,
            } => {
                out.kind = FfiAetherCompanionKind::WebcamJpegFrame;
                out.seq = seq;
                out.width = width;
                out.height = height;
                out.jpeg_bytes = jpeg_bytes;
            }
            AetherCompanionPayload::BiometricUnlockRequest {
                challenge_nonce,
                reason,
            } => {
                out.kind = FfiAetherCompanionKind::BiometricUnlockRequest;
                out.challenge_nonce = challenge_nonce.to_vec();
                out.reason = reason;
            }
            AetherCompanionPayload::BiometricUnlockResponse {
                challenge_nonce,
                approved,
            } => {
                out.kind = FfiAetherCompanionKind::BiometricUnlockResponse;
                out.challenge_nonce = challenge_nonce.to_vec();
                out.approved = approved;
            }
            AetherCompanionPayload::DriveManifestRequest => {
                out.kind = FfiAetherCompanionKind::DriveManifestRequest;
            }
            AetherCompanionPayload::DriveManifestReport { entries } => {
                out.kind = FfiAetherCompanionKind::DriveManifestReport;
                out.drive_entries = entries.into_iter().map(Into::into).collect();
            }
            AetherCompanionPayload::DrivePullFile { rel_path } => {
                out.kind = FfiAetherCompanionKind::DrivePullFile;
                out.rel_path = rel_path;
            }
        }
        out
    }
}

impl TryFrom<FfiAetherCompanionPacket> for AetherCompanionPacket {
    type Error = FfiError;

    fn try_from(value: FfiAetherCompanionPacket) -> Result<Self, Self::Error> {
        let parse_nonce_16 = |raw: &[u8]| -> Result<[u8; 16], FfiError> {
            raw.try_into().map_err(|_| FfiError::ConnectionFailed {
                detail: "biometric challenge_nonce must be exactly 16 bytes".to_owned(),
            })
        };

        let payload = match value.kind {
            FfiAetherCompanionKind::RequestAppIcon => AetherCompanionPayload::RequestAppIcon {
                package_name: value.package_name,
            },
            FfiAetherCompanionKind::AppIconReport => AetherCompanionPayload::AppIconReport {
                package_name: value.package_name,
                png_bytes: value.png_bytes,
            },
            FfiAetherCompanionKind::CallControl => AetherCompanionPayload::CallControl {
                action: value.call_action.into(),
            },
            FfiAetherCompanionKind::PcNotification => AetherCompanionPayload::PcNotification {
                id: value.notification_id,
                app_name: value.app_name,
                title: value.title,
                body: value.body,
                timestamp_unix: value.timestamp_unix,
            },
            FfiAetherCompanionKind::GamepadModeRequest => {
                AetherCompanionPayload::GamepadModeRequest {
                    enabled: value.enabled,
                    controller_idx: value.controller_idx,
                }
            }
            FfiAetherCompanionKind::PhoneAppsRequest => AetherCompanionPayload::PhoneAppsRequest,
            FfiAetherCompanionKind::PhoneAppsReport => AetherCompanionPayload::PhoneAppsReport {
                apps: value.apps.into_iter().map(Into::into).collect(),
            },
            FfiAetherCompanionKind::LaunchPhoneApp => AetherCompanionPayload::LaunchPhoneApp {
                package_name: value.package_name,
                mirror_window: value.mirror_window,
            },
            FfiAetherCompanionKind::WebcamControl => AetherCompanionPayload::WebcamControl {
                enabled: value.enabled,
                front_camera: value.front_camera,
                max_dim: value.max_dim,
                fps: value.fps,
            },
            FfiAetherCompanionKind::WebcamJpegFrame => AetherCompanionPayload::WebcamJpegFrame {
                seq: value.seq,
                width: value.width,
                height: value.height,
                jpeg_bytes: value.jpeg_bytes,
            },
            FfiAetherCompanionKind::BiometricUnlockRequest => {
                AetherCompanionPayload::BiometricUnlockRequest {
                    challenge_nonce: parse_nonce_16(&value.challenge_nonce)?,
                    reason: value.reason,
                }
            }
            FfiAetherCompanionKind::BiometricUnlockResponse => {
                AetherCompanionPayload::BiometricUnlockResponse {
                    challenge_nonce: parse_nonce_16(&value.challenge_nonce)?,
                    approved: value.approved,
                }
            }
            FfiAetherCompanionKind::DriveManifestRequest => {
                AetherCompanionPayload::DriveManifestRequest
            }
            FfiAetherCompanionKind::DriveManifestReport => {
                AetherCompanionPayload::DriveManifestReport {
                    entries: value.drive_entries.into_iter().map(Into::into).collect(),
                }
            }
            FfiAetherCompanionKind::DrivePullFile => AetherCompanionPayload::DrivePullFile {
                rel_path: value.rel_path,
            },
        };

        Ok(Self {
            schema_version: value.schema_version,
            payload,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiInboxKeypair {
    pub private_key_b64: String,
    pub public_key_b64: String,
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

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiExtendedPairingUri {
    pub host: String,
    pub port: u16,
    pub cert_sha256: String,
    pub pairing_code: String,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub public_endpoint: Option<String>,
    pub velox_id: Option<String>,
    pub user_tag: Option<String>,
    pub mac_address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiQrPairTarget {
    pub velox_id: String,
    pub name: String,
    pub cert_sha256: String,
    pub lan_ip: Option<String>,
    pub tailscale_ip: Option<String>,
    pub port: u16,
    pub user_tag: Option<String>,
    pub mac_address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiMdnsPeer {
    pub name: String,
    pub ipv4: String,
    pub port: u16,
    pub velox_id: Option<String>,
    pub user_tag: Option<String>,
    pub os: String,
    pub mac_address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiWolLanInterface {
    pub local_ip: String,
    pub subnet_broadcast: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiFriendInfo {
    pub velox_id: String,
    pub user_tag: Option<String>,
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
    pub mac_address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiTagResult {
    pub ok: bool,
    pub value: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiParsedUserTag {
    pub username: String,
    pub code5: String,
    pub normalized: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiFriendRequestOutcome {
    pub accepted: bool,
    pub access: Option<String>,
    pub friend: Option<FfiFriendInfo>,
    pub security_code: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiInboundFriendGrant {
    pub velox_id: String,
    pub name: String,
    pub secret: String,
    pub access: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiTagLookupOutcome {
    pub found: bool,
    pub peer_id: Option<String>,
    pub user_tag: Option<String>,
    pub public_addr: Option<String>,
    pub local_addr: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiIncomingFriendRequest {
    pub remote_addr: String,
    pub from_tag: String,
    pub from_velox_id: String,
    pub from_name: String,
    pub from_os: String,
    pub from_port: u16,
    pub from_lan_ip: Option<String>,
    pub from_tailscale_ip: Option<String>,
    pub from_cert_sha256: String,
    pub proposed_secret: String,
    pub security_code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiFriendRequestDecision {
    pub accepted: bool,
    pub access: String,
    pub host_tag: String,
    pub host_velox_id: String,
    pub host_name: String,
    pub host_os: String,
    pub granted_secret: String,
    pub reject_reason: String,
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

/// Optional callback interface for receiving Host -> Client gamepad rumble feedback without
/// modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait GamepadRumbleCallback: Send + Sync {
    fn on_gamepad_rumble(&self, rumble: FfiGamepadRumble);
}

/// Optional callback interface for receiving Host -> Client native cursor bitmap updates without
/// modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait CursorShapeCallback: Send + Sync {
    fn on_cursor_shape(&self, shape: FfiCursorShape);
}

/// Optional callback interface for receiving co-op LaserPing pulses from other connected peers
/// without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait LaserPingCallback: Send + Sync {
    fn on_laser_ping(&self, ping: FfiLaserPing);
}

/// Optional callback interface for receiving versioned Aether v2 clipboard sync payloads
/// (`ClipboardV2`) without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait ClipboardV2Callback: Send + Sync {
    fn on_clipboard_v2(&self, payload: FfiAetherClipboard);
}

/// Optional callback interface for receiving live Aether v2 host media & master volume snapshots
/// (`MediaControlV2`) without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait MediaControlV2Callback: Send + Sync {
    fn on_media_control_v2(&self, control: FfiAetherMediaControl);
}

/// Optional callback interface for receiving Aether v2 file transfer control updates
/// (`FileTransferV2`) without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait FileTransferV2Callback: Send + Sync {
    fn on_file_transfer_v2(&self, control: FfiAetherFileTransferControl);
}

/// Optional callback interface for receiving live Aether v2 host device telemetry snapshots
/// (`TelemetryV2`) without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait TelemetryV2Callback: Send + Sync {
    fn on_telemetry_v2(&self, telemetry: FfiAetherDeviceTelemetry);
}

/// Optional callback interface for receiving Aether v2 remote input mode updates
/// (`RemoteInputV2`) without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait RemoteInputV2Callback: Send + Sync {
    fn on_remote_input_v2(&self, control: FfiAetherRemoteInputControl);
}

/// Optional callback interface for receiving Aether v2 cross-device ReZume handoffs
/// (`RezumeV2`) without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait RezumeV2Callback: Send + Sync {
    fn on_rezume_v2(&self, handoff: FfiAetherRezumeHandoff);
}

/// Optional callback interface for receiving Aether v2 notification bridge actions from the host
/// (`NotificationV2`, e.g. Dismiss or QuickReply) without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait NotificationV2Callback: Send + Sync {
    fn on_notification_v2(&self, notification: FfiAetherNotificationBridge);
}

/// Optional callback interface for receiving Aether v2 cross-device Drop messages (`DropV2`)
/// without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait DropV2Callback: Send + Sync {
    fn on_drop_v2(&self, message: FfiAetherDropMessage);
}

/// Optional callback interface for receiving Aether v2 bidirectional phone quick-control & state
/// commands (`PhoneControlV2`) without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait PhoneControlV2Callback: Send + Sync {
    fn on_phone_control_v2(&self, control: FfiAetherPhoneControl);
}

/// Optional callback interface for receiving Aether v2 bidirectional phone data RPC & streaming
/// messages (`PhoneDataV2`: SMS, Photos, Contacts, Dialer, Remote Camera) without modifying
/// [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait PhoneDataV2Callback: Send + Sync {
    fn on_phone_data_v2(&self, data: FfiAetherPhoneData);
}

/// Optional callback interface for receiving host Wake-on-LAN identity (`HostWolInfo`, tag `36`)
/// pushed automatically by a connected Velox host after handshake so clients auto-learn the
/// host's LAN MAC address over any connection path (LAN, Tailscale, IPv6, Cloud Punch, Relay).
#[uniffi::export(callback_interface)]
pub trait HostWolInfoCallback: Send + Sync {
    fn on_host_wol_info(&self, mac_address: String, lan_ip: Option<String>);
}

/// Optional callback interface for receiving Aether Companion v3 packets (`CompanionV3`, tag `37`:
/// App Icons, Call Control, PC->Phone Notifications, Phone Apps, Webcam Control/Frames, Biometric
/// Unlock, and `VeloxDrive` manifests/pulls) without modifying [`ClientSessionCallback`].
#[uniffi::export(callback_interface)]
pub trait CompanionV3Callback: Send + Sync {
    fn on_companion_v3(&self, packet: FfiAetherCompanionPacket);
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

/// Optional callback interface for handling incoming encrypted TLS 1.3 Parsec-style
/// friend requests on Android Phone Host without modifying [`PhoneHostCallback`].
#[uniffi::export(callback_interface)]
pub trait PhoneFriendRequestCallback: Send + Sync {
    fn on_friend_request(&self, req: FfiIncomingFriendRequest) -> FfiFriendRequestDecision;
}

/// Optional callback interface for approving incoming connections from friends with
/// `ask_approval` access on Android Phone Host (returns `"allow"`, `"view_only"`, or `"deny"`).
#[uniffi::export(callback_interface)]
pub trait PhoneConnectionApprovalCallback: Send + Sync {
    fn on_connection_approval(
        &self,
        client_name: String,
        remote_addr: String,
        security_hint: String,
    ) -> String;
}

/// Pre-bound UDP socket with STUN public endpoint discovery & hole-punching that can be
/// handed off directly into [`VeloxClientHandle::connect_with_punch_socket`] to preserve the
/// exact local NAT port pinhole for QUIC P2P connections.
#[derive(uniffi::Object)]
pub struct VeloxPunchSocketHandle {
    socket: Mutex<Option<std::net::UdpSocket>>,
    public_addr: String,
    local_port: u16,
    nat_symmetric: bool,
}

const VELOX_PUNCH_MAGIC: &[u8] = b"VELOX_PUNCH_V1";

impl VeloxPunchSocketHandle {
    fn take_socket(&self, target_is_v6: bool) -> Result<std::net::UdpSocket, FfiError> {
        let mut guard = self.socket.lock().map_err(|_| FfiError::ConnectionFailed {
            detail: "punch socket lock poisoned".to_owned(),
        })?;
        let sock_ref = guard.as_ref().ok_or_else(|| FfiError::ConnectionFailed {
            detail: "punch socket was already consumed by a connection".to_owned(),
        })?;
        let local_is_v6 = sock_ref
            .local_addr()
            .map(|a| a.is_ipv6())
            .unwrap_or(false);
        if local_is_v6 != target_is_v6 {
            return Err(FfiError::InvalidAddress {
                detail: "target IP family does not match pre-bound punch socket".to_owned(),
            });
        }
        guard.take().ok_or_else(|| FfiError::ConnectionFailed {
            detail: "punch socket unavailable".to_owned(),
        })
    }
}

#[uniffi::export]
impl VeloxPunchSocketHandle {
    /// Binds `0.0.0.0:0` and discovers the public NAT-mapped `ip:port` via `DEFAULT_STUN_SERVERS`
    /// (2 second timeout), keeping the exact bound UDP socket ready for hole-punching + QUIC.
    #[uniffi::constructor]
    pub fn new() -> Result<Arc<Self>, FfiError> {
        Self::new_with_timeout(2_000)
    }

    /// Binds `0.0.0.0:0` and discovers the public NAT-mapped `ip:port` via `DEFAULT_STUN_SERVERS`
    /// with a configurable timeout in milliseconds (clamped to `200..=15_000` ms).
    #[uniffi::constructor]
    pub fn new_with_timeout(timeout_ms: u32) -> Result<Arc<Self>, FfiError> {
        let socket = std::net::UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
            .map_err(|e| FfiError::ConnectionFailed {
                detail: format!("failed to bind punch UDP socket: {e}"),
            })?;
        let local_port = socket.local_addr().map(|a| a.port()).unwrap_or(0);
        let clamped_ms = u64::from(timeout_ms.clamp(200, 15_000));
        let (mapped, nat_behavior) = probe_nat_behavior_on_socket(
            &socket,
            DEFAULT_STUN_SERVERS,
            Duration::from_millis(clamped_ms),
        )
        .map_err(|detail| FfiError::ConnectionFailed { detail })?;
        Ok(Arc::new(Self {
            socket: Mutex::new(Some(socket)),
            public_addr: mapped.to_string(),
            local_port,
            nat_symmetric: nat_behavior == NatBehavior::Symmetric,
        }))
    }

    /// Returns the discovered public NAT endpoint (`"ip:port"`).
    pub fn public_addr(&self) -> String {
        self.public_addr.clone()
    }

    /// Returns the bound local ephemeral UDP port.
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// Returns `true` when two STUN servers reported different external ports on this socket
    /// (Symmetric / Port-Shifting NAT, common on strict 4G/5G CGNAT carriers).
    pub fn nat_is_symmetric(&self) -> bool {
        self.nat_symmetric
    }

    /// Sends simultaneous multi-port `VELOX_PUNCH_V1` bursts (base port + sequential neighbors)
    /// directly from this pre-bound UDP socket to open NAT pinholes right before QUIC connects.
    pub fn send_punch_burst(&self, target_addr: String) -> Result<(), FfiError> {
        let target = validate_punch_target_addr(&target_addr, false)
            .map_err(|detail| FfiError::InvalidAddress { detail })?;
        let sock_clone = {
            let guard = self.socket.lock().map_err(|_| FfiError::ConnectionFailed {
                detail: "punch socket lock poisoned".to_owned(),
            })?;
            let sock = guard.as_ref().ok_or_else(|| FfiError::ConnectionFailed {
                detail: "punch socket was already consumed".to_owned(),
            })?;
            sock.try_clone().map_err(|e| FfiError::ConnectionFailed {
                detail: format!("failed to clone punch socket: {e}"),
            })?
        };
        let targets = punch_neighbor_targets(target);
        for wave in 0..6u8 {
            for &dst in &targets {
                let res = sock_clone.send_to(VELOX_PUNCH_MAGIC, dst);
                if dst == target {
                    res.map_err(|e| FfiError::ConnectionFailed {
                        detail: format!("punch send_to failed: {e}"),
                    })?;
                }
            }
            if wave < 5 {
                std::thread::sleep(Duration::from_millis(35));
            }
        }
        Ok(())
    }
}

#[derive(uniffi::Object)]
pub struct VeloxClientHandle {
    session: Arc<QuicClientSession>,
    welcome: FfiWelcomeInfo,
    displays: Arc<RwLock<(Vec<FfiDisplayInfo>, u8)>>,
    host_telemetry: Arc<RwLock<FfiHostTelemetry>>,
    file_receive_dir: Arc<RwLock<Option<PathBuf>>>,
    transfer_state: Arc<Mutex<TransferState>>,
    mic_encoder: Arc<Mutex<Option<OpusMonoEncoder>>>,
    mic_seq: AtomicU16,
    latest_rumble: Arc<Mutex<Option<FfiGamepadRumble>>>,
    rumble_callback: Arc<Mutex<Option<Arc<dyn GamepadRumbleCallback>>>>,
    latest_cursor_shape: Arc<Mutex<Option<FfiCursorShape>>>,
    cursor_shape_callback: Arc<Mutex<Option<Arc<dyn CursorShapeCallback>>>>,
    latest_laser_ping: Arc<Mutex<Option<FfiLaserPing>>>,
    laser_ping_callback: Arc<Mutex<Option<Arc<dyn LaserPingCallback>>>>,
    clipboard_v2_slot: Arc<Mutex<CallbackSlot<FfiAetherClipboard, dyn ClipboardV2Callback>>>,
    media_control_v2_slot:
        Arc<Mutex<CallbackSlot<FfiAetherMediaControl, dyn MediaControlV2Callback>>>,
    file_transfer_v2_slot:
        Arc<Mutex<CallbackSlot<FfiAetherFileTransferControl, dyn FileTransferV2Callback>>>,
    telemetry_v2_slot: Arc<Mutex<CallbackSlot<FfiAetherDeviceTelemetry, dyn TelemetryV2Callback>>>,
    remote_input_v2_slot:
        Arc<Mutex<CallbackSlot<FfiAetherRemoteInputControl, dyn RemoteInputV2Callback>>>,
    rezume_v2_slot: Arc<Mutex<CallbackSlot<FfiAetherRezumeHandoff, dyn RezumeV2Callback>>>,
    notification_v2_slot: NotificationV2Slot,
    drop_v2_slot: Arc<Mutex<CallbackSlot<FfiAetherDropMessage, dyn DropV2Callback>>>,
    phone_control_v2_slot: PhoneControlV2Slot,
    phone_data_v2_slot: PhoneDataV2Slot,
    host_wol_info_slot: HostWolInfoSlot,
    companion_v3_slot: CompanionV3Slot,
    disconnected: Arc<AtomicBool>,
    cb_tx: SyncSender<ClientCallbackMsg>,
}

fn decode_hex_relay_token(raw: &str) -> Result<[u8; RELAY_TOKEN_LEN], FfiError> {
    let trimmed = raw.trim();
    if trimmed.len() != RELAY_TOKEN_LEN * 2 {
        return Err(FfiError::InvalidAddress {
            detail: format!(
                "relay session token must be {} hex characters",
                RELAY_TOKEN_LEN * 2
            ),
        });
    }
    let bytes = trimmed.as_bytes();
    let mut out = [0u8; RELAY_TOKEN_LEN];
    for i in 0..RELAY_TOKEN_LEN {
        let pair = std::str::from_utf8(&bytes[i * 2..i * 2 + 2]).map_err(|_| {
            FfiError::InvalidAddress {
                detail: "invalid UTF-8 in relay token".to_owned(),
            }
        })?;
        out[i] = u8::from_str_radix(pair, 16).map_err(|_| FfiError::InvalidAddress {
            detail: "relay session token must be valid hexadecimal".to_owned(),
        })?;
    }
    if out.iter().all(|&b| b == 0) {
        return Err(FfiError::InvalidAddress {
            detail: "relay session token must not be all zeros".to_owned(),
        });
    }
    Ok(out)
}

fn encode_hex_relay_token(token: &[u8; RELAY_TOKEN_LEN]) -> String {
    let mut s = String::with_capacity(RELAY_TOKEN_LEN * 2);
    for b in token {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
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
    let latest_rumble: Arc<Mutex<Option<FfiGamepadRumble>>> = Arc::new(Mutex::new(None));
    let rumble_callback: Arc<Mutex<Option<Arc<dyn GamepadRumbleCallback>>>> =
        Arc::new(Mutex::new(None));
    let latest_cursor_shape: Arc<Mutex<Option<FfiCursorShape>>> = Arc::new(Mutex::new(None));
    let cursor_shape_callback: Arc<Mutex<Option<Arc<dyn CursorShapeCallback>>>> =
        Arc::new(Mutex::new(None));
    let latest_laser_ping: Arc<Mutex<Option<FfiLaserPing>>> = Arc::new(Mutex::new(None));
    let laser_ping_callback: Arc<Mutex<Option<Arc<dyn LaserPingCallback>>>> =
        Arc::new(Mutex::new(None));
    let clipboard_v2_slot: Arc<Mutex<CallbackSlot<FfiAetherClipboard, dyn ClipboardV2Callback>>> =
        Arc::new(Mutex::new(CallbackSlot::new()));
    let media_control_v2_slot: Arc<
        Mutex<CallbackSlot<FfiAetherMediaControl, dyn MediaControlV2Callback>>,
    > = Arc::new(Mutex::new(CallbackSlot::new()));
    let file_transfer_v2_slot: Arc<
        Mutex<CallbackSlot<FfiAetherFileTransferControl, dyn FileTransferV2Callback>>,
    > = Arc::new(Mutex::new(CallbackSlot::new()));
    let telemetry_v2_slot: Arc<
        Mutex<CallbackSlot<FfiAetherDeviceTelemetry, dyn TelemetryV2Callback>>,
    > = Arc::new(Mutex::new(CallbackSlot::new()));
    let remote_input_v2_slot: Arc<
        Mutex<CallbackSlot<FfiAetherRemoteInputControl, dyn RemoteInputV2Callback>>,
    > = Arc::new(Mutex::new(CallbackSlot::new()));
    let rezume_v2_slot: Arc<Mutex<CallbackSlot<FfiAetherRezumeHandoff, dyn RezumeV2Callback>>> =
        Arc::new(Mutex::new(CallbackSlot::new()));
    let notification_v2_slot: NotificationV2Slot = Arc::new(Mutex::new(QueuedCallbackSlot::new()));
    let drop_v2_slot: Arc<Mutex<CallbackSlot<FfiAetherDropMessage, dyn DropV2Callback>>> =
        Arc::new(Mutex::new(CallbackSlot::new()));
    let phone_control_v2_slot: PhoneControlV2Slot =
        Arc::new(Mutex::new(QueuedCallbackSlot::new()));
    let phone_data_v2_slot: PhoneDataV2Slot = Arc::new(Mutex::new(QueuedCallbackSlot::new()));
    let host_wol_info_slot: HostWolInfoSlot = Arc::new(Mutex::new(CallbackSlot::new()));
    let companion_v3_slot: CompanionV3Slot = Arc::new(Mutex::new(QueuedCallbackSlot::new()));
    let disconnected = Arc::new(AtomicBool::new(false));
    let rumble_cb_thread = Arc::clone(&rumble_callback);
    let latest_rumble_evt = Arc::clone(&latest_rumble);
    let cursor_cb_thread = Arc::clone(&cursor_shape_callback);
    let latest_cursor_evt = Arc::clone(&latest_cursor_shape);
    let laser_cb_thread = Arc::clone(&laser_ping_callback);
    let latest_laser_evt = Arc::clone(&latest_laser_ping);
    let clipboard_v2_cb_thread = Arc::clone(&clipboard_v2_slot);
    let clipboard_v2_evt = Arc::clone(&clipboard_v2_slot);
    let media_v2_cb_thread = Arc::clone(&media_control_v2_slot);
    let media_v2_evt = Arc::clone(&media_control_v2_slot);
    let file_transfer_v2_cb_thread = Arc::clone(&file_transfer_v2_slot);
    let file_transfer_v2_evt = Arc::clone(&file_transfer_v2_slot);
    let telemetry_v2_cb_thread = Arc::clone(&telemetry_v2_slot);
    let telemetry_v2_evt = Arc::clone(&telemetry_v2_slot);
    let remote_input_v2_cb_thread = Arc::clone(&remote_input_v2_slot);
    let remote_input_v2_evt = Arc::clone(&remote_input_v2_slot);
    let rezume_v2_cb_thread = Arc::clone(&rezume_v2_slot);
    let rezume_v2_evt = Arc::clone(&rezume_v2_slot);
    let notification_v2_cb_thread = Arc::clone(&notification_v2_slot);
    let notification_v2_evt = Arc::clone(&notification_v2_slot);
    let drop_v2_cb_thread = Arc::clone(&drop_v2_slot);
    let drop_v2_evt = Arc::clone(&drop_v2_slot);
    let phone_control_v2_cb_thread = Arc::clone(&phone_control_v2_slot);
    let phone_control_v2_evt = Arc::clone(&phone_control_v2_slot);
    let phone_data_v2_cb_thread = Arc::clone(&phone_data_v2_slot);
    let phone_data_v2_evt = Arc::clone(&phone_data_v2_slot);
    let host_wol_info_cb_thread = Arc::clone(&host_wol_info_slot);
    let host_wol_info_evt = Arc::clone(&host_wol_info_slot);
    let companion_v3_cb_thread = Arc::clone(&companion_v3_slot);
    let companion_v3_evt = Arc::clone(&companion_v3_slot);
    let disconnected_cb = Arc::clone(&disconnected);
    let disconnected_evt = Arc::clone(&disconnected);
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
                    ClientCallbackMsg::GamepadRumble(rumble) => {
                        let maybe_cb = rumble_cb_thread.lock().ok().and_then(|g| g.clone());
                        if let Some(rcb) = maybe_cb {
                            rcb.on_gamepad_rumble(rumble);
                        }
                    }
                    ClientCallbackMsg::CursorShape(shape) => {
                        let maybe_cb = cursor_cb_thread.lock().ok().and_then(|g| g.clone());
                        if let Some(ccb) = maybe_cb {
                            ccb.on_cursor_shape(shape);
                        }
                    }
                    ClientCallbackMsg::LaserPing(ping) => {
                        let maybe_cb = laser_cb_thread.lock().ok().and_then(|g| g.clone());
                        if let Some(lcb) = maybe_cb {
                            lcb.on_laser_ping(ping);
                        }
                    }
                    ClientCallbackMsg::ClipboardV2(payload) => {
                        let maybe_cb = clipboard_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(ccb) = maybe_cb {
                            ccb.on_clipboard_v2(payload);
                        }
                    }
                    ClientCallbackMsg::MediaControlV2(control) => {
                        let maybe_cb = media_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(mcb) = maybe_cb {
                            mcb.on_media_control_v2(control);
                        }
                    }
                    ClientCallbackMsg::FileTransferV2(control) => {
                        let maybe_cb = file_transfer_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(fcb) = maybe_cb {
                            fcb.on_file_transfer_v2(control);
                        }
                    }
                    ClientCallbackMsg::TelemetryV2(telemetry) => {
                        let maybe_cb = telemetry_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(tcb) = maybe_cb {
                            tcb.on_telemetry_v2(telemetry);
                        }
                    }
                    ClientCallbackMsg::RemoteInputV2(control) => {
                        let maybe_cb = remote_input_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(rcb) = maybe_cb {
                            rcb.on_remote_input_v2(control);
                        }
                    }
                    ClientCallbackMsg::RezumeV2(handoff) => {
                        let maybe_cb = rezume_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(zcb) = maybe_cb {
                            zcb.on_rezume_v2(handoff);
                        }
                    }
                    ClientCallbackMsg::NotificationV2(notification) => {
                        let maybe_cb = notification_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(ncb) = maybe_cb {
                            ncb.on_notification_v2(notification);
                        }
                    }
                    ClientCallbackMsg::DropV2(message) => {
                        let maybe_cb = drop_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(dcb) = maybe_cb {
                            dcb.on_drop_v2(message);
                        }
                    }
                    ClientCallbackMsg::PhoneControlV2(control) => {
                        let maybe_cb = phone_control_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(pcb) = maybe_cb {
                            pcb.on_phone_control_v2(control);
                        }
                    }
                    ClientCallbackMsg::PhoneDataV2(data) => {
                        let maybe_cb = phone_data_v2_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(pdb) = maybe_cb {
                            pdb.on_phone_data_v2(data);
                        }
                    }
                    ClientCallbackMsg::HostWolInfo {
                        mac_address,
                        lan_ip,
                    } => {
                        let maybe_cb = host_wol_info_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(wcb) = maybe_cb {
                            wcb.on_host_wol_info(mac_address, lan_ip);
                        }
                    }
                    ClientCallbackMsg::CompanionV3(packet) => {
                        let maybe_cb = companion_v3_cb_thread
                            .lock()
                            .ok()
                            .and_then(|g| g.callback.clone());
                        if let Some(ccb) = maybe_cb {
                            ccb.on_companion_v3(packet);
                        }
                    }
                    ClientCallbackMsg::Disconnected(reason) => {
                        disconnected_cb.store(true, Ordering::SeqCst);
                        if let Ok(mut g) = clipboard_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = media_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = file_transfer_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = telemetry_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = remote_input_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = rezume_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = notification_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = drop_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = phone_control_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = phone_data_v2_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = host_wol_info_cb_thread.lock() {
                            g.clear();
                        }
                        if let Ok(mut g) = companion_v3_cb_thread.lock() {
                            g.clear();
                        }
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
                ClientEvent::GamepadRumble {
                    controller_idx,
                    large_motor,
                    small_motor,
                } => {
                    let rumble = FfiGamepadRumble {
                        controller_idx,
                        large_motor,
                        small_motor,
                    };
                    if let Ok(mut guard) = latest_rumble_evt.lock() {
                        *guard = Some(rumble);
                    }
                    let _ = cb_tx.try_send(ClientCallbackMsg::GamepadRumble(rumble));
                }
                ClientEvent::CursorShape(shape) => {
                    let ffi_shape = FfiCursorShape::from(shape);
                    if let Ok(mut guard) = latest_cursor_evt.lock() {
                        *guard = Some(ffi_shape.clone());
                    }
                    send_reliable_client_cb(&cb_tx, ClientCallbackMsg::CursorShape(ffi_shape));
                }
                ClientEvent::LaserPing {
                    x_norm,
                    y_norm,
                    color_idx,
                } => {
                    let ping = FfiLaserPing {
                        x_norm,
                        y_norm,
                        color_idx,
                    };
                    if let Ok(mut guard) = latest_laser_evt.lock() {
                        *guard = Some(ping);
                    }
                    let _ = cb_tx.try_send(ClientCallbackMsg::LaserPing(ping));
                }
                ClientEvent::ClipboardV2(payload) => {
                    let ffi_clip = FfiAetherClipboard::from(payload);
                    let dedup_key = (ffi_clip.sha256_hex.clone(), ffi_clip.timestamp_ms);
                    let should_dispatch = if let Ok(mut guard) = clipboard_v2_evt.lock() {
                        if guard.dedup_key.as_ref() == Some(&dedup_key) {
                            false
                        } else {
                            guard.dedup_key = Some(dedup_key);
                            guard.latest = Some(ffi_clip.clone());
                            let has_cb = guard.callback.is_some();
                            guard.unseen = !has_cb;
                            has_cb
                        }
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(&cb_tx, ClientCallbackMsg::ClipboardV2(ffi_clip));
                    }
                }
                ClientEvent::MediaControlV2(control) => {
                    let ffi_ctrl = FfiAetherMediaControl::from(control);
                    let should_dispatch = if let Ok(mut guard) = media_v2_evt.lock() {
                        guard.latest = Some(merge_media_control_v2(
                            guard.latest.as_ref(),
                            &ffi_ctrl,
                        ));
                        let has_cb = guard.callback.is_some();
                        guard.unseen = !has_cb;
                        has_cb
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(
                            &cb_tx,
                            ClientCallbackMsg::MediaControlV2(ffi_ctrl),
                        );
                    }
                }
                ClientEvent::FileTransferV2(control) => {
                    let ffi_ft = FfiAetherFileTransferControl::from(control);
                    let should_dispatch = if let Ok(mut guard) = file_transfer_v2_evt.lock() {
                        guard.latest = Some(ffi_ft.clone());
                        let has_cb = guard.callback.is_some();
                        guard.unseen = !has_cb;
                        has_cb
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(
                            &cb_tx,
                            ClientCallbackMsg::FileTransferV2(ffi_ft),
                        );
                    }
                }
                ClientEvent::TelemetryV2(telemetry) => {
                    let ffi_tel = FfiAetherDeviceTelemetry::from(telemetry);
                    let should_dispatch = if let Ok(mut guard) = telemetry_v2_evt.lock() {
                        guard.latest = Some(ffi_tel);
                        let has_cb = guard.callback.is_some();
                        guard.unseen = !has_cb;
                        has_cb
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(
                            &cb_tx,
                            ClientCallbackMsg::TelemetryV2(ffi_tel),
                        );
                    }
                }
                ClientEvent::RemoteInputV2(control) => {
                    let ffi_ri = FfiAetherRemoteInputControl::from(control);
                    let should_dispatch = if let Ok(mut guard) = remote_input_v2_evt.lock() {
                        guard.latest = Some(ffi_ri);
                        let has_cb = guard.callback.is_some();
                        guard.unseen = !has_cb;
                        has_cb
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(
                            &cb_tx,
                            ClientCallbackMsg::RemoteInputV2(ffi_ri),
                        );
                    }
                }
                ClientEvent::KvmV2(_) => {}
                ClientEvent::RezumeV2(handoff) => {
                    let ffi_rez = FfiAetherRezumeHandoff::from(handoff);
                    let should_dispatch = if let Ok(mut guard) = rezume_v2_evt.lock() {
                        guard.latest = Some(ffi_rez.clone());
                        let has_cb = guard.callback.is_some();
                        guard.unseen = !has_cb;
                        has_cb
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(&cb_tx, ClientCallbackMsg::RezumeV2(ffi_rez));
                    }
                }
                ClientEvent::NotificationV2(notification) => {
                    let ffi_notif = FfiAetherNotificationBridge::from(notification);
                    let should_dispatch = if let Ok(mut guard) = notification_v2_evt.lock() {
                        guard.push_or_has_callback(&ffi_notif)
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(
                            &cb_tx,
                            ClientCallbackMsg::NotificationV2(ffi_notif),
                        );
                    }
                }
                ClientEvent::DropV2(message) => {
                    let ffi_drop = FfiAetherDropMessage::from(message);
                    let should_dispatch = if let Ok(mut guard) = drop_v2_evt.lock() {
                        guard.latest = Some(ffi_drop.clone());
                        let has_cb = guard.callback.is_some();
                        guard.unseen = !has_cb;
                        has_cb
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(&cb_tx, ClientCallbackMsg::DropV2(ffi_drop));
                    }
                }
                ClientEvent::PhoneControlV2(control) => {
                    let ffi_control = FfiAetherPhoneControl::from(control);
                    let should_dispatch = if let Ok(mut guard) = phone_control_v2_evt.lock() {
                        guard.push_or_has_callback(&ffi_control)
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(
                            &cb_tx,
                            ClientCallbackMsg::PhoneControlV2(ffi_control),
                        );
                    }
                }
                ClientEvent::PhoneDataV2(data) => {
                    let ffi_data = FfiAetherPhoneData::from(data);
                    let should_dispatch = if let Ok(mut guard) = phone_data_v2_evt.lock() {
                        guard.push_or_has_callback(&ffi_data)
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(&cb_tx, ClientCallbackMsg::PhoneDataV2(ffi_data));
                    }
                }
                ClientEvent::HostWolInfo {
                    mac_address,
                    lan_ip,
                } => {
                    let should_dispatch = if let Ok(mut guard) = host_wol_info_evt.lock() {
                        guard.latest = Some(HostWolInfoPayload {
                            mac_address: mac_address.clone(),
                            lan_ip: lan_ip.clone(),
                        });
                        let has_cb = guard.callback.is_some();
                        guard.unseen = !has_cb;
                        has_cb
                    } else {
                        false
                    };
                    if should_dispatch {
                        send_reliable_client_cb(
                            &cb_tx,
                            ClientCallbackMsg::HostWolInfo {
                                mac_address,
                                lan_ip,
                            },
                        );
                    }
                }
                ClientEvent::CompanionV3(packet) => {
                    let ffi_pkt = FfiAetherCompanionPacket::from(packet);
                    let maybe_dispatch = if let Ok(mut guard) = companion_v3_evt.lock() {
                        if guard.callback.is_some() {
                            Some(ffi_pkt)
                        } else {
                            if guard.unseen_queue.len() >= MAX_COMPANION_V3_UNSEEN_QUEUE {
                                guard.unseen_queue.pop_front();
                            }
                            guard.unseen_queue.push_back(ffi_pkt);
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(out_pkt) = maybe_dispatch {
                        send_reliable_client_cb(&cb_tx, ClientCallbackMsg::CompanionV3(out_pkt));
                    }
                }
                ClientEvent::Disconnected { reason } => {
                    disconnected_evt.store(true, Ordering::SeqCst);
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
        mic_encoder: Arc::new(Mutex::new(None)),
        mic_seq: AtomicU16::new(0),
        latest_rumble,
        rumble_callback,
        latest_cursor_shape,
        cursor_shape_callback,
        latest_laser_ping,
        laser_ping_callback,
        clipboard_v2_slot,
        media_control_v2_slot,
        file_transfer_v2_slot,
        telemetry_v2_slot,
        remote_input_v2_slot,
        rezume_v2_slot,
        notification_v2_slot,
        drop_v2_slot,
        phone_control_v2_slot,
        phone_data_v2_slot,
        host_wol_info_slot,
        companion_v3_slot,
        disconnected,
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

    /// Connects a QUIC session through an E2E zero-knowledge `RLY1` UDP relay server
    /// (`relay_addr` as `host:port`, `session_token_hex` as 32-char hex representing 16 bytes).
    #[uniffi::constructor]
    #[allow(clippy::too_many_arguments)]
    pub fn connect_via_relay(
        relay_addr: String,
        session_token_hex: String,
        cert_sha256: Option<String>,
        pairing_code: Option<String>,
        client_name: String,
        preferred_codec: FfiCodec,
        profile: FfiQualityProfile,
        callback: Box<dyn ClientSessionCallback>,
    ) -> Result<Arc<Self>, FfiError> {
        let rt = shared_runtime()?;
        let relay_sock_addr = resolve_host_port_addr(&relay_addr, DEFAULT_RELAY_PORT)?;
        let token = decode_hex_relay_token(&session_token_hex)?;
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
            .block_on(QuicClientSession::connect_via_udp_relay(
                relay_sock_addr,
                token,
                cert_sha256.as_deref(),
                hello,
                prof,
            ))
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })?;

        finish_client_session(rt, session, events, callback)
    }

    /// Connects a QUIC session using a pre-bound [`VeloxPunchSocketHandle`] (STUN + UDP
    /// hole-punch + QUIC on the exact same NAT port pinhole).
    #[uniffi::constructor]
    #[allow(clippy::too_many_arguments)]
    pub fn connect_with_punch_socket(
        punch_socket: Arc<VeloxPunchSocketHandle>,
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
        let std_sock = punch_socket.take_socket(server_addr.is_ipv6())?;

        // Final short punch burst immediately before QUIC Initial packets on the same UDP socket.
        for idx in 0..3 {
            let _ = std_sock.send_to(VELOX_PUNCH_MAGIC, server_addr);
            if idx < 2 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }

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
            .block_on(QuicClientSession::connect_on_socket(
                std_sock,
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
            let push_res = match send_push_stream(
                send,
                recv,
                transfer_id,
                &bundle,
                smart_exclude,
                false,
                Some(Arc::clone(&cancel)),
                Some(Arc::new(move |p| update_tracked_progress(&state_cb, p))),
            )
            .await
            {
                Err(FileSyncError::ResumeHandshakeUnsupported)
                    if !cancel.load(Ordering::Relaxed) =>
                {
                    match session.open_file_transfer_stream().await {
                        Ok((s2, r2)) => {
                            let state_cb2 = Arc::clone(&state);
                            send_push_stream_legacy(
                                s2,
                                r2,
                                transfer_id,
                                &bundle,
                                smart_exclude,
                                false,
                                Some(cancel),
                                Some(Arc::new(move |p| update_tracked_progress(&state_cb2, p))),
                                None,
                            )
                            .await
                        }
                        Err(e) => Err(FileSyncError::Remote(e.to_string())),
                    }
                }
                other => other,
            };
            match push_res {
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
            let push_res = match send_push_stream(
                send,
                recv,
                transfer_id,
                &bundle,
                smart_exclude,
                false,
                Some(Arc::clone(&cancel)),
                Some(Arc::new(move |p| update_tracked_progress(&state_cb, p))),
            )
            .await
            {
                Err(FileSyncError::ResumeHandshakeUnsupported)
                    if !cancel.load(Ordering::Relaxed) =>
                {
                    match session.open_file_transfer_stream().await {
                        Ok((s2, r2)) => {
                            let state_cb2 = Arc::clone(&state);
                            send_push_stream_legacy(
                                s2,
                                r2,
                                transfer_id,
                                &bundle,
                                smart_exclude,
                                false,
                                Some(cancel),
                                Some(Arc::new(move |p| update_tracked_progress(&state_cb2, p))),
                                None,
                            )
                            .await
                        }
                        Err(e) => Err(FileSyncError::Remote(e.to_string())),
                    }
                }
                other => other,
            };
            match push_res {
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
            let pull_res = match request_pull_stream(
                send,
                recv,
                transfer_id,
                &remote_clean,
                smart_exclude,
                &dest_path,
                Some(Arc::clone(&cancel)),
                Some(Arc::new(move |p| update_tracked_progress(&state_cb, p))),
            )
            .await
            {
                Err(FileSyncError::ResumeHandshakeUnsupported)
                    if !cancel.load(Ordering::Relaxed) =>
                {
                    match session.open_file_transfer_stream().await {
                        Ok((s2, r2)) => {
                            let state_cb2 = Arc::clone(&state);
                            request_pull_stream_legacy(
                                s2,
                                r2,
                                transfer_id,
                                &remote_clean,
                                smart_exclude,
                                &dest_path,
                                Some(cancel),
                                Some(Arc::new(move |p| update_tracked_progress(&state_cb2, p))),
                            )
                            .await
                        }
                        Err(e) => Err(FileSyncError::Remote(e.to_string())),
                    }
                }
                other => other,
            };
            match pull_res {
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

    pub fn send_power_action(&self, action: FfiRemotePowerAction) -> Result<(), FfiError> {
        self.session
            .send_power_action(action.into())
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    pub fn set_host_volume(&self, level_percent: u8, muted: bool) -> Result<(), FfiError> {
        self.session
            .set_host_volume(level_percent, muted)
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    pub fn send_media_action(&self, action: FfiRemoteMediaAction) -> Result<(), FfiError> {
        self.session
            .send_media_action(action.into())
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    pub fn send_open_url(&self, url: String) -> Result<(), FfiError> {
        self.session
            .send_open_url(url)
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    pub fn set_kvm_only_mode(&self, kvm_only: bool) -> Result<(), FfiError> {
        self.session
            .set_kvm_only_mode(kvm_only)
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    pub fn set_privacy_mode(&self, enabled: bool) -> Result<(), FfiError> {
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.set_privacy_mode(enabled),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "set_privacy_mode timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn set_chroma_mode(&self, mode: FfiChromaMode) -> Result<(), FfiError> {
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.set_chroma_mode(mode.into()),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "set_chroma_mode timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn send_gamepad_state(&self, state: FfiGamepadState) -> Result<(), FfiError> {
        self.session
            .send_gamepad_state(state.into())
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    /// Encodes a 20 ms 48 kHz mono PCM frame (960 `i16` LE samples = 1920 bytes) via pure-Rust
    /// Opus (`mousiki`) and transmits it as a `0x4D` microphone QUIC datagram to the Host.
    pub fn send_mic_pcm(&self, pcm_i16_le: Vec<u8>) -> Result<(), FfiError> {
        if pcm_i16_le.len() != MIC_FRAME_PCM_LE_BYTES {
            return Err(FfiError::ConnectionFailed {
                detail: format!(
                    "invalid mic PCM frame length: expected {} bytes (960 mono i16 LE samples @ 48kHz), got {}",
                    MIC_FRAME_PCM_LE_BYTES,
                    pcm_i16_le.len()
                ),
            });
        }
        let opus_bytes = {
            let mut guard = self.mic_encoder.lock().map_err(|_| FfiError::ConnectionFailed {
                detail: "mic encoder lock poisoned".to_owned(),
            })?;
            if guard.is_none() {
                *guard = Some(
                    OpusMonoEncoder::new(MIC_DEFAULT_BITRATE_BPS).map_err(|e| {
                        FfiError::ConnectionFailed {
                            detail: e.to_string(),
                        }
                    })?,
                );
            }
            let enc = guard.as_mut().ok_or_else(|| FfiError::ConnectionFailed {
                detail: "mic encoder unavailable".to_owned(),
            })?;
            enc.encode_pcm_le(&pcm_i16_le)
                .map_err(|e| FfiError::ConnectionFailed {
                    detail: e.to_string(),
                })?
        };
        let seq = self.mic_seq.fetch_add(1, Ordering::Relaxed);
        self.session
            .send_mic_audio(seq, &opus_bytes)
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })
    }

    pub fn set_gamepad_rumble_callback(&self, callback: Option<Box<dyn GamepadRumbleCallback>>) {
        if let Ok(mut guard) = self.rumble_callback.lock() {
            *guard = callback.map(Arc::from);
        }
    }

    pub fn poll_gamepad_rumble(&self) -> Option<FfiGamepadRumble> {
        self.latest_rumble.lock().ok().and_then(|mut g| g.take())
    }

    pub fn set_cursor_shape_callback(&self, callback: Option<Box<dyn CursorShapeCallback>>) {
        let has_cb = callback.is_some();
        if let Ok(mut guard) = self.cursor_shape_callback.lock() {
            *guard = callback.map(Arc::from);
        }
        if has_cb {
            if let Some(cached) = self
                .latest_cursor_shape
                .lock()
                .ok()
                .and_then(|g| g.clone())
            {
                if let Err(TrySendError::Full(unsent)) =
                    self.cb_tx.try_send(ClientCallbackMsg::CursorShape(cached))
                {
                    if let Ok(rt) = shared_runtime() {
                        let tx = self.cb_tx.clone();
                        rt.spawn_blocking(move || {
                            let _ = tx.send(unsent);
                        });
                    }
                }
            }
        }
    }

    pub fn poll_cursor_shape(&self) -> Option<FfiCursorShape> {
        self.latest_cursor_shape
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    pub fn set_laser_ping_callback(&self, callback: Option<Box<dyn LaserPingCallback>>) {
        if let Ok(mut guard) = self.laser_ping_callback.lock() {
            *guard = callback.map(Arc::from);
        }
    }

    pub fn poll_laser_ping(&self) -> Option<FfiLaserPing> {
        self.latest_laser_ping
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    pub fn set_clipboard_v2_callback(&self, cb: Option<Box<dyn ClipboardV2Callback>>) {
        let replay = if let Ok(mut guard) = self.clipboard_v2_slot.lock() {
            let has_cb = cb.is_some();
            guard.callback = cb.map(Arc::from);
            if has_cb && guard.unseen {
                guard.unseen = false;
                guard.latest.clone()
            } else {
                None
            }
        } else {
            None
        };
        if let Some(cached) = replay {
            send_to_client_cb_blocking_fallback(&self.cb_tx, ClientCallbackMsg::ClipboardV2(cached));
        }
    }

    pub fn set_media_control_v2_callback(&self, cb: Option<Box<dyn MediaControlV2Callback>>) {
        let replay = if let Ok(mut guard) = self.media_control_v2_slot.lock() {
            let has_cb = cb.is_some();
            guard.callback = cb.map(Arc::from);
            if has_cb && guard.unseen {
                guard.unseen = false;
                guard.latest.clone()
            } else {
                None
            }
        } else {
            None
        };
        if let Some(cached) = replay {
            send_to_client_cb_blocking_fallback(
                &self.cb_tx,
                ClientCallbackMsg::MediaControlV2(cached),
            );
        }
    }

    pub fn set_file_transfer_v2_callback(&self, cb: Option<Box<dyn FileTransferV2Callback>>) {
        let replay = if let Ok(mut guard) = self.file_transfer_v2_slot.lock() {
            let has_cb = cb.is_some();
            guard.callback = cb.map(Arc::from);
            if has_cb && guard.unseen {
                guard.unseen = false;
                guard.latest.clone()
            } else {
                None
            }
        } else {
            None
        };
        if let Some(cached) = replay {
            send_to_client_cb_blocking_fallback(
                &self.cb_tx,
                ClientCallbackMsg::FileTransferV2(cached),
            );
        }
    }

    pub fn set_telemetry_v2_callback(&self, cb: Option<Box<dyn TelemetryV2Callback>>) {
        let replay = if let Ok(mut guard) = self.telemetry_v2_slot.lock() {
            let has_cb = cb.is_some();
            guard.callback = cb.map(Arc::from);
            if has_cb && guard.unseen {
                guard.unseen = false;
                guard.latest
            } else {
                None
            }
        } else {
            None
        };
        if let Some(cached) = replay {
            send_to_client_cb_blocking_fallback(
                &self.cb_tx,
                ClientCallbackMsg::TelemetryV2(cached),
            );
        }
    }

    pub fn set_remote_input_v2_callback(&self, cb: Option<Box<dyn RemoteInputV2Callback>>) {
        let replay = if let Ok(mut guard) = self.remote_input_v2_slot.lock() {
            let has_cb = cb.is_some();
            guard.callback = cb.map(Arc::from);
            if has_cb && guard.unseen {
                guard.unseen = false;
                guard.latest
            } else {
                None
            }
        } else {
            None
        };
        if let Some(cached) = replay {
            send_to_client_cb_blocking_fallback(
                &self.cb_tx,
                ClientCallbackMsg::RemoteInputV2(cached),
            );
        }
    }

    pub fn set_rezume_v2_callback(&self, cb: Option<Box<dyn RezumeV2Callback>>) {
        let replay = if let Ok(mut guard) = self.rezume_v2_slot.lock() {
            if self.disconnected.load(Ordering::Acquire) {
                guard.clear();
                None
            } else {
                let has_cb = cb.is_some();
                guard.callback = cb.map(Arc::from);
                if has_cb && guard.unseen {
                    guard.unseen = false;
                    guard.latest.clone()
                } else {
                    None
                }
            }
        } else {
            None
        };
        if let Some(cached) = replay {
            send_to_client_cb_blocking_fallback(&self.cb_tx, ClientCallbackMsg::RezumeV2(cached));
        }
    }

    pub fn set_notification_v2_callback(&self, cb: Option<Box<dyn NotificationV2Callback>>) {
        let replay: Vec<FfiAetherNotificationBridge> =
            if let Ok(mut guard) = self.notification_v2_slot.lock() {
                if self.disconnected.load(Ordering::Acquire) {
                    guard.clear();
                    Vec::new()
                } else {
                    let has_cb = cb.is_some();
                    guard.callback = cb.map(Arc::from);
                    if has_cb && !guard.unseen_queue.is_empty() {
                        guard.unseen_queue.drain(..).collect()
                    } else {
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
        for item in replay {
            send_to_client_cb_blocking_fallback(
                &self.cb_tx,
                ClientCallbackMsg::NotificationV2(item),
            );
        }
    }

    pub fn set_drop_v2_callback(&self, cb: Option<Box<dyn DropV2Callback>>) {
        let replay = if let Ok(mut guard) = self.drop_v2_slot.lock() {
            if self.disconnected.load(Ordering::Acquire) {
                guard.clear();
                None
            } else {
                let has_cb = cb.is_some();
                guard.callback = cb.map(Arc::from);
                if has_cb && guard.unseen {
                    guard.unseen = false;
                    guard.latest.clone()
                } else {
                    None
                }
            }
        } else {
            None
        };
        if let Some(cached) = replay {
            send_to_client_cb_blocking_fallback(&self.cb_tx, ClientCallbackMsg::DropV2(cached));
        }
    }

    pub fn send_drop_v2(&self, message: FfiAetherDropMessage) -> Result<(), FfiError> {
        let core_msg: AetherDropMessage = message.into();
        core_msg.validate().map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })?;
        if self.disconnected.load(Ordering::Acquire) {
            return Err(FfiError::ConnectionFailed {
                detail: "session is disconnected".to_owned(),
            });
        }
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), self.session.send_drop_v2(core_msg))
                .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_drop_v2 timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn set_phone_control_v2_callback(&self, cb: Option<Box<dyn PhoneControlV2Callback>>) {
        let replay: Vec<FfiAetherPhoneControl> =
            if let Ok(mut guard) = self.phone_control_v2_slot.lock() {
                if self.disconnected.load(Ordering::Acquire) {
                    guard.clear();
                    Vec::new()
                } else {
                    let has_cb = cb.is_some();
                    guard.callback = cb.map(Arc::from);
                    if has_cb && !guard.unseen_queue.is_empty() {
                        guard.unseen_queue.drain(..).collect()
                    } else {
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
        for item in replay {
            send_to_client_cb_blocking_fallback(
                &self.cb_tx,
                ClientCallbackMsg::PhoneControlV2(item),
            );
        }
    }

    pub fn send_phone_control_v2(&self, control: FfiAetherPhoneControl) -> Result<(), FfiError> {
        let core_control: AetherPhoneControl = control.into();
        core_control
            .validate()
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })?;
        if self.disconnected.load(Ordering::Acquire) {
            return Err(FfiError::ConnectionFailed {
                detail: "session is disconnected".to_owned(),
            });
        }
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.send_phone_control_v2(core_control),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_phone_control_v2 timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn set_phone_data_v2_callback(&self, cb: Option<Box<dyn PhoneDataV2Callback>>) {
        let replay: Vec<FfiAetherPhoneData> = if let Ok(mut guard) = self.phone_data_v2_slot.lock()
        {
            if self.disconnected.load(Ordering::Acquire) {
                guard.clear();
                Vec::new()
            } else {
                let has_cb = cb.is_some();
                guard.callback = cb.map(Arc::from);
                if has_cb && !guard.unseen_queue.is_empty() {
                    guard.unseen_queue.drain(..).collect()
                } else {
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        for item in replay {
            send_to_client_cb_blocking_fallback(&self.cb_tx, ClientCallbackMsg::PhoneDataV2(item));
        }
    }

    pub fn set_host_wol_info_callback(&self, cb: Option<Box<dyn HostWolInfoCallback>>) {
        let replay = if let Ok(mut guard) = self.host_wol_info_slot.lock() {
            if self.disconnected.load(Ordering::Acquire) {
                guard.clear();
                None
            } else {
                let has_cb = cb.is_some();
                guard.callback = cb.map(Arc::from);
                if has_cb && guard.unseen {
                    guard.unseen = false;
                    guard.latest.clone()
                } else {
                    None
                }
            }
        } else {
            None
        };
        if let Some(cached) = replay {
            send_to_client_cb_blocking_fallback(
                &self.cb_tx,
                ClientCallbackMsg::HostWolInfo {
                    mac_address: cached.mac_address,
                    lan_ip: cached.lan_ip,
                },
            );
        }
    }

    pub fn send_phone_data_v2(&self, data: FfiAetherPhoneData) -> Result<(), FfiError> {
        let core_data: AetherPhoneData = data.into();
        core_data
            .validate()
            .map_err(|e| FfiError::ConnectionFailed {
                detail: e.to_string(),
            })?;
        if self.disconnected.load(Ordering::Acquire) {
            return Err(FfiError::ConnectionFailed {
                detail: "session is disconnected".to_owned(),
            });
        }
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                self.session.send_phone_data_v2(core_data),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_phone_data_v2 timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn set_companion_v3_callback(&self, cb: Option<Box<dyn CompanionV3Callback>>) {
        let replay: Vec<FfiAetherCompanionPacket> =
            if let Ok(mut guard) = self.companion_v3_slot.lock() {
                if self.disconnected.load(Ordering::Acquire) {
                    guard.clear();
                    Vec::new()
                } else {
                    let has_cb = cb.is_some();
                    guard.callback = cb.map(Arc::from);
                    if has_cb && !guard.unseen_queue.is_empty() {
                        guard.unseen_queue.drain(..).collect()
                    } else {
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
        for pkt in replay {
            send_to_client_cb_blocking_fallback(&self.cb_tx, ClientCallbackMsg::CompanionV3(pkt));
        }
    }

    pub fn send_companion_v3(&self, packet: FfiAetherCompanionPacket) -> Result<(), FfiError> {
        let core_pkt = AetherCompanionPacket::try_from(packet)?;
        core_pkt.validate().map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })?;
        if self.disconnected.load(Ordering::Acquire) {
            return Err(FfiError::ConnectionFailed {
                detail: "session is disconnected".to_owned(),
            });
        }
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                self.session.send_companion_v3(core_pkt),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_companion_v3 timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn send_rezume_v2(&self, handoff: FfiAetherRezumeHandoff) -> Result<(), FfiError> {
        let core_handoff: AetherRezumeHandoff = handoff.into();
        core_handoff.validate().map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })?;
        if self.disconnected.load(Ordering::Acquire) {
            return Err(FfiError::ConnectionFailed {
                detail: "session is disconnected".to_owned(),
            });
        }
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.send_rezume_v2(core_handoff),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_rezume_v2 timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn send_notification_v2(
        &self,
        notification: FfiAetherNotificationBridge,
    ) -> Result<(), FfiError> {
        let core_notif: AetherNotificationBridge = notification.into();
        core_notif.validate().map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })?;
        if self.disconnected.load(Ordering::Acquire) {
            return Err(FfiError::ConnectionFailed {
                detail: "session is disconnected".to_owned(),
            });
        }
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.send_notification_v2(core_notif),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_notification_v2 timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn send_telemetry_v2(&self, telemetry: FfiAetherDeviceTelemetry) -> Result<(), FfiError> {
        let core_tel: AetherDeviceTelemetry = telemetry.into();
        core_tel.validate().map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })?;
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.send_telemetry_v2(core_tel),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_telemetry_v2 timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn send_remote_input_v2(
        &self,
        control: FfiAetherRemoteInputControl,
    ) -> Result<(), FfiError> {
        let core_ctrl: AetherRemoteInputControl = control.into();
        core_ctrl.validate().map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })?;
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.send_remote_input_v2(core_ctrl),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_remote_input_v2 timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn get_current_rtt_ms(&self) -> u16 {
        if self.disconnected.load(Ordering::Acquire) {
            return 0;
        }
        self.session.current_rtt_ms()
    }

    pub fn send_clipboard_v2_text(
        &self,
        text: String,
        source_device: String,
    ) -> Result<(), FfiError> {
        let timestamp_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let payload = build_aether_clipboard_payload(&text, &source_device, timestamp_ms)
            .ok_or_else(|| FfiError::ConnectionFailed {
                detail: "invalid or oversized clipboard text for ClipboardV2".to_owned(),
            })?;
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.send_clipboard_v2(payload),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_clipboard_v2_text timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })?;
        if let Ok(mut guard) = self.clipboard_v2_slot.lock() {
            guard.dedup_key = None;
        }
        Ok(())
    }

    pub fn send_media_control_v2(
        &self,
        command: Option<FfiRemoteMediaAction>,
        volume_percent: Option<u8>,
        muted: Option<bool>,
    ) -> Result<(), FfiError> {
        if command.is_none() && volume_percent.is_none() && muted.is_none() {
            return Err(FfiError::ConnectionFailed {
                detail: "media_control_v2 requires command, volume_percent, or muted".to_owned(),
            });
        }
        if matches!(volume_percent, Some(v) if v > 100 && v != HOST_VOLUME_KEEP_LEVEL) {
            return Err(FfiError::ConnectionFailed {
                detail: "volume_percent must be 0..=100 or 255 (keep level)".to_owned(),
            });
        }
        let control = AetherMediaControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            command: command.map(Into::into),
            volume_percent,
            muted,
            playback_state: None,
        };
        control.validate().map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })?;
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.send_media_control_v2(control),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_media_control_v2 timed out".to_owned(),
        })?
        .map_err(|e| FfiError::ConnectionFailed {
            detail: e.to_string(),
        })
    }

    pub fn send_laser_ping(
        &self,
        x_norm: u16,
        y_norm: u16,
        color_idx: u8,
    ) -> Result<(), FfiError> {
        let rt = shared_runtime()?;
        rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                self.session.send_laser_ping(x_norm, y_norm, color_idx),
            )
            .await
        })
        .map_err(|_| FfiError::ConnectionFailed {
            detail: "send_laser_ping timed out".to_owned(),
        })?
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
        self.disconnected.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.clipboard_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.media_control_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.file_transfer_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.telemetry_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.remote_input_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.rezume_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.notification_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.drop_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.phone_control_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.phone_data_v2_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.host_wol_info_slot.lock() {
            guard.clear();
        }
        if let Ok(mut guard) = self.companion_v3_slot.lock() {
            guard.clear();
        }
        self.session.disconnect("client disconnected");
    }
}

impl Drop for VeloxClientHandle {
    fn drop(&mut self) {
        self.disconnect();
    }
}

type SignalingRxSlot = Arc<tokio::sync::Mutex<mpsc::Receiver<(SocketAddr, Vec<u8>)>>>;

#[derive(uniffi::Object)]
pub struct VeloxPhoneHostHandle {
    local_port: u16,
    cert_sha256: String,
    pairing_code: String,
    server: RwLock<Option<Arc<QuicHostServer>>>,
    signaling_rx: Option<SignalingRxSlot>,
    video_tx: mpsc::Sender<OutboundVideoFrame>,
    clipboard_tx: mpsc::Sender<ClipboardPayload>,
    file_receive_dir: Arc<RwLock<Option<PathBuf>>>,
    inbound_grants: Arc<RwLock<Vec<FfiInboundFriendGrant>>>,
    approval_callback: Arc<Mutex<Option<Arc<dyn PhoneConnectionApprovalCallback>>>>,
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

        let std_sock = velox_core::bind_dual_stack_udp(bind_port)
            .or_else(|_| std::net::UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], bind_port))))
            .map_err(|e| FfiError::HostError {
                detail: format!("failed to bind phone host UDP socket on port {bind_port}: {e}"),
            })?;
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
            .block_on(async { QuicHostServer::bind_with_socket(std_sock, identity, cfg).await })
            .map_err(|e| FfiError::HostError {
                detail: e.to_string(),
            })?;

        let server = Arc::new(server);
        let signaling_rx = server
            .take_signaling_rx()
            .map(|rx| Arc::new(tokio::sync::Mutex::new(rx)));
        let file_receive_dir: Arc<RwLock<Option<PathBuf>>> = Arc::new(RwLock::new(None));
        let inbound_grants: Arc<RwLock<Vec<FfiInboundFriendGrant>>> =
            Arc::new(RwLock::new(Vec::new()));
        let approval_callback: Arc<Mutex<Option<Arc<dyn PhoneConnectionApprovalCallback>>>> =
            Arc::new(Mutex::new(None));
        let transfer_state: Arc<Mutex<TransferState>> =
            Arc::new(Mutex::new(TransferState::default()));
        let active_cancels: Arc<Mutex<Vec<Weak<AtomicBool>>>> = Arc::new(Mutex::new(Vec::new()));

        // Wire constant-time inbound friend grant authorization + AskApproval prompt callback.
        {
            let grants_slot = Arc::clone(&inbound_grants);
            let approval_slot = Arc::clone(&approval_callback);
            server.set_auth_hook(Some(Arc::new(move |req| {
                let provided = req.provided_code.trim();
                if provided.is_empty() {
                    return HostAuthDecision::Deny("invalid pairing code".to_owned());
                }
                let snapshot = grants_slot
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                // Scan ALL inbound grants with constant-time comparison (zero short-circuiting).
                let mut matched: Option<FfiInboundFriendGrant> = None;
                for grant in snapshot {
                    let sec = grant.secret.trim();
                    let is_eq =
                        !sec.is_empty() && constant_time_eq(sec.as_bytes(), provided.as_bytes());
                    if is_eq && matched.is_none() {
                        matched = Some(grant);
                    }
                }
                let Some(grant) = matched else {
                    return HostAuthDecision::Deny("invalid pairing code".to_owned());
                };
                match FriendAccess::parse_str(&grant.access) {
                    Some(FriendAccess::Unattended) => HostAuthDecision::AllowFullControl,
                    Some(FriendAccess::ViewOnly) => HostAuthDecision::AllowViewOnly,
                    Some(FriendAccess::AskApproval) => {
                        let cb = approval_slot.lock().ok().and_then(|g| g.clone());
                        let Some(cb) = cb else {
                            return HostAuthDecision::Deny(
                                "Approvazione richiesta sul telefono".to_owned(),
                            );
                        };
                        let decision = cb.on_connection_approval(
                            req.client_name,
                            req.remote_addr.to_string(),
                            grant.name,
                        );
                        match decision.trim().to_ascii_lowercase().as_str() {
                            "allow" => HostAuthDecision::AllowFullControl,
                            "view_only" | "viewonly" => HostAuthDecision::AllowViewOnly,
                            _ => HostAuthDecision::Deny(
                                "Connessione rifiutata dal telefono".to_owned(),
                            ),
                        }
                    }
                    None => HostAuthDecision::Deny("invalid pairing code".to_owned()),
                }
            })));
        }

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
                    | HostEvent::AudioMuteChanged(_)
                    | HostEvent::PowerAction(_)
                    | HostEvent::SetHostVolume { .. }
                    | HostEvent::MediaAction(_)
                    | HostEvent::OpenUrl(_)
                    | HostEvent::SessionModeChanged { .. }
                    | HostEvent::PrivacyModeChanged { .. }
                    | HostEvent::ChromaModeChanged { .. }
                    | HostEvent::GamepadState(_)
                    | HostEvent::MicAudioPacket { .. }
                    | HostEvent::LaserPing { .. }
                    | HostEvent::ClipboardV2 { .. }
                    | HostEvent::FileTransferV2 { .. }
                    | HostEvent::MediaControlV2 { .. }
                    | HostEvent::TelemetryV2 { .. }
                    | HostEvent::RemoteInputV2 { .. }
                    | HostEvent::KvmV2 { .. }
                    | HostEvent::RezumeV2 { .. }
                    | HostEvent::NotificationV2 { .. }
                    | HostEvent::DropV2 { .. }
                    | HostEvent::PhoneControlV2 { .. }
                    | HostEvent::PhoneDataV2 { .. }
                    | HostEvent::CompanionV3 { .. } => {}
                }
            }
        });

        let local_port = server.local_addr().port();
        let cert_sha256 = server.cert_sha256().to_owned();
        let pairing_code = server.pairing_code().to_owned();

        Ok(Arc::new(Self {
            local_port,
            cert_sha256,
            pairing_code,
            server: RwLock::new(Some(server)),
            signaling_rx,
            video_tx,
            clipboard_tx,
            file_receive_dir,
            inbound_grants,
            approval_callback,
            transfer_state,
            active_cancels,
            shutdown_tx,
        }))
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub fn cert_sha256(&self) -> String {
        self.cert_sha256.clone()
    }

    pub fn pairing_code(&self) -> String {
        self.pairing_code.clone()
    }

    /// Sets or clears a permanent personal access key (4..=64 printable chars) accepted alongside
    /// the one-time pairing PIN so PCs/phones can connect unattended without reading a new PIN.
    pub fn set_access_key(&self, access_key: Option<String>) -> bool {
        self.server
            .read()
            .ok()
            .and_then(|g| g.clone())
            .is_some_and(|srv| srv.set_persistent_access_key(access_key.as_deref()))
    }

    /// Sets or clears an optional callback invoked on incoming encrypted TLS 1.3 friend requests.
    /// When `None`, incoming friend requests are cleanly rejected without disturbing active streams.
    pub fn set_friend_request_callback(
        &self,
        callback: Option<Box<dyn PhoneFriendRequestCallback>>,
    ) {
        let Some(srv) = self.server.read().ok().and_then(|g| g.clone()) else {
            return;
        };
        match callback {
            Some(cb) => {
                let cb: Arc<dyn PhoneFriendRequestCallback> = Arc::from(cb);
                srv.set_friend_request_hook(Some(Arc::new(move |req| {
                    let ffi_req = FfiIncomingFriendRequest {
                        remote_addr: req.remote_addr.to_string(),
                        from_tag: req.from_tag,
                        from_velox_id: req.from_velox_id,
                        from_name: req.from_name,
                        from_os: req.from_os,
                        from_port: req.from_port,
                        from_lan_ip: req.from_lan_ip,
                        from_tailscale_ip: req.from_tailscale_ip,
                        from_cert_sha256: req.from_cert_sha256,
                        proposed_secret: req.proposed_secret,
                        security_code: req.security_code,
                    };
                    let dec = cb.on_friend_request(ffi_req);
                    if dec.accepted {
                        let access = FriendAccess::parse_str(&dec.access)
                            .unwrap_or(FriendAccess::AskApproval);
                        FriendRequestDecision::Accept {
                            access,
                            host_tag: dec.host_tag,
                            host_velox_id: dec.host_velox_id,
                            host_name: dec.host_name,
                            host_os: dec.host_os,
                            granted_secret: dec.granted_secret,
                        }
                    } else {
                        let reason = if dec.reject_reason.trim().is_empty() {
                            "Richiesta rifiutata".to_owned()
                        } else {
                            dec.reject_reason
                        };
                        FriendRequestDecision::Reject(reason)
                    }
                })));
            }
            None => srv.set_friend_request_hook(None),
        }
    }

    /// Updates the authorized inbound friend grants checked via constant-time comparison when
    /// remote friends connect to this Android Phone Host using their friend secret.
    pub fn set_inbound_friend_grants(&self, grants: Vec<FfiInboundFriendGrant>) {
        if let Ok(mut guard) = self.inbound_grants.write() {
            *guard = grants;
        }
    }

    /// Sets or clears the callback invoked for friends with `ask_approval` access.
    pub fn set_connection_approval_callback(
        &self,
        callback: Option<Box<dyn PhoneConnectionApprovalCallback>>,
    ) {
        if let Ok(mut guard) = self.approval_callback.lock() {
            *guard = callback.map(Arc::from);
        }
    }

    pub fn pairing_uri(&self, advertised_host: String) -> Result<String, FfiError> {
        let srv = self
            .server
            .read()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| FfiError::HostError {
                detail: "phone host is stopped".to_owned(),
            })?;
        srv.pairing_uri(advertised_host.trim())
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

    /// Sends a burst of 4 `VELOX_PUNCH_V1` UDP hole-punch datagrams directly from this Phone
    /// Host's live QUIC UDP socket to `target_addr` (`"ip:port"`), opening the NAT pinhole and
    /// allowlisting that peer IP in the pre-QUIC stealth blackhole filter.
    pub fn send_punch_to_peer(&self, target_addr: String) -> Result<(), FfiError> {
        let target = validate_punch_target_addr(&target_addr, false)
            .map_err(|detail| FfiError::InvalidAddress { detail })?;
        let srv = self
            .server
            .read()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| FfiError::HostError {
                detail: "phone host is stopped".to_owned(),
            })?;
        let targets = punch_neighbor_targets(target);
        for wave in 0..6u8 {
            if *self.shutdown_tx.borrow() {
                return Err(FfiError::HostError {
                    detail: "phone host is stopped".to_owned(),
                });
            }
            for &dst in &targets {
                let res = srv.send_raw_udp(dst, VELOX_PUNCH_MAGIC);
                if dst == target {
                    res.map_err(|e| FfiError::HostError {
                        detail: format!("failed to send punch datagram: {e}"),
                    })?;
                }
            }
            if wave < 5 {
                std::thread::sleep(Duration::from_millis(35));
            }
        }
        Ok(())
    }

    /// Discovers this Phone Host's live public NAT `ip:port` via RFC 5389 STUN directly on
    /// its active QUIC UDP socket without interrupting streams or disabling the WAN blackhole.
    pub fn discover_live_stun_endpoint(&self, timeout_ms: u32) -> Option<String> {
        if *self.shutdown_tx.borrow() {
            return None;
        }
        let srv = self.server.read().ok().and_then(|g| g.clone())?;
        let rx_slot = self.signaling_rx.as_ref().map(Arc::clone)?;
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let rt = shared_runtime().ok()?;
        let clamped_ms = u64::from(timeout_ms.clamp(200, 15_000));
        rt.block_on(async move {
            tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => None,
                res = async {
                    let mut rx = rx_slot.lock().await;
                    srv.discover_live_stun_endpoint_with_rx(
                        &mut rx,
                        DEFAULT_STUN_SERVERS,
                        Duration::from_millis(clamped_ms),
                    )
                    .await
                } => res.ok().map(|addr| addr.to_string()),
            }
        })
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
        let taken = self.server.write().ok().and_then(|mut g| g.take());
        if let Some(srv) = taken {
            let drop_sig = srv.socket_drop_signal();
            srv.shutdown_nonblocking();
            drop(srv);
            let _ = QuicHostServer::wait_for_socket_drop(&drop_sig, Duration::from_millis(500));
        }
    }
}

impl Drop for VeloxPhoneHostHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Fail-closed QUIC listener active while Android Velox is open in foreground without Share Phone.
/// Accepts encrypted TLS 1.3 `FriendRequest` handshakes and unconditionally rejects every streaming
/// session, guaranteeing deterministic synchronous UDP port release on [`Self::stop`].
#[derive(uniffi::Object)]
pub struct VeloxFriendInboxHandle {
    cert_sha256: String,
    local_port: u16,
    server: Mutex<Option<QuicHostServer>>,
}

#[uniffi::export]
impl VeloxFriendInboxHandle {
    #[uniffi::constructor]
    pub fn start(
        bind_port: u16,
        identity_dir: String,
        callback: Box<dyn PhoneFriendRequestCallback>,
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

        let cb: Arc<dyn PhoneFriendRequestCallback> = Arc::from(callback);
        let hook: velox_core::transport::HostFriendRequestHook = Arc::new(move |req| {
            let ffi_req = FfiIncomingFriendRequest {
                remote_addr: req.remote_addr.to_string(),
                from_tag: req.from_tag,
                from_velox_id: req.from_velox_id,
                from_name: req.from_name,
                from_os: req.from_os,
                from_port: req.from_port,
                from_lan_ip: req.from_lan_ip,
                from_tailscale_ip: req.from_tailscale_ip,
                from_cert_sha256: req.from_cert_sha256,
                proposed_secret: req.proposed_secret,
                security_code: req.security_code,
            };
            let dec = cb.on_friend_request(ffi_req);
            if dec.accepted {
                let access = FriendAccess::parse_str(&dec.access)
                    .unwrap_or(FriendAccess::AskApproval);
                FriendRequestDecision::Accept {
                    access,
                    host_tag: dec.host_tag,
                    host_velox_id: dec.host_velox_id,
                    host_name: dec.host_name,
                    host_os: dec.host_os,
                    granted_secret: dec.granted_secret,
                }
            } else {
                let reason = if dec.reject_reason.trim().is_empty() {
                    "Richiesta rifiutata".to_owned()
                } else {
                    dec.reject_reason
                };
                FriendRequestDecision::Reject(reason)
            }
        });

        let bind_addr = SocketAddr::from(([0, 0, 0, 0], bind_port));
        let server = rt
            .block_on(async {
                QuicHostServer::bind_friend_inbox(
                    bind_addr,
                    identity,
                    PlatformKind::Android,
                    hook,
                )
            })
            .map_err(|e| FfiError::HostError {
                detail: e.to_string(),
            })?;

        let cert_sha256 = server.cert_sha256().to_owned();
        let local_port = server.local_addr().port();

        Ok(Arc::new(Self {
            cert_sha256,
            local_port,
            server: Mutex::new(Some(server)),
        }))
    }

    pub fn cert_sha256(&self) -> String {
        self.cert_sha256.clone()
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// Stops the inbox and waits up to 500ms for the underlying OS UDP socket to close so
    /// `VeloxScreenHostService` can immediately rebind the exact same port without `EADDRINUSE`.
    pub fn stop(&self) {
        let taken = self.server.lock().ok().and_then(|mut g| g.take());
        if let Some(server) = taken {
            let drop_sig = server.socket_drop_signal();
            server.shutdown_nonblocking();
            drop(server);
            let _ = QuicHostServer::wait_for_socket_drop(&drop_sig, Duration::from_millis(500));
        }
    }
}

impl Drop for VeloxFriendInboxHandle {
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
pub fn default_relay_port() -> u16 {
    DEFAULT_RELAY_PORT
}

#[uniffi::export]
pub fn generate_relay_token_hex_ffi() -> Result<String, FfiError> {
    let token = generate_relay_session_token().map_err(|e| FfiError::CryptoError {
        detail: e.to_string(),
    })?;
    Ok(encode_hex_relay_token(&token))
}

#[uniffi::export]
pub fn derive_relay_token_hex_ffi(secret: String) -> String {
    let token = derive_relay_session_token(&secret);
    encode_hex_relay_token(&token)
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
pub fn parse_extended_pairing_uri_ffi(uri: String) -> Result<FfiExtendedPairingUri, FfiError> {
    let parsed = parse_extended_pairing_uri(&uri).map_err(|e| FfiError::InvalidPairingUri {
        detail: e.to_string(),
    })?;
    Ok(FfiExtendedPairingUri {
        host: parsed.base.host,
        port: parsed.base.port,
        cert_sha256: parsed.base.cert_sha256,
        pairing_code: parsed.base.pairing_code,
        lan_ip: parsed.lan_ip,
        tailscale_ip: parsed.tailscale_ip,
        public_endpoint: parsed.public_endpoint,
        velox_id: parsed.velox_id,
        user_tag: parsed.user_tag,
        mac_address: parsed.mac_address,
    })
}

#[uniffi::export]
pub fn parse_velox_qr_uri_ffi(uri: String) -> Result<FfiQrPairTarget, FfiError> {
    let parsed = parse_velox_qr_uri(&uri).map_err(|e| FfiError::InvalidPairingUri {
        detail: e.to_string(),
    })?;
    Ok(FfiQrPairTarget {
        velox_id: parsed.velox_id,
        name: parsed.name,
        cert_sha256: parsed.cert_sha256,
        lan_ip: parsed.lan_ip,
        tailscale_ip: parsed.tailscale_ip,
        port: parsed.port,
        user_tag: parsed.user_tag,
        mac_address: parsed.mac_address,
    })
}

#[uniffi::export]
pub fn build_mdns_query_ffi() -> Vec<u8> {
    build_mdns_query_packet()
}

#[uniffi::export]
pub fn parse_mdns_announcement_ffi(bytes: Vec<u8>) -> Option<FfiMdnsPeer> {
    match parse_mdns_packet(&bytes)? {
        MdnsPacket::Announcement(rec) => Some(FfiMdnsPeer {
            name: rec.name,
            ipv4: rec.ipv4,
            port: rec.port,
            velox_id: rec.velox_id,
            user_tag: rec.user_tag,
            os: rec.os,
            mac_address: rec.mac_address,
        }),
        MdnsPacket::Query => None,
    }
}

#[uniffi::export]
pub fn sanitize_device_name_ffi(raw: String) -> String {
    sanitize_device_name(&raw)
}

#[uniffi::export]
pub fn normalize_mac_address_ffi(raw: String) -> Option<String> {
    normalize_mac_address(&raw)
}

#[uniffi::export]
pub fn send_wake_on_lan_ffi(
    mac: String,
    lan_ip_hint: Option<String>,
) -> Result<(), FfiError> {
    send_wake_on_lan(&mac, lan_ip_hint.as_deref()).map_err(|detail| FfiError::HostError { detail })
}

fn parse_wol_ip_hint_ffi(raw: &str) -> Option<Ipv4Addr> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ip) = trimmed.parse::<Ipv4Addr>() {
        Some(ip)
    } else if let Ok(sock) = trimmed.parse::<std::net::SocketAddrV4>() {
        Some(*sock.ip())
    } else {
        None
    }
}

#[uniffi::export]
pub fn send_wake_on_lan_on_interfaces_ffi(
    mac: String,
    directed_broadcast_ip: Option<String>,
    ifaces: Vec<FfiWolLanInterface>,
) -> Result<u32, FfiError> {
    let ip_hint = directed_broadcast_ip
        .as_deref()
        .and_then(parse_wol_ip_hint_ffi);
    let parsed_ifaces: Vec<WolLanInterface> = ifaces
        .into_iter()
        .take(32)
        .filter_map(|iface| {
            let local_ip = iface.local_ip.trim().parse::<Ipv4Addr>().ok()?;
            let subnet_broadcast = iface.subnet_broadcast.trim().parse::<Ipv4Addr>().ok()?;
            Some(WolLanInterface {
                local_ip,
                subnet_broadcast,
            })
        })
        .collect();
    let sent = send_wake_on_lan_on_interfaces(&mac, ip_hint, &parsed_ifaces)
        .map_err(|detail| FfiError::HostError { detail })?;
    Ok(u32::try_from(sent).unwrap_or(u32::MAX))
}

#[uniffi::export]
pub fn validate_http_url_ffi(url: String) -> Option<String> {
    validate_safe_http_url(&url).ok()
}

#[uniffi::export]
pub fn derive_velox_id(cert_sha256: String) -> String {
    core_derive_velox_id(&cert_sha256)
}

/// Loads or generates the persistent TLS 1.3 `HostIdentity` (`host_cert.der`/`host_key.der`)
/// in `identity_dir` and returns its real 64-char lowercase SHA-256 certificate fingerprint.
#[uniffi::export]
pub fn ensure_host_identity_cert_sha256_ffi(identity_dir: String) -> Option<String> {
    let trimmed = identity_dir.trim();
    if trimmed.is_empty() {
        return None;
    }
    HostIdentity::load_or_generate(Path::new(trimmed))
        .ok()
        .map(|id| id.cert_sha256)
}

#[uniffi::export]
pub fn sanitize_username_ffi(raw: String) -> String {
    sanitize_username(&raw)
}

#[uniffi::export]
pub fn validate_username_ffi(raw: String) -> FfiTagResult {
    match validate_username(&raw) {
        Ok(valid) => FfiTagResult {
            ok: true,
            value: valid,
            error: None,
        },
        Err(err) => FfiTagResult {
            ok: false,
            value: String::new(),
            error: Some(err),
        },
    }
}

#[uniffi::export]
pub fn parse_user_tag_ffi(raw: String) -> Option<FfiParsedUserTag> {
    let (username, code5) = parse_user_tag(&raw)?;
    let normalized = format_user_tag(&username, &code5);
    Some(FfiParsedUserTag {
        username,
        code5,
        normalized,
    })
}

#[uniffi::export]
pub fn generate_unique_user_tag_ffi(
    username: String,
    cert_sha256: String,
    avoid_tags: Vec<String>,
    avoid_codes: Vec<String>,
) -> String {
    let clean = sanitize_username(&username);
    let code5 = generate_unique_discriminator(&cert_sha256, &clean, &avoid_tags, &avoid_codes);
    format_user_tag(&clean, &code5)
}

#[uniffi::export]
pub fn derive_security_code_ffi(cert_sha256: String) -> String {
    derive_security_check_code(&cert_sha256)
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
        user_tag: info.user_tag,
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
        mac_address: info
            .mac_address
            .as_deref()
            .and_then(normalize_mac_address),
        inbox_pubkey: None,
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
        user_tag: entry.user_tag,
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
        mac_address: entry.mac_address,
    })
}

fn classify_endpoint_for_friend(
    addr: SocketAddr,
) -> (Option<String>, Option<String>, Option<String>) {
    match addr.ip() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            if o[0] == 100 && (o[1] & 0xC0) == 0x40 {
                (None, None, Some(v4.to_string()))
            } else if is_trusted_local_or_tailscale_ip(IpAddr::V4(v4)) {
                (Some(v4.to_string()), None, None)
            } else {
                (None, Some(addr.to_string()), None)
            }
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            if s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0 {
                (None, None, Some(v6.to_string()))
            } else if is_trusted_local_or_tailscale_ip(IpAddr::V6(v6)) {
                (Some(v6.to_string()), None, None)
            } else {
                (None, Some(addr.to_string()), None)
            }
        }
    }
}

fn outcome_from_friend_reply(
    reply: velox_core::transport::FriendRequestReply,
    addr: SocketAddr,
    port_override: Option<u16>,
    proposed_secret: String,
    signaling_server: Option<String>,
) -> FfiFriendRequestOutcome {
    let sec_code = Some(reply.host_security_code);
    if !reply.accepted {
        return FfiFriendRequestOutcome {
            accepted: false,
            access: None,
            friend: None,
            security_code: sec_code,
            error: reply
                .reason
                .or_else(|| Some("Richiesta rifiutata".to_owned())),
        };
    }
    let access_str = reply
        .access
        .unwrap_or(FriendAccess::AskApproval)
        .as_str()
        .to_owned();
    let (lan_ip, public_endpoint, tailscale_ip) = classify_endpoint_for_friend(addr);
    let friend = FfiFriendInfo {
        velox_id: reply.host_velox_id,
        user_tag: Some(reply.host_tag),
        name: reply.host_name,
        cert_sha256: reply.host_cert_sha256,
        friend_secret: reply.granted_secret.unwrap_or(proposed_secret),
        access: access_str.clone(),
        os: reply.host_os,
        port: port_override.unwrap_or(addr.port()).max(1),
        lan_ip,
        public_endpoint,
        tailscale_ip,
        signaling_server,
        mac_address: None,
    };
    FfiFriendRequestOutcome {
        accepted: true,
        access: Some(access_str),
        friend: Some(friend),
        security_code: sec_code,
        error: None,
    }
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn send_friend_request_ffi(
    host: String,
    port: u16,
    expected_cert_sha256: Option<String>,
    from_tag: String,
    from_velox_id: String,
    from_name: String,
    from_os: String,
    from_port: u16,
    from_lan_ip: Option<String>,
    from_tailscale_ip: Option<String>,
    from_cert_sha256: String,
    proposed_secret: String,
) -> FfiFriendRequestOutcome {
    let addr = match resolve_socket_addr(&host, port) {
        Ok(a) => a,
        Err(e) => {
            return FfiFriendRequestOutcome {
                accepted: false,
                access: None,
                friend: None,
                security_code: None,
                error: Some(e.to_string()),
            };
        }
    };
    let rt = match shared_runtime() {
        Ok(rt) => rt,
        Err(e) => {
            return FfiFriendRequestOutcome {
                accepted: false,
                access: None,
                friend: None,
                security_code: None,
                error: Some(e.to_string()),
            };
        }
    };
    let expected_fp = expected_cert_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let req = OutgoingFriendRequest {
        from_tag,
        from_velox_id,
        from_name,
        from_os,
        from_port,
        from_lan_ip,
        from_tailscale_ip,
        from_cert_sha256,
        proposed_secret: proposed_secret.clone(),
    };
    match rt.block_on(QuicClientSession::send_friend_request(
        addr,
        expected_fp.as_deref(),
        req,
    )) {
        Ok(reply) => outcome_from_friend_reply(reply, addr, Some(port), proposed_secret, None),
        Err(e) => FfiFriendRequestOutcome {
            accepted: false,
            access: None,
            friend: None,
            security_code: None,
            error: Some(e.to_string()),
        },
    }
}

#[uniffi::export]
pub fn lookup_signaling_by_tag_ffi(
    signaling_server: String,
    _requester_id: String,
    target_tag: String,
) -> FfiTagLookupOutcome {
    let fail = |msg: String| FfiTagLookupOutcome {
        found: false,
        peer_id: None,
        user_tag: None,
        public_addr: None,
        local_addr: None,
        error: Some(msg),
    };
    let server_addr = match resolve_host_port_addr(&signaling_server, DEFAULT_SIGNALING_PORT) {
        Ok(a) => a,
        Err(e) => return fail(e.to_string()),
    };
    let target_clean = target_tag.trim().to_owned();
    if let Err(e) = validate_signaling_user_tag(&target_clean) {
        return fail(e.to_string());
    }
    let token = match generate_auth_token() {
        Ok(t) => t,
        Err(e) => return fail(e.to_string()),
    };
    // Ephemeral requester_id per lookup prevents 60s auth_token collision on immediate retries.
    let ephemeral_requester_id = format!(
        "velox-req-{:02x}{:02x}{:02x}{:02x}",
        token[0], token[1], token[2], token[3]
    );
    let rt = match shared_runtime() {
        Ok(rt) => rt,
        Err(e) => return fail(e.to_string()),
    };
    let step_timeout = Duration::from_secs(2);
    rt.block_on(async move {
        let bind_addr = if server_addr.is_ipv6() {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
        } else {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        };
        let socket = match tokio::net::UdpSocket::bind(bind_addr).await {
            Ok(s) => s,
            Err(e) => return fail(format!("failed to bind signaling UDP socket: {e}")),
        };
        let local_port = socket.local_addr().map(|a| a.port()).unwrap_or(DEFAULT_PORT).max(1);
        let local_hint = if server_addr.is_ipv6() {
            SocketAddr::from((Ipv6Addr::LOCALHOST, local_port))
        } else {
            SocketAddr::from((Ipv4Addr::LOCALHOST, local_port))
        };
        if let Err(e) = register_peer(
            &socket,
            server_addr,
            &ephemeral_requester_id,
            local_hint,
            token,
            step_timeout,
        )
        .await
        {
            return fail(format!("signaling register failed: {e}"));
        }
        match lookup_peer_by_tag(
            &socket,
            server_addr,
            &ephemeral_requester_id,
            token,
            &target_clean,
            step_timeout,
        )
        .await
        {
            Ok(res) => FfiTagLookupOutcome {
                found: true,
                peer_id: Some(res.peer_id),
                user_tag: Some(res.user_tag),
                public_addr: Some(res.public_addr.to_string()),
                local_addr: Some(res.local_addr.to_string()),
                error: None,
            },
            Err(e) => fail(e.to_string()),
        }
    })
}

/// Resolves a peer by `Username#12345` via signaling, hole-punches on a single UDP socket,
/// and sends an encrypted TLS 1.3 friend request reusing that exact NAT-punched socket.
#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn send_friend_request_via_signaling_ffi(
    signaling_server: String,
    target_tag: String,
    from_tag: String,
    from_velox_id: String,
    from_name: String,
    from_os: String,
    from_port: u16,
    from_lan_ip: Option<String>,
    from_tailscale_ip: Option<String>,
    from_cert_sha256: String,
    proposed_secret: String,
) -> FfiFriendRequestOutcome {
    let fail = |msg: String| FfiFriendRequestOutcome {
        accepted: false,
        access: None,
        friend: None,
        security_code: None,
        error: Some(msg),
    };
    let server_addr = match resolve_host_port_addr(&signaling_server, DEFAULT_SIGNALING_PORT) {
        Ok(a) => a,
        Err(e) => return fail(e.to_string()),
    };
    let real_from_velox_id = from_velox_id.trim().to_owned();
    let target_clean = target_tag.trim().to_owned();
    if let Err(e) = validate_peer_id(&real_from_velox_id) {
        return fail(e.to_string());
    }
    if let Err(e) = validate_signaling_user_tag(&target_clean) {
        return fail(e.to_string());
    }
    let token = match generate_auth_token() {
        Ok(t) => t,
        Err(e) => return fail(e.to_string()),
    };
    // Ephemeral requester_id prevents 60s auth_token collision on immediate retries while
    // keeping the sender's real `from_velox_id` inside `OutgoingFriendRequest`.
    let ephemeral_requester_id = format!(
        "velox-req-{:02x}{:02x}{:02x}{:02x}",
        token[0], token[1], token[2], token[3]
    );
    let rt = match shared_runtime() {
        Ok(rt) => rt,
        Err(e) => return fail(e.to_string()),
    };
    let sig_trimmed = signaling_server.trim().to_owned();
    rt.block_on(async move {
        let bind_addr = if server_addr.is_ipv6() {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
        } else {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        };
        let socket = match tokio::net::UdpSocket::bind(bind_addr).await {
            Ok(s) => s,
            Err(e) => return fail(format!("failed to bind UDP socket: {e}")),
        };
        let local_port = socket.local_addr().map(|a| a.port()).unwrap_or(DEFAULT_PORT).max(1);
        let local_hint = if server_addr.is_ipv6() {
            SocketAddr::from((Ipv6Addr::LOCALHOST, local_port))
        } else {
            SocketAddr::from((Ipv4Addr::LOCALHOST, local_port))
        };
        if let Err(e) = register_peer(
            &socket,
            server_addr,
            &ephemeral_requester_id,
            local_hint,
            token,
            Duration::from_secs(2),
        )
        .await
        {
            return fail(format!("signaling register failed: {e}"));
        }
        let (found, candidates) = match punch_and_lookup_by_tag_on_socket(
            &socket,
            server_addr,
            &ephemeral_requester_id,
            token,
            &target_clean,
            Duration::from_secs(2),
        )
        .await
        {
            Ok(pair) => pair,
            Err(e) => return fail(format!("signaling lookup failed: {e}")),
        };
        let Some(&target_addr) = candidates.first() else {
            return fail("signaling lookup returned no peer candidates".to_owned());
        };
        let std_sock = match socket.into_std() {
            Ok(s) => s,
            Err(e) => return fail(format!("UDP socket handoff failed: {e}")),
        };
        let req = OutgoingFriendRequest {
            from_tag,
            from_velox_id: real_from_velox_id,
            from_name,
            from_os,
            from_port,
            from_lan_ip,
            from_tailscale_ip,
            from_cert_sha256,
            proposed_secret: proposed_secret.clone(),
        };
        let first_attempt = QuicClientSession::send_friend_request_with_socket(
            std_sock,
            target_addr,
            None,
            req.clone(),
        )
        .await;
        let (reply_res, used_addr) = match first_attempt {
            Ok(reply) => (Ok(reply), target_addr),
            Err(first_err) => {
                if let Some(&fallback_local) = candidates.get(1) {
                    match QuicClientSession::send_friend_request(fallback_local, None, req).await {
                        Ok(reply) => (Ok(reply), fallback_local),
                        Err(_) => (Err(first_err), target_addr),
                    }
                } else {
                    (Err(first_err), target_addr)
                }
            }
        };
        match reply_res {
            Ok(reply) => {
                let mut outcome = outcome_from_friend_reply(
                    reply,
                    used_addr,
                    Some(found.local_addr.port()),
                    proposed_secret,
                    Some(sig_trimmed),
                );
                if let Some(ref mut friend) = outcome.friend {
                    if friend.lan_ip.is_none()
                        && is_trusted_local_or_tailscale_ip(found.local_addr.ip())
                    {
                        friend.lan_ip = Some(found.local_addr.ip().to_string());
                    }
                }
                outcome
            }
            Err(e) => fail(e.to_string()),
        }
    })
}

#[uniffi::export]
pub fn default_cloud_signaling_url_ffi() -> String {
    DEFAULT_CLOUD_SIGNALING_URL.to_owned()
}

#[uniffi::export]
pub fn generate_inbox_keypair_ffi() -> Result<FfiInboxKeypair, FfiError> {
    let kp = generate_inbox_keypair().map_err(|detail| FfiError::CryptoError { detail })?;
    Ok(FfiInboxKeypair {
        private_key_b64: kp.private_key_b64.clone(),
        public_key_b64: kp.public_key_b64.clone(),
    })
}

#[uniffi::export]
pub fn generate_owner_token_ffi() -> Result<String, FfiError> {
    generate_owner_token().map_err(|detail| FfiError::CryptoError { detail })
}

#[uniffi::export]
pub fn encrypt_to_inbox_pubkey_ffi(
    recipient_pubkey_b64: String,
    aad: String,
    plaintext: String,
) -> Result<String, FfiError> {
    encrypt_to_inbox_pubkey(&recipient_pubkey_b64, &aad, plaintext.as_bytes())
        .map_err(|detail| FfiError::CryptoError { detail })
}

#[uniffi::export]
pub fn decrypt_with_inbox_privkey_ffi(
    recipient_privkey_b64: String,
    aad: String,
    ciphertext_b64: String,
) -> Result<String, FfiError> {
    let bytes = decrypt_with_inbox_privkey(&recipient_privkey_b64, &aad, &ciphertext_b64)
        .map_err(|detail| FfiError::CryptoError { detail })?;
    String::from_utf8(bytes).map_err(|e| FfiError::CryptoError {
        detail: format!("decrypted plaintext is not valid UTF-8: {e}"),
    })
}

#[uniffi::export]
pub fn encrypt_with_shared_secret_ffi(
    secret: String,
    context: String,
    aad: String,
    plaintext: String,
) -> Result<String, FfiError> {
    encrypt_with_shared_secret(&secret, &context, &aad, plaintext.as_bytes())
        .map_err(|detail| FfiError::CryptoError { detail })
}

#[uniffi::export]
pub fn decrypt_with_shared_secret_ffi(
    secret: String,
    context: String,
    aad: String,
    ciphertext_b64: String,
) -> Result<String, FfiError> {
    let bytes = decrypt_with_shared_secret(&secret, &context, &aad, &ciphertext_b64)
        .map_err(|detail| FfiError::CryptoError { detail })?;
    String::from_utf8(bytes).map_err(|e| FfiError::CryptoError {
        detail: format!("decrypted plaintext is not valid UTF-8: {e}"),
    })
}

#[uniffi::export]
pub fn hash_connect_code_ffi(pin: String) -> String {
    hash_connect_code(&pin)
}

#[uniffi::export]
pub fn normalize_access_code_ffi(raw: String) -> Option<String> {
    normalize_access_code(&raw)
}

#[uniffi::export]
pub fn derive_mutual_security_code_ffi(cert_a: String, cert_b: String) -> String {
    derive_mutual_security_code(&cert_a, &cert_b)
}

#[uniffi::export]
pub fn encrypt_wol_relay_payload_ffi(
    shared_secret: String,
    from_id: String,
    bridge_id: String,
    wol_id: String,
    target_mac: String,
    ts_unix: u64,
) -> Result<String, FfiError> {
    let payload = CloudWolRelayPayload {
        target_mac,
        ts_unix,
    };
    encrypt_wol_relay_payload(&shared_secret, &from_id, &bridge_id, &wol_id, &payload)
        .map_err(|detail| FfiError::CryptoError { detail })
}

#[uniffi::export]
pub fn decrypt_wol_relay_payload_ffi(
    shared_secret: String,
    from_id: String,
    bridge_id: String,
    wol_id: String,
    encrypted_b64: String,
) -> Result<String, FfiError> {
    const WOL_RELAY_MAX_SKEW_SECS: u64 = 60;
    let payload = decrypt_wol_relay_payload(
        &shared_secret,
        &from_id,
        &bridge_id,
        &wol_id,
        &encrypted_b64,
    )
    .map_err(|detail| FfiError::CryptoError { detail })?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if now_unix == 0
        || payload.ts_unix == 0
        || now_unix.abs_diff(payload.ts_unix) > WOL_RELAY_MAX_SKEW_SECS
    {
        return Err(FfiError::CryptoError {
            detail: format!(
                "stale WoL relay payload timestamp (ts_unix={}, max_skew={}s)",
                payload.ts_unix, WOL_RELAY_MAX_SKEW_SECS
            ),
        });
    }
    Ok(payload.target_mac)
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
pub fn discover_public_ipv6_endpoint_stun_ffi(timeout_ms: u32) -> Result<String, FfiError> {
    let clamped_ms = u64::from(timeout_ms.clamp(200, 15_000));
    let addr =
        discover_public_ipv6_endpoint_stun(DEFAULT_STUN_SERVERS, Duration::from_millis(clamped_ms))
            .map_err(|detail| FfiError::ConnectionFailed { detail })?;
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

/// Validates and normalizes a `VeloxDrive` relative path using the shared Rust anti-traversal
/// and Windows reserved-device validator.
#[uniffi::export]
pub fn validate_drive_rel_path_ffi(rel_path: String) -> Result<String, FfiError> {
    validate_drive_rel_path(&rel_path).map_err(|detail| FfiError::FileSyncError { detail })
}

/// Scans a local `VeloxDrive` directory on demand (creating `root_path` if missing, skipping
/// symlinks/reparse points and hidden/temp files, streaming SHA-256 in 64 KiB chunks).
#[uniffi::export]
pub fn scan_drive_directory_ffi(root_path: String) -> Result<Vec<FfiAetherDriveEntry>, FfiError> {
    let trimmed = root_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(FfiError::FileSyncError {
            detail: "invalid VeloxDrive root_path".to_owned(),
        });
    }
    let entries = scan_drive_directory(Path::new(trimmed))
        .map_err(|detail| FfiError::FileSyncError { detail })?;
    Ok(entries.into_iter().map(FfiAetherDriveEntry::from).collect())
}

/// Computes the deterministic bidirectional `VeloxDrive` sync plan (`files_to_pull` and
/// `files_to_push`) between local and remote manifests using mtime + lexicographic SHA-256 tie-break.
#[uniffi::export]
pub fn compute_drive_sync_plan_ffi(
    local: Vec<FfiAetherDriveEntry>,
    remote: Vec<FfiAetherDriveEntry>,
) -> FfiDriveSyncPlan {
    let core_local: Vec<AetherDriveEntry> = local.into_iter().map(Into::into).collect();
    let core_remote: Vec<AetherDriveEntry> = remote.into_iter().map(Into::into).collect();
    FfiDriveSyncPlan::from(compute_drive_sync_plan(&core_local, &core_remote))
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
            user_tag: Some("PixelUser#12345".to_owned()),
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
            mac_address: Some("D8:BB:C1:12:34:56".to_owned()),
        };
        let uri = encode_friend_code_ffi(info.clone()).expect("encode ffi friend");
        let decoded = decode_friend_code_ffi(uri).expect("decode ffi friend");
        assert_eq!(decoded.velox_id, info.velox_id);
        assert_eq!(decoded.user_tag, info.user_tag);
        assert_eq!(decoded.name, info.name);
        assert_eq!(decoded.cert_sha256, info.cert_sha256);
        assert_eq!(decoded.friend_secret, info.friend_secret);
        assert_eq!(decoded.access, "unattended");
        assert_eq!(decoded.lan_ip, info.lan_ip);
        assert_eq!(decoded.public_endpoint, info.public_endpoint);
        assert_eq!(decoded.signaling_server, info.signaling_server);
        assert_eq!(decoded.mac_address, info.mac_address);

        let mut bad_access = info;
        bad_access.access = "superuser".to_owned();
        assert!(encode_friend_code_ffi(bad_access).is_err());

        assert_eq!(sanitize_username_ffi("  __Pixel 9! ".to_owned()), "Pixel9");
        assert!(validate_username_ffi("Alice_PC".to_owned()).ok);
        assert!(!validate_username_ffi("_bad".to_owned()).ok);
        let parsed = parse_user_tag_ffi("Alice#12345".to_owned()).expect("parse tag");
        assert_eq!(parsed.username, "Alice");
        assert_eq!(parsed.code5, "12345");
        assert_eq!(parsed.normalized, "Alice#12345");
        assert!(parse_user_tag_ffi("bad".to_owned()).is_none());

        let fp_sec = "a3f98b2c".to_owned() + &"0".repeat(56);
        assert_eq!(derive_security_code_ffi(fp_sec.clone()), "A3F9-8B2C");
        let generated = generate_unique_user_tag_ffi(
            "Alice".to_owned(),
            fp_sec,
            vec!["Alice#11111".to_owned()],
            vec!["22222".to_owned()],
        );
        let gen_parsed = parse_user_tag_ffi(generated).expect("generated tag parses");
        assert_eq!(gen_parsed.username, "Alice");
        assert_ne!(gen_parsed.code5, "11111");
        assert_ne!(gen_parsed.code5, "22222");
    }

    struct NoopPhoneHostCallback;
    impl PhoneHostCallback for NoopPhoneHostCallback {
        fn on_client_connected(&self, _client_name: String, _client_platform: FfiPlatform) {}
        fn on_remote_input(&self, _input: FfiRemoteInput) {}
        fn on_keyframe_requested(&self) {}
        fn on_bitrate_hint(&self, _target_kbps: u32) {}
        fn on_clipboard(&self, _text: String) {}
        fn on_clipboard_image(&self, _width: u32, _height: u32, _png_bytes: Vec<u8>) {}
        fn on_file_received(&self, _root_name: String, _saved_path: String, _files_count: u32) {}
        fn on_client_disconnected(&self, _reason: String) {}
    }

    struct AcceptFriendCallback {
        host_velox_id: String,
    }
    impl PhoneFriendRequestCallback for AcceptFriendCallback {
        fn on_friend_request(&self, req: FfiIncomingFriendRequest) -> FfiFriendRequestDecision {
            assert_eq!(req.from_tag, "Alice#12345");
            FfiFriendRequestDecision {
                accepted: true,
                access: "ask_approval".to_owned(),
                host_tag: "PixelHost#98765".to_owned(),
                host_velox_id: self.host_velox_id.clone(),
                host_name: "Pixel 9 Pro".to_owned(),
                host_os: "android".to_owned(),
                granted_secret: "QRST-UVWX-2345-6789".to_owned(),
                reject_reason: String::new(),
            }
        }
    }

    #[test]
    fn ffi_send_friend_request_and_lookup_by_tag_roundtrip() {
        let host = VeloxPhoneHostHandle::start(
            0,
            1080,
            2400,
            60,
            true,
            String::new(),
            Box::new(NoopPhoneHostCallback),
        )
        .expect("start phone host");
        let host_fp = host.cert_sha256();
        let host_vid = derive_velox_id(host_fp.clone());
        let host_port = host.local_port();

        host.set_friend_request_callback(Some(Box::new(AcceptFriendCallback {
            host_velox_id: host_vid.clone(),
        })));

        let sender_fp = "b4c5d6e7".to_owned() + &"2".repeat(56);
        let outcome = send_friend_request_ffi(
            "127.0.0.1".to_owned(),
            host_port,
            Some(host_fp.clone()),
            "Alice#12345".to_owned(),
            derive_velox_id(sender_fp.clone()),
            "Desktop PC".to_owned(),
            "windows".to_owned(),
            47984,
            Some("192.168.1.15".to_owned()),
            None,
            sender_fp,
            "AAAA-BBBB-CCCC-DDDD".to_owned(),
        );
        assert!(outcome.accepted, "expected accept, got {:?}", outcome.error);
        assert_eq!(outcome.access.as_deref(), Some("ask_approval"));
        assert_eq!(
            outcome.security_code.as_deref(),
            Some(derive_security_code_ffi(host_fp.clone()).as_str())
        );
        let friend = outcome.friend.expect("friend returned");
        assert_eq!(friend.velox_id, host_vid);
        assert_eq!(friend.user_tag.as_deref(), Some("PixelHost#98765"));
        assert_eq!(friend.cert_sha256, host_fp);
        assert_eq!(friend.friend_secret, "QRST-UVWX-2345-6789");

        // Verify inbound friend grants + AskApproval callback + fail-closed behavior on PhoneHost.
        host.set_inbound_friend_grants(vec![
            FfiInboundFriendGrant {
                velox_id: "VLX-FRND-0001".to_owned(),
                name: "Unattended PC".to_owned(),
                secret: "UNAT-TEND-ED01-2345".to_owned(),
                access: "unattended".to_owned(),
            },
            FfiInboundFriendGrant {
                velox_id: "VLX-FRND-0002".to_owned(),
                name: "Ask PC".to_owned(),
                secret: "ASKA-PPRO-VAL1-2345".to_owned(),
                access: "ask_approval".to_owned(),
            },
        ]);

        // Unattended friend grant connects without PIN!
        let c1 = VeloxClientHandle::connect(
            "127.0.0.1".to_owned(),
            host_port,
            Some(host_fp.clone()),
            Some("UNAT-TEND-ED01-2345".to_owned()),
            "Friend-PC".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Auto,
            Box::new(NoopClientCallback),
        )
        .expect("unattended friend grant connects");
        c1.disconnect();

        // AskApproval without callback MUST fail closed!
        let denied_no_cb = VeloxClientHandle::connect(
            "127.0.0.1".to_owned(),
            host_port,
            Some(host_fp.clone()),
            Some("ASKA-PPRO-VAL1-2345".to_owned()),
            "Ask-PC".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Auto,
            Box::new(NoopClientCallback),
        );
        assert!(denied_no_cb.is_err(), "ask_approval without callback must fail closed");

        // AskApproval with callback returning "allow" succeeds!
        struct AllowApprovalCb;
        impl PhoneConnectionApprovalCallback for AllowApprovalCb {
            fn on_connection_approval(
                &self,
                _client_name: String,
                _remote_addr: String,
                security_hint: String,
            ) -> String {
                assert_eq!(security_hint, "Ask PC");
                "allow".to_owned()
            }
        }
        host.set_connection_approval_callback(Some(Box::new(AllowApprovalCb)));
        let c2 = VeloxClientHandle::connect(
            "127.0.0.1".to_owned(),
            host_port,
            Some(host_fp.clone()),
            Some("ASKA-PPRO-VAL1-2345".to_owned()),
            "Ask-PC".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Auto,
            Box::new(NoopClientCallback),
        )
        .expect("ask_approval with allow callback succeeds");
        c2.disconnect();

        // Verify ensure_host_identity_cert_sha256_ffi persists and reloads identical fingerprint.
        let mut id_dir = std::env::temp_dir();
        id_dir.push(format!("velox_ffi_id_test_{}", std::process::id()));
        let dir_str = id_dir.to_string_lossy().into_owned();
        let fp1 = ensure_host_identity_cert_sha256_ffi(dir_str.clone()).expect("first identity");
        let fp2 = ensure_host_identity_cert_sha256_ffi(dir_str).expect("reloaded identity");
        assert_eq!(fp1.len(), 64);
        assert_eq!(fp1, fp2);
        let _ = std::fs::remove_dir_all(&id_dir);

        host.stop();

        // Also test lookup_signaling_by_tag_ffi against loopback signaling server (twice back-to-back
        // with the same requester_id string to verify ephemeral requester_id avoids 60s collision!).
        let rt = shared_runtime().expect("runtime");
        let (sig_addr, host_public, sd_tx, sig_task, _host_sock) = rt.block_on(async {
            let server = velox_signaling::SignalingServer::bind(
                SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                velox_signaling::SignalingServerConfig::default(),
            )
            .await
            .expect("bind sig");
            let sig_addr = server.local_addr();
            let (sd_tx, sd_rx) = watch::channel(false);
            let sig_task = tokio::spawn(server.run(sd_rx));

            let host_sock = tokio::net::UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                .await
                .expect("host sock");
            let host_public = host_sock.local_addr().expect("host public");
            let tok = generate_auth_token().expect("tok");
            velox_signaling::client::register_peer_with_tag(
                &host_sock,
                sig_addr,
                "VLX-HOST-9999",
                "StudioPC#77777",
                SocketAddr::from((Ipv4Addr::new(192, 168, 1, 55), 47984)),
                tok,
                Duration::from_secs(2),
            )
            .await
            .expect("register tag");
            (sig_addr, host_public, sd_tx, sig_task, host_sock)
        });

        for _ in 0..2 {
            let lookup = lookup_signaling_by_tag_ffi(
                sig_addr.to_string(),
                "VLX-PHONE-1111".to_owned(),
                "studiopc#77777".to_owned(),
            );
            assert!(lookup.found, "expected found, got {:?}", lookup.error);
            assert_eq!(lookup.peer_id.as_deref(), Some("VLX-HOST-9999"));
            assert_eq!(lookup.user_tag.as_deref(), Some("StudioPC#77777"));
            assert_eq!(
                lookup.public_addr.as_deref(),
                Some(host_public.to_string().as_str())
            );
        }

        let _ = sd_tx.send(true);
        let _ = rt.block_on(sig_task);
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
            let srv = host
                .server
                .read()
                .expect("server read lock")
                .clone()
                .expect("active server");
            let (s, r) = srv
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

        // [A2] PhoneHost send_punch_to_peer MUST reject DNS/loopback/unspecified/multicast/broadcast.
        for bad_target in [
            "127.0.0.1:47984",
            "evil.example:47984",
            "0.0.0.0:47984",
            "224.0.0.1:47984",
            "255.255.255.255:47984",
            "203.0.113.10:0",
        ] {
            assert!(
                matches!(
                    host.send_punch_to_peer(bad_target.to_owned()),
                    Err(FfiError::InvalidAddress { .. })
                ),
                "expected InvalidAddress from send_punch_to_peer for {bad_target:?}"
            );
        }

        client.disconnect();
        host.stop();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ffi_qr_uri_mdns_and_device_name_helpers_work() {
        let cert = "0123456789abcdef".repeat(4);
        let expected_vid = velox_core::friends::derive_velox_id(&cert);
        let uri = format!(
            "velox://qr?id={expected_vid}&name=PC%20Fisso%20Casa&cert={cert}&host=192.168.1.44&ts=100.64.0.10&port=47984&tag=Alice%2312345"
        );
        let parsed = parse_velox_qr_uri_ffi(uri).expect("parse qr uri ffi");
        assert_eq!(parsed.velox_id, expected_vid);
        assert_eq!(parsed.name, "PC Fisso Casa");
        assert_eq!(parsed.cert_sha256, cert);
        assert_eq!(parsed.lan_ip.as_deref(), Some("192.168.1.44"));
        assert_eq!(parsed.tailscale_ip.as_deref(), Some("100.64.0.10"));
        assert_eq!(parsed.port, 47984);
        assert_eq!(parsed.user_tag.as_deref(), Some("Alice#12345"));
        assert!(parse_velox_qr_uri_ffi("https://invalid".to_owned()).is_err());
        let mismatch_uri = format!(
            "velox://qr?id=VLX-0000-0000&name=Spoof&cert={cert}&host=192.168.1.44&port=47984"
        );
        assert!(parse_velox_qr_uri_ffi(mismatch_uri).is_err());

        let query = build_mdns_query_ffi();
        assert_eq!(parse_mdns_packet(&query), Some(MdnsPacket::Query));
        assert!(parse_mdns_announcement_ffi(query).is_none());

        let ann_bytes = velox_core::mdns::build_mdns_response_packet(
            &velox_core::mdns::MdnsPeerRecord {
                name: "PC-Fisso-Casa".to_owned(),
                ipv4: "192.168.1.44".to_owned(),
                port: 47984,
                velox_id: Some("VLX-7F3A-9C1B".to_owned()),
                user_tag: Some("Alice#12345".to_owned()),
                os: "windows".to_owned(),
                mac_address: Some("D8:BB:C1:12:34:56".to_owned()),
            },
        );
        let peer = parse_mdns_announcement_ffi(ann_bytes).expect("parse mdns announcement ffi");
        assert_eq!(peer.name, "PC-Fisso-Casa");
        assert_eq!(peer.ipv4, "192.168.1.44");
        assert_eq!(peer.port, 47984);
        assert_eq!(peer.velox_id.as_deref(), Some("VLX-7F3A-9C1B"));
        assert_eq!(peer.user_tag.as_deref(), Some("Alice#12345"));
        assert_eq!(peer.os, "windows");
        assert_eq!(peer.mac_address.as_deref(), Some("D8:BB:C1:12:34:56"));

        assert_eq!(
            sanitize_device_name_ffi("  PC\u{202E}   Fisso\x00Casa  ".to_owned()),
            "PC FissoCasa"
        );
    }

    #[test]
    fn ffi_wol_mac_and_remote_power_volume_controls_work() {
        assert_eq!(
            normalize_mac_address_ffi("02-1a-2b-3c-4d-5e".to_owned()),
            Some("02:1A:2B:3C:4D:5E".to_owned())
        );
        assert_eq!(normalize_mac_address_ffi("FF:FF:FF:FF:FF:FF".to_owned()), None);
        assert_eq!(normalize_mac_address_ffi("00:00:00:00:00:00".to_owned()), None);
        assert_eq!(normalize_mac_address_ffi("01:00:5E:00:00:01".to_owned()), None);
        assert!(send_wake_on_lan_ffi("invalid-mac".to_owned(), Some("192.168.1.50".to_owned())).is_err());

        let rt = shared_runtime().expect("runtime");
        let identity = HostIdentity::generate(&["localhost", "127.0.0.1"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_events) = rt.block_on(async {
            QuicHostServer::bind(
                "127.0.0.1:0".parse().expect("addr"),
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
                    require_pairing_code: true,
                },
            )
            .expect("bind host")
        });
        let port = server.local_addr().port();
        let pin = server.pairing_code().to_owned();

        struct NoopClientCb;
        impl ClientSessionCallback for NoopClientCb {
            fn on_video_frame(&self, _frame: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _pcm_le_bytes: Vec<u8>, _sample_rate: u32, _channels: u8) {}
            fn on_clipboard(&self, _text: String) {}
            fn on_clipboard_image(&self, _width: u32, _height: u32, _png_bytes: Vec<u8>) {}
            fn on_file_received(&self, _root_name: String, _saved_path: String, _files_count: u32) {}
            fn on_stats(&self, _stats: FfiSessionStats) {}
            fn on_disconnected(&self, _reason: String) {}
        }

        let client = VeloxClientHandle::connect(
            "127.0.0.1".to_owned(),
            port,
            Some(fp),
            Some(pin),
            "Android-Test".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopClientCb),
        )
        .expect("connect ffi client");

        assert!(client.set_host_volume(101, false).is_err());
        client
            .send_power_action(FfiRemotePowerAction::Lock)
            .expect("send Lock via FFI");
        client
            .set_host_volume(42, true)
            .expect("send SetHostVolume via FFI");

        let mut saw_lock = false;
        let mut saw_vol = false;
        rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && !(saw_lock && saw_vol) {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::PowerAction(RemotePowerAction::Lock))) => saw_lock = true,
                    Ok(Some(HostEvent::SetHostVolume {
                        level_percent: 42,
                        muted: true,
                    })) => saw_vol = true,
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
        });
        assert!(saw_lock, "expected HostEvent::PowerAction(Lock)");
        assert!(saw_vol, "expected HostEvent::SetHostVolume(42, true)");

        // v0.18 FFI checks: validate_http_url_ffi, send_media_action, send_open_url, set_kvm_only_mode.
        assert_eq!(
            validate_http_url_ffi("  HTTPS://Velox.App/demo?x=1  ".to_owned()),
            Some("https://Velox.App/demo?x=1".to_owned())
        );
        assert_eq!(
            validate_http_url_ffi("file:///C:/Windows/cmd.exe".to_owned()),
            None
        );
        assert_eq!(
            validate_http_url_ffi("javascript:alert(1)".to_owned()),
            None
        );
        assert!(client
            .send_open_url("cmd://calc.exe".to_owned())
            .is_err());

        client
            .send_media_action(FfiRemoteMediaAction::NextTrack)
            .expect("send MediaAction via FFI");
        client
            .send_open_url("https://velox.app/open".to_owned())
            .expect("send OpenUrl via FFI");
        client
            .set_kvm_only_mode(true)
            .expect("send SetSessionMode via FFI");

        let mut saw_media = false;
        let mut saw_url = false;
        let mut saw_kvm = false;
        rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && !(saw_media && saw_url && saw_kvm) {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::MediaAction(RemoteMediaAction::NextTrack))) => {
                        saw_media = true;
                    }
                    Ok(Some(HostEvent::OpenUrl(ref u))) if u == "https://velox.app/open" => {
                        saw_url = true;
                    }
                    Ok(Some(HostEvent::SessionModeChanged { kvm_only: true })) => saw_kvm = true,
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
        });
        assert!(saw_media, "expected HostEvent::MediaAction(NextTrack)");
        assert!(saw_url, "expected HostEvent::OpenUrl(https://velox.app/open)");
        assert!(saw_kvm, "expected HostEvent::SessionModeChanged(true)");

        client.disconnect();
        server.shutdown_nonblocking();
    }

    #[test]
    fn v019_cloud_signaling_crypto_and_punch_socket_ffi_roundtrip() {
        assert_eq!(
            default_cloud_signaling_url_ffi(),
            "https://velox-signaling.vercel.app"
        );

        let kp = generate_inbox_keypair_ffi().expect("inbox keypair");
        let token = generate_owner_token_ffi().expect("owner token");
        assert_eq!(token.len(), 48);

        let ct_asym = encrypt_to_inbox_pubkey_ffi(
            kp.public_key_b64.clone(),
            "aad-test".to_owned(),
            "{\"secret\":\"ABCD-1234\"}".to_owned(),
        )
        .expect("asym encrypt");
        let pt_asym = decrypt_with_inbox_privkey_ffi(
            kp.private_key_b64.clone(),
            "aad-test".to_owned(),
            ct_asym.clone(),
        )
        .expect("asym decrypt");
        assert_eq!(pt_asym, "{\"secret\":\"ABCD-1234\"}");
        assert!(decrypt_with_inbox_privkey_ffi(
            kp.private_key_b64,
            "wrong-aad".to_owned(),
            ct_asym
        )
        .is_err());

        let ct_sym = encrypt_with_shared_secret_ffi(
            "ABCD-1234".to_owned(),
            "connect-code".to_owned(),
            "aad-sym".to_owned(),
            "hello-cloud".to_owned(),
        )
        .expect("sym encrypt");
        let pt_sym = decrypt_with_shared_secret_ffi(
            "ABCD-1234".to_owned(),
            "connect-code".to_owned(),
            "aad-sym".to_owned(),
            ct_sym,
        )
        .expect("sym decrypt");
        assert_eq!(pt_sym, "hello-cloud");

        assert_eq!(
            normalize_access_code_ffi("ab12 34cd".to_owned()).as_deref(),
            Some("AB12-34CD")
        );
        assert_eq!(normalize_access_code_ffi("bad".to_owned()), None);
        assert_eq!(
            hash_connect_code_ffi("ab1234cd".to_owned()),
            hash_connect_code_ffi("AB12-34CD".to_owned())
        );

        let fp_a = "a1b2c3d4".to_owned() + &"1".repeat(56);
        let fp_b = "f0e1d2c3".to_owned() + &"9".repeat(56);
        assert_eq!(
            derive_mutual_security_code_ffi(fp_a.clone(), fp_b.clone()),
            derive_mutual_security_code_ffi(fp_b, fp_a)
        );

        // Verify VeloxPunchSocketHandle handoff into VeloxClientHandle::connect_with_punch_socket
        // preserves the exact bound local UDP port!
        let rt = shared_runtime().expect("runtime");
        let identity = HostIdentity::generate(&["localhost", "127.0.0.1"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_events) = rt.block_on(async {
            QuicHostServer::bind(
                "127.0.0.1:0".parse().expect("addr"),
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
                    require_pairing_code: true,
                },
            )
            .expect("bind host")
        });
        let host_port = server.local_addr().port();
        let pin = server.pairing_code().to_owned();

        let prebound = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind punch sock");
        let prebound_port = prebound.local_addr().expect("local addr").port();
        let punch_handle = Arc::new(VeloxPunchSocketHandle {
            socket: Mutex::new(Some(prebound)),
            public_addr: format!("127.0.0.1:{prebound_port}"),
            local_port: prebound_port,
            nat_symmetric: false,
        });
        assert_eq!(punch_handle.local_port(), prebound_port);
        assert_eq!(punch_handle.public_addr(), format!("127.0.0.1:{prebound_port}"));
        // [A2] Punch target validation MUST reject loopback, DNS, unspecified, multicast, broadcast.
        for bad_target in [
            format!("127.0.0.1:{host_port}"),
            "evil.example:47984".to_owned(),
            "0.0.0.0:47984".to_owned(),
            "224.0.0.1:47984".to_owned(),
            "255.255.255.255:47984".to_owned(),
            "203.0.113.10:0".to_owned(),
        ] {
            assert!(
                matches!(
                    punch_handle.send_punch_burst(bad_target.clone()),
                    Err(FfiError::InvalidAddress { .. })
                ),
                "expected InvalidAddress for punch target {bad_target:?}"
            );
        }

        // [B4] Extended pairing URI FFI roundtrip + malformed optional discard.
        let ext_uri = format!(
            "velox://pair?host=100.64.0.10&port={host_port}&fp={fp}&code={pin}&lan=192.168.1.50&ts=100.64.0.10&pub=203.0.113.10%3A51234&id=vlx-a1b2-c3d4&tag=Alice%2312345"
        );
        let parsed_ext = parse_extended_pairing_uri_ffi(ext_uri).expect("parse extended uri ffi");
        assert_eq!(parsed_ext.host, "100.64.0.10");
        assert_eq!(parsed_ext.port, host_port);
        assert_eq!(parsed_ext.cert_sha256, fp);
        assert_eq!(parsed_ext.pairing_code, pin);
        assert_eq!(parsed_ext.lan_ip.as_deref(), Some("192.168.1.50"));
        assert_eq!(parsed_ext.tailscale_ip.as_deref(), Some("100.64.0.10"));
        assert_eq!(
            parsed_ext.public_endpoint.as_deref(),
            Some("203.0.113.10:51234")
        );
        assert_eq!(parsed_ext.velox_id.as_deref(), Some("VLX-A1B2-C3D4"));
        assert_eq!(parsed_ext.user_tag.as_deref(), Some("Alice#12345"));
        assert!(parse_extended_pairing_uri_ffi("https://bad".to_owned()).is_err());

        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _frame: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _pcm_le_bytes: Vec<u8>, _sample_rate: u32, _channels: u8) {}
            fn on_clipboard(&self, _text: String) {}
            fn on_clipboard_image(&self, _width: u32, _height: u32, _png_bytes: Vec<u8>) {}
            fn on_file_received(&self, _root_name: String, _saved_path: String, _files_count: u32) {}
            fn on_stats(&self, _stats: FfiSessionStats) {}
            fn on_disconnected(&self, _reason: String) {}
        }

        let client = VeloxClientHandle::connect_with_punch_socket(
            Arc::clone(&punch_handle),
            "127.0.0.1".to_owned(),
            host_port,
            Some(fp),
            Some(pin),
            "Punch-Android".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("connect_with_punch_socket");

        // Second reuse of the same punch handle MUST fail cleanly with ConnectionFailed
        // (using a valid literal target so we prove the consumed-socket check triggers).
        assert!(matches!(
            punch_handle.send_punch_burst("203.0.113.10:47984".to_owned()),
            Err(FfiError::ConnectionFailed { .. })
        ));

        // Host must have seen the connection coming from the EXACT prebound_port!
        let mut saw_same_port = false;
        rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                if let Ok(Some(HostEvent::ClientConnected(peer))) =
                    tokio::time::timeout(rem, host_events.recv()).await
                {
                    assert_eq!(peer.remote_addr.port(), prebound_port);
                    saw_same_port = true;
                    break;
                }
            }
        });
        assert!(saw_same_port, "host must observe QUIC from exact prebound punch port");

        client.disconnect();
        server.shutdown_nonblocking();
    }

    #[test]
    fn wave1_ffi_relay_av1_ultra120_privacy_chroma_gamepad_mic_and_rumble_roundtrip() {
        use velox_core::audio::OpusMonoDecoder;
        use velox_signaling::{RelayServerConfig, VeloxSignalingRelay};

        let rt = shared_runtime().expect("shared runtime");
        let token_hex = generate_relay_token_hex_ffi().expect("relay token hex");
        assert_eq!(token_hex.len(), RELAY_TOKEN_LEN * 2);
        let token_bytes = decode_hex_relay_token(&token_hex).expect("decode relay token");
        assert_eq!(
            derive_relay_token_hex_ffi("room-secret".to_owned()),
            derive_relay_token_hex_ffi("room-secret".to_owned())
        );
        assert_eq!(default_relay_port(), 47988);

        let (relay_addr, relay_sd_tx, relay_task, server, mut host_events, fp, pin) =
            rt.block_on(async {
                let relay = VeloxSignalingRelay::bind(
                    SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                    RelayServerConfig::default(),
                )
                .await
                .expect("relay bind");
                let relay_addr = relay.local_addr();
                let (relay_sd_tx, relay_sd_rx) = watch::channel(false);
                let relay_task = tokio::spawn(relay.run(relay_sd_rx));

                let identity =
                    HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
                let fp = identity.cert_sha256.clone();
                let (server, host_events) = QuicHostServer::bind(
                    SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                    identity,
                    HostSessionConfig {
                        host_platform: PlatformKind::Windows,
                        capabilities: DeviceCapabilities {
                            supports_touch: false,
                            supports_mouse_keyboard: true,
                            supports_clipboard: true,
                        },
                        default_codec: CodecId::Av1,
                        width: 2560,
                        height: 1440,
                        fps: 120,
                        require_pairing_code: true,
                    },
                )
                .expect("host bind");
                server.set_host_av1_encode_supported(true);
                server
                    .enable_udp_relay(relay_addr, token_bytes)
                    .await
                    .expect("enable host relay");
                let pin = server.pairing_code().to_owned();
                (relay_addr, relay_sd_tx, relay_task, server, host_events, fp, pin)
            });

        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _frame: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _pcm_le_bytes: Vec<u8>, _sample_rate: u32, _channels: u8) {}
            fn on_clipboard(&self, _text: String) {}
            fn on_clipboard_image(&self, _width: u32, _height: u32, _png_bytes: Vec<u8>) {}
            fn on_file_received(&self, _root_name: String, _saved_path: String, _files_count: u32) {}
            fn on_stats(&self, _stats: FfiSessionStats) {}
            fn on_disconnected(&self, _reason: String) {}
        }

        let client = VeloxClientHandle::connect_via_relay(
            relay_addr.to_string(),
            token_hex,
            Some(fp),
            Some(pin),
            "Android-Warp".to_owned(),
            FfiCodec::Av1,
            FfiQualityProfile::Ultra120,
            Box::new(NoopCb),
        )
        .expect("FFI connect_via_relay succeeds");

        assert_eq!(client.welcome().selected_codec, FfiCodec::Av1);
        assert_eq!(client.welcome().fps, 120);

        let rumble_seen: Arc<Mutex<Option<FfiGamepadRumble>>> = Arc::new(Mutex::new(None));
        struct CaptureRumble(Arc<Mutex<Option<FfiGamepadRumble>>>);
        impl GamepadRumbleCallback for CaptureRumble {
            fn on_gamepad_rumble(&self, rumble: FfiGamepadRumble) {
                if let Ok(mut g) = self.0.lock() {
                    *g = Some(rumble);
                }
            }
        }
        client.set_gamepad_rumble_callback(Some(Box::new(CaptureRumble(Arc::clone(&rumble_seen)))));

        // Privacy + Chroma + Gamepad + 48kHz mono PCM mic (1920B) -> Opus -> 0x4D datagram!
        client.set_privacy_mode(true).expect("set_privacy_mode");
        client
            .set_chroma_mode(FfiChromaMode::Sharp444)
            .expect("set_chroma_mode");
        let ffi_gp = FfiGamepadState {
            controller_idx: 0,
            buttons: 0x1234,
            left_trigger: 180,
            right_trigger: 90,
            thumb_lx: 15_000,
            thumb_ly: -15_000,
            thumb_rx: 2_000,
            thumb_ry: -2_000,
        };
        client.send_gamepad_state(ffi_gp).expect("send_gamepad_state");

        // Invalid PCM length MUST fail cleanly.
        assert!(client.send_mic_pcm(vec![0u8; 64]).is_err());

        // Real 20ms 48kHz mono sine wave (960 i16 LE = 1920 bytes).
        let mut pcm_le = Vec::with_capacity(MIC_FRAME_PCM_LE_BYTES);
        for i in 0..960usize {
            let t = i as f32 / AUDIO_SAMPLE_RATE as f32;
            let sample = ((2.0 * std::f32::consts::PI * 520.0 * t).sin() * 11_000.0) as i16;
            pcm_le.extend_from_slice(&sample.to_le_bytes());
        }
        client.send_mic_pcm(pcm_le).expect("send_mic_pcm");

        rt.block_on(async {
            let mut got_privacy = false;
            let mut got_chroma = false;
            let mut got_gp = false;
            let mut got_mic_opus: Option<Vec<u8>> = None;
            let deadline = Instant::now() + Duration::from_secs(3);
            while !(got_privacy && got_chroma && got_gp && got_mic_opus.is_some())
                && Instant::now() < deadline
            {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::PrivacyModeChanged { enabled: true })) => {
                        got_privacy = true;
                    }
                    Ok(Some(HostEvent::ChromaModeChanged {
                        mode: ChromaMode::Sharp444,
                    })) => {
                        got_chroma = true;
                    }
                    Ok(Some(HostEvent::GamepadState(s))) if s == GamepadState::from(ffi_gp) => {
                        got_gp = true;
                    }
                    Ok(Some(HostEvent::MicAudioPacket { seq: 0, opus_data })) => {
                        got_mic_opus = Some(opus_data);
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            assert!(got_privacy && got_chroma && got_gp);
            let opus_data = got_mic_opus.expect("host must receive encoded mono Opus mic packet");
            let mut mono_dec = OpusMonoDecoder::new().expect("mono dec");
            let decoded = mono_dec.decode_i16(&opus_data).expect("decode mic opus");
            assert_eq!(decoded.len(), 960);
            let peak = decoded.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            assert!(peak > 1000, "decoded mic PCM must carry audible energy, got peak={peak}");

            // Host -> Client rumble feedback verified via both callback and poll_gamepad_rumble.
            server
                .send_gamepad_rumble(0, 240, 110)
                .await
                .expect("send rumble");
            let r_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < r_deadline {
                if rumble_seen.lock().ok().and_then(|g| *g).is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });

        let expected_rumble = FfiGamepadRumble {
            controller_idx: 0,
            large_motor: 240,
            small_motor: 110,
        };
        assert_eq!(
            rumble_seen.lock().ok().and_then(|g| *g),
            Some(expected_rumble)
        );
        assert_eq!(client.poll_gamepad_rumble(), Some(expected_rumble));
        assert_eq!(client.poll_gamepad_rumble(), None);

        client.disconnect();
        rt.block_on(async {
            server.shutdown().await;
            let _ = relay_sd_tx.send(true);
            let _ = relay_task.await;
        });
    }

    #[test]
    fn ffi_v022_wol_relay_crypto_cursor_shape_and_laser_ping_roundtrip() {
        // 1. WoL Relay E2E FFI roundtrip & strict AAD / anti-replay / MAC checks.
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_secs();
        let ct = encrypt_wol_relay_payload_ffi(
            "SUPER-SECRET-80BIT".to_owned(),
            "VLX-SRC".to_owned(),
            "VLX-BRIDGE".to_owned(),
            "wol-abc-123".to_owned(),
            "02-1a-2b-3c-4d-5e".to_owned(),
            now_unix,
        )
        .expect("encrypt wol relay ffi");
        let mac = decrypt_wol_relay_payload_ffi(
            "SUPER-SECRET-80BIT".to_owned(),
            "VLX-SRC".to_owned(),
            "VLX-BRIDGE".to_owned(),
            "wol-abc-123".to_owned(),
            ct.clone(),
        )
        .expect("decrypt wol relay ffi");
        assert_eq!(mac, "02:1A:2B:3C:4D:5E");

        // Stale authenticated timestamp (> 60s old) MUST be rejected to block cloud replay attacks.
        let stale_ct = encrypt_wol_relay_payload_ffi(
            "SUPER-SECRET-80BIT".to_owned(),
            "VLX-SRC".to_owned(),
            "VLX-BRIDGE".to_owned(),
            "wol-stale-123".to_owned(),
            "02:1A:2B:3C:4D:5E".to_owned(),
            now_unix.saturating_sub(120),
        )
        .expect("encrypt stale wol relay ffi");
        assert!(decrypt_wol_relay_payload_ffi(
            "SUPER-SECRET-80BIT".to_owned(),
            "VLX-SRC".to_owned(),
            "VLX-BRIDGE".to_owned(),
            "wol-stale-123".to_owned(),
            stale_ct,
        )
        .is_err());

        // Wrong AAD or secret MUST fail.
        assert!(decrypt_wol_relay_payload_ffi(
            "SUPER-SECRET-80BIT".to_owned(),
            "VLX-SRC".to_owned(),
            "VLX-BRIDGE".to_owned(),
            "wol-wrong".to_owned(),
            ct,
        )
        .is_err());
        // Broadcast/invalid MAC MUST fail before encryption.
        assert!(encrypt_wol_relay_payload_ffi(
            "SUPER-SECRET-80BIT".to_owned(),
            "VLX-SRC".to_owned(),
            "VLX-BRIDGE".to_owned(),
            "wol-abc-123".to_owned(),
            "FF:FF:FF:FF:FF:FF".to_owned(),
            now_unix,
        )
        .is_err());

        // 2. End-to-end CursorShape (cached + live) and LaserPing over FFI VeloxClientHandle.
        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _frame: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _pcm_le_bytes: Vec<u8>, _sample_rate: u32, _channels: u8) {}
            fn on_clipboard(&self, _text: String) {}
            fn on_clipboard_image(&self, _width: u32, _height: u32, _png_bytes: Vec<u8>) {}
            fn on_file_received(
                &self,
                _root_name: String,
                _saved_path: String,
                _files_count: u32,
            ) {
            }
            fn on_stats(&self, _stats: FfiSessionStats) {}
            fn on_disconnected(&self, _reason: String) {}
        }

        let rt = shared_runtime().expect("shared runtime");
        let (server, mut host_events, addr, fp, pin) = rt.block_on(async {
            let identity =
                HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("host identity");
            let fp = identity.cert_sha256.clone();
            let (server, host_events) = QuicHostServer::bind(
                "127.0.0.1:0".parse().expect("bind"),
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
                    require_pairing_code: true,
                },
            )
            .expect("bind host");
            server.set_max_clients(4);
            let addr = server.local_addr();
            let pin = server.pairing_code().to_owned();
            (server, host_events, addr, fp, pin)
        });

        let cached_shape = CursorShapeData {
            visible: true,
            width: 2,
            height: 2,
            hotspot_x: 1,
            hotspot_y: 0,
            shape_hash: 0xCAFE_1234,
            rgba: vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255],
        };
        rt.block_on(async {
            server
                .send_cursor_shape(cached_shape.clone())
                .await
                .expect("cache initial shape");
        });

        let c1 = VeloxClientHandle::connect(
            addr.ip().to_string(),
            addr.port(),
            Some(fp.clone()),
            Some(pin.clone()),
            "Android-One".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("c1 connect");

        let c2 = VeloxClientHandle::connect(
            addr.ip().to_string(),
            addr.port(),
            Some(fp),
            Some(pin),
            "Android-Two".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("c2 connect");

        let cursor_seen: Arc<Mutex<Option<FfiCursorShape>>> = Arc::new(Mutex::new(None));
        struct CaptureCursor(Arc<Mutex<Option<FfiCursorShape>>>);
        impl CursorShapeCallback for CaptureCursor {
            fn on_cursor_shape(&self, shape: FfiCursorShape) {
                if let Ok(mut g) = self.0.lock() {
                    *g = Some(shape);
                }
            }
        }
        c1.set_cursor_shape_callback(Some(Box::new(CaptureCursor(Arc::clone(&cursor_seen)))));

        let laser_seen: Arc<Mutex<Option<FfiLaserPing>>> = Arc::new(Mutex::new(None));
        struct CaptureLaser(Arc<Mutex<Option<FfiLaserPing>>>);
        impl LaserPingCallback for CaptureLaser {
            fn on_laser_ping(&self, ping: FfiLaserPing) {
                if let Ok(mut g) = self.0.lock() {
                    *g = Some(ping);
                }
            }
        }
        c2.set_laser_ping_callback(Some(Box::new(CaptureLaser(Arc::clone(&laser_seen)))));

        // Wait for initial cached cursor to arrive via callback.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if cursor_seen.lock().ok().and_then(|g| g.clone()).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            cursor_seen.lock().ok().and_then(|g| g.clone()),
            Some(FfiCursorShape::from(cached_shape))
        );

        // Invalid color_idx >= 8 fails cleanly.
        assert!(c1.send_laser_ping(1000, 2000, 8).is_err());

        // Valid LaserPing from c1 reaches Host AND c2 callback!
        c1.send_laser_ping(12_345, 54_321, 5)
            .expect("send_laser_ping");

        let expected_ping = FfiLaserPing {
            x_norm: 12_345,
            y_norm: 54_321,
            color_idx: 5,
        };
        let p_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < p_deadline {
            if laser_seen.lock().ok().and_then(|g| *g).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            laser_seen.lock().ok().and_then(|g| *g),
            Some(expected_ping)
        );
        assert_eq!(c2.poll_laser_ping(), Some(expected_ping));

        let host_saw_ping = rt.block_on(async {
            let h_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < h_deadline {
                let rem = h_deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::LaserPing {
                        client_name,
                        x_norm: 12_345,
                        y_norm: 54_321,
                        color_idx: 5,
                    })) if client_name == "Android-One" => return true,
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(host_saw_ping, "host must receive LaserPing from Android-One");

        c1.disconnect();
        c2.disconnect();
        rt.block_on(async {
            server.shutdown().await;
        });
    }

    #[test]
    fn sprint2_aether_ffi_record_conversions_preserve_fields_and_sanitize_source() {
        let all_media_actions = [
            (RemoteMediaAction::PlayPause, FfiRemoteMediaAction::PlayPause),
            (RemoteMediaAction::NextTrack, FfiRemoteMediaAction::NextTrack),
            (RemoteMediaAction::PrevTrack, FfiRemoteMediaAction::PrevTrack),
            (RemoteMediaAction::Stop, FfiRemoteMediaAction::Stop),
            (RemoteMediaAction::VolumeUp, FfiRemoteMediaAction::VolumeUp),
            (RemoteMediaAction::VolumeDown, FfiRemoteMediaAction::VolumeDown),
        ];
        for (core_action, ffi_action) in all_media_actions {
            assert_eq!(FfiRemoteMediaAction::from(core_action), ffi_action);
            assert_eq!(RemoteMediaAction::from(ffi_action), core_action);
        }

        let clip_payload = AetherClipboardPayload {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            entry_id: "clip-1234567890abcdef".to_owned(),
            mime: "text/plain".to_owned(),
            content_utf8: "Hello Sprint 2".to_owned(),
            sha256_hex: "a".repeat(64),
            source_device: "  Cosmin\u{202E}-PC\t\nLab  ".to_owned(),
            timestamp_ms: 1_735_000_000_123,
            sensitive_redacted: false,
        };
        let ffi_clip = FfiAetherClipboard::from(clip_payload);
        assert_eq!(ffi_clip.entry_id, "clip-1234567890abcdef");
        assert_eq!(ffi_clip.mime, "text/plain");
        assert_eq!(ffi_clip.content_utf8, "Hello Sprint 2");
        assert_eq!(ffi_clip.sha256_hex, "a".repeat(64));
        assert_eq!(ffi_clip.source_device, "Cosmin-PC Lab");
        assert_eq!(ffi_clip.timestamp_ms, 1_735_000_000_123);
        assert!(!ffi_clip.sensitive_redacted);

        let media_ctrl = AetherMediaControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            command: Some(RemoteMediaAction::PlayPause),
            volume_percent: Some(64),
            muted: Some(false),
            playback_state: Some(AetherMediaPlaybackState {
                is_playing: true,
                title: "Midnight City".to_owned(),
                artist: "M83".to_owned(),
                position_ms: 42_000,
                duration_ms: 243_000,
            }),
        };
        let ffi_media = FfiAetherMediaControl::from(media_ctrl);
        assert_eq!(ffi_media.command, Some(FfiRemoteMediaAction::PlayPause));
        assert_eq!(ffi_media.volume_percent, Some(64));
        assert_eq!(ffi_media.muted, Some(false));
        assert_eq!(
            ffi_media.playback_state,
            Some(FfiAetherMediaPlaybackState {
                is_playing: true,
                title: "Midnight City".to_owned(),
                artist: "M83".to_owned(),
                position_ms: 42_000,
                duration_ms: 243_000,
            })
        );

        let all_ft_actions = [
            (AetherFileTransferAction::Offer, "offer"),
            (AetherFileTransferAction::Accept, "accept"),
            (AetherFileTransferAction::Reject, "reject"),
            (AetherFileTransferAction::Pause, "pause"),
            (AetherFileTransferAction::Resume, "resume"),
            (AetherFileTransferAction::Cancel, "cancel"),
            (AetherFileTransferAction::Progress, "progress"),
            (AetherFileTransferAction::Completed, "completed"),
        ];
        for (core_act, expected_str) in all_ft_actions {
            let ft = AetherFileTransferControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                transfer_id: "tx-42".to_owned(),
                action: core_act,
                root_name: "project".to_owned(),
                total_files: 7,
                total_bytes: 4096,
                transferred_bytes: 2048,
                sha256_hex: Some("b".repeat(64)),
            };
            let ffi_ft = FfiAetherFileTransferControl::from(ft);
            assert_eq!(ffi_ft.transfer_id, "tx-42");
            assert_eq!(ffi_ft.action, expected_str);
            assert_eq!(ffi_ft.root_name, "project");
            assert_eq!(ffi_ft.total_files, 7);
            assert_eq!(ffi_ft.total_bytes, 4096);
            assert_eq!(ffi_ft.transferred_bytes, 2048);
            assert_eq!(ffi_ft.sha256_hex, Some("b".repeat(64)));
        }

        // Authoritative host snapshot (`command: None`, `playback_state: None`) MUST clear
        // previous Now Playing track while preserving volume/mute, whereas a command-only
        // message keeps previous playback_state.
        let playing = FfiAetherMediaControl {
            command: None,
            volume_percent: Some(64),
            muted: Some(false),
            playback_state: Some(FfiAetherMediaPlaybackState {
                is_playing: true,
                title: "Midnight City".to_owned(),
                artist: "M83".to_owned(),
                position_ms: 42_000,
                duration_ms: 243_000,
            }),
        };
        let cmd_only = FfiAetherMediaControl {
            command: Some(FfiRemoteMediaAction::PlayPause),
            volume_percent: None,
            muted: None,
            playback_state: None,
        };
        let after_cmd = merge_media_control_v2(Some(&playing), &cmd_only);
        assert_eq!(after_cmd.playback_state, playing.playback_state);
        assert_eq!(after_cmd.volume_percent, Some(64));

        let stopped_snapshot = FfiAetherMediaControl {
            command: None,
            volume_percent: Some(64),
            muted: Some(true),
            playback_state: None,
        };
        let cleared = merge_media_control_v2(Some(&playing), &stopped_snapshot);
        assert_eq!(cleared.playback_state, None);
        assert_eq!(cleared.volume_percent, Some(64));
        assert_eq!(cleared.muted, Some(true));
    }

    #[test]
    fn sprint2_client_handle_clipboard_media_and_file_transfer_v2_roundtrip() {
        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _frame: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _pcm_le_bytes: Vec<u8>, _sample_rate: u32, _channels: u8) {}
            fn on_clipboard(&self, _text: String) {}
            fn on_clipboard_image(&self, _width: u32, _height: u32, _png_bytes: Vec<u8>) {}
            fn on_file_received(
                &self,
                _root_name: String,
                _saved_path: String,
                _files_count: u32,
            ) {
            }
            fn on_stats(&self, _stats: FfiSessionStats) {}
            fn on_disconnected(&self, _reason: String) {}
        }

        let rt = shared_runtime().expect("shared runtime");
        let (server, mut host_events, addr, fp, pin) = rt.block_on(async {
            let identity =
                HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
            let fp = identity.cert_sha256.clone();
            let (server, host_events) = QuicHostServer::bind(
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
                    require_pairing_code: true,
                },
            )
            .expect("bind host");
            let addr = server.local_addr();
            let pin = server.pairing_code().to_owned();
            (server, host_events, addr, fp, pin)
        });

        let client = VeloxClientHandle::connect(
            addr.ip().to_string(),
            addr.port(),
            Some(fp),
            Some(pin),
            "Pixel-9".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("connect");

        // Wait until host registers the client before pushing initial MediaControlV2 snapshot.
        let connected = rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::ClientConnected(_))) => return true,
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(connected, "host must observe ClientConnected");

        // Validation guards on outbound FFI helpers.
        assert!(client
            .send_clipboard_v2_text("   ".to_owned(), "Pixel-9".to_owned())
            .is_err());
        assert!(client
            .send_clipboard_v2_text("bad\0text".to_owned(), "Pixel-9".to_owned())
            .is_err());
        assert!(client.send_media_control_v2(None, None, None).is_err());
        assert!(client.send_media_control_v2(None, Some(101), None).is_err());

        // Host pushes TWO partial MediaControlV2 snapshots (volume first, then playback state)
        // BEFORE client attaches callback -> unseen replay MUST merge both so neither is lost!
        let host_media_vol = AetherMediaControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            command: None,
            volume_percent: Some(73),
            muted: Some(false),
            playback_state: None,
        };
        let host_media_pb = AetherMediaControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            command: None,
            volume_percent: None,
            muted: None,
            playback_state: Some(AetherMediaPlaybackState {
                is_playing: true,
                title: "Starlight".to_owned(),
                artist: "Muse".to_owned(),
                position_ms: 12_000,
                duration_ms: 240_000,
            }),
        };
        let expected_merged_media = FfiAetherMediaControl {
            command: None,
            volume_percent: Some(73),
            muted: Some(false),
            playback_state: Some(FfiAetherMediaPlaybackState {
                is_playing: true,
                title: "Starlight".to_owned(),
                artist: "Muse".to_owned(),
                position_ms: 12_000,
                duration_ms: 240_000,
            }),
        };
        let host_clip =
            build_aether_clipboard_payload("from-windows-pc", "Cosmin-PC", 1_735_000_111_222)
                .expect("build host clipboard v2");
        let host_ft = AetherFileTransferControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            transfer_id: "tx-sprint2-1".to_owned(),
            action: AetherFileTransferAction::Progress,
            root_name: "docs".to_owned(),
            total_files: 3,
            total_bytes: 10_000,
            transferred_bytes: 5_000,
            sha256_hex: None,
        };
        rt.block_on(async {
            server
                .send_media_control_v2(host_media_vol, None)
                .await
                .expect("host send_media_control_v2 vol");
            server
                .send_media_control_v2(host_media_pb, None)
                .await
                .expect("host send_media_control_v2 pb");
            server
                .send_clipboard_v2(host_clip.clone())
                .await
                .expect("host send_clipboard_v2");
            // Duplicate exact clipboard (same sha256 + timestamp) should be deduped.
            server
                .send_clipboard_v2(host_clip.clone())
                .await
                .expect("host send_clipboard_v2 dup");
            server
                .send_file_transfer_v2(host_ft.clone(), None)
                .await
                .expect("host send_file_transfer_v2");
        });

        // Allow events to reach client before attaching callbacks.
        std::thread::sleep(Duration::from_millis(80));

        let clip_seen: Arc<Mutex<Vec<FfiAetherClipboard>>> = Arc::new(Mutex::new(Vec::new()));
        struct CaptureClip(Arc<Mutex<Vec<FfiAetherClipboard>>>);
        impl ClipboardV2Callback for CaptureClip {
            fn on_clipboard_v2(&self, payload: FfiAetherClipboard) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(payload);
                }
            }
        }
        let media_seen: Arc<Mutex<Vec<FfiAetherMediaControl>>> = Arc::new(Mutex::new(Vec::new()));
        struct CaptureMedia(Arc<Mutex<Vec<FfiAetherMediaControl>>>);
        impl MediaControlV2Callback for CaptureMedia {
            fn on_media_control_v2(&self, control: FfiAetherMediaControl) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(control);
                }
            }
        }
        let ft_seen: Arc<Mutex<Vec<FfiAetherFileTransferControl>>> =
            Arc::new(Mutex::new(Vec::new()));
        struct CaptureFt(Arc<Mutex<Vec<FfiAetherFileTransferControl>>>);
        impl FileTransferV2Callback for CaptureFt {
            fn on_file_transfer_v2(&self, control: FfiAetherFileTransferControl) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(control);
                }
            }
        }

        client.set_clipboard_v2_callback(Some(Box::new(CaptureClip(Arc::clone(&clip_seen)))));
        client.set_media_control_v2_callback(Some(Box::new(CaptureMedia(Arc::clone(&media_seen)))));
        client.set_file_transfer_v2_callback(Some(Box::new(CaptureFt(Arc::clone(&ft_seen)))));

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let have_all = clip_seen.lock().map(|g| !g.is_empty()).unwrap_or(false)
                && media_seen.lock().map(|g| !g.is_empty()).unwrap_or(false)
                && ft_seen.lock().map(|g| !g.is_empty()).unwrap_or(false);
            if have_all {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            clip_seen.lock().expect("clip lock").as_slice(),
            &[FfiAetherClipboard::from(host_clip)]
        );
        assert_eq!(
            media_seen.lock().expect("media lock").as_slice(),
            &[expected_merged_media]
        );
        assert_eq!(
            ft_seen.lock().expect("ft lock").as_slice(),
            &[FfiAetherFileTransferControl::from(host_ft)]
        );

        // Outbound Android -> Host ClipboardV2 & MediaControlV2.
        client
            .send_clipboard_v2_text("hello from phone".to_owned(), "Pixel 9".to_owned())
            .expect("send_clipboard_v2_text");
        client
            .send_media_control_v2(
                Some(FfiRemoteMediaAction::NextTrack),
                Some(HOST_VOLUME_KEEP_LEVEL),
                Some(true),
            )
            .expect("send_media_control_v2");

        let (saw_clip_v2, saw_media_v2) = rt.block_on(async {
            let mut got_clip = false;
            let mut got_media = false;
            let h_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < h_deadline && !(got_clip && got_media) {
                let rem = h_deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::ClipboardV2 { payload, .. }))
                        if payload.content_utf8 == "hello from phone"
                            && payload.source_device == "Pixel 9" =>
                    {
                        got_clip = true;
                    }
                    Ok(Some(HostEvent::MediaControlV2 { control, .. }))
                        if control.command == Some(RemoteMediaAction::NextTrack)
                            && control.volume_percent == Some(HOST_VOLUME_KEEP_LEVEL)
                            && control.muted == Some(true) =>
                    {
                        got_media = true;
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            (got_clip, got_media)
        });
        assert!(saw_clip_v2, "host must receive ClipboardV2 from client");
        assert!(saw_media_v2, "host must receive MediaControlV2 from client");

        client.disconnect();
        assert!(client
            .clipboard_v2_slot
            .lock()
            .expect("slot")
            .callback
            .is_none());
        assert!(client
            .media_control_v2_slot
            .lock()
            .expect("slot")
            .callback
            .is_none());
        assert!(client
            .file_transfer_v2_slot
            .lock()
            .expect("slot")
            .callback
            .is_none());

        rt.block_on(async {
            server.shutdown().await;
        });
    }

    #[test]
    fn ffi_aether_telemetry_and_remote_input_conversions() {
        let net_pairs = [
            (FfiAetherNetworkKind::Unknown, AetherNetworkKind::Unknown),
            (FfiAetherNetworkKind::Lan, AetherNetworkKind::Lan),
            (FfiAetherNetworkKind::Wifi, AetherNetworkKind::Wifi),
            (FfiAetherNetworkKind::Cellular, AetherNetworkKind::Cellular),
            (FfiAetherNetworkKind::Tailscale, AetherNetworkKind::Tailscale),
            (FfiAetherNetworkKind::Relay, AetherNetworkKind::Relay),
        ];
        for (ffi_k, core_k) in net_pairs {
            assert_eq!(AetherNetworkKind::from(ffi_k), core_k);
            assert_eq!(FfiAetherNetworkKind::from(core_k), ffi_k);
        }

        let mode_pairs = [
            (
                FfiAetherRemoteInputMode::FullStream,
                AetherRemoteInputMode::FullStream,
            ),
            (
                FfiAetherRemoteInputMode::TouchpadOnly,
                AetherRemoteInputMode::TouchpadOnly,
            ),
            (
                FfiAetherRemoteInputMode::RemoteMedia,
                AetherRemoteInputMode::RemoteMedia,
            ),
            (
                FfiAetherRemoteInputMode::GamepadOnly,
                AetherRemoteInputMode::GamepadOnly,
            ),
        ];
        for (ffi_m, core_m) in mode_pairs {
            assert_eq!(AetherRemoteInputMode::from(ffi_m), core_m);
            assert_eq!(FfiAetherRemoteInputMode::from(core_m), ffi_m);
        }

        let ffi_tel = FfiAetherDeviceTelemetry {
            battery_pct: Some(84),
            charging: true,
            rtt_ms: Some(4),
            network_kind: FfiAetherNetworkKind::Tailscale,
            cpu_pct: Some(19),
            gpu_pct: Some(0),
            wol_capable: true,
        };
        let core_tel: AetherDeviceTelemetry = ffi_tel.into();
        assert_eq!(core_tel.schema_version, AETHER_CONTROL_SCHEMA_VERSION);
        assert!(core_tel.validate().is_ok());
        assert_eq!(FfiAetherDeviceTelemetry::from(core_tel), ffi_tel);

        let ffi_ctrl = FfiAetherRemoteInputControl {
            mode: FfiAetherRemoteInputMode::GamepadOnly,
            video_enabled: false,
            haptics_enabled: true,
        };
        let core_ctrl: AetherRemoteInputControl = ffi_ctrl.into();
        assert_eq!(core_ctrl.schema_version, AETHER_CONTROL_SCHEMA_VERSION);
        assert!(core_ctrl.validate().is_ok());
        assert_eq!(FfiAetherRemoteInputControl::from(core_ctrl), ffi_ctrl);
    }

    #[test]
    fn aether_telemetry_v2_and_remote_input_v2_ffi_roundtrip_and_replay() {
        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _frame: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _pcm_le_bytes: Vec<u8>, _sample_rate: u32, _channels: u8) {}
            fn on_clipboard(&self, _text: String) {}
            fn on_clipboard_image(&self, _width: u32, _height: u32, _png_bytes: Vec<u8>) {}
            fn on_file_received(&self, _root_name: String, _saved_path: String, _files_count: u32) {}
            fn on_stats(&self, _stats: FfiSessionStats) {}
            fn on_disconnected(&self, _reason: String) {}
        }

        let rt = shared_runtime().expect("runtime");
        let (server, mut host_events, addr, fp, pin) = rt.block_on(async {
            let identity =
                HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
            let fp = identity.cert_sha256.clone();
            let (server, host_events) = QuicHostServer::bind(
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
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
                    require_pairing_code: true,
                },
            )
            .expect("bind host");
            let addr = server.local_addr();
            let pin = server.pairing_code().to_owned();
            (server, host_events, addr, fp, pin)
        });

        let client = VeloxClientHandle::connect(
            addr.ip().to_string(),
            addr.port(),
            Some(fp),
            Some(pin),
            "Pixel-9-Remote".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("connect");

        let connected = rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::ClientConnected(_))) => return true,
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(connected, "host must observe ClientConnected");

        // Validation guards on outbound telemetry fields (> 100%).
        assert!(client
            .send_telemetry_v2(FfiAetherDeviceTelemetry {
                battery_pct: Some(101),
                charging: false,
                rtt_ms: Some(5),
                network_kind: FfiAetherNetworkKind::Wifi,
                cpu_pct: None,
                gpu_pct: None,
                wol_capable: false,
            })
            .is_err());
        assert!(client
            .send_telemetry_v2(FfiAetherDeviceTelemetry {
                battery_pct: Some(80),
                charging: false,
                rtt_ms: None,
                network_kind: FfiAetherNetworkKind::Lan,
                cpu_pct: Some(120),
                gpu_pct: None,
                wol_capable: false,
            })
            .is_err());

        // Host sends TelemetryV2 & RemoteInputV2 BEFORE client attaches callbacks -> unseen replay.
        let host_tel = AetherDeviceTelemetry {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            battery_pct: None,
            charging: true,
            rtt_ms: Some(3),
            network_kind: AetherNetworkKind::Lan,
            cpu_pct: Some(14),
            gpu_pct: Some(0),
            wol_capable: true,
        };
        let host_ri = AetherRemoteInputControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            mode: AetherRemoteInputMode::TouchpadOnly,
            video_enabled: false,
            haptics_enabled: true,
        };
        rt.block_on(async {
            server
                .send_telemetry_v2(host_tel, None)
                .await
                .expect("host send_telemetry_v2");
            server
                .send_remote_input_v2(host_ri, None)
                .await
                .expect("host send_remote_input_v2");
        });
        std::thread::sleep(Duration::from_millis(80));

        let tel_seen: Arc<Mutex<Vec<FfiAetherDeviceTelemetry>>> = Arc::new(Mutex::new(Vec::new()));
        struct CaptureTel(Arc<Mutex<Vec<FfiAetherDeviceTelemetry>>>);
        impl TelemetryV2Callback for CaptureTel {
            fn on_telemetry_v2(&self, telemetry: FfiAetherDeviceTelemetry) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(telemetry);
                }
            }
        }
        let ri_seen: Arc<Mutex<Vec<FfiAetherRemoteInputControl>>> =
            Arc::new(Mutex::new(Vec::new()));
        struct CaptureRi(Arc<Mutex<Vec<FfiAetherRemoteInputControl>>>);
        impl RemoteInputV2Callback for CaptureRi {
            fn on_remote_input_v2(&self, control: FfiAetherRemoteInputControl) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(control);
                }
            }
        }

        client.set_telemetry_v2_callback(Some(Box::new(CaptureTel(Arc::clone(&tel_seen)))));
        client.set_remote_input_v2_callback(Some(Box::new(CaptureRi(Arc::clone(&ri_seen)))));

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let have_all = tel_seen.lock().map(|g| !g.is_empty()).unwrap_or(false)
                && ri_seen.lock().map(|g| !g.is_empty()).unwrap_or(false);
            if have_all {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            tel_seen.lock().expect("tel lock").as_slice(),
            &[FfiAetherDeviceTelemetry::from(host_tel)]
        );
        assert_eq!(
            ri_seen.lock().expect("ri lock").as_slice(),
            &[FfiAetherRemoteInputControl::from(host_ri)]
        );

        // Live RTT query must succeed (bounded u16).
        let live_rtt = client.get_current_rtt_ms();
        assert!(live_rtt < 5_000, "loopback RTT must be sane: {live_rtt}ms");

        // Outbound Android -> Host TelemetryV2 & RemoteInputV2.
        let phone_tel = FfiAetherDeviceTelemetry {
            battery_pct: Some(88),
            charging: true,
            rtt_ms: Some(live_rtt),
            network_kind: FfiAetherNetworkKind::Wifi,
            cpu_pct: None,
            gpu_pct: None,
            wol_capable: false,
        };
        let phone_ri = FfiAetherRemoteInputControl {
            mode: FfiAetherRemoteInputMode::RemoteMedia,
            video_enabled: false,
            haptics_enabled: true,
        };
        client.send_telemetry_v2(phone_tel).expect("send_telemetry_v2");
        client
            .send_remote_input_v2(phone_ri)
            .expect("send_remote_input_v2");

        let (saw_tel, saw_ri) = rt.block_on(async {
            let mut got_tel = false;
            let mut got_ri = false;
            let h_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < h_deadline && !(got_tel && got_ri) {
                let rem = h_deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::TelemetryV2 { telemetry, .. }))
                        if FfiAetherDeviceTelemetry::from(telemetry) == phone_tel =>
                    {
                        got_tel = true;
                    }
                    Ok(Some(HostEvent::RemoteInputV2 { control, .. }))
                        if FfiAetherRemoteInputControl::from(control) == phone_ri =>
                    {
                        got_ri = true;
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            (got_tel, got_ri)
        });
        assert!(saw_tel, "host must receive TelemetryV2 from client");
        assert!(saw_ri, "host must receive RemoteInputV2 from client");

        client.disconnect();
        assert_eq!(client.get_current_rtt_ms(), 0);
        assert!(client
            .telemetry_v2_slot
            .lock()
            .expect("tel slot")
            .callback
            .is_none());
        assert!(client
            .remote_input_v2_slot
            .lock()
            .expect("ri slot")
            .callback
            .is_none());
        assert!(client
            .send_telemetry_v2(phone_tel)
            .is_err());

        rt.block_on(async {
            server.shutdown().await;
        });
    }

    #[test]
    fn ffi_rezume_v2_and_notification_v2_conversions_and_validation() {
        for (ffi_k, core_k) in [
            (FfiAetherRezumeKind::Url, AetherRezumeKind::Url),
            (
                FfiAetherRezumeKind::MediaTimestamp,
                AetherRezumeKind::MediaTimestamp,
            ),
            (FfiAetherRezumeKind::TextNote, AetherRezumeKind::TextNote),
            (FfiAetherRezumeKind::FilePath, AetherRezumeKind::FilePath),
        ] {
            assert_eq!(AetherRezumeKind::from(ffi_k), core_k);
            assert_eq!(FfiAetherRezumeKind::from(core_k), ffi_k);
        }

        for (ffi_a, core_a) in [
            (
                FfiAetherNotificationAction::Posted,
                AetherNotificationAction::Posted,
            ),
            (
                FfiAetherNotificationAction::Updated,
                AetherNotificationAction::Updated,
            ),
            (
                FfiAetherNotificationAction::Dismissed,
                AetherNotificationAction::Dismissed,
            ),
            (
                FfiAetherNotificationAction::QuickReply,
                AetherNotificationAction::QuickReply,
            ),
        ] {
            assert_eq!(AetherNotificationAction::from(ffi_a), core_a);
            assert_eq!(FfiAetherNotificationAction::from(core_a), ffi_a);
        }

        let rez_ffi = FfiAetherRezumeHandoff {
            handoff_id: "rez-01".to_owned(),
            kind: FfiAetherRezumeKind::Url,
            title: "Docs".to_owned(),
            payload: "https://velox.app/docs".to_owned(),
            position_secs: Some(42),
            source_device: "Pixel 9".to_owned(),
        };
        let rez_core = AetherRezumeHandoff::from(rez_ffi.clone());
        assert_eq!(rez_core.schema_version, AETHER_CONTROL_SCHEMA_VERSION);
        assert!(rez_core.validate().is_ok());
        assert_eq!(FfiAetherRezumeHandoff::from(rez_core), rez_ffi);

        let notif_ffi = FfiAetherNotificationBridge {
            notification_id: "notif-01".to_owned(),
            action: FfiAetherNotificationAction::QuickReply,
            app_name: "WhatsApp".to_owned(),
            package_name: "com.whatsapp".to_owned(),
            title: "Alice".to_owned(),
            body: "Ciao!".to_owned(),
            timestamp_ms: 1_735_000_000_000,
            reply_text: Some("Arrivo subito!".to_owned()),
        };
        let notif_core = AetherNotificationBridge::from(notif_ffi.clone());
        assert_eq!(notif_core.schema_version, AETHER_CONTROL_SCHEMA_VERSION);
        assert!(notif_core.validate().is_ok());
        assert_eq!(FfiAetherNotificationBridge::from(notif_core), notif_ffi);
    }

    #[test]
    fn client_rezume_v2_and_notification_v2_roundtrip_and_unseen_replay() {
        let rt = shared_runtime().expect("shared runtime");
        let (server, mut host_events, addr, cert, pin) = rt.block_on(async {
            let identity =
                HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
            let fp = identity.cert_sha256.clone();
            let (server, host_events) = QuicHostServer::bind(
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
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
                    require_pairing_code: true,
                },
            )
            .expect("bind host");
            let addr = server.local_addr();
            let pin = server.pairing_code().to_owned();
            (server, host_events, addr, fp, pin)
        });

        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _: Vec<u8>, _: u32, _: u8) {}
            fn on_clipboard(&self, _: String) {}
            fn on_clipboard_image(&self, _: u32, _: u32, _: Vec<u8>) {}
            fn on_file_received(&self, _: String, _: String, _: u32) {}
            fn on_stats(&self, _: FfiSessionStats) {}
            fn on_disconnected(&self, _: String) {}
        }

        let client = VeloxClientHandle::connect(
            addr.ip().to_string(),
            addr.port(),
            Some(cert),
            Some(pin),
            "android-rezume-test".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("connect");

        let connected = rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::ClientConnected(_))) => return true,
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(connected, "host must observe ClientConnected");

        // Invalid RezumeV2 payloads MUST be rejected locally before wire send.
        assert!(client
            .send_rezume_v2(FfiAetherRezumeHandoff {
                handoff_id: "bad-url-1".to_owned(),
                kind: FfiAetherRezumeKind::Url,
                title: "Bad".to_owned(),
                payload: "javascript:alert(1)".to_owned(),
                position_secs: None,
                source_device: "Pixel".to_owned(),
            })
            .is_err());
        assert!(client
            .send_rezume_v2(FfiAetherRezumeHandoff {
                handoff_id: String::new(),
                kind: FfiAetherRezumeKind::TextNote,
                title: "Empty id".to_owned(),
                payload: "hello".to_owned(),
                position_secs: None,
                source_device: "Pixel".to_owned(),
            })
            .is_err());
        assert!(client
            .send_rezume_v2(FfiAetherRezumeHandoff {
                handoff_id: "bad-path-1".to_owned(),
                kind: FfiAetherRezumeKind::FilePath,
                title: "Traversal".to_owned(),
                payload: "..\\secret.txt".to_owned(),
                position_secs: None,
                source_device: "Pixel".to_owned(),
            })
            .is_err());

        // Invalid NotificationV2 payloads MUST be rejected locally before wire send.
        assert!(client
            .send_notification_v2(FfiAetherNotificationBridge {
                notification_id: "bad-reply-1".to_owned(),
                action: FfiAetherNotificationAction::QuickReply,
                app_name: "WhatsApp".to_owned(),
                package_name: "com.whatsapp".to_owned(),
                title: "Bob".to_owned(),
                body: "Hi".to_owned(),
                timestamp_ms: 1_735_000_000_000,
                reply_text: None,
            })
            .is_err());
        assert!(client
            .send_notification_v2(FfiAetherNotificationBridge {
                notification_id: "bad-pkg-1".to_owned(),
                action: FfiAetherNotificationAction::Posted,
                app_name: "App".to_owned(),
                package_name: "com.bad package".to_owned(),
                title: "T".to_owned(),
                body: "B".to_owned(),
                timestamp_ms: 1_735_000_000_000,
                reply_text: None,
            })
            .is_err());
        assert!(client
            .send_notification_v2(FfiAetherNotificationBridge {
                notification_id: String::new(),
                action: FfiAetherNotificationAction::Dismissed,
                app_name: "App".to_owned(),
                package_name: "com.app".to_owned(),
                title: String::new(),
                body: String::new(),
                timestamp_ms: 1_735_000_000_000,
                reply_text: None,
            })
            .is_err());

        // Host sends RezumeV2 & NotificationV2(QuickReply) BEFORE client attaches callbacks -> unseen replay.
        let host_rez = AetherRezumeHandoff {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            handoff_id: "pc-rez-42".to_owned(),
            kind: AetherRezumeKind::Url,
            title: "GitHub PR".to_owned(),
            payload: "https://github.com/cosminministeri/velox".to_owned(),
            position_secs: None,
            source_device: "Desktop-PC".to_owned(),
        };
        let host_notif = AetherNotificationBridge {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            notification_id: "n_deadbeef".to_owned(),
            action: AetherNotificationAction::QuickReply,
            app_name: "Telegram".to_owned(),
            package_name: "org.telegram.messenger".to_owned(),
            title: "Marco".to_owned(),
            body: String::new(),
            timestamp_ms: 1_735_000_123_000,
            reply_text: Some("Ok perfetto!".to_owned()),
        };
        rt.block_on(async {
            server
                .send_rezume_v2(host_rez.clone(), None)
                .await
                .expect("host send_rezume_v2");
            server
                .send_notification_v2(host_notif.clone(), None)
                .await
                .expect("host send_notification_v2");
        });
        std::thread::sleep(Duration::from_millis(80));

        let rez_seen: Arc<Mutex<Vec<FfiAetherRezumeHandoff>>> = Arc::new(Mutex::new(Vec::new()));
        struct CaptureRez(Arc<Mutex<Vec<FfiAetherRezumeHandoff>>>);
        impl RezumeV2Callback for CaptureRez {
            fn on_rezume_v2(&self, handoff: FfiAetherRezumeHandoff) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(handoff);
                }
            }
        }
        let notif_seen: Arc<Mutex<Vec<FfiAetherNotificationBridge>>> =
            Arc::new(Mutex::new(Vec::new()));
        struct CaptureNotif(Arc<Mutex<Vec<FfiAetherNotificationBridge>>>);
        impl NotificationV2Callback for CaptureNotif {
            fn on_notification_v2(&self, notification: FfiAetherNotificationBridge) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(notification);
                }
            }
        }

        client.set_rezume_v2_callback(Some(Box::new(CaptureRez(Arc::clone(&rez_seen)))));
        client.set_notification_v2_callback(Some(Box::new(CaptureNotif(Arc::clone(&notif_seen)))));

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let have_all = rez_seen.lock().map(|g| !g.is_empty()).unwrap_or(false)
                && notif_seen.lock().map(|g| !g.is_empty()).unwrap_or(false);
            if have_all {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            rez_seen.lock().expect("rez lock").as_slice(),
            &[FfiAetherRezumeHandoff::from(host_rez)]
        );
        assert_eq!(
            notif_seen.lock().expect("notif lock").as_slice(),
            &[FfiAetherNotificationBridge::from(host_notif)]
        );

        // Outbound Android -> Host RezumeV2 & NotificationV2.
        let phone_rez = FfiAetherRezumeHandoff {
            handoff_id: "phone-rez-7".to_owned(),
            kind: FfiAetherRezumeKind::Url,
            title: "Shared Link".to_owned(),
            payload: "https://velox.app/handoff".to_owned(),
            position_secs: None,
            source_device: "Pixel 9".to_owned(),
        };
        let phone_notif = FfiAetherNotificationBridge {
            notification_id: "n_cafebabe".to_owned(),
            action: FfiAetherNotificationAction::Posted,
            app_name: "WhatsApp".to_owned(),
            package_name: "com.whatsapp".to_owned(),
            title: "Giulia".to_owned(),
            body: "Ci vediamo alle 18".to_owned(),
            timestamp_ms: 1_735_000_200_000,
            reply_text: None,
        };
        client
            .send_rezume_v2(phone_rez.clone())
            .expect("send_rezume_v2");
        client
            .send_notification_v2(phone_notif.clone())
            .expect("send_notification_v2");

        let (saw_rez, saw_notif) = rt.block_on(async {
            let mut got_rez = false;
            let mut got_notif = false;
            let h_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < h_deadline && !(got_rez && got_notif) {
                let rem = h_deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::RezumeV2 { handoff, .. })) => {
                        if FfiAetherRezumeHandoff::from(handoff) == phone_rez {
                            got_rez = true;
                        }
                    }
                    Ok(Some(HostEvent::NotificationV2 { notification, .. })) => {
                        if FfiAetherNotificationBridge::from(notification) == phone_notif {
                            got_notif = true;
                        }
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            (got_rez, got_notif)
        });
        assert!(saw_rez, "host must receive RezumeV2 from client");
        assert!(saw_notif, "host must receive NotificationV2 from client");

        client.disconnect();
        assert!(client
            .rezume_v2_slot
            .lock()
            .expect("rez slot")
            .callback
            .is_none());
        assert!(client
            .notification_v2_slot
            .lock()
            .expect("notif slot")
            .callback
            .is_none());
        assert!(client.send_rezume_v2(phone_rez).is_err());
        assert!(client.send_notification_v2(phone_notif).is_err());

        rt.block_on(async {
            server.shutdown().await;
        });
    }

    #[test]
    fn client_drop_v2_roundtrip_and_unseen_replay() {
        for (ffi_k, core_k) in [
            (FfiAetherDropKind::Text, AetherDropKind::Text),
            (FfiAetherDropKind::Link, AetherDropKind::Link),
            (FfiAetherDropKind::FileNotice, AetherDropKind::FileNotice),
            (FfiAetherDropKind::ImageNotice, AetherDropKind::ImageNotice),
        ] {
            assert_eq!(AetherDropKind::from(ffi_k), core_k);
            assert_eq!(FfiAetherDropKind::from(core_k), ffi_k);
        }

        let rt = shared_runtime().expect("shared runtime");
        let (server, mut host_events, addr, cert, pin) = rt.block_on(async {
            let identity =
                HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
            let fp = identity.cert_sha256.clone();
            let (server, host_events) = QuicHostServer::bind(
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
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
                    require_pairing_code: true,
                },
            )
            .expect("bind host");
            let addr = server.local_addr();
            let pin = server.pairing_code().to_owned();
            (server, host_events, addr, fp, pin)
        });

        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _: Vec<u8>, _: u32, _: u8) {}
            fn on_clipboard(&self, _: String) {}
            fn on_clipboard_image(&self, _: u32, _: u32, _: Vec<u8>) {}
            fn on_file_received(&self, _: String, _: String, _: u32) {}
            fn on_stats(&self, _: FfiSessionStats) {}
            fn on_disconnected(&self, _: String) {}
        }

        let client = VeloxClientHandle::connect(
            addr.ip().to_string(),
            addr.port(),
            Some(cert),
            Some(pin),
            "android-drop-test".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("connect");

        let connected = rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::ClientConnected(_))) => return true,
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(connected, "host must observe ClientConnected");

        // Invalid DropV2 payloads MUST be rejected locally before wire send.
        assert!(client
            .send_drop_v2(FfiAetherDropMessage {
                schema_version: 0,
                message_id: "drop-bad-ver".to_owned(),
                sender_device: "Pixel".to_owned(),
                target_device: None,
                kind: FfiAetherDropKind::Text,
                text: "ciao".to_owned(),
                file_name: None,
                file_size: None,
                sha256_hex: None,
                timestamp_unix: 1_735_000_000,
            })
            .is_err());
        assert!(client
            .send_drop_v2(FfiAetherDropMessage {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                message_id: "drop-bad-url".to_owned(),
                sender_device: "Pixel".to_owned(),
                target_device: None,
                kind: FfiAetherDropKind::Link,
                text: "javascript:alert(1)".to_owned(),
                file_name: None,
                file_size: None,
                sha256_hex: None,
                timestamp_unix: 1_735_000_000,
            })
            .is_err());
        assert!(client
            .send_drop_v2(FfiAetherDropMessage {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                message_id: "drop-bad-file".to_owned(),
                sender_device: "Pixel".to_owned(),
                target_device: None,
                kind: FfiAetherDropKind::FileNotice,
                text: "file".to_owned(),
                file_name: Some("../secret.txt".to_owned()),
                file_size: Some(42),
                sha256_hex: None,
                timestamp_unix: 1_735_000_000,
            })
            .is_err());

        // Host sends DropV2 BEFORE client attaches callback -> unseen replay.
        let host_drop = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "pc-drop-1".to_owned(),
            sender_device: "Desktop-PC".to_owned(),
            target_device: None,
            kind: AetherDropKind::Link,
            text: "https://velox.app/drop".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 1_735_000_300,
        };
        rt.block_on(async {
            assert_eq!(
                server.send_drop_v2(host_drop.clone()).await.expect("host send_drop_v2"),
                1
            );
        });
        std::thread::sleep(Duration::from_millis(80));

        let drop_seen: Arc<Mutex<Vec<FfiAetherDropMessage>>> = Arc::new(Mutex::new(Vec::new()));
        struct CaptureDrop(Arc<Mutex<Vec<FfiAetherDropMessage>>>);
        impl DropV2Callback for CaptureDrop {
            fn on_drop_v2(&self, message: FfiAetherDropMessage) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(message);
                }
            }
        }
        client.set_drop_v2_callback(Some(Box::new(CaptureDrop(Arc::clone(&drop_seen)))));

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if drop_seen.lock().map(|g| !g.is_empty()).unwrap_or(false) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            drop_seen.lock().expect("drop lock").as_slice(),
            &[FfiAetherDropMessage::from(host_drop)]
        );

        // Outbound Android -> Host DropV2.
        let phone_drop = FfiAetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "phone-drop-2".to_owned(),
            sender_device: "Pixel 9".to_owned(),
            target_device: Some("Desktop-PC".to_owned()),
            kind: FfiAetherDropKind::Text,
            text: "Ciao dal telefono!".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 1_735_000_400,
        };
        client
            .send_drop_v2(phone_drop.clone())
            .expect("send_drop_v2");

        let saw_drop = rt.block_on(async {
            let h_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < h_deadline {
                let rem = h_deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::DropV2 { message, .. })) => {
                        if FfiAetherDropMessage::from(message) == phone_drop {
                            return true;
                        }
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(saw_drop, "host must receive DropV2 from client");

        client.disconnect();
        assert!(client
            .drop_v2_slot
            .lock()
            .expect("drop slot")
            .callback
            .is_none());
        assert!(client.send_drop_v2(phone_drop).is_err());

        rt.block_on(async {
            server.shutdown().await;
        });
    }

    #[test]
    fn client_phone_control_v2_roundtrip_and_unseen_replay() {
        let rt = shared_runtime().expect("shared runtime");
        let (server, mut host_events, addr, cert, pin) = rt.block_on(async {
            let identity =
                HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
            let fp = identity.cert_sha256.clone();
            let (server, host_events) = QuicHostServer::bind(
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
                identity,
                HostSessionConfig {
                    host_platform: PlatformKind::Windows,
                    capabilities: DeviceCapabilities {
                        supports_touch: false,
                        supports_mouse_keyboard: true,
                        supports_clipboard: true,
                    },
                    default_codec: CodecId::H264,
                    width: 1280,
                    height: 720,
                    fps: 60,
                    require_pairing_code: true,
                },
            )
            .expect("bind host");
            let addr = server.local_addr();
            let pin = server.pairing_code().to_owned();
            (server, host_events, addr, fp, pin)
        });

        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _: Vec<u8>, _: u32, _: u8) {}
            fn on_clipboard(&self, _: String) {}
            fn on_clipboard_image(&self, _: u32, _: u32, _: Vec<u8>) {}
            fn on_file_received(&self, _: String, _: String, _: u32) {}
            fn on_stats(&self, _: FfiSessionStats) {}
            fn on_disconnected(&self, _: String) {}
        }

        let client = VeloxClientHandle::connect(
            addr.ip().to_string(),
            addr.port(),
            Some(cert),
            Some(pin),
            "AndroidPhoneControlTest".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("connect");

        let connected = rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::ClientConnected { .. })) => return true,
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(connected, "host must observe ClientConnected");

        // Invalid PhoneControlV2 payloads MUST be rejected locally before wire send.
        assert!(client
            .send_phone_control_v2(FfiAetherPhoneControl {
                schema_version: 0,
                action_kind: FfiAetherPhoneActionKind::RequestState,
                enabled: false,
                ringer_mode: FfiAetherRingerMode::Normal,
                media_volume_pct: 50,
                call_state: FfiAetherCallState::Idle,
                caller_label: None,
                dnd_enabled: false,
                torch_on: false,
                battery_pct: None,
                charging: false,
                storage_used_gb: None,
                storage_total_gb: None,
                network_label: None,
                timestamp_unix: 1_735_000_000,
            })
            .is_err());
        assert!(client
            .send_phone_control_v2(FfiAetherPhoneControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                action_kind: FfiAetherPhoneActionKind::SetMediaVolume,
                enabled: false,
                ringer_mode: FfiAetherRingerMode::Normal,
                media_volume_pct: 101,
                call_state: FfiAetherCallState::Idle,
                caller_label: None,
                dnd_enabled: false,
                torch_on: false,
                battery_pct: None,
                charging: false,
                storage_used_gb: None,
                storage_total_gb: None,
                network_label: None,
                timestamp_unix: 1_735_000_001,
            })
            .is_err());

        // Host sends PhoneControlV2 BEFORE client attaches callback -> unseen replay.
        let host_cmd = AetherPhoneControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherPhoneAction::SetTorch { enabled: true },
            timestamp_unix: 1_735_000_500,
        };
        rt.block_on(async {
            assert_eq!(
                server
                    .send_phone_control_v2(host_cmd.clone())
                    .await
                    .expect("host send_phone_control_v2"),
                1
            );
        });
        std::thread::sleep(Duration::from_millis(80));

        let seen: Arc<Mutex<Vec<FfiAetherPhoneControl>>> = Arc::new(Mutex::new(Vec::new()));
        struct CapturePhoneControl(Arc<Mutex<Vec<FfiAetherPhoneControl>>>);
        impl PhoneControlV2Callback for CapturePhoneControl {
            fn on_phone_control_v2(&self, control: FfiAetherPhoneControl) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(control);
                }
            }
        }
        client.set_phone_control_v2_callback(Some(Box::new(CapturePhoneControl(Arc::clone(
            &seen,
        )))));

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if seen.lock().map(|g| !g.is_empty()).unwrap_or(false) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            seen.lock().expect("seen lock").as_slice(),
            &[FfiAetherPhoneControl::from(host_cmd)]
        );

        // Outbound Android -> Host StateReport roundtrip.
        let phone_report = FfiAetherPhoneControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action_kind: FfiAetherPhoneActionKind::StateReport,
            enabled: false,
            ringer_mode: FfiAetherRingerMode::Vibrate,
            media_volume_pct: 64,
            call_state: FfiAetherCallState::Idle,
            caller_label: None,
            dnd_enabled: true,
            torch_on: true,
            battery_pct: Some(82),
            charging: true,
            storage_used_gb: Some(74),
            storage_total_gb: Some(256),
            network_label: Some("Wi-Fi".to_owned()),
            timestamp_unix: 1_735_000_505,
        };
        client
            .send_phone_control_v2(phone_report.clone())
            .expect("send_phone_control_v2");

        let saw_report = rt.block_on(async {
            let h_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < h_deadline {
                let rem = h_deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::PhoneControlV2 { control, .. })) => {
                        if FfiAetherPhoneControl::from(control) == phone_report {
                            return true;
                        }
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(saw_report, "host must receive PhoneControlV2 StateReport");

        client.disconnect();
        assert!(client
            .phone_control_v2_slot
            .lock()
            .expect("phone_control slot")
            .callback
            .is_none());
        assert!(client.send_phone_control_v2(phone_report).is_err());

        rt.block_on(async {
            server.shutdown().await;
        });
    }

    #[test]
    fn client_phone_data_v2_roundtrip_and_unseen_replay() {
        // 1. Lossless bidirectional FFI <-> Core conversion across all 13 payload variants.
        let variants = vec![
            AetherPhoneDataPayload::RequestSmsThreads { limit: 20 },
            AetherPhoneDataPayload::SmsThreadsResponse {
                threads: vec![AetherSmsThread {
                    thread_id: "t-1".to_owned(),
                    address: "+393331112222".to_owned(),
                    contact_name: Some("Luca".to_owned()),
                    snippet: "Ciao!".to_owned(),
                    unread_count: 2,
                    timestamp_unix: 1_735_001_000,
                    messages: vec![AetherSmsMessage {
                        id: "m-1".to_owned(),
                        address: "+393331112222".to_owned(),
                        contact_name: Some("Luca".to_owned()),
                        body: "Ciao!".to_owned(),
                        incoming: true,
                        timestamp_unix: 1_735_001_000,
                    }],
                }],
                permission_missing: false,
            },
            AetherPhoneDataPayload::SendSms {
                address: "+393331112222".to_owned(),
                body: "Arrivo".to_owned(),
            },
            AetherPhoneDataPayload::SendSmsResult {
                ok: true,
                detail: "sent".to_owned(),
            },
            AetherPhoneDataPayload::RequestPhotoList {
                album: Some("Camera".to_owned()),
                offset: 12,
                limit: 24,
            },
            AetherPhoneDataPayload::PhotoListResponse {
                items: vec![AetherPhotoItem {
                    photo_id: "42".to_owned(),
                    file_name: "IMG_0042.jpg".to_owned(),
                    album: "Camera".to_owned(),
                    width: 4000,
                    height: 3000,
                    size_bytes: 1_234_567,
                    timestamp_unix: 1_735_001_100,
                    thumb_jpeg: vec![0xFF, 0xD8, 0xFF, 0xD9],
                }],
                total_count: 150,
                permission_missing: false,
            },
            AetherPhoneDataPayload::RequestPhotoFull {
                photo_id: "42".to_owned(),
            },
            AetherPhoneDataPayload::PhotoFullChunk {
                photo_id: "42".to_owned(),
                file_name: "IMG_0042.jpg".to_owned(),
                total_size: 4,
                offset: 0,
                data: vec![0xFF, 0xD8, 0xFF, 0xD9],
                eof: true,
                sha256_hex: Some(
                    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
                ),
            },
            AetherPhoneDataPayload::RequestContacts {
                query: "Luc".to_owned(),
                limit: 25,
            },
            AetherPhoneDataPayload::ContactsResponse {
                contacts: vec![AetherContactEntry {
                    contact_id: "c-7".to_owned(),
                    display_name: "Luca Rossi".to_owned(),
                    phone_number: "+39 333 111 2222".to_owned(),
                }],
                permission_missing: false,
            },
            AetherPhoneDataPayload::DialPhone {
                phone_number: "+39 333 111 2222".to_owned(),
            },
            AetherPhoneDataPayload::TakeRemotePhoto {
                mode: AetherRemoteCaptureMode::DocumentScan,
            },
            AetherPhoneDataPayload::RemotePhotoStatus {
                ok: true,
                detail: "captured".to_owned(),
            },
        ];
        for (idx, payload) in variants.into_iter().enumerate() {
            let core_msg = AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: format!("req-{idx}"),
                payload,
                timestamp_unix: 1_735_001_000 + idx as u64,
            };
            core_msg.validate().expect("sample core PhoneDataV2 valid");
            let ffi = FfiAetherPhoneData::from(core_msg.clone());
            let back = AetherPhoneData::from(ffi);
            assert_eq!(back, core_msg, "lossless conversion for variant {idx}");
        }

        // 2. Live QUIC loopback: local validation + unseen replay + outbound roundtrip + disconnect cleanup.
        let rt = shared_runtime().expect("shared runtime");
        let (server, mut host_events, addr, cert, pin) = rt.block_on(async {
            let identity =
                HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
            let fp = identity.cert_sha256.clone();
            let (server, host_events) = QuicHostServer::bind(
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
                identity,
                HostSessionConfig {
                    host_platform: PlatformKind::Windows,
                    capabilities: DeviceCapabilities {
                        supports_touch: false,
                        supports_mouse_keyboard: true,
                        supports_clipboard: true,
                    },
                    default_codec: CodecId::H264,
                    width: 1280,
                    height: 720,
                    fps: 60,
                    require_pairing_code: true,
                },
            )
            .expect("bind host");
            let addr = server.local_addr();
            let pin = server.pairing_code().to_owned();
            (server, host_events, addr, fp, pin)
        });

        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _: Vec<u8>, _: u32, _: u8) {}
            fn on_clipboard(&self, _: String) {}
            fn on_clipboard_image(&self, _: u32, _: u32, _: Vec<u8>) {}
            fn on_file_received(&self, _: String, _: String, _: u32) {}
            fn on_stats(&self, _: FfiSessionStats) {}
            fn on_disconnected(&self, _: String) {}
        }

        let client = VeloxClientHandle::connect(
            addr.ip().to_string(),
            addr.port(),
            Some(cert),
            Some(pin),
            "AndroidPhoneDataTest".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("connect");

        let connected = rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::ClientConnected { .. })) => return true,
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(connected, "host must observe ClientConnected");

        // Invalid PhoneDataV2 payloads MUST be rejected locally before wire send.
        let mut bad_schema = FfiAetherPhoneData::from(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-bad-schema".to_owned(),
            payload: AetherPhoneDataPayload::RequestSmsThreads { limit: 10 },
            timestamp_unix: 1_735_002_000,
        });
        bad_schema.schema_version = 0;
        assert!(client.send_phone_data_v2(bad_schema).is_err());

        let mut bad_req_id = FfiAetherPhoneData::from(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-ok".to_owned(),
            payload: AetherPhoneDataPayload::RequestSmsThreads { limit: 10 },
            timestamp_unix: 1_735_002_001,
        });
        bad_req_id.request_id.clear();
        assert!(client.send_phone_data_v2(bad_req_id).is_err());

        // Host sends PhoneDataV2 BEFORE client attaches callback -> unseen replay.
        let host_req = AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-sms-1".to_owned(),
            payload: AetherPhoneDataPayload::RequestSmsThreads { limit: 12 },
            timestamp_unix: 1_735_002_010,
        };
        rt.block_on(async {
            assert_eq!(
                server
                    .send_phone_data_v2(host_req.clone())
                    .await
                    .expect("host send_phone_data_v2"),
                1
            );
        });
        std::thread::sleep(Duration::from_millis(80));

        let seen: Arc<Mutex<Vec<FfiAetherPhoneData>>> = Arc::new(Mutex::new(Vec::new()));
        struct CapturePhoneData(Arc<Mutex<Vec<FfiAetherPhoneData>>>);
        impl PhoneDataV2Callback for CapturePhoneData {
            fn on_phone_data_v2(&self, data: FfiAetherPhoneData) {
                if let Ok(mut g) = self.0.lock() {
                    g.push(data);
                }
            }
        }
        client.set_phone_data_v2_callback(Some(Box::new(CapturePhoneData(Arc::clone(&seen)))));

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if seen.lock().map(|g| !g.is_empty()).unwrap_or(false) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            seen.lock().expect("seen lock").as_slice(),
            &[FfiAetherPhoneData::from(host_req)]
        );

        // Outbound Android -> Host PhotoListResponse roundtrip.
        let phone_resp = FfiAetherPhoneData::from(AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-photo-1".to_owned(),
            payload: AetherPhoneDataPayload::PhotoListResponse {
                items: vec![AetherPhotoItem {
                    photo_id: "1001".to_owned(),
                    file_name: "DCIM_1001.jpg".to_owned(),
                    album: "Camera".to_owned(),
                    width: 1920,
                    height: 1080,
                    size_bytes: 512_000,
                    timestamp_unix: 1_735_002_020,
                    thumb_jpeg: vec![0xFF, 0xD8, 0xFF, 0xE0, 0xFF, 0xD9],
                }],
                total_count: 1,
                permission_missing: false,
            },
            timestamp_unix: 1_735_002_021,
        });
        client
            .send_phone_data_v2(phone_resp.clone())
            .expect("send_phone_data_v2");

        let saw_resp = rt.block_on(async {
            let h_deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < h_deadline {
                let rem = h_deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::PhoneDataV2 { data, .. })) => {
                        if FfiAetherPhoneData::from(data) == phone_resp {
                            return true;
                        }
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(saw_resp, "host must receive PhoneDataV2 PhotoListResponse");

        client.disconnect();
        assert!(client
            .phone_data_v2_slot
            .lock()
            .expect("phone_data slot")
            .callback
            .is_none());
        assert!(client.send_phone_data_v2(phone_resp).is_err());

        rt.block_on(async {
            server.shutdown().await;
        });
    }

    #[test]
    fn client_host_wol_info_callback_replay_and_wol_on_interfaces_ffi() {
        // 1. Validate send_wake_on_lan_on_interfaces_ffi error & success paths.
        assert!(send_wake_on_lan_on_interfaces_ffi(
            "FF:FF:FF:FF:FF:FF".to_owned(),
            Some("192.168.1.50".to_owned()),
            vec![],
        )
        .is_err());
        assert!(send_wake_on_lan_on_interfaces_ffi(
            "not-a-mac".to_owned(),
            None,
            vec![FfiWolLanInterface {
                local_ip: "192.168.1.20".to_owned(),
                subnet_broadcast: "192.168.1.255".to_owned(),
            }],
        )
        .is_err());

        // Malformed interface strings must be ignored safely and fall back to default WoL send.
        let sent = send_wake_on_lan_on_interfaces_ffi(
            "D8-BB-C1-12-34-56".to_owned(),
            Some("192.168.1.50:47984".to_owned()),
            vec![FfiWolLanInterface {
                local_ip: "bad-ip".to_owned(),
                subnet_broadcast: "bad-bcast".to_owned(),
            }],
        )
        .expect("send_wake_on_lan_on_interfaces_ffi fallback");
        assert!(sent >= 1, "expected at least one WoL Magic Packet sent");

        // 2. Validate mac_address propagation on QR and Extended Pairing URI FFI parsers.
        let cert = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
        let vid = derive_velox_id(cert.to_owned());
        let qr_uri = format!(
            "velox://qr?id={vid}&name=StudioPC&cert={cert}&host=192.168.1.44&port=47984&mac=d8-bb-c1-12-34-56"
        );
        let qr = parse_velox_qr_uri_ffi(qr_uri).expect("parse qr with mac");
        assert_eq!(qr.mac_address.as_deref(), Some("D8:BB:C1:12:34:56"));

        let ext_uri = format!(
            "velox://pair?host=192.168.1.44&port=47984&fp={cert}&code=ABCD-1234&lan=192.168.1.44&mac=d8:bb:c1:12:34:56"
        );
        let ext = parse_extended_pairing_uri_ffi(ext_uri).expect("parse ext pair with mac");
        assert_eq!(ext.mac_address.as_deref(), Some("D8:BB:C1:12:34:56"));

        // 3. Validate HostWolInfo unseen-replay, live delivery, and disconnect cleanup.
        let rt = shared_runtime().expect("runtime");
        let identity = HostIdentity::generate(&["localhost", "127.0.0.1"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_events) = rt.block_on(async {
            QuicHostServer::bind(
                "127.0.0.1:0".parse().expect("addr"),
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
                    require_pairing_code: true,
                },
            )
            .expect("bind host")
        });
        let port = server.local_addr().port();
        let pin = server.pairing_code().to_owned();

        struct NoopClientCb;
        impl ClientSessionCallback for NoopClientCb {
            fn on_video_frame(&self, _frame: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _pcm_le_bytes: Vec<u8>, _sample_rate: u32, _channels: u8) {}
            fn on_clipboard(&self, _text: String) {}
            fn on_clipboard_image(&self, _width: u32, _height: u32, _png_bytes: Vec<u8>) {}
            fn on_file_received(&self, _root_name: String, _saved_path: String, _files_count: u32) {}
            fn on_stats(&self, _stats: FfiSessionStats) {}
            fn on_disconnected(&self, _reason: String) {}
        }

        let client = VeloxClientHandle::connect(
            "127.0.0.1".to_owned(),
            port,
            Some(fp),
            Some(pin),
            "Pixel-WoL-Test".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Auto,
            Box::new(NoopClientCb),
        )
        .expect("connect client");

        let client_id = rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(rem, host_events.recv()).await {
                    Ok(Some(HostEvent::ClientConnected(_))) => {
                        let clients = server.connected_clients_info().await;
                        if let Some(c) = clients.iter().find(|c| c.client_name == "Pixel-WoL-Test") {
                            return c.client_id;
                        }
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            panic!("host did not emit ClientConnected");
        });

        // Push HostWolInfo BEFORE Android registers HostWolInfoCallback to verify unseen replay.
        let pushed = rt
            .block_on(server.send_host_wol_info_to(
                client_id,
                "D8:BB:C1:12:34:56".to_owned(),
                Some("192.168.1.44".to_owned()),
            ))
            .expect("send_host_wol_info_to");
        assert_eq!(pushed, 1);

        let slot_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < slot_deadline {
            let ready = client
                .host_wol_info_slot
                .lock()
                .expect("host_wol_info slot")
                .latest
                .is_some();
            if ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        type CapturedWolEvents = Arc<Mutex<Vec<(String, Option<String>)>>>;
        struct CaptureWolInfo(CapturedWolEvents);
        impl HostWolInfoCallback for CaptureWolInfo {
            fn on_host_wol_info(&self, mac_address: String, lan_ip: Option<String>) {
                if let Ok(mut guard) = self.0.lock() {
                    guard.push((mac_address, lan_ip));
                }
            }
        }

        let seen: CapturedWolEvents = Arc::new(Mutex::new(Vec::new()));
        client.set_host_wol_info_callback(Some(Box::new(CaptureWolInfo(Arc::clone(&seen)))));

        let replay_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < replay_deadline {
            if !seen.lock().expect("seen").is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            seen.lock().expect("seen").as_slice(),
            &[("D8:BB:C1:12:34:56".to_owned(), Some("192.168.1.44".to_owned()))]
        );

        // Live push after callback is already attached.
        let pushed2 = rt
            .block_on(server.send_host_wol_info_to(
                client_id,
                "02:1A:2B:3C:4D:5E".to_owned(),
                None,
            ))
            .expect("send_host_wol_info_to 2");
        assert_eq!(pushed2, 1);

        let live_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < live_deadline {
            if seen.lock().expect("seen").len() >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            seen.lock().expect("seen").last(),
            Some(&("02:1A:2B:3C:4D:5E".to_owned(), None))
        );

        // Disconnect clears slot cleanly.
        client.disconnect();
        assert!(client
            .host_wol_info_slot
            .lock()
            .expect("host_wol_info slot")
            .callback
            .is_none());
        assert!(client
            .host_wol_info_slot
            .lock()
            .expect("host_wol_info slot")
            .latest
            .is_none());

        rt.block_on(async {
            server.shutdown().await;
        });
    }

    #[test]
    fn ffi_companion_v3_and_velox_drive_conversions_unseen_fifo_and_live_roundtrip() {
        use velox_core::protocol::AETHER_COMPANION_V3_SCHEMA_VERSION;
        let mut valid_png = b"\x89PNG\r\n\x1a\n".to_vec();
        valid_png.extend_from_slice(&[0x22; 16]);
        let valid_jpeg = vec![0xFF, 0xD8, 0xFF, 0xD9];
        let valid_sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        // 1. Lossless roundtrip across all 15 FfiAetherCompanionKind variants.
        let payloads = vec![
            AetherCompanionPayload::RequestAppIcon {
                package_name: "com.whatsapp".to_owned(),
            },
            AetherCompanionPayload::AppIconReport {
                package_name: "com.whatsapp".to_owned(),
                png_bytes: valid_png.clone(),
            },
            AetherCompanionPayload::CallControl {
                action: AetherCallControlAction::SilenceRinger,
            },
            AetherCompanionPayload::PcNotification {
                id: "pc-n1".to_owned(),
                app_name: "Velox".to_owned(),
                title: "Sync".to_owned(),
                body: "Pronto".to_owned(),
                timestamp_unix: 1_760_000_001,
            },
            AetherCompanionPayload::GamepadModeRequest {
                enabled: true,
                controller_idx: 1,
            },
            AetherCompanionPayload::PhoneAppsRequest,
            AetherCompanionPayload::PhoneAppsReport {
                apps: vec![AetherPhoneAppEntry {
                    package_name: "org.mozilla.firefox".to_owned(),
                    label: "Firefox".to_owned(),
                }],
            },
            AetherCompanionPayload::LaunchPhoneApp {
                package_name: "org.mozilla.firefox".to_owned(),
                mirror_window: false,
            },
            AetherCompanionPayload::WebcamControl {
                enabled: true,
                front_camera: true,
                max_dim: 720,
                fps: 24,
            },
            AetherCompanionPayload::WebcamJpegFrame {
                seq: 9,
                width: 640,
                height: 360,
                jpeg_bytes: valid_jpeg.clone(),
            },
            AetherCompanionPayload::BiometricUnlockRequest {
                challenge_nonce: [0x3C; 16],
                reason: "Sblocca sessione".to_owned(),
            },
            AetherCompanionPayload::BiometricUnlockResponse {
                challenge_nonce: [0x3C; 16],
                approved: true,
            },
            AetherCompanionPayload::DriveManifestRequest,
            AetherCompanionPayload::DriveManifestReport {
                entries: vec![AetherDriveEntry {
                    rel_path: "projects/todo.md".to_owned(),
                    size_bytes: 128,
                    mtime_unix: 1_760_000_555,
                    sha256_hex: valid_sha.to_owned(),
                }],
            },
            AetherCompanionPayload::DrivePullFile {
                rel_path: "projects/todo.md".to_owned(),
            },
        ];

        for (idx, payload) in payloads.into_iter().enumerate() {
            let core_pkt = AetherCompanionPacket {
                schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
                payload,
            };
            core_pkt.validate().expect("valid core CompanionV3");
            let ffi_pkt = FfiAetherCompanionPacket::from(core_pkt.clone());
            let back = AetherCompanionPacket::try_from(ffi_pkt).expect("try_from ffi");
            assert_eq!(back, core_pkt, "lossless conversion for variant #{idx}");
        }

        // Wrong-length biometric challenge_nonce must fail closed in TryFrom.
        let mut bad_nonce_ffi = FfiAetherCompanionPacket::from(AetherCompanionPacket {
            schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
            payload: AetherCompanionPayload::BiometricUnlockResponse {
                challenge_nonce: [1u8; 16],
                approved: true,
            },
        });
        bad_nonce_ffi.challenge_nonce = vec![1, 2, 3];
        assert!(AetherCompanionPacket::try_from(bad_nonce_ffi).is_err());

        // 2. VeloxDrive FFI helpers (`validate_drive_rel_path_ffi`, `scan_drive_directory_ffi`, `compute_drive_sync_plan_ffi`).
        assert_eq!(
            validate_drive_rel_path_ffi(r"notes\daily.md".to_owned()).expect("valid drive rel"),
            "notes/daily.md"
        );
        assert!(validate_drive_rel_path_ffi("../escape.txt".to_owned()).is_err());

        let drive_dir = std::env::temp_dir().join(format!(
            "velox_ffi_drive_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&drive_dir);
        let empty_entries =
            scan_drive_directory_ffi(drive_dir.to_string_lossy().into_owned()).expect("scan empty");
        assert!(empty_entries.is_empty());
        std::fs::write(drive_dir.join("hello.txt"), b"velox-drive-ffi").expect("write hello.txt");
        let local_entries = scan_drive_directory_ffi(drive_dir.to_string_lossy().into_owned())
            .expect("scan populated");
        assert_eq!(local_entries.len(), 1);
        assert_eq!(local_entries[0].rel_path, "hello.txt");

        let remote_entries = vec![FfiAetherDriveEntry {
            rel_path: "from_phone.jpg".to_owned(),
            size_bytes: 512,
            mtime_unix: 1_760_000_999,
            sha256_hex: valid_sha.to_owned(),
        }];
        let plan = compute_drive_sync_plan_ffi(local_entries, remote_entries);
        assert_eq!(plan.files_to_pull, vec!["from_phone.jpg".to_owned()]);
        assert_eq!(plan.files_to_push, vec!["hello.txt".to_owned()]);
        let _ = std::fs::remove_dir_all(&drive_dir);

        // 3. Live QUIC FIFO unseen replay + bidirectional send_companion_v3 + disconnect cleanup.
        let rt = shared_runtime().expect("shared runtime");
        let (server, mut host_events, addr, cert, pin) = rt.block_on(async {
            let identity =
                HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
            let fp = identity.cert_sha256.clone();
            let (server, host_events) = QuicHostServer::bind(
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
                identity,
                HostSessionConfig {
                    host_platform: PlatformKind::Windows,
                    capabilities: DeviceCapabilities {
                        supports_touch: false,
                        supports_mouse_keyboard: true,
                        supports_clipboard: true,
                    },
                    default_codec: CodecId::H264,
                    width: 1280,
                    height: 720,
                    fps: 60,
                    require_pairing_code: true,
                },
            )
            .expect("bind host");
            let addr = server.local_addr();
            let pin = server.pairing_code().to_owned();
            (server, host_events, addr, fp, pin)
        });

        struct NoopCb;
        impl ClientSessionCallback for NoopCb {
            fn on_video_frame(&self, _: FfiVideoFrame) {}
            fn on_audio_pcm(&self, _: Vec<u8>, _: u32, _: u8) {}
            fn on_clipboard(&self, _: String) {}
            fn on_clipboard_image(&self, _: u32, _: u32, _: Vec<u8>) {}
            fn on_file_received(&self, _: String, _: String, _: u32) {}
            fn on_stats(&self, _: FfiSessionStats) {}
            fn on_disconnected(&self, _: String) {}
        }

        let client = VeloxClientHandle::connect(
            addr.ip().to_string(),
            addr.port(),
            Some(cert),
            Some(pin),
            "AndroidCompanionV3Test".to_owned(),
            FfiCodec::H264,
            FfiQualityProfile::Balanced,
            Box::new(NoopCb),
        )
        .expect("connect");

        let client_id = rt
            .block_on(async {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    match tokio::time::timeout(rem, host_events.recv()).await {
                        Ok(Some(HostEvent::ClientConnected(_))) => {
                            let clients = server.connected_clients_info().await;
                            if let Some(c) = clients
                                .iter()
                                .find(|c| c.client_name == "AndroidCompanionV3Test")
                            {
                                return Some(c.client_id);
                            }
                        }
                        Ok(Some(_)) => {}
                        _ => break,
                    }
                }
                None
            })
            .expect("host ClientConnected");

        // Push 2 CompanionV3 requests BEFORE callback registration -> both replay in FIFO order!
        let req1 = AetherCompanionPacket {
            schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
            payload: AetherCompanionPayload::PhoneAppsRequest,
        };
        let req2 = AetherCompanionPacket {
            schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
            payload: AetherCompanionPayload::DriveManifestRequest,
        };
        rt.block_on(async {
            assert_eq!(
                server
                    .send_companion_v3(req1.clone(), Some(client_id))
                    .await
                    .expect("send req1"),
                1
            );
            assert_eq!(
                server
                    .send_companion_v3(req2.clone(), Some(client_id))
                    .await
                    .expect("send req2"),
                1
            );
        });

        let queue_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < queue_deadline {
            if client
                .companion_v3_slot
                .lock()
                .expect("slot")
                .unseen_queue
                .len()
                >= 2
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        let seen: Arc<Mutex<Vec<FfiAetherCompanionKind>>> = Arc::new(Mutex::new(Vec::new()));
        struct CaptureCompanion(Arc<Mutex<Vec<FfiAetherCompanionKind>>>);
        impl CompanionV3Callback for CaptureCompanion {
            fn on_companion_v3(&self, packet: FfiAetherCompanionPacket) {
                self.0.lock().expect("seen lock").push(packet.kind);
            }
        }
        client.set_companion_v3_callback(Some(Box::new(CaptureCompanion(Arc::clone(&seen)))));

        let replay_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < replay_deadline {
            if seen.lock().expect("seen").len() >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            seen.lock().expect("seen").as_slice(),
            &[
                FfiAetherCompanionKind::PhoneAppsRequest,
                FfiAetherCompanionKind::DriveManifestRequest
            ]
        );

        // Client -> Host send_companion_v3 roundtrip + local validation failure on invalid payload.
        let mut bad_ffi = FfiAetherCompanionPacket::from(req1);
        bad_ffi.schema_version = 99;
        assert!(client.send_companion_v3(bad_ffi).is_err());

        let webcam_pkt = FfiAetherCompanionPacket::from(AetherCompanionPacket {
            schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
            payload: AetherCompanionPayload::WebcamJpegFrame {
                seq: 1,
                width: 640,
                height: 480,
                jpeg_bytes: valid_jpeg,
            },
        });
        client
            .send_companion_v3(webcam_pkt)
            .expect("client send_companion_v3");

        let saw_host_webcam = rt.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                match tokio::time::timeout(Duration::from_millis(200), host_events.recv()).await {
                    Ok(Some(HostEvent::CompanionV3 { packet, .. })) => {
                        if matches!(
                            packet.payload,
                            AetherCompanionPayload::WebcamJpegFrame { seq: 1, .. }
                        ) {
                            return true;
                        }
                    }
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
            false
        });
        assert!(saw_host_webcam, "host must receive WebcamJpegFrame");

        client.disconnect();
        assert!(client
            .companion_v3_slot
            .lock()
            .expect("slot")
            .callback
            .is_none());
        assert!(client
            .companion_v3_slot
            .lock()
            .expect("slot")
            .unseen_queue
            .is_empty());

        rt.block_on(async {
            server.shutdown().await;
        });
    }
}
