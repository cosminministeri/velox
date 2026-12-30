//! **Velox Web** — Zero-install LAN HTTP/1.1 + RFC 6455 WebSocket portal.
//!
//! Spins up a hardened, ephemeral web server bound strictly to a concrete local LAN IPv4
//! interface (never `0.0.0.0`) so any browser on the local network (iPhone, iPad, Mac, Linux,
//! Android, Windows) can pair via QR code or 6-digit PIN and control the host PC with zero app
//! installation and zero external CDN dependencies.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};

use crate::drop_store::DropEntry;
use crate::file_sync::validate_single_name;
use crate::qr::{QrCode, QrError};

/// Default maximum concurrent authenticated browser sessions (`4`).
pub const DEFAULT_WEB_PORTAL_MAX_SESSIONS: usize = 4;

/// Maximum concurrent TCP connections handled simultaneously (`16`).
pub const WEB_PORTAL_MAX_CONCURRENT_CONNS: usize = 16;

/// Maximum concurrent live WebSocket connections handled simultaneously (`16`),
/// isolated from [`WEB_PORTAL_MAX_CONCURRENT_CONNS`] so active WebSocket tabs never
/// starve HTTP API requests while preventing unbounded WebSocket/task exhaustion.
pub const WEB_PORTAL_MAX_CONCURRENT_WS: usize = 16;

/// Maximum time allowed to read HTTP request headers (`5` seconds).
pub const WEB_PORTAL_READ_TIMEOUT_SECS: u64 = 5;

/// Maximum accepted HTTP request header section size (`4 KiB`).
pub const MAX_WEB_PORTAL_HTTP_HEADER_BYTES: usize = 4 * 1024;

/// Maximum accepted JSON request body size (`64 KiB`).
pub const MAX_WEB_PORTAL_JSON_BODY_BYTES: usize = 64 * 1024;

/// Maximum accepted file upload body size (`25 MiB`).
pub const MAX_WEB_PORTAL_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

/// Maximum accepted WebSocket client-to-server message size (`64 KiB`).
pub const MAX_WEB_PORTAL_WS_FRAME_BYTES: usize = 64 * 1024;

/// Failed pairing attempts allowed per IP within [`WEB_PORTAL_PAIR_WINDOW_SECS`] before lockout.
pub const WEB_PORTAL_MAX_PAIR_FAILURES: u32 = 5;

/// Failed pairing attempts allowed globally across all IPs within [`WEB_PORTAL_PAIR_WINDOW_SECS`]
/// before triggering a global pairing lockout.
pub const WEB_PORTAL_MAX_GLOBAL_PAIR_FAILURES: usize = 15;

/// Sliding window for failed pairing attempts (`5` minutes).
pub const WEB_PORTAL_PAIR_WINDOW_SECS: u64 = 300;

/// Lockout duration after exceeding [`WEB_PORTAL_MAX_PAIR_FAILURES`] (`5` minutes).
pub const WEB_PORTAL_PAIR_LOCKOUT_SECS: u64 = 300;

/// Maximum live screen stream FPS delivered over WebSocket binary JPEG frames (`15` fps).
pub const WEB_PORTAL_MAX_SCREEN_FPS: u32 = 15;

const TOKEN_RANDOM_BYTES: usize = 16; // 128-bit CSPRNG token -> 32 hex chars
const MAX_TRACKED_THROTTLE_IPS: usize = 256;
const MAX_SESSION_CAP: usize = 32;
const MAX_DEVICE_LABEL_BYTES: usize = 64;
const MAX_TEXT_INPUT_BYTES: usize = 4096;
const MAX_DROP_TEXT_BYTES: usize = 16 * 1024;
const MAX_JSON_DEPTH: usize = 16;
const MAX_JSON_FIELDS: usize = 64;
const MAX_WS_FRAGMENTS: usize = 32;
const MAX_OUTBOUND_JPEG_BYTES: usize = 8 * 1024 * 1024;
const PAIR_FAILURE_DELAY: Duration = Duration::from_millis(150);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const UPLOAD_CHUNK_TIMEOUT: Duration = Duration::from_secs(10);
const UPLOAD_TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const WS_PING_INTERVAL: Duration = Duration::from_secs(30);
const MEDIA_ACTION_MIN_INTERVAL: Duration = Duration::from_millis(80);
const POWER_ACTION_COOLDOWN: Duration = Duration::from_secs(2);
const DEFAULT_SCREEN_WIDTH: u32 = 1280;
const DEFAULT_SCREEN_QUALITY: u8 = 70;
const DEFAULT_SCREEN_FPS: u32 = 12;

const SECURITY_HEADERS: &str = "\
X-Content-Type-Options: nosniff\r\n\
X-Frame-Options: DENY\r\n\
Referrer-Policy: no-referrer\r\n\
Cache-Control: no-store\r\n\
Content-Security-Policy: default-src 'self'; img-src 'self' blob: data:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self' ws: wss:\r\n";

/// Snapshot of host status exposed to authenticated Velox Web browsers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebPortalHostStatus {
    pub host_name: String,
    pub volume_pct: u8,
    pub muted: bool,
    pub now_playing_title: Option<String>,
    pub now_playing_artist: Option<String>,
    pub is_playing: bool,
    pub battery_pct: Option<u8>,
    pub charging: Option<bool>,
}

/// Thread-safe callback bridge connecting [`WebPortalSession`] to the host OS implementation.
pub trait WebPortalHostBridge: Send + Sync + 'static {
    fn host_name(&self) -> String;
    fn capture_screen_jpeg(&self, max_width: u32, quality: u8) -> Option<Vec<u8>>;
    fn inject_mouse_move_norm(&self, x_norm: f32, y_norm: f32);
    fn inject_mouse_delta(&self, dx: i32, dy: i32);
    fn inject_mouse_button(&self, button: u8, down: bool);
    fn inject_mouse_scroll(&self, delta_y: i32);
    fn inject_text(&self, text: &str);
    fn inject_media_action(&self, action: &str);
    fn set_volume_pct(&self, pct: u8);
    fn trigger_power_action(&self, action: &str);
    fn read_clipboard_text(&self) -> Option<String>;
    fn write_clipboard_text(&self, text: &str) -> Result<(), String>;
    fn list_drop_messages(&self) -> Vec<DropEntry>;
    fn send_drop_text(&self, sender_label: &str, text: &str) -> Result<DropEntry, String>;
    fn save_uploaded_file(&self, file_name: &str, bytes: &[u8]) -> Result<String, String>;
    fn read_status_summary(&self) -> WebPortalHostStatus;
}

/// Error returned when configuring or starting a [`WebPortalSession`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebPortalError {
    message: String,
}

impl WebPortalError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for WebPortalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WebPortalError {}

impl From<std::io::Error> for WebPortalError {
    fn from(err: std::io::Error) -> Self {
        Self::new(format!("I/O error: {err}"))
    }
}

impl From<QrError> for WebPortalError {
    fn from(err: QrError) -> Self {
        Self::new(format!("QR encode error: {err}"))
    }
}

/// Cloneable, level-triggered cancellation handle for an active [`WebPortalSession`].
#[derive(Debug, Clone)]
pub struct WebPortalCancelHandle {
    tx: watch::Sender<bool>,
    rx: watch::Receiver<bool>,
}

impl WebPortalCancelHandle {
    fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self { tx, rx }
    }

    /// Signals cancellation to the portal listener and all active sessions (idempotent).
    pub fn cancel(&self) {
        self.tx.send_if_modified(|cancelled| {
            if !*cancelled {
                *cancelled = true;
                true
            } else {
                false
            }
        });
    }

    /// Returns `true` once cancellation has been signaled.
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    /// Waits until cancellation is signaled or the underlying channel closes.
    ///
    /// Returns immediately if already cancelled (zero lost wakeup).
    pub async fn wait_cancelled(&self) {
        let mut rx = self.rx.clone();
        loop {
            if *rx.borrow_and_update() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

/// Active ephemeral LAN HTTP/1.1 + WebSocket Velox Web server.
pub struct WebPortalSession {
    base_url: String,
    pair_url: String,
    pair_code: String,
    qr_code: QrCode,
    local_addr: SocketAddr,
    cancel: WebPortalCancelHandle,
    connected_clients: Arc<AtomicU32>,
    server_task: Option<tokio::task::JoinHandle<()>>,
}

impl WebPortalSession {
    /// Starts Velox Web bound strictly to `lan_ip:0` (rejects `0.0.0.0`) with up to
    /// [`DEFAULT_WEB_PORTAL_MAX_SESSIONS`] concurrent browser sessions.
    pub async fn start(
        lan_ip: Ipv4Addr,
        bridge: Arc<dyn WebPortalHostBridge>,
    ) -> Result<Self, WebPortalError> {
        Self::start_with_options(lan_ip, lan_ip, bridge, DEFAULT_WEB_PORTAL_MAX_SESSIONS).await
    }

    /// Starts Velox Web with explicit bind IP, advertised LAN IP, bridge, and session limit.
    ///
    /// Both `bind_ip` and `advertise_ip` must be private LAN, link-local, or loopback IPv4
    /// addresses (public WAN IPv4 and `0.0.0.0` are rejected fail-closed).
    pub async fn start_with_options(
        bind_ip: Ipv4Addr,
        advertise_ip: Ipv4Addr,
        bridge: Arc<dyn WebPortalHostBridge>,
        max_sessions: usize,
    ) -> Result<Self, WebPortalError> {
        if !is_allowed_lan_ipv4(bind_ip) {
            return Err(WebPortalError::new(
                "bind_ip must be a private LAN, link-local, or loopback IPv4 address (0.0.0.0 and public WAN IPs are disallowed)",
            ));
        }
        if !is_allowed_lan_ipv4(advertise_ip) {
            return Err(WebPortalError::new(
                "advertise_ip must be a private LAN, link-local, or loopback IPv4 address (0.0.0.0 and public WAN IPs are disallowed)",
            ));
        }
        if max_sessions == 0 || max_sessions > MAX_SESSION_CAP {
            return Err(WebPortalError::new(format!(
                "max_sessions must be in 1..={MAX_SESSION_CAP}"
            )));
        }

        let pair_code = generate_pair_code_6()?;
        let listener = TcpListener::bind(SocketAddr::from((bind_ip, 0))).await?;
        let local_addr = listener.local_addr()?;
        let port = local_addr.port();

        let base_url = format!("http://{advertise_ip}:{port}/");
        let pair_url = format!("http://{advertise_ip}:{port}/?code={pair_code}");
        let qr_code = QrCode::encode(pair_url.as_bytes())?;

        let mut allowed_hosts = Vec::with_capacity(4);
        let push_unique_host = |list: &mut Vec<String>, h: String| {
            if !list.iter().any(|existing| existing.eq_ignore_ascii_case(&h)) {
                list.push(h);
            }
        };
        push_unique_host(&mut allowed_hosts, format!("{advertise_ip}:{port}"));
        push_unique_host(&mut allowed_hosts, format!("{bind_ip}:{port}"));
        if bind_ip.is_loopback() {
            push_unique_host(&mut allowed_hosts, format!("localhost:{port}"));
            push_unique_host(&mut allowed_hosts, format!("127.0.0.1:{port}"));
        }

        let cancel = WebPortalCancelHandle::new();
        let connected_clients = Arc::new(AtomicU32::new(0));

        let state = Arc::new(PortalState {
            pair_code: pair_code.clone(),
            allowed_hosts,
            bridge,
            max_sessions,
            cancel: cancel.clone(),
            connected_clients: Arc::clone(&connected_clients),
            sessions: Mutex::new(Vec::new()),
            pair_throttle: Mutex::new(PairThrottleState::default()),
            action_guards: Mutex::new(ActionCooldowns::default()),
            screen_capture_sem: Arc::new(Semaphore::new(1)),
            ws_sem: Arc::new(Semaphore::new(WEB_PORTAL_MAX_CONCURRENT_WS)),
        });

        let server_task = tokio::spawn(run_accept_loop(listener, state));

        Ok(Self {
            base_url,
            pair_url,
            pair_code,
            qr_code,
            local_addr,
            cancel,
            connected_clients,
            server_task: Some(server_task),
        })
    }

    /// Base HTTP URL (`http://<advertise_ip>:<port>/`).
    pub fn base_url(&self) -> String {
        self.base_url.clone()
    }

    /// 1-scan QR pairing URL (`http://<advertise_ip>:<port>/?code=<6-digit>`).
    pub fn pair_url(&self) -> String {
        self.pair_url.clone()
    }

    /// 6-digit CSPRNG pairing code.
    pub fn pair_code(&self) -> &str {
        &self.pair_code
    }

    /// ISO/IEC 18004 QR code encoding [`Self::pair_url`].
    pub fn qr_code(&self) -> &QrCode {
        &self.qr_code
    }

    /// Bound local socket address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Number of currently connected authenticated WebSocket clients.
    pub fn connected_clients(&self) -> u32 {
        self.connected_clients.load(Ordering::Acquire)
    }

    /// Returns a cloneable, level-triggered cancellation handle.
    pub fn cancel_handle(&self) -> WebPortalCancelHandle {
        self.cancel.clone()
    }

    /// Cancels the portal immediately, stopping the listener and disconnecting active browsers.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Cancels the portal and awaits clean shutdown of the accept loop.
    pub async fn shutdown(mut self) {
        self.cancel();
        if let Some(handle) = self.server_task.take() {
            let _ = handle.await;
        }
    }
}

impl Drop for WebPortalSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

// ============================================================================
// Internal Shared State, Auth, Rate Limiting & Session Management
// ============================================================================

struct PortalState {
    pair_code: String,
    allowed_hosts: Vec<String>,
    bridge: Arc<dyn WebPortalHostBridge>,
    max_sessions: usize,
    cancel: WebPortalCancelHandle,
    connected_clients: Arc<AtomicU32>,
    sessions: Mutex<Vec<AuthSession>>,
    pair_throttle: Mutex<PairThrottleState>,
    action_guards: Mutex<ActionCooldowns>,
    screen_capture_sem: Arc<Semaphore>,
    ws_sem: Arc<Semaphore>,
}

#[derive(Default)]
struct PairThrottleState {
    per_ip: HashMap<IpAddr, PairThrottleEntry>,
    global_failures: VecDeque<Instant>,
    global_locked_until: Option<Instant>,
}

#[derive(Default)]
struct ActionCooldowns {
    last_media: Option<Instant>,
    last_power: Option<Instant>,
}

struct AuthSession {
    token: String,
    device_label: String,
    last_seen: Instant,
    revoked_tx: watch::Sender<bool>,
    revoked_rx: watch::Receiver<bool>,
}

#[derive(Clone)]
struct VerifiedSession {
    token: String,
    device_label: String,
    revoked_rx: watch::Receiver<bool>,
}

struct PairThrottleEntry {
    window_start: Instant,
    failures: u32,
    locked_until: Option<Instant>,
}

enum PairCheckResult {
    Success(String, String),
    InvalidCode,
    RateLimited { retry_after_secs: u64 },
    InternalError,
}

impl PortalState {
    fn validate_host<'a>(&self, req: &'a ParsedHttpRequest) -> Option<&'a str> {
        let host = req.header("host")?.trim();
        if host.is_empty() {
            return None;
        }
        if self
            .allowed_hosts
            .iter()
            .any(|allowed| host.eq_ignore_ascii_case(allowed))
        {
            Some(host)
        } else {
            None
        }
    }

    fn try_pair(&self, peer_ip: IpAddr, candidate_code: &str, raw_device: &str) -> PairCheckResult {
        let now = Instant::now();
        let window = Duration::from_secs(WEB_PORTAL_PAIR_WINDOW_SECS);
        let lockout = Duration::from_secs(WEB_PORTAL_PAIR_LOCKOUT_SECS);

        // Hold throttle lock across the ~5ns 6-byte constant-time code check so concurrent
        // attempts cannot race past per-IP or global lockout limits.
        {
            let Ok(mut throttle) = self.pair_throttle.lock() else {
                return PairCheckResult::InternalError;
            };

            // 1. Global brute-force lockout across all source IPs.
            if let Some(until) = throttle.global_locked_until {
                if now < until {
                    let retry_after_secs = until
                        .saturating_duration_since(now)
                        .as_secs()
                        .max(1);
                    return PairCheckResult::RateLimited { retry_after_secs };
                }
                throttle.global_locked_until = None;
                throttle.global_failures.clear();
            }
            while throttle
                .global_failures
                .front()
                .is_some_and(|&ts| now.saturating_duration_since(ts) >= window)
            {
                throttle.global_failures.pop_front();
            }

            // 2. Per-IP brute-force lockout and saturated-lock-table guard.
            if let Some(entry) = throttle.per_ip.get_mut(&peer_ip) {
                if let Some(until) = entry.locked_until {
                    if now < until {
                        let retry_after_secs = until
                            .saturating_duration_since(now)
                            .as_secs()
                            .max(1);
                        return PairCheckResult::RateLimited { retry_after_secs };
                    }
                    entry.locked_until = None;
                    entry.failures = 0;
                    entry.window_start = now;
                }
            } else if throttle.per_ip.len() >= MAX_TRACKED_THROTTLE_IPS {
                prune_pair_throttle(&mut throttle.per_ip, now, window);
                if throttle.per_ip.len() >= MAX_TRACKED_THROTTLE_IPS {
                    let retry_after_secs = min_active_lockout_secs(&throttle.per_ip, now);
                    return PairCheckResult::RateLimited { retry_after_secs };
                }
            }

            // 3. Constant-time comparison on 6-digit pairing code.
            let trimmed_code = candidate_code.trim();
            let matches_code = constant_time_str_eq(trimmed_code, &self.pair_code);
            if !matches_code {
                throttle.global_failures.push_back(now);
                if throttle.global_failures.len() >= WEB_PORTAL_MAX_GLOBAL_PAIR_FAILURES {
                    throttle.global_locked_until = Some(now + lockout);
                }

                if !throttle.per_ip.contains_key(&peer_ip) {
                    prune_pair_throttle(&mut throttle.per_ip, now, window);
                    if throttle.per_ip.len() >= MAX_TRACKED_THROTTLE_IPS {
                        let retry_after_secs = min_active_lockout_secs(&throttle.per_ip, now);
                        return PairCheckResult::RateLimited { retry_after_secs };
                    }
                }
                let entry = throttle.per_ip.entry(peer_ip).or_insert(PairThrottleEntry {
                    window_start: now,
                    failures: 0,
                    locked_until: None,
                });
                if now.saturating_duration_since(entry.window_start) >= window {
                    entry.window_start = now;
                    entry.failures = 0;
                    entry.locked_until = None;
                }
                entry.failures = entry.failures.saturating_add(1);
                if entry.failures >= WEB_PORTAL_MAX_PAIR_FAILURES {
                    entry.locked_until = Some(now + lockout);
                }
                return PairCheckResult::InvalidCode;
            }

            // 4. Pairing succeeded: clear per-IP failure history.
            throttle.per_ip.remove(&peer_ip);
        }

        let Ok(token) = generate_token_hex() else {
            return PairCheckResult::InternalError;
        };
        let device_label = sanitize_device_label(raw_device);
        let (revoked_tx, revoked_rx) = watch::channel(false);

        let Ok(mut sessions) = self.sessions.lock() else {
            return PairCheckResult::InternalError;
        };
        while sessions.len() >= self.max_sessions {
            if let Some((oldest_idx, _)) = sessions
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.last_seen)
            {
                let evicted = sessions.remove(oldest_idx);
                evicted.revoked_tx.send_replace(true);
            } else {
                break;
            }
        }
        sessions.push(AuthSession {
            token: token.clone(),
            device_label: device_label.clone(),
            last_seen: now,
            revoked_tx,
            revoked_rx,
        });

        PairCheckResult::Success(token, device_label)
    }

    /// Constant-time lookup across all active sessions (scans every slot without early exit)
    /// and updates `last_seen` for LRU tracking.
    fn authenticate_token(&self, candidate: &str) -> Option<VerifiedSession> {
        let trimmed = candidate.trim();
        if trimmed.len() != TOKEN_RANDOM_BYTES * 2
            || !trimmed.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let Ok(mut sessions) = self.sessions.lock() else {
            return None;
        };
        let mut matched_idx: Option<usize> = None;
        for (idx, sess) in sessions.iter().enumerate() {
            if constant_time_str_eq(trimmed, &sess.token) {
                matched_idx = Some(idx);
            }
        }
        let idx = matched_idx?;
        let now = Instant::now();
        let sess = sessions.get_mut(idx)?;
        sess.last_seen = now;
        Some(VerifiedSession {
            token: sess.token.clone(),
            device_label: sess.device_label.clone(),
            revoked_rx: sess.revoked_rx.clone(),
        })
    }

    fn touch_session(&self, token: &str) {
        let Ok(mut sessions) = self.sessions.lock() else {
            return;
        };
        let mut matched_idx: Option<usize> = None;
        for (idx, sess) in sessions.iter().enumerate() {
            if constant_time_str_eq(token, &sess.token) {
                matched_idx = Some(idx);
            }
        }
        if let Some(idx) = matched_idx {
            if let Some(sess) = sessions.get_mut(idx) {
                sess.last_seen = Instant::now();
            }
        }
    }

    fn revoke_session(&self, token: &str) -> bool {
        let Ok(mut sessions) = self.sessions.lock() else {
            return false;
        };
        let mut matched_idx: Option<usize> = None;
        for (idx, sess) in sessions.iter().enumerate() {
            if constant_time_str_eq(token, &sess.token) {
                matched_idx = Some(idx);
            }
        }
        if let Some(idx) = matched_idx {
            let removed = sessions.remove(idx);
            removed.revoked_tx.send_replace(true);
            true
        } else {
            false
        }
    }

    fn allow_media_action(&self) -> bool {
        let Ok(mut guards) = self.action_guards.lock() else {
            return false;
        };
        let now = Instant::now();
        if guards
            .last_media
            .is_some_and(|prev| now.saturating_duration_since(prev) < MEDIA_ACTION_MIN_INTERVAL)
        {
            return false;
        }
        guards.last_media = Some(now);
        true
    }

    fn allow_power_action(&self) -> bool {
        let Ok(mut guards) = self.action_guards.lock() else {
            return false;
        };
        let now = Instant::now();
        if guards
            .last_power
            .is_some_and(|prev| now.saturating_duration_since(prev) < POWER_ACTION_COOLDOWN)
        {
            return false;
        }
        guards.last_power = Some(now);
        true
    }
}

fn is_allowed_lan_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || ip.is_loopback()
}

fn min_active_lockout_secs(throttle: &HashMap<IpAddr, PairThrottleEntry>, now: Instant) -> u64 {
    throttle
        .values()
        .filter_map(|entry| entry.locked_until)
        .filter(|&until| until > now)
        .map(|until| until.saturating_duration_since(now).as_secs().max(1))
        .min()
        .unwrap_or(WEB_PORTAL_PAIR_LOCKOUT_SECS)
}

fn prune_pair_throttle(
    throttle: &mut HashMap<IpAddr, PairThrottleEntry>,
    now: Instant,
    window: Duration,
) {
    throttle.retain(|_, entry| {
        let locked = entry.locked_until.is_some_and(|until| now < until);
        let in_window = now.saturating_duration_since(entry.window_start) < window;
        locked || in_window
    });
    // Never evict entries whose active lockout has not expired.
    while throttle.len() >= MAX_TRACKED_THROTTLE_IPS {
        let oldest_unlocked = throttle
            .iter()
            .filter(|(_, entry)| !entry.locked_until.is_some_and(|until| now < until))
            .min_by_key(|(_, entry)| entry.window_start)
            .map(|(ip, _)| *ip);
        if let Some(ip) = oldest_unlocked {
            throttle.remove(&ip);
        } else {
            break;
        }
    }
}

struct ConnectedClientGuard {
    counter: Arc<AtomicU32>,
}

impl ConnectedClientGuard {
    fn new(counter: Arc<AtomicU32>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self { counter }
    }
}

impl Drop for ConnectedClientGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

fn generate_pair_code_6() -> Result<String, WebPortalError> {
    const MODULUS: u32 = 1_000_000;
    const LIMIT: u32 = (u32::MAX / MODULUS) * MODULUS;
    let rng = SystemRandom::new();
    let mut raw = [0u8; 4];
    loop {
        rng.fill(&mut raw)
            .map_err(|_| WebPortalError::new("CSPRNG failure generating pairing code"))?;
        let n = u32::from_be_bytes(raw);
        if n < LIMIT {
            return Ok(format!("{:06}", n % MODULUS));
        }
    }
}

