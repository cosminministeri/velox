//! Native Direct2D `Velox Camera` Preview Window + Strictly-Loopback MJPEG Stream (`v0.26.0`).
//!
//! Turns a connected Android Companion phone camera into an instant zero-driver webcam source for
//! **OBS Studio**, **Discord**, **Microsoft Teams**, **Zoom**, **VLC**, and browsers:
//!
//! 1. **Zero Idle Footprint (`0%` CPU / `0` Threads / `0` Sockets when off):**
//!    [`WebcamWindowController::new`] allocates nothing. The Win32 Direct2D window and loopback
//!    HTTP listener spawn strictly on demand when the first JPEG frame arrives or the user clicks
//!    `📷 Webcam`.
//! 2. **Native Direct2D + WIC `"Velox Camera"` Window (`640×360` default, resizable):**
//!    Decodes incoming JPEG frames in memory via Windows Imaging Component (`IWICImagingFactory` ->
//!    `CreateStream` -> `CreateDecoderFromStream` -> `GUID_WICPixelFormat32bppPBGRA`), uploads via
//!    in-place `ID2D1Bitmap::CopyFromMemory`, and renders aspect-preserved low-latency video inside
//!    a dark Windows 11 rounded window with Topmost (`T`), Horizontal Mirror (`M`), Vertical Flip
//!    (`F`), and Copy MJPEG URL (`C`) toggles. HUD pills auto-hide after `2.2s` (`KillTimer` on
//!    settle -> `0%` idle CPU) so Window Capture in Discord/Zoom/Teams/OBS sees pure clean video.
//! 3. **Strictly Loopback (`127.0.0.1:0`, NEVER `0.0.0.0`) MJPEG HTTP Server:**
//!    Exposes `GET /mjpeg` (`multipart/x-mixed-replace; boundary=veloxframe`) and
//!    `GET /snapshot.jpg` (`image/jpeg`) up to [`MAX_LOCAL_MJPEG_VIEWERS`] (`4`) concurrent local
//!    consumers backed by a zero-disk `tokio::sync::watch` latest-frame channel.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// Fixed window title recognized by OBS Studio / Discord / Zoom / Teams Window Capture.
pub const WEBCAM_WINDOW_TITLE: &str = "Velox Camera";

/// Default client width in DIPs (`16:9` widescreen).
pub const DEFAULT_WEBCAM_WIDTH: i32 = 640;

/// Default client height in DIPs (`16:9` widescreen).
pub const DEFAULT_WEBCAM_HEIGHT: i32 = 360;

/// Maximum accepted JPEG frame payload (`4 MiB`).
pub const MAX_WEBCAM_JPEG_BYTES: usize = 4 * 1024 * 1024;

/// Maximum decoded image dimension (`4096×4096`).
pub const MAX_WEBCAM_DIMENSION: u32 = 4_096;

/// Maximum simultaneous local MJPEG viewers on `127.0.0.1`.
pub const MAX_LOCAL_MJPEG_VIEWERS: usize = 4;

/// Multipart boundary token for `GET /mjpeg`.
pub const MJPEG_BOUNDARY: &str = "veloxframe";

/// Latest in-memory JPEG camera frame published across the Direct2D window and `/mjpeg` viewers.
#[derive(Debug, Clone)]
pub struct WebcamFramePacket {
    pub jpeg_bytes: Arc<[u8]>,
    pub seq: u64,
    pub rotation_deg: u16,
    pub mirror_hint: bool,
}

/// Validates that `bytes` is a bounded JPEG buffer starting with SOI (`0xFF, 0xD8`).
pub fn validate_webcam_jpeg_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 4 {
        return Err("webcam JPEG frame too short (< 4 bytes)".to_owned());
    }
    if bytes.len() > MAX_WEBCAM_JPEG_BYTES {
        return Err(format!(
            "webcam JPEG frame exceeds {} bytes ({})",
            MAX_WEBCAM_JPEG_BYTES,
            bytes.len()
        ));
    }
    if bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err("invalid webcam JPEG SOI header (expected 0xFFD8)".to_owned());
    }
    Ok(())
}

/// Computes an aspect-ratio-preserving letterbox/pillarbox `(left, top, right, bottom)` rectangle
/// inside `(canvas_w, canvas_h)` for a source frame of `(frame_w, frame_h)`.
pub fn compute_aspect_fit_rect(
    canvas_w: f32,
    canvas_h: f32,
    frame_w: u32,
    frame_h: u32,
) -> (f32, f32, f32, f32) {
    let cw = canvas_w.max(1.0);
    let ch = canvas_h.max(1.0);
    if frame_w == 0 || frame_h == 0 {
        return (0.0, 0.0, cw, ch);
    }
    let fw = frame_w as f32;
    let fh = frame_h as f32;
    let scale = (cw / fw).min(ch / fh);
    let draw_w = (fw * scale).clamp(1.0, cw);
    let draw_h = (fh * scale).clamp(1.0, ch);
    let left = ((cw - draw_w) * 0.5).max(0.0);
    let top = ((ch - draw_h) * 0.5).max(0.0);
    (left, top, left + draw_w, top + draw_h)
}

struct SharedWebcamState {
    topmost: AtomicBool,
    mirrored: AtomicBool,
    flip_vertical: AtomicBool,
    window_alive: AtomicBool,
    frame_wake_pending: AtomicBool,
    next_seq: AtomicU64,
    mjpeg_port: u16,
}

impl SharedWebcamState {
    fn new(mjpeg_port: u16, initial_topmost: bool, initial_mirror: bool, initial_flip_v: bool) -> Self {
        Self {
            topmost: AtomicBool::new(initial_topmost),
            mirrored: AtomicBool::new(initial_mirror),
            flip_vertical: AtomicBool::new(initial_flip_v),
            window_alive: AtomicBool::new(true),
            frame_wake_pending: AtomicBool::new(false),
            next_seq: AtomicU64::new(1),
            mjpeg_port,
        }
    }

    fn mjpeg_url(&self) -> String {
        format!("http://127.0.0.1:{}/mjpeg", self.mjpeg_port)
    }

    fn snapshot_url(&self) -> String {
        format!("http://127.0.0.1:{}/snapshot.jpg", self.mjpeg_port)
    }
}

struct ActiveWebcamRuntime {
    shared: Arc<SharedWebcamState>,
    frame_tx: watch::Sender<Option<WebcamFramePacket>>,
    shutdown_tx: watch::Sender<bool>,
    mjpeg_thread: Option<JoinHandle<()>>,
    #[cfg(windows)]
    window_handle: platform::WebcamWindowHandle,
}

impl ActiveWebcamRuntime {
    fn is_alive(&self) -> bool {
        self.shared.window_alive.load(Ordering::Acquire)
    }

