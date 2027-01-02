//! Native Direct2D Aether Glass System Tray `Phone Hub` Control Center Popover (`v0.26.0`).
//!
//! - Borderless `348 × 468 DIP` Per-Monitor-V2 DPI-scaled flyout anchored above/near the Windows
//!   system tray icon and clamped strictly inside the target monitor's `rcWork`.
//! - Auto-hides on `WA_INACTIVE` (`0%` CPU, `0` timers, `0` extra threads, and evicts all WIC
//!   `ID2D1Bitmap` app icon handles immediately on hide).
//! - Renders live Phone status + battery, Incoming Call controls (`Rispondi`/`Rifiuta`/`Silenzia`),
//!   `2×3` Quick Toggles (`Squilla`, `DND`, `Torcia`, `Suoneria`, `🎮 Gamepad`, `📷 Webcam`),
//!   Now Playing mini-bar (`⏮ ⏯ ⏭`), latest 3 Android notifications with real `36×36` WIC PNG
//!   app icons, paired iPhone guidance (`ios_ancs`), and a UIPI-safe Drag & Drop file dropzone.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use velox_core::file_sync::validate_safe_drop_paths;
use velox_core::protocol::{AetherCallControlAction, AetherRingerMode};
use windows::core::{w, Interface};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory,
    IWICPalette, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IStream, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos,
    GetWindowLongPtrW, IsWindowVisible, LoadCursorW, RegisterClassExW, SetCursor,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWLP_USERDATA, HTCLIENT,
    HWND_TOPMOST, IDC_ARROW, IDC_HAND, MSGFLT_ALLOW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    WA_INACTIVE, WM_ACTIVATE, WM_COPYDATA, WM_DESTROY, WM_DPICHANGED, WM_DROPFILES,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT,
    WM_SETCURSOR, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Fixed logical width of the `Phone Hub` tray popover (`348 DIP`).
pub const PHONE_HUB_WIDTH_DIP: f32 = 348.0;
/// Fixed logical height of the `Phone Hub` tray popover (`468 DIP`).
pub const PHONE_HUB_HEIGHT_DIP: f32 = 468.0;

const WM_COPYGLOBALDATA: u32 = 0x0049;
const DEACTIVATE_TOGGLE_GUARD: Duration = Duration::from_millis(240);

/// Axis-aligned DIP rectangle inside `Phone Hub`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HubRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl HubRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    #[cfg(test)]
    pub fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

/// Notification preview row rendered inside `Phone Hub`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneHubNotificationItem {
    pub package_name: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
}

/// Immutable UI snapshot pushed by `tray.rs` into `Phone Hub`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneHubSnapshot {
    pub is_light: bool,
    pub accent_rgb: u32,
    pub is_english: bool,
    pub config_dir: PathBuf,
    pub phone_connected: bool,
    pub phone_name: String,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub network_label: Option<String>,
    pub call_ringing: bool,
    pub caller_label: Option<String>,
    pub ringing_phone: bool,
    pub dnd_enabled: bool,
    pub torch_on: bool,
    pub ringer_mode: AetherRingerMode,
    pub vigem_available: bool,
    pub vigem_installing: bool,
    pub gamepad_active: bool,
    pub webcam_active: bool,
    pub now_playing_title: Option<String>,
    pub now_playing_artist: Option<String>,
    pub is_playing: bool,
    pub notifications: Vec<PhoneHubNotificationItem>,
    pub paired_iphone_name: Option<String>,
    pub drop_feedback: Option<(String, bool)>,
}

impl Default for PhoneHubSnapshot {
    fn default() -> Self {
        Self {
            is_light: false,
            accent_rgb: 0x6E_B5_FF,
            is_english: false,
            config_dir: PathBuf::new(),
            phone_connected: false,
            phone_name: String::new(),
            battery_pct: None,
            charging: false,
            network_label: None,
            call_ringing: false,
            caller_label: None,
            ringing_phone: false,
            dnd_enabled: false,
            torch_on: false,
            ringer_mode: AetherRingerMode::Normal,
            vigem_available: false,
            vigem_installing: false,
            gamepad_active: false,
            webcam_active: false,
            now_playing_title: None,
            now_playing_artist: None,
            is_playing: false,
            notifications: Vec::new(),
            paired_iphone_name: None,
            drop_feedback: None,
        }
    }
}

/// Interactive action dispatched from `Phone Hub` to `tray.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneHubAction {
    OpenDashboard,
    OpenPhoneLinkView,
    OpenVeloxWebView,
    OpenNotificationsView,
    CallControl(AetherCallControlAction),
    ToggleRing,
    ToggleDnd,
    ToggleTorch,
    CycleRinger,
    ToggleGamepad,
    ToggleWebcam,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    PickFilesToSend,
    SendDroppedFiles(Vec<PathBuf>),
}

/// Hit-test target inside `Phone Hub`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhoneHubHit {
    None,
    OpenDashboard,
    LinkPhoneCta,
    IphoneVeloxWebNote,
    CallAnswer,
    CallReject,
    CallSilence,
    QuickRing,
    QuickDnd,
    QuickTorch,
    QuickRinger,
    QuickGamepad,
    QuickWebcam,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    NotificationRow(usize),
    FileDropzone,
}

/// Deterministic non-overlapping DIP layout for `Phone Hub`.
#[derive(Debug, Clone)]
pub struct PhoneHubLayout {
    pub open_dashboard: HubRect,
    pub call_banner: Option<HubRect>,
    pub call_answer: Option<HubRect>,
    pub call_reject: Option<HubRect>,
    pub call_silence: Option<HubRect>,
    pub quick_tiles: [HubRect; 6],
    pub media_bar: HubRect,
    pub media_prev: HubRect,
    pub media_play: HubRect,
    pub media_next: HubRect,
    pub notif_rows: [HubRect; 3],
    pub dropzone: HubRect,
    pub disconnected_card: Option<HubRect>,
    pub link_phone_cta: Option<HubRect>,
    pub iphone_note: Option<HubRect>,
}

