//! Lightweight native Direct2D + DirectWrite in-session Overlay Menu ("Aether Glass"),
//! discreet `V` badge, Reconnecting banner, Co-op Laser Pointer layer, and integrated
//! `File & Progetti (Ag-Sync)` transfer & remote browser panel.
//!
//! Rendered into owned `WS_POPUP | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`
//! windows composited directly by DWM via `UpdateLayeredWindow` (`D2D1_ALPHA_MODE_PREMULTIPLIED`),
//! guaranteeing:
//! - Zero WebView / Electron overhead and zero interference with DXGI `FLIP_DISCARD` rendering
//! - Never steals keyboard focus from the viewer window (`WS_EX_NOACTIVATE` + `MA_NOACTIVATE`)
//! - Stays properly anchored on top in both Windowed mode (default) and Borderless Fullscreen (`F11`)
//! - Aether Glass visual identity (`rgba(21, 21, 24, 0.90)` translucent graphite glass,
//!   `rgba(235, 242, 255, 0.062/0.105)` veils, `1px` `rgba(255, 255, 255, 0.12)` hairline border,
//!   `rgba(255, 255, 255, 0.18)` top specular rim, Aether Sky `#6EB5FF` accent, coherent soft drop
//!   shadow, `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`, and 150ms Quiet-When-Idle ease-out
//!   micro-animations) matching the Windows 11 Velox Dashboard and Android Aether Glass theme.

use std::time::{Duration, Instant};

use velox_core::abr::QualityProfile;
use velox_core::clipboard_history::ClipboardHistoryEntry;
use velox_core::file_sync::{FileTransferDirection, FileTransferProgress, RemoteDirEntry};
use velox_core::protocol::{validate_safe_http_url, ChromaMode, DisplayInfo, PlatformKind};
use velox_core::stats::SessionStats;

use crate::input_map::{format_overlay_stats_line, HudTelemetry};
#[cfg(windows)]
use crate::input_map::VideoRect;

/// Floating Aether Glass collapsed toolbar height in DIPs (`radius: 999px` full capsule).
pub const TOOLBAR_HEIGHT_DIP: f32 = 38.0;
/// Top anchor margin for the revealed floating toolbar & expanded overlay menus in DIPs.
pub const TOOLBAR_TOP_MARGIN_DIP: f32 = 10.0;
/// Thin translucent auto-hide handle width in DIPs when the floating toolbar is hidden.
pub const TOOLBAR_HANDLE_WIDTH_DIP: f32 = 48.0;
/// Thin translucent auto-hide handle visual bar height in DIPs.
pub const TOOLBAR_HANDLE_HEIGHT_DIP: f32 = 5.0;
/// Compact hit-test height in DIPs around the centered `48×5` hidden handle.
pub const TOOLBAR_HANDLE_HIT_HEIGHT_DIP: f32 = 14.0;
/// Viewer client width breakpoint in DIPs below which secondary toolbar pills hide cleanly.
pub const TOOLBAR_COMPACT_BREAKPOINT_DIP: f32 = 680.0;
/// Top edge vertical hotzone height in DIPs that auto-reveals the floating toolbar on hover.
pub const TOOLBAR_TOP_HOTZONE_Y_DIP: f32 = 18.0;
/// Extra horizontal margin on each side of the centered toolbar for top-edge reveal detection.
pub const TOOLBAR_TOP_HOTZONE_MARGIN_X_DIP: f32 = 32.0;
/// Default viewer width in DIPs used when client bounds are not yet known.
pub const TOOLBAR_DEFAULT_VIEWER_WIDTH_DIP: f32 = 1280.0;
/// Discreet collapsed `V` badge size in DIPs (used for toast / transfer compact bars).
pub const BADGE_SIZE_DIP: f32 = 34.0;
/// Gap between the collapsed `V` badge and the adjacent toast pill in DIPs.
pub const BADGE_GAP_DIP: f32 = 6.0;
/// Collapsed compact transfer progress pill width when an Ag-Sync transfer is running.
pub const BADGE_TRANSFER_WIDTH_DIP: f32 = 168.0;
/// Collapsed compact toast pill width shown next to `V` when a notification toast is active.
pub const BADGE_TOAST_WIDTH_DIP: f32 = 256.0;
/// Total collapsed toast toolbar width (`V` + gap + toast pill) in DIPs (`296.0`).
pub const BADGE_TOAST_TOTAL_WIDTH_DIP: f32 =
    BADGE_SIZE_DIP + BADGE_GAP_DIP + BADGE_TOAST_WIDTH_DIP;
/// Floating Aether Glass reconnecting pill width in DIPs.
pub const BADGE_RECONNECT_WIDTH_DIP: f32 = 348.0;
/// Floating Aether Glass reconnecting pill height in DIPs.
pub const BADGE_RECONNECT_HEIGHT_DIP: f32 = 38.0;
/// Expanded Main Overlay Menu width in DIPs.
pub const MENU_WIDTH_DIP: f32 = 304.0;
/// Expanded `File & Progetti (Ag-Sync)` panel width in DIPs.
pub const FILES_MENU_WIDTH_DIP: f32 = 360.0;
/// Expanded `Cronologia Appunti` panel width in DIPs.
pub const CLIPBOARD_MENU_WIDTH_DIP: f32 = 360.0;
/// Visible rows in the scrollable remote host file browser.
pub const REMOTE_LIST_VISIBLE_ROWS: usize = 8;
/// Visible rows in the scrollable clipboard history list.
pub const CLIPBOARD_LIST_VISIBLE_ROWS: usize = 10;
/// Lifetime of a co-op laser pointer pulse ring before fading out completely.
pub const LASER_PING_TTL: Duration = Duration::from_millis(1_800);
/// Maximum concurrent active co-op laser pings retained in the overlay layer.
pub const MAX_ACTIVE_LASER_PINGS: usize = 16;
/// Duration of Aether Glass micro-animations (panel reveal, smooth hover, toast & reconnect).
pub const OVERLAY_ANIM_DURATION: Duration = Duration::from_millis(150);
/// Vertical slide-in travel distance in DIPs for panel, banner, and toast entrances.
pub const OVERLAY_SLIDE_IN_DIP: f32 = 6.0;

/// Cubic ease-out curve (`0.0..=1.0 -> 0.0..=1.0`) for snappy Aether Glass transitions.
#[cfg_attr(not(windows), allow(dead_code))]
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ScalarAnim {
    from: f32,
    to: f32,
    value: f32,
    started_at: Option<Instant>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl ScalarAnim {
    const fn settled(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            value,
            started_at: None,
        }
    }

    fn start(&mut self, from: f32, to: f32, now: Instant) {
        if (from - to).abs() < 1e-4 {
            self.from = to;
            self.to = to;
            self.value = to;
            self.started_at = None;
            return;
        }
        self.from = from;
        self.to = to;
        self.value = from;
        self.started_at = Some(now);
    }

    fn settle(&mut self, target: f32) {
        self.from = target;
        self.to = target;
        self.value = target;
        self.started_at = None;
    }

    #[inline]
    fn is_active(&self) -> bool {
        self.started_at.is_some()
    }

    fn advance(&mut self, now: Instant) -> bool {
        let Some(started) = self.started_at else {
            return false;
        };
        let elapsed = now.saturating_duration_since(started);
        if elapsed >= OVERLAY_ANIM_DURATION {
            self.from = self.to;
            self.value = self.to;
            self.started_at = None;
            return true;
        }
        let raw = elapsed.as_secs_f32() / OVERLAY_ANIM_DURATION.as_secs_f32();
        let eased = ease_out_cubic(raw);
        self.value = self.from + (self.to - self.from) * eased;
        true
    }
}

/// Latency tier for the live `RTT ms · FPS` badge in the Floating Toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarLatencyTier {
    Unknown,
    Good,
    Warn,
    Bad,
}

/// Formats the compact live `RTT ms · FPS` badge and computes its latency color tier:
/// - `< 25 ms` -> [`ToolbarLatencyTier::Good`] (emerald green)
/// - `25..65 ms` -> [`ToolbarLatencyTier::Warn`] (amber)
/// - `>= 65 ms` -> [`ToolbarLatencyTier::Bad`] (soft red)
pub fn format_toolbar_rtt_fps_badge(stats: Option<SessionStats>) -> (String, ToolbarLatencyTier) {
    let Some(s) = stats else {
        return ("-- ms".to_owned(), ToolbarLatencyTier::Unknown);
    };
    let rtt = s.rtt_ms.max(0.0);
    let rtt_rounded = rtt.round().min(9_999.0) as u32;
    let fps_rounded = s.fps.max(0.0).round().min(999.0) as u32;
    let tier = if rtt < 25.0 {
        ToolbarLatencyTier::Good
    } else if rtt < 65.0 {
        ToolbarLatencyTier::Warn
    } else {
        ToolbarLatencyTier::Bad
    };
    (format!("{rtt_rounded} ms · {fps_rounded}"), tier)
}

/// Returns `true` when `(dip_x, dip_y)` lies inside the top-center reveal hotzone
/// (`y <= 18 DIP` within the centered toolbar width + horizontal margin).
#[inline]
pub fn is_in_toolbar_reveal_hotzone(
    dip_x: f32,
    dip_y: f32,
    viewer_width_dip: f32,
    toolbar_width_dip: f32,
) -> bool {
    if dip_y < 0.0 || dip_y > TOOLBAR_TOP_HOTZONE_Y_DIP || viewer_width_dip <= 0.0 {
        return false;
    }
    let center_x = viewer_width_dip * 0.5;
    let half_zone = toolbar_width_dip.max(TOOLBAR_HANDLE_WIDTH_DIP) * 0.5
        + TOOLBAR_TOP_HOTZONE_MARGIN_X_DIP;
    (dip_x - center_x).abs() <= half_zone
}

/// Deterministic 150ms cubic ease-out micro-animation state for the Aether Glass Overlay.
///
/// Tracks:
/// - Panel / view / reconnecting banner entrance (`alpha: 0.0 -> 1.0`, vertical slide `-6 -> 0 DIP`)
/// - Toast appearance (`alpha: 0.0 -> 1.0`, vertical slide `-6 -> 0 DIP`)
/// - Auto-hide Floating Toolbar reveal (`toolbar_reveal_t: 0.0 = hidden handle .. 1.0 = full bar`)
/// - Smooth button/row hover (`hover_t: 0.0..=1.0`, including cross-fade out on previous item)
///
/// Guaranteed to settle to `is_animating() == false` within [`OVERLAY_ANIM_DURATION`] (`150ms`)
/// so the Win32 `16ms` timer is killed immediately (0.0% CPU when idle).
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayAnimState {
    panel: ScalarAnim,
    toast: ScalarAnim,
    toolbar_reveal: ScalarAnim,
    hover_action: Option<OverlayAction>,
    hover_in: ScalarAnim,
    prev_hover_action: Option<OverlayAction>,
    hover_out: ScalarAnim,
}

impl Default for OverlayAnimState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
impl OverlayAnimState {
    /// Creates an idle (settled) animation state (`is_animating() == false`, toolbar revealed).
    pub const fn new() -> Self {
        Self {
            panel: ScalarAnim::settled(1.0),
            toast: ScalarAnim::settled(1.0),
            toolbar_reveal: ScalarAnim::settled(1.0),
            hover_action: None,
            hover_in: ScalarAnim::settled(0.0),
            prev_hover_action: None,
            hover_out: ScalarAnim::settled(0.0),
        }
    }

    /// Returns `true` only while at least one micro-animation track is actively running.
    #[inline]
    pub fn is_animating(&self) -> bool {
        self.panel.is_active()
            || self.toast.is_active()
            || self.toolbar_reveal.is_active()
            || self.hover_in.is_active()
            || self.hover_out.is_active()
    }

    /// Starts a 150ms ease-out reveal (`0.0 -> 1.0`) or auto-hide (`1.0 -> 0.0`) transition
    /// for the Floating Toolbar. No-op if already targeting the same state.
    pub fn set_toolbar_revealed(&mut self, revealed: bool, now: Instant) {
        let target = if revealed { 1.0 } else { 0.0 };
        if (self.toolbar_reveal.to - target).abs() < 1e-4 {
            return;
        }
        let _ = self.toolbar_reveal.advance(now);
        self.toolbar_reveal.start(self.toolbar_reveal.value, target, now);
    }

    /// Immediately settles `toolbar_reveal_t` to `1.0` (visible) or `0.0` (hidden handle).
    pub fn settle_toolbar_reveal(&mut self, revealed: bool) {
        self.toolbar_reveal.settle(if revealed { 1.0 } else { 0.0 });
    }

    /// Current Floating Toolbar reveal factor (`0.0` = hidden handle, `1.0` = full toolbar).
    #[inline]
    pub fn toolbar_reveal_t(&self) -> f32 {
        self.toolbar_reveal.value.clamp(0.0, 1.0)
    }

    /// Starts a 150ms ease-out entrance (`alpha 0.0 -> 1.0`, `slide -6 -> 0 DIP`) for panel
    /// open, view transition, or reconnecting banner appearance.
    pub fn trigger_panel_entrance(&mut self, now: Instant) {
        self.panel.start(0.0, 1.0, now);
    }

    /// Immediately settles the panel entrance to full opacity (`1.0`) and `0.0 DIP` offset.
    pub fn settle_panel(&mut self) {
        self.panel.settle(1.0);
    }

    /// Starts a 150ms ease-out entrance (`alpha 0.0 -> 1.0`, `slide -6 -> 0 DIP`) for a toast.
    pub fn trigger_toast_entrance(&mut self, now: Instant) {
        self.toast.start(0.0, 1.0, now);
    }

    /// Updates the hovered hit target and smoothly eases `hover_t` (`0.0..=1.0`), cross-fading
    /// the previously hovered target back down to `0.0`.
    pub fn set_hovered(&mut self, next: Option<OverlayAction>, now: Instant) -> bool {
        let _ = self.hover_in.advance(now);
        let _ = self.hover_out.advance(now);
        if !self.hover_out.is_active() && self.hover_out.value <= 0.001 {
            self.prev_hover_action = None;
        }
        if next == self.hover_action {
            return false;
        }

        let old_action = self.hover_action;
        let old_in_val = self.hover_in.value.clamp(0.0, 1.0);

        match next {
            Some(target) => {
                let start_val = if self.prev_hover_action == Some(target) {
                    self.hover_out.value.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if let Some(prev) = old_action {
                    if old_in_val > 0.01 {
                        self.prev_hover_action = Some(prev);
                        self.hover_out.start(old_in_val, 0.0, now);
                    } else {
                        self.prev_hover_action = None;
                        self.hover_out.settle(0.0);
                    }
                } else if self.prev_hover_action == Some(target) {
                    self.prev_hover_action = None;
                    self.hover_out.settle(0.0);
                }
                self.hover_action = Some(target);
                self.hover_in.start(start_val, 1.0, now);
            }
            None => {
                if let Some(prev) = old_action {
                    if old_in_val > 0.01 {
                        self.prev_hover_action = Some(prev);
                        self.hover_out.start(old_in_val, 0.0, now);
                    } else {
                        self.prev_hover_action = None;
                        self.hover_out.settle(0.0);
                    }
                }
                self.hover_action = None;
                self.hover_in.settle(0.0);
            }
        }
        true
    }

    /// Clears hover highlights immediately (e.g. when switching overlay views or closing menu).
    pub fn clear_hover(&mut self) {
        self.hover_action = None;
        self.hover_in.settle(0.0);
        self.prev_hover_action = None;
        self.hover_out.settle(0.0);
    }

    /// Immediately settles all tracks (called when owner window hides/minimizes to guarantee 0% CPU).
    pub fn settle_all(&mut self) {
        self.panel.settle(1.0);
        self.toast.settle(1.0);
        let toolbar_target = self.toolbar_reveal.to;
        self.toolbar_reveal.settle(toolbar_target);
        self.clear_hover();
    }

    /// Advances all active tracks to `now`. Returns `true` when at least one track changed and
    /// requires a repaint (including the final settled frame).
    pub fn tick(&mut self, now: Instant) -> bool {
        let mut dirty = false;
        dirty |= self.panel.advance(now);
        dirty |= self.toast.advance(now);
        dirty |= self.toolbar_reveal.advance(now);
        dirty |= self.hover_in.advance(now);
        dirty |= self.hover_out.advance(now);
        if !self.hover_out.is_active() && self.hover_out.value <= 0.001 {
            self.prev_hover_action = None;
        }
        dirty
    }

    /// Current panel / banner fade alpha (`0.0..=1.0`, settled at `1.0`).
    #[inline]
    pub fn panel_alpha(&self) -> f32 {
        self.panel.value.clamp(0.0, 1.0)
    }

    /// Current vertical slide-in offset in DIPs (`-6.0..=0.0`, settled at `0.0`).
    #[inline]
    pub fn panel_slide_y_dip(&self) -> f32 {
        -(1.0 - self.panel_alpha()) * OVERLAY_SLIDE_IN_DIP
    }

    /// Current toast fade alpha (`0.0..=1.0`, settled at `1.0`).
    #[inline]
    pub fn toast_alpha(&self) -> f32 {
        self.toast.value.clamp(0.0, 1.0)
    }

    /// Current toast vertical slide-in offset in DIPs (`-6.0..=0.0`, settled at `0.0`).
    #[inline]
    pub fn toast_slide_y_dip(&self) -> f32 {
        -(1.0 - self.toast_alpha()) * OVERLAY_SLIDE_IN_DIP
    }

    /// Returns the smooth `0.0..=1.0` hover blend factor for `action`.
    #[inline]
    pub fn hover_factor(&self, action: OverlayAction) -> f32 {
        if self.hover_action == Some(action) {
            self.hover_in.value.clamp(0.0, 1.0)
        } else if self.prev_hover_action == Some(action) {
            self.hover_out.value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// Active hovered element interpolation factor (`0.0..=1.0`).
    #[cfg(test)]
    #[inline]
    pub fn hover_t(&self) -> f32 {
        self.hover_in.value.clamp(0.0, 1.0)
    }
}

/// Single co-op laser pointer ping rendered as glowing concentric pulse rings over the video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaserPing {
    pub x_norm: u16,
    pub y_norm: u16,
    pub color_idx: u8,
    pub created_at: Instant,
}

/// Bounded, auto-expiring store for active co-op laser pings (`TTL = 1.8s`, cap `16`).
#[derive(Debug, Default)]
pub struct LaserPingStore {
    pings: Vec<LaserPing>,
}

impl LaserPingStore {
    pub fn push(&mut self, x_norm: u16, y_norm: u16, color_idx: u8, now: Instant) {
        self.prune(now);
        if self.pings.len() >= MAX_ACTIVE_LASER_PINGS {
            let overflow = self.pings.len() + 1 - MAX_ACTIVE_LASER_PINGS;
            self.pings.drain(0..overflow);
        }
        self.pings.push(LaserPing {
            x_norm,
            y_norm,
            color_idx: color_idx % 8,
            created_at: now,
        });
    }

    pub fn prune(&mut self, now: Instant) -> bool {
        self.pings
            .retain(|p| now.saturating_duration_since(p.created_at) < LASER_PING_TTL);
        !self.pings.is_empty()
    }

    pub fn snapshot(&mut self, now: Instant) -> Vec<LaserPing> {
        self.prune(now);
        self.pings.clone()
    }

    pub fn clear(&mut self) {
        self.pings.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.pings.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DipRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl DipRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= (self.x + self.w) && py >= self.y && py <= (self.y + self.h)
    }

    #[cfg(test)]
    pub fn intersects(&self, other: &Self) -> bool {
        let eps = 0.01f32;
        self.x + eps < other.x + other.w
            && other.x + eps < self.x + self.w
            && self.y + eps < other.y + other.h
            && other.y + eps < self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitRegion {
    pub rect: DipRect,
    pub action: OverlayAction,
}

/// Active view inside the expanded in-session Overlay Menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayView {
    #[default]
    Main,
    Files,
    Clipboard,
}

/// Lightweight view-model item for a single clipboard history entry rendered in
/// [`OverlayView::Clipboard`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayClipboardItem {
    pub id: u64,
    pub preview: String,
    pub from_remote: bool,
    pub source_device: Option<String>,
    pub is_safe_url: bool,
}

impl OverlayClipboardItem {
    pub fn from_entry(entry: &ClipboardHistoryEntry) -> Self {
        Self {
            id: entry.id,
            preview: entry.preview.clone(),
            from_remote: entry.from_remote,
            source_device: entry.source_device.clone(),
            is_safe_url: validate_safe_http_url(&entry.text).is_ok(),
        }
    }
}

/// Scrollable clipboard history snapshot rendered in [`OverlayView::Clipboard`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OverlayClipboardList {
    pub entries: Vec<OverlayClipboardItem>,
    pub scroll_offset: usize,
}

impl OverlayClipboardList {
    pub fn clamped_scroll(&self) -> usize {
        let max_scroll = self.entries.len().saturating_sub(CLIPBOARD_LIST_VISIBLE_ROWS);
        self.scroll_offset.min(max_scroll)
    }

    pub fn visible_slice(&self) -> (usize, &[OverlayClipboardItem]) {
        let start = self.clamped_scroll();
        let end = (start + CLIPBOARD_LIST_VISIBLE_ROWS).min(self.entries.len());
        (start, &self.entries[start..end])
    }
}

/// Interactive resolution selection button inside the Overlay Menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayResolutionChoice {
    KeepHost,
    MatchClient,
    Fixed1080p,
}

/// Live or most recent Ag-Sync file transfer state rendered in both the collapsed pill and
/// the `File & Progetti` Overlay view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OverlayTransferStatus {
    pub active: bool,
    pub direction: Option<FileTransferDirection>,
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
    pub toast_text: Option<String>,
}

impl OverlayTransferStatus {
    pub fn from_progress(p: FileTransferProgress) -> Self {
        Self {
            active: !p.finished,
            direction: Some(p.direction),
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
            toast_text: None,
        }
    }

    pub fn progress_fraction(&self) -> f32 {
        if self.finished {
            return if self.success { 1.0 } else { 0.0 };
        }
        if self.total_bytes > 0 {
            ((self.bytes_done as f64) / (self.total_bytes as f64)).clamp(0.0, 1.0) as f32
        } else if self.total_files > 0 {
            (f64::from(self.files_done) / f64::from(self.total_files)).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }

    pub fn percent(&self) -> u8 {
        (self.progress_fraction() * 100.0).round().clamp(0.0, 100.0) as u8
    }

    pub fn compact_badge_text(&self) -> String {
        let arrow = match self.direction {
            Some(FileTransferDirection::Download) => "↓",
            _ => "↑",
        };
        let pct = self.percent();
        if self.bytes_per_sec > 0 {
            format!("{arrow} {pct}% · {}", format_transfer_speed(self.bytes_per_sec))
        } else {
            format!("{arrow} {pct}%")
        }
    }

    /// Returns the trimmed non-empty toast text when a transient overlay notification is active.
    pub fn active_toast(&self) -> Option<&str> {
        self.toast_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// Remote directory listing displayed in the `Scarica da Host ←` browser.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteDirListing {
    pub current_path: String,
    pub parent_path: Option<String>,
    pub entries: Vec<RemoteDirEntry>,
    pub loading: bool,
    pub error: Option<String>,
    pub scroll_offset: usize,
}

impl RemoteDirListing {
    pub fn clamped_scroll(&self) -> usize {
        let max_scroll = self.entries.len().saturating_sub(REMOTE_LIST_VISIBLE_ROWS);
        self.scroll_offset.min(max_scroll)
    }

    pub fn visible_slice(&self) -> (usize, &[RemoteDirEntry]) {
        let start = self.clamped_scroll();
        let end = (start + REMOTE_LIST_VISIBLE_ROWS).min(self.entries.len());
        (start, &self.entries[start..end])
    }
}

pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_transfer_speed(bytes_per_sec: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    let bps = bytes_per_sec as f64;
    if bps >= MB {
        format!("{:.1} MB/s", bps / MB)
    } else if bps >= KB {
        format!("{:.0} KB/s", bps / KB)
    } else {
        format!("{bytes_per_sec} B/s")
    }
}

/// Actions dispatched from the Overlay popup back to the viewer window via `PostMessageW`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayAction {
    ToggleMenu,
    CloseMenu,
    SetProfile(QualityProfile),
    SwitchDisplay(u8),
    SetResolution(OverlayResolutionChoice),
    ToggleVsync,
    ToggleRelativeMouse,
    ToggleImmersiveKeys,
    ToggleAudioMute,
    ToggleFullscreen,
    SendCtrlAltDel,
    Disconnect,
    // Ag-Sync v0.9.0 actions
    OpenFilesView,
    BackToMainView,
    SendFiles,
    SendFolder,
    ToggleSmartExclude,
    CancelTransfer,
    OpenReceivedFolder,
    BrowseRemoteRoot,
    BrowseRemoteParent,
    BrowseScrollUp,
    BrowseScrollDown,
    BrowseOpenEntry(u16),
    PullRemoteEntry(u16),
    // Clipboard History + ReZume OpenUrl v0.18.0 actions
    OpenClipboardView,
    SendHistoryClip(u64),
    OpenHistoryUrl(u64),
    ClearClipboardHistory,
    ClipboardScrollUp,
    ClipboardScrollDown,
    // Parsec Warp + TwinDesk Killer v0.20.0 actions
    TogglePrivacyMode,
    ToggleMicrophone,
    ToggleChroma444,
    // Co-op Laser Pointer & Auto-Reconnect v0.22.0 actions
    ToggleLaserMode,
    CancelReconnect,
    // Aether Glass Auto-Hide Floating Toolbar actions
    RevealToolbar,
}

/// Encodes an [`OverlayAction`] into `(WPARAM, LPARAM)` for lock-free `PostMessageW` delivery.
pub const fn encode_overlay_action(action: OverlayAction) -> (usize, isize) {
    match action {
        OverlayAction::ToggleMenu => (1, 0),
        OverlayAction::CloseMenu => (2, 0),
        OverlayAction::SetProfile(QualityProfile::CellularLow) => (3, 1),
        OverlayAction::SetProfile(QualityProfile::Auto) => (3, 2),
        OverlayAction::SetProfile(QualityProfile::Balanced) => (3, 3),
        OverlayAction::SetProfile(QualityProfile::LanUltra) => (3, 4),
        OverlayAction::SetProfile(QualityProfile::Ultra120) => (3, 5),
        OverlayAction::SwitchDisplay(idx) => (4, idx as isize),
        OverlayAction::SetResolution(OverlayResolutionChoice::KeepHost) => (5, 0),
        OverlayAction::SetResolution(OverlayResolutionChoice::MatchClient) => (5, 1),
        OverlayAction::SetResolution(OverlayResolutionChoice::Fixed1080p) => (5, 2),
        OverlayAction::ToggleVsync => (6, 0),
        OverlayAction::ToggleRelativeMouse => (7, 0),
        OverlayAction::ToggleImmersiveKeys => (8, 0),
        OverlayAction::ToggleAudioMute => (9, 0),
        OverlayAction::ToggleFullscreen => (10, 0),
        OverlayAction::SendCtrlAltDel => (11, 0),
        OverlayAction::Disconnect => (12, 0),
        OverlayAction::OpenFilesView => (13, 0),
        OverlayAction::BackToMainView => (14, 0),
        OverlayAction::SendFiles => (15, 0),
        OverlayAction::SendFolder => (16, 0),
        OverlayAction::ToggleSmartExclude => (17, 0),
        OverlayAction::CancelTransfer => (18, 0),
        OverlayAction::OpenReceivedFolder => (19, 0),
        OverlayAction::BrowseRemoteRoot => (20, 0),
        OverlayAction::BrowseRemoteParent => (21, 0),
        OverlayAction::BrowseScrollUp => (22, 0),
        OverlayAction::BrowseScrollDown => (23, 0),
        OverlayAction::BrowseOpenEntry(idx) => (24, idx as isize),
        OverlayAction::PullRemoteEntry(idx) => (25, idx as isize),
        OverlayAction::OpenClipboardView => (26, 0),
        OverlayAction::SendHistoryClip(id) => (27, id as isize),
        OverlayAction::OpenHistoryUrl(id) => (28, id as isize),
        OverlayAction::ClearClipboardHistory => (29, 0),
        OverlayAction::ClipboardScrollUp => (30, 0),
        OverlayAction::ClipboardScrollDown => (31, 0),
        OverlayAction::TogglePrivacyMode => (32, 0),
        OverlayAction::ToggleMicrophone => (33, 0),
        OverlayAction::ToggleChroma444 => (34, 0),
        OverlayAction::ToggleLaserMode => (35, 0),
        OverlayAction::CancelReconnect => (36, 0),
        OverlayAction::RevealToolbar => (37, 0),
    }
}

/// Decodes `(WPARAM, LPARAM)` back into an [`OverlayAction`].
pub const fn decode_overlay_action(wparam: usize, lparam: isize) -> Option<OverlayAction> {
    match wparam {
        1 => Some(OverlayAction::ToggleMenu),
        2 => Some(OverlayAction::CloseMenu),
        3 => match lparam {
            1 => Some(OverlayAction::SetProfile(QualityProfile::CellularLow)),
            2 => Some(OverlayAction::SetProfile(QualityProfile::Auto)),
            3 => Some(OverlayAction::SetProfile(QualityProfile::Balanced)),
            4 => Some(OverlayAction::SetProfile(QualityProfile::LanUltra)),
            5 => Some(OverlayAction::SetProfile(QualityProfile::Ultra120)),
            _ => None,
        },
        4 => {
            if lparam >= 0 && lparam <= u8::MAX as isize {
                Some(OverlayAction::SwitchDisplay(lparam as u8))
            } else {
                None
            }
        }
        5 => match lparam {
            0 => Some(OverlayAction::SetResolution(
                OverlayResolutionChoice::KeepHost,
            )),
            1 => Some(OverlayAction::SetResolution(
                OverlayResolutionChoice::MatchClient,
            )),
            2 => Some(OverlayAction::SetResolution(
                OverlayResolutionChoice::Fixed1080p,
            )),
            _ => None,
        },
        6 => Some(OverlayAction::ToggleVsync),
        7 => Some(OverlayAction::ToggleRelativeMouse),
        8 => Some(OverlayAction::ToggleImmersiveKeys),
        9 => Some(OverlayAction::ToggleAudioMute),
        10 => Some(OverlayAction::ToggleFullscreen),
        11 => Some(OverlayAction::SendCtrlAltDel),
        12 => Some(OverlayAction::Disconnect),
        13 => Some(OverlayAction::OpenFilesView),
        14 => Some(OverlayAction::BackToMainView),
        15 => Some(OverlayAction::SendFiles),
        16 => Some(OverlayAction::SendFolder),
        17 => Some(OverlayAction::ToggleSmartExclude),
        18 => Some(OverlayAction::CancelTransfer),
        19 => Some(OverlayAction::OpenReceivedFolder),
        20 => Some(OverlayAction::BrowseRemoteRoot),
        21 => Some(OverlayAction::BrowseRemoteParent),
        22 => Some(OverlayAction::BrowseScrollUp),
        23 => Some(OverlayAction::BrowseScrollDown),
        24 => {
            if lparam >= 0 && lparam <= u16::MAX as isize {
                Some(OverlayAction::BrowseOpenEntry(lparam as u16))
            } else {
                None
            }
        }
        25 => {
            if lparam >= 0 && lparam <= u16::MAX as isize {
                Some(OverlayAction::PullRemoteEntry(lparam as u16))
            } else {
                None
            }
        }
        26 => Some(OverlayAction::OpenClipboardView),
        27 => {
            if lparam > 0 {
                Some(OverlayAction::SendHistoryClip(lparam as u64))
            } else {
                None
            }
        }
        28 => {
            if lparam > 0 {
                Some(OverlayAction::OpenHistoryUrl(lparam as u64))
            } else {
                None
            }
        }
        29 => Some(OverlayAction::ClearClipboardHistory),
        30 => Some(OverlayAction::ClipboardScrollUp),
        31 => Some(OverlayAction::ClipboardScrollDown),
        32 => Some(OverlayAction::TogglePrivacyMode),
        33 => Some(OverlayAction::ToggleMicrophone),
        34 => Some(OverlayAction::ToggleChroma444),
        35 => Some(OverlayAction::ToggleLaserMode),
        36 => Some(OverlayAction::CancelReconnect),
        37 => Some(OverlayAction::RevealToolbar),
        _ => None,
    }
}

/// View-model snapshot rendered by the native Overlay popup.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayRenderVm {
    pub host_platform: PlatformKind,
    pub show_button: bool,
    pub menu_open: bool,
    pub toolbar_revealed: bool,
    pub viewer_width_dip: f32,
    pub view: OverlayView,
    pub profile: QualityProfile,
    pub displays: Vec<DisplayInfo>,
    pub active_display: u8,
    pub resolution_choice: OverlayResolutionChoice,
    pub vsync_enabled: bool,
    pub relative_mouse_enabled: bool,
    pub immersive_keys_enabled: bool,
    pub audio_muted: bool,
    pub mic_enabled: bool,
    pub privacy_mode_enabled: bool,
    pub chroma_mode: ChromaMode,
    pub laser_mode_enabled: bool,
    pub reconnecting: Option<(u8, u8)>,
    pub is_fullscreen: bool,
    pub smart_exclude: bool,
    pub transfer: OverlayTransferStatus,
    pub remote_dir: RemoteDirListing,
    pub clipboard_history: OverlayClipboardList,
    pub stats: Option<SessionStats>,
    pub telemetry: HudTelemetry,
}

