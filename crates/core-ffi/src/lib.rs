use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, TrySendError};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use thiserror::Error;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use velox_core::abr::QualityProfile;
use velox_core::audio::{clipboard_hash, OpusAudioDecoder, AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};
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
    Stats(FfiSessionStats),
    Disconnected(String),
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
    ClientDisconnected(String),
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
    fn on_client_disconnected(&self, reason: String);
}

#[derive(uniffi::Object)]
pub struct VeloxClientHandle {
    session: Arc<QuicClientSession>,
    welcome: FfiWelcomeInfo,
    displays: Arc<RwLock<(Vec<FfiDisplayInfo>, u8)>>,
    host_telemetry: Arc<RwLock<FfiHostTelemetry>>,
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
    let displays_rx = Arc::clone(&displays);
    let telemetry_rx = Arc::clone(&host_telemetry);
    let cb: Arc<dyn ClientSessionCallback> = Arc::from(callback);
    let (cb_tx, cb_rx) = sync_channel::<ClientCallbackMsg>(CALLBACK_CHANNEL_CAP);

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

    rt.spawn(async move {
        while let Some(ev) = events.recv().await {
            match ev {
                ClientEvent::VideoFrame(frame) => {
                    let _ = cb_tx.try_send(ClientCallbackMsg::VideoFrame(FfiVideoFrame {
                        frame_id: frame.frame_id,
                        timestamp_us: frame.timestamp_us,
                        codec: frame.codec.into(),
                        is_keyframe: frame.is_keyframe,
                        data: frame.payload,
                    }));
                }
                ClientEvent::AudioFrame(frame) => {
                    let _ = cb_tx.try_send(ClientCallbackMsg::AudioOpus(frame.payload));
                }
                ClientEvent::ClipboardReceived(ClipboardPayload::Text { content, .. }) => {
                    let _ = cb_tx.try_send(ClientCallbackMsg::Clipboard(content));
                }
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
                    let msg = ClientCallbackMsg::Disconnected(reason);
                    if let Err(TrySendError::Full(unsent)) = cb_tx.try_send(msg) {
                        let tx = cb_tx.clone();
                        tokio::task::spawn_blocking(move || {
                            let _ = tx.send(unsent);
                        });
                    }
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
                    HostEvent::ClipboardReceived(ClipboardPayload::Text { content, .. }) => {
                        let _ = cb_tx.try_send(PhoneHostCallbackMsg::Clipboard(content));
                    }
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
}
