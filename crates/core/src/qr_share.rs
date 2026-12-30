//! Zero-install Share by QR Code LAN HTTP server.
//!
//! Spins up a hardened, ephemeral HTTP/1.1 server bound to a local LAN interface so any device
//! on the same network can scan a QR code and download a file or copy text with zero app install.

use std::fmt::Write as _;
use std::io::Read as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ring::rand::{SecureRandom, SystemRandom};
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Semaphore};

use crate::file_sync::{ensure_no_reparse_in_path_chain, is_forbidden_sensitive_transfer_path};
use crate::qr::{QrCode, QrError};
use crate::settings::is_forbidden_display_char;

/// Default QR share session lifetime (`600` seconds = 10 minutes).
pub const DEFAULT_QR_SHARE_TTL_SECS: u64 = 600;

/// Default maximum downloads allowed before the share session auto-expires (`20`).
pub const DEFAULT_QR_SHARE_MAX_DOWNLOADS: u32 = 20;

/// Maximum UTF-8 byte length accepted for a shared text payload (`256 KiB`).
pub const MAX_QR_SHARE_TEXT_BYTES: usize = 256 * 1024;

/// Maximum accepted HTTP request head size (`4 KiB`).
pub const MAX_QR_SHARE_HTTP_REQUEST_BYTES: usize = 4 * 1024;

/// Maximum time allowed to read an HTTP request from a client (`5` seconds).
pub const QR_SHARE_READ_TIMEOUT_SECS: u64 = 5;

/// Maximum concurrent HTTP connections served simultaneously (`8`).
pub const QR_SHARE_MAX_CONCURRENT_CONNS: usize = 8;

const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const WRITE_CHUNK_TIMEOUT: Duration = Duration::from_secs(10);
const TOKEN_RANDOM_BYTES: usize = 16; // 128-bit CSPRNG token -> 32 hex chars

