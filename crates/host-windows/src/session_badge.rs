//! Native Win32 + Direct2D Fluent Glass floating session indicator badge displayed on the
//! controlled PC whenever a remote peer is actively controlling or observing this machine.
//!
//! - Anti-aliased translucent **Fluent Glass** rendering via `WS_EX_LAYERED` +
//!   `UpdateLayeredWindow(ULW_ALPHA, AC_SRC_ALPHA)` over a premultiplied 32bpp DIB section
//!   (`D2D1_ALPHA_MODE_PREMULTIPLIED` + `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`) with a soft
//!   external drop shadow (`SHADOW_PAD_DIP`) and zero jagged GDI regions.
//! - Uses `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` +
//!   `MA_NOACTIVATE` so it never steals keyboard focus.
//! - Smooth 60 FPS `150ms` ease-out micro-animations for hover elevation/veil and card
//!   expand/collapse, strictly **Quiet-When-Idle** (`SetTimer` runs ONLY while transitioning
//!   and is immediately stopped via `KillTimer` on settle, hide, or destroy → 0% CPU at rest).
//! - Clicking the pill expands a Fluent Glass details card showing **Dispositivo**, **IP**,
//!   **Posizione**, **Modalità**, and 1-click **Kick ospite** / **Kick & Blocca (5m)** actions.

use std::sync::Arc;

use crate::i18n::{pick, tr};

/// Metadata shown in the floating controlled-PC session badge and its expanded details popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSessionBadgeInfo {
    pub client_name: String,
    pub client_ip: String,
    pub client_platform: String,
    pub view_only: bool,
    pub location: String,
    /// Total simultaneous connected clients (`1..=4`). `0` or `1` renders single-client wording.
    pub connected_count: u8,
    /// Names of all connected clients (populated in multi-client sessions).
    pub client_names: Vec<String>,
}

impl RemoteSessionBadgeInfo {
    pub fn pill_text(&self) -> String {
        if self.connected_count > 1 {
            let names: Vec<String> = self
                .client_names
                .iter()
                .take(3)
                .map(|n| sanitize_badge_label(n, 14))
                .collect();
            let list = if names.is_empty() {
                sanitize_badge_label(&self.client_name, 16)
            } else {
                names.join(", ")
            };
            return pick(
                format!("{} connessi ({list})", self.connected_count),
                format!("{} connected ({list})", self.connected_count),
            );
        }
        let name = sanitize_badge_label(&self.client_name, 24);
        if self.view_only {
            pick(format!("Osservato da {name}"), format!("Viewed by {name}"))
        } else {
            pick(
                format!("Controllato da {name}"),
                format!("Controlled by {name}"),
            )
        }
    }

    pub fn device_display(&self) -> String {
        if self.connected_count > 1 && !self.client_names.is_empty() {
            let list: Vec<String> = self
                .client_names
                .iter()
                .take(4)
                .map(|n| sanitize_badge_label(n, 14))
                .collect();
            return pick(
                format!("{} ospiti: {}", self.connected_count, list.join(", ")),
                format!("{} guests: {}", self.connected_count, list.join(", ")),
            );
        }
        let name = sanitize_badge_label(&self.client_name, 30);
        let plat = sanitize_badge_label(&self.client_platform, 14);
        if plat.is_empty() {
            name
        } else {
            format!("{name} ({plat})")
        }
    }
}

fn sanitize_badge_label(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in raw.trim().chars() {
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
        count += 1;
    }
    if out.is_empty() {
        tr("Dispositivo remoto").to_owned()
    } else {
        out
    }
}

/// Logical DIP layout metrics shared between renderer, hit-testing, and unit tests.
pub const BADGE_PILL_W: f32 = 312.0;
pub const BADGE_PILL_H: f32 = 34.0;
pub const BADGE_CARD_W: f32 = 336.0;
pub const BADGE_CARD_H: f32 = 204.0;
/// Outer soft-shadow padding in DIPs added symmetrically around all 4 sides of the layered window.
pub const SHADOW_PAD_DIP: f32 = 8.0;
/// Visual top offset of the visible glass surface from the top edge of the primary monitor (DIP).
pub const BADGE_TOP_MARGIN_DIP: f32 = 10.0;
/// Duration of Fluent hover and expand/collapse ease-out transitions in milliseconds.
pub const BADGE_ANIM_DURATION_MS: f32 = 150.0;

