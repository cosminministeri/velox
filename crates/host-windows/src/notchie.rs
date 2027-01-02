//! Native Direct2D Aether Glass "Notchie" Dynamic Island & File Shelf floating overlay.
//!
//! - Top-center pill (`236 × 32 DIP`, full capsule, `y = 6 DIP` from top of primary monitor) that
//!   expands smoothly (`150 ms` cubic ease-out) into a `388 × 164 DIP` (`radius = 22 DIP`)
//!   multi-tab Aether Glass island with **Musica**, **File Shelf** (UIPI-safe Drag & Drop up to 8
//!   validated files), and **Telefono** quick controls.
//! - Anti-aliased premultiplied rendering via `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW |
//!   WS_EX_NOACTIVATE` + `UpdateLayeredWindow(ULW_ALPHA, AC_SRC_ALPHA)` over a top-down 32bpp
//!   premultiplied BGRA DIB (`D2D1_ALPHA_MODE_PREMULTIPLIED` +
//!   `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`).
//! - **100% Quiet-When-Idle (`0%` CPU at rest):** dedicated Win32 GUI thread blocks in
//!   `GetMessageW`; `SetTimer` runs ONLY during the `150 ms` hover / expand-collapse animation
//!   and is immediately stopped via `KillTimer` upon settle, hide, or destroy. Local `HH:MM` clock
//!   is sampled exclusively during explicit redraws (snapshot updates, hover, click, drop, DPI
//!   changes) with zero per-second background polling.
//! - **100% Light + Dark Mode & IT/EN bilingual** using `NotchieSnapshot::{is_light, accent_rgb,
//!   is_english}`.

use std::path::PathBuf;
use std::sync::Arc;

/// Snapshot of host, media, phone, and theme state displayed by Notchie.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotchieSnapshot {
    pub is_light: bool,
    pub accent_rgb: u32,
    pub peer_name: Option<String>,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub unread_notifications: usize,
    pub recent_notifications: Vec<(String, String)>,
    pub recent_notification_pkgs: Vec<String>,
    pub icon_cache_dir: Option<PathBuf>,
    pub call_ringing: bool,
    pub caller_label: Option<String>,
    pub now_playing_title: Option<String>,
    pub now_playing_artist: Option<String>,
    pub is_playing: bool,
    pub volume_pct: u8,
    pub muted: bool,
    pub dnd_enabled: bool,
    pub torch_on: bool,
    pub ringing: bool,
    pub is_english: bool,
}

/// Interactive actions emitted by Notchie back to the Velox host/tray controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotchieAction {
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    ToggleMute,
    PhoneRingToggle,
    PhoneDndToggle,
    PhoneTorchToggle,
    PhoneCallAnswer,
    PhoneCallReject,
    ShelfSendFiles(Vec<PathBuf>),
    ShelfKvmFlick(Vec<PathBuf>),
    ShelfQrShareFile(PathBuf),
    OpenDashboard,
}

/// Active tab inside the expanded Notchie island.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotchieTab {
    #[default]
    Music,
    FileShelf,
    Phone,
}

/// Logical DIP layout metrics shared between renderer, hit-testing, and unit tests.
pub const NOTCHIE_PILL_W: f32 = 236.0;
pub const NOTCHIE_PILL_H: f32 = 32.0;
pub const NOTCHIE_EXPANDED_W: f32 = 388.0;
pub const NOTCHIE_EXPANDED_H: f32 = 164.0;
/// Visual top offset of the glass island from the top edge of the primary monitor (DIP).
pub const NOTCHIE_TOP_MARGIN_DIP: f32 = 6.0;
/// Symmetric outer transparent margin in DIPs around all 4 sides of the layered surface.
/// Matches `NOTCHIE_TOP_MARGIN_DIP` so the window top lands at `y = 0` while the visible pill
/// starts cleanly at `y = 6 DIP`. Every pixel outside the exact rounded pill/card border keeps
/// `alpha == 0` (no outer drop-shadow halo) so clicks right beneath/beside Notchie pass natively
/// through `WS_EX_LAYERED` (`ULW_ALPHA`) to underlying windows on other threads.
pub const SHADOW_PAD_DIP: f32 = 6.0;
/// Duration of Notchie hover and expand/collapse cubic ease-out transitions in milliseconds.
pub const NOTCHIE_ANIM_DURATION_MS: f32 = 150.0;
/// Maximum number of validated file paths held in the File Shelf simultaneously.
pub const MAX_SHELF_FILES: usize = 8;

const PILL_CORNER_RADIUS_DIP: f32 = 16.0;
const EXPANDED_CORNER_RADIUS_DIP: f32 = 22.0;
const ANIM_SETTLE_EPSILON: f32 = 1e-4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchieRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NotchieRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}

// --- Expanded top bar (`y = 10..36`, strictly inside `0..388`) ---
pub const RECT_TAB_MUSIC: NotchieRect = NotchieRect::new(12.0, 10.0, 90.0, 26.0);
pub const RECT_TAB_SHELF: NotchieRect = NotchieRect::new(108.0, 10.0, 104.0, 26.0);
pub const RECT_TAB_PHONE: NotchieRect = NotchieRect::new(218.0, 10.0, 94.0, 26.0);
pub const RECT_OPEN_DASHBOARD: NotchieRect = NotchieRect::new(322.0, 10.0, 26.0, 26.0);
pub const RECT_COLLAPSE: NotchieRect = NotchieRect::new(352.0, 10.0, 24.0, 26.0);

// --- Shared content well (`y = 50..106`) ---
pub const RECT_CONTENT_WELL: NotchieRect = NotchieRect::new(14.0, 50.0, 360.0, 56.0);

// --- Tab 0: Musica (`y = 114..148`) ---
pub const RECT_MUSIC_ALBUM: NotchieRect = NotchieRect::new(14.0, 52.0, 44.0, 44.0);
pub const RECT_MUSIC_WAVEFORM: NotchieRect = NotchieRect::new(322.0, 56.0, 50.0, 36.0);
pub const RECT_MUSIC_PREV: NotchieRect = NotchieRect::new(14.0, 114.0, 52.0, 34.0);
pub const RECT_MUSIC_PLAY_PAUSE: NotchieRect = NotchieRect::new(74.0, 114.0, 64.0, 34.0);
pub const RECT_MUSIC_NEXT: NotchieRect = NotchieRect::new(146.0, 114.0, 52.0, 34.0);
pub const RECT_MUSIC_MUTE: NotchieRect = NotchieRect::new(208.0, 114.0, 78.0, 34.0);
pub const RECT_MUSIC_VOL_PILL: NotchieRect = NotchieRect::new(294.0, 114.0, 80.0, 34.0);

// --- Tab 1: File Shelf (`y = 114..148`) ---
pub const RECT_SHELF_SEND: NotchieRect = NotchieRect::new(14.0, 114.0, 94.0, 34.0);
pub const RECT_SHELF_KVM_FLICK: NotchieRect = NotchieRect::new(114.0, 114.0, 110.0, 34.0);
pub const RECT_SHELF_QR: NotchieRect = NotchieRect::new(230.0, 114.0, 62.0, 34.0);
pub const RECT_SHELF_CLEAR: NotchieRect = NotchieRect::new(298.0, 114.0, 76.0, 34.0);

// --- Tab 2: Telefono (`y = 114..148`) ---
pub const RECT_PHONE_RING: NotchieRect = NotchieRect::new(14.0, 114.0, 114.0, 34.0);
pub const RECT_PHONE_DND: NotchieRect = NotchieRect::new(136.0, 114.0, 116.0, 34.0);
pub const RECT_PHONE_TORCH: NotchieRect = NotchieRect::new(260.0, 114.0, 114.0, 34.0);
pub const RECT_PHONE_CALL_ANSWER: NotchieRect = NotchieRect::new(14.0, 114.0, 174.0, 34.0);
pub const RECT_PHONE_CALL_REJECT: NotchieRect = NotchieRect::new(200.0, 114.0, 174.0, 34.0);

/// Interactive hit target inside Notchie's visible glass surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotchieHit {
    None,
    ExpandPill,
    Collapse,
    SelectTab(NotchieTab),
    OpenDashboard,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    ToggleMute,
    ShelfSend,
    ShelfKvmFlick,
    ShelfQr,
    ShelfClear,
    PhoneRing,
    PhoneDnd,
    PhoneTorch,
    PhoneCallAnswer,
    PhoneCallReject,
}