    fn shutdown(&mut self) {
        self.shared.window_alive.store(false, Ordering::Release);
        let _ = self.shutdown_tx.send(true);
        #[cfg(windows)]
        self.window_handle.close_and_join();
        if let Some(jh) = self.mjpeg_thread.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for ActiveWebcamRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// On-demand controller managing the native Direct2D `"Velox Camera"` preview window and the
/// strictly-loopback `http://127.0.0.1:<port>/mjpeg` HTTP stream.
///
/// Thread-safe (`Send + Sync`): all methods take `&self` so callers can share a single controller
/// across UI, tray, and network tasks.
pub struct WebcamWindowController {
    runtime: Mutex<Option<ActiveWebcamRuntime>>,
    pref_topmost: AtomicBool,
    pref_mirrored: AtomicBool,
    pref_flip_vertical: AtomicBool,
}

impl Default for WebcamWindowController {
    fn default() -> Self {
        Self::new()
    }
}

impl WebcamWindowController {
    /// Creates an idle controller (`0` threads, `0` sockets, `0` windows until first use).
    pub const fn new() -> Self {
        Self {
            runtime: Mutex::new(None),
            pref_topmost: AtomicBool::new(false),
            pref_mirrored: AtomicBool::new(false),
            pref_flip_vertical: AtomicBool::new(false),
        }
    }

    /// Ensures both the `"Velox Camera"` window and loopback MJPEG server are running, spawning
    /// them on demand if idle or previously closed by the user. Returns the local `/mjpeg` URL.
    pub fn ensure_started(&self) -> Result<String, String> {
        let mut guard = self
            .runtime
            .lock()
            .map_err(|_| "webcam controller mutex poisoned".to_owned())?;

        if let Some(ref mut existing) = *guard {
            if existing.is_alive() {
                return Ok(existing.shared.mjpeg_url());
            }
            // Previous window was closed by user (`×`): clean up finished handles before respawning.
            existing.shutdown();
            *guard = None;
        }

        let rt = self.spawn_runtime()?;
        let url = rt.shared.mjpeg_url();
        *guard = Some(rt);
        Ok(url)
    }

    /// Opens (or restores & focuses) the `"Velox Camera"` window on demand and returns the
    /// loopback `http://127.0.0.1:<port>/mjpeg` URL.
    pub fn show_window(&self) -> Result<String, String> {
        let url = self.ensure_started()?;
        #[cfg(windows)]
        if let Ok(guard) = self.runtime.lock() {
            if let Some(ref rt) = *guard {
                rt.window_handle.request_show_and_focus();
            }
        }
        Ok(url)
    }

    /// Pushes a live JPEG frame (`0xFFD8...`) to both the Direct2D `"Velox Camera"` window and any
    /// connected `127.0.0.1:<port>/mjpeg` viewers, spawning the runtime on demand on the first frame.
    pub fn push_jpeg_frame(&self, jpeg_bytes: impl Into<Vec<u8>>) -> Result<(), String> {
        self.push_jpeg_frame_oriented(jpeg_bytes, 0, false)
    }

    /// Pushes a live JPEG frame with optional rotation (`0`, `90`, `180`, `270` degrees) and
    /// front-camera horizontal mirror hint.
    pub fn push_jpeg_frame_oriented(
        &self,
        jpeg_bytes: impl Into<Vec<u8>>,
        rotation_deg: u16,
        mirror_hint: bool,
    ) -> Result<(), String> {
        let raw = jpeg_bytes.into();
        validate_webcam_jpeg_bytes(&raw)?;
        let _ = self.ensure_started()?;

        let guard = self
            .runtime
            .lock()
            .map_err(|_| "webcam controller mutex poisoned".to_owned())?;
        let Some(ref rt) = *guard else {
            return Err("webcam runtime unavailable".to_owned());
        };
        let seq = rt.shared.next_seq.fetch_add(1, Ordering::Relaxed);
        let packet = WebcamFramePacket {
            jpeg_bytes: Arc::<[u8]>::from(raw),
            seq,
            rotation_deg: rotation_deg % 360,
            mirror_hint,
        };
        let _ = rt.frame_tx.send(Some(packet));
        #[cfg(windows)]
        rt.window_handle.notify_new_frame(&rt.shared);
        Ok(())
    }

    /// Returns `Some("http://127.0.0.1:<port>/mjpeg")` while active, or `None` when stopped.
    pub fn local_mjpeg_url(&self) -> Option<String> {
        let guard = self.runtime.lock().ok()?;
        let rt = guard.as_ref()?;
        rt.is_alive().then(|| rt.shared.mjpeg_url())
    }

    /// Returns `Some("http://127.0.0.1:<port>/snapshot.jpg")` while active, or `None` when stopped.
    pub fn local_snapshot_url(&self) -> Option<String> {
        let guard = self.runtime.lock().ok()?;
        let rt = guard.as_ref()?;
        rt.is_alive().then(|| rt.shared.snapshot_url())
    }

    /// Returns `true` iff the preview window and loopback MJPEG server are currently active.
    pub fn is_running(&self) -> bool {
        self.runtime
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(ActiveWebcamRuntime::is_alive))
            .unwrap_or(false)
    }

    pub fn is_topmost(&self) -> bool {
        if let Ok(guard) = self.runtime.lock() {
            if let Some(ref rt) = *guard {
                if rt.is_alive() {
                    return rt.shared.topmost.load(Ordering::Acquire);
                }
            }
        }
        self.pref_topmost.load(Ordering::Acquire)
    }

    pub fn set_topmost(&self, topmost: bool) {
        self.pref_topmost.store(topmost, Ordering::Release);
        if let Ok(guard) = self.runtime.lock() {
            if let Some(ref rt) = *guard {
                rt.shared.topmost.store(topmost, Ordering::Release);
                #[cfg(windows)]
                rt.window_handle.apply_state_refresh();
            }
        }
    }

    pub fn toggle_topmost(&self) -> bool {
        let next = !self.is_topmost();
        self.set_topmost(next);
        next
    }

    pub fn is_mirrored(&self) -> bool {
        if let Ok(guard) = self.runtime.lock() {
            if let Some(ref rt) = *guard {
                if rt.is_alive() {
                    return rt.shared.mirrored.load(Ordering::Acquire);
                }
            }
        }
        self.pref_mirrored.load(Ordering::Acquire)
    }

    pub fn set_mirror(&self, mirror: bool) {
        self.pref_mirrored.store(mirror, Ordering::Release);
        if let Ok(guard) = self.runtime.lock() {
            if let Some(ref rt) = *guard {
                rt.shared.mirrored.store(mirror, Ordering::Release);
                #[cfg(windows)]
                rt.window_handle.apply_state_refresh();
            }
        }
    }

    pub fn toggle_mirror(&self) -> bool {
        let next = !self.is_mirrored();
        self.set_mirror(next);
        next
    }

    pub fn is_flipped_vertical(&self) -> bool {
        if let Ok(guard) = self.runtime.lock() {
            if let Some(ref rt) = *guard {
                if rt.is_alive() {
                    return rt.shared.flip_vertical.load(Ordering::Acquire);
                }
            }
        }
        self.pref_flip_vertical.load(Ordering::Acquire)
    }

    pub fn set_flip_vertical(&self, flip_v: bool) {
        self.pref_flip_vertical.store(flip_v, Ordering::Release);
        if let Ok(guard) = self.runtime.lock() {
            if let Some(ref rt) = *guard {
                rt.shared.flip_vertical.store(flip_v, Ordering::Release);
                #[cfg(windows)]
                rt.window_handle.apply_state_refresh();
            }
        }
    }

    pub fn toggle_flip_vertical(&self) -> bool {
        let next = !self.is_flipped_vertical();
        self.set_flip_vertical(next);
        next
    }

    /// Immediately shuts down both the `"Velox Camera"` window and the loopback MJPEG listener.
    pub fn stop(&self) {
        if let Ok(mut guard) = self.runtime.lock() {
            if let Some(mut rt) = guard.take() {
                // Persist latest toggles from the window before tearing down.
                self.pref_topmost
                    .store(rt.shared.topmost.load(Ordering::Acquire), Ordering::Release);
                self.pref_mirrored
                    .store(rt.shared.mirrored.load(Ordering::Acquire), Ordering::Release);
                self.pref_flip_vertical.store(
                    rt.shared.flip_vertical.load(Ordering::Acquire),
                    Ordering::Release,
                );
                rt.shutdown();
            }
        }
    }

    fn spawn_runtime(&self) -> Result<ActiveWebcamRuntime, String> {
        let (frame_tx, frame_rx) = watch::channel::<Option<WebcamFramePacket>>(None);
        let (shutdown_tx, shutdown_rx) = watch::channel::<bool>(false);

        // 1. Bind strictly to `127.0.0.1:0` (NEVER `0.0.0.0`!) synchronously so the ephemeral port
        //    is immediately known before either background thread begins serving.
        let std_listener = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .map_err(|e| format!("failed to bind 127.0.0.1:0 MJPEG loopback server: {e}"))?;
        std_listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed to set MJPEG listener nonblocking: {e}"))?;
        let local_addr = std_listener
            .local_addr()
            .map_err(|e| format!("failed to query MJPEG loopback port: {e}"))?;
        if !local_addr.ip().is_loopback() {
            return Err("refusing non-loopback MJPEG bind address".to_owned());
        }

        let shared = Arc::new(SharedWebcamState::new(
            local_addr.port(),
            self.pref_topmost.load(Ordering::Acquire),
            self.pref_mirrored.load(Ordering::Acquire),
            self.pref_flip_vertical.load(Ordering::Acquire),
        ));

        let mjpeg_frame_rx = frame_rx.clone();
        let mjpeg_shutdown_rx = shutdown_rx.clone();
        let mjpeg_thread = std::thread::Builder::new()
            .name("velox-cam-mjpeg".to_owned())
            .spawn(move || {
                run_loopback_mjpeg_server(std_listener, mjpeg_frame_rx, mjpeg_shutdown_rx);
            })
            .map_err(|e| format!("failed to spawn velox-cam-mjpeg thread: {e}"))?;

        #[cfg(windows)]
        let window_handle = match platform::spawn_webcam_window(
            Arc::clone(&shared),
            frame_rx,
            shutdown_tx.clone(),
        ) {
            Ok(wh) => wh,
            Err(err) => {
                let _ = shutdown_tx.send(true);
                let _ = mjpeg_thread.join();
                return Err(err);
            }
        };

        tracing::info!(
            mjpeg_url = %shared.mjpeg_url(),
            "Velox Camera preview window and loopback MJPEG server started"
        );

        Ok(ActiveWebcamRuntime {
            shared,
            frame_tx,
            shutdown_tx,
            mjpeg_thread: Some(mjpeg_thread),
            #[cfg(windows)]
            window_handle,
        })
    }
}

impl Drop for WebcamWindowController {
    fn drop(&mut self) {
        self.stop();
    }
}

// -----------------------------------------------------------------------------
// Strictly-Loopback (`127.0.0.1:0`) Lightweight HTTP MJPEG + Snapshot Server
// -----------------------------------------------------------------------------

struct ViewerSlotGuard(Arc<AtomicUsize>);

impl Drop for ViewerSlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_viewer_slot(active: &Arc<AtomicUsize>) -> Option<ViewerSlotGuard> {
    loop {
        let cur = active.load(Ordering::Acquire);
        if cur >= MAX_LOCAL_MJPEG_VIEWERS {
            return None;
        }
        if active
            .compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Some(ViewerSlotGuard(Arc::clone(active)));
        }
    }
}

