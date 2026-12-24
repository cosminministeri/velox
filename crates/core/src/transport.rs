use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, RwLock, Semaphore};

use crate::abr::{AbrController, QualityProfile};
use crate::packetizer::{packetize_frame_with_mtu, AssembledFrame, FrameReassembler};
use crate::protocol::{
    decode_message, encode_message, ClipboardPayload, CodecId, ControlMessage, DeviceCapabilities,
    InputEvent, MediaKind, PairingPayload, PlatformKind, ProtocolError, MAX_CONTROL_MESSAGE_BYTES,
};
use crate::security::{
    build_client_config, build_server_config, constant_time_eq, encode_pairing_uri,
    generate_pairing_code, HostIdentity, SecurityError,
};
use crate::stats::SessionStats;
use crate::{MAX_DATAGRAM_PAYLOAD, PROTOCOL_VERSION, VIDEO_HEADER_LEN};

const STREAM_TAG_CONTROL: u8 = 0x01;
const STREAM_TAG_INPUT: u8 = 0x02;
const STREAM_TAG_CLIPBOARD: u8 = 0x03;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const KEYFRAME_REQ_COOLDOWN: Duration = Duration::from_millis(400);
const STATS_INTERVAL: Duration = Duration::from_secs(1);
const MAX_CONCURRENT_HANDSHAKES: usize = 8;
const MAX_PENDING_PINGS: usize = 32;
const PAIRING_MAX_FAILURES: u32 = 5;
const PAIRING_LOCKOUT_DURATION: Duration = Duration::from_secs(30);
const MAX_PAIRING_LIMITER_IPS: usize = 4096;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("security error: {0}")]
    Security(#[from] SecurityError),
    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("QUIC connection failed: {0}")]
    Connection(String),
    #[error("QUIC stream error: {0}")]
    Stream(String),
    #[error("QUIC stream read error: {0}")]
    StreamRead(#[from] quinn::ReadExactError),
    #[error("QUIC stream write error: {0}")]
    StreamWrite(#[from] quinn::WriteError),
    #[error("handshake failed: {0}")]
    Handshake(String),
    #[error("invalid pairing code")]
    PairingRejected,
    #[error("not connected")]
    NotConnected,
    #[error("channel closed")]
    ChannelClosed,
}

async fn write_framed<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    payload: &[u8],
) -> Result<(), TransportError> {
    if payload.len() > MAX_CONTROL_MESSAGE_BYTES {
        return Err(TransportError::Protocol(ProtocolError::MessageTooLarge {
            actual: payload.len(),
            max: MAX_CONTROL_MESSAGE_BYTES,
        }));
    }
    let len = u32::try_from(payload.len()).map_err(|_| {
        TransportError::Protocol(ProtocolError::MessageTooLarge {
            actual: payload.len(),
            max: MAX_CONTROL_MESSAGE_BYTES,
        })
    })?;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(payload).await?;
    Ok(())
}

async fn read_framed<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<Vec<u8>, TransportError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_CONTROL_MESSAGE_BYTES {
        return Err(TransportError::Protocol(ProtocolError::MessageTooLarge {
            actual: len,
            max: MAX_CONTROL_MESSAGE_BYTES,
        }));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(buf)
}

fn now_epoch_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros().min(u128::from(u64::MAX)) as u64)
}

