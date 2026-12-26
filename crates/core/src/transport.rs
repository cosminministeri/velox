use std::collections::HashMap;
use std::future::Future;
use std::io::IoSliceMut;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch, Notify, OwnedSemaphorePermit, RwLock, Semaphore};

use crate::abr::{AbrController, QualityProfile};
use crate::fec::{
    encode_fec_video_frame_with_mtu, FecError, FecVideoDecoder, FEC_DATAGRAM_MAGIC,
    FEC_HEADER_LEN, FEC_MAX_FRAME_BYTES,
};
use crate::friends::{derive_security_check_code, derive_velox_id, FriendAccess};
use crate::packetizer::{packetize_frame_with_mtu, AssembledFrame, FrameReassembler};
use crate::protocol::{
    decode_message, decode_message_with_limit, decode_mouse_move_datagram, encode_message,
    encode_message_with_limit, encode_mouse_move_datagram, validate_safe_http_url,
    ClipboardPayload, CodecId, ControlMessage, DeviceCapabilities, DisplayInfo, InputEvent,
    MediaKind, PairingPayload, PlatformKind, ProtocolError, RemoteMediaAction, RemotePowerAction,
    ResolutionRequestMode, INPUT_DATAGRAM_LEN, MAX_CLIPBOARD_MESSAGE_BYTES,
    MAX_CONTROL_MESSAGE_BYTES, MAX_DISCONNECT_REASON_BYTES,
};
use crate::security::{
    build_client_config, build_server_config, constant_time_eq, encode_pairing_uri,
    generate_pairing_code, normalize_fingerprint, HostIdentity, ObservedFingerprint, SecurityError,
};
use crate::stats::SessionStats;
use crate::{MAX_DATAGRAM_PAYLOAD, MAX_FRAME_BYTES, PROTOCOL_VERSION, VIDEO_HEADER_LEN};

const STREAM_TAG_CONTROL: u8 = 0x01;
const STREAM_TAG_INPUT: u8 = 0x02;
const STREAM_TAG_CLIPBOARD: u8 = 0x03;
const STREAM_TAG_VIDEO: u8 = 0x04;
pub const STREAM_TAG_FILE_TRANSFER: u8 = 0x05;

/// Async handler invoked for incoming QUIC bi-streams tagged with [`STREAM_TAG_FILE_TRANSFER`] (`0x05`).
pub type FileSyncStreamHandler = Arc<
    dyn Fn(quinn::SendStream, quinn::RecvStream) -> Pin<Box<dyn Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

const VIDEO_STREAM_HEADER_LEN: usize = 5;
const VIDEO_FRAME_RECORD_HEADER_LEN: usize = 14;
const VIDEO_FRAME_FLAG_KEYFRAME: u8 = 0x01;
const VIDEO_STREAM_OPEN_TIMEOUT: Duration = Duration::from_millis(200);
const VIDEO_FRAME_WRITE_TIMEOUT: Duration = Duration::from_millis(280);
const FEC_DEFAULT_PARITY_PERCENT: u8 = 15;
const FEC_MIN_DATAGRAM_BYTES: usize = FEC_HEADER_LEN + 256;
/// Cap hybrid FEC datagram P-frames at 16 KiB (~15 shards) so unpaced UDP bursts cannot
/// saturate Wi-Fi/4G/Tailscale queues or starve Media-over-QUIC streams.
const FEC_HYBRID_MAX_FRAME_BYTES: usize = 16 * 1024;
const FEC_STREAM_BARRIER_MIN_RTT: Duration = Duration::from_millis(10);
const FEC_STREAM_BARRIER_MAX: Duration = Duration::from_millis(250);
const VIDEO_REORDER_MAX_BUFFERED: usize = 12;
const VIDEO_REORDER_MAX_HOLD: Duration = Duration::from_millis(45);
const VIDEO_REORDER_STREAM_MAX_HOLD: Duration = Duration::from_millis(300);
const VIDEO_REORDER_STREAM_POLL: Duration = Duration::from_millis(5);

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const AUTH_HOOK_TIMEOUT: Duration = Duration::from_secs(30);
const APPROVAL_WAIT_TIMEOUT: Duration = Duration::from_secs(35);
const FRIEND_REQUEST_HOOK_TIMEOUT: Duration = Duration::from_secs(50);
const FRIEND_REQUEST_CLIENT_OPEN_TIMEOUT: Duration = Duration::from_secs(8);
const FRIEND_REQUEST_CLIENT_WAIT_TIMEOUT: Duration = Duration::from_secs(55);
const FRIEND_REQUEST_LIMIT_MAX_PER_WINDOW: usize = 3;
const FRIEND_REQUEST_LIMIT_WINDOW: Duration = Duration::from_secs(600);
const MAX_FRIEND_REQUEST_LIMITER_IPS: usize = 256;
const KEYFRAME_REQ_COOLDOWN: Duration = Duration::from_millis(750);
const STATS_INTERVAL: Duration = Duration::from_secs(1);
const MAX_CONCURRENT_HANDSHAKES: usize = 8;
const MAX_CONCURRENT_FILE_TRANSFER_STREAMS: usize = 4;
const MAX_PENDING_PINGS: usize = 32;
const PAIRING_MAX_FAILURES: u32 = 5;
const PAIRING_LOCKOUT_DURATION: Duration = Duration::from_secs(30);
const PAIRING_GLOBAL_WINDOW: Duration = Duration::from_secs(300);
const PAIRING_GLOBAL_MAX_FAILURES: u32 = 15;
const PAIRING_GLOBAL_LOCKOUT_DURATION: Duration = Duration::from_secs(300);
const PAIRING_STRIKE_RETENTION: Duration = Duration::from_secs(7200);
const PAIRING_INVALID_CODE_DELAY: Duration = Duration::from_millis(150);
const MAX_PAIRING_LIMITER_IPS: usize = 4096;
const MUX_PUNCH_MAGIC: &[u8] = b"VELOX_PUNCH_V1";
const MUX_SIGNALING_RX_CAP: usize = 128;
const MUX_MAX_DRAIN_ITERS: usize = 32;
const PUNCHED_WAN_PEER_TTL: Duration = Duration::from_secs(120);
const MAX_PUNCHED_WAN_PEERS: usize = 64;
const STUN_SERVER_ALLOW_TTL: Duration = Duration::from_secs(12);
const MAX_STUN_SERVERS: usize = 16;
/// DSCP CS4 (`32 << 2 = 0x80`): real-time interactive / multimedia low-latency traffic class.
const DSCP_CS4_TOS: i32 = 0x80;
/// TwinDesk `tdv2` resting-position mouse datagram retransmit schedule (`+8ms`, `+24ms`).
const MOUSE_RETRANSMIT_DELAYS: [Duration; 2] = [
    Duration::from_millis(8),
    Duration::from_millis(24),
];

/// Applies best-effort DSCP CS4 (`0x80` = `32 << 2`) QoS marking via `IP_TOS` (IPv4) and
/// `IPV6_TCLASS` (IPv6) on a `std::net::UdpSocket`. Never fails if the OS denies the option.
fn apply_low_latency_dscp(socket: &std::net::UdpSocket) {
    let dscp_val: i32 = DSCP_CS4_TOS;
    let is_v6 = matches!(socket.local_addr(), Ok(SocketAddr::V6(_)));

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket as _;

        const IPPROTO_IP: i32 = 0;
        const IP_TOS: i32 = 3;
        const IPPROTO_IPV6: i32 = 41;
        const IPV6_TCLASS: i32 = 39;

        #[link(name = "ws2_32")]
        extern "system" {
            fn setsockopt(
                s: usize,
                level: i32,
                optname: i32,
                optval: *const u8,
                optlen: i32,
            ) -> i32;
        }

        let raw = socket.as_raw_socket() as usize;
        let opt_ptr = (&dscp_val as *const i32).cast::<u8>();
        let opt_len = std::mem::size_of::<i32>() as i32;
        unsafe {
            if is_v6 {
                let _ = setsockopt(raw, IPPROTO_IPV6, IPV6_TCLASS, opt_ptr, opt_len);
                let _ = setsockopt(raw, IPPROTO_IP, IP_TOS, opt_ptr, opt_len);
            } else {
                let _ = setsockopt(raw, IPPROTO_IP, IP_TOS, opt_ptr, opt_len);
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::io::AsRawFd as _;

        const IPPROTO_IP: i32 = 0;
        const IP_TOS: i32 = 1;
        const IPPROTO_IPV6: i32 = 41;
        const IPV6_TCLASS: i32 = 67;

        extern "C" {
            fn setsockopt(
                sockfd: i32,
                level: i32,
                optname: i32,
                optval: *const std::ffi::c_void,
                optlen: u32,
            ) -> i32;
        }

        let fd = socket.as_raw_fd();
        let opt_ptr = (&dscp_val as *const i32).cast::<std::ffi::c_void>();
        let opt_len = std::mem::size_of::<i32>() as u32;
        unsafe {
            if is_v6 {
                let _ = setsockopt(fd, IPPROTO_IPV6, IPV6_TCLASS, opt_ptr, opt_len);
                let _ = setsockopt(fd, IPPROTO_IP, IP_TOS, opt_ptr, opt_len);
            } else {
                let _ = setsockopt(fd, IPPROTO_IP, IP_TOS, opt_ptr, opt_len);
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    {
        use std::os::unix::io::AsRawFd as _;

        const IPPROTO_IP: i32 = 0;
        const IP_TOS: i32 = 3;
        const IPPROTO_IPV6: i32 = 41;
        const IPV6_TCLASS: i32 = 36;

        extern "C" {
            fn setsockopt(
                sockfd: i32,
                level: i32,
                optname: i32,
                optval: *const std::ffi::c_void,
                optlen: u32,
            ) -> i32;
        }

        let fd = socket.as_raw_fd();
        let opt_ptr = (&dscp_val as *const i32).cast::<std::ffi::c_void>();
        let opt_len = std::mem::size_of::<i32>() as u32;
        unsafe {
            if is_v6 {
                let _ = setsockopt(fd, IPPROTO_IPV6, IPV6_TCLASS, opt_ptr, opt_len);
                let _ = setsockopt(fd, IPPROTO_IP, IP_TOS, opt_ptr, opt_len);
            } else {
                let _ = setsockopt(fd, IPPROTO_IP, IP_TOS, opt_ptr, opt_len);
            }
        }
    }

    #[cfg(not(any(
        windows,
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd"
    )))]
    {
        let _ = (dscp_val, is_v6);
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingMouseDatagram {
    seq: u64,
    x_norm: u16,
    y_norm: u16,
    sent_at: Instant,
    retransmits_sent: u8,
    unconfirmed: bool,
}

fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => {
            let [s0, s1, s2, s3, s4, s5, s6, s7] = v6.segments();
            if s0 == 0 && s1 == 0 && s2 == 0 && s3 == 0 && s4 == 0 && s5 == 0xFFFF {
                let [a, b] = s6.to_be_bytes();
                let [c, d] = s7.to_be_bytes();
                IpAddr::V4(Ipv4Addr::new(a, b, c, d))
            } else {
                IpAddr::V6(v6)
            }
        }
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

/// Returns `true` iff `ip` belongs to loopback, RFC1918 LAN, link-local, ULA IPv6,
/// or Tailscale CGNAT (`100.64.0.0/10` / `fd7a:115c:a1e0::/48`).
///
/// Any public routable Internet (WAN) address returns `false` and is silently
/// blackholed before QUIC/TLS processing unless `allow_public_wan` is enabled.
pub fn is_trusted_local_or_tailscale_ip(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let is_cgnat = o[0] == 100 && (o[1] & 0xC0) == 0x40; // 100.64.0.0/10 (Tailscale)
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || is_cgnat
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let is_ula = (s[0] & 0xfe00) == 0xfc00; // fc00::/7 (includes Tailscale fd7a:115c:a1e0::/48)
            let is_link_local = (s[0] & 0xffc0) == 0xfe80; // fe80::/10
            v6.is_loopback() || is_ula || is_link_local
        }
    }
}

fn matches_signaling_peer(src: SocketAddr, peer: SocketAddr) -> bool {
    if peer.ip().is_unspecified() {
        src.port() == peer.port()
    } else {
        canonical_ip(src.ip()) == canonical_ip(peer.ip()) && src.port() == peer.port()
    }
}

/// Signals a waiting thread STRICTLY AFTER both underlying OS UDP sockets inside
/// [`VeloxMuxUdpSocket`] have been dropped (placed as the last struct field so Rust's
/// declaration-order drop rules close the FDs first).
#[derive(Debug)]
struct SocketDropSignal(Arc<(Mutex<bool>, Condvar)>);

impl Drop for SocketDropSignal {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        if let Ok(mut dropped) = lock.lock() {
            *dropped = true;
            cvar.notify_all();
        }
    }
}

/// Multiplexes Quinn QUIC traffic with Signaling & UDP hole-punching datagrams on the exact
/// same local UDP port (e.g. `47984`) while delegating all ECN/GSO/GRO/Mio I/O to Quinn's
/// wrapped `TokioRuntime` socket.
///
/// Also enforces a pre-QUIC stealth blackhole filter: when `allow_public_wan` is `false`
/// (default), unsolicited UDP datagrams from public WAN IP addresses are silently dropped
/// with zero response bytes before Quinn/TLS 1.3 ever inspects them.
#[derive(Debug)]
struct VeloxMuxUdpSocket {
    inner: Arc<dyn quinn::AsyncUdpSocket>,
    raw_send_socket: std::net::UdpSocket,
    signaling_peer: Arc<Mutex<Option<SocketAddr>>>,
    allow_public_wan: Arc<AtomicBool>,
    punched_wan_peers: Arc<Mutex<HashMap<IpAddr, Instant>>>,
    stun_servers: Arc<Mutex<HashMap<IpAddr, Instant>>>,
    authenticated_wan_ip: Arc<Mutex<Option<IpAddr>>>,
    wan_dropped_packets: Arc<AtomicU64>,
    raw_rx_tx: mpsc::Sender<(SocketAddr, Vec<u8>)>,
    // MUST remain the final field so its Drop fires strictly after `inner` and `raw_send_socket`.
    _drop_signal: SocketDropSignal,
}

impl VeloxMuxUdpSocket {
    fn allow_punched_wan_peer(&self, ip: IpAddr, now: Instant) {
        let canon = canonical_ip(ip);
        if is_trusted_local_or_tailscale_ip(canon) {
            return;
        }
        if let Ok(mut map) = self.punched_wan_peers.lock() {
            map.retain(|_, exp| *exp > now);
            if map.len() >= MAX_PUNCHED_WAN_PEERS && !map.contains_key(&canon) {
                if let Some(&oldest_ip) = map.iter().min_by_key(|(_, exp)| *exp).map(|(k, _)| k) {
                    map.remove(&oldest_ip);
                }
            }
            map.insert(canon, now + PUNCHED_WAN_PEER_TTL);
        }
    }

    fn is_punched_or_authenticated_wan_ip(&self, ip: IpAddr, now: Instant) -> bool {
        let canon = canonical_ip(ip);
        if self
            .authenticated_wan_ip
            .lock()
            .ok()
            .is_some_and(|g| *g == Some(canon))
        {
            return true;
        }
        if let Ok(mut map) = self.punched_wan_peers.lock() {
            if let Some(&expiry) = map.get(&canon) {
                if now < expiry {
                    return true;
                }
                map.remove(&canon);
            }
        }
        false
    }

    fn register_stun_server(&self, ip: IpAddr, now: Instant) {
        let canon = canonical_ip(ip);
        if let Ok(mut map) = self.stun_servers.lock() {
            map.retain(|_, exp| *exp > now);
            if map.len() >= MAX_STUN_SERVERS && !map.contains_key(&canon) {
                if let Some(&oldest_ip) = map.iter().min_by_key(|(_, exp)| *exp).map(|(k, _)| k) {
                    map.remove(&oldest_ip);
                }
            }
            map.insert(canon, now + STUN_SERVER_ALLOW_TTL);
        }
    }

    fn is_expected_stun_server(&self, ip: IpAddr, now: Instant) -> bool {
        let canon = canonical_ip(ip);
        if let Ok(mut map) = self.stun_servers.lock() {
            if let Some(&expiry) = map.get(&canon) {
                if now < expiry {
                    return true;
                }
                map.remove(&canon);
            }
        }
        false
    }
}

#[derive(Debug)]
struct MuxUdpPoller {
    inner: Pin<Box<dyn quinn::UdpPoller>>,
    // Keeps `VeloxMuxUdpSocket` (and its `SocketDropSignal`) alive until Quinn drops this poller.
    _keepalive: Arc<VeloxMuxUdpSocket>,
}

impl quinn::UdpPoller for MuxUdpPoller {
    fn poll_writable(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        self.inner.as_mut().poll_writable(cx)
    }
}

impl quinn::AsyncUdpSocket for VeloxMuxUdpSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn quinn::UdpPoller>> {
        let inner = self.inner.clone().create_io_poller();
        Box::pin(MuxUdpPoller {
            inner,
            _keepalive: self,
        })
    }

    fn try_send(&self, transmit: &quinn::udp::Transmit<'_>) -> std::io::Result<()> {
        self.inner.try_send(transmit)
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [quinn::udp::RecvMeta],
    ) -> Poll<std::io::Result<usize>> {
        for _ in 0..MUX_MAX_DRAIN_ITERS {
            let count = match self.inner.poll_recv(cx, bufs, meta) {
                Poll::Ready(Ok(n)) => n,
                Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                Poll::Pending => return Poll::Pending,
            };

            let sig_peer = self.signaling_peer.lock().ok().and_then(|g| *g);
            let allow_wan = self.allow_public_wan.load(Ordering::Relaxed);
            let now = Instant::now();
            let mut keep = 0usize;
            let limit = count.min(bufs.len()).min(meta.len());

            for i in 0..limit {
                let pkt_meta = meta[i];
                let pkt_len = pkt_meta.len.min(bufs[i].len());
                let data = &bufs[i][..pkt_len];

                let from_signaling =
                    sig_peer.is_some_and(|peer| matches_signaling_peer(pkt_meta.addr, peer));

                // Live STUN response demux on the shared QUIC UDP socket: strictly accepts ONLY
                // RFC 5389 Binding Success responses (`0x0101` + magic cookie) from an IP we
                // explicitly queried within `STUN_SERVER_ALLOW_TTL` (12s), routing them onto
                // `raw_rx_tx` without ever opening the WAN stealth blackhole for any other packets.
                if crate::nat::is_stun_binding_success(data)
                    && self.is_expected_stun_server(pkt_meta.addr.ip(), now)
                {
                    let stride = pkt_meta.stride;
                    if stride > 0 && pkt_len > stride {
                        for chunk in data.chunks(stride) {
                            if crate::nat::is_stun_binding_success(chunk) {
                                let _ = self.raw_rx_tx.try_send((pkt_meta.addr, chunk.to_vec()));
                            }
                        }
                    } else {
                        let _ = self.raw_rx_tx.try_send((pkt_meta.addr, data.to_vec()));
                    }
                    continue;
                }

                // Pre-QUIC stealth blackhole: silently drop unsolicited public WAN UDP packets
                // (zero reply bytes, zero TLS/QUIC fingerprint) unless public WAN is explicitly
                // enabled OR we actively hole-punched/authenticated that exact peer IP.
                if !from_signaling
                    && !allow_wan
                    && !is_trusted_local_or_tailscale_ip(pkt_meta.addr.ip())
                    && !self.is_punched_or_authenticated_wan_ip(pkt_meta.addr.ip(), now)
                {
                    self.wan_dropped_packets.fetch_add(1, Ordering::Relaxed);
                    continue;
                }

                let is_punch = data.starts_with(MUX_PUNCH_MAGIC);

                if from_signaling || is_punch {
                    let stride = pkt_meta.stride;
                    if stride > 0 && pkt_len > stride {
                        for chunk in data.chunks(stride) {
                            let _ = self.raw_rx_tx.try_send((pkt_meta.addr, chunk.to_vec()));
                        }
                    } else {
                        let _ = self.raw_rx_tx.try_send((pkt_meta.addr, data.to_vec()));
                    }
                } else {
                    if keep != i {
                        bufs.swap(keep, i);
                        meta.swap(keep, i);
                    }
                    keep += 1;
                }
            }

            if keep > 0 {
                return Poll::Ready(Ok(keep));
            }
        }

        // All drained batches contained only signaling/punch/blackholed packets; yield cooperatively.
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.inner.max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.inner.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }
}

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

async fn write_framed_with_limit<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    payload: &[u8],
    max_bytes: usize,
) -> Result<(), TransportError> {
    if payload.len() > max_bytes {
        return Err(TransportError::Protocol(ProtocolError::MessageTooLarge {
            actual: payload.len(),
            max: max_bytes,
        }));
    }
    let len = u32::try_from(payload.len()).map_err(|_| {
        TransportError::Protocol(ProtocolError::MessageTooLarge {
            actual: payload.len(),
            max: max_bytes,
        })
    })?;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(payload).await?;
    Ok(())
}

async fn write_framed<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    payload: &[u8],
) -> Result<(), TransportError> {
    write_framed_with_limit(writer, payload, MAX_CONTROL_MESSAGE_BYTES).await
}

async fn read_framed_with_limit<R: AsyncReadExt + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Vec<u8>, TransportError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > max_bytes {
        return Err(TransportError::Protocol(ProtocolError::MessageTooLarge {
            actual: len,
            max: max_bytes,
        }));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(buf)
}