impl OverlayRenderVm {
    pub fn stats_summary(&self) -> String {
        format_overlay_stats_line(self.stats, self.telemetry)
    }

    /// Number of monitor pills rendered (always at least 1 placeholder `Display 1`).
    pub fn display_slots(&self) -> Vec<(u8, String)> {
        if self.displays.is_empty() {
            return vec![(0, "Display 1".to_owned())];
        }
        self.displays
            .iter()
            .take(8)
            .map(|d| (d.index, format!("Display {}", usize::from(d.index) + 1)))
            .collect()
    }
}

/// Single-source-of-truth DIP layout for the `File & Progetti (Ag-Sync)` view.
#[derive(Debug, Clone, Copy, Default)]
pub struct FilesViewLayout {
    pub hint_rect: DipRect,
    pub send_label_y: f32,
    pub status_label_y: f32,
    pub status_card_rect: DipRect,
    pub progress_track_rect: DipRect,
    pub browse_label_y: f32,
    pub browse_hint_rect: DipRect,
    pub path_pill_rect: DipRect,
    pub list_box_rect: DipRect,
    pub list_start_y: f32,
    pub row_height: f32,
    pub row_gap: f32,
}

/// Single-source-of-truth DIP layout for the `Cronologia Appunti` view.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClipboardViewLayout {
    pub subtitle_rect: DipRect,
    pub hint_rect: DipRect,
    pub list_box_rect: DipRect,
    pub list_start_y: f32,
    pub row_height: f32,
    pub row_gap: f32,
}

impl Default for DipRect {
    fn default() -> Self {
        Self::new(0.0, 0.0, 0.0, 0.0)
    }
}

/// Pure DIP layout descriptor computed identically for rendering and hit-testing.
#[derive(Debug, Clone)]
pub struct OverlayLayout {
    pub width_dip: f32,
    pub height_dip: f32,
    pub stats_rect: DipRect,
    pub toolbar_stats_rect: DipRect,
    pub toolbar_hidden: bool,
    pub toolbar_compact: bool,
    pub quality_label_y: f32,
    pub monitor_label_y: f32,
    pub resolution_label_y: f32,
    pub toggles_label_y: f32,
    pub files_layout: FilesViewLayout,
    pub clipboard_layout: ClipboardViewLayout,
    pub hits: Vec<HitRegion>,
}

/// Computes the next display index in cyclic order for the 1-click toolbar `M1/2` pill.
fn next_cycle_display_index(vm: &OverlayRenderVm) -> u8 {
    if vm.displays.len() >= 2 {
        let pos = vm
            .displays
            .iter()
            .position(|d| d.index == vm.active_display)
            .unwrap_or(0);
        vm.displays[(pos + 1) % vm.displays.len()].index
    } else {
        0
    }
}

/// Computes the revealed Aether Glass Floating Toolbar layout (wide or compact `< 680 DIP`),
/// independent of `vm.toolbar_revealed` so slide-out animations retain exact geometry.
pub fn compute_revealed_toolbar_layout(vm: &OverlayRenderVm) -> OverlayLayout {
    let viewer_w = if vm.viewer_width_dip > 0.0 {
        vm.viewer_width_dip
    } else {
        TOOLBAR_DEFAULT_VIEWER_WIDTH_DIP
    };
    let compact = viewer_w < TOOLBAR_COMPACT_BREAKPOINT_DIP;
    let pad_x = 6.0f32;
    let gap = 4.0f32;
    let pill_h = 28.0f32;
    let pill_y = (TOOLBAR_HEIGHT_DIP - pill_h) * 0.5;
    let mut x = pad_x;
    let mut hits = Vec::with_capacity(10);

    // 1. `V` Menu button
    let v_w = 30.0f32;
    hits.push(HitRegion {
        rect: DipRect::new(x, pill_y, v_w, pill_h),
        action: OverlayAction::ToggleMenu,
    });
    x += v_w + gap;

    // 2. Live `RTT ms · FPS` read-only badge (NOT in `hits`)
    let rtt_w = 76.0f32;
    let toolbar_stats_rect = DipRect::new(x, pill_y, rtt_w, pill_h);
    x += rtt_w + gap;

    // 3. `⇄ File` quick button
    let files_w = 60.0f32;
    hits.push(HitRegion {
        rect: DipRect::new(x, pill_y, files_w, pill_h),
        action: OverlayAction::OpenFilesView,
    });
    x += files_w + gap;

    // 4. `Appunti` (hidden on narrow `< 680 DIP` windows)
    if !compact {
        let clip_w = 70.0f32;
        hits.push(HitRegion {
            rect: DipRect::new(x, pill_y, clip_w, pill_h),
            action: OverlayAction::OpenClipboardView,
        });
        x += clip_w + gap;
    }

    // 5. Audio mute toggle
    let icon_w = 30.0f32;
    hits.push(HitRegion {
        rect: DipRect::new(x, pill_y, icon_w, pill_h),
        action: OverlayAction::ToggleAudioMute,
    });
    x += icon_w + gap;

    // 6. Microphone toggle
    hits.push(HitRegion {
        rect: DipRect::new(x, pill_y, icon_w, pill_h),
        action: OverlayAction::ToggleMicrophone,
    });
    x += icon_w + gap;

    // 7. Co-op Laser toggle (hidden on narrow `< 680 DIP` windows)
    if !compact {
        hits.push(HitRegion {
            rect: DipRect::new(x, pill_y, icon_w, pill_h),
            action: OverlayAction::ToggleLaserMode,
        });
        x += icon_w + gap;
    }

    // 8. Monitor switcher `M1/2` (shown only when `display_count > 1` and wide)
    if !compact && vm.displays.len() > 1 {
        let mon_w = 44.0f32;
        hits.push(HitRegion {
            rect: DipRect::new(x, pill_y, mon_w, pill_h),
            action: OverlayAction::SwitchDisplay(next_cycle_display_index(vm)),
        });
        x += mon_w + gap;
    }

    // 9. Fullscreen toggle (`F11`)
    hits.push(HitRegion {
        rect: DipRect::new(x, pill_y, icon_w, pill_h),
        action: OverlayAction::ToggleFullscreen,
    });
    x += icon_w + gap;

    // 10. Disconnect (`✕` soft red)
    hits.push(HitRegion {
        rect: DipRect::new(x, pill_y, icon_w, pill_h),
        action: OverlayAction::Disconnect,
    });
    x += icon_w + pad_x;

    OverlayLayout {
        width_dip: x,
        height_dip: TOOLBAR_HEIGHT_DIP,
        stats_rect: DipRect::default(),
        toolbar_stats_rect,
        toolbar_hidden: false,
        toolbar_compact: compact,
        quality_label_y: 0.0,
        monitor_label_y: 0.0,
        resolution_label_y: 0.0,
        toggles_label_y: 0.0,
        files_layout: FilesViewLayout::default(),
        clipboard_layout: ClipboardViewLayout::default(),
        hits,
    }
}

/// Computes single-source-of-truth DIP dimensions and hit regions for:
/// - Floating Aether Glass Reconnecting pill (`348×38` DIP) whenever auto-reconnect is active
/// - Auto-Hide Aether Glass Floating Toolbar (top-center capsule when revealed, thin `48×5`
///   centered handle when hidden, `168×34` live progress pill during active transfers, or
///   `296×34` toast bar while a transient transfer toast is active)
/// - Expanded `Main` menu (`304 DIP` wide)
/// - Expanded `Files` (`File & Progetti (Ag-Sync)`) view (`360 DIP` wide)
/// - Expanded `Clipboard` (`Cronologia Appunti`) view (`360 DIP` wide).
pub fn compute_overlay_layout(vm: &OverlayRenderVm) -> OverlayLayout {
    if vm.reconnecting.is_some() {
        let cancel_btn = DipRect::new(BADGE_RECONNECT_WIDTH_DIP - 30.0, 7.0, 24.0, 24.0);
        return OverlayLayout {
            width_dip: BADGE_RECONNECT_WIDTH_DIP,
            height_dip: BADGE_RECONNECT_HEIGHT_DIP,
            stats_rect: DipRect::default(),
            toolbar_stats_rect: DipRect::default(),
            toolbar_hidden: false,
            toolbar_compact: false,
            quality_label_y: 0.0,
            monitor_label_y: 0.0,
            resolution_label_y: 0.0,
            toggles_label_y: 0.0,
            files_layout: FilesViewLayout::default(),
            clipboard_layout: ClipboardViewLayout::default(),
            hits: vec![HitRegion {
                rect: cancel_btn,
                action: OverlayAction::CancelReconnect,
            }],
        };
    }

    if !vm.menu_open {
        if vm.transfer.active {
            let badge = DipRect::new(0.0, 0.0, BADGE_TRANSFER_WIDTH_DIP, BADGE_SIZE_DIP);
            return OverlayLayout {
                width_dip: BADGE_TRANSFER_WIDTH_DIP,
                height_dip: BADGE_SIZE_DIP,
                stats_rect: DipRect::default(),
                toolbar_stats_rect: DipRect::default(),
                toolbar_hidden: false,
                toolbar_compact: false,
                quality_label_y: 0.0,
                monitor_label_y: 0.0,
                resolution_label_y: 0.0,
                toggles_label_y: 0.0,
                files_layout: FilesViewLayout::default(),
                clipboard_layout: ClipboardViewLayout::default(),
                hits: vec![HitRegion {
                    rect: badge,
                    action: OverlayAction::OpenFilesView,
                }],
            };
        }

        if vm.transfer.active_toast().is_some() {
            let v_badge = DipRect::new(0.0, 0.0, BADGE_SIZE_DIP, BADGE_SIZE_DIP);
            let right_x = BADGE_SIZE_DIP + BADGE_GAP_DIP;
            let right_pill = DipRect::new(right_x, 0.0, BADGE_TOAST_WIDTH_DIP, BADGE_SIZE_DIP);
            return OverlayLayout {
                width_dip: BADGE_TOAST_TOTAL_WIDTH_DIP,
                height_dip: BADGE_SIZE_DIP,
                stats_rect: DipRect::default(),
                toolbar_stats_rect: DipRect::default(),
                toolbar_hidden: false,
                toolbar_compact: false,
                quality_label_y: 0.0,
                monitor_label_y: 0.0,
                resolution_label_y: 0.0,
                toggles_label_y: 0.0,
                files_layout: FilesViewLayout::default(),
                clipboard_layout: ClipboardViewLayout::default(),
                hits: vec![
                    HitRegion {
                        rect: v_badge,
                        action: OverlayAction::ToggleMenu,
                    },
                    HitRegion {
                        rect: right_pill,
                        action: OverlayAction::OpenFilesView,
                    },
                ],
            };
        }

        if !vm.toolbar_revealed {
            return OverlayLayout {
                width_dip: TOOLBAR_HANDLE_WIDTH_DIP,
                height_dip: TOOLBAR_HANDLE_HIT_HEIGHT_DIP,
                stats_rect: DipRect::default(),
                toolbar_stats_rect: DipRect::default(),
                toolbar_hidden: true,
                toolbar_compact: false,
                quality_label_y: 0.0,
                monitor_label_y: 0.0,
                resolution_label_y: 0.0,
                toggles_label_y: 0.0,
                files_layout: FilesViewLayout::default(),
                clipboard_layout: ClipboardViewLayout::default(),
                hits: vec![HitRegion {
                    rect: DipRect::new(
                        0.0,
                        0.0,
                        TOOLBAR_HANDLE_WIDTH_DIP,
                        TOOLBAR_HANDLE_HIT_HEIGHT_DIP,
                    ),
                    action: OverlayAction::RevealToolbar,
                }],
            };
        }

        return compute_revealed_toolbar_layout(vm);
    }

    match vm.view {
        OverlayView::Main => compute_main_menu_layout(vm),
        OverlayView::Files => compute_files_menu_layout(vm),
        OverlayView::Clipboard => compute_clipboard_menu_layout(vm),
    }
}

fn compute_main_menu_layout(vm: &OverlayRenderVm) -> OverlayLayout {
    let pad = 12.0f32;
    let inner_w = MENU_WIDTH_DIP - pad * 2.0;
    let mut hits = Vec::with_capacity(24);

    // Header close button (top-right inside header row: y = 10..34).
    hits.push(HitRegion {
        rect: DipRect::new(MENU_WIDTH_DIP - pad - 24.0, 10.0, 24.0, 24.0),
        action: OverlayAction::CloseMenu,
    });

    // Live stats strip.
    let stats_rect = DipRect::new(pad, 42.0, inner_w, 34.0);
    let mut y = stats_rect.y + stats_rect.h + 10.0;

    // 1. Quality segmented pills: [4G] [Auto] [Ultra] [Ultra 120]
    let quality_label_y = y;
    y += 16.0;
    let gap = 6.0f32;
    let gap_q = 4.0f32;
    let seg4_w = (inner_w - gap_q * 3.0) / 4.0;
    let seg3_w = (inner_w - gap * 2.0) / 3.0;
    let profiles = [
        QualityProfile::CellularLow,
        QualityProfile::Auto,
        QualityProfile::LanUltra,
        QualityProfile::Ultra120,
    ];
    for (idx, prof) in profiles.into_iter().enumerate() {
        hits.push(HitRegion {
            rect: DipRect::new(pad + (idx as f32) * (seg4_w + gap_q), y, seg4_w, 26.0),
            action: OverlayAction::SetProfile(prof),
        });
    }
    y += 26.0 + 10.0;

    // 2. Monitor pills (up to 3 per row, wrapping cleanly for multi-monitor setups).
    let monitor_label_y = y;
    y += 16.0;
    let slots = vm.display_slots();
    let cols = slots.len().clamp(1, 3);
    let mon_w = (inner_w - gap * ((cols as f32) - 1.0)) / (cols as f32);
    for (i, (display_idx, _)) in slots.iter().enumerate() {
        let row = i / 3;
        let col = i % 3;
        let row_cols = (slots.len() - row * 3).clamp(1, 3);
        let cell_w = if row == 0 {
            mon_w
        } else {
            (inner_w - gap * ((row_cols as f32) - 1.0)) / (row_cols as f32)
        };
        let rx = pad + (col as f32) * (cell_w + gap);
        let ry = y + (row as f32) * (24.0 + 5.0);
        hits.push(HitRegion {
            rect: DipRect::new(rx, ry, cell_w, 24.0),
            action: OverlayAction::SwitchDisplay(*display_idx),
        });
    }
    let mon_rows = slots.len().div_ceil(3).max(1);
    y += (mon_rows as f32) * 24.0 + ((mon_rows - 1) as f32) * 5.0 + 10.0;

    // 3. Host resolution segmented pills: [Host] [Adatta] [1080p]
    let resolution_label_y = y;
    y += 16.0;
    let res_choices = [
        OverlayResolutionChoice::KeepHost,
        OverlayResolutionChoice::MatchClient,
        OverlayResolutionChoice::Fixed1080p,
    ];
    for (idx, choice) in res_choices.into_iter().enumerate() {
        hits.push(HitRegion {
            rect: DipRect::new(pad + (idx as f32) * (seg3_w + gap), y, seg3_w, 26.0),
            action: OverlayAction::SetResolution(choice),
        });
    }
    y += 26.0 + 10.0;

    // 4. Quick toggles (compact rows; Privacy Mode hidden on Android hosts).
    let toggles_label_y = y;
    y += 16.0;
    let mut toggle_actions: Vec<OverlayAction> = Vec::with_capacity(9);
    toggle_actions.push(OverlayAction::ToggleVsync);
    toggle_actions.push(OverlayAction::ToggleRelativeMouse);
    toggle_actions.push(OverlayAction::ToggleImmersiveKeys);
    toggle_actions.push(OverlayAction::ToggleAudioMute);
    toggle_actions.push(OverlayAction::ToggleMicrophone);
    toggle_actions.push(OverlayAction::ToggleChroma444);
    toggle_actions.push(OverlayAction::ToggleLaserMode);
    if vm.host_platform == PlatformKind::Windows {
        toggle_actions.push(OverlayAction::TogglePrivacyMode);
    }
    toggle_actions.push(OverlayAction::ToggleFullscreen);
    let row_h = 22.0f32;
    let row_gap = 3.0f32;
    for action in toggle_actions {
        hits.push(HitRegion {
            rect: DipRect::new(pad, y, inner_w, row_h),
            action,
        });
        y += row_h + row_gap;
    }
    y += 3.0;

    // 5. Highlighted Ag-Sync button: [File & Progetti (Ag-Sync) ->]
    hits.push(HitRegion {
        rect: DipRect::new(pad, y, inner_w, 26.0),
        action: OverlayAction::OpenFilesView,
    });
    y += 26.0 + 5.0;

    // 5b. Clipboard History & ReZume OpenUrl button: [Cronologia Appunti ->]
    hits.push(HitRegion {
        rect: DipRect::new(pad, y, inner_w, 26.0),
        action: OverlayAction::OpenClipboardView,
    });
    y += 26.0 + 8.0;

    // 6. Action bar: [Ctrl+Alt+Del] (Windows host only) + [Disconnetti]
    let action_h = 28.0f32;
    if vm.host_platform == PlatformKind::Windows {
        let half_w = (inner_w - gap) / 2.0;
        hits.push(HitRegion {
            rect: DipRect::new(pad, y, half_w, action_h),
            action: OverlayAction::SendCtrlAltDel,
        });
        hits.push(HitRegion {
            rect: DipRect::new(pad + half_w + gap, y, half_w, action_h),
            action: OverlayAction::Disconnect,
        });
    } else {
        hits.push(HitRegion {
            rect: DipRect::new(pad, y, inner_w, action_h),
            action: OverlayAction::Disconnect,
        });
    }
    y += action_h + pad;

    OverlayLayout {
        width_dip: MENU_WIDTH_DIP,
        height_dip: y,
        stats_rect,
        toolbar_stats_rect: DipRect::default(),
        toolbar_hidden: false,
        toolbar_compact: false,
        quality_label_y,
        monitor_label_y,
        resolution_label_y,
        toggles_label_y,
        files_layout: FilesViewLayout::default(),
        clipboard_layout: ClipboardViewLayout::default(),
        hits,
    }
}

fn compute_files_menu_layout(vm: &OverlayRenderVm) -> OverlayLayout {
    let pad = 12.0f32;
    let gap = 6.0f32;
    let inner_w = FILES_MENU_WIDTH_DIP - pad * 2.0; // 336 DIP
    let mut hits = Vec::with_capacity(32);

    // Header row (y = 10..34): [← Indietro]  File & Progetti  [×]
    hits.push(HitRegion {
        rect: DipRect::new(pad, 10.0, 82.0, 24.0),
        action: OverlayAction::BackToMainView,
    });
    hits.push(HitRegion {
        rect: DipRect::new(FILES_MENU_WIDTH_DIP - pad - 24.0, 10.0, 24.0, 24.0),
        action: OverlayAction::CloseMenu,
    });

    // Drag & Drop hint bar
    let hint_rect = DipRect::new(pad, 36.0, inner_w, 16.0);
    let mut y = hint_rect.y + hint_rect.h + 8.0;

    // Section 1: INVIA A HOST (LOCALE -> REMOTO)
    let send_label_y = y;
    y += 15.0;
    let half_w = (inner_w - gap) / 2.0;
    hits.push(HitRegion {
        rect: DipRect::new(pad, y, half_w, 28.0),
        action: OverlayAction::SendFiles,
    });
    hits.push(HitRegion {
        rect: DipRect::new(pad + half_w + gap, y, half_w, 28.0),
        action: OverlayAction::SendFolder,
    });
    y += 28.0 + 6.0;

    // Smart Exclude Ag-Sync toggle row
    hits.push(HitRegion {
        rect: DipRect::new(pad, y, inner_w, 26.0),
        action: OverlayAction::ToggleSmartExclude,
    });
    y += 26.0 + 10.0;

    // Section 2: PROGRESSO & STATO
    let status_label_y = y;
    y += 15.0;
    let status_card_rect = DipRect::new(pad, y, inner_w, 64.0);
    let progress_track_rect = DipRect::new(pad + 10.0, y + 30.0, inner_w - 20.0, 6.0);
    y += status_card_rect.h + 6.0;

    if vm.transfer.active {
        hits.push(HitRegion {
            rect: DipRect::new(pad, y, half_w, 26.0),
            action: OverlayAction::CancelTransfer,
        });
        hits.push(HitRegion {
            rect: DipRect::new(pad + half_w + gap, y, half_w, 26.0),
            action: OverlayAction::OpenReceivedFolder,
        });
    } else {
        hits.push(HitRegion {
            rect: DipRect::new(pad, y, inner_w, 26.0),
            action: OverlayAction::OpenReceivedFolder,
        });
    }
    y += 26.0 + 10.0;

    // Section 3: SCARICA ← PC CONTROLLATO
    let browse_label_y = y;
    y += 15.0;
    let browse_hint_rect = DipRect::new(pad, y, inner_w, 14.0);
    y += browse_hint_rect.h + 4.0;

    // Toolbar: [Radici / Aggiorna] [↑ Su] [path pill] [▲] [▼]
    let btn_root_w = 114.0f32;
    let btn_up_w = 46.0f32;
    let btn_scroll_w = 24.0f32;
    let btn_h = 24.0f32;
    let root_x = pad;
    let up_x = root_x + btn_root_w + 4.0;
    let down_scroll_x = FILES_MENU_WIDTH_DIP - pad - btn_scroll_w;
    let up_scroll_x = down_scroll_x - 4.0 - btn_scroll_w;
    let path_x = up_x + btn_up_w + 4.0;
    let path_w = (up_scroll_x - 4.0 - path_x).max(40.0);

    hits.push(HitRegion {
        rect: DipRect::new(root_x, y, btn_root_w, btn_h),
        action: OverlayAction::BrowseRemoteRoot,
    });
    hits.push(HitRegion {
        rect: DipRect::new(up_x, y, btn_up_w, btn_h),
        action: OverlayAction::BrowseRemoteParent,
    });
    let path_pill_rect = DipRect::new(path_x, y, path_w, btn_h);
    hits.push(HitRegion {
        rect: DipRect::new(up_scroll_x, y, btn_scroll_w, btn_h),
        action: OverlayAction::BrowseScrollUp,
    });
    hits.push(HitRegion {
        rect: DipRect::new(down_scroll_x, y, btn_scroll_w, btn_h),
        action: OverlayAction::BrowseScrollDown,
    });
    y += btn_h + 6.0;

    // Scrollable remote entries box (fixed 8-row viewport)
    let row_height = 24.0f32;
    let row_gap = 2.0f32;
    let box_pad = 4.0f32;
    let list_h = box_pad * 2.0
        + (REMOTE_LIST_VISIBLE_ROWS as f32) * row_height
        + ((REMOTE_LIST_VISIBLE_ROWS - 1) as f32) * row_gap;
    let list_box_rect = DipRect::new(pad, y, inner_w, list_h);
    let list_start_y = y + box_pad;

    if !vm.remote_dir.loading && vm.remote_dir.error.is_none() {
        let (start_idx, visible) = vm.remote_dir.visible_slice();
        let pull_btn_w = 30.0f32;
        let row_inner_x = list_box_rect.x + box_pad;
        let row_inner_w = list_box_rect.w - box_pad * 2.0;
        let main_w = row_inner_w - pull_btn_w - 4.0;
        let pull_x = row_inner_x + main_w + 4.0;

        for (slot, entry) in visible.iter().enumerate() {
            let abs_idx = start_idx + slot;
            if let Ok(abs_u16) = u16::try_from(abs_idx) {
                let ry = list_start_y + (slot as f32) * (row_height + row_gap);
                if entry.is_dir {
                    hits.push(HitRegion {
                        rect: DipRect::new(row_inner_x, ry, main_w, row_height),
                        action: OverlayAction::BrowseOpenEntry(abs_u16),
                    });
                    hits.push(HitRegion {
                        rect: DipRect::new(pull_x, ry, pull_btn_w, row_height),
                        action: OverlayAction::PullRemoteEntry(abs_u16),
                    });
                } else {
                    // File rows trigger 1-click download across the entire row width.
                    hits.push(HitRegion {
                        rect: DipRect::new(row_inner_x, ry, row_inner_w, row_height),
                        action: OverlayAction::PullRemoteEntry(abs_u16),
                    });
                }
            }
        }
    }

    y += list_h + pad;

    OverlayLayout {
        width_dip: FILES_MENU_WIDTH_DIP,
        height_dip: y,
        stats_rect: DipRect::default(),
        toolbar_stats_rect: DipRect::default(),
        toolbar_hidden: false,
        toolbar_compact: false,
        quality_label_y: 0.0,
        monitor_label_y: 0.0,
        resolution_label_y: 0.0,
        toggles_label_y: 0.0,
        files_layout: FilesViewLayout {
            hint_rect,
            send_label_y,
            status_label_y,
            status_card_rect,
            progress_track_rect,
            browse_label_y,
            browse_hint_rect,
            path_pill_rect,
            list_box_rect,
            list_start_y,
            row_height,
            row_gap,
        },
        clipboard_layout: ClipboardViewLayout::default(),
        hits,
    }
}

