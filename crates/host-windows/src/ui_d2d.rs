//! Hardware-accelerated Direct2D + DirectWrite UI renderer for Velox Desktop (`Velox.exe`).
//!
//! **"Aether Glass" Edition** (`1020 × 650` DIP default, resizable min `860 × 560` DIP):
//! - Integrated custom frameless titlebar (`TITLEBAR_H = 40 DIP`) with native Windows 11 window
//!   controls (`—`, `□`, `×` with `#C42B1C` hover) and seamless continuous Aether Glass canvas
//!   (`#151518` base + `#0A84FF` top-left & `#5E5CE6` bottom-right soft radial blooms).
//! - Unified continuous sidebar (`SIDEBAR_W = 220 DIP`, `1px` `rgba(255,255,255,0.07)` hairline)
//!   with scrollable Device Tiles featuring vector PC/Phone silhouettes, `+ Aggiungi dispositivo`,
//!   and extensible bottom navigation (`Panoramica`, `Condividi / QR`, `Impostazioni`).
//! - Hero Card `"PC ↔ Dispositivo"` (`radius: 20px`) with vector silhouettes, animated P2P pulse
//!   line (active ONLY while connected and visible — 0% CPU when idle!), pill actions, and
//!   3-row Quick Controls card (`Visibilità PC` `38×22` switch, `Qualità streaming` segmented
//!   `Fluido`/`Bilanciato`/`Nitido`, `Il tuo Tag` + `Copia Tag`/`Mostra QR`).
//! - Dedicated `Condividi / QR` stage, responsive Aether Glass Settings with `▸ Avanzate`,
//!   centered In-App Approval Modal, and 6 standalone Direct2D dialogs.

#![cfg(windows)]

use std::ffi::c_void;
use std::time::{Duration, Instant};

use velox_core::protocol::ChromaMode;
use velox_core::qr::QrCode;
use velox_core::settings::{GraphicsEngine, KvmEdge, ResolutionMode, VeloxSettings};

use crate::i18n::{pick, tr, UiLanguage};
use windows::core::PCWSTR;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1LinearGradientBrush,
    ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_CUSTOM,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_LINE_JOIN_ROUND,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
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

pub const SIDEBAR_W: f32 = 220.0;
pub const SIDEBAR_PAD_X: f32 = 14.0;
pub const SIDEBAR_INNER_W: f32 = 192.0;
pub const SIDEBAR_LIST_TOP: f32 = 96.0;
pub const SIDEBAR_TILE_H: f32 = 64.0;
pub const SIDEBAR_TILE_GAP: f32 = 8.0;
pub const SIDEBAR_ADD_BTN_H: f32 = 36.0;
pub const SIDEBAR_NAV_H: f32 = 36.0;
pub const SIDEBAR_NAV_GAP: f32 = 4.0;

pub const STAGE_PAD_X: f32 = 28.0;
pub const STAGE_HEADER_TOP: f32 = 44.0;
pub const STAGE_CONTENT_TOP: f32 = 112.0;

pub const HERO_CARD_H: f32 = 238.0;
pub const HERO_TOP_H: f32 = 164.0;
pub const HERO_QUICK_GAP: f32 = 14.0;
pub const QUICK_ROW_H: f32 = 46.0;
pub const QUICK_CARD_H: f32 = QUICK_ROW_H * 3.0;

const TAG_CTA_BANNER_H: f32 = 64.0;
const TAG_CTA_BANNER_GAP: f32 = 12.0;
const SECTION_HEADER_H: f32 = 22.0;
const PENDING_FRIEND_CARD_H: f32 = 78.0;
const PENDING_FRIEND_CARD_GAP: f32 = 8.0;
const CLOUD_RESULT_ROW_H: f32 = 62.0;
const CLOUD_RESULT_ROW_GAP: f32 = 8.0;

// Settings section vertical metrics
const SETTINGS_GENERAL_ROW_H: f32 = 50.0;
const SETTINGS_GENERAL_ROW_COUNT: usize = 6;
const SETTINGS_GENERAL_CARD_H: f32 =
    34.0 + (SETTINGS_GENERAL_ROW_COUNT as f32) * SETTINGS_GENERAL_ROW_H + 10.0;
const SETTINGS_ADV_TOGGLE_Y: f32 = SETTINGS_GENERAL_CARD_H + 14.0;
const SETTINGS_ADV_TOGGLE_H: f32 = 48.0;
const SETTINGS_VIDEO_CARD_Y: f32 = SETTINGS_ADV_TOGGLE_Y + SETTINGS_ADV_TOGGLE_H + 12.0;
const SETTINGS_VIDEO_ROW_H: f32 = 46.0;
const SETTINGS_VIDEO_ROW_COUNT: usize = 17;
const SETTINGS_VIDEO_CARD_H: f32 = 38.0 + (SETTINGS_VIDEO_ROW_COUNT as f32) * SETTINGS_VIDEO_ROW_H;
const SETTINGS_NET_CARD_Y: f32 = SETTINGS_VIDEO_CARD_Y + SETTINGS_VIDEO_CARD_H + 14.0;
const SETTINGS_NET_ROW_H: f32 = 54.0;
const SETTINGS_NET_BASE_H: f32 = 38.0 + 11.0 * SETTINGS_NET_ROW_H;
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

// ── Responsive Layout Geometry Helpers (Single Source of Truth) ───────────────────────────────

/// Extensible sidebar navigation specification (easy to add tabs in Sprints 2–4).
struct SidebarNavSpec {
    view: NavView,
    label_it: &'static str,
}

const SIDEBAR_NAV_ITEMS: [SidebarNavSpec; 3] = [
    SidebarNavSpec {
        view: NavView::Home,
        label_it: "Panoramica",
    },
    SidebarNavSpec {
        view: NavView::Share,
        label_it: "Condividi / QR",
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

/// Scrollable viewport for `NavView::Home` stage content (`y: 112..canvas_h - 30`).
pub fn home_stage_viewport(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx, STAGE_CONTENT_TOP, sw, (canvas_h - STAGE_CONTENT_TOP - 30.0).max(320.0))
}

/// Scrollable viewport for `NavView::Settings` stage content (`y: 112..canvas_h - 16`).
pub fn settings_viewport(canvas_w: f32, canvas_h: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx, STAGE_CONTENT_TOP, sw, (canvas_h - STAGE_CONTENT_TOP - 16.0).max(320.0))
}

/// Discrete circular refresh button (`36 × 36`) at the right of the Home stage header.
pub fn search_refresh_rect(canvas_w: f32) -> DipRect {
    let (sx, sw) = stage_content_bounds(canvas_w);
    DipRect::new(sx + sw - 36.0, 52.0, 36.0, 36.0)
}

/// Compact search pill (`230 DIP` → `300 DIP` expanded, `36 DIP` tall) next to `↻`.
pub fn search_box_rect(canvas_w: f32, expand_t: f32) -> DipRect {
    let ref_rc = search_refresh_rect(canvas_w);
    let w = lerp_f32(230.0, 300.0, expand_t.clamp(0.0, 1.0));
    DipRect::new(ref_rc.x - 8.0 - w, 52.0, w, 36.0)
}

/// Clear (`×`) button inside the search pill when query is non-empty.
pub fn search_clear_rect(canvas_w: f32, expand_t: f32) -> DipRect {
    let s_rc = search_box_rect(canvas_w, expand_t);
    DipRect::new(s_rc.x + s_rc.w - 30.0, s_rc.y + 6.0, 24.0, 24.0)
}

/// Inner DIP box for the single native Win32 dark `EDIT` control inside the Home search pill.
pub fn search_edit_box_dip(
    canvas_w: f32,
    expand_t: f32,
    has_query: bool,
) -> (i32, i32, i32, i32) {
    let s_rc = search_box_rect(canvas_w, expand_t);
    let right_pad = if has_query { 34.0 } else { 14.0 };
    let ex = (s_rc.x + 28.0).round() as i32;
    let ey = (s_rc.y + 4.0).round() as i32;
    let ew = ((s_rc.w - 28.0 - right_pad).round() as i32).max(80);
    let eh = (s_rc.h - 8.0).round() as i32;
    (ex, ey, ew, eh)
}

/// Single-source-of-truth geometry for the left Sidebar (`220 DIP` wide).
pub struct SidebarLayout {
    pub icon: DipRect,
    pub brand_title: DipRect,
    pub status_pill: DipRect,
    pub list_viewport: DipRect,
    pub add_btn: DipRect,
    pub nav_divider_y: f32,
    pub update_badge: Option<DipRect>,
    pub nav_items: [DipRect; 3],
}

pub fn compute_sidebar_layout(canvas_h: f32, has_update_badge: bool) -> SidebarLayout {
    let nav2_y = canvas_h - 14.0 - SIDEBAR_NAV_H;
    let nav1_y = nav2_y - (SIDEBAR_NAV_H + SIDEBAR_NAV_GAP);
    let nav0_y = nav1_y - (SIDEBAR_NAV_H + SIDEBAR_NAV_GAP);

    let (update_badge, nav_top) = if has_update_badge {
        let upd_rc = DipRect::new(SIDEBAR_PAD_X, nav0_y - 42.0, SIDEBAR_INNER_W, 34.0);
        (Some(upd_rc), upd_rc.y - 8.0)
    } else {
        (None, nav0_y - 8.0)
    };

    let add_btn = DipRect::new(
        SIDEBAR_PAD_X,
        nav_top - SIDEBAR_ADD_BTN_H - 8.0,
        SIDEBAR_INNER_W,
        SIDEBAR_ADD_BTN_H,
    );
    let list_h = (add_btn.y - 8.0 - SIDEBAR_LIST_TOP).max(72.0);

    SidebarLayout {
        icon: DipRect::new(16.0, 16.0, 32.0, 32.0),
        brand_title: DipRect::new(58.0, 16.0, 146.0, 32.0),
        status_pill: DipRect::new(SIDEBAR_PAD_X, 56.0, SIDEBAR_INNER_W, 28.0),
        list_viewport: DipRect::new(SIDEBAR_PAD_X, SIDEBAR_LIST_TOP, SIDEBAR_INNER_W, list_h),
        add_btn,
        nav_divider_y: nav_top,
        update_badge,
        nav_items: [
            DipRect::new(SIDEBAR_PAD_X, nav0_y, SIDEBAR_INNER_W, SIDEBAR_NAV_H),
            DipRect::new(SIDEBAR_PAD_X, nav1_y, SIDEBAR_INNER_W, SIDEBAR_NAV_H),
            DipRect::new(SIDEBAR_PAD_X, nav2_y, SIDEBAR_INNER_W, SIDEBAR_NAV_H),
        ],
    }
}

/// Computes maximum vertical scroll offset in DIPs for the Sidebar Device Tiles list.
pub fn compute_sidebar_max_scroll(
    card_count: usize,
    canvas_h: f32,
    has_update_badge: bool,
) -> f32 {
    if card_count == 0 {
        return 0.0;
    }
    let lay = compute_sidebar_layout(canvas_h, has_update_badge);
    let total_h = (card_count as f32) * SIDEBAR_TILE_H
        + (card_count.saturating_sub(1) as f32) * SIDEBAR_TILE_GAP;
    (total_h - lay.list_viewport.h).max(0.0)
}

/// Geometry of the Hero Card `"PC ↔ Dispositivo"`.
struct HeroCardLayout {
    card: DipRect,
    divider_y: f32,
    left_cx: f32,
    right_cx: f32,
    line_y: f32,
    line_x0: f32,
    line_x1: f32,
    center_pill: DipRect,
    this_pc_name: DipRect,
    this_pc_sub: DipRect,
    target_name: DipRect,
    target_sub: DipRect,
    action_y: f32,
    action_h: f32,
}

fn compute_hero_card_layout(x: f32, y: f32, w: f32) -> HeroCardLayout {
    let card = DipRect::new(x, y, w, HERO_CARD_H);
    let divider_y = card.y + HERO_TOP_H;
    let left_cx = card.x + card.w * 0.21;
    let right_cx = card.x + card.w * 0.79;
    let line_y = card.y + 56.0;
    let line_x0 = left_cx + 60.0;
    let line_x1 = right_cx - 60.0;
    let pill_w = 116.0;
    let pill_h = 26.0;
    let mid_x = (line_x0 + line_x1) * 0.5;
    let name_w = (card.w * 0.36).clamp(150.0, 236.0);
    let action_h = 38.0;
    let action_y = divider_y + ((HERO_CARD_H - HERO_TOP_H) - action_h) * 0.5;

    HeroCardLayout {
        card,
        divider_y,
        left_cx,
        right_cx,
        line_y,
        line_x0,
        line_x1,
        center_pill: DipRect::new(mid_x - pill_w * 0.5, line_y - pill_h * 0.5, pill_w, pill_h),
        this_pc_name: DipRect::new(left_cx - name_w * 0.5, card.y + 100.0, name_w, 26.0),
        this_pc_sub: DipRect::new(left_cx - name_w * 0.5, card.y + 128.0, name_w, 18.0),
        target_name: DipRect::new(right_cx - name_w * 0.5, card.y + 100.0, name_w, 26.0),
        target_sub: DipRect::new(right_cx - name_w * 0.5, card.y + 128.0, name_w, 18.0),
        action_y,
        action_h,
    }
}

/// Geometry of the 3-row Quick Controls Card beneath the Hero Card.
struct QuickControlsLayout {
    card: DipRect,
    rows: [DipRect; 3],
    visibility_switch: DipRect,
    quality_track: DipRect,
    quality_pills: [DipRect; 3],
    tag_title: DipRect,
    tag_value: DipRect,
    btn_copy_tag: DipRect,
    btn_show_qr: DipRect,
}

fn compute_quick_controls_layout(x: f32, y: f32, w: f32) -> QuickControlsLayout {
    let card = DipRect::new(x, y, w, QUICK_CARD_H);
    let row0 = DipRect::new(x, y, w, QUICK_ROW_H);
    let row1 = DipRect::new(x, y + QUICK_ROW_H, w, QUICK_ROW_H);
    let row2 = DipRect::new(x, y + QUICK_ROW_H * 2.0, w, QUICK_ROW_H);

    // Row 0: 38 × 22 rounded switch
    let visibility_switch = DipRect::new(
        card.x + card.w - 18.0 - 38.0,
        row0.y + (QUICK_ROW_H - 22.0) * 0.5,
        38.0,
        22.0,
    );

    // Row 1: 3-way segmented control (`Fluido` / `Bilanciato` / `Nitido`)
    let track_w = (card.w * 0.42).clamp(246.0, 276.0);
    let quality_track = DipRect::new(
        card.x + card.w - 18.0 - track_w,
        row1.y + (QUICK_ROW_H - 30.0) * 0.5,
        track_w,
        30.0,
    );
    let segs = split_pill_rects(quality_track, &[1.0, 1.15, 1.0]);
    let quality_pills = [segs[0], segs[1], segs[2]];

    // Row 2: Tag + 2 compact pills (`Copia Tag`, `Mostra QR`)
    let btn_show_qr = DipRect::new(
        card.x + card.w - 18.0 - 96.0,
        row2.y + (QUICK_ROW_H - 28.0) * 0.5,
        96.0,
        28.0,
    );
    let btn_copy_tag = DipRect::new(
        btn_show_qr.x - 8.0 - 96.0,
        row2.y + (QUICK_ROW_H - 28.0) * 0.5,
        96.0,
        28.0,
    );
    let tag_title = DipRect::new(card.x + 18.0, row2.y, 92.0, QUICK_ROW_H);
    let tag_value = DipRect::new(
        card.x + 114.0,
        row2.y,
        (btn_copy_tag.x - (card.x + 124.0)).max(80.0),
        QUICK_ROW_H,
    );

    QuickControlsLayout {
        card,
        rows: [row0, row1, row2],
        visibility_switch,
        quality_track,
        quality_pills,
        tag_title,
        tag_value,
        btn_copy_tag,
        btn_show_qr,
    }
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
    let row_y = net_card_y + 34.0 + 10.0 * SETTINGS_NET_ROW_H;
    DipRect::new(vp_x + vp_w - 220.0, row_y + 11.0, 204.0, 32.0)
}

/// Parameters describing dynamic vertical sections inside the Home stage viewport.
#[derive(Debug, Clone, Copy, Default)]
pub struct HomeScrollMetrics {
    pub canvas_w: f32,
    pub canvas_h: f32,
    pub has_universal_cta: bool,
    pub pending_friend_count: usize,
    pub cloud_search_count: usize,
    pub cloud_search_loading: bool,
    pub has_tag_cta: bool,
}