/// Computes the exact `348 × 468 DIP` layout for `Phone Hub` across connected, ringing, and
/// disconnected states with zero overlapping controls.
pub fn compute_phone_hub_layout(
    phone_connected: bool,
    call_ringing: bool,
    has_paired_iphone: bool,
) -> PhoneHubLayout {
    let open_dashboard = HubRect::new(240.0, 13.0, 92.0, 26.0);

    if !phone_connected {
        let disconnected_card = HubRect::new(16.0, 52.0, 316.0, 170.0);
        let link_phone_cta = HubRect::new(32.0, 170.0, 284.0, 38.0);
        let iphone_note = has_paired_iphone.then_some(HubRect::new(16.0, 232.0, 316.0, 54.0));
        let media_y = if has_paired_iphone { 296.0 } else { 244.0 };
        let media_bar = HubRect::new(16.0, media_y, 316.0, 46.0);
        let media_prev = HubRect::new(224.0, media_y + 8.0, 30.0, 30.0);
        let media_play = HubRect::new(258.0, media_y + 8.0, 34.0, 30.0);
        let media_next = HubRect::new(296.0, media_y + 8.0, 30.0, 30.0);
        let drop_y = media_y + 58.0;
        let dropzone = HubRect::new(16.0, drop_y, 316.0, 62.0);
        return PhoneHubLayout {
            open_dashboard,
            call_banner: None,
            call_answer: None,
            call_reject: None,
            call_silence: None,
            quick_tiles: [HubRect::new(0.0, 0.0, 0.0, 0.0); 6],
            media_bar,
            media_prev,
            media_play,
            media_next,
            notif_rows: [HubRect::new(0.0, 0.0, 0.0, 0.0); 3],
            dropzone,
            disconnected_card: Some(disconnected_card),
            link_phone_cta: Some(link_phone_cta),
            iphone_note,
        };
    }

    if call_ringing {
        let call_banner = HubRect::new(16.0, 46.0, 316.0, 62.0);
        let call_answer = HubRect::new(22.0, 74.0, 96.0, 28.0);
        let call_reject = HubRect::new(124.0, 74.0, 96.0, 28.0);
        let call_silence = HubRect::new(226.0, 74.0, 98.0, 28.0);
        let quick_tiles = [
            HubRect::new(16.0, 114.0, 100.0, 48.0),
            HubRect::new(124.0, 114.0, 100.0, 48.0),
            HubRect::new(232.0, 114.0, 100.0, 48.0),
            HubRect::new(16.0, 168.0, 100.0, 48.0),
            HubRect::new(124.0, 168.0, 100.0, 48.0),
            HubRect::new(232.0, 168.0, 100.0, 48.0),
        ];
        let media_bar = HubRect::new(16.0, 222.0, 316.0, 42.0);
        let media_prev = HubRect::new(224.0, 228.0, 30.0, 30.0);
        let media_play = HubRect::new(258.0, 228.0, 34.0, 30.0);
        let media_next = HubRect::new(296.0, 228.0, 30.0, 30.0);
        let notif_rows = [
            HubRect::new(16.0, 270.0, 316.0, 42.0),
            HubRect::new(16.0, 316.0, 316.0, 42.0),
            HubRect::new(16.0, 362.0, 316.0, 42.0),
        ];
        let dropzone = HubRect::new(16.0, 410.0, 316.0, 46.0);
        PhoneHubLayout {
            open_dashboard,
            call_banner: Some(call_banner),
            call_answer: Some(call_answer),
            call_reject: Some(call_reject),
            call_silence: Some(call_silence),
            quick_tiles,
            media_bar,
            media_prev,
            media_play,
            media_next,
            notif_rows,
            dropzone,
            disconnected_card: None,
            link_phone_cta: None,
            iphone_note: None,
        }
    } else {
        let quick_tiles = [
            HubRect::new(16.0, 52.0, 100.0, 54.0),
            HubRect::new(124.0, 52.0, 100.0, 54.0),
            HubRect::new(232.0, 52.0, 100.0, 54.0),
            HubRect::new(16.0, 114.0, 100.0, 54.0),
            HubRect::new(124.0, 114.0, 100.0, 54.0),
            HubRect::new(232.0, 114.0, 100.0, 54.0),
        ];
        let media_bar = HubRect::new(16.0, 178.0, 316.0, 46.0);
        let media_prev = HubRect::new(224.0, 186.0, 30.0, 30.0);
        let media_play = HubRect::new(258.0, 186.0, 34.0, 30.0);
        let media_next = HubRect::new(296.0, 186.0, 30.0, 30.0);
        let notif_rows = [
            HubRect::new(16.0, 232.0, 316.0, 48.0),
            HubRect::new(16.0, 284.0, 316.0, 48.0),
            HubRect::new(16.0, 336.0, 316.0, 48.0),
        ];
        let dropzone = HubRect::new(16.0, 394.0, 316.0, 58.0);
        PhoneHubLayout {
            open_dashboard,
            call_banner: None,
            call_answer: None,
            call_reject: None,
            call_silence: None,
            quick_tiles,
            media_bar,
            media_prev,
            media_play,
            media_next,
            notif_rows,
            dropzone,
            disconnected_card: None,
            link_phone_cta: None,
            iphone_note: None,
        }
    }
}

/// Hit-tests logical DIP coordinates `(dx, dy)` inside `Phone Hub`.
pub fn hit_test_phone_hub(snap: &PhoneHubSnapshot, dx: f32, dy: f32) -> PhoneHubHit {
    if !(0.0..=PHONE_HUB_WIDTH_DIP).contains(&dx) || !(0.0..=PHONE_HUB_HEIGHT_DIP).contains(&dy) {
        return PhoneHubHit::None;
    }
    let layout = compute_phone_hub_layout(
        snap.phone_connected,
        snap.call_ringing,
        snap.paired_iphone_name.is_some(),
    );
    if layout.open_dashboard.contains(dx, dy) {
        return PhoneHubHit::OpenDashboard;
    }
    if layout.media_prev.contains(dx, dy) {
        return PhoneHubHit::MediaPrev;
    }
    if layout.media_play.contains(dx, dy) {
        return PhoneHubHit::MediaPlayPause;
    }
    if layout.media_next.contains(dx, dy) {
        return PhoneHubHit::MediaNext;
    }

    if !snap.phone_connected {
        if layout.link_phone_cta.is_some_and(|r| r.contains(dx, dy)) {
            return PhoneHubHit::LinkPhoneCta;
        }
        if layout.iphone_note.is_some_and(|r| r.contains(dx, dy)) {
            return PhoneHubHit::IphoneVeloxWebNote;
        }
        return PhoneHubHit::None;
    }

    if let (Some(ans), Some(rej), Some(sil)) =
        (layout.call_answer, layout.call_reject, layout.call_silence)
    {
        if ans.contains(dx, dy) {
            return PhoneHubHit::CallAnswer;
        }
        if rej.contains(dx, dy) {
            return PhoneHubHit::CallReject;
        }
        if sil.contains(dx, dy) {
            return PhoneHubHit::CallSilence;
        }
    }

    let tile_hits = [
        PhoneHubHit::QuickRing,
        PhoneHubHit::QuickDnd,
        PhoneHubHit::QuickTorch,
        PhoneHubHit::QuickRinger,
        PhoneHubHit::QuickGamepad,
        PhoneHubHit::QuickWebcam,
    ];
    for (idx, rc) in layout.quick_tiles.iter().enumerate() {
        if rc.contains(dx, dy) {
            return tile_hits[idx];
        }
    }

    for (idx, rc) in layout.notif_rows.iter().enumerate() {
        if idx < snap.notifications.len() && rc.contains(dx, dy) {
            return PhoneHubHit::NotificationRow(idx);
        }
    }

    if layout.dropzone.contains(dx, dy) {
        return PhoneHubHit::FileDropzone;
    }

    PhoneHubHit::None
}

