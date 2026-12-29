//! Lightweight native Direct2D + DirectWrite in-session Overlay Menu ("Obsidian Glass Studio"),
//! discreet `V` badge, Reconnecting banner, Co-op Laser Pointer layer, and integrated
//! `File & Progetti (Ag-Sync)` transfer & remote browser panel.
//!
//! Rendered into owned `WS_POPUP | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`
//! windows composited directly by DWM via `UpdateLayeredWindow` (`D2D1_ALPHA_MODE_PREMULTIPLIED`),
//! guaranteeing:
//! - Zero WebView / Electron overhead and zero interference with DXGI `FLIP_DISCARD` rendering
//! - Never steals keyboard focus from the viewer window (`WS_EX_NOACTIVATE` + `MA_NOACTIVATE`)
//! - Stays properly anchored on top in both Windowed mode (default) and Borderless Fullscreen (`F11`)
//! - Obsidian Glass Studio visual identity (`#0B1324` 92% glass, `#1F3150` border, 1px top-rim,
//!   `#00D4FF -> #2563EB` cyan-to-blue active accents) matching `Velox.exe`.

use std::time::{Duration, Instant};

use velox_core::abr::QualityProfile;
use velox_core::clipboard_history::ClipboardHistoryEntry;
use velox_core::file_sync::{FileTransferDirection, FileTransferProgress, RemoteDirEntry};
use velox_core::protocol::{validate_safe_http_url, ChromaMode, DisplayInfo, PlatformKind};
use velox_core::stats::SessionStats;

use crate::input_map::{format_overlay_stats_line, HudTelemetry};
#[cfg(windows)]
use crate::input_map::VideoRect;

/// Discreet collapsed `V` badge size in DIPs.
pub const BADGE_SIZE_DIP: f32 = 34.0;
/// Gap between the collapsed `V` badge and the adjacent quick-access / toast pill in DIPs.
pub const BADGE_GAP_DIP: f32 = 6.0;
/// Compact collapsed `⇄ File` 1-click quick-access pill width in DIPs.
pub const BADGE_FILES_PILL_WIDTH_DIP: f32 = 62.0;
/// Total collapsed idle toolbar width (`V` + gap + `⇄ File`) in DIPs (`102.0`).
pub const BADGE_IDLE_TOTAL_WIDTH_DIP: f32 =
    BADGE_SIZE_DIP + BADGE_GAP_DIP + BADGE_FILES_PILL_WIDTH_DIP;
/// Collapsed compact transfer progress pill width when an Ag-Sync transfer is running.
pub const BADGE_TRANSFER_WIDTH_DIP: f32 = 168.0;
/// Collapsed compact toast pill width shown next to `V` when a notification toast is active.
pub const BADGE_TOAST_WIDTH_DIP: f32 = 256.0;
/// Total collapsed toast toolbar width (`V` + gap + toast pill) in DIPs (`296.0`).
pub const BADGE_TOAST_TOTAL_WIDTH_DIP: f32 =
    BADGE_SIZE_DIP + BADGE_GAP_DIP + BADGE_TOAST_WIDTH_DIP;
/// Floating Obsidian Glass reconnecting pill width in DIPs.
pub const BADGE_RECONNECT_WIDTH_DIP: f32 = 348.0;
/// Floating Obsidian Glass reconnecting pill height in DIPs.
pub const BADGE_RECONNECT_HEIGHT_DIP: f32 = 38.0;
/// Expanded Main Overlay Menu width in DIPs.
pub const MENU_WIDTH_DIP: f32 = 304.0;
/// Expanded `File & Progetti (Ag-Sync)` panel width in DIPs.
pub const FILES_MENU_WIDTH_DIP: f32 = 360.0;
/// Expanded `Cronologia Appunti` panel width in DIPs.
pub const CLIPBOARD_MENU_WIDTH_DIP: f32 = 360.0;
/// Anchor inset from viewer client-area top-left in DIPs.
pub const OVERLAY_MARGIN_DIP: f32 = 12.0;
/// Visible rows in the scrollable remote host file browser.
pub const REMOTE_LIST_VISIBLE_ROWS: usize = 8;
/// Visible rows in the scrollable clipboard history list.
pub const CLIPBOARD_LIST_VISIBLE_ROWS: usize = 10;
/// Lifetime of a co-op laser pointer pulse ring before fading out completely.
pub const LASER_PING_TTL: Duration = Duration::from_millis(1_800);
/// Maximum concurrent active co-op laser pings retained in the overlay layer.
pub const MAX_ACTIVE_LASER_PINGS: usize = 16;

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
    pub is_safe_url: bool,
}

impl OverlayClipboardItem {
    pub fn from_entry(entry: &ClipboardHistoryEntry) -> Self {
        Self {
            id: entry.id,
            preview: entry.preview.clone(),
            from_remote: entry.from_remote,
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
        _ => None,
    }
}

/// View-model snapshot rendered by the native Overlay popup.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayRenderVm {
    pub host_platform: PlatformKind,
    pub show_button: bool,
    pub menu_open: bool,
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
    pub quality_label_y: f32,
    pub monitor_label_y: f32,
    pub resolution_label_y: f32,
    pub toggles_label_y: f32,
    pub files_layout: FilesViewLayout,
    pub clipboard_layout: ClipboardViewLayout,
    pub hits: Vec<HitRegion>,
}