fn generate_token_hex() -> Result<String, WebPortalError> {
    let rng = SystemRandom::new();
    let mut bytes = [0u8; TOKEN_RANDOM_BYTES];
    rng.fill(&mut bytes)
        .map_err(|_| WebPortalError::new("CSPRNG failure generating session token"))?;
    let mut hex = String::with_capacity(TOKEN_RANDOM_BYTES * 2);
    for b in bytes {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn constant_time_str_eq(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

// ============================================================================
// Sanitization Helpers
// ============================================================================

fn is_forbidden_display_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

fn sanitize_device_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_DEVICE_LABEL_BYTES));
    let mut last_space = false;
    for ch in raw.chars() {
        if matches!(ch, '\n' | '\r' | '\t')
            || (!is_forbidden_display_char(ch) && ch.is_whitespace())
        {
            if !out.is_empty() && !last_space {
                if out.len() + 1 > MAX_DEVICE_LABEL_BYTES {
                    break;
                }
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        if is_forbidden_display_char(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_DEVICE_LABEL_BYTES {
            break;
        }
        out.push(ch);
        last_space = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        "Web Browser".to_owned()
    } else {
        out
    }
}

/// Validates and sanitizes an uploaded filename, rejecting path separators, `..`, NUL,
/// control/Bidi/invisible characters, trailing dots/spaces, and reserved Windows device names.
fn sanitize_upload_file_name(raw: &str) -> Result<String, &'static str> {
    if raw.contains('\0') || raw.contains('/') || raw.contains('\\') || raw.contains("..") {
        return Err("file name contains forbidden path characters");
    }
    if raw.chars().any(is_forbidden_display_char) {
        return Err("file name contains forbidden control or bidi characters");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("file name is empty");
    }
    validate_single_name(trimmed).map_err(|_| "file name failed safety validation")
}

// ============================================================================
// TCP Accept Loop & HTTP/1.1 Server
// ============================================================================

async fn run_accept_loop(listener: TcpListener, state: Arc<PortalState>) {
    let sem = Arc::new(Semaphore::new(WEB_PORTAL_MAX_CONCURRENT_CONNS));
    let mut cancel_rx = state.cancel.rx.clone();

    loop {
        if *cancel_rx.borrow_and_update() {
            break;
        }
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow_and_update() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, peer_addr)) = accepted else {
                    break;
                };
                let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let conn_state = Arc::clone(&state);
                tokio::spawn(async move {
                    handle_connection(stream, peer_addr, conn_state, Some(permit)).await;
                });
            }
        }
    }
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    content_length: Option<usize>,
    leftover_body: Vec<u8>,
}

impl ParsedHttpRequest {
    fn header(&self, lower_name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == lower_name)
            .map(|(_, v)| v.as_str())
    }

    fn header_values<'a>(&'a self, lower_name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(k, _)| k == lower_name)
            .map(|(_, v)| v.as_str())
    }

    fn query_param(&self, key: &str) -> Result<Option<String>, &'static str> {
        if self.query.is_empty() {
            return Ok(None);
        }
        let mut found: Option<String> = None;
        for pair in self.query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if k == key {
                if found.is_some() {
                    return Err("duplicate query parameter");
                }
                found = Some(percent_decode_strict(v)?);
            }
        }
        Ok(found)
    }
}

enum HeadReadError {
    TooLarge,
    BadRequest,
    Io,
}

async fn read_http_request_head(stream: &mut TcpStream) -> Result<ParsedHttpRequest, HeadReadError> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() >= MAX_WEB_PORTAL_HTTP_HEADER_BYTES {
            return Err(HeadReadError::TooLarge);
        }
        let remaining = MAX_WEB_PORTAL_HTTP_HEADER_BYTES - buf.len();
        let to_read = remaining.min(tmp.len());
        let n = stream
            .read(&mut tmp[..to_read])
            .await
            .map_err(|_| HeadReadError::Io)?;
        if n == 0 {
            return Err(HeadReadError::Io);
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let head_bytes = &buf[..header_end];
    let leftover_body = buf[header_end + 4..].to_vec();
    let head_str = std::str::from_utf8(head_bytes).map_err(|_| HeadReadError::BadRequest)?;
    let mut lines = head_str.split("\r\n");
    let request_line = lines.next().ok_or(HeadReadError::BadRequest)?;

    let mut parts = request_line.split(' ');
    let method = parts.next().ok_or(HeadReadError::BadRequest)?;
    let target = parts.next().ok_or(HeadReadError::BadRequest)?;
    let version = parts.next().ok_or(HeadReadError::BadRequest)?;
    if parts.next().is_some() || (version != "HTTP/1.1" && version != "HTTP/1.0") {
        return Err(HeadReadError::BadRequest);
    }
    if target.is_empty()
        || !target.starts_with('/')
        || target.contains('\0')
        || target.contains('\\')
        || target.chars().any(char::is_control)
    {
        return Err(HeadReadError::BadRequest);
    }

    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    if raw_path.contains("..") {
        return Err(HeadReadError::BadRequest);
    }

    let mut headers = Vec::new();
    let mut content_length: Option<usize> = None;
    let mut saw_host = false;

    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, val)) = line.split_once(':') else {
            return Err(HeadReadError::BadRequest);
        };
        if name.is_empty() || name.bytes().any(|b| b <= 0x20 || b >= 0x7F) {
            return Err(HeadReadError::BadRequest);
        }
        let lower = name.to_ascii_lowercase();
        let trimmed_val = val.trim();
        if trimmed_val.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(HeadReadError::BadRequest);
        }
        if lower == "host" {
            if saw_host {
                return Err(HeadReadError::BadRequest);
            }
            saw_host = true;
        }
        if lower == "content-length" {
            if content_length.is_some() {
                // Reject duplicate Content-Length (anti request smuggling).
                return Err(HeadReadError::BadRequest);
            }
            if trimmed_val.is_empty() || !trimmed_val.bytes().all(|b| b.is_ascii_digit()) {
                return Err(HeadReadError::BadRequest);
            }
            let parsed = trimmed_val
                .parse::<usize>()
                .map_err(|_| HeadReadError::BadRequest)?;
            content_length = Some(parsed);
        }
        if lower == "transfer-encoding" {
            // Disallow chunked/other transfer encodings to prevent smuggling ambiguity.
            return Err(HeadReadError::BadRequest);
        }
        headers.push((lower, trimmed_val.to_owned()));
    }

    Ok(ParsedHttpRequest {
        method: method.to_owned(),
        path: raw_path.to_owned(),
        query: raw_query.to_owned(),
        headers,
        content_length,
        leftover_body,
    })
}

enum BodyReadError {
    LengthRequired,
    TooLarge,
    TimeoutOrIo,
    Cancelled,
}

async fn read_http_body(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    max_bytes: usize,
    chunk_timeout: Duration,
    total_timeout: Duration,
    cancel: &WebPortalCancelHandle,
) -> Result<Vec<u8>, BodyReadError> {
    let content_len = req.content_length.ok_or(BodyReadError::LengthRequired)?;
    if content_len > max_bytes {
        return Err(BodyReadError::TooLarge);
    }
    if content_len == 0 {
        return Ok(Vec::new());
    }

    let initial_cap = content_len.min(64 * 1024);
    let mut body = Vec::with_capacity(initial_cap);
    let take_from_leftover = req.leftover_body.len().min(content_len);
    body.extend_from_slice(&req.leftover_body[..take_from_leftover]);

    let deadline = tokio::time::Instant::now() + total_timeout;
    let mut chunk = [0u8; 16 * 1024];

    while body.len() < content_len {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(BodyReadError::TimeoutOrIo);
        }
        let step_budget = chunk_timeout.min(deadline.saturating_duration_since(now));
        let want = (content_len - body.len()).min(chunk.len());

        let read_res = tokio::select! {
            biased;
            _ = cancel.wait_cancelled() => return Err(BodyReadError::Cancelled),
            res = tokio::time::timeout(step_budget, stream.read(&mut chunk[..want])) => res,
        };

        let Ok(Ok(n)) = read_res else {
            return Err(BodyReadError::TimeoutOrIo);
        };
        if n == 0 {
            return Err(BodyReadError::TimeoutOrIo);
        }
        body.extend_from_slice(&chunk[..n]);
    }

    Ok(body)
}

fn verify_request_auth(req: &ParsedHttpRequest, state: &PortalState) -> Option<VerifiedSession> {
    let mut token: Option<&str> = None;
    for val in req.header_values("x-velox-token") {
        if token.is_some() {
            return None;
        }
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            token = Some(trimmed);
        }
    }
    state.authenticate_token(token?)
}

fn validate_same_origin(req: &ParsedHttpRequest, validated_host: &str) -> bool {
    let mut origin_iter = req.header_values("origin");
    if let Some(origin) = origin_iter.next() {
        if origin_iter.next().is_some() {
            return false;
        }
        let expected_origin = format!("http://{validated_host}");
        if !origin.trim().eq_ignore_ascii_case(&expected_origin) {
            return false;
        }
    }

    let mut fetch_site_iter = req.header_values("sec-fetch-site");
    if let Some(site) = fetch_site_iter.next() {
        if fetch_site_iter.next().is_some() {
            return false;
        }
        let trimmed = site.trim();
        if !trimmed.eq_ignore_ascii_case("same-origin") && !trimmed.eq_ignore_ascii_case("none") {
            return false;
        }
    }

    true
}

fn has_json_content_type(req: &ParsedHttpRequest) -> bool {
    let mut ct_iter = req.header_values("content-type");
    let Some(ct) = ct_iter.next() else {
        return false;
    };
    if ct_iter.next().is_some() {
        return false;
    }
    let media_type = ct.split(';').next().unwrap_or("").trim();
    media_type.eq_ignore_ascii_case("application/json")
}