fn compute_clipboard_menu_layout(vm: &OverlayRenderVm) -> OverlayLayout {
    let pad = 12.0f32;
    let inner_w = CLIPBOARD_MENU_WIDTH_DIP - pad * 2.0; // 336 DIP
    let mut hits = Vec::with_capacity(28);

    // Header row (y = 10..34): [← Indietro]  Cronologia Appunti  [Svuota] [×]
    hits.push(HitRegion {
        rect: DipRect::new(pad, 10.0, 78.0, 24.0),
        action: OverlayAction::BackToMainView,
    });
    hits.push(HitRegion {
        rect: DipRect::new(
            CLIPBOARD_MENU_WIDTH_DIP - pad - 24.0 - 4.0 - 54.0,
            10.0,
            54.0,
            24.0,
        ),
        action: OverlayAction::ClearClipboardHistory,
    });
    hits.push(HitRegion {
        rect: DipRect::new(CLIPBOARD_MENU_WIDTH_DIP - pad - 24.0, 10.0, 24.0, 24.0),
        action: OverlayAction::CloseMenu,
    });

    // Subheader / toast + scroll controls row (y = 40..62)
    let btn_scroll_w = 24.0f32;
    let down_scroll_x = CLIPBOARD_MENU_WIDTH_DIP - pad - btn_scroll_w;
    let up_scroll_x = down_scroll_x - 4.0 - btn_scroll_w;
    let subtitle_w = (up_scroll_x - 6.0 - pad).max(80.0);
    let subtitle_rect = DipRect::new(pad, 40.0, subtitle_w, 22.0);
    hits.push(HitRegion {
        rect: DipRect::new(up_scroll_x, 40.0, btn_scroll_w, 22.0),
        action: OverlayAction::ClipboardScrollUp,
    });
    hits.push(HitRegion {
        rect: DipRect::new(down_scroll_x, 40.0, btn_scroll_w, 22.0),
        action: OverlayAction::ClipboardScrollDown,
    });

    // Usage hint row (y = 66..80)
    let hint_rect = DipRect::new(pad, 66.0, inner_w, 14.0);
    let y = hint_rect.y + hint_rect.h + 6.0; // 86.0

    // Scrollable clipboard entries box (10 visible rows)
    let row_height = 28.0f32;
    let row_gap = 4.0f32;
    let box_pad = 6.0f32;
    let list_h = box_pad * 2.0
        + (CLIPBOARD_LIST_VISIBLE_ROWS as f32) * row_height
        + ((CLIPBOARD_LIST_VISIBLE_ROWS - 1) as f32) * row_gap;
    let list_box_rect = DipRect::new(pad, y, inner_w, list_h);
    let list_start_y = y + box_pad;

    let (_, visible) = vm.clipboard_history.visible_slice();
    let row_inner_x = list_box_rect.x + box_pad;
    let row_inner_w = list_box_rect.w - box_pad * 2.0;
    let open_btn_w = 48.0f32;
    let main_url_w = row_inner_w - open_btn_w - 4.0;
    let open_x = row_inner_x + main_url_w + 4.0;

    let allow_open_url = vm.host_platform != PlatformKind::Android;

    for (slot, item) in visible.iter().enumerate() {
        if item.id == 0 || item.id > (isize::MAX as u64) {
            continue;
        }
        let ry = list_start_y + (slot as f32) * (row_height + row_gap);
        let can_open_url = allow_open_url && item.is_safe_url;
        if can_open_url {
            hits.push(HitRegion {
                rect: DipRect::new(row_inner_x, ry, main_url_w, row_height),
                action: OverlayAction::SendHistoryClip(item.id),
            });
            hits.push(HitRegion {
                rect: DipRect::new(open_x, ry, open_btn_w, row_height),
                action: OverlayAction::OpenHistoryUrl(item.id),
            });
        } else {
            hits.push(HitRegion {
                rect: DipRect::new(row_inner_x, ry, row_inner_w, row_height),
                action: OverlayAction::SendHistoryClip(item.id),
            });
        }
    }

    let total_h = y + list_h + pad;

    OverlayLayout {
        width_dip: CLIPBOARD_MENU_WIDTH_DIP,
        height_dip: total_h,
        stats_rect: DipRect::default(),
        toolbar_stats_rect: DipRect::default(),
        toolbar_hidden: false,
        toolbar_compact: false,
        quality_label_y: 0.0,
        monitor_label_y: 0.0,
        resolution_label_y: 0.0,
        toggles_label_y: 0.0,
        files_layout: FilesViewLayout::default(),
        clipboard_layout: ClipboardViewLayout {
            subtitle_rect,
            hint_rect,
            list_box_rect,
            list_start_y,
            row_height,
            row_gap,
        },
        hits,
    }
}

pub fn hit_test_overlay(regions: &[HitRegion], dip_x: f32, dip_y: f32) -> Option<OverlayAction> {
    regions
        .iter()
        .rev()
        .find(|r| r.rect.contains(dip_x, dip_y))
        .map(|r| r.action)
}