/// Errors returned while validating a payload or starting a [`QrShareSession`].
#[derive(Debug, Error)]
pub enum QrShareError {
    #[error("invalid QR share payload: {0}")]
    InvalidPayload(String),
    #[error("forbidden or unsafe share path: {0}")]
    ForbiddenPath(String),
    #[error("failed to encode QR code: {0}")]
    QrEncode(#[from] QrError),
    #[error("CSPRNG token generation failed")]
    RngFailed,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Content served by an ephemeral [`QrShareSession`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrSharePayload {
    Text {
        title: String,
        content: String,
    },
    File {
        path: PathBuf,
        file_name: String,
        size: u64,
    },
}

impl QrSharePayload {
    /// Creates a validated text share payload.
    pub fn text(title: impl Into<String>, content: impl Into<String>) -> Result<Self, QrShareError> {
        let payload = Self::Text {
            title: title.into(),
            content: content.into(),
        };
        payload.validate()?;
        Ok(payload)
    }

    /// Creates a validated file share payload, rejecting symlinks/reparse points, directories,
    /// and sensitive OS/credential paths.
    pub fn from_file(path: impl Into<PathBuf>) -> Result<Self, QrShareError> {
        let path = path.into();
        let meta = validate_share_file_path(&path)?;
        let raw_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| QrShareError::InvalidPayload("file has non-UTF8 or missing name".to_owned()))?;
        let file_name = sanitize_share_file_name(raw_name)?;
        Ok(Self::File {
            path,
            file_name,
            size: meta.len(),
        })
    }

    /// Validates payload invariants (re-checking file safety when sharing a file).
    pub fn validate(&self) -> Result<(), QrShareError> {
        match self {
            Self::Text { title, content } => {
                if title.len() > 160 {
                    return Err(QrShareError::InvalidPayload(
                        "title exceeds 160 bytes".to_owned(),
                    ));
                }
                if content.is_empty() || content.len() > MAX_QR_SHARE_TEXT_BYTES {
                    return Err(QrShareError::InvalidPayload(format!(
                        "text content must be 1..={MAX_QR_SHARE_TEXT_BYTES} bytes"
                    )));
                }
                if content.contains('\0') {
                    return Err(QrShareError::InvalidPayload(
                        "text content must not contain NUL".to_owned(),
                    ));
                }
                Ok(())
            }
            Self::File {
                path,
                file_name,
                ..
            } => {
                let _ = validate_share_file_path(path)?;
                let _ = sanitize_share_file_name(file_name)?;
                Ok(())
            }
        }
    }
}

/// Cloneable, level-triggered cancellation handle for an active [`QrShareSession`].
#[derive(Debug, Clone)]
pub struct QrShareCancelHandle {
    tx: watch::Sender<bool>,
    rx: watch::Receiver<bool>,
}

impl QrShareCancelHandle {
    fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self { tx, rx }
    }

    /// Signals cancellation to the session and all waiters (level-triggered, idempotent).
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

/// Active ephemeral LAN HTTP server hosting a single [`QrSharePayload`] behind a 128-bit
/// constant-time-verified URL token.
pub struct QrShareSession {
    pub url: String,
    pub qr_code: QrCode,
    pub local_addr: SocketAddr,
    pub expires_at: Instant,
    pub expires_at_unix: u64,
    pub max_downloads: u32,
    cancel: QrShareCancelHandle,
    download_count: Arc<AtomicU32>,
    server_task: Option<tokio::task::JoinHandle<()>>,
}

struct SharedState {
    token: String,
    payload: QrSharePayload,
    expires_at: Instant,
    max_downloads: u32,
    cancel: QrShareCancelHandle,
    download_count: Arc<AtomicU32>,
}

impl SharedState {
    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn cancel(&self) {
        self.cancel.cancel();
    }
}

impl QrShareSession {
    /// Starts a QR share server bound exclusively to `lan_ip:0` using the default `600s` TTL and
    /// `20` max downloads, advertising `http://<lan_ip>:<port>/s/<token>`.
    pub async fn start(
        payload: QrSharePayload,
        lan_ip: Ipv4Addr,
    ) -> Result<Self, QrShareError> {
        Self::start_with_options(
            payload,
            lan_ip,
            lan_ip,
            Duration::from_secs(DEFAULT_QR_SHARE_TTL_SECS),
            DEFAULT_QR_SHARE_MAX_DOWNLOADS,
        )
        .await
    }

    /// Starts a QR share server with explicit bind IP, advertised LAN IP, TTL, and download cap.
    ///
    /// Both `bind_ip` and `advertise_ip` must be private LAN, link-local, or loopback IPv4
    /// addresses (public WAN IPv4 and `0.0.0.0` are rejected fail-closed).
    pub async fn start_with_options(
        payload: QrSharePayload,
        bind_ip: Ipv4Addr,
        advertise_ip: Ipv4Addr,
        ttl: Duration,
        max_downloads: u32,
    ) -> Result<Self, QrShareError> {
        payload.validate()?;
        if !is_allowed_lan_ipv4(bind_ip) {
            return Err(QrShareError::InvalidPayload(
                "bind_ip must be a private LAN, link-local, or loopback IPv4 address (0.0.0.0 and public WAN IPs are disallowed)".to_owned(),
            ));
        }
        if !is_allowed_lan_ipv4(advertise_ip) {
            return Err(QrShareError::InvalidPayload(
                "advertise_ip must be a private LAN, link-local, or loopback IPv4 address (0.0.0.0 and public WAN IPs are disallowed)".to_owned(),
            ));
        }
        if ttl.is_zero() {
            return Err(QrShareError::InvalidPayload(
                "TTL must be greater than zero".to_owned(),
            ));
        }
        if max_downloads == 0 {
            return Err(QrShareError::InvalidPayload(
                "max_downloads must be greater than zero".to_owned(),
            ));
        }

        let token = generate_token_hex()?;
        let listener = TcpListener::bind(SocketAddr::from((bind_ip, 0))).await?;
        let local_addr = listener.local_addr()?;

        let url = format!("http://{advertise_ip}:{}/s/{token}", local_addr.port());
        let qr_code = QrCode::encode(url.as_bytes())?;

        let now = Instant::now();
        let expires_at = now + ttl;
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let expires_at_unix = now_unix.saturating_add(ttl.as_secs());

        let cancel = QrShareCancelHandle::new();
        let download_count = Arc::new(AtomicU32::new(0));

        let state = Arc::new(SharedState {
            token,
            payload,
            expires_at,
            max_downloads,
            cancel: cancel.clone(),
            download_count: Arc::clone(&download_count),
        });

        let server_task = tokio::spawn(run_accept_loop(listener, state));

        Ok(Self {
            url,
            qr_code,
            local_addr,
            expires_at,
            expires_at_unix,
            max_downloads,
            cancel,
            download_count,
            server_task: Some(server_task),
        })
    }

    /// Returns the number of completed/started downloads served so far.
    pub fn download_count(&self) -> u32 {
        self.download_count.load(Ordering::Acquire)
    }

    /// Returns `true` while the share session has not been cancelled, expired, or exhausted.
    pub fn is_active(&self) -> bool {
        !self.cancel.is_cancelled()
            && Instant::now() < self.expires_at
            && self.download_count() < self.max_downloads
    }

    /// Remaining seconds until TTL expiration (0 if expired).
    pub fn remaining_secs(&self) -> u64 {
        self.expires_at
            .saturating_duration_since(Instant::now())
            .as_secs()
    }

    /// Returns a cloneable, level-triggered cancellation handle.
    pub fn cancel_handle(&self) -> QrShareCancelHandle {
        self.cancel.clone()
    }

    /// Cancels the share session immediately, causing the listener task to stop and close its port.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Cancels the session and awaits clean shutdown of the background accept loop.
    pub async fn shutdown(mut self) {
        self.cancel();
        if let Some(handle) = self.server_task.take() {
            let _ = handle.await;
        }
    }
}

impl Drop for QrShareSession {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn is_allowed_lan_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || ip.is_loopback()
}

fn generate_token_hex() -> Result<String, QrShareError> {
    let rng = SystemRandom::new();
    let mut bytes = [0u8; TOKEN_RANDOM_BYTES];
    rng.fill(&mut bytes).map_err(|_| QrShareError::RngFailed)?;
    let mut hex = String::with_capacity(TOKEN_RANDOM_BYTES * 2);
    for b in bytes {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn validate_share_file_path(path: &std::path::Path) -> Result<std::fs::Metadata, QrShareError> {
    if is_forbidden_sensitive_transfer_path(path) {
        return Err(QrShareError::ForbiddenPath(
            "sensitive OS or credential path disallowed".to_owned(),
        ));
    }
    ensure_no_reparse_in_path_chain(path)
        .map_err(|e| QrShareError::ForbiddenPath(e.to_string()))?;
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(QrShareError::ForbiddenPath(
            "target must be a regular file (symlinks and directories are disallowed)".to_owned(),
        ));
    }
    Ok(meta)
}

fn sanitize_share_file_name(raw: &str) -> Result<String, QrShareError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 255
        || trimmed == "."
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(is_forbidden_display_char)
    {
        return Err(QrShareError::InvalidPayload(
            "unsafe or invalid file_name".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

async fn run_accept_loop(listener: TcpListener, state: Arc<SharedState>) {
    let sem = Arc::new(Semaphore::new(QR_SHARE_MAX_CONCURRENT_CONNS));
    let deadline = tokio::time::Instant::from_std(state.expires_at);
    let mut cancel_rx = state.cancel.rx.clone();

    loop {
        if *cancel_rx.borrow_and_update()
            || state.download_count.load(Ordering::Acquire) >= state.max_downloads
        {
            break;
        }
        tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow_and_update() {
                    break;
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                state.cancel();
                break;
            }
            accepted = listener.accept() => {
                let Ok((stream, _peer)) = accepted else {
                    break;
                };
                let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let conn_state = Arc::clone(&state);
                tokio::spawn(async move {
                    let _permit = permit;
                    handle_connection(stream, conn_state).await;
                });
            }
        }
    }
}

enum Route {
    Landing,
    Download,
    NotFound,
}

async fn handle_connection(mut stream: TcpStream, state: Arc<SharedState>) {
    let _ = stream.set_nodelay(true);

    let read_res = tokio::time::timeout(
        Duration::from_secs(QR_SHARE_READ_TIMEOUT_SECS),
        read_http_head(&mut stream),
    )
    .await;

    let Ok(Ok(req_bytes)) = read_res else {
        return;
    };

    if state.is_cancelled() || Instant::now() >= state.expires_at {
        let _ = write_not_found(&mut stream).await;
        return;
    }

    let route = parse_and_authorize_route(&req_bytes, &state.token);
    match route {
        Route::Landing => {
            let html = render_landing_html(&state.payload, &state.token);
            let header = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/html; charset=utf-8\r\n\
                 Content-Length: {}\r\n\
                 Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 Cache-Control: no-store\r\n\
                 Referrer-Policy: no-referrer\r\n\
                 Connection: close\r\n\r\n",
                html.len()
            );
            let _ = write_all_timed(&mut stream, header.as_bytes()).await;
            let _ = write_all_timed(&mut stream, html.as_bytes()).await;
        }
        Route::Download => {
            let Some(prev_count) = try_reserve_download(&state.download_count, state.max_downloads)
            else {
                state.cancel();
                let _ = write_not_found(&mut stream).await;
                return;
            };
            serve_download(&mut stream, &state).await;
            if prev_count + 1 >= state.max_downloads {
                state.cancel();
            }
        }
        Route::NotFound => {
            let _ = write_not_found(&mut stream).await;
        }
    }
    let _ = stream.shutdown().await;
}

async fn read_http_head(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    loop {
        let remaining = MAX_QR_SHARE_HTTP_REQUEST_BYTES.saturating_sub(buf.len());
        if remaining == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP request exceeds 4 KiB cap",
            ));
        }
        let to_read = remaining.min(tmp.len());
        let n = stream.read(&mut tmp[..to_read]).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    Ok(buf)
}

fn parse_and_authorize_route(req_bytes: &[u8], expected_token: &str) -> Route {
    if !req_bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        return Route::NotFound;
    }
    let Ok(req_str) = std::str::from_utf8(req_bytes) else {
        return Route::NotFound;
    };
    let Some(request_line) = req_str.split("\r\n").next() else {
        return Route::NotFound;
    };
    let mut parts = request_line.split(' ');
    let Some(method) = parts.next() else {
        return Route::NotFound;
    };
    let Some(path) = parts.next() else {
        return Route::NotFound;
    };
    let Some(version) = parts.next() else {
        return Route::NotFound;
    };
    if parts.next().is_some() {
        return Route::NotFound;
    }
    if method != "GET" || (version != "HTTP/1.1" && version != "HTTP/1.0") {
        return Route::NotFound;
    }
    if path.contains("..")
        || path.contains('\\')
        || path.contains('\0')
        || path.contains('?')
        || path.contains('#')
        || path.contains('%')
    {
        return Route::NotFound;
    }
    let Some(rest) = path.strip_prefix("/s/") else {
        return Route::NotFound;
    };
    if let Some(candidate_token) = rest.strip_suffix("/download") {
        if constant_time_token_eq(candidate_token, expected_token) {
            Route::Download
        } else {
            Route::NotFound
        }
    } else if !rest.contains('/') && constant_time_token_eq(rest, expected_token) {
        Route::Landing
    } else {
        Route::NotFound
    }
}

fn constant_time_token_eq(candidate: &str, expected: &str) -> bool {
    bool::from(candidate.as_bytes().ct_eq(expected.as_bytes()))
}

fn try_reserve_download(counter: &AtomicU32, max_downloads: u32) -> Option<u32> {
    let mut cur = counter.load(Ordering::Acquire);
    while cur < max_downloads {
        match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(prev) => return Some(prev),
            Err(observed) => cur = observed,
        }
    }
    None
}

