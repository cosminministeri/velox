use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{
    AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering,
};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use thiserror::Error;
use tokio::sync::mpsc::UnboundedSender;
use velox_core::abr::QualityProfile;
use velox_core::clipboard_history::{
    build_aether_clipboard_payload, sanitize_clipboard_source_device, ClipboardHistory,
};
use velox_core::file_sync::{FileTransferProgress, ListDirResp};
use velox_core::protocol::{
    AetherClipboardPayload, AetherDeviceTelemetry, ChromaMode, CodecId, DeviceCapabilities,
    DisplayInfo, PlatformKind,
};
use velox_core::stats::SessionStats;
use velox_core::transport::QuicClientSession;
use velox_core::{CursorShapeData, MAX_CURSOR_RGBA_BYTES, MAX_CURSOR_SHAPE_DIM};

use crate::clipboard::{
    compute_files_clipboard_hash, LocalClipboardChange, PreparedRemoteClipboard,
};
use crate::decode::mf_hw::DecodedFrame;
use crate::file_dialog::{default_client_receive_dir, open_folder_in_explorer};
use crate::input_map::{
    codec_hud_label, format_hud_title_with_grab, quality_profile_from_wparam,
    quality_profile_to_wparam, HudTelemetry,
};
use crate::overlay_d2d::{
    LaserPingStore, OverlayClipboardItem, OverlayClipboardList, OverlayResolutionChoice,
    OverlayTransferStatus, OverlayView, RemoteDirListing, CLIPBOARD_LIST_VISIBLE_ROWS,
    REMOTE_LIST_VISIBLE_ROWS,
};

/// Thread-safe holder for the active `QuicClientSession` enabling seamless Wi-Fi <-> 5G
/// auto-reconnect without closing or recreating the native Win32 viewer window.
pub struct LiveClientSession {
    inner: Mutex<Arc<QuicClientSession>>,
}

impl LiveClientSession {
    pub fn new(session: Arc<QuicClientSession>) -> Self {
        Self {
            inner: Mutex::new(session),
        }
    }

    pub fn current(&self) -> Arc<QuicClientSession> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn replace(&self, next: Arc<QuicClientSession>) -> Arc<QuicClientSession> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut *guard, next)
    }
}

/// Validates that a visible `CursorShapeData` has dimensions in `1..=64` and exact RGBA byte size.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn validate_cursor_shape_rgba(shape: &CursorShapeData) -> bool {
    if !shape.visible {
        return false;
    }
    if shape.width == 0
        || shape.height == 0
        || shape.width > MAX_CURSOR_SHAPE_DIM
        || shape.height > MAX_CURSOR_SHAPE_DIM
    {
        return false;
    }
    let expected = usize::from(shape.width)
        .saturating_mul(usize::from(shape.height))
        .saturating_mul(4);
    expected > 0 && expected <= MAX_CURSOR_RGBA_BYTES && shape.rgba.len() == expected
}

/// Converts packed RGBA8 pixel data into BGRA8 pixel data for a Win32 top-down 32bpp DIB section.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn convert_rgba_to_bgra(rgba: &[u8], dst: &mut [u8]) {
    let pixel_count = (rgba.len() / 4).min(dst.len() / 4);
    for i in 0..pixel_count {
        let base = i * 4;
        dst[base] = rgba[base + 2];
        dst[base + 1] = rgba[base + 1];
        dst[base + 2] = rgba[base];
        dst[base + 3] = rgba[base + 3];
    }
}

/// Builds a WORD-aligned 1bpp monochrome AND-mask bitmap matching a top-down RGBA cursor image
/// (bit `1` where `alpha == 0`, `0` where opaque/translucent).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn build_cursor_and_mask_1bpp(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    let row_bytes = width.div_ceil(16) * 2;
    let mut mask = vec![0u8; row_bytes.saturating_mul(height)];
    for y in 0..height {
        let row_off = y * row_bytes;
        for x in 0..width {
            let alpha = rgba
                .get((y * width + x) * 4 + 3)
                .copied()
                .unwrap_or(0);
            if alpha == 0 {
                mask[row_off + (x / 8)] |= 0x80 >> (x % 8);
            }
        }
    }
    mask
}

const MAX_PENDING_REMOTE_CLIPBOARD: usize = 8;
/// Duration before a collapsed Ag-Sync overlay notification toast auto-dismisses cleanly.
const TOAST_AUTO_DISMISS_DURATION: Duration = Duration::from_secs(6);

#[derive(Default)]
struct TransferStatusSlot {
    status: OverlayTransferStatus,
    toast_expires_at: Option<Instant>,
}

impl TransferStatusSlot {
    fn sync_toast_deadline(&mut self, now: Instant) {
        if self.status.active_toast().is_some() {
            self.toast_expires_at = Some(now + TOAST_AUTO_DISMISS_DURATION);
        } else {
            self.toast_expires_at = None;
        }
    }

    /// Clears an expired notification toast, returning `true` only when a visible toast was dismissed.
    fn expire_toast_if_needed(&mut self, now: Instant) -> bool {
        if let Some(deadline) = self.toast_expires_at {
            if now >= deadline {
                self.toast_expires_at = None;
                return self.status.toast_text.take().is_some();
            }
        }
        false
    }
}

/// Asynchronous Ag-Sync command dispatched from the Win32 UI thread to the background Tokio worker.
#[derive(Debug, Clone)]
pub enum FileSyncCommand {
    PushPaths {
        paths: Vec<PathBuf>,
        smart_exclude: bool,
        place_in_clipboard: bool,
        clipboard_limits: bool,
        from_drop: bool,
    },
    /// Compresses a raw `CF_DIB`/`CF_DIBV5` snapshot to lossless PNG via WIC off the UI thread
    /// and transmits `ClipboardPayload::ImagePng` to the Host without blocking D3D11 frames.
    EncodeAndSendDib {
        dib_bytes: Vec<u8>,
    },
    ListRemoteDir {
        path: String,
    },
    PullRemotePath {
        remote_path: String,
        smart_exclude: bool,
    },
    CancelActiveTransfer,
    SetPrivacyMode(bool),
    SetChromaMode(ChromaMode),
    SendLaserPing {
        x_norm: u16,
        y_norm: u16,
        color_idx: u8,
    },
    /// Transmits an Aether v2 metadata-rich clipboard text payload (`ClipboardV2`) alongside
    /// the legacy `ClipboardPayload::Text` message without blocking the Win32 UI thread.
    SendClipboardV2(AetherClipboardPayload),
}

#[derive(Debug, Error)]
pub enum WindowError {
    #[cfg(windows)]
    #[error("Win32 window call '{op}' failed: {detail}")]
    Win32 { op: &'static str, detail: String },
    #[cfg(not(windows))]
    #[error("native Win32 viewer window is only supported on Windows")]
    UnsupportedPlatform,
}

/// Configuration required to initialize the native Win32 viewer window.
pub struct ViewerWindowConfig {
    pub host_platform: PlatformKind,
    pub capabilities: DeviceCapabilities,
    pub initial_video_width: u16,
    pub initial_video_height: u16,
    pub initial_codec: CodecId,
    pub initial_profile: QualityProfile,
    pub screen_width: i32,
    pub screen_height: i32,
    /// Must remain `false` by default so Velox always opens windowed unless `--fullscreen` is passed.
    pub start_fullscreen: bool,
    pub initial_vsync: bool,
    pub preferred_graphics_engine: velox_core::settings::GraphicsEngine,
    pub initial_immersive: bool,
    pub show_overlay_button: bool,
    pub show_stats_hud: bool,
    pub initial_relative_mouse: bool,
    pub initial_resolution_choice: OverlayResolutionChoice,
    pub initial_chroma_mode: ChromaMode,
    pub initial_privacy_mode: bool,
    pub audio_mute_flag: Option<Arc<AtomicBool>>,
    pub mic_enabled_flag: Option<Arc<AtomicBool>>,
    pub mic_wake_fn: Option<Arc<dyn Fn() + Send + Sync>>,
    pub window_focus_flag: Arc<AtomicBool>,
    pub session: Arc<LiveClientSession>,
    pub file_sync_tx: UnboundedSender<FileSyncCommand>,
}

#[cfg(windows)]
struct SendD3d11Device(windows::Win32::Graphics::Direct3D11::ID3D11Device);

// SAFETY: `ID3D11Device` methods are thread-safe and `D3d11VideoRenderer::new` enables
// `ID3D11Multithread::SetMultithreadProtected(TRUE)` before publishing this handle.
#[cfg(windows)]
unsafe impl Send for SendD3d11Device {}

#[cfg(windows)]
#[derive(Default)]
struct D3d11DeviceSlot {
    ready: bool,
    generation: u64,
    device: Option<SendD3d11Device>,
}

type MicControlBinding = (Arc<AtomicBool>, Arc<dyn Fn() + Send + Sync>);

#[cfg_attr(not(windows), allow(dead_code))]
struct SharedWindowState {
    host_platform: PlatformKind,
    hwnd_raw: AtomicIsize,
    close_requested: AtomicBool,
    user_requested_close: AtomicBool,
    reconnect_cancel_requested: AtomicBool,
    reconnect_cancel_notify: Arc<tokio::sync::Notify>,
    reconnecting: Mutex<Option<(u8, u8)>>,
    system_key_grab_enabled: AtomicBool,
    show_stats_hud: AtomicBool,
    relative_mouse_active: AtomicBool,
    active_codec: AtomicU8,
    active_profile: AtomicUsize,
    encode_us: AtomicU32,
    capture_us: AtomicU32,
    decode_us: AtomicU32,
    host_zero_copy: AtomicBool,
    client_zero_copy: AtomicBool,
    dx12_active: AtomicBool,
    fec_active: AtomicBool,
    chroma_444: AtomicBool,
    privacy_mode_active: AtomicBool,
    active_display: AtomicU8,
    display_count: AtomicU8,
    displays: Mutex<Vec<DisplayInfo>>,
    latest_frame: Mutex<Option<DecodedFrame>>,
    latest_title: Mutex<Option<String>>,
    last_video_dims: Mutex<(u32, u32)>,
    last_stats: Mutex<Option<SessionStats>>,
    transfer_status: Mutex<TransferStatusSlot>,
    remote_dir: Mutex<RemoteDirListing>,
    remote_dir_loaded_once: AtomicBool,
    pending_clipboard: Mutex<VecDeque<(PreparedRemoteClipboard, Option<String>)>>,
    clipboard_history: Mutex<ClipboardHistory>,
    clipboard_scroll_offset: AtomicUsize,
    last_async_sent_clip_hash: AtomicU64,
    pending_cursor_shape: Mutex<Option<CursorShapeData>>,
    host_device_telemetry: Mutex<Option<AetherDeviceTelemetry>>,
    laser_pings: Mutex<LaserPingStore>,
    mic_control: Mutex<Option<MicControlBinding>>,
    #[cfg(windows)]
    d3d11_device_slot: Mutex<D3d11DeviceSlot>,
    #[cfg(windows)]
    d3d11_device_cv: Condvar,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn local_client_device_name() -> String {
    let raw = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "Windows PC".to_owned());
    let clean = sanitize_clipboard_source_device(&raw);
    if clean.is_empty() {
        "Windows PC".to_owned()
    } else {
        clean
    }
}

impl SharedWindowState {
    #[cfg_attr(not(windows), allow(dead_code))]
    fn record_clipboard_history(&self, text: &str, from_remote: bool) -> Option<u64> {
        self.record_clipboard_history_with_source(text, from_remote, None)
    }

    fn record_clipboard_history_with_source(
        &self,
        text: &str,
        from_remote: bool,
        source_device: Option<&str>,
    ) -> Option<u64> {
        let mut hist = self.clipboard_history.lock().ok()?;
        let id = hist.push_text_with_source(text, from_remote, now_unix_secs(), source_device);
        if id.is_some() {
            // Keep scroll offset clamped within valid bounds.
            let max_scroll = hist.len().saturating_sub(CLIPBOARD_LIST_VISIBLE_ROWS);
            let cur = self.clipboard_scroll_offset.load(Ordering::Acquire);
            if cur > max_scroll {
                self.clipboard_scroll_offset
                    .store(max_scroll, Ordering::Release);
            }
        }
        id
    }

    /// Attaches a sanitized `source_device` label to an already-recorded **remote** clipboard
    /// history entry with identical text (handles the case where legacy `ClipboardReceived`
    /// arrived milliseconds before `ClipboardV2` without duplicating or flipping local clips).
    fn enrich_remote_clipboard_source(&self, text: &str, source_device: &str) -> bool {
        let clean = sanitize_clipboard_source_device(source_device);
        if clean.is_empty() {
            return false;
        }
        let Ok(mut hist) = self.clipboard_history.lock() else {
            return false;
        };
        let should_enrich = hist
            .entries()
            .iter()
            .find(|e| e.text == text && e.from_remote)
            .is_some_and(|e| e.source_device.as_deref() != Some(clean.as_str()));
        if !should_enrich {
            return false;
        }
        hist.push_text_with_source(text, true, now_unix_secs(), Some(&clean))
            .is_some()
    }