async fn handle_connection(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    state: Arc<PortalState>,
    mut http_permit: Option<OwnedSemaphorePermit>,
) {
    let _ = stream.set_nodelay(true);

    let read_res = tokio::select! {
        biased;
        _ = state.cancel.wait_cancelled() => return,
        res = tokio::time::timeout(
            Duration::from_secs(WEB_PORTAL_READ_TIMEOUT_SECS),
            read_http_request_head(&mut stream),
        ) => res,
    };

    let req = match read_res {
        Ok(Ok(r)) => r,
        Ok(Err(HeadReadError::TooLarge)) => {
            let _ = write_json_response(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                &[],
                r#"{"ok":false,"error":"HTTP headers exceed 4 KiB cap"}"#,
            )
            .await;
            let _ = stream.shutdown().await;
            return;
        }
        Ok(Err(HeadReadError::BadRequest)) => {
            let _ = write_json_response(
                &mut stream,
                400,
                "Bad Request",
                &[],
                r#"{"ok":false,"error":"Malformed HTTP request"}"#,
            )
            .await;
            let _ = stream.shutdown().await;
            return;
        }
        Ok(Err(HeadReadError::Io)) | Err(_) => return,
    };

    if state.cancel.is_cancelled() {
        let _ = write_json_response(
            &mut stream,
            503,
            "Service Unavailable",
            &[],
            r#"{"ok":false,"error":"Portal shutting down"}"#,
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    }

    // Validate Host header on EVERY HTTP request to defeat DNS rebinding.
    let Some(validated_host) = state.validate_host(&req) else {
        let _ = write_json_response(
            &mut stream,
            403,
            "Forbidden",
            &[],
            r#"{"ok":false,"error":"Invalid or disallowed Host header"}"#,
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    };

    // Enforce same-origin Origin / Sec-Fetch-Site checks on WS upgrades and all POST /api/* routes.
    let requires_origin_check = (req.method == "GET" && req.path == "/ws")
        || (req.method == "POST" && req.path.starts_with("/api/"));
    if requires_origin_check && !validate_same_origin(&req, validated_host) {
        let _ = write_json_response(
            &mut stream,
            403,
            "Forbidden",
            &[],
            r#"{"ok":false,"error":"Cross-origin request forbidden"}"#,
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => {
            let _ = write_html_response(&mut stream, PORTAL_HTML).await;
        }
        ("GET", "/ws") => {
            handle_ws_upgrade(stream, req, state, http_permit.take()).await;
            return;
        }
        ("POST", "/api/pair") => {
            handle_api_pair(&mut stream, &req, peer_addr.ip(), &state).await;
        }
        ("POST", "/api/logout") => {
            handle_api_logout(&mut stream, &req, &state).await;
        }
        ("GET", "/api/status") => {
            handle_api_status(&mut stream, &req, &state).await;
        }
        ("GET", "/api/clipboard") => {
            handle_api_clipboard_get(&mut stream, &req, &state).await;
        }
        ("POST", "/api/clipboard") => {
            handle_api_clipboard_post(&mut stream, &req, &state).await;
        }
        ("GET", "/api/drop") => {
            handle_api_drop_get(&mut stream, &req, &state).await;
        }
        ("POST", "/api/drop") => {
            handle_api_drop_post(&mut stream, &req, &state).await;
        }
        ("POST", "/api/upload") => {
            handle_api_upload(&mut stream, &req, &state).await;
        }
        ("POST", "/api/media") => {
            handle_api_media(&mut stream, &req, &state).await;
        }
        ("POST", "/api/power") => {
            handle_api_power(&mut stream, &req, &state).await;
        }
        _ => {
            let _ = write_json_response(
                &mut stream,
                404,
                "Not Found",
                &[],
                r#"{"ok":false,"error":"Not found"}"#,
            )
            .await;
        }
    }

    let _ = stream.shutdown().await;
}

// ============================================================================
// REST API Handlers
// ============================================================================

async fn require_auth_or_respond(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &PortalState,
) -> Option<VerifiedSession> {
    if let Some(sess) = verify_request_auth(req, state) {
        Some(sess)
    } else {
        let _ = write_json_response(
            stream,
            401,
            "Unauthorized",
            &[],
            r#"{"ok":false,"error":"Unauthorized"}"#,
        )
        .await;
        None
    }
}

async fn read_json_object_or_respond(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &PortalState,
) -> Option<Vec<(String, JsonVal)>> {
    if !has_json_content_type(req) {
        let _ = write_json_response(
            stream,
            415,
            "Unsupported Media Type",
            &[],
            r#"{"ok":false,"error":"Content-Type must be application/json"}"#,
        )
        .await;
        return None;
    }
    let body = match read_http_body(
        stream,
        req,
        MAX_WEB_PORTAL_JSON_BODY_BYTES,
        Duration::from_secs(WEB_PORTAL_READ_TIMEOUT_SECS),
        Duration::from_secs(WEB_PORTAL_READ_TIMEOUT_SECS),
        &state.cancel,
    )
    .await
    {
        Ok(b) => b,
        Err(BodyReadError::LengthRequired) => {
            let _ = write_json_response(
                stream,
                411,
                "Length Required",
                &[],
                r#"{"ok":false,"error":"Content-Length header required"}"#,
            )
            .await;
            return None;
        }
        Err(BodyReadError::TooLarge) => {
            let _ = write_json_response(
                stream,
                413,
                "Payload Too Large",
                &[],
                r#"{"ok":false,"error":"JSON payload exceeds 64 KiB cap"}"#,
            )
            .await;
            return None;
        }
        Err(BodyReadError::TimeoutOrIo | BodyReadError::Cancelled) => return None,
    };

    let Ok(text) = std::str::from_utf8(&body) else {
        let _ = write_json_response(
            stream,
            400,
            "Bad Request",
            &[],
            r#"{"ok":false,"error":"Body must be valid UTF-8 JSON"}"#,
        )
        .await;
        return None;
    };

    match parse_json_str(text) {
        Ok(JsonVal::Object(fields)) => Some(fields),
        _ => {
            let _ = write_json_response(
                stream,
                400,
                "Bad Request",
                &[],
                r#"{"ok":false,"error":"Expected JSON object"}"#,
            )
            .await;
            None
        }
    }
}

async fn handle_api_pair(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    peer_ip: IpAddr,
    state: &Arc<PortalState>,
) {
    let Some(fields) = read_json_object_or_respond(stream, req, state).await else {
        return;
    };
    let code = json_get_str(&fields, "code").unwrap_or("");
    let device = json_get_str(&fields, "device").unwrap_or("");

    match state.try_pair(peer_ip, code, device) {
        PairCheckResult::Success(token, device_label) => {
            let bridge = Arc::clone(&state.bridge);
            let host_name = tokio::task::spawn_blocking(move || bridge.host_name())
                .await
                .unwrap_or_else(|_| "Velox PC".to_owned());

            let mut json = String::with_capacity(192);
            json.push_str("{\"ok\":true,\"token\":");
            push_json_escaped(&mut json, &token);
            json.push_str(",\"host_name\":");
            push_json_escaped(&mut json, &host_name);
            json.push_str(",\"device\":");
            push_json_escaped(&mut json, &device_label);
            json.push('}');

            let _ = write_json_response(stream, 200, "OK", &[], &json).await;
        }
        PairCheckResult::InvalidCode => {
            // Anti-timing / brute-force slowdown gated on cancellation so shutdown never stalls.
            tokio::select! {
                biased;
                _ = state.cancel.wait_cancelled() => return,
                _ = tokio::time::sleep(PAIR_FAILURE_DELAY) => {}
            }
            let _ = write_json_response(
                stream,
                401,
                "Unauthorized",
                &[],
                r#"{"ok":false,"error":"Invalid pairing code"}"#,
            )
            .await;
        }
        PairCheckResult::RateLimited { retry_after_secs } => {
            let retry_hdr = format!("Retry-After: {retry_after_secs}");
            let json = format!(
                "{{\"ok\":false,\"error\":\"Too many failed attempts\",\"retry_after_secs\":{retry_after_secs}}}"
            );
            let _ = write_json_response(
                stream,
                429,
                "Too Many Requests",
                &[retry_hdr.as_str()],
                &json,
            )
            .await;
        }
        PairCheckResult::InternalError => {
            let _ = write_json_response(
                stream,
                500,
                "Internal Server Error",
                &[],
                r#"{"ok":false,"error":"Internal pairing error"}"#,
            )
            .await;
        }
    }
}

async fn handle_api_logout(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &PortalState,
) {
    let Some(sess) = require_auth_or_respond(stream, req, state).await else {
        return;
    };
    let has_body = req.content_length.unwrap_or(0) > 0 || !req.leftover_body.is_empty();
    if (has_body || req.header("content-type").is_some()) && !has_json_content_type(req) {
        let _ = write_json_response(
            stream,
            415,
            "Unsupported Media Type",
            &[],
            r#"{"ok":false,"error":"Content-Type must be application/json"}"#,
        )
        .await;
        return;
    }
    let _ = state.revoke_session(&sess.token);
    let _ = write_json_response(stream, 200, "OK", &[], r#"{"ok":true}"#).await;
}

async fn handle_api_status(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &Arc<PortalState>,
) {
    if require_auth_or_respond(stream, req, state).await.is_none() {
        return;
    }
    let bridge = Arc::clone(&state.bridge);
    let Ok(status) = tokio::task::spawn_blocking(move || bridge.read_status_summary()).await else {
        let _ = write_json_response(
            stream,
            500,
            "Internal Server Error",
            &[],
            r#"{"ok":false,"error":"Failed to read host status"}"#,
        )
        .await;
        return;
    };
    let json = serialize_status_json(&status, state.connected_clients.load(Ordering::Acquire), None);
    let _ = write_json_response(stream, 200, "OK", &[], &json).await;
}

async fn handle_api_clipboard_get(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &Arc<PortalState>,
) {
    if require_auth_or_respond(stream, req, state).await.is_none() {
        return;
    }
    let bridge = Arc::clone(&state.bridge);
    let Ok(clip) = tokio::task::spawn_blocking(move || bridge.read_clipboard_text()).await else {
        let _ = write_json_response(
            stream,
            500,
            "Internal Server Error",
            &[],
            r#"{"ok":false,"error":"Failed to read clipboard"}"#,
        )
        .await;
        return;
    };
    let mut json = String::with_capacity(64 + clip.as_deref().map_or(0, str::len));
    json.push_str("{\"ok\":true,\"text\":");
    match clip {
        Some(text) => push_json_escaped(&mut json, &text),
        None => json.push_str("null"),
    }
    json.push('}');
    let _ = write_json_response(stream, 200, "OK", &[], &json).await;
}

async fn handle_api_clipboard_post(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &Arc<PortalState>,
) {
    if require_auth_or_respond(stream, req, state).await.is_none() {
        return;
    }
    let Some(fields) = read_json_object_or_respond(stream, req, state).await else {
        return;
    };
    let Some(text) = json_get_str(&fields, "text") else {
        let _ = write_json_response(
            stream,
            400,
            "Bad Request",
            &[],
            r#"{"ok":false,"error":"Missing text field"}"#,
        )
        .await;
        return;
    };
    if text.len() > MAX_WEB_PORTAL_JSON_BODY_BYTES || text.contains('\0') {
        let _ = write_json_response(
            stream,
            400,
            "Bad Request",
            &[],
            r#"{"ok":false,"error":"Clipboard text invalid or too large"}"#,
        )
        .await;
        return;
    }

    let owned = text.to_owned();
    let bridge = Arc::clone(&state.bridge);
    let res = tokio::task::spawn_blocking(move || bridge.write_clipboard_text(&owned)).await;
    match res {
        Ok(Ok(())) => {
            let _ = write_json_response(stream, 200, "OK", &[], r#"{"ok":true}"#).await;
        }
        Ok(Err(msg)) => {
            let json = serialize_error_json(&msg);
            let _ = write_json_response(stream, 400, "Bad Request", &[], &json).await;
        }
        Err(_) => {
            let _ = write_json_response(
                stream,
                500,
                "Internal Server Error",
                &[],
                r#"{"ok":false,"error":"Clipboard write task failed"}"#,
            )
            .await;
        }
    }
}

async fn handle_api_drop_get(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &Arc<PortalState>,
) {
    if require_auth_or_respond(stream, req, state).await.is_none() {
        return;
    }
    let bridge = Arc::clone(&state.bridge);
    let Ok(entries) = tokio::task::spawn_blocking(move || bridge.list_drop_messages()).await else {
        let _ = write_json_response(
            stream,
            500,
            "Internal Server Error",
            &[],
            r#"{"ok":false,"error":"Failed to list drop messages"}"#,
        )
        .await;
        return;
    };
    let mut json = String::with_capacity(64 + entries.len() * 192);
    json.push_str("{\"ok\":true,\"entries\":");
    push_drop_entries_json(&mut json, &entries);
    json.push('}');
    let _ = write_json_response(stream, 200, "OK", &[], &json).await;
}

async fn handle_api_drop_post(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &Arc<PortalState>,
) {
    let Some(sess) = require_auth_or_respond(stream, req, state).await else {
        return;
    };
    let Some(fields) = read_json_object_or_respond(stream, req, state).await else {
        return;
    };
    let Some(text) = json_get_str(&fields, "text") else {
        let _ = write_json_response(
            stream,
            400,
            "Bad Request",
            &[],
            r#"{"ok":false,"error":"Missing text field"}"#,
        )
        .await;
        return;
    };
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DROP_TEXT_BYTES || trimmed.contains('\0') {
        let _ = write_json_response(
            stream,
            400,
            "Bad Request",
            &[],
            r#"{"ok":false,"error":"Drop message must be 1..=16384 bytes without NUL"}"#,
        )
        .await;
        return;
    }

    let sender_label = sess.device_label;
    let payload = trimmed.to_owned();
    let bridge = Arc::clone(&state.bridge);
    let res = tokio::task::spawn_blocking(move || bridge.send_drop_text(&sender_label, &payload))
        .await;

    match res {
        Ok(Ok(entry)) => {
            let mut json = String::with_capacity(256);
            json.push_str("{\"ok\":true,\"entry\":");
            push_drop_entry_json(&mut json, &entry);
            json.push('}');
            let _ = write_json_response(stream, 200, "OK", &[], &json).await;
        }
        Ok(Err(msg)) => {
            let json = serialize_error_json(&msg);
            let _ = write_json_response(stream, 400, "Bad Request", &[], &json).await;
        }
        Err(_) => {
            let _ = write_json_response(
                stream,
                500,
                "Internal Server Error",
                &[],
                r#"{"ok":false,"error":"Drop send task failed"}"#,
            )
            .await;
        }
    }
}

async fn handle_api_upload(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &Arc<PortalState>,
) {
    if require_auth_or_respond(stream, req, state).await.is_none() {
        return;
    }

    // Extract filename from X-Velox-Filename header and/or `?name=` query parameter.
    let hdr_name = match req.header("x-velox-filename") {
        Some(hdr) => match percent_decode_strict(hdr) {
            Ok(decoded) => Some(decoded),
            Err(_) => {
                let _ = write_json_response(
                    stream,
                    400,
                    "Bad Request",
                    &[],
                    r#"{"ok":false,"error":"Invalid percent encoding in X-Velox-Filename"}"#,
                )
                .await;
                return;
            }
        },
        None => None,
    };
    let query_name = match req.query_param("name") {
        Ok(opt) => opt,
        Err(_) => {
            let _ = write_json_response(
                stream,
                400,
                "Bad Request",
                &[],
                r#"{"ok":false,"error":"Invalid ?name= query parameter"}"#,
            )
            .await;
            return;
        }
    };
    let raw_name = match (hdr_name, query_name) {
        (Some(h), Some(q)) if h != q => {
            let _ = write_json_response(
                stream,
                400,
                "Bad Request",
                &[],
                r#"{"ok":false,"error":"Conflicting filename in header and query"}"#,
            )
            .await;
            return;
        }
        (Some(h), _) => h,
        (None, Some(q)) => q,
        (None, None) => {
            let _ = write_json_response(
                stream,
                400,
                "Bad Request",
                &[],
                r#"{"ok":false,"error":"Missing file name (X-Velox-Filename or ?name=)"}"#,
            )
            .await;
            return;
        }
    };

    let clean_name = match sanitize_upload_file_name(&raw_name) {
        Ok(name) => name,
        Err(reason) => {
            let json = serialize_error_json(reason);
            let _ = write_json_response(stream, 400, "Bad Request", &[], &json).await;
            return;
        }
    };

    let bytes = match read_http_body(
        stream,
        req,
        MAX_WEB_PORTAL_UPLOAD_BYTES,
        UPLOAD_CHUNK_TIMEOUT,
        UPLOAD_TOTAL_TIMEOUT,
        &state.cancel,
    )
    .await
    {
        Ok(b) => b,
        Err(BodyReadError::LengthRequired) => {
            let _ = write_json_response(
                stream,
                411,
                "Length Required",
                &[],
                r#"{"ok":false,"error":"Content-Length header required"}"#,
            )
            .await;
            return;
        }
        Err(BodyReadError::TooLarge) => {
            let _ = write_json_response(
                stream,
                413,
                "Payload Too Large",
                &[],
                r#"{"ok":false,"error":"File upload exceeds 25 MiB limit"}"#,
            )
            .await;
            return;
        }
        Err(BodyReadError::TimeoutOrIo | BodyReadError::Cancelled) => return,
    };

    let byte_len = bytes.len();
    let name_for_bridge = clean_name.clone();
    let bridge = Arc::clone(&state.bridge);
    let res = tokio::task::spawn_blocking(move || bridge.save_uploaded_file(&name_for_bridge, &bytes))
        .await;

    match res {
        Ok(Ok(saved_path)) => {
            let mut json = String::with_capacity(128 + clean_name.len() + saved_path.len());
            json.push_str("{\"ok\":true,\"file_name\":");
            push_json_escaped(&mut json, &clean_name);
            json.push_str(",\"saved_path\":");
            push_json_escaped(&mut json, &saved_path);
            let _ = write!(&mut json, ",\"bytes\":{byte_len}}}");
            let _ = write_json_response(stream, 200, "OK", &[], &json).await;
        }
        Ok(Err(msg)) => {
            let json = serialize_error_json(&msg);
            let _ = write_json_response(stream, 400, "Bad Request", &[], &json).await;
        }
        Err(_) => {
            let _ = write_json_response(
                stream,
                500,
                "Internal Server Error",
                &[],
                r#"{"ok":false,"error":"Upload save task failed"}"#,
            )
            .await;
        }
    }
}

async fn handle_api_media(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &Arc<PortalState>,
) {
    if require_auth_or_respond(stream, req, state).await.is_none() {
        return;
    }
    let Some(fields) = read_json_object_or_respond(stream, req, state).await else {
        return;
    };

    if let Some(vol) = json_get_i64(&fields, "volume") {
        let pct = vol.clamp(0, 100) as u8;
        let bridge = Arc::clone(&state.bridge);
        let _ = tokio::task::spawn_blocking(move || bridge.set_volume_pct(pct)).await;
        let _ = write_json_response(stream, 200, "OK", &[], r#"{"ok":true}"#).await;
        return;
    }

    if let Some(action) = json_get_str(&fields, "action") {
        if !matches!(action, "play_pause" | "next" | "prev" | "mute") {
            let _ = write_json_response(
                stream,
                400,
                "Bad Request",
                &[],
                r#"{"ok":false,"error":"Unsupported media action"}"#,
            )
            .await;
            return;
        }
        if !state.allow_media_action() {
            let _ = write_json_response(
                stream,
                429,
                "Too Many Requests",
                &[],
                r#"{"ok":false,"error":"Media action rate limited"}"#,
            )
            .await;
            return;
        }
        let act = action.to_owned();
        let bridge = Arc::clone(&state.bridge);
        let _ = tokio::task::spawn_blocking(move || bridge.inject_media_action(&act)).await;
        let _ = write_json_response(stream, 200, "OK", &[], r#"{"ok":true}"#).await;
        return;
    }

    let _ = write_json_response(
        stream,
        400,
        "Bad Request",
        &[],
        r#"{"ok":false,"error":"Expected action or volume field"}"#,
    )
    .await;
}

async fn handle_api_power(
    stream: &mut TcpStream,
    req: &ParsedHttpRequest,
    state: &Arc<PortalState>,
) {
    if require_auth_or_respond(stream, req, state).await.is_none() {
        return;
    }
    let Some(fields) = read_json_object_or_respond(stream, req, state).await else {
        return;
    };
    let confirmed = json_get_bool(&fields, "confirm").unwrap_or(false);
    let action = json_get_str(&fields, "action").unwrap_or("");
    if !confirmed || !matches!(action, "lock" | "sleep") {
        let _ = write_json_response(
            stream,
            400,
            "Bad Request",
            &[],
            r#"{"ok":false,"error":"Power action requires confirm:true and action lock|sleep"}"#,
        )
        .await;
        return;
    }
    if !state.allow_power_action() {
        let _ = write_json_response(
            stream,
            429,
            "Too Many Requests",
            &[],
            r#"{"ok":false,"error":"Power action cooldown active"}"#,
        )
        .await;
        return;
    }
    let act = action.to_owned();
    let bridge = Arc::clone(&state.bridge);
    let _ = tokio::task::spawn_blocking(move || bridge.trigger_power_action(&act)).await;
    let _ = write_json_response(stream, 200, "OK", &[], r#"{"ok":true}"#).await;
}

// ============================================================================
// RFC 6455 Pure-Rust WebSocket Handshake, Framing & Session Loop
// ============================================================================

/// Computes the RFC 6455 `Sec-WebSocket-Accept` response value for `client_key`.
fn compute_ws_accept_key(client_key: &str) -> String {
    const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    let mut input = String::with_capacity(client_key.len() + WS_GUID.len());
    input.push_str(client_key);
    input.push_str(WS_GUID);
    let hash = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, input.as_bytes());
    base64_encode(hash.as_ref())
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < data.len() {
        let b0 = data[i];
        let b1 = if i + 1 < data.len() { data[i + 1] } else { 0 };
        let b2 = if i + 2 < data.len() { data[i + 2] } else { 0 };
        let triple = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < data.len() {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < data.len() {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn is_valid_ws_client_key(key: &str) -> bool {
    key.len() == 24
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn header_contains_token_ci(value: &str, token: &str) -> bool {
    value
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScreenSubConfig {
    enabled: bool,
    max_width: u32,
    quality: u8,
    fps: u32,
}

impl Default for ScreenSubConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_width: DEFAULT_SCREEN_WIDTH,
            quality: DEFAULT_SCREEN_QUALITY,
            fps: DEFAULT_SCREEN_FPS,
        }
    }
}

enum WsOutMsg {
    Text(String),
    Pong(Vec<u8>),
    Close(u16),
}

async fn handle_ws_upgrade(
    mut stream: TcpStream,
    req: ParsedHttpRequest,
    state: Arc<PortalState>,
    http_permit: Option<OwnedSemaphorePermit>,
) {
    // 1. Authenticate `?token=<sid>` in constant time BEFORE upgrading (blocks CSWSH!).
    let token_opt = match req.query_param("token") {
        Ok(tok) => tok,
        Err(_) => {
            let _ = write_json_response(
                &mut stream,
                401,
                "Unauthorized",
                &[],
                r#"{"ok":false,"error":"Invalid token parameter"}"#,
            )
            .await;
            let _ = stream.shutdown().await;
            return;
        }
    };
    let Some(session) = token_opt.as_deref().and_then(|t| state.authenticate_token(t)) else {
        let _ = write_json_response(
            &mut stream,
            401,
            "Unauthorized",
            &[],
            r#"{"ok":false,"error":"Unauthorized WebSocket token"}"#,
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    };

    // 2. Validate RFC 6455 Upgrade headers.
    let upgrade_ok = req
        .header("upgrade")
        .is_some_and(|v| header_contains_token_ci(v, "websocket"));
    let conn_ok = req
        .header("connection")
        .is_some_and(|v| header_contains_token_ci(v, "upgrade"));
    let version = req.header("sec-websocket-version").unwrap_or("");
    if version != "13" {
        let _ = write_json_response(
            &mut stream,
            426,
            "Upgrade Required",
            &["Sec-WebSocket-Version: 13"],
            r#"{"ok":false,"error":"WebSocket version 13 required"}"#,
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    }
    let Some(ws_key) = req
        .header("sec-websocket-key")
        .filter(|k| is_valid_ws_client_key(k))
    else {
        let _ = write_json_response(
            &mut stream,
            400,
            "Bad Request",
            &[],
            r#"{"ok":false,"error":"Missing or invalid Sec-WebSocket-Key"}"#,
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    };
    if !upgrade_ok || !conn_ok {
        let _ = write_json_response(
            &mut stream,
            400,
            "Bad Request",
            &[],
            r#"{"ok":false,"error":"Missing Upgrade/Connection WebSocket headers"}"#,
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    }

    // Acquire dedicated WebSocket concurrency slot BEFORE sending 101 Switching Protocols
    // so a single valid token cannot spawn unbounded live WS tasks / blocking pool pressure.
    let Ok(_ws_permit) = Arc::clone(&state.ws_sem).try_acquire_owned() else {
        let _ = write_json_response(
            &mut stream,
            429,
            "Too Many Requests",
            &[],
            r#"{"ok":false,"error":"Too many active WebSocket connections"}"#,
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    };

    let accept_key = compute_ws_accept_key(ws_key);
    let handshake = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept_key}\r\n\r\n"
    );
    if write_all_timed(&mut stream, handshake.as_bytes()).await.is_err() {
        return;
    }

    // Release HTTP connection semaphore permit immediately after 101 Switching Protocols succeeds
    // so long-lived WebSocket tabs never starve HTTP requests (WS concurrency is bounded by `ws_sem`).
    drop(http_permit);

    // 3. Connected! Track active client count with RAII guard and split read/write cleanly.
    let _client_guard = ConnectedClientGuard::new(Arc::clone(&state.connected_clients));
    let (read_half, write_half) = stream.into_split();

    let (out_tx, out_rx) = mpsc::channel::<WsOutMsg>(32);
    let (screen_tx, screen_rx) = watch::channel(ScreenSubConfig::default());
    let (conn_cancel_tx, conn_cancel_rx) = watch::channel(false);

    // Send initial host status snapshot immediately on connect.
    {
        let bridge = Arc::clone(&state.bridge);
        let clients = state.connected_clients.load(Ordering::Acquire);
        if let Ok(status) = tokio::task::spawn_blocking(move || bridge.read_status_summary()).await
        {
            let msg = serialize_status_json(&status, clients, Some("status"));
            let _ = out_tx.try_send(WsOutMsg::Text(msg));
        }
    }

    let writer_handle = tokio::spawn(run_ws_writer_loop(
        write_half,
        out_rx,
        screen_rx,
        session.revoked_rx.clone(),
        conn_cancel_tx.clone(),
        conn_cancel_rx.clone(),
        Arc::clone(&state),
    ));

    run_ws_reader_loop(
        read_half,
        req.leftover_body,
        out_tx,
        screen_tx,
        session,
        conn_cancel_tx,
        conn_cancel_rx,
        Arc::clone(&state),
    )
    .await;

    let _ = writer_handle.await;
}

struct PrefixedReader<R> {
    prefix: Vec<u8>,
    prefix_pos: usize,
    inner: R,
}

impl<R: AsyncRead + Unpin> PrefixedReader<R> {
    fn new(prefix: Vec<u8>, inner: R) -> Self {
        Self {
            prefix,
            prefix_pos: 0,
            inner,
        }
    }

    async fn read_exact_bytes(&mut self, mut dst: &mut [u8]) -> std::io::Result<()> {
        if self.prefix_pos < self.prefix.len() {
            let avail = self.prefix.len() - self.prefix_pos;
            let take = avail.min(dst.len());
            dst[..take].copy_from_slice(&self.prefix[self.prefix_pos..self.prefix_pos + take]);
            self.prefix_pos += take;
            dst = &mut dst[take..];
            if self.prefix_pos == self.prefix.len() {
                self.prefix.clear();
                self.prefix_pos = 0;
            }
        }
        if !dst.is_empty() {
            self.inner.read_exact(dst).await?;
        }
        Ok(())
    }
}

enum WsFrame {
    Text(String),
    Binary,
    Ping(Vec<u8>),
    Pong,
    Close,
}

enum WsReadError {
    ProtocolError,
    MessageTooBig,
    InvalidUtf8,
    Io,
}

struct WsFragmentBuffer {
    opcode: u8,
    payload: Vec<u8>,
    frame_count: usize,
}

async fn read_ws_message<R: AsyncRead + Unpin>(
    reader: &mut PrefixedReader<R>,
    frag_buf: &mut Option<WsFragmentBuffer>,
) -> Result<WsFrame, WsReadError> {
    loop {
        let mut hdr = [0u8; 2];
        reader
            .read_exact_bytes(&mut hdr)
            .await
            .map_err(|_| WsReadError::Io)?;

        let fin = (hdr[0] & 0x80) != 0;
        let rsv = hdr[0] & 0x70;
        let opcode = hdr[0] & 0x0F;
        let masked = (hdr[1] & 0x80) != 0;
        let len7 = hdr[1] & 0x7F;

        if rsv != 0 || !masked {
            return Err(WsReadError::ProtocolError);
        }

        let is_control = opcode >= 0x8;
        if is_control && (!fin || len7 > 125) {
            return Err(WsReadError::ProtocolError);
        }

        let payload_len: usize = match len7 {
            0..=125 => usize::from(len7),
            126 => {
                let mut ext = [0u8; 2];
                reader
                    .read_exact_bytes(&mut ext)
                    .await
                    .map_err(|_| WsReadError::Io)?;
                usize::from(u16::from_be_bytes(ext))
            }
            127 => {
                let mut ext = [0u8; 8];
                reader
                    .read_exact_bytes(&mut ext)
                    .await
                    .map_err(|_| WsReadError::Io)?;
                let len64 = u64::from_be_bytes(ext);
                if (len64 >> 63) != 0 {
                    return Err(WsReadError::ProtocolError);
                }
                if len64 > MAX_WEB_PORTAL_WS_FRAME_BYTES as u64 {
                    return Err(WsReadError::MessageTooBig);
                }
                len64 as usize
            }
            _ => return Err(WsReadError::ProtocolError),
        };

        if payload_len > MAX_WEB_PORTAL_WS_FRAME_BYTES {
            return Err(WsReadError::MessageTooBig);
        }

        let mut mask_key = [0u8; 4];
        reader
            .read_exact_bytes(&mut mask_key)
            .await
            .map_err(|_| WsReadError::Io)?;

        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            reader
                .read_exact_bytes(&mut payload)
                .await
                .map_err(|_| WsReadError::Io)?;
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask_key[i & 3];
            }
        }

        match opcode {
            0x8 => return Ok(WsFrame::Close),
            0x9 => return Ok(WsFrame::Ping(payload)),
            0xA => return Ok(WsFrame::Pong),
            0x1 | 0x2 => {
                if frag_buf.is_some() {
                    return Err(WsReadError::ProtocolError);
                }
                if fin {
                    if opcode == 0x1 {
                        let text =
                            String::from_utf8(payload).map_err(|_| WsReadError::InvalidUtf8)?;
                        return Ok(WsFrame::Text(text));
                    }
                    return Ok(WsFrame::Binary);
                }
                *frag_buf = Some(WsFragmentBuffer {
                    opcode,
                    payload,
                    frame_count: 1,
                });
            }
            0x0 => {
                let Some(frag) = frag_buf.as_mut() else {
                    return Err(WsReadError::ProtocolError);
                };
                frag.frame_count += 1;
                if frag.frame_count > MAX_WS_FRAGMENTS {
                    *frag_buf = None;
                    return Err(WsReadError::MessageTooBig);
                }
                if frag.payload.len().saturating_add(payload.len()) > MAX_WEB_PORTAL_WS_FRAME_BYTES
                {
                    *frag_buf = None;
                    return Err(WsReadError::MessageTooBig);
                }
                frag.payload.extend_from_slice(&payload);
                if fin {
                    let op = frag.opcode;
                    let assembled = std::mem::take(&mut frag.payload);
                    *frag_buf = None;
                    if op == 0x1 {
                        let text =
                            String::from_utf8(assembled).map_err(|_| WsReadError::InvalidUtf8)?;
                        return Ok(WsFrame::Text(text));
                    }
                    return Ok(WsFrame::Binary);
                }
            }
            _ => return Err(WsReadError::ProtocolError),
        }
    }
}

async fn write_ws_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut header = [0u8; 10];
    header[0] = 0x80 | (opcode & 0x0F);
    let header_len = if payload.len() <= 125 {
        header[1] = payload.len() as u8;
        2
    } else if payload.len() <= usize::from(u16::MAX) {
        header[1] = 126;
        header[2..4].copy_from_slice(&(payload.len() as u16).to_be_bytes());
        4
    } else {
        header[1] = 127;
        header[2..10].copy_from_slice(&(payload.len() as u64).to_be_bytes());
        10
    };

    match tokio::time::timeout(WRITE_TIMEOUT, async {
        writer.write_all(&header[..header_len]).await?;
        if !payload.is_empty() {
            writer.write_all(payload).await?;
        }
        Ok::<(), std::io::Error>(())
    })
    .await
    {
        Ok(res) => res,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "WebSocket write timed out",
        )),
    }
}

/// RAII guard tracking mouse buttons pressed by a WebSocket session (`bit = 1 << btn`,
/// `btn in 0..=2`) so no button is ever left stuck down on disconnect, error, or cancellation.
struct PressedButtonsGuard {
    mask: u8,
    bridge: Arc<dyn WebPortalHostBridge>,
}

impl PressedButtonsGuard {
    fn new(bridge: Arc<dyn WebPortalHostBridge>) -> Self {
        Self { mask: 0, bridge }
    }

    fn set(&mut self, btn: u8, down: bool) {
        let bit = 1u8 << btn;
        if down {
            self.mask |= bit;
        } else {
            self.mask &= !bit;
        }
    }

    fn release_all(&mut self) {
        for b in 0..=2u8 {
            let bit = 1u8 << b;
            if (self.mask & bit) != 0 {
                self.mask &= !bit;
                self.bridge.inject_mouse_button(b, false);
            }
        }
    }
}

impl Drop for PressedButtonsGuard {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_ws_reader_loop(
    read_half: OwnedReadHalf,
    leftover: Vec<u8>,
    out_tx: mpsc::Sender<WsOutMsg>,
    screen_tx: watch::Sender<ScreenSubConfig>,
    session: VerifiedSession,
    conn_cancel_tx: watch::Sender<bool>,
    mut conn_cancel_rx: watch::Receiver<bool>,
    state: Arc<PortalState>,
) {
    let mut reader = PrefixedReader::new(leftover, read_half);
    let mut frag_buf: Option<WsFragmentBuffer> = None;
    let mut revoked_rx = session.revoked_rx.clone();
    let mut last_touch = Instant::now();
    let mut pressed_buttons = PressedButtonsGuard::new(Arc::clone(&state.bridge));

    let mut immediate_abort = false;

    loop {
        if state.cancel.is_cancelled()
            || *revoked_rx.borrow_and_update()
            || *conn_cancel_rx.borrow_and_update()
        {
            immediate_abort = true;
            break;
        }

        let frame_res = tokio::select! {
            biased;
            _ = state.cancel.wait_cancelled() => {
                immediate_abort = true;
                break;
            }
            changed = revoked_rx.changed() => {
                if changed.is_err() || *revoked_rx.borrow_and_update() {
                    immediate_abort = true;
                    break;
                }
                continue;
            }
            changed = conn_cancel_rx.changed() => {
                if changed.is_err() || *conn_cancel_rx.borrow_and_update() {
                    immediate_abort = true;
                    break;
                }
                continue;
            }
            res = tokio::time::timeout(WS_IDLE_TIMEOUT, read_ws_message(&mut reader, &mut frag_buf)) => res,
        };

        let frame = match frame_res {
            Ok(Ok(f)) => f,
            Ok(Err(WsReadError::ProtocolError)) => {
                let _ = out_tx.try_send(WsOutMsg::Close(1002));
                break;
            }
            Ok(Err(WsReadError::InvalidUtf8)) => {
                let _ = out_tx.try_send(WsOutMsg::Close(1007));
                break;
            }
            Ok(Err(WsReadError::MessageTooBig)) => {
                let _ = out_tx.try_send(WsOutMsg::Close(1009));
                break;
            }
            Ok(Err(WsReadError::Io)) | Err(_) => {
                immediate_abort = true;
                break;
            }
        };

        // Keep session LRU timestamp fresh without locking on every mouse delta.
        let now = Instant::now();
        if now.saturating_duration_since(last_touch) >= Duration::from_secs(5) {
            state.touch_session(&session.token);
            last_touch = now;
        }

        match frame {
            WsFrame::Text(text) => {
                handle_ws_text_command(
                    &text,
                    &session,
                    &screen_tx,
                    &out_tx,
                    &state,
                    &mut pressed_buttons,
                )
                .await;
            }
            WsFrame::Binary | WsFrame::Pong => {}
            WsFrame::Ping(payload) => {
                let _ = out_tx.try_send(WsOutMsg::Pong(payload));
            }
            WsFrame::Close => {
                let _ = out_tx.try_send(WsOutMsg::Close(1000));
                break;
            }
        }
    }

    // Release any mouse buttons still held down when the WebSocket loop exits.
    pressed_buttons.release_all();

    // Stop screen streaming immediately. Dropping `out_tx` lets the writer flush any queued
    // RFC 6455 Close frame before exiting; only set `conn_cancel_tx` on hard abort / dead socket.
    screen_tx.send_modify(|cfg| cfg.enabled = false);
    drop(out_tx);
    if immediate_abort {
        conn_cancel_tx.send_replace(true);
    }
}

async fn handle_ws_text_command(
    text: &str,
    session: &VerifiedSession,
    screen_tx: &watch::Sender<ScreenSubConfig>,
    out_tx: &mpsc::Sender<WsOutMsg>,
    state: &Arc<PortalState>,
    pressed_buttons: &mut PressedButtonsGuard,
) {
    let Ok(JsonVal::Object(fields)) = parse_json_str(text) else {
        return;
    };
    let Some(cmd) = json_get_str(&fields, "t") else {
        return;
    };

    match cmd {
        "move" => {
            if let (Some(x), Some(y)) = (json_get_f64(&fields, "x"), json_get_f64(&fields, "y")) {
                if x.is_finite() && y.is_finite() {
                    let xn = (x as f32).clamp(0.0, 1.0);
                    let yn = (y as f32).clamp(0.0, 1.0);
                    state.bridge.inject_mouse_move_norm(xn, yn);
                }
            }
        }
        "delta" => {
            if let (Some(dx), Some(dy)) =
                (json_get_i64(&fields, "dx"), json_get_i64(&fields, "dy"))
            {
                let cx = dx.clamp(-2000, 2000) as i32;
                let cy = dy.clamp(-2000, 2000) as i32;
                if cx != 0 || cy != 0 {
                    state.bridge.inject_mouse_delta(cx, cy);
                }
            }
        }
        "btn" => {
            if let (Some(b), Some(down)) =
                (json_get_i64(&fields, "b"), json_get_bool(&fields, "down"))
            {
                if (0..=2).contains(&b) {
                    let btn = b as u8;
                    pressed_buttons.set(btn, down);
                    state.bridge.inject_mouse_button(btn, down);
                }
            }
        }
        "click" => {
            if let Some(b) = json_get_i64(&fields, "b") {
                if (0..=2).contains(&b) {
                    let btn = b as u8;
                    pressed_buttons.set(btn, false);
                    state.bridge.inject_mouse_button(btn, true);
                    state.bridge.inject_mouse_button(btn, false);
                }
            }
        }
        "scroll" => {
            if let Some(dy) = json_get_i64(&fields, "dy") {
                let cdy = dy.clamp(-2400, 2400) as i32;
                if cdy != 0 {
                    state.bridge.inject_mouse_scroll(cdy);
                }
            }
        }
        "text" => {
            if let Some(s) = json_get_str(&fields, "s") {
                if !s.is_empty() && s.len() <= MAX_TEXT_INPUT_BYTES && !s.contains('\0') {
                    let owned = s.to_owned();
                    let bridge = Arc::clone(&state.bridge);
                    let _ = tokio::task::spawn_blocking(move || bridge.inject_text(&owned)).await;
                }
            }
        }
        "media" => {
            if let Some(action) = json_get_str(&fields, "a") {
                if matches!(action, "play_pause" | "next" | "prev" | "mute")
                    && state.allow_media_action()
                {
                    let act = action.to_owned();
                    let bridge = Arc::clone(&state.bridge);
                    let _ =
                        tokio::task::spawn_blocking(move || bridge.inject_media_action(&act)).await;
                    let bridge2 = Arc::clone(&state.bridge);
                    let clients = state.connected_clients.load(Ordering::Acquire);
                    if let Ok(status) =
                        tokio::task::spawn_blocking(move || bridge2.read_status_summary()).await
                    {
                        let msg = serialize_status_json(&status, clients, Some("status"));
                        let _ = out_tx.try_send(WsOutMsg::Text(msg));
                    }
                }
            }
        }
        "vol" => {
            if let Some(v) = json_get_i64(&fields, "v") {
                let pct = v.clamp(0, 100) as u8;
                let bridge = Arc::clone(&state.bridge);
                let _ = tokio::task::spawn_blocking(move || bridge.set_volume_pct(pct)).await;
            }
        }
        "power" => {
            let confirmed = json_get_bool(&fields, "confirm").unwrap_or(false);
            if confirmed {
                if let Some(action) = json_get_str(&fields, "a") {
                    if matches!(action, "lock" | "sleep") && state.allow_power_action() {
                        let act = action.to_owned();
                        let bridge = Arc::clone(&state.bridge);
                        let _ = tokio::task::spawn_blocking(move || {
                            bridge.trigger_power_action(&act);
                        })
                        .await;
                    }
                }
            }
        }
        "screen" => {
            let on = json_get_bool(&fields, "on").unwrap_or(false);
            let w = json_get_i64(&fields, "w")
                .map(|v| v.clamp(320, 1920) as u32)
                .unwrap_or(DEFAULT_SCREEN_WIDTH);
            let q = json_get_i64(&fields, "q")
                .map(|v| v.clamp(30, 90) as u8)
                .unwrap_or(DEFAULT_SCREEN_QUALITY);
            let fps = json_get_i64(&fields, "fps")
                .map(|v| v.clamp(1, i64::from(WEB_PORTAL_MAX_SCREEN_FPS)) as u32)
                .unwrap_or(DEFAULT_SCREEN_FPS);
            screen_tx.send_replace(ScreenSubConfig {
                enabled: on,
                max_width: w,
                quality: q,
                fps,
            });
        }
        "status" => {
            let bridge = Arc::clone(&state.bridge);
            let clients = state.connected_clients.load(Ordering::Acquire);
            if let Ok(status) =
                tokio::task::spawn_blocking(move || bridge.read_status_summary()).await
            {
                let msg = serialize_status_json(&status, clients, Some("status"));
                let _ = out_tx.try_send(WsOutMsg::Text(msg));
            }
        }
        "clip_get" => {
            let bridge = Arc::clone(&state.bridge);
            if let Ok(clip) =
                tokio::task::spawn_blocking(move || bridge.read_clipboard_text()).await
            {
                let mut msg = String::with_capacity(48 + clip.as_deref().map_or(0, str::len));
                msg.push_str("{\"t\":\"clip\",\"text\":");
                match clip {
                    Some(t) => push_json_escaped(&mut msg, &t),
                    None => msg.push_str("null"),
                }
                msg.push('}');
                let _ = out_tx.try_send(WsOutMsg::Text(msg));
            }
        }
        "clip_set" => {
            if let Some(clip) = json_get_str(&fields, "text") {
                if clip.len() <= MAX_WEB_PORTAL_JSON_BODY_BYTES && !clip.contains('\0') {
                    let owned = clip.to_owned();
                    let bridge = Arc::clone(&state.bridge);
                    let ok =
                        tokio::task::spawn_blocking(move || bridge.write_clipboard_text(&owned))
                            .await
                            .is_ok_and(|r| r.is_ok());
                    let _ = out_tx.try_send(WsOutMsg::Text(format!(
                        "{{\"t\":\"clip_ok\",\"ok\":{ok}}}"
                    )));
                }
            }
        }
        "drop_list" => {
            let bridge = Arc::clone(&state.bridge);
            if let Ok(entries) =
                tokio::task::spawn_blocking(move || bridge.list_drop_messages()).await
            {
                let mut msg = String::with_capacity(64 + entries.len() * 192);
                msg.push_str("{\"t\":\"drop_list\",\"entries\":");
                push_drop_entries_json(&mut msg, &entries);
                msg.push('}');
                let _ = out_tx.try_send(WsOutMsg::Text(msg));
            }
        }
        "drop_send" => {
            if let Some(raw) = json_get_str(&fields, "text") {
                let trimmed = raw.trim();
                if !trimmed.is_empty()
                    && trimmed.len() <= MAX_DROP_TEXT_BYTES
                    && !trimmed.contains('\0')
                {
                    let sender = session.device_label.clone();
                    let payload = trimmed.to_owned();
                    let bridge = Arc::clone(&state.bridge);
                    if let Ok(Ok(entry)) = tokio::task::spawn_blocking(move || {
                        bridge.send_drop_text(&sender, &payload)
                    })
                    .await
                    {
                        let mut msg = String::with_capacity(256);
                        msg.push_str("{\"t\":\"drop_sent\",\"ok\":true,\"entry\":");
                        push_drop_entry_json(&mut msg, &entry);
                        msg.push('}');
                        let _ = out_tx.try_send(WsOutMsg::Text(msg));
                    }
                }
            }
        }
        "ping" => {
            let _ = out_tx.try_send(WsOutMsg::Text(r#"{"t":"pong"}"#.to_owned()));
        }
        _ => {}
    }
}

async fn run_ws_writer_loop(
    mut write_half: OwnedWriteHalf,
    mut out_rx: mpsc::Receiver<WsOutMsg>,
    mut screen_rx: watch::Receiver<ScreenSubConfig>,
    mut revoked_rx: watch::Receiver<bool>,
    conn_cancel_tx: watch::Sender<bool>,
    mut conn_cancel_rx: watch::Receiver<bool>,
    state: Arc<PortalState>,
) {
    let mut screen_cfg = *screen_rx.borrow_and_update();
    let mut screen_open = true;
    let mut next_frame_at = tokio::time::Instant::now();
    let mut next_ping_at = tokio::time::Instant::now() + WS_PING_INTERVAL;

    loop {
        if state.cancel.is_cancelled() {
            let _ = write_ws_frame(&mut write_half, 0x8, &1001u16.to_be_bytes()).await;
            break;
        }
        if *revoked_rx.borrow_and_update() {
            let _ = write_ws_frame(&mut write_half, 0x8, &1008u16.to_be_bytes()).await;
            break;
        }
        if *conn_cancel_rx.borrow_and_update() {
            break;
        }

        tokio::select! {
            biased;
            _ = state.cancel.wait_cancelled() => {
                let _ = write_ws_frame(&mut write_half, 0x8, &1001u16.to_be_bytes()).await;
                break;
            }
            changed = revoked_rx.changed() => {
                if changed.is_err() || *revoked_rx.borrow_and_update() {
                    let _ = write_ws_frame(&mut write_half, 0x8, &1008u16.to_be_bytes()).await;
                    break;
                }
            }
            changed = conn_cancel_rx.changed() => {
                if changed.is_err() || *conn_cancel_rx.borrow_and_update() {
                    break;
                }
            }
            changed = screen_rx.changed(), if screen_open => {
                if changed.is_err() {
                    screen_cfg.enabled = false;
                    screen_open = false;
                } else {
                    let prev_enabled = screen_cfg.enabled;
                    screen_cfg = *screen_rx.borrow_and_update();
                    if screen_cfg.enabled && !prev_enabled {
                        // Deliver first frame immediately upon subscribing to Screen tab.
                        next_frame_at = tokio::time::Instant::now();
                    }
                }
            }
            maybe_msg = out_rx.recv() => {
                let Some(msg) = maybe_msg else {
                    break;
                };
                let write_res = match msg {
                    WsOutMsg::Text(text) => write_ws_frame(&mut write_half, 0x1, text.as_bytes()).await,
                    WsOutMsg::Pong(payload) => write_ws_frame(&mut write_half, 0xA, &payload).await,
                    WsOutMsg::Close(code) => {
                        let _ = write_ws_frame(&mut write_half, 0x8, &code.to_be_bytes()).await;
                        break;
                    }
                };
                if write_res.is_err() {
                    break;
                }
            }
            _ = tokio::time::sleep_until(next_frame_at), if screen_cfg.enabled => {
                let fps = screen_cfg.fps.clamp(1, WEB_PORTAL_MAX_SCREEN_FPS);
                let interval = Duration::from_millis((1000 / u64::from(fps)).max(67));

                let permit = tokio::select! {
                    biased;
                    _ = state.cancel.wait_cancelled() => break,
                    p = Arc::clone(&state.screen_capture_sem).acquire_owned() => match p {
                        Ok(guard) => guard,
                        Err(_) => break,
                    },
                };

                let bridge = Arc::clone(&state.bridge);
                let max_w = screen_cfg.max_width;
                let quality = screen_cfg.quality;
                let capture_res = tokio::select! {
                    biased;
                    _ = state.cancel.wait_cancelled() => {
                        drop(permit);
                        break;
                    }
                    res = tokio::task::spawn_blocking(move || bridge.capture_screen_jpeg(max_w, quality)) => res,
                };
                drop(permit);

                // Re-check latest subscription state before transmitting frame.
                screen_cfg = *screen_rx.borrow_and_update();
                if screen_cfg.enabled {
                    if let Ok(Some(jpeg)) = capture_res {
                        if !jpeg.is_empty() && jpeg.len() <= MAX_OUTBOUND_JPEG_BYTES
                            && write_ws_frame(&mut write_half, 0x2, &jpeg).await.is_err()
                        {
                            break;
                        }
                    }
                    next_frame_at = tokio::time::Instant::now() + interval;
                }
            }
            _ = tokio::time::sleep_until(next_ping_at) => {
                if write_ws_frame(&mut write_half, 0x9, b"vx").await.is_err() {
                    break;
                }
                next_ping_at = tokio::time::Instant::now() + WS_PING_INTERVAL;
            }
        }
    }

    conn_cancel_tx.send_replace(true);
    let _ = write_half.shutdown().await;
}

// ============================================================================
// HTTP Response Writers & Percent Decoding
// ============================================================================

async fn write_all_timed(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    match tokio::time::timeout(WRITE_TIMEOUT, stream.write_all(data)).await {
        Ok(res) => res,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "HTTP write timed out",
        )),
    }
}

async fn write_html_response(stream: &mut TcpStream, html: &str) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         {SECURITY_HEADERS}\
         Connection: close\r\n\r\n",
        html.len()
    );
    write_all_timed(stream, header.as_bytes()).await?;
    write_all_timed(stream, html.as_bytes()).await
}

async fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    extra_headers: &[&str],
    body: &str,
) -> std::io::Result<()> {
    let mut header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         {SECURITY_HEADERS}",
        body.len()
    );
    for h in extra_headers {
        header.push_str(h);
        header.push_str("\r\n");
    }
    header.push_str("Connection: close\r\n\r\n");
    write_all_timed(stream, header.as_bytes()).await?;
    write_all_timed(stream, body.as_bytes()).await
}

fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_strict(input: &str) -> Result<String, &'static str> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("truncated percent escape");
            }
            let hi = decode_hex_nibble(bytes[i + 1]).ok_or("invalid percent escape")?;
            let lo = decode_hex_nibble(bytes[i + 2]).ok_or("invalid percent escape")?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8 in percent-encoded string")
}

// ============================================================================
// Zero-Dependency RFC 8259 JSON Parser & Serializer
// ============================================================================

fn push_json_escaped(out: &mut String, input: &str) {
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn serialize_error_json(msg: &str) -> String {
    let mut out = String::with_capacity(32 + msg.len());
    out.push_str("{\"ok\":false,\"error\":");
    push_json_escaped(&mut out, msg);
    out.push('}');
    out
}

fn serialize_status_json(
    status: &WebPortalHostStatus,
    connected_clients: u32,
    ws_type: Option<&str>,
) -> String {
    let mut out = String::with_capacity(256);
    out.push('{');
    if let Some(t) = ws_type {
        out.push_str("\"t\":");
        push_json_escaped(&mut out, t);
        out.push(',');
    } else {
        out.push_str("\"ok\":true,");
    }
    out.push_str("\"host_name\":");
    push_json_escaped(&mut out, &status.host_name);
    let _ = write!(
        &mut out,
        ",\"volume_pct\":{},\"muted\":{},\"is_playing\":{},\"connected_clients\":{}",
        status.volume_pct.min(100),
        status.muted,
        status.is_playing,
        connected_clients
    );
    out.push_str(",\"now_playing_title\":");
    match status.now_playing_title.as_deref() {
        Some(t) => push_json_escaped(&mut out, t),
        None => out.push_str("null"),
    }
    out.push_str(",\"now_playing_artist\":");
    match status.now_playing_artist.as_deref() {
        Some(a) => push_json_escaped(&mut out, a),
        None => out.push_str("null"),
    }
    out.push_str(",\"battery_pct\":");
    match status.battery_pct {
        Some(pct) => {
            let _ = write!(&mut out, "{}", pct.min(100));
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"charging\":");
    match status.charging {
        Some(chg) => {
            let _ = write!(&mut out, "{chg}");
        }
        None => out.push_str("null"),
    }
    out.push('}');
    out
}

fn push_drop_entry_json(out: &mut String, entry: &DropEntry) {
    out.push_str("{\"message_id\":");
    push_json_escaped(out, &entry.message_id);
    out.push_str(",\"sender_device\":");
    push_json_escaped(out, &entry.sender_device);
    out.push_str(",\"target_device\":");
    match entry.target_device.as_deref() {
        Some(t) => push_json_escaped(out, t),
        None => out.push_str("null"),
    }
    out.push_str(",\"kind\":");
    push_json_escaped(out, entry.kind.as_str());
    out.push_str(",\"text\":");
    push_json_escaped(out, &entry.text);
    out.push_str(",\"file_name\":");
    match entry.file_name.as_deref() {
        Some(n) => push_json_escaped(out, n),
        None => out.push_str("null"),
    }
    out.push_str(",\"file_size\":");
    match entry.file_size {
        Some(sz) => {
            let _ = write!(out, "{sz}");
        }
        None => out.push_str("null"),
    }
    let _ = write!(
        out,
        ",\"timestamp_unix\":{},\"from_self\":{}}}",
        entry.timestamp_unix, entry.from_self
    );
}

fn push_drop_entries_json(out: &mut String, entries: &[DropEntry]) {
    out.push('[');
    for (idx, entry) in entries.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_drop_entry_json(out, entry);
    }
    out.push(']');
}

#[derive(Debug)]
enum JsonVal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array,
    Object(Vec<(String, JsonVal)>),
}

fn json_get_str<'a>(fields: &'a [(String, JsonVal)], key: &str) -> Option<&'a str> {
    fields.iter().find_map(|(k, v)| match v {
        JsonVal::Str(s) if k == key => Some(s.as_str()),
        _ => None,
    })
}

fn json_get_bool(fields: &[(String, JsonVal)], key: &str) -> Option<bool> {
    fields.iter().find_map(|(k, v)| match v {
        JsonVal::Bool(b) if k == key => Some(*b),
        _ => None,
    })
}

fn json_get_i64(fields: &[(String, JsonVal)], key: &str) -> Option<i64> {
    fields.iter().find_map(|(k, v)| {
        if k != key {
            return None;
        }
        match v {
            JsonVal::Int(n) => Some(*n),
            JsonVal::Float(f) if f.is_finite() => Some(f.round() as i64),
            _ => None,
        }
    })
}

fn json_get_f64(fields: &[(String, JsonVal)], key: &str) -> Option<f64> {
    fields.iter().find_map(|(k, v)| {
        if k != key {
            return None;
        }
        match v {
            JsonVal::Float(f) if f.is_finite() => Some(*f),
            JsonVal::Int(n) => Some(*n as f64),
            _ => None,
        }
    })
}

struct JsonParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonVal, &'static str> {
        if depth > MAX_JSON_DEPTH {
            return Err("JSON depth exceeded");
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'"') => self.parse_string().map(JsonVal::Str),
            Some(b't') => self.expect_lit(b"true", JsonVal::Bool(true)),
            Some(b'f') => self.expect_lit(b"false", JsonVal::Bool(false)),
            Some(b'n') => self.expect_lit(b"null", JsonVal::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err("unexpected JSON token"),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, &'static str> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err("invalid JSON literal")
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonVal, &'static str> {
        self.pos += 1;
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(fields));
        }
        loop {
            if fields.len() >= MAX_JSON_FIELDS {
                return Err("JSON object field limit exceeded");
            }
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err("expected string key");
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':'");
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            fields.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(fields));
                }
                _ => return Err("expected ',' or '}'"),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonVal, &'static str> {
        self.pos += 1;
        let mut count = 0usize;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array);
        }
        loop {
            if count >= MAX_JSON_FIELDS {
                return Err("JSON array limit exceeded");
            }
            let _val = self.parse_value(depth)?;
            count += 1;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array);
                }
                _ => return Err("expected ',' or ']'"),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, &'static str> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or("truncated unicode escape")?;
        let s = std::str::from_utf8(slice).map_err(|_| "invalid unicode escape")?;
        let val = u16::from_str_radix(s, 16).map_err(|_| "invalid hex escape")?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, &'static str> {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or("unterminated escape")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err("unpaired high surrogate");
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid low surrogate");
                            }
                            let cp = 0x10000
                                + ((u32::from(code) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            let ch = char::from_u32(cp).ok_or("invalid surrogate scalar")?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err("unpaired low surrogate");
                        } else {
                            let ch =
                                char::from_u32(u32::from(code)).ok_or("invalid unicode scalar")?;
                            out.push(ch);
                        }
                    }
                    _ => return Err("unsupported escape"),
                }
            } else if b < 0x20 {
                return Err("unescaped control character");
            } else if b < 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else {
                let ch = self.input[self.pos..]
                    .chars()
                    .next()
                    .ok_or("unexpected EOF in UTF-8")?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated string")
    }

    fn parse_number(&mut self) -> Result<JsonVal, &'static str> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err("invalid number");
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            let frac_start = self.pos;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err("invalid fraction");
            }
        }
        if self.peek().is_some_and(|b| b == b'e' || b == b'E') {
            is_float = true;
            self.pos += 1;
            if self.peek().is_some_and(|b| b == b'+' || b == b'-') {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err("invalid exponent");
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "bad number")?;
        if is_float {
            let f = raw.parse::<f64>().map_err(|_| "invalid float")?;
            if !f.is_finite() {
                return Err("non-finite float");
            }
            Ok(JsonVal::Float(f))
        } else {
            let n = raw.parse::<i64>().map_err(|_| "integer out of range")?;
            Ok(JsonVal::Int(n))
        }
    }
}