#[cfg(windows)]
mod win_impl {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    use velox_core::abr::QualityProfile;
    use velox_core::file_sync::FileTransferDirection;
    use velox_core::protocol::PlatformKind;
    use windows::core::PCWSTR;
    use windows::Foundation::Numerics::Matrix3x2;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
        D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
        D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory,
        ID2D1LinearGradientBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
        D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
        D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
        D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
        D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
        D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
        DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
        DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Gdi::{
        ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC,
        ReleaseDC, ScreenToClient, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HBRUSH, HDC, HGDIOBJ,
    };
    use windows::Win32::UI::Controls::WM_MOUSELEAVE;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, IsIconic,
        IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassExW, SetCursor, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, UnregisterClassW, UpdateLayeredWindow, GWLP_USERDATA, HMENU,
        HTCLIENT, HTTRANSPARENT, IDC_ARROW, IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE,
        SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_SETCURSOR, WNDCLASSEXW,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
    };

    use super::{
        compute_overlay_layout, compute_revealed_toolbar_layout, encode_overlay_action,
        format_byte_size, format_toolbar_rtt_fps_badge, format_transfer_speed, hit_test_overlay,
        DipRect, LaserPing, OverlayAction, OverlayAnimState, OverlayLayout, OverlayRenderVm,
        OverlayResolutionChoice, OverlayView, ToolbarLatencyTier, VideoRect,
        CLIPBOARD_LIST_VISIBLE_ROWS, LASER_PING_TTL, REMOTE_LIST_VISIBLE_ROWS,
        TOOLBAR_HANDLE_HEIGHT_DIP, TOOLBAR_HANDLE_WIDTH_DIP, TOOLBAR_TOP_MARGIN_DIP,
    };
    use crate::i18n::{pick, tr};

    /// Transparent surface bleed margins around logical DIP layout so the soft Aether Glass drop
    /// shadow and vertical slide-in/slide-out transitions never clip at any Windows DPI (100–200%).
    const SURFACE_PAD_X: f32 = 12.0;
    const SURFACE_PAD_TOP: f32 = 18.0;
    const SURFACE_PAD_BOTTOM: f32 = 16.0;

    const IDENTITY_TRANSFORM: Matrix3x2 = Matrix3x2 {
        M11: 1.0,
        M12: 0.0,
        M21: 0.0,
        M22: 1.0,
        M31: 0.0,
        M32: 0.0,
    };

    #[inline]
    fn translation_matrix(tx: f32, ty: f32) -> Matrix3x2 {
        Matrix3x2 {
            M11: 1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: tx,
            M32: ty,
        }
    }

    const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: (r as f32) / 255.0,
            g: (g as f32) / 255.0,
            b: (b as f32) / 255.0,
            a,
        }
    }

    #[inline]
    fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
        let k = t.clamp(0.0, 1.0);
        D2D1_COLOR_F {
            r: a.r + (b.r - a.r) * k,
            g: a.g + (b.g - a.g) * k,
            b: a.b + (b.b - a.b) * k,
            a: a.a + (b.a - a.a) * k,
        }
    }

    #[inline]
    fn mul_alpha(c: D2D1_COLOR_F, factor: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            a: (c.a * factor.clamp(0.0, 1.0)).clamp(0.0, 1.0),
            ..c
        }
    }

    #[inline]
    fn effective_hover_t(
        anim: &OverlayAnimState,
        action: OverlayAction,
        pressed: Option<OverlayAction>,
    ) -> f32 {
        if pressed == Some(action) {
            1.0
        } else {
            anim.hover_factor(action)
        }
    }

    // Aether Glass palette (100% parity with Velox Dashboard `ui_d2d.rs` & Android `VeloxTheme.kt`):
    // - Translucent graphite surface `rgba(21, 21, 24, 0.90)` + elevated card veil
    //   `rgba(235, 242, 255, 0.062)` (rest) -> `rgba(235, 242, 255, 0.105)` (hover)
    // - Crisp 1px hairline border `rgba(255, 255, 255, 0.12)` + top specular rim `rgba(255, 255, 255, 0.18)`
    // - Primary accent: Aether Sky `#6EB5FF` (active glass pill `0.22`, border `0.48`, solid CTA ink `#101114`)
    // - Semantic Apple/Aether colors: online `#32D74B`, warning `#FF9F0A`, danger `#FF453A`, purple `#BF5AF2`
    const C_TRANSPARENT: D2D1_COLOR_F = rgba(0, 0, 0, 0.0);
    const C_AETHER_TOOLBAR_BG: D2D1_COLOR_F = rgba(21, 21, 24, 0.86);
    const C_AETHER_TOOLBAR_RIM: D2D1_COLOR_F = rgba(255, 255, 255, 0.18);
    const C_AETHER_TOOLBAR_BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.12);
    const C_AETHER_STATS_BG: D2D1_COLOR_F = rgba(235, 242, 255, 0.062);
    const C_AETHER_STATS_BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.10);
    const C_AETHER_HANDLE_REST: D2D1_COLOR_F = rgba(255, 255, 255, 0.28);
    const C_AETHER_HANDLE_HOVER: D2D1_COLOR_F = rgba(255, 255, 255, 0.62);
    const C_AETHER_HANDLE_SHADOW: D2D1_COLOR_F = rgba(0, 0, 0, 0.34);

    const C_GLASS_BASE: D2D1_COLOR_F = rgba(21, 21, 24, 0.90);
    const C_PANEL_TOP: D2D1_COLOR_F = rgba(30, 31, 36, 0.92);
    const C_PANEL_MID: D2D1_COLOR_F = rgba(24, 24, 28, 0.91);
    const C_VEIL_REST: D2D1_COLOR_F = rgba(235, 242, 255, 0.062);
    const C_VEIL_HOVER: D2D1_COLOR_F = rgba(235, 242, 255, 0.105);
    const C_VEIL_PRESS: D2D1_COLOR_F = rgba(235, 242, 255, 0.145);
    const C_VEIL_ACTIVE_REST: D2D1_COLOR_F = rgba(110, 181, 255, 0.22);
    const C_VEIL_ACTIVE_HOVER: D2D1_COLOR_F = rgba(110, 181, 255, 0.30);
    const C_GLASS_BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.12);
    const C_GLASS_BORDER_SOFT: D2D1_COLOR_F = rgba(255, 255, 255, 0.08);
    const C_GLASS_BORDER_HOVER: D2D1_COLOR_F = rgba(255, 255, 255, 0.20);
    const C_TOP_HIGHLIGHT: D2D1_COLOR_F = rgba(255, 255, 255, 0.18);
    const C_TOP_HIGHLIGHT_ACCENT: D2D1_COLOR_F = rgba(255, 255, 255, 0.28);
    const C_INSET_BG: D2D1_COLOR_F = rgba(12, 12, 15, 0.50);

    const C_ACCENT_SKY: D2D1_COLOR_F = rgba(0x6E, 0xB5, 0xFF, 1.0);
    const C_ACCENT_SKY_HOVER: D2D1_COLOR_F = rgba(0x88, 0xC4, 0xFF, 1.0);
    const C_ACCENT_BLUE: D2D1_COLOR_F = rgba(0x0A, 0x84, 0xFF, 1.0);
    const C_ACCENT_INK: D2D1_COLOR_F = rgba(0x10, 0x11, 0x14, 1.0);
    const C_ACCENT_BORDER: D2D1_COLOR_F = rgba(110, 181, 255, 0.48);
    const C_ACCENT_BORDER_HOVER: D2D1_COLOR_F = rgba(110, 181, 255, 0.78);
    const C_TRACK_BG: D2D1_COLOR_F = rgba(255, 255, 255, 0.10);
    const C_WHITE: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 1.0);

    const C_GREEN: D2D1_COLOR_F = rgba(0x32, 0xD7, 0x4B, 1.0);
    const C_GREEN_BG: D2D1_COLOR_F = rgba(0x32, 0xD7, 0x4B, 0.16);
    const C_GREEN_BG_HOVER: D2D1_COLOR_F = rgba(0x32, 0xD7, 0x4B, 0.26);
    const C_GREEN_BORDER: D2D1_COLOR_F = rgba(0x32, 0xD7, 0x4B, 0.48);
    const C_AMBER: D2D1_COLOR_F = rgba(0xFF, 0x9F, 0x0A, 1.0);
    const C_PURPLE: D2D1_COLOR_F = rgba(0xBF, 0x5A, 0xF2, 1.0);
    const C_PURPLE_BG: D2D1_COLOR_F = rgba(0xBF, 0x5A, 0xF2, 0.18);
    const C_PURPLE_BG_HOVER: D2D1_COLOR_F = rgba(0xBF, 0x5A, 0xF2, 0.28);
    const C_PURPLE_BORDER: D2D1_COLOR_F = rgba(0xBF, 0x5A, 0xF2, 0.48);
    const C_PURPLE_BORDER_HOVER: D2D1_COLOR_F = rgba(0xBF, 0x5A, 0xF2, 0.78);
    const C_DANGER: D2D1_COLOR_F = rgba(0xFF, 0x45, 0x3A, 1.0);
    const C_DANGER_TEXT: D2D1_COLOR_F = rgba(0xFF, 0x82, 0x7A, 1.0);
    const C_DANGER_BG: D2D1_COLOR_F = rgba(0xFF, 0x45, 0x3A, 0.18);
    const C_DANGER_HOVER: D2D1_COLOR_F = rgba(0xFF, 0x45, 0x3A, 0.30);
    const C_DANGER_BORDER: D2D1_COLOR_F = rgba(0xFF, 0x45, 0x3A, 0.45);
    const C_DANGER_BORDER_HOVER: D2D1_COLOR_F = rgba(0xFF, 0x45, 0x3A, 0.76);

    const C_TEXT_PRIMARY: D2D1_COLOR_F = rgba(0xF5, 0xF5, 0xF7, 1.0);
    const C_TEXT_SECONDARY: D2D1_COLOR_F = rgba(0xAE, 0xAE, 0xB4, 1.0);
    const C_TEXT_MUTED: D2D1_COLOR_F = rgba(0x8E, 0x8E, 0x93, 1.0);

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn to_d2d_rect(r: DipRect) -> D2D_RECT_F {
        D2D_RECT_F {
            left: r.x,
            top: r.y,
            right: r.x + r.w,
            bottom: r.y + r.h,
        }
    }

    fn to_rounded(r: DipRect, radius: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT {
            rect: to_d2d_rect(r),
            radiusX: radius,
            radiusY: radius,
        }
    }

    struct DibSurface {
        dc: HDC,
        bmp: HBITMAP,
        old_bmp: HGDIOBJ,
        width: i32,
        height: i32,
    }

    impl DibSurface {
        fn new() -> Self {
            Self {
                dc: HDC::default(),
                bmp: HBITMAP::default(),
                old_bmp: HGDIOBJ::default(),
                width: 0,
                height: 0,
            }
        }

        unsafe fn ensure(&mut self, screen_dc: HDC, width: i32, height: i32) -> Option<HDC> {
            if width <= 0 || height <= 0 {
                return None;
            }
            if !self.dc.is_invalid() && self.width == width && self.height == height {
                return Some(self.dc);
            }
            self.release();
            let dc = CreateCompatibleDC(screen_dc);
            if dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..BITMAPINFOHEADER::default()
                },
                ..BITMAPINFO::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bmp.is_invalid() {
                let _ = DeleteDC(dc);
                return None;
            }
            let old_bmp = SelectObject(dc, HGDIOBJ::from(bmp));
            self.dc = dc;
            self.bmp = bmp;
            self.old_bmp = old_bmp;
            self.width = width;
            self.height = height;
            Some(self.dc)
        }

        unsafe fn release(&mut self) {
            if !self.dc.is_invalid() {
                if !self.old_bmp.is_invalid() {
                    let _ = SelectObject(self.dc, self.old_bmp);
                    self.old_bmp = HGDIOBJ::default();
                }
                if !self.bmp.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ::from(self.bmp));
                    self.bmp = HBITMAP::default();
                }
                let _ = DeleteDC(self.dc);
                self.dc = HDC::default();
            }
            self.width = 0;
            self.height = 0;
        }
    }

    impl Drop for DibSurface {
        fn drop(&mut self) {
            unsafe { self.release() };
        }
    }

    struct OverlayTextFormats {
        title: IDWriteTextFormat,
        title_center: IDWriteTextFormat,
        section: IDWriteTextFormat,
        stats: IDWriteTextFormat,
        pill: IDWriteTextFormat,
        row_label: IDWriteTextFormat,
        row_value: IDWriteTextFormat,
        small_left: IDWriteTextFormat,
        small_right: IDWriteTextFormat,
    }

    unsafe fn make_text_format(
        dwrite: &IDWriteFactory,
        size: f32,
        weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
        h_align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    ) -> Result<IDWriteTextFormat, String> {
        let family = to_wide_nul("Segoe UI");
        let locale = to_wide_nul("");
        let fmt = dwrite
            .CreateTextFormat(
                PCWSTR::from_raw(family.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR::from_raw(locale.as_ptr()),
            )
            .map_err(|e| format!("CreateTextFormat: {e}"))?;
        let _ = fmt.SetTextAlignment(h_align);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        let _ = fmt.SetTrimming(&trimming, None);
        Ok(fmt)
    }

    unsafe fn create_dc_rt(factory: &ID2D1Factory, dpi: u32) -> Result<ID2D1DCRenderTarget, String> {
        let dpi_f = dpi as f32;
        for rt_type in [
            D2D1_RENDER_TARGET_TYPE_DEFAULT,
            D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        ] {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: rt_type,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi_f,
                dpiY: dpi_f,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            if let Ok(rt) = factory.CreateDCRenderTarget(&props) {
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                return Ok(rt);
            }
        }
        Err("CreateDCRenderTarget(PREMULTIPLIED) failed".to_owned())
    }

    struct OverlayD2dRenderer {
        factory: ID2D1Factory,
        rt: ID2D1DCRenderTarget,
        formats: OverlayTextFormats,
        dpi: u32,
        surface: DibSurface,
    }

    impl OverlayD2dRenderer {
        fn new(dpi: u32) -> Result<Self, String> {
            let safe_dpi = dpi.clamp(96, 384);
            unsafe {
                let factory: ID2D1Factory =
                    D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                        .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
                let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                    .map_err(|e| format!("DWriteCreateFactory: {e}"))?;
                let rt = create_dc_rt(&factory, safe_dpi)?;
                let formats = OverlayTextFormats {
                    title: make_text_format(
                        &dwrite,
                        13.0,
                        DWRITE_FONT_WEIGHT_BOLD,
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                    )?,
                    title_center: make_text_format(
                        &dwrite,
                        13.0,
                        DWRITE_FONT_WEIGHT_BOLD,
                        DWRITE_TEXT_ALIGNMENT_CENTER,
                    )?,
                    section: make_text_format(
                        &dwrite,
                        9.5,
                        DWRITE_FONT_WEIGHT_SEMI_BOLD,
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                    )?,
                    stats: make_text_format(
                        &dwrite,
                        10.5,
                        DWRITE_FONT_WEIGHT_MEDIUM,
                        DWRITE_TEXT_ALIGNMENT_CENTER,
                    )?,
                    pill: make_text_format(
                        &dwrite,
                        11.0,
                        DWRITE_FONT_WEIGHT_SEMI_BOLD,
                        DWRITE_TEXT_ALIGNMENT_CENTER,
                    )?,
                    row_label: make_text_format(
                        &dwrite,
                        11.5,
                        DWRITE_FONT_WEIGHT_MEDIUM,
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                    )?,
                    row_value: make_text_format(
                        &dwrite,
                        11.0,
                        DWRITE_FONT_WEIGHT_BOLD,
                        DWRITE_TEXT_ALIGNMENT_TRAILING,
                    )?,
                    small_left: make_text_format(
                        &dwrite,
                        10.0,
                        DWRITE_FONT_WEIGHT_MEDIUM,
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                    )?,
                    small_right: make_text_format(
                        &dwrite,
                        10.0,
                        DWRITE_FONT_WEIGHT_MEDIUM,
                        DWRITE_TEXT_ALIGNMENT_TRAILING,
                    )?,
                };
                Ok(Self {
                    factory,
                    rt,
                    formats,
                    dpi: safe_dpi,
                    surface: DibSurface::new(),
                })
            }
        }

        fn set_dpi(&mut self, dpi: u32) {
            let safe = dpi.clamp(96, 384);
            if safe != self.dpi {
                self.dpi = safe;
                unsafe {
                    self.rt.SetDpi(safe as f32, safe as f32);
                    self.rt
                        .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                }
            }
        }

        unsafe fn draw_text(
            &self,
            text: &str,
            fmt: &IDWriteTextFormat,
            rect: DipRect,
            color: D2D1_COLOR_F,
        ) {
            let Ok(brush) = self.rt.CreateSolidColorBrush(&color, None) else {
                return;
            };
            let wide: Vec<u16> = text.encode_utf16().collect();
            self.rt.DrawText(
                &wide,
                fmt,
                &to_d2d_rect(rect),
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }

        unsafe fn make_linear_gradient(
            &self,
            start_pt: D2D_POINT_2F,
            end_pt: D2D_POINT_2F,
            start: D2D1_COLOR_F,
            end: D2D1_COLOR_F,
        ) -> windows::core::Result<ID2D1Brush> {
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: start,
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: end,
                },
            ];
            let col = self.rt.CreateGradientStopCollection(
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: start_pt,
                endPoint: end_pt,
            };
            let brush: ID2D1LinearGradientBrush =
                self.rt.CreateLinearGradientBrush(&props, None, &col)?;
            Ok(brush.into())
        }

        unsafe fn make_three_stop_vertical_gradient(
            &self,
            rect: DipRect,
            top: D2D1_COLOR_F,
            mid: D2D1_COLOR_F,
            bot: D2D1_COLOR_F,
        ) -> windows::core::Result<ID2D1Brush> {
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: top,
                },
                D2D1_GRADIENT_STOP {
                    position: 0.22,
                    color: mid,
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: bot,
                },
            ];
            let col = self.rt.CreateGradientStopCollection(
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: D2D_POINT_2F {
                    x: rect.x,
                    y: rect.y,
                },
                endPoint: D2D_POINT_2F {
                    x: rect.x,
                    y: rect.y + rect.h,
                },
            };
            let brush: ID2D1LinearGradientBrush =
                self.rt.CreateLinearGradientBrush(&props, None, &col)?;
            Ok(brush.into())
        }

        unsafe fn draw_soft_shadow(&self, rect: DipRect, radius: f32, alpha_scale: f32) {
            if alpha_scale <= 0.01 {
                return;
            }
            let layers = [
                (5.0f32, 4.5f32, 0.10f32),
                (3.0f32, 2.8f32, 0.16f32),
                (1.2f32, 1.2f32, 0.22f32),
            ];
            for (spread, dy, alpha) in layers {
                let shadow_r = DipRect::new(
                    rect.x - spread,
                    rect.y + dy - spread * 0.45,
                    rect.w + spread * 2.0,
                    rect.h + spread * 1.55,
                );
                if let Ok(br) = self
                    .rt
                    .CreateSolidColorBrush(&rgba(0, 0, 0, alpha * alpha_scale), None)
                {
                    self.rt
                        .FillRoundedRectangle(&to_rounded(shadow_r, radius + spread), &br);
                }
            }
        }

        unsafe fn draw_soft_shadow_pill(&self, rect: DipRect, radius: f32, alpha_scale: f32) {
            if alpha_scale <= 0.01 {
                return;
            }
            let layers = [
                (2.8f32, 2.8f32, 0.09f32),
                (1.6f32, 1.6f32, 0.15f32),
                (0.7f32, 0.8f32, 0.21f32),
            ];
            for (spread, dy, alpha) in layers {
                let shadow_r = DipRect::new(
                    rect.x - spread,
                    rect.y + dy - spread * 0.4,
                    rect.w + spread * 2.0,
                    rect.h + spread * 1.45,
                );
                if let Ok(br) = self
                    .rt
                    .CreateSolidColorBrush(&rgba(0, 0, 0, alpha * alpha_scale), None)
                {
                    self.rt
                        .FillRoundedRectangle(&to_rounded(shadow_r, radius + spread), &br);
                }
            }
        }

        unsafe fn draw_top_rim(&self, rect: DipRect, radius: f32, color: D2D1_COLOR_F) {
            let inset = radius.min(rect.w * 0.45);
            if rect.w <= inset * 2.0 + 1.0 {
                return;
            }
            if let Ok(rim) = self.rt.CreateSolidColorBrush(&color, None) {
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: rect.x + inset,
                        y: rect.y + 1.0,
                    },
                    D2D_POINT_2F {
                        x: rect.x + rect.w - inset,
                        y: rect.y + 1.0,
                    },
                    &rim,
                    1.0,
                    None,
                );
            }
        }

        unsafe fn draw_glass_panel_card(&self, rect: DipRect, radius: f32) {
            self.draw_soft_shadow(rect, radius, 1.0);
            let rr = to_rounded(rect, radius);
            if let Ok(grad) = self.make_three_stop_vertical_gradient(
                rect,
                C_PANEL_TOP,
                C_PANEL_MID,
                C_GLASS_BASE,
            ) {
                self.rt.FillRoundedRectangle(&rr, &grad);
            } else if let Ok(fb) = self.rt.CreateSolidColorBrush(&C_GLASS_BASE, None) {
                self.rt.FillRoundedRectangle(&rr, &fb);
            }
            self.draw_top_rim(rect, radius, C_TOP_HIGHLIGHT);
            if let Ok(sb) = self.rt.CreateSolidColorBrush(&C_GLASS_BORDER, None) {
                self.rt.DrawRoundedRectangle(&rr, &sb, 1.0, None);
            }
        }

        unsafe fn draw_glass_pill_surface(
            &self,
            rect: DipRect,
            radius: f32,
            hover_t: f32,
            border_hot: D2D1_COLOR_F,
            alpha_scale: f32,
        ) {
            self.draw_soft_shadow_pill(rect, radius, alpha_scale);
            let rr = to_rounded(rect, radius);
            if let Ok(base_b) = self
                .rt
                .CreateSolidColorBrush(&mul_alpha(C_GLASS_BASE, alpha_scale), None)
            {
                self.rt.FillRoundedRectangle(&rr, &base_b);
            }
            let veil = lerp_color(C_VEIL_REST, C_VEIL_HOVER, hover_t);
            if let Ok(veil_b) = self
                .rt
                .CreateSolidColorBrush(&mul_alpha(veil, alpha_scale), None)
            {
                self.rt.FillRoundedRectangle(&rr, &veil_b);
            }
            self.draw_top_rim(rect, radius, mul_alpha(C_TOP_HIGHLIGHT, alpha_scale));
            let border = lerp_color(C_GLASS_BORDER, border_hot, hover_t);
            if let Ok(sb) = self
                .rt
                .CreateSolidColorBrush(&mul_alpha(border, alpha_scale), None)
            {
                self.rt.DrawRoundedRectangle(&rr, &sb, 1.0, None);
            }
        }

        unsafe fn draw_velox_mark(&self, cx: f32, cy: f32, half: f32, accent_gradient: bool) {
            self.draw_velox_mark_alpha(cx, cy, half, accent_gradient, 1.0);
        }

        unsafe fn draw_velox_mark_alpha(
            &self,
            cx: f32,
            cy: f32,
            half: f32,
            accent_gradient: bool,
            alpha: f32,
        ) {
            let Ok(geo) = self.factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geo.Open() else {
                return;
            };
            sink.BeginFigure(
                D2D_POINT_2F {
                    x: cx - half * 0.72,
                    y: cy - half * 0.56,
                },
                D2D1_FIGURE_BEGIN_HOLLOW,
            );
            sink.AddLine(D2D_POINT_2F {
                x: cx,
                y: cy + half * 0.64,
            });
            sink.AddLine(D2D_POINT_2F {
                x: cx + half * 0.72,
                y: cy - half * 0.56,
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_err() {
                return;
            }
            if accent_gradient {
                if let Ok(grad) = self.make_linear_gradient(
                    D2D_POINT_2F {
                        x: cx - half,
                        y: cy - half,
                    },
                    D2D_POINT_2F {
                        x: cx + half,
                        y: cy + half,
                    },
                    mul_alpha(C_ACCENT_SKY, alpha),
                    mul_alpha(C_ACCENT_BLUE, alpha),
                ) {
                    self.rt.DrawGeometry(&geo, &grad, 2.3, None);
                    return;
                }
            }
            if let Ok(brush) = self
                .rt
                .CreateSolidColorBrush(&mul_alpha(C_WHITE, alpha), None)
            {
                self.rt.DrawGeometry(&geo, &brush, 2.2, None);
            }
        }

        unsafe fn draw_toolbar_handle(&self, center_x: f32, top_y: f32, hover_t: f32, alpha: f32) {
            if alpha <= 0.005 {
                return;
            }
            let bar = DipRect::new(
                center_x - TOOLBAR_HANDLE_WIDTH_DIP * 0.5,
                top_y,
                TOOLBAR_HANDLE_WIDTH_DIP,
                TOOLBAR_HANDLE_HEIGHT_DIP,
            );
            let r = TOOLBAR_HANDLE_HEIGHT_DIP * 0.5;
            let shadow = DipRect::new(bar.x - 1.0, bar.y - 1.0, bar.w + 2.0, bar.h + 2.0);
            if let Ok(sb) = self
                .rt
                .CreateSolidColorBrush(&mul_alpha(C_AETHER_HANDLE_SHADOW, alpha), None)
            {
                self.rt.FillRoundedRectangle(&to_rounded(shadow, r + 1.0), &sb);
            }
            let col = mul_alpha(
                lerp_color(C_AETHER_HANDLE_REST, C_AETHER_HANDLE_HOVER, hover_t),
                alpha,
            );
            if let Ok(fb) = self.rt.CreateSolidColorBrush(&col, None) {
                self.rt.FillRoundedRectangle(&to_rounded(bar, r), &fb);
            }
        }

        unsafe fn draw_icon_speaker(&self, cx: f32, cy: f32, muted: bool, color: D2D1_COLOR_F) {
            let Ok(brush) = self.rt.CreateSolidColorBrush(&color, None) else {
                return;
            };
            if let Ok(geo) = self.factory.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            x: cx - 5.6,
                            y: cy - 2.3,
                        },
                        D2D1_FIGURE_BEGIN_FILLED,
                    );
                    sink.AddLine(D2D_POINT_2F {
                        x: cx - 2.8,
                        y: cy - 2.3,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx + 0.6,
                        y: cy - 5.0,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx + 0.6,
                        y: cy + 5.0,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx - 2.8,
                        y: cy + 2.3,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx - 5.6,
                        y: cy + 2.3,
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    if sink.Close().is_ok() {
                        self.rt.FillGeometry(&geo, &brush, None);
                    }
                }
            }
            if muted {
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 2.4,
                        y: cy - 2.5,
                    },
                    D2D_POINT_2F {
                        x: cx + 6.4,
                        y: cy + 2.5,
                    },
                    &brush,
                    1.5,
                    None,
                );
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 2.4,
                        y: cy + 2.5,
                    },
                    D2D_POINT_2F {
                        x: cx + 6.4,
                        y: cy - 2.5,
                    },
                    &brush,
                    1.5,
                    None,
                );
            } else {
                // Two crisp acoustic wave strokes on the right
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 2.8,
                        y: cy - 2.2,
                    },
                    D2D_POINT_2F {
                        x: cx + 3.6,
                        y: cy,
                    },
                    &brush,
                    1.3,
                    None,
                );
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 3.6,
                        y: cy,
                    },
                    D2D_POINT_2F {
                        x: cx + 2.8,
                        y: cy + 2.2,
                    },
                    &brush,
                    1.3,
                    None,
                );
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 4.9,
                        y: cy - 4.0,
                    },
                    D2D_POINT_2F {
                        x: cx + 6.1,
                        y: cy,
                    },
                    &brush,
                    1.3,
                    None,
                );
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 6.1,
                        y: cy,
                    },
                    D2D_POINT_2F {
                        x: cx + 4.9,
                        y: cy + 4.0,
                    },
                    &brush,
                    1.3,
                    None,
                );
            }
        }

        unsafe fn draw_icon_mic(&self, cx: f32, cy: f32, active: bool, color: D2D1_COLOR_F) {
            let Ok(brush) = self.rt.CreateSolidColorBrush(&color, None) else {
                return;
            };
            let capsule = DipRect::new(cx - 2.2, cy - 5.6, 4.4, 7.0);
            let rr = to_rounded(capsule, 2.2);
            if active {
                self.rt.FillRoundedRectangle(&rr, &brush);
            } else {
                self.rt.DrawRoundedRectangle(&rr, &brush, 1.35, None);
            }
            // U-cradle
            if let Ok(geo) = self.factory.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            x: cx - 4.2,
                            y: cy - 0.8,
                        },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    sink.AddLine(D2D_POINT_2F {
                        x: cx - 4.2,
                        y: cy + 1.2,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx - 2.2,
                        y: cy + 3.2,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx + 2.2,
                        y: cy + 3.2,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx + 4.2,
                        y: cy + 1.2,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: cx + 4.2,
                        y: cy - 0.8,
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    if sink.Close().is_ok() {
                        self.rt.DrawGeometry(&geo, &brush, 1.3, None);
                    }
                }
            }
            // Stem + base
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: cx,
                    y: cy + 3.2,
                },
                D2D_POINT_2F {
                    x: cx,
                    y: cy + 5.6,
                },
                &brush,
                1.3,
                None,
            );
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - 2.5,
                    y: cy + 5.6,
                },
                D2D_POINT_2F {
                    x: cx + 2.5,
                    y: cy + 5.6,
                },
                &brush,
                1.3,
                None,
            );
        }

        unsafe fn draw_icon_laser(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
            let Ok(brush) = self.rt.CreateSolidColorBrush(&color, None) else {
                return;
            };
            self.rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 5.2,
                    radiusY: 5.2,
                },
                &brush,
                1.35,
                None,
            );
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 2.0,
                    radiusY: 2.0,
                },
                &brush,
            );
        }

        unsafe fn draw_icon_fullscreen(
            &self,
            cx: f32,
            cy: f32,
            is_fullscreen: bool,
            color: D2D1_COLOR_F,
        ) {
            let Ok(brush) = self.rt.CreateSolidColorBrush(&color, None) else {
                return;
            };
            let d = 4.8f32;
            let l = 2.8f32;
            let corners = [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)];
            for (sx, sy) in corners {
                if !is_fullscreen {
                    // Outward expand brackets
                    let px = cx + sx * d;
                    let py = cy + sy * d;
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: px, y: py },
                        D2D_POINT_2F {
                            x: px - sx * l,
                            y: py,
                        },
                        &brush,
                        1.4,
                        None,
                    );
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: px, y: py },
                        D2D_POINT_2F {
                            x: px,
                            y: py - sy * l,
                        },
                        &brush,
                        1.4,
                        None,
                    );
                } else {
                    // Inward exit-fullscreen brackets
                    let px = cx + sx * (d - l);
                    let py = cy + sy * (d - l);
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: px, y: py },
                        D2D_POINT_2F {
                            x: px + sx * l,
                            y: py,
                        },
                        &brush,
                        1.4,
                        None,
                    );
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: px, y: py },
                        D2D_POINT_2F {
                            x: px,
                            y: py + sy * l,
                        },
                        &brush,
                        1.4,
                        None,
                    );
                }
            }
        }

        unsafe fn draw_icon_close(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
            let Ok(brush) = self.rt.CreateSolidColorBrush(&color, None) else {
                return;
            };
            let d = 3.7f32;
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - d,
                    y: cy - d,
                },
                D2D_POINT_2F {
                    x: cx + d,
                    y: cy + d,
                },
                &brush,
                1.55,
                None,
            );
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - d,
                    y: cy + d,
                },
                D2D_POINT_2F {
                    x: cx + d,
                    y: cy - d,
                },
                &brush,
                1.55,
                None,
            );
        }

        unsafe fn fill_and_stroke_rounded(
            &self,
            rect: DipRect,
            radius: f32,
            fill: D2D1_COLOR_F,
            border: D2D1_COLOR_F,
            stroke_w: f32,
        ) {
            let rr = to_rounded(rect, radius);
            if let Ok(fill_b) = self.rt.CreateSolidColorBrush(&fill, None) {
                self.rt.FillRoundedRectangle(&rr, &fill_b);
            }
            if stroke_w > 0.0 {
                if let Ok(stroke_b) = self.rt.CreateSolidColorBrush(&border, None) {
                    self.rt.DrawRoundedRectangle(&rr, &stroke_b, stroke_w, None);
                }
            }
        }

        unsafe fn fill_aether_primary_pill(
            &self,
            rect: DipRect,
            radius: f32,
            hover_t: f32,
        ) {
            let rr = to_rounded(rect, radius);
            let fill = lerp_color(C_ACCENT_SKY, C_ACCENT_SKY_HOVER, hover_t);
            if let Ok(fb) = self.rt.CreateSolidColorBrush(&fill, None) {
                self.rt.FillRoundedRectangle(&rr, &fb);
            }
            self.draw_top_rim(rect, radius, C_TOP_HIGHLIGHT_ACCENT);
            if let Ok(sb) = self.rt.CreateSolidColorBrush(&C_ACCENT_SKY_HOVER, None) {
                self.rt.DrawRoundedRectangle(&rr, &sb, 1.0, None);
            }
        }

        unsafe fn fill_aether_active_glass_pill(
            &self,
            rect: DipRect,
            radius: f32,
            hover_t: f32,
        ) {
            let rr = to_rounded(rect, radius);
            let fill = lerp_color(C_VEIL_ACTIVE_REST, C_VEIL_ACTIVE_HOVER, hover_t);
            let border = lerp_color(C_ACCENT_BORDER, C_ACCENT_BORDER_HOVER, hover_t);
            if let Ok(fb) = self.rt.CreateSolidColorBrush(&fill, None) {
                self.rt.FillRoundedRectangle(&rr, &fb);
            }
            self.draw_top_rim(rect, radius, C_TOP_HIGHLIGHT);
            if let Ok(sb) = self.rt.CreateSolidColorBrush(&border, None) {
                self.rt.DrawRoundedRectangle(&rr, &sb, 1.0, None);
            }
        }

        unsafe fn paint_reconnecting_banner(
            &self,
            attempt: u8,
            max_attempts: u8,
            layout: &OverlayLayout,
            anim: &OverlayAnimState,
            pressed: Option<OverlayAction>,
        ) {
            let pill = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
            let cap_r = pill.h * 0.5;
            self.draw_soft_shadow_pill(pill, cap_r, 1.0);
            let rr = to_rounded(pill, cap_r);
            if let Ok(grad) = self.make_three_stop_vertical_gradient(
                pill,
                C_PANEL_TOP,
                C_PANEL_MID,
                C_GLASS_BASE,
            ) {
                self.rt.FillRoundedRectangle(&rr, &grad);
            } else if let Ok(fb) = self.rt.CreateSolidColorBrush(&C_GLASS_BASE, None) {
                self.rt.FillRoundedRectangle(&rr, &fb);
            }
            if let Ok(veil_b) = self.rt.CreateSolidColorBrush(&C_VEIL_REST, None) {
                self.rt.FillRoundedRectangle(&rr, &veil_b);
            }
            self.draw_top_rim(pill, cap_r, C_TOP_HIGHLIGHT);
            if let Ok(sb) = self.rt.CreateSolidColorBrush(&C_ACCENT_BORDER, None) {
                self.rt.DrawRoundedRectangle(&rr, &sb, 1.0, None);
            }

            // Glowing Aether Sky status beacon on the left
            let dot_x = 18.0f32;
            let dot_y = layout.height_dip * 0.5;
            if let Ok(halo_b) = self
                .rt
                .CreateSolidColorBrush(&rgba(110, 181, 255, 0.24), None)
            {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: dot_x, y: dot_y },
                        radiusX: 7.5,
                        radiusY: 7.5,
                    },
                    &halo_b,
                );
            }
            if let Ok(dot_b) = self.rt.CreateSolidColorBrush(&C_ACCENT_SKY, None) {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: dot_x, y: dot_y },
                        radiusX: 3.8,
                        radiusY: 3.8,
                    },
                    &dot_b,
                );
            }
            if let Ok(core_b) = self.rt.CreateSolidColorBrush(&C_WHITE, None) {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: dot_x, y: dot_y },
                        radiusX: 1.4,
                        radiusY: 1.4,
                    },
                    &core_b,
                );
            }

            let msg = pick(
                format!("Riconnessione in corso… ({attempt}/{max_attempts})"),
                format!("Reconnecting… ({attempt}/{max_attempts})"),
            );
            self.draw_text(
                &msg,
                &self.formats.row_label,
                DipRect::new(32.0, 1.0, 212.0, layout.height_dip - 2.0),
                C_TEXT_PRIMARY,
            );
            self.draw_text(
                tr("Esc · annulla"),
                &self.formats.small_right,
                DipRect::new(244.0, 1.0, 68.0, layout.height_dip - 2.0),
                C_TEXT_SECONDARY,
            );

            for region in &layout.hits {
                if region.action == OverlayAction::CancelReconnect {
                    let ht = effective_hover_t(anim, region.action, pressed);
                    let r = region.rect.h * 0.5;
                    self.fill_and_stroke_rounded(
                        region.rect,
                        r,
                        lerp_color(C_VEIL_REST, C_DANGER_HOVER, ht),
                        lerp_color(C_GLASS_BORDER, C_DANGER_BORDER_HOVER, ht),
                        1.0,
                    );
                    self.draw_text(
                        "×",
                        &self.formats.pill,
                        region.rect,
                        lerp_color(C_TEXT_PRIMARY, C_DANGER_TEXT, ht),
                    );
                }
            }
        }

        unsafe fn paint_collapsed(
            &self,
            vm: &OverlayRenderVm,
            layout: &OverlayLayout,
            anim: &OverlayAnimState,
            pressed: Option<OverlayAction>,
        ) {
            if vm.transfer.active {
                let ht = effective_hover_t(anim, OverlayAction::OpenFilesView, pressed);
                let badge = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
                let cap_r = badge.h * 0.5;
                self.draw_glass_pill_surface(badge, cap_r, ht, C_ACCENT_BORDER_HOVER, 1.0);
                self.draw_velox_mark(18.0, layout.height_dip * 0.44, 6.2, true);
                let label = vm.transfer.compact_badge_text();
                self.draw_text(
                    &label,
                    &self.formats.small_left,
                    DipRect::new(30.0, 2.0, layout.width_dip - 38.0, 22.0),
                    C_TEXT_PRIMARY,
                );
                let track =
                    DipRect::new(14.0, layout.height_dip - 6.0, layout.width_dip - 28.0, 3.5);
                self.fill_and_stroke_rounded(track, 1.75, C_TRACK_BG, C_TRANSPARENT, 0.0);
                let frac = vm.transfer.progress_fraction();
                if frac > 0.01 {
                    let fill_r = DipRect::new(track.x, track.y, (track.w * frac).max(3.5), track.h);
                    if let Ok(grad) = self.make_linear_gradient(
                        D2D_POINT_2F {
                            x: fill_r.x,
                            y: fill_r.y,
                        },
                        D2D_POINT_2F {
                            x: fill_r.x + fill_r.w,
                            y: fill_r.y,
                        },
                        C_ACCENT_SKY,
                        C_ACCENT_BLUE,
                    ) {
                        self.rt.FillRoundedRectangle(&to_rounded(fill_r, 1.75), &grad);
                    } else {
                        self.fill_and_stroke_rounded(
                            fill_r,
                            1.75,
                            C_ACCENT_SKY,
                            C_TRANSPARENT,
                            0.0,
                        );
                    }
                }
                return;
            }

            if vm.transfer.active_toast().is_some() {
                for region in &layout.hits {
                    let ht = effective_hover_t(anim, region.action, pressed);
                    let pill = DipRect::new(
                        region.rect.x + 0.5,
                        region.rect.y + 0.5,
                        region.rect.w - 1.0,
                        region.rect.h - 1.0,
                    );
                    let pill_r = pill.h * 0.5;
                    match region.action {
                        OverlayAction::ToggleMenu => {
                            let laser_glow = vm.laser_mode_enabled;
                            if laser_glow {
                                self.draw_soft_shadow_pill(pill, pill_r, 1.0);
                                let rr = to_rounded(pill, pill_r);
                                if let Ok(base_b) =
                                    self.rt.CreateSolidColorBrush(&C_GLASS_BASE, None)
                                {
                                    self.rt.FillRoundedRectangle(&rr, &base_b);
                                }
                                self.fill_and_stroke_rounded(
                                    pill,
                                    pill_r,
                                    lerp_color(C_PURPLE_BG, C_PURPLE_BG_HOVER, ht),
                                    lerp_color(C_PURPLE_BORDER, C_PURPLE_BORDER_HOVER, ht),
                                    1.0,
                                );
                                self.draw_top_rim(pill, pill_r, C_TOP_HIGHLIGHT);
                            } else {
                                self.draw_glass_pill_surface(
                                    pill,
                                    pill_r,
                                    ht,
                                    C_ACCENT_BORDER_HOVER,
                                    1.0,
                                );
                            }
                            self.draw_velox_mark(
                                region.rect.x + region.rect.w * 0.5,
                                region.rect.y + region.rect.h * 0.5,
                                8.0,
                                !laser_glow,
                            );
                        }
                        OverlayAction::OpenFilesView => {
                            if let Some(toast) = vm.transfer.active_toast() {
                                let toast_alpha = anim.toast_alpha();
                                let toast_dy = anim.toast_slide_y_dip();
                                let anim_pill =
                                    DipRect::new(pill.x, pill.y + toast_dy, pill.w, pill.h);
                                let toast_r = anim_pill.h * 0.5;
                                let is_ok = (vm.transfer.finished && vm.transfer.success)
                                    || toast.starts_with('✓')
                                    || toast == tr("Appunto inviato al PC")
                                    || toast == tr("Link aperto sul PC");
                                self.draw_soft_shadow_pill(anim_pill, toast_r, toast_alpha);
                                let rr = to_rounded(anim_pill, toast_r);
                                if let Ok(base_b) = self.rt.CreateSolidColorBrush(
                                    &mul_alpha(C_GLASS_BASE, toast_alpha),
                                    None,
                                ) {
                                    self.rt.FillRoundedRectangle(&rr, &base_b);
                                }
                                let (veil, border, fg) = if is_ok {
                                    (
                                        lerp_color(C_GREEN_BG, C_GREEN_BG_HOVER, ht),
                                        lerp_color(C_GREEN_BORDER, C_GREEN, ht),
                                        C_GREEN,
                                    )
                                } else {
                                    (
                                        lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht),
                                        lerp_color(C_GLASS_BORDER, C_ACCENT_BORDER_HOVER, ht),
                                        C_TEXT_PRIMARY,
                                    )
                                };
                                if let Ok(veil_b) = self
                                    .rt
                                    .CreateSolidColorBrush(&mul_alpha(veil, toast_alpha), None)
                                {
                                    self.rt.FillRoundedRectangle(&rr, &veil_b);
                                }
                                self.draw_top_rim(
                                    anim_pill,
                                    toast_r,
                                    mul_alpha(C_TOP_HIGHLIGHT, toast_alpha),
                                );
                                if let Ok(border_b) = self
                                    .rt
                                    .CreateSolidColorBrush(&mul_alpha(border, toast_alpha), None)
                                {
                                    self.rt.DrawRoundedRectangle(&rr, &border_b, 1.0, None);
                                }
                                self.draw_text(
                                    toast,
                                    &self.formats.small_left,
                                    DipRect::new(
                                        anim_pill.x + 12.0,
                                        anim_pill.y + 1.0,
                                        anim_pill.w - 24.0,
                                        anim_pill.h - 2.0,
                                    ),
                                    mul_alpha(fg, toast_alpha),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                return;
            }

            // Hidden settled handle-only state (`48×5 DIP` centered translucent pill).
            let reveal_t = anim.toolbar_reveal_t();
            if layout.toolbar_hidden && reveal_t <= 0.001 {
                let ht = effective_hover_t(anim, OverlayAction::RevealToolbar, pressed);
                self.draw_toolbar_handle(layout.width_dip * 0.5, 4.0, ht, 1.0);
                return;
            }

            // Cross-fade the thin `48×5` handle while sliding between hidden and revealed.
            if reveal_t < 0.995 {
                let handle_alpha = (1.0 - reveal_t).clamp(0.0, 1.0);
                self.draw_toolbar_handle(layout.width_dip * 0.5, 4.0, 0.0, handle_alpha);
            }
            if reveal_t <= 0.005 {
                return;
            }

            // Revealed Aether Glass Floating Toolbar (`radius: 999px`, `rgba(21,21,24,0.86)`,
            // `1px` specular top rim `rgba(255,255,255,0.18)`, soft drop shadow).
            let slide_dy = -(1.0 - reveal_t) * 14.0;
            let capsule = DipRect::new(
                0.5,
                0.5 + slide_dy,
                layout.width_dip - 1.0,
                layout.height_dip - 1.0,
            );
            let cap_r = capsule.h * 0.5;
            self.draw_soft_shadow_pill(capsule, cap_r, reveal_t);
            let cap_rr = to_rounded(capsule, cap_r);
            if let Ok(bg_b) = self
                .rt
                .CreateSolidColorBrush(&mul_alpha(C_AETHER_TOOLBAR_BG, reveal_t), None)
            {
                self.rt.FillRoundedRectangle(&cap_rr, &bg_b);
            }
            self.draw_top_rim(capsule, cap_r, mul_alpha(C_AETHER_TOOLBAR_RIM, reveal_t));
            if let Ok(border_b) = self
                .rt
                .CreateSolidColorBrush(&mul_alpha(C_AETHER_TOOLBAR_BORDER, reveal_t), None)
            {
                self.rt.DrawRoundedRectangle(&cap_rr, &border_b, 1.0, None);
            }

            // Read-only live `RTT ms · FPS` badge
            if layout.toolbar_stats_rect.w > 1.0 {
                let sr = DipRect::new(
                    layout.toolbar_stats_rect.x,
                    layout.toolbar_stats_rect.y + slide_dy,
                    layout.toolbar_stats_rect.w,
                    layout.toolbar_stats_rect.h,
                );
                let sr_r = sr.h * 0.5;
                self.fill_and_stroke_rounded(
                    sr,
                    sr_r,
                    mul_alpha(C_AETHER_STATS_BG, reveal_t),
                    mul_alpha(C_AETHER_STATS_BORDER, reveal_t),
                    1.0,
                );
                let (badge_text, tier) = format_toolbar_rtt_fps_badge(vm.stats);
                let tier_col = match tier {
                    ToolbarLatencyTier::Good => C_GREEN,
                    ToolbarLatencyTier::Warn => C_AMBER,
                    ToolbarLatencyTier::Bad => C_DANGER,
                    ToolbarLatencyTier::Unknown => C_TEXT_MUTED,
                };
                if let Ok(dot_b) = self
                    .rt
                    .CreateSolidColorBrush(&mul_alpha(tier_col, reveal_t), None)
                {
                    self.rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: sr.x + 10.0,
                                y: sr.y + sr.h * 0.5,
                            },
                            radiusX: 2.8,
                            radiusY: 2.8,
                        },
                        &dot_b,
                    );
                }
                let txt_col = if tier == ToolbarLatencyTier::Unknown {
                    C_TEXT_MUTED
                } else {
                    lerp_color(C_TEXT_PRIMARY, tier_col, 0.32)
                };
                self.draw_text(
                    &badge_text,
                    &self.formats.small_left,
                    DipRect::new(sr.x + 16.5, sr.y, sr.w - 20.0, sr.h),
                    mul_alpha(txt_col, reveal_t),
                );
            }

            // Interactive 1-click toolbar pills
            for region in &layout.hits {
                let ht = effective_hover_t(anim, region.action, pressed);
                let is_press = pressed == Some(region.action);
                let r = DipRect::new(
                    region.rect.x,
                    region.rect.y + slide_dy,
                    region.rect.w,
                    region.rect.h,
                );
                let pr = r.h * 0.5;
                let cx = r.x + r.w * 0.5;
                let cy = r.y + r.h * 0.5;

                match region.action {
                    OverlayAction::ToggleMenu => {
                        let bg = if is_press {
                            C_VEIL_PRESS
                        } else {
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht)
                        };
                        let border = lerp_color(C_AETHER_STATS_BORDER, C_ACCENT_BORDER_HOVER, ht);
                        self.fill_and_stroke_rounded(
                            r,
                            pr,
                            mul_alpha(bg, reveal_t),
                            mul_alpha(border, reveal_t),
                            1.0,
                        );
                        self.draw_velox_mark_alpha(cx, cy, 6.2, true, reveal_t);
                    }
                    OverlayAction::OpenFilesView => {
                        let bg = if is_press {
                            C_VEIL_PRESS
                        } else {
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht)
                        };
                        let border = lerp_color(C_TRANSPARENT, C_GLASS_BORDER_HOVER, ht);
                        self.fill_and_stroke_rounded(
                            r,
                            pr,
                            mul_alpha(bg, reveal_t),
                            mul_alpha(border, reveal_t),
                            1.0,
                        );
                        self.draw_text(
                            tr("⇄ File"),
                            &self.formats.pill,
                            r,
                            mul_alpha(lerp_color(C_TEXT_PRIMARY, C_ACCENT_SKY, ht), reveal_t),
                        );
                    }
                    OverlayAction::OpenClipboardView => {
                        let bg = if is_press {
                            C_VEIL_PRESS
                        } else {
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht)
                        };
                        let border = lerp_color(C_TRANSPARENT, C_GLASS_BORDER_HOVER, ht);
                        self.fill_and_stroke_rounded(
                            r,
                            pr,
                            mul_alpha(bg, reveal_t),
                            mul_alpha(border, reveal_t),
                            1.0,
                        );
                        self.draw_text(
                            tr("Appunti"),
                            &self.formats.pill,
                            r,
                            mul_alpha(lerp_color(C_TEXT_PRIMARY, C_ACCENT_SKY, ht), reveal_t),
                        );
                    }
                    OverlayAction::ToggleAudioMute => {
                        let (bg, border, icon_col) = if vm.audio_muted {
                            (
                                lerp_color(C_DANGER_BG, C_DANGER_HOVER, ht),
                                lerp_color(C_DANGER_BORDER, C_DANGER_BORDER_HOVER, ht),
                                C_DANGER_TEXT,
                            )
                        } else {
                            (
                                if is_press {
                                    C_VEIL_PRESS
                                } else {
                                    lerp_color(C_TRANSPARENT, C_VEIL_HOVER, ht)
                                },
                                lerp_color(C_TRANSPARENT, C_GLASS_BORDER_HOVER, ht),
                                lerp_color(C_TEXT_SECONDARY, C_TEXT_PRIMARY, ht),
                            )
                        };
                        self.fill_and_stroke_rounded(
                            r,
                            pr,
                            mul_alpha(bg, reveal_t),
                            mul_alpha(border, reveal_t),
                            1.0,
                        );
                        self.draw_icon_speaker(
                            cx,
                            cy,
                            vm.audio_muted,
                            mul_alpha(icon_col, reveal_t),
                        );
                    }
                    OverlayAction::ToggleMicrophone => {
                        let (bg, border, icon_col) = if vm.mic_enabled {
                            (
                                lerp_color(C_GREEN_BG, C_GREEN_BG_HOVER, ht),
                                lerp_color(C_GREEN_BORDER, C_GREEN, ht),
                                C_GREEN,
                            )
                        } else {
                            (
                                if is_press {
                                    C_VEIL_PRESS
                                } else {
                                    lerp_color(C_TRANSPARENT, C_VEIL_HOVER, ht)
                                },
                                lerp_color(C_TRANSPARENT, C_GLASS_BORDER_HOVER, ht),
                                lerp_color(C_TEXT_SECONDARY, C_TEXT_PRIMARY, ht),
                            )
                        };
                        self.fill_and_stroke_rounded(
                            r,
                            pr,
                            mul_alpha(bg, reveal_t),
                            mul_alpha(border, reveal_t),
                            1.0,
                        );
                        self.draw_icon_mic(cx, cy, vm.mic_enabled, mul_alpha(icon_col, reveal_t));
                    }
                    OverlayAction::ToggleLaserMode => {
                        let (bg, border, icon_col) = if vm.laser_mode_enabled {
                            (
                                lerp_color(C_PURPLE_BG, C_PURPLE_BG_HOVER, ht),
                                lerp_color(C_PURPLE_BORDER, C_PURPLE_BORDER_HOVER, ht),
                                C_PURPLE,
                            )
                        } else {
                            (
                                if is_press {
                                    C_VEIL_PRESS
                                } else {
                                    lerp_color(C_TRANSPARENT, C_VEIL_HOVER, ht)
                                },
                                lerp_color(C_TRANSPARENT, C_GLASS_BORDER_HOVER, ht),
                                lerp_color(C_TEXT_SECONDARY, C_TEXT_PRIMARY, ht),
                            )
                        };
                        self.fill_and_stroke_rounded(
                            r,
                            pr,
                            mul_alpha(bg, reveal_t),
                            mul_alpha(border, reveal_t),
                            1.0,
                        );
                        self.draw_icon_laser(cx, cy, mul_alpha(icon_col, reveal_t));
                    }
                    OverlayAction::SwitchDisplay(_) => {
                        let bg = if is_press {
                            C_VEIL_PRESS
                        } else {
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht)
                        };
                        let border = lerp_color(C_TRANSPARENT, C_ACCENT_BORDER, ht);
                        self.fill_and_stroke_rounded(
                            r,
                            pr,
                            mul_alpha(bg, reveal_t),
                            mul_alpha(border, reveal_t),
                            1.0,
                        );
                        let active_slot = vm
                            .displays
                            .iter()
                            .position(|d| d.index == vm.active_display)
                            .map_or(usize::from(vm.active_display) + 1, |p| p + 1);
                        let label = format!("M{active_slot}/{}", vm.displays.len().max(1));
                        self.draw_text(
                            &label,
                            &self.formats.pill,
                            r,
                            mul_alpha(lerp_color(C_TEXT_PRIMARY, C_ACCENT_SKY, ht), reveal_t),
                        );
                    }
                    OverlayAction::ToggleFullscreen => {
                        let (bg, border, icon_col) = if vm.is_fullscreen {
                            (
                                lerp_color(C_VEIL_ACTIVE_REST, C_VEIL_ACTIVE_HOVER, ht),
                                lerp_color(C_ACCENT_BORDER, C_ACCENT_BORDER_HOVER, ht),
                                C_ACCENT_SKY,
                            )
                        } else {
                            (
                                if is_press {
                                    C_VEIL_PRESS
                                } else {
                                    lerp_color(C_TRANSPARENT, C_VEIL_HOVER, ht)
                                },
                                lerp_color(C_TRANSPARENT, C_GLASS_BORDER_HOVER, ht),
                                lerp_color(C_TEXT_SECONDARY, C_TEXT_PRIMARY, ht),
                            )
                        };
                        self.fill_and_stroke_rounded(
                            r,
                            pr,
                            mul_alpha(bg, reveal_t),
                            mul_alpha(border, reveal_t),
                            1.0,
                        );
                        self.draw_icon_fullscreen(
                            cx,
                            cy,
                            vm.is_fullscreen,
                            mul_alpha(icon_col, reveal_t),
                        );
                    }
                    OverlayAction::Disconnect => {
                        let bg = if is_press {
                            C_DANGER_HOVER
                        } else {
                            lerp_color(C_DANGER_BG, C_DANGER_HOVER, ht)
                        };
                        let border = lerp_color(C_DANGER_BORDER, C_DANGER_BORDER_HOVER, ht);
                        self.fill_and_stroke_rounded(
                            r,
                            pr,
                            mul_alpha(bg, reveal_t),
                            mul_alpha(border, reveal_t),
                            1.0,
                        );
                        self.draw_icon_close(cx, cy, mul_alpha(C_DANGER_TEXT, reveal_t));
                    }
                    _ => {}
                }
            }
        }

        unsafe fn paint_main_view(
            &self,
            vm: &OverlayRenderVm,
            layout: &OverlayLayout,
            anim: &OverlayAnimState,
            pressed: Option<OverlayAction>,
        ) {
            let card = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
            self.draw_glass_panel_card(card, 18.0);

            // Header: Velox emblem + title + shortcut hint
            self.draw_velox_mark(22.0, 22.0, 6.5, true);
            self.draw_text(
                "Velox",
                &self.formats.title,
                DipRect::new(34.0, 11.0, 88.0, 22.0),
                C_TEXT_PRIMARY,
            );
            self.draw_text(
                "Ctrl+Shift+M",
                &self.formats.row_value,
                DipRect::new(152.0, 12.0, 110.0, 20.0),
                C_TEXT_MUTED,
            );

            // Live telemetry recessed glass tray
            self.fill_and_stroke_rounded(
                layout.stats_rect,
                11.0,
                C_INSET_BG,
                C_GLASS_BORDER_SOFT,
                1.0,
            );
            let stats_line = vm.stats_summary();
            let stats_color = if vm.telemetry.zero_copy {
                C_ACCENT_SKY
            } else {
                C_TEXT_PRIMARY
            };
            self.draw_text(
                &stats_line,
                &self.formats.stats,
                DipRect::new(
                    layout.stats_rect.x + 6.0,
                    layout.stats_rect.y,
                    layout.stats_rect.w - 12.0,
                    layout.stats_rect.h,
                ),
                stats_color,
            );

            // Section labels
            self.draw_text(
                tr("QUALITÀ"),
                &self.formats.section,
                DipRect::new(12.0, layout.quality_label_y, 160.0, 14.0),
                C_TEXT_SECONDARY,
            );
            self.draw_text(
                tr("MONITOR"),
                &self.formats.section,
                DipRect::new(12.0, layout.monitor_label_y, 160.0, 14.0),
                C_TEXT_SECONDARY,
            );
            self.draw_text(
                tr("RISOLUZIONE HOST"),
                &self.formats.section,
                DipRect::new(12.0, layout.resolution_label_y, 180.0, 14.0),
                C_TEXT_SECONDARY,
            );
            self.draw_text(
                tr("CONTROLLI RAPIDI"),
                &self.formats.section,
                DipRect::new(12.0, layout.toggles_label_y, 180.0, 14.0),
                C_TEXT_SECONDARY,
            );

            let display_slots = vm.display_slots();

            for region in &layout.hits {
                let is_press = pressed == Some(region.action);
                let ht = effective_hover_t(anim, region.action, pressed);
                match region.action {
                    OverlayAction::CloseMenu => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            region.rect.h * 0.5,
                            if is_press {
                                C_VEIL_PRESS
                            } else {
                                lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht)
                            },
                            lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, ht),
                            1.0,
                        );
                        self.draw_text("×", &self.formats.pill, region.rect, C_TEXT_PRIMARY);
                    }
                    OverlayAction::SetProfile(prof) => {
                        let active = vm.profile == prof;
                        let label = match prof {
                            QualityProfile::CellularLow => "4G",
                            QualityProfile::Auto => "Auto",
                            QualityProfile::Balanced => "Balanced",
                            QualityProfile::LanUltra => "Ultra",
                            QualityProfile::Ultra120 => "Ultra 120",
                        };
                        self.draw_segmented_pill(region.rect, label, active, ht, is_press);
                    }
                    OverlayAction::SwitchDisplay(idx) => {
                        let active = vm.active_display == idx;
                        let label = display_slots
                            .iter()
                            .find(|(i, _)| *i == idx)
                            .map(|(_, s)| s.as_str())
                            .unwrap_or("Display");
                        self.draw_segmented_pill(region.rect, label, active, ht, is_press);
                    }
                    OverlayAction::SetResolution(choice) => {
                        let active = vm.resolution_choice == choice;
                        let label = match choice {
                            OverlayResolutionChoice::KeepHost => "Host",
                            OverlayResolutionChoice::MatchClient => tr("Adatta"),
                            OverlayResolutionChoice::Fixed1080p => "1080p",
                        };
                        self.draw_segmented_pill(region.rect, label, active, ht, is_press);
                    }
                    OverlayAction::ToggleVsync => {
                        self.draw_toggle_row(
                            region.rect,
                            "VSync",
                            if vm.vsync_enabled { "ON" } else { "OFF" },
                            vm.vsync_enabled,
                            ht,
                            is_press,
                        );
                    }
                    OverlayAction::ToggleRelativeMouse => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Mouse Relativo (Ctrl+Shift+R)"),
                            if vm.relative_mouse_enabled { "ON" } else { "OFF" },
                            vm.relative_mouse_enabled,
                            ht,
                            is_press,
                        );
                    }
                    OverlayAction::ToggleImmersiveKeys => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Tasti Immersivi (Ctrl+Shift+I)"),
                            if vm.immersive_keys_enabled { "ON" } else { "OFF" },
                            vm.immersive_keys_enabled,
                            ht,
                            is_press,
                        );
                    }
                    OverlayAction::ToggleAudioMute => {
                        self.draw_toggle_row(
                            region.rect,
                            "Audio",
                            if vm.audio_muted { tr("Muto") } else { "ON" },
                            !vm.audio_muted,
                            ht,
                            is_press,
                        );
                    }
                    OverlayAction::ToggleMicrophone => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Microfono"),
                            if vm.mic_enabled { "ON" } else { "OFF" },
                            vm.mic_enabled,
                            ht,
                            is_press,
                        );
                    }
                    OverlayAction::ToggleChroma444 => {
                        let is_444 = vm.chroma_mode == super::ChromaMode::Sharp444;
                        self.draw_toggle_row(
                            region.rect,
                            tr("Nitidezza 4:4:4"),
                            if is_444 { "4:4:4" } else { "4:2:0" },
                            is_444,
                            ht,
                            is_press,
                        );
                    }
                    OverlayAction::ToggleLaserMode => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Puntatore Laser (Ctrl+Shift+L)"),
                            if vm.laser_mode_enabled { "ON" } else { "OFF" },
                            vm.laser_mode_enabled,
                            ht,
                            is_press,
                        );
                    }
                    OverlayAction::TogglePrivacyMode => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Schermo Nero PC (Privacy)"),
                            if vm.privacy_mode_enabled { "ON" } else { "OFF" },
                            vm.privacy_mode_enabled,
                            ht,
                            is_press,
                        );
                    }
                    OverlayAction::ToggleFullscreen => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Finestra / Fullscreen (F11)"),
                            if vm.is_fullscreen {
                                "Full"
                            } else {
                                tr("Finestra")
                            },
                            vm.is_fullscreen,
                            ht,
                            is_press,
                        );
                    }
                    OverlayAction::OpenFilesView => {
                        self.fill_aether_primary_pill(region.rect, region.rect.h * 0.5, ht);
                        self.draw_text(
                            tr("File & Progetti (Ag-Sync) →"),
                            &self.formats.row_label,
                            DipRect::new(
                                region.rect.x + 12.0,
                                region.rect.y,
                                region.rect.w - 94.0,
                                region.rect.h,
                            ),
                            C_ACCENT_INK,
                        );
                        let right_badge = if vm.transfer.active {
                            vm.transfer.compact_badge_text()
                        } else {
                            "Ctrl+Shift+F".to_owned()
                        };
                        self.draw_text(
                            &right_badge,
                            &self.formats.small_right,
                            DipRect::new(
                                region.rect.x + region.rect.w - 90.0,
                                region.rect.y,
                                80.0,
                                region.rect.h,
                            ),
                            mul_alpha(C_ACCENT_INK, 0.80),
                        );
                    }
                    OverlayAction::OpenClipboardView => {
                        let bg = if is_press {
                            C_VEIL_PRESS
                        } else {
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht)
                        };
                        let border = lerp_color(C_GLASS_BORDER, C_ACCENT_BORDER_HOVER, ht);
                        self.fill_and_stroke_rounded(
                            region.rect,
                            region.rect.h * 0.5,
                            bg,
                            border,
                            1.0,
                        );
                        self.draw_text(
                            tr("Cronologia Appunti →"),
                            &self.formats.row_label,
                            DipRect::new(
                                region.rect.x + 12.0,
                                region.rect.y,
                                region.rect.w - 76.0,
                                region.rect.h,
                            ),
                            C_TEXT_PRIMARY,
                        );
                        let count_badge = format!("{}/20", vm.clipboard_history.entries.len());
                        self.draw_text(
                            &count_badge,
                            &self.formats.small_right,
                            DipRect::new(
                                region.rect.x + region.rect.w - 66.0,
                                region.rect.y,
                                56.0,
                                region.rect.h,
                            ),
                            if vm.clipboard_history.entries.is_empty() {
                                C_TEXT_MUTED
                            } else {
                                C_ACCENT_SKY
                            },
                        );
                    }
                    OverlayAction::SendCtrlAltDel => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            region.rect.h * 0.5,
                            if is_press {
                                C_VEIL_PRESS
                            } else {
                                lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht)
                            },
                            lerp_color(C_GLASS_BORDER, C_GLASS_BORDER_HOVER, ht),
                            1.0,
                        );
                        self.draw_text(
                            "Ctrl+Alt+Del",
                            &self.formats.pill,
                            region.rect,
                            C_AMBER,
                        );
                    }
                    OverlayAction::Disconnect => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            region.rect.h * 0.5,
                            lerp_color(C_DANGER_BG, C_DANGER_HOVER, ht),
                            lerp_color(C_DANGER_BORDER, C_DANGER_BORDER_HOVER, ht),
                            1.0,
                        );
                        self.draw_text(
                            tr("Disconnetti"),
                            &self.formats.pill,
                            region.rect,
                            lerp_color(C_DANGER_TEXT, C_TEXT_PRIMARY, ht),
                        );
                    }
                    _ => {}
                }
            }
        }

        unsafe fn paint_files_view(
            &self,
            vm: &OverlayRenderVm,
            layout: &OverlayLayout,
            anim: &OverlayAnimState,
            pressed: Option<OverlayAction>,
        ) {
            let fl = layout.files_layout;
            let card = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
            self.draw_glass_panel_card(card, 18.0);

            // Title centered between Back and Close buttons
            self.draw_text(
                tr("File & Progetti"),
                &self.formats.title_center,
                DipRect::new(98.0, 10.0, layout.width_dip - 140.0, 24.0),
                C_TEXT_PRIMARY,
            );
            // Drag & Drop + bidirectional transfer hint
            self.draw_text(
                tr("Trascina qui, usa Ctrl+C/V o scegli file/progetto"),
                &self.formats.small_left,
                fl.hint_rect,
                C_TEXT_MUTED,
            );

            // Section titles
            self.draw_text(
                tr("INVIA → PC CONTROLLATO"),
                &self.formats.section,
                DipRect::new(12.0, fl.send_label_y, 260.0, 14.0),
                C_TEXT_SECONDARY,
            );
            self.draw_text(
                tr("STATO TRASFERIMENTO"),
                &self.formats.section,
                DipRect::new(12.0, fl.status_label_y, 220.0, 14.0),
                C_TEXT_SECONDARY,
            );

            // Status / Live Progress card
            self.fill_and_stroke_rounded(
                fl.status_card_rect,
                12.0,
                C_INSET_BG,
                C_GLASS_BORDER_SOFT,
                1.0,
            );
            let t = &vm.transfer;
            let top_left_r = DipRect::new(
                fl.status_card_rect.x + 10.0,
                fl.status_card_rect.y + 6.0,
                fl.status_card_rect.w - 64.0,
                18.0,
            );
            let top_right_r = DipRect::new(
                fl.status_card_rect.x + fl.status_card_rect.w - 54.0,
                fl.status_card_rect.y + 6.0,
                44.0,
                18.0,
            );
            let bottom_r = DipRect::new(
                fl.status_card_rect.x + 10.0,
                fl.status_card_rect.y + 42.0,
                fl.status_card_rect.w - 20.0,
                16.0,
            );

            let (headline, headline_color, pct_label, bar_color, bar_frac, subline) = if t.active {
                let dir_label = match t.direction {
                    Some(FileTransferDirection::Download) => "↓ Download",
                    _ => tr("↑ Invio"),
                };
                let head = if t.root_name.is_empty() {
                    format!("{dir_label}...")
                } else {
                    format!("{dir_label}: {}", t.root_name)
                };
                let mut sub = if t.total_files == 0 {
                    tr("Preparazione trasferimento...").to_owned()
                } else if t.current_file.is_empty() {
                    let speed = format_transfer_speed(t.bytes_per_sec);
                    pick(
                        format!("{}/{} file · {speed}", t.files_done, t.total_files),
                        format!("{}/{} files · {speed}", t.files_done, t.total_files),
                    )
                } else {
                    format!(
                        "{} · {}/{} · {}",
                        t.current_file,
                        t.files_done,
                        t.total_files,
                        format_transfer_speed(t.bytes_per_sec)
                    )
                };
                if t.excluded_dirs > 0 {
                    sub.push_str(&format!(" · -{} dir", t.excluded_dirs));
                }
                (
                    head,
                    C_ACCENT_SKY,
                    format!("{}%", t.percent()),
                    C_ACCENT_SKY,
                    t.progress_fraction(),
                    sub,
                )
            } else if t.finished && t.success {
                let head = if let Some(ref toast) = t.toast_text {
                    toast.clone()
                } else if t.root_name.is_empty() {
                    tr("✓ Salvato (SHA-256 OK)").to_owned()
                } else {
                    pick(
                        format!("✓ Salvato (SHA-256 OK): {}", t.root_name),
                        format!("✓ Saved (SHA-256 OK): {}", t.root_name),
                    )
                };
                let mut sub = if let Some(ref saved) = t.saved_path {
                    saved.clone()
                } else {
                    let count = t.files_done.max(t.total_files);
                    let size = format_byte_size(t.total_bytes);
                    pick(
                        format!("{count} file · {size}"),
                        format!("{count} files · {size}"),
                    )
                };
                if t.excluded_dirs > 0 {
                    sub.push_str(&pick(
                        format!(" · escluse {} dir", t.excluded_dirs),
                        format!(" · excluded {} dirs", t.excluded_dirs),
                    ));
                }
                (head, C_GREEN, "100%".to_owned(), C_GREEN, 1.0, sub)
            } else if t.finished && !t.success {
                let err_msg = t
                    .error
                    .as_deref()
                    .unwrap_or(tr("Trasferimento non riuscito"));
                (
                    format!("✕ {err_msg}"),
                    C_DANGER_TEXT,
                    "ERR".to_owned(),
                    C_DANGER,
                    1.0,
                    tr("Riprova o controlla i permessi della cartella").to_owned(),
                )
            } else if let Some(ref toast) = t.toast_text {
                (
                    toast.clone(),
                    C_ACCENT_SKY,
                    String::new(),
                    C_ACCENT_SKY,
                    0.0,
                    tr("Ag-Sync pronto · SHA-256 + backup automatico").to_owned(),
                )
            } else {
                (
                    tr("Pronto per invio o download Ag-Sync").to_owned(),
                    C_TEXT_PRIMARY,
                    String::new(),
                    C_ACCENT_SKY,
                    0.0,
                    tr("SHA-256 · staging atomico · backup automatico").to_owned(),
                )
            };

            self.draw_text(&headline, &self.formats.row_label, top_left_r, headline_color);
            if !pct_label.is_empty() {
                self.draw_text(&pct_label, &self.formats.row_value, top_right_r, headline_color);
            }
            self.fill_and_stroke_rounded(fl.progress_track_rect, 3.0, C_TRACK_BG, C_TRANSPARENT, 0.0);
            if bar_frac > 0.005 {
                let fill_w =
                    (fl.progress_track_rect.w * bar_frac).clamp(4.0, fl.progress_track_rect.w);
                let fill_r = DipRect::new(
                    fl.progress_track_rect.x,
                    fl.progress_track_rect.y,
                    fill_w,
                    fl.progress_track_rect.h,
                );
                if t.active {
                    if let Ok(grad) = self.make_linear_gradient(
                        D2D_POINT_2F {
                            x: fill_r.x,
                            y: fill_r.y,
                        },
                        D2D_POINT_2F {
                            x: fill_r.x + fill_r.w,
                            y: fill_r.y,
                        },
                        C_ACCENT_SKY,
                        C_ACCENT_BLUE,
                    ) {
                        self.rt.FillRoundedRectangle(&to_rounded(fill_r, 3.0), &grad);
                    } else {
                        self.fill_and_stroke_rounded(fill_r, 3.0, bar_color, C_TRANSPARENT, 0.0);
                    }
                } else {
                    self.fill_and_stroke_rounded(fill_r, 3.0, bar_color, C_TRANSPARENT, 0.0);
                }
            }
            self.draw_text(&subline, &self.formats.small_left, bottom_r, C_TEXT_SECONDARY);

            // Browse section header + scroll range indicator + 1-click download hint
            self.draw_text(
                tr("SCARICA ← PC CONTROLLATO"),
                &self.formats.section,
                DipRect::new(12.0, fl.browse_label_y, 210.0, 14.0),
                C_TEXT_SECONDARY,
            );
            if vm.remote_dir.entries.len() > REMOTE_LIST_VISIBLE_ROWS {
                let start = vm.remote_dir.clamped_scroll() + 1;
                let end = (start + REMOTE_LIST_VISIBLE_ROWS - 1).min(vm.remote_dir.entries.len());
                let counter = format!("{start}–{end} / {}", vm.remote_dir.entries.len());
                self.draw_text(
                    &counter,
                    &self.formats.small_right,
                    DipRect::new(226.0, fl.browse_label_y, 122.0, 14.0),
                    C_TEXT_MUTED,
                );
            }
            let browse_hint = if vm.remote_dir.current_path.is_empty() {
                tr("Clicca una cartella per aprirla · clicca un file o ↓ per scaricare")
            } else {
                tr("Clicca un file per scaricarlo (Ctrl+V) · clicca cartella o ↓")
            };
            self.draw_text(
                browse_hint,
                &self.formats.small_left,
                fl.browse_hint_rect,
                C_TEXT_MUTED,
            );

            // Current remote path pill
            self.fill_and_stroke_rounded(
                fl.path_pill_rect,
                fl.path_pill_rect.h * 0.5,
                C_INSET_BG,
                C_GLASS_BORDER_SOFT,
                1.0,
            );
            let path_display = if vm.remote_dir.current_path.is_empty() {
                tr("Radici Host")
            } else {
                vm.remote_dir.current_path.as_str()
            };
            self.draw_text(
                path_display,
                &self.formats.small_left,
                DipRect::new(
                    fl.path_pill_rect.x + 8.0,
                    fl.path_pill_rect.y,
                    fl.path_pill_rect.w - 16.0,
                    fl.path_pill_rect.h,
                ),
                C_TEXT_SECONDARY,
            );

            // Remote directory list container
            self.fill_and_stroke_rounded(
                fl.list_box_rect,
                12.0,
                C_INSET_BG,
                C_GLASS_BORDER_SOFT,
                1.0,
            );

            if vm.remote_dir.loading {
                self.draw_text(
                    tr("Caricamento cartella remota..."),
                    &self.formats.stats,
                    fl.list_box_rect,
                    C_ACCENT_SKY,
                );
            } else if let Some(ref err) = vm.remote_dir.error {
                self.draw_text(
                    err,
                    &self.formats.stats,
                    DipRect::new(
                        fl.list_box_rect.x + 8.0,
                        fl.list_box_rect.y,
                        fl.list_box_rect.w - 16.0,
                        fl.list_box_rect.h,
                    ),
                    C_DANGER_TEXT,
                );
            } else if vm.remote_dir.entries.is_empty() {
                self.draw_text(
                    tr("Premi 'Radici / Aggiorna' per sfogliare il PC controllato"),
                    &self.formats.stats,
                    fl.list_box_rect,
                    C_TEXT_MUTED,
                );
            } else {
                // Paint remote directory rows:
                // - Directories: left main area opens folder (`BrowseOpenEntry`), right `↓` pulls folder (`PullRemoteEntry`).
                // - Files: entire row is a single 1-click download button (`PullRemoteEntry`) with smooth Aether hover.
                let (start_idx, visible) = vm.remote_dir.visible_slice();
                let box_pad = 4.0f32;
                let row_inner_x = fl.list_box_rect.x + box_pad;
                let row_inner_w = fl.list_box_rect.w - box_pad * 2.0;
                let pull_btn_w = 30.0f32;
                let main_w = row_inner_w - pull_btn_w - 4.0;
                let pull_x = row_inner_x + main_w + 4.0;

                for (slot, entry) in visible.iter().enumerate() {
                    let abs_idx = start_idx + slot;
                    let abs_u16 = u16::try_from(abs_idx).ok();
                    let ry = fl.list_start_y + (slot as f32) * (fl.row_height + fl.row_gap);

                    if entry.is_dir {
                        let row_rect = DipRect::new(row_inner_x, ry, main_w, fl.row_height);
                        let dir_ht = abs_u16
                            .map(|i| {
                                effective_hover_t(anim, OverlayAction::BrowseOpenEntry(i), pressed)
                            })
                            .unwrap_or(0.0);
                        self.fill_and_stroke_rounded(
                            row_rect,
                            7.0,
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, dir_ht),
                            lerp_color(C_TRANSPARENT, C_ACCENT_BORDER_HOVER, dir_ht),
                            if dir_ht > 0.01 { 1.0 } else { 0.0 },
                        );
                        self.draw_text(
                            "DIR",
                            &self.formats.small_left,
                            DipRect::new(row_rect.x + 7.0, row_rect.y, 26.0, row_rect.h),
                            C_ACCENT_SKY,
                        );
                        self.draw_text(
                            &entry.name,
                            &self.formats.row_label,
                            DipRect::new(
                                row_rect.x + 34.0,
                                row_rect.y,
                                row_rect.w - 46.0,
                                row_rect.h,
                            ),
                            C_TEXT_PRIMARY,
                        );
                        self.draw_text(
                            "›",
                            &self.formats.small_right,
                            DipRect::new(
                                row_rect.x + row_rect.w - 16.0,
                                row_rect.y,
                                10.0,
                                row_rect.h,
                            ),
                            C_TEXT_MUTED,
                        );

                        let pull_rect = DipRect::new(pull_x, ry, pull_btn_w, fl.row_height);
                        let pull_ht = abs_u16
                            .map(|i| {
                                effective_hover_t(anim, OverlayAction::PullRemoteEntry(i), pressed)
                            })
                            .unwrap_or(0.0);
                        self.fill_and_stroke_rounded(
                            pull_rect,
                            7.0,
                            lerp_color(C_VEIL_ACTIVE_REST, C_VEIL_ACTIVE_HOVER, pull_ht),
                            lerp_color(C_ACCENT_BORDER, C_ACCENT_BORDER_HOVER, pull_ht),
                            1.0,
                        );
                        self.draw_text("↓", &self.formats.pill, pull_rect, C_ACCENT_SKY);
                    } else {
                        let full_row_rect = DipRect::new(row_inner_x, ry, row_inner_w, fl.row_height);
                        let file_ht = abs_u16
                            .map(|i| {
                                effective_hover_t(anim, OverlayAction::PullRemoteEntry(i), pressed)
                            })
                            .unwrap_or(0.0);
                        self.fill_and_stroke_rounded(
                            full_row_rect,
                            7.0,
                            lerp_color(C_VEIL_REST, C_VEIL_ACTIVE_REST, file_ht),
                            lerp_color(C_TRANSPARENT, C_ACCENT_BORDER_HOVER, file_ht),
                            if file_ht > 0.01 { 1.0 } else { 0.0 },
                        );
                        self.draw_text(
                            &entry.name,
                            &self.formats.row_label,
                            DipRect::new(
                                row_inner_x + 8.0,
                                ry,
                                main_w - 64.0,
                                fl.row_height,
                            ),
                            C_TEXT_PRIMARY,
                        );
                        let sz = format_byte_size(entry.size);
                        self.draw_text(
                            &sz,
                            &self.formats.small_right,
                            DipRect::new(
                                row_inner_x + main_w - 54.0,
                                ry,
                                50.0,
                                fl.row_height,
                            ),
                            lerp_color(C_TEXT_MUTED, C_ACCENT_SKY, file_ht),
                        );
                        let pull_badge =
                            DipRect::new(pull_x, ry + 1.0, pull_btn_w - 1.0, fl.row_height - 2.0);
                        self.fill_and_stroke_rounded(
                            pull_badge,
                            6.0,
                            lerp_color(C_VEIL_ACTIVE_REST, C_VEIL_ACTIVE_HOVER, file_ht),
                            lerp_color(C_ACCENT_BORDER, C_ACCENT_SKY, file_ht),
                            1.0,
                        );
                        self.draw_text("↓", &self.formats.pill, pull_badge, C_ACCENT_SKY);
                    }
                }
            }

            // Paint all interactive buttons from `layout.hits`
            for region in &layout.hits {
                let is_press = pressed == Some(region.action);
                let ht = effective_hover_t(anim, region.action, pressed);
                let veil_bg = if is_press {
                    C_VEIL_PRESS
                } else {
                    lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht)
                };
                let veil_border = lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, ht);
                let cap_r = region.rect.h * 0.5;
                match region.action {
                    OverlayAction::BackToMainView => {
                        self.fill_and_stroke_rounded(region.rect, cap_r, veil_bg, veil_border, 1.0);
                        self.draw_text(
                            tr("← Indietro"),
                            &self.formats.pill,
                            region.rect,
                            C_TEXT_PRIMARY,
                        );
                    }
                    OverlayAction::CloseMenu => {
                        self.fill_and_stroke_rounded(region.rect, cap_r, veil_bg, veil_border, 1.0);
                        self.draw_text("×", &self.formats.pill, region.rect, C_TEXT_PRIMARY);
                    }
                    OverlayAction::SendFiles => {
                        self.fill_aether_primary_pill(region.rect, cap_r, ht);
                        self.draw_text(
                            tr("Invia File →"),
                            &self.formats.pill,
                            region.rect,
                            C_ACCENT_INK,
                        );
                    }
                    OverlayAction::SendFolder => {
                        self.fill_aether_primary_pill(region.rect, cap_r, ht);
                        self.draw_text(
                            tr("Invia Progetto →"),
                            &self.formats.pill,
                            region.rect,
                            C_ACCENT_INK,
                        );
                    }
                    OverlayAction::ToggleSmartExclude => {
                        self.fill_and_stroke_rounded(region.rect, 9.0, veil_bg, veil_border, 1.0);
                        self.draw_text(
                            "Smart Exclude Ag-Sync",
                            &self.formats.row_label,
                            DipRect::new(
                                region.rect.x + 8.0,
                                region.rect.y,
                                region.rect.w - 154.0,
                                region.rect.h,
                            ),
                            C_TEXT_PRIMARY,
                        );
                        let state_txt = if vm.smart_exclude {
                            "ON · no build/deps"
                        } else {
                            tr("OFF · tutto")
                        };
                        self.draw_text(
                            state_txt,
                            &self.formats.row_value,
                            DipRect::new(
                                region.rect.x + region.rect.w - 148.0,
                                region.rect.y,
                                140.0,
                                region.rect.h,
                            ),
                            if vm.smart_exclude {
                                C_GREEN
                            } else {
                                C_AMBER
                            },
                        );
                    }
                    OverlayAction::CancelTransfer => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            cap_r,
                            lerp_color(C_DANGER_BG, C_DANGER_HOVER, ht),
                            lerp_color(C_DANGER_BORDER, C_DANGER_BORDER_HOVER, ht),
                            1.0,
                        );
                        self.draw_text(
                            tr("Annulla"),
                            &self.formats.pill,
                            region.rect,
                            lerp_color(C_DANGER_TEXT, C_TEXT_PRIMARY, ht),
                        );
                    }
                    OverlayAction::OpenReceivedFolder => {
                        self.fill_and_stroke_rounded(region.rect, cap_r, veil_bg, veil_border, 1.0);
                        let lbl = if vm.transfer.active {
                            tr("Apri Ricevuti")
                        } else {
                            tr("Apri Cartella Ricevuti")
                        };
                        self.draw_text(lbl, &self.formats.pill, region.rect, C_TEXT_PRIMARY);
                    }
                    OverlayAction::BrowseRemoteRoot => {
                        self.fill_and_stroke_rounded(region.rect, cap_r, veil_bg, veil_border, 1.0);
                        self.draw_text(
                            tr("Radici / Aggiorna"),
                            &self.formats.pill,
                            region.rect,
                            C_ACCENT_SKY,
                        );
                    }
                    OverlayAction::BrowseRemoteParent => {
                        let enabled = vm.remote_dir.parent_path.is_some()
                            || !vm.remote_dir.current_path.is_empty();
                        let eff_ht = if enabled { ht } else { 0.0 };
                        self.fill_and_stroke_rounded(
                            region.rect,
                            cap_r,
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, eff_ht),
                            lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, eff_ht),
                            1.0,
                        );
                        self.draw_text(
                            tr("↑ Su"),
                            &self.formats.pill,
                            region.rect,
                            if enabled {
                                C_TEXT_PRIMARY
                            } else {
                                C_TEXT_MUTED
                            },
                        );
                    }
                    OverlayAction::BrowseScrollUp => {
                        let can_up = vm.remote_dir.clamped_scroll() > 0;
                        let eff_ht = if can_up { ht } else { 0.0 };
                        self.fill_and_stroke_rounded(
                            region.rect,
                            cap_r,
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, eff_ht),
                            lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, eff_ht),
                            1.0,
                        );
                        self.draw_text(
                            "▲",
                            &self.formats.pill,
                            region.rect,
                            if can_up { C_TEXT_PRIMARY } else { C_TEXT_MUTED },
                        );
                    }
                    OverlayAction::BrowseScrollDown => {
                        let can_down = vm.remote_dir.clamped_scroll() + REMOTE_LIST_VISIBLE_ROWS
                            < vm.remote_dir.entries.len();
                        let eff_ht = if can_down { ht } else { 0.0 };
                        self.fill_and_stroke_rounded(
                            region.rect,
                            cap_r,
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, eff_ht),
                            lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, eff_ht),
                            1.0,
                        );
                        self.draw_text(
                            "▼",
                            &self.formats.pill,
                            region.rect,
                            if can_down {
                                C_TEXT_PRIMARY
                            } else {
                                C_TEXT_MUTED
                            },
                        );
                    }
                    _ => {}
                }
            }
        }

        unsafe fn paint_clipboard_view(
            &self,
            vm: &OverlayRenderVm,
            layout: &OverlayLayout,
            anim: &OverlayAnimState,
            pressed: Option<OverlayAction>,
        ) {
            let cl = layout.clipboard_layout;
            let card = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
            self.draw_glass_panel_card(card, 18.0);

            // Title centered between Back and Svuota/Close buttons
            self.draw_text(
                tr("Cronologia Appunti"),
                &self.formats.title_center,
                DipRect::new(94.0, 10.0, 168.0, 24.0),
                C_TEXT_PRIMARY,
            );

            // Subtitle row: active toast (when triggered) or `Cronologia Appunti (ultimi 20)` + count/range
            if let Some(toast) = vm.transfer.active_toast() {
                let ta = anim.toast_alpha();
                let is_ok = toast.starts_with('✓')
                    || toast == tr("Appunto inviato al PC")
                    || toast == tr("Link aperto sul PC")
                    || toast == tr("Cronologia appunti svuotata");
                let (bg, border, fg) = if is_ok {
                    (C_GREEN_BG, C_GREEN_BORDER, C_GREEN)
                } else {
                    (C_INSET_BG, C_GLASS_BORDER, C_ACCENT_SKY)
                };
                self.fill_and_stroke_rounded(
                    cl.subtitle_rect,
                    cl.subtitle_rect.h * 0.5,
                    mul_alpha(bg, ta),
                    mul_alpha(border, ta),
                    1.0,
                );
                self.draw_text(
                    toast,
                    &self.formats.small_left,
                    DipRect::new(
                        cl.subtitle_rect.x + 10.0,
                        cl.subtitle_rect.y,
                        cl.subtitle_rect.w - 20.0,
                        cl.subtitle_rect.h,
                    ),
                    mul_alpha(fg, ta),
                );
            } else {
                let total = vm.clipboard_history.entries.len();
                let count_txt = if total > CLIPBOARD_LIST_VISIBLE_ROWS {
                    let start = vm.clipboard_history.clamped_scroll() + 1;
                    let end = (start + CLIPBOARD_LIST_VISIBLE_ROWS - 1).min(total);
                    format!("{start}–{end}/{total}")
                } else {
                    format!("{total}/20")
                };
                self.draw_text(
                    tr("Cronologia Appunti (ultimi 20)"),
                    &self.formats.section,
                    DipRect::new(
                        cl.subtitle_rect.x,
                        cl.subtitle_rect.y,
                        cl.subtitle_rect.w - 58.0,
                        cl.subtitle_rect.h,
                    ),
                    C_TEXT_SECONDARY,
                );
                self.draw_text(
                    &count_txt,
                    &self.formats.small_right,
                    DipRect::new(
                        cl.subtitle_rect.x + cl.subtitle_rect.w - 56.0,
                        cl.subtitle_rect.y,
                        56.0,
                        cl.subtitle_rect.h,
                    ),
                    C_TEXT_MUTED,
                );
            }

            // Hint bar
            let allow_open_url = vm.host_platform != PlatformKind::Android;
            let hint_txt = if allow_open_url {
                tr("Clicca per inviare al PC · Apri apre i link sul PC remoto")
            } else {
                tr("Clicca un appunto per inviarlo al dispositivo remoto")
            };
            self.draw_text(hint_txt, &self.formats.small_left, cl.hint_rect, C_TEXT_MUTED);

            // Scrollable entries list container
            self.fill_and_stroke_rounded(
                cl.list_box_rect,
                12.0,
                C_INSET_BG,
                C_GLASS_BORDER_SOFT,
                1.0,
            );

            if vm.clipboard_history.entries.is_empty() {
                self.draw_text(
                    tr("Nessun appunto in cronologia (copia testo su PC o Host)"),
                    &self.formats.stats,
                    DipRect::new(
                        cl.list_box_rect.x + 10.0,
                        cl.list_box_rect.y,
                        cl.list_box_rect.w - 20.0,
                        cl.list_box_rect.h,
                    ),
                    C_TEXT_MUTED,
                );
            } else {
                let (_, visible) = vm.clipboard_history.visible_slice();
                let box_pad = 6.0f32;
                let row_inner_x = cl.list_box_rect.x + box_pad;
                let row_inner_w = cl.list_box_rect.w - box_pad * 2.0;
                let open_btn_w = 48.0f32;
                let main_url_w = row_inner_w - open_btn_w - 4.0;
                let open_x = row_inner_x + main_url_w + 4.0;

                for (slot, item) in visible.iter().enumerate() {
                    let ry = cl.list_start_y + (slot as f32) * (cl.row_height + cl.row_gap);
                    let can_open_url = allow_open_url && item.is_safe_url;
                    let row_w = if can_open_url {
                        main_url_w
                    } else {
                        row_inner_w
                    };
                    let row_rect = DipRect::new(row_inner_x, ry, row_w, cl.row_height);
                    let clip_ht =
                        effective_hover_t(anim, OverlayAction::SendHistoryClip(item.id), pressed);
                    self.fill_and_stroke_rounded(
                        row_rect,
                        8.0,
                        lerp_color(C_VEIL_REST, C_VEIL_ACTIVE_REST, clip_ht),
                        lerp_color(C_GLASS_BORDER_SOFT, C_ACCENT_BORDER_HOVER, clip_ht),
                        1.0,
                    );

                    // Origin badge (`← <source_device>` / `← Host` / `→ Tu`)
                    let remote_badge = if item.from_remote {
                        item.source_device
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|dev| format!("← {dev}"))
                    } else {
                        None
                    };
                    let (origin_txt, origin_color, origin_w): (&str, D2D1_COLOR_F, f32) =
                        if let Some(ref badge) = remote_badge {
                            (badge.as_str(), C_ACCENT_SKY, 86.0)
                        } else if item.from_remote {
                            ("← Host", C_ACCENT_SKY, 44.0)
                        } else {
                            (tr("→ Tu"), C_GREEN, 44.0)
                        };
                    self.draw_text(
                        origin_txt,
                        &self.formats.small_left,
                        DipRect::new(row_rect.x + 7.0, row_rect.y, origin_w, row_rect.h),
                        origin_color,
                    );
                    let preview_offset = origin_w + 10.0;
                    self.draw_text(
                        &item.preview,
                        &self.formats.row_label,
                        DipRect::new(
                            row_rect.x + preview_offset,
                            row_rect.y,
                            (row_rect.w - preview_offset - 8.0).max(20.0),
                            row_rect.h,
                        ),
                        C_TEXT_PRIMARY,
                    );

                    if can_open_url {
                        let open_rect = DipRect::new(open_x, ry, open_btn_w, cl.row_height);
                        let open_ht = effective_hover_t(
                            anim,
                            OverlayAction::OpenHistoryUrl(item.id),
                            pressed,
                        );
                        self.fill_and_stroke_rounded(
                            open_rect,
                            open_rect.h * 0.5,
                            lerp_color(C_VEIL_ACTIVE_REST, C_VEIL_ACTIVE_HOVER, open_ht),
                            lerp_color(C_ACCENT_BORDER, C_ACCENT_SKY, open_ht),
                            1.0,
                        );
                        self.draw_text(tr("Apri"), &self.formats.pill, open_rect, C_ACCENT_SKY);
                    }
                }
            }

            // Paint header & scroll buttons from `layout.hits`
            for region in &layout.hits {
                let is_press = pressed == Some(region.action);
                let ht = effective_hover_t(anim, region.action, pressed);
                let veil_bg = if is_press {
                    C_VEIL_PRESS
                } else {
                    lerp_color(C_VEIL_REST, C_VEIL_HOVER, ht)
                };
                let veil_border = lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, ht);
                let cap_r = region.rect.h * 0.5;
                match region.action {
                    OverlayAction::BackToMainView => {
                        self.fill_and_stroke_rounded(region.rect, cap_r, veil_bg, veil_border, 1.0);
                        self.draw_text(
                            tr("← Indietro"),
                            &self.formats.pill,
                            region.rect,
                            C_TEXT_PRIMARY,
                        );
                    }
                    OverlayAction::ClearClipboardHistory => {
                        let has_items = !vm.clipboard_history.entries.is_empty();
                        let eff_ht = if has_items { ht } else { 0.0 };
                        self.fill_and_stroke_rounded(
                            region.rect,
                            cap_r,
                            lerp_color(C_VEIL_REST, C_DANGER_BG, eff_ht),
                            lerp_color(C_GLASS_BORDER_SOFT, C_DANGER_BORDER_HOVER, eff_ht),
                            1.0,
                        );
                        self.draw_text(
                            tr("Svuota"),
                            &self.formats.pill,
                            region.rect,
                            if has_items {
                                lerp_color(C_TEXT_SECONDARY, C_DANGER_TEXT, eff_ht)
                            } else {
                                C_TEXT_MUTED
                            },
                        );
                    }
                    OverlayAction::CloseMenu => {
                        self.fill_and_stroke_rounded(region.rect, cap_r, veil_bg, veil_border, 1.0);
                        self.draw_text("×", &self.formats.pill, region.rect, C_TEXT_PRIMARY);
                    }
                    OverlayAction::ClipboardScrollUp => {
                        let can_up = vm.clipboard_history.clamped_scroll() > 0;
                        let eff_ht = if can_up { ht } else { 0.0 };
                        self.fill_and_stroke_rounded(
                            region.rect,
                            cap_r,
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, eff_ht),
                            lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, eff_ht),
                            1.0,
                        );
                        self.draw_text(
                            "▲",
                            &self.formats.pill,
                            region.rect,
                            if can_up { C_TEXT_PRIMARY } else { C_TEXT_MUTED },
                        );
                    }
                    OverlayAction::ClipboardScrollDown => {
                        let can_down = vm.clipboard_history.clamped_scroll()
                            + CLIPBOARD_LIST_VISIBLE_ROWS
                            < vm.clipboard_history.entries.len();
                        let eff_ht = if can_down { ht } else { 0.0 };
                        self.fill_and_stroke_rounded(
                            region.rect,
                            cap_r,
                            lerp_color(C_VEIL_REST, C_VEIL_HOVER, eff_ht),
                            lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, eff_ht),
                            1.0,
                        );
                        self.draw_text(
                            "▼",
                            &self.formats.pill,
                            region.rect,
                            if can_down {
                                C_TEXT_PRIMARY
                            } else {
                                C_TEXT_MUTED
                            },
                        );
                    }
                    _ => {}
                }
            }
        }

        unsafe fn paint_and_commit(
            &mut self,
            popup_hwnd: HWND,
            surface_origin: POINT,
            vm: &OverlayRenderVm,
            layout: &OverlayLayout,
            anim: &OverlayAnimState,
            pressed: Option<OverlayAction>,
        ) -> bool {
            let scale = (self.dpi as f32) / 96.0;
            let total_w_dip = layout.width_dip + SURFACE_PAD_X * 2.0;
            let total_h_dip = layout.height_dip + SURFACE_PAD_TOP + SURFACE_PAD_BOTTOM;
            let px_w = (total_w_dip * scale).ceil().max(1.0) as i32;
            let px_h = (total_h_dip * scale).ceil().max(1.0) as i32;

            let screen_dc = GetDC(HWND::default());
            if screen_dc.is_invalid() {
                return false;
            }
            let Some(mem_dc) = self.surface.ensure(screen_dc, px_w, px_h) else {
                let _ = ReleaseDC(HWND::default(), screen_dc);
                return false;
            };

            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: px_w,
                bottom: px_h,
            };

            let panel_driven = vm.reconnecting.is_some() || vm.menu_open;
            let slide_y = if panel_driven {
                anim.panel_slide_y_dip()
            } else {
                0.0
            };
            let source_alpha = if panel_driven {
                ((anim.panel_alpha() * 255.0).round() as u8).max(4)
            } else {
                255
            };

            let mut painted = false;
            for attempt in 0..2 {
                if self.rt.BindDC(mem_dc, &bind_rect).is_err() {
                    if attempt == 0 {
                        if let Ok(new_rt) = create_dc_rt(&self.factory, self.dpi) {
                            self.rt = new_rt;
                            continue;
                        }
                    }
                    break;
                }
                self.rt.BeginDraw();
                self.rt.SetTransform(&IDENTITY_TRANSFORM);
                self.rt.Clear(Some(&C_TRANSPARENT));
                self.rt.SetTransform(&translation_matrix(
                    SURFACE_PAD_X,
                    SURFACE_PAD_TOP + slide_y,
                ));

                if let Some((attempt, max_attempts)) = vm.reconnecting {
                    self.paint_reconnecting_banner(attempt, max_attempts, layout, anim, pressed);
                } else if !vm.menu_open {
                    self.paint_collapsed(vm, layout, anim, pressed);
                } else {
                    match vm.view {
                        OverlayView::Main => self.paint_main_view(vm, layout, anim, pressed),
                        OverlayView::Files => self.paint_files_view(vm, layout, anim, pressed),
                        OverlayView::Clipboard => {
                            self.paint_clipboard_view(vm, layout, anim, pressed)
                        }
                    }
                }

                self.rt.SetTransform(&IDENTITY_TRANSFORM);
                if self.rt.EndDraw(None, None).is_ok() {
                    painted = true;
                    break;
                }
                if attempt == 0 {
                    if let Ok(new_rt) = create_dc_rt(&self.factory, self.dpi) {
                        self.rt = new_rt;
                    }
                }
            }

            let ok = if painted {
                let pt_src = POINT { x: 0, y: 0 };
                let size = SIZE { cx: px_w, cy: px_h };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: source_alpha,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                UpdateLayeredWindow(
                    popup_hwnd,
                    screen_dc,
                    Some(&surface_origin),
                    Some(&size),
                    mem_dc,
                    Some(&pt_src),
                    windows::Win32::Foundation::COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok()
            } else {
                false
            };

            let _ = ReleaseDC(HWND::default(), screen_dc);
            ok
        }

        unsafe fn draw_segmented_pill(
            &self,
            rect: DipRect,
            label: &str,
            active: bool,
            hover_t: f32,
            pressed: bool,
        ) {
            let cap_r = rect.h * 0.5;
            if active {
                self.fill_aether_active_glass_pill(rect, cap_r, hover_t);
                self.draw_text(label, &self.formats.pill, rect, C_TEXT_PRIMARY);
                return;
            }
            let bg = if pressed {
                C_VEIL_PRESS
            } else {
                lerp_color(C_VEIL_REST, C_VEIL_HOVER, hover_t)
            };
            let border = lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, hover_t);
            let text_color = lerp_color(C_TEXT_SECONDARY, C_TEXT_PRIMARY, hover_t);
            self.fill_and_stroke_rounded(rect, cap_r, bg, border, 1.0);
            self.draw_text(label, &self.formats.pill, rect, text_color);
        }

        unsafe fn draw_toggle_row(
            &self,
            rect: DipRect,
            label: &str,
            state_text: &str,
            is_on: bool,
            hover_t: f32,
            pressed: bool,
        ) {
            let bg = if pressed {
                C_VEIL_PRESS
            } else if is_on {
                lerp_color(C_VEIL_ACTIVE_REST, C_VEIL_ACTIVE_HOVER, hover_t)
            } else {
                lerp_color(C_VEIL_REST, C_VEIL_HOVER, hover_t)
            };
            let border = if is_on {
                lerp_color(C_ACCENT_BORDER, C_ACCENT_BORDER_HOVER, hover_t)
            } else {
                lerp_color(C_GLASS_BORDER_SOFT, C_GLASS_BORDER_HOVER, hover_t)
            };
            self.fill_and_stroke_rounded(rect, 9.0, bg, border, 1.0);
            if is_on {
                // Crisp Aether Sky vertical accent indicator on active toggles
                let bar = DipRect::new(rect.x + 2.5, rect.y + 4.0, 2.5, (rect.h - 8.0).max(4.0));
                if let Ok(grad) = self.make_linear_gradient(
                    D2D_POINT_2F { x: bar.x, y: bar.y },
                    D2D_POINT_2F {
                        x: bar.x,
                        y: bar.y + bar.h,
                    },
                    C_ACCENT_SKY,
                    C_ACCENT_BLUE,
                ) {
                    self.rt.FillRoundedRectangle(&to_rounded(bar, 1.25), &grad);
                }
            }
            self.draw_text(
                label,
                &self.formats.row_label,
                DipRect::new(rect.x + 10.0, rect.y, rect.w - 74.0, rect.h),
                C_TEXT_PRIMARY,
            );
            self.draw_text(
                state_text,
                &self.formats.row_value,
                DipRect::new(rect.x + rect.w - 70.0, rect.y, 62.0, rect.h),
                if is_on { C_ACCENT_SKY } else { C_TEXT_MUTED },
            );
        }
    }

    struct OverlayPopupState {
        owner_hwnd: HWND,
        action_msg: u32,
        anim_wake_msg: u32,
        hover_msg: u32,
        dpi: u32,
        renderer: OverlayD2dRenderer,
        vm: OverlayRenderVm,
        layout: OverlayLayout,
        anim: OverlayAnimState,
        hovered: Option<OverlayAction>,
        pressed: Option<OverlayAction>,
        tracking_mouse: bool,
        hover_notified: bool,
        last_surface_origin: POINT,
        visible: bool,
    }

    #[inline]
    fn is_overlay_point_interactive(st: &OverlayPopupState, dip_x: f32, dip_y: f32) -> bool {
        if st.vm.menu_open || st.vm.reconnecting.is_some() {
            return DipRect::new(0.0, 0.0, st.layout.width_dip, st.layout.height_dip)
                .contains(dip_x, dip_y);
        }
        // While sliding away to hidden state, pass clicks outside the tiny top handle straight
        // through to the remote PC so users are never blocked by a fading bar.
        if !st.vm.toolbar_revealed
            && !st.layout.toolbar_hidden
            && !st.vm.transfer.active
            && st.vm.transfer.active_toast().is_none()
        {
            let hx = (st.layout.width_dip - TOOLBAR_HANDLE_WIDTH_DIP) * 0.5;
            return DipRect::new(hx, 0.0, TOOLBAR_HANDLE_WIDTH_DIP, 14.0).contains(dip_x, dip_y);
        }
        // Revealed floating toolbar capsule captures hover/clicks across its entire pill body
        // (including the read-only RTT·FPS badge and 4px gaps) so hover never flickers and clicks
        // on the badge never click through to the remote PC.
        if st.vm.toolbar_revealed
            && !st.layout.toolbar_hidden
            && !st.vm.transfer.active
            && st.vm.transfer.active_toast().is_none()
        {
            return DipRect::new(0.0, 0.0, st.layout.width_dip, st.layout.height_dip)
                .contains(dip_x, dip_y);
        }
        hit_test_overlay(&st.layout.hits, dip_x, dip_y).is_some()
    }

    #[inline]
    fn with_overlay_mut<R>(hwnd: HWND, f: impl FnOnce(&mut OverlayPopupState) -> R) -> Option<R> {
        let ptr =
            unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<OverlayPopupState>;
        if ptr.is_null() {
            return None;
        }
        let cell: &RefCell<OverlayPopupState> = unsafe { &*ptr };
        cell.try_borrow_mut().ok().map(|mut g| f(&mut g))
    }

    fn extract_lparam_xy(lparam: LPARAM) -> (f32, f32) {
        let x = f32::from((lparam.0 & 0xFFFF) as u16 as i16);
        let y = f32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16);
        (x, y)
    }

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let state_ptr =
            unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut RefCell<OverlayPopupState>;
        if state_ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_NCHITTEST => {
                let (sx, sy) = extract_lparam_xy(lparam);
                let mut pt = POINT {
                    x: sx as i32,
                    y: sy as i32,
                };
                if !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
                    return LRESULT(HTTRANSPARENT as isize);
                }
                let in_content = with_overlay_mut(hwnd, |st| {
                    let scale = (st.dpi as f32) / 96.0;
                    let dip_x = (pt.x as f32) / scale - SURFACE_PAD_X;
                    let dip_y = (pt.y as f32) / scale - SURFACE_PAD_TOP;
                    is_overlay_point_interactive(st, dip_x, dip_y)
                })
                .unwrap_or(false);
                if in_content {
                    LRESULT(HTCLIENT as isize)
                } else {
                    LRESULT(HTTRANSPARENT as isize)
                }
            }
            WM_SETCURSOR => {
                let over_button =
                    with_overlay_mut(hwnd, |st| st.hovered.is_some()).unwrap_or(false);
                let cursor_id = if over_button { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = unsafe { LoadCursorW(HINSTANCE::default(), cursor_id) } {
                    let _ = unsafe { SetCursor(cur) };
                }
                LRESULT(1)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                let dispatch = with_overlay_mut(hwnd, |st| {
                    if st.vm.menu_open && delta != 0 {
                        let action = match st.vm.view {
                            OverlayView::Files => Some(if delta > 0 {
                                OverlayAction::BrowseScrollUp
                            } else {
                                OverlayAction::BrowseScrollDown
                            }),
                            OverlayView::Clipboard => Some(if delta > 0 {
                                OverlayAction::ClipboardScrollUp
                            } else {
                                OverlayAction::ClipboardScrollDown
                            }),
                            OverlayView::Main => None,
                        };
                        action.map(|a| (st.owner_hwnd, st.action_msg, a))
                    } else {
                        None
                    }
                })
                .flatten();
                if let Some((owner, action_msg, action)) = dispatch {
                    let (wp, lp) = encode_overlay_action(action);
                    let _ = unsafe { PostMessageW(owner, action_msg, WPARAM(wp), LPARAM(lp)) };
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (px, py) = extract_lparam_xy(lparam);
                let (need_track, wake_anim, hover_notify) = with_overlay_mut(hwnd, |st| {
                    let scale = (st.dpi as f32) / 96.0;
                    let dip_x = px / scale - SURFACE_PAD_X;
                    let dip_y = py / scale - SURFACE_PAD_TOP;
                    let hit = hit_test_overlay(&st.layout.hits, dip_x, dip_y);
                    let mut wake = None;
                    if hit != st.hovered {
                        st.hovered = hit;
                        let now = Instant::now();
                        let _ = st.anim.set_hovered(hit, now);
                        unsafe {
                            let _ = st.renderer.paint_and_commit(
                                hwnd,
                                st.last_surface_origin,
                                &st.vm,
                                &st.layout,
                                &st.anim,
                                st.pressed,
                            );
                        }
                        if st.anim.is_animating() {
                            wake = Some((st.owner_hwnd, st.anim_wake_msg));
                        }
                    }
                    let notify = if !st.hover_notified {
                        st.hover_notified = true;
                        Some((st.owner_hwnd, st.hover_msg))
                    } else {
                        None
                    };
                    let should_arm = !st.tracking_mouse;
                    st.tracking_mouse = true;
                    (should_arm, wake, notify)
                })
                .unwrap_or((false, None, None));

                if let Some((owner, hover_msg)) = hover_notify {
                    let _ = unsafe { PostMessageW(owner, hover_msg, WPARAM(1), LPARAM(0)) };
                }
                if let Some((owner, wake_msg)) = wake_anim {
                    let _ = unsafe { PostMessageW(owner, wake_msg, WPARAM(0), LPARAM(0)) };
                }
                if need_track {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = unsafe { TrackMouseEvent(&mut tme) };
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                let (wake_anim, hover_notify) = with_overlay_mut(hwnd, |st| {
                    st.tracking_mouse = false;
                    let notify = if st.hover_notified {
                        st.hover_notified = false;
                        Some((st.owner_hwnd, st.hover_msg))
                    } else {
                        None
                    };
                    let mut wake = None;
                    if st.hovered.is_some() || st.pressed.is_some() {
                        st.hovered = None;
                        st.pressed = None;
                        let _ = st.anim.set_hovered(None, Instant::now());
                        unsafe {
                            let _ = st.renderer.paint_and_commit(
                                hwnd,
                                st.last_surface_origin,
                                &st.vm,
                                &st.layout,
                                &st.anim,
                                st.pressed,
                            );
                        }
                        if st.anim.is_animating() {
                            wake = Some((st.owner_hwnd, st.anim_wake_msg));
                        }
                    }
                    (wake, notify)
                })
                .unwrap_or((None, None));
                if let Some((owner, hover_msg)) = hover_notify {
                    let _ = unsafe { PostMessageW(owner, hover_msg, WPARAM(0), LPARAM(0)) };
                }
                if let Some((owner, wake_msg)) = wake_anim {
                    let _ = unsafe { PostMessageW(owner, wake_msg, WPARAM(0), LPARAM(0)) };
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (px, py) = extract_lparam_xy(lparam);
                let _ = unsafe { SetCapture(hwnd) };
                let wake_anim = with_overlay_mut(hwnd, |st| {
                    let scale = (st.dpi as f32) / 96.0;
                    let dip_x = px / scale - SURFACE_PAD_X;
                    let dip_y = py / scale - SURFACE_PAD_TOP;
                    let hit = hit_test_overlay(&st.layout.hits, dip_x, dip_y);
                    st.pressed = hit;
                    st.hovered = hit;
                    let _ = st.anim.set_hovered(hit, Instant::now());
                    unsafe {
                        let _ = st.renderer.paint_and_commit(
                            hwnd,
                            st.last_surface_origin,
                            &st.vm,
                            &st.layout,
                            &st.anim,
                            st.pressed,
                        );
                    }
                    if st.anim.is_animating() {
                        Some((st.owner_hwnd, st.anim_wake_msg))
                    } else {
                        None
                    }
                })
                .flatten();
                if let Some((owner, wake_msg)) = wake_anim {
                    let _ = unsafe { PostMessageW(owner, wake_msg, WPARAM(0), LPARAM(0)) };
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (px, py) = extract_lparam_xy(lparam);
                let _ = unsafe { ReleaseCapture() };
                let (dispatch, wake_anim) = with_overlay_mut(hwnd, |st| {
                    let scale = (st.dpi as f32) / 96.0;
                    let dip_x = px / scale - SURFACE_PAD_X;
                    let dip_y = py / scale - SURFACE_PAD_TOP;
                    let hit = hit_test_overlay(&st.layout.hits, dip_x, dip_y);
                    let trigger = if hit.is_some() && hit == st.pressed {
                        hit
                    } else {
                        None
                    };
                    st.pressed = None;
                    st.hovered = hit;
                    let _ = st.anim.set_hovered(hit, Instant::now());
                    unsafe {
                        let _ = st.renderer.paint_and_commit(
                            hwnd,
                            st.last_surface_origin,
                            &st.vm,
                            &st.layout,
                            &st.anim,
                            st.pressed,
                        );
                    }
                    let wake = if st.anim.is_animating() {
                        Some((st.owner_hwnd, st.anim_wake_msg))
                    } else {
                        None
                    };
                    (
                        trigger.map(|action| (st.owner_hwnd, st.action_msg, action)),
                        wake,
                    )
                })
                .unwrap_or((None, None));

                if let Some((owner, wake_msg)) = wake_anim {
                    let _ = unsafe { PostMessageW(owner, wake_msg, WPARAM(0), LPARAM(0)) };
                }
                if let Some((owner, action_msg, action)) = dispatch {
                    let (wp, lp) = encode_overlay_action(action);
                    let _ = unsafe { PostMessageW(owner, action_msg, WPARAM(wp), LPARAM(lp)) };
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// Native Direct2D layered popup controller owned by the viewer `HWND`.
    pub struct NativeOverlay {
        hwnd: HWND,
        owner_hwnd: HWND,
        hinstance: HINSTANCE,
        class_name: Vec<u16>,
    }

    impl NativeOverlay {
        pub fn new(
            owner_hwnd: HWND,
            hinstance: HINSTANCE,
            action_msg: u32,
            anim_wake_msg: u32,
            hover_msg: u32,
            initial_vm: OverlayRenderVm,
        ) -> Result<Self, String> {
            let dpi = unsafe { GetDpiForWindow(owner_hwnd) }.clamp(96, 384);
            let renderer = OverlayD2dRenderer::new(dpi)?;

            static OVERLAY_CLASS_SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = OVERLAY_CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
            let class_name = to_wide_nul(&format!("VeloxOverlayWindowClass_{seq}"));
            let cursor =
                unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW) }.unwrap_or_default();

            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: Default::default(),
                lpfnWndProc: Some(overlay_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: Default::default(),
                hCursor: cursor,
                hbrBackground: HBRUSH::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                hIconSm: Default::default(),
            };
            if unsafe { RegisterClassExW(&wc) } == 0 {
                return Err("RegisterClassExW(overlay) failed".to_owned());
            }

            let ex_style = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            let hwnd = unsafe {
                CreateWindowExW(
                    ex_style,
                    PCWSTR::from_raw(class_name.as_ptr()),
                    PCWSTR::null(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    owner_hwnd,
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
                    return Err("CreateWindowExW(overlay) returned invalid HWND".to_owned());
                }
                Err(err) => {
                    let _ = unsafe {
                        UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance)
                    };
                    return Err(format!("CreateWindowExW(overlay): {err}"));
                }
            };

            let layout = compute_overlay_layout(&initial_vm);
            let mut initial_anim = OverlayAnimState::new();
            initial_anim.settle_toolbar_reveal(initial_vm.toolbar_revealed);
            let state_ptr = Box::into_raw(Box::new(RefCell::new(OverlayPopupState {
                owner_hwnd,
                action_msg,
                anim_wake_msg,
                hover_msg,
                dpi,
                renderer,
                vm: initial_vm,
                layout,
                anim: initial_anim,
                hovered: None,
                pressed: None,
                tracking_mouse: false,
                hover_notified: false,
                last_surface_origin: POINT { x: 0, y: 0 },
                visible: false,
            })));
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize) };

            let mut overlay = Self {
                hwnd,
                owner_hwnd,
                hinstance,
                class_name,
            };
            overlay.sync_position_and_render(None);
            Ok(overlay)
        }

        /// Computes top-center screen coordinates for `layout` anchored inside `owner_hwnd`'s
        /// client area at `dpi` (subtracting transparent shadow/slide bleed padding).
        fn compute_surface_origin_for_layout(&self, dpi: u32, layout: &OverlayLayout) -> POINT {
            let scale = (dpi as f32) / 96.0;
            let mut rc = RECT::default();
            let client_w_px = if unsafe { GetClientRect(self.owner_hwnd, &mut rc) }.is_ok() {
                (rc.right - rc.left).max(1)
            } else {
                (layout.width_dip * scale).round() as i32
            };
            let layout_w_px = (layout.width_dip * scale).round() as i32;
            let left_client_px = ((client_w_px - layout_w_px) / 2).max(0);
            let top_margin_dip = if layout.toolbar_hidden {
                4.0
            } else {
                TOOLBAR_TOP_MARGIN_DIP
            };
            let top_client_px = (top_margin_dip * scale).round() as i32;
            let pad_x_px = (SURFACE_PAD_X * scale).round() as i32;
            let pad_top_px = (SURFACE_PAD_TOP * scale).round() as i32;
            let mut pt = POINT {
                x: left_client_px,
                y: top_client_px,
            };
            let _ = unsafe { ClientToScreen(self.owner_hwnd, &mut pt) };
            POINT {
                x: pt.x - pad_x_px,
                y: pt.y - pad_top_px,
            }
        }

        /// Returns `true` when the overlay popup is visible and `(screen_x, screen_y)` lies
        /// inside its visible logical content bounds (excluding transparent shadow padding).
        pub fn contains_screen_point(&self, screen_x: i32, screen_y: i32) -> bool {
            if self.hwnd.is_invalid() || !unsafe { IsWindowVisible(self.hwnd).as_bool() } {
                return false;
            }
            let mut pt = POINT {
                x: screen_x,
                y: screen_y,
            };
            if !unsafe { ScreenToClient(self.hwnd, &mut pt) }.as_bool() {
                return false;
            }
            with_overlay_mut(self.hwnd, |st| {
                let scale = (st.dpi as f32) / 96.0;
                let dip_x = (pt.x as f32) / scale - SURFACE_PAD_X;
                let dip_y = (pt.y as f32) / scale - SURFACE_PAD_TOP;
                is_overlay_point_interactive(st, dip_x, dip_y)
            })
            .unwrap_or(false)
        }

        /// Returns the current revealed Floating Toolbar width in DIPs (used by top-edge hotzone).
        pub fn revealed_toolbar_width_dip(&self) -> f32 {
            if self.hwnd.is_invalid() {
                return 430.0;
            }
            with_overlay_mut(self.hwnd, |st| compute_revealed_toolbar_layout(&st.vm).width_dip)
                .unwrap_or(430.0)
        }

        /// Returns `true` ONLY while the overlay is visible and has an active micro-animation
        /// (drives the on-demand 16ms Win32 timer in `window.rs`; `false` -> 0% CPU when idle).
        pub fn is_animating(&self) -> bool {
            if self.hwnd.is_invalid() {
                return false;
            }
            with_overlay_mut(self.hwnd, |st| st.visible && st.anim.is_animating()).unwrap_or(false)
        }

        /// Advances active 150ms Aether Glass micro-animations and repaints via `UpdateLayeredWindow`.
        /// Returns `true` while further animation frames remain, or `false` once settled / hidden
        /// so the caller immediately calls `KillTimer` (Quiet-When-Idle).
        pub fn tick_animation(&mut self, now: Instant) -> bool {
            if self.hwnd.is_invalid() {
                return false;
            }
            let owner_hidden = unsafe {
                IsIconic(self.owner_hwnd).as_bool() || !IsWindowVisible(self.owner_hwnd).as_bool()
            };
            if owner_hidden {
                let was_visible = with_overlay_mut(self.hwnd, |st| {
                    st.anim.settle_all();
                    st.hovered = None;
                    st.pressed = None;
                    st.tracking_mouse = false;
                    st.hover_notified = false;
                    let prev = st.visible;
                    st.visible = false;
                    prev
                })
                .unwrap_or(false);
                if was_visible {
                    let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
                }
                return false;
            }

            with_overlay_mut(self.hwnd, |st| {
                if !st.visible {
                    st.anim.settle_all();
                    return false;
                }
                if st.anim.tick(now) {
                    // Once a toolbar hide transition finishes (`toolbar_reveal_t == 0.0`), shrink
                    // the layered popup down to the compact `48×14` centered handle so the rest of
                    // the screen stays 100% unobstructed.
                    let in_toolbar_mode = !st.vm.menu_open
                        && st.vm.reconnecting.is_none()
                        && !st.vm.transfer.active
                        && st.vm.transfer.active_toast().is_none();
                    if in_toolbar_mode
                        && !st.vm.toolbar_revealed
                        && !st.anim.is_animating()
                        && st.anim.toolbar_reveal_t() <= 0.001
                        && !st.layout.toolbar_hidden
                    {
                        st.layout = compute_overlay_layout(&st.vm);
                        st.last_surface_origin =
                            self.compute_surface_origin_for_layout(st.dpi, &st.layout);
                        st.hovered = None;
                        st.pressed = None;
                    }
                    unsafe {
                        let _ = st.renderer.paint_and_commit(
                            self.hwnd,
                            st.last_surface_origin,
                            &st.vm,
                            &st.layout,
                            &st.anim,
                            st.pressed,
                        );
                    }
                }
                st.anim.is_animating()
            })
            .unwrap_or(false)
        }

        /// Repositions the overlay cleanly without repainting Direct2D (fast path on `WM_MOVE`
        /// and non-breakpoint `WM_SIZE`). Settles animations immediately when owner hides.
        pub fn reposition(&self) {
            let owner_hidden = unsafe {
                IsIconic(self.owner_hwnd).as_bool() || !IsWindowVisible(self.owner_hwnd).as_bool()
            };
            let dpi = unsafe { GetDpiForWindow(self.owner_hwnd) }.clamp(96, 384);
            let should_show = with_overlay_mut(self.hwnd, |st| {
                let surface_origin = self.compute_surface_origin_for_layout(dpi, &st.layout);
                st.last_surface_origin = surface_origin;
                let want_visible = !owner_hidden
                    && (st.vm.reconnecting.is_some()
                        || st.vm.menu_open
                        || st.vm.show_button
                        || st.vm.transfer.active
                        || st.vm.transfer.active_toast().is_some());
                if !want_visible {
                    st.anim.settle_all();
                    st.hovered = None;
                    st.pressed = None;
                    st.tracking_mouse = false;
                    st.hover_notified = false;
                }
                let prev = st.visible;
                st.visible = want_visible;
                (want_visible, prev, surface_origin)
            });

            if let Some((want_visible, was_visible, surface_origin)) = should_show {
                if !want_visible {
                    if was_visible {
                        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
                    }
                    return;
                }
                let _ = unsafe {
                    SetWindowPos(
                        self.hwnd,
                        HWND::default(),
                        surface_origin.x,
                        surface_origin.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
                if !was_visible {
                    let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
                }
            }
        }

        /// Updates the overlay view-model, repaints Direct2D via `UpdateLayeredWindow`, and
        /// syncs visibility & top-center screen anchor position.
        pub fn update(&mut self, vm: OverlayRenderVm) {
            self.sync_position_and_render(Some(vm));
        }

        fn sync_position_and_render(&mut self, new_vm: Option<OverlayRenderVm>) {
            let owner_hidden = unsafe {
                IsIconic(self.owner_hwnd).as_bool() || !IsWindowVisible(self.owner_hwnd).as_bool()
            };
            let dpi = unsafe { GetDpiForWindow(self.owner_hwnd) }.clamp(96, 384);
            let now = Instant::now();

            let visibility_action = with_overlay_mut(self.hwnd, |st| {
                let mut needs_repaint = new_vm.is_none();
                if dpi != st.dpi {
                    st.dpi = dpi;
                    st.renderer.set_dpi(dpi);
                    needs_repaint = true;
                }
                if let Some(vm) = new_vm {
                    // Skip repainting the hidden `48×5` handle on periodic stats ticks when nothing
                    // visible changed (0% CPU/GPU overhead during streaming!). While the floating
                    // toolbar is revealed, repaint only when its badge text/tier or pill states
                    // actually change.
                    let prev_toast = st.vm.transfer.active_toast();
                    let next_toast = vm.transfer.active_toast();
                    let prev_ok = st.vm.transfer.finished && st.vm.transfer.success;
                    let next_ok = vm.transfer.finished && vm.transfer.success;
                    let toast_appeared = next_toast.is_some() && prev_toast != next_toast;
                    let panel_entered = (vm.menu_open
                        && (!st.vm.menu_open || st.vm.view != vm.view))
                        || (st.vm.reconnecting.is_none() && vm.reconnecting.is_some());
                    let collapsed_back = (st.vm.menu_open && !vm.menu_open)
                        || (st.vm.reconnecting.is_some() && vm.reconnecting.is_none());
                    let structure_changed = vm.menu_open != st.vm.menu_open
                        || vm.view != st.vm.view
                        || vm.reconnecting.is_some() != st.vm.reconnecting.is_some()
                        || vm.transfer.active != st.vm.transfer.active
                        || prev_toast.is_some() != next_toast.is_some();

                    let next_in_toolbar_mode = !vm.menu_open
                        && vm.reconnecting.is_none()
                        && !vm.transfer.active
                        && next_toast.is_none();
                    let reveal_changed =
                        next_in_toolbar_mode && vm.toolbar_revealed != st.vm.toolbar_revealed;

                    let next_compact = vm.viewer_width_dip > 0.0
                        && vm.viewer_width_dip < super::TOOLBAR_COMPACT_BREAKPOINT_DIP;
                    let toolbar_visible_changed = next_in_toolbar_mode
                        && (vm.toolbar_revealed || st.anim.toolbar_reveal_t() > 0.001)
                        && (st.layout.toolbar_compact != next_compact
                            || vm.audio_muted != st.vm.audio_muted
                            || vm.mic_enabled != st.vm.mic_enabled
                            || vm.laser_mode_enabled != st.vm.laser_mode_enabled
                            || vm.is_fullscreen != st.vm.is_fullscreen
                            || vm.active_display != st.vm.active_display
                            || vm.displays.len() != st.vm.displays.len()
                            || format_toolbar_rtt_fps_badge(vm.stats)
                                != format_toolbar_rtt_fps_badge(st.vm.stats));

                    let menu_or_view_changed = structure_changed
                        || reveal_changed
                        || toolbar_visible_changed
                        || vm.show_button != st.vm.show_button
                        || vm.laser_mode_enabled != st.vm.laser_mode_enabled
                        || vm.reconnecting != st.vm.reconnecting
                        || prev_toast != next_toast
                        || (next_toast.is_some() && prev_ok != next_ok);
                    let collapsed_transfer_tick = !vm.menu_open
                        && vm.transfer.active
                        && vm.transfer != st.vm.transfer;

                    if menu_or_view_changed || vm.menu_open || collapsed_transfer_tick {
                        if structure_changed || reveal_changed {
                            st.hovered = None;
                            st.pressed = None;
                            st.anim.clear_hover();
                            if structure_changed {
                                st.tracking_mouse = false;
                                st.hover_notified = false;
                            }
                        }
                        if panel_entered {
                            st.anim.trigger_panel_entrance(now);
                        } else if collapsed_back || (structure_changed && next_in_toolbar_mode) {
                            st.anim.settle_panel();
                            if next_in_toolbar_mode {
                                st.anim.settle_toolbar_reveal(vm.toolbar_revealed);
                            }
                        } else if reveal_changed {
                            st.anim.set_toolbar_revealed(vm.toolbar_revealed, now);
                        }
                        if toast_appeared {
                            st.anim.trigger_toast_entrance(now);
                        }
                        if vm != st.vm || menu_or_view_changed {
                            st.vm = vm;
                            // Keep full revealed toolbar geometry while sliding out (`1.0 -> 0.0`)
                            // so the capsule glides upward smoothly instead of snapping to `48×5`.
                            st.layout = if next_in_toolbar_mode
                                && !st.vm.toolbar_revealed
                                && st.anim.toolbar_reveal_t() > 0.001
                            {
                                compute_revealed_toolbar_layout(&st.vm)
                            } else {
                                compute_overlay_layout(&st.vm)
                            };
                            needs_repaint = true;
                        }
                    } else {
                        st.vm = vm;
                    }
                }

                let surface_origin = self.compute_surface_origin_for_layout(st.dpi, &st.layout);
                st.last_surface_origin = surface_origin;

                let want_visible = !owner_hidden
                    && (st.vm.reconnecting.is_some()
                        || st.vm.menu_open
                        || st.vm.show_button
                        || st.vm.transfer.active
                        || st.vm.transfer.active_toast().is_some());
                if !want_visible {
                    st.anim.settle_all();
                    st.hovered = None;
                    st.pressed = None;
                    st.tracking_mouse = false;
                    st.hover_notified = false;
                    let was_visible = st.visible;
                    st.visible = false;
                    return (false, was_visible, surface_origin);
                }

                if st.anim.is_animating() && st.anim.tick(now) {
                    needs_repaint = true;
                }
                if needs_repaint || !st.visible {
                    unsafe {
                        let _ = st.renderer.paint_and_commit(
                            self.hwnd,
                            surface_origin,
                            &st.vm,
                            &st.layout,
                            &st.anim,
                            st.pressed,
                        );
                    }
                }
                let was_visible = st.visible;
                st.visible = true;
                (true, was_visible, surface_origin)
            });

            if let Some((want_visible, was_visible, surface_origin)) = visibility_action {
                if !want_visible {
                    if was_visible {
                        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
                    }
                } else {
                    let _ = unsafe {
                        SetWindowPos(
                            self.hwnd,
                            HWND::default(),
                            surface_origin.x,
                            surface_origin.y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        )
                    };
                    if !was_visible {
                        let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
                    }
                }
            }
        }
    }

    impl Drop for NativeOverlay {
        fn drop(&mut self) {
            if !self.hwnd.is_invalid() {
                let ptr = unsafe { SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0) }
                    as *mut RefCell<OverlayPopupState>;
                let _ = unsafe { DestroyWindow(self.hwnd) };
                self.hwnd = HWND::default();
                if !ptr.is_null() {
                    // SAFETY: Detached from `GWLP_USERDATA` before reclaiming the heap box.
                    drop(unsafe { Box::from_raw(ptr) });
                }
            }
            if !self.class_name.is_empty() {
                let _ = unsafe {
                    UnregisterClassW(PCWSTR::from_raw(self.class_name.as_ptr()), self.hinstance)
                };
            }
        }
    }

    // =========================================================================
    // Co-op Laser Pointer Transparent Direct2D Layer (visible even when menu closed)
    // =========================================================================

    const LASER_PALETTE: [(u8, u8, u8); 8] = [
        (0x6E, 0xB5, 0xFF), // 0: Aether Sky
        (0xFF, 0x45, 0x3A), // 1: Aether Red
        (0x32, 0xD7, 0x4B), // 2: Aether Green
        (0xFF, 0x9F, 0x0A), // 3: Aether Amber
        (0xBF, 0x5A, 0xF2), // 4: Aether Purple
        (0x0A, 0x84, 0xFF), // 5: Aether Blue
        (0x30, 0xD1, 0x58), // 6: Mint Green
        (0xFF, 0x37, 0x5F), // 7: Aether Pink
    ];

    unsafe extern "system" fn laser_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// Click-through (`WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_NOACTIVATE`) Direct2D layer
    /// anchored over the viewer's `video_rect` that renders glowing pulsing co-op laser rings
    /// with smooth cubic fade-out even when the Overlay Menu is closed.
    pub struct LaserOverlayLayer {
        hwnd: HWND,
        owner_hwnd: HWND,
        hinstance: HINSTANCE,
        class_name: Vec<u16>,
        factory: ID2D1Factory,
        rt: ID2D1DCRenderTarget,
        dpi: u32,
        surface: DibSurface,
        visible: bool,
    }

    impl LaserOverlayLayer {
        pub fn new(owner_hwnd: HWND, hinstance: HINSTANCE) -> Result<Self, String> {
            let dpi = unsafe { GetDpiForWindow(owner_hwnd) }.clamp(96, 384);
            let factory: ID2D1Factory =
                unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
                    .map_err(|e| format!("D2D1CreateFactory(laser): {e}"))?;
            let rt = unsafe { create_dc_rt(&factory, dpi)? };

            static LASER_CLASS_SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = LASER_CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
            let class_name = to_wide_nul(&format!("VeloxLaserLayerClass_{seq}"));

            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: Default::default(),
                lpfnWndProc: Some(laser_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: Default::default(),
                hCursor: Default::default(),
                hbrBackground: HBRUSH::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                hIconSm: Default::default(),
            };
            if unsafe { RegisterClassExW(&wc) } == 0 {
                return Err("RegisterClassExW(laser) failed".to_owned());
            }

            let ex_style =
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            let hwnd = unsafe {
                CreateWindowExW(
                    ex_style,
                    PCWSTR::from_raw(class_name.as_ptr()),
                    PCWSTR::null(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    owner_hwnd,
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
                    return Err("CreateWindowExW(laser) returned invalid HWND".to_owned());
                }
                Err(err) => {
                    let _ = unsafe {
                        UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance)
                    };
                    return Err(format!("CreateWindowExW(laser): {err}"));
                }
            };

            Ok(Self {
                hwnd,
                owner_hwnd,
                hinstance,
                class_name,
                factory,
                rt,
                dpi,
                surface: DibSurface::new(),
                visible: false,
            })
        }

        pub fn hide(&mut self) {
            if self.visible && !self.hwnd.is_invalid() {
                let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
                self.visible = false;
            }
        }

        pub fn render(&mut self, video_rect: VideoRect, pings: &[LaserPing], now: Instant) {
            if self.hwnd.is_invalid() {
                return;
            }
            let owner_hidden = unsafe {
                IsIconic(self.owner_hwnd).as_bool() || !IsWindowVisible(self.owner_hwnd).as_bool()
            };
            if owner_hidden || pings.is_empty() || video_rect.width <= 0 || video_rect.height <= 0 {
                self.hide();
                return;
            }

            let dpi = unsafe { GetDpiForWindow(self.owner_hwnd) }.clamp(96, 384);
            if dpi != self.dpi {
                self.dpi = dpi;
                unsafe {
                    self.rt.SetDpi(dpi as f32, dpi as f32);
                }
            }
            let scale = (self.dpi as f32) / 96.0;
            let px_w = video_rect.width;
            let px_h = video_rect.height;
            let dip_w = (px_w as f32) / scale;
            let dip_h = (px_h as f32) / scale;

            let mut anchor_pt = POINT {
                x: video_rect.x,
                y: video_rect.y,
            };
            let _ = unsafe { ClientToScreen(self.owner_hwnd, &mut anchor_pt) };

            let screen_dc = unsafe { GetDC(HWND::default()) };
            if screen_dc.is_invalid() {
                return;
            }
            let Some(mem_dc) = (unsafe { self.surface.ensure(screen_dc, px_w, px_h) }) else {
                let _ = unsafe { ReleaseDC(HWND::default(), screen_dc) };
                return;
            };

            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: px_w,
                bottom: px_h,
            };
            let ttl_secs = LASER_PING_TTL.as_secs_f32();

            let mut painted = false;
            for attempt in 0..2 {
                if unsafe { self.rt.BindDC(mem_dc, &bind_rect) }.is_err() {
                    if attempt == 0 {
                        if let Ok(new_rt) = unsafe { create_dc_rt(&self.factory, self.dpi) } {
                            self.rt = new_rt;
                            continue;
                        }
                    }
                    break;
                }
                unsafe {
                    self.rt.BeginDraw();
                    self.rt.Clear(Some(&C_TRANSPARENT));

                    for ping in pings {
                        let elapsed = now.saturating_duration_since(ping.created_at);
                        if elapsed >= LASER_PING_TTL {
                            continue;
                        }
                        let t = (elapsed.as_secs_f32() / ttl_secs).clamp(0.0, 1.0);
                        let fade = (1.0 - t).powf(1.35);
                        let (r, g, b) = LASER_PALETTE[(ping.color_idx % 8) as usize];
                        let cx = (f32::from(ping.x_norm) / 65_535.0) * dip_w;
                        let cy = (f32::from(ping.y_norm) / 65_535.0) * dip_h;
                        let pt = D2D_POINT_2F { x: cx, y: cy };

                        // 1. Expanding primary sonar ring
                        let ease_out_1 = 1.0 - (1.0 - t).powi(3);
                        let r1 = 10.0 + 36.0 * ease_out_1;
                        if let Ok(br) =
                            self.rt.CreateSolidColorBrush(&rgba(r, g, b, 0.62 * fade), None)
                        {
                            self.rt.DrawEllipse(
                                &D2D1_ELLIPSE {
                                    point: pt,
                                    radiusX: r1,
                                    radiusY: r1,
                                },
                                &br,
                                2.2,
                                None,
                            );
                        }

                        // 2. Secondary delayed ripple ring
                        if t > 0.12 {
                            let t2 = ((t - 0.12) / 0.88).clamp(0.0, 1.0);
                            let fade2 = (1.0 - t2).powf(1.4);
                            let r2 = 8.0 + 28.0 * (1.0 - (1.0 - t2).powi(2));
                            if let Ok(br) =
                                self.rt.CreateSolidColorBrush(&rgba(r, g, b, 0.48 * fade2), None)
                            {
                                self.rt.DrawEllipse(
                                    &D2D1_ELLIPSE {
                                        point: pt,
                                        radiusX: r2,
                                        radiusY: r2,
                                    },
                                    &br,
                                    1.6,
                                    None,
                                );
                            }
                        }

                        // 3. Soft pulsing glow core halo
                        let pulse = 0.5 + 0.5 * (elapsed.as_secs_f32() * 14.0).sin();
                        let r_glow = 9.0 + 2.5 * pulse;
                        if let Ok(br) =
                            self.rt.CreateSolidColorBrush(&rgba(r, g, b, 0.24 * fade), None)
                        {
                            self.rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: pt,
                                    radiusX: r_glow,
                                    radiusY: r_glow,
                                },
                                &br,
                            );
                        }

                        // 4. Crisp inner glowing ring
                        let r_inner = 7.0 + 1.5 * pulse;
                        if let Ok(br) =
                            self.rt.CreateSolidColorBrush(&rgba(r, g, b, 0.95 * fade), None)
                        {
                            self.rt.DrawEllipse(
                                &D2D1_ELLIPSE {
                                    point: pt,
                                    radiusX: r_inner,
                                    radiusY: r_inner,
                                },
                                &br,
                                2.0,
                                None,
                            );
                        }

                        // 5. High-contrast luminous center dot
                        if let Ok(br) = self
                            .rt
                            .CreateSolidColorBrush(&rgba(0xFF, 0xFF, 0xFF, 0.96 * fade), None)
                        {
                            self.rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: pt,
                                    radiusX: 3.2,
                                    radiusY: 3.2,
                                },
                                &br,
                            );
                        }
                    }

                    if self.rt.EndDraw(None, None).is_ok() {
                        painted = true;
                        break;
                    }
                    if attempt == 0 {
                        if let Ok(new_rt) = create_dc_rt(&self.factory, self.dpi) {
                            self.rt = new_rt;
                        }
                    }
                }
            }

            if painted {
                let pt_src = POINT { x: 0, y: 0 };
                let size = SIZE { cx: px_w, cy: px_h };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                if unsafe {
                    UpdateLayeredWindow(
                        self.hwnd,
                        screen_dc,
                        Some(&anchor_pt),
                        Some(&size),
                        mem_dc,
                        Some(&pt_src),
                        windows::Win32::Foundation::COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    )
                }
                .is_ok()
                    && !self.visible
                {
                    let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
                    self.visible = true;
                }
            }
            let _ = unsafe { ReleaseDC(HWND::default(), screen_dc) };
        }
    }

    impl Drop for LaserOverlayLayer {
        fn drop(&mut self) {
            if !self.hwnd.is_invalid() {
                let _ = unsafe { DestroyWindow(self.hwnd) };
                self.hwnd = HWND::default();
            }
            if !self.class_name.is_empty() {
                let _ = unsafe {
                    UnregisterClassW(PCWSTR::from_raw(self.class_name.as_ptr()), self.hinstance)
                };
            }
        }
    }
}