/// Computes maximum vertical scroll offset in DIPs for the Home stage viewport.
pub fn compute_home_max_scroll(m: HomeScrollMetrics) -> f32 {
    let mut total_h = 0.0_f32;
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
    total_h += HERO_CARD_H + HERO_QUICK_GAP + QUICK_CARD_H;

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
    let viewport_h = home_stage_viewport(cw, ch).h.max(1.0);
    (total_h - viewport_h).max(0.0)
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

// Continuous Aether Glass background (`#151518`) & soft radial accents (`#0A84FF` / `#5E5CE6`)
const C_AETHER_BASE_OPAQUE: D2D1_COLOR_F = rgb(0x15, 0x15, 0x18);
const C_AETHER_BASE_GLASS: D2D1_COLOR_F = rgba(0x15, 0x15, 0x18, 0.94);
const C_GLOW_BLUE_INNER: D2D1_COLOR_F = rgba(0x0A, 0x84, 0xFF, 0.13);
const C_GLOW_BLUE_OUTER: D2D1_COLOR_F = rgba(0x0A, 0x84, 0xFF, 0.0);
const C_GLOW_INDIGO_INNER: D2D1_COLOR_F = rgba(0x5E, 0x5C, 0xE6, 0.09);
const C_GLOW_INDIGO_OUTER: D2D1_COLOR_F = rgba(0x5E, 0x5C, 0xE6, 0.0);

const C_HAIRLINE: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.07);
const C_ROW_DIVIDER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.06);

// Sidebar device tiles & nav surfaces
const C_TILE_REST: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.06);
const C_TILE_HOVER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.095);
const C_TILE_BORDER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.08);
const C_TILE_BORDER_HOVER: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.13);
const C_TILE_SELECTED: D2D1_COLOR_F = rgba(0x0A, 0x84, 0xFF, 0.20);
const C_TILE_SELECTED_BORDER: D2D1_COLOR_F = rgba(0x0A, 0x84, 0xFF, 0.50);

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
const C_ACCENT_PILL: D2D1_COLOR_F = rgb(0x6E, 0xB5, 0xFF);
const C_ACCENT_PILL_HOVER: D2D1_COLOR_F = rgb(0x88, 0xC4, 0xFF);
const C_ACCENT_PILL_PRESS: D2D1_COLOR_F = rgb(0x54, 0x9F, 0xF0);
const C_ACCENT_INK: D2D1_COLOR_F = rgb(0x10, 0x11, 0x14);
const C_ACCENT_BG: D2D1_COLOR_F = rgba(0x0A, 0x84, 0xFF, 0.14);
const C_ACCENT_BG_HOVER: D2D1_COLOR_F = rgba(0x0A, 0x84, 0xFF, 0.22);
const C_ACCENT_BORDER: D2D1_COLOR_F = rgba(0x0A, 0x84, 0xFF, 0.42);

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

// ── 60 FPS Micro-Animations (Strict Quiet-When-Idle + Connected P2P Pulse) ────────────────────

const ANIM_DUR_TOGGLE: Duration = Duration::from_millis(150);
const ANIM_DUR_HOVER: Duration = Duration::from_millis(150);
const ANIM_DUR_PRESS: Duration = Duration::from_millis(150);
const ANIM_DUR_MODAL: Duration = Duration::from_millis(150);
const ANIM_DUR_TOAST: Duration = Duration::from_millis(150);
const ANIM_DUR_SEARCH: Duration = Duration::from_millis(150);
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
    pub search_expand_t: f32,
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
            search_expand_t: 0.0,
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
    search_expand: AnimTrack,
    pulse_active: bool,
    last_pulse_tick: Option<Instant>,
    pub toggle_ready_t: f32,
    pub hover_t: f32,
    pub press_t: f32,
    pub modal_t: f32,
    pub toast_t: f32,
    pub search_expand_t: f32,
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
            search_expand: AnimTrack::settled(0.0, ANIM_DUR_SEARCH),
            pulse_active: false,
            last_pulse_tick: None,
            toggle_ready_t: ready,
            hover_t: 0.0,
            press_t: 0.0,
            modal_t: 1.0,
            toast_t: 1.0,
            search_expand_t: 0.0,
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

    pub fn set_search_expanded(&mut self, expanded: bool, now: Instant) -> bool {
        self.search_expand
            .set_target(if expanded { 1.0 } else { 0.0 }, now)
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
        self.search_expand.settle();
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
            || self.search_expand.is_active()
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
        active |= self.search_expand.step(now);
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
            search_expand_t: self.search_expand_t,
            pulse_phase: self.pulse_phase,
        }
    }

    fn sync_fields(&mut self) {
        self.toggle_ready_t = self.toggle_ready.value;
        self.hover_t = self.hover.value;
        self.press_t = self.press.value;
        self.modal_t = self.modal.value;
        self.toast_t = self.toast.value;
        self.search_expand_t = self.search_expand.value;
    }
}