async fn wait_for_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    if *shutdown_rx.borrow() {
        return;
    }
    loop {
        match shutdown_rx.changed().await {
            Ok(()) => {
                if *shutdown_rx.borrow() {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PairingFailureState {
    consecutive_failures: u32,
    locked_until: Option<Instant>,
    last_attempt: Instant,
}

#[derive(Debug, Default)]
struct PairingRateLimiter {
    entries: HashMap<IpAddr, PairingFailureState>,
}

impl PairingRateLimiter {
    fn prune(&mut self, now: Instant) {
        let stale_window = PAIRING_LOCKOUT_DURATION * 4;
        self.entries.retain(|_, state| {
            if let Some(until) = state.locked_until {
                now < until
            } else {
                now.saturating_duration_since(state.last_attempt) < stale_window
            }
        });
    }

    fn is_locked_out(&mut self, ip: IpAddr, now: Instant) -> bool {
        if let Some(state) = self.entries.get(&ip) {
            if let Some(until) = state.locked_until {
                if now < until {
                    return true;
                }
                self.entries.remove(&ip);
            }
        }
        false
    }

    fn record_failure(&mut self, ip: IpAddr, now: Instant) {
        if !self.entries.contains_key(&ip) && self.entries.len() >= MAX_PAIRING_LIMITER_IPS {
            self.prune(now);
            if self.entries.len() >= MAX_PAIRING_LIMITER_IPS {
                let victim = self
                    .entries
                    .iter()
                    .filter(|(_, s)| s.locked_until.is_none())
                    .min_by_key(|(_, s)| s.last_attempt)
                    .or_else(|| self.entries.iter().min_by_key(|(_, s)| s.last_attempt))
                    .map(|(&k, _)| k);
                if let Some(k) = victim {
                    self.entries.remove(&k);
                }
            }
        }
        let state = self.entries.entry(ip).or_insert(PairingFailureState {
            consecutive_failures: 0,
            locked_until: None,
            last_attempt: now,
        });
        state.last_attempt = now;
        if state.locked_until.is_some_and(|until| now >= until) {
            state.consecutive_failures = 0;
            state.locked_until = None;
        }
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        if state.consecutive_failures >= PAIRING_MAX_FAILURES {
            state.locked_until = Some(now + PAIRING_LOCKOUT_DURATION);
        }
    }

    fn record_success(&mut self, ip: IpAddr) {
        self.entries.remove(&ip);
    }
}

#[derive(Clone)]
struct ActiveClient {
    conn: quinn::Connection,
    clipboard_tx: mpsc::Sender<ClipboardPayload>,
}

#[derive(Clone)]
struct HostSharedState {
    host_cfg: HostSessionConfig,
    expected_pairing_code: String,
    persistent_access_key: Arc<Mutex<Option<String>>>,
    active_client: Arc<RwLock<Option<ActiveClient>>>,
    pairing_limiter: Arc<Mutex<PairingRateLimiter>>,
    event_tx: mpsc::Sender<HostEvent>,
}

/// Static host metadata advertised in `ControlMessage::Welcome`.
#[derive(Debug, Clone)]
pub struct HostSessionConfig {
    pub host_platform: PlatformKind,
    pub capabilities: DeviceCapabilities,
    pub default_codec: CodecId,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    pub require_pairing_code: bool,
}

#[derive(Debug, Clone)]
pub struct ConnectedPeerInfo {
    pub remote_addr: SocketAddr,
    pub client_name: String,
    pub client_platform: PlatformKind,
    pub preferred_codec: CodecId,
    pub max_width: u16,
    pub max_height: u16,
    pub max_fps: u8,
}

#[derive(Debug, Clone)]
pub enum HostEvent {
    ClientConnected(ConnectedPeerInfo),
    Input(InputEvent),
    KeyframeRequested,
    BitrateHint { target_kbps: u32 },
    ClipboardReceived(ClipboardPayload),
    ClientDisconnected { reason: String },
}

/// Native QUIC server hosted by Windows PC (`velox-host`) or Android phone (`Share Phone`).
pub struct QuicHostServer {
    endpoint: quinn::Endpoint,
    local_addr: SocketAddr,
    cert_sha256: String,
    pairing_code: String,
    persistent_access_key: Arc<Mutex<Option<String>>>,
    active_client: Arc<RwLock<Option<ActiveClient>>>,
    shutdown_tx: watch::Sender<bool>,
    runtime_handle: tokio::runtime::Handle,
}

/// Validates and normalizes an optional persistent personal access key (4..=64 printable chars).
pub fn normalize_persistent_access_key(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.len() < 4 || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.to_owned())
}

impl QuicHostServer {
    pub fn bind(
        bind_addr: SocketAddr,
        identity: HostIdentity,
        host_cfg: HostSessionConfig,
    ) -> Result<(Self, mpsc::Receiver<HostEvent>), TransportError> {
        let server_cfg = build_server_config(&identity)?;
        let endpoint = quinn::Endpoint::server(server_cfg, bind_addr)?;
        let local_addr = endpoint.local_addr()?;
        let pairing_code = generate_pairing_code()?;
        let cert_sha256 = identity.cert_sha256;
        let runtime_handle = tokio::runtime::Handle::current();

        let active_client: Arc<RwLock<Option<ActiveClient>>> = Arc::new(RwLock::new(None));
        let persistent_access_key: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let pairing_limiter = Arc::new(Mutex::new(PairingRateLimiter::default()));
        let handshake_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_HANDSHAKES));
        let (event_tx, event_rx) = mpsc::channel::<HostEvent>(512);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let ep_clone = endpoint.clone();
        let shared = HostSharedState {
            host_cfg,
            expected_pairing_code: pairing_code.clone(),
            persistent_access_key: Arc::clone(&persistent_access_key),
            active_client: Arc::clone(&active_client),
            pairing_limiter,
            event_tx,
        };

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = wait_for_shutdown(&mut shutdown_rx) => {
                        break;
                    }
                    incoming = ep_clone.accept() => {
                        let Some(connecting) = incoming else {
                            break;
                        };
                        if shared.host_cfg.require_pairing_code {
                            let remote_ip = connecting.remote_address().ip();
                            let locked = shared
                                .pairing_limiter
                                .lock()
                                .ok()
                                .is_some_and(|mut lim| lim.is_locked_out(remote_ip, Instant::now()));
                            if locked {
                                tracing::warn!(
                                    remote = %connecting.remote_address(),
                                    "dropping incoming QUIC connection from pairing-locked IP"
                                );
                                drop(connecting);
                                continue;
                            }
                        }
                        let Ok(permit) = Arc::clone(&handshake_sem).try_acquire_owned() else {
                            tracing::warn!(
                                remote = %connecting.remote_address(),
                                "dropping incoming QUIC connection: max concurrent handshakes reached"
                            );
                            drop(connecting);
                            continue;
                        };
                        let shared_conn = shared.clone();
                        let sd_conn = shutdown_rx.clone();
                        tokio::spawn(async move {
                            if let Err(err) =
                                handle_host_connection(connecting, permit, shared_conn, sd_conn)
                                    .await
                            {
                                tracing::warn!(error = %err, "host QUIC session ended");
                            }
                        });
                    }
                }
            }
        });

        Ok((
            Self {
                endpoint,
                local_addr,
                cert_sha256,
                pairing_code,
                persistent_access_key,
                active_client,
                shutdown_tx,
                runtime_handle,
            },
            event_rx,
        ))
    }

    /// Sets or clears a permanent personal access key accepted alongside the one-time pairing PIN
    /// so owned devices can reconnect unattended across restarts without reading a remote screen.
    pub fn set_persistent_access_key(&self, key: Option<&str>) -> bool {
        let normalized = normalize_persistent_access_key(key);
        let is_set = normalized.is_some();
        if let Ok(mut guard) = self.persistent_access_key.lock() {
            *guard = normalized;
        }
        is_set
    }

    pub fn has_persistent_access_key(&self) -> bool {
        self.persistent_access_key
            .lock()
            .ok()
            .is_some_and(|g| g.is_some())
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn cert_sha256(&self) -> &str {
        &self.cert_sha256
    }

    pub fn pairing_code(&self) -> &str {
        &self.pairing_code
    }

    pub fn pairing_uri(&self, advertised_host: &str) -> Result<String, SecurityError> {
        let payload = PairingPayload {
            host: advertised_host.to_owned(),
            port: self.local_addr.port(),
            cert_sha256: self.cert_sha256.clone(),
            pairing_code: self.pairing_code.clone(),
        };
        encode_pairing_uri(&payload)
    }

    /// Sends an encoded media frame (H.264/HEVC video or Opus audio) over unreliable QUIC datagrams.
    pub async fn send_media_frame(
        &self,
        frame_id: u32,
        timestamp_us: u32,
        media: MediaKind,
        codec: CodecId,
        is_keyframe: bool,
        payload: &[u8],
    ) -> Result<usize, TransportError> {
        let conn = {
            let guard = self.active_client.read().await;
            guard.as_ref().map(|active| active.conn.clone())
        };
        let Some(conn) = conn else {
            return Err(TransportError::NotConnected);
        };

        let max_datagram_bytes = match conn.max_datagram_size() {
            Some(size) if size > VIDEO_HEADER_LEN => {
                size.min(VIDEO_HEADER_LEN + MAX_DATAGRAM_PAYLOAD)
            }
            Some(size) => {
                return Err(TransportError::Stream(format!(
                    "peer max datagram size ({size} B) too small for {VIDEO_HEADER_LEN}-byte header"
                )));
            }
            None => {
                return Err(TransportError::Stream(
                    "peer does not support QUIC datagrams".to_owned(),
                ));
            }
        };

        let datagrams = packetize_frame_with_mtu(
            frame_id,
            timestamp_us,
            media,
            codec,
            is_keyframe,
            payload,
            max_datagram_bytes,
        )
        .map_err(|e| TransportError::Stream(e.to_string()))?;
        let count = datagrams.len();
        for dgram in datagrams {
            conn.send_datagram(Bytes::from(dgram))
                .map_err(|e| TransportError::Stream(e.to_string()))?;
        }
        Ok(count)
    }

    pub async fn send_clipboard(&self, payload: ClipboardPayload) -> Result<(), TransportError> {
        payload.validate()?;
        let tx = {
            let guard = self.active_client.read().await;
            guard.as_ref().map(|active| active.clipboard_tx.clone())
        };
        let Some(tx) = tx else {
            return Err(TransportError::NotConnected);
        };
        tx.send(payload)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub async fn has_client(&self) -> bool {
        self.active_client.read().await.is_some()
    }

    /// Synchronously signals shutdown and closes the QUIC endpoint without awaiting.
    pub fn shutdown_nonblocking(&self) {
        let _ = self.shutdown_tx.send(true);
        self.endpoint.close(0u32.into(), b"host shutdown");
        if let Ok(mut guard) = self.active_client.try_write() {
            if let Some(active) = guard.take() {
                active.conn.close(0u32.into(), b"host shutdown");
            }
        } else {
            let active_client = Arc::clone(&self.active_client);
            self.runtime_handle.spawn(async move {
                if let Some(active) = active_client.write().await.take() {
                    active.conn.close(0u32.into(), b"host shutdown");
                }
            });
        }
    }

    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(active) = self.active_client.write().await.take() {
            active.conn.close(0u32.into(), b"host shutdown");
        }
        self.endpoint.close(0u32.into(), b"host shutdown");
    }
}