fn run_loopback_mjpeg_server(
    std_listener: std::net::TcpListener,
    frame_rx: watch::Receiver<Option<WebcamFramePacket>>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let bound_port = std_listener.local_addr().map_or(0, |a| a.port());
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
    else {
        return;
    };

    rt.block_on(async move {
        let Ok(listener) = TcpListener::from_std(std_listener) else {
            return;
        };
        let active_viewers = Arc::new(AtomicUsize::new(0));

        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let accepted = tokio::select! {
                biased;
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                res = listener.accept() => res,
            };

            let Ok((mut stream, peer_addr)) = accepted else {
                continue;
            };
            // Defense-in-depth: strictly reject any non-loopback peer socket.
            if !peer_addr.ip().is_loopback() {
                continue;
            }
            let _ = stream.set_nodelay(true);

            let Some(slot_guard) = try_acquire_viewer_slot(&active_viewers) else {
                let mut discard = [0u8; 1024];
                let _ = tokio::time::timeout(
                    Duration::from_millis(25),
                    stream.read(&mut discard),
                )
                .await;
                let _ = write_all_bounded(
                    &mut stream,
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
                let _ = stream.shutdown().await;
                continue;
            };

            let conn_frame_rx = frame_rx.clone();
            let conn_shutdown_rx = shutdown_rx.clone();
            tokio::spawn(async move {
                let _slot = slot_guard;
                handle_loopback_http_client(stream, bound_port, conn_frame_rx, conn_shutdown_rx)
                    .await;
            });
        }
    });
}

async fn write_all_bounded(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), ()> {
    match tokio::time::timeout(Duration::from_secs(3), stream.write_all(bytes)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

fn is_allowed_loopback_host_header(raw_host: &str, bound_port: u16) -> bool {
    let val = raw_host.trim();
    if val.is_empty() {
        return false;
    }
    if val == "127.0.0.1" || val.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if bound_port == 0 {
        return false;
    }
    let Some((host_part, port_part)) = val.rsplit_once(':') else {
        return false;
    };
    if host_part != "127.0.0.1" && !host_part.eq_ignore_ascii_case("localhost") {
        return false;
    }
    port_part.parse::<u16>().ok() == Some(bound_port)
}

fn is_allowed_loopback_origin_header(raw_origin: &str) -> bool {
    let val = raw_origin.trim();
    let rest = if let Some(r) = val
        .get(..7)
        .filter(|s| s.eq_ignore_ascii_case("http://"))
        .and_then(|_| val.get(7..))
    {
        r
    } else if let Some(r) = val
        .get(..8)
        .filter(|s| s.eq_ignore_ascii_case("https://"))
        .and_then(|_| val.get(8..))
    {
        r
    } else {
        return false;
    };
    if rest.is_empty() || rest.contains('/') || rest.contains('@') || rest.contains('?') {
        return false;
    }
    let host_part = match rest.rsplit_once(':') {
        Some((h, p)) => {
            if p.is_empty() || p.parse::<u16>().is_err() {
                return false;
            }
            h
        }
        None => rest,
    };
    host_part == "127.0.0.1" || host_part.eq_ignore_ascii_case("localhost")
}

fn parse_and_validate_loopback_http_request(
    hdr_bytes: &[u8],
    bound_port: u16,
) -> Result<(&str, &str), &'static [u8]> {
    const BAD_REQUEST: &[u8] =
        b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const FORBIDDEN: &[u8] =
        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    let text = std::str::from_utf8(hdr_bytes).map_err(|_| BAD_REQUEST)?;
    let mut lines = text.split("\r\n");
    let first_line = lines.next().ok_or(BAD_REQUEST)?;
    let mut parts = first_line.split_whitespace();
    let method = parts.next().ok_or(BAD_REQUEST)?;
    let raw_target = parts.next().ok_or(BAD_REQUEST)?;
    let _version = parts.next().ok_or(BAD_REQUEST)?;
    if parts.next().is_some() {
        return Err(BAD_REQUEST);
    }
    let path = raw_target.split('?').next().unwrap_or(raw_target);

    let mut saw_valid_host = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((raw_name, raw_val)) = line.split_once(':') else {
            return Err(BAD_REQUEST);
        };
        let name = raw_name.trim();
        let val = raw_val.trim();
        if name.eq_ignore_ascii_case("host") {
            if saw_valid_host {
                // Reject duplicate `Host:` headers (HTTP request smuggling / rebinding defense).
                return Err(FORBIDDEN);
            }
            if !is_allowed_loopback_host_header(val, bound_port) {
                return Err(FORBIDDEN);
            }
            saw_valid_host = true;
        } else if name.eq_ignore_ascii_case("sec-fetch-site") {
            if val.eq_ignore_ascii_case("cross-site") {
                return Err(FORBIDDEN);
            }
        } else if name.eq_ignore_ascii_case("origin") && !is_allowed_loopback_origin_header(val) {
            return Err(FORBIDDEN);
        }
    }

    if !saw_valid_host {
        return Err(FORBIDDEN);
    }
    Ok((method, path))
}