/// Clamps a `(win_w_px, win_h_px)` tray popover anchored around `anchor_px` strictly inside
/// `work_bounds` (`(left, top, right, bottom)` from `MONITORINFO::rcWork`) with an `8 px` margin.
pub fn compute_clamped_popover_origin(
    (anchor_x, anchor_y): (i32, i32),
    (win_w_px, win_h_px): (i32, i32),
    (work_left, work_top, work_right, work_bottom): (i32, i32, i32, i32),
) -> (i32, i32) {
    let margin = 8;
    let min_x = work_left + margin;
    let max_x = (work_right - win_w_px - margin).max(min_x);
    let min_y = work_top + margin;
    let max_y = (work_bottom - win_h_px - margin).max(min_y);

    let desired_x = anchor_x - (win_w_px / 2);
    // Position above anchor when near bottom/right taskbar, or below when taskbar is at top.
    let mid_y = work_top + (work_bottom - work_top) / 2;
    let desired_y = if anchor_y >= mid_y {
        anchor_y - win_h_px - 10
    } else {
        anchor_y + 10
    };

    (desired_x.clamp(min_x, max_x), desired_y.clamp(min_y, max_y))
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

struct HubPalette {
    is_light: bool,
    bg: D2D1_COLOR_F,
    outer_border: D2D1_COLOR_F,
    card_bg: D2D1_COLOR_F,
    card_hover: D2D1_COLOR_F,
    card_border: D2D1_COLOR_F,
    text_primary: D2D1_COLOR_F,
    text_secondary: D2D1_COLOR_F,
    text_muted: D2D1_COLOR_F,
    accent: D2D1_COLOR_F,
    accent_ink: D2D1_COLOR_F,
    accent_soft_bg: D2D1_COLOR_F,
    accent_soft_border: D2D1_COLOR_F,
    green: D2D1_COLOR_F,
    green_soft: D2D1_COLOR_F,
    red: D2D1_COLOR_F,
    red_soft: D2D1_COLOR_F,
    amber: D2D1_COLOR_F,
    amber_soft: D2D1_COLOR_F,
    violet: D2D1_COLOR_F,
    violet_soft: D2D1_COLOR_F,
}

impl HubPalette {
    fn from_snapshot(snap: &PhoneHubSnapshot) -> Self {
        let is_light = snap.is_light;
        let (ar, ag, ab) = crate::notchie::resolve_accent_rgb(snap.accent_rgb, is_light);
        let (ir, ig, ib) = crate::notchie::resolve_accent_ink_rgb((ar, ag, ab), is_light);
        let accent = rgb(ar, ag, ab);
        let accent_ink = rgb(ir, ig, ib);

        if is_light {
            // WCAG AA >= 4.5:1 verified against `#F4F6FB` / `#FFFFFF` surfaces.
            Self {
                is_light: true,
                bg: rgb(0xF4, 0xF6, 0xFB),
                outer_border: rgba(0x0F, 0x17, 0x2A, 0.16),
                card_bg: rgba(0xFF, 0xFF, 0xFF, 0.92),
                card_hover: rgba(0xE2, 0xE8, 0xF0, 0.95),
                card_border: rgba(0x0F, 0x17, 0x2A, 0.11),
                text_primary: rgb(0x0F, 0x17, 0x2A),
                text_secondary: rgb(0x33, 0x41, 0x55),
                text_muted: rgb(0x47, 0x55, 0x69),
                accent,
                accent_ink,
                accent_soft_bg: rgba(ar, ag, ab, 0.14),
                accent_soft_border: rgba(ar, ag, ab, 0.36),
                green: rgb(0x15, 0x80, 0x3D),
                green_soft: rgba(0x15, 0x80, 0x3D, 0.13),
                red: rgb(0xB9, 0x1C, 0x1C),
                red_soft: rgba(0xB9, 0x1C, 0x1C, 0.12),
                amber: rgb(0xB4, 0x53, 0x09),
                amber_soft: rgba(0xB4, 0x53, 0x09, 0.14),
                violet: rgb(0x6D, 0x28, 0xD9),
                violet_soft: rgba(0x6D, 0x28, 0xD9, 0.13),
            }
        } else {
            // Aether Glass Dark (`#151518`, WCAG AA >= 4.5:1 verified).
            Self {
                is_light: false,
                bg: rgb(0x15, 0x15, 0x18),
                outer_border: rgba(0xEB, 0xF2, 0xFF, 0.15),
                card_bg: rgba(0xEB, 0xF2, 0xFF, 0.065),
                card_hover: rgba(0xEB, 0xF2, 0xFF, 0.115),
                card_border: rgba(0xEB, 0xF2, 0xFF, 0.11),
                text_primary: rgb(0xF5, 0xF7, 0xFA),
                text_secondary: rgb(0xC7, 0xD0, 0xDF),
                text_muted: rgb(0x98, 0xA4, 0xB8),
                accent,
                accent_ink,
                accent_soft_bg: rgba(ar, ag, ab, 0.22),
                accent_soft_border: rgba(ar, ag, ab, 0.45),
                green: rgb(0x32, 0xD7, 0x4B),
                green_soft: rgba(0x32, 0xD7, 0x4B, 0.18),
                red: rgb(0xFF, 0x45, 0x3A),
                red_soft: rgba(0xFF, 0x45, 0x3A, 0.18),
                amber: rgb(0xFF, 0xB3, 0x40),
                amber_soft: rgba(0xFF, 0x9F, 0x0A, 0.20),
                violet: rgb(0xBF, 0xAF, 0xFF),
                violet_soft: rgba(0x5E, 0x5C, 0xE6, 0.24),
            }
        }
    }
}

struct PhoneHubGfx {
    d2d_factory: ID2D1Factory,
    rt: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    fmt_title: IDWriteTextFormat,
    fmt_sub: IDWriteTextFormat,
    fmt_sub_wrap: IDWriteTextFormat,
    fmt_btn: IDWriteTextFormat,
    fmt_tile_title: IDWriteTextFormat,
    fmt_tile_sub: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    icon_cache: HashMap<String, Option<ID2D1Bitmap>>,
}

impl PhoneHubGfx {
    fn new() -> Option<Self> {
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }.ok()?;
        let dwrite: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok()?;

        let make_fmt = |weight, size: f32, align, wrap| -> Option<IDWriteTextFormat> {
            let fmt = unsafe {
                dwrite.CreateTextFormat(
                    w!("Segoe UI"),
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
                let _ = fmt.SetWordWrapping(if wrap {
                    DWRITE_WORD_WRAPPING_WRAP
                } else {
                    DWRITE_WORD_WRAPPING_NO_WRAP
                });
                if !wrap {
                    if let Ok(ellipsis) = dwrite.CreateEllipsisTrimmingSign(&fmt) {
                        let trimming = DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        };
                        let _ = fmt.SetTrimming(&trimming, &ellipsis);
                    }
                }
            }
            Some(fmt)
        };

        Some(Self {
            d2d_factory,
            rt: None,
            brush: None,
            fmt_title: make_fmt(
                DWRITE_FONT_WEIGHT_BOLD,
                14.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
            )?,
            fmt_sub: make_fmt(
                DWRITE_FONT_WEIGHT_MEDIUM,
                11.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                false,
            )?,
            fmt_sub_wrap: make_fmt(
                DWRITE_FONT_WEIGHT_MEDIUM,
                11.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                true,
            )?,
            fmt_btn: make_fmt(
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                11.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
            )?,
            fmt_tile_title: make_fmt(
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                11.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
            )?,
            fmt_tile_sub: make_fmt(
                DWRITE_FONT_WEIGHT_MEDIUM,
                10.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
            )?,
            fmt_badge: make_fmt(
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                10.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                false,
            )?,
            icon_cache: HashMap::new(),
        })
    }

    fn evict_resources_on_hide(&mut self) {
        self.icon_cache.clear();
    }

    unsafe fn ensure_rt(&mut self, hwnd: HWND, dpi: u32) -> bool {
        let scale = (dpi as f32) / 96.0;
        let px_w = ((PHONE_HUB_WIDTH_DIP * scale).round() as u32).max(1);
        let px_h = ((PHONE_HUB_HEIGHT_DIP * scale).round() as u32).max(1);
        if let Some(ref rt) = self.rt {
            let _ = rt.Resize(&D2D_SIZE_U {
                width: px_w,
                height: px_h,
            });
            rt.SetDpi(dpi as f32, dpi as f32);
            return self.brush.is_some();
        }

        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_UNKNOWN,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: dpi as f32,
            dpiY: dpi as f32,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: px_w,
                height: px_h,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let Ok(rt) = self.d2d_factory.CreateHwndRenderTarget(&props, &hwnd_props) else {
            return false;
        };
        let Ok(brush) = rt.CreateSolidColorBrush(&rgb(255, 255, 255), None) else {
            return false;
        };
        self.icon_cache.clear();
        self.rt = Some(rt);
        self.brush = Some(brush);
        true
    }

    unsafe fn get_or_load_icon(&mut self, config_dir: &Path, pkg: &str) -> Option<ID2D1Bitmap> {
        let key = pkg.trim();
        if key.is_empty() || config_dir.as_os_str().is_empty() {
            return None;
        }
        let reload = match self.icon_cache.get(key) {
            None => true,
            Some(None) => crate::service::has_cached_phone_icon(config_dir, key),
            Some(Some(bmp)) => return Some(bmp.clone()),
        };
        if !reload {
            return None;
        }
        let rt = self.rt.as_ref()?;
        let base_rt: ID2D1RenderTarget = rt.cast().ok()?;
        let loaded = load_phone_icon_wic_bitmap(&base_rt, config_dir, key);
        if self.icon_cache.len() >= 64 {
            self.icon_cache.clear();
        }
        self.icon_cache.insert(key.to_owned(), loaded.clone());
        loaded
    }
}

struct ComStaInitGuard(bool);