#[cfg(windows)]
pub use win_impl::{LaserOverlayLayer, NativeOverlay};

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_vm(menu_open: bool, display_count: u8) -> OverlayRenderVm {
        let displays = (0..display_count)
            .map(|i| DisplayInfo {
                index: i,
                name: format!("DISPLAY{}", usize::from(i) + 1),
                width: 2560,
                height: 1440,
                is_primary: i == 0,
            })
            .collect();
        OverlayRenderVm {
            host_platform: PlatformKind::Windows,
            show_button: true,
            menu_open,
            toolbar_revealed: true,
            viewer_width_dip: TOOLBAR_DEFAULT_VIEWER_WIDTH_DIP,
            view: OverlayView::Main,
            profile: QualityProfile::LanUltra,
            displays,
            active_display: 0,
            resolution_choice: OverlayResolutionChoice::KeepHost,
            vsync_enabled: false,
            relative_mouse_enabled: false,
            immersive_keys_enabled: true,
            audio_muted: false,
            mic_enabled: false,
            privacy_mode_enabled: false,
            chroma_mode: ChromaMode::Standard420,
            laser_mode_enabled: false,
            reconnecting: None,
            is_fullscreen: false,
            smart_exclude: true,
            transfer: OverlayTransferStatus::default(),
            remote_dir: RemoteDirListing::default(),
            clipboard_history: OverlayClipboardList::default(),
            stats: Some(SessionStats {
                rtt_ms: 4.0,
                fps: 60.0,
                bitrate_kbps: 24_500,
                packet_loss_pct: 0.0,
            }),
            telemetry: HudTelemetry {
                encode_us: 3_800,
                decode_us: 900,
                zero_copy: true,
                dx12_active: false,
                fec_active: true,
                chroma_444: false,
                target_120hz: false,
                relative_mouse: false,
                show_stats_hud: true,
            },
        }
    }

    fn assert_all_hit_regions_in_bounds_and_non_overlapping(layout: &OverlayLayout) {
        for (i, a) in layout.hits.iter().enumerate() {
            assert!(
                a.rect.w > 0.0
                    && a.rect.h > 0.0
                    && a.rect.x >= 0.0
                    && a.rect.y >= 0.0
                    && a.rect.x + a.rect.w <= layout.width_dip + 0.01
                    && a.rect.y + a.rect.h <= layout.height_dip + 0.01,
                "hit region {:?} out of bounds: {:?} (panel {}x{})",
                a.action,
                a.rect,
                layout.width_dip,
                layout.height_dip
            );
            for b in &layout.hits[i + 1..] {
                assert!(
                    !a.rect.intersects(&b.rect),
                    "overlapping hit regions {:?} ({:?}) and {:?} ({:?})",
                    a.action,
                    a.rect,
                    b.action,
                    b.rect
                );
            }
            let cx = a.rect.x + a.rect.w * 0.5;
            let cy = a.rect.y + a.rect.h * 0.5;
            assert_eq!(hit_test_overlay(&layout.hits, cx, cy), Some(a.action));
        }
    }

    #[test]
    fn overlay_action_encode_decode_roundtrip() {
        let actions = [
            OverlayAction::ToggleMenu,
            OverlayAction::CloseMenu,
            OverlayAction::SetProfile(QualityProfile::CellularLow),
            OverlayAction::SetProfile(QualityProfile::Auto),
            OverlayAction::SetProfile(QualityProfile::Balanced),
            OverlayAction::SetProfile(QualityProfile::LanUltra),
            OverlayAction::SetProfile(QualityProfile::Ultra120),
            OverlayAction::SwitchDisplay(0),
            OverlayAction::SwitchDisplay(3),
            OverlayAction::SetResolution(OverlayResolutionChoice::KeepHost),
            OverlayAction::SetResolution(OverlayResolutionChoice::MatchClient),
            OverlayAction::SetResolution(OverlayResolutionChoice::Fixed1080p),
            OverlayAction::ToggleVsync,
            OverlayAction::ToggleRelativeMouse,
            OverlayAction::ToggleImmersiveKeys,
            OverlayAction::ToggleAudioMute,
            OverlayAction::ToggleFullscreen,
            OverlayAction::SendCtrlAltDel,
            OverlayAction::Disconnect,
            OverlayAction::OpenFilesView,
            OverlayAction::BackToMainView,
            OverlayAction::SendFiles,
            OverlayAction::SendFolder,
            OverlayAction::ToggleSmartExclude,
            OverlayAction::CancelTransfer,
            OverlayAction::OpenReceivedFolder,
            OverlayAction::BrowseRemoteRoot,
            OverlayAction::BrowseRemoteParent,
            OverlayAction::BrowseScrollUp,
            OverlayAction::BrowseScrollDown,
            OverlayAction::BrowseOpenEntry(0),
            OverlayAction::BrowseOpenEntry(42),
            OverlayAction::PullRemoteEntry(0),
            OverlayAction::PullRemoteEntry(1024),
            OverlayAction::OpenClipboardView,
            OverlayAction::SendHistoryClip(1),
            OverlayAction::SendHistoryClip(42),
            OverlayAction::SendHistoryClip(99_999),
            OverlayAction::OpenHistoryUrl(1),
            OverlayAction::OpenHistoryUrl(12_345),
            OverlayAction::ClearClipboardHistory,
            OverlayAction::ClipboardScrollUp,
            OverlayAction::ClipboardScrollDown,
            OverlayAction::TogglePrivacyMode,
            OverlayAction::ToggleMicrophone,
            OverlayAction::ToggleChroma444,
            OverlayAction::ToggleLaserMode,
            OverlayAction::CancelReconnect,
            OverlayAction::RevealToolbar,
        ];
        for action in actions {
            let (wp, lp) = encode_overlay_action(action);
            assert_eq!(decode_overlay_action(wp, lp), Some(action));
        }
        assert_eq!(decode_overlay_action(0, 0), None);
        assert_eq!(decode_overlay_action(4, -1), None);
        assert_eq!(decode_overlay_action(4, 300), None);
        assert_eq!(decode_overlay_action(24, -1), None);
        assert_eq!(decode_overlay_action(25, 70_000), None);
        assert_eq!(decode_overlay_action(27, 0), None);
        assert_eq!(decode_overlay_action(27, -1), None);
        assert_eq!(decode_overlay_action(28, 0), None);
        assert_eq!(decode_overlay_action(28, -5), None);
        assert_eq!(decode_overlay_action(99, 0), None);
    }

    #[test]
    fn overlay_layout_produces_floating_toolbar_and_complete_menu_hit_regions() {
        // 1. Wide (1280 DIP) revealed Floating Toolbar with 2 monitors: all 9 clickable pills +
        //    read-only RTT·FPS badge (`toolbar_stats_rect`) with zero overlap.
        let collapsed = compute_overlay_layout(&sample_vm(false, 2));
        assert!(!collapsed.toolbar_hidden);
        assert!(!collapsed.toolbar_compact);
        assert_eq!(collapsed.height_dip, TOOLBAR_HEIGHT_DIP);
        assert!(collapsed.toolbar_stats_rect.w >= 70.0 && collapsed.toolbar_stats_rect.h >= 24.0);
        assert!(collapsed.width_dip < 680.0);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&collapsed);
        for r in &collapsed.hits {
            assert!(
                !r.rect.intersects(&collapsed.toolbar_stats_rect),
                "pill {:?} overlapped read-only RTT·FPS badge",
                r.action
            );
        }
        for required in [
            OverlayAction::ToggleMenu,
            OverlayAction::OpenFilesView,
            OverlayAction::OpenClipboardView,
            OverlayAction::ToggleAudioMute,
            OverlayAction::ToggleMicrophone,
            OverlayAction::ToggleLaserMode,
            OverlayAction::SwitchDisplay(1),
            OverlayAction::ToggleFullscreen,
            OverlayAction::Disconnect,
        ] {
            assert!(
                collapsed.hits.iter().any(|r| r.action == required),
                "missing wide Floating Toolbar hit region for {required:?}"
            );
        }

        // 1b. Wide Floating Toolbar with 1 monitor omits `SwitchDisplay`.
        let single_mon = compute_overlay_layout(&sample_vm(false, 1));
        assert_all_hit_regions_in_bounds_and_non_overlapping(&single_mon);
        assert!(!single_mon
            .hits
            .iter()
            .any(|r| matches!(r.action, OverlayAction::SwitchDisplay(_))));
        assert!(single_mon.width_dip < collapsed.width_dip);

        // 1c. Narrow (560 DIP < 680 DIP) Floating Toolbar cleanly hides secondary pills
        //     (`Appunti`, `Laser`, `Monitor`) while keeping primary pills + RTT badge with zero overlap.
        let mut narrow_vm = sample_vm(false, 2);
        narrow_vm.viewer_width_dip = 560.0;
        let narrow = compute_overlay_layout(&narrow_vm);
        assert!(!narrow.toolbar_hidden);
        assert!(narrow.toolbar_compact);
        assert_eq!(narrow.height_dip, TOOLBAR_HEIGHT_DIP);
        assert!(narrow.width_dip <= 560.0);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&narrow);
        for r in &narrow.hits {
            assert!(
                !r.rect.intersects(&narrow.toolbar_stats_rect),
                "compact pill {:?} overlapped read-only RTT·FPS badge",
                r.action
            );
        }
        for kept in [
            OverlayAction::ToggleMenu,
            OverlayAction::OpenFilesView,
            OverlayAction::ToggleAudioMute,
            OverlayAction::ToggleMicrophone,
            OverlayAction::ToggleFullscreen,
            OverlayAction::Disconnect,
        ] {
            assert!(
                narrow.hits.iter().any(|r| r.action == kept),
                "narrow Floating Toolbar must keep {kept:?}"
            );
        }
        for hidden in [
            OverlayAction::OpenClipboardView,
            OverlayAction::ToggleLaserMode,
            OverlayAction::SwitchDisplay(1),
        ] {
            assert!(
                !narrow.hits.iter().any(|r| r.action == hidden),
                "narrow Floating Toolbar must hide secondary pill {hidden:?}"
            );
        }

        // 1d. Hidden auto-hide state shrinks to the tiny centered `48×14` handle (`48×5` bar).
        let mut hidden_vm = sample_vm(false, 2);
        hidden_vm.toolbar_revealed = false;
        let hidden = compute_overlay_layout(&hidden_vm);
        assert!(hidden.toolbar_hidden);
        assert_eq!(hidden.width_dip, TOOLBAR_HANDLE_WIDTH_DIP);
        assert_eq!(hidden.height_dip, TOOLBAR_HANDLE_HIT_HEIGHT_DIP);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&hidden);
        assert_eq!(
            hit_test_overlay(&hidden.hits, 24.0, 7.0),
            Some(OverlayAction::RevealToolbar)
        );
        assert_eq!(hit_test_overlay(&hidden.hits, 60.0, 7.0), None);

        // 1e. Top-center reveal hotzone (`y <= 18 DIP` centered) & latency tier formatting.
        assert!(is_in_toolbar_reveal_hotzone(640.0, 4.0, 1280.0, collapsed.width_dip));
        assert!(is_in_toolbar_reveal_hotzone(640.0, 18.0, 1280.0, collapsed.width_dip));
        assert!(!is_in_toolbar_reveal_hotzone(640.0, 19.0, 1280.0, collapsed.width_dip));
        assert!(!is_in_toolbar_reveal_hotzone(10.0, 4.0, 1280.0, collapsed.width_dip));
        assert_eq!(
            format_toolbar_rtt_fps_badge(None),
            ("-- ms".to_owned(), ToolbarLatencyTier::Unknown)
        );
        assert_eq!(
            format_toolbar_rtt_fps_badge(Some(SessionStats {
                rtt_ms: 12.0,
                fps: 60.0,
                bitrate_kbps: 20_000,
                packet_loss_pct: 0.0,
            })),
            ("12 ms · 60".to_owned(), ToolbarLatencyTier::Good)
        );
        assert_eq!(
            format_toolbar_rtt_fps_badge(Some(SessionStats {
                rtt_ms: 42.0,
                fps: 60.0,
                bitrate_kbps: 20_000,
                packet_loss_pct: 0.0,
            })),
            ("42 ms · 60".to_owned(), ToolbarLatencyTier::Warn)
        );
        assert_eq!(
            format_toolbar_rtt_fps_badge(Some(SessionStats {
                rtt_ms: 85.0,
                fps: 58.0,
                bitrate_kbps: 15_000,
                packet_loss_pct: 0.2,
            })),
            ("85 ms · 58".to_owned(), ToolbarLatencyTier::Bad)
        );

        // Collapsed bar shows `V` + readable toast pill when a transfer toast is active.
        let mut toast_collapsed_vm = sample_vm(false, 2);
        toast_collapsed_vm.transfer.finished = true;
        toast_collapsed_vm.transfer.success = true;
        toast_collapsed_vm.transfer.toast_text =
            Some("✓ Scaricato dal PC remoto — pronto per Ctrl+V!".to_owned());
        let toast_badge = compute_overlay_layout(&toast_collapsed_vm);
        assert_eq!(toast_badge.width_dip, BADGE_TOAST_TOTAL_WIDTH_DIP);
        assert_eq!(toast_badge.height_dip, BADGE_SIZE_DIP);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&toast_badge);
        assert_eq!(
            hit_test_overlay(&toast_badge.hits, 17.0, 17.0),
            Some(OverlayAction::ToggleMenu)
        );
        assert_eq!(
            hit_test_overlay(&toast_badge.hits, 160.0, 17.0),
            Some(OverlayAction::OpenFilesView)
        );

        // Collapsed badge expands to compact progress pill when transfer is active.
        let mut active_collapsed_vm = sample_vm(false, 2);
        active_collapsed_vm.transfer.active = true;
        active_collapsed_vm.transfer.bytes_done = 50;
        active_collapsed_vm.transfer.total_bytes = 100;
        let active_badge = compute_overlay_layout(&active_collapsed_vm);
        assert_eq!(active_badge.width_dip, BADGE_TRANSFER_WIDTH_DIP);
        assert_eq!(active_badge.height_dip, BADGE_SIZE_DIP);
        assert_eq!(
            hit_test_overlay(&active_badge.hits, 80.0, 17.0),
            Some(OverlayAction::OpenFilesView)
        );

        let expanded = compute_overlay_layout(&sample_vm(true, 2));
        assert_eq!(expanded.width_dip, MENU_WIDTH_DIP);
        assert!(expanded.height_dip >= 440.0 && expanded.height_dip <= 600.0);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&expanded);

        // Verify all key interactive controls are present and inside bounds without overlap.
        let required = [
            OverlayAction::CloseMenu,
            OverlayAction::SetProfile(QualityProfile::CellularLow),
            OverlayAction::SetProfile(QualityProfile::Auto),
            OverlayAction::SetProfile(QualityProfile::LanUltra),
            OverlayAction::SetProfile(QualityProfile::Ultra120),
            OverlayAction::SwitchDisplay(0),
            OverlayAction::SwitchDisplay(1),
            OverlayAction::SetResolution(OverlayResolutionChoice::KeepHost),
            OverlayAction::SetResolution(OverlayResolutionChoice::MatchClient),
            OverlayAction::SetResolution(OverlayResolutionChoice::Fixed1080p),
            OverlayAction::ToggleVsync,
            OverlayAction::ToggleRelativeMouse,
            OverlayAction::ToggleImmersiveKeys,
            OverlayAction::ToggleAudioMute,
            OverlayAction::ToggleMicrophone,
            OverlayAction::ToggleChroma444,
            OverlayAction::ToggleLaserMode,
            OverlayAction::TogglePrivacyMode,
            OverlayAction::ToggleFullscreen,
            OverlayAction::OpenFilesView,
            OverlayAction::OpenClipboardView,
            OverlayAction::SendCtrlAltDel,
            OverlayAction::Disconnect,
        ];
        for action in required {
            assert!(
                expanded.hits.iter().any(|r| r.action == action),
                "missing overlay hit region for {action:?}"
            );
        }

        // On Android hosts, Privacy Mode and Ctrl+Alt+Del must be hidden while Mic & 4:4:4 stay visible.
        let mut android_vm = sample_vm(true, 1);
        android_vm.host_platform = PlatformKind::Android;
        let android_expanded = compute_overlay_layout(&android_vm);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&android_expanded);
        assert!(!android_expanded
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::TogglePrivacyMode));
        assert!(android_expanded
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::ToggleMicrophone));
        assert!(android_expanded
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::ToggleChroma444));
        assert!(android_expanded
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::ToggleLaserMode));
        assert!(android_expanded
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::SetProfile(QualityProfile::Ultra120)));

        // Reconnecting pill layout takes precedence cleanly with CancelReconnect hit target.
        let mut reconn_vm = sample_vm(false, 1);
        reconn_vm.reconnecting = Some((2, 4));
        let reconn_layout = compute_overlay_layout(&reconn_vm);
        assert_eq!(reconn_layout.width_dip, BADGE_RECONNECT_WIDTH_DIP);
        assert_eq!(reconn_layout.height_dip, BADGE_RECONNECT_HEIGHT_DIP);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&reconn_layout);
        assert!(reconn_layout
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::CancelReconnect));

        // Verify multi-row monitor layout grows cleanly when 4 monitors are connected.
        let four_monitors = compute_overlay_layout(&sample_vm(true, 4));
        assert!(four_monitors.height_dip > expanded.height_dip);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&four_monitors);
        assert!(four_monitors
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::SwitchDisplay(3)));
    }

    #[test]
    fn files_overlay_view_layout_has_zero_overlap_and_supports_scrolling_and_cancel() {
        let mut vm = sample_vm(true, 1);
        vm.view = OverlayView::Files;
        vm.transfer.active = true;
        vm.transfer.direction = Some(FileTransferDirection::Upload);
        vm.transfer.bytes_done = 40 * 1024 * 1024;
        vm.transfer.total_bytes = 100 * 1024 * 1024;
        vm.transfer.bytes_per_sec = 25 * 1024 * 1024;
        vm.remote_dir = RemoteDirListing {
            current_path: r"C:\Projects".to_owned(),
            parent_path: Some(r"C:\".to_owned()),
            entries: (0..12)
                .map(|i| RemoteDirEntry {
                    name: if i % 2 == 0 {
                        format!("Project_{i}")
                    } else {
                        format!("document_{i}.pdf")
                    },
                    full_path: format!(r"C:\Projects\item_{i}"),
                    is_dir: i % 2 == 0,
                    size: (i as u64 + 1) * 1024 * 1024,
                    modified_unix: 1_700_000_000,
                })
                .collect(),
            loading: false,
            error: None,
            scroll_offset: 2,
        };

        let layout = compute_overlay_layout(&vm);
        assert_eq!(layout.width_dip, FILES_MENU_WIDTH_DIP);
        assert!(layout.height_dip >= 500.0 && layout.height_dip <= 560.0);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&layout);

        // Must expose core Ag-Sync buttons including active CancelTransfer and scrolled entries.
        for required in [
            OverlayAction::BackToMainView,
            OverlayAction::CloseMenu,
            OverlayAction::SendFiles,
            OverlayAction::SendFolder,
            OverlayAction::ToggleSmartExclude,
            OverlayAction::CancelTransfer,
            OverlayAction::OpenReceivedFolder,
            OverlayAction::BrowseRemoteRoot,
            OverlayAction::BrowseRemoteParent,
            OverlayAction::BrowseScrollUp,
            OverlayAction::BrowseScrollDown,
            OverlayAction::BrowseOpenEntry(2),
            OverlayAction::PullRemoteEntry(2),
            OverlayAction::PullRemoteEntry(3),
            OverlayAction::PullRemoteEntry(9),
        ] {
            assert!(
                layout.hits.iter().any(|r| r.action == required),
                "missing Files view hit region for {required:?}"
            );
        }
        // Entry 3 is a file (not dir), so it must NOT have BrowseOpenEntry(3), and its
        // PullRemoteEntry(3) hit region must cover the entire row width for 1-click download.
        assert!(!layout
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::BrowseOpenEntry(3)));
        let dir_pull = layout
            .hits
            .iter()
            .find(|r| r.action == OverlayAction::PullRemoteEntry(2))
            .expect("directory pull button present");
        let file_pull = layout
            .hits
            .iter()
            .find(|r| r.action == OverlayAction::PullRemoteEntry(3))
            .expect("file full-row pull button present");
        assert!(
            file_pull.rect.w > dir_pull.rect.w * 5.0,
            "file row hit region should span the full row, got {} vs dir pull {}",
            file_pull.rect.w,
            dir_pull.rect.w
        );
        // Clicking the left side (filename) of file row 3 must directly trigger PullRemoteEntry(3).
        assert_eq!(
            hit_test_overlay(
                &layout.hits,
                file_pull.rect.x + 24.0,
                file_pull.rect.y + file_pull.rect.h * 0.5
            ),
            Some(OverlayAction::PullRemoteEntry(3))
        );
        // Entry 10 is outside visible window [2..10).
        assert!(!layout
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::PullRemoteEntry(10)));

        // When transfer is NOT active, CancelTransfer is omitted and OpenReceivedFolder stays valid.
        vm.transfer.active = false;
        let idle_layout = compute_overlay_layout(&vm);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&idle_layout);
        assert!(!idle_layout
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::CancelTransfer));
        assert!(idle_layout
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::OpenReceivedFolder));
    }

    #[test]
    fn clipboard_overlay_view_layout_has_zero_overlap_and_url_open_chips() {
        use velox_core::clipboard_history::ClipboardHistory;

        // 1. Empty state has clean bounds and zero overlapping controls.
        let mut vm = sample_vm(true, 1);
        vm.view = OverlayView::Clipboard;
        let empty_layout = compute_overlay_layout(&vm);
        assert_eq!(empty_layout.width_dip, CLIPBOARD_MENU_WIDTH_DIP);
        assert!(empty_layout.height_dip >= 390.0 && empty_layout.height_dip <= 460.0);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&empty_layout);
        for req in [
            OverlayAction::BackToMainView,
            OverlayAction::ClearClipboardHistory,
            OverlayAction::CloseMenu,
            OverlayAction::ClipboardScrollUp,
            OverlayAction::ClipboardScrollDown,
        ] {
            assert!(
                empty_layout.hits.iter().any(|r| r.action == req),
                "missing Clipboard empty view hit region for {req:?}"
            );
        }

        // 2. Populated list with plain text, safe HTTP/HTTPS URLs, and blocked unsafe URLs.
        let mut hist = ClipboardHistory::new();
        let mut ids = Vec::new();
        for i in 0..15u64 {
            let text = match i % 4 {
                0 => format!("https://velox.example.com/item/{i}"),
                1 => format!("Nota di testo semplice #{i}"),
                2 => format!("javascript:alert({i})"),
                _ => format!("http://192.168.1.10:8080/doc/{i}"),
            };
            let id = hist
                .push_text_with_source(
                    &text,
                    i % 2 == 0,
                    1_700_000_000 + i,
                    if i % 2 == 0 {
                        Some("Cosmin-Fisso")
                    } else {
                        None
                    },
                )
                .expect("push history entry");
            ids.push((id, text));
        }

        let items: Vec<OverlayClipboardItem> = hist
            .entries()
            .iter()
            .map(OverlayClipboardItem::from_entry)
            .collect();
        assert_eq!(
            items.iter().find(|it| it.from_remote).and_then(|it| it.source_device.as_deref()),
            Some("Cosmin-Fisso")
        );
        assert!(items.iter().filter(|it| !it.from_remote).all(|it| it.source_device.is_none()));
        vm.clipboard_history = OverlayClipboardList {
            entries: items.clone(),
            scroll_offset: 2,
        };

        let layout = compute_overlay_layout(&vm);
        assert_eq!(layout.width_dip, CLIPBOARD_MENU_WIDTH_DIP);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&layout);

        // Visible window is entries[2..12].
        for item in &items[2..12] {
            assert!(
                layout
                    .hits
                    .iter()
                    .any(|r| r.action == OverlayAction::SendHistoryClip(item.id)),
                "missing SendHistoryClip({}) hit region",
                item.id
            );
            let has_open = layout
                .hits
                .iter()
                .any(|r| r.action == OverlayAction::OpenHistoryUrl(item.id));
            assert_eq!(
                has_open, item.is_safe_url,
                "OpenHistoryUrl chip presence must match validate_safe_http_url for {:?}",
                item.preview
            );
            if item.is_safe_url {
                let clip_r = layout
                    .hits
                    .iter()
                    .find(|r| r.action == OverlayAction::SendHistoryClip(item.id))
                    .expect("clip rect");
                let open_r = layout
                    .hits
                    .iter()
                    .find(|r| r.action == OverlayAction::OpenHistoryUrl(item.id))
                    .expect("open rect");
                assert!(
                    open_r.rect.x >= clip_r.rect.x + clip_r.rect.w,
                    "Apri chip must sit cleanly to the right of the clip row"
                );
            }
        }

        // Unsafe `javascript:` entries must never get an `OpenHistoryUrl` chip.
        assert!(items
            .iter()
            .filter(|it| it.preview.starts_with("javascript:"))
            .all(|it| !it.is_safe_url));

        // Scrolled-out entries must not appear in `hits`.
        assert!(!layout
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::SendHistoryClip(items[0].id)));
        assert!(!layout
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::SendHistoryClip(items[14].id)));

        // When connected to an Android host, the cyan `Apri` chip must be hidden for every URL
        // and clip rows must expand to full width.
        vm.host_platform = PlatformKind::Android;
        let android_layout = compute_overlay_layout(&vm);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&android_layout);
        assert!(
            !android_layout
                .hits
                .iter()
                .any(|r| matches!(r.action, OverlayAction::OpenHistoryUrl(_))),
            "Android host must never expose OpenHistoryUrl chips"
        );
        let expected_full_w = android_layout.clipboard_layout.list_box_rect.w - 12.0;
        for item in &items[2..12] {
            let clip_r = android_layout
                .hits
                .iter()
                .find(|r| r.action == OverlayAction::SendHistoryClip(item.id))
                .expect("android clip row hit region");
            assert!(
                (clip_r.rect.w - expected_full_w).abs() < 0.01,
                "Android clip row must span full width without Apri chip"
            );
        }
    }

    #[test]
    fn laser_ping_store_enforces_cap_16_and_1800ms_ttl() {
        let mut store = LaserPingStore::default();
        let t0 = Instant::now();
        for i in 0..20u16 {
            store.push(
                i * 1000,
                i * 500,
                (i % 10) as u8,
                t0 + Duration::from_millis(u64::from(i) * 10),
            );
        }
        assert_eq!(store.len(), MAX_ACTIVE_LASER_PINGS);
        let snap = store.snapshot(t0 + Duration::from_millis(500));
        assert_eq!(snap.len(), MAX_ACTIVE_LASER_PINGS);
        // Oldest 4 pings (0..4) evicted; first remaining is index 4.
        assert_eq!(snap[0].x_norm, 4000);
        // Color indices normalized into 0..8.
        assert!(snap.iter().all(|p| p.color_idx < 8));

        // After 1.8s + last ping offset, all pings expire cleanly.
        assert!(!store.prune(t0 + LASER_PING_TTL + Duration::from_millis(250)));
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn overlay_anim_state_eases_out_and_settles_to_idle_within_150ms() {
        let mut anim = OverlayAnimState::new();
        let t0 = Instant::now();

        // Starts completely idle (Quiet-When-Idle: 0% CPU before any interaction).
        assert!(!anim.is_animating());
        assert_eq!(anim.panel_alpha(), 1.0);
        assert_eq!(anim.panel_slide_y_dip(), 0.0);
        assert_eq!(anim.toast_alpha(), 1.0);
        assert_eq!(anim.toast_slide_y_dip(), 0.0);
        assert_eq!(anim.hover_t(), 0.0);
        assert!(!anim.tick(t0 + Duration::from_millis(16)));

        // 1. Panel / reconnect banner entrance: fade 0.0 -> 1.0 + vertical slide -6.0 -> 0.0 DIP.
        anim.trigger_panel_entrance(t0);
        assert!(anim.is_animating());
        assert!((anim.panel_alpha() - 0.0).abs() < 1e-4);
        assert!((anim.panel_slide_y_dip() + OVERLAY_SLIDE_IN_DIP).abs() < 1e-4);

        let mid = t0 + Duration::from_millis(75);
        assert!(anim.tick(mid));
        assert!(anim.is_animating());
        assert!((anim.panel_alpha() - 0.875).abs() < 0.01);
        assert!((anim.panel_slide_y_dip() + 0.75).abs() < 0.05);

        // At 150ms exact, final settled frame is flagged dirty once and `is_animating()` becomes false.
        let end = t0 + OVERLAY_ANIM_DURATION;
        assert!(anim.tick(end));
        assert!(!anim.is_animating());
        assert_eq!(anim.panel_alpha(), 1.0);
        assert_eq!(anim.panel_slide_y_dip(), 0.0);
        // Subsequent ticks are pure no-ops.
        assert!(!anim.tick(end + Duration::from_millis(16)));

        // 2. Smooth hover fade-in, cross-fade to sibling control, and fade-out to idle.
        let h0 = end + Duration::from_millis(20);
        assert!(anim.set_hovered(Some(OverlayAction::ToggleVsync), h0));
        assert!(anim.is_animating());
        assert_eq!(anim.hover_factor(OverlayAction::ToggleVsync), 0.0);

        let h_mid = h0 + Duration::from_millis(75);
        assert!(anim.tick(h_mid));
        let v_mid = anim.hover_factor(OverlayAction::ToggleVsync);
        assert!((v_mid - 0.875).abs() < 0.01);
        assert!((anim.hover_t() - v_mid).abs() < 1e-4);

        // Switching hover mid-flight starts cross-fade out on previous item and fade-in on new item.
        assert!(anim.set_hovered(Some(OverlayAction::ToggleAudioMute), h_mid));
        assert!(anim.is_animating());
        assert!((anim.hover_factor(OverlayAction::ToggleVsync) - v_mid).abs() < 0.01);
        assert_eq!(anim.hover_factor(OverlayAction::ToggleAudioMute), 0.0);

        assert!(anim.tick(h_mid + OVERLAY_ANIM_DURATION));
        assert!(!anim.is_animating());
        assert_eq!(anim.hover_factor(OverlayAction::ToggleVsync), 0.0);
        assert_eq!(anim.hover_factor(OverlayAction::ToggleAudioMute), 1.0);

        // Leaving the overlay smoothly fades out and settles to `is_animating() == false`.
        let leave_t = h_mid + OVERLAY_ANIM_DURATION + Duration::from_millis(10);
        assert!(anim.set_hovered(None, leave_t));
        assert!(anim.is_animating());
        assert!(anim.tick(leave_t + OVERLAY_ANIM_DURATION));
        assert!(!anim.is_animating());
        assert_eq!(anim.hover_factor(OverlayAction::ToggleAudioMute), 0.0);
        assert_eq!(anim.hover_t(), 0.0);

        // 3. Toast entrance + immediate `settle_all()` on minimize/hide guarantees 0% CPU.
        let toast_t = leave_t + OVERLAY_ANIM_DURATION + Duration::from_millis(10);
        anim.trigger_toast_entrance(toast_t);
        assert!(anim.is_animating());
        assert_eq!(anim.toast_alpha(), 0.0);
        assert!((anim.toast_slide_y_dip() + OVERLAY_SLIDE_IN_DIP).abs() < 1e-4);

        anim.settle_all();
        assert!(!anim.is_animating());
        assert_eq!(anim.toast_alpha(), 1.0);
        assert_eq!(anim.toast_slide_y_dip(), 0.0);
        assert!(!anim.tick(toast_t + Duration::from_millis(16)));

        // 4. Floating Toolbar auto-hide (`1.0 -> 0.0`) and reveal (`0.0 -> 1.0`) settle <= 180ms.
        let tb0 = toast_t + Duration::from_millis(50);
        assert_eq!(anim.toolbar_reveal_t(), 1.0);
        anim.set_toolbar_revealed(false, tb0);
        assert!(anim.is_animating());
        assert!(anim.tick(tb0 + Duration::from_millis(75)));
        let mid_hide = anim.toolbar_reveal_t();
        assert!(
            mid_hide > 0.0 && mid_hide < 0.25,
            "ease-out cubic hide at 75ms should be ~0.125, got {mid_hide}"
        );
        assert!(anim.tick(tb0 + Duration::from_millis(180)));
        assert!(!anim.is_animating());
        assert_eq!(anim.toolbar_reveal_t(), 0.0);

        let tb1 = tb0 + Duration::from_millis(220);
        anim.set_toolbar_revealed(true, tb1);
        assert!(anim.is_animating());
        assert!(anim.tick(tb1 + Duration::from_millis(75)));
        assert!((anim.toolbar_reveal_t() - 0.875).abs() < 0.01);
        assert!(anim.tick(tb1 + Duration::from_millis(180)));
        assert!(!anim.is_animating());
        assert_eq!(anim.toolbar_reveal_t(), 1.0);
    }
}