async fn write_not_found(stream: &mut TcpStream) -> std::io::Result<()> {
    const BODY: &[u8] = b"Not Found";
    let resp = format!(
        "HTTP/1.1 404 Not Found\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n",
        BODY.len()
    );
    write_all_timed(stream, resp.as_bytes()).await?;
    write_all_timed(stream, BODY).await
}

async fn write_all_timed(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    match tokio::time::timeout(WRITE_CHUNK_TIMEOUT, stream.write_all(data)).await {
        Ok(res) => res,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "HTTP write timed out",
        )),
    }
}

async fn write_all_timed_cancellable(
    stream: &mut TcpStream,
    data: &[u8],
    state: &SharedState,
) -> std::io::Result<()> {
    if state.is_cancelled() || Instant::now() >= state.expires_at {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "QR share session cancelled or expired",
        ));
    }
    let remaining_ttl = state.expires_at.saturating_duration_since(Instant::now());
    let write_budget = WRITE_CHUNK_TIMEOUT.min(remaining_ttl);
    if write_budget.is_zero() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "QR share session expired",
        ));
    }
    tokio::select! {
        biased;
        _ = state.cancel.wait_cancelled() => Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "QR share session cancelled",
        )),
        res = tokio::time::timeout(write_budget, stream.write_all(data)) => match res {
            Ok(io_res) => io_res,
            Err(_) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "HTTP write timed out",
            )),
        },
    }
}