async fn read_framed<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<Vec<u8>, TransportError> {
    read_framed_with_limit(reader, MAX_CONTROL_MESSAGE_BYTES).await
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

async fn wait_for_newer_gop(
    gop_rx: &mut watch::Receiver<u32>,
    gop_atomic: &AtomicU32,
    my_gop_id: u32,
) {
    if gop_atomic.load(Ordering::Acquire) > my_gop_id || *gop_rx.borrow() > my_gop_id {
        return;
    }
    loop {
        match gop_rx.changed().await {
            Ok(()) => {
                if gop_atomic.load(Ordering::Acquire) > my_gop_id || *gop_rx.borrow() > my_gop_id {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

fn next_non_zero_gop_id(counter: &AtomicU32) -> u32 {
    loop {
        let id = counter.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

fn request_keyframe_throttled(
    gop_atomic: &AtomicU32,
    gop_id: u32,
    last_idr: &Mutex<Option<Instant>>,
    ctrl: &mpsc::Sender<ControlMessage>,
) {
    if gop_atomic.load(Ordering::Acquire) != gop_id {
        return;
    }
    let should_req = last_idr.lock().ok().is_some_and(|mut guard| {
        let allow = guard.is_none_or(|prev| prev.elapsed() >= KEYFRAME_REQ_COOLDOWN);
        if allow {
            *guard = Some(Instant::now());
        }
        allow
    });
    if should_req {
        let _ = ctrl.try_send(ControlMessage::RequestKeyframe);
    }
}

fn request_keyframe_throttled_unconditional(
    last_idr: &Mutex<Option<Instant>>,
    ctrl: &mpsc::Sender<ControlMessage>,
) {
    let should_req = last_idr.lock().ok().is_some_and(|mut guard| {
        let allow = guard.is_none_or(|prev| prev.elapsed() >= KEYFRAME_REQ_COOLDOWN);
        if allow {
            *guard = Some(Instant::now());
        }
        allow
    });
    if should_req {
        let _ = ctrl.try_send(ControlMessage::RequestKeyframe);
    }
}

#[derive(Debug)]
struct ReorderOutcome {
    ready: Vec<AssembledFrame>,
    dropped: u32,
    request_keyframe: bool,
}

struct InFlightStreamFrameGuard {
    slot: Arc<Mutex<Option<(u32, u32)>>>,
    gop_id: u32,
    frame_id: u32,
}

impl InFlightStreamFrameGuard {
    fn enter(slot: Arc<Mutex<Option<(u32, u32)>>>, gop_id: u32, frame_id: u32) -> Self {
        if let Ok(mut guard) = slot.lock() {
            if guard.is_none_or(|(cur_gop, _)| gop_id >= cur_gop) {
                *guard = Some((gop_id, frame_id));
            }
        }
        Self {
            slot,
            gop_id,
            frame_id,
        }
    }
}

impl Drop for InFlightStreamFrameGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.lock() {
            if *guard == Some((self.gop_id, self.frame_id)) {
                *guard = None;
            }
        }
    }
}

/// Anti-artifact micro-reorder buffer unifying MoQ Uni-Stream IDR/large frames with
/// zero-RTT FEC Datagram P-frames so frames always reach the decoder in monotonic `frame_id` order.
#[derive(Default)]
struct VideoReorderBuffer {
    last_delivered_frame_id: Option<u32>,
    buffered: HashMap<u32, (AssembledFrame, Instant)>,
    defer_until: Option<Instant>,
}

impl VideoReorderBuffer {
    fn drain_consecutive(&mut self, ready: &mut Vec<AssembledFrame>) {
        while let Some(last) = self.last_delivered_frame_id {
            let next_id = last.wrapping_add(1);
            if let Some((next_frame, _)) = self.buffered.remove(&next_id) {
                self.last_delivered_frame_id = Some(next_frame.frame_id);
                ready.push(next_frame);
            } else {
                break;
            }
        }
        if self.buffered.is_empty() {
            self.defer_until = None;
        }
    }

    fn push(&mut self, frame: AssembledFrame, now: Instant) -> ReorderOutcome {
        let mut outcome = ReorderOutcome {
            ready: Vec::new(),
            dropped: 0,
            request_keyframe: false,
        };

        let Some(last) = self.last_delivered_frame_id else {
            if frame.is_keyframe {
                let idr_id = frame.frame_id;
                // Drop any obsolete P-frames buffered before or at the initial IDR.
                self.buffered
                    .retain(|&id, _| (id.wrapping_sub(idr_id) as i32) > 0);
                self.last_delivered_frame_id = Some(idr_id);
                self.defer_until = None;
                outcome.ready.push(frame);
                self.drain_consecutive(&mut outcome.ready);
            } else {
                self.buffered.entry(frame.frame_id).or_insert((frame, now));
                if self.buffered.len() > VIDEO_REORDER_MAX_BUFFERED {
                    outcome.dropped = outcome.dropped.saturating_add(self.buffered.len() as u32);
                    self.buffered.clear();
                    self.defer_until = None;
                    outcome.request_keyframe = true;
                }
            }
            return outcome;
        };

        let diff = frame.frame_id.wrapping_sub(last) as i32;
        if diff <= 0 {
            // Allow stream counter reset on a fresh keyframe; ignore late duplicates otherwise.
            if frame.is_keyframe && diff <= -1000 {
                self.buffered.clear();
                self.defer_until = None;
                self.last_delivered_frame_id = Some(frame.frame_id);
                outcome.ready.push(frame);
            }
            return outcome;
        }

        if diff == 1 {
            self.last_delivered_frame_id = Some(frame.frame_id);
            self.defer_until = None;
            outcome.ready.push(frame);
            self.drain_consecutive(&mut outcome.ready);
            return outcome;
        }

        if frame.is_keyframe {
            // A newer IDR cleanly supersedes any older missing/buffered P-frames from the prior GOP.
            let idr_id = frame.frame_id;
            let mut obsolete = 0u32;
            self.buffered.retain(|&id, _| {
                let keep = (id.wrapping_sub(idr_id) as i32) > 0;
                if !keep {
                    obsolete = obsolete.saturating_add(1);
                }
                keep
            });
            outcome.dropped = outcome.dropped.saturating_add(obsolete);
            self.last_delivered_frame_id = Some(idr_id);
            self.defer_until = None;
            outcome.ready.push(frame);
            self.drain_consecutive(&mut outcome.ready);
            return outcome;
        }

        if diff > 1000 {
            outcome.dropped = outcome
                .dropped
                .saturating_add(self.buffered.len() as u32 + 1);
            self.buffered.clear();
            self.defer_until = None;
            outcome.request_keyframe = true;
            return outcome;
        }

        self.buffered.entry(frame.frame_id).or_insert((frame, now));
        if self.buffered.len() > VIDEO_REORDER_MAX_BUFFERED {
            outcome.dropped = outcome.dropped.saturating_add(self.buffered.len() as u32);
            self.buffered.clear();
            self.defer_until = None;
            outcome.request_keyframe = true;
        }
        outcome
    }

    fn next_deadline(&self) -> Option<Instant> {
        let base = self
            .buffered
            .values()
            .map(|(_, arrived)| *arrived + VIDEO_REORDER_MAX_HOLD)
            .min()?;
        Some(match self.defer_until {
            Some(defer) if defer > base => defer,
            _ => base,
        })
    }

    fn flush_expired(
        &mut self,
        now: Instant,
        in_flight_stream_frame: Option<u32>,
    ) -> ReorderOutcome {
        let Some(oldest_arrived) = self.buffered.values().map(|(_, arrived)| *arrived).min() else {
            self.defer_until = None;
            return ReorderOutcome {
                ready: Vec::new(),
                dropped: 0,
                request_keyframe: false,
            };
        };
        let age = now.saturating_duration_since(oldest_arrived);
        if age < VIDEO_REORDER_MAX_HOLD {
            return ReorderOutcome {
                ready: Vec::new(),
                dropped: 0,
                request_keyframe: false,
            };
        }

        // If the exact expected preceding frame (e.g. a large IDR or >48 KiB P-frame) is
        // actively streaming in over a reliable MoQ Uni-Stream, avoid prematurely dropping
        // out-of-order FEC P-frames up to `VIDEO_REORDER_STREAM_MAX_HOLD`.
        if age < VIDEO_REORDER_STREAM_MAX_HOLD {
            if let Some(stream_id) = in_flight_stream_frame {
                let blocking_in_flight = match self.last_delivered_frame_id {
                    Some(last) => stream_id == last.wrapping_add(1),
                    None => self
                        .buffered
                        .keys()
                        .any(|&id| (id.wrapping_sub(stream_id) as i32) > 0),
                };
                if blocking_in_flight {
                    self.defer_until = Some(now + VIDEO_REORDER_STREAM_POLL);
                    return ReorderOutcome {
                        ready: Vec::new(),
                        dropped: 0,
                        request_keyframe: false,
                    };
                }
            }
        }

        let dropped = self.buffered.len() as u32;
        self.buffered.clear();
        self.defer_until = None;
        ReorderOutcome {
            ready: Vec::new(),
            dropped,
            request_keyframe: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PairingFailureState {
    consecutive_failures: u32,
    lockout_strikes: u32,
    locked_until: Option<Instant>,
    kicked_by_host: bool,
    last_attempt: Instant,
}

#[derive(Debug, Default)]
struct PairingRateLimiter {
    entries: HashMap<IpAddr, PairingFailureState>,
    global_window_start: Option<Instant>,
    global_failures: u32,
    global_locked_until: Option<Instant>,
}

impl PairingRateLimiter {
    fn lockout_duration_for_strike(strike: u32) -> Duration {
        match strike {
            0 | 1 => PAIRING_LOCKOUT_DURATION, // 30s
            2 => Duration::from_secs(120),     // 2m
            3 => Duration::from_secs(600),     // 10m
            4 => Duration::from_secs(1800),    // 30m
            _ => Duration::from_secs(3600),    // 60m
        }
    }

    fn prune(&mut self, now: Instant) {
        let stale_window = PAIRING_LOCKOUT_DURATION * 4;
        self.entries.retain(|_, state| {
            if let Some(until) = state.locked_until {
                if now < until {
                    return true;
                }
            }
            let retention = if state.lockout_strikes > 0 {
                PAIRING_STRIKE_RETENTION
            } else {
                stale_window
            };
            now.saturating_duration_since(state.last_attempt) < retention
        });
    }

    fn lockout_reason(&mut self, ip: IpAddr, now: Instant) -> Option<&'static str> {
        if let Some(until) = self.global_locked_until {
            if now < until {
                return Some("too many failed pairing attempts");
            }
            self.global_locked_until = None;
            self.global_failures = 0;
            self.global_window_start = None;
        }
        let ip = canonical_ip(ip);
        if let Some(state) = self.entries.get_mut(&ip) {
            if let Some(until) = state.locked_until {
                if now < until {
                    return Some(if state.kicked_by_host {
                        "Espulso temporaneamente dall'host"
                    } else {
                        "too many failed pairing attempts"
                    });
                }
                // Lockout expired: reset attempt counter but keep `lockout_strikes` so
                // repeated brute-force waves escalate exponentially.
                state.consecutive_failures = 0;
                state.locked_until = None;
                state.kicked_by_host = false;
            }
        }
        None
    }

    fn is_locked_out(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.lockout_reason(ip, now).is_some()
    }

    fn ensure_capacity(&mut self, ip: IpAddr, now: Instant) {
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
    }

    fn block_ip_for(&mut self, ip: IpAddr, duration: Duration, now: Instant) {
        if duration.is_zero() {
            return;
        }
        // Cap host kick-block duration to 24 hours and use checked arithmetic to avoid Instant overflow.
        let clamped = duration.min(Duration::from_secs(86_400));
        let Some(target) = now.checked_add(clamped) else {
            return;
        };
        let ip = canonical_ip(ip);
        self.ensure_capacity(ip, now);
        let state = self.entries.entry(ip).or_insert(PairingFailureState {
            consecutive_failures: 0,
            lockout_strikes: 0,
            locked_until: None,
            kicked_by_host: false,
            last_attempt: now,
        });
        state.last_attempt = now;
        if state.locked_until.is_none_or(|cur| target > cur) {
            state.locked_until = Some(target);
        }
        state.kicked_by_host = true;
    }

    fn record_failure(&mut self, ip: IpAddr, now: Instant) -> Duration {
        // Global anti-botnet sliding window across all source IPs.
        let window_expired = self
            .global_window_start
            .is_none_or(|start| now.saturating_duration_since(start) >= PAIRING_GLOBAL_WINDOW);
        if window_expired {
            self.global_window_start = Some(now);
            self.global_failures = 0;
        }
        self.global_failures = self.global_failures.saturating_add(1);
        let mut applied_lockout = Duration::ZERO;
        if self.global_failures >= PAIRING_GLOBAL_MAX_FAILURES {
            self.global_locked_until = Some(now + PAIRING_GLOBAL_LOCKOUT_DURATION);
            applied_lockout = PAIRING_GLOBAL_LOCKOUT_DURATION;
        }

        let ip = canonical_ip(ip);
        self.ensure_capacity(ip, now);
        let state = self.entries.entry(ip).or_insert(PairingFailureState {
            consecutive_failures: 0,
            lockout_strikes: 0,
            locked_until: None,
            kicked_by_host: false,
            last_attempt: now,
        });
        state.last_attempt = now;
        if state.locked_until.is_some_and(|until| now >= until) {
            state.consecutive_failures = 0;
            state.locked_until = None;
            state.kicked_by_host = false;
        }
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        if state.consecutive_failures >= PAIRING_MAX_FAILURES {
            state.lockout_strikes = state.lockout_strikes.saturating_add(1);
            state.consecutive_failures = 0;
            let dur = Self::lockout_duration_for_strike(state.lockout_strikes);
            state.locked_until = Some(now + dur);
            state.kicked_by_host = false;
            if dur > applied_lockout {
                applied_lockout = dur;
            }
        }
        applied_lockout
    }

    fn record_success(&mut self, ip: IpAddr) {
        self.entries.remove(&canonical_ip(ip));
    }
}

struct ActiveVideoStream {
    gop_id: u32,
    send: quinn::SendStream,
}

#[derive(Clone)]
struct ActiveClient {
    conn: quinn::Connection,
    client_name: String,
    control_tx: mpsc::Sender<ControlMessage>,
    clipboard_tx: mpsc::Sender<ClipboardPayload>,
    video_stream: Arc<tokio::sync::Mutex<Option<ActiveVideoStream>>>,
    next_gop_id: Arc<AtomicU32>,
    has_active_gop: Arc<AtomicBool>,
    last_stream_frame_at: Arc<Mutex<Option<Instant>>>,
    supports_fec: Arc<AtomicBool>,
    input_allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostAuthDecision {
    AllowFullControl,
    AllowViewOnly,
    Deny(String),
}

#[derive(Debug, Clone)]
pub struct IncomingAuthRequest {
    pub remote_addr: SocketAddr,
    pub client_name: String,
    pub client_platform: PlatformKind,
    pub provided_code: String,
}

pub type HostAuthHook = Arc<dyn Fn(IncomingAuthRequest) -> HostAuthDecision + Send + Sync>;

#[derive(Debug, Default)]
struct FriendRequestLimiter {
    entries: HashMap<IpAddr, Vec<Instant>>,
}

impl FriendRequestLimiter {
    fn prune(&mut self, now: Instant) {
        self.entries.retain(|_, timestamps| {
            timestamps.retain(|&ts| now.saturating_duration_since(ts) < FRIEND_REQUEST_LIMIT_WINDOW);
            !timestamps.is_empty()
        });
    }

    fn check_and_record(&mut self, ip: IpAddr, now: Instant) -> bool {
        let ip = canonical_ip(ip);
        if !self.entries.contains_key(&ip) && self.entries.len() >= MAX_FRIEND_REQUEST_LIMITER_IPS {
            self.prune(now);
            if self.entries.len() >= MAX_FRIEND_REQUEST_LIMITER_IPS {
                return false;
            }
        }
        let timestamps = self.entries.entry(ip).or_default();
        timestamps.retain(|&ts| now.saturating_duration_since(ts) < FRIEND_REQUEST_LIMIT_WINDOW);
        if timestamps.len() >= FRIEND_REQUEST_LIMIT_MAX_PER_WINDOW {
            return false;
        }
        timestamps.push(now);
        true
    }
}

struct FriendRequestBusyGuard {
    flag: Arc<AtomicBool>,
}

impl FriendRequestBusyGuard {
    fn try_acquire(flag: Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self { flag })
    }
}

impl Drop for FriendRequestBusyGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone)]
pub struct IncomingFriendRequest {
    pub remote_addr: SocketAddr,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FriendRequestDecision {
    Accept {
        access: FriendAccess,
        host_tag: String,
        host_velox_id: String,
        host_name: String,
        host_os: String,
        granted_secret: String,
    },
    Reject(String),
}

pub type HostFriendRequestHook =
    Arc<dyn Fn(IncomingFriendRequest) -> FriendRequestDecision + Send + Sync>;

#[derive(Debug, Clone)]
pub struct OutgoingFriendRequest {
    pub from_tag: String,
    pub from_velox_id: String,
    pub from_name: String,
    pub from_os: String,
    pub from_port: u16,
    pub from_lan_ip: Option<String>,
    pub from_tailscale_ip: Option<String>,
    pub from_cert_sha256: String,
    pub proposed_secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendRequestReply {
    pub accepted: bool,
    pub access: Option<FriendAccess>,
    pub host_tag: String,
    pub host_velox_id: String,
    pub host_name: String,
    pub host_os: String,
    pub host_cert_sha256: String,
    pub host_security_code: String,
    pub granted_secret: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityAuditKind {
    AuthAllowed,
    AuthDenied,
    RateLimited,
    LoopbackRejected,
    ClientKicked,
    FriendRequest,
}

#[derive(Debug, Clone)]
pub struct SecurityAuditEvent {
    pub kind: SecurityAuditKind,
    pub remote_addr: SocketAddr,
    pub client_name: String,
    pub method: String,
    pub detail: String,
}

pub type SecurityAuditCallback = Arc<dyn Fn(SecurityAuditEvent) + Send + Sync>;

fn emit_security_audit(
    shared: &HostSharedState,
    kind: SecurityAuditKind,
    remote_addr: SocketAddr,
    client_name: impl Into<String>,
    method: impl Into<String>,
    detail: impl Into<String>,
) {
    let cb = shared.security_audit.lock().ok().and_then(|g| g.clone());
    if let Some(cb) = cb {
        cb(SecurityAuditEvent {
            kind,
            remote_addr,
            client_name: client_name.into(),
            method: method.into(),
            detail: detail.into(),
        });
    }
}

fn sanitize_disconnect_reason(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_DISCONNECT_REASON_BYTES {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "access denied".to_owned()
    } else {
        out
    }
}

#[derive(Clone)]
struct HostSharedState {
    host_cfg: HostSessionConfig,
    host_cert_sha256: String,
    expected_pairing_code: String,
    persistent_access_key: Arc<Mutex<Option<String>>>,
    auth_hook: Arc<Mutex<Option<HostAuthHook>>>,
    friend_request_hook: Arc<Mutex<Option<HostFriendRequestHook>>>,
    security_audit: Arc<Mutex<Option<SecurityAuditCallback>>>,
    file_sync_handler: Arc<Mutex<Option<FileSyncStreamHandler>>>,
    file_transfer_sem: Arc<Semaphore>,
    reject_loopback_clients: Arc<AtomicBool>,
    friend_inbox_only: Arc<AtomicBool>,
    accepting_connections: Arc<AtomicBool>,
    active_client: Arc<RwLock<Option<ActiveClient>>>,
    active_client_fec: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    authenticated_wan_ip: Arc<Mutex<Option<IpAddr>>>,
    pairing_limiter: Arc<Mutex<PairingRateLimiter>>,
    friend_request_limiter: Arc<Mutex<FriendRequestLimiter>>,
    friend_request_prompt_busy: Arc<AtomicBool>,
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
    pub view_only: bool,
}

#[derive(Debug, Clone)]
pub enum HostEvent {
    ClientConnected(ConnectedPeerInfo),
    Input(InputEvent),
    KeyframeRequested,
    BitrateHint { target_kbps: u32 },
    ClipboardReceived(ClipboardPayload),
    ClientDisconnected { reason: String },
    SwitchDisplayRequested(u8),
    ResolutionModeRequested(ResolutionRequestMode),
    AudioMuteChanged(bool),
    PowerAction(RemotePowerAction),
    SetHostVolume { level_percent: u8, muted: bool },
    MediaAction(RemoteMediaAction),
    OpenUrl(String),
    SessionModeChanged { kvm_only: bool },
}

/// Bounded receiver for raw signaling / UDP hole-punching datagrams demultiplexed off the QUIC host socket.
pub type SignalingDatagramRx = mpsc::Receiver<(SocketAddr, Vec<u8>)>;

/// Native QUIC server hosted by Windows PC (`velox-host`) or Android phone (`Share Phone`).
pub struct QuicHostServer {
    endpoint: quinn::Endpoint,
    mux_socket: Arc<VeloxMuxUdpSocket>,
    signaling_peer: Arc<Mutex<Option<SocketAddr>>>,
    signaling_rx: Mutex<Option<SignalingDatagramRx>>,
    local_addr: SocketAddr,
    cert_sha256: String,
    pairing_code: String,
    persistent_access_key: Arc<Mutex<Option<String>>>,
    auth_hook: Arc<Mutex<Option<HostAuthHook>>>,
    friend_request_hook: Arc<Mutex<Option<HostFriendRequestHook>>>,
    security_audit: Arc<Mutex<Option<SecurityAuditCallback>>>,
    file_sync_handler: Arc<Mutex<Option<FileSyncStreamHandler>>>,
    reject_loopback_clients: Arc<AtomicBool>,
    friend_inbox_only: Arc<AtomicBool>,
    accepting_connections: Arc<AtomicBool>,
    fec_enabled: Arc<AtomicBool>,
    socket_dropped: Arc<(Mutex<bool>, Condvar)>,
    active_client: Arc<RwLock<Option<ActiveClient>>>,
    active_client_fec: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    pairing_limiter: Arc<Mutex<PairingRateLimiter>>,
    event_tx: mpsc::Sender<HostEvent>,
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
        let std_sock = std::net::UdpSocket::bind(bind_addr)?;
        Self::bind_std_socket(std_sock, identity, host_cfg, false, None)
    }

    /// Binds a minimal, fail-closed QUIC Friend-Inbox-Only listener that handles encrypted
    /// `ControlMessage::FriendRequest` handshakes while unconditionally rejecting EVERY
    /// `ControlMessage::Hello` remote desktop session before checking PINs, personal keys,
    /// or friend grants.
    pub fn bind_friend_inbox(
        bind_addr: SocketAddr,
        identity: HostIdentity,
        host_platform: PlatformKind,
        friend_request_hook: HostFriendRequestHook,
    ) -> Result<Self, TransportError> {
        let std_sock = std::net::UdpSocket::bind(bind_addr)?;
        let cfg = HostSessionConfig {
            host_platform,
            capabilities: DeviceCapabilities {
                supports_touch: false,
                supports_mouse_keyboard: false,
                supports_clipboard: false,
            },
            default_codec: CodecId::H264,
            width: 320,
            height: 320,
            fps: 15,
            require_pairing_code: true,
        };
        let (server, _unused_events) =
            Self::bind_std_socket(std_sock, identity, cfg, true, Some(friend_request_hook))?;
        Ok(server)
    }

    /// Binds the QUIC server onto a pre-bound `std::net::UdpSocket` (e.g. after STUN /
    /// UDP hole-punching on the same local port), with automatic QUIC + Signaling muxing.
    pub async fn bind_with_socket(
        socket: std::net::UdpSocket,
        identity: HostIdentity,
        host_cfg: HostSessionConfig,
    ) -> Result<(Self, mpsc::Receiver<HostEvent>), TransportError> {
        Self::bind_std_socket(socket, identity, host_cfg, false, None)
    }

    fn bind_std_socket(
        socket: std::net::UdpSocket,
        identity: HostIdentity,
        host_cfg: HostSessionConfig,
        friend_inbox_only: bool,
        initial_friend_hook: Option<HostFriendRequestHook>,
    ) -> Result<(Self, mpsc::Receiver<HostEvent>), TransportError> {
        let server_cfg = build_server_config(&identity)?;
        let _ = socket.set_read_timeout(None);
        apply_low_latency_dscp(&socket);
        socket.set_nonblocking(true)?;
        let raw_send_socket = socket.try_clone()?;
        let runtime: Arc<dyn quinn::Runtime> = Arc::new(quinn::TokioRuntime);
        let inner = runtime.wrap_udp_socket(socket)?;
        let signaling_peer: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
        let allow_public_wan = Arc::new(AtomicBool::new(false));
        let punched_wan_peers: Arc<Mutex<HashMap<IpAddr, Instant>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let stun_servers: Arc<Mutex<HashMap<IpAddr, Instant>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let authenticated_wan_ip: Arc<Mutex<Option<IpAddr>>> = Arc::new(Mutex::new(None));
        let wan_dropped_packets = Arc::new(AtomicU64::new(0));
        let socket_dropped = Arc::new((Mutex::new(false), Condvar::new()));
        let (raw_rx_tx, raw_rx_rx) = mpsc::channel::<(SocketAddr, Vec<u8>)>(MUX_SIGNALING_RX_CAP);
        let mux_socket = Arc::new(VeloxMuxUdpSocket {
            inner,
            raw_send_socket,
            signaling_peer: Arc::clone(&signaling_peer),
            allow_public_wan,
            punched_wan_peers,
            stun_servers,
            authenticated_wan_ip,
            wan_dropped_packets,
            raw_rx_tx,
            _drop_signal: SocketDropSignal(Arc::clone(&socket_dropped)),
        });
        let abstract_socket: Arc<dyn quinn::AsyncUdpSocket> = mux_socket.clone();
        let endpoint = quinn::Endpoint::new_with_abstract_socket(
            quinn::EndpointConfig::default(),
            Some(server_cfg),
            abstract_socket,
            runtime,
        )?;
        Self::from_endpoint(
            endpoint,
            identity.cert_sha256,
            host_cfg,
            mux_socket,
            signaling_peer,
            raw_rx_rx,
            socket_dropped,
            friend_inbox_only,
            initial_friend_hook,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_endpoint(
        endpoint: quinn::Endpoint,
        cert_sha256: String,
        host_cfg: HostSessionConfig,
        mux_socket: Arc<VeloxMuxUdpSocket>,
        signaling_peer: Arc<Mutex<Option<SocketAddr>>>,
        raw_rx_rx: mpsc::Receiver<(SocketAddr, Vec<u8>)>,
        socket_dropped: Arc<(Mutex<bool>, Condvar)>,
        friend_inbox_only_initial: bool,
        initial_friend_hook: Option<HostFriendRequestHook>,
    ) -> Result<(Self, mpsc::Receiver<HostEvent>), TransportError> {
        let local_addr = endpoint.local_addr()?;
        let pairing_code = generate_pairing_code()?;
        let runtime_handle = tokio::runtime::Handle::current();

        let active_client: Arc<RwLock<Option<ActiveClient>>> = Arc::new(RwLock::new(None));
        let active_client_fec: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
        let persistent_access_key: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let auth_hook: Arc<Mutex<Option<HostAuthHook>>> = Arc::new(Mutex::new(None));
        let friend_request_hook: Arc<Mutex<Option<HostFriendRequestHook>>> =
            Arc::new(Mutex::new(initial_friend_hook));
        let security_audit: Arc<Mutex<Option<SecurityAuditCallback>>> = Arc::new(Mutex::new(None));
        let file_sync_handler: Arc<Mutex<Option<FileSyncStreamHandler>>> =
            Arc::new(Mutex::new(None));
        let file_transfer_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_FILE_TRANSFER_STREAMS));
        let reject_loopback_clients = Arc::new(AtomicBool::new(false));
        let friend_inbox_only = Arc::new(AtomicBool::new(friend_inbox_only_initial));
        let accepting_connections = Arc::new(AtomicBool::new(true));
        let fec_enabled = Arc::new(AtomicBool::new(false));
        let pairing_limiter = Arc::new(Mutex::new(PairingRateLimiter::default()));
        let friend_request_limiter = Arc::new(Mutex::new(FriendRequestLimiter::default()));
        let friend_request_prompt_busy = Arc::new(AtomicBool::new(false));
        let handshake_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_HANDSHAKES));
        let (event_tx, event_rx) = mpsc::channel::<HostEvent>(512);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let pairing_limiter_for_server = Arc::clone(&pairing_limiter);
        let event_tx_for_server = event_tx.clone();
        let ep_clone = endpoint.clone();
        let shared = HostSharedState {
            host_cfg,
            host_cert_sha256: cert_sha256.clone(),
            expected_pairing_code: pairing_code.clone(),
            persistent_access_key: Arc::clone(&persistent_access_key),
            auth_hook: Arc::clone(&auth_hook),
            friend_request_hook: Arc::clone(&friend_request_hook),
            security_audit: Arc::clone(&security_audit),
            file_sync_handler: Arc::clone(&file_sync_handler),
            file_transfer_sem,
            reject_loopback_clients: Arc::clone(&reject_loopback_clients),
            friend_inbox_only: Arc::clone(&friend_inbox_only),
            accepting_connections: Arc::clone(&accepting_connections),
            active_client: Arc::clone(&active_client),
            active_client_fec: Arc::clone(&active_client_fec),
            authenticated_wan_ip: Arc::clone(&mux_socket.authenticated_wan_ip),
            pairing_limiter,
            friend_request_limiter,
            friend_request_prompt_busy,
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
                        if shared.reject_loopback_clients.load(Ordering::Relaxed)
                            && canonical_ip(connecting.remote_address().ip()).is_loopback()
                        {
                            let remote_addr = connecting.remote_address();
                            tracing::warn!(
                                remote = %remote_addr,
                                "dropping loopback QUIC connection while running as privileged SYSTEM service"
                            );
                            emit_security_audit(
                                &shared,
                                SecurityAuditKind::LoopbackRejected,
                                remote_addr,
                                "-",
                                "loopback",
                                "rejected while running as SYSTEM service",
                            );
                            drop(connecting);
                            continue;
                        }
                        // Enforce pairing / host-kick IP bans unconditionally (even when
                        // `require_pairing_code == false`, so `Kick & Block` always holds).
                        {
                            let remote_addr = connecting.remote_address();
                            let remote_ip = remote_addr.ip();
                            let lockout_msg = shared
                                .pairing_limiter
                                .lock()
                                .ok()
                                .and_then(|mut lim| lim.lockout_reason(remote_ip, Instant::now()));
                            if let Some(reason_msg) = lockout_msg {
                                tracing::warn!(
                                    remote = %remote_addr,
                                    reason = reason_msg,
                                    "dropping incoming QUIC connection from locked/kicked IP"
                                );
                                emit_security_audit(
                                    &shared,
                                    SecurityAuditKind::RateLimited,
                                    remote_addr,
                                    "-",
                                    "pre_accept",
                                    reason_msg,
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
                mux_socket,
                signaling_peer,
                signaling_rx: Mutex::new(Some(raw_rx_rx)),
                local_addr,
                cert_sha256,
                pairing_code,
                persistent_access_key,
                auth_hook,
                friend_request_hook,
                security_audit,
                file_sync_handler,
                reject_loopback_clients,
                friend_inbox_only,
                accepting_connections,
                fec_enabled,
                socket_dropped,
                active_client,
                active_client_fec,
                pairing_limiter: pairing_limiter_for_server,
                event_tx: event_tx_for_server,
                shutdown_tx,
                runtime_handle,
            },
            event_rx,
        ))
    }

    /// Returns `true` when this server was bound via [`Self::bind_friend_inbox`] and
    /// unconditionally rejects all streaming sessions.
    pub fn is_friend_inbox_only(&self) -> bool {
        self.friend_inbox_only.load(Ordering::Acquire)
    }

    /// Toggles whether this host accepts new incoming streaming (`Hello`) and pairing
    /// (`FriendRequest`) connections. Defaults to `true`.
    pub fn set_accepting_connections(&self, accepting: bool) {
        self.accepting_connections
            .store(accepting, Ordering::Release);
    }

    /// Returns `true` when this host is currently accepting new incoming connections.
    pub fn is_accepting_connections(&self) -> bool {
        self.accepting_connections.load(Ordering::Acquire)
    }

    /// Returns `true` when `ip` is currently rate-limited, kicked-and-blocked, or covered by
    /// the global distributed-brute-force lockout.
    pub fn is_ip_locked_out(&self, ip: IpAddr) -> bool {
        match self.pairing_limiter.lock() {
            Ok(mut lim) => lim.is_locked_out(ip, Instant::now()),
            Err(_) => true,
        }
    }

    /// Returns a signal notified strictly AFTER the underlying OS UDP socket has been closed
    /// once this server and its Quinn driver drop.
    pub fn socket_drop_signal(&self) -> Arc<(Mutex<bool>, Condvar)> {
        Arc::clone(&self.socket_dropped)
    }

    /// Blocks up to `timeout` waiting for a [`Self::socket_drop_signal`] to fire.
    pub fn wait_for_socket_drop(signal: &(Mutex<bool>, Condvar), timeout: Duration) -> bool {
        let (lock, cvar) = signal;
        let Ok(mut guard) = lock.lock() else {
            return false;
        };
        if *guard {
            return true;
        }
        let deadline = Instant::now() + timeout;
        while !*guard {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            match cvar.wait_timeout(guard, rem) {
                Ok((g, _)) => guard = g,
                Err(_) => return false,
            }
        }
        true
    }

    /// Configures the signaling server endpoint whose inbound UDP datagrams are demultiplexed
    /// out of Quinn onto [`Self::take_signaling_rx`] on the exact same QUIC UDP port.
    pub fn set_signaling_peer(&self, peer: Option<SocketAddr>) {
        if let Ok(mut guard) = self.signaling_peer.lock() {
            *guard = peer;
        }
    }

    /// Sends a raw UDP datagram (e.g. Signaling `Register` or `VELOX_PUNCH_V1` hole-punch)
    /// directly from this host's bound QUIC UDP socket so the NAT mapping matches port 47984.
    ///
    /// When sending an outbound `VELOX_PUNCH_V1` datagram to a public WAN peer, temporarily
    /// allowlists ONLY that peer IP for `PUNCHED_WAN_PEER_TTL` so authorized signaling P2P
    /// hole-punching works while all other public Internet traffic stays blackholed.
    pub fn send_raw_udp(&self, target: SocketAddr, data: &[u8]) -> Result<(), TransportError> {
        if target.port() == 0 {
            return Err(TransportError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "target UDP port must be non-zero",
            )));
        }
        if data.starts_with(MUX_PUNCH_MAGIC) {
            if !self.accepting_connections.load(Ordering::Acquire) {
                return Ok(());
            }
            // Never hole-punch or re-allowlist a WAN IP that is currently locked out or kicked-and-blocked.
            let blocked = self
                .pairing_limiter
                .lock()
                .ok()
                .is_some_and(|mut lim| lim.is_locked_out(target.ip(), Instant::now()));
            if blocked {
                return Ok(());
            }
            self.mux_socket
                .allow_punched_wan_peer(target.ip(), Instant::now());
        } else if crate::nat::is_stun_binding_request(data) {
            self.mux_socket
                .register_stun_server(target.ip(), Instant::now());
        }
        for attempt in 0..4 {
            match self.mux_socket.raw_send_socket.send_to(data, target) {
                Ok(_) => return Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock && attempt < 3 => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(err) => return Err(TransportError::Io(err)),
            }
        }
        Err(TransportError::Io(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "raw UDP send timed out on WouldBlock",
        )))
    }

    /// Takes the receiver for demultiplexed signaling / hole-punch UDP datagrams received on
    /// this host's QUIC UDP socket. Returns `None` if already taken.
    pub fn take_signaling_rx(&self) -> Option<mpsc::Receiver<(SocketAddr, Vec<u8>)>> {
        self.signaling_rx.lock().ok().and_then(|mut g| g.take())
    }

    /// Discovers this live host's public NAT-mapped `SocketAddr` using RFC 5389 STUN directly
    /// over its active QUIC UDP socket (demultiplexed through `rx` obtained from
    /// [`Self::take_signaling_rx`]), without interrupting active QUIC traffic or disabling the
    /// WAN stealth blackhole.
    pub async fn discover_live_stun_endpoint_with_rx(
        &self,
        rx: &mut mpsc::Receiver<(SocketAddr, Vec<u8>)>,
        stun_servers: &[&str],
        timeout: Duration,
    ) -> Result<SocketAddr, String> {
        use std::collections::HashSet;
        use std::net::ToSocketAddrs as _;

        if timeout.is_zero() {
            return Err("STUN timeout must be greater than zero".to_owned());
        }
        if stun_servers.is_empty() {
            return Err("STUN server list must not be empty".to_owned());
        }

        let local_is_v6 = self.local_addr.is_ipv6();
        let servers_owned: Vec<String> = stun_servers
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();

        let resolved: Vec<SocketAddr> = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for server in servers_owned {
                if let Ok(addrs) = server.to_socket_addrs() {
                    let mut per_server = 0usize;
                    for addr in addrs {
                        if addr.is_ipv6() != local_is_v6 || addr.port() == 0 {
                            continue;
                        }
                        if seen.insert(addr) {
                            out.push(addr);
                            per_server += 1;
                            if per_server >= 2 || out.len() >= 4 {
                                break;
                            }
                        }
                    }
                }
                if out.len() >= 4 {
                    break;
                }
            }
            out
        })
        .await
        .map_err(|e| format!("STUN DNS resolution task failed: {e}"))?;

        if resolved.is_empty() {
            return Err("failed to resolve any STUN server matching QUIC socket IP family".to_owned());
        }

        let mut targets: Vec<(SocketAddr, [u8; 12], [u8; 20])> = Vec::with_capacity(resolved.len());
        for addr in resolved {
            let (txid, pkt) = crate::nat::build_stun_binding_request_packet()?;
            targets.push((addr, txid, pkt));
        }

        // Drain any stale queued datagrams before sending fresh STUN requests.
        while rx.try_recv().is_ok() {}

        let mut sent_any = false;
        for (target, _, pkt) in &targets {
            if self.send_raw_udp(*target, pkt).is_ok() {
                sent_any = true;
            }
        }
        if !sent_any {
            return Err("failed to send live STUN request on QUIC UDP socket".to_owned());
        }

        let start = Instant::now();
        let deadline = start
            .checked_add(timeout)
            .ok_or_else(|| "STUN timeout overflow".to_owned())?;
        let retry_at = start + (timeout / 2);
        let mut retried = timeout < Duration::from_millis(200);

        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("live STUN discovery timed out after {timeout:?}"));
            }
            if !retried && now >= retry_at {
                for (target, _, pkt) in &targets {
                    let _ = self.send_raw_udp(*target, pkt);
                }
                retried = true;
            }

            let wait_until = if !retried && retry_at < deadline {
                retry_at
            } else {
                deadline
            };
            let slice = wait_until.saturating_duration_since(now);
            match tokio::time::timeout(slice, rx.recv()).await {
                Ok(Some((src, data))) => {
                    for (target, txid, _) in &targets {
                        if canonical_ip(target.ip()) == canonical_ip(src.ip())
                            && target.port() == src.port()
                        {
                            if let Ok(mapped) =
                                crate::nat::parse_stun_binding_response_packet(&data, txid)
                            {
                                return Ok(mapped);
                            }
                        }
                    }
                }
                Ok(None) => {
                    return Err("QUIC signaling receiver closed during live STUN discovery".to_owned());
                }
                Err(_) => {}
            }
        }
    }

    /// Sets or clears a dynamic authorization hook (e.g. Friends Store lookup + Parsec-style
    /// approval popup) invoked whenever an incoming client does not match the pairing PIN
    /// or persistent access key.
    pub fn set_auth_hook(&self, hook: Option<HostAuthHook>) {
        if let Ok(mut guard) = self.auth_hook.lock() {
            *guard = hook;
        }
    }

    /// Sets or clears the handler invoked for incoming encrypted TLS 1.3 `FriendRequest`
    /// handshakes (Parsec-style `Username#12345` friend requests). Handled independently of
    /// any active streaming session.
    pub fn set_friend_request_hook(&self, hook: Option<HostFriendRequestHook>) {
        if let Ok(mut guard) = self.friend_request_hook.lock() {
            *guard = hook;
        }
    }

    /// Registers an async handler for incoming [`STREAM_TAG_FILE_TRANSFER`] (`0x05`) bi-streams
    /// (PushStart, ListDir, PullStart). Automatically gated off for `AllowViewOnly` clients.
    pub fn set_file_sync_handler(&self, handler: Option<FileSyncStreamHandler>) {
        if let Ok(mut guard) = self.file_sync_handler.lock() {
            *guard = handler;
        }
    }

    /// Opens an outbound [`STREAM_TAG_FILE_TRANSFER`] (`0x05`) bi-stream to the active full-control
    /// client (e.g. for Host Ctrl+C file auto-push). Writes the `0x05` stream tag byte before returning.
    pub async fn open_file_transfer_stream(
        &self,
    ) -> Result<(quinn::SendStream, quinn::RecvStream), TransportError> {
        let active = {
            let guard = self.active_client.read().await;
            guard.clone()
        };
        let Some(active) = active else {
            return Err(TransportError::NotConnected);
        };
        if !active.input_allowed {
            return Err(TransportError::Stream(
                "file transfer disabled for view-only client".to_owned(),
            ));
        }
        let (mut send, recv) = active
            .conn
            .open_bi()
            .await
            .map_err(|e| TransportError::Stream(e.to_string()))?;
        send.write_all(&[STREAM_TAG_FILE_TRANSFER]).await?;
        Ok((send, recv))
    }

    /// Rejects incoming QUIC connections originating from loopback (`127.0.0.1` / `::1`) when
    /// running as a privileged `NT AUTHORITY\SYSTEM` service (defense-in-depth against local LPE).
    pub fn set_reject_loopback_clients(&self, reject: bool) {
        self.reject_loopback_clients
            .store(reject, Ordering::Relaxed);
    }

    /// Controls whether unsolicited UDP datagrams from public Internet (WAN) IP addresses are
    /// accepted by the QUIC endpoint (`false` by default = silent pre-QUIC blackhole stealth).
    pub fn set_allow_public_wan(&self, allow: bool) {
        self.mux_socket
            .allow_public_wan
            .store(allow, Ordering::Relaxed);
    }

    /// Returns whether public WAN UDP packets are currently permitted (`false` = stealth LAN/Tailscale only).
    pub fn allow_public_wan(&self) -> bool {
        self.mux_socket.allow_public_wan.load(Ordering::Relaxed)
    }

    /// Returns the cumulative number of unsolicited public WAN UDP packets silently dropped before QUIC.
    pub fn wan_dropped_packets(&self) -> u64 {
        self.mux_socket.wan_dropped_packets.load(Ordering::Relaxed)
    }

    /// Registers a structured security audit callback invoked on auth allow/deny, rate-limit, and loopback rejections.
    pub fn set_security_audit_callback(&self, cb: Option<SecurityAuditCallback>) {
        if let Ok(mut guard) = self.security_audit.lock() {
            *guard = cb;
        }
    }

    /// Enables or disables host-side Reed-Solomon FEC video datagram streaming (enabled by default).
    pub fn set_fec_enabled(&self, enabled: bool) {
        self.fec_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Returns `true` iff host FEC is enabled AND the currently connected client advertised
    /// `ControlMessage::ClientCapabilities { supports_fec: true, .. }`.
    pub fn is_fec_active_for_client(&self) -> bool {
        if !self.fec_enabled.load(Ordering::Relaxed) {
            return false;
        }
        self.active_client_fec
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|flag| flag.load(Ordering::Acquire)))
            .unwrap_or(false)
    }

    /// Pushes the host's current display inventory and active display index to the connected client.
    pub async fn send_display_list(
        &self,
        displays: Vec<DisplayInfo>,
        active_index: u8,
    ) -> Result<(), TransportError> {
        let msg = ControlMessage::DisplayList {
            displays,
            active_index,
        };
        msg.validate()?;
        let tx = {
            let guard = self.active_client.read().await;
            guard.as_ref().map(|active| active.control_tx.clone())
        };
        let Some(tx) = tx else {
            return Err(TransportError::NotConnected);
        };
        tx.send(msg).await.map_err(|_| TransportError::ChannelClosed)
    }

    /// Pushes a host pipeline telemetry sample to the connected client (non-blocking if queue full).
    pub async fn send_host_telemetry(
        &self,
        capture_us: u32,
        encode_us: u32,
        active_display: u8,
        display_count: u8,
        zero_copy: bool,
        fec_active: bool,
    ) -> Result<(), TransportError> {
        let msg = ControlMessage::HostTelemetry {
            capture_us,
            encode_us,
            active_display,
            display_count,
            zero_copy,
            fec_active,
        };
        msg.validate()?;
        let tx = {
            let guard = self.active_client.read().await;
            guard.as_ref().map(|active| active.control_tx.clone())
        };
        let Some(tx) = tx else {
            return Err(TransportError::NotConnected);
        };
        match tx.try_send(msg) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(TransportError::ChannelClosed),
        }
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

    /// Sends an encoded media frame: H.264/HEVC video over Media-over-QUIC per-GOP unidirectional
    /// streams (RACK packet recovery with zero cross-GOP head-of-line blocking), and Opus audio
    /// over low-latency QUIC datagrams.
    pub async fn send_media_frame(
        &self,
        frame_id: u32,
        timestamp_us: u32,
        media: MediaKind,
        codec: CodecId,
        is_keyframe: bool,
        payload: &[u8],
    ) -> Result<usize, TransportError> {
        let active = {
            let guard = self.active_client.read().await;
            guard.clone()
        };
        let Some(active) = active else {
            return Err(TransportError::NotConnected);
        };

        match media {
            MediaKind::Audio => {
                let conn = active.conn;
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
            MediaKind::Video => {
                if !matches!(codec, CodecId::H264 | CodecId::Hevc) {
                    return Err(TransportError::Protocol(
                        ProtocolError::IncompatibleMediaCodec {
                            media,
                            codec,
                            is_keyframe,
                        },
                    ));
                }
                if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
                    return Err(TransportError::Stream(format!(
                        "invalid video frame payload size: {} bytes (allowed 1..={MAX_FRAME_BYTES})",
                        payload.len()
                    )));
                }

                // Hybrid opt-in fast-path: small P-frames <= 16 KiB may use zero-RTT Reed-Solomon
                // FEC QUIC Datagrams when BOTH host and client explicitly enable FEC, a GOP is
                // active, and no recent MoQ Uni-Stream frame (IDR or >16 KiB P-frame) is still in
                // flight on WAN/4G/Tailscale links (preventing datagrams from overtaking streams).
                let stream_barrier_clear = {
                    let rtt = active.conn.rtt();
                    if rtt < FEC_STREAM_BARRIER_MIN_RTT {
                        true
                    } else {
                        let barrier = rtt.saturating_mul(2).min(FEC_STREAM_BARRIER_MAX);
                        active
                            .last_stream_frame_at
                            .lock()
                            .ok()
                            .and_then(|g| *g)
                            .is_none_or(|ts| ts.elapsed() >= barrier)
                    }
                };
                if !is_keyframe
                    && payload.len() <= FEC_HYBRID_MAX_FRAME_BYTES.min(FEC_MAX_FRAME_BYTES)
                    && self.fec_enabled.load(Ordering::Relaxed)
                    && active.supports_fec.load(Ordering::Acquire)
                    && active.has_active_gop.load(Ordering::Acquire)
                    && stream_barrier_clear
                {
                    let max_dgram = active.conn.max_datagram_size().unwrap_or(0);
                    if max_dgram >= FEC_MIN_DATAGRAM_BYTES {
                        match encode_fec_video_frame_with_mtu(
                            frame_id,
                            timestamp_us,
                            codec,
                            false,
                            payload,
                            FEC_DEFAULT_PARITY_PERCENT,
                            max_dgram,
                        ) {
                            Ok(datagrams) => {
                                let count = datagrams.len();
                                let mut fallback_to_stream = false;
                                for (idx, dgram) in datagrams.into_iter().enumerate() {
                                    match active.conn.send_datagram(Bytes::from(dgram)) {
                                        Ok(()) => {}
                                        Err(quinn::SendDatagramError::TooLarge) if idx == 0 => {
                                            fallback_to_stream = true;
                                            break;
                                        }
                                        Err(e) => {
                                            return Err(TransportError::Stream(e.to_string()));
                                        }
                                    }
                                }
                                if !fallback_to_stream {
                                    return Ok(count);
                                }
                            }
                            Err(FecError::TooManyDataShards { .. }) => {
                                // Seamlessly fall back to MoQ Per-GOP Uni-Stream on constrained MTU.
                            }
                            Err(err) => {
                                return Err(TransportError::Stream(err.to_string()));
                            }
                        }
                    }
                }

                let payload_len = u32::try_from(payload.len()).map_err(|_| {
                    TransportError::Stream("video frame exceeds u32 length".to_owned())
                })?;

                let mut stream_guard = active.video_stream.lock().await;
                let mut combined_hdr = [0u8; VIDEO_STREAM_HEADER_LEN + VIDEO_FRAME_RECORD_HEADER_LEN];
                let hdr_len: usize;

                if is_keyframe {
                    if let Some(mut old) = stream_guard.take() {
                        let _ = old.send.finish();
                    }
                    let gop_id = next_non_zero_gop_id(&active.next_gop_id);
                    let send = match tokio::time::timeout(
                        VIDEO_STREAM_OPEN_TIMEOUT,
                        active.conn.open_uni(),
                    )
                    .await
                    {
                        Ok(Ok(s)) => s,
                        Ok(Err(e)) => return Err(TransportError::Stream(e.to_string())),
                        Err(_) => {
                            return Err(TransportError::Stream(
                                "video GOP stream open timed out (congested)".to_owned(),
                            ));
                        }
                    };
                    // Prioritize newer GOP streams ahead of any lingering bytes from older GOPs.
                    let _ = send.set_priority(gop_id.min(i32::MAX as u32) as i32);

                    combined_hdr[0] = STREAM_TAG_VIDEO;
                    combined_hdr[1..5].copy_from_slice(&gop_id.to_be_bytes());
                    let f = VIDEO_STREAM_HEADER_LEN;
                    combined_hdr[f..f + 4].copy_from_slice(&payload_len.to_be_bytes());
                    combined_hdr[f + 4..f + 8].copy_from_slice(&frame_id.to_be_bytes());
                    combined_hdr[f + 8..f + 12].copy_from_slice(&timestamp_us.to_be_bytes());
                    combined_hdr[f + 12] = codec as u8;
                    combined_hdr[f + 13] = VIDEO_FRAME_FLAG_KEYFRAME;
                    hdr_len = VIDEO_STREAM_HEADER_LEN + VIDEO_FRAME_RECORD_HEADER_LEN;
                    *stream_guard = Some(ActiveVideoStream { gop_id, send });
                } else {
                    if stream_guard.is_none() {
                        // Drop orphaned P-frames until the next recovery IDR starts a valid GOP.
                        return Ok(0);
                    }
                    combined_hdr[0..4].copy_from_slice(&payload_len.to_be_bytes());
                    combined_hdr[4..8].copy_from_slice(&frame_id.to_be_bytes());
                    combined_hdr[8..12].copy_from_slice(&timestamp_us.to_be_bytes());
                    combined_hdr[12] = codec as u8;
                    combined_hdr[13] = 0;
                    hdr_len = VIDEO_FRAME_RECORD_HEADER_LEN;
                }

                let write_res = {
                    let Some(stream) = stream_guard.as_mut() else {
                        return Err(TransportError::Stream(
                            "missing active video stream".to_owned(),
                        ));
                    };
                    tokio::time::timeout(VIDEO_FRAME_WRITE_TIMEOUT, async {
                        stream.send.write_all(&combined_hdr[..hdr_len]).await?;
                        stream.send.write_all(payload).await
                    })
                    .await
                };

                match write_res {
                    Ok(Ok(())) => {
                        if is_keyframe
                            || payload.len()
                                > FEC_HYBRID_MAX_FRAME_BYTES.min(FEC_MAX_FRAME_BYTES)
                        {
                            if let Ok(mut last_ts) = active.last_stream_frame_at.lock() {
                                *last_ts = Some(Instant::now());
                            }
                        }
                        if is_keyframe {
                            active.has_active_gop.store(true, Ordering::Release);
                        }
                        Ok(payload.len().div_ceil(MAX_DATAGRAM_PAYLOAD).max(1))
                    }
                    Ok(Err(e)) => {
                        active.has_active_gop.store(false, Ordering::Release);
                        if let Some(mut stale) = stream_guard.take() {
                            let _ = stale.send.reset(0u32.into());
                        }
                        Err(TransportError::StreamWrite(e))
                    }
                    Err(_) => {
                        active.has_active_gop.store(false, Ordering::Release);
                        if let Some(mut stale) = stream_guard.take() {
                            tracing::warn!(
                                gop_id = stale.gop_id,
                                frame_id,
                                is_keyframe,
                                bytes = payload.len(),
                                "video frame send timed out (congested); resetting GOP stream"
                            );
                            let _ = stale.send.reset(0u32.into());
                        }
                        Err(TransportError::Stream(
                            "video frame send timed out (congested)".to_owned(),
                        ))
                    }
                }
            }
        }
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

    /// Immediately disconnects the currently connected remote client (e.g. from the controlled-PC
    /// floating session badge or Dashboard `Kick` button), sending a clean
    /// `ControlMessage::Disconnect`, closing the QUIC connection, and emitting
    /// `HostEvent::ClientDisconnected`. Returns `true` if an active client was disconnected.
    pub async fn disconnect_active_client(&self, reason: &str) -> bool {
        self.kick_active_client(reason, None).await
    }

    /// Kicks the currently connected remote client immediately, optionally applying a temporary
    /// IP reconnect ban (`block_duration`) so unwanted guests cannot reconnect right back.
    /// Always emits `HostEvent::ClientDisconnected` so host capture/resolution/badge clean up
    /// synchronously without missing a disconnect event.
    pub async fn kick_active_client(
        &self,
        reason: &str,
        block_duration: Option<Duration>,
    ) -> bool {
        let clean_reason = sanitize_disconnect_reason(reason);
        let active = {
            let mut guard = self.active_client.write().await;
            let taken = guard.take();
            if let Some(ref client) = taken {
                let remote_ip = canonical_ip(client.conn.remote_address().ip());
                if let Ok(mut fec_guard) = self.active_client_fec.lock() {
                    *fec_guard = None;
                }
                if let Ok(mut wan_guard) = self.mux_socket.authenticated_wan_ip.lock() {
                    *wan_guard = None;
                }
                if let Ok(mut punched) = self.mux_socket.punched_wan_peers.lock() {
                    punched.remove(&remote_ip);
                }
                if let Some(dur) = block_duration {
                    if let Ok(mut lim) = self.pairing_limiter.lock() {
                        lim.block_ip_for(remote_ip, dur, Instant::now());
                    }
                }
            }
            taken
        };
        let Some(active) = active else {
            return false;
        };

        let remote_addr = active.conn.remote_address();
        let cb = self.security_audit.lock().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            let (method, detail) = match block_duration {
                Some(dur) => (
                    "host_kick_block".to_owned(),
                    format!("{clean_reason} (block={}s)", dur.as_secs()),
                ),
                None => ("host_kick".to_owned(), clean_reason.clone()),
            };
            cb(SecurityAuditEvent {
                kind: SecurityAuditKind::ClientKicked,
                remote_addr,
                client_name: active.client_name.clone(),
                method,
                detail,
            });
        }

        let _ = active
            .control_tx
            .try_send(ControlMessage::Disconnect {
                reason: clean_reason.clone(),
            });
        tokio::time::sleep(Duration::from_millis(40)).await;
        active.conn.close(0u32.into(), clean_reason.as_bytes());
        // Emit `HostEvent::ClientDisconnected` directly since we atomically cleared `active_client`
        // (making `was_active == false` in `handle_host_connection`, guaranteeing exactly 1 event).
        // Guard against a newer client connecting during the 40ms grace window AND race against
        // host shutdown so a full channel can never hang shutdown.
        if !self.has_client().await {
            let mut shutdown_rx = self.shutdown_tx.subscribe();
            tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => {}
                _ = self.event_tx.send(HostEvent::ClientDisconnected {
                    reason: clean_reason,
                }) => {}
            }
        }
        true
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