impl Drop for QuicHostServer {
    fn drop(&mut self) {
        self.shutdown_nonblocking();
    }
}

async fn handle_host_connection(
    connecting: quinn::Incoming,
    handshake_permit: OwnedSemaphorePermit,
    shared: HostSharedState,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), TransportError> {
    let handshake_result = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let conn = connecting
            .await
            .map_err(|e| TransportError::Connection(e.to_string()))?;
        let remote_addr = conn.remote_address();

        // Accept the mandatory Control bi-stream first.
        let (mut ctrl_send, mut ctrl_recv) = conn
            .accept_bi()
            .await
            .map_err(|e| TransportError::Stream(e.to_string()))?;

        let mut tag = [0u8; 1];
        ctrl_recv.read_exact(&mut tag).await?;
        if tag[0] != STREAM_TAG_CONTROL {
            conn.close(1u32.into(), b"expected control stream");
            return Err(TransportError::Handshake(
                "first bi-stream was not Control".to_owned(),
            ));
        }

        let hello_bytes = read_framed(&mut ctrl_recv).await?;
        let hello: ControlMessage = decode_message(&hello_bytes)?;
        hello.validate()?;

        let peer_info = match hello {
            ControlMessage::Hello {
                protocol_version,
                client_platform,
                client_name,
                preferred_codec,
                max_width,
                max_height,
                max_fps,
                pairing_code,
            } => {
                if protocol_version != PROTOCOL_VERSION {
                    conn.close(2u32.into(), b"protocol mismatch");
                    return Err(TransportError::Handshake(format!(
                        "unsupported protocol version {protocol_version}"
                    )));
                }
                if shared.host_cfg.require_pairing_code {
                    let remote_ip = remote_addr.ip();
                    let now = Instant::now();
                    let locked = shared
                        .pairing_limiter
                        .lock()
                        .ok()
                        .is_some_and(|mut lim| lim.is_locked_out(remote_ip, now));
                    if locked {
                        let reject = encode_message(&ControlMessage::Disconnect {
                            reason: "too many failed pairing attempts".to_owned(),
                        })?;
                        let _ = write_framed(&mut ctrl_send, &reject).await;
                        let _ = ctrl_send.finish();
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        conn.close(3u32.into(), b"pairing rate limited");
                        return Err(TransportError::PairingRejected);
                    }

                    let provided_trimmed = pairing_code.as_deref().unwrap_or("").trim();
                    let normalized_provided = provided_trimmed.to_ascii_uppercase();
                    let normalized_expected =
                        shared.expected_pairing_code.trim().to_ascii_uppercase();
                    let matches_pin = constant_time_eq(
                        normalized_provided.as_bytes(),
                        normalized_expected.as_bytes(),
                    );
                    let matches_access_key = shared
                        .persistent_access_key
                        .lock()
                        .ok()
                        .and_then(|g| g.clone())
                        .is_some_and(|expected_key| {
                            !provided_trimmed.is_empty()
                                && constant_time_eq(
                                    provided_trimmed.as_bytes(),
                                    expected_key.as_bytes(),
                                )
                        });

                    if !matches_pin && !matches_access_key {
                        if let Ok(mut lim) = shared.pairing_limiter.lock() {
                            lim.record_failure(remote_ip, now);
                        }
                        let reject = encode_message(&ControlMessage::Disconnect {
                            reason: "invalid pairing code".to_owned(),
                        })?;
                        let _ = write_framed(&mut ctrl_send, &reject).await;
                        let _ = ctrl_send.finish();
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        conn.close(3u32.into(), b"invalid pairing code");
                        return Err(TransportError::PairingRejected);
                    }
                    if let Ok(mut lim) = shared.pairing_limiter.lock() {
                        lim.record_success(remote_ip);
                    }
                }
                ConnectedPeerInfo {
                    remote_addr,
                    client_name,
                    client_platform,
                    preferred_codec,
                    max_width,
                    max_height,
                    max_fps,
                }
            }
            _ => {
                conn.close(4u32.into(), b"expected Hello");
                return Err(TransportError::Handshake(
                    "first message was not Hello".to_owned(),
                ));
            }
        };

        let selected_codec = match peer_info.preferred_codec {
            CodecId::H264 | CodecId::Hevc => peer_info.preferred_codec,
            CodecId::Opus => shared.host_cfg.default_codec,
        };

        let welcome = ControlMessage::Welcome {
            protocol_version: PROTOCOL_VERSION,
            host_platform: shared.host_cfg.host_platform,
            capabilities: shared.host_cfg.capabilities,
            selected_codec,
            width: shared.host_cfg.width,
            height: shared.host_cfg.height,
            fps: shared.host_cfg.fps,
        };
        welcome.validate()?;
        let welcome_bytes = encode_message(&welcome)?;
        write_framed(&mut ctrl_send, &welcome_bytes).await?;

        Ok::<_, TransportError>((conn, ctrl_send, ctrl_recv, peer_info))
    })
    .await;

    // Release handshake concurrency slot immediately once handshake completes or fails.
    drop(handshake_permit);

    let (conn, mut ctrl_send, mut ctrl_recv, peer_info) = handshake_result
        .map_err(|_| TransportError::Handshake("host handshake timed out".to_owned()))??;

    // Replace any previous active client atomically (connection + outbound clipboard sender together).
    let (clip_tx, mut clip_rx) = mpsc::channel::<ClipboardPayload>(32);
    {
        let mut guard = shared.active_client.write().await;
        if let Some(prev) = guard.replace(ActiveClient {
            conn: conn.clone(),
            clipboard_tx: clip_tx,
        }) {
            prev.conn.close(0u32.into(), b"replaced by new session");
        }
    }
    let _ = shared
        .event_tx
        .send(HostEvent::ClientConnected(peer_info))
        .await;

    // Control stream loop (handles Ping -> Pong, RequestKeyframe, BitrateHint, Disconnect).
    let evt_ctrl = shared.event_tx.clone();
    let conn_ctrl = conn.clone();
    let mut sd_ctrl = shutdown_rx.clone();
    let ctrl_task = tokio::spawn(async move {
        loop {
            let frame = tokio::select! {
                _ = wait_for_shutdown(&mut sd_ctrl) => break,
                res = read_framed(&mut ctrl_recv) => {
                    let Ok(frame) = res else { break; };
                    frame
                }
            };
            let Ok(msg) = decode_message::<ControlMessage>(&frame) else {
                continue;
            };
            if msg.validate().is_err() {
                continue;
            }
            match msg {
                ControlMessage::Ping { nonce, sent_us } => {
                    if let Ok(wire) = encode_message(&ControlMessage::Pong { nonce, sent_us }) {
                        let write_res = tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl) => break,
                            res = write_framed(&mut ctrl_send, &wire) => res,
                        };
                        if write_res.is_err() {
                            break;
                        }
                    }
                }
                ControlMessage::RequestKeyframe => {
                    let _ = evt_ctrl.try_send(HostEvent::KeyframeRequested);
                }
                ControlMessage::BitrateHint { target_kbps } => {
                    let _ = evt_ctrl.try_send(HostEvent::BitrateHint { target_kbps });
                }
                ControlMessage::Disconnect { reason } => {
                    conn_ctrl.close(0u32.into(), reason.as_bytes());
                    break;
                }
                _ => {}
            }
        }
    });

    // Outbound clipboard writer opens Stream 2 on demand if clipboard updates are sent from host.
    let conn_clip_out = conn.clone();
    let mut sd_clip = shutdown_rx.clone();
    let clip_out_task = tokio::spawn(async move {
        let mut send_stream: Option<quinn::SendStream> = None;
        loop {
            let payload = tokio::select! {
                _ = wait_for_shutdown(&mut sd_clip) => break,
                maybe = clip_rx.recv() => {
                    let Some(payload) = maybe else { break; };
                    payload
                }
            };
            let Ok(wire) = encode_message(&payload) else {
                continue;
            };
            if send_stream.is_none() {
                let opened = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_clip) => break,
                    res = conn_clip_out.open_bi() => res,
                };
                if let Ok((mut s, _r)) = opened {
                    let tag_ok = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_clip) => break,
                        res = s.write_all(&[STREAM_TAG_CLIPBOARD]) => res.is_ok(),
                    };
                    if tag_ok {
                        send_stream = Some(s);
                    }
                }
            }
            if let Some(ref mut s) = send_stream {
                let write_res = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_clip) => break,
                    res = write_framed(s, &wire) => res,
                };
                if write_res.is_err() {
                    break;
                }
            }
        }
    });

    // Accept secondary bi-streams (Input, Clipboard) until connection closes or host shuts down.
    loop {
        let (_send, mut recv) = tokio::select! {
            _ = wait_for_shutdown(&mut shutdown_rx) => break,
            res = conn.accept_bi() => {
                let Ok(streams) = res else { break; };
                streams
            }
        };
        let evt = shared.event_tx.clone();
        let mut sd_stream = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut stream_tag = [0u8; 1];
            let tag_ok = tokio::select! {
                _ = wait_for_shutdown(&mut sd_stream) => return,
                res = recv.read_exact(&mut stream_tag) => res.is_ok(),
            };
            if !tag_ok {
                return;
            }
            match stream_tag[0] {
                STREAM_TAG_INPUT => loop {
                    let buf = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_stream) => break,
                        res = read_framed(&mut recv) => {
                            let Ok(buf) = res else { break; };
                            buf
                        }
                    };
                    if let Ok(input) = decode_message::<InputEvent>(&buf) {
                        if input.validate().is_ok() {
                            let _ = evt.try_send(HostEvent::Input(input));
                        }
                    }
                },
                STREAM_TAG_CLIPBOARD => loop {
                    let buf = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_stream) => break,
                        res = read_framed(&mut recv) => {
                            let Ok(buf) = res else { break; };
                            buf
                        }
                    };
                    if let Ok(clip) = decode_message::<ClipboardPayload>(&buf) {
                        if clip.validate().is_ok() {
                            tokio::select! {
                                _ = wait_for_shutdown(&mut sd_stream) => break,
                                res = evt.send(HostEvent::ClipboardReceived(clip)) => {
                                    if res.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                },
                _ => {}
            }
        });
    }

    ctrl_task.abort();
    clip_out_task.abort();

    let was_active = {
        let mut guard = shared.active_client.write().await;
        if guard
            .as_ref()
            .is_some_and(|active| active.conn.stable_id() == conn.stable_id())
        {
            *guard = None;
            true
        } else {
            false
        }
    };
    if was_active {
        tokio::select! {
            _ = wait_for_shutdown(&mut shutdown_rx) => {}
            _ = shared.event_tx.send(HostEvent::ClientDisconnected {
                reason: "connection closed".to_owned(),
            }) => {}
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct WelcomeInfo {
    pub host_platform: PlatformKind,
    pub capabilities: DeviceCapabilities,
    pub selected_codec: CodecId,
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    pub peer_cert_sha256: Option<String>,
}

#[derive(Debug)]
pub enum ClientEvent {
    VideoFrame(AssembledFrame),
    AudioFrame(AssembledFrame),
    ClipboardReceived(ClipboardPayload),
    Stats(SessionStats),
    Disconnected { reason: String },
}

/// Native QUIC client session used by both `velox-client` (Windows) and `velox-core-ffi` (Android).
pub struct QuicClientSession {
    endpoint: quinn::Endpoint,
    conn: quinn::Connection,
    welcome: WelcomeInfo,
    input_tx: mpsc::Sender<InputEvent>,
    control_tx: mpsc::Sender<ControlMessage>,
    clipboard_tx: mpsc::Sender<ClipboardPayload>,
    abr: Arc<Mutex<AbrController>>,
    closed: Arc<AtomicBool>,
    shutdown_tx: watch::Sender<bool>,
}

impl QuicClientSession {
    pub async fn connect(
        server_addr: SocketAddr,
        expected_cert_sha256: Option<&str>,
        hello: ControlMessage,
        profile: QualityProfile,
    ) -> Result<(Self, mpsc::Receiver<ClientEvent>), TransportError> {
        hello.validate()?;
        let (client_cfg, observed_fp) = build_client_config(expected_cert_sha256)?;
        let bind_addr: SocketAddr = if server_addr.is_ipv6() {
            "[::]:0".parse().map_err(|e: std::net::AddrParseError| {
                TransportError::Connection(e.to_string())
            })?
        } else {
            "0.0.0.0:0".parse().map_err(|e: std::net::AddrParseError| {
                TransportError::Connection(e.to_string())
            })?
        };

        let mut endpoint = quinn::Endpoint::client(bind_addr)?;
        endpoint.set_default_client_config(client_cfg);

        let handshake_result = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            let connecting = endpoint
                .connect(server_addr, "velox.local")
                .map_err(|e| TransportError::Connection(e.to_string()))?;
            let conn = connecting
                .await
                .map_err(|e| TransportError::Connection(e.to_string()))?;

            // Open Control bi-stream and perform Hello / Welcome handshake.
            let (mut ctrl_send, mut ctrl_recv) = conn
                .open_bi()
                .await
                .map_err(|e| TransportError::Stream(e.to_string()))?;
            ctrl_send.write_all(&[STREAM_TAG_CONTROL]).await?;
            let hello_wire = encode_message(&hello)?;
            write_framed(&mut ctrl_send, &hello_wire).await?;

            let welcome_wire = match read_framed(&mut ctrl_recv).await {
                Ok(w) => w,
                Err(err) => {
                    if let Some(quinn::ConnectionError::ApplicationClosed(close)) =
                        conn.close_reason()
                    {
                        let reason = String::from_utf8_lossy(&close.reason).trim().to_owned();
                        if !reason.is_empty() {
                            if close.error_code.into_inner() == 3
                                && reason.eq_ignore_ascii_case("invalid pairing code")
                            {
                                return Err(TransportError::PairingRejected);
                            }
                            return Err(TransportError::Handshake(reason));
                        }
                    }
                    return Err(err);
                }
            };
            let welcome_msg: ControlMessage = decode_message(&welcome_wire)?;
            welcome_msg.validate()?;

            let peer_cert_sha256 = observed_fp.lock().ok().and_then(|g| g.clone());
            let welcome = match welcome_msg {
                ControlMessage::Welcome {
                    protocol_version,
                    host_platform,
                    capabilities,
                    selected_codec,
                    width,
                    height,
                    fps,
                } => {
                    if protocol_version != PROTOCOL_VERSION {
                        conn.close(2u32.into(), b"protocol mismatch");
                        return Err(TransportError::Handshake(format!(
                            "server protocol version {protocol_version} unsupported"
                        )));
                    }
                    WelcomeInfo {
                        host_platform,
                        capabilities,
                        selected_codec,
                        width,
                        height,
                        fps,
                        peer_cert_sha256,
                    }
                }
                ControlMessage::Disconnect { reason } => {
                    conn.close(0u32.into(), b"rejected");
                    return Err(TransportError::Handshake(reason));
                }
                _ => {
                    conn.close(4u32.into(), b"expected Welcome");
                    return Err(TransportError::Handshake(
                        "unexpected response to Hello".to_owned(),
                    ));
                }
            };

            // Open dedicated Input bi-stream immediately for zero-setup input latency.
            let (mut input_send, _input_recv) = conn
                .open_bi()
                .await
                .map_err(|e| TransportError::Stream(e.to_string()))?;
            input_send.write_all(&[STREAM_TAG_INPUT]).await?;

            Ok::<_, TransportError>((conn, ctrl_send, ctrl_recv, input_send, welcome))
        })
        .await;

        let (conn, mut ctrl_send, mut ctrl_recv, mut input_send, welcome) = match handshake_result {
            Ok(Ok(parts)) => parts,
            Ok(Err(err)) => {
                endpoint.close(0u32.into(), b"handshake failed");
                return Err(err);
            }
            Err(_) => {
                endpoint.close(0u32.into(), b"handshake timeout");
                return Err(TransportError::Handshake(
                    "QUIC client handshake timed out".to_owned(),
                ));
            }
        };

        let (event_tx, event_rx) = mpsc::channel::<ClientEvent>(256);
        let (input_tx, mut input_rx) = mpsc::channel::<InputEvent>(256);
        let (control_tx, mut control_rx) = mpsc::channel::<ControlMessage>(64);
        let (clipboard_tx, mut clipboard_rx) = mpsc::channel::<ClipboardPayload>(32);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let closed = Arc::new(AtomicBool::new(false));
        let abr = Arc::new(Mutex::new(AbrController::new(profile)));
        let pending_pings: Arc<Mutex<HashMap<u64, Instant>>> =
            Arc::new(Mutex::new(HashMap::with_capacity(MAX_PENDING_PINGS)));

        // Live telemetry counters shared between datagram reader & stats ticker.
        let frames_window = Arc::new(AtomicU32::new(0));
        let bytes_window = Arc::new(AtomicU64::new(0));
        let dropped_window = Arc::new(AtomicU32::new(0));
        let rtt_us_atomic = Arc::new(AtomicU64::new(0));

        // 1. Outbound control writer.
        let mut sd_ctrl_out = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                let msg = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_ctrl_out) => break,
                    maybe = control_rx.recv() => {
                        let Some(msg) = maybe else { break; };
                        msg
                    }
                };
                if msg.validate().is_err() {
                    continue;
                }
                if let Ok(wire) = encode_message(&msg) {
                    let write_res = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_ctrl_out) => break,
                        res = write_framed(&mut ctrl_send, &wire) => res,
                    };
                    if write_res.is_err() {
                        break;
                    }
                }
            }
        });

        // 2. Inbound control reader (measures monotonic RTT on verified Pong nonce, handles Disconnect).
        let rtt_ctrl = Arc::clone(&rtt_us_atomic);
        let pending_pings_ctrl = Arc::clone(&pending_pings);
        let evt_ctrl = event_tx.clone();
        let closed_ctrl = Arc::clone(&closed);
        let mut sd_ctrl_in = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                let buf = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                    res = read_framed(&mut ctrl_recv) => {
                        let Ok(buf) = res else { break; };
                        buf
                    }
                };
                let Ok(msg) = decode_message::<ControlMessage>(&buf) else {
                    continue;
                };
                if msg.validate().is_err() {
                    continue;
                }
                match msg {
                    ControlMessage::Pong { nonce, .. } => {
                        let sent_at = pending_pings_ctrl
                            .lock()
                            .ok()
                            .and_then(|mut map| map.remove(&nonce));
                        if let Some(sent_instant) = sent_at {
                            let rtt = sent_instant
                                .elapsed()
                                .as_micros()
                                .min(u128::from(u64::MAX)) as u64;
                            rtt_ctrl.store(rtt, Ordering::Relaxed);
                        }
                    }
                    ControlMessage::Disconnect { reason } => {
                        if !closed_ctrl.swap(true, Ordering::SeqCst) {
                            tokio::select! {
                                _ = wait_for_shutdown(&mut sd_ctrl_in) => {}
                                _ = evt_ctrl.send(ClientEvent::Disconnected { reason }) => {}
                            }
                        }
                        break;
                    }
                    _ => {}
                }
            }
        });

        // 3. Outbound input writer.
        let mut sd_input = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                let ev = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_input) => break,
                    maybe = input_rx.recv() => {
                        let Some(ev) = maybe else { break; };
                        ev
                    }
                };
                if ev.validate().is_err() {
                    continue;
                }
                if let Ok(wire) = encode_message(&ev) {
                    let write_res = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_input) => break,
                        res = write_framed(&mut input_send, &wire) => res,
                    };
                    if write_res.is_err() {
                        break;
                    }
                }
            }
        });

        // 4. Outbound clipboard writer.
        let conn_clip_out = conn.clone();
        let mut sd_clip_out = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut clip_send: Option<quinn::SendStream> = None;
            loop {
                let payload = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_clip_out) => break,
                    maybe = clipboard_rx.recv() => {
                        let Some(payload) = maybe else { break; };
                        payload
                    }
                };
                if payload.validate().is_err() {
                    continue;
                }
                let Ok(wire) = encode_message(&payload) else {
                    continue;
                };
                if clip_send.is_none() {
                    let opened = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_clip_out) => break,
                        res = conn_clip_out.open_bi() => res,
                    };
                    if let Ok((mut s, _r)) = opened {
                        let tag_ok = tokio::select! {
                            _ = wait_for_shutdown(&mut sd_clip_out) => break,
                            res = s.write_all(&[STREAM_TAG_CLIPBOARD]) => res.is_ok(),
                        };
                        if tag_ok {
                            clip_send = Some(s);
                        }
                    }
                }
                if let Some(ref mut s) = clip_send {
                    let write_res = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_clip_out) => break,
                        res = write_framed(s, &wire) => res,
                    };
                    if write_res.is_err() {
                        break;
                    }
                }
            }
        });

        // 5. Inbound host-initiated streams (Clipboard from host).
        let conn_in_streams = conn.clone();
        let evt_clip_in = event_tx.clone();
        let mut sd_accept = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                let (_s, mut recv) = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_accept) => break,
                    res = conn_in_streams.accept_bi() => {
                        let Ok(streams) = res else { break; };
                        streams
                    }
                };
                let evt = evt_clip_in.clone();
                let mut sd_stream = sd_accept.clone();
                tokio::spawn(async move {
                    let mut tag = [0u8; 1];
                    let tag_ok = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_stream) => return,
                        res = recv.read_exact(&mut tag) => res.is_ok(),
                    };
                    if !tag_ok {
                        return;
                    }
                    if tag[0] == STREAM_TAG_CLIPBOARD {
                        loop {
                            let buf = tokio::select! {
                                _ = wait_for_shutdown(&mut sd_stream) => break,
                                res = read_framed(&mut recv) => {
                                    let Ok(buf) = res else { break; };
                                    buf
                                }
                            };
                            if let Ok(clip) = decode_message::<ClipboardPayload>(&buf) {
                                if clip.validate().is_ok() {
                                    tokio::select! {
                                        _ = wait_for_shutdown(&mut sd_stream) => break,
                                        res = evt.send(ClientEvent::ClipboardReceived(clip)) => {
                                            if res.is_err() {
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            }
        });

        // 6. Datagram media receiver + FrameReassembler + automatic PLI/IDR request on frame gap.
        let conn_dgram = conn.clone();
        let evt_media = event_tx.clone();
        let ctrl_media = control_tx.clone();
        let frames_cnt = Arc::clone(&frames_window);
        let bytes_cnt = Arc::clone(&bytes_window);
        let dropped_cnt = Arc::clone(&dropped_window);
        let closed_dgram = Arc::clone(&closed);
        let mut sd_dgram = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut reassembler = FrameReassembler::default();
            let mut last_video_frame_id: Option<u32> = None;
            let mut last_idr_request: Option<Instant> = None;

            loop {
                let dgram_res = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_dgram) => break,
                    res = conn_dgram.read_datagram() => res,
                };
                match dgram_res {
                    Ok(datagram) => {
                        bytes_cnt.fetch_add(datagram.len() as u64, Ordering::Relaxed);
                        match reassembler.push_datagram(&datagram) {
                            Ok(Some(frame)) => match frame.media {
                                MediaKind::Video => {
                                    frames_cnt.fetch_add(1, Ordering::Relaxed);
                                    if let Some(prev) = last_video_frame_id {
                                        let gap = frame.frame_id.wrapping_sub(prev);
                                        if gap > 1 && gap < 1000 {
                                            dropped_cnt.fetch_add(gap - 1, Ordering::Relaxed);
                                            if !frame.is_keyframe
                                                && last_idr_request.is_none_or(|last| {
                                                    last.elapsed() >= KEYFRAME_REQ_COOLDOWN
                                                })
                                            {
                                                last_idr_request = Some(Instant::now());
                                                let _ = ctrl_media
                                                    .try_send(ControlMessage::RequestKeyframe);
                                            }
                                        }
                                    }
                                    last_video_frame_id = Some(frame.frame_id);
                                    let _ = evt_media.try_send(ClientEvent::VideoFrame(frame));
                                }
                                MediaKind::Audio => {
                                    let _ = evt_media.try_send(ClientEvent::AudioFrame(frame));
                                }
                            },
                            Ok(None) => {}
                            Err(_) => {
                                dropped_cnt.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    Err(err) => {
                        if !closed_dgram.swap(true, Ordering::SeqCst) {
                            tokio::select! {
                                _ = wait_for_shutdown(&mut sd_dgram) => {}
                                _ = evt_media.send(ClientEvent::Disconnected {
                                    reason: err.to_string(),
                                }) => {}
                            }
                        }
                        break;
                    }
                }
            }
        });

        // 7. Periodic Ping + Stats + ABR BitrateHint loop.
        let ctrl_stats = control_tx.clone();
        let evt_stats = event_tx.clone();
        let abr_stats = Arc::clone(&abr);
        let closed_stats = Arc::clone(&closed);
        let pending_pings_stats = Arc::clone(&pending_pings);
        let mut sd_stats = shutdown_rx;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(STATS_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut nonce = 1u64;
            loop {
                tokio::select! {
                    _ = wait_for_shutdown(&mut sd_stats) => break,
                    _ = ticker.tick() => {}
                }
                if closed_stats.load(Ordering::Relaxed) {
                    break;
                }
                let ping_nonce = nonce;
                nonce = nonce.wrapping_add(1);
                let sent_at = Instant::now();
                if let Ok(mut map) = pending_pings_stats.lock() {
                    while map.len() >= MAX_PENDING_PINGS {
                        if let Some(oldest) =
                            map.iter().min_by_key(|(_, &ts)| ts).map(|(&k, _)| k)
                        {
                            map.remove(&oldest);
                        } else {
                            break;
                        }
                    }
                    map.insert(ping_nonce, sent_at);
                }
                if ctrl_stats
                    .try_send(ControlMessage::Ping {
                        nonce: ping_nonce,
                        sent_us: now_epoch_us(),
                    })
                    .is_err()
                {
                    if let Ok(mut map) = pending_pings_stats.lock() {
                        map.remove(&ping_nonce);
                    }
                }

                let frames = frames_window.swap(0, Ordering::Relaxed);
                let bytes = bytes_window.swap(0, Ordering::Relaxed);
                let dropped = dropped_window.swap(0, Ordering::Relaxed);
                let rtt_ms = (rtt_us_atomic.load(Ordering::Relaxed) as f32) / 1000.0;
                let total = frames.saturating_add(dropped);
                let loss_pct = if total > 0 {
                    (dropped as f32 / total as f32) * 100.0
                } else {
                    0.0
                };
                let stats = SessionStats {
                    rtt_ms,
                    fps: frames as f32,
                    bitrate_kbps: ((bytes * 8) / 1000) as u32,
                    packet_loss_pct: loss_pct,
                };
                let _ = evt_stats.try_send(ClientEvent::Stats(stats));

                let next_bitrate = abr_stats.lock().ok().and_then(|mut c| c.update(stats));
                if let Some(target_kbps) = next_bitrate {
                    let _ = ctrl_stats.try_send(ControlMessage::BitrateHint { target_kbps });
                }
            }
        });

        Ok((
            Self {
                endpoint,
                conn,
                welcome,
                input_tx,
                control_tx,
                clipboard_tx,
                abr,
                closed,
                shutdown_tx,
            },
            event_rx,
        ))
    }

    pub fn welcome(&self) -> &WelcomeInfo {
        &self.welcome
    }

    pub fn send_input(&self, event: InputEvent) -> Result<(), TransportError> {
        event.validate()?;
        self.input_tx
            .try_send(event)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn send_clipboard(&self, payload: ClipboardPayload) -> Result<(), TransportError> {
        payload.validate()?;
        self.clipboard_tx
            .try_send(payload)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn request_keyframe(&self) -> Result<(), TransportError> {
        self.control_tx
            .try_send(ControlMessage::RequestKeyframe)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn set_quality_profile(&self, profile: QualityProfile) -> Result<u32, TransportError> {
        let target_kbps = self
            .abr
            .lock()
            .map_err(|_| TransportError::ChannelClosed)?
            .set_profile(profile);
        let _ = self
            .control_tx
            .try_send(ControlMessage::BitrateHint { target_kbps });
        Ok(target_kbps)
    }

    pub fn disconnect(&self, reason: &str) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.control_tx.try_send(ControlMessage::Disconnect {
            reason: reason.to_owned(),
        });
        let _ = self.shutdown_tx.send(true);
        self.conn.close(0u32.into(), reason.as_bytes());
        self.endpoint.close(0u32.into(), reason.as_bytes());
    }
}

impl Drop for QuicClientSession {
    fn drop(&mut self) {
        self.disconnect("dropped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AndroidAction, TouchPhase};

    #[tokio::test]
    async fn quic_loopback_end_to_end_video_input_clipboard_and_pinning() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();

        let (server, mut host_events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("loopback"),
            identity,
            HostSessionConfig {
                host_platform: PlatformKind::Windows,
                capabilities: DeviceCapabilities {
                    supports_touch: false,
                    supports_mouse_keyboard: true,
                    supports_clipboard: true,
                },
                default_codec: CodecId::H264,
                width: 2560,
                height: 1440,
                fps: 60,
                require_pairing_code: true,
            },
        )
        .expect("bind host");

        let addr = server.local_addr();
        let valid_code = server.pairing_code().to_owned();

        // 1. Wrong TLS certificate pin MUST be rejected by rustls PinnedCertVerifier.
        let wrong_fp = "0".repeat(64);
        let hello_valid = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "Pixel-Test".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 2400,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some(valid_code.clone()),
        };
        assert!(QuicClientSession::connect(
            addr,
            Some(&wrong_fp),
            hello_valid.clone(),
            QualityProfile::Balanced,
        )
        .await
        .is_err());

        // 2. Valid TLS pin + valid pairing code succeeds!
        let (client, mut client_events) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            hello_valid,
            QualityProfile::Balanced,
        )
        .await
        .expect("connect with valid pin");

        assert_eq!(client.welcome().host_platform, PlatformKind::Windows);
        assert_eq!(client.welcome().width, 2560);
        assert_eq!(
            client.welcome().peer_cert_sha256.as_deref(),
            Some(valid_fp.as_str())
        );

        // Wait for HostEvent::ClientConnected.
        let connected = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("host connect event")
            .expect("some");
        assert!(matches!(connected, HostEvent::ClientConnected(_)));

        // 3. Send a multi-fragment 16 KB synthetic keyframe over QUIC datagrams.
        let synthetic_frame: Vec<u8> = (0..16_384usize).map(|i| (i % 251) as u8).collect();
        let frags = server
            .send_media_frame(
                1,
                16_666,
                MediaKind::Video,
                CodecId::H264,
                true,
                &synthetic_frame,
            )
            .await
            .expect("send video frame");
        assert!(frags > 10);

        // Receive assembled video frame on client.
        let received_frame = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(ev) = client_events.recv().await {
                if let ClientEvent::VideoFrame(frame) = ev {
                    return frame;
                }
            }
            panic!("client event stream ended before video frame");
        })
        .await
        .expect("video frame timeout");
        assert_eq!(received_frame.frame_id, 1);
        assert!(received_frame.is_keyframe);
        assert_eq!(received_frame.payload, synthetic_frame);

        // 4. Send InputEvent (Touch + AndroidAction) and Clipboard from client -> host.
        client
            .send_input(InputEvent::Touch {
                pointer_id: 0,
                phase: TouchPhase::Down,
                x_norm: 32_768,
                y_norm: 16_384,
            })
            .expect("send touch");
        client
            .send_input(InputEvent::AndroidAction {
                action: AndroidAction::Back,
            })
            .expect("send action");
        client
            .send_clipboard(ClipboardPayload::Text {
                hash: 42,
                content: "hello from phone".to_owned(),
            })
            .expect("send clipboard");
        client.request_keyframe().expect("request keyframe");

        let mut got_touch = false;
        let mut got_action = false;
        let mut got_clip = false;
        let mut got_idr = false;
        tokio::time::timeout(Duration::from_secs(3), async {
            while !(got_touch && got_action && got_clip && got_idr) {
                match host_events.recv().await {
                    Some(HostEvent::Input(InputEvent::Touch { .. })) => got_touch = true,
                    Some(HostEvent::Input(InputEvent::AndroidAction {
                        action: AndroidAction::Back,
                    })) => got_action = true,
                    Some(HostEvent::ClipboardReceived(ClipboardPayload::Text { content, .. }))
                        if content == "hello from phone" =>
                    {
                        got_clip = true;
                    }
                    Some(HostEvent::KeyframeRequested) => got_idr = true,
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("host events received");

        assert!(got_touch && got_action && got_clip && got_idr);

        client.disconnect("test complete");
        server.shutdown().await;
    }

    #[tokio::test]
    async fn pairing_rate_limiter_locks_out_after_five_wrong_codes() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();

        let (server, _host_events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("loopback"),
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
        let valid_code = server.pairing_code().to_owned();

        let wrong_hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "Attacker".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some("0000-0000".to_owned()),
        };

        for _ in 0..PAIRING_MAX_FAILURES {
            assert!(QuicClientSession::connect(
                addr,
                Some(&valid_fp),
                wrong_hello.clone(),
                QualityProfile::Balanced,
            )
            .await
            .is_err());
        }

        // Now even the valid pairing code from the same IP is rejected during lockout.
        let valid_hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "Legit".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some(valid_code),
        };
        assert!(QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            valid_hello,
            QualityProfile::Balanced,
        )
        .await
        .is_err());

        drop(server);
    }

    #[tokio::test]
    async fn replacing_active_client_does_not_emit_spurious_disconnect() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();

        let (server, mut host_events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("loopback"),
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
        .expect("bind host");
        let addr = server.local_addr();

        let make_hello = |name: &str| ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: name.to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: None,
        };

        let (client_a, _events_a) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("Client-A"),
            QualityProfile::Balanced,
        )
        .await
        .expect("client A connects");
        let ev1 = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("ev1")
            .expect("some");
        assert!(matches!(ev1, HostEvent::ClientConnected(ref p) if p.client_name == "Client-A"));

        let (_client_b, _events_b) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("Client-B"),
            QualityProfile::Balanced,
        )
        .await
        .expect("client B connects");
        let ev2 = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("ev2")
            .expect("some");
        assert!(matches!(ev2, HostEvent::ClientConnected(ref p) if p.client_name == "Client-B"));

        drop(client_a);
        // No ClientDisconnected should be emitted for the already-replaced Client-A.
        let spurious = tokio::time::timeout(Duration::from_millis(200), host_events.recv()).await;
        assert!(
            !matches!(spurious, Ok(Some(HostEvent::ClientDisconnected { .. }))),
            "replaced client must not emit spurious ClientDisconnected"
        );
        assert!(server.has_client().await);

        server.shutdown_nonblocking();
    }

    #[tokio::test]
    async fn persistent_access_key_allows_unattended_connect_and_rejects_wrong_key() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();

        let (server, mut host_events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("loopback"),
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

        assert!(!server.set_persistent_access_key(Some("123"))); // too short (<4)
        assert!(server.set_persistent_access_key(Some("MySecretKey-2026")));
        assert!(server.has_persistent_access_key());

        let addr = server.local_addr();
        let make_hello = |code: Option<&str>| ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "Pixel-Unattended".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: code.map(ToOwned::to_owned),
        };

        // Wrong key must be rejected cleanly with PairingRejected or Handshake("invalid pairing code").
        let bad = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello(Some("WrongKey")),
            QualityProfile::Auto,
        )
        .await;
        assert!(matches!(
            bad,
            Err(TransportError::PairingRejected) | Err(TransportError::Handshake(_))
        ));

        // Persistent access key must succeed even though it does not match the random one-time PIN.
        let (client, _events) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello(Some("MySecretKey-2026")),
            QualityProfile::Auto,
        )
        .await
        .expect("persistent access key must authenticate");
        let ev = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("ev")
            .expect("some");
        assert!(matches!(ev, HostEvent::ClientConnected(ref p) if p.client_name == "Pixel-Unattended"));

        drop(client);
        server.shutdown_nonblocking();
    }
}