    fn clear_clipboard_history(&self) -> bool {
        self.clipboard_scroll_offset.store(0, Ordering::Release);
        if let Ok(mut hist) = self.clipboard_history.lock() {
            let had = !hist.is_empty();
            hist.clear();
            had
        } else {
            false
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn clipboard_overlay_list(&self) -> OverlayClipboardList {
        let entries: Vec<OverlayClipboardItem> = self
            .clipboard_history
            .lock()
            .map(|hist| {
                hist.entries()
                    .iter()
                    .map(OverlayClipboardItem::from_entry)
                    .collect()
            })
            .unwrap_or_default();
        let max_scroll = entries.len().saturating_sub(CLIPBOARD_LIST_VISIBLE_ROWS);
        let scroll_offset = self
            .clipboard_scroll_offset
            .load(Ordering::Acquire)
            .min(max_scroll);
        OverlayClipboardList {
            entries,
            scroll_offset,
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn is_reconnecting(&self) -> bool {
        self.reconnecting.lock().ok().is_some_and(|g| g.is_some())
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn reconnecting_state(&self) -> Option<(u8, u8)> {
        self.reconnecting.lock().ok().and_then(|g| *g)
    }

    fn mark_user_close_requested(&self) {
        self.user_requested_close.store(true, Ordering::SeqCst);
        self.reconnect_cancel_requested
            .store(true, Ordering::SeqCst);
        self.reconnect_cancel_notify.notify_waiters();
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn request_cancel_reconnect(&self) {
        self.reconnect_cancel_requested
            .store(true, Ordering::SeqCst);
        self.user_requested_close.store(true, Ordering::SeqCst);
        self.reconnect_cancel_notify.notify_waiters();
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn set_toast(&self, message: impl Into<String>) {
        if let Ok(mut slot) = self.transfer_status.lock() {
            if !slot.status.active {
                slot.status.finished = false;
                slot.status.success = false;
                slot.status.error = None;
            }
            slot.status.toast_text = Some(message.into());
            slot.sync_toast_deadline(Instant::now());
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn telemetry_snapshot(&self) -> HudTelemetry {
        let active_profile =
            quality_profile_from_wparam(self.active_profile.load(Ordering::Acquire))
                .unwrap_or(QualityProfile::Auto);
        HudTelemetry {
            encode_us: self.encode_us.load(Ordering::Relaxed),
            decode_us: self.decode_us.load(Ordering::Relaxed),
            zero_copy: self.host_zero_copy.load(Ordering::Relaxed)
                || self.client_zero_copy.load(Ordering::Relaxed),
            dx12_active: self.dx12_active.load(Ordering::Relaxed),
            fec_active: self.fec_active.load(Ordering::Relaxed),
            chroma_444: self.chroma_444.load(Ordering::Relaxed),
            target_120hz: active_profile == QualityProfile::Ultra120,
            relative_mouse: self.relative_mouse_active.load(Ordering::Relaxed),
            show_stats_hud: self.show_stats_hud.load(Ordering::Relaxed),
        }
    }

    #[cfg(windows)]
    fn current_d3d11_generation(&self) -> u64 {
        self.d3d11_device_slot
            .lock()
            .map(|slot| slot.generation)
            .unwrap_or(0)
    }

    #[cfg(windows)]
    fn publish_d3d11_device(
        &self,
        device: Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>,
    ) {
        if let Ok(mut slot) = self.d3d11_device_slot.lock() {
            slot.ready = true;
            slot.generation = slot.generation.wrapping_add(1);
            slot.device = device.map(SendD3d11Device);
            self.d3d11_device_cv.notify_all();
        }
    }

    #[cfg(windows)]
    fn ensure_d3d11_ready_signaled(&self) {
        if let Ok(mut slot) = self.d3d11_device_slot.lock() {
            if !slot.ready {
                slot.ready = true;
                slot.generation = slot.generation.wrapping_add(1);
                slot.device = None;
                self.d3d11_device_cv.notify_all();
            }
        }
    }
}

/// Thread-safe handle allowing decoder and network tasks to push frames, HUD stats, display
/// lists, host telemetry, and shutdown notifications to the native Win32 viewer window.
#[derive(Clone)]
pub struct WindowHandle {
    shared: Arc<SharedWindowState>,
}

impl WindowHandle {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        host_platform: PlatformKind,
        initial_width: u16,
        initial_height: u16,
        initial_codec: CodecId,
        initial_profile: QualityProfile,
        initial_immersive: bool,
        show_stats_hud: bool,
        fec_enabled: bool,
    ) -> Self {
        Self {
            shared: Arc::new(SharedWindowState {
                host_platform,
                hwnd_raw: AtomicIsize::new(0),
                close_requested: AtomicBool::new(false),
                user_requested_close: AtomicBool::new(false),
                reconnect_cancel_requested: AtomicBool::new(false),
                reconnect_cancel_notify: Arc::new(tokio::sync::Notify::new()),
                reconnecting: Mutex::new(None),
                system_key_grab_enabled: AtomicBool::new(initial_immersive),
                show_stats_hud: AtomicBool::new(show_stats_hud),
                relative_mouse_active: AtomicBool::new(false),
                active_codec: AtomicU8::new(initial_codec as u8),
                active_profile: AtomicUsize::new(quality_profile_to_wparam(initial_profile)),
                encode_us: AtomicU32::new(0),
                capture_us: AtomicU32::new(0),
                decode_us: AtomicU32::new(0),
                host_zero_copy: AtomicBool::new(false),
                client_zero_copy: AtomicBool::new(false),
                dx12_active: AtomicBool::new(false),
                fec_active: AtomicBool::new(fec_enabled),
                chroma_444: AtomicBool::new(false),
                privacy_mode_active: AtomicBool::new(false),
                active_display: AtomicU8::new(0),
                display_count: AtomicU8::new(1),
                displays: Mutex::new(Vec::new()),
                latest_frame: Mutex::new(None),
                latest_title: Mutex::new(None),
                last_video_dims: Mutex::new((
                    u32::from(initial_width),
                    u32::from(initial_height),
                )),
                last_stats: Mutex::new(None),
                transfer_status: Mutex::new(TransferStatusSlot::default()),
                remote_dir: Mutex::new(RemoteDirListing::default()),
                remote_dir_loaded_once: AtomicBool::new(false),
                pending_clipboard: Mutex::new(VecDeque::new()),
                clipboard_history: Mutex::new(ClipboardHistory::new()),
                clipboard_scroll_offset: AtomicUsize::new(0),
                last_async_sent_clip_hash: AtomicU64::new(0),
                pending_cursor_shape: Mutex::new(None),
                host_device_telemetry: Mutex::new(None),
                laser_pings: Mutex::new(LaserPingStore::default()),
                mic_control: Mutex::new(None),
                #[cfg(windows)]
                d3d11_device_slot: Mutex::new(D3d11DeviceSlot::default()),
                #[cfg(windows)]
                d3d11_device_cv: Condvar::new(),
            }),
        }
    }

    /// Waits up to `timeout` for the UI thread to publish its shared `ID3D11Device` for zero-copy
    /// Media Foundation hardware decoding, returning `(generation, Option<ID3D11Device>)`.
    #[cfg(windows)]
    pub fn wait_d3d11_device(
        &self,
        timeout: Duration,
    ) -> (u64, Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>) {
        let Ok(mut slot) = self.shared.d3d11_device_slot.lock() else {
            return (0, None);
        };
        if !slot.ready {
            if let Ok((guard, _)) = self
                .shared
                .d3d11_device_cv
                .wait_timeout_while(slot, timeout, |s| !s.ready)
            {
                slot = guard;
            } else {
                return (0, None);
            }
        }
        (slot.generation, slot.device.as_ref().map(|d| d.0.clone()))
    }

    /// Returns the latest `(generation, Option<ID3D11Device>)` without blocking so the decoder
    /// thread can seamlessly re-bind after a D3D11 device TDR recovery or GDI fallback switch.
    #[cfg(windows)]
    pub fn current_d3d11_device(
        &self,
    ) -> (u64, Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>) {
        let Ok(slot) = self.shared.d3d11_device_slot.lock() else {
            return (0, None);
        };
        (slot.generation, slot.device.as_ref().map(|d| d.0.clone()))
    }

    /// Updates the active video codec label shown in the viewer HUD titlebar.
    pub fn set_codec(&self, codec: CodecId) {
        let prev = self.shared.active_codec.swap(codec as u8, Ordering::AcqRel);
        if prev != codec as u8 {
            #[cfg(windows)]
            win_impl::post_to_hwnd(
                self.shared.hwnd_raw.load(Ordering::SeqCst),
                win_impl::WM_APP_UPDATE_TITLE,
            );
        }
    }

    /// Updates the active chroma subsampling HUD indicator (`4:4:4` badge).
    pub fn set_chroma_mode(&self, mode: ChromaMode) {
        let is_444 = mode == ChromaMode::Sharp444;
        let prev = self.shared.chroma_444.swap(is_444, Ordering::AcqRel);
        if prev != is_444 {
            #[cfg(windows)]
            win_impl::post_to_hwnd(
                self.shared.hwnd_raw.load(Ordering::SeqCst),
                win_impl::WM_APP_UPDATE_TITLE,
            );
        }
    }

    /// Publishes the newest decoded video frame (zero-copy D3D11 NV12 or CPU NV12), updates
    /// live decode latency telemetry, and wakes the Win32 UI thread to present immediately.
    pub fn present_frame(&self, frame: DecodedFrame) {
        self.shared
            .decode_us
            .store(frame.decode_us(), Ordering::Relaxed);
        self.shared
            .client_zero_copy
            .store(frame.is_zero_copy(), Ordering::Relaxed);
        if let Ok(mut dims) = self.shared.last_video_dims.lock() {
            *dims = (frame.width(), frame.height());
        }
        if let Ok(mut slot) = self.shared.latest_frame.lock() {
            *slot = Some(frame);
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_NEW_FRAME,
        );
    }

    /// Updates the remote monitor list from `ClientEvent::DisplayListUpdated`.
    pub fn update_displays(&self, displays: Vec<DisplayInfo>, active_index: u8) {
        let count = u8::try_from(displays.len()).unwrap_or(u8::MAX);
        self.shared
            .active_display
            .store(active_index, Ordering::Release);
        self.shared
            .display_count
            .store(count.max(1), Ordering::Release);
        if let Ok(mut slot) = self.shared.displays.lock() {
            *slot = displays;
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Updates host-side capture/encode/ZC/FEC telemetry from `ClientEvent::HostTelemetryUpdated`.
    pub fn update_host_telemetry(
        &self,
        capture_us: u32,
        encode_us: u32,
        active_display: u8,
        display_count: u8,
        zero_copy: bool,
        fec_active: bool,
    ) {
        self.shared.capture_us.store(capture_us, Ordering::Relaxed);
        self.shared.encode_us.store(encode_us, Ordering::Relaxed);
        self.shared
            .active_display
            .store(active_display, Ordering::Relaxed);
        if display_count > 0 {
            self.shared
                .display_count
                .store(display_count, Ordering::Relaxed);
        }
        self.shared
            .host_zero_copy
            .store(zero_copy, Ordering::Relaxed);
        self.shared.fec_active.store(fec_active, Ordering::Relaxed);
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_UPDATE_TITLE,
        );
    }

    /// Stores the latest host-side Aether v2 device telemetry (`ClientEvent::TelemetryV2`)
    /// without panicking or waking unnecessary repaints.
    pub fn update_host_device_telemetry(&self, telemetry: AetherDeviceTelemetry) {
        if let Ok(mut slot) = self.shared.host_device_telemetry.lock() {
            *slot = Some(telemetry);
        }
    }

    /// Updates the live HUD window title and Overlay telemetry from `ClientEvent::Stats`.
    pub fn update_stats(&self, stats: SessionStats) {
        if let Ok(mut slot) = self.shared.last_stats.lock() {
            *slot = Some(stats);
        }
        let (w, h) = self
            .shared
            .last_video_dims
            .lock()
            .map(|g| *g)
            .unwrap_or((0, 0));
        let grab_enabled = self.shared.system_key_grab_enabled.load(Ordering::Acquire);
        let codec = CodecId::try_from(self.shared.active_codec.load(Ordering::Acquire))
            .unwrap_or(CodecId::H264);
        let profile =
            quality_profile_from_wparam(self.shared.active_profile.load(Ordering::Acquire))
                .unwrap_or(QualityProfile::Auto);
        let title = format_hud_title_with_grab(
            self.shared.host_platform,
            (w, h),
            codec_hud_label(codec),
            profile,
            Some(stats),
            grab_enabled,
            self.shared.telemetry_snapshot(),
        );
        if let Ok(mut slot) = self.shared.latest_title.lock() {
            *slot = Some(title);
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_UPDATE_TITLE,
        );
    }

    /// Signals the viewer window to close cleanly (e.g. on remote disconnect or Ctrl+C).
    pub fn request_close(&self) {
        self.shared.close_requested.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SHUTDOWN,
        );
    }

    /// Marks that the user explicitly requested closing the viewer (disables auto-reconnect).
    pub fn mark_user_close_requested(&self) {
        self.shared.mark_user_close_requested();
    }

    /// Returns `true` when the user closed the viewer window or pressed `Ctrl+C`/`Esc` to abort.
    pub fn is_user_close_requested(&self) -> bool {
        self.shared.user_requested_close.load(Ordering::SeqCst)
    }

    /// Returns `true` when the user cancelled an active reconnection attempt (`Esc` or `×`).
    pub fn is_reconnect_cancelled(&self) -> bool {
        self.shared
            .reconnect_cancel_requested
            .load(Ordering::SeqCst)
    }

    /// Returns the async notifier woken immediately when the user cancels reconnection or closes.
    pub fn reconnect_cancel_notify(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.shared.reconnect_cancel_notify)
    }

    /// Updates the floating Obsidian Glass reconnecting banner (`Some((attempt, max))` or `None`).
    pub fn set_reconnecting(&self, state: Option<(u8, u8)>) {
        if let Ok(mut slot) = self.shared.reconnecting.lock() {
            *slot = state;
        }
        if state.is_some() {
            if let Ok(mut pings) = self.shared.laser_pings.lock() {
                pings.clear();
            }
            self.clear_remote_cursor();
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Hot-swaps the microphone control binding after an automatic Wi-Fi <-> 5G reconnection.
    pub fn swap_mic_binding(
        &self,
        enabled_flag: Arc<AtomicBool>,
        wake_fn: Arc<dyn Fn() + Send + Sync>,
    ) {
        if let Ok(mut slot) = self.shared.mic_control.lock() {
            *slot = Some((enabled_flag, wake_fn));
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Records the live host privacy mode state so auto-reconnect can re-apply it seamlessly.
    pub fn set_privacy_mode_active(&self, enabled: bool) {
        self.shared
            .privacy_mode_active
            .store(enabled, Ordering::Release);
    }

    /// Snapshots active user session preferences `(profile, chroma_mode, privacy_mode, display)`
    /// for seamless restoration after an automatic reconnection.
    pub fn live_session_prefs(&self) -> (QualityProfile, ChromaMode, bool, u8) {
        let profile =
            quality_profile_from_wparam(self.shared.active_profile.load(Ordering::Acquire))
                .unwrap_or(QualityProfile::Auto);
        let chroma = if self.shared.chroma_444.load(Ordering::Acquire) {
            ChromaMode::Sharp444
        } else {
            ChromaMode::Standard420
        };
        let privacy = self.shared.privacy_mode_active.load(Ordering::Acquire);
        let display = self.shared.active_display.load(Ordering::Acquire);
        (profile, chroma, privacy, display)
    }

    /// Enqueues a remote 0ms hardware cursor bitmap update (`ClientEvent::CursorShape`) for the
    /// Win32 UI thread to materialize into a native `HCURSOR`.
    pub fn update_cursor_shape(&self, shape: CursorShapeData) {
        if let Ok(mut slot) = self.shared.pending_cursor_shape.lock() {
            *slot = Some(shape);
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_CURSOR_SHAPE,
        );
    }

    /// Clears the active remote hardware cursor and restores the standard local Win32 cursor.
    pub fn clear_remote_cursor(&self) {
        if let Ok(mut slot) = self.shared.pending_cursor_shape.lock() {
            *slot = None;
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_CLEAR_CURSOR,
        );
    }

    /// Pushes a remote or local co-op laser pointer ping into the Direct2D animation layer.
    pub fn push_laser_ping(&self, x_norm: u16, y_norm: u16, color_idx: u8) {
        if let Ok(mut store) = self.shared.laser_pings.lock() {
            store.push(x_norm, y_norm, color_idx, Instant::now());
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_LASER_PING,
        );
    }

    /// Publishes live Ag-Sync upload/download progress to the Direct2D Overlay.
    pub fn update_file_transfer_progress(&self, progress: FileTransferProgress) {
        if let Ok(mut slot) = self.shared.transfer_status.lock() {
            slot.status = OverlayTransferStatus::from_progress(progress);
            slot.toast_expires_at = None;
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Displays a lightweight informational toast inside the Ag-Sync Overlay status box and
    /// collapsed toast pill (auto-dismissed cleanly after 6 seconds).
    pub fn set_file_transfer_toast(&self, message: impl Into<String>) {
        self.shared.set_toast(message);
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Records a non-sensitive synced clipboard text entry into the 20-item secure ring buffer.
    #[cfg(test)]
    pub(crate) fn record_clipboard_history(&self, text: &str, from_remote: bool) -> Option<u64> {
        self.shared.record_clipboard_history(text, from_remote)
    }

    /// Clears all stored clipboard history entries and resets scroll offset.
    #[cfg(test)]
    pub(crate) fn clear_clipboard_history(&self) -> bool {
        self.shared.clear_clipboard_history()
    }

    /// Marks the latest Ag-Sync transfer as completed successfully with verified SHA-256.
    pub fn set_file_transfer_success(
        &self,
        root_name: impl Into<String>,
        saved_path: Option<String>,
        files_done: u32,
        total_bytes: u64,
        excluded_dirs: u32,
        toast: Option<String>,
    ) {
        if let Ok(mut slot) = self.shared.transfer_status.lock() {
            slot.status.active = false;
            slot.status.finished = true;
            slot.status.success = true;
            let root = root_name.into();
            if !root.is_empty() {
                slot.status.root_name = root;
            }
            slot.status.files_done = files_done;
            slot.status.total_files = slot.status.total_files.max(files_done);
            slot.status.bytes_done = total_bytes;
            slot.status.total_bytes = total_bytes;
            slot.status.excluded_dirs = excluded_dirs;
            slot.status.saved_path = saved_path;
            slot.status.error = None;
            slot.status.toast_text = toast;
            slot.sync_toast_deadline(Instant::now());
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Marks the latest Ag-Sync transfer as failed or cancelled with a human-readable reason.
    pub fn set_file_transfer_error(&self, message: impl Into<String>) {
        if let Ok(mut slot) = self.shared.transfer_status.lock() {
            slot.status.active = false;
            slot.status.finished = true;
            slot.status.success = false;
            slot.status.error = Some(message.into());
            slot.status.toast_text = None;
            slot.toast_expires_at = None;
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Marks the remote host directory browser as loading.
    pub fn set_remote_dir_loading(&self, loading: bool) {
        if let Ok(mut slot) = self.shared.remote_dir.lock() {
            slot.loading = loading;
            if loading {
                slot.error = None;
            }
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Updates the remote host directory listing received from `request_list_dir`.
    pub fn update_remote_dir(&self, resp: ListDirResp) {
        let loaded = resp.error.is_none()
            && (!resp.current_path.is_empty() || !resp.entries.is_empty());
        self.shared
            .remote_dir_loaded_once
            .store(loaded, Ordering::Release);
        if let Ok(mut slot) = self.shared.remote_dir.lock() {
            slot.current_path = resp.current_path;
            slot.parent_path = resp.parent_path;
            slot.entries = resp.entries;
            slot.loading = false;
            slot.error = resp.error;
            slot.scroll_offset = 0;
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Displays an error state in the remote host directory browser and clears `loaded_once` so
    /// reopening `File & Progetti` retries automatically.
    pub fn set_remote_dir_error(&self, message: impl Into<String>) {
        self.shared
            .remote_dir_loaded_once
            .store(false, Ordering::Release);
        if let Ok(mut slot) = self.shared.remote_dir.lock() {
            slot.loading = false;
            slot.error = Some(message.into());
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_SYNC_OVERLAY,
        );
    }

    /// Records the PNG content hash of an asynchronously encoded `RawDib -> ImagePng` upload so
    /// an echoed remote payload can never bounce back onto the local clipboard.
    pub fn record_sent_clipboard_hash(&self, hash: u64) {
        if hash != 0 {
            self.shared
                .last_async_sent_clip_hash
                .store(hash, Ordering::Release);
        }
    }

    /// Enqueues a pre-decoded remote clipboard update to be applied on the UI thread with the
    /// viewer's real owner `HWND`.
    pub fn enqueue_remote_clipboard(&self, item: PreparedRemoteClipboard) {
        self.enqueue_remote_clipboard_inner(item, None);
    }

    /// Enqueues an Aether v2 remote clipboard text update (`ClipboardV2`) with optional
    /// originating device name; hash-deduplicated against legacy `ClipboardReceived`.
    pub fn enqueue_remote_clipboard_text_v2(
        &self,
        text: String,
        source_device: Option<String>,
    ) {
        if text.is_empty() {
            return;
        }
        let hash = velox_core::audio::clipboard_hash(&text);
        self.enqueue_remote_clipboard_inner(
            PreparedRemoteClipboard::Text {
                hash,
                content: text,
            },
            source_device,
        );
    }

    fn enqueue_remote_clipboard_inner(
        &self,
        item: PreparedRemoteClipboard,
        source_device: Option<String>,
    ) {
        if let Ok(mut q) = self.shared.pending_clipboard.lock() {
            while q.len() >= MAX_PENDING_REMOTE_CLIPBOARD {
                let _ = q.pop_front();
            }
            q.push_back((item, source_device));
        }
        #[cfg(windows)]
        win_impl::post_to_hwnd(
            self.shared.hwnd_raw.load(Ordering::SeqCst),
            win_impl::WM_APP_APPLY_CLIPBOARD,
        );
    }

    /// Enqueues received local file paths to be written as `CF_HDROP` on the UI thread with the
    /// viewer's real owner `HWND` (with anti-loop hash tracking).
    pub fn apply_remote_clipboard_files(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let hash = compute_files_clipboard_hash(&paths);
        self.enqueue_remote_clipboard(PreparedRemoteClipboard::Files { hash, paths });
    }
}

#[cfg(windows)]
pub fn run_viewer_window(
    config: ViewerWindowConfig,
    handle: WindowHandle,
) -> Result<(), WindowError> {
    win_impl::run_viewer_window_impl(config, handle)
}

#[cfg(not(windows))]
pub fn run_viewer_window(
    _config: ViewerWindowConfig,
    _handle: WindowHandle,
) -> Result<(), WindowError> {
    Err(WindowError::UnsupportedPlatform)
}

#[cfg(windows)]
mod win_impl {
    use std::cell::RefCell;
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU16, AtomicU32, Ordering};
    use std::sync::Arc;

    use tokio::sync::mpsc::UnboundedSender;
    use velox_core::abr::QualityProfile;
    use velox_core::protocol::{
        ChromaMode, CodecId, DeviceCapabilities, InputEvent, MouseButton, PlatformKind,
        ResolutionRequestMode, SystemCommand, TouchPhase,
    };
    use velox_core::transport::QuicClientSession;
    use velox_core::CursorShapeData;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, ClientToScreen, CreateBitmap, CreateCompatibleBitmap,
        CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteObject, EndPaint,
        FillRect, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ScreenToClient, SelectObject,
        SetStretchBltMode, StretchDIBits, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        COLORONCOLOR, DIB_RGB_COLORS, HBITMAP, HBRUSH, HDC, HGDIOBJ, MONITORINFO,
        MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT, SRCCOPY,
    };
    use windows::Win32::System::DataExchange::{
        AddClipboardFormatListener, RemoveClipboardFormatListener,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_END, VK_ESCAPE,
        VK_F11, VK_F4, VK_G, VK_K, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_Q, VK_RCONTROL,
        VK_RMENU, VK_RSHIFT, VK_SHIFT,
    };
    use windows::Win32::UI::Input::{
        GetRawInputData, RegisterRawInputDevices, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT,
        RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RIDEV_REMOVE, RID_INPUT,
        RIM_TYPEMOUSE,
    };
    use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::{
        AdjustWindowRectEx, CallNextHookEx, ChangeWindowMessageFilterEx, ClipCursor,
        CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow,
        DispatchMessageW, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW,
        GetWindowLongPtrW, GetWindowPlacement, KillTimer, LoadCursorW, LoadIconW, PostMessageW,
        PostQuitMessage, RegisterClassExW, SetCursor, SetTimer, SetWindowLongPtrW,
        SetWindowPlacement, SetWindowPos, SetWindowTextW, SetWindowsHookExW, ShowCursor,
        ShowWindow, TranslateMessage, UnhookWindowsHookEx, UnregisterClassW, CS_HREDRAW,
        CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA, GWL_STYLE, HCURSOR, HC_ACTION, HHOOK, HMENU,
        HTCLIENT, HWND_TOP, ICONINFO, IDC_ARROW, IDC_CROSS, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN,
        LLKHF_EXTENDED, LLKHF_INJECTED, MSG, MSGFLT_ALLOW, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, WA_INACTIVE,
        WH_KEYBOARD_LL, WINDOWPLACEMENT, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CHAR,
        WM_CLIPBOARDUPDATE, WM_CLOSE, WM_COPYDATA, WM_DESTROY, WM_DPICHANGED, WM_DROPFILES,
        WM_ERASEBKGND, WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE,
        WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SIZE, WM_SYSKEYDOWN,
        WM_SYSKEYUP, WM_TIMER, WM_USER, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW,
        WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE, XBUTTON1, XBUTTON2,
    };

    use super::{
        build_aether_clipboard_payload, build_cursor_and_mask_1bpp, convert_rgba_to_bgra,
        default_client_receive_dir, local_client_device_name, now_unix_ms, open_folder_in_explorer,
        validate_cursor_shape_rgba, FileSyncCommand, LiveClientSession, LocalClipboardChange,
        OverlayView, PreparedRemoteClipboard, SharedWindowState, ViewerWindowConfig, WindowError,
        WindowHandle, CLIPBOARD_LIST_VISIBLE_ROWS, REMOTE_LIST_VISIBLE_ROWS,
    };
    use crate::clipboard::ClipboardSync;
    use crate::decode::mf_hw::DecodedFrame;
    use crate::file_dialog::{pick_files_to_send, pick_folder_to_send};
    use crate::input_map::{
        codec_hud_label, compute_initial_window_size, compute_letterbox_rect,
        format_hud_title_with_grab, map_client_point_to_norm, modifier_bit_for_vk,
        pack_hook_key_wparam, quality_profile_from_wparam, quality_profile_to_wparam,
        resolve_hook_scancode, should_intercept_system_key, translate_android_shortcut,
        translate_win32_pointer_for_platform, unpack_hook_key_wparam, PointerEventKind,
        RemoteModifierTracker, SystemKeyDecision, VideoRect, MOD_ALT_MASK, MOD_CTRL_MASK,
        MOD_LALT, MOD_LCTRL, MOD_LSHIFT, MOD_RALT, MOD_RCTRL, MOD_RSHIFT, MOD_SHIFT_MASK,
        VK_1_CODE, VK_2_CODE, VK_3_CODE, VK_4_CODE, VK_D_CODE, VK_END_CODE, VK_F_CODE, VK_G_CODE,
        VK_I_CODE, VK_L_CODE, VK_M_CODE, VK_Q_CODE, VK_R_CODE, VK_V_CODE,
    };
    use crate::overlay_d2d::{
        decode_overlay_action, is_in_toolbar_reveal_hotzone, LaserOverlayLayer, NativeOverlay,
        OverlayAction, OverlayRenderVm, OverlayResolutionChoice, TOOLBAR_COMPACT_BREAKPOINT_DIP,
    };
    use crate::render_d3d12::VideoRenderer;

    pub const WM_APP_NEW_FRAME: u32 = WM_USER + 1;
    pub const WM_APP_UPDATE_TITLE: u32 = WM_USER + 2;
    pub const WM_APP_SHUTDOWN: u32 = WM_USER + 3;
    const WM_APP_HOOK_KEY: u32 = WM_USER + 4;
    const WM_APP_SEND_CTRL_ALT_DEL: u32 = WM_USER + 5;
    const WM_APP_TOGGLE_GRAB: u32 = WM_USER + 6;
    const WM_APP_SET_PROFILE: u32 = WM_USER + 7;
    const WM_APP_TOGGLE_OVERLAY: u32 = WM_USER + 8;
    const WM_APP_CYCLE_DISPLAY: u32 = WM_USER + 9;
    const WM_APP_TOGGLE_RELATIVE_MOUSE: u32 = WM_USER + 10;
    const WM_APP_OVERLAY_ACTION: u32 = WM_USER + 11;
    pub const WM_APP_SYNC_OVERLAY: u32 = WM_USER + 12;
    const WM_APP_TOGGLE_FILES_OVERLAY: u32 = WM_USER + 13;
    pub const WM_APP_APPLY_CLIPBOARD: u32 = WM_USER + 14;
    pub const WM_APP_CURSOR_SHAPE: u32 = WM_USER + 15;
    pub const WM_APP_CLEAR_CURSOR: u32 = WM_USER + 16;
    pub const WM_APP_LASER_PING: u32 = WM_USER + 17;
    const WM_APP_TOGGLE_LASER: u32 = WM_USER + 18;
    const WM_APP_OVERLAY_ANIM_WAKE: u32 = WM_USER + 19;
    const WM_APP_OVERLAY_HOVER: u32 = WM_USER + 20;

    const SHORTCUT_BIT_CAD: u16 = 1 << 0;
    const SHORTCUT_BIT_CLOSE: u16 = 1 << 1;
    const SHORTCUT_BIT_GRAB: u16 = 1 << 2;
    const SHORTCUT_BIT_PROFILE_1: u16 = 1 << 3;
    const SHORTCUT_BIT_PROFILE_2: u16 = 1 << 4;
    const SHORTCUT_BIT_PROFILE_3: u16 = 1 << 5;
    const SHORTCUT_BIT_OVERLAY: u16 = 1 << 6;
    const SHORTCUT_BIT_CYCLE_DISPLAY: u16 = 1 << 7;
    const SHORTCUT_BIT_REL_MOUSE: u16 = 1 << 8;
    const SHORTCUT_BIT_IMMERSIVE_I: u16 = 1 << 9;
    const SHORTCUT_BIT_FILES_OVERLAY: u16 = 1 << 10;
    const SHORTCUT_BIT_PROFILE_4: u16 = 1 << 11;
    const SHORTCUT_BIT_LASER: u16 = 1 << 12;

    const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
    const HID_USAGE_GENERIC_MOUSE: u16 = 0x02;

    const TIMER_CLIPBOARD_ID: usize = 1;
    /// Safety-net polling fallback (primary sync is kernel-instant via `WM_CLIPBOARDUPDATE`,
    /// focus-gain, connect, and pre-paste `Ctrl+V` flush).
    const TIMER_CLIPBOARD_MS: u32 = 1_000;
    const TIMER_LASER_ANIM_ID: usize = 2;
    /// ~30 fps pulse animation tick enabled ONLY while >= 1 co-op laser ping is active.
    const TIMER_LASER_ANIM_MS: u32 = 33;
    const TIMER_OVERLAY_ANIM_ID: usize = 3;
    /// ~60 fps Fluent Glass micro-animation tick enabled ONLY while `overlay.is_animating()` is
    /// true, and killed immediately on settle/minimize/destroy (0.0% CPU when idle).
    const TIMER_OVERLAY_ANIM_MS: u32 = 16;
    const TIMER_TOOLBAR_AUTOHIDE_ID: usize = 4;
    /// One-shot 3.0s auto-hide timer for the top-center Floating Toolbar (killed immediately on
    /// trigger, hover, menu open, minimize, or destroy -> 0% CPU when idle).
    const TOOLBAR_AUTOHIDE_MS: u32 = 3_000;

    /// RAII wrapper for a Win32 `HCURSOR` built via `CreateIconIndirect` (ZERO GDI handle leaks).
    struct OwnedHcursor(HCURSOR);

    impl OwnedHcursor {
        #[inline]
        fn raw(&self) -> HCURSOR {
            self.0
        }
    }

    impl Drop for OwnedHcursor {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` was created by `CreateIconIndirect` and is uniquely owned here.
                // Win32 mandates destroying cursors returned by `CreateIconIndirect` via `DestroyIcon`.
                let _ = unsafe { DestroyIcon(self.0) };
                self.0 = HCURSOR::default();
            }
        }
    }

    /// RAII guard for temporary GDI `HBITMAP` handles (`hbmColor` / `hbmMask`) guaranteeing
    /// immediate `DeleteObject` cleanup on both success and error paths.
    struct OwnedHbitmap(HBITMAP);

    impl Drop for OwnedHbitmap {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an owned GDI bitmap not selected into any DC.
                let _ = unsafe { DeleteObject(HGDIOBJ::from(self.0)) };
                self.0 = HBITMAP::default();
            }
        }
    }

    /// Builds a native Win32 32bpp RGBA->BGRA `HCURSOR` from a validated `CursorShapeData`.
    /// Always frees temporary `hbmColor` and `hbmMask` via RAII before returning.
    fn create_hcursor_from_shape(shape: &CursorShapeData) -> Option<OwnedHcursor> {
        if !validate_cursor_shape_rgba(shape) {
            return None;
        }
        let w = i32::from(shape.width);
        let h = i32::from(shape.height);
        let byte_len = shape.rgba.len();

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let hbm_color = unsafe {
            CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        }
        .ok()?;
        let color_guard = OwnedHbitmap(hbm_color);
        if color_guard.0.is_invalid() || bits_ptr.is_null() {
            return None;
        }

        // SAFETY: `CreateDIBSection` allocated `w * h * 4 == byte_len` contiguous writable bytes.
        let dst = unsafe { std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), byte_len) };
        convert_rgba_to_bgra(&shape.rgba, dst);

        let mask_bits =
            build_cursor_and_mask_1bpp(&shape.rgba, usize::from(shape.width), usize::from(shape.height));
        let hbm_mask =
            unsafe { CreateBitmap(w, h, 1, 1, Some(mask_bits.as_ptr().cast::<c_void>())) };
        let mask_guard = OwnedHbitmap(hbm_mask);
        if mask_guard.0.is_invalid() {
            return None;
        }

        let hx = u32::from(shape.hotspot_x.min(shape.width.saturating_sub(1)));
        let hy = u32::from(shape.hotspot_y.min(shape.height.saturating_sub(1)));
        let icon_info = ICONINFO {
            fIcon: BOOL(0),
            xHotspot: hx,
            yHotspot: hy,
            hbmMask: mask_guard.0,
            hbmColor: color_guard.0,
        };
        let hicon = unsafe { CreateIconIndirect(&icon_info) }.ok()?;
        // Immediately destroy temporary GDI bitmaps (`DeleteObject`) before returning.
        drop(mask_guard);
        drop(color_guard);
        if hicon.is_invalid() {
            return None;
        }
        Some(OwnedHcursor(HCURSOR(hicon.0)))
    }

    #[inline]
    fn point_in_video_rect(pt: POINT, rect: VideoRect) -> bool {
        rect.width > 0
            && rect.height > 0
            && pt.x >= rect.x
            && pt.x < rect.x + rect.width
            && pt.y >= rect.y
            && pt.y < rect.y + rect.height
    }
    /// Short deterministic pacing barrier applied ONLY when a brand-new local clipboard text/image
    /// was just queued during `Ctrl+V` pre-paste flush so QUIC stream `0x03` + Host
    /// `apply_remote_sync` complete before `0x02` `SendInput(Ctrl+V)` runs. When clipboard was
    /// already synced on `WM_CLIPBOARDUPDATE`/`WM_SETFOCUS`, returns `NoChange` with 0 ms delay.
    const PRE_PASTE_BARRIER_MS: u64 = 40;
    const MAX_DROP_ITEMS: usize = 4_096;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ClipboardFlushOutcome {
        NoChange,
        SentTextOrImage,
        QueuedFilePush,
    }

    /// Dark Velox slate background `#0B111E` encoded as Win32 `COLORREF` (`0x00BBGGRR`).
    const BG_COLORREF: COLORREF = COLORREF(0x001E_110B);

    /// Lock-free state accessed by `low_level_keyboard_proc` (zero mutexes inside hook callback).
    static ACTIVE_GRAB_HWND: AtomicIsize = AtomicIsize::new(0);
    static ACTIVE_GRAB_ENABLED: AtomicBool = AtomicBool::new(false);
    static GRAB_MODIFIERS: AtomicU32 = AtomicU32::new(0);
    static HOOK_SHORTCUT_HELD: AtomicU16 = AtomicU16::new(0);

    pub fn post_to_hwnd(raw: isize, msg: u32) {
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut c_void);
        // SAFETY: `PostMessageW` is thread-safe for posting custom notifications to the UI HWND.
        let _ = unsafe { PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0)) };
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn extract_lparam_point(lparam: LPARAM) -> (i32, i32) {
        let x = i32::from((lparam.0 & 0xFFFF) as u16 as i16);
        let y = i32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16);
        (x, y)
    }

    fn key_down(vk: u16) -> bool {
        // SAFETY: `GetKeyState` queries the synchronous key state on the message thread.
        unsafe { GetKeyState(i32::from(vk)) < 0 }
    }

    fn async_key_down(vk: u16) -> bool {
        // SAFETY: `GetAsyncKeyState` is a side-effect-free query of current physical key state.
        unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
    }

    fn sample_async_modifiers() -> u32 {
        let mut mask = 0u32;
        if async_key_down(VK_LCONTROL.0) {
            mask |= MOD_LCTRL;
        }
        if async_key_down(VK_RCONTROL.0) {
            mask |= MOD_RCTRL;
        }
        if async_key_down(VK_LMENU.0) {
            mask |= MOD_LALT;
        }
        if async_key_down(VK_RMENU.0) {
            mask |= MOD_RALT;
        }
        if async_key_down(VK_LSHIFT.0) {
            mask |= MOD_LSHIFT;
        }
        if async_key_down(VK_RSHIFT.0) {
            mask |= MOD_RSHIFT;
        }
        mask
    }

    fn clear_grab_globals_if_owner(hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        if ACTIVE_GRAB_HWND
            .compare_exchange(hwnd_raw, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            ACTIVE_GRAB_ENABLED.store(false, Ordering::Release);
            GRAB_MODIFIERS.store(0, Ordering::Release);
            HOOK_SHORTCUT_HELD.store(0, Ordering::Release);
        }
    }

    /// RAII guard for a thread-scoped `WH_KEYBOARD_LL` hook ensuring zero leaked hooks even on
    /// focus loss, early exit, or in-process viewer teardown.
    struct KeyboardHookGuard {
        hhook: HHOOK,
        hwnd_raw: isize,
    }

    impl KeyboardHookGuard {
        fn install(hwnd: HWND, hinstance: HINSTANCE) -> Option<Self> {
            let raw = hwnd.0 as isize;
            if raw == 0 {
                return None;
            }
            let init_mods = sample_async_modifiers();
            let mut init_held = 0u16;
            if (init_mods & MOD_CTRL_MASK) != 0
                && (init_mods & MOD_ALT_MASK) != 0
                && (init_mods & MOD_SHIFT_MASK) != 0
                && async_key_down(VK_G.0)
            {
                init_held |= SHORTCUT_BIT_GRAB;
            }
            if (init_mods & MOD_CTRL_MASK) != 0
                && (init_mods & MOD_ALT_MASK) == 0
                && (init_mods & MOD_SHIFT_MASK) != 0
                && async_key_down(VK_I_CODE)
            {
                init_held |= SHORTCUT_BIT_IMMERSIVE_I;
            }
            GRAB_MODIFIERS.store(init_mods, Ordering::Release);
            HOOK_SHORTCUT_HELD.store(init_held, Ordering::Release);
            ACTIVE_GRAB_HWND.store(raw, Ordering::Release);
            ACTIVE_GRAB_ENABLED.store(true, Ordering::Release);

            // SAFETY: Installed on the UI thread that actively pumps `GetMessageW`; always
            // removed by `UnhookWindowsHookEx` in `Drop`.
            match unsafe {
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hinstance, 0)
            } {
                Ok(hhook) if !hhook.is_invalid() => Some(Self {
                    hhook,
                    hwnd_raw: raw,
                }),
                Ok(_) => {
                    clear_grab_globals_if_owner(raw);
                    tracing::warn!("SetWindowsHookExW(WH_KEYBOARD_LL) returned invalid handle");
                    None
                }
                Err(err) => {
                    clear_grab_globals_if_owner(raw);
                    tracing::warn!(
                        error = %err,
                        "failed to install WH_KEYBOARD_LL system-key hook"
                    );
                    None
                }
            }
        }
    }

    impl Drop for KeyboardHookGuard {
        fn drop(&mut self) {
            clear_grab_globals_if_owner(self.hwnd_raw);
            if !self.hhook.is_invalid() {
                // SAFETY: `self.hhook` was returned by `SetWindowsHookExW` on this thread.
                let _ = unsafe { UnhookWindowsHookEx(self.hhook) };
                self.hhook = HHOOK::default();
            }
        }
    }

    /// Stack RAII guard guaranteeing `ACTIVE_GRAB_*` globals, `ClipCursor`, focus flag, and D3D11
    /// readiness are ALWAYS released cleanly even on early return or panic.
    struct ViewerSessionCleanupGuard {
        hwnd_raw: isize,
        shared: Arc<SharedWindowState>,
        window_focus_flag: Arc<AtomicBool>,
    }

    impl Drop for ViewerSessionCleanupGuard {
        fn drop(&mut self) {
            clear_grab_globals_if_owner(self.hwnd_raw);
            self.window_focus_flag.store(false, Ordering::Release);
            self.shared.ensure_d3d11_ready_signaled();
            // SAFETY: `ClipCursor(None)` is idempotent and guarantees the user can never be trapped.
            let _ = unsafe { ClipCursor(None) };
        }
    }

    unsafe extern "system" fn low_level_keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code != HC_ACTION as i32 || lparam.0 == 0 {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }

        // SAFETY: For `HC_ACTION`, Windows guarantees `lparam` points to a valid `KBDLLHOOKSTRUCT`.
        let kbd = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };

        // Never intercept synthetic/injected events (avoids feedback loops on localhost sessions).
        if (kbd.flags.0 & LLKHF_INJECTED.0) != 0 {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }

        let msg = wparam.0 as u32;
        let pressed = match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => true,
            WM_KEYUP | WM_SYSKEYUP => false,
            _ => return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) },
        };

        let vk = (kbd.vkCode & 0xFFFF) as u16;
        let mod_bit = modifier_bit_for_vk(vk);
        if mod_bit != 0 {
            if pressed {
                GRAB_MODIFIERS.fetch_or(mod_bit, Ordering::AcqRel);
            } else {
                GRAB_MODIFIERS.fetch_and(!mod_bit, Ordering::AcqRel);
            }
        }

        if !ACTIVE_GRAB_ENABLED.load(Ordering::Acquire) {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }
        let target_raw = ACTIVE_GRAB_HWND.load(Ordering::Acquire);
        if target_raw == 0 {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }

        // SAFETY: `GetForegroundWindow` is a fast lock-free user32 query verifying foreground focus.
        if unsafe { GetForegroundWindow() }.0 as isize != target_raw {
            return unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) };
        }

        // Swallow key-up of a previously triggered local viewer hotkey even if modifiers were released first.
        if !pressed {
            let shortcut_bit = match vk {
                VK_END_CODE => SHORTCUT_BIT_CAD,
                VK_Q_CODE => SHORTCUT_BIT_CLOSE,
                VK_G_CODE => SHORTCUT_BIT_GRAB,
                VK_I_CODE => SHORTCUT_BIT_IMMERSIVE_I,
                VK_1_CODE => SHORTCUT_BIT_PROFILE_1,
                VK_2_CODE => SHORTCUT_BIT_PROFILE_2,
                VK_3_CODE => SHORTCUT_BIT_PROFILE_3,
                VK_4_CODE => SHORTCUT_BIT_PROFILE_4,
                VK_M_CODE => SHORTCUT_BIT_OVERLAY,
                VK_F_CODE => SHORTCUT_BIT_FILES_OVERLAY,
                VK_D_CODE => SHORTCUT_BIT_CYCLE_DISPLAY,
                VK_R_CODE => SHORTCUT_BIT_REL_MOUSE,
                VK_L_CODE => SHORTCUT_BIT_LASER,
                _ => 0,
            };
            if shortcut_bit != 0
                && (HOOK_SHORTCUT_HELD.fetch_and(!shortcut_bit, Ordering::AcqRel) & shortcut_bit)
                    != 0
            {
                return LRESULT(1);
            }
        }

        let mods = GRAB_MODIFIERS.load(Ordering::Acquire);
        let ctrl_down = (mods & MOD_CTRL_MASK) != 0;
        let alt_down = (mods & MOD_ALT_MASK) != 0 || (kbd.flags.0 & LLKHF_ALTDOWN.0) != 0;
        let right_alt_down = (mods & MOD_RALT) != 0;
        let shift_down = (mods & MOD_SHIFT_MASK) != 0;
        let target_hwnd = HWND(target_raw as *mut c_void);

        // Local viewer hotkey (`Ctrl+Shift+L`): toggle Co-op Laser Pointer mode.
        if ctrl_down && shift_down && !alt_down && vk == VK_L_CODE {
            if pressed
                && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_LASER, Ordering::AcqRel)
                    & SHORTCUT_BIT_LASER)
                    == 0
            {
                let _ =
                    unsafe { PostMessageW(target_hwnd, WM_APP_TOGGLE_LASER, WPARAM(0), LPARAM(0)) };
            }
            return LRESULT(1);
        }

        match should_intercept_system_key(vk, ctrl_down, alt_down, right_alt_down, shift_down) {
            SystemKeyDecision::PassThrough => unsafe {
                CallNextHookEx(HHOOK::default(), code, wparam, lparam)
            },
            SystemKeyDecision::ForwardToRemote => {
                let raw_scan = (kbd.scanCode & 0xFFFF) as u16;
                let raw_ext = (kbd.flags.0 & LLKHF_EXTENDED.0) != 0;
                let (scan_code, extended) = resolve_hook_scancode(vk, raw_scan, raw_ext);
                let packed = pack_hook_key_wparam(scan_code, extended, pressed);
                // SAFETY: `PostMessageW` is non-blocking and safe from `WH_KEYBOARD_LL`.
                let _ = unsafe {
                    PostMessageW(
                        target_hwnd,
                        WM_APP_HOOK_KEY,
                        WPARAM(packed),
                        LPARAM(vk as isize),
                    )
                };
                LRESULT(1)
            }
            SystemKeyDecision::LocalSendCtrlAltDel => {
                if pressed
                    && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_CAD, Ordering::AcqRel)
                        & SHORTCUT_BIT_CAD)
                        == 0
                {
                    let _ = unsafe {
                        PostMessageW(target_hwnd, WM_APP_SEND_CTRL_ALT_DEL, WPARAM(0), LPARAM(0))
                    };
                }
                LRESULT(1)
            }
            SystemKeyDecision::LocalCloseViewer => {
                if pressed
                    && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_CLOSE, Ordering::AcqRel)
                        & SHORTCUT_BIT_CLOSE)
                        == 0
                {
                    let _ =
                        unsafe { PostMessageW(target_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
                LRESULT(1)
            }
            SystemKeyDecision::LocalToggleSystemKeyGrab => {
                let bit = if vk == VK_I_CODE {
                    SHORTCUT_BIT_IMMERSIVE_I
                } else {
                    SHORTCUT_BIT_GRAB
                };
                if pressed && (HOOK_SHORTCUT_HELD.fetch_or(bit, Ordering::AcqRel) & bit) == 0 {
                    let _ = unsafe {
                        PostMessageW(target_hwnd, WM_APP_TOGGLE_GRAB, WPARAM(0), LPARAM(0))
                    };
                }
                LRESULT(1)
            }
            SystemKeyDecision::LocalToggleOverlay => {
                if pressed
                    && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_OVERLAY, Ordering::AcqRel)
                        & SHORTCUT_BIT_OVERLAY)
                        == 0
                {
                    let _ = unsafe {
                        PostMessageW(target_hwnd, WM_APP_TOGGLE_OVERLAY, WPARAM(0), LPARAM(0))
                    };
                }
                LRESULT(1)
            }
            SystemKeyDecision::LocalToggleFilesOverlay => {
                if pressed
                    && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_FILES_OVERLAY, Ordering::AcqRel)
                        & SHORTCUT_BIT_FILES_OVERLAY)
                        == 0
                {
                    let _ = unsafe {
                        PostMessageW(
                            target_hwnd,
                            WM_APP_TOGGLE_FILES_OVERLAY,
                            WPARAM(0),
                            LPARAM(0),
                        )
                    };
                }
                LRESULT(1)
            }
            SystemKeyDecision::LocalCycleDisplay => {
                if pressed
                    && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_CYCLE_DISPLAY, Ordering::AcqRel)
                        & SHORTCUT_BIT_CYCLE_DISPLAY)
                        == 0
                {
                    let _ = unsafe {
                        PostMessageW(target_hwnd, WM_APP_CYCLE_DISPLAY, WPARAM(0), LPARAM(0))
                    };
                }
                LRESULT(1)
            }
            SystemKeyDecision::LocalToggleRelativeMouse => {
                if pressed
                    && (HOOK_SHORTCUT_HELD.fetch_or(SHORTCUT_BIT_REL_MOUSE, Ordering::AcqRel)
                        & SHORTCUT_BIT_REL_MOUSE)
                        == 0
                {
                    let _ = unsafe {
                        PostMessageW(
                            target_hwnd,
                            WM_APP_TOGGLE_RELATIVE_MOUSE,
                            WPARAM(0),
                            LPARAM(0),
                        )
                    };
                }
                LRESULT(1)
            }
            SystemKeyDecision::SetQualityProfile(profile) => {
                let shortcut_bit = match vk {
                    VK_1_CODE => SHORTCUT_BIT_PROFILE_1,
                    VK_2_CODE => SHORTCUT_BIT_PROFILE_2,
                    VK_3_CODE => SHORTCUT_BIT_PROFILE_3,
                    VK_4_CODE => SHORTCUT_BIT_PROFILE_4,
                    _ => 0,
                };
                if pressed
                    && (shortcut_bit == 0
                        || (HOOK_SHORTCUT_HELD.fetch_or(shortcut_bit, Ordering::AcqRel)
                            & shortcut_bit)
                            == 0)
                {
                    let _ = unsafe {
                        PostMessageW(
                            target_hwnd,
                            WM_APP_SET_PROFILE,
                            WPARAM(quality_profile_to_wparam(profile)),
                            LPARAM(0),
                        )
                    };
                }
                LRESULT(1)
            }
        }
    }

    struct Backbuffer {
        bg_brush: HBRUSH,
        mem_dc: HDC,
        bitmap: HBITMAP,
        old_bitmap: HGDIOBJ,
        width: i32,
        height: i32,
    }

    impl Backbuffer {
        fn new() -> Self {
            // SAFETY: Creates a solid brush for the `#0B111E` letterbox background.
            let bg_brush = unsafe { CreateSolidBrush(BG_COLORREF) };
            Self {
                bg_brush,
                mem_dc: HDC::default(),
                bitmap: HBITMAP::default(),
                old_bitmap: HGDIOBJ::default(),
                width: 0,
                height: 0,
            }
        }

        fn destroy_surface(&mut self) {
            if !self.mem_dc.is_invalid() {
                if !self.old_bitmap.is_invalid() {
                    let _ = unsafe { SelectObject(self.mem_dc, self.old_bitmap) };
                    self.old_bitmap = HGDIOBJ::default();
                }
                if !self.bitmap.is_invalid() {
                    let _ = unsafe { DeleteObject(HGDIOBJ::from(self.bitmap)) };
                    self.bitmap = HBITMAP::default();
                }
                let _ = unsafe { DeleteDC(self.mem_dc) };
                self.mem_dc = HDC::default();
            }
            self.width = 0;
            self.height = 0;
        }

        fn destroy_all(&mut self) {
            self.destroy_surface();
            if !self.bg_brush.is_invalid() {
                let _ = unsafe { DeleteObject(HGDIOBJ::from(self.bg_brush)) };
                self.bg_brush = HBRUSH::default();
            }
        }

        fn ensure_size(&mut self, paint_dc: HDC, width: i32, height: i32) -> bool {
            if width <= 0 || height <= 0 {
                return false;
            }
            if !self.mem_dc.is_invalid() && self.width == width && self.height == height {
                return true;
            }

            self.destroy_surface();

            let mem_dc = unsafe { CreateCompatibleDC(paint_dc) };
            if mem_dc.is_invalid() {
                return false;
            }
            let bitmap = unsafe { CreateCompatibleBitmap(paint_dc, width, height) };
            if bitmap.is_invalid() {
                let _ = unsafe { DeleteDC(mem_dc) };
                return false;
            }
            let old_bitmap = unsafe { SelectObject(mem_dc, HGDIOBJ::from(bitmap)) };
            self.mem_dc = mem_dc;
            self.bitmap = bitmap;
            self.old_bitmap = old_bitmap;
            self.width = width;
            self.height = height;
            true
        }

        fn paint(
            &mut self,
            paint_dc: HDC,
            client_rect: &RECT,
            frame: Option<&DecodedFrame>,
            video_rect: VideoRect,
        ) {
            let client_w = client_rect.right - client_rect.left;
            let client_h = client_rect.bottom - client_rect.top;
            if client_w <= 0 || client_h <= 0 {
                return;
            }

            let target_dc = if self.ensure_size(paint_dc, client_w, client_h) {
                self.mem_dc
            } else {
                paint_dc
            };

            if !self.bg_brush.is_invalid() {
                unsafe { FillRect(target_dc, client_rect, self.bg_brush) };
            }

            if let Some(frame) = frame {
                let expected_bytes = (frame.width() as usize)
                    .saturating_mul(frame.height() as usize)
                    .saturating_mul(4);
                if let (Ok(fw), Ok(fh)) =
                    (i32::try_from(frame.width()), i32::try_from(frame.height()))
                {
                    if fw > 0 && fh > 0 && video_rect.width > 0 && video_rect.height > 0 {
                        if let Ok(bgra) = frame.to_bgra() {
                            if bgra.len() >= expected_bytes {
                                let bmi = BITMAPINFO {
                                    bmiHeader: BITMAPINFOHEADER {
                                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                                        biWidth: fw,
                                        biHeight: -fh,
                                        biPlanes: 1,
                                        biBitCount: 32,
                                        biCompression: BI_RGB.0,
                                        biSizeImage: 0,
                                        biXPelsPerMeter: 0,
                                        biYPelsPerMeter: 0,
                                        biClrUsed: 0,
                                        biClrImportant: 0,
                                    },
                                    bmiColors: [Default::default()],
                                };

                                unsafe {
                                    SetStretchBltMode(target_dc, COLORONCOLOR);
                                    StretchDIBits(
                                        target_dc,
                                        video_rect.x,
                                        video_rect.y,
                                        video_rect.width,
                                        video_rect.height,
                                        0,
                                        0,
                                        fw,
                                        fh,
                                        Some(bgra.as_ptr().cast()),
                                        &bmi,
                                        DIB_RGB_COLORS,
                                        SRCCOPY,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            if target_dc == self.mem_dc {
                let _ = unsafe {
                    BitBlt(
                        paint_dc,
                        0,
                        0,
                        client_w,
                        client_h,
                        self.mem_dc,
                        0,
                        0,
                        SRCCOPY,
                    )
                };
            }
        }
    }

    impl Drop for Backbuffer {
        fn drop(&mut self) {
            self.destroy_all();
        }
    }

    struct WindowState {
        host_platform: PlatformKind,
        capabilities: DeviceCapabilities,
        session: Arc<LiveClientSession>,
        clipboard: Option<ClipboardSync>,
        clipboard_listener_registered: bool,
        file_sync_tx: UnboundedSender<FileSyncCommand>,
        smart_exclude: Arc<AtomicBool>,
        dialog_open: Arc<AtomicBool>,
        shared: Arc<SharedWindowState>,
        audio_mute_flag: Option<Arc<AtomicBool>>,
        window_focus_flag: Arc<AtomicBool>,
        hinstance: HINSTANCE,
        current_frame: Option<Rc<DecodedFrame>>,
        video_w: u16,
        video_h: u16,
        client_w: i32,
        client_h: i32,
        client_dpi: u32,
        screen_w: i32,
        screen_h: i32,
        video_rect: VideoRect,
        left_button_down: bool,
        laser_click_suppressed: bool,
        pending_high_surrogate: Option<u16>,
        is_fullscreen: bool,
        saved_style: WINDOW_STYLE,
        saved_placement: WINDOWPLACEMENT,
        system_key_grab_enabled: bool,
        vsync_enabled: bool,
        show_overlay_button: bool,
        overlay_menu_open: bool,
        toolbar_revealed: bool,
        toolbar_hovered: bool,
        toolbar_autohide_timer_active: bool,
        overlay_view: OverlayView,
        relative_mouse_requested: bool,
        relative_mouse_captured: bool,
        cursor_hidden: bool,
        raw_mouse_registered: bool,
        audio_muted: bool,
        privacy_mode_enabled: bool,
        chroma_mode: ChromaMode,
        laser_mode_enabled: bool,
        laser_timer_active: bool,
        overlay_anim_timer_active: bool,
        resolution_choice: OverlayResolutionChoice,
        has_focus: bool,
        keyboard_hook: Option<KeyboardHookGuard>,
        held_modifiers: RemoteModifierTracker,
        preferred_graphics_engine: velox_core::settings::GraphicsEngine,
        d3d11: Option<VideoRenderer>,
        d3d11_in_use: bool,
        d3d11_retry_after: Option<std::time::Instant>,
        d3d11_retry_attempts: u8,
        backbuffer: Option<Backbuffer>,
        laser_overlay: Option<LaserOverlayLayer>,
        overlay: Option<NativeOverlay>,
        remote_cursor: Option<OwnedHcursor>,
        remote_cursor_hash: Option<u64>,
        remote_cursor_hidden: bool,
    }

    enum KeyAction {
        Handled,
        ToggleFullscreen,
        SendCtrlAltDel,
        CloseViewer,
        ToggleSystemKeyGrab,
        ToggleOverlay,
        ToggleFilesOverlay,
        CloseOverlay,
        CycleDisplay,
        ToggleRelativeMouse,
        ToggleLaserMode,
        CancelReconnect,
        SetQualityProfile(QualityProfile),
        PassToDefWindowProc,
    }

    enum HookSyncAction {
        Noop,
        Install(HINSTANCE),
        Uninstall(Option<KeyboardHookGuard>),
    }

    /// Emits `KEYUP` events for every modifier currently held down on the remote Windows host,
    /// clears `state.held_modifiers`, and resets `GRAB_MODIFIERS`.
    fn release_held_modifiers(state: &mut WindowState) -> usize {
        GRAB_MODIFIERS.store(0, Ordering::Release);
        release_remote_modifiers_only(state)
    }

    /// Drains remote held modifiers without resetting `GRAB_MODIFIERS` (used for in-session local
    /// hotkeys where physical Ctrl/Shift/Alt may still remain held locally).
    fn release_remote_modifiers_only(state: &mut WindowState) -> usize {
        let releases = state.held_modifiers.take_release_events();
        let count = releases.len();
        if state.host_platform == PlatformKind::Windows {
            let sess = state.session.current();
            for ev in releases {
                let _ = sess.send_input(ev);
            }
        }
        count
    }

    /// Synchronizes the `WH_KEYBOARD_LL` hook lifecycle with focus and `system_key_grab_enabled`
    /// without holding any `RefCell<WindowState>` borrow across Win32 API calls.
    fn sync_keyboard_hook(hwnd: HWND) {
        let action = with_state_mut(hwnd, |state| {
            let should_grab = state.host_platform == PlatformKind::Windows
                && state.system_key_grab_enabled
                && state.has_focus;
            if should_grab {
                if state.keyboard_hook.is_none() {
                    HookSyncAction::Install(state.hinstance)
                } else {
                    HookSyncAction::Noop
                }
            } else {
                let guard = state.keyboard_hook.take();
                let _ = release_held_modifiers(state);
                if guard.is_some() {
                    HookSyncAction::Uninstall(guard)
                } else {
                    HookSyncAction::Noop
                }
            }
        })
        .unwrap_or(HookSyncAction::Noop);

        match action {
            HookSyncAction::Noop => {}
            HookSyncAction::Install(hinstance) => {
                if let Some(guard) = KeyboardHookGuard::install(hwnd, hinstance) {
                    let mut guard_slot = Some(guard);
                    let _ = with_state_mut(hwnd, |state| {
                        let still_valid = state.host_platform == PlatformKind::Windows
                            && state.system_key_grab_enabled
                            && state.has_focus
                            && state.keyboard_hook.is_none();
                        if still_valid {
                            state.keyboard_hook = guard_slot.take();
                        }
                    });
                    drop(guard_slot);
                }
            }
            HookSyncAction::Uninstall(guard) => {
                drop(guard);
                clear_grab_globals_if_owner(hwnd.0 as isize);
            }
        }
    }

    fn compute_client_screen_rect(hwnd: HWND) -> Option<RECT> {
        let mut rc = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut rc) }.is_err() {
            return None;
        }
        if rc.right <= rc.left || rc.bottom <= rc.top {
            return None;
        }
        let mut tl = POINT {
            x: rc.left,
            y: rc.top,
        };
        let mut br = POINT {
            x: rc.right,
            y: rc.bottom,
        };
        if !unsafe { ClientToScreen(hwnd, &mut tl).as_bool() }
            || !unsafe { ClientToScreen(hwnd, &mut br).as_bool() }
        {
            return None;
        }
        Some(RECT {
            left: tl.x,
            top: tl.y,
            right: br.x,
            bottom: br.y,
        })
    }

    fn register_raw_mouse_device(hwnd: HWND, enable: bool) -> bool {
        let device = RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_MOUSE,
            dwFlags: if enable {
                RAWINPUTDEVICE_FLAGS(0)
            } else {
                RIDEV_REMOVE
            },
            hwndTarget: if enable { hwnd } else { HWND::default() },
        };
        // SAFETY: `device` is a properly sized `RAWINPUTDEVICE` descriptor.
        unsafe {
            RegisterRawInputDevices(&[device], std::mem::size_of::<RAWINPUTDEVICE>() as u32).is_ok()
        }
    }

    /// Synchronizes Raw Input (`WM_INPUT`), `ClipCursor`, and balanced `ShowCursor(false/true)`
    /// without holding any `RefCell<WindowState>` borrow across Win32 API calls.
    ///
    /// Guarantees immediate cursor release on focus loss, deactivation, overlay open, toggle off,
    /// or window close so the user can never be trapped.
    fn sync_relative_mouse(hwnd: HWND) {
        let decision = with_state_mut(hwnd, |state| {
            let want_capture = state.host_platform == PlatformKind::Windows
                && state.relative_mouse_requested
                && state.has_focus
                && !state.overlay_menu_open
                && !state.shared.is_reconnecting();
            (
                want_capture,
                state.relative_mouse_captured,
                state.raw_mouse_registered,
                state.cursor_hidden,
            )
        });

        let Some((want_capture, was_captured, was_registered, was_hidden)) = decision else {
            return;
        };

        let clip_rect = if want_capture {
            compute_client_screen_rect(hwnd)
        } else {
            None
        };

        if let Some(clip_rect) = clip_rect {
            let registered = if !was_registered {
                register_raw_mouse_device(hwnd, true)
            } else {
                true
            };
            if !registered {
                tracing::warn!("RegisterRawInputDevices(mouse) failed; keeping absolute mouse");
                let _ = with_state_mut(hwnd, |state| {
                    state.relative_mouse_requested = false;
                    state.relative_mouse_captured = false;
                    state
                        .shared
                        .relative_mouse_active
                        .store(false, Ordering::Release);
                });
                return;
            }
            let _ = unsafe { ClipCursor(Some(&clip_rect)) };
            let mut hidden = was_hidden;
            if !hidden {
                // SAFETY: Balanced strictly with `cursor_hidden` boolean guard.
                unsafe {
                    ShowCursor(false);
                }
                hidden = true;
            }
            let title_opt = with_state_mut(hwnd, |state| {
                state.raw_mouse_registered = true;
                state.cursor_hidden = hidden;
                state.relative_mouse_captured = true;
                state
                    .shared
                    .relative_mouse_active
                    .store(true, Ordering::Release);
                if !was_captured {
                    Some(format_title_from_state(state))
                } else {
                    None
                }
            })
            .flatten();
            if let Some(title) = title_opt {
                let wide = to_wide_nul(&title);
                let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
            }
            if !was_captured {
                disarm_toolbar_autohide_timer(hwnd);
                sync_overlay(hwnd);
            }
        } else {
            if was_captured {
                // SAFETY: Always unclip cursor immediately when releasing capture.
                let _ = unsafe { ClipCursor(None) };
            }
            let mut hidden = was_hidden;
            if hidden {
                // SAFETY: Balanced strictly with `cursor_hidden` boolean guard.
                unsafe {
                    ShowCursor(true);
                }
                hidden = false;
            }
            if was_registered {
                let _ = register_raw_mouse_device(hwnd, false);
            }
            let title_opt = with_state_mut(hwnd, |state| {
                state.raw_mouse_registered = false;
                state.cursor_hidden = hidden;
                state.relative_mouse_captured = false;
                state
                    .shared
                    .relative_mouse_active
                    .store(false, Ordering::Release);
                if was_captured {
                    Some(format_title_from_state(state))
                } else {
                    None
                }
            })
            .flatten();
            if let Some(title) = title_opt {
                let wide = to_wide_nul(&title);
                let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
            }
            if was_captured {
                sync_overlay(hwnd);
                sync_toolbar_autohide_timer(hwnd, true);
            }
        }
    }

    fn build_overlay_vm(state: &WindowState) -> OverlayRenderVm {
        let stats = state.shared.last_stats.lock().ok().and_then(|g| *g);
        let profile =
            quality_profile_from_wparam(state.shared.active_profile.load(Ordering::Acquire))
                .unwrap_or(QualityProfile::Auto);
        let displays = state
            .shared
            .displays
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let active_display = state.shared.active_display.load(Ordering::Acquire);
        let transfer = state
            .shared
            .transfer_status
            .lock()
            .map(|mut g| {
                let _ = g.expire_toast_if_needed(std::time::Instant::now());
                g.status.clone()
            })
            .unwrap_or_default();
        let remote_dir = state
            .shared
            .remote_dir
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let clipboard_history = state.shared.clipboard_overlay_list();
        let scale = (state.client_dpi.clamp(96, 384) as f32) / 96.0;
        let viewer_width_dip = if state.client_w > 0 {
            (state.client_w as f32) / scale
        } else {
            1280.0
        };
        OverlayRenderVm {
            host_platform: state.host_platform,
            // Hide the clickable floating toolbar/handle while Relative Mouse is captured inside
            // `ClipCursor` so 3D/FPS mouse clicks never accidentally trigger the Overlay menu.
            // `Ctrl+Shift+M` / `Ctrl+Shift+F` remain active at all times.
            show_button: state.show_overlay_button && !state.relative_mouse_captured,
            menu_open: state.overlay_menu_open,
            toolbar_revealed: state.toolbar_revealed,
            viewer_width_dip,
            view: state.overlay_view,
            profile,
            displays,
            active_display,
            resolution_choice: state.resolution_choice,
            vsync_enabled: state.vsync_enabled,
            relative_mouse_enabled: state.relative_mouse_requested,
            immersive_keys_enabled: state.system_key_grab_enabled,
            audio_muted: state.audio_muted,
            mic_enabled: state
                .shared
                .mic_control
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|(f, _)| f.load(Ordering::Acquire)))
                .unwrap_or(false),
            privacy_mode_enabled: state.privacy_mode_enabled,
            chroma_mode: state.chroma_mode,
            laser_mode_enabled: state.laser_mode_enabled,
            reconnecting: state.shared.reconnecting_state(),
            is_fullscreen: state.is_fullscreen,
            smart_exclude: state.smart_exclude.load(Ordering::Acquire),
            transfer,
            remote_dir,
            clipboard_history,
            stats,
            telemetry: state.shared.telemetry_snapshot(),
        }
    }

    #[inline]
    fn apply_overlay_anim_timer(hwnd: HWND, should_run: bool, was_active: bool) {
        if should_run && !was_active {
            let _ = unsafe { SetTimer(hwnd, TIMER_OVERLAY_ANIM_ID, TIMER_OVERLAY_ANIM_MS, None) };
        } else if !should_run && was_active {
            let _ = unsafe { KillTimer(hwnd, TIMER_OVERLAY_ANIM_ID) };
        }
    }

    /// Arms or kills the on-demand 16ms overlay micro-animation timer (Quiet-When-Idle).
    fn sync_overlay_anim_timer(hwnd: HWND) {
        let ctx = with_state(hwnd, |state| {
            let animating = state
                .overlay
                .as_ref()
                .is_some_and(NativeOverlay::is_animating);
            (animating, state.overlay_anim_timer_active)
        });
        if let Some((animating, was_active)) = ctx {
            apply_overlay_anim_timer(hwnd, animating, was_active);
            if animating != was_active {
                let _ = with_state_mut(hwnd, |state| {
                    state.overlay_anim_timer_active = animating;
                });
            }
        }
    }

    /// Advances active 150ms Fluent Glass micro-animations and kills the 16ms timer immediately
    /// once settled or hidden (0.0% CPU when idle).
    fn tick_overlay_animation(hwnd: HWND) {
        let ctx = with_state_mut(hwnd, |state| {
            let overlay = state.overlay.take()?;
            Some((overlay, state.overlay_anim_timer_active))
        })
        .flatten();

        let Some((mut overlay, was_active)) = ctx else {
            let _ = unsafe { KillTimer(hwnd, TIMER_OVERLAY_ANIM_ID) };
            let _ = with_state_mut(hwnd, |state| {
                state.overlay_anim_timer_active = false;
            });
            return;
        };

        let still_animating = overlay.tick_animation(std::time::Instant::now());
        apply_overlay_anim_timer(hwnd, still_animating, was_active);

        let _ = with_state_mut(hwnd, |state| {
            state.overlay_anim_timer_active = still_animating;
            if state.overlay.is_none() {
                state.overlay = Some(overlay);
            }
        });
    }

    /// Updates and repaints the native Direct2D overlay without holding `RefCell<WindowState>`
    /// across Win32 calls.
    fn sync_overlay(hwnd: HWND) {
        let ctx = with_state_mut(hwnd, |state| {
            let overlay = state.overlay.take()?;
            let vm = build_overlay_vm(state);
            Some((overlay, vm, state.overlay_anim_timer_active))
        })
        .flatten();

        if let Some((mut overlay, vm, was_timer_active)) = ctx {
            overlay.update(vm);
            let animating = overlay.is_animating();
            apply_overlay_anim_timer(hwnd, animating, was_timer_active);
            let _ = with_state_mut(hwnd, |state| {
                state.overlay_anim_timer_active = animating;
                if state.overlay.is_none() {
                    state.overlay = Some(overlay);
                }
            });
        }
    }

    fn toolbar_can_autohide(state: &WindowState) -> bool {
        if !state.toolbar_revealed
            || state.overlay_menu_open
            || state.toolbar_hovered
            || state.relative_mouse_captured
            || !state.show_overlay_button
            || state.shared.is_reconnecting()
        {
            return false;
        }
        let has_transfer_or_toast = state
            .shared
            .transfer_status
            .lock()
            .ok()
            .is_some_and(|g| g.status.active || g.status.active_toast().is_some());
        !has_transfer_or_toast
    }

    fn disarm_toolbar_autohide_timer(hwnd: HWND) {
        let was_active = with_state_mut(hwnd, |state| {
            let prev = state.toolbar_autohide_timer_active;
            state.toolbar_autohide_timer_active = false;
            prev
        })
        .unwrap_or(false);
        if was_active {
            let _ = unsafe { KillTimer(hwnd, TIMER_TOOLBAR_AUTOHIDE_ID) };
        }
    }

    /// Arms or disarms the one-shot 3.0s Floating Toolbar auto-hide timer (Quiet-When-Idle).
    fn sync_toolbar_autohide_timer(hwnd: HWND, reset_if_active: bool) {
        let decision = with_state(hwnd, |state| {
            (
                toolbar_can_autohide(state),
                state.toolbar_autohide_timer_active,
            )
        });
        let Some((should_arm, was_active)) = decision else {
            return;
        };
        if should_arm && (!was_active || reset_if_active) {
            let _ = unsafe { SetTimer(hwnd, TIMER_TOOLBAR_AUTOHIDE_ID, TOOLBAR_AUTOHIDE_MS, None) };
            let _ = with_state_mut(hwnd, |state| {
                state.toolbar_autohide_timer_active = true;
            });
        } else if !should_arm && was_active {
            let _ = unsafe { KillTimer(hwnd, TIMER_TOOLBAR_AUTOHIDE_ID) };
            let _ = with_state_mut(hwnd, |state| {
                state.toolbar_autohide_timer_active = false;
            });
        }
    }

    /// Handles the one-shot 3.0s Floating Toolbar auto-hide timeout: kills the timer immediately
    /// and slides the toolbar up to the thin `48×5` handle unless the pointer is back in the top
    /// hotzone or hovering the toolbar.
    fn handle_toolbar_autohide_timeout(hwnd: HWND) {
        let _ = unsafe { KillTimer(hwnd, TIMER_TOOLBAR_AUTOHIDE_ID) };
        let _ = with_state_mut(hwnd, |state| {
            state.toolbar_autohide_timer_active = false;
        });

        let mut cursor_in_hotzone = false;
        let mut screen_pt = POINT::default();
        if unsafe { GetCursorPos(&mut screen_pt) }.is_ok() {
            let mut client_pt = screen_pt;
            if unsafe { ScreenToClient(hwnd, &mut client_pt) }.as_bool() {
                cursor_in_hotzone = with_state(hwnd, |state| {
                    let scale = (state.client_dpi.clamp(96, 384) as f32) / 96.0;
                    let dip_x = (client_pt.x as f32) / scale;
                    let dip_y = (client_pt.y as f32) / scale;
                    let viewer_w_dip = (state.client_w.max(1) as f32) / scale;
                    let toolbar_w_dip = state
                        .overlay
                        .as_ref()
                        .map_or(430.0, NativeOverlay::revealed_toolbar_width_dip);
                    is_in_toolbar_reveal_hotzone(dip_x, dip_y, viewer_w_dip, toolbar_w_dip)
                })
                .unwrap_or(false);
            }
        }
        if cursor_in_hotzone {
            return;
        }

        let should_hide = with_state_mut(hwnd, |state| {
            if toolbar_can_autohide(state) {
                state.toolbar_revealed = false;
                true
            } else {
                false
            }
        })
        .unwrap_or(false);

        if should_hide {
            sync_overlay(hwnd);
        }
    }

    /// Re-verifies `state.toolbar_hovered` against the live Win32 cursor position so moving or
    /// resizing the overlay (e.g. fullscreen toggle, toast dismissal, menu close) can never leave
    /// `toolbar_hovered` stuck `true` without a `WM_MOUSELEAVE`.
    fn refresh_toolbar_hovered_from_cursor(hwnd: HWND) {
        let mut screen_pt = POINT::default();
        let over_overlay = if unsafe { GetCursorPos(&mut screen_pt) }.is_ok() {
            with_state(hwnd, |state| {
                state
                    .overlay
                    .as_ref()
                    .is_some_and(|ov| ov.contains_screen_point(screen_pt.x, screen_pt.y))
            })
            .unwrap_or(false)
        } else {
            false
        };
        let _ = with_state_mut(hwnd, |state| {
            state.toolbar_hovered = over_overlay;
        });
    }

    /// Checks whether the collapsed Ag-Sync toast has passed its 6-second TTL and repaints the
    /// overlay only on the tick where it actually expires (zero work otherwise).
    fn maybe_expire_overlay_toast(hwnd: HWND) {
        let expired = with_state(hwnd, |state| {
            state
                .shared
                .transfer_status
                .lock()
                .map(|mut slot| slot.expire_toast_if_needed(std::time::Instant::now()))
                .unwrap_or(false)
        })
        .unwrap_or(false);
        if expired {
            sync_overlay(hwnd);
            refresh_toolbar_hovered_from_cursor(hwnd);
            sync_toolbar_autohide_timer(hwnd, true);
        }
    }

    fn reposition_overlay_only(hwnd: HWND) {
        let ctx = with_state_mut(hwnd, |state| {
            let overlay = state.overlay.take()?;
            Some((overlay, state.overlay_anim_timer_active))
        })
        .flatten();
        if let Some((overlay, was_timer_active)) = ctx {
            overlay.reposition();
            let animating = overlay.is_animating();
            apply_overlay_anim_timer(hwnd, animating, was_timer_active);
            let _ = with_state_mut(hwnd, |state| {
                state.overlay_anim_timer_active = animating;
                if state.overlay.is_none() {
                    state.overlay = Some(overlay);
                }
            });
        }
    }

    /// Formats the current viewer HUD title directly from live UI-thread state so instant
    /// profile/grab/telemetry updates never stomp on each other.
    fn format_title_from_state(state: &WindowState) -> String {
        let stats = state.shared.last_stats.lock().ok().and_then(|g| *g);
        let codec = CodecId::try_from(state.shared.active_codec.load(Ordering::Acquire))
            .unwrap_or(CodecId::H264);
        let profile =
            quality_profile_from_wparam(state.shared.active_profile.load(Ordering::Acquire))
                .unwrap_or(QualityProfile::Auto);
        format_hud_title_with_grab(
            state.host_platform,
            (u32::from(state.video_w), u32::from(state.video_h)),
            codec_hud_label(codec),
            profile,
            stats,
            state.system_key_grab_enabled,
            state.shared.telemetry_snapshot(),
        )
    }

    /// Toggles Windows immersive system-key grab (`Ctrl+Alt+Shift+G` / `Ctrl+Shift+I`), updates
    /// the hook immediately, and refreshes both the HUD window title and Overlay Menu.
    fn toggle_system_key_grab(hwnd: HWND) {
        let updated = with_state_mut(hwnd, |state| {
            if state.host_platform != PlatformKind::Windows {
                return None;
            }
            let _ = release_remote_modifiers_only(state);
            state.system_key_grab_enabled = !state.system_key_grab_enabled;
            let enabled = state.system_key_grab_enabled;
            state
                .shared
                .system_key_grab_enabled
                .store(enabled, Ordering::Release);
            if let Ok(mut pending) = state.shared.latest_title.lock() {
                *pending = None;
            }
            let title = format_title_from_state(state);
            Some((enabled, title))
        })
        .flatten();

        if let Some((enabled, title)) = updated {
            tracing::info!(
                system_key_grab_enabled = enabled,
                "toggled Windows immersive system-key grab mode"
            );
            sync_keyboard_hook(hwnd);
            let wide = to_wide_nul(&title);
            let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
            sync_overlay(hwnd);
        }
    }

    fn set_overlay_menu_open(hwnd: HWND, open: bool, view: Option<OverlayView>) {
        let (changed, should_preload_roots, file_tx) = with_state_mut(hwnd, |state| {
            let _ = release_remote_modifiers_only(state);
            let next_view = view.unwrap_or(state.overlay_view);
            let changed = state.overlay_menu_open != open || state.overlay_view != next_view;
            state.overlay_menu_open = open;
            state.overlay_view = next_view;
            // Opening menu (e.g. `Ctrl+Shift+M`) or closing back to stream keeps the toolbar
            // revealed immediately (and arms the 3.0s auto-hide countdown once closed).
            state.toolbar_revealed = true;
            let preload = open
                && next_view == OverlayView::Files
                && !state.shared.remote_dir_loaded_once.load(Ordering::Acquire);
            (changed, preload, state.file_sync_tx.clone())
        })
        .unwrap_or((false, false, tokio::sync::mpsc::unbounded_channel().0));

        if should_preload_roots {
            let _ = file_tx.send(FileSyncCommand::ListRemoteDir {
                path: String::new(),
            });
        }
        if changed {
            if open {
                disarm_toolbar_autohide_timer(hwnd);
            }
            // Opening overlay immediately releases ClipCursor + restores cursor; closing re-engages
            // relative mouse if it was active and viewer has focus.
            sync_relative_mouse(hwnd);
            sync_overlay(hwnd);
            if !open {
                refresh_toolbar_hovered_from_cursor(hwnd);
                sync_toolbar_autohide_timer(hwnd, true);
            }
            refresh_client_cursor_now(hwnd, true);
        }
    }

    enum ClientCursorAction {
        DefaultArrow,
        Crosshair,
        Hide,
        Custom(HCURSOR),
    }

    /// Evaluates whether the cursor currently lies over the active video rect inside the client
    /// area (never on titlebar/borders/letterbox/overlay) and returns the Win32 cursor action.
    fn compute_client_cursor_action(hwnd: HWND) -> Option<ClientCursorAction> {
        let mut screen_pt = POINT::default();
        if unsafe { GetCursorPos(&mut screen_pt) }.is_err() {
            return None;
        }
        let mut client_pt = screen_pt;
        if !unsafe { ScreenToClient(hwnd, &mut client_pt) }.as_bool() {
            return None;
        }
        with_state(hwnd, |state| {
            if state.overlay_menu_open
                || state.relative_mouse_captured
                || state.shared.is_reconnecting()
            {
                return None;
            }
            if state
                .overlay
                .as_ref()
                .is_some_and(|ov| ov.contains_screen_point(screen_pt.x, screen_pt.y))
            {
                return None;
            }
            if !point_in_video_rect(client_pt, state.video_rect) {
                return None;
            }
            if state.laser_mode_enabled {
                return Some(ClientCursorAction::Crosshair);
            }
            if state.remote_cursor_hidden {
                return Some(ClientCursorAction::Hide);
            }
            state
                .remote_cursor
                .as_ref()
                .map(|owned| ClientCursorAction::Custom(owned.raw()))
        })
        .flatten()
    }

    fn apply_client_cursor_action(action: ClientCursorAction) {
        match action {
            ClientCursorAction::Hide => {
                unsafe {
                    SetCursor(None);
                }
            }
            ClientCursorAction::Custom(hc) => {
                unsafe {
                    SetCursor(hc);
                }
            }
            ClientCursorAction::Crosshair => {
                if let Ok(cur) = unsafe { LoadCursorW(HINSTANCE::default(), IDC_CROSS) } {
                    unsafe {
                        SetCursor(cur);
                    }
                }
            }
            ClientCursorAction::DefaultArrow => {
                if let Ok(cur) = unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW) } {
                    unsafe {
                        SetCursor(cur);
                    }
                }
            }
        }
    }

    /// Immediately updates the active Win32 cursor when the remote shape or laser mode changes
    /// even if the user's physical mouse is stationary inside the video rect.
    fn refresh_client_cursor_now(hwnd: HWND, restore_arrow_if_none: bool) {
        if let Some(action) = compute_client_cursor_action(hwnd) {
            apply_client_cursor_action(action);
        } else if restore_arrow_if_none {
            let mut screen_pt = POINT::default();
            if unsafe { GetCursorPos(&mut screen_pt) }.is_ok() {
                let mut client_pt = screen_pt;
                if unsafe { ScreenToClient(hwnd, &mut client_pt) }.as_bool() {
                    let in_client = with_state(hwnd, |state| {
                        client_pt.x >= 0
                            && client_pt.y >= 0
                            && client_pt.x < state.client_w
                            && client_pt.y < state.client_h
                    })
                    .unwrap_or(false);
                    if in_client {
                        apply_client_cursor_action(ClientCursorAction::DefaultArrow);
                    }
                }
            }
        }
    }

    /// Renders active co-op laser pointer pulse rings in the click-through Direct2D layer and
    /// manages the 33ms animation timer (0% CPU when no pings are active).
    fn render_laser_overlay(hwnd: HWND) {
        let now = std::time::Instant::now();
        let ctx = with_state_mut(hwnd, |state| {
            let layer = state.laser_overlay.take()?;
            let pings = state
                .shared
                .laser_pings
                .lock()
                .map(|mut store| store.snapshot(now))
                .unwrap_or_default();
            Some((layer, state.video_rect, pings, state.laser_timer_active))
        })
        .flatten();

        let Some((mut layer, video_rect, pings, was_timer_active)) = ctx else {
            return;
        };
        let has_active = !pings.is_empty();
        layer.render(video_rect, &pings, now);

        if has_active && !was_timer_active {
            let _ = unsafe { SetTimer(hwnd, TIMER_LASER_ANIM_ID, TIMER_LASER_ANIM_MS, None) };
        } else if !has_active && was_timer_active {
            let _ = unsafe { KillTimer(hwnd, TIMER_LASER_ANIM_ID) };
        }

        let _ = with_state_mut(hwnd, |state| {
            state.laser_timer_active = has_active;
            if state.laser_overlay.is_none() {
                state.laser_overlay = Some(layer);
            }
        });
    }

    fn toggle_laser_mode(hwnd: HWND) {
        let toggled = with_state_mut(hwnd, |state| {
            let _ = release_remote_modifiers_only(state);
            state.laser_mode_enabled = !state.laser_mode_enabled;
            let enabled = state.laser_mode_enabled;
            state.shared.set_toast(if enabled {
                crate::i18n::tr("Laser attivo · clic o Alt+Clic sul video")
            } else {
                crate::i18n::tr("Laser disattivato")
            });
            enabled
        });
        if let Some(enabled) = toggled {
            tracing::info!(laser_mode = enabled, "toggled Co-op Laser Pointer mode");
            sync_overlay(hwnd);
            refresh_client_cursor_now(hwnd, true);
        }
    }

    fn cancel_reconnect_and_close(hwnd: HWND) {
        let _ = with_state(hwnd, |state| {
            state.shared.request_cancel_reconnect();
        });
        let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    fn toggle_overlay_menu(hwnd: HWND) {
        let next = with_state(hwnd, |state| !state.overlay_menu_open).unwrap_or(false);
        let view = if next { Some(OverlayView::Main) } else { None };
        set_overlay_menu_open(hwnd, next, view);
    }

    fn toggle_files_overlay(hwnd: HWND) {
        let should_open = with_state(hwnd, |state| {
            !(state.overlay_menu_open && state.overlay_view == OverlayView::Files)
        })
        .unwrap_or(true);
        set_overlay_menu_open(hwnd, should_open, Some(OverlayView::Files));
    }

    /// Dispatches a detected local clipboard change (`Text`, `ImagePng`, `RawDib`, or `CF_HDROP`)
    /// without holding any `RefCell<WindowState>` borrow.
    fn dispatch_local_clipboard_change(
        hwnd: HWND,
        change: LocalClipboardChange,
        session: &QuicClientSession,
        file_tx: &UnboundedSender<FileSyncCommand>,
        shared: &SharedWindowState,
    ) -> ClipboardFlushOutcome {
        match change {
            LocalClipboardChange::Text(payload) => {
                let text_for_history = match &payload {
                    velox_core::protocol::ClipboardPayload::Text { content, .. } => {
                        Some(content.clone())
                    }
                    _ => None,
                };
                if let Err(err) = session.send_clipboard(payload) {
                    tracing::debug!(error = %err, "failed to send local clipboard text to host");
                    ClipboardFlushOutcome::NoChange
                } else {
                    if let Some(text) = text_for_history {
                        if let Some(v2) = build_aether_clipboard_payload(
                            &text,
                            &local_client_device_name(),
                            now_unix_ms(),
                        ) {
                            let _ = file_tx.send(FileSyncCommand::SendClipboardV2(v2));
                        }
                        if shared.record_clipboard_history(&text, false).is_some()
                            && with_state(hwnd, |state| state.overlay_menu_open).unwrap_or(false)
                        {
                            sync_overlay(hwnd);
                        }
                    }
                    ClipboardFlushOutcome::SentTextOrImage
                }
            }
            LocalClipboardChange::Image(payload) => {
                if let Err(err) = session.send_clipboard(payload) {
                    tracing::debug!(error = %err, "failed to send local clipboard image to host");
                    ClipboardFlushOutcome::NoChange
                } else {
                    ClipboardFlushOutcome::SentTextOrImage
                }
            }
            LocalClipboardChange::RawDib { dib_bytes, .. } => {
                if file_tx
                    .send(FileSyncCommand::EncodeAndSendDib { dib_bytes })
                    .is_ok()
                {
                    ClipboardFlushOutcome::SentTextOrImage
                } else {
                    ClipboardFlushOutcome::NoChange
                }
            }
            LocalClipboardChange::Files { paths, .. } => {
                if let Ok(mut slot) = shared.transfer_status.lock() {
                    if !slot.status.active {
                        slot.status.finished = false;
                        slot.status.success = false;
                        slot.status.error = None;
                        slot.status.toast_text = Some(crate::i18n::pick(
                            format!("Invio {} file appunti verso Host...", paths.len()),
                            format!("Sending {} clipboard file(s) to Host...", paths.len()),
                        ));
                        slot.sync_toast_deadline(std::time::Instant::now());
                    }
                }
                let _ = file_tx.send(FileSyncCommand::PushPaths {
                    paths,
                    smart_exclude: true,
                    place_in_clipboard: true,
                    clipboard_limits: true,
                    from_drop: false,
                });
                sync_overlay(hwnd);
                ClipboardFlushOutcome::QueuedFilePush
            }
        }
    }

    /// Reads any local clipboard change immediately and flushes it to the remote Host.
    /// Fast-path returns `NoChange` in microseconds when `GetClipboardSequenceNumber()` is
    /// unchanged. When `force_files == false`, `CF_HDROP` file auto-push is only allowed if the
    /// viewer currently has focus so background Explorer copies never waste bandwidth.
    fn flush_local_clipboard_now(hwnd: HWND, force_files: bool) -> ClipboardFlushOutcome {
        let ctx = with_state_mut(hwnd, |state| {
            if !state.capabilities.supports_clipboard {
                return None;
            }
            let clipboard = state.clipboard.take()?;
            let allow_files = force_files || state.has_focus;
            Some((
                clipboard,
                allow_files,
                state.session.current(),
                state.file_sync_tx.clone(),
                Arc::clone(&state.shared),
            ))
        })
        .flatten();
        let Some((mut clipboard, allow_files, session, file_tx, shared)) = ctx else {
            return ClipboardFlushOutcome::NoChange;
        };
        let outbound = clipboard.poll_local_change(allow_files);
        let _ = with_state_mut(hwnd, |state| {
            if state.clipboard.is_none() {
                state.clipboard = Some(clipboard);
            }
        });
        if let Some(change) = outbound {
            dispatch_local_clipboard_change(hwnd, change, &session, &file_tx, &shared)
        } else {
            ClipboardFlushOutcome::NoChange
        }
    }

    /// Sync-on-Connect: sends any pre-existing local Text/Image clipboard immediately after
    /// establishing the viewer window while avoiding surprise uploads of stale `CF_HDROP` files.
    fn sync_local_clipboard_on_connect(hwnd: HWND) {
        let ctx = with_state_mut(hwnd, |state| {
            if !state.capabilities.supports_clipboard {
                return None;
            }
            let clipboard = state.clipboard.take()?;
            Some((
                clipboard,
                state.session.current(),
                state.file_sync_tx.clone(),
                Arc::clone(&state.shared),
            ))
        })
        .flatten();
        let Some((mut clipboard, session, file_tx, shared)) = ctx else {
            return;
        };
        let initial = clipboard.sync_initial_on_connect();
        let _ = with_state_mut(hwnd, |state| {
            if state.clipboard.is_none() {
                state.clipboard = Some(clipboard);
            }
        });
        if let Some(change) = initial {
            let _ = dispatch_local_clipboard_change(hwnd, change, &session, &file_tx, &shared);
        }
    }

    /// Applies queued remote clipboard updates (`Text`, `Image` PNG+DIB, or `CF_HDROP` `Files`)
    /// directly on the UI thread with the viewer's real owner `HWND`.
    fn drain_remote_clipboard_queue(hwnd: HWND) {
        let ctx = with_state_mut(hwnd, |state| {
            let items: Vec<_> = state
                .shared
                .pending_clipboard
                .lock()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            if items.is_empty() {
                return None;
            }
            let clipboard = state.clipboard.take()?;
            let last_async_hash = state
                .shared
                .last_async_sent_clip_hash
                .load(Ordering::Acquire);
            Some((clipboard, items, last_async_hash, Arc::clone(&state.shared)))
        })
        .flatten();
        let Some((mut clipboard, items, last_async_hash, shared)) = ctx else {
            return;
        };
        let mut history_updated = false;
        for (item, source_device) in items {
            if last_async_hash != 0 && item.hash() == last_async_hash {
                continue;
            }
            match clipboard.apply_prepared_remote(&item) {
                Ok(true) => {
                    if let PreparedRemoteClipboard::Text { ref content, .. } = item {
                        if shared
                            .record_clipboard_history_with_source(
                                content,
                                true,
                                source_device.as_deref(),
                            )
                            .is_some()
                        {
                            history_updated = true;
                        }
                    }
                }
                Ok(false) => {
                    if let (PreparedRemoteClipboard::Text { ref content, .. }, Some(ref src)) =
                        (&item, &source_device)
                    {
                        if shared.enrich_remote_clipboard_source(content, src) {
                            history_updated = true;
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(error = %err, "failed to apply remote clipboard on UI thread");
                    // `apply_prepared_remote` only errors after confirming the item hash is new;
                    // record text in history so the user can still inspect or re-send it.
                    if let PreparedRemoteClipboard::Text { ref content, .. } = item {
                        if shared
                            .record_clipboard_history_with_source(
                                content,
                                true,
                                source_device.as_deref(),
                            )
                            .is_some()
                        {
                            history_updated = true;
                        }
                    }
                }
            }
        }
        let menu_open = with_state_mut(hwnd, |state| {
            if state.clipboard.is_none() {
                state.clipboard = Some(clipboard);
            }
            state.overlay_menu_open
        })
        .unwrap_or(false);
        if history_updated && menu_open {
            sync_overlay(hwnd);
        }
    }

    /// RAII guard guaranteeing `DragFinish(hdrop)` always runs for `WM_DROPFILES`.
    struct DropHandleGuard(HDROP);

    impl Drop for DropHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: Matches Windows `WM_DROPFILES` ownership transfer.
                unsafe { DragFinish(self.0) };
            }
        }
    }

    fn handle_drop_files(hwnd: HWND, wparam: WPARAM) {
        let hdrop = HDROP(wparam.0 as *mut c_void);
        if hdrop.is_invalid() {
            return;
        }
        let _drop_guard = DropHandleGuard(hdrop);
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) } as usize;
        if count == 0 {
            return;
        }
        let capped = count.min(MAX_DROP_ITEMS);
        let mut paths = Vec::with_capacity(capped);
        for idx in 0..capped {
            let needed = unsafe { DragQueryFileW(hdrop, idx as u32, None) } as usize;
            if needed == 0 || needed > 4_096 {
                continue;
            }
            let mut buf = vec![0u16; needed + 1];
            let written = unsafe { DragQueryFileW(hdrop, idx as u32, Some(&mut buf)) } as usize;
            if written > 0 && written <= buf.len() && !buf[..written].contains(&0) {
                let path = PathBuf::from(OsString::from_wide(&buf[..written]));
                if !path.as_os_str().is_empty() {
                    paths.push(path);
                }
            }
        }
        if paths.is_empty() {
            return;
        }

