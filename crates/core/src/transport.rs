use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::IoSliceMut;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
    decode_gamepad_datagram, decode_message, decode_message_with_limit, decode_mic_datagram,
    decode_mouse_move_datagram, encode_gamepad_datagram, encode_message,
    encode_message_with_limit, encode_mic_datagram, encode_mouse_move_datagram,
    validate_safe_http_url, AetherClipboardPayload, AetherCompanionPacket,
    AetherCompanionPayload, AetherDeviceTelemetry, AetherDropMessage,
    AetherFileTransferAction, AetherFileTransferControl, AetherKvmControl, AetherMediaControl,
    AetherNotificationBridge, AetherPhoneControl, AetherPhoneData, AetherPhoneDataPayload,
    AetherRemoteInputControl, AetherRezumeHandoff,
    ChromaMode,
    ClipboardPayload, CodecId, ControlMessage, CursorShapeData, DeviceCapabilities, DisplayInfo, GamepadState, InputEvent,
    MediaKind, PairingPayload, PlatformKind, ProtocolError, RemoteMediaAction, RemotePowerAction,
    ResolutionRequestMode, GAMEPAD_DATAGRAM_LEN, GAMEPAD_DATAGRAM_MAGIC, INPUT_DATAGRAM_LEN,
    INPUT_DATAGRAM_MAGIC, MAX_CLIPBOARD_MESSAGE_BYTES, MAX_CONTROL_MESSAGE_BYTES,
    MAX_DISCONNECT_REASON_BYTES, MAX_PREAUTH_CONTROL_MESSAGE_BYTES, MIC_DATAGRAM_MAGIC,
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
const LASER_PING_MIN_INTERVAL: Duration = Duration::from_millis(300);
const NOTIFICATION_V2_RPC_MIN_INTERVAL: Duration = Duration::from_millis(150);
const NOTIFICATION_V2_RPC_COST_NS: u64 = NOTIFICATION_V2_RPC_MIN_INTERVAL.as_nanos() as u64;
const NOTIFICATION_V2_RPC_BURST: u64 = 24;

const PHONE_DATA_V2_RPC_MIN_INTERVAL: Duration = Duration::from_millis(100);
const PHONE_DATA_V2_RPC_COST_NS: u64 = PHONE_DATA_V2_RPC_MIN_INTERVAL.as_nanos() as u64;
const PHONE_DATA_V2_RPC_BURST: u64 = 32;
const PHONE_DATA_V2_CHUNK_RATE_PER_SEC: u64 = 200;
const PHONE_DATA_V2_CHUNK_COST_NS: u64 = 1_000_000_000 / PHONE_DATA_V2_CHUNK_RATE_PER_SEC;

const COMPANION_V3_RPC_MIN_INTERVAL: Duration = Duration::from_millis(80);
const COMPANION_V3_RPC_COST_NS: u64 = COMPANION_V3_RPC_MIN_INTERVAL.as_nanos() as u64;
const COMPANION_V3_RPC_BURST: u64 = 64;
const COMPANION_V3_WEBCAM_RATE_PER_SEC: u64 = 35;
const COMPANION_V3_WEBCAM_COST_NS: u64 = 1_000_000_000 / COMPANION_V3_WEBCAM_RATE_PER_SEC;
const COMPANION_V3_ICON_RATE_PER_SEC: u64 = 60;
const COMPANION_V3_ICON_COST_NS: u64 = 1_000_000_000 / COMPANION_V3_ICON_RATE_PER_SEC;
const COMPANION_V3_ICON_BURST: u64 = 140;
const COMPANION_V3_SEND_BACKPRESSURE_TIMEOUT: Duration = Duration::from_millis(250);

/// Nanosecond-precision token bucket supporting an initial `t = 0 ms` sync burst
/// followed by a strict steady-state refill interval (`cost_ns` per token).
struct NanoTokenBucket {
    tokens_ns: u64,
    max_ns: u64,
    cost_ns: u64,
    last_refill: Instant,
}

impl NanoTokenBucket {
    fn new(burst: u64, cost_ns: u64, now: Instant) -> Self {
        let max_ns = burst.saturating_mul(cost_ns).max(cost_ns);
        Self {
            tokens_ns: max_ns,
            max_ns,
            cost_ns,
            last_refill: now,
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        let elapsed_ns = now
            .saturating_duration_since(self.last_refill)
            .as_nanos()
            .min(u128::from(self.max_ns)) as u64;
        if elapsed_ns > 0 {
            self.tokens_ns = self.tokens_ns.saturating_add(elapsed_ns).min(self.max_ns);
            self.last_refill = now;
        }
        if self.tokens_ns >= self.cost_ns {
            self.tokens_ns -= self.cost_ns;
            true
        } else {
            false
        }
    }
}

/// Dual-lane rate limiter for inbound `ControlMessage::PhoneDataV2`:
/// - `PhotoFullChunk`: token bucket up to 200 chunks/sec (burst 200)
/// - All other RPC & thumbnail payloads: token bucket burst 32 (`t = 0 ms` initial sync of
///   photos + thumbs + SMS + contacts), steady refill 1 token / 100ms (10/sec)
struct PhoneDataRateLimiter {
    rpc_bucket: NanoTokenBucket,
    chunk_bucket: NanoTokenBucket,
}

impl PhoneDataRateLimiter {
    fn new(now: Instant) -> Self {
        Self {
            rpc_bucket: NanoTokenBucket::new(
                PHONE_DATA_V2_RPC_BURST,
                PHONE_DATA_V2_RPC_COST_NS,
                now,
            ),
            chunk_bucket: NanoTokenBucket::new(
                PHONE_DATA_V2_CHUNK_RATE_PER_SEC,
                PHONE_DATA_V2_CHUNK_COST_NS,
                now,
            ),
        }
    }

    fn allow(&mut self, payload: &AetherPhoneDataPayload, now: Instant) -> bool {
        match payload {
            AetherPhoneDataPayload::PhotoFullChunk { .. } => self.chunk_bucket.allow(now),
            _ => self.rpc_bucket.allow(now),
        }
    }
}

/// Multi-lane rate limiter for inbound `ControlMessage::CompanionV3`:
/// - `WebcamJpegFrame`: token bucket up to 35 frames/sec (burst 35)
/// - `AppIconReport` / `RequestAppIcon`: token bucket burst 140 (all 120 launcher icons +
///   15 notification icons at `t = 0 ms`), steady refill 60 msgs/sec
/// - All other control variants: token bucket burst 64 (`PhoneAppsReport` + `VeloxDrive`
///   manifest/pull batch), steady refill 1 token / 80ms (12.5/sec)
struct CompanionV3RateLimiter {
    rpc_bucket: NanoTokenBucket,
    webcam_bucket: NanoTokenBucket,
    icon_bucket: NanoTokenBucket,
}

impl CompanionV3RateLimiter {
    fn new(now: Instant) -> Self {
        Self {
            rpc_bucket: NanoTokenBucket::new(
                COMPANION_V3_RPC_BURST,
                COMPANION_V3_RPC_COST_NS,
                now,
            ),
            webcam_bucket: NanoTokenBucket::new(
                COMPANION_V3_WEBCAM_RATE_PER_SEC,
                COMPANION_V3_WEBCAM_COST_NS,
                now,
            ),
            icon_bucket: NanoTokenBucket::new(
                COMPANION_V3_ICON_BURST,
                COMPANION_V3_ICON_COST_NS,
                now,
            ),
        }
    }

    fn allow(&mut self, payload: &AetherCompanionPayload, now: Instant) -> bool {
        match payload {
            AetherCompanionPayload::WebcamJpegFrame { .. } => self.webcam_bucket.allow(now),
            AetherCompanionPayload::AppIconReport { .. }
            | AetherCompanionPayload::RequestAppIcon { .. } => self.icon_bucket.allow(now),
            _ => self.rpc_bucket.allow(now),
        }
    }
}
const STATS_INTERVAL: Duration = Duration::from_secs(1);
const MAX_CONCURRENT_HANDSHAKES: usize = 8;
const MAX_CONCURRENT_FILE_TRANSFER_STREAMS: usize = 4;
const MAX_PENDING_PINGS: usize = 32;
pub const DEFAULT_MAX_CLIENTS: usize = 4;
pub const MAX_SUPPORTED_CLIENTS: usize = 4;
const PER_CLIENT_VIDEO_QUEUE_CAP: usize = 8;
const SLOW_CLIENT_EVICT_DROPS: u32 = 30;
const SLOW_CLIENT_EVICT_WRITE_TIMEOUTS: u32 = 8;

/// Zero-knowledge E2E UDP relay packet framing magic (`"RLY1"`).
pub const RELAY_MAGIC: &[u8; 4] = b"RLY1";
/// Length of the 128-bit relay session token (`[u8; 16]`).
pub const RELAY_TOKEN_LEN: usize = 16;
/// Fixed 20-byte `RLY1` header (`4B magic + 16B session_token`).
pub const RELAY_HEADER_LEN: usize = 20;
/// Maximum UDP packet size forwarded through the E2E relay (fits within standard 1500B MTU).
pub const RELAY_MAX_PACKET_BYTES: usize = 1500;
/// Maximum opaque QUIC payload carried inside a single `RLY1` datagram (`1480B`).
pub const RELAY_MAX_PAYLOAD_BYTES: usize = RELAY_MAX_PACKET_BYTES - RELAY_HEADER_LEN;
const RELAY_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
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

#[cfg(windows)]
fn try_bind_dual_stack_v6(port: u16) -> std::io::Result<std::net::UdpSocket> {
    use std::os::windows::io::{FromRawSocket as _, RawSocket};
    use std::sync::Once;

    const AF_INET6: i32 = 23;
    const SOCK_DGRAM: i32 = 2;
    const IPPROTO_UDP: i32 = 17;
    const IPPROTO_IPV6: i32 = 41;
    const IPV6_V6ONLY: i32 = 27;
    const INVALID_SOCKET: usize = !0usize;

    #[repr(C, align(8))]
    struct WsaData([u8; 512]);

    #[repr(C)]
    struct SockAddrIn6 {
        sin6_family: u16,
        sin6_port: u16,
        sin6_flowinfo: u32,
        sin6_addr: [u8; 16],
        sin6_scope_id: u32,
    }

    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAStartup(w_version_requested: u16, lp_wsa_data: *mut WsaData) -> i32;
        fn socket(af: i32, kind: i32, protocol: i32) -> usize;
        fn setsockopt(
            s: usize,
            level: i32,
            optname: i32,
            optval: *const u8,
            optlen: i32,
        ) -> i32;
        fn bind(s: usize, name: *const u8, namelen: i32) -> i32;
        fn closesocket(s: usize) -> i32;
        fn WSAGetLastError() -> i32;
    }

    struct RawWinSocket(usize);
    impl Drop for RawWinSocket {
        fn drop(&mut self) {
            if self.0 != INVALID_SOCKET {
                unsafe {
                    let _ = closesocket(self.0);
                }
            }
        }
    }
    impl RawWinSocket {
        fn into_raw(mut self) -> usize {
            let raw = self.0;
            self.0 = INVALID_SOCKET;
            raw
        }
    }

    static WSA_INIT: Once = Once::new();
    WSA_INIT.call_once(|| {
        let mut wsa = WsaData([0u8; 512]);
        unsafe {
            let _ = WSAStartup(0x0202, &mut wsa);
        }
    });

    let raw = unsafe { socket(AF_INET6, SOCK_DGRAM, IPPROTO_UDP) };
    if raw == INVALID_SOCKET {
        return Err(std::io::Error::from_raw_os_error(unsafe {
            WSAGetLastError()
        }));
    }
    let guard = RawWinSocket(raw);

    let v6_only: i32 = 0;
    let opt_rc = unsafe {
        setsockopt(
            guard.0,
            IPPROTO_IPV6,
            IPV6_V6ONLY,
            (&v6_only as *const i32).cast::<u8>(),
            std::mem::size_of::<i32>() as i32,
        )
    };
    if opt_rc != 0 {
        let err = std::io::Error::from_raw_os_error(unsafe { WSAGetLastError() });
        return Err(err);
    }

    let addr = SockAddrIn6 {
        sin6_family: AF_INET6 as u16,
        sin6_port: port.to_be(),
        sin6_flowinfo: 0,
        sin6_addr: [0u8; 16],
        sin6_scope_id: 0,
    };
    let bind_rc = unsafe {
        bind(
            guard.0,
            (&addr as *const SockAddrIn6).cast::<u8>(),
            std::mem::size_of::<SockAddrIn6>() as i32,
        )
    };
    if bind_rc != 0 {
        let err = std::io::Error::from_raw_os_error(unsafe { WSAGetLastError() });
        return Err(err);
    }

    let owned_raw = guard.into_raw();
    // SAFETY: `owned_raw` is a newly created, valid, bound Winsock UDP socket whose
    // ownership is transferred exclusively to `std::net::UdpSocket`.
    Ok(unsafe { std::net::UdpSocket::from_raw_socket(owned_raw as RawSocket) })
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn try_bind_dual_stack_v6(port: u16) -> std::io::Result<std::net::UdpSocket> {
    use std::os::unix::io::FromRawFd as _;

    const AF_INET6: i32 = 10;
    const SOCK_DGRAM: i32 = 2;
    const SOCK_CLOEXEC: i32 = 0x80000;
    const IPPROTO_UDP: i32 = 17;
    const IPPROTO_IPV6: i32 = 41;
    const IPV6_V6ONLY: i32 = 26;

    #[repr(C)]
    struct SockAddrIn6 {
        sin6_family: u16,
        sin6_port: u16,
        sin6_flowinfo: u32,
        sin6_addr: [u8; 16],
        sin6_scope_id: u32,
    }

    extern "C" {
        fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
        fn setsockopt(
            sockfd: i32,
            level: i32,
            optname: i32,
            optval: *const std::ffi::c_void,
            optlen: u32,
        ) -> i32;
        fn bind(sockfd: i32, addr: *const std::ffi::c_void, addrlen: u32) -> i32;
        fn close(fd: i32) -> i32;
    }

    struct RawFdGuard(i32);
    impl Drop for RawFdGuard {
        fn drop(&mut self) {
            if self.0 >= 0 {
                unsafe {
                    let _ = close(self.0);
                }
            }
        }
    }
    impl RawFdGuard {
        fn into_raw(mut self) -> i32 {
            let fd = self.0;
            self.0 = -1;
            fd
        }
    }

    let fd = unsafe { socket(AF_INET6, SOCK_DGRAM | SOCK_CLOEXEC, IPPROTO_UDP) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let guard = RawFdGuard(fd);

    let v6_only: i32 = 0;
    let opt_rc = unsafe {
        setsockopt(
            guard.0,
            IPPROTO_IPV6,
            IPV6_V6ONLY,
            (&v6_only as *const i32).cast::<std::ffi::c_void>(),
            std::mem::size_of::<i32>() as u32,
        )
    };
    if opt_rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(err);
    }

    let addr = SockAddrIn6 {
        sin6_family: AF_INET6 as u16,
        sin6_port: port.to_be(),
        sin6_flowinfo: 0,
        sin6_addr: [0u8; 16],
        sin6_scope_id: 0,
    };
    let bind_rc = unsafe {
        bind(
            guard.0,
            (&addr as *const SockAddrIn6).cast::<std::ffi::c_void>(),
            std::mem::size_of::<SockAddrIn6>() as u32,
        )
    };
    if bind_rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(err);
    }

    let owned_fd = guard.into_raw();
    // SAFETY: `owned_fd` is a valid, newly opened, bound UDP file descriptor transferred
    // exclusively to `std::net::UdpSocket`.
    Ok(unsafe { std::net::UdpSocket::from_raw_fd(owned_fd) })
}

fn bind_dual_stack_or_v4(port: u16) -> std::io::Result<std::net::UdpSocket> {
    #[cfg(any(windows, target_os = "linux", target_os = "android"))]
    {
        if let Ok(sock) = try_bind_dual_stack_v6(port) {
            return Ok(sock);
        }
    }
    std::net::UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
}

/// Binds a dual-stack IPv6 UDP socket on `[::]:port` (`IPV6_V6ONLY = 0`) so both IPv4
/// (via IPv4-mapped IPv6 `::ffff:a.b.c.d`) and native IPv6 peers share a single port,
/// cleanly falling back to IPv4 `0.0.0.0:port` when IPv6 is unavailable.
pub fn bind_dual_stack_udp(port: u16) -> std::io::Result<std::net::UdpSocket> {
    bind_dual_stack_or_v4(port)
}

fn is_ipv6_dual_stack_socket(socket: &std::net::UdpSocket) -> bool {
    if !matches!(socket.local_addr(), Ok(SocketAddr::V6(_))) {
        return false;
    }

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket as _;

        const IPPROTO_IPV6: i32 = 41;
        const IPV6_V6ONLY: i32 = 27;

        #[link(name = "ws2_32")]
        extern "system" {
            fn getsockopt(
                s: usize,
                level: i32,
                optname: i32,
                optval: *mut u8,
                optlen: *mut i32,
            ) -> i32;
        }

        let raw = socket.as_raw_socket() as usize;
        let mut v6_only: i32 = 1;
        let mut opt_len: i32 = std::mem::size_of::<i32>() as i32;
        let rc = unsafe {
            getsockopt(
                raw,
                IPPROTO_IPV6,
                IPV6_V6ONLY,
                (&mut v6_only as *mut i32).cast::<u8>(),
                &mut opt_len,
            )
        };
        rc == 0 && v6_only == 0
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::io::AsRawFd as _;

        const IPPROTO_IPV6: i32 = 41;
        const IPV6_V6ONLY: i32 = 26;

        extern "C" {
            fn getsockopt(
                sockfd: i32,
                level: i32,
                optname: i32,
                optval: *mut std::ffi::c_void,
                optlen: *mut u32,
            ) -> i32;
        }

        let fd = socket.as_raw_fd();
        let mut v6_only: i32 = 1;
        let mut opt_len: u32 = std::mem::size_of::<i32>() as u32;
        let rc = unsafe {
            getsockopt(
                fd,
                IPPROTO_IPV6,
                IPV6_V6ONLY,
                (&mut v6_only as *mut i32).cast::<std::ffi::c_void>(),
                &mut opt_len,
            )
        };
        rc == 0 && v6_only == 0
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
    {
        false
    }
}

fn map_target_for_v6_socket(is_v6_socket: bool, target: SocketAddr) -> SocketAddr {
    if is_v6_socket {
        match target {
            SocketAddr::V4(v4) => {
                SocketAddr::new(IpAddr::V6(v4.ip().to_ipv6_mapped()), v4.port())
            }
            SocketAddr::V6(_) => target,
        }
    } else {
        target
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
    is_dual_stack: bool,
    signaling_peer: Arc<Mutex<Option<SocketAddr>>>,
    allow_public_wan: Arc<AtomicBool>,
    punched_wan_peers: Arc<Mutex<HashMap<IpAddr, Instant>>>,
    stun_servers: Arc<Mutex<HashMap<IpAddr, Instant>>>,
    authenticated_wan_ips: Arc<Mutex<HashMap<u64, IpAddr>>>,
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
            .authenticated_wan_ips
            .lock()
            .ok()
            .is_some_and(|g| g.values().any(|&v| v == canon))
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
        if self.is_dual_stack {
            if let SocketAddr::V4(v4) = transmit.destination {
                let mapped = quinn::udp::Transmit {
                    destination: SocketAddr::new(IpAddr::V6(v4.ip().to_ipv6_mapped()), v4.port()),
                    ecn: transmit.ecn,
                    contents: transmit.contents,
                    segment_size: transmit.segment_size,
                    src_ip: transmit.src_ip.map(|ip| match ip {
                        IpAddr::V4(src_v4) => IpAddr::V6(src_v4.to_ipv6_mapped()),
                        IpAddr::V6(src_v6) => IpAddr::V6(src_v6),
                    }),
                };
                return self.inner.try_send(&mapped);
            }
        }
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

fn is_transient_udp_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::ConnectionReset
    ) || matches!(err.raw_os_error(), Some(10040 | 10054))
}

/// Generates a CSPRNG non-zero 128-bit `RLY1` session token.
pub fn generate_relay_session_token() -> Result<[u8; RELAY_TOKEN_LEN], TransportError> {
    let mut token = [0u8; RELAY_TOKEN_LEN];
    for _ in 0..4 {
        getrandom::getrandom(&mut token)
            .map_err(|e| TransportError::Connection(format!("relay token RNG failed: {e}")))?;
        if token.iter().any(|&b| b != 0) {
            return Ok(token);
        }
    }
    Err(TransportError::Connection(
        "relay token RNG produced all-zero token".to_owned(),
    ))
}

/// Deterministically derives a non-zero 128-bit `RLY1` session token from a shared secret string.
pub fn derive_relay_session_token(secret: &str) -> [u8; RELAY_TOKEN_LEN] {
    let mut hasher = Sha256::new();
    hasher.update(b"VELOX_RLY1_TOKEN_V1:");
    hasher.update(secret.as_bytes());
    let digest = hasher.finalize();
    let mut token = [0u8; RELAY_TOKEN_LEN];
    token.copy_from_slice(&digest[..RELAY_TOKEN_LEN]);
    if token.iter().all(|&b| b == 0) {
        token[0] = 1;
    }
    token
}

fn decode_hex_relay_token(hex_str: &str) -> Option<[u8; RELAY_TOKEN_LEN]> {
    if hex_str.len() != RELAY_TOKEN_LEN * 2 || !hex_str.is_ascii() {
        return None;
    }
    let bytes = hex_str.as_bytes();
    let mut token = [0u8; RELAY_TOKEN_LEN];
    for (idx, slot) in token.iter_mut().enumerate() {
        let hi = (bytes[idx * 2] as char).to_digit(16)?;
        let lo = (bytes[idx * 2 + 1] as char).to_digit(16)?;
        *slot = ((hi << 4) | lo) as u8;
    }
    if token.iter().all(|&b| b == 0) {
        return None;
    }
    Some(token)
}

/// Canonical relay token resolver shared across Host, Windows Client, Tray, and Android:
/// 1) If `explicit_token_or_passphrase` is non-empty (trimmed): decodes 32-char valid non-zero
///    hex directly into `[u8; 16]`, otherwise derives via [`derive_relay_session_token`].
/// 2) Else if `cert_sha256` is non-empty (trimmed): normalizes to ASCII lowercase and derives
///    via [`derive_relay_session_token`].
/// 3) Else if `fallback_secret` is non-empty (trimmed): derives via [`derive_relay_session_token`].
/// 4) Else returns `None`.
pub fn resolve_canonical_relay_token(
    explicit_token_or_passphrase: Option<&str>,
    cert_sha256: Option<&str>,
    fallback_secret: Option<&str>,
) -> Option<[u8; RELAY_TOKEN_LEN]> {
    if let Some(trimmed) = explicit_token_or_passphrase
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(decoded) = decode_hex_relay_token(trimmed) {
            return Some(decoded);
        }
        return Some(derive_relay_session_token(trimmed));
    }
    if let Some(trimmed) = cert_sha256.map(str::trim).filter(|s| !s.is_empty()) {
        let normalized = trimmed.to_ascii_lowercase();
        return Some(derive_relay_session_token(&normalized));
    }
    if let Some(trimmed) = fallback_secret.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(derive_relay_session_token(trimmed));
    }
    None
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn relay_block_expiry_secs(duration: Duration) -> u64 {
    let clamped = duration.min(Duration::from_secs(86_400));
    let secs = clamped
        .as_secs()
        .max(u64::from(clamped.subsec_nanos() > 0));
    current_unix_secs().saturating_add(secs)
}

/// Encodes a 20-byte `RLY1` keepalive/registration packet (`[b'R', b'L', b'Y', b'1', token(16B)]`).
pub fn encode_relay_keepalive(
    token: &[u8; RELAY_TOKEN_LEN],
) -> Result<[u8; RELAY_HEADER_LEN], TransportError> {
    if token.iter().all(|&b| b == 0) {
        return Err(TransportError::Protocol(ProtocolError::InvalidField(
            "relay session token must not be all zeros",
        )));
    }
    let mut buf = [0u8; RELAY_HEADER_LEN];
    buf[..4].copy_from_slice(RELAY_MAGIC);
    buf[4..RELAY_HEADER_LEN].copy_from_slice(token);
    Ok(buf)
}