enum FirstControlMessage {
    Hello(ConnectedPeerInfo, Option<String>),
    FriendRequest(IncomingFriendRequest),
}

async fn write_friend_request_response_and_close(
    conn: &quinn::Connection,
    ctrl_send: &mut quinn::SendStream,
    response: &ControlMessage,
    close_code: u32,
    close_reason: &[u8],
) -> Result<(), TransportError> {
    response.validate()?;
    let wire = encode_message(response)?;
    let _ = tokio::time::timeout(HANDSHAKE_TIMEOUT, write_framed(ctrl_send, &wire)).await;
    let _ = tokio::time::timeout(Duration::from_millis(500), ctrl_send.flush()).await;
    let _ = ctrl_send.finish();
    tokio::time::sleep(Duration::from_millis(60)).await;
    conn.close(close_code.into(), close_reason);
    Ok(())
}

async fn handle_incoming_friend_request(
    conn: quinn::Connection,
    mut ctrl_send: quinn::SendStream,
    handshake_permit: OwnedSemaphorePermit,
    req: IncomingFriendRequest,
    shared: HostSharedState,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), TransportError> {
    let remote_addr = req.remote_addr;
    let remote_ip = remote_addr.ip();
    let fallback_host_os = match shared.host_cfg.host_platform {
        PlatformKind::Windows => "windows",
        PlatformKind::Android => "android",
    };
    let fallback_velox_id = derive_velox_id(&shared.host_cert_sha256);
    let make_reject = |reason: String| ControlMessage::FriendRequestResponse {
        accepted: false,
        access: None,
        host_tag: "VeloxHost#00000".to_owned(),
        host_velox_id: fallback_velox_id.clone(),
        host_name: "Velox Host".to_owned(),
        host_os: fallback_host_os.to_owned(),
        host_cert_sha256: shared.host_cert_sha256.clone(),
        granted_secret: None,
        reason: Some(sanitize_disconnect_reason(&reason)),
    };

    if !shared.accepting_connections.load(Ordering::Acquire) {
        tracing::info!(
            remote = %remote_addr,
            from_tag = %req.from_tag,
            "rejecting FriendRequest while host is paused (not accepting connections)"
        );
        emit_security_audit(
            &shared,
            SecurityAuditKind::FriendRequest,
            remote_addr,
            req.from_name.clone(),
            "paused",
            format!("from={} rejected: host paused", req.from_tag),
        );
        let resp = make_reject("Host paused".to_owned());
        return write_friend_request_response_and_close(
            &conn,
            &mut ctrl_send,
            &resp,
            5,
            b"host paused",
        )
        .await;
    }

    let now = Instant::now();
    if let Some(reason_msg) = shared
        .pairing_limiter
        .lock()
        .ok()
        .and_then(|mut lim| lim.lockout_reason(remote_ip, now))
    {
        emit_security_audit(
            &shared,
            SecurityAuditKind::FriendRequest,
            remote_addr,
            req.from_name.clone(),
            "rate_limit",
            format!("from={} blocked: {reason_msg}", req.from_tag),
        );
        let resp = make_reject(reason_msg.to_owned());
        return write_friend_request_response_and_close(
            &conn,
            &mut ctrl_send,
            &resp,
            3,
            b"friend request locked out",
        )
        .await;
    }

    let allowed_by_limiter = shared
        .friend_request_limiter
        .lock()
        .ok()
        .is_some_and(|mut lim| lim.check_and_record(remote_ip, now));
    if !allowed_by_limiter {
        emit_security_audit(
            &shared,
            SecurityAuditKind::FriendRequest,
            remote_addr,
            req.from_name.clone(),
            "rate_limit",
            format!("from={} exceeded 3 requests / 10m", req.from_tag),
        );
        let resp = make_reject("Troppe richieste di amicizia, riprova tra 10 minuti".to_owned());
        return write_friend_request_response_and_close(
            &conn,
            &mut ctrl_send,
            &resp,
            3,
            b"friend request rate limited",
        )
        .await;
    }

    let maybe_hook = shared
        .friend_request_hook
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let Some(hook) = maybe_hook else {
        emit_security_audit(
            &shared,
            SecurityAuditKind::FriendRequest,
            remote_addr,
            req.from_name.clone(),
            "disabled",
            format!("from={} rejected: no host hook", req.from_tag),
        );
        let resp = make_reject("L'host non accetta richieste di amicizia".to_owned());
        return write_friend_request_response_and_close(
            &conn,
            &mut ctrl_send,
            &resp,
            5,
            b"friend requests disabled",
        )
        .await;
    };

    let Some(busy_guard) =
        FriendRequestBusyGuard::try_acquire(Arc::clone(&shared.friend_request_prompt_busy))
    else {
        emit_security_audit(
            &shared,
            SecurityAuditKind::FriendRequest,
            remote_addr,
            req.from_name.clone(),
            "busy",
            format!("from={} rejected: concurrent prompt active", req.from_tag),
        );
        let resp = make_reject("Altra richiesta già in corso, riprova tra poco".to_owned());
        return write_friend_request_response_and_close(
            &conn,
            &mut ctrl_send,
            &resp,
            5,
            b"friend request busy",
        )
        .await;
    };

    // `busy_guard` caps concurrent interactive prompts to 1; release handshake slot so
    // normal streaming handshakes are never starved during the 50s approval prompt.
    drop(handshake_permit);

    let from_tag_log = req.from_tag.clone();
    let from_name_log = req.from_name.clone();
    // Move `busy_guard` INTO the blocking closure so it stays held if the 50s timeout fires
    // while the host prompt is still open, yet releases immediately once `hook(req)` returns
    // (before the 60ms QUIC drain sleep).
    let hook_res = tokio::select! {
        _ = wait_for_shutdown(&mut shutdown_rx) => {
            conn.close(0u32.into(), b"host shutdown");
            return Ok(());
        }
        res = tokio::time::timeout(
            FRIEND_REQUEST_HOOK_TIMEOUT,
            tokio::task::spawn_blocking(move || {
                let _guard = busy_guard;
                hook(req)
            }),
        ) => res,
    };

    let decision = match hook_res {
        Ok(Ok(dec)) => dec,
        Ok(Err(_)) => FriendRequestDecision::Reject("Errore interno dell'host".to_owned()),
        Err(_) => FriendRequestDecision::Reject("Richiesta scaduta (timeout 50s)".to_owned()),
    };

    match decision {
        FriendRequestDecision::Accept {
            access,
            host_tag,
            host_velox_id,
            host_name,
            host_os,
            granted_secret,
        } => {
            let enforced_velox_id = if host_velox_id.eq_ignore_ascii_case(&fallback_velox_id) {
                host_velox_id
            } else {
                fallback_velox_id.clone()
            };
            let resp = ControlMessage::FriendRequestResponse {
                accepted: true,
                access: Some(access.as_str().to_owned()),
                host_tag,
                host_velox_id: enforced_velox_id,
                host_name,
                host_os,
                host_cert_sha256: shared.host_cert_sha256.clone(),
                granted_secret: Some(granted_secret),
                reason: None,
            };
            if resp.validate().is_ok() {
                emit_security_audit(
                    &shared,
                    SecurityAuditKind::FriendRequest,
                    remote_addr,
                    from_name_log,
                    "accepted",
                    format!("from={from_tag_log} access={}", access.as_str()),
                );
                write_friend_request_response_and_close(
                    &conn,
                    &mut ctrl_send,
                    &resp,
                    0,
                    b"friend request accepted",
                )
                .await
            } else {
                emit_security_audit(
                    &shared,
                    SecurityAuditKind::FriendRequest,
                    remote_addr,
                    from_name_log,
                    "rejected",
                    format!("from={from_tag_log} invalid host accept payload"),
                );
                let fallback = make_reject("Configurazione host non valida".to_owned());
                write_friend_request_response_and_close(
                    &conn,
                    &mut ctrl_send,
                    &fallback,
                    5,
                    b"invalid host response",
                )
                .await
            }
        }
        FriendRequestDecision::Reject(raw_reason) => {
            let clean = sanitize_disconnect_reason(&raw_reason);
            emit_security_audit(
                &shared,
                SecurityAuditKind::FriendRequest,
                remote_addr,
                from_name_log,
                "rejected",
                format!("from={from_tag_log} reason={clean}"),
            );
            let resp = make_reject(clean);
            write_friend_request_response_and_close(
                &conn,
                &mut ctrl_send,
                &resp,
                0,
                b"friend request rejected",
            )
            .await
        }
    }
}