impl NotchieHit {
    pub fn is_interactive(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Cubic ease-out curve (`0.0..=1.0` -> `0.0..=1.0`).
pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Linear interpolation between `a` and `b` using `t` clamped to `0.0..=1.0`.
pub fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    a + (b - a) * u
}

/// Computes WCAG 2.1 relative luminance (`0.0..=1.0`) for an sRGB triple `(r, g, b)`.
pub fn wcag_relative_luminance(rgb: (u8, u8, u8)) -> f64 {
    fn channel_to_linear(c: u8) -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel_to_linear(rgb.0)
        + 0.7152 * channel_to_linear(rgb.1)
        + 0.0722 * channel_to_linear(rgb.2)
}

/// Computes the WCAG 2.1 contrast ratio (`1.0..=21.0`) between two sRGB colors.
pub fn wcag_contrast_ratio(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
    let la = wcag_relative_luminance(a);
    let lb = wcag_relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Minimum contrast vs `#FFFFFF` enforced for Light Mode accents (`>= 4.6:1` vs `#FFFFFF`
/// guarantees `>= 4.5:1` WCAG AA even against Notchie's `#FCFDFF` Light glass surface).
const LIGHT_ACCENT_MIN_CONTRAST_VS_WHITE: f64 = 4.6;

/// Extracts `(r, g, b)` bytes from `accent_rgb`, falling back to Velox Aether Sky when `0`.
///
/// In Light Mode (`is_light == true`), guarantees WCAG AA legibility (`>= 4.6:1` against `#FFFFFF`,
/// `>= 4.5:1` against `#FCFDFF`): maps all 6 known Velox Dark Mode pastel presets directly to
/// their high-contrast Light variants, and iteratively darkens any arbitrary low-contrast hex
/// until its contrast against `#FFFFFF` reaches `>= 4.6:1`.
pub fn resolve_accent_rgb(accent_rgb: u32, is_light: bool) -> (u8, u8, u8) {
    let masked = accent_rgb & 0x00FF_FFFF;
    if !is_light {
        return if masked == 0 {
            (0x6E, 0xB5, 0xFF)
        } else {
            (
                ((masked >> 16) & 0xFF) as u8,
                ((masked >> 8) & 0xFF) as u8,
                (masked & 0xFF) as u8,
            )
        };
    }

    if masked == 0 {
        return (0x0A, 0x66, 0xD6);
    }

    // Direct mapping for all 6 Velox Dark Mode accent presets -> WCAG AA Light Mode tokens.
    match masked {
        0x6E_B5_FF => return (0x0A, 0x66, 0xD6), // Sky
        0x81_8C_F8 => return (0x43, 0x38, 0xCA), // Indigo
        0x34_D3_99 => return (0x04, 0x78, 0x57), // Emerald
        0xFB_BF_24 => return (0xB4, 0x53, 0x09), // Amber
        0xFB_71_85 => return (0xBE, 0x12, 0x3C), // Rose
        0xA7_8B_FA => return (0x6D, 0x28, 0xD9), // Violet
        _ => {}
    }

    let raw = (
        ((masked >> 16) & 0xFF) as u8,
        ((masked >> 8) & 0xFF) as u8,
        (masked & 0xFF) as u8,
    );
    if wcag_contrast_ratio(raw, (0xFF, 0xFF, 0xFF)) >= LIGHT_ACCENT_MIN_CONTRAST_VS_WHITE {
        return raw;
    }

    let mut fr = f64::from(raw.0);
    let mut fg = f64::from(raw.1);
    let mut fb = f64::from(raw.2);
    for _ in 0..64 {
        fr *= 0.95;
        fg *= 0.95;
        fb *= 0.95;
        let cand = (
            fr.floor().clamp(0.0, 255.0) as u8,
            fg.floor().clamp(0.0, 255.0) as u8,
            fb.floor().clamp(0.0, 255.0) as u8,
        );
        if wcag_contrast_ratio(cand, (0xFF, 0xFF, 0xFF)) >= LIGHT_ACCENT_MIN_CONTRAST_VS_WHITE {
            return cand;
        }
    }
    (0x0A, 0x66, 0xD6)
}

/// Picks WCAG-compliant foreground ink (`#FFFFFF` in Light mode, `#101114` on bright Dark-mode
/// pastels or `#FFFFFF` on deep Dark-mode accents) for solid accent-filled pills.
pub fn resolve_accent_ink_rgb(accent_rgb: (u8, u8, u8), is_light: bool) -> (u8, u8, u8) {
    if is_light {
        (0xFF, 0xFF, 0xFF)
    } else if wcag_contrast_ratio(accent_rgb, (0x10, 0x11, 0x14))
        >= wcag_contrast_ratio(accent_rgb, (0xFF, 0xFF, 0xFF))
    {
        (0x10, 0x11, 0x14)
    } else {
        (0xFF, 0xFF, 0xFF)
    }
}

/// Fixed maximum backing DIB dimensions `(max_px_w, max_px_h)` for a given monitor `dpi`.
/// Allocated once per DPI at maximum expanded dimensions and reused across all 150ms animation
/// ticks so animations perform zero GDI `CreateDIBSection` / `DeleteObject` reallocations.
pub fn notchie_max_dib_size_px(dpi: u32) -> (i32, i32) {
    notchie_window_size_px(1.0, dpi)
}

/// Visible glass surface dimensions `(width, height)` in DIPs at animation factor `expand_t`.
pub fn notchie_surface_size_dip(expand_t: f32) -> (f32, f32) {
    let t = expand_t.clamp(0.0, 1.0);
    (
        lerp_f32(NOTCHIE_PILL_W, NOTCHIE_EXPANDED_W, t),
        lerp_f32(NOTCHIE_PILL_H, NOTCHIE_EXPANDED_H, t),
    )
}

/// Outer layered window dimensions `(width, height)` in DIPs including symmetric `SHADOW_PAD_DIP`.
pub fn notchie_window_size_dip(expand_t: f32) -> (f32, f32) {
    let (surf_w, surf_h) = notchie_surface_size_dip(expand_t);
    (
        surf_w + 2.0 * SHADOW_PAD_DIP,
        surf_h + 2.0 * SHADOW_PAD_DIP,
    )
}

/// Outer layered window dimensions `(px_w, px_h)` in physical pixels at monitor `dpi`.
pub fn notchie_window_size_px(expand_t: f32, dpi: u32) -> (i32, i32) {
    let safe_dpi = if dpi == 0 { 96 } else { dpi };
    let scale = (safe_dpi as f32) / 96.0;
    let (win_w, win_h) = notchie_window_size_dip(expand_t);
    (
        (win_w * scale).round().max(1.0) as i32,
        (win_h * scale).round().max(1.0) as i32,
    )
}

/// Converts layered-window physical pixel coordinates `(px_x, px_y)` into glass surface-local DIPs.
pub fn window_px_to_notchie_dip(px_x: i32, px_y: i32, dpi: u32) -> (f32, f32) {
    let safe_dpi = if dpi == 0 { 96 } else { dpi };
    let scale = (safe_dpi as f32) / 96.0;
    (
        (px_x as f32) / scale - SHADOW_PAD_DIP,
        (px_y as f32) / scale - SHADOW_PAD_DIP,
    )
}

/// Returns `true` iff surface-local DIP point `(dx, dy)` lies inside the anti-aliased rounded
/// glass pill/island contour at `expand_t`.
pub fn is_inside_notchie_surface(expand_t: f32, dx: f32, dy: f32) -> bool {
    let t = expand_t.clamp(0.0, 1.0);
    let (w, h) = notchie_surface_size_dip(t);
    if dx < 0.0 || dy < 0.0 || dx > w || dy > h {
        return false;
    }
    let r = lerp_f32(PILL_CORNER_RADIUS_DIP, EXPANDED_CORNER_RADIUS_DIP, t)
        .min(w * 0.5)
        .min(h * 0.5);
    let cx = dx.clamp(r, w - r);
    let cy = dy.clamp(r, h - r);
    let ox = dx - cx;
    let oy = dy - cy;
    ox * ox + oy * oy <= r * r + 1e-3
}

/// Hit-tests surface-local DIP coordinates `(dx, dy)` inside Notchie's visible glass surface.
pub fn hit_test_notchie(expanded: bool, active_tab: NotchieTab, dx: f32, dy: f32) -> NotchieHit {
    hit_test_notchie_with_call(expanded, active_tab, false, dx, dy)
}

/// Hit-tests surface-local DIP coordinates `(dx, dy)`, routing `NotchieTab::Phone` bottom pills to
/// `PhoneCallAnswer` / `PhoneCallReject` whenever `call_ringing` is `true`.
pub fn hit_test_notchie_with_call(
    expanded: bool,
    active_tab: NotchieTab,
    call_ringing: bool,
    dx: f32,
    dy: f32,
) -> NotchieHit {
    if !expanded {
        return if is_inside_notchie_surface(0.0, dx, dy) {
            NotchieHit::ExpandPill
        } else {
            NotchieHit::None
        };
    }
    if !is_inside_notchie_surface(1.0, dx, dy) {
        return NotchieHit::None;
    }
    if RECT_TAB_MUSIC.contains(dx, dy) {
        return NotchieHit::SelectTab(NotchieTab::Music);
    }
    if RECT_TAB_SHELF.contains(dx, dy) {
        return NotchieHit::SelectTab(NotchieTab::FileShelf);
    }
    if RECT_TAB_PHONE.contains(dx, dy) {
        return NotchieHit::SelectTab(NotchieTab::Phone);
    }
    if RECT_OPEN_DASHBOARD.contains(dx, dy) {
        return NotchieHit::OpenDashboard;
    }
    if RECT_COLLAPSE.contains(dx, dy) {
        return NotchieHit::Collapse;
    }
    match active_tab {
        NotchieTab::Music => {
            if RECT_MUSIC_PREV.contains(dx, dy) {
                NotchieHit::MediaPrev
            } else if RECT_MUSIC_PLAY_PAUSE.contains(dx, dy) {
                NotchieHit::MediaPlayPause
            } else if RECT_MUSIC_NEXT.contains(dx, dy) {
                NotchieHit::MediaNext
            } else if RECT_MUSIC_MUTE.contains(dx, dy) {
                NotchieHit::ToggleMute
            } else {
                NotchieHit::None
            }
        }
        NotchieTab::FileShelf => {
            if RECT_SHELF_SEND.contains(dx, dy) {
                NotchieHit::ShelfSend
            } else if RECT_SHELF_KVM_FLICK.contains(dx, dy) {
                NotchieHit::ShelfKvmFlick
            } else if RECT_SHELF_QR.contains(dx, dy) {
                NotchieHit::ShelfQr
            } else if RECT_SHELF_CLEAR.contains(dx, dy) {
                NotchieHit::ShelfClear
            } else {
                NotchieHit::None
            }
        }
        NotchieTab::Phone => {
            if call_ringing {
                if RECT_PHONE_CALL_ANSWER.contains(dx, dy) {
                    NotchieHit::PhoneCallAnswer
                } else if RECT_PHONE_CALL_REJECT.contains(dx, dy) {
                    NotchieHit::PhoneCallReject
                } else {
                    NotchieHit::None
                }
            } else if RECT_PHONE_RING.contains(dx, dy) {
                NotchieHit::PhoneRing
            } else if RECT_PHONE_DND.contains(dx, dy) {
                NotchieHit::PhoneDnd
            } else if RECT_PHONE_TORCH.contains(dx, dy) {
                NotchieHit::PhoneTorch
            } else {
                NotchieHit::None
            }
        }
    }
}

/// Hit-tests layered-window physical pixel coordinates `(px_x, px_y)` at monitor `dpi`.
pub fn hit_test_notchie_px(
    expanded: bool,
    active_tab: NotchieTab,
    px_x: i32,
    px_y: i32,
    dpi: u32,
) -> NotchieHit {
    let (dx, dy) = window_px_to_notchie_dip(px_x, px_y, dpi);
    hit_test_notchie(expanded, active_tab, dx, dy)
}

pub fn hit_test_notchie_px_with_call(
    expanded: bool,
    active_tab: NotchieTab,
    call_ringing: bool,
    px_x: i32,
    px_y: i32,
    dpi: u32,
) -> NotchieHit {
    let (dx, dy) = window_px_to_notchie_dip(px_x, px_y, dpi);
    hit_test_notchie_with_call(expanded, active_tab, call_ringing, dx, dy)
}

/// Sanitizes untrusted display strings (media titles, peer names, notifications, file names)
/// by stripping ASCII control characters and Unicode Bidi overrides, capped to `max_chars`.
pub fn sanitize_notchie_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in raw.trim().chars() {
        if ch.is_control()
            || matches!(
                ch,
                '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
            )
        {
            continue;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Formats battery badge label (`82%⚡` when charging, `82%` otherwise).
pub fn format_battery_badge(battery_pct: u8, charging: bool) -> String {
    let pct = battery_pct.min(100);
    if charging {
        format!("{pct}%⚡")
    } else {
        format!("{pct}%")
    }
}

/// In-memory File Shelf holding up to [`MAX_SHELF_FILES`] validated file paths.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NotchieShelf {
    files: Vec<PathBuf>,
    last_error: Option<String>,
}

impl NotchieShelf {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn set_error(&mut self, msg: String) {
        self.last_error = Some(sanitize_notchie_text(&msg, 64));
    }

    /// Appends validated paths with deduplication, capped strictly at [`MAX_SHELF_FILES`].
    /// Returns the number of newly added paths.
    pub fn push_validated(&mut self, paths: Vec<PathBuf>) -> usize {
        let mut added = 0usize;
        for path in paths {
            if self.files.len() >= MAX_SHELF_FILES {
                break;
            }
            if !self.files.iter().any(|existing| existing == &path) {
                self.files.push(path);
                added += 1;
            }
        }
        if added > 0 {
            self.last_error = None;
        }
        added
    }

    /// Clears all staged files and any stale error banner.
    pub fn clear(&mut self) {
        self.files.clear();
        self.last_error = None;
    }

    /// Returns a cloned file list for [`NotchieAction::ShelfSendFiles`] if non-empty.
    pub fn send_action(&self) -> Option<NotchieAction> {
        if self.files.is_empty() {
            None
        } else {
            Some(NotchieAction::ShelfSendFiles(self.files.clone()))
        }
    }

    /// Returns a [`NotchieAction::ShelfQrShareFile`] for the first staged file if present.
    pub fn qr_action(&self) -> Option<NotchieAction> {
        self.files
            .first()
            .cloned()
            .map(NotchieAction::ShelfQrShareFile)
    }

    /// Compact summary line of staged file names for the File Shelf well.
    pub fn names_summary(&self) -> String {
        if self.files.is_empty() {
            return String::new();
        }
        let mut names = Vec::with_capacity(self.files.len().min(3));
        for p in self.files.iter().take(3) {
            let raw = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file");
            let clean = sanitize_notchie_text(raw, 20);
            if !clean.is_empty() {
                names.push(clean);
            }
        }
        let mut joined = names.join(", ");
        if self.files.len() > 3 {
            let extra = self.files.len() - 3;
            joined.push_str(&format!(" (+{extra})"));
        }
        joined
    }
}

/// Jump-free reversible `150 ms` cubic ease-out channel in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct EaseChannel {
    from: f32,
    value: f32,
    target: f32,
    elapsed_ms: f32,
}

impl EaseChannel {
    const fn settled(value: f32) -> Self {
        Self {
            from: value,
            value,
            target: value,
            elapsed_ms: NOTCHIE_ANIM_DURATION_MS,
        }
    }

    fn value(self) -> f32 {
        self.value.clamp(0.0, 1.0)
    }

    fn is_animating(self) -> bool {
        (self.value - self.target).abs() > ANIM_SETTLE_EPSILON
    }

    fn set_target(&mut self, new_target: f32) {
        let clamped = new_target.clamp(0.0, 1.0);
        if (self.target - clamped).abs() <= ANIM_SETTLE_EPSILON {
            return;
        }
        self.from = self.value;
        self.target = clamped;
        if (self.from - self.target).abs() <= ANIM_SETTLE_EPSILON {
            self.value = self.target;
            self.from = self.target;
            self.elapsed_ms = NOTCHIE_ANIM_DURATION_MS;
        } else {
            self.elapsed_ms = 0.0;
        }
    }

    fn advance(&mut self, dt_ms: f32) -> bool {
        if !self.is_animating() {
            self.value = self.target;
            self.from = self.target;
            self.elapsed_ms = NOTCHIE_ANIM_DURATION_MS;
            return false;
        }
        let dt = dt_ms.max(0.0);
        self.elapsed_ms = (self.elapsed_ms + dt).min(NOTCHIE_ANIM_DURATION_MS);
        let raw_t = if NOTCHIE_ANIM_DURATION_MS > 0.0 {
            (self.elapsed_ms / NOTCHIE_ANIM_DURATION_MS).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if raw_t >= 1.0 - ANIM_SETTLE_EPSILON {
            self.value = self.target;
            self.from = self.target;
            self.elapsed_ms = NOTCHIE_ANIM_DURATION_MS;
            false
        } else {
            let eased = ease_out_cubic(raw_t);
            self.value = (self.from + (self.target - self.from) * eased).clamp(0.0, 1.0);
            self.is_animating()
        }
    }

    fn snap_to_target(&mut self) {
        self.value = self.target;
        self.from = self.target;
        self.elapsed_ms = NOTCHIE_ANIM_DURATION_MS;
    }

    fn reset(&mut self) {
        *self = Self::settled(0.0);
    }
}

/// Pure-Rust micro-animation controller for Quiet-When-Idle Win32 timers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchieAnimState {
    hover: EaseChannel,
    expand: EaseChannel,
}

impl Default for NotchieAnimState {
    fn default() -> Self {
        Self::new()
    }
}

impl NotchieAnimState {
    pub const fn new() -> Self {
        Self {
            hover: EaseChannel::settled(0.0),
            expand: EaseChannel::settled(0.0),
        }
    }

    pub fn hover_t(&self) -> f32 {
        self.hover.value()
    }

    pub fn expand_t(&self) -> f32 {
        self.expand.value()
    }

    pub fn set_hovered(&mut self, hovered: bool) {
        self.hover.set_target(if hovered { 1.0 } else { 0.0 });
    }

    pub fn set_expanded(&mut self, expanded: bool) {
        self.expand.set_target(if expanded { 1.0 } else { 0.0 });
    }

    pub fn is_animating(&self) -> bool {
        self.hover.is_animating() || self.expand.is_animating()
    }

    pub fn advance(&mut self, dt_ms: f32) -> bool {
        let h_active = self.hover.advance(dt_ms);
        let e_active = self.expand.advance(dt_ms);
        h_active || e_active
    }

    pub fn snap_to_targets(&mut self) {
        self.hover.snap_to_target();
        self.expand.snap_to_target();
    }

    pub fn reset(&mut self) {
        self.hover.reset();
        self.expand.reset();
    }
}

/// Thread-safe handle controlling the native Direct2D Notchie Dynamic Island window.
pub struct NotchieController {
    #[cfg(windows)]
    inner: platform::ControllerInner,
    #[cfg(not(windows))]
    _private: (),
}

impl NotchieController {
    pub fn spawn(on_action: Arc<dyn Fn(NotchieAction) + Send + Sync>) -> Self {
        #[cfg(windows)]
        {
            Self {
                inner: platform::ControllerInner::spawn(on_action),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = on_action;
            Self { _private: () }
        }
    }

    pub fn update(&self, snapshot: NotchieSnapshot) {
        #[cfg(windows)]
        self.inner.update(snapshot);
        #[cfg(not(windows))]
        let _ = snapshot;
    }

    pub fn set_visible(&self, visible: bool) {
        #[cfg(windows)]
        self.inner.set_visible(visible);
        #[cfg(not(windows))]
        let _ = visible;
    }

    pub fn toggle_expanded(&self) {
        #[cfg(windows)]
        self.inner.toggle_expanded();
    }

    pub fn shutdown(&self) {
        #[cfg(windows)]
        self.inner.shutdown();
    }
}

impl Drop for NotchieController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(windows)]
mod platform {
    use std::cell::RefCell;
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread::JoinHandle;
    use std::time::Instant;

    use velox_core::file_sync::validate_safe_drop_paths;
    use windows::core::{w, Interface, PCWSTR};
    use windows::Foundation::Numerics::Matrix3x2;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
        D2D_POINT_2F, D2D_RECT_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Bitmap, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory,
        ID2D1LinearGradientBrush, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
        D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
        D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
        D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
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
        BeginPaint, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
        SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::SystemInformation::GetLocalTime;
    use windows::Win32::UI::Controls::WM_MOUSELEAVE;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
        KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor,
        SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
        UpdateLayeredWindow, GWLP_USERDATA, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW,
        IDC_HAND, MA_NOACTIVATE, MSG, MSGFLT_ALLOW, SM_CXSCREEN, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WM_APP, WM_COPYDATA, WM_DESTROY,
        WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DROPFILES, WM_ERASEBKGND, WM_LBUTTONUP,
        WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR,
        WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP,
    };

    use super::{
        format_battery_badge, hit_test_notchie_px_with_call, hit_test_notchie_with_call,
        is_inside_notchie_surface, lerp_f32, notchie_max_dib_size_px, notchie_surface_size_dip,
        notchie_window_size_px, resolve_accent_ink_rgb, resolve_accent_rgb, sanitize_notchie_text,
        window_px_to_notchie_dip, NotchieAction, NotchieAnimState, NotchieHit, NotchieRect,
        NotchieShelf, NotchieSnapshot, NotchieTab, EXPANDED_CORNER_RADIUS_DIP, MAX_SHELF_FILES,
        NOTCHIE_ANIM_DURATION_MS, NOTCHIE_EXPANDED_W, NOTCHIE_PILL_H, NOTCHIE_TOP_MARGIN_DIP,
        PILL_CORNER_RADIUS_DIP, RECT_COLLAPSE, RECT_CONTENT_WELL, RECT_MUSIC_ALBUM,
        RECT_MUSIC_MUTE, RECT_MUSIC_NEXT, RECT_MUSIC_PLAY_PAUSE, RECT_MUSIC_PREV,
        RECT_MUSIC_VOL_PILL, RECT_MUSIC_WAVEFORM, RECT_OPEN_DASHBOARD, RECT_PHONE_CALL_ANSWER,
        RECT_PHONE_CALL_REJECT, RECT_PHONE_DND, RECT_PHONE_RING, RECT_PHONE_TORCH,
        RECT_SHELF_CLEAR, RECT_SHELF_KVM_FLICK, RECT_SHELF_QR, RECT_SHELF_SEND, RECT_TAB_MUSIC,
        RECT_TAB_PHONE, RECT_TAB_SHELF, SHADOW_PAD_DIP,
    };

    const TIMER_NOTCHIE_ANIM_ID: usize = 1;
    const NOTCHIE_ANIM_INTERVAL_MS: u32 = 16;
    const WM_NOTCHIE_SYNC: u32 = WM_APP + 1;
    const WM_NOTCHIE_SHUTDOWN: u32 = WM_APP + 2;
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    const MAX_RAW_DROP_READ: usize = 32;

    const IDENTITY_MATRIX: Matrix3x2 = Matrix3x2 {
        M11: 1.0,
        M12: 0.0,
        M21: 0.0,
        M22: 1.0,
        M31: 0.0,
        M32: 0.0,
    };

    const SHADOW_TRANSLATE_MATRIX: Matrix3x2 = Matrix3x2 {
        M11: 1.0,
        M12: 0.0,
        M21: 0.0,
        M22: 1.0,
        M31: SHADOW_PAD_DIP,
        M32: SHADOW_PAD_DIP,
    };

    /// RAII guard guaranteeing `DragFinish(hdrop)` is always invoked on `WM_DROPFILES`.
    struct DropHandleGuard(HDROP);

    impl Drop for DropHandleGuard {
        fn drop(&mut self) {
            // SAFETY: Matches Windows `WM_DROPFILES` handle ownership contract.
            unsafe { DragFinish(self.0) };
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

    const fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
        rgba(r, g, b, 1.0)
    }

    fn with_alpha_mul(color: D2D1_COLOR_F, mul: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            a: (color.a * mul.clamp(0.0, 1.0)).clamp(0.0, 1.0),
            ..color
        }
    }

    const C_TRANSPARENT: D2D1_COLOR_F = rgba(0, 0, 0, 0.0);

    #[derive(Clone, Copy)]
    struct NotchiePalette {
        is_light: bool,
        surface_top: D2D1_COLOR_F,
        surface_bot: D2D1_COLOR_F,
        surface_fallback: D2D1_COLOR_F,
        veil_rgb: (u8, u8, u8),
        border_rest: D2D1_COLOR_F,
        border_hover: D2D1_COLOR_F,
        rim_peak_rest: f32,
        rim_peak_hover: f32,
        divider: D2D1_COLOR_F,
        well_bg: D2D1_COLOR_F,
        well_border: D2D1_COLOR_F,
        pill_bg: D2D1_COLOR_F,
        pill_hover: D2D1_COLOR_F,
        pill_border: D2D1_COLOR_F,
        pill_border_hover: D2D1_COLOR_F,
        text_primary: D2D1_COLOR_F,
        text_secondary: D2D1_COLOR_F,
        text_muted: D2D1_COLOR_F,
        accent: D2D1_COLOR_F,
        accent_soft_bg: D2D1_COLOR_F,
        accent_soft_hover: D2D1_COLOR_F,
        accent_soft_border: D2D1_COLOR_F,
        accent_ink: D2D1_COLOR_F,
        green: D2D1_COLOR_F,
        red: D2D1_COLOR_F,
        red_bg: D2D1_COLOR_F,
        red_hover: D2D1_COLOR_F,
        red_border: D2D1_COLOR_F,
        amber: D2D1_COLOR_F,
        amber_bg: D2D1_COLOR_F,
        amber_border: D2D1_COLOR_F,
        violet: D2D1_COLOR_F,
        violet_bg: D2D1_COLOR_F,
        violet_border: D2D1_COLOR_F,
    }

    impl NotchiePalette {
        fn from_snapshot(snap: &NotchieSnapshot) -> Self {
            let (ar, ag, ab) = resolve_accent_rgb(snap.accent_rgb, snap.is_light);
            let accent = rgb(ar, ag, ab);
            let (ir, ig, ib) = resolve_accent_ink_rgb((ar, ag, ab), snap.is_light);
            let accent_ink = rgb(ir, ig, ib);
            if snap.is_light {
                Self {
                    is_light: true,
                    surface_top: rgba(0xFC, 0xFD, 0xFF, 0.95),
                    surface_bot: rgba(0xF3, 0xF6, 0xFB, 0.94),
                    surface_fallback: rgba(0xF8, 0xFA, 0xFD, 0.94),
                    veil_rgb: (0xFF, 0xFF, 0xFF),
                    border_rest: rgba(0x11, 0x13, 0x18, 0.13),
                    border_hover: rgba(0x11, 0x13, 0x18, 0.22),
                    rim_peak_rest: 0.55,
                    rim_peak_hover: 0.75,
                    divider: rgba(0x11, 0x13, 0x18, 0.09),
                    well_bg: rgba(0x11, 0x13, 0x18, 0.045),
                    well_border: rgba(0x11, 0x13, 0x18, 0.10),
                    pill_bg: rgba(0x11, 0x13, 0x18, 0.055),
                    pill_hover: rgba(0x11, 0x13, 0x18, 0.11),
                    pill_border: rgba(0x11, 0x13, 0x18, 0.10),
                    pill_border_hover: rgba(0x11, 0x13, 0x18, 0.20),
                    text_primary: rgb(0x11, 0x13, 0x18),
                    text_secondary: rgb(0x45, 0x4D, 0x5B),
                    text_muted: rgb(0x64, 0x6E, 0x7D),
                    accent,
                    accent_soft_bg: rgba(ar, ag, ab, 0.15),
                    accent_soft_hover: rgba(ar, ag, ab, 0.24),
                    accent_soft_border: rgba(ar, ag, ab, 0.45),
                    accent_ink,
                    green: rgb(0x15, 0x80, 0x3D),
                    red: rgb(0xC8, 0x1E, 0x1E),
                    red_bg: rgba(0xDC, 0x26, 0x26, 0.12),
                    red_hover: rgba(0xDC, 0x26, 0x26, 0.20),
                    red_border: rgba(0xDC, 0x26, 0x26, 0.42),
                    amber: rgb(0xB4, 0x53, 0x09),
                    amber_bg: rgba(0xD9, 0x77, 0x06, 0.14),
                    amber_border: rgba(0xD9, 0x77, 0x06, 0.44),
                    violet: rgb(0x6D, 0x28, 0xD9),
                    violet_bg: rgba(0x7C, 0x3A, 0xED, 0.14),
                    violet_border: rgba(0x7C, 0x3A, 0xED, 0.44),
                }
            } else {
                Self {
                    is_light: false,
                    surface_top: rgba(0x1B, 0x1C, 0x21, 0.93),
                    surface_bot: rgba(0x13, 0x13, 0x16, 0.92),
                    surface_fallback: rgba(0x15, 0x15, 0x18, 0.92),
                    veil_rgb: (0xEB, 0xF2, 0xFF),
                    border_rest: rgba(0xFF, 0xFF, 0xFF, 0.13),
                    border_hover: rgba(0xFF, 0xFF, 0xFF, 0.22),
                    rim_peak_rest: 0.19,
                    rim_peak_hover: 0.28,
                    divider: rgba(0xFF, 0xFF, 0xFF, 0.10),
                    well_bg: rgba(0xEB, 0xF2, 0xFF, 0.062),
                    well_border: rgba(0xFF, 0xFF, 0xFF, 0.10),
                    pill_bg: rgba(0xEB, 0xF2, 0xFF, 0.075),
                    pill_hover: rgba(0xEB, 0xF2, 0xFF, 0.14),
                    pill_border: rgba(0xFF, 0xFF, 0xFF, 0.11),
                    pill_border_hover: rgba(0xFF, 0xFF, 0xFF, 0.22),
                    text_primary: rgb(0xF5, 0xF5, 0xF7),
                    text_secondary: rgb(0xC7, 0xC9, 0xD1),
                    text_muted: rgb(0x98, 0x98, 0x9D),
                    accent,
                    accent_soft_bg: rgba(ar, ag, ab, 0.22),
                    accent_soft_hover: rgba(ar, ag, ab, 0.32),
                    accent_soft_border: rgba(ar, ag, ab, 0.52),
                    accent_ink,
                    green: rgb(0x32, 0xD7, 0x4B),
                    red: rgb(0xFF, 0x5C, 0x52),
                    red_bg: rgba(0xFF, 0x45, 0x3A, 0.20),
                    red_hover: rgba(0xFF, 0x45, 0x3A, 0.30),
                    red_border: rgba(0xFF, 0x45, 0x3A, 0.48),
                    amber: rgb(0xFF, 0xB3, 0x40),
                    amber_bg: rgba(0xFF, 0x9F, 0x0A, 0.22),
                    amber_border: rgba(0xFF, 0x9F, 0x0A, 0.50),
                    violet: rgb(0xBF, 0x9A, 0xFF),
                    violet_bg: rgba(0xA7, 0x8B, 0xFA, 0.22),
                    violet_border: rgba(0xA7, 0x8B, 0xFA, 0.50),
                }
            }
        }
    }

    fn current_local_hhmm() -> String {
        // SAFETY: `GetLocalTime` is a pure read-only Win32 system clock query.
        let st = unsafe { GetLocalTime() };
        format!("{:02}:{:02}", st.wHour, st.wMinute)
    }

    unsafe fn create_dc_rt(factory: &ID2D1Factory, dpi: u32) -> Option<ID2D1DCRenderTarget> {
        let dpi_f = dpi.clamp(96, 384) as f32;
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
                return Some(rt);
            }
        }
        None
    }