fn parse_json_str(input: &str) -> Result<JsonVal, &'static str> {
    let mut parser = JsonParser::new(input);
    let root = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("trailing characters after JSON");
    }
    Ok(root)
}

// ============================================================================
// Embedded Zero-CDN Aether Glass Responsive PWA (`GET /`)
// ============================================================================

const PORTAL_HTML: &str = r#"<!doctype html>
<html lang="it">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no,viewport-fit=cover">
<meta name="apple-mobile-web-app-capable" content="yes">
<meta name="apple-mobile-web-app-status-bar-style" content="black-translucent">
<title>Velox Web</title>
<style>
:root{
  --bg:#151518;
  --bloom1:rgba(10,132,255,.16);
  --bloom2:rgba(94,92,230,.13);
  --surface:rgba(235,242,255,.065);
  --surface-strong:rgba(235,242,255,.105);
  --border:rgba(255,255,255,.13);
  --text:#f2f5fa;
  --muted:rgba(242,245,250,.64);
  --accent:#6eb5ff;
  --accent-ink:#101114;
  --accent-soft:rgba(110,181,255,.22);
  --green:#32d74b;
  --red:#ff453a;
  --amber:#ff9f0a;
  --input-bg:rgba(0,0,0,.32);
  --shadow:0 16px 40px rgba(0,0,0,.36);
  --radius:20px;
}
@media (prefers-color-scheme:light){
  :root{
    --bg:#eef2f8;
    --bloom1:rgba(10,132,255,.14);
    --bloom2:rgba(94,92,230,.10);
    --surface:rgba(255,255,255,.78);
    --surface-strong:rgba(255,255,255,.92);
    --border:rgba(16,24,40,.11);
    --text:#111318;
    --muted:rgba(17,19,24,.62);
    --accent:#0066cc;
    --accent-ink:#ffffff;
    --accent-soft:rgba(0,102,204,.14);
    --green:#1e9e3e;
    --red:#d92d20;
    --amber:#c27803;
    --input-bg:rgba(17,19,24,.06);
    --shadow:0 14px 36px rgba(17,24,39,.10);
  }
}
*{box-sizing:border-box;-webkit-tap-highlight-color:transparent}
html,body{margin:0;padding:0;height:100%;background:var(--bg);color:var(--text);
  font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,Inter,sans-serif;
  overscroll-behavior:none}