        let dispatch = with_state(hwnd, |state| {
            (
                state.file_sync_tx.clone(),
                state.smart_exclude.load(Ordering::Acquire),
            )
        });
        if let Some((file_tx, smart_exclude)) = dispatch {
            tracing::info!(
                dropped_items = paths.len(),
                smart_exclude,
                "starting Ag-Sync upload from Drag & Drop"
            );
            set_overlay_menu_open(hwnd, true, Some(OverlayView::Files));
            let _ = file_tx.send(FileSyncCommand::PushPaths {
                paths,
                smart_exclude,
                place_in_clipboard: false,
                clipboard_limits: false,
                from_drop: true,
            });
        }
    }

    fn spawn_file_or_folder_picker(hwnd: HWND, pick_folder: bool) {
        let ctx = with_state(hwnd, |state| {
            if state
                .dialog_open
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return None;
            }
            Some((
                state.file_sync_tx.clone(),
                Arc::clone(&state.smart_exclude),
                Arc::clone(&state.dialog_open),
            ))
        })
        .flatten();

        let Some((file_tx, smart_exclude_flag, dialog_open_flag)) = ctx else {
            return;
        };

        let _ = std::thread::Builder::new()
            .name("velox-picker-dispatch".to_owned())
            .spawn(move || {
                let paths = if pick_folder {
                    pick_folder_to_send(HWND::default())
                        .map(|p| vec![p])
                        .unwrap_or_default()
                } else {
                    pick_files_to_send(HWND::default())
                };
                dialog_open_flag.store(false, Ordering::Release);
                if !paths.is_empty() {
                    let smart_exclude = smart_exclude_flag.load(Ordering::Acquire);
                    let _ = file_tx.send(FileSyncCommand::PushPaths {
                        paths,
                        smart_exclude,
                        place_in_clipboard: false,
                        clipboard_limits: false,
                        from_drop: false,
                    });
                }
            });
    }

    fn toggle_relative_mouse(hwnd: HWND) {
        let toggled = with_state_mut(hwnd, |state| {
            if state.host_platform != PlatformKind::Windows {
                return None;
            }
            let _ = release_remote_modifiers_only(state);
            state.relative_mouse_requested = !state.relative_mouse_requested;
            Some(state.relative_mouse_requested)
        })
        .flatten();

        if let Some(enabled) = toggled {
            tracing::info!(
                relative_mouse = enabled,
                "toggled Relative Mouse (3D/FPS Raw Input)"
            );
            sync_relative_mouse(hwnd);
            sync_overlay(hwnd);
        }
    }

    fn switch_to_display(hwnd: HWND, display_index: u8) {
        let switched = with_state_mut(hwnd, |state| {
            let _ = release_remote_modifiers_only(state);
            match state.session.current().switch_display(display_index) {
                Ok(()) => {
                    state
                        .shared
                        .active_display
                        .store(display_index, Ordering::Release);
                    true
                }
                Err(err) => {
                    tracing::warn!(
                        display_index,
                        error = %err,
                        "failed to send SwitchDisplay control message"
                    );
                    false
                }
            }
        })
        .unwrap_or(false);

        if switched {
            tracing::info!(display_index, "requested remote monitor switch");
            sync_overlay(hwnd);
        }
    }

    fn cycle_display(hwnd: HWND) {
        let next_idx = with_state_mut(hwnd, |state| {
            let _ = release_remote_modifiers_only(state);
            let active = state.shared.active_display.load(Ordering::Acquire);
            let displays = state.shared.displays.lock().ok().map(|g| g.clone());
            if let Some(list) = displays {
                if list.len() >= 2 {
                    let pos = list.iter().position(|d| d.index == active).unwrap_or(0);
                    return Some(list[(pos + 1) % list.len()].index);
                }
            }
            let count = state.shared.display_count.load(Ordering::Acquire);
            if count >= 2 {
                Some((active.wrapping_add(1)) % count)
            } else {
                None
            }
        })
        .flatten();

        if let Some(idx) = next_idx {
            switch_to_display(hwnd, idx);
        } else {
            tracing::debug!("Ctrl+Shift+D ignored: remote host reports a single display");
        }
    }

    fn apply_resolution_choice(hwnd: HWND, choice: OverlayResolutionChoice) {
        let applied = with_state_mut(hwnd, |state| {
            let mode = match choice {
                OverlayResolutionChoice::KeepHost => ResolutionRequestMode::KeepHost,
                OverlayResolutionChoice::MatchClient => {
                    let w = if state.screen_w > 0 {
                        state.screen_w.clamp(640, 7680) as u16
                    } else {
                        1920
                    };
                    let h = if state.screen_h > 0 {
                        state.screen_h.clamp(480, 4320) as u16
                    } else {
                        1080
                    };
                    ResolutionRequestMode::MatchClient {
                        width: w,
                        height: h,
                    }
                }
                OverlayResolutionChoice::Fixed1080p => ResolutionRequestMode::Fixed {
                    width: 1920,
                    height: 1080,
                },
            };
            match state.session.current().request_resolution_mode(mode) {
                Ok(()) => {
                    state.resolution_choice = choice;
                    Some(mode)
                }
                Err(err) => {
                    tracing::warn!(
                        mode = ?mode,
                        error = %err,
                        "failed to request host resolution mode"
                    );
                    None
                }
            }
        })
        .flatten();

        if let Some(mode) = applied {
            tracing::info!(mode = ?mode, "requested host resolution mode");
            sync_overlay(hwnd);
        }
    }

    fn toggle_vsync(hwnd: HWND) {
        let toggled = with_state_mut(hwnd, |state| {
            state.vsync_enabled = !state.vsync_enabled;
            let enabled = state.vsync_enabled;
            if let Some(ref mut d3d11) = state.d3d11 {
                d3d11.set_vsync(enabled);
            }
            enabled
        });
        if let Some(enabled) = toggled {
            tracing::info!(vsync = enabled, "toggled D3D11 VSync presentation");
            sync_overlay(hwnd);
        }
    }

    fn toggle_audio_mute(hwnd: HWND) {
        let toggled = with_state_mut(hwnd, |state| {
            state.audio_muted = !state.audio_muted;
            let muted = state.audio_muted;
            if let Some(ref flag) = state.audio_mute_flag {
                flag.store(muted, Ordering::Relaxed);
            }
            if let Err(err) = state.session.current().set_audio_mute(muted) {
                tracing::warn!(muted, error = %err, "failed to send SetAudioMute to host");
            }
            muted
        });
        if let Some(muted) = toggled {
            tracing::info!(audio_muted = muted, "toggled local + remote audio mute");
            sync_overlay(hwnd);
        }
    }

    fn toggle_microphone(hwnd: HWND) {
        let toggled = with_state(hwnd, |state| {
            let binding = state.shared.mic_control.lock().ok().and_then(|g| g.clone());
            let Some((flag, wake)) = binding else {
                state
                    .shared
                    .set_toast(crate::i18n::tr("Microfono non disponibile"));
                return None;
            };
            let next = !flag.load(Ordering::Acquire);
            flag.store(next, Ordering::Release);
            Some((next, wake))
        })
        .flatten();
        if let Some((enabled, wake)) = toggled {
            wake();
            tracing::info!(mic_enabled = enabled, "toggled client microphone capture");
        }
        sync_overlay(hwnd);
    }

    fn toggle_privacy_mode(hwnd: HWND) {
        let toggled = with_state_mut(hwnd, |state| {
            if state.host_platform != PlatformKind::Windows {
                return None;
            }
            state.privacy_mode_enabled = !state.privacy_mode_enabled;
            let enabled = state.privacy_mode_enabled;
            state
                .shared
                .privacy_mode_active
                .store(enabled, Ordering::Release);
            let _ = state
                .file_sync_tx
                .send(FileSyncCommand::SetPrivacyMode(enabled));
            Some(enabled)
        })
        .flatten();
        if let Some(enabled) = toggled {
            tracing::info!(privacy_mode = enabled, "toggled Windows host privacy mode");
            sync_overlay(hwnd);
        }
    }

    fn toggle_chroma_444(hwnd: HWND) {
        let toggled = with_state_mut(hwnd, |state| {
            let next = match state.chroma_mode {
                ChromaMode::Standard420 => ChromaMode::Sharp444,
                ChromaMode::Sharp444 => ChromaMode::Standard420,
            };
            state.chroma_mode = next;
            state
                .shared
                .chroma_444
                .store(next == ChromaMode::Sharp444, Ordering::Release);
            let _ = state
                .file_sync_tx
                .send(FileSyncCommand::SetChromaMode(next));
            if let Ok(mut pending) = state.shared.latest_title.lock() {
                *pending = None;
            }
            let title = format_title_from_state(state);
            (next, title)
        });
        if let Some((mode, title)) = toggled {
            tracing::info!(chroma_mode = ?mode, "toggled live chroma subsampling mode");
            let wide = to_wide_nul(&title);
            let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
            sync_overlay(hwnd);
        }
    }

    /// Applies a live quality profile switch (`Ctrl+Alt+1`/`2`/`3`, `WM_APP_SET_PROFILE`, or
    /// Overlay pill click), releases remote modifiers held prior to the local hotkey, and
    /// immediately updates both the HUD titlebar and Overlay Menu.
    fn apply_quality_profile(hwnd: HWND, profile: QualityProfile) {
        let updated = with_state_mut(hwnd, |state| {
            let _ = release_remote_modifiers_only(state);
            match state.session.current().set_quality_profile(profile) {
                Ok(target_kbps) => {
                    state
                        .shared
                        .active_profile
                        .store(quality_profile_to_wparam(profile), Ordering::Release);
                    if let Ok(mut pending) = state.shared.latest_title.lock() {
                        *pending = None;
                    }
                    let title = format_title_from_state(state);
                    Some((target_kbps, title))
                }
                Err(err) => {
                    tracing::warn!(
                        profile = ?profile,
                        error = %err,
                        "failed to switch live quality profile"
                    );
                    None
                }
            }
        })
        .flatten();

        if let Some((target_kbps, title)) = updated {
            tracing::info!(
                profile = ?profile,
                target_kbps,
                "switched live quality profile"
            );
            let wide = to_wide_nul(&title);
            let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
            sync_overlay(hwnd);
        }
    }

    fn handle_overlay_action(hwnd: HWND, action: OverlayAction) {
        match action {
            OverlayAction::ToggleMenu => toggle_overlay_menu(hwnd),
            OverlayAction::CloseMenu => set_overlay_menu_open(hwnd, false, None),
            OverlayAction::SetProfile(profile) => apply_quality_profile(hwnd, profile),
            OverlayAction::SwitchDisplay(idx) => switch_to_display(hwnd, idx),
            OverlayAction::SetResolution(choice) => apply_resolution_choice(hwnd, choice),
            OverlayAction::ToggleVsync => toggle_vsync(hwnd),
            OverlayAction::ToggleRelativeMouse => toggle_relative_mouse(hwnd),
            OverlayAction::ToggleImmersiveKeys => toggle_system_key_grab(hwnd),
            OverlayAction::ToggleAudioMute => toggle_audio_mute(hwnd),
            OverlayAction::ToggleMicrophone => toggle_microphone(hwnd),
            OverlayAction::ToggleChroma444 => toggle_chroma_444(hwnd),
            OverlayAction::ToggleLaserMode => toggle_laser_mode(hwnd),
            OverlayAction::CancelReconnect => cancel_reconnect_and_close(hwnd),
            OverlayAction::RevealToolbar => {
                let revealed = with_state_mut(hwnd, |state| {
                    if !state.relative_mouse_captured && !state.toolbar_revealed {
                        state.toolbar_revealed = true;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if revealed {
                    sync_overlay(hwnd);
                }
                sync_toolbar_autohide_timer(hwnd, true);
            }
            OverlayAction::TogglePrivacyMode => toggle_privacy_mode(hwnd),
            OverlayAction::ToggleFullscreen => {
                toggle_fullscreen(hwnd);
                refresh_toolbar_hovered_from_cursor(hwnd);
                sync_toolbar_autohide_timer(hwnd, true);
            }
            OverlayAction::SendCtrlAltDel => {
                let _ = unsafe {
                    PostMessageW(hwnd, WM_APP_SEND_CTRL_ALT_DEL, WPARAM(0), LPARAM(0))
                };
            }
            OverlayAction::Disconnect => {
                let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            OverlayAction::OpenFilesView => {
                set_overlay_menu_open(hwnd, true, Some(OverlayView::Files));
            }
            OverlayAction::BackToMainView => {
                set_overlay_menu_open(hwnd, true, Some(OverlayView::Main));
            }
            OverlayAction::SendFiles => spawn_file_or_folder_picker(hwnd, false),
            OverlayAction::SendFolder => spawn_file_or_folder_picker(hwnd, true),
            OverlayAction::ToggleSmartExclude => {
                let _ = with_state(hwnd, |state| {
                    let prev = state.smart_exclude.load(Ordering::Acquire);
                    state.smart_exclude.store(!prev, Ordering::Release);
                });
                sync_overlay(hwnd);
            }
            OverlayAction::CancelTransfer => {
                let _ = with_state(hwnd, |state| {
                    let _ = state
                        .file_sync_tx
                        .send(FileSyncCommand::CancelActiveTransfer);
                });
            }
            OverlayAction::OpenReceivedFolder => {
                let dir = default_client_receive_dir();
                let _ = std::thread::Builder::new()
                    .name("velox-open-received".to_owned())
                    .spawn(move || open_folder_in_explorer(&dir));
            }
            OverlayAction::BrowseRemoteRoot => {
                let _ = with_state(hwnd, |state| {
                    if let Ok(mut listing) = state.shared.remote_dir.lock() {
                        listing.scroll_offset = 0;
                    }
                    let _ = state.file_sync_tx.send(FileSyncCommand::ListRemoteDir {
                        path: String::new(),
                    });
                });
            }
            OverlayAction::BrowseRemoteParent => {
                let _ = with_state(hwnd, |state| {
                    let next_path = state.shared.remote_dir.lock().ok().and_then(|listing| {
                        if let Some(ref parent) = listing.parent_path {
                            Some(parent.clone())
                        } else if !listing.current_path.is_empty() {
                            Some(String::new())
                        } else {
                            None
                        }
                    });
                    if let Some(path) = next_path {
                        let _ = state
                            .file_sync_tx
                            .send(FileSyncCommand::ListRemoteDir { path });
                    }
                });
            }
            OverlayAction::BrowseScrollUp => {
                let changed = with_state(hwnd, |state| {
                    if let Ok(mut listing) = state.shared.remote_dir.lock() {
                        let prev = listing.scroll_offset;
                        listing.scroll_offset = prev.saturating_sub(1);
                        listing.scroll_offset != prev
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if changed {
                    sync_overlay(hwnd);
                }
            }
            OverlayAction::BrowseScrollDown => {
                let changed = with_state(hwnd, |state| {
                    if let Ok(mut listing) = state.shared.remote_dir.lock() {
                        let max_scroll = listing
                            .entries
                            .len()
                            .saturating_sub(REMOTE_LIST_VISIBLE_ROWS);
                        let prev = listing.scroll_offset;
                        listing.scroll_offset = (prev + 1).min(max_scroll);
                        listing.scroll_offset != prev
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if changed {
                    sync_overlay(hwnd);
                }
            }
            OverlayAction::BrowseOpenEntry(idx) => {
                let _ = with_state(hwnd, |state| {
                    let target = state.shared.remote_dir.lock().ok().and_then(|listing| {
                        listing
                            .entries
                            .get(usize::from(idx))
                            .filter(|e| e.is_dir)
                            .map(|e| e.full_path.clone())
                    });
                    if let Some(path) = target {
                        let _ = state
                            .file_sync_tx
                            .send(FileSyncCommand::ListRemoteDir { path });
                    }
                });
            }
            OverlayAction::PullRemoteEntry(idx) => {
                let _ = with_state(hwnd, |state| {
                    let target = state.shared.remote_dir.lock().ok().and_then(|listing| {
                        listing
                            .entries
                            .get(usize::from(idx))
                            .map(|e| e.full_path.clone())
                    });
                    if let Some(remote_path) = target {
                        let smart_exclude = state.smart_exclude.load(Ordering::Acquire);
                        let _ = state.file_sync_tx.send(FileSyncCommand::PullRemotePath {
                            remote_path,
                            smart_exclude,
                        });
                    }
                });
            }
            OverlayAction::OpenClipboardView => {
                set_overlay_menu_open(hwnd, true, Some(OverlayView::Clipboard));
            }
            OverlayAction::ClearClipboardHistory => {
                let cleared = with_state(hwnd, |state| {
                    let had = state.shared.clear_clipboard_history();
                    if had {
                        state
                            .shared
                            .set_toast(crate::i18n::tr("Cronologia appunti svuotata"));
                    }
                    had
                })
                .unwrap_or(false);
                if cleared {
                    sync_overlay(hwnd);
                }
            }
            OverlayAction::ClipboardScrollUp => {
                let changed = with_state(hwnd, |state| {
                    let prev = state
                        .shared
                        .clipboard_scroll_offset
                        .load(Ordering::Acquire);
                    let next = prev.saturating_sub(1);
                    if next != prev {
                        state
                            .shared
                            .clipboard_scroll_offset
                            .store(next, Ordering::Release);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if changed {
                    sync_overlay(hwnd);
                }
            }
            OverlayAction::ClipboardScrollDown => {
                let changed = with_state(hwnd, |state| {
                    let len = state
                        .shared
                        .clipboard_history
                        .lock()
                        .map(|h| h.len())
                        .unwrap_or(0);
                    let max_scroll = len.saturating_sub(CLIPBOARD_LIST_VISIBLE_ROWS);
                    let prev = state
                        .shared
                        .clipboard_scroll_offset
                        .load(Ordering::Acquire);
                    let next = (prev + 1).min(max_scroll);
                    if next != prev {
                        state
                            .shared
                            .clipboard_scroll_offset
                            .store(next, Ordering::Release);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if changed {
                    sync_overlay(hwnd);
                }
            }
            OverlayAction::SendHistoryClip(id) => {
                let ctx = with_state_mut(hwnd, |state| {
                    let text = state
                        .shared
                        .clipboard_history
                        .lock()
                        .ok()
                        .and_then(|hist| hist.get_by_id(id).map(|e| e.text.clone()))?;
                    let clipboard = state.clipboard.take();
                    Some((
                        text,
                        state.capabilities.supports_clipboard,
                        state.session.current(),
                        state.file_sync_tx.clone(),
                        Arc::clone(&state.shared),
                        clipboard,
                    ))
                })
                .flatten();

                if let Some((
                    text,
                    supports_clipboard,
                    session,
                    file_sync_tx,
                    shared,
                    mut clipboard_opt,
                )) = ctx
                {
                    if !supports_clipboard {
                        if let Some(cb) = clipboard_opt.take() {
                            let _ = with_state_mut(hwnd, |state| {
                                if state.clipboard.is_none() {
                                    state.clipboard = Some(cb);
                                }
                            });
                        }
                        shared.set_toast(crate::i18n::tr("Appunti remoti non supportati"));
                        sync_overlay(hwnd);
                    } else {
                        let hash = velox_core::audio::clipboard_hash(&text);
                        let payload = velox_core::protocol::ClipboardPayload::Text {
                            hash,
                            content: text.clone(),
                        };
                        let send_res = payload
                            .validate()
                            .map_err(|err| err.to_string())
                            .and_then(|()| {
                                session.send_clipboard(payload).map_err(|err| err.to_string())
                            });

                        if let Some(mut cb) = clipboard_opt.take() {
                            if send_res.is_ok() {
                                let prepared = PreparedRemoteClipboard::Text {
                                    hash,
                                    content: text.clone(),
                                };
                                let _ = cb.apply_prepared_remote(&prepared);
                            }
                            let _ = with_state_mut(hwnd, |state| {
                                if state.clipboard.is_none() {
                                    state.clipboard = Some(cb);
                                }
                            });
                        }

                        match send_res {
                            Ok(()) => {
                                if let Some(v2) = build_aether_clipboard_payload(
                                    &text,
                                    &local_client_device_name(),
                                    now_unix_ms(),
                                ) {
                                    let _ = file_sync_tx.send(FileSyncCommand::SendClipboardV2(v2));
                                }
                                let _ = shared.record_clipboard_history(&text, false);
                                shared.set_toast(crate::i18n::tr("Appunto inviato al PC"));
                            }
                            Err(err) => {
                                tracing::warn!(
                                    error = %err,
                                    "failed to send clipboard history entry to remote PC"
                                );
                                shared.set_toast(crate::i18n::tr("Errore invio appunto"));
                            }
                        }
                        sync_overlay(hwnd);
                    }
                }
            }
            OverlayAction::OpenHistoryUrl(id) => {
                let ctx = with_state(hwnd, |state| {
                    if state.host_platform == PlatformKind::Android {
                        return None;
                    }
                    let text = state
                        .shared
                        .clipboard_history
                        .lock()
                        .ok()
                        .and_then(|hist| hist.get_by_id(id).map(|e| e.text.clone()))?;
                    Some((text, state.session.current(), Arc::clone(&state.shared)))
                })
                .flatten();

                if let Some((text, session, shared)) = ctx {
                    match velox_core::protocol::validate_safe_http_url(&text) {
                        Ok(clean_url) => match session.send_open_url(clean_url) {
                            Ok(()) => {
                                shared.set_toast(crate::i18n::tr("Link aperto sul PC"));
                            }
                            Err(err) => {
                                tracing::warn!(
                                    error = %err,
                                    "failed to send OpenUrl command to remote PC"
                                );
                                shared.set_toast(crate::i18n::tr("Impossibile aprire link sul PC"));
                            }
                        },
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "blocked unsafe URL from clipboard history"
                            );
                            shared.set_toast(crate::i18n::tr("URL non sicuro bloccato"));
                        }
                    }
                    sync_overlay(hwnd);
                }
            }
        }
    }

    fn handle_raw_mouse_input(hwnd: HWND, lparam: LPARAM) {
        let should_process = with_state(hwnd, |state| state.relative_mouse_captured).unwrap_or(false);
        if !should_process {
            return;
        }
        let hraw = HRAWINPUT(lparam.0 as *mut c_void);
        let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
        let mut stack_buf = [0u8; 128];
        let mut size = stack_buf.len() as u32;
        let mut heap_buf: Vec<u8> = Vec::new();

        // SAFETY: `stack_buf` is 128 bytes (larger than `sizeof(RAWINPUT)` on x86/x64).
        let read = unsafe {
            GetRawInputData(
                hraw,
                RID_INPUT,
                Some(stack_buf.as_mut_ptr().cast::<c_void>()),
                &mut size,
                header_size,
            )
        };
        let bytes: &[u8] = if read != u32::MAX && (read as usize) >= std::mem::size_of::<RAWINPUTHEADER>() {
            &stack_buf[..read as usize]
        } else {
            let mut needed = 0u32;
            let probe = unsafe { GetRawInputData(hraw, RID_INPUT, None, &mut needed, header_size) };
            if probe != 0 || (needed as usize) < std::mem::size_of::<RAWINPUT>() || needed > 4096 {
                return;
            }
            heap_buf.resize(needed as usize, 0);
            let mut out_size = needed;
            let got = unsafe {
                GetRawInputData(
                    hraw,
                    RID_INPUT,
                    Some(heap_buf.as_mut_ptr().cast::<c_void>()),
                    &mut out_size,
                    header_size,
                )
            };
            if got == u32::MAX || (got as usize) < std::mem::size_of::<RAWINPUT>() {
                return;
            }
            &heap_buf[..got as usize]
        };

        if bytes.len() < std::mem::size_of::<RAWINPUT>() {
            return;
        }
        // SAFETY: `bytes.len() >= sizeof(RAWINPUT)`; `read_unaligned` avoids alignment UB.
        let raw: RAWINPUT = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<RAWINPUT>()) };
        if raw.header.dwType != RIM_TYPEMOUSE.0 {
            return;
        }
        // SAFETY: `dwType == RIM_TYPEMOUSE` selects the `mouse` union field.
        let mouse = unsafe { raw.data.mouse };
        if (mouse.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0) != 0 {
            return;
        }
        let dx = mouse
            .lLastX
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let dy = mouse
            .lLastY
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        if dx != 0 || dy != 0 {
            let _ = with_state(hwnd, |state| {
                let _ = state
                    .session
                    .current()
                    .send_input(InputEvent::MouseMoveRel { dx, dy });
            });
        }
    }

    /// Borrows `WindowState` immutably from `GWLP_USERDATA` for the duration of `f`.
    #[inline]
    fn with_state<R>(hwnd: HWND, f: impl FnOnce(&WindowState) -> R) -> Option<R> {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<WindowState>;
        if ptr.is_null() {
            return None;
        }
        let cell: &RefCell<WindowState> = unsafe { &*ptr };
        cell.try_borrow().ok().map(|guard| f(&guard))
    }

    /// Borrows `WindowState` mutably from `GWLP_USERDATA` for the duration of `f`.
    #[inline]
    fn with_state_mut<R>(hwnd: HWND, f: impl FnOnce(&mut WindowState) -> R) -> Option<R> {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<WindowState>;
        if ptr.is_null() {
            return None;
        }
        let cell: &RefCell<WindowState> = unsafe { &*ptr };
        cell.try_borrow_mut().ok().map(|mut guard| f(&mut guard))
    }

    const D3D11_MAX_RECOVERY_RETRIES: u8 = 5;
    const D3D11_RETRY_BACKOFF: std::time::Duration = std::time::Duration::from_secs(1);

    enum D3d11Acquire {
        InUse,
        Unavailable,
        Ready {
            renderer: Option<VideoRenderer>,
            preferred_engine: velox_core::settings::GraphicsEngine,
            frame: Option<Rc<DecodedFrame>>,
            video_rect: VideoRect,
            cw: i32,
            ch: i32,
            vsync: bool,
            shared: Arc<SharedWindowState>,
        },
    }

    /// Presents the current frame via DirectX 11/12 without holding a `RefCell<WindowState>`
    /// borrow across DXGI/D3D calls.
    fn present_with_d3d11(hwnd: HWND) -> bool {
        let acquired = with_state_mut(hwnd, |state| {
            if state.d3d11_in_use {
                return D3d11Acquire::InUse;
            }
            if let Some(renderer) = state.d3d11.take() {
                state.d3d11_in_use = true;
                return D3d11Acquire::Ready {
                    renderer: Some(renderer),
                    preferred_engine: state.preferred_graphics_engine,
                    frame: state.current_frame.clone(),
                    video_rect: state.video_rect,
                    cw: state.client_w,
                    ch: state.client_h,
                    vsync: state.vsync_enabled,
                    shared: Arc::clone(&state.shared),
                };
            }
            if state.client_w > 0
                && state.client_h > 0
                && state.d3d11_retry_attempts < D3D11_MAX_RECOVERY_RETRIES
                && state
                    .d3d11_retry_after
                    .is_some_and(|at| std::time::Instant::now() >= at)
            {
                state.d3d11_in_use = true;
                state.d3d11_retry_after = None;
                state.d3d11_retry_attempts = state.d3d11_retry_attempts.saturating_add(1);
                return D3d11Acquire::Ready {
                    renderer: None,
                    preferred_engine: state.preferred_graphics_engine,
                    frame: state.current_frame.clone(),
                    video_rect: state.video_rect,
                    cw: state.client_w,
                    ch: state.client_h,
                    vsync: state.vsync_enabled,
                    shared: Arc::clone(&state.shared),
                };
            }
            D3d11Acquire::Unavailable
        })
        .unwrap_or(D3d11Acquire::Unavailable);

        let (renderer_opt, preferred_engine, frame, video_rect, cw, ch, vsync, shared) = match acquired {
            D3d11Acquire::InUse => return true,
            D3d11Acquire::Unavailable => return false,
            D3d11Acquire::Ready {
                renderer,
                preferred_engine,
                frame,
                video_rect,
                cw,
                ch,
                vsync,
                shared,
            } => (renderer, preferred_engine, frame, video_rect, cw, ch, vsync, shared),
        };

        if cw <= 0 || ch <= 0 {
            let _ = with_state_mut(hwnd, |state| {
                if state.d3d11.is_none() {
                    state.d3d11 = renderer_opt;
                }
                state.d3d11_in_use = false;
            });
            return true;
        }

        let mut failed_engine = preferred_engine;
        let mut had_runtime_failure = false;
        if let Some(mut renderer) = renderer_opt {
            failed_engine = renderer.engine();
            renderer.set_vsync(vsync);
            // Guard against cross-device textures still in flight after a TDR device recovery:
            // discard any zero-copy frame belonging to an older `ID3D11Device` generation before
            // passing it to `renderer.render(...)`.
            let current_gen = shared.current_d3d11_generation();
            let safe_frame = frame.as_deref().filter(|f| match f {
                DecodedFrame::D3d11Nv12 {
                    device_generation, ..
                } => *device_generation == current_gen,
                DecodedFrame::CpuNv12(_) => true,
            });
            match renderer.render(safe_frame, video_rect, cw as u32, ch as u32) {
                Ok(()) => {
                    let rendered_video = safe_frame.is_some();
                    let _ = with_state_mut(hwnd, |state| {
                        if state.d3d11.is_none() {
                            state.d3d11 = Some(renderer);
                        }
                        if rendered_video {
                            state.d3d11_retry_attempts = 0;
                        }
                        state.d3d11_retry_after = None;
                        state.d3d11_in_use = false;
                    });
                    return true;
                }
                Err(err) => {
                    had_runtime_failure = true;
                    tracing::warn!(
                        engine = ?failed_engine,
                        error = %err,
                        "Hardware video presentation failed; attempting device recovery"
                    );
                    drop(renderer);
                }
            }
        }

        // Do not recreate if `WM_DESTROY` detached state while rendering.
        if with_state(hwnd, |_| ()).is_none() {
            return true;
        }

        // If DirectX 12 failed at runtime (e.g. driver interop error or TDR), step down to
        // DirectX 11 for recovery so we can never enter an infinite DX12 black-screen recreate loop.
        let recovery_engine = if had_runtime_failure
            && failed_engine == velox_core::settings::GraphicsEngine::DirectX12
        {
            tracing::warn!(
                "DirectX 12 runtime failure detected; degrading viewer recovery to DirectX 11"
            );
            let _ = with_state_mut(hwnd, |state| {
                state.preferred_graphics_engine =
                    velox_core::settings::GraphicsEngine::DirectX11;
            });
            velox_core::settings::GraphicsEngine::DirectX11
        } else {
            preferred_engine
        };

        match VideoRenderer::new(recovery_engine, hwnd, cw as u32, ch as u32) {
            Ok(mut recovered) => {
                recovered.set_vsync(vsync);
                let active_engine = recovered.engine();
                shared.dx12_active.store(
                    active_engine == velox_core::settings::GraphicsEngine::DirectX12,
                    Ordering::Relaxed,
                );
                // Publish the fresh device immediately so the zero-copy decoder re-binds cleanly.
                shared.publish_d3d11_device(Some(recovered.d3d11_device().clone()));
                // Drop any old zero-copy texture tied to the lost D3D11 device before presenting.
                let safe_frame = frame.as_deref().filter(|f| !f.is_zero_copy());
                match recovered.render(safe_frame, video_rect, cw as u32, ch as u32) {
                    Ok(()) => {
                        tracing::info!(
                            engine = ?active_engine,
                            "Hardware video renderer recovered cleanly"
                        );
                        let rendered_video = safe_frame.is_some();
                        let _ = with_state_mut(hwnd, |state| {
                            if state.d3d11.is_none() {
                                state.d3d11 = Some(recovered);
                            }
                            if state
                                .current_frame
                                .as_deref()
                                .is_some_and(DecodedFrame::is_zero_copy)
                            {
                                state.current_frame = None;
                            }
                            if rendered_video {
                                state.d3d11_retry_attempts = 0;
                            }
                            state.d3d11_retry_after = None;
                            state.d3d11_in_use = false;
                        });
                        true
                    }
                    Err(retry_err) => {
                        drop(recovered);
                        shared.dx12_active.store(false, Ordering::Relaxed);
                        shared.publish_d3d11_device(None);
                        tracing::warn!(
                            engine = ?active_engine,
                            error = %retry_err,
                            "Post-recovery hardware render failed; using temporary GDI fallback"
                        );
                        let _ = with_state_mut(hwnd, |state| {
                            if state.d3d11_retry_attempts < D3D11_MAX_RECOVERY_RETRIES {
                                state.d3d11_retry_after =
                                    Some(std::time::Instant::now() + D3D11_RETRY_BACKOFF);
                            }
                            state.d3d11_in_use = false;
                        });
                        false
                    }
                }
            }
            Err(recreate_err) => {
                shared.dx12_active.store(false, Ordering::Relaxed);
                shared.publish_d3d11_device(None);
                tracing::warn!(
                    engine = ?recovery_engine,
                    error = %recreate_err,
                    "Hardware renderer recovery failed; using temporary GDI fallback"
                );
                let _ = with_state_mut(hwnd, |state| {
                    if state.d3d11_retry_attempts < D3D11_MAX_RECOVERY_RETRIES {
                        state.d3d11_retry_after =
                            Some(std::time::Instant::now() + D3D11_RETRY_BACKOFF);
                    }
                    state.d3d11_in_use = false;
                });
                false
            }
        }
    }

    /// Toggles borderless fullscreen (`F11` or Overlay button) without holding any
    /// `RefCell<WindowState>` borrow across Win32 calls.
    fn toggle_fullscreen(hwnd: HWND) {
        let Some(is_fullscreen) = with_state(hwnd, |state| state.is_fullscreen) else {
            return;
        };

        if !is_fullscreen {
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if unsafe { GetWindowPlacement(hwnd, &mut placement) }.is_err() {
                return;
            }
            let style = WINDOW_STYLE(unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32);
            let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY) };
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(monitor, &mut mi) }.0 == 0 {
                return;
            }

            let committed = with_state_mut(hwnd, |state| {
                if state.is_fullscreen {
                    return false;
                }
                state.saved_placement = placement;
                state.saved_style = style;
                state.is_fullscreen = true;
                true
            })
            .unwrap_or(false);
            if !committed {
                return;
            }

            let borderless = (style & !WS_OVERLAPPEDWINDOW) | WS_POPUP | WS_VISIBLE;
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_STYLE, borderless.0 as isize);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcMonitor.right - mi.rcMonitor.left,
                    mi.rcMonitor.bottom - mi.rcMonitor.top,
                    SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                );
            }
        } else {
            let Some((saved_style, saved_placement)) = with_state_mut(hwnd, |state| {
                if !state.is_fullscreen {
                    return None;
                }
                state.is_fullscreen = false;
                Some((state.saved_style, state.saved_placement))
            })
            .flatten() else {
                return;
            };

            unsafe {
                SetWindowLongPtrW(hwnd, GWL_STYLE, saved_style.0 as isize);
                let _ = SetWindowPlacement(hwnd, &saved_placement);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE
                        | SWP_NOSIZE
                        | SWP_NOZORDER
                        | SWP_NOOWNERZORDER
                        | SWP_FRAMECHANGED,
                );
            }
        }

        sync_relative_mouse(hwnd);
        sync_overlay(hwnd);
    }

    #[derive(Clone, Copy)]
    struct KeyModifiers {
        ctrl: bool,
        alt: bool,
        right_alt: bool,
        shift: bool,
    }

    impl WindowState {
        fn recompute_video_rect(&mut self) {
            self.video_rect = compute_letterbox_rect(
                self.client_w,
                self.client_h,
                self.video_w,
                self.video_h,
            );
        }

        fn send_events(&self, events: Vec<InputEvent>) {
            let sess = self.session.current();
            for ev in events {
                let _ = sess.send_input(ev);
            }
        }

        fn handle_key(
            &mut self,
            wparam: WPARAM,
            lparam: LPARAM,
            pressed: bool,
            mods: KeyModifiers,
        ) -> KeyAction {
            let vk = (wparam.0 & 0xFFFF) as u16;
            let scan_code = ((lparam.0 >> 16) & 0xFF) as u16;
            let extended = ((lparam.0 >> 24) & 1) != 0;
            let is_repeat = ((lparam.0 >> 30) & 1) != 0;
            let ctrl_down = mods.ctrl;
            let alt_down = mods.alt;
            let right_alt_down = mods.right_alt;
            let shift_down = mods.shift;

            // Escape during auto-reconnect immediately cancels reconnection and closes cleanly.
            if self.shared.is_reconnecting() && vk == VK_ESCAPE.0 {
                return if pressed && !is_repeat {
                    KeyAction::CancelReconnect
                } else {
                    KeyAction::Handled
                };
            }

            // Escape closes the open Overlay Menu cleanly without leaking to remote desktop.
            if self.overlay_menu_open && vk == VK_ESCAPE.0 {
                return if pressed && !is_repeat {
                    KeyAction::CloseOverlay
                } else {
                    KeyAction::Handled
                };
            }

            // Local viewer hotkeys (also work when immersive system-key grab is disabled or on Android).
            if ctrl_down && alt_down && shift_down && vk == VK_Q.0 {
                return if pressed && !is_repeat {
                    KeyAction::CloseViewer
                } else {
                    KeyAction::Handled
                };
            }
            if self.host_platform == PlatformKind::Windows
                && ctrl_down
                && alt_down
                && shift_down
                && vk == VK_G.0
            {
                return if pressed && !is_repeat {
                    KeyAction::ToggleSystemKeyGrab
                } else {
                    KeyAction::Handled
                };
            }
            if ctrl_down && shift_down && !alt_down {
                match vk {
                    VK_M_CODE => {
                        return if pressed && !is_repeat {
                            KeyAction::ToggleOverlay
                        } else {
                            KeyAction::Handled
                        };
                    }
                    VK_F_CODE => {
                        return if pressed && !is_repeat {
                            KeyAction::ToggleFilesOverlay
                        } else {
                            KeyAction::Handled
                        };
                    }
                    VK_D_CODE => {
                        return if pressed && !is_repeat {
                            KeyAction::CycleDisplay
                        } else {
                            KeyAction::Handled
                        };
                    }
                    VK_R_CODE if self.host_platform == PlatformKind::Windows => {
                        return if pressed && !is_repeat {
                            KeyAction::ToggleRelativeMouse
                        } else {
                            KeyAction::Handled
                        };
                    }
                    VK_I_CODE if self.host_platform == PlatformKind::Windows => {
                        return if pressed && !is_repeat {
                            KeyAction::ToggleSystemKeyGrab
                        } else {
                            KeyAction::Handled
                        };
                    }
                    VK_L_CODE => {
                        return if pressed && !is_repeat {
                            KeyAction::ToggleLaserMode
                        } else {
                            KeyAction::Handled
                        };
                    }
                    _ => {}
                }
            }
            if self.host_platform == PlatformKind::Windows && ctrl_down && alt_down && vk == VK_END.0
            {
                return if pressed && !is_repeat {
                    KeyAction::SendCtrlAltDel
                } else {
                    KeyAction::Handled
                };
            }
            if ctrl_down && alt_down && !right_alt_down && !shift_down {
                let target_profile = match vk {
                    VK_1_CODE => Some(QualityProfile::CellularLow),
                    VK_2_CODE => Some(QualityProfile::Auto),
                    VK_3_CODE => Some(QualityProfile::LanUltra),
                    VK_4_CODE => Some(QualityProfile::Ultra120),
                    _ => None,
                };
                if let Some(profile) = target_profile {
                    return if pressed && !is_repeat {
                        KeyAction::SetQualityProfile(profile)
                    } else {
                        KeyAction::Handled
                    };
                }
            }

            // Allow standard local Alt+F4 window close only when remote system-key grab is off.
            if vk == VK_F4.0
                && alt_down
                && !(self.host_platform == PlatformKind::Windows && self.system_key_grab_enabled)
            {
                return KeyAction::PassToDefWindowProc;
            }

            // Existing local viewer hotkeys (F11 fullscreen, Ctrl+Alt+K keyframe IDR).
            if pressed && !is_repeat && vk == VK_F11.0 {
                return KeyAction::ToggleFullscreen;
            }
            if pressed && !is_repeat && vk == VK_K.0 && ctrl_down && alt_down {
                tracing::info!("manual keyframe requested via Ctrl+Alt+K");
                let _ = self.session.current().request_keyframe();
                return KeyAction::Handled;
            }

            match self.host_platform {
                PlatformKind::Windows => {
                    self.held_modifiers.record_key(scan_code, extended, pressed);
                    let _ = self.session.current().send_input(InputEvent::Key {
                        scan_code,
                        extended,
                        pressed,
                    });
                    KeyAction::Handled
                }
                PlatformKind::Android => {
                    if let Some(action) = translate_android_shortcut(vk, alt_down) {
                        if pressed && !is_repeat {
                            let _ = self
                                .session
                                .current()
                                .send_input(InputEvent::AndroidAction { action });
                        }
                        return KeyAction::Handled;
                    }
                    let _ = self.session.current().send_input(InputEvent::Key {
                        scan_code,
                        extended,
                        pressed,
                    });
                    KeyAction::Handled
                }
            }
        }

        fn handle_char(&mut self, wparam: WPARAM) {
            if self.host_platform != PlatformKind::Android {
                return;
            }
            let code_unit = (wparam.0 & 0xFFFF) as u16;
            if (0xD800..=0xDBFF).contains(&code_unit) {
                self.pending_high_surrogate = Some(code_unit);
                return;
            }
            let ch = if (0xDC00..=0xDFFF).contains(&code_unit) {
                let Some(hi) = self.pending_high_surrogate.take() else {
                    return;
                };
                match char::decode_utf16([hi, code_unit]).next() {
                    Some(Ok(c)) => c,
                    _ => return,
                }
            } else {
                self.pending_high_surrogate = None;
                let Some(c) = char::from_u32(u32::from(code_unit)) else {
                    return;
                };
                c
            };

            if ch.is_control() {
                return;
            }
            let _ = self.session.current().send_input(InputEvent::TextInput {
                text: ch.to_string(),
            });
        }
    }

    unsafe extern "system" fn viewer_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let state_ptr =
            unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<WindowState>;
        if state_ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_SETCURSOR => {
                let hit_code = (lparam.0 & 0xFFFF) as u32;
                if hit_code == HTCLIENT {
                    if let Some(action) = compute_client_cursor_action(hwnd) {
                        apply_client_cursor_action(action);
                        return LRESULT(1);
                    }
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_MOVE => {
                reposition_overlay_only(hwnd);
                if with_state(hwnd, |s| s.laser_timer_active).unwrap_or(false) {
                    render_laser_overlay(hwnd);
                }
                sync_relative_mouse(hwnd);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                if lparam.0 != 0 {
                    // SAFETY: Windows passes a valid `*const RECT` in `lparam` for `WM_DPICHANGED`.
                    let suggested = unsafe { *(lparam.0 as *const RECT) };
                    let _ = unsafe {
                        SetWindowPos(
                            hwnd,
                            HWND::default(),
                            suggested.left,
                            suggested.top,
                            suggested.right - suggested.left,
                            suggested.bottom - suggested.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        )
                    };
                }
                let new_dpi = unsafe { GetDpiForWindow(hwnd) }.clamp(96, 384);
                let _ = with_state_mut(hwnd, |state| {
                    state.client_dpi = new_dpi;
                });
                sync_overlay(hwnd);
                if with_state(hwnd, |s| s.laser_timer_active).unwrap_or(false) {
                    render_laser_overlay(hwnd);
                }
                sync_relative_mouse(hwnd);
                LRESULT(0)
            }
            WM_SIZE => {
                let mut rc = RECT::default();
                let mut crossed_toolbar_breakpoint = false;
                if unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
                    let cw = rc.right - rc.left;
                    let ch = rc.bottom - rc.top;
                    let _ = with_state_mut(hwnd, |state| {
                        let scale = (state.client_dpi.clamp(96, 384) as f32) / 96.0;
                        let prev_compact = state.client_w > 0
                            && (state.client_w as f32) / scale < TOOLBAR_COMPACT_BREAKPOINT_DIP;
                        let next_compact =
                            cw > 0 && (cw as f32) / scale < TOOLBAR_COMPACT_BREAKPOINT_DIP;
                        crossed_toolbar_breakpoint = prev_compact != next_compact;
                        state.client_w = cw;
                        state.client_h = ch;
                        state.recompute_video_rect();
                    });
                    if cw > 0 && ch > 0 && !present_with_d3d11(hwnd) {
                        let _ = unsafe { InvalidateRect(hwnd, None, BOOL(0)) };
                    }
                }
                if crossed_toolbar_breakpoint {
                    sync_overlay(hwnd);
                } else {
                    reposition_overlay_only(hwnd);
                }
                if with_state(hwnd, |s| s.laser_timer_active).unwrap_or(false) {
                    render_laser_overlay(hwnd);
                }
                sync_relative_mouse(hwnd);
                LRESULT(0)
            }
            WM_INPUT => {
                handle_raw_mouse_input(hwnd, lparam);
                LRESULT(0)
            }
            WM_APP_NEW_FRAME => {
                let (has_frame, refreshed_title) = with_state_mut(hwnd, |state| {
                    let next_frame = state
                        .shared
                        .latest_frame
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take());
                    if let Some(frame) = next_frame {
                        let new_w = frame.width().min(u32::from(u16::MAX)) as u16;
                        let new_h = frame.height().min(u32::from(u16::MAX)) as u16;
                        let dims_changed = new_w != state.video_w || new_h != state.video_h;
                        state.video_w = new_w;
                        state.video_h = new_h;
                        state.current_frame = Some(Rc::new(frame));
                        state.recompute_video_rect();
                        let title = if dims_changed {
                            Some(format_title_from_state(state))
                        } else {
                            None
                        };
                        (true, title)
                    } else {
                        (false, None)
                    }
                })
                .unwrap_or((false, None));

                if let Some(title) = refreshed_title {
                    let wide = to_wide_nul(&title);
                    let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
                }

                if has_frame && !present_with_d3d11(hwnd) {
                    let _ = unsafe { InvalidateRect(hwnd, None, BOOL(0)) };
                }
                LRESULT(0)
            }
            WM_APP_UPDATE_TITLE => {
                let next_title = with_state(hwnd, |state| {
                    if let Ok(mut g) = state.shared.latest_title.lock() {
                        let _ = g.take();
                    }
                    format_title_from_state(state)
                });
                if let Some(title) = next_title {
                    let wide = to_wide_nul(&title);
                    let _ = unsafe { SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr())) };
                }
                sync_overlay(hwnd);
                LRESULT(0)
            }
            WM_APP_SYNC_OVERLAY => {
                let is_reconnecting =
                    with_state(hwnd, |state| state.shared.is_reconnecting()).unwrap_or(false);
                if is_reconnecting {
                    let _ = with_state_mut(hwnd, |state| {
                        let _ = release_held_modifiers(state);
                    });
                    sync_relative_mouse(hwnd);
                    render_laser_overlay(hwnd);
                }
                sync_overlay(hwnd);
                LRESULT(0)
            }
            WM_APP_CURSOR_SHAPE => {
                let pending = with_state(hwnd, |state| {
                    state
                        .shared
                        .pending_cursor_shape
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                })
                .flatten();
                if let Some(shape) = pending {
                    if !shape.visible {
                        let old_cursor = with_state_mut(hwnd, |state| {
                            state.remote_cursor_hidden = true;
                            state.remote_cursor_hash = Some(shape.shape_hash);
                            state.remote_cursor.take()
                        })
                        .flatten();
                        refresh_client_cursor_now(hwnd, false);
                        drop(old_cursor);
                    } else {
                        let already_loaded = with_state(hwnd, |state| {
                            shape.shape_hash != 0
                                && state.remote_cursor_hash == Some(shape.shape_hash)
                                && state.remote_cursor.is_some()
                                && !state.remote_cursor_hidden
                        })
                        .unwrap_or(false);
                        if !already_loaded {
                            if let Some(new_cursor) = create_hcursor_from_shape(&shape) {
                                let old_cursor = with_state_mut(hwnd, |state| {
                                    state.remote_cursor_hidden = false;
                                    state.remote_cursor_hash = Some(shape.shape_hash);
                                    state.remote_cursor.replace(new_cursor)
                                })
                                .flatten();
                                refresh_client_cursor_now(hwnd, false);
                                // Drop previous HCURSOR ONLY after `SetCursor` switched away from it.
                                drop(old_cursor);
                            }
                        }
                    }
                }
                LRESULT(0)
            }
            WM_APP_CLEAR_CURSOR => {
                let old_cursor = with_state_mut(hwnd, |state| {
                    state.remote_cursor_hidden = false;
                    state.remote_cursor_hash = None;
                    state.remote_cursor.take()
                })
                .flatten();
                refresh_client_cursor_now(hwnd, true);
                drop(old_cursor);
                LRESULT(0)
            }
            WM_APP_LASER_PING => {
                render_laser_overlay(hwnd);
                LRESULT(0)
            }
            WM_APP_TOGGLE_LASER => {
                toggle_laser_mode(hwnd);
                LRESULT(0)
            }
            WM_APP_OVERLAY_ANIM_WAKE => {
                sync_overlay_anim_timer(hwnd);
                LRESULT(0)
            }
            WM_APP_OVERLAY_HOVER => {
                let entered = wparam.0 != 0;
                let reveal_now = with_state_mut(hwnd, |state| {
                    state.toolbar_hovered = entered;
                    if entered
                        && !state.relative_mouse_captured
                        && !state.overlay_menu_open
                        && !state.toolbar_revealed
                    {
                        state.toolbar_revealed = true;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if entered {
                    disarm_toolbar_autohide_timer(hwnd);
                    if reveal_now {
                        sync_overlay(hwnd);
                    }
                } else {
                    sync_toolbar_autohide_timer(hwnd, true);
                }
                LRESULT(0)
            }
            WM_APP_SHUTDOWN => {
                let _ = with_state_mut(hwnd, |state| {
                    state.has_focus = false;
                    state.window_focus_flag.store(false, Ordering::Release);
                    let _ = release_held_modifiers(state);
                });
                sync_relative_mouse(hwnd);
                sync_keyboard_hook(hwnd);
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_APP_HOOK_KEY => {
                let (scan_code, extended, pressed) = unpack_hook_key_wparam(wparam.0);
                let vk = (lparam.0 & 0xFFFF) as u16;
                if pressed
                    && vk == VK_V_CODE
                    && ((GRAB_MODIFIERS.load(Ordering::Acquire) & MOD_CTRL_MASK) != 0
                        || key_down(VK_CONTROL.0))
                    && flush_local_clipboard_now(hwnd, true)
                        == ClipboardFlushOutcome::SentTextOrImage
                {
                    std::thread::sleep(std::time::Duration::from_millis(PRE_PASTE_BARRIER_MS));
                }
                let _ = with_state_mut(hwnd, |state| {
                    if state.host_platform != PlatformKind::Windows || scan_code == 0 {
                        return;
                    }
                    state.held_modifiers.record_key(scan_code, extended, pressed);
                    let _ = state.session.current().send_input(InputEvent::Key {
                        scan_code,
                        extended,
                        pressed,
                    });
                });
                LRESULT(0)
            }
            WM_APP_TOGGLE_FILES_OVERLAY => {
                toggle_files_overlay(hwnd);
                LRESULT(0)
            }
            WM_APP_APPLY_CLIPBOARD => {
                drain_remote_clipboard_queue(hwnd);
                LRESULT(0)
            }
            WM_CLIPBOARDUPDATE => {
                let _ = flush_local_clipboard_now(hwnd, false);
                LRESULT(0)
            }
            WM_DROPFILES => {
                handle_drop_files(hwnd, wparam);
                LRESULT(0)
            }
            WM_APP_SEND_CTRL_ALT_DEL => {
                let _ = with_state_mut(hwnd, |state| {
                    if state.host_platform == PlatformKind::Windows {
                        let _ = release_held_modifiers(state);
                        tracing::info!("sending Ctrl+Alt+Del (SAS) to remote Windows host");
                        let _ = state
                            .session
                            .current()
                            .send_input(InputEvent::SystemCommand {
                                command: SystemCommand::SendCtrlAltDel,
                            });
                    }
                });
                LRESULT(0)
            }
            WM_APP_TOGGLE_GRAB => {
                toggle_system_key_grab(hwnd);
                LRESULT(0)
            }
            WM_APP_TOGGLE_OVERLAY => {
                toggle_overlay_menu(hwnd);
                LRESULT(0)
            }
            WM_APP_CYCLE_DISPLAY => {
                cycle_display(hwnd);
                LRESULT(0)
            }
            WM_APP_TOGGLE_RELATIVE_MOUSE => {
                toggle_relative_mouse(hwnd);
                LRESULT(0)
            }
            WM_APP_OVERLAY_ACTION => {
                if let Some(action) = decode_overlay_action(wparam.0, lparam.0) {
                    handle_overlay_action(hwnd, action);
                }
                LRESULT(0)
            }
            WM_APP_SET_PROFILE => {
                if let Some(profile) = quality_profile_from_wparam(wparam.0) {
                    apply_quality_profile(hwnd, profile);
                } else {
                    tracing::debug!(
                        wparam = wparam.0,
                        "ignoring WM_APP_SET_PROFILE with out-of-range profile index"
                    );
                }
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let paint_dc = unsafe { BeginPaint(hwnd, &mut ps) };
                if !paint_dc.is_invalid() {
                    let mut rc = RECT::default();
                    if unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
                        let cw = rc.right - rc.left;
                        let ch = rc.bottom - rc.top;
                        let _ = with_state_mut(hwnd, |state| {
                            state.client_w = cw;
                            state.client_h = ch;
                            state.recompute_video_rect();
                        });
                        if !present_with_d3d11(hwnd) {
                            let paint_ctx = with_state_mut(hwnd, |state| {
                                (
                                    state.backbuffer.take(),
                                    state.current_frame.clone(),
                                    state.video_rect,
                                )
                            });
                            if let Some((Some(mut backbuffer), frame, video_rect)) = paint_ctx {
                                backbuffer.paint(paint_dc, &rc, frame.as_deref(), video_rect);
                                let _unrestored = with_state_mut(hwnd, |state| {
                                    if state.backbuffer.is_none() {
                                        state.backbuffer = Some(backbuffer);
                                        None
                                    } else {
                                        Some(backbuffer)
                                    }
                                });
                            }
                        }
                    }
                    let _ = unsafe { EndPaint(hwnd, &ps) };
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (px, py) = extract_lparam_point(lparam);
                let mut hotzone_action: Option<i8> = None; // 1=reveal+disarm, 2=disarm, -1=arm
                let _ = with_state_mut(hwnd, |state| {
                    if state.relative_mouse_captured {
                        return;
                    }
                    // If `viewer_hwnd` receives `WM_MOUSEMOVE`, the cursor is over the viewer
                    // surface (not the overlay popup), so clear any stale `toolbar_hovered` flag.
                    if state.toolbar_hovered {
                        state.toolbar_hovered = false;
                    }
                    if !state.overlay_menu_open
                        && state.show_overlay_button
                        && !state.shared.is_reconnecting()
                    {
                        let scale = (state.client_dpi.clamp(96, 384) as f32) / 96.0;
                        let dip_x = (px as f32) / scale;
                        let dip_y = (py as f32) / scale;
                        let viewer_w_dip = (state.client_w.max(1) as f32) / scale;
                        let toolbar_w_dip = state
                            .overlay
                            .as_ref()
                            .map_or(430.0, NativeOverlay::revealed_toolbar_width_dip);
                        if is_in_toolbar_reveal_hotzone(dip_x, dip_y, viewer_w_dip, toolbar_w_dip) {
                            if !state.toolbar_revealed {
                                state.toolbar_revealed = true;
                                hotzone_action = Some(1);
                            } else if state.toolbar_autohide_timer_active {
                                hotzone_action = Some(2);
                            }
                        } else if state.toolbar_revealed
                            && !state.toolbar_hovered
                            && !state.toolbar_autohide_timer_active
                        {
                            hotzone_action = Some(-1);
                        }
                    }
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Move {
                            left_button_down: state.left_button_down,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                match hotzone_action {
                    Some(1) => {
                        disarm_toolbar_autohide_timer(hwnd);
                        sync_overlay(hwnd);
                    }
                    Some(2) => disarm_toolbar_autohide_timer(hwnd),
                    Some(-1) => sync_toolbar_autohide_timer(hwnd, false),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (px, py) = extract_lparam_point(lparam);
                let alt_only = key_down(VK_MENU.0) && !key_down(VK_CONTROL.0);
                let laser_ping = with_state_mut(hwnd, |state| {
                    if !state.relative_mouse_captured
                        && !state.overlay_menu_open
                        && !state.shared.is_reconnecting()
                        && (state.laser_mode_enabled || alt_only)
                        && point_in_video_rect(POINT { x: px, y: py }, state.video_rect)
                    {
                        if let Some((x_norm, y_norm)) =
                            map_client_point_to_norm(px, py, state.video_rect)
                        {
                            let _ = release_remote_modifiers_only(state);
                            state.laser_click_suppressed = true;
                            let color_idx = 0u8;
                            if let Ok(mut store) = state.shared.laser_pings.lock() {
                                store.push(x_norm, y_norm, color_idx, std::time::Instant::now());
                            }
                            let _ = state.file_sync_tx.send(FileSyncCommand::SendLaserPing {
                                x_norm,
                                y_norm,
                                color_idx,
                            });
                            return true;
                        }
                    }
                    state.laser_click_suppressed = false;
                    state.left_button_down = true;
                    false
                })
                .unwrap_or(false);
                if laser_ping {
                    render_laser_overlay(hwnd);
                    return LRESULT(0);
                }
                let _ = unsafe { SetCapture(hwnd) };
                let _ = with_state(hwnd, |state| {
                    if state.relative_mouse_captured {
                        let _ = state
                            .session
                            .current()
                            .send_input(InputEvent::MouseButton {
                                button: MouseButton::Left,
                                pressed: true,
                            });
                        return;
                    }
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Button {
                            button: MouseButton::Left,
                            pressed: true,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (px, py) = extract_lparam_point(lparam);
                let suppressed = with_state_mut(hwnd, |state| {
                    if state.laser_click_suppressed {
                        state.laser_click_suppressed = false;
                        return true;
                    }
                    false
                })
                .unwrap_or(false);
                if suppressed {
                    return LRESULT(0);
                }
                let was_down = with_state_mut(hwnd, |state| {
                    let prev = state.left_button_down;
                    state.left_button_down = false;
                    prev
                })
                .unwrap_or(false);
                if was_down {
                    let _ = unsafe { ReleaseCapture() };
                }
                let _ = with_state(hwnd, |state| {
                    if state.relative_mouse_captured {
                        let _ = state
                            .session
                            .current()
                            .send_input(InputEvent::MouseButton {
                                button: MouseButton::Left,
                                pressed: false,
                            });
                        return;
                    }
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Button {
                            button: MouseButton::Left,
                            pressed: false,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_RBUTTONDOWN | WM_RBUTTONUP => {
                let (px, py) = extract_lparam_point(lparam);
                let pressed = msg == WM_RBUTTONDOWN;
                let _ = with_state(hwnd, |state| {
                    if state.relative_mouse_captured {
                        let _ = state
                            .session
                            .current()
                            .send_input(InputEvent::MouseButton {
                                button: MouseButton::Right,
                                pressed,
                            });
                        return;
                    }
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Button {
                            button: MouseButton::Right,
                            pressed,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_MBUTTONDOWN | WM_MBUTTONUP => {
                let (px, py) = extract_lparam_point(lparam);
                let pressed = msg == WM_MBUTTONDOWN;
                let _ = with_state(hwnd, |state| {
                    if state.relative_mouse_captured {
                        let _ = state
                            .session
                            .current()
                            .send_input(InputEvent::MouseButton {
                                button: MouseButton::Middle,
                                pressed,
                            });
                        return;
                    }
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Button {
                            button: MouseButton::Middle,
                            pressed,
                        },
                        px,
                        py,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                let (px, py) = extract_lparam_point(lparam);
                let pressed = msg == WM_XBUTTONDOWN;
                let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
                let button = if xbtn == XBUTTON1 {
                    Some(MouseButton::Back)
                } else if xbtn == XBUTTON2 {
                    Some(MouseButton::Forward)
                } else {
                    None
                };
                if let Some(button) = button {
                    let _ = with_state(hwnd, |state| {
                        if state.relative_mouse_captured {
                            let _ = state
                                .session
                                .current()
                                .send_input(InputEvent::MouseButton { button, pressed });
                            return;
                        }
                        let events = translate_win32_pointer_for_platform(
                            state.host_platform,
                            PointerEventKind::Button { button, pressed },
                            px,
                            py,
                            state.video_rect,
                        );
                        state.send_events(events);
                    });
                }
                LRESULT(1)
            }
            WM_MOUSEWHEEL => {
                let dy = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                let (sx, sy) = extract_lparam_point(lparam);
                let scroll_overlay_view = with_state(hwnd, |state| {
                    if state.overlay_menu_open
                        && matches!(state.overlay_view, OverlayView::Files | OverlayView::Clipboard)
                        && state
                            .overlay
                            .as_ref()
                            .is_some_and(|ov| ov.contains_screen_point(sx, sy))
                    {
                        Some(state.overlay_view)
                    } else {
                        None
                    }
                })
                .flatten();
                if let Some(view) = scroll_overlay_view {
                    if dy != 0 {
                        let action = match view {
                            OverlayView::Files => {
                                if dy > 0 {
                                    OverlayAction::BrowseScrollUp
                                } else {
                                    OverlayAction::BrowseScrollDown
                                }
                            }
                            OverlayView::Clipboard => {
                                if dy > 0 {
                                    OverlayAction::ClipboardScrollUp
                                } else {
                                    OverlayAction::ClipboardScrollDown
                                }
                            }
                            OverlayView::Main => unreachable!(),
                        };
                        handle_overlay_action(hwnd, action);
                    }
                    return LRESULT(0);
                }
                let _ = with_state(hwnd, |state| {
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Wheel { dx: 0, dy },
                        0,
                        0,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_MOUSEHWHEEL => {
                let dx = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                let _ = with_state(hwnd, |state| {
                    let events = translate_win32_pointer_for_platform(
                        state.host_platform,
                        PointerEventKind::Wheel { dx, dy: 0 },
                        0,
                        0,
                        state.video_rect,
                    );
                    state.send_events(events);
                });
                LRESULT(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                let pressed = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                let vk = (wparam.0 & 0xFFFF) as u16;
                let is_repeat = ((lparam.0 >> 30) & 1) != 0;
                let mods = KeyModifiers {
                    ctrl: key_down(VK_CONTROL.0),
                    alt: key_down(VK_MENU.0),
                    right_alt: key_down(VK_RMENU.0),
                    shift: key_down(VK_SHIFT.0),
                };
                // Deterministic pre-paste flush + barrier: if a brand-new local text/image was
                // just pushed onto QUIC stream `0x03`, pace `V` keydown by 40 ms (preserving exact
                // keydown/keyup order) so Host `apply_remote_sync` finishes before `SendInput(Ctrl+V)`.
                // When clipboard was already synced (`NoChange`), latency is 0 ms.
                const VK_INSERT_CODE: u16 = 0x2D;
                let is_paste_chord = (mods.ctrl && !mods.alt && vk == VK_V_CODE)
                    || (mods.shift && !mods.ctrl && !mods.alt && vk == VK_INSERT_CODE);
                if pressed
                    && !is_repeat
                    && is_paste_chord
                    && flush_local_clipboard_now(hwnd, true)
                        == ClipboardFlushOutcome::SentTextOrImage
                {
                    std::thread::sleep(std::time::Duration::from_millis(PRE_PASTE_BARRIER_MS));
                }
                let action = with_state_mut(hwnd, |state| {
                    state.handle_key(wparam, lparam, pressed, mods)
                })
                .unwrap_or(KeyAction::PassToDefWindowProc);

                match action {
                    KeyAction::Handled => LRESULT(0),
                    KeyAction::ToggleFullscreen => {
                        toggle_fullscreen(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::SendCtrlAltDel => {
                        let _ = unsafe {
                            PostMessageW(hwnd, WM_APP_SEND_CTRL_ALT_DEL, WPARAM(0), LPARAM(0))
                        };
                        LRESULT(0)
                    }
                    KeyAction::CloseViewer => {
                        let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                        LRESULT(0)
                    }
                    KeyAction::ToggleSystemKeyGrab => {
                        toggle_system_key_grab(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::ToggleOverlay => {
                        toggle_overlay_menu(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::ToggleFilesOverlay => {
                        toggle_files_overlay(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::CloseOverlay => {
                        set_overlay_menu_open(hwnd, false, None);
                        LRESULT(0)
                    }
                    KeyAction::CycleDisplay => {
                        cycle_display(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::ToggleRelativeMouse => {
                        toggle_relative_mouse(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::ToggleLaserMode => {
                        toggle_laser_mode(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::CancelReconnect => {
                        cancel_reconnect_and_close(hwnd);
                        LRESULT(0)
                    }
                    KeyAction::SetQualityProfile(profile) => {
                        let _ = unsafe {
                            PostMessageW(
                                hwnd,
                                WM_APP_SET_PROFILE,
                                WPARAM(quality_profile_to_wparam(profile)),
                                LPARAM(0),
                            )
                        };
                        LRESULT(0)
                    }
                    KeyAction::PassToDefWindowProc => unsafe {
                        DefWindowProcW(hwnd, msg, wparam, lparam)
                    },
                }
            }
            WM_CHAR => {
                let _ = with_state_mut(hwnd, |state| state.handle_char(wparam));
                LRESULT(0)
            }
            WM_ACTIVATE => {
                let active_state = (wparam.0 & 0xFFFF) as u32;
                let minimized = ((wparam.0 >> 16) & 0xFFFF) != 0;
                let is_active = active_state != WA_INACTIVE && !minimized;
                let _ = with_state_mut(hwnd, |state| {
                    state.has_focus = is_active;
                    state.window_focus_flag.store(is_active, Ordering::Release);
                    if !is_active {
                        let _ = release_held_modifiers(state);
                    }
                });
                if minimized {
                    disarm_toolbar_autohide_timer(hwnd);
                }
                sync_relative_mouse(hwnd);
                sync_keyboard_hook(hwnd);
                reposition_overlay_only(hwnd);
                if with_state(hwnd, |s| s.laser_timer_active).unwrap_or(false) {
                    render_laser_overlay(hwnd);
                }
                if is_active {
                    let _ = flush_local_clipboard_now(hwnd, true);
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_SETFOCUS => {
                let _ = with_state_mut(hwnd, |state| {
                    state.has_focus = true;
                    state.window_focus_flag.store(true, Ordering::Release);
                });
                sync_relative_mouse(hwnd);
                sync_keyboard_hook(hwnd);
                let _ = flush_local_clipboard_now(hwnd, true);
                LRESULT(0)
            }
            WM_KILLFOCUS => {
                let cancel_ctx = with_state_mut(hwnd, |state| {
                    state.has_focus = false;
                    state.laser_click_suppressed = false;
                    state.window_focus_flag.store(false, Ordering::Release);
                    let _ = release_held_modifiers(state);
                    if state.left_button_down {
                        state.left_button_down = false;
                        Some((state.host_platform, state.session.current()))
                    } else {
                        None
                    }
                })
                .flatten();
                sync_relative_mouse(hwnd);
                sync_keyboard_hook(hwnd);
                if let Some((host_platform, session)) = cancel_ctx {
                    let _ = unsafe { ReleaseCapture() };
                    match host_platform {
                        PlatformKind::Windows => {
                            let _ = session.send_input(InputEvent::MouseButton {
                                button: MouseButton::Left,
                                pressed: false,
                            });
                        }
                        PlatformKind::Android => {
                            let _ = session.send_input(InputEvent::Touch {
                                pointer_id: 0,
                                phase: TouchPhase::Cancel,
                                x_norm: 0,
                                y_norm: 0,
                            });
                        }
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_CLIPBOARD_ID {
                    let _ = flush_local_clipboard_now(hwnd, false);
                    maybe_expire_overlay_toast(hwnd);
                } else if wparam.0 == TIMER_LASER_ANIM_ID {
                    render_laser_overlay(hwnd);
                } else if wparam.0 == TIMER_OVERLAY_ANIM_ID {
                    tick_overlay_animation(hwnd);
                } else if wparam.0 == TIMER_TOOLBAR_AUTOHIDE_ID {
                    handle_toolbar_autohide_timeout(hwnd);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let released_count = with_state_mut(hwnd, |state| {
                    state.shared.mark_user_close_requested();
                    state.has_focus = false;
                    state.window_focus_flag.store(false, Ordering::Release);
                    release_held_modifiers(state)
                })
                .unwrap_or(0);
                sync_relative_mouse(hwnd);
                sync_keyboard_hook(hwnd);
                if released_count > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                clear_grab_globals_if_owner(hwnd.0 as isize);
                let _ = unsafe { ClipCursor(None) };
                apply_client_cursor_action(ClientCursorAction::DefaultArrow);
                let owned_ptr = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) }
                    as *mut RefCell<WindowState>;
                if !owned_ptr.is_null() {
                    if let Ok(state) = unsafe { &*owned_ptr }.try_borrow() {
                        state.window_focus_flag.store(false, Ordering::Release);
                        state.shared.hwnd_raw.store(0, Ordering::SeqCst);
                        if let Ok(mut slot) = state.shared.latest_frame.lock() {
                            *slot = None;
                        }
                        state.shared.publish_d3d11_device(None);
                    }
                }
                let _ = unsafe { KillTimer(hwnd, TIMER_CLIPBOARD_ID) };
                let _ = unsafe { KillTimer(hwnd, TIMER_LASER_ANIM_ID) };
                let _ = unsafe { KillTimer(hwnd, TIMER_OVERLAY_ANIM_ID) };
                let _ = unsafe { KillTimer(hwnd, TIMER_TOOLBAR_AUTOHIDE_ID) };
                unsafe { DragAcceptFiles(hwnd, false) };
                if !owned_ptr.is_null() {
                    let resources = unsafe { &*owned_ptr }
                        .try_borrow_mut()
                        .ok()
                        .map(|mut state| {
                            let hidden = state.cursor_hidden;
                            state.cursor_hidden = false;
                            let raw_reg = state.raw_mouse_registered;
                            state.raw_mouse_registered = false;
                            let clip_reg = state.clipboard_listener_registered;
                            state.clipboard_listener_registered = false;
                            state.relative_mouse_captured = false;
                            state.laser_timer_active = false;
                            state.overlay_anim_timer_active = false;
                            state.toolbar_autohide_timer_active = false;
                            (
                                hidden,
                                raw_reg,
                                clip_reg,
                                state.overlay.take(),
                                state.laser_overlay.take(),
                                state.remote_cursor.take(),
                                state.keyboard_hook.take(),
                                state.current_frame.take(),
                                state.d3d11.take(),
                                state.backbuffer.take(),
                            )
                        });
                    if let Some((
                        hidden,
                        raw_reg,
                        clip_reg,
                        overlay,
                        laser_overlay,
                        remote_cursor,
                        hook,
                        frame,
                        d3d11,
                        bb,
                    )) = resources
                    {
                        if clip_reg {
                            let _ = unsafe { RemoveClipboardFormatListener(hwnd) };
                        }
                        if hidden {
                            unsafe {
                                ShowCursor(true);
                            }
                        }
                        if raw_reg {
                            let _ = register_raw_mouse_device(hwnd, false);
                        }
                        drop(overlay);
                        drop(laser_overlay);
                        drop(remote_cursor);
                        drop(hook);
                        drop(frame);
                        drop(d3d11);
                        if let Some(mut bb) = bb {
                            bb.destroy_all();
                        }
                    }
                    drop(unsafe { Box::from_raw(owned_ptr) });
                }
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn run_viewer_window_impl(
        config: ViewerWindowConfig,
        handle: WindowHandle,
    ) -> Result<(), WindowError> {
        let mut cleanup_guard = ViewerSessionCleanupGuard {
            hwnd_raw: 0,
            shared: Arc::clone(&handle.shared),
            window_focus_flag: Arc::clone(&config.window_focus_flag),
        };

        let hmodule = unsafe { GetModuleHandleW(PCWSTR::null()) }.map_err(|err| {
            WindowError::Win32 {
                op: "GetModuleHandleW",
                detail: err.to_string(),
            }
        })?;
        let hinstance = HINSTANCE::from(hmodule);

        static VIEWER_CLASS_SEQ: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let class_seq = VIEWER_CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
        let class_name = to_wide_nul(&format!("VeloxNativeViewerWindowClass_{class_seq}"));
        let cursor = unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW) }.unwrap_or_default();
        let app_icon = unsafe { LoadIconW(hinstance, PCWSTR(std::ptr::without_provenance(1))) }
            .unwrap_or_default();

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(viewer_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: app_icon,
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
            hIconSm: app_icon,
        };

        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            return Err(WindowError::Win32 {
                op: "RegisterClassExW",
                detail: windows::core::Error::from_win32().to_string(),
            });
        }

        let (client_w, client_h) = compute_initial_window_size(
            config.screen_width,
            config.screen_height,
            config.initial_video_width,
            config.initial_video_height,
        );
        // Always create as a standard resizable window (`windowed` by default!).
        let style = WS_OVERLAPPEDWINDOW;
        let ex_style = WINDOW_EX_STYLE(0);
        let mut outer_rect = RECT {
            left: 0,
            top: 0,
            right: client_w,
            bottom: client_h,
        };
        let _ = unsafe { AdjustWindowRectEx(&mut outer_rect, style, BOOL(0), ex_style) };
        let win_w = (outer_rect.right - outer_rect.left).max(320);
        let win_h = (outer_rect.bottom - outer_rect.top).max(240);

        handle
            .shared
            .show_stats_hud
            .store(config.show_stats_hud, Ordering::Release);

        let initial_title = format_hud_title_with_grab(
            config.host_platform,
            (
                u32::from(config.initial_video_width),
                u32::from(config.initial_video_height),
            ),
            codec_hud_label(config.initial_codec),
            config.initial_profile,
            None,
            config.initial_immersive,
            handle.shared.telemetry_snapshot(),
        );
        let title_wide = to_wide_nul(&initial_title);

        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR::from_raw(class_name.as_ptr()),
                PCWSTR::from_raw(title_wide.as_ptr()),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                win_w,
                win_h,
                HWND::default(),
                HMENU::default(),
                hinstance,
                None,
            )
        };

        let hwnd = match hwnd {
            Ok(h) if !h.is_invalid() => h,
            Ok(_) => {
                let _ = unsafe {
                    UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance)
                };
                return Err(WindowError::Win32 {
                    op: "CreateWindowExW",
                    detail: "invalid HWND".to_owned(),
                });
            }
            Err(err) => {
                let _ = unsafe {
                    UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance)
                };
                return Err(WindowError::Win32 {
                    op: "CreateWindowExW",
                    detail: err.to_string(),
                });
            }
        };

        cleanup_guard.hwnd_raw = hwnd.0 as isize;

        let mut actual_rc = RECT::default();
        let (init_cw, init_ch) = if unsafe { GetClientRect(hwnd, &mut actual_rc) }.is_ok() {
            (
                actual_rc.right - actual_rc.left,
                actual_rc.bottom - actual_rc.top,
            )
        } else {
            (client_w, client_h)
        };

        let initial_rect = compute_letterbox_rect(
            init_cw,
            init_ch,
            config.initial_video_width,
            config.initial_video_height,
        );

        let d3d11 = match VideoRenderer::new(
            config.preferred_graphics_engine,
            hwnd,
            init_cw.max(1) as u32,
            init_ch.max(1) as u32,
        ) {
            Ok(mut renderer) => {
                renderer.set_vsync(config.initial_vsync);
                let active_engine = renderer.engine();
                handle.shared.dx12_active.store(
                    active_engine == velox_core::settings::GraphicsEngine::DirectX12,
                    Ordering::Relaxed,
                );
                handle
                    .shared
                    .publish_d3d11_device(Some(renderer.d3d11_device().clone()));
                tracing::info!(
                    engine = active_engine.as_str(),
                    width = init_cw.max(1),
                    height = init_ch.max(1),
                    vsync = config.initial_vsync,
                    "Hardware NV12 zero-copy video renderer initialized"
                );
                Some(renderer)
            }
            Err(err) => {
                handle.shared.dx12_active.store(false, Ordering::Relaxed);
                handle.shared.publish_d3d11_device(None);
                tracing::warn!(
                    error = %err,
                    "DirectX video renderer unavailable; falling back to GDI COLORONCOLOR"
                );
                None
            }
        };

        let initial_privacy_mode =
            config.initial_privacy_mode && config.host_platform == PlatformKind::Windows;
        handle
            .shared
            .privacy_mode_active
            .store(initial_privacy_mode, Ordering::Release);
        if let (Some(flag), Some(wake)) = (config.mic_enabled_flag, config.mic_wake_fn) {
            if let Ok(mut slot) = handle.shared.mic_control.lock() {
                *slot = Some((flag, wake));
            }
        }
        let initial_mic_enabled = handle
            .shared
            .mic_control
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(f, _)| f.load(Ordering::Acquire)))
            .unwrap_or(false);
        let init_dpi = unsafe { GetDpiForWindow(hwnd) }.clamp(96, 384);
        let init_viewer_width_dip = if init_cw > 0 {
            (init_cw as f32) / ((init_dpi as f32) / 96.0)
        } else {
            1280.0
        };
        let initial_overlay_vm = OverlayRenderVm {
            host_platform: config.host_platform,
            show_button: config.show_overlay_button,
            menu_open: false,
            toolbar_revealed: true,
            viewer_width_dip: init_viewer_width_dip,
            view: OverlayView::Main,
            profile: config.initial_profile,
            displays: handle
                .shared
                .displays
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default(),
            active_display: handle.shared.active_display.load(Ordering::Acquire),
            resolution_choice: config.initial_resolution_choice,
            vsync_enabled: config.initial_vsync,
            relative_mouse_enabled: config.initial_relative_mouse,
            immersive_keys_enabled: config.initial_immersive,
            audio_muted: false,
            mic_enabled: initial_mic_enabled,
            privacy_mode_enabled: initial_privacy_mode,
            chroma_mode: config.initial_chroma_mode,
            laser_mode_enabled: false,
            reconnecting: handle.shared.reconnecting_state(),
            is_fullscreen: false,
            smart_exclude: true,
            transfer: handle
                .shared
                .transfer_status
                .lock()
                .map(|mut g| {
                    let _ = g.expire_toast_if_needed(std::time::Instant::now());
                    g.status.clone()
                })
                .unwrap_or_default(),
            remote_dir: handle
                .shared
                .remote_dir
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default(),
            clipboard_history: handle.shared.clipboard_overlay_list(),
            stats: None,
            telemetry: handle.shared.telemetry_snapshot(),
        };
        let laser_overlay = match LaserOverlayLayer::new(hwnd, hinstance) {
            Ok(layer) => Some(layer),
            Err(err) => {
                tracing::warn!(error = %err, "Direct2D co-op laser pointer layer unavailable");
                None
            }
        };
        let overlay = match NativeOverlay::new(
            hwnd,
            hinstance,
            WM_APP_OVERLAY_ACTION,
            WM_APP_OVERLAY_ANIM_WAKE,
            WM_APP_OVERLAY_HOVER,
            initial_overlay_vm,
        ) {
            Ok(ov) => Some(ov),
            Err(err) => {
                tracing::warn!(error = %err, "native Direct2D overlay unavailable; hotkeys remain active");
                None
            }
        };

        // Construct ClipboardSync directly bound to the real viewer HWND (never NULL!).
        let clipboard = ClipboardSync::with_owner_hwnd(hwnd);
        let clipboard_listener_registered = if config.capabilities.supports_clipboard {
            match unsafe { AddClipboardFormatListener(hwnd) } {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "AddClipboardFormatListener failed; relying on focus/Ctrl+V/timer clipboard sync"
                    );
                    false
                }
            }
        } else {
            false
        };
        // Accept Drag & Drop of files and project folders directly onto the viewer window,
        // including UIPI bypass when Velox runs elevated (Admin) and Explorer runs Medium.
        unsafe { DragAcceptFiles(hwnd, true) };
        const WM_COPYGLOBALDATA: u32 = 0x0049;
        for msg in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
            if let Err(err) =
                unsafe { ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None) }
            {
                tracing::debug!(
                    msg = format_args!("0x{msg:04X}"),
                    error = %err,
                    "ChangeWindowMessageFilterEx(MSGFLT_ALLOW) non-fatal on viewer"
                );
            }
        }

        let start_fullscreen = config.start_fullscreen;
        let state_ptr = Box::into_raw(Box::new(RefCell::new(WindowState {
            host_platform: config.host_platform,
            capabilities: config.capabilities,
            session: config.session,
            clipboard: Some(clipboard),
            clipboard_listener_registered,
            file_sync_tx: config.file_sync_tx,
            smart_exclude: Arc::new(AtomicBool::new(true)),
            dialog_open: Arc::new(AtomicBool::new(false)),
            shared: Arc::clone(&handle.shared),
            audio_mute_flag: config.audio_mute_flag,
            window_focus_flag: Arc::clone(&config.window_focus_flag),
            hinstance,
            current_frame: None,
            video_w: config.initial_video_width,
            video_h: config.initial_video_height,
            client_w: init_cw,
            client_h: init_ch,
            client_dpi: init_dpi,
            screen_w: config.screen_width,
            screen_h: config.screen_height,
            video_rect: initial_rect,
            left_button_down: false,
            laser_click_suppressed: false,
            pending_high_surrogate: None,
            is_fullscreen: false,
            saved_style: style,
            saved_placement: WINDOWPLACEMENT::default(),
            system_key_grab_enabled: config.initial_immersive,
            vsync_enabled: config.initial_vsync,
            show_overlay_button: config.show_overlay_button,
            overlay_menu_open: false,
            toolbar_revealed: true,
            toolbar_hovered: false,
            toolbar_autohide_timer_active: false,
            overlay_view: OverlayView::Main,
            relative_mouse_requested: config.initial_relative_mouse,
            relative_mouse_captured: false,
            cursor_hidden: false,
            raw_mouse_registered: false,
            audio_muted: false,
            privacy_mode_enabled: initial_privacy_mode,
            chroma_mode: config.initial_chroma_mode,
            laser_mode_enabled: false,
            laser_timer_active: false,
            overlay_anim_timer_active: false,
            resolution_choice: config.initial_resolution_choice,
            has_focus: false,
            keyboard_hook: None,
            held_modifiers: RemoteModifierTracker::default(),
            preferred_graphics_engine: config.preferred_graphics_engine,
            d3d11,
            d3d11_in_use: false,
            d3d11_retry_after: None,
            d3d11_retry_attempts: 0,
            backbuffer: Some(Backbuffer::new()),
            laser_overlay,
            overlay,
            remote_cursor: None,
            remote_cursor_hash: None,
            remote_cursor_hidden: false,
        })));

        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize) };

        handle
            .shared
            .hwnd_raw
            .store(hwnd.0 as isize, Ordering::SeqCst);

        // Periodic 1 Hz timer powers both clipboard safety-net sync and 6-second overlay toast
        // auto-dismiss (each check is a no-op when inactive).
        let _ = unsafe { SetTimer(hwnd, TIMER_CLIPBOARD_ID, TIMER_CLIPBOARD_MS, None) };

        let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
        let _ = unsafe { UpdateWindow(hwnd) };
        if start_fullscreen {
            toggle_fullscreen(hwnd);
        }
        sync_overlay(hwnd);
        // Show the Floating Toolbar cleanly for 3.0s at session start, then auto-hide.
        sync_toolbar_autohide_timer(hwnd, true);

        if unsafe { GetForegroundWindow() } == hwnd {
            let _ = with_state_mut(hwnd, |state| {
                state.has_focus = true;
                state.window_focus_flag.store(true, Ordering::Release);
            });
            sync_relative_mouse(hwnd);
            sync_keyboard_hook(hwnd);
        }

        // Catch up on any frames, stats, remote clipboard items, or shutdown events that arrived
        // before HWND attachment, and perform initial Sync-on-Connect clipboard push.
        let live_hwnd = handle.shared.hwnd_raw.load(Ordering::SeqCst);
        if handle.shared.close_requested.load(Ordering::SeqCst) {
            post_to_hwnd(live_hwnd, WM_APP_SHUTDOWN);
        } else {
            if handle
                .shared
                .pending_clipboard
                .lock()
                .ok()
                .is_some_and(|g| !g.is_empty())
            {
                drain_remote_clipboard_queue(hwnd);
            } else {
                sync_local_clipboard_on_connect(hwnd);
            }
            if handle
                .shared
                .latest_frame
                .lock()
                .ok()
                .is_some_and(|g| g.is_some())
            {
                post_to_hwnd(live_hwnd, WM_APP_NEW_FRAME);
            }
            if handle
                .shared
                .latest_title
                .lock()
                .ok()
                .is_some_and(|g| g.is_some())
            {
                post_to_hwnd(live_hwnd, WM_APP_UPDATE_TITLE);
            }
            if handle
                .shared
                .pending_cursor_shape
                .lock()
                .ok()
                .is_some_and(|g| g.is_some())
            {
                post_to_hwnd(live_hwnd, WM_APP_CURSOR_SHAPE);
            }
        }

        let mut msg = MSG::default();
        loop {
            let status = unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) };
            if status.0 <= 0 {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if handle.shared.hwnd_raw.swap(0, Ordering::SeqCst) != 0 {
            clear_grab_globals_if_owner(hwnd.0 as isize);
            let _ = unsafe { ClipCursor(None) };
            apply_client_cursor_action(ClientCursorAction::DefaultArrow);
            let _ = unsafe { KillTimer(hwnd, TIMER_CLIPBOARD_ID) };
            let _ = unsafe { KillTimer(hwnd, TIMER_LASER_ANIM_ID) };
            let _ = unsafe { KillTimer(hwnd, TIMER_OVERLAY_ANIM_ID) };
            let _ = unsafe { KillTimer(hwnd, TIMER_TOOLBAR_AUTOHIDE_ID) };
            unsafe { DragAcceptFiles(hwnd, false) };
            let leftover_ptr = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) }
                as *mut RefCell<WindowState>;
            if !leftover_ptr.is_null() {
                let resources = unsafe { &*leftover_ptr }
                    .try_borrow_mut()
                    .ok()
                    .map(|mut state| {
                        let hidden = state.cursor_hidden;
                        state.cursor_hidden = false;
                        let raw_reg = state.raw_mouse_registered;
                        state.raw_mouse_registered = false;
                        let clip_reg = state.clipboard_listener_registered;
                        state.clipboard_listener_registered = false;
                        state.laser_timer_active = false;
                        state.overlay_anim_timer_active = false;
                        state.toolbar_autohide_timer_active = false;
                        (
                            hidden,
                            raw_reg,
                            clip_reg,
                            state.overlay.take(),
                            state.laser_overlay.take(),
                            state.remote_cursor.take(),
                            state.keyboard_hook.take(),
                            state.current_frame.take(),
                            state.d3d11.take(),
                            state.backbuffer.take(),
                        )
                    });
                if let Some((
                    hidden,
                    raw_reg,
                    clip_reg,
                    overlay,
                    laser_overlay,
                    remote_cursor,
                    hook,
                    frame,
                    d3d11,
                    bb,
                )) = resources
                {
                    if clip_reg {
                        let _ = unsafe { RemoveClipboardFormatListener(hwnd) };
                    }
                    if hidden {
                        unsafe {
                            ShowCursor(true);
                        }
                    }
                    if raw_reg {
                        let _ = register_raw_mouse_device(hwnd, false);
                    }
                    drop(overlay);
                    drop(laser_overlay);
                    drop(remote_cursor);
                    drop(hook);
                    drop(frame);
                    drop(d3d11);
                    if let Some(mut bb) = bb {
                        bb.destroy_all();
                    }
                }
                drop(unsafe { Box::from_raw(leftover_ptr) });
            }
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        let _ = unsafe { UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velox_core::file_sync::RemoteDirEntry;

    fn test_window_handle() -> WindowHandle {
        WindowHandle::new(
            PlatformKind::Windows,
            1920,
            1080,
            CodecId::H264,
            QualityProfile::Auto,
            false,
            true,
            false,
        )
    }

    #[test]
    fn toast_slot_auto_dismisses_cleanly_after_six_seconds() {
        let mut slot = TransferStatusSlot::default();
        let t0 = Instant::now();
        slot.status.toast_text =
            Some("✓ Scaricato dal PC remoto — pronto per Ctrl+V!".to_owned());
        slot.sync_toast_deadline(t0);

        assert!(!slot.expire_toast_if_needed(t0 + Duration::from_secs(5)));
        assert!(slot.status.active_toast().is_some());

        assert!(slot.expire_toast_if_needed(t0 + TOAST_AUTO_DISMISS_DURATION));
        assert!(slot.status.toast_text.is_none());
        assert!(slot.toast_expires_at.is_none());

        // Subsequent ticks return false so `sync_overlay` is never spammed.
        assert!(!slot.expire_toast_if_needed(t0 + Duration::from_secs(10)));
    }

    #[test]
    fn remote_dir_loaded_once_retries_after_error_or_empty_listing() {
        let wh = test_window_handle();
        assert!(!wh.shared.remote_dir_loaded_once.load(Ordering::Acquire));

        // Error must keep `remote_dir_loaded_once == false` so reopening retries automatically.
        wh.set_remote_dir_error("timeout");
        assert!(!wh.shared.remote_dir_loaded_once.load(Ordering::Acquire));

        // Empty response (or response with error) also keeps `remote_dir_loaded_once == false`.
        wh.update_remote_dir(ListDirResp {
            current_path: String::new(),
            parent_path: None,
            entries: Vec::new(),
            error: None,
        });
        assert!(!wh.shared.remote_dir_loaded_once.load(Ordering::Acquire));

        wh.update_remote_dir(ListDirResp {
            current_path: String::new(),
            parent_path: None,
            entries: vec![RemoteDirEntry {
                name: "Desktop".to_owned(),
                full_path: r"C:\Users\Demo\Desktop".to_owned(),
                is_dir: true,
                size: 0,
                modified_unix: 0,
            }],
            error: Some("partial error".to_owned()),
        });
        assert!(!wh.shared.remote_dir_loaded_once.load(Ordering::Acquire));

        // Non-empty error-free listing marks `remote_dir_loaded_once == true`.
        wh.update_remote_dir(ListDirResp {
            current_path: String::new(),
            parent_path: None,
            entries: vec![RemoteDirEntry {
                name: "Desktop".to_owned(),
                full_path: r"C:\Users\Demo\Desktop".to_owned(),
                is_dir: true,
                size: 0,
                modified_unix: 0,
            }],
            error: None,
        });
        assert!(wh.shared.remote_dir_loaded_once.load(Ordering::Acquire));

        // Navigating into a legitimate empty subfolder keeps `remote_dir_loaded_once == true`
        // so reopening the Files overlay does not reset the user back to roots.
        wh.update_remote_dir(ListDirResp {
            current_path: r"C:\Users\Test\Empty".to_owned(),
            parent_path: Some(r"C:\Users\Test".to_owned()),
            entries: Vec::new(),
            error: None,
        });
        assert!(wh.shared.remote_dir_loaded_once.load(Ordering::Acquire));

        // Subsequent error resets it back to false.
        wh.set_remote_dir_error("stream closed");
        assert!(!wh.shared.remote_dir_loaded_once.load(Ordering::Acquire));
    }

    #[test]
    fn clipboard_history_tracks_synced_entries_urls_scroll_and_clear() {
        let wh = test_window_handle();
        let id_local = wh
            .record_clipboard_history("https://github.com/velox/remote", false)
            .expect("record local url");
        let id_remote = wh
            .record_clipboard_history("Nota dal PC controllato", true)
            .expect("record remote text");
        let id_bad_url = wh
            .record_clipboard_history("javascript:alert(1)", true)
            .expect("record non-http string");
        assert!(id_bad_url > id_remote && id_remote > id_local);

        let list = wh.shared.clipboard_overlay_list();
        assert_eq!(list.entries.len(), 3);
        // Most recent first.
        assert_eq!(list.entries[0].id, id_bad_url);
        assert!(!list.entries[0].is_safe_url);
        assert!(list.entries[0].from_remote);
        assert_eq!(list.entries[1].id, id_remote);
        assert!(!list.entries[1].is_safe_url);
        assert!(list.entries[1].from_remote);
        assert_eq!(list.entries[2].id, id_local);
        assert!(list.entries[2].is_safe_url);
        assert!(!list.entries[2].from_remote);

        // Push 22 more entries -> cap stays at 20, scroll offset clamps safely.
        for i in 0..22 {
            assert!(wh
                .record_clipboard_history(&format!("clip #{i}"), i % 2 == 0)
                .is_some());
        }
        wh.shared
            .clipboard_scroll_offset
            .store(99, Ordering::Release);
        let capped = wh.shared.clipboard_overlay_list();
        assert_eq!(capped.entries.len(), 20);
        assert_eq!(
            capped.scroll_offset,
            20usize.saturating_sub(CLIPBOARD_LIST_VISIBLE_ROWS)
        );

        // Clear wipes all entries and resets scroll offset.
        assert!(wh.clear_clipboard_history());
        assert!(!wh.clear_clipboard_history());
        let empty = wh.shared.clipboard_overlay_list();
        assert!(empty.entries.is_empty());
        assert_eq!(empty.scroll_offset, 0);

        // ClipboardV2 source enrichment deduplicates against legacy ClipboardReceived without
        // overwriting local clips.
        wh.shared
            .record_clipboard_history_with_source("hello from host", true, None)
            .expect("legacy remote");
        assert!(wh
            .shared
            .enrich_remote_clipboard_source("hello from host", "Cosmin-Fisso"));
        let enriched = wh.shared.clipboard_overlay_list();
        assert_eq!(enriched.entries.len(), 1);
        assert_eq!(
            enriched.entries[0].source_device.as_deref(),
            Some("Cosmin-Fisso")
        );

        // Local entry must never be flipped to remote by enrich_remote_clipboard_source.
        wh.shared
            .record_clipboard_history_with_source("local secret", false, None)
            .expect("local clip");
        assert!(!wh
            .shared
            .enrich_remote_clipboard_source("local secret", "SpoofedHost"));
        let after_local = wh.shared.clipboard_overlay_list();
        assert_eq!(after_local.entries.len(), 2);
        assert!(!after_local.entries[0].from_remote);
        assert_eq!(after_local.entries[0].source_device, None);
    }

    #[test]
    fn cursor_shape_validation_bgra_swizzle_and_1bpp_mask_work() {
        let valid = CursorShapeData {
            visible: true,
            width: 2,
            height: 2,
            hotspot_x: 1,
            hotspot_y: 0,
            shape_hash: 42,
            // RGBA pixels: red opaque, green transparent, blue semi, white opaque
            rgba: vec![
                255, 0, 0, 255,
                0, 255, 0, 0,
                0, 0, 255, 128,
                255, 255, 255, 255,
            ],
        };
        assert!(validate_cursor_shape_rgba(&valid));

        let mut bgra = vec![0u8; valid.rgba.len()];
        convert_rgba_to_bgra(&valid.rgba, &mut bgra);
        assert_eq!(
            bgra,
            vec![
                0, 0, 255, 255,
                0, 255, 0, 0,
                255, 0, 0, 128,
                255, 255, 255, 255,
            ]
        );

        let mask = build_cursor_and_mask_1bpp(&valid.rgba, 2, 2);
        // 2px wide -> 2 bytes per WORD-aligned row * 2 rows = 4 bytes.
        assert_eq!(mask.len(), 4);
        // Row 0: pixel 0 alpha=255 (bit0=0), pixel 1 alpha=0 (bit1=1 -> 0x40).
        assert_eq!(mask[0], 0x40);
        // Row 1: both pixels alpha>0 -> 0x00.
        assert_eq!(mask[2], 0x00);

        // Hidden, 0x0, >64x64, or mismatched RGBA lengths must fail validation cleanly.
        assert!(!validate_cursor_shape_rgba(&CursorShapeData {
            visible: false,
            ..valid.clone()
        }));
        assert!(!validate_cursor_shape_rgba(&CursorShapeData {
            width: 0,
            height: 2,
            rgba: Vec::new(),
            ..valid.clone()
        }));
        assert!(!validate_cursor_shape_rgba(&CursorShapeData {
            width: MAX_CURSOR_SHAPE_DIM + 1,
            height: 2,
            rgba: vec![0u8; ((MAX_CURSOR_SHAPE_DIM as usize) + 1) * 2 * 4],
            ..valid.clone()
        }));
        assert!(!validate_cursor_shape_rgba(&CursorShapeData {
            rgba: vec![0u8; 12],
            ..valid
        }));
    }

    #[test]
    fn window_handle_tracks_reconnecting_cancel_and_laser_pings() {
        let wh = test_window_handle();
        assert!(!wh.is_user_close_requested());
        assert!(!wh.is_reconnect_cancelled());
        assert_eq!(wh.shared.reconnecting_state(), None);

        wh.push_laser_ping(32_000, 16_000, 2);
        assert_eq!(
            wh.shared.laser_pings.lock().expect("lock").len(),
            1
        );

        // Entering reconnecting state clears transient pings and exposes attempt tuple.
        wh.set_reconnecting(Some((1, 4)));
        assert_eq!(wh.shared.reconnecting_state(), Some((1, 4)));
        assert_eq!(
            wh.shared.laser_pings.lock().expect("lock").len(),
            0
        );

        wh.set_privacy_mode_active(true);
        wh.set_chroma_mode(ChromaMode::Sharp444);
        let (prof, chroma, priv_on, disp) = wh.live_session_prefs();
        assert_eq!(prof, QualityProfile::Auto);
        assert_eq!(chroma, ChromaMode::Sharp444);
        assert!(priv_on);
        assert_eq!(disp, 0);

        wh.mark_user_close_requested();
        assert!(wh.is_user_close_requested());
        assert!(wh.is_reconnect_cancelled());
    }
}