    unsafe fn vertical_gradient(
        rt: &ID2D1DCRenderTarget,
        rc: D2D_RECT_F,
        top: D2D1_COLOR_F,
        bot: D2D1_COLOR_F,
    ) -> Option<ID2D1Brush> {
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: top,
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: bot,
            },
        ];
        let col = rt
            .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            .ok()?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: D2D_POINT_2F {
                x: rc.left,
                y: rc.top,
            },
            endPoint: D2D_POINT_2F {
                x: rc.left,
                y: rc.bottom,
            },
        };
        let b: ID2D1LinearGradientBrush = rt.CreateLinearGradientBrush(&props, None, &col).ok()?;
        Some(b.into())
    }

    unsafe fn top_rim_gradient(
        rt: &ID2D1DCRenderTarget,
        x0: f32,
        x1: f32,
        y: f32,
        peak_alpha: f32,
    ) -> Option<ID2D1Brush> {
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: rgba(255, 255, 255, 0.0),
            },
            D2D1_GRADIENT_STOP {
                position: 0.14,
                color: rgba(255, 255, 255, peak_alpha),
            },
            D2D1_GRADIENT_STOP {
                position: 0.86,
                color: rgba(255, 255, 255, peak_alpha),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: rgba(255, 255, 255, 0.0),
            },
        ];
        let col = rt
            .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
            .ok()?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: D2D_POINT_2F { x: x0, y },
            endPoint: D2D_POINT_2F { x: x1, y },
        };
        let b: ID2D1LinearGradientBrush = rt.CreateLinearGradientBrush(&props, None, &col).ok()?;
        Some(b.into())
    }

    struct NotchieGfx {
        d2d_factory: ID2D1Factory,
        rt: ID2D1DCRenderTarget,
        brush: ID2D1SolidColorBrush,
        fmt_clock: IDWriteTextFormat,
        fmt_pill: IDWriteTextFormat,
        fmt_pill_right: IDWriteTextFormat,
        fmt_tab: IDWriteTextFormat,
        fmt_title: IDWriteTextFormat,
        fmt_sub: IDWriteTextFormat,
        fmt_sub_right: IDWriteTextFormat,
        fmt_btn: IDWriteTextFormat,
        fmt_icon: IDWriteTextFormat,
        icon_cache: std::cell::RefCell<std::collections::HashMap<String, Option<ID2D1Bitmap>>>,
        mem_dc: HDC,
        bmp: HBITMAP,
        old_bmp: HGDIOBJ,
        buf_w: i32,
        buf_h: i32,
        buf_dpi: u32,
    }

    impl NotchieGfx {
        fn new() -> Option<Self> {
            let d2d_factory: ID2D1Factory =
                unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }.ok()?;
            let dwrite: IDWriteFactory =
                unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok()?;
            let rt = unsafe { create_dc_rt(&d2d_factory, 96) }?;
            let brush = unsafe { rt.CreateSolidColorBrush(&rgb(255, 255, 255), None) }.ok()?;

            let make_fmt = |family: PCWSTR,
                            weight,
                            size: f32,
                            align|
             -> Option<IDWriteTextFormat> {
                let fmt = unsafe {
                    dwrite.CreateTextFormat(
                        family,
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!(""),
                    )
                }
                .ok()?;
                unsafe {
                    let _ = fmt.SetTextAlignment(align);
                    let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    if let Ok(ellipsis) = dwrite.CreateEllipsisTrimmingSign(&fmt) {
                        let trimming = DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        };
                        let _ = fmt.SetTrimming(&trimming, &ellipsis);
                    }
                }
                Some(fmt)
            };

            Some(Self {
                d2d_factory,
                rt,
                brush,
                fmt_clock: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_BOLD,
                    12.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                fmt_pill: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    11.5,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                fmt_pill_right: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    11.0,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                )?,
                fmt_tab: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    11.5,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                )?,
                fmt_title: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    12.5,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                fmt_sub: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    11.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                fmt_sub_right: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    11.0,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                )?,
                fmt_btn: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    11.5,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                )?,
                fmt_icon: make_fmt(
                    w!("Segoe UI Symbol"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    13.5,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                )?,
                icon_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
                mem_dc: HDC::default(),
                bmp: HBITMAP::default(),
                old_bmp: HGDIOBJ::default(),
                buf_w: 0,
                buf_h: 0,
                buf_dpi: 0,
            })
        }

        fn evict_icon_cache(&mut self) {
            self.icon_cache.borrow_mut().clear();
        }

        unsafe fn get_or_load_app_icon_bitmap(
            &self,
            config_dir: &std::path::Path,
            package_name: &str,
        ) -> Option<ID2D1Bitmap> {
            let pkg = package_name.trim();
            if pkg.is_empty() {
                return None;
            }
            let reload = match self.icon_cache.borrow().get(pkg) {
                None => true,
                Some(None) => crate::service::has_cached_phone_icon(config_dir, pkg),
                Some(Some(bmp)) => return Some(bmp.clone()),
            };
            if !reload {
                return None;
            }
            let base_rt: windows::Win32::Graphics::Direct2D::ID2D1RenderTarget =
                self.rt.cast().ok()?;
            let loaded = crate::phone_hub::load_phone_icon_wic_bitmap(&base_rt, config_dir, pkg);
            let mut cache = self.icon_cache.borrow_mut();
            if cache.len() >= 64 {
                cache.clear();
            }
            cache.insert(pkg.to_owned(), loaded.clone());
            loaded
        }

        unsafe fn recreate_rt(&mut self, dpi: u32) -> bool {
            let Some(new_rt) = create_dc_rt(&self.d2d_factory, dpi) else {
                return false;
            };
            let Ok(new_brush) = new_rt.CreateSolidColorBrush(&rgb(255, 255, 255), None) else {
                return false;
            };
            self.icon_cache.borrow_mut().clear();
            self.rt = new_rt;
            self.brush = new_brush;
            true
        }

        /// Ensures a single top-down 32bpp premultiplied BGRA DIB allocated at the maximum
        /// expanded dimensions for `dpi`, reused across all animation ticks with zero per-frame
        /// GDI allocation/deallocation (reallocates ONLY on first frame or DPI change).
        unsafe fn ensure_dib_for_dpi(&mut self, dpi: u32) -> Option<HDC> {
            let safe_dpi = dpi.clamp(96, 384);
            let (max_w, max_h) = notchie_max_dib_size_px(safe_dpi);
            if max_w <= 0 || max_h <= 0 {
                return None;
            }
            if !self.mem_dc.is_invalid()
                && self.buf_dpi == safe_dpi
                && self.buf_w == max_w
                && self.buf_h == max_h
            {
                return Some(self.mem_dc);
            }
            self.release_dib();
            let mem_dc = CreateCompatibleDC(HDC::default());
            if mem_dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: max_w,
                    biHeight: -max_h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(mem_dc);
                return None;
            };
            if bmp.is_invalid() || bits.is_null() {
                if !bmp.is_invalid() {
                    let _ = DeleteObject(bmp);
                }
                let _ = DeleteDC(mem_dc);
                return None;
            }
            let old = SelectObject(mem_dc, bmp);
            self.mem_dc = mem_dc;
            self.bmp = bmp;
            self.old_bmp = old;
            self.buf_w = max_w;
            self.buf_h = max_h;
            self.buf_dpi = safe_dpi;
            Some(mem_dc)
        }

        unsafe fn release_dib(&mut self) {
            if !self.mem_dc.is_invalid() {
                if !self.old_bmp.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.old_bmp);
                }
                if !self.bmp.is_invalid() {
                    let _ = DeleteObject(self.bmp);
                }
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC::default();
                self.bmp = HBITMAP::default();
                self.old_bmp = HGDIOBJ::default();
                self.buf_w = 0;
                self.buf_h = 0;
                self.buf_dpi = 0;
            }
        }

        unsafe fn draw_text(
            &self,
            text: &str,
            fmt: &IDWriteTextFormat,
            rc: NotchieRect,
            color: D2D1_COLOR_F,
        ) {
            if color.a <= 0.004 || text.is_empty() {
                return;
            }
            self.brush.SetColor(&color);
            let wide: Vec<u16> = text.encode_utf16().collect();
            let d2d_rc = D2D_RECT_F {
                left: rc.x,
                top: rc.y,
                right: rc.x + rc.w,
                bottom: rc.y + rc.h,
            };
            self.rt.DrawText(
                &wide,
                fmt,
                &d2d_rc,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }

        unsafe fn draw_top_rim(&self, x0: f32, x1: f32, y: f32, peak_alpha: f32) {
            if x1 <= x0 + 4.0 || peak_alpha <= 0.004 {
                return;
            }
            if let Some(rim) = top_rim_gradient(&self.rt, x0, x1, y, peak_alpha) {
                self.rt.DrawLine(
                    D2D_POINT_2F { x: x0, y },
                    D2D_POINT_2F { x: x1, y },
                    &rim,
                    1.0,
                    None,
                );
            }
        }

        unsafe fn draw_jewel_dot(&self, cx: f32, cy: f32, color: D2D1_COLOR_F, alpha: f32) {
            let a = alpha.clamp(0.0, 1.0);
            if a <= 0.004 {
                return;
            }
            self.brush.SetColor(&D2D1_COLOR_F { a: 0.18 * a, ..color });
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 6.8,
                    radiusY: 6.8,
                },
                &self.brush,
            );
            self.brush.SetColor(&D2D1_COLOR_F { a, ..color });
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 3.6,
                    radiusY: 3.6,
                },
                &self.brush,
            );
            self.brush.SetColor(&rgba(255, 255, 255, 0.45 * a));
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx - 1.0,
                        y: cy - 1.0,
                    },
                    radiusX: 1.0,
                    radiusY: 1.0,
                },
                &self.brush,
            );
        }

        unsafe fn draw_pill_button(
            &self,
            rc: NotchieRect,
            label: &str,
            fmt: &IDWriteTextFormat,
            style: PillStyle,
        ) {
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: rc.x,
                    top: rc.y,
                    right: rc.x + rc.w,
                    bottom: rc.y + rc.h,
                },
                radiusX: style.radius,
                radiusY: style.radius,
            };
            self.brush.SetColor(&with_alpha_mul(style.bg, style.alpha));
            self.rt.FillRoundedRectangle(&rr, &self.brush);
            self.brush
                .SetColor(&with_alpha_mul(style.border, style.alpha));
            self.rt.DrawRoundedRectangle(&rr, &self.brush, 1.0, None);
            self.draw_text(label, fmt, rc, with_alpha_mul(style.text, style.alpha));
        }

        unsafe fn draw_compact_pill(
            &self,
            args: &NotchiePaintArgs<'_>,
            pal: &NotchiePalette,
            clock_hhmm: &str,
            alpha: f32,
        ) {
            let snap = args.snapshot;
            let cy = NOTCHIE_PILL_H * 0.5;

            // 1. Velox accent jewel dot
            self.draw_jewel_dot(15.0, cy, pal.accent, alpha);

            // 2. Local HH:MM clock (zero idle polling; updated on redraw)
            self.draw_text(
                clock_hhmm,
                &self.fmt_clock,
                NotchieRect::new(25.0, 2.0, 40.0, 28.0),
                with_alpha_mul(pal.text_primary, alpha),
            );

            // Subtle vertical hairline divider between clock and telemetry/media
            self.brush.SetColor(&with_alpha_mul(pal.divider, alpha));
            self.rt.DrawLine(
                D2D_POINT_2F { x: 68.0, y: 9.0 },
                D2D_POINT_2F { x: 68.0, y: 23.0 },
                &self.brush,
                1.0,
                None,
            );

            // 3. Peer battery badge (`82%⚡`) or media snippet
            let clean_title = snap
                .now_playing_title
                .as_deref()
                .map(|t| sanitize_notchie_text(t, 20))
                .filter(|t| !t.is_empty());
            let clean_peer = snap
                .peer_name
                .as_deref()
                .map(|p| sanitize_notchie_text(p, 14))
                .filter(|p| !p.is_empty());

            match (snap.battery_pct, clean_title) {
                (Some(pct), Some(title)) if snap.is_playing => {
                    let media_label = format!("♪ {title}");
                    self.draw_text(
                        &media_label,
                        &self.fmt_pill,
                        NotchieRect::new(74.0, 2.0, 86.0, 28.0),
                        with_alpha_mul(pal.text_secondary, alpha),
                    );
                    let bat_text = format_battery_badge(pct, snap.charging);
                    let bat_col = if snap.charging || pct > 20 {
                        pal.green
                    } else {
                        pal.red
                    };
                    self.draw_text(
                        &bat_text,
                        &self.fmt_pill_right,
                        NotchieRect::new(162.0, 2.0, 48.0, 28.0),
                        with_alpha_mul(bat_col, alpha),
                    );
                }
                (Some(pct), _) => {
                    let left_label = clean_peer.unwrap_or_else(|| "Velox".to_owned());
                    self.draw_text(
                        &left_label,
                        &self.fmt_pill,
                        NotchieRect::new(74.0, 2.0, 86.0, 28.0),
                        with_alpha_mul(pal.text_secondary, alpha),
                    );
                    let bat_text = format_battery_badge(pct, snap.charging);
                    let bat_col = if snap.charging || pct > 20 {
                        pal.green
                    } else {
                        pal.red
                    };
                    self.draw_text(
                        &bat_text,
                        &self.fmt_pill_right,
                        NotchieRect::new(162.0, 2.0, 48.0, 28.0),
                        with_alpha_mul(bat_col, alpha),
                    );
                }
                (None, Some(title)) => {
                    let prefix = if snap.is_playing { "♪" } else { "⏸" };
                    let media_label = format!("{prefix} {title}");
                    self.draw_text(
                        &media_label,
                        &self.fmt_pill,
                        NotchieRect::new(74.0, 2.0, 136.0, 28.0),
                        with_alpha_mul(pal.text_secondary, alpha),
                    );
                }
                (None, None) => {
                    let fallback = if !args.shelf.is_empty() {
                        format!("Shelf · {}", args.shelf.len())
                    } else {
                        clean_peer.unwrap_or_else(|| "Velox".to_owned())
                    };
                    self.draw_text(
                        &fallback,
                        &self.fmt_pill,
                        NotchieRect::new(74.0, 2.0, 136.0, 28.0),
                        with_alpha_mul(pal.text_secondary, alpha),
                    );
                }
            }

            // 4. Right unread notification badge dot (or subtle expand chevron when 0)
            if snap.unread_notifications > 0 {
                self.draw_jewel_dot(222.0, cy, pal.red, alpha);
            } else {
                self.draw_text(
                    "▾",
                    &self.fmt_btn,
                    NotchieRect::new(214.0, 2.0, 16.0, 28.0),
                    with_alpha_mul(pal.text_muted, alpha),
                );
            }
        }

        unsafe fn draw_expanded_content(
            &self,
            args: &NotchiePaintArgs<'_>,
            pal: &NotchiePalette,
            alpha: f32,
        ) {
            let snap = args.snapshot;
            let en = snap.is_english;

            // --- Top segmented tab pills + Dashboard (`↗`) + Collapse (`×`) ---
            let shelf_tab_label = if args.shelf.is_empty() {
                "File Shelf".to_owned()
            } else {
                format!("File Shelf ({})", args.shelf.len())
            };
            let tabs: [(NotchieTab, NotchieRect, String); 3] = [
                (
                    NotchieTab::Music,
                    RECT_TAB_MUSIC,
                    if en { "Music" } else { "Musica" }.to_owned(),
                ),
                (NotchieTab::FileShelf, RECT_TAB_SHELF, shelf_tab_label),
                (
                    NotchieTab::Phone,
                    RECT_TAB_PHONE,
                    if en { "Phone" } else { "Telefono" }.to_owned(),
                ),
            ];
            for (tab, rc, label) in tabs {
                let selected = args.active_tab == tab;
                let hovered = args.hover_hit == NotchieHit::SelectTab(tab);
                let (bg, border, fg) = if selected {
                    (
                        pal.accent_soft_bg,
                        pal.accent_soft_border,
                        if pal.is_light { pal.accent } else { pal.text_primary },
                    )
                } else if hovered {
                    (pal.pill_hover, pal.pill_border_hover, pal.text_primary)
                } else {
                    (pal.pill_bg, pal.pill_border, pal.text_secondary)
                };
                self.draw_pill_button(
                    rc,
                    &label,
                    &self.fmt_tab,
                    PillStyle {
                        bg,
                        border,
                        text: fg,
                        radius: 13.0,
                        alpha,
                    },
                );
                if tab == NotchieTab::Phone && snap.unread_notifications > 0 {
                    self.brush.SetColor(&with_alpha_mul(pal.red, alpha));
                    self.rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: rc.x + rc.w - 9.0,
                                y: rc.y + 8.0,
                            },
                            radiusX: 3.0,
                            radiusY: 3.0,
                        },
                        &self.brush,
                    );
                }
            }

            // Open Dashboard (`↗`) pill
            let dash_hov = args.hover_hit == NotchieHit::OpenDashboard;
            self.draw_pill_button(
                RECT_OPEN_DASHBOARD,
                "↗",
                &self.fmt_btn,
                PillStyle {
                    bg: if dash_hov { pal.pill_hover } else { pal.pill_bg },
                    border: if dash_hov {
                        pal.pill_border_hover
                    } else {
                        pal.pill_border
                    },
                    text: if dash_hov {
                        pal.text_primary
                    } else {
                        pal.text_secondary
                    },
                    radius: 13.0,
                    alpha,
                },
            );

            // Collapse (`×`) pill
            let close_hov = args.hover_hit == NotchieHit::Collapse;
            self.draw_pill_button(
                RECT_COLLAPSE,
                "×",
                &self.fmt_btn,
                PillStyle {
                    bg: if close_hov { pal.pill_hover } else { pal.pill_bg },
                    border: if close_hov {
                        pal.pill_border_hover
                    } else {
                        pal.pill_border
                    },
                    text: if close_hov {
                        pal.text_primary
                    } else {
                        pal.text_muted
                    },
                    radius: 12.0,
                    alpha,
                },
            );

            // Hairline divider under tab bar
            self.brush.SetColor(&with_alpha_mul(pal.divider, alpha));
            self.rt.DrawLine(
                D2D_POINT_2F { x: 14.0, y: 43.0 },
                D2D_POINT_2F {
                    x: NOTCHIE_EXPANDED_W - 14.0,
                    y: 43.0,
                },
                &self.brush,
                1.0,
                None,
            );

            match args.active_tab {
                NotchieTab::Music => self.draw_tab_music(args, pal, alpha),
                NotchieTab::FileShelf => self.draw_tab_shelf(args, pal, alpha),
                NotchieTab::Phone => self.draw_tab_phone(args, pal, alpha),
            }
        }

        unsafe fn draw_tab_music(
            &self,
            args: &NotchiePaintArgs<'_>,
            pal: &NotchiePalette,
            alpha: f32,
        ) {
            let snap = args.snapshot;
            let en = snap.is_english;

            // Album accent pill
            let album_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: RECT_MUSIC_ALBUM.x,
                    top: RECT_MUSIC_ALBUM.y,
                    right: RECT_MUSIC_ALBUM.x + RECT_MUSIC_ALBUM.w,
                    bottom: RECT_MUSIC_ALBUM.y + RECT_MUSIC_ALBUM.h,
                },
                radiusX: 12.0,
                radiusY: 12.0,
            };
            self.brush
                .SetColor(&with_alpha_mul(pal.accent_soft_bg, alpha));
            self.rt.FillRoundedRectangle(&album_rr, &self.brush);
            self.brush
                .SetColor(&with_alpha_mul(pal.accent_soft_border, alpha));
            self.rt
                .DrawRoundedRectangle(&album_rr, &self.brush, 1.0, None);
            self.draw_text(
                "♪",
                &self.fmt_icon,
                RECT_MUSIC_ALBUM,
                with_alpha_mul(pal.accent, alpha),
            );

            // Track title & artist
            let title = snap
                .now_playing_title
                .as_deref()
                .map(|s| sanitize_notchie_text(s, 36))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if en {
                        "Nothing playing".to_owned()
                    } else {
                        "Nessun media attivo".to_owned()
                    }
                });
            let artist = snap
                .now_playing_artist
                .as_deref()
                .map(|s| sanitize_notchie_text(s, 38))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if en {
                        "PC media controls".to_owned()
                    } else {
                        "Controlli multimediali PC".to_owned()
                    }
                });
            self.draw_text(
                &title,
                &self.fmt_title,
                NotchieRect::new(68.0, 53.0, 246.0, 22.0),
                with_alpha_mul(pal.text_primary, alpha),
            );
            self.draw_text(
                &artist,
                &self.fmt_sub,
                NotchieRect::new(68.0, 76.0, 246.0, 18.0),
                with_alpha_mul(pal.text_muted, alpha),
            );

            // 5-bar accent waveform (pure static visual state -> 0% CPU idle)
            let vol_scale = if snap.muted {
                0.22
            } else {
                (f32::from(snap.volume_pct.min(100)) / 100.0).clamp(0.28, 1.0)
            };
            let base_heights: [f32; 5] = if snap.is_playing {
                [0.48, 0.92, 0.68, 1.0, 0.56]
            } else {
                [0.24, 0.34, 0.28, 0.36, 0.22]
            };
            let wf_cy = RECT_MUSIC_WAVEFORM.y + RECT_MUSIC_WAVEFORM.h * 0.5;
            let bar_w = 5.0_f32;
            let bar_gap = 5.0_f32;
            let bar_col = if snap.is_playing && !snap.muted {
                pal.accent
            } else {
                pal.text_muted
            };
            self.brush.SetColor(&with_alpha_mul(bar_col, alpha));
            for (idx, h_frac) in base_heights.iter().enumerate() {
                let bh = (RECT_MUSIC_WAVEFORM.h * (*h_frac) * vol_scale).clamp(6.0, 32.0);
                let bx = RECT_MUSIC_WAVEFORM.x + (idx as f32) * (bar_w + bar_gap);
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: bx,
                        top: wf_cy - bh * 0.5,
                        right: bx + bar_w,
                        bottom: wf_cy + bh * 0.5,
                    },
                    radiusX: 2.5,
                    radiusY: 2.5,
                };
                self.rt.FillRoundedRectangle(&rr, &self.brush);
            }

            // Bottom transport controls: `⏮`, `⏯`, `⏭`, `Muto`, volume `%`
            let prev_hov = args.hover_hit == NotchieHit::MediaPrev;
            self.draw_pill_button(
                RECT_MUSIC_PREV,
                "⏮",
                &self.fmt_icon,
                PillStyle {
                    bg: if prev_hov { pal.pill_hover } else { pal.pill_bg },
                    border: if prev_hov {
                        pal.pill_border_hover
                    } else {
                        pal.pill_border
                    },
                    text: pal.text_primary,
                    radius: 17.0,
                    alpha,
                },
            );

            let play_hov = args.hover_hit == NotchieHit::MediaPlayPause;
            let play_bg = if snap.is_playing {
                if play_hov {
                    pal.accent_soft_hover
                } else {
                    pal.accent
                }
            } else if play_hov {
                pal.accent_soft_hover
            } else {
                pal.accent_soft_bg
            };
            let play_fg = if snap.is_playing && !play_hov {
                pal.accent_ink
            } else if pal.is_light {
                pal.accent
            } else {
                pal.text_primary
            };
            self.draw_pill_button(
                RECT_MUSIC_PLAY_PAUSE,
                if snap.is_playing { "⏸" } else { "▶" },
                &self.fmt_icon,
                PillStyle {
                    bg: play_bg,
                    border: pal.accent_soft_border,
                    text: play_fg,
                    radius: 17.0,
                    alpha,
                },
            );

            let next_hov = args.hover_hit == NotchieHit::MediaNext;
            self.draw_pill_button(
                RECT_MUSIC_NEXT,
                "⏭",
                &self.fmt_icon,
                PillStyle {
                    bg: if next_hov { pal.pill_hover } else { pal.pill_bg },
                    border: if next_hov {
                        pal.pill_border_hover
                    } else {
                        pal.pill_border
                    },
                    text: pal.text_primary,
                    radius: 17.0,
                    alpha,
                },
            );

            let mute_hov = args.hover_hit == NotchieHit::ToggleMute;
            let (mute_bg, mute_border, mute_fg) = if snap.muted {
                (
                    if mute_hov { pal.red_hover } else { pal.red_bg },
                    pal.red_border,
                    pal.red,
                )
            } else {
                (
                    if mute_hov { pal.pill_hover } else { pal.pill_bg },
                    if mute_hov {
                        pal.pill_border_hover
                    } else {
                        pal.pill_border
                    },
                    pal.text_primary,
                )
            };
            let mute_label = if en {
                if snap.muted { "Muted" } else { "Mute" }
            } else if snap.muted {
                "Mutato"
            } else {
                "Muto"
            };
            self.draw_pill_button(
                RECT_MUSIC_MUTE,
                mute_label,
                &self.fmt_btn,
                PillStyle {
                    bg: mute_bg,
                    border: mute_border,
                    text: mute_fg,
                    radius: 17.0,
                    alpha,
                },
            );

            // Volume % read-only indicator pill
            let vol_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: RECT_MUSIC_VOL_PILL.x,
                    top: RECT_MUSIC_VOL_PILL.y,
                    right: RECT_MUSIC_VOL_PILL.x + RECT_MUSIC_VOL_PILL.w,
                    bottom: RECT_MUSIC_VOL_PILL.y + RECT_MUSIC_VOL_PILL.h,
                },
                radiusX: 17.0,
                radiusY: 17.0,
            };
            self.brush.SetColor(&with_alpha_mul(pal.well_bg, alpha));
            self.rt.FillRoundedRectangle(&vol_rr, &self.brush);
            self.brush.SetColor(&with_alpha_mul(pal.well_border, alpha));
            self.rt
                .DrawRoundedRectangle(&vol_rr, &self.brush, 1.0, None);
            let vol_val = if snap.muted { 0 } else { snap.volume_pct.min(100) };
            let vol_text = format!("🔊 {vol_val}%");
            self.draw_text(
                &vol_text,
                &self.fmt_btn,
                RECT_MUSIC_VOL_PILL,
                with_alpha_mul(
                    if snap.muted {
                        pal.text_muted
                    } else {
                        pal.text_secondary
                    },
                    alpha,
                ),
            );
        }

        unsafe fn draw_tab_shelf(
            &self,
            args: &NotchiePaintArgs<'_>,
            pal: &NotchiePalette,
            alpha: f32,
        ) {
            let en = args.snapshot.is_english;
            let has_files = !args.shelf.is_empty();

            // File drop well
            let well_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: RECT_CONTENT_WELL.x,
                    top: RECT_CONTENT_WELL.y,
                    right: RECT_CONTENT_WELL.x + RECT_CONTENT_WELL.w,
                    bottom: RECT_CONTENT_WELL.y + RECT_CONTENT_WELL.h,
                },
                radiusX: 12.0,
                radiusY: 12.0,
            };
            self.brush.SetColor(&with_alpha_mul(pal.well_bg, alpha));
            self.rt.FillRoundedRectangle(&well_rr, &self.brush);
            self.brush.SetColor(&with_alpha_mul(
                if has_files {
                    pal.accent_soft_border
                } else {
                    pal.well_border
                },
                alpha,
            ));
            self.rt
                .DrawRoundedRectangle(&well_rr, &self.brush, 1.0, None);

            if has_files {
                let count = args.shelf.len();
                let header = if en {
                    if count == 1 {
                        "1 file ready in shelf".to_owned()
                    } else {
                        format!("{count} files ready (max {MAX_SHELF_FILES})")
                    }
                } else if count == 1 {
                    "1 file pronto nello shelf".to_owned()
                } else {
                    format!("{count} file pronti (max {MAX_SHELF_FILES})")
                };
                self.draw_text(
                    &header,
                    &self.fmt_title,
                    NotchieRect::new(24.0, 54.0, 340.0, 22.0),
                    with_alpha_mul(pal.text_primary, alpha),
                );
                let names = args.shelf.names_summary();
                self.draw_text(
                    &names,
                    &self.fmt_sub,
                    NotchieRect::new(24.0, 78.0, 340.0, 20.0),
                    with_alpha_mul(pal.text_secondary, alpha),
                );
            } else if let Some(err) = args.shelf.last_error() {
                let heading = if en {
                    "File rejected for security"
                } else {
                    "File rifiutato per sicurezza"
                };
                self.draw_text(
                    heading,
                    &self.fmt_title,
                    NotchieRect::new(24.0, 54.0, 340.0, 22.0),
                    with_alpha_mul(pal.red, alpha),
                );
                self.draw_text(
                    err,
                    &self.fmt_sub,
                    NotchieRect::new(24.0, 78.0, 340.0, 20.0),
                    with_alpha_mul(pal.text_muted, alpha),
                );
            } else {
                let empty_title = if en {
                    "Drop files here (up to 8)"
                } else {
                    "Trascina qui i file (max 8)"
                };
                let empty_sub = if en {
                    "Send directly to your peer or share via LAN QR"
                } else {
                    "Invia subito al dispositivo o condividi con QR LAN"
                };
                self.draw_text(
                    empty_title,
                    &self.fmt_title,
                    NotchieRect::new(24.0, 54.0, 340.0, 22.0),
                    with_alpha_mul(pal.text_primary, alpha),
                );
                self.draw_text(
                    empty_sub,
                    &self.fmt_sub,
                    NotchieRect::new(24.0, 78.0, 340.0, 20.0),
                    with_alpha_mul(pal.text_muted, alpha),
                );
            }

            // Bottom pills: `Invia`, `Lancia via KVM`, `QR`, `Svuota`
            let send_hov = has_files && args.hover_hit == NotchieHit::ShelfSend;
            let (send_bg, send_border, send_fg) = if has_files {
                (
                    if send_hov {
                        pal.accent_soft_hover
                    } else {
                        pal.accent
                    },
                    pal.accent_soft_border,
                    if send_hov {
                        if pal.is_light {
                            pal.accent
                        } else {
                            pal.text_primary
                        }
                    } else {
                        pal.accent_ink
                    },
                )
            } else {
                (pal.pill_bg, pal.pill_border, pal.text_muted)
            };
            self.draw_pill_button(
                RECT_SHELF_SEND,
                if en { "Send" } else { "Invia" },
                &self.fmt_btn,
                PillStyle {
                    bg: send_bg,
                    border: send_border,
                    text: send_fg,
                    radius: 17.0,
                    alpha,
                },
            );

            let kvm_hov = has_files && args.hover_hit == NotchieHit::ShelfKvmFlick;
            let (kvm_bg, kvm_border, kvm_fg) = if has_files {
                (
                    if kvm_hov {
                        pal.accent_soft_hover
                    } else {
                        pal.accent_soft_bg
                    },
                    pal.accent_soft_border,
                    if pal.is_light { pal.accent } else { pal.text_primary },
                )
            } else {
                (pal.pill_bg, pal.pill_border, pal.text_muted)
            };
            self.draw_pill_button(
                RECT_SHELF_KVM_FLICK,
                if en { "KVM Flick" } else { "Lancia via KVM" },
                &self.fmt_btn,
                PillStyle {
                    bg: kvm_bg,
                    border: kvm_border,
                    text: kvm_fg,
                    radius: 17.0,
                    alpha,
                },
            );

            let qr_hov = has_files && args.hover_hit == NotchieHit::ShelfQr;
            let (qr_bg, qr_border, qr_fg) = if has_files {
                (
                    if qr_hov {
                        pal.accent_soft_hover
                    } else {
                        pal.accent_soft_bg
                    },
                    pal.accent_soft_border,
                    if pal.is_light { pal.accent } else { pal.text_primary },
                )
            } else {
                (pal.pill_bg, pal.pill_border, pal.text_muted)
            };
            self.draw_pill_button(
                RECT_SHELF_QR,
                "QR",
                &self.fmt_btn,
                PillStyle {
                    bg: qr_bg,
                    border: qr_border,
                    text: qr_fg,
                    radius: 17.0,
                    alpha,
                },
            );

            let clear_hov = (has_files || args.shelf.last_error().is_some())
                && args.hover_hit == NotchieHit::ShelfClear;
            self.draw_pill_button(
                RECT_SHELF_CLEAR,
                if en { "Clear" } else { "Svuota" },
                &self.fmt_btn,
                PillStyle {
                    bg: if clear_hov { pal.red_hover } else { pal.pill_bg },
                    border: if clear_hov {
                        pal.red_border
                    } else {
                        pal.pill_border
                    },
                    text: if clear_hov {
                        pal.red
                    } else if has_files {
                        pal.text_primary
                    } else {
                        pal.text_muted
                    },
                    radius: 17.0,
                    alpha,
                },
            );
        }

        unsafe fn draw_tab_phone(
            &self,
            args: &NotchiePaintArgs<'_>,
            pal: &NotchiePalette,
            alpha: f32,
        ) {
            let snap = args.snapshot;
            let en = snap.is_english;

            // Peer status + recent notifications well
            let well_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: RECT_CONTENT_WELL.x,
                    top: RECT_CONTENT_WELL.y,
                    right: RECT_CONTENT_WELL.x + RECT_CONTENT_WELL.w,
                    bottom: RECT_CONTENT_WELL.y + RECT_CONTENT_WELL.h,
                },
                radiusX: 12.0,
                radiusY: 12.0,
            };
            self.brush.SetColor(&with_alpha_mul(pal.well_bg, alpha));
            self.rt.FillRoundedRectangle(&well_rr, &self.brush);
            self.brush.SetColor(&with_alpha_mul(pal.well_border, alpha));
            self.rt
                .DrawRoundedRectangle(&well_rr, &self.brush, 1.0, None);

            let peer_label = snap
                .peer_name
                .as_deref()
                .map(|p| sanitize_notchie_text(p, 26))
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| {
                    if en {
                        "No phone connected".to_owned()
                    } else {
                        "Nessun telefono connesso".to_owned()
                    }
                });
            self.draw_text(
                &peer_label,
                &self.fmt_title,
                NotchieRect::new(24.0, 52.0, 224.0, 20.0),
                with_alpha_mul(pal.text_primary, alpha),
            );

            let right_meta = match (snap.battery_pct, snap.unread_notifications) {
                (Some(pct), n) if n > 0 => {
                    format!("{} · {n}●", format_battery_badge(pct, snap.charging))
                }
                (Some(pct), _) => format_battery_badge(pct, snap.charging),
                (None, n) if n > 0 => {
                    if en {
                        format!("{n} unread")
                    } else {
                        format!("{n} nuove")
                    }
                }
                (None, _) => String::new(),
            };
            if !right_meta.is_empty() {
                let meta_col = match snap.battery_pct {
                    Some(pct) if !snap.charging && pct <= 15 => pal.red,
                    Some(_) => pal.green,
                    None => pal.accent,
                };
                self.draw_text(
                    &right_meta,
                    &self.fmt_sub_right,
                    NotchieRect::new(252.0, 52.0, 112.0, 20.0),
                    with_alpha_mul(meta_col, alpha),
                );
            }

            // Incoming call banner OR up to 2 recent notifications with real 36x36 WIC PNG app icons
            if snap.call_ringing {
                let caller = snap
                    .caller_label
                    .as_deref()
                    .map(|c| sanitize_notchie_text(c, 34))
                    .filter(|c| !c.is_empty())
                    .unwrap_or_else(|| {
                        if en {
                            "Incoming call".to_owned()
                        } else {
                            "Chiamata in arrivo".to_owned()
                        }
                    });
                let line = if en {
                    format!("📞 Incoming: {caller}")
                } else {
                    format!("📞 In arrivo: {caller}")
                };
                self.draw_text(
                    &line,
                    &self.fmt_title,
                    NotchieRect::new(24.0, 74.0, 340.0, 24.0),
                    with_alpha_mul(pal.green, alpha),
                );

                let ans_hov = args.hover_hit == NotchieHit::PhoneCallAnswer;
                self.draw_pill_button(
                    RECT_PHONE_CALL_ANSWER,
                    if en { "Answer" } else { "Rispondi" },
                    &self.fmt_btn,
                    PillStyle {
                        bg: if ans_hov {
                            pal.green
                        } else {
                            rgba(0x32, 0xD7, 0x4B, if pal.is_light { 0.18 } else { 0.24 })
                        },
                        border: pal.green,
                        text: if ans_hov {
                            rgb(0x10, 0x11, 0x14)
                        } else if pal.is_light {
                            rgb(0x0B, 0x6E, 0x24)
                        } else {
                            pal.green
                        },
                        radius: 17.0,
                        alpha,
                    },
                );

                let rej_hov = args.hover_hit == NotchieHit::PhoneCallReject;
                self.draw_pill_button(
                    RECT_PHONE_CALL_REJECT,
                    if en { "Decline" } else { "Rifiuta" },
                    &self.fmt_btn,
                    PillStyle {
                        bg: if rej_hov { pal.red_hover } else { pal.red_bg },
                        border: pal.red_border,
                        text: pal.red,
                        radius: 17.0,
                        alpha,
                    },
                );
                return;
            }

            if snap.recent_notifications.is_empty() {
                let none_msg = if en {
                    "No recent notifications"
                } else {
                    "Nessuna notifica recente"
                };
                self.draw_text(
                    none_msg,
                    &self.fmt_sub,
                    NotchieRect::new(24.0, 76.0, 340.0, 20.0),
                    with_alpha_mul(pal.text_muted, alpha),
                );
            } else {
                let count = snap.recent_notifications.len().min(2);
                for (idx, (app, body)) in snap.recent_notifications.iter().take(2).enumerate() {
                    let clean_app = sanitize_notchie_text(app, 14);
                    let clean_body = sanitize_notchie_text(body, 36);
                    let line = if clean_app.is_empty() {
                        clean_body
                    } else if clean_body.is_empty() {
                        clean_app
                    } else {
                        format!("{clean_app}: {clean_body}")
                    };
                    let (y, h) = if count == 1 {
                        (75.0, 22.0)
                    } else {
                        (72.0 + (idx as f32) * 16.0, 16.0)
                    };
                    let mut text_x = 24.0;
                    let mut text_w = 340.0;
                    if let (Some(ref dir), Some(pkg)) =
                        (&snap.icon_cache_dir, snap.recent_notification_pkgs.get(idx))
                    {
                        if let Some(bmp) = self.get_or_load_app_icon_bitmap(dir, pkg) {
                            let icon_sz = if count == 1 { 16.0 } else { 14.0 };
                            let iy = y + (h - icon_sz) * 0.5;
                            let dest = D2D_RECT_F {
                                left: 24.0,
                                top: iy,
                                right: 24.0 + icon_sz,
                                bottom: iy + icon_sz,
                            };
                            self.rt.DrawBitmap(
                                &bmp,
                                Some(&dest),
                                alpha,
                                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                None,
                            );
                            text_x = 24.0 + icon_sz + 5.0;
                            text_w = 340.0 - (icon_sz + 5.0);
                        }
                    }
                    self.draw_text(
                        &line,
                        &self.fmt_sub,
                        NotchieRect::new(text_x, y, text_w, h),
                        with_alpha_mul(pal.text_secondary, alpha),
                    );
                }
            }

            // Bottom quick pills: `Squilla`, `DND`, `Torcia`
            let ring_hov = args.hover_hit == NotchieHit::PhoneRing;
            let (ring_bg, ring_border, ring_fg) = if snap.ringing {
                (
                    if ring_hov { pal.red_hover } else { pal.red_bg },
                    pal.red_border,
                    pal.red,
                )
            } else {
                (
                    if ring_hov { pal.pill_hover } else { pal.pill_bg },
                    if ring_hov {
                        pal.pill_border_hover
                    } else {
                        pal.pill_border
                    },
                    pal.text_primary,
                )
            };
            let ring_label = if en {
                if snap.ringing { "Stop Ring" } else { "Ring" }
            } else if snap.ringing {
                "Ferma"
            } else {
                "Squilla"
            };
            self.draw_pill_button(
                RECT_PHONE_RING,
                ring_label,
                &self.fmt_btn,
                PillStyle {
                    bg: ring_bg,
                    border: ring_border,
                    text: ring_fg,
                    radius: 17.0,
                    alpha,
                },
            );

            let dnd_hov = args.hover_hit == NotchieHit::PhoneDnd;
            let (dnd_bg, dnd_border, dnd_fg) = if snap.dnd_enabled {
                (pal.violet_bg, pal.violet_border, pal.violet)
            } else {
                (
                    if dnd_hov { pal.pill_hover } else { pal.pill_bg },
                    if dnd_hov {
                        pal.pill_border_hover
                    } else {
                        pal.pill_border
                    },
                    pal.text_primary,
                )
            };
            self.draw_pill_button(
                RECT_PHONE_DND,
                if snap.dnd_enabled { "DND ON" } else { "DND" },
                &self.fmt_btn,
                PillStyle {
                    bg: dnd_bg,
                    border: dnd_border,
                    text: dnd_fg,
                    radius: 17.0,
                    alpha,
                },
            );

            let torch_hov = args.hover_hit == NotchieHit::PhoneTorch;
            let (torch_bg, torch_border, torch_fg) = if snap.torch_on {
                (pal.amber_bg, pal.amber_border, pal.amber)
            } else {
                (
                    if torch_hov { pal.pill_hover } else { pal.pill_bg },
                    if torch_hov {
                        pal.pill_border_hover
                    } else {
                        pal.pill_border
                    },
                    pal.text_primary,
                )
            };
            let torch_label = if en {
                if snap.torch_on { "Torch ON" } else { "Torch" }
            } else if snap.torch_on {
                "Torcia ON"
            } else {
                "Torcia"
            };
            self.draw_pill_button(
                RECT_PHONE_TORCH,
                torch_label,
                &self.fmt_btn,
                PillStyle {
                    bg: torch_bg,
                    border: torch_border,
                    text: torch_fg,
                    radius: 17.0,
                    alpha,
                },
            );
        }

        unsafe fn paint_to_dib(&mut self, args: &NotchiePaintArgs<'_>) -> Option<HDC> {
            let safe_dpi = args.dpi.clamp(96, 384);
            let mem_dc = self.ensure_dib_for_dpi(safe_dpi)?;
            let bind_w = args.px_w.clamp(1, self.buf_w);
            let bind_h = args.px_h.clamp(1, self.buf_h);
            let bind_rc = RECT {
                left: 0,
                top: 0,
                right: bind_w,
                bottom: bind_h,
            };

            let expand_t = args.expand_t.clamp(0.0, 1.0);
            let hover_t = args.hover_t.clamp(0.0, 1.0);
            let (surf_w, surf_h) = notchie_surface_size_dip(expand_t);
            let corner_r = lerp_f32(PILL_CORNER_RADIUS_DIP, EXPANDED_CORNER_RADIUS_DIP, expand_t);
            let stroke_r = (corner_r - 0.5)
                .min((surf_w - 1.0) * 0.5)
                .min((surf_h - 1.0) * 0.5)
                .max(1.0);
            let pal = NotchiePalette::from_snapshot(args.snapshot);
            let clock_hhmm = current_local_hhmm();
            let dpi_f = safe_dpi as f32;

            for attempt in 0..2 {
                if self.rt.BindDC(mem_dc, &bind_rc).is_err() {
                    if attempt == 0 && self.recreate_rt(safe_dpi) {
                        continue;
                    }
                    return None;
                }

                self.rt.SetDpi(dpi_f, dpi_f);
                self.rt.BeginDraw();
                self.rt.SetTransform(&IDENTITY_MATRIX);
                // Strictly zero alpha (`0x00000000`) everywhere outside the exact rounded glass
                // silhouette so clicks right beneath/beside Notchie pass natively across threads.
                self.rt.Clear(Some(&C_TRANSPARENT));
                self.rt.SetTransform(&SHADOW_TRANSLATE_MATRIX);

                // 1. Translucent Aether Glass body (Dark #151518@0.92 / Light #F8FAFD@0.94)
                let outer_rc = D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: surf_w - 0.5,
                    bottom: surf_h - 0.5,
                };
                let outer_rr = D2D1_ROUNDED_RECT {
                    rect: outer_rc,
                    radiusX: stroke_r,
                    radiusY: stroke_r,
                };
                if let Some(grad) =
                    vertical_gradient(&self.rt, outer_rc, pal.surface_top, pal.surface_bot)
                {
                    self.rt.FillRoundedRectangle(&outer_rr, &grad);
                } else {
                    self.brush.SetColor(&pal.surface_fallback);
                    self.rt.FillRoundedRectangle(&outer_rr, &self.brush);
                }

                // 2. Subtle luminosity hover veil
                let veil_top_a = lerp_f32(0.035, 0.08, hover_t);
                let (vr, vg, vb) = pal.veil_rgb;
                if let Some(veil) = vertical_gradient(
                    &self.rt,
                    outer_rc,
                    rgba(vr, vg, vb, veil_top_a),
                    rgba(vr, vg, vb, veil_top_a * 0.35),
                ) {
                    self.rt.FillRoundedRectangle(&outer_rr, &veil);
                }

                // 3. Cross-faded clipped content
                let clip_rc = D2D_RECT_F {
                    left: 1.0,
                    top: 1.0,
                    right: (surf_w - 1.0).max(1.0),
                    bottom: (surf_h - 1.0).max(1.0),
                };
                self.rt
                    .PushAxisAlignedClip(&clip_rc, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

                let pill_alpha = (1.0 - expand_t * 3.0).clamp(0.0, 1.0);
                if pill_alpha > 0.01 {
                    self.draw_compact_pill(args, &pal, &clock_hhmm, pill_alpha);
                }

                let exp_alpha = ((expand_t - 0.28) / 0.72).clamp(0.0, 1.0);
                if exp_alpha > 0.01 {
                    self.draw_expanded_content(args, &pal, exp_alpha);
                }

                self.rt.PopAxisAlignedClip();

                // 4. Subtle inner rim + crisp top specular highlight + 1px hairline outer border
                //    (zero exterior drop-shadow halo -> zero click-eating transparent margin).
                let inner_r = (stroke_r - 1.0).max(1.0);
                let inner_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 1.5,
                        top: 1.5,
                        right: (surf_w - 1.5).max(1.5),
                        bottom: (surf_h - 1.5).max(1.5),
                    },
                    radiusX: inner_r,
                    radiusY: inner_r,
                };
                let inner_rim_a = if pal.is_light {
                    lerp_f32(0.42, 0.62, hover_t)
                } else {
                    lerp_f32(0.07, 0.13, hover_t)
                };
                self.brush.SetColor(&rgba(255, 255, 255, inner_rim_a));
                self.rt
                    .DrawRoundedRectangle(&inner_rr, &self.brush, 1.0, None);

                let rim_inset = corner_r.min(surf_w * 0.35);
                self.draw_top_rim(
                    rim_inset,
                    surf_w - rim_inset,
                    1.25,
                    lerp_f32(pal.rim_peak_rest, pal.rim_peak_hover, hover_t),
                );
                let border_col = D2D1_COLOR_F {
                    a: lerp_f32(pal.border_rest.a, pal.border_hover.a, hover_t),
                    ..pal.border_rest
                };
                self.brush.SetColor(&border_col);
                self.rt
                    .DrawRoundedRectangle(&outer_rr, &self.brush, 1.0, None);

                if self.rt.EndDraw(None, None).is_ok() {
                    return Some(mem_dc);
                }
                if attempt == 0 && !self.recreate_rt(safe_dpi) {
                    return None;
                }
            }
            None
        }
    }

    impl Drop for NotchieGfx {
        fn drop(&mut self) {
            unsafe { self.release_dib() };
        }
    }

    #[derive(Clone, Copy)]
    struct PillStyle {
        bg: D2D1_COLOR_F,
        border: D2D1_COLOR_F,
        text: D2D1_COLOR_F,
        radius: f32,
        alpha: f32,
    }

    struct NotchiePaintArgs<'a> {
        px_w: i32,
        px_h: i32,
        dpi: u32,
        snapshot: &'a NotchieSnapshot,
        shelf: &'a NotchieShelf,
        active_tab: NotchieTab,
        hover_hit: NotchieHit,
        hover_t: f32,
        expand_t: f32,
    }

    #[derive(Default)]
    struct SharedMailbox {
        snapshot: NotchieSnapshot,
        desired_visible: bool,
        toggle_requests: u64,
    }

    struct NotchieShared {
        mailbox: Mutex<SharedMailbox>,
        hwnd_raw: AtomicIsize,
        stop_flag: AtomicBool,
    }

    impl NotchieShared {
        fn post_message(&self, msg: u32) {
            let raw = self.hwnd_raw.load(Ordering::SeqCst);
            if raw != 0 {
                let hwnd = HWND(raw as *mut c_void);
                // SAFETY: `hwnd` is only published while alive and cleared before `DestroyWindow`.
                unsafe {
                    let _ = PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    struct NotchieWndState {
        shared: Arc<NotchieShared>,
        on_action: Arc<dyn Fn(NotchieAction) + Send + Sync>,
        snapshot: NotchieSnapshot,
        shelf: NotchieShelf,
        active_tab: NotchieTab,
        expanded: bool,
        visible: bool,
        desired_visible: bool,
        seen_toggle_requests: u64,
        hover_hit: NotchieHit,
        mouse_tracked: bool,
        anim: NotchieAnimState,
        anim_timer_active: bool,
        last_anim_tick: Option<Instant>,
        gfx: Option<NotchieGfx>,
    }

    pub struct ControllerInner {
        shared: Arc<NotchieShared>,
        thread: Mutex<Option<JoinHandle<()>>>,
    }

    impl ControllerInner {
        pub fn spawn(on_action: Arc<dyn Fn(NotchieAction) + Send + Sync>) -> Self {
            let shared = Arc::new(NotchieShared {
                mailbox: Mutex::new(SharedMailbox::default()),
                hwnd_raw: AtomicIsize::new(0),
                stop_flag: AtomicBool::new(false),
            });
            let thread_shared = Arc::clone(&shared);
            let handle = std::thread::Builder::new()
                .name("velox-notchie".to_owned())
                .spawn(move || run_notchie_thread(thread_shared, on_action))
                .ok();
            Self {
                shared,
                thread: Mutex::new(handle),
            }
        }

        pub fn update(&self, snapshot: NotchieSnapshot) {
            if self.shared.stop_flag.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = self.shared.mailbox.lock() {
                if guard.snapshot == snapshot {
                    return;
                }
                guard.snapshot = snapshot;
            }
            self.shared.post_message(WM_NOTCHIE_SYNC);
        }

        pub fn set_visible(&self, visible: bool) {
            if self.shared.stop_flag.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = self.shared.mailbox.lock() {
                if guard.desired_visible == visible {
                    return;
                }
                guard.desired_visible = visible;
            }
            self.shared.post_message(WM_NOTCHIE_SYNC);
        }

        pub fn toggle_expanded(&self) {
            if self.shared.stop_flag.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut guard) = self.shared.mailbox.lock() {
                guard.toggle_requests = guard.toggle_requests.wrapping_add(1);
            }
            self.shared.post_message(WM_NOTCHIE_SYNC);
        }

        pub fn shutdown(&self) {
            self.shared.stop_flag.store(true, Ordering::SeqCst);
            self.shared.post_message(WM_NOTCHIE_SHUTDOWN);
            let handle = self.thread.lock().ok().and_then(|mut g| g.take());
            if let Some(h) = handle {
                if h.thread().id() != std::thread::current().id() {
                    let _ = h.join();
                }
            }
        }
    }

    fn run_notchie_thread(
        shared: Arc<NotchieShared>,
        on_action: Arc<dyn Fn(NotchieAction) + Send + Sync>,
    ) {
        if shared.stop_flag.load(Ordering::SeqCst) {
            return;
        }
        static CLASS_REG: OnceLock<bool> = OnceLock::new();
        let Ok(hinst) = (unsafe { GetModuleHandleW(PCWSTR::null()) }) else {
            return;
        };
        let registered = *CLASS_REG.get_or_init(|| {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(notchie_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: w!("VeloxNotchieIslandWnd"),
                ..Default::default()
            };
            // SAFETY: Valid class descriptor registered once per process.
            unsafe { RegisterClassExW(&wc) != 0 }
        });
        if !registered {
            return;
        }

        let (init_w, init_h) = notchie_window_size_px(0.0, 96);
        let Ok(hwnd) = (unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("VeloxNotchieIslandWnd"),
                w!("Velox Notchie"),
                WS_POPUP,
                0,
                0,
                init_w,
                init_h,
                HWND::default(),
                None,
                hinst,
                None,
            )
        }) else {
            return;
        };

        // UIPI-safe Drag & Drop so Medium-integrity Explorer can drop onto an elevated Velox host.
        unsafe {
            DragAcceptFiles(hwnd, true);
            for msg in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
                let _ = ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None);
            }
        }

        let state = Box::new(RefCell::new(NotchieWndState {
            shared: Arc::clone(&shared),
            on_action,
            snapshot: NotchieSnapshot::default(),
            shelf: NotchieShelf::new(),
            active_tab: NotchieTab::Music,
            expanded: false,
            visible: false,
            desired_visible: false,
            seen_toggle_requests: 0,
            hover_hit: NotchieHit::None,
            mouse_tracked: false,
            anim: NotchieAnimState::new(),
            anim_timer_active: false,
            last_anim_tick: None,
            gfx: NotchieGfx::new(),
        }));
        let state_ptr = Box::into_raw(state);

        // SAFETY: `state_ptr` is owned by `hwnd` until `WM_NCDESTROY` reclaims it.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        shared.hwnd_raw.store(hwnd.0 as isize, Ordering::SeqCst);

        // Drain any updates/visibility/shutdown posted while the window thread was booting.
        if shared.stop_flag.load(Ordering::SeqCst) {
            shared.hwnd_raw.store(0, Ordering::SeqCst);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        } else {
            unsafe {
                let _ = PostMessageW(hwnd, WM_NOTCHIE_SYNC, WPARAM(0), LPARAM(0));
            }
        }

        let mut msg = MSG::default();
        // Blocks inside kernel at 0% CPU whenever no 150ms animation timer is active.
        while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        shared.hwnd_raw.store(0, Ordering::SeqCst);
    }

    unsafe fn notchie_dpi(hwnd: HWND) -> u32 {
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 {
            96
        } else {
            dpi.clamp(96, 384)
        }
    }

    unsafe fn compute_window_origin(px_w: i32, dpi: u32) -> POINT {
        let scale = (dpi as f32) / 96.0;
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(px_w);
        let x = ((screen_w - px_w) / 2).max(0);
        let y = ((NOTCHIE_TOP_MARGIN_DIP - SHADOW_PAD_DIP).max(0.0) * scale).round() as i32;
        POINT { x, y }
    }

    /// Starts the `16 ms` animation timer ONLY while an animation is active and immediately kills
    /// it upon settle or hide so idle CPU usage stays strictly at `0%`.
    unsafe fn sync_anim_timer(hwnd: HWND, cell: &RefCell<NotchieWndState>) -> bool {
        let (should_run, was_active) = {
            let Ok(st) = cell.try_borrow() else {
                return false;
            };
            (
                st.desired_visible && st.anim.is_animating(),
                st.anim_timer_active,
            )
        };
        if should_run {
            if !was_active {
                let ok = SetTimer(hwnd, TIMER_NOTCHIE_ANIM_ID, NOTCHIE_ANIM_INTERVAL_MS, None) != 0;
                if let Ok(mut st) = cell.try_borrow_mut() {
                    if ok {
                        st.anim_timer_active = true;
                        st.last_anim_tick = Some(Instant::now());
                    } else {
                        st.anim_timer_active = false;
                        st.last_anim_tick = None;
                        st.anim.snap_to_targets();
                        return true;
                    }
                }
            }
        } else if was_active {
            let _ = KillTimer(hwnd, TIMER_NOTCHIE_ANIM_ID);
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.anim_timer_active = false;
                st.last_anim_tick = None;
            }
        }
        false
    }

    unsafe fn render_and_present(
        hwnd: HWND,
        cell: &RefCell<NotchieWndState>,
        assert_topmost: bool,
    ) {
        let dpi = notchie_dpi(hwnd);
        let prepared = {
            let Ok(mut st) = cell.try_borrow_mut() else {
                return;
            };
            if !st.desired_visible {
                return;
            }
            let hover_t = st.anim.hover_t();
            let expand_t = st.anim.expand_t();
            let active_tab = st.active_tab;
            let hover_hit = st.hover_hit;
            let was_visible = st.visible;
            let (px_w, px_h) = notchie_window_size_px(expand_t, dpi);
            let snapshot = st.snapshot.clone();
            let shelf = st.shelf.clone();

            let mem_dc_opt = st.gfx.as_mut().and_then(|gfx| {
                gfx.paint_to_dib(&NotchiePaintArgs {
                    px_w,
                    px_h,
                    dpi,
                    snapshot: &snapshot,
                    shelf: &shelf,
                    active_tab,
                    hover_hit,
                    hover_t,
                    expand_t,
                })
            });
            mem_dc_opt.map(|mem_dc| (mem_dc, px_w, px_h, was_visible))
        };

        let Some((mem_dc, px_w, px_h, was_visible)) = prepared else {
            return;
        };

        let pt_dst = compute_window_origin(px_w, dpi);
        let pt_src = POINT { x: 0, y: 0 };
        let wnd_size = SIZE { cx: px_w, cy: px_h };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let presented = UpdateLayeredWindow(
            hwnd,
            HDC::default(),
            Some(std::ptr::from_ref(&pt_dst)),
            Some(std::ptr::from_ref(&wnd_size)),
            mem_dc,
            Some(std::ptr::from_ref(&pt_src)),
            COLORREF(0),
            Some(std::ptr::from_ref(&blend)),
            ULW_ALPHA,
        )
        .is_ok();

        if presented && (!was_visible || assert_topmost) {
            let mut flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
            if !was_visible {
                flags |= SWP_SHOWWINDOW;
            }
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
            if !was_visible {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    st.visible = true;
                }
            }
        }
    }

    unsafe fn apply_mailbox_sync(hwnd: HWND, cell: &RefCell<NotchieWndState>) {
        let (stop_now, hide_now, need_render, assert_topmost) = {
            let Ok(mut st) = cell.try_borrow_mut() else {
                return;
            };
            if st.shared.stop_flag.load(Ordering::SeqCst) {
                (true, false, false, false)
            } else {
                let (next_snap, next_visible, toggle_count) =
                    match st.shared.mailbox.lock() {
                        Ok(g) => (g.snapshot.clone(), g.desired_visible, g.toggle_requests),
                        Err(_) => return,
                    };

                let mut changed = false;
                let mut became_visible = false;
                if st.snapshot != next_snap {
                    st.snapshot = next_snap;
                    changed = true;
                }
                if st.desired_visible != next_visible {
                    st.desired_visible = next_visible;
                    changed = true;
                    if next_visible {
                        became_visible = true;
                    } else {
                        st.visible = false;
                        st.expanded = false;
                        st.hover_hit = NotchieHit::None;
                        st.mouse_tracked = false;
                        st.anim.reset();
                        st.last_anim_tick = None;
                    }
                }
                let toggles = toggle_count.wrapping_sub(st.seen_toggle_requests);
                if toggles > 0 {
                    st.seen_toggle_requests = toggle_count;
                    if toggles % 2 == 1 && st.desired_visible {
                        let next_expanded = !st.expanded;
                        st.expanded = next_expanded;
                        st.hover_hit = NotchieHit::None;
                        st.anim.set_expanded(next_expanded);
                        changed = true;
                    }
                }
                let hide = !st.desired_visible;
                let render = st.desired_visible && (changed || !st.visible);
                (false, hide, render, became_visible)
            }
        };

        if stop_now {
            if let Ok(st) = cell.try_borrow() {
                st.shared.hwnd_raw.store(0, Ordering::SeqCst);
            }
            let _ = KillTimer(hwnd, TIMER_NOTCHIE_ANIM_ID);
            let _ = DestroyWindow(hwnd);
            return;
        }

        let snapped = sync_anim_timer(hwnd, cell);
        if hide_now {
            if let Ok(mut st) = cell.try_borrow_mut() {
                if let Some(ref mut gfx) = st.gfx {
                    gfx.evict_icon_cache();
                }
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else if need_render || snapped {
            render_and_present(hwnd, cell, assert_topmost);
        }
    }

    unsafe fn handle_drop_files(hwnd: HWND, cell: &RefCell<NotchieWndState>, wparam: WPARAM) {
        let hdrop = HDROP(wparam.0 as *mut c_void);
        if hdrop.is_invalid() {
            return;
        }
        let _drop_guard = DropHandleGuard(hdrop);

        let count = DragQueryFileW(hdrop, u32::MAX, None) as usize;
        if count == 0 {
            return;
        }
        let capped = count.min(MAX_RAW_DROP_READ);
        let mut raw_paths = Vec::with_capacity(capped);
        let mut invalid_utf8 = false;
        for idx in 0..capped {
            let needed = DragQueryFileW(hdrop, idx as u32, None) as usize;
            if needed == 0 || needed > 4096 {
                continue;
            }
            let mut buf = vec![0u16; needed + 1];
            let written = DragQueryFileW(hdrop, idx as u32, Some(&mut buf)) as usize;
            if written > 0 && written <= buf.len() && !buf[..written].contains(&0) {
                let os = OsString::from_wide(&buf[..written]);
                match PathBuf::from(os).into_os_string().into_string() {
                    Ok(s) if !s.is_empty() => raw_paths.push(s),
                    _ => invalid_utf8 = true,
                }
            }
        }

        // Fail-closed security validation via `velox_core::file_sync::validate_safe_drop_paths`.
        let validation = if invalid_utf8 || raw_paths.is_empty() {
            Err("Invalid file path".to_owned())
        } else {
            validate_safe_drop_paths(&raw_paths).map_err(|e| e.to_string())
        };

        let should_render = {
            let Ok(mut st) = cell.try_borrow_mut() else {
                return;
            };
            match validation {
                Ok(safe_paths) => {
                    let _ = st.shelf.push_validated(safe_paths);
                }
                Err(err) => {
                    st.shelf.set_error(err);
                }
            }
            // Auto-expand to File Shelf tab on drop so user can immediately click Invia / QR / Svuota.
            st.active_tab = NotchieTab::FileShelf;
            st.expanded = true;
            st.hover_hit = NotchieHit::None;
            st.anim.set_expanded(true);
            st.desired_visible
        };

        let _ = sync_anim_timer(hwnd, cell);
        if should_render {
            render_and_present(hwnd, cell, true);
        }
    }

    unsafe extern "system" fn notchie_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let res = catch_unwind(AssertUnwindSafe(|| {
            notchie_wnd_proc_inner(hwnd, msg, wparam, lparam)
        }));
        match res {
            Ok(lr) => lr,
            Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe fn notchie_wnd_proc_inner(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<NotchieWndState>;
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_NOTCHIE_SYNC if !ptr.is_null() => {
                apply_mailbox_sync(hwnd, &*ptr);
                LRESULT(0)
            }
            WM_NOTCHIE_SHUTDOWN => {
                if !ptr.is_null() {
                    if let Ok(st) = (&*ptr).try_borrow() {
                        st.shared.hwnd_raw.store(0, Ordering::SeqCst);
                    }
                }
                let _ = KillTimer(hwnd, TIMER_NOTCHIE_ANIM_ID);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DROPFILES if !ptr.is_null() => {
                handle_drop_files(hwnd, &*ptr, wparam);
                LRESULT(0)
            }
            WM_NCHITTEST if !ptr.is_null() => {
                let cell = &*ptr;
                let expand_t = match cell.try_borrow() {
                    Ok(st) if st.desired_visible => st.anim.expand_t(),
                    _ => return LRESULT(HTTRANSPARENT as isize),
                };
                let mut wr = RECT::default();
                if GetWindowRect(hwnd, &mut wr).is_err() {
                    return LRESULT(HTTRANSPARENT as isize);
                }
                let screen_x = (lparam.0 & 0xFFFF) as i16 as i32;
                let screen_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let dpi = notchie_dpi(hwnd);
                let (dx, dy) = window_px_to_notchie_dip(screen_x - wr.left, screen_y - wr.top, dpi);
                if is_inside_notchie_surface(expand_t, dx, dy) {
                    LRESULT(HTCLIENT as isize)
                } else {
                    LRESULT(HTTRANSPARENT as isize)
                }
            }
            WM_SETCURSOR if !ptr.is_null() => {
                if ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                    let is_hand = (&*ptr)
                        .try_borrow()
                        .map(|st| !st.expanded || st.hover_hit.is_interactive())
                        .unwrap_or(false);
                    let cur_id = if is_hand { IDC_HAND } else { IDC_ARROW };
                    if let Ok(cur) = LoadCursorW(None, cur_id) {
                        let _ = SetCursor(cur);
                        return LRESULT(1);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_MOUSEMOVE if !ptr.is_null() => {
                let cell = &*ptr;
                let dpi = notchie_dpi(hwnd);
                let px_x = (lparam.0 & 0xFFFF) as i16 as i32;
                let px_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let (dx, dy) = window_px_to_notchie_dip(px_x, px_y, dpi);

                let (need_track, need_repaint) = {
                    let Ok(mut st) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    let inside = is_inside_notchie_surface(st.anim.expand_t(), dx, dy);
                    let mut track_now = false;
                    if inside && !st.mouse_tracked {
                        st.mouse_tracked = true;
                        track_now = true;
                    }
                    st.anim.set_hovered(inside);
                    let next_hit = if inside {
                        hit_test_notchie_with_call(
                            st.expanded,
                            st.active_tab,
                            st.snapshot.call_ringing,
                            dx,
                            dy,
                        )
                    } else {
                        NotchieHit::None
                    };
                    let hit_changed = st.hover_hit != next_hit;
                    st.hover_hit = next_hit;
                    (track_now, hit_changed)
                };

                if need_track {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }

                let snapped = sync_anim_timer(hwnd, cell);
                if need_repaint || snapped {
                    render_and_present(hwnd, cell, false);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE if !ptr.is_null() => {
                let cell = &*ptr;
                let had_hit = {
                    let Ok(mut st) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    let was_hot = st.hover_hit.is_interactive();
                    st.mouse_tracked = false;
                    st.hover_hit = NotchieHit::None;
                    st.anim.set_hovered(false);
                    was_hot
                };
                let snapped = sync_anim_timer(hwnd, cell);
                if had_hit || snapped {
                    render_and_present(hwnd, cell, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP if !ptr.is_null() => {
                let cell = &*ptr;
                let dpi = notchie_dpi(hwnd);
                let px_x = (lparam.0 & 0xFFFF) as i16 as i32;
                let px_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

                let (need_render, action_to_emit) = {
                    let Ok(mut st) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    let hit = hit_test_notchie_px_with_call(
                        st.expanded,
                        st.active_tab,
                        st.snapshot.call_ringing,
                        px_x,
                        px_y,
                        dpi,
                    );
                    match hit {
                        NotchieHit::None => (false, None),
                        NotchieHit::ExpandPill => {
                            st.expanded = true;
                            if st.snapshot.call_ringing {
                                st.active_tab = NotchieTab::Phone;
                            }
                            st.hover_hit = NotchieHit::None;
                            st.anim.set_expanded(true);
                            (true, None)
                        }
                        NotchieHit::Collapse => {
                            st.expanded = false;
                            st.hover_hit = NotchieHit::None;
                            st.anim.set_expanded(false);
                            (true, None)
                        }
                        NotchieHit::SelectTab(tab) => {
                            let changed = st.active_tab != tab;
                            st.active_tab = tab;
                            (changed, None)
                        }
                        NotchieHit::OpenDashboard => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::OpenDashboard)))
                        }
                        NotchieHit::MediaPrev => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::MediaPrev)))
                        }
                        NotchieHit::MediaPlayPause => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::MediaPlayPause)))
                        }
                        NotchieHit::MediaNext => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::MediaNext)))
                        }
                        NotchieHit::ToggleMute => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::ToggleMute)))
                        }
                        NotchieHit::ShelfSend => {
                            let act = st.shelf.send_action();
                            let cb = Arc::clone(&st.on_action);
                            (false, act.map(|a| (cb, a)))
                        }
                        NotchieHit::ShelfKvmFlick => {
                            let files = st.shelf.files().to_vec();
                            if files.is_empty() {
                                (false, None)
                            } else {
                                let _ = crate::kvm::queue_kvm_flick_files(files.clone());
                                let cb = Arc::clone(&st.on_action);
                                (false, Some((cb, NotchieAction::ShelfKvmFlick(files))))
                            }
                        }
                        NotchieHit::ShelfQr => {
                            let act = st.shelf.qr_action();
                            let cb = Arc::clone(&st.on_action);
                            (false, act.map(|a| (cb, a)))
                        }
                        NotchieHit::ShelfClear => {
                            let had_any = !st.shelf.is_empty() || st.shelf.last_error().is_some();
                            st.shelf.clear();
                            (had_any, None)
                        }
                        NotchieHit::PhoneRing => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::PhoneRingToggle)))
                        }
                        NotchieHit::PhoneDnd => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::PhoneDndToggle)))
                        }
                        NotchieHit::PhoneTorch => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::PhoneTorchToggle)))
                        }
                        NotchieHit::PhoneCallAnswer => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::PhoneCallAnswer)))
                        }
                        NotchieHit::PhoneCallReject => {
                            let cb = Arc::clone(&st.on_action);
                            (false, Some((cb, NotchieAction::PhoneCallReject)))
                        }
                    }
                };

                let snapped = sync_anim_timer(hwnd, cell);
                if need_render || snapped {
                    render_and_present(hwnd, cell, false);
                }
                if let Some((cb, action)) = action_to_emit {
                    cb(action);
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_NOTCHIE_ANIM_ID && !ptr.is_null() => {
                let cell = &*ptr;
                let (should_render, should_kill) = {
                    let Ok(mut st) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    if !st.desired_visible {
                        st.anim.reset();
                        let kill = st.anim_timer_active;
                        st.anim_timer_active = false;
                        st.last_anim_tick = None;
                        (false, kill)
                    } else {
                        let now = Instant::now();
                        let dt_ms = st
                            .last_anim_tick
                            .map(|prev| {
                                (now.saturating_duration_since(prev).as_secs_f32() * 1000.0)
                                    .clamp(0.0, NOTCHIE_ANIM_DURATION_MS)
                            })
                            .unwrap_or(NOTCHIE_ANIM_INTERVAL_MS as f32);
                        st.last_anim_tick = Some(now);
                        let still_animating = st.anim.advance(dt_ms);
                        let kill = !still_animating && st.anim_timer_active;
                        if kill {
                            st.anim_timer_active = false;
                            st.last_anim_tick = None;
                        }
                        (true, kill)
                    }
                };
                if should_kill {
                    let _ = KillTimer(hwnd, TIMER_NOTCHIE_ANIM_ID);
                }
                if should_render {
                    render_and_present(hwnd, cell, false);
                }
                LRESULT(0)
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE if !ptr.is_null() => {
                let cell = &*ptr;
                let is_visible = cell
                    .try_borrow()
                    .map(|st| st.desired_visible)
                    .unwrap_or(false);
                if is_visible {
                    render_and_present(hwnd, cell, true);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(hwnd, TIMER_NOTCHIE_ANIM_ID);
                DragAcceptFiles(hwnd, false);
                if !ptr.is_null() {
                    let cell = &*ptr;
                    if let Ok(mut st) = cell.try_borrow_mut() {
                        st.shared.hwnd_raw.store(0, Ordering::SeqCst);
                        st.anim_timer_active = false;
                        st.last_anim_tick = None;
                        st.visible = false;
                    }
                }
                PostQuitMessage(0);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_NCDESTROY => {
                let _ = KillTimer(hwnd, TIMER_NOTCHIE_ANIM_ID);
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    // SAFETY: Reclaims the `Box` allocated in `run_notchie_thread`.
                    drop(Box::from_raw(ptr));
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_pairwise_disjoint(rects: &[NotchieRect], max_w: f32, max_h: f32) {
        for (i, &r) in rects.iter().enumerate() {
            assert!(r.x >= 0.0 && r.y >= 0.0, "rect {i} has negative origin: {r:?}");
            assert!(r.w > 0.0 && r.h > 0.0, "rect {i} has non-positive size: {r:?}");
            assert!(
                r.x + r.w <= max_w && r.y + r.h <= max_h,
                "rect {i} exceeds bounds ({max_w}x{max_h}): {r:?}"
            );
            for (j, &other) in rects.iter().enumerate().skip(i + 1) {
                assert!(
                    !r.overlaps(other),
                    "rect {i} ({r:?}) overlaps rect {j} ({other:?})"
                );
            }
        }
    }

    #[test]
    fn expanded_layout_rects_have_zero_overlap_across_all_three_tabs() {
        let top_bar = [
            RECT_TAB_MUSIC,
            RECT_TAB_SHELF,
            RECT_TAB_PHONE,
            RECT_OPEN_DASHBOARD,
            RECT_COLLAPSE,
        ];
        assert_pairwise_disjoint(&top_bar, NOTCHIE_EXPANDED_W, NOTCHIE_EXPANDED_H);

        let music_all = [
            RECT_TAB_MUSIC,
            RECT_TAB_SHELF,
            RECT_TAB_PHONE,
            RECT_OPEN_DASHBOARD,
            RECT_COLLAPSE,
            RECT_MUSIC_ALBUM,
            RECT_MUSIC_WAVEFORM,
            RECT_MUSIC_PREV,
            RECT_MUSIC_PLAY_PAUSE,
            RECT_MUSIC_NEXT,
            RECT_MUSIC_MUTE,
            RECT_MUSIC_VOL_PILL,
        ];
        assert_pairwise_disjoint(&music_all, NOTCHIE_EXPANDED_W, NOTCHIE_EXPANDED_H);

        let shelf_all = [
            RECT_TAB_MUSIC,
            RECT_TAB_SHELF,
            RECT_TAB_PHONE,
            RECT_OPEN_DASHBOARD,
            RECT_COLLAPSE,
            RECT_CONTENT_WELL,
            RECT_SHELF_SEND,
            RECT_SHELF_KVM_FLICK,
            RECT_SHELF_QR,
            RECT_SHELF_CLEAR,
        ];
        assert_pairwise_disjoint(&shelf_all, NOTCHIE_EXPANDED_W, NOTCHIE_EXPANDED_H);

        let phone_all = [
            RECT_TAB_MUSIC,
            RECT_TAB_SHELF,
            RECT_TAB_PHONE,
            RECT_OPEN_DASHBOARD,
            RECT_COLLAPSE,
            RECT_CONTENT_WELL,
            RECT_PHONE_RING,
            RECT_PHONE_DND,
            RECT_PHONE_TORCH,
        ];
        assert_pairwise_disjoint(&phone_all, NOTCHIE_EXPANDED_W, NOTCHIE_EXPANDED_H);

        let phone_ringing_all = [
            RECT_TAB_MUSIC,
            RECT_TAB_SHELF,
            RECT_TAB_PHONE,
            RECT_OPEN_DASHBOARD,
            RECT_COLLAPSE,
            RECT_CONTENT_WELL,
            RECT_PHONE_CALL_ANSWER,
            RECT_PHONE_CALL_REJECT,
        ];
        assert_pairwise_disjoint(&phone_ringing_all, NOTCHIE_EXPANDED_W, NOTCHIE_EXPANDED_H);
    }

    #[test]
    fn hit_testing_covers_compact_pill_all_three_tabs_and_multi_dpi() {
        for dpi in [96_u32, 120, 144, 192] {
            let scale = (dpi as f32) / 96.0;
            let to_px = |dip: f32| -> i32 { ((dip + SHADOW_PAD_DIP) * scale).round() as i32 };
            let center_px = |r: NotchieRect| -> (i32, i32) {
                (to_px(r.x + r.w * 0.5), to_px(r.y + r.h * 0.5))
            };

            // Outer soft-shadow padding and clipped capsule corner return `None`.
            let pad_mid = ((SHADOW_PAD_DIP * 0.5) * scale).round() as i32;
            assert_eq!(
                hit_test_notchie_px(false, NotchieTab::Music, pad_mid, to_px(16.0), dpi),
                NotchieHit::None
            );
            assert_eq!(
                hit_test_notchie_px(false, NotchieTab::Music, to_px(0.5), to_px(0.5), dpi),
                NotchieHit::None
            );

            // Compact pill expands on click anywhere inside capsule.
            assert_eq!(
                hit_test_notchie_px(false, NotchieTab::Music, to_px(118.0), to_px(16.0), dpi),
                NotchieHit::ExpandPill
            );

            // Top bar tabs, Open Dashboard, and Collapse.
            let (x, y) = center_px(RECT_TAB_MUSIC);
            assert_eq!(
                hit_test_notchie_px(true, NotchieTab::Phone, x, y, dpi),
                NotchieHit::SelectTab(NotchieTab::Music)
            );
            let (x, y) = center_px(RECT_TAB_SHELF);
            assert_eq!(
                hit_test_notchie_px(true, NotchieTab::Music, x, y, dpi),
                NotchieHit::SelectTab(NotchieTab::FileShelf)
            );
            let (x, y) = center_px(RECT_TAB_PHONE);
            assert_eq!(
                hit_test_notchie_px(true, NotchieTab::Music, x, y, dpi),
                NotchieHit::SelectTab(NotchieTab::Phone)
            );
            let (x, y) = center_px(RECT_OPEN_DASHBOARD);
            assert_eq!(
                hit_test_notchie_px(true, NotchieTab::Music, x, y, dpi),
                NotchieHit::OpenDashboard
            );
            let (x, y) = center_px(RECT_COLLAPSE);
            assert_eq!(
                hit_test_notchie_px(true, NotchieTab::Music, x, y, dpi),
                NotchieHit::Collapse
            );

            // Tab 0: Music buttons.
            for (rc, expected) in [
                (RECT_MUSIC_PREV, NotchieHit::MediaPrev),
                (RECT_MUSIC_PLAY_PAUSE, NotchieHit::MediaPlayPause),
                (RECT_MUSIC_NEXT, NotchieHit::MediaNext),
                (RECT_MUSIC_MUTE, NotchieHit::ToggleMute),
            ] {
                let (x, y) = center_px(rc);
                assert_eq!(
                    hit_test_notchie_px(true, NotchieTab::Music, x, y, dpi),
                    expected
                );
            }

            // Tab 1: File Shelf buttons.
            for (rc, expected) in [
                (RECT_SHELF_SEND, NotchieHit::ShelfSend),
                (RECT_SHELF_QR, NotchieHit::ShelfQr),
                (RECT_SHELF_CLEAR, NotchieHit::ShelfClear),
            ] {
                let (x, y) = center_px(rc);
                assert_eq!(
                    hit_test_notchie_px(true, NotchieTab::FileShelf, x, y, dpi),
                    expected
                );
            }

            // Tab 2: Phone buttons.
            for (rc, expected) in [
                (RECT_PHONE_RING, NotchieHit::PhoneRing),
                (RECT_PHONE_DND, NotchieHit::PhoneDnd),
                (RECT_PHONE_TORCH, NotchieHit::PhoneTorch),
            ] {
                let (x, y) = center_px(rc);
                assert_eq!(
                    hit_test_notchie_px(true, NotchieTab::Phone, x, y, dpi),
                    expected
                );
            }
        }
    }

    #[test]
    fn animation_eases_out_reverses_smoothly_and_settles_to_zero_cpu_idle() {
        let mut anim = NotchieAnimState::new();
        assert!(!anim.is_animating());
        assert!(anim.expand_t().abs() < 1e-5);
        assert!(anim.hover_t().abs() < 1e-5);

        anim.set_expanded(true);
        assert!(anim.is_animating());
        assert!(anim.advance(75.0));
        // Cubic ease-out at t=0.5 is 1 - 0.5^3 = 0.875.
        assert!((anim.expand_t() - 0.875).abs() < 1e-3);

        // Completing remaining 75ms settles cleanly to 1.0 and disarms animation.
        assert!(!anim.advance(75.0));
        assert!(!anim.is_animating());
        assert!((anim.expand_t() - 1.0).abs() < 1e-5);

        // Re-setting same target must not re-arm timer.
        anim.set_expanded(true);
        assert!(!anim.is_animating());

        // Mid-flight collapse reversal is continuous (no jump) and settles to 0.0.
        anim.set_expanded(false);
        assert!(anim.advance(32.0));
        let mid = anim.expand_t();
        assert!(mid > 0.0 && mid < 1.0);
        anim.set_expanded(true);
        assert!((anim.expand_t() - mid).abs() < 1e-5);
        for _ in 0..10 {
            anim.advance(16.0);
        }
        assert!(!anim.is_animating());
        assert!((anim.expand_t() - 1.0).abs() < 1e-5);

        // Reset immediately returns to 0% idle.
        anim.set_hovered(true);
        anim.reset();
        assert!(!anim.is_animating());
        assert!(anim.hover_t().abs() < 1e-5);
        assert!(anim.expand_t().abs() < 1e-5);
    }

    #[test]
    fn shelf_enforces_cap_deduplication_actions_and_clear() {
        let mut shelf = NotchieShelf::new();
        assert!(shelf.is_empty());
        assert_eq!(shelf.send_action(), None);
        assert_eq!(shelf.qr_action(), None);

        // Adding 10 paths including duplicates caps strictly at MAX_SHELF_FILES (8).
        let mut input: Vec<PathBuf> = (0..10)
            .map(|i| PathBuf::from(format!("C:\\temp\\doc_{i}.pdf")))
            .collect();
        input.insert(1, PathBuf::from("C:\\temp\\doc_0.pdf"));

        let added = shelf.push_validated(input);
        assert_eq!(added, MAX_SHELF_FILES);
        assert_eq!(shelf.len(), MAX_SHELF_FILES);
        assert_eq!(
            shelf.qr_action(),
            Some(NotchieAction::ShelfQrShareFile(PathBuf::from(
                "C:\\temp\\doc_0.pdf"
            )))
        );
        match shelf.send_action() {
            Some(NotchieAction::ShelfSendFiles(list)) => assert_eq!(list.len(), MAX_SHELF_FILES),
            other => panic!("expected ShelfSendFiles, got {other:?}"),
        }
        assert_eq!(
            shelf.names_summary(),
            "doc_0.pdf, doc_1.pdf, doc_2.pdf (+5)"
        );

        // Extra drops while full are ignored cleanly.
        assert_eq!(
            shelf.push_validated(vec![PathBuf::from("C:\\temp\\extra.png")]),
            0
        );
        assert_eq!(shelf.len(), MAX_SHELF_FILES);

        // Clear empties shelf and error state.
        shelf.set_error("blocked".to_owned());
        assert_eq!(shelf.last_error(), Some("blocked"));
        shelf.clear();
        assert!(shelf.is_empty());
        assert_eq!(shelf.last_error(), None);
        assert_eq!(shelf.send_action(), None);
        assert_eq!(shelf.qr_action(), None);
    }

    #[test]
    fn formatting_accent_fallback_and_sanitization_are_safe() {
        assert_eq!(resolve_accent_rgb(0, false), (0x6E, 0xB5, 0xFF));
        assert_eq!(resolve_accent_rgb(0, true), (0x0A, 0x66, 0xD6));
        assert_eq!(resolve_accent_rgb(0xFF_34_C7_59, false), (0x34, 0xC7, 0x59));

        assert_eq!(format_battery_badge(82, true), "82%⚡");
        assert_eq!(format_battery_badge(82, false), "82%");
        assert_eq!(format_battery_badge(150, true), "100%⚡");

        // Strips control chars and Unicode Bidi overrides cleanly.
        assert_eq!(
            sanitize_notchie_text(" \u{202E}Hello\r\nWorld\u{2066} ", 20),
            "HelloWorld"
        );
        assert_eq!(sanitize_notchie_text("ABCDEFGHIJ", 5), "ABCDE…");
    }

    #[test]
    fn light_mode_accents_meet_wcag_aa_contrast_for_all_six_presets_and_custom_pastels() {
        const LIGHT_GLASS_TOP: (u8, u8, u8) = (0xFC, 0xFD, 0xFF);
        const WHITE: (u8, u8, u8) = (0xFF, 0xFF, 0xFF);
        const DARK_INK: (u8, u8, u8) = (0x10, 0x11, 0x14);

        let presets: [(&str, u32, (u8, u8, u8)); 6] = [
            ("Sky", 0x6E_B5_FF, (0x0A, 0x66, 0xD6)),
            ("Indigo", 0x81_8C_F8, (0x43, 0x38, 0xCA)),
            ("Emerald", 0x34_D3_99, (0x04, 0x78, 0x57)),
            ("Amber", 0xFB_BF_24, (0xB4, 0x53, 0x09)),
            ("Rose", 0xFB_71_85, (0xBE, 0x12, 0x3C)),
            ("Violet", 0xA7_8B_FA, (0x6D, 0x28, 0xD9)),
        ];

        for (name, dark_hex, expected_light) in presets {
            // Even when a caller passes the Dark pastel hex with `is_light = true`,
            // Notchie resolves it to the WCAG AA Light variant.
            let light_rgb = resolve_accent_rgb(dark_hex, true);
            assert_eq!(light_rgb, expected_light, "{name} light mapping mismatch");

            let cr_surface = wcag_contrast_ratio(light_rgb, LIGHT_GLASS_TOP);
            assert!(
                cr_surface >= 4.5,
                "{name} light accent {light_rgb:?} failed WCAG AA vs #FCFDFF: {cr_surface:.2}:1"
            );
            let cr_white = wcag_contrast_ratio(light_rgb, WHITE);
            assert!(
                cr_white >= 4.6,
                "{name} light accent {light_rgb:?} failed >= 4.6:1 vs #FFFFFF: {cr_white:.2}:1"
            );

            // Solid accent pills in Light Mode always use white `#FFFFFF` ink with >= 4.6:1 contrast.
            let light_ink = resolve_accent_ink_rgb(light_rgb, true);
            assert_eq!(light_ink, WHITE, "{name} light accent_ink must be #FFFFFF");
            assert!(wcag_contrast_ratio(light_rgb, light_ink) >= 4.6);

            // Solid accent pills in Dark Mode use `#101114` ink on all 6 bright pastels with >= 4.5:1 contrast.
            let dark_rgb = resolve_accent_rgb(dark_hex, false);
            let dark_ink = resolve_accent_ink_rgb(dark_rgb, false);
            assert_eq!(
                dark_ink, DARK_INK,
                "{name} dark pastel accent_ink must be #101114"
            );
            let cr_dark_ink = wcag_contrast_ratio(dark_rgb, dark_ink);
            assert!(
                cr_dark_ink >= 4.5,
                "{name} dark pastel {dark_rgb:?} vs #101114 contrast too low: {cr_dark_ink:.2}:1"
            );
        }

        // Arbitrary bright custom hexes in Light Mode must iteratively darken until >= 4.6:1 vs #FFFFFF
        // (and >= 4.5:1 vs #FCFDFF).
        for raw_hex in [0xFF_FF_FF, 0xFF_EE_88, 0x34_C7_59, 0xD9_77_06, 0x99_99_99] {
            let darkened = resolve_accent_rgb(raw_hex, true);
            let cr_white = wcag_contrast_ratio(darkened, WHITE);
            let cr_surface = wcag_contrast_ratio(darkened, LIGHT_GLASS_TOP);
            assert!(
                cr_white >= 4.6 && cr_surface >= 4.5,
                "custom light hex #{raw_hex:06X} -> {darkened:?} contrast too low (white={cr_white:.2}, surface={cr_surface:.2})"
            );
        }
    }

    #[test]
    fn fixed_max_dib_covers_all_animation_frames_without_reallocation() {
        for dpi in [96_u32, 120, 144, 192] {
            let (max_w, max_h) = notchie_max_dib_size_px(dpi);
            assert!(max_w > 0 && max_h > 0);
            for step in 0..=20 {
                let expand_t = (step as f32) / 20.0;
                let (w, h) = notchie_window_size_px(expand_t, dpi);
                assert!(
                    w <= max_w && h <= max_h,
                    "dpi={dpi} t={expand_t}: animated {w}x{h} exceeds fixed max DIB {max_w}x{max_h}"
                );
            }
        }
        // DPI change strictly changes the allocated max DIB size.
        assert_ne!(notchie_max_dib_size_px(96), notchie_max_dib_size_px(144));
    }
}