body{
  background:
    radial-gradient(circle at 18% 12%,var(--bloom1),transparent 46%),
    radial-gradient(circle at 84% 88%,var(--bloom2),transparent 46%),
    var(--bg);
  background-attachment:fixed;
}
.hidden{display:none!important}
.glass{
  background:var(--surface);
  border:1px solid var(--border);
  border-radius:var(--radius);
  backdrop-filter:blur(20px);
  -webkit-backdrop-filter:blur(20px);
  box-shadow:var(--shadow);
}
.pill-btn{
  display:inline-flex;align-items:center;justify-content:center;gap:8px;
  border:0;border-radius:999px;padding:12px 20px;font-size:15px;font-weight:700;
  cursor:pointer;background:var(--accent);color:var(--accent-ink);
  transition:transform .12s ease,opacity .15s ease;
}
.pill-btn:active{transform:scale(.97)}
.pill-btn.secondary{
  background:var(--surface-strong);color:var(--text);border:1px solid var(--border);font-weight:600;
}
.pill-btn.danger{background:rgba(255,69,58,.18);color:var(--red);border:1px solid rgba(255,69,58,.34)}
.pill-btn.danger.arm{background:var(--red);color:#fff}
.pill-btn.small{padding:8px 14px;font-size:13px}
.pill-btn:disabled{opacity:.5;cursor:not-allowed}

/* Pairing Screen */
#pair-view{
  min-height:100dvh;display:flex;align-items:center;justify-content:center;padding:20px;
}
.pair-card{width:100%;max-width:410px;padding:30px 24px;text-align:center}
.brand-badge{
  display:inline-flex;align-items:center;gap:8px;padding:6px 14px;border-radius:999px;
  background:var(--accent-soft);color:var(--accent);font-size:12px;font-weight:700;
  letter-spacing:.03em;margin-bottom:14px;
}
.pair-card h1{margin:0 0 6px;font-size:26px;font-weight:800;letter-spacing:-.02em}
.pair-sub{margin:0 0 22px;font-size:14px;color:var(--muted);line-height:1.45}
.code-input{
  width:100%;padding:15px 16px;border-radius:16px;border:1px solid var(--border);
  background:var(--input-bg);color:var(--text);text-align:center;
  font-size:30px;font-weight:800;letter-spacing:.34em;font-variant-numeric:tabular-nums;
  outline:none;margin-bottom:12px;
}
.code-input:focus{border-color:var(--accent)}
.text-input{
  width:100%;padding:12px 14px;border-radius:14px;border:1px solid var(--border);
  background:var(--input-bg);color:var(--text);font-size:15px;outline:none;
}
.text-input:focus{border-color:var(--accent)}
.pair-err{min-height:20px;margin:10px 0 0;font-size:13px;color:var(--red);font-weight:600}