/// Computes single-source-of-truth DIP dimensions and hit regions for:
/// - Floating Obsidian Glass Reconnecting pill (`348×38` DIP) whenever auto-reconnect is active
/// - Collapsed `102×34` idle bar (`V` `34×34` + `6 DIP` gap + `⇄ File` `62×34`),
///   `168×34` live progress pill during active transfers, or `296×34` (`V` + toast pill)
///   while a transient transfer toast is active
/// - Expanded `Main` menu (`304 DIP` wide)
/// - Expanded `Files` (`File & Progetti (Ag-Sync)`) view (`360 DIP` wide).
pub fn compute_overlay_layout(vm: &OverlayRenderVm) -> OverlayLayout {
    if vm.reconnecting.is_some() {
        let cancel_btn = DipRect::new(BADGE_RECONNECT_WIDTH_DIP - 30.0, 7.0, 24.0, 24.0);
        return OverlayLayout {
            width_dip: BADGE_RECONNECT_WIDTH_DIP,
            height_dip: BADGE_RECONNECT_HEIGHT_DIP,
            stats_rect: DipRect::default(),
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

        let v_badge = DipRect::new(0.0, 0.0, BADGE_SIZE_DIP, BADGE_SIZE_DIP);
        let right_x = BADGE_SIZE_DIP + BADGE_GAP_DIP;
        let (right_w, total_w) = if vm.transfer.active_toast().is_some() {
            (BADGE_TOAST_WIDTH_DIP, BADGE_TOAST_TOTAL_WIDTH_DIP)
        } else {
            (BADGE_FILES_PILL_WIDTH_DIP, BADGE_IDLE_TOTAL_WIDTH_DIP)
        };
        let right_pill = DipRect::new(right_x, 0.0, right_w, BADGE_SIZE_DIP);
        return OverlayLayout {
            width_dip: total_w,
            height_dip: BADGE_SIZE_DIP,
            stats_rect: DipRect::default(),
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
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
        D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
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
        ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HBRUSH, HDC, HGDIOBJ,
    };
    use windows::Win32::UI::Controls::WM_MOUSELEAVE;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowRect,
        IsIconic, IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassExW, SetCursor,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, UnregisterClassW, UpdateLayeredWindow,
        GWLP_USERDATA, HMENU, HTTRANSPARENT, IDC_ARROW, IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE,
        SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_SETCURSOR,
        WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
        WS_POPUP,
    };

    use super::{
        compute_overlay_layout, encode_overlay_action, format_byte_size, format_transfer_speed,
        hit_test_overlay, DipRect, LaserPing, OverlayAction, OverlayLayout, OverlayRenderVm,
        OverlayResolutionChoice, OverlayView, VideoRect, CLIPBOARD_LIST_VISIBLE_ROWS,
        LASER_PING_TTL, OVERLAY_MARGIN_DIP, REMOTE_LIST_VISIBLE_ROWS,
    };
    use crate::i18n::{pick, tr};

    const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: (r as f32) / 255.0,
            g: (g as f32) / 255.0,
            b: (b as f32) / 255.0,
            a,
        }
    }

    // Obsidian Glass Studio palette (`#0B1324` 92% glass, `#1F3150` border, 1px top-rim,
    // `#00D4FF -> #2563EB` cyan-to-blue accents, WCAG AA+ contrast throughout).
    const C_TRANSPARENT: D2D1_COLOR_F = rgba(0, 0, 0, 0.0);
    const C_BADGE_BG: D2D1_COLOR_F = rgba(0x0B, 0x13, 0x24, 0.92);
    const C_BADGE_HOVER: D2D1_COLOR_F = rgba(0x13, 0x22, 0x3D, 0.96);
    const C_BADGE_BORDER: D2D1_COLOR_F = rgba(0x1F, 0x31, 0x50, 0.98);
    const C_PANEL_TOP: D2D1_COLOR_F = rgba(0x0F, 0x19, 0x2F, 0.93);
    const C_PANEL_BOT: D2D1_COLOR_F = rgba(0x0B, 0x13, 0x24, 0.92);
    const C_PANEL_BORDER: D2D1_COLOR_F = rgba(0x1F, 0x31, 0x50, 0.98);
    const C_TOP_RIM: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.14);
    const C_TOP_RIM_ACCENT: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.24);
    const C_INSET_BG: D2D1_COLOR_F = rgba(0x08, 0x0F, 0x1E, 0.92);
    const C_INSET_BORDER: D2D1_COLOR_F = rgba(0x1F, 0x31, 0x50, 0.96);
    const C_PILL_BG: D2D1_COLOR_F = rgba(0x11, 0x1C, 0x33, 0.90);
    const C_PILL_HOVER: D2D1_COLOR_F = rgba(0x19, 0x28, 0x46, 0.96);
    const C_PILL_ACTIVE_BG: D2D1_COLOR_F = rgba(0x0B, 0x26, 0x42, 0.96);
    const C_PILL_ACTIVE_HOVER: D2D1_COLOR_F = rgba(0x10, 0x34, 0x5A, 0.98);
    const C_PILL_ACTIVE_BORDER: D2D1_COLOR_F = rgba(0x00, 0xD4, 0xFF, 0.88);
    const C_GRAD_CYAN: D2D1_COLOR_F = rgba(0x00, 0xD4, 0xFF, 1.0);
    const C_GRAD_BLUE: D2D1_COLOR_F = rgba(0x25, 0x63, 0xEB, 1.0);
    const C_ACTIVE_GRAD_START: D2D1_COLOR_F = rgba(0x03, 0x69, 0xA1, 0.96);
    const C_ACTIVE_GRAD_END: D2D1_COLOR_F = rgba(0x25, 0x63, 0xEB, 0.96);
    const C_ACTIVE_GRAD_HOVER_START: D2D1_COLOR_F = rgba(0x02, 0x84, 0xC7, 0.98);
    const C_ACTIVE_GRAD_HOVER_END: D2D1_COLOR_F = rgba(0x1D, 0x4E, 0xD8, 0.98);
    const C_TRACK_BG: D2D1_COLOR_F = rgba(0x17, 0x25, 0x40, 1.0);
    const C_CYAN: D2D1_COLOR_F = rgba(0x00, 0xD4, 0xFF, 1.0);
    const C_WHITE: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 1.0);
    const C_EMERALD: D2D1_COLOR_F = rgba(0x34, 0xD3, 0x99, 1.0);
    const C_TOAST_OK_BG: D2D1_COLOR_F = rgba(0x09, 0x21, 0x22, 0.93);
    const C_TOAST_OK_HOVER: D2D1_COLOR_F = rgba(0x0E, 0x30, 0x30, 0.97);
    const C_TOAST_OK_BORDER: D2D1_COLOR_F = rgba(0x34, 0xD3, 0x99, 0.84);
    const C_AMBER: D2D1_COLOR_F = rgba(0xFB, 0xBF, 0x24, 1.0);
    const C_ROSE: D2D1_COLOR_F = rgba(0xFB, 0x71, 0x85, 1.0);
    const C_ROSE_BG: D2D1_COLOR_F = rgba(0x2D, 0x13, 0x20, 0.92);
    const C_ROSE_HOVER: D2D1_COLOR_F = rgba(0x43, 0x1B, 0x2D, 0.98);
    const C_ROSE_BORDER: D2D1_COLOR_F = rgba(0x88, 0x2C, 0x44, 0.95);
    const C_TEXT_PRIMARY: D2D1_COLOR_F = rgba(0xF8, 0xFA, 0xFC, 1.0);
    const C_TEXT_SECONDARY: D2D1_COLOR_F = rgba(0x94, 0xA3, 0xB8, 1.0);
    const C_TEXT_MUTED: D2D1_COLOR_F = rgba(0x78, 0x8B, 0xA5, 1.0);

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
                        12.5,
                        DWRITE_FONT_WEIGHT_BOLD,
                        DWRITE_TEXT_ALIGNMENT_LEADING,
                    )?,
                    title_center: make_text_format(
                        &dwrite,
                        12.5,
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
            let rr = to_rounded(rect, radius);
            if let Ok(grad) = self.make_linear_gradient(
                D2D_POINT_2F {
                    x: rect.x,
                    y: rect.y,
                },
                D2D_POINT_2F {
                    x: rect.x,
                    y: rect.y + rect.h,
                },
                C_PANEL_TOP,
                C_PANEL_BOT,
            ) {
                self.rt.FillRoundedRectangle(&rr, &grad);
            } else if let Ok(fb) = self.rt.CreateSolidColorBrush(&C_PANEL_BOT, None) {
                self.rt.FillRoundedRectangle(&rr, &fb);
            }
            self.draw_top_rim(rect, radius, C_TOP_RIM);
            if let Ok(sb) = self.rt.CreateSolidColorBrush(&C_PANEL_BORDER, None) {
                self.rt.DrawRoundedRectangle(&rr, &sb, 1.1, None);
            }
        }

        unsafe fn draw_velox_mark(&self, cx: f32, cy: f32, half: f32, accent_gradient: bool) {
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
                    C_GRAD_CYAN,
                    C_GRAD_BLUE,
                ) {
                    self.rt.DrawGeometry(&geo, &grad, 2.3, None);
                    return;
                }
            }
            if let Ok(brush) = self.rt.CreateSolidColorBrush(&C_WHITE, None) {
                self.rt.DrawGeometry(&geo, &brush, 2.2, None);
            }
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

        unsafe fn fill_cyan_blue_gradient_pill(
            &self,
            rect: DipRect,
            radius: f32,
            hovered: bool,
        ) {
            let rr = to_rounded(rect, radius);
            let (start, end) = if hovered {
                (C_ACTIVE_GRAD_HOVER_START, C_ACTIVE_GRAD_HOVER_END)
            } else {
                (C_ACTIVE_GRAD_START, C_ACTIVE_GRAD_END)
            };
            if let Ok(grad) = self.make_linear_gradient(
                D2D_POINT_2F {
                    x: rect.x,
                    y: rect.y,
                },
                D2D_POINT_2F {
                    x: rect.x + rect.w,
                    y: rect.y + rect.h,
                },
                start,
                end,
            ) {
                self.rt.FillRoundedRectangle(&rr, &grad);
            } else if let Ok(fb) = self.rt.CreateSolidColorBrush(&C_PILL_ACTIVE_BG, None) {
                self.rt.FillRoundedRectangle(&rr, &fb);
            }
            self.draw_top_rim(rect, radius, C_TOP_RIM_ACCENT);
            if let Ok(border_grad) = self.make_linear_gradient(
                D2D_POINT_2F {
                    x: rect.x,
                    y: rect.y,
                },
                D2D_POINT_2F {
                    x: rect.x + rect.w,
                    y: rect.y,
                },
                C_GRAD_CYAN,
                C_GRAD_BLUE,
            ) {
                self.rt.DrawRoundedRectangle(&rr, &border_grad, 1.15, None);
            }
        }

        unsafe fn paint_reconnecting_banner(
            &self,
            attempt: u8,
            max_attempts: u8,
            layout: &OverlayLayout,
            hovered: Option<OverlayAction>,
            pressed: Option<OverlayAction>,
        ) {
            let pill = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
            let rr = to_rounded(pill, 10.0);
            if let Ok(grad) = self.make_linear_gradient(
                D2D_POINT_2F {
                    x: pill.x,
                    y: pill.y,
                },
                D2D_POINT_2F {
                    x: pill.x,
                    y: pill.y + pill.h,
                },
                C_PANEL_TOP,
                C_BADGE_BG,
            ) {
                self.rt.FillRoundedRectangle(&rr, &grad);
            } else if let Ok(fb) = self.rt.CreateSolidColorBrush(&C_BADGE_BG, None) {
                self.rt.FillRoundedRectangle(&rr, &fb);
            }
            self.draw_top_rim(pill, 10.0, C_TOP_RIM_ACCENT);
            if let Ok(border_grad) = self.make_linear_gradient(
                D2D_POINT_2F {
                    x: pill.x,
                    y: pill.y,
                },
                D2D_POINT_2F {
                    x: pill.x + pill.w,
                    y: pill.y,
                },
                C_GRAD_CYAN,
                C_GRAD_BLUE,
            ) {
                self.rt.DrawRoundedRectangle(&rr, &border_grad, 1.35, None);
            }

            // Glowing dual-ring status beacon on the left
            let dot_x = 18.0f32;
            let dot_y = layout.height_dip * 0.5;
            if let Ok(halo_b) = self
                .rt
                .CreateSolidColorBrush(&rgba(0x00, 0xD4, 0xFF, 0.24), None)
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
            if let Ok(dot_b) = self.rt.CreateSolidColorBrush(&C_GRAD_CYAN, None) {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: dot_x, y: dot_y },
                        radiusX: 4.0,
                        radiusY: 4.0,
                    },
                    &dot_b,
                );
            }

            let msg = pick(
                format!(
                    "Riconnessione in corso… ({attempt}/{max_attempts}) · Esc per annullare"
                ),
                format!("Reconnecting… ({attempt}/{max_attempts}) · Esc to cancel"),
            );
            self.draw_text(
                &msg,
                &self.formats.row_label,
                DipRect::new(32.0, 1.0, layout.width_dip - 68.0, layout.height_dip - 2.0),
                C_TEXT_PRIMARY,
            );

            for region in &layout.hits {
                if region.action == OverlayAction::CancelReconnect {
                    let hot = hovered == Some(region.action) || pressed == Some(region.action);
                    self.fill_and_stroke_rounded(
                        region.rect,
                        6.0,
                        if hot { C_ROSE_HOVER } else { C_PILL_BG },
                        if hot { C_ROSE_BORDER } else { C_INSET_BORDER },
                        1.0,
                    );
                    self.draw_text(
                        "×",
                        &self.formats.pill,
                        region.rect,
                        if hot { C_ROSE } else { C_TEXT_PRIMARY },
                    );
                }
            }
        }

        unsafe fn paint_collapsed(
            &self,
            vm: &OverlayRenderVm,
            layout: &OverlayLayout,
            hovered: Option<OverlayAction>,
            pressed: Option<OverlayAction>,
        ) {
            if vm.transfer.active {
                let is_hot = hovered == Some(OverlayAction::OpenFilesView)
                    || pressed == Some(OverlayAction::OpenFilesView);
                let badge = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
                self.fill_and_stroke_rounded(
                    badge,
                    9.0,
                    if is_hot { C_BADGE_HOVER } else { C_BADGE_BG },
                    if is_hot { C_CYAN } else { C_BADGE_BORDER },
                    1.15,
                );
                self.draw_top_rim(badge, 9.0, C_TOP_RIM);
                self.draw_velox_mark(15.0, layout.height_dip * 0.44, 6.5, true);
                let label = vm.transfer.compact_badge_text();
                self.draw_text(
                    &label,
                    &self.formats.small_left,
                    DipRect::new(28.0, 2.0, layout.width_dip - 34.0, 22.0),
                    C_TEXT_PRIMARY,
                );
                let track = DipRect::new(7.0, layout.height_dip - 6.0, layout.width_dip - 14.0, 3.5);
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
                        C_GRAD_CYAN,
                        C_GRAD_BLUE,
                    ) {
                        self.rt.FillRoundedRectangle(&to_rounded(fill_r, 1.75), &grad);
                    } else {
                        self.fill_and_stroke_rounded(fill_r, 1.75, C_CYAN, C_TRANSPARENT, 0.0);
                    }
                }
                return;
            }

            for region in &layout.hits {
                let hot = hovered == Some(region.action) || pressed == Some(region.action);
                let pill = DipRect::new(
                    region.rect.x + 0.5,
                    region.rect.y + 0.5,
                    region.rect.w - 1.0,
                    region.rect.h - 1.0,
                );
                match region.action {
                    OverlayAction::ToggleMenu => {
                        let laser_glow = vm.laser_mode_enabled;
                        if laser_glow {
                            self.fill_cyan_blue_gradient_pill(pill, 9.0, hot);
                        } else {
                            self.fill_and_stroke_rounded(
                                pill,
                                9.0,
                                if hot { C_BADGE_HOVER } else { C_BADGE_BG },
                                if hot { C_CYAN } else { C_BADGE_BORDER },
                                1.15,
                            );
                            self.draw_top_rim(pill, 9.0, C_TOP_RIM);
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
                            let is_ok = (vm.transfer.finished && vm.transfer.success)
                                || toast.starts_with('✓')
                                || toast == tr("Appunto inviato al PC")
                                || toast == tr("Link aperto sul PC");
                            let (bg, border, fg) = if is_ok {
                                (
                                    if hot { C_TOAST_OK_HOVER } else { C_TOAST_OK_BG },
                                    if hot { C_EMERALD } else { C_TOAST_OK_BORDER },
                                    C_EMERALD,
                                )
                            } else {
                                (
                                    if hot { C_BADGE_HOVER } else { C_BADGE_BG },
                                    if hot { C_CYAN } else { C_BADGE_BORDER },
                                    C_TEXT_PRIMARY,
                                )
                            };
                            self.fill_and_stroke_rounded(pill, 9.0, bg, border, 1.15);
                            self.draw_top_rim(pill, 9.0, C_TOP_RIM);
                            self.draw_text(
                                toast,
                                &self.formats.small_left,
                                DipRect::new(pill.x + 9.0, pill.y + 1.0, pill.w - 18.0, pill.h - 2.0),
                                fg,
                            );
                        } else {
                            self.fill_and_stroke_rounded(
                                pill,
                                9.0,
                                if hot { C_BADGE_HOVER } else { C_BADGE_BG },
                                if hot { C_CYAN } else { C_BADGE_BORDER },
                                1.15,
                            );
                            self.draw_top_rim(pill, 9.0, C_TOP_RIM);
                            self.draw_text(
                                tr("⇄ File"),
                                &self.formats.pill,
                                pill,
                                if hot { C_CYAN } else { C_TEXT_PRIMARY },
                            );
                        }
                    }
                    _ => {}
                }
            }
        }

        unsafe fn paint_main_view(
            &self,
            vm: &OverlayRenderVm,
            layout: &OverlayLayout,
            hovered: Option<OverlayAction>,
            pressed: Option<OverlayAction>,
        ) {
            let card = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
            self.draw_glass_panel_card(card, 13.0);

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

            // Live telemetry inset box
            self.fill_and_stroke_rounded(layout.stats_rect, 7.0, C_INSET_BG, C_INSET_BORDER, 1.0);
            let stats_line = vm.stats_summary();
            let stats_color = if vm.telemetry.zero_copy {
                C_CYAN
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
                let is_hover = hovered == Some(region.action);
                let is_press = pressed == Some(region.action);
                match region.action {
                    OverlayAction::CloseMenu => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            6.0,
                            if is_hover || is_press {
                                C_PILL_HOVER
                            } else {
                                C_PILL_BG
                            },
                            C_INSET_BORDER,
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
                        self.draw_segmented_pill(
                            region.rect,
                            label,
                            active,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::SwitchDisplay(idx) => {
                        let active = vm.active_display == idx;
                        let label = display_slots
                            .iter()
                            .find(|(i, _)| *i == idx)
                            .map(|(_, s)| s.as_str())
                            .unwrap_or("Display");
                        self.draw_segmented_pill(
                            region.rect,
                            label,
                            active,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::SetResolution(choice) => {
                        let active = vm.resolution_choice == choice;
                        let label = match choice {
                            OverlayResolutionChoice::KeepHost => "Host",
                            OverlayResolutionChoice::MatchClient => tr("Adatta"),
                            OverlayResolutionChoice::Fixed1080p => "1080p",
                        };
                        self.draw_segmented_pill(
                            region.rect,
                            label,
                            active,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::ToggleVsync => {
                        self.draw_toggle_row(
                            region.rect,
                            "VSync",
                            if vm.vsync_enabled { "ON" } else { "OFF" },
                            vm.vsync_enabled,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::ToggleRelativeMouse => {
                        self.draw_toggle_row(
                            region.rect,
                            "Relative Mouse (Ctrl+Shift+R)",
                            if vm.relative_mouse_enabled { "ON" } else { "OFF" },
                            vm.relative_mouse_enabled,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::ToggleImmersiveKeys => {
                        self.draw_toggle_row(
                            region.rect,
                            "Immersive Keys (Ctrl+Shift+I)",
                            if vm.immersive_keys_enabled { "ON" } else { "OFF" },
                            vm.immersive_keys_enabled,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::ToggleAudioMute => {
                        self.draw_toggle_row(
                            region.rect,
                            "Audio",
                            if vm.audio_muted { tr("Muto") } else { "ON" },
                            !vm.audio_muted,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::ToggleMicrophone => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Microfono"),
                            if vm.mic_enabled { "ON" } else { "OFF" },
                            vm.mic_enabled,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::ToggleChroma444 => {
                        let is_444 = vm.chroma_mode == super::ChromaMode::Sharp444;
                        self.draw_toggle_row(
                            region.rect,
                            tr("Nitidezza 4:4:4"),
                            if is_444 { "4:4:4" } else { "4:2:0" },
                            is_444,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::ToggleLaserMode => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Puntatore Laser (Ctrl+Shift+L)"),
                            if vm.laser_mode_enabled { "ON" } else { "OFF" },
                            vm.laser_mode_enabled,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::TogglePrivacyMode => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Schermo Nero PC (Privacy)"),
                            if vm.privacy_mode_enabled { "ON" } else { "OFF" },
                            vm.privacy_mode_enabled,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::ToggleFullscreen => {
                        self.draw_toggle_row(
                            region.rect,
                            tr("Finestra / Fullscreen (F11)"),
                            if vm.is_fullscreen { "Full" } else { tr("Finestra") },
                            vm.is_fullscreen,
                            is_hover || is_press,
                        );
                    }
                    OverlayAction::OpenFilesView => {
                        self.fill_cyan_blue_gradient_pill(region.rect, 7.0, is_hover || is_press);
                        self.draw_text(
                            tr("File & Progetti (Ag-Sync) →"),
                            &self.formats.row_label,
                            DipRect::new(
                                region.rect.x + 10.0,
                                region.rect.y,
                                region.rect.w - 90.0,
                                region.rect.h,
                            ),
                            C_WHITE,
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
                                region.rect.x + region.rect.w - 88.0,
                                region.rect.y,
                                80.0,
                                region.rect.h,
                            ),
                            C_TEXT_PRIMARY,
                        );
                    }
                    OverlayAction::OpenClipboardView => {
                        let bg = if is_hover || is_press {
                            C_PILL_HOVER
                        } else {
                            C_PILL_BG
                        };
                        let border = if is_hover || is_press {
                            C_PILL_ACTIVE_BORDER
                        } else {
                            C_INSET_BORDER
                        };
                        self.fill_and_stroke_rounded(region.rect, 7.0, bg, border, 1.0);
                        self.draw_text(
                            tr("Cronologia Appunti →"),
                            &self.formats.row_label,
                            DipRect::new(
                                region.rect.x + 10.0,
                                region.rect.y,
                                region.rect.w - 72.0,
                                region.rect.h,
                            ),
                            C_TEXT_PRIMARY,
                        );
                        let count_badge =
                            format!("{}/20", vm.clipboard_history.entries.len());
                        self.draw_text(
                            &count_badge,
                            &self.formats.small_right,
                            DipRect::new(
                                region.rect.x + region.rect.w - 64.0,
                                region.rect.y,
                                56.0,
                                region.rect.h,
                            ),
                            if vm.clipboard_history.entries.is_empty() {
                                C_TEXT_MUTED
                            } else {
                                C_CYAN
                            },
                        );
                    }
                    OverlayAction::SendCtrlAltDel => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            7.0,
                            if is_hover || is_press {
                                C_PILL_HOVER
                            } else {
                                C_PILL_BG
                            },
                            C_INSET_BORDER,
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
                            7.0,
                            if is_hover || is_press {
                                C_ROSE_HOVER
                            } else {
                                C_ROSE_BG
                            },
                            C_ROSE_BORDER,
                            1.0,
                        );
                        self.draw_text(tr("Disconnetti"), &self.formats.pill, region.rect, C_ROSE);
                    }
                    _ => {}
                }
            }
        }

        unsafe fn paint_files_view(
            &self,
            vm: &OverlayRenderVm,
            layout: &OverlayLayout,
            hovered: Option<OverlayAction>,
            pressed: Option<OverlayAction>,
        ) {
            let fl = layout.files_layout;
            let card = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
            self.draw_glass_panel_card(card, 13.0);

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
            self.fill_and_stroke_rounded(fl.status_card_rect, 8.0, C_INSET_BG, C_INSET_BORDER, 1.0);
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
                    C_CYAN,
                    format!("{}%", t.percent()),
                    C_CYAN,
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
                (head, C_EMERALD, "100%".to_owned(), C_EMERALD, 1.0, sub)
            } else if t.finished && !t.success {
                let err_msg = t
                    .error
                    .as_deref()
                    .unwrap_or(tr("Trasferimento non riuscito"));
                (
                    format!("✕ {err_msg}"),
                    C_ROSE,
                    "ERR".to_owned(),
                    C_ROSE,
                    1.0,
                    tr("Riprova o controlla i permessi della cartella").to_owned(),
                )
            } else if let Some(ref toast) = t.toast_text {
                (
                    toast.clone(),
                    C_CYAN,
                    String::new(),
                    C_CYAN,
                    0.0,
                    tr("Ag-Sync pronto · SHA-256 + backup automatico").to_owned(),
                )
            } else {
                (
                    tr("Pronto per invio o download Ag-Sync").to_owned(),
                    C_TEXT_PRIMARY,
                    String::new(),
                    C_CYAN,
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
                        C_GRAD_CYAN,
                        C_GRAD_BLUE,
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
            self.fill_and_stroke_rounded(fl.path_pill_rect, 5.0, C_INSET_BG, C_INSET_BORDER, 1.0);
            let path_display = if vm.remote_dir.current_path.is_empty() {
                tr("Radici Host")
            } else {
                vm.remote_dir.current_path.as_str()
            };
            self.draw_text(
                path_display,
                &self.formats.small_left,
                DipRect::new(
                    fl.path_pill_rect.x + 6.0,
                    fl.path_pill_rect.y,
                    fl.path_pill_rect.w - 12.0,
                    fl.path_pill_rect.h,
                ),
                C_TEXT_SECONDARY,
            );

            // Remote directory list container
            self.fill_and_stroke_rounded(fl.list_box_rect, 8.0, C_INSET_BG, C_INSET_BORDER, 1.0);

            if vm.remote_dir.loading {
                self.draw_text(
                    tr("Caricamento cartella remota..."),
                    &self.formats.stats,
                    fl.list_box_rect,
                    C_CYAN,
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
                    C_ROSE,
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
                // - Files: entire row is a single 1-click download button (`PullRemoteEntry`) with cyan hover highlight.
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
                        let is_dir_hot = abs_u16.is_some_and(|i| {
                            hovered == Some(OverlayAction::BrowseOpenEntry(i))
                                || pressed == Some(OverlayAction::BrowseOpenEntry(i))
                        });
                        self.fill_and_stroke_rounded(
                            row_rect,
                            5.0,
                            if is_dir_hot { C_PILL_HOVER } else { C_PILL_BG },
                            if is_dir_hot {
                                C_PILL_ACTIVE_BORDER
                            } else {
                                C_TRANSPARENT
                            },
                            if is_dir_hot { 1.0 } else { 0.0 },
                        );
                        self.draw_text(
                            "DIR",
                            &self.formats.small_left,
                            DipRect::new(row_rect.x + 7.0, row_rect.y, 26.0, row_rect.h),
                            C_CYAN,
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
                        let is_pull_hot = abs_u16.is_some_and(|i| {
                            hovered == Some(OverlayAction::PullRemoteEntry(i))
                                || pressed == Some(OverlayAction::PullRemoteEntry(i))
                        });
                        self.fill_and_stroke_rounded(
                            pull_rect,
                            5.0,
                            if is_pull_hot {
                                C_PILL_ACTIVE_HOVER
                            } else {
                                C_PILL_ACTIVE_BG
                            },
                            if is_pull_hot {
                                C_PILL_ACTIVE_BORDER
                            } else {
                                C_INSET_BORDER
                            },
                            1.0,
                        );
                        self.draw_text("↓", &self.formats.pill, pull_rect, C_CYAN);
                    } else {
                        let full_row_rect = DipRect::new(row_inner_x, ry, row_inner_w, fl.row_height);
                        let is_file_hot = abs_u16.is_some_and(|i| {
                            hovered == Some(OverlayAction::PullRemoteEntry(i))
                                || pressed == Some(OverlayAction::PullRemoteEntry(i))
                        });
                        self.fill_and_stroke_rounded(
                            full_row_rect,
                            5.0,
                            if is_file_hot {
                                C_PILL_ACTIVE_BG
                            } else {
                                C_PILL_BG
                            },
                            if is_file_hot {
                                C_PILL_ACTIVE_BORDER
                            } else {
                                C_TRANSPARENT
                            },
                            if is_file_hot { 1.0 } else { 0.0 },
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
                            if is_file_hot { C_CYAN } else { C_TEXT_MUTED },
                        );
                        let pull_badge = DipRect::new(pull_x, ry + 1.0, pull_btn_w - 1.0, fl.row_height - 2.0);
                        self.fill_and_stroke_rounded(
                            pull_badge,
                            4.5,
                            if is_file_hot {
                                C_PILL_ACTIVE_HOVER
                            } else {
                                C_PILL_ACTIVE_BG
                            },
                            if is_file_hot { C_CYAN } else { C_INSET_BORDER },
                            1.0,
                        );
                        self.draw_text("↓", &self.formats.pill, pull_badge, C_CYAN);
                    }
                }
            }

            // Paint all interactive buttons from `layout.hits`
            for region in &layout.hits {
                let is_hover = hovered == Some(region.action);
                let is_press = pressed == Some(region.action);
                let hot = is_hover || is_press;
                match region.action {
                    OverlayAction::BackToMainView => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            6.0,
                            if hot { C_PILL_HOVER } else { C_PILL_BG },
                            C_INSET_BORDER,
                            1.0,
                        );
                        self.draw_text(
                            tr("← Indietro"),
                            &self.formats.pill,
                            region.rect,
                            C_TEXT_PRIMARY,
                        );
                    }
                    OverlayAction::CloseMenu => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            6.0,
                            if hot { C_PILL_HOVER } else { C_PILL_BG },
                            C_INSET_BORDER,
                            1.0,
                        );
                        self.draw_text("×", &self.formats.pill, region.rect, C_TEXT_PRIMARY);
                    }
                    OverlayAction::SendFiles => {
                        self.fill_cyan_blue_gradient_pill(region.rect, 7.0, hot);
                        self.draw_text(tr("Invia File →"), &self.formats.pill, region.rect, C_WHITE);
                    }
                    OverlayAction::SendFolder => {
                        self.fill_cyan_blue_gradient_pill(region.rect, 7.0, hot);
                        self.draw_text(
                            tr("Invia Progetto →"),
                            &self.formats.pill,
                            region.rect,
                            C_WHITE,
                        );
                    }
                    OverlayAction::ToggleSmartExclude => {
                        let bg = if hot { C_PILL_HOVER } else { C_PILL_BG };
                        self.fill_and_stroke_rounded(region.rect, 6.0, bg, C_INSET_BORDER, 1.0);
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
                                C_EMERALD
                            } else {
                                C_AMBER
                            },
                        );
                    }
                    OverlayAction::CancelTransfer => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            6.0,
                            if hot { C_ROSE_HOVER } else { C_ROSE_BG },
                            C_ROSE_BORDER,
                            1.0,
                        );
                        self.draw_text(tr("Annulla"), &self.formats.pill, region.rect, C_ROSE);
                    }
                    OverlayAction::OpenReceivedFolder => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            6.0,
                            if hot { C_PILL_HOVER } else { C_PILL_BG },
                            C_INSET_BORDER,
                            1.0,
                        );
                        let lbl = if vm.transfer.active {
                            tr("Apri Ricevuti")
                        } else {
                            tr("Apri Cartella Ricevuti")
                        };
                        self.draw_text(lbl, &self.formats.pill, region.rect, C_TEXT_PRIMARY);
                    }
                    OverlayAction::BrowseRemoteRoot => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            5.0,
                            if hot { C_PILL_HOVER } else { C_PILL_BG },
                            C_INSET_BORDER,
                            1.0,
                        );
                        self.draw_text(
                            tr("Radici / Aggiorna"),
                            &self.formats.pill,
                            region.rect,
                            C_CYAN,
                        );
                    }
                    OverlayAction::BrowseRemoteParent => {
                        let enabled = vm.remote_dir.parent_path.is_some()
                            || !vm.remote_dir.current_path.is_empty();
                        self.fill_and_stroke_rounded(
                            region.rect,
                            5.0,
                            if hot && enabled {
                                C_PILL_HOVER
                            } else {
                                C_PILL_BG
                            },
                            C_INSET_BORDER,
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
                        self.fill_and_stroke_rounded(
                            region.rect,
                            5.0,
                            if hot && can_up {
                                C_PILL_HOVER
                            } else {
                                C_PILL_BG
                            },
                            C_INSET_BORDER,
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
                        self.fill_and_stroke_rounded(
                            region.rect,
                            5.0,
                            if hot && can_down {
                                C_PILL_HOVER
                            } else {
                                C_PILL_BG
                            },
                            C_INSET_BORDER,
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
            hovered: Option<OverlayAction>,
            pressed: Option<OverlayAction>,
        ) {
            let cl = layout.clipboard_layout;
            let card = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
            self.draw_glass_panel_card(card, 13.0);

            // Title centered between Back and Svuota/Close buttons
            self.draw_text(
                tr("Cronologia Appunti"),
                &self.formats.title_center,
                DipRect::new(94.0, 10.0, 168.0, 24.0),
                C_TEXT_PRIMARY,
            );

            // Subtitle row: active toast (when triggered) or `Cronologia Appunti (ultimi 20)` + count/range
            if let Some(toast) = vm.transfer.active_toast() {
                let is_ok = toast.starts_with('✓')
                    || toast == tr("Appunto inviato al PC")
                    || toast == tr("Link aperto sul PC")
                    || toast == tr("Cronologia appunti svuotata");
                let (bg, border, fg) = if is_ok {
                    (C_TOAST_OK_BG, C_TOAST_OK_BORDER, C_EMERALD)
                } else {
                    (C_INSET_BG, C_PANEL_BORDER, C_CYAN)
                };
                self.fill_and_stroke_rounded(cl.subtitle_rect, 6.0, bg, border, 1.0);
                self.draw_text(
                    toast,
                    &self.formats.small_left,
                    DipRect::new(
                        cl.subtitle_rect.x + 8.0,
                        cl.subtitle_rect.y,
                        cl.subtitle_rect.w - 16.0,
                        cl.subtitle_rect.h,
                    ),
                    fg,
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
            self.fill_and_stroke_rounded(cl.list_box_rect, 8.0, C_INSET_BG, C_INSET_BORDER, 1.0);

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
                    let is_clip_hot = hovered == Some(OverlayAction::SendHistoryClip(item.id))
                        || pressed == Some(OverlayAction::SendHistoryClip(item.id));
                    self.fill_and_stroke_rounded(
                        row_rect,
                        6.0,
                        if is_clip_hot {
                            C_PILL_ACTIVE_BG
                        } else {
                            C_PILL_BG
                        },
                        if is_clip_hot {
                            C_PILL_ACTIVE_BORDER
                        } else {
                            C_INSET_BORDER
                        },
                        1.0,
                    );

                    // Origin badge (`← Host` / `→ Tu`)
                    let (origin_txt, origin_color) = if item.from_remote {
                        ("← Host", C_CYAN)
                    } else {
                        (tr("→ Tu"), C_EMERALD)
                    };
                    self.draw_text(
                        origin_txt,
                        &self.formats.small_left,
                        DipRect::new(row_rect.x + 7.0, row_rect.y, 44.0, row_rect.h),
                        origin_color,
                    );
                    self.draw_text(
                        &item.preview,
                        &self.formats.row_label,
                        DipRect::new(
                            row_rect.x + 54.0,
                            row_rect.y,
                            (row_rect.w - 62.0).max(20.0),
                            row_rect.h,
                        ),
                        C_TEXT_PRIMARY,
                    );

                    if can_open_url {
                        let open_rect = DipRect::new(open_x, ry, open_btn_w, cl.row_height);
                        let is_open_hot = hovered == Some(OverlayAction::OpenHistoryUrl(item.id))
                            || pressed == Some(OverlayAction::OpenHistoryUrl(item.id));
                        self.fill_and_stroke_rounded(
                            open_rect,
                            6.0,
                            if is_open_hot {
                                C_PILL_ACTIVE_HOVER
                            } else {
                                C_PILL_ACTIVE_BG
                            },
                            if is_open_hot {
                                C_CYAN
                            } else {
                                C_PILL_ACTIVE_BORDER
                            },
                            1.0,
                        );
                        self.draw_text(tr("Apri"), &self.formats.pill, open_rect, C_CYAN);
                    }
                }
            }

            // Paint header & scroll buttons from `layout.hits`
            for region in &layout.hits {
                let hot = hovered == Some(region.action) || pressed == Some(region.action);
                match region.action {
                    OverlayAction::BackToMainView => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            6.0,
                            if hot { C_PILL_HOVER } else { C_PILL_BG },
                            C_INSET_BORDER,
                            1.0,
                        );
                        self.draw_text(
                            tr("← Indietro"),
                            &self.formats.pill,
                            region.rect,
                            C_TEXT_PRIMARY,
                        );
                    }
                    OverlayAction::ClearClipboardHistory => {
                        let has_items = !vm.clipboard_history.entries.is_empty();
                        self.fill_and_stroke_rounded(
                            region.rect,
                            6.0,
                            if hot && has_items {
                                C_ROSE_BG
                            } else {
                                C_PILL_BG
                            },
                            if hot && has_items {
                                C_ROSE_BORDER
                            } else {
                                C_INSET_BORDER
                            },
                            1.0,
                        );
                        self.draw_text(
                            tr("Svuota"),
                            &self.formats.pill,
                            region.rect,
                            if has_items {
                                if hot {
                                    C_ROSE
                                } else {
                                    C_TEXT_SECONDARY
                                }
                            } else {
                                C_TEXT_MUTED
                            },
                        );
                    }
                    OverlayAction::CloseMenu => {
                        self.fill_and_stroke_rounded(
                            region.rect,
                            6.0,
                            if hot { C_PILL_HOVER } else { C_PILL_BG },
                            C_INSET_BORDER,
                            1.0,
                        );
                        self.draw_text("×", &self.formats.pill, region.rect, C_TEXT_PRIMARY);
                    }
                    OverlayAction::ClipboardScrollUp => {
                        let can_up = vm.clipboard_history.clamped_scroll() > 0;
                        self.fill_and_stroke_rounded(
                            region.rect,
                            5.0,
                            if hot && can_up {
                                C_PILL_HOVER
                            } else {
                                C_PILL_BG
                            },
                            C_INSET_BORDER,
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
                        self.fill_and_stroke_rounded(
                            region.rect,
                            5.0,
                            if hot && can_down {
                                C_PILL_HOVER
                            } else {
                                C_PILL_BG
                            },
                            C_INSET_BORDER,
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
            anchor_pt: POINT,
            vm: &OverlayRenderVm,
            layout: &OverlayLayout,
            hovered: Option<OverlayAction>,
            pressed: Option<OverlayAction>,
        ) -> bool {
            let scale = (self.dpi as f32) / 96.0;
            let px_w = (layout.width_dip * scale).ceil().max(1.0) as i32;
            let px_h = (layout.height_dip * scale).ceil().max(1.0) as i32;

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
                self.rt.Clear(Some(&C_TRANSPARENT));

                if let Some((attempt, max_attempts)) = vm.reconnecting {
                    self.paint_reconnecting_banner(attempt, max_attempts, layout, hovered, pressed);
                } else if !vm.menu_open {
                    self.paint_collapsed(vm, layout, hovered, pressed);
                } else {
                    match vm.view {
                        OverlayView::Main => self.paint_main_view(vm, layout, hovered, pressed),
                        OverlayView::Files => self.paint_files_view(vm, layout, hovered, pressed),
                        OverlayView::Clipboard => {
                            self.paint_clipboard_view(vm, layout, hovered, pressed)
                        }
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

            let ok = if painted {
                let pt_src = POINT { x: 0, y: 0 };
                let size = SIZE {
                    cx: px_w,
                    cy: px_h,
                };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                UpdateLayeredWindow(
                    popup_hwnd,
                    screen_dc,
                    Some(&anchor_pt),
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
            hovered: bool,
        ) {
            if active {
                self.fill_cyan_blue_gradient_pill(rect, 6.5, hovered);
                self.draw_text(label, &self.formats.pill, rect, C_WHITE);
                return;
            }
            let (bg, border, text_color) = if hovered {
                (C_PILL_HOVER, C_GLASS_BORDER_HOVER, C_TEXT_PRIMARY)
            } else {
                (C_PILL_BG, C_INSET_BORDER, C_TEXT_SECONDARY)
            };
            self.fill_and_stroke_rounded(rect, 6.5, bg, border, 1.0);
            self.draw_text(label, &self.formats.pill, rect, text_color);
        }

        unsafe fn draw_toggle_row(
            &self,
            rect: DipRect,
            label: &str,
            state_text: &str,
            is_on: bool,
            hovered: bool,
        ) {
            let bg = if hovered { C_PILL_HOVER } else { C_PILL_BG };
            let border = if is_on {
                rgba(0x00, 0xD4, 0xFF, 0.42)
            } else if hovered {
                C_GLASS_BORDER_HOVER
            } else {
                C_INSET_BORDER
            };
            self.fill_and_stroke_rounded(rect, 6.5, bg, border, 1.0);
            if is_on {
                // Luminous cyan->blue vertical accent bar on active toggles
                let bar = DipRect::new(rect.x + 2.0, rect.y + 4.0, 2.5, (rect.h - 8.0).max(4.0));
                if let Ok(grad) = self.make_linear_gradient(
                    D2D_POINT_2F { x: bar.x, y: bar.y },
                    D2D_POINT_2F {
                        x: bar.x,
                        y: bar.y + bar.h,
                    },
                    C_GRAD_CYAN,
                    C_GRAD_BLUE,
                ) {
                    self.rt.FillRoundedRectangle(&to_rounded(bar, 1.25), &grad);
                }
            }
            self.draw_text(
                label,
                &self.formats.row_label,
                DipRect::new(rect.x + 9.0, rect.y, rect.w - 73.0, rect.h),
                C_TEXT_PRIMARY,
            );
            self.draw_text(
                state_text,
                &self.formats.row_value,
                DipRect::new(rect.x + rect.w - 70.0, rect.y, 62.0, rect.h),
                if is_on { C_CYAN } else { C_TEXT_SECONDARY },
            );
        }
    }

    const C_GLASS_BORDER_HOVER: D2D1_COLOR_F = rgba(0x2E, 0x4A, 0x75, 1.0);

    struct OverlayPopupState {
        owner_hwnd: HWND,
        action_msg: u32,
        dpi: u32,
        renderer: OverlayD2dRenderer,
        vm: OverlayRenderVm,
        layout: OverlayLayout,
        hovered: Option<OverlayAction>,
        pressed: Option<OverlayAction>,
        tracking_mouse: bool,
        last_anchor: POINT,
        visible: bool,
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
                let need_track = with_overlay_mut(hwnd, |st| {
                    let scale = (st.dpi as f32) / 96.0;
                    let hit = hit_test_overlay(&st.layout.hits, px / scale, py / scale);
                    if hit != st.hovered {
                        st.hovered = hit;
                        unsafe {
                            let _ = st.renderer.paint_and_commit(
                                hwnd,
                                st.last_anchor,
                                &st.vm,
                                &st.layout,
                                st.hovered,
                                st.pressed,
                            );
                        }
                    }
                    let should_arm = !st.tracking_mouse;
                    st.tracking_mouse = true;
                    should_arm
                })
                .unwrap_or(false);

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
                let _ = with_overlay_mut(hwnd, |st| {
                    st.tracking_mouse = false;
                    if st.hovered.is_some() || st.pressed.is_some() {
                        st.hovered = None;
                        st.pressed = None;
                        unsafe {
                            let _ = st.renderer.paint_and_commit(
                                hwnd,
                                st.last_anchor,
                                &st.vm,
                                &st.layout,
                                st.hovered,
                                st.pressed,
                            );
                        }
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (px, py) = extract_lparam_xy(lparam);
                let _ = unsafe { SetCapture(hwnd) };
                let _ = with_overlay_mut(hwnd, |st| {
                    let scale = (st.dpi as f32) / 96.0;
                    let hit = hit_test_overlay(&st.layout.hits, px / scale, py / scale);
                    st.pressed = hit;
                    st.hovered = hit;
                    unsafe {
                        let _ = st.renderer.paint_and_commit(
                            hwnd,
                            st.last_anchor,
                            &st.vm,
                            &st.layout,
                            st.hovered,
                            st.pressed,
                        );
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (px, py) = extract_lparam_xy(lparam);
                let _ = unsafe { ReleaseCapture() };
                let dispatch = with_overlay_mut(hwnd, |st| {
                    let scale = (st.dpi as f32) / 96.0;
                    let hit = hit_test_overlay(&st.layout.hits, px / scale, py / scale);
                    let trigger = if hit.is_some() && hit == st.pressed {
                        hit
                    } else {
                        None
                    };
                    st.pressed = None;
                    st.hovered = hit;
                    unsafe {
                        let _ = st.renderer.paint_and_commit(
                            hwnd,
                            st.last_anchor,
                            &st.vm,
                            &st.layout,
                            st.hovered,
                            st.pressed,
                        );
                    }
                    trigger.map(|action| (st.owner_hwnd, st.action_msg, action))
                })
                .flatten();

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
            let state_ptr = Box::into_raw(Box::new(RefCell::new(OverlayPopupState {
                owner_hwnd,
                action_msg,
                dpi,
                renderer,
                vm: initial_vm,
                layout,
                hovered: None,
                pressed: None,
                tracking_mouse: false,
                last_anchor: POINT { x: 0, y: 0 },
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

        fn compute_anchor(&self, dpi: u32) -> POINT {
            let margin_px = ((OVERLAY_MARGIN_DIP * (dpi as f32)) / 96.0).round() as i32;
            let mut pt = POINT {
                x: margin_px,
                y: margin_px,
            };
            let _ = unsafe { ClientToScreen(self.owner_hwnd, &mut pt) };
            pt
        }

        /// Returns `true` when the overlay popup is visible and `(screen_x, screen_y)` lies
        /// inside its screen bounding box (used to route `WM_MOUSEWHEEL` from the focused viewer
        /// window to the remote file browser without leaking scroll events to the remote host).
        pub fn contains_screen_point(&self, screen_x: i32, screen_y: i32) -> bool {
            if self.hwnd.is_invalid() || !unsafe { IsWindowVisible(self.hwnd).as_bool() } {
                return false;
            }
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_err() {
                return false;
            }
            screen_x >= rc.left
                && screen_x < rc.right
                && screen_y >= rc.top
                && screen_y < rc.bottom
        }

        /// Repositions the overlay cleanly without repainting Direct2D (fast path on `WM_MOVE`).
        pub fn reposition(&self) {
            let owner_hidden = unsafe {
                IsIconic(self.owner_hwnd).as_bool() || !IsWindowVisible(self.owner_hwnd).as_bool()
            };
            let dpi = unsafe { GetDpiForWindow(self.owner_hwnd) }.clamp(96, 384);
            let anchor = self.compute_anchor(dpi);
            let should_show = with_overlay_mut(self.hwnd, |st| {
                st.last_anchor = anchor;
                let want_visible = !owner_hidden
                    && (st.vm.reconnecting.is_some()
                        || st.vm.menu_open
                        || st.vm.show_button
                        || st.vm.transfer.active
                        || st.vm.transfer.active_toast().is_some());
                let prev = st.visible;
                st.visible = want_visible;
                (want_visible, prev)
            });

            if let Some((want_visible, was_visible)) = should_show {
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
                        anchor.x,
                        anchor.y,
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
        /// syncs visibility & screen anchor position.
        pub fn update(&mut self, vm: OverlayRenderVm) {
            self.sync_position_and_render(Some(vm));
        }

        fn sync_position_and_render(&mut self, new_vm: Option<OverlayRenderVm>) {
            let owner_hidden = unsafe {
                IsIconic(self.owner_hwnd).as_bool() || !IsWindowVisible(self.owner_hwnd).as_bool()
            };
            let dpi = unsafe { GetDpiForWindow(self.owner_hwnd) }.clamp(96, 384);
            let anchor = self.compute_anchor(dpi);

            let visibility_action = with_overlay_mut(self.hwnd, |st| {
                let mut needs_repaint = new_vm.is_none();
                if dpi != st.dpi {
                    st.dpi = dpi;
                    st.renderer.set_dpi(dpi);
                    needs_repaint = true;
                }
                if let Some(vm) = new_vm {
                    // Skip repainting the collapsed toolbar on periodic stats ticks when nothing
                    // visible changed (0% CPU/GPU overhead during streaming!), while always
                    // repainting when menu/view/toast changes or an active transfer ticks.
                    let prev_toast = st.vm.transfer.active_toast();
                    let next_toast = vm.transfer.active_toast();
                    let prev_ok = st.vm.transfer.finished && st.vm.transfer.success;
                    let next_ok = vm.transfer.finished && vm.transfer.success;
                    let menu_or_view_changed = vm.menu_open != st.vm.menu_open
                        || vm.view != st.vm.view
                        || vm.show_button != st.vm.show_button
                        || vm.laser_mode_enabled != st.vm.laser_mode_enabled
                        || vm.reconnecting != st.vm.reconnecting
                        || vm.transfer.active != st.vm.transfer.active
                        || prev_toast != next_toast
                        || (next_toast.is_some() && prev_ok != next_ok);
                    let collapsed_transfer_tick = !vm.menu_open
                        && vm.transfer.active
                        && vm.transfer != st.vm.transfer;
                    if menu_or_view_changed || vm.menu_open || collapsed_transfer_tick {
                        if menu_or_view_changed {
                            st.hovered = None;
                            st.pressed = None;
                        }
                        if vm != st.vm || menu_or_view_changed {
                            st.vm = vm;
                            st.layout = compute_overlay_layout(&st.vm);
                            needs_repaint = true;
                        }
                    } else {
                        st.vm = vm;
                    }
                }
                st.last_anchor = anchor;

                let want_visible = !owner_hidden
                    && (st.vm.reconnecting.is_some()
                        || st.vm.menu_open
                        || st.vm.show_button
                        || st.vm.transfer.active
                        || st.vm.transfer.active_toast().is_some());
                if !want_visible {
                    let was_visible = st.visible;
                    st.visible = false;
                    return (false, was_visible);
                }

                if needs_repaint || !st.visible {
                    unsafe {
                        let _ = st.renderer.paint_and_commit(
                            self.hwnd,
                            anchor,
                            &st.vm,
                            &st.layout,
                            st.hovered,
                            st.pressed,
                        );
                    }
                }
                let was_visible = st.visible;
                st.visible = true;
                (true, was_visible)
            });

            if let Some((want_visible, was_visible)) = visibility_action {
                if !want_visible {
                    if was_visible {
                        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
                    }
                } else {
                    let _ = unsafe {
                        SetWindowPos(
                            self.hwnd,
                            HWND::default(),
                            anchor.x,
                            anchor.y,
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
        (0x00, 0xD4, 0xFF), // 0: Electric Cyan
        (0xFF, 0x4D, 0x6D), // 1: Coral Rose
        (0x34, 0xD3, 0x99), // 2: Emerald
        (0xFB, 0xBF, 0x24), // 3: Amber Gold
        (0xA8, 0x55, 0xF7), // 4: Vivid Violet
        (0x38, 0xBD, 0xF8), // 5: Sky Blue
        (0xA3, 0xE6, 0x35), // 6: Acid Lime
        (0xF4, 0x72, 0xB6), // 7: Neon Pink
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
    fn overlay_layout_produces_compact_badge_and_complete_menu_hit_regions() {
        let collapsed = compute_overlay_layout(&sample_vm(false, 2));
        assert_eq!(collapsed.width_dip, BADGE_IDLE_TOTAL_WIDTH_DIP);
        assert_eq!(collapsed.width_dip, 102.0);
        assert_eq!(collapsed.height_dip, BADGE_SIZE_DIP);
        assert_all_hit_regions_in_bounds_and_non_overlapping(&collapsed);
        assert_eq!(
            hit_test_overlay(&collapsed.hits, 17.0, 17.0),
            Some(OverlayAction::ToggleMenu)
        );
        // 6 DIP transparent gap between `V` (0..34) and `⇄ File` (40..102).
        assert_eq!(hit_test_overlay(&collapsed.hits, 37.0, 17.0), None);
        assert_eq!(
            hit_test_overlay(&collapsed.hits, 70.0, 17.0),
            Some(OverlayAction::OpenFilesView)
        );
        assert_eq!(hit_test_overlay(&collapsed.hits, 110.0, 17.0), None);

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
                .push_text(&text, i % 2 == 0, 1_700_000_000 + i)
                .expect("push history entry");
            ids.push((id, text));
        }

        let items: Vec<OverlayClipboardItem> = hist
            .entries()
            .iter()
            .map(OverlayClipboardItem::from_entry)
            .collect();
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
}
