//! Hardware-accelerated Direct2D + DirectWrite UI renderer for Velox Desktop (`Velox.exe`).
//!
//! **"Aether Glass × Parsec Grid" Edition** (`1020 × 650` DIP default, resizable min `860 × 560` DIP):
//! - Integrated custom frameless titlebar (`TITLEBAR_H = 40 DIP`) with native Windows 11 window
//!   controls (`—`, `□`, `×` with `#C42B1C` hover) and seamless continuous Aether Glass canvas
//!   (`#151518` base + `#0A84FF` 12% top-left & `#5E5CE6` 9% bottom-right soft radial blooms).
//! - Ultra-slim navigation-only sidebar (`SIDEBAR_W = 204 DIP`, `1px` `rgba(255,255,255,0.07)` hairline)
//!   with Logo, clickable `Online` / `Invisibile` toggle pill, and 3 nav pills (`Dispositivi`,
//!   `Condividi questo PC`, `Impostazioni`). Zero device list in sidebar -> zero double selection.
//! - Parsec-style Home `"I miei dispositivi"`: full-width protagonist search pill + responsive
//!   2–3 column Aether Glass device grid (`radius: 20px`, `rgba(235,242,255,0.062)`, `1px` top
//!   specular rim, 1 primary `#6EB5FF` pill CTA + subtle `⋮` menu) + dashed `+ Aggiungi dispositivo`.
//! - Clean `Condividi questo PC` stage (QR + Quick Access Code hero + quiet PC/Tag footer),
//!   `Impostazioni` with `Qualità streaming` in `Generale` and collapsible `▸ Avanzate`,
//!   centered In-App Approval Modal, and 6 standalone Direct2D dialogs.

#![cfg(windows)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use velox_core::activity::ActivityKind;
use velox_core::protocol::{AetherDropKind, AetherRingerMode, ChromaMode};
use velox_core::qr::QrCode;
use velox_core::settings::{
    GraphicsEngine, KvmEdge, ResolutionMode, UiAccentColor, UiStyleMode, UiThemeMode,
    VeloxSettings,
};

use crate::i18n::{pick, tr, UiLanguage};
use windows::core::{Interface, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory,
    ID2D1LinearGradientBrush, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_CAP_STYLE_ROUND,
    D2D1_DASH_STYLE_CUSTOM, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
    D2D1_LAYER_OPTIONS_NONE, D2D1_LAYER_PARAMETERS, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_LINE_JOIN_ROUND, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};

// ── Canvas & Layout Constants (DIPs) ──────────────────────────────────────────────────────────

pub const DASHBOARD_W: i32 = 1020;
pub const DASHBOARD_H: i32 = 650;
pub const DASHBOARD_MIN_W: i32 = 860;
pub const DASHBOARD_MIN_H: i32 = 560;

pub const TITLEBAR_H: f32 = 40.0;
pub const WIN_CTRL_W: f32 = 46.0;
pub const WIN_CTRL_H: f32 = 36.0;

pub const SIDEBAR_W: f32 = 224.0;
pub const SIDEBAR_PAD_X: f32 = 14.0;
pub const SIDEBAR_INNER_W: f32 = 196.0;
pub const SIDEBAR_NAV_H: f32 = 34.0;
pub const SIDEBAR_NAV_GAP: f32 = 4.0;
pub const SIDEBAR_GROUP_GAP: f32 = 12.0;

pub const STAGE_PAD_X: f32 = 28.0;
pub const STAGE_HEADER_TOP: f32 = 38.0;
pub const HOME_SEARCH_Y: f32 = 98.0;
pub const HOME_SEARCH_H: f32 = 44.0;
pub const HOME_GRID_TOP: f32 = 158.0;
pub const STAGE_CONTENT_TOP: f32 = 108.0;

pub const HOME_ACTIVE_BAR_H: f32 = 88.0;
pub const HOME_ACTIVE_BAR_PHONE_ROW_H: f32 = 44.0;
pub const HOME_ACTIVE_BAR_NOW_PLAYING_H: f32 = 140.0;
pub const HOME_ACTIVE_BAR_GAP: f32 = 14.0;

/// Computes the exact height of the Connected Device Hero Card in DIPs.
pub fn compute_active_hero_height(has_phone_controls: bool, has_now_playing: bool) -> f32 {
    let mut h = HOME_ACTIVE_BAR_H;
    if has_phone_controls {
        h += HOME_ACTIVE_BAR_PHONE_ROW_H;
    }
    if has_now_playing {
        h += HOME_ACTIVE_BAR_NOW_PLAYING_H - HOME_ACTIVE_BAR_H;
    }
    h
}
pub const GRID_CARD_H: f32 = 174.0;
pub const GRID_GAP: f32 = 18.0;
pub const CLIPBOARD_CARD_H: f32 = 86.0;
pub const CLIPBOARD_CARD_GAP: f32 = 12.0;
pub const REZUME_CARD_H: f32 = 82.0;
pub const REZUME_CARD_GAP: f32 = 10.0;
pub const NOTIFICATION_CARD_H: f32 = 108.0;
pub const NOTIFICATION_CARD_GAP: f32 = 12.0;
pub const ACTIVITY_FILTER_Y: f32 = 96.0;
pub const ACTIVITY_SEARCH_H: f32 = 36.0;
pub const ACTIVITY_LIST_TOP: f32 = 144.0;
pub const ACTIVITY_ROW_H: f32 = 68.0;
pub const ACTIVITY_ROW_GAP: f32 = 8.0;
pub const DROP_BUBBLE_H: f32 = 86.0;
pub const DROP_BUBBLE_GAP: f32 = 10.0;
pub const DROP_INPUT_BAR_H: f32 = 52.0;
pub const SHARE_PAIRING_CARD_H: f32 = 326.0;
pub const SHARE_DISPLAY_MODE_CARD_H: f32 = 84.0;
pub const SHARE_WEB_PORTAL_CARD_IDLE_H: f32 = 138.0;
pub const SHARE_WEB_PORTAL_CARD_ACTIVE_H: f32 = 226.0;
pub const SHARE_QR_SHARE_CARD_IDLE_H: f32 = 128.0;
pub const SHARE_QR_SHARE_CARD_ACTIVE_H: f32 = 216.0;
pub const SHARE_FOOTER_CARD_H: f32 = 64.0;
pub const SHARE_CARD_GAP: f32 = 14.0;
pub const PHONE_CALL_BANNER_H: f32 = 46.0;
pub const PHONE_COMPANION_STRIP_H: f32 = 44.0;
pub const PHONE_ACTION_BAR_H: f32 = 42.0;
pub const PHONE_PHOTO_TILE_H: f32 = 186.0;
pub const PHONE_PHOTO_GAP: f32 = 14.0;
pub const PHONE_CONTACT_ROW_H: f32 = 62.0;
pub const PHONE_CONTACT_ROW_GAP: f32 = 8.0;
pub const PHONE_APP_ROW_H: f32 = 58.0;
pub const PHONE_APP_ROW_GAP: f32 = 8.0;
pub const PHONE_SMS_THREAD_ROW_H: f32 = 62.0;
pub const PHONE_SMS_THREAD_GAP: f32 = 6.0;
pub const PHONE_SMS_BUBBLE_H: f32 = 78.0;
pub const PHONE_SMS_BUBBLE_GAP: f32 = 10.0;
pub const PHONE_SMS_MSG_STRIDE: f32 = PHONE_SMS_BUBBLE_H + PHONE_SMS_BUBBLE_GAP;
pub const PHONE_SMS_COMPOSER_H: f32 = 48.0;

const TAG_CTA_BANNER_H: f32 = 64.0;
const TAG_CTA_BANNER_GAP: f32 = 12.0;
const SECTION_HEADER_H: f32 = 22.0;
const PENDING_FRIEND_CARD_H: f32 = 78.0;
const PENDING_FRIEND_CARD_GAP: f32 = 8.0;
const CLOUD_RESULT_ROW_H: f32 = 62.0;
const CLOUD_RESULT_ROW_GAP: f32 = 8.0;

// Settings section vertical metrics
const SETTINGS_GENERAL_ROW_H: f32 = 48.0;
const SETTINGS_GENERAL_ROW_COUNT: usize = 20;
const SETTINGS_GENERAL_CARD_H: f32 =
    34.0 + (SETTINGS_GENERAL_ROW_COUNT as f32) * SETTINGS_GENERAL_ROW_H + 10.0;
const SETTINGS_ADV_TOGGLE_Y: f32 = SETTINGS_GENERAL_CARD_H + 14.0;
const SETTINGS_ADV_TOGGLE_H: f32 = 48.0;
const SETTINGS_VIDEO_CARD_Y: f32 = SETTINGS_ADV_TOGGLE_Y + SETTINGS_ADV_TOGGLE_H + 12.0;
const SETTINGS_VIDEO_ROW_H: f32 = 46.0;
const SETTINGS_VIDEO_ROW_COUNT: usize = 16;
const SETTINGS_VIDEO_CARD_H: f32 = 38.0 + (SETTINGS_VIDEO_ROW_COUNT as f32) * SETTINGS_VIDEO_ROW_H;
const SETTINGS_NET_CARD_Y: f32 = SETTINGS_VIDEO_CARD_Y + SETTINGS_VIDEO_CARD_H + 14.0;
const SETTINGS_NET_ROW_H: f32 = 54.0;
const SETTINGS_NET_BASE_H: f32 = 38.0 + 15.0 * SETTINGS_NET_ROW_H;
const SETTINGS_GUEST_EXTRA_H: f32 = 64.0;
const SETTINGS_RESET_GAP_H: f32 = 52.0;

/// Standalone Direct2D modal dialog sizes & input boxes (DIPs).
pub const MODAL_RENAME_W: i32 = 420;
pub const MODAL_RENAME_H: i32 = 206;
pub const RECT_MODAL_RENAME_INPUT: (i32, i32, i32, i32) = (24, 76, 372, 34);

pub const MODAL_MANUAL_W: i32 = 460;
pub const MODAL_MANUAL_H: i32 = 286;
pub const RECT_MODAL_MANUAL_TARGET: (i32, i32, i32, i32) = (24, 78, 412, 34);
pub const RECT_MODAL_MANUAL_PIN: (i32, i32, i32, i32) = (24, 150, 412, 34);

pub const MODAL_KEY_W: i32 = 464;
pub const MODAL_KEY_H: i32 = 278;
pub const RECT_MODAL_KEY_INPUT: (i32, i32, i32, i32) = (24, 78, 296, 34);

pub const MODAL_INVITE_W: i32 = 430;
pub const MODAL_INVITE_H: i32 = 262;
pub const RECT_MODAL_INVITE_NAME: (i32, i32, i32, i32) = (24, 64, 382, 34);

pub const MODAL_ADD_W: i32 = 480;
pub const MODAL_ADD_H: i32 = 340;
pub const RECT_MODAL_ADD_CODE: (i32, i32, i32, i32) = (24, 84, 432, 34);
pub const RECT_MODAL_ADD_SIG: (i32, i32, i32, i32) = (24, 206, 308, 34);

pub const MODAL_USERNAME_W: i32 = 430;
pub const MODAL_USERNAME_H: i32 = 228;
pub const RECT_MODAL_USERNAME_INPUT: (i32, i32, i32, i32) = (24, 84, 382, 34);

pub const MODAL_QUICK_REPLY_W: i32 = 460;
pub const MODAL_QUICK_REPLY_H: i32 = 224;
pub const RECT_MODAL_QUICK_REPLY_INPUT: (i32, i32, i32, i32) = (24, 90, 412, 34);

// ── Responsive Layout Geometry Helpers (Single Source of Truth) ───────────────────────────────

/// Extensible sidebar navigation specification (7 TwinDesk × Aether Glass tabs in 3 visual groups).
struct SidebarNavSpec {
    view: NavView,
    label_it: &'static str,
}

const SIDEBAR_NAV_ITEMS: [SidebarNavSpec; 7] = [
    // Group 1: Dispositivi & Activity
    SidebarNavSpec {
        view: NavView::Home,
        label_it: "Dispositivi",
    },
    SidebarNavSpec {
        view: NavView::Activity,
        label_it: "Activity",
    },
    // Group 2: Telefono, Appunti & Drop
    SidebarNavSpec {
        view: NavView::Phone,
        label_it: "Telefono",
    },
    SidebarNavSpec {
        view: NavView::Clipboard,
        label_it: "Appunti",
    },
    SidebarNavSpec {
        view: NavView::Drop,
        label_it: "Drop",
    },
    // Group 3: Condividi & Impostazioni
    SidebarNavSpec {
        view: NavView::Share,
        label_it: "Condividi",
    },
    SidebarNavSpec {
        view: NavView::Settings,
        label_it: "Impostazioni",
    },
];

/// Combined bounding box of the 3 top-right custom window controls (`—`, `□`, `×`).
pub fn window_controls_rect(canvas_w: f32) -> DipRect {
    let total_w = WIN_CTRL_W * 3.0;
    DipRect::new((canvas_w - total_w).max(0.0), 0.0, total_w, WIN_CTRL_H)
}

/// Individual rects for `(Minimize, Maximize/Restore, Close)` in top-right corner (`y: 0..36`).
pub fn window_control_buttons(canvas_w: f32) -> (DipRect, DipRect, DipRect) {
    let close_x = (canvas_w - WIN_CTRL_W).max(0.0);
    let max_x = (close_x - WIN_CTRL_W).max(0.0);
    let min_x = (max_x - WIN_CTRL_W).max(0.0);
    (
        DipRect::new(min_x, 0.0, WIN_CTRL_W, WIN_CTRL_H),
        DipRect::new(max_x, 0.0, WIN_CTRL_W, WIN_CTRL_H),
        DipRect::new(close_x, 0.0, WIN_CTRL_W, WIN_CTRL_H),
    )
}

/// Stage horizontal bounds `(stage_x, stage_w)` with `28 DIP` left/right padding.
pub fn stage_content_bounds(canvas_w: f32) -> (f32, f32) {
    let sx = SIDEBAR_W + STAGE_PAD_X;
    let sw = (canvas_w - SIDEBAR_W - STAGE_PAD_X * 2.0).max(520.0);
    (sx, sw)
}

/// Scrollable viewport for `NavView::Home` device grid (`y: 158..canvas_h - 28`).
pub fn home_stage_viewport(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx, HOME_GRID_TOP, sw, (canvas_h - HOME_GRID_TOP - 28.0).max(280.0))
}

/// Scrollable viewport for `NavView::Clipboard` stage content (`y: 108..canvas_h - 28`).
pub fn clipboard_viewport(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx, STAGE_CONTENT_TOP, sw, (canvas_h - STAGE_CONTENT_TOP - 28.0).max(280.0))
}

/// Scrollable viewport for `NavView::Activity` feed (`y: 144..canvas_h - 24`).
pub fn activity_viewport(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx, ACTIVITY_LIST_TOP, sw, (canvas_h - ACTIVITY_LIST_TOP - 24.0).max(240.0))
}

/// Right-aligned Activity search pill on the filter bar (`y: 96..132`).
pub fn activity_search_box_rect(canvas_w: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    let search_w = (sw * 0.34).clamp(170.0, 260.0);
    DipRect::new(sx + sw - search_w, ACTIVITY_FILTER_Y, search_w, ACTIVITY_SEARCH_H)
}

/// Inner DIP box for the native Win32 `EDIT` control inside `NavView::Activity` search pill.
pub fn activity_search_edit_box_dip(canvas_w: f32, has_query: bool) -> (i32, i32, i32, i32) {
    let s_rc = activity_search_box_rect(canvas_w);
    let right_pad = if has_query { 30.0 } else { 12.0 };
    let ex = (s_rc.x + 30.0).round() as i32;
    let ey = (s_rc.y + (s_rc.h - 22.0) * 0.5).round() as i32;
    let ew = ((s_rc.w - 30.0 - right_pad).round() as i32).max(80);
    (ex, ey, ew, 22)
}

/// Computes maximum vertical scroll offset in DIPs for `NavView::Activity`.
pub fn compute_activity_max_scroll(item_count: usize, canvas_w: f32, canvas_h: f32) -> f32 {
    if item_count == 0 {
        return 0.0;
    }
    let cw = if canvas_w > 1.0 { canvas_w } else { DASHBOARD_W as f32 };
    let ch = if canvas_h > 1.0 { canvas_h } else { DASHBOARD_H as f32 };
    let total_h = (item_count as f32) * ACTIVITY_ROW_H
        + (item_count.saturating_sub(1) as f32) * ACTIVITY_ROW_GAP
        + 8.0;
    (total_h - activity_viewport(cw, ch).h.max(1.0)).max(0.0)
}

/// Bottom Drop message composer bar rect inside `NavView::Drop`.
pub fn drop_input_bar_rect(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    let bar_y = (canvas_h - DROP_INPUT_BAR_H - 18.0).max(STAGE_CONTENT_TOP + 120.0);
    DipRect::new(sx, bar_y, sw, DROP_INPUT_BAR_H)
}

/// Inner DIP box for the native Win32 `EDIT` control inside `NavView::Drop` composer bar.
pub fn drop_input_edit_box_dip(canvas_w: f32, canvas_h: f32) -> (i32, i32, i32, i32) {
    let bar = drop_input_bar_rect(canvas_w, canvas_h);
    let file_btn_w = 88.0;
    let send_btn_w = 92.0;
    let input_x = bar.x + file_btn_w + 14.0;
    let input_w = (bar.w - file_btn_w - send_btn_w - 36.0).max(120.0);
    let ex = (input_x + 12.0).round() as i32;
    let ey = (bar.y + (bar.h - 22.0) * 0.5).round() as i32;
    let ew = ((input_w - 24.0).round() as i32).max(80);
    (ex, ey, ew, 22)
}

/// Scrollable conversation viewport inside `NavView::Drop` (`y: 108..input_bar - 12`).
pub fn drop_viewport(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    let bar = drop_input_bar_rect(canvas_w, canvas_h);
    DipRect::new(
        sx,
        STAGE_CONTENT_TOP,
        sw,
        (bar.y - STAGE_CONTENT_TOP - 12.0).max(160.0),
    )
}

/// Computes maximum vertical scroll offset in DIPs for `NavView::Drop`.
pub fn compute_drop_max_scroll(entry_count: usize, canvas_w: f32, canvas_h: f32) -> f32 {
    if entry_count == 0 {
        return 0.0;
    }
    let cw = if canvas_w > 1.0 { canvas_w } else { DASHBOARD_W as f32 };
    let ch = if canvas_h > 1.0 { canvas_h } else { DASHBOARD_H as f32 };
    let total_h = (entry_count as f32) * DROP_BUBBLE_H
        + (entry_count.saturating_sub(1) as f32) * DROP_BUBBLE_GAP
        + 10.0;
    (total_h - drop_viewport(cw, ch).h.max(1.0)).max(0.0)
}

/// Scrollable viewport for `NavView::Share` stage (`y: 104..canvas_h - 16`).
pub fn share_viewport(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx, 104.0, sw, (canvas_h - 104.0 - 16.0).max(280.0))
}

/// Computes maximum vertical scroll offset in DIPs for `NavView::Share`.
pub fn compute_share_max_scroll(
    qr_share_active: bool,
    web_portal_active: bool,
    canvas_w: f32,
    canvas_h: f32,
) -> f32 {
    let cw = if canvas_w > 1.0 { canvas_w } else { DASHBOARD_W as f32 };
    let ch = if canvas_h > 1.0 { canvas_h } else { DASHBOARD_H as f32 };
    let web_portal_card_h = if web_portal_active {
        SHARE_WEB_PORTAL_CARD_ACTIVE_H
    } else {
        SHARE_WEB_PORTAL_CARD_IDLE_H
    };
    let share_card_h = if qr_share_active {
        SHARE_QR_SHARE_CARD_ACTIVE_H
    } else {
        SHARE_QR_SHARE_CARD_IDLE_H
    };
    let total_h = SHARE_PAIRING_CARD_H
        + SHARE_CARD_GAP
        + SHARE_DISPLAY_MODE_CARD_H
        + SHARE_CARD_GAP
        + web_portal_card_h
        + SHARE_CARD_GAP
        + share_card_h
        + SHARE_CARD_GAP
        + SHARE_FOOTER_CARD_H
        + 10.0;
    (total_h - share_viewport(cw, ch).h.max(1.0)).max(0.0)
}

/// Scrollable main content viewport inside `NavView::Phone` (`y: 108..canvas_h - 20`).
pub fn phone_viewport(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx, STAGE_CONTENT_TOP, sw, (canvas_h - STAGE_CONTENT_TOP - 20.0).max(260.0))
}

/// Non-overlapping DIP layout for the `NavView::Phone` disconnected Phone Link QR card.
#[derive(Debug, Clone, Copy)]
pub struct PhoneLinkEmptyLayout {
    pub card: DipRect,
    pub qr_box: DipRect,
    pub qr_caption: DipRect,
    pub title: DipRect,
    pub paired_badge: Option<DipRect>,
    pub guide: DipRect,
    pub access_code_hint: Option<DipRect>,
    pub copy_code_btn: Option<DipRect>,
    pub share_web_btn: DipRect,
}

impl PhoneLinkEmptyLayout {
    pub fn shift_y(&mut self, dy: f32) {
        self.card.y += dy;
        self.qr_box.y += dy;
        self.qr_caption.y += dy;
        self.title.y += dy;
        if let Some(ref mut b) = self.paired_badge {
            b.y += dy;
        }
        self.guide.y += dy;
        if let Some(ref mut h) = self.access_code_hint {
            h.y += dy;
        }
        if let Some(ref mut c) = self.copy_code_btn {
            c.y += dy;
        }
        self.share_web_btn.y += dy;
    }
}

/// Computes responsive non-overlapping DIP geometry for the `NavView::Phone` empty state card
/// (up to `640 × 276 DIP` with `188 × 188 DIP` Companion QR on standard windows, adapting cleanly
/// down to `DASHBOARD_MIN_W × DASHBOARD_MIN_H` with zero clipping or overlap).
pub fn compute_phone_link_empty_layout(
    vp: DipRect,
    has_paired_badge: bool,
    has_access_code: bool,
) -> PhoneLinkEmptyLayout {
    let card_w = vp.w.min(640.0).max(460.0_f32.min(vp.w));
    let card_h = (vp.h - 16.0).clamp(248.0, 276.0);
    let card_x = (vp.x + (vp.w - card_w) * 0.5).floor();
    let card_y = (vp.y + ((vp.h - card_h) * 0.34).max(8.0)).floor();
    let card = DipRect::new(card_x, card_y, card_w, card_h);

    let pad_x = 24.0_f32;
    let pad_y = 22.0_f32;
    let qr_size = if card_w < 600.0 || card_h < 268.0 {
        168.0_f32
    } else {
        188.0_f32
    };
    let qr_box = DipRect::new(
        (card.x + pad_x).floor(),
        (card.y + pad_y).floor(),
        qr_size,
        qr_size,
    );
    let qr_caption_y = qr_box.y + qr_box.h + 8.0;
    let qr_caption = DipRect::new(
        qr_box.x,
        qr_caption_y,
        qr_box.w,
        (card.y + card.h - qr_caption_y - 8.0).clamp(24.0, 36.0),
    );

    let rx = qr_box.x + qr_box.w + 22.0;
    let rw = (card.x + card.w - pad_x - rx).max(180.0);

    let title = DipRect::new(rx, card.y + pad_y, rw, 26.0);
    let mut cursor_y = title.y + title.h + 8.0;

    let paired_badge = if has_paired_badge {
        let rc = DipRect::new(rx, cursor_y, rw.min(280.0), 26.0);
        cursor_y = rc.y + rc.h + 10.0;
        Some(rc)
    } else {
        cursor_y += 2.0;
        None
    };

    let btn_h = 36.0_f32;
    let btn_y = (card.y + card.h - pad_y - btn_h).floor();
    let (copy_code_btn, share_web_btn) = if has_access_code {
        let btn_gap = 10.0_f32;
        let share_w = ((rw - btn_gap) * 0.48).clamp(124.0, 162.0);
        let copy_w = (rw - btn_gap - share_w).clamp(116.0, 168.0);
        let copy_rc = DipRect::new(rx, btn_y, copy_w, btn_h);
        let share_rc = DipRect::new(copy_rc.x + copy_rc.w + btn_gap, btn_y, share_w, btn_h);
        (Some(copy_rc), share_rc)
    } else {
        let share_w = rw.min(176.0);
        (None, DipRect::new(rx, btn_y, share_w, btn_h))
    };

    let (guide_bottom, access_code_hint) = if has_access_code {
        let hint_h = 20.0_f32;
        let hint_y = btn_y - 10.0 - hint_h;
        (hint_y - 6.0, Some(DipRect::new(rx, hint_y, rw, hint_h)))
    } else {
        (btn_y - 12.0, None)
    };
    let guide_h = (guide_bottom - cursor_y).max(44.0);
    let guide = DipRect::new(rx, cursor_y, rw, guide_h);

    PhoneLinkEmptyLayout {
        card,
        qr_box,
        qr_caption,
        title,
        paired_badge,
        guide,
        access_code_hint,
        copy_code_btn,
        share_web_btn,
    }
}

/// Computes the vertical offset consumed above sub-tab content in `NavView::Phone` by the
/// Companion quick tiles (`Gamepad` + `Webcam`) and optional Incoming Call banner.
pub fn phone_top_chrome_offset(call_ringing: bool) -> f32 {
    let base = PHONE_COMPANION_STRIP_H + 10.0;
    if call_ringing {
        base + PHONE_CALL_BANNER_H + 8.0
    } else {
        base
    }
}

/// Sub-tab viewport inside `NavView::Phone` positioned cleanly beneath the Companion quick tiles.
/// Preserves the exact bottom `y = canvas_h - 20.0` so the SMS composer `EDIT` never shifts.
pub fn phone_sub_viewport(canvas_w: f32, canvas_h: f32, call_ringing: bool) -> DipRect {
    let vp = phone_viewport(canvas_w, canvas_h);
    let top_off = phone_top_chrome_offset(call_ringing);
    DipRect::new(
        vp.x,
        vp.y + top_off,
        vp.w,
        (vp.h - top_off).max(120.0),
    )
}

/// Search box pill rect atop `NavView::Phone` -> `App`.
pub fn phone_apps_search_box_rect(canvas_w: f32, canvas_h: f32, call_ringing: bool) -> DipRect {
    let svp = phone_sub_viewport(canvas_w, canvas_h, call_ringing);
    DipRect::new(svp.x, svp.y, svp.w, 38.0)
}

/// Inner DIP box for the native Win32 `EDIT` control inside `NavView::Phone` -> `App`.
pub fn phone_apps_search_edit_box_dip(
    canvas_w: f32,
    canvas_h: f32,
    call_ringing: bool,
    has_query: bool,
) -> (i32, i32, i32, i32) {
    let sb = phone_apps_search_box_rect(canvas_w, canvas_h, call_ringing);
    let right_pad = if has_query { 38.0 } else { 14.0 };
    let ex = (sb.x + 34.0).round() as i32;
    let ey = (sb.y + (sb.h - 22.0) * 0.5).round() as i32;
    let ew = ((sb.w - 34.0 - right_pad).round() as i32).max(80);
    (ex, ey, ew, 22)
}

/// Computes maximum vertical scroll offset in DIPs for `NavView::Phone` -> `App`.
pub fn compute_phone_apps_max_scroll(
    filtered_app_count: usize,
    call_ringing: bool,
    canvas_w: f32,
    canvas_h: f32,
) -> f32 {
    if filtered_app_count == 0 {
        return 0.0;
    }
    let cw = if canvas_w > 1.0 { canvas_w } else { DASHBOARD_W as f32 };
    let ch = if canvas_h > 1.0 { canvas_h } else { DASHBOARD_H as f32 };
    let svp = phone_sub_viewport(cw, ch, call_ringing);
    let list_h = (svp.h - 48.0).max(80.0);
    let total_h = (filtered_app_count as f32) * PHONE_APP_ROW_H
        + (filtered_app_count.saturating_sub(1) as f32) * PHONE_APP_ROW_GAP
        + 10.0;
    (total_h - list_h).max(0.0)
}

/// Split-pane rects `(threads_pane, chat_pane)` for `NavView::Phone` -> `Messaggi`.
pub fn phone_sms_panes(canvas_w: f32, canvas_h: f32) -> (DipRect, DipRect) {
    phone_sms_panes_with_call(canvas_w, canvas_h, false)
}

pub fn phone_sms_panes_with_call(
    canvas_w: f32,
    canvas_h: f32,
    call_ringing: bool,
) -> (DipRect, DipRect) {
    let vp = phone_sub_viewport(canvas_w, canvas_h, call_ringing);
    let left_w = (vp.w * 0.34).clamp(206.0, 268.0);
    let gap = 12.0;
    let right_x = vp.x + left_w + gap;
    let right_w = (vp.w - left_w - gap).max(240.0);
    (
        DipRect::new(vp.x, vp.y, left_w, vp.h),
        DipRect::new(right_x, vp.y, right_w, vp.h),
    )
}

/// Bottom SMS composer bar rect inside the right pane of `NavView::Phone` -> `Messaggi`.
pub fn phone_sms_composer_bar_rect(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (_, right) = phone_sms_panes(canvas_w, canvas_h);
    DipRect::new(
        right.x + 12.0,
        right.y + right.h - PHONE_SMS_COMPOSER_H - 12.0,
        (right.w - 24.0).max(160.0),
        PHONE_SMS_COMPOSER_H,
    )
}

/// Inner DIP box for the native Win32 `EDIT` control inside `NavView::Phone` -> `Messaggi`.
pub fn phone_sms_edit_box_dip(canvas_w: f32, canvas_h: f32) -> (i32, i32, i32, i32) {
    let bar = phone_sms_composer_bar_rect(canvas_w, canvas_h);
    let send_btn_w = 84.0;
    let input_w = (bar.w - send_btn_w - 26.0).max(100.0);
    let ex = (bar.x + 12.0).round() as i32;
    let ey = (bar.y + (bar.h - 22.0) * 0.5).round() as i32;
    let ew = ((input_w - 10.0).round() as i32).max(80);
    (ex, ey, ew, 22)
}

/// Computes maximum vertical scroll offset in DIPs for `NavView::Phone` -> `Foto`.
pub fn compute_phone_photos_max_scroll(
    photo_count: usize,
    call_ringing: bool,
    canvas_w: f32,
    canvas_h: f32,
) -> f32 {
    if photo_count == 0 {
        return 0.0;
    }
    let cw = if canvas_w > 1.0 { canvas_w } else { DASHBOARD_W as f32 };
    let ch = if canvas_h > 1.0 { canvas_h } else { DASHBOARD_H as f32 };
    let vp = phone_sub_viewport(cw, ch, call_ringing);
    let grid_vp_h = (vp.h - PHONE_ACTION_BAR_H - 12.0).max(120.0);
    let rows = photo_count.div_ceil(3);
    let total_h = (rows as f32) * PHONE_PHOTO_TILE_H
        + (rows.saturating_sub(1) as f32) * PHONE_PHOTO_GAP
        + 10.0;
    (total_h - grid_vp_h).max(0.0)
}

/// Computes maximum vertical scroll offset in DIPs for `NavView::Phone` -> `Contatti`.
pub fn compute_phone_contacts_max_scroll(
    contact_count: usize,
    call_ringing: bool,
    canvas_w: f32,
    canvas_h: f32,
) -> f32 {
    if contact_count == 0 {
        return 0.0;
    }
    let cw = if canvas_w > 1.0 { canvas_w } else { DASHBOARD_W as f32 };
    let ch = if canvas_h > 1.0 { canvas_h } else { DASHBOARD_H as f32 };
    let vp = phone_sub_viewport(cw, ch, call_ringing);
    let total_h = (contact_count as f32) * PHONE_CONTACT_ROW_H
        + (contact_count.saturating_sub(1) as f32) * PHONE_CONTACT_ROW_GAP
        + 10.0;
    (total_h - vp.h.max(1.0)).max(0.0)
}

/// Computes maximum vertical scroll offset in DIPs for `NavView::Phone` -> `Messaggi` threads list.
pub fn compute_phone_sms_threads_max_scroll(
    thread_count: usize,
    call_ringing: bool,
    canvas_w: f32,
    canvas_h: f32,
) -> f32 {
    if thread_count == 0 {
        return 0.0;
    }
    let cw = if canvas_w > 1.0 { canvas_w } else { DASHBOARD_W as f32 };
    let ch = if canvas_h > 1.0 { canvas_h } else { DASHBOARD_H as f32 };
    let (left, _) = phone_sms_panes_with_call(cw, ch, call_ringing);
    let list_h = (left.h - 20.0).max(80.0);
    let total_h = (thread_count as f32) * PHONE_SMS_THREAD_ROW_H
        + (thread_count.saturating_sub(1) as f32) * PHONE_SMS_THREAD_GAP
        + 8.0;
    (total_h - list_h).max(0.0)
}

/// Shared scrollable viewport for the SMS message bubbles in `NavView::Phone` -> `Messaggi`.
/// Used by both layout painting and scroll clamping so stride and viewport height never drift.
pub fn phone_sms_messages_viewport(canvas_w: f32, canvas_h: f32, call_ringing: bool) -> DipRect {
    let (_, right) = phone_sms_panes_with_call(canvas_w, canvas_h, call_ringing);
    let comp_bar = phone_sms_composer_bar_rect(canvas_w, canvas_h);
    DipRect::new(
        right.x + 12.0,
        right.y + 56.0,
        (right.w - 24.0).max(160.0),
        (comp_bar.y - right.y - 66.0).max(60.0),
    )
}

/// Computes maximum vertical scroll offset in DIPs for `NavView::Phone` -> `Messaggi` chat messages.
pub fn compute_phone_sms_messages_max_scroll(
    msg_count: usize,
    call_ringing: bool,
    canvas_w: f32,
    canvas_h: f32,
) -> f32 {
    if msg_count == 0 {
        return 0.0;
    }
    let cw = if canvas_w > 1.0 { canvas_w } else { DASHBOARD_W as f32 };
    let ch = if canvas_h > 1.0 { canvas_h } else { DASHBOARD_H as f32 };
    let msgs_vp = phone_sms_messages_viewport(cw, ch, call_ringing);
    let total_h = (msg_count as f32) * PHONE_SMS_MSG_STRIDE - PHONE_SMS_BUBBLE_GAP + 10.0;
    (total_h - msgs_vp.h).max(0.0)
}

/// WCAG 1.4.11 (`>= 3.0:1`) hardened Light Mode sidebar icon stroke RGBs.
pub(crate) fn sidebar_nav_icon_rgb_light(view: NavView) -> (u8, u8, u8) {
    match view {
        NavView::Home => (0x00, 0x66, 0xCC),
        NavView::Activity => (0x4F, 0x46, 0xE5),
        NavView::Phone => (0x0E, 0x74, 0x90),
        NavView::Clipboard => (0x04, 0x78, 0x57),
        NavView::Drop => (0x7C, 0x3A, 0xED),
        NavView::Share => (0xB4, 0x53, 0x09),
        NavView::Settings => (0xE1, 0x1D, 0x48),
    }
}

/// Scrollable viewport for `NavView::Settings` stage content (`y: 108..canvas_h - 16`).
pub fn settings_viewport(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx, STAGE_CONTENT_TOP, sw, (canvas_h - STAGE_CONTENT_TOP - 16.0).max(320.0))
}

/// Responsive Parsec-style grid column count (2 columns at standard widths, 3 at wide viewports).
pub fn compute_grid_cols(stage_w: f32) -> usize {
    if stage_w >= 820.0 {
        3
    } else {
        2
    }
}

/// Circular Refresh pill (`44 × 44`, `radius: 22`) aligned to the right of the protagonist search bar.
pub fn search_refresh_rect(canvas_w: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx + sw - HOME_SEARCH_H, HOME_SEARCH_Y, HOME_SEARCH_H, HOME_SEARCH_H)
}

/// Full-width protagonist Search Pill (`h: 44 DIP`, `radius: 22`) across the top of `Dispositivi`.
pub fn search_box_rect(canvas_w: f32) -> DipRect {
    let (sx, _) = stage_content_bounds(canvas_w);
    let ref_rc = search_refresh_rect(canvas_w);
    let w = (ref_rc.x - 10.0 - sx).max(240.0);
    DipRect::new(sx, HOME_SEARCH_Y, w, HOME_SEARCH_H)
}

/// Clear (`×`) button inside the protagonist search pill when query is non-empty.
pub fn search_clear_rect(canvas_w: f32) -> DipRect {
    let s_rc = search_box_rect(canvas_w);
    DipRect::new(s_rc.x + s_rc.w - 36.0, s_rc.y + (s_rc.h - 26.0) * 0.5, 26.0, 26.0)
}

/// Inner DIP box for the single native Win32 dark `EDIT` control inside the protagonist search pill.
pub fn search_edit_box_dip(canvas_w: f32, has_query: bool) -> (i32, i32, i32, i32) {
    let s_rc = search_box_rect(canvas_w);
    let right_pad = if has_query { 40.0 } else { 18.0 };
    let ex = (s_rc.x + 38.0).round() as i32;
    let ey = (s_rc.y + 11.0).round() as i32;
    let ew = ((s_rc.w - 38.0 - right_pad).round() as i32).max(120);
    let eh = 22;
    (ex, ey, ew, eh)
}

/// Single-source-of-truth geometry for the adaptive Navigation Sidebar (`224 DIP`).
pub struct SidebarLayout {
    pub icon: DipRect,
    pub brand_title: DipRect,
    pub portable_pill: DipRect,
    pub status_pill: DipRect,
    pub active_device_pill: DipRect,
    pub nav_divider_y: f32,
    pub group_dividers_y: [f32; 2],
    pub nav_items: [DipRect; 7],
    pub update_badge: Option<DipRect>,
    pub footer_rect: DipRect,
}

pub fn compute_sidebar_layout(canvas_h: f32, has_update_badge: bool) -> SidebarLayout {
    let step = SIDEBAR_NAV_H + SIDEBAR_NAV_GAP;
    let g1_y = 136.0;
    let n0 = DipRect::new(SIDEBAR_PAD_X, g1_y, SIDEBAR_INNER_W, SIDEBAR_NAV_H);
    let n1 = DipRect::new(SIDEBAR_PAD_X, g1_y + step, SIDEBAR_INNER_W, SIDEBAR_NAV_H);

    let div1_y = n1.y + SIDEBAR_NAV_H + SIDEBAR_GROUP_GAP * 0.5;
    let g2_y = n1.y + SIDEBAR_NAV_H + SIDEBAR_GROUP_GAP;
    let n2 = DipRect::new(SIDEBAR_PAD_X, g2_y, SIDEBAR_INNER_W, SIDEBAR_NAV_H);
    let n3 = DipRect::new(SIDEBAR_PAD_X, g2_y + step, SIDEBAR_INNER_W, SIDEBAR_NAV_H);
    let n4 = DipRect::new(SIDEBAR_PAD_X, g2_y + step * 2.0, SIDEBAR_INNER_W, SIDEBAR_NAV_H);

    let div2_y = n4.y + SIDEBAR_NAV_H + SIDEBAR_GROUP_GAP * 0.5;
    let g3_y = n4.y + SIDEBAR_NAV_H + SIDEBAR_GROUP_GAP;
    let n5 = DipRect::new(SIDEBAR_PAD_X, g3_y, SIDEBAR_INNER_W, SIDEBAR_NAV_H);
    let n6 = DipRect::new(SIDEBAR_PAD_X, g3_y + step, SIDEBAR_INNER_W, SIDEBAR_NAV_H);
    let nav_items = [n0, n1, n2, n3, n4, n5, n6];

    let footer_rect = DipRect::new(SIDEBAR_PAD_X, canvas_h - 30.0, SIDEBAR_INNER_W, 20.0);
    let update_badge = if has_update_badge {
        Some(DipRect::new(
            SIDEBAR_PAD_X,
            footer_rect.y - 40.0,
            SIDEBAR_INNER_W,
            32.0,
        ))
    } else {
        None
    };

    SidebarLayout {
        icon: DipRect::new(16.0, 16.0, 32.0, 32.0),
        brand_title: DipRect::new(56.0, 16.0, 74.0, 32.0),
        portable_pill: DipRect::new(132.0, 22.0, 76.0, 20.0),
        status_pill: DipRect::new(SIDEBAR_PAD_X, 54.0, SIDEBAR_INNER_W, 28.0),
        active_device_pill: DipRect::new(SIDEBAR_PAD_X, 88.0, SIDEBAR_INNER_W, 34.0),
        nav_divider_y: 129.0,
        group_dividers_y: [div1_y, div2_y],
        nav_items,
        update_badge,
        footer_rect,
    }
}

/// Computes the discreet Aether blue unread dot center `(cx, cy)` on the `Appunti` sidebar pill
/// when Android bridged notifications are active (`notifications_count > 0`).
pub fn compute_sidebar_clipboard_badge_dot(
    nav_rc: DipRect,
    notifications_count: usize,
) -> Option<(f32, f32)> {
    if notifications_count == 0 {
        return None;
    }
    Some((nav_rc.x + nav_rc.w - 16.0, nav_rc.y + nav_rc.h * 0.5))
}

/// Centered In-App Approval overlay modal rect (`480 × 360` DIP) centered over the stage.
pub fn approval_modal_rect(canvas_w: f32, canvas_h: f32) -> DipRect {
    let stage_center_x = SIDEBAR_W + (canvas_w - SIDEBAR_W) * 0.5;
    let x = (stage_center_x - 240.0)
        .clamp(SIDEBAR_W + 16.0, (canvas_w - 496.0).max(SIDEBAR_W + 16.0));
    let y = ((canvas_h - 360.0) * 0.5).max(TITLEBAR_H + 8.0);
    DipRect::new(x, y, 480.0, 360.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApprovalLocationTone {
    LocalLan,
    Tailscale,
    ExternalWan,
}

fn classify_approval_location_tone(location: &str) -> ApprovalLocationTone {
    let lower = location.trim().to_ascii_lowercase();
    if lower.contains("tailscale") {
        ApprovalLocationTone::Tailscale
    } else if lower.contains("lan")
        || lower.contains("local")
        || lower.contains("questo pc")
        || lower.contains("this pc")
    {
        ApprovalLocationTone::LocalLan
    } else {
        ApprovalLocationTone::ExternalWan
    }
}

struct ApprovalModalLayout {
    title: DipRect,
    timer: DipRect,
    device_name: DipRect,
    location_pill: DipRect,
    tag_pill: Option<DipRect>,
    action_line: DipRect,
    center_box: DipRect,
    btn_accept_always: DipRect,
    btn_accept_once: DipRect,
    btn_deny: DipRect,
}

fn compute_approval_modal_layout(
    card: DipRect,
    location_label: &str,
    from_tag: Option<&str>,
) -> ApprovalModalLayout {
    let inner_w = card.w - 44.0;
    let loc_chars = location_label.chars().count() as f32;
    let tag_clean = from_tag.map(str::trim).filter(|s| !s.is_empty());

    let (location_pill, tag_pill) = if let Some(tag) = tag_clean {
        let gap = 8.0;
        let loc_w = (loc_chars * 7.4 + 34.0).clamp(150.0, 260.0);
        let max_tag_w = (inner_w - loc_w - gap).max(76.0);
        let tag_w = (tag.chars().count() as f32 * 6.8 + 22.0).clamp(76.0, max_tag_w.min(176.0));
        let total_w = loc_w + gap + tag_w;
        let start_x = card.x + (card.w - total_w) * 0.5;
        (
            DipRect::new(start_x, card.y + 78.0, loc_w, 24.0),
            Some(DipRect::new(start_x + loc_w + gap, card.y + 78.0, tag_w, 24.0)),
        )
    } else {
        let loc_w = (loc_chars * 7.4 + 34.0).clamp(156.0, inner_w);
        let start_x = card.x + (card.w - loc_w) * 0.5;
        (DipRect::new(start_x, card.y + 78.0, loc_w, 24.0), None)
    };

    let btn_y = card.y + 300.0;
    let btn_h = 42.0;
    ApprovalModalLayout {
        title: DipRect::new(card.x + 68.0, card.y + 16.0, card.w - 136.0, 26.0),
        timer: DipRect::new(card.x + card.w - 64.0, card.y + 18.0, 44.0, 22.0),
        device_name: DipRect::new(card.x + 22.0, card.y + 48.0, card.w - 44.0, 24.0),
        location_pill,
        tag_pill,
        action_line: DipRect::new(card.x + 24.0, card.y + 108.0, card.w - 48.0, 32.0),
        center_box: DipRect::new(card.x + 28.0, card.y + 146.0, card.w - 56.0, 140.0),
        btn_accept_always: DipRect::new(card.x + 24.0, btn_y, 160.0, btn_h),
        btn_accept_once: DipRect::new(card.x + 194.0, btn_y, 150.0, btn_h),
        btn_deny: DipRect::new(card.x + 354.0, btn_y, 102.0, btn_h),
    }
}

struct PendingFriendCardLayout {
    badge: DipRect,
    code_pill: DipRect,
    name_line: DipRect,
    tag_line: DipRect,
    btn_always: DipRect,
    btn_ask: DipRect,
    btn_deny: DipRect,
}

fn compute_pending_friend_card_layout(rc: DipRect) -> PendingFriendCardLayout {
    let btn_deny = DipRect::new(rc.x + rc.w - 14.0 - 70.0, rc.y + 23.0, 70.0, 32.0);
    let btn_ask = DipRect::new(btn_deny.x - 8.0 - 84.0, rc.y + 23.0, 84.0, 32.0);
    let btn_always = DipRect::new(btn_ask.x - 8.0 - 118.0, rc.y + 23.0, 118.0, 32.0);
    let left_avail = (btn_always.x - (rc.x + 14.0) - 10.0).max(160.0);
    let badge_w = 132.0_f32.min(left_avail * 0.52);
    let code_w = (left_avail - badge_w - 6.0).clamp(96.0, 156.0);

    PendingFriendCardLayout {
        badge: DipRect::new(rc.x + 14.0, rc.y + 10.0, badge_w, 20.0),
        code_pill: DipRect::new(rc.x + 14.0 + badge_w + 6.0, rc.y + 10.0, code_w, 20.0),
        name_line: DipRect::new(rc.x + 14.0, rc.y + 34.0, left_avail, 20.0),
        tag_line: DipRect::new(rc.x + 14.0, rc.y + 54.0, left_avail, 18.0),
        btn_always,
        btn_ask,
        btn_deny,
    }
}

fn install_virtual_display_btn_rect(vp_x: f32, vp_w: f32, net_card_y: f32) -> DipRect {
    let row_y = net_card_y + 34.0 + 14.0 * SETTINGS_NET_ROW_H;
    DipRect::new(vp_x + vp_w - 220.0, row_y + 11.0, 204.0, 32.0)
}

/// Parameters describing dynamic vertical sections inside the Home Parsec-grid viewport.
#[derive(Debug, Clone, Copy, Default)]
pub struct HomeScrollMetrics {
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub has_active_session: bool,
    pub has_phone_controls: bool,
    pub has_now_playing: bool,
    pub has_universal_cta: bool,
    pub pending_friend_count: usize,
    pub cloud_search_count: usize,
    pub cloud_search_loading: bool,
    pub has_tag_cta: bool,
    pub card_count: usize,
    pub has_search_empty_notice: bool,
}

fn home_pre_grid_height(m: HomeScrollMetrics) -> f32 {
    let mut total_h = 0.0_f32;
    if m.has_active_session {
        let hero_h = compute_active_hero_height(m.has_phone_controls, m.has_now_playing);
        total_h += hero_h + HOME_ACTIVE_BAR_GAP;
    }
    if m.has_universal_cta {
        total_h += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
    }
    if m.pending_friend_count > 0 {
        total_h += SECTION_HEADER_H
            + (m.pending_friend_count as f32) * PENDING_FRIEND_CARD_H
            + (m.pending_friend_count.saturating_sub(1) as f32) * PENDING_FRIEND_CARD_GAP
            + TAG_CTA_BANNER_GAP;
    }
    if m.cloud_search_count > 0 {
        total_h += SECTION_HEADER_H
            + (m.cloud_search_count as f32) * CLOUD_RESULT_ROW_H
            + (m.cloud_search_count.saturating_sub(1) as f32) * CLOUD_RESULT_ROW_GAP
            + TAG_CTA_BANNER_GAP;
    } else if m.cloud_search_loading {
        total_h += SECTION_HEADER_H + 40.0 + TAG_CTA_BANNER_GAP;
    }
    if m.has_tag_cta {
        total_h += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
    }
    if m.has_search_empty_notice {
        total_h += 54.0 + 12.0;
    }
    total_h
}

/// Computes maximum vertical scroll offset in DIPs for the Home Parsec-grid viewport.
pub fn compute_home_max_scroll(m: HomeScrollMetrics) -> f32 {
    let cw = if m.canvas_w > 1.0 {
        m.canvas_w
    } else {
        DASHBOARD_W as f32
    };
    let ch = if m.canvas_h > 1.0 {
        m.canvas_h
    } else {
        DASHBOARD_H as f32
    };
    let vp = home_stage_viewport(cw, ch);
    let mut total_h = home_pre_grid_height(m);
    // Grid tiles = all matching device cards + 1 dashed `+ Aggiungi dispositivo` tile
    let total_tiles = m.card_count.saturating_add(1);
    let cols = compute_grid_cols(vp.w);
    let rows = total_tiles.div_ceil(cols);
    if rows > 0 {
        total_h += (rows as f32) * GRID_CARD_H + (rows.saturating_sub(1) as f32) * GRID_GAP + 8.0;
    }

    (total_h - vp.h.max(1.0)).max(0.0)
}

/// Computes the Parsec-grid viewport, top Y of row 0 in DIPs, column count, and card width.
pub fn home_grid_cards_layout(m: HomeScrollMetrics, grid_scroll_y: f32) -> (DipRect, f32, usize, f32) {
    let cw = if m.canvas_w > 1.0 {
        m.canvas_w
    } else {
        DASHBOARD_W as f32
    };
    let ch = if m.canvas_h > 1.0 {
        m.canvas_h
    } else {
        DASHBOARD_H as f32
    };
    let vp = home_stage_viewport(cw, ch);
    let max_scroll = compute_home_max_scroll(m);
    let clamped_scroll = grid_scroll_y.clamp(0.0, max_scroll);
    let grid_y = vp.y - clamped_scroll + home_pre_grid_height(m);
    let cols = compute_grid_cols(vp.w);
    let card_w = ((vp.w - GRID_GAP * ((cols.saturating_sub(1)) as f32)) / (cols as f32))
        .floor()
        .max(220.0);
    (vp, grid_y, cols, card_w)
}

/// Resolves the `DeviceCardVm::index` (combo entry index) located under `(dip_x, dip_y)` inside
/// the Parsec Home device grid (used by `WM_DROPFILES` drag-and-drop onto a specific card).
pub fn device_card_index_at_point(
    m: HomeScrollMetrics,
    grid_scroll_y: f32,
    card_indices: &[usize],
    dip_x: f32,
    dip_y: f32,
) -> Option<usize> {
    let (vp, grid_y, cols, card_w) = home_grid_cards_layout(m, grid_scroll_y);
    if !vp.contains(dip_x, dip_y) {
        return None;
    }
    for (slot_idx, &card_index) in card_indices.iter().enumerate() {
        let col = slot_idx % cols;
        let row = slot_idx / cols;
        let cx = vp.x + (col as f32) * (card_w + GRID_GAP);
        let cy = grid_y + (row as f32) * (GRID_CARD_H + GRID_GAP);
        let card_rc = DipRect::new(cx, cy, card_w, GRID_CARD_H);
        if let Some(clipped) = intersect_rects(card_rc, vp) {
            if clipped.contains(dip_x, dip_y) {
                return Some(card_index);
            }
        }
    }
    None
}

/// Computes maximum vertical scroll offset in DIPs for the `ClipboardSubTab::Clipboard` stage
/// including optional incoming ReZume handoff cards above the clipboard history list.
pub fn compute_clipboard_tab_max_scroll(
    entry_count: usize,
    rezume_count: usize,
    canvas_w: f32,
    canvas_h: f32,
) -> f32 {
    if entry_count == 0 && rezume_count == 0 {
        return 0.0;
    }
    let cw = if canvas_w > 1.0 {
        canvas_w
    } else {
        DASHBOARD_W as f32
    };
    let ch = if canvas_h > 1.0 {
        canvas_h
    } else {
        DASHBOARD_H as f32
    };
    let rezume_h = if rezume_count > 0 {
        24.0 + (rezume_count as f32) * REZUME_CARD_H
            + (rezume_count.saturating_sub(1) as f32) * REZUME_CARD_GAP
            + if entry_count > 0 { 16.0 } else { 0.0 }
    } else {
        0.0
    };
    let clips_h = if entry_count > 0 {
        (entry_count as f32) * CLIPBOARD_CARD_H
            + (entry_count.saturating_sub(1) as f32) * CLIPBOARD_CARD_GAP
    } else {
        0.0
    };
    let total_h = rezume_h + clips_h + 8.0;
    (total_h - clipboard_viewport(cw, ch).h.max(1.0)).max(0.0)
}

/// Computes maximum vertical scroll offset in DIPs for the `ClipboardSubTab::Notifications` stage.
pub fn compute_notifications_max_scroll(
    notif_count: usize,
    canvas_w: f32,
    canvas_h: f32,
) -> f32 {
    if notif_count == 0 {
        return 0.0;
    }
    let cw = if canvas_w > 1.0 {
        canvas_w
    } else {
        DASHBOARD_W as f32
    };
    let ch = if canvas_h > 1.0 {
        canvas_h
    } else {
        DASHBOARD_H as f32
    };
    let total_h = (notif_count as f32) * NOTIFICATION_CARD_H
        + (notif_count.saturating_sub(1) as f32) * NOTIFICATION_CARD_GAP
        + 8.0;
    (total_h - clipboard_viewport(cw, ch).h.max(1.0)).max(0.0)
}

#[derive(Debug, Clone, Copy)]
struct CardTransferLayout {
    filename_rc: DipRect,
    detail_rc: DipRect,
    progress_track: DipRect,
    cancel_btn: Option<DipRect>,
}

fn compute_card_transfer_layout(card_rc: DipRect, active: bool) -> CardTransferLayout {
    let div_y = card_rc.y + 108.0;
    let btn_x = card_rc.x + 18.0;
    let btn_w = (card_rc.w - 36.0).max(120.0);
    let (bar_w, cancel_btn) = if active {
        let cancel_sz = 24.0;
        let cancel_rc = DipRect::new(
            btn_x + btn_w - cancel_sz,
            div_y + 16.0,
            cancel_sz,
            cancel_sz,
        );
        ((btn_w - cancel_sz - 8.0).max(80.0), Some(cancel_rc))
    } else {
        (btn_w, None)
    };
    let fname_w = (bar_w * 0.56).floor().max(48.0);
    let filename_rc = DipRect::new(btn_x, div_y + 10.0, fname_w, 18.0);
    let detail_rc = DipRect::new(
        btn_x + fname_w + 4.0,
        div_y + 10.0,
        (bar_w - fname_w - 4.0).max(40.0),
        18.0,
    );
    let progress_track = DipRect::new(btn_x, div_y + 34.0, bar_w, 8.0);
    CardTransferLayout {
        filename_rc,
        detail_rc,
        progress_track,
        cancel_btn,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ClipboardHeaderLayout {
    pub title_rc: DipRect,
    pub subtitle_rc: DipRect,
    pub clear_btn: Option<DipRect>,
    pub seg_track: DipRect,
    pub tab_clipboard: DipRect,
    pub tab_notifications: DipRect,
}

/// Computes non-overlapping header geometry for the unified `Appunti | Notifiche` stage.
pub fn compute_clipboard_header_layout(
    canvas_w: f32,
    show_clear: bool,
    notifications_count: usize,
) -> ClipboardHeaderLayout {
    let (sx, sw) = stage_content_bounds(canvas_w);
    let seg_h = 34.0;
    let seg_y = STAGE_HEADER_TOP + 6.0;
    let seg_pad = 3.0;
    let seg_gap = 2.0;
    let tab_clip_w = 92.0;
    let tab_notif_w = if notifications_count > 0 {
        126.0
    } else {
        102.0
    };
    let seg_w = seg_pad * 2.0 + tab_clip_w + seg_gap + tab_notif_w;
    let seg_x = sx + sw - seg_w;
    let seg_track = DipRect::new(seg_x, seg_y, seg_w, seg_h);
    let tab_clipboard = DipRect::new(
        seg_x + seg_pad,
        seg_y + seg_pad,
        tab_clip_w,
        seg_h - seg_pad * 2.0,
    );
    let tab_notifications = DipRect::new(
        tab_clipboard.x + tab_clip_w + seg_gap,
        seg_y + seg_pad,
        tab_notif_w,
        seg_h - seg_pad * 2.0,
    );

    let (clear_btn, title_right) = if show_clear {
        let clear_w = 112.0;
        let clear_x = seg_x - 10.0 - clear_w;
        (
            Some(DipRect::new(clear_x, seg_y + 1.0, clear_w, 32.0)),
            clear_x - 12.0,
        )
    } else {
        (None, seg_x - 12.0)
    };
    let title_w = (title_right - sx).max(160.0);
    ClipboardHeaderLayout {
        title_rc: DipRect::new(sx, STAGE_HEADER_TOP, title_w, 34.0),
        subtitle_rc: DipRect::new(sx, STAGE_HEADER_TOP + 34.0, title_w, 20.0),
        clear_btn,
        seg_track,
        tab_clipboard,
        tab_notifications,
    }
}

#[derive(Debug, Clone, Copy)]
struct ClipboardCardLayout {
    content_x: f32,
    content_w: f32,
    copy_btn: DipRect,
    send_btn: Option<DipRect>,
    rezume_btn: Option<DipRect>,
    open_btn: Option<DipRect>,
}

fn compute_clipboard_card_layout(
    card_rc: DipRect,
    has_active_client: bool,
    is_safe_url: bool,
) -> ClipboardCardLayout {
    let btn_h = 30.0;
    let btn_y = card_rc.y + (card_rc.h - btn_h) * 0.5;
    let gap = 6.0;
    let mut right_cursor = card_rc.x + card_rc.w - 14.0;

    let copy_w = 64.0;
    right_cursor -= copy_w;
    let copy_btn = DipRect::new(right_cursor, btn_y, copy_w, btn_h);

    let send_btn = if has_active_client {
        let send_w = 62.0;
        right_cursor -= gap + send_w;
        Some(DipRect::new(right_cursor, btn_y, send_w, btn_h))
    } else {
        None
    };

    let rezume_btn = if has_active_client {
        let rz_w = 84.0;
        right_cursor -= gap + rz_w;
        Some(DipRect::new(right_cursor, btn_y, rz_w, btn_h))
    } else {
        None
    };

    let open_btn = if is_safe_url {
        let open_w = 58.0;
        right_cursor -= gap + open_w;
        Some(DipRect::new(right_cursor, btn_y, open_w, btn_h))
    } else {
        None
    };

    let content_x = card_rc.x + 18.0;
    let content_w = (right_cursor - content_x - 12.0).max(120.0);
    ClipboardCardLayout {
        content_x,
        content_w,
        copy_btn,
        send_btn,
        rezume_btn,
        open_btn,
    }
}

#[derive(Debug, Clone, Copy)]
struct RezumeCardLayout {
    content_x: f32,
    content_w: f32,
    copy_btn: DipRect,
    open_btn: Option<DipRect>,
}

fn compute_rezume_card_layout(card_rc: DipRect, is_safe_url: bool) -> RezumeCardLayout {
    let btn_h = 30.0;
    let btn_y = card_rc.y + (card_rc.h - btn_h) * 0.5;
    let gap = 8.0;
    let mut right_cursor = card_rc.x + card_rc.w - 16.0;

    let copy_w = 68.0;
    right_cursor -= copy_w;
    let copy_btn = DipRect::new(right_cursor, btn_y, copy_w, btn_h);

    let open_btn = if is_safe_url {
        let open_w = 68.0;
        right_cursor -= gap + open_w;
        Some(DipRect::new(right_cursor, btn_y, open_w, btn_h))
    } else {
        None
    };

    let content_x = card_rc.x + 18.0;
    let content_w = (right_cursor - content_x - 14.0).max(140.0);
    RezumeCardLayout {
        content_x,
        content_w,
        copy_btn,
        open_btn,
    }
}

#[derive(Debug, Clone, Copy)]
struct NotificationCardLayout {
    content_x: f32,
    content_w: f32,
    title_rc: DipRect,
    body_rc: DipRect,
    mute_btn: DipRect,
    reply_btn: DipRect,
    dismiss_btn: DipRect,
}

fn compute_notification_card_layout(card_rc: DipRect) -> NotificationCardLayout {
    let btn_h = 30.0;
    let btn_y = card_rc.y + (card_rc.h - btn_h) * 0.5;
    let gap = 8.0;
    let mut right_cursor = card_rc.x + card_rc.w - 16.0;

    let dismiss_w = 70.0;
    right_cursor -= dismiss_w;
    let dismiss_btn = DipRect::new(right_cursor, btn_y, dismiss_w, btn_h);

    let reply_w = 84.0;
    right_cursor -= gap + reply_w;
    let reply_btn = DipRect::new(right_cursor, btn_y, reply_w, btn_h);

    let mute_w = 78.0;
    right_cursor -= gap + mute_w;
    let mute_btn = DipRect::new(right_cursor, btn_y, mute_w, btn_h);

    let content_x = card_rc.x + 64.0;
    let content_w = (right_cursor - content_x - 14.0).max(120.0);
    let title_rc = DipRect::new(content_x, card_rc.y + 40.0, content_w, 22.0);
    let body_rc = DipRect::new(content_x, card_rc.y + 64.0, content_w, 34.0);
    NotificationCardLayout {
        content_x,
        content_w,
        title_rc,
        body_rc,
        mute_btn,
        reply_btn,
        dismiss_btn,
    }
}

#[derive(Debug, Clone, Copy)]
struct QuickReplyModalLayout {
    input_rc: DipRect,
    feedback_rc: DipRect,
    submit_rc: DipRect,
    cancel_rc: DipRect,
}

fn compute_quick_reply_modal_layout() -> QuickReplyModalLayout {
    let w = MODAL_QUICK_REPLY_W as f32;
    let h = MODAL_QUICK_REPLY_H as f32;
    let input_rc = DipRect::new(
        RECT_MODAL_QUICK_REPLY_INPUT.0 as f32,
        RECT_MODAL_QUICK_REPLY_INPUT.1 as f32,
        RECT_MODAL_QUICK_REPLY_INPUT.2 as f32,
        RECT_MODAL_QUICK_REPLY_INPUT.3 as f32,
    );
    let feedback_rc = DipRect::new(24.0, 130.0, w - 48.0, 34.0);
    let submit_rc = DipRect::new(24.0, h - 50.0, 276.0, 34.0);
    let cancel_rc = DipRect::new(310.0, h - 50.0, 126.0, 34.0);
    QuickReplyModalLayout {
        input_rc,
        feedback_rc,
        submit_rc,
        cancel_rc,
    }
}

/// Computes maximum vertical scroll offset in DIPs for the Settings stage viewport.
pub fn compute_settings_max_scroll(
    show_advanced: bool,
    guest_count: usize,
    canvas_w: f32,
    canvas_h: f32,
) -> f32 {
    let total_h = if !show_advanced {
        SETTINGS_ADV_TOGGLE_Y + SETTINGS_ADV_TOGGLE_H + 12.0
    } else {
        let net_h = SETTINGS_NET_BASE_H
            + if guest_count > 0 {
                SETTINGS_GUEST_EXTRA_H
            } else {
                0.0
            };
        SETTINGS_NET_CARD_Y + net_h + SETTINGS_RESET_GAP_H
    };
    let cw = if canvas_w > 1.0 {
        canvas_w
    } else {
        DASHBOARD_W as f32
    };
    let ch = if canvas_h > 1.0 {
        canvas_h
    } else {
        DASHBOARD_H as f32
    };
    (total_h - settings_viewport(cw, ch).h).max(0.0)
}

// ── Aether Glass Palette ──────────────────────────────────────────────────────────────────────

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

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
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

// Continuous Aether Glass background (`#151518`)
const C_AETHER_BASE_OPAQUE: D2D1_COLOR_F = rgb(0x15, 0x15, 0x18);
const C_AETHER_BASE_GLASS: D2D1_COLOR_F = rgba(0x15, 0x15, 0x18, 0.88);

const C_HAIRLINE: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.07);
const C_ROW_DIVIDER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.06);

// Nav pills & subtle control surfaces
const C_TILE_REST: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.06);
const C_TILE_HOVER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.095);
const C_TILE_BORDER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.08);
const C_TILE_BORDER_HOVER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.14);

// Stage Aether Glass cards (`rgba(235, 242, 255, 0.062)`)
const C_STAGE_CARD_FILL: D2D1_COLOR_F = rgba(0xEB, 0xF2, 0xFF, 0.062);
const C_STAGE_CARD_HOVER: D2D1_COLOR_F = rgba(0xEB, 0xF2, 0xFF, 0.088);
const C_STAGE_CARD_BORDER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.08);
const C_STAGE_CARD_SHADOW: D2D1_COLOR_F = rgba(0x00, 0x00, 0x00, 0.26);

// Pixel-matched to native Win32 dark EDIT brush (`tray.rs::COL_INPUT_BG = #232327`)
const C_INPUT_BG: D2D1_COLOR_F = rgb(0x23, 0x23, 0x27);
const C_INPUT_BORDER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.12);
const C_TRACK_RECESSED: D2D1_COLOR_F = rgba(0x00, 0x00, 0x00, 0.28);

// Accents & semantic tones
const C_BLUE_VIVID: D2D1_COLOR_F = rgb(0x0A, 0x84, 0xFF);
const C_INDIGO: D2D1_COLOR_F = rgb(0x5E, 0x5C, 0xE6);
const C_ACCENT_INK: D2D1_COLOR_F = rgb(0x10, 0x11, 0x14);

const C_GREEN: D2D1_COLOR_F = rgb(0x32, 0xD7, 0x4B);
const C_GREEN_LIGHT: D2D1_COLOR_F = rgb(0x7A, 0xF0, 0x8A);
const C_GREEN_BG: D2D1_COLOR_F = rgba(0x32, 0xD7, 0x4B, 0.13);
const C_GREEN_BORDER: D2D1_COLOR_F = rgba(0x32, 0xD7, 0x4B, 0.34);

const C_RED_DISCONNECT: D2D1_COLOR_F = rgb(0xFF, 0x45, 0x3A);
const C_RED_DISCONNECT_HOVER: D2D1_COLOR_F = rgb(0xFF, 0x5E, 0x54);
const C_RED_DISCONNECT_PRESS: D2D1_COLOR_F = rgb(0xDC, 0x35, 0x2B);
const C_WIN11_CLOSE_HOVER: D2D1_COLOR_F = rgb(0xC4, 0x2B, 0x1C);
const C_WIN11_CLOSE_PRESS: D2D1_COLOR_F = rgb(0xA3, 0x24, 0x18);
const C_RED_SOFT_BG: D2D1_COLOR_F = rgba(0xFF, 0x45, 0x3A, 0.16);
const C_RED_SOFT_BG_HOVER: D2D1_COLOR_F = rgba(0xFF, 0x45, 0x3A, 0.26);
const C_RED_SOFT_BORDER: D2D1_COLOR_F = rgba(0xFF, 0x45, 0x3A, 0.44);
const C_RED_SOFT_TEXT: D2D1_COLOR_F = rgb(0xFF, 0x82, 0x7A);

const C_AMBER: D2D1_COLOR_F = rgb(0xFF, 0xD6, 0x0A);
const C_AMBER_WARM: D2D1_COLOR_F = rgb(0xFF, 0x9F, 0x0A);
const C_AMBER_BG: D2D1_COLOR_F = rgba(0xFF, 0x9F, 0x0A, 0.16);
const C_AMBER_BG_HOVER: D2D1_COLOR_F = rgba(0xFF, 0x9F, 0x0A, 0.24);
const C_AMBER_BG_PRESS: D2D1_COLOR_F = rgba(0xFF, 0x9F, 0x0A, 0.12);
const C_AMBER_BORDER: D2D1_COLOR_F = rgba(0xFF, 0x9F, 0x0A, 0.36);

// Silhouette screen off & hardware bezel
const C_SCREEN_OFF: D2D1_COLOR_F = rgb(0x1C, 0x1C, 0x22);
const C_BEZEL_DARK: D2D1_COLOR_F = rgb(0x24, 0x25, 0x2D);

// Typography
const C_TEXT_PRIMARY: D2D1_COLOR_F = rgb(0xF5, 0xF5, 0xF7);
const C_TEXT_SECONDARY: D2D1_COLOR_F = rgb(0x98, 0x98, 0x9D);
const C_TEXT_MUTED: D2D1_COLOR_F = rgb(0x8E, 0x8E, 0x93);

const C_WHITE: D2D1_COLOR_F = rgb(0xFF, 0xFF, 0xFF);
const C_BLACK: D2D1_COLOR_F = rgb(0x00, 0x00, 0x00);

/// Dynamic Aether Glass / Simple theme palette computed from `(UiThemeMode, UiStyleMode, UiAccentColor, system_is_light)`.
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_light: bool,
    pub is_glass: bool,
    pub canvas_opaque: D2D1_COLOR_F,
    pub canvas_glass: D2D1_COLOR_F,
    pub bloom_primary_inner: D2D1_COLOR_F,
    pub bloom_primary_outer: D2D1_COLOR_F,
    pub bloom_secondary_inner: D2D1_COLOR_F,
    pub bloom_secondary_outer: D2D1_COLOR_F,
    pub hairline: D2D1_COLOR_F,
    pub row_divider: D2D1_COLOR_F,
    pub tile_rest: D2D1_COLOR_F,
    pub tile_hover: D2D1_COLOR_F,
    pub tile_press: D2D1_COLOR_F,
    pub tile_border: D2D1_COLOR_F,
    pub tile_border_hover: D2D1_COLOR_F,
    pub tile_selected: D2D1_COLOR_F,
    pub tile_selected_border: D2D1_COLOR_F,
    pub card_fill: D2D1_COLOR_F,
    pub card_hover: D2D1_COLOR_F,
    pub card_border: D2D1_COLOR_F,
    pub card_shadow: D2D1_COLOR_F,
    pub input_bg: D2D1_COLOR_F,
    pub input_border: D2D1_COLOR_F,
    pub track_recessed: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub accent_hover: D2D1_COLOR_F,
    pub accent_press: D2D1_COLOR_F,
    pub accent_vivid: D2D1_COLOR_F,
    pub accent_ink: D2D1_COLOR_F,
    pub accent_bg: D2D1_COLOR_F,
    pub accent_bg_hover: D2D1_COLOR_F,
    pub accent_border: D2D1_COLOR_F,
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub text_muted: D2D1_COLOR_F,
    pub nav_inactive_text: D2D1_COLOR_F,
    pub green_text: D2D1_COLOR_F,
    pub green_bg: D2D1_COLOR_F,
    pub green_border: D2D1_COLOR_F,
    pub red_text: D2D1_COLOR_F,
    pub red_bg: D2D1_COLOR_F,
    pub red_bg_hover: D2D1_COLOR_F,
    pub red_bg_press: D2D1_COLOR_F,
    pub red_border: D2D1_COLOR_F,
    pub amber_text: D2D1_COLOR_F,
    pub amber_bg: D2D1_COLOR_F,
    pub amber_bg_hover: D2D1_COLOR_F,
    pub amber_bg_press: D2D1_COLOR_F,
    pub amber_border: D2D1_COLOR_F,
    pub amber_vivid: D2D1_COLOR_F,
    pub hero_bg: D2D1_COLOR_F,
    pub modal_fill: D2D1_COLOR_F,
    pub bubble_self_bg: D2D1_COLOR_F,
    pub bubble_self_border: D2D1_COLOR_F,
    pub bubble_peer_bg: D2D1_COLOR_F,
    pub bubble_peer_border: D2D1_COLOR_F,
}

impl Default for ThemePalette {
    fn default() -> Self {
        Self::from_settings(UiThemeMode::Dark, UiStyleMode::Glass, UiAccentColor::Sky, false)
    }
}

impl ThemePalette {
    pub fn from_settings(
        theme: UiThemeMode,
        style: UiStyleMode,
        accent_kind: UiAccentColor,
        system_is_light: bool,
    ) -> Self {
        let is_light = match theme {
            UiThemeMode::Dark => false,
            UiThemeMode::Light => true,
            UiThemeMode::System => system_is_light,
        };
        let is_glass = style == UiStyleMode::Glass;

        // (dark_pill_rgb, light_cta_rgb, vivid_bloom_rgb, secondary_bloom_rgb)
        let (dark_rgb, light_rgb, vivid_rgb, sec_rgb) = match accent_kind {
            UiAccentColor::Sky => (
                (0x6Eu8, 0xB5u8, 0xFFu8),
                (0x00u8, 0x66u8, 0xCCu8),
                (0x0Au8, 0x84u8, 0xFFu8),
                (0x5Eu8, 0x5Cu8, 0xE6u8),
            ),
            UiAccentColor::Indigo => (
                (0x81, 0x8C, 0xF8),
                (0x4F, 0x46, 0xE5),
                (0x5E, 0x5C, 0xE6),
                (0x0A, 0x84, 0xFF),
            ),
            UiAccentColor::Emerald => (
                (0x34, 0xD3, 0x99),
                (0x04, 0x78, 0x57),
                (0x10, 0xB9, 0x81),
                (0x0A, 0x84, 0xFF),
            ),
            UiAccentColor::Amber => (
                (0xFB, 0xBF, 0x24),
                (0xB4, 0x53, 0x09),
                (0xF5, 0x9E, 0x0B),
                (0xF4, 0x3F, 0x5E),
            ),
            UiAccentColor::Rose => (
                (0xFB, 0x71, 0x85),
                (0xE1, 0x1D, 0x48),
                (0xF4, 0x3F, 0x5E),
                (0x8B, 0x5C, 0xF6),
            ),
            UiAccentColor::Violet => (
                (0xA7, 0x8B, 0xFA),
                (0x7C, 0x3A, 0xED),
                (0x8B, 0x5C, 0xF6),
                (0x0A, 0x84, 0xFF),
            ),
        };

        let (ar, ag, ab) = if is_light { light_rgb } else { dark_rgb };
        let (vr, vg, vb) = vivid_rgb;
        let (sr, sg, sb) = sec_rgb;

        let accent = rgb(ar, ag, ab);
        let accent_hover = if is_light {
            rgb(
                ar.saturating_sub(14),
                ag.saturating_sub(14),
                ab.saturating_sub(14),
            )
        } else {
            rgb(
                ar.saturating_add(22),
                ag.saturating_add(18),
                ab.saturating_add(14),
            )
        };
        let accent_press = if is_light {
            rgb(
                ar.saturating_sub(28),
                ag.saturating_sub(28),
                ab.saturating_sub(28),
            )
        } else {
            rgb(
                ar.saturating_sub(22),
                ag.saturating_sub(20),
                ab.saturating_sub(16),
            )
        };
        let accent_vivid = rgb(vr, vg, vb);
        let accent_ink = if is_light { C_WHITE } else { C_ACCENT_INK };

        if is_light {
            Self {
                is_light: true,
                is_glass,
                canvas_opaque: if is_glass {
                    rgb(0xF3, 0xF5, 0xFA)
                } else {
                    rgb(0xF2, 0xF4, 0xF8)
                },
                canvas_glass: if is_glass {
                    rgba(0xF3, 0xF5, 0xFA, 0.90)
                } else {
                    rgb(0xF2, 0xF4, 0xF8)
                },
                bloom_primary_inner: rgba(vr, vg, vb, 0.095),
                bloom_primary_outer: rgba(vr, vg, vb, 0.0),
                bloom_secondary_inner: rgba(sr, sg, sb, 0.075),
                bloom_secondary_outer: rgba(sr, sg, sb, 0.0),
                hairline: rgba(0x11, 0x13, 0x18, 0.09),
                row_divider: rgba(0x11, 0x13, 0x18, 0.08),
                tile_rest: rgba(0x11, 0x13, 0x18, 0.045),
                tile_hover: rgba(0x11, 0x13, 0x18, 0.085),
                tile_press: rgba(0x11, 0x13, 0x18, 0.12),
                tile_border: rgba(0x11, 0x13, 0x18, 0.10),
                tile_border_hover: rgba(0x11, 0x13, 0x18, 0.18),
                tile_selected: rgba(vr, vg, vb, 0.14),
                tile_selected_border: rgba(ar, ag, ab, 0.38),
                card_fill: if is_glass {
                    rgba(0xFF, 0xFF, 0xFF, 0.82)
                } else {
                    rgb(0xFF, 0xFF, 0xFF)
                },
                card_hover: if is_glass {
                    rgba(0xFF, 0xFF, 0xFF, 0.94)
                } else {
                    rgb(0xF8, 0xFA, 0xFC)
                },
                card_border: rgba(0x11, 0x13, 0x18, if is_glass { 0.10 } else { 0.12 }),
                card_shadow: rgba(0x11, 0x13, 0x18, if is_glass { 0.06 } else { 0.04 }),
                input_bg: rgb(0xFF, 0xFF, 0xFF),
                input_border: rgba(0x11, 0x13, 0x18, 0.16),
                track_recessed: rgba(0x11, 0x13, 0x18, 0.065),
                accent,
                accent_hover,
                accent_press,
                accent_vivid,
                accent_ink,
                accent_bg: rgba(vr, vg, vb, 0.12),
                accent_bg_hover: rgba(vr, vg, vb, 0.20),
                accent_border: rgba(ar, ag, ab, 0.40),
                text_primary: rgb(0x11, 0x13, 0x18),
                text_secondary: rgb(0x52, 0x5A, 0x68),
                text_muted: rgb(0x5E, 0x67, 0x75),
                nav_inactive_text: rgb(0x3D, 0x45, 0x54),
                green_text: rgb(0x15, 0x80, 0x3D),
                green_bg: rgba(0x16, 0xA3, 0x4A, 0.12),
                green_border: rgba(0x16, 0xA3, 0x4A, 0.36),
                red_text: rgb(0xC8, 0x1E, 0x1E),
                red_bg: rgba(0xDC, 0x26, 0x26, 0.10),
                red_bg_hover: rgba(0xDC, 0x26, 0x26, 0.18),
                red_bg_press: rgba(0xDC, 0x26, 0x26, 0.24),
                red_border: rgba(0xDC, 0x26, 0x26, 0.38),
                amber_text: rgb(0xB4, 0x53, 0x09),
                amber_bg: rgba(0xD9, 0x77, 0x06, 0.12),
                amber_bg_hover: rgba(0xD9, 0x77, 0x06, 0.20),
                amber_bg_press: rgba(0xD9, 0x77, 0x06, 0.08),
                amber_border: rgba(0xD9, 0x77, 0x06, 0.40),
                amber_vivid: rgb(0xD9, 0x77, 0x06),
                hero_bg: if is_glass {
                    rgba(0xEC, 0xFD, 0xF5, 0.88)
                } else {
                    rgb(0xEC, 0xFD, 0xF5)
                },
                modal_fill: rgb(0xFF, 0xFF, 0xFF),
                bubble_self_bg: rgba(vr, vg, vb, 0.14),
                bubble_self_border: rgba(ar, ag, ab, 0.34),
                bubble_peer_bg: if is_glass {
                    rgba(0xFF, 0xFF, 0xFF, 0.86)
                } else {
                    rgb(0xFF, 0xFF, 0xFF)
                },
                bubble_peer_border: rgba(0x11, 0x13, 0x18, 0.10),
            }
        } else {
            Self {
                is_light: false,
                is_glass,
                canvas_opaque: if is_glass {
                    C_AETHER_BASE_OPAQUE
                } else {
                    rgb(0x14, 0x15, 0x19)
                },
                canvas_glass: if is_glass {
                    C_AETHER_BASE_GLASS
                } else {
                    rgb(0x14, 0x15, 0x19)
                },
                bloom_primary_inner: rgba(vr, vg, vb, 0.14),
                bloom_primary_outer: rgba(vr, vg, vb, 0.0),
                bloom_secondary_inner: rgba(sr, sg, sb, 0.11),
                bloom_secondary_outer: rgba(sr, sg, sb, 0.0),
                hairline: C_HAIRLINE,
                row_divider: C_ROW_DIVIDER,
                tile_rest: C_TILE_REST,
                tile_hover: C_TILE_HOVER,
                tile_press: rgba(0xFF, 0xFF, 0xFF, 0.13),
                tile_border: C_TILE_BORDER,
                tile_border_hover: C_TILE_BORDER_HOVER,
                tile_selected: rgba(vr, vg, vb, 0.18),
                tile_selected_border: rgba(ar, ag, ab, 0.38),
                card_fill: if is_glass {
                    C_STAGE_CARD_FILL
                } else {
                    rgb(0x1D, 0x1F, 0x25)
                },
                card_hover: if is_glass {
                    C_STAGE_CARD_HOVER
                } else {
                    rgb(0x24, 0x27, 0x2F)
                },
                card_border: if is_glass {
                    C_STAGE_CARD_BORDER
                } else {
                    rgba(0xFF, 0xFF, 0xFF, 0.11)
                },
                card_shadow: C_STAGE_CARD_SHADOW,
                input_bg: C_INPUT_BG,
                input_border: C_INPUT_BORDER,
                track_recessed: C_TRACK_RECESSED,
                accent,
                accent_hover,
                accent_press,
                accent_vivid,
                accent_ink,
                accent_bg: rgba(vr, vg, vb, 0.15),
                accent_bg_hover: rgba(vr, vg, vb, 0.24),
                accent_border: rgba(ar, ag, ab, 0.42),
                text_primary: C_TEXT_PRIMARY,
                text_secondary: C_TEXT_SECONDARY,
                text_muted: C_TEXT_MUTED,
                nav_inactive_text: rgba(0xC7, 0xC7, 0xCC, 1.0),
                green_text: C_GREEN_LIGHT,
                green_bg: C_GREEN_BG,
                green_border: C_GREEN_BORDER,
                red_text: C_RED_SOFT_TEXT,
                red_bg: C_RED_SOFT_BG,
                red_bg_hover: C_RED_SOFT_BG_HOVER,
                red_bg_press: rgba(0xFF, 0x45, 0x3A, 0.30),
                red_border: C_RED_SOFT_BORDER,
                amber_text: C_AMBER,
                amber_bg: C_AMBER_BG,
                amber_bg_hover: C_AMBER_BG_HOVER,
                amber_bg_press: C_AMBER_BG_PRESS,
                amber_border: C_AMBER_BORDER,
                amber_vivid: C_AMBER_WARM,
                hero_bg: if is_glass {
                    rgba(0x16, 0x2B, 0x22, 0.78)
                } else {
                    rgb(0x18, 0x29, 0x22)
                },
                modal_fill: rgba(0x1C, 0x1D, 0x24, 0.94),
                bubble_self_bg: rgba(vr, vg, vb, 0.19),
                bubble_self_border: rgba(ar, ag, ab, 0.42),
                bubble_peer_bg: if is_glass {
                    C_STAGE_CARD_FILL
                } else {
                    rgb(0x1D, 0x1F, 0x25)
                },
                bubble_peer_border: C_STAGE_CARD_BORDER,
            }
        }
    }

    /// Converts the theme-resolved `accent` (`D2D1_COLOR_F`, Light or Dark) into `0xRRGGBB`.
    pub fn accent_rgb_u32(&self) -> u32 {
        let r = (self.accent.r.clamp(0.0, 1.0) * 255.0).round() as u32;
        let g = (self.accent.g.clamp(0.0, 1.0) * 255.0).round() as u32;
        let b = (self.accent.b.clamp(0.0, 1.0) * 255.0).round() as u32;
        (r << 16) | (g << 8) | b
    }

    /// Returns the crisp swatch RGB color for an accent option circle in Settings.
    pub const fn accent_swatch_color(accent: UiAccentColor) -> D2D1_COLOR_F {
        let hex = accent.hex_rgb();
        rgb(
            ((hex >> 16) & 0xFF) as u8,
            ((hex >> 8) & 0xFF) as u8,
            (hex & 0xFF) as u8,
        )
    }
}

// ── 60 FPS Micro-Animations (Strict Quiet-When-Idle + Connected P2P Pulse) ────────────────────

const ANIM_DUR_TOGGLE: Duration = Duration::from_millis(150);
const ANIM_DUR_HOVER: Duration = Duration::from_millis(150);
const ANIM_DUR_PRESS: Duration = Duration::from_millis(150);
const ANIM_DUR_MODAL: Duration = Duration::from_millis(150);
const ANIM_DUR_TOAST: Duration = Duration::from_millis(150);
const PULSE_PERIOD_SECS: f32 = 1.85;

/// Smooth cubic ease-out (`1 - (1 - t)^3`) for natural Aether Glass micro-motion.
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    1.0 - (1.0 - c).powi(3)
}

#[derive(Debug, Clone, Copy)]
struct AnimTrack {
    from: f32,
    to: f32,
    value: f32,
    start: Option<Instant>,
    duration: Duration,
}

impl AnimTrack {
    fn settled(value: f32, duration: Duration) -> Self {
        Self {
            from: value,
            to: value,
            value,
            start: None,
            duration,
        }
    }

    fn set_target(&mut self, target: f32, now: Instant) -> bool {
        if (self.to - target).abs() <= 0.0005 {
            return false;
        }
        self.from = self.value;
        self.to = target;
        self.start = Some(now);
        true
    }

    fn restart(&mut self, from: f32, to: f32, now: Instant) {
        self.from = from;
        self.to = to;
        self.value = from;
        self.start = Some(now);
    }

    fn snap(&mut self, value: f32) {
        self.from = value;
        self.to = value;
        self.value = value;
        self.start = None;
    }

    fn settle(&mut self) {
        let target = self.to;
        self.snap(target);
    }

    fn is_active(&self) -> bool {
        self.start.is_some()
    }

    fn step(&mut self, now: Instant) -> bool {
        let Some(start) = self.start else {
            return false;
        };
        let dur_s = self.duration.as_secs_f32().max(0.001);
        let raw_t = (now.saturating_duration_since(start).as_secs_f32() / dur_s).clamp(0.0, 1.0);
        if raw_t >= 1.0 {
            self.value = self.to;
            self.from = self.to;
            self.start = None;
            false
        } else {
            self.value = self.from + (self.to - self.from) * ease_out_cubic(raw_t);
            true
        }
    }
}

/// Settled-by-default lightweight animation snapshot consumed by `D2dUiRenderer`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiAnimSnapshot {
    pub toggle_ready_t: f32,
    pub hover_t: f32,
    pub press_t: f32,
    pub modal_t: f32,
    pub toast_t: f32,
    pub pulse_phase: f32,
}

impl Default for UiAnimSnapshot {
    fn default() -> Self {
        Self {
            toggle_ready_t: 1.0,
            hover_t: 0.0,
            press_t: 0.0,
            modal_t: 1.0,
            toast_t: 1.0,
            pulse_phase: 0.0,
        }
    }
}

/// Stateful 60 FPS animation controller with strict Quiet-When-Idle completion (`step() == false`).
#[derive(Debug, Clone)]
pub struct UiAnimState {
    toggle_ready: AnimTrack,
    hover: AnimTrack,
    press: AnimTrack,
    modal: AnimTrack,
    toast: AnimTrack,
    pulse_active: bool,
    last_pulse_tick: Option<Instant>,
    pub toggle_ready_t: f32,
    pub hover_t: f32,
    pub press_t: f32,
    pub modal_t: f32,
    pub toast_t: f32,
    pub pulse_phase: f32,
}

impl UiAnimState {
    pub fn new(accepting_connections: bool) -> Self {
        let ready = if accepting_connections { 1.0 } else { 0.0 };
        Self {
            toggle_ready: AnimTrack::settled(ready, ANIM_DUR_TOGGLE),
            hover: AnimTrack::settled(0.0, ANIM_DUR_HOVER),
            press: AnimTrack::settled(0.0, ANIM_DUR_PRESS),
            modal: AnimTrack::settled(1.0, ANIM_DUR_MODAL),
            toast: AnimTrack::settled(1.0, ANIM_DUR_TOAST),
            pulse_active: false,
            last_pulse_tick: None,
            toggle_ready_t: ready,
            hover_t: 0.0,
            press_t: 0.0,
            modal_t: 1.0,
            toast_t: 1.0,
            pulse_phase: 0.0,
        }
    }

    pub fn set_toggle_ready(&mut self, accepting: bool, now: Instant) -> bool {
        self.toggle_ready
            .set_target(if accepting { 1.0 } else { 0.0 }, now)
    }

    pub fn snap_toggle_ready(&mut self, accepting: bool) {
        let val = if accepting { 1.0 } else { 0.0 };
        self.toggle_ready.snap(val);
        self.toggle_ready_t = val;
    }

    /// Enables or disables the continuous P2P connection line pulse (ONLY while connected & visible!).
    pub fn set_pulse_active(&mut self, active: bool, now: Instant) -> bool {
        if self.pulse_active == active {
            return false;
        }
        self.pulse_active = active;
        if active {
            self.last_pulse_tick = Some(now);
        } else {
            self.last_pulse_tick = None;
            self.pulse_phase = 0.0;
        }
        true
    }

    pub fn trigger_hover(&mut self, is_hovered: bool, target_changed: bool, now: Instant) -> bool {
        if is_hovered && target_changed {
            self.hover.restart(0.0, 1.0, now);
            self.hover_t = 0.0;
            true
        } else {
            self.hover
                .set_target(if is_hovered { 1.0 } else { 0.0 }, now)
        }
    }

    pub fn trigger_press(&mut self, is_pressed: bool, now: Instant) -> bool {
        self.press
            .set_target(if is_pressed { 1.0 } else { 0.0 }, now)
    }

    pub fn trigger_modal_enter(&mut self, now: Instant) {
        self.modal.restart(0.0, 1.0, now);
        self.modal_t = 0.0;
    }

    pub fn trigger_toast_enter(&mut self, now: Instant) {
        self.toast.restart(0.0, 1.0, now);
        self.toast_t = 0.0;
    }

    pub fn settle_all(&mut self) {
        self.toggle_ready.settle();
        self.hover.settle();
        self.press.settle();
        self.modal.settle();
        self.toast.settle();
        self.pulse_active = false;
        self.last_pulse_tick = None;
        self.sync_fields();
    }

    pub fn is_animating(&self) -> bool {
        self.toggle_ready.is_active()
            || self.hover.is_active()
            || self.press.is_active()
            || self.modal.is_active()
            || self.toast.is_active()
            || self.pulse_active
    }

    /// Advances active tracks and returns `true` ONLY while at least one track (or active P2P
    /// pulse) is running. Returns `false` when settled so the caller calls `KillTimer` immediately.
    pub fn step(&mut self, now: Instant) -> bool {
        let mut active = false;
        active |= self.toggle_ready.step(now);
        active |= self.hover.step(now);
        active |= self.press.step(now);
        active |= self.modal.step(now);
        active |= self.toast.step(now);
        if self.pulse_active {
            let dt = self
                .last_pulse_tick
                .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
                .unwrap_or(0.016)
                .clamp(0.0, 0.1);
            self.last_pulse_tick = Some(now);
            self.pulse_phase = (self.pulse_phase + dt / PULSE_PERIOD_SECS) % 1.0;
            active = true;
        }
        self.sync_fields();
        active
    }

    pub fn snapshot(&self) -> UiAnimSnapshot {
        UiAnimSnapshot {
            toggle_ready_t: self.toggle_ready_t,
            hover_t: self.hover_t,
            press_t: self.press_t,
            modal_t: self.modal_t,
            toast_t: self.toast_t,
            pulse_phase: self.pulse_phase,
        }
    }

    fn sync_fields(&mut self) {
        self.toggle_ready_t = self.toggle_ready.value;
        self.hover_t = self.hover.value;
        self.press_t = self.press.value;
        self.modal_t = self.modal.value;
        self.toast_t = self.toast.value;
    }
}

// ── Public Data Models & Hit-Testing ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavView {
    Home,
    Activity,
    Phone,
    Clipboard,
    Drop,
    Share,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PhoneSubTab {
    #[default]
    Photos,
    Messages,
    Contacts,
    Apps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivityFilter {
    #[default]
    All,
    Clipboard,
    Notification,
    File,
    Drop,
}

impl ActivityFilter {
    pub fn to_kind(self) -> Option<ActivityKind> {
        match self {
            Self::All => None,
            Self::Clipboard => Some(ActivityKind::Clipboard),
            Self::Notification => Some(ActivityKind::Notification),
            Self::File => Some(ActivityKind::File),
            Self::Drop => Some(ActivityKind::Drop),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipboardSubTab {
    #[default]
    Clipboard,
    Notifications,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardHit {
    WindowMinimize,
    WindowMaximizeRestore,
    WindowClose,
    NavSelect(NavView),
    NavClipboard,
    SidebarActiveDevice,
    ClipboardSubTabClipboard,
    ClipboardSubTabNotifications,
    RenameThisPc,
    ToggleAcceptingConnections,
    OpenQrModal,
    QrCopyTag,
    QrCopyCode,
    QrCopyLink,
    QrSharePickFile,
    QrShareClipboard,
    QrShareCopyUrl,
    QrShareStop,
    WebPortalToggle,
    WebPortalCopyLink,
    WebPortalCopyCode,
    PhoneSubTabSelect(PhoneSubTab),
    PhoneRefresh,
    PhoneBackupNewPhotos,
    PhoneTakeRemotePhoto,
    PhoneScanDocument,
    PhoneSavePhoto(usize),
    PhoneSelectSmsThread(usize),
    PhoneSmsCopyMessage(usize),
    PhoneSmsFocusInput,
    PhoneSmsSend,
    PhoneDialContact(usize),
    PhoneCallAnswer,
    PhoneCallReject,
    PhoneCallSilence,
    PhoneToggleGamepad,
    PhoneToggleWebcam,
    PhoneAppsFocusSearch,
    PhoneAppsClearSearch,
    PhoneLaunchApp(usize),
    ModalBackdropConsume,
    KickActiveClient,
    ActiveHeroSendFiles,
    ActiveHeroOpenDrop,
    PhoneQuickRing,
    PhoneQuickDnd,
    PhoneQuickTorch,
    PhoneQuickRingerCycle,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    FocusSearch,
    ClearSearch,
    ActivityFilterSelect(ActivityFilter),
    ActivityFocusSearch,
    ActivityClearSearch,
    ActivityCopyItem(usize),
    DropFocusInput,
    DropAttachFile,
    DropSend,
    DropCopyEntry(usize),
    DropOpenLink(usize),
    DropClearAll,
    EmptyFindFriend,
    ConnectUniversalInput,
    SearchAddByTag,
    AcceptCloudFriendAlways(usize),
    AcceptCloudFriendAsk(usize),
    DenyCloudFriend(usize),
    CloudAddFriend(usize),
    RefreshPeers,
    ApprovalAcceptAlways,
    ApprovalAcceptOnce,
    ApprovalDeny,
    CardConnect(usize),
    CardDisconnect(usize),
    CardWake(usize),
    CardMenu(usize),
    CardToggleFavorite(usize),
    CardRemove(usize),
    CancelCardTransfer(usize),
    ClearClipboardHistory,
    CopyClipboardEntry(u64),
    SendClipboardEntry(u64),
    SendRezumeEntry(u64),
    OpenClipboardEntryUrl(u64),
    OpenRezumeItem(usize),
    CopyRezumeItem(usize),
    ReplyNotification(usize),
    DismissNotification(usize),
    MuteNotificationApp(usize),
    CheckOrApplyUpdate,
    InstallOrElevateService,
    ToggleAdvancedSettings,
    // Settings — General
    SettingLanguage(crate::i18n::UiLanguage),
    SettingUiTheme(UiThemeMode),
    SettingUiStyle(UiStyleMode),
    SettingUiAccent(UiAccentColor),
    SettingAutoStartWindows(bool),
    SettingCloseToTray(bool),
    SettingHostAudio(bool),
    SettingAutoOtpCopy(bool),
    SettingCallPauseMedia(bool),
    SettingBatteryAlerts(bool),
    SettingFollowPhoneDnd(bool),
    SettingExplorerContextMenu(bool),
    SettingNotchieEnabled(bool),
    SettingPcToPhoneNotifications(bool),
    SettingNearLock(bool),
    SettingVeloxDriveEnabled(bool),
    VeloxDriveSyncNow,
    VeloxDriveOpenFolder,
    RequestPhoneBiometricVerify,
    ShareDisplayModeSelect(velox_core::settings::ShareDisplayMode),
    // Settings — Advanced (Video & Performance)
    QualityProfile(usize), // 0 = Fluido (720p), 1 = Bilanciato (1080p), 2 = Nitido (1440p)
    CodecSelect(usize),    // 0 = H.264, 1 = HEVC, 2 = AV1
    SettingClientGraphicsEngine(GraphicsEngine),
    SettingHostFps(u8),
    SettingClientTargetFps(u16),
    SettingClientChromaMode(ChromaMode),
    SettingHostPrivacyModeDefault(bool),
    SettingHostBitrate(u32),
    SettingHostResolution(ResolutionMode),
    SettingClientVsync(bool),
    SettingFecEnabled(bool),
    SettingClientWindowed(bool),
    SettingClientHud(bool),
    SettingClientRelativeMouse(bool),
    SettingHostAudioExclude(u8), // 0 = None, 1 = discord.exe, 2 = ms-teams.exe
    SettingHostAllowPublicWan(bool),
    SettingCloudSignalingEnabled(bool),
    // Settings — Advanced (Manual, KVM & Network)
    OpenManualConnectModal,
    CopyVeloxId,
    EditUsername,
    AddFriend,
    OpenPersonalKeyModal,
    InviteFriend,
    OpenSignalingModal,
    ConfigureGitHubToken,
    SettingKvmEdgeSelect(KvmEdge),
    CycleKvmTarget,
    SettingKvmResistanceMs(u16),
    SettingKvmArrivalGuardMs(u16),
    SettingKvmJumpHotkey(bool),
    CycleHostMaxClients,
    ConfigureRelayServer,
    InstallVirtualDisplay,
    SettingsResetDefaults,
    ExitApp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalHit {
    AccessOption(usize), // 0 = AskApproval, 1 = Unattended, 2 = ViewOnly
    SaveSignaling,
    GenerateStrongKey,
    CopyPin,
    CopyPrimaryLink,
    Submit,
    Cancel,
}

#[derive(Debug, Clone, Copy)]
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

    fn offset_y(self, dy: f32) -> Self {
        Self {
            x: self.x,
            y: self.y + dy,
            w: self.w,
            h: self.h,
        }
    }

    fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }

    fn rounded(self, radius: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT {
            rect: self.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct HitRegion<T: Copy + Eq> {
    pub rect: DipRect,
    pub hit: T,
}

/// Resolves the top-most hit target under `(dip_x, dip_y)` (later regions win).
pub fn hit_test<T: Copy + Eq>(regions: &[HitRegion<T>], dip_x: f32, dip_y: f32) -> Option<T> {
    regions
        .iter()
        .rev()
        .find(|r| r.rect.contains(dip_x, dip_y))
        .map(|r| r.hit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceIconKind {
    WindowsPc,
    AndroidPhone,
}

/// Per-card inline file transfer progress/result rendered in the bottom strip of a device card.
#[derive(Debug, Clone, PartialEq)]
pub struct CardTransferVm {
    pub active: bool,
    pub filename: String,
    pub progress_01: f32, // 0.0..=1.0
    pub detail: String,   // es. "42% · 18 / 42 MB" oppure "✓ Inviato" / errore
    pub completed: bool,
    pub failed: bool,
}

/// Device card view-model for the Parsec-style Home grid.
#[derive(Debug, Clone)]
pub struct DeviceCardVm {
    pub index: usize,
    pub title: String,
    pub icon: DeviceIconKind,
    pub online: bool,
    pub saved: bool,
    pub is_favorite: bool,
    /// `true` ONLY when this saved device is currently Offline and has a stored LAN MAC for 1-tap WoL.
    pub can_wake: bool,
    /// Optional live RTT latency in milliseconds when known (legacy field, superseded by `rtt_ms`).
    pub latency_ms: Option<u32>,
    /// Live RTT latency in milliseconds (from UDP discovery or `TelemetryV2` / QUIC RTT).
    pub rtt_ms: Option<u16>,
    /// Short human network badge (`"LAN"`, `"Wi-Fi"`, `"5G"`, `"TS"`, `"Relay"` — never raw IPs).
    pub network_badge: Option<String>,
    /// Remote device battery percentage (`0..=100`); `None` for desktop PCs (hides battery pill).
    pub battery_pct: Option<u8>,
    /// `true` when the remote device is plugged into AC / charging.
    pub battery_charging: bool,
    /// Active or recently completed/failed Drag & Drop / 1-click file transfer on this card.
    pub transfer: Option<CardTransferVm>,
}

/// Visual latency tier for a Device Card status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardLatencyTone {
    /// No latency measured or mid-range (`20..65 ms`): subtle muted `#98989D` (or green for online without latency).
    Neutral,
    /// Snappy low latency (`< 20 ms`): soft emerald green.
    Fast,
    /// Elevated latency (`>= 65 ms`): warm amber warning.
    Slow,
}

/// Visual battery level tier for the mini Aether Glass battery pill on Device Cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardBatteryTier {
    /// `> 25%` — emerald green.
    Good,
    /// `15..=25%` — warm amber.
    Warn,
    /// `< 15%` — soft red alert.
    Critical,
}

/// Classifies a battery percentage (`0..=100`) into its visual color tier.
#[inline]
pub fn classify_battery_tier(pct: u8) -> CardBatteryTier {
    if pct > 25 {
        CardBatteryTier::Good
    } else if pct >= 15 {
        CardBatteryTier::Warn
    } else {
        CardBatteryTier::Critical
    }
}

/// Stable sort placing `is_favorite == true` cards FIRST in the Home device grid while preserving
/// existing connected / online / saved ordering inside favorites and inside non-favorites.
pub fn sort_device_cards_favorites_first(cards: &mut [DeviceCardVm]) {
    cards.sort_by_key(|c| !c.is_favorite);
}

/// Top-left corner DIP rectangle (`26 × 26`) for the `★` / `☆` favorite toggle button on a
/// Device Card (100% disjoint from `⋮`, battery pill, title, silhouette, and bottom CTA).
pub const fn compute_device_card_favorite_rect(rc: DipRect) -> DipRect {
    DipRect::new(rc.x + 10.0, rc.y + 10.0, 26.0, 26.0)
}

/// Formats the airy Aether Glass Device Card status line (`● Online  ·  3 ms  ·  LAN`,
/// `● Connesso  ·  12 ms  ·  5G`, `Offline · WoL pronto`, or `Offline`) without ever
/// exposing raw IP addresses.
pub fn format_device_card_status(
    is_online: bool,
    is_connected: bool,
    can_wake: bool,
    rtt_ms: Option<u32>,
    network_badge: Option<&str>,
) -> (String, CardLatencyTone) {
    if !is_online {
        let label = if can_wake {
            tr("Offline · WoL pronto").to_owned()
        } else {
            "Offline".to_owned()
        };
        return (label, CardLatencyTone::Neutral);
    }

    let mut parts: Vec<String> = Vec::with_capacity(3);
    parts.push(if is_connected {
        tr("Connesso").to_owned()
    } else {
        "Online".to_owned()
    });
    if let Some(ms) = rtt_ms {
        parts.push(format!("{ms} ms"));
    }
    if let Some(badge) = network_badge.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(badge.to_owned());
    }
    let tone = match rtt_ms {
        Some(ms) if ms < 20 => CardLatencyTone::Fast,
        Some(ms) if ms >= 65 => CardLatencyTone::Slow,
        _ => CardLatencyTone::Neutral,
    };
    (parts.join("  ·  "), tone)
}

/// Single-source-of-truth DIP layout for the top header area of a Device Card (title, optional
/// mini Aether Glass battery pill aligned left of `⋮`, `⋮` menu button, and status row).
#[derive(Debug, Clone, Copy)]
pub struct CardHeaderLayout {
    pub menu_rc: DipRect,
    pub battery_pill_rc: Option<DipRect>,
    pub title_rc: DipRect,
    pub status_dot_cx: f32,
    pub status_dot_cy: f32,
    pub status_rc: DipRect,
}

/// Computes non-overlapping DIP geometry for a Device Card header (including the optional
/// battery pill positioned cleanly to the left of `⋮`).
pub fn compute_device_card_header_layout(
    rc: DipRect,
    has_battery: bool,
    battery_charging: bool,
) -> CardHeaderLayout {
    let menu_rc = DipRect::new(rc.x + rc.w - 44.0, rc.y + 16.0, 28.0, 28.0);
    let text_x = rc.x + 94.0;
    let battery_pill_rc = if has_battery {
        let batt_w = if battery_charging { 66.0 } else { 58.0 };
        let batt_h = 22.0;
        let batt_x = (menu_rc.x - 6.0 - batt_w).max(text_x + 56.0);
        Some(DipRect::new(batt_x, rc.y + 19.0, batt_w, batt_h))
    } else {
        None
    };
    let title_right = battery_pill_rc.map_or(menu_rc.x - 8.0, |b| b.x - 8.0);
    let title_w = (title_right - text_x).max(48.0);
    let title_rc = DipRect::new(text_x, rc.y + 24.0, title_w, 26.0);

    let st_y = rc.y + 57.0;
    let status_dot_cx = text_x + 5.0;
    let status_dot_cy = st_y + 10.0;
    let status_x = text_x + 15.0;
    let status_w = (rc.x + rc.w - 18.0 - status_x).max(80.0);
    let status_rc = DipRect::new(status_x, st_y, status_w, 20.0);

    CardHeaderLayout {
        menu_rc,
        battery_pill_rc,
        title_rc,
        status_dot_cx,
        status_dot_cy,
        status_rc,
    }
}

/// Clipboard history entry view-model rendered inside `NavView::Clipboard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardEntryVm {
    pub id: u64,
    pub preview: String,
    pub source_label: String,
    pub from_remote: bool,
    pub time_label: String,
    pub is_safe_url: bool,
}

/// Incoming ReZume continuity handoff card rendered atop `ClipboardSubTab::Clipboard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RezumeItemVm {
    pub index: usize,
    pub handoff_id: String,
    pub title: String,
    pub payload_preview: String,
    pub source_label: String,
    pub time_label: String,
    pub is_safe_url: bool,
}

/// Android bridged notification card rendered inside `ClipboardSubTab::Notifications`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgedNotificationVm {
    pub index: usize,
    pub notification_id: String,
    pub package_name: String,
    pub app_name: String,
    pub source_device: String,
    pub title: String,
    pub body: String,
    pub time_label: String,
    pub is_app_muted: bool,
}

/// Compact TwinDesk-style phone quick controls rendered inside the Connected Device Hero Card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneQuickStateVm {
    pub ringing: bool,
    pub dnd_enabled: bool,
    pub torch_on: bool,
    pub ringer_mode: AetherRingerMode,
    pub storage_label: Option<String>,
    pub call_active: bool,
}

/// Compact Now Playing media info displayed inside the Connected Device Hero Strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlayingVm {
    pub title: String,
    pub artist: String,
    pub is_playing: bool,
}

/// Single row rendered in the unified `NavView::Activity` feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityItemVm {
    pub index: usize,
    pub kind: ActivityKind,
    pub title: String,
    pub subtitle: String,
    pub source_device: String,
    pub time_label: String,
    pub has_copy: bool,
}

/// Single Drop bubble rendered inside `NavView::Drop`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropMessageVm {
    pub index: usize,
    pub sender_device: String,
    pub target_label: Option<String>,
    pub kind: AetherDropKind,
    pub text: String,
    pub file_name: Option<String>,
    pub file_size_label: Option<String>,
    pub time_label: String,
    pub from_self: bool,
    pub is_safe_url: bool,
}

/// Zero-install LAN QR Share card state inside `NavView::Share`.
#[derive(Debug, Clone, Default)]
pub struct QrShareSessionVm {
    pub active: bool,
    pub title: String,
    pub url: String,
    pub qr_code: Option<QrCode>,
    pub status_label: String,
    pub is_file: bool,
}

/// Velox Web zero-install LAN browser portal card state inside `NavView::Share`.
#[derive(Debug, Clone, Default)]
pub struct WebPortalSessionVm {
    pub active: bool,
    pub starting: bool,
    pub base_url: String,
    pub pair_code_display: String,
    pub qr_code: Option<QrCode>,
    pub connected_clients: u32,
    pub status_label: String,
    pub error: Option<String>,
}

/// Single photo tile rendered inside `NavView::Phone` -> `Foto`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhonePhotoTileVm {
    pub photo_id: String,
    pub file_name: String,
    pub album: String,
    pub size_label: String,
    pub thumb_path: Option<PathBuf>,
    pub saved: bool,
}

/// Single SMS message bubble rendered inside `NavView::Phone` -> `Messaggi`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneSmsMessageVm {
    pub id: String,
    pub body: String,
    pub incoming: bool,
    pub time_label: String,
}

/// Single SMS conversation thread rendered inside `NavView::Phone` -> `Messaggi`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneSmsThreadVm {
    pub thread_id: String,
    pub address: String,
    pub display_name: String,
    pub snippet: String,
    pub unread_count: u16,
    pub time_label: String,
    pub messages: Vec<PhoneSmsMessageVm>,
}

/// Single phone contact entry rendered inside `NavView::Phone` -> `Contatti`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneContactVm {
    pub contact_id: String,
    pub display_name: String,
    pub phone_number: String,
}

/// Launchable Android app tile rendered inside `NavView::Phone` -> `App`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneAppTileVm {
    pub package_name: String,
    pub label: String,
}

/// Full view model for `NavView::Phone` (`Foto` | `Messaggi` | `Contatti` | `App`).
#[derive(Debug, Clone, Default)]
pub struct PhoneStageVm {
    pub connected: bool,
    pub device_name: String,
    pub sub_tab: PhoneSubTab,
    pub call_ringing: bool,
    pub caller_label: Option<String>,
    pub vigem_available: bool,
    pub vigem_installing: bool,
    pub gamepad_active: bool,
    pub webcam_active: bool,
    pub link_qr_code: Option<QrCode>,
    pub link_qr_error: Option<String>,
    pub link_access_code: String,
    pub paired_phone_name: Option<String>,
    pub photos: Vec<PhonePhotoTileVm>,
    pub photos_total_count: u32,
    pub photos_permission_missing: bool,
    pub backup_in_progress: bool,
    pub sms_threads: Vec<PhoneSmsThreadVm>,
    pub sms_permission_missing: bool,
    pub selected_thread_id: Option<String>,
    pub sms_composer_text: String,
    pub sms_composer_focused: bool,
    pub contacts: Vec<PhoneContactVm>,
    pub contacts_permission_missing: bool,
    pub apps: Vec<PhoneAppTileVm>,
    pub app_search_query: String,
    pub app_search_focused: bool,
    pub photos_scroll_y: f32,
    pub sms_threads_scroll_y: f32,
    pub sms_messages_scroll_y: f32,
    pub contacts_scroll_y: f32,
    pub apps_scroll_y: f32,
    pub feedback: String,
    pub feedback_is_err: bool,
}

#[derive(Debug, Clone)]
pub struct PendingCloudFriendVm {
    pub index: usize,
    pub from_name: String,
    pub from_tag: String,
    pub security_code: String,
}

#[derive(Debug, Clone)]
pub struct CloudSearchResultVm {
    pub index: usize,
    pub display_name: String,
    pub user_tag: String,
    pub icon: DeviceIconKind,
    pub online: bool,
}

#[derive(Debug, Clone)]
pub struct UniversalConnectCtaVm {
    pub title: String,
    pub subtitle: String,
    pub button_label: String,
}

#[derive(Debug, Clone)]
pub struct GuestInviteVm {
    pub combo_index: usize,
    pub name: String,
    pub access_label: String,
}

#[derive(Debug, Clone)]
pub struct PendingApprovalVm {
    pub request_id: String,
    pub is_friend_request: bool,
    pub from_name: String,
    pub from_tag: String,
    pub security_code: String,
    pub location: String,
    pub already_known: bool,
    pub seconds_left: u32,
}

#[derive(Debug, Clone)]
pub struct DashboardRenderVm {
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub is_maximized: bool,
    pub theme: ThemePalette,
    pub active_view: NavView,
    pub portable_mode: bool,
    pub version_tag: String,
    pub device_name: String,
    pub accepting_connections: bool,
    pub active_client_name: Option<String>,
    pub active_client_names: Vec<String>,
    pub active_session_rtt_ms: Option<u32>,
    pub active_device_battery_pct: Option<u8>,
    pub active_device_charging: bool,
    pub active_device_network_badge: Option<String>,
    pub active_device_icon: DeviceIconKind,
    pub phone_quick_state: Option<PhoneQuickStateVm>,
    pub now_playing: Option<NowPlayingVm>,
    pub drag_hover_card_index: Option<usize>,
    pub unread_drop_count: usize,
    pub search_query: String,
    pub search_focused: bool,
    pub universal_connect_cta: Option<UniversalConnectCtaVm>,
    pub search_tag_cta: Option<String>,
    pub pending_cloud_friends: Vec<PendingCloudFriendVm>,
    pub cloud_search_results: Vec<CloudSearchResultVm>,
    pub cloud_search_loading: bool,
    pub qr_code: Option<QrCode>,
    pub qr_error: Option<String>,
    pub qr_access_code: String,
    pub qr_feedback: String,
    pub qr_feedback_is_err: bool,
    pub qr_share: QrShareSessionVm,
    pub web_portal: WebPortalSessionVm,
    pub phone: PhoneStageVm,
    pub share_scroll_y: f32,
    pub pending_approval: Option<PendingApprovalVm>,
    pub header_update_label: Option<String>,
    pub header_update_clickable: bool,
    pub settings_update_subtitle: String,
    pub settings_update_btn_label: String,
    pub settings_update_btn_primary: bool,
    pub settings_update_btn_disabled: bool,
    pub admin_uac_active: bool,
    pub admin_uac_action_label: String,
    pub cards: Vec<DeviceCardVm>,
    pub guest_invites: Vec<GuestInviteVm>,
    pub grid_scroll_y: f32,
    pub home_feedback: String,
    pub home_feedback_is_err: bool,
    pub activity_filter: ActivityFilter,
    pub activity_query: String,
    pub activity_search_focused: bool,
    pub activity_items: Vec<ActivityItemVm>,
    pub activity_scroll_y: f32,
    pub activity_feedback: String,
    pub activity_feedback_is_err: bool,
    pub clipboard_sub_tab: ClipboardSubTab,
    pub clipboard_entries: Vec<ClipboardEntryVm>,
    pub rezume_items: Vec<RezumeItemVm>,
    pub bridged_notifications: Vec<BridgedNotificationVm>,
    pub clipboard_scroll_y: f32,
    pub notifications_scroll_y: f32,
    pub clipboard_feedback: String,
    pub clipboard_feedback_is_err: bool,
    pub drop_entries: Vec<DropMessageVm>,
    pub drop_input_text: String,
    pub drop_input_focused: bool,
    pub drop_scroll_y: f32,
    pub drop_feedback: String,
    pub drop_feedback_is_err: bool,
    pub show_advanced_settings: bool,
    pub settings_scroll_y: f32,
    pub selected_quality: usize, // 0 = Fluido, 1 = Bilanciato, 2 = Nitido
    pub selected_codec: usize,   // 0 = H.264, 1 = HEVC, 2 = AV1
    pub settings: VeloxSettings,
    pub explorer_context_menu_installed: bool,
    pub settings_feedback: String,
    pub settings_feedback_is_err: bool,
    pub user_tag_display: String,
    pub has_personal_key: bool,
    pub signaling_display: String,
    pub has_github_token: bool,
    pub kvm_target_label: String,
    pub kvm_status_subtitle: String,
    pub relay_display: String,
    pub has_relay_server: bool,
    pub optional_drivers_status: String,
    pub config_dir: PathBuf,
    pub virtual_display_installed: bool,
    pub virtual_display_active: bool,
    pub velox_drive_status: String,
    pub biometric_status_label: String,
    pub biometric_verified: bool,
    pub hovered: Option<DashboardHit>,
    pub pressed: Option<DashboardHit>,
    pub anim: UiAnimSnapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalVmKind {
    RenameDevice,
    ManualConnect,
    PersonalKey,
    InviteFriend,
    AddFriend,
    EditUsername,
    QuickReplyNotification,
}

#[derive(Debug, Clone)]
pub struct ModalRenderVm {
    pub kind: ModalVmKind,
    pub title: String,
    pub subtitle: String,
    pub extra_info: String,
    pub selected_access: usize, // 0 = AskApproval, 1 = Unattended, 2 = ViewOnly
    pub feedback: String,
    pub feedback_is_err: bool,
    pub focused_edit: usize, // 0 = none, 1 = primary, 2 = secondary
    pub hovered: Option<ModalHit>,
    pub pressed: Option<ModalHit>,
}

// ── Settings Row Specs (Single Source of Truth) ───────────────────────────────────────────────

struct SettingOptionSpec {
    label: &'static str,
    weight: f32,
    hit: DashboardHit,
    active: bool,
}

struct SettingRowSpec {
    title: &'static str,
    subtitle: String,
    options: Vec<SettingOptionSpec>,
}

fn split_pill_rects(track: DipRect, weights: &[f32]) -> Vec<DipRect> {
    let pad = 3.0;
    let gap = 2.0;
    let count = weights.len();
    if count == 0 {
        return Vec::new();
    }
    let total_weight: f32 = weights.iter().sum::<f32>().max(0.001);
    let avail_w = (track.w - 2.0 * pad - gap * ((count.saturating_sub(1)) as f32)).max(1.0);
    let mut out = Vec::with_capacity(count);
    let mut x = track.x + pad;
    for (i, &w) in weights.iter().enumerate() {
        let seg_w = if i + 1 == count {
            (track.x + track.w - pad - x).max(1.0)
        } else {
            (avail_w * (w / total_weight)).floor().max(1.0)
        };
        out.push(DipRect::new(x, track.y + pad, seg_w, track.h - 2.0 * pad));
        x += seg_w + gap;
    }
    out
}

fn advanced_video_rows_spec(
    settings: &VeloxSettings,
    selected_codec: usize,
) -> Vec<SettingRowSpec> {
    let fps_sub = if matches!(settings.host_fps, 30 | 60 | 120) {
        tr("Frequenza fotogrammi cattura desktop").to_owned()
    } else {
        pick(
            format!("Attuale: {} fps", settings.host_fps),
            format!("Current: {} fps", settings.host_fps),
        )
    };
    let bitrate_sub = if matches!(
        settings.host_max_bitrate_kbps,
        10_000 | 25_000 | 50_000 | 80_000
    ) {
        tr("Limite massimo di banda video").to_owned()
    } else {
        let mbps = settings.host_max_bitrate_kbps / 1000;
        pick(
            format!("Attuale: {mbps} Mbps"),
            format!("Current: {mbps} Mbps"),
        )
    };
    let fec_on = settings.host_fec_enabled || settings.client_fec_enabled;
    let exclude_sub = match settings.host_audio_exclude_process.as_deref() {
        None => tr("Escludi chat vocale dall'audio del PC").to_owned(),
        Some(p) if p.eq_ignore_ascii_case("discord.exe") => tr("Esclude discord.exe").to_owned(),
        Some(p) if p.eq_ignore_ascii_case("ms-teams.exe") => tr("Esclude ms-teams.exe").to_owned(),
        Some(other) => pick(format!("Esclusa: {other}"), format!("Excluded: {other}")),
    };

    vec![
        SettingRowSpec {
            title: tr("Codec Video"),
            subtitle: tr("Compressione hardware NVENC / MF (AV1 fallback auto)").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: "H.264",
                    weight: 1.0,
                    hit: DashboardHit::CodecSelect(0),
                    active: selected_codec == 0,
                },
                SettingOptionSpec {
                    label: "HEVC",
                    weight: 1.0,
                    hit: DashboardHit::CodecSelect(1),
                    active: selected_codec == 1,
                },
                SettingOptionSpec {
                    label: "AV1",
                    weight: 1.0,
                    hit: DashboardHit::CodecSelect(2),
                    active: selected_codec == 2,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Motore grafico"),
            subtitle: tr("Renderer video PC Zero-Copy VRAM").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: "DirectX 11",
                    weight: 1.0,
                    hit: DashboardHit::SettingClientGraphicsEngine(GraphicsEngine::DirectX11),
                    active: settings.client_graphics_engine == GraphicsEngine::DirectX11,
                },
                SettingOptionSpec {
                    label: "DirectX 12",
                    weight: 1.0,
                    hit: DashboardHit::SettingClientGraphicsEngine(GraphicsEngine::DirectX12),
                    active: settings.client_graphics_engine == GraphicsEngine::DirectX12,
                },
            ],
        },
        SettingRowSpec {
            title: tr("FPS Host"),
            subtitle: fps_sub,
            options: vec![
                SettingOptionSpec {
                    label: "30",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostFps(30),
                    active: settings.host_fps == 30,
                },
                SettingOptionSpec {
                    label: "60",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostFps(60),
                    active: settings.host_fps == 60,
                },
                SettingOptionSpec {
                    label: "120",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostFps(120),
                    active: settings.host_fps == 120,
                },
            ],
        },
        SettingRowSpec {
            title: tr("FPS Target"),
            subtitle: tr("Fluidità richiesta dal viewer (120 FPS = Ultra120)").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: "60 FPS",
                    weight: 1.0,
                    hit: DashboardHit::SettingClientTargetFps(60),
                    active: settings.client_target_fps != 120,
                },
                SettingOptionSpec {
                    label: "120 FPS",
                    weight: 1.0,
                    hit: DashboardHit::SettingClientTargetFps(120),
                    active: settings.client_target_fps == 120,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Nitidezza Testo"),
            subtitle: tr("Sottocampionamento croma per codice / UI (fallback auto)").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: "Standard 4:2:0",
                    weight: 1.0,
                    hit: DashboardHit::SettingClientChromaMode(ChromaMode::Standard420),
                    active: settings.client_chroma_mode == ChromaMode::Standard420,
                },
                SettingOptionSpec {
                    label: tr("4:4:4 Testo"),
                    weight: 1.0,
                    hit: DashboardHit::SettingClientChromaMode(ChromaMode::Sharp444),
                    active: settings.client_chroma_mode == ChromaMode::Sharp444,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Privacy Mode (Schermo Nero PC)"),
            subtitle: tr("Oscura il monitor locale in sessione (Ctrl+Alt+P per uscire)").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: tr("Disattivo"),
                    weight: 1.0,
                    hit: DashboardHit::SettingHostPrivacyModeDefault(false),
                    active: !settings.host_privacy_mode_default,
                },
                SettingOptionSpec {
                    label: tr("Attivo"),
                    weight: 1.0,
                    hit: DashboardHit::SettingHostPrivacyModeDefault(true),
                    active: settings.host_privacy_mode_default,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Bitrate max"),
            subtitle: bitrate_sub,
            options: vec![
                SettingOptionSpec {
                    label: "10M",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostBitrate(10_000),
                    active: settings.host_max_bitrate_kbps == 10_000,
                },
                SettingOptionSpec {
                    label: "25M",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostBitrate(25_000),
                    active: settings.host_max_bitrate_kbps == 25_000,
                },
                SettingOptionSpec {
                    label: "50M",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostBitrate(50_000),
                    active: settings.host_max_bitrate_kbps == 50_000,
                },
                SettingOptionSpec {
                    label: "80M",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostBitrate(80_000),
                    active: settings.host_max_bitrate_kbps == 80_000,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Risoluzione Host"),
            subtitle: tr("Adattamento display durante la sessione").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: tr("Originale"),
                    weight: 1.15,
                    hit: DashboardHit::SettingHostResolution(ResolutionMode::KeepHost),
                    active: settings.host_resolution_mode == ResolutionMode::KeepHost,
                },
                SettingOptionSpec {
                    label: tr("Adatta"),
                    weight: 1.0,
                    hit: DashboardHit::SettingHostResolution(ResolutionMode::MatchClient),
                    active: settings.host_resolution_mode == ResolutionMode::MatchClient,
                },
                SettingOptionSpec {
                    label: "1080p",
                    weight: 0.9,
                    hit: DashboardHit::SettingHostResolution(ResolutionMode::Fixed1080p),
                    active: settings.host_resolution_mode == ResolutionMode::Fixed1080p,
                },
                SettingOptionSpec {
                    label: "1440p",
                    weight: 0.9,
                    hit: DashboardHit::SettingHostResolution(ResolutionMode::Fixed1440p),
                    active: settings.host_resolution_mode == ResolutionMode::Fixed1440p,
                },
            ],
        },
        SettingRowSpec {
            title: "V-Sync",
            subtitle: tr("Sincronizzazione verticale del viewer").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: tr("OFF (Latenza min)"),
                    weight: 1.15,
                    hit: DashboardHit::SettingClientVsync(false),
                    active: !settings.client_vsync,
                },
                SettingOptionSpec {
                    label: "ON (Zero tearing)",
                    weight: 1.0,
                    hit: DashboardHit::SettingClientVsync(true),
                    active: settings.client_vsync,
                },
            ],
        },
        SettingRowSpec {
            title: "FEC Anti-Packet-Loss",
            subtitle: tr("Correzione pacchetti persi (Wi-Fi / 4G)").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingFecEnabled(false),
                    active: !fec_on,
                },
                SettingOptionSpec {
                    label: "ON (Reed-Solomon)",
                    weight: 1.25,
                    hit: DashboardHit::SettingFecEnabled(true),
                    active: fec_on,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Avvia viewer in finestra"),
            subtitle: tr("Modalità apertura alla connessione").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: tr("In finestra"),
                    weight: 1.0,
                    hit: DashboardHit::SettingClientWindowed(true),
                    active: settings.client_windowed_default,
                },
                SettingOptionSpec {
                    label: tr("Schermo intero"),
                    weight: 1.0,
                    hit: DashboardHit::SettingClientWindowed(false),
                    active: !settings.client_windowed_default,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Mostra Stats HUD"),
            subtitle: tr("Telemetria latenza Enc / Dec / Net ms").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: tr("Nascosto"),
                    weight: 1.0,
                    hit: DashboardHit::SettingClientHud(false),
                    active: !settings.client_show_stats_hud,
                },
                SettingOptionSpec {
                    label: tr("Visibile"),
                    weight: 1.0,
                    hit: DashboardHit::SettingClientHud(true),
                    active: settings.client_show_stats_hud,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Mouse relativo"),
            subtitle: tr("Cursore bloccato per giochi FPS / 3D").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: "OFF (Desktop)",
                    weight: 1.0,
                    hit: DashboardHit::SettingClientRelativeMouse(false),
                    active: !settings.client_relative_mouse_default,
                },
                SettingOptionSpec {
                    label: "ON (FPS / 3D)",
                    weight: 1.0,
                    hit: DashboardHit::SettingClientRelativeMouse(true),
                    active: settings.client_relative_mouse_default,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Escludi app audio"),
            subtitle: exclude_sub,
            options: vec![
                SettingOptionSpec {
                    label: tr("Nessuna"),
                    weight: 1.0,
                    hit: DashboardHit::SettingHostAudioExclude(0),
                    active: settings.host_audio_exclude_process.is_none(),
                },
                SettingOptionSpec {
                    label: "Discord",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostAudioExclude(1),
                    active: settings
                        .host_audio_exclude_process
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case("discord.exe")),
                },
                SettingOptionSpec {
                    label: "Teams",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostAudioExclude(2),
                    active: settings
                        .host_audio_exclude_process
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case("ms-teams.exe")),
                },
            ],
        },
        SettingRowSpec {
            title: tr("Accesso pubblico WAN"),
            subtitle: tr("Apre porta router via UPnP (OFF = Stealth)").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: tr("OFF (Sicuro)"),
                    weight: 1.0,
                    hit: DashboardHit::SettingHostAllowPublicWan(false),
                    active: !settings.host_allow_public_wan,
                },
                SettingOptionSpec {
                    label: "ON (UPnP)",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostAllowPublicWan(true),
                    active: settings.host_allow_public_wan,
                },
            ],
        },
        SettingRowSpec {
            title: tr("Directory Globale (Ricerca nel mondo)"),
            subtitle: tr("Trova amici e connettiti ovunque (E2E zero-knowledge)").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: tr("OFF (Solo LAN)"),
                    weight: 1.0,
                    hit: DashboardHit::SettingCloudSignalingEnabled(false),
                    active: !settings.cloud_signaling_enabled,
                },
                SettingOptionSpec {
                    label: tr("ON (Globale)"),
                    weight: 1.0,
                    hit: DashboardHit::SettingCloudSignalingEnabled(true),
                    active: settings.cloud_signaling_enabled,
                },
            ],
        },
    ]
}

// ── Double-Buffered Direct2D + DirectWrite Renderer ───────────────────────────────────────────

struct TextFormats {
    brand: IDWriteTextFormat,
    stage_title: IDWriteTextFormat,
    h1: IDWriteTextFormat,
    h2_center: IDWriteTextFormat,
    title_center: IDWriteTextFormat,
    hero_device_name: IDWriteTextFormat,
    security_code_big: IDWriteTextFormat,
    share_code_mono: IDWriteTextFormat,
    section: IDWriteTextFormat,
    tile_name: IDWriteTextFormat,
    nav_item: IDWriteTextFormat,
    card_title: IDWriteTextFormat,
    setting_label: IDWriteTextFormat,
    body_center_bold: IDWriteTextFormat,
    pill_small: IDWriteTextFormat,
    small: IDWriteTextFormat,
    small_center: IDWriteTextFormat,
    small_center_wrap: IDWriteTextFormat,
    small_right: IDWriteTextFormat,
    small_wrap: IDWriteTextFormat,
    mono_small: IDWriteTextFormat,
    micro_center: IDWriteTextFormat,
}

struct DibDoubleBuffer {
    dc: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl DibDoubleBuffer {
    fn new() -> Self {
        Self {
            dc: HDC::default(),
            bmp: HBITMAP::default(),
            old_bmp: HGDIOBJ::default(),
            bits: std::ptr::null_mut(),
            width: 0,
            height: 0,
        }
    }

    unsafe fn ensure(&mut self, screen_dc: HDC, width: i32, height: i32) -> Option<HDC> {
        if width <= 0 || height <= 0 {
            return None;
        }
        if !self.dc.0.is_null() && self.width == width && self.height == height {
            return Some(self.dc);
        }
        self.release();

        let dc = CreateCompatibleDC(screen_dc);
        if dc.0.is_null() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down 32bpp BGRA for Direct2D BindDC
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
        if bmp.0.is_null() {
            let _ = DeleteDC(dc);
            return None;
        }
        let old_bmp = SelectObject(dc, HGDIOBJ(bmp.0));
        self.dc = dc;
        self.bmp = bmp;
        self.old_bmp = old_bmp;
        self.bits = bits.cast::<u8>();
        self.width = width;
        self.height = height;
        Some(self.dc)
    }

    /// Forces opaque alpha (`0xFF`) across the top `rows` pixel rows of the DIB buffer.
    /// Guarantees that DWM composition over the titlebar band (`0..TITLEBAR_H`) never bleeds
    /// non-client pixels or a 1px transparent top line when using `D2D1_ALPHA_MODE_IGNORE`
    /// with `cyTopHeight = 1` shadow margins (at any DPI 100%..200%+).
    unsafe fn make_rows_opaque(&mut self, rows: i32) {
        if self.bits.is_null() || self.width <= 0 || self.height <= 0 || rows <= 0 {
            return;
        }
        let clamped_rows = rows.min(self.height) as usize;
        let total_bytes = clamped_rows
            .saturating_mul(self.width as usize)
            .saturating_mul(4);
        let slice = std::slice::from_raw_parts_mut(self.bits, total_bytes);
        for px in slice.as_chunks_mut::<4>().0 {
            px[3] = 0xFF;
        }
    }

    unsafe fn release(&mut self) {
        if !self.dc.0.is_null() {
            if !self.old_bmp.0.is_null() {
                SelectObject(self.dc, self.old_bmp);
                self.old_bmp = HGDIOBJ::default();
            }
            if !self.bmp.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.bmp.0));
                self.bmp = HBITMAP::default();
            }
            let _ = DeleteDC(self.dc);
            self.dc = HDC::default();
        }
        self.bits = std::ptr::null_mut();
        self.width = 0;
        self.height = 0;
    }
}

impl Drop for DibDoubleBuffer {
    fn drop(&mut self) {
        unsafe { self.release() };
    }
}

/// Computes the number of physical pixel rows covering the entire frameless titlebar strip
/// (`0..ceil(TITLEBAR_H * dpi / 96.0)`) clamped to `height_px`, so every titlebar pixel is
/// stamped with opaque alpha (`0xFF`) across 100%..200%+ DPI.
#[inline]
pub(crate) fn titlebar_opaque_row_count(dpi: u32, height_px: i32) -> i32 {
    if height_px <= 0 {
        return 0;
    }
    let safe_dpi = dpi.clamp(96, 384) as f32;
    let rows = (TITLEBAR_H * (safe_dpi / 96.0)).ceil() as i32;
    rows.clamp(1, height_px)
}

unsafe fn decode_jpeg_thumb_to_d2d_bitmap(
    rt: &ID2D1DCRenderTarget,
    path: &Path,
) -> Option<ID2D1Bitmap> {
    use std::io::Read as _;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource,
        IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
        WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IStream, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };

    const MAX_THUMB_FILE_BYTES: usize = 64 * 1024;
    const MAX_THUMB_DIM: u32 = 1024;

    if velox_core::file_sync::ensure_no_reparse_in_path_chain(path).is_err() {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > MAX_THUMB_FILE_BYTES as u64 {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take((MAX_THUMB_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() < 4 || bytes.len() > MAX_THUMB_FILE_BYTES {
        return None;
    }

    struct ComStaGuard(bool);
    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }
    let _com = ComStaGuard(CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok());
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
    if w == 0 || h == 0 || w > MAX_THUMB_DIM || h > MAX_THUMB_DIM {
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
    converter.CopyPixels(std::ptr::null(), stride, &mut pixels).ok()?;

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
        Some(pixels.as_ptr().cast::<c_void>()),
        stride,
        &props,
    )
    .ok()
}

pub struct D2dUiRenderer {
    d2d_factory: ID2D1Factory,
    rt: ID2D1DCRenderTarget,
    dashed_stroke: Option<ID2D1StrokeStyle>,
    formats: TextFormats,
    dpi: u32,
    glass_backdrop: bool,
    theme: ThemePalette,
    buf: DibDoubleBuffer,
    photo_bitmaps: HashMap<String, (PathBuf, ID2D1Bitmap)>,
    app_icon_bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
}

impl D2dUiRenderer {
    pub fn new_with_backdrop(dpi: u32, glass_backdrop: bool) -> Result<Self, String> {
        let safe_dpi = dpi.clamp(96, 384);
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory: {e}"))?;

            let rt = create_dc_render_target(&d2d_factory, safe_dpi, glass_backdrop)?;
            let formats = build_text_formats(&dwrite)?;
            let dash_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                dashOffset: 0.0,
            };
            let dashed_stroke = d2d_factory
                .CreateStrokeStyle(&dash_props, Some(&[4.5_f32, 4.5_f32]))
                .ok();

            Ok(Self {
                d2d_factory,
                rt,
                dashed_stroke,
                formats,
                dpi: safe_dpi,
                glass_backdrop,
                theme: ThemePalette::default(),
                buf: DibDoubleBuffer::new(),
                photo_bitmaps: HashMap::new(),
                app_icon_bitmaps: HashMap::new(),
            })
        }
    }

    /// Updates the Direct2D render target DPI in-place on `WM_DPICHANGED` (100%..200%+).
    pub fn update_dpi(&mut self, dpi: u32) {
        let safe_dpi = dpi.clamp(96, 384);
        self.dpi = safe_dpi;
        unsafe {
            self.rt.SetDpi(safe_dpi as f32, safe_dpi as f32);
        }
    }

    /// Updates the active Light/Dark + Glass/Simple theme palette (used by standalone modals).
    pub fn set_theme(&mut self, theme: ThemePalette) {
        self.theme = theme;
    }

    /// Releases all cached Direct2D photo thumbnail bitmaps immediately (called on disconnect/refresh).
    pub fn clear_photo_bitmap_cache(&mut self) {
        self.photo_bitmaps.clear();
        self.app_icon_bitmaps.clear();
    }

    unsafe fn sync_app_icon_bitmaps(&mut self, vm: &DashboardRenderVm) {
        let want_notifs = vm.active_view == NavView::Clipboard
            && vm.clipboard_sub_tab == ClipboardSubTab::Notifications;
        let want_apps = vm.active_view == NavView::Phone
            && vm.phone.connected
            && vm.phone.sub_tab == PhoneSubTab::Apps;
        if (!want_notifs && !want_apps) || vm.config_dir.as_os_str().is_empty() {
            self.app_icon_bitmaps.clear();
            return;
        }
        let Ok(base_rt) = windows::core::Interface::cast::<
            windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
        >(&self.rt) else {
            return;
        };

        let mut needed: Vec<&str> = Vec::new();
        if want_notifs {
            for n in vm.bridged_notifications.iter().take(30) {
                let p = n.package_name.trim();
                if !p.is_empty() {
                    needed.push(p);
                }
            }
        }
        if want_apps {
            for a in vm.phone.apps.iter().take(120) {
                let p = a.package_name.trim();
                if !p.is_empty() {
                    needed.push(p);
                }
            }
        }

        if self.app_icon_bitmaps.len() > 128 {
            self.app_icon_bitmaps.clear();
        }
        for pkg in needed {
            let reload = match self.app_icon_bitmaps.get(pkg) {
                None => true,
                Some(None) => crate::service::has_cached_phone_icon(&vm.config_dir, pkg),
                Some(Some(_)) => false,
            };
            if reload {
                let bmp =
                    crate::phone_hub::load_phone_icon_wic_bitmap(&base_rt, &vm.config_dir, pkg);
                self.app_icon_bitmaps.insert(pkg.to_owned(), bmp);
            }
        }
    }

    unsafe fn sync_photo_bitmaps(&mut self, phone: &PhoneStageVm) {
        if !phone.connected || phone.photos.is_empty() {
            self.photo_bitmaps.clear();
            return;
        }
        // Evict bitmaps for photos no longer in the active page (bounded <= 24 -> zero GPU leak).
        self.photo_bitmaps.retain(|id, (cached_path, _)| {
            phone
                .photos
                .iter()
                .any(|p| p.photo_id == *id && p.thumb_path.as_ref() == Some(cached_path))
        });

        for tile in phone.photos.iter().take(24) {
            let Some(ref path) = tile.thumb_path else {
                continue;
            };
            if self
                .photo_bitmaps
                .get(&tile.photo_id)
                .is_some_and(|(p, _)| p == path)
            {
                continue;
            }
            if let Some(bmp) = decode_jpeg_thumb_to_d2d_bitmap(&self.rt, path) {
                self.photo_bitmaps
                    .insert(tile.photo_id.clone(), (path.clone(), bmp));
            }
        }
    }

    /// Renders the complete Aether Glass Dashboard frame to `screen_dc`.
    pub unsafe fn paint_dashboard(
        &mut self,
        screen_dc: HDC,
        client_rect: RECT,
        vm: &DashboardRenderVm,
    ) -> Option<Vec<HitRegion<DashboardHit>>> {
        let w = client_rect.right - client_rect.left;
        let h = client_rect.bottom - client_rect.top;
        let mem_dc = self.buf.ensure(screen_dc, w, h)?;
        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        for attempt in 0..2 {
            if self.rt.BindDC(mem_dc, &bind_rect).is_err() {
                if attempt == 0 {
                    if let Ok(new_rt) =
                        create_dc_render_target(&self.d2d_factory, self.dpi, self.glass_backdrop)
                    {
                        self.photo_bitmaps.clear();
                        self.app_icon_bitmaps.clear();
                        self.rt = new_rt;
                        continue;
                    }
                }
                return None;
            }
            if vm.phone.connected
                && vm.active_view == NavView::Phone
                && vm.phone.sub_tab == PhoneSubTab::Photos
            {
                self.sync_photo_bitmaps(&vm.phone);
            } else if !vm.phone.connected || vm.active_view != NavView::Phone {
                self.photo_bitmaps.clear();
            }
            self.sync_app_icon_bitmaps(vm);
            let mut hits = Vec::with_capacity(64);
            self.theme = vm.theme;
            self.rt.BeginDraw();
            self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            if self.glass_backdrop && self.theme.is_glass {
                self.rt
                    .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                self.rt.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
            } else {
                self.rt
                    .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
                self.rt.Clear(Some(&self.theme.canvas_opaque));
            }
            self.draw_dashboard_scene(vm, &mut hits);
            if self.rt.EndDraw(None, None).is_ok() {
                if !(self.glass_backdrop && self.theme.is_glass) {
                    let titlebar_rows = titlebar_opaque_row_count(self.dpi, h);
                    self.buf.make_rows_opaque(titlebar_rows);
                }
                let _ = BitBlt(screen_dc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                return Some(hits);
            }
            if let Ok(new_rt) =
                create_dc_render_target(&self.d2d_factory, self.dpi, self.glass_backdrop)
            {
                self.photo_bitmaps.clear();
                self.rt = new_rt;
            } else {
                return None;
            }
        }
        None
    }

    /// Renders a standalone Direct2D modal dialog and returns `Some(hits)` on success.
    pub unsafe fn paint_modal(
        &mut self,
        screen_dc: HDC,
        client_rect: RECT,
        vm: &ModalRenderVm,
    ) -> Option<Vec<HitRegion<ModalHit>>> {
        let w = client_rect.right - client_rect.left;
        let h = client_rect.bottom - client_rect.top;
        let mem_dc = self.buf.ensure(screen_dc, w, h)?;
        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        for attempt in 0..2 {
            if self.rt.BindDC(mem_dc, &bind_rect).is_err() {
                if attempt == 0 {
                    if let Ok(new_rt) =
                        create_dc_render_target(&self.d2d_factory, self.dpi, self.glass_backdrop)
                    {
                        self.rt = new_rt;
                        continue;
                    }
                }
                return None;
            }
            let mut hits = Vec::with_capacity(14);
            self.rt.BeginDraw();
            self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            if self.glass_backdrop && self.theme.is_glass {
                self.rt
                    .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                self.rt.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));
            } else {
                self.rt
                    .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
                self.rt.Clear(Some(&self.theme.canvas_opaque));
            }
            self.draw_modal_scene(vm, &mut hits);
            if self.rt.EndDraw(None, None).is_ok() {
                if !(self.glass_backdrop && self.theme.is_glass) {
                    self.buf.make_rows_opaque(1);
                }
                let _ = BitBlt(screen_dc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                return Some(hits);
            }
            if let Ok(new_rt) =
                create_dc_render_target(&self.d2d_factory, self.dpi, self.glass_backdrop)
            {
                self.rt = new_rt;
            } else {
                return None;
            }
        }
        None
    }

    // ── Shared Continuous Aether Glass Background ─────────────────────────────────────────────

    unsafe fn draw_aether_canvas(&self, w: f32, h: f32) {
        let full = DipRect::new(0.0, 0.0, w, h);
        let base = if self.glass_backdrop && self.theme.is_glass {
            self.theme.canvas_glass
        } else {
            self.theme.canvas_opaque
        };
        if let Ok(bg) = solid(&self.rt, base) {
            self.rt.FillRectangle(&full.to_d2d(), &bg);
        }
        // Soft radial blooms ONLY in Glass style (Simple style is crisp flat fill).
        if self.theme.is_glass {
            self.fill_radial_glow(
                w * 0.08,
                h * 0.06,
                w * 0.62,
                h * 0.66,
                self.theme.bloom_primary_inner,
                self.theme.bloom_primary_outer,
            );
            self.fill_radial_glow(
                w * 0.92,
                h * 0.94,
                w * 0.60,
                h * 0.64,
                self.theme.bloom_secondary_inner,
                self.theme.bloom_secondary_outer,
            );
        }
    }

    // ── Main Dashboard Composition ────────────────────────────────────────────────────────────

    unsafe fn draw_dashboard_scene(
        &self,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let w = vm.canvas_w.max(DASHBOARD_MIN_W as f32);
        let h = vm.canvas_h.max(DASHBOARD_MIN_H as f32);

        // 1. Continuous Aether Glass / Simple canvas across entire window
        self.draw_aether_canvas(w, h);

        // 2. Left Adaptive Sidebar (`224 DIP`) + hairline vertical divider
        self.draw_sidebar(vm, h, hits);

        // 3. Right Main Stage (`x: 224..w`, `28 DIP` padding)
        match vm.active_view {
            NavView::Home => self.draw_home_stage(vm, w, h, hits),
            NavView::Activity => self.draw_activity_stage(vm, w, h, hits),
            NavView::Phone => self.draw_phone_stage(vm, w, h, hits),
            NavView::Clipboard => self.draw_clipboard_stage(vm, w, h, hits),
            NavView::Drop => self.draw_drop_stage(vm, w, h, hits),
            NavView::Share => self.draw_share_stage(vm, w, h, hits),
            NavView::Settings => self.draw_settings_stage(vm, w, h, hits),
        }

        // 4. Custom Frameless Window Controls (`—`, `□`, `×`, top-right `y: 0..36`)
        self.draw_window_controls(vm, w, hits);

        // 5. Centered In-App Approval Modal on top of any view
        if let Some(ref approval) = vm.pending_approval {
            self.draw_pending_approval_modal(approval, vm, w, h, hits);
        }
    }

    // ── Custom Frameless Window Controls (`—`, `□`, `×`) ──────────────────────────────────────

    unsafe fn draw_window_controls(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let (min_rc, max_rc, close_rc) = window_control_buttons(canvas_w);
        let t = &self.theme;

        // Minimize `—`
        let min_hov = vm.hovered == Some(DashboardHit::WindowMinimize);
        let min_prs = vm.pressed == Some(DashboardHit::WindowMinimize);
        if min_hov || min_prs {
            let bg = if min_prs { t.tile_press } else { t.tile_hover };
            if let Ok(b) = solid(&self.rt, bg) {
                self.rt.FillRectangle(&min_rc.to_d2d(), &b);
            }
        }
        let min_fg = if min_hov { t.text_primary } else { t.text_secondary };
        if let Ok(b) = solid(&self.rt, min_fg) {
            let cx = min_rc.x + min_rc.w * 0.5;
            let cy = min_rc.y + min_rc.h * 0.5;
            self.rt.DrawLine(
                D2D_POINT_2F { x: cx - 5.0, y: cy },
                D2D_POINT_2F { x: cx + 5.0, y: cy },
                &b,
                1.2,
                None,
            );
        }
        hits.push(HitRegion {
            rect: min_rc,
            hit: DashboardHit::WindowMinimize,
        });

        // Maximize / Restore `□`
        let max_hov = vm.hovered == Some(DashboardHit::WindowMaximizeRestore);
        let max_prs = vm.pressed == Some(DashboardHit::WindowMaximizeRestore);
        if max_hov || max_prs {
            let bg = if max_prs { t.tile_press } else { t.tile_hover };
            if let Ok(b) = solid(&self.rt, bg) {
                self.rt.FillRectangle(&max_rc.to_d2d(), &b);
            }
        }
        let max_fg = if max_hov { t.text_primary } else { t.text_secondary };
        if let Ok(b) = solid(&self.rt, max_fg) {
            let cx = max_rc.x + max_rc.w * 0.5;
            let cy = max_rc.y + max_rc.h * 0.5;
            if vm.is_maximized {
                let front = DipRect::new(cx - 4.5, cy - 2.5, 7.5, 7.5);
                self.rt
                    .DrawRoundedRectangle(&front.rounded(1.2), &b, 1.15, None);
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx - 2.5,
                        y: cy - 4.5,
                    },
                    D2D_POINT_2F {
                        x: cx + 5.0,
                        y: cy - 4.5,
                    },
                    &b,
                    1.15,
                    None,
                );
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: cx + 5.0,
                        y: cy - 4.5,
                    },
                    D2D_POINT_2F {
                        x: cx + 5.0,
                        y: cy + 3.0,
                    },
                    &b,
                    1.15,
                    None,
                );
            } else {
                let sq = DipRect::new(cx - 4.8, cy - 4.8, 9.6, 9.6);
                self.rt
                    .DrawRoundedRectangle(&sq.rounded(1.4), &b, 1.2, None);
            }
        }
        hits.push(HitRegion {
            rect: max_rc,
            hit: DashboardHit::WindowMaximizeRestore,
        });

        // Close `×` (authentic Windows 11 `#C42B1C` red hover)
        let cls_hov = vm.hovered == Some(DashboardHit::WindowClose);
        let cls_prs = vm.pressed == Some(DashboardHit::WindowClose);
        if cls_hov || cls_prs {
            let bg = if cls_prs {
                C_WIN11_CLOSE_PRESS
            } else {
                C_WIN11_CLOSE_HOVER
            };
            if let Ok(b) = solid(&self.rt, bg) {
                self.rt.FillRectangle(&close_rc.to_d2d(), &b);
            }
        }
        let cls_fg = if cls_hov || cls_prs {
            C_WHITE
        } else {
            t.text_secondary
        };
        if let Ok(b) = solid(&self.rt, cls_fg) {
            let cx = close_rc.x + close_rc.w * 0.5;
            let cy = close_rc.y + close_rc.h * 0.5;
            let d = 4.6;
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: cx - d,
                    y: cy - d,
                },
                D2D_POINT_2F {
                    x: cx + d,
                    y: cy + d,
                },
                &b,
                1.25,
                None,
            );
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + d,
                    y: cy - d,
                },
                D2D_POINT_2F {
                    x: cx - d,
                    y: cy + d,
                },
                &b,
                1.25,
                None,
            );
        }
        hits.push(HitRegion {
            rect: close_rc,
            hit: DashboardHit::WindowClose,
        });
    }

    // ── Adaptive Navigation Sidebar (`224 DIP`) ───────────────────────────────────────────────

    unsafe fn draw_sidebar(
        &self,
        vm: &DashboardRenderVm,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let has_update = vm.header_update_label.is_some();
        let lay = compute_sidebar_layout(canvas_h, has_update);

        // Subtle vertical divider on the right edge
        if let Ok(hb) = solid(rt, t.hairline) {
            rt.DrawLine(
                D2D_POINT_2F {
                    x: SIDEBAR_W - 0.5,
                    y: 0.0,
                },
                D2D_POINT_2F {
                    x: SIDEBAR_W - 0.5,
                    y: canvas_h,
                },
                &hb,
                1.0,
                None,
            );
        }

        // 1. Sidebar Header: `32×32` rounded Velox icon + `Velox` 18pt Bold
        if t.is_glass {
            self.fill_radial_glow(
                lay.icon.x + 16.0,
                lay.icon.y + 16.0,
                26.0,
                22.0,
                t.bloom_primary_inner,
                t.bloom_primary_outer,
            );
        }
        if let Ok(grad) = linear_gradient(rt, lay.icon, t.accent_vivid, C_INDIGO) {
            rt.FillRoundedRectangle(&lay.icon.rounded(9.0), &grad);
        }
        self.draw_top_rim(lay.icon, 9.0, 0.36);
        if let Ok(sheen) = solid(rt, rgba(0xFF, 0xFF, 0xFF, 0.20)) {
            rt.DrawRoundedRectangle(&lay.icon.rounded(9.0), &sheen, 0.9, None);
        }
        self.draw_velox_v_emblem_32(lay.icon.x, lay.icon.y);

        self.draw_text("Velox", &self.formats.brand, lay.brand_title, t.text_primary);
        if vm.portable_mode {
            let p_rc = lay.portable_pill;
            self.fill_and_stroke_rrect(p_rc, p_rc.h * 0.5, t.accent_bg, t.accent_border, 1.0);
            self.draw_text("PORTABLE", &self.formats.pill_small, p_rc, t.accent);
        }

        // Compact status toggle pill beneath title: `Online` / `Invisibile`
        let st_hov = vm.hovered == Some(DashboardHit::ToggleAcceptingConnections);
        let st_prs = vm.pressed == Some(DashboardHit::ToggleAcceptingConnections);
        let ready_t = vm.anim.toggle_ready_t.clamp(0.0, 1.0);
        let pill_bg = lerp_color(
            if st_prs {
                t.tile_press
            } else if st_hov {
                t.tile_hover
            } else {
                t.tile_rest
            },
            if st_prs {
                rgba(0x32, 0xD7, 0x4B, 0.16)
            } else if st_hov {
                rgba(0x32, 0xD7, 0x4B, 0.22)
            } else {
                t.green_bg
            },
            ready_t,
        );
        let pill_border = lerp_color(
            if st_hov {
                t.tile_border_hover
            } else {
                t.tile_border
            },
            if st_hov {
                rgba(0x32, 0xD7, 0x4B, 0.55)
            } else {
                t.green_border
            },
            ready_t,
        );
        self.fill_and_stroke_rrect(lay.status_pill, 14.0, pill_bg, pill_border, 1.0);
        self.draw_top_rim(lay.status_pill, 14.0, if st_hov { 0.14 } else { 0.08 });
        let dot_x = lay.status_pill.x + 14.0;
        let dot_y = lay.status_pill.y + lay.status_pill.h * 0.5;
        if ready_t > 0.35 {
            self.draw_glow_dot(dot_x, dot_y, 3.5, C_GREEN);
        } else if let Ok(b) = solid(rt, t.text_muted) {
            rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: dot_x, y: dot_y },
                    radiusX: 3.3,
                    radiusY: 3.3,
                },
                &b,
                1.4,
                None,
            );
        }
        let status_label = if vm.accepting_connections {
            "Online"
        } else {
            tr("Invisibile")
        };
        let status_fg = lerp_color(t.text_secondary, t.green_text, ready_t);
        self.draw_text(
            status_label,
            &self.formats.setting_label,
            DipRect::new(
                lay.status_pill.x + 25.0,
                lay.status_pill.y,
                lay.status_pill.w - 62.0,
                lay.status_pill.h,
            ),
            status_fg,
        );
        let mini_sw = DipRect::new(
            lay.status_pill.x + lay.status_pill.w - 35.0,
            lay.status_pill.y + (lay.status_pill.h - 15.0) * 0.5,
            27.0,
            15.0,
        );
        let sw_track = lerp_color(
            if t.is_light {
                rgba(0x11, 0x13, 0x18, 0.20)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.16)
            },
            C_GREEN,
            ready_t,
        );
        self.fill_rrect(mini_sw, 7.5, sw_track);
        let knob_cx = lerp_f32(mini_sw.x + 7.5, mini_sw.x + mini_sw.w - 7.5, ready_t);
        if let Ok(kb) = solid(rt, C_WHITE) {
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: knob_cx,
                        y: mini_sw.y + mini_sw.h * 0.5,
                    },
                    radiusX: 5.6,
                    radiusY: 5.6,
                },
                &kb,
            );
        }
        hits.push(HitRegion {
            rect: lay.status_pill,
            hit: DashboardHit::ToggleAcceptingConnections,
        });

        // 1b. Active Device Pill below status pill (`Pixel 9 · 12 ms · 82% ⚡` or `Tutti i dispositivi`)
        let dev_rc = lay.active_device_pill;
        let dev_hov = vm.hovered == Some(DashboardHit::SidebarActiveDevice);
        let dev_prs = vm.pressed == Some(DashboardHit::SidebarActiveDevice);
        let dev_connected = vm.active_client_name.is_some();
        let dev_bg = if dev_prs {
            t.tile_press
        } else if dev_hov {
            t.tile_hover
        } else if dev_connected {
            t.accent_bg
        } else {
            t.tile_rest
        };
        let dev_border = if dev_connected {
            t.accent_border
        } else if dev_hov {
            t.tile_border_hover
        } else {
            t.tile_border
        };
        self.fill_and_stroke_rrect(dev_rc, 11.0, dev_bg, dev_border, 1.0);
        self.draw_top_rim(dev_rc, 11.0, if dev_hov { 0.14 } else { 0.08 });
        let d_dot_x = dev_rc.x + 13.0;
        let d_dot_y = dev_rc.y + dev_rc.h * 0.5;
        if dev_connected {
            self.draw_glow_dot(d_dot_x, d_dot_y, 3.4, C_GREEN);
        } else if let Ok(b) = solid(rt, t.accent) {
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: d_dot_x, y: d_dot_y },
                    radiusX: 3.2,
                    radiusY: 3.2,
                },
                &b,
            );
        }
        let active_dev_label = if let Some(ref name) = vm.active_client_name {
            let mut parts = vec![name.clone()];
            if let Some(ms) = vm.active_session_rtt_ms {
                parts.push(format!("{ms} ms"));
            }
            if let Some(pct) = vm.active_device_battery_pct {
                if vm.active_device_charging {
                    parts.push(format!("{pct}% ⚡"));
                } else {
                    parts.push(format!("{pct}%"));
                }
            }
            parts.join(" · ")
        } else {
            tr("Tutti i dispositivi").to_owned()
        };
        self.draw_text(
            &active_dev_label,
            &self.formats.small,
            DipRect::new(dev_rc.x + 24.0, dev_rc.y, dev_rc.w - 32.0, dev_rc.h),
            if dev_connected {
                t.text_primary
            } else {
                t.text_secondary
            },
        );
        hits.push(HitRegion {
            rect: dev_rc,
            hit: DashboardHit::SidebarActiveDevice,
        });

        // Subtle horizontal hairline separating header from navigation
        if let Ok(hb) = solid(rt, t.hairline) {
            rt.DrawLine(
                D2D_POINT_2F {
                    x: SIDEBAR_PAD_X,
                    y: lay.nav_divider_y,
                },
                D2D_POINT_2F {
                    x: SIDEBAR_W - SIDEBAR_PAD_X,
                    y: lay.nav_divider_y,
                },
                &hb,
                1.0,
                None,
            );
        }

        // 2. 7 Modular Navigation Pills in 3 TwinDesk-style visual groups with 1px hairlines
        if let Ok(hb) = solid(rt, t.hairline) {
            for div_y in lay.group_dividers_y {
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: SIDEBAR_PAD_X + 6.0,
                        y: div_y,
                    },
                    D2D_POINT_2F {
                        x: SIDEBAR_W - SIDEBAR_PAD_X - 6.0,
                        y: div_y,
                    },
                    &hb,
                    1.0,
                    None,
                );
            }
        }
        let any_device_online =
            vm.active_client_name.is_some() || vm.cards.iter().any(|c| c.online);
        let unread_sms_total: usize = vm
            .phone
            .sms_threads
            .iter()
            .map(|th| usize::from(th.unread_count))
            .sum();
        for (spec, nav_rc) in SIDEBAR_NAV_ITEMS.iter().zip(lay.nav_items.iter()) {
            let hit = match spec.view {
                NavView::Clipboard => DashboardHit::NavClipboard,
                other => DashboardHit::NavSelect(other),
            };
            let active = vm.active_view == spec.view;
            let hov = vm.hovered == Some(hit);
            let prs = vm.pressed == Some(hit);
            let r = nav_rc.h * 0.5;

            if active {
                self.fill_and_stroke_rrect(
                    *nav_rc,
                    r,
                    t.tile_selected,
                    t.tile_selected_border,
                    1.0,
                );
                self.draw_top_rim(*nav_rc, r, 0.16);
            } else if hov || prs {
                self.fill_rrect(
                    *nav_rc,
                    r,
                    if prs { t.tile_press } else { t.tile_hover },
                );
            }

            // TwinDesk-style `22 × 22` colorful soft icon tile with `0.5px` inner specular rim
            let (badge_tint_rgb, badge_fg) = match spec.view {
                NavView::Home => ((0x0Au8, 0x84u8, 0xFFu8), t.accent),
                NavView::Activity => ((0x5E, 0x5C, 0xE6), rgb(0x81, 0x8C, 0xF8)),
                NavView::Phone => ((0x06, 0xB6, 0xD4), rgb(0x22, 0xD3, 0xEE)),
                NavView::Clipboard => ((0x10, 0xB9, 0x81), rgb(0x34, 0xD3, 0x99)),
                NavView::Drop => ((0x8B, 0x5C, 0xF6), rgb(0xA7, 0x8B, 0xFA)),
                NavView::Share => ((0xF5, 0x9E, 0x0B), rgb(0xFB, 0xBF, 0x24)),
                NavView::Settings => ((0xF4, 0x3F, 0x5E), rgb(0xFB, 0x71, 0x85)),
            };
            let badge_rc =
                DipRect::new(nav_rc.x + 8.0, nav_rc.y + (nav_rc.h - 22.0) * 0.5, 22.0, 22.0);
            let badge_alpha = if active {
                0.24
            } else if t.is_light {
                0.15
            } else {
                0.14
            };
            self.fill_rrect(
                badge_rc,
                7.0,
                rgba(badge_tint_rgb.0, badge_tint_rgb.1, badge_tint_rgb.2, badge_alpha),
            );
            let rim_col = if t.is_light {
                rgba(0xFF, 0xFF, 0xFF, 0.45)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.16)
            };
            if let Ok(rb) = solid(rt, rim_col) {
                let inner_rc = DipRect::new(
                    badge_rc.x + 0.5,
                    badge_rc.y + 0.5,
                    badge_rc.w - 1.0,
                    badge_rc.h - 1.0,
                );
                rt.DrawRoundedRectangle(&inner_rc.rounded(6.5), &rb, 0.5, None);
            }

            let icon_color = if t.is_light {
                let (ir, ig, ib) = sidebar_nav_icon_rgb_light(spec.view);
                rgb(ir, ig, ib)
            } else {
                badge_fg
            };
            let icon_cx = badge_rc.x + badge_rc.w * 0.5;
            let icon_cy = badge_rc.y + badge_rc.h * 0.5;
            match spec.view {
                NavView::Home => self.draw_icon_overview(icon_cx, icon_cy, icon_color),
                NavView::Activity => self.draw_nav_activity_icon(icon_cx, icon_cy, icon_color),
                NavView::Phone => self.draw_nav_phone_icon(icon_cx, icon_cy, icon_color),
                NavView::Clipboard => self.draw_nav_clipboard_icon(icon_cx, icon_cy, icon_color),
                NavView::Drop => self.draw_nav_drop_icon(icon_cx, icon_cy, icon_color),
                NavView::Share => self.draw_icon_qr(icon_cx - 6.5, icon_cy - 6.5, icon_color),
                NavView::Settings => self.draw_icon_gear(icon_cx, icon_cy, icon_color),
            }

            // Right-side live status dot or unread badge
            let status_dot: Option<(f32, f32, D2D1_COLOR_F)> = match spec.view {
                NavView::Home if any_device_online => {
                    Some((nav_rc.x + nav_rc.w - 15.0, nav_rc.y + nav_rc.h * 0.5, C_GREEN))
                }
                NavView::Phone if unread_sms_total > 0 => {
                    Some((nav_rc.x + nav_rc.w - 15.0, nav_rc.y + nav_rc.h * 0.5, t.accent_vivid))
                }
                NavView::Phone if vm.phone.connected => {
                    Some((nav_rc.x + nav_rc.w - 15.0, nav_rc.y + nav_rc.h * 0.5, C_GREEN))
                }
                NavView::Clipboard => {
                    compute_sidebar_clipboard_badge_dot(*nav_rc, vm.bridged_notifications.len())
                        .map(|(cx, cy)| (cx, cy, t.accent_vivid))
                }
                NavView::Drop if vm.unread_drop_count > 0 => {
                    Some((nav_rc.x + nav_rc.w - 15.0, nav_rc.y + nav_rc.h * 0.5, t.accent_vivid))
                }
                NavView::Share if vm.qr_share.active || vm.web_portal.active => {
                    Some((nav_rc.x + nav_rc.w - 15.0, nav_rc.y + nav_rc.h * 0.5, C_GREEN))
                }
                _ => None,
            };
            let label_w = if status_dot.is_some() {
                (nav_rc.w - 60.0).max(64.0)
            } else {
                nav_rc.w - 46.0
            };
            let text_color = if active || hov {
                t.text_primary
            } else {
                t.nav_inactive_text
            };
            self.draw_text(
                tr(spec.label_it),
                &self.formats.nav_item,
                DipRect::new(nav_rc.x + 37.0, nav_rc.y, label_w, nav_rc.h),
                text_color,
            );
            if let Some((dot_cx, dot_cy, dot_color)) = status_dot {
                self.draw_glow_dot(dot_cx, dot_cy, 3.6, dot_color);
            }

            hits.push(HitRegion {
                rect: *nav_rc,
                hit,
            });
        }

        // 3. Optional Compact Update Pill above footer (only when update available)
        if let (Some(upd_rc), Some(ref upd_label)) = (lay.update_badge, &vm.header_update_label) {
            let ur = upd_rc.h * 0.5;
            if vm.header_update_clickable {
                let hov = vm.hovered == Some(DashboardHit::CheckOrApplyUpdate);
                let prs = vm.pressed == Some(DashboardHit::CheckOrApplyUpdate);
                self.draw_accent_pill_button(upd_rc, upd_label, hov, prs, ur);
                hits.push(HitRegion {
                    rect: upd_rc,
                    hit: DashboardHit::CheckOrApplyUpdate,
                });
            } else {
                self.fill_and_stroke_rrect(upd_rc, ur, t.accent_bg, t.accent_border, 1.0);
                self.draw_text(upd_label, &self.formats.pill_small, upd_rc, t.accent);
            }
        }

        // 4. Subtle Sidebar Footer (`<PC Name> · v0.25.0`)
        let footer_txt = format!("{} · {}", vm.device_name, vm.version_tag);
        self.draw_text(
            &footer_txt,
            &self.formats.small,
            DipRect::new(
                lay.footer_rect.x + 4.0,
                lay.footer_rect.y,
                lay.footer_rect.w - 8.0,
                lay.footer_rect.h,
            ),
            t.text_muted,
        );
    }

    // ── Main Stage: `NavView::Home` (`I miei dispositivi` — Griglia stile Parsec) ─────────────

    unsafe fn draw_home_stage(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let (sx, sw) = stage_content_bounds(canvas_w);

        // 1. Clean Stage Header (`y: 38..90`): Title `I miei dispositivi` + concise live count
        self.draw_text(
            tr("I miei dispositivi"),
            &self.formats.stage_title,
            DipRect::new(sx, STAGE_HEADER_TOP, sw - 140.0, 34.0),
            t.text_primary,
        );

        let total_count = vm.cards.len();
        let online_count = vm.cards.iter().filter(|c| c.online).count();
        let subtitle = if total_count == 0 {
            tr("Aggiungi un PC o un telefono per iniziare").to_owned()
        } else {
            let total_it = if total_count == 1 {
                "1 dispositivo".to_owned()
            } else {
                format!("{total_count} dispositivi")
            };
            let total_en = if total_count == 1 {
                "1 device".to_owned()
            } else {
                format!("{total_count} devices")
            };
            if online_count == 0 {
                pick(
                    format!("{total_it} · nessuno online al momento"),
                    format!("{total_en} · none online right now"),
                )
            } else {
                pick(
                    format!("{online_count} online · {total_it}"),
                    format!("{online_count} online · {total_en}"),
                )
            }
        };
        self.draw_text(
            &subtitle,
            &self.formats.small,
            DipRect::new(sx, STAGE_HEADER_TOP + 34.0, sw - 140.0, 20.0),
            t.text_secondary,
        );

        // 2. Protagonist Full-Width Search Pill (`y: 98..142`, `h: 44 DIP`, `radius: 22`)
        let search_rc = search_box_rect(canvas_w);
        let has_opaque_edit = vm.search_focused || !vm.search_query.is_empty();
        self.draw_search_pill(search_rc, vm.search_focused, has_opaque_edit);
        self.draw_icon_search(
            search_rc.x + 21.0,
            search_rc.y + search_rc.h * 0.5,
            if vm.search_focused {
                t.accent
            } else {
                t.text_secondary
            },
        );
        if vm.search_query.is_empty() && !vm.search_focused {
            self.draw_text(
                tr("Cerca un PC o un amico per nome..."),
                &self.formats.small,
                DipRect::new(
                    search_rc.x + 40.0,
                    search_rc.y,
                    search_rc.w - 104.0,
                    search_rc.h,
                ),
                t.text_muted,
            );
            let keycap = DipRect::new(
                search_rc.x + search_rc.w - 58.0,
                search_rc.y + (search_rc.h - 24.0) * 0.5,
                46.0,
                24.0,
            );
            self.fill_and_stroke_rrect(keycap, 12.0, t.tile_rest, t.tile_border, 0.9);
            self.draw_text(
                "Ctrl+K",
                &self.formats.micro_center,
                keycap,
                t.text_secondary,
            );
        }
        hits.push(HitRegion {
            rect: search_rc,
            hit: DashboardHit::FocusSearch,
        });

        if !vm.search_query.is_empty() {
            let clr_rc = search_clear_rect(canvas_w);
            let clr_hov = vm.hovered == Some(DashboardHit::ClearSearch);
            self.fill_rrect(
                clr_rc,
                clr_rc.h * 0.5,
                if clr_hov { t.tile_hover } else { t.tile_rest },
            );
            self.draw_icon_close(
                clr_rc.x + clr_rc.w * 0.5,
                clr_rc.y + clr_rc.h * 0.5,
                if clr_hov {
                    t.text_primary
                } else {
                    t.text_secondary
                },
            );
            hits.push(HitRegion {
                rect: clr_rc,
                hit: DashboardHit::ClearSearch,
            });
        }

        // Circular Refresh Pill (`44 × 44`, `radius: 22`)
        let ref_rc = search_refresh_rect(canvas_w);
        let ref_hov = vm.hovered == Some(DashboardHit::RefreshPeers);
        let ref_prs = vm.pressed == Some(DashboardHit::RefreshPeers);
        self.fill_and_stroke_rrect(
            ref_rc,
            ref_rc.h * 0.5,
            if ref_prs {
                t.tile_press
            } else if ref_hov {
                t.tile_hover
            } else {
                t.card_fill
            },
            if ref_hov {
                t.tile_border_hover
            } else {
                t.card_border
            },
            1.0,
        );
        self.draw_top_rim(ref_rc, ref_rc.h * 0.5, if ref_hov { 0.14 } else { 0.09 });
        self.draw_icon_refresh(
            ref_rc.x + ref_rc.w * 0.5,
            ref_rc.y + ref_rc.h * 0.5,
            if ref_hov { t.accent } else { t.text_secondary },
        );
        hits.push(HitRegion {
            rect: ref_rc,
            hit: DashboardHit::RefreshPeers,
        });

        // 3. Scrollable Parsec-Style Device Grid Viewport (`y: 158..canvas_h - 28`)
        let vp = home_stage_viewport(canvas_w, canvas_h);
        let has_active_session = vm.active_client_name.is_some();
        let has_phone_controls = vm.phone_quick_state.is_some();
        let has_now_playing = vm.now_playing.is_some();
        let has_universal = vm.universal_connect_cta.is_some();
        let has_pending = !vm.pending_cloud_friends.is_empty();
        let has_cloud_results = !vm.cloud_search_results.is_empty();
        let has_tag_cta = vm.search_tag_cta.is_some();
        let has_search_empty_notice = !vm.search_query.trim().is_empty()
            && vm.cards.is_empty()
            && !has_universal
            && !has_cloud_results
            && !vm.cloud_search_loading
            && !has_tag_cta;

        let max_scroll = compute_home_max_scroll(HomeScrollMetrics {
            canvas_w,
            canvas_h,
            has_active_session,
            has_phone_controls,
            has_now_playing,
            has_universal_cta: has_universal,
            pending_friend_count: vm.pending_cloud_friends.len(),
            cloud_search_count: vm.cloud_search_results.len(),
            cloud_search_loading: vm.cloud_search_loading,
            has_tag_cta,
            card_count: vm.cards.len(),
            has_search_empty_notice,
        });
        let clamped_scroll = vm.grid_scroll_y.clamp(0.0, max_scroll);

        let view_slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;
        rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let mut cursor_y = vp.y - clamped_scroll + view_slide_y;

        // 3a. Connected Device Hero Strip (TwinDesk-inspired + optional Phone Quick Controls & Now Playing bar)
        if let Some(ref active_name) = vm.active_client_name {
            let hero_h = compute_active_hero_height(has_phone_controls, has_now_playing);
            let bar_rc = DipRect::new(vp.x, cursor_y, vp.w, hero_h);
            if bar_rc.y + bar_rc.h >= vp.y - 2.0 && bar_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_active_session_banner(bar_rc, active_name, vm, hits, vp);
            }
            cursor_y += hero_h + HOME_ACTIVE_BAR_GAP;
        }

        // 3b. Universal Link / 8-Char Access Code Banner
        if let Some(ref cta) = vm.universal_connect_cta {
            let banner_rc = DipRect::new(vp.x, cursor_y, vp.w, TAG_CTA_BANNER_H);
            if banner_rc.y + banner_rc.h >= vp.y - 2.0 && banner_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_universal_connect_banner(banner_rc, cta, vm, hits, vp);
            }
            cursor_y += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
        }

        // 3c. Persistent Incoming Friend Requests
        if has_pending {
            let hdr_rc = DipRect::new(vp.x + 2.0, cursor_y, vp.w - 4.0, SECTION_HEADER_H);
            if hdr_rc.y + hdr_rc.h >= vp.y - 2.0 && hdr_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_glow_dot(hdr_rc.x + 6.0, hdr_rc.y + 10.0, 3.8, t.amber_vivid);
                let hdr_txt = pick(
                    format!(
                        "RICHIESTE DI AMICIZIA IN ATTESA ({})",
                        vm.pending_cloud_friends.len()
                    ),
                    format!(
                        "PENDING FRIEND REQUESTS ({})",
                        vm.pending_cloud_friends.len()
                    ),
                );
                self.draw_text(
                    &hdr_txt,
                    &self.formats.section,
                    DipRect::new(hdr_rc.x + 18.0, hdr_rc.y, hdr_rc.w - 18.0, SECTION_HEADER_H),
                    t.amber_text,
                );
            }
            cursor_y += SECTION_HEADER_H;

            for (i, req) in vm.pending_cloud_friends.iter().enumerate() {
                let row_rc = DipRect::new(vp.x, cursor_y, vp.w, PENDING_FRIEND_CARD_H);
                if row_rc.y + row_rc.h >= vp.y - 2.0 && row_rc.y <= vp.y + vp.h + 2.0 {
                    self.draw_pending_cloud_friend_card(row_rc, req, vm, hits, vp);
                }
                cursor_y += PENDING_FRIEND_CARD_H;
                if i + 1 < vm.pending_cloud_friends.len() {
                    cursor_y += PENDING_FRIEND_CARD_GAP;
                }
            }
            cursor_y += TAG_CTA_BANNER_GAP;
        }

        // 3d. Worldwide Search Results (`Trovati nel mondo`)
        if has_cloud_results {
            let hdr_rc = DipRect::new(vp.x + 2.0, cursor_y, vp.w - 4.0, SECTION_HEADER_H);
            if hdr_rc.y + hdr_rc.h >= vp.y - 2.0 && hdr_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_text(
                    tr("TROVATI NEL MONDO"),
                    &self.formats.section,
                    hdr_rc,
                    t.accent,
                );
            }
            cursor_y += SECTION_HEADER_H;

            for (i, peer) in vm.cloud_search_results.iter().enumerate() {
                let row_rc = DipRect::new(vp.x, cursor_y, vp.w, CLOUD_RESULT_ROW_H);
                if row_rc.y + row_rc.h >= vp.y - 2.0 && row_rc.y <= vp.y + vp.h + 2.0 {
                    self.draw_cloud_search_result_row(row_rc, peer, vm, hits, vp);
                }
                cursor_y += CLOUD_RESULT_ROW_H;
                if i + 1 < vm.cloud_search_results.len() {
                    cursor_y += CLOUD_RESULT_ROW_GAP;
                }
            }
            cursor_y += TAG_CTA_BANNER_GAP;
        } else if vm.cloud_search_loading {
            let hdr_rc = DipRect::new(vp.x + 2.0, cursor_y, vp.w - 4.0, SECTION_HEADER_H);
            if hdr_rc.y + hdr_rc.h >= vp.y - 2.0 && hdr_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_text(
                    tr("TROVATI NEL MONDO"),
                    &self.formats.section,
                    hdr_rc,
                    t.accent,
                );
            }
            cursor_y += SECTION_HEADER_H;
            let load_rc = DipRect::new(vp.x, cursor_y, vp.w, 40.0);
            if load_rc.y + load_rc.h >= vp.y - 2.0 && load_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_stage_glass_card(load_rc, 20.0, false);
                self.draw_text(
                    tr("Ricerca nella directory globale in corso..."),
                    &self.formats.small_center,
                    load_rc,
                    t.text_secondary,
                );
            }
            cursor_y += 40.0 + TAG_CTA_BANNER_GAP;
        }

        // 3e. Direct Tag Search CTA Banner
        if let Some(ref target_tag) = vm.search_tag_cta {
            let banner_rc = DipRect::new(vp.x, cursor_y, vp.w, TAG_CTA_BANNER_H);
            if banner_rc.y + banner_rc.h >= vp.y - 2.0 && banner_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_search_tag_cta_banner(banner_rc, target_tag, vm, hits, vp);
            }
            cursor_y += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
        }

        // 3f. Compact no-match notice when search filter yields 0 local devices
        if has_search_empty_notice {
            let notice_rc = DipRect::new(vp.x, cursor_y, vp.w, 54.0);
            if notice_rc.y + notice_rc.h >= vp.y - 2.0 && notice_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_stage_glass_card(notice_rc, 20.0, false);
                self.draw_text(
                    tr("Nessun dispositivo corrisponde alla ricerca"),
                    &self.formats.small,
                    DipRect::new(
                        notice_rc.x + 18.0,
                        notice_rc.y,
                        notice_rc.w - 168.0,
                        notice_rc.h,
                    ),
                    t.text_secondary,
                );
                let clr_btn = DipRect::new(
                    notice_rc.x + notice_rc.w - 142.0,
                    notice_rc.y + 11.0,
                    126.0,
                    32.0,
                );
                self.draw_glass_pill_button(
                    clr_btn,
                    tr("Pulisci ricerca"),
                    vm.hovered == Some(DashboardHit::ClearSearch),
                    vm.pressed == Some(DashboardHit::ClearSearch),
                    clr_btn.h * 0.5,
                );
                if let Some(clipped) = intersect_rects(clr_btn, vp) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::ClearSearch,
                    });
                }
            }
            cursor_y += 54.0 + 12.0;
        }

        // 3g. Parsec-Style Responsive Device Grid (`2` or `3` columns) + Dashed `+ Aggiungi dispositivo` Card
        let cols = compute_grid_cols(vp.w);
        let card_w = ((vp.w - GRID_GAP * ((cols.saturating_sub(1)) as f32)) / (cols as f32))
            .floor()
            .max(220.0);

        for (slot_idx, card) in vm.cards.iter().enumerate() {
            let col = slot_idx % cols;
            let row = slot_idx / cols;
            let cx = vp.x + (col as f32) * (card_w + GRID_GAP);
            let cy = cursor_y + (row as f32) * (GRID_CARD_H + GRID_GAP);
            let card_rc = DipRect::new(cx, cy, card_w, GRID_CARD_H);
            if card_rc.y + card_rc.h >= vp.y - 4.0 && card_rc.y <= vp.y + vp.h + 4.0 {
                self.draw_device_grid_card(card_rc, card, vm, vp, hits);
            }
        }

        // Dashed `+ Aggiungi dispositivo` tile directly in the grid right after the last device
        let add_slot = vm.cards.len();
        let add_col = add_slot % cols;
        let add_row = add_slot / cols;
        let add_rc = DipRect::new(
            vp.x + (add_col as f32) * (card_w + GRID_GAP),
            cursor_y + (add_row as f32) * (GRID_CARD_H + GRID_GAP),
            card_w,
            GRID_CARD_H,
        );
        if add_rc.y + add_rc.h >= vp.y - 4.0 && add_rc.y <= vp.y + vp.h + 4.0 {
            self.draw_add_device_grid_card(add_rc, vm, vp, hits);
        }

        rt.PopAxisAlignedClip();
        self.draw_scrollbar(vp, clamped_scroll, max_scroll);

        // 4. Subtle Animated Feedback Toast at bottom of stage
        if !vm.home_feedback.is_empty() {
            let tt = vm.anim.toast_t.clamp(0.0, 1.0);
            let slide_y = (1.0 - tt) * 5.0;
            let base_c = if vm.home_feedback_is_err {
                t.red_text
            } else {
                t.accent
            };
            let toast_c = D2D1_COLOR_F {
                a: base_c.a * tt.clamp(0.08, 1.0),
                ..base_c
            };
            self.draw_text(
                &vm.home_feedback,
                &self.formats.small,
                DipRect::new(sx, canvas_h - 24.0 + slide_y, sw, 20.0),
                toast_c,
            );
        }
    }

    // ── Connected Device Hero Card (TwinDesk-inspired + optional Now Playing bar) ─────────────

    unsafe fn draw_active_session_banner(
        &self,
        rc: DipRect,
        active_name: &str,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
        clip_bounds: DipRect,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let pulse_alpha = 0.08 + 0.06 * (vm.anim.pulse_phase * std::f32::consts::TAU).sin().abs();
        self.fill_and_stroke_rrect(
            rc,
            20.0,
            t.hero_bg,
            rgba(0x32, 0xD7, 0x4B, 0.34 + pulse_alpha),
            1.15,
        );
        self.draw_top_rim(rc, 20.0, 0.16);

        // Top hero strip (`h: 88 DIP`): Device badge + name + telemetry pills + 3 quick action pills
        let top_h = HOME_ACTIVE_BAR_H;
        let icon_cx = rc.x + 42.0;
        let icon_cy = rc.y + top_h * 0.5;
        match vm.active_device_icon {
            DeviceIconKind::WindowsPc => self.draw_card_pc_silhouette(icon_cx, icon_cy, true, 0.72),
            DeviceIconKind::AndroidPhone => {
                self.draw_card_phone_silhouette(icon_cx, icon_cy, true, 0.72)
            }
        }

        // Right-aligned 1-click quick action pills (`Invia file`, `Drop`, `Disconnetti`)
        let btn_h = 34.0;
        let btn_y = rc.y + (top_h - btn_h) * 0.5;
        let disc_w = 104.0;
        let drop_w = 68.0;
        let file_w = 92.0;
        let gap = 8.0;
        let disc_rc = DipRect::new(rc.x + rc.w - 14.0 - disc_w, btn_y, disc_w, btn_h);
        let drop_rc = DipRect::new(disc_rc.x - gap - drop_w, btn_y, drop_w, btn_h);
        let file_rc = DipRect::new(drop_rc.x - gap - file_w, btn_y, file_w, btn_h);

        let info_x = rc.x + 78.0;
        let info_w = (file_rc.x - info_x - 12.0).max(120.0);

        self.draw_glow_dot(info_x + 5.0, rc.y + 30.0, 4.0, C_GREEN);
        let hero_title: std::borrow::Cow<'_, str> = if vm.phone.connected
            && !vm.phone.device_name.trim().is_empty()
            && !peer_name_matches_active(active_name, &vm.phone.device_name)
        {
            std::borrow::Cow::Owned(format!("{active_name} · {}", vm.phone.device_name))
        } else {
            std::borrow::Cow::Borrowed(active_name)
        };
        self.draw_text(
            &hero_title,
            &self.formats.tile_name,
            DipRect::new(info_x + 16.0, rc.y + 18.0, (info_w - 16.0).max(80.0), 24.0),
            t.text_primary,
        );

        let mut meta_parts: Vec<String> = Vec::with_capacity(4);
        meta_parts.push(tr("Connesso").to_owned());
        if let Some(ms) = vm.active_session_rtt_ms {
            meta_parts.push(format!("{ms} ms"));
        }
        if let Some(ref net) = vm.active_device_network_badge {
            if !net.trim().is_empty() {
                meta_parts.push(net.clone());
            }
        }
        if let Some(pct) = vm.active_device_battery_pct {
            if vm.active_device_charging {
                meta_parts.push(format!("{pct}% ⚡"));
            } else {
                meta_parts.push(format!("{pct}%"));
            }
        }
        self.draw_text(
            &meta_parts.join("  ·  "),
            &self.formats.small,
            DipRect::new(info_x, rc.y + 46.0, info_w, 20.0),
            t.green_text,
        );

        self.draw_glass_pill_button(
            file_rc,
            tr("Invia file"),
            vm.hovered == Some(DashboardHit::ActiveHeroSendFiles),
            vm.pressed == Some(DashboardHit::ActiveHeroSendFiles),
            btn_h * 0.5,
        );
        if let Some(clipped) = intersect_rects(file_rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::ActiveHeroSendFiles,
            });
        }

        self.draw_accent_outline_button(
            drop_rc,
            "Drop",
            vm.hovered == Some(DashboardHit::ActiveHeroOpenDrop),
            vm.pressed == Some(DashboardHit::ActiveHeroOpenDrop),
        );
        if let Some(clipped) = intersect_rects(drop_rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::ActiveHeroOpenDrop,
            });
        }

        let dh = vm.hovered == Some(DashboardHit::KickActiveClient);
        let dp = vm.pressed == Some(DashboardHit::KickActiveClient);
        let dfill = if dp {
            C_RED_DISCONNECT_PRESS
        } else if dh {
            C_RED_DISCONNECT_HOVER
        } else {
            C_RED_DISCONNECT
        };
        self.fill_rrect(disc_rc, disc_rc.h * 0.5, dfill);
        self.draw_top_rim(disc_rc, disc_rc.h * 0.5, 0.24);
        self.draw_text(
            tr("Disconnetti"),
            &self.formats.pill_small,
            disc_rc,
            C_WHITE,
        );
        if let Some(clipped) = intersect_rects(disc_rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::KickActiveClient,
            });
        }

        let mut next_section_y = rc.y + top_h;

        // Middle TwinDesk Phone Quick Action Strip (`Squilla`, `DND`, `Torcia`, `Suoneria/Vibra/Silenzioso` + Storage)
        if let Some(ref phone) = vm.phone_quick_state {
            if let Ok(db) = solid(rt, t.row_divider) {
                rt.DrawLine(
                    D2D_POINT_2F { x: rc.x + 16.0, y: next_section_y },
                    D2D_POINT_2F { x: rc.x + rc.w - 16.0, y: next_section_y },
                    &db,
                    1.0,
                    None,
                );
            }
            let pill_h = 28.0;
            let pill_y = next_section_y + (HOME_ACTIVE_BAR_PHONE_ROW_H - pill_h) * 0.5;
            let mut px = rc.x + 16.0;
            let pill_gap = 8.0;

            // 1. Squilla / Ferma (RingPhone / StopRing)
            let ring_label = if phone.ringing {
                tr("Ferma")
            } else {
                tr("Squilla")
            };
            let ring_rc = DipRect::new(px, pill_y, 82.0, pill_h);
            let rh = vm.hovered == Some(DashboardHit::PhoneQuickRing);
            let rp = vm.pressed == Some(DashboardHit::PhoneQuickRing);
            if phone.ringing {
                self.fill_and_stroke_rrect(
                    ring_rc,
                    pill_h * 0.5,
                    if rp {
                        t.amber_bg_press
                    } else if rh {
                        t.amber_bg_hover
                    } else {
                        t.amber_bg
                    },
                    t.amber_vivid,
                    1.1,
                );
                if t.is_glass {
                    self.draw_top_rim(ring_rc, pill_h * 0.5, 0.16);
                }
                self.draw_text(ring_label, &self.formats.pill_small, ring_rc, t.amber_text);
            } else {
                self.draw_glass_pill_button(ring_rc, ring_label, rh, rp, pill_h * 0.5);
            }
            if let Some(clipped) = intersect_rects(ring_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::PhoneQuickRing,
                });
            }
            px += ring_rc.w + pill_gap;

            // 2. DND (active accent fill when dnd_enabled)
            let dnd_rc = DipRect::new(px, pill_y, 64.0, pill_h);
            let dh = vm.hovered == Some(DashboardHit::PhoneQuickDnd);
            let dp = vm.pressed == Some(DashboardHit::PhoneQuickDnd);
            if phone.dnd_enabled {
                self.draw_accent_pill_button(dnd_rc, "DND", dh, dp, pill_h * 0.5);
            } else {
                self.draw_glass_pill_button(dnd_rc, "DND", dh, dp, pill_h * 0.5);
            }
            if let Some(clipped) = intersect_rects(dnd_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::PhoneQuickDnd,
                });
            }
            px += dnd_rc.w + pill_gap;

            // 3. Torcia (active accent fill when torch_on)
            let torch_rc = DipRect::new(px, pill_y, 78.0, pill_h);
            let th = vm.hovered == Some(DashboardHit::PhoneQuickTorch);
            let tp = vm.pressed == Some(DashboardHit::PhoneQuickTorch);
            if phone.torch_on {
                self.draw_accent_pill_button(torch_rc, tr("Torcia"), th, tp, pill_h * 0.5);
            } else {
                self.draw_glass_pill_button(torch_rc, tr("Torcia"), th, tp, pill_h * 0.5);
            }
            if let Some(clipped) = intersect_rects(torch_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::PhoneQuickTorch,
                });
            }
            px += torch_rc.w + pill_gap;

            // 4. Suoneria / Vibra / Silenzioso (cycles Normal -> Vibrate -> Silent)
            let ringer_label = match phone.ringer_mode {
                AetherRingerMode::Normal => tr("Suoneria"),
                AetherRingerMode::Vibrate => tr("Vibra"),
                AetherRingerMode::Silent => tr("Silenzioso"),
            };
            let ringer_rc = DipRect::new(px, pill_y, 98.0, pill_h);
            let rgh = vm.hovered == Some(DashboardHit::PhoneQuickRingerCycle);
            let rgp = vm.pressed == Some(DashboardHit::PhoneQuickRingerCycle);
            if phone.ringer_mode != AetherRingerMode::Normal {
                self.fill_and_stroke_rrect(
                    ringer_rc,
                    pill_h * 0.5,
                    if rgp {
                        t.tile_press
                    } else if rgh {
                        t.accent_bg_hover
                    } else {
                        t.accent_bg
                    },
                    t.accent_border,
                    1.0,
                );
                if t.is_glass {
                    self.draw_top_rim(ringer_rc, pill_h * 0.5, 0.14);
                }
                self.draw_text(ringer_label, &self.formats.pill_small, ringer_rc, t.accent);
            } else {
                self.draw_glass_pill_button(ringer_rc, ringer_label, rgh, rgp, pill_h * 0.5);
            }
            if let Some(clipped) = intersect_rects(ringer_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::PhoneQuickRingerCycle,
                });
            }
            px += ringer_rc.w + pill_gap;

            // Right-aligned compact storage badge (`38/128 GB`) when reported by phone
            if let Some(ref storage_txt) = phone.storage_label {
                let badge_w = ((storage_txt.chars().count() as f32) * 6.8 + 20.0).clamp(84.0, 128.0);
                let avail_w = (rc.x + rc.w - 14.0) - px;
                if avail_w >= badge_w {
                    let st_rc = DipRect::new(rc.x + rc.w - 14.0 - badge_w, pill_y + 2.0, badge_w, pill_h - 4.0);
                    self.fill_and_stroke_rrect(
                        st_rc,
                        st_rc.h * 0.5,
                        t.tile_rest,
                        t.tile_border,
                        1.0,
                    );
                    self.draw_text(
                        storage_txt,
                        &self.formats.micro_center,
                        st_rc,
                        t.text_secondary,
                    );
                }
            }

            next_section_y += HOME_ACTIVE_BAR_PHONE_ROW_H;
        }

        // Bottom compact Now Playing bar (when media playback info is active)
        if let Some(ref np) = vm.now_playing {
            let sep_y = next_section_y;
            if let Ok(db) = solid(rt, t.row_divider) {
                rt.DrawLine(
                    D2D_POINT_2F { x: rc.x + 16.0, y: sep_y },
                    D2D_POINT_2F { x: rc.x + rc.w - 16.0, y: sep_y },
                    &db,
                    1.0,
                    None,
                );
            }
            let np_y = sep_y + 8.0;
            let np_h = 36.0;

            // Decorative 5-bar accent waveform
            let wave_x = rc.x + 20.0;
            let wave_cy = np_y + np_h * 0.5;
            let base_heights = [0.45_f32, 0.85, 0.62, 0.95, 0.50];
            if let Ok(wb) = solid(rt, t.accent) {
                for (i, &bh) in base_heights.iter().enumerate() {
                    let frac = if np.is_playing {
                        let phase = vm.anim.pulse_phase * std::f32::consts::TAU + (i as f32) * 1.1;
                        (bh * 0.6 + 0.4 * phase.sin().abs()).clamp(0.22, 1.0)
                    } else {
                        0.28
                    };
                    let bar_h = 18.0 * frac;
                    let bx = wave_x + (i as f32) * 5.0;
                    let bar = DipRect::new(bx, wave_cy - bar_h * 0.5, 3.0, bar_h);
                    rt.FillRoundedRectangle(&bar.rounded(1.5), &wb);
                }
            }

            // Right media buttons (`⏮`, `⏯`, `⏭`)
            let mb_sz = 30.0;
            let mb_y = np_y + (np_h - mb_sz) * 0.5;
            let next_rc = DipRect::new(rc.x + rc.w - 14.0 - mb_sz, mb_y, mb_sz, mb_sz);
            let play_rc = DipRect::new(next_rc.x - 6.0 - mb_sz, mb_y, mb_sz, mb_sz);
            let prev_rc = DipRect::new(play_rc.x - 6.0 - mb_sz, mb_y, mb_sz, mb_sz);

            for (mrc, hit, kind) in [
                (prev_rc, DashboardHit::MediaPrev, 0u8),
                (play_rc, DashboardHit::MediaPlayPause, if np.is_playing { 1 } else { 2 }),
                (next_rc, DashboardHit::MediaNext, 3u8),
            ] {
                let hov = vm.hovered == Some(hit);
                let prs = vm.pressed == Some(hit);
                self.fill_and_stroke_rrect(
                    mrc,
                    mrc.h * 0.5,
                    if prs {
                        t.tile_press
                    } else if hov {
                        t.accent_bg_hover
                    } else {
                        t.tile_rest
                    },
                    if hov { t.accent_border } else { t.tile_border },
                    1.0,
                );
                self.draw_media_control_icon(
                    mrc.x + mrc.w * 0.5,
                    mrc.y + mrc.h * 0.5,
                    kind,
                    if hov { t.accent } else { t.text_primary },
                );
                if let Some(clipped) = intersect_rects(mrc, clip_bounds) {
                    hits.push(HitRegion { rect: clipped, hit });
                }
            }

            let np_text_x = wave_x + 34.0;
            let np_text_w = (prev_rc.x - np_text_x - 10.0).max(100.0);
            let track_line = if np.artist.trim().is_empty() {
                np.title.clone()
            } else {
                format!("{} — {}", np.title, np.artist)
            };
            self.draw_text(
                &track_line,
                &self.formats.small,
                DipRect::new(np_text_x, np_y, np_text_w, np_h),
                t.text_primary,
            );
        }
    }

    // ── Parsec-Style Aether Glass Device Grid Card (`radius: 20px`) ───────────────────────────

    unsafe fn draw_device_grid_card(
        &self,
        rc: DipRect,
        card: &DeviceCardVm,
        vm: &DashboardRenderVm,
        clip_bounds: DipRect,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let is_mobile = card.icon == DeviceIconKind::AndroidPhone;
        let is_connected = vm
            .active_client_name
            .as_deref()
            .is_some_and(|active| peer_name_matches_active(active, &card.title))
            || vm
                .active_client_names
                .iter()
                .any(|active| peer_name_matches_active(active, &card.title))
            || (is_mobile
                && vm.phone.connected
                && peer_name_matches_active(&vm.phone.device_name, &card.title));
        let is_online = card.online || is_connected;
        let is_drag_target = vm.drag_hover_card_index == Some(card.index);
        let card_hov = is_drag_target
            || matches!(
                vm.hovered,
                Some(DashboardHit::CardConnect(i))
                    | Some(DashboardHit::CardDisconnect(i))
                    | Some(DashboardHit::CardWake(i))
                    | Some(DashboardHit::CardMenu(i))
                    | Some(DashboardHit::CardToggleFavorite(i))
                    | Some(DashboardHit::CancelCardTransfer(i))
                    if i == card.index
            );

        self.draw_stage_glass_card(rc, 20.0, card_hov);
        if is_drag_target {
            // Card Drop Halo: accent glow border + `"Rilascia file qui"` pill
            let halo = DipRect::new(rc.x - 2.0, rc.y - 2.0, rc.w + 4.0, rc.h + 4.0);
            if let Ok(hb) = solid(rt, t.accent_bg_hover) {
                rt.DrawRoundedRectangle(&halo.rounded(22.0), &hb, 3.0, None);
            }
            if let Ok(ab) = solid(rt, t.accent) {
                rt.DrawRoundedRectangle(&rc.rounded(20.0), &ab, 1.8, None);
            }
            let drop_pill = DipRect::new(rc.x + rc.w - 134.0, rc.y + 10.0, 120.0, 22.0);
            self.fill_and_stroke_rrect(drop_pill, 11.0, t.accent_bg_hover, t.accent, 1.0);
            self.draw_text(
                tr("Rilascia file qui"),
                &self.formats.micro_center,
                drop_pill,
                t.accent,
            );
        } else if let Some(ref tx) = card.transfer {
            let tint_border = if tx.failed {
                rgba(0xFF, 0x45, 0x3A, 0.48)
            } else if tx.completed {
                rgba(0x32, 0xD7, 0x4B, 0.48)
            } else {
                t.accent_border
            };
            if let Ok(tb) = solid(rt, tint_border) {
                rt.DrawRoundedRectangle(&rc.rounded(20.0), &tb, 1.4, None);
            }
        } else if is_connected {
            if let Ok(gb) = solid(rt, rgba(0x32, 0xD7, 0x4B, 0.44)) {
                rt.DrawRoundedRectangle(&rc.rounded(20.0), &gb, 1.25, None);
            }
        }

        // Top-left corner: `★` / `☆` Favorite star button (`26 × 26`, disjoint from silhouette & `⋮`)
        let fav_hit = DashboardHit::CardToggleFavorite(card.index);
        let fav_rc = compute_device_card_favorite_rect(rc);
        let fav_hov = vm.hovered == Some(fav_hit);
        let fav_prs = vm.pressed == Some(fav_hit);
        if card.is_favorite || fav_hov || fav_prs || card_hov {
            let (fav_fill, fav_border, fav_fg) = if card.is_favorite {
                if t.is_light {
                    (
                        rgba(0xF5, 0x9E, 0x0B, if fav_hov { 0.24 } else { 0.16 }),
                        rgba(0xB4, 0x53, 0x09, 0.45),
                        rgb(0xB4, 0x53, 0x09),
                    )
                } else {
                    (
                        rgba(0xFF, 0xD6, 0x0A, if fav_hov { 0.24 } else { 0.16 }),
                        rgba(0xFF, 0xD6, 0x0A, 0.48),
                        rgb(0xFF, 0xD6, 0x0A),
                    )
                }
            } else {
                (
                    if fav_prs {
                        t.tile_press
                    } else if fav_hov {
                        t.tile_hover
                    } else {
                        rgba(0, 0, 0, 0.0)
                    },
                    if fav_hov {
                        t.tile_border
                    } else {
                        rgba(0, 0, 0, 0.0)
                    },
                    if fav_hov {
                        t.text_primary
                    } else {
                        t.text_muted
                    },
                )
            };
            if card.is_favorite || fav_hov || fav_prs {
                self.fill_and_stroke_rrect(fav_rc, 13.0, fav_fill, fav_border, 1.0);
            }
            self.draw_text(
                if card.is_favorite { "★" } else { "☆" },
                &self.formats.body_center_bold,
                fav_rc,
                fav_fg,
            );
        }
        if let Some(clipped) = intersect_rects(fav_rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: fav_hit,
            });
        }

        // Top-left: Vector PC / Smartphone silhouette
        let sil_cx = rc.x + 54.0;
        let sil_cy = rc.y + 60.0;
        match card.icon {
            DeviceIconKind::WindowsPc => {
                self.draw_card_pc_silhouette(sil_cx, sil_cy, is_online, 1.0)
            }
            DeviceIconKind::AndroidPhone => {
                self.draw_card_phone_silhouette(sil_cx, sil_cy, is_online, 1.0)
            }
        }

        // Top-right: Subtle circular `⋮` menu pill (`28 × 28`, `radius: 14`) + optional battery pill
        let hdr = compute_device_card_header_layout(
            rc,
            card.battery_pct.is_some(),
            card.battery_charging,
        );
        let menu_hit = DashboardHit::CardMenu(card.index);
        let menu_rc = hdr.menu_rc;
        let menu_hov = vm.hovered == Some(menu_hit);
        let menu_prs = vm.pressed == Some(menu_hit);
        if menu_hov || menu_prs {
            self.fill_and_stroke_rrect(
                menu_rc,
                menu_rc.h * 0.5,
                if menu_prs { t.tile_press } else { t.tile_hover },
                t.tile_border,
                1.0,
            );
        }
        self.draw_icon_more_vert(
            menu_rc.x + menu_rc.w * 0.5,
            menu_rc.y + menu_rc.h * 0.5,
            if menu_hov {
                t.text_primary
            } else {
                t.text_secondary
            },
        );
        if let Some(clipped) = intersect_rects(menu_rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: menu_hit,
            });
        }

        // Optional Aether Glass mini battery pill aligned cleanly to the left of `⋮`
        if let (Some(pct), Some(batt_rc)) = (card.battery_pct, hdr.battery_pill_rc) {
            self.draw_card_battery_pill(batt_rc, pct.min(100), card.battery_charging);
        }

        // Center-right of silhouette: Bold Device Name + airy telemetry status line
        self.draw_text(
            &card.title,
            &self.formats.tile_name,
            hdr.title_rc,
            t.text_primary,
        );

        let rtt = card
            .rtt_ms
            .map(u32::from)
            .or(card.latency_ms)
            .or(if is_connected {
                vm.active_session_rtt_ms
            } else {
                None
            });
        let (status_txt, tone) = format_device_card_status(
            is_online,
            is_connected,
            card.can_wake,
            rtt,
            card.network_badge.as_deref(),
        );
        if is_online {
            self.draw_glow_dot(hdr.status_dot_cx, hdr.status_dot_cy, 3.6, C_GREEN);
            let status_color = match tone {
                CardLatencyTone::Fast => t.green_text,
                CardLatencyTone::Slow => t.amber_text,
                CardLatencyTone::Neutral => {
                    if rtt.is_some() || card.network_badge.is_some() {
                        t.text_secondary
                    } else {
                        t.green_text
                    }
                }
            };
            self.draw_text(&status_txt, &self.formats.small, hdr.status_rc, status_color);
        } else {
            if let Ok(b) = solid(rt, t.text_muted) {
                rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: hdr.status_dot_cx,
                            y: hdr.status_dot_cy,
                        },
                        radiusX: 3.3,
                        radiusY: 3.3,
                    },
                    &b,
                    1.4,
                    None,
                );
            }
            self.draw_text(
                &status_txt,
                &self.formats.small,
                hdr.status_rc,
                if card.can_wake {
                    t.text_secondary
                } else {
                    t.text_muted
                },
            );
        }

        // Subtle inner divider separating device info from action pill
        let div_y = rc.y + 108.0;
        if let Ok(db) = solid(rt, t.row_divider) {
            rt.DrawLine(
                D2D_POINT_2F {
                    x: rc.x + 18.0,
                    y: div_y,
                },
                D2D_POINT_2F {
                    x: rc.x + rc.w - 18.0,
                    y: div_y,
                },
                &db,
                1.0,
                None,
            );
        }

        // Bottom CTA row (`y: div_y + 14`, `h: 36 DIP`, full pill `radius: 18`) OR active/finished transfer bar
        let btn_y = div_y + 14.0;
        let btn_h = 36.0;
        let btn_x = rc.x + 18.0;
        let btn_w = rc.w - 36.0;

        if let Some(ref tx) = card.transfer {
            let t = &self.theme;
            let tlay = compute_card_transfer_layout(rc, tx.active);
            let detail_color = if tx.failed {
                t.red_text
            } else if tx.completed {
                t.green_text
            } else {
                t.accent
            };
            self.draw_text(
                &tx.filename,
                &self.formats.small,
                tlay.filename_rc,
                t.text_primary,
            );
            self.draw_text(
                &tx.detail,
                &self.formats.small_right,
                tlay.detail_rc,
                detail_color,
            );

            // Pill progress track (`h: 8 DIP`, radius `4.0`)
            let track = tlay.progress_track;
            self.fill_rrect(track, 4.0, t.track_recessed);

            let clamped_p = if tx.completed {
                1.0
            } else {
                tx.progress_01.clamp(0.0, 1.0)
            };
            let fill_w = if tx.failed {
                (track.w * clamped_p.max(0.14)).min(track.w)
            } else if tx.completed {
                track.w
            } else if clamped_p > 0.0 {
                (track.w * clamped_p).max(8.0).min(track.w)
            } else {
                12.0_f32.min(track.w)
            };
            let fill_rc = DipRect::new(track.x, track.y, fill_w, track.h);
            if tx.failed {
                self.fill_rrect(fill_rc, 4.0, C_RED_DISCONNECT);
            } else if tx.completed {
                self.fill_rrect(fill_rc, 4.0, C_GREEN);
            } else if let Ok(grad) = linear_gradient(rt, track, t.accent, C_GREEN) {
                rt.FillRoundedRectangle(&fill_rc.rounded(4.0), &grad);
            } else {
                self.fill_rrect(fill_rc, 4.0, t.accent);
            }

            if let Some(cancel_rc) = tlay.cancel_btn {
                let hit = DashboardHit::CancelCardTransfer(card.index);
                let hov = vm.hovered == Some(hit);
                let prs = vm.pressed == Some(hit);
                self.fill_and_stroke_rrect(
                    cancel_rc,
                    cancel_rc.h * 0.5,
                    if prs {
                        t.red_bg_hover
                    } else if hov {
                        t.red_bg
                    } else {
                        t.tile_rest
                    },
                    if hov {
                        t.red_border
                    } else {
                        t.tile_border
                    },
                    1.0,
                );
                self.draw_icon_close(
                    cancel_rc.x + cancel_rc.w * 0.5,
                    cancel_rc.y + cancel_rc.h * 0.5,
                    if hov {
                        t.red_text
                    } else {
                        t.text_secondary
                    },
                );
                if let Some(clipped) = intersect_rects(cancel_rc, clip_bounds) {
                    hits.push(HitRegion { rect: clipped, hit });
                }
            }
        } else if is_connected && is_mobile {
            let open_w = ((btn_w - 8.0) * 0.54).floor();
            let disc_w = btn_w - 8.0 - open_w;
            let open_rc = DipRect::new(btn_x, btn_y, open_w, btn_h);
            let disc_rc = DipRect::new(btn_x + open_w + 8.0, btn_y, disc_w, btn_h);
            let open_hit = DashboardHit::NavSelect(NavView::Phone);
            let oh = vm.hovered == Some(open_hit);
            let op = vm.pressed == Some(open_hit);
            let ofill = if op {
                t.accent_press
            } else if oh {
                t.accent_hover
            } else {
                t.accent
            };
            self.fill_rrect(open_rc, btn_h * 0.5, ofill);
            if t.is_glass {
                self.draw_top_rim(open_rc, btn_h * 0.5, 0.30);
            }
            self.draw_text(
                tr("Apri Telefono"),
                &self.formats.pill_small,
                open_rc,
                t.accent_ink,
            );
            if let Some(clipped) = intersect_rects(open_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: open_hit,
                });
            }

            let disc_hit = DashboardHit::CardDisconnect(card.index);
            let dh = vm.hovered == Some(disc_hit);
            let dp = vm.pressed == Some(disc_hit);
            let fill = if dp {
                C_RED_DISCONNECT_PRESS
            } else if dh {
                C_RED_DISCONNECT_HOVER
            } else {
                C_RED_DISCONNECT
            };
            self.fill_rrect(disc_rc, btn_h * 0.5, fill);
            self.draw_top_rim(disc_rc, btn_h * 0.5, 0.24);
            self.draw_text(
                tr("Disconnetti"),
                &self.formats.pill_small,
                disc_rc,
                C_WHITE,
            );
            if let Some(clipped) = intersect_rects(disc_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: disc_hit,
                });
            }
        } else if is_connected {
            let disc_rc = DipRect::new(btn_x, btn_y, btn_w, btn_h);
            let disc_hit = DashboardHit::CardDisconnect(card.index);
            let dh = vm.hovered == Some(disc_hit);
            let dp = vm.pressed == Some(disc_hit);
            let fill = if dp {
                C_RED_DISCONNECT_PRESS
            } else if dh {
                C_RED_DISCONNECT_HOVER
            } else {
                C_RED_DISCONNECT
            };
            self.fill_rrect(disc_rc, btn_h * 0.5, fill);
            self.draw_top_rim(disc_rc, btn_h * 0.5, 0.24);
            self.draw_text(
                tr("Disconnetti"),
                &self.formats.body_center_bold,
                disc_rc,
                C_WHITE,
            );
            if let Some(clipped) = intersect_rects(disc_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: disc_hit,
                });
            }
        } else if !is_online && is_mobile {
            let link_rc = DipRect::new(btn_x, btn_y, btn_w, btn_h);
            let hit = DashboardHit::NavSelect(NavView::Phone);
            self.draw_glass_pill_button(
                link_rc,
                tr("Collega telefono"),
                vm.hovered == Some(hit),
                vm.pressed == Some(hit),
                btn_h * 0.5,
            );
            if let Some(clipped) = intersect_rects(link_rc, clip_bounds) {
                hits.push(HitRegion { rect: clipped, hit });
            }
        } else if !is_online && card.can_wake {
            let wake_w = ((btn_w - 8.0) * 0.54).floor();
            let conn_w = btn_w - 8.0 - wake_w;
            let wake_rc = DipRect::new(btn_x, btn_y, wake_w, btn_h);
            let conn_rc = DipRect::new(btn_x + wake_w + 8.0, btn_y, conn_w, btn_h);
            self.draw_wol_pill_button(
                wake_rc,
                vm.hovered == Some(DashboardHit::CardWake(card.index)),
                vm.pressed == Some(DashboardHit::CardWake(card.index)),
            );
            if let Some(clipped) = intersect_rects(wake_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CardWake(card.index),
                });
            }
            self.draw_glass_pill_button(
                conn_rc,
                tr("Connetti"),
                vm.hovered == Some(DashboardHit::CardConnect(card.index)),
                vm.pressed == Some(DashboardHit::CardConnect(card.index)),
                btn_h * 0.5,
            );
            if let Some(clipped) = intersect_rects(conn_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CardConnect(card.index),
                });
            }
        } else {
            let conn_rc = DipRect::new(btn_x, btn_y, btn_w, btn_h);
            let hit = DashboardHit::CardConnect(card.index);
            let hov = vm.hovered == Some(hit);
            let prs = vm.pressed == Some(hit);
            if is_online {
                self.draw_accent_pill_button(conn_rc, tr("Connetti"), hov, prs, btn_h * 0.5);
            } else {
                self.draw_glass_pill_button(conn_rc, tr("Connetti"), hov, prs, btn_h * 0.5);
            }
            if let Some(clipped) = intersect_rects(conn_rc, clip_bounds) {
                hits.push(HitRegion { rect: clipped, hit });
            }
        }
    }

    // ── Aether Glass Mini Battery Pill (Device Card Top-Right) ───────────────────────────────

    unsafe fn draw_card_battery_pill(&self, rc: DipRect, pct: u8, charging: bool) {
        let rt = &self.rt;
        let t = &self.theme;
        let clamped = pct.min(100);
        let tier = classify_battery_tier(clamped);
        let (fill_col, border_col, text_col) = match tier {
            CardBatteryTier::Good => (C_GREEN, t.tile_border, t.text_primary),
            CardBatteryTier::Warn => (t.amber_vivid, t.amber_border, t.amber_text),
            CardBatteryTier::Critical => (C_RED_DISCONNECT, t.red_border, t.red_text),
        };

        let pill_r = rc.h * 0.5;
        self.fill_and_stroke_rrect(rc, pill_r, t.tile_rest, border_col, 1.0);
        if t.is_glass {
            self.draw_top_rim(rc, pill_r, 0.14);
        }

        // Micro vector battery outline (`14 × 9 DIP`) + terminal nub (`1.8 × 4 DIP`)
        let bx = rc.x + 6.5;
        let by = rc.y + (rc.h - 9.0) * 0.5;
        let body = DipRect::new(bx, by, 14.0, 9.0);
        let shell_col = match tier {
            CardBatteryTier::Critical => D2D1_COLOR_F { a: 0.85, ..t.red_text },
            CardBatteryTier::Warn => D2D1_COLOR_F { a: 0.80, ..t.amber_text },
            CardBatteryTier::Good => {
                if t.is_light {
                    rgba(0x11, 0x13, 0x18, 0.56)
                } else {
                    rgba(0xFF, 0xFF, 0xFF, 0.56)
                }
            }
        };
        if let Ok(sb) = solid(rt, shell_col) {
            rt.DrawRoundedRectangle(&body.rounded(2.0), &sb, 1.05, None);
            let nub = DipRect::new(body.x + body.w + 0.8, body.y + 2.5, 1.8, 4.0);
            rt.FillRoundedRectangle(&nub.rounded(0.8), &sb);
        }

        // Proportional battery charge fill bar
        if clamped > 0 {
            let max_inner_w = 10.6f32;
            let fill_w = (max_inner_w * (f32::from(clamped) / 100.0)).clamp(1.6, max_inner_w);
            let inner = DipRect::new(body.x + 1.7, body.y + 1.7, fill_w, 5.6);
            self.fill_rrect(inner, 1.0, fill_col);
        }

        // Optional mini lightning bolt when charging
        let text_left = if charging {
            let lx = body.x + body.w + 4.0;
            let ly = rc.y + rc.h * 0.5;
            if let (Ok(geo), Ok(lb)) = (self.d2d_factory.CreatePathGeometry(), solid(rt, t.amber_text)) {
                if let Ok(sink) = geo.Open() {
                    sink.BeginFigure(
                        D2D_POINT_2F {
                            x: lx + 3.2,
                            y: ly - 4.4,
                        },
                        D2D1_FIGURE_BEGIN_FILLED,
                    );
                    sink.AddLine(D2D_POINT_2F {
                        x: lx + 0.2,
                        y: ly + 0.4,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: lx + 2.4,
                        y: ly + 0.4,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: lx + 1.4,
                        y: ly + 4.4,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: lx + 4.8,
                        y: ly - 0.6,
                    });
                    sink.AddLine(D2D_POINT_2F {
                        x: lx + 2.6,
                        y: ly - 0.6,
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    if sink.Close().is_ok() {
                        rt.FillGeometry(&geo, &lb, None);
                    }
                }
            }
            lx + 5.5
        } else {
            body.x + body.w + 3.5
        };

        let label = format!("{clamped}%");
        let text_rc = DipRect::new(
            text_left,
            rc.y,
            (rc.x + rc.w - 5.5 - text_left).max(16.0),
            rc.h,
        );
        self.draw_text(&label, &self.formats.small_right, text_rc, text_col);
    }

    // ── Dashed `+ Aggiungi dispositivo` Grid Card (`radius: 20px`) ───────────────────────────

    unsafe fn draw_add_device_grid_card(
        &self,
        rc: DipRect,
        vm: &DashboardRenderVm,
        clip_bounds: DipRect,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let hit = DashboardHit::EmptyFindFriend;
        let hov = vm.hovered == Some(hit);
        let prs = vm.pressed == Some(hit);

        let fill = if prs {
            t.card_hover
        } else if hov {
            t.card_fill
        } else {
            t.tile_rest
        };
        let border = if hov {
            t.accent_border
        } else {
            t.tile_border_hover
        };
        self.fill_rrect(rc, 20.0, fill);
        if let Ok(b) = solid(rt, border) {
            if let Some(ref dash) = self.dashed_stroke {
                rt.DrawRoundedRectangle(&rc.rounded(20.0), &b, 1.3, dash);
            } else {
                rt.DrawRoundedRectangle(&rc.rounded(20.0), &b, 1.3, None);
            }
        }

        let cx = rc.x + rc.w * 0.5;
        let circle = DipRect::new(cx - 22.0, rc.y + 34.0, 44.0, 44.0);
        self.fill_and_stroke_rrect(
            circle,
            22.0,
            if hov { t.accent_bg_hover } else { t.tile_rest },
            if hov { t.accent_border } else { t.tile_border },
            1.0,
        );
        self.draw_icon_plus(
            cx,
            circle.y + 22.0,
            if hov { t.accent } else { t.text_primary },
        );

        self.draw_text(
            tr("Aggiungi dispositivo"),
            &self.formats.hero_device_name,
            DipRect::new(rc.x + 16.0, rc.y + 92.0, rc.w - 32.0, 24.0),
            if hov { t.accent } else { t.text_primary },
        );
        self.draw_text(
            tr("Per nome, codice o QR"),
            &self.formats.small_center,
            DipRect::new(rc.x + 16.0, rc.y + 118.0, rc.w - 32.0, 20.0),
            t.text_muted,
        );

        if let Some(clipped) = intersect_rects(rc, clip_bounds) {
            hits.push(HitRegion { rect: clipped, hit });
        }
    }

    // ── Main Stage: `NavView::Clipboard` (`Appunti` | `Notifiche` — Aether Glass) ────────────

    unsafe fn draw_clipboard_stage(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let (sx, sw) = stage_content_bounds(canvas_w);
        let slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;
        let notif_count = vm.bridged_notifications.len();
        let show_clear =
            vm.clipboard_sub_tab == ClipboardSubTab::Clipboard && !vm.clipboard_entries.is_empty();
        let hdr = compute_clipboard_header_layout(canvas_w, show_clear, notif_count);

        // 1. Header: Title + Subtitle + optional `Cancella tutto` + Segmented Pill `Appunti | Notifiche`
        let (stage_title, stage_sub) = match vm.clipboard_sub_tab {
            ClipboardSubTab::Clipboard => (
                tr("Appunti"),
                tr("Cronologia sincronizzata · protetta da password manager"),
            ),
            ClipboardSubTab::Notifications => (
                tr("Notifiche"),
                tr("Bridge notifiche Android · risposte rapide dal PC"),
            ),
        };
        self.draw_text(stage_title, &self.formats.stage_title, hdr.title_rc, t.text_primary);
        self.draw_text(stage_sub, &self.formats.small, hdr.subtitle_rc, t.text_secondary);

        if let Some(clr_rc) = hdr.clear_btn {
            let hit = DashboardHit::ClearClipboardHistory;
            let hov = vm.hovered == Some(hit);
            let prs = vm.pressed == Some(hit);
            self.fill_and_stroke_rrect(
                clr_rc,
                clr_rc.h * 0.5,
                if prs {
                    t.red_bg_hover
                } else if hov {
                    t.red_bg
                } else {
                    t.tile_rest
                },
                if hov {
                    t.red_border
                } else {
                    t.tile_border
                },
                1.0,
            );
            self.draw_top_rim(clr_rc, clr_rc.h * 0.5, if hov { 0.16 } else { 0.08 });
            self.draw_text(
                tr("Cancella tutto"),
                &self.formats.pill_small,
                clr_rc,
                if hov { t.red_text } else { t.text_secondary },
            );
            hits.push(HitRegion { rect: clr_rc, hit });
        }

        // Segmented Aether Glass switcher (`Appunti` | `Notifiche (N)`)
        self.fill_and_stroke_rrect(
            hdr.seg_track,
            hdr.seg_track.h * 0.5,
            t.track_recessed,
            t.tile_border,
            1.0,
        );
        self.draw_top_rim(hdr.seg_track, hdr.seg_track.h * 0.5, 0.08);
        let notif_tab_label = if notif_count > 0 {
            format!("{} ({})", tr("Notifiche"), notif_count)
        } else {
            tr("Notifiche").to_owned()
        };
        for (rc, label, active, hit) in [
            (
                hdr.tab_clipboard,
                tr("Appunti").to_owned(),
                vm.clipboard_sub_tab == ClipboardSubTab::Clipboard,
                DashboardHit::ClipboardSubTabClipboard,
            ),
            (
                hdr.tab_notifications,
                notif_tab_label,
                vm.clipboard_sub_tab == ClipboardSubTab::Notifications,
                DashboardHit::ClipboardSubTabNotifications,
            ),
        ] {
            let hov = vm.hovered == Some(hit);
            let prs = vm.pressed == Some(hit);
            let r = rc.h * 0.5;
            if active {
                self.fill_and_stroke_rrect(
                    rc,
                    r,
                    if prs { t.accent_bg_hover } else { t.accent_bg },
                    t.accent_border,
                    1.0,
                );
                self.draw_top_rim(rc, r, 0.18);
                self.draw_text(&label, &self.formats.pill_small, rc, t.accent);
            } else {
                if hov || prs {
                    self.fill_rrect(rc, r, if prs { t.tile_press } else { t.tile_hover });
                }
                self.draw_text(
                    &label,
                    &self.formats.pill_small,
                    rc,
                    if hov { t.text_primary } else { t.text_secondary },
                );
            }
            hits.push(HitRegion { rect: rc, hit });
        }

        // 2. Scrollable Viewport (`y: 108..canvas_h - 28`)
        let vp = clipboard_viewport(canvas_w, canvas_h);
        match vm.clipboard_sub_tab {
            ClipboardSubTab::Clipboard => {
                if vm.clipboard_entries.is_empty() && vm.rezume_items.is_empty() {
                    let card_w = vp.w.min(460.0);
                    let card_h = 188.0;
                    let card_x = vp.x + (vp.w - card_w) * 0.5;
                    let card_y = vp.y + ((vp.h - card_h) * 0.38).max(20.0) + slide_y;
                    let empty_rc = DipRect::new(card_x, card_y, card_w, card_h);
                    self.draw_stage_glass_card(empty_rc, 20.0, false);

                    let badge =
                        DipRect::new(card_x + (card_w - 48.0) * 0.5, card_y + 28.0, 48.0, 48.0);
                    self.fill_and_stroke_rrect(badge, 24.0, t.accent_bg, t.accent_border, 1.0);
                    if t.is_glass {
                        self.draw_top_rim(badge, 24.0, 0.22);
                    }
                    self.draw_nav_clipboard_icon(
                        badge.x + badge.w * 0.5,
                        badge.y + badge.h * 0.5,
                        t.accent,
                    );

                    self.draw_text(
                        tr("Nessun appunto recente"),
                        &self.formats.hero_device_name,
                        DipRect::new(card_x + 24.0, card_y + 92.0, card_w - 48.0, 24.0),
                        t.text_primary,
                    );
                    self.draw_text(
                        tr("Copia testo su questo PC o su un dispositivo connesso per vederlo qui"),
                        &self.formats.small_center_wrap,
                        DipRect::new(card_x + 32.0, card_y + 120.0, card_w - 64.0, 44.0),
                        t.text_secondary,
                    );
                } else {
                    let max_scroll = compute_clipboard_tab_max_scroll(
                        vm.clipboard_entries.len(),
                        vm.rezume_items.len(),
                        canvas_w,
                        canvas_h,
                    );
                    let clamped_scroll = vm.clipboard_scroll_y.clamp(0.0, max_scroll);
                    let has_active_client = vm.active_client_name.is_some();

                    rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    let mut cursor_y = vp.y - clamped_scroll + slide_y;

                    // 2a. Incoming ReZume handoff cards (when present)
                    if !vm.rezume_items.is_empty() {
                        if cursor_y + 20.0 >= vp.y - 4.0 && cursor_y <= vp.y + vp.h + 4.0 {
                            self.draw_text(
                                tr("REZUME RICEVUTI"),
                                &self.formats.section,
                                DipRect::new(vp.x + 2.0, cursor_y, vp.w - 4.0, 18.0),
                                t.accent,
                            );
                        }
                        cursor_y += 24.0;

                        for (idx, item) in vm.rezume_items.iter().enumerate() {
                            let card_rc = DipRect::new(vp.x, cursor_y, vp.w, REZUME_CARD_H);
                            cursor_y += REZUME_CARD_H
                                + if idx + 1 < vm.rezume_items.len() {
                                    REZUME_CARD_GAP
                                } else {
                                    0.0
                                };
                            if card_rc.y + card_rc.h < vp.y - 4.0 || card_rc.y > vp.y + vp.h + 4.0
                            {
                                continue;
                            }

                            let open_hit = DashboardHit::OpenRezumeItem(item.index);
                            let copy_hit = DashboardHit::CopyRezumeItem(item.index);
                            let card_hov =
                                vm.hovered == Some(open_hit) || vm.hovered == Some(copy_hit);

                            self.fill_and_stroke_rrect(
                                card_rc,
                                18.0,
                                if card_hov {
                                    t.accent_bg_hover
                                } else {
                                    t.accent_bg
                                },
                                t.accent_border,
                                1.0,
                            );
                            if t.is_glass {
                                self.draw_top_rim(card_rc, 18.0, if card_hov { 0.24 } else { 0.16 });
                            }

                            let lay = compute_rezume_card_layout(card_rc, item.is_safe_url);

                            let tag_rc = DipRect::new(lay.content_x, card_rc.y + 11.0, 62.0, 20.0);
                            self.fill_and_stroke_rrect(
                                tag_rc,
                                10.0,
                                t.accent_bg,
                                t.accent_border,
                                1.0,
                            );
                            self.draw_text(
                                "ReZume",
                                &self.formats.micro_center,
                                tag_rc,
                                t.accent,
                            );

                            let meta_x = tag_rc.x + tag_rc.w + 8.0;
                            let meta_w = (lay.content_x + lay.content_w - meta_x).max(60.0);
                            let meta_txt = if item.time_label.is_empty() {
                                item.source_label.clone()
                            } else {
                                format!("{} · {}", item.source_label, item.time_label)
                            };
                            self.draw_text(
                                &meta_txt,
                                &self.formats.small,
                                DipRect::new(meta_x, card_rc.y + 12.0, meta_w, 18.0),
                                t.text_secondary,
                            );

                            if item.payload_preview.is_empty() {
                                self.draw_text(
                                    &item.title,
                                    &self.formats.setting_label,
                                    DipRect::new(lay.content_x, card_rc.y + 42.0, lay.content_w, 22.0),
                                    t.text_primary,
                                );
                            } else {
                                self.draw_text(
                                    &item.title,
                                    &self.formats.setting_label,
                                    DipRect::new(lay.content_x, card_rc.y + 36.0, lay.content_w, 20.0),
                                    t.text_primary,
                                );
                                self.draw_text(
                                    &item.payload_preview,
                                    &self.formats.small,
                                    DipRect::new(lay.content_x, card_rc.y + 56.0, lay.content_w, 18.0),
                                    t.text_muted,
                                );
                            }

                            if let Some(open_rc) = lay.open_btn {
                                let oh = vm.hovered == Some(open_hit);
                                let op = vm.pressed == Some(open_hit);
                                self.draw_accent_pill_button(
                                    open_rc,
                                    tr("Apri"),
                                    oh,
                                    op,
                                    open_rc.h * 0.5,
                                );
                                if let Some(clipped) = intersect_rects(open_rc, vp) {
                                    hits.push(HitRegion {
                                        rect: clipped,
                                        hit: open_hit,
                                    });
                                }
                            }

                            let ch = vm.hovered == Some(copy_hit);
                            let cp = vm.pressed == Some(copy_hit);
                            self.draw_glass_pill_button(
                                lay.copy_btn,
                                tr("Copia"),
                                ch,
                                cp,
                                lay.copy_btn.h * 0.5,
                            );
                            if let Some(clipped) = intersect_rects(lay.copy_btn, vp) {
                                hits.push(HitRegion {
                                    rect: clipped,
                                    hit: copy_hit,
                                });
                            }
                        }

                        if !vm.clipboard_entries.is_empty() {
                            cursor_y += 16.0;
                        }
                    }

                    // 2b. Clipboard history cards
                    for (idx, entry) in vm.clipboard_entries.iter().enumerate() {
                        let cy = cursor_y + (idx as f32) * (CLIPBOARD_CARD_H + CLIPBOARD_CARD_GAP);
                        let card_rc = DipRect::new(vp.x, cy, vp.w, CLIPBOARD_CARD_H);
                        if card_rc.y + card_rc.h < vp.y - 4.0 || card_rc.y > vp.y + vp.h + 4.0 {
                            continue;
                        }

                        let copy_hit = DashboardHit::CopyClipboardEntry(entry.id);
                        let send_hit = DashboardHit::SendClipboardEntry(entry.id);
                        let rezume_hit = DashboardHit::SendRezumeEntry(entry.id);
                        let open_hit = DashboardHit::OpenClipboardEntryUrl(entry.id);
                        let card_hov = vm.hovered == Some(copy_hit)
                            || vm.hovered == Some(send_hit)
                            || vm.hovered == Some(rezume_hit)
                            || vm.hovered == Some(open_hit);

                        self.draw_stage_glass_card(card_rc, 18.0, card_hov);

                        let lay = compute_clipboard_card_layout(
                            card_rc,
                            has_active_client,
                            entry.is_safe_url,
                        );

                        // Source badge pill + relative timestamp
                        let badge_chars = entry.source_label.chars().count().clamp(6, 24) as f32;
                        let badge_w =
                            (badge_chars * 6.8 + 20.0).clamp(74.0, (lay.content_w - 64.0).max(74.0));
                        let badge_rc = DipRect::new(lay.content_x, card_rc.y + 12.0, badge_w, 22.0);
                        if entry.from_remote {
                            self.fill_and_stroke_rrect(
                                badge_rc,
                                11.0,
                                t.accent_bg,
                                t.accent_border,
                                1.0,
                            );
                            self.draw_text(
                                &entry.source_label,
                                &self.formats.micro_center,
                                badge_rc,
                                t.accent,
                            );
                        } else {
                            self.fill_and_stroke_rrect(
                                badge_rc,
                                11.0,
                                t.tile_rest,
                                t.tile_border,
                                1.0,
                            );
                            self.draw_text(
                                &entry.source_label,
                                &self.formats.micro_center,
                                badge_rc,
                                t.text_secondary,
                            );
                        }

                        let time_x = badge_rc.x + badge_rc.w + 10.0;
                        let time_w = (lay.content_x + lay.content_w - time_x).max(36.0);
                        self.draw_text(
                            &entry.time_label,
                            &self.formats.small,
                            DipRect::new(time_x, card_rc.y + 13.0, time_w, 20.0),
                            t.text_muted,
                        );

                        // Preview text (1–2 wrapped lines, strictly clipped inside card)
                        self.draw_text(
                            &entry.preview,
                            &self.formats.small_wrap,
                            DipRect::new(lay.content_x, card_rc.y + 40.0, lay.content_w, 34.0),
                            t.text_primary,
                        );

                        // Right-side action pills: [Apri] [ReZume →] [Invia] [Copia]
                        if let Some(open_rc) = lay.open_btn {
                            let oh = vm.hovered == Some(open_hit);
                            let op = vm.pressed == Some(open_hit);
                            self.fill_and_stroke_rrect(
                                open_rc,
                                open_rc.h * 0.5,
                                if op || oh {
                                    t.accent_bg_hover
                                } else {
                                    t.accent_bg
                                },
                                t.accent_border,
                                1.0,
                            );
                            if t.is_glass {
                                self.draw_top_rim(open_rc, open_rc.h * 0.5, if oh { 0.20 } else { 0.12 });
                            }
                            self.draw_text(
                                tr("Apri"),
                                &self.formats.pill_small,
                                open_rc,
                                t.accent,
                            );
                            if let Some(clipped) = intersect_rects(open_rc, vp) {
                                hits.push(HitRegion {
                                    rect: clipped,
                                    hit: open_hit,
                                });
                            }
                        }

                        if let Some(rz_rc) = lay.rezume_btn {
                            let rh = vm.hovered == Some(rezume_hit);
                            let rp = vm.pressed == Some(rezume_hit);
                            self.fill_and_stroke_rrect(
                                rz_rc,
                                rz_rc.h * 0.5,
                                if rp || rh {
                                    t.accent_bg_hover
                                } else {
                                    t.accent_bg
                                },
                                t.accent_border,
                                1.0,
                            );
                            if t.is_glass {
                                self.draw_top_rim(rz_rc, rz_rc.h * 0.5, if rh { 0.22 } else { 0.12 });
                            }
                            self.draw_text(
                                tr("ReZume →"),
                                &self.formats.pill_small,
                                rz_rc,
                                t.accent,
                            );
                            if let Some(clipped) = intersect_rects(rz_rc, vp) {
                                hits.push(HitRegion {
                                    rect: clipped,
                                    hit: rezume_hit,
                                });
                            }
                        }

                        if let Some(send_rc) = lay.send_btn {
                            let sh = vm.hovered == Some(send_hit);
                            let sp = vm.pressed == Some(send_hit);
                            self.draw_accent_pill_button(
                                send_rc,
                                tr("Invia"),
                                sh,
                                sp,
                                send_rc.h * 0.5,
                            );
                            if let Some(clipped) = intersect_rects(send_rc, vp) {
                                hits.push(HitRegion {
                                    rect: clipped,
                                    hit: send_hit,
                                });
                            }
                        }

                        let ch = vm.hovered == Some(copy_hit);
                        let cp = vm.pressed == Some(copy_hit);
                        self.draw_glass_pill_button(
                            lay.copy_btn,
                            tr("Copia"),
                            ch,
                            cp,
                            lay.copy_btn.h * 0.5,
                        );
                        if let Some(clipped) = intersect_rects(lay.copy_btn, vp) {
                            hits.push(HitRegion {
                                rect: clipped,
                                hit: copy_hit,
                            });
                        }
                    }
                    rt.PopAxisAlignedClip();
                    self.draw_scrollbar(vp, clamped_scroll, max_scroll);
                }
            }
            ClipboardSubTab::Notifications => {
                if vm.bridged_notifications.is_empty() {
                    let show_link_cta = !vm.phone.connected;
                    let card_w = vp.w.min(480.0);
                    let card_h = if show_link_cta { 236.0 } else { 196.0 };
                    let card_x = vp.x + (vp.w - card_w) * 0.5;
                    let card_y = vp.y + ((vp.h - card_h) * 0.36).max(16.0) + slide_y;
                    let empty_rc = DipRect::new(card_x, card_y, card_w, card_h);
                    self.draw_stage_glass_card(empty_rc, 20.0, false);

                    let badge =
                        DipRect::new(card_x + (card_w - 48.0) * 0.5, card_y + 24.0, 48.0, 48.0);
                    self.fill_and_stroke_rrect(badge, 24.0, t.accent_bg, t.accent_border, 1.0);
                    if t.is_glass {
                        self.draw_top_rim(badge, 24.0, 0.22);
                    }
                    self.draw_nav_bell_icon(
                        badge.x + badge.w * 0.5,
                        badge.y + badge.h * 0.5,
                        t.accent,
                    );

                    self.draw_text(
                        tr("Nessuna notifica dal telefono"),
                        &self.formats.hero_device_name,
                        DipRect::new(card_x + 24.0, card_y + 84.0, card_w - 48.0, 24.0),
                        t.text_primary,
                    );
                    self.draw_text(
                        tr("Collega il tuo Android e attiva il Bridge Notifiche nelle impostazioni dell'app"),
                        &self.formats.small_center_wrap,
                        DipRect::new(card_x + 32.0, card_y + 112.0, card_w - 64.0, 48.0),
                        t.text_secondary,
                    );

                    if show_link_cta {
                        let cta_w = 180.0_f32.min(card_w - 48.0);
                        let cta_rc = DipRect::new(
                            card_x + (card_w - cta_w) * 0.5,
                            card_y + 176.0,
                            cta_w,
                            36.0,
                        );
                        let hit = DashboardHit::NavSelect(NavView::Phone);
                        self.draw_accent_pill_button(
                            cta_rc,
                            tr("Collega telefono"),
                            vm.hovered == Some(hit),
                            vm.pressed == Some(hit),
                            cta_rc.h * 0.5,
                        );
                        if let Some(clipped) = intersect_rects(cta_rc, vp) {
                            hits.push(HitRegion { rect: clipped, hit });
                        }
                    }
                } else {
                    let max_scroll = compute_notifications_max_scroll(
                        vm.bridged_notifications.len(),
                        canvas_w,
                        canvas_h,
                    );
                    let clamped_scroll = vm.notifications_scroll_y.clamp(0.0, max_scroll);

                    rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    for (idx, notif) in vm.bridged_notifications.iter().enumerate() {
                        let cy = vp.y - clamped_scroll
                            + slide_y
                            + (idx as f32) * (NOTIFICATION_CARD_H + NOTIFICATION_CARD_GAP);
                        let card_rc = DipRect::new(vp.x, cy, vp.w, NOTIFICATION_CARD_H);
                        if card_rc.y + card_rc.h < vp.y - 4.0 || card_rc.y > vp.y + vp.h + 4.0 {
                            continue;
                        }

                        let mute_hit = DashboardHit::MuteNotificationApp(notif.index);
                        let reply_hit = DashboardHit::ReplyNotification(notif.index);
                        let dismiss_hit = DashboardHit::DismissNotification(notif.index);
                        let card_hov = vm.hovered == Some(mute_hit)
                            || vm.hovered == Some(reply_hit)
                            || vm.hovered == Some(dismiss_hit);

                        self.draw_stage_glass_card(card_rc, 18.0, card_hov);

                        let lay = compute_notification_card_layout(card_rc);

                        // Real 36x36 WIC PNG app icon on the left (fallback rounded monogram badge)
                        let icon_rc = DipRect::new(card_rc.x + 16.0, card_rc.y + 18.0, 36.0, 36.0);
                        if let Some(Some(bmp)) =
                            self.app_icon_bitmaps.get(notif.package_name.trim())
                        {
                            rt.DrawBitmap(
                                bmp,
                                Some(&icon_rc.to_d2d()),
                                1.0,
                                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                None,
                            );
                        } else {
                            self.fill_and_stroke_rrect(
                                icon_rc,
                                10.0,
                                t.accent_bg,
                                t.accent_border,
                                1.0,
                            );
                            let mono: String = notif
                                .app_name
                                .chars()
                                .find(|c| c.is_alphanumeric())
                                .unwrap_or('A')
                                .to_uppercase()
                                .collect();
                            self.draw_text(
                                &mono,
                                &self.formats.body_center_bold,
                                icon_rc,
                                t.accent,
                            );
                        }

                        // Top row: `app_name` accent glass pill + `source_device` + relative time
                        let app_chars = notif.app_name.chars().count().clamp(5, 22) as f32;
                        let app_w =
                            (app_chars * 6.8 + 20.0).clamp(64.0, (lay.content_w - 96.0).max(64.0));
                        let app_rc = DipRect::new(lay.content_x, card_rc.y + 12.0, app_w, 22.0);
                        self.fill_and_stroke_rrect(
                            app_rc,
                            11.0,
                            t.accent_bg,
                            t.accent_border,
                            1.0,
                        );
                        self.draw_text(
                            &notif.app_name,
                            &self.formats.micro_center,
                            app_rc,
                            t.accent,
                        );

                        let meta_x = app_rc.x + app_rc.w + 10.0;
                        let meta_w = (lay.content_x + lay.content_w - meta_x).max(48.0);
                        let meta_txt = if notif.source_device.is_empty() {
                            notif.time_label.clone()
                        } else if notif.time_label.is_empty() {
                            notif.source_device.clone()
                        } else {
                            format!("{} · {}", notif.source_device, notif.time_label)
                        };
                        self.draw_text(
                            &meta_txt,
                            &self.formats.small,
                            DipRect::new(meta_x, card_rc.y + 13.0, meta_w, 20.0),
                            t.text_muted,
                        );

                        // Title (SemiBold) + 1-2 lines body (strictly clipped anti-overflow)
                        self.draw_text(
                            &notif.title,
                            &self.formats.setting_label,
                            lay.title_rc,
                            t.text_primary,
                        );
                        if !notif.body.is_empty() {
                            self.draw_text(
                                &notif.body,
                                &self.formats.small_wrap,
                                lay.body_rc,
                                t.text_secondary,
                            );
                        }

                        // Action pills: [Silenzia/Riattiva] [Rispondi] [Ignora]
                        let mh = vm.hovered == Some(mute_hit);
                        let mp = vm.pressed == Some(mute_hit);
                        let mute_label = if notif.is_app_muted {
                            tr("Riattiva")
                        } else {
                            tr("Silenzia")
                        };
                        self.fill_and_stroke_rrect(
                            lay.mute_btn,
                            lay.mute_btn.h * 0.5,
                            if notif.is_app_muted {
                                if mp {
                                    t.amber_bg_press
                                } else if mh {
                                    t.amber_bg_hover
                                } else {
                                    t.amber_bg
                                }
                            } else if mp {
                                t.tile_press
                            } else if mh {
                                t.tile_hover
                            } else {
                                t.tile_rest
                            },
                            if notif.is_app_muted {
                                t.amber_border
                            } else if mh {
                                t.tile_border_hover
                            } else {
                                t.tile_border
                            },
                            1.0,
                        );
                        if t.is_glass {
                            self.draw_top_rim(
                                lay.mute_btn,
                                lay.mute_btn.h * 0.5,
                                if mh { 0.14 } else { 0.08 },
                            );
                        }
                        self.draw_text(
                            mute_label,
                            &self.formats.pill_small,
                            lay.mute_btn,
                            if notif.is_app_muted {
                                t.amber_text
                            } else if mh {
                                t.text_primary
                            } else {
                                t.text_secondary
                            },
                        );
                        if let Some(clipped) = intersect_rects(lay.mute_btn, vp) {
                            hits.push(HitRegion {
                                rect: clipped,
                                hit: mute_hit,
                            });
                        }

                        let rh = vm.hovered == Some(reply_hit);
                        let rp = vm.pressed == Some(reply_hit);
                        self.draw_accent_pill_button(
                            lay.reply_btn,
                            tr("Rispondi"),
                            rh,
                            rp,
                            lay.reply_btn.h * 0.5,
                        );
                        if let Some(clipped) = intersect_rects(lay.reply_btn, vp) {
                            hits.push(HitRegion {
                                rect: clipped,
                                hit: reply_hit,
                            });
                        }

                        let dh = vm.hovered == Some(dismiss_hit);
                        let dp = vm.pressed == Some(dismiss_hit);
                        self.fill_and_stroke_rrect(
                            lay.dismiss_btn,
                            lay.dismiss_btn.h * 0.5,
                            if dp {
                                t.red_bg_hover
                            } else if dh {
                                t.red_bg
                            } else {
                                t.tile_rest
                            },
                            if dh {
                                t.red_border
                            } else {
                                t.tile_border
                            },
                            1.0,
                        );
                        if t.is_glass {
                            self.draw_top_rim(
                                lay.dismiss_btn,
                                lay.dismiss_btn.h * 0.5,
                                if dh { 0.16 } else { 0.08 },
                            );
                        }
                        self.draw_text(
                            tr("Ignora"),
                            &self.formats.pill_small,
                            lay.dismiss_btn,
                            if dh { t.red_text } else { t.text_secondary },
                        );
                        if let Some(clipped) = intersect_rects(lay.dismiss_btn, vp) {
                            hits.push(HitRegion {
                                rect: clipped,
                                hit: dismiss_hit,
                            });
                        }
                    }
                    rt.PopAxisAlignedClip();
                    self.draw_scrollbar(vp, clamped_scroll, max_scroll);
                }
            }
        }

        // 3. Subtle Animated Feedback Toast at bottom of stage
        if !vm.clipboard_feedback.is_empty() {
            let tt = vm.anim.toast_t.clamp(0.0, 1.0);
            let toast_slide = (1.0 - tt) * 5.0;
            let base_c = if vm.clipboard_feedback_is_err {
                t.red_text
            } else {
                t.accent
            };
            let toast_c = D2D1_COLOR_F {
                a: base_c.a * tt.clamp(0.08, 1.0),
                ..base_c
            };
            self.draw_text(
                &vm.clipboard_feedback,
                &self.formats.small,
                DipRect::new(sx, canvas_h - 24.0 + toast_slide, sw, 20.0),
                toast_c,
            );
        }
    }

    // ── Main Stage: `NavView::Activity` (Unified Chronological Feed) ──────────────────────────

    unsafe fn draw_activity_stage(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let (sx, sw) = stage_content_bounds(canvas_w);
        let slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;

        // 1. Header
        self.draw_text(
            "Activity",
            &self.formats.stage_title,
            DipRect::new(sx, STAGE_HEADER_TOP, 220.0, 34.0),
            t.text_primary,
        );
        self.draw_text(
            tr("Cronologia unificata di Appunti, Notifiche, File e Drop"),
            &self.formats.small,
            DipRect::new(sx, STAGE_HEADER_TOP + 34.0, sw * 0.65, 20.0),
            t.text_secondary,
        );
        if !vm.activity_feedback.is_empty() {
            self.draw_text(
                &vm.activity_feedback,
                &self.formats.small_right,
                DipRect::new(sx + sw * 0.48, STAGE_HEADER_TOP + 12.0, sw * 0.52, 24.0),
                if vm.activity_feedback_is_err {
                    t.red_text
                } else {
                    t.green_text
                },
            );
        }

        // 2. Filter Pills (`Tutti` | `Appunti` | `Notifiche` | `File` | `Drop`) + Search Pill
        let search_rc = activity_search_box_rect(canvas_w);
        let filters = [
            (ActivityFilter::All, tr("Tutti")),
            (ActivityFilter::Clipboard, tr("Appunti")),
            (ActivityFilter::Notification, tr("Notifiche")),
            (ActivityFilter::File, tr("File")),
            (ActivityFilter::Drop, "Drop"),
        ];
        let mut fx = sx;
        let max_fx = search_rc.x - 10.0;
        for (filter, label) in filters {
            let pw = (label.chars().count() as f32 * 7.2 + 24.0).clamp(58.0, 96.0);
            if fx + pw > max_fx {
                break;
            }
            let prc = DipRect::new(fx, ACTIVITY_FILTER_Y + 2.0, pw, 32.0);
            let hit = DashboardHit::ActivityFilterSelect(filter);
            let active = vm.activity_filter == filter;
            let hov = vm.hovered == Some(hit);
            self.draw_settings_pill(prc, label, active, hov);
            hits.push(HitRegion { rect: prc, hit });
            fx += pw + 6.0;
        }

        let has_opaque_edit = vm.activity_search_focused || !vm.activity_query.is_empty();
        self.draw_search_pill(search_rc, vm.activity_search_focused, has_opaque_edit);
        self.draw_icon_search(
            search_rc.x + 16.0,
            search_rc.y + search_rc.h * 0.5,
            if vm.activity_search_focused {
                t.accent
            } else {
                t.text_secondary
            },
        );
        if vm.activity_query.is_empty() && !vm.activity_search_focused {
            self.draw_text(
                tr("Filtra attività..."),
                &self.formats.small,
                DipRect::new(search_rc.x + 30.0, search_rc.y, search_rc.w - 42.0, search_rc.h),
                t.text_muted,
            );
        }
        hits.push(HitRegion {
            rect: search_rc,
            hit: DashboardHit::ActivityFocusSearch,
        });
        if !vm.activity_query.is_empty() {
            let clr_rc = DipRect::new(
                search_rc.x + search_rc.w - 28.0,
                search_rc.y + (search_rc.h - 22.0) * 0.5,
                22.0,
                22.0,
            );
            let hov = vm.hovered == Some(DashboardHit::ActivityClearSearch);
            self.fill_rrect(
                clr_rc,
                11.0,
                if hov { t.tile_hover } else { t.tile_rest },
            );
            self.draw_icon_close(
                clr_rc.x + 11.0,
                clr_rc.y + 11.0,
                if hov { t.text_primary } else { t.text_secondary },
            );
            hits.push(HitRegion {
                rect: clr_rc,
                hit: DashboardHit::ActivityClearSearch,
            });
        }

        // 3. Scrollable Activity Feed
        let vp = activity_viewport(canvas_w, canvas_h);
        if vm.activity_items.is_empty() {
            let card_w = vp.w.min(460.0);
            let card_h = 174.0;
            let empty_rc = DipRect::new(
                vp.x + (vp.w - card_w) * 0.5,
                vp.y + ((vp.h - card_h) * 0.36).max(16.0) + slide_y,
                card_w,
                card_h,
            );
            self.draw_stage_glass_card(empty_rc, 20.0, false);
            let badge = DipRect::new(empty_rc.x + (card_w - 46.0) * 0.5, empty_rc.y + 24.0, 46.0, 46.0);
            self.fill_and_stroke_rrect(badge, 23.0, t.accent_bg, t.accent_border, 1.0);
            self.draw_nav_activity_icon(badge.x + 23.0, badge.y + 23.0, t.accent);
            self.draw_text(
                tr("Nessuna attività recente"),
                &self.formats.hero_device_name,
                DipRect::new(empty_rc.x + 24.0, empty_rc.y + 84.0, card_w - 48.0, 24.0),
                t.text_primary,
            );
            self.draw_text(
                tr("Appunti, notifiche, file e messaggi Drop appariranno qui in ordine cronologico"),
                &self.formats.small_center_wrap,
                DipRect::new(empty_rc.x + 28.0, empty_rc.y + 112.0, card_w - 56.0, 44.0),
                t.text_secondary,
            );
            return;
        }

        let max_scroll = compute_activity_max_scroll(vm.activity_items.len(), canvas_w, canvas_h);
        let clamped_scroll = vm.activity_scroll_y.clamp(0.0, max_scroll);
        rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let mut cy = vp.y - clamped_scroll + slide_y;

        for item in &vm.activity_items {
            let row_rc = DipRect::new(vp.x, cy, vp.w, ACTIVITY_ROW_H);
            if row_rc.y + row_rc.h >= vp.y - 4.0 && row_rc.y <= vp.y + vp.h + 4.0 {
                let copy_hit = DashboardHit::ActivityCopyItem(item.index);
                let hov = vm.hovered == Some(copy_hit);
                self.draw_stage_glass_card(row_rc, 16.0, hov);

                let (cat_rgb, cat_label) = match item.kind {
                    ActivityKind::Clipboard => ((0x10u8, 0xB9u8, 0x81u8), tr("Appunti")),
                    ActivityKind::Notification => ((0x0A, 0x84, 0xFF), tr("Notifiche")),
                    ActivityKind::File => ((0xF5, 0x9E, 0x0B), tr("File")),
                    ActivityKind::Drop => ((0x8B, 0x5C, 0xF6), "Drop"),
                    ActivityKind::Call => ((0xF4, 0x3F, 0x5E), tr("Chiamata")),
                };
                let badge = DipRect::new(row_rc.x + 14.0, row_rc.y + 16.0, 36.0, 36.0);
                self.fill_rrect(badge, 12.0, rgba(cat_rgb.0, cat_rgb.1, cat_rgb.2, 0.16));
                let ic_col = rgb(cat_rgb.0, cat_rgb.1, cat_rgb.2);
                match item.kind {
                    ActivityKind::Clipboard => {
                        self.draw_nav_clipboard_icon(badge.x + 18.0, badge.y + 18.0, ic_col)
                    }
                    ActivityKind::Notification => {
                        self.draw_nav_bell_icon(badge.x + 18.0, badge.y + 18.0, ic_col)
                    }
                    ActivityKind::Drop => {
                        self.draw_nav_drop_icon(badge.x + 18.0, badge.y + 18.0, ic_col)
                    }
                    _ => self.draw_nav_activity_icon(badge.x + 18.0, badge.y + 18.0, ic_col),
                }

                let right_reserved = if item.has_copy { 96.0 } else { 16.0 };
                let text_x = row_rc.x + 62.0;
                let text_w = (row_rc.w - 62.0 - right_reserved).max(140.0);
                self.draw_text(
                    &item.title,
                    &self.formats.setting_label,
                    DipRect::new(text_x, row_rc.y + 10.0, text_w, 20.0),
                    t.text_primary,
                );
                let sub = if item.subtitle.is_empty() {
                    format!("{cat_label} · {} · {}", item.source_device, item.time_label)
                } else {
                    format!(
                        "{} · {} · {}",
                        item.subtitle, item.source_device, item.time_label
                    )
                };
                self.draw_text(
                    &sub,
                    &self.formats.small,
                    DipRect::new(text_x, row_rc.y + 34.0, text_w, 20.0),
                    t.text_secondary,
                );

                if item.has_copy {
                    let btn_rc = DipRect::new(row_rc.x + row_rc.w - 84.0, row_rc.y + 19.0, 70.0, 30.0);
                    self.draw_glass_pill_button(
                        btn_rc,
                        tr("Copia"),
                        vm.hovered == Some(copy_hit),
                        vm.pressed == Some(copy_hit),
                        15.0,
                    );
                    if let Some(clipped) = intersect_rects(btn_rc, vp) {
                        hits.push(HitRegion {
                            rect: clipped,
                            hit: copy_hit,
                        });
                    }
                }
            }
            cy += ACTIVITY_ROW_H + ACTIVITY_ROW_GAP;
        }
        rt.PopAxisAlignedClip();
        self.draw_scrollbar(vp, clamped_scroll, max_scroll);
    }

    // ── Main Stage: `NavView::Drop` (Cross-Device Unified Conversation) ───────────────────────

    unsafe fn draw_drop_stage(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let (sx, sw) = stage_content_bounds(canvas_w);
        let slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;

        // 1. Header: `"Drop"` + `"A: Tutti"` pill + optional `Cancella tutto`
        self.draw_text(
            "Drop",
            &self.formats.stage_title,
            DipRect::new(sx, STAGE_HEADER_TOP, 110.0, 34.0),
            t.text_primary,
        );
        let target_pill = DipRect::new(sx + 104.0, STAGE_HEADER_TOP + 5.0, 96.0, 26.0);
        self.fill_and_stroke_rrect(target_pill, 13.0, t.accent_bg, t.accent_border, 1.0);
        self.draw_text(tr("A: Tutti"), &self.formats.pill_small, target_pill, t.accent);

        if vm.active_client_name.is_none() && !vm.drop_entries.is_empty() {
            let link_rc = DipRect::new(
                target_pill.x + target_pill.w + 8.0,
                STAGE_HEADER_TOP + 5.0,
                142.0,
                26.0,
            );
            let hit = DashboardHit::NavSelect(NavView::Phone);
            self.draw_glass_pill_button(
                link_rc,
                tr("Collega telefono"),
                vm.hovered == Some(hit),
                vm.pressed == Some(hit),
                13.0,
            );
            hits.push(HitRegion { rect: link_rc, hit });
        }

        self.draw_text(
            tr("Invia note, link e file istantaneamente a tutti i tuoi dispositivi connessi"),
            &self.formats.small,
            DipRect::new(sx, STAGE_HEADER_TOP + 36.0, sw * 0.68, 20.0),
            t.text_secondary,
        );

        if !vm.drop_entries.is_empty() {
            let clr_rc = DipRect::new(sx + sw - 116.0, STAGE_HEADER_TOP + 4.0, 116.0, 30.0);
            let hit = DashboardHit::DropClearAll;
            let hov = vm.hovered == Some(hit);
            let prs = vm.pressed == Some(hit);
            self.fill_and_stroke_rrect(
                clr_rc,
                15.0,
                if prs {
                    t.red_bg_hover
                } else if hov {
                    t.red_bg
                } else {
                    t.tile_rest
                },
                if hov { t.red_border } else { t.tile_border },
                1.0,
            );
            self.draw_text(
                tr("Cancella tutto"),
                &self.formats.pill_small,
                clr_rc,
                if hov { t.red_text } else { t.text_secondary },
            );
            hits.push(HitRegion { rect: clr_rc, hit });
        }

        if !vm.drop_feedback.is_empty() {
            self.draw_text(
                &vm.drop_feedback,
                &self.formats.small_right,
                DipRect::new(sx + sw * 0.45, STAGE_HEADER_TOP + 36.0, sw * 0.55, 20.0),
                if vm.drop_feedback_is_err {
                    t.red_text
                } else {
                    t.green_text
                },
            );
        }

        // 2. Scrollable Conversation Viewport
        let vp = drop_viewport(canvas_w, canvas_h);
        if vm.drop_entries.is_empty() {
            let show_link_cta = vm.active_client_name.is_none();
            let card_w = vp.w.min(460.0);
            let card_h = if show_link_cta { 224.0 } else { 176.0 };
            let empty_rc = DipRect::new(
                vp.x + (vp.w - card_w) * 0.5,
                vp.y + ((vp.h - card_h) * 0.36).max(12.0) + slide_y,
                card_w,
                card_h,
            );
            self.draw_stage_glass_card(empty_rc, 20.0, false);
            let badge = DipRect::new(empty_rc.x + (card_w - 46.0) * 0.5, empty_rc.y + 22.0, 46.0, 46.0);
            self.fill_and_stroke_rrect(badge, 23.0, t.accent_bg, t.accent_border, 1.0);
            self.draw_nav_drop_icon(badge.x + 23.0, badge.y + 23.0, t.accent);
            self.draw_text(
                tr("Nessun messaggio Drop"),
                &self.formats.hero_device_name,
                DipRect::new(empty_rc.x + 24.0, empty_rc.y + 80.0, card_w - 48.0, 24.0),
                t.text_primary,
            );
            self.draw_text(
                tr("Scrivi un messaggio qui sotto o allega un file per condividerlo con i tuoi dispositivi"),
                &self.formats.small_center_wrap,
                DipRect::new(empty_rc.x + 28.0, empty_rc.y + 108.0, card_w - 56.0, 44.0),
                t.text_secondary,
            );
            if show_link_cta {
                let cta_w = 176.0_f32.min(card_w - 48.0);
                let cta_rc = DipRect::new(
                    empty_rc.x + (card_w - cta_w) * 0.5,
                    empty_rc.y + 166.0,
                    cta_w,
                    34.0,
                );
                let hit = DashboardHit::NavSelect(NavView::Phone);
                self.draw_glass_pill_button(
                    cta_rc,
                    tr("Collega telefono"),
                    vm.hovered == Some(hit),
                    vm.pressed == Some(hit),
                    cta_rc.h * 0.5,
                );
                if let Some(clipped) = intersect_rects(cta_rc, vp) {
                    hits.push(HitRegion { rect: clipped, hit });
                }
            }
        } else {
            let max_scroll = compute_drop_max_scroll(vm.drop_entries.len(), canvas_w, canvas_h);
            let clamped_scroll = vm.drop_scroll_y.clamp(0.0, max_scroll);
            rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let mut cy = vp.y - clamped_scroll + slide_y;

            for entry in &vm.drop_entries {
                let bubble_w = (vp.w * 0.78).clamp(320.0, 560.0);
                let bx = if entry.from_self {
                    vp.x + vp.w - bubble_w
                } else {
                    vp.x
                };
                let brc = DipRect::new(bx, cy, bubble_w, DROP_BUBBLE_H);
                if brc.y + brc.h >= vp.y - 4.0 && brc.y <= vp.y + vp.h + 4.0 {
                    let (bg, border) = if entry.from_self {
                        (t.bubble_self_bg, t.bubble_self_border)
                    } else {
                        (t.bubble_peer_bg, t.bubble_peer_border)
                    };
                    self.fill_and_stroke_rrect(brc, 16.0, bg, border, 1.0);
                    self.draw_top_rim(brc, 16.0, 0.12);

                    let kind_tag = match entry.kind {
                        AetherDropKind::Text => "",
                        AetherDropKind::Link => " · Link",
                        AetherDropKind::FileNotice => " · File",
                        AetherDropKind::ImageNotice => " · Immagine",
                    };
                    let header_line = format!(
                        "{}{} · {}",
                        entry.sender_device, kind_tag, entry.time_label
                    );
                    self.draw_text(
                        &header_line,
                        &self.formats.small,
                        DipRect::new(brc.x + 14.0, brc.y + 8.0, brc.w - 156.0, 18.0),
                        if entry.from_self { t.accent } else { t.text_secondary },
                    );

                    // Action pills on top-right of bubble (`Copia` + optional `Apri`)
                    let copy_hit = DashboardHit::DropCopyEntry(entry.index);
                    let copy_rc = DipRect::new(brc.x + brc.w - 72.0, brc.y + 8.0, 60.0, 24.0);
                    self.draw_glass_pill_button(
                        copy_rc,
                        tr("Copia"),
                        vm.hovered == Some(copy_hit),
                        vm.pressed == Some(copy_hit),
                        12.0,
                    );
                    if let Some(clipped) = intersect_rects(copy_rc, vp) {
                        hits.push(HitRegion {
                            rect: clipped,
                            hit: copy_hit,
                        });
                    }

                    if entry.is_safe_url {
                        let open_hit = DashboardHit::DropOpenLink(entry.index);
                        let open_rc = DipRect::new(copy_rc.x - 62.0, brc.y + 8.0, 56.0, 24.0);
                        self.draw_accent_outline_button(
                            open_rc,
                            tr("Apri"),
                            vm.hovered == Some(open_hit),
                            vm.pressed == Some(open_hit),
                        );
                        if let Some(clipped) = intersect_rects(open_rc, vp) {
                            hits.push(HitRegion {
                                rect: clipped,
                                hit: open_hit,
                            });
                        }
                    }

                    let body_txt = match (&entry.file_name, &entry.file_size_label) {
                        (Some(fname), Some(sz)) if entry.text.trim().is_empty() => {
                            format!("{fname} ({sz})")
                        }
                        (Some(fname), Some(sz)) => format!("{fname} ({sz}) — {}", entry.text),
                        (Some(fname), None) if entry.text.trim().is_empty() => fname.clone(),
                        _ => entry.text.clone(),
                    };
                    self.draw_text(
                        &body_txt,
                        &self.formats.small_wrap,
                        DipRect::new(brc.x + 14.0, brc.y + 34.0, brc.w - 28.0, brc.h - 42.0),
                        t.text_primary,
                    );
                }
                cy += DROP_BUBBLE_H + DROP_BUBBLE_GAP;
            }
            rt.PopAxisAlignedClip();
            self.draw_scrollbar(vp, clamped_scroll, max_scroll);
        }

        // 3. Bottom Composer Bar (`+ File` + DPI-safe `EDIT` input box + `Invia` CTA)
        let bar = drop_input_bar_rect(canvas_w, canvas_h);
        self.draw_stage_glass_card(bar, 18.0, false);

        let file_btn = DipRect::new(bar.x + 8.0, bar.y + 8.0, 82.0, bar.h - 16.0);
        self.draw_glass_pill_button(
            file_btn,
            tr("+ File"),
            vm.hovered == Some(DashboardHit::DropAttachFile),
            vm.pressed == Some(DashboardHit::DropAttachFile),
            (bar.h - 16.0) * 0.5,
        );
        hits.push(HitRegion {
            rect: file_btn,
            hit: DashboardHit::DropAttachFile,
        });

        let send_btn = DipRect::new(bar.x + bar.w - 94.0, bar.y + 8.0, 86.0, bar.h - 16.0);
        self.draw_accent_pill_button(
            send_btn,
            tr("Invia"),
            vm.hovered == Some(DashboardHit::DropSend),
            vm.pressed == Some(DashboardHit::DropSend),
            (bar.h - 16.0) * 0.5,
        );
        hits.push(HitRegion {
            rect: send_btn,
            hit: DashboardHit::DropSend,
        });

        let input_rc = DipRect::new(
            file_btn.x + file_btn.w + 8.0,
            bar.y + 8.0,
            (send_btn.x - (file_btn.x + file_btn.w) - 16.0).max(120.0),
            bar.h - 16.0,
        );
        let has_edit = vm.drop_input_focused || !vm.drop_input_text.is_empty();
        self.draw_search_pill(input_rc, vm.drop_input_focused, has_edit);
        if vm.drop_input_text.is_empty() && !vm.drop_input_focused {
            self.draw_text(
                tr("Scrivi un messaggio o incolla un link per Drop..."),
                &self.formats.small,
                DipRect::new(input_rc.x + 14.0, input_rc.y, input_rc.w - 28.0, input_rc.h),
                t.text_muted,
            );
        }
        hits.push(HitRegion {
            rect: input_rc,
            hit: DashboardHit::DropFocusInput,
        });
    }

    // ── Main Stage: `NavView::Share` (`Condividi questo PC` + Zero-Install QR Share) ─────────

    unsafe fn draw_qr_matrix(&self, qr: &QrCode, qr_x: f32, qr_y: f32, qr_size: f32) {
        let rt = &self.rt;
        const QUIET: usize = 4;
        let total_mods = qr.size + QUIET * 2;
        let mod_dip = ((qr_size as usize) / total_mods).max(2);
        let render_px = (total_mods * mod_dip) as f32;
        let ox = (qr_x + (qr_size - render_px) * 0.5).floor();
        let oy = (qr_y + (qr_size - render_px) * 0.5).floor();

        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        if let Ok(white_b) = solid(rt, C_WHITE) {
            rt.FillRectangle(
                &D2D_RECT_F {
                    left: ox,
                    top: oy,
                    right: ox + render_px,
                    bottom: oy + render_px,
                },
                &white_b,
            );
        }
        if let Ok(black_b) = solid(rt, C_BLACK) {
            let m = mod_dip as f32;
            for y in 0..qr.size {
                let top = oy + ((y + QUIET) as f32) * m;
                let mut x = 0usize;
                while x < qr.size {
                    if qr.get(x, y) {
                        let start_x = x;
                        while x < qr.size && qr.get(x, y) {
                            x += 1;
                        }
                        let left = ox + ((start_x + QUIET) as f32) * m;
                        let right = ox + ((x + QUIET) as f32) * m;
                        rt.FillRectangle(
                            &D2D_RECT_F {
                                left,
                                top,
                                right,
                                bottom: top + m,
                            },
                            &black_b,
                        );
                    } else {
                        x += 1;
                    }
                }
            }
        }
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    }

    unsafe fn draw_phone_stage(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let (sx, sw) = stage_content_bounds(canvas_w);
        let slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;
        let phone = &vm.phone;

        // 1. Header: Title + Device subtitle + Segmented Tabs (`Foto | Messaggi | Contatti | App`) + `Aggiorna`
        let refresh_w = 92.0_f32;
        let seg_w = 340.0_f32;
        let refresh_rc = DipRect::new(sx + sw - refresh_w, STAGE_HEADER_TOP + 6.0, refresh_w, 32.0);
        let seg_track = DipRect::new(refresh_rc.x - seg_w - 10.0, STAGE_HEADER_TOP + 6.0, seg_w, 32.0);
        let title_w = (seg_track.x - sx - 12.0).max(110.0);

        self.draw_text(
            tr("Telefono"),
            &self.formats.stage_title,
            DipRect::new(sx, STAGE_HEADER_TOP, title_w, 34.0),
            t.text_primary,
        );
        let sub_text = if !phone.feedback.is_empty() {
            phone.feedback.clone()
        } else if phone.connected {
            pick(
                format!("Collegato a {} · Foto, SMS, Contatti e App", phone.device_name),
                format!("Connected to {} · Photos, SMS, Contacts & Apps", phone.device_name),
            )
        } else {
            tr("Connetti il tuo telefono Android per accedere a foto, SMS e contatti").to_owned()
        };
        let sub_color = if !phone.feedback.is_empty() {
            if phone.feedback_is_err {
                t.red_text
            } else {
                t.green_text
            }
        } else {
            t.text_secondary
        };
        self.draw_text(
            &sub_text,
            &self.formats.small,
            DipRect::new(sx, STAGE_HEADER_TOP + 34.0, sw, 20.0),
            sub_color,
        );

        // Segmented sub-tab switcher (`Foto | Messaggi | Contatti | App`)
        self.fill_and_stroke_rrect(
            seg_track,
            seg_track.h * 0.5,
            t.track_recessed,
            t.tile_border,
            1.0,
        );
        self.draw_top_rim(seg_track, seg_track.h * 0.5, 0.08);
        let tab_rects = split_pill_rects(seg_track, &[0.95, 1.15, 1.05, 0.85]);
        let tab_specs = [
            (PhoneSubTab::Photos, tr("Foto")),
            (PhoneSubTab::Messages, tr("Messaggi")),
            (PhoneSubTab::Contacts, tr("Contatti")),
            (PhoneSubTab::Apps, tr("App")),
        ];
        for ((tab, label), rc) in tab_specs.into_iter().zip(tab_rects) {
            let hit = DashboardHit::PhoneSubTabSelect(tab);
            let active = phone.sub_tab == tab;
            let hov = vm.hovered == Some(hit);
            let prs = vm.pressed == Some(hit);
            let r = rc.h * 0.5;
            if active {
                self.fill_and_stroke_rrect(
                    rc,
                    r,
                    if prs { t.accent_bg_hover } else { t.accent_bg },
                    t.accent_border,
                    1.0,
                );
                self.draw_top_rim(rc, r, 0.16);
                self.draw_text(label, &self.formats.pill_small, rc, t.accent);
            } else {
                if hov || prs {
                    self.fill_rrect(rc, r, if prs { t.tile_press } else { t.tile_hover });
                }
                self.draw_text(
                    label,
                    &self.formats.pill_small,
                    rc,
                    if hov { t.text_primary } else { t.text_secondary },
                );
            }
            hits.push(HitRegion { rect: rc, hit });
        }

        self.draw_glass_pill_button(
            refresh_rc,
            tr("Aggiorna"),
            vm.hovered == Some(DashboardHit::PhoneRefresh),
            vm.pressed == Some(DashboardHit::PhoneRefresh),
            refresh_rc.h * 0.5,
        );
        hits.push(HitRegion {
            rect: refresh_rc,
            hit: DashboardHit::PhoneRefresh,
        });

        let vp = phone_viewport(canvas_w, canvas_h);
        if !phone.connected {
            let paired_name = phone
                .paired_phone_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let access_code = phone.link_access_code.trim();
            let has_code = !access_code.is_empty();
            let mut lay = compute_phone_link_empty_layout(vp, paired_name.is_some(), has_code);
            let shifted_y = (lay.card.y + slide_y).min(vp.y + (vp.h - lay.card.h).max(0.0));
            let dy = shifted_y - lay.card.y;
            lay.shift_y(dy);

            self.draw_stage_glass_card(lay.card, 20.0, false);

            // Left column: Live Companion QR inside a crisp white rounded box (`radius: 14px`),
            // or a recessed themed placeholder with WCAG AA contrast while preparing/unavailable.
            if let Some(ref qr) = phone.link_qr_code {
                self.fill_rrect(lay.qr_box, 14.0, C_WHITE);
                self.draw_qr_matrix(
                    qr,
                    lay.qr_box.x + 6.0,
                    lay.qr_box.y + 6.0,
                    (lay.qr_box.w - 12.0).max(64.0),
                );
            } else {
                self.fill_and_stroke_rrect(lay.qr_box, 14.0, t.track_recessed, t.tile_border, 1.0);
                let err_msg = phone
                    .link_qr_error
                    .as_deref()
                    .unwrap_or_else(|| tr("Preparazione QR Code in corso..."));
                self.draw_text(
                    err_msg,
                    &self.formats.small_center_wrap,
                    DipRect::new(
                        lay.qr_box.x + 12.0,
                        lay.qr_box.y + (lay.qr_box.h - 64.0) * 0.5,
                        lay.qr_box.w - 24.0,
                        64.0,
                    ),
                    t.text_secondary,
                );
            }
            self.draw_text(
                tr("Inquadra con Velox Android"),
                &self.formats.small_center_wrap,
                lay.qr_caption,
                t.text_secondary,
            );

            // Right column: Title, optional paired phone emerald badge, guide text, quick code & CTA row
            self.draw_text(
                tr("Collega il tuo smartphone Android"),
                &self.formats.tile_name,
                lay.title,
                t.text_primary,
            );

            if let (Some(name), Some(badge_slot)) = (paired_name, lay.paired_badge) {
                let badge_txt = pick(
                    format!("{name} già abbinato"),
                    format!("{name} already paired"),
                );
                let badge_w = ((badge_txt.chars().count() as f32) * 6.8 + 30.0)
                    .clamp(132.0, badge_slot.w);
                let badge_rc = DipRect::new(badge_slot.x, badge_slot.y, badge_w, badge_slot.h);
                self.fill_and_stroke_rrect(
                    badge_rc,
                    badge_rc.h * 0.5,
                    t.green_bg,
                    t.green_border,
                    1.0,
                );
                self.draw_glow_dot(
                    badge_rc.x + 12.0,
                    badge_rc.y + badge_rc.h * 0.5,
                    3.2,
                    C_GREEN,
                );
                self.draw_text(
                    &badge_txt,
                    &self.formats.small,
                    DipRect::new(
                        badge_rc.x + 22.0,
                        badge_rc.y,
                        (badge_rc.w - 30.0).max(40.0),
                        badge_rc.h,
                    ),
                    t.green_text,
                );
            }

            let guide_txt = if paired_name.is_some() {
                tr("Apri Velox su Android e tocca «Collega» sotto questo PC (background, 0% video) oppure inquadra il QR.")
            } else {
                tr("Apri Velox su Android, inquadra questo QR oppure tocca «Collega» sotto questo PC per restare collegato in background (0% video).")
            };
            self.draw_text(guide_txt, &self.formats.small_wrap, lay.guide, t.text_secondary);

            if let Some(hint_rc) = lay.access_code_hint {
                let hint_txt = pick(
                    format!("Codice rapido: {access_code}"),
                    format!("Quick code: {access_code}"),
                );
                self.draw_text(&hint_txt, &self.formats.mono_small, hint_rc, t.accent);
            }

            if let Some(copy_rc) = lay.copy_code_btn {
                let hit = DashboardHit::QrCopyCode;
                self.draw_accent_pill_button(
                    copy_rc,
                    tr("Copia codice"),
                    vm.hovered == Some(hit),
                    vm.pressed == Some(hit),
                    copy_rc.h * 0.5,
                );
                if let Some(clipped) = intersect_rects(copy_rc, vp) {
                    hits.push(HitRegion { rect: clipped, hit });
                }
            }

            let share_hit = DashboardHit::NavSelect(NavView::Share);
            self.draw_glass_pill_button(
                lay.share_web_btn,
                tr("Condividi & Web"),
                vm.hovered == Some(share_hit),
                vm.pressed == Some(share_hit),
                lay.share_web_btn.h * 0.5,
            );
            if let Some(clipped) = intersect_rects(lay.share_web_btn, vp) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: share_hit,
                });
            }
            return;
        }

        // Connected Phone top chrome: Incoming Call banner (when ringing) + `🎮 Gamepad` & `📷 Webcam` tiles
        let mut strip_y = vp.y + slide_y;
        if phone.call_ringing {
            let call_rc = DipRect::new(vp.x, strip_y, vp.w, PHONE_CALL_BANNER_H);
            self.fill_and_stroke_rrect(call_rc, 14.0, t.green_bg, t.green_border, 1.2);
            let caller = phone
                .caller_label
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| tr("Chiamata in arrivo"));
            let call_head = format!("📞 {} · {}", tr("Chiamata in arrivo"), caller);

            let sil_btn = DipRect::new(call_rc.x + call_rc.w - 98.0, call_rc.y + 7.0, 86.0, 32.0);
            let rej_btn = DipRect::new(sil_btn.x - 94.0, call_rc.y + 7.0, 86.0, 32.0);
            let ans_btn = DipRect::new(rej_btn.x - 102.0, call_rc.y + 7.0, 94.0, 32.0);
            self.draw_text(
                &call_head,
                &self.formats.setting_label,
                DipRect::new(
                    call_rc.x + 14.0,
                    call_rc.y + 8.0,
                    (ans_btn.x - call_rc.x - 24.0).max(80.0),
                    30.0,
                ),
                t.text_primary,
            );

            let ans_label = pick("Rispondi".to_owned(), "Answer".to_owned());
            self.draw_accent_pill_button(
                ans_btn,
                &ans_label,
                vm.hovered == Some(DashboardHit::PhoneCallAnswer),
                vm.pressed == Some(DashboardHit::PhoneCallAnswer),
                16.0,
            );
            hits.push(HitRegion {
                rect: ans_btn,
                hit: DashboardHit::PhoneCallAnswer,
            });

            let rej_hov = vm.hovered == Some(DashboardHit::PhoneCallReject);
            self.fill_and_stroke_rrect(
                rej_btn,
                16.0,
                if rej_hov { t.red_bg_hover } else { t.red_bg },
                t.red_border,
                1.0,
            );
            let rej_label = pick("Rifiuta".to_owned(), "Decline".to_owned());
            self.draw_text(&rej_label, &self.formats.pill_small, rej_btn, t.red_text);
            hits.push(HitRegion {
                rect: rej_btn,
                hit: DashboardHit::PhoneCallReject,
            });

            self.draw_glass_pill_button(
                sil_btn,
                tr("Silenzia"),
                vm.hovered == Some(DashboardHit::PhoneCallSilence),
                vm.pressed == Some(DashboardHit::PhoneCallSilence),
                16.0,
            );
            hits.push(HitRegion {
                rect: sil_btn,
                hit: DashboardHit::PhoneCallSilence,
            });

            strip_y += PHONE_CALL_BANNER_H + 8.0;
        }

        let tile_gap = 12.0;
        let tile_w = ((vp.w - tile_gap) * 0.5).max(160.0);
        let gp_rc = DipRect::new(vp.x, strip_y, tile_w, PHONE_COMPANION_STRIP_H);
        let cam_rc = DipRect::new(
            vp.x + tile_w + tile_gap,
            strip_y,
            (vp.w - tile_w - tile_gap).max(160.0),
            PHONE_COMPANION_STRIP_H,
        );

        let gp_hov = vm.hovered == Some(DashboardHit::PhoneToggleGamepad);
        let gp_sub = if phone.vigem_installing {
            tr("Installazione driver…")
        } else if phone.gamepad_active {
            tr("Controller Xbox 360 attivo")
        } else if !phone.vigem_available {
            tr("Installa driver Xbox")
        } else {
            tr("Controller Xbox 360 pronto")
        };
        if phone.gamepad_active {
            self.fill_and_stroke_rrect(gp_rc, 14.0, t.green_bg, t.green_border, 1.1);
        } else {
            self.draw_stage_glass_card(gp_rc, 14.0, gp_hov);
        }
        self.draw_text(
            tr("🎮 Gamepad"),
            &self.formats.setting_label,
            DipRect::new(gp_rc.x + 14.0, gp_rc.y + 10.0, 118.0, 24.0),
            if phone.gamepad_active {
                t.green_text
            } else {
                t.text_primary
            },
        );
        self.draw_text(
            gp_sub,
            &self.formats.small_right,
            DipRect::new(
                gp_rc.x + 132.0,
                gp_rc.y + 11.0,
                (gp_rc.w - 146.0).max(60.0),
                22.0,
            ),
            if phone.gamepad_active {
                t.green_text
            } else {
                t.text_secondary
            },
        );
        hits.push(HitRegion {
            rect: gp_rc,
            hit: DashboardHit::PhoneToggleGamepad,
        });

        let cam_hov = vm.hovered == Some(DashboardHit::PhoneToggleWebcam);
        let cam_sub = if phone.webcam_active {
            tr("Velox Camera attiva")
        } else {
            tr("Fotocamera telefono → PC")
        };
        if phone.webcam_active {
            self.fill_and_stroke_rrect(cam_rc, 14.0, t.accent_bg, t.accent_border, 1.1);
        } else {
            self.draw_stage_glass_card(cam_rc, 14.0, cam_hov);
        }
        self.draw_text(
            tr("📷 Webcam"),
            &self.formats.setting_label,
            DipRect::new(cam_rc.x + 14.0, cam_rc.y + 10.0, 118.0, 24.0),
            if phone.webcam_active {
                t.accent
            } else {
                t.text_primary
            },
        );
        self.draw_text(
            cam_sub,
            &self.formats.small_right,
            DipRect::new(
                cam_rc.x + 132.0,
                cam_rc.y + 11.0,
                (cam_rc.w - 146.0).max(60.0),
                22.0,
            ),
            if phone.webcam_active {
                t.accent
            } else {
                t.text_secondary
            },
        );
        hits.push(HitRegion {
            rect: cam_rc,
            hit: DashboardHit::PhoneToggleWebcam,
        });

        let vp = phone_sub_viewport(canvas_w, canvas_h, phone.call_ringing);

        match phone.sub_tab {
            PhoneSubTab::Photos => {
                // Action bar: `Backup nuove`, `Scatta foto`, `Scansiona doc` + count badge
                let bar_rc = DipRect::new(vp.x, vp.y + slide_y, vp.w, PHONE_ACTION_BAR_H);
                let backup_btn = DipRect::new(bar_rc.x, bar_rc.y + 4.0, 128.0, 34.0);
                let snap_btn = DipRect::new(backup_btn.x + backup_btn.w + 8.0, bar_rc.y + 4.0, 118.0, 34.0);
                let scan_btn = DipRect::new(snap_btn.x + snap_btn.w + 8.0, bar_rc.y + 4.0, 134.0, 34.0);

                let backup_label = if phone.backup_in_progress {
                    tr("Backup…")
                } else {
                    tr("Backup nuove")
                };
                self.draw_accent_pill_button(
                    backup_btn,
                    backup_label,
                    vm.hovered == Some(DashboardHit::PhoneBackupNewPhotos),
                    vm.pressed == Some(DashboardHit::PhoneBackupNewPhotos),
                    17.0,
                );
                hits.push(HitRegion {
                    rect: backup_btn,
                    hit: DashboardHit::PhoneBackupNewPhotos,
                });

                self.draw_glass_pill_button(
                    snap_btn,
                    tr("Scatta foto"),
                    vm.hovered == Some(DashboardHit::PhoneTakeRemotePhoto),
                    vm.pressed == Some(DashboardHit::PhoneTakeRemotePhoto),
                    17.0,
                );
                hits.push(HitRegion {
                    rect: snap_btn,
                    hit: DashboardHit::PhoneTakeRemotePhoto,
                });

                self.draw_glass_pill_button(
                    scan_btn,
                    tr("Scansiona doc"),
                    vm.hovered == Some(DashboardHit::PhoneScanDocument),
                    vm.pressed == Some(DashboardHit::PhoneScanDocument),
                    17.0,
                );
                hits.push(HitRegion {
                    rect: scan_btn,
                    hit: DashboardHit::PhoneScanDocument,
                });

                let count_label = if phone.photos_total_count > 0 {
                    pick(
                        format!("{} foto sul telefono", phone.photos_total_count),
                        format!("{} photos on phone", phone.photos_total_count),
                    )
                } else {
                    String::new()
                };
                let count_x = scan_btn.x + scan_btn.w + 12.0;
                if !count_label.is_empty() && count_x + 80.0 < bar_rc.x + bar_rc.w {
                    self.draw_text(
                        &count_label,
                        &self.formats.small_right,
                        DipRect::new(count_x, bar_rc.y + 4.0, bar_rc.x + bar_rc.w - count_x, 34.0),
                        t.text_muted,
                    );
                }

                let grid_vp = DipRect::new(
                    vp.x,
                    vp.y + PHONE_ACTION_BAR_H + 10.0,
                    vp.w,
                    (vp.h - PHONE_ACTION_BAR_H - 10.0).max(120.0),
                );
                if phone.photos_permission_missing {
                    let card_w = grid_vp.w.min(480.0);
                    let card_rc = DipRect::new(
                        grid_vp.x + (grid_vp.w - card_w) * 0.5,
                        grid_vp.y + 28.0,
                        card_w,
                        144.0,
                    );
                    self.draw_stage_glass_card(card_rc, 18.0, false);
                    self.draw_text(
                        tr("Permesso Foto richiesto sul telefono"),
                        &self.formats.title_center,
                        DipRect::new(card_rc.x + 20.0, card_rc.y + 28.0, card_rc.w - 40.0, 26.0),
                        t.amber_text,
                    );
                    self.draw_text(
                        tr("Apri Velox sul telefono Android e consenti l'accesso a Foto e media, poi clicca Aggiorna."),
                        &self.formats.small_center_wrap,
                        DipRect::new(card_rc.x + 24.0, card_rc.y + 62.0, card_rc.w - 48.0, 56.0),
                        t.text_secondary,
                    );
                    return;
                }

                if phone.photos.is_empty() {
                    let card_w = grid_vp.w.min(460.0);
                    let card_rc = DipRect::new(
                        grid_vp.x + (grid_vp.w - card_w) * 0.5,
                        grid_vp.y + 28.0,
                        card_w,
                        136.0,
                    );
                    self.draw_stage_glass_card(card_rc, 18.0, false);
                    self.draw_text(
                        tr("Nessuna foto caricata"),
                        &self.formats.title_center,
                        DipRect::new(card_rc.x + 20.0, card_rc.y + 30.0, card_rc.w - 40.0, 26.0),
                        t.text_primary,
                    );
                    self.draw_text(
                        tr("Clicca Aggiorna per caricare le ultime foto dal telefono oppure usa Scatta foto."),
                        &self.formats.small_center_wrap,
                        DipRect::new(card_rc.x + 24.0, card_rc.y + 64.0, card_rc.w - 48.0, 48.0),
                        t.text_secondary,
                    );
                    return;
                }

                let max_scroll = compute_phone_photos_max_scroll(
                    phone.photos.len(),
                    phone.call_ringing,
                    canvas_w,
                    canvas_h,
                );
                let scroll = phone.photos_scroll_y.clamp(0.0, max_scroll);
                rt.PushAxisAlignedClip(&grid_vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

                let cols = 3usize;
                let tile_w = ((grid_vp.w - PHONE_PHOTO_GAP * ((cols - 1) as f32)) / (cols as f32)).max(120.0);
                for (idx, item) in phone.photos.iter().enumerate() {
                    let col = idx % cols;
                    let row = idx / cols;
                    let tx = grid_vp.x + (col as f32) * (tile_w + PHONE_PHOTO_GAP);
                    let ty = grid_vp.y - scroll + (row as f32) * (PHONE_PHOTO_TILE_H + PHONE_PHOTO_GAP);
                    let tile_rc = DipRect::new(tx, ty, tile_w, PHONE_PHOTO_TILE_H);
                    if tile_rc.y + tile_rc.h < grid_vp.y - 4.0 || tile_rc.y > grid_vp.y + grid_vp.h + 4.0 {
                        continue;
                    }
                    let save_hit = DashboardHit::PhoneSavePhoto(idx);
                    self.draw_stage_glass_card(tile_rc, 16.0, vm.hovered == Some(save_hit));

                    // Thumbnail preview area (`h = 118 DIP`)
                    let img_rc = DipRect::new(tile_rc.x + 8.0, tile_rc.y + 8.0, tile_rc.w - 16.0, 118.0);
                    self.fill_rrect(img_rc, 10.0, t.track_recessed);
                    if let Some((_, bmp)) = self.photo_bitmaps.get(&item.photo_id) {
                        rt.PushAxisAlignedClip(&img_rc.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                        rt.DrawBitmap(
                            bmp,
                            Some(&img_rc.to_d2d()),
                            1.0,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                        rt.PopAxisAlignedClip();
                    } else {
                        self.draw_text(
                            &item.album,
                            &self.formats.small_center_wrap,
                            DipRect::new(img_rc.x + 8.0, img_rc.y + 46.0, img_rc.w - 16.0, 26.0),
                            t.text_muted,
                        );
                    }

                    // Footer: filename + size + `Salva` / `✓ Salvata`
                    let btn_w = 78.0;
                    let save_btn = DipRect::new(
                        tile_rc.x + tile_rc.w - btn_w - 8.0,
                        tile_rc.y + 136.0,
                        btn_w,
                        32.0,
                    );
                    let meta_w = (save_btn.x - tile_rc.x - 16.0).max(52.0);
                    self.draw_text(
                        &item.file_name,
                        &self.formats.small,
                        DipRect::new(tile_rc.x + 10.0, tile_rc.y + 132.0, meta_w, 18.0),
                        t.text_primary,
                    );
                    self.draw_text(
                        &item.size_label,
                        &self.formats.small,
                        DipRect::new(tile_rc.x + 10.0, tile_rc.y + 150.0, meta_w, 18.0),
                        t.text_muted,
                    );
                    if item.saved {
                        self.fill_and_stroke_rrect(save_btn, 16.0, t.green_bg, t.green_border, 1.0);
                        self.draw_text(
                            tr("Salvata"),
                            &self.formats.pill_small,
                            save_btn,
                            t.green_text,
                        );
                    } else {
                        self.draw_accent_pill_button(
                            save_btn,
                            tr("Salva"),
                            vm.hovered == Some(save_hit),
                            vm.pressed == Some(save_hit),
                            16.0,
                        );
                    }
                    if let Some(clipped) = intersect_rects(save_btn, grid_vp) {
                        hits.push(HitRegion {
                            rect: clipped,
                            hit: save_hit,
                        });
                    }
                }

                rt.PopAxisAlignedClip();
                self.draw_scrollbar(grid_vp, scroll, max_scroll);
            }
            PhoneSubTab::Messages => {
                if phone.sms_permission_missing {
                    let card_w = vp.w.min(480.0);
                    let card_rc = DipRect::new(vp.x + (vp.w - card_w) * 0.5, vp.y + 32.0, card_w, 144.0);
                    self.draw_stage_glass_card(card_rc, 18.0, false);
                    self.draw_text(
                        tr("Permesso SMS richiesto sul telefono"),
                        &self.formats.title_center,
                        DipRect::new(card_rc.x + 20.0, card_rc.y + 28.0, card_rc.w - 40.0, 26.0),
                        t.amber_text,
                    );
                    self.draw_text(
                        tr("Apri Velox sul telefono Android e consenti lettura/invio SMS, poi clicca Aggiorna."),
                        &self.formats.small_center_wrap,
                        DipRect::new(card_rc.x + 24.0, card_rc.y + 62.0, card_rc.w - 48.0, 56.0),
                        t.text_secondary,
                    );
                    return;
                }

                let (left_pane, right_pane) =
                    phone_sms_panes_with_call(canvas_w, canvas_h, phone.call_ringing);
                self.draw_stage_glass_card(left_pane, 18.0, false);
                self.draw_stage_glass_card(right_pane, 18.0, false);

                // Left pane: SMS threads list
                let list_vp = DipRect::new(
                    left_pane.x + 8.0,
                    left_pane.y + 10.0,
                    left_pane.w - 16.0,
                    (left_pane.h - 20.0).max(60.0),
                );
                if phone.sms_threads.is_empty() {
                    self.draw_text(
                        tr("Nessun messaggio. Clicca Aggiorna."),
                        &self.formats.small_center_wrap,
                        DipRect::new(list_vp.x + 8.0, list_vp.y + 40.0, list_vp.w - 16.0, 44.0),
                        t.text_muted,
                    );
                } else {
                    let th_max = compute_phone_sms_threads_max_scroll(
                        phone.sms_threads.len(),
                        phone.call_ringing,
                        canvas_w,
                        canvas_h,
                    );
                    let th_scroll = phone.sms_threads_scroll_y.clamp(0.0, th_max);
                    rt.PushAxisAlignedClip(&list_vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    for (idx, th) in phone.sms_threads.iter().enumerate() {
                        let ry = list_vp.y - th_scroll
                            + (idx as f32) * (PHONE_SMS_THREAD_ROW_H + PHONE_SMS_THREAD_GAP);
                        let row_rc = DipRect::new(list_vp.x, ry, list_vp.w, PHONE_SMS_THREAD_ROW_H);
                        if row_rc.y + row_rc.h < list_vp.y - 4.0
                            || row_rc.y > list_vp.y + list_vp.h + 4.0
                        {
                            continue;
                        }
                        let hit = DashboardHit::PhoneSelectSmsThread(idx);
                        let selected = phone
                            .selected_thread_id
                            .as_deref()
                            .is_some_and(|id| id == th.thread_id)
                            || (phone.selected_thread_id.is_none() && idx == 0);
                        let hov = vm.hovered == Some(hit);
                        let bg = if selected {
                            t.tile_selected
                        } else if hov {
                            t.tile_hover
                        } else {
                            t.tile_rest
                        };
                        let border = if selected {
                            t.accent_border
                        } else {
                            t.tile_border
                        };
                        self.fill_and_stroke_rrect(row_rc, 12.0, bg, border, 1.0);
                        self.draw_text(
                            &th.display_name,
                            &self.formats.setting_label,
                            DipRect::new(row_rc.x + 10.0, row_rc.y + 8.0, row_rc.w - 58.0, 20.0),
                            t.text_primary,
                        );
                        self.draw_text(
                            &th.time_label,
                            &self.formats.small_right,
                            DipRect::new(row_rc.x + row_rc.w - 54.0, row_rc.y + 8.0, 44.0, 18.0),
                            t.text_muted,
                        );
                        self.draw_text(
                            &th.snippet,
                            &self.formats.small,
                            DipRect::new(row_rc.x + 10.0, row_rc.y + 32.0, row_rc.w - 28.0, 20.0),
                            t.text_secondary,
                        );
                        if th.unread_count > 0 {
                            self.draw_glow_dot(
                                row_rc.x + row_rc.w - 14.0,
                                row_rc.y + 42.0,
                                3.4,
                                t.accent_vivid,
                            );
                        }
                        if let Some(clipped) = intersect_rects(row_rc, list_vp) {
                            hits.push(HitRegion { rect: clipped, hit });
                        }
                    }
                    rt.PopAxisAlignedClip();
                    self.draw_scrollbar(list_vp, th_scroll, th_max);
                }

                // Right pane: active conversation bubbles + composer
                let active_thread = phone
                    .selected_thread_id
                    .as_deref()
                    .and_then(|id| phone.sms_threads.iter().find(|t| t.thread_id == id))
                    .or_else(|| phone.sms_threads.first());

                if let Some(thread) = active_thread {
                    let hdr_rc = DipRect::new(right_pane.x + 16.0, right_pane.y + 10.0, right_pane.w - 32.0, 36.0);
                    self.draw_text(
                        &thread.display_name,
                        &self.formats.card_title,
                        DipRect::new(hdr_rc.x, hdr_rc.y, hdr_rc.w, 22.0),
                        t.text_primary,
                    );
                    self.draw_text(
                        &thread.address,
                        &self.formats.small,
                        DipRect::new(hdr_rc.x, hdr_rc.y + 20.0, hdr_rc.w, 16.0),
                        t.text_muted,
                    );
                    if let Ok(db) = solid(rt, t.row_divider) {
                        rt.DrawLine(
                            D2D_POINT_2F { x: right_pane.x + 12.0, y: right_pane.y + 50.0 },
                            D2D_POINT_2F { x: right_pane.x + right_pane.w - 12.0, y: right_pane.y + 50.0 },
                            &db,
                            1.0,
                            None,
                        );
                    }

                    let comp_bar = phone_sms_composer_bar_rect(canvas_w, canvas_h);
                    let msgs_vp = phone_sms_messages_viewport(canvas_w, canvas_h, phone.call_ringing);
                    let msg_max = compute_phone_sms_messages_max_scroll(
                        thread.messages.len(),
                        phone.call_ringing,
                        canvas_w,
                        canvas_h,
                    );
                    let msg_scroll = phone.sms_messages_scroll_y.clamp(0.0, msg_max);
                    rt.PushAxisAlignedClip(&msgs_vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    let bubble_w = (msgs_vp.w * 0.78).max(150.0);
                    for (mi, msg) in thread.messages.iter().enumerate() {
                        let by = msgs_vp.y - msg_scroll + (mi as f32) * PHONE_SMS_MSG_STRIDE;
                        let bx = if msg.incoming {
                            msgs_vp.x
                        } else {
                            msgs_vp.x + msgs_vp.w - bubble_w
                        };
                        let b_rc = DipRect::new(bx, by, bubble_w, PHONE_SMS_BUBBLE_H);
                        if b_rc.y + b_rc.h < msgs_vp.y - 4.0 || b_rc.y > msgs_vp.y + msgs_vp.h + 4.0 {
                            continue;
                        }
                        let hit = DashboardHit::PhoneSmsCopyMessage(mi);
                        let hov = vm.hovered == Some(hit);
                        let prs = vm.pressed == Some(hit);
                        let (bg, border) = if msg.incoming {
                            (
                                if prs {
                                    t.tile_press
                                } else if hov {
                                    t.tile_hover
                                } else {
                                    t.tile_rest
                                },
                                if hov { t.tile_border_hover } else { t.tile_border },
                            )
                        } else {
                            (
                                if hov || prs {
                                    t.accent_bg_hover
                                } else {
                                    t.accent_bg
                                },
                                if hov { t.accent } else { t.accent_border },
                            )
                        };
                        self.fill_and_stroke_rrect(b_rc, 14.0, bg, border, 1.0);
                        self.draw_text(
                            &msg.body,
                            &self.formats.small_wrap,
                            DipRect::new(b_rc.x + 12.0, b_rc.y + 7.0, b_rc.w - 24.0, 52.0),
                            t.text_primary,
                        );
                        self.draw_text(
                            &msg.time_label,
                            &self.formats.small_right,
                            DipRect::new(b_rc.x + 12.0, b_rc.y + 60.0, b_rc.w - 24.0, 14.0),
                            t.text_muted,
                        );
                        if let Some(clipped) = intersect_rects(b_rc, msgs_vp) {
                            hits.push(HitRegion { rect: clipped, hit });
                        }
                    }
                    rt.PopAxisAlignedClip();
                    self.draw_scrollbar(msgs_vp, msg_scroll, msg_max);

                    // SMS Composer Bar (matches `phone_sms_edit_box_dip`!)
                    let send_w = 84.0;
                    let send_btn = DipRect::new(
                        comp_bar.x + comp_bar.w - send_w,
                        comp_bar.y + 7.0,
                        send_w,
                        34.0,
                    );
                    let input_rc = DipRect::new(
                        comp_bar.x,
                        comp_bar.y + 6.0,
                        (send_btn.x - comp_bar.x - 10.0).max(100.0),
                        36.0,
                    );
                    let input_border = if phone.sms_composer_focused {
                        t.accent_border
                    } else {
                        t.tile_border
                    };
                    self.fill_and_stroke_rrect(input_rc, 18.0, t.input_bg, input_border, 1.1);
                    if !phone.sms_composer_focused && phone.sms_composer_text.is_empty() {
                        self.draw_text(
                            tr("Scrivi un SMS…"),
                            &self.formats.small,
                            DipRect::new(input_rc.x + 14.0, input_rc.y, input_rc.w - 24.0, input_rc.h),
                            t.text_muted,
                        );
                    }
                    hits.push(HitRegion {
                        rect: input_rc,
                        hit: DashboardHit::PhoneSmsFocusInput,
                    });
                    self.draw_accent_pill_button(
                        send_btn,
                        tr("Invia"),
                        vm.hovered == Some(DashboardHit::PhoneSmsSend),
                        vm.pressed == Some(DashboardHit::PhoneSmsSend),
                        17.0,
                    );
                    hits.push(HitRegion {
                        rect: send_btn,
                        hit: DashboardHit::PhoneSmsSend,
                    });
                } else {
                    self.draw_text(
                        tr("Seleziona una conversazione SMS a sinistra"),
                        &self.formats.small_center_wrap,
                        DipRect::new(
                            right_pane.x + 24.0,
                            right_pane.y + right_pane.h * 0.44,
                            right_pane.w - 48.0,
                            36.0,
                        ),
                        t.text_muted,
                    );
                }
            }
            PhoneSubTab::Contacts => {
                if phone.contacts_permission_missing {
                    let card_w = vp.w.min(480.0);
                    let card_rc = DipRect::new(vp.x + (vp.w - card_w) * 0.5, vp.y + 32.0, card_w, 144.0);
                    self.draw_stage_glass_card(card_rc, 18.0, false);
                    self.draw_text(
                        tr("Permesso Contatti richiesto sul telefono"),
                        &self.formats.title_center,
                        DipRect::new(card_rc.x + 20.0, card_rc.y + 28.0, card_rc.w - 40.0, 26.0),
                        t.amber_text,
                    );
                    self.draw_text(
                        tr("Apri Velox sul telefono Android e consenti l'accesso ai Contatti, poi clicca Aggiorna."),
                        &self.formats.small_center_wrap,
                        DipRect::new(card_rc.x + 24.0, card_rc.y + 62.0, card_rc.w - 48.0, 56.0),
                        t.text_secondary,
                    );
                    return;
                }

                if phone.contacts.is_empty() {
                    let card_w = vp.w.min(460.0);
                    let card_rc = DipRect::new(vp.x + (vp.w - card_w) * 0.5, vp.y + 32.0, card_w, 136.0);
                    self.draw_stage_glass_card(card_rc, 18.0, false);
                    self.draw_text(
                        tr("Nessun contatto caricato"),
                        &self.formats.title_center,
                        DipRect::new(card_rc.x + 20.0, card_rc.y + 30.0, card_rc.w - 40.0, 26.0),
                        t.text_primary,
                    );
                    self.draw_text(
                        tr("Clicca Aggiorna per sincronizzare la rubrica dal tuo telefono."),
                        &self.formats.small_center_wrap,
                        DipRect::new(card_rc.x + 24.0, card_rc.y + 64.0, card_rc.w - 48.0, 44.0),
                        t.text_secondary,
                    );
                    return;
                }

                let max_scroll = compute_phone_contacts_max_scroll(
                    phone.contacts.len(),
                    phone.call_ringing,
                    canvas_w,
                    canvas_h,
                );
                let scroll = phone.contacts_scroll_y.clamp(0.0, max_scroll);
                rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                for (idx, ct) in phone.contacts.iter().enumerate() {
                    let ry = vp.y - scroll
                        + (idx as f32) * (PHONE_CONTACT_ROW_H + PHONE_CONTACT_ROW_GAP);
                    let row_rc = DipRect::new(vp.x, ry, vp.w, PHONE_CONTACT_ROW_H);
                    if row_rc.y + row_rc.h < vp.y - 4.0 || row_rc.y > vp.y + vp.h + 4.0 {
                        continue;
                    }
                    let dial_hit = DashboardHit::PhoneDialContact(idx);
                    self.draw_stage_glass_card(row_rc, 16.0, vm.hovered == Some(dial_hit));

                    // Avatar initial pill
                    let av_rc = DipRect::new(row_rc.x + 14.0, row_rc.y + 13.0, 36.0, 36.0);
                    self.fill_and_stroke_rrect(av_rc, 18.0, t.accent_bg, t.accent_border, 1.0);
                    let initial = ct
                        .display_name
                        .chars()
                        .next()
                        .map(|c| c.to_uppercase().to_string())
                        .unwrap_or_else(|| "#".to_owned());
                    self.draw_text(&initial, &self.formats.body_center_bold, av_rc, t.accent);

                    let dial_btn = DipRect::new(
                        row_rc.x + row_rc.w - 104.0,
                        row_rc.y + 14.0,
                        90.0,
                        34.0,
                    );
                    let text_x = av_rc.x + av_rc.w + 14.0;
                    let text_w = (dial_btn.x - text_x - 14.0).max(80.0);
                    self.draw_text(
                        &ct.display_name,
                        &self.formats.setting_label,
                        DipRect::new(text_x, row_rc.y + 11.0, text_w, 20.0),
                        t.text_primary,
                    );
                    self.draw_text(
                        &ct.phone_number,
                        &self.formats.mono_small,
                        DipRect::new(text_x, row_rc.y + 33.0, text_w, 18.0),
                        t.text_secondary,
                    );

                    self.draw_accent_pill_button(
                        dial_btn,
                        tr("Chiama"),
                        vm.hovered == Some(dial_hit),
                        vm.pressed == Some(dial_hit),
                        17.0,
                    );
                    if let Some(clipped) = intersect_rects(dial_btn, vp) {
                        hits.push(HitRegion {
                            rect: clipped,
                            hit: dial_hit,
                        });
                    }
                }
                rt.PopAxisAlignedClip();
                self.draw_scrollbar(vp, scroll, max_scroll);
            }
            PhoneSubTab::Apps => {
                let sb = phone_apps_search_box_rect(canvas_w, canvas_h, phone.call_ringing);
                let sb_focused = phone.app_search_focused;
                self.fill_and_stroke_rrect(
                    sb,
                    19.0,
                    t.track_recessed,
                    if sb_focused {
                        t.accent_border
                    } else {
                        t.tile_border
                    },
                    1.0,
                );
                self.draw_icon_search(sb.x + 18.0, sb.y + sb.h * 0.5, t.text_muted);
                if phone.app_search_query.is_empty() && !sb_focused {
                    self.draw_text(
                        tr("Cerca app sul telefono…"),
                        &self.formats.small,
                        DipRect::new(sb.x + 36.0, sb.y + 8.0, sb.w - 54.0, 22.0),
                        t.text_muted,
                    );
                }
                hits.push(HitRegion {
                    rect: sb,
                    hit: DashboardHit::PhoneAppsFocusSearch,
                });
                if !phone.app_search_query.is_empty() {
                    let clr_rc = DipRect::new(sb.x + sb.w - 32.0, sb.y + 7.0, 24.0, 24.0);
                    let clr_hov = vm.hovered == Some(DashboardHit::PhoneAppsClearSearch);
                    if clr_hov {
                        self.fill_rrect(clr_rc, 12.0, t.tile_hover);
                    }
                    self.draw_icon_close(
                        clr_rc.x + 12.0,
                        clr_rc.y + 12.0,
                        if clr_hov {
                            t.text_primary
                        } else {
                            t.text_muted
                        },
                    );
                    hits.push(HitRegion {
                        rect: clr_rc,
                        hit: DashboardHit::PhoneAppsClearSearch,
                    });
                }

                let list_vp = DipRect::new(
                    vp.x,
                    sb.y + sb.h + 10.0,
                    vp.w,
                    (vp.h - sb.h - 10.0).max(80.0),
                );
                let needle = phone.app_search_query.trim().to_ascii_lowercase();
                let filtered: Vec<(usize, &PhoneAppTileVm)> = phone
                    .apps
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| {
                        needle.is_empty()
                            || a.label.to_ascii_lowercase().contains(&needle)
                            || a.package_name.to_ascii_lowercase().contains(&needle)
                    })
                    .collect();

                if filtered.is_empty() {
                    let card_w = list_vp.w.min(460.0);
                    let card_rc = DipRect::new(
                        list_vp.x + (list_vp.w - card_w) * 0.5,
                        list_vp.y + 24.0,
                        card_w,
                        136.0,
                    );
                    self.draw_stage_glass_card(card_rc, 18.0, false);
                    self.draw_text(
                        tr("Nessuna app trovata sul telefono"),
                        &self.formats.title_center,
                        DipRect::new(card_rc.x + 20.0, card_rc.y + 30.0, card_rc.w - 40.0, 26.0),
                        t.text_primary,
                    );
                    self.draw_text(
                        tr("Clicca Aggiorna per caricare l'elenco delle app installate sul telefono."),
                        &self.formats.small_center_wrap,
                        DipRect::new(card_rc.x + 24.0, card_rc.y + 64.0, card_rc.w - 48.0, 48.0),
                        t.text_secondary,
                    );
                    return;
                }

                let max_scroll = compute_phone_apps_max_scroll(
                    filtered.len(),
                    phone.call_ringing,
                    canvas_w,
                    canvas_h,
                );
                let scroll = phone.apps_scroll_y.clamp(0.0, max_scroll);
                rt.PushAxisAlignedClip(&list_vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                for (vis_idx, (orig_idx, app)) in filtered.into_iter().enumerate() {
                    let ry = list_vp.y - scroll
                        + (vis_idx as f32) * (PHONE_APP_ROW_H + PHONE_APP_ROW_GAP);
                    let row_rc = DipRect::new(list_vp.x, ry, list_vp.w, PHONE_APP_ROW_H);
                    if row_rc.y + row_rc.h < list_vp.y - 4.0
                        || row_rc.y > list_vp.y + list_vp.h + 4.0
                    {
                        continue;
                    }
                    let launch_hit = DashboardHit::PhoneLaunchApp(orig_idx);
                    self.draw_stage_glass_card(row_rc, 16.0, vm.hovered == Some(launch_hit));

                    let icon_rc = DipRect::new(row_rc.x + 14.0, row_rc.y + 11.0, 36.0, 36.0);
                    if let Some(Some(bmp)) = self.app_icon_bitmaps.get(app.package_name.trim()) {
                        rt.DrawBitmap(
                            bmp,
                            Some(&icon_rc.to_d2d()),
                            1.0,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    } else {
                        self.fill_and_stroke_rrect(
                            icon_rc,
                            10.0,
                            t.accent_bg,
                            t.accent_border,
                            1.0,
                        );
                        let initial = app
                            .label
                            .chars()
                            .find(|c| c.is_alphanumeric())
                            .unwrap_or('A')
                            .to_uppercase()
                            .to_string();
                        self.draw_text(&initial, &self.formats.body_center_bold, icon_rc, t.accent);
                    }

                    let launch_btn = DipRect::new(
                        row_rc.x + row_rc.w - 98.0,
                        row_rc.y + 13.0,
                        84.0,
                        32.0,
                    );
                    let tx = icon_rc.x + icon_rc.w + 14.0;
                    let tw = (launch_btn.x - tx - 12.0).max(80.0);
                    self.draw_text(
                        &app.label,
                        &self.formats.setting_label,
                        DipRect::new(tx, row_rc.y + 10.0, tw, 20.0),
                        t.text_primary,
                    );
                    self.draw_text(
                        &app.package_name,
                        &self.formats.mono_small,
                        DipRect::new(tx, row_rc.y + 31.0, tw, 17.0),
                        t.text_secondary,
                    );

                    self.draw_accent_pill_button(
                        launch_btn,
                        tr("Avvia"),
                        vm.hovered == Some(launch_hit),
                        vm.pressed == Some(launch_hit),
                        16.0,
                    );
                    if let Some(clipped) = intersect_rects(launch_btn, list_vp) {
                        hits.push(HitRegion {
                            rect: clipped,
                            hit: launch_hit,
                        });
                    }
                }
                rt.PopAxisAlignedClip();
                self.draw_scrollbar(list_vp, scroll, max_scroll);
            }
        }
    }

    unsafe fn draw_share_stage(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let (sx, sw) = stage_content_bounds(canvas_w);
        let slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;

        // 1. Clean Header
        self.draw_text(
            tr("Condividi questo PC"),
            &self.formats.stage_title,
            DipRect::new(sx, STAGE_HEADER_TOP, sw, 34.0),
            t.text_primary,
        );
        self.draw_text(
            tr("Inquadra il QR dal telefono o condividi file e testo senza app"),
            &self.formats.small,
            DipRect::new(sx, STAGE_HEADER_TOP + 34.0, sw, 20.0),
            t.text_secondary,
        );

        let vp = share_viewport(canvas_w, canvas_h);
        let max_scroll = compute_share_max_scroll(
            vm.qr_share.active,
            vm.web_portal.active,
            canvas_w,
            canvas_h,
        );
        let clamped_scroll = vm.share_scroll_y.clamp(0.0, max_scroll);
        rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let mut cursor_y = vp.y - clamped_scroll + slide_y;

        // 2. Main Aether Glass Pairing QR Card (subtly dimmed to alpha 0.58 when host is Invisibile)
        let card = DipRect::new(vp.x, cursor_y, vp.w, SHARE_PAIRING_CARD_H);
        if card.y + card.h >= vp.y - 4.0 && card.y <= vp.y + vp.h + 4.0 {
            let dim_layer = if !vm.accepting_connections {
                rt.CreateLayer(None).ok()
            } else {
                None
            };
            if let Some(ref layer) = dim_layer {
                let params = D2D1_LAYER_PARAMETERS {
                    contentBounds: card.to_d2d(),
                    geometricMask: std::mem::ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: 0.58,
                    opacityBrush: std::mem::ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                rt.PushLayer(&params, layer);
            }
            self.draw_stage_glass_card(card, 20.0, false);

            let qr_size = 212.0_f32;
            let qr_x = (card.x + 28.0).floor();
            let qr_y = (card.y + 24.0).floor();
            let qr_box = DipRect::new(qr_x, qr_y, qr_size, qr_size);
            self.fill_rrect(qr_box, 16.0, C_WHITE);

            if let Some(ref qr) = vm.qr_code {
                self.draw_qr_matrix(qr, qr_x, qr_y, qr_size);
            } else {
                let err_msg = vm
                    .qr_error
                    .as_deref()
                    .unwrap_or_else(|| tr("Preparazione QR Code in corso..."));
                self.draw_text(
                    err_msg,
                    &self.formats.small_center_wrap,
                    DipRect::new(qr_x + 14.0, qr_y + 74.0, qr_size - 28.0, 64.0),
                    t.text_muted,
                );
            }

            self.draw_text(
                tr("Inquadra con la fotocamera o con Velox"),
                &self.formats.small_center_wrap,
                DipRect::new(qr_x, qr_y + qr_size + 10.0, qr_size, 36.0),
                t.text_secondary,
            );

            let rx = qr_x + qr_size + 30.0;
            let rw = (card.x + card.w - 28.0 - rx).max(220.0);
            let code_card = DipRect::new(rx, qr_y + 6.0, rw, 94.0);
            self.fill_and_stroke_rrect(code_card, 18.0, t.accent_bg, t.accent_border, 1.1);
            self.draw_top_rim(code_card, 18.0, 0.16);
            self.draw_text(
                tr("CODICE DI ACCESSO RAPIDO"),
                &self.formats.section,
                DipRect::new(code_card.x + 18.0, code_card.y + 12.0, rw - 36.0, 14.0),
                t.accent,
            );
            let code_display = if vm.qr_access_code.trim().is_empty() {
                "---- ----"
            } else {
                vm.qr_access_code.as_str()
            };
            self.draw_text(
                code_display,
                &self.formats.share_code_mono,
                DipRect::new(code_card.x + 18.0, code_card.y + 36.0, rw - 36.0, 44.0),
                t.text_primary,
            );

            let btn_y = code_card.y + code_card.h + 16.0;
            let btn_h = 38.0;
            let cp_code_w = (rw * 0.52).clamp(124.0, 162.0);
            let cp_link_w = (rw - cp_code_w - 10.0).clamp(104.0, 148.0);
            let cp_code = DipRect::new(rx, btn_y, cp_code_w, btn_h);
            let cp_link = DipRect::new(rx + cp_code_w + 10.0, btn_y, cp_link_w, btn_h);

            self.draw_accent_pill_button(
                cp_code,
                tr("Copia Codice"),
                vm.hovered == Some(DashboardHit::QrCopyCode),
                vm.pressed == Some(DashboardHit::QrCopyCode),
                btn_h * 0.5,
            );
            if let Some(clipped) = intersect_rects(cp_code, vp) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::QrCopyCode,
                });
            }

            self.draw_glass_pill_button(
                cp_link,
                tr("Copia Link"),
                vm.hovered == Some(DashboardHit::QrCopyLink),
                vm.pressed == Some(DashboardHit::QrCopyLink),
                btn_h * 0.5,
            );
            if let Some(clipped) = intersect_rects(cp_link, vp) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::QrCopyLink,
                });
            }

            let note_y = btn_y + btn_h + 14.0;
            let note_txt = if vm.accepting_connections {
                tr("Chiunque abbia questo codice o inquadri il QR può richiedere l'accesso.")
            } else {
                tr("Modalità Invisibile attiva: riattiva Online nella barra laterale per accettare nuove connessioni.")
            };
            self.draw_text(
                note_txt,
                &self.formats.small_wrap,
                DipRect::new(rx, note_y, rw, 36.0),
                t.text_muted,
            );

            if !vm.qr_feedback.is_empty() {
                self.draw_text(
                    &vm.qr_feedback,
                    &self.formats.small,
                    DipRect::new(rx, note_y + 38.0, rw, 20.0),
                    if vm.qr_feedback_is_err {
                        t.red_text
                    } else {
                        t.green_text
                    },
                );
            }
            if dim_layer.is_some() {
                rt.PopLayer();
            }
        }
        cursor_y += SHARE_PAIRING_CARD_H + SHARE_CARD_GAP;

        // 2b. Dedicated Velox Web Zero-Install Card ("Velox Web — iPhone, Mac & Linux (senza app)")
        let wp_h = if vm.web_portal.active {
            SHARE_WEB_PORTAL_CARD_ACTIVE_H
        } else {
            SHARE_WEB_PORTAL_CARD_IDLE_H
        };
        let wp_card = DipRect::new(vp.x, cursor_y, vp.w, wp_h);
        if wp_card.y + wp_card.h >= vp.y - 4.0 && wp_card.y <= vp.y + vp.h + 4.0 {
            self.draw_stage_glass_card(wp_card, 20.0, false);
            if !vm.web_portal.active {
                self.draw_text(
                    tr("VELOX WEB — IPHONE, MAC & LINUX (SENZA APP)"),
                    &self.formats.section,
                    DipRect::new(wp_card.x + 22.0, wp_card.y + 16.0, wp_card.w - 44.0, 16.0),
                    t.accent,
                );
                self.draw_text(
                    tr("Apri schermo live, touchpad, audio, appunti, Drop e caricamento file da qualsiasi browser in rete LAN (zero installazione)."),
                    &self.formats.small_wrap,
                    DipRect::new(wp_card.x + 22.0, wp_card.y + 36.0, wp_card.w - 44.0, 34.0),
                    t.text_secondary,
                );
                let start_btn = DipRect::new(wp_card.x + 22.0, wp_card.y + 82.0, 178.0, 36.0);
                let start_lbl = if vm.web_portal.starting {
                    tr("Avvio Velox Web…")
                } else {
                    tr("Avvia Velox Web")
                };
                self.draw_accent_pill_button(
                    start_btn,
                    start_lbl,
                    vm.hovered == Some(DashboardHit::WebPortalToggle),
                    vm.pressed == Some(DashboardHit::WebPortalToggle),
                    18.0,
                );
                if let Some(clipped) = intersect_rects(start_btn, vp) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::WebPortalToggle,
                    });
                }
                if let Some(ref err) = vm.web_portal.error {
                    self.draw_text(
                        err,
                        &self.formats.small,
                        DipRect::new(
                            start_btn.x + start_btn.w + 14.0,
                            start_btn.y + 8.0,
                            (wp_card.w - start_btn.w - 58.0).max(120.0),
                            22.0,
                        ),
                        t.red_text,
                    );
                }
            } else {
                let wqr_sz = 166.0_f32;
                let wqr_x = (wp_card.x + 22.0).floor();
                let wqr_y = (wp_card.y + (wp_card.h - wqr_sz) * 0.5).floor();
                self.fill_rrect(DipRect::new(wqr_x, wqr_y, wqr_sz, wqr_sz), 14.0, C_WHITE);
                if let Some(ref qr) = vm.web_portal.qr_code {
                    self.draw_qr_matrix(qr, wqr_x, wqr_y, wqr_sz);
                }

                let ix = wqr_x + wqr_sz + 24.0;
                let iw = (wp_card.x + wp_card.w - 22.0 - ix).max(210.0);
                self.draw_glow_dot(ix + 5.0, wp_card.y + 24.0, 3.8, C_GREEN);
                self.draw_text(
                    tr("VELOX WEB ATTIVO — IPHONE, MAC & LINUX"),
                    &self.formats.section,
                    DipRect::new(ix + 16.0, wp_card.y + 16.0, iw - 16.0, 16.0),
                    t.green_text,
                );
                self.draw_text(
                    &vm.web_portal.base_url,
                    &self.formats.mono_small,
                    DipRect::new(ix, wp_card.y + 38.0, iw, 20.0),
                    t.accent,
                );

                // 6-digit pairing code chip (`482 910`) + connected browser clients counter
                let pin_pill = DipRect::new(ix, wp_card.y + 66.0, 148.0, 38.0);
                self.fill_and_stroke_rrect(pin_pill, 12.0, t.accent_bg, t.accent_border, 1.0);
                self.draw_text(
                    &vm.web_portal.pair_code_display,
                    &self.formats.title_center,
                    pin_pill,
                    t.text_primary,
                );
                if let Some(clipped) = intersect_rects(pin_pill, vp) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::WebPortalCopyCode,
                    });
                }

                let cli_count = vm.web_portal.connected_clients;
                let cli_label = match cli_count {
                    0 => tr("Nessun browser connesso").to_owned(),
                    1 => tr("1 browser connesso").to_owned(),
                    n => pick(format!("{n} browser connessi"), format!("{n} browsers connected")),
                };
                self.draw_text(
                    &cli_label,
                    &self.formats.small,
                    DipRect::new(
                        pin_pill.x + pin_pill.w + 14.0,
                        pin_pill.y + 9.0,
                        (iw - pin_pill.w - 14.0).max(80.0),
                        20.0,
                    ),
                    if cli_count > 0 {
                        t.green_text
                    } else {
                        t.text_secondary
                    },
                );

                self.draw_text(
                    &vm.web_portal.status_label,
                    &self.formats.small,
                    DipRect::new(ix, wp_card.y + 114.0, iw, 20.0),
                    t.text_secondary,
                );

                let ab_y = wp_card.y + 148.0;
                let cp_link = DipRect::new(ix, ab_y, 124.0, 34.0);
                let stop_btn = DipRect::new(cp_link.x + cp_link.w + 10.0, ab_y, 92.0, 34.0);
                self.draw_accent_pill_button(
                    cp_link,
                    tr("Copia link"),
                    vm.hovered == Some(DashboardHit::WebPortalCopyLink),
                    vm.pressed == Some(DashboardHit::WebPortalCopyLink),
                    17.0,
                );
                if let Some(clipped) = intersect_rects(cp_link, vp) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::WebPortalCopyLink,
                    });
                }
                self.draw_danger_button(
                    stop_btn,
                    tr("Ferma"),
                    vm.hovered == Some(DashboardHit::WebPortalToggle),
                    vm.pressed == Some(DashboardHit::WebPortalToggle),
                );
                if let Some(clipped) = intersect_rects(stop_btn, vp) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::WebPortalToggle,
                    });
                }
            }
        }
        cursor_y += wp_h + SHARE_CARD_GAP;

        // 3. NEW Zero-Install Share by QR Card ("Condividi file o testo via QR (senza app)")
        let qrs_h = if vm.qr_share.active {
            SHARE_QR_SHARE_CARD_ACTIVE_H
        } else {
            SHARE_QR_SHARE_CARD_IDLE_H
        };
        let qrs_card = DipRect::new(vp.x, cursor_y, vp.w, qrs_h);
        if qrs_card.y + qrs_card.h >= vp.y - 4.0 && qrs_card.y <= vp.y + vp.h + 4.0 {
            self.draw_stage_glass_card(qrs_card, 20.0, false);
            if !vm.qr_share.active {
                self.draw_text(
                    tr("CONDIVIDI FILE O TESTO VIA QR (SENZA APP)"),
                    &self.formats.section,
                    DipRect::new(qrs_card.x + 22.0, qrs_card.y + 16.0, qrs_card.w - 44.0, 16.0),
                    t.accent,
                );
                self.draw_text(
                    tr("Genera un QR temporaneo sulla tua rete LAN: qualsiasi telefono può scaricare il file o copiare il testo dal browser."),
                    &self.formats.small_wrap,
                    DipRect::new(qrs_card.x + 22.0, qrs_card.y + 36.0, qrs_card.w - 44.0, 32.0),
                    t.text_secondary,
                );
                let b_y = qrs_card.y + 76.0;
                let pick_btn = DipRect::new(qrs_card.x + 22.0, b_y, 152.0, 36.0);
                let clip_btn = DipRect::new(pick_btn.x + pick_btn.w + 10.0, b_y, 168.0, 36.0);
                self.draw_accent_pill_button(
                    pick_btn,
                    tr("Scegli file…"),
                    vm.hovered == Some(DashboardHit::QrSharePickFile),
                    vm.pressed == Some(DashboardHit::QrSharePickFile),
                    18.0,
                );
                if let Some(clipped) = intersect_rects(pick_btn, vp) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::QrSharePickFile,
                    });
                }
                self.draw_glass_pill_button(
                    clip_btn,
                    tr("Condividi appunti"),
                    vm.hovered == Some(DashboardHit::QrShareClipboard),
                    vm.pressed == Some(DashboardHit::QrShareClipboard),
                    18.0,
                );
                if let Some(clipped) = intersect_rects(clip_btn, vp) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::QrShareClipboard,
                    });
                }
            } else {
                // Active Zero-Install QR Share view
                let sqr_sz = 160.0_f32;
                let sqr_x = (qrs_card.x + 22.0).floor();
                let sqr_y = (qrs_card.y + (qrs_card.h - sqr_sz) * 0.5).floor();
                self.fill_rrect(DipRect::new(sqr_x, sqr_y, sqr_sz, sqr_sz), 14.0, C_WHITE);
                if let Some(ref qr) = vm.qr_share.qr_code {
                    self.draw_qr_matrix(qr, sqr_x, sqr_y, sqr_sz);
                }

                let ix = sqr_x + sqr_sz + 24.0;
                let iw = (qrs_card.x + qrs_card.w - 22.0 - ix).max(200.0);
                self.draw_glow_dot(ix + 5.0, qrs_card.y + 24.0, 3.8, C_GREEN);
                let share_header = if vm.qr_share.is_file {
                    tr("CONDIVISIONE FILE VIA QR (SENZA APP)")
                } else {
                    tr("CONDIVISIONE QR ATTIVA (SENZA APP)")
                };
                self.draw_text(
                    share_header,
                    &self.formats.section,
                    DipRect::new(ix + 16.0, qrs_card.y + 16.0, iw - 16.0, 16.0),
                    t.green_text,
                );
                self.draw_text(
                    &vm.qr_share.title,
                    &self.formats.card_title,
                    DipRect::new(ix, qrs_card.y + 38.0, iw, 24.0),
                    t.text_primary,
                );
                self.draw_text(
                    &vm.qr_share.url,
                    &self.formats.mono_small,
                    DipRect::new(ix, qrs_card.y + 66.0, iw, 20.0),
                    t.accent,
                );
                self.draw_text(
                    &vm.qr_share.status_label,
                    &self.formats.small,
                    DipRect::new(ix, qrs_card.y + 92.0, iw, 20.0),
                    t.text_secondary,
                );

                let ab_y = qrs_card.y + 126.0;
                let cp_url = DipRect::new(ix, ab_y, 118.0, 34.0);
                let stop_btn = DipRect::new(cp_url.x + cp_url.w + 8.0, ab_y, 88.0, 34.0);
                let new_btn = DipRect::new(stop_btn.x + stop_btn.w + 8.0, ab_y, 114.0, 34.0);
                self.draw_accent_pill_button(
                    cp_url,
                    tr("Copia link"),
                    vm.hovered == Some(DashboardHit::QrShareCopyUrl),
                    vm.pressed == Some(DashboardHit::QrShareCopyUrl),
                    17.0,
                );
                if let Some(clipped) = intersect_rects(cp_url, vp) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::QrShareCopyUrl,
                    });
                }
                self.draw_danger_button(
                    stop_btn,
                    tr("Ferma"),
                    vm.hovered == Some(DashboardHit::QrShareStop),
                    vm.pressed == Some(DashboardHit::QrShareStop),
                );
                if let Some(clipped) = intersect_rects(stop_btn, vp) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::QrShareStop,
                    });
                }
                if new_btn.x + new_btn.w <= qrs_card.x + qrs_card.w - 16.0 {
                    self.draw_glass_pill_button(
                        new_btn,
                        tr("Scegli file…"),
                        vm.hovered == Some(DashboardHit::QrSharePickFile),
                        vm.pressed == Some(DashboardHit::QrSharePickFile),
                        17.0,
                    );
                    if let Some(clipped) = intersect_rects(new_btn, vp) {
                        hits.push(HitRegion {
                            rect: clipped,
                            hit: DashboardHit::QrSharePickFile,
                        });
                    }
                }
            }
        }
        cursor_y += qrs_h + SHARE_CARD_GAP;

        // 3c. `Modalità Schermo`: `Specchia` (`Mirror`) | `Estendi (2° Monitor)` (`Extend`) + Parsec VDD badge
        let dm_card = DipRect::new(vp.x, cursor_y, vp.w, SHARE_DISPLAY_MODE_CARD_H);
        if dm_card.y + dm_card.h >= vp.y - 4.0 && dm_card.y <= vp.y + vp.h + 4.0 {
            self.draw_stage_glass_card(dm_card, 20.0, false);

            let seg_w = 264.0_f32;
            let seg_rc = DipRect::new(
                dm_card.x + dm_card.w - seg_w - 20.0,
                dm_card.y + 25.0,
                seg_w,
                34.0,
            );
            let left_w = (seg_rc.x - dm_card.x - 32.0).max(160.0);

            self.draw_text(
                tr("Modalità Schermo"),
                &self.formats.setting_label,
                DipRect::new(dm_card.x + 20.0, dm_card.y + 14.0, 152.0, 22.0),
                t.text_primary,
            );

            let vdd_txt = if vm.virtual_display_active {
                tr("2° Monitor attivo")
            } else if vm.virtual_display_installed {
                tr("Parsec VDD rilevato")
            } else {
                tr("Parsec VDD non installato")
            };
            let vdd_w = ((vdd_txt.chars().count() as f32) * 6.4 + 22.0).clamp(132.0, 188.0);
            let vdd_pill = DipRect::new(dm_card.x + 174.0, dm_card.y + 15.0, vdd_w, 20.0);
            if vdd_pill.x + vdd_pill.w <= seg_rc.x - 8.0 {
                if vm.virtual_display_active || vm.virtual_display_installed {
                    self.fill_and_stroke_rrect(
                        vdd_pill,
                        10.0,
                        t.green_bg,
                        t.green_border,
                        1.0,
                    );
                    self.draw_text(vdd_txt, &self.formats.micro_center, vdd_pill, t.green_text);
                } else {
                    self.fill_and_stroke_rrect(
                        vdd_pill,
                        10.0,
                        t.amber_bg,
                        t.amber_border,
                        1.0,
                    );
                    self.draw_text(vdd_txt, &self.formats.micro_center, vdd_pill, t.amber_text);
                }
            }

            self.draw_text(
                tr("Scegli se duplicare il monitor principale o creare un 2° monitor esteso virtuale"),
                &self.formats.small,
                DipRect::new(dm_card.x + 20.0, dm_card.y + 42.0, left_w, 22.0),
                t.text_secondary,
            );

            self.draw_segmented_track_clipped(
                seg_rc,
                &[
                    SettingOptionSpec {
                        label: tr("Specchia"),
                        weight: 0.9,
                        hit: DashboardHit::ShareDisplayModeSelect(
                            velox_core::settings::ShareDisplayMode::Mirror,
                        ),
                        active: vm.settings.share_display_mode
                            == velox_core::settings::ShareDisplayMode::Mirror,
                    },
                    SettingOptionSpec {
                        label: tr("Estendi (2° Monitor)"),
                        weight: 1.4,
                        hit: DashboardHit::ShareDisplayModeSelect(
                            velox_core::settings::ShareDisplayMode::Extend,
                        ),
                        active: vm.settings.share_display_mode
                            == velox_core::settings::ShareDisplayMode::Extend,
                    },
                ],
                vm,
                vp,
                hits,
            );
        }
        cursor_y += SHARE_DISPLAY_MODE_CARD_H + SHARE_CARD_GAP;

        // 4. Quiet Secondary Footer Card (`Questo PC` + `Rinomina` | `Tag amico` + `Copia Tag`)
        let footer = DipRect::new(vp.x, cursor_y, vp.w, SHARE_FOOTER_CARD_H);
        if footer.y + footer.h >= vp.y - 4.0 && footer.y <= vp.y + vp.h + 4.0 {
            self.draw_stage_glass_card(footer, 20.0, false);

            let mid_x = footer.x + footer.w * 0.5;
            if let Ok(db) = solid(rt, t.row_divider) {
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: mid_x,
                        y: footer.y + 14.0,
                    },
                    D2D_POINT_2F {
                        x: mid_x,
                        y: footer.y + footer.h - 14.0,
                    },
                    &db,
                    1.0,
                    None,
                );
            }

            let ren_btn = DipRect::new(mid_x - 16.0 - 88.0, footer.y + 17.0, 88.0, 30.0);
            self.draw_text(
                tr("QUESTO PC"),
                &self.formats.section,
                DipRect::new(
                    footer.x + 20.0,
                    footer.y + 12.0,
                    ren_btn.x - footer.x - 28.0,
                    14.0,
                ),
                t.text_muted,
            );
            self.draw_text(
                &vm.device_name,
                &self.formats.setting_label,
                DipRect::new(
                    footer.x + 20.0,
                    footer.y + 28.0,
                    ren_btn.x - footer.x - 28.0,
                    22.0,
                ),
                t.text_primary,
            );
            self.draw_glass_pill_button(
                ren_btn,
                tr("Rinomina"),
                vm.hovered == Some(DashboardHit::RenameThisPc),
                vm.pressed == Some(DashboardHit::RenameThisPc),
                ren_btn.h * 0.5,
            );
            if let Some(clipped) = intersect_rects(ren_btn, vp) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::RenameThisPc,
                });
            }

            let cp_tag = DipRect::new(footer.x + footer.w - 16.0 - 94.0, footer.y + 17.0, 94.0, 30.0);
            self.draw_text(
                tr("IL TUO TAG AMICO"),
                &self.formats.section,
                DipRect::new(
                    mid_x + 20.0,
                    footer.y + 12.0,
                    cp_tag.x - mid_x - 28.0,
                    14.0,
                ),
                t.text_muted,
            );
            self.draw_text(
                &vm.user_tag_display,
                &self.formats.mono_small,
                DipRect::new(
                    mid_x + 20.0,
                    footer.y + 28.0,
                    cp_tag.x - mid_x - 28.0,
                    22.0,
                ),
                t.text_primary,
            );
            self.draw_glass_pill_button(
                cp_tag,
                tr("Copia Tag"),
                vm.hovered == Some(DashboardHit::QrCopyTag),
                vm.pressed == Some(DashboardHit::QrCopyTag),
                cp_tag.h * 0.5,
            );
            if let Some(clipped) = intersect_rects(cp_tag, vp) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::QrCopyTag,
                });
            }
        }

        rt.PopAxisAlignedClip();
        self.draw_scrollbar(vp, clamped_scroll, max_scroll);
    }

    // ── Main Stage: `NavView::Settings` (`Impostazioni`) ──────────────────────────────────────

    unsafe fn draw_settings_stage(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let t = &self.theme;
        let (sx, sw) = stage_content_bounds(canvas_w);

        // 1. Stage Header
        self.draw_text(
            tr("Impostazioni"),
            &self.formats.stage_title,
            DipRect::new(sx, STAGE_HEADER_TOP, 260.0, 34.0),
            t.text_primary,
        );
        let sub = format!(
            "Velox {} · {}",
            vm.version_tag,
            tr("Preferenze e opzioni avanzate")
        );
        self.draw_text(
            &sub,
            &self.formats.small,
            DipRect::new(sx, STAGE_HEADER_TOP + 36.0, sw * 0.60, 20.0),
            t.text_secondary,
        );

        if !vm.settings_feedback.is_empty() {
            self.draw_text(
                &vm.settings_feedback,
                &self.formats.small_right,
                DipRect::new(sx + sw * 0.42, STAGE_HEADER_TOP + 12.0, sw * 0.58, 28.0),
                if vm.settings_feedback_is_err {
                    t.amber_text
                } else {
                    t.green_text
                },
            );
        }

        // 2. Scrollable Content Area (`y: 108..canvas_h - 16`)
        let vp = settings_viewport(canvas_w, canvas_h);
        let max_scroll = compute_settings_max_scroll(
            vm.show_advanced_settings,
            vm.guest_invites.len(),
            canvas_w,
            canvas_h,
        );
        let clamped_scroll = vm.settings_scroll_y.clamp(0.0, max_scroll);
        let slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;
        let base_y = vp.y - clamped_scroll + slide_y;
        rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

        let div_brush = solid(rt, t.row_divider).ok();
        let seg_track_w = (vp.w * 0.43).clamp(242.0, 344.0);

        // ── Section 1: GENERALE ───────────────────────────────────────────────────────────────
        let gen_card = DipRect::new(vp.x, base_y, vp.w, SETTINGS_GENERAL_CARD_H);
        self.draw_stage_glass_card(gen_card, 20.0, false);
        self.draw_text(
            tr("GENERALE"),
            &self.formats.section,
            DipRect::new(vp.x + 18.0, base_y + 12.0, 240.0, 16.0),
            t.accent,
        );

        let gen_row_y = |idx: usize| base_y + 34.0 + (idx as f32) * SETTINGS_GENERAL_ROW_H;

        // Row 0: Tema (`Scuro` / `Chiaro` / `Sistema`)
        let theme_track_w = (vp.w * 0.42).clamp(242.0, 276.0);
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(0),
            SETTINGS_GENERAL_ROW_H,
            theme_track_w + 26.0,
            false,
            &div_brush,
            tr("Tema"),
            tr("Aspetto chiaro, scuro o automatico con Windows"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(
                vp.x + vp.w - theme_track_w - 16.0,
                gen_row_y(0) + 8.0,
                theme_track_w,
                32.0,
            ),
            &[
                SettingOptionSpec {
                    label: tr("Scuro"),
                    weight: 1.0,
                    hit: DashboardHit::SettingUiTheme(UiThemeMode::Dark),
                    active: vm.settings.ui_theme_mode == UiThemeMode::Dark,
                },
                SettingOptionSpec {
                    label: tr("Chiaro"),
                    weight: 1.0,
                    hit: DashboardHit::SettingUiTheme(UiThemeMode::Light),
                    active: vm.settings.ui_theme_mode == UiThemeMode::Light,
                },
                SettingOptionSpec {
                    label: tr("Sistema"),
                    weight: 1.1,
                    hit: DashboardHit::SettingUiTheme(UiThemeMode::System),
                    active: vm.settings.ui_theme_mode == UiThemeMode::System,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 1: Stile (`Glass` / `Simple`)
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(1),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Stile"),
            tr("Superfici Glass con aurora oppure Simple minimale"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(1) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "Glass",
                    weight: 1.0,
                    hit: DashboardHit::SettingUiStyle(UiStyleMode::Glass),
                    active: vm.settings.ui_style_mode == UiStyleMode::Glass,
                },
                SettingOptionSpec {
                    label: "Simple",
                    weight: 1.0,
                    hit: DashboardHit::SettingUiStyle(UiStyleMode::Simple),
                    active: vm.settings.ui_style_mode == UiStyleMode::Simple,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 2: Accento (6 swatches: Sky, Indigo, Emerald, Amber, Rose, Violet)
        let accent_bar_w = 216.0_f32;
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(2),
            SETTINGS_GENERAL_ROW_H,
            accent_bar_w + 26.0,
            true,
            &div_brush,
            tr("Accento"),
            tr("Colore principale di pulsanti, pillole attive e Drop"),
        );
        let accents = [
            UiAccentColor::Sky,
            UiAccentColor::Indigo,
            UiAccentColor::Emerald,
            UiAccentColor::Amber,
            UiAccentColor::Rose,
            UiAccentColor::Violet,
        ];
        let swatch_sz = 28.0_f32;
        let swatch_gap = 8.0_f32;
        let total_sw_w = (accents.len() as f32) * swatch_sz
            + ((accents.len().saturating_sub(1)) as f32) * swatch_gap;
        let sw_start_x = vp.x + vp.w - 16.0 - total_sw_w;
        let sw_y = gen_row_y(2) + (SETTINGS_GENERAL_ROW_H - swatch_sz) * 0.5;
        for (idx, accent) in accents.into_iter().enumerate() {
            let sw_rc = DipRect::new(
                sw_start_x + (idx as f32) * (swatch_sz + swatch_gap),
                sw_y,
                swatch_sz,
                swatch_sz,
            );
            let hit = DashboardHit::SettingUiAccent(accent);
            let selected = vm.settings.ui_accent_color == accent;
            let hov = vm.hovered == Some(hit);
            let col = ThemePalette::accent_swatch_color(accent);
            let cx = sw_rc.x + sw_rc.w * 0.5;
            let cy = sw_rc.y + sw_rc.h * 0.5;
            if selected || hov {
                if let Ok(rb) = solid(rt, if selected { t.text_primary } else { t.tile_border_hover }) {
                    rt.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: cx, y: cy },
                            radiusX: 13.0,
                            radiusY: 13.0,
                        },
                        &rb,
                        if selected { 2.0 } else { 1.3 },
                        None,
                    );
                }
            }
            if let Ok(cb) = solid(rt, col) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: 9.5,
                        radiusY: 9.5,
                    },
                    &cb,
                );
            }
            if let Some(clipped) = intersect_rects(sw_rc, vp) {
                hits.push(HitRegion { rect: clipped, hit });
            }
        }

        // Row 3: Qualità streaming
        let qual_track_w = (vp.w * 0.42).clamp(242.0, 276.0);
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(3),
            SETTINGS_GENERAL_ROW_H,
            qual_track_w + 26.0,
            true,
            &div_brush,
            tr("Qualità streaming"),
            tr("Profilo risoluzione e banda del viewer"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(
                vp.x + vp.w - qual_track_w - 16.0,
                gen_row_y(3) + 8.0,
                qual_track_w,
                32.0,
            ),
            &[
                SettingOptionSpec {
                    label: tr("Fluido"),
                    weight: 1.0,
                    hit: DashboardHit::QualityProfile(0),
                    active: vm.selected_quality == 0,
                },
                SettingOptionSpec {
                    label: tr("Bilanciato"),
                    weight: 1.15,
                    hit: DashboardHit::QualityProfile(1),
                    active: vm.selected_quality == 1,
                },
                SettingOptionSpec {
                    label: tr("Nitido"),
                    weight: 1.0,
                    hit: DashboardHit::QualityProfile(2),
                    active: vm.selected_quality == 2,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 4: Lingua
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(4),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Lingua"),
            tr("Lingua dell'interfaccia"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(4) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "Italiano",
                    weight: 1.0,
                    hit: DashboardHit::SettingLanguage(UiLanguage::Italian),
                    active: vm.settings.ui_language == UiLanguage::Italian,
                },
                SettingOptionSpec {
                    label: "English",
                    weight: 1.0,
                    hit: DashboardHit::SettingLanguage(UiLanguage::English),
                    active: vm.settings.ui_language == UiLanguage::English,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 5: Avvio automatico con Windows (disabled/muted in Portable mode)
        let autostart_sub = if vm.portable_mode {
            pick(
                "Non disponibile in modalità Portable".to_owned(),
                "Unavailable in Portable mode".to_owned(),
            )
        } else {
            tr("Avvia Velox automaticamente all'accensione (senza UAC)").to_owned()
        };
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(5),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Avvio automatico con Windows"),
            &autostart_sub,
        );
        let autostart_rc = DipRect::new(vp.x + vp.w - 196.0, gen_row_y(5) + 8.0, 180.0, 32.0);
        if vm.portable_mode {
            let lbl = pick("Non disponibile".to_owned(), "Unavailable".to_owned());
            self.draw_disabled_setting_pill(autostart_rc, &lbl);
        } else {
            self.draw_segmented_track_clipped(
                autostart_rc,
                &[
                    SettingOptionSpec {
                        label: "ON",
                        weight: 1.0,
                        hit: DashboardHit::SettingAutoStartWindows(true),
                        active: vm.settings.auto_start_windows,
                    },
                    SettingOptionSpec {
                        label: "OFF",
                        weight: 1.0,
                        hit: DashboardHit::SettingAutoStartWindows(false),
                        active: !vm.settings.auto_start_windows,
                    },
                ],
                vm,
                vp,
                hits,
            );
        }

        // Row 6: Quando chiudi la finestra (X)
        let close_track_w = (vp.w * 0.42).clamp(242.0, 276.0);
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(6),
            SETTINGS_GENERAL_ROW_H,
            close_track_w + 26.0,
            true,
            &div_brush,
            tr("Quando chiudi la finestra (X)"),
            tr("Scegli se chiudere del tutto o restare nell'area di notifica"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(
                vp.x + vp.w - close_track_w - 16.0,
                gen_row_y(6) + 8.0,
                close_track_w,
                32.0,
            ),
            &[
                SettingOptionSpec {
                    label: tr("Chiudi del tutto"),
                    weight: 1.0,
                    hit: DashboardHit::SettingCloseToTray(false),
                    active: !vm.settings.close_to_tray,
                },
                SettingOptionSpec {
                    label: tr("Rimani nel Tray"),
                    weight: 1.0,
                    hit: DashboardHit::SettingCloseToTray(true),
                    active: vm.settings.close_to_tray,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 7: Audio del PC
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(7),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Audio del PC"),
            tr("Trasmetti l'audio di questo PC durante la connessione"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(7) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "ON",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostAudio(true),
                    active: vm.settings.host_audio_enabled,
                },
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingHostAudio(false),
                    active: !vm.settings.host_audio_enabled,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 8: Auto-OTP 2FA
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(8),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Auto-OTP 2FA"),
            tr("Copia automaticamente i codici 2FA ricevuti dal telefono negli appunti"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(8) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "ON",
                    weight: 1.0,
                    hit: DashboardHit::SettingAutoOtpCopy(true),
                    active: vm.settings.auto_otp_copy,
                },
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingAutoOtpCopy(false),
                    active: !vm.settings.auto_otp_copy,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 9: Pausa media su chiamata
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(9),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Pausa media su chiamata"),
            tr("Metti in pausa musica o video su questo PC durante le chiamate"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(9) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "ON",
                    weight: 1.0,
                    hit: DashboardHit::SettingCallPauseMedia(true),
                    active: vm.settings.call_pause_media,
                },
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingCallPauseMedia(false),
                    active: !vm.settings.call_pause_media,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 10: Avvisi batteria
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(10),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Avvisi batteria"),
            tr("Notifica quando il telefono connesso è scarico (≤15%) o carico (100%)"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(10) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "ON",
                    weight: 1.0,
                    hit: DashboardHit::SettingBatteryAlerts(true),
                    active: vm.settings.battery_alerts_enabled,
                },
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingBatteryAlerts(false),
                    active: !vm.settings.battery_alerts_enabled,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 11: Segui Non Disturbare telefono
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(11),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Segui Non Disturbare telefono"),
            tr("Silenzia i popup di Velox sul PC quando il telefono è in Non Disturbare"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(11) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "ON",
                    weight: 1.0,
                    hit: DashboardHit::SettingFollowPhoneDnd(true),
                    active: vm.settings.follow_phone_dnd,
                },
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingFollowPhoneDnd(false),
                    active: !vm.settings.follow_phone_dnd,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 12: Menu click destro Explorer (disabled/muted in Portable mode)
        let explorer_sub = if vm.portable_mode {
            pick(
                "Non disponibile in modalità Portable".to_owned(),
                "Unavailable in Portable mode".to_owned(),
            )
        } else {
            tr("Aggiungi «Invia con Velox» e «Condividi via QR» al menu di Windows").to_owned()
        };
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(12),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Menu click destro Explorer"),
            &explorer_sub,
        );
        let explorer_rc = DipRect::new(vp.x + vp.w - 196.0, gen_row_y(12) + 8.0, 180.0, 32.0);
        if vm.portable_mode {
            let lbl = pick("Non disponibile".to_owned(), "Unavailable".to_owned());
            self.draw_disabled_setting_pill(explorer_rc, &lbl);
        } else {
            self.draw_segmented_track_clipped(
                explorer_rc,
                &[
                    SettingOptionSpec {
                        label: "ON",
                        weight: 1.0,
                        hit: DashboardHit::SettingExplorerContextMenu(true),
                        active: vm.explorer_context_menu_installed,
                    },
                    SettingOptionSpec {
                        label: "OFF",
                        weight: 1.0,
                        hit: DashboardHit::SettingExplorerContextMenu(false),
                        active: !vm.explorer_context_menu_installed,
                    },
                ],
                vm,
                vp,
                hits,
            );
        }

        // Row 13: Notchie (Dynamic Island)
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(13),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Notchie (Dynamic Island)"),
            tr("Pillola flottante in alto con media, telefono e scaffale file (Ctrl+Alt+N)"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(13) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "ON",
                    weight: 1.0,
                    hit: DashboardHit::SettingNotchieEnabled(true),
                    active: vm.settings.notchie_enabled,
                },
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingNotchieEnabled(false),
                    active: !vm.settings.notchie_enabled,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 14: Notifiche PC -> Telefono
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(14),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Notifiche PC → Telefono"),
            tr("Invia una notifica al telefono quando un trasferimento file su PC termina"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(14) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "ON",
                    weight: 1.0,
                    hit: DashboardHit::SettingPcToPhoneNotifications(true),
                    active: vm.settings.pc_to_phone_notifications,
                },
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingPcToPhoneNotifications(false),
                    active: !vm.settings.pc_to_phone_notifications,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 15: Blocco automatico PC (Near-Lock)
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(15),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Blocco automatico PC (Near-Lock)"),
            tr("Blocca Windows automaticamente se il telefono collegato si disconnette all'improvviso"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(15) + 8.0, 180.0, 32.0),
            &[
                SettingOptionSpec {
                    label: "ON",
                    weight: 1.0,
                    hit: DashboardHit::SettingNearLock(true),
                    active: vm.settings.near_lock_on_phone_disconnect,
                },
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingNearLock(false),
                    active: !vm.settings.near_lock_on_phone_disconnect,
                },
            ],
            vm,
            vp,
            hits,
        );

        // Row 16: Velox Drive (`ON`/`OFF` + `Sincronizza ora` + `Apri cartella`)
        let drive_sub = if vm.velox_drive_status.trim().is_empty() {
            tr("Sincronizza automaticamente Documents\\Velox Drive con il telefono (P2P anti-reparse)").to_owned()
        } else {
            vm.velox_drive_status.clone()
        };
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(16),
            SETTINGS_GENERAL_ROW_H,
            378.0,
            true,
            &div_brush,
            tr("Velox Drive"),
            &drive_sub,
        );
        let drive_open_rc = DipRect::new(vp.x + vp.w - 114.0, gen_row_y(16) + 8.0, 98.0, 32.0);
        let drive_sync_rc = DipRect::new(drive_open_rc.x - 122.0, gen_row_y(16) + 8.0, 116.0, 32.0);
        let drive_seg_rc = DipRect::new(drive_sync_rc.x - 122.0, gen_row_y(16) + 8.0, 114.0, 32.0);
        self.draw_segmented_track_clipped(
            drive_seg_rc,
            &[
                SettingOptionSpec {
                    label: "ON",
                    weight: 1.0,
                    hit: DashboardHit::SettingVeloxDriveEnabled(true),
                    active: vm.settings.velox_drive_enabled,
                },
                SettingOptionSpec {
                    label: "OFF",
                    weight: 1.0,
                    hit: DashboardHit::SettingVeloxDriveEnabled(false),
                    active: !vm.settings.velox_drive_enabled,
                },
            ],
            vm,
            vp,
            hits,
        );
        self.draw_secondary_button(
            drive_sync_rc,
            tr("Sincronizza ora"),
            vm.hovered == Some(DashboardHit::VeloxDriveSyncNow),
            vm.pressed == Some(DashboardHit::VeloxDriveSyncNow),
            !vm.settings.velox_drive_enabled,
        );
        if vm.settings.velox_drive_enabled {
            if let Some(c) = intersect_rects(drive_sync_rc, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::VeloxDriveSyncNow,
                });
            }
        }
        self.draw_secondary_button(
            drive_open_rc,
            tr("Apri cartella"),
            vm.hovered == Some(DashboardHit::VeloxDriveOpenFolder),
            vm.pressed == Some(DashboardHit::VeloxDriveOpenFolder),
            false,
        );
        if let Some(c) = intersect_rects(drive_open_rc, vp) {
            hits.push(HitRegion {
                rect: c,
                hit: DashboardHit::VeloxDriveOpenFolder,
            });
        }

        // Row 17: Verifica Impronta Telefono (`RequestBiometricVerify` + live verified badge)
        let bio_sub = if vm.biometric_status_label.trim().is_empty() {
            tr("Richiedi conferma biometrica sul telefono collegato (sfida CSPRNG 60s)").to_owned()
        } else {
            vm.biometric_status_label.clone()
        };
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(17),
            SETTINGS_GENERAL_ROW_H,
            234.0,
            true,
            &div_brush,
            tr("Verifica Impronta Telefono"),
            &bio_sub,
        );
        let bio_btn_rc = DipRect::new(vp.x + vp.w - 148.0, gen_row_y(17) + 8.0, 132.0, 32.0);
        if vm.biometric_verified {
            let badge_rc = DipRect::new(bio_btn_rc.x - 110.0, gen_row_y(17) + 10.0, 102.0, 28.0);
            self.fill_and_stroke_rrect(badge_rc, 14.0, t.green_bg, t.green_border, 1.0);
            self.draw_text(
                tr("Verificato ✓"),
                &self.formats.pill_small,
                badge_rc,
                t.green_text,
            );
        }
        self.draw_accent_outline_button(
            bio_btn_rc,
            tr("Verifica ora"),
            vm.hovered == Some(DashboardHit::RequestPhoneBiometricVerify),
            vm.pressed == Some(DashboardHit::RequestPhoneBiometricVerify),
        );
        if let Some(c) = intersect_rects(bio_btn_rc, vp) {
            hits.push(HitRegion {
                rect: c,
                hit: DashboardHit::RequestPhoneBiometricVerify,
            });
        }

        // Row 18: Aggiornamenti
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(18),
            SETTINGS_GENERAL_ROW_H,
            234.0,
            true,
            &div_brush,
            tr("Aggiornamenti"),
            &vm.settings_update_subtitle,
        );
        let upd_btn_rc = DipRect::new(vp.x + vp.w - 226.0, gen_row_y(18) + 8.0, 210.0, 32.0);
        if vm.settings_update_btn_primary && !vm.settings_update_btn_disabled {
            self.draw_accent_pill_button(
                upd_btn_rc,
                &vm.settings_update_btn_label,
                vm.hovered == Some(DashboardHit::CheckOrApplyUpdate),
                vm.pressed == Some(DashboardHit::CheckOrApplyUpdate),
                upd_btn_rc.h * 0.5,
            );
        } else {
            self.draw_secondary_button(
                upd_btn_rc,
                &vm.settings_update_btn_label,
                vm.hovered == Some(DashboardHit::CheckOrApplyUpdate),
                vm.pressed == Some(DashboardHit::CheckOrApplyUpdate),
                vm.settings_update_btn_disabled,
            );
        }
        if !vm.settings_update_btn_disabled {
            if let Some(clipped) = intersect_rects(upd_btn_rc, vp) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CheckOrApplyUpdate,
                });
            }
        }

        // Row 19: Permessi Amministratore + UAC (hidden/disabled in Portable mode)
        let admin_sub = if vm.portable_mode {
            pick(
                "Disattivato in modalità Portable (zero installazione)".to_owned(),
                "Disabled in Portable mode (zero install)".to_owned(),
            )
        } else {
            tr("Controllo completo su finestre Admin e Ctrl+Alt+Canc").to_owned()
        };
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(19),
            SETTINGS_GENERAL_ROW_H,
            234.0,
            true,
            &div_brush,
            tr("Permessi Amministratore + UAC"),
            &admin_sub,
        );
        if vm.portable_mode {
            let port_rc = DipRect::new(vp.x + vp.w - 196.0, gen_row_y(19) + 8.0, 180.0, 32.0);
            let lbl = pick("Modalità Portable".to_owned(), "Portable Mode".to_owned());
            self.draw_disabled_setting_pill(port_rc, &lbl);
        } else if vm.admin_uac_active {
            let ok_rc = DipRect::new(vp.x + vp.w - 126.0, gen_row_y(19) + 9.0, 110.0, 30.0);
            self.fill_and_stroke_rrect(ok_rc, ok_rc.h * 0.5, t.green_bg, t.green_border, 1.0);
            self.draw_glow_dot(ok_rc.x + 22.0, ok_rc.y + 15.0, 3.6, C_GREEN);
            self.draw_text(
                tr("Attivi"),
                &self.formats.body_center_bold,
                DipRect::new(ok_rc.x + 24.0, ok_rc.y, ok_rc.w - 30.0, ok_rc.h),
                t.green_text,
            );
        } else {
            let elev_rc = DipRect::new(vp.x + vp.w - 226.0, gen_row_y(19) + 8.0, 210.0, 32.0);
            let hov = vm.hovered == Some(DashboardHit::InstallOrElevateService);
            let prs = vm.pressed == Some(DashboardHit::InstallOrElevateService);
            self.fill_and_stroke_rrect(
                elev_rc,
                elev_rc.h * 0.5,
                if prs {
                    t.amber_bg_press
                } else if hov {
                    t.amber_bg_hover
                } else {
                    t.amber_bg
                },
                if hov { t.amber_vivid } else { t.amber_border },
                1.0,
            );
            self.draw_text(
                &vm.admin_uac_action_label,
                &self.formats.body_center_bold,
                elev_rc,
                t.amber_text,
            );
            if let Some(clipped) = intersect_rects(elev_rc, vp) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::InstallOrElevateService,
                });
            }
        }

        // ── Section 2: Collapsible `▸ Avanzate` Accordion ─────────────────────────────────────
        let adv_bar = DipRect::new(
            vp.x,
            base_y + SETTINGS_ADV_TOGGLE_Y,
            vp.w,
            SETTINGS_ADV_TOGGLE_H,
        );
        let adv_hov = vm.hovered == Some(DashboardHit::ToggleAdvancedSettings);
        self.draw_stage_glass_card(adv_bar, 20.0, adv_hov);
        let adv_title = if vm.show_advanced_settings {
            tr("▾ Avanzate")
        } else {
            tr("▸ Avanzate")
        };
        self.draw_text(
            adv_title,
            &self.formats.card_title,
            DipRect::new(adv_bar.x + 18.0, adv_bar.y + 4.0, 180.0, 22.0),
            if vm.show_advanced_settings || adv_hov {
                t.accent
            } else {
                t.text_primary
            },
        );
        self.draw_text(
            tr("Video, codec, connessione manuale, Tag e rete"),
            &self.formats.small,
            DipRect::new(adv_bar.x + 18.0, adv_bar.y + 25.0, (adv_bar.w - 130.0).max(200.0), 16.0),
            t.text_muted,
        );
        self.draw_text(
            if vm.show_advanced_settings {
                tr("Nascondi")
            } else {
                tr("Mostra")
            },
            &self.formats.small_right,
            DipRect::new(adv_bar.x + adv_bar.w - 110.0, adv_bar.y, 92.0, adv_bar.h),
            if adv_hov {
                t.accent
            } else {
                t.text_secondary
            },
        );
        if let Some(clipped) = intersect_rects(adv_bar, vp) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::ToggleAdvancedSettings,
            });
        }

        if vm.show_advanced_settings {
            // Sub-card A: Video & Prestazioni
            let video_card = DipRect::new(
                vp.x,
                base_y + SETTINGS_VIDEO_CARD_Y,
                vp.w,
                SETTINGS_VIDEO_CARD_H,
            );
            self.draw_stage_glass_card(video_card, 20.0, false);
            self.draw_text(
                tr("VIDEO & PRESTAZIONI"),
                &self.formats.section,
                DipRect::new(video_card.x + 18.0, video_card.y + 12.0, 260.0, 16.0),
                t.accent,
            );

            let rows = advanced_video_rows_spec(&vm.settings, vm.selected_codec);
            for (idx, row) in rows.iter().enumerate() {
                let ry = video_card.y + 32.0 + (idx as f32) * SETTINGS_VIDEO_ROW_H;
                self.draw_settings_row_header(
                    vp.x,
                    vp.w,
                    ry,
                    SETTINGS_VIDEO_ROW_H,
                    seg_track_w + 26.0,
                    idx > 0,
                    &div_brush,
                    row.title,
                    &row.subtitle,
                );
                let track = DipRect::new(
                    vp.x + vp.w - seg_track_w - 16.0,
                    ry + (SETTINGS_VIDEO_ROW_H - 30.0) * 0.5,
                    seg_track_w,
                    30.0,
                );
                self.draw_segmented_track_clipped(track, &row.options, vm, vp, hits);
            }

            // Sub-card B: Connessione manuale & Rete
            let has_guests = !vm.guest_invites.is_empty();
            let net_card_h = SETTINGS_NET_BASE_H
                + if has_guests {
                    SETTINGS_GUEST_EXTRA_H
                } else {
                    0.0
                };
            let net_card = DipRect::new(vp.x, base_y + SETTINGS_NET_CARD_Y, vp.w, net_card_h);
            self.draw_stage_glass_card(net_card, 20.0, false);
            self.draw_text(
                tr("CONNESSIONE MANUALE & RETE"),
                &self.formats.section,
                DipRect::new(net_card.x + 18.0, net_card.y + 12.0, 300.0, 16.0),
                t.accent,
            );

            let net_row_y = |idx: usize| net_card.y + 34.0 + (idx as f32) * SETTINGS_NET_ROW_H;

            // Net Row 0: Connessione manuale
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(0),
                SETTINGS_NET_ROW_H,
                168.0,
                false,
                &div_brush,
                tr("Connessione manuale (IP / Link / PIN)"),
                tr("Collega un PC tramite indirizzo IP, link velox:// o PIN"),
            );
            let man_btn = DipRect::new(vp.x + vp.w - 156.0, net_row_y(0) + 11.0, 140.0, 32.0);
            self.draw_secondary_button(
                man_btn,
                tr("Apri manuale"),
                vm.hovered == Some(DashboardHit::OpenManualConnectModal),
                vm.pressed == Some(DashboardHit::OpenManualConnectModal),
                false,
            );
            if let Some(c) = intersect_rects(man_btn, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::OpenManualConnectModal,
                });
            }

            // Net Row 1: Aggiungi per Tag o Codice
            let tag_sub = pick(
                format!("Il tuo Tag: {}", vm.user_tag_display),
                format!("Your Tag: {}", vm.user_tag_display),
            );
            let tag_btn_total = 286.0;
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(1),
                SETTINGS_NET_ROW_H,
                tag_btn_total + 24.0,
                true,
                &div_brush,
                tr("Aggiungi per Tag o Codice"),
                &tag_sub,
            );
            let add_tag_rc = DipRect::new(vp.x + vp.w - 114.0, net_row_y(1) + 11.0, 98.0, 32.0);
            let edit_tag_rc = DipRect::new(add_tag_rc.x - 92.0, net_row_y(1) + 11.0, 86.0, 32.0);
            let copy_tag_rc = DipRect::new(edit_tag_rc.x - 96.0, net_row_y(1) + 11.0, 90.0, 32.0);
            self.draw_compact_secondary_button(
                copy_tag_rc,
                tr("Copia Tag"),
                vm.hovered == Some(DashboardHit::CopyVeloxId),
                vm.pressed == Some(DashboardHit::CopyVeloxId),
                false,
            );
            self.draw_compact_secondary_button(
                edit_tag_rc,
                tr("Modifica"),
                vm.hovered == Some(DashboardHit::EditUsername),
                vm.pressed == Some(DashboardHit::EditUsername),
                false,
            );
            self.draw_accent_outline_button(
                add_tag_rc,
                tr("+ Aggiungi"),
                vm.hovered == Some(DashboardHit::AddFriend),
                vm.pressed == Some(DashboardHit::AddFriend),
            );
            for (rc, hit) in [
                (copy_tag_rc, DashboardHit::CopyVeloxId),
                (edit_tag_rc, DashboardHit::EditUsername),
                (add_tag_rc, DashboardHit::AddFriend),
            ] {
                if let Some(c) = intersect_rects(rc, vp) {
                    hits.push(HitRegion { rect: c, hit });
                }
            }

            // Net Row 2: Chiave Personale & Ospiti
            let key_sub = if vm.has_personal_key {
                tr("Chiave Personale attiva · accesso rapido su LAN/Tailscale")
            } else {
                tr("Chiave Personale non impostata · PIN e inviti ospite")
            };
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(2),
                SETTINGS_NET_ROW_H,
                276.0,
                true,
                &div_brush,
                tr("Chiave Personale & Ospiti"),
                key_sub,
            );
            let inv_btn = DipRect::new(vp.x + vp.w - 134.0, net_row_y(2) + 11.0, 118.0, 32.0);
            let key_btn = DipRect::new(inv_btn.x - 132.0, net_row_y(2) + 11.0, 124.0, 32.0);
            self.draw_compact_secondary_button(
                key_btn,
                tr("Chiave & PIN"),
                vm.hovered == Some(DashboardHit::OpenPersonalKeyModal),
                vm.pressed == Some(DashboardHit::OpenPersonalKeyModal),
                false,
            );
            self.draw_compact_secondary_button(
                inv_btn,
                tr("+ Invita Ospite"),
                vm.hovered == Some(DashboardHit::InviteFriend),
                vm.pressed == Some(DashboardHit::InviteFriend),
                false,
            );
            for (rc, hit) in [
                (key_btn, DashboardHit::OpenPersonalKeyModal),
                (inv_btn, DashboardHit::InviteFriend),
            ] {
                if let Some(c) = intersect_rects(rc, vp) {
                    hits.push(HitRegion { rect: c, hit });
                }
            }

            // Net Row 3: Server Signaling P2P
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(3),
                SETTINGS_NET_ROW_H,
                168.0,
                true,
                &div_brush,
                tr("Server Signaling P2P"),
                &vm.signaling_display,
            );
            let sig_btn = DipRect::new(vp.x + vp.w - 156.0, net_row_y(3) + 11.0, 140.0, 32.0);
            self.draw_secondary_button(
                sig_btn,
                tr("Configura"),
                vm.hovered == Some(DashboardHit::OpenSignalingModal),
                vm.pressed == Some(DashboardHit::OpenSignalingModal),
                false,
            );
            if let Some(c) = intersect_rects(sig_btn, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::OpenSignalingModal,
                });
            }

            // Net Row 4: GitHub Token
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(4),
                SETTINGS_NET_ROW_H,
                188.0,
                true,
                &div_brush,
                "GitHub Token",
                tr("Opzionale per ricevere aggiornamenti da repository privati"),
            );
            let gh_btn = DipRect::new(vp.x + vp.w - 176.0, net_row_y(4) + 11.0, 160.0, 32.0);
            self.draw_secondary_button(
                gh_btn,
                if vm.has_github_token {
                    "GitHub Token ✓"
                } else {
                    tr("Imposta da appunti")
                },
                vm.hovered == Some(DashboardHit::ConfigureGitHubToken),
                vm.pressed == Some(DashboardHit::ConfigureGitHubToken),
                false,
            );
            if let Some(c) = intersect_rects(gh_btn, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::ConfigureGitHubToken,
                });
            }

            // Net Rows 5..6 (2-row interactive diagram): Mappa Monitor KVM
            let map_y = net_row_y(5);
            let map_h = 2.0 * SETTINGS_NET_ROW_H;
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                map_y,
                map_h,
                318.0,
                true,
                &div_brush,
                tr("Mappa Monitor KVM"),
                tr("Clicca il lato attorno a Questo PC dove si trova l'altro schermo"),
            );

            let map_right = vp.x + vp.w - 16.0;
            let off_rc = DipRect::new(map_right - 52.0, map_y + 41.0, 52.0, 26.0);
            let right_rc = DipRect::new(off_rc.x - 6.0 - 66.0, map_y + 41.0, 66.0, 26.0);
            let pc_box = DipRect::new(right_rc.x - 6.0 - 92.0, map_y + 37.0, 92.0, 34.0);
            let left_rc = DipRect::new(pc_box.x - 6.0 - 66.0, map_y + 41.0, 66.0, 26.0);
            let top_rc = DipRect::new(pc_box.x + 13.0, map_y + 7.0, 66.0, 24.0);
            let bot_rc = DipRect::new(pc_box.x + 13.0, map_y + 77.0, 66.0, 24.0);

            self.fill_and_stroke_rrect(pc_box, 9.0, t.track_recessed, t.accent_border, 1.1);
            self.draw_text(
                tr("Questo PC"),
                &self.formats.pill_small,
                pc_box,
                t.text_primary,
            );

            for (edge, rc, label) in [
                (KvmEdge::Left, left_rc, tr("Sinistra")),
                (KvmEdge::Right, right_rc, tr("Destra")),
                (KvmEdge::Top, top_rc, tr("Alto")),
                (KvmEdge::Bottom, bot_rc, tr("Basso")),
                (KvmEdge::Off, off_rc, tr("Off")),
            ] {
                let hit = DashboardHit::SettingKvmEdgeSelect(edge);
                let active = vm.settings.kvm_edge == edge;
                let hov = vm.hovered == Some(hit);
                let prs = vm.pressed == Some(hit);
                if active {
                    self.fill_and_stroke_rrect(
                        rc,
                        rc.h * 0.5,
                        if prs { t.accent_bg_hover } else { t.accent_bg },
                        t.accent_border,
                        1.1,
                    );
                    self.draw_text(label, &self.formats.pill_small, rc, t.accent);
                } else {
                    self.fill_and_stroke_rrect(
                        rc,
                        rc.h * 0.5,
                        if prs {
                            t.tile_press
                        } else if hov {
                            t.tile_hover
                        } else {
                            t.tile_rest
                        },
                        t.tile_border,
                        1.0,
                    );
                    self.draw_text(
                        label,
                        &self.formats.pill_small,
                        rc,
                        if hov { t.text_primary } else { t.text_secondary },
                    );
                }
                if let Some(c) = intersect_rects(rc, vp) {
                    hits.push(HitRegion { rect: c, hit });
                }
            }

            // Net Row 7: Dispositivo KVM
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(7),
                SETTINGS_NET_ROW_H,
                218.0,
                true,
                &div_brush,
                tr("Dispositivo KVM"),
                &vm.kvm_status_subtitle,
            );
            let kvm_target_btn =
                DipRect::new(vp.x + vp.w - 206.0, net_row_y(7) + 11.0, 190.0, 32.0);
            self.draw_secondary_button(
                kvm_target_btn,
                &vm.kvm_target_label,
                vm.hovered == Some(DashboardHit::CycleKvmTarget),
                vm.pressed == Some(DashboardHit::CycleKvmTarget),
                false,
            );
            if let Some(c) = intersect_rects(kvm_target_btn, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::CycleKvmTarget,
                });
            }

            // Net Row 8: Resistenza bordo KVM
            let kvm_res_w = (vp.w * 0.42).clamp(242.0, 286.0);
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(8),
                SETTINGS_NET_ROW_H,
                kvm_res_w + 26.0,
                true,
                &div_brush,
                tr("Resistenza bordo KVM"),
                tr("Ritardo al bordo schermo per evitare passaggi accidentali"),
            );
            self.draw_segmented_track_clipped(
                DipRect::new(
                    vp.x + vp.w - kvm_res_w - 16.0,
                    net_row_y(8) + 11.0,
                    kvm_res_w,
                    32.0,
                ),
                &[
                    SettingOptionSpec {
                        label: "0 ms",
                        weight: 1.0,
                        hit: DashboardHit::SettingKvmResistanceMs(0),
                        active: vm.settings.kvm_edge_resistance_ms == 0,
                    },
                    SettingOptionSpec {
                        label: "80 ms",
                        weight: 1.0,
                        hit: DashboardHit::SettingKvmResistanceMs(80),
                        active: vm.settings.kvm_edge_resistance_ms == 80,
                    },
                    SettingOptionSpec {
                        label: "160 ms",
                        weight: 1.0,
                        hit: DashboardHit::SettingKvmResistanceMs(160),
                        active: vm.settings.kvm_edge_resistance_ms == 160,
                    },
                    SettingOptionSpec {
                        label: "300 ms",
                        weight: 1.0,
                        hit: DashboardHit::SettingKvmResistanceMs(300),
                        active: vm.settings.kvm_edge_resistance_ms == 300,
                    },
                ],
                vm,
                vp,
                hits,
            );

            // Net Row 9: Protezione arrivo KVM
            let kvm_guard_w = (vp.w * 0.36).clamp(220.0, 256.0);
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(9),
                SETTINGS_NET_ROW_H,
                kvm_guard_w + 26.0,
                true,
                &div_brush,
                tr("Protezione arrivo KVM"),
                tr("Tempo di grazia dopo l'arrivo prima del rientro sul bordo opposto"),
            );
            self.draw_segmented_track_clipped(
                DipRect::new(
                    vp.x + vp.w - kvm_guard_w - 16.0,
                    net_row_y(9) + 11.0,
                    kvm_guard_w,
                    32.0,
                ),
                &[
                    SettingOptionSpec {
                        label: "100 ms",
                        weight: 1.0,
                        hit: DashboardHit::SettingKvmArrivalGuardMs(100),
                        active: vm.settings.kvm_arrival_guard_ms == 100,
                    },
                    SettingOptionSpec {
                        label: "250 ms",
                        weight: 1.0,
                        hit: DashboardHit::SettingKvmArrivalGuardMs(250),
                        active: vm.settings.kvm_arrival_guard_ms == 250,
                    },
                    SettingOptionSpec {
                        label: "500 ms",
                        weight: 1.0,
                        hit: DashboardHit::SettingKvmArrivalGuardMs(500),
                        active: vm.settings.kvm_arrival_guard_ms == 500,
                    },
                ],
                vm,
                vp,
                hits,
            );

            // Net Row 10: Scorciatoia salto KVM (`Ctrl+Alt+J`)
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(10),
                SETTINGS_NET_ROW_H,
                210.0,
                true,
                &div_brush,
                tr("Salto rapido KVM (Ctrl+Alt+J)"),
                tr("Salta istantaneamente al dispositivo KVM con Ctrl+Alt+J"),
            );
            self.draw_segmented_track_clipped(
                DipRect::new(vp.x + vp.w - 196.0, net_row_y(10) + 11.0, 180.0, 32.0),
                &[
                    SettingOptionSpec {
                        label: "ON",
                        weight: 1.0,
                        hit: DashboardHit::SettingKvmJumpHotkey(true),
                        active: vm.settings.kvm_jump_hotkey_enabled,
                    },
                    SettingOptionSpec {
                        label: "OFF",
                        weight: 1.0,
                        hit: DashboardHit::SettingKvmJumpHotkey(false),
                        active: !vm.settings.kvm_jump_hotkey_enabled,
                    },
                ],
                vm,
                vp,
                hits,
            );

            // Net Row 11: Max Client Simultanei
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(11),
                SETTINGS_NET_ROW_H,
                188.0,
                true,
                &div_brush,
                tr("Max Client Simultanei"),
                tr("Multi-client fan-out contemporaneo (clicca per ciclare 1–4)"),
            );
            let max_cli_label = if vm.settings.host_max_clients <= 1 {
                "1 client".to_owned()
            } else {
                pick(
                    format!("{} client", vm.settings.host_max_clients),
                    format!("{} clients", vm.settings.host_max_clients),
                )
            };
            let max_cli_btn = DipRect::new(vp.x + vp.w - 176.0, net_row_y(11) + 11.0, 160.0, 32.0);
            if vm.settings.host_max_clients > 1 {
                self.draw_accent_outline_button(
                    max_cli_btn,
                    &max_cli_label,
                    vm.hovered == Some(DashboardHit::CycleHostMaxClients),
                    vm.pressed == Some(DashboardHit::CycleHostMaxClients),
                );
            } else {
                self.draw_secondary_button(
                    max_cli_btn,
                    &max_cli_label,
                    vm.hovered == Some(DashboardHit::CycleHostMaxClients),
                    vm.pressed == Some(DashboardHit::CycleHostMaxClients),
                    false,
                );
            }
            if let Some(c) = intersect_rects(max_cli_btn, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::CycleHostMaxClients,
                });
            }

            // Net Row 12: Server Relay UDP
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(12),
                SETTINGS_NET_ROW_H,
                188.0,
                true,
                &div_brush,
                tr("Server Relay UDP"),
                &vm.relay_display,
            );
            let relay_btn = DipRect::new(vp.x + vp.w - 176.0, net_row_y(12) + 11.0, 160.0, 32.0);
            self.draw_secondary_button(
                relay_btn,
                if vm.has_relay_server {
                    tr("Relay attivo (rimuovi)")
                } else {
                    tr("Imposta da appunti")
                },
                vm.hovered == Some(DashboardHit::ConfigureRelayServer),
                vm.pressed == Some(DashboardHit::ConfigureRelayServer),
                false,
            );
            if let Some(c) = intersect_rects(relay_btn, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::ConfigureRelayServer,
                });
            }

            // Net Row 13: Driver opzionali
            let drv_y = net_row_y(13);
            if let Some(ref db) = div_brush {
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: vp.x + 18.0,
                        y: drv_y,
                    },
                    D2D_POINT_2F {
                        x: vp.x + vp.w - 18.0,
                        y: drv_y,
                    },
                    db,
                    1.0,
                    None,
                );
            }
            self.draw_text(
                tr("Driver opzionali"),
                &self.formats.setting_label,
                DipRect::new(vp.x + 18.0, drv_y + 8.0, 220.0, 18.0),
                t.text_primary,
            );
            self.draw_text(
                &vm.optional_drivers_status,
                &self.formats.small,
                DipRect::new(vp.x + 18.0, drv_y + 28.0, vp.w - 36.0, 18.0),
                t.text_secondary,
            );

            // Net Row 14: Display Virtuale (1-click Medium Integrity installer)
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(14),
                SETTINGS_NET_ROW_H,
                232.0,
                true,
                &div_brush,
                tr("Display Virtuale"),
                tr("Driver monitor virtuale 1-click (headless, 20:9, 120Hz)"),
            );
            let vdd_btn = install_virtual_display_btn_rect(vp.x, vp.w, net_card.y);
            self.draw_accent_outline_button(
                vdd_btn,
                tr("Installa Display Virtuale"),
                vm.hovered == Some(DashboardHit::InstallVirtualDisplay),
                vm.pressed == Some(DashboardHit::InstallVirtualDisplay),
            );
            if let Some(c) = intersect_rects(vdd_btn, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::InstallVirtualDisplay,
                });
            }

            // Active guest invites strip (revocable with ×)
            if has_guests {
                let gy = net_row_y(15) + 4.0;
                if let Some(ref db) = div_brush {
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: vp.x + 18.0,
                            y: gy - 4.0,
                        },
                        D2D_POINT_2F {
                            x: vp.x + vp.w - 18.0,
                            y: gy - 4.0,
                        },
                        db,
                        1.0,
                        None,
                    );
                }
                self.draw_text(
                    tr("Chiavi ospite attive (clicca × per revocare):"),
                    &self.formats.small,
                    DipRect::new(vp.x + 18.0, gy + 2.0, 400.0, 16.0),
                    t.text_muted,
                );
                let visible_guests = vm.guest_invites.len().min(4);
                let gap = 8.0;
                let iw = ((vp.w - 36.0 - gap * ((visible_guests.saturating_sub(1)) as f32))
                    / (visible_guests.max(1) as f32))
                    .clamp(120.0, 186.0);
                let mut gx = vp.x + 18.0;
                for inv in vm.guest_invites.iter().take(4) {
                    let item_rc = DipRect::new(gx, gy + 22.0, iw, 32.0);
                    self.fill_and_stroke_rrect(
                        item_rc,
                        10.0,
                        t.track_recessed,
                        t.tile_border,
                        1.0,
                    );
                    let lbl = format!("{} · {}", inv.name, inv.access_label);
                    self.draw_text(
                        &lbl,
                        &self.formats.small,
                        DipRect::new(gx + 10.0, gy + 22.0, (iw - 36.0).max(40.0), 32.0),
                        t.text_primary,
                    );
                    let rem_rc = DipRect::new(gx + iw - 26.0, gy + 27.0, 22.0, 22.0);
                    let rem_hov = vm.hovered == Some(DashboardHit::CardRemove(inv.combo_index));
                    self.fill_and_stroke_rrect(
                        rem_rc,
                        7.0,
                        if rem_hov {
                            t.red_bg_hover
                        } else {
                            t.tile_rest
                        },
                        if rem_hov {
                            t.red_border
                        } else {
                            t.tile_border
                        },
                        1.0,
                    );
                    self.draw_icon_close(
                        rem_rc.x + 11.0,
                        rem_rc.y + 11.0,
                        if rem_hov {
                            t.red_text
                        } else {
                            t.text_muted
                        },
                    );
                    if let Some(c) = intersect_rects(rem_rc, vp) {
                        hits.push(HitRegion {
                            rect: c,
                            hit: DashboardHit::CardRemove(inv.combo_index),
                        });
                    }
                    gx += iw + gap;
                }
            }

            // Reset Defaults Button
            let reset_rc = DipRect::new(
                vp.x + vp.w - 190.0,
                net_card.y + net_card.h + 12.0,
                190.0,
                34.0,
            );
            self.draw_secondary_button(
                reset_rc,
                tr("Ripristina predefiniti"),
                vm.hovered == Some(DashboardHit::SettingsResetDefaults),
                vm.pressed == Some(DashboardHit::SettingsResetDefaults),
                false,
            );
            if let Some(c) = intersect_rects(reset_rc, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::SettingsResetDefaults,
                });
            }
        }

        rt.PopAxisAlignedClip();
        self.draw_scrollbar(vp, clamped_scroll, max_scroll);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_settings_row_header(
        &self,
        card_x: f32,
        card_w: f32,
        ry: f32,
        row_h: f32,
        right_reserved_w: f32,
        draw_divider: bool,
        div_brush: &Option<ID2D1Brush>,
        title: &str,
        subtitle: &str,
    ) {
        if draw_divider {
            if let Some(ref db) = div_brush {
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: card_x + 18.0,
                        y: ry,
                    },
                    D2D_POINT_2F {
                        x: card_x + card_w - 18.0,
                        y: ry,
                    },
                    db,
                    1.0,
                    None,
                );
            }
        }
        let label_w = (card_w - right_reserved_w - 24.0).max(160.0);
        let title_y = ry + if row_h >= 50.0 { 7.0 } else { 5.0 };
        let sub_y = ry + if row_h >= 50.0 { 26.0 } else { 23.0 };
        self.draw_text(
            title,
            &self.formats.setting_label,
            DipRect::new(card_x + 18.0, title_y, label_w, 18.0),
            self.theme.text_primary,
        );
        self.draw_text(
            subtitle,
            &self.formats.small,
            DipRect::new(card_x + 18.0, sub_y, label_w, 16.0),
            self.theme.text_muted,
        );
    }

    unsafe fn draw_disabled_setting_pill(&self, rc: DipRect, label: &str) {
        self.fill_and_stroke_rrect(
            rc,
            rc.h * 0.5,
            self.theme.track_recessed,
            self.theme.tile_border,
            1.0,
        );
        self.draw_text(
            label,
            &self.formats.small_center,
            rc,
            self.theme.text_muted,
        );
    }

    unsafe fn draw_segmented_track_clipped(
        &self,
        track: DipRect,
        options: &[SettingOptionSpec],
        vm: &DashboardRenderVm,
        clip_bounds: DipRect,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        self.fill_and_stroke_rrect(
            track,
            track.h * 0.5,
            self.theme.track_recessed,
            self.theme.tile_border,
            1.0,
        );
        let weights: Vec<f32> = options.iter().map(|o| o.weight).collect();
        let rects = split_pill_rects(track, &weights);
        for (opt, rect) in options.iter().zip(rects) {
            let hov = vm.hovered == Some(opt.hit);
            self.draw_settings_pill(rect, opt.label, opt.active, hov);
            if let Some(clipped) = intersect_rects(rect, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: opt.hit,
                });
            }
        }
    }

    // ── Universal Connect, Pending Friend Requests, Worldwide Search & Tag CTA Banners ────────

    unsafe fn draw_universal_connect_banner(
        &self,
        rc: DipRect,
        cta: &UniversalConnectCtaVm,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
        clip_bounds: DipRect,
    ) {
        let t = &self.theme;
        let hovered = vm.hovered == Some(DashboardHit::ConnectUniversalInput);
        let pressed = vm.pressed == Some(DashboardHit::ConnectUniversalInput);
        self.fill_and_stroke_rrect(
            rc,
            16.0,
            if hovered {
                t.accent_bg_hover
            } else {
                t.accent_bg
            },
            if hovered { t.accent } else { t.accent_border },
            1.15,
        );
        if t.is_glass {
            self.draw_top_rim(rc, 16.0, if hovered { 0.20 } else { 0.12 });
        }

        let badge = DipRect::new(rc.x + 14.0, rc.y + 12.0, 40.0, 40.0);
        self.fill_and_stroke_rrect(badge, 12.0, t.track_recessed, t.accent_border, 1.0);
        self.draw_icon_qr(badge.x + 11.0, badge.y + 11.0, t.accent);

        let text_w = (rc.w - 244.0).max(160.0);
        self.draw_text(
            &cta.title,
            &self.formats.card_title,
            DipRect::new(rc.x + 66.0, rc.y + 10.0, text_w, 22.0),
            t.text_primary,
        );
        self.draw_text(
            &cta.subtitle,
            &self.formats.small,
            DipRect::new(rc.x + 66.0, rc.y + 34.0, text_w, 18.0),
            t.text_secondary,
        );

        let btn_rc = DipRect::new(rc.x + rc.w - 166.0, rc.y + 14.0, 152.0, 36.0);
        self.draw_accent_pill_button(btn_rc, &cta.button_label, hovered, pressed, 18.0);

        if let Some(clipped) = intersect_rects(rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::ConnectUniversalInput,
            });
        }
    }

    unsafe fn draw_pending_cloud_friend_card(
        &self,
        rc: DipRect,
        req: &PendingCloudFriendVm,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
        clip_bounds: DipRect,
    ) {
        let t = &self.theme;
        self.draw_stage_glass_card(rc, 16.0, false);
        if let Ok(ab) = solid(&self.rt, t.amber_border) {
            self.rt
                .DrawRoundedRectangle(&rc.rounded(16.0), &ab, 1.15, None);
        }
        let lay = compute_pending_friend_card_layout(rc);

        self.fill_and_stroke_rrect(lay.badge, 10.0, t.amber_bg, t.amber_border, 1.0);
        self.draw_text(
            tr("Richiesta di amicizia"),
            &self.formats.micro_center,
            lay.badge,
            t.amber_text,
        );

        self.fill_and_stroke_rrect(lay.code_pill, 10.0, t.accent_bg, t.accent_border, 1.0);
        let code_txt = pick(
            format!("Codice: {}", req.security_code),
            format!("Code: {}", req.security_code),
        );
        self.draw_text(
            &code_txt,
            &self.formats.pill_small,
            lay.code_pill,
            t.accent,
        );

        self.draw_text(
            &req.from_name,
            &self.formats.card_title,
            lay.name_line,
            t.text_primary,
        );
        self.draw_text(
            &req.from_tag,
            &self.formats.mono_small,
            lay.tag_line,
            t.accent,
        );

        let hit_always = DashboardHit::AcceptCloudFriendAlways(req.index);
        let hit_ask = DashboardHit::AcceptCloudFriendAsk(req.index);
        let hit_deny = DashboardHit::DenyCloudFriend(req.index);

        self.draw_accent_pill_button(
            lay.btn_always,
            tr("Accetta (Libero)"),
            vm.hovered == Some(hit_always),
            vm.pressed == Some(hit_always),
            16.0,
        );
        self.draw_compact_secondary_button(
            lay.btn_ask,
            tr("Conferma"),
            vm.hovered == Some(hit_ask),
            vm.pressed == Some(hit_ask),
            false,
        );
        self.draw_danger_button(
            lay.btn_deny,
            tr("Rifiuta"),
            vm.hovered == Some(hit_deny),
            vm.pressed == Some(hit_deny),
        );

        for (btn_rc, hit) in [
            (lay.btn_always, hit_always),
            (lay.btn_ask, hit_ask),
            (lay.btn_deny, hit_deny),
        ] {
            if let Some(clipped) = intersect_rects(btn_rc, clip_bounds) {
                hits.push(HitRegion { rect: clipped, hit });
            }
        }
    }

    unsafe fn draw_cloud_search_result_row(
        &self,
        rc: DipRect,
        peer: &CloudSearchResultVm,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
        clip_bounds: DipRect,
    ) {
        let t = &self.theme;
        let hit = DashboardHit::CloudAddFriend(peer.index);
        let hovered = vm.hovered == Some(hit);
        let pressed = vm.pressed == Some(hit);
        self.draw_stage_glass_card(rc, 20.0, hovered);

        let sil_cx = rc.x + 34.0;
        let sil_cy = rc.y + rc.h * 0.5;
        match peer.icon {
            DeviceIconKind::WindowsPc => {
                self.draw_card_pc_silhouette(sil_cx, sil_cy, peer.online, 0.68)
            }
            DeviceIconKind::AndroidPhone => {
                self.draw_card_phone_silhouette(sil_cx, sil_cy, peer.online, 0.68)
            }
        }

        let add_btn = DipRect::new(rc.x + rc.w - 158.0, rc.y + 15.0, 144.0, 32.0);
        let status_x = add_btn.x - 78.0;
        let text_w = (status_x - (rc.x + 64.0) - 10.0).max(120.0);

        self.draw_text(
            &peer.display_name,
            &self.formats.setting_label,
            DipRect::new(rc.x + 64.0, rc.y + 10.0, text_w, 20.0),
            t.text_primary,
        );
        self.draw_text(
            &peer.user_tag,
            &self.formats.mono_small,
            DipRect::new(rc.x + 64.0, rc.y + 32.0, text_w, 20.0),
            t.accent,
        );

        let status_y = rc.y + rc.h * 0.5;
        if peer.online {
            self.draw_glow_dot(status_x, status_y, 3.4, C_GREEN);
            self.draw_text(
                "Online",
                &self.formats.small,
                DipRect::new(status_x + 10.0, rc.y + 22.0, 62.0, 18.0),
                t.green_text,
            );
        } else {
            if let Ok(b) = solid(&self.rt, t.text_muted) {
                self.rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: status_x,
                            y: status_y,
                        },
                        radiusX: 3.2,
                        radiusY: 3.2,
                    },
                    &b,
                    1.4,
                    None,
                );
            }
            self.draw_text(
                "Offline",
                &self.formats.small,
                DipRect::new(status_x + 10.0, rc.y + 22.0, 62.0, 18.0),
                t.text_muted,
            );
        }

        self.draw_accent_pill_button(add_btn, tr("+ Aggiungi Amico"), hovered, pressed, 16.0);
        if let Some(clipped) = intersect_rects(add_btn, clip_bounds) {
            hits.push(HitRegion { rect: clipped, hit });
        }
    }

    unsafe fn draw_search_tag_cta_banner(
        &self,
        rc: DipRect,
        target_tag: &str,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
        clip_bounds: DipRect,
    ) {
        let t = &self.theme;
        let hovered = vm.hovered == Some(DashboardHit::SearchAddByTag);
        let pressed = vm.pressed == Some(DashboardHit::SearchAddByTag);
        self.fill_and_stroke_rrect(
            rc,
            16.0,
            if hovered {
                t.accent_bg_hover
            } else {
                t.accent_bg
            },
            if hovered { t.accent } else { t.accent_border },
            1.15,
        );
        if t.is_glass {
            self.draw_top_rim(rc, 16.0, if hovered { 0.20 } else { 0.12 });
        }

        let badge = DipRect::new(rc.x + 14.0, rc.y + 12.0, 40.0, 40.0);
        self.fill_and_stroke_rrect(badge, 12.0, t.track_recessed, t.accent_border, 1.0);
        self.draw_icon_search(badge.x + 20.0, badge.y + 20.0, t.accent);

        let title = pick(
            format!("Invia richiesta di amicizia a \"{target_tag}\""),
            format!("Send friend request to \"{target_tag}\""),
        );
        let text_w = (rc.w - 244.0).max(160.0);
        self.draw_text(
            &title,
            &self.formats.card_title,
            DipRect::new(rc.x + 66.0, rc.y + 10.0, text_w, 22.0),
            t.text_primary,
        );
        self.draw_text(
            tr("Consegna E2E globale (Internet) e locale (LAN / Tailscale)"),
            &self.formats.small,
            DipRect::new(rc.x + 66.0, rc.y + 34.0, text_w, 18.0),
            t.text_secondary,
        );

        let btn_rc = DipRect::new(rc.x + rc.w - 166.0, rc.y + 14.0, 152.0, 36.0);
        self.draw_accent_pill_button(btn_rc, tr("+ Aggiungi Amico"), hovered, pressed, 18.0);

        if let Some(clipped) = intersect_rects(rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::SearchAddByTag,
            });
        }
    }

    // ── Centered In-App Approval Modal (`480 × 360` DIP, `radius: 20px`) ──────────────────────

    unsafe fn draw_pending_approval_modal(
        &self,
        ap: &PendingApprovalVm,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        if ap.request_id.trim().is_empty() {
            return;
        }
        let rt = &self.rt;
        let t = &self.theme;
        let full = DipRect::new(0.0, 0.0, canvas_w, canvas_h);
        let mt = vm.anim.modal_t.clamp(0.0, 1.0);
        let slide_y = (1.0 - mt) * 8.0;

        let dim_col = if t.is_light {
            rgba(0x0B, 0x0D, 0x14, 0.42 * mt.clamp(0.08, 1.0))
        } else {
            rgba(0x08, 0x08, 0x0C, 0.72 * mt.clamp(0.08, 1.0))
        };
        if let Ok(dim) = solid(rt, dim_col) {
            rt.FillRectangle(&full.to_d2d(), &dim);
        }
        hits.push(HitRegion {
            rect: full,
            hit: DashboardHit::ModalBackdropConsume,
        });

        let card = approval_modal_rect(canvas_w, canvas_h).offset_y(slide_y);
        if t.is_glass {
            self.fill_radial_glow(
                card.x + card.w * 0.5,
                card.y + 30.0,
                260.0,
                110.0,
                t.bloom_primary_inner,
                t.bloom_primary_outer,
            );
        }
        self.draw_modal_glass_card(card, 20.0, t.accent_border, 1.4);
        hits.push(HitRegion {
            rect: card,
            hit: DashboardHit::ModalBackdropConsume,
        });

        let loc_label = if ap.location.trim().is_empty() {
            tr("Rete esterna (WAN)")
        } else {
            ap.location.trim()
        };
        let distinct_tag = (!ap.from_tag.trim().is_empty()
            && !ap.from_tag.trim().eq_ignore_ascii_case(ap.from_name.trim()))
        .then_some(ap.from_tag.trim());
        let layout = compute_approval_modal_layout(card, loc_label, distinct_tag);

        self.draw_text(
            tr("Richiesta di connessione"),
            &self.formats.h2_center,
            layout.title,
            t.text_primary,
        );
        let low_time = ap.seconds_left <= 10;
        self.fill_and_stroke_rrect(
            layout.timer,
            11.0,
            if low_time { t.amber_bg } else { t.accent_bg },
            if low_time {
                t.amber_border
            } else {
                t.accent_border
            },
            1.0,
        );
        let timer_label = format!("{}s", ap.seconds_left);
        self.draw_text(
            &timer_label,
            &self.formats.pill_small,
            layout.timer,
            if low_time { t.amber_text } else { t.accent },
        );

        self.draw_text(
            &ap.from_name,
            &self.formats.title_center,
            layout.device_name,
            t.text_primary,
        );

        let (loc_bg, loc_border, loc_fg, loc_dot) = match classify_approval_location_tone(loc_label)
        {
            ApprovalLocationTone::LocalLan => (t.green_bg, t.green_border, t.green_text, C_GREEN),
            ApprovalLocationTone::Tailscale => {
                (t.accent_bg, t.accent_border, t.accent, t.accent_vivid)
            }
            ApprovalLocationTone::ExternalWan => {
                (t.amber_bg, t.amber_border, t.amber_text, t.amber_vivid)
            }
        };
        self.fill_and_stroke_rrect(layout.location_pill, 12.0, loc_bg, loc_border, 1.0);
        self.draw_glow_dot(
            layout.location_pill.x + 12.0,
            layout.location_pill.y + layout.location_pill.h * 0.5,
            3.2,
            loc_dot,
        );
        self.draw_text(
            loc_label,
            &self.formats.pill_small,
            DipRect::new(
                layout.location_pill.x + 18.0,
                layout.location_pill.y,
                (layout.location_pill.w - 24.0).max(16.0),
                layout.location_pill.h,
            ),
            loc_fg,
        );
        if let (Some(tag_rc), Some(tag_str)) = (layout.tag_pill, distinct_tag) {
            self.fill_and_stroke_rrect(tag_rc, 12.0, t.tile_rest, t.tile_border, 1.0);
            self.draw_text(
                tag_str,
                &self.formats.pill_small,
                DipRect::new(
                    tag_rc.x + 8.0,
                    tag_rc.y,
                    (tag_rc.w - 16.0).max(16.0),
                    tag_rc.h,
                ),
                t.text_secondary,
            );
        }

        let action_line = if ap.is_friend_request {
            if ap.already_known {
                tr("Vuole collegarsi · aggiornerà il permesso")
            } else {
                tr("Vuole aggiungerti agli amici")
            }
        } else {
            tr("Vuole connettersi a questo PC")
        };
        self.draw_text(
            action_line,
            &self.formats.small_center_wrap,
            layout.action_line,
            t.text_secondary,
        );

        let center_box = layout.center_box;
        if !ap.security_code.trim().is_empty() {
            self.fill_and_stroke_rrect(
                center_box,
                16.0,
                t.accent_bg,
                t.accent_border,
                1.2,
            );
            if t.is_glass {
                self.draw_top_rim(center_box, 16.0, 0.15);
            }
            self.draw_text(
                tr("CODICE DI SICUREZZA"),
                &self.formats.micro_center,
                DipRect::new(
                    center_box.x + 12.0,
                    center_box.y + 14.0,
                    center_box.w - 24.0,
                    16.0,
                ),
                t.accent,
            );
            self.draw_text(
                &ap.security_code,
                &self.formats.security_code_big,
                DipRect::new(
                    center_box.x + 12.0,
                    center_box.y + 38.0,
                    center_box.w - 24.0,
                    46.0,
                ),
                t.text_primary,
            );
            self.draw_text(
                tr("Controlla che questo codice sia uguale sull'altro dispositivo"),
                &self.formats.small_center_wrap,
                DipRect::new(
                    center_box.x + 14.0,
                    center_box.y + 92.0,
                    center_box.w - 28.0,
                    36.0,
                ),
                t.text_secondary,
            );
        } else {
            self.fill_and_stroke_rrect(center_box, 16.0, t.track_recessed, t.tile_border, 1.0);
            self.draw_glow_dot(
                center_box.x + center_box.w * 0.5,
                center_box.y + 32.0,
                5.5,
                C_GREEN,
            );
            self.draw_text(
                tr("Dispositivo già riconosciuto"),
                &self.formats.body_center_bold,
                DipRect::new(
                    center_box.x + 16.0,
                    center_box.y + 50.0,
                    center_box.w - 32.0,
                    22.0,
                ),
                t.green_text,
            );
            self.draw_text(
                tr("Scegli se consentire controllo completo, solo vista o rifiutare."),
                &self.formats.small_center_wrap,
                DipRect::new(
                    center_box.x + 16.0,
                    center_box.y + 80.0,
                    center_box.w - 32.0,
                    40.0,
                ),
                t.text_secondary,
            );
        }

        let (lbl_primary, lbl_secondary) = if ap.is_friend_request {
            (tr("Consenti sempre"), tr("Chiedi ogni volta"))
        } else {
            (tr("Controllo completo"), tr("Solo vista"))
        };

        self.draw_accent_pill_button(
            layout.btn_accept_always,
            lbl_primary,
            vm.hovered == Some(DashboardHit::ApprovalAcceptAlways),
            vm.pressed == Some(DashboardHit::ApprovalAcceptAlways),
            21.0,
        );
        self.draw_glass_pill_button(
            layout.btn_accept_once,
            lbl_secondary,
            vm.hovered == Some(DashboardHit::ApprovalAcceptOnce),
            vm.pressed == Some(DashboardHit::ApprovalAcceptOnce),
            21.0,
        );
        self.draw_danger_button(
            layout.btn_deny,
            tr("Rifiuta"),
            vm.hovered == Some(DashboardHit::ApprovalDeny),
            vm.pressed == Some(DashboardHit::ApprovalDeny),
        );

        hits.push(HitRegion {
            rect: layout.btn_accept_always,
            hit: DashboardHit::ApprovalAcceptAlways,
        });
        hits.push(HitRegion {
            rect: layout.btn_accept_once,
            hit: DashboardHit::ApprovalAcceptOnce,
        });
        hits.push(HitRegion {
            rect: layout.btn_deny,
            hit: DashboardHit::ApprovalDeny,
        });
    }

    // ── Standalone Direct2D Modal Dialog Scene ────────────────────────────────────────────────

    unsafe fn draw_modal_scene(&self, vm: &ModalRenderVm, hits: &mut Vec<HitRegion<ModalHit>>) {
        let t = &self.theme;
        let (w, h) = match vm.kind {
            ModalVmKind::RenameDevice => (MODAL_RENAME_W as f32, MODAL_RENAME_H as f32),
            ModalVmKind::ManualConnect => (MODAL_MANUAL_W as f32, MODAL_MANUAL_H as f32),
            ModalVmKind::PersonalKey => (MODAL_KEY_W as f32, MODAL_KEY_H as f32),
            ModalVmKind::InviteFriend => (MODAL_INVITE_W as f32, MODAL_INVITE_H as f32),
            ModalVmKind::AddFriend => (MODAL_ADD_W as f32, MODAL_ADD_H as f32),
            ModalVmKind::EditUsername => (MODAL_USERNAME_W as f32, MODAL_USERNAME_H as f32),
            ModalVmKind::QuickReplyNotification => {
                (MODAL_QUICK_REPLY_W as f32, MODAL_QUICK_REPLY_H as f32)
            }
        };
        self.draw_aether_canvas(w, h);
        let frame = DipRect::new(0.5, 0.5, w - 1.0, h - 1.0);
        if let Ok(fb) = solid(&self.rt, t.card_border) {
            self.rt.DrawRectangle(&frame.to_d2d(), &fb, 1.0, None);
        }
        if t.is_glass {
            self.draw_top_rim(DipRect::new(0.0, 0.0, w, h), 8.0, 0.14);
        }

        self.draw_text(
            &vm.title,
            &self.formats.h1,
            DipRect::new(24.0, 16.0, w - 48.0, 26.0),
            t.text_primary,
        );
        self.draw_text(
            &vm.subtitle,
            &self.formats.small,
            DipRect::new(24.0, 42.0, w - 48.0, 18.0),
            t.text_secondary,
        );

        match vm.kind {
            ModalVmKind::RenameDevice => {
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_RENAME_INPUT.0 as f32,
                        RECT_MODAL_RENAME_INPUT.1 as f32,
                        RECT_MODAL_RENAME_INPUT.2 as f32,
                        RECT_MODAL_RENAME_INPUT.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    10.0,
                );
                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 118.0, w - 48.0, 30.0),
                        if vm.feedback_is_err {
                            t.red_text
                        } else {
                            t.green_text
                        },
                    );
                } else {
                    let hint = if vm.extra_info.is_empty() {
                        tr("Max 32 caratteri · lascia vuoto per usare il nome di Windows.")
                    } else {
                        vm.extra_info.as_str()
                    };
                    self.draw_text(
                        hint,
                        &self.formats.small,
                        DipRect::new(24.0, 120.0, w - 48.0, 20.0),
                        t.text_muted,
                    );
                }
                let submit_rc = DipRect::new(24.0, h - 50.0, 240.0, 34.0);
                self.draw_accent_pill_button(
                    submit_rc,
                    tr("Salva nome"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    17.0,
                );
                hits.push(HitRegion {
                    rect: submit_rc,
                    hit: ModalHit::Submit,
                });
                let cancel_rc = DipRect::new(274.0, h - 50.0, 122.0, 34.0);
                self.draw_secondary_button(
                    cancel_rc,
                    tr("Annulla"),
                    vm.hovered == Some(ModalHit::Cancel),
                    vm.pressed == Some(ModalHit::Cancel),
                    false,
                );
                hits.push(HitRegion {
                    rect: cancel_rc,
                    hit: ModalHit::Cancel,
                });
            }
            ModalVmKind::ManualConnect => {
                self.draw_text(
                    tr("CODICE 8 CARATTERI (XXXX-XXXX), LINK VELOX:// O IP"),
                    &self.formats.section,
                    DipRect::new(24.0, 60.0, w - 48.0, 16.0),
                    t.accent,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_MANUAL_TARGET.0 as f32,
                        RECT_MODAL_MANUAL_TARGET.1 as f32,
                        RECT_MODAL_MANUAL_TARGET.2 as f32,
                        RECT_MODAL_MANUAL_TARGET.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    10.0,
                );
                self.draw_text(
                    tr("PIN O CHIAVE PERSONALE (OPZIONALE CON LINK / CODICE)"),
                    &self.formats.section,
                    DipRect::new(24.0, 130.0, w - 48.0, 16.0),
                    t.text_secondary,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_MANUAL_PIN.0 as f32,
                        RECT_MODAL_MANUAL_PIN.1 as f32,
                        RECT_MODAL_MANUAL_PIN.2 as f32,
                        RECT_MODAL_MANUAL_PIN.3 as f32,
                    ),
                    vm.focused_edit == 2,
                    10.0,
                );
                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 192.0, w - 48.0, 36.0),
                        if vm.feedback_is_err {
                            t.red_text
                        } else {
                            t.green_text
                        },
                    );
                }
                let submit_rc = DipRect::new(24.0, h - 50.0, 280.0, 34.0);
                self.draw_accent_pill_button(
                    submit_rc,
                    tr("Connetti"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    17.0,
                );
                hits.push(HitRegion {
                    rect: submit_rc,
                    hit: ModalHit::Submit,
                });
                let cancel_rc = DipRect::new(314.0, h - 50.0, 122.0, 34.0);
                self.draw_secondary_button(
                    cancel_rc,
                    tr("Annulla"),
                    vm.hovered == Some(ModalHit::Cancel),
                    vm.pressed == Some(ModalHit::Cancel),
                    false,
                );
                hits.push(HitRegion {
                    rect: cancel_rc,
                    hit: ModalHit::Cancel,
                });
            }
            ModalVmKind::PersonalKey => {
                self.draw_text(
                    tr("CHIAVE PERSONALE FISSA (SOLO LAN / TAILSCALE)"),
                    &self.formats.section,
                    DipRect::new(24.0, 60.0, w - 48.0, 16.0),
                    t.accent,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_KEY_INPUT.0 as f32,
                        RECT_MODAL_KEY_INPUT.1 as f32,
                        RECT_MODAL_KEY_INPUT.2 as f32,
                        RECT_MODAL_KEY_INPUT.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    10.0,
                );
                let gen_rc = DipRect::new(330.0, 78.0, 110.0, 34.0);
                self.draw_secondary_button(
                    gen_rc,
                    "Gen 80-bit",
                    vm.hovered == Some(ModalHit::GenerateStrongKey),
                    vm.pressed == Some(ModalHit::GenerateStrongKey),
                    false,
                );
                hits.push(HitRegion {
                    rect: gen_rc,
                    hit: ModalHit::GenerateStrongKey,
                });

                let pin_strip = DipRect::new(24.0, 128.0, w - 48.0, 42.0);
                self.fill_and_stroke_rrect(pin_strip, 12.0, t.track_recessed, t.tile_border, 1.0);
                self.draw_text(
                    &vm.extra_info,
                    &self.formats.mono_small,
                    DipRect::new(36.0, 128.0, 180.0, 42.0),
                    t.text_primary,
                );
                let cp_pin_rc = DipRect::new(224.0, 134.0, 96.0, 30.0);
                self.draw_compact_secondary_button(
                    cp_pin_rc,
                    tr("Copia PIN"),
                    vm.hovered == Some(ModalHit::CopyPin),
                    vm.pressed == Some(ModalHit::CopyPin),
                    false,
                );
                hits.push(HitRegion {
                    rect: cp_pin_rc,
                    hit: ModalHit::CopyPin,
                });
                let cp_link_rc = DipRect::new(328.0, 134.0, 102.0, 30.0);
                self.draw_compact_secondary_button(
                    cp_link_rc,
                    tr("Copia Link"),
                    vm.hovered == Some(ModalHit::CopyPrimaryLink),
                    vm.pressed == Some(ModalHit::CopyPrimaryLink),
                    false,
                );
                hits.push(HitRegion {
                    rect: cp_link_rc,
                    hit: ModalHit::CopyPrimaryLink,
                });

                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 180.0, w - 48.0, 40.0),
                        if vm.feedback_is_err {
                            t.amber_text
                        } else {
                            t.green_text
                        },
                    );
                }

                let submit_rc = DipRect::new(24.0, h - 50.0, 286.0, 34.0);
                self.draw_accent_pill_button(
                    submit_rc,
                    tr("Salva Chiave Personale"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    17.0,
                );
                hits.push(HitRegion {
                    rect: submit_rc,
                    hit: ModalHit::Submit,
                });
                let cancel_rc = DipRect::new(320.0, h - 50.0, 120.0, 34.0);
                self.draw_secondary_button(
                    cancel_rc,
                    tr("Chiudi"),
                    vm.hovered == Some(ModalHit::Cancel),
                    vm.pressed == Some(ModalHit::Cancel),
                    false,
                );
                hits.push(HitRegion {
                    rect: cancel_rc,
                    hit: ModalHit::Cancel,
                });
            }
            ModalVmKind::InviteFriend => {
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_INVITE_NAME.0 as f32,
                        RECT_MODAL_INVITE_NAME.1 as f32,
                        RECT_MODAL_INVITE_NAME.2 as f32,
                        RECT_MODAL_INVITE_NAME.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    10.0,
                );
                self.draw_text(
                    tr("PERMESSO DI ACCESSO"),
                    &self.formats.section,
                    DipRect::new(24.0, 112.0, 240.0, 16.0),
                    t.accent,
                );
                let track = DipRect::new(24.0, 134.0, 382.0, 42.0);
                self.fill_and_stroke_rrect(track, 16.0, t.track_recessed, t.tile_border, 1.0);
                let opts = [tr("Chiedi conferma"), tr("Libero"), tr("Solo vista")];
                let sw = (track.w - 8.0) / 3.0;
                for (i, label) in opts.iter().enumerate() {
                    let pill = DipRect::new(
                        track.x + 4.0 + (i as f32) * sw,
                        track.y + 4.0,
                        sw - 2.0,
                        34.0,
                    );
                    self.draw_segmented_pill(
                        pill,
                        label,
                        vm.selected_access == i,
                        vm.hovered == Some(ModalHit::AccessOption(i)),
                    );
                    hits.push(HitRegion {
                        rect: pill,
                        hit: ModalHit::AccessOption(i),
                    });
                }
                let desc = match vm.selected_access {
                    1 => tr("Connessione immediata senza popup di conferma su questo PC."),
                    2 => tr("Può vedere lo schermo, ma mouse, tastiera e appunti sono bloccati."),
                    _ => tr("Mostra un popup di conferma ad ogni tentativo di accesso."),
                };
                self.draw_text(
                    desc,
                    &self.formats.small_wrap,
                    DipRect::new(24.0, 182.0, 382.0, 30.0),
                    t.text_muted,
                );
                let submit_rc = DipRect::new(24.0, h - 50.0, 260.0, 34.0);
                self.draw_accent_pill_button(
                    submit_rc,
                    tr("Crea e Copia Codice Invito"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    17.0,
                );
                hits.push(HitRegion {
                    rect: submit_rc,
                    hit: ModalHit::Submit,
                });
                let cancel_rc = DipRect::new(294.0, h - 50.0, 112.0, 34.0);
                self.draw_secondary_button(
                    cancel_rc,
                    tr("Annulla"),
                    vm.hovered == Some(ModalHit::Cancel),
                    vm.pressed == Some(ModalHit::Cancel),
                    false,
                );
                hits.push(HitRegion {
                    rect: cancel_rc,
                    hit: ModalHit::Cancel,
                });
            }
            ModalVmKind::AddFriend => {
                self.draw_text(
                    tr("TAG AMICO (ES. NOME#12345) O CODICE INVITO"),
                    &self.formats.section,
                    DipRect::new(24.0, 64.0, 432.0, 16.0),
                    t.accent,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_ADD_CODE.0 as f32,
                        RECT_MODAL_ADD_CODE.1 as f32,
                        RECT_MODAL_ADD_CODE.2 as f32,
                        RECT_MODAL_ADD_CODE.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    10.0,
                );
                let add_btn = DipRect::new(24.0, 128.0, 432.0, 36.0);
                self.draw_accent_pill_button(
                    add_btn,
                    tr("Invia Richiesta"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    18.0,
                );
                hits.push(HitRegion {
                    rect: add_btn,
                    hit: ModalHit::Submit,
                });
                if let Ok(div_b) = solid(&self.rt, t.hairline) {
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: 24.0, y: 176.0 },
                        D2D_POINT_2F {
                            x: w - 24.0,
                            y: 176.0,
                        },
                        &div_b,
                        1.0,
                        None,
                    );
                }
                self.draw_text(
                    tr("SERVER SIGNALING P2P (OPZIONALE, ES. HOST:47985)"),
                    &self.formats.section,
                    DipRect::new(24.0, 186.0, 432.0, 16.0),
                    t.text_secondary,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_ADD_SIG.0 as f32,
                        RECT_MODAL_ADD_SIG.1 as f32,
                        RECT_MODAL_ADD_SIG.2 as f32,
                        RECT_MODAL_ADD_SIG.3 as f32,
                    ),
                    vm.focused_edit == 2,
                    10.0,
                );
                let sig_btn = DipRect::new(342.0, 206.0, 114.0, 34.0);
                self.draw_secondary_button(
                    sig_btn,
                    tr("Salva Server"),
                    vm.hovered == Some(ModalHit::SaveSignaling),
                    vm.pressed == Some(ModalHit::SaveSignaling),
                    false,
                );
                hits.push(HitRegion {
                    rect: sig_btn,
                    hit: ModalHit::SaveSignaling,
                });
                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 248.0, 432.0, 40.0),
                        if vm.feedback_is_err {
                            t.red_text
                        } else {
                            t.green_text
                        },
                    );
                }
                let close_btn = DipRect::new(342.0, h - 46.0, 114.0, 32.0);
                self.draw_secondary_button(
                    close_btn,
                    tr("Chiudi"),
                    vm.hovered == Some(ModalHit::Cancel),
                    vm.pressed == Some(ModalHit::Cancel),
                    false,
                );
                hits.push(HitRegion {
                    rect: close_btn,
                    hit: ModalHit::Cancel,
                });
            }
            ModalVmKind::EditUsername => {
                self.draw_text(
                    tr("NUOVO USERNAME (3–24 CARATTERI: A-Z, 0-9, _, -)"),
                    &self.formats.section,
                    DipRect::new(24.0, 64.0, 382.0, 16.0),
                    t.accent,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_USERNAME_INPUT.0 as f32,
                        RECT_MODAL_USERNAME_INPUT.1 as f32,
                        RECT_MODAL_USERNAME_INPUT.2 as f32,
                        RECT_MODAL_USERNAME_INPUT.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    10.0,
                );
                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 126.0, 382.0, 42.0),
                        if vm.feedback_is_err {
                            t.red_text
                        } else {
                            t.green_text
                        },
                    );
                } else {
                    self.draw_text(
                        tr("Il codice a 5 cifre (#XXXXX) resta univoco e i vecchi codici non si ripetono mai."),
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 126.0, 382.0, 42.0),
                        t.text_muted,
                    );
                }
                let submit_rc = DipRect::new(24.0, h - 50.0, 250.0, 34.0);
                self.draw_accent_pill_button(
                    submit_rc,
                    tr("Salva Username"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    17.0,
                );
                hits.push(HitRegion {
                    rect: submit_rc,
                    hit: ModalHit::Submit,
                });
                let cancel_rc = DipRect::new(284.0, h - 50.0, 122.0, 34.0);
                self.draw_secondary_button(
                    cancel_rc,
                    tr("Annulla"),
                    vm.hovered == Some(ModalHit::Cancel),
                    vm.pressed == Some(ModalHit::Cancel),
                    false,
                );
                hits.push(HitRegion {
                    rect: cancel_rc,
                    hit: ModalHit::Cancel,
                });
            }
            ModalVmKind::QuickReplyNotification => {
                let lay = compute_quick_reply_modal_layout();
                self.draw_text(
                    tr("LA TUA RISPOSTA"),
                    &self.formats.section,
                    DipRect::new(24.0, 68.0, w - 48.0, 16.0),
                    t.accent,
                );
                self.draw_input_box(lay.input_rc, vm.focused_edit == 1, 10.0);
                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        lay.feedback_rc,
                        if vm.feedback_is_err {
                            t.red_text
                        } else {
                            t.green_text
                        },
                    );
                } else {
                    let hint = if vm.extra_info.is_empty() {
                        tr("La risposta viene inviata subito al telefono Android connesso.")
                    } else {
                        vm.extra_info.as_str()
                    };
                    self.draw_text(hint, &self.formats.small_wrap, lay.feedback_rc, t.text_muted);
                }
                self.draw_accent_pill_button(
                    lay.submit_rc,
                    tr("Invia risposta"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    17.0,
                );
                hits.push(HitRegion {
                    rect: lay.submit_rc,
                    hit: ModalHit::Submit,
                });
                self.draw_secondary_button(
                    lay.cancel_rc,
                    tr("Annulla"),
                    vm.hovered == Some(ModalHit::Cancel),
                    vm.pressed == Some(ModalHit::Cancel),
                    false,
                );
                hits.push(HitRegion {
                    rect: lay.cancel_rc,
                    hit: ModalHit::Cancel,
                });
            }
        }
    }

    // ── Vector Device Silhouettes (Grid Cards & Search Rows) ──────────────────────────────────

    /// Vector PC monitor silhouette (`54 × 40` at `scale = 1.0`, centered around `(cx, cy)`).
    unsafe fn draw_card_pc_silhouette(&self, cx: f32, cy: f32, online: bool, scale: f32) {
        let rt = &self.rt;
        let s = scale.clamp(0.5, 1.5);
        let bw = 54.0 * s;
        let bh = 34.0 * s;
        let pad = 3.0 * s;
        let bezel = DipRect::new(cx - bw * 0.5, cy - 20.0 * s, bw, bh);
        let screen = DipRect::new(bezel.x + pad, bezel.y + pad, bw - pad * 2.0, bh - pad * 2.0);
        if online {
            self.fill_radial_glow(
                cx,
                cy - 2.0 * s,
                34.0 * s,
                24.0 * s,
                rgba(0x0A, 0x84, 0xFF, 0.28),
                rgba(0x0A, 0x84, 0xFF, 0.0),
            );
        }
        self.fill_and_stroke_rrect(
            bezel,
            6.5 * s,
            C_BEZEL_DARK,
            if online {
                rgba(0xFF, 0xFF, 0xFF, 0.24)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.14)
            },
            1.0,
        );
        self.draw_top_rim(bezel, 6.5 * s, if online { 0.24 } else { 0.10 });
        if online {
            if let Ok(grad) = linear_gradient(rt, screen, C_BLUE_VIVID, C_INDIGO) {
                rt.FillRoundedRectangle(&screen.rounded(3.5 * s), &grad);
            }
            let sheen_rc = DipRect::new(screen.x, screen.y, screen.w, screen.h * 0.45);
            if let Ok(sheen) = vertical_gradient(
                rt,
                sheen_rc,
                rgba(0xFF, 0xFF, 0xFF, 0.18),
                rgba(0xFF, 0xFF, 0xFF, 0.0),
            ) {
                rt.FillRoundedRectangle(&sheen_rc.rounded(3.5 * s), &sheen);
            }
        } else {
            self.fill_rrect(screen, 3.5 * s, C_SCREEN_OFF);
        }
        let stand_col = if online {
            rgba(0xFF, 0xFF, 0xFF, 0.32)
        } else {
            rgba(0xFF, 0xFF, 0xFF, 0.15)
        };
        if let Ok(sb) = solid(rt, stand_col) {
            rt.FillRectangle(
                &DipRect::new(cx - 3.5 * s, bezel.y + bezel.h, 7.0 * s, 4.5 * s).to_d2d(),
                &sb,
            );
            rt.FillRoundedRectangle(
                &DipRect::new(cx - 12.0 * s, bezel.y + bezel.h + 4.0 * s, 24.0 * s, 2.8 * s)
                    .rounded(1.4 * s),
                &sb,
            );
        }
    }

    /// Vector modern smartphone silhouette (`30 × 48` at `scale = 1.0`, centered around `(cx, cy)`).
    unsafe fn draw_card_phone_silhouette(&self, cx: f32, cy: f32, online: bool, scale: f32) {
        let rt = &self.rt;
        let s = scale.clamp(0.5, 1.5);
        let bw = 30.0 * s;
        let bh = 48.0 * s;
        let body = DipRect::new(cx - bw * 0.5, cy - bh * 0.5, bw, bh);
        let screen = DipRect::new(
            body.x + 2.5 * s,
            body.y + 3.0 * s,
            bw - 5.0 * s,
            bh - 6.0 * s,
        );
        if online {
            self.fill_radial_glow(
                cx,
                cy,
                26.0 * s,
                32.0 * s,
                rgba(0x0A, 0x84, 0xFF, 0.28),
                rgba(0x0A, 0x84, 0xFF, 0.0),
            );
        }
        self.fill_and_stroke_rrect(
            body,
            7.5 * s,
            C_BEZEL_DARK,
            if online {
                rgba(0xFF, 0xFF, 0xFF, 0.24)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.14)
            },
            1.0,
        );
        self.draw_top_rim(body, 7.5 * s, if online { 0.24 } else { 0.10 });
        if online {
            if let Ok(grad) = linear_gradient(rt, screen, C_BLUE_VIVID, C_INDIGO) {
                rt.FillRoundedRectangle(&screen.rounded(5.0 * s), &grad);
            }
            let sheen_rc = DipRect::new(screen.x, screen.y, screen.w, screen.h * 0.40);
            if let Ok(sheen) = vertical_gradient(
                rt,
                sheen_rc,
                rgba(0xFF, 0xFF, 0xFF, 0.16),
                rgba(0xFF, 0xFF, 0xFF, 0.0),
            ) {
                rt.FillRoundedRectangle(&sheen_rc.rounded(5.0 * s), &sheen);
            }
        } else {
            self.fill_rrect(screen, 5.0 * s, C_SCREEN_OFF);
        }
        self.fill_rrect(
            DipRect::new(cx - 4.5 * s, screen.y + 3.0 * s, 9.0 * s, 2.5 * s),
            1.25 * s,
            rgba(0x0B, 0x0B, 0x0E, 0.85),
        );
        self.fill_rrect(
            DipRect::new(cx - 5.5 * s, screen.y + screen.h - 4.0 * s, 11.0 * s, 1.8 * s),
            0.9 * s,
            rgba(0xFF, 0xFF, 0xFF, if online { 0.62 } else { 0.22 }),
        );
    }

    // ── Reusable Aether Glass Surfaces & Buttons ──────────────────────────────────────────────

    unsafe fn draw_velox_v_emblem_32(&self, ox: f32, oy: f32) {
        let Ok(path) = self.d2d_factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = path.Open() else {
            return;
        };
        sink.BeginFigure(
            D2D_POINT_2F {
                x: ox + 7.5,
                y: oy + 8.5,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        sink.AddLines(&[
            D2D_POINT_2F {
                x: ox + 12.2,
                y: oy + 8.5,
            },
            D2D_POINT_2F {
                x: ox + 16.0,
                y: oy + 18.6,
            },
            D2D_POINT_2F {
                x: ox + 19.8,
                y: oy + 8.5,
            },
            D2D_POINT_2F {
                x: ox + 24.5,
                y: oy + 8.5,
            },
            D2D_POINT_2F {
                x: ox + 17.8,
                y: oy + 24.2,
            },
            D2D_POINT_2F {
                x: ox + 14.2,
                y: oy + 24.2,
            },
        ]);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        if sink.Close().is_ok() {
            if let Ok(b) = solid(&self.rt, C_WHITE) {
                self.rt.FillGeometry(&path, &b, None);
            }
        }
    }

    unsafe fn draw_top_rim(&self, rc: DipRect, radius: f32, peak_alpha: f32) {
        let inset = (radius * 0.72).max(4.0);
        let x0 = rc.x + inset;
        let x1 = rc.x + rc.w - inset;
        let y = rc.y + 1.0;
        if x1 <= x0 + 4.0 {
            return;
        }
        if let Ok(rim) = horizontal_top_rim_brush(&self.rt, x0, x1, y, peak_alpha) {
            self.rt.DrawLine(
                D2D_POINT_2F { x: x0, y },
                D2D_POINT_2F { x: x1, y },
                &rim,
                1.0,
                None,
            );
        }
    }

    unsafe fn draw_stage_glass_card(&self, rc: DipRect, radius: f32, hovered: bool) {
        let t = &self.theme;
        let shadow_rc = DipRect::new(rc.x, rc.y + 2.0, rc.w, rc.h);
        self.fill_rrect(shadow_rc, radius, t.card_shadow);
        let fill = if hovered { t.card_hover } else { t.card_fill };
        let border = if hovered {
            t.tile_border_hover
        } else {
            t.card_border
        };
        self.fill_and_stroke_rrect(rc, radius, fill, border, 1.0);
        if t.is_glass {
            self.draw_top_rim(rc, radius, if hovered { 0.14 } else { 0.09 });
        }
    }

    unsafe fn draw_modal_glass_card(
        &self,
        rc: DipRect,
        radius: f32,
        border_color: D2D1_COLOR_F,
        border_w: f32,
    ) {
        let t = &self.theme;
        let outer_shadow = DipRect::new(rc.x - 2.0, rc.y + 6.0, rc.w + 4.0, rc.h + 4.0);
        let shadow_col = if t.is_light {
            rgba(0x11, 0x13, 0x18, 0.16)
        } else {
            rgba(0x00, 0x00, 0x00, 0.45)
        };
        self.fill_rrect(outer_shadow, radius + 2.0, shadow_col);
        self.fill_and_stroke_rrect(rc, radius, t.modal_fill, border_color, border_w);
        if t.is_glass {
            self.draw_top_rim(rc, radius, 0.16);
        }
    }

    unsafe fn draw_search_pill(&self, rc: DipRect, focused: bool, has_opaque_edit: bool) {
        let t = &self.theme;
        let r = rc.h * 0.5;
        if focused {
            let halo = DipRect::new(rc.x - 1.5, rc.y - 1.5, rc.w + 3.0, rc.h + 3.0);
            if let Ok(hb) = solid(&self.rt, t.accent_bg_hover) {
                self.rt
                    .DrawRoundedRectangle(&halo.rounded(r + 1.5), &hb, 2.2, None);
            }
        }
        let fill = if has_opaque_edit {
            t.input_bg
        } else {
            t.card_fill
        };
        let border = if focused {
            t.accent_vivid
        } else {
            t.card_border
        };
        self.fill_and_stroke_rrect(rc, r, fill, border, if focused { 1.3 } else { 1.0 });
        if !focused && t.is_glass {
            self.draw_top_rim(rc, r, 0.09);
        }
    }

    unsafe fn draw_input_box(&self, rc: DipRect, focused: bool, radius: f32) {
        let t = &self.theme;
        if focused {
            let halo = DipRect::new(rc.x - 1.5, rc.y - 1.5, rc.w + 3.0, rc.h + 3.0);
            if let Ok(hb) = solid(&self.rt, t.accent_bg_hover) {
                self.rt
                    .DrawRoundedRectangle(&halo.rounded(radius + 1.5), &hb, 2.0, None);
            }
        }
        self.fill_and_stroke_rrect(
            rc,
            radius,
            t.input_bg,
            if focused {
                t.accent_vivid
            } else {
                t.input_border
            },
            if focused { 1.3 } else { 1.0 },
        );
    }

    /// Primary accent pill (uses dynamic `ThemePalette::accent` + high-contrast `accent_ink`).
    unsafe fn draw_accent_pill_button(
        &self,
        rc: DipRect,
        label: &str,
        hovered: bool,
        pressed: bool,
        radius: f32,
    ) {
        let t = &self.theme;
        let fill = if pressed {
            t.accent_press
        } else if hovered {
            t.accent_hover
        } else {
            t.accent
        };
        self.fill_rrect(rc, radius, fill);
        if t.is_glass {
            self.draw_top_rim(rc, radius, 0.30);
        }
        self.draw_text(label, &self.formats.body_center_bold, rc, t.accent_ink);
    }

    /// Subtle translucent glass / crisp flat pill button.
    unsafe fn draw_glass_pill_button(
        &self,
        rc: DipRect,
        label: &str,
        hovered: bool,
        pressed: bool,
        radius: f32,
    ) {
        let t = &self.theme;
        let bg = if pressed {
            t.tile_press
        } else if hovered {
            t.tile_hover
        } else {
            t.tile_rest
        };
        let border = if hovered {
            t.tile_border_hover
        } else {
            t.tile_border
        };
        self.fill_and_stroke_rrect(rc, radius, bg, border, 1.0);
        if t.is_glass {
            self.draw_top_rim(rc, radius, if hovered { 0.14 } else { 0.08 });
        }
        self.draw_text(label, &self.formats.pill_small, rc, t.text_primary);
    }

    unsafe fn draw_wol_pill_button(&self, rc: DipRect, hovered: bool, pressed: bool) {
        let t = &self.theme;
        let r = rc.h * 0.5;
        let bg = if pressed {
            t.amber_bg_press
        } else if hovered {
            t.amber_bg_hover
        } else {
            t.amber_bg
        };
        self.fill_and_stroke_rrect(
            rc,
            r,
            bg,
            if hovered { t.amber_vivid } else { t.amber_border },
            1.0,
        );
        if t.is_glass {
            self.draw_top_rim(rc, r, 0.14);
        }
        self.draw_text(
            tr("Accendi"),
            &self.formats.body_center_bold,
            rc,
            t.amber_text,
        );
    }

    unsafe fn draw_segmented_pill(&self, rc: DipRect, label: &str, active: bool, hovered: bool) {
        let t = &self.theme;
        let r = rc.h * 0.5;
        if active {
            self.fill_and_stroke_rrect(rc, r, t.accent_bg_hover, t.accent_border, 1.0);
            if t.is_glass {
                self.draw_top_rim(rc, r, 0.14);
            }
            self.draw_text(
                label,
                &self.formats.body_center_bold,
                rc,
                if t.is_light { t.accent } else { C_WHITE },
            );
        } else {
            if hovered {
                self.fill_rrect(rc, r, t.tile_hover);
            }
            self.draw_text(
                label,
                &self.formats.body_center_bold,
                rc,
                if hovered {
                    t.text_primary
                } else {
                    t.text_secondary
                },
            );
        }
    }

    unsafe fn draw_settings_pill(&self, rc: DipRect, label: &str, active: bool, hovered: bool) {
        let t = &self.theme;
        let r = rc.h * 0.5;
        if active {
            self.fill_and_stroke_rrect(rc, r, t.accent_bg_hover, t.accent_border, 0.95);
            if t.is_glass {
                self.draw_top_rim(rc, r, 0.14);
            }
            self.draw_text(
                label,
                &self.formats.pill_small,
                rc,
                if t.is_light { t.accent } else { C_WHITE },
            );
        } else {
            if hovered {
                self.fill_rrect(rc, r, t.tile_hover);
            }
            self.draw_text(
                label,
                &self.formats.pill_small,
                rc,
                if hovered {
                    t.text_primary
                } else {
                    t.text_secondary
                },
            );
        }
    }

    unsafe fn draw_secondary_button(
        &self,
        rc: DipRect,
        label: &str,
        hovered: bool,
        pressed: bool,
        disabled: bool,
    ) {
        let t = &self.theme;
        let (bg, border, fg) = if disabled {
            (t.tile_rest, t.hairline, t.text_muted)
        } else if pressed {
            (t.tile_press, t.tile_border_hover, t.text_primary)
        } else if hovered {
            (t.tile_hover, t.tile_border_hover, t.text_primary)
        } else {
            (t.tile_rest, t.tile_border, t.text_primary)
        };
        let r = rc.h * 0.5;
        self.fill_and_stroke_rrect(rc, r, bg, border, 1.0);
        if !disabled && t.is_glass {
            self.draw_top_rim(rc, r, if hovered { 0.14 } else { 0.08 });
        }
        self.draw_text(label, &self.formats.body_center_bold, rc, fg);
    }

    unsafe fn draw_accent_outline_button(
        &self,
        rc: DipRect,
        label: &str,
        hovered: bool,
        pressed: bool,
    ) {
        let t = &self.theme;
        let bg = if pressed || hovered {
            t.accent_bg_hover
        } else {
            t.accent_bg
        };
        let r = rc.h * 0.5;
        self.fill_and_stroke_rrect(
            rc,
            r,
            bg,
            if hovered { t.accent } else { t.accent_border },
            1.0,
        );
        self.draw_text(
            label,
            &self.formats.pill_small,
            rc,
            if hovered && !t.is_light {
                C_WHITE
            } else {
                t.accent
            },
        );
    }

    unsafe fn draw_danger_button(&self, rc: DipRect, label: &str, hovered: bool, pressed: bool) {
        let t = &self.theme;
        let bg = if pressed {
            t.red_bg_press
        } else if hovered {
            t.red_bg_hover
        } else {
            t.red_bg
        };
        let r = (rc.h * 0.5).min(21.0);
        self.fill_and_stroke_rrect(
            rc,
            r,
            bg,
            if hovered {
                C_RED_DISCONNECT
            } else {
                t.red_border
            },
            1.0,
        );
        self.draw_text(
            label,
            &self.formats.body_center_bold,
            rc,
            if hovered && !t.is_light {
                C_WHITE
            } else {
                t.red_text
            },
        );
    }

    unsafe fn draw_compact_secondary_button(
        &self,
        rc: DipRect,
        label: &str,
        hovered: bool,
        pressed: bool,
        disabled: bool,
    ) {
        let t = &self.theme;
        let (bg, border, fg) = if disabled {
            (t.tile_rest, t.hairline, t.text_muted)
        } else if pressed {
            (t.tile_press, t.tile_border_hover, t.text_primary)
        } else if hovered {
            (t.tile_hover, t.tile_border_hover, t.text_primary)
        } else {
            (t.tile_rest, t.tile_border, t.text_primary)
        };
        let r = (rc.h * 0.5).min(15.0);
        self.fill_and_stroke_rrect(rc, r, bg, border, 1.0);
        self.draw_text(label, &self.formats.pill_small, rc, fg);
    }

    unsafe fn draw_scrollbar(&self, viewport: DipRect, scroll_y: f32, max_scroll: f32) {
        if max_scroll <= 0.5 {
            return;
        }
        let t = &self.theme;
        let track = DipRect::new(
            viewport.x + viewport.w + 8.0,
            viewport.y + 4.0,
            4.0,
            viewport.h - 8.0,
        );
        self.fill_rrect(
            track,
            2.0,
            if t.is_light {
                rgba(0x11, 0x13, 0x18, 0.10)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.08)
            },
        );
        let ratio = (viewport.h / (viewport.h + max_scroll)).clamp(0.18, 0.88);
        let thumb_h = (track.h * ratio).max(24.0);
        let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_y = track.y + (track.h - thumb_h) * frac;
        self.fill_rrect(
            DipRect::new(track.x, thumb_y, track.w, thumb_h),
            2.0,
            D2D1_COLOR_F { a: 0.55, ..t.accent },
        );
    }

    unsafe fn draw_glow_dot(&self, cx: f32, cy: f32, radius: f32, color: D2D1_COLOR_F) {
        let outer_halo = D2D1_COLOR_F { a: 0.16, ..color };
        if let Ok(ob) = solid(&self.rt, outer_halo) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: radius + 3.8,
                    radiusY: radius + 3.8,
                },
                &ob,
            );
        }
        if let Ok(cb) = solid(&self.rt, color) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: radius,
                    radiusY: radius,
                },
                &cb,
            );
        }
    }

    // ── Crisp Direct2D Vector Icons ───────────────────────────────────────────────────────────

    unsafe fn draw_nav_activity_icon(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let pts = [
            D2D_POINT_2F { x: cx - 6.5, y: cy + 0.5 },
            D2D_POINT_2F { x: cx - 3.2, y: cy + 0.5 },
            D2D_POINT_2F { x: cx - 1.2, y: cy - 5.0 },
            D2D_POINT_2F { x: cx + 1.4, y: cy + 5.0 },
            D2D_POINT_2F { x: cx + 3.4, y: cy - 1.0 },
            D2D_POINT_2F { x: cx + 6.5, y: cy - 1.0 },
        ];
        for seg in pts.windows(2) {
            self.rt.DrawLine(seg[0], seg[1], &b, 1.45, None);
        }
    }

    unsafe fn draw_nav_drop_icon(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        // Crisp vector paper-plane / drop arrow
        let tip = D2D_POINT_2F { x: cx + 6.0, y: cy - 5.2 };
        let left = D2D_POINT_2F { x: cx - 6.0, y: cy - 0.8 };
        let mid = D2D_POINT_2F { x: cx - 0.6, y: cy + 1.2 };
        let bottom = D2D_POINT_2F { x: cx + 1.4, y: cy + 5.8 };
        self.rt.DrawLine(left, tip, &b, 1.4, None);
        self.rt.DrawLine(tip, bottom, &b, 1.4, None);
        self.rt.DrawLine(left, mid, &b, 1.3, None);
        self.rt.DrawLine(mid, bottom, &b, 1.3, None);
        self.rt.DrawLine(mid, tip, &b, 1.2, None);
    }

    unsafe fn draw_nav_phone_icon(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let body = DipRect::new(cx - 4.4, cy - 6.5, 8.8, 13.0);
        self.rt.DrawRoundedRectangle(&body.rounded(2.0), &b, 1.35, None);
        self.rt.DrawLine(
            D2D_POINT_2F { x: cx - 1.6, y: cy + 4.3 },
            D2D_POINT_2F { x: cx + 1.6, y: cy + 4.3 },
            &b,
            1.25,
            None,
        );
    }

    /// Draws crisp media transport glyph (`0` = Prev, `1` = Pause, `2` = Play, `3` = Next).
    unsafe fn draw_media_control_icon(&self, cx: f32, cy: f32, kind: u8, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        match kind {
            0 => {
                // Previous `|<`
                self.rt.DrawLine(
                    D2D_POINT_2F { x: cx - 4.5, y: cy - 4.5 },
                    D2D_POINT_2F { x: cx - 4.5, y: cy + 4.5 },
                    &b,
                    1.6,
                    None,
                );
                self.rt.DrawLine(
                    D2D_POINT_2F { x: cx + 4.2, y: cy - 4.2 },
                    D2D_POINT_2F { x: cx - 2.2, y: cy },
                    &b,
                    1.5,
                    None,
                );
                self.rt.DrawLine(
                    D2D_POINT_2F { x: cx - 2.2, y: cy },
                    D2D_POINT_2F { x: cx + 4.2, y: cy + 4.2 },
                    &b,
                    1.5,
                    None,
                );
            }
            1 => {
                // Pause `||`
                self.rt.FillRectangle(
                    &D2D_RECT_F {
                        left: cx - 3.8,
                        top: cy - 4.8,
                        right: cx - 1.2,
                        bottom: cy + 4.8,
                    },
                    &b,
                );
                self.rt.FillRectangle(
                    &D2D_RECT_F {
                        left: cx + 1.2,
                        top: cy - 4.8,
                        right: cx + 3.8,
                        bottom: cy + 4.8,
                    },
                    &b,
                );
            }
            2 => {
                // Play `>`
                if let Ok(geo) = self.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = geo.Open() {
                        sink.BeginFigure(
                            D2D_POINT_2F { x: cx - 3.2, y: cy - 5.0 },
                            D2D1_FIGURE_BEGIN_FILLED,
                        );
                        sink.AddLine(D2D_POINT_2F { x: cx + 5.0, y: cy });
                        sink.AddLine(D2D_POINT_2F { x: cx - 3.2, y: cy + 5.0 });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        if sink.Close().is_ok() {
                            self.rt.FillGeometry(&geo, &b, None);
                        }
                    }
                }
            }
            _ => {
                // Next `>|`
                self.rt.DrawLine(
                    D2D_POINT_2F { x: cx + 4.5, y: cy - 4.5 },
                    D2D_POINT_2F { x: cx + 4.5, y: cy + 4.5 },
                    &b,
                    1.6,
                    None,
                );
                self.rt.DrawLine(
                    D2D_POINT_2F { x: cx - 4.2, y: cy - 4.2 },
                    D2D_POINT_2F { x: cx + 2.2, y: cy },
                    &b,
                    1.5,
                    None,
                );
                self.rt.DrawLine(
                    D2D_POINT_2F { x: cx + 2.2, y: cy },
                    D2D_POINT_2F { x: cx - 4.2, y: cy + 4.2 },
                    &b,
                    1.5,
                    None,
                );
            }
        }
    }

    unsafe fn draw_icon_overview(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let sz = 5.4;
        let gap = 2.4;
        let ox = cx - sz - gap * 0.5;
        let oy = cy - sz - gap * 0.5;
        for (dx, dy) in [
            (0.0, 0.0),
            (sz + gap, 0.0),
            (0.0, sz + gap),
            (sz + gap, sz + gap),
        ] {
            self.rt.DrawRoundedRectangle(
                &DipRect::new(ox + dx, oy + dy, sz, sz).rounded(1.4),
                &b,
                1.35,
                None,
            );
        }
    }

    /// Clean vector clipboard icon for `NavView::Clipboard` in the Aether Glass sidebar.
    unsafe fn draw_nav_clipboard_icon(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let body = DipRect::new(cx - 5.8, cy - 5.4, 11.6, 13.0);
        self.rt
            .DrawRoundedRectangle(&body.rounded(2.0), &b, 1.35, None);
        let clip = DipRect::new(cx - 3.0, cy - 7.4, 6.0, 3.0);
        self.rt
            .DrawRoundedRectangle(&clip.rounded(1.2), &b, 1.35, None);
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx - 3.0,
                y: cy + 0.2,
            },
            D2D_POINT_2F {
                x: cx + 3.0,
                y: cy + 0.2,
            },
            &b,
            1.25,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx - 3.0,
                y: cy + 3.6,
            },
            D2D_POINT_2F {
                x: cx + 1.8,
                y: cy + 3.6,
            },
            &b,
            1.25,
            None,
        );
    }

    /// Clean vector notification bell icon for `ClipboardSubTab::Notifications` empty state.
    unsafe fn draw_nav_bell_icon(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let dome = DipRect::new(cx - 5.6, cy - 6.8, 11.2, 11.2);
        self.rt
            .DrawRoundedRectangle(&dome.rounded(5.2), &b, 1.4, None);
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx - 7.4,
                y: cy + 4.4,
            },
            D2D_POINT_2F {
                x: cx + 7.4,
                y: cy + 4.4,
            },
            &b,
            1.4,
            None,
        );
        self.rt.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F {
                    x: cx,
                    y: cy + 7.2,
                },
                radiusX: 1.8,
                radiusY: 1.8,
            },
            &b,
        );
    }

    /// Subtle vertical kebab menu icon (`⋮`, 3 crisp dots).
    unsafe fn draw_icon_more_vert(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        for dy in [-4.5_f32, 0.0, 4.5] {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy + dy },
                    radiusX: 1.5,
                    radiusY: 1.5,
                },
                &b,
            );
        }
    }

    /// Crisp vector `+` icon for the dashed Add Device grid card.
    unsafe fn draw_icon_plus(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        self.rt.DrawLine(
            D2D_POINT_2F { x: cx - 7.0, y: cy },
            D2D_POINT_2F { x: cx + 7.0, y: cy },
            &b,
            1.8,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F { x: cx, y: cy - 7.0 },
            D2D_POINT_2F { x: cx, y: cy + 7.0 },
            &b,
            1.8,
            None,
        );
    }

    unsafe fn draw_icon_search(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        self.rt.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F {
                    x: cx - 1.5,
                    y: cy - 1.5,
                },
                radiusX: 4.8,
                radiusY: 4.8,
            },
            &b,
            1.5,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx + 2.0,
                y: cy + 2.0,
            },
            D2D_POINT_2F {
                x: cx + 5.8,
                y: cy + 5.8,
            },
            &b,
            1.7,
            None,
        );
    }

    unsafe fn draw_icon_qr(&self, x: f32, y: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        for (rx, ry) in [(x, y), (x + 9.0, y), (x, y + 9.0)] {
            self.rt
                .DrawRectangle(&DipRect::new(rx, ry, 5.8, 5.8).to_d2d(), &b, 1.35, None);
            self.rt
                .FillRectangle(&DipRect::new(rx + 2.0, ry + 2.0, 1.8, 1.8).to_d2d(), &b);
        }
        self.rt
            .FillRectangle(&DipRect::new(x + 9.0, y + 9.0, 2.5, 2.5).to_d2d(), &b);
        self.rt
            .FillRectangle(&DipRect::new(x + 12.4, y + 12.4, 2.5, 2.5).to_d2d(), &b);
        self.rt
            .FillRectangle(&DipRect::new(x + 12.4, y + 9.0, 2.5, 2.1).to_d2d(), &b);
    }

    unsafe fn draw_icon_close(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let d = 3.5;
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx - d,
                y: cy - d,
            },
            D2D_POINT_2F {
                x: cx + d,
                y: cy + d,
            },
            &b,
            1.5,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx + d,
                y: cy - d,
            },
            D2D_POINT_2F {
                x: cx - d,
                y: cy + d,
            },
            &b,
            1.5,
            None,
        );
    }

    unsafe fn draw_icon_refresh(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let Ok(path) = self.d2d_factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = path.Open() else {
            return;
        };
        let r = 6.2_f32;
        let steps = 16;
        let start_deg = -40.0_f32;
        let sweep_deg = 285.0_f32;
        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let rad = (start_deg + sweep_deg * (i as f32 / steps as f32)).to_radians();
            pts.push(D2D_POINT_2F {
                x: cx + r * rad.cos(),
                y: cy + r * rad.sin(),
            });
        }
        sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddLines(&pts[1..]);
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        if sink.Close().is_ok() {
            self.rt.DrawGeometry(&path, &b, 1.6, None);
        }
        let tip = pts[0];
        self.rt.DrawLine(
            tip,
            D2D_POINT_2F {
                x: tip.x - 3.8,
                y: tip.y + 0.6,
            },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            tip,
            D2D_POINT_2F {
                x: tip.x - 0.6,
                y: tip.y - 3.8,
            },
            &b,
            1.6,
            None,
        );
    }

    unsafe fn draw_icon_gear(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        for i in 0..8 {
            let rad = ((i as f32) * 45.0).to_radians();
            let (s, c) = rad.sin_cos();
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: cx + 4.0 * c,
                    y: cy + 4.0 * s,
                },
                D2D_POINT_2F {
                    x: cx + 6.2 * c,
                    y: cy + 6.2 * s,
                },
                &b,
                1.5,
                None,
            );
        }
        self.rt.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: 4.0,
                radiusY: 4.0,
            },
            &b,
            1.45,
            None,
        );
        self.rt.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: 1.6,
                radiusY: 1.6,
            },
            &b,
            1.25,
            None,
        );
    }

    // ── Low-level Direct2D Helpers ────────────────────────────────────────────────────────────

    unsafe fn fill_rrect(&self, rc: DipRect, radius: f32, color: D2D1_COLOR_F) {
        if let Ok(b) = solid(&self.rt, color) {
            self.rt.FillRoundedRectangle(&rc.rounded(radius), &b);
        }
    }

    unsafe fn fill_and_stroke_rrect(
        &self,
        rc: DipRect,
        radius: f32,
        fill: D2D1_COLOR_F,
        stroke: D2D1_COLOR_F,
        stroke_w: f32,
    ) {
        let rr = rc.rounded(radius);
        if let Ok(fb) = solid(&self.rt, fill) {
            self.rt.FillRoundedRectangle(&rr, &fb);
        }
        if let Ok(sb) = solid(&self.rt, stroke) {
            self.rt.DrawRoundedRectangle(&rr, &sb, stroke_w, None);
        }
    }

    unsafe fn fill_radial_glow(
        &self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        inner: D2D1_COLOR_F,
        outer: D2D1_COLOR_F,
    ) {
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: inner,
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: outer,
            },
        ];
        let Ok(col) = self
            .rt
            .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
        else {
            return;
        };
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center: D2D_POINT_2F { x: cx, y: cy },
            gradientOriginOffset: D2D_POINT_2F { x: 0.0, y: 0.0 },
            radiusX: rx,
            radiusY: ry,
        };
        if let Ok(brush) = self.rt.CreateRadialGradientBrush(&props, None, &col) {
            let b: ID2D1Brush = brush.into();
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: rx,
                    radiusY: ry,
                },
                &b,
            );
        }
    }

    unsafe fn draw_text(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rc: DipRect,
        color: D2D1_COLOR_F,
    ) {
        if text.is_empty() {
            return;
        }
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.rt.DrawText(
            &wide,
            fmt,
            &rc.to_d2d(),
            &b,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

// ── COM Resource Builders ─────────────────────────────────────────────────────────────────────

unsafe fn create_dc_render_target(
    factory: &ID2D1Factory,
    dpi: u32,
    glass_backdrop: bool,
) -> Result<ID2D1DCRenderTarget, String> {
    let alpha_mode = if glass_backdrop {
        D2D1_ALPHA_MODE_PREMULTIPLIED
    } else {
        D2D1_ALPHA_MODE_IGNORE
    };
    let make_props = |rt_type| D2D1_RENDER_TARGET_PROPERTIES {
        r#type: rt_type,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: alpha_mode,
        },
        dpiX: dpi as f32,
        dpiY: dpi as f32,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let default_props = make_props(D2D1_RENDER_TARGET_TYPE_DEFAULT);
    factory
        .CreateDCRenderTarget(&default_props)
        .or_else(|_| {
            let sw_props = make_props(D2D1_RENDER_TARGET_TYPE_SOFTWARE);
            factory.CreateDCRenderTarget(&sw_props)
        })
        .map_err(|e| format!("CreateDCRenderTarget: {e}"))
}

unsafe fn solid(
    rt: &ID2D1DCRenderTarget,
    color: D2D1_COLOR_F,
) -> windows::core::Result<ID2D1Brush> {
    let b: ID2D1SolidColorBrush = rt.CreateSolidColorBrush(&color, None)?;
    Ok(b.into())
}

unsafe fn linear_gradient(
    rt: &ID2D1DCRenderTarget,
    rc: DipRect,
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
    let col = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: D2D_POINT_2F { x: rc.x, y: rc.y },
        endPoint: D2D_POINT_2F {
            x: rc.x + rc.w,
            y: rc.y + rc.h,
        },
    };
    let b: ID2D1LinearGradientBrush = rt.CreateLinearGradientBrush(&props, None, &col)?;
    Ok(b.into())
}

unsafe fn vertical_gradient(
    rt: &ID2D1DCRenderTarget,
    rc: DipRect,
    top: D2D1_COLOR_F,
    bot: D2D1_COLOR_F,
) -> windows::core::Result<ID2D1Brush> {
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
    let col = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: D2D_POINT_2F { x: rc.x, y: rc.y },
        endPoint: D2D_POINT_2F {
            x: rc.x,
            y: rc.y + rc.h,
        },
    };
    let b: ID2D1LinearGradientBrush = rt.CreateLinearGradientBrush(&props, None, &col)?;
    Ok(b.into())
}

unsafe fn horizontal_top_rim_brush(
    rt: &ID2D1DCRenderTarget,
    x0: f32,
    x1: f32,
    y: f32,
    peak_alpha: f32,
) -> windows::core::Result<ID2D1Brush> {
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: rgba(0xFF, 0xFF, 0xFF, 0.0),
        },
        D2D1_GRADIENT_STOP {
            position: 0.16,
            color: rgba(0xFF, 0xFF, 0xFF, peak_alpha),
        },
        D2D1_GRADIENT_STOP {
            position: 0.84,
            color: rgba(0xFF, 0xFF, 0xFF, peak_alpha),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: rgba(0xFF, 0xFF, 0xFF, 0.0),
        },
    ];
    let col = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: D2D_POINT_2F { x: x0, y },
        endPoint: D2D_POINT_2F { x: x1, y },
    };
    let b: ID2D1LinearGradientBrush = rt.CreateLinearGradientBrush(&props, None, &col)?;
    Ok(b.into())
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn make_text_format(
    dw: &IDWriteFactory,
    family: &str,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    valign: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
    wrap: bool,
) -> Result<IDWriteTextFormat, String> {
    let fam = wide_nul(family);
    let loc = wide_nul("en-US");
    let fmt = dw
        .CreateTextFormat(
            PCWSTR::from_raw(fam.as_ptr()),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            PCWSTR::from_raw(loc.as_ptr()),
        )
        .map_err(|e| format!("CreateTextFormat({family}): {e}"))?;
    let _ = fmt.SetTextAlignment(align);
    let _ = fmt.SetParagraphAlignment(valign);
    let _ = fmt.SetWordWrapping(if wrap {
        DWRITE_WORD_WRAPPING_WRAP
    } else {
        DWRITE_WORD_WRAPPING_NO_WRAP
    });
    if !wrap {
        if let Ok(ellipsis) = dw.CreateEllipsisTrimmingSign(&fmt) {
            let trim = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trim, &ellipsis);
        }
    }
    Ok(fmt)
}

unsafe fn build_text_formats(dw: &IDWriteFactory) -> Result<TextFormats, String> {
    let display = "Segoe UI Variable Display";
    let ui = "Segoe UI";
    let mono = "Consolas";
    Ok(TextFormats {
        brand: make_text_format(
            dw,
            display,
            18.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        stage_title: make_text_format(
            dw,
            display,
            24.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        h1: make_text_format(
            dw,
            display,
            19.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        h2_center: make_text_format(
            dw,
            display,
            18.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        title_center: make_text_format(
            dw,
            ui,
            14.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        hero_device_name: make_text_format(
            dw,
            ui,
            14.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        security_code_big: make_text_format(
            dw,
            mono,
            28.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        share_code_mono: make_text_format(
            dw,
            mono,
            22.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        section: make_text_format(
            dw,
            ui,
            10.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        tile_name: make_text_format(
            dw,
            ui,
            15.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        nav_item: make_text_format(
            dw,
            ui,
            13.0,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        card_title: make_text_format(
            dw,
            ui,
            14.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        setting_label: make_text_format(
            dw,
            ui,
            12.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        body_center_bold: make_text_format(
            dw,
            ui,
            12.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        pill_small: make_text_format(
            dw,
            ui,
            11.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        small: make_text_format(
            dw,
            ui,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        small_center: make_text_format(
            dw,
            ui,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        small_center_wrap: make_text_format(
            dw,
            ui,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            true,
        )?,
        small_right: make_text_format(
            dw,
            ui,
            11.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        small_wrap: make_text_format(
            dw,
            ui,
            11.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            true,
        )?,
        mono_small: make_text_format(
            dw,
            mono,
            12.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        micro_center: make_text_format(
            dw,
            ui,
            10.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
    })
}

pub fn peer_name_matches_active(active: &str, title: &str) -> bool {
    let a = active.trim();
    let t = title.trim();
    !a.is_empty() && !t.is_empty() && a.eq_ignore_ascii_case(t)
}

fn intersect_rects(a: DipRect, b: DipRect) -> Option<DipRect> {
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    if right > left && bottom > top {
        Some(DipRect::new(left, top, right - left, bottom - top))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frameless_titlebar_controls_and_drag_zone_are_disjoint() {
        for cw in [DASHBOARD_MIN_W as f32, DASHBOARD_W as f32, 1600.0] {
            let (min_rc, max_rc, close_rc) = window_control_buttons(cw);
            let combined = window_controls_rect(cw);
            let ctrls = [min_rc, max_rc, close_rc];
            for c in ctrls {
                assert!((c.w - WIN_CTRL_W).abs() < 1e-4);
                assert!((c.h - WIN_CTRL_H).abs() < 1e-4);
                assert!(c.y >= 0.0 && c.y + c.h <= TITLEBAR_H);
                assert!(c.x >= combined.x - 1e-4 && c.x + c.w <= combined.x + combined.w + 1e-4);
            }
            assert!(intersect_rects(min_rc, max_rc).is_none());
            assert!(intersect_rects(max_rc, close_rc).is_none());
            assert!((close_rc.x + close_rc.w - cw).abs() < 1e-4);

            // Topmost hit-testing hits each window button cleanly while leaving HTCAPTION strip open
            let regions = vec![
                HitRegion {
                    rect: min_rc,
                    hit: DashboardHit::WindowMinimize,
                },
                HitRegion {
                    rect: max_rc,
                    hit: DashboardHit::WindowMaximizeRestore,
                },
                HitRegion {
                    rect: close_rc,
                    hit: DashboardHit::WindowClose,
                },
            ];
            assert_eq!(
                hit_test(&regions, min_rc.x + 20.0, 18.0),
                Some(DashboardHit::WindowMinimize)
            );
            assert_eq!(
                hit_test(&regions, max_rc.x + 20.0, 18.0),
                Some(DashboardHit::WindowMaximizeRestore)
            );
            assert_eq!(
                hit_test(&regions, close_rc.x + 20.0, 18.0),
                Some(DashboardHit::WindowClose)
            );
            // Drag zone in center of titlebar returns None -> WM_NCHITTEST returns HTCAPTION!
            assert_eq!(hit_test(&regions, cw * 0.5, 18.0), None);
        }

        // Opaque titlebar band covers 0..TITLEBAR_H at every standard Windows DPI scale
        assert_eq!(titlebar_opaque_row_count(96, 650), 40);
        assert_eq!(titlebar_opaque_row_count(120, 812), 50);
        assert_eq!(titlebar_opaque_row_count(144, 975), 60);
        assert_eq!(titlebar_opaque_row_count(192, 1300), 80);
        assert_eq!(titlebar_opaque_row_count(96, 20), 20);
        assert_eq!(titlebar_opaque_row_count(96, 0), 0);
    }

    #[test]
    fn sidebar_layout_is_navigation_only_and_never_overlaps() {
        for ch in [DASHBOARD_MIN_H as f32, DASHBOARD_H as f32, 960.0] {
            for has_upd in [false, true] {
                let lay = compute_sidebar_layout(ch, has_upd);
                let mut parts = vec![
                    lay.icon,
                    lay.brand_title,
                    lay.status_pill,
                    lay.active_device_pill,
                    lay.nav_items[0],
                    lay.nav_items[1],
                    lay.nav_items[2],
                    lay.nav_items[3],
                    lay.nav_items[4],
                    lay.nav_items[5],
                    lay.nav_items[6],
                    lay.footer_rect,
                ];
                assert_eq!(SIDEBAR_NAV_ITEMS.len(), 7);
                assert_eq!(SIDEBAR_NAV_ITEMS[0].view, NavView::Home);
                assert_eq!(SIDEBAR_NAV_ITEMS[1].view, NavView::Activity);
                assert_eq!(SIDEBAR_NAV_ITEMS[2].view, NavView::Phone);
                assert_eq!(SIDEBAR_NAV_ITEMS[3].view, NavView::Clipboard);
                assert_eq!(SIDEBAR_NAV_ITEMS[4].view, NavView::Drop);
                assert_eq!(SIDEBAR_NAV_ITEMS[5].view, NavView::Share);
                assert_eq!(SIDEBAR_NAV_ITEMS[6].view, NavView::Settings);
                if let Some(upd) = lay.update_badge {
                    parts.push(upd);
                }
                for i in 0..parts.len() {
                    assert!(parts[i].x >= 0.0 && parts[i].x + parts[i].w <= SIDEBAR_W);
                    assert!(parts[i].y >= 0.0 && parts[i].y + parts[i].h <= ch);
                    for j in (i + 1)..parts.len() {
                        assert!(
                            intersect_rects(parts[i], parts[j]).is_none(),
                            "sidebar parts {i} and {j} overlap at ch={ch} has_upd={has_upd}"
                        );
                    }
                }
                // Status pill sits safely below the 40-DIP HTCAPTION drag strip
                assert!(lay.status_pill.y >= TITLEBAR_H);
            }
        }
    }

    #[test]
    fn theme_palette_resolves_dark_light_system_style_and_accents() {
        let dg = ThemePalette::from_settings(
            UiThemeMode::Dark,
            UiStyleMode::Glass,
            UiAccentColor::Sky,
            true,
        );
        assert!(!dg.is_light && dg.is_glass);

        let lg = ThemePalette::from_settings(
            UiThemeMode::Light,
            UiStyleMode::Glass,
            UiAccentColor::Emerald,
            false,
        );
        assert!(lg.is_light && lg.is_glass);

        let sys_light = ThemePalette::from_settings(
            UiThemeMode::System,
            UiStyleMode::Simple,
            UiAccentColor::Rose,
            true,
        );
        assert!(sys_light.is_light && !sys_light.is_glass);

        let sys_dark = ThemePalette::from_settings(
            UiThemeMode::System,
            UiStyleMode::Simple,
            UiAccentColor::Violet,
            false,
        );
        assert!(!sys_dark.is_light && !sys_dark.is_glass);
    }

    #[test]
    fn parsec_device_grid_and_scroll_bounds_are_responsive_and_clean() {
        for (cw, ch, expected_cols) in [
            (DASHBOARD_MIN_W as f32, DASHBOARD_MIN_H as f32, 2usize),
            (DASHBOARD_W as f32, DASHBOARD_H as f32, 2usize),
            (1180.0, 720.0, 3usize),
            (1600.0, 960.0, 3usize),
        ] {
            let vp = home_stage_viewport(cw, ch);
            assert_eq!(compute_grid_cols(vp.w), expected_cols);

            // 2 devices + 1 dashed Add card fit cleanly without scroll at default 1020x650
            let max_s_2 = compute_home_max_scroll(HomeScrollMetrics {
                canvas_w: cw,
                canvas_h: ch,
                card_count: 2,
                ..HomeScrollMetrics::default()
            });
            if ch >= DASHBOARD_H as f32 {
                assert!(max_s_2 <= 0.0, "2 devices + add card should fit without scroll at {cw}x{ch}");
            }

            // 14 devices (+ 1 dashed Add card = 15 tiles -> 5 rows even at 3 cols) trigger positive scroll
            let max_s_14 = compute_home_max_scroll(HomeScrollMetrics {
                canvas_w: cw,
                canvas_h: ch,
                card_count: 14,
                ..HomeScrollMetrics::default()
            });
            assert!(max_s_14 > 120.0, "14 devices must expose positive scroll at {cw}x{ch}");
        }
    }

    #[test]
    fn protagonist_search_pill_and_pending_friend_banners_stay_responsive_without_overlap() {
        for cw in [DASHBOARD_MIN_W as f32, DASHBOARD_W as f32, 1600.0] {
            let (sx, sw) = stage_content_bounds(cw);
            let ref_rc = search_refresh_rect(cw);
            let s_box = search_box_rect(cw);
            let s_clr = search_clear_rect(cw);
            assert!((s_box.x - sx).abs() < 1e-4, "search bar must align with stage left edge");
            assert!(s_box.w > sw * 0.80, "protagonist search bar must span stage width");
            assert!(intersect_rects(s_box, ref_rc).is_none());
            assert!(s_clr.x >= s_box.x && s_clr.x + s_clr.w <= s_box.x + s_box.w);
            for has_q in [false, true] {
                let (ex, ey, ew, eh) = search_edit_box_dip(cw, has_q);
                assert!((ex as f32) > s_box.x);
                assert!((ey as f32) > s_box.y);
                assert!(((ex + ew) as f32) < s_box.x + s_box.w);
                assert!(((ey + eh) as f32) < s_box.y + s_box.h);
            }

            let req_card = DipRect::new(sx, 160.0, sw, PENDING_FRIEND_CARD_H);
            let req_lay = compute_pending_friend_card_layout(req_card);
            let req_parts = [
                req_lay.badge,
                req_lay.code_pill,
                req_lay.name_line,
                req_lay.tag_line,
                req_lay.btn_always,
                req_lay.btn_ask,
                req_lay.btn_deny,
            ];
            for i in 0..req_parts.len() {
                assert!(req_parts[i].x >= req_card.x);
                assert!(req_parts[i].y >= req_card.y);
                assert!(req_parts[i].x + req_parts[i].w <= req_card.x + req_card.w);
                assert!(req_parts[i].y + req_parts[i].h <= req_card.y + req_card.h);
                for j in (i + 1)..req_parts.len() {
                    assert!(
                        intersect_rects(req_parts[i], req_parts[j]).is_none(),
                        "pending friend card parts {i} and {j} overlap at cw={cw}"
                    );
                }
            }
        }
    }

    #[test]
    fn settings_scroll_and_advanced_controls_remain_complete() {
        let defaults = VeloxSettings::default();
        let rows = advanced_video_rows_spec(&defaults, 0);
        assert_eq!(rows.len(), SETTINGS_VIDEO_ROW_COUNT);
        let hits: Vec<DashboardHit> = rows
            .iter()
            .flat_map(|r| r.options.iter().map(|o| o.hit))
            .collect();
        for expected in [
            DashboardHit::CodecSelect(0),
            DashboardHit::CodecSelect(1),
            DashboardHit::CodecSelect(2),
            DashboardHit::SettingClientGraphicsEngine(GraphicsEngine::DirectX11),
            DashboardHit::SettingClientGraphicsEngine(GraphicsEngine::DirectX12),
            DashboardHit::SettingHostFps(30),
            DashboardHit::SettingHostFps(60),
            DashboardHit::SettingHostFps(120),
            DashboardHit::SettingClientTargetFps(60),
            DashboardHit::SettingClientTargetFps(120),
            DashboardHit::SettingClientChromaMode(ChromaMode::Standard420),
            DashboardHit::SettingClientChromaMode(ChromaMode::Sharp444),
            DashboardHit::SettingHostPrivacyModeDefault(false),
            DashboardHit::SettingHostPrivacyModeDefault(true),
            DashboardHit::SettingHostBitrate(25_000),
            DashboardHit::SettingHostResolution(ResolutionMode::MatchClient),
            DashboardHit::SettingClientVsync(true),
            DashboardHit::SettingFecEnabled(true),
            DashboardHit::SettingClientWindowed(true),
            DashboardHit::SettingClientHud(false),
            DashboardHit::SettingClientRelativeMouse(true),
            DashboardHit::SettingHostAudioExclude(1),
            DashboardHit::SettingHostAllowPublicWan(true),
            DashboardHit::SettingCloudSignalingEnabled(true),
            DashboardHit::SettingCloudSignalingEnabled(false),
        ] {
            assert!(hits.contains(&expected), "missing advanced hit {expected:?}");
        }

        let cw = DASHBOARD_W as f32;
        let ch = DASHBOARD_H as f32;
        let collapsed = compute_settings_max_scroll(false, 0, cw, ch);
        let expanded = compute_settings_max_scroll(true, 0, cw, ch);
        assert!(expanded > collapsed + 500.0);
        assert!(compute_settings_max_scroll(true, 2, cw, ch) > expanded);

        let vp = settings_viewport(cw, ch);
        let net_y = vp.y + SETTINGS_NET_CARD_Y;
        let vdd_btn = install_virtual_display_btn_rect(vp.x, vp.w, net_y);
        assert!(vdd_btn.x >= vp.x && vdd_btn.x + vdd_btn.w <= vp.x + vp.w);
    }

    #[test]
    fn approval_modal_and_standalone_modals_fit_without_overlap() {
        for (cw, ch) in [
            (DASHBOARD_MIN_W as f32, DASHBOARD_MIN_H as f32),
            (DASHBOARD_W as f32, DASHBOARD_H as f32),
        ] {
            let card = approval_modal_rect(cw, ch);
            assert!(card.x >= SIDEBAR_W && card.x + card.w <= cw);
            assert!(card.y >= TITLEBAR_H && card.y + card.h <= ch);
            for (loc, tag) in [
                ("Rete locale (LAN)", None),
                ("Rete privata Tailscale", Some("Workstation-A#12345")),
                ("Rete esterna (WAN)", Some("VeryLongRemoteUsernameXX#99999")),
            ] {
                let layout = compute_approval_modal_layout(card, loc, tag);
                let mut parts = vec![
                    layout.title,
                    layout.timer,
                    layout.device_name,
                    layout.location_pill,
                    layout.action_line,
                    layout.center_box,
                    layout.btn_accept_always,
                    layout.btn_accept_once,
                    layout.btn_deny,
                ];
                if let Some(tag_rc) = layout.tag_pill {
                    parts.push(tag_rc);
                }
                for i in 0..parts.len() {
                    assert!(parts[i].x >= card.x);
                    assert!(parts[i].y >= card.y);
                    assert!(parts[i].x + parts[i].w <= card.x + card.w);
                    assert!(parts[i].y + parts[i].h <= card.y + card.h);
                    for j in (i + 1)..parts.len() {
                        assert!(intersect_rects(parts[i], parts[j]).is_none());
                    }
                }
            }
        }

        assert_eq!(
            classify_approval_location_tone("Rete locale (LAN)"),
            ApprovalLocationTone::LocalLan
        );
        assert_eq!(
            classify_approval_location_tone("Rete privata Tailscale"),
            ApprovalLocationTone::Tailscale
        );
        assert_eq!(
            classify_approval_location_tone("Rete esterna (WAN)"),
            ApprovalLocationTone::ExternalWan
        );
    }

    #[test]
    fn ui_anim_state_quiet_when_idle_and_connected_pulse_only_when_active() {
        assert!((ease_out_cubic(0.0) - 0.0).abs() < 1e-6);
        assert!((ease_out_cubic(1.0) - 1.0).abs() < 1e-6);

        let t0 = Instant::now();
        let mut anim = UiAnimState::new(true);
        assert!(!anim.is_animating(), "must start Quiet-When-Idle");
        assert!(!anim.step(t0 + Duration::from_millis(16)));

        assert!(anim.set_toggle_ready(false, t0));
        assert!(anim.trigger_hover(true, true, t0));
        assert!(anim.trigger_press(true, t0));
        anim.trigger_modal_enter(t0);
        anim.trigger_toast_enter(t0);
        assert!(anim.is_animating());

        assert!(anim.step(t0 + Duration::from_millis(60)));
        assert!(anim.hover_t > 0.0 && anim.hover_t < 1.0);
        assert!(
            !anim.step(t0 + Duration::from_millis(200)),
            "all finite transitions must settle for 0% idle CPU"
        );
        assert!(!anim.is_animating());

        // Connected P2P pulse animates continuously while active, and stops immediately when idle
        let t1 = t0 + Duration::from_millis(250);
        assert!(anim.set_pulse_active(true, t1));
        assert!(anim.is_animating());
        assert!(anim.step(t1 + Duration::from_millis(50)));
        assert!(anim.pulse_phase > 0.0);
        assert!(anim.set_pulse_active(false, t1 + Duration::from_millis(80)));
        assert!(!anim.is_animating());
        assert!((anim.pulse_phase - 0.0).abs() < 1e-6);

        // `settle_all()` immediately silences everything (minimize / hide / SetTimer fallback)
        assert!(anim.set_pulse_active(true, t1 + Duration::from_millis(100)));
        anim.settle_all();
        assert!(!anim.is_animating());
    }

    #[test]
    fn dpi_scaling_roundtrip_holds_at_100_125_150_200_percent() {
        for dpi in [96u32, 120, 144, 192] {
            let scale = (dpi as f32) / 96.0;
            let cw = DASHBOARD_W as f32;
            let ch = DASHBOARD_H as f32;
            let (_, _, close_rc) = window_control_buttons(cw);
            let close_px_x = (close_rc.x + close_rc.w * 0.5) * scale;
            let close_px_y = (close_rc.y + close_rc.h * 0.5) * scale;
            let back_x = close_px_x * (96.0 / dpi as f32);
            let back_y = close_px_y * (96.0 / dpi as f32);
            assert!(close_rc.contains(back_x, back_y));

            let lay = compute_sidebar_layout(ch, false);
            let nav_px_x = (lay.nav_items[1].x + 40.0) * scale;
            let nav_px_y = (lay.nav_items[1].y + 18.0) * scale;
            assert!(lay.nav_items[1].contains(
                nav_px_x * (96.0 / dpi as f32),
                nav_px_y * (96.0 / dpi as f32)
            ));
        }
    }

    #[test]
    fn peer_name_matches_active_is_strict_and_case_insensitive() {
        assert!(peer_name_matches_active("Workstation-PC", "workstation-pc"));
        assert!(peer_name_matches_active("  Laptop  ", "Laptop"));
        assert!(!peer_name_matches_active("Workstation-PC", "PC"));
        assert!(!peer_name_matches_active("PC", "Workstation-PC"));
        assert!(!peer_name_matches_active("", "PC"));
        assert!(!peer_name_matches_active("PC", "   "));
    }

    #[test]
    fn device_card_drop_hit_testing_and_transfer_bar_layout_are_accurate() {
        let card_indices = [10usize, 20, 30, 40];
        for (cw, ch) in [
            (DASHBOARD_MIN_W as f32, DASHBOARD_MIN_H as f32),
            (DASHBOARD_W as f32, DASHBOARD_H as f32),
            (1320.0, 760.0),
        ] {
            let metrics = HomeScrollMetrics {
                canvas_w: cw,
                canvas_h: ch,
                has_active_session: true,
                card_count: card_indices.len(),
                ..HomeScrollMetrics::default()
            };
            let (vp, grid_y, cols, card_w) = home_grid_cards_layout(metrics, 0.0);
            for (slot, &expected_idx) in card_indices.iter().enumerate() {
                let col = slot % cols;
                let row = slot / cols;
                let cx = vp.x + (col as f32) * (card_w + GRID_GAP);
                let cy = grid_y + (row as f32) * (GRID_CARD_H + GRID_GAP);
                let card_rc = DipRect::new(cx, cy, card_w, GRID_CARD_H);
                if let Some(vis) = intersect_rects(card_rc, vp) {
                    let hit = device_card_index_at_point(
                        metrics,
                        0.0,
                        &card_indices,
                        vis.x + vis.w * 0.5,
                        vis.y + vis.h * 0.5,
                    );
                    assert_eq!(hit, Some(expected_idx), "card slot {slot} at {cw}x{ch}");
                }

                // Active & finished CardTransferVm layouts must stay inside the card with zero overlap.
                for active in [true, false] {
                    let tlay = compute_card_transfer_layout(card_rc, active);
                    let mut parts = vec![tlay.filename_rc, tlay.detail_rc, tlay.progress_track];
                    if let Some(cancel_rc) = tlay.cancel_btn {
                        parts.push(cancel_rc);
                    }
                    assert_eq!(tlay.cancel_btn.is_some(), active);
                    for i in 0..parts.len() {
                        assert!(parts[i].x >= card_rc.x && parts[i].x + parts[i].w <= card_rc.x + card_rc.w);
                        assert!(parts[i].y >= card_rc.y && parts[i].y + parts[i].h <= card_rc.y + card_rc.h);
                        for j in (i + 1)..parts.len() {
                            assert!(intersect_rects(parts[i], parts[j]).is_none());
                        }
                    }
                }
            }

            // Dropping in sidebar or above viewport must never falsely match a device card.
            assert_eq!(
                device_card_index_at_point(metrics, 0.0, &card_indices, 60.0, 220.0),
                None
            );
            assert_eq!(
                device_card_index_at_point(metrics, 0.0, &card_indices, vp.x + 40.0, 60.0),
                None
            );
        }
    }

    #[test]
    fn device_card_telemetry_header_layout_and_status_formatting_never_overlap() {
        // 1. Header geometry across all supported window widths (min, default, wide):
        //    title, optional battery pill (charging & non-charging), `⋮` menu, and status row
        //    must stay inside the card with zero overlap.
        for (cw, ch) in [
            (DASHBOARD_MIN_W as f32, DASHBOARD_MIN_H as f32),
            (DASHBOARD_W as f32, DASHBOARD_H as f32),
            (1320.0, 760.0),
        ] {
            let metrics = HomeScrollMetrics {
                canvas_w: cw,
                canvas_h: ch,
                has_active_session: false,
                card_count: 3,
                ..HomeScrollMetrics::default()
            };
            let (vp, grid_y, _, card_w) = home_grid_cards_layout(metrics, 0.0);
            let card_rc = DipRect::new(vp.x, grid_y, card_w, GRID_CARD_H);

            for (has_batt, charging) in [(false, false), (true, false), (true, true)] {
                let hdr = compute_device_card_header_layout(card_rc, has_batt, charging);
                assert_eq!(hdr.battery_pill_rc.is_some(), has_batt);
                let mut rects = vec![hdr.title_rc, hdr.menu_rc, hdr.status_rc];
                if let Some(batt_rc) = hdr.battery_pill_rc {
                    assert!(
                        batt_rc.x + batt_rc.w < hdr.menu_rc.x,
                        "battery pill must sit cleanly left of `⋮` at {cw}x{ch}"
                    );
                    assert!(
                        hdr.title_rc.x + hdr.title_rc.w < batt_rc.x,
                        "title must never overlap battery pill at {cw}x{ch}"
                    );
                    rects.push(batt_rc);
                }
                for i in 0..rects.len() {
                    assert!(
                        rects[i].x >= card_rc.x
                            && rects[i].y >= card_rc.y
                            && rects[i].x + rects[i].w <= card_rc.x + card_rc.w
                            && rects[i].y + rects[i].h <= card_rc.y + card_rc.h,
                        "card header rect out of bounds at {cw}x{ch}: {:?}",
                        rects[i]
                    );
                    for j in (i + 1)..rects.len() {
                        assert!(
                            intersect_rects(rects[i], rects[j]).is_none(),
                            "card header rects overlapped at {cw}x{ch}: {:?} vs {:?}",
                            rects[i],
                            rects[j]
                        );
                    }
                }
            }
        }

        // 2. Status line formatting & latency color tiers (zero raw IPs!).
        assert_eq!(
            format_device_card_status(true, false, false, Some(3), Some("LAN")),
            ("Online  ·  3 ms  ·  LAN".to_owned(), CardLatencyTone::Fast)
        );
        assert_eq!(
            format_device_card_status(true, false, false, Some(34), Some("TS")),
            ("Online  ·  34 ms  ·  TS".to_owned(), CardLatencyTone::Neutral)
        );
        assert_eq!(
            format_device_card_status(true, false, false, Some(78), Some("Relay")),
            (
                "Online  ·  78 ms  ·  Relay".to_owned(),
                CardLatencyTone::Slow
            )
        );
        assert_eq!(
            format_device_card_status(true, false, false, None, Some("LAN")),
            ("Online  ·  LAN".to_owned(), CardLatencyTone::Neutral)
        );
        assert_eq!(
            format_device_card_status(true, false, false, None, None),
            ("Online".to_owned(), CardLatencyTone::Neutral)
        );
        let (wol_txt, wol_tone) = format_device_card_status(false, false, true, None, None);
        assert_eq!(wol_tone, CardLatencyTone::Neutral);
        assert!(wol_txt.contains("WoL"));
        assert_eq!(
            format_device_card_status(false, false, false, None, None),
            ("Offline".to_owned(), CardLatencyTone::Neutral)
        );

        // 3. Battery color tier boundaries (>25% green, 15..=25% amber, <15% red).
        assert_eq!(classify_battery_tier(84), CardBatteryTier::Good);
        assert_eq!(classify_battery_tier(26), CardBatteryTier::Good);
        assert_eq!(classify_battery_tier(25), CardBatteryTier::Warn);
        assert_eq!(classify_battery_tier(15), CardBatteryTier::Warn);
        assert_eq!(classify_battery_tier(14), CardBatteryTier::Critical);
        assert_eq!(classify_battery_tier(0), CardBatteryTier::Critical);

        // 4. DeviceCardVm carries all 4 telemetry fields cleanly.
        let vm_card = DeviceCardVm {
            index: 0,
            title: "Pixel 9 Pro".to_owned(),
            icon: DeviceIconKind::AndroidPhone,
            online: true,
            saved: true,
            is_favorite: true,
            can_wake: false,
            latency_ms: None,
            rtt_ms: Some(11),
            network_badge: Some("Wi-Fi".to_owned()),
            battery_pct: Some(84),
            battery_charging: true,
            transfer: None,
        };
        assert!(vm_card.is_favorite);
        assert_eq!(vm_card.rtt_ms, Some(11));
        assert_eq!(vm_card.network_badge.as_deref(), Some("Wi-Fi"));
        assert_eq!(vm_card.battery_pct, Some(84));
        assert!(vm_card.battery_charging);
    }

    #[test]
    fn clipboard_stage_scroll_and_action_pills_never_overlap() {
        for (cw, ch) in [
            (DASHBOARD_MIN_W as f32, DASHBOARD_MIN_H as f32),
            (DASHBOARD_W as f32, DASHBOARD_H as f32),
            (1440.0, 900.0),
        ] {
            assert_eq!(compute_clipboard_tab_max_scroll(0, 0, cw, ch), 0.0);
            assert!(compute_clipboard_tab_max_scroll(20, 0, cw, ch) > 500.0);

            let vp = clipboard_viewport(cw, ch);
            let card_rc = DipRect::new(vp.x, vp.y, vp.w, CLIPBOARD_CARD_H);
            for has_client in [false, true] {
                for is_url in [false, true] {
                    let lay = compute_clipboard_card_layout(card_rc, has_client, is_url);
                    let content_rc = DipRect::new(lay.content_x, card_rc.y + 8.0, lay.content_w, card_rc.h - 16.0);
                    let mut parts = vec![content_rc, lay.copy_btn];
                    if let Some(s) = lay.send_btn {
                        parts.push(s);
                    }
                    if let Some(r) = lay.rezume_btn {
                        parts.push(r);
                    }
                    if let Some(o) = lay.open_btn {
                        parts.push(o);
                    }
                    assert_eq!(lay.send_btn.is_some(), has_client);
                    assert_eq!(lay.rezume_btn.is_some(), has_client);
                    assert_eq!(lay.open_btn.is_some(), is_url);
                    for i in 0..parts.len() {
                        assert!(parts[i].x >= card_rc.x && parts[i].x + parts[i].w <= card_rc.x + card_rc.w);
                        assert!(parts[i].y >= card_rc.y && parts[i].y + parts[i].h <= card_rc.y + card_rc.h);
                        for j in (i + 1)..parts.len() {
                            assert!(
                                intersect_rects(parts[i], parts[j]).is_none(),
                                "clipboard card overlap at {cw}x{ch} client={has_client} url={is_url}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sprint4b_sidebar_four_items_unread_badge_and_notifications_rezume_layouts_never_overlap() {
        // 1. Sidebar has 7 clean items in 3 TwinDesk groups:
        //    `[Dispositivi, Activity]` | `[Telefono, Appunti, Drop]` | `[Condividi, Impostazioni]`.
        assert_eq!(SIDEBAR_NAV_ITEMS.len(), 7);
        assert_eq!(SIDEBAR_NAV_ITEMS[2].view, NavView::Phone);
        assert_eq!(SIDEBAR_NAV_ITEMS[3].view, NavView::Clipboard);

        let sb = compute_sidebar_layout(DASHBOARD_H as f32, false);
        let clip_nav_rc = sb.nav_items[3];
        assert!(compute_sidebar_clipboard_badge_dot(clip_nav_rc, 0).is_none());
        let (dot_cx, dot_cy) =
            compute_sidebar_clipboard_badge_dot(clip_nav_rc, 3).expect("unread dot when count > 0");
        assert!(clip_nav_rc.contains(dot_cx, dot_cy));
        // Label rect when unread dot is present ends strictly before the dot.
        let label_rc = DipRect::new(
            clip_nav_rc.x + 37.0,
            clip_nav_rc.y,
            (clip_nav_rc.w - 60.0).max(64.0),
            clip_nav_rc.h,
        );
        assert!(label_rc.x + label_rc.w < dot_cx - 4.0);
        // All 7 nav pills fit cleanly above update badge & footer even at minimum window height.
        let sb_min = compute_sidebar_layout(DASHBOARD_MIN_H as f32, true);
        let last_nav = sb_min.nav_items[6];
        let upd = sb_min.update_badge.expect("update badge at min height");
        assert!(last_nav.y + last_nav.h + 8.0 < upd.y);
        assert!(sb_min.group_dividers_y[0] > sb_min.nav_items[1].y + sb_min.nav_items[1].h);
        assert!(sb_min.group_dividers_y[0] < sb_min.nav_items[2].y);
        assert!(sb_min.group_dividers_y[1] > sb_min.nav_items[4].y + sb_min.nav_items[4].h);
        assert!(sb_min.group_dividers_y[1] < sb_min.nav_items[5].y);

        // Phone SMS composer & split-pane geometry stay inside viewport with zero overlap.
        for (cw, ch) in [
            (DASHBOARD_MIN_W as f32, DASHBOARD_MIN_H as f32),
            (DASHBOARD_W as f32, DASHBOARD_H as f32),
        ] {
            let (left, right) = phone_sms_panes(cw, ch);
            assert!(intersect_rects(left, right).is_none());
            let bar = phone_sms_composer_bar_rect(cw, ch);
            assert!(bar.x >= right.x && bar.x + bar.w <= right.x + right.w);
            let (ex, ey, ew, eh) = phone_sms_edit_box_dip(cw, ch);
            assert!((ex as f32) >= bar.x && ((ex + ew) as f32) <= bar.x + bar.w);
            assert!((ey as f32) >= bar.y && ((ey + eh) as f32) <= bar.y + bar.h);
            assert!(
                compute_share_max_scroll(false, true, cw, ch)
                    > compute_share_max_scroll(false, false, cw, ch)
            );
        }

        // 2. Unified `Appunti | Notifiche` header segmented pill, notification cards, ReZume cards
        //    and scroll metrics across minimum, default, and wide desktop viewports.
        assert_eq!(ClipboardSubTab::default(), ClipboardSubTab::Clipboard);
        for (cw, ch) in [
            (DASHBOARD_MIN_W as f32, DASHBOARD_MIN_H as f32),
            (DASHBOARD_W as f32, DASHBOARD_H as f32),
            (1440.0, 900.0),
        ] {
            for show_clear in [false, true] {
                for notif_count in [0usize, 1, 12] {
                    let hdr = compute_clipboard_header_layout(cw, show_clear, notif_count);
                    assert!(intersect_rects(hdr.title_rc, hdr.seg_track).is_none());
                    assert!(intersect_rects(hdr.subtitle_rc, hdr.seg_track).is_none());
                    assert!(intersect_rects(hdr.tab_clipboard, hdr.tab_notifications).is_none());
                    if let Some(clr) = hdr.clear_btn {
                        assert!(intersect_rects(hdr.title_rc, clr).is_none());
                        assert!(intersect_rects(clr, hdr.seg_track).is_none());
                    }
                }
            }

            // Scroll bounds for notifications & ReZume + clipboard combined.
            assert_eq!(compute_notifications_max_scroll(0, cw, ch), 0.0);
            assert!(compute_notifications_max_scroll(12, cw, ch) > 500.0);
            assert_eq!(compute_clipboard_tab_max_scroll(0, 0, cw, ch), 0.0);
            assert!(compute_clipboard_tab_max_scroll(10, 3, cw, ch) > 500.0);

            let vp = clipboard_viewport(cw, ch);

            // ReZume card layout anti-overlap (with and without `Apri`).
            let rz_rc = DipRect::new(vp.x, vp.y, vp.w, REZUME_CARD_H);
            for is_url in [false, true] {
                let lay = compute_rezume_card_layout(rz_rc, is_url);
                let content_rc =
                    DipRect::new(lay.content_x, rz_rc.y + 8.0, lay.content_w, rz_rc.h - 16.0);
                let mut parts = vec![content_rc, lay.copy_btn];
                if let Some(o) = lay.open_btn {
                    parts.push(o);
                }
                assert_eq!(lay.open_btn.is_some(), is_url);
                for i in 0..parts.len() {
                    assert!(parts[i].x >= rz_rc.x && parts[i].x + parts[i].w <= rz_rc.x + rz_rc.w);
                    for j in (i + 1)..parts.len() {
                        assert!(
                            intersect_rects(parts[i], parts[j]).is_none(),
                            "ReZume card overlap at {cw}x{ch} is_url={is_url}"
                        );
                    }
                }
            }

            // Notification card layout anti-overlap (`title`, `body`, `Silenzia`, `Rispondi`, `Ignora`).
            let notif_rc = DipRect::new(vp.x, vp.y, vp.w, NOTIFICATION_CARD_H);
            let nlay = compute_notification_card_layout(notif_rc);
            let parts = [
                nlay.title_rc,
                nlay.body_rc,
                nlay.mute_btn,
                nlay.reply_btn,
                nlay.dismiss_btn,
            ];
            for i in 0..parts.len() {
                assert!(
                    parts[i].x >= notif_rc.x && parts[i].x + parts[i].w <= notif_rc.x + notif_rc.w
                );
                assert!(
                    parts[i].y >= notif_rc.y && parts[i].y + parts[i].h <= notif_rc.y + notif_rc.h
                );
                for j in (i + 1)..parts.len() {
                    assert!(
                        intersect_rects(parts[i], parts[j]).is_none(),
                        "notification card overlap at {cw}x{ch}: {:?} vs {:?}",
                        parts[i],
                        parts[j]
                    );
                }
            }
        }

        // 3. `ModalVmKind::QuickReplyNotification` modal geometry & non-overlapping controls.
        let qr_vm = ModalRenderVm {
            kind: ModalVmKind::QuickReplyNotification,
            title: "Rispondi · WhatsApp".to_owned(),
            subtitle: "Marco: Ci vediamo alle 18?".to_owned(),
            extra_info: String::new(),
            selected_access: 0,
            feedback: String::new(),
            feedback_is_err: false,
            focused_edit: 1,
            hovered: Some(ModalHit::Submit),
            pressed: None,
        };
        assert_eq!(qr_vm.kind, ModalVmKind::QuickReplyNotification);
        let qm = compute_quick_reply_modal_layout();
        let modal_bounds = DipRect::new(
            0.0,
            0.0,
            MODAL_QUICK_REPLY_W as f32,
            MODAL_QUICK_REPLY_H as f32,
        );
        let mparts = [qm.input_rc, qm.feedback_rc, qm.submit_rc, qm.cancel_rc];
        for i in 0..mparts.len() {
            assert!(
                mparts[i].x >= modal_bounds.x
                    && mparts[i].x + mparts[i].w <= modal_bounds.x + modal_bounds.w
            );
            assert!(
                mparts[i].y >= modal_bounds.y
                    && mparts[i].y + mparts[i].h <= modal_bounds.y + modal_bounds.h
            );
            for j in (i + 1)..mparts.len() {
                assert!(
                    intersect_rects(mparts[i], mparts[j]).is_none(),
                    "QuickReply modal overlap: {:?} vs {:?}",
                    mparts[i],
                    mparts[j]
                );
            }
        }
    }

    #[test]
    fn light_mode_contrast_notchie_accent_and_sms_stride_invariants_hold() {
        fn rel_lum(r: u8, g: u8, b: u8) -> f64 {
            let ch = |v: u8| {
                let s = f64::from(v) / 255.0;
                if s <= 0.03928 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)
        }
        fn contrast(fg: (u8, u8, u8), bg: (u8, u8, u8)) -> f64 {
            let l1 = rel_lum(fg.0, fg.1, fg.2);
            let l2 = rel_lum(bg.0, bg.1, bg.2);
            let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
            (hi + 0.05) / (lo + 0.05)
        }

        // Light mode Amber (#B45309) and Emerald (#047857) achieve WCAG AA (>= 4.5:1) vs #FFFFFF.
        let light_amber = ThemePalette::from_settings(
            UiThemeMode::Light,
            UiStyleMode::Glass,
            UiAccentColor::Amber,
            false,
        );
        assert_eq!(light_amber.accent_rgb_u32(), 0xB45309);
        assert!(contrast((0xB4, 0x53, 0x09), (0xFF, 0xFF, 0xFF)) >= 4.5);

        let light_emerald = ThemePalette::from_settings(
            UiThemeMode::Light,
            UiStyleMode::Glass,
            UiAccentColor::Emerald,
            false,
        );
        assert_eq!(light_emerald.accent_rgb_u32(), 0x047857);
        assert!(contrast((0x04, 0x78, 0x57), (0xFF, 0xFF, 0xFF)) >= 4.5);

        let dark_amber = ThemePalette::from_settings(
            UiThemeMode::Dark,
            UiStyleMode::Glass,
            UiAccentColor::Amber,
            false,
        );
        assert_eq!(dark_amber.accent_rgb_u32(), 0xFBBF24);

        // All Light Mode sidebar icon strokes exceed WCAG 1.4.11 (>= 3.0:1) on light canvas #F3F5FA.
        for spec in SIDEBAR_NAV_ITEMS {
            let icon_rgb = sidebar_nav_icon_rgb_light(spec.view);
            assert!(
                contrast(icon_rgb, (0xF3, 0xF5, 0xFA)) >= 3.0,
                "sidebar icon {:?} contrast too low: {:?}",
                spec.view,
                icon_rgb
            );
        }

        // SMS bubble height, stride, and max-scroll viewport stay 100% consistent (0 DIP drift).
        assert!((PHONE_SMS_BUBBLE_H - 78.0).abs() < 1e-4);
        assert!((PHONE_SMS_MSG_STRIDE - 88.0).abs() < 1e-4);
        let cw = DASHBOARD_W as f32;
        let ch = DASHBOARD_H as f32;
        for ringing in [false, true] {
            let vp = phone_sms_messages_viewport(cw, ch, ringing);
            let n = 12usize;
            let expected_total = (n as f32) * PHONE_SMS_MSG_STRIDE - PHONE_SMS_BUBBLE_GAP + 10.0;
            let expected_max = (expected_total - vp.h).max(0.0);
            let actual_max = compute_phone_sms_messages_max_scroll(n, ringing, cw, ch);
            assert!((actual_max - expected_max).abs() < 1e-4);
        }
        assert!(
            phone_sms_messages_viewport(cw, ch, true).h
                < phone_sms_messages_viewport(cw, ch, false).h
        );
        assert!(
            compute_phone_photos_max_scroll(30, true, cw, ch)
                > compute_phone_photos_max_scroll(30, false, cw, ch)
        );
        assert!(
            compute_phone_contacts_max_scroll(30, true, cw, ch)
                > compute_phone_contacts_max_scroll(30, false, cw, ch)
        );
        assert!(
            compute_phone_sms_threads_max_scroll(30, true, cw, ch)
                > compute_phone_sms_threads_max_scroll(30, false, cw, ch)
        );
    }

    #[test]
    fn phone_link_empty_card_layout_never_clips_or_overlaps_across_viewports() {
        for (cw, ch) in [
            (DASHBOARD_MIN_W as f32, DASHBOARD_MIN_H as f32),
            (DASHBOARD_W as f32, DASHBOARD_H as f32),
            (1440.0, 900.0),
        ] {
            let vp = phone_viewport(cw, ch);
            for has_paired in [false, true] {
                for has_code in [false, true] {
                    let lay = compute_phone_link_empty_layout(vp, has_paired, has_code);
                    assert!(lay.card.x >= vp.x && lay.card.x + lay.card.w <= vp.x + vp.w + 0.5);
                    assert!(lay.card.y >= vp.y && lay.card.y + lay.card.h <= vp.y + vp.h + 0.5);
                    if cw >= DASHBOARD_W as f32 {
                        assert!((lay.qr_box.w - 188.0).abs() < 0.5);
                        assert!((lay.card.w - 640.0).abs() < 0.5);
                        assert!((lay.card.h - 276.0).abs() < 0.5);
                    }
                    let mut parts = vec![
                        lay.qr_box,
                        lay.qr_caption,
                        lay.title,
                        lay.guide,
                        lay.share_web_btn,
                    ];
                    if let Some(b) = lay.paired_badge {
                        parts.push(b);
                    }
                    if let Some(h) = lay.access_code_hint {
                        parts.push(h);
                    }
                    if let Some(c) = lay.copy_code_btn {
                        parts.push(c);
                    }
                    for i in 0..parts.len() {
                        assert!(
                            parts[i].x >= lay.card.x
                                && parts[i].x + parts[i].w <= lay.card.x + lay.card.w + 0.5,
                            "horizontal overflow at {cw}x{ch}: {:?}",
                            parts[i]
                        );
                        assert!(
                            parts[i].y >= lay.card.y
                                && parts[i].y + parts[i].h <= lay.card.y + lay.card.h + 0.5,
                            "vertical overflow at {cw}x{ch}: {:?}",
                            parts[i]
                        );
                        for j in (i + 1)..parts.len() {
                            assert!(
                                intersect_rects(parts[i], parts[j]).is_none(),
                                "phone link card overlap at {cw}x{ch}: {:?} vs {:?}",
                                parts[i],
                                parts[j]
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn favorites_sorting_places_starred_first_preserving_online_order_and_disjoint_star_button() {
        let mk_card = |idx: usize, title: &str, online: bool, fav: bool| DeviceCardVm {
            index: idx,
            title: title.to_owned(),
            icon: DeviceIconKind::WindowsPc,
            online,
            saved: true,
            is_favorite: fav,
            can_wake: false,
            latency_ms: None,
            rtt_ms: None,
            network_badge: None,
            battery_pct: Some(90),
            battery_charging: true,
            transfer: None,
        };
        let mut cards = vec![
            mk_card(0, "Alpha Online", true, false),
            mk_card(1, "Bravo Fav Online", true, true),
            mk_card(2, "Charlie Offline", false, false),
            mk_card(3, "Delta Fav Offline", false, true),
        ];
        sort_device_cards_favorites_first(&mut cards);
        let titles: Vec<&str> = cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "Bravo Fav Online",
                "Delta Fav Offline",
                "Alpha Online",
                "Charlie Offline",
            ]
        );

        let card_rc = DipRect::new(240.0, 160.0, 220.0, GRID_CARD_H);
        let fav_rc = compute_device_card_favorite_rect(card_rc);
        let hdr = compute_device_card_header_layout(card_rc, true, true);
        assert!(intersect_rects(fav_rc, hdr.menu_rc).is_none());
        assert!(intersect_rects(fav_rc, hdr.title_rc).is_none());
        assert!(intersect_rects(fav_rc, hdr.status_rc).is_none());
        assert!(intersect_rects(fav_rc, hdr.battery_pill_rc.unwrap()).is_none());
    }
}