/* App Shell */
#app-view{
  height:100dvh;display:flex;flex-direction:column;overflow:hidden;
}
.topbar{
  display:flex;align-items:center;justify-content:space-between;gap:10px;
  padding:max(10px,env(safe-area-inset-top)) 14px 10px;
  border-bottom:1px solid var(--border);
  background:var(--surface);backdrop-filter:blur(20px);-webkit-backdrop-filter:blur(20px);
  flex:0 0 auto;
}
.host-meta{display:flex;align-items:center;gap:10px;min-width:0}
.dot{width:10px;height:10px;border-radius:999px;background:var(--amber);flex:0 0 auto}
.dot.ok{background:var(--green);box-shadow:0 0 10px var(--green)}
.dot.err{background:var(--red)}
.host-title{font-weight:700;font-size:15px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.host-sub{font-size:12px;color:var(--muted)}
.top-right{display:flex;align-items:center;gap:8px;flex:0 0 auto}
.bat-pill{
  padding:5px 10px;border-radius:999px;background:var(--surface-strong);
  border:1px solid var(--border);font-size:12px;font-weight:600;
}

.workspace{
  flex:1 1 auto;min-height:0;overflow:hidden;display:flex;flex-direction:column;
}
.tab-panel{
  flex:1 1 auto;min-height:0;display:none;flex-direction:column;padding:12px;gap:12px;
  overflow-y:auto;-webkit-overflow-scrolling:touch;
}
.tab-panel.active{display:flex}

/* Navigation Bar (Bottom on mobile, Top on desktop) */
.tabbar{
  flex:0 0 auto;display:grid;grid-template-columns:repeat(5,1fr);gap:6px;
  padding:8px 10px max(8px,env(safe-area-inset-bottom));
  border-top:1px solid var(--border);background:var(--surface);
  backdrop-filter:blur(20px);-webkit-backdrop-filter:blur(20px);
}
.tab-btn{
  border:0;background:transparent;color:var(--muted);border-radius:14px;
  padding:8px 4px;display:flex;flex-direction:column;align-items:center;gap:4px;
  font-size:11px;font-weight:600;cursor:pointer;transition:background .15s,color .15s;min-width:0;
}
.tab-btn span{max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.tab-btn svg{width:20px;height:20px;stroke:currentColor;fill:none;stroke-width:1.9;stroke-linecap:round;stroke-linejoin:round}
.tab-btn.active{background:var(--accent-soft);color:var(--accent)}

@media (min-width:820px){
  .tabbar{order:1;border-top:0;border-bottom:1px solid var(--border);padding:8px 20px;
    display:flex;justify-content:center;gap:10px}
  .workspace{order:2;max-width:1080px;width:100%;margin:0 auto}
  .tab-btn{flex-direction:row;padding:9px 16px;font-size:13px;border-radius:999px}
}

/* Tab 1: Screen */
.screen-bar{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap}
.chip-group{display:flex;gap:6px;flex-wrap:wrap}
.chip{
  border:1px solid var(--border);background:var(--surface-strong);color:var(--text);
  border-radius:999px;padding:6px 12px;font-size:12px;font-weight:600;cursor:pointer;
}
.chip.active{background:var(--accent-soft);border-color:var(--accent);color:var(--accent)}
.screen-stage{
  flex:1 1 auto;min-height:220px;position:relative;border-radius:16px;overflow:hidden;
  background:#0a0b0e;border:1px solid var(--border);display:flex;align-items:center;justify-content:center;
  touch-action:none;user-select:none;-webkit-user-select:none;
}
#screen-canvas{width:100%;height:100%;display:block;touch-action:none;cursor:crosshair}
.screen-placeholder{
  position:absolute;inset:0;display:flex;flex-direction:column;align-items:center;justify-content:center;
  color:rgba(255,255,255,.72);font-size:14px;gap:6px;pointer-events:none;text-align:center;padding:16px;
}
.kbd-row{display:flex;gap:8px;flex:0 0 auto}

/* Tab 2: Touchpad & Media */
.remote-grid{display:flex;flex-direction:column;gap:12px;flex:1 1 auto;min-height:0}
.pad-wrap{display:flex;gap:8px;flex:1 1 auto;min-height:230px}
.touchpad{
  flex:1 1 auto;border-radius:20px;border:1px solid var(--border);
  background:var(--surface);position:relative;touch-action:none;user-select:none;-webkit-user-select:none;
  display:flex;align-items:center;justify-content:center;color:var(--muted);font-size:13px;text-align:center;padding:16px;
}
.scroll-strip{
  width:42px;flex:0 0 42px;border-radius:16px;border:1px solid var(--border);
  background:var(--surface-strong);touch-action:none;user-select:none;-webkit-user-select:none;
  display:flex;flex-direction:column;align-items:center;justify-content:center;gap:14px;
  color:var(--muted);font-size:11px;font-weight:700;
}
.click-row{display:grid;grid-template-columns:1fr 1fr;gap:10px}
.media-card{padding:14px 16px;display:flex;flex-direction:column;gap:12px}
.media-head{display:flex;align-items:center;justify-content:space-between;gap:10px}
.media-title{font-weight:700;font-size:14px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.media-artist{font-size:12px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.media-btns{display:flex;gap:8px;justify-content:center;flex-wrap:wrap}
.vol-row{display:flex;align-items:center;gap:10px}
.vol-row input[type=range]{flex:1 1 auto;accent-color:var(--accent);height:6px}
.power-row{display:grid;grid-template-columns:1fr 1fr;gap:10px}

/* Tab 3: Clipboard */
.card-pad{padding:16px;display:flex;flex-direction:column;gap:10px}
.section-label{font-size:12px;font-weight:700;text-transform:uppercase;letter-spacing:.05em;color:var(--muted)}
.clip-box{
  min-height:96px;max-height:220px;overflow:auto;padding:12px;border-radius:14px;
  background:var(--input-bg);border:1px solid var(--border);white-space:pre-wrap;
  word-break:break-word;font-size:14px;line-height:1.45;margin:0;
}
textarea.text-input{min-height:92px;resize:vertical;font-family:inherit}
.row-actions{display:flex;gap:8px;flex-wrap:wrap}

/* Tab 4: Drop */
.drop-list{flex:1 1 auto;min-height:180px;overflow-y:auto;display:flex;flex-direction:column;gap:8px;padding:2px}
.drop-bubble{
  max-width:86%;padding:11px 14px;border-radius:16px;border:1px solid var(--border);
  background:var(--surface);align-self:flex-start;word-break:break-word;
}
.drop-bubble.self{align-self:flex-end;background:var(--accent-soft);border-color:rgba(110,181,255,.35)}
.drop-meta{font-size:11px;color:var(--muted);margin-bottom:4px;display:flex;gap:8px;justify-content:space-between}
.drop-body{font-size:14px;line-height:1.4;white-space:pre-wrap}
.drop-body a{color:var(--accent);text-decoration:underline}
.drop-compose{display:flex;gap:8px;flex:0 0 auto}

/* Tab 5: Files */
.dropzone{
  padding:28px 18px;border-radius:20px;border:2px dashed var(--border);
  background:var(--surface);text-align:center;cursor:pointer;
  transition:border-color .15s,background .15s;
}
.dropzone.over{border-color:var(--accent);background:var(--accent-soft)}
.prog-track{height:8px;border-radius:999px;background:var(--input-bg);overflow:hidden}
.prog-fill{height:100%;width:0;background:var(--accent);transition:width .1s linear}
.upload-log{display:flex;flex-direction:column;gap:8px}
.upload-item{
  padding:11px 14px;border-radius:14px;background:var(--surface);border:1px solid var(--border);
  display:flex;justify-content:space-between;align-items:center;gap:10px;font-size:13px;
}

.toast{
  position:fixed;left:50%;bottom:84px;transform:translateX(-50%);
  padding:10px 16px;border-radius:999px;background:rgba(20,22,28,.92);color:#fff;
  font-size:13px;font-weight:600;z-index:99;pointer-events:none;opacity:0;
  transition:opacity .18s ease;max-width:90vw;text-align:center;
}
.toast.show{opacity:1}
</style>
</head>
<body>
<section id="pair-view">
  <div class="glass pair-card">
    <div class="brand-badge">VELOX WEB &middot; LAN</div>
    <h1 data-i18n="pairTitle">Connetti al PC</h1>
    <p class="pair-sub" data-i18n="pairSub">Inserisci il codice a 6 cifre mostrato su Velox o scansiona il QR per controllare subito il PC senza installare app.</p>
    <form id="pair-form" autocomplete="off">
      <input id="pair-code" class="code-input" type="text" inputmode="numeric" maxlength="6" placeholder="000000" autocomplete="one-time-code" required>
      <input id="pair-device" class="text-input" type="text" maxlength="48" placeholder="Nome dispositivo (es. iPhone)" data-i18n-ph="devicePh">
      <div style="margin-top:14px">
        <button id="pair-submit" class="pill-btn" style="width:100%" type="submit" data-i18n="connectBtn">Connetti</button>
      </div>
      <div id="pair-err" class="pair-err" role="alert"></div>
    </form>
  </div>
</section>

<section id="app-view" class="hidden">
  <header class="topbar">
    <div class="host-meta">
      <span id="conn-dot" class="dot"></span>
      <div style="min-width:0">
        <div id="host-name" class="host-title">Velox PC</div>
        <div id="conn-label" class="host-sub" data-i18n="connecting">Connessione...</div>
      </div>
    </div>
    <div class="top-right">
      <span id="bat-pill" class="bat-pill hidden"></span>
      <button id="logout-btn" class="pill-btn secondary small" type="button" data-i18n="logoutBtn">Esci</button>
    </div>
  </header>

  <main class="workspace">
    <!-- TAB 1: SCREEN -->
    <section id="panel-screen" class="tab-panel active">
      <div class="screen-bar">
        <div class="chip-group">
          <button class="chip" data-qual="960,62,12" type="button">960p</button>
          <button class="chip active" data-qual="1280,72,12" type="button">HD</button>
          <button class="chip" data-qual="1600,80,10" type="button" data-i18n="qualSharp">Nitido</button>
          <button id="screen-rclick-toggle" class="chip" type="button" data-i18n="clickL">Click: SX</button>
        </div>
        <div class="chip-group">
          <span id="screen-fps" class="chip" style="cursor:default">0 fps</span>
          <button id="screen-fs-btn" class="chip" type="button" data-i18n="fullscreenBtn">Schermo intero</button>
        </div>
      </div>
      <div id="screen-stage" class="screen-stage">
        <canvas id="screen-canvas"></canvas>
        <div id="screen-placeholder" class="screen-placeholder">
          <strong data-i18n="screenWait">Schermo live in attesa...</strong>
          <span data-i18n="screenIdleHint">Zero carico CPU quando questa scheda non e visibile.</span>
        </div>
      </div>
      <form id="screen-kbd-form" class="kbd-row">
        <input id="screen-kbd-input" class="text-input" type="text" placeholder="Scrivi testo sul PC..." data-i18n-ph="typePcPh" autocomplete="off">
        <button class="pill-btn small" type="submit" data-i18n="sendBtn">Invia</button>
      </form>
    </section>

    <!-- TAB 2: TOUCHPAD & MEDIA -->
    <section id="panel-remote" class="tab-panel">
      <div class="remote-grid">
        <div class="pad-wrap">
          <div id="touchpad" class="touchpad">
            <div>
              <strong data-i18n="touchpadTitle">Touchpad multi-touch</strong><br>
              <span data-i18n="touchpadHint">1 dito muove &middot; tap SX &middot; 2 dita tap DX o scroll</span>
            </div>
          </div>
          <div id="scroll-strip" class="scroll-strip" title="Scorri" data-i18n-title="scrollTitle">
            <span>&#9650;</span>
            <span>SCR</span>
            <span>&#9660;</span>
          </div>
        </div>
        <div class="click-row">
          <button id="btn-lclick" class="pill-btn secondary" type="button" data-i18n="leftClickBtn">Click SX</button>
          <button id="btn-rclick" class="pill-btn secondary" type="button" data-i18n="rightClickBtn">Click DX</button>
        </div>
        <div class="glass media-card">
          <div class="media-head">
            <div style="min-width:0">
              <div id="np-title" class="media-title" data-i18n="noMedia">Nessun media in riproduzione</div>
              <div id="np-artist" class="media-artist" data-i18n="mediaSub">Controllo rapido media e volume PC</div>
            </div>
            <button id="media-mute" class="pill-btn secondary small" type="button" data-i18n="mute">Muto</button>
          </div>
          <div class="media-btns">
            <button class="pill-btn secondary small" data-media="prev" type="button" data-i18n="mediaPrev">&#9198; Prec</button>
            <button id="media-play" class="pill-btn small" data-media="play_pause" type="button" data-i18n="mediaPlay">&#9199; Play / Pausa</button>
            <button class="pill-btn secondary small" data-media="next" type="button" data-i18n="mediaNext">Succ &#9197;</button>
          </div>
          <div class="vol-row">
            <span class="section-label">Vol</span>
            <input id="vol-slider" type="range" min="0" max="100" value="50">
            <span id="vol-label" style="min-width:38px;text-align:right;font-size:13px;font-weight:700">50%</span>
          </div>
        </div>
        <div class="power-row">
          <button id="pwr-lock" class="pill-btn danger" data-power="lock" type="button" data-i18n="lockPc">Blocca PC</button>
          <button id="pwr-sleep" class="pill-btn danger" data-power="sleep" type="button" data-i18n="sleepPc">Sospendi PC</button>
        </div>
      </div>
    </section>

    <!-- TAB 3: CLIPBOARD -->
    <section id="panel-clipboard" class="tab-panel">
      <div class="glass card-pad">
        <div class="section-label" data-i18n="pcClipLabel">Appunti del PC</div>
        <pre id="clip-remote" class="clip-box" data-i18n="clipInitial">(premi Leggi dal PC)</pre>
        <div class="row-actions">
          <button id="clip-read-btn" class="pill-btn small" type="button" data-i18n="readPcBtn">Leggi dal PC</button>
          <button id="clip-copy-btn" class="pill-btn secondary small" type="button" data-i18n="copyLocalBtn">Copia su questo dispositivo</button>
        </div>
      </div>
      <div class="glass card-pad">
        <div class="section-label" data-i18n="sendClipLabel">Invia testo agli appunti del PC</div>
        <textarea id="clip-send-input" class="text-input" placeholder="Incolla o scrivi qui..." data-i18n-ph="clipInputPh"></textarea>
        <div class="row-actions">
          <button id="clip-send-btn" class="pill-btn small" type="button" data-i18n="sendPcBtn">Invia al PC</button>
          <button id="clip-clear-btn" class="pill-btn secondary small" type="button" data-i18n="clearBtn">Pulisci</button>
        </div>
      </div>
    </section>

    <!-- TAB 4: DROP -->
    <section id="panel-drop" class="tab-panel">
      <div class="screen-bar">
        <span class="section-label" data-i18n="dropLabel">Velox Drop &middot; Cronologia condivisa</span>
        <button id="drop-refresh-btn" class="pill-btn secondary small" type="button" data-i18n="refreshBtn">Aggiorna</button>
      </div>
      <div id="drop-list" class="drop-list"></div>
      <form id="drop-form" class="drop-compose">
        <input id="drop-input" class="text-input" type="text" placeholder="Scrivi un messaggio o incolla un link..." data-i18n-ph="dropInputPh" autocomplete="off">
        <button class="pill-btn small" type="submit" data-i18n="sendBtn">Invia</button>
      </form>
    </section>

    <!-- TAB 5: FILES -->
    <section id="panel-files" class="tab-panel">
      <div id="file-dropzone" class="dropzone" tabindex="0">
        <strong style="display:block;font-size:16px;margin-bottom:6px" data-i18n="filesTitle">Invia file al PC</strong>
        <span style="display:block;font-size:13px;color:var(--muted);margin-bottom:14px" data-i18n="filesSub">Trascina qui o tocca per scegliere (max 25 MiB per file)</span>
        <span class="pill-btn small" data-i18n="chooseFilesBtn">Scegli file</span>
        <input id="file-input" type="file" multiple class="hidden">
      </div>
      <div id="upload-prog-card" class="glass card-pad hidden">
        <div style="display:flex;justify-content:space-between;font-size:13px;font-weight:600">
          <span id="upload-prog-name" data-i18n="uploading">Caricamento...</span>
          <span id="upload-prog-pct">0%</span>
        </div>
        <div class="prog-track"><div id="upload-prog-fill" class="prog-fill"></div></div>
      </div>
      <div id="upload-log" class="upload-log"></div>
    </section>
  </main>

  <nav class="tabbar" aria-label="Navigazione" data-i18n-aria="navAria">
    <button class="tab-btn active" data-tab="screen" type="button">
      <svg viewBox="0 0 24 24"><rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8M12 17v4"/></svg>
      <span data-i18n="tabScreen">Schermo</span>
    </button>
    <button class="tab-btn" data-tab="remote" type="button">
      <svg viewBox="0 0 24 24"><rect x="4" y="3" width="16" height="18" rx="3"/><path d="M4 15h16M12 15v6"/></svg>
      <span data-i18n="tabTouchpad">Touchpad</span>
    </button>
    <button class="tab-btn" data-tab="clipboard" type="button">
      <svg viewBox="0 0 24 24"><rect x="8" y="2" width="8" height="4" rx="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/></svg>
      <span data-i18n="tabClipboard">Appunti</span>
    </button>
    <button class="tab-btn" data-tab="drop" type="button">
      <svg viewBox="0 0 24 24"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/></svg>
      <span>Drop</span>
    </button>
    <button class="tab-btn" data-tab="files" type="button">
      <svg viewBox="0 0 24 24"><path d="M12 16V4M7 9l5-5 5 5"/><path d="M20 16v3a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-3"/></svg>
      <span data-i18n="tabFiles">File</span>
    </button>
  </nav>
</section>

<div id="toast" class="toast" role="status"></div>

<script>
(function(){
'use strict';
var MAX_UPLOAD=25*1024*1024;
var IS_EN=(navigator.language||'').toLowerCase().startsWith('en');
var I18N={
  it:{
    pairTitle:'Connetti al PC',
    pairSub:'Inserisci il codice a 6 cifre mostrato su Velox o scansiona il QR per controllare subito il PC senza installare app.',
    devicePh:'Nome dispositivo (es. iPhone)',
    connectBtn:'Connetti',
    connecting:'Connessione...',
    connectedLan:'Connesso (LAN)',
    reconnecting:'Riconnessione...',
    logoutBtn:'Esci',
    qualSharp:'Nitido',
    clickL:'Click: SX',
    clickR:'Click: DX',
    fullscreenBtn:'Schermo intero',
    screenWait:'Schermo live in attesa...',
    screenIdleHint:'Zero carico CPU quando questa scheda non e visibile.',
    typePcPh:'Scrivi testo sul PC...',
    sendBtn:'Invia',
    touchpadTitle:'Touchpad multi-touch',
    touchpadHint:'1 dito muove \u00B7 tap SX \u00B7 2 dita tap DX o scroll',
    scrollTitle:'Scorri',
    leftClickBtn:'Click SX',
    rightClickBtn:'Click DX',
    noMedia:'Nessun media in riproduzione',
    mediaSub:'Controllo rapido media e volume PC',
    playing:'In riproduzione',
    mute:'Muto',
    unmute:'Riattiva',
    mediaPrev:'\u23EE Prec',
    mediaPlay:'\u23EF Play / Pausa',
    mediaNext:'Succ \u23ED',
    lockPc:'Blocca PC',
    sleepPc:'Sospendi PC',
    pcClipLabel:'Appunti del PC',
    clipInitial:'(premi Leggi dal PC)',
    emptyClip:'(appunti vuoti)',
    readPcBtn:'Leggi dal PC',
    copyLocalBtn:'Copia su questo dispositivo',
    sendClipLabel:'Invia testo agli appunti del PC',
    clipInputPh:'Incolla o scrivi qui...',
    sendPcBtn:'Invia al PC',
    clearBtn:'Pulisci',
    dropLabel:'Velox Drop \u00B7 Cronologia condivisa',
    refreshBtn:'Aggiorna',
    dropInputPh:'Scrivi un messaggio o incolla un link...',
    filesTitle:'Invia file al PC',
    filesSub:'Trascina qui o tocca per scegliere (max 25 MiB per file)',
    chooseFilesBtn:'Scegli file',
    uploading:'Caricamento...',
    navAria:'Navigazione',
    tabScreen:'Schermo',
    tabTouchpad:'Touchpad',
    tabClipboard:'Appunti',
    tabFiles:'File',
    sessRevoked:'Sessione terminata dal PC',
    sessExpired:'Sessione scaduta o sostituita',
    sessExpiredShort:'Sessione scaduta',
    tooMany:'Troppi tentativi errati. Riprova tra ',
    wrongCode:'Codice errato. Controlla il PC e riprova.',
    lanUnreachable:'Impossibile raggiungere il PC sulla rete LAN.',
    enter6:'Inserisci tutte le 6 cifre.',
    textSent:'Testo inviato al PC',
    tapConfirm:'Tocca ancora per confermare',
    pcLocked:'PC bloccato',
    sleepSent:'Sospensione inviata',
    clipReadErr:'Errore lettura appunti',
    copied:'Copiato negli appunti',
    manualCopy:'Copia manuale richiesta',
    clipSent:'Inviato agli appunti del PC',
    sendErr:'Errore invio',
    netErr:'Errore rete',
    dropEmpty:'Nessun messaggio Drop ancora. Invia testo o link al PC!',
    deviceDefault:'Dispositivo',
    dropErr:'Errore Drop',
    tooLarge:'Troppo grande (> 25 MiB)',
    savedOnPc:'Salvato sul PC',
    fileSent:'File inviato: ',
    errPrefix:'Errore '
  },
  en:{
    pairTitle:'Connect to PC',
    pairSub:'Enter the 6-digit code shown on Velox or scan the QR to control your PC instantly with no app install.',
    devicePh:'Device name (e.g. iPhone)',
    connectBtn:'Connect',
    connecting:'Connecting...',
    connectedLan:'Connected (LAN)',
    reconnecting:'Reconnecting...',
    logoutBtn:'Sign out',
    qualSharp:'Sharp',
    clickL:'Click: L',
    clickR:'Click: R',
    fullscreenBtn:'Fullscreen',
    screenWait:'Waiting for live screen...',
    screenIdleHint:'Zero CPU load while this tab is hidden.',
    typePcPh:'Type text on PC...',
    sendBtn:'Send',
    touchpadTitle:'Multi-touch trackpad',
    touchpadHint:'1 finger moves \u00B7 tap left \u00B7 2-finger tap right or scroll',
    scrollTitle:'Scroll',
    leftClickBtn:'Left Click',
    rightClickBtn:'Right Click',
    noMedia:'Nothing playing',
    mediaSub:'Quick PC media & volume control',
    playing:'Playing',
    mute:'Mute',
    unmute:'Unmute',
    mediaPrev:'\u23EE Prev',
    mediaPlay:'\u23EF Play / Pause',
    mediaNext:'Next \u23ED',
    lockPc:'Lock PC',
    sleepPc:'Sleep PC',
    pcClipLabel:'PC Clipboard',
    clipInitial:'(press Read from PC)',
    emptyClip:'(clipboard empty)',
    readPcBtn:'Read from PC',
    copyLocalBtn:'Copy to this device',
    sendClipLabel:'Send text to PC clipboard',
    clipInputPh:'Paste or type here...',
    sendPcBtn:'Send to PC',
    clearBtn:'Clear',
    dropLabel:'Velox Drop \u00B7 Shared History',
    refreshBtn:'Refresh',
    dropInputPh:'Write a message or paste a link...',
    filesTitle:'Send files to PC',
    filesSub:'Drag here or tap to browse (max 25 MiB per file)',
    chooseFilesBtn:'Choose files',
    uploading:'Uploading...',
    navAria:'Navigation',
    tabScreen:'Screen',
    tabTouchpad:'Touchpad',
    tabClipboard:'Clipboard',
    tabFiles:'Files',
    sessRevoked:'Session ended by PC',
    sessExpired:'Session expired or replaced',
    sessExpiredShort:'Session expired',
    tooMany:'Too many wrong attempts. Try again in ',
    wrongCode:'Wrong code. Check your PC and try again.',
    lanUnreachable:'Unable to reach the PC on the LAN.',
    enter6:'Enter all 6 digits.',
    textSent:'Text sent to PC',
    tapConfirm:'Tap again to confirm',
    pcLocked:'PC locked',
    sleepSent:'Sleep command sent',
    clipReadErr:'Failed to read clipboard',
    copied:'Copied to clipboard',
    manualCopy:'Manual copy required',
    clipSent:'Sent to PC clipboard',
    sendErr:'Send failed',
    netErr:'Network error',
    dropEmpty:'No Drop messages yet. Send text or links to your PC!',
    deviceDefault:'Device',
    dropErr:'Drop error',
    tooLarge:'Too large (> 25 MiB)',
    savedOnPc:'Saved on PC',
    fileSent:'File sent: ',
    errPrefix:'Error '
  }
};
function t(key){return (IS_EN?I18N.en:I18N.it)[key]||I18N.it[key]||key;}
function applyI18n(){
  if(!IS_EN)return;
  document.documentElement.lang='en';
  document.querySelectorAll('[data-i18n]').forEach(function(el){
    el.textContent=t(el.getAttribute('data-i18n'));
  });
  document.querySelectorAll('[data-i18n-ph]').forEach(function(el){
    el.setAttribute('placeholder',t(el.getAttribute('data-i18n-ph')));
  });
  document.querySelectorAll('[data-i18n-title]').forEach(function(el){
    el.setAttribute('title',t(el.getAttribute('data-i18n-title')));
  });
  document.querySelectorAll('[data-i18n-aria]').forEach(function(el){
    el.setAttribute('aria-label',t(el.getAttribute('data-i18n-aria')));
  });
}
applyI18n();

var state={
  token:sessionStorage.getItem('velox_web_token')||'',
  ws:null,
  activeTab:'screen',
  screenCfg:{w:1280,q:72,fps:12},
  screenRightClick:false,
  reconnectTimer:null,
  reconnectDelay:1000,
  frameCount:0,
  lastFpsAt:Date.now(),
  drawRect:{x:0,y:0,w:1,h:1},
  decodingFrame:false,
  pendingBlob:null,
  lastMoveSent:0,
  volTimer:null,
  armedPower:{lock:0,sleep:0}
};

function $(id){return document.getElementById(id);}
var toastTimer=null;
function showToast(msg){
  var el=$('toast');
  el.textContent=msg;
  el.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer=setTimeout(function(){el.classList.remove('show');},2200);
}

function detectDeviceName(){
  var ua=navigator.userAgent||'';
  if(/iPhone/i.test(ua))return 'iPhone Safari';
  if(/iPad/i.test(ua))return 'iPad Safari';
  if(/Android/i.test(ua))return 'Android Browser';
  if(/Macintosh/i.test(ua))return 'Mac Browser';
  if(/Linux/i.test(ua))return 'Linux Browser';
  if(/Windows/i.test(ua))return 'Windows Browser';
  return 'Web Browser';
}

function apiHeaders(extra){
  var h=Object.assign({'X-Velox-Token':state.token},extra||{});
  return h;
}

function wsSend(obj){
  if(state.ws&&state.ws.readyState===1){
    try{state.ws.send(JSON.stringify(obj));}catch(_e){}
  }
}

function updateScreenSubscription(){
  var want=state.activeTab==='screen'&&!document.hidden&&state.ws&&state.ws.readyState===1;
  wsSend({t:'screen',on:!!want,w:state.screenCfg.w,q:state.screenCfg.q,fps:state.screenCfg.fps});
}

function setConnStatus(kind,label){
  var dot=$('conn-dot');
  dot.className='dot'+(kind==='ok'?' ok':kind==='err'?' err':'');
  $('conn-label').textContent=label;
}

function applyHostStatus(s){
  if(!s)return;
  if(s.host_name)$('host-name').textContent=s.host_name;
  if(typeof s.volume_pct==='number'){
    $('vol-slider').value=String(s.volume_pct);
    $('vol-label').textContent=s.volume_pct+'%';
  }
  $('media-mute').textContent=s.muted?t('unmute'):t('mute');
  $('np-title').textContent=s.now_playing_title||t('noMedia');
  $('np-artist').textContent=s.now_playing_artist||(s.is_playing?t('playing'):t('mediaSub'));
  var bat=$('bat-pill');
  if(typeof s.battery_pct==='number'){
    bat.textContent=(s.charging?'\u26A1 ':'')+s.battery_pct+'%';
    bat.classList.remove('hidden');
  }else{
    bat.classList.add('hidden');
  }
}

function renderFrameBlob(blob){
  if(state.decodingFrame){state.pendingBlob=blob;return;}
  state.decodingFrame=true;
  var canvas=$('screen-canvas');
  var ctx=canvas.getContext('2d');
  if(!ctx){state.decodingFrame=false;return;}
  var stage=$('screen-stage');
  var dpr=Math.min(window.devicePixelRatio||1,2);
  var cw=Math.max(1,Math.floor(stage.clientWidth*dpr));
  var ch=Math.max(1,Math.floor(stage.clientHeight*dpr));
  if(canvas.width!==cw||canvas.height!==ch){canvas.width=cw;canvas.height=ch;}

  function finishDecode(){
    state.decodingFrame=false;
    if(state.pendingBlob){
      var next=state.pendingBlob;
      state.pendingBlob=null;
      renderFrameBlob(next);
    }
  }

  function paintImage(img,iw,ih){
    var scale=Math.min(cw/iw,ch/ih);
    var dw=Math.max(1,Math.floor(iw*scale));
    var dh=Math.max(1,Math.floor(ih*scale));
    var dx=Math.floor((cw-dw)/2);
    var dy=Math.floor((ch-dh)/2);
    ctx.fillStyle='#0a0b0e';
    ctx.fillRect(0,0,cw,ch);
    ctx.drawImage(img,dx,dy,dw,dh);
    state.drawRect={x:dx/dpr,y:dy/dpr,w:dw/dpr,h:dh/dpr};
    $('screen-placeholder').classList.add('hidden');
    state.frameCount++;
    var now=Date.now();
    if(now-state.lastFpsAt>=1000){
      var fps=Math.round((state.frameCount*1000)/(now-state.lastFpsAt));
      $('screen-fps').textContent=fps+' fps';
      state.frameCount=0;
      state.lastFpsAt=now;
    }
  }

  if(typeof createImageBitmap==='function'){
    createImageBitmap(blob).then(function(bmp){
      try{paintImage(bmp,bmp.width,bmp.height);}finally{bmp.close();finishDecode();}
    }).catch(finishDecode);
  }else{
    var url=URL.createObjectURL(blob);
    var img=new Image();
    img.onload=function(){try{paintImage(img,img.naturalWidth,img.naturalHeight);}finally{URL.revokeObjectURL(url);finishDecode();}};
    img.onerror=function(){URL.revokeObjectURL(url);finishDecode();};
    img.src=url;
  }
}

function connectWs(){
  if(!state.token)return;
  clearTimeout(state.reconnectTimer);
  if(state.ws){try{state.ws.close();}catch(_e){}}
  var proto=location.protocol==='https:'?'wss:':'ws:';
  var ws=new WebSocket(proto+'//'+location.host+'/ws?token='+encodeURIComponent(state.token));
  ws.binaryType='blob';
  state.ws=ws;
  setConnStatus('wait',t('connecting'));

  ws.onopen=function(){
    state.reconnectDelay=1000;
    setConnStatus('ok',t('connectedLan'));
    updateScreenSubscription();
  };
  ws.onmessage=function(ev){
    if(ev.data instanceof Blob){
      renderFrameBlob(ev.data);
      return;
    }
    try{
      var msg=JSON.parse(ev.data);
      if(msg.t==='status')applyHostStatus(msg);
      else if(msg.t==='clip')$('clip-remote').textContent=msg.text==null?t('emptyClip'):msg.text;
      else if(msg.t==='drop_list')renderDropList(msg.entries||[]);
    }catch(_e){}
  };
  ws.onclose=function(ev){
    if(state.ws!==ws)return;
    state.ws=null;
    if(ev.code===1008){
      signOutLocal(t('sessRevoked'));
      return;
    }
    setConnStatus('err',t('reconnecting'));
    if(!state.token)return;
    var closedToken=state.token;
    function scheduleReconnect(){
      if(!state.token||state.token!==closedToken||state.ws)return;
      var delay=state.reconnectDelay;
      state.reconnectDelay=Math.min(state.reconnectDelay*2,5000);
      state.reconnectTimer=setTimeout(connectWs,delay);
    }
    if(ev.code===1006){
      fetch('/api/status',{headers:apiHeaders()}).then(function(r){
        if(state.token!==closedToken||state.ws)return;
        if(r.status===401){
          signOutLocal(t('sessExpired'));
          return;
        }
        scheduleReconnect();
      }).catch(scheduleReconnect);
      return;
    }
    scheduleReconnect();
  };
}

function enterApp(){
  $('pair-view').classList.add('hidden');
  $('app-view').classList.remove('hidden');
  fetch('/api/status',{headers:apiHeaders()}).then(function(r){
    if(r.status===401){signOutLocal(t('sessExpiredShort'));return null;}
    return r.json();
  }).then(function(d){
    if(d&&d.ok){applyHostStatus(d);connectWs();}
  }).catch(function(){connectWs();});
}

function signOutLocal(reason){
  clearTimeout(state.reconnectTimer);
  state.token='';
  sessionStorage.removeItem('velox_web_token');
  if(state.ws){try{state.ws.close();}catch(_e){} state.ws=null;}
  $('app-view').classList.add('hidden');
  $('pair-view').classList.remove('hidden');
  $('pair-err').textContent=reason||'';
}

function doPair(code,device){
  $('pair-err').textContent='';
  $('pair-submit').disabled=true;
  fetch('/api/pair',{
    method:'POST',
    headers:{'Content-Type':'application/json'},
    body:JSON.stringify({code:code,device:device})
  }).then(function(r){
    return r.json().then(function(d){return {status:r.status,data:d};});
  }).then(function(res){
    $('pair-submit').disabled=false;
    if(res.status===200&&res.data.ok&&res.data.token){
      state.token=res.data.token;
      sessionStorage.setItem('velox_web_token',state.token);
      if(res.data.host_name)$('host-name').textContent=res.data.host_name;
      enterApp();
    }else if(res.status===429){
      $('pair-err').textContent=t('tooMany')+(res.data.retry_after_secs||300)+'s.';
    }else{
      $('pair-err').textContent=t('wrongCode');
    }
  }).catch(function(){
    $('pair-submit').disabled=false;
    $('pair-err').textContent=t('lanUnreachable');
  });
}

/* Pairing form + QR ?code= auto-fill */
$('pair-device').value=detectDeviceName();
$('pair-form').addEventListener('submit',function(e){
  e.preventDefault();
  var code=($('pair-code').value||'').replace(/\D/g,'');
  if(code.length!==6){$('pair-err').textContent=t('enter6');return;}
  doPair(code,$('pair-device').value||detectDeviceName());
});

$('logout-btn').addEventListener('click',function(){
  if(state.token){
    fetch('/api/logout',{method:'POST',headers:apiHeaders()}).catch(function(){});
  }
  signOutLocal('');
});

/* Tabs */
document.querySelectorAll('.tab-btn').forEach(function(btn){
  btn.addEventListener('click',function(){
    var tab=btn.getAttribute('data-tab');
    state.activeTab=tab;
    document.querySelectorAll('.tab-btn').forEach(function(b){b.classList.toggle('active',b===btn);});
    document.querySelectorAll('.tab-panel').forEach(function(p){p.classList.toggle('active',p.id==='panel-'+tab);});
    updateScreenSubscription();
    if(tab==='clipboard')loadClipboard();
    if(tab==='drop')loadDrop();
    if(tab==='remote')wsSend({t:'status'});
  });
});

document.addEventListener('visibilitychange',updateScreenSubscription);
window.addEventListener('pagehide',function(){wsSend({t:'screen',on:false});});

/* Screen Tab Controls & Pointer Mapping */
document.querySelectorAll('[data-qual]').forEach(function(btn){
  btn.addEventListener('click',function(){
    document.querySelectorAll('[data-qual]').forEach(function(b){b.classList.remove('active');});
    btn.classList.add('active');
    var p=btn.getAttribute('data-qual').split(',');
    state.screenCfg={w:Number(p[0]),q:Number(p[1]),fps:Number(p[2])};
    updateScreenSubscription();
  });
});

$('screen-rclick-toggle').addEventListener('click',function(){
  state.screenRightClick=!state.screenRightClick;
  this.textContent=state.screenRightClick?t('clickR'):t('clickL');
  this.classList.toggle('active',state.screenRightClick);
});

$('screen-fs-btn').addEventListener('click',function(){
  var st=$('screen-stage');
  if(document.fullscreenElement){document.exitFullscreen().catch(function(){});}
  else if(st.requestFullscreen){st.requestFullscreen().catch(function(){});}
});

(function setupScreenInput(){
  var cv=$('screen-canvas');
  var activePtr=null;
  var activeBtn=0;
  function mapNorm(ev){
    var r=cv.getBoundingClientRect();
    var dr=state.drawRect;
    var rx=ev.clientX-r.left-dr.x;
    var ry=ev.clientY-r.top-dr.y;
    var nx=Math.max(0,Math.min(1,rx/Math.max(1,dr.w)));
    var ny=Math.max(0,Math.min(1,ry/Math.max(1,dr.h)));
    return [nx,ny];
  }
  cv.addEventListener('contextmenu',function(e){e.preventDefault();});
  cv.addEventListener('pointerdown',function(e){
    e.preventDefault();
    cv.setPointerCapture(e.pointerId);
    activePtr=e.pointerId;
    activeBtn=e.button===2?1:(e.button===1?2:(state.screenRightClick?1:0));
    var p=mapNorm(e);
    wsSend({t:'move',x:p[0],y:p[1]});
    wsSend({t:'btn',b:activeBtn,down:true});
  });
  cv.addEventListener('pointermove',function(e){
    if(activePtr!==null&&e.pointerId!==activePtr)return;
    var now=Date.now();
    if(now-state.lastMoveSent<16)return;
    state.lastMoveSent=now;
    var p=mapNorm(e);
    wsSend({t:'move',x:p[0],y:p[1]});
  });
  function release(e){
    if(activePtr!==e.pointerId)return;
    activePtr=null;
    wsSend({t:'btn',b:activeBtn,down:false});
  }
  cv.addEventListener('pointerup',release);
  cv.addEventListener('pointercancel',release);
  cv.addEventListener('wheel',function(e){
    e.preventDefault();
    wsSend({t:'scroll',dy:e.deltaY>0?-120:120});
  },{passive:false});
})();

$('screen-kbd-form').addEventListener('submit',function(e){
  e.preventDefault();
  var inp=$('screen-kbd-input');
  var val=inp.value;
  if(!val)return;
  wsSend({t:'text',s:val});
  inp.value='';
  showToast(t('textSent'));
});

/* Touchpad & Scroll Strip */
(function setupTouchpad(){
  var pad=$('touchpad');
  var ptrs=new Map();
  var startAt=0,moved=0,maxTouch=0,accX=0,accY=0,lastY2=null;
  var sens=1.55;
  pad.addEventListener('pointerdown',function(e){
    e.preventDefault();
    pad.setPointerCapture(e.pointerId);
    ptrs.set(e.pointerId,{x:e.clientX,y:e.clientY});
    if(ptrs.size===1){startAt=Date.now();moved=0;maxTouch=1;accX=0;accY=0;}
    else{maxTouch=Math.max(maxTouch,ptrs.size);lastY2=avgY();}
  });
  function avgY(){
    var s=0,c=0;ptrs.forEach(function(v){s+=v.y;c++;});return c?s/c:0;
  }
  pad.addEventListener('pointermove',function(e){
    var prev=ptrs.get(e.pointerId);
    if(!prev)return;
    var dx=e.clientX-prev.x,dy=e.clientY-prev.y;
    prev.x=e.clientX;prev.y=e.clientY;
    moved+=Math.hypot(dx,dy);
    if(ptrs.size===1&&maxTouch===1){
      accX+=dx*sens;accY+=dy*sens;
      var ix=Math.trunc(accX),iy=Math.trunc(accY);
      if(ix!==0||iy!==0){accX-=ix;accY-=iy;wsSend({t:'delta',dx:ix,dy:iy});}
    }else if(ptrs.size>=2){
      var curY=avgY();
      if(lastY2!==null){
        var sdy=Math.trunc((curY-lastY2)*3);
        if(Math.abs(sdy)>=6){wsSend({t:'scroll',dy:sdy});lastY2=curY;}
      }else{lastY2=curY;}
    }
  });
  function up(e){
    if(!ptrs.has(e.pointerId))return;
    ptrs.delete(e.pointerId);
    if(ptrs.size===0){
      var dt=Date.now()-startAt;
      if(dt<240&&moved<12){
        wsSend({t:'click',b:maxTouch>=2?1:0});
      }
      maxTouch=0;lastY2=null;
    }
  }
  pad.addEventListener('pointerup',up);
  pad.addEventListener('pointercancel',up);

  var strip=$('scroll-strip');
  var sy=null;
  strip.addEventListener('pointerdown',function(e){e.preventDefault();strip.setPointerCapture(e.pointerId);sy=e.clientY;});
  strip.addEventListener('pointermove',function(e){
    if(sy===null)return;
    var d=Math.trunc((sy-e.clientY)*4);
    if(Math.abs(d)>=12){wsSend({t:'scroll',dy:d});sy=e.clientY;}
  });
  strip.addEventListener('pointerup',function(){sy=null;});
  strip.addEventListener('pointercancel',function(){sy=null;});
})();

$('btn-lclick').addEventListener('click',function(){wsSend({t:'click',b:0});});
$('btn-rclick').addEventListener('click',function(){wsSend({t:'click',b:1});});

document.querySelectorAll('[data-media]').forEach(function(btn){
  btn.addEventListener('click',function(){wsSend({t:'media',a:btn.getAttribute('data-media')});});
});
$('media-mute').addEventListener('click',function(){wsSend({t:'media',a:'mute'});});
$('vol-slider').addEventListener('input',function(){
  var v=Number(this.value);
  $('vol-label').textContent=v+'%';
  clearTimeout(state.volTimer);
  state.volTimer=setTimeout(function(){wsSend({t:'vol',v:v});},70);
});

document.querySelectorAll('[data-power]').forEach(function(btn){
  var act=btn.getAttribute('data-power');
  var baseLabel=btn.textContent;
  btn.addEventListener('click',function(){
    var now=Date.now();
    if(now<state.armedPower[act]){
      state.armedPower[act]=0;
      btn.classList.remove('arm');
      btn.textContent=baseLabel;
      wsSend({t:'power',a:act,confirm:true});
      showToast(act==='lock'?t('pcLocked'):t('sleepSent'));
    }else{
      state.armedPower[act]=now+3200;
      btn.classList.add('arm');
      btn.textContent=t('tapConfirm');
      setTimeout(function(){
        if(Date.now()>=state.armedPower[act]){btn.classList.remove('arm');btn.textContent=baseLabel;}
      },3300);
    }
  });
});

/* Clipboard Tab */
function handleApiResp(r){
  if(r.status===401){signOutLocal(t('sessExpired'));return Promise.reject(new Error('401'));}
  return r.json();
}
function loadClipboard(){
  fetch('/api/clipboard',{headers:apiHeaders()}).then(handleApiResp).then(function(d){
    if(d.ok)$('clip-remote').textContent=d.text==null?t('emptyClip'):d.text;
  }).catch(function(e){if(!e||e.message!=='401')showToast(t('clipReadErr'));});
}
$('clip-read-btn').addEventListener('click',loadClipboard);
$('clip-copy-btn').addEventListener('click',function(){
  var txt=$('clip-remote').textContent||'';
  if(navigator.clipboard&&navigator.clipboard.writeText){
    navigator.clipboard.writeText(txt).then(function(){showToast(t('copied'));}).catch(fallbackCopy);
  }else{fallbackCopy();}
  function fallbackCopy(){
    var ta=document.createElement('textarea');ta.value=txt;ta.style.position='fixed';ta.style.opacity='0';
    document.body.appendChild(ta);ta.select();
    try{document.execCommand('copy');showToast(t('copied'));}catch(_e){showToast(t('manualCopy'));}
    document.body.removeChild(ta);
  }
});
$('clip-send-btn').addEventListener('click',function(){
  var text=$('clip-send-input').value;
  if(!text)return;
  fetch('/api/clipboard',{
    method:'POST',
    headers:apiHeaders({'Content-Type':'application/json'}),
    body:JSON.stringify({text:text})
  }).then(handleApiResp).then(function(d){
    if(d.ok){showToast(t('clipSent'));$('clip-remote').textContent=text;}
    else showToast(d.error||t('sendErr'));
  }).catch(function(e){if(!e||e.message!=='401')showToast(t('netErr'));});
});
$('clip-clear-btn').addEventListener('click',function(){$('clip-send-input').value='';});

/* Drop Tab */
function isSafeHttpUrl(s){return /^https?:\/\/[^\s<>"{}|\\^`]+$/i.test(s);}
function renderDropList(entries){
  var box=$('drop-list');
  box.textContent='';
  if(!entries.length){
    var empty=document.createElement('div');
    empty.style.cssText='text-align:center;color:var(--muted);padding:30px 12px;font-size:14px';
    empty.textContent=t('dropEmpty');
    box.appendChild(empty);
    return;
  }
  entries.slice().reverse().forEach(function(e){
    var b=document.createElement('div');
    b.className='drop-bubble'+(e.from_self?' self':'');
    var meta=document.createElement('div');
    meta.className='drop-meta';
    var who=document.createElement('span');
    who.textContent=e.sender_device||t('deviceDefault');
    var when=document.createElement('span');
    when.textContent=e.timestamp_unix?new Date(e.timestamp_unix*1000).toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'}):'';
    meta.appendChild(who);meta.appendChild(when);
    var body=document.createElement('div');
    body.className='drop-body';
    var txt=e.text||e.file_name||'';
    if(isSafeHttpUrl(txt.trim())){
      var a=document.createElement('a');
      a.href=txt.trim();a.target='_blank';a.rel='noopener noreferrer';
      a.textContent=txt.trim();
      body.appendChild(a);
    }else{
      body.textContent=txt;
    }
    b.appendChild(meta);b.appendChild(body);
    box.appendChild(b);
  });
  box.scrollTop=box.scrollHeight;
}
function loadDrop(){
  fetch('/api/drop',{headers:apiHeaders()}).then(handleApiResp).then(function(d){
    if(d.ok)renderDropList(d.entries||[]);
  }).catch(function(){});
}
$('drop-refresh-btn').addEventListener('click',loadDrop);
$('drop-form').addEventListener('submit',function(e){
  e.preventDefault();
  var inp=$('drop-input');
  var text=(inp.value||'').trim();
  if(!text)return;
  fetch('/api/drop',{
    method:'POST',
    headers:apiHeaders({'Content-Type':'application/json'}),
    body:JSON.stringify({text:text})
  }).then(handleApiResp).then(function(d){
    if(d.ok){inp.value='';loadDrop();}
    else showToast(d.error||t('dropErr'));
  }).catch(function(e){if(!e||e.message!=='401')showToast(t('netErr'));});
});

/* File Upload Tab */
function appendUploadLog(name,status,ok){
  var item=document.createElement('div');
  item.className='upload-item';
  var left=document.createElement('span');
  left.textContent=name;
  left.style.cssText='overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-weight:600';
  var right=document.createElement('span');
  right.textContent=status;
  right.style.cssText='flex:0 0 auto;font-weight:700;color:'+(ok?'var(--green)':'var(--red)');
  item.appendChild(left);item.appendChild(right);
  $('upload-log').prepend(item);
}
function uploadFiles(fileList){
  var files=Array.prototype.slice.call(fileList||[]);
  if(!files.length)return;
  var idx=0;
  function next(){
    if(idx>=files.length){$('upload-prog-card').classList.add('hidden');return;}
    var f=files[idx++];
    if(f.size>MAX_UPLOAD){
      appendUploadLog(f.name,t('tooLarge'),false);
      next();return;
    }
    $('upload-prog-card').classList.remove('hidden');
    $('upload-prog-name').textContent=f.name;
    $('upload-prog-pct').textContent='0%';
    $('upload-prog-fill').style.width='0%';

    var xhr=new XMLHttpRequest();
    xhr.open('POST','/api/upload?name='+encodeURIComponent(f.name),true);
    xhr.setRequestHeader('X-Velox-Token',state.token);
    xhr.setRequestHeader('X-Velox-Filename',encodeURIComponent(f.name));
    xhr.setRequestHeader('Content-Type','application/octet-stream');
    xhr.upload.onprogress=function(ev){
      if(ev.lengthComputable){
        var p=Math.round((ev.loaded/ev.total)*100);
        $('upload-prog-pct').textContent=p+'%';
        $('upload-prog-fill').style.width=p+'%';
      }
    };
    xhr.onload=function(){
      try{
        var d=JSON.parse(xhr.responseText);
        if(xhr.status===200&&d.ok){appendUploadLog(f.name,t('savedOnPc'),true);showToast(t('fileSent')+f.name);}
        else appendUploadLog(f.name,d.error||(t('errPrefix')+xhr.status),false);
      }catch(_e){appendUploadLog(f.name,t('errPrefix')+xhr.status,false);}
      next();
    };
    xhr.onerror=function(){appendUploadLog(f.name,t('netErr'),false);next();};
    xhr.send(f);
  }
  next();
}

var dz=$('file-dropzone'),fi=$('file-input');
dz.addEventListener('click',function(){fi.click();});
dz.addEventListener('dragover',function(e){e.preventDefault();dz.classList.add('over');});
dz.addEventListener('dragleave',function(){dz.classList.remove('over');});
dz.addEventListener('drop',function(e){
  e.preventDefault();dz.classList.remove('over');
  if(e.dataTransfer&&e.dataTransfer.files)uploadFiles(e.dataTransfer.files);
});
fi.addEventListener('change',function(){uploadFiles(fi.files);fi.value='';});

/* Boot: check saved session or QR ?code= parameter */
var params=new URLSearchParams(location.search);
var qrCode=(params.get('code')||'').replace(/\D/g,'');
if(qrCode.length===6){
  $('pair-code').value=qrCode;
  try{history.replaceState(null,'','/');}catch(_e){}
  doPair(qrCode,detectDeviceName());
}else if(state.token){
  enterApp();
}
})();
</script>
</body>
</html>"#;

// ============================================================================
// Comprehensive Unit & Loopback Integration Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};

    use super::*;
    use crate::protocol::AetherDropKind;

    struct MockHostBridge {
        host_name: String,
        clipboard: Mutex<Option<String>>,
        drops: Mutex<Vec<DropEntry>>,
        uploads: Mutex<Vec<(String, Vec<u8>)>>,
        mouse_moves: Mutex<Vec<(f32, f32)>>,
        mouse_deltas: Mutex<Vec<(i32, i32)>>,
        mouse_buttons: Mutex<Vec<(u8, bool)>>,
        scrolls: Mutex<Vec<i32>>,
        texts: Mutex<Vec<String>>,
        media_actions: Mutex<Vec<String>>,
        volumes: Mutex<Vec<u8>>,
        power_actions: Mutex<Vec<String>>,
        screen_capture_calls: AtomicUsize,
        screen_jpeg_payload: Mutex<Option<Vec<u8>>>,
        muted: AtomicBool,
    }

    impl MockHostBridge {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                host_name: "Studio-PC".to_owned(),
                clipboard: Mutex::new(Some("hello from host clipboard".to_owned())),
                drops: Mutex::new(vec![DropEntry {
                    message_id: "drop-1".to_owned(),
                    sender_device: "Studio-PC".to_owned(),
                    target_device: None,
                    kind: AetherDropKind::Text,
                    text: "Welcome to Velox Drop".to_owned(),
                    file_name: None,
                    file_size: None,
                    sha256_hex: None,
                    timestamp_unix: 1_750_000_000,
                    from_self: true,
                }]),
                uploads: Mutex::new(Vec::new()),
                mouse_moves: Mutex::new(Vec::new()),
                mouse_deltas: Mutex::new(Vec::new()),
                mouse_buttons: Mutex::new(Vec::new()),
                scrolls: Mutex::new(Vec::new()),
                texts: Mutex::new(Vec::new()),
                media_actions: Mutex::new(Vec::new()),
                volumes: Mutex::new(Vec::new()),
                power_actions: Mutex::new(Vec::new()),
                screen_capture_calls: AtomicUsize::new(0),
                screen_jpeg_payload: Mutex::new(Some(vec![0xFF, 0xD8, 0xFF, 0xE0, 0x11, 0x22, 0xFF, 0xD9])),
                muted: AtomicBool::new(false),
            })
        }
    }

    impl WebPortalHostBridge for MockHostBridge {
        fn host_name(&self) -> String {
            self.host_name.clone()
        }

        fn capture_screen_jpeg(&self, _max_width: u32, _quality: u8) -> Option<Vec<u8>> {
            self.screen_capture_calls
                .fetch_add(1, AtomicOrdering::Relaxed);
            self.screen_jpeg_payload
                .lock()
                .ok()
                .and_then(|g| g.clone())
        }

        fn inject_mouse_move_norm(&self, x_norm: f32, y_norm: f32) {
            if let Ok(mut g) = self.mouse_moves.lock() {
                g.push((x_norm, y_norm));
            }
        }

        fn inject_mouse_delta(&self, dx: i32, dy: i32) {
            if let Ok(mut g) = self.mouse_deltas.lock() {
                g.push((dx, dy));
            }
        }

        fn inject_mouse_button(&self, button: u8, down: bool) {
            if let Ok(mut g) = self.mouse_buttons.lock() {
                g.push((button, down));
            }
        }

        fn inject_mouse_scroll(&self, delta_y: i32) {
            if let Ok(mut g) = self.scrolls.lock() {
                g.push(delta_y);
            }
        }

        fn inject_text(&self, text: &str) {
            if let Ok(mut g) = self.texts.lock() {
                g.push(text.to_owned());
            }
        }

        fn inject_media_action(&self, action: &str) {
            if action == "mute" {
                self.muted.fetch_xor(true, AtomicOrdering::Relaxed);
            }
            if let Ok(mut g) = self.media_actions.lock() {
                g.push(action.to_owned());
            }
        }

        fn set_volume_pct(&self, pct: u8) {
            if let Ok(mut g) = self.volumes.lock() {
                g.push(pct);
            }
        }

        fn trigger_power_action(&self, action: &str) {
            if let Ok(mut g) = self.power_actions.lock() {
                g.push(action.to_owned());
            }
        }

        fn read_clipboard_text(&self) -> Option<String> {
            self.clipboard.lock().ok().and_then(|g| g.clone())
        }

        fn write_clipboard_text(&self, text: &str) -> Result<(), String> {
            let mut g = self.clipboard.lock().map_err(|_| "lock".to_owned())?;
            *g = Some(text.to_owned());
            Ok(())
        }

        fn list_drop_messages(&self) -> Vec<DropEntry> {
            self.drops
                .lock()
                .ok()
                .map(|g| g.clone())
                .unwrap_or_default()
        }

        fn send_drop_text(&self, sender_label: &str, text: &str) -> Result<DropEntry, String> {
            let mut g = self.drops.lock().map_err(|_| "lock".to_owned())?;
            let entry = DropEntry {
                message_id: format!("drop-{}", g.len() + 1),
                sender_device: sender_label.to_owned(),
                target_device: Some(self.host_name.clone()),
                kind: if text.starts_with("http://") || text.starts_with("https://") {
                    AetherDropKind::Link
                } else {
                    AetherDropKind::Text
                },
                text: text.to_owned(),
                file_name: None,
                file_size: None,
                sha256_hex: None,
                timestamp_unix: 1_750_000_100,
                from_self: false,
            };
            g.insert(0, entry.clone());
            Ok(entry)
        }

        fn save_uploaded_file(&self, file_name: &str, bytes: &[u8]) -> Result<String, String> {
            let mut g = self.uploads.lock().map_err(|_| "lock".to_owned())?;
            g.push((file_name.to_owned(), bytes.to_vec()));
            Ok(format!(r"C:\Users\Test\Downloads\Velox\{file_name}"))
        }

        fn read_status_summary(&self) -> WebPortalHostStatus {
            WebPortalHostStatus {
                host_name: self.host_name.clone(),
                volume_pct: self
                    .volumes
                    .lock()
                    .ok()
                    .and_then(|v| v.last().copied())
                    .unwrap_or(65),
                muted: self.muted.load(AtomicOrdering::Relaxed),
                now_playing_title: Some("Midnight City".to_owned()),
                now_playing_artist: Some("M83".to_owned()),
                is_playing: true,
                battery_pct: Some(88),
                charging: Some(true),
            }
        }
    }

    async fn http_raw(addr: SocketAddr, request: &[u8]) -> (u16, String, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).await.expect("connect loopback");
        stream.write_all(request).await.expect("write HTTP request");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.expect("read HTTP response");
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP header separator");
        let headers = String::from_utf8_lossy(&raw[..split]).into_owned();
        let status_code = headers
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .expect("parse HTTP status");
        let body = raw[split + 4..].to_vec();
        (status_code, headers, body)
    }

    async fn http_post_json(
        addr: SocketAddr,
        path: &str,
        extra_headers: &str,
        json_body: &str,
    ) -> (u16, String, String) {
        let port = addr.port();
        let req = format!(
            "POST {path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {}\r\n\
             {extra_headers}\r\n\
             {json_body}",
            json_body.len()
        );
        let (code, hdrs, body) = http_raw(addr, req.as_bytes()).await;
        (code, hdrs, String::from_utf8(body).expect("utf8 json body"))
    }

    async fn pair_and_get_token(addr: SocketAddr, code: &str) -> (String, String) {
        let body = format!(r#"{{"code":"{code}","device":"iPhone-Test"}}"#);
        let (status, hdrs, resp_body) = http_post_json(addr, "/api/pair", "", &body).await;
        assert_eq!(status, 200, "pair failed: {hdrs} / {resp_body}");
        let parsed = parse_json_str(&resp_body).expect("parse pair response");
        let JsonVal::Object(fields) = parsed else {
            panic!("expected pair JSON object");
        };
        let token = json_get_str(&fields, "token")
            .expect("token in pair response")
            .to_owned();
        assert_eq!(token.len(), 32);
        // Cookie auth is intentionally removed (prevents RFC 6265 §8.5 cross-port leak).
        assert!(
            !hdrs.to_ascii_lowercase().contains("set-cookie:"),
            "pairing must NOT emit Set-Cookie header: {hdrs}"
        );
        (token, hdrs)
    }

    fn build_masked_client_ws_frame_ex(
        fin: bool,
        opcode: u8,
        payload: &[u8],
        mask: [u8; 4],
    ) -> Vec<u8> {
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push((if fin { 0x80 } else { 0x00 }) | (opcode & 0x0F));
        if payload.len() <= 125 {
            frame.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= usize::from(u16::MAX) {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        frame
    }

    fn build_masked_client_ws_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
        build_masked_client_ws_frame_ex(true, opcode, payload, mask)
    }

    async fn read_server_ws_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut hdr = [0u8; 2];
        stream.read_exact(&mut hdr).await.expect("read ws hdr");
        assert_eq!(hdr[1] & 0x80, 0, "server WS frames must be unmasked");
        let opcode = hdr[0] & 0x0F;
        let len7 = hdr[1] & 0x7F;
        let len: usize = match len7 {
            0..=125 => usize::from(len7),
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).await.expect("read len16");
                usize::from(u16::from_be_bytes(ext))
            }
            127 => {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext).await.expect("read len64");
                u64::from_be_bytes(ext) as usize
            }
            _ => unreachable!(),
        };
        let mut payload = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut payload).await.expect("read payload");
        }
        (opcode, payload)
    }

    #[test]
    fn rfc6455_ws_accept_key_and_base64_vectors() {
        // RFC 4648 Section 10 test vectors.
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");

        // RFC 6455 Section 4.2.2 canonical handshake vector.
        assert_eq!(
            compute_ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn filename_sanitization_rejects_traversal_bidi_and_reserved_names() {
        assert_eq!(
            sanitize_upload_file_name("vacation_photo.jpg").expect("valid filename"),
            "vacation_photo.jpg"
        );
        for bad in [
            "",
            "   ",
            ".",
            "..",
            "../secret.txt",
            r"..\secret.txt",
            "dir/file.txt",
            r"dir\file.txt",
            "a..b.txt",
            "evil\0.png",
            "bidi\u{202E}gpj.exe",
            "ctrl\x07.txt",
            "CON",
            "NUL.txt",
            "COM1.log",
            "trailing.",
            "C:ads.txt",
        ] {
            assert!(
                sanitize_upload_file_name(bad).is_err(),
                "expected rejection for filename {bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn start_rejects_unspecified_and_public_wan_bind_and_generates_qr() {
        let bridge = MockHostBridge::new();
        // Reject 0.0.0.0 and public WAN IPv4 addresses fail-closed for both bind and advertise IPs.
        assert!(WebPortalSession::start(Ipv4Addr::UNSPECIFIED, Arc::clone(&bridge) as _)
            .await
            .is_err());
        assert!(WebPortalSession::start_with_options(
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::UNSPECIFIED,
            Arc::clone(&bridge) as _,
            4,
        )
        .await
        .is_err());
        let wan_ip = Ipv4Addr::new(8, 8, 8, 8);
        assert!(WebPortalSession::start(wan_ip, Arc::clone(&bridge) as _)
            .await
            .is_err());
        assert!(WebPortalSession::start_with_options(
            Ipv4Addr::LOCALHOST,
            wan_ip,
            Arc::clone(&bridge) as _,
            4,
        )
        .await
        .is_err());
        assert!(WebPortalSession::start_with_options(
            wan_ip,
            Ipv4Addr::LOCALHOST,
            Arc::clone(&bridge) as _,
            4,
        )
        .await
        .is_err());

        let session = WebPortalSession::start(Ipv4Addr::LOCALHOST, bridge)
            .await
            .expect("start loopback portal");
        let port = session.local_addr().port();
        assert_eq!(session.local_addr().ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(session.pair_code().len(), 6);
        assert!(session.pair_code().bytes().all(|b| b.is_ascii_digit()));
        assert!(session.pair_url().ends_with(&format!("/?code={}", session.pair_code())));
        assert!(session.qr_code().size >= 21);

        // Landing HTML has strict security headers, i18n auto-detection, 1006 probe, and zero CDN links.
        let (status, hdrs, body) = http_raw(
            session.local_addr(),
            format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes(),
        )
        .await;
        assert_eq!(status, 200);
        assert!(hdrs.contains("X-Content-Type-Options: nosniff"));
        assert!(hdrs.contains("X-Frame-Options: DENY"));
        assert!(hdrs.contains("Referrer-Policy: no-referrer"));
        assert!(hdrs.contains("Cache-Control: no-store"));
        assert!(hdrs.contains("Content-Security-Policy: default-src 'self';"));
        let html = String::from_utf8(body).expect("utf8 html");
        assert!(html.contains("Velox Web"));
        assert!(html.contains("navigator.language"));
        assert!(html.contains("ev.code===1006"));
        assert!(!html.contains("https://cdn"));
        assert!(!html.contains("http://cdn"));

        // Loopback portal also accepts localhost:<port>.
        let (status_lh, _, _) = http_raw(
            session.local_addr(),
            format!("GET / HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n").as_bytes(),
        )
        .await;
        assert_eq!(status_lh, 200);

        session.shutdown().await;
    }

    #[tokio::test]
    async fn pairing_wrong_code_401_and_brute_force_6th_attempt_429() {
        let bridge = MockHostBridge::new();
        let session = WebPortalSession::start(Ipv4Addr::LOCALHOST, bridge)
            .await
            .expect("start portal");
        let addr = session.local_addr();
        let wrong_code = if session.pair_code() == "000000" {
            "999999"
        } else {
            "000000"
        };

        // Attempts 1..=5 with wrong code return 401.
        for attempt in 1..=WEB_PORTAL_MAX_PAIR_FAILURES {
            let (status, _, _) = http_post_json(
                addr,
                "/api/pair",
                "",
                &format!(r#"{{"code":"{wrong_code}","device":"Attacker"}}"#),
            )
            .await;
            assert_eq!(status, 401, "attempt {attempt} should return 401");
        }

        // 6th attempt triggers 429 Too Many Requests even if code is valid!
        let (status6, hdrs6, _) = http_post_json(
            addr,
            "/api/pair",
            "",
            &format!(r#"{{"code":"{}","device":"Attacker"}}"#, session.pair_code()),
        )
        .await;
        assert_eq!(status6, 429, "6th attempt must be rate-limited 429");
        assert!(hdrs6.contains("Retry-After:"));

        session.shutdown().await;
    }

    #[tokio::test]
    async fn unauthenticated_api_ws_401_and_csrf_cookie_only_post_403() {
        let bridge = MockHostBridge::new();
        let session = WebPortalSession::start(Ipv4Addr::LOCALHOST, bridge)
            .await
            .expect("start portal");
        let addr = session.local_addr();
        let port = addr.port();
        let host = format!("127.0.0.1:{port}");

        // Unauthenticated GET & POST -> 401.
        let (st_status, _, _) = http_raw(
            addr,
            format!("GET /api/status HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes(),
        )
        .await;
        assert_eq!(st_status, 401);

        let (st_clip_post, _, _) =
            http_post_json(addr, "/api/clipboard", "", r#"{"text":"unauth"}"#).await;
        assert_eq!(st_clip_post, 401);

        // Unauthenticated WebSocket -> 401 (no 101 upgrade!).
        let (st_ws, _, _) = http_raw(
            addr,
            format!(
                "GET /ws?token=deadbeef HTTP/1.1\r\n\
                 Host: {host}\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            )
            .as_bytes(),
        )
        .await;
        assert_eq!(st_ws, 401);

        // DNS rebinding / mismatched Host header rejected 403 on EVERY HTTP request.
        for bad_host in [
            format!("evil.attacker.com:{port}"),
            "127.0.0.1".to_owned(),
            "127.0.0.1:9".to_owned(),
        ] {
            let (st_host, _, _) = http_raw(
                addr,
                format!("GET / HTTP/1.1\r\nHost: {bad_host}\r\n\r\n").as_bytes(),
            )
            .await;
            assert_eq!(st_host, 403, "Host {bad_host:?} must be rejected 403");
        }

        // Strict HTTP version check: arbitrary HTTP/1.foo rejected 400.
        let (st_ver, _, _) = http_raw(
            addr,
            format!("GET / HTTP/1.foo\r\nHost: {host}\r\n\r\n").as_bytes(),
        )
        .await;
        assert_eq!(st_ver, 400);

        // Pair validly to obtain token (and verify zero Set-Cookie emitted).
        let (token, _) = pair_and_get_token(addr, session.pair_code()).await;

        // Cookie-only GET WITHOUT X-Velox-Token MUST be rejected 401 (cookie auth removed!).
        let (st_get_cookie, _, _) = http_raw(
            addr,
            format!(
                "GET /api/status HTTP/1.1\r\n\
                 Host: {host}\r\n\
                 Cookie: velox_web_sid={token}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await;
        assert_eq!(st_get_cookie, 401, "cookie-only GET must be rejected 401");

        // Cookie-only POST WITHOUT X-Velox-Token MUST be rejected 401.
        let (st_cookie_post, _, _) = http_post_json(
            addr,
            "/api/clipboard",
            &format!("Cookie: velox_web_sid={token}\r\n"),
            r#"{"text":"csrf-attack"}"#,
        )
        .await;
        assert_eq!(st_cookie_post, 401, "cookie-only POST must be rejected 401");

        // Valid X-Velox-Token GET succeeds with 200.
        let (st_get_tok, _, _) = http_raw(
            addr,
            format!(
                "GET /api/status HTTP/1.1\r\n\
                 Host: {host}\r\n\
                 X-Velox-Token: {token}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await;
        assert_eq!(st_get_tok, 200);

        // Cross-origin Origin or Sec-Fetch-Site rejected 403 on POST /api/* (including /api/pair) & GET /ws.
        let (st_origin_pair, _, _) = http_post_json(
            addr,
            "/api/pair",
            "Origin: http://evil.example\r\n",
            &format!(r#"{{"code":"{}","device":"Evil"}}"#, session.pair_code()),
        )
        .await;
        assert_eq!(st_origin_pair, 403);

        for bad_site in ["cross-site", "same-site"] {
            let (st_sfs_post, _, _) = http_post_json(
                addr,
                "/api/clipboard",
                &format!("X-Velox-Token: {token}\r\nSec-Fetch-Site: {bad_site}\r\n"),
                r#"{"text":"blocked"}"#,
            )
            .await;
            assert_eq!(st_sfs_post, 403, "Sec-Fetch-Site {bad_site} must be 403");

            let (st_sfs_ws, _, _) = http_raw(
                addr,
                format!(
                    "GET /ws?token={token} HTTP/1.1\r\n\
                     Host: {host}\r\n\
                     Origin: http://{host}\r\n\
                     Sec-Fetch-Site: {bad_site}\r\n\
                     Upgrade: websocket\r\n\
                     Connection: Upgrade\r\n\
                     Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                     Sec-WebSocket-Version: 13\r\n\r\n"
                )
                .as_bytes(),
            )
            .await;
            assert_eq!(st_sfs_ws, 403, "WS Sec-Fetch-Site {bad_site} must be 403");
        }

        let (st_origin_ws, _, _) = http_raw(
            addr,
            format!(
                "GET /ws?token={token} HTTP/1.1\r\n\
                 Host: {host}\r\n\
                 Origin: http://evil.example:{port}\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            )
            .as_bytes(),
        )
        .await;
        assert_eq!(st_origin_ws, 403, "cross-origin WS must be rejected 403");

        // Same-origin Origin + Sec-Fetch-Site: same-origin succeeds.
        let (st_same_origin, _, _) = http_post_json(
            addr,
            "/api/clipboard",
            &format!(
                "X-Velox-Token: {token}\r\n\
                 Origin: http://{host}\r\n\
                 Sec-Fetch-Site: same-origin\r\n"
            ),
            r#"{"text":"same-origin-ok"}"#,
        )
        .await;
        assert_eq!(st_same_origin, 200);

        // Content-Type: text/plain no-cors POSTs on JSON routes MUST be rejected 415.
        for (path, auth) in [
            ("/api/pair", String::new()),
            ("/api/clipboard", format!("X-Velox-Token: {token}\r\n")),
            ("/api/drop", format!("X-Velox-Token: {token}\r\n")),
            ("/api/logout", format!("X-Velox-Token: {token}\r\n")),
        ] {
            let body = r#"{"text":"plain"}"#;
            let (st_415, _, _) = http_raw(
                addr,
                format!(
                    "POST {path} HTTP/1.1\r\n\
                     Host: {host}\r\n\
                     {auth}\
                     Content-Type: text/plain\r\n\
                     Content-Length: {}\r\n\r\n\
                     {body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await;
            assert_eq!(st_415, 415, "{path} with text/plain must return 415");
        }

        session.shutdown().await;
    }

    #[tokio::test]
    async fn clipboard_drop_and_file_upload_with_sanitization() {
        let bridge = MockHostBridge::new();
        let session = WebPortalSession::start(Ipv4Addr::LOCALHOST, Arc::clone(&bridge) as _)
            .await
            .expect("start portal");
        let addr = session.local_addr();
        let host = format!("127.0.0.1:{}", addr.port());
        let (token, _) = pair_and_get_token(addr, session.pair_code()).await;
        let auth_hdr = format!("X-Velox-Token: {token}\r\n");

        // 1. Clipboard GET & POST.
        let (st_cg, _, body_cg) = http_raw(
            addr,
            format!("GET /api/clipboard HTTP/1.1\r\nHost: {host}\r\n{auth_hdr}\r\n").as_bytes(),
        )
        .await;
        assert_eq!(st_cg, 200);
        assert!(String::from_utf8_lossy(&body_cg).contains("hello from host clipboard"));

        let (st_cp, _, _) = http_post_json(
            addr,
            "/api/clipboard",
            &auth_hdr,
            r#"{"text":"updated from iPhone"}"#,
        )
        .await;
        assert_eq!(st_cp, 200);
        assert_eq!(
            bridge.read_clipboard_text().as_deref(),
            Some("updated from iPhone")
        );

        // 2. Drop GET & POST.
        let (st_dg, _, body_dg) = http_raw(
            addr,
            format!("GET /api/drop HTTP/1.1\r\nHost: {host}\r\n{auth_hdr}\r\n").as_bytes(),
        )
        .await;
        assert_eq!(st_dg, 200);
        assert!(String::from_utf8_lossy(&body_dg).contains("Welcome to Velox Drop"));

        let (st_dp, _, body_dp) = http_post_json(
            addr,
            "/api/drop",
            &auth_hdr,
            r#"{"text":"https://velox.example/demo"}"#,
        )
        .await;
        assert_eq!(st_dp, 200);
        assert!(body_dp.contains("https://velox.example/demo"));
        assert!(body_dp.contains("iPhone-Test"));

        // 3. Valid File Upload.
        let payload = b"PNG-BINARY-TEST-BYTES-123456";
        let mut req = format!(
            "POST /api/upload?name=photo%2001.png HTTP/1.1\r\n\
             Host: {host}\r\n\
             {auth_hdr}\
             Content-Type: application/octet-stream\r\n\
             Content-Length: {}\r\n\r\n",
            payload.len()
        )
        .into_bytes();
        req.extend_from_slice(payload);
        let (st_up, _, body_up) = http_raw(addr, &req).await;
        assert_eq!(st_up, 200);
        assert!(String::from_utf8_lossy(&body_up).contains("photo 01.png"));
        {
            let ups = bridge.uploads.lock().expect("uploads lock");
            assert_eq!(ups.len(), 1);
            assert_eq!(ups[0].0, "photo 01.png");
            assert_eq!(ups[0].1, payload);
        }

        // 4. Traversal / Bidi / Reserved filename uploads MUST be rejected 400.
        for bad_name in [
            "..%2F..%2FWindows%2Fsystem32%2Fevil.dll",
            "evil%00.png",
            "bad%E2%80%AE.exe",
            "CON.txt",
        ] {
            let bad_req = format!(
                "POST /api/upload?name={bad_name} HTTP/1.1\r\n\
                 Host: {host}\r\n\
                 {auth_hdr}\
                 Content-Length: 4\r\n\r\nDATA"
            );
            let (st_bad, _, _) = http_raw(addr, bad_req.as_bytes()).await;
            assert_eq!(st_bad, 400, "filename {bad_name} must be rejected 400");
        }

        // 5. Oversized Content-Length (> 25 MiB) rejected 413 immediately.
        let huge_len = MAX_WEB_PORTAL_UPLOAD_BYTES + 1;
        let huge_req = format!(
            "POST /api/upload?name=huge.bin HTTP/1.1\r\n\
             Host: {host}\r\n\
             {auth_hdr}\
             Content-Length: {huge_len}\r\n\r\n"
        );
        let (st_huge, _, _) = http_raw(addr, huge_req.as_bytes()).await;
        assert_eq!(st_huge, 413);

        session.shutdown().await;
    }

    #[tokio::test]
    async fn websocket_upgrade_input_commands_binary_jpeg_screen_and_cancel() {
        let bridge = MockHostBridge::new();
        let session = WebPortalSession::start(Ipv4Addr::LOCALHOST, Arc::clone(&bridge) as _)
            .await
            .expect("start portal");
        let addr = session.local_addr();
        let host = format!("127.0.0.1:{}", addr.port());
        let (token, _) = pair_and_get_token(addr, session.pair_code()).await;

        // Open TCP stream and perform RFC 6455 Upgrade.
        let mut ws = TcpStream::connect(addr).await.expect("connect ws");
        let req = format!(
            "GET /ws?token={token} HTTP/1.1\r\n\
             Host: {host}\r\n\
             Origin: http://{host}\r\n\
             Sec-Fetch-Site: same-origin\r\n\
             Upgrade: websocket\r\n\
             Connection: keep-alive, Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        ws.write_all(req.as_bytes()).await.expect("send ws upgrade");

        let mut resp_buf = Vec::new();
        let mut byte = [0u8; 1];
        while !resp_buf.ends_with(b"\r\n\r\n") {
            ws.read_exact(&mut byte).await.expect("read ws 101");
            resp_buf.push(byte[0]);
            assert!(resp_buf.len() < 2048);
        }
        let resp_str = String::from_utf8(resp_buf).expect("utf8 101");
        assert!(resp_str.starts_with("HTTP/1.1 101 Switching Protocols\r\n"));
        assert!(resp_str.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"));

        // Initial status text frame arrives on connect.
        let (op0, p0) = tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws))
            .await
            .expect("initial status frame");
        assert_eq!(op0, 0x1);
        let init_status = String::from_utf8(p0).expect("utf8 status");
        assert!(init_status.contains("Studio-PC"));
        assert_eq!(session.connected_clients(), 1);

        // Screen capture MUST NOT have been called yet (0% CPU until subscribed!).
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            bridge.screen_capture_calls.load(AtomicOrdering::Relaxed),
            0,
            "capture_screen_jpeg must not run before screen:on"
        );

        // Send masked text frames: mouse move, delta, click, scroll, text, media, vol, power, ping.
        let mask = [0x37, 0xFA, 0x21, 0x3D];
        for cmd in [
            r#"{"t":"move","x":0.25,"y":0.75}"#,
            r#"{"t":"delta","dx":14,"dy":-8}"#,
            r#"{"t":"click","b":0}"#,
            r#"{"t":"scroll","dy":-120}"#,
            r#"{"t":"text","s":"Velox!"}"#,
            r#"{"t":"media","a":"play_pause"}"#,
            r#"{"t":"vol","v":82}"#,
            r#"{"t":"power","a":"lock","confirm":true}"#,
            r#"{"t":"ping"}"#,
        ] {
            let frame = build_masked_client_ws_frame(0x1, cmd.as_bytes(), mask);
            ws.write_all(&frame).await.expect("write cmd frame");
        }

        // Wait until we receive the {"t":"pong"} text frame (proves all preceding commands ran).
        let mut saw_pong = false;
        for _ in 0..4 {
            let (op, payload) =
                tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws))
                    .await
                    .expect("read ws reply");
            if op == 0x1 && String::from_utf8_lossy(&payload).contains("\"pong\"") {
                saw_pong = true;
                break;
            }
        }
        assert!(saw_pong, "expected pong reply after commands");

        assert_eq!(*bridge.mouse_moves.lock().expect("lock"), vec![(0.25, 0.75)]);
        assert_eq!(*bridge.mouse_deltas.lock().expect("lock"), vec![(14, -8)]);
        assert_eq!(
            *bridge.mouse_buttons.lock().expect("lock"),
            vec![(0, true), (0, false)]
        );
        assert_eq!(*bridge.scrolls.lock().expect("lock"), vec![-120]);
        assert_eq!(*bridge.texts.lock().expect("lock"), vec!["Velox!".to_owned()]);
        assert_eq!(
            *bridge.media_actions.lock().expect("lock"),
            vec!["play_pause".to_owned()]
        );
        assert_eq!(*bridge.volumes.lock().expect("lock"), vec![82]);
        assert_eq!(
            *bridge.power_actions.lock().expect("lock"),
            vec!["lock".to_owned()]
        );

        // Subscribe to Screen tab -> must receive binary JPEG frame!
        let sub_on = build_masked_client_ws_frame(
            0x1,
            br#"{"t":"screen","on":true,"w":960,"q":70,"fps":15}"#,
            mask,
        );
        ws.write_all(&sub_on).await.expect("write screen on");

        let (bin_op, jpeg_bytes) =
            tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws))
                .await
                .expect("binary jpeg frame");
        assert_eq!(bin_op, 0x2, "expected binary WS frame for JPEG");
        assert_eq!(jpeg_bytes, vec![0xFF, 0xD8, 0xFF, 0xE0, 0x11, 0x22, 0xFF, 0xD9]);
        assert!(bridge.screen_capture_calls.load(AtomicOrdering::Relaxed) >= 1);

        // Turn screen off and verify RFC 6455 Ping -> Pong control frame works.
        let sub_off = build_masked_client_ws_frame(0x1, br#"{"t":"screen","on":false}"#, mask);
        ws.write_all(&sub_off).await.expect("write screen off");
        let ping_ctl = build_masked_client_ws_frame(0x9, b"hello", mask);
        ws.write_all(&ping_ctl).await.expect("write ws ping");

        let mut got_ctrl_pong = false;
        for _ in 0..4 {
            let (op, payload) =
                tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws))
                    .await
                    .expect("read pong");
            if op == 0xA && payload == b"hello" {
                got_ctrl_pong = true;
                break;
            }
        }
        assert!(got_ctrl_pong, "expected RFC 6455 Pong control frame");

        // Cancel handle cleanly shuts down portal and closes listening port.
        let cancel_handle = session.cancel_handle();
        assert!(!cancel_handle.is_cancelled());
        session.shutdown().await;
        assert!(cancel_handle.is_cancelled());
        tokio::time::timeout(Duration::from_secs(1), cancel_handle.wait_cancelled())
            .await
            .expect("wait_cancelled must return immediately");
        assert!(
            TcpStream::connect(addr).await.is_err(),
            "listener port must be closed after shutdown"
        );
    }

    #[tokio::test]
    async fn ws_unmasked_frame_returns_1002_and_logout_revokes_active_ws() {
        let bridge = MockHostBridge::new();
        let session = WebPortalSession::start(Ipv4Addr::LOCALHOST, bridge)
            .await
            .expect("start portal");
        let addr = session.local_addr();
        let host = format!("127.0.0.1:{}", addr.port());
        let (token, _) = pair_and_get_token(addr, session.pair_code()).await;

        // 1. Connect WS and send an ILLEGAL unmasked client frame -> must receive Close 1002!
        let mut ws1 = TcpStream::connect(addr).await.expect("connect ws1");
        let upgrade = format!(
            "GET /ws?token={token} HTTP/1.1\r\n\
             Host: {host}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        ws1.write_all(upgrade.as_bytes()).await.expect("upgrade ws1");
        let mut hdr = Vec::new();
        let mut b = [0u8; 1];
        while !hdr.ends_with(b"\r\n\r\n") {
            ws1.read_exact(&mut b).await.expect("read 101");
            hdr.push(b[0]);
        }
        // Drain initial status frame.
        let (op0, _) = tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws1))
            .await
            .expect("initial status");
        assert_eq!(op0, 0x1);
        assert_eq!(session.connected_clients(), 1);

        // Send unmasked client text frame (RFC 6455 violation: MASK bit = 0).
        ws1.write_all(&[0x81, 0x02, b'{', b'}'])
            .await
            .expect("write unmasked frame");
        let (close_op, close_payload) =
            tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws1))
                .await
                .expect("close 1002 frame");
        assert_eq!(close_op, 0x8, "server must close on unmasked client frame");
        assert_eq!(close_payload, 1002u16.to_be_bytes());
        drop(ws1);

        // Wait briefly for connected_clients guard to decrement back to 0.
        for _ in 0..20 {
            if session.connected_clients() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(session.connected_clients(), 0);

        // 2. Connect WS again and verify POST /api/logout immediately sends Close 1008.
        let mut ws2 = TcpStream::connect(addr).await.expect("connect ws2");
        ws2.write_all(upgrade.as_bytes()).await.expect("upgrade ws2");
        hdr.clear();
        while !hdr.ends_with(b"\r\n\r\n") {
            ws2.read_exact(&mut b).await.expect("read 101");
            hdr.push(b[0]);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws2))
            .await
            .expect("initial status ws2");

        let (st_out, _, _) = http_raw(
            addr,
            format!(
                "POST /api/logout HTTP/1.1\r\n\
                 Host: {host}\r\n\
                 X-Velox-Token: {token}\r\n\
                 Content-Length: 0\r\n\r\n"
            )
            .as_bytes(),
        )
        .await;
        assert_eq!(st_out, 200);

        let (rev_op, rev_payload) =
            tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws2))
                .await
                .expect("close 1008 on logout");
        assert_eq!(rev_op, 0x8);
        assert_eq!(rev_payload, 1008u16.to_be_bytes());

        session.shutdown().await;
    }

    #[tokio::test]
    async fn upload_preserves_plus_char_and_rejects_conflicting_filename_headers() {
        let bridge = MockHostBridge::new();
        let session = WebPortalSession::start(Ipv4Addr::LOCALHOST, Arc::clone(&bridge) as _)
            .await
            .expect("start portal");
        let addr = session.local_addr();
        let host = format!("127.0.0.1:{}", addr.port());
        let (token, _) = pair_and_get_token(addr, session.pair_code()).await;

        let req = format!(
            "POST /api/upload?name=C%2B%2B.txt HTTP/1.1\r\n\
             Host: {host}\r\n\
             X-Velox-Token: {token}\r\n\
             X-Velox-Filename: C++.txt\r\n\
             Content-Length: 3\r\n\r\nabc"
        );
        let (st, _, _) = http_raw(addr, req.as_bytes()).await;
        assert_eq!(st, 200);
        assert_eq!(bridge.uploads.lock().expect("lock")[0].0, "C++.txt");

        let conflict = format!(
            "POST /api/upload?name=a.txt HTTP/1.1\r\n\
             Host: {host}\r\n\
             X-Velox-Token: {token}\r\n\
             X-Velox-Filename: b.txt\r\n\
             Content-Length: 3\r\n\r\nabc"
        );
        let (st_c, _, _) = http_raw(addr, conflict.as_bytes()).await;
        assert_eq!(st_c, 400);

        session.shutdown().await;
    }

    #[tokio::test]
    async fn max_sessions_evicts_oldest_idle_session() {
        let bridge = MockHostBridge::new();
        let session = WebPortalSession::start_with_options(
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::LOCALHOST,
            bridge,
            2,
        )
        .await
        .expect("start portal with max_sessions=2");
        let addr = session.local_addr();
        let host = format!("127.0.0.1:{}", addr.port());

        let (tok1, _) = pair_and_get_token(addr, session.pair_code()).await;
        tokio::time::sleep(Duration::from_millis(15)).await;
        let (tok2, _) = pair_and_get_token(addr, session.pair_code()).await;
        tokio::time::sleep(Duration::from_millis(15)).await;
        // Pairing a 3rd session must evict tok1 (oldest idle).
        let (tok3, _) = pair_and_get_token(addr, session.pair_code()).await;

        let (st1, _, _) = http_raw(
            addr,
            format!("GET /api/status HTTP/1.1\r\nHost: {host}\r\nX-Velox-Token: {tok1}\r\n\r\n")
                .as_bytes(),
        )
        .await;
        assert_eq!(st1, 401, "oldest session tok1 must be evicted");

        for tok in [&tok2, &tok3] {
            let (st, _, _) = http_raw(
                addr,
                format!(
                    "GET /api/status HTTP/1.1\r\nHost: {host}\r\nX-Velox-Token: {tok}\r\n\r\n"
                )
                .as_bytes(),
            )
            .await;
            assert_eq!(st, 200, "newer sessions must remain valid");
        }

        session.shutdown().await;
    }

    #[test]
    fn pair_throttle_global_lockout_and_never_evicts_active_locks() {
        let bridge = MockHostBridge::new();
        let state = PortalState {
            pair_code: "123456".to_owned(),
            allowed_hosts: vec!["127.0.0.1:8080".to_owned()],
            bridge,
            max_sessions: 4,
            cancel: WebPortalCancelHandle::new(),
            connected_clients: Arc::new(AtomicU32::new(0)),
            sessions: Mutex::new(Vec::new()),
            pair_throttle: Mutex::new(PairThrottleState::default()),
            action_guards: Mutex::new(ActionCooldowns::default()),
            screen_capture_sem: Arc::new(Semaphore::new(1)),
            ws_sem: Arc::new(Semaphore::new(WEB_PORTAL_MAX_CONCURRENT_WS)),
        };

        // 15 failed attempts spread across 5 different IPs (3 each, below per-IP cap of 5)
        // MUST trigger global lockout on the 16th attempt from a brand-new IP even with valid code!
        for i in 0..WEB_PORTAL_MAX_GLOBAL_PAIR_FAILURES {
            let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, (i / 3 + 1) as u8));
            assert!(matches!(
                state.try_pair(ip, "000000", "Bot"),
                PairCheckResult::InvalidCode
            ));
        }
        let fresh_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 99));
        assert!(matches!(
            state.try_pair(fresh_ip, "123456", "Legit"),
            PairCheckResult::RateLimited { .. }
        ));

        // Reset global lockout and saturate all 256 per-IP slots with active locks.
        let now = Instant::now();
        {
            let mut throttle = state.pair_throttle.lock().expect("throttle lock");
            throttle.global_failures.clear();
            throttle.global_locked_until = None;
            throttle.per_ip.clear();
            for idx in 0..MAX_TRACKED_THROTTLE_IPS {
                let ip = IpAddr::V4(Ipv4Addr::new(
                    192,
                    168,
                    (idx / 250) as u8,
                    (idx % 250 + 1) as u8,
                ));
                throttle.per_ip.insert(
                    ip,
                    PairThrottleEntry {
                        window_start: now,
                        failures: WEB_PORTAL_MAX_PAIR_FAILURES,
                        locked_until: Some(now + Duration::from_secs(120)),
                    },
                );
            }
            prune_pair_throttle(
                &mut throttle.per_ip,
                now,
                Duration::from_secs(WEB_PORTAL_PAIR_WINDOW_SECS),
            );
            assert_eq!(
                throttle.per_ip.len(),
                MAX_TRACKED_THROTTLE_IPS,
                "prune_pair_throttle must NEVER evict actively locked entries"
            );
        }

        // With all 256 slots actively locked, a 257th IP MUST receive RateLimited globally!
        let ip_257 = IpAddr::V4(Ipv4Addr::new(192, 168, 99, 99));
        assert!(matches!(
            state.try_pair(ip_257, "123456", "Overflow"),
            PairCheckResult::RateLimited { .. }
        ));
    }

    #[tokio::test]
    async fn ws_fragmentation_bomb_closes_1009_and_disconnect_releases_stuck_buttons() {
        let bridge = MockHostBridge::new();
        let session = WebPortalSession::start(Ipv4Addr::LOCALHOST, Arc::clone(&bridge) as _)
            .await
            .expect("start portal");
        let addr = session.local_addr();
        let host = format!("127.0.0.1:{}", addr.port());
        let (token, _) = pair_and_get_token(addr, session.pair_code()).await;
        let upgrade = format!(
            "GET /ws?token={token} HTTP/1.1\r\n\
             Host: {host}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        let mask = [0x12, 0x34, 0x56, 0x78];

        // 1. Stuck mouse button release: press button 0 & 1 down, then abruptly drop socket!
        let mut ws1 = TcpStream::connect(addr).await.expect("connect ws1");
        ws1.write_all(upgrade.as_bytes()).await.expect("upgrade ws1");
        let mut hdr = Vec::new();
        let mut b = [0u8; 1];
        while !hdr.ends_with(b"\r\n\r\n") {
            ws1.read_exact(&mut b).await.expect("read 101");
            hdr.push(b[0]);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws1))
            .await
            .expect("init status");
        for cmd in [
            r#"{"t":"btn","b":0,"down":true}"#,
            r#"{"t":"btn","b":1,"down":true}"#,
            r#"{"t":"ping"}"#,
        ] {
            ws1.write_all(&build_masked_client_ws_frame(0x1, cmd.as_bytes(), mask))
                .await
                .expect("send btn");
        }
        let (op, _) = tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws1))
            .await
            .expect("pong after btn down");
        assert_eq!(op, 0x1);
        // Abruptly close TCP without sending down:false!
        drop(ws1);

        for _ in 0..40 {
            if session.connected_clients() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let btns = bridge.mouse_buttons.lock().expect("btns").clone();
        assert_eq!(btns, vec![(0, true), (1, true), (0, false), (1, false)]);

        // 2. Fragmentation bomb: > 32 fragments MUST close immediately with code 1009.
        let mut ws2 = TcpStream::connect(addr).await.expect("connect ws2");
        ws2.write_all(upgrade.as_bytes()).await.expect("upgrade ws2");
        hdr.clear();
        while !hdr.ends_with(b"\r\n\r\n") {
            ws2.read_exact(&mut b).await.expect("read 101");
            hdr.push(b[0]);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws2))
            .await
            .expect("init status ws2");

        // Send 1 initial non-FIN frame + 32 continuation frames (33 total > MAX_WS_FRAGMENTS=32).
        ws2.write_all(&build_masked_client_ws_frame_ex(false, 0x1, b"{", mask))
            .await
            .expect("send frag 1");
        for _ in 0..MAX_WS_FRAGMENTS {
            let _ = ws2
                .write_all(&build_masked_client_ws_frame_ex(false, 0x0, b"", mask))
                .await;
        }
        let (close_op, close_payload) =
            tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut ws2))
                .await
                .expect("close 1009 on frag bomb");
        assert_eq!(close_op, 0x8);
        assert_eq!(close_payload, 1009u16.to_be_bytes());
        drop(ws2);

        // 3. HTTP Semaphore(16) permit is released on WS upgrade: open 16 live WS connections
        //    and confirm an HTTP GET /api/status STILL succeeds immediately!
        let mut live_ws = Vec::with_capacity(WEB_PORTAL_MAX_CONCURRENT_CONNS);
        for _ in 0..WEB_PORTAL_MAX_CONCURRENT_CONNS {
            let mut s = TcpStream::connect(addr).await.expect("connect ws pool");
            s.write_all(upgrade.as_bytes()).await.expect("upgrade");
            let mut h = Vec::new();
            while !h.ends_with(b"\r\n\r\n") {
                s.read_exact(&mut b).await.expect("read 101");
                h.push(b[0]);
            }
            let _ = tokio::time::timeout(Duration::from_secs(2), read_server_ws_frame(&mut s))
                .await
                .expect("init status");
            live_ws.push(s);
        }
        let (st_http, _, _) = tokio::time::timeout(
            Duration::from_secs(2),
            http_raw(
                addr,
                format!(
                    "GET /api/status HTTP/1.1\r\nHost: {host}\r\nX-Velox-Token: {token}\r\n\r\n"
                )
                .as_bytes(),
            ),
        )
        .await
        .expect("HTTP request must not starve behind active WS connections");
        assert_eq!(st_http, 200);

        // 4. Dedicated WS semaphore bounds live WS connections to WEB_PORTAL_MAX_CONCURRENT_WS:
        //    a 17th concurrent WS attempt with the same valid token must be rejected with 429.
        let (st_ws_cap, _, _) = tokio::time::timeout(
            Duration::from_secs(2),
            http_raw(addr, upgrade.as_bytes()),
        )
        .await
        .expect("17th WS must return 429 instead of hanging or exhausting tasks");
        assert_eq!(st_ws_cap, 429);

        drop(live_ws);
        session.shutdown().await;
    }
}