impl Drop for ComStaInitGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances `CoInitializeEx` returning `S_OK` or `S_FALSE` (`hr.is_ok()`).
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Decodes `<config_dir>\phone_icons\<pkg>.png` (`<= 24 KiB`, 8-byte PNG signature verified) into
/// a premultiplied `ID2D1Bitmap` via Windows Imaging Component (`IWICImagingFactory`).
pub unsafe fn load_phone_icon_wic_bitmap(
    rt: &ID2D1RenderTarget,
    config_dir: &Path,
    package_name: &str,
) -> Option<ID2D1Bitmap> {
    let path = crate::service::phone_icon_cached_path(config_dir, package_name)?;
    let bytes = std::fs::read(&path).ok()?;
    let _ = crate::service::validate_phone_icon_png(&bytes).ok()?;

    let _com_guard = ComStaInitGuard(CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok());
    let factory: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
    let stream = factory.CreateStream().ok()?;
    stream.InitializeFromMemory(&bytes).ok()?;
    let istream: IStream = stream.cast().ok()?;
    let decoder = factory
        .CreateDecoderFromStream(&istream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
        .ok()?;
    let frame = decoder.GetFrame(0).ok()?;
    let mut w = 0u32;
    let mut h = 0u32;
    frame.GetSize(&mut w, &mut h).ok()?;
    if w == 0 || h == 0 || w > 256 || h > 256 {
        return None;
    }
    let converter = factory.CreateFormatConverter().ok()?;
    let src: IWICBitmapSource = frame.cast().ok()?;
    converter
        .Initialize(
            &src,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None::<&IWICPalette>,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
    let stride = w.checked_mul(4)?;
    let total = (stride as usize).checked_mul(h as usize)?;
    let mut pixels = vec![0u8; total];
    converter
        .CopyPixels(std::ptr::null(), stride, &mut pixels)
        .ok()?;
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    rt.CreateBitmap(
        D2D_SIZE_U {
            width: w,
            height: h,
        },
        Some(pixels.as_ptr().cast()),
        stride,
        &props,
    )
    .ok()
}

struct PhoneHubWndState {
    gfx: PhoneHubGfx,
    snapshot: PhoneHubSnapshot,
    hover_hit: PhoneHubHit,
    pressed_hit: PhoneHubHit,
    mouse_tracked: bool,
    last_deactivated_at: Option<Instant>,
    on_action: Arc<dyn Fn(PhoneHubAction) + Send + Sync>,
}

pub type PhoneHubActionCallback = Arc<dyn Fn(PhoneHubAction) + Send + Sync>;

/// UI-thread controller for the borderless Aether Glass `Phone Hub` system-tray popover.
pub struct PhoneHubController {
    hwnd: HWND,
    state: Rc<RefCell<PhoneHubWndState>>,
}

impl PhoneHubController {
    /// Creates the hidden `Phone Hub` window on the caller's Win32 UI thread (`0%` CPU idle).
    pub fn new(on_action: PhoneHubActionCallback) -> Option<Self> {
        let gfx = PhoneHubGfx::new()?;
        let state = Rc::new(RefCell::new(PhoneHubWndState {
            gfx,
            snapshot: PhoneHubSnapshot::default(),
            hover_hit: PhoneHubHit::None,
            pressed_hit: PhoneHubHit::None,
            mouse_tracked: false,
            last_deactivated_at: None,
            on_action,
        }));

        let hwnd = unsafe { create_phone_hub_window(Rc::clone(&state)) }?;
        Some(Self { hwnd, state })
    }

    pub fn is_visible(&self) -> bool {
        !self.hwnd.is_invalid() && unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    /// Updates the live snapshot and invalidates the popover ONLY if currently visible (`0%` idle).
    pub fn update_snapshot(&self, mut snapshot: PhoneHubSnapshot) {
        if !snapshot.phone_connected && snapshot.paired_iphone_name.is_none() && self.is_visible() {
            snapshot.paired_iphone_name = crate::ios_ancs::detect_paired_iphone_name();
        }
        let changed = {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            if st.snapshot != snapshot {
                st.snapshot = snapshot;
                true
            } else {
                false
            }
        };
        if changed && self.is_visible() {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    /// Toggles the `Phone Hub` popover on single left-click of the system tray icon, respecting a
    /// `240ms` deactivation guard so clicking the tray icon while open closes it cleanly.
    pub fn toggle_at_cursor(&self, mut snapshot: PhoneHubSnapshot) {
        if self.hwnd.is_invalid() {
            return;
        }
        if self.is_visible() {
            self.hide();
            return;
        }
        let recently_hidden = self
            .state
            .try_borrow()
            .ok()
            .and_then(|st| st.last_deactivated_at)
            .is_some_and(|t| t.elapsed() <= DEACTIVATE_TOGGLE_GUARD);
        if recently_hidden {
            return;
        }
        if !snapshot.phone_connected {
            snapshot.paired_iphone_name = crate::ios_ancs::detect_paired_iphone_name();
        }
        let is_light = snapshot.is_light;
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.snapshot = snapshot;
            st.hover_hit = PhoneHubHit::None;
            st.pressed_hit = PhoneHubHit::None;
        }
        unsafe {
            apply_dwm_attributes(self.hwnd, is_light);
            position_and_show_popover(self.hwnd);
        }
    }

    pub fn hide(&self) {
        if self.hwnd.is_invalid() {
            return;
        }
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.hover_hit = PhoneHubHit::None;
            st.pressed_hit = PhoneHubHit::None;
            st.last_deactivated_at = Some(Instant::now());
            st.gfx.evict_resources_on_hide();
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn destroy(&mut self) {
        if !self.hwnd.is_invalid() {
            let hwnd = self.hwnd;
            self.hwnd = HWND::default();
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

impl Drop for PhoneHubController {
    fn drop(&mut self) {
        self.destroy();
    }
}

unsafe fn hub_dpi(hwnd: HWND) -> u32 {
    let d = GetDpiForWindow(hwnd);
    if d == 0 {
        96
    } else {
        d.clamp(96, 384)
    }
}

unsafe fn apply_dwm_attributes(hwnd: HWND, is_light: bool) {
    let dark: i32 = i32::from(!is_light);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        (&dark as *const i32).cast(),
        std::mem::size_of::<i32>() as u32,
    );
    let round = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &round as *const _ as *const std::ffi::c_void,
        std::mem::size_of_val(&round) as u32,
    );
}

unsafe fn position_and_show_popover(hwnd: HWND) {
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (wl, wt, wr, wb) = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
        (
            mi.rcWork.left,
            mi.rcWork.top,
            mi.rcWork.right,
            mi.rcWork.bottom,
        )
    } else {
        (0, 0, 1920, 1040)
    };

    // Show & move once using current DPI, then re-adjust if target monitor has different DPI.
    let dpi1 = hub_dpi(hwnd);
    let scale1 = (dpi1 as f32) / 96.0;
    let w1 = (PHONE_HUB_WIDTH_DIP * scale1).round() as i32;
    let h1 = (PHONE_HUB_HEIGHT_DIP * scale1).round() as i32;
    let (x1, y1) = compute_clamped_popover_origin((pt.x, pt.y), (w1, h1), (wl, wt, wr, wb));
    let _ = SetWindowPos(hwnd, HWND_TOPMOST, x1, y1, w1, h1, SWP_SHOWWINDOW);

    let dpi2 = hub_dpi(hwnd);
    if dpi2 != dpi1 {
        let scale2 = (dpi2 as f32) / 96.0;
        let w2 = (PHONE_HUB_WIDTH_DIP * scale2).round() as i32;
        let h2 = (PHONE_HUB_HEIGHT_DIP * scale2).round() as i32;
        let (x2, y2) = compute_clamped_popover_origin((pt.x, pt.y), (w2, h2), (wl, wt, wr, wb));
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x2, y2, w2, h2, SWP_NOACTIVATE);
    }

    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(hwnd);
    let _ = InvalidateRect(hwnd, None, false);
}

unsafe fn create_phone_hub_window(state: Rc<RefCell<PhoneHubWndState>>) -> Option<HWND> {
    let hinst = GetModuleHandleW(None).ok()?;
    let class_name = w!("VeloxPhoneHubPopoverClass");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(phone_hub_wnd_proc),
        hInstance: hinst.into(),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        lpszClassName: class_name,
        ..Default::default()
    };
    let _ = RegisterClassExW(&wc);

    let raw_ptr = Rc::into_raw(state);
    let hwnd = match CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class_name,
        w!("Velox Phone Hub"),
        WS_POPUP,
        0,
        0,
        PHONE_HUB_WIDTH_DIP as i32,
        PHONE_HUB_HEIGHT_DIP as i32,
        HWND::default(),
        None,
        hinst,
        None,
    ) {
        Ok(h) if !h.is_invalid() => h,
        _ => {
            drop(Rc::from_raw(raw_ptr));
            return None;
        }
    };

    SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_ptr as isize);
    DragAcceptFiles(hwnd, true);
    for msg_id in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
        let _ = ChangeWindowMessageFilterEx(hwnd, msg_id, MSGFLT_ALLOW, None);
    }
    apply_dwm_attributes(hwnd, false);
    Some(hwnd)
}

unsafe fn draw_rounded_box(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    rc: HubRect,
    radius: f32,
    fill: D2D1_COLOR_F,
    border: D2D1_COLOR_F,
    stroke: f32,
) {
    let rr = D2D1_ROUNDED_RECT {
        rect: rc.to_d2d(),
        radiusX: radius,
        radiusY: radius,
    };
    brush.SetColor(&fill);
    rt.FillRoundedRectangle(&rr, brush);
    if stroke > 0.0 {
        brush.SetColor(&border);
        rt.DrawRoundedRectangle(&rr, brush, stroke, None);
    }
}