// ── Public Data Models & Hit-Testing ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavView {
    Home,
    Share,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardHit {
    WindowMinimize,
    WindowMaximizeRestore,
    WindowClose,
    NavSelect(NavView),
    SelectDevice(usize),
    RenameThisPc,
    ToggleAcceptingConnections,
    CopyMyTag,
    OpenQrModal,
    QrCopyTag,
    QrCopyCode,
    QrCopyLink,
    ModalBackdropConsume,
    KickActiveClient,
    FocusSearch,
    ClearSearch,
    EmptyAddQr,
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
    CardWake(usize),
    CardRemove(usize),
    CheckOrApplyUpdate,
    InstallOrElevateService,
    ToggleAdvancedSettings,
    // Settings — General
    SettingLanguage(crate::i18n::UiLanguage),
    SettingAutoStartWindows(bool),
    SettingCloseToTray(bool),
    SettingHostAudio(bool),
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
    CycleKvmEdge,
    CycleKvmTarget,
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

/// Sidebar & Hero device view-model.
#[derive(Debug, Clone)]
pub struct DeviceCardVm {
    pub index: usize,
    pub title: String,
    pub icon: DeviceIconKind,
    pub online: bool,
    pub saved: bool,
    /// `true` ONLY when this saved device is currently Offline and has a stored LAN MAC for 1-tap WoL.
    pub can_wake: bool,
    /// Optional live RTT latency in milliseconds when known.
    pub latency_ms: Option<u32>,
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
    pub active_view: NavView,
    pub version_tag: String,
    pub device_name: String,
    pub accepting_connections: bool,
    pub active_client_name: Option<String>,
    pub active_session_rtt_ms: Option<u32>,
    pub selected_card_index: Option<usize>,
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
    pub sidebar_scroll_y: f32,
    pub grid_scroll_y: f32,
    pub home_feedback: String,
    pub home_feedback_is_err: bool,
    pub show_advanced_settings: bool,
    pub settings_scroll_y: f32,
    pub selected_quality: usize, // 0 = Fluido, 1 = Bilanciato, 2 = Nitido
    pub selected_codec: usize,   // 0 = H.264, 1 = HEVC, 2 = AV1
    pub settings: VeloxSettings,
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
    selected_quality: usize,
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
            title: tr("Qualità"),
            subtitle: tr("Profilo risoluzione e banda del viewer").to_owned(),
            options: vec![
                SettingOptionSpec {
                    label: tr("Fluido"),
                    weight: 1.0,
                    hit: DashboardHit::QualityProfile(0),
                    active: selected_quality == 0,
                },
                SettingOptionSpec {
                    label: tr("Bilanciato"),
                    weight: 1.2,
                    hit: DashboardHit::QualityProfile(1),
                    active: selected_quality == 1,
                },
                SettingOptionSpec {
                    label: tr("Nitido"),
                    weight: 1.0,
                    hit: DashboardHit::QualityProfile(2),
                    active: selected_quality == 2,
                },
            ],
        },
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

    /// Ensures the top pixel row has opaque alpha (`0xFF`) in Windows 10 non-backdrop mode,
    /// where `D2D1_ALPHA_MODE_IGNORE` leaves alpha `0x00` and DWM's `cyTopHeight = 1`
    /// shadow margin would otherwise composite a 1px white/transparent line at `y = 0`.
    unsafe fn make_top_row_opaque(&mut self) {
        if self.bits.is_null() || self.width <= 0 || self.height <= 0 {
            return;
        }
        let row_bytes = (self.width as usize).saturating_mul(4);
        let row0 = std::slice::from_raw_parts_mut(self.bits, row_bytes);
        for px in row0.as_chunks_mut::<4>().0 {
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

pub struct D2dUiRenderer {
    d2d_factory: ID2D1Factory,
    rt: ID2D1DCRenderTarget,
    dashed_stroke: Option<ID2D1StrokeStyle>,
    formats: TextFormats,
    dpi: u32,
    glass_backdrop: bool,
    buf: DibDoubleBuffer,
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
                buf: DibDoubleBuffer::new(),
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
                        self.rt = new_rt;
                        continue;
                    }
                }
                return None;
            }
            let mut hits = Vec::with_capacity(64);
            self.rt.BeginDraw();
            self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            if self.glass_backdrop {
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
                self.rt.Clear(Some(&C_AETHER_BASE_OPAQUE));
            }
            self.draw_dashboard_scene(vm, &mut hits);
            if self.rt.EndDraw(None, None).is_ok() {
                if !self.glass_backdrop {
                    self.buf.make_top_row_opaque();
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
            if self.glass_backdrop {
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
                self.rt.Clear(Some(&C_AETHER_BASE_OPAQUE));
            }
            self.draw_modal_scene(vm, &mut hits);
            if self.rt.EndDraw(None, None).is_ok() {
                if !self.glass_backdrop {
                    self.buf.make_top_row_opaque();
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
        let base = if self.glass_backdrop {
            C_AETHER_BASE_GLASS
        } else {
            C_AETHER_BASE_OPAQUE
        };
        if let Ok(bg) = solid(&self.rt, base) {
            self.rt.FillRectangle(&full.to_d2d(), &bg);
        }
        // Soft radial bloom top-left: #0A84FF alpha 0.13 -> 0.0
        self.fill_radial_glow(
            w * 0.14,
            h * 0.10,
            w * 0.52,
            h * 0.58,
            C_GLOW_BLUE_INNER,
            C_GLOW_BLUE_OUTER,
        );
        // Soft radial bloom bottom-right: #5E5CE6 alpha 0.09 -> 0.0
        self.fill_radial_glow(
            w * 0.88,
            h * 0.90,
            w * 0.50,
            h * 0.55,
            C_GLOW_INDIGO_INNER,
            C_GLOW_INDIGO_OUTER,
        );
    }

    // ── Main Dashboard Composition ────────────────────────────────────────────────────────────

    unsafe fn draw_dashboard_scene(
        &self,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let w = vm.canvas_w.max(DASHBOARD_MIN_W as f32);
        let h = vm.canvas_h.max(DASHBOARD_MIN_H as f32);

        // 1. Continuous Aether Glass canvas across entire window (ZERO seam between sidebar & stage)
        self.draw_aether_canvas(w, h);

        // 2. Left Sidebar (`220 DIP`) + hairline vertical divider (`rgba(255,255,255,0.07)`)
        self.draw_sidebar(vm, h, hits);

        // 3. Right Main Stage (`x: 220..w`, `28 DIP` padding)
        match vm.active_view {
            NavView::Home => self.draw_home_stage(vm, w, h, hits),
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

        // Minimize `—`
        let min_hov = vm.hovered == Some(DashboardHit::WindowMinimize);
        let min_prs = vm.pressed == Some(DashboardHit::WindowMinimize);
        if min_hov || min_prs {
            let bg = if min_prs {
                rgba(0xFF, 0xFF, 0xFF, 0.05)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.08)
            };
            if let Ok(b) = solid(&self.rt, bg) {
                self.rt.FillRectangle(&min_rc.to_d2d(), &b);
            }
        }
        let min_fg = if min_hov { C_WHITE } else { C_TEXT_SECONDARY };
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
            let bg = if max_prs {
                rgba(0xFF, 0xFF, 0xFF, 0.05)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.08)
            };
            if let Ok(b) = solid(&self.rt, bg) {
                self.rt.FillRectangle(&max_rc.to_d2d(), &b);
            }
        }
        let max_fg = if max_hov { C_WHITE } else { C_TEXT_SECONDARY };
        if let Ok(b) = solid(&self.rt, max_fg) {
            let cx = max_rc.x + max_rc.w * 0.5;
            let cy = max_rc.y + max_rc.h * 0.5;
            if vm.is_maximized {
                // Two overlapping restore squares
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
            C_TEXT_SECONDARY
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

    // ── Left Sidebar (`220 DIP`, shared canvas + hairline divider) ────────────────────────────

    unsafe fn draw_sidebar(
        &self,
        vm: &DashboardRenderVm,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let has_update = vm.header_update_label.is_some();
        let lay = compute_sidebar_layout(canvas_h, has_update);

        // Subtle vertical divider on the right edge (`x = 220`, `1px rgba(255,255,255,0.07)`)
        if let Ok(hb) = solid(rt, C_HAIRLINE) {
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

        // 1. Sidebar Header: `32×32` rounded Velox icon (`#0A84FF → #5E5CE6`) + `Velox` 18pt Bold
        self.fill_radial_glow(
            lay.icon.x + 16.0,
            lay.icon.y + 16.0,
            26.0,
            22.0,
            rgba(0x0A, 0x84, 0xFF, 0.24),
            rgba(0x0A, 0x84, 0xFF, 0.0),
        );
        if let Ok(grad) = linear_gradient(rt, lay.icon, C_BLUE_VIVID, C_INDIGO) {
            rt.FillRoundedRectangle(&lay.icon.rounded(9.0), &grad);
        }
        self.draw_top_rim(lay.icon, 9.0, 0.36);
        if let Ok(sheen) = solid(rt, rgba(0xFF, 0xFF, 0xFF, 0.20)) {
            rt.DrawRoundedRectangle(&lay.icon.rounded(9.0), &sheen, 0.9, None);
        }
        self.draw_velox_v_emblem_32(lay.icon.x, lay.icon.y);

        self.draw_text("Velox", &self.formats.brand, lay.brand_title, C_TEXT_PRIMARY);

        // Status pill beneath title: `● Pronto · Visibile` / `○ In pausa`
        let st_hov = vm.hovered == Some(DashboardHit::ToggleAcceptingConnections);
        let st_prs = vm.pressed == Some(DashboardHit::ToggleAcceptingConnections);
        let ready_t = vm.anim.toggle_ready_t.clamp(0.0, 1.0);
        let pill_bg = lerp_color(
            if st_prs {
                rgba(0xFF, 0xFF, 0xFF, 0.08)
            } else if st_hov {
                C_TILE_HOVER
            } else {
                C_TILE_REST
            },
            if st_prs {
                rgba(0x32, 0xD7, 0x4B, 0.16)
            } else if st_hov {
                rgba(0x32, 0xD7, 0x4B, 0.20)
            } else {
                C_GREEN_BG
            },
            ready_t,
        );
        let pill_border = lerp_color(
            if st_hov {
                C_TILE_BORDER_HOVER
            } else {
                C_TILE_BORDER
            },
            if st_hov {
                rgba(0x32, 0xD7, 0x4B, 0.55)
            } else {
                C_GREEN_BORDER
            },
            ready_t,
        );
        self.fill_and_stroke_rrect(lay.status_pill, 14.0, pill_bg, pill_border, 1.0);
        let dot_x = lay.status_pill.x + 15.0;
        let dot_y = lay.status_pill.y + lay.status_pill.h * 0.5;
        if ready_t > 0.35 {
            self.draw_glow_dot(dot_x, dot_y, 3.6, C_GREEN);
        } else if let Ok(b) = solid(rt, C_TEXT_MUTED) {
            rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: dot_x, y: dot_y },
                    radiusX: 3.4,
                    radiusY: 3.4,
                },
                &b,
                1.4,
                None,
            );
        }
        let status_label = if vm.accepting_connections {
            tr("Pronto · Visibile")
        } else {
            tr("In pausa")
        };
        let status_fg = lerp_color(C_TEXT_SECONDARY, C_GREEN_LIGHT, ready_t);
        self.draw_text(
            status_label,
            &self.formats.setting_label,
            DipRect::new(
                lay.status_pill.x + 27.0,
                lay.status_pill.y,
                lay.status_pill.w - 36.0,
                lay.status_pill.h,
            ),
            status_fg,
        );
        hits.push(HitRegion {
            rect: lay.status_pill,
            hit: DashboardHit::ToggleAcceptingConnections,
        });

        // 2. Scrollable Device Tiles List (`y: 96..add_btn - 8`)
        let list_vp = lay.list_viewport;
        if vm.cards.is_empty() {
            let empty_rc = DipRect::new(list_vp.x, list_vp.y + 8.0, list_vp.w, 56.0);
            self.fill_and_stroke_rrect(
                empty_rc,
                16.0,
                rgba(0xFF, 0xFF, 0xFF, 0.03),
                rgba(0xFF, 0xFF, 0xFF, 0.06),
                1.0,
            );
            self.draw_text(
                tr("Nessun dispositivo"),
                &self.formats.small_center,
                empty_rc,
                C_TEXT_MUTED,
            );
        } else {
            rt.PushAxisAlignedClip(&list_vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let mut ty = list_vp.y - vm.sidebar_scroll_y;
            for card in &vm.cards {
                let tile_rc = DipRect::new(list_vp.x, ty, SIDEBAR_INNER_W, SIDEBAR_TILE_H);
                if tile_rc.y + tile_rc.h >= list_vp.y - 2.0
                    && tile_rc.y <= list_vp.y + list_vp.h + 2.0
                {
                    self.draw_sidebar_device_tile(tile_rc, card, vm, list_vp, hits);
                }
                ty += SIDEBAR_TILE_H + SIDEBAR_TILE_GAP;
            }
            rt.PopAxisAlignedClip();

            let max_scroll = compute_sidebar_max_scroll(vm.cards.len(), canvas_h, has_update);
            if max_scroll > 0.5 {
                let sb_track = DipRect::new(
                    SIDEBAR_W - 6.0,
                    list_vp.y + 4.0,
                    3.0,
                    list_vp.h - 8.0,
                );
                let ratio = (list_vp.h / (list_vp.h + max_scroll)).clamp(0.18, 0.85);
                let thumb_h = (sb_track.h * ratio).max(20.0);
                let frac = (vm.sidebar_scroll_y / max_scroll).clamp(0.0, 1.0);
                self.fill_rrect(
                    DipRect::new(
                        sb_track.x,
                        sb_track.y + (sb_track.h - thumb_h) * frac,
                        sb_track.w,
                        thumb_h,
                    ),
                    1.5,
                    rgba(0xFF, 0xFF, 0xFF, 0.22),
                );
            }
        }

        // 3. Compact Glass Button `+ Aggiungi dispositivo` (`radius: 14px`, `h: 36 DIP`)
        let add_hov = vm.hovered == Some(DashboardHit::EmptyFindFriend);
        let add_prs = vm.pressed == Some(DashboardHit::EmptyFindFriend);
        self.fill_and_stroke_rrect(
            lay.add_btn,
            14.0,
            if add_prs {
                rgba(0xFF, 0xFF, 0xFF, 0.11)
            } else if add_hov {
                C_TILE_HOVER
            } else {
                C_TILE_REST
            },
            if add_hov {
                C_TILE_BORDER_HOVER
            } else {
                C_TILE_BORDER
            },
            1.0,
        );
        self.draw_top_rim(lay.add_btn, 14.0, if add_hov { 0.16 } else { 0.09 });
        self.draw_text(
            tr("+ Aggiungi dispositivo"),
            &self.formats.body_center_bold,
            lay.add_btn,
            if add_hov { C_TEXT_PRIMARY } else { C_ACCENT_PILL },
        );
        hits.push(HitRegion {
            rect: lay.add_btn,
            hit: DashboardHit::EmptyFindFriend,
        });

        // Horizontal hairline separating device list from bottom navigation
        if let Ok(hb) = solid(rt, C_HAIRLINE) {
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

        // 4. Optional Compact Update Badge above Nav
        if let (Some(upd_rc), Some(ref upd_label)) = (lay.update_badge, &vm.header_update_label) {
            if vm.header_update_clickable {
                let hov = vm.hovered == Some(DashboardHit::CheckOrApplyUpdate);
                let prs = vm.pressed == Some(DashboardHit::CheckOrApplyUpdate);
                self.draw_accent_pill_button(upd_rc, upd_label, hov, prs, 12.0);
                hits.push(HitRegion {
                    rect: upd_rc,
                    hit: DashboardHit::CheckOrApplyUpdate,
                });
            } else {
                self.fill_and_stroke_rrect(upd_rc, 12.0, C_ACCENT_BG, C_ACCENT_BORDER, 1.0);
                self.draw_text(upd_label, &self.formats.pill_small, upd_rc, C_ACCENT_PILL);
            }
        }

        // 5. Bottom Navigation Items (`Panoramica`, `Condividi / QR`, `Impostazioni`)
        for (spec, nav_rc) in SIDEBAR_NAV_ITEMS.iter().zip(lay.nav_items.iter()) {
            let hit = DashboardHit::NavSelect(spec.view);
            let active = vm.active_view == spec.view;
            let hov = vm.hovered == Some(hit);
            let prs = vm.pressed == Some(hit);

            if active {
                self.fill_and_stroke_rrect(
                    *nav_rc,
                    14.0,
                    rgba(0xFF, 0xFF, 0xFF, 0.10),
                    rgba(0xFF, 0xFF, 0xFF, 0.12),
                    1.0,
                );
                self.draw_top_rim(*nav_rc, 14.0, 0.14);
            } else if hov || prs {
                self.fill_rrect(
                    *nav_rc,
                    14.0,
                    if prs {
                        rgba(0xFF, 0xFF, 0xFF, 0.08)
                    } else {
                        rgba(0xFF, 0xFF, 0xFF, 0.055)
                    },
                );
            }

            let icon_color = if active {
                C_ACCENT_PILL
            } else if hov {
                C_TEXT_PRIMARY
            } else {
                C_TEXT_MUTED
            };
            let icon_cx = nav_rc.x + 20.0;
            let icon_cy = nav_rc.y + nav_rc.h * 0.5;
            match spec.view {
                NavView::Home => self.draw_icon_overview(icon_cx, icon_cy, icon_color),
                NavView::Share => self.draw_icon_qr(icon_cx - 7.5, icon_cy - 7.5, icon_color),
                NavView::Settings => self.draw_icon_gear(icon_cx, icon_cy, icon_color),
            }

            let text_color = if active || hov {
                C_TEXT_PRIMARY
            } else {
                rgba(0xC7, 0xC7, 0xCC, 1.0)
            };
            self.draw_text(
                tr(spec.label_it),
                &self.formats.nav_item,
                DipRect::new(nav_rc.x + 38.0, nav_rc.y, nav_rc.w - 46.0, nav_rc.h),
                text_color,
            );

            hits.push(HitRegion {
                rect: *nav_rc,
                hit,
            });
        }
    }

    unsafe fn draw_sidebar_device_tile(
        &self,
        rc: DipRect,
        card: &DeviceCardVm,
        vm: &DashboardRenderVm,
        clip_bounds: DipRect,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let hit = DashboardHit::SelectDevice(card.index);
        let selected = vm.selected_card_index == Some(card.index);
        let hov = vm.hovered == Some(hit);

        let (fill, border, border_w) = if selected {
            (C_TILE_SELECTED, C_TILE_SELECTED_BORDER, 1.15)
        } else if hov {
            (C_TILE_HOVER, C_TILE_BORDER_HOVER, 1.0)
        } else {
            (C_TILE_REST, C_TILE_BORDER, 1.0)
        };
        self.fill_and_stroke_rrect(rc, 18.0, fill, border, border_w);
        if selected {
            self.draw_top_rim(rc, 18.0, 0.14);
        }

        // Left: Mini vector device silhouette (`36×28` PC monitor or `22×36` smartphone)
        let sil_cx = rc.x + 30.0;
        let sil_cy = rc.y + rc.h * 0.5;
        let is_connected_peer = vm
            .active_client_name
            .as_deref()
            .is_some_and(|active| peer_name_matches_active(active, &card.title));
        let lit = card.online || is_connected_peer;
        match card.icon {
            DeviceIconKind::WindowsPc => self.draw_mini_pc_silhouette(sil_cx, sil_cy, lit),
            DeviceIconKind::AndroidPhone => self.draw_mini_phone_silhouette(sil_cx, sil_cy, lit),
        }

        // Right: Device Name (`13.5pt SemiBold`) + status / latency
        self.draw_text(
            &card.title,
            &self.formats.tile_name,
            DipRect::new(rc.x + 58.0, rc.y + 12.0, rc.w - 68.0, 22.0),
            C_TEXT_PRIMARY,
        );

        let latency = card
            .latency_ms
            .or(if is_connected_peer { vm.active_session_rtt_ms } else { None });
        let (status_txt, status_col) = if lit {
            if let Some(ms) = latency {
                (format!("Online · {ms} ms"), C_GREEN)
            } else {
                ("Online".to_owned(), C_GREEN)
            }
        } else {
            ("Offline".to_owned(), C_TEXT_MUTED)
        };
        self.draw_text(
            &status_txt,
            &self.formats.small,
            DipRect::new(rc.x + 58.0, rc.y + 35.0, rc.w - 68.0, 18.0),
            status_col,
        );

        if let Some(clipped) = intersect_rects(rc, clip_bounds) {
            hits.push(HitRegion { rect: clipped, hit });
        }
    }

    // ── Main Stage: `NavView::Home` (`Panoramica`) ────────────────────────────────────────────

    unsafe fn draw_home_stage(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let (sx, sw) = stage_content_bounds(canvas_w);

        // 1. Stage Header (`y: 44..108`): Title `Panoramica` + human summary on left;
        //    Compact Search Pill `Ctrl+K` + circular `↻` on right.
        let expand_t = vm.anim.search_expand_t.clamp(0.0, 1.0);
        let search_rc = search_box_rect(canvas_w, expand_t);
        let title_max_w = (search_rc.x - sx - 16.0).max(160.0);

        self.draw_text(
            tr("Panoramica"),
            &self.formats.stage_title,
            DipRect::new(sx, STAGE_HEADER_TOP, title_max_w, 34.0),
            C_TEXT_PRIMARY,
        );

        let online_count = vm.cards.iter().filter(|c| c.online).count();
        let subtitle = if online_count == 0 {
            pick(
                format!("Nessun dispositivo online · Questo PC: {}", vm.device_name),
                format!("No devices online · This PC: {}", vm.device_name),
            )
        } else if online_count == 1 {
            pick(
                format!("1 dispositivo pronto · Questo PC: {}", vm.device_name),
                format!("1 device ready · This PC: {}", vm.device_name),
            )
        } else {
            pick(
                format!(
                    "{online_count} dispositivi pronti · Questo PC: {}",
                    vm.device_name
                ),
                format!("{online_count} devices ready · This PC: {}", vm.device_name),
            )
        };
        self.draw_text(
            &subtitle,
            &self.formats.small,
            DipRect::new(sx, STAGE_HEADER_TOP + 36.0, title_max_w, 20.0),
            C_TEXT_SECONDARY,
        );

        // Compact Search Pill `Ctrl+K` (`230 -> 300 DIP`, `h: 36 DIP`, `radius: 18px`)
        let has_opaque_edit = vm.search_focused || !vm.search_query.is_empty();
        self.draw_search_pill(search_rc, vm.search_focused, has_opaque_edit);
        self.draw_icon_search(
            search_rc.x + 17.0,
            search_rc.y + search_rc.h * 0.5,
            if vm.search_focused {
                C_ACCENT_PILL
            } else {
                C_TEXT_SECONDARY
            },
        );
        if vm.search_query.is_empty() && !vm.search_focused {
            self.draw_text(
                tr("Cerca o Nome#12345..."),
                &self.formats.small,
                DipRect::new(
                    search_rc.x + 32.0,
                    search_rc.y,
                    search_rc.w - 86.0,
                    search_rc.h,
                ),
                C_TEXT_MUTED,
            );
            let keycap = DipRect::new(search_rc.x + search_rc.w - 50.0, search_rc.y + 7.0, 42.0, 22.0);
            self.fill_and_stroke_rrect(
                keycap,
                6.0,
                rgba(0xFF, 0xFF, 0xFF, 0.07),
                rgba(0xFF, 0xFF, 0xFF, 0.10),
                0.9,
            );
            self.draw_text("Ctrl+K", &self.formats.micro_center, keycap, C_TEXT_SECONDARY);
        }
        hits.push(HitRegion {
            rect: search_rc,
            hit: DashboardHit::FocusSearch,
        });

        if !vm.search_query.is_empty() {
            let clr_rc = search_clear_rect(canvas_w, expand_t);
            let clr_hov = vm.hovered == Some(DashboardHit::ClearSearch);
            self.fill_rrect(
                clr_rc,
                12.0,
                if clr_hov {
                    rgba(0xFF, 0xFF, 0xFF, 0.14)
                } else {
                    rgba(0xFF, 0xFF, 0xFF, 0.06)
                },
            );
            self.draw_icon_close(
                clr_rc.x + clr_rc.w * 0.5,
                clr_rc.y + clr_rc.h * 0.5,
                if clr_hov {
                    C_TEXT_PRIMARY
                } else {
                    C_TEXT_SECONDARY
                },
            );
            hits.push(HitRegion {
                rect: clr_rc,
                hit: DashboardHit::ClearSearch,
            });
        }

        // Discrete circular Refresh (`↻`, `36 × 36`)
        let ref_rc = search_refresh_rect(canvas_w);
        let ref_hov = vm.hovered == Some(DashboardHit::RefreshPeers);
        let ref_prs = vm.pressed == Some(DashboardHit::RefreshPeers);
        self.fill_and_stroke_rrect(
            ref_rc,
            18.0,
            if ref_prs {
                rgba(0xFF, 0xFF, 0xFF, 0.12)
            } else if ref_hov {
                C_TILE_HOVER
            } else {
                C_TILE_REST
            },
            if ref_hov {
                C_TILE_BORDER_HOVER
            } else {
                C_TILE_BORDER
            },
            1.0,
        );
        self.draw_icon_refresh(
            ref_rc.x + ref_rc.w * 0.5,
            ref_rc.y + ref_rc.h * 0.5,
            if ref_hov {
                C_ACCENT_PILL
            } else {
                C_TEXT_SECONDARY
            },
        );
        hits.push(HitRegion {
            rect: ref_rc,
            hit: DashboardHit::RefreshPeers,
        });

        // 2. Scrollable Home Stage Viewport (`y: 112..canvas_h - 30`)
        let vp = home_stage_viewport(canvas_w, canvas_h);
        let has_universal = vm.universal_connect_cta.is_some();
        let has_pending = !vm.pending_cloud_friends.is_empty();
        let has_cloud_results = !vm.cloud_search_results.is_empty();
        let has_tag_cta = vm.search_tag_cta.is_some();

        let view_slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;
        rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let mut cursor_y = vp.y - vm.grid_scroll_y + view_slide_y;

        // 2a. Universal Link / 8-Char Access Code Banner (preserved 100%)
        if let Some(ref cta) = vm.universal_connect_cta {
            let banner_rc = DipRect::new(vp.x, cursor_y, vp.w, TAG_CTA_BANNER_H);
            if banner_rc.y + banner_rc.h >= vp.y - 2.0 && banner_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_universal_connect_banner(banner_rc, cta, vm, hits, vp);
            }
            cursor_y += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
        }

        // 2b. Persistent Incoming Friend Requests (preserved 100%)
        if has_pending {
            let hdr_rc = DipRect::new(vp.x + 2.0, cursor_y, vp.w - 4.0, SECTION_HEADER_H);
            if hdr_rc.y + hdr_rc.h >= vp.y - 2.0 && hdr_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_glow_dot(hdr_rc.x + 6.0, hdr_rc.y + 10.0, 3.8, C_AMBER_WARM);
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
                    C_AMBER,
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

        // 2c. Worldwide Search Results (`Trovati nel mondo`, preserved 100%)
        if has_cloud_results {
            let hdr_rc = DipRect::new(vp.x + 2.0, cursor_y, vp.w - 4.0, SECTION_HEADER_H);
            if hdr_rc.y + hdr_rc.h >= vp.y - 2.0 && hdr_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_text(
                    tr("TROVATI NEL MONDO"),
                    &self.formats.section,
                    hdr_rc,
                    C_ACCENT_PILL,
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
                    C_ACCENT_PILL,
                );
            }
            cursor_y += SECTION_HEADER_H;
            let load_rc = DipRect::new(vp.x, cursor_y, vp.w, 40.0);
            if load_rc.y + load_rc.h >= vp.y - 2.0 && load_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_stage_glass_card(load_rc, 14.0, false);
                self.draw_text(
                    tr("Ricerca nella directory globale in corso..."),
                    &self.formats.small_center,
                    load_rc,
                    C_TEXT_SECONDARY,
                );
            }
            cursor_y += 40.0 + TAG_CTA_BANNER_GAP;
        }

        // 2d. Direct Tag Search CTA Banner (preserved 100%)
        if let Some(ref target_tag) = vm.search_tag_cta {
            let banner_rc = DipRect::new(vp.x, cursor_y, vp.w, TAG_CTA_BANNER_H);
            if banner_rc.y + banner_rc.h >= vp.y - 2.0 && banner_rc.y <= vp.y + vp.h + 2.0 {
                self.draw_search_tag_cta_banner(banner_rc, target_tag, vm, hits, vp);
            }
            cursor_y += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
        }

        // 2e. Hero Card `"PC ↔ Dispositivo"` (`radius: 20px`, `h: 238 DIP`)
        let hero_lay = compute_hero_card_layout(vp.x, cursor_y, vp.w);
        if hero_lay.card.y + hero_lay.card.h >= vp.y - 2.0
            && hero_lay.card.y <= vp.y + vp.h + 2.0
        {
            self.draw_hero_card(&hero_lay, vm, vp, hits);
        }
        cursor_y += HERO_CARD_H + HERO_QUICK_GAP;

        // 2f. Quick Controls Card (3 rows × `46 DIP`, `radius: 20px`)
        let quick_lay = compute_quick_controls_layout(vp.x, cursor_y, vp.w);
        if quick_lay.card.y + quick_lay.card.h >= vp.y - 2.0
            && quick_lay.card.y <= vp.y + vp.h + 2.0
        {
            self.draw_quick_controls_card(&quick_lay, vm, vp, hits);
        }

        rt.PopAxisAlignedClip();

        let max_scroll = compute_home_max_scroll(HomeScrollMetrics {
            canvas_w,
            canvas_h,
            has_universal_cta: has_universal,
            pending_friend_count: vm.pending_cloud_friends.len(),
            cloud_search_count: vm.cloud_search_results.len(),
            cloud_search_loading: vm.cloud_search_loading,
            has_tag_cta,
        });
        self.draw_scrollbar(vp, vm.grid_scroll_y, max_scroll);

        // 3. Subtle Animated Feedback Toast at bottom of stage
        if !vm.home_feedback.is_empty() {
            let tt = vm.anim.toast_t.clamp(0.0, 1.0);
            let slide_y = (1.0 - tt) * 5.0;
            let base_c = if vm.home_feedback_is_err {
                C_RED_SOFT_TEXT
            } else {
                C_ACCENT_PILL
            };
            let toast_c = D2D1_COLOR_F {
                a: base_c.a * tt.clamp(0.08, 1.0),
                ..base_c
            };
            self.draw_text(
                &vm.home_feedback,
                &self.formats.small,
                DipRect::new(sx, canvas_h - 26.0 + slide_y, sw, 20.0),
                toast_c,
            );
        }
    }

    // ── Hero Card `"PC ↔ Dispositivo"` ────────────────────────────────────────────────────────

    unsafe fn draw_hero_card(
        &self,
        lay: &HeroCardLayout,
        vm: &DashboardRenderVm,
        clip_bounds: DipRect,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        self.draw_stage_glass_card(lay.card, 20.0, false);

        // Inner horizontal divider between diagram zone (`164 DIP`) and action bar (`74 DIP`)
        if let Ok(db) = solid(rt, C_HAIRLINE) {
            rt.DrawLine(
                D2D_POINT_2F {
                    x: lay.card.x + 18.0,
                    y: lay.divider_y,
                },
                D2D_POINT_2F {
                    x: lay.card.x + lay.card.w - 18.0,
                    y: lay.divider_y,
                },
                &db,
                1.0,
                None,
            );
        }

        let selected_card = vm
            .selected_card_index
            .and_then(|idx| vm.cards.iter().find(|c| c.index == idx))
            .or_else(|| vm.cards.first());
        let is_connected = vm.active_client_name.is_some();

        // ── Left Side: Large Vector Silhouette of THIS PC (`94×64`) ───────────────────────────
        self.draw_hero_pc_silhouette(lay.left_cx, lay.line_y, vm.accepting_connections, false);

        // Clickable PC name with subtle edit pencil (`DashboardHit::RenameThisPc`)
        let ren_hov = vm.hovered == Some(DashboardHit::RenameThisPc);
        let ren_prs = vm.pressed == Some(DashboardHit::RenameThisPc);
        let approx_w = (vm.device_name.chars().count() as f32 * 8.4 + 34.0)
            .clamp(92.0, lay.this_pc_name.w);
        let ren_rc = DipRect::new(
            lay.left_cx - approx_w * 0.5,
            lay.this_pc_name.y,
            approx_w,
            lay.this_pc_name.h,
        );
        if ren_hov || ren_prs {
            self.fill_and_stroke_rrect(
                ren_rc,
                8.0,
                if ren_prs {
                    rgba(0xFF, 0xFF, 0xFF, 0.11)
                } else {
                    rgba(0xFF, 0xFF, 0xFF, 0.07)
                },
                rgba(0xFF, 0xFF, 0xFF, 0.12),
                1.0,
            );
        }
        self.draw_text(
            &vm.device_name,
            &self.formats.hero_device_name,
            DipRect::new(ren_rc.x + 8.0, ren_rc.y, ren_rc.w - 28.0, ren_rc.h),
            C_TEXT_PRIMARY,
        );
        self.draw_icon_pencil(
            ren_rc.x + ren_rc.w - 12.0,
            ren_rc.y + ren_rc.h * 0.5,
            if ren_hov {
                C_ACCENT_PILL
            } else {
                rgba(0x98, 0x98, 0x9D, 0.55)
            },
        );
        if let Some(clipped) = intersect_rects(ren_rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::RenameThisPc,
            });
        }
        self.draw_text(
            tr("Questo PC"),
            &self.formats.small_center,
            lay.this_pc_sub,
            C_TEXT_SECONDARY,
        );

        // ── Right Side: Large Vector Silhouette of Selected / Active Device ───────────────────
        if let Some(card) = selected_card {
            let matches_active = vm
                .active_client_name
                .as_deref()
                .is_some_and(|active| peer_name_matches_active(active, &card.title));
            let right_online = card.online || matches_active;
            match card.icon {
                DeviceIconKind::WindowsPc => {
                    self.draw_hero_pc_silhouette(lay.right_cx, lay.line_y, right_online, true);
                }
                DeviceIconKind::AndroidPhone => {
                    self.draw_hero_phone_silhouette(lay.right_cx, lay.line_y - 2.0, right_online);
                }
            }
            self.draw_text(
                &card.title,
                &self.formats.hero_device_name,
                lay.target_name,
                C_TEXT_PRIMARY,
            );
            let sub_y = lay.target_sub.y + lay.target_sub.h * 0.5;
            if right_online {
                self.draw_glow_dot(lay.right_cx - 21.0, sub_y, 3.4, C_GREEN);
                self.draw_text(
                    "Online",
                    &self.formats.small,
                    DipRect::new(lay.right_cx - 12.0, lay.target_sub.y, 64.0, lay.target_sub.h),
                    C_GREEN,
                );
            } else {
                if let Ok(b) = solid(rt, C_TEXT_MUTED) {
                    rt.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: lay.right_cx - 21.0,
                                y: sub_y,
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
                    DipRect::new(lay.right_cx - 12.0, lay.target_sub.y, 64.0, lay.target_sub.h),
                    C_TEXT_SECONDARY,
                );
            }
        } else if let Some(ref active_name) = vm.active_client_name {
            self.draw_hero_pc_silhouette(lay.right_cx, lay.line_y, true, true);
            self.draw_text(
                active_name,
                &self.formats.hero_device_name,
                lay.target_name,
                C_TEXT_PRIMARY,
            );
            let sub_y = lay.target_sub.y + lay.target_sub.h * 0.5;
            self.draw_glow_dot(lay.right_cx - 21.0, sub_y, 3.4, C_GREEN);
            self.draw_text(
                "Online",
                &self.formats.small,
                DipRect::new(lay.right_cx - 12.0, lay.target_sub.y, 64.0, lay.target_sub.h),
                C_GREEN,
            );
        } else {
            // Empty state: dashed monitor silhouette
            self.draw_hero_empty_silhouette(lay.right_cx, lay.line_y);
            self.draw_text(
                tr("Nessun dispositivo selezionato"),
                &self.formats.title_center,
                lay.target_name,
                C_TEXT_SECONDARY,
            );
            self.draw_text(
                tr("Aggiungi con QR o cerca un amico"),
                &self.formats.small_center,
                lay.target_sub,
                C_TEXT_MUTED,
            );
        }

        // ── Center: Connection Line (`PC ↔ Dispositivo`) + Animated Pulse when Connected ──────
        if lay.line_x1 > lay.line_x0 + 20.0 {
            if is_connected {
                // Soft ambient glow behind the solid P2P line
                self.fill_radial_glow(
                    (lay.line_x0 + lay.line_x1) * 0.5,
                    lay.line_y,
                    (lay.line_x1 - lay.line_x0) * 0.5,
                    18.0,
                    rgba(0x32, 0xD7, 0x4B, 0.14),
                    rgba(0x0A, 0x84, 0xFF, 0.0),
                );
                // Solid `#32D74B → #0A84FF` gradient line (`2.5 DIP`)
                let line_rc = DipRect::new(
                    lay.line_x0,
                    lay.line_y - 1.25,
                    lay.line_x1 - lay.line_x0,
                    2.5,
                );
                if let Ok(grad) = horizontal_gradient(rt, line_rc, C_GREEN, C_BLUE_VIVID) {
                    rt.DrawLine(
                        D2D_POINT_2F {
                            x: lay.line_x0,
                            y: lay.line_y,
                        },
                        D2D_POINT_2F {
                            x: lay.line_x1,
                            y: lay.line_y,
                        },
                        &grad,
                        2.5,
                        None,
                    );
                }
                // Traveling luminous pulse along the connection line (`pulse_phase` 0.0..1.0)
                let pulse_x = lerp_f32(lay.line_x0 + 6.0, lay.line_x1 - 6.0, vm.anim.pulse_phase);
                self.fill_radial_glow(
                    pulse_x,
                    lay.line_y,
                    26.0,
                    8.0,
                    rgba(0xFF, 0xFF, 0xFF, 0.65),
                    rgba(0x0A, 0x84, 0xFF, 0.0),
                );
                if let Ok(orb) = solid(rt, C_WHITE) {
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F {
                                x: pulse_x,
                                y: lay.line_y,
                            },
                            radiusX: 3.5,
                            radiusY: 3.5,
                        },
                        &orb,
                    );
                }

                // Centered luminous pill badge (`P2P · X ms` or `P2P · Attivo`)
                self.fill_and_stroke_rrect(
                    lay.center_pill,
                    13.0,
                    rgba(0x12, 0x24, 0x20, 0.94),
                    rgba(0x32, 0xD7, 0x4B, 0.55),
                    1.1,
                );
                let p2p_label = match vm.active_session_rtt_ms {
                    Some(ms) => format!("P2P · {ms} ms"),
                    None => tr("P2P · Attivo").to_owned(),
                };
                self.draw_text(
                    &p2p_label,
                    &self.formats.pill_small,
                    lay.center_pill,
                    C_GREEN_LIGHT,
                );
            } else {
                // Idle dashed horizontal line (`rgba(255,255,255,0.20)`)
                if let Ok(db) = solid(rt, rgba(0xFF, 0xFF, 0xFF, 0.20)) {
                    let p0 = D2D_POINT_2F {
                        x: lay.line_x0,
                        y: lay.line_y,
                    };
                    let p1 = D2D_POINT_2F {
                        x: lay.line_x1,
                        y: lay.line_y,
                    };
                    if let Some(ref dash) = self.dashed_stroke {
                        rt.DrawLine(p0, p1, &db, 1.5, dash);
                    } else {
                        rt.DrawLine(p0, p1, &db, 1.5, None);
                    }
                }
                // Neutral glass pill badge (`Pronto` / `Offline` / `In pausa`)
                self.fill_and_stroke_rrect(
                    lay.center_pill,
                    13.0,
                    rgb(0x1D, 0x1E, 0x24),
                    rgba(0xFF, 0xFF, 0xFF, 0.10),
                    1.0,
                );
                let idle_label = if !vm.accepting_connections {
                    tr("In pausa")
                } else if selected_card.is_some_and(|c| !c.online) {
                    "Offline"
                } else {
                    tr("Pronto")
                };
                self.draw_text(
                    idle_label,
                    &self.formats.pill_small,
                    lay.center_pill,
                    C_TEXT_SECONDARY,
                );
            }
        }

        // ── Bottom Zone: Pill Action Bar (`h: 38 DIP`, `radius: 19px`) ────────────────────────
        let mut ax = lay.card.x + 20.0;
        let ay = lay.action_y;
        let ah = lay.action_h;

        if is_connected {
            // Prominent red `#FF453A` Disconnetti pill
            let disc_rc = DipRect::new(ax, ay, 140.0, ah);
            let hov = vm.hovered == Some(DashboardHit::KickActiveClient);
            let prs = vm.pressed == Some(DashboardHit::KickActiveClient);
            let bg = if prs {
                C_RED_DISCONNECT_PRESS
            } else if hov {
                C_RED_DISCONNECT_HOVER
            } else {
                C_RED_DISCONNECT
            };
            self.fill_rrect(disc_rc, 19.0, bg);
            self.draw_top_rim(disc_rc, 19.0, 0.24);
            self.draw_text(
                tr("Disconnetti"),
                &self.formats.body_center_bold,
                disc_rc,
                C_WHITE,
            );
            if let Some(clipped) = intersect_rects(disc_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::KickActiveClient,
                });
            }
            ax += disc_rc.w + 10.0;

            // If user selected another device while connected, still expose Connect/WoL/Remove
            if let Some(card) = selected_card {
                let selected_matches_active = vm
                    .active_client_name
                    .as_deref()
                    .is_some_and(|active| peer_name_matches_active(active, &card.title));
                if !selected_matches_active {
                    let conn_rc = DipRect::new(ax, ay, 132.0, ah);
                    self.draw_accent_pill_button(
                        conn_rc,
                        tr("Connetti"),
                        vm.hovered == Some(DashboardHit::CardConnect(card.index)),
                        vm.pressed == Some(DashboardHit::CardConnect(card.index)),
                        19.0,
                    );
                    if let Some(clipped) = intersect_rects(conn_rc, clip_bounds) {
                        hits.push(HitRegion {
                            rect: clipped,
                            hit: DashboardHit::CardConnect(card.index),
                        });
                    }
                    ax += conn_rc.w + 10.0;

                    if !card.online && card.can_wake {
                        let wake_rc = DipRect::new(ax, ay, 142.0, ah);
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
                    }
                }
                if card.saved {
                    let rem_rc = DipRect::new(lay.card.x + lay.card.w - 20.0 - 102.0, ay, 102.0, ah);
                    self.draw_remove_pill_button(
                        rem_rc,
                        vm.hovered == Some(DashboardHit::CardRemove(card.index)),
                        vm.pressed == Some(DashboardHit::CardRemove(card.index)),
                    );
                    if let Some(clipped) = intersect_rects(rem_rc, clip_bounds) {
                        hits.push(HitRegion {
                            rect: clipped,
                            hit: DashboardHit::CardRemove(card.index),
                        });
                    }
                }
            }
        } else if let Some(card) = selected_card {
            // Primary `#6EB5FF` pill `Connetti` (always available, even for offline Tailscale/WAN)
            let conn_rc = DipRect::new(ax, ay, 136.0, ah);
            self.draw_accent_pill_button(
                conn_rc,
                tr("Connetti"),
                vm.hovered == Some(DashboardHit::CardConnect(card.index)),
                vm.pressed == Some(DashboardHit::CardConnect(card.index)),
                19.0,
            );
            if let Some(clipped) = intersect_rects(conn_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CardConnect(card.index),
                });
            }
            ax += conn_rc.w + 10.0;

            // Optional `Accendi (WoL)` amber pill when offline & has MAC
            if !card.online && card.can_wake {
                let wake_rc = DipRect::new(ax, ay, 146.0, ah);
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
            }

            // Right-aligned discrete `Rimuovi` pill for saved devices
            if card.saved {
                let rem_rc = DipRect::new(lay.card.x + lay.card.w - 20.0 - 104.0, ay, 104.0, ah);
                self.draw_remove_pill_button(
                    rem_rc,
                    vm.hovered == Some(DashboardHit::CardRemove(card.index)),
                    vm.pressed == Some(DashboardHit::CardRemove(card.index)),
                );
                if let Some(clipped) = intersect_rects(rem_rc, clip_bounds) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::CardRemove(card.index),
                    });
                }
            }
        } else {
            // 0 devices — Guided Empty State directly inside Hero Card Action Bar
            let qr_rc = DipRect::new(ax, ay, 178.0, ah);
            self.draw_accent_pill_button(
                qr_rc,
                tr("+ Aggiungi con QR"),
                vm.hovered == Some(DashboardHit::EmptyAddQr),
                vm.pressed == Some(DashboardHit::EmptyAddQr),
                19.0,
            );
            if let Some(clipped) = intersect_rects(qr_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::EmptyAddQr,
                });
            }
            ax += qr_rc.w + 10.0;

            if !vm.search_query.trim().is_empty() {
                let clr_rc = DipRect::new(ax, ay, 152.0, ah);
                self.draw_glass_pill_button(
                    clr_rc,
                    tr("Pulisci ricerca"),
                    vm.hovered == Some(DashboardHit::ClearSearch),
                    vm.pressed == Some(DashboardHit::ClearSearch),
                    19.0,
                );
                if let Some(clipped) = intersect_rects(clr_rc, clip_bounds) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::ClearSearch,
                    });
                }
            } else {
                let find_rc = DipRect::new(ax, ay, 224.0, ah);
                self.draw_glass_pill_button(
                    find_rc,
                    tr("Cerca amico (Nome#12345)"),
                    vm.hovered == Some(DashboardHit::EmptyFindFriend),
                    vm.pressed == Some(DashboardHit::EmptyFindFriend),
                    19.0,
                );
                if let Some(clipped) = intersect_rects(find_rc, clip_bounds) {
                    hits.push(HitRegion {
                        rect: clipped,
                        hit: DashboardHit::EmptyFindFriend,
                    });
                }
            }
        }
    }

    // ── Quick Controls Card (3 Rows × `46 DIP`, `radius: 20px`) ───────────────────────────────

    unsafe fn draw_quick_controls_card(
        &self,
        lay: &QuickControlsLayout,
        vm: &DashboardRenderVm,
        clip_bounds: DipRect,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        self.draw_stage_glass_card(lay.card, 20.0, false);

        // Dividers between rows (`rgba(255,255,255,0.06)`)
        if let Ok(db) = solid(rt, C_ROW_DIVIDER) {
            for row in &lay.rows[1..] {
                let dy = row.y;
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: lay.card.x + 18.0,
                        y: dy,
                    },
                    D2D_POINT_2F {
                        x: lay.card.x + lay.card.w - 18.0,
                        y: dy,
                    },
                    &db,
                    1.0,
                    None,
                );
            }
        }

        // Row 1 (`46 DIP`): Visibilità PC + `38 × 22` rounded switch
        let r0 = lay.rows[0];
        let text_w0 = (lay.visibility_switch.x - (r0.x + 18.0) - 16.0).max(160.0);
        self.draw_text(
            tr("Visibilità PC"),
            &self.formats.setting_label,
            DipRect::new(r0.x + 18.0, r0.y + 6.0, text_w0, 18.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            tr("Permetti ai tuoi dispositivi di trovarti"),
            &self.formats.small,
            DipRect::new(r0.x + 18.0, r0.y + 24.0, text_w0, 16.0),
            C_TEXT_SECONDARY,
        );

        let sw_rc = lay.visibility_switch;
        let ready_t = vm.anim.toggle_ready_t.clamp(0.0, 1.0);
        let sw_hov = vm.hovered == Some(DashboardHit::ToggleAcceptingConnections);
        let track_color = lerp_color(
            if sw_hov {
                rgba(0xFF, 0xFF, 0xFF, 0.22)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.16)
            },
            C_GREEN,
            ready_t,
        );
        self.fill_rrect(sw_rc, 11.0, track_color);
        let knob_cx = lerp_f32(sw_rc.x + 11.0, sw_rc.x + sw_rc.w - 11.0, ready_t);
        let knob_cy = sw_rc.y + sw_rc.h * 0.5;
        if let Ok(kb) = solid(rt, C_WHITE) {
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: knob_cx,
                        y: knob_cy,
                    },
                    radiusX: 9.0,
                    radiusY: 9.0,
                },
                &kb,
            );
        }
        let sw_hit = DipRect::new(sw_rc.x - 6.0, sw_rc.y - 6.0, sw_rc.w + 12.0, sw_rc.h + 12.0);
        if let Some(clipped) = intersect_rects(sw_hit, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::ToggleAcceptingConnections,
            });
        }

        // Row 2 (`46 DIP`): Qualità streaming + segmented pill (`Fluido` · `Bilanciato` · `Nitido`)
        let r1 = lay.rows[1];
        let text_w1 = (lay.quality_track.x - (r1.x + 18.0) - 12.0).max(120.0);
        self.draw_text(
            tr("Qualità streaming"),
            &self.formats.setting_label,
            DipRect::new(r1.x + 18.0, r1.y, text_w1, QUICK_ROW_H),
            C_TEXT_PRIMARY,
        );
        self.fill_and_stroke_rrect(
            lay.quality_track,
            15.0,
            C_TRACK_RECESSED,
            rgba(0xFF, 0xFF, 0xFF, 0.06),
            1.0,
        );
        let qual_labels = [tr("Fluido"), tr("Bilanciato"), tr("Nitido")];
        for (idx, (label, pill_rc)) in qual_labels.iter().zip(lay.quality_pills.iter()).enumerate() {
            let hit = DashboardHit::QualityProfile(idx);
            let active = vm.selected_quality == idx;
            let hov = vm.hovered == Some(hit);
            if active {
                self.fill_and_stroke_rrect(
                    *pill_rc,
                    12.0,
                    rgba(0xFF, 0xFF, 0xFF, 0.14),
                    rgba(0xFF, 0xFF, 0xFF, 0.16),
                    0.9,
                );
                self.draw_text(label, &self.formats.pill_small, *pill_rc, C_WHITE);
            } else {
                if hov {
                    self.fill_rrect(*pill_rc, 12.0, rgba(0xFF, 0xFF, 0xFF, 0.06));
                }
                self.draw_text(
                    label,
                    &self.formats.pill_small,
                    *pill_rc,
                    if hov { C_TEXT_PRIMARY } else { C_TEXT_SECONDARY },
                );
            }
            if let Some(clipped) = intersect_rects(*pill_rc, clip_bounds) {
                hits.push(HitRegion { rect: clipped, hit });
            }
        }

        // Row 3 (`46 DIP`): Il tuo Tag + `#XXXXX` monospace + `Copia Tag` & `Mostra QR` pills
        self.draw_text(
            tr("Il tuo Tag"),
            &self.formats.setting_label,
            lay.tag_title,
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &vm.user_tag_display,
            &self.formats.mono_small,
            lay.tag_value,
            C_ACCENT_PILL,
        );

        self.draw_glass_pill_button(
            lay.btn_copy_tag,
            tr("Copia Tag"),
            vm.hovered == Some(DashboardHit::CopyMyTag),
            vm.pressed == Some(DashboardHit::CopyMyTag),
            14.0,
        );
        if let Some(clipped) = intersect_rects(lay.btn_copy_tag, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::CopyMyTag,
            });
        }

        let qr_hov = vm.hovered == Some(DashboardHit::NavSelect(NavView::Share));
        let qr_prs = vm.pressed == Some(DashboardHit::NavSelect(NavView::Share));
        self.fill_and_stroke_rrect(
            lay.btn_show_qr,
            14.0,
            if qr_prs {
                rgba(0x0A, 0x84, 0xFF, 0.24)
            } else if qr_hov {
                C_ACCENT_BG_HOVER
            } else {
                C_ACCENT_BG
            },
            if qr_hov {
                C_ACCENT_PILL
            } else {
                C_ACCENT_BORDER
            },
            1.0,
        );
        self.draw_text(
            tr("Mostra QR"),
            &self.formats.pill_small,
            lay.btn_show_qr,
            if qr_hov { C_WHITE } else { C_ACCENT_PILL },
        );
        if let Some(clipped) = intersect_rects(lay.btn_show_qr, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::NavSelect(NavView::Share),
            });
        }
    }

    // ── Main Stage: `NavView::Share` (`Condividi / QR`) ───────────────────────────────────────

    unsafe fn draw_share_stage(
        &self,
        vm: &DashboardRenderVm,
        canvas_w: f32,
        canvas_h: f32,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let (sx, sw) = stage_content_bounds(canvas_w);
        let slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;

        // Header Stage
        self.draw_text(
            tr("Condividi / QR"),
            &self.formats.stage_title,
            DipRect::new(sx, STAGE_HEADER_TOP, sw, 34.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            tr("Condividi il QR Code, il Tag o il codice di accesso"),
            &self.formats.small,
            DipRect::new(sx, STAGE_HEADER_TOP + 36.0, sw, 20.0),
            C_TEXT_SECONDARY,
        );

        // Large Aether Glass Share Card (`radius: 20px`)
        let card_h = (canvas_h - STAGE_CONTENT_TOP - 28.0).clamp(384.0, 418.0);
        let card = DipRect::new(sx, STAGE_CONTENT_TOP + slide_y, sw, card_h);
        self.draw_stage_glass_card(card, 20.0, false);

        // Left: Crisp `228 × 228` QR Code on white rounded card
        let qr_size = 228.0_f32;
        let qr_x = (card.x + 28.0).floor();
        let qr_y = (card.y + 32.0).floor();
        let qr_box = DipRect::new(qr_x, qr_y, qr_size, qr_size);
        self.fill_rrect(qr_box, 16.0, C_WHITE);

        if let Some(ref qr) = vm.qr_code {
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
        } else {
            let err_msg = vm
                .qr_error
                .as_deref()
                .unwrap_or_else(|| tr("Preparazione QR Code in corso..."));
            self.draw_text(
                err_msg,
                &self.formats.small_center_wrap,
                DipRect::new(qr_x + 14.0, qr_y + 82.0, qr_size - 28.0, 64.0),
                C_TEXT_MUTED,
            );
        }

        self.draw_text(
            tr("Inquadra con la fotocamera o con Velox per accedere subito"),
            &self.formats.small_center_wrap,
            DipRect::new(qr_x, qr_y + qr_size + 12.0, qr_size, 42.0),
            C_TEXT_SECONDARY,
        );

        // Right column: PC Name + `Rinomina`, Tag `#XXXXX` + `Copia Tag`,
        // 8-char Access Code + `Copia Codice`, Quick Link + `Copia Link`.
        let rx = qr_x + qr_size + 28.0;
        let rw = (card.x + card.w - 28.0 - rx).max(240.0);

        // Block 1: This PC + Rename
        let b1 = DipRect::new(rx, card.y + 26.0, rw, 56.0);
        self.fill_and_stroke_rrect(
            b1,
            14.0,
            rgba(0x00, 0x00, 0x00, 0.22),
            rgba(0xFF, 0xFF, 0xFF, 0.07),
            1.0,
        );
        self.draw_text(
            tr("QUESTO PC"),
            &self.formats.section,
            DipRect::new(b1.x + 14.0, b1.y + 8.0, rw - 122.0, 14.0),
            C_TEXT_MUTED,
        );
        self.draw_text(
            &vm.device_name,
            &self.formats.card_title,
            DipRect::new(b1.x + 14.0, b1.y + 24.0, rw - 122.0, 24.0),
            C_TEXT_PRIMARY,
        );
        let ren_btn = DipRect::new(b1.x + b1.w - 102.0, b1.y + 13.0, 90.0, 30.0);
        self.draw_glass_pill_button(
            ren_btn,
            tr("Rinomina"),
            vm.hovered == Some(DashboardHit::RenameThisPc),
            vm.pressed == Some(DashboardHit::RenameThisPc),
            15.0,
        );
        hits.push(HitRegion {
            rect: ren_btn,
            hit: DashboardHit::RenameThisPc,
        });

        // Block 2: Tag `#XXXXX` + `Copia Tag`
        let b2 = DipRect::new(rx, b1.y + b1.h + 12.0, rw, 60.0);
        self.fill_and_stroke_rrect(
            b2,
            14.0,
            rgba(0x00, 0x00, 0x00, 0.22),
            rgba(0xFF, 0xFF, 0xFF, 0.07),
            1.0,
        );
        self.draw_text(
            tr("IL TUO TAG AMICO"),
            &self.formats.section,
            DipRect::new(b2.x + 14.0, b2.y + 9.0, rw - 126.0, 14.0),
            C_TEXT_MUTED,
        );
        self.draw_text(
            &vm.user_tag_display,
            &self.formats.mono_small,
            DipRect::new(b2.x + 14.0, b2.y + 27.0, rw - 126.0, 24.0),
            C_ACCENT_PILL,
        );
        let cp_tag = DipRect::new(b2.x + b2.w - 108.0, b2.y + 15.0, 96.0, 30.0);
        self.draw_glass_pill_button(
            cp_tag,
            tr("Copia Tag"),
            vm.hovered == Some(DashboardHit::QrCopyTag),
            vm.pressed == Some(DashboardHit::QrCopyTag),
            15.0,
        );
        hits.push(HitRegion {
            rect: cp_tag,
            hit: DashboardHit::QrCopyTag,
        });

        // Block 3: 8-char Global Access Code + `Copia Codice`
        let b3 = DipRect::new(rx, b2.y + b2.h + 12.0, rw, 84.0);
        self.fill_and_stroke_rrect(
            b3,
            16.0,
            rgba(0x0A, 0x84, 0xFF, 0.11),
            rgba(0x0A, 0x84, 0xFF, 0.30),
            1.1,
        );
        self.draw_top_rim(b3, 16.0, 0.15);
        self.draw_text(
            tr("CODICE DI ACCESSO (VALE OVUNQUE)"),
            &self.formats.section,
            DipRect::new(b3.x + 14.0, b3.y + 10.0, rw - 28.0, 14.0),
            C_ACCENT_PILL,
        );
        let code_display = if vm.qr_access_code.trim().is_empty() {
            "---- ----"
        } else {
            vm.qr_access_code.as_str()
        };
        let cp_code_w = 114.0;
        self.draw_text(
            code_display,
            &self.formats.share_code_mono,
            DipRect::new(b3.x + 14.0, b3.y + 30.0, rw - cp_code_w - 30.0, 42.0),
            C_TEXT_PRIMARY,
        );
        let cp_code = DipRect::new(b3.x + b3.w - cp_code_w - 12.0, b3.y + 34.0, cp_code_w, 34.0);
        self.draw_accent_pill_button(
            cp_code,
            tr("Copia Codice"),
            vm.hovered == Some(DashboardHit::QrCopyCode),
            vm.pressed == Some(DashboardHit::QrCopyCode),
            17.0,
        );
        hits.push(HitRegion {
            rect: cp_code,
            hit: DashboardHit::QrCopyCode,
        });

        // Block 4: Quick Link (`Copia Link`) + full-width security note below (zero clipping at 860×560)
        let link_y = b3.y + b3.h + 14.0;
        let cp_link = DipRect::new(rx, link_y, 134.0, 34.0);
        self.draw_glass_pill_button(
            cp_link,
            tr("Copia Link"),
            vm.hovered == Some(DashboardHit::QrCopyLink),
            vm.pressed == Some(DashboardHit::QrCopyLink),
            17.0,
        );
        hits.push(HitRegion {
            rect: cp_link,
            hit: DashboardHit::QrCopyLink,
        });
        let note_y = link_y + cp_link.h + 8.0;
        self.draw_text(
            tr("Chiunque abbia questo codice o inquadri il QR può richiedere l'accesso."),
            &self.formats.small_wrap,
            DipRect::new(rx, note_y, rw, 34.0),
            C_TEXT_MUTED,
        );

        // Feedback line
        if !vm.qr_feedback.is_empty() {
            self.draw_text(
                &vm.qr_feedback,
                &self.formats.small,
                DipRect::new(rx, note_y + 38.0, rw, 20.0),
                if vm.qr_feedback_is_err {
                    C_RED_SOFT_TEXT
                } else {
                    C_GREEN_LIGHT
                },
            );
        }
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
        let (sx, sw) = stage_content_bounds(canvas_w);

        // 1. Stage Header
        self.draw_text(
            tr("Impostazioni"),
            &self.formats.stage_title,
            DipRect::new(sx, STAGE_HEADER_TOP, 260.0, 34.0),
            C_TEXT_PRIMARY,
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
            C_TEXT_SECONDARY,
        );

        if !vm.settings_feedback.is_empty() {
            self.draw_text(
                &vm.settings_feedback,
                &self.formats.small_right,
                DipRect::new(sx + sw * 0.42, STAGE_HEADER_TOP + 12.0, sw * 0.58, 28.0),
                if vm.settings_feedback_is_err {
                    C_AMBER
                } else {
                    C_GREEN_LIGHT
                },
            );
        }

        // 2. Scrollable Content Area (`y: 112..canvas_h - 16`)
        let vp = settings_viewport(canvas_w, canvas_h);
        let slide_y = (1.0 - vm.anim.modal_t.clamp(0.0, 1.0)) * 6.0;
        let base_y = vp.y - vm.settings_scroll_y + slide_y;
        rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

        let div_brush = solid(rt, C_ROW_DIVIDER).ok();
        let seg_track_w = (vp.w * 0.43).clamp(242.0, 344.0);

        // ── Section 1: GENERALE ───────────────────────────────────────────────────────────────
        let gen_card = DipRect::new(vp.x, base_y, vp.w, SETTINGS_GENERAL_CARD_H);
        self.draw_stage_glass_card(gen_card, 20.0, false);
        self.draw_text(
            tr("GENERALE"),
            &self.formats.section,
            DipRect::new(vp.x + 18.0, base_y + 12.0, 240.0, 16.0),
            C_ACCENT_PILL,
        );

        let gen_row_y = |idx: usize| base_y + 34.0 + (idx as f32) * SETTINGS_GENERAL_ROW_H;

        // Row 0: Lingua
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(0),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            false,
            &div_brush,
            tr("Lingua"),
            tr("Lingua dell'interfaccia"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(0) + 9.0, 180.0, 32.0),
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

        // Row 1: Avvio automatico con Windows
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(1),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Avvio automatico con Windows"),
            tr("Avvia Velox automaticamente all'accensione (senza UAC)"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(1) + 9.0, 180.0, 32.0),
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

        // Row 2: Quando chiudi la finestra (X)
        let close_track_w = (vp.w * 0.42).clamp(242.0, 276.0);
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(2),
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
                gen_row_y(2) + 9.0,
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

        // Row 3: Audio del PC
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(3),
            SETTINGS_GENERAL_ROW_H,
            210.0,
            true,
            &div_brush,
            tr("Audio del PC"),
            tr("Trasmetti l'audio di questo PC durante la connessione"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 196.0, gen_row_y(3) + 9.0, 180.0, 32.0),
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

        // Row 4: Aggiornamenti
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(4),
            SETTINGS_GENERAL_ROW_H,
            234.0,
            true,
            &div_brush,
            tr("Aggiornamenti"),
            &vm.settings_update_subtitle,
        );
        let upd_btn_rc = DipRect::new(vp.x + vp.w - 226.0, gen_row_y(4) + 9.0, 210.0, 32.0);
        if vm.settings_update_btn_primary && !vm.settings_update_btn_disabled {
            self.draw_accent_pill_button(
                upd_btn_rc,
                &vm.settings_update_btn_label,
                vm.hovered == Some(DashboardHit::CheckOrApplyUpdate),
                vm.pressed == Some(DashboardHit::CheckOrApplyUpdate),
                16.0,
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

        // Row 5: Permessi Amministratore + UAC
        self.draw_settings_row_header(
            vp.x,
            vp.w,
            gen_row_y(5),
            SETTINGS_GENERAL_ROW_H,
            234.0,
            true,
            &div_brush,
            tr("Permessi Amministratore + UAC"),
            tr("Controllo completo su finestre Admin e Ctrl+Alt+Canc"),
        );
        if vm.admin_uac_active {
            let ok_rc = DipRect::new(vp.x + vp.w - 126.0, gen_row_y(5) + 10.0, 110.0, 30.0);
            self.fill_and_stroke_rrect(ok_rc, 15.0, C_GREEN_BG, C_GREEN_BORDER, 1.0);
            self.draw_glow_dot(ok_rc.x + 22.0, ok_rc.y + 15.0, 3.6, C_GREEN);
            self.draw_text(
                tr("Attivi"),
                &self.formats.body_center_bold,
                DipRect::new(ok_rc.x + 24.0, ok_rc.y, ok_rc.w - 30.0, ok_rc.h),
                C_GREEN_LIGHT,
            );
        } else {
            let elev_rc = DipRect::new(vp.x + vp.w - 226.0, gen_row_y(5) + 9.0, 210.0, 32.0);
            let hov = vm.hovered == Some(DashboardHit::InstallOrElevateService);
            let prs = vm.pressed == Some(DashboardHit::InstallOrElevateService);
            self.fill_and_stroke_rrect(
                elev_rc,
                16.0,
                if prs {
                    C_AMBER_BG_PRESS
                } else if hov {
                    C_AMBER_BG_HOVER
                } else {
                    C_AMBER_BG
                },
                if hov { C_AMBER } else { C_AMBER_BORDER },
                1.0,
            );
            self.draw_text(
                &vm.admin_uac_action_label,
                &self.formats.body_center_bold,
                elev_rc,
                C_AMBER,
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
        self.draw_stage_glass_card(adv_bar, 16.0, adv_hov);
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
                C_ACCENT_PILL
            } else {
                C_TEXT_PRIMARY
            },
        );
        self.draw_text(
            tr("Video, codec, KVM bordo schermo, connessione manuale, Tag e rete"),
            &self.formats.small,
            DipRect::new(adv_bar.x + 18.0, adv_bar.y + 25.0, (adv_bar.w - 130.0).max(200.0), 16.0),
            C_TEXT_MUTED,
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
                C_ACCENT_PILL
            } else {
                C_TEXT_SECONDARY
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
                C_ACCENT_PILL,
            );

            let rows = advanced_video_rows_spec(
                &vm.settings,
                vm.selected_quality,
                vm.selected_codec,
            );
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
                C_ACCENT_PILL,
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

            // Net Row 5: Bordo KVM
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(5),
                SETTINGS_NET_ROW_H,
                188.0,
                true,
                &div_brush,
                tr("Bordo KVM (Mouse condiviso)"),
                tr("Passa mouse, tastiera e appunti al bordo schermo (Ctrl+Alt+S / Esc×3)"),
            );
            let kvm_edge_btn = DipRect::new(vp.x + vp.w - 176.0, net_row_y(5) + 11.0, 160.0, 32.0);
            let kvm_edge_label = tr(vm.settings.kvm_edge.label_it());
            if vm.settings.kvm_edge != KvmEdge::Off {
                self.draw_accent_outline_button(
                    kvm_edge_btn,
                    kvm_edge_label,
                    vm.hovered == Some(DashboardHit::CycleKvmEdge),
                    vm.pressed == Some(DashboardHit::CycleKvmEdge),
                );
            } else {
                self.draw_secondary_button(
                    kvm_edge_btn,
                    kvm_edge_label,
                    vm.hovered == Some(DashboardHit::CycleKvmEdge),
                    vm.pressed == Some(DashboardHit::CycleKvmEdge),
                    false,
                );
            }
            if let Some(c) = intersect_rects(kvm_edge_btn, vp) {
                hits.push(HitRegion {
                    rect: c,
                    hit: DashboardHit::CycleKvmEdge,
                });
            }

            // Net Row 6: Dispositivo KVM
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(6),
                SETTINGS_NET_ROW_H,
                218.0,
                true,
                &div_brush,
                tr("Dispositivo KVM"),
                &vm.kvm_status_subtitle,
            );
            let kvm_target_btn =
                DipRect::new(vp.x + vp.w - 206.0, net_row_y(6) + 11.0, 190.0, 32.0);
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

            // Net Row 7: Max Client Simultanei
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(7),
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
            let max_cli_btn = DipRect::new(vp.x + vp.w - 176.0, net_row_y(7) + 11.0, 160.0, 32.0);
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

            // Net Row 8: Server Relay UDP
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(8),
                SETTINGS_NET_ROW_H,
                188.0,
                true,
                &div_brush,
                tr("Server Relay UDP"),
                &vm.relay_display,
            );
            let relay_btn = DipRect::new(vp.x + vp.w - 176.0, net_row_y(8) + 11.0, 160.0, 32.0);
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

            // Net Row 9: Driver opzionali
            let drv_y = net_row_y(9);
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
                C_TEXT_PRIMARY,
            );
            self.draw_text(
                &vm.optional_drivers_status,
                &self.formats.small,
                DipRect::new(vp.x + 18.0, drv_y + 28.0, vp.w - 36.0, 18.0),
                C_TEXT_SECONDARY,
            );

            // Net Row 10: Display Virtuale (1-click Medium Integrity installer)
            self.draw_settings_row_header(
                vp.x,
                vp.w,
                net_row_y(10),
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
                let gy = net_row_y(11) + 4.0;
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
                    C_TEXT_MUTED,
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
                        C_TRACK_RECESSED,
                        C_TILE_BORDER,
                        1.0,
                    );
                    let lbl = format!("{} · {}", inv.name, inv.access_label);
                    self.draw_text(
                        &lbl,
                        &self.formats.small,
                        DipRect::new(gx + 10.0, gy + 22.0, (iw - 36.0).max(40.0), 32.0),
                        C_TEXT_PRIMARY,
                    );
                    let rem_rc = DipRect::new(gx + iw - 26.0, gy + 27.0, 22.0, 22.0);
                    let rem_hov = vm.hovered == Some(DashboardHit::CardRemove(inv.combo_index));
                    self.fill_and_stroke_rrect(
                        rem_rc,
                        7.0,
                        if rem_hov {
                            C_RED_SOFT_BG_HOVER
                        } else {
                            C_TILE_REST
                        },
                        if rem_hov {
                            C_RED_SOFT_BORDER
                        } else {
                            C_TILE_BORDER
                        },
                        1.0,
                    );
                    self.draw_icon_close(
                        rem_rc.x + 11.0,
                        rem_rc.y + 11.0,
                        if rem_hov {
                            C_RED_SOFT_TEXT
                        } else {
                            C_TEXT_MUTED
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

        let max_scroll = compute_settings_max_scroll(
            vm.show_advanced_settings,
            vm.guest_invites.len(),
            canvas_w,
            canvas_h,
        );
        self.draw_scrollbar(vp, vm.settings_scroll_y, max_scroll);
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
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            subtitle,
            &self.formats.small,
            DipRect::new(card_x + 18.0, sub_y, label_w, 16.0),
            C_TEXT_MUTED,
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
            15.0,
            C_TRACK_RECESSED,
            rgba(0xFF, 0xFF, 0xFF, 0.06),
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
        let hovered = vm.hovered == Some(DashboardHit::ConnectUniversalInput);
        let pressed = vm.pressed == Some(DashboardHit::ConnectUniversalInput);
        self.fill_and_stroke_rrect(
            rc,
            16.0,
            if hovered {
                C_ACCENT_BG_HOVER
            } else {
                C_ACCENT_BG
            },
            if hovered {
                C_ACCENT_PILL
            } else {
                C_ACCENT_BORDER
            },
            1.15,
        );
        self.draw_top_rim(rc, 16.0, if hovered { 0.20 } else { 0.12 });

        let badge = DipRect::new(rc.x + 14.0, rc.y + 12.0, 40.0, 40.0);
        self.fill_and_stroke_rrect(badge, 12.0, C_TRACK_RECESSED, C_ACCENT_BORDER, 1.0);
        self.draw_icon_qr(badge.x + 11.0, badge.y + 11.0, C_ACCENT_PILL);

        let text_w = (rc.w - 244.0).max(160.0);
        self.draw_text(
            &cta.title,
            &self.formats.card_title,
            DipRect::new(rc.x + 66.0, rc.y + 10.0, text_w, 22.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &cta.subtitle,
            &self.formats.small,
            DipRect::new(rc.x + 66.0, rc.y + 34.0, text_w, 18.0),
            C_TEXT_SECONDARY,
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
        self.draw_stage_glass_card(rc, 16.0, false);
        if let Ok(ab) = solid(&self.rt, C_AMBER_BORDER) {
            self.rt
                .DrawRoundedRectangle(&rc.rounded(16.0), &ab, 1.15, None);
        }
        let lay = compute_pending_friend_card_layout(rc);

        self.fill_and_stroke_rrect(lay.badge, 10.0, C_AMBER_BG, C_AMBER_BORDER, 1.0);
        self.draw_text(
            tr("Richiesta di amicizia"),
            &self.formats.micro_center,
            lay.badge,
            C_AMBER,
        );

        self.fill_and_stroke_rrect(lay.code_pill, 10.0, C_ACCENT_BG, C_ACCENT_BORDER, 1.0);
        let code_txt = pick(
            format!("Codice: {}", req.security_code),
            format!("Code: {}", req.security_code),
        );
        self.draw_text(
            &code_txt,
            &self.formats.pill_small,
            lay.code_pill,
            C_ACCENT_PILL,
        );

        self.draw_text(
            &req.from_name,
            &self.formats.card_title,
            lay.name_line,
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &req.from_tag,
            &self.formats.mono_small,
            lay.tag_line,
            C_ACCENT_PILL,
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
        let hit = DashboardHit::CloudAddFriend(peer.index);
        let hovered = vm.hovered == Some(hit);
        let pressed = vm.pressed == Some(hit);
        self.draw_stage_glass_card(rc, 16.0, hovered);

        let sil_cx = rc.x + 32.0;
        let sil_cy = rc.y + rc.h * 0.5;
        match peer.icon {
            DeviceIconKind::WindowsPc => self.draw_mini_pc_silhouette(sil_cx, sil_cy, peer.online),
            DeviceIconKind::AndroidPhone => {
                self.draw_mini_phone_silhouette(sil_cx, sil_cy, peer.online)
            }
        }

        let add_btn = DipRect::new(rc.x + rc.w - 158.0, rc.y + 15.0, 144.0, 32.0);
        let status_x = add_btn.x - 78.0;
        let text_w = (status_x - (rc.x + 64.0) - 10.0).max(120.0);

        self.draw_text(
            &peer.display_name,
            &self.formats.setting_label,
            DipRect::new(rc.x + 64.0, rc.y + 10.0, text_w, 20.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &peer.user_tag,
            &self.formats.mono_small,
            DipRect::new(rc.x + 64.0, rc.y + 32.0, text_w, 20.0),
            C_ACCENT_PILL,
        );

        let status_y = rc.y + rc.h * 0.5;
        if peer.online {
            self.draw_glow_dot(status_x, status_y, 3.4, C_GREEN);
            self.draw_text(
                "Online",
                &self.formats.small,
                DipRect::new(status_x + 10.0, rc.y + 22.0, 62.0, 18.0),
                C_GREEN,
            );
        } else {
            if let Ok(b) = solid(&self.rt, C_TEXT_MUTED) {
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
                C_TEXT_MUTED,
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
        let hovered = vm.hovered == Some(DashboardHit::SearchAddByTag);
        let pressed = vm.pressed == Some(DashboardHit::SearchAddByTag);
        self.fill_and_stroke_rrect(
            rc,
            16.0,
            if hovered {
                C_ACCENT_BG_HOVER
            } else {
                C_ACCENT_BG
            },
            if hovered {
                C_ACCENT_PILL
            } else {
                C_ACCENT_BORDER
            },
            1.15,
        );
        self.draw_top_rim(rc, 16.0, if hovered { 0.20 } else { 0.12 });

        let badge = DipRect::new(rc.x + 14.0, rc.y + 12.0, 40.0, 40.0);
        self.fill_and_stroke_rrect(badge, 12.0, C_TRACK_RECESSED, C_ACCENT_BORDER, 1.0);
        self.draw_icon_search(badge.x + 20.0, badge.y + 20.0, C_ACCENT_PILL);

        let title = pick(
            format!("Invia richiesta di amicizia a \"{target_tag}\""),
            format!("Send friend request to \"{target_tag}\""),
        );
        let text_w = (rc.w - 244.0).max(160.0);
        self.draw_text(
            &title,
            &self.formats.card_title,
            DipRect::new(rc.x + 66.0, rc.y + 10.0, text_w, 22.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            tr("Consegna E2E globale (Internet) e locale (LAN / Tailscale)"),
            &self.formats.small,
            DipRect::new(rc.x + 66.0, rc.y + 34.0, text_w, 18.0),
            C_TEXT_SECONDARY,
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
        let full = DipRect::new(0.0, 0.0, canvas_w, canvas_h);
        let mt = vm.anim.modal_t.clamp(0.0, 1.0);
        let slide_y = (1.0 - mt) * 8.0;

        if let Ok(dim) = solid(rt, rgba(0x08, 0x08, 0x0C, 0.72 * mt.clamp(0.08, 1.0))) {
            rt.FillRectangle(&full.to_d2d(), &dim);
        }
        hits.push(HitRegion {
            rect: full,
            hit: DashboardHit::ModalBackdropConsume,
        });

        let card = approval_modal_rect(canvas_w, canvas_h).offset_y(slide_y);
        self.fill_radial_glow(
            card.x + card.w * 0.5,
            card.y + 30.0,
            260.0,
            110.0,
            rgba(0x0A, 0x84, 0xFF, 0.16),
            rgba(0x0A, 0x84, 0xFF, 0.0),
        );
        self.draw_modal_glass_card(card, 20.0, C_ACCENT_BORDER, 1.4);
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
            C_TEXT_PRIMARY,
        );
        let low_time = ap.seconds_left <= 10;
        self.fill_and_stroke_rrect(
            layout.timer,
            11.0,
            if low_time { C_AMBER_BG } else { C_ACCENT_BG },
            if low_time {
                C_AMBER_BORDER
            } else {
                C_ACCENT_BORDER
            },
            1.0,
        );
        let timer_label = format!("{}s", ap.seconds_left);
        self.draw_text(
            &timer_label,
            &self.formats.pill_small,
            layout.timer,
            if low_time { C_AMBER } else { C_ACCENT_PILL },
        );

        self.draw_text(
            &ap.from_name,
            &self.formats.title_center,
            layout.device_name,
            C_TEXT_PRIMARY,
        );

        let (loc_bg, loc_border, loc_fg, loc_dot) = match classify_approval_location_tone(loc_label)
        {
            ApprovalLocationTone::LocalLan => (C_GREEN_BG, C_GREEN_BORDER, C_GREEN_LIGHT, C_GREEN),
            ApprovalLocationTone::Tailscale => {
                (C_ACCENT_BG, C_ACCENT_BORDER, C_ACCENT_PILL, C_BLUE_VIVID)
            }
            ApprovalLocationTone::ExternalWan => {
                (C_AMBER_BG, C_AMBER_BORDER, C_AMBER, C_AMBER_WARM)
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
            self.fill_and_stroke_rrect(tag_rc, 12.0, C_TILE_REST, C_TILE_BORDER, 1.0);
            self.draw_text(
                tag_str,
                &self.formats.pill_small,
                DipRect::new(
                    tag_rc.x + 8.0,
                    tag_rc.y,
                    (tag_rc.w - 16.0).max(16.0),
                    tag_rc.h,
                ),
                C_TEXT_SECONDARY,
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
            C_TEXT_SECONDARY,
        );

        let center_box = layout.center_box;
        if !ap.security_code.trim().is_empty() {
            self.fill_and_stroke_rrect(
                center_box,
                16.0,
                rgba(0x0A, 0x84, 0xFF, 0.10),
                C_ACCENT_BORDER,
                1.2,
            );
            self.draw_top_rim(center_box, 16.0, 0.15);
            self.draw_text(
                tr("CODICE DI SICUREZZA"),
                &self.formats.micro_center,
                DipRect::new(
                    center_box.x + 12.0,
                    center_box.y + 14.0,
                    center_box.w - 24.0,
                    16.0,
                ),
                C_ACCENT_PILL,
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
                C_TEXT_PRIMARY,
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
                C_TEXT_SECONDARY,
            );
        } else {
            self.fill_and_stroke_rrect(center_box, 16.0, C_TRACK_RECESSED, C_TILE_BORDER, 1.0);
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
                C_GREEN_LIGHT,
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
                C_TEXT_SECONDARY,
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
        let (w, h) = match vm.kind {
            ModalVmKind::RenameDevice => (MODAL_RENAME_W as f32, MODAL_RENAME_H as f32),
            ModalVmKind::ManualConnect => (MODAL_MANUAL_W as f32, MODAL_MANUAL_H as f32),
            ModalVmKind::PersonalKey => (MODAL_KEY_W as f32, MODAL_KEY_H as f32),
            ModalVmKind::InviteFriend => (MODAL_INVITE_W as f32, MODAL_INVITE_H as f32),
            ModalVmKind::AddFriend => (MODAL_ADD_W as f32, MODAL_ADD_H as f32),
            ModalVmKind::EditUsername => (MODAL_USERNAME_W as f32, MODAL_USERNAME_H as f32),
        };
        self.draw_aether_canvas(w, h);
        let frame = DipRect::new(0.5, 0.5, w - 1.0, h - 1.0);
        if let Ok(fb) = solid(&self.rt, C_STAGE_CARD_BORDER) {
            self.rt.DrawRectangle(&frame.to_d2d(), &fb, 1.0, None);
        }
        self.draw_top_rim(DipRect::new(0.0, 0.0, w, h), 8.0, 0.14);

        self.draw_text(
            &vm.title,
            &self.formats.h1,
            DipRect::new(24.0, 16.0, w - 48.0, 26.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &vm.subtitle,
            &self.formats.small,
            DipRect::new(24.0, 42.0, w - 48.0, 18.0),
            C_TEXT_SECONDARY,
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
                            C_RED_SOFT_TEXT
                        } else {
                            C_GREEN_LIGHT
                        },
                    );
                } else {
                    self.draw_text(
                        tr("Max 32 caratteri · lascia vuoto per usare il nome di Windows."),
                        &self.formats.small,
                        DipRect::new(24.0, 120.0, w - 48.0, 20.0),
                        C_TEXT_MUTED,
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
                    C_ACCENT_PILL,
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
                    C_TEXT_SECONDARY,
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
                            C_RED_SOFT_TEXT
                        } else {
                            C_GREEN_LIGHT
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
                    C_ACCENT_PILL,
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
                self.fill_and_stroke_rrect(pin_strip, 12.0, C_TRACK_RECESSED, C_TILE_BORDER, 1.0);
                self.draw_text(
                    &vm.extra_info,
                    &self.formats.mono_small,
                    DipRect::new(36.0, 128.0, 180.0, 42.0),
                    C_TEXT_PRIMARY,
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
                            C_AMBER
                        } else {
                            C_GREEN_LIGHT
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
                    C_ACCENT_PILL,
                );
                let track = DipRect::new(24.0, 134.0, 382.0, 42.0);
                self.fill_and_stroke_rrect(track, 16.0, C_TRACK_RECESSED, C_TILE_BORDER, 1.0);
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
                    C_TEXT_MUTED,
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
                    C_ACCENT_PILL,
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
                if let Ok(div_b) = solid(&self.rt, C_HAIRLINE) {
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
                    C_TEXT_SECONDARY,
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
                            C_RED_SOFT_TEXT
                        } else {
                            C_GREEN_LIGHT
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
                    C_ACCENT_PILL,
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
                            C_RED_SOFT_TEXT
                        } else {
                            C_GREEN_LIGHT
                        },
                    );
                } else {
                    self.draw_text(
                        tr("Il codice a 5 cifre (#XXXXX) resta univoco e i vecchi codici non si ripetono mai."),
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 126.0, 382.0, 42.0),
                        C_TEXT_MUTED,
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
        }
    }

    // ── Vector Device Silhouettes (Sidebar Mini + Hero Large) ─────────────────────────────────

    /// Sidebar mini PC monitor (`36 × 28` centered at `(cx, cy)`).
    unsafe fn draw_mini_pc_silhouette(&self, cx: f32, cy: f32, online: bool) {
        let rt = &self.rt;
        let bezel = DipRect::new(cx - 18.0, cy - 14.0, 36.0, 23.0);
        let screen = DipRect::new(bezel.x + 2.5, bezel.y + 2.5, 31.0, 18.0);
        if online {
            self.fill_radial_glow(
                cx,
                cy - 2.0,
                22.0,
                16.0,
                rgba(0x0A, 0x84, 0xFF, 0.28),
                rgba(0x0A, 0x84, 0xFF, 0.0),
            );
        }
        self.fill_and_stroke_rrect(
            bezel,
            4.5,
            C_BEZEL_DARK,
            if online {
                rgba(0xFF, 0xFF, 0xFF, 0.22)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.16)
            },
            1.0,
        );
        if online {
            if let Ok(grad) = linear_gradient(rt, screen, C_BLUE_VIVID, C_INDIGO) {
                rt.FillRoundedRectangle(&screen.rounded(2.5), &grad);
            }
        } else {
            self.fill_rrect(screen, 2.5, C_SCREEN_OFF);
        }
        // Stand neck & base
        let stand_col = if online {
            rgba(0xFF, 0xFF, 0xFF, 0.34)
        } else {
            rgba(0xFF, 0xFF, 0xFF, 0.16)
        };
        if let Ok(sb) = solid(rt, stand_col) {
            rt.FillRectangle(
                &DipRect::new(cx - 2.0, bezel.y + bezel.h, 4.0, 3.5).to_d2d(),
                &sb,
            );
            rt.FillRoundedRectangle(
                &DipRect::new(cx - 8.0, bezel.y + bezel.h + 3.0, 16.0, 2.0).rounded(1.0),
                &sb,
            );
        }
    }

    /// Sidebar mini smartphone (`22 × 36` centered at `(cx, cy)`).
    unsafe fn draw_mini_phone_silhouette(&self, cx: f32, cy: f32, online: bool) {
        let rt = &self.rt;
        let body = DipRect::new(cx - 11.0, cy - 18.0, 22.0, 36.0);
        let screen = DipRect::new(body.x + 2.0, body.y + 3.0, 18.0, 30.0);
        if online {
            self.fill_radial_glow(
                cx,
                cy,
                16.0,
                22.0,
                rgba(0x0A, 0x84, 0xFF, 0.28),
                rgba(0x0A, 0x84, 0xFF, 0.0),
            );
        }
        self.fill_and_stroke_rrect(
            body,
            5.0,
            C_BEZEL_DARK,
            if online {
                rgba(0xFF, 0xFF, 0xFF, 0.24)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.16)
            },
            1.0,
        );
        if online {
            if let Ok(grad) = linear_gradient(rt, screen, C_BLUE_VIVID, C_INDIGO) {
                rt.FillRoundedRectangle(&screen.rounded(3.0), &grad);
            }
        } else {
            self.fill_rrect(screen, 3.0, C_SCREEN_OFF);
        }
        // Subtle home indicator pill at bottom
        if let Ok(hb) = solid(rt, rgba(0xFF, 0xFF, 0xFF, if online { 0.55 } else { 0.22 })) {
            rt.FillRoundedRectangle(
                &DipRect::new(cx - 3.5, body.y + body.h - 5.2, 7.0, 1.5).rounded(0.75),
                &hb,
            );
        }
    }

    /// Hero Card large PC monitor (`94 × 64` centered around `(cx, cy)`).
    unsafe fn draw_hero_pc_silhouette(&self, cx: f32, cy: f32, online: bool, remote_tint: bool) {
        let rt = &self.rt;
        let bezel = DipRect::new(cx - 47.0, cy - 30.0, 94.0, 54.0);
        let screen = DipRect::new(bezel.x + 5.0, bezel.y + 5.0, 84.0, 44.0);
        if online {
            let glow_c = if remote_tint {
                rgba(0x32, 0xD7, 0x4B, 0.18)
            } else {
                rgba(0x0A, 0x84, 0xFF, 0.22)
            };
            self.fill_radial_glow(
                cx,
                cy - 2.0,
                64.0,
                42.0,
                glow_c,
                rgba(0x0A, 0x84, 0xFF, 0.0),
            );
        }
        self.fill_and_stroke_rrect(
            bezel,
            9.0,
            C_BEZEL_DARK,
            if online {
                rgba(0xFF, 0xFF, 0xFF, 0.22)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.14)
            },
            1.1,
        );
        self.draw_top_rim(bezel, 9.0, if online { 0.24 } else { 0.10 });
        if online {
            let (c0, c1) = if remote_tint {
                (C_BLUE_VIVID, C_GREEN)
            } else {
                (C_BLUE_VIVID, C_INDIGO)
            };
            if let Ok(grad) = linear_gradient(rt, screen, c0, c1) {
                rt.FillRoundedRectangle(&screen.rounded(5.5), &grad);
            }
            // Delicate upper screen glass sheen
            let sheen_rc = DipRect::new(screen.x, screen.y, screen.w, screen.h * 0.45);
            if let Ok(sheen) = vertical_gradient(
                rt,
                sheen_rc,
                rgba(0xFF, 0xFF, 0xFF, 0.18),
                rgba(0xFF, 0xFF, 0xFF, 0.0),
            ) {
                rt.FillRoundedRectangle(&sheen_rc.rounded(5.5), &sheen);
            }
        } else {
            self.fill_rrect(screen, 5.5, C_SCREEN_OFF);
        }
        // Sleek neck & base
        let stand_col = if online {
            rgba(0xFF, 0xFF, 0xFF, 0.28)
        } else {
            rgba(0xFF, 0xFF, 0xFF, 0.14)
        };
        if let Ok(sb) = solid(rt, stand_col) {
            rt.FillRectangle(
                &DipRect::new(cx - 6.0, bezel.y + bezel.h, 12.0, 6.0).to_d2d(),
                &sb,
            );
            rt.FillRoundedRectangle(
                &DipRect::new(cx - 20.0, bezel.y + bezel.h + 5.5, 40.0, 4.0).rounded(2.0),
                &sb,
            );
        }
    }

    /// Hero Card large modern smartphone (`50 × 82` centered around `(cx, cy)`).
    unsafe fn draw_hero_phone_silhouette(&self, cx: f32, cy: f32, online: bool) {
        let rt = &self.rt;
        let body = DipRect::new(cx - 25.0, cy - 38.0, 50.0, 82.0);
        let screen = DipRect::new(body.x + 3.0, body.y + 4.0, 44.0, 74.0);
        if online {
            self.fill_radial_glow(
                cx,
                cy,
                46.0,
                52.0,
                rgba(0x32, 0xD7, 0x4B, 0.18),
                rgba(0x0A, 0x84, 0xFF, 0.0),
            );
        }
        self.fill_and_stroke_rrect(
            body,
            11.0,
            C_BEZEL_DARK,
            if online {
                rgba(0xFF, 0xFF, 0xFF, 0.24)
            } else {
                rgba(0xFF, 0xFF, 0xFF, 0.14)
            },
            1.1,
        );
        self.draw_top_rim(body, 11.0, if online { 0.24 } else { 0.10 });
        if online {
            if let Ok(grad) = linear_gradient(rt, screen, C_BLUE_VIVID, C_GREEN) {
                rt.FillRoundedRectangle(&screen.rounded(8.0), &grad);
            }
            let sheen_rc = DipRect::new(screen.x, screen.y, screen.w, screen.h * 0.40);
            if let Ok(sheen) = vertical_gradient(
                rt,
                sheen_rc,
                rgba(0xFF, 0xFF, 0xFF, 0.16),
                rgba(0xFF, 0xFF, 0xFF, 0.0),
            ) {
                rt.FillRoundedRectangle(&sheen_rc.rounded(8.0), &sheen);
            }
        } else {
            self.fill_rrect(screen, 8.0, C_SCREEN_OFF);
        }
        // Dynamic Island pill at top
        self.fill_rrect(
            DipRect::new(cx - 7.5, screen.y + 4.5, 15.0, 4.0),
            2.0,
            rgba(0x0B, 0x0B, 0x0E, 0.85),
        );
        // Home indicator bar at bottom
        self.fill_rrect(
            DipRect::new(cx - 8.5, screen.y + screen.h - 5.5, 17.0, 2.2),
            1.1,
            rgba(0xFF, 0xFF, 0xFF, if online { 0.65 } else { 0.22 }),
        );
    }

    /// Hero Card empty-state dashed silhouette (`94 × 54`).
    unsafe fn draw_hero_empty_silhouette(&self, cx: f32, cy: f32) {
        let rt = &self.rt;
        let bezel = DipRect::new(cx - 47.0, cy - 30.0, 94.0, 54.0);
        self.fill_rrect(bezel, 10.0, rgba(0xFF, 0xFF, 0xFF, 0.025));
        if let Ok(b) = solid(rt, rgba(0xFF, 0xFF, 0xFF, 0.22)) {
            if let Some(ref dash) = self.dashed_stroke {
                rt.DrawRoundedRectangle(&bezel.rounded(10.0), &b, 1.4, dash);
            } else {
                rt.DrawRoundedRectangle(&bezel.rounded(10.0), &b, 1.4, None);
            }
            // Subtle `+` inside dashed frame
            let mid_y = bezel.y + bezel.h * 0.5;
            rt.DrawLine(
                D2D_POINT_2F { x: cx - 7.0, y: mid_y },
                D2D_POINT_2F { x: cx + 7.0, y: mid_y },
                &b,
                1.6,
                None,
            );
            rt.DrawLine(
                D2D_POINT_2F { x: cx, y: mid_y - 7.0 },
                D2D_POINT_2F { x: cx, y: mid_y + 7.0 },
                &b,
                1.6,
                None,
            );
        }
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
        let shadow_rc = DipRect::new(rc.x, rc.y + 2.0, rc.w, rc.h);
        self.fill_rrect(shadow_rc, radius, C_STAGE_CARD_SHADOW);
        let fill = if hovered {
            C_STAGE_CARD_HOVER
        } else {
            C_STAGE_CARD_FILL
        };
        let border = if hovered {
            C_TILE_BORDER_HOVER
        } else {
            C_STAGE_CARD_BORDER
        };
        self.fill_and_stroke_rrect(rc, radius, fill, border, 1.0);
        self.draw_top_rim(rc, radius, if hovered { 0.14 } else { 0.09 });
    }

    unsafe fn draw_modal_glass_card(
        &self,
        rc: DipRect,
        radius: f32,
        border_color: D2D1_COLOR_F,
        border_w: f32,
    ) {
        let outer_shadow = DipRect::new(rc.x - 2.0, rc.y + 6.0, rc.w + 4.0, rc.h + 4.0);
        self.fill_rrect(outer_shadow, radius + 2.0, rgba(0x00, 0x00, 0x00, 0.45));
        let fill = if self.glass_backdrop {
            rgba(0x1C, 0x1D, 0x24, 0.94)
        } else {
            rgb(0x1C, 0x1D, 0x24)
        };
        self.fill_and_stroke_rrect(rc, radius, fill, border_color, border_w);
        self.draw_top_rim(rc, radius, 0.16);
    }

    unsafe fn draw_search_pill(&self, rc: DipRect, focused: bool, has_opaque_edit: bool) {
        if focused {
            let halo = DipRect::new(rc.x - 1.5, rc.y - 1.5, rc.w + 3.0, rc.h + 3.0);
            if let Ok(hb) = solid(&self.rt, rgba(0x0A, 0x84, 0xFF, 0.25)) {
                self.rt
                    .DrawRoundedRectangle(&halo.rounded(19.5), &hb, 2.2, None);
            }
        }
        let fill = if has_opaque_edit {
            C_INPUT_BG
        } else {
            C_TILE_REST
        };
        let border = if focused {
            C_BLUE_VIVID
        } else {
            C_TILE_BORDER
        };
        self.fill_and_stroke_rrect(rc, 18.0, fill, border, if focused { 1.3 } else { 1.0 });
    }

    unsafe fn draw_input_box(&self, rc: DipRect, focused: bool, radius: f32) {
        if focused {
            let halo = DipRect::new(rc.x - 1.5, rc.y - 1.5, rc.w + 3.0, rc.h + 3.0);
            if let Ok(hb) = solid(&self.rt, rgba(0x0A, 0x84, 0xFF, 0.25)) {
                self.rt
                    .DrawRoundedRectangle(&halo.rounded(radius + 1.5), &hb, 2.0, None);
            }
        }
        self.fill_and_stroke_rrect(
            rc,
            radius,
            C_INPUT_BG,
            if focused {
                C_BLUE_VIVID
            } else {
                C_INPUT_BORDER
            },
            if focused { 1.3 } else { 1.0 },
        );
    }

    /// Primary Aether Glass pill (`#6EB5FF` fill, `#101114` SemiBold ink).
    unsafe fn draw_accent_pill_button(
        &self,
        rc: DipRect,
        label: &str,
        hovered: bool,
        pressed: bool,
        radius: f32,
    ) {
        let fill = if pressed {
            C_ACCENT_PILL_PRESS
        } else if hovered {
            C_ACCENT_PILL_HOVER
        } else {
            C_ACCENT_PILL
        };
        self.fill_rrect(rc, radius, fill);
        self.draw_top_rim(rc, radius, 0.34);
        self.draw_text(label, &self.formats.body_center_bold, rc, C_ACCENT_INK);
    }

    /// Subtle translucent glass pill button.
    unsafe fn draw_glass_pill_button(
        &self,
        rc: DipRect,
        label: &str,
        hovered: bool,
        pressed: bool,
        radius: f32,
    ) {
        let bg = if pressed {
            rgba(0xFF, 0xFF, 0xFF, 0.13)
        } else if hovered {
            C_TILE_HOVER
        } else {
            C_TILE_REST
        };
        let border = if hovered {
            C_TILE_BORDER_HOVER
        } else {
            C_TILE_BORDER
        };
        self.fill_and_stroke_rrect(rc, radius, bg, border, 1.0);
        self.draw_top_rim(rc, radius, if hovered { 0.14 } else { 0.08 });
        self.draw_text(
            label,
            &self.formats.pill_small,
            rc,
            if hovered {
                C_WHITE
            } else {
                C_TEXT_PRIMARY
            },
        );
    }

    unsafe fn draw_wol_pill_button(&self, rc: DipRect, hovered: bool, pressed: bool) {
        let bg = if pressed {
            C_AMBER_BG_PRESS
        } else if hovered {
            C_AMBER_BG_HOVER
        } else {
            C_AMBER_BG
        };
        self.fill_and_stroke_rrect(
            rc,
            19.0,
            bg,
            if hovered { C_AMBER } else { C_AMBER_BORDER },
            1.0,
        );
        self.draw_text(
            tr("Accendi (WoL)"),
            &self.formats.body_center_bold,
            rc,
            if hovered { C_AMBER } else { C_AMBER_WARM },
        );
    }

    unsafe fn draw_remove_pill_button(&self, rc: DipRect, hovered: bool, pressed: bool) {
        let (bg, border, fg) = if pressed {
            (C_RED_SOFT_BG_HOVER, C_RED_SOFT_BORDER, C_WHITE)
        } else if hovered {
            (C_RED_SOFT_BG, C_RED_SOFT_BORDER, C_RED_SOFT_TEXT)
        } else {
            (C_TILE_REST, C_TILE_BORDER, C_TEXT_SECONDARY)
        };
        self.fill_and_stroke_rrect(rc, 19.0, bg, border, 1.0);
        self.draw_text(tr("Rimuovi"), &self.formats.body_center_bold, rc, fg);
    }

    unsafe fn draw_segmented_pill(&self, rc: DipRect, label: &str, active: bool, hovered: bool) {
        if active {
            self.fill_and_stroke_rrect(
                rc,
                12.0,
                rgba(0xFF, 0xFF, 0xFF, 0.14),
                rgba(0xFF, 0xFF, 0xFF, 0.16),
                1.0,
            );
            self.draw_text(label, &self.formats.body_center_bold, rc, C_WHITE);
        } else {
            if hovered {
                self.fill_rrect(rc, 12.0, rgba(0xFF, 0xFF, 0xFF, 0.06));
            }
            self.draw_text(
                label,
                &self.formats.body_center_bold,
                rc,
                if hovered {
                    C_TEXT_PRIMARY
                } else {
                    C_TEXT_SECONDARY
                },
            );
        }
    }

    unsafe fn draw_settings_pill(&self, rc: DipRect, label: &str, active: bool, hovered: bool) {
        if active {
            self.fill_and_stroke_rrect(
                rc,
                12.0,
                rgba(0xFF, 0xFF, 0xFF, 0.14),
                rgba(0xFF, 0xFF, 0xFF, 0.16),
                0.95,
            );
            self.draw_text(label, &self.formats.pill_small, rc, C_WHITE);
        } else {
            if hovered {
                self.fill_rrect(rc, 12.0, rgba(0xFF, 0xFF, 0xFF, 0.06));
            }
            self.draw_text(
                label,
                &self.formats.pill_small,
                rc,
                if hovered {
                    C_TEXT_PRIMARY
                } else {
                    C_TEXT_SECONDARY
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
        let (bg, border, fg) = if disabled {
            (rgba(0xFF, 0xFF, 0xFF, 0.03), C_HAIRLINE, C_TEXT_MUTED)
        } else if pressed {
            (rgba(0xFF, 0xFF, 0xFF, 0.13), C_TILE_BORDER_HOVER, C_WHITE)
        } else if hovered {
            (C_TILE_HOVER, C_TILE_BORDER_HOVER, C_WHITE)
        } else {
            (C_TILE_REST, C_TILE_BORDER, C_TEXT_PRIMARY)
        };
        let r = (rc.h * 0.5).min(16.0);
        self.fill_and_stroke_rrect(rc, r, bg, border, 1.0);
        if !disabled {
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
        let bg = if pressed {
            rgba(0x0A, 0x84, 0xFF, 0.28)
        } else if hovered {
            C_ACCENT_BG_HOVER
        } else {
            C_ACCENT_BG
        };
        let r = (rc.h * 0.5).min(16.0);
        self.fill_and_stroke_rrect(
            rc,
            r,
            bg,
            if hovered {
                C_ACCENT_PILL
            } else {
                C_ACCENT_BORDER
            },
            1.0,
        );
        self.draw_text(
            label,
            &self.formats.pill_small,
            rc,
            if hovered { C_WHITE } else { C_ACCENT_PILL },
        );
    }

    unsafe fn draw_danger_button(&self, rc: DipRect, label: &str, hovered: bool, pressed: bool) {
        let bg = if pressed {
            rgba(0xFF, 0x45, 0x3A, 0.30)
        } else if hovered {
            C_RED_SOFT_BG_HOVER
        } else {
            C_RED_SOFT_BG
        };
        let r = (rc.h * 0.5).min(21.0);
        self.fill_and_stroke_rrect(
            rc,
            r,
            bg,
            if hovered {
                C_RED_DISCONNECT
            } else {
                C_RED_SOFT_BORDER
            },
            1.0,
        );
        self.draw_text(
            label,
            &self.formats.body_center_bold,
            rc,
            if hovered { C_WHITE } else { C_RED_SOFT_TEXT },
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
        let (bg, border, fg) = if disabled {
            (rgba(0xFF, 0xFF, 0xFF, 0.03), C_HAIRLINE, C_TEXT_MUTED)
        } else if pressed {
            (rgba(0xFF, 0xFF, 0xFF, 0.13), C_TILE_BORDER_HOVER, C_WHITE)
        } else if hovered {
            (C_TILE_HOVER, C_TILE_BORDER_HOVER, C_WHITE)
        } else {
            (C_TILE_REST, C_TILE_BORDER, C_TEXT_PRIMARY)
        };
        let r = (rc.h * 0.5).min(15.0);
        self.fill_and_stroke_rrect(rc, r, bg, border, 1.0);
        self.draw_text(label, &self.formats.pill_small, rc, fg);
    }

    unsafe fn draw_scrollbar(&self, viewport: DipRect, scroll_y: f32, max_scroll: f32) {
        if max_scroll <= 0.5 {
            return;
        }
        let track = DipRect::new(
            viewport.x + viewport.w + 8.0,
            viewport.y + 4.0,
            4.0,
            viewport.h - 8.0,
        );
        self.fill_rrect(track, 2.0, rgba(0xFF, 0xFF, 0xFF, 0.08));
        let ratio = (viewport.h / (viewport.h + max_scroll)).clamp(0.18, 0.88);
        let thumb_h = (track.h * ratio).max(24.0);
        let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_y = track.y + (track.h - thumb_h) * frac;
        self.fill_rrect(
            DipRect::new(track.x, thumb_y, track.w, thumb_h),
            2.0,
            rgba(0x6E, 0xB5, 0xFF, 0.55),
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

    unsafe fn draw_icon_pencil(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx - 3.6,
                y: cy + 3.4,
            },
            D2D_POINT_2F {
                x: cx + 3.0,
                y: cy - 3.2,
            },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx + 1.6,
                y: cy - 4.4,
            },
            D2D_POINT_2F {
                x: cx + 4.4,
                y: cy - 1.8,
            },
            &b,
            1.4,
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

unsafe fn horizontal_gradient(
    rt: &ID2D1DCRenderTarget,
    rc: DipRect,
    left: D2D1_COLOR_F,
    right: D2D1_COLOR_F,
) -> windows::core::Result<ID2D1Brush> {
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: left,
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: right,
        },
    ];
    let col = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: D2D_POINT_2F { x: rc.x, y: rc.y },
        endPoint: D2D_POINT_2F {
            x: rc.x + rc.w,
            y: rc.y,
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
            13.5,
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

fn peer_name_matches_active(active: &str, title: &str) -> bool {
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
    }

    #[test]
    fn sidebar_layout_device_tiles_and_bottom_nav_never_overlap() {
        for ch in [DASHBOARD_MIN_H as f32, DASHBOARD_H as f32, 960.0] {
            for has_upd in [false, true] {
                let lay = compute_sidebar_layout(ch, has_upd);
                let mut parts = vec![
                    lay.icon,
                    lay.brand_title,
                    lay.status_pill,
                    lay.list_viewport,
                    lay.add_btn,
                    lay.nav_items[0],
                    lay.nav_items[1],
                    lay.nav_items[2],
                ];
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
                // Sidebar scroll bounds grow cleanly once device tiles exceed viewport height
                assert!(compute_sidebar_max_scroll(0, ch, has_upd) <= 0.0);
                assert!(compute_sidebar_max_scroll(2, ch, has_upd) <= 0.0);
                assert!(compute_sidebar_max_scroll(12, ch, has_upd) > 100.0);
            }
        }
    }

    #[test]
    fn hero_card_and_quick_controls_fit_cleanly_at_min_and_default_sizes() {
        for (cw, ch) in [
            (DASHBOARD_MIN_W as f32, DASHBOARD_MIN_H as f32),
            (DASHBOARD_W as f32, DASHBOARD_H as f32),
            (1600.0, 960.0),
        ] {
            let vp = home_stage_viewport(cw, ch);
            let hero = compute_hero_card_layout(vp.x, vp.y, vp.w);
            let quick = compute_quick_controls_layout(
                vp.x,
                hero.card.y + hero.card.h + HERO_QUICK_GAP,
                vp.w,
            );

            // Both Hero Card and Quick Controls Card fit inside viewport with ZERO vertical scroll
            assert!(quick.card.y + quick.card.h <= vp.y + vp.h + 0.5);
            assert!(
                compute_home_max_scroll(HomeScrollMetrics {
                    canvas_w: cw,
                    canvas_h: ch,
                    ..HomeScrollMetrics::default()
                }) <= 0.0
            );

            // Hero diagram elements are strictly disjoint
            assert!(hero.line_x1 > hero.line_x0 + 60.0);
            assert!(intersect_rects(hero.this_pc_name, hero.target_name).is_none());
            assert!(intersect_rects(hero.this_pc_sub, hero.target_sub).is_none());
            assert!(hero.this_pc_sub.y + hero.this_pc_sub.h < hero.divider_y);
            assert!(hero.action_y > hero.divider_y);
            assert!(hero.action_y + hero.action_h < hero.card.y + hero.card.h);

            // Hero action bar pills (Connetti + Accendi (WoL) + Rimuovi) never overlap even at min width
            let btn_connect = DipRect::new(hero.card.x + 20.0, hero.action_y, 136.0, hero.action_h);
            let btn_wol = DipRect::new(btn_connect.x + btn_connect.w + 10.0, hero.action_y, 146.0, hero.action_h);
            let btn_remove = DipRect::new(
                hero.card.x + hero.card.w - 20.0 - 104.0,
                hero.action_y,
                104.0,
                hero.action_h,
            );
            assert!(intersect_rects(btn_connect, btn_wol).is_none());
            assert!(intersect_rects(btn_wol, btn_remove).is_none());

            // Quick Controls 3 rows (46 DIP each), 38x22 switch, 3 segmented quality pills & Tag actions
            for r in quick.rows {
                assert!((r.h - 46.0).abs() < 1e-4);
            }
            assert!((quick.visibility_switch.w - 38.0).abs() < 1e-4);
            assert!((quick.visibility_switch.h - 22.0).abs() < 1e-4);
            assert!(intersect_rects(quick.quality_pills[0], quick.quality_pills[1]).is_none());
            assert!(intersect_rects(quick.quality_pills[1], quick.quality_pills[2]).is_none());
            let row2_parts = [
                quick.tag_title,
                quick.tag_value,
                quick.btn_copy_tag,
                quick.btn_show_qr,
            ];
            for i in 0..row2_parts.len() {
                assert!(row2_parts[i].x >= quick.card.x);
                assert!(row2_parts[i].x + row2_parts[i].w <= quick.card.x + quick.card.w);
                for j in (i + 1)..row2_parts.len() {
                    assert!(intersect_rects(row2_parts[i], row2_parts[j]).is_none());
                }
            }
        }
    }

    #[test]
    fn search_pill_and_pending_friend_banners_stay_responsive_without_overlap() {
        for cw in [DASHBOARD_MIN_W as f32, DASHBOARD_W as f32, 1600.0] {
            let (sx, sw) = stage_content_bounds(cw);
            let ref_rc = search_refresh_rect(cw);
            for exp in [0.0_f32, 1.0_f32] {
                let s_box = search_box_rect(cw, exp);
                let s_clr = search_clear_rect(cw, exp);
                assert!(s_box.x > sx + 150.0, "search pill overlaps stage title at cw={cw}");
                assert!(intersect_rects(s_box, ref_rc).is_none());
                assert!(s_clr.x >= s_box.x && s_clr.x + s_clr.w <= s_box.x + s_box.w);
                for has_q in [false, true] {
                    let (ex, ey, ew, eh) = search_edit_box_dip(cw, exp, has_q);
                    assert!((ex as f32) > s_box.x);
                    assert!((ey as f32) > s_box.y);
                    assert!(((ex + ew) as f32) < s_box.x + s_box.w);
                    assert!(((ey + eh) as f32) < s_box.y + s_box.h);
                }
            }

            let req_card = DipRect::new(sx, 140.0, sw, PENDING_FRIEND_CARD_H);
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
        let rows = advanced_video_rows_spec(&defaults, 1, 0);
        assert_eq!(rows.len(), SETTINGS_VIDEO_ROW_COUNT);
        let hits: Vec<DashboardHit> = rows
            .iter()
            .flat_map(|r| r.options.iter().map(|o| o.hit))
            .collect();
        for expected in [
            DashboardHit::QualityProfile(0),
            DashboardHit::QualityProfile(1),
            DashboardHit::QualityProfile(2),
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
        assert!(compute_settings_max_scroll(false, 0, cw, ch) <= 0.0);
        assert!(compute_settings_max_scroll(true, 0, cw, ch) > 500.0);
        assert!(
            compute_settings_max_scroll(true, 2, cw, ch)
                > compute_settings_max_scroll(true, 0, cw, ch)
        );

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
        assert!(anim.set_search_expanded(true, t0));
        assert!(anim.trigger_hover(true, true, t0));
        assert!(anim.trigger_press(true, t0));
        anim.trigger_modal_enter(t0);
        anim.trigger_toast_enter(t0);
        assert!(anim.is_animating());

        assert!(anim.step(t0 + Duration::from_millis(60)));
        assert!(anim.search_expand_t > 0.0 && anim.search_expand_t < 1.0);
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
}