fn open_verified_share_file(path: &std::path::Path) -> Result<(std::fs::File, u64), QrShareError> {
    // Re-validate full path chain and sensitive-path rules before opening.
    validate_share_file_path(path)?;
    let file = {
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        opts.open(path)?
    };
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(QrShareError::ForbiddenPath(
                "opened target handle is a reparse point".to_owned(),
            ));
        }
    }
    if !meta.file_type().is_file() {
        return Err(QrShareError::ForbiddenPath(
            "target is not a regular file".to_owned(),
        ));
    }
    Ok((file, meta.len()))
}

async fn serve_download(stream: &mut TcpStream, state: &SharedState) {
    if state.is_cancelled() || Instant::now() >= state.expires_at {
        return;
    }
    match &state.payload {
        QrSharePayload::Text { content, .. } => {
            let bytes = content.as_bytes();
            let header = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/plain; charset=utf-8\r\n\
                 Content-Length: {}\r\n\
                 Content-Disposition: attachment; filename=\"velox-share.txt\"\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 Cache-Control: no-store\r\n\
                 Referrer-Policy: no-referrer\r\n\
                 Connection: close\r\n\r\n",
                bytes.len()
            );
            if write_all_timed_cancellable(stream, header.as_bytes(), state)
                .await
                .is_err()
            {
                return;
            }
            for chunk in bytes.chunks(STREAM_CHUNK_BYTES) {
                if state.is_cancelled() || Instant::now() >= state.expires_at {
                    break;
                }
                if write_all_timed_cancellable(stream, chunk, state)
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
        QrSharePayload::File {
            path, file_name, ..
        } => {
            let path_cloned = path.clone();
            let opened =
                tokio::task::spawn_blocking(move || open_verified_share_file(&path_cloned)).await;

            let Ok(Ok((mut file, file_len))) = opened else {
                let _ = write_not_found(stream).await;
                return;
            };
            if state.is_cancelled() || Instant::now() >= state.expires_at {
                return;
            }
            let disp = build_content_disposition(file_name);
            let header = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: application/octet-stream\r\n\
                 Content-Length: {file_len}\r\n\
                 Content-Disposition: {disp}\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 Cache-Control: no-store\r\n\
                 Referrer-Policy: no-referrer\r\n\
                 Connection: close\r\n\r\n"
            );
            if write_all_timed_cancellable(stream, header.as_bytes(), state)
                .await
                .is_err()
            {
                return;
            }

            let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
            let mut remaining = file_len;
            while remaining > 0 {
                if state.is_cancelled() || Instant::now() >= state.expires_at {
                    break;
                }
                let max_read = (remaining as usize).min(buf.len());
                let read_task = tokio::task::spawn_blocking(move || {
                    let res = file.read(&mut buf[..max_read]);
                    (file, buf, res)
                })
                .await;
                let Ok((returned_file, returned_buf, res)) = read_task else {
                    break;
                };
                file = returned_file;
                buf = returned_buf;
                let Ok(n) = res else {
                    break;
                };
                if n == 0 || state.is_cancelled() || Instant::now() >= state.expires_at {
                    break;
                }
                if write_all_timed_cancellable(stream, &buf[..n], state)
                    .await
                    .is_err()
                {
                    break;
                }
                remaining = remaining.saturating_sub(n as u64);
            }
        }
    }
}