unsafe fn draw_hub_text(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    text: &str,
    fmt: &IDWriteTextFormat,
    rc: HubRect,
    color: D2D1_COLOR_F,
) {
    if text.is_empty() || rc.w <= 0.0 || rc.h <= 0.0 {
        return;
    }
    let utf16: Vec<u16> = text.encode_utf16().collect();
    brush.SetColor(&color);
    rt.DrawText(
        &utf16,
        fmt,
        &rc.to_d2d(),
        brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

unsafe fn paint_phone_hub(hwnd: HWND, st: &mut PhoneHubWndState) {
    let dpi = hub_dpi(hwnd);
    if !st.gfx.ensure_rt(hwnd, dpi) {
        return;
    }

    // Pre-decode any visible notification icons before borrowing `rt` / `brush`.
    let cfg_dir = st.snapshot.config_dir.clone();
    let pkgs: Vec<String> = st
        .snapshot
        .notifications
        .iter()
        .take(3)
        .map(|n| n.package_name.clone())
        .collect();
    let mut row_icons: Vec<Option<ID2D1Bitmap>> = Vec::with_capacity(3);
    for pkg in &pkgs {
        row_icons.push(st.gfx.get_or_load_icon(&cfg_dir, pkg));
    }

    let (Some(ref rt), Some(ref brush)) = (&st.gfx.rt, &st.gfx.brush) else {
        return;
    };
    let snap = &st.snapshot;
    let en = snap.is_english;
    let pal = HubPalette::from_snapshot(snap);
    let layout = compute_phone_hub_layout(
        snap.phone_connected,
        snap.call_ringing,
        snap.paired_iphone_name.is_some(),
    );

    rt.BeginDraw();
    rt.Clear(Some(&pal.bg));

    // Outer specular border
    let outer = HubRect::new(0.5, 0.5, PHONE_HUB_WIDTH_DIP - 1.0, PHONE_HUB_HEIGHT_DIP - 1.0);
    let outer_rr = D2D1_ROUNDED_RECT {
        rect: outer.to_d2d(),
        radiusX: 12.0,
        radiusY: 12.0,
    };
    brush.SetColor(&pal.outer_border);
    rt.DrawRoundedRectangle(&outer_rr, brush, 1.0, None);
    if !pal.is_light {
        brush.SetColor(&rgba(0xFF, 0xFF, 0xFF, 0.16));
        rt.DrawLine(
            D2D_POINT_2F { x: 18.0, y: 1.0 },
            D2D_POINT_2F {
                x: PHONE_HUB_WIDTH_DIP - 18.0,
                y: 1.0,
            },
            brush,
            1.0,
            None,
        );
    }

    // Header: Phone name + live status/battery pill + `Dashboard →`
    let title_str = if snap.phone_connected && !snap.phone_name.trim().is_empty() {
        snap.phone_name.trim()
    } else {
        "Phone Hub"
    };
    draw_hub_text(
        rt,
        brush,
        title_str,
        &st.gfx.fmt_title,
        HubRect::new(16.0, 12.0, 152.0, 28.0),
        pal.text_primary,
    );

    if snap.phone_connected {
        let bat_text = match snap.battery_pct {
            Some(pct) => crate::notchie::format_battery_badge(pct, snap.charging),
            None => snap
                .network_label
                .clone()
                .unwrap_or_else(|| "● Live".to_owned()),
        };
        let low_bat = snap.battery_pct.is_some_and(|p| !snap.charging && p <= 15);
        let pill_rc = HubRect::new(172.0, 15.0, 62.0, 22.0);
        draw_rounded_box(
            rt,
            brush,
            pill_rc,
            11.0,
            if low_bat {
                pal.red_soft
            } else {
                pal.green_soft
            },
            if low_bat { pal.red } else { pal.green },
            1.0,
        );
        draw_hub_text(
            rt,
            brush,
            &bat_text,
            &st.gfx.fmt_badge,
            pill_rc,
            if low_bat { pal.red } else { pal.green },
        );
    }

    let dash_hov = st.hover_hit == PhoneHubHit::OpenDashboard;
    draw_rounded_box(
        rt,
        brush,
        layout.open_dashboard,
        13.0,
        if dash_hov {
            pal.accent_soft_bg
        } else {
            pal.card_bg
        },
        if dash_hov {
            pal.accent_soft_border
        } else {
            pal.card_border
        },
        1.0,
    );
    draw_hub_text(
        rt,
        brush,
        "Dashboard →",
        &st.gfx.fmt_btn,
        layout.open_dashboard,
        if dash_hov && pal.is_light {
            pal.accent
        } else {
            pal.text_primary
        },
    );

    if !snap.phone_connected {
        if let (Some(card_rc), Some(cta_rc)) = (layout.disconnected_card, layout.link_phone_cta) {
            draw_rounded_box(
                rt,
                brush,
                card_rc,
                16.0,
                pal.card_bg,
                pal.card_border,
                1.0,
            );
            draw_hub_text(
                rt,
                brush,
                if en {
                    "No phone connected"
                } else {
                    "Nessun telefono collegato"
                },
                &st.gfx.fmt_btn,
                HubRect::new(card_rc.x + 14.0, card_rc.y + 18.0, card_rc.w - 28.0, 24.0),
                pal.text_primary,
            );
            draw_hub_text(
                rt,
                brush,
                if en {
                    "Link your Android phone (0% background video) for calls, notifications, Xbox gamepad & webcam."
                } else {
                    "Collega il tuo Android (0% video in background) per chiamate, notifiche, gamepad Xbox e webcam."
                },
                &st.gfx.fmt_sub_wrap,
                HubRect::new(card_rc.x + 16.0, card_rc.y + 46.0, card_rc.w - 32.0, 62.0),
                pal.text_secondary,
            );
            let cta_hov = st.hover_hit == PhoneHubHit::LinkPhoneCta;
            draw_rounded_box(
                rt,
                brush,
                cta_rc,
                19.0,
                pal.accent,
                if cta_hov {
                    pal.text_primary
                } else {
                    pal.accent_soft_border
                },
                1.0,
            );
            draw_hub_text(
                rt,
                brush,
                if en { "Link phone" } else { "Collega telefono" },
                &st.gfx.fmt_btn,
                cta_rc,
                pal.accent_ink,
            );
        }

        if let (Some(note_rc), Some(ref iphone_name)) =
            (layout.iphone_note, &snap.paired_iphone_name)
        {
            let iph_hov = st.hover_hit == PhoneHubHit::IphoneVeloxWebNote;
            draw_rounded_box(
                rt,
                brush,
                note_rc,
                14.0,
                if iph_hov {
                    pal.accent_soft_bg
                } else {
                    pal.card_bg
                },
                pal.accent_soft_border,
                1.0,
            );
            draw_hub_text(
                rt,
                brush,
                if en {
                    "iPhone detected · Use Velox Web"
                } else {
                    "iPhone rilevato · Usa Velox Web"
                },
                &st.gfx.fmt_btn,
                HubRect::new(note_rc.x + 10.0, note_rc.y + 6.0, note_rc.w - 20.0, 22.0),
                pal.accent,
            );
            draw_hub_text(
                rt,
                brush,
                iphone_name,
                &st.gfx.fmt_tile_sub,
                HubRect::new(note_rc.x + 10.0, note_rc.y + 28.0, note_rc.w - 20.0, 18.0),
                pal.text_secondary,
            );
        }
    } else {
        // Incoming Call Banner (when ringing)
        if let (Some(banner_rc), Some(ans_rc), Some(rej_rc), Some(sil_rc)) = (
            layout.call_banner,
            layout.call_answer,
            layout.call_reject,
            layout.call_silence,
        ) {
            draw_rounded_box(rt, brush, banner_rc, 14.0, pal.green_soft, pal.green, 1.0);
            let caller = snap
                .caller_label
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(if en {
                    "Incoming call"
                } else {
                    "Chiamata in arrivo"
                });
            let heading = if en {
                format!("📞 Incoming: {caller}")
            } else {
                format!("📞 In arrivo: {caller}")
            };
            draw_hub_text(
                rt,
                brush,
                &heading,
                &st.gfx.fmt_sub,
                HubRect::new(banner_rc.x + 10.0, banner_rc.y + 4.0, banner_rc.w - 20.0, 22.0),
                pal.text_primary,
            );

            let ans_hov = st.hover_hit == PhoneHubHit::CallAnswer;
            draw_rounded_box(
                rt,
                brush,
                ans_rc,
                14.0,
                if ans_hov { pal.green } else { pal.card_bg },
                pal.green,
                1.0,
            );
            draw_hub_text(
                rt,
                brush,
                if en { "Answer" } else { "Rispondi" },
                &st.gfx.fmt_btn,
                ans_rc,
                if ans_hov {
                    rgb(0x10, 0x11, 0x14)
                } else {
                    pal.green
                },
            );

            let rej_hov = st.hover_hit == PhoneHubHit::CallReject;
            draw_rounded_box(
                rt,
                brush,
                rej_rc,
                14.0,
                if rej_hov { pal.red } else { pal.red_soft },
                pal.red,
                1.0,
            );
            draw_hub_text(
                rt,
                brush,
                if en { "Decline" } else { "Rifiuta" },
                &st.gfx.fmt_btn,
                rej_rc,
                if rej_hov {
                    rgb(0xFF, 0xFF, 0xFF)
                } else {
                    pal.red
                },
            );

            let sil_hov = st.hover_hit == PhoneHubHit::CallSilence;
            draw_rounded_box(
                rt,
                brush,
                sil_rc,
                14.0,
                if sil_hov { pal.card_hover } else { pal.card_bg },
                pal.card_border,
                1.0,
            );
            draw_hub_text(
                rt,
                brush,
                if en { "Mute" } else { "Silenzia" },
                &st.gfx.fmt_btn,
                sil_rc,
                pal.text_primary,
            );
        }

        // 2x3 Quick Toggles Grid
        let ringer_sub = match snap.ringer_mode {
            AetherRingerMode::Normal => {
                if en {
                    "Normal"
                } else {
                    "Normale"
                }
            }
            AetherRingerMode::Vibrate => {
                if en {
                    "Vibrate"
                } else {
                    "Vibra"
                }
            }
            AetherRingerMode::Silent => {
                if en {
                    "Silent"
                } else {
                    "Silenzioso"
                }
            }
        };
        let gp_sub = if snap.vigem_installing {
            if en {
                "Installing…"
            } else {
                "Installa…"
            }
        } else if snap.gamepad_active {
            "Xbox 360 ON"
        } else if !snap.vigem_available {
            if en {
                "Install driver"
            } else {
                "Installa driver"
            }
        } else if en {
            "Xbox 360"
        } else {
            "Pronto"
        };
        let cam_sub = if snap.webcam_active {
            "MJPEG ON"
        } else if en {
            "Off"
        } else {
            "Spenta"
        };

        let tiles: [(PhoneHubHit, &str, &str, bool, D2D1_COLOR_F, D2D1_COLOR_F); 6] = [
            (
                PhoneHubHit::QuickRing,
                if en {
                    if snap.ringing_phone {
                        "Stop"
                    } else {
                        "Ring"
                    }
                } else if snap.ringing_phone {
                    "Ferma"
                } else {
                    "Squilla"
                },
                "10s",
                snap.ringing_phone,
                pal.red_soft,
                pal.red,
            ),
            (
                PhoneHubHit::QuickDnd,
                "DND",
                if snap.dnd_enabled { "ON" } else { "OFF" },
                snap.dnd_enabled,
                pal.violet_soft,
                pal.violet,
            ),
            (
                PhoneHubHit::QuickTorch,
                if en { "Torch" } else { "Torcia" },
                if snap.torch_on { "ON" } else { "OFF" },
                snap.torch_on,
                pal.amber_soft,
                pal.amber,
            ),
            (
                PhoneHubHit::QuickRinger,
                if en { "Ringer" } else { "Suoneria" },
                ringer_sub,
                snap.ringer_mode != AetherRingerMode::Normal,
                pal.accent_soft_bg,
                pal.accent,
            ),
            (
                PhoneHubHit::QuickGamepad,
                "🎮 Gamepad",
                gp_sub,
                snap.gamepad_active,
                pal.green_soft,
                pal.green,
            ),
            (
                PhoneHubHit::QuickWebcam,
                "📷 Webcam",
                cam_sub,
                snap.webcam_active,
                pal.accent_soft_bg,
                pal.accent,
            ),
        ];

        for (idx, (hit_id, title, sub, active, act_bg, act_col)) in tiles.iter().enumerate() {
            let rc = layout.quick_tiles[idx];
            let hov = st.hover_hit == *hit_id;
            let fill = if *active {
                *act_bg
            } else if hov {
                pal.card_hover
            } else {
                pal.card_bg
            };
            let border = if *active {
                *act_col
            } else if hov {
                pal.accent_soft_border
            } else {
                pal.card_border
            };
            draw_rounded_box(rt, brush, rc, 13.0, fill, border, 1.0);
            draw_hub_text(
                rt,
                brush,
                title,
                &st.gfx.fmt_tile_title,
                HubRect::new(rc.x + 4.0, rc.y + 6.0, rc.w - 8.0, (rc.h * 0.46).max(18.0)),
                if *active { *act_col } else { pal.text_primary },
            );
            draw_hub_text(
                rt,
                brush,
                sub,
                &st.gfx.fmt_tile_sub,
                HubRect::new(
                    rc.x + 4.0,
                    rc.y + rc.h * 0.50,
                    rc.w - 8.0,
                    (rc.h * 0.42).max(14.0),
                ),
                if *active {
                    *act_col
                } else {
                    pal.text_secondary
                },
            );
        }

        // Latest 3 Android Notifications
        if snap.notifications.is_empty() {
            let empty_rc = HubRect::new(
                layout.notif_rows[0].x,
                layout.notif_rows[0].y,
                layout.notif_rows[0].w,
                (layout.notif_rows[2].y + layout.notif_rows[2].h) - layout.notif_rows[0].y,
            );
            draw_rounded_box(rt, brush, empty_rc, 14.0, pal.card_bg, pal.card_border, 1.0);
            draw_hub_text(
                rt,
                brush,
                if en {
                    "No recent Android notifications"
                } else {
                    "Nessuna notifica recente dal telefono"
                },
                &st.gfx.fmt_btn,
                empty_rc,
                pal.text_muted,
            );
        } else {
            for (idx, notif) in snap.notifications.iter().take(3).enumerate() {
                let rc = layout.notif_rows[idx];
                let hov = st.hover_hit == PhoneHubHit::NotificationRow(idx);
                draw_rounded_box(
                    rt,
                    brush,
                    rc,
                    12.0,
                    if hov { pal.card_hover } else { pal.card_bg },
                    if hov {
                        pal.accent_soft_border
                    } else {
                        pal.card_border
                    },
                    1.0,
                );
                let icon_sz = (rc.h - 12.0).clamp(28.0, 36.0);
                let ix = rc.x + 8.0;
                let iy = rc.y + (rc.h - icon_sz) * 0.5;
                if let Some(Some(ref bmp)) = row_icons.get(idx) {
                    let dest = D2D_RECT_F {
                        left: ix,
                        top: iy,
                        right: ix + icon_sz,
                        bottom: iy + icon_sz,
                    };
                    rt.DrawBitmap(
                        bmp,
                        Some(&dest),
                        1.0,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                } else {
                    let badge_rc = HubRect::new(ix, iy, icon_sz, icon_sz);
                    draw_rounded_box(
                        rt,
                        brush,
                        badge_rc,
                        9.0,
                        pal.accent_soft_bg,
                        pal.accent_soft_border,
                        1.0,
                    );
                    let mono: String = notif
                        .app_name
                        .chars()
                        .find(|c| c.is_alphanumeric())
                        .unwrap_or('A')
                        .to_uppercase()
                        .collect();
                    draw_hub_text(
                        rt,
                        brush,
                        &mono,
                        &st.gfx.fmt_btn,
                        badge_rc,
                        pal.accent,
                    );
                }
                let tx = ix + icon_sz + 8.0;
                let tw = (rc.x + rc.w - tx - 8.0).max(40.0);
                let head = if notif.title.trim().is_empty() {
                    notif.app_name.clone()
                } else if notif.app_name.trim().is_empty() {
                    notif.title.clone()
                } else {
                    format!("{} · {}", notif.app_name.trim(), notif.title.trim())
                };
                draw_hub_text(
                    rt,
                    brush,
                    &head,
                    &st.gfx.fmt_sub,
                    HubRect::new(tx, rc.y + 4.0, tw, (rc.h * 0.45).max(16.0)),
                    pal.text_primary,
                );
                draw_hub_text(
                    rt,
                    brush,
                    notif.body.trim(),
                    &st.gfx.fmt_sub,
                    HubRect::new(tx, rc.y + rc.h * 0.48, tw, (rc.h * 0.45).max(15.0)),
                    pal.text_secondary,
                );
            }
        }
    }

    // Shared Now Playing Mini-Bar (`⏮ ⏯ ⏭`)
    draw_rounded_box(
        rt,
        brush,
        layout.media_bar,
        13.0,
        pal.card_bg,
        pal.card_border,
        1.0,
    );
    let media_title = snap
        .now_playing_title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .map(|t| match snap.now_playing_artist.as_deref() {
            Some(a) if !a.trim().is_empty() => format!("{t} — {a}"),
            _ => t.to_owned(),
        })
        .unwrap_or_else(|| {
            if en {
                "Media controls ready".to_owned()
            } else {
                "Controlli multimediali pronti".to_owned()
            }
        });
    draw_hub_text(
        rt,
        brush,
        &media_title,
        &st.gfx.fmt_sub,
        HubRect::new(
            layout.media_bar.x + 12.0,
            layout.media_bar.y + 4.0,
            198.0,
            layout.media_bar.h - 8.0,
        ),
        pal.text_primary,
    );
    for (rc, hit_id, glyph) in [
        (layout.media_prev, PhoneHubHit::MediaPrev, "⏮"),
        (
            layout.media_play,
            PhoneHubHit::MediaPlayPause,
            if snap.is_playing { "⏸" } else { "▶" },
        ),
        (layout.media_next, PhoneHubHit::MediaNext, "⏭"),
    ] {
        let hov = st.hover_hit == hit_id;
        draw_rounded_box(
            rt,
            brush,
            rc,
            9.0,
            if hov {
                pal.accent_soft_bg
            } else {
                pal.card_hover
            },
            if hov {
                pal.accent_soft_border
            } else {
                pal.card_border
            },
            1.0,
        );
        draw_hub_text(rt, brush, glyph, &st.gfx.fmt_btn, rc, pal.text_primary);
    }

    // UIPI-Safe File Dropzone (connected) or footer tip (disconnected)
    let drop_hov = snap.phone_connected && st.hover_hit == PhoneHubHit::FileDropzone;
    draw_rounded_box(
        rt,
        brush,
        layout.dropzone,
        14.0,
        if drop_hov {
            pal.accent_soft_bg
        } else {
            pal.card_bg
        },
        if snap.phone_connected {
            pal.accent_soft_border
        } else {
            pal.card_border
        },
        1.0,
    );
    let (drop_label, drop_col) = if let Some((ref fb, is_err)) = snap.drop_feedback {
        (
            fb.as_str(),
            if is_err { pal.red } else { pal.green },
        )
    } else if snap.phone_connected {
        (
            if en {
                "Drop files here (or click) to send to phone"
            } else {
                "Trascina file qui (o clicca) per inviarli al telefono"
            },
            pal.text_secondary,
        )
    } else {
        (
            if en {
                "Double-click the tray icon to open the full Dashboard"
            } else {
                "Doppio click sull'icona tray per aprire la Dashboard"
            },
            pal.text_muted,
        )
    };
    draw_hub_text(
        rt,
        brush,
        drop_label,
        &st.gfx.fmt_sub_wrap,
        HubRect::new(
            layout.dropzone.x + 10.0,
            layout.dropzone.y + 4.0,
            layout.dropzone.w - 20.0,
            layout.dropzone.h - 8.0,
        ),
        drop_col,
    );

    if rt.EndDraw(None, None).is_err() {
        st.gfx.rt = None;
        st.gfx.brush = None;
        st.gfx.icon_cache.clear();
    }
}

unsafe fn handle_hub_drop_files(hwnd: HWND, cell: &RefCell<PhoneHubWndState>, wparam: WPARAM) {
    struct DropGuard(HDROP);
    impl Drop for DropGuard {
        fn drop(&mut self) {
            unsafe { DragFinish(self.0) };
        }
    }
    let hdrop = HDROP(wparam.0 as *mut std::ffi::c_void);
    if hdrop.0.is_null() {
        return;
    }
    let _guard = DropGuard(hdrop);

    let count = DragQueryFileW(hdrop, u32::MAX, None) as usize;
    if count == 0 {
        return;
    }
    let capped = count.min(32);
    let mut raw_paths = Vec::with_capacity(capped);
    let mut bad_utf8 = false;
    for idx in 0..capped {
        let needed = DragQueryFileW(hdrop, idx as u32, None) as usize;
        if needed == 0 || needed > 4096 {
            continue;
        }
        let mut buf = vec![0u16; needed + 1];
        let copied = DragQueryFileW(hdrop, idx as u32, Some(&mut buf)) as usize;
        if copied > 0 && copied <= buf.len() && !buf[..copied].contains(&0) {
            match PathBuf::from(OsString::from_wide(&buf[..copied]))
                .into_os_string()
                .into_string()
            {
                Ok(s) if !s.is_empty() => raw_paths.push(s),
                _ => bad_utf8 = true,
            }
        }
    }

    let validated = if bad_utf8 || raw_paths.is_empty() {
        Err("Invalid file path".to_owned())
    } else {
        validate_safe_drop_paths(&raw_paths).map_err(|e| e.to_string())
    };

    let mut action_to_fire: Option<(PhoneHubActionCallback, PhoneHubAction)> = None;
    if let Ok(mut st) = cell.try_borrow_mut() {
        match validated {
            Ok(paths) if st.snapshot.phone_connected => {
                let msg = if st.snapshot.is_english {
                    format!("Sending {} file(s)…", paths.len())
                } else {
                    format!("Invio di {} file…", paths.len())
                };
                st.snapshot.drop_feedback = Some((msg, false));
                action_to_fire = Some((
                    Arc::clone(&st.on_action),
                    PhoneHubAction::SendDroppedFiles(paths),
                ));
            }
            Ok(_) => {
                let msg = if st.snapshot.is_english {
                    "Connect a phone first to send files".to_owned()
                } else {
                    "Collega prima un telefono per inviare file".to_owned()
                };
                st.snapshot.drop_feedback = Some((msg, true));
            }
            Err(err) => {
                st.snapshot.drop_feedback = Some((err, true));
            }
        }
    }
    let _ = InvalidateRect(hwnd, None, false);
    if let Some((cb, act)) = action_to_fire {
        cb(act);
    }
}

unsafe extern "system" fn phone_hub_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let res = catch_unwind(AssertUnwindSafe(|| {
        phone_hub_wnd_proc_inner(hwnd, msg, wparam, lparam)
    }));
    match res {
        Ok(lr) => lr,
        Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn phone_hub_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PhoneHubWndState>;
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            if !raw_ptr.is_null() {
                if let Ok(mut st) = (&*raw_ptr).try_borrow_mut() {
                    paint_phone_hub(hwnd, &mut st);
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let active_state = (wparam.0 & 0xFFFF) as u32;
            if active_state == WA_INACTIVE && IsWindowVisible(hwnd).as_bool() {
                if !raw_ptr.is_null() {
                    if let Ok(mut st) = (&*raw_ptr).try_borrow_mut() {
                        st.last_deactivated_at = Some(Instant::now());
                        st.hover_hit = PhoneHubHit::None;
                        st.pressed_hit = PhoneHubHit::None;
                        st.mouse_tracked = false;
                        st.snapshot.drop_feedback = None;
                        st.gfx.evict_resources_on_hide();
                    }
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                if !raw_ptr.is_null() {
                    if let Ok(mut st) = (&*raw_ptr).try_borrow_mut() {
                        st.gfx.evict_resources_on_hide();
                    }
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                let rc = &*suggested;
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    rc.left,
                    rc.top,
                    (rc.right - rc.left).max(1),
                    (rc.bottom - rc.top).max(1),
                    SWP_NOACTIVATE,
                );
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_SETCURSOR if !raw_ptr.is_null() => {
            let hand = (&*raw_ptr)
                .try_borrow()
                .map(|st| st.hover_hit != PhoneHubHit::None)
                .unwrap_or(false);
            if let Ok(cur) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                let _ = SetCursor(cur);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE if !raw_ptr.is_null() => {
            let scale = (hub_dpi(hwnd) as f32) / 96.0;
            let dx = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
            let dy = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
            let mut need_track = false;
            let mut changed = false;
            if let Ok(mut st) = (&*raw_ptr).try_borrow_mut() {
                if !st.mouse_tracked {
                    st.mouse_tracked = true;
                    need_track = true;
                }
                let next_hit = hit_test_phone_hub(&st.snapshot, dx, dy);
                if st.hover_hit != next_hit {
                    st.hover_hit = next_hit;
                    changed = true;
                }
            }
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE if !raw_ptr.is_null() => {
            let mut changed = false;
            if let Ok(mut st) = (&*raw_ptr).try_borrow_mut() {
                st.mouse_tracked = false;
                if st.hover_hit != PhoneHubHit::None {
                    st.hover_hit = PhoneHubHit::None;
                    changed = true;
                }
            }
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN if !raw_ptr.is_null() => {
            let scale = (hub_dpi(hwnd) as f32) / 96.0;
            let dx = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
            let dy = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
            if let Ok(mut st) = (&*raw_ptr).try_borrow_mut() {
                st.pressed_hit = hit_test_phone_hub(&st.snapshot, dx, dy);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP if !raw_ptr.is_null() => {
            let scale = (hub_dpi(hwnd) as f32) / 96.0;
            let dx = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
            let dy = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
            let mut dispatch: Option<(PhoneHubActionCallback, PhoneHubAction, bool)> = None;
            if let Ok(mut st) = (&*raw_ptr).try_borrow_mut() {
                let up_hit = hit_test_phone_hub(&st.snapshot, dx, dy);
                let pressed = st.pressed_hit;
                st.pressed_hit = PhoneHubHit::None;
                if up_hit != PhoneHubHit::None && (pressed == up_hit || pressed == PhoneHubHit::None)
                {
                    let cb = Arc::clone(&st.on_action);
                    dispatch = match up_hit {
                        PhoneHubHit::None => None,
                        PhoneHubHit::OpenDashboard => {
                            Some((cb, PhoneHubAction::OpenDashboard, true))
                        }
                        PhoneHubHit::LinkPhoneCta => {
                            Some((cb, PhoneHubAction::OpenPhoneLinkView, true))
                        }
                        PhoneHubHit::IphoneVeloxWebNote => {
                            Some((cb, PhoneHubAction::OpenVeloxWebView, true))
                        }
                        PhoneHubHit::NotificationRow(_) => {
                            Some((cb, PhoneHubAction::OpenNotificationsView, true))
                        }
                        PhoneHubHit::CallAnswer => Some((
                            cb,
                            PhoneHubAction::CallControl(AetherCallControlAction::Answer),
                            false,
                        )),
                        PhoneHubHit::CallReject => Some((
                            cb,
                            PhoneHubAction::CallControl(AetherCallControlAction::Reject),
                            false,
                        )),
                        PhoneHubHit::CallSilence => Some((
                            cb,
                            PhoneHubAction::CallControl(AetherCallControlAction::SilenceRinger),
                            false,
                        )),
                        PhoneHubHit::QuickRing => Some((cb, PhoneHubAction::ToggleRing, false)),
                        PhoneHubHit::QuickDnd => Some((cb, PhoneHubAction::ToggleDnd, false)),
                        PhoneHubHit::QuickTorch => Some((cb, PhoneHubAction::ToggleTorch, false)),
                        PhoneHubHit::QuickRinger => Some((cb, PhoneHubAction::CycleRinger, false)),
                        PhoneHubHit::QuickGamepad => {
                            Some((cb, PhoneHubAction::ToggleGamepad, false))
                        }
                        PhoneHubHit::QuickWebcam => {
                            Some((cb, PhoneHubAction::ToggleWebcam, true))
                        }
                        PhoneHubHit::MediaPrev => Some((cb, PhoneHubAction::MediaPrev, false)),
                        PhoneHubHit::MediaPlayPause => {
                            Some((cb, PhoneHubAction::MediaPlayPause, false))
                        }
                        PhoneHubHit::MediaNext => Some((cb, PhoneHubAction::MediaNext, false)),
                        PhoneHubHit::FileDropzone => {
                            Some((cb, PhoneHubAction::PickFilesToSend, true))
                        }
                    };
                }
            }
            if let Some((cb, act, hide_after)) = dispatch {
                if hide_after {
                    if let Ok(mut st) = (&*raw_ptr).try_borrow_mut() {
                        st.gfx.evict_resources_on_hide();
                    }
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                cb(act);
            }
            LRESULT(0)
        }
        WM_DROPFILES if !raw_ptr.is_null() => {
            handle_hub_drop_files(hwnd, &*raw_ptr, wparam);
            LRESULT(0)
        }
        WM_DESTROY => {
            DragAcceptFiles(hwnd, false);
            if !raw_ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                // SAFETY: Reclaims the `Rc` stored via `Rc::into_raw` in `create_phone_hub_window`.
                drop(Rc::from_raw(raw_ptr));
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_disjoint_in_hub(rects: &[HubRect]) {
        for (i, &r) in rects.iter().enumerate() {
            assert!(r.x >= 0.0 && r.y >= 0.0, "negative origin at {i}: {r:?}");
            assert!(r.w > 0.0 && r.h > 0.0, "empty size at {i}: {r:?}");
            assert!(
                r.x + r.w <= PHONE_HUB_WIDTH_DIP && r.y + r.h <= PHONE_HUB_HEIGHT_DIP,
                "out of 348x468 bounds at {i}: {r:?}"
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
    fn phone_hub_layouts_fit_348x468_with_zero_overlap_and_wcag_aa_contrast() {
        // 1. Connected normal layout
        let normal = compute_phone_hub_layout(true, false, false);
        let mut normal_rects = vec![normal.open_dashboard, normal.media_bar, normal.dropzone];
        normal_rects.extend_from_slice(&normal.quick_tiles);
        normal_rects.extend_from_slice(&normal.notif_rows);
        assert_disjoint_in_hub(&normal_rects);

        // 2. Connected incoming-call ringing layout
        let ringing = compute_phone_hub_layout(true, true, false);
        let mut ring_rects = vec![
            ringing.open_dashboard,
            ringing.call_banner.unwrap(),
            ringing.media_bar,
            ringing.dropzone,
        ];
        ring_rects.extend_from_slice(&ringing.quick_tiles);
        ring_rects.extend_from_slice(&ringing.notif_rows);
        assert_disjoint_in_hub(&ring_rects);
        assert_disjoint_in_hub(&[
            ringing.call_answer.unwrap(),
            ringing.call_reject.unwrap(),
            ringing.call_silence.unwrap(),
        ]);

        // 3. Disconnected + paired iPhone layout
        let disc = compute_phone_hub_layout(false, false, true);
        assert_disjoint_in_hub(&[
            disc.open_dashboard,
            disc.disconnected_card.unwrap(),
            disc.iphone_note.unwrap(),
            disc.media_bar,
            disc.dropzone,
        ]);

        // 4. Work-area clamping around taskbar corners
        let (ox, oy) =
            compute_clamped_popover_origin((1910, 1035), (348, 468), (0, 0, 1920, 1040));
        assert!(ox >= 8 && ox + 348 <= 1912);
        assert!(oy >= 8 && oy + 468 <= 1032);

        // 5. WCAG AA >= 4.5:1 contrast in both Dark and Light palettes
        let dark_bg = (0x15, 0x15, 0x18);
        assert!(crate::notchie::wcag_contrast_ratio((0xF5, 0xF7, 0xFA), dark_bg) >= 4.5);
        assert!(crate::notchie::wcag_contrast_ratio((0x98, 0xA4, 0xB8), dark_bg) >= 4.5);
        let light_bg = (0xF4, 0xF6, 0xFB);
        assert!(crate::notchie::wcag_contrast_ratio((0x0F, 0x17, 0x2A), light_bg) >= 4.5);
        assert!(crate::notchie::wcag_contrast_ratio((0x47, 0x55, 0x69), light_bg) >= 4.5);
    }
}