async fn handle_host_connection(
    connecting: quinn::Incoming,
    handshake_permit: OwnedSemaphorePermit,
    shared: HostSharedState,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), TransportError> {
    let hello_result = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let conn = connecting
            .await
            .map_err(|e| TransportError::Connection(e.to_string()))?;
        let remote_addr = conn.remote_address();

        // Accept the mandatory Control bi-stream first.
        let (ctrl_send, mut ctrl_recv) = conn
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

        let first_bytes = read_framed(&mut ctrl_recv).await?;
        let first_msg: ControlMessage = decode_message(&first_bytes)?;
        first_msg.validate()?;

        let parsed = match first_msg {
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
                FirstControlMessage::Hello(
                    ConnectedPeerInfo {
                        remote_addr,
                        client_name,
                        client_platform,
                        preferred_codec,
                        max_width,
                        max_height,
                        max_fps,
                        view_only: false,
                    },
                    pairing_code,
                )
            }
            ControlMessage::FriendRequest {
                from_tag,
                from_velox_id,
                from_name,
                from_os,
                from_port,
                from_lan_ip,
                from_tailscale_ip,
                from_cert_sha256,
                proposed_secret,
            } => {
                let normalized_cert = normalize_fingerprint(&from_cert_sha256)?;
                let derived_vid = derive_velox_id(&normalized_cert);
                if !from_velox_id.eq_ignore_ascii_case(&derived_vid) {
                    conn.close(4u32.into(), b"mismatched velox_id");
                    return Err(TransportError::Handshake(
                        "friend request velox_id does not match certificate".to_owned(),
                    ));
                }
                let security_code = derive_security_check_code(&normalized_cert);
                FirstControlMessage::FriendRequest(IncomingFriendRequest {
                    remote_addr,
                    from_tag,
                    from_velox_id: derived_vid,
                    from_name,
                    from_os,
                    from_port,
                    from_lan_ip,
                    from_tailscale_ip,
                    from_cert_sha256: normalized_cert,
                    proposed_secret,
                    security_code,
                })
            }
            _ => {
                conn.close(4u32.into(), b"expected Hello or FriendRequest");
                return Err(TransportError::Handshake(
                    "first message was not Hello or FriendRequest".to_owned(),
                ));
            }
        };

        Ok::<_, TransportError>((conn, ctrl_send, ctrl_recv, parsed))
    })
    .await;

    let (conn, mut ctrl_send, mut ctrl_recv, parsed_first) = hello_result
        .map_err(|_| TransportError::Handshake("host handshake timed out".to_owned()))??;

    let (mut peer_info, pairing_code) = match parsed_first {
        FirstControlMessage::Hello(info, code) => (info, code),
        FirstControlMessage::FriendRequest(req) => {
            return handle_incoming_friend_request(
                conn,
                ctrl_send,
                handshake_permit,
                req,
                shared,
                shutdown_rx,
            )
            .await;
        }
    };

    // Enforce pairing / host-kick IP bans unconditionally (even when `require_pairing_code == false`).
    let remote_ip = peer_info.remote_addr.ip();
    let now = Instant::now();
    let lockout_msg = shared
        .pairing_limiter
        .lock()
        .ok()
        .and_then(|mut lim| lim.lockout_reason(remote_ip, now));
    if let Some(reason_msg) = lockout_msg {
        emit_security_audit(
            &shared,
            SecurityAuditKind::RateLimited,
            peer_info.remote_addr,
            peer_info.client_name.clone(),
            "handshake",
            reason_msg,
        );
        let reject = encode_message(&ControlMessage::Disconnect {
            reason: reason_msg.to_owned(),
        })?;
        let _ = write_framed(&mut ctrl_send, &reject).await;
        let _ = ctrl_send.finish();
        tokio::time::sleep(Duration::from_millis(60)).await;
        conn.close(3u32.into(), b"pairing rate limited");
        return Err(TransportError::PairingRejected);
    }

    // Fail-closed Friend-Inbox-Only mode (used by Android while Velox is open without Share Phone):
    // unconditionally reject EVERY streaming/control Hello BEFORE checking PIN, personal key, or grants.
    if shared.friend_inbox_only.load(Ordering::Acquire) {
        let reject = encode_message(&ControlMessage::Disconnect {
            reason: "Condivisione schermo non attiva sul dispositivo.".to_owned(),
        })?;
        let _ = write_framed(&mut ctrl_send, &reject).await;
        let _ = ctrl_send.finish();
        tokio::time::sleep(Duration::from_millis(40)).await;
        conn.close(3u32.into(), b"friend inbox only");
        return Err(TransportError::PairingRejected);
    }

    // Host paused toggle ("Pronto per la connessione" OFF): reject new sessions cleanly.
    if !shared.accepting_connections.load(Ordering::Acquire) {
        let reject = encode_message(&ControlMessage::Disconnect {
            reason: "Host paused (not accepting connections)".to_owned(),
        })?;
        let _ = write_framed(&mut ctrl_send, &reject).await;
        let _ = ctrl_send.finish();
        tokio::time::sleep(Duration::from_millis(40)).await;
        conn.close(3u32.into(), b"host paused");
        return Err(TransportError::PairingRejected);
    }

    // Authorize outside the 5s network handshake timeout so interactive Parsec-style approval
    // prompts via `auth_hook` have up to 30s without blocking Tokio or timing out prematurely.
    let mut input_allowed = true;
    if shared.host_cfg.require_pairing_code {

        let from_trusted_network = is_trusted_local_or_tailscale_ip(remote_ip);
        let provided_trimmed = pairing_code.as_deref().unwrap_or("").trim();
        let normalized_provided = provided_trimmed.to_ascii_uppercase();
        let normalized_expected = shared.expected_pairing_code.trim().to_ascii_uppercase();
        let matches_pin = constant_time_eq(
            normalized_provided.as_bytes(),
            normalized_expected.as_bytes(),
        );
        // SECURITY: Persistent personal access keys are NEVER accepted from public WAN IPs.
        // Public WAN clients must authenticate via an 80-bit Friend secret or ephemeral session PIN.
        let matches_access_key = from_trusted_network
            && shared
                .persistent_access_key
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .is_some_and(|expected_key| {
                    !provided_trimmed.is_empty()
                        && constant_time_eq(provided_trimmed.as_bytes(), expected_key.as_bytes())
                });

        let (decision, auth_method) = if matches_pin {
            (HostAuthDecision::AllowFullControl, "session_pin")
        } else if matches_access_key {
            (HostAuthDecision::AllowFullControl, "personal_key")
        } else {
            let maybe_hook = shared.auth_hook.lock().ok().and_then(|g| g.clone());
            if let Some(hook) = maybe_hook {
                let req = IncomingAuthRequest {
                    remote_addr: peer_info.remote_addr,
                    client_name: peer_info.client_name.clone(),
                    client_platform: peer_info.client_platform,
                    provided_code: provided_trimmed.to_owned(),
                };
                let hook_res = tokio::select! {
                    _ = wait_for_shutdown(&mut shutdown_rx) => {
                        conn.close(0u32.into(), b"host shutdown");
                        return Err(TransportError::Handshake(
                            "host shutdown during authorization".to_owned(),
                        ));
                    }
                    res = tokio::time::timeout(
                        AUTH_HOOK_TIMEOUT,
                        tokio::task::spawn_blocking(move || hook(req)),
                    ) => res,
                };
                let dec = match hook_res {
                    Ok(Ok(dec)) => dec,
                    Ok(Err(_)) => HostAuthDecision::Deny("host authorization error".to_owned()),
                    Err(_) => HostAuthDecision::Deny("host approval timed out".to_owned()),
                };
                (dec, "friend_or_approval")
            } else {
                (
                    HostAuthDecision::Deny("invalid pairing code".to_owned()),
                    "invalid_code",
                )
            }
        };

        match decision {
            HostAuthDecision::AllowFullControl => {
                if let Ok(mut lim) = shared.pairing_limiter.lock() {
                    lim.record_success(remote_ip);
                }
                emit_security_audit(
                    &shared,
                    SecurityAuditKind::AuthAllowed,
                    peer_info.remote_addr,
                    peer_info.client_name.clone(),
                    auth_method,
                    "full_control",
                );
                input_allowed = true;
            }
            HostAuthDecision::AllowViewOnly => {
                if let Ok(mut lim) = shared.pairing_limiter.lock() {
                    lim.record_success(remote_ip);
                }
                emit_security_audit(
                    &shared,
                    SecurityAuditKind::AuthAllowed,
                    peer_info.remote_addr,
                    peer_info.client_name.clone(),
                    auth_method,
                    "view_only",
                );
                input_allowed = false;
            }
            HostAuthDecision::Deny(raw_reason) => {
                let clean_reason = sanitize_disconnect_reason(&raw_reason);
                let is_invalid_code = clean_reason.eq_ignore_ascii_case("invalid pairing code");
                let mut lockout_applied = Duration::ZERO;
                if is_invalid_code {
                    if let Ok(mut lim) = shared.pairing_limiter.lock() {
                        lockout_applied = lim.record_failure(remote_ip, Instant::now());
                    }
                    tokio::time::sleep(PAIRING_INVALID_CODE_DELAY).await;
                }
                let detail = if !lockout_applied.is_zero() {
                    format!("{clean_reason} (lockout={}s)", lockout_applied.as_secs())
                } else {
                    clean_reason.clone()
                };
                emit_security_audit(
                    &shared,
                    SecurityAuditKind::AuthDenied,
                    peer_info.remote_addr,
                    peer_info.client_name.clone(),
                    auth_method,
                    detail,
                );
                let reject = encode_message(&ControlMessage::Disconnect {
                    reason: clean_reason.clone(),
                })?;
                let _ = write_framed(&mut ctrl_send, &reject).await;
                let _ = ctrl_send.finish();
                tokio::time::sleep(Duration::from_millis(60)).await;
                if is_invalid_code {
                    conn.close(3u32.into(), b"invalid pairing code");
                    return Err(TransportError::PairingRejected);
                }
                conn.close(5u32.into(), clean_reason.as_bytes());
                return Err(TransportError::Handshake(clean_reason));
            }
        }
    }

    peer_info.view_only = !input_allowed;

    let selected_codec = if shared.host_cfg.host_platform == PlatformKind::Android {
        // Android MediaProjection phone host encodes H.264 only; advertise the real codec in Welcome.
        shared.host_cfg.default_codec
    } else {
        match peer_info.preferred_codec {
            CodecId::H264 | CodecId::Hevc => peer_info.preferred_codec,
            CodecId::Opus => shared.host_cfg.default_codec,
        }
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
    tokio::time::timeout(HANDSHAKE_TIMEOUT, write_framed(&mut ctrl_send, &welcome_bytes))
        .await
        .map_err(|_| TransportError::Handshake("writing Welcome timed out".to_owned()))??;

    // Release handshake concurrency slot immediately once handshake + auth completes.
    drop(handshake_permit);

    // Replace any previous active client atomically (connection + outbound channels together).
    let (host_ctrl_tx, mut host_ctrl_rx) = mpsc::channel::<ControlMessage>(64);
    let (clip_tx, mut clip_rx) = mpsc::channel::<ClipboardPayload>(32);
    let client_supports_fec = Arc::new(AtomicBool::new(false));
    {
        let mut guard = shared.active_client.write().await;
        if let Ok(mut fec_guard) = shared.active_client_fec.lock() {
            *fec_guard = Some(Arc::clone(&client_supports_fec));
        }
        if let Ok(mut wan_guard) = shared.authenticated_wan_ip.lock() {
            let canon_ip = canonical_ip(peer_info.remote_addr.ip());
            *wan_guard = if is_trusted_local_or_tailscale_ip(canon_ip) {
                None
            } else {
                Some(canon_ip)
            };
        }
        if let Some(prev) = guard.replace(ActiveClient {
            conn: conn.clone(),
            client_name: peer_info.client_name.clone(),
            control_tx: host_ctrl_tx.clone(),
            clipboard_tx: clip_tx,
            video_stream: Arc::new(tokio::sync::Mutex::new(None)),
            next_gop_id: Arc::new(AtomicU32::new(1)),
            has_active_gop: Arc::new(AtomicBool::new(false)),
            last_stream_frame_at: Arc::new(Mutex::new(None)),
            supports_fec: Arc::clone(&client_supports_fec),
            input_allowed,
        }) {
            prev.conn.close(0u32.into(), b"replaced by new session");
        }
    }
    let _ = shared
        .event_tx
        .send(HostEvent::ClientConnected(peer_info))
        .await;

    // Outbound host control writer (Pong, DisplayList, HostTelemetry).
    let mut sd_ctrl_out = shutdown_rx.clone();
    let ctrl_out_task = tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                _ = wait_for_shutdown(&mut sd_ctrl_out) => break,
                maybe = host_ctrl_rx.recv() => {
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

    // Inbound control stream loop (Ping -> Pong, RequestKeyframe, BitrateHint, Capabilities, Display/Res/Audio, Disconnect).
    let evt_ctrl = shared.event_tx.clone();
    let conn_ctrl = conn.clone();
    let fec_flag_ctrl = Arc::clone(&client_supports_fec);
    let allow_host_control = input_allowed;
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
                    let _ = host_ctrl_tx.try_send(ControlMessage::Pong { nonce, sent_us });
                }
                ControlMessage::RequestKeyframe => {
                    let _ = evt_ctrl.try_send(HostEvent::KeyframeRequested);
                }
                ControlMessage::BitrateHint { target_kbps } => {
                    let _ = evt_ctrl.try_send(HostEvent::BitrateHint { target_kbps });
                }
                ControlMessage::ClientCapabilities { supports_fec, .. } => {
                    fec_flag_ctrl.store(supports_fec, Ordering::Release);
                }
                ControlMessage::SwitchDisplay { display_index } => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::SwitchDisplayRequested(display_index));
                    }
                }
                ControlMessage::RequestResolutionMode { mode } => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::ResolutionModeRequested(mode));
                    }
                }
                ControlMessage::SetAudioMute { muted } => {
                    let _ = evt_ctrl.try_send(HostEvent::AudioMuteChanged(muted));
                }
                ControlMessage::PowerAction { action } => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::PowerAction(action));
                    }
                }
                ControlMessage::SetHostVolume {
                    level_percent,
                    muted,
                } => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::SetHostVolume {
                            level_percent,
                            muted,
                        });
                    }
                }
                ControlMessage::MediaAction { action } => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::MediaAction(action));
                    }
                }
                ControlMessage::OpenUrl { url } => {
                    if allow_host_control {
                        if let Ok(clean_url) = validate_safe_http_url(&url) {
                            let _ = evt_ctrl.try_send(HostEvent::OpenUrl(clean_url));
                        }
                    }
                }
                ControlMessage::SetSessionMode { kvm_only } => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::SessionModeChanged { kvm_only });
                    }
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
    // View-only clients never receive host clipboard updates (prevents password/OTP leaks).
    let conn_clip_out = conn.clone();
    let mut sd_clip = shutdown_rx.clone();
    let allow_clipboard_out = input_allowed;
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
            if !allow_clipboard_out {
                continue;
            }
            let Ok(wire) = encode_message_with_limit(&payload, MAX_CLIPBOARD_MESSAGE_BYTES) else {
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
                    res = write_framed_with_limit(s, &wire, MAX_CLIPBOARD_MESSAGE_BYTES) => res,
                };
                if write_res.is_err() {
                    break;
                }
            }
        }
    });

    // Inbound QUIC datagram reader for TwinDesk tdv2 zero-HoL mouse move lane.
    let evt_dgram = shared.event_tx.clone();
    let conn_dgram_in = conn.clone();
    let allow_dgram_input = input_allowed;
    let mut sd_dgram = shutdown_rx.clone();
    let dgram_in_task = tokio::spawn(async move {
        let mut last_applied_mouse_seq: u64 = 0;
        loop {
            let bytes = tokio::select! {
                _ = wait_for_shutdown(&mut sd_dgram) => break,
                res = conn_dgram_in.read_datagram() => {
                    let Ok(bytes) = res else { break; };
                    bytes
                }
            };
            if !allow_dgram_input {
                continue;
            }
            if let Some((seq, x_norm, y_norm)) = decode_mouse_move_datagram(&bytes) {
                if seq <= last_applied_mouse_seq {
                    continue;
                }
                last_applied_mouse_seq = seq;
                let _ = evt_dgram.try_send(HostEvent::Input(InputEvent::MouseMoveAbs {
                    x_norm,
                    y_norm,
                }));
            }
        }
    });

    // Accept secondary bi-streams (Input, Clipboard, FileTransfer) until connection closes or host shuts down.
    loop {
        let (mut send, mut recv) = tokio::select! {
            _ = wait_for_shutdown(&mut shutdown_rx) => break,
            res = conn.accept_bi() => {
                let Ok(streams) = res else { break; };
                streams
            }
        };
        let evt = shared.event_tx.clone();
        let file_handler_slot = Arc::clone(&shared.file_sync_handler);
        let file_sem = Arc::clone(&shared.file_transfer_sem);
        let mut sd_stream = shutdown_rx.clone();
        let allow_input = input_allowed;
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
                    if !allow_input {
                        continue;
                    }
                    if let Ok(input) = decode_message::<InputEvent>(&buf) {
                        if input.validate().is_ok() {
                            let _ = evt.try_send(HostEvent::Input(input));
                        }
                    }
                },
                STREAM_TAG_CLIPBOARD => {
                    if !allow_input {
                        let _ = send.reset(0u32.into());
                        let _ = recv.stop(0u32.into());
                        return;
                    }
                    loop {
                        let buf = tokio::select! {
                            _ = wait_for_shutdown(&mut sd_stream) => break,
                            res = read_framed_with_limit(&mut recv, MAX_CLIPBOARD_MESSAGE_BYTES) => {
                                let Ok(buf) = res else { break; };
                                buf
                            }
                        };
                        if let Ok(clip) = decode_message_with_limit::<ClipboardPayload>(
                            &buf,
                            MAX_CLIPBOARD_MESSAGE_BYTES,
                        ) {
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
                    }
                }
                STREAM_TAG_FILE_TRANSFER => {
                    if !allow_input {
                        let _ = send.reset(0u32.into());
                        let _ = recv.stop(0u32.into());
                        return;
                    }
                    let Ok(_ft_permit) = Arc::clone(&file_sem).try_acquire_owned() else {
                        tracing::warn!(
                            max = MAX_CONCURRENT_FILE_TRANSFER_STREAMS,
                            "host rejecting excess concurrent file transfer stream"
                        );
                        let _ = send.reset(0u32.into());
                        let _ = recv.stop(0u32.into());
                        return;
                    };
                    let maybe_handler = file_handler_slot.lock().ok().and_then(|g| g.clone());
                    if let Some(handler) = maybe_handler {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_stream) => {}
                            _ = handler(send, recv) => {}
                        }
                    } else {
                        let _ = send.reset(0u32.into());
                        let _ = recv.stop(0u32.into());
                    }
                }
                _ => {}
            }
        });
    }

    ctrl_task.abort();
    ctrl_out_task.abort();
    clip_out_task.abort();
    dgram_in_task.abort();

    let was_active = {
        let mut guard = shared.active_client.write().await;
        if guard
            .as_ref()
            .is_some_and(|active| active.conn.stable_id() == conn.stable_id())
        {
            *guard = None;
            if let Ok(mut fec_guard) = shared.active_client_fec.lock() {
                *fec_guard = None;
            }
            if let Ok(mut wan_guard) = shared.authenticated_wan_ip.lock() {
                *wan_guard = None;
            }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientConnectOptions {
    pub open_timeout: Duration,
    pub fec_enabled: bool,
}

impl Default for ClientConnectOptions {
    fn default() -> Self {
        Self {
            open_timeout: HANDSHAKE_TIMEOUT,
            fec_enabled: false,
        }
    }
}

#[derive(Debug)]
pub enum ClientEvent {
    VideoFrame(AssembledFrame),
    AudioFrame(AssembledFrame),
    ClipboardReceived(ClipboardPayload),
    Stats(SessionStats),
    Disconnected { reason: String },
    DisplayListUpdated {
        displays: Vec<DisplayInfo>,
        active_index: u8,
    },
    HostTelemetryUpdated {
        capture_us: u32,
        encode_us: u32,
        active_display: u8,
        display_count: u8,
        zero_copy: bool,
        fec_active: bool,
    },
}

/// Native QUIC client session used by both `velox-client` (Windows) and `velox-core-ffi` (Android).
pub struct QuicClientSession {
    endpoint: quinn::Endpoint,
    conn: quinn::Connection,
    welcome: WelcomeInfo,
    input_tx: mpsc::Sender<InputEvent>,
    control_tx: mpsc::Sender<ControlMessage>,
    clipboard_tx: mpsc::Sender<ClipboardPayload>,
    mouse_datagram_seq: Arc<AtomicU64>,
    mouse_retransmit_state: Arc<Mutex<Option<PendingMouseDatagram>>>,
    mouse_retransmit_notify: Arc<Notify>,
    file_sync_handler: Arc<Mutex<Option<FileSyncStreamHandler>>>,
    abr: Arc<Mutex<AbrController>>,
    closed: Arc<AtomicBool>,
    shutdown_tx: watch::Sender<bool>,
}

impl QuicClientSession {
    /// Sends an encrypted TLS 1.3 Parsec-style friend request directly to `addr`, verifying
    /// the host's real TLS leaf certificate fingerprint (and `expected_cert_sha256` if provided)
    /// plus `derive_velox_id(real_cert) == host_velox_id`.
    pub async fn send_friend_request(
        addr: SocketAddr,
        expected_cert_sha256: Option<&str>,
        req: OutgoingFriendRequest,
    ) -> Result<FriendRequestReply, TransportError> {
        Self::send_friend_request_inner(None, addr, expected_cert_sha256, req).await
    }

    /// Sends an encrypted TLS 1.3 friend request over a pre-bound `std::net::UdpSocket`
    /// (e.g. after signaling UDP hole-punching on the same local NAT port).
    pub async fn send_friend_request_with_socket(
        socket: std::net::UdpSocket,
        addr: SocketAddr,
        expected_cert_sha256: Option<&str>,
        req: OutgoingFriendRequest,
    ) -> Result<FriendRequestReply, TransportError> {
        Self::send_friend_request_inner(Some(socket), addr, expected_cert_sha256, req).await
    }

    async fn send_friend_request_inner(
        socket: Option<std::net::UdpSocket>,
        addr: SocketAddr,
        expected_cert_sha256: Option<&str>,
        req: OutgoingFriendRequest,
    ) -> Result<FriendRequestReply, TransportError> {
        let normalized_from_cert = normalize_fingerprint(&req.from_cert_sha256)?;
        let msg = ControlMessage::FriendRequest {
            from_tag: req.from_tag.trim().to_owned(),
            from_velox_id: req.from_velox_id.trim().to_owned(),
            from_name: req.from_name.trim().to_owned(),
            from_os: req.from_os.trim().to_owned(),
            from_port: req.from_port,
            from_lan_ip: req
                .from_lan_ip
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            from_tailscale_ip: req
                .from_tailscale_ip
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            from_cert_sha256: normalized_from_cert,
            proposed_secret: req.proposed_secret.trim().to_owned(),
        };
        msg.validate()?;

        let (client_cfg, observed_fp) = build_client_config(expected_cert_sha256)?;
        let mut endpoint = match socket {
            Some(std_sock) => {
                let _ = std_sock.set_read_timeout(None);
                std_sock.set_nonblocking(true)?;
                quinn::Endpoint::new(
                    quinn::EndpointConfig::default(),
                    None,
                    std_sock,
                    Arc::new(quinn::TokioRuntime),
                )?
            }
            None => {
                let bind_addr: SocketAddr = if addr.is_ipv6() {
                    "[::]:0".parse().map_err(|e: std::net::AddrParseError| {
                        TransportError::Connection(e.to_string())
                    })?
                } else {
                    "0.0.0.0:0".parse().map_err(|e: std::net::AddrParseError| {
                        TransportError::Connection(e.to_string())
                    })?
                };
                quinn::Endpoint::client(bind_addr)?
            }
        };
        endpoint.set_default_client_config(client_cfg);

        let open_res = tokio::time::timeout(FRIEND_REQUEST_CLIENT_OPEN_TIMEOUT, async {
            let connecting = endpoint
                .connect(addr, "velox.local")
                .map_err(|e| TransportError::Connection(e.to_string()))?;
            let conn = connecting
                .await
                .map_err(|e| TransportError::Connection(e.to_string()))?;

            let (mut ctrl_send, ctrl_recv) = conn
                .open_bi()
                .await
                .map_err(|e| TransportError::Stream(e.to_string()))?;
            ctrl_send.write_all(&[STREAM_TAG_CONTROL]).await?;
            let wire = encode_message(&msg)?;
            write_framed(&mut ctrl_send, &wire).await?;
            let _ = ctrl_send.flush().await;
            Ok::<_, TransportError>((conn, ctrl_send, ctrl_recv))
        })
        .await;

        let (conn, _ctrl_send, mut ctrl_recv) = match open_res {
            Ok(Ok(parts)) => parts,
            Ok(Err(err)) => {
                endpoint.close(0u32.into(), b"friend request connect failed");
                return Err(err);
            }
            Err(_) => {
                endpoint.close(0u32.into(), b"friend request connect timeout");
                return Err(TransportError::Handshake(
                    "friend request QUIC handshake timed out".to_owned(),
                ));
            }
        };

        let real_sha256 = match observed_fp.lock().ok().and_then(|g| g.clone()) {
            Some(fp) => fp,
            None => {
                conn.close(1u32.into(), b"missing tls cert");
                endpoint.close(1u32.into(), b"missing tls cert");
                return Err(TransportError::Handshake(
                    "peer TLS certificate fingerprint was not captured".to_owned(),
                ));
            }
        };

        let reply_res = tokio::time::timeout(FRIEND_REQUEST_CLIENT_WAIT_TIMEOUT, async {
            let reply_wire = read_framed(&mut ctrl_recv).await?;
            let reply_msg: ControlMessage = decode_message(&reply_wire)?;
            reply_msg.validate()?;
            Ok::<_, TransportError>(reply_msg)
        })
        .await;

        let reply_msg = match reply_res {
            Ok(Ok(m)) => m,
            Ok(Err(err)) => {
                conn.close(0u32.into(), b"friend request read error");
                endpoint.close(0u32.into(), b"friend request read error");
                return Err(err);
            }
            Err(_) => {
                conn.close(0u32.into(), b"friend request reply timeout");
                endpoint.close(0u32.into(), b"friend request reply timeout");
                return Err(TransportError::Handshake(
                    "friend request timed out waiting for host response".to_owned(),
                ));
            }
        };

        conn.close(0u32.into(), b"friend request done");
        endpoint.close(0u32.into(), b"friend request done");

        match reply_msg {
            ControlMessage::FriendRequestResponse {
                accepted,
                access,
                host_tag,
                host_velox_id,
                host_name,
                host_os,
                host_cert_sha256,
                granted_secret,
                reason,
            } => {
                let claimed_sha256 = normalize_fingerprint(&host_cert_sha256)?;
                if !constant_time_eq(claimed_sha256.as_bytes(), real_sha256.as_bytes()) {
                    return Err(TransportError::Handshake(
                        "host_cert_sha256 does not match real TLS 1.3 leaf certificate".to_owned(),
                    ));
                }
                let expected_velox_id = derive_velox_id(&real_sha256);
                if !host_velox_id.eq_ignore_ascii_case(&expected_velox_id) {
                    return Err(TransportError::Handshake(
                        "host_velox_id does not match real TLS 1.3 leaf certificate".to_owned(),
                    ));
                }
                let parsed_access = match access {
                    Some(ref raw) => Some(FriendAccess::parse_str(raw).ok_or(
                        TransportError::Protocol(ProtocolError::InvalidField(
                            "friend_request_response access",
                        )),
                    )?),
                    None => None,
                };
                let host_security_code = derive_security_check_code(&real_sha256);
                Ok(FriendRequestReply {
                    accepted,
                    access: parsed_access,
                    host_tag,
                    host_velox_id: expected_velox_id,
                    host_name,
                    host_os,
                    host_cert_sha256: real_sha256,
                    host_security_code,
                    granted_secret,
                    reason,
                })
            }
            ControlMessage::Disconnect { reason } => Err(TransportError::Handshake(reason)),
            _ => Err(TransportError::Handshake(
                "unexpected response to FriendRequest".to_owned(),
            )),
        }
    }

    pub async fn connect(
        server_addr: SocketAddr,
        expected_cert_sha256: Option<&str>,
        hello: ControlMessage,
        profile: QualityProfile,
    ) -> Result<(Self, mpsc::Receiver<ClientEvent>), TransportError> {
        Self::connect_with_options(
            None,
            server_addr,
            expected_cert_sha256,
            hello,
            profile,
            HANDSHAKE_TIMEOUT,
        )
        .await
    }

    /// Connects a QUIC client session over a pre-bound `std::net::UdpSocket` (reusing the
    /// exact local NAT port used for STUN / signaling UDP hole-punching).
    pub async fn connect_with_socket(
        socket: std::net::UdpSocket,
        server_addr: SocketAddr,
        expected_cert_sha256: Option<&str>,
        hello: ControlMessage,
        profile: QualityProfile,
    ) -> Result<(Self, mpsc::Receiver<ClientEvent>), TransportError> {
        Self::connect_with_options(
            Some(socket),
            server_addr,
            expected_cert_sha256,
            hello,
            profile,
            HANDSHAKE_TIMEOUT,
        )
        .await
    }

    /// Alias for [`Self::connect_with_socket`] so callers can perform STUN + UDP hole-punch +
    /// QUIC handshake on the exact same pre-bound local UDP socket.
    pub async fn connect_on_socket(
        socket: std::net::UdpSocket,
        server_addr: SocketAddr,
        expected_cert_sha256: Option<&str>,
        hello: ControlMessage,
        profile: QualityProfile,
    ) -> Result<(Self, mpsc::Receiver<ClientEvent>), TransportError> {
        Self::connect_with_socket(socket, server_addr, expected_cert_sha256, hello, profile).await
    }

    /// Connects a QUIC client session with an optional pre-bound `std::net::UdpSocket` and
    /// configurable `open_timeout` for the QUIC connect + `Hello` phase only (the subsequent
    /// `Welcome` / `Disconnect` wait always uses `APPROVAL_WAIT_TIMEOUT` = 35s so Parsec-style
    /// host approval popups never expire on fast LAN probe timeouts).
    pub async fn connect_with_options(
        socket: Option<std::net::UdpSocket>,
        server_addr: SocketAddr,
        expected_cert_sha256: Option<&str>,
        hello: ControlMessage,
        profile: QualityProfile,
        open_timeout: Duration,
    ) -> Result<(Self, mpsc::Receiver<ClientEvent>), TransportError> {
        Self::connect_with_config(
            socket,
            server_addr,
            expected_cert_sha256,
            hello,
            profile,
            ClientConnectOptions {
                open_timeout,
                fec_enabled: false,
            },
        )
        .await
    }

    /// Connects a QUIC client session with explicit [`ClientConnectOptions`] (timeout + FEC toggle).
    pub async fn connect_with_config(
        socket: Option<std::net::UdpSocket>,
        server_addr: SocketAddr,
        expected_cert_sha256: Option<&str>,
        hello: ControlMessage,
        profile: QualityProfile,
        options: ClientConnectOptions,
    ) -> Result<(Self, mpsc::Receiver<ClientEvent>), TransportError> {
        hello.validate()?;
        let (client_cfg, observed_fp) = build_client_config(expected_cert_sha256)?;
        let effective_open_timeout = if options.open_timeout.is_zero() {
            HANDSHAKE_TIMEOUT
        } else {
            options.open_timeout
        };

        let mut endpoint = match socket {
            Some(std_sock) => {
                let _ = std_sock.set_read_timeout(None);
                apply_low_latency_dscp(&std_sock);
                std_sock.set_nonblocking(true)?;
                quinn::Endpoint::new(
                    quinn::EndpointConfig::default(),
                    None,
                    std_sock,
                    Arc::new(quinn::TokioRuntime),
                )?
            }
            None => {
                let bind_addr: SocketAddr = if server_addr.is_ipv6() {
                    "[::]:0".parse().map_err(|e: std::net::AddrParseError| {
                        TransportError::Connection(e.to_string())
                    })?
                } else {
                    "0.0.0.0:0".parse().map_err(|e: std::net::AddrParseError| {
                        TransportError::Connection(e.to_string())
                    })?
                };
                let std_sock = std::net::UdpSocket::bind(bind_addr)?;
                let _ = std_sock.set_read_timeout(None);
                apply_low_latency_dscp(&std_sock);
                std_sock.set_nonblocking(true)?;
                quinn::Endpoint::new(
                    quinn::EndpointConfig::default(),
                    None,
                    std_sock,
                    Arc::new(quinn::TokioRuntime),
                )?
            }
        };
        endpoint.set_default_client_config(client_cfg);
        Self::connect_with_endpoint(
            endpoint,
            observed_fp,
            server_addr,
            hello,
            profile,
            ClientConnectOptions {
                open_timeout: effective_open_timeout,
                fec_enabled: options.fec_enabled,
            },
        )
        .await
    }

    async fn connect_with_endpoint(
        endpoint: quinn::Endpoint,
        observed_fp: ObservedFingerprint,
        server_addr: SocketAddr,
        hello: ControlMessage,
        profile: QualityProfile,
        options: ClientConnectOptions,
    ) -> Result<(Self, mpsc::Receiver<ClientEvent>), TransportError> {
        let open_result = tokio::time::timeout(options.open_timeout, async {
            let connecting = endpoint
                .connect(server_addr, "velox.local")
                .map_err(|e| TransportError::Connection(e.to_string()))?;
            let conn = connecting
                .await
                .map_err(|e| TransportError::Connection(e.to_string()))?;

            // Open Control bi-stream and send Hello immediately.
            let (mut ctrl_send, ctrl_recv) = conn
                .open_bi()
                .await
                .map_err(|e| TransportError::Stream(e.to_string()))?;
            ctrl_send.write_all(&[STREAM_TAG_CONTROL]).await?;
            let hello_wire = encode_message(&hello)?;
            write_framed(&mut ctrl_send, &hello_wire).await?;
            Ok::<_, TransportError>((conn, ctrl_send, ctrl_recv))
        })
        .await;

        let (conn, ctrl_send, mut ctrl_recv) = match open_result {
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

        // Allow up to 35s for host-side interactive approval prompts after QUIC+Hello succeed.
        let welcome_result = tokio::time::timeout(APPROVAL_WAIT_TIMEOUT, async {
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

            // Open dedicated Clipboard bi-stream eagerly so the first Ctrl+C/Ctrl+V pays zero open_bi RTT.
            let (mut clip_send_eager, _clip_recv_eager) = conn
                .open_bi()
                .await
                .map_err(|e| TransportError::Stream(e.to_string()))?;
            clip_send_eager.write_all(&[STREAM_TAG_CLIPBOARD]).await?;

            Ok::<_, TransportError>((ctrl_send, ctrl_recv, input_send, clip_send_eager, welcome))
        })
        .await;

        let (mut ctrl_send, mut ctrl_recv, mut input_send, clip_send_eager, welcome) =
            match welcome_result {
            Ok(Ok(parts)) => parts,
            Ok(Err(err)) => {
                endpoint.close(0u32.into(), b"handshake failed");
                return Err(err);
            }
            Err(_) => {
                endpoint.close(0u32.into(), b"approval timeout");
                return Err(TransportError::Handshake(
                    "host approval timed out".to_owned(),
                ));
            }
        };

        let (event_tx, event_rx) = mpsc::channel::<ClientEvent>(256);
        let (input_tx, mut input_rx) = mpsc::channel::<InputEvent>(256);
        let (control_tx, mut control_rx) = mpsc::channel::<ControlMessage>(64);
        let (clipboard_tx, mut clipboard_rx) = mpsc::channel::<ClipboardPayload>(32);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        // Advertise v0.8 capabilities immediately after Welcome (100% ignored by legacy hosts)
        // and send the initial profile bitrate hint so streaming starts at target from frame 1.
        let _ = control_tx.try_send(ControlMessage::ClientCapabilities {
            supports_fec: options.fec_enabled,
            supports_multi_display: true,
        });
        let _ = control_tx.try_send(ControlMessage::BitrateHint {
            target_kbps: profile.params().initial_kbps,
        });

        let closed = Arc::new(AtomicBool::new(false));
        let mouse_datagram_seq = Arc::new(AtomicU64::new(0));
        let mouse_retransmit_state: Arc<Mutex<Option<PendingMouseDatagram>>> =
            Arc::new(Mutex::new(None));
        let mouse_retransmit_notify = Arc::new(Notify::new());
        let file_sync_handler: Arc<Mutex<Option<FileSyncStreamHandler>>> =
            Arc::new(Mutex::new(None));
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
                    ControlMessage::DisplayList {
                        displays,
                        active_index,
                    } => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                            res = evt_ctrl.send(ClientEvent::DisplayListUpdated {
                                displays,
                                active_index,
                            }) => {
                                if res.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    ControlMessage::HostTelemetry {
                        capture_us,
                        encode_us,
                        active_display,
                        display_count,
                        zero_copy,
                        fec_active,
                    } => {
                        let _ = evt_ctrl.try_send(ClientEvent::HostTelemetryUpdated {
                            capture_us,
                            encode_us,
                            active_display,
                            display_count,
                            zero_copy,
                            fec_active,
                        });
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

        // 3b. Single per-session TwinDesk tdv2 resting-position mouse datagram retransmit task
        // (+8ms, +24ms). Zero task spawns per mouse move.
        let conn_mouse_rtx = conn.clone();
        let mouse_state_rtx = Arc::clone(&mouse_retransmit_state);
        let mouse_notify_rtx = Arc::clone(&mouse_retransmit_notify);
        let mut sd_mouse_rtx = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                let next_action = {
                    let Ok(guard) = mouse_state_rtx.lock() else {
                        break;
                    };
                    match *guard {
                        Some(pending)
                            if usize::from(pending.retransmits_sent)
                                < MOUSE_RETRANSMIT_DELAYS.len() =>
                        {
                            let target_delay =
                                MOUSE_RETRANSMIT_DELAYS[usize::from(pending.retransmits_sent)];
                            let wait_dur = target_delay.saturating_sub(pending.sent_at.elapsed());
                            Some((
                                pending.seq,
                                pending.x_norm,
                                pending.y_norm,
                                pending.retransmits_sent,
                                wait_dur,
                            ))
                        }
                        _ => None,
                    }
                };

                match next_action {
                    None => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_mouse_rtx) => break,
                            _ = conn_mouse_rtx.closed() => break,
                            _ = mouse_notify_rtx.notified() => {}
                        }
                    }
                    Some((seq, x_norm, y_norm, stage, wait_dur)) => {
                        if !wait_dur.is_zero() {
                            tokio::select! {
                                _ = wait_for_shutdown(&mut sd_mouse_rtx) => break,
                                _ = conn_mouse_rtx.closed() => break,
                                _ = mouse_notify_rtx.notified() => continue,
                                _ = tokio::time::sleep(wait_dur) => {}
                            }
                        }

                        let should_send = {
                            let Ok(mut guard) = mouse_state_rtx.lock() else {
                                break;
                            };
                            if let Some(ref mut pending) = *guard {
                                if pending.seq == seq && pending.retransmits_sent == stage {
                                    pending.retransmits_sent = stage + 1;
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        };

                        if should_send {
                            let pkt = encode_mouse_move_datagram(seq, x_norm, y_norm);
                            if matches!(
                                conn_mouse_rtx.send_datagram(Bytes::copy_from_slice(&pkt)),
                                Err(quinn::SendDatagramError::ConnectionLost(_))
                            ) {
                                break;
                            }
                        }
                    }
                }
            }
        });

        // 4. Outbound clipboard writer (uses eagerly opened 0x03 stream with reopen fallback if reset).
        let conn_clip_out = conn.clone();
        let mut sd_clip_out = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut clip_send: Option<quinn::SendStream> = Some(clip_send_eager);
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
                let Ok(wire) = encode_message_with_limit(&payload, MAX_CLIPBOARD_MESSAGE_BYTES)
                else {
                    continue;
                };

                let mut sent = false;
                if let Some(ref mut s) = clip_send {
                    let write_res = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_clip_out) => break,
                        res = write_framed_with_limit(s, &wire, MAX_CLIPBOARD_MESSAGE_BYTES) => res,
                    };
                    if write_res.is_ok() {
                        sent = true;
                    } else {
                        clip_send = None;
                    }
                }

                if !sent {
                    let opened = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_clip_out) => break,
                        res = conn_clip_out.open_bi() => res,
                    };
                    let Ok((mut s, _r)) = opened else {
                        break;
                    };
                    let tag_ok = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_clip_out) => break,
                        res = s.write_all(&[STREAM_TAG_CLIPBOARD]) => res.is_ok(),
                    };
                    if !tag_ok {
                        continue;
                    }
                    let write_res = tokio::select! {
                        _ = wait_for_shutdown(&mut sd_clip_out) => break,
                        res = write_framed_with_limit(&mut s, &wire, MAX_CLIPBOARD_MESSAGE_BYTES) => res,
                    };
                    if write_res.is_ok() {
                        clip_send = Some(s);
                    }
                }
            }
        });

        // 5. Inbound host-initiated streams (Clipboard and FileTransfer from host).
        let conn_in_streams = conn.clone();
        let evt_clip_in = event_tx.clone();
        let file_handler_in = Arc::clone(&file_sync_handler);
        let client_file_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_FILE_TRANSFER_STREAMS));
        let mut sd_accept = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                let (mut send, mut recv) = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_accept) => break,
                    res = conn_in_streams.accept_bi() => {
                        let Ok(streams) = res else { break; };
                        streams
                    }
                };
                let evt = evt_clip_in.clone();
                let handler_slot = Arc::clone(&file_handler_in);
                let file_sem = Arc::clone(&client_file_sem);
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
                    match tag[0] {
                        STREAM_TAG_CLIPBOARD => loop {
                            let buf = tokio::select! {
                                _ = wait_for_shutdown(&mut sd_stream) => break,
                                res = read_framed_with_limit(&mut recv, MAX_CLIPBOARD_MESSAGE_BYTES) => {
                                    let Ok(buf) = res else { break; };
                                    buf
                                }
                            };
                            if let Ok(clip) = decode_message_with_limit::<ClipboardPayload>(
                                &buf,
                                MAX_CLIPBOARD_MESSAGE_BYTES,
                            ) {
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
                        },
                        STREAM_TAG_FILE_TRANSFER => {
                            let Ok(_ft_permit) = Arc::clone(&file_sem).try_acquire_owned() else {
                                tracing::warn!(
                                    max = MAX_CONCURRENT_FILE_TRANSFER_STREAMS,
                                    "client rejecting excess concurrent file transfer stream"
                                );
                                let _ = send.reset(0u32.into());
                                let _ = recv.stop(0u32.into());
                                return;
                            };
                            let maybe_handler = handler_slot.lock().ok().and_then(|g| g.clone());
                            if let Some(handler) = maybe_handler {
                                tokio::select! {
                                    _ = wait_for_shutdown(&mut sd_stream) => {}
                                    _ = handler(send, recv) => {}
                                }
                            } else {
                                let _ = send.reset(0u32.into());
                                let _ = recv.stop(0u32.into());
                            }
                        }
                        _ => {}
                    }
                });
            }
        });

        // 6a. Unified Video Micro-Reorder Task (orders MoQ Uni-Stream + FEC Datagram frames by
        // `frame_id`, holding out-of-order P-frames up to 15ms / max 4 frames before requesting IDR).
        let (video_reorder_tx, mut video_reorder_rx) = mpsc::channel::<AssembledFrame>(64);
        let last_idr_shared: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        let in_flight_stream_frame: Arc<Mutex<Option<(u32, u32)>>> = Arc::new(Mutex::new(None));
        {
            let evt_reorder = event_tx.clone();
            let ctrl_reorder = control_tx.clone();
            let frames_reorder = Arc::clone(&frames_window);
            let dropped_reorder = Arc::clone(&dropped_window);
            let last_idr_reorder = Arc::clone(&last_idr_shared);
            let in_flight_reorder = Arc::clone(&in_flight_stream_frame);
            let mut sd_reorder = shutdown_rx.clone();
            tokio::spawn(async move {
                let mut reorder = VideoReorderBuffer::default();
                loop {
                    let next_deadline = reorder.next_deadline();
                    tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut sd_reorder) => break,
                        maybe = video_reorder_rx.recv() => {
                            let Some(frame) = maybe else { break; };
                            let outcome = reorder.push(frame, Instant::now());
                            if outcome.dropped > 0 {
                                dropped_reorder.fetch_add(outcome.dropped, Ordering::Relaxed);
                            }
                            if outcome.request_keyframe {
                                request_keyframe_throttled_unconditional(
                                    &last_idr_reorder,
                                    &ctrl_reorder,
                                );
                            }
                            for ready_frame in outcome.ready {
                                frames_reorder.fetch_add(1, Ordering::Relaxed);
                                if evt_reorder.try_send(ClientEvent::VideoFrame(ready_frame)).is_err() {
                                    dropped_reorder.fetch_add(1, Ordering::Relaxed);
                                    request_keyframe_throttled_unconditional(
                                        &last_idr_reorder,
                                        &ctrl_reorder,
                                    );
                                }
                            }
                        }
                        _ = async {
                            match next_deadline {
                                Some(dl) => tokio::time::sleep_until(tokio::time::Instant::from_std(dl)).await,
                                None => std::future::pending::<()>().await,
                            }
                        } => {
                            let active_stream_id = in_flight_reorder
                                .lock()
                                .ok()
                                .and_then(|g| g.map(|(_, frame_id)| frame_id));
                            let outcome = reorder.flush_expired(Instant::now(), active_stream_id);
                            if outcome.dropped > 0 {
                                dropped_reorder.fetch_add(outcome.dropped, Ordering::Relaxed);
                            }
                            if outcome.request_keyframe {
                                request_keyframe_throttled_unconditional(
                                    &last_idr_reorder,
                                    &ctrl_reorder,
                                );
                            }
                        }
                    }
                }
            });
        }

        // 6b. Datagram media receiver (FEC video datagrams + Opus audio / legacy video reassembler).
        let conn_dgram = conn.clone();
        let evt_media = event_tx.clone();
        let video_tx_dgram = video_reorder_tx.clone();
        let bytes_cnt = Arc::clone(&bytes_window);
        let dropped_cnt = Arc::clone(&dropped_window);
        let closed_dgram = Arc::clone(&closed);
        let mut sd_dgram = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut reassembler = FrameReassembler::default();
            let mut fec_decoder = FecVideoDecoder::default();

            loop {
                let dgram_res = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_dgram) => break,
                    res = conn_dgram.read_datagram() => res,
                };
                match dgram_res {
                    Ok(datagram) => {
                        bytes_cnt.fetch_add(datagram.len() as u64, Ordering::Relaxed);
                        if datagram.first() == Some(&FEC_DATAGRAM_MAGIC) {
                            match fec_decoder.push_datagram(&datagram) {
                                Ok(Some(frame)) => {
                                    if video_tx_dgram.try_send(frame).is_err() {
                                        dropped_cnt.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                                Ok(None) => {}
                                Err(_) => {
                                    dropped_cnt.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            continue;
                        }
                        match reassembler.push_datagram(&datagram) {
                            Ok(Some(frame)) => match frame.media {
                                MediaKind::Video => {
                                    if video_tx_dgram.try_send(frame).is_err() {
                                        dropped_cnt.fetch_add(1, Ordering::Relaxed);
                                    }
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
        let conn_stats = conn.clone();
        let ctrl_stats = control_tx.clone();
        let evt_stats = event_tx.clone();
        let abr_stats = Arc::clone(&abr);
        let closed_stats = Arc::clone(&closed);
        let pending_pings_stats = Arc::clone(&pending_pings);
        let frames_stats = Arc::clone(&frames_window);
        let bytes_stats = Arc::clone(&bytes_window);
        let dropped_stats = Arc::clone(&dropped_window);
        let mut sd_stats = shutdown_rx.clone();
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

                let frames = frames_stats.swap(0, Ordering::Relaxed);
                let bytes = bytes_stats.swap(0, Ordering::Relaxed);
                let dropped = dropped_stats.swap(0, Ordering::Relaxed);

                let quic_rtt_ms = conn_stats.rtt().as_secs_f32() * 1000.0;
                let ping_rtt_us = rtt_us_atomic.load(Ordering::Relaxed);
                let rtt_ms = if quic_rtt_ms.is_finite() && quic_rtt_ms > 0.0 {
                    quic_rtt_ms
                } else if ping_rtt_us > 0 {
                    (ping_rtt_us as f32) / 1000.0
                } else {
                    0.0
                };

                // Report only observed downlink media drops (never client-side uplink path loss,
                // which would reflect Pings/ACKs rather than host-to-client video packets).
                let frame_total = frames.saturating_add(dropped);
                let loss_pct = if frame_total > 0 {
                    ((dropped as f32 / frame_total as f32) * 100.0).clamp(0.0, 100.0)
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

        // 8. Inbound Media-over-QUIC per-GOP Video Uni-Stream Reader.
        let conn_uni = conn.clone();
        let video_tx_uni = video_reorder_tx;
        let ctrl_uni = control_tx.clone();
        let active_gop_id = Arc::new(AtomicU32::new(0));
        let (active_gop_tx, _active_gop_rx) = watch::channel(0u32);
        let active_gop_tx = Arc::new(active_gop_tx);
        let last_uni_idr = last_idr_shared;
        let in_flight_uni = in_flight_stream_frame;
        let delivery_gate: Arc<Mutex<()>> = Arc::new(Mutex::new(()));
        let mut sd_uni = shutdown_rx;
        tokio::spawn(async move {
            loop {
                let mut recv = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_uni) => break,
                    res = conn_uni.accept_uni() => {
                        let Ok(stream) = res else { break; };
                        stream
                    }
                };
                let video_tx = video_tx_uni.clone();
                let ctrl = ctrl_uni.clone();
                let bytes = Arc::clone(&bytes_window);
                let dropped = Arc::clone(&dropped_window);
                let gop_atomic = Arc::clone(&active_gop_id);
                let gop_tx = Arc::clone(&active_gop_tx);
                let last_idr = Arc::clone(&last_uni_idr);
                let in_flight = Arc::clone(&in_flight_uni);
                let gate = Arc::clone(&delivery_gate);
                let mut sd_gop = sd_uni.clone();
                tokio::spawn(async move {
                    let mut stream_hdr = [0u8; VIDEO_STREAM_HEADER_LEN];
                    let hdr_ok = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut sd_gop) => {
                            let _ = recv.stop(0u32.into());
                            return;
                        }
                        res = recv.read_exact(&mut stream_hdr) => res.is_ok(),
                    };
                    if !hdr_ok || stream_hdr[0] != STREAM_TAG_VIDEO {
                        let _ = recv.stop(0u32.into());
                        return;
                    }
                    let gop_id = u32::from_be_bytes([
                        stream_hdr[1],
                        stream_hdr[2],
                        stream_hdr[3],
                        stream_hdr[4],
                    ]);
                    if gop_id == 0 {
                        let _ = recv.stop(0u32.into());
                        return;
                    }

                    // Advance active_gop_id monotonically; immediately abort stale/duplicate GOPs.
                    let accepted = loop {
                        let current = gop_atomic.load(Ordering::Acquire);
                        if gop_id <= current {
                            break false;
                        }
                        if gop_atomic
                            .compare_exchange_weak(
                                current,
                                gop_id,
                                Ordering::AcqRel,
                                Ordering::Acquire,
                            )
                            .is_ok()
                        {
                            break true;
                        }
                    };
                    if !accepted {
                        let _ = recv.stop(0u32.into());
                        return;
                    }
                    gop_tx.send_if_modified(|cur| {
                        if gop_id > *cur {
                            *cur = gop_id;
                            true
                        } else {
                            false
                        }
                    });
                    let mut gop_rx = gop_tx.subscribe();
                    bytes.fetch_add(VIDEO_STREAM_HEADER_LEN as u64, Ordering::Relaxed);

                    loop {
                        if gop_atomic.load(Ordering::Acquire) > gop_id {
                            let _ = recv.stop(0u32.into());
                            break;
                        }
                        let mut frame_hdr = [0u8; VIDEO_FRAME_RECORD_HEADER_LEN];
                        let hdr_res = tokio::select! {
                            biased;
                            _ = wait_for_shutdown(&mut sd_gop) => {
                                let _ = recv.stop(0u32.into());
                                break;
                            }
                            _ = wait_for_newer_gop(&mut gop_rx, &gop_atomic, gop_id) => {
                                let _ = recv.stop(0u32.into());
                                break;
                            }
                            res = recv.read_exact(&mut frame_hdr) => res,
                        };
                        match hdr_res {
                            Ok(()) => {}
                            Err(quinn::ReadExactError::FinishedEarly(0)) => {
                                // Clean EOF between frames (normal GOP rollover).
                                break;
                            }
                            Err(
                                quinn::ReadExactError::ReadError(quinn::ReadError::Reset(_))
                                | quinn::ReadExactError::FinishedEarly(_),
                            ) => {
                                dropped.fetch_add(1, Ordering::Relaxed);
                                request_keyframe_throttled(&gop_atomic, gop_id, &last_idr, &ctrl);
                                break;
                            }
                            Err(_) => {
                                break;
                            }
                        }

                        let payload_len = u32::from_be_bytes([
                            frame_hdr[0],
                            frame_hdr[1],
                            frame_hdr[2],
                            frame_hdr[3],
                        ]) as usize;
                        let frame_id = u32::from_be_bytes([
                            frame_hdr[4],
                            frame_hdr[5],
                            frame_hdr[6],
                            frame_hdr[7],
                        ]);
                        let timestamp_us = u32::from_be_bytes([
                            frame_hdr[8],
                            frame_hdr[9],
                            frame_hdr[10],
                            frame_hdr[11],
                        ]);
                        let Ok(codec) = CodecId::try_from(frame_hdr[12]) else {
                            let _ = recv.stop(0u32.into());
                            break;
                        };
                        if !matches!(codec, CodecId::H264 | CodecId::Hevc) {
                            let _ = recv.stop(0u32.into());
                            break;
                        }
                        let flags = frame_hdr[13];
                        if (flags & !VIDEO_FRAME_FLAG_KEYFRAME) != 0 {
                            let _ = recv.stop(0u32.into());
                            break;
                        }
                        let is_keyframe = (flags & VIDEO_FRAME_FLAG_KEYFRAME) != 0;
                        if payload_len == 0 || payload_len > MAX_FRAME_BYTES {
                            let _ = recv.stop(0u32.into());
                            break;
                        }

                        let _in_flight_guard = if gop_atomic.load(Ordering::Acquire) == gop_id {
                            Some(InFlightStreamFrameGuard::enter(
                                Arc::clone(&in_flight),
                                gop_id,
                                frame_id,
                            ))
                        } else {
                            None
                        };

                        let mut payload = vec![0u8; payload_len];
                        let body_res = tokio::select! {
                            biased;
                            _ = wait_for_shutdown(&mut sd_gop) => {
                                let _ = recv.stop(0u32.into());
                                break;
                            }
                            _ = wait_for_newer_gop(&mut gop_rx, &gop_atomic, gop_id) => {
                                let _ = recv.stop(0u32.into());
                                break;
                            }
                            res = recv.read_exact(&mut payload) => res,
                        };
                        match body_res {
                            Ok(()) => {}
                            Err(
                                quinn::ReadExactError::ReadError(quinn::ReadError::Reset(_))
                                | quinn::ReadExactError::FinishedEarly(_),
                            ) => {
                                dropped.fetch_add(1, Ordering::Relaxed);
                                request_keyframe_throttled(&gop_atomic, gop_id, &last_idr, &ctrl);
                                break;
                            }
                            Err(_) => {
                                break;
                            }
                        }

                        let frame = AssembledFrame {
                            frame_id,
                            timestamp_us,
                            media: MediaKind::Video,
                            codec,
                            is_keyframe,
                            payload,
                        };
                        // Serialize GOP freshness check + reorder enqueue so an older GOP task can
                        // never push a stale P-frame after a newer GOP's IDR has been enqueued.
                        let stale_gop = {
                            let _guard = gate.lock().unwrap_or_else(|e| e.into_inner());
                            if gop_atomic.load(Ordering::Acquire) > gop_id {
                                true
                            } else {
                                bytes.fetch_add(
                                    (VIDEO_FRAME_RECORD_HEADER_LEN + payload_len) as u64,
                                    Ordering::Relaxed,
                                );
                                if video_tx.try_send(frame).is_err() {
                                    dropped.fetch_add(1, Ordering::Relaxed);
                                    request_keyframe_throttled(&gop_atomic, gop_id, &last_idr, &ctrl);
                                }
                                false
                            }
                        };
                        if stale_gop {
                            let _ = recv.stop(0u32.into());
                            break;
                        }
                    }
                });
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
                mouse_datagram_seq,
                mouse_retransmit_state,
                mouse_retransmit_notify,
                file_sync_handler,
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
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }

        // TwinDesk tdv2 Zero-HoL Mouse Datagram Lane (client -> host):
        // bypasses reliable stream Head-of-Line blocking and schedules +8ms/+24ms
        // resting-position retransmits on a single per-session background task.
        if let InputEvent::MouseMoveAbs { x_norm, y_norm } = event {
            if self
                .conn
                .max_datagram_size()
                .is_some_and(|max| max >= INPUT_DATAGRAM_LEN)
            {
                let seq = self.mouse_datagram_seq.fetch_add(1, Ordering::Relaxed) + 1;
                let pkt = encode_mouse_move_datagram(seq, x_norm, y_norm);
                match self.conn.send_datagram(Bytes::copy_from_slice(&pkt)) {
                    Ok(()) => {
                        if let Ok(mut guard) = self.mouse_retransmit_state.lock() {
                            if guard.is_none_or(|prev| seq > prev.seq) {
                                *guard = Some(PendingMouseDatagram {
                                    seq,
                                    x_norm,
                                    y_norm,
                                    sent_at: Instant::now(),
                                    retransmits_sent: 0,
                                    unconfirmed: true,
                                });
                            }
                        }
                        self.mouse_retransmit_notify.notify_one();
                        return Ok(());
                    }
                    Err(quinn::SendDatagramError::ConnectionLost(_)) => {
                        return Err(TransportError::ChannelClosed);
                    }
                    Err(
                        quinn::SendDatagramError::UnsupportedByPeer
                        | quinn::SendDatagramError::Disabled
                        | quinn::SendDatagramError::TooLarge,
                    ) => {
                        // Fall through to reliable stream and suppress stale datagram retransmits.
                    }
                }
            }
            if let Ok(mut guard) = self.mouse_retransmit_state.lock() {
                *guard = None;
            }
        }

        // Fence: clicks, wheel scrolls, and keystrokes on the reliable stream must never
        // overtake the most recent unconfirmed datagram mouse position.
        let needs_mouse_fence = matches!(
            event,
            InputEvent::MouseButton { .. }
                | InputEvent::MouseScroll { .. }
                | InputEvent::Key { .. }
                | InputEvent::TextInput { .. }
        );
        if needs_mouse_fence {
            let has_unconfirmed = self
                .mouse_retransmit_state
                .lock()
                .ok()
                .is_some_and(|guard| guard.is_some_and(|p| p.unconfirmed));
            if has_unconfirmed {
                let fence_permit = self
                    .input_tx
                    .try_reserve()
                    .map_err(|_| TransportError::ChannelClosed)?;
                match self.input_tx.try_reserve() {
                    Ok(event_permit) => {
                        let fence_pos =
                            self.mouse_retransmit_state
                                .lock()
                                .ok()
                                .and_then(|mut guard| {
                                    let pending = guard.as_mut()?;
                                    if pending.unconfirmed {
                                        pending.unconfirmed = false;
                                        pending.retransmits_sent =
                                            MOUSE_RETRANSMIT_DELAYS.len() as u8;
                                        Some((pending.x_norm, pending.y_norm))
                                    } else {
                                        None
                                    }
                                });
                        if let Some((x_norm, y_norm)) = fence_pos {
                            fence_permit.send(InputEvent::MouseMoveAbs { x_norm, y_norm });
                        } else {
                            drop(fence_permit);
                        }
                        event_permit.send(event);
                        return Ok(());
                    }
                    Err(mpsc::error::TrySendError::Full(())) => {
                        fence_permit.send(event);
                        return Ok(());
                    }
                    Err(mpsc::error::TrySendError::Closed(())) => {
                        return Err(TransportError::ChannelClosed);
                    }
                }
            }
        }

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

    pub fn switch_display(&self, display_index: u8) -> Result<(), TransportError> {
        let msg = ControlMessage::SwitchDisplay { display_index };
        msg.validate()?;
        self.control_tx
            .try_send(msg)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn request_resolution_mode(
        &self,
        mode: ResolutionRequestMode,
    ) -> Result<(), TransportError> {
        let msg = ControlMessage::RequestResolutionMode { mode };
        msg.validate()?;
        self.control_tx
            .try_send(msg)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn set_audio_mute(&self, muted: bool) -> Result<(), TransportError> {
        let msg = ControlMessage::SetAudioMute { muted };
        msg.validate()?;
        self.control_tx
            .try_send(msg)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn send_power_action(&self, action: RemotePowerAction) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::PowerAction { action };
        msg.validate()?;
        self.control_tx
            .try_send(msg)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn set_host_volume(&self, level_percent: u8, muted: bool) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::SetHostVolume {
            level_percent,
            muted,
        };
        msg.validate()?;
        self.control_tx
            .try_send(msg)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn send_media_action(&self, action: RemoteMediaAction) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::MediaAction { action };
        msg.validate()?;
        self.control_tx
            .try_send(msg)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn send_open_url(&self, url: String) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let clean_url = validate_safe_http_url(&url)?;
        let msg = ControlMessage::OpenUrl { url: clean_url };
        msg.validate()?;
        self.control_tx
            .try_send(msg)
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub fn set_kvm_only_mode(&self, kvm_only: bool) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::SetSessionMode { kvm_only };
        msg.validate()?;
        self.control_tx
            .try_send(msg)
            .map_err(|_| TransportError::ChannelClosed)
    }

    #[cfg(test)]
    pub(crate) fn quic_udp_tx_bytes(&self) -> u64 {
        self.conn.stats().udp_tx.bytes
    }

    #[cfg(test)]
    pub(crate) fn quic_udp_rx_bytes(&self) -> u64 {
        self.conn.stats().udp_rx.bytes
    }

    /// Registers an async handler for incoming host-initiated [`STREAM_TAG_FILE_TRANSFER`] (`0x05`)
    /// bi-streams (e.g. files copied with Ctrl+C on the Host and pushed to the Client).
    pub fn set_file_sync_handler(&self, handler: Option<FileSyncStreamHandler>) {
        if let Ok(mut guard) = self.file_sync_handler.lock() {
            *guard = handler;
        }
    }

    /// Opens an outbound [`STREAM_TAG_FILE_TRANSFER`] (`0x05`) bi-stream to the Host for
    /// `PushStart`, `ListDir`, or `PullStart`. Writes the `0x05` stream tag byte before returning.
    pub async fn open_file_transfer_stream(
        &self,
    ) -> Result<(quinn::SendStream, quinn::RecvStream), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::NotConnected);
        }
        let (mut send, recv) = self
            .conn
            .open_bi()
            .await
            .map_err(|e| TransportError::Stream(e.to_string()))?;
        send.write_all(&[STREAM_TAG_FILE_TRANSFER]).await?;
        Ok((send, recv))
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

        // 3. Send a 16 KB synthetic keyframe over the Media-over-QUIC video uni-stream.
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
        let ev2 = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = host_events.recv().await {
                if matches!(ev, HostEvent::ClientConnected(_)) {
                    return ev;
                }
            }
            panic!("host event stream ended before Client-B connected");
        })
        .await
        .expect("ev2");
        assert!(matches!(ev2, HostEvent::ClientConnected(ref p) if p.client_name == "Client-B"));

        drop(client_a);
        // No ClientDisconnected should be emitted for the already-replaced Client-A.
        let deadline = tokio::time::Instant::now() + Duration::from_millis(200);
        while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, host_events.recv()).await {
            assert!(
                !matches!(ev, HostEvent::ClientDisconnected { .. }),
                "replaced client must not emit spurious ClientDisconnected"
            );
        }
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

    #[tokio::test]
    async fn moq_video_uni_stream_gop_rollover_and_audio_datagram_end_to_end() {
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
                default_codec: CodecId::Hevc,
                width: 1920,
                height: 1080,
                fps: 60,
                require_pairing_code: false,
            },
        )
        .expect("bind host");
        let addr = server.local_addr();

        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "Pixel-MoQ".to_owned(),
            preferred_codec: CodecId::Hevc,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: None,
        };

        let (client, mut client_events) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            hello,
            QualityProfile::CellularLow,
        )
        .await
        .expect("connect");

        // Verify ClientConnected AND immediate initial profile BitrateHint (2500 kbps).
        let mut got_connected = false;
        let mut initial_hint_kbps = None;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !(got_connected && initial_hint_kbps.is_some()) {
                match host_events.recv().await {
                    Some(HostEvent::ClientConnected(_)) => got_connected = true,
                    Some(HostEvent::BitrateHint { target_kbps }) => {
                        initial_hint_kbps = Some(target_kbps);
                    }
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("connected + initial bitrate hint");
        assert!(got_connected);
        assert_eq!(
            initial_hint_kbps,
            Some(QualityProfile::CellularLow.params().initial_kbps)
        );

        // GOP 1: Keyframe (64 KiB) + P-frame (8 KiB) over video uni-stream, plus Opus audio datagram.
        let gop1_idr: Vec<u8> = (0..65_536usize).map(|i| ((i * 7) % 251) as u8).collect();
        let gop1_p: Vec<u8> = (0..8_192usize).map(|i| ((i * 13 + 3) % 251) as u8).collect();
        let opus_pkt: Vec<u8> = (0..120usize).map(|i| (i as u8).wrapping_mul(5)).collect();

        let idr_chunks = server
            .send_media_frame(1, 16_666, MediaKind::Video, CodecId::Hevc, true, &gop1_idr)
            .await
            .expect("send gop1 keyframe");
        assert!(idr_chunks > 1);
        let p_chunks = server
            .send_media_frame(2, 33_333, MediaKind::Video, CodecId::Hevc, false, &gop1_p)
            .await
            .expect("send gop1 p-frame");
        assert!(p_chunks > 1);
        let audio_dgrams = server
            .send_media_frame(1, 20_000, MediaKind::Audio, CodecId::Opus, false, &opus_pkt)
            .await
            .expect("send audio datagram");
        assert_eq!(audio_dgrams, 1);

        let mut gop1_videos = Vec::new();
        let mut got_audio = None;
        tokio::time::timeout(Duration::from_secs(3), async {
            while gop1_videos.len() < 2 || got_audio.is_none() {
                match client_events.recv().await {
                    Some(ClientEvent::VideoFrame(frame)) => gop1_videos.push(frame),
                    Some(ClientEvent::AudioFrame(frame)) => got_audio = Some(frame),
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("receive gop1 frames + audio");

        assert_eq!(gop1_videos.len(), 2);
        assert_eq!(gop1_videos[0].frame_id, 1);
        assert_eq!(gop1_videos[0].codec, CodecId::Hevc);
        assert!(gop1_videos[0].is_keyframe);
        assert_eq!(gop1_videos[0].payload, gop1_idr);

        assert_eq!(gop1_videos[1].frame_id, 2);
        assert_eq!(gop1_videos[1].codec, CodecId::Hevc);
        assert!(!gop1_videos[1].is_keyframe);
        assert_eq!(gop1_videos[1].payload, gop1_p);

        let audio = got_audio.expect("audio frame");
        assert_eq!(audio.frame_id, 1);
        assert_eq!(audio.media, MediaKind::Audio);
        assert_eq!(audio.codec, CodecId::Opus);
        assert_eq!(audio.payload, opus_pkt);

        // GOP 2 rollover: new keyframe opens a fresh uni-stream and finishes GOP 1 cleanly.
        let gop2_idr: Vec<u8> = (0..49_152usize).map(|i| ((i * 11 + 1) % 251) as u8).collect();
        let gop2_p: Vec<u8> = (0..4_096usize).map(|i| ((i * 17 + 9) % 251) as u8).collect();
        server
            .send_media_frame(3, 50_000, MediaKind::Video, CodecId::Hevc, true, &gop2_idr)
            .await
            .expect("send gop2 keyframe");
        server
            .send_media_frame(4, 66_666, MediaKind::Video, CodecId::Hevc, false, &gop2_p)
            .await
            .expect("send gop2 p-frame");

        let mut gop2_videos = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            while gop2_videos.len() < 2 {
                match client_events.recv().await {
                    Some(ClientEvent::VideoFrame(frame)) => gop2_videos.push(frame),
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("receive gop2 rollover frames");

        assert_eq!(gop2_videos.len(), 2);
        assert_eq!(gop2_videos[0].frame_id, 3);
        assert!(gop2_videos[0].is_keyframe);
        assert_eq!(gop2_videos[0].payload, gop2_idr);
        assert_eq!(gop2_videos[1].frame_id, 4);
        assert!(!gop2_videos[1].is_keyframe);
        assert_eq!(gop2_videos[1].payload, gop2_p);

        // Invalid video payload/codec checks.
        assert!(server
            .send_media_frame(5, 83_333, MediaKind::Video, CodecId::Opus, true, &gop2_p)
            .await
            .is_err());
        assert!(server
            .send_media_frame(5, 83_333, MediaKind::Video, CodecId::Hevc, true, &[])
            .await
            .is_err());

        client.disconnect("test complete");
        server.shutdown().await;
    }

    #[tokio::test]
    async fn auth_hook_supports_view_only_full_control_and_non_lockout_deny() {
        use crate::protocol::SystemCommand;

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

        server.set_auth_hook(Some(Arc::new(|req: IncomingAuthRequest| {
            match req.provided_code.as_str() {
                "FRIEND-VIEW" => HostAuthDecision::AllowViewOnly,
                "FRIEND-FULL" => HostAuthDecision::AllowFullControl,
                "FRIEND-DENY" => HostAuthDecision::Deny("Rifiutato dall'host".to_owned()),
                _ => HostAuthDecision::Deny("invalid pairing code".to_owned()),
            }
        })));

        let addr = server.local_addr();
        let make_hello = |code: &str| ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: "Friend-PC".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some(code.to_owned()),
        };

        // 1. Host-denied friend (> PAIRING_MAX_FAILURES times) must NOT lock out the IP.
        for _ in 0..=PAIRING_MAX_FAILURES {
            let err = QuicClientSession::connect(
                addr,
                Some(&valid_fp),
                make_hello("FRIEND-DENY"),
                QualityProfile::Balanced,
            )
            .await;
            assert!(matches!(err, Err(TransportError::Handshake(_))));
        }

        // 2. View-Only friend connects cleanly, but remote input AND bidirectional clipboard are blocked.
        let (view_client, mut view_evts) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("FRIEND-VIEW"),
            QualityProfile::Balanced,
        )
        .await
        .expect("view-only friend connects");

        let ev = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("connect event")
            .expect("some");
        assert!(matches!(ev, HostEvent::ClientConnected(_)));

        view_client
            .send_input(InputEvent::SystemCommand {
                command: SystemCommand::SendCtrlAltDel,
            })
            .expect("send input on view-only");
        view_client
            .send_clipboard(ClipboardPayload::Text {
                hash: 1,
                content: "client-clip-blocked".to_owned(),
            })
            .expect("send clipboard on view-only");
        view_client
            .switch_display(1)
            .expect("send switch_display on view-only");
        view_client
            .request_resolution_mode(ResolutionRequestMode::Fixed {
                width: 1280,
                height: 720,
            })
            .expect("send resolution mode on view-only");
        server
            .send_clipboard(ClipboardPayload::Text {
                hash: 2,
                content: "host-otp-secret".to_owned(),
            })
            .await
            .expect("host send_clipboard succeeds silently");
        view_client.request_keyframe().expect("request keyframe");

        let mut got_idr = false;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, host_events.recv()).await {
            match ev {
                HostEvent::Input(_) => panic!("view-only session must discard remote input"),
                HostEvent::ClipboardReceived(_) => {
                    panic!("view-only session must discard remote clipboard")
                }
                HostEvent::SwitchDisplayRequested(_) => {
                    panic!("view-only session must discard display switch")
                }
                HostEvent::ResolutionModeRequested(_) => {
                    panic!("view-only session must discard resolution mode change")
                }
                HostEvent::KeyframeRequested => got_idr = true,
                _ => {}
            }
        }
        assert!(got_idr);
        let client_clip_deadline = tokio::time::Instant::now() + Duration::from_millis(120);
        while let Ok(Some(ev)) =
            tokio::time::timeout_at(client_clip_deadline, view_evts.recv()).await
        {
            assert!(
                !matches!(ev, ClientEvent::ClipboardReceived(_)),
                "view-only client must never receive host clipboard"
            );
        }
        view_client.disconnect("done view-only");

        // 3. Full-control friend receives SystemCommand::SendCtrlAltDel.
        let (full_client, _full_evts) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("FRIEND-FULL"),
            QualityProfile::Balanced,
        )
        .await
        .expect("full-control friend connects");

        full_client
            .send_input(InputEvent::SystemCommand {
                command: SystemCommand::SendCtrlAltDel,
            })
            .expect("send ctrl-alt-del");

        let mut got_cad = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = host_events.recv().await {
                if matches!(
                    ev,
                    HostEvent::Input(InputEvent::SystemCommand {
                        command: SystemCommand::SendCtrlAltDel
                    })
                ) {
                    got_cad = true;
                    break;
                }
            }
        })
        .await
        .expect("received ctrl-alt-del");
        assert!(got_cad);

        full_client.disconnect("done");
        server.shutdown().await;
    }

    #[tokio::test]
    async fn bind_with_socket_and_connect_with_socket_work_on_prebound_udp() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();

        let host_sock = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind host udp");
        let expected_addr = host_sock.local_addr().expect("host addr");
        let client_sock = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind client udp");

        let (server, mut host_events) = QuicHostServer::bind_with_socket(
            host_sock,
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
        .await
        .expect("bind_with_socket");
        assert_eq!(server.local_addr(), expected_addr);

        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "P2P-Phone".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: None,
        };

        let (client, _client_events) = QuicClientSession::connect_with_socket(
            client_sock,
            expected_addr,
            Some(&valid_fp),
            hello,
            QualityProfile::Auto,
        )
        .await
        .expect("connect_with_socket");

        let ev = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("host connect event")
            .expect("some");
        assert!(matches!(ev, HostEvent::ClientConnected(ref p) if p.client_name == "P2P-Phone"));

        client.disconnect("done");
        server.shutdown().await;
    }

    #[tokio::test]
    async fn mux_udp_socket_demuxes_signaling_and_punch_while_serving_quic_on_same_port() {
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
        .expect("bind mux server");

        let host_addr = server.local_addr();
        let mut sig_rx = server.take_signaling_rx().expect("take signaling_rx once");
        assert!(server.take_signaling_rx().is_none());

        let mock_sig = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind mock sig");
        let mock_sig_addr = mock_sig.local_addr().expect("mock sig addr");
        server.set_signaling_peer(Some(mock_sig_addr));

        // 1. Outbound raw UDP leaves from the exact same QUIC host port.
        server
            .send_raw_udp(mock_sig_addr, b"SIG_REG_TEST")
            .expect("send_raw_udp");
        let mut buf = [0u8; 64];
        let (n, from) = tokio::time::timeout(Duration::from_secs(2), mock_sig.recv_from(&mut buf))
            .await
            .expect("mock sig recv timeout")
            .expect("mock sig recv");
        assert_eq!(from, host_addr);
        assert_eq!(&buf[..n], b"SIG_REG_TEST");

        // 2. Inbound signaling reply & punch datagram are demuxed onto signaling_rx.
        mock_sig
            .send_to(b"SIG_REPLY_OK", host_addr)
            .await
            .expect("mock sig send");
        let punch_sender = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind punch sender");
        let punch_addr = punch_sender.local_addr().expect("punch addr");
        punch_sender
            .send_to(MUX_PUNCH_MAGIC, host_addr)
            .await
            .expect("send punch");

        let mut got_sig = false;
        let mut got_punch = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !(got_sig && got_punch) {
                match sig_rx.recv().await {
                    Some((src, data)) if src == mock_sig_addr && data == b"SIG_REPLY_OK" => {
                        got_sig = true;
                    }
                    Some((src, data)) if src == punch_addr && data == MUX_PUNCH_MAGIC => {
                        got_punch = true;
                    }
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("demux signaling + punch");
        assert!(got_sig && got_punch);

        // 3. Real QUIC client connects on the exact same muxed socket with short open_timeout.
        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: "Mux-Client".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: None,
        };
        let (client, _client_evts) = QuicClientSession::connect_with_options(
            None,
            host_addr,
            Some(&valid_fp),
            hello,
            QualityProfile::Auto,
            Duration::from_secs(2),
        )
        .await
        .expect("connect_with_options succeeds on muxed socket");

        let ev = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("host connect event")
            .expect("some");
        assert!(matches!(ev, HostEvent::ClientConnected(ref p) if p.client_name == "Mux-Client"));

        client.disconnect("done");
        server.shutdown().await;
    }

    #[test]
    fn video_reorder_buffer_orders_out_of_order_and_expires_gaps() {
        let make_frame = |id: u32, key: bool| AssembledFrame {
            frame_id: id,
            timestamp_us: id * 16_666,
            media: MediaKind::Video,
            codec: CodecId::H264,
            is_keyframe: key,
            payload: vec![id as u8; 64],
        };

        let mut buf = VideoReorderBuffer::default();
        let t0 = Instant::now();

        // P-frame 2 arriving before initial IDR 1 is held, then drained immediately when IDR 1 arrives.
        let r2 = buf.push(make_frame(2, false), t0);
        assert!(r2.ready.is_empty());
        assert!(!r2.request_keyframe);
        let r1 = buf.push(make_frame(1, true), t0 + Duration::from_millis(1));
        assert_eq!(
            r1.ready.iter().map(|f| f.frame_id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert!(buf.next_deadline().is_none());

        // Out-of-order P-frames 4 then 3 deliver [3, 4] in monotonic order.
        let r4 = buf.push(make_frame(4, false), t0 + Duration::from_millis(2));
        assert!(r4.ready.is_empty());
        assert!(buf.next_deadline().is_some());
        let r3 = buf.push(make_frame(3, false), t0 + Duration::from_millis(4));
        assert_eq!(
            r3.ready.iter().map(|f| f.frame_id).collect::<Vec<_>>(),
            vec![3, 4]
        );
        assert!(buf.next_deadline().is_none());

        // Missing frame 5 causes frame 6 to expire after `VIDEO_REORDER_MAX_HOLD` and request a keyframe.
        let arrived_6 = t0 + Duration::from_millis(10);
        let r6 = buf.push(make_frame(6, false), arrived_6);
        assert!(r6.ready.is_empty());
        let not_yet = buf.flush_expired(arrived_6 + Duration::from_millis(20), None);
        assert!(!not_yet.request_keyframe);
        let past_hold = arrived_6 + VIDEO_REORDER_MAX_HOLD + Duration::from_millis(1);
        // If frame 5 is actively streaming over a reliable MoQ uni-stream, frame 6 is deferred.
        let deferred = buf.flush_expired(past_hold, Some(5));
        assert!(!deferred.request_keyframe);
        assert_eq!(deferred.dropped, 0);
        // Once frame 5 is no longer in flight (lost datagram), frame 6 expires immediately.
        let expired = buf.flush_expired(past_hold, None);
        assert_eq!(expired.dropped, 1);
        assert!(expired.request_keyframe);
        assert!(buf.next_deadline().is_none());

        // Recovery IDR frame 8 supersedes the gap immediately without waiting.
        let r8 = buf.push(
            make_frame(8, true),
            past_hold + Duration::from_millis(4),
        );
        assert_eq!(
            r8.ready.iter().map(|f| f.frame_id).collect::<Vec<_>>(),
            vec![8]
        );
        assert!(!r8.request_keyframe);
    }

    #[tokio::test]
    async fn hybrid_fec_datagram_video_and_v08_controls_end_to_end() {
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
                require_pairing_code: false,
            },
        )
        .expect("bind host");
        let addr = server.local_addr();

        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: "FEC-Client".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 2560,
            max_height: 1440,
            max_fps: 60,
            pairing_code: None,
        };

        server.set_fec_enabled(true);
        let (client, mut client_events) = QuicClientSession::connect_with_config(
            None,
            addr,
            Some(&valid_fp),
            hello.clone(),
            QualityProfile::LanUltra,
            ClientConnectOptions {
                open_timeout: Duration::from_secs(2),
                fec_enabled: true,
            },
        )
        .await
        .expect("connect fec client");

        // Wait until host receives ClientCapabilities { supports_fec: true }.
        tokio::time::timeout(Duration::from_secs(2), async {
            while !server.is_fec_active_for_client() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("host activates FEC for capable client");

        // Host sends IDR over MoQ uni-stream + P-frame <= 48 KiB over FEC datagrams + large P-frame > 48 KiB over MoQ.
        let idr: Vec<u8> = (0..64_000usize).map(|i| ((i * 7) % 251) as u8).collect();
        let fec_p: Vec<u8> = (0..12_000usize).map(|i| ((i * 11 + 5) % 251) as u8).collect();
        let big_p: Vec<u8> = (0..60_000usize).map(|i| ((i * 13 + 3) % 251) as u8).collect();

        server
            .send_media_frame(1, 16_666, MediaKind::Video, CodecId::H264, true, &idr)
            .await
            .expect("send IDR");
        let fec_dgrams = server
            .send_media_frame(2, 33_333, MediaKind::Video, CodecId::H264, false, &fec_p)
            .await
            .expect("send FEC P-frame");
        // 12000B -> 11 data shards + 2 parity shards = 13 FEC datagrams.
        assert_eq!(fec_dgrams, 13);
        server
            .send_media_frame(3, 50_000, MediaKind::Video, CodecId::H264, false, &big_p)
            .await
            .expect("send large P-frame");

        // Send host display list & telemetry to client.
        let displays = vec![
            DisplayInfo {
                index: 0,
                name: "Primary".to_owned(),
                width: 2560,
                height: 1440,
                is_primary: true,
            },
            DisplayInfo {
                index: 1,
                name: "Side".to_owned(),
                width: 1920,
                height: 1080,
                is_primary: false,
            },
        ];
        server
            .send_display_list(displays.clone(), 0)
            .await
            .expect("send display list");
        server
            .send_host_telemetry(1_100, 3_800, 0, 2, true, true)
            .await
            .expect("send telemetry");

        let mut received_videos = Vec::new();
        let mut got_displays = None;
        let mut got_telemetry = false;
        let recv_res = tokio::time::timeout(Duration::from_secs(3), async {
            while received_videos.len() < 3 || got_displays.is_none() || !got_telemetry {
                match client_events.recv().await {
                    Some(ClientEvent::VideoFrame(f)) => received_videos.push(f),
                    Some(ClientEvent::DisplayListUpdated {
                        displays: d,
                        active_index,
                    }) => got_displays = Some((d, active_index)),
                    Some(ClientEvent::HostTelemetryUpdated {
                        capture_us: 1_100,
                        encode_us: 3_800,
                        active_display: 0,
                        display_count: 2,
                        zero_copy: true,
                        fec_active: true,
                    }) => got_telemetry = true,
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await;
        assert!(
            recv_res.is_ok(),
            "receive hybrid video + displays + telemetry timed out: videos={:?}, displays={}, telemetry={}",
            received_videos.iter().map(|f| f.frame_id).collect::<Vec<_>>(),
            got_displays.is_some(),
            got_telemetry,
        );

        // Verify strict monotonic delivery [1, 2, 3] with exact payloads.
        assert_eq!(
            received_videos.iter().map(|f| f.frame_id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(received_videos[0].payload, idr);
        assert_eq!(received_videos[1].payload, fec_p);
        assert_eq!(received_videos[2].payload, big_p);
        assert_eq!(got_displays, Some((displays, 0)));
        assert!(got_telemetry);

        // Client -> Host v0.8 controls: switch_display, request_resolution_mode, set_audio_mute.
        client.switch_display(1).expect("switch_display");
        client
            .request_resolution_mode(ResolutionRequestMode::Fixed {
                width: 1920,
                height: 1080,
            })
            .expect("request_resolution_mode");
        client.set_audio_mute(true).expect("set_audio_mute");

        let mut got_switch = false;
        let mut got_res = false;
        let mut got_mute = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !(got_switch && got_res && got_mute) {
                match host_events.recv().await {
                    Some(HostEvent::SwitchDisplayRequested(1)) => got_switch = true,
                    Some(HostEvent::ResolutionModeRequested(ResolutionRequestMode::Fixed {
                        width: 1920,
                        height: 1080,
                    })) => got_res = true,
                    Some(HostEvent::AudioMuteChanged(true)) => got_mute = true,
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("host receives v0.8 controls");
        assert!(got_switch && got_res && got_mute);

        // Toggling host FEC off disables active FEC immediately.
        server.set_fec_enabled(false);
        assert!(!server.is_fec_active_for_client());
        server.set_fec_enabled(true);
        assert!(server.is_fec_active_for_client());

        // Client connecting with fec_enabled = false disables FEC negotiation.
        client.disconnect("switch to non-fec client");
        let (no_fec_client, _evts2) = QuicClientSession::connect_with_config(
            None,
            addr,
            Some(&valid_fp),
            hello,
            QualityProfile::Auto,
            ClientConnectOptions {
                open_timeout: Duration::from_secs(2),
                fec_enabled: false,
            },
        )
        .await
        .expect("connect non-fec client");
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!server.is_fec_active_for_client());

        no_fec_client.disconnect("done");
        server.shutdown().await;
    }

    #[tokio::test]
    async fn v09_ag_sync_push_listdir_pull_sha_mismatch_rich_clipboard_and_view_only() {
        use crate::file_sync::{
            generate_transfer_id, handle_incoming_file_sync_stream, request_list_dir,
            request_pull_stream, scan_paths_for_transfer, send_push_stream, write_sync_msg,
            FileRecordHeader, FileRecordTrailer, FileStreamHeader, FileSyncError,
            IncomingFileSyncConfig, PushComplete, ReceivedPushResult, VELOX_BACKUPS_DIR,
            VELOX_STAGING_PREFIX,
        };

        let base = std::env::temp_dir().join(format!(
            "velox_quic_sync_test_{}_{}",
            std::process::id(),
            generate_transfer_id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let client_proj = base.join("client_src/DemoProj");
        let host_rx_dir = base.join("host_rx");
        let client_pull_dir = base.join("client_pull");
        let client_rx_dir = base.join("client_rx");
        std::fs::create_dir_all(client_proj.join("src")).expect("src");
        std::fs::create_dir_all(client_proj.join(".git")).expect(".git");
        std::fs::create_dir_all(client_proj.join(".agent")).expect(".agent");
        std::fs::create_dir_all(client_proj.join("node_modules/pkg")).expect("nm");
        std::fs::create_dir_all(client_proj.join("target/debug")).expect("target");
        std::fs::create_dir_all(&host_rx_dir).expect("host_rx");
        std::fs::create_dir_all(&client_pull_dir).expect("client_pull");
        std::fs::create_dir_all(&client_rx_dir).expect("client_rx");

        let large_code = "let x = 42;\n".repeat(12_000); // > 140 KiB, multi-chunk
        std::fs::write(client_proj.join("src/main.rs"), large_code.as_bytes()).expect("main.rs");
        std::fs::write(client_proj.join(".git/HEAD"), b"ref: refs/heads/main\n").expect("HEAD");
        std::fs::write(client_proj.join(".agent/notes.md"), b"# Notes").expect("agent");
        std::fs::write(client_proj.join(".env"), b"KEY=VALUE").expect(".env");
        std::fs::write(client_proj.join("PROJECT_GRAPH.md"), b"# Graph").expect("graph");
        std::fs::write(client_proj.join("src/empty.txt"), b"").expect("empty file");
        std::fs::write(client_proj.join("node_modules/pkg/a.js"), b"junk").expect("nm");
        std::fs::write(client_proj.join("target/debug/bin.exe"), b"junk").expect("target");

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

        server.set_auth_hook(Some(Arc::new(|req: IncomingAuthRequest| {
            match req.provided_code.as_str() {
                "FULL" => HostAuthDecision::AllowFullControl,
                "VIEW" => HostAuthDecision::AllowViewOnly,
                _ => HostAuthDecision::Deny("denied".to_owned()),
            }
        })));

        let host_pushed_log: Arc<Mutex<Vec<ReceivedPushResult>>> = Arc::new(Mutex::new(Vec::new()));
        let host_rx_for_handler = host_rx_dir.clone();
        let host_log_for_handler = Arc::clone(&host_pushed_log);
        server.set_file_sync_handler(Some(Arc::new(move |send, recv| {
            let rx_dir = host_rx_for_handler.clone();
            let log = Arc::clone(&host_log_for_handler);
            Box::pin(async move {
                let _ = handle_incoming_file_sync_stream(
                    send,
                    recv,
                    IncomingFileSyncConfig {
                        receive_dir: Some(rx_dir.clone()),
                        allow_push: true,
                        allow_browse_and_pull: true,
                        allowed_browse_roots: Some(vec![rx_dir]),
                        path_filter: None,
                        cancel: None,
                        on_progress: None,
                        on_push_received: Some(Arc::new(move |res| {
                            if let Ok(mut g) = log.lock() {
                                g.push(res);
                            }
                        })),
                        fs_scope: None,
                    },
                )
                .await;
            })
        })));

        let addr = server.local_addr();
        let make_hello = |code: &str| ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "Sync-Client".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some(code.to_owned()),
        };

        // 1. Connect full-control client & register inbound file sync handler on client too.
        let (client, mut client_events) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("FULL"),
            QualityProfile::Auto,
        )
        .await
        .expect("connect full client");

        let client_received_push: Arc<Mutex<Option<ReceivedPushResult>>> =
            Arc::new(Mutex::new(None));
        let client_rx_for_handler = client_rx_dir.clone();
        let client_log_for_handler = Arc::clone(&client_received_push);
        client.set_file_sync_handler(Some(Arc::new(move |send, recv| {
            let rx_dir = client_rx_for_handler.clone();
            let slot = Arc::clone(&client_log_for_handler);
            Box::pin(async move {
                let _ = handle_incoming_file_sync_stream(
                    send,
                    recv,
                    IncomingFileSyncConfig {
                        receive_dir: Some(rx_dir),
                        allow_push: true,
                        allow_browse_and_pull: false,
                        allowed_browse_roots: None,
                        path_filter: None,
                        cancel: None,
                        on_progress: None,
                        on_push_received: Some(Arc::new(move |res| {
                            if let Ok(mut g) = slot.lock() {
                                *g = Some(res);
                            }
                        })),
                        fs_scope: None,
                    },
                )
                .await;
            })
        })));

        let connected = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("host connect event")
            .expect("some");
        assert!(matches!(connected, HostEvent::ClientConnected(_)));

        // 2. Push project with smart_exclude = true -> verifies node_modules & target skipped,
        // .git/.agent/.env/PROJECT_GRAPH.md/src/main.rs transferred with exact SHA-256.
        let bundle = scan_paths_for_transfer(std::slice::from_ref(&client_proj), true)
            .expect("scan project");
        assert_eq!(bundle.excluded_dirs_count, 2);

        let (send, recv) = client
            .open_file_transfer_stream()
            .await
            .expect("open push stream");
        let ack = send_push_stream(
            send,
            recv,
            generate_transfer_id(),
            &bundle,
            true,
            false,
            None,
            None,
        )
        .await
        .expect("push project");
        assert!(ack.ok);
        assert!(ack.backup_dir.is_none());
        assert_eq!(
            std::fs::read_to_string(host_rx_dir.join("DemoProj/src/main.rs")).expect("read main"),
            large_code
        );
        assert!(host_rx_dir.join("DemoProj/.git/HEAD").is_file());
        assert!(host_rx_dir.join("DemoProj/.agent/notes.md").is_file());
        assert!(host_rx_dir.join("DemoProj/.env").is_file());
        assert!(host_rx_dir.join("DemoProj/PROJECT_GRAPH.md").is_file());
        assert!(!host_rx_dir.join("DemoProj/node_modules").exists());
        assert!(!host_rx_dir.join("DemoProj/target").exists());

        // 3. Second push overwrites safely with preventive backup in .velox-backups/.
        std::fs::write(client_proj.join(".env"), b"KEY=UPDATED").expect("update .env");
        let bundle2 = scan_paths_for_transfer(std::slice::from_ref(&client_proj), true)
            .expect("scan project 2");
        let (send2, recv2) = client
            .open_file_transfer_stream()
            .await
            .expect("open push stream 2");
        let ack2 = send_push_stream(
            send2,
            recv2,
            generate_transfer_id(),
            &bundle2,
            true,
            false,
            None,
            None,
        )
        .await
        .expect("second push");
        assert!(ack2.ok);
        let backup_dir_str = ack2.backup_dir.expect("backup dir created on overwrite");
        assert!(std::path::Path::new(&backup_dir_str).starts_with(host_rx_dir.join(VELOX_BACKUPS_DIR)));
        assert_eq!(
            std::fs::read(std::path::Path::new(&backup_dir_str).join("DemoProj/.env"))
                .expect("backed up .env"),
            b"KEY=VALUE"
        );
        assert_eq!(
            std::fs::read(host_rx_dir.join("DemoProj/.env")).expect("updated .env"),
            b"KEY=UPDATED"
        );

        // 4. SHA-256 mismatch over real QUIC stream is rejected AND leaves no .velox-staging-* dir.
        let bad_tid = generate_transfer_id();
        let (mut bad_send, mut bad_recv) = client
            .open_file_transfer_stream()
            .await
            .expect("open bad push stream");
        write_sync_msg(
            &mut bad_send,
            &FileStreamHeader::PushStart {
                transfer_id: bad_tid,
                root_name: "CorruptFile.bin".to_owned(),
                is_project: false,
                smart_exclude: false,
                place_in_clipboard: false,
                total_files: 1,
                total_bytes: 5,
                excluded_dirs_count: 0,
            },
        )
        .await
        .expect("write bad PushStart");
        write_sync_msg(
            &mut bad_send,
            &FileRecordHeader {
                rel_path: "CorruptFile.bin".to_owned(),
                size: 5,
            },
        )
        .await
        .expect("write bad FileRecordHeader");
        bad_send.write_all(b"hello").await.expect("write payload");
        write_sync_msg(
            &mut bad_send,
            &FileRecordTrailer {
                sha256: [0xFF; 32],
            },
        )
        .await
        .expect("write wrong sha256");
        write_sync_msg(&mut bad_send, &PushComplete { transfer_id: bad_tid })
            .await
            .expect("write PushComplete");
        bad_send.finish().expect("finish bad send");

        let bad_ack: crate::file_sync::PushAck =
            crate::file_sync::read_sync_msg(&mut bad_recv)
                .await
                .expect("read bad ack");
        assert!(!bad_ack.ok);
        assert!(bad_ack
            .error
            .as_deref()
            .is_some_and(|e| e.contains("sha256")));
        assert!(!host_rx_dir.join("CorruptFile.bin").exists());
        for entry in std::fs::read_dir(&host_rx_dir).expect("read host_rx") {
            let name = entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned();
            assert!(
                !name.starts_with(VELOX_STAGING_PREFIX),
                "unexpected leftover staging dir {name} after SHA mismatch"
            );
        }

        // 4b. Zip-Slip path traversal in FileRecordHeader is rejected with specific InvalidPath error
        // (not masked by generic staging-closed error) and leaves no staging dir.
        let slip_tid = generate_transfer_id();
        let (mut slip_send, mut slip_recv) = client
            .open_file_transfer_stream()
            .await
            .expect("open slip stream");
        write_sync_msg(
            &mut slip_send,
            &FileStreamHeader::PushStart {
                transfer_id: slip_tid,
                root_name: "SafeRoot".to_owned(),
                is_project: true,
                smart_exclude: false,
                place_in_clipboard: false,
                total_files: 1,
                total_bytes: 4,
                excluded_dirs_count: 0,
            },
        )
        .await
        .expect("write slip header");
        write_sync_msg(
            &mut slip_send,
            &FileRecordHeader {
                rel_path: "../escape.txt".to_owned(),
                size: 4,
            },
        )
        .await
        .expect("write slip record");
        let _ = slip_send.finish();
        let slip_ack: crate::file_sync::PushAck =
            crate::file_sync::read_sync_msg(&mut slip_recv)
                .await
                .expect("read slip ack");
        assert!(!slip_ack.ok);
        assert!(
            slip_ack
                .error
                .as_deref()
                .is_some_and(|e| e.contains("invalid path")),
            "expected invalid path error for zip-slip, got: {:?}",
            slip_ack.error
        );
        assert!(!base.join("escape.txt").exists());
        assert!(!host_rx_dir.join("SafeRoot").exists());

        // 5. ListDir & PullStart over QUIC 0x05.
        let (ls_send, ls_recv) = client
            .open_file_transfer_stream()
            .await
            .expect("open list_dir stream");
        let roots = request_list_dir(ls_send, ls_recv, "")
            .await
            .expect("list roots");
        assert!(roots.error.is_none());
        assert_eq!(roots.entries.len(), 1);

        let (ls2_send, ls2_recv) = client
            .open_file_transfer_stream()
            .await
            .expect("open list_dir sub");
        let listing = request_list_dir(ls2_send, ls2_recv, &host_rx_dir.to_string_lossy())
            .await
            .expect("list host_rx");
        assert!(listing.entries.iter().any(|e| e.name == "DemoProj" && e.is_dir));

        let (pull_send, pull_recv) = client
            .open_file_transfer_stream()
            .await
            .expect("open pull stream");
        let pulled = request_pull_stream(
            pull_send,
            pull_recv,
            generate_transfer_id(),
            &host_rx_dir.join("DemoProj").to_string_lossy(),
            true,
            &client_pull_dir,
            None,
            None,
        )
        .await
        .expect("pull DemoProj");
        assert!(pulled.is_project);
        assert_eq!(pulled.root_name, "DemoProj");
        assert_eq!(
            std::fs::read(client_pull_dir.join("DemoProj/.env")).expect("pulled .env"),
            b"KEY=UPDATED"
        );

        // 6. Host -> Client file push (e.g. Ctrl+C file auto-push with place_in_clipboard=true).
        let clip_file_src = base.join("host_clip_file.txt");
        std::fs::write(&clip_file_src, b"copied on PC").expect("write clip file");
        let host_bundle = scan_paths_for_transfer(std::slice::from_ref(&clip_file_src), false)
            .expect("scan clip file");
        let (h_send, h_recv) = server
            .open_file_transfer_stream()
            .await
            .expect("host open file stream");
        let h_ack = send_push_stream(
            h_send,
            h_recv,
            generate_transfer_id(),
            &host_bundle,
            false,
            true,
            None,
            None,
        )
        .await
        .expect("host push file to client");
        assert!(h_ack.ok);
        assert_eq!(
            std::fs::read(client_rx_dir.join("host_clip_file.txt")).expect("client rx file"),
            b"copied on PC"
        );
        assert!(client_received_push
            .lock()
            .expect("lock")
            .as_ref()
            .is_some_and(|r| r.place_in_clipboard));

        // 7. Rich Clipboard over stream 0x03 (> 128 KiB Text + > 256 KiB ImagePng + Files).
        let big_text = "x".repeat(300_000);
        let mut big_png = b"\x89PNG\r\n\x1a\n".to_vec();
        big_png.resize(400_000, 0x5A);

        let text_payload = ClipboardPayload::Text {
            hash: 0,
            content: big_text.clone(),
        };
        let img_payload = ClipboardPayload::ImagePng {
            hash: 0,
            width: 1280,
            height: 720,
            png_bytes: big_png.clone(),
        };
        let files_payload = ClipboardPayload::Files {
            hash: 0,
            transfer_id: 99,
            names: vec!["host_clip_file.txt".to_owned()],
            total_bytes: 12,
        };

        client
            .send_clipboard(text_payload.clone())
            .expect("send large text clipboard");
        client
            .send_clipboard(img_payload.clone())
            .expect("send large png clipboard");
        server
            .send_clipboard(files_payload.clone())
            .await
            .expect("host send files clipboard");
        server
            .send_clipboard(img_payload.clone())
            .await
            .expect("host send png clipboard");

        let mut host_got_text = false;
        let mut host_got_img = false;
        tokio::time::timeout(Duration::from_secs(3), async {
            while !(host_got_text && host_got_img) {
                match host_events.recv().await {
                    Some(HostEvent::ClipboardReceived(ClipboardPayload::Text { content, .. }))
                        if content.len() == big_text.len() =>
                    {
                        host_got_text = true;
                    }
                    Some(HostEvent::ClipboardReceived(ClipboardPayload::ImagePng {
                        width: 1280,
                        height: 720,
                        png_bytes,
                        ..
                    })) if png_bytes == big_png => {
                        host_got_img = true;
                    }
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("host receives rich clipboard");
        assert!(host_got_text && host_got_img);

        let mut client_got_files = false;
        let mut client_got_img = false;
        tokio::time::timeout(Duration::from_secs(3), async {
            while !(client_got_files && client_got_img) {
                match client_events.recv().await {
                    Some(ClientEvent::ClipboardReceived(ClipboardPayload::Files {
                        transfer_id: 99,
                        ..
                    })) => client_got_files = true,
                    Some(ClientEvent::ClipboardReceived(ClipboardPayload::ImagePng {
                        width: 1280,
                        height: 720,
                        png_bytes,
                        ..
                    })) if png_bytes == big_png => client_got_img = true,
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("client receives rich clipboard");
        assert!(client_got_files && client_got_img);

        client.disconnect("switch to view-only");

        // 8. ViewOnly security gate: incoming 0x05 stream is immediately rejected AND
        // host cannot open outbound 0x05 stream to ViewOnly client.
        let (view_client, _view_evts) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("VIEW"),
            QualityProfile::Auto,
        )
        .await
        .expect("connect view-only client");
        tokio::time::sleep(Duration::from_millis(40)).await;

        assert!(server.open_file_transfer_stream().await.is_err());

        let (vo_send, vo_recv) = view_client
            .open_file_transfer_stream()
            .await
            .expect("view-only client opens stream");
        let vo_res = request_list_dir(vo_send, vo_recv, "").await;
        assert!(
            matches!(
                vo_res,
                Err(FileSyncError::Io(_))
                    | Err(FileSyncError::Protocol(_))
                    | Err(FileSyncError::StreamRead(_))
                    | Err(FileSyncError::StreamWrite(_))
            ),
            "view-only ListDir must be rejected by host, got: {vo_res:?}"
        );

        view_client.disconnect("done");
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn v09_file_transfer_semaphore_limits_concurrency_and_fs_scope_enters_blocking_threads() {
        use crate::file_sync::{
            generate_transfer_id, handle_incoming_file_sync_stream, request_list_dir,
            FileSyncError, FsSecurityScope, IncomingFileSyncConfig,
        };
        use std::sync::atomic::AtomicUsize;

        struct CountingScope {
            enters: Arc<AtomicUsize>,
            exits: Arc<AtomicUsize>,
        }
        struct ScopeGuard(Arc<AtomicUsize>);
        impl Drop for ScopeGuard {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        impl FsSecurityScope for CountingScope {
            fn enter(&self) -> Result<Box<dyn Send>, FileSyncError> {
                self.enters.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(ScopeGuard(Arc::clone(&self.exits))))
            }
        }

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
                require_pairing_code: false,
            },
        )
        .expect("bind host");

        // 1. Verify Semaphore(4) caps concurrent 0x05 streams and rejects the 5th immediately.
        let gate = Arc::new(tokio::sync::Notify::new());
        let in_handler = Arc::new(AtomicUsize::new(0));
        let gate_h = Arc::clone(&gate);
        let in_h = Arc::clone(&in_handler);
        server.set_file_sync_handler(Some(Arc::new(move |mut send, _recv| {
            let g = Arc::clone(&gate_h);
            let cnt = Arc::clone(&in_h);
            Box::pin(async move {
                cnt.fetch_add(1, Ordering::SeqCst);
                g.notified().await;
                let _ = send.finish();
            })
        })));

        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: "Sem-Client".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: None,
        };
        let (client, _client_events) = QuicClientSession::connect(
            server.local_addr(),
            Some(&valid_fp),
            hello,
            QualityProfile::Auto,
        )
        .await
        .expect("connect");

        let mut held = Vec::new();
        for _ in 0..MAX_CONCURRENT_FILE_TRANSFER_STREAMS {
            held.push(client.open_file_transfer_stream().await.expect("open 0x05"));
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while in_handler.load(Ordering::SeqCst) < MAX_CONCURRENT_FILE_TRANSFER_STREAMS {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("4 handlers active");

        // 5th concurrent stream must be rejected immediately by Semaphore(4).
        let (s5, r5) = client
            .open_file_transfer_stream()
            .await
            .expect("open 5th stream");
        let excess_res = tokio::time::timeout(Duration::from_secs(2), request_list_dir(s5, r5, ""))
            .await
            .expect("5th stream did not hang");
        assert!(
            excess_res.is_err(),
            "5th concurrent 0x05 stream must be rejected by Semaphore(4)"
        );

        gate.notify_waiters();
        drop(held);
        tokio::time::sleep(Duration::from_millis(30)).await;

        // 2. Verify FsSecurityScope enters & cleanly drops inside blocking thread for ListDir.
        let enters = Arc::new(AtomicUsize::new(0));
        let exits = Arc::new(AtomicUsize::new(0));
        let scope: Arc<dyn FsSecurityScope> = Arc::new(CountingScope {
            enters: Arc::clone(&enters),
            exits: Arc::clone(&exits),
        });
        let base = std::env::temp_dir().join(format!(
            "velox_scope_test_{}_{}",
            std::process::id(),
            generate_transfer_id()
        ));
        std::fs::create_dir_all(&base).expect("create base");
        let base_h = base.clone();
        server.set_file_sync_handler(Some(Arc::new(move |send, recv| {
            let sc = Arc::clone(&scope);
            let root = base_h.clone();
            Box::pin(async move {
                let _ = handle_incoming_file_sync_stream(
                    send,
                    recv,
                    IncomingFileSyncConfig {
                        receive_dir: Some(root.clone()),
                        allow_push: true,
                        allow_browse_and_pull: true,
                        allowed_browse_roots: Some(vec![root]),
                        path_filter: None,
                        cancel: None,
                        on_progress: None,
                        on_push_received: None,
                        fs_scope: Some(sc),
                    },
                )
                .await;
            })
        })));

        let (ls_s, ls_r) = client.open_file_transfer_stream().await.expect("open ls");
        let resp = request_list_dir(ls_s, ls_r, "")
            .await
            .expect("list_dir with fs_scope");
        assert!(resp.error.is_none());
        assert_eq!(enters.load(Ordering::SeqCst), 1);
        assert_eq!(exits.load(Ordering::SeqCst), 1);

        client.disconnect("done");
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn trusted_ip_classifier_separates_lan_tailscale_from_public_wan() {
        assert!(is_trusted_local_or_tailscale_ip("127.0.0.1".parse().unwrap()));
        assert!(is_trusted_local_or_tailscale_ip("192.168.1.42".parse().unwrap()));
        assert!(is_trusted_local_or_tailscale_ip("10.0.0.9".parse().unwrap()));
        assert!(is_trusted_local_or_tailscale_ip("172.16.5.2".parse().unwrap()));
        assert!(is_trusted_local_or_tailscale_ip("100.64.0.10".parse().unwrap()));
        assert!(is_trusted_local_or_tailscale_ip("100.127.255.254".parse().unwrap()));
        assert!(is_trusted_local_or_tailscale_ip("::1".parse().unwrap()));
        assert!(is_trusted_local_or_tailscale_ip("fd7a:115c:a1e0::1".parse().unwrap()));
        assert!(is_trusted_local_or_tailscale_ip("::ffff:100.64.0.10".parse().unwrap()));

        // Public WAN addresses must NEVER be trusted.
        assert!(!is_trusted_local_or_tailscale_ip("8.8.8.8".parse().unwrap()));
        assert!(!is_trusted_local_or_tailscale_ip("1.1.1.1".parse().unwrap()));
        assert!(!is_trusted_local_or_tailscale_ip("100.63.255.255".parse().unwrap()));
        assert!(!is_trusted_local_or_tailscale_ip("100.128.0.1".parse().unwrap()));
        assert!(!is_trusted_local_or_tailscale_ip("172.32.0.1".parse().unwrap()));
        assert!(!is_trusted_local_or_tailscale_ip("2606:4700:4700::1111".parse().unwrap()));
        assert!(!is_trusted_local_or_tailscale_ip("::ffff:8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn pairing_rate_limiter_escalates_exponentially_and_triggers_global_antibotnet_lockout() {
        let mut limiter = PairingRateLimiter::default();
        let ip_a: IpAddr = "203.0.113.10".parse().unwrap();
        let base = Instant::now();

        // Strike 1: 5 failures -> 30s lockout
        for _ in 0..4 {
            assert_eq!(limiter.record_failure(ip_a, base), Duration::ZERO);
            assert!(!limiter.is_locked_out(ip_a, base));
        }
        assert_eq!(limiter.record_failure(ip_a, base), Duration::from_secs(30));
        assert!(limiter.is_locked_out(ip_a, base + Duration::from_secs(29)));
        assert!(!limiter.is_locked_out(ip_a, base + Duration::from_secs(31)));

        // Strike 2 (after 30s expires): next 5 failures -> 120s lockout
        let t2 = base + Duration::from_secs(32);
        for _ in 0..4 {
            assert_eq!(limiter.record_failure(ip_a, t2), Duration::ZERO);
        }
        assert_eq!(limiter.record_failure(ip_a, t2), Duration::from_secs(120));
        assert!(limiter.is_locked_out(ip_a, t2 + Duration::from_secs(119)));

        // Distributed botnet: 15 distinct IPs each failing ONCE within 5 minutes -> global 300s lockout!
        let mut botnet_limiter = PairingRateLimiter::default();
        let t3 = Instant::now();
        for i in 1..=14u8 {
            let ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, i));
            assert_eq!(botnet_limiter.record_failure(ip, t3), Duration::ZERO);
        }
        let ip_15 = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 15));
        assert_eq!(
            botnet_limiter.record_failure(ip_15, t3),
            PAIRING_GLOBAL_LOCKOUT_DURATION
        );
        // Even a brand-new unseen IP is now locked out globally for 5 minutes.
        let fresh_ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 99));
        assert!(botnet_limiter.is_locked_out(fresh_ip, t3 + Duration::from_secs(10)));
        assert!(!botnet_limiter.is_locked_out(fresh_ip, t3 + PAIRING_GLOBAL_LOCKOUT_DURATION + Duration::from_secs(1)));

        // Host Kick & Block sets explicit host-kick lockout reason, clamps Duration::MAX safely, and expires cleanly.
        let mut kick_limiter = PairingRateLimiter::default();
        let guest_ip: IpAddr = "100.64.0.11".parse().unwrap();
        let tk = Instant::now();
        kick_limiter.block_ip_for(guest_ip, Duration::from_secs(300), tk);
        assert_eq!(
            kick_limiter.lockout_reason(guest_ip, tk + Duration::from_secs(10)),
            Some("Espulso temporaneamente dall'host")
        );
        assert_eq!(
            kick_limiter.lockout_reason(guest_ip, tk + Duration::from_secs(301)),
            None
        );
        kick_limiter.block_ip_for(guest_ip, Duration::MAX, tk);
        assert_eq!(
            kick_limiter.lockout_reason(guest_ip, tk + Duration::from_secs(3600)),
            Some("Espulso temporaneamente dall'host")
        );
    }

    #[tokio::test]
    async fn kick_active_client_emits_disconnect_and_blocks_reconnect_when_requested() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let (server, mut host_events) = QuicHostServer::bind(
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
        let fp = server.cert_sha256().to_owned();
        let pin = server.pairing_code().to_owned();
        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: "GuestPC".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some(pin),
        };

        let (client, mut client_events) = QuicClientSession::connect(
            addr,
            Some(&fp),
            hello.clone(),
            QualityProfile::Auto,
        )
        .await
        .expect("initial connect");

        // Consume ClientConnected event on host.
        let ev = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("host connect timeout")
            .expect("host event");
        assert!(matches!(ev, HostEvent::ClientConnected(_)));
        assert!(server.has_client().await);

        // Kick & Block guest for 300 seconds.
        let kicked = server
            .kick_active_client(
                "Espulso dall'host (bloccato 5 min)",
                Some(Duration::from_secs(300)),
            )
            .await;
        assert!(kicked);
        assert!(!server.has_client().await);

        // Host MUST receive HostEvent::ClientDisconnected so badge/capture/resolution clean up
        // (drain any initial BitrateHint/KeyframeRequested queued right after connect).
        let mut host_saw_disc = false;
        let host_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while let Ok(Some(ev)) = tokio::time::timeout_at(host_deadline, host_events.recv()).await {
            if matches!(ev, HostEvent::ClientDisconnected { .. }) {
                host_saw_disc = true;
                break;
            }
        }
        assert!(host_saw_disc, "host must receive HostEvent::ClientDisconnected on kick");

        // Client MUST receive Disconnected event.
        let mut client_saw_disc = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while let Ok(Some(cev)) = tokio::time::timeout_at(deadline, client_events.recv()).await {
            if matches!(cev, ClientEvent::Disconnected { .. }) {
                client_saw_disc = true;
                break;
            }
        }
        assert!(client_saw_disc, "kicked client must receive Disconnected event");
        drop(client);

        // Immediate reconnect attempt from same IP must be rejected!
        let retry = QuicClientSession::connect(
            addr,
            Some(&fp),
            hello,
            QualityProfile::Auto,
        )
        .await;
        assert!(
            retry.is_err(),
            "kicked & blocked guest must NOT be allowed to reconnect immediately"
        );

        server.shutdown_nonblocking();
    }

    #[tokio::test]
    async fn encrypted_friend_request_accept_reject_busy_rate_limit_and_no_stream_disruption() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let host_fp = identity.cert_sha256.clone();
        let host_vid = derive_velox_id(&host_fp);
        let (server, mut host_events) = QuicHostServer::bind(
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
        let audit_events = Arc::new(Mutex::new(Vec::<SecurityAuditKind>::new()));
        let audit_clone = Arc::clone(&audit_events);
        server.set_security_audit_callback(Some(Arc::new(move |ev| {
            if let Ok(mut g) = audit_clone.lock() {
                g.push(ev.kind);
            }
        })));

        // Start an active streaming session first to verify FriendRequest NEVER disrupts it!
        let (stream_client, _client_events) = QuicClientSession::connect(
            addr,
            Some(&host_fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "ActiveViewer".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some(pin),
            },
            QualityProfile::Auto,
        )
        .await
        .expect("active streaming client connects");
        let _ = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("host connect event");
        assert!(server.has_client().await);

        let sender_fp = "a3f98b2c".to_owned() + &"1".repeat(56);
        let base_req = OutgoingFriendRequest {
            from_tag: "Alice#12345".to_owned(),
            from_velox_id: derive_velox_id(&sender_fp),
            from_name: "Laptop-Alice".to_owned(),
            from_os: "windows".to_owned(),
            from_port: 47984,
            from_lan_ip: Some("192.168.1.90".to_owned()),
            from_tailscale_ip: None,
            from_cert_sha256: sender_fp.clone(),
            proposed_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
        };

        // 1. Accepted friend request verifies TLS cert SHA-256 + security code + leaves stream intact.
        let host_vid_hook = host_vid.clone();
        server.set_friend_request_hook(Some(Arc::new(move |incoming| {
            assert_eq!(incoming.from_tag, "Alice#12345");
            assert_eq!(incoming.security_code, "A3F9-8B2C");
            FriendRequestDecision::Accept {
                access: FriendAccess::Unattended,
                host_tag: "StudioPC#90123".to_owned(),
                host_velox_id: host_vid_hook.clone(),
                host_name: "Studio RTX".to_owned(),
                host_os: "windows".to_owned(),
                granted_secret: "EEEE-FFFF-2222-3333".to_owned(),
            }
        })));

        let reply = QuicClientSession::send_friend_request(addr, None, base_req.clone())
            .await
            .expect("accepted friend request succeeds");
        assert!(reply.accepted);
        assert_eq!(reply.access, Some(FriendAccess::Unattended));
        assert_eq!(reply.host_tag, "StudioPC#90123");
        assert_eq!(reply.host_velox_id, host_vid);
        assert_eq!(reply.host_cert_sha256, host_fp);
        assert_eq!(reply.host_security_code, derive_security_check_code(&host_fp));
        assert_eq!(
            reply.granted_secret.as_deref(),
            Some("EEEE-FFFF-2222-3333")
        );
        assert!(
            server.has_client().await,
            "active streaming client must stay undisturbed during friend requests"
        );

        // 2. Concurrent request while a prompt is active is rejected with busy message (uses 2nd & 3rd slots).
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
        server.set_friend_request_hook(Some(Arc::new(move |_| {
            if let Ok(mut tx) = entered_tx.lock() {
                if let Some(sender) = tx.take() {
                    let _ = sender.send(());
                }
            }
            if let Ok(rx) = release_rx.lock() {
                let _ = rx.recv_timeout(Duration::from_secs(3));
            }
            FriendRequestDecision::Reject("Rifiutato dall'utente".to_owned())
        })));

        let host_fp_slow = host_fp.clone();
        let req_slow = base_req.clone();
        let slow_task = tokio::spawn(async move {
            QuicClientSession::send_friend_request(addr, Some(&host_fp_slow), req_slow).await
        });
        tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(3)))
            .await
            .expect("join")
            .expect("slow prompt entered");

        let busy_reply =
            QuicClientSession::send_friend_request(addr, Some(&host_fp), base_req.clone())
                .await
                .expect("concurrent request returns clean rejection");
        assert!(!busy_reply.accepted);
        assert!(
            busy_reply
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("Altra richiesta")),
            "expected busy message, got {:?}",
            busy_reply.reason
        );

        let _ = release_tx.send(());
        let slow_reply = slow_task
            .await
            .expect("slow task join")
            .expect("slow request returns rejection");
        assert!(!slow_reply.accepted);
        assert_eq!(slow_reply.reason.as_deref(), Some("Rifiutato dall'utente"));

        // 3. 4th request from same IP within 10 minutes MUST be rate-limited!
        let limited_reply =
            QuicClientSession::send_friend_request(addr, Some(&host_fp), base_req)
                .await
                .expect("4th request gets clean rate-limit rejection");
        assert!(!limited_reply.accepted);
        assert!(
            limited_reply
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("Troppe richieste")),
            "expected rate limit message, got {:?}",
            limited_reply.reason
        );

        // Verify SecurityAuditKind::FriendRequest was emitted and active viewer is still connected.
        assert!(audit_events
            .lock()
            .expect("audit lock")
            .contains(&SecurityAuditKind::FriendRequest));
        assert!(server.has_client().await);

        drop(stream_client);
        server.shutdown_nonblocking();
    }

    #[tokio::test]
    async fn friend_inbox_only_rejects_hello_accepts_friend_request_and_releases_port_synchronously() {
        let identity = HostIdentity::generate(&["127.0.0.1", "localhost"]).expect("host id");
        let host_fp = identity.cert_sha256.clone();
        let host_vid = derive_velox_id(&host_fp);
        let host_vid_hook = host_vid.clone();

        let inbox = QuicHostServer::bind_friend_inbox(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            identity,
            PlatformKind::Android,
            Arc::new(move |incoming| {
                assert_eq!(incoming.from_tag, "Alice#12345");
                FriendRequestDecision::Accept {
                    access: FriendAccess::AskApproval,
                    host_tag: "PhoneAlpha#54321".to_owned(),
                    host_velox_id: host_vid_hook.clone(),
                    host_name: "Pixel".to_owned(),
                    host_os: "android".to_owned(),
                    granted_secret: "1111-2222-3333-4444".to_owned(),
                }
            }),
        )
        .expect("bind friend inbox");

        let addr = inbox.local_addr();
        let pin = inbox.pairing_code().to_owned();
        let drop_sig = inbox.socket_drop_signal();
        assert!(inbox.is_friend_inbox_only());

        // 1. Even with the exact pairing PIN, Hello MUST be unconditionally rejected.
        let hello_res = QuicClientSession::connect(
            addr,
            Some(&host_fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "PC".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some(pin),
            },
            QualityProfile::Balanced,
        )
        .await;
        assert!(hello_res.is_err(), "friend inbox must reject Hello even with PIN");
        assert!(!inbox.has_client().await);

        // 2. Encrypted FriendRequest MUST succeed cleanly.
        let sender_fp = "a3f98b2c".to_owned() + &"2".repeat(56);
        let reply = QuicClientSession::send_friend_request(
            addr,
            Some(&host_fp),
            OutgoingFriendRequest {
                from_tag: "Alice#12345".to_owned(),
                from_velox_id: derive_velox_id(&sender_fp),
                from_name: "pc-fisso".to_owned(),
                from_os: "windows".to_owned(),
                from_port: 47984,
                from_lan_ip: Some("192.168.1.50".to_owned()),
                from_tailscale_ip: Some("100.64.0.10".to_owned()),
                from_cert_sha256: sender_fp,
                proposed_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
            },
        )
        .await
        .expect("friend request succeeds on inbox");
        assert!(reply.accepted);
        assert_eq!(reply.host_tag, "PhoneAlpha#54321");
        assert_eq!(reply.host_velox_id, host_vid);

        // 3. Shutdown + drop + wait_for_socket_drop releases UDP port deterministically for rebind.
        inbox.shutdown_nonblocking();
        drop(inbox);
        let dropped = tokio::task::spawn_blocking(move || {
            QuicHostServer::wait_for_socket_drop(&drop_sig, Duration::from_secs(2))
        })
        .await
        .expect("join wait");
        assert!(dropped, "OS UDP socket drop signal must fire promptly");

        let rebind_id = HostIdentity::generate(&["127.0.0.1", "localhost"]).expect("rebind id");
        let (rebound, _rx) = QuicHostServer::bind(
            addr,
            rebind_id,
            HostSessionConfig {
                host_platform: PlatformKind::Android,
                capabilities: DeviceCapabilities {
                    supports_touch: true,
                    supports_mouse_keyboard: false,
                    supports_clipboard: true,
                },
                default_codec: CodecId::H264,
                width: 1080,
                height: 2400,
                fps: 60,
                require_pairing_code: true,
            },
        )
        .expect("immediate rebind on exact same UDP port after socket drop");
        rebound.shutdown_nonblocking();
    }

    #[tokio::test]
    async fn set_accepting_connections_false_rejects_hello_and_friend_request_until_resumed() {
        let identity = HostIdentity::generate(&["127.0.0.1", "localhost"]).expect("host id");
        let host_fp = identity.cert_sha256.clone();
        let host_vid = derive_velox_id(&host_fp);
        let host_vid_hook = host_vid.clone();

        let (server, _rx) = QuicHostServer::bind(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            identity,
            HostSessionConfig {
                host_platform: PlatformKind::Windows,
                capabilities: DeviceCapabilities {
                    supports_touch: true,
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

        server.set_friend_request_hook(Some(Arc::new(move |_incoming| {
            FriendRequestDecision::Accept {
                access: FriendAccess::Unattended,
                host_tag: "HostPC#12345".to_owned(),
                host_velox_id: host_vid_hook.clone(),
                host_name: "PC-Fisso-Casa".to_owned(),
                host_os: "windows".to_owned(),
                granted_secret: "1111-2222-3333-4444".to_owned(),
            }
        })));

        let addr = server.local_addr();
        let pin = server.pairing_code().to_owned();
        assert!(server.is_accepting_connections());

        // 1. Pause host: both valid Hello and FriendRequest must be rejected,
        // and outbound NAT hole-punching datagrams must be suppressed.
        server.set_accepting_connections(false);
        assert!(!server.is_accepting_connections());

        let punch_sink = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind punch sink");
        let punch_sink_addr = punch_sink.local_addr().expect("punch sink addr");
        punch_sink
            .set_read_timeout(Some(Duration::from_millis(120)))
            .expect("punch sink timeout");
        server
            .send_raw_udp(punch_sink_addr, MUX_PUNCH_MAGIC)
            .expect("paused punch returns Ok without sending");
        let mut punch_buf = [0u8; 64];
        assert!(
            punch_sink.recv_from(&mut punch_buf).is_err(),
            "paused host must not send outbound MUX_PUNCH_MAGIC datagrams"
        );

        let paused_hello = QuicClientSession::connect(
            addr,
            Some(&host_fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "Laptop".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some(pin.clone()),
            },
            QualityProfile::Balanced,
        )
        .await;
        assert!(
            paused_hello.is_err(),
            "paused host must reject Hello even with valid PIN"
        );
        assert!(!server.has_client().await);

        let sender_fp = "b4e89c1d".to_owned() + &"3".repeat(56);
        let req = OutgoingFriendRequest {
            from_tag: "Laptop#54321".to_owned(),
            from_velox_id: derive_velox_id(&sender_fp),
            from_name: "Portatile-Lavoro".to_owned(),
            from_os: "windows".to_owned(),
            from_port: 47984,
            from_lan_ip: Some("192.168.1.44".to_owned()),
            from_tailscale_ip: None,
            from_cert_sha256: sender_fp,
            proposed_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
        };
        let paused_reply = QuicClientSession::send_friend_request(addr, Some(&host_fp), req.clone())
            .await
            .expect("paused friend request receives clean rejection response");
        assert!(!paused_reply.accepted);
        assert_eq!(paused_reply.reason.as_deref(), Some("Host paused"));

        // 2. Resume host: punch, FriendRequest, and Hello succeed cleanly.
        server.set_accepting_connections(true);
        assert!(server.is_accepting_connections());

        punch_sink
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("punch sink resumed timeout");
        server
            .send_raw_udp(punch_sink_addr, MUX_PUNCH_MAGIC)
            .expect("resumed punch succeeds");
        let (plen, _) = punch_sink
            .recv_from(&mut punch_buf)
            .expect("resumed host sends MUX_PUNCH_MAGIC");
        assert_eq!(&punch_buf[..plen], MUX_PUNCH_MAGIC);

        let ok_reply = QuicClientSession::send_friend_request(addr, Some(&host_fp), req)
            .await
            .expect("resumed friend request succeeds");
        assert!(ok_reply.accepted);
        assert_eq!(ok_reply.host_velox_id, host_vid);

        let ok_client = QuicClientSession::connect(
            addr,
            Some(&host_fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "Laptop".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some(pin),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("resumed host accepts Hello");
        assert!(server.has_client().await);

        drop(ok_client);
        server.shutdown_nonblocking();
    }

    #[tokio::test]
    async fn tdv2_mouse_datagram_lane_orders_seq_discards_stale_and_fences_clicks() {
        let identity = HostIdentity::generate(&["localhost", "127.0.0.1"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("bind addr"),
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

        let (client, _client_events) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "TDv2-MouseClient".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some(pin),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect");

        let ev = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("client connected event")
            .expect("event present");
        assert!(matches!(ev, HostEvent::ClientConnected(_)));

        async fn next_input_event(rx: &mut mpsc::Receiver<HostEvent>) -> InputEvent {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let rem = deadline.saturating_duration_since(Instant::now());
                let ev = tokio::time::timeout(rem, rx.recv())
                    .await
                    .expect("timed out waiting for HostEvent::Input")
                    .expect("host_events channel closed");
                if let HostEvent::Input(inp) = ev {
                    return inp;
                }
            }
        }

        // 1. High-level MouseMoveAbs uses the QUIC datagram lane (seq = 1) and reaches host.
        client
            .send_input(InputEvent::MouseMoveAbs {
                x_norm: 1_234,
                y_norm: 5_678,
            })
            .expect("send first move");
        assert_eq!(client.mouse_datagram_seq.load(Ordering::Relaxed), 1);

        let inp1 = next_input_event(&mut host_events).await;
        assert_eq!(
            inp1,
            InputEvent::MouseMoveAbs {
                x_norm: 1_234,
                y_norm: 5_678
            }
        );

        // Let the +8ms and +24ms resting-position retransmits fire and verify host drops duplicates.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let rtx_count = client
            .mouse_retransmit_state
            .lock()
            .expect("lock")
            .expect("pending")
            .retransmits_sent;
        assert_eq!(rtx_count, 2, "resting-position retransmits (+8ms, +24ms) must run");
        while let Ok(ev) = host_events.try_recv() {
            assert!(
                !matches!(ev, HostEvent::Input(_)),
                "host must discard duplicate seq retransmits cleanly, got {ev:?}"
            );
        }

        // 2. Inject out-of-order / stale / duplicate datagrams directly on the QUIC connection:
        // seq=10 -> accepted, seq=5 (stale) -> dropped, seq=10 (dup) -> dropped, seq=11 -> accepted.
        let p10 = encode_mouse_move_datagram(10, 10_000, 20_000);
        client
            .conn
            .send_datagram(Bytes::copy_from_slice(&p10))
            .expect("send seq 10");
        assert_eq!(
            next_input_event(&mut host_events).await,
            InputEvent::MouseMoveAbs {
                x_norm: 10_000,
                y_norm: 20_000
            }
        );

        let stale = encode_mouse_move_datagram(5, 5_555, 5_555);
        let dup = encode_mouse_move_datagram(10, 9_999, 9_999);
        let next = encode_mouse_move_datagram(11, 11_111, 22_222);
        client
            .conn
            .send_datagram(Bytes::copy_from_slice(&stale))
            .expect("send stale");
        client
            .conn
            .send_datagram(Bytes::copy_from_slice(&dup))
            .expect("send dup");
        client
            .conn
            .send_datagram(Bytes::copy_from_slice(&next))
            .expect("send seq 11");

        let inp11 = next_input_event(&mut host_events).await;
        assert_eq!(
            inp11,
            InputEvent::MouseMoveAbs {
                x_norm: 11_111,
                y_norm: 22_222
            },
            "expected seq 11 directly after discarding stale seq 5 and duplicate seq 10"
        );

        // 3. Click fence: move mouse via datagram then immediately click on reliable stream;
        // the reliable stream receives a MouseMoveAbs fence strictly before MouseButton.
        client.mouse_datagram_seq.store(11, Ordering::Relaxed);
        client
            .send_input(InputEvent::MouseMoveAbs {
                x_norm: 30_000,
                y_norm: 40_000,
            })
            .expect("send move before click");
        client
            .send_input(InputEvent::MouseButton {
                button: crate::protocol::MouseButton::Left,
                pressed: true,
            })
            .expect("send fenced click");

        let mut saw_move = false;
        let mut saw_click_after_move = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !saw_click_after_move {
            let rem = deadline.saturating_duration_since(Instant::now());
            if let Ok(Some(HostEvent::Input(inp))) =
                tokio::time::timeout(rem, host_events.recv()).await
            {
                match inp {
                    InputEvent::MouseMoveAbs {
                        x_norm: 30_000,
                        y_norm: 40_000,
                    } => saw_move = true,
                    InputEvent::MouseButton {
                        button: crate::protocol::MouseButton::Left,
                        pressed: true,
                    } => {
                        assert!(saw_move, "click must never overtake MouseMoveAbs");
                        saw_click_after_move = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(saw_click_after_move, "expected fenced click after mouse move");

        drop(client);
        server.shutdown_nonblocking();
    }

    #[tokio::test]
    async fn power_action_and_set_host_volume_roundtrip_and_view_only_blocked() {
        let identity = HostIdentity::generate(&["localhost", "127.0.0.1"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("bind addr"),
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
        server.set_auth_hook(Some(Arc::new(|req| match req.provided_code.as_str() {
            "FULL-PASS" => HostAuthDecision::AllowFullControl,
            "VIEW-PASS" => HostAuthDecision::AllowViewOnly,
            _ => HostAuthDecision::Deny("bad code".to_owned()),
        })));
        let addr = server.local_addr();

        // 1. Full-control client: PowerAction + SetHostVolume roundtrip & validation.
        let (client, _client_events) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "Owner-Phone".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some("FULL-PASS".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect full client");

        assert!(
            client.set_host_volume(101, false).is_err(),
            "level_percent > 100 must fail validation"
        );
        client
            .send_power_action(RemotePowerAction::Lock)
            .expect("send Lock");
        client
            .send_power_action(RemotePowerAction::Sleep)
            .expect("send Sleep");
        client.set_host_volume(73, false).expect("send volume 73");
        client.set_host_volume(0, true).expect("send muted volume");

        let mut got_lock = false;
        let mut got_sleep = false;
        let mut got_vol_73 = false;
        let mut got_vol_muted = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !(got_lock && got_sleep && got_vol_73 && got_vol_muted) {
            let rem = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(rem, host_events.recv()).await {
                Ok(Some(HostEvent::PowerAction(RemotePowerAction::Lock))) => got_lock = true,
                Ok(Some(HostEvent::PowerAction(RemotePowerAction::Sleep))) => got_sleep = true,
                Ok(Some(HostEvent::SetHostVolume {
                    level_percent: 73,
                    muted: false,
                })) => got_vol_73 = true,
                Ok(Some(HostEvent::SetHostVolume {
                    level_percent: 0,
                    muted: true,
                })) => got_vol_muted = true,
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        assert!(got_lock, "host must receive PowerAction::Lock");
        assert!(got_sleep, "host must receive PowerAction::Sleep");
        assert!(got_vol_73, "host must receive SetHostVolume(73, false)");
        assert!(got_vol_muted, "host must receive SetHostVolume(0, true)");

        drop(client);

        // 2. View-only guest MUST NOT trigger PowerAction, SetHostVolume, or mouse datagrams.
        let (view_client, _view_events) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "Guest-Viewer".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some("VIEW-PASS".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect view-only client");

        view_client
            .send_input(InputEvent::MouseMoveAbs {
                x_norm: 12_345,
                y_norm: 23_456,
            })
            .expect("send view-only mouse");
        view_client
            .send_power_action(RemotePowerAction::Sleep)
            .expect("send view-only sleep");
        view_client
            .set_host_volume(10, true)
            .expect("send view-only volume");
        view_client.request_keyframe().expect("send sentinel");

        let mut saw_sentinel = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !saw_sentinel {
            let rem = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(rem, host_events.recv()).await {
                Ok(Some(HostEvent::PowerAction(_))) => {
                    panic!("view-only client must never trigger HostEvent::PowerAction");
                }
                Ok(Some(HostEvent::SetHostVolume { .. })) => {
                    panic!("view-only client must never trigger HostEvent::SetHostVolume");
                }
                Ok(Some(HostEvent::Input(_))) => {
                    panic!("view-only client must never inject HostEvent::Input via datagram");
                }
                Ok(Some(HostEvent::KeyframeRequested)) => saw_sentinel = true,
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        assert!(saw_sentinel, "sentinel RequestKeyframe must arrive");

        drop(view_client);
        server.shutdown_nonblocking();
    }

    #[tokio::test]
    async fn v018_media_action_open_url_and_kvm_mode_roundtrip_and_view_only_blocked() {
        let identity = HostIdentity::generate(&["localhost"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_events) = QuicHostServer::bind(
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
        .expect("bind host");
        server.set_auth_hook(Some(Arc::new(|req| match req.provided_code.as_str() {
            "FULL-V18" => HostAuthDecision::AllowFullControl,
            "VIEW-V18" => HostAuthDecision::AllowViewOnly,
            _ => HostAuthDecision::Deny("bad code".to_owned()),
        })));
        let addr = server.local_addr();

        // 1. Full-control client: MediaAction, valid OpenUrl (rejected if file://), SetSessionMode.
        let (client, _client_events) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "Owner-V18".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some("FULL-V18".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect full client");

        assert!(
            client
                .send_open_url("file:///C:/Windows/System32/cmd.exe".to_owned())
                .is_err(),
            "file:// URL must be rejected before send"
        );
        assert!(
            client
                .send_open_url("javascript:alert(1)".to_owned())
                .is_err(),
            "javascript: URL must be rejected before send"
        );

        client
            .send_media_action(RemoteMediaAction::PlayPause)
            .expect("send PlayPause");
        client
            .send_media_action(RemoteMediaAction::VolumeUp)
            .expect("send VolumeUp");
        client
            .send_open_url("  HTTPS://Velox.Example/docs?tab=1#top  ".to_owned())
            .expect("send safe https url");
        client.set_kvm_only_mode(true).expect("enable kvm_only");

        let mut got_play = false;
        let mut got_vol_up = false;
        let mut got_url = false;
        let mut got_kvm_on = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !(got_play && got_vol_up && got_url && got_kvm_on) {
            let rem = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(rem, host_events.recv()).await {
                Ok(Some(HostEvent::MediaAction(RemoteMediaAction::PlayPause))) => got_play = true,
                Ok(Some(HostEvent::MediaAction(RemoteMediaAction::VolumeUp))) => got_vol_up = true,
                Ok(Some(HostEvent::OpenUrl(ref u)))
                    if u == "https://Velox.Example/docs?tab=1#top" =>
                {
                    got_url = true;
                }
                Ok(Some(HostEvent::SessionModeChanged { kvm_only: true })) => got_kvm_on = true,
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        assert!(got_play, "host must receive MediaAction(PlayPause)");
        assert!(got_vol_up, "host must receive MediaAction(VolumeUp)");
        assert!(got_url, "host must receive sanitized OpenUrl");
        assert!(got_kvm_on, "host must receive SessionModeChanged(true)");

        drop(client);

        // 2. ViewOnly client MUST NOT trigger MediaAction, OpenUrl, or SessionModeChanged.
        let (view_client, _view_events) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "Guest-V18".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some("VIEW-V18".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect view-only client");

        view_client
            .send_media_action(RemoteMediaAction::NextTrack)
            .expect("send view-only media");
        view_client
            .send_open_url("https://example.com/blocked".to_owned())
            .expect("send view-only url");
        view_client
            .set_kvm_only_mode(true)
            .expect("send view-only kvm");
        view_client.request_keyframe().expect("send sentinel");

        let mut saw_sentinel = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !saw_sentinel {
            let rem = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(rem, host_events.recv()).await {
                Ok(Some(HostEvent::MediaAction(_))) => {
                    panic!("view-only client must never trigger HostEvent::MediaAction");
                }
                Ok(Some(HostEvent::OpenUrl(_))) => {
                    panic!("view-only client must never trigger HostEvent::OpenUrl");
                }
                Ok(Some(HostEvent::SessionModeChanged { .. })) => {
                    panic!("view-only client must never trigger HostEvent::SessionModeChanged");
                }
                Ok(Some(HostEvent::KeyframeRequested)) => saw_sentinel = true,
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        assert!(saw_sentinel, "sentinel RequestKeyframe must arrive");

        drop(view_client);
        server.shutdown_nonblocking();
    }

    #[tokio::test]
    async fn live_stun_demux_on_quic_socket_accepts_queried_stun_and_blocks_foreign_ips() {
        use quinn::AsyncUdpSocket as _;

        // Build a valid RFC 5389 STUN Binding Success packet for a given txid & mapped addr.
        fn make_stun_success(txid: &[u8; 12], mapped_ip: Ipv4Addr, mapped_port: u16) -> Vec<u8> {
            let cookie: u32 = 0x2112_A442;
            let xport = mapped_port ^ ((cookie >> 16) as u16);
            let xip = u32::from(mapped_ip) ^ cookie;
            let mut pkt = Vec::with_capacity(32);
            pkt.extend_from_slice(&0x0101u16.to_be_bytes());
            pkt.extend_from_slice(&12u16.to_be_bytes());
            pkt.extend_from_slice(&cookie.to_be_bytes());
            pkt.extend_from_slice(txid);
            pkt.extend_from_slice(&0x0020u16.to_be_bytes()); // XOR-MAPPED-ADDRESS
            pkt.extend_from_slice(&8u16.to_be_bytes());
            pkt.extend_from_slice(&[0x00, 0x01]);
            pkt.extend_from_slice(&xport.to_be_bytes());
            pkt.extend_from_slice(&xip.to_be_bytes());
            pkt
        }

        // Part 1: End-to-end live STUN discovery on a running QuicHostServer UDP socket.
        let identity = HostIdentity::generate(&["localhost", "127.0.0.1"]).expect("identity");
        let (server, _events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("bind addr"),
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
        let mut sig_rx = server.take_signaling_rx().expect("take_signaling_rx");

        let mock_stun = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind mock stun");
        let mock_stun_addr = mock_stun.local_addr().expect("mock addr");
        mock_stun
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set timeout");
        let expected_mapped = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 42)), 51234);

        let responder = std::thread::spawn(move || {
            let mut buf = [0u8; 128];
            let (len, from) = mock_stun.recv_from(&mut buf).expect("recv stun req");
            assert!(crate::nat::is_stun_binding_request(&buf[..len]));
            let mut txid = [0u8; 12];
            txid.copy_from_slice(&buf[8..20]);
            let resp = make_stun_success(&txid, Ipv4Addr::new(198, 51, 100, 42), 51234);
            mock_stun.send_to(&resp, from).expect("send stun resp");
        });

        let mock_str = mock_stun_addr.to_string();
        let discovered = server
            .discover_live_stun_endpoint_with_rx(
                &mut sig_rx,
                &[mock_str.as_str()],
                Duration::from_secs(2),
            )
            .await
            .expect("live STUN discovery must succeed");
        assert_eq!(discovered, expected_mapped);
        responder.join().expect("responder join");
        server.shutdown_nonblocking();

        // Part 2: Strict WAN stealth-blackhole & foreign-IP STUN demux unit verification.
        #[derive(Debug)]
        struct MockUdpSocket {
            queue: Mutex<Vec<(SocketAddr, Vec<u8>)>>,
        }
        #[derive(Debug)]
        struct NoopPoller;
        impl quinn::UdpPoller for NoopPoller {
            fn poll_writable(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }
        impl quinn::AsyncUdpSocket for MockUdpSocket {
            fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn quinn::UdpPoller>> {
                Box::pin(NoopPoller)
            }
            fn try_send(&self, _transmit: &quinn::udp::Transmit<'_>) -> std::io::Result<()> {
                Ok(())
            }
            fn poll_recv(
                &self,
                _cx: &mut Context<'_>,
                bufs: &mut [IoSliceMut<'_>],
                meta: &mut [quinn::udp::RecvMeta],
            ) -> Poll<std::io::Result<usize>> {
                let mut q = self.queue.lock().expect("queue lock");
                if q.is_empty() {
                    return Poll::Pending;
                }
                let mut n = 0usize;
                while n < bufs.len().min(meta.len()) && !q.is_empty() {
                    let (addr, data) = q.remove(0);
                    let len = data.len().min(bufs[n].len());
                    bufs[n][..len].copy_from_slice(&data[..len]);
                    meta[n] = quinn::udp::RecvMeta {
                        addr,
                        len,
                        stride: len,
                        ecn: None,
                        dst_ip: None,
                    };
                    n += 1;
                }
                Poll::Ready(Ok(n))
            }
            fn local_addr(&self) -> std::io::Result<SocketAddr> {
                Ok("0.0.0.0:47984".parse().expect("local"))
            }
        }

        let queried_stun_ip: SocketAddr = "198.51.100.77:3478".parse().expect("queried");
        let foreign_wan_ip: SocketAddr = "203.0.113.99:3478".parse().expect("foreign");
        let txid = [0x5Au8; 12];
        let valid_stun_pkt = make_stun_success(&txid, Ipv4Addr::new(198, 51, 100, 1), 47984);
        let non_stun_quic_pkt = vec![0xC0, 0x00, 0x00, 0x00, 0x01, 0x08, 0xAA, 0xBB];

        let mock = Arc::new(MockUdpSocket {
            queue: Mutex::new(vec![
                // 1. Valid 0x0101 from queried STUN server -> MUST route to raw_rx_tx.
                (queried_stun_ip, valid_stun_pkt.clone()),
                // 2. Non-STUN packet from SAME queried STUN IP -> MUST remain blackholed!
                (queried_stun_ip, non_stun_quic_pkt),
                // 3. Spoofed 0x0101 from foreign unqueried WAN IP -> MUST remain blackholed!
                (foreign_wan_ip, valid_stun_pkt),
            ]),
        });

        let (raw_tx, mut raw_rx) = mpsc::channel(16);
        let dummy_send = std::net::UdpSocket::bind("127.0.0.1:0").expect("dummy send");
        let mux = VeloxMuxUdpSocket {
            inner: mock,
            raw_send_socket: dummy_send,
            signaling_peer: Arc::new(Mutex::new(None)),
            allow_public_wan: Arc::new(AtomicBool::new(false)),
            punched_wan_peers: Arc::new(Mutex::new(HashMap::new())),
            stun_servers: Arc::new(Mutex::new(HashMap::new())),
            authenticated_wan_ip: Arc::new(Mutex::new(None)),
            wan_dropped_packets: Arc::new(AtomicU64::new(0)),
            raw_rx_tx: raw_tx,
            _drop_signal: SocketDropSignal(Arc::new((Mutex::new(false), Condvar::new()))),
        };
        mux.register_stun_server(queried_stun_ip.ip(), Instant::now());

        let mut b0 = [0u8; 128];
        let mut b1 = [0u8; 128];
        let mut b2 = [0u8; 128];
        let mut bufs = [
            IoSliceMut::new(&mut b0),
            IoSliceMut::new(&mut b1),
            IoSliceMut::new(&mut b2),
        ];
        let mut metas = [quinn::udp::RecvMeta::default(); 3];
        let waker = std::task::Waker::noop();
        let mut cx = Context::from_waker(waker);

        // All 3 packets were either routed to raw_rx (1) or blackholed (2), so Quinn gets Pending (0 kept).
        let poll = mux.poll_recv(&mut cx, &mut bufs, &mut metas);
        assert!(matches!(poll, Poll::Pending));
        assert_eq!(
            mux.wan_dropped_packets.load(Ordering::Relaxed),
            2,
            "non-STUN from STUN IP and STUN from foreign WAN IP must both be blackholed"
        );

        let (src, payload) = raw_rx.try_recv().expect("expected single STUN response in raw_rx");
        assert_eq!(src, queried_stun_ip);
        assert_eq!(
            crate::nat::parse_stun_binding_response_packet(&payload, &txid).expect("parse"),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)), 47984)
        );
        assert!(raw_rx.try_recv().is_err(), "no foreign or non-STUN packets in raw_rx");
    }
}