async fn handle_loopback_http_client(
    mut stream: TcpStream,
    bound_port: u16,
    mut frame_rx: watch::Receiver<Option<WebcamFramePacket>>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut req_buf = [0u8; 4096];
    let mut filled = 0usize;
    let mut hdr_end_opt: Option<usize> = None;
    let header_deadline = tokio::time::Instant::now() + Duration::from_secs(2);

    while filled < req_buf.len() {
        let read_res = tokio::select! {
            biased;
            _ = shutdown_rx.changed() => return,
            res = tokio::time::timeout_at(header_deadline, stream.read(&mut req_buf[filled..])) => res,
        };
        match read_res {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
            Ok(Ok(n)) => {
                filled += n;
                if let Some(pos) = req_buf[..filled].windows(4).position(|w| w == b"\r\n\r\n") {
                    hdr_end_opt = Some(pos + 4);
                    break;
                }
            }
        }
    }

    let Some(hdr_end) = hdr_end_opt else {
        let _ = write_all_bounded(
            &mut stream,
            b"HTTP/1.1 431 Request Header Fields Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    };

    let (method, path) = match parse_and_validate_loopback_http_request(&req_buf[..hdr_end], bound_port) {
        Ok(pair) => pair,
        Err(err_resp) => {
            let _ = write_all_bounded(&mut stream, err_resp).await;
            let _ = stream.shutdown().await;
            return;
        }
    };

    let is_head = method.eq_ignore_ascii_case("HEAD");
    if !method.eq_ignore_ascii_case("GET") && !is_head {
        let _ = write_all_bounded(
            &mut stream,
            b"HTTP/1.1 405 Method Not Allowed\r\nAllow: GET, HEAD\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        let _ = stream.shutdown().await;
        return;
    }

    match path {
        "/mjpeg" | "/video.mjpg" | "/stream.mjpg" => {
            let hdr = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: multipart/x-mixed-replace; boundary={MJPEG_BOUNDARY}\r\n\
                 Cache-Control: no-store, no-cache, must-revalidate, max-age=0\r\n\
                 Pragma: no-cache\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 Connection: close\r\n\r\n"
            );
            if write_all_bounded(&mut stream, hdr.as_bytes()).await.is_err() {
                return;
            }
            if is_head {
                return;
            }

            let mut last_seq = 0u64;
            let initial = frame_rx.borrow_and_update().clone();
            if let Some(pkt) = initial {
                last_seq = pkt.seq;
                if write_mjpeg_part(&mut stream, &pkt.jpeg_bytes).await.is_err() {
                    return;
                }
            }

            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                let changed = tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                        continue;
                    }
                    res = frame_rx.changed() => res,
                };
                if changed.is_err() {
                    break;
                }
                let next_pkt = frame_rx.borrow_and_update().clone();
                if let Some(pkt) = next_pkt {
                    if pkt.seq != last_seq {
                        last_seq = pkt.seq;
                        if write_mjpeg_part(&mut stream, &pkt.jpeg_bytes).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
        "/snapshot.jpg" => {
            let current = frame_rx.borrow().clone();
            match current {
                Some(pkt) => {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\n\
                         Content-Type: image/jpeg\r\n\
                         Content-Length: {}\r\n\
                         Cache-Control: no-store, no-cache, must-revalidate, max-age=0\r\n\
                         X-Content-Type-Options: nosniff\r\n\
                         Connection: close\r\n\r\n",
                        pkt.jpeg_bytes.len()
                    );
                    if write_all_bounded(&mut stream, hdr.as_bytes()).await.is_ok() && !is_head {
                        let _ = write_all_bounded(&mut stream, &pkt.jpeg_bytes).await;
                    }
                }
                None => {
                    let _ = write_all_bounded(
                        &mut stream,
                        b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                }
            }
        }
        "/" => {
            const HTML: &[u8] = b"<!doctype html><html><head><meta charset=\"utf-8\">\
                <title>Velox Camera</title>\
                <style>html,body{margin:0;width:100%;height:100%;background:#000;overflow:hidden;display:flex;align-items:center;justify-content:center}\
                img{width:100%;height:100%;object-fit:contain}</style></head>\
                <body><img src=\"/mjpeg\" alt=\"Velox Camera\"></body></html>";
            let hdr = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/html; charset=utf-8\r\n\
                 Content-Length: {}\r\n\
                 Cache-Control: no-store\r\n\
                 Content-Security-Policy: default-src 'none'; img-src 'self'; style-src 'unsafe-inline'\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 Connection: close\r\n\r\n",
                HTML.len()
            );
            if write_all_bounded(&mut stream, hdr.as_bytes()).await.is_ok() && !is_head {
                let _ = write_all_bounded(&mut stream, HTML).await;
            }
        }
        _ => {
            let _ = write_all_bounded(
                &mut stream,
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        }
    }
    let _ = stream.shutdown().await;
}

async fn write_mjpeg_part(stream: &mut TcpStream, jpeg_bytes: &[u8]) -> Result<(), ()> {
    let part_hdr = format!(
        "--{MJPEG_BOUNDARY}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
        jpeg_bytes.len()
    );
    write_all_bounded(stream, part_hdr.as_bytes()).await?;
    write_all_bounded(stream, jpeg_bytes).await?;
    write_all_bounded(stream, b"\r\n").await?;
    match tokio::time::timeout(Duration::from_secs(3), stream.flush()).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

// -----------------------------------------------------------------------------
// Win32 + Direct2D + WIC Native `"Velox Camera"` Window
// -----------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{mpsc, Arc, Once};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use tokio::sync::watch;
    use velox_core::i18n::pick;
    use windows::core::{Interface, PCWSTR};
    use windows::Foundation::Numerics::Matrix3x2;
    use windows::Win32::Foundation::{
        GlobalFree, BOOL, COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_F,
        D2D_SIZE_U,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget,
        ID2D1SolidColorBrush, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
        D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
        D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE,
        D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_REGULAR,
        DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        DWRITE_TEXT_ALIGNMENT_CENTER,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, EndPaint, InvalidateRect, PAINTSTRUCT,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource,
        IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
        WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IStream, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetClientRect, GetMessageW, GetWindowLongPtrW, KillTimer, LoadCursorW, PostMessageW,
        PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
        GWLP_USERDATA, HICON, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, MINMAXINFO, MSG,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_RESTORE, SW_SHOW, WINDOW_EX_STYLE, WM_APP,
        WM_CLOSE, WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO,
        WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_SIZE, WM_TIMER,
        WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
    };

    use super::{
        compute_aspect_fit_rect, SharedWebcamState, WebcamFramePacket, DEFAULT_WEBCAM_HEIGHT,
        DEFAULT_WEBCAM_WIDTH, MAX_WEBCAM_DIMENSION, WEBCAM_WINDOW_TITLE,
    };

    const WM_WEBCAM_FRAME: u32 = WM_APP + 41;
    const WM_WEBCAM_REFRESH: u32 = WM_APP + 42;
    const WM_WEBCAM_SHOW: u32 = WM_APP + 43;
    const WM_WEBCAM_SHUTDOWN: u32 = WM_APP + 44;
    const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

    const TIMER_HUD_HIDE_ID: usize = 1;
    const HUD_VISIBLE_DURATION: Duration = Duration::from_millis(2_200);
    const TOAST_VISIBLE_DURATION: Duration = Duration::from_millis(1_800);
    const D2DERR_RECREATE_TARGET_U32: u32 = 0x8899_000C;
    const CF_UNICODETEXT_ID: u32 = 13;

    static REGISTER_CAM_CLASS: Once = Once::new();

    pub(super) struct WebcamWindowHandle {
        hwnd_raw: Arc<AtomicIsize>,
        thread: Option<JoinHandle<()>>,
    }

    impl WebcamWindowHandle {
        fn hwnd(&self) -> Option<HWND> {
            let v = self.hwnd_raw.load(Ordering::Acquire);
            (v != 0).then_some(HWND(v as *mut c_void))
        }

        pub(super) fn notify_new_frame(&self, shared: &SharedWebcamState) {
            if let Some(hwnd) = self.hwnd() {
                if !shared.frame_wake_pending.swap(true, Ordering::AcqRel) {
                    unsafe {
                        let _ = PostMessageW(hwnd, WM_WEBCAM_FRAME, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }

        pub(super) fn apply_state_refresh(&self) {
            if let Some(hwnd) = self.hwnd() {
                unsafe {
                    let _ = PostMessageW(hwnd, WM_WEBCAM_REFRESH, WPARAM(0), LPARAM(0));
                }
            }
        }

        pub(super) fn request_show_and_focus(&self) {
            if let Some(hwnd) = self.hwnd() {
                unsafe {
                    let _ = PostMessageW(hwnd, WM_WEBCAM_SHOW, WPARAM(0), LPARAM(0));
                }
            }
        }

        pub(super) fn close_and_join(&mut self) {
            if let Some(hwnd) = self.hwnd() {
                unsafe {
                    let _ = PostMessageW(hwnd, WM_WEBCAM_SHUTDOWN, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(jh) = self.thread.take() {
                let _ = jh.join();
            }
            self.hwnd_raw.store(0, Ordering::Release);
        }
    }

    struct ComStaGuard(bool);
    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn encode_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Decodes an in-memory JPEG buffer into `32bppPBGRA` pixels (`stride = width * 4`) using WIC.
    pub(super) fn decode_jpeg_with_wic(
        wic_factory: &IWICImagingFactory,
        jpeg_bytes: &[u8],
        pixel_scratch: &mut Vec<u8>,
    ) -> Result<(u32, u32), String> {
        super::validate_webcam_jpeg_bytes(jpeg_bytes)?;
        unsafe {
            let stream = wic_factory
                .CreateStream()
                .map_err(|e| format!("WIC CreateStream: {e}"))?;
            stream
                .InitializeFromMemory(jpeg_bytes)
                .map_err(|e| format!("WIC InitializeFromMemory: {e}"))?;
            let istream: IStream = stream
                .cast()
                .map_err(|e| format!("WIC cast IStream: {e}"))?;
            let decoder = wic_factory
                .CreateDecoderFromStream(
                    &istream,
                    std::ptr::null(),
                    WICDecodeMetadataCacheOnDemand,
                )
                .map_err(|e| format!("WIC CreateDecoderFromStream: {e}"))?;
            let frame = decoder
                .GetFrame(0)
                .map_err(|e| format!("WIC GetFrame(0): {e}"))?;
            let mut w = 0u32;
            let mut h = 0u32;
            frame
                .GetSize(&mut w, &mut h)
                .map_err(|e| format!("WIC GetSize: {e}"))?;
            if w == 0 || h == 0 || w > MAX_WEBCAM_DIMENSION || h > MAX_WEBCAM_DIMENSION {
                return Err(format!("invalid decoded webcam JPEG dimensions {w}x{h}"));
            }

            let converter = wic_factory
                .CreateFormatConverter()
                .map_err(|e| format!("WIC CreateFormatConverter: {e}"))?;
            let src: IWICBitmapSource = frame
                .cast()
                .map_err(|e| format!("WIC cast IWICBitmapSource: {e}"))?;
            converter
                .Initialize(
                    &src,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None::<&IWICPalette>,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|e| format!("WIC FormatConverter Initialize: {e}"))?;

            let stride = w
                .checked_mul(4)
                .ok_or_else(|| "webcam stride overflow".to_owned())?;
            let total_bytes = (stride as usize)
                .checked_mul(h as usize)
                .ok_or_else(|| "webcam buffer overflow".to_owned())?;
            pixel_scratch.resize(total_bytes, 0);
            converter
                .CopyPixels(std::ptr::null(), stride, pixel_scratch)
                .map_err(|e| format!("WIC CopyPixels: {e}"))?;
            Ok((w, h))
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PillHit {
        Topmost,
        Mirror,
        FlipV,
        CopyUrl,
    }

    struct PillBtn {
        hit: PillHit,
        rect: D2D_RECT_F,
    }

    struct WindowContext {
        shared: Arc<SharedWebcamState>,
        frame_rx: watch::Receiver<Option<WebcamFramePacket>>,
        shutdown_tx: watch::Sender<bool>,
        d2d_factory: ID2D1Factory,
        dwrite_factory: IDWriteFactory,
        wic_factory: IWICImagingFactory,
        rt: Option<ID2D1HwndRenderTarget>,
        video_bitmap: Option<(u32, u32, ID2D1Bitmap)>,
        pixel_scratch: Vec<u8>,
        title_fmt: Option<IDWriteTextFormat>,
        body_fmt: Option<IDWriteTextFormat>,
        pill_fmt: Option<IDWriteTextFormat>,
        last_rendered_seq: u64,
        last_rotation_deg: u16,
        last_mirror_hint: bool,
        applied_topmost: bool,
        mouse_tracking: bool,
        hud_visible_until: Option<Instant>,
        toast_text: Option<(String, Instant)>,
        hud_timer_active: bool,
        pills: Vec<PillBtn>,
    }

    impl WindowContext {
        fn ensure_text_formats(&mut self) {
            if self.title_fmt.is_some() {
                return;
            }
            let font_w = encode_wide_null("Segoe UI");
            let locale_w = encode_wide_null("en-us");
            unsafe {
                if let Ok(fmt) = self.dwrite_factory.CreateTextFormat(
                    PCWSTR::from_raw(font_w.as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    18.0,
                    PCWSTR::from_raw(locale_w.as_ptr()),
                ) {
                    let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    self.title_fmt = Some(fmt);
                }
                if let Ok(fmt) = self.dwrite_factory.CreateTextFormat(
                    PCWSTR::from_raw(font_w.as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT_REGULAR,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    13.0,
                    PCWSTR::from_raw(locale_w.as_ptr()),
                ) {
                    let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    self.body_fmt = Some(fmt);
                }
                if let Ok(fmt) = self.dwrite_factory.CreateTextFormat(
                    PCWSTR::from_raw(font_w.as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    11.5,
                    PCWSTR::from_raw(locale_w.as_ptr()),
                ) {
                    let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    self.pill_fmt = Some(fmt);
                }
            }
        }

        fn ensure_render_target(&mut self, hwnd: HWND) -> Option<ID2D1HwndRenderTarget> {
            if let Some(ref rt) = self.rt {
                return Some(rt.clone());
            }
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            let w = (rc.right - rc.left).max(1) as u32;
            let h = (rc.bottom - rc.top).max(1) as u32;
            let raw_dpi = unsafe { GetDpiForWindow(hwnd) };
            let dpi = if (96..=480).contains(&raw_dpi) {
                raw_dpi as f32
            } else {
                96.0
            };
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let created = unsafe {
                self.d2d_factory
                    .CreateHwndRenderTarget(&rt_props, &hwnd_props)
            }
            .ok()?;
            // Force bitmap re-upload on the freshly created render target.
            self.video_bitmap = None;
            self.last_rendered_seq = 0;
            self.rt = Some(created.clone());
            Some(created)
        }

        fn sync_topmost(&mut self, hwnd: HWND) {
            let want = self.shared.topmost.load(Ordering::Acquire);
            if want != self.applied_topmost {
                self.applied_topmost = want;
                let insert_after = if want { HWND_TOPMOST } else { HWND_NOTOPMOST };
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        insert_after,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
        }

        fn arm_hud(&mut self, hwnd: HWND) {
            self.hud_visible_until = Some(Instant::now() + HUD_VISIBLE_DURATION);
            if !self.hud_timer_active {
                let timer = unsafe { SetTimer(hwnd, TIMER_HUD_HIDE_ID, 250, None) };
                self.hud_timer_active = timer != 0;
            }
        }

        fn show_toast(&mut self, hwnd: HWND, text: String) {
            self.toast_text = Some((text, Instant::now() + TOAST_VISIBLE_DURATION));
            self.arm_hud(hwnd);
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }

        fn ingest_latest_frame_if_needed(&mut self, rt: &ID2D1HwndRenderTarget) {
            let maybe_pkt = self.frame_rx.borrow().clone();
            let Some(pkt) = maybe_pkt else {
                return;
            };
            if pkt.seq == self.last_rendered_seq && self.video_bitmap.is_some() {
                return;
            }
            let Ok((w, h)) =
                decode_jpeg_with_wic(&self.wic_factory, &pkt.jpeg_bytes, &mut self.pixel_scratch)
            else {
                return;
            };
            let stride = w * 4;
            let reuse_ok = match self.video_bitmap {
                Some((bw, bh, ref bmp)) if bw == w && bh == h => unsafe {
                    bmp.CopyFromMemory(None, self.pixel_scratch.as_ptr().cast(), stride)
                        .is_ok()
                },
                _ => false,
            };
            if !reuse_ok {
                let props = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                };
                if let Ok(new_bmp) = unsafe {
                    rt.CreateBitmap(
                        D2D_SIZE_U {
                            width: w,
                            height: h,
                        },
                        Some(self.pixel_scratch.as_ptr().cast::<c_void>()),
                        stride,
                        &props,
                    )
                } {
                    self.video_bitmap = Some((w, h, new_bmp));
                }
            }
            self.last_rendered_seq = pkt.seq;
            self.last_rotation_deg = pkt.rotation_deg;
            self.last_mirror_hint = pkt.mirror_hint;
        }

        fn render(&mut self, hwnd: HWND) {
            self.ensure_text_formats();
            let Some(rt) = self.ensure_render_target(hwnd) else {
                return;
            };
            self.ingest_latest_frame_if_needed(&rt);

            let now = Instant::now();
            let hud_active = self.hud_visible_until.is_some_and(|until| now < until);
            if !hud_active {
                self.hud_visible_until = None;
            }
            if self
                .toast_text
                .as_ref()
                .is_some_and(|(_, until)| now >= *until)
            {
                self.toast_text = None;
            }

            unsafe {
                let size: D2D_SIZE_F = rt.GetSize();
                rt.BeginDraw();
                rt.SetTransform(&Matrix3x2::identity());
                rt.Clear(Some(&D2D1_COLOR_F {
                    r: 0.051,
                    g: 0.055,
                    b: 0.067,
                    a: 1.0,
                }));

                if let Some((bw, bh, ref bmp)) = self.video_bitmap {
                    let swapped = matches!(self.last_rotation_deg, 90 | 270);
                    let (eff_w, eff_h) = if swapped { (bh, bw) } else { (bw, bh) };
                    let (l, t, r, b) = compute_aspect_fit_rect(size.width, size.height, eff_w, eff_h);
                    let cx = (l + r) * 0.5;
                    let cy = (t + b) * 0.5;

                    let user_mirror = self.shared.mirrored.load(Ordering::Acquire);
                    let effective_mirror = user_mirror ^ self.last_mirror_hint;
                    let flip_v = self.shared.flip_vertical.load(Ordering::Acquire);
                    let sx = if effective_mirror { -1.0f32 } else { 1.0f32 };
                    let sy = if flip_v { -1.0f32 } else { 1.0f32 };

                    let scale_m = Matrix3x2 {
                        M11: sx,
                        M12: 0.0,
                        M21: 0.0,
                        M22: sy,
                        M31: cx - sx * cx,
                        M32: cy - sy * cy,
                    };
                    let angle_rad = (self.last_rotation_deg as f32).to_radians();
                    let (sin_a, cos_a) = angle_rad.sin_cos();
                    let rot_m = Matrix3x2 {
                        M11: cos_a,
                        M12: sin_a,
                        M21: -sin_a,
                        M22: cos_a,
                        M31: cx - cos_a * cx + sin_a * cy,
                        M32: cy - sin_a * cx - cos_a * cy,
                    };
                    rt.SetTransform(&(scale_m * rot_m));

                    let draw_rect = if swapped {
                        let draw_w = r - l;
                        let draw_h = b - t;
                        // Unrotated bitmap dimensions swapped around `(cx, cy)` before 90/270 rotation.
                        let half_w = draw_h * 0.5;
                        let half_h = draw_w * 0.5;
                        D2D_RECT_F {
                            left: cx - half_w,
                            top: cy - half_h,
                            right: cx + half_w,
                            bottom: cy + half_h,
                        }
                    } else {
                        D2D_RECT_F {
                            left: l,
                            top: t,
                            right: r,
                            bottom: b,
                        }
                    };
                    rt.DrawBitmap(
                        bmp,
                        Some(&draw_rect),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                    rt.SetTransform(&Matrix3x2::identity());
                } else {
                    self.draw_waiting_overlay(&rt, size);
                }

                self.pills.clear();
                if hud_active || self.video_bitmap.is_none() {
                    self.draw_hud_pills(&rt, size);
                }
                if let Some((ref msg, _)) = self.toast_text {
                    self.draw_toast(&rt, size, msg);
                }

                if let Err(err) = rt.EndDraw(None, None) {
                    if err.code().0 as u32 == D2DERR_RECREATE_TARGET_U32 {
                        self.rt = None;
                        self.video_bitmap = None;
                        self.last_rendered_seq = 0;
                    }
                }
            }
        }

        unsafe fn make_brush(&self, rt: &ID2D1HwndRenderTarget, r: f32, g: f32, b: f32, a: f32) -> Option<ID2D1SolidColorBrush> {
            rt.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a }, None).ok()
        }

        unsafe fn draw_waiting_overlay(&self, rt: &ID2D1HwndRenderTarget, size: D2D_SIZE_F) {
            let card_w = (size.width - 48.0).clamp(240.0, 460.0);
            let card_h = 132.0f32;
            let left = (size.width - card_w) * 0.5;
            let top = (size.height - card_h) * 0.5;
            let card = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left,
                    top,
                    right: left + card_w,
                    bottom: top + card_h,
                },
                radiusX: 18.0,
                radiusY: 18.0,
            };
            if let Some(bg) = self.make_brush(rt, 0.92, 0.95, 1.0, 0.065) {
                rt.FillRoundedRectangle(&card, &bg);
            }
            if let Some(border) = self.make_brush(rt, 0.43, 0.71, 1.0, 0.24) {
                rt.DrawRoundedRectangle(&card, &border, 1.0, None);
            }

            if let (Some(ref fmt), Some(fg)) = (
                &self.title_fmt,
                self.make_brush(rt, 0.95, 0.97, 1.0, 0.96),
            ) {
                let title_w: Vec<u16> = "Velox Camera".encode_utf16().collect();
                let r = D2D_RECT_F {
                    left: left + 16.0,
                    top: top + 18.0,
                    right: left + card_w - 16.0,
                    bottom: top + 48.0,
                };
                rt.DrawText(
                    &title_w,
                    fmt,
                    &r,
                    &fg,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    Default::default(),
                );
            }

            if let (Some(ref fmt), Some(sub)) = (
                &self.body_fmt,
                self.make_brush(rt, 0.72, 0.78, 0.88, 0.88),
            ) {
                let status = pick(
                    "In attesa del flusso fotocamera Android…",
                    "Waiting for Android phone camera stream…",
                );
                let sub_text = format!("{status}\nOBS / Browser: {}", self.shared.mjpeg_url());
                let sub_w: Vec<u16> = sub_text.encode_utf16().collect();
                let r = D2D_RECT_F {
                    left: left + 16.0,
                    top: top + 54.0,
                    right: left + card_w - 16.0,
                    bottom: top + card_h - 16.0,
                };
                rt.DrawText(
                    &sub_w,
                    fmt,
                    &r,
                    &sub,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    Default::default(),
                );
            }
        }

        unsafe fn draw_hud_pills(&mut self, rt: &ID2D1HwndRenderTarget, size: D2D_SIZE_F) {
            let Some(ref fmt) = self.pill_fmt else {
                return;
            };
            let is_top = self.shared.topmost.load(Ordering::Acquire);
            let is_mir = self.shared.mirrored.load(Ordering::Acquire);
            let is_flp = self.shared.flip_vertical.load(Ordering::Acquire);

            let items: [(PillHit, &str, bool, f32); 4] = [
                (PillHit::CopyUrl, "MJPEG [C]", false, 82.0),
                (PillHit::FlipV, "Flip [F]", is_flp, 66.0),
                (PillHit::Mirror, "Mirror [M]", is_mir, 82.0),
                (PillHit::Topmost, "Pin [T]", is_top, 68.0),
            ];

            let mut right_edge = (size.width - 12.0).max(80.0);
            let top = 12.0f32;
            let pill_h = 28.0f32;

            for (hit, label, active, width) in items {
                let left = right_edge - width;
                if left < 8.0 {
                    break;
                }
                let rect = D2D_RECT_F {
                    left,
                    top,
                    right: right_edge,
                    bottom: top + pill_h,
                };
                let rr = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: 14.0,
                    radiusY: 14.0,
                };
                let fill = if active {
                    self.make_brush(rt, 0.431, 0.710, 1.0, 0.34)
                } else {
                    self.make_brush(rt, 0.082, 0.086, 0.102, 0.82)
                };
                let rim = if active {
                    self.make_brush(rt, 0.431, 0.710, 1.0, 0.78)
                } else {
                    self.make_brush(rt, 0.92, 0.95, 1.0, 0.20)
                };
                let text_br = self.make_brush(rt, 0.95, 0.97, 1.0, 0.96);

                if let Some(b) = fill {
                    rt.FillRoundedRectangle(&rr, &b);
                }
                if let Some(b) = rim {
                    rt.DrawRoundedRectangle(&rr, &b, 1.0, None);
                }
                if let Some(b) = text_br {
                    let wchars: Vec<u16> = label.encode_utf16().collect();
                    rt.DrawText(
                        &wchars,
                        fmt,
                        &rect,
                        &b,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        Default::default(),
                    );
                }
                self.pills.push(PillBtn { hit, rect });
                right_edge = left - 8.0;
            }
        }

        unsafe fn draw_toast(&self, rt: &ID2D1HwndRenderTarget, size: D2D_SIZE_F, msg: &str) {
            let Some(ref fmt) = self.pill_fmt else {
                return;
            };
            let w = (msg.len() as f32 * 7.2 + 32.0).clamp(160.0, (size.width - 24.0).max(160.0));
            let h = 30.0f32;
            let left = (size.width - w) * 0.5;
            let top = (size.height - h - 16.0).max(12.0);
            let rect = D2D_RECT_F {
                left,
                top,
                right: left + w,
                bottom: top + h,
            };
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: 15.0,
                radiusY: 15.0,
            };
            if let Some(bg) = self.make_brush(rt, 0.082, 0.086, 0.102, 0.90) {
                rt.FillRoundedRectangle(&rr, &bg);
            }
            if let Some(rim) = self.make_brush(rt, 0.431, 0.710, 1.0, 0.55) {
                rt.DrawRoundedRectangle(&rr, &rim, 1.0, None);
            }
            if let Some(fg) = self.make_brush(rt, 0.95, 0.97, 1.0, 0.98) {
                let wchars: Vec<u16> = msg.encode_utf16().collect();
                rt.DrawText(
                    &wchars,
                    fmt,
                    &rect,
                    &fg,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    Default::default(),
                );
            }
        }

        fn handle_pill_action(&mut self, hwnd: HWND, hit: PillHit) {
            match hit {
                PillHit::Topmost => {
                    let next = !self.shared.topmost.load(Ordering::Acquire);
                    self.shared.topmost.store(next, Ordering::Release);
                    self.sync_topmost(hwnd);
                    let lbl = if next {
                        pick("Sempre in primo piano: ON", "Always on top: ON")
                    } else {
                        pick("Sempre in primo piano: OFF", "Always on top: OFF")
                    };
                    self.show_toast(hwnd, lbl.to_owned());
                }
                PillHit::Mirror => {
                    let next = !self.shared.mirrored.load(Ordering::Acquire);
                    self.shared.mirrored.store(next, Ordering::Release);
                    let lbl = if next {
                        pick("Specchio orizzontale: ON", "Mirror: ON")
                    } else {
                        pick("Specchio orizzontale: OFF", "Mirror: OFF")
                    };
                    self.show_toast(hwnd, lbl.to_owned());
                }
                PillHit::FlipV => {
                    let next = !self.shared.flip_vertical.load(Ordering::Acquire);
                    self.shared.flip_vertical.store(next, Ordering::Release);
                    let lbl = if next {
                        pick("Capovolgi verticale: ON", "Vertical flip: ON")
                    } else {
                        pick("Capovolgi verticale: OFF", "Vertical flip: OFF")
                    };
                    self.show_toast(hwnd, lbl.to_owned());
                }
                PillHit::CopyUrl => {
                    let url = self.shared.mjpeg_url();
                    if copy_unicode_text_to_clipboard(hwnd, &url) {
                        self.show_toast(
                            hwnd,
                            pick(
                                format!("URL OBS copiato: {url}"),
                                format!("Copied OBS URL: {url}"),
                            ),
                        );
                    }
                }
            }
        }
    }

    fn copy_unicode_text_to_clipboard(hwnd: HWND, text: &str) -> bool {
        let wide = encode_wide_null(text);
        let byte_len = wide.len() * 2;
        unsafe {
            if OpenClipboard(hwnd).is_err() {
                return false;
            }
            let _ = EmptyClipboard();
            let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
                let _ = CloseClipboard();
                return false;
            };
            let dst = GlobalLock(hmem);
            if dst.is_null() {
                let _ = GlobalFree(hmem);
                let _ = CloseClipboard();
                return false;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), dst.cast::<u8>(), byte_len);
            let _ = GlobalUnlock(hmem);
            let ok = SetClipboardData(CF_UNICODETEXT_ID, windows::Win32::Foundation::HANDLE(hmem.0))
                .is_ok();
            if !ok {
                let _ = GlobalFree(hmem);
            }
            let _ = CloseClipboard();
            ok
        }
    }

    fn apply_win11_dark_chrome(hwnd: HWND) {
        unsafe {
            let dark: BOOL = BOOL(1);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            );
            let round: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&round as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
        }
    }

    pub(super) fn spawn_webcam_window(
        shared: Arc<SharedWebcamState>,
        frame_rx: watch::Receiver<Option<WebcamFramePacket>>,
        shutdown_tx: watch::Sender<bool>,
    ) -> Result<WebcamWindowHandle, String> {
        let hwnd_raw = Arc::new(AtomicIsize::new(0));
        let hwnd_slot = Arc::clone(&hwnd_raw);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

        let thread = std::thread::Builder::new()
            .name("velox-cam-win".to_owned())
            .spawn(move || {
                let _com = ComStaGuard(unsafe {
                    CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok()
                });

                let d2d_factory: ID2D1Factory =
                    match unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) } {
                        Ok(f) => f,
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("D2D1CreateFactory: {e}")));
                            return;
                        }
                    };
                let dwrite_factory: IDWriteFactory =
                    match unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) } {
                        Ok(f) => f,
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("DWriteCreateFactory: {e}")));
                            return;
                        }
                    };
                let wic_factory: IWICImagingFactory = match unsafe {
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                } {
                    Ok(f) => f,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("WIC CoCreateInstance: {e}")));
                        return;
                    }
                };

                let class_w = encode_wide_null("VeloxCameraWindowClass");
                let hinstance = unsafe { GetModuleHandleW(PCWSTR::null()).unwrap_or_default() };

                REGISTER_CAM_CLASS.call_once(|| unsafe {
                    let bg_brush = CreateSolidBrush(COLORREF(0x0011_0E0D));
                    let wc = WNDCLASSEXW {
                        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                        style: CS_HREDRAW | CS_VREDRAW,
                        lpfnWndProc: Some(webcam_wnd_proc),
                        hInstance: hinstance.into(),
                        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                        hbrBackground: bg_brush,
                        lpszClassName: PCWSTR::from_raw(class_w.as_ptr()),
                        hIcon: HICON::default(),
                        ..Default::default()
                    };
                    let _ = RegisterClassExW(&wc);
                });

                let initial_topmost = shared.topmost.load(Ordering::Acquire);
                let ctx = Box::new(WindowContext {
                    shared: Arc::clone(&shared),
                    frame_rx,
                    shutdown_tx: shutdown_tx.clone(),
                    d2d_factory,
                    dwrite_factory,
                    wic_factory,
                    rt: None,
                    video_bitmap: None,
                    pixel_scratch: Vec::new(),
                    title_fmt: None,
                    body_fmt: None,
                    pill_fmt: None,
                    last_rendered_seq: 0,
                    last_rotation_deg: 0,
                    last_mirror_hint: false,
                    applied_topmost: false,
                    mouse_tracking: false,
                    hud_visible_until: None,
                    toast_text: None,
                    hud_timer_active: false,
                    pills: Vec::with_capacity(4),
                });

                let mut win_rect = RECT {
                    left: 0,
                    top: 0,
                    right: DEFAULT_WEBCAM_WIDTH,
                    bottom: DEFAULT_WEBCAM_HEIGHT,
                };
                unsafe {
                    let _ = AdjustWindowRectEx(
                        &mut win_rect,
                        WS_OVERLAPPEDWINDOW,
                        false,
                        WINDOW_EX_STYLE(0),
                    );
                }
                let win_w = (win_rect.right - win_rect.left).max(DEFAULT_WEBCAM_WIDTH);
                let win_h = (win_rect.bottom - win_rect.top).max(DEFAULT_WEBCAM_HEIGHT);
                let title_w = encode_wide_null(WEBCAM_WINDOW_TITLE);

                let ctx_raw = Box::into_raw(ctx);
                let hwnd = match unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        PCWSTR::from_raw(class_w.as_ptr()),
                        PCWSTR::from_raw(title_w.as_ptr()),
                        WS_OVERLAPPEDWINDOW,
                        120,
                        120,
                        win_w,
                        win_h,
                        HWND::default(),
                        None,
                        hinstance,
                        Some(ctx_raw.cast::<c_void>()),
                    )
                } {
                    Ok(h) if !h.0.is_null() => h,
                    Err(e) => {
                        unsafe {
                            drop(Box::from_raw(ctx_raw));
                        }
                        let _ = ready_tx.send(Err(format!("CreateWindowExW(Velox Camera): {e}")));
                        return;
                    }
                    _ => {
                        unsafe {
                            drop(Box::from_raw(ctx_raw));
                        }
                        let _ = ready_tx
                            .send(Err("CreateWindowExW(Velox Camera) returned null".to_owned()));
                        return;
                    }
                };

                apply_win11_dark_chrome(hwnd);
                if initial_topmost {
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
                hwnd_slot.store(hwnd.0 as isize, Ordering::Release);
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                let _ = ready_tx.send(Ok(()));

                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) }.as_bool() {
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                hwnd_slot.store(0, Ordering::Release);
                shared.window_alive.store(false, Ordering::Release);
                let _ = shutdown_tx.send(true);
            })
            .map_err(|e| format!("failed to spawn velox-cam-win thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(WebcamWindowHandle {
                hwnd_raw,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => Err("timed out creating Velox Camera window".to_owned()),
        }
    }

    unsafe extern "system" fn webcam_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_CREATE {
            if lparam.0 != 0 {
                let cs = &*(lparam.0 as *const CREATESTRUCTW);
                if !cs.lpCreateParams.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                }
            }
            return LRESULT(0);
        }

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowContext;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                drop(Box::from_raw(ptr));
            }));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let ctx = &mut *ptr;
            match msg {
                WM_ERASEBKGND => Some(LRESULT(1)),
                WM_GETMINMAXINFO => {
                    if lparam.0 != 0 {
                        let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                        let dpi = GetDpiForWindow(hwnd).clamp(96, 384) as i32;
                        mmi.ptMinTrackSize.x = (320 * dpi) / 96;
                        mmi.ptMinTrackSize.y = (180 * dpi) / 96;
                    }
                    Some(LRESULT(0))
                }
                WM_DPICHANGED => {
                    let new_dpi_u32 = (wparam.0 & 0xFFFF) as u32;
                    let dpi = if (96..=480).contains(&new_dpi_u32) {
                        new_dpi_u32 as f32
                    } else {
                        let queried = GetDpiForWindow(hwnd);
                        if (96..=480).contains(&queried) {
                            queried as f32
                        } else {
                            96.0
                        }
                    };
                    if let Some(ref rt) = ctx.rt {
                        rt.SetDpi(dpi, dpi);
                    }
                    if lparam.0 != 0 {
                        let suggested = &*(lparam.0 as *const RECT);
                        let _ = SetWindowPos(
                            hwnd,
                            HWND::default(),
                            suggested.left,
                            suggested.top,
                            (suggested.right - suggested.left).max(320),
                            (suggested.bottom - suggested.top).max(180),
                            SWP_NOACTIVATE,
                        );
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    Some(LRESULT(0))
                }
                WM_SIZE => {
                    let w = (lparam.0 as u32) & 0xFFFF;
                    let h = ((lparam.0 as u32) >> 16) & 0xFFFF;
                    if w > 0 && h > 0 {
                        if let Some(ref rt) = ctx.rt {
                            let _ = rt.Resize(&D2D_SIZE_U {
                                width: w,
                                height: h,
                            });
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    Some(LRESULT(0))
                }
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let _ = BeginPaint(hwnd, &mut ps);
                    ctx.render(hwnd);
                    let _ = EndPaint(hwnd, &ps);
                    Some(LRESULT(0))
                }
                WM_WEBCAM_FRAME => {
                    ctx.shared.frame_wake_pending.store(false, Ordering::Release);
                    let _ = InvalidateRect(hwnd, None, false);
                    Some(LRESULT(0))
                }
                WM_WEBCAM_REFRESH => {
                    ctx.sync_topmost(hwnd);
                    let _ = InvalidateRect(hwnd, None, false);
                    Some(LRESULT(0))
                }
                WM_WEBCAM_SHOW => {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                    ctx.arm_hud(hwnd);
                    let _ = InvalidateRect(hwnd, None, false);
                    Some(LRESULT(0))
                }
                WM_MOUSEMOVE => {
                    if !ctx.mouse_tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme).is_ok() {
                            ctx.mouse_tracking = true;
                        }
                    }
                    let was_hidden = ctx.hud_visible_until.is_none();
                    ctx.arm_hud(hwnd);
                    if was_hidden {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    Some(LRESULT(0))
                }
                WM_MOUSELEAVE_MSG => {
                    ctx.mouse_tracking = false;
                    Some(LRESULT(0))
                }
                WM_LBUTTONDOWN => {
                    let dpi = GetDpiForWindow(hwnd).clamp(96, 384) as f32;
                    let scale = 96.0 / dpi;
                    let px_x = ((lparam.0 as i16) as f32) * scale;
                    let px_y = (((lparam.0 >> 16) as i16) as f32) * scale;
                    ctx.arm_hud(hwnd);
                    let hit = ctx
                        .pills
                        .iter()
                        .find(|p| {
                            px_x >= p.rect.left
                                && px_x <= p.rect.right
                                && px_y >= p.rect.top
                                && px_y <= p.rect.bottom
                        })
                        .map(|p| p.hit);
                    if let Some(h) = hit {
                        ctx.handle_pill_action(hwnd, h);
                    } else {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    Some(LRESULT(0))
                }
                WM_KEYDOWN => {
                    let vk = (wparam.0 & 0xFF) as u32;
                    match vk {
                        0x54 => ctx.handle_pill_action(hwnd, PillHit::Topmost), // 'T'
                        0x4D => ctx.handle_pill_action(hwnd, PillHit::Mirror),  // 'M'
                        0x46 | 0x56 => ctx.handle_pill_action(hwnd, PillHit::FlipV), // 'F' / 'V'
                        0x43 => ctx.handle_pill_action(hwnd, PillHit::CopyUrl), // 'C'
                        _ => {}
                    }
                    Some(LRESULT(0))
                }
                WM_TIMER => {
                    if wparam.0 == TIMER_HUD_HIDE_ID {
                        let now = Instant::now();
                        let hud_expired =
                            ctx.hud_visible_until.is_none_or(|until| now >= until);
                        let toast_expired = ctx
                            .toast_text
                            .as_ref()
                            .is_none_or(|(_, until)| now >= *until);
                        if toast_expired {
                            ctx.toast_text = None;
                        }
                        if hud_expired && toast_expired {
                            ctx.hud_visible_until = None;
                            // Quiet-When-Idle: immediately kill timer so idle CPU is strictly 0%!
                            let _ = KillTimer(hwnd, TIMER_HUD_HIDE_ID);
                            ctx.hud_timer_active = false;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    Some(LRESULT(0))
                }
                WM_CLOSE | WM_WEBCAM_SHUTDOWN => {
                    if ctx.hud_timer_active {
                        let _ = KillTimer(hwnd, TIMER_HUD_HIDE_ID);
                        ctx.hud_timer_active = false;
                    }
                    ctx.shared.window_alive.store(false, Ordering::Release);
                    let _ = ctx.shutdown_tx.send(true);
                    let _ = DestroyWindow(hwnd);
                    Some(LRESULT(0))
                }
                WM_DESTROY => {
                    ctx.rt = None;
                    ctx.video_bitmap = None;
                    PostQuitMessage(0);
                    Some(LRESULT(0))
                }
                _ => None,
            }
        }));

        match result {
            Ok(Some(res)) => res,
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    #[cfg(test)]
    pub(super) fn encode_tiny_solid_jpeg_via_wic(w: u32, h: u32) -> Vec<u8> {
        use windows::Win32::Graphics::Imaging::{
            GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR, WICBitmapEncoderNoCache,
        };
        use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
        use windows::Win32::System::Com::STREAM_SEEK_SET;
        use windows::Win32::Foundation::HGLOBAL;

        unsafe {
            let _com = ComStaGuard(CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok());
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
            let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).unwrap();
            let encoder = factory
                .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
                .unwrap();
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .unwrap();
            let mut frame = None;
            let mut props = None;
            encoder.CreateNewFrame(&mut frame, &mut props).unwrap();
            let frame = frame.unwrap();
            frame.Initialize(props.as_ref()).unwrap();
            frame.SetSize(w, h).unwrap();
            let mut fmt = GUID_WICPixelFormat24bppBGR;
            frame.SetPixelFormat(&mut fmt).unwrap();
            let stride = w * 3;
            let pixels = vec![0x44u8; (stride * h) as usize];
            frame.WritePixels(h, stride, &pixels).unwrap();
            frame.Commit().unwrap();
            encoder.Commit().unwrap();

            let mut end_pos = 0u64;
            stream
                .Seek(0, windows::Win32::System::Com::STREAM_SEEK_CUR, Some(&mut end_pos))
                .unwrap();
            stream.Seek(0, STREAM_SEEK_SET, None).unwrap();
            let mut out = vec![0u8; end_pos as usize];
            let mut read_bytes = 0u32;
            let _ = stream.Read(
                out.as_mut_ptr().cast(),
                out.len() as u32,
                Some(&mut read_bytes),
            );
            out.truncate(read_bytes as usize);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn validates_jpeg_bounds_and_aspect_fit_math() {
        assert!(validate_webcam_jpeg_bytes(&[]).is_err());
        assert!(validate_webcam_jpeg_bytes(&[0x89, b'P', b'N', b'G']).is_err());
        assert!(validate_webcam_jpeg_bytes(&[0xFF, 0xD8, 0xFF, 0xD9]).is_ok());

        // 16:9 frame in 640x480 4:3 window -> letterboxed top/bottom (640x360 centered at y=60..420).
        let (l, t, r, b) = compute_aspect_fit_rect(640.0, 480.0, 1920, 1080);
        assert!((l - 0.0).abs() < 0.5);
        assert!((t - 60.0).abs() < 0.5);
        assert!((r - 640.0).abs() < 0.5);
        assert!((b - 420.0).abs() < 0.5);

        // Idle controller uses zero sockets/threads and returns None URL.
        let ctrl = WebcamWindowController::new();
        assert!(!ctrl.is_running());
        assert_eq!(ctrl.local_mjpeg_url(), None);
        assert!(!ctrl.is_topmost());
        assert!(ctrl.toggle_mirror());
        assert!(ctrl.is_mirrored());
    }

    #[cfg(windows)]
    #[test]
    fn wic_decodes_jpeg_and_loopback_mjpeg_server_streams_multipart_and_caps_viewers() {
        let jpeg = platform::encode_tiny_solid_jpeg_via_wic(16, 12);
        validate_webcam_jpeg_bytes(&jpeg).expect("WIC-encoded JPEG must validate");

        // 1. Verify WIC JPEG -> 32bppPBGRA decode directly.
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            let factory: windows::Win32::Graphics::Imaging::IWICImagingFactory =
                windows::Win32::System::Com::CoCreateInstance(
                    &windows::Win32::Graphics::Imaging::CLSID_WICImagingFactory,
                    None,
                    windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
                )
                .unwrap();
            let mut scratch = Vec::new();
            let (dw, dh) = platform::decode_jpeg_with_wic(&factory, &jpeg, &mut scratch)
                .expect("WIC decode must succeed");
            assert_eq!((dw, dh), (16, 12));
            assert_eq!(scratch.len(), 16 * 12 * 4);
        }

        // 2. Spin up strictly-loopback MJPEG server directly (no desktop GUI flicker during `cargo test`!)
        //    and verify `/snapshot.jpg`, `/mjpeg` multipart framing, and 4-viewer cap.
        let (frame_tx, frame_rx) = watch::channel::<Option<WebcamFramePacket>>(None);
        let (shutdown_tx, shutdown_rx) = watch::channel::<bool>(false);
        let listener =
            std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        assert!(addr.ip().is_loopback());

        let srv = std::thread::spawn(move || {
            run_loopback_mjpeg_server(listener, frame_rx, shutdown_rx);
        });

        let _ = frame_tx.send(Some(WebcamFramePacket {
            jpeg_bytes: Arc::<[u8]>::from(jpeg.clone()),
            seq: 1,
            rotation_deg: 0,
            mirror_hint: false,
        }));

        // `/snapshot.jpg` with `Host: 127.0.0.1:<port>` returns exact JPEG payload.
        let mut snap_conn = std::net::TcpStream::connect(addr).unwrap();
        snap_conn
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let req_with_port = format!(
            "GET /snapshot.jpg HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            addr.port()
        );
        snap_conn.write_all(req_with_port.as_bytes()).unwrap();
        let mut snap_resp = Vec::new();
        snap_conn.read_to_end(&mut snap_resp).unwrap();
        let snap_hdr_end = snap_resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP header separator")
            + 4;
        assert!(std::str::from_utf8(&snap_resp[..snap_hdr_end])
            .unwrap()
            .starts_with("HTTP/1.1 200 OK"));
        assert_eq!(&snap_resp[snap_hdr_end..], jpeg.as_slice());
        drop(snap_conn);

        // DNS-rebinding `Host: evil.example` and `Host: evil.example:<port>` MUST get `403 Forbidden`.
        for bad_req in [
            "GET /snapshot.jpg HTTP/1.1\r\nHost: evil.example\r\n\r\n".to_owned(),
            format!(
                "GET /snapshot.jpg HTTP/1.1\r\nHost: evil.example:{}\r\n\r\n",
                addr.port()
            ),
            "GET /snapshot.jpg HTTP/1.1\r\n\r\n".to_owned(),
            format!(
                "GET /snapshot.jpg HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nSec-Fetch-Site: cross-site\r\n\r\n",
                addr.port()
            ),
            format!(
                "GET /snapshot.jpg HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: https://evil.example\r\n\r\n",
                addr.port()
            ),
        ] {
            let mut c = std::net::TcpStream::connect(addr).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            c.write_all(bad_req.as_bytes()).unwrap();
            let mut resp = Vec::new();
            c.read_to_end(&mut resp).unwrap();
            assert!(
                String::from_utf8_lossy(&resp).starts_with("HTTP/1.1 403 Forbidden"),
                "expected 403 Forbidden for request {:?}, got {:?}",
                bad_req,
                String::from_utf8_lossy(&resp)
            );
        }

        // Oversized 4096-byte header without `\r\n\r\n` MUST be rejected (`431`).
        {
            let mut c = std::net::TcpStream::connect(addr).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut huge = b"GET /snapshot.jpg HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Pad: ".to_vec();
            huge.resize(4096, b'A');
            c.write_all(&huge).unwrap();
            let mut resp = Vec::new();
            c.read_to_end(&mut resp).unwrap();
            assert!(
                String::from_utf8_lossy(&resp).starts_with("HTTP/1.1 431"),
                "expected 431 for unterminated 4096B request, got {:?}",
                String::from_utf8_lossy(&resp)
            );
        }

        // `/mjpeg` streams `multipart/x-mixed-replace; boundary=veloxframe` + `--veloxframe`.
        let mut mjpeg_conn = std::net::TcpStream::connect(addr).unwrap();
        mjpeg_conn
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        mjpeg_conn
            .write_all(b"GET /mjpeg HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut chunk = vec![0u8; 4096];
        let mut got = 0usize;
        while got < chunk.len() {
            let n = mjpeg_conn.read(&mut chunk[got..]).unwrap();
            if n == 0 {
                break;
            }
            got += n;
            if chunk[..got]
                .windows(b"--veloxframe\r\n".len())
                .any(|w| w == b"--veloxframe\r\n")
            {
                break;
            }
        }
        let preview = String::from_utf8_lossy(&chunk[..got]);
        assert!(preview.contains("multipart/x-mixed-replace; boundary=veloxframe"));
        assert!(preview.contains("--veloxframe\r\nContent-Type: image/jpeg"));

        // Verify `MAX_LOCAL_MJPEG_VIEWERS == 4`: open 3 more active `/mjpeg` viewers (total 4),
        // then confirm a 5th concurrent viewer is rejected with `503 Service Unavailable`.
        let mut extra_viewers = Vec::new();
        for _ in 0..3 {
            let mut v = std::net::TcpStream::connect(addr).unwrap();
            v.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            v.write_all(b"GET /mjpeg HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                .unwrap();
            let mut hdr = [0u8; 64];
            let n = v.read(&mut hdr).unwrap();
            assert!(String::from_utf8_lossy(&hdr[..n]).starts_with("HTTP/1.1 200 OK"));
            extra_viewers.push(v);
        }

        let mut fifth = std::net::TcpStream::connect(addr).unwrap();
        fifth
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        fifth
            .write_all(b"GET /snapshot.jpg HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut fifth_resp = Vec::new();
        fifth.read_to_end(&mut fifth_resp).unwrap();
        assert!(
            String::from_utf8_lossy(&fifth_resp).starts_with("HTTP/1.1 503"),
            "5th concurrent viewer must receive 503 Service Unavailable"
        );

        let _ = shutdown_tx.send(true);
        drop(extra_viewers);
        drop(mjpeg_conn);
        srv.join().unwrap();
    }
}