const PILL_CORNER_RADIUS_DIP: f32 = 16.5;
const CARD_CORNER_RADIUS_DIP: f32 = 14.0;
const ANIM_SETTLE_EPSILON: f32 = 1e-4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BadgeRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl BadgeRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// 1-click inline `Kick` pill right on the collapsed floating badge (kicks guest immediately).
pub const RECT_PILL_KICK: BadgeRect = BadgeRect::new(258.0, 5.0, 48.0, 24.0);
pub const RECT_CARD_CLOSE: BadgeRect = BadgeRect::new(300.0, 10.0, 24.0, 24.0);
/// Left button in expanded details card: immediate kick (`Kick ospite`).
pub const RECT_CARD_KICK: BadgeRect = BadgeRect::new(14.0, 158.0, 146.0, 32.0);
/// Right button in expanded details card: immediate kick + 5-minute reconnect ban (`Kick & Blocca 5m`).
pub const RECT_CARD_KICK_BLOCK: BadgeRect = BadgeRect::new(168.0, 158.0, 154.0, 32.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeKickMode {
    KickNow,
    KickAndBlock5m,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeClickAction {
    ToggleExpand,
    Collapse,
    Kick(BadgeKickMode),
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

/// Visible Fluent Glass surface dimensions `(width, height)` in DIPs at animation factor `expand_t`.
pub fn badge_surface_size_dip(expand_t: f32) -> (f32, f32) {
    let t = expand_t.clamp(0.0, 1.0);
    (
        lerp_f32(BADGE_PILL_W, BADGE_CARD_W, t),
        lerp_f32(BADGE_PILL_H, BADGE_CARD_H, t),
    )
}

/// Outer layered window dimensions `(width, height)` in DIPs including symmetric `SHADOW_PAD_DIP`.
pub fn badge_window_size_dip(expand_t: f32) -> (f32, f32) {
    let (surf_w, surf_h) = badge_surface_size_dip(expand_t);
    (
        surf_w + 2.0 * SHADOW_PAD_DIP,
        surf_h + 2.0 * SHADOW_PAD_DIP,
    )
}

/// Outer layered window dimensions `(px_w, px_h)` in physical pixels at the given monitor `dpi`.
pub fn badge_window_size_px(expand_t: f32, dpi: u32) -> (i32, i32) {
    let safe_dpi = if dpi == 0 { 96 } else { dpi };
    let scale = (safe_dpi as f32) / 96.0;
    let (win_w, win_h) = badge_window_size_dip(expand_t);
    (
        (win_w * scale).round().max(1.0) as i32,
        (win_h * scale).round().max(1.0) as i32,
    )
}

/// Converts layered-window client physical pixel coordinates `(px_x, px_y)` into badge
/// surface-local DIP coordinates `(dx, dy)` by accounting for monitor `dpi` and `SHADOW_PAD_DIP`.
pub fn window_px_to_badge_dip(px_x: i32, px_y: i32, dpi: u32) -> (f32, f32) {
    let safe_dpi = if dpi == 0 { 96 } else { dpi };
    let scale = (safe_dpi as f32) / 96.0;
    (
        (px_x as f32) / scale - SHADOW_PAD_DIP,
        (px_y as f32) / scale - SHADOW_PAD_DIP,
    )
}

/// Returns `true` iff surface-local DIP point `(dx, dy)` lies inside the anti-aliased rounded
/// glass pill/card contour at `expand_t` (excluding the outer soft-shadow halo and curved corners).
pub fn is_inside_badge_surface(expand_t: f32, dx: f32, dy: f32) -> bool {
    let t = expand_t.clamp(0.0, 1.0);
    let (w, h) = badge_surface_size_dip(t);
    if dx < 0.0 || dy < 0.0 || dx > w || dy > h {
        return false;
    }
    let r = lerp_f32(PILL_CORNER_RADIUS_DIP, CARD_CORNER_RADIUS_DIP, t).min(w * 0.5).min(h * 0.5);
    let cx = dx.clamp(r, w - r);
    let cy = dy.clamp(r, h - r);
    let ox = dx - cx;
    let oy = dy - cy;
    ox * ox + oy * oy <= r * r + 1e-3
}

/// Hit-tests surface-local DIP coordinates `(dx, dy)` inside the visible glass pill or card.
pub fn hit_test_badge(expanded: bool, dx: f32, dy: f32) -> BadgeClickAction {
    if !expanded {
        if RECT_PILL_KICK.contains(dx, dy) {
            BadgeClickAction::Kick(BadgeKickMode::KickNow)
        } else {
            BadgeClickAction::ToggleExpand
        }
    } else if RECT_CARD_KICK.contains(dx, dy) {
        BadgeClickAction::Kick(BadgeKickMode::KickNow)
    } else if RECT_CARD_KICK_BLOCK.contains(dx, dy) {
        BadgeClickAction::Kick(BadgeKickMode::KickAndBlock5m)
    } else {
        BadgeClickAction::Collapse
    }
}

/// Hit-tests layered-window DIP coordinates `(win_dx, win_dy)` (including `SHADOW_PAD_DIP`).
/// Returns `None` if the point lies in the transparent soft-shadow margin outside the glass edge.
#[cfg(test)]
pub fn hit_test_badge_window(expanded: bool, win_dx: f32, win_dy: f32) -> Option<BadgeClickAction> {
    let dx = win_dx - SHADOW_PAD_DIP;
    let dy = win_dy - SHADOW_PAD_DIP;
    let expand_t = if expanded { 1.0 } else { 0.0 };
    if !is_inside_badge_surface(expand_t, dx, dy) {
        return None;
    }
    Some(hit_test_badge(expanded, dx, dy))
}

/// Hit-tests layered-window physical pixel coordinates `(px_x, px_y)` at monitor `dpi`.
/// Returns `None` if the point lies outside the rounded glass surface.
pub fn hit_test_badge_px(
    expanded: bool,
    px_x: i32,
    px_y: i32,
    dpi: u32,
) -> Option<BadgeClickAction> {
    let (dx, dy) = window_px_to_badge_dip(px_x, px_y, dpi);
    let expand_t = if expanded { 1.0 } else { 0.0 };
    if !is_inside_badge_surface(expand_t, dx, dy) {
        return None;
    }
    Some(hit_test_badge(expanded, dx, dy))
}

/// Jump-free reversible `150ms` cubic ease-out channel in `0.0..=1.0`.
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
            elapsed_ms: BADGE_ANIM_DURATION_MS,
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
            self.elapsed_ms = BADGE_ANIM_DURATION_MS;
        } else {
            self.elapsed_ms = 0.0;
        }
    }

    fn advance(&mut self, dt_ms: f32) -> bool {
        if !self.is_animating() {
            self.value = self.target;
            self.from = self.target;
            self.elapsed_ms = BADGE_ANIM_DURATION_MS;
            return false;
        }
        let dt = dt_ms.max(0.0);
        self.elapsed_ms = (self.elapsed_ms + dt).min(BADGE_ANIM_DURATION_MS);
        let raw_t = if BADGE_ANIM_DURATION_MS > 0.0 {
            (self.elapsed_ms / BADGE_ANIM_DURATION_MS).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if raw_t >= 1.0 - ANIM_SETTLE_EPSILON {
            self.value = self.target;
            self.from = self.target;
            self.elapsed_ms = BADGE_ANIM_DURATION_MS;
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
        self.elapsed_ms = BADGE_ANIM_DURATION_MS;
    }

    fn reset(&mut self) {
        *self = Self::settled(0.0);
    }
}

/// Pure-Rust micro-animation controller driving Fluent Glass hover and expand/collapse transitions.
///
/// Designed for **Quiet-When-Idle** Win32 timers: `is_animating()` returns `false` the instant
/// both channels reach their targets so `KillTimer` executes immediately (0% CPU at rest).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BadgeAnimState {
    hover: EaseChannel,
    expand: EaseChannel,
}

impl Default for BadgeAnimState {
    fn default() -> Self {
        Self::new()
    }
}

impl BadgeAnimState {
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

    /// Advances active channels by `dt_ms` and returns `true` while at least one channel is
    /// still transitioning.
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

pub type BadgeDisconnectCallback = Arc<dyn Fn(BadgeKickMode) + Send + Sync>;

#[cfg(windows)]
pub use platform::HostSessionBadgeWindow;

#[cfg(not(windows))]
pub struct HostSessionBadgeWindow;

#[cfg(not(windows))]
impl HostSessionBadgeWindow {
    pub fn create(_on_disconnect: BadgeDisconnectCallback) -> Option<Self> {
        Some(Self)
    }

    pub fn update(&mut self, _info: Option<RemoteSessionBadgeInfo>) {}
}

#[cfg(windows)]
mod platform {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::OnceLock;
    use std::time::Instant;

    use windows::core::{w, PCWSTR};
    use windows::Foundation::Numerics::Matrix3x2;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
        D2D_POINT_2F, D2D_RECT_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory,
        ID2D1LinearGradientBrush, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
        D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
        D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
        D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
        DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
        DWRITE_WORD_WRAPPING_NO_WRAP,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
        SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::WM_MOUSELEAVE;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowLongPtrW,
        GetWindowRect, KillTimer, LoadCursorW, RegisterClassExW, SetCursor, SetTimer,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, UpdateLayeredWindow, GWLP_USERDATA,
        HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, IDC_HAND, MA_NOACTIVATE, SM_CXSCREEN,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WM_DESTROY,
        WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEACTIVATE,
        WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_TIMER, WNDCLASSEXW,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    use crate::i18n::{is_english, tr};

    use super::{
        badge_surface_size_dip, badge_window_size_px, hit_test_badge_px, is_inside_badge_surface,
        lerp_f32, window_px_to_badge_dip, BadgeAnimState, BadgeClickAction,
        BadgeDisconnectCallback, BadgeRect, RemoteSessionBadgeInfo, BADGE_ANIM_DURATION_MS,
        BADGE_CARD_W, BADGE_PILL_H, BADGE_TOP_MARGIN_DIP, CARD_CORNER_RADIUS_DIP,
        PILL_CORNER_RADIUS_DIP, RECT_CARD_CLOSE, RECT_CARD_KICK, RECT_CARD_KICK_BLOCK,
        RECT_PILL_KICK, SHADOW_PAD_DIP,
    };

    const TIMER_BADGE_ANIM_ID: usize = 1;
    const BADGE_ANIM_INTERVAL_MS: u32 = 16;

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

    fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
        let u = t.clamp(0.0, 1.0);
        D2D1_COLOR_F {
            r: a.r + (b.r - a.r) * u,
            g: a.g + (b.g - a.g) * u,
            b: a.b + (b.b - a.b) * u,
            a: a.a + (b.a - a.a) * u,
        }
    }

    // Windows 11 Fluent Glass palette (`rgba(12, 18, 32, 0.84)` translucent surface + frosted
    // white veil `0.06 -> 0.10` + crisp `0.16` 1px glass border + `0.24` specular top-highlight)
    const C_TRANSPARENT: D2D1_COLOR_F = rgba(0, 0, 0, 0.0);
    const C_GLASS_BASE: D2D1_COLOR_F = rgba(12, 18, 32, 0.84);
    const C_GLASS_TOP: D2D1_COLOR_F = rgba(15, 22, 39, 0.86);
    const C_GLASS_BOT: D2D1_COLOR_F = rgba(10, 15, 28, 0.84);
    const C_WELL_BG: D2D1_COLOR_F = rgba(6, 10, 20, 0.44);
    const C_WELL_BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.10);
    const C_DIVIDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.11);
    const C_ROW_DIVIDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.06);
    const C_CLOSE_HOVER_BG: D2D1_COLOR_F = rgba(255, 255, 255, 0.11);
    const C_CLOSE_HOVER_BORDER: D2D1_COLOR_F = rgba(255, 255, 255, 0.18);

    const C_CYAN: D2D1_COLOR_F = rgb(0x22, 0xD3, 0xEE);
    const C_CYAN_BRIGHT: D2D1_COLOR_F = rgb(0x67, 0xE8, 0xF9);
    const C_EMERALD: D2D1_COLOR_F = rgb(0x34, 0xD3, 0x99);
    const C_AMBER: D2D1_COLOR_F = rgb(0xFB, 0xBF, 0x24);

    const C_ROSE_TEXT: D2D1_COLOR_F = rgb(0xFD, 0xA4, 0xAF);
    const C_ROSE_GLASS_BG: D2D1_COLOR_F = rgba(244, 63, 94, 0.17);
    const C_ROSE_GLASS_HOV: D2D1_COLOR_F = rgba(244, 63, 94, 0.30);
    const C_ROSE_GLASS_BORDER: D2D1_COLOR_F = rgba(251, 113, 133, 0.38);
    const C_ROSE_GLASS_BORDER_HOV: D2D1_COLOR_F = rgba(251, 113, 133, 0.72);

    const C_CRIMSON_TOP: D2D1_COLOR_F = rgba(204, 34, 44, 0.90);
    const C_CRIMSON_BOT: D2D1_COLOR_F = rgba(162, 22, 32, 0.92);
    const C_CRIMSON_HOV_TOP: D2D1_COLOR_F = rgba(226, 42, 52, 0.95);
    const C_CRIMSON_HOV_BOT: D2D1_COLOR_F = rgba(185, 28, 38, 0.96);
    const C_CRIMSON_BORDER: D2D1_COLOR_F = rgba(252, 165, 165, 0.56);
    const C_CRIMSON_BORDER_HOV: D2D1_COLOR_F = rgba(254, 202, 202, 0.80);

    const C_TEXT_PRIMARY: D2D1_COLOR_F = rgb(0xF8, 0xFA, 0xFC);
    const C_TEXT_MUTED: D2D1_COLOR_F = rgb(0x94, 0xA3, 0xB8);

    unsafe fn create_dc_rt(factory: &ID2D1Factory, dpi: u32) -> Option<ID2D1DCRenderTarget> {
        let dpi_f = (dpi.clamp(96, 384)) as f32;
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

    struct BadgeGfx {
        d2d_factory: ID2D1Factory,
        rt: ID2D1DCRenderTarget,
        brush: ID2D1SolidColorBrush,
        fmt_pill: IDWriteTextFormat,
        fmt_header: IDWriteTextFormat,
        fmt_label: IDWriteTextFormat,
        fmt_value: IDWriteTextFormat,
        fmt_mono: IDWriteTextFormat,
        fmt_btn: IDWriteTextFormat,
        mem_dc: HDC,
        bmp: HBITMAP,
        old_bmp: HGDIOBJ,
        buf_w: i32,
        buf_h: i32,
    }

    impl BadgeGfx {
        fn new() -> Option<Self> {
            let d2d_factory: ID2D1Factory =
                unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }.ok()?;
            let dwrite: IDWriteFactory =
                unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok()?;
            let rt = unsafe { create_dc_rt(&d2d_factory, 96) }?;
            let brush = unsafe { rt.CreateSolidColorBrush(&C_TEXT_PRIMARY, None) }.ok()?;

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
                fmt_pill: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    12.5,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                fmt_header: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_BOLD,
                    10.5,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                fmt_label: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_MEDIUM,
                    11.5,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                fmt_value: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    12.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                fmt_mono: make_fmt(
                    w!("Consolas"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    12.0,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                fmt_btn: make_fmt(
                    w!("Segoe UI"),
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    12.0,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                )?,
                mem_dc: HDC::default(),
                bmp: HBITMAP::default(),
                old_bmp: HGDIOBJ::default(),
                buf_w: 0,
                buf_h: 0,
            })
        }

        unsafe fn recreate_rt(&mut self, dpi: u32) -> bool {
            let Some(new_rt) = create_dc_rt(&self.d2d_factory, dpi) else {
                return false;
            };
            let Ok(new_brush) = new_rt.CreateSolidColorBrush(&C_TEXT_PRIMARY, None) else {
                return false;
            };
            self.rt = new_rt;
            self.brush = new_brush;
            true
        }

        unsafe fn ensure_dib(&mut self, w: i32, h: i32) -> Option<HDC> {
            if w <= 0 || h <= 0 {
                return None;
            }
            if !self.mem_dc.is_invalid() && self.buf_w == w && self.buf_h == h {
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
                    biWidth: w,
                    biHeight: -h, // top-down 32bpp premultiplied BGRA DIB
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
            self.buf_w = w;
            self.buf_h = h;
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
            }
        }

        unsafe fn draw_text(
            &self,
            text: &str,
            fmt: &IDWriteTextFormat,
            rc: BadgeRect,
            color: D2D1_COLOR_F,
        ) {
            if color.a <= 0.004 {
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

        unsafe fn draw_soft_shadow(&self, surf_w: f32, surf_h: f32, radius: f32, hover_t: f32) {
            // 4-layer concentric exterior shadow strokes strictly contained inside
            // `SHADOW_PAD_DIP = 8.0` (max outer reach: left/right 5.6, top 3.8, bottom 7.4).
            // Stroking around the perimeter avoids darkening behind the translucent 0.84 glass body.
            let lift = 1.0 + 0.16 * hover_t.clamp(0.0, 1.0);
            let layers = [
                (3.8_f32, 1.8_f32, 3.6_f32, 0.06_f32),
                (2.4, 1.3, 2.8, 0.11),
                (1.3, 0.8, 2.0, 0.17),
                (0.5, 0.4, 1.2, 0.24),
            ];
            for (offset, dy, stroke_w, base_a) in layers {
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: -offset,
                        top: -offset + dy,
                        right: surf_w + offset,
                        bottom: surf_h + offset + dy,
                    },
                    radiusX: radius + offset,
                    radiusY: radius + offset,
                };
                self.brush
                    .SetColor(&rgba(0, 0, 0, (base_a * lift).min(0.45)));
                self.rt
                    .DrawRoundedRectangle(&rr, &self.brush, stroke_w, None);
            }
        }

        unsafe fn draw_live_dot(&self, cx: f32, cy: f32, color: D2D1_COLOR_F, alpha_mul: f32) {
            let a = alpha_mul.clamp(0.0, 1.0);
            if a <= 0.004 {
                return;
            }
            self.brush.SetColor(&D2D1_COLOR_F {
                a: 0.15 * a,
                ..color
            });
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 7.8,
                    radiusY: 7.8,
                },
                &self.brush,
            );
            self.brush.SetColor(&D2D1_COLOR_F {
                a: 0.30 * a,
                ..color
            });
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 5.4,
                    radiusY: 5.4,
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
            // Tiny glass jewel specular highlight on live dot
            self.brush.SetColor(&rgba(255, 255, 255, 0.48 * a));
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx - 1.0,
                        y: cy - 1.0,
                    },
                    radiusX: 1.15,
                    radiusY: 1.15,
                },
                &self.brush,
            );
        }

        unsafe fn draw_pill_content(
            &self,
            args: &BadgePaintArgs<'_>,
            dot_color: D2D1_COLOR_F,
            alpha: f32,
        ) {
            let info = args.info;
            let hover_t = args.hover_t.clamp(0.0, 1.0);
            let hover_kick = args.hover_kick;

            self.draw_live_dot(17.0, BADGE_PILL_H * 0.5, dot_color, alpha);

            self.draw_text(
                &info.pill_text(),
                &self.fmt_pill,
                BadgeRect::new(29.0, 2.0, 204.0, 30.0),
                with_alpha_mul(C_TEXT_PRIMARY, alpha),
            );
            let chevron_color = lerp_color(
                C_TEXT_MUTED,
                if info.view_only { C_AMBER } else { C_CYAN_BRIGHT },
                0.45 + 0.55 * hover_t,
            );
            self.draw_text(
                "▾",
                &self.fmt_btn,
                BadgeRect::new(234.0, 2.0, 18.0, 30.0),
                with_alpha_mul(chevron_color, alpha),
            );

            // Crisp inline 1-click `Kick` pill button
            let kick_rc = D2D_RECT_F {
                left: RECT_PILL_KICK.x,
                top: RECT_PILL_KICK.y,
                right: RECT_PILL_KICK.x + RECT_PILL_KICK.w,
                bottom: RECT_PILL_KICK.y + RECT_PILL_KICK.h,
            };
            let pill_kick_rr = D2D1_ROUNDED_RECT {
                rect: kick_rc,
                radiusX: 12.0,
                radiusY: 12.0,
            };
            if hover_kick {
                if let Some(grad) = vertical_gradient(
                    &self.rt,
                    kick_rc,
                    with_alpha_mul(C_CRIMSON_HOV_TOP, alpha),
                    with_alpha_mul(C_CRIMSON_HOV_BOT, alpha),
                ) {
                    self.rt.FillRoundedRectangle(&pill_kick_rr, &grad);
                } else {
                    self.brush
                        .SetColor(&with_alpha_mul(C_CRIMSON_HOV_TOP, alpha));
                    self.rt.FillRoundedRectangle(&pill_kick_rr, &self.brush);
                }
            } else {
                self.brush
                    .SetColor(&with_alpha_mul(C_ROSE_GLASS_BG, alpha));
                self.rt.FillRoundedRectangle(&pill_kick_rr, &self.brush);
            }
            self.draw_top_rim(
                RECT_PILL_KICK.x + 8.0,
                RECT_PILL_KICK.x + RECT_PILL_KICK.w - 8.0,
                RECT_PILL_KICK.y + 1.0,
                (if hover_kick { 0.26 } else { 0.14 }) * alpha,
            );
            self.brush.SetColor(&with_alpha_mul(
                if hover_kick {
                    C_CRIMSON_BORDER_HOV
                } else {
                    C_ROSE_GLASS_BORDER
                },
                alpha,
            ));
            self.rt
                .DrawRoundedRectangle(&pill_kick_rr, &self.brush, 1.0, None);
            self.draw_text(
                "Kick",
                &self.fmt_btn,
                RECT_PILL_KICK,
                with_alpha_mul(
                    if hover_kick {
                        C_TEXT_PRIMARY
                    } else {
                        C_ROSE_TEXT
                    },
                    alpha,
                ),
            );
        }

        unsafe fn draw_card_content(
            &self,
            args: &BadgePaintArgs<'_>,
            accent: D2D1_COLOR_F,
            dot_color: D2D1_COLOR_F,
            alpha: f32,
        ) {
            let info = args.info;
            let hover_kick = args.hover_kick;
            let hover_kick_block = args.hover_kick_block;
            let hover_close = args.hover_close;
            // Soft tinted Fluent Glass header sheen
            let hdr_sheen = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 1.5,
                    top: 1.5,
                    right: BADGE_CARD_W - 1.5,
                    bottom: 41.0,
                },
                radiusX: 13.0,
                radiusY: 13.0,
            };
            self.brush.SetColor(&D2D1_COLOR_F {
                a: 0.055 * alpha,
                ..accent
            });
            self.rt.FillRoundedRectangle(&hdr_sheen, &self.brush);

            // Header: live dot + status title + close button
            self.draw_live_dot(19.0, 21.5, dot_color, alpha);
            let header_title = if info.view_only {
                tr("OSSERVAZIONE REMOTA ATTIVA")
            } else {
                tr("CONTROLLO REMOTO ATTIVO")
            };
            self.draw_text(
                header_title,
                &self.fmt_header,
                BadgeRect::new(33.0, 10.5, 260.0, 22.0),
                with_alpha_mul(if info.view_only { C_AMBER } else { C_CYAN_BRIGHT }, alpha),
            );
            if hover_close {
                let close_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: RECT_CARD_CLOSE.x,
                        top: RECT_CARD_CLOSE.y,
                        right: RECT_CARD_CLOSE.x + RECT_CARD_CLOSE.w,
                        bottom: RECT_CARD_CLOSE.y + RECT_CARD_CLOSE.h,
                    },
                    radiusX: 7.0,
                    radiusY: 7.0,
                };
                self.brush
                    .SetColor(&with_alpha_mul(C_CLOSE_HOVER_BG, alpha));
                self.rt.FillRoundedRectangle(&close_rr, &self.brush);
                self.brush
                    .SetColor(&with_alpha_mul(C_CLOSE_HOVER_BORDER, alpha));
                self.rt
                    .DrawRoundedRectangle(&close_rr, &self.brush, 1.0, None);
            }
            self.draw_text(
                "×",
                &self.fmt_btn,
                RECT_CARD_CLOSE,
                with_alpha_mul(
                    if hover_close {
                        C_TEXT_PRIMARY
                    } else {
                        C_TEXT_MUTED
                    },
                    alpha,
                ),
            );

            // Header hairline divider
            self.brush.SetColor(&with_alpha_mul(C_DIVIDER, alpha));
            self.rt.DrawLine(
                D2D_POINT_2F { x: 14.0, y: 41.0 },
                D2D_POINT_2F {
                    x: BADGE_CARD_W - 14.0,
                    y: 41.0,
                },
                &self.brush,
                1.0,
                None,
            );

            // Recessed Fluent Glass details well (`Dispositivo`, `IP`, `Posizione`, `Modalità`)
            let well_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 14.0,
                    top: 47.0,
                    right: BADGE_CARD_W - 14.0,
                    bottom: 149.0,
                },
                radiusX: 10.0,
                radiusY: 10.0,
            };
            self.brush.SetColor(&with_alpha_mul(C_WELL_BG, alpha));
            self.rt.FillRoundedRectangle(&well_rr, &self.brush);
            self.brush.SetColor(&with_alpha_mul(C_WELL_BORDER, alpha));
            self.rt
                .DrawRoundedRectangle(&well_rr, &self.brush, 1.0, None);

            let mode_text = if info.view_only {
                tr("Solo osservazione")
            } else {
                tr("Controllo completo")
            };
            let mode_color = if info.view_only { C_AMBER } else { C_EMERALD };
            let device_val = info.device_display();

            let rows: [(&str, &str, bool, D2D1_COLOR_F); 4] = [
                (tr("Dispositivo"), device_val.as_str(), false, C_TEXT_PRIMARY),
                ("IP", info.client_ip.as_str(), true, C_CYAN_BRIGHT),
                (tr("Posizione"), info.location.as_str(), false, C_TEXT_PRIMARY),
                (tr("Modalità"), mode_text, false, mode_color),
            ];
            for (idx, (label, value, mono, val_color)) in rows.iter().enumerate() {
                let y = 50.0 + (idx as f32) * 24.5;
                if idx > 0 {
                    self.brush.SetColor(&with_alpha_mul(C_ROW_DIVIDER, alpha));
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: 22.0, y: y - 1.0 },
                        D2D_POINT_2F {
                            x: BADGE_CARD_W - 22.0,
                            y: y - 1.0,
                        },
                        &self.brush,
                        1.0,
                        None,
                    );
                }
                self.draw_text(
                    label,
                    &self.fmt_label,
                    BadgeRect::new(22.0, y, 78.0, 22.0),
                    with_alpha_mul(C_TEXT_MUTED, alpha),
                );
                self.draw_text(
                    value,
                    if *mono {
                        &self.fmt_mono
                    } else {
                        &self.fmt_value
                    },
                    BadgeRect::new(104.0, y, 210.0, 22.0),
                    with_alpha_mul(*val_color, alpha),
                );
            }

            // Action 1: Kick ospite (immediate disconnect)
            let kick_rc = D2D_RECT_F {
                left: RECT_CARD_KICK.x,
                top: RECT_CARD_KICK.y,
                right: RECT_CARD_KICK.x + RECT_CARD_KICK.w,
                bottom: RECT_CARD_KICK.y + RECT_CARD_KICK.h,
            };
            let kick_rr = D2D1_ROUNDED_RECT {
                rect: kick_rc,
                radiusX: 9.0,
                radiusY: 9.0,
            };
            self.brush.SetColor(&with_alpha_mul(
                if hover_kick {
                    C_ROSE_GLASS_HOV
                } else {
                    C_ROSE_GLASS_BG
                },
                alpha,
            ));
            self.rt.FillRoundedRectangle(&kick_rr, &self.brush);
            self.draw_top_rim(
                RECT_CARD_KICK.x + 8.0,
                RECT_CARD_KICK.x + RECT_CARD_KICK.w - 8.0,
                RECT_CARD_KICK.y + 1.0,
                (if hover_kick { 0.22 } else { 0.14 }) * alpha,
            );
            self.brush.SetColor(&with_alpha_mul(
                if hover_kick {
                    C_ROSE_GLASS_BORDER_HOV
                } else {
                    C_ROSE_GLASS_BORDER
                },
                alpha,
            ));
            self.rt
                .DrawRoundedRectangle(&kick_rr, &self.brush, 1.0, None);
            self.draw_text(
                tr("Kick ospite"),
                &self.fmt_btn,
                RECT_CARD_KICK,
                with_alpha_mul(
                    if hover_kick {
                        C_TEXT_PRIMARY
                    } else {
                        C_ROSE_TEXT
                    },
                    alpha,
                ),
            );

            // Action 2: Kick & Blocca (5m) (disconnect + 5-minute IP block)
            let block_rc = D2D_RECT_F {
                left: RECT_CARD_KICK_BLOCK.x,
                top: RECT_CARD_KICK_BLOCK.y,
                right: RECT_CARD_KICK_BLOCK.x + RECT_CARD_KICK_BLOCK.w,
                bottom: RECT_CARD_KICK_BLOCK.y + RECT_CARD_KICK_BLOCK.h,
            };
            let block_rr = D2D1_ROUNDED_RECT {
                rect: block_rc,
                radiusX: 9.0,
                radiusY: 9.0,
            };
            let (b_top, b_bot) = if hover_kick_block {
                (
                    with_alpha_mul(C_CRIMSON_HOV_TOP, alpha),
                    with_alpha_mul(C_CRIMSON_HOV_BOT, alpha),
                )
            } else {
                (
                    with_alpha_mul(C_CRIMSON_TOP, alpha),
                    with_alpha_mul(C_CRIMSON_BOT, alpha),
                )
            };
            if let Some(grad) = vertical_gradient(&self.rt, block_rc, b_top, b_bot) {
                self.rt.FillRoundedRectangle(&block_rr, &grad);
            } else {
                self.brush.SetColor(&b_top);
                self.rt.FillRoundedRectangle(&block_rr, &self.brush);
            }
            self.draw_top_rim(
                RECT_CARD_KICK_BLOCK.x + 8.0,
                RECT_CARD_KICK_BLOCK.x + RECT_CARD_KICK_BLOCK.w - 8.0,
                RECT_CARD_KICK_BLOCK.y + 1.0,
                (if hover_kick_block { 0.30 } else { 0.22 }) * alpha,
            );
            self.brush.SetColor(&with_alpha_mul(
                if hover_kick_block {
                    C_CRIMSON_BORDER_HOV
                } else {
                    C_CRIMSON_BORDER
                },
                alpha,
            ));
            self.rt
                .DrawRoundedRectangle(&block_rr, &self.brush, 1.0, None);
            self.draw_text(
                tr("Kick & Blocca (5m)"),
                &self.fmt_btn,
                RECT_CARD_KICK_BLOCK,
                with_alpha_mul(C_TEXT_PRIMARY, alpha),
            );
        }

        unsafe fn paint_to_dib(&mut self, args: &BadgePaintArgs<'_>) -> Option<HDC> {
            let px_w = args.px_w;
            let px_h = args.px_h;
            let dpi = args.dpi;
            let mem_dc = self.ensure_dib(px_w, px_h)?;
            let bind_rc = RECT {
                left: 0,
                top: 0,
                right: px_w,
                bottom: px_h,
            };

            let (surf_w, surf_h) = badge_surface_size_dip(args.expand_t);
            let corner_r = lerp_f32(PILL_CORNER_RADIUS_DIP, CARD_CORNER_RADIUS_DIP, args.expand_t);
            let hover_t = args.hover_t.clamp(0.0, 1.0);
            let expand_t = args.expand_t.clamp(0.0, 1.0);
            let accent = if args.info.view_only { C_AMBER } else { C_CYAN };
            let dot_color = if args.info.view_only {
                C_AMBER
            } else {
                C_EMERALD
            };

            let dpi_f = (dpi.clamp(96, 384)) as f32;

            for attempt in 0..2 {
                if self.rt.BindDC(mem_dc, &bind_rc).is_err() {
                    if attempt == 0 && self.recreate_rt(dpi) {
                        continue;
                    }
                    return None;
                }

                self.rt.SetDpi(dpi_f, dpi_f);
                self.rt.BeginDraw();
                self.rt.SetTransform(&IDENTITY_MATRIX);
                self.rt.Clear(Some(&C_TRANSPARENT));
                self.rt.SetTransform(&SHADOW_TRANSLATE_MATRIX);

                // 1. Soft external Fluent drop shadow
                self.draw_soft_shadow(surf_w, surf_h, corner_r, hover_t);

                // 2. Translucent Fluent Glass body (`rgba(12, 18, 32, 0.84)`)
                let outer_rc = D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: surf_w - 0.5,
                    bottom: surf_h - 0.5,
                };
                let outer_rr = D2D1_ROUNDED_RECT {
                    rect: outer_rc,
                    radiusX: corner_r,
                    radiusY: corner_r,
                };
                if let Some(grad) = vertical_gradient(&self.rt, outer_rc, C_GLASS_TOP, C_GLASS_BOT)
                {
                    self.rt.FillRoundedRectangle(&outer_rr, &grad);
                } else {
                    self.brush.SetColor(&C_GLASS_BASE);
                    self.rt.FillRoundedRectangle(&outer_rr, &self.brush);
                }

                // 3. Frosted luminosity veil (`rgba(255, 255, 255, 0.06)` -> `0.10` on hover)
                let veil_top_a = lerp_f32(0.06, 0.10, hover_t);
                let veil_bot_a = veil_top_a * 0.45;
                if let Some(veil) = vertical_gradient(
                    &self.rt,
                    outer_rc,
                    rgba(255, 255, 255, veil_top_a),
                    rgba(255, 255, 255, veil_bot_a),
                ) {
                    self.rt.FillRoundedRectangle(&outer_rr, &veil);
                } else {
                    self.brush.SetColor(&rgba(255, 255, 255, veil_top_a));
                    self.rt.FillRoundedRectangle(&outer_rr, &self.brush);
                }

                // 4. Clipped cross-faded content (pill fades out 0.0..0.33, card fades in 0.28..1.0)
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
                    self.draw_pill_content(args, dot_color, pill_alpha);
                }

                let card_alpha = ((expand_t - 0.28) / 0.72).clamp(0.0, 1.0);
                if card_alpha > 0.01 {
                    self.draw_card_content(args, accent, dot_color, card_alpha);
                }

                self.rt.PopAxisAlignedClip();

                // 5. Luminous top-highlight (`rgba(255, 255, 255, 0.24)` -> `0.32` on hover)
                let rim_inset = corner_r.min(surf_w * 0.35);
                self.draw_top_rim(
                    rim_inset,
                    surf_w - rim_inset,
                    1.25,
                    lerp_f32(0.24, 0.32, hover_t),
                );

                // 6. Crisp 1px Fluent Glass border (`rgba(255, 255, 255, 0.16)` -> `0.24` on hover)
                let border_a = lerp_f32(0.16, 0.24, hover_t);
                self.brush.SetColor(&rgba(255, 255, 255, border_a));
                self.rt
                    .DrawRoundedRectangle(&outer_rr, &self.brush, 1.0, None);

                if self.rt.EndDraw(None, None).is_ok() {
                    return Some(mem_dc);
                }
                if attempt == 0 && !self.recreate_rt(dpi) {
                    return None;
                }
            }

            None
        }
    }

    impl Drop for BadgeGfx {
        fn drop(&mut self) {
            unsafe { self.release_dib() };
        }
    }

    struct BadgePaintArgs<'a> {
        px_w: i32,
        px_h: i32,
        dpi: u32,
        info: &'a RemoteSessionBadgeInfo,
        hover_t: f32,
        expand_t: f32,
        hover_kick: bool,
        hover_kick_block: bool,
        hover_close: bool,
    }

    struct BadgeState {
        info: Option<RemoteSessionBadgeInfo>,
        last_lang_en: bool,
        expanded: bool,
        visible: bool,
        hover_kick: bool,
        hover_kick_block: bool,
        hover_close: bool,
        mouse_tracked: bool,
        anim: BadgeAnimState,
        anim_timer_active: bool,
        last_anim_tick: Option<Instant>,
        gfx: Option<BadgeGfx>,
        on_disconnect: BadgeDisconnectCallback,
    }

    /// Floating topmost non-activating Fluent Glass session indicator badge for the controlled PC.
    pub struct HostSessionBadgeWindow {
        hwnd: HWND,
    }

    impl HostSessionBadgeWindow {
        pub fn create(on_disconnect: BadgeDisconnectCallback) -> Option<Self> {
            static CLASS_REG: OnceLock<bool> = OnceLock::new();
            let hinst = unsafe { GetModuleHandleW(PCWSTR::null()) }.ok()?;
            let registered = *CLASS_REG.get_or_init(|| {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(badge_wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: w!("VeloxSessionBadgeWnd"),
                    ..Default::default()
                };
                unsafe { RegisterClassExW(&wc) != 0 }
            });
            if !registered {
                return None;
            }

            let state = Box::new(RefCell::new(BadgeState {
                info: None,
                last_lang_en: is_english(),
                expanded: false,
                visible: false,
                hover_kick: false,
                hover_kick_block: false,
                hover_close: false,
                mouse_tracked: false,
                anim: BadgeAnimState::new(),
                anim_timer_active: false,
                last_anim_tick: None,
                gfx: BadgeGfx::new(),
                on_disconnect,
            }));
            let state_ptr = Box::into_raw(state);

            let (init_w, init_h) = badge_window_size_px(0.0, 96);
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("VeloxSessionBadgeWnd"),
                    w!("Velox Session Indicator"),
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
            };
            let Ok(hwnd) = hwnd else {
                // SAFETY: Window creation failed before `GWLP_USERDATA` took ownership.
                unsafe {
                    drop(Box::from_raw(state_ptr));
                }
                return None;
            };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            Some(Self { hwnd })
        }

        pub fn update(&mut self, info: Option<RemoteSessionBadgeInfo>) {
            let ptr = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) }
                as *const RefCell<BadgeState>;
            if ptr.is_null() {
                return;
            }
            // SAFETY: `ptr` lives until `WM_NCDESTROY`.
            let cell = unsafe { &*ptr };
            let lang_en = is_english();
            let (changed, show_now, stop_timer_now) = {
                let Ok(mut st) = cell.try_borrow_mut() else {
                    return;
                };
                if st.info == info && st.last_lang_en == lang_en {
                    return;
                }
                let was_some = st.info.is_some();
                let is_some = info.is_some();
                st.info = info;
                st.last_lang_en = lang_en;
                let mut stop_timer = false;
                if !is_some || !was_some {
                    st.expanded = false;
                    st.hover_kick = false;
                    st.hover_kick_block = false;
                    st.hover_close = false;
                    st.mouse_tracked = false;
                    st.anim.reset();
                    st.last_anim_tick = None;
                    if st.anim_timer_active {
                        st.anim_timer_active = false;
                        stop_timer = true;
                    }
                    if !is_some {
                        st.visible = false;
                    }
                }
                (true, is_some, stop_timer)
            };
            if !changed {
                return;
            }
            unsafe {
                if stop_timer_now {
                    let _ = KillTimer(self.hwnd, TIMER_BADGE_ANIM_ID);
                }
                if show_now {
                    render_and_present(self.hwnd, cell, true);
                } else {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
        }
    }

    impl Drop for HostSessionBadgeWindow {
        fn drop(&mut self) {
            if !self.hwnd.is_invalid() {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_BADGE_ANIM_ID);
                    let _ = DestroyWindow(self.hwnd);
                }
                self.hwnd = HWND::default();
            }
        }
    }

    unsafe fn badge_dpi(hwnd: HWND) -> u32 {
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 {
            96
        } else {
            dpi
        }
    }

    unsafe fn compute_window_origin(px_w: i32, dpi: u32) -> POINT {
        let scale = (dpi as f32) / 96.0;
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(px_w);
        let x = ((screen_w - px_w) / 2).max(0);
        let y = ((BADGE_TOP_MARGIN_DIP - SHADOW_PAD_DIP).max(0.0) * scale).round() as i32;
        POINT { x, y }
    }

    /// Starts the `16ms` animation timer ONLY while an animation is active and immediately kills
    /// it once settled so idle CPU usage stays strictly at 0%.
    /// Returns `true` if `SetTimer` failed and the animation was snapped to targets as a fallback.
    unsafe fn sync_anim_timer(hwnd: HWND, cell: &RefCell<BadgeState>) -> bool {
        let (should_run, was_active) = {
            let Ok(st) = cell.try_borrow() else {
                return false;
            };
            (
                st.info.is_some() && st.anim.is_animating(),
                st.anim_timer_active,
            )
        };

        if should_run {
            if !was_active {
                let timer_ok = SetTimer(hwnd, TIMER_BADGE_ANIM_ID, BADGE_ANIM_INTERVAL_MS, None) != 0;
                if let Ok(mut st) = cell.try_borrow_mut() {
                    if timer_ok {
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
            let _ = KillTimer(hwnd, TIMER_BADGE_ANIM_ID);
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.anim_timer_active = false;
                st.last_anim_tick = None;
            }
        }
        false
    }

    unsafe fn render_and_present(
        hwnd: HWND,
        cell: &RefCell<BadgeState>,
        assert_topmost: bool,
    ) {
        let dpi = badge_dpi(hwnd);
        let prepared = {
            let Ok(mut st) = cell.try_borrow_mut() else {
                return;
            };
            let Some(info) = st.info.clone() else {
                return;
            };
            let hover_t = st.anim.hover_t();
            let expand_t = st.anim.expand_t();
            let hover_kick = st.hover_kick;
            let hover_kick_block = st.hover_kick_block;
            let hover_close = st.hover_close;
            let was_visible = st.visible;
            let (px_w, px_h) = badge_window_size_px(expand_t, dpi);

            let mem_dc_opt = st.gfx.as_mut().and_then(|gfx| {
                gfx.paint_to_dib(&BadgePaintArgs {
                    px_w,
                    px_h,
                    dpi,
                    info: &info,
                    hover_t,
                    expand_t,
                    hover_kick,
                    hover_kick_block,
                    hover_close,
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

    unsafe extern "system" fn badge_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let res = catch_unwind(AssertUnwindSafe(|| {
            badge_wnd_proc_inner(hwnd, msg, wparam, lparam)
        }));
        match res {
            Ok(lr) => lr,
            Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe fn badge_wnd_proc_inner(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<BadgeState>;
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                // Presentation for `WS_EX_LAYERED` windows is driven by `UpdateLayeredWindow`;
                // validate the update region so Windows does not re-dispatch `WM_PAINT`.
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_NCHITTEST if !ptr.is_null() => {
                let cell = &*ptr;
                let expand_t = match cell.try_borrow() {
                    Ok(st) => st.anim.expand_t(),
                    Err(_) => return LRESULT(HTTRANSPARENT as isize),
                };
                let mut wr = RECT::default();
                if GetWindowRect(hwnd, &mut wr).is_err() {
                    return LRESULT(HTTRANSPARENT as isize);
                }
                let screen_x = (lparam.0 & 0xFFFF) as i16 as i32;
                let screen_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let dpi = badge_dpi(hwnd);
                let (dx, dy) = window_px_to_badge_dip(screen_x - wr.left, screen_y - wr.top, dpi);
                if is_inside_badge_surface(expand_t, dx, dy) {
                    LRESULT(HTCLIENT as isize)
                } else {
                    LRESULT(HTTRANSPARENT as isize)
                }
            }
            WM_SETCURSOR => {
                if ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                    if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                        let _ = SetCursor(cur);
                        return LRESULT(1);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_MOUSEMOVE if !ptr.is_null() => {
                let cell = &*ptr;
                let dpi = badge_dpi(hwnd);
                let px_x = (lparam.0 & 0xFFFF) as i16 as i32;
                let px_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let (dx, dy) = window_px_to_badge_dip(px_x, px_y, dpi);

                let (need_track, need_repaint) = {
                    let Ok(mut st) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    let inside = is_inside_badge_surface(st.anim.expand_t(), dx, dy);
                    let mut track_now = false;
                    if inside && !st.mouse_tracked {
                        st.mouse_tracked = true;
                        track_now = true;
                    }
                    st.anim.set_hovered(inside);

                    let new_hov_kick = inside
                        && if st.expanded {
                            RECT_CARD_KICK.contains(dx, dy)
                        } else {
                            RECT_PILL_KICK.contains(dx, dy)
                        };
                    let new_hov_block =
                        inside && st.expanded && RECT_CARD_KICK_BLOCK.contains(dx, dy);
                    let new_hov_close = inside && st.expanded && RECT_CARD_CLOSE.contains(dx, dy);

                    let btn_changed = st.hover_kick != new_hov_kick
                        || st.hover_kick_block != new_hov_block
                        || st.hover_close != new_hov_close;
                    st.hover_kick = new_hov_kick;
                    st.hover_kick_block = new_hov_block;
                    st.hover_close = new_hov_close;
                    (track_now, btn_changed)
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
                let had_btn_hover = {
                    let Ok(mut st) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    let btn_was_hot = st.hover_kick || st.hover_kick_block || st.hover_close;
                    st.mouse_tracked = false;
                    st.hover_kick = false;
                    st.hover_kick_block = false;
                    st.hover_close = false;
                    st.anim.set_hovered(false);
                    btn_was_hot
                };
                let snapped = sync_anim_timer(hwnd, cell);
                if had_btn_hover || snapped {
                    render_and_present(hwnd, cell, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP if !ptr.is_null() => {
                let cell = &*ptr;
                let dpi = badge_dpi(hwnd);
                let px_x = (lparam.0 & 0xFFFF) as i16 as i32;
                let px_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;

                let (action_opt, disconnect_cb) = {
                    let Ok(mut st) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    let Some(act) = hit_test_badge_px(st.expanded, px_x, px_y, dpi) else {
                        return LRESULT(0);
                    };
                    match act {
                        BadgeClickAction::ToggleExpand => {
                            st.expanded = true;
                            st.hover_kick = false;
                            st.hover_kick_block = false;
                            st.hover_close = false;
                            st.anim.set_expanded(true);
                            (Some(act), None)
                        }
                        BadgeClickAction::Collapse => {
                            st.expanded = false;
                            st.hover_kick = false;
                            st.hover_kick_block = false;
                            st.hover_close = false;
                            st.anim.set_expanded(false);
                            (Some(act), None)
                        }
                        BadgeClickAction::Kick(_) => {
                            st.expanded = false;
                            st.hover_kick = false;
                            st.hover_kick_block = false;
                            st.hover_close = false;
                            st.anim.set_expanded(false);
                            (Some(act), Some(std::sync::Arc::clone(&st.on_disconnect)))
                        }
                    }
                };

                if let Some(action) = action_opt {
                    let _ = sync_anim_timer(hwnd, cell);
                    render_and_present(hwnd, cell, false);
                    if let BadgeClickAction::Kick(mode) = action {
                        if let Some(cb) = disconnect_cb {
                            cb(mode);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_BADGE_ANIM_ID && !ptr.is_null() => {
                let cell = &*ptr;
                let (should_render, should_kill) = {
                    let Ok(mut st) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    if st.info.is_none() {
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
                                    .clamp(0.0, BADGE_ANIM_DURATION_MS)
                            })
                            .unwrap_or(BADGE_ANIM_INTERVAL_MS as f32);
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
                    let _ = KillTimer(hwnd, TIMER_BADGE_ANIM_ID);
                }
                if should_render {
                    render_and_present(hwnd, cell, false);
                }
                LRESULT(0)
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE if !ptr.is_null() => {
                let cell = &*ptr;
                let has_info = cell
                    .try_borrow()
                    .map(|st| st.info.is_some())
                    .unwrap_or(false);
                if has_info {
                    render_and_present(hwnd, cell, true);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(hwnd, TIMER_BADGE_ANIM_ID);
                if !ptr.is_null() {
                    let cell = &*ptr;
                    if let Ok(mut st) = cell.try_borrow_mut() {
                        st.anim_timer_active = false;
                        st.last_anim_tick = None;
                        st.visible = false;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_NCDESTROY => {
                let _ = KillTimer(hwnd, TIMER_BADGE_ANIM_ID);
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    // SAFETY: Reclaims the `Box` allocated in `HostSessionBadgeWindow::create`.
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

    #[test]
    fn badge_layout_and_hit_testing_work_cleanly() {
        const {
            assert!(RECT_PILL_KICK.x + RECT_PILL_KICK.w <= BADGE_PILL_W);
            assert!(RECT_PILL_KICK.y + RECT_PILL_KICK.h <= BADGE_PILL_H);
            assert!(RECT_CARD_CLOSE.x + RECT_CARD_CLOSE.w <= BADGE_CARD_W);
            assert!(RECT_CARD_KICK.x + RECT_CARD_KICK.w < RECT_CARD_KICK_BLOCK.x);
            assert!(RECT_CARD_KICK_BLOCK.x + RECT_CARD_KICK_BLOCK.w <= BADGE_CARD_W);
            assert!(RECT_CARD_KICK.y + RECT_CARD_KICK.h <= BADGE_CARD_H);
            assert!(RECT_CARD_KICK_BLOCK.y + RECT_CARD_KICK_BLOCK.h <= BADGE_CARD_H);
            assert!(SHADOW_PAD_DIP > 0.0);
        }
        // Collapsed pill: left area toggles expand, right `Kick` button kicks immediately.
        assert_eq!(
            hit_test_badge(false, 40.0, 15.0),
            BadgeClickAction::ToggleExpand
        );
        assert_eq!(
            hit_test_badge(false, 280.0, 17.0),
            BadgeClickAction::Kick(BadgeKickMode::KickNow)
        );
        // Expanded card: `Kick ospite` vs `Kick & Blocca (5m)` vs close/collapse.
        assert_eq!(
            hit_test_badge(true, 80.0, 174.0),
            BadgeClickAction::Kick(BadgeKickMode::KickNow)
        );
        assert_eq!(
            hit_test_badge(true, 240.0, 174.0),
            BadgeClickAction::Kick(BadgeKickMode::KickAndBlock5m)
        );
        assert_eq!(
            hit_test_badge(true, 310.0, 18.0),
            BadgeClickAction::Collapse
        );

        let info = RemoteSessionBadgeInfo {
            client_name: "LAPTOP-ALICE\r\n".to_owned(),
            client_ip: "100.64.0.11".to_owned(),
            client_platform: "Windows".to_owned(),
            view_only: false,
            location: "Rete privata Tailscale".to_owned(),
            connected_count: 1,
            client_names: vec!["LAPTOP-ALICE".to_owned()],
        };
        assert_eq!(info.pill_text(), "Controllato da LAPTOP-ALICE");
        assert_eq!(info.device_display(), "LAPTOP-ALICE (Windows)");

        let viewer = RemoteSessionBadgeInfo {
            view_only: true,
            ..info.clone()
        };
        assert_eq!(viewer.pill_text(), "Osservato da LAPTOP-ALICE");

        let multi = RemoteSessionBadgeInfo {
            connected_count: 3,
            client_names: vec!["Alice".to_owned(), "Bob".to_owned(), "Pixel".to_owned()],
            ..info
        };
        assert_eq!(multi.pill_text(), "3 connessi (Alice, Bob, Pixel)");
        assert_eq!(multi.device_display(), "3 ospiti: Alice, Bob, Pixel");
    }

    #[test]
    fn hit_test_with_shadow_inset_is_exact_across_all_dpis() {
        for dpi in [96_u32, 120, 144, 192] {
            let scale = (dpi as f32) / 96.0;
            let to_px = |surf_dip: f32| -> i32 { ((surf_dip + SHADOW_PAD_DIP) * scale).round() as i32 };

            // Layered window size includes symmetric `SHADOW_PAD_DIP` on all 4 sides.
            let (pill_w_px, pill_h_px) = badge_window_size_px(0.0, dpi);
            assert_eq!(
                pill_w_px,
                ((BADGE_PILL_W + 2.0 * SHADOW_PAD_DIP) * scale).round() as i32
            );
            assert_eq!(
                pill_h_px,
                ((BADGE_PILL_H + 2.0 * SHADOW_PAD_DIP) * scale).round() as i32
            );

            // Soft-shadow outer margin (outside the glass pill/card) must return `None`.
            let pad_mid_px = ((SHADOW_PAD_DIP * 0.5) * scale).round() as i32;
            assert_eq!(hit_test_badge_px(false, pad_mid_px, to_px(17.0), dpi), None);
            assert_eq!(hit_test_badge_px(false, to_px(150.0), pad_mid_px, dpi), None);
            assert_eq!(hit_test_badge_px(true, pad_mid_px, to_px(100.0), dpi), None);
            // Outer rounded corner cut-out at surface `(0.5, 0.5)` is outside the capsule arc.
            assert_eq!(hit_test_badge_px(false, to_px(0.5), to_px(0.5), dpi), None);

            // Collapsed pill interactive hit targets.
            assert_eq!(
                hit_test_badge_px(false, to_px(40.0), to_px(17.0), dpi),
                Some(BadgeClickAction::ToggleExpand)
            );
            assert_eq!(
                hit_test_badge_px(false, to_px(282.0), to_px(17.0), dpi),
                Some(BadgeClickAction::Kick(BadgeKickMode::KickNow))
            );

            // Expanded card interactive hit targets.
            assert_eq!(
                hit_test_badge_px(true, to_px(80.0), to_px(174.0), dpi),
                Some(BadgeClickAction::Kick(BadgeKickMode::KickNow))
            );
            assert_eq!(
                hit_test_badge_px(true, to_px(240.0), to_px(174.0), dpi),
                Some(BadgeClickAction::Kick(BadgeKickMode::KickAndBlock5m))
            );
            assert_eq!(
                hit_test_badge_px(true, to_px(312.0), to_px(22.0), dpi),
                Some(BadgeClickAction::Collapse)
            );
        }

        // Window-DIP helper matches shadow inset directly.
        assert_eq!(hit_test_badge_window(false, 2.0, 20.0), None);
        assert_eq!(
            hit_test_badge_window(false, SHADOW_PAD_DIP + 282.0, SHADOW_PAD_DIP + 17.0),
            Some(BadgeClickAction::Kick(BadgeKickMode::KickNow))
        );
    }

    #[test]
    fn micro_animations_ease_out_and_settle_cleanly_to_idle() {
        let mut anim = BadgeAnimState::new();
        assert!(!anim.is_animating());
        assert!(anim.hover_t().abs() < 1e-5);
        assert!(anim.expand_t().abs() < 1e-5);

        // Hover ease-out settles to exact 1.0 within 150ms and stops animating (0% idle CPU).
        anim.set_hovered(true);
        assert!(anim.is_animating());
        assert!(anim.advance(75.0)); // halfway through 150ms: cubic ease-out must be > 0.5 (0.875)
        assert!((0.85..0.90).contains(&anim.hover_t()));
        assert!(anim.is_animating());

        // Remaining 75ms settles strictly to 1.0 and drops `is_animating()` to false.
        assert!(!anim.advance(75.0));
        assert!(!anim.is_animating());
        assert!((anim.hover_t() - 1.0).abs() < 1e-5);

        // Calling set_hovered(true) again when already at 1.0 must NOT re-arm the timer.
        anim.set_hovered(true);
        assert!(!anim.is_animating());

        // Mid-flight reversal on expand must be continuous (no jump) and settle cleanly to 0.0.
        anim.set_expanded(true);
        assert!(anim.is_animating());
        let mut prev = 0.0_f32;
        for _ in 0..4 {
            assert!(anim.advance(16.0));
            assert!(anim.expand_t() > prev);
            prev = anim.expand_t();
        }
        let mid_value = anim.expand_t();
        assert!((0.5..1.0).contains(&mid_value));

        anim.set_expanded(false);
        assert!((anim.expand_t() - mid_value).abs() < 1e-5); // zero jump on reversal
        for _ in 0..10 {
            anim.advance(16.0);
        }
        assert!(!anim.is_animating());
        assert!(anim.expand_t().abs() < 1e-5);

        // `snap_to_targets` and `reset` immediately return to idle state.
        anim.set_expanded(true);
        assert!(anim.is_animating());
        anim.snap_to_targets();
        assert!(!anim.is_animating());
        assert!((anim.expand_t() - 1.0).abs() < 1e-5);

        anim.set_hovered(false);
        anim.reset();
        assert!(!anim.is_animating());
        assert!(anim.hover_t().abs() < 1e-5);
        assert!(anim.expand_t().abs() < 1e-5);
    }
}