fn build_content_disposition(file_name: &str) -> String {
    let mut ascii_fallback = String::with_capacity(file_name.len());
    for ch in file_name.chars() {
        let b = ch as u32;
        if (0x20..=0x7E).contains(&b)
            && !matches!(ch, '"' | '\\' | ';' | '/' | ':' | '*' | '?' | '<' | '>' | '|')
        {
            ascii_fallback.push(ch);
        } else {
            ascii_fallback.push('_');
        }
    }
    if ascii_fallback.trim().is_empty() {
        ascii_fallback = "download.bin".to_owned();
    }

    let mut utf8_pct = String::with_capacity(file_name.len() * 3);
    for &b in file_name.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'~') {
            utf8_pct.push(b as char);
        } else {
            let _ = write!(&mut utf8_pct, "%{b:02X}");
        }
    }
    format!("attachment; filename=\"{ascii_fallback}\"; filename*=UTF-8''{utf8_pct}")
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if is_forbidden_display_char(c) && !matches!(c, '\n' | '\r' | '\t') => {}
            c => out.push(c),
        }
    }
    out
}

fn html_escape_single_line(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' | '\r' | '\t' => out.push(' '),
            c if is_forbidden_display_char(c) => {}
            c => out.push(c),
        }
    }
    out
}

fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