/// Wraps an opaque encrypted QUIC payload inside an `RLY1` datagram (`<= 1500B`).
pub fn encode_relay_packet(
    token: &[u8; RELAY_TOKEN_LEN],
    payload: &[u8],
) -> Result<Vec<u8>, TransportError> {
    if token.iter().all(|&b| b == 0) {
        return Err(TransportError::Protocol(ProtocolError::InvalidField(
            "relay session token must not be all zeros",
        )));
    }
    if payload.is_empty() {
        return Err(TransportError::Protocol(ProtocolError::InvalidField(
            "relay payload must not be empty",
        )));
    }
    if payload.len() > RELAY_MAX_PAYLOAD_BYTES {
        return Err(TransportError::Protocol(ProtocolError::MessageTooLarge {
            actual: payload.len(),
            max: RELAY_MAX_PAYLOAD_BYTES,
        }));
    }
    let mut out = Vec::with_capacity(RELAY_HEADER_LEN + payload.len());
    out.extend_from_slice(RELAY_MAGIC);
    out.extend_from_slice(token);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decodes a non-empty `RLY1` relayed QUIC datagram into `(session_token, opaque_quic_payload)`.
pub fn decode_relay_packet(buf: &[u8]) -> Option<([u8; RELAY_TOKEN_LEN], &[u8])> {
    if buf.len() <= RELAY_HEADER_LEN
        || buf.len() > RELAY_MAX_PACKET_BYTES
        || &buf[..4] != RELAY_MAGIC
    {
        return None;
    }
    let mut token = [0u8; RELAY_TOKEN_LEN];
    token.copy_from_slice(&buf[4..RELAY_HEADER_LEN]);
    if token.iter().all(|&b| b == 0) {
        return None;
    }
    Some((token, &buf[RELAY_HEADER_LEN..]))
}

/// Local loopback UDP proxy that transparently encapsulates/decapsulates `RLY1 + session_token`
/// in front of Quinn so TLS 1.3 remains 100% end-to-end encrypted through an untrusted UDP relay.
pub struct RelayUdpBridge {
    local_addr: SocketAddr,
    relay_addr: SocketAddr,
    token: [u8; RELAY_TOKEN_LEN],
    shutdown_tx: watch::Sender<bool>,
}

impl RelayUdpBridge {
    /// Starts a host-side bridge forwarding between `relay_addr` (framed with `RLY1 + token`)
    /// and a local `QuicHostServer` bound at `local_host_addr`.
    pub async fn start_for_host(
        relay_addr: SocketAddr,
        token: [u8; RELAY_TOKEN_LEN],
        local_host_addr: SocketAddr,
    ) -> Result<Self, TransportError> {
        if relay_addr.port() == 0 || local_host_addr.port() == 0 {
            return Err(TransportError::Protocol(ProtocolError::InvalidField(
                "relay_addr and local_host_addr must have non-zero ports",
            )));
        }
        let keepalive = encode_relay_keepalive(&token)?;

        let local_bind = if local_host_addr.is_ipv6() {
            SocketAddr::from((Ipv6Addr::LOCALHOST, 0))
        } else {
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
        };
        let relay_bind = if relay_addr.is_ipv6() {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
        } else {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        };

        let local_sock = tokio::net::UdpSocket::bind(local_bind).await?;
        let relay_sock = tokio::net::UdpSocket::bind(relay_bind).await?;
        let local_addr = local_sock.local_addr()?;

        // Register host endpoint on the relay immediately before returning.
        relay_sock.send_to(&keepalive, relay_addr).await?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        tokio::spawn(async move {
            let mut relay_buf = [0u8; RELAY_MAX_PACKET_BYTES + 1];
            let mut local_buf = [0u8; RELAY_MAX_PACKET_BYTES + 1];
            let mut out_buf = [0u8; RELAY_MAX_PACKET_BYTES];
            out_buf[..4].copy_from_slice(RELAY_MAGIC);
            out_buf[4..RELAY_HEADER_LEN].copy_from_slice(&token);

            let mut keepalive_tick = tokio::time::interval(RELAY_KEEPALIVE_INTERVAL);
            keepalive_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            keepalive_tick.tick().await;

            loop {
                tokio::select! {
                    _ = wait_for_shutdown(&mut shutdown_rx) => break,
                    _ = keepalive_tick.tick() => {
                        let _ = relay_sock.send_to(&keepalive, relay_addr).await;
                    }
                    res = relay_sock.recv_from(&mut relay_buf) => {
                        match res {
                            Ok((len, src)) => {
                                if !matches_signaling_peer(src, relay_addr) {
                                    continue;
                                }
                                if let Some((pkt_token, payload)) = decode_relay_packet(&relay_buf[..len]) {
                                    if constant_time_eq(&pkt_token, &token) {
                                        let _ = local_sock.send_to(payload, local_host_addr).await;
                                    }
                                }
                            }
                            Err(err) if is_transient_udp_error(&err) => {}
                            Err(_) => break,
                        }
                    }
                    res = local_sock.recv_from(&mut local_buf) => {
                        match res {
                            Ok((len, src)) => {
                                if canonical_ip(src.ip()) != canonical_ip(local_host_addr.ip())
                                    || src.port() != local_host_addr.port()
                                {
                                    continue;
                                }
                                if len == 0 || len > RELAY_MAX_PAYLOAD_BYTES {
                                    continue;
                                }
                                out_buf[RELAY_HEADER_LEN..RELAY_HEADER_LEN + len]
                                    .copy_from_slice(&local_buf[..len]);
                                let _ = relay_sock
                                    .send_to(&out_buf[..RELAY_HEADER_LEN + len], relay_addr)
                                    .await;
                            }
                            Err(err) if is_transient_udp_error(&err) => {}
                            Err(_) => break,
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            relay_addr,
            token,
            shutdown_tx,
        })
    }

    /// Starts a client-side bridge exposing a local loopback UDP endpoint (`Self::local_addr()`)
    /// to which Quinn connects normally while all packets are relayed via `RLY1 + token`.
    pub async fn start_for_client(
        relay_addr: SocketAddr,
        token: [u8; RELAY_TOKEN_LEN],
    ) -> Result<Self, TransportError> {
        if relay_addr.port() == 0 {
            return Err(TransportError::Protocol(ProtocolError::InvalidField(
                "relay_addr must have a non-zero port",
            )));
        }
        let keepalive = encode_relay_keepalive(&token)?;

        let local_bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let relay_bind = if relay_addr.is_ipv6() {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
        } else {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
        };

        let local_sock = tokio::net::UdpSocket::bind(local_bind).await?;
        let relay_sock = tokio::net::UdpSocket::bind(relay_bind).await?;
        let local_addr = local_sock.local_addr()?;

        // Register client endpoint on the relay immediately.
        relay_sock.send_to(&keepalive, relay_addr).await?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        tokio::spawn(async move {
            let mut relay_buf = [0u8; RELAY_MAX_PACKET_BYTES + 1];
            let mut local_buf = [0u8; RELAY_MAX_PACKET_BYTES + 1];
            let mut out_buf = [0u8; RELAY_MAX_PACKET_BYTES];
            out_buf[..4].copy_from_slice(RELAY_MAGIC);
            out_buf[4..RELAY_HEADER_LEN].copy_from_slice(&token);
            let mut client_peer: Option<SocketAddr> = None;

            let mut keepalive_tick = tokio::time::interval(RELAY_KEEPALIVE_INTERVAL);
            keepalive_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            keepalive_tick.tick().await;

            loop {
                tokio::select! {
                    _ = wait_for_shutdown(&mut shutdown_rx) => break,
                    _ = keepalive_tick.tick() => {
                        let _ = relay_sock.send_to(&keepalive, relay_addr).await;
                    }
                    res = local_sock.recv_from(&mut local_buf) => {
                        match res {
                            Ok((len, src)) => {
                                if !canonical_ip(src.ip()).is_loopback() {
                                    continue;
                                }
                                let peer = *client_peer.get_or_insert(src);
                                if src != peer {
                                    continue;
                                }
                                if len == 0 || len > RELAY_MAX_PAYLOAD_BYTES {
                                    continue;
                                }
                                out_buf[RELAY_HEADER_LEN..RELAY_HEADER_LEN + len]
                                    .copy_from_slice(&local_buf[..len]);
                                let _ = relay_sock
                                    .send_to(&out_buf[..RELAY_HEADER_LEN + len], relay_addr)
                                    .await;
                            }
                            Err(err) if is_transient_udp_error(&err) => {}
                            Err(_) => break,
                        }
                    }
                    res = relay_sock.recv_from(&mut relay_buf) => {
                        match res {
                            Ok((len, src)) => {
                                if !matches_signaling_peer(src, relay_addr) {
                                    continue;
                                }
                                if let Some(peer) = client_peer {
                                    if let Some((pkt_token, payload)) = decode_relay_packet(&relay_buf[..len]) {
                                        if constant_time_eq(&pkt_token, &token) {
                                            let _ = local_sock.send_to(payload, peer).await;
                                        }
                                    }
                                }
                            }
                            Err(err) if is_transient_udp_error(&err) => {}
                            Err(_) => break,
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            relay_addr,
            token,
            shutdown_tx,
        })
    }

    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub const fn relay_addr(&self) -> SocketAddr {
        self.relay_addr
    }

    pub const fn token(&self) -> [u8; RELAY_TOKEN_LEN] {
        self.token
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for RelayUdpBridge {
    fn drop(&mut self) {
        self.stop();
    }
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

/// Access privilege level granted to a connected remote client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessLevel {
    FullControl,
    ViewOnly,
}

impl AccessLevel {
    pub const fn is_view_only(self) -> bool {
        matches!(self, Self::ViewOnly)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FullControl => "full_control",
            Self::ViewOnly => "view_only",
        }
    }
}

/// Snapshot metadata for an active connected client in multi-client mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedClientInfo {
    pub client_id: u64,
    pub client_name: String,
    pub peer_addr: SocketAddr,
    pub platform: PlatformKind,
    pub access_level: AccessLevel,
    pub is_relayed: bool,
}

struct ActiveVideoStream {
    gop_id: u32,
    send: quinn::SendStream,
}

#[derive(Clone)]
struct OutboundClientVideoFrame {
    frame_id: u32,
    timestamp_us: u32,
    codec: CodecId,
    is_keyframe: bool,
    payload: Bytes,
}

#[derive(Clone)]
struct ActiveClient {
    client_id: u64,
    conn: quinn::Connection,
    peer_addr: SocketAddr,
    platform: PlatformKind,
    client_name: String,
    access_level: AccessLevel,
    is_relayed: bool,
    audio_muted: Arc<AtomicBool>,
    video_paused: Arc<AtomicBool>,
    control_tx: mpsc::Sender<ControlMessage>,
    clipboard_tx: mpsc::Sender<ClipboardPayload>,
    video_tx: mpsc::Sender<OutboundClientVideoFrame>,
    has_active_gop: Arc<AtomicBool>,
    last_stream_frame_at: Arc<Mutex<Option<Instant>>>,
    supports_fec: Arc<AtomicBool>,
    consecutive_video_drops: Arc<AtomicU32>,
}

impl ActiveClient {
    fn input_allowed(&self) -> bool {
        self.access_level == AccessLevel::FullControl
    }

    fn info(&self) -> ConnectedClientInfo {
        ConnectedClientInfo {
            client_id: self.client_id,
            client_name: self.client_name.clone(),
            peer_addr: self.peer_addr,
            platform: self.platform,
            access_level: self.access_level,
            is_relayed: self.is_relayed,
        }
    }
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
    pub is_relayed: bool,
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
    pub is_relayed: bool,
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
    max_clients: Arc<AtomicUsize>,
    next_client_id: Arc<AtomicU64>,
    active_clients: Arc<RwLock<Vec<ActiveClient>>>,
    active_clients_fec: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>,
    authenticated_wan_ips: Arc<Mutex<HashMap<u64, IpAddr>>>,
    relay_bridge_addrs: Arc<Mutex<HashSet<SocketAddr>>>,
    relay_blocked_until: Arc<AtomicU64>,
    host_av1_encode_supported: Arc<AtomicBool>,
    host_hevc_encode_supported: Arc<AtomicBool>,
    live_video_codec: Arc<AtomicU8>,
    last_cursor_shape: Arc<Mutex<Option<CursorShapeData>>>,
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
    pub is_relayed: bool,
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
    PrivacyModeChanged { enabled: bool },
    ChromaModeChanged { mode: ChromaMode },
    GamepadState(GamepadState),
    MicAudioPacket { seq: u16, opus_data: Vec<u8> },
    LaserPing {
        client_name: String,
        x_norm: u16,
        y_norm: u16,
        color_idx: u8,
    },
    ClipboardV2 {
        client_id: u64,
        payload: AetherClipboardPayload,
    },
    FileTransferV2 {
        client_id: u64,
        control: AetherFileTransferControl,
    },
    MediaControlV2 {
        client_id: u64,
        control: AetherMediaControl,
    },
    TelemetryV2 {
        client_id: u64,
        client_name: String,
        telemetry: AetherDeviceTelemetry,
    },
    RemoteInputV2 {
        client_id: u64,
        control: AetherRemoteInputControl,
        all_video_paused: bool,
    },
    KvmV2 {
        client_id: u64,
        control: AetherKvmControl,
    },
    RezumeV2 {
        client_id: u64,
        client_name: String,
        handoff: AetherRezumeHandoff,
    },
    NotificationV2 {
        client_id: u64,
        client_name: String,
        notification: AetherNotificationBridge,
    },
    DropV2 {
        client_id: u64,
        device_name: String,
        message: AetherDropMessage,
    },
    PhoneControlV2 {
        client_id: u64,
        device_name: String,
        control: AetherPhoneControl,
    },
    PhoneDataV2 {
        client_id: u64,
        device_name: String,
        data: AetherPhoneData,
    },
    CompanionV3 {
        client_id: u64,
        device_name: String,
        packet: AetherCompanionPacket,
    },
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
    max_clients: Arc<AtomicUsize>,
    fec_enabled: Arc<AtomicBool>,
    socket_dropped: Arc<(Mutex<bool>, Condvar)>,
    active_clients: Arc<RwLock<Vec<ActiveClient>>>,
    active_clients_fec: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>,
    relay_bridge_addrs: Arc<Mutex<HashSet<SocketAddr>>>,
    relay_bridges: Mutex<HashMap<[u8; RELAY_TOKEN_LEN], RelayUdpBridge>>,
    relay_blocked_until: Arc<AtomicU64>,
    host_av1_encode_supported: Arc<AtomicBool>,
    host_hevc_encode_supported: Arc<AtomicBool>,
    live_video_codec: Arc<AtomicU8>,
    last_cursor_shape: Arc<Mutex<Option<CursorShapeData>>>,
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
        let is_dual_stack = is_ipv6_dual_stack_socket(&socket);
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
        let authenticated_wan_ips: Arc<Mutex<HashMap<u64, IpAddr>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let wan_dropped_packets = Arc::new(AtomicU64::new(0));
        let socket_dropped = Arc::new((Mutex::new(false), Condvar::new()));
        let (raw_rx_tx, raw_rx_rx) = mpsc::channel::<(SocketAddr, Vec<u8>)>(MUX_SIGNALING_RX_CAP);
        let mux_socket = Arc::new(VeloxMuxUdpSocket {
            inner,
            raw_send_socket,
            is_dual_stack,
            signaling_peer: Arc::clone(&signaling_peer),
            allow_public_wan,
            punched_wan_peers,
            stun_servers,
            authenticated_wan_ips,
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

        let active_clients: Arc<RwLock<Vec<ActiveClient>>> = Arc::new(RwLock::new(Vec::new()));
        let active_clients_fec: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let relay_bridge_addrs: Arc<Mutex<HashSet<SocketAddr>>> =
            Arc::new(Mutex::new(HashSet::new()));
        let relay_blocked_until = Arc::new(AtomicU64::new(0));
        let host_av1_encode_supported = Arc::new(AtomicBool::new(false));
        let host_hevc_encode_supported = Arc::new(AtomicBool::new(true));
        let live_video_codec = Arc::new(AtomicU8::new(0));
        let last_cursor_shape: Arc<Mutex<Option<CursorShapeData>>> = Arc::new(Mutex::new(None));
        let max_clients = Arc::new(AtomicUsize::new(DEFAULT_MAX_CLIENTS));
        let next_client_id = Arc::new(AtomicU64::new(1));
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
            max_clients: Arc::clone(&max_clients),
            next_client_id,
            active_clients: Arc::clone(&active_clients),
            active_clients_fec: Arc::clone(&active_clients_fec),
            authenticated_wan_ips: Arc::clone(&mux_socket.authenticated_wan_ips),
            relay_bridge_addrs: Arc::clone(&relay_bridge_addrs),
            relay_blocked_until: Arc::clone(&relay_blocked_until),
            host_av1_encode_supported: Arc::clone(&host_av1_encode_supported),
            host_hevc_encode_supported: Arc::clone(&host_hevc_encode_supported),
            live_video_codec: Arc::clone(&live_video_codec),
            last_cursor_shape: Arc::clone(&last_cursor_shape),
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
                        let remote_addr = connecting.remote_address();
                        let is_own_relay_bridge = shared
                            .relay_bridge_addrs
                            .lock()
                            .ok()
                            .is_some_and(|g| g.contains(&remote_addr));
                        if is_own_relay_bridge
                            && current_unix_secs()
                                < shared.relay_blocked_until.load(Ordering::Acquire)
                        {
                            tracing::warn!(
                                remote = %remote_addr,
                                "dropping incoming relayed QUIC connection: relay temporarily blocked"
                            );
                            emit_security_audit(
                                &shared,
                                SecurityAuditKind::RateLimited,
                                remote_addr,
                                "-",
                                "relay_pre_accept",
                                "relay temporarily blocked",
                            );
                            drop(connecting);
                            continue;
                        }
                        if shared.reject_loopback_clients.load(Ordering::Relaxed)
                            && canonical_ip(remote_addr.ip()).is_loopback()
                            && !is_own_relay_bridge
                        {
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
                            if let Err(err) = handle_host_connection(
                                connecting,
                                permit,
                                shared_conn,
                                sd_conn,
                                is_own_relay_bridge,
                            )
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
                max_clients,
                fec_enabled,
                socket_dropped,
                active_clients,
                active_clients_fec,
                relay_bridge_addrs,
                relay_bridges: Mutex::new(HashMap::new()),
                relay_blocked_until,
                host_av1_encode_supported,
                host_hevc_encode_supported,
                live_video_codec,
                last_cursor_shape,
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

    /// Configures the maximum number of simultaneous connected clients (clamped to `1..=4`).
    pub fn set_max_clients(&self, n: usize) {
        let clamped = n.clamp(1, MAX_SUPPORTED_CLIENTS);
        self.max_clients.store(clamped, Ordering::Release);
    }

    /// Returns the configured maximum number of simultaneous connected clients (`1..=4`).
    pub fn max_clients(&self) -> usize {
        self.max_clients.load(Ordering::Acquire)
    }

    /// Declares whether this host's hardware encoder actually supports AV1 encoding (default `false`).
    pub fn set_host_av1_encode_supported(&self, supported: bool) {
        self.host_av1_encode_supported
            .store(supported, Ordering::Release);
    }

    /// Declares whether this host's hardware encoder actually supports HEVC encoding (default `true`).
    pub fn set_host_hevc_encode_supported(&self, supported: bool) {
        self.host_hevc_encode_supported
            .store(supported, Ordering::Release);
    }

    /// Advertises the currently active shared video codec (or `None` when idle) so joining
    /// multi-client peers receive the real live stream codec in `Welcome.selected_codec`.
    pub fn set_live_video_codec(&self, codec: Option<CodecId>) {
        let encoded = match codec {
            Some(c) if c.is_video() => c as u8,
            _ => 0,
        };
        self.live_video_codec.store(encoded, Ordering::Release);
    }

    /// Returns `true` when incoming connections via the UDP relay bridge are temporarily blocked
    /// (e.g. after a `Kick & Block` on a relayed peer).
    pub fn is_relay_blocked(&self) -> bool {
        current_unix_secs() < self.relay_blocked_until.load(Ordering::Acquire)
    }

    /// Returns a snapshot of all currently connected clients with their unique `client_id`,
    /// name, address, platform, and `AccessLevel`.
    pub async fn connected_clients_info(&self) -> Vec<ConnectedClientInfo> {
        let guard = self.active_clients.read().await;
        guard.iter().map(ActiveClient::info).collect()
    }

    /// Returns the number of currently connected clients.
    pub async fn connected_client_count(&self) -> usize {
        self.active_clients.read().await.len()
    }

    /// Starts a zero-knowledge `RLY1` UDP relay bridge forwarding encrypted QUIC datagrams
    /// between `relay_addr` (using `token`) and this host's QUIC UDP socket.
    /// Returns the local bridge socket address.
    pub async fn enable_udp_relay(
        &self,
        relay_addr: SocketAddr,
        token: [u8; RELAY_TOKEN_LEN],
    ) -> Result<SocketAddr, TransportError> {
        let local_target = if self.local_addr.ip().is_unspecified() {
            if self.local_addr.is_ipv6() {
                SocketAddr::from((Ipv6Addr::LOCALHOST, self.local_addr.port()))
            } else {
                SocketAddr::from((Ipv4Addr::LOCALHOST, self.local_addr.port()))
            }
        } else {
            self.local_addr
        };

        let bridge = RelayUdpBridge::start_for_host(relay_addr, token, local_target).await?;
        let bridge_local = bridge.local_addr();

        if let Ok(mut addrs) = self.relay_bridge_addrs.lock() {
            addrs.insert(bridge_local);
        }
        if let Ok(mut map) = self.relay_bridges.lock() {
            if let Some(old) = map.insert(token, bridge) {
                let old_addr = old.local_addr();
                old.stop();
                if let Ok(mut addrs) = self.relay_bridge_addrs.lock() {
                    addrs.remove(&old_addr);
                }
            }
            // Bound active relay bridges to MAX_SUPPORTED_CLIENTS.
            while map.len() > MAX_SUPPORTED_CLIENTS {
                let victim = map.keys().find(|&&k| k != token).copied();
                if let Some(k) = victim {
                    if let Some(old) = map.remove(&k) {
                        let old_addr = old.local_addr();
                        old.stop();
                        if let Ok(mut addrs) = self.relay_bridge_addrs.lock() {
                            addrs.remove(&old_addr);
                        }
                    }
                } else {
                    break;
                }
            }
        }

        Ok(bridge_local)
    }

    /// Stops and removes all active host-side UDP relay bridges.
    pub fn disable_udp_relay(&self) {
        if let Ok(mut map) = self.relay_bridges.lock() {
            for (_, bridge) in map.drain() {
                bridge.stop();
            }
        }
        if let Ok(mut addrs) = self.relay_bridge_addrs.lock() {
            addrs.clear();
        }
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
        let send_target = map_target_for_v6_socket(self.local_addr.is_ipv6(), target);
        for attempt in 0..4 {
            match self.mux_socket.raw_send_socket.send_to(data, send_target) {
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
        let is_dual_stack = self.mux_socket.is_dual_stack;
        let servers_owned: Vec<String> = stun_servers
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();

        let resolved: Vec<SocketAddr> = tokio::task::spawn_blocking(move || {
            let mut v4_out = Vec::new();
            let mut v6_out = Vec::new();
            let mut seen = HashSet::new();
            for server in servers_owned {
                if let Ok(addrs) = server.to_socket_addrs() {
                    let mut per_server_v4 = 0usize;
                    let mut per_server_v6 = 0usize;
                    for addr in addrs {
                        if addr.port() == 0 || !seen.insert(addr) {
                            continue;
                        }
                        if addr.is_ipv4() {
                            if (!local_is_v6 || is_dual_stack)
                                && per_server_v4 < 2
                                && v4_out.len() < 4
                            {
                                v4_out.push(addr);
                                per_server_v4 += 1;
                            }
                        } else if local_is_v6 && per_server_v6 < 2 && v6_out.len() < 4 {
                            v6_out.push(addr);
                            per_server_v6 += 1;
                        }
                    }
                }
            }
            if is_dual_stack {
                if !v4_out.is_empty() {
                    v4_out
                } else {
                    v6_out
                }
            } else if local_is_v6 {
                v6_out
            } else {
                v4_out
            }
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

    /// Opens an outbound [`STREAM_TAG_FILE_TRANSFER`] (`0x05`) bi-stream to the first active
    /// full-control client (e.g. for Host Ctrl+C file auto-push). Writes the `0x05` stream tag byte before returning.
    /// Opens an outbound file transfer stream (`0x05`) to the first connected `FullControl` client.
    pub async fn open_file_transfer_stream(
        &self,
    ) -> Result<(quinn::SendStream, quinn::RecvStream), TransportError> {
        let active = {
            let guard = self.active_clients.read().await;
            if guard.is_empty() {
                return Err(TransportError::NotConnected);
            }
            guard.iter().find(|c| c.input_allowed()).cloned()
        };
        let Some(active) = active else {
            return Err(TransportError::Stream(
                "file transfer disabled for view-only client".to_owned(),
            ));
        };
        let (mut send, recv) = active
            .conn
            .open_bi()
            .await
            .map_err(|e| TransportError::Stream(e.to_string()))?;
        send.write_all(&[STREAM_TAG_FILE_TRANSFER]).await?;
        Ok((send, recv))
    }

    /// Opens an outbound file transfer stream (`0x05`) specifically to `client_id`.
    /// Fails closed if `client_id` is no longer connected or is `ViewOnly`.
    pub async fn open_file_transfer_stream_to(
        &self,
        client_id: u64,
    ) -> Result<(quinn::SendStream, quinn::RecvStream), TransportError> {
        let active = {
            let guard = self.active_clients.read().await;
            guard.iter().find(|c| c.client_id == client_id).cloned()
        };
        let Some(active) = active else {
            return Err(TransportError::NotConnected);
        };
        if !active.input_allowed() {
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

    /// Returns `true` iff host FEC is enabled AND at least one connected client advertised
    /// `ControlMessage::ClientCapabilities { supports_fec: true, .. }`.
    pub fn is_fec_active_for_client(&self) -> bool {
        if !self.fec_enabled.load(Ordering::Relaxed) {
            return false;
        }
        self.active_clients_fec
            .lock()
            .ok()
            .is_some_and(|map| map.values().any(|flag| flag.load(Ordering::Acquire)))
    }

    /// Fans out a validated [`ControlMessage`] to all currently connected clients (non-blocking
    /// per client so one stalled client never blocks others). Returns number of clients queued.
    pub async fn send_control(&self, msg: ControlMessage) -> Result<usize, TransportError> {
        msg.validate()?;
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard.iter().map(|c| c.control_tx.clone()).collect()
        };
        if txs.is_empty() {
            return Err(TransportError::NotConnected);
        }
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        if sent == 0 {
            return Err(TransportError::ChannelClosed);
        }
        Ok(sent)
    }

    /// Sends gamepad vibration feedback (`ControlMessage::GamepadRumble`) to all connected
    /// full-control clients.
    pub async fn send_gamepad_rumble(
        &self,
        controller_idx: u8,
        large_motor: u8,
        small_motor: u8,
    ) -> Result<usize, TransportError> {
        let msg = ControlMessage::GamepadRumble {
            controller_idx,
            large_motor,
            small_motor,
        };
        msg.validate()?;
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| c.input_allowed())
                .map(|c| c.control_tx.clone())
                .collect()
        };
        if txs.is_empty() {
            return Err(TransportError::NotConnected);
        }
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Validates, caches, and fans out a host cursor shape (`ControlMessage::CursorShape`)
    /// non-blockingly to all connected clients. Newly joining clients immediately receive the
    /// latest cached cursor shape upon completing the handshake.
    pub async fn send_cursor_shape(
        &self,
        shape: CursorShapeData,
    ) -> Result<usize, TransportError> {
        shape.validate()?;
        if let Ok(mut guard) = self.last_cursor_shape.lock() {
            *guard = Some(shape.clone());
        }
        let msg = ControlMessage::CursorShape(shape);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard.iter().map(|c| c.control_tx.clone()).collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Pushes the host's current display inventory and active display index to all connected clients.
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
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard.iter().map(|c| c.control_tx.clone()).collect()
        };
        if txs.is_empty() {
            return Err(TransportError::NotConnected);
        }
        let mut any_ok = false;
        let single_client = txs.len() == 1;
        for tx in txs {
            match tx.try_send(msg.clone()) {
                Ok(()) => any_ok = true,
                Err(mpsc::error::TrySendError::Full(unsent)) if single_client => {
                    if tokio::time::timeout(Duration::from_millis(200), tx.send(unsent))
                        .await
                        .is_ok_and(|r| r.is_ok())
                    {
                        any_ok = true;
                    }
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    // Multi-client fan-out: never block healthy peers on a slow client's control queue.
                    any_ok = true;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        if any_ok {
            Ok(())
        } else {
            Err(TransportError::ChannelClosed)
        }
    }

    /// Pushes a host pipeline telemetry sample to all connected clients (non-blocking if queue full).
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
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard.iter().map(|c| c.control_tx.clone()).collect()
        };
        if txs.is_empty() {
            return Err(TransportError::NotConnected);
        }
        let mut any_alive = false;
        for tx in txs {
            match tx.try_send(msg.clone()) {
                Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => any_alive = true,
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        if any_alive {
            Ok(())
        } else {
            Err(TransportError::ChannelClosed)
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

    /// Fans out an encoded video frame to all connected clients (alias for `send_media_frame` video).
    pub async fn send_video_frame(
        &self,
        frame_id: u32,
        timestamp_us: u32,
        codec: CodecId,
        is_keyframe: bool,
        payload: &[u8],
    ) -> Result<usize, TransportError> {
        self.send_media_frame(
            frame_id,
            timestamp_us,
            MediaKind::Video,
            codec,
            is_keyframe,
            payload,
        )
        .await
    }

    /// Fans out an encoded video frame to all connected clients with zero inter-client HoL blocking.
    pub async fn broadcast_video_frame(
        &self,
        frame_id: u32,
        timestamp_us: u32,
        codec: CodecId,
        is_keyframe: bool,
        payload: &[u8],
    ) -> Result<usize, TransportError> {
        self.send_video_frame(frame_id, timestamp_us, codec, is_keyframe, payload)
            .await
    }

    /// Fans out an encoded Opus audio packet to all connected clients over low-latency QUIC datagrams.
    pub async fn send_audio_packet(
        &self,
        frame_id: u32,
        timestamp_us: u32,
        opus_payload: &[u8],
    ) -> Result<usize, TransportError> {
        self.send_media_frame(
            frame_id,
            timestamp_us,
            MediaKind::Audio,
            CodecId::Opus,
            false,
            opus_payload,
        )
        .await
    }

    /// Sends an encoded media frame to all connected clients (up to `max_clients`): H.264/HEVC/AV1
    /// video over isolated per-client Media-over-QUIC per-GOP unidirectional streams (zero cross-client
    /// head-of-line blocking; saturated slow clients drop frames / are evicted without stalling healthy
    /// peers), and Opus audio over low-latency QUIC datagrams.
    pub async fn send_media_frame(
        &self,
        frame_id: u32,
        timestamp_us: u32,
        media: MediaKind,
        codec: CodecId,
        is_keyframe: bool,
        payload: &[u8],
    ) -> Result<usize, TransportError> {
        let clients = {
            let guard = self.active_clients.read().await;
            guard.clone()
        };
        if clients.is_empty() {
            return Err(TransportError::NotConnected);
        }

        match media {
            MediaKind::Audio => {
                if !matches!(codec, CodecId::Opus) || is_keyframe {
                    return Err(TransportError::Protocol(
                        ProtocolError::IncompatibleMediaCodec {
                            media,
                            codec,
                            is_keyframe,
                        },
                    ));
                }
                let mut max_sent = 0usize;
                let mut delivered_clients = 0usize;
                let mut muted_clients = 0usize;
                let mut last_err: Option<TransportError> = None;

                for active in clients {
                    if active.audio_muted.load(Ordering::Acquire) {
                        muted_clients += 1;
                        continue;
                    }
                    let max_datagram_bytes = match active.conn.max_datagram_size() {
                        Some(size) if size > VIDEO_HEADER_LEN => {
                            size.min(VIDEO_HEADER_LEN + MAX_DATAGRAM_PAYLOAD)
                        }
                        Some(size) => {
                            last_err = Some(TransportError::Stream(format!(
                                "peer max datagram size ({size} B) too small for {VIDEO_HEADER_LEN}-byte header"
                            )));
                            continue;
                        }
                        None => {
                            last_err = Some(TransportError::Stream(
                                "peer does not support QUIC datagrams".to_owned(),
                            ));
                            continue;
                        }
                    };

                    let datagrams = match packetize_frame_with_mtu(
                        frame_id,
                        timestamp_us,
                        media,
                        codec,
                        is_keyframe,
                        payload,
                        max_datagram_bytes,
                    ) {
                        Ok(d) => d,
                        Err(e) => {
                            last_err = Some(TransportError::Stream(e.to_string()));
                            continue;
                        }
                    };
                    let count = datagrams.len();
                    let mut ok = true;
                    for dgram in datagrams {
                        if let Err(e) = active.conn.send_datagram(Bytes::from(dgram)) {
                            last_err = Some(TransportError::Stream(e.to_string()));
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        delivered_clients += 1;
                        max_sent = max_sent.max(count);
                    }
                }

                if delivered_clients > 0 {
                    Ok(max_sent)
                } else if muted_clients > 0 && last_err.is_none() {
                    Ok(0)
                } else {
                    Err(last_err.unwrap_or(TransportError::NotConnected))
                }
            }
            MediaKind::Video => {
                if !codec.is_video() {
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
                let _ = u32::try_from(payload.len()).map_err(|_| {
                    TransportError::Stream("video frame exceeds u32 length".to_owned())
                })?;

                let shared_payload = Bytes::copy_from_slice(payload);
                let host_fec_enabled = self.fec_enabled.load(Ordering::Relaxed);
                let fec_codec_ok = matches!(codec, CodecId::H264 | CodecId::Hevc);
                let default_chunks = payload.len().div_ceil(MAX_DATAGRAM_PAYLOAD).max(1);

                let mut max_chunks = 0usize;
                let mut healthy_clients = 0usize;
                let mut closed_clients = 0usize;
                let mut to_evict: Vec<u64> = Vec::new();

                for active in &clients {
                    if active.video_paused.load(Ordering::Acquire) {
                        healthy_clients += 1;
                        continue;
                    }
                    // Hybrid opt-in fast-path: small P-frames <= 16 KiB may use zero-RTT Reed-Solomon
                    // FEC QUIC Datagrams (H.264/HEVC) when BOTH host and client explicitly enable FEC,
                    // a GOP is active, and no recent MoQ Uni-Stream frame is still in flight.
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
                        && fec_codec_ok
                        && payload.len() <= FEC_HYBRID_MAX_FRAME_BYTES.min(FEC_MAX_FRAME_BYTES)
                        && host_fec_enabled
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
                                    let mut send_failed = false;
                                    for (idx, dgram) in datagrams.into_iter().enumerate() {
                                        match active.conn.send_datagram(Bytes::from(dgram)) {
                                            Ok(()) => {}
                                            Err(quinn::SendDatagramError::TooLarge) if idx == 0 => {
                                                fallback_to_stream = true;
                                                break;
                                            }
                                            Err(_) => {
                                                send_failed = true;
                                                break;
                                            }
                                        }
                                    }
                                    if !fallback_to_stream {
                                        if send_failed {
                                            closed_clients += 1;
                                            to_evict.push(active.client_id);
                                        } else {
                                            active
                                                .consecutive_video_drops
                                                .store(0, Ordering::Relaxed);
                                            healthy_clients += 1;
                                            max_chunks = max_chunks.max(count);
                                        }
                                        continue;
                                    }
                                }
                                Err(FecError::TooManyDataShards { .. }) => {
                                    // Seamlessly fall back to MoQ Per-GOP Uni-Stream on constrained MTU.
                                }
                                Err(_) => {}
                            }
                        }
                    }

                    // MoQ Per-GOP Uni-Stream path dispatched non-blockingly to this client's isolated writer.
                    if !is_keyframe && !active.has_active_gop.load(Ordering::Acquire) {
                        // Drop orphaned P-frames until the next recovery IDR starts a valid GOP.
                        healthy_clients += 1;
                        continue;
                    }

                    let frame = OutboundClientVideoFrame {
                        frame_id,
                        timestamp_us,
                        codec,
                        is_keyframe,
                        payload: shared_payload.clone(),
                    };

                    match active.video_tx.try_send(frame) {
                        Ok(()) => {
                            active.consecutive_video_drops.store(0, Ordering::Relaxed);
                            if is_keyframe {
                                active.has_active_gop.store(true, Ordering::Release);
                            }
                            if is_keyframe
                                || payload.len()
                                    > FEC_HYBRID_MAX_FRAME_BYTES.min(FEC_MAX_FRAME_BYTES)
                            {
                                if let Ok(mut last_ts) = active.last_stream_frame_at.lock() {
                                    *last_ts = Some(Instant::now());
                                }
                            }
                            healthy_clients += 1;
                            max_chunks = max_chunks.max(default_chunks);
                        }
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            // Slow/congested client: NEVER block healthy clients!
                            // Reset active GOP so this client waits cleanly for the next IDR,
                            // and evict if persistently saturated.
                            active.has_active_gop.store(false, Ordering::Release);
                            let drops = active
                                .consecutive_video_drops
                                .fetch_add(1, Ordering::Relaxed)
                                .saturating_add(1);
                            if drops >= SLOW_CLIENT_EVICT_DROPS {
                                to_evict.push(active.client_id);
                            } else {
                                healthy_clients += 1;
                            }
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            active.has_active_gop.store(false, Ordering::Release);
                            closed_clients += 1;
                            to_evict.push(active.client_id);
                        }
                    }
                }

                if !to_evict.is_empty() {
                    let (evicted, notify_all_muted, notify_all_video_paused): (
                        Vec<ActiveClient>,
                        bool,
                        bool,
                    ) = {
                        let mut guard = self.active_clients.write().await;
                        let mut removed = Vec::new();
                        let mut removed_any_unmuted = false;
                        let mut removed_any_video_active = false;
                        let mut idx = 0;
                        while idx < guard.len() {
                            if to_evict.contains(&guard[idx].client_id) {
                                let c = guard.swap_remove(idx);
                                if !c.audio_muted.load(Ordering::Acquire) {
                                    removed_any_unmuted = true;
                                }
                                if !c.video_paused.load(Ordering::Acquire) {
                                    removed_any_video_active = true;
                                }
                                if let Ok(mut fec_map) = self.active_clients_fec.lock() {
                                    fec_map.remove(&c.client_id);
                                }
                                if let Ok(mut wan_map) = self.mux_socket.authenticated_wan_ips.lock()
                                {
                                    wan_map.remove(&c.client_id);
                                }
                                removed.push(c);
                            } else {
                                idx += 1;
                            }
                        }
                        let all_remaining_muted = removed_any_unmuted
                            && !guard.is_empty()
                            && guard.iter().all(|c| c.audio_muted.load(Ordering::Acquire));
                        let all_remaining_video_paused = removed_any_video_active
                            && !guard.is_empty()
                            && guard.iter().all(|c| c.video_paused.load(Ordering::Acquire));
                        (removed, all_remaining_muted, all_remaining_video_paused)
                    };
                    let evicted_count = evicted.len();
                    for c in evicted {
                        tracing::warn!(
                            client_id = c.client_id,
                            client_name = %c.client_name,
                            "evicting saturated/disconnected client without blocking peers"
                        );
                        c.conn.close(6u32.into(), b"client video queue saturated");
                    }
                    if evicted_count > 0 {
                        let event_tx = self.event_tx.clone();
                        let mut shutdown_rx = self.shutdown_tx.subscribe();
                        tokio::spawn(async move {
                            for _ in 0..evicted_count {
                                tokio::select! {
                                    _ = wait_for_shutdown(&mut shutdown_rx) => return,
                                    _ = event_tx.send(HostEvent::ClientDisconnected {
                                        reason: "client video queue saturated".to_owned(),
                                    }) => {}
                                }
                            }
                            if notify_all_muted {
                                tokio::select! {
                                    _ = wait_for_shutdown(&mut shutdown_rx) => {}
                                    _ = event_tx.send(HostEvent::AudioMuteChanged(true)) => {}
                                }
                            }
                            if notify_all_video_paused {
                                tokio::select! {
                                    _ = wait_for_shutdown(&mut shutdown_rx) => {}
                                    _ = event_tx.send(HostEvent::SessionModeChanged { kvm_only: true }) => {}
                                }
                            }
                        });
                    }
                }

                if healthy_clients > 0 {
                    Ok(max_chunks)
                } else if closed_clients > 0 {
                    Err(TransportError::ChannelClosed)
                } else {
                    Err(TransportError::Stream(
                        "all connected clients saturated".to_owned(),
                    ))
                }
            }
        }
    }

    pub async fn send_clipboard(&self, payload: ClipboardPayload) -> Result<(), TransportError> {
        self.send_clipboard_except(payload, None).await
    }

    /// Sends a legacy [`ClipboardPayload`] to all connected `FullControl` clients, optionally
    /// excluding `exclude_client_id` to avoid echoing back to the originating peer in multi-client fan-out.
    pub async fn send_clipboard_except(
        &self,
        payload: ClipboardPayload,
        exclude_client_id: Option<u64>,
    ) -> Result<(), TransportError> {
        payload.validate()?;
        let txs: Vec<mpsc::Sender<ClipboardPayload>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| c.input_allowed() && exclude_client_id != Some(c.client_id))
                .map(|c| c.clipboard_tx.clone())
                .collect()
        };
        if txs.is_empty() {
            let any_connected = !self.active_clients.read().await.is_empty();
            if any_connected {
                return Ok(());
            }
            return Err(TransportError::NotConnected);
        }
        let mut any_ok = false;
        let single_client = txs.len() == 1;
        for tx in txs {
            match tx.try_send(payload.clone()) {
                Ok(()) => any_ok = true,
                Err(mpsc::error::TrySendError::Full(unsent)) if single_client => {
                    if tokio::time::timeout(Duration::from_millis(200), tx.send(unsent))
                        .await
                        .is_ok_and(|r| r.is_ok())
                    {
                        any_ok = true;
                    }
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    // Multi-client fan-out: never block healthy peers on a stalled client's clipboard queue.
                    any_ok = true;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {}
            }
        }
        if any_ok {
            Ok(())
        } else {
            Err(TransportError::ChannelClosed)
        }
    }

    /// Sends a validated Aether v2 clipboard metadata/text payload (`ClipboardV2`, tag `25`) to
    /// all connected `FullControl` clients (`ViewOnly` peers are strictly excluded).
    pub async fn send_clipboard_v2(
        &self,
        payload: AetherClipboardPayload,
    ) -> Result<usize, TransportError> {
        self.send_clipboard_v2_except(payload, None).await
    }

    /// Sends a validated Aether v2 clipboard payload to all connected `FullControl` clients,
    /// optionally excluding `exclude_client_id` to prevent echo loops during multi-client fan-out.
    pub async fn send_clipboard_v2_except(
        &self,
        payload: AetherClipboardPayload,
        exclude_client_id: Option<u64>,
    ) -> Result<usize, TransportError> {
        payload.validate()?;
        let msg = ControlMessage::ClipboardV2(payload);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| c.input_allowed() && exclude_client_id != Some(c.client_id))
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Sends a validated Aether v2 file transfer coordination update (`FileTransferV2`, tag `26`)
    /// to a specific `FullControl` client (or all `FullControl` clients when `target_client_id`
    /// is `None`).
    pub async fn send_file_transfer_v2(
        &self,
        control: AetherFileTransferControl,
        target_client_id: Option<u64>,
    ) -> Result<usize, TransportError> {
        control.validate()?;
        let msg = ControlMessage::FileTransferV2(control);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| {
                    c.input_allowed() && target_client_id.is_none_or(|id| id == c.client_id)
                })
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Sends a validated Aether v2 media/volume state snapshot (`MediaControlV2`, tag `27`) to
    /// a specific `FullControl` client (or all `FullControl` clients when `target_client_id`
    /// is `None`). `ViewOnly` clients are excluded to prevent leaking media track metadata.
    pub async fn send_media_control_v2(
        &self,
        control: AetherMediaControl,
        target_client_id: Option<u64>,
    ) -> Result<usize, TransportError> {
        control.validate()?;
        let msg = ControlMessage::MediaControlV2(control);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| {
                    c.input_allowed() && target_client_id.is_none_or(|id| id == c.client_id)
                })
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Sends a validated Aether v2 device telemetry snapshot (`TelemetryV2`, tag `28`) to a
    /// specific `FullControl` client (or all `FullControl` clients when `target_client_id` is
    /// `None`). `ViewOnly` clients are excluded to prevent exposing host hardware/battery metrics.
    pub async fn send_telemetry_v2(
        &self,
        telemetry: AetherDeviceTelemetry,
        target_client_id: Option<u64>,
    ) -> Result<usize, TransportError> {
        telemetry.validate()?;
        let msg = ControlMessage::TelemetryV2(telemetry);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| {
                    c.input_allowed() && target_client_id.is_none_or(|id| id == c.client_id)
                })
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Sends a validated Aether v2 remote input mode acknowledgement (`RemoteInputV2`, tag `29`)
    /// to a specific `FullControl` client (or all `FullControl` clients when `target_client_id`
    /// is `None`).
    pub async fn send_remote_input_v2(
        &self,
        control: AetherRemoteInputControl,
        target_client_id: Option<u64>,
    ) -> Result<usize, TransportError> {
        control.validate()?;
        let msg = ControlMessage::RemoteInputV2(control);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| {
                    c.input_allowed() && target_client_id.is_none_or(|id| id == c.client_id)
                })
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Sends a validated Aether v2 KVM multi-monitor topology/edge message (`KvmV2`, tag `30`)
    /// to a specific `FullControl` client (or all `FullControl` clients when `target_client_id` is `None`).
    pub async fn send_kvm_v2(
        &self,
        control: AetherKvmControl,
        target_client_id: Option<u64>,
    ) -> Result<usize, TransportError> {
        control.validate()?;
        let msg = ControlMessage::KvmV2(control);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| {
                    c.input_allowed() && target_client_id.is_none_or(|id| id == c.client_id)
                })
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Sends a validated Aether v2 ReZume continuity handoff (`RezumeV2`, tag `31`) to a specific
    /// `FullControl` client (or all `FullControl` clients when `target_client_id` is `None`).
    pub async fn send_rezume_v2(
        &self,
        handoff: AetherRezumeHandoff,
        target_client_id: Option<u64>,
    ) -> Result<usize, TransportError> {
        handoff.validate()?;
        let msg = ControlMessage::RezumeV2(handoff);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| {
                    c.input_allowed() && target_client_id.is_none_or(|id| id == c.client_id)
                })
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Sends a validated Aether v2 notification bridge action (`NotificationV2`, tag `32`, e.g.
    /// `Dismissed` or `QuickReply` from Windows PC back to Android) to a specific `FullControl`
    /// client (or all `FullControl` clients when `target_client_id` is `None`).
    pub async fn send_notification_v2(
        &self,
        notification: AetherNotificationBridge,
        target_client_id: Option<u64>,
    ) -> Result<usize, TransportError> {
        notification.validate()?;
        let msg = ControlMessage::NotificationV2(notification);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| {
                    c.input_allowed() && target_client_id.is_none_or(|id| id == c.client_id)
                })
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Broadcasts a validated Aether v2 Drop message (`DropV2`, tag `33`) to all connected
    /// `FullControl` clients (`ViewOnly` clients are excluded).
    pub async fn send_drop_v2(&self, message: AetherDropMessage) -> Result<usize, TransportError> {
        self.send_drop_v2_filtered(message, |_| true).await
    }

    /// Sends a validated Aether v2 Drop message (`DropV2`, tag `33`) to a single `FullControl`
    /// client identified by `client_id`.
    pub async fn send_drop_v2_to(
        &self,
        client_id: u64,
        message: AetherDropMessage,
    ) -> Result<usize, TransportError> {
        self.send_drop_v2_filtered(message, |id| id == client_id)
            .await
    }

    /// Broadcasts a validated Aether v2 Drop message (`DropV2`, tag `33`) to all connected
    /// `FullControl` clients except `excluded_client_id` (prevents echo loops on relay).
    pub async fn send_drop_v2_except(
        &self,
        excluded_client_id: u64,
        message: AetherDropMessage,
    ) -> Result<usize, TransportError> {
        self.send_drop_v2_filtered(message, |id| id != excluded_client_id)
            .await
    }

    async fn send_drop_v2_filtered<F>(
        &self,
        message: AetherDropMessage,
        mut include_client: F,
    ) -> Result<usize, TransportError>
    where
        F: FnMut(u64) -> bool,
    {
        message.validate()?;
        let msg = ControlMessage::DropV2(message);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| c.input_allowed() && include_client(c.client_id))
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Broadcasts a validated Aether v2 phone control message (`PhoneControlV2`, tag `34`)
    /// to all connected `FullControl` clients (`ViewOnly` clients are strictly excluded).
    pub async fn send_phone_control_v2(
        &self,
        control: AetherPhoneControl,
    ) -> Result<usize, TransportError> {
        self.send_phone_control_v2_filtered(control, |_| true).await
    }

    /// Sends a validated Aether v2 phone control message (`PhoneControlV2`, tag `34`)
    /// to a single `FullControl` client identified by `client_id`.
    pub async fn send_phone_control_v2_to(
        &self,
        client_id: u64,
        control: AetherPhoneControl,
    ) -> Result<usize, TransportError> {
        self.send_phone_control_v2_filtered(control, |id| id == client_id)
            .await
    }

    async fn send_phone_control_v2_filtered<F>(
        &self,
        control: AetherPhoneControl,
        mut include_client: F,
    ) -> Result<usize, TransportError>
    where
        F: FnMut(u64) -> bool,
    {
        control.validate()?;
        let msg = ControlMessage::PhoneControlV2(control);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| c.input_allowed() && include_client(c.client_id))
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Broadcasts a validated Aether v2 phone data message (`PhoneDataV2`, tag `35`)
    /// to all connected `FullControl` clients (`ViewOnly` clients are strictly excluded).
    pub async fn send_phone_data_v2(&self, data: AetherPhoneData) -> Result<usize, TransportError> {
        self.send_phone_data_v2_filtered(data, |_| true).await
    }

    /// Sends a validated Aether v2 phone data message (`PhoneDataV2`, tag `35`)
    /// to a single `FullControl` client identified by `client_id`.
    pub async fn send_phone_data_v2_to(
        &self,
        client_id: u64,
        data: AetherPhoneData,
    ) -> Result<usize, TransportError> {
        self.send_phone_data_v2_filtered(data, |id| id == client_id)
            .await
    }

    async fn send_phone_data_v2_filtered<F>(
        &self,
        data: AetherPhoneData,
        mut include_client: F,
    ) -> Result<usize, TransportError>
    where
        F: FnMut(u64) -> bool,
    {
        data.validate()?;
        let msg = ControlMessage::PhoneDataV2(data);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| c.input_allowed() && include_client(c.client_id))
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx.try_send(msg.clone()).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Sends or broadcasts a validated Aether Companion v3 packet (`CompanionV3`, tag `37`)
    /// to `FullControl` client(s) (`ViewOnly` clients are strictly excluded), using bounded
    /// `250ms` backpressure so bursts of app icon requests or notifications do not drop silently.
    pub async fn send_companion_v3(
        &self,
        packet: AetherCompanionPacket,
        target_client_id: Option<u64>,
    ) -> Result<usize, TransportError> {
        packet.validate()?;
        let msg = ControlMessage::CompanionV3(packet);
        let txs: Vec<mpsc::Sender<ControlMessage>> = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .filter(|c| {
                    c.input_allowed()
                        && target_client_id.is_none_or(|target_id| c.client_id == target_id)
                })
                .map(|c| c.control_tx.clone())
                .collect()
        };
        let mut sent = 0usize;
        for tx in txs {
            if tx
                .send_timeout(msg.clone(), COMPANION_V3_SEND_BACKPRESSURE_TIMEOUT)
                .await
                .is_ok()
            {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Convenience wrapper targeting a single `FullControl` client by `client_id`.
    pub async fn send_companion_v3_to(
        &self,
        client_id: u64,
        packet: AetherCompanionPacket,
    ) -> Result<usize, TransportError> {
        self.send_companion_v3(packet, Some(client_id)).await
    }

    /// Sends the host's LAN MAC address and optional private/link-local IPv4 (`HostWolInfo`, tag `36`)
    /// to a single authenticated client (`FullControl` or `ViewOnly`) identified by `client_id` so the
    /// peer can persist Wake-on-LAN metadata even when paired over Tailscale, Cloud, or manual IP.
    pub async fn send_host_wol_info_to(
        &self,
        client_id: u64,
        mac_address: String,
        lan_ip: Option<String>,
    ) -> Result<usize, TransportError> {
        if mac_address.trim() != mac_address {
            return Err(ProtocolError::InvalidField("host_wol_info mac_address").into());
        }
        let canonical_mac = crate::wol::normalize_mac_address(&mac_address)
            .ok_or(ProtocolError::InvalidField("host_wol_info mac_address"))?;
        let msg = ControlMessage::HostWolInfo {
            mac_address: canonical_mac,
            lan_ip,
        };
        msg.validate()?;
        let tx = {
            let guard = self.active_clients.read().await;
            guard
                .iter()
                .find(|c| c.client_id == client_id)
                .map(|c| c.control_tx.clone())
        };
        if let Some(tx) = tx {
            if tx.try_send(msg).is_ok() {
                return Ok(1);
            }
        }
        Ok(0)
    }

    /// Returns the smoothed QUIC RTT in milliseconds for `client_id`, if connected.
    pub async fn client_rtt_ms(&self, client_id: u64) -> Option<u16> {
        let guard = self.active_clients.read().await;
        guard
            .iter()
            .find(|c| c.client_id == client_id)
            .map(|c| c.conn.rtt().as_millis().min(u16::MAX as u128) as u16)
    }

    /// Returns `(client_id, client_name, rtt_ms, is_relayed)` for all connected clients directly
    /// from Quinn's zero-overhead smoothed RTT estimator.
    pub async fn client_rtts_snapshot(&self) -> Vec<(u64, String, u16, bool)> {
        let guard = self.active_clients.read().await;
        guard
            .iter()
            .map(|c| {
                let rtt_ms = c.conn.rtt().as_millis().min(u16::MAX as u128) as u16;
                (c.client_id, c.client_name.clone(), rtt_ms, c.is_relayed)
            })
            .collect()
    }

    /// Returns `true` when there is at least one connected client and ALL of them have paused
    /// video streaming (e.g. Touchpad / Media Remote / Gamepad / KVM-only mode).
    pub async fn all_clients_video_paused(&self) -> bool {
        let guard = self.active_clients.read().await;
        !guard.is_empty() && guard.iter().all(|c| c.video_paused.load(Ordering::Acquire))
    }

    pub async fn has_client(&self) -> bool {
        !self.active_clients.read().await.is_empty()
    }

    /// Kicks a specific connected client by `client_id`. Returns `true` if found and kicked.
    pub async fn kick_client(&self, client_id: u64) -> bool {
        self.kick_client_with_reason(client_id, "Espulso dall'host", None)
            .await
    }

    /// Kicks a specific connected client by `client_id` and blocks its IP for `duration`.
    /// Returns `true` if found and kicked.
    pub async fn kick_and_block_client(&self, client_id: u64, duration: Duration) -> bool {
        self.kick_client_with_reason(
            client_id,
            "Espulso temporaneamente dall'host",
            Some(duration),
        )
        .await
    }

    async fn kick_client_with_reason(
        &self,
        client_id: u64,
        reason: &str,
        block_duration: Option<Duration>,
    ) -> bool {
        let clean_reason = sanitize_disconnect_reason(reason);
        let (removed_clients, notify_all_muted, notify_all_video_paused) = {
            let mut guard = self.active_clients.write().await;
            let Some(pos) = guard.iter().position(|c| c.client_id == client_id) else {
                return false;
            };
            let primary = guard.swap_remove(pos);
            let mut taken = vec![primary];

            if let Some(dur) = block_duration {
                if taken[0].is_relayed {
                    // Never ban 127.0.0.1 in `pairing_limiter` and never destroy configured
                    // `relay_bridges`. Block relay accepts via `relay_blocked_until` and
                    // disconnect all currently connected relayed clients.
                    if !dur.is_zero() {
                        let until = relay_block_expiry_secs(dur);
                        self.relay_blocked_until.fetch_max(until, Ordering::AcqRel);
                    }
                    let mut idx = 0;
                    while idx < guard.len() {
                        if guard[idx].is_relayed {
                            taken.push(guard.swap_remove(idx));
                        } else {
                            idx += 1;
                        }
                    }
                } else {
                    let remote_ip = canonical_ip(taken[0].conn.remote_address().ip());
                    if let Ok(mut lim) = self.pairing_limiter.lock() {
                        lim.block_ip_for(remote_ip, dur, Instant::now());
                    }
                }
            }

            let mut removed_any_unmuted = false;
            let mut removed_any_video_active = false;
            for client in &taken {
                if !client.audio_muted.load(Ordering::Acquire) {
                    removed_any_unmuted = true;
                }
                if !client.video_paused.load(Ordering::Acquire) {
                    removed_any_video_active = true;
                }
                if let Ok(mut fec_map) = self.active_clients_fec.lock() {
                    fec_map.remove(&client.client_id);
                }
                if let Ok(mut wan_map) = self.mux_socket.authenticated_wan_ips.lock() {
                    wan_map.remove(&client.client_id);
                }
                if !client.is_relayed {
                    let remote_ip = canonical_ip(client.conn.remote_address().ip());
                    if let Ok(mut punched) = self.mux_socket.punched_wan_peers.lock() {
                        punched.remove(&remote_ip);
                    }
                }
            }

            let all_remaining_muted = removed_any_unmuted
                && !guard.is_empty()
                && guard.iter().all(|c| c.audio_muted.load(Ordering::Acquire));
            let all_remaining_video_paused = removed_any_video_active
                && !guard.is_empty()
                && guard.iter().all(|c| c.video_paused.load(Ordering::Acquire));
            (taken, all_remaining_muted, all_remaining_video_paused)
        };

        let cb = self.security_audit.lock().ok().and_then(|g| g.clone());
        for active in &removed_clients {
            let remote_addr = active.conn.remote_address();
            if let Some(ref cb) = cb {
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
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        let disconnected_count = removed_clients.len();
        for active in removed_clients {
            active.conn.close(0u32.into(), clean_reason.as_bytes());
        }

        let mut shutdown_rx = self.shutdown_tx.subscribe();
        for _ in 0..disconnected_count {
            tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => return true,
                _ = self.event_tx.send(HostEvent::ClientDisconnected {
                    reason: clean_reason.clone(),
                }) => {}
            }
        }
        if notify_all_muted {
            tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => {}
                _ = self.event_tx.send(HostEvent::AudioMuteChanged(true)) => {}
            }
        }
        if notify_all_video_paused {
            tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => {}
                _ = self.event_tx.send(HostEvent::SessionModeChanged { kvm_only: true }) => {}
            }
        }
        true
    }

    /// Immediately disconnects all currently connected remote clients (e.g. from the controlled-PC
    /// floating session badge or Dashboard `Kick` button), sending a clean
    /// `ControlMessage::Disconnect`, closing the QUIC connection(s), and emitting
    /// `HostEvent::ClientDisconnected`. Returns `true` if at least one active client was disconnected.
    pub async fn disconnect_active_client(&self, reason: &str) -> bool {
        self.kick_active_client(reason, None).await
    }

    /// Kicks all active clients and blocks their IPs for `duration`.
    pub async fn kick_and_block_active_client(&self, reason: &str, duration: Duration) -> bool {
        self.kick_active_client(reason, Some(duration)).await
    }

    /// Kicks all currently connected remote clients immediately, optionally applying a temporary
    /// IP reconnect ban (`block_duration`) so unwanted guests cannot reconnect right back.
    /// Always emits `HostEvent::ClientDisconnected` so host capture/resolution/badge clean up
    /// synchronously without missing a disconnect event.
    pub async fn kick_active_client(
        &self,
        reason: &str,
        block_duration: Option<Duration>,
    ) -> bool {
        let clean_reason = sanitize_disconnect_reason(reason);
        let kicked: Vec<ActiveClient> = {
            let mut guard = self.active_clients.write().await;
            if guard.is_empty() {
                return false;
            }
            let taken: Vec<ActiveClient> = guard.drain(..).collect();
            if let Ok(mut fec_map) = self.active_clients_fec.lock() {
                fec_map.clear();
            }
            if let Ok(mut wan_map) = self.mux_socket.authenticated_wan_ips.lock() {
                wan_map.clear();
            }
            for client in &taken {
                if client.is_relayed {
                    if let Some(dur) = block_duration {
                        if !dur.is_zero() {
                            let until = relay_block_expiry_secs(dur);
                            self.relay_blocked_until.fetch_max(until, Ordering::AcqRel);
                        }
                    }
                } else {
                    let remote_ip = canonical_ip(client.conn.remote_address().ip());
                    if let Ok(mut punched) = self.mux_socket.punched_wan_peers.lock() {
                        punched.remove(&remote_ip);
                    }
                    if let Some(dur) = block_duration {
                        if let Ok(mut lim) = self.pairing_limiter.lock() {
                            lim.block_ip_for(remote_ip, dur, Instant::now());
                        }
                    }
                }
            }
            taken
        };

        let cb = self.security_audit.lock().ok().and_then(|g| g.clone());
        for active in &kicked {
            let remote_addr = active.conn.remote_address();
            if let Some(ref cb) = cb {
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
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        for active in kicked {
            active.conn.close(0u32.into(), clean_reason.as_bytes());
        }
        // Emit `HostEvent::ClientDisconnected` directly since we atomically cleared `active_clients`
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
        self.disable_udp_relay();
        self.endpoint.close(0u32.into(), b"host shutdown");
        if let Ok(mut guard) = self.active_clients.try_write() {
            for active in guard.drain(..) {
                active.conn.close(0u32.into(), b"host shutdown");
            }
        } else {
            let active_clients = Arc::clone(&self.active_clients);
            self.runtime_handle.spawn(async move {
                let mut guard = active_clients.write().await;
                for active in guard.drain(..) {
                    active.conn.close(0u32.into(), b"host shutdown");
                }
            });
        }
    }

    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        self.disable_udp_relay();
        {
            let mut guard = self.active_clients.write().await;
            for active in guard.drain(..) {
                active.conn.close(0u32.into(), b"host shutdown");
            }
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

    if req.is_relayed && current_unix_secs() < shared.relay_blocked_until.load(Ordering::Acquire) {
        emit_security_audit(
            &shared,
            SecurityAuditKind::FriendRequest,
            remote_addr,
            req.from_name.clone(),
            "rate_limit",
            format!("from={} blocked: relay temporarily blocked", req.from_tag),
        );
        let resp = make_reject("Relay temporaneamente bloccato dall'host".to_owned());
        return write_friend_request_response_and_close(
            &conn,
            &mut ctrl_send,
            &resp,
            3,
            b"relay temporarily blocked",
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
    is_from_relay_bridge: bool,
) -> Result<(), TransportError> {
    let hello_result = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let conn = connecting
            .await
            .map_err(|e| TransportError::Connection(e.to_string()))?;
        let remote_addr = conn.remote_address();
        let is_relayed = is_from_relay_bridge
            || shared
                .relay_bridge_addrs
                .lock()
                .ok()
                .is_some_and(|g| g.contains(&remote_addr));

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

        let first_bytes =
            read_framed_with_limit(&mut ctrl_recv, MAX_PREAUTH_CONTROL_MESSAGE_BYTES).await?;
        let first_msg: ControlMessage =
            decode_message_with_limit(&first_bytes, MAX_PREAUTH_CONTROL_MESSAGE_BYTES)?;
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
                        is_relayed,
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
                    is_relayed,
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

    if peer_info.is_relayed
        && current_unix_secs() < shared.relay_blocked_until.load(Ordering::Acquire)
    {
        let reason_msg = "Relay temporaneamente bloccato dall'host";
        emit_security_audit(
            &shared,
            SecurityAuditKind::RateLimited,
            peer_info.remote_addr,
            peer_info.client_name.clone(),
            "relay_handshake",
            reason_msg,
        );
        let reject = encode_message(&ControlMessage::Disconnect {
            reason: reason_msg.to_owned(),
        })?;
        let _ = write_framed(&mut ctrl_send, &reject).await;
        let _ = ctrl_send.finish();
        tokio::time::sleep(Duration::from_millis(60)).await;
        conn.close(3u32.into(), b"relay temporarily blocked");
        return Err(TransportError::PairingRejected);
    }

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
    let is_from_relay_bridge = peer_info.is_relayed;
    let mut input_allowed = true;
    if shared.host_cfg.require_pairing_code {

        // SECURITY: Persistent personal access keys are NEVER accepted from public WAN IPs
        // OR via an untrusted E2E UDP relay bridge (even though the local bridge connects over loopback).
        let from_trusted_network =
            !is_from_relay_bridge && is_trusted_local_or_tailscale_ip(remote_ip);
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
                    is_relayed: is_from_relay_bridge,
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

    // Enforce multi-client capacity (when max_clients > 1, reject excess clients cleanly before Welcome).
    let max_cap = shared
        .max_clients
        .load(Ordering::Acquire)
        .clamp(1, MAX_SUPPORTED_CLIENTS);
    let existing_clients_count = shared.active_clients.read().await.len();
    if max_cap > 1 && existing_clients_count >= max_cap {
        let reason = format!("Host client limit reached (max {max_cap})");
        let reject = encode_message(&ControlMessage::Disconnect {
            reason: reason.clone(),
        })?;
        let _ = write_framed(&mut ctrl_send, &reject).await;
        let _ = ctrl_send.finish();
        tokio::time::sleep(Duration::from_millis(40)).await;
        conn.close(5u32.into(), reason.as_bytes());
        return Err(TransportError::Handshake(reason));
    }

    let live_codec = CodecId::try_from(shared.live_video_codec.load(Ordering::Acquire))
        .ok()
        .filter(|c| c.is_video());
    let selected_codec = if shared.host_cfg.host_platform == PlatformKind::Android {
        // Android MediaProjection phone host encodes H.264 only; advertise the real codec in Welcome.
        shared.host_cfg.default_codec
    } else if max_cap > 1 && existing_clients_count > 0 && live_codec.is_some() {
        // Multi-client shared stream: advertise the live encoder's actual active codec.
        live_codec.unwrap_or(CodecId::H264)
    } else {
        let av1_ok = shared.host_av1_encode_supported.load(Ordering::Acquire);
        let hevc_ok = shared.host_hevc_encode_supported.load(Ordering::Acquire);
        let requested = match peer_info.preferred_codec {
            CodecId::H264 | CodecId::Hevc | CodecId::Av1 => peer_info.preferred_codec,
            CodecId::Opus => shared.host_cfg.default_codec,
        };
        match requested {
            CodecId::Av1 => {
                if av1_ok {
                    CodecId::Av1
                } else if hevc_ok {
                    CodecId::Hevc
                } else {
                    CodecId::H264
                }
            }
            CodecId::Hevc => {
                if hevc_ok {
                    CodecId::Hevc
                } else {
                    CodecId::H264
                }
            }
            CodecId::H264 | CodecId::Opus => CodecId::H264,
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

    // Register client in the multi-client registry with isolated per-client video writer & channels.
    let client_id = shared.next_client_id.fetch_add(1, Ordering::Relaxed);
    let access_level = if input_allowed {
        AccessLevel::FullControl
    } else {
        AccessLevel::ViewOnly
    };
    let (host_ctrl_tx, mut host_ctrl_rx) = mpsc::channel::<ControlMessage>(64);
    let (clip_tx, mut clip_rx) = mpsc::channel::<ClipboardPayload>(32);
    let (video_tx, mut video_rx) = mpsc::channel::<OutboundClientVideoFrame>(PER_CLIENT_VIDEO_QUEUE_CAP);
    let client_audio_muted = Arc::new(AtomicBool::new(false));
    let client_video_paused = Arc::new(AtomicBool::new(false));
    let client_supports_fec = Arc::new(AtomicBool::new(false));
    let client_has_active_gop = Arc::new(AtomicBool::new(false));
    let client_last_stream_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let client_video_drops = Arc::new(AtomicU32::new(0));
    let (prev_all_muted, prev_all_video_paused) = {
        let mut guard = shared.active_clients.write().await;
        let was_all_muted = !guard.is_empty()
            && guard.iter().all(|c| c.audio_muted.load(Ordering::Acquire));
        let was_all_video_paused = !guard.is_empty()
            && guard.iter().all(|c| c.video_paused.load(Ordering::Acquire));
        let current_cap = shared
            .max_clients
            .load(Ordering::Acquire)
            .clamp(1, MAX_SUPPORTED_CLIENTS);
        if current_cap == 1 {
            // Single-client replacement mode: displace prior client without spurious disconnect.
            let displaced: Vec<ActiveClient> = guard.drain(..).collect();
            if let Ok(mut fec_map) = shared.active_clients_fec.lock() {
                fec_map.clear();
            }
            if let Ok(mut wan_map) = shared.authenticated_wan_ips.lock() {
                wan_map.clear();
            }
            for prev in displaced {
                prev.conn.close(0u32.into(), b"replaced by new session");
            }
        } else if guard.len() >= current_cap {
            let reason = format!("Host client limit reached (max {current_cap})");
            conn.close(5u32.into(), reason.as_bytes());
            return Err(TransportError::Handshake(reason));
        }

        if let Ok(mut fec_map) = shared.active_clients_fec.lock() {
            fec_map.insert(client_id, Arc::clone(&client_supports_fec));
        }
        let canon_ip = canonical_ip(peer_info.remote_addr.ip());
        if !is_trusted_local_or_tailscale_ip(canon_ip) {
            if let Ok(mut wan_map) = shared.authenticated_wan_ips.lock() {
                wan_map.insert(client_id, canon_ip);
            }
        }
        guard.push(ActiveClient {
            client_id,
            conn: conn.clone(),
            peer_addr: peer_info.remote_addr,
            platform: peer_info.client_platform,
            client_name: peer_info.client_name.clone(),
            access_level,
            is_relayed: peer_info.is_relayed,
            audio_muted: Arc::clone(&client_audio_muted),
            video_paused: Arc::clone(&client_video_paused),
            control_tx: host_ctrl_tx.clone(),
            clipboard_tx: clip_tx,
            video_tx,
            has_active_gop: Arc::clone(&client_has_active_gop),
            last_stream_frame_at: Arc::clone(&client_last_stream_at),
            supports_fec: Arc::clone(&client_supports_fec),
            consecutive_video_drops: client_video_drops,
        });
        (was_all_muted, was_all_video_paused)
    };
    let client_name_ctrl = peer_info.client_name.clone();
    if let Some(cached_shape) = shared
        .last_cursor_shape
        .lock()
        .ok()
        .and_then(|g| g.clone())
    {
        let _ = host_ctrl_tx.try_send(ControlMessage::CursorShape(cached_shape));
    }
    let _ = shared
        .event_tx
        .send(HostEvent::ClientConnected(peer_info))
        .await;
    if prev_all_muted {
        let _ = shared.event_tx.try_send(HostEvent::AudioMuteChanged(false));
    }
    if prev_all_video_paused {
        let _ = shared
            .event_tx
            .try_send(HostEvent::SessionModeChanged { kvm_only: false });
    }

    // Isolated per-client MoQ Per-GOP Uni-Stream video writer task (zero inter-client HoL).
    let conn_video_out = conn.clone();
    let has_gop_writer = Arc::clone(&client_has_active_gop);
    let last_stream_writer = Arc::clone(&client_last_stream_at);
    let mut sd_video_out = shutdown_rx.clone();
    let video_out_task = tokio::spawn(async move {
        let next_gop_id = AtomicU32::new(1);
        let mut active_stream: Option<ActiveVideoStream> = None;
        let mut combined_hdr = [0u8; VIDEO_STREAM_HEADER_LEN + VIDEO_FRAME_RECORD_HEADER_LEN];
        let mut consecutive_timeouts = 0u32;

        loop {
            let frame = tokio::select! {
                _ = wait_for_shutdown(&mut sd_video_out) => break,
                maybe = video_rx.recv() => {
                    let Some(frame) = maybe else { break; };
                    frame
                }
            };

            let Ok(payload_len) = u32::try_from(frame.payload.len()) else {
                continue;
            };
            let hdr_len: usize;
            if frame.is_keyframe {
                if let Some(mut old) = active_stream.take() {
                    let _ = old.send.finish();
                }
                let gop_id = next_non_zero_gop_id(&next_gop_id);
                let open_res = tokio::select! {
                    _ = wait_for_shutdown(&mut sd_video_out) => break,
                    res = tokio::time::timeout(VIDEO_STREAM_OPEN_TIMEOUT, conn_video_out.open_uni()) => res,
                };
                let send = match open_res {
                    Ok(Ok(s)) => s,
                    Ok(Err(_)) => {
                        has_gop_writer.store(false, Ordering::Release);
                        break;
                    }
                    Err(_) => {
                        has_gop_writer.store(false, Ordering::Release);
                        consecutive_timeouts = consecutive_timeouts.saturating_add(1);
                        if consecutive_timeouts >= SLOW_CLIENT_EVICT_WRITE_TIMEOUTS {
                            tracing::warn!(
                                client_id,
                                consecutive_timeouts,
                                "evicting stalled client after repeated GOP open timeouts"
                            );
                            conn_video_out.close(6u32.into(), b"client video stream stalled");
                            break;
                        }
                        continue;
                    }
                };
                let _ = send.set_priority(gop_id.min(i32::MAX as u32) as i32);

                combined_hdr[0] = STREAM_TAG_VIDEO;
                combined_hdr[1..5].copy_from_slice(&gop_id.to_be_bytes());
                let f = VIDEO_STREAM_HEADER_LEN;
                combined_hdr[f..f + 4].copy_from_slice(&payload_len.to_be_bytes());
                combined_hdr[f + 4..f + 8].copy_from_slice(&frame.frame_id.to_be_bytes());
                combined_hdr[f + 8..f + 12].copy_from_slice(&frame.timestamp_us.to_be_bytes());
                combined_hdr[f + 12] = frame.codec as u8;
                combined_hdr[f + 13] = VIDEO_FRAME_FLAG_KEYFRAME;
                hdr_len = VIDEO_STREAM_HEADER_LEN + VIDEO_FRAME_RECORD_HEADER_LEN;
                active_stream = Some(ActiveVideoStream { gop_id, send });
            } else {
                if active_stream.is_none() {
                    continue;
                }
                combined_hdr[0..4].copy_from_slice(&payload_len.to_be_bytes());
                combined_hdr[4..8].copy_from_slice(&frame.frame_id.to_be_bytes());
                combined_hdr[8..12].copy_from_slice(&frame.timestamp_us.to_be_bytes());
                combined_hdr[12] = frame.codec as u8;
                combined_hdr[13] = 0;
                hdr_len = VIDEO_FRAME_RECORD_HEADER_LEN;
            }

            let write_res = {
                let Some(stream) = active_stream.as_mut() else {
                    continue;
                };
                tokio::select! {
                    _ = wait_for_shutdown(&mut sd_video_out) => break,
                    res = tokio::time::timeout(VIDEO_FRAME_WRITE_TIMEOUT, async {
                        stream.send.write_all(&combined_hdr[..hdr_len]).await?;
                        stream.send.write_all(&frame.payload).await
                    }) => res,
                }
            };

            match write_res {
                Ok(Ok(())) => {
                    consecutive_timeouts = 0;
                    if frame.is_keyframe
                        || frame.payload.len()
                            > FEC_HYBRID_MAX_FRAME_BYTES.min(FEC_MAX_FRAME_BYTES)
                    {
                        if let Ok(mut last_ts) = last_stream_writer.lock() {
                            *last_ts = Some(Instant::now());
                        }
                    }
                    if frame.is_keyframe {
                        has_gop_writer.store(true, Ordering::Release);
                    }
                }
                Ok(Err(_)) => {
                    has_gop_writer.store(false, Ordering::Release);
                    if let Some(mut stale) = active_stream.take() {
                        let _ = stale.send.reset(0u32.into());
                    }
                }
                Err(_) => {
                    has_gop_writer.store(false, Ordering::Release);
                    if let Some(mut stale) = active_stream.take() {
                        tracing::warn!(
                            client_id,
                            gop_id = stale.gop_id,
                            frame_id = frame.frame_id,
                            is_keyframe = frame.is_keyframe,
                            bytes = frame.payload.len(),
                            "per-client video frame send timed out; resetting GOP stream"
                        );
                        let _ = stale.send.reset(0u32.into());
                    }
                    consecutive_timeouts = consecutive_timeouts.saturating_add(1);
                    if consecutive_timeouts >= SLOW_CLIENT_EVICT_WRITE_TIMEOUTS {
                        tracing::warn!(
                            client_id,
                            consecutive_timeouts,
                            "evicting stalled client after repeated video write timeouts"
                        );
                        conn_video_out.close(6u32.into(), b"client video stream stalled");
                        break;
                    }
                }
            }
        }
    });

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
    let audio_muted_ctrl = Arc::clone(&client_audio_muted);
    let video_paused_ctrl = Arc::clone(&client_video_paused);
    let has_gop_ctrl = Arc::clone(&client_has_active_gop);
    let active_clients_ctrl = Arc::clone(&shared.active_clients);
    let allow_host_control = input_allowed;
    let mut sd_ctrl = shutdown_rx.clone();
    let ctrl_task = tokio::spawn(async move {
        let now_init = Instant::now();
        let mut last_laser_ping_at: Option<Instant> = None;
        let mut last_telemetry_v2_at: Option<Instant> = None;
        let mut last_rezume_v2_at: Option<Instant> = None;
        let mut notification_v2_limiter = NanoTokenBucket::new(
            NOTIFICATION_V2_RPC_BURST,
            NOTIFICATION_V2_RPC_COST_NS,
            now_init,
        );
        let mut last_drop_v2_at: Option<Instant> = None;
        let mut last_phone_control_v2_at: Option<Instant> = None;
        let mut phone_data_limiter = PhoneDataRateLimiter::new(now_init);
        let mut companion_v3_limiter = CompanionV3RateLimiter::new(now_init);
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
                    let allow_bitrate_hint = if allow_host_control {
                        true
                    } else {
                        let guard = active_clients_ctrl.read().await;
                        !guard
                            .iter()
                            .any(|c| c.access_level == AccessLevel::FullControl)
                    };
                    if allow_bitrate_hint {
                        let _ = evt_ctrl.try_send(HostEvent::BitrateHint { target_kbps });
                    }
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
                    audio_muted_ctrl.store(muted, Ordering::Release);
                    let all_muted = {
                        let guard = active_clients_ctrl.read().await;
                        !guard.is_empty()
                            && guard
                                .iter()
                                .all(|c| c.audio_muted.load(Ordering::Acquire))
                    };
                    let _ = evt_ctrl.try_send(HostEvent::AudioMuteChanged(all_muted));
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
                        video_paused_ctrl.store(kvm_only, Ordering::Release);
                        if kvm_only {
                            has_gop_ctrl.store(false, Ordering::Release);
                        }
                        let all_paused = {
                            let guard = active_clients_ctrl.read().await;
                            !guard.is_empty()
                                && guard
                                    .iter()
                                    .all(|c| c.video_paused.load(Ordering::Acquire))
                        };
                        let _ = evt_ctrl.try_send(HostEvent::SessionModeChanged {
                            kvm_only: all_paused,
                        });
                        if !kvm_only {
                            let _ = evt_ctrl.try_send(HostEvent::KeyframeRequested);
                        }
                    }
                }
                ControlMessage::SetPrivacyMode { enabled } => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::PrivacyModeChanged { enabled });
                    }
                }
                ControlMessage::SetChromaMode(mode) => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::ChromaModeChanged { mode });
                    }
                }
                ControlMessage::LaserPing {
                    x_norm,
                    y_norm,
                    color_idx,
                } => {
                    let now = Instant::now();
                    let allowed = last_laser_ping_at.is_none_or(|prev| {
                        now.saturating_duration_since(prev) >= LASER_PING_MIN_INTERVAL
                    });
                    if allowed {
                        last_laser_ping_at = Some(now);
                        let _ = evt_ctrl.try_send(HostEvent::LaserPing {
                            client_name: client_name_ctrl.clone(),
                            x_norm,
                            y_norm,
                            color_idx,
                        });
                        let other_txs: Vec<mpsc::Sender<ControlMessage>> = {
                            let guard = active_clients_ctrl.read().await;
                            guard
                                .iter()
                                .filter(|c| c.client_id != client_id)
                                .map(|c| c.control_tx.clone())
                                .collect()
                        };
                        let fwd = ControlMessage::LaserPing {
                            x_norm,
                            y_norm,
                            color_idx,
                        };
                        for tx in other_txs {
                            let _ = tx.try_send(fwd.clone());
                        }
                    }
                }
                ControlMessage::ClipboardV2(payload) => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::ClipboardV2 { client_id, payload });
                    }
                }
                ControlMessage::FileTransferV2(control) => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::FileTransferV2 { client_id, control });
                    }
                }
                ControlMessage::MediaControlV2(control) => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::MediaControlV2 { client_id, control });
                    }
                }
                ControlMessage::TelemetryV2(telemetry) => {
                    let now = Instant::now();
                    let allowed = last_telemetry_v2_at.is_none_or(|prev| {
                        now.saturating_duration_since(prev) >= Duration::from_secs(1)
                    });
                    if allowed {
                        last_telemetry_v2_at = Some(now);
                        let _ = evt_ctrl.try_send(HostEvent::TelemetryV2 {
                            client_id,
                            client_name: client_name_ctrl.clone(),
                            telemetry,
                        });
                    }
                }
                ControlMessage::RemoteInputV2(control) => {
                    if allow_host_control {
                        let paused = !control.video_enabled;
                        video_paused_ctrl.store(paused, Ordering::Release);
                        if paused {
                            has_gop_ctrl.store(false, Ordering::Release);
                        }
                        let all_video_paused = {
                            let guard = active_clients_ctrl.read().await;
                            !guard.is_empty()
                                && guard
                                    .iter()
                                    .all(|c| c.video_paused.load(Ordering::Acquire))
                        };
                        let _ = evt_ctrl.try_send(HostEvent::RemoteInputV2 {
                            client_id,
                            control,
                            all_video_paused,
                        });
                        if !paused {
                            let _ = evt_ctrl.try_send(HostEvent::KeyframeRequested);
                        }
                    }
                }
                ControlMessage::KvmV2(control) => {
                    if allow_host_control {
                        let _ = evt_ctrl.try_send(HostEvent::KvmV2 { client_id, control });
                    }
                }
                ControlMessage::RezumeV2(handoff) => {
                    if allow_host_control {
                        let now = Instant::now();
                        let allowed = last_rezume_v2_at.is_none_or(|prev| {
                            now.saturating_duration_since(prev) >= Duration::from_millis(300)
                        });
                        if allowed {
                            last_rezume_v2_at = Some(now);
                            let _ = evt_ctrl.try_send(HostEvent::RezumeV2 {
                                client_id,
                                client_name: client_name_ctrl.clone(),
                                handoff,
                            });
                        }
                    }
                }
                ControlMessage::NotificationV2(notification) => {
                    if allow_host_control && notification_v2_limiter.allow(Instant::now()) {
                        let _ = evt_ctrl.try_send(HostEvent::NotificationV2 {
                            client_id,
                            client_name: client_name_ctrl.clone(),
                            notification,
                        });
                    }
                }
                ControlMessage::DropV2(message) => {
                    if allow_host_control {
                        let now = Instant::now();
                        let allowed = last_drop_v2_at.is_none_or(|prev| {
                            now.saturating_duration_since(prev) >= Duration::from_millis(200)
                        });
                        if allowed {
                            last_drop_v2_at = Some(now);
                            let _ = evt_ctrl.try_send(HostEvent::DropV2 {
                                client_id,
                                device_name: client_name_ctrl.clone(),
                                message,
                            });
                        }
                    }
                }
                ControlMessage::PhoneControlV2(control) => {
                    if allow_host_control {
                        let now = Instant::now();
                        let allowed = last_phone_control_v2_at.is_none_or(|prev| {
                            now.saturating_duration_since(prev) >= Duration::from_millis(150)
                        });
                        if allowed {
                            last_phone_control_v2_at = Some(now);
                            let _ = evt_ctrl.try_send(HostEvent::PhoneControlV2 {
                                client_id,
                                device_name: client_name_ctrl.clone(),
                                control,
                            });
                        }
                    }
                }
                ControlMessage::PhoneDataV2(data) => {
                    if allow_host_control && phone_data_limiter.allow(&data.payload, Instant::now())
                    {
                        tokio::select! {
                            biased;
                            _ = wait_for_shutdown(&mut sd_ctrl) => break,
                            res = tokio::time::timeout(
                                Duration::from_millis(250),
                                evt_ctrl.send(HostEvent::PhoneDataV2 {
                                    client_id,
                                    device_name: client_name_ctrl.clone(),
                                    data,
                                }),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
                        }
                    }
                }
                ControlMessage::HostWolInfo { .. } => {
                    // Host-to-client only: ignore any unsolicited client->host HostWolInfo cleanly.
                }
                ControlMessage::CompanionV3(packet) => {
                    if allow_host_control
                        && companion_v3_limiter.allow(&packet.payload, Instant::now())
                    {
                        tokio::select! {
                            biased;
                            _ = wait_for_shutdown(&mut sd_ctrl) => break,
                            res = tokio::time::timeout(
                                COMPANION_V3_SEND_BACKPRESSURE_TIMEOUT,
                                evt_ctrl.send(HostEvent::CompanionV3 {
                                    client_id,
                                    device_name: client_name_ctrl.clone(),
                                    packet,
                                }),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
                        }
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

    // Inbound QUIC datagram reader for zero-HoL mouse (`0x49`), gamepad (`0x47`), and mic (`0x4D`).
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
            match bytes.first().copied() {
                Some(INPUT_DATAGRAM_MAGIC) => {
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
                Some(GAMEPAD_DATAGRAM_MAGIC) => {
                    if let Some(state) = decode_gamepad_datagram(&bytes) {
                        let _ = evt_dgram.try_send(HostEvent::GamepadState(state));
                    }
                }
                Some(MIC_DATAGRAM_MAGIC) => {
                    if let Some((seq, opus)) = decode_mic_datagram(&bytes) {
                        let _ = evt_dgram.try_send(HostEvent::MicAudioPacket {
                            seq,
                            opus_data: opus.to_vec(),
                        });
                    }
                }
                _ => {}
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

    video_out_task.abort();
    ctrl_task.abort();
    ctrl_out_task.abort();
    clip_out_task.abort();
    dgram_in_task.abort();

    let (was_active, notify_all_muted, notify_all_video_paused) = {
        let mut guard = shared.active_clients.write().await;
        if let Some(pos) = guard.iter().position(|c| c.client_id == client_id) {
            let removed = guard.swap_remove(pos);
            let was_unmuted = !removed.audio_muted.load(Ordering::Acquire);
            let was_video_active = !removed.video_paused.load(Ordering::Acquire);
            if let Ok(mut fec_map) = shared.active_clients_fec.lock() {
                fec_map.remove(&client_id);
            }
            if let Ok(mut wan_map) = shared.authenticated_wan_ips.lock() {
                wan_map.remove(&client_id);
            }
            let all_remaining_muted = was_unmuted
                && !guard.is_empty()
                && guard.iter().all(|c| c.audio_muted.load(Ordering::Acquire));
            let all_remaining_video_paused = was_video_active
                && !guard.is_empty()
                && guard.iter().all(|c| c.video_paused.load(Ordering::Acquire));
            (true, all_remaining_muted, all_remaining_video_paused)
        } else {
            (false, false, false)
        }
    };
    if was_active {
        tokio::select! {
            _ = wait_for_shutdown(&mut shutdown_rx) => {}
            _ = shared.event_tx.send(HostEvent::ClientDisconnected {
                reason: "connection closed".to_owned(),
            }) => {}
        }
        if notify_all_muted {
            tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => {}
                _ = shared.event_tx.send(HostEvent::AudioMuteChanged(true)) => {}
            }
        }
        if notify_all_video_paused {
            tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => {}
                _ = shared.event_tx.send(HostEvent::SessionModeChanged { kvm_only: true }) => {}
            }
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
    GamepadRumble {
        controller_idx: u8,
        large_motor: u8,
        small_motor: u8,
    },
    CursorShape(CursorShapeData),
    LaserPing {
        x_norm: u16,
        y_norm: u16,
        color_idx: u8,
    },
    ClipboardV2(AetherClipboardPayload),
    FileTransferV2(AetherFileTransferControl),
    MediaControlV2(AetherMediaControl),
    TelemetryV2(AetherDeviceTelemetry),
    RemoteInputV2(AetherRemoteInputControl),
    KvmV2(AetherKvmControl),
    RezumeV2(AetherRezumeHandoff),
    NotificationV2(AetherNotificationBridge),
    DropV2(AetherDropMessage),
    PhoneControlV2(AetherPhoneControl),
    PhoneDataV2(AetherPhoneData),
    HostWolInfo {
        mac_address: String,
        lan_ip: Option<String>,
    },
    CompanionV3(AetherCompanionPacket),
}

/// Alias for [`QuicClientSession`] supporting callers referring to `QuicClientHandle`.
pub type QuicClientHandle = QuicClientSession;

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
    relay_bridge: Mutex<Option<RelayUdpBridge>>,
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

    /// Connects a QUIC client session through a zero-knowledge `RLY1` UDP relay server
    /// (`relay_addr` + 16-byte `token`). TLS 1.3 remains 100% end-to-end encrypted between
    /// client and host; the relay sees only opaque QUIC ciphertext.
    pub async fn connect_via_udp_relay(
        relay_addr: SocketAddr,
        token: [u8; RELAY_TOKEN_LEN],
        expected_cert_sha256: Option<&str>,
        hello: ControlMessage,
        profile: QualityProfile,
    ) -> Result<(Self, mpsc::Receiver<ClientEvent>), TransportError> {
        let bridge = RelayUdpBridge::start_for_client(relay_addr, token).await?;
        let local_target = bridge.local_addr();
        match Self::connect(local_target, expected_cert_sha256, hello, profile).await {
            Ok((session, events)) => {
                if let Ok(mut guard) = session.relay_bridge.lock() {
                    *guard = Some(bridge);
                }
                Ok((session, events))
            }
            Err(err) => {
                bridge.stop();
                Err(err)
            }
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
                    ControlMessage::GamepadRumble {
                        controller_idx,
                        large_motor,
                        small_motor,
                    } => {
                        let _ = evt_ctrl.try_send(ClientEvent::GamepadRumble {
                            controller_idx,
                            large_motor,
                            small_motor,
                        });
                    }
                    ControlMessage::CursorShape(shape) => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                            res = tokio::time::timeout(
                                Duration::from_millis(50),
                                evt_ctrl.send(ClientEvent::CursorShape(shape)),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
                        }
                    }
                    ControlMessage::LaserPing {
                        x_norm,
                        y_norm,
                        color_idx,
                    } => {
                        let _ = evt_ctrl.try_send(ClientEvent::LaserPing {
                            x_norm,
                            y_norm,
                            color_idx,
                        });
                    }
                    ControlMessage::ClipboardV2(payload) => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                            res = tokio::time::timeout(
                                Duration::from_millis(50),
                                evt_ctrl.send(ClientEvent::ClipboardV2(payload)),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
                        }
                    }
                    ControlMessage::FileTransferV2(control) => {
                        let important = !matches!(control.action, AetherFileTransferAction::Progress);
                        if important {
                            tokio::select! {
                                _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                                res = tokio::time::timeout(
                                    Duration::from_millis(50),
                                    evt_ctrl.send(ClientEvent::FileTransferV2(control)),
                                ) => {
                                    if matches!(res, Ok(Err(_))) {
                                        break;
                                    }
                                }
                            }
                        } else {
                            let _ = evt_ctrl.try_send(ClientEvent::FileTransferV2(control));
                        }
                    }
                    ControlMessage::MediaControlV2(control) => {
                        let _ = evt_ctrl.try_send(ClientEvent::MediaControlV2(control));
                    }
                    ControlMessage::TelemetryV2(telemetry) => {
                        let _ = evt_ctrl.try_send(ClientEvent::TelemetryV2(telemetry));
                    }
                    ControlMessage::RemoteInputV2(control) => {
                        let _ = evt_ctrl.try_send(ClientEvent::RemoteInputV2(control));
                    }
                    ControlMessage::KvmV2(control) => {
                        let _ = evt_ctrl.try_send(ClientEvent::KvmV2(control));
                    }
                    ControlMessage::RezumeV2(handoff) => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                            res = tokio::time::timeout(
                                Duration::from_millis(50),
                                evt_ctrl.send(ClientEvent::RezumeV2(handoff)),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
                        }
                    }
                    ControlMessage::NotificationV2(notification) => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                            res = tokio::time::timeout(
                                Duration::from_millis(50),
                                evt_ctrl.send(ClientEvent::NotificationV2(notification)),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
                        }
                    }
                    ControlMessage::DropV2(message) => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                            res = tokio::time::timeout(
                                Duration::from_millis(50),
                                evt_ctrl.send(ClientEvent::DropV2(message)),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
                        }
                    }
                    ControlMessage::PhoneControlV2(control) => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                            res = tokio::time::timeout(
                                Duration::from_millis(50),
                                evt_ctrl.send(ClientEvent::PhoneControlV2(control)),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
                        }
                    }
                    ControlMessage::PhoneDataV2(data) => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                            res = tokio::time::timeout(
                                Duration::from_millis(50),
                                evt_ctrl.send(ClientEvent::PhoneDataV2(data)),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
                        }
                    }
                    ControlMessage::HostWolInfo {
                        mac_address,
                        lan_ip,
                    } => {
                        if let Some(canonical_mac) = crate::wol::normalize_mac_address(&mac_address)
                        {
                            tokio::select! {
                                _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                                res = tokio::time::timeout(
                                    Duration::from_millis(50),
                                    evt_ctrl.send(ClientEvent::HostWolInfo {
                                        mac_address: canonical_mac,
                                        lan_ip,
                                    }),
                                ) => {
                                    if matches!(res, Ok(Err(_))) {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    ControlMessage::CompanionV3(packet) => {
                        tokio::select! {
                            _ = wait_for_shutdown(&mut sd_ctrl_in) => break,
                            res = tokio::time::timeout(
                                COMPANION_V3_SEND_BACKPRESSURE_TIMEOUT,
                                evt_ctrl.send(ClientEvent::CompanionV3(packet)),
                            ) => {
                                if matches!(res, Ok(Err(_))) {
                                    break;
                                }
                            }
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
                        if !codec.is_video() {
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
                relay_bridge: Mutex::new(None),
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

    pub async fn set_privacy_mode(&self, enabled: bool) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::SetPrivacyMode { enabled };
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    pub async fn set_chroma_mode(&self, mode: ChromaMode) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::SetChromaMode(mode);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a co-op screen pointer pulse (`ControlMessage::LaserPing`) to the host, which
    /// emits `HostEvent::LaserPing` and fans it out to all other connected peers (rate-limited).
    pub async fn send_laser_ping(
        &self,
        x_norm: u16,
        y_norm: u16,
        color_idx: u8,
    ) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::LaserPing {
            x_norm,
            y_norm,
            color_idx,
        };
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 clipboard sync payload (`ClipboardV2`, tag `25`) to the host.
    pub async fn send_clipboard_v2(
        &self,
        payload: AetherClipboardPayload,
    ) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::ClipboardV2(payload);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 file transfer control message (`FileTransferV2`, tag `26`).
    pub async fn send_file_transfer_v2(
        &self,
        control: AetherFileTransferControl,
    ) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::FileTransferV2(control);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 media/volume command (`MediaControlV2`, tag `27`) to the host.
    pub async fn send_media_control_v2(
        &self,
        control: AetherMediaControl,
    ) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::MediaControlV2(control);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 device telemetry snapshot (`TelemetryV2`, tag `28`) to the host.
    pub async fn send_telemetry_v2(
        &self,
        telemetry: AetherDeviceTelemetry,
    ) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::TelemetryV2(telemetry);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 remote input mode command (`RemoteInputV2`, tag `29`) to the host
    /// (e.g. toggling Touchpad / Media Remote / Virtual Gamepad video-less mode).
    pub async fn send_remote_input_v2(
        &self,
        control: AetherRemoteInputControl,
    ) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::RemoteInputV2(control);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 KVM multi-monitor control message (`KvmV2`, tag `30`).
    pub async fn send_kvm_v2(&self, control: AetherKvmControl) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::KvmV2(control);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 ReZume continuity handoff (`RezumeV2`, tag `31`).
    pub async fn send_rezume_v2(&self, handoff: AetherRezumeHandoff) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::RezumeV2(handoff);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 notification bridge event (`NotificationV2`, tag `32`).
    pub async fn send_notification_v2(
        &self,
        notification: AetherNotificationBridge,
    ) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::NotificationV2(notification);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 Drop message (`DropV2`, tag `33`).
    pub async fn send_drop_v2(&self, message: AetherDropMessage) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::DropV2(message);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 phone control message (`PhoneControlV2`, tag `34`).
    pub async fn send_phone_control_v2(
        &self,
        control: AetherPhoneControl,
    ) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::PhoneControlV2(control);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether v2 phone data message (`PhoneDataV2`, tag `35`).
    pub async fn send_phone_data_v2(&self, data: AetherPhoneData) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::PhoneDataV2(data);
        msg.validate()?;
        self.control_tx
            .send(msg)
            .await
            .map_err(|_| TransportError::ChannelClosed)
    }

    /// Sends a validated Aether Companion v3 packet (`CompanionV3`, tag `37`) with bounded
    /// `250ms` backpressure so bursts of app icons or webcam JPEG frames do not drop silently.
    pub async fn send_companion_v3(
        &self,
        packet: AetherCompanionPacket,
    ) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let msg = ControlMessage::CompanionV3(packet);
        msg.validate()?;
        self.control_tx
            .send_timeout(msg, COMPANION_V3_SEND_BACKPRESSURE_TIMEOUT)
            .await
            .map_err(|err| match err {
                mpsc::error::SendTimeoutError::Closed(_) => TransportError::ChannelClosed,
                mpsc::error::SendTimeoutError::Timeout(_) => TransportError::Stream(
                    "companion_v3 control queue backpressure timeout".to_owned(),
                ),
            })
    }

    /// Returns Quinn's current smoothed QUIC RTT in milliseconds (zero-overhead).
    pub fn current_rtt_ms(&self) -> u16 {
        self.conn.rtt().as_millis().min(u16::MAX as u128) as u16
    }

    /// Sends a 14-byte ultra-low-latency gamepad state datagram (`0x47`) directly via QUIC datagrams (zero-HoL).
    pub fn send_gamepad_state(&self, state: GamepadState) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let pkt = encode_gamepad_datagram(state)?;
        if !self
            .conn
            .max_datagram_size()
            .is_some_and(|max| max >= GAMEPAD_DATAGRAM_LEN)
        {
            return Err(TransportError::Stream(
                "peer does not support QUIC datagrams for gamepad input".to_owned(),
            ));
        }
        self.conn
            .send_datagram(Bytes::copy_from_slice(&pkt))
            .map_err(|e| TransportError::Stream(e.to_string()))
    }

    /// Sends a 48 kHz mono Opus microphone datagram (`0x4D`) directly via QUIC datagrams (zero-HoL).
    pub fn send_mic_audio(&self, seq: u16, opus_data: &[u8]) -> Result<(), TransportError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(TransportError::ChannelClosed);
        }
        let pkt = encode_mic_datagram(seq, opus_data)?;
        if !self
            .conn
            .max_datagram_size()
            .is_some_and(|max| max >= pkt.len())
        {
            return Err(TransportError::Stream(
                "mic Opus datagram exceeds peer max datagram size".to_owned(),
            ));
        }
        self.conn
            .send_datagram(Bytes::from(pkt))
            .map_err(|e| TransportError::Stream(e.to_string()))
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
        if let Ok(mut guard) = self.relay_bridge.lock() {
            if let Some(bridge) = guard.take() {
                bridge.stop();
            }
        }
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
        server.set_max_clients(1);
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
            is_dual_stack: false,
            signaling_peer: Arc::new(Mutex::new(None)),
            allow_public_wan: Arc::new(AtomicBool::new(false)),
            punched_wan_peers: Arc::new(Mutex::new(HashMap::new())),
            stun_servers: Arc::new(Mutex::new(HashMap::new())),
            authenticated_wan_ips: Arc::new(Mutex::new(HashMap::new())),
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

    #[tokio::test]
    async fn multi_client_fanout_cap_enforcement_and_individual_kick() {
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
                default_codec: CodecId::Av1,
                width: 2560,
                height: 1440,
                fps: 120,
                require_pairing_code: false,
            },
        )
        .expect("bind host");
        assert_eq!(server.max_clients(), DEFAULT_MAX_CLIENTS);
        server.set_max_clients(2);
        assert_eq!(server.max_clients(), 2);
        server.set_host_av1_encode_supported(true);

        let addr = server.local_addr();
        let make_hello = |name: &str| ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: name.to_owned(),
            preferred_codec: CodecId::Av1,
            max_width: 2560,
            max_height: 1440,
            max_fps: 120,
            pairing_code: None,
        };

        let (c1, mut ev1) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("Player-1"),
            QualityProfile::Ultra120,
        )
        .await
        .expect("client 1 connects");
        assert_eq!(c1.welcome().selected_codec, CodecId::Av1);

        let (c2, mut ev2) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("Player-2"),
            QualityProfile::Ultra120,
        )
        .await
        .expect("client 2 connects");

        // 3rd client exceeds max_clients=2 and MUST be rejected cleanly without displacing c1/c2!
        let c3_res = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("Player-3"),
            QualityProfile::Balanced,
        )
        .await;
        assert!(c3_res.is_err(), "3rd client must be rejected at max_clients=2");

        let info = server.connected_clients_info().await;
        assert_eq!(info.len(), 2);
        let p1_id = info
            .iter()
            .find(|c| c.client_name == "Player-1")
            .expect("Player-1 in registry")
            .client_id;
        let p2_id = info
            .iter()
            .find(|c| c.client_name == "Player-2")
            .expect("Player-2 in registry")
            .client_id;
        assert_ne!(p1_id, p2_id);

        // Fan-out AV1 video keyframe + Opus audio packet to BOTH clients simultaneously!
        let av1_idr: Vec<u8> = (0..8192usize).map(|i| ((i * 7 + 3) % 251) as u8).collect();
        server
            .broadcast_video_frame(1, 8_333, CodecId::Av1, true, &av1_idr)
            .await
            .expect("broadcast AV1 IDR");
        let opus_audio = vec![0xAAu8; 48];
        server
            .send_audio_packet(1, 20_000, &opus_audio)
            .await
            .expect("broadcast audio");

        for ev_rx in [&mut ev1, &mut ev2] {
            let mut got_video = false;
            let mut got_audio = false;
            tokio::time::timeout(Duration::from_secs(3), async {
                while !(got_video && got_audio) {
                    match ev_rx.recv().await {
                        Some(ClientEvent::VideoFrame(f))
                            if f.codec == CodecId::Av1 && f.payload == av1_idr =>
                        {
                            got_video = true;
                        }
                        Some(ClientEvent::AudioFrame(a)) if a.payload == opus_audio => {
                            got_audio = true;
                        }
                        Some(_) => {}
                        None => break,
                    }
                }
            })
            .await
            .expect("both clients must receive fanned-out video & audio");
            assert!(got_video && got_audio);
        }

        // Kick Player-1 only; Player-2 MUST remain connected!
        assert!(server.kick_client(p1_id).await);
        let remaining = server.connected_clients_info().await;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].client_id, p2_id);
        assert!(server.has_client().await);

        // Drain host_events so channel stays clean.
        while host_events.try_recv().is_ok() {}

        drop(c1);
        drop(c2);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn gamepad_mic_privacy_chroma_rumble_and_view_only_enforcement() {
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

        // Auth hook: "FULL-CODE" -> FullControl, "VIEW-CODE" -> ViewOnly.
        server.set_auth_hook(Some(Arc::new(|req| match req.provided_code.as_str() {
            "FULL-CODE" => HostAuthDecision::AllowFullControl,
            "VIEW-CODE" => HostAuthDecision::AllowViewOnly,
            _ => HostAuthDecision::Deny("invalid pairing code".to_owned()),
        })));

        let addr = server.local_addr();
        let make_hello = |name: &str, code: &str| ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: name.to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some(code.to_owned()),
        };

        // 1. Connect ViewOnly client: privacy, chroma, gamepad, mic MUST all be blocked!
        let (viewer, _viewer_events) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("Spectator", "VIEW-CODE"),
            QualityProfile::Balanced,
        )
        .await
        .expect("viewer connects");

        let _ = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("viewer connected");

        viewer.set_privacy_mode(true).await.expect("send privacy");
        viewer
            .set_chroma_mode(ChromaMode::Sharp444)
            .await
            .expect("send chroma");
        viewer
            .send_gamepad_state(GamepadState {
                controller_idx: 0,
                buttons: 0x1000,
                left_trigger: 200,
                right_trigger: 100,
                thumb_lx: 12_345,
                thumb_ly: -12_345,
                thumb_rx: 500,
                thumb_ry: -500,
            })
            .expect("send gamepad");
        viewer
            .send_mic_audio(7, &[1, 2, 3, 4])
            .expect("send mic");

        let deadline = tokio::time::Instant::now() + Duration::from_millis(180);
        while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, host_events.recv()).await {
            assert!(
                !matches!(
                    ev,
                    HostEvent::PrivacyModeChanged { .. }
                        | HostEvent::ChromaModeChanged { .. }
                        | HostEvent::GamepadState(_)
                        | HostEvent::MicAudioPacket { .. }
                ),
                "ViewOnly client must NEVER trigger privileged events: got {ev:?}"
            );
        }

        // 2. Connect FullControl client alongside ViewOnly client: all 4 events + Rumble work!
        let (controller, mut ctrl_events) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("Gamer", "FULL-CODE"),
            QualityProfile::Ultra120,
        )
        .await
        .expect("full control connects");

        let gp = GamepadState {
            controller_idx: 1,
            buttons: 0xF00D,
            left_trigger: 255,
            right_trigger: 64,
            thumb_lx: -30_000,
            thumb_ly: 30_000,
            thumb_rx: 4_096,
            thumb_ry: -4_096,
        };
        let mic_payload = vec![0x55, 0x66, 0x77, 0x88, 0x99];

        controller
            .set_privacy_mode(true)
            .await
            .expect("set privacy");
        controller
            .set_chroma_mode(ChromaMode::Sharp444)
            .await
            .expect("set chroma");
        controller
            .send_gamepad_state(gp)
            .expect("send gamepad state");
        controller
            .send_mic_audio(42, &mic_payload)
            .expect("send mic audio");

        let mut got_privacy = false;
        let mut got_chroma = false;
        let mut got_gp = false;
        let mut got_mic = false;
        tokio::time::timeout(Duration::from_secs(3), async {
            while !(got_privacy && got_chroma && got_gp && got_mic) {
                match host_events.recv().await {
                    Some(HostEvent::PrivacyModeChanged { enabled: true }) => got_privacy = true,
                    Some(HostEvent::ChromaModeChanged {
                        mode: ChromaMode::Sharp444,
                    }) => got_chroma = true,
                    Some(HostEvent::GamepadState(received)) if received == gp => got_gp = true,
                    Some(HostEvent::MicAudioPacket { seq: 42, opus_data })
                        if opus_data == mic_payload =>
                    {
                        got_mic = true;
                    }
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("full control events received");
        assert!(got_privacy && got_chroma && got_gp && got_mic);

        // Host -> Client GamepadRumble feedback.
        let sent_rumble = server
            .send_gamepad_rumble(1, 220, 90)
            .await
            .expect("send rumble");
        assert_eq!(sent_rumble, 1);

        let got_rumble = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = ctrl_events.recv().await {
                if matches!(
                    ev,
                    ClientEvent::GamepadRumble {
                        controller_idx: 1,
                        large_motor: 220,
                        small_motor: 90,
                    }
                ) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("rumble timeout");
        assert!(got_rumble);

        drop(viewer);
        drop(controller);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn relay_rly1_framing_and_quic_e2e_bridge_respects_system_loopback_isolation() {
        let token_personal = generate_relay_session_token().expect("relay token 1");
        let token_pin = generate_relay_session_token().expect("relay token 2");
        let encoded = encode_relay_packet(&token_pin, b"opaque-quic").expect("encode");
        assert_eq!(&encoded[..4], RELAY_MAGIC);
        assert_eq!(
            decode_relay_packet(&encoded),
            Some((token_pin, b"opaque-quic".as_slice()))
        );
        assert!(encode_relay_packet(&[0u8; RELAY_TOKEN_LEN], b"x").is_err());
        assert!(encode_relay_packet(&token_pin, &[]).is_err());
        assert!(encode_relay_packet(&token_pin, &vec![0u8; RELAY_MAX_PAYLOAD_BYTES + 1]).is_err());

        // Minimal loopback RLY1 pair-forwarder simulating the untrusted relay server.
        let relay_sock = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind relay");
        let relay_addr = relay_sock.local_addr().expect("relay addr");
        let (relay_sd_tx, mut relay_sd_rx) = watch::channel(false);
        let relay_task = tokio::spawn(async move {
            let mut peers: HashMap<[u8; RELAY_TOKEN_LEN], (SocketAddr, Option<SocketAddr>)> =
                HashMap::new();
            let mut buf = [0u8; RELAY_MAX_PACKET_BYTES + 1];
            loop {
                tokio::select! {
                    _ = wait_for_shutdown(&mut relay_sd_rx) => break,
                    res = relay_sock.recv_from(&mut buf) => {
                        let Ok((len, src)) = res else { continue; };
                        if !(RELAY_HEADER_LEN..=RELAY_MAX_PACKET_BYTES).contains(&len)
                            || &buf[..4] != RELAY_MAGIC
                        {
                            continue;
                        }
                        let mut tok = [0u8; RELAY_TOKEN_LEN];
                        tok.copy_from_slice(&buf[4..RELAY_HEADER_LEN]);
                        let target = match peers.get_mut(&tok) {
                            Some((a, b)) => {
                                if src == *a {
                                    *b
                                } else if *b == Some(src) {
                                    Some(*a)
                                } else if b.is_none() {
                                    *b = Some(src);
                                    Some(*a)
                                } else {
                                    None
                                }
                            }
                            None => {
                                peers.insert(tok, (src, None));
                                None
                            }
                        };
                        if len > RELAY_HEADER_LEN {
                            if let Some(dst) = target {
                                let _ = relay_sock.send_to(&buf[..len], dst).await;
                            }
                        }
                    }
                }
            }
        });

        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();
        let (server, mut host_events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("bind host"),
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
        .expect("host bind");
        // Verify relay bridge works even with `reject_loopback_clients = true` (SYSTEM service),
        // while refusing personal_key over the relay (treated as untrusted WAN)!
        server.set_reject_loopback_clients(true);
        assert!(server.set_persistent_access_key(Some("PersonalKey-1234")));
        server
            .enable_udp_relay(relay_addr, token_personal)
            .await
            .expect("enable host udp relay 1");
        server
            .enable_udp_relay(relay_addr, token_pin)
            .await
            .expect("enable host udp relay 2");
        let valid_pin = server.pairing_code().to_owned();

        // Personal key MUST fail through the relay (treated as untrusted WAN).
        let hello_personal = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "RelayPersonal".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some("PersonalKey-1234".to_owned()),
        };
        assert!(QuicClientSession::connect_via_udp_relay(
            relay_addr,
            token_personal,
            Some(&valid_fp),
            hello_personal,
            QualityProfile::Balanced,
        )
        .await
        .is_err());

        // Session PIN + pinned TLS 1.3 cert succeeds E2E through the relay!
        let hello_pin = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Android,
            client_name: "RelayClient".to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some(valid_pin),
        };
        let (client, _client_events) = QuicClientSession::connect_via_udp_relay(
            relay_addr,
            token_pin,
            Some(&valid_fp),
            hello_pin,
            QualityProfile::Balanced,
        )
        .await
        .expect("QUIC handshake via RLY1 UDP relay succeeds");
        assert_eq!(client.welcome().host_platform, PlatformKind::Windows);

        let connected = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("host connected event")
            .expect("some");
        assert!(matches!(
            connected,
            HostEvent::ClientConnected(ref p) if p.client_name == "RelayClient"
        ));

        client.disconnect("done");
        server.shutdown().await;
        let _ = relay_sd_tx.send(true);
        let _ = relay_task.await;
    }

    #[test]
    fn resolve_canonical_relay_token_handles_hex_passphrase_cert_and_fallback() {
        // 1a. Explicit 32-char hex (lowercase & uppercase with surrounding whitespace).
        let hex_lower = "  0123456789abcdef0011223344556677  ";
        let hex_upper = "0123456789ABCDEF0011223344556677";
        let expected_bytes: [u8; RELAY_TOKEN_LEN] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55,
            0x66, 0x77,
        ];
        assert_eq!(
            resolve_canonical_relay_token(Some(hex_lower), Some("ignored-cert"), Some("ignored")),
            Some(expected_bytes)
        );
        assert_eq!(
            resolve_canonical_relay_token(Some(hex_upper), None, None),
            Some(expected_bytes)
        );

        // 1b. All-zero 32-char hex must still produce a valid non-zero token.
        let zero_hex = "00000000000000000000000000000000";
        let zero_tok = resolve_canonical_relay_token(Some(zero_hex), None, None)
            .expect("zero hex resolves to non-zero derived token");
        assert!(zero_tok.iter().any(|&b| b != 0));
        assert!(encode_relay_keepalive(&zero_tok).is_ok());

        // 1c. Explicit passphrase (non-32-hex) uses derive_relay_session_token(trimmed).
        assert_eq!(
            resolve_canonical_relay_token(Some("  my-relay-pass  "), Some("cert"), Some("fb")),
            Some(derive_relay_session_token("my-relay-pass"))
        );

        // 2. Cert SHA-256 fallback normalizes ASCII case so upper & lower match identically.
        let cert_upper = "  AABBCCDDEEFF00112233445566778899AABBCCDDEEFF00112233445566778899 ";
        let cert_lower = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
        let from_upper = resolve_canonical_relay_token(Some("   "), Some(cert_upper), Some("fb"));
        let from_lower = resolve_canonical_relay_token(None, Some(cert_lower), Some("fb"));
        assert_eq!(from_upper, from_lower);
        assert_eq!(from_lower, Some(derive_relay_session_token(cert_lower)));

        // 3. Fallback secret used when explicit & cert are absent/blank.
        assert_eq!(
            resolve_canonical_relay_token(Some(""), Some("  "), Some("  host-pin-fallback  ")),
            Some(derive_relay_session_token("host-pin-fallback"))
        );

        // 4. All absent/blank -> None.
        assert_eq!(resolve_canonical_relay_token(None, None, None), None);
        assert_eq!(
            resolve_canonical_relay_token(Some("  "), Some(""), Some("\t")),
            None
        );
    }

    #[tokio::test]
    async fn is_relayed_trust_boundary_and_relay_kick_block_never_bans_loopback() {
        // Minimal loopback RLY1 pair-forwarder supporting reconnects on new ports.
        let relay_sock = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind relay");
        let relay_addr = relay_sock.local_addr().expect("relay addr");
        let (relay_sd_tx, mut relay_sd_rx) = watch::channel(false);
        let relay_task = tokio::spawn(async move {
            let mut peers: HashMap<[u8; RELAY_TOKEN_LEN], (SocketAddr, Option<SocketAddr>)> =
                HashMap::new();
            let mut buf = [0u8; RELAY_MAX_PACKET_BYTES + 1];
            loop {
                tokio::select! {
                    _ = wait_for_shutdown(&mut relay_sd_rx) => break,
                    res = relay_sock.recv_from(&mut buf) => {
                        let Ok((len, src)) = res else { continue; };
                        if !(RELAY_HEADER_LEN..=RELAY_MAX_PACKET_BYTES).contains(&len)
                            || &buf[..4] != RELAY_MAGIC
                        {
                            continue;
                        }
                        let mut tok = [0u8; RELAY_TOKEN_LEN];
                        tok.copy_from_slice(&buf[4..RELAY_HEADER_LEN]);
                        let target = match peers.get_mut(&tok) {
                            Some((a, b)) => {
                                if src == *a {
                                    *b
                                } else {
                                    // Always allow a fresh client port to replace peer_b in this harness.
                                    *b = Some(src);
                                    Some(*a)
                                }
                            }
                            None => {
                                peers.insert(tok, (src, None));
                                None
                            }
                        };
                        if len > RELAY_HEADER_LEN {
                            if let Some(dst) = target {
                                let _ = relay_sock.send_to(&buf[..len], dst).await;
                            }
                        }
                    }
                }
            }
        });

        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();
        let (server, mut host_events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("bind host"),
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
        let host_addr = server.local_addr();

        let observed_auth: Arc<Mutex<Vec<(String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let observed_auth_hook = Arc::clone(&observed_auth);
        server.set_auth_hook(Some(Arc::new(move |req: IncomingAuthRequest| {
            if let Ok(mut list) = observed_auth_hook.lock() {
                list.push((req.client_name.clone(), req.is_relayed));
            }
            if req.provided_code == "FRIEND-SECRET" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("invalid pairing code".to_owned())
            }
        })));

        let relay_token = generate_relay_session_token().expect("relay token");
        server
            .enable_udp_relay(relay_addr, relay_token)
            .await
            .expect("enable udp relay");

        let make_hello = |name: &str| ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: name.to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some("FRIEND-SECRET".to_owned()),
        };

        // 1. Direct connection -> is_relayed == false everywhere.
        let (direct_c, _direct_ev) = QuicClientSession::connect(
            host_addr,
            Some(&valid_fp),
            make_hello("DirectPeer"),
            QualityProfile::Balanced,
        )
        .await
        .expect("direct connects");
        let direct_connected = tokio::time::timeout(Duration::from_secs(2), host_events.recv())
            .await
            .expect("direct event")
            .expect("some");
        assert!(matches!(
            direct_connected,
            HostEvent::ClientConnected(ref p) if p.client_name == "DirectPeer" && !p.is_relayed
        ));

        // 2. Relayed connection -> is_relayed == true everywhere.
        let (relayed_c1, _rel_ev1) = QuicClientSession::connect_via_udp_relay(
            relay_addr,
            relay_token,
            Some(&valid_fp),
            make_hello("RelayedPeer1"),
            QualityProfile::Balanced,
        )
        .await
        .expect("relayed 1 connects");
        let relayed_connected = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match host_events.recv().await {
                    Some(HostEvent::ClientConnected(p)) if p.client_name == "RelayedPeer1" => {
                        return p;
                    }
                    Some(_) => {}
                    None => panic!("host events closed"),
                }
            }
        })
        .await
        .expect("relayed connected event");
        assert!(relayed_connected.is_relayed);

        let clients_snapshot = server.connected_clients_info().await;
        let direct_info = clients_snapshot
            .iter()
            .find(|c| c.client_name == "DirectPeer")
            .expect("direct info");
        let relayed_info = clients_snapshot
            .iter()
            .find(|c| c.client_name == "RelayedPeer1")
            .expect("relayed info");
        assert!(!direct_info.is_relayed);
        assert!(relayed_info.is_relayed);

        {
            let recorded = observed_auth.lock().expect("lock");
            assert!(recorded.contains(&("DirectPeer".to_owned(), false)));
            assert!(recorded.contains(&("RelayedPeer1".to_owned(), true)));
        }

        // 3. Simple kick on relayed client MUST NOT destroy relay_bridges nor block relay!
        assert!(server.kick_client(relayed_info.client_id).await);
        assert!(!server.is_relay_blocked());
        assert!(!server.is_ip_locked_out(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert_eq!(server.relay_bridges.lock().expect("bridges").len(), 1);
        drop(relayed_c1);

        // Relayed client reconnects over the surviving relay bridge.
        let (relayed_c2, _rel_ev2) = QuicClientSession::connect_via_udp_relay(
            relay_addr,
            relay_token,
            Some(&valid_fp),
            make_hello("RelayedPeer2"),
            QualityProfile::Balanced,
        )
        .await
        .expect("relayed 2 reconnects after simple kick because bridge was preserved");
        let relayed2_id = server
            .connected_clients_info()
            .await
            .into_iter()
            .find(|c| c.client_name == "RelayedPeer2")
            .expect("relayed 2 info")
            .client_id;

        // 4. Kick & Block on relayed client MUST NOT ban 127.0.0.1 and MUST NOT destroy relay_bridges,
        //    yet MUST set relay_blocked_until and reject relayed reconnects!
        assert!(
            server
                .kick_and_block_client(relayed2_id, Duration::from_secs(300))
                .await
        );
        assert!(server.is_relay_blocked());
        assert!(
            !server.is_ip_locked_out(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            "kick_and_block on relayed client must NEVER ban 127.0.0.1 in pairing_limiter"
        );
        assert_eq!(
            server.relay_bridges.lock().expect("bridges").len(),
            1,
            "configured relay_bridges must remain intact across kick_and_block"
        );
        drop(relayed_c2);

        // Direct loopback client STILL connects cleanly while relay is blocked!
        let (direct_c2, _direct_ev2) = QuicClientSession::connect(
            host_addr,
            Some(&valid_fp),
            make_hello("DirectPeer2"),
            QualityProfile::Balanced,
        )
        .await
        .expect("direct 127.0.0.1 client must still connect after relayed kick_and_block");

        // Relayed reconnect MUST be rejected while relay_blocked_until is active!
        let blocked_relayed = tokio::time::timeout(
            Duration::from_secs(2),
            QuicClientSession::connect_via_udp_relay(
                relay_addr,
                relay_token,
                Some(&valid_fp),
                make_hello("RelayedAttacker"),
                QualityProfile::Balanced,
            ),
        )
        .await;
        assert!(
            !matches!(blocked_relayed, Ok(Ok(_))),
            "relayed reconnect must be rejected while relay_blocked_until is active"
        );

        drop(direct_c);
        drop(direct_c2);
        server.shutdown().await;
        let _ = relay_sd_tx.send(true);
        let _ = relay_task.await;
    }

    #[tokio::test]
    async fn per_client_audio_mute_and_view_only_bitrate_hint_isolation() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();
        let (server, mut host_events) = QuicHostServer::bind(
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
        .expect("bind");
        let addr = server.local_addr();

        server.set_auth_hook(Some(Arc::new(|req: IncomingAuthRequest| {
            match req.provided_code.as_str() {
                "FULL" => HostAuthDecision::AllowFullControl,
                "VIEW" => HostAuthDecision::AllowViewOnly,
                _ => HostAuthDecision::Deny("invalid pairing code".to_owned()),
            }
        })));

        let make_hello = |name: &str, code: &str| ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: name.to_owned(),
            preferred_codec: CodecId::H264,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: Some(code.to_owned()),
        };

        let (full_c, mut full_ev) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("FullUser", "FULL"),
            QualityProfile::Ultra120,
        )
        .await
        .expect("full connects");
        let (view_c, mut view_ev) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("ViewGuest", "VIEW"),
            QualityProfile::Balanced,
        )
        .await
        .expect("view connects");

        // Drain initial ClientConnected + initial BitrateHint events.
        tokio::time::sleep(Duration::from_millis(80)).await;
        while host_events.try_recv().is_ok() {}

        // 1. ViewOnly mutes audio -> AudioMuteChanged(false) because FullControl is unmuted;
        //    audio packets are skipped ONLY for ViewOnly and still delivered to FullControl!
        view_c.set_audio_mute(true).expect("view mute");
        let saw_all_muted_false = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = host_events.recv().await {
                if matches!(ev, HostEvent::AudioMuteChanged(false)) {
                    return true;
                }
                if matches!(ev, HostEvent::AudioMuteChanged(true)) {
                    panic!("ViewOnly mute must NOT set host all_muted=true while FullControl is unmuted");
                }
            }
            false
        })
        .await
        .expect("mute event");
        assert!(saw_all_muted_false);

        let opus1 = vec![0xABu8; 40];
        server
            .send_audio_packet(1, 20_000, &opus1)
            .await
            .expect("send audio 1");
        let full_got_audio = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = full_ev.recv().await {
                if matches!(ev, ClientEvent::AudioFrame(ref a) if a.payload == opus1) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("full audio");
        assert!(full_got_audio, "unmuted FullControl client must receive audio");
        let view_got_audio = tokio::time::timeout(Duration::from_millis(100), async {
            while let Some(ev) = view_ev.recv().await {
                if matches!(ev, ClientEvent::AudioFrame(_)) {
                    return true;
                }
            }
            false
        })
        .await;
        assert!(
            !matches!(view_got_audio, Ok(true)),
            "muted ViewOnly client must NOT receive audio packets"
        );

        // 2. ViewOnly BitrateHint is IGNORED while FullControl is active!
        while host_events.try_recv().is_ok() {}
        let mobile_kbps = view_c
            .set_quality_profile(QualityProfile::CellularLow)
            .expect("view bitrate hint");
        let deadline = tokio::time::Instant::now() + Duration::from_millis(140);
        while let Ok(Some(ev)) = tokio::time::timeout_at(deadline, host_events.recv()).await {
            if matches!(ev, HostEvent::BitrateHint { target_kbps } if target_kbps == mobile_kbps) {
                panic!("ViewOnly BitrateHint must be ignored while FullControl client is active");
            }
        }

        // FullControl BitrateHint STILL works!
        let balanced_kbps = full_c
            .set_quality_profile(QualityProfile::Balanced)
            .expect("full bitrate hint");
        let got_full_hint = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = host_events.recv().await {
                if matches!(ev, HostEvent::BitrateHint { target_kbps } if target_kbps == balanced_kbps)
                {
                    return true;
                }
            }
            false
        })
        .await
        .expect("full bitrate hint");
        assert!(got_full_hint);

        // 3. When FullControl also mutes -> AudioMuteChanged(true) and send_audio_packet returns Ok(0).
        full_c.set_audio_mute(true).expect("full mute");
        let saw_all_muted_true = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = host_events.recv().await {
                if matches!(ev, HostEvent::AudioMuteChanged(true)) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("all muted true");
        assert!(saw_all_muted_true);
        assert_eq!(
            server
                .send_audio_packet(2, 40_000, &[0xCDu8; 32])
                .await
                .expect("all muted send returns Ok(0)"),
            0
        );

        // 4. FullControl unmutes, then disconnects -> only muted ViewOnly remains ->
        //    host gets AudioMuteChanged(true) AND ViewOnly BitrateHint is now honored!
        full_c.set_audio_mute(false).expect("full unmute");
        tokio::time::sleep(Duration::from_millis(60)).await;
        while host_events.try_recv().is_ok() {}
        full_c.disconnect("bye");
        drop(full_c);

        let mut saw_disc = false;
        let mut saw_recalc_mute = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !(saw_disc && saw_recalc_mute) {
                match host_events.recv().await {
                    Some(HostEvent::ClientDisconnected { .. }) => saw_disc = true,
                    Some(HostEvent::AudioMuteChanged(true)) => saw_recalc_mute = true,
                    Some(_) => {}
                    None => break,
                }
            }
        })
        .await
        .expect("disconnect mute recalculation");
        assert!(saw_disc && saw_recalc_mute);

        let solo_view_kbps = view_c
            .set_quality_profile(QualityProfile::Ultra120)
            .expect("solo view hint");
        let got_solo_hint = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = host_events.recv().await {
                if matches!(ev, HostEvent::BitrateHint { target_kbps } if target_kbps == solo_view_kbps)
                {
                    return true;
                }
            }
            false
        })
        .await
        .expect("solo view hint");
        assert!(got_solo_hint);

        drop(view_c);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn welcome_selected_codec_negotiation_and_live_shared_codec() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();
        let (server, _host_events) = QuicHostServer::bind(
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
                require_pairing_code: false,
            },
        )
        .expect("bind");
        let addr = server.local_addr();

        let make_hello = |name: &str, preferred_codec: CodecId| ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            client_platform: PlatformKind::Windows,
            client_name: name.to_owned(),
            preferred_codec,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
            pairing_code: None,
        };

        // 1. Defaults: av1=false, hevc=true -> AV1 request downgrades to HEVC.
        let (c1, _) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("C1", CodecId::Av1),
            QualityProfile::Ultra120,
        )
        .await
        .expect("c1 connects");
        assert_eq!(c1.welcome().selected_codec, CodecId::Hevc);
        c1.disconnect("done");
        drop(c1);
        tokio::time::sleep(Duration::from_millis(60)).await;

        // 2. Disable HEVC too -> both AV1 and HEVC downgrade to H.264.
        server.set_host_hevc_encode_supported(false);
        let (c2, _) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("C2", CodecId::Av1),
            QualityProfile::Ultra120,
        )
        .await
        .expect("c2 connects");
        assert_eq!(c2.welcome().selected_codec, CodecId::H264);
        let (c3, _) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("C3", CodecId::Hevc),
            QualityProfile::Balanced,
        )
        .await
        .expect("c3 connects");
        assert_eq!(c3.welcome().selected_codec, CodecId::H264);
        c2.disconnect("done");
        c3.disconnect("done");
        drop(c2);
        drop(c3);
        tokio::time::sleep(Duration::from_millis(60)).await;

        // 3. Enable AV1 + HEVC -> AV1 succeeds, and once a live shared codec is active for an
        //    existing client, joining clients truthfully receive that live codec!
        server.set_host_hevc_encode_supported(true);
        server.set_host_av1_encode_supported(true);
        let (c4, _) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("C4", CodecId::Av1),
            QualityProfile::Ultra120,
        )
        .await
        .expect("c4 connects");
        assert_eq!(c4.welcome().selected_codec, CodecId::Av1);

        server.set_live_video_codec(Some(CodecId::H264));
        let (c5, _) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            make_hello("C5", CodecId::Av1),
            QualityProfile::Ultra120,
        )
        .await
        .expect("c5 connects while c4 is active");
        assert_eq!(
            c5.welcome().selected_codec,
            CodecId::H264,
            "joining multi-client peer must receive active live_video_codec"
        );

        drop(c4);
        drop(c5);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn slow_client_eviction_delivers_client_disconnected_even_when_event_queue_full() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();
        let (server, mut host_events) = QuicHostServer::bind(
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
                require_pairing_code: false,
            },
        )
        .expect("bind");
        let addr = server.local_addr();

        let (client, _client_events) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "SlowPeer".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: None,
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect");

        // Replace the client's video_tx with a closed channel to deterministically trigger
        // the `send_media_frame` eviction branch.
        {
            let mut guard = server.active_clients.write().await;
            assert_eq!(guard.len(), 1);
            let (closed_tx, closed_rx) = mpsc::channel(1);
            drop(closed_rx);
            guard[0].video_tx = closed_tx;
        }

        // Completely saturate `server.event_tx` (cap 512) so `try_send` would have dropped the event!
        let mut filler_count = 0usize;
        while server.event_tx.try_send(HostEvent::KeyframeRequested).is_ok() {
            filler_count += 1;
        }
        assert!(filler_count > 0, "event_tx should have been filled to capacity");

        // Trigger eviction via `send_media_frame`.
        let res = server
            .send_media_frame(1, 16_666, MediaKind::Video, CodecId::H264, true, &[0u8; 64])
            .await;
        assert!(matches!(res, Err(TransportError::ChannelClosed)));
        assert!(!server.has_client().await);

        // Drain the saturated queue: `HostEvent::ClientDisconnected` MUST still arrive!
        let saw_evict_disconnect = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = host_events.recv().await {
                if matches!(
                    ev,
                    HostEvent::ClientDisconnected { ref reason }
                        if reason == "client video queue saturated"
                ) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("reliable eviction ClientDisconnected timeout");
        assert!(saw_evict_disconnect);

        drop(client);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn v022_cursor_shape_cache_and_laser_ping_coop_rate_limit_fanout() {
        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1"]).expect("identity");
        let valid_fp = identity.cert_sha256.clone();
        let (server, mut host_events) = QuicHostServer::bind(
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
        .expect("bind");
        server.set_max_clients(4);
        server.set_auth_hook(Some(Arc::new(|req| {
            if req.provided_code == "VIEW-CODE" {
                HostAuthDecision::AllowViewOnly
            } else if req.provided_code == "FULL-CODE" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("bad".to_owned())
            }
        })));
        let addr = server.local_addr();

        // 1. Cache initial CursorShape BEFORE any client connects; invalid shape MUST fail.
        assert!(server
            .send_cursor_shape(CursorShapeData {
                visible: true,
                width: 65,
                height: 16,
                hotspot_x: 0,
                hotspot_y: 0,
                shape_hash: 1,
                rgba: vec![0u8; 65 * 16 * 4],
            })
            .await
            .is_err());

        let initial_cursor = CursorShapeData {
            visible: true,
            width: 4,
            height: 4,
            hotspot_x: 1,
            hotspot_y: 2,
            shape_hash: 0x1122_3344_5566_7788,
            rgba: vec![0xFF; 4 * 4 * 4],
        };
        assert_eq!(
            server
                .send_cursor_shape(initial_cursor.clone())
                .await
                .expect("cache cursor with 0 clients"),
            0
        );

        // 2. Connect Client 1 (ViewOnly) and Client 2 (FullControl): BOTH immediately receive initial_cursor!
        let (c_view, mut ev_view) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "CoopViewer".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some("VIEW-CODE".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("view-only connects");

        let (c_full, mut ev_full) = QuicClientSession::connect(
            addr,
            Some(&valid_fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "CoopHostGuest".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: Some("FULL-CODE".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("full-control connects");

        async fn wait_cursor(
            rx: &mut mpsc::Receiver<ClientEvent>,
            expected: CursorShapeData,
        ) -> bool {
            tokio::time::timeout(Duration::from_secs(2), async {
                while let Some(ev) = rx.recv().await {
                    if let ClientEvent::CursorShape(s) = ev {
                        if s == expected {
                            return true;
                        }
                    }
                }
                false
            })
            .await
            .expect("cursor receive timeout")
        }

        assert!(wait_cursor(&mut ev_view, initial_cursor.clone()).await);
        assert!(wait_cursor(&mut ev_full, initial_cursor).await);

        // Live cursor update fans out to both connected clients.
        let updated_cursor = CursorShapeData {
            visible: false,
            width: 0,
            height: 0,
            hotspot_x: 0,
            hotspot_y: 0,
            shape_hash: 0,
            rgba: Vec::new(),
        };
        assert_eq!(
            server
                .send_cursor_shape(updated_cursor.clone())
                .await
                .expect("fanout cursor"),
            2
        );
        assert!(wait_cursor(&mut ev_view, updated_cursor.clone()).await);
        assert!(wait_cursor(&mut ev_full, updated_cursor).await);

        // 3. ViewOnly client sends 3 LaserPings back-to-back:
        //    - Ping #1 passes -> Host receives HostEvent::LaserPing + c_full receives ClientEvent::LaserPing
        //    - Ping #2 (immediate, <300ms) is rate-limited!
        //    - Invalid color_idx >= 8 rejected locally.
        assert!(c_view.send_laser_ping(100, 200, 8).await.is_err());
        c_view
            .send_laser_ping(11_111, 22_222, 3)
            .await
            .expect("laser ping 1");
        c_view
            .send_laser_ping(33_333, 44_444, 4)
            .await
            .expect("laser ping 2 (should be rate limited by host)");

        // Verify c_full receives ping #1 and NOT ping #2, and c_view does NOT echo its own ping.
        let got_ping1_peer = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = ev_full.recv().await {
                if matches!(
                    ev,
                    ClientEvent::LaserPing {
                        x_norm: 11_111,
                        y_norm: 22_222,
                        color_idx: 3
                    }
                ) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("peer laser ping 1 timeout");
        assert!(got_ping1_peer);

        // Wait briefly and ensure ping #2 was dropped by rate-limiter and sender got no echo.
        tokio::time::sleep(Duration::from_millis(80)).await;
        while let Ok(ev) = ev_full.try_recv() {
            assert!(
                !matches!(
                    ev,
                    ClientEvent::LaserPing {
                        x_norm: 33_333,
                        ..
                    }
                ),
                "second rapid LaserPing (<300ms) must be rate-limited"
            );
        }
        while let Ok(ev) = ev_view.try_recv() {
            assert!(
                !matches!(ev, ClientEvent::LaserPing { .. }),
                "sender must not receive its own LaserPing echo"
            );
        }

        // Wait >= 320ms so rate limit window expires, then send ping #3 -> MUST succeed!
        tokio::time::sleep(Duration::from_millis(320)).await;
        c_view
            .send_laser_ping(55_555, 60_000, 7)
            .await
            .expect("laser ping 3 after cooldown");

        let got_ping3_peer = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(ev) = ev_full.recv().await {
                if matches!(
                    ev,
                    ClientEvent::LaserPing {
                        x_norm: 55_555,
                        y_norm: 60_000,
                        color_idx: 7
                    }
                ) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("peer laser ping 3 timeout");
        assert!(got_ping3_peer);

        // Verify host saw exactly ping #1 and ping #3 (never ping #2) with ViewOnly client's name.
        let mut host_pings = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while host_pings.len() < 2 && Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(rem, host_events.recv()).await {
                Ok(Some(HostEvent::LaserPing {
                    client_name,
                    x_norm,
                    y_norm,
                    color_idx,
                })) => host_pings.push((client_name, x_norm, y_norm, color_idx)),
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        assert_eq!(
            host_pings,
            vec![
                ("CoopViewer".to_owned(), 11_111, 22_222, 3),
                ("CoopViewer".to_owned(), 55_555, 60_000, 7),
            ]
        );

        drop(c_view);
        drop(c_full);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn v022_dual_stack_udp_serves_ipv4_and_ipv6_clients_and_maps_raw_udp() {
        let ipv6_available = std::net::UdpSocket::bind("[::1]:0").is_ok();
        let sock = bind_dual_stack_udp(0).expect("bind_dual_stack_udp");
        let bound_addr = sock.local_addr().expect("local_addr");
        let port = bound_addr.port();
        assert_ne!(port, 0);
        if ipv6_available {
            assert!(
                bound_addr.is_ipv6(),
                "bind_dual_stack_udp must bind [::]:port when OS supports IPv6, got {bound_addr}"
            );
            assert!(
                is_ipv6_dual_stack_socket(&sock),
                "bind_dual_stack_udp must set IPV6_V6ONLY = 0"
            );
        }

        let identity = HostIdentity::generate(&["velox.local", "127.0.0.1", "::1"]).expect("id");
        let valid_fp = identity.cert_sha256.clone();
        let (server, _host_events) = QuicHostServer::bind_with_socket(
            sock,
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
                require_pairing_code: false,
            },
        )
        .await
        .expect("bind_with_socket dual-stack");
        server.set_max_clients(4);
        if ipv6_available {
            assert!(server.mux_socket.is_dual_stack);
        }

        // 1. Raw UDP send to an IPv4 listener MUST succeed even when server socket is dual-stack IPv6!
        let v4_sink = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind v4 sink");
        v4_sink
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let v4_sink_addr = v4_sink.local_addr().expect("sink addr");
        server
            .send_raw_udp(v4_sink_addr, MUX_PUNCH_MAGIC)
            .expect("send_raw_udp to IPv4 on dual-stack socket");
        let mut rx_buf = [0u8; 64];
        let (n, _from) = v4_sink.recv_from(&mut rx_buf).expect("recv raw udp on v4");
        assert_eq!(&rx_buf[..n], MUX_PUNCH_MAGIC);

        // 2. IPv4 QUIC client connects to 127.0.0.1:<port>.
        let (c_v4, _ev_v4) = QuicClientSession::connect(
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            Some(&valid_fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "IPv4Peer".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1280,
                max_height: 720,
                max_fps: 60,
                pairing_code: None,
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("IPv4 client connects to dual-stack host");

        // 3. When dual-stack IPv6 bound, an IPv6 QUIC client ALSO connects to [::1]:<port> simultaneously!
        if bound_addr.is_ipv6() {
            let (c_v6, _ev_v6) = QuicClientSession::connect(
                SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
                Some(&valid_fp),
                ControlMessage::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    client_platform: PlatformKind::Android,
                    client_name: "IPv6Peer".to_owned(),
                    preferred_codec: CodecId::H264,
                    max_width: 1280,
                    max_height: 720,
                    max_fps: 60,
                    pairing_code: None,
                },
                QualityProfile::Balanced,
            )
            .await
            .expect("IPv6 client connects to dual-stack host");
            assert_eq!(server.connected_client_count().await, 2);
            drop(c_v6);
        }

        drop(c_v4);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn sprint2_aether_v2_clipboard_file_media_roundtrip_and_view_only_gate() {
        use crate::clipboard_history::build_aether_clipboard_payload;
        use crate::protocol::{AetherMediaPlaybackState, AETHER_CONTROL_SCHEMA_VERSION};

        let identity = HostIdentity::generate(&["localhost"]).expect("generate identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_rx) = QuicHostServer::bind(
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
                width: 1280,
                height: 720,
                fps: 60,
                require_pairing_code: true,
            },
        )
        .expect("bind");
        server.set_max_clients(4);
        server.set_auth_hook(Some(Arc::new(|req| {
            if req.provided_code == "VIEW-CODE" {
                HostAuthDecision::AllowViewOnly
            } else if req.provided_code == "FULL-CODE" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("bad".to_owned())
            }
        })));
        let addr = server.local_addr();

        let (full_client, mut full_rx) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "AdminPeer".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1280,
                max_height: 720,
                max_fps: 60,
                pairing_code: Some("FULL-CODE".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect full");

        let (view_client, mut view_rx) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "SpectatorPeer".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1280,
                max_height: 720,
                max_fps: 60,
                pairing_code: Some("VIEW-CODE".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect view-only");

        // Drain two ClientConnected events.
        let mut connected = 0usize;
        while connected < 2 {
            if let HostEvent::ClientConnected(_) =
                tokio::time::timeout(Duration::from_secs(2), host_rx.recv())
                    .await
                    .expect("connected timeout")
                    .expect("host_rx open")
            {
                connected += 1;
            }
        }

        // 1. ViewOnly client tries to send ClipboardV2, FileTransferV2, MediaControlV2 -> MUST be blocked.
        let view_clip =
            build_aether_clipboard_payload("blocked secret", "SpectatorPeer", 1000).expect("clip");
        view_client
            .send_clipboard_v2(view_clip)
            .await
            .expect("send view clip");
        view_client
            .send_file_transfer_v2(AetherFileTransferControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                transfer_id: "tx-blocked".to_owned(),
                action: AetherFileTransferAction::Offer,
                root_name: "evil.txt".to_owned(),
                total_files: 1,
                total_bytes: 12,
                transferred_bytes: 0,
                sha256_hex: None,
            })
            .await
            .expect("send view ft");
        view_client
            .send_media_control_v2(AetherMediaControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                command: Some(RemoteMediaAction::PlayPause),
                volume_percent: Some(0),
                muted: Some(true),
                playback_state: None,
            })
            .await
            .expect("send view media");

        // 2. FullControl client sends all 3 -> Host MUST receive ONLY FullControl messages!
        let full_clip =
            build_aether_clipboard_payload("hello from android", "AdminPeer", 2000).expect("clip");
        full_client
            .send_clipboard_v2(full_clip.clone())
            .await
            .expect("send full clip");
        let full_ft = AetherFileTransferControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            transfer_id: "tx-ok-1".to_owned(),
            action: AetherFileTransferAction::Offer,
            root_name: "report.pdf".to_owned(),
            total_files: 1,
            total_bytes: 4096,
            transferred_bytes: 1024,
            sha256_hex: None,
        };
        full_client
            .send_file_transfer_v2(full_ft.clone())
            .await
            .expect("send full ft");
        let full_media = AetherMediaControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            command: Some(RemoteMediaAction::NextTrack),
            volume_percent: Some(65),
            muted: Some(false),
            playback_state: None,
        };
        full_client
            .send_media_control_v2(full_media.clone())
            .await
            .expect("send full media");

        let (mut got_clip, mut got_ft, mut got_media) = (false, false, false);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !(got_clip && got_ft && got_media) && Instant::now() < deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(500), host_rx.recv()).await
            {
                match ev {
                    HostEvent::ClipboardV2 { payload, .. } => {
                        assert_eq!(payload, full_clip, "ViewOnly clipboard must never pass");
                        got_clip = true;
                    }
                    HostEvent::FileTransferV2 { control, .. } => {
                        assert_eq!(control, full_ft, "ViewOnly file transfer must never pass");
                        got_ft = true;
                    }
                    HostEvent::MediaControlV2 { control, .. } => {
                        assert_eq!(control, full_media, "ViewOnly media control must never pass");
                        got_media = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(got_clip && got_ft && got_media, "all 3 FullControl Aether v2 events received");

        // 3. Host broadcasts ClipboardV2, FileTransferV2, MediaControlV2 -> ONLY FullControl receives (sent == 1)!
        let host_clip =
            build_aether_clipboard_payload("from pc host", "Cosmin-Fisso", 3000).expect("host clip");
        assert_eq!(server.send_clipboard_v2(host_clip.clone()).await.expect("host clip send"), 1);

        let host_ft = AetherFileTransferControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            transfer_id: "tx-host-1".to_owned(),
            action: AetherFileTransferAction::Completed,
            root_name: "archive.zip".to_owned(),
            total_files: 3,
            total_bytes: 9000,
            transferred_bytes: 9000,
            sha256_hex: None,
        };
        assert_eq!(
            server
                .send_file_transfer_v2(host_ft.clone(), None)
                .await
                .expect("host ft send"),
            1
        );

        let host_media = AetherMediaControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            command: None,
            volume_percent: Some(72),
            muted: Some(false),
            playback_state: Some(AetherMediaPlaybackState {
                is_playing: true,
                title: "Daft Punk - Instant Crush".to_owned(),
                artist: "Daft Punk".to_owned(),
                position_ms: 42_000,
                duration_ms: 337_000,
            }),
        };
        assert_eq!(
            server
                .send_media_control_v2(host_media.clone(), None)
                .await
                .expect("host media send"),
            1
        );

        let (mut c_clip, mut c_ft, mut c_media) = (false, false, false);
        let c_deadline = Instant::now() + Duration::from_secs(3);
        while !(c_clip && c_ft && c_media) && Instant::now() < c_deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(500), full_rx.recv()).await
            {
                match ev {
                    ClientEvent::ClipboardV2(p) => {
                        assert_eq!(p, host_clip);
                        c_clip = true;
                    }
                    ClientEvent::FileTransferV2(c) => {
                        assert_eq!(c, host_ft);
                        c_ft = true;
                    }
                    ClientEvent::MediaControlV2(m) => {
                        assert_eq!(m, host_media);
                        c_media = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(c_clip && c_ft && c_media, "FullControl client received all 3 host Aether v2 events");

        // ViewOnly client must NOT have received any of the 3 sensitive host broadcasts.
        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(150), view_rx.recv()).await
        {
            assert!(
                !matches!(
                    ev,
                    ClientEvent::ClipboardV2(_)
                        | ClientEvent::FileTransferV2(_)
                        | ClientEvent::MediaControlV2(_)
                ),
                "ViewOnly client must never receive host ClipboardV2/FileTransferV2/MediaControlV2"
            );
        }

        // 4. Targeted file transfer stream (`open_file_transfer_stream_to`) enforces exact client_id & FullControl.
        let clients_snap = server.connected_clients_info().await;
        let full_id = clients_snap
            .iter()
            .find(|c| c.client_name == "AdminPeer")
            .expect("AdminPeer connected")
            .client_id;
        let view_id = clients_snap
            .iter()
            .find(|c| c.client_name == "SpectatorPeer")
            .expect("SpectatorPeer connected")
            .client_id;
        assert!(server.open_file_transfer_stream_to(view_id).await.is_err());
        assert!(server.open_file_transfer_stream_to(u64::MAX).await.is_err());
        assert!(server.open_file_transfer_stream_to(full_id).await.is_ok());

        // 5. `send_clipboard_except` excludes originating peer (no echo back to AdminPeer).
        server
            .send_clipboard_except(
                ClipboardPayload::Text {
                    hash: 0x1234,
                    content: "no-echo-text".to_owned(),
                },
                Some(full_id),
            )
            .await
            .expect("send_clipboard_except");
        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(120), full_rx.recv()).await
        {
            assert!(
                !matches!(ev, ClientEvent::ClipboardReceived(_)),
                "excluded client must not receive echoed legacy clipboard"
            );
        }

        drop(full_client);
        drop(view_client);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn sprint3_telemetry_v2_and_remote_input_v2_per_client_video_pause_and_view_only_gate() {
        use crate::protocol::{
            AetherNetworkKind, AetherRemoteInputMode, AETHER_CONTROL_SCHEMA_VERSION,
        };

        let identity = HostIdentity::generate(&["localhost"]).expect("generate identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_rx) = QuicHostServer::bind(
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
                width: 1280,
                height: 720,
                fps: 60,
                require_pairing_code: true,
            },
        )
        .expect("bind");
        server.set_max_clients(4);
        server.set_auth_hook(Some(Arc::new(|req| {
            if req.provided_code == "VIEW-CODE" {
                HostAuthDecision::AllowViewOnly
            } else if req.provided_code == "FULL-CODE" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("bad".to_owned())
            }
        })));
        let addr = server.local_addr();

        let (phone_remote, mut phone_rx) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "PixelRemote".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1280,
                max_height: 720,
                max_fps: 60,
                pairing_code: Some("FULL-CODE".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect phone_remote");

        let (view_peer, mut view_rx) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "SpectatorLaptop".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1280,
                max_height: 720,
                max_fps: 60,
                pairing_code: Some("VIEW-CODE".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect view_peer");

        let mut connected = 0usize;
        while connected < 2 {
            if let HostEvent::ClientConnected(_) =
                tokio::time::timeout(Duration::from_secs(2), host_rx.recv())
                    .await
                    .expect("connected timeout")
                    .expect("host_rx open")
            {
                connected += 1;
            }
        }

        // 1. ViewOnly client tries RemoteInputV2(TouchpadOnly, video_enabled=false) -> MUST be blocked.
        view_peer
            .send_remote_input_v2(AetherRemoteInputControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                mode: AetherRemoteInputMode::TouchpadOnly,
                video_enabled: false,
                haptics_enabled: true,
            })
            .await
            .expect("send view remote input");

        // 2. FullControl phone enters TouchpadOnly(video_enabled=false) + sends TelemetryV2.
        let phone_tel = AetherDeviceTelemetry {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            battery_pct: Some(82),
            charging: true,
            rtt_ms: Some(phone_remote.current_rtt_ms()),
            network_kind: AetherNetworkKind::Wifi,
            cpu_pct: None,
            gpu_pct: None,
            wol_capable: false,
        };
        phone_remote
            .send_telemetry_v2(phone_tel)
            .await
            .expect("send phone telemetry");
        let phone_ctrl = AetherRemoteInputControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            mode: AetherRemoteInputMode::TouchpadOnly,
            video_enabled: false,
            haptics_enabled: true,
        };
        phone_remote
            .send_remote_input_v2(phone_ctrl)
            .await
            .expect("send phone remote input");

        let (mut got_tel, mut got_ri) = (false, false);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !(got_tel && got_ri) && Instant::now() < deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(400), host_rx.recv()).await
            {
                match ev {
                    HostEvent::TelemetryV2 {
                        client_name,
                        telemetry,
                        ..
                    } => {
                        assert_eq!(client_name, "PixelRemote");
                        assert_eq!(telemetry, phone_tel);
                        got_tel = true;
                    }
                    HostEvent::RemoteInputV2 {
                        control,
                        all_video_paused,
                        ..
                    } => {
                        assert_eq!(control, phone_ctrl);
                        // SpectatorLaptop is still watching video -> all_video_paused MUST be false!
                        assert!(
                            !all_video_paused,
                            "multi-client video must stay active while second peer watches"
                        );
                        got_ri = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(got_tel && got_ri, "host received TelemetryV2 and RemoteInputV2");
        assert!(!server.all_clients_video_paused().await);
        assert_eq!(server.client_rtts_snapshot().await.len(), 2);

        // 3. Host sends a video keyframe: SpectatorLaptop receives it, PixelRemote (video_paused) receives ZERO video frames!
        server
            .send_media_frame(
                1,
                1000,
                MediaKind::Video,
                CodecId::H264,
                true,
                &[0x00, 0x00, 0x00, 0x01, 0x65, 0xAA],
            )
            .await
            .expect("send video frame");
        let mut spectator_got_video = false;
        let v_deadline = Instant::now() + Duration::from_secs(2);
        while !spectator_got_video && Instant::now() < v_deadline {
            if let Ok(Some(ClientEvent::VideoFrame(_))) =
                tokio::time::timeout(Duration::from_millis(300), view_rx.recv()).await
            {
                spectator_got_video = true;
            }
        }
        assert!(spectator_got_video, "watching peer must still receive video");

        // 4. Host broadcasts TelemetryV2 -> ONLY FullControl receives (sent == 1), ViewOnly excluded!
        let host_tel = AetherDeviceTelemetry {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            battery_pct: None,
            charging: true,
            rtt_ms: Some(3),
            network_kind: AetherNetworkKind::Lan,
            cpu_pct: Some(12),
            gpu_pct: Some(0),
            wol_capable: true,
        };
        assert_eq!(
            server
                .send_telemetry_v2(host_tel, None)
                .await
                .expect("send host telemetry"),
            1
        );

        let mut phone_got_tel = false;
        let p_deadline = Instant::now() + Duration::from_secs(2);
        while !phone_got_tel && Instant::now() < p_deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(250), phone_rx.recv()).await
            {
                assert!(
                    !matches!(ev, ClientEvent::VideoFrame(_)),
                    "video-paused peer must receive 0 video frames"
                );
                if let ClientEvent::TelemetryV2(t) = ev {
                    assert_eq!(t, host_tel);
                    phone_got_tel = true;
                }
            }
        }
        assert!(phone_got_tel, "FullControl phone received host TelemetryV2");

        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(120), view_rx.recv()).await
        {
            assert!(
                !matches!(ev, ClientEvent::TelemetryV2(_)),
                "ViewOnly client must never receive host TelemetryV2"
            );
        }

        // 5. Disconnect SpectatorLaptop -> only video-paused PixelRemote remains -> SessionModeChanged { kvm_only: true }!
        drop(view_peer);
        let mut got_all_paused = false;
        let d_deadline = Instant::now() + Duration::from_secs(3);
        while !got_all_paused && Instant::now() < d_deadline {
            if let Ok(Some(HostEvent::SessionModeChanged { kvm_only: true })) =
                tokio::time::timeout(Duration::from_millis(300), host_rx.recv()).await
            {
                got_all_paused = true;
            }
        }
        assert!(got_all_paused, "disconnecting last video peer pauses GPU capture");
        assert!(server.all_clients_video_paused().await);

        drop(phone_remote);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn sprint4_kvm_rezume_notification_v2_roundtrip_and_view_only_gate() {
        use crate::protocol::{
            AetherKvmAction, AetherKvmEdge, AetherNotificationAction, AetherRezumeKind,
            AETHER_CONTROL_SCHEMA_VERSION,
        };

        let identity = HostIdentity::generate(&["localhost"]).expect("generate identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_rx) = QuicHostServer::bind(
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
                width: 1280,
                height: 720,
                fps: 60,
                require_pairing_code: true,
            },
        )
        .expect("bind");
        server.set_max_clients(4);
        server.set_auth_hook(Some(Arc::new(|req| {
            if req.provided_code == "VIEW-CODE" {
                HostAuthDecision::AllowViewOnly
            } else if req.provided_code == "FULL-CODE" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("bad".to_owned())
            }
        })));
        let addr = server.local_addr();

        let (full_client, mut full_rx) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "PixelPhone".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1280,
                max_height: 720,
                max_fps: 60,
                pairing_code: Some("FULL-CODE".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect full");

        let (view_client, mut view_rx) = QuicClientSession::connect(
            addr,
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Android,
                client_name: "SpectatorPhone".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1280,
                max_height: 720,
                max_fps: 60,
                pairing_code: Some("VIEW-CODE".to_owned()),
            },
            QualityProfile::Balanced,
        )
        .await
        .expect("connect view");

        let mut connected = 0usize;
        while connected < 2 {
            if let HostEvent::ClientConnected(_) =
                tokio::time::timeout(Duration::from_secs(2), host_rx.recv())
                    .await
                    .expect("connected timeout")
                    .expect("host_rx open")
            {
                connected += 1;
            }
        }

        // 1. ViewOnly peer MUST be blocked on KvmV2, RezumeV2, and NotificationV2.
        view_client
            .send_kvm_v2(AetherKvmControl {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                action: AetherKvmAction::EdgeEnter,
                edge: Some(AetherKvmEdge::Right),
                display_index: 0,
                norm_pos: 32768,
                monitor_count: 2,
            })
            .await
            .expect("view kvm");
        view_client
            .send_rezume_v2(AetherRezumeHandoff {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                handoff_id: "rez-blocked".to_owned(),
                kind: AetherRezumeKind::Url,
                title: "Blocked".to_owned(),
                payload: "https://evil.example/".to_owned(),
                position_secs: None,
                source_device: "SpectatorPhone".to_owned(),
            })
            .await
            .expect("view rezume");
        view_client
            .send_notification_v2(AetherNotificationBridge {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                notification_id: "notif-blocked".to_owned(),
                action: AetherNotificationAction::Posted,
                app_name: "Messages".to_owned(),
                package_name: "com.example.msg".to_owned(),
                title: "Spoof".to_owned(),
                body: "Blocked".to_owned(),
                timestamp_ms: 1000,
                reply_text: None,
            })
            .await
            .expect("view notif");

        // 2. FullControl peer sends KvmV2, RezumeV2, and NotificationV2 -> Host receives ONLY these!
        let kvm_msg = AetherKvmControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherKvmAction::WarpCursor,
            edge: Some(AetherKvmEdge::Right),
            display_index: 1,
            norm_pos: 24000,
            monitor_count: 2,
        };
        let rez_msg = AetherRezumeHandoff {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            handoff_id: "rez-1".to_owned(),
            kind: AetherRezumeKind::Url,
            title: "Velox Docs".to_owned(),
            payload: "https://velox.app/guide".to_owned(),
            position_secs: Some(95),
            source_device: "PixelPhone".to_owned(),
        };
        let notif_msg = AetherNotificationBridge {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            notification_id: "notif-1".to_owned(),
            action: AetherNotificationAction::Posted,
            app_name: "WhatsApp".to_owned(),
            package_name: "com.whatsapp".to_owned(),
            title: "Sara".to_owned(),
            body: "Arrivo tra 5 minuti".to_owned(),
            timestamp_ms: 1_700_000_000_000,
            reply_text: None,
        };
        full_client.send_kvm_v2(kvm_msg).await.expect("send kvm");
        full_client
            .send_rezume_v2(rez_msg.clone())
            .await
            .expect("send rezume");
        full_client
            .send_notification_v2(notif_msg.clone())
            .await
            .expect("send notif");

        let (mut got_kvm, mut got_rez, mut got_notif) = (false, false, false);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !(got_kvm && got_rez && got_notif) && Instant::now() < deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(400), host_rx.recv()).await
            {
                match ev {
                    HostEvent::KvmV2 { control, .. } => {
                        assert_eq!(control, kvm_msg);
                        got_kvm = true;
                    }
                    HostEvent::RezumeV2 {
                        client_name,
                        handoff,
                        ..
                    } => {
                        assert_eq!(client_name, "PixelPhone");
                        assert_eq!(handoff, rez_msg);
                        got_rez = true;
                    }
                    HostEvent::NotificationV2 {
                        client_name,
                        notification,
                        ..
                    } => {
                        assert_eq!(client_name, "PixelPhone");
                        assert_eq!(notification, notif_msg);
                        got_notif = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(got_kvm && got_rez && got_notif, "host received all 3 Sprint 4 events");

        // 3. Host sends KvmV2, RezumeV2, NotificationV2 (QuickReply) -> ONLY FullControl receives!
        let host_kvm = AetherKvmControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherKvmAction::TopologySync,
            edge: None,
            display_index: 0,
            norm_pos: 0,
            monitor_count: 2,
        };
        let host_rez = AetherRezumeHandoff {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            handoff_id: "rez-pc-1".to_owned(),
            kind: AetherRezumeKind::TextNote,
            title: "Nota dal PC".to_owned(),
            payload: "Ricordati la lista spesa".to_owned(),
            position_secs: None,
            source_device: "Cosmin-Fisso".to_owned(),
        };
        let host_reply = AetherNotificationBridge {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            notification_id: "notif-1".to_owned(),
            action: AetherNotificationAction::QuickReply,
            app_name: "WhatsApp".to_owned(),
            package_name: "com.whatsapp".to_owned(),
            title: "Sara".to_owned(),
            body: String::new(),
            timestamp_ms: 1_700_000_005_000,
            reply_text: Some("Perfetto, ti aspetto!".to_owned()),
        };
        assert_eq!(server.send_kvm_v2(host_kvm, None).await.expect("host kvm"), 1);
        assert_eq!(
            server
                .send_rezume_v2(host_rez.clone(), None)
                .await
                .expect("host rezume"),
            1
        );
        assert_eq!(
            server
                .send_notification_v2(host_reply.clone(), None)
                .await
                .expect("host reply"),
            1
        );

        let (mut c_kvm, mut c_rez, mut c_notif) = (false, false, false);
        let c_deadline = Instant::now() + Duration::from_secs(3);
        while !(c_kvm && c_rez && c_notif) && Instant::now() < c_deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(400), full_rx.recv()).await
            {
                match ev {
                    ClientEvent::KvmV2(c) => {
                        assert_eq!(c, host_kvm);
                        c_kvm = true;
                    }
                    ClientEvent::RezumeV2(r) => {
                        assert_eq!(r, host_rez);
                        c_rez = true;
                    }
                    ClientEvent::NotificationV2(n) => {
                        assert_eq!(n, host_reply);
                        c_notif = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(c_kvm && c_rez && c_notif, "FullControl client received all 3 host Sprint 4 events");

        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(120), view_rx.recv()).await
        {
            assert!(
                !matches!(
                    ev,
                    ClientEvent::KvmV2(_)
                        | ClientEvent::RezumeV2(_)
                        | ClientEvent::NotificationV2(_)
                ),
                "ViewOnly client must never receive host KvmV2/RezumeV2/NotificationV2"
            );
        }

        drop(full_client);
        drop(view_client);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn drop_v2_bidirectional_view_only_rate_limit_and_routing() {
        use crate::protocol::{AetherDropKind, AetherDropMessage, AETHER_CONTROL_SCHEMA_VERSION};

        let host_id = HostIdentity::generate(&["localhost"]).expect("host identity");
        let fp = host_id.cert_sha256.clone();
        let (server, mut host_rx) = QuicHostServer::bind(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            host_id,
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
        .expect("bind server");
        server.set_max_clients(4);
        server.set_auth_hook(Some(Arc::new(|req| {
            if req.provided_code == "VIEW-CODE" {
                HostAuthDecision::AllowViewOnly
            } else if req.provided_code == "FULL-CODE" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("bad".to_owned())
            }
        })));
        let server_addr = server.local_addr();

        let connect_peer = |name: &str, code: &str| {
            let fp = fp.clone();
            let name = name.to_owned();
            let code = code.to_owned();
            async move {
                QuicClientSession::connect(
                    server_addr,
                    Some(&fp),
                    ControlMessage::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        client_platform: PlatformKind::Android,
                        client_name: name,
                        preferred_codec: CodecId::H264,
                        max_width: 1280,
                        max_height: 720,
                        max_fps: 60,
                        pairing_code: Some(code),
                    },
                    QualityProfile::Balanced,
                )
                .await
                .expect("connect client")
            }
        };

        let (full_a, mut rx_a) = connect_peer("PixelA", "FULL-CODE").await;
        let (full_b, mut rx_b) = connect_peer("LaptopB", "FULL-CODE").await;
        let (view_c, mut rx_view) = connect_peer("Spectator", "VIEW-CODE").await;

        let mut connected = 0usize;
        while connected < 3 {
            if let HostEvent::ClientConnected(_) =
                tokio::time::timeout(Duration::from_secs(2), host_rx.recv())
                    .await
                    .expect("connected timeout")
                    .expect("host_rx open")
            {
                connected += 1;
            }
        }

        // 1. ViewOnly inbound DropV2 MUST be dropped.
        let blocked_drop = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "drop-blocked".to_owned(),
            sender_device: "Spectator".to_owned(),
            target_device: None,
            kind: AetherDropKind::Text,
            text: "should not pass".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 1_700_000_001,
        };
        view_c.send_drop_v2(blocked_drop).await.expect("send view drop");

        // 2. FullControl burst: first passes, immediate second (<200ms) rate-limited, third (>=200ms) passes.
        let drop_1 = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "drop-1".to_owned(),
            sender_device: "PixelA".to_owned(),
            target_device: None,
            kind: AetherDropKind::Link,
            text: "https://velox.app/drop".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 1_700_000_002,
        };
        let drop_burst = AetherDropMessage {
            message_id: "drop-burst-suppressed".to_owned(),
            ..drop_1.clone()
        };
        full_a.send_drop_v2(drop_1.clone()).await.expect("send drop_1");
        full_a.send_drop_v2(drop_burst).await.expect("send burst");

        let mut received_from_a = Vec::new();
        let mut client_a_id = None;
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            if let Ok(Some(HostEvent::DropV2 {
                client_id,
                device_name,
                message,
            })) = tokio::time::timeout(Duration::from_millis(80), host_rx.recv()).await
            {
                assert_ne!(message.message_id, "drop-blocked");
                assert_eq!(device_name, "PixelA");
                client_a_id = Some(client_id);
                received_from_a.push(message.message_id);
            }
        }
        assert_eq!(received_from_a, vec!["drop-1".to_owned()]);
        let client_a_id = client_a_id.expect("client_a_id captured");

        // Wait past 200ms cooldown and send another DropV2 -> must arrive.
        tokio::time::sleep(Duration::from_millis(220)).await;
        let drop_2 = AetherDropMessage {
            message_id: "drop-2".to_owned(),
            ..drop_1.clone()
        };
        full_a.send_drop_v2(drop_2.clone()).await.expect("send drop_2");
        let mut saw_drop_2 = false;
        let d2_deadline = Instant::now() + Duration::from_secs(2);
        while !saw_drop_2 && Instant::now() < d2_deadline {
            if let Ok(Some(HostEvent::DropV2 { message, .. })) =
                tokio::time::timeout(Duration::from_millis(200), host_rx.recv()).await
            {
                if message.message_id == "drop-2" {
                    saw_drop_2 = true;
                }
            }
        }
        assert!(saw_drop_2, "second drop after 200ms rate limit must arrive");

        // 3. Host routing: send_drop_v2_except(client_a_id) -> ONLY LaptopB receives (not PixelA, not Spectator).
        let relay_msg = AetherDropMessage {
            message_id: "drop-relay-b".to_owned(),
            ..drop_1.clone()
        };
        assert_eq!(
            server
                .send_drop_v2_except(client_a_id, relay_msg.clone())
                .await
                .expect("send_drop_v2_except"),
            1
        );

        let mut b_got_relay = false;
        let rb_deadline = Instant::now() + Duration::from_secs(2);
        while !b_got_relay && Instant::now() < rb_deadline {
            if let Ok(Some(ClientEvent::DropV2(m))) =
                tokio::time::timeout(Duration::from_millis(200), rx_b.recv()).await
            {
                assert_eq!(m, relay_msg);
                b_got_relay = true;
            }
        }
        assert!(b_got_relay, "LaptopB must receive send_drop_v2_except");

        // send_drop_v2_to(client_a_id) -> ONLY PixelA receives.
        let direct_a = AetherDropMessage {
            message_id: "drop-direct-a".to_owned(),
            ..drop_1.clone()
        };
        assert_eq!(
            server
                .send_drop_v2_to(client_a_id, direct_a.clone())
                .await
                .expect("send_drop_v2_to"),
            1
        );
        let mut a_got_direct = false;
        let ra_deadline = Instant::now() + Duration::from_secs(2);
        while !a_got_direct && Instant::now() < ra_deadline {
            if let Ok(Some(ClientEvent::DropV2(m))) =
                tokio::time::timeout(Duration::from_millis(200), rx_a.recv()).await
            {
                assert_eq!(m.message_id, "drop-direct-a");
                a_got_direct = true;
            }
        }
        assert!(a_got_direct, "PixelA must receive send_drop_v2_to");

        // send_drop_v2 broadcast -> reaches both FullControl clients (2), never Spectator.
        let bcast = AetherDropMessage {
            message_id: "drop-bcast".to_owned(),
            ..drop_1
        };
        assert_eq!(server.send_drop_v2(bcast).await.expect("send_drop_v2"), 2);

        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(120), rx_view.recv()).await
        {
            assert!(
                !matches!(ev, ClientEvent::DropV2(_)),
                "ViewOnly client must never receive DropV2"
            );
        }

        drop(full_a);
        drop(full_b);
        drop(view_c);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn phone_control_v2_enforces_view_only_gate_rate_limit_and_routing() {
        use crate::protocol::{
            AetherCallState, AetherPhoneAction, AetherRingerMode, AETHER_CONTROL_SCHEMA_VERSION,
        };

        let identity = HostIdentity::generate(&["localhost"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_rx) = QuicHostServer::bind(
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
                width: 1280,
                height: 720,
                fps: 60,
                require_pairing_code: true,
            },
        )
        .expect("bind server");
        server.set_max_clients(4);
        server.set_auth_hook(Some(Arc::new(|req| {
            if req.provided_code == "VIEW-CODE" {
                HostAuthDecision::AllowViewOnly
            } else if req.provided_code == "FULL-CODE" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("bad".to_owned())
            }
        })));
        let server_addr = server.local_addr();

        let connect_peer = |name: &str, code: &str| {
            let fp = fp.clone();
            let name = name.to_owned();
            let code = code.to_owned();
            async move {
                QuicClientSession::connect(
                    server_addr,
                    Some(&fp),
                    ControlMessage::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        client_platform: PlatformKind::Android,
                        client_name: name,
                        preferred_codec: CodecId::H264,
                        max_width: 1280,
                        max_height: 720,
                        max_fps: 60,
                        pairing_code: Some(code),
                    },
                    QualityProfile::Balanced,
                )
                .await
                .expect("connect client")
            }
        };

        let (full_a, mut rx_a) = connect_peer("PixelA", "FULL-CODE").await;
        let (full_b, mut rx_b) = connect_peer("PixelB", "FULL-CODE").await;
        let (view_c, mut rx_view) = connect_peer("Spectator", "VIEW-CODE").await;

        let mut connected = 0usize;
        while connected < 3 {
            if let HostEvent::ClientConnected(_) =
                tokio::time::timeout(Duration::from_secs(2), host_rx.recv())
                    .await
                    .expect("connected timeout")
                    .expect("host_rx open")
            {
                connected += 1;
            }
        }

        // 1. ViewOnly inbound PhoneControlV2 MUST be blocked.
        let blocked = AetherPhoneControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherPhoneAction::RingPhone,
            timestamp_unix: 1_700_000_100,
        };
        view_c
            .send_phone_control_v2(blocked)
            .await
            .expect("send view phone control");

        // 2. FullControl burst: first passes, immediate second (<150ms) rate-limited, third (>=150ms) passes.
        let report_1 = AetherPhoneControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherPhoneAction::StateReport {
                dnd_enabled: true,
                torch_on: false,
                ringer_mode: AetherRingerMode::Silent,
                media_volume_pct: 40,
                call_state: AetherCallState::Idle,
                caller_label: None,
                battery_pct: Some(77),
                charging: false,
                storage_used_gb: Some(64),
                storage_total_gb: Some(128),
                network_label: Some("5G".to_owned()),
            },
            timestamp_unix: 1_700_000_101,
        };
        let report_burst = AetherPhoneControl {
            timestamp_unix: 1_700_000_102,
            ..report_1.clone()
        };
        full_a
            .send_phone_control_v2(report_1.clone())
            .await
            .expect("send report_1");
        full_a
            .send_phone_control_v2(report_burst)
            .await
            .expect("send burst");

        let mut received_ts = Vec::new();
        let mut client_a_id = None;
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            if let Ok(Some(HostEvent::PhoneControlV2 {
                client_id,
                device_name,
                control,
            })) = tokio::time::timeout(Duration::from_millis(70), host_rx.recv()).await
            {
                assert_ne!(control.timestamp_unix, 1_700_000_100);
                assert_eq!(device_name, "PixelA");
                client_a_id = Some(client_id);
                received_ts.push(control.timestamp_unix);
            }
        }
        assert_eq!(received_ts, vec![1_700_000_101]);
        let client_a_id = client_a_id.expect("client_a_id captured");

        // Wait past 150ms cooldown and send another PhoneControlV2 -> must arrive.
        tokio::time::sleep(Duration::from_millis(170)).await;
        let report_2 = AetherPhoneControl {
            timestamp_unix: 1_700_000_103,
            ..report_1
        };
        full_a
            .send_phone_control_v2(report_2)
            .await
            .expect("send report_2");
        let mut saw_second = false;
        let d2_deadline = Instant::now() + Duration::from_secs(2);
        while !saw_second && Instant::now() < d2_deadline {
            if let Ok(Some(HostEvent::PhoneControlV2 { control, .. })) =
                tokio::time::timeout(Duration::from_millis(200), host_rx.recv()).await
            {
                if control.timestamp_unix == 1_700_000_103 {
                    saw_second = true;
                }
            }
        }
        assert!(saw_second, "second PhoneControlV2 after 150ms rate limit must arrive");

        // 3. Host routing: send_phone_control_v2_to(client_a_id) -> ONLY PixelA receives.
        let direct_a = AetherPhoneControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherPhoneAction::SetTorch { enabled: true },
            timestamp_unix: 1_700_000_104,
        };
        assert_eq!(
            server
                .send_phone_control_v2_to(client_a_id, direct_a.clone())
                .await
                .expect("send_phone_control_v2_to"),
            1
        );
        let mut a_got_direct = false;
        let ra_deadline = Instant::now() + Duration::from_secs(2);
        while !a_got_direct && Instant::now() < ra_deadline {
            if let Ok(Some(ClientEvent::PhoneControlV2(c))) =
                tokio::time::timeout(Duration::from_millis(200), rx_a.recv()).await
            {
                assert_eq!(c, direct_a);
                a_got_direct = true;
            }
        }
        assert!(a_got_direct, "PixelA must receive send_phone_control_v2_to");

        // 4. Broadcast reaches both FullControl clients (2), never ViewOnly.
        let bcast = AetherPhoneControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherPhoneAction::FollowDndSync { enabled: true },
            timestamp_unix: 1_700_000_105,
        };
        assert_eq!(
            server
                .send_phone_control_v2(bcast.clone())
                .await
                .expect("send_phone_control_v2"),
            2
        );
        let mut b_got_bcast = false;
        let rb_deadline = Instant::now() + Duration::from_secs(2);
        while !b_got_bcast && Instant::now() < rb_deadline {
            if let Ok(Some(ClientEvent::PhoneControlV2(c))) =
                tokio::time::timeout(Duration::from_millis(200), rx_b.recv()).await
            {
                if c == bcast {
                    b_got_bcast = true;
                }
            }
        }
        assert!(b_got_bcast, "PixelB must receive broadcast PhoneControlV2");

        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(120), rx_view.recv()).await
        {
            assert!(
                !matches!(ev, ClientEvent::PhoneControlV2(_)),
                "ViewOnly client must never receive PhoneControlV2"
            );
        }

        // 5. Validation gate rejects malformed payloads before transmission.
        let invalid = AetherPhoneControl {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            action: AetherPhoneAction::SetMediaVolume { level_pct: 101 },
            timestamp_unix: 1_700_000_106,
        };
        assert!(full_a.send_phone_control_v2(invalid.clone()).await.is_err());
        assert!(server.send_phone_control_v2(invalid).await.is_err());

        drop(full_a);
        drop(full_b);
        drop(view_c);
        server.shutdown().await;
    }

    #[tokio::test]
    async fn phone_data_v2_enforces_view_only_smart_rate_limit_large_payload_and_routing() {
        use crate::protocol::{
            AetherPhotoItem, AetherRemoteCaptureMode, AETHER_CONTROL_SCHEMA_VERSION,
            MAX_AETHER_PHOTO_THUMB_BYTES,
        };

        let identity = HostIdentity::generate(&["localhost"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_rx) = QuicHostServer::bind(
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
                width: 1280,
                height: 720,
                fps: 60,
                require_pairing_code: true,
            },
        )
        .expect("bind server");
        server.set_max_clients(4);
        server.set_auth_hook(Some(Arc::new(|req| {
            if req.provided_code == "VIEW-CODE" {
                HostAuthDecision::AllowViewOnly
            } else if req.provided_code == "FULL-CODE" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("bad".to_owned())
            }
        })));
        let server_addr = server.local_addr();

        let connect_peer = |name: &str, code: &str| {
            let fp = fp.clone();
            let name = name.to_owned();
            let code = code.to_owned();
            async move {
                QuicClientSession::connect(
                    server_addr,
                    Some(&fp),
                    ControlMessage::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        client_platform: PlatformKind::Android,
                        client_name: name,
                        preferred_codec: CodecId::H264,
                        max_width: 1280,
                        max_height: 720,
                        max_fps: 60,
                        pairing_code: Some(code),
                    },
                    QualityProfile::Balanced,
                )
                .await
                .expect("connect client")
            }
        };

        let (full_a, mut rx_a) = connect_peer("PixelA", "FULL-CODE").await;
        let (full_b, mut rx_b) = connect_peer("PixelB", "FULL-CODE").await;
        let (view_c, mut rx_view) = connect_peer("Spectator", "VIEW-CODE").await;

        let mut connected = 0usize;
        while connected < 3 {
            if let HostEvent::ClientConnected(_) =
                tokio::time::timeout(Duration::from_secs(2), host_rx.recv())
                    .await
                    .expect("connected timeout")
                    .expect("host_rx open")
            {
                connected += 1;
            }
        }

        // 1. ViewOnly inbound PhoneDataV2 MUST be dropped.
        let view_blocked = AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "view-blocked".to_owned(),
            payload: AetherPhoneDataPayload::RemotePhotoStatus {
                ok: true,
                detail: "nope".to_owned(),
            },
            timestamp_unix: 1_700_000_200,
        };
        view_c
            .send_phone_data_v2(view_blocked)
            .await
            .expect("send view phone data");

        // 2. FullControl RPC burst: 1st passes, immediate 2nd (<100ms) throttled, 3rd (>=100ms) passes.
        //    Also test large PhotoListResponse (~384 KiB thumbs > legacy 128 KiB limit) succeeds!
        let large_photo_items: Vec<AetherPhotoItem> = (0..12)
            .map(|i| AetherPhotoItem {
                photo_id: format!("photo-{i}"),
                file_name: format!("IMG_{i:04}.jpg"),
                album: "Camera".to_owned(),
                width: 4032,
                height: 3024,
                size_bytes: 2_500_000,
                timestamp_unix: 1_700_000_201,
                thumb_jpeg: vec![0x42; MAX_AETHER_PHOTO_THUMB_BYTES],
            })
            .collect();
        let rpc_1 = AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "rpc-1".to_owned(),
            payload: AetherPhoneDataPayload::PhotoListResponse {
                items: large_photo_items,
                total_count: 12,
                permission_missing: false,
            },
            timestamp_unix: 1_700_000_201,
        };
        full_a.send_phone_data_v2(rpc_1).await.expect("send rpc_1");
        let total_sent_burst = (PHONE_DATA_V2_RPC_BURST as usize) + 8;
        for idx in 2..=total_sent_burst {
            let extra = AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: format!("rpc-burst-{idx}"),
                payload: AetherPhoneDataPayload::SendSmsResult {
                    ok: true,
                    detail: "burst".to_owned(),
                },
                timestamp_unix: 1_700_000_202,
            };
            full_a.send_phone_data_v2(extra).await.expect("send burst");
        }

        let mut received_reqs = Vec::new();
        let mut client_a_id = None;
        let deadline = Instant::now() + Duration::from_millis(260);
        while Instant::now() < deadline {
            if let Ok(Some(HostEvent::PhoneDataV2 {
                client_id,
                device_name,
                data,
            })) = tokio::time::timeout(Duration::from_millis(60), host_rx.recv()).await
            {
                assert_ne!(data.request_id, "view-blocked");
                assert_eq!(device_name, "PixelA");
                client_a_id = Some(client_id);
                received_reqs.push(data.request_id);
            }
        }
        assert_eq!(received_reqs.first().map(String::as_str), Some("rpc-1"));
        assert!(
            received_reqs.len() >= PHONE_DATA_V2_RPC_BURST as usize
                && received_reqs.len() < total_sent_burst,
            "initial burst must pass while excess flood ({} sent) is throttled (got {})",
            total_sent_burst,
            received_reqs.len()
        );
        let client_a_id = client_a_id.expect("client_a_id captured");

        // Wait past 100ms RPC refill -> next RPC succeeds.
        tokio::time::sleep(Duration::from_millis(140)).await;
        let rpc_2 = AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "rpc-2".to_owned(),
            payload: AetherPhoneDataPayload::SendSmsResult {
                ok: true,
                detail: "sent".to_owned(),
            },
            timestamp_unix: 1_700_000_203,
        };
        full_a.send_phone_data_v2(rpc_2).await.expect("send rpc_2");
        let mut saw_rpc_2 = false;
        let r2_deadline = Instant::now() + Duration::from_secs(2);
        while !saw_rpc_2 && Instant::now() < r2_deadline {
            if let Ok(Some(HostEvent::PhoneDataV2 { data, .. })) =
                tokio::time::timeout(Duration::from_millis(200), host_rx.recv()).await
            {
                if data.request_id == "rpc-2" {
                    saw_rpc_2 = true;
                }
            }
        }
        assert!(saw_rpc_2, "second PhoneDataV2 RPC after 100ms cooldown must arrive");

        // 3. Fast PhotoFullChunk streaming: 8 consecutive chunks sent immediately back-to-back
        //    must ALL arrive without being throttled by the 100ms RPC limiter.
        let chunk_count = 8u64;
        let chunk_len = 4096usize;
        let total_size = chunk_count * (chunk_len as u64);
        for idx in 0..chunk_count {
            let chunk = AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: format!("chunk-{idx}"),
                payload: AetherPhoneDataPayload::PhotoFullChunk {
                    photo_id: "photo-0".to_owned(),
                    file_name: "IMG_0000.jpg".to_owned(),
                    total_size,
                    offset: idx * (chunk_len as u64),
                    data: vec![idx as u8; chunk_len],
                    eof: idx + 1 == chunk_count,
                    sha256_hex: None,
                },
                timestamp_unix: 1_700_000_210 + idx,
            };
            full_a
                .send_phone_data_v2(chunk)
                .await
                .expect("send photo chunk");
        }
        let mut received_chunks = 0u64;
        let chunk_deadline = Instant::now() + Duration::from_secs(2);
        while received_chunks < chunk_count && Instant::now() < chunk_deadline {
            if let Ok(Some(HostEvent::PhoneDataV2 { data, .. })) =
                tokio::time::timeout(Duration::from_millis(250), host_rx.recv()).await
            {
                if matches!(data.payload, AetherPhoneDataPayload::PhotoFullChunk { .. }) {
                    received_chunks += 1;
                }
            }
        }
        assert_eq!(
            received_chunks, chunk_count,
            "all fast PhotoFullChunk packets must stream cleanly within 200 chunks/sec budget"
        );

        // 4. Host routing: send_phone_data_v2_to(client_a_id) -> ONLY PixelA receives.
        let direct_req = AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "host-direct-a".to_owned(),
            payload: AetherPhoneDataPayload::RequestSmsThreads { limit: 10 },
            timestamp_unix: 1_700_000_220,
        };
        assert_eq!(
            server
                .send_phone_data_v2_to(client_a_id, direct_req.clone())
                .await
                .expect("send_phone_data_v2_to"),
            1
        );
        let mut a_got_direct = false;
        let ra_deadline = Instant::now() + Duration::from_secs(2);
        while !a_got_direct && Instant::now() < ra_deadline {
            if let Ok(Some(ClientEvent::PhoneDataV2(d))) =
                tokio::time::timeout(Duration::from_millis(200), rx_a.recv()).await
            {
                assert_eq!(d, direct_req);
                a_got_direct = true;
            }
        }
        assert!(a_got_direct, "PixelA must receive send_phone_data_v2_to");

        // 5. Broadcast reaches both FullControl clients (2), never ViewOnly.
        let bcast = AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "host-bcast".to_owned(),
            payload: AetherPhoneDataPayload::TakeRemotePhoto {
                mode: AetherRemoteCaptureMode::Photo,
            },
            timestamp_unix: 1_700_000_221,
        };
        assert_eq!(
            server
                .send_phone_data_v2(bcast.clone())
                .await
                .expect("send_phone_data_v2"),
            2
        );
        let mut b_got_bcast = false;
        let rb_deadline = Instant::now() + Duration::from_secs(2);
        while !b_got_bcast && Instant::now() < rb_deadline {
            if let Ok(Some(ClientEvent::PhoneDataV2(d))) =
                tokio::time::timeout(Duration::from_millis(200), rx_b.recv()).await
            {
                if d == bcast {
                    b_got_bcast = true;
                }
            }
        }
        assert!(b_got_bcast, "PixelB must receive broadcast PhoneDataV2");

        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(120), rx_view.recv()).await
        {
            assert!(
                !matches!(ev, ClientEvent::PhoneDataV2(_)),
                "ViewOnly client must never receive PhoneDataV2"
            );
        }

        // 6. Validation gate rejects malformed payloads before transmission.
        let invalid = AetherPhoneData {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            request_id: "req-invalid".to_owned(),
            payload: AetherPhoneDataPayload::DialPhone {
                phone_number: "not-a-phone!".to_owned(),
            },
            timestamp_unix: 1_700_000_222,
        };
        assert!(full_a.send_phone_data_v2(invalid.clone()).await.is_err());
        assert!(server.send_phone_data_v2(invalid).await.is_err());

        drop(full_a);
        drop(full_b);
        drop(view_c);
        server.shutdown().await;
    }

    #[test]
    fn phone_data_v2_rate_limiter_enforces_200_chunks_per_sec_and_100ms_rpc_independently() {
        let t0 = Instant::now();
        let mut limiter = PhoneDataRateLimiter::new(t0);
        let chunk = AetherPhoneDataPayload::PhotoFullChunk {
            photo_id: "p-1".to_owned(),
            file_name: "a.jpg".to_owned(),
            total_size: 1024,
            offset: 0,
            data: vec![1u8; 64],
            eof: false,
            sha256_hex: None,
        };
        let rpc = AetherPhoneDataPayload::RequestSmsThreads { limit: 10 };

        // Full burst of 200 chunks passes at t0; 201st is dropped.
        for i in 0..200 {
            assert!(limiter.allow(&chunk, t0), "chunk {i} within 200/s burst must pass");
        }
        assert!(!limiter.allow(&chunk, t0), "201st immediate chunk must be rate-limited");

        // RPC lane is independent from chunk exhaustion: initial burst of 32 passes at t0,
        // then refills strictly at 1 per 100ms.
        for i in 0..PHONE_DATA_V2_RPC_BURST {
            assert!(
                limiter.allow(&rpc, t0),
                "initial sync RPC #{i} must pass at t=0ms"
            );
        }
        assert!(
            !limiter.allow(&rpc, t0),
            "RPC beyond initial burst must be rate-limited"
        );
        assert!(!limiter.allow(&rpc, t0 + Duration::from_millis(99)));
        assert!(limiter.allow(&rpc, t0 + Duration::from_millis(100)));

        // Chunks refill at exactly 1 per 5ms (200/sec).
        assert!(!limiter.allow(&chunk, t0 + Duration::from_millis(4)));
        assert!(limiter.allow(&chunk, t0 + Duration::from_millis(5)));
        assert!(!limiter.allow(&chunk, t0 + Duration::from_millis(5)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn host_wol_info_tag_36_loopback_routing_and_client_to_host_ignored() {
        let identity = HostIdentity::generate(&["localhost"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_rx) = QuicHostServer::bind(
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
                width: 1280,
                height: 720,
                fps: 60,
                require_pairing_code: true,
            },
        )
        .expect("bind server");
        server.set_max_clients(4);
        server.set_auth_hook(Some(Arc::new(|req| {
            if req.provided_code == "VIEW-CODE" {
                HostAuthDecision::AllowViewOnly
            } else if req.provided_code == "FULL-CODE" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("bad".to_owned())
            }
        })));
        let server_addr = server.local_addr();

        let connect_peer = |name: &str, code: &str| {
            let fp = fp.clone();
            let name = name.to_owned();
            let code = code.to_owned();
            async move {
                QuicClientSession::connect(
                    server_addr,
                    Some(&fp),
                    ControlMessage::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        client_platform: PlatformKind::Android,
                        client_name: name,
                        preferred_codec: CodecId::H264,
                        max_width: 1280,
                        max_height: 720,
                        max_fps: 60,
                        pairing_code: Some(code),
                    },
                    QualityProfile::Balanced,
                )
                .await
                .expect("connect client")
            }
        };

        let (full_a, mut rx_a) = connect_peer("PixelA", "FULL-CODE").await;
        let (full_b, mut rx_b) = connect_peer("PixelB", "FULL-CODE").await;
        let (view_c, mut rx_view) = connect_peer("Spectator", "VIEW-CODE").await;

        let mut connected = 0usize;
        while connected < 3 {
            if let HostEvent::ClientConnected(_) =
                tokio::time::timeout(Duration::from_secs(2), host_rx.recv())
                    .await
                    .expect("connected timeout")
                    .expect("host_rx open")
            {
                connected += 1;
            }
        }

        let clients = server.connected_clients_info().await;
        let client_a_id = clients
            .iter()
            .find(|c| c.client_name == "PixelA")
            .expect("PixelA connected")
            .client_id;
        let client_view_id = clients
            .iter()
            .find(|c| c.client_name == "Spectator")
            .expect("Spectator connected")
            .client_id;

        // 1. Targeted send to PixelA normalizes MAC and delivers ONLY to PixelA (not PixelB).
        assert_eq!(
            server
                .send_host_wol_info_to(
                    client_a_id,
                    "d8-bb-c1-12-34-56".to_owned(),
                    Some("192.168.1.44".to_owned()),
                )
                .await
                .expect("send_host_wol_info_to PixelA"),
            1
        );
        let mut a_got = None;
        let deadline = Instant::now() + Duration::from_secs(2);
        while a_got.is_none() && Instant::now() < deadline {
            if let Ok(Some(ClientEvent::HostWolInfo {
                mac_address,
                lan_ip,
            })) = tokio::time::timeout(Duration::from_millis(200), rx_a.recv()).await
            {
                a_got = Some((mac_address, lan_ip));
            }
        }
        assert_eq!(
            a_got,
            Some(("D8:BB:C1:12:34:56".to_owned(), Some("192.168.1.44".to_owned())))
        );

        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(120), rx_b.recv()).await
        {
            assert!(
                !matches!(ev, ClientEvent::HostWolInfo { .. }),
                "PixelB must not receive HostWolInfo targeted at PixelA"
            );
        }

        // 2. Authenticated ViewOnly peer also receives HostWolInfo when explicitly targeted.
        assert_eq!(
            server
                .send_host_wol_info_to(client_view_id, "aa:bb:cc:dd:ee:ff".to_owned(), None)
                .await
                .expect("send_host_wol_info_to Spectator"),
            1
        );
        let mut view_got = None;
        let view_deadline = Instant::now() + Duration::from_secs(2);
        while view_got.is_none() && Instant::now() < view_deadline {
            if let Ok(Some(ClientEvent::HostWolInfo {
                mac_address,
                lan_ip,
            })) = tokio::time::timeout(Duration::from_millis(200), rx_view.recv()).await
            {
                view_got = Some((mac_address, lan_ip));
            }
        }
        assert_eq!(view_got, Some(("AA:BB:CC:DD:EE:FF".to_owned(), None)));

        // 3. Unknown client_id returns Ok(0); invalid MAC or WAN lan_ip is rejected before sending.
        assert_eq!(
            server
                .send_host_wol_info_to(999_999, "AA:BB:CC:DD:EE:FF".to_owned(), None)
                .await
                .expect("unknown client_id returns 0"),
            0
        );
        assert!(server
            .send_host_wol_info_to(client_a_id, "FF:FF:FF:FF:FF:FF".to_owned(), None)
            .await
            .is_err());
        assert!(server
            .send_host_wol_info_to(
                client_a_id,
                "AA:BB:CC:DD:EE:FF".to_owned(),
                Some("8.8.8.8".to_owned()),
            )
            .await
            .is_err());
        assert!(server
            .send_host_wol_info_to(
                client_a_id,
                "AA:BB:CC:DD:EE:FF".to_owned(),
                Some("100.64.0.10".to_owned()),
            )
            .await
            .is_err());

        // 4. Client -> Host unsolicited HostWolInfo MUST be cleanly ignored without disconnecting.
        full_a
            .control_tx
            .send(ControlMessage::HostWolInfo {
                mac_address: "02:11:22:33:44:55".to_owned(),
                lan_ip: Some("192.168.1.99".to_owned()),
            })
            .await
            .expect("queue unsolicited client->host HostWolInfo");
        full_a.request_keyframe().expect("connection stays healthy");

        let mut saw_kf = false;
        let kf_deadline = Instant::now() + Duration::from_secs(2);
        while !saw_kf && Instant::now() < kf_deadline {
            match tokio::time::timeout(Duration::from_millis(200), host_rx.recv()).await {
                Ok(Some(HostEvent::KeyframeRequested)) => saw_kf = true,
                Ok(Some(HostEvent::ClientDisconnected { .. })) => {
                    panic!("unsolicited client->host HostWolInfo must not disconnect client")
                }
                _ => {}
            }
        }
        assert!(saw_kf, "host must remain responsive after ignoring client->host HostWolInfo");

        drop(full_a);
        drop(full_b);
        drop(view_c);
        server.shutdown().await;
    }

    #[test]
    fn companion_v3_rate_limiter_isolates_webcam_35fps_icons_60ps_and_rpc_80ms() {
        let t0 = Instant::now();
        let mut limiter = CompanionV3RateLimiter::new(t0);

        let webcam_frame = AetherCompanionPayload::WebcamJpegFrame {
            seq: 1,
            width: 640,
            height: 480,
            jpeg_bytes: vec![0xFF, 0xD8, 0xFF, 0xD9],
        };
        let icon_report = AetherCompanionPayload::AppIconReport {
            package_name: "com.whatsapp".to_owned(),
            png_bytes: b"\x89PNG\r\n\x1a\n0123456789".to_vec(),
        };
        let rpc = AetherCompanionPayload::PhoneAppsRequest;

        // 1. Webcam burst allows 35 frames immediately and blocks #36 until >= ~29ms refill.
        for i in 0..35 {
            assert!(
                limiter.allow(&webcam_frame, t0),
                "webcam burst frame #{i} must pass"
            );
        }
        assert!(
            !limiter.allow(&webcam_frame, t0),
            "webcam frame #36 at t0 must be throttled"
        );

        // 2. Exhausted webcam bucket does NOT starve app icons (140 burst) or RPC lane (64 burst)!
        for i in 0..COMPANION_V3_ICON_BURST {
            assert!(
                limiter.allow(&icon_report, t0),
                "icon burst #{i} must pass independently of webcam bucket"
            );
        }
        assert!(
            !limiter.allow(&icon_report, t0),
            "icon beyond 140 burst at t0 must be throttled"
        );

        for i in 0..COMPANION_V3_RPC_BURST {
            assert!(
                limiter.allow(&rpc, t0),
                "RPC burst #{i} must pass independently of webcam/icon buckets"
            );
        }
        assert!(
            !limiter.allow(&rpc, t0),
            "RPC beyond 64 burst at t0 must be throttled"
        );
        assert!(
            !limiter.allow(&rpc, t0 + Duration::from_millis(79)),
            "RPC at +79ms (<80ms) must be throttled"
        );
        assert!(
            limiter.allow(&rpc, t0 + Duration::from_millis(80)),
            "RPC at +80ms must pass"
        );

        // NotificationV2 token bucket allows all 24 initial notifications at t=0ms, then 150ms refill.
        let mut notif_bucket =
            NanoTokenBucket::new(NOTIFICATION_V2_RPC_BURST, NOTIFICATION_V2_RPC_COST_NS, t0);
        for i in 0..NOTIFICATION_V2_RPC_BURST {
            assert!(notif_bucket.allow(t0), "notif #{i} must pass at t=0ms");
        }
        assert!(!notif_bucket.allow(t0));
        assert!(!notif_bucket.allow(t0 + Duration::from_millis(149)));
        assert!(notif_bucket.allow(t0 + Duration::from_millis(150)));

        // 3. Token refill after 30ms restores 1 webcam frame and 1+ icon token.
        assert!(limiter.allow(&webcam_frame, t0 + Duration::from_millis(30)));
        assert!(limiter.allow(&icon_report, t0 + Duration::from_millis(30)));
    }

    #[tokio::test]
    async fn companion_v3_transport_enforces_view_only_gate_burst_backpressure_and_target_routing() {
        use crate::protocol::{
            AetherCallControlAction, AETHER_COMPANION_V3_SCHEMA_VERSION,
        };

        let identity = HostIdentity::generate(&["localhost", "127.0.0.1"]).expect("identity");
        let fp = identity.cert_sha256.clone();
        let (server, mut host_rx) = QuicHostServer::bind(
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
                width: 1280,
                height: 720,
                fps: 60,
                require_pairing_code: true,
            },
        )
        .expect("bind server");
        server.set_max_clients(4);
        server.set_auth_hook(Some(Arc::new(|req| {
            if req.provided_code == "VIEW-CODE" {
                HostAuthDecision::AllowViewOnly
            } else if req.provided_code == "FULL-CODE" {
                HostAuthDecision::AllowFullControl
            } else {
                HostAuthDecision::Deny("bad".to_owned())
            }
        })));
        let server_addr = server.local_addr();

        let connect_peer = |name: &str, code: &str| {
            let fp = fp.clone();
            let name = name.to_owned();
            let code = code.to_owned();
            async move {
                QuicClientHandle::connect(
                    server_addr,
                    Some(&fp),
                    ControlMessage::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        client_platform: PlatformKind::Android,
                        client_name: name,
                        preferred_codec: CodecId::H264,
                        max_width: 1280,
                        max_height: 720,
                        max_fps: 60,
                        pairing_code: Some(code),
                    },
                    QualityProfile::Balanced,
                )
                .await
                .expect("connect client")
            }
        };

        let (full_a, mut rx_a) = connect_peer("PixelA", "FULL-CODE").await;
        let (full_b, mut rx_b) = connect_peer("PixelB", "FULL-CODE").await;
        let (view_c, mut rx_view) = connect_peer("Spectator", "VIEW-CODE").await;

        let mut connected = 0usize;
        while connected < 3 {
            if let HostEvent::ClientConnected(_) =
                tokio::time::timeout(Duration::from_secs(2), host_rx.recv())
                    .await
                    .expect("connected timeout")
                    .expect("host_rx open")
            {
                connected += 1;
            }
        }
        let client_a_id = server
            .connected_clients_info()
            .await
            .into_iter()
            .find(|c| c.client_name == "PixelA")
            .expect("PixelA connected info")
            .client_id;

        // 1. ViewOnly inbound CompanionV3 MUST be blocked.
        view_c
            .send_companion_v3(AetherCompanionPacket {
                schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
                payload: AetherCompanionPayload::CallControl {
                    action: AetherCallControlAction::Reject,
                },
            })
            .await
            .expect("view client send");

        // 2. FullControl burst of 40 AppIconReports arrives without dropping via send_timeout(250ms).
        let mut valid_png = b"\x89PNG\r\n\x1a\n".to_vec();
        valid_png.extend_from_slice(&[0x11; 64]);
        for idx in 0..40usize {
            full_a
                .send_companion_v3(AetherCompanionPacket {
                    schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
                    payload: AetherCompanionPayload::AppIconReport {
                        package_name: format!("com.example.app_{idx}"),
                        png_bytes: valid_png.clone(),
                    },
                })
                .await
                .expect("send icon burst");
        }

        let mut received_icons = 0usize;
        let deadline = Instant::now() + Duration::from_secs(3);
        while received_icons < 40 && Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(200), host_rx.recv()).await {
                Ok(Some(HostEvent::CompanionV3 {
                    client_id,
                    device_name,
                    packet,
                })) => {
                    assert_eq!(client_id, client_a_id);
                    assert_eq!(device_name, "PixelA");
                    assert!(
                        matches!(packet.payload, AetherCompanionPayload::AppIconReport { .. }),
                        "ViewOnly CallControl must never reach host"
                    );
                    received_icons += 1;
                }
                Ok(Some(_)) => {}
                _ => break,
            }
        }
        assert_eq!(received_icons, 40, "all 40 burst icons must arrive");

        // 3. Targeted Host -> Client CompanionV3 (`Some(client_a_id)`) reaches ONLY PixelA;
        //    Broadcast (`None`) reaches FullControl PixelA & PixelB, NEVER ViewOnly Spectator.
        let targeted_pkt = AetherCompanionPacket {
            schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
            payload: AetherCompanionPayload::PhoneAppsRequest,
        };
        let sent_one = server
            .send_companion_v3(targeted_pkt.clone(), Some(client_a_id))
            .await
            .expect("targeted send_companion_v3");
        assert_eq!(sent_one, 1);

        let mut a_saw_targeted = false;
        let t_deadline = Instant::now() + Duration::from_secs(2);
        while !a_saw_targeted && Instant::now() < t_deadline {
            if let Ok(Some(ClientEvent::CompanionV3(pkt))) =
                tokio::time::timeout(Duration::from_millis(200), rx_a.recv()).await
            {
                assert_eq!(pkt, targeted_pkt);
                a_saw_targeted = true;
            }
        }
        assert!(a_saw_targeted);

        let bcast_pkt = AetherCompanionPacket {
            schema_version: AETHER_COMPANION_V3_SCHEMA_VERSION,
            payload: AetherCompanionPayload::DriveManifestRequest,
        };
        let sent_all = server
            .send_companion_v3(bcast_pkt.clone(), None)
            .await
            .expect("broadcast send_companion_v3");
        assert_eq!(sent_all, 2);

        let mut b_saw_bcast = false;
        let b_deadline = Instant::now() + Duration::from_secs(2);
        while !b_saw_bcast && Instant::now() < b_deadline {
            if let Ok(Some(ClientEvent::CompanionV3(pkt))) =
                tokio::time::timeout(Duration::from_millis(200), rx_b.recv()).await
            {
                assert_eq!(pkt, bcast_pkt);
                b_saw_bcast = true;
            }
        }
        assert!(b_saw_bcast);

        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(80), rx_view.recv()).await
        {
            assert!(
                !matches!(ev, ClientEvent::CompanionV3(_)),
                "ViewOnly client must never receive CompanionV3"
            );
        }

        drop(full_a);
        drop(full_b);
        drop(view_c);
        server.shutdown().await;
    }
}