fn render_landing_html(payload: &QrSharePayload, token: &str) -> String {
    let (heading, body_block) = match payload {
        QrSharePayload::File {
            file_name, size, ..
        } => {
            let escaped_name = html_escape_single_line(file_name);
            let human_size = format_size(*size);
            let block = format!(
                "<p class=\"meta\">{escaped_name}</p>\
                 <p class=\"sub\">{human_size} &middot; Direct LAN Transfer</p>\
                 <a class=\"btn\" href=\"/s/{token}/download\" download=\"{escaped_name}\">Download File</a>"
            );
            ("Velox Quick Share".to_owned(), block)
        }
        QrSharePayload::Text { title, content } => {
            let clean_title = if title.trim().is_empty() {
                "Shared Text".to_owned()
            } else {
                html_escape_single_line(title)
            };
            let escaped_content = html_escape(content);
            let block = format!(
                "<pre id=\"velox-payload\" class=\"payload\">{escaped_content}</pre>\
                 <div class=\"actions\">\
                 <button id=\"copy-btn\" class=\"btn\" type=\"button\">Copy Text</button>\
                 <a class=\"btn secondary\" href=\"/s/{token}/download\">Download .txt</a>\
                 </div>\
                 <script>\
                 (function(){{\
                   var b=document.getElementById('copy-btn');\
                   var p=document.getElementById('velox-payload');\
                   if(!b||!p)return;\
                   b.addEventListener('click',function(){{\
                     var t=p.textContent||'';\
                     if(navigator.clipboard&&navigator.clipboard.writeText){{\
                       navigator.clipboard.writeText(t).then(function(){{b.textContent='Copied!';}});\
                     }}else{{\
                       var ta=document.createElement('textarea');ta.value=t;\
                       document.body.appendChild(ta);ta.select();document.execCommand('copy');\
                       document.body.removeChild(ta);b.textContent='Copied!';\
                     }}\
                   }});\
                 }})();\
                 </script>"
            );
            (clean_title, block)
        }
    };

    format!(
        "<!doctype html>\
<html lang=\"en\">\
<head>\
<meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{heading} — Velox</title>\
<style>\
*{{box-sizing:border-box}}\
body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;\
padding:20px;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;\
background:radial-gradient(circle at 20% 15%,rgba(10,132,255,.16),transparent 45%),\
radial-gradient(circle at 80% 85%,rgba(94,92,230,.14),transparent 45%),#151518;\
color:#f2f5fa}}\
.card{{width:100%;max-width:440px;padding:28px 24px;border-radius:20px;\
background:rgba(235,242,255,.065);border:1px solid rgba(255,255,255,.14);\
backdrop-filter:blur(20px);-webkit-backdrop-filter:blur(20px);text-align:center}}\
.badge{{display:inline-block;padding:4px 12px;border-radius:999px;font-size:12px;\
font-weight:600;background:rgba(110,181,255,.18);color:#6eb5ff;margin-bottom:14px}}\
h1{{margin:0 0 10px;font-size:22px;font-weight:700}}\
.meta{{margin:8px 0 4px;font-size:16px;font-weight:600;word-break:break-word}}\
.sub{{margin:0 0 22px;font-size:13px;color:rgba(242,245,250,.68)}}\
.payload{{text-align:left;white-space:pre-wrap;word-break:break-word;max-height:46vh;\
overflow:auto;padding:14px;border-radius:14px;background:rgba(0,0,0,.32);\
border:1px solid rgba(255,255,255,.09);font-size:14px;line-height:1.45;margin:14px 0 18px}}\
.actions{{display:flex;gap:10px;justify-content:center;flex-wrap:wrap}}\
.btn{{display:inline-block;padding:13px 22px;border-radius:999px;border:0;cursor:pointer;\
background:#6eb5ff;color:#101114;font-weight:700;font-size:15px;text-decoration:none}}\
.btn.secondary{{background:rgba(235,242,255,.12);color:#f2f5fa;border:1px solid rgba(255,255,255,.16)}}\
</style>\
</head>\
<body>\
<main class=\"card\">\
<span class=\"badge\">Velox Aether Share</span>\
<h1>{heading}</h1>\
{body_block}\
</main>\
</body>\
</html>"
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    use super::*;

    static TEST_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_file_path(tag: &str) -> PathBuf {
        let seq = TEST_FILE_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let workspace_target = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .map(|root| root.join("target"))
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        let _ = std::fs::create_dir_all(&workspace_target);
        workspace_target.join(format!(
            "velox_qr_share_{tag}_{}_{seq}.bin",
            std::process::id()
        ))
    }

    async fn http_get(addr: SocketAddr, request: &str) -> (String, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).await.expect("connect loopback");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("write HTTP request");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.expect("read HTTP response");
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP response header separator");
        let headers = String::from_utf8_lossy(&raw[..split]).into_owned();
        let body = raw[split + 4..].to_vec();
        (headers, body)
    }

    #[tokio::test]
    async fn file_share_html_download_wrong_token_and_cancel() {
        let path = temp_file_path("payload");
        // 150 KiB binary payload (> 2 chunks of 64 KiB) to verify chunked streaming byte-for-byte.
        let expected_bytes: Vec<u8> = (0..(150 * 1024usize))
            .map(|i| ((i * 31 + 17) & 0xFF) as u8)
            .collect();
        std::fs::write(&path, &expected_bytes).expect("write test file");

        let payload = QrSharePayload::from_file(&path).expect("valid file payload");
        let session = QrShareSession::start_with_options(
            payload,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::LOCALHOST,
            Duration::from_secs(60),
            5,
        )
        .await
        .expect("start file share session");

        assert!(session.is_active());
        assert!(session.qr_code.size >= 21);
        let token = session
            .url
            .rsplit('/')
            .next()
            .expect("token in url")
            .to_owned();
        assert_eq!(token.len(), 32);

        // 1. Valid GET /s/<token> renders HTML landing page with security headers.
        let (headers, body) = http_get(
            session.local_addr,
            &format!("GET /s/{token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
        .await;
        assert!(headers.starts_with("HTTP/1.1 200 OK"));
        assert!(headers.contains("Content-Security-Policy:"));
        assert!(headers.contains("X-Content-Type-Options: nosniff"));
        assert!(headers.contains("Cache-Control: no-store"));
        let html = String::from_utf8(body).expect("utf8 html");
        assert!(html.contains(&format!("/s/{token}/download")));

        // 2. Valid GET /s/<token>/download streams exact bytes and increments download_count.
        let (dl_headers, dl_body) = http_get(
            session.local_addr,
            &format!("GET /s/{token}/download HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
        .await;
        assert!(dl_headers.starts_with("HTTP/1.1 200 OK"));
        assert!(dl_headers.contains("Content-Disposition: attachment; filename=\""));
        assert!(dl_headers.contains("X-Content-Type-Options: nosniff"));
        assert_eq!(dl_body, expected_bytes);
        assert_eq!(session.download_count(), 1);

        // 3. Wrong token, wrong method, and traversal paths return 404.
        let wrong_token = "0".repeat(32);
        for req in [
            format!("GET /s/{wrong_token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
            format!("GET /s/{wrong_token}/download HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
            format!("POST /s/{token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
            format!("GET /s/{token}/../etc/passwd HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
            "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n".to_owned(),
        ] {
            let (h, _) = http_get(session.local_addr, &req).await;
            assert!(
                h.starts_with("HTTP/1.1 404 Not Found"),
                "expected 404 for {req:?}, got {h:?}"
            );
        }

        // 4. Cancel shuts down listener cleanly.
        let addr = session.local_addr;
        session.shutdown().await;
        assert!(
            TcpStream::connect(addr).await.is_err(),
            "listener port must be closed after shutdown"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn text_share_escapes_html_and_serves_text_download() {
        let payload = QrSharePayload::text(
            "<script>alert(1)</script> Note",
            "Hello <world> & \"velox\" 'ok'\nLine 2",
        )
        .expect("valid text payload");

        let session = QrShareSession::start_with_options(
            payload,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::LOCALHOST,
            Duration::from_secs(60),
            2,
        )
        .await
        .expect("start text share session");

        let token = session
            .url
            .rsplit('/')
            .next()
            .expect("token")
            .to_owned();

        let (headers, body) = http_get(
            session.local_addr,
            &format!("GET /s/{token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
        .await;
        assert!(headers.starts_with("HTTP/1.1 200 OK"));
        let html = String::from_utf8(body).expect("utf8 html");
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; Note"));
        assert!(html.contains("Hello &lt;world&gt; &amp; &quot;velox&quot; &#39;ok&#39;\nLine 2"));

        let (dl_headers, dl_body) = http_get(
            session.local_addr,
            &format!("GET /s/{token}/download HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
        .await;
        assert!(dl_headers.starts_with("HTTP/1.1 200 OK"));
        assert!(dl_headers.contains("Content-Type: text/plain; charset=utf-8"));
        assert_eq!(
            String::from_utf8(dl_body).expect("utf8"),
            "Hello <world> & \"velox\" 'ok'\nLine 2"
        );
        assert_eq!(session.download_count(), 1);

        session.shutdown().await;
    }

    #[tokio::test]
    async fn max_downloads_auto_expires_session() {
        let payload = QrSharePayload::text("Once", "one-time secret").expect("valid payload");
        let session = QrShareSession::start_with_options(
            payload,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::LOCALHOST,
            Duration::from_secs(60),
            1,
        )
        .await
        .expect("start single-download session");
        let token = session.url.rsplit('/').next().expect("token").to_owned();

        let (h1, b1) = http_get(
            session.local_addr,
            &format!("GET /s/{token}/download HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        )
        .await;
        assert!(h1.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(b1, b"one-time secret");
        assert_eq!(session.download_count(), 1);
        assert!(!session.is_active());

        session.shutdown().await;
    }

    #[test]
    fn rejects_forbidden_sensitive_paths_and_directories() {
        let dir = std::env::temp_dir();
        assert!(QrSharePayload::from_file(&dir).is_err());

        for forbidden in [
            PathBuf::from(r"C:\Users\Test\.ssh\id_rsa"),
            PathBuf::from(r"C:\Users\Test\AppData\Local\Temp\secret.txt"),
        ] {
            assert!(matches!(
                QrSharePayload::from_file(&forbidden),
                Err(QrShareError::ForbiddenPath(_))
            ));
        }
    }

    #[tokio::test]
    async fn cancel_handle_wait_cancelled_returns_immediately_when_already_cancelled() {
        let payload = QrSharePayload::text("Watch", "level-triggered cancel").expect("payload");
        let session = QrShareSession::start(payload, Ipv4Addr::LOCALHOST)
            .await
            .expect("start session on localhost");
        let handle = session.cancel_handle();
        assert!(!handle.is_cancelled());

        // Cancel BEFORE awaiting wait_cancelled(): must return immediately (zero lost wakeup).
        session.cancel();
        assert!(handle.is_cancelled());
        assert!(!session.is_active());

        tokio::time::timeout(Duration::from_secs(1), handle.wait_cancelled())
            .await
            .expect("wait_cancelled must not hang when already cancelled");

        // Also verify waking a waiter that started before cancel().
        let payload2 = QrSharePayload::text("Watch2", "concurrent cancel").expect("payload2");
        let session2 = QrShareSession::start(payload2, Ipv4Addr::LOCALHOST)
            .await
            .expect("start second session");
        let handle2 = session2.cancel_handle();
        let waiter = tokio::spawn({
            let h = handle2.clone();
            async move {
                h.wait_cancelled().await;
            }
        });
        tokio::task::yield_now().await;
        handle2.cancel();
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("waiter must wake promptly")
            .expect("waiter join");

        session.shutdown().await;
        session2.shutdown().await;
    }

    #[tokio::test]
    async fn start_binds_exact_lan_ip_not_unspecified() {
        let payload = QrSharePayload::text("Bind", "exact lan ip").expect("payload");
        let session = QrShareSession::start(payload, Ipv4Addr::LOCALHOST)
            .await
            .expect("start on loopback");
        assert_eq!(
            session.local_addr.ip(),
            std::net::IpAddr::V4(Ipv4Addr::LOCALHOST),
            "QrShareSession::start must bind the exact lan_ip, never 0.0.0.0"
        );
        assert!(
            session
                .url
                .starts_with(&format!("http://127.0.0.1:{}/s/", session.local_addr.port()))
        );
        session.shutdown().await;

        let bad_payload = QrSharePayload::text("Bad", "0.0.0.0").expect("payload");
        let res = QrShareSession::start(bad_payload, Ipv4Addr::UNSPECIFIED).await;
        assert!(matches!(res, Err(QrShareError::InvalidPayload(_))));

        // Public WAN IPv4 addresses MUST be rejected fail-closed for both bind and advertise IPs.
        let wan_ip = Ipv4Addr::new(8, 8, 8, 8);
        let wan_payload = QrSharePayload::text("Wan", "public ip").expect("payload");
        assert!(matches!(
            QrShareSession::start(wan_payload.clone(), wan_ip).await,
            Err(QrShareError::InvalidPayload(_))
        ));
        assert!(matches!(
            QrShareSession::start_with_options(
                wan_payload.clone(),
                Ipv4Addr::LOCALHOST,
                wan_ip,
                Duration::from_secs(60),
                1,
            )
            .await,
            Err(QrShareError::InvalidPayload(_))
        ));
        assert!(matches!(
            QrShareSession::start_with_options(
                wan_payload,
                wan_ip,
                Ipv4Addr::LOCALHOST,
                Duration::from_secs(60),
                1,
            )
            .await,
            Err(QrShareError::InvalidPayload(_))
        ));
    }
}
