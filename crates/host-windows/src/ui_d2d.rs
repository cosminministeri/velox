//! Hardware-accelerated Direct2D + DirectWrite UI renderer for Velox Desktop (`Velox.exe`).
//!
//! Obsidian Glass Studio v0.22.0 flagship redesign (`860 × 560` DIPs, Deep Obsidian `#060A14`):
//! - Atmospheric Obsidian canvas (`#060A14 → #09101F → #050811`) with dual radial aurora blooms
//! - Translucent frosted glass cards (`#0D1526`, ~92% alpha) with 1px specular top-rim highlights
//! - Clean 2-view zero-friction navigation (`NavView::Home` & `NavView::Settings`)
//! - Two-zone "Questo PC" hero strip (clickable monospace `#XXXXX` tag chip, modern `Pronto ON/OFF` pill, luminous `QR Code`)
//! - Elevated Spotlight search bar (`Ctrl+K`) + circular refresh pill + 2-column device grid with platform medallions
//! - Ordered Settings view with collapsible `▸ Avanzate` accordion (including 1-click Virtual Display install)
//! - Single-source-of-truth DIP hit-testing (`HitRegion`) and DPI scaling (100%..200%).

#![cfg(windows)]

use std::ffi::c_void;

use velox_core::protocol::ChromaMode;
use velox_core::qr::QrCode;
use velox_core::settings::{GraphicsEngine, KvmEdge, ResolutionMode, VeloxSettings};

use crate::i18n::{pick, tr, UiLanguage};
use windows::core::PCWSTR;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1LinearGradientBrush,
    ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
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
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};

// ── Canvas & Layout Constants (DIPs) ──────────────────────────────────────────────────────────

pub const DASHBOARD_W: i32 = 860;
pub const DASHBOARD_H: i32 = 560;
pub const PAD_X: f32 = 24.0;
pub const CONTENT_W: f32 = 812.0;
pub const HEADER_H: f32 = 58.0;

/// Top header action buttons (single source of truth in DIPs).
pub const RECT_BTN_SETTINGS: DipRect = DipRect::new(700.0, 13.0, 136.0, 32.0);
pub const RECT_BTN_UPDATE_HEADER: DipRect = DipRect::new(506.0, 13.0, 184.0, 32.0);
pub const RECT_BTN_BACK: DipRect = DipRect::new(24.0, 13.0, 108.0, 32.0);

/// Compact "Questo PC" two-zone hero strip directly below header (`y: 68..144`, `76 DIP`).
pub const STRIP_RECT: DipRect = DipRect::new(PAD_X, 68.0, CONTENT_W, 76.0);
pub const RECT_BTN_RENAME: DipRect = DipRect::new(298.0, 87.0, 80.0, 24.0);
pub const RECT_BTN_COPY_MY_TAG: DipRect = DipRect::new(42.0, 115.0, 272.0, 22.0);
pub const RECT_TOGGLE_READY: DipRect = DipRect::new(592.0, 88.0, 102.0, 36.0);
pub const RECT_BTN_QR: DipRect = DipRect::new(708.0, 88.0, 114.0, 36.0);

/// Optional active connected-client banner (`y: 152..192`, `40 DIP`, shown only when connected).
pub const ACTIVE_BANNER_RECT: DipRect = DipRect::new(PAD_X, 152.0, CONTENT_W, 40.0);
pub const RECT_BTN_KICK_ACTIVE: DipRect = DipRect::new(704.0, 158.0, 120.0, 28.0);

/// Device grid geometry (`2 cols × 3 visible rows` when idle).
pub const CARD_W: f32 = 398.0;
pub const CARD_H: f32 = 94.0;
pub const CARD_GAP_X: f32 = 16.0;
pub const CARD_GAP_Y: f32 = 12.0;
pub const GRID_BOTTOM_Y: f32 = 524.0;

/// Centered QR Code & Access Code overlay modal inside the main `860 × 560` canvas.
pub const QR_MODAL_RECT: DipRect = DipRect::new(190.0, 24.0, 480.0, 512.0);
pub const QR_INFO_BOX_RECT: DipRect = DipRect::new(214.0, 320.0, 432.0, 98.0);
pub const QR_COPY_TAG_BTN_RECT: DipRect = DipRect::new(214.0, 428.0, 138.0, 36.0);
pub const QR_COPY_CODE_BTN_RECT: DipRect = DipRect::new(361.0, 428.0, 138.0, 36.0);
pub const QR_COPY_LINK_BTN_RECT: DipRect = DipRect::new(508.0, 428.0, 138.0, 36.0);
pub const QR_CLOSE_BTN_RECT: DipRect = DipRect::new(362.0, 476.0, 136.0, 36.0);

/// Centered In-App Approval overlay modal (`480 × 360` DIP) inside the `860 × 560` canvas.
pub const APPROVAL_MODAL_RECT: DipRect = DipRect::new(190.0, 100.0, 480.0, 360.0);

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
        // Reserve guaranteed generous width for `location_pill` first so network provenance
        // (LAN / Tailscale / WAN) is NEVER truncated behind `from_name` or squeezed by a long tag.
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

/// Direct Tag Search & Universal Connect banners inside the Home scrollable viewport.
const TAG_CTA_BANNER_H: f32 = 64.0;
const TAG_CTA_BANNER_GAP: f32 = 12.0;
const SECTION_HEADER_H: f32 = 22.0;
const PENDING_FRIEND_CARD_H: f32 = 78.0;
const PENDING_FRIEND_CARD_GAP: f32 = 8.0;
const CLOUD_RESULT_ROW_H: f32 = 62.0;
const CLOUD_RESULT_ROW_GAP: f32 = 8.0;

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
    PendingFriendCardLayout {
        badge: DipRect::new(rc.x + 14.0, rc.y + 10.0, 140.0, 20.0),
        code_pill: DipRect::new(rc.x + 162.0, rc.y + 10.0, 156.0, 20.0),
        name_line: DipRect::new(rc.x + 14.0, rc.y + 34.0, 484.0, 20.0),
        tag_line: DipRect::new(rc.x + 14.0, rc.y + 54.0, 484.0, 18.0),
        btn_always: DipRect::new(rc.x + 510.0, rc.y + 23.0, 118.0, 32.0),
        btn_ask: DipRect::new(rc.x + 636.0, rc.y + 23.0, 84.0, 32.0),
        btn_deny: DipRect::new(rc.x + 728.0, rc.y + 23.0, 70.0, 32.0),
    }
}

/// Scrollable Settings viewport (`y: 68..544`).
pub const SETTINGS_VIEWPORT: DipRect = DipRect::new(PAD_X, 68.0, CONTENT_W, 476.0);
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

fn install_virtual_display_btn_rect(vp_x: f32, net_card_y: f32) -> DipRect {
    let row_y = net_card_y + 34.0 + 10.0 * SETTINGS_NET_ROW_H;
    DipRect::new(vp_x + CONTENT_W - 220.0, row_y + 11.0, 204.0, 32.0)
}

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

/// Returns the Y coordinate of the Home search bar in DIPs.
pub const fn search_bar_y(has_active_client: bool) -> f32 {
    if has_active_client {
        202.0
    } else {
        156.0
    }
}

/// Outer rounded rect of the Home search input box (excluding `Codice / Link` and refresh buttons).
pub const fn search_box_rect(has_active_client: bool) -> DipRect {
    DipRect::new(PAD_X, search_bar_y(has_active_client), 632.0, 44.0)
}

/// Inner DIP box for the single native Win32 dark `EDIT` search input on Home.
pub const fn search_edit_box_dip(has_active_client: bool, has_query: bool) -> (i32, i32, i32, i32) {
    let y = search_bar_y(has_active_client) as i32;
    let w = if has_query { 558 } else { 588 };
    (58, y + 6, w, 32)
}

/// Clear (`×`) button rect inside the Home search bar (rendered only when query is non-empty).
pub const fn search_clear_rect(has_active_client: bool) -> DipRect {
    DipRect::new(622.0, search_bar_y(has_active_client) + 9.0, 26.0, 26.0)
}

/// Compact `Codice / Link` button rect between the Home search bar and the Refresh button.
pub const fn search_code_link_rect(has_active_client: bool) -> DipRect {
    DipRect::new(666.0, search_bar_y(has_active_client), 116.0, 44.0)
}

/// Refresh (`↻`) button rect to the right of the Home search bar.
pub const fn search_refresh_rect(has_active_client: bool) -> DipRect {
    DipRect::new(792.0, search_bar_y(has_active_client), 44.0, 44.0)
}

/// Device grid clip viewport in DIPs.
pub const fn grid_viewport(has_active_client: bool) -> DipRect {
    let y = search_bar_y(has_active_client) + 56.0;
    DipRect::new(PAD_X, y, CONTENT_W, GRID_BOTTOM_Y - y)
}

/// Parameters describing dynamic vertical sections inside the Home scrollable area.
#[derive(Debug, Clone, Copy, Default)]
pub struct HomeScrollMetrics {
    pub card_count: usize,
    pub has_active_client: bool,
    pub has_universal_cta: bool,
    pub pending_friend_count: usize,
    pub cloud_search_count: usize,
    pub cloud_search_loading: bool,
    pub has_tag_cta: bool,
}

/// Computes maximum vertical scroll offset in DIPs for the unified Home scrollable viewport.
pub fn compute_home_max_scroll(m: HomeScrollMetrics) -> f32 {
    let mut total_h = 0.0_f32;
    let mut has_upper_section = false;

    if m.has_universal_cta {
        total_h += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
        has_upper_section = true;
    }
    if m.pending_friend_count > 0 {
        total_h += SECTION_HEADER_H
            + (m.pending_friend_count as f32) * PENDING_FRIEND_CARD_H
            + (m.pending_friend_count.saturating_sub(1) as f32) * PENDING_FRIEND_CARD_GAP
            + TAG_CTA_BANNER_GAP;
        has_upper_section = true;
    }
    if m.cloud_search_count > 0 {
        total_h += SECTION_HEADER_H
            + (m.cloud_search_count as f32) * CLOUD_RESULT_ROW_H
            + (m.cloud_search_count.saturating_sub(1) as f32) * CLOUD_RESULT_ROW_GAP
            + TAG_CTA_BANNER_GAP;
        has_upper_section = true;
    } else if m.cloud_search_loading {
        total_h += SECTION_HEADER_H + 40.0 + TAG_CTA_BANNER_GAP;
        has_upper_section = true;
    }
    if m.has_tag_cta {
        total_h += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
        has_upper_section = true;
    }
    if m.card_count > 0 {
        if has_upper_section {
            total_h += SECTION_HEADER_H;
        }
        let rows = m.card_count.div_ceil(2) as f32;
        total_h += rows * CARD_H + (rows - 1.0).max(0.0) * CARD_GAP_Y;
    }

    let viewport_h = grid_viewport(m.has_active_client).h.max(1.0);
    (total_h - viewport_h).max(0.0)
}

/// Computes maximum vertical scroll offset in DIPs for `card_count` items in the 2-column grid.
#[cfg(test)]
pub fn compute_grid_max_scroll(card_count: usize, has_active_client: bool) -> f32 {
    compute_home_max_scroll(HomeScrollMetrics {
        card_count,
        has_active_client,
        ..HomeScrollMetrics::default()
    })
}

/// Computes maximum vertical scroll offset in DIPs for the Settings page.
pub fn compute_settings_max_scroll(show_advanced: bool, guest_count: usize) -> f32 {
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
    (total_h - SETTINGS_VIEWPORT.h).max(0.0)
}

// ── Palette ("Obsidian Glass Studio" — Deep Obsidian + Frosted Glass + Cyan→Hyper Blue) ───────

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

const C_BG_MAIN: D2D1_COLOR_F = rgb(0x06, 0x0A, 0x14);
const C_BG_MID: D2D1_COLOR_F = rgb(0x09, 0x10, 0x1F);
const C_BG_DEEP: D2D1_COLOR_F = rgb(0x05, 0x08, 0x11);
const C_BG_HEADER: D2D1_COLOR_F = rgba(0x07, 0x0D, 0x1B, 0.84);
const C_DIVIDER: D2D1_COLOR_F = rgba(0x1E, 0x2E, 0x4A, 0.85);

const C_CARD_TOP: D2D1_COLOR_F = rgba(0x0F, 0x18, 0x2B, 0.92);
const C_CARD_BOT: D2D1_COLOR_F = rgba(0x0B, 0x12, 0x21, 0.94);
const C_CARD_HOVER_TOP: D2D1_COLOR_F = rgba(0x13, 0x1F, 0x36, 0.95);
const C_CARD_HOVER_BOT: D2D1_COLOR_F = rgba(0x0E, 0x17, 0x2A, 0.96);
const C_CARD_BORDER: D2D1_COLOR_F = rgb(0x1E, 0x2E, 0x4A);
const C_CARD_BORDER_HOVER: D2D1_COLOR_F = rgb(0x28, 0x45, 0x6E);
const C_CARD_SHADOW: D2D1_COLOR_F = rgba(0x00, 0x00, 0x00, 0.30);

// Pixel-matched to native Win32 dark EDIT brush (`tray.rs::COL_INPUT_BG = #0D1524`)
const C_INPUT_BG: D2D1_COLOR_F = rgb(0x0D, 0x15, 0x24);
const C_INPUT_BORDER: D2D1_COLOR_F = rgb(0x1E, 0x2E, 0x4A);
const C_TRACK_BG: D2D1_COLOR_F = rgba(0x07, 0x0C, 0x17, 0.92);

const C_BTN_SEC: D2D1_COLOR_F = rgba(0x11, 0x1B, 0x30, 0.92);
const C_BTN_SEC_HOVER: D2D1_COLOR_F = rgba(0x19, 0x27, 0x42, 0.96);
const C_BTN_SEC_PRESS: D2D1_COLOR_F = rgba(0x0C, 0x14, 0x24, 0.96);

const C_CYAN: D2D1_COLOR_F = rgb(0x00, 0xD4, 0xFF);
const C_CYAN_BRIGHT: D2D1_COLOR_F = rgb(0x67, 0xE8, 0xF9);
const C_SKY: D2D1_COLOR_F = rgb(0x0E, 0xA5, 0xE9);
const C_SKY_DEEP: D2D1_COLOR_F = rgb(0x02, 0x84, 0xC7);
const C_HYPER_BLUE: D2D1_COLOR_F = rgb(0x25, 0x63, 0xEB);
const C_BLUE_BRIGHT: D2D1_COLOR_F = rgb(0x3B, 0x82, 0xF6);
const C_HYPER_BLUE_DEEP: D2D1_COLOR_F = rgb(0x1D, 0x4E, 0xD8);
const C_CYAN_BG: D2D1_COLOR_F = rgba(0x08, 0x24, 0x38, 0.88);
const C_CYAN_BG_HOVER: D2D1_COLOR_F = rgba(0x0D, 0x34, 0x50, 0.94);
const C_CYAN_BORDER: D2D1_COLOR_F = rgb(0x1B, 0x5E, 0x82);

const C_EMERALD: D2D1_COLOR_F = rgb(0x34, 0xD3, 0x99);
const C_EMERALD_BRIGHT: D2D1_COLOR_F = rgb(0x6E, 0xE7, 0xB7);
const C_EMERALD_BG: D2D1_COLOR_F = rgba(0x07, 0x2B, 0x22, 0.90);
const C_EMERALD_BORDER: D2D1_COLOR_F = rgb(0x14, 0x66, 0x50);

const C_AMBER: D2D1_COLOR_F = rgb(0xFB, 0xBF, 0x24);
const C_AMBER_BG: D2D1_COLOR_F = rgba(0x2A, 0x1E, 0x08, 0.90);
const C_AMBER_BG_HOVER: D2D1_COLOR_F = rgba(0x3D, 0x2C, 0x0C, 0.95);
const C_AMBER_BG_PRESS: D2D1_COLOR_F = rgba(0x20, 0x16, 0x06, 0.95);
const C_AMBER_BORDER: D2D1_COLOR_F = rgb(0x69, 0x49, 0x0F);

const C_ROSE: D2D1_COLOR_F = rgb(0xF4, 0x3F, 0x5E);
const C_ROSE_TEXT: D2D1_COLOR_F = rgb(0xFD, 0xA4, 0xAF);
const C_ROSE_BG: D2D1_COLOR_F = rgba(0x2C, 0x11, 0x1C, 0.90);
const C_ROSE_BG_HOVER: D2D1_COLOR_F = rgba(0x43, 0x18, 0x28, 0.96);
const C_ROSE_BORDER: D2D1_COLOR_F = rgb(0x88, 0x26, 0x3B);

// Platform medallion gradients (PC = cyan-teal, Android = violet-indigo)
const C_PC_GRAD_TOP: D2D1_COLOR_F = rgba(0x06, 0xB6, 0xD4, 0.28);
const C_PC_GRAD_BOT: D2D1_COLOR_F = rgba(0x0D, 0x94, 0x88, 0.34);
const C_PC_BORDER: D2D1_COLOR_F = rgba(0x22, 0xD3, 0xEE, 0.42);
const C_PC_OFF_TOP: D2D1_COLOR_F = rgba(0x0A, 0x2A, 0x38, 0.65);
const C_PC_OFF_BOT: D2D1_COLOR_F = rgba(0x09, 0x1F, 0x29, 0.65);
const C_ANDROID_GRAD_TOP: D2D1_COLOR_F = rgba(0x8B, 0x5C, 0xF6, 0.30);
const C_ANDROID_GRAD_BOT: D2D1_COLOR_F = rgba(0x4F, 0x46, 0xE5, 0.34);
const C_ANDROID_BORDER: D2D1_COLOR_F = rgba(0xA7, 0x8B, 0xFA, 0.45);
const C_ANDROID_FG: D2D1_COLOR_F = rgb(0xC4, 0xB5, 0xFD);
const C_ANDROID_OFF_TOP: D2D1_COLOR_F = rgba(0x23, 0x18, 0x40, 0.65);
const C_ANDROID_OFF_BOT: D2D1_COLOR_F = rgba(0x16, 0x14, 0x33, 0.65);

const C_TEXT_PRIMARY: D2D1_COLOR_F = rgb(0xF8, 0xFA, 0xFC);
const C_TEXT_SECONDARY: D2D1_COLOR_F = rgb(0x94, 0xA3, 0xB8);
const C_TEXT_MUTED: D2D1_COLOR_F = rgb(0x64, 0x74, 0x8B);

const C_WHITE: D2D1_COLOR_F = rgb(0xFF, 0xFF, 0xFF);
const C_BLACK: D2D1_COLOR_F = rgb(0x00, 0x00, 0x00);

// ── Public Data Models & Hit-Testing ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavView {
    Home,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardHit {
    NavSelect(NavView),
    RenameThisPc,
    CopyMyTag,
    ToggleAcceptingConnections,
    OpenQrModal,
    QrCopyTag,
    QrCopyCode,
    QrCopyLink,
    CloseQrModal,
    ModalBackdropConsume,
    KickActiveClient,
    FocusSearch,
    ClearSearch,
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
    QualityProfile(usize), // 0 = 4G 720p, 1 = Auto 1080p, 2 = Ultra 1440p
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

/// Resolves the top-most hit target under `(dip_x, dip_y)` (later regions win so buttons inside
/// cards or modals take priority over parent surfaces).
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

/// Clean Home device card view-model.
#[derive(Debug, Clone)]
pub struct DeviceCardVm {
    pub index: usize,
    pub title: String,
    pub user_tag: Option<String>,
    pub icon: DeviceIconKind,
    pub online: bool,
    pub saved: bool,
    /// `true` ONLY when this saved device is currently Offline and has a stored LAN MAC for 1-tap WoL.
    pub can_wake: bool,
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
    pub active_view: NavView,
    pub version_tag: String,
    pub device_name: String,
    pub accepting_connections: bool,
    pub active_client_name: Option<String>,
    pub search_query: String,
    pub search_focused: bool,
    pub universal_connect_cta: Option<UniversalConnectCtaVm>,
    pub search_tag_cta: Option<String>,
    pub pending_cloud_friends: Vec<PendingCloudFriendVm>,
    pub cloud_search_results: Vec<CloudSearchResultVm>,
    pub cloud_search_loading: bool,
    pub show_qr_modal: bool,
    pub qr_code: Option<QrCode>,
    pub qr_error: Option<String>,
    pub qr_access_code: String,
    pub qr_feedback: String,
    pub qr_feedback_is_err: bool,
    pub pending_approval: Option<PendingApprovalVm>,
    /// Shown in the Home header ONLY when an update is available or actively downloading.
    pub header_update_label: Option<String>,
    pub header_update_clickable: bool,
    /// Used inside Settings → Generale → Aggiornamenti.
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
    pub show_advanced_settings: bool,
    pub settings_scroll_y: f32,
    pub selected_quality: usize, // 0 = 4G 720p, 1 = Auto 1080p, 2 = Ultra 1440p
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
        pick(format!("Attuale: {mbps} Mbps"), format!("Current: {mbps} Mbps"))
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
                    label: "4G 720p",
                    weight: 1.0,
                    hit: DashboardHit::QualityProfile(0),
                    active: selected_quality == 0,
                },
                SettingOptionSpec {
                    label: "Auto 1080p",
                    weight: 1.2,
                    hit: DashboardHit::QualityProfile(1),
                    active: selected_quality == 1,
                },
                SettingOptionSpec {
                    label: "Ultra 1440p",
                    weight: 1.2,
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
    h1: IDWriteTextFormat,
    h2_center: IDWriteTextFormat,
    title_center: IDWriteTextFormat,
    security_code_big: IDWriteTextFormat,
    section: IDWriteTextFormat,
    device_name: IDWriteTextFormat,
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
    width: i32,
    height: i32,
}

impl DibDoubleBuffer {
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
        self.width = width;
        self.height = height;
        Some(self.dc)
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
    formats: TextFormats,
    dpi: u32,
    buf: DibDoubleBuffer,
}

impl D2dUiRenderer {
    pub fn new(dpi: u32) -> Result<Self, String> {
        let safe_dpi = dpi.clamp(96, 384);
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory: {e}"))?;

            let rt = create_dc_render_target(&d2d_factory, safe_dpi)?;
            let formats = build_text_formats(&dwrite)?;

            Ok(Self {
                d2d_factory,
                rt,
                formats,
                dpi: safe_dpi,
                buf: DibDoubleBuffer::new(),
            })
        }
    }

    /// Renders the complete Dashboard frame to `screen_dc` and returns `Some(hits)` on success.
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
                    if let Ok(new_rt) = create_dc_render_target(&self.d2d_factory, self.dpi) {
                        self.rt = new_rt;
                        continue;
                    }
                }
                return None;
            }
            let mut hits = Vec::with_capacity(48);
            self.rt.BeginDraw();
            self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.rt
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
            self.rt.Clear(Some(&C_BG_MAIN));
            self.draw_dashboard_scene(vm, &mut hits);
            if self.rt.EndDraw(None, None).is_ok() {
                let _ = BitBlt(screen_dc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                return Some(hits);
            }
            if let Ok(new_rt) = create_dc_render_target(&self.d2d_factory, self.dpi) {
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
                    if let Ok(new_rt) = create_dc_render_target(&self.d2d_factory, self.dpi) {
                        self.rt = new_rt;
                        continue;
                    }
                }
                return None;
            }
            let mut hits = Vec::with_capacity(14);
            self.rt.BeginDraw();
            self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.rt
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
            self.rt.Clear(Some(&C_BG_MAIN));
            self.draw_modal_scene(vm, &mut hits);
            if self.rt.EndDraw(None, None).is_ok() {
                let _ = BitBlt(screen_dc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                return Some(hits);
            }
            if let Ok(new_rt) = create_dc_render_target(&self.d2d_factory, self.dpi) {
                self.rt = new_rt;
            } else {
                return None;
            }
        }
        None
    }

    // ── Main Dashboard Scene ──────────────────────────────────────────────────────────────────

    unsafe fn draw_obsidian_canvas(&self, w: f32, h: f32) {
        let full = DipRect::new(0.0, 0.0, w, h);
        if let Ok(bg_grad) = vertical_gradient_3(&self.rt, full, C_BG_MAIN, C_BG_MID, 0.50, C_BG_DEEP)
        {
            self.rt.FillRectangle(&full.to_d2d(), &bg_grad);
        }
        // Dual discrete top aurora blooms (soft electric cyan top-left + muted indigo top-right)
        self.fill_radial_glow(
            w * 0.16,
            26.0,
            w * 0.40,
            175.0,
            rgba(0x00, 0xD4, 0xFF, 0.11),
            rgba(0x00, 0xD4, 0xFF, 0.0),
        );
        self.fill_radial_glow(
            w * 0.85,
            34.0,
            w * 0.38,
            170.0,
            rgba(0x63, 0x66, 0xF1, 0.10),
            rgba(0x63, 0x66, 0xF1, 0.0),
        );
    }

    unsafe fn draw_dashboard_scene(
        &self,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        self.draw_obsidian_canvas(DASHBOARD_W as f32, DASHBOARD_H as f32);

        match vm.active_view {
            NavView::Home => {
                self.draw_home_scene(vm, hits);
                if vm.show_qr_modal && vm.pending_approval.is_none() {
                    self.draw_qr_overlay_modal(vm, hits);
                }
            }
            NavView::Settings => {
                self.draw_settings_scene(vm, hits);
            }
        }

        if let Some(ref approval) = vm.pending_approval {
            self.draw_pending_approval_modal(approval, vm, hits);
        }
    }

    // ── Home View (Zero-Friction, Obsidian Glass Studio) ──────────────────────────────────────

    unsafe fn draw_home_scene(
        &self,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;

        // 1. Frosted Glass Header (`58 DIP`)
        if let Ok(hb) = solid(rt, C_BG_HEADER) {
            rt.FillRectangle(
                &DipRect::new(0.0, 0.0, DASHBOARD_W as f32, HEADER_H).to_d2d(),
                &hb,
            );
        }
        if let Ok(db) = solid(rt, C_DIVIDER) {
            rt.DrawLine(
                D2D_POINT_2F { x: 0.0, y: HEADER_H },
                D2D_POINT_2F {
                    x: DASHBOARD_W as f32,
                    y: HEADER_H,
                },
                &db,
                1.0,
                None,
            );
        }

        // Left: Velox Emblem with soft ambient glow + crisp wordmark + frosted glass version chip
        let badge = DipRect::new(PAD_X, 13.0, 32.0, 32.0);
        self.fill_radial_glow(
            badge.x + badge.w * 0.5,
            badge.y + badge.h * 0.5,
            34.0,
            26.0,
            rgba(0x00, 0xD4, 0xFF, 0.24),
            rgba(0x00, 0xD4, 0xFF, 0.0),
        );
        if let Ok(grad) = linear_gradient(rt, badge, C_CYAN, C_BLUE_BRIGHT) {
            rt.FillRoundedRectangle(&badge.rounded(9.5), &grad);
        }
        self.draw_top_rim(badge, 9.5, 0.42);
        if let Ok(sheen) = solid(rt, rgba(0xFF, 0xFF, 0xFF, 0.24)) {
            rt.DrawRoundedRectangle(&badge.rounded(9.5), &sheen, 1.0, None);
        }
        self.draw_velox_v_emblem(badge.x - 2.0, badge.y - 2.0);

        self.draw_text(
            "Velox",
            &self.formats.brand,
            DipRect::new(66.0, 14.0, 66.0, 28.0),
            C_TEXT_PRIMARY,
        );
        let ver_chip = DipRect::new(136.0, 18.0, 62.0, 22.0);
        self.fill_and_stroke_rrect(
            ver_chip,
            11.0,
            rgba(0x0F, 0x1A, 0x30, 0.86),
            C_CARD_BORDER,
            1.0,
        );
        self.draw_top_rim(ver_chip, 11.0, 0.14);
        self.draw_text(
            &vm.version_tag,
            &self.formats.pill_small,
            ver_chip,
            C_TEXT_SECONDARY,
        );

        // Right: Optional update pill (ONLY when an update is available or downloading!)
        if let Some(ref upd_label) = vm.header_update_label {
            let upd_rc = RECT_BTN_UPDATE_HEADER;
            if vm.header_update_clickable {
                self.draw_primary_gradient_button(
                    upd_rc,
                    upd_label,
                    vm.hovered == Some(DashboardHit::CheckOrApplyUpdate),
                    vm.pressed == Some(DashboardHit::CheckOrApplyUpdate),
                    false,
                );
                hits.push(HitRegion {
                    rect: upd_rc,
                    hit: DashboardHit::CheckOrApplyUpdate,
                });
            } else {
                self.fill_and_stroke_rrect(upd_rc, 10.0, C_CYAN_BG, C_CYAN_BORDER, 1.0);
                self.draw_top_rim(upd_rc, 10.0, 0.16);
                self.draw_text(upd_label, &self.formats.pill_small, upd_rc, C_CYAN_BRIGHT);
            }
        }

        // Right: Refined frosted glass `⚙ Impostazioni` button
        let set_rc = RECT_BTN_SETTINGS;
        let set_hov = vm.hovered == Some(DashboardHit::NavSelect(NavView::Settings));
        let set_prs = vm.pressed == Some(DashboardHit::NavSelect(NavView::Settings));
        if set_hov && !set_prs {
            let halo = DipRect::new(set_rc.x - 1.0, set_rc.y - 1.0, set_rc.w + 2.0, set_rc.h + 2.0);
            if let Ok(hb) = solid(rt, rgba(0x00, 0xD4, 0xFF, 0.18)) {
                rt.DrawRoundedRectangle(&halo.rounded(11.0), &hb, 2.2, None);
            }
        }
        self.fill_and_stroke_rrect(
            set_rc,
            10.0,
            if set_prs {
                C_BTN_SEC_PRESS
            } else if set_hov {
                C_BTN_SEC_HOVER
            } else {
                C_BTN_SEC
            },
            if set_hov { C_CYAN } else { C_CARD_BORDER },
            1.0,
        );
        self.draw_top_rim(set_rc, 10.0, if set_hov { 0.18 } else { 0.12 });
        self.draw_icon_gear(
            set_rc.x + 20.0,
            set_rc.y + set_rc.h * 0.5,
            if set_hov { C_CYAN } else { C_TEXT_SECONDARY },
        );
        self.draw_text(
            tr("Impostazioni"),
            &self.formats.body_center_bold,
            DipRect::new(set_rc.x + 26.0, set_rc.y, set_rc.w - 32.0, set_rc.h),
            C_TEXT_PRIMARY,
        );
        hits.push(HitRegion {
            rect: set_rc,
            hit: DashboardHit::NavSelect(NavView::Settings),
        });

        // 2. Hero Strip "Questo PC" (`y: 68..144`, `76 DIP`, clean two-zone frosted glass)
        self.draw_glass_card(STRIP_RECT, 15.0, false);

        // Left zone: Eyebrow + prominent PC name + discrete `Rinomina` + clickable monospace `#XXXXX` chip
        self.draw_text(
            tr("QUESTO PC"),
            &self.formats.section,
            DipRect::new(42.0, 73.0, 120.0, 13.0),
            C_TEXT_MUTED,
        );
        self.draw_text(
            &vm.device_name,
            &self.formats.device_name,
            DipRect::new(42.0, 87.0, 248.0, 24.0),
            C_TEXT_PRIMARY,
        );
        let ren_rc = RECT_BTN_RENAME;
        let ren_hov = vm.hovered == Some(DashboardHit::RenameThisPc);
        let ren_prs = vm.pressed == Some(DashboardHit::RenameThisPc);
        self.draw_compact_secondary_button(ren_rc, tr("Rinomina"), ren_hov, ren_prs, false);
        hits.push(HitRegion {
            rect: ren_rc,
            hit: DashboardHit::RenameThisPc,
        });

        // Clickable monospace `#XXXXX` tag chip (1-click copy)
        let tag_chip_rc = RECT_BTN_COPY_MY_TAG;
        let tag_hov = vm.hovered == Some(DashboardHit::CopyMyTag);
        let tag_prs = vm.pressed == Some(DashboardHit::CopyMyTag);
        self.fill_and_stroke_rrect(
            tag_chip_rc,
            8.0,
            if tag_prs {
                rgba(0x06, 0x1B, 0x2B, 0.96)
            } else if tag_hov {
                C_CYAN_BG_HOVER
            } else {
                rgba(0x07, 0x1C, 0x2C, 0.82)
            },
            if tag_hov {
                C_CYAN
            } else {
                rgba(0x00, 0xD4, 0xFF, 0.28)
            },
            1.0,
        );
        self.draw_top_rim(tag_chip_rc, 8.0, if tag_hov { 0.20 } else { 0.11 });
        self.draw_text(
            &vm.user_tag_display,
            &self.formats.mono_small,
            DipRect::new(
                tag_chip_rc.x + 9.0,
                tag_chip_rc.y,
                tag_chip_rc.w - 34.0,
                tag_chip_rc.h,
            ),
            if tag_hov { C_WHITE } else { C_CYAN_BRIGHT },
        );
        self.draw_icon_copy(
            tag_chip_rc.x + tag_chip_rc.w - 13.0,
            tag_chip_rc.y + tag_chip_rc.h * 0.5,
            if tag_hov { C_CYAN } else { C_TEXT_SECONDARY },
        );
        hits.push(HitRegion {
            rect: tag_chip_rc,
            hit: DashboardHit::CopyMyTag,
        });

        // Vertical glass divider between Left Zone and Right Zone
        if let Ok(db) = solid(rt, C_DIVIDER) {
            rt.DrawLine(
                D2D_POINT_2F { x: 394.0, y: 80.0 },
                D2D_POINT_2F { x: 394.0, y: 132.0 },
                &db,
                1.0,
                None,
            );
        }

        // Right zone: "Pronto per la connessione" + modern ON/OFF pill toggle + luminous QR button
        self.draw_text(
            tr("Pronto per la connessione"),
            &self.formats.setting_label,
            DipRect::new(408.0, 84.0, 176.0, 20.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            if vm.accepting_connections {
                tr("Visibile ai tuoi dispositivi")
            } else {
                tr("In pausa")
            },
            &self.formats.small,
            DipRect::new(408.0, 106.0, 176.0, 18.0),
            if vm.accepting_connections {
                C_EMERALD
            } else {
                C_TEXT_MUTED
            },
        );

        let tog_rc = RECT_TOGGLE_READY;
        let tog_hov = vm.hovered == Some(DashboardHit::ToggleAcceptingConnections);
        let tog_prs = vm.pressed == Some(DashboardHit::ToggleAcceptingConnections);
        if vm.accepting_connections {
            // Soft emerald halo around active Pronto ON switch
            self.fill_radial_glow(
                tog_rc.x + tog_rc.w * 0.5,
                tog_rc.y + tog_rc.h * 0.5,
                tog_rc.w * 0.65,
                tog_rc.h * 0.82,
                rgba(0x10, 0xB9, 0x81, 0.22),
                rgba(0x10, 0xB9, 0x81, 0.0),
            );
            let bg = if tog_prs {
                rgba(0x06, 0x24, 0x1D, 0.96)
            } else if tog_hov {
                rgba(0x0D, 0x3D, 0x31, 0.96)
            } else {
                C_EMERALD_BG
            };
            self.fill_and_stroke_rrect(
                tog_rc,
                18.0,
                bg,
                if tog_hov { C_EMERALD_BRIGHT } else { C_EMERALD },
                1.25,
            );
            self.draw_top_rim(tog_rc, 18.0, 0.22);
            self.draw_text(
                "ON",
                &self.formats.body_center_bold,
                DipRect::new(tog_rc.x + 8.0, tog_rc.y, 52.0, tog_rc.h),
                C_EMERALD_BRIGHT,
            );
            // Glowing sliding knob on the right
            let knob_x = tog_rc.x + tog_rc.w - 19.0;
            let knob_y = tog_rc.y + tog_rc.h * 0.5;
            if let Ok(glow_b) = solid(rt, rgba(0x34, 0xD3, 0x99, 0.32)) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: knob_x, y: knob_y },
                        radiusX: 13.5,
                        radiusY: 13.5,
                    },
                    &glow_b,
                );
            }
            if let Ok(knob_b) = solid(rt, C_EMERALD) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: knob_x, y: knob_y },
                        radiusX: 10.5,
                        radiusY: 10.5,
                    },
                    &knob_b,
                );
            }
            if let Ok(core_b) = solid(rt, rgba(0xFF, 0xFF, 0xFF, 0.82)) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: knob_x - 2.0,
                            y: knob_y - 2.2,
                        },
                        radiusX: 3.2,
                        radiusY: 2.2,
                    },
                    &core_b,
                );
            }
        } else {
            let bg = if tog_prs {
                C_BTN_SEC_PRESS
            } else if tog_hov {
                C_BTN_SEC_HOVER
            } else {
                C_TRACK_BG
            };
            self.fill_and_stroke_rrect(
                tog_rc,
                18.0,
                bg,
                if tog_hov {
                    C_CARD_BORDER_HOVER
                } else {
                    C_CARD_BORDER
                },
                1.15,
            );
            self.draw_top_rim(tog_rc, 18.0, 0.10);
            // Neutral sliding knob on the left
            let knob_x = tog_rc.x + 19.0;
            let knob_y = tog_rc.y + tog_rc.h * 0.5;
            if let Ok(knob_b) = solid(rt, C_TEXT_MUTED) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: knob_x, y: knob_y },
                        radiusX: 10.0,
                        radiusY: 10.0,
                    },
                    &knob_b,
                );
            }
            self.draw_text(
                "OFF",
                &self.formats.body_center_bold,
                DipRect::new(tog_rc.x + 36.0, tog_rc.y, tog_rc.w - 44.0, tog_rc.h),
                C_TEXT_SECONDARY,
            );
        }
        hits.push(HitRegion {
            rect: tog_rc,
            hit: DashboardHit::ToggleAcceptingConnections,
        });

        // Right: QR Code button with luminous cyan border
        let qr_rc = RECT_BTN_QR;
        let qr_hov = vm.hovered == Some(DashboardHit::OpenQrModal);
        let qr_prs = vm.pressed == Some(DashboardHit::OpenQrModal);
        if qr_hov && !qr_prs {
            let halo = DipRect::new(qr_rc.x - 1.5, qr_rc.y - 1.5, qr_rc.w + 3.0, qr_rc.h + 3.0);
            if let Ok(hb) = solid(rt, rgba(0x00, 0xD4, 0xFF, 0.22)) {
                rt.DrawRoundedRectangle(&halo.rounded(12.5), &hb, 2.4, None);
            }
        }
        self.fill_and_stroke_rrect(
            qr_rc,
            11.0,
            if qr_prs {
                rgba(0x06, 0x1E, 0x30, 0.95)
            } else if qr_hov {
                C_CYAN_BG_HOVER
            } else {
                C_CYAN_BG
            },
            if qr_hov {
                C_CYAN_BRIGHT
            } else {
                rgba(0x00, 0xD4, 0xFF, 0.65)
            },
            1.2,
        );
        self.draw_top_rim(qr_rc, 11.0, if qr_hov { 0.26 } else { 0.16 });
        self.draw_icon_qr(qr_rc.x + 14.0, qr_rc.y + 10.0, C_CYAN_BRIGHT);
        self.draw_text(
            "QR Code",
            &self.formats.body_center_bold,
            DipRect::new(qr_rc.x + 32.0, qr_rc.y, qr_rc.w - 38.0, qr_rc.h),
            if qr_hov { C_WHITE } else { C_CYAN_BRIGHT },
        );
        hits.push(HitRegion {
            rect: qr_rc,
            hit: DashboardHit::OpenQrModal,
        });

        // 2b. Integrated Active Client Bar (ONLY when someone is connected right now)
        let has_active_client = vm.active_client_name.is_some();
        if let Some(ref client_name) = vm.active_client_name {
            self.fill_and_stroke_rrect(
                ACTIVE_BANNER_RECT,
                12.0,
                rgba(0x08, 0x24, 0x2E, 0.92),
                C_CYAN_BORDER,
                1.1,
            );
            self.draw_top_rim(ACTIVE_BANNER_RECT, 12.0, 0.16);
            self.draw_glow_dot(44.0, ACTIVE_BANNER_RECT.y + 20.0, 4.2, C_EMERALD);
            let label = pick(
                format!("Collegato: {client_name}"),
                format!("Connected: {client_name}"),
            );
            self.draw_text(
                &label,
                &self.formats.setting_label,
                DipRect::new(58.0, ACTIVE_BANNER_RECT.y, 636.0, ACTIVE_BANNER_RECT.h),
                C_TEXT_PRIMARY,
            );
            self.draw_danger_button(
                RECT_BTN_KICK_ACTIVE,
                tr("Disconnetti"),
                vm.hovered == Some(DashboardHit::KickActiveClient),
                vm.pressed == Some(DashboardHit::KickActiveClient),
            );
            hits.push(HitRegion {
                rect: RECT_BTN_KICK_ACTIVE,
                hit: DashboardHit::KickActiveClient,
            });
        }

        // 3. Elevated Spotlight Search Bar + `Codice / Link` + Circular Refresh Pill (`↻`)
        let search_rc = search_box_rect(has_active_client);
        self.draw_input_box(search_rc, vm.search_focused, 13.0);
        self.draw_icon_search(
            search_rc.x + 22.0,
            search_rc.y + search_rc.h * 0.5,
            if vm.search_focused {
                C_CYAN
            } else {
                C_TEXT_SECONDARY
            },
        );
        if vm.search_query.is_empty() && !vm.search_focused {
            self.draw_text(
                tr("Cerca amici (Nome#12345 o nome) ovunque, o incolla link / codice..."),
                &self.formats.small,
                DipRect::new(
                    search_rc.x + 40.0,
                    search_rc.y,
                    search_rc.w - 110.0,
                    search_rc.h,
                ),
                C_TEXT_MUTED,
            );
            // Frosted glass `Ctrl+K` keycap badge on the right inside the empty Spotlight bar
            let hint_rc = DipRect::new(
                search_rc.x + search_rc.w - 62.0,
                search_rc.y + (search_rc.h - 22.0) * 0.5,
                50.0,
                22.0,
            );
            self.fill_and_stroke_rrect(
                hint_rc,
                6.5,
                rgba(0x16, 0x23, 0x3A, 0.90),
                C_CARD_BORDER_HOVER,
                0.95,
            );
            self.draw_top_rim(hint_rc, 6.5, 0.14);
            self.draw_text("Ctrl+K", &self.formats.micro_center, hint_rc, C_TEXT_SECONDARY);
        }
        hits.push(HitRegion {
            rect: search_rc,
            hit: DashboardHit::FocusSearch,
        });

        if !vm.search_query.is_empty() {
            let clr_rc = search_clear_rect(has_active_client);
            let clr_hov = vm.hovered == Some(DashboardHit::ClearSearch);
            self.fill_and_stroke_rrect(
                clr_rc,
                8.0,
                if clr_hov { C_BTN_SEC_HOVER } else { C_BTN_SEC },
                if clr_hov { C_CYAN_BORDER } else { C_CARD_BORDER },
                1.0,
            );
            self.draw_icon_close(
                clr_rc.x + clr_rc.w * 0.5,
                clr_rc.y + clr_rc.h * 0.5,
                if clr_hov { C_TEXT_PRIMARY } else { C_TEXT_SECONDARY },
            );
            hits.push(HitRegion {
                rect: clr_rc,
                hit: DashboardHit::ClearSearch,
            });
        }

        let code_rc = search_code_link_rect(has_active_client);
        let code_hov = vm.hovered == Some(DashboardHit::OpenManualConnectModal);
        let code_prs = vm.pressed == Some(DashboardHit::OpenManualConnectModal);
        self.draw_accent_outline_button(code_rc, tr("Codice / Link"), code_hov, code_prs);
        hits.push(HitRegion {
            rect: code_rc,
            hit: DashboardHit::OpenManualConnectModal,
        });

        let ref_rc = search_refresh_rect(has_active_client);
        let ref_hov = vm.hovered == Some(DashboardHit::RefreshPeers);
        let ref_prs = vm.pressed == Some(DashboardHit::RefreshPeers);
        if ref_hov && !ref_prs {
            let halo = DipRect::new(ref_rc.x - 1.5, ref_rc.y - 1.5, ref_rc.w + 3.0, ref_rc.h + 3.0);
            if let Ok(hb) = solid(rt, rgba(0x00, 0xD4, 0xFF, 0.20)) {
                rt.DrawRoundedRectangle(&halo.rounded(23.5), &hb, 2.2, None);
            }
        }
        self.fill_and_stroke_rrect(
            ref_rc,
            22.0,
            if ref_prs {
                C_BTN_SEC_PRESS
            } else if ref_hov {
                C_BTN_SEC_HOVER
            } else {
                C_BTN_SEC
            },
            if ref_hov { C_CYAN } else { C_CARD_BORDER },
            1.05,
        );
        self.draw_top_rim(ref_rc, 22.0, if ref_hov { 0.22 } else { 0.12 });
        self.draw_icon_refresh(
            ref_rc.x + ref_rc.w * 0.5,
            ref_rc.y + ref_rc.h * 0.5,
            if ref_hov { C_CYAN_BRIGHT } else { C_TEXT_PRIMARY },
        );
        hits.push(HitRegion {
            rect: ref_rc,
            hit: DashboardHit::RefreshPeers,
        });

        // 4. Unified Scrollable Home Content (Universal Connect CTA, Persistent Friend Requests,
        //    Worldwide Search Results, Direct Tag CTA, and 2-Column Friends & Devices Grid)
        let vp = grid_viewport(has_active_client);
        let has_universal = vm.universal_connect_cta.is_some();
        let has_pending = !vm.pending_cloud_friends.is_empty();
        let has_cloud_results = !vm.cloud_search_results.is_empty();
        let has_tag_cta = vm.search_tag_cta.is_some();
        let has_any_upper = has_universal
            || has_pending
            || has_cloud_results
            || vm.cloud_search_loading
            || has_tag_cta;

        if vm.cards.is_empty() && !has_any_upper {
            self.draw_empty_devices_state(vp, vm, hits);
        } else {
            rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let mut cursor_y = vp.y - vm.grid_scroll_y;

            // 4a. Universal Link / 8-Char Access Code 1-Click Banner
            if let Some(ref cta) = vm.universal_connect_cta {
                let banner_rc = DipRect::new(vp.x, cursor_y, vp.w, TAG_CTA_BANNER_H);
                if banner_rc.y + banner_rc.h >= vp.y - 2.0 && banner_rc.y <= vp.y + vp.h + 2.0 {
                    self.draw_universal_connect_banner(banner_rc, cta, vm, hits, vp);
                }
                cursor_y += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
            }

            // 4b. Persistent Incoming Friend Requests Notification Section
            if has_pending {
                let hdr_rc = DipRect::new(vp.x + 2.0, cursor_y, vp.w - 4.0, SECTION_HEADER_H);
                if hdr_rc.y + hdr_rc.h >= vp.y - 2.0 && hdr_rc.y <= vp.y + vp.h + 2.0 {
                    self.draw_glow_dot(hdr_rc.x + 6.0, hdr_rc.y + 10.0, 4.0, C_AMBER);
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

            // 4c. Worldwide Search Results (`Trovati nel mondo`)
            if has_cloud_results {
                let hdr_rc = DipRect::new(vp.x + 2.0, cursor_y, vp.w - 4.0, SECTION_HEADER_H);
                if hdr_rc.y + hdr_rc.h >= vp.y - 2.0 && hdr_rc.y <= vp.y + vp.h + 2.0 {
                    self.draw_text(
                        tr("TROVATI NEL MONDO"),
                        &self.formats.section,
                        hdr_rc,
                        C_CYAN,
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
                        C_CYAN,
                    );
                }
                cursor_y += SECTION_HEADER_H;
                let load_rc = DipRect::new(vp.x, cursor_y, vp.w, 40.0);
                if load_rc.y + load_rc.h >= vp.y - 2.0 && load_rc.y <= vp.y + vp.h + 2.0 {
                    self.draw_glass_card(load_rc, 12.0, false);
                    self.draw_text(
                        tr("Ricerca nella directory globale in corso..."),
                        &self.formats.small_center,
                        load_rc,
                        C_TEXT_SECONDARY,
                    );
                }
                cursor_y += 40.0 + TAG_CTA_BANNER_GAP;
            }

            // 4d. Direct Tag Search CTA (`Cerca e aggiungi "Nome#12345"`)
            if let Some(ref target_tag) = vm.search_tag_cta {
                let banner_rc = DipRect::new(vp.x, cursor_y, vp.w, TAG_CTA_BANNER_H);
                if banner_rc.y + banner_rc.h >= vp.y - 2.0 && banner_rc.y <= vp.y + vp.h + 2.0 {
                    self.draw_search_tag_cta_banner(banner_rc, target_tag, vm, hits, vp);
                }
                cursor_y += TAG_CTA_BANNER_H + TAG_CTA_BANNER_GAP;
            }

            // 4e. Saved Friends & Local Devices 2-Column Grid
            if !vm.cards.is_empty() {
                if has_any_upper {
                    let hdr_rc = DipRect::new(vp.x + 2.0, cursor_y, vp.w - 4.0, SECTION_HEADER_H);
                    if hdr_rc.y + hdr_rc.h >= vp.y - 2.0 && hdr_rc.y <= vp.y + vp.h + 2.0 {
                        self.draw_text(
                            tr("AMICI & I MIEI DISPOSITIVI"),
                            &self.formats.section,
                            hdr_rc,
                            C_TEXT_SECONDARY,
                        );
                    }
                    cursor_y += SECTION_HEADER_H;
                }
                for (pos, card) in vm.cards.iter().enumerate() {
                    let col = (pos % 2) as f32;
                    let row = (pos / 2) as f32;
                    let cx = vp.x + col * (CARD_W + CARD_GAP_X);
                    let cy = cursor_y + row * (CARD_H + CARD_GAP_Y);
                    if cy + CARD_H < vp.y - 2.0 || cy > vp.y + vp.h + 2.0 {
                        continue;
                    }
                    let card_rc = DipRect::new(cx, cy, CARD_W, CARD_H);
                    self.draw_device_card(card_rc, card, vm, hits, vp);
                }
            } else if has_tag_cta && !has_universal && !has_pending && !has_cloud_results {
                let hint_rc = DipRect::new(vp.x + 20.0, cursor_y + 12.0, vp.w - 40.0, 24.0);
                self.draw_text(
                    tr("Premi Invio nella barra di ricerca o clicca sopra per inviare subito una richiesta di amicizia"),
                    &self.formats.small_center,
                    hint_rc,
                    C_TEXT_MUTED,
                );
            }

            rt.PopAxisAlignedClip();

            let max_scroll = compute_home_max_scroll(HomeScrollMetrics {
                card_count: vm.cards.len(),
                has_active_client,
                has_universal_cta: has_universal,
                pending_friend_count: vm.pending_cloud_friends.len(),
                cloud_search_count: vm.cloud_search_results.len(),
                cloud_search_loading: vm.cloud_search_loading,
                has_tag_cta,
            });
            self.draw_scrollbar(vp, vm.grid_scroll_y, max_scroll);
        }

        // 5. Subtle single-line feedback strip at bottom ONLY when present
        if !vm.home_feedback.is_empty() {
            self.draw_text(
                &vm.home_feedback,
                &self.formats.small,
                DipRect::new(PAD_X + 2.0, 528.0, CONTENT_W - 4.0, 22.0),
                if vm.home_feedback_is_err {
                    C_ROSE_TEXT
                } else {
                    C_CYAN_BRIGHT
                },
            );
        }
    }

    unsafe fn draw_platform_medallion(
        &self,
        rc: DipRect,
        radius: f32,
        icon: DeviceIconKind,
        online: bool,
    ) {
        let (c0, c1, border, fg) = match (icon, online) {
            (DeviceIconKind::WindowsPc, true) => {
                (C_PC_GRAD_TOP, C_PC_GRAD_BOT, C_PC_BORDER, C_CYAN_BRIGHT)
            }
            (DeviceIconKind::WindowsPc, false) => {
                (C_PC_OFF_TOP, C_PC_OFF_BOT, C_CARD_BORDER, C_TEXT_MUTED)
            }
            (DeviceIconKind::AndroidPhone, true) => (
                C_ANDROID_GRAD_TOP,
                C_ANDROID_GRAD_BOT,
                C_ANDROID_BORDER,
                C_ANDROID_FG,
            ),
            (DeviceIconKind::AndroidPhone, false) => (
                C_ANDROID_OFF_TOP,
                C_ANDROID_OFF_BOT,
                C_CARD_BORDER,
                C_TEXT_MUTED,
            ),
        };
        if let Ok(grad) = linear_gradient(&self.rt, rc, c0, c1) {
            self.rt.FillRoundedRectangle(&rc.rounded(radius), &grad);
        }
        self.draw_top_rim(rc, radius, if online { 0.24 } else { 0.10 });
        if let Ok(bb) = solid(&self.rt, border) {
            self.rt
                .DrawRoundedRectangle(&rc.rounded(radius), &bb, 1.0, None);
        }
        let cx = rc.x + rc.w * 0.5;
        let cy = rc.y + rc.h * 0.5;
        match icon {
            DeviceIconKind::WindowsPc => self.draw_icon_monitor(cx, cy, fg),
            DeviceIconKind::AndroidPhone => self.draw_icon_phone(cx, cy, fg),
        }
    }

    unsafe fn draw_device_card(
        &self,
        rc: DipRect,
        card: &DeviceCardVm,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
        clip_bounds: DipRect,
    ) {
        let is_card_hov = matches!(
            vm.hovered,
            Some(DashboardHit::CardConnect(i))
                | Some(DashboardHit::CardWake(i))
                | Some(DashboardHit::CardRemove(i))
                if i == card.index
        );
        self.draw_glass_card(rc, 15.0, is_card_hov);

        // 1. Platform Gradient Medallion (`46 × 46`: PC = cyan-teal, Android = violet-indigo)
        let avatar_rc = DipRect::new(rc.x + 16.0, rc.y + 24.0, 46.0, 46.0);
        self.draw_platform_medallion(avatar_rc, 13.0, card.icon, card.online);

        // 2. Clean Device Title + Online/Offline Status with emerald outer halo
        let dual_offline_btns = !card.online && card.can_wake;
        let text_max_w = if dual_offline_btns { 138.0 } else { 190.0 };
        self.draw_text(
            &card.title,
            &self.formats.card_title,
            DipRect::new(rc.x + 76.0, rc.y + 21.0, text_max_w, 24.0),
            C_TEXT_PRIMARY,
        );

        let status_y = rc.y + 53.0;
        let status_max_w = if dual_offline_btns { 120.0 } else { 172.0 };
        if card.online {
            self.draw_glow_dot(rc.x + 82.0, status_y + 4.0, 3.8, C_EMERALD);
            let status_txt = match card.user_tag.as_deref() {
                Some(tag) if card.saved && !dual_offline_btns => format!("Online · {tag}"),
                _ if card.saved => "Online".to_owned(),
                _ => tr("Online · In rete").to_owned(),
            };
            self.draw_text(
                &status_txt,
                &self.formats.small,
                DipRect::new(rc.x + 94.0, status_y - 5.0, status_max_w, 18.0),
                C_EMERALD_BRIGHT,
            );
        } else {
            if let Ok(b) = solid(&self.rt, C_TEXT_MUTED) {
                self.rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: rc.x + 82.0,
                            y: status_y + 4.0,
                        },
                        radiusX: 3.5,
                        radiusY: 3.5,
                    },
                    &b,
                    1.5,
                    None,
                );
            }
            let status_txt = match card.user_tag.as_deref() {
                Some(tag) if card.saved && !dual_offline_btns => format!("Offline · {tag}"),
                _ if card.saved => "Offline".to_owned(),
                _ => tr("Offline · In rete").to_owned(),
            };
            self.draw_text(
                &status_txt,
                &self.formats.small,
                DipRect::new(rc.x + 94.0, status_y - 5.0, status_max_w, 18.0),
                C_TEXT_MUTED,
            );
        }

        // Subtle `×` ONLY on saved devices (positioned cleanly above action buttons with 5px gap)
        if card.saved {
            let rem_rc = DipRect::new(rc.x + rc.w - 28.0, rc.y + 7.0, 19.0, 19.0);
            let rem_hov = vm.hovered == Some(DashboardHit::CardRemove(card.index));
            if rem_hov {
                self.fill_and_stroke_rrect(rem_rc, 6.0, C_ROSE_BG_HOVER, C_ROSE_BORDER, 1.0);
            }
            self.draw_icon_close(
                rem_rc.x + rem_rc.w * 0.5,
                rem_rc.y + rem_rc.h * 0.5,
                if rem_hov {
                    C_ROSE_TEXT
                } else {
                    rgba(0x94, 0xA3, 0xB8, 0.52)
                },
            );
            if let Some(clipped) = intersect_rects(rem_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CardRemove(card.index),
                });
            }
        }

        // 3. Primary Action Button (`Connetti` vibrant cyan→hyper-blue gradient when Online,
        //    `Accendi` WoL + `Connetti` side-by-side when Offline with MAC, subtle glass otherwise)
        let btn_rc = DipRect::new(rc.x + rc.w - 122.0, rc.y + 31.0, 106.0, 36.0);
        if card.online {
            let btn_hov = vm.hovered == Some(DashboardHit::CardConnect(card.index));
            let btn_prs = vm.pressed == Some(DashboardHit::CardConnect(card.index));
            self.draw_primary_gradient_button(btn_rc, tr("Connetti"), btn_hov, btn_prs, false);
            if let Some(clipped) = intersect_rects(btn_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CardConnect(card.index),
                });
            }
        } else if card.can_wake {
            // Keep BOTH "Accendi" (LAN Wake-on-LAN) and "Connetti" accessible so remote
            // Tailscale/WAN hosts remain reachable even if LAN discovery marks them Offline.
            let wake_rc = DipRect::new(rc.x + rc.w - 176.0, rc.y + 31.0, 72.0, 36.0);
            let wake_hov = vm.hovered == Some(DashboardHit::CardWake(card.index));
            let wake_prs = vm.pressed == Some(DashboardHit::CardWake(card.index));
            self.fill_and_stroke_rrect(
                wake_rc,
                10.0,
                if wake_prs {
                    C_AMBER_BG_PRESS
                } else if wake_hov {
                    C_AMBER_BG_HOVER
                } else {
                    C_AMBER_BG
                },
                if wake_hov { C_AMBER } else { C_AMBER_BORDER },
                1.0,
            );
            self.draw_top_rim(wake_rc, 10.0, if wake_hov { 0.20 } else { 0.11 });
            self.draw_text(
                tr("Accendi"),
                &self.formats.body_center_bold,
                wake_rc,
                if wake_hov { C_TEXT_PRIMARY } else { C_AMBER },
            );
            if let Some(clipped) = intersect_rects(wake_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CardWake(card.index),
                });
            }

            let conn_rc = DipRect::new(rc.x + rc.w - 98.0, rc.y + 31.0, 82.0, 36.0);
            let conn_hov = vm.hovered == Some(DashboardHit::CardConnect(card.index));
            let conn_prs = vm.pressed == Some(DashboardHit::CardConnect(card.index));
            self.fill_and_stroke_rrect(
                conn_rc,
                10.0,
                if conn_prs {
                    C_BTN_SEC_PRESS
                } else if conn_hov {
                    C_BTN_SEC_HOVER
                } else {
                    C_BTN_SEC
                },
                if conn_hov {
                    C_CARD_BORDER_HOVER
                } else {
                    C_CARD_BORDER
                },
                1.0,
            );
            self.draw_top_rim(conn_rc, 10.0, if conn_hov { 0.16 } else { 0.10 });
            self.draw_text(
                tr("Connetti"),
                &self.formats.body_center_bold,
                conn_rc,
                if conn_hov {
                    C_TEXT_PRIMARY
                } else {
                    C_TEXT_SECONDARY
                },
            );
            if let Some(clipped) = intersect_rects(conn_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CardConnect(card.index),
                });
            }
        } else {
            let btn_hov = vm.hovered == Some(DashboardHit::CardConnect(card.index));
            let btn_prs = vm.pressed == Some(DashboardHit::CardConnect(card.index));
            self.fill_and_stroke_rrect(
                btn_rc,
                10.0,
                if btn_prs {
                    C_BTN_SEC_PRESS
                } else if btn_hov {
                    C_BTN_SEC_HOVER
                } else {
                    C_BTN_SEC
                },
                if btn_hov {
                    C_CARD_BORDER_HOVER
                } else {
                    C_CARD_BORDER
                },
                1.0,
            );
            self.draw_top_rim(btn_rc, 10.0, if btn_hov { 0.16 } else { 0.10 });
            self.draw_text(
                tr("Connetti"),
                &self.formats.body_center_bold,
                btn_rc,
                if btn_hov {
                    C_TEXT_PRIMARY
                } else {
                    C_TEXT_SECONDARY
                },
            );
            if let Some(clipped) = intersect_rects(btn_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CardConnect(card.index),
                });
            }
        }
    }

    unsafe fn draw_empty_devices_state(
        &self,
        rc: DipRect,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        self.draw_glass_card(rc, 14.0, false);
        let cx = rc.x + rc.w * 0.5;
        let cy = rc.y + rc.h * 0.5;
        let badge = DipRect::new(cx - 24.0, cy - 68.0, 48.0, 48.0);
        self.fill_and_stroke_rrect(badge, 14.0, C_CYAN_BG, C_CYAN_BORDER, 1.0);
        self.draw_top_rim(badge, 14.0, 0.20);
        self.draw_icon_monitor(cx, cy - 44.0, C_CYAN);

        let (headline, subtitle) = if !vm.search_query.trim().is_empty() {
            (
                tr("Nessun dispositivo corrisponde alla ricerca"),
                tr("Controlla il nome digitato oppure premi Aggiorna per ripetere la scansione"),
            )
        } else {
            (
                tr("Nessun dispositivo trovato al momento"),
                tr("Apri Velox sull'altro PC o telefono, oppure premi QR Code in alto per abbinare il telefono"),
            )
        };
        self.draw_text(
            headline,
            &self.formats.body_center_bold,
            DipRect::new(rc.x + 24.0, cy - 8.0, rc.w - 48.0, 22.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            subtitle,
            &self.formats.micro_center,
            DipRect::new(rc.x + 32.0, cy + 16.0, rc.w - 64.0, 20.0),
            C_TEXT_SECONDARY,
        );

        let cta = DipRect::new(cx - 88.0, cy + 48.0, 176.0, 34.0);
        if !vm.search_query.trim().is_empty() {
            self.draw_secondary_button(
                cta,
                tr("Pulisci ricerca"),
                vm.hovered == Some(DashboardHit::ClearSearch),
                vm.pressed == Some(DashboardHit::ClearSearch),
                false,
            );
            hits.push(HitRegion {
                rect: cta,
                hit: DashboardHit::ClearSearch,
            });
        } else {
            self.draw_primary_gradient_button(
                cta,
                tr("Cerca dispositivi"),
                vm.hovered == Some(DashboardHit::RefreshPeers),
                vm.pressed == Some(DashboardHit::RefreshPeers),
                false,
            );
            hits.push(HitRegion {
                rect: cta,
                hit: DashboardHit::RefreshPeers,
            });
        }
    }

    // ── Centered Pixel-Perfect Direct2D QR Code Modal ─────────────────────────────────────────

    unsafe fn draw_qr_overlay_modal(
        &self,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;
        let full = DipRect::new(0.0, 0.0, DASHBOARD_W as f32, DASHBOARD_H as f32);

        // Dimmed Obsidian backdrop (`#03060D` at 74% alpha): clicking outside closes modal cleanly
        if let Ok(dim) = solid(rt, rgba(0x03, 0x06, 0x0D, 0.74)) {
            rt.FillRectangle(&full.to_d2d(), &dim);
        }
        hits.push(HitRegion {
            rect: full,
            hit: DashboardHit::CloseQrModal,
        });

        // Frosted Glass Modal Card with luminous top-rim (absorbs clicks inside the card)
        let card = QR_MODAL_RECT;
        self.draw_modal_glass_card(card, 18.0, C_CYAN_BORDER, 1.3);
        hits.push(HitRegion {
            rect: card,
            hit: DashboardHit::ModalBackdropConsume,
        });

        self.draw_text(
            tr("Inquadra o condividi l'accesso"),
            &self.formats.h2_center,
            DipRect::new(card.x + 20.0, card.y + 14.0, card.w - 40.0, 24.0),
            C_TEXT_PRIMARY,
        );
        let sub_text = if !vm.qr_feedback.is_empty() {
            vm.qr_feedback.as_str()
        } else {
            tr("Inquadra con la fotocamera o con Velox per accedere subito")
        };
        let sub_color = if !vm.qr_feedback.is_empty() {
            if vm.qr_feedback_is_err {
                C_ROSE_TEXT
            } else {
                C_EMERALD
            }
        } else {
            C_TEXT_SECONDARY
        };
        self.draw_text(
            sub_text,
            &self.formats.small_center,
            DipRect::new(card.x + 20.0, card.y + 40.0, card.w - 40.0, 18.0),
            sub_color,
        );

        // White QR container (`224 × 224` centered) with exact 4-module white quiet zone
        let box_size = 224.0_f32;
        let box_x = (card.x + (card.w - box_size) * 0.5).floor();
        let box_y = (card.y + 64.0).floor();
        let qr_box = DipRect::new(box_x, box_y, box_size, box_size);
        self.fill_rrect(qr_box, 12.0, C_WHITE);

        if let Some(ref qr) = vm.qr_code {
            const QUIET: usize = 4;
            let total_mods = qr.size + QUIET * 2;
            let mod_dip = ((box_size as usize) / total_mods).max(2);
            let render_px = (total_mods * mod_dip) as f32;
            let ox = (box_x + (box_size - render_px) * 0.5).floor();
            let oy = (box_y + (box_size - render_px) * 0.5).floor();

            // Aliased crisp integer fills so there are ZERO gray subpixel seams between modules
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
                DipRect::new(box_x + 14.0, box_y + 82.0, box_size - 28.0, 64.0),
                C_TEXT_MUTED,
            );
        }

        // Tag + Prominent Global 8-Char Access Code box beneath QR
        let info_rc = QR_INFO_BOX_RECT;
        self.fill_and_stroke_rrect(
            info_rc,
            12.0,
            rgba(0x07, 0x1A, 0x29, 0.92),
            C_CYAN_BORDER,
            1.15,
        );
        self.draw_top_rim(info_rc, 12.0, 0.16);
        let tag_label = format!("Tag: {}", vm.user_tag_display);
        self.draw_text(
            &tag_label,
            &self.formats.body_center_bold,
            DipRect::new(info_rc.x + 12.0, info_rc.y + 8.0, info_rc.w - 24.0, 20.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            tr("CODICE DI ACCESSO (VALE OVUNQUE)"),
            &self.formats.micro_center,
            DipRect::new(info_rc.x + 12.0, info_rc.y + 30.0, info_rc.w - 24.0, 16.0),
            C_TEXT_MUTED,
        );
        let code_display = if vm.qr_access_code.trim().is_empty() {
            "---- ----"
        } else {
            vm.qr_access_code.as_str()
        };
        self.draw_text(
            code_display,
            &self.formats.security_code_big,
            DipRect::new(info_rc.x + 12.0, info_rc.y + 48.0, info_rc.w - 24.0, 42.0),
            C_CYAN_BRIGHT,
        );

        // 3 clean side-by-side copy actions (`Copia Tag`, `Copia Codice`, `Copia Link`)
        self.draw_accent_outline_button(
            QR_COPY_TAG_BTN_RECT,
            tr("Copia Tag"),
            vm.hovered == Some(DashboardHit::QrCopyTag),
            vm.pressed == Some(DashboardHit::QrCopyTag),
        );
        self.draw_primary_gradient_button(
            QR_COPY_CODE_BTN_RECT,
            tr("Copia Codice"),
            vm.hovered == Some(DashboardHit::QrCopyCode),
            vm.pressed == Some(DashboardHit::QrCopyCode),
            false,
        );
        self.draw_accent_outline_button(
            QR_COPY_LINK_BTN_RECT,
            tr("Copia Link"),
            vm.hovered == Some(DashboardHit::QrCopyLink),
            vm.pressed == Some(DashboardHit::QrCopyLink),
        );
        hits.push(HitRegion {
            rect: QR_COPY_TAG_BTN_RECT,
            hit: DashboardHit::QrCopyTag,
        });
        hits.push(HitRegion {
            rect: QR_COPY_CODE_BTN_RECT,
            hit: DashboardHit::QrCopyCode,
        });
        hits.push(HitRegion {
            rect: QR_COPY_LINK_BTN_RECT,
            hit: DashboardHit::QrCopyLink,
        });

        // Close button
        self.draw_secondary_button(
            QR_CLOSE_BTN_RECT,
            tr("Chiudi"),
            vm.hovered == Some(DashboardHit::CloseQrModal),
            vm.pressed == Some(DashboardHit::CloseQrModal),
            false,
        );
        hits.push(HitRegion {
            rect: QR_CLOSE_BTN_RECT,
            hit: DashboardHit::CloseQrModal,
        });
    }

    // ── Universal Link / 8-Char Access Code 1-Click Banner ───────────────────────────────────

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
            14.0,
            if hovered { C_CYAN_BG_HOVER } else { C_CYAN_BG },
            if hovered { C_CYAN } else { C_CYAN_BORDER },
            1.25,
        );
        self.draw_top_rim(rc, 14.0, if hovered { 0.22 } else { 0.14 });

        let badge = DipRect::new(rc.x + 14.0, rc.y + 12.0, 40.0, 40.0);
        self.fill_and_stroke_rrect(badge, 11.0, rgba(0x0B, 0x1E, 0x2B, 0.92), C_CYAN_BORDER, 1.0);
        self.draw_icon_qr(badge.x + 11.0, badge.y + 11.0, C_CYAN_BRIGHT);

        self.draw_text(
            &cta.title,
            &self.formats.card_title,
            DipRect::new(rc.x + 66.0, rc.y + 10.0, rc.w - 252.0, 22.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &cta.subtitle,
            &self.formats.small,
            DipRect::new(rc.x + 66.0, rc.y + 34.0, rc.w - 252.0, 18.0),
            C_TEXT_SECONDARY,
        );

        let btn_rc = DipRect::new(rc.x + rc.w - 174.0, rc.y + 14.0, 160.0, 36.0);
        self.draw_primary_gradient_button(btn_rc, &cta.button_label, hovered, pressed, false);

        if let Some(clipped) = intersect_rects(rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::ConnectUniversalInput,
            });
        }
    }

    // ── Persistent Incoming Cloud Friend Request Notification Card ───────────────────────────

    unsafe fn draw_pending_cloud_friend_card(
        &self,
        rc: DipRect,
        req: &PendingCloudFriendVm,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
        clip_bounds: DipRect,
    ) {
        self.draw_glass_card(rc, 14.0, false);
        if let Ok(ab) = solid(&self.rt, C_AMBER_BORDER) {
            self.rt
                .DrawRoundedRectangle(&rc.rounded(14.0), &ab, 1.25, None);
        }
        let lay = compute_pending_friend_card_layout(rc);

        // Notification badge ("Richiesta di amicizia")
        self.fill_and_stroke_rrect(lay.badge, 9.0, C_AMBER_BG, C_AMBER_BORDER, 1.0);
        self.draw_text(
            tr("Richiesta di amicizia"),
            &self.formats.micro_center,
            lay.badge,
            C_AMBER,
        );

        // Mutual anti-MITM security code chip (`Codice: XXXX-XXXX`)
        self.fill_and_stroke_rrect(lay.code_pill, 9.0, C_CYAN_BG, C_CYAN_BORDER, 1.0);
        let code_txt = pick(
            format!("Codice: {}", req.security_code),
            format!("Code: {}", req.security_code),
        );
        self.draw_text(&code_txt, &self.formats.pill_small, lay.code_pill, C_CYAN_BRIGHT);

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
            C_CYAN_BRIGHT,
        );

        // 3 disjoint action buttons: Accetta (Libero), Conferma, Rifiuta
        let hit_always = DashboardHit::AcceptCloudFriendAlways(req.index);
        let hit_ask = DashboardHit::AcceptCloudFriendAsk(req.index);
        let hit_deny = DashboardHit::DenyCloudFriend(req.index);

        self.draw_primary_gradient_button(
            lay.btn_always,
            tr("Accetta (Libero)"),
            vm.hovered == Some(hit_always),
            vm.pressed == Some(hit_always),
            false,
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

    // ── Worldwide Search Result Row (`Trovati nel mondo`) ────────────────────────────────────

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
        self.draw_glass_card(rc, 12.0, hovered);

        let avatar = DipRect::new(rc.x + 14.0, rc.y + 12.0, 38.0, 38.0);
        self.draw_platform_medallion(avatar, 11.0, peer.icon, peer.online);

        self.draw_text(
            &peer.display_name,
            &self.formats.setting_label,
            DipRect::new(rc.x + 64.0, rc.y + 10.0, 440.0, 20.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &peer.user_tag,
            &self.formats.mono_small,
            DipRect::new(rc.x + 64.0, rc.y + 32.0, 260.0, 20.0),
            C_CYAN_BRIGHT,
        );

        let status_x = rc.x + 340.0;
        let status_y = rc.y + 39.0;
        if peer.online {
            self.draw_glow_dot(status_x, status_y, 3.6, C_EMERALD);
            self.draw_text(
                "Online",
                &self.formats.small,
                DipRect::new(status_x + 10.0, rc.y + 31.0, 90.0, 18.0),
                C_EMERALD,
            );
        } else {
            if let Ok(b) = solid(&self.rt, C_TEXT_MUTED) {
                self.rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: status_x,
                            y: status_y,
                        },
                        radiusX: 3.4,
                        radiusY: 3.4,
                    },
                    &b,
                    1.5,
                    None,
                );
            }
            self.draw_text(
                "Offline",
                &self.formats.small,
                DipRect::new(status_x + 10.0, rc.y + 31.0, 90.0, 18.0),
                C_TEXT_MUTED,
            );
        }

        let add_btn = DipRect::new(rc.x + rc.w - 158.0, rc.y + 15.0, 144.0, 32.0);
        self.draw_primary_gradient_button(add_btn, tr("+ Aggiungi Amico"), hovered, pressed, false);
        if let Some(clipped) = intersect_rects(add_btn, clip_bounds) {
            hits.push(HitRegion { rect: clipped, hit });
        }
    }

    // ── Direct Tag Search CTA Banner (`Cerca e aggiungi "Nome#12345"`) ────────────────────────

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
            14.0,
            if hovered { C_CYAN_BG_HOVER } else { C_CYAN_BG },
            if hovered { C_CYAN } else { C_CYAN_BORDER },
            1.25,
        );
        self.draw_top_rim(rc, 14.0, if hovered { 0.22 } else { 0.14 });

        let badge = DipRect::new(rc.x + 14.0, rc.y + 12.0, 40.0, 40.0);
        self.fill_and_stroke_rrect(badge, 11.0, rgba(0x0B, 0x1E, 0x2B, 0.92), C_CYAN_BORDER, 1.0);
        self.draw_icon_search(badge.x + 20.0, badge.y + 20.0, C_CYAN_BRIGHT);

        let title = pick(
            format!("Invia richiesta di amicizia a \"{target_tag}\""),
            format!("Send friend request to \"{target_tag}\""),
        );
        self.draw_text(
            &title,
            &self.formats.card_title,
            DipRect::new(rc.x + 66.0, rc.y + 10.0, rc.w - 252.0, 22.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            tr("Consegna E2E globale (Internet) e locale (LAN / Tailscale)"),
            &self.formats.small,
            DipRect::new(rc.x + 66.0, rc.y + 34.0, rc.w - 252.0, 18.0),
            C_TEXT_SECONDARY,
        );

        let btn_rc = DipRect::new(rc.x + rc.w - 174.0, rc.y + 14.0, 160.0, 36.0);
        self.draw_primary_gradient_button(btn_rc, tr("+ Aggiungi Amico"), hovered, pressed, false);

        if let Some(clipped) = intersect_rects(rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::SearchAddByTag,
            });
        }
    }

    // ── Unmissable Centered In-App Approval Modal (`480 × 360` DIP) ───────────────────────────

    unsafe fn draw_pending_approval_modal(
        &self,
        ap: &PendingApprovalVm,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        if ap.request_id.trim().is_empty() {
            return;
        }
        let rt = &self.rt;
        let full = DipRect::new(0.0, 0.0, DASHBOARD_W as f32, DASHBOARD_H as f32);

        // Dark translucent Obsidian backdrop (`#03060D` at 74% alpha): consumes all background clicks
        // so the user cannot accidentally dismiss without making an explicit decision.
        if let Ok(dim) = solid(rt, rgba(0x03, 0x06, 0x0D, 0.74)) {
            rt.FillRectangle(&full.to_d2d(), &dim);
        }
        hits.push(HitRegion {
            rect: full,
            hit: DashboardHit::ModalBackdropConsume,
        });

        // Subtle cyan radial halo behind the frosted glass modal card
        let card = APPROVAL_MODAL_RECT;
        self.fill_radial_glow(
            card.x + card.w * 0.5,
            card.y + 30.0,
            260.0,
            110.0,
            rgba(0x00, 0xD4, 0xFF, 0.14),
            rgba(0x00, 0xD4, 0xFF, 0.0),
        );

        self.draw_modal_glass_card(card, 18.0, C_CYAN, 1.5);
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

        // Row 1: Header title + countdown pill (strictly disjoint rects)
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
            if low_time { C_AMBER_BG } else { C_CYAN_BG },
            if low_time { C_AMBER_BORDER } else { C_CYAN_BORDER },
            1.0,
        );
        let timer_label = format!("{}s", ap.seconds_left);
        self.draw_text(
            &timer_label,
            &self.formats.pill_small,
            layout.timer,
            if low_time { C_AMBER } else { C_CYAN_BRIGHT },
        );

        // Row 2: Device name alone (centered, safe ellipsis if very long; never hides network provenance)
        self.draw_text(
            &ap.from_name,
            &self.formats.title_center,
            layout.device_name,
            C_TEXT_PRIMARY,
        );

        // Row 3: Dedicated semantic network provenance pill (always 100% visible) + optional user tag
        let (loc_bg, loc_border, loc_fg, loc_dot) = match classify_approval_location_tone(loc_label)
        {
            ApprovalLocationTone::LocalLan => (C_EMERALD_BG, C_EMERALD_BORDER, C_EMERALD, C_EMERALD),
            ApprovalLocationTone::Tailscale => (C_CYAN_BG, C_CYAN_BORDER, C_CYAN_BRIGHT, C_CYAN),
            ApprovalLocationTone::ExternalWan => (C_AMBER_BG, C_AMBER_BORDER, C_AMBER, C_AMBER),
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
            self.fill_and_stroke_rrect(tag_rc, 12.0, C_BTN_SEC, C_CARD_BORDER, 1.0);
            self.draw_text(
                tag_str,
                &self.formats.pill_small,
                DipRect::new(tag_rc.x + 8.0, tag_rc.y, (tag_rc.w - 16.0).max(16.0), tag_rc.h),
                C_TEXT_SECONDARY,
            );
        }

        // Row 4: Concise wrapped action line (never clipped at 100% or 150% DPI)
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

        // Row 5: Prominent Security Code box (shown whenever `!security_code.is_empty()`)
        let center_box = layout.center_box;
        if !ap.security_code.trim().is_empty() {
            self.fill_and_stroke_rrect(
                center_box,
                14.0,
                rgba(0x07, 0x1B, 0x2A, 0.92),
                C_CYAN_BORDER,
                1.35,
            );
            self.draw_top_rim(center_box, 14.0, 0.18);
            self.draw_text(
                tr("CODICE DI SICUREZZA"),
                &self.formats.micro_center,
                DipRect::new(center_box.x + 12.0, center_box.y + 14.0, center_box.w - 24.0, 16.0),
                C_CYAN,
            );
            self.draw_text(
                &ap.security_code,
                &self.formats.security_code_big,
                DipRect::new(center_box.x + 12.0, center_box.y + 38.0, center_box.w - 24.0, 46.0),
                C_CYAN_BRIGHT,
            );
            self.draw_text(
                tr("Controlla che questo codice sia uguale sull'altro dispositivo"),
                &self.formats.small_center_wrap,
                DipRect::new(center_box.x + 14.0, center_box.y + 92.0, center_box.w - 28.0, 36.0),
                C_TEXT_SECONDARY,
            );
        } else {
            self.fill_and_stroke_rrect(
                center_box,
                14.0,
                rgb(0x0D, 0x19, 0x29),
                C_CARD_BORDER,
                1.1,
            );
            self.draw_glow_dot(
                center_box.x + center_box.w * 0.5,
                center_box.y + 32.0,
                5.5,
                C_EMERALD,
            );
            self.draw_text(
                tr("Dispositivo già riconosciuto"),
                &self.formats.body_center_bold,
                DipRect::new(center_box.x + 16.0, center_box.y + 50.0, center_box.w - 32.0, 22.0),
                C_EMERALD,
            );
            self.draw_text(
                tr("Scegli se consentire controllo completo, solo vista o rifiutare."),
                &self.formats.small_center_wrap,
                DipRect::new(center_box.x + 16.0, center_box.y + 80.0, center_box.w - 32.0, 40.0),
                C_TEXT_SECONDARY,
            );
        }

        // Row 6: 3 large, non-overlapping action buttons at bottom (`24 + 160 + 10 + 150 + 10 + 102 + 24 = 480`)
        let (lbl_primary, lbl_secondary) = if ap.is_friend_request {
            (tr("Consenti sempre"), tr("Chiedi ogni volta"))
        } else {
            (tr("Controllo completo"), tr("Solo vista"))
        };

        self.draw_primary_gradient_button(
            layout.btn_accept_always,
            lbl_primary,
            vm.hovered == Some(DashboardHit::ApprovalAcceptAlways),
            vm.pressed == Some(DashboardHit::ApprovalAcceptAlways),
            false,
        );
        self.draw_secondary_button(
            layout.btn_accept_once,
            lbl_secondary,
            vm.hovered == Some(DashboardHit::ApprovalAcceptOnce),
            vm.pressed == Some(DashboardHit::ApprovalAcceptOnce),
            false,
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

    // ── Settings View (`Generale` + Collapsible `▸ Avanzate`) ─────────────────────────────────

    unsafe fn draw_settings_scene(
        &self,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;

        // 1. Fixed Top Header (`58 DIP`)
        if let Ok(hb) = solid(rt, C_BG_HEADER) {
            rt.FillRectangle(
                &DipRect::new(0.0, 0.0, DASHBOARD_W as f32, HEADER_H).to_d2d(),
                &hb,
            );
        }
        if let Ok(db) = solid(rt, C_DIVIDER) {
            rt.DrawLine(
                D2D_POINT_2F { x: 0.0, y: HEADER_H },
                D2D_POINT_2F {
                    x: DASHBOARD_W as f32,
                    y: HEADER_H,
                },
                &db,
                1.0,
                None,
            );
        }

        self.draw_secondary_button(
            RECT_BTN_BACK,
            tr("← Indietro"),
            vm.hovered == Some(DashboardHit::NavSelect(NavView::Home)),
            vm.pressed == Some(DashboardHit::NavSelect(NavView::Home)),
            false,
        );
        hits.push(HitRegion {
            rect: RECT_BTN_BACK,
            hit: DashboardHit::NavSelect(NavView::Home),
        });

        let active_gear_rc = DipRect::new(146.0, 15.0, 28.0, 28.0);
        self.fill_radial_glow(
            active_gear_rc.x + 14.0,
            active_gear_rc.y + 14.0,
            24.0,
            20.0,
            rgba(0x00, 0xD4, 0xFF, 0.22),
            rgba(0x00, 0xD4, 0xFF, 0.0),
        );
        self.fill_and_stroke_rrect(active_gear_rc, 8.5, C_CYAN_BG, C_CYAN, 1.1);
        self.draw_top_rim(active_gear_rc, 8.5, 0.24);
        self.draw_icon_gear(active_gear_rc.x + 14.0, active_gear_rc.y + 14.0, C_CYAN_BRIGHT);

        self.draw_text(
            tr("Impostazioni"),
            &self.formats.h1,
            DipRect::new(182.0, 14.0, 180.0, 30.0),
            C_TEXT_PRIMARY,
        );

        if !vm.settings_feedback.is_empty() {
            self.draw_text(
                &vm.settings_feedback,
                &self.formats.small_right,
                DipRect::new(368.0, 14.0, 468.0, 30.0),
                if vm.settings_feedback_is_err {
                    C_AMBER
                } else {
                    C_EMERALD
                },
            );
        }

        // 2. Scrollable Content Area (`y: 68..544`)
        let vp = SETTINGS_VIEWPORT;
        let base_y = vp.y - vm.settings_scroll_y;
        rt.PushAxisAlignedClip(&vp.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

        let div_brush = solid(rt, rgba(0x1F, 0x2E, 0x47, 0.65)).ok();

        // ── Section 1: GENERALE ───────────────────────────────────────────────────────────────
        let gen_card = DipRect::new(vp.x, base_y, vp.w, SETTINGS_GENERAL_CARD_H);
        self.draw_glass_card(gen_card, 14.0, false);
        self.draw_text(
            tr("GENERALE"),
            &self.formats.section,
            DipRect::new(vp.x + 18.0, base_y + 12.0, 240.0, 16.0),
            C_CYAN,
        );

        let gen_row_y = |idx: usize| base_y + 34.0 + (idx as f32) * SETTINGS_GENERAL_ROW_H;

        // Row 0: Lingua (Italiano / English native labels)
        self.draw_settings_row_header(
            vp.x,
            gen_row_y(0),
            SETTINGS_GENERAL_ROW_H,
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
            gen_row_y(1),
            SETTINGS_GENERAL_ROW_H,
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
        self.draw_settings_row_header(
            vp.x,
            gen_row_y(2),
            SETTINGS_GENERAL_ROW_H,
            true,
            &div_brush,
            tr("Quando chiudi la finestra (X)"),
            tr("Scegli se chiudere del tutto o restare nell'area di notifica"),
        );
        self.draw_segmented_track_clipped(
            DipRect::new(vp.x + vp.w - 292.0, gen_row_y(2) + 9.0, 276.0, 32.0),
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
            gen_row_y(3),
            SETTINGS_GENERAL_ROW_H,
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
            gen_row_y(4),
            SETTINGS_GENERAL_ROW_H,
            true,
            &div_brush,
            tr("Aggiornamenti"),
            &vm.settings_update_subtitle,
        );
        let upd_btn_rc = DipRect::new(vp.x + vp.w - 226.0, gen_row_y(4) + 9.0, 210.0, 32.0);
        if vm.settings_update_btn_primary && !vm.settings_update_btn_disabled {
            self.draw_primary_gradient_button(
                upd_btn_rc,
                &vm.settings_update_btn_label,
                vm.hovered == Some(DashboardHit::CheckOrApplyUpdate),
                vm.pressed == Some(DashboardHit::CheckOrApplyUpdate),
                false,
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
            gen_row_y(5),
            SETTINGS_GENERAL_ROW_H,
            true,
            &div_brush,
            tr("Permessi Amministratore + UAC"),
            tr("Controllo completo su finestre Admin e Ctrl+Alt+Canc"),
        );
        if vm.admin_uac_active {
            let ok_rc = DipRect::new(vp.x + vp.w - 126.0, gen_row_y(5) + 10.0, 110.0, 30.0);
            self.fill_and_stroke_rrect(ok_rc, 15.0, C_EMERALD_BG, C_EMERALD_BORDER, 1.0);
            self.draw_glow_dot(ok_rc.x + 22.0, ok_rc.y + 15.0, 3.8, C_EMERALD);
            self.draw_text(
                tr("Attivi"),
                &self.formats.body_center_bold,
                DipRect::new(ok_rc.x + 24.0, ok_rc.y, ok_rc.w - 30.0, ok_rc.h),
                C_EMERALD,
            );
        } else {
            let elev_rc = DipRect::new(vp.x + vp.w - 226.0, gen_row_y(5) + 9.0, 210.0, 32.0);
            let hov = vm.hovered == Some(DashboardHit::InstallOrElevateService);
            let prs = vm.pressed == Some(DashboardHit::InstallOrElevateService);
            self.fill_and_stroke_rrect(
                elev_rc,
                9.0,
                if prs {
                    rgb(0x21, 0x18, 0x06)
                } else if hov {
                    rgb(0x3D, 0x2C, 0x0C)
                } else {
                    C_AMBER_BG
                },
                if hov { C_AMBER } else { C_AMBER_BORDER },
                1.1,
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
        self.draw_glass_card(adv_bar, 13.0, adv_hov);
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
                C_CYAN_BRIGHT
            } else {
                C_TEXT_PRIMARY
            },
        );
        self.draw_text(
            tr("Video, codec, KVM bordo schermo, connessione manuale, Tag e rete"),
            &self.formats.small,
            DipRect::new(adv_bar.x + 18.0, adv_bar.y + 25.0, 560.0, 16.0),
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
            if adv_hov { C_CYAN } else { C_TEXT_SECONDARY },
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
            self.draw_glass_card(video_card, 14.0, false);
            self.draw_text(
                tr("VIDEO & PRESTAZIONI"),
                &self.formats.section,
                DipRect::new(video_card.x + 18.0, video_card.y + 12.0, 260.0, 16.0),
                C_CYAN,
            );

            let rows = advanced_video_rows_spec(
                &vm.settings,
                vm.selected_quality,
                vm.selected_codec,
            );
            let track_w = 344.0;
            for (idx, row) in rows.iter().enumerate() {
                let ry = video_card.y + 32.0 + (idx as f32) * SETTINGS_VIDEO_ROW_H;
                self.draw_settings_row_header(
                    vp.x,
                    ry,
                    SETTINGS_VIDEO_ROW_H,
                    idx > 0,
                    &div_brush,
                    row.title,
                    &row.subtitle,
                );
                let track = DipRect::new(
                    vp.x + vp.w - track_w - 16.0,
                    ry + (SETTINGS_VIDEO_ROW_H - 30.0) * 0.5,
                    track_w,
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
            self.draw_glass_card(net_card, 14.0, false);
            self.draw_text(
                tr("CONNESSIONE MANUALE & RETE"),
                &self.formats.section,
                DipRect::new(net_card.x + 18.0, net_card.y + 12.0, 300.0, 16.0),
                C_CYAN,
            );

            let net_row_y = |idx: usize| net_card.y + 34.0 + (idx as f32) * SETTINGS_NET_ROW_H;

            // Net Row 0: Connessione manuale (IP / Link / PIN)
            self.draw_settings_row_header(
                vp.x,
                net_row_y(0),
                SETTINGS_NET_ROW_H,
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
            self.draw_settings_row_header(
                vp.x,
                net_row_y(1),
                SETTINGS_NET_ROW_H,
                true,
                &div_brush,
                tr("Aggiungi per Tag o Codice"),
                &tag_sub,
            );
            let copy_tag_rc = DipRect::new(vp.x + vp.w - 344.0, net_row_y(1) + 11.0, 102.0, 32.0);
            let edit_tag_rc = DipRect::new(vp.x + vp.w - 234.0, net_row_y(1) + 11.0, 96.0, 32.0);
            let add_tag_rc = DipRect::new(vp.x + vp.w - 130.0, net_row_y(1) + 11.0, 114.0, 32.0);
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
                net_row_y(2),
                SETTINGS_NET_ROW_H,
                true,
                &div_brush,
                tr("Chiave Personale & Ospiti"),
                key_sub,
            );
            let key_btn = DipRect::new(vp.x + vp.w - 284.0, net_row_y(2) + 11.0, 134.0, 32.0);
            let inv_btn = DipRect::new(vp.x + vp.w - 142.0, net_row_y(2) + 11.0, 126.0, 32.0);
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
                net_row_y(3),
                SETTINGS_NET_ROW_H,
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
                net_row_y(4),
                SETTINGS_NET_ROW_H,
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

            // Net Row 5: Bordo KVM (Mouse condiviso)
            self.draw_settings_row_header(
                vp.x,
                net_row_y(5),
                SETTINGS_NET_ROW_H,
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
                net_row_y(6),
                SETTINGS_NET_ROW_H,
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

            // Net Row 7: Max Client Simultanei (1..4, click cycles)
            self.draw_settings_row_header(
                vp.x,
                net_row_y(7),
                SETTINGS_NET_ROW_H,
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
            let max_cli_btn =
                DipRect::new(vp.x + vp.w - 176.0, net_row_y(7) + 11.0, 160.0, 32.0);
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

            // Net Row 8: Server Relay UDP (opzionale, imposta/cancella da appunti)
            self.draw_settings_row_header(
                vp.x,
                net_row_y(8),
                SETTINGS_NET_ROW_H,
                true,
                &div_brush,
                tr("Server Relay UDP"),
                &vm.relay_display,
            );
            let relay_btn =
                DipRect::new(vp.x + vp.w - 176.0, net_row_y(8) + 11.0, 160.0, 32.0);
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

            // Net Row 9: Stato Driver Opzionali (Virtual Display & ViGEm Gamepad)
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

            // Net Row 10: Display Virtuale (1-click driver installer)
            self.draw_settings_row_header(
                vp.x,
                net_row_y(10),
                SETTINGS_NET_ROW_H,
                true,
                &div_brush,
                tr("Display Virtuale"),
                tr("Driver monitor virtuale 1-click (headless, 20:9, 120Hz)"),
            );
            let vdd_btn = install_virtual_display_btn_rect(vp.x, net_card.y);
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

            // Optional active guest invites strip inside Net Card (revocable with ×)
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
                let mut gx = vp.x + 18.0;
                for inv in vm.guest_invites.iter().take(4) {
                    let iw = 186.0;
                    let item_rc = DipRect::new(gx, gy + 22.0, iw, 32.0);
                    self.fill_and_stroke_rrect(item_rc, 8.0, C_INPUT_BG, C_CARD_BORDER, 1.0);
                    let lbl = format!("{} · {}", inv.name, inv.access_label);
                    self.draw_text(
                        &lbl,
                        &self.formats.small,
                        DipRect::new(gx + 10.0, gy + 22.0, iw - 36.0, 32.0),
                        C_TEXT_PRIMARY,
                    );
                    let rem_rc = DipRect::new(gx + iw - 26.0, gy + 27.0, 22.0, 22.0);
                    let rem_hov = vm.hovered == Some(DashboardHit::CardRemove(inv.combo_index));
                    self.fill_and_stroke_rrect(
                        rem_rc,
                        6.0,
                        if rem_hov { C_ROSE_BG_HOVER } else { C_BTN_SEC },
                        if rem_hov { C_ROSE_BORDER } else { C_CARD_BORDER },
                        1.0,
                    );
                    self.draw_icon_close(
                        rem_rc.x + 11.0,
                        rem_rc.y + 11.0,
                        if rem_hov { C_ROSE_TEXT } else { C_TEXT_MUTED },
                    );
                    if let Some(c) = intersect_rects(rem_rc, vp) {
                        hits.push(HitRegion {
                            rect: c,
                            hit: DashboardHit::CardRemove(inv.combo_index),
                        });
                    }
                    gx += iw + 10.0;
                }
            }

            // Reset Defaults Footer Button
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

        let max_scroll =
            compute_settings_max_scroll(vm.show_advanced_settings, vm.guest_invites.len());
        self.draw_scrollbar(vp, vm.settings_scroll_y, max_scroll);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_settings_row_header(
        &self,
        card_x: f32,
        ry: f32,
        row_h: f32,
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
                        x: card_x + CONTENT_W - 18.0,
                        y: ry,
                    },
                    db,
                    1.0,
                    None,
                );
            }
        }
        let title_y = ry + if row_h >= 50.0 { 7.0 } else { 5.0 };
        let sub_y = ry + if row_h >= 50.0 { 26.0 } else { 23.0 };
        self.draw_text(
            title,
            &self.formats.setting_label,
            DipRect::new(card_x + 18.0, title_y, 410.0, 18.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            subtitle,
            &self.formats.small,
            DipRect::new(card_x + 18.0, sub_y, 410.0, 16.0),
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
        self.fill_and_stroke_rrect(track, 9.0, C_TRACK_BG, C_CARD_BORDER, 1.0);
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

    unsafe fn draw_scrollbar(&self, viewport: DipRect, scroll_y: f32, max_scroll: f32) {
        if max_scroll <= 0.5 {
            return;
        }
        let track = DipRect::new(
            viewport.x + viewport.w + 6.0,
            viewport.y + 4.0,
            4.0,
            viewport.h - 8.0,
        );
        self.fill_rrect(track, 2.0, rgba(0x94, 0xA3, 0xB8, 0.14));
        let ratio = (viewport.h / (viewport.h + max_scroll)).clamp(0.18, 0.88);
        let thumb_h = (track.h * ratio).max(24.0);
        let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_y = track.y + (track.h - thumb_h) * frac;
        self.fill_rrect(
            DipRect::new(track.x, thumb_y, track.w, thumb_h),
            2.0,
            rgba(0x22, 0xD3, 0xEE, 0.65),
        );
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
        self.draw_obsidian_canvas(w, h);
        // Subtle inner frosted glass frame & specular top-rim around standalone modal dialog
        let frame = DipRect::new(0.5, 0.5, w - 1.0, h - 1.0);
        if let Ok(fb) = solid(&self.rt, C_CARD_BORDER) {
            self.rt.DrawRectangle(&frame.to_d2d(), &fb, 1.0, None);
        }
        self.draw_top_rim(DipRect::new(0.0, 0.0, w, h), 8.0, 0.18);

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
                    9.0,
                );
                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 118.0, w - 48.0, 30.0),
                        if vm.feedback_is_err {
                            C_ROSE_TEXT
                        } else {
                            C_EMERALD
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
                self.draw_primary_gradient_button(
                    submit_rc,
                    tr("Salva nome"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    false,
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
                    C_CYAN,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_MANUAL_TARGET.0 as f32,
                        RECT_MODAL_MANUAL_TARGET.1 as f32,
                        RECT_MODAL_MANUAL_TARGET.2 as f32,
                        RECT_MODAL_MANUAL_TARGET.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    9.0,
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
                    9.0,
                );
                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 192.0, w - 48.0, 36.0),
                        if vm.feedback_is_err {
                            C_ROSE_TEXT
                        } else {
                            C_EMERALD
                        },
                    );
                }
                let submit_rc = DipRect::new(24.0, h - 50.0, 280.0, 34.0);
                self.draw_primary_gradient_button(
                    submit_rc,
                    tr("Connetti"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    false,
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
                    C_CYAN,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_KEY_INPUT.0 as f32,
                        RECT_MODAL_KEY_INPUT.1 as f32,
                        RECT_MODAL_KEY_INPUT.2 as f32,
                        RECT_MODAL_KEY_INPUT.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    9.0,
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

                // Quick PIN & Link strip
                let pin_strip = DipRect::new(24.0, 128.0, w - 48.0, 42.0);
                self.fill_and_stroke_rrect(pin_strip, 10.0, C_INPUT_BG, C_CARD_BORDER, 1.0);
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
                            C_EMERALD
                        },
                    );
                }

                let submit_rc = DipRect::new(24.0, h - 50.0, 286.0, 34.0);
                self.draw_primary_gradient_button(
                    submit_rc,
                    tr("Salva Chiave Personale"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    false,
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
                    9.0,
                );
                self.draw_text(
                    tr("PERMESSO DI ACCESSO"),
                    &self.formats.section,
                    DipRect::new(24.0, 112.0, 240.0, 16.0),
                    C_CYAN,
                );
                let track = DipRect::new(24.0, 134.0, 382.0, 42.0);
                self.fill_and_stroke_rrect(track, 11.0, C_TRACK_BG, C_CARD_BORDER, 1.0);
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
                self.draw_primary_gradient_button(
                    submit_rc,
                    tr("Crea e Copia Codice Invito"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    false,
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
                    C_CYAN,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_ADD_CODE.0 as f32,
                        RECT_MODAL_ADD_CODE.1 as f32,
                        RECT_MODAL_ADD_CODE.2 as f32,
                        RECT_MODAL_ADD_CODE.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    9.0,
                );
                let add_btn = DipRect::new(24.0, 128.0, 432.0, 36.0);
                self.draw_primary_gradient_button(
                    add_btn,
                    tr("Invia Richiesta"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    false,
                );
                hits.push(HitRegion {
                    rect: add_btn,
                    hit: ModalHit::Submit,
                });
                if let Ok(div_b) = solid(&self.rt, C_DIVIDER) {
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
                    9.0,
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
                            C_ROSE_TEXT
                        } else {
                            C_EMERALD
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
                    C_CYAN,
                );
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_USERNAME_INPUT.0 as f32,
                        RECT_MODAL_USERNAME_INPUT.1 as f32,
                        RECT_MODAL_USERNAME_INPUT.2 as f32,
                        RECT_MODAL_USERNAME_INPUT.3 as f32,
                    ),
                    vm.focused_edit == 1,
                    9.0,
                );
                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 126.0, 382.0, 42.0),
                        if vm.feedback_is_err {
                            C_ROSE_TEXT
                        } else {
                            C_EMERALD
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
                self.draw_primary_gradient_button(
                    submit_rc,
                    tr("Salva Username"),
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    false,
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

    // ── Reusable Direct2D Components ──────────────────────────────────────────────────────────

    unsafe fn draw_velox_v_emblem(&self, ox: f32, oy: f32) {
        let Ok(path) = self.d2d_factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = path.Open() else {
            return;
        };
        sink.BeginFigure(
            D2D_POINT_2F {
                x: ox + 8.5,
                y: oy + 9.5,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        sink.AddLines(&[
            D2D_POINT_2F {
                x: ox + 14.0,
                y: oy + 9.5,
            },
            D2D_POINT_2F {
                x: ox + 18.0,
                y: oy + 20.5,
            },
            D2D_POINT_2F {
                x: ox + 22.0,
                y: oy + 9.5,
            },
            D2D_POINT_2F {
                x: ox + 27.5,
                y: oy + 9.5,
            },
            D2D_POINT_2F {
                x: ox + 20.0,
                y: oy + 27.5,
            },
            D2D_POINT_2F {
                x: ox + 16.0,
                y: oy + 27.5,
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

    unsafe fn draw_glass_card(&self, rc: DipRect, radius: f32, hovered: bool) {
        // Soft ambient drop shadow to lift frosted glass off the Obsidian canvas
        let shadow_rc = DipRect::new(rc.x, rc.y + 2.0, rc.w, rc.h);
        self.fill_rrect(shadow_rc, radius, C_CARD_SHADOW);

        let (top_c, bot_c, border_c, border_w, rim_alpha) = if hovered {
            (C_CARD_HOVER_TOP, C_CARD_HOVER_BOT, C_CARD_BORDER_HOVER, 1.15, 0.16)
        } else {
            (C_CARD_TOP, C_CARD_BOT, C_CARD_BORDER, 1.0, 0.12)
        };
        if let Ok(grad) = vertical_gradient(&self.rt, rc, top_c, bot_c) {
            self.rt.FillRoundedRectangle(&rc.rounded(radius), &grad);
        }
        self.draw_top_rim(rc, radius, rim_alpha);
        if let Ok(border_b) = solid(&self.rt, border_c) {
            self.rt
                .DrawRoundedRectangle(&rc.rounded(radius), &border_b, border_w, None);
        }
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

        if let Ok(grad) = vertical_gradient(
            &self.rt,
            rc,
            rgba(0x10, 0x1A, 0x2F, 0.96),
            rgba(0x0A, 0x11, 0x20, 0.98),
        ) {
            self.rt.FillRoundedRectangle(&rc.rounded(radius), &grad);
        }
        self.draw_top_rim(rc, radius, 0.22);
        if let Ok(bb) = solid(&self.rt, border_color) {
            self.rt
                .DrawRoundedRectangle(&rc.rounded(radius), &bb, border_w, None);
        }
    }

    unsafe fn draw_input_box(&self, rc: DipRect, focused: bool, radius: f32) {
        let shadow_rc = DipRect::new(rc.x, rc.y + 2.0, rc.w, rc.h);
        self.fill_rrect(shadow_rc, radius, rgba(0x00, 0x00, 0x00, 0.28));

        if focused {
            let outer_halo = DipRect::new(rc.x - 3.0, rc.y - 3.0, rc.w + 6.0, rc.h + 6.0);
            if let Ok(hb) = solid(&self.rt, rgba(0x00, 0xD4, 0xFF, 0.11)) {
                self.rt
                    .DrawRoundedRectangle(&outer_halo.rounded(radius + 3.0), &hb, 3.0, None);
            }
            let halo = DipRect::new(rc.x - 1.2, rc.y - 1.2, rc.w + 2.4, rc.h + 2.4);
            if let Ok(hb) = solid(&self.rt, rgba(0x00, 0xD4, 0xFF, 0.28)) {
                self.rt
                    .DrawRoundedRectangle(&halo.rounded(radius + 1.2), &hb, 2.0, None);
            }
        }
        self.fill_and_stroke_rrect(
            rc,
            radius,
            C_INPUT_BG,
            if focused { C_CYAN } else { C_INPUT_BORDER },
            if focused { 1.35 } else { 1.0 },
        );
        self.draw_top_rim(rc, radius, if focused { 0.16 } else { 0.09 });
    }

    unsafe fn draw_segmented_pill(&self, rc: DipRect, label: &str, active: bool, hovered: bool) {
        if active {
            self.fill_and_stroke_rrect(rc, 8.0, C_CYAN_BG, C_CYAN, 1.2);
            self.draw_top_rim(rc, 8.0, 0.20);
            self.draw_text(label, &self.formats.body_center_bold, rc, C_CYAN_BRIGHT);
        } else {
            if hovered {
                self.fill_rrect(rc, 8.0, rgba(0x94, 0xA3, 0xB8, 0.10));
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
            self.fill_and_stroke_rrect(rc, 6.5, C_CYAN_BG, C_CYAN, 1.15);
            self.draw_top_rim(rc, 6.5, 0.18);
            self.draw_text(label, &self.formats.pill_small, rc, C_CYAN_BRIGHT);
        } else {
            if hovered {
                self.fill_rrect(rc, 6.5, rgba(0x94, 0xA3, 0xB8, 0.10));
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

    unsafe fn draw_primary_gradient_button(
        &self,
        rc: DipRect,
        label: &str,
        hovered: bool,
        pressed: bool,
        with_play_icon: bool,
    ) {
        let (c0, c1, c2) = if pressed {
            (C_SKY_DEEP, C_HYPER_BLUE, C_HYPER_BLUE_DEEP)
        } else if hovered {
            (C_CYAN_BRIGHT, C_CYAN, C_BLUE_BRIGHT)
        } else {
            (C_CYAN, C_SKY, C_HYPER_BLUE)
        };
        if hovered && !pressed {
            let halo = DipRect::new(rc.x - 1.5, rc.y - 1.5, rc.w + 3.0, rc.h + 3.0);
            if let Ok(hb) = solid(&self.rt, rgba(0x00, 0xD4, 0xFF, 0.28)) {
                self.rt
                    .DrawRoundedRectangle(&halo.rounded(11.5), &hb, 2.8, None);
            }
        }
        if let Ok(grad) = linear_gradient_3(&self.rt, rc, c0, c1, 0.36, c2) {
            self.rt.FillRoundedRectangle(&rc.rounded(10.0), &grad);
        }
        self.draw_top_rim(rc, 10.0, if hovered { 0.48 } else { 0.36 });
        if let Ok(sheen) = solid(&self.rt, rgba(0xFF, 0xFF, 0xFF, if hovered { 0.28 } else { 0.16 }))
        {
            self.rt
                .DrawRoundedRectangle(&rc.rounded(10.0), &sheen, 0.95, None);
        }
        let text_rc = if with_play_icon {
            DipRect::new(rc.x, rc.y, rc.w - 14.0, rc.h)
        } else {
            rc
        };
        self.draw_text_shadowed(
            label,
            &self.formats.body_center_bold,
            text_rc,
            C_WHITE,
            rgba(0x03, 0x0A, 0x1A, 0.50),
        );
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
            (C_INPUT_BG, C_DIVIDER, C_TEXT_MUTED)
        } else if pressed {
            (C_BTN_SEC_PRESS, C_CARD_BORDER, C_TEXT_PRIMARY)
        } else if hovered {
            (C_BTN_SEC_HOVER, C_CARD_BORDER_HOVER, C_TEXT_PRIMARY)
        } else {
            (C_BTN_SEC, C_CARD_BORDER, C_TEXT_PRIMARY)
        };
        self.fill_and_stroke_rrect(rc, 9.0, bg, border, 1.0);
        if !disabled {
            self.draw_top_rim(rc, 9.0, if hovered { 0.16 } else { 0.10 });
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
            rgba(0x06, 0x1E, 0x30, 0.95)
        } else if hovered {
            C_CYAN_BG_HOVER
        } else {
            C_CYAN_BG
        };
        self.fill_and_stroke_rrect(
            rc,
            9.5,
            bg,
            if hovered { C_CYAN } else { C_CYAN_BORDER },
            1.1,
        );
        self.draw_top_rim(rc, 9.5, if hovered { 0.24 } else { 0.14 });
        self.draw_text(
            label,
            &self.formats.pill_small,
            rc,
            if hovered { C_WHITE } else { C_CYAN_BRIGHT },
        );
    }

    unsafe fn draw_danger_button(&self, rc: DipRect, label: &str, hovered: bool, pressed: bool) {
        let bg = if pressed {
            rgba(0x21, 0x0C, 0x15, 0.96)
        } else if hovered {
            C_ROSE_BG_HOVER
        } else {
            C_ROSE_BG
        };
        self.fill_and_stroke_rrect(
            rc,
            9.0,
            bg,
            if hovered { C_ROSE } else { C_ROSE_BORDER },
            1.1,
        );
        self.draw_top_rim(rc, 9.0, if hovered { 0.18 } else { 0.11 });
        self.draw_text(
            label,
            &self.formats.body_center_bold,
            rc,
            if hovered { C_WHITE } else { C_ROSE_TEXT },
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
            (C_INPUT_BG, C_DIVIDER, C_TEXT_MUTED)
        } else if pressed {
            (C_BTN_SEC_PRESS, C_CARD_BORDER, C_TEXT_PRIMARY)
        } else if hovered {
            (C_BTN_SEC_HOVER, C_CARD_BORDER_HOVER, C_TEXT_PRIMARY)
        } else {
            (C_BTN_SEC, C_CARD_BORDER, C_TEXT_PRIMARY)
        };
        self.fill_and_stroke_rrect(rc, 8.0, bg, border, 1.0);
        if !disabled {
            self.draw_top_rim(rc, 8.0, if hovered { 0.16 } else { 0.10 });
        }
        self.draw_text(label, &self.formats.pill_small, rc, fg);
    }

    unsafe fn draw_glow_dot(&self, cx: f32, cy: f32, radius: f32, color: D2D1_COLOR_F) {
        let outer_halo = D2D1_COLOR_F { a: 0.15, ..color };
        if let Ok(ob) = solid(&self.rt, outer_halo) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: radius + 4.5,
                    radiusY: radius + 4.5,
                },
                &ob,
            );
        }
        let mid_halo = D2D1_COLOR_F { a: 0.32, ..color };
        if let Ok(hb) = solid(&self.rt, mid_halo) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: radius + 2.2,
                    radiusY: radius + 2.2,
                },
                &hb,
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

    unsafe fn draw_icon_copy(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let front = DipRect::new(cx - 2.0, cy - 2.0, 6.5, 7.5);
        self.rt
            .DrawRoundedRectangle(&front.rounded(1.4), &b, 1.25, None);
        // Back offset sheet L-corner (top & left edges only so it never clashes with front box)
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx - 4.5,
                y: cy - 4.5,
            },
            D2D_POINT_2F {
                x: cx + 1.8,
                y: cy - 4.5,
            },
            &b,
            1.25,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx - 4.5,
                y: cy - 4.5,
            },
            D2D_POINT_2F {
                x: cx - 4.5,
                y: cy + 2.5,
            },
            &b,
            1.25,
            None,
        );
    }

    // ── Crisp Direct2D Vector Icons ───────────────────────────────────────────────────────────

    unsafe fn draw_icon_monitor(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let screen = DipRect::new(cx - 9.5, cy - 8.0, 19.0, 12.5);
        self.rt
            .DrawRoundedRectangle(&screen.rounded(2.0), &b, 1.7, None);
        self.rt.DrawLine(
            D2D_POINT_2F { x: cx, y: cy + 4.5 },
            D2D_POINT_2F { x: cx, y: cy + 8.5 },
            &b,
            1.7,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx - 5.5,
                y: cy + 8.5,
            },
            D2D_POINT_2F {
                x: cx + 5.5,
                y: cy + 8.5,
            },
            &b,
            1.7,
            None,
        );
    }

    unsafe fn draw_icon_phone(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let body = DipRect::new(cx - 5.5, cy - 9.5, 11.0, 19.0);
        self.rt
            .DrawRoundedRectangle(&body.rounded(2.5), &b, 1.7, None);
        self.rt.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy + 6.2 },
                radiusX: 1.2,
                radiusY: 1.2,
            },
            &b,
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
                radiusX: 5.5,
                radiusY: 5.5,
            },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx + 2.5,
                y: cy + 2.5,
            },
            D2D_POINT_2F {
                x: cx + 6.8,
                y: cy + 6.8,
            },
            &b,
            1.8,
            None,
        );
    }

    unsafe fn draw_icon_qr(&self, x: f32, y: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        for (rx, ry) in [(x, y), (x + 9.0, y), (x, y + 9.0)] {
            self.rt
                .DrawRectangle(&DipRect::new(rx, ry, 6.0, 6.0).to_d2d(), &b, 1.4, None);
            self.rt
                .FillRectangle(&DipRect::new(rx + 2.0, ry + 2.0, 2.0, 2.0).to_d2d(), &b);
        }
        self.rt
            .FillRectangle(&DipRect::new(x + 9.0, y + 9.0, 2.6, 2.6).to_d2d(), &b);
        self.rt
            .FillRectangle(&DipRect::new(x + 12.6, y + 12.6, 2.6, 2.6).to_d2d(), &b);
        self.rt
            .FillRectangle(&DipRect::new(x + 12.6, y + 9.0, 2.6, 2.2).to_d2d(), &b);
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
        let r = 6.8_f32;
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
            self.rt.DrawGeometry(&path, &b, 1.7, None);
        }
        let tip = pts[0];
        self.rt.DrawLine(
            tip,
            D2D_POINT_2F {
                x: tip.x - 4.2,
                y: tip.y + 0.6,
            },
            &b,
            1.7,
            None,
        );
        self.rt.DrawLine(
            tip,
            D2D_POINT_2F {
                x: tip.x - 0.6,
                y: tip.y - 4.2,
            },
            &b,
            1.7,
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
                    x: cx + 4.3 * c,
                    y: cy + 4.3 * s,
                },
                D2D_POINT_2F {
                    x: cx + 6.5 * c,
                    y: cy + 6.5 * s,
                },
                &b,
                1.6,
                None,
            );
        }
        self.rt.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: 4.3,
                radiusY: 4.3,
            },
            &b,
            1.5,
            None,
        );
        self.rt.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: 1.7,
                radiusY: 1.7,
            },
            &b,
            1.3,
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

    unsafe fn draw_text_shadowed(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rc: DipRect,
        color: D2D1_COLOR_F,
        shadow: D2D1_COLOR_F,
    ) {
        self.draw_text(
            text,
            fmt,
            DipRect::new(rc.x, rc.y + 1.0, rc.w, rc.h),
            shadow,
        );
        self.draw_text(text, fmt, rc, color);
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
) -> Result<ID2D1DCRenderTarget, String> {
    let make_props = |rt_type| D2D1_RENDER_TARGET_PROPERTIES {
        r#type: rt_type,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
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

unsafe fn linear_gradient_3(
    rt: &ID2D1DCRenderTarget,
    rc: DipRect,
    start: D2D1_COLOR_F,
    mid: D2D1_COLOR_F,
    mid_pos: f32,
    end: D2D1_COLOR_F,
) -> windows::core::Result<ID2D1Brush> {
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: start,
        },
        D2D1_GRADIENT_STOP {
            position: mid_pos,
            color: mid,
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

unsafe fn vertical_gradient_3(
    rt: &ID2D1DCRenderTarget,
    rc: DipRect,
    top: D2D1_COLOR_F,
    mid: D2D1_COLOR_F,
    mid_pos: f32,
    bot: D2D1_COLOR_F,
) -> windows::core::Result<ID2D1Brush> {
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: top,
        },
        D2D1_GRADIENT_STOP {
            position: mid_pos,
            color: mid,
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
    let ui = "Segoe UI";
    let mono = "Consolas";
    Ok(TextFormats {
        brand: make_text_format(
            dw,
            ui,
            20.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        h1: make_text_format(
            dw,
            ui,
            19.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        h2_center: make_text_format(
            dw,
            ui,
            18.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        title_center: make_text_format(
            dw,
            ui,
            14.5,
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
        section: make_text_format(
            dw,
            ui,
            10.0,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        device_name: make_text_format(
            dw,
            ui,
            16.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        card_title: make_text_format(
            dw,
            ui,
            15.0,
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
            11.0,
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
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        micro_center: make_text_format(
            dw,
            ui,
            11.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
    })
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
    fn hit_test_prefers_topmost_buttons_and_modal_over_backdrop() {
        let regions = vec![
            HitRegion {
                rect: DipRect::new(0.0, 0.0, 860.0, 560.0),
                hit: DashboardHit::CloseQrModal,
            },
            HitRegion {
                rect: QR_MODAL_RECT,
                hit: DashboardHit::ModalBackdropConsume,
            },
            HitRegion {
                rect: QR_CLOSE_BTN_RECT,
                hit: DashboardHit::CloseQrModal,
            },
        ];
        // Outside modal closes it
        assert_eq!(hit_test(&regions, 20.0, 20.0), Some(DashboardHit::CloseQrModal));
        // Inside modal card (not on Close button) is absorbed
        assert_eq!(
            hit_test(&regions, 430.0, 220.0),
            Some(DashboardHit::ModalBackdropConsume)
        );
        // Clicking Chiudi closes it
        assert_eq!(
            hit_test(&regions, 430.0, 492.0),
            Some(DashboardHit::CloseQrModal)
        );
    }

    #[test]
    fn grid_and_settings_scroll_bounds_are_consistent() {
        // 6 cards (3 rows of 2) fit in Home with zero scroll when no active client banner
        assert_eq!(compute_grid_max_scroll(0, false), 0.0);
        assert_eq!(compute_grid_max_scroll(6, false), 0.0);
        assert!(compute_grid_max_scroll(7, false) > 80.0);
        assert!(compute_grid_max_scroll(9, false) > compute_grid_max_scroll(7, false));
        // With active client banner, 6 cards need scrolling
        assert!(compute_grid_max_scroll(6, true) > 20.0);

        // Collapsed Settings (6 rows in GENERALE including Language + Advanced accordion)
        // fits with zero scroll; expanded Settings scrolls smoothly.
        const {
            assert!(SETTINGS_GENERAL_ROW_COUNT == 6);
            assert!(
                34.0 + (SETTINGS_GENERAL_ROW_COUNT as f32) * SETTINGS_GENERAL_ROW_H
                    < SETTINGS_GENERAL_CARD_H
            );
            assert!(SETTINGS_ADV_TOGGLE_Y >= SETTINGS_GENERAL_CARD_H + 10.0);
            assert!(SETTINGS_VIDEO_CARD_Y >= SETTINGS_ADV_TOGGLE_Y + SETTINGS_ADV_TOGGLE_H + 10.0);
            assert!(SETTINGS_NET_CARD_Y >= SETTINGS_VIDEO_CARD_Y + SETTINGS_VIDEO_CARD_H + 10.0);
        }
        assert_eq!(compute_settings_max_scroll(false, 0), 0.0);
        assert!(compute_settings_max_scroll(true, 0) > 600.0);
        assert!(
            compute_settings_max_scroll(true, 2) > compute_settings_max_scroll(true, 0)
        );
    }

    #[test]
    fn widescreen_canvas_fits_1080p_at_150_percent_dpi() {
        let outer_h_150 = ((DASHBOARD_H + 39) as f32) * 1.5;
        let outer_w_150 = ((DASHBOARD_W + 16) as f32) * 1.5;
        assert!(outer_h_150 < 950.0);
        assert!(outer_w_150 < 1400.0);
    }

    #[test]
    fn home_header_strip_and_search_controls_do_not_overlap() {
        let header = [RECT_BTN_UPDATE_HEADER, RECT_BTN_SETTINGS];
        for r in header {
            assert!(r.x >= PAD_X && r.x + r.w <= PAD_X + CONTENT_W + 0.5);
            assert!(r.y >= 0.0 && r.y + r.h <= HEADER_H);
        }
        assert!(intersect_rects(header[0], header[1]).is_none());

        let strip = [
            RECT_BTN_RENAME,
            RECT_BTN_COPY_MY_TAG,
            RECT_TOGGLE_READY,
            RECT_BTN_QR,
        ];
        for i in 0..strip.len() {
            assert!(strip[i].x >= STRIP_RECT.x && strip[i].x + strip[i].w <= STRIP_RECT.x + STRIP_RECT.w);
            assert!(strip[i].y >= STRIP_RECT.y && strip[i].y + strip[i].h <= STRIP_RECT.y + STRIP_RECT.h);
            for j in (i + 1)..strip.len() {
                assert!(
                    intersect_rects(strip[i], strip[j]).is_none(),
                    "strip controls {i} and {j} overlap"
                );
            }
        }
        // Verify QUESTO PC two-zone hero strip: device name, discrete Rinomina, and clickable
        // monospace #XXXXX tag chip (`RECT_BTN_COPY_MY_TAG`) have zero overlap.
        let pc_name_rc = DipRect::new(42.0, 87.0, 248.0, 24.0);
        let ready_title_rc = DipRect::new(408.0, 84.0, 176.0, 20.0);
        let ready_sub_rc = DipRect::new(408.0, 106.0, 176.0, 18.0);
        assert!(intersect_rects(pc_name_rc, RECT_BTN_RENAME).is_none());
        assert!(intersect_rects(pc_name_rc, RECT_BTN_COPY_MY_TAG).is_none());
        assert!(intersect_rects(ready_title_rc, ready_sub_rc).is_none());
        assert!(intersect_rects(ready_title_rc, RECT_TOGGLE_READY).is_none());
        assert!(intersect_rects(ready_sub_rc, RECT_TOGGLE_READY).is_none());

        // Verify Device Card layout has zero overlap across medallion, title, status, remove `×`,
        // single primary `Connetti` button, and dual offline `Accendi` + `Connetti` buttons.
        let card = DipRect::new(PAD_X, 220.0, CARD_W, CARD_H);
        let card_avatar = DipRect::new(card.x + 16.0, card.y + 24.0, 46.0, 46.0);
        let card_rem = DipRect::new(card.x + card.w - 28.0, card.y + 7.0, 19.0, 19.0);
        let card_online_title = DipRect::new(card.x + 76.0, card.y + 21.0, 190.0, 24.0);
        let card_online_btn = DipRect::new(card.x + card.w - 122.0, card.y + 31.0, 106.0, 36.0);
        for (a, b) in [
            (card_avatar, card_online_title),
            (card_online_title, card_online_btn),
            (card_online_title, card_rem),
            (card_rem, card_online_btn),
        ] {
            assert!(intersect_rects(a, b).is_none());
        }
        let card_dual_title = DipRect::new(card.x + 76.0, card.y + 21.0, 138.0, 24.0);
        let card_wake_btn = DipRect::new(card.x + card.w - 176.0, card.y + 31.0, 72.0, 36.0);
        let card_conn_btn = DipRect::new(card.x + card.w - 98.0, card.y + 31.0, 82.0, 36.0);
        for (a, b) in [
            (card_avatar, card_dual_title),
            (card_dual_title, card_wake_btn),
            (card_wake_btn, card_conn_btn),
            (card_rem, card_conn_btn),
            (card_rem, card_wake_btn),
        ] {
            assert!(intersect_rects(a, b).is_none());
        }

        for active in [false, true] {
            let s_box = search_box_rect(active);
            let s_code = search_code_link_rect(active);
            let s_ref = search_refresh_rect(active);
            let s_clr = search_clear_rect(active);
            assert!(intersect_rects(s_box, s_code).is_none());
            assert!(intersect_rects(s_code, s_ref).is_none());
            assert!(intersect_rects(s_box, s_ref).is_none());
            assert!(s_clr.x >= s_box.x && s_clr.x + s_clr.w <= s_box.x + s_box.w);
            assert!(s_ref.x + s_ref.w <= PAD_X + CONTENT_W + 0.5);
            let gv = grid_viewport(active);
            assert!(s_box.y + s_box.h < gv.y);
            assert!(gv.y + gv.h <= GRID_BOTTOM_Y + 0.5);
        }

        // Upgraded QR Modal: QR box, Tag+AccessCode info card, 3 copy buttons, and Close button
        // must all fit cleanly inside QR_MODAL_RECT (inside 860x560) with zero overlap.
        let qr_modal = QR_MODAL_RECT;
        assert!(qr_modal.x >= 0.0 && qr_modal.y >= 0.0);
        assert!(qr_modal.x + qr_modal.w <= DASHBOARD_W as f32);
        assert!(qr_modal.y + qr_modal.h <= DASHBOARD_H as f32);
        let qr_box = DipRect::new(
            (qr_modal.x + (qr_modal.w - 224.0) * 0.5).floor(),
            (qr_modal.y + 64.0).floor(),
            224.0,
            224.0,
        );
        let qr_parts = [
            qr_box,
            QR_INFO_BOX_RECT,
            QR_COPY_TAG_BTN_RECT,
            QR_COPY_CODE_BTN_RECT,
            QR_COPY_LINK_BTN_RECT,
            QR_CLOSE_BTN_RECT,
        ];
        for i in 0..qr_parts.len() {
            assert!(qr_parts[i].x >= qr_modal.x);
            assert!(qr_parts[i].y >= qr_modal.y);
            assert!(qr_parts[i].x + qr_parts[i].w <= qr_modal.x + qr_modal.w);
            assert!(qr_parts[i].y + qr_parts[i].h <= qr_modal.y + qr_modal.h);
            for j in (i + 1)..qr_parts.len() {
                assert!(
                    intersect_rects(qr_parts[i], qr_parts[j]).is_none(),
                    "QR modal parts {i} and {j} overlap"
                );
            }
        }

        // Persistent Incoming Friend Request notification card has zero overlap across all badges,
        // labels, and 3 action buttons (Accetta Libero / Conferma / Rifiuta).
        let req_card = DipRect::new(PAD_X, 220.0, CONTENT_W, PENDING_FRIEND_CARD_H);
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
                    "pending friend card parts {i} and {j} overlap"
                );
            }
        }
    }

    #[test]
    fn advanced_settings_rows_cover_all_video_and_network_controls() {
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
    }

    #[test]
    fn modal_controls_fit_inside_bounds_without_overlap() {
        let rename = [
            DipRect::new(
                RECT_MODAL_RENAME_INPUT.0 as f32,
                RECT_MODAL_RENAME_INPUT.1 as f32,
                RECT_MODAL_RENAME_INPUT.2 as f32,
                RECT_MODAL_RENAME_INPUT.3 as f32,
            ),
            DipRect::new(24.0, (MODAL_RENAME_H as f32) - 50.0, 240.0, 34.0),
            DipRect::new(274.0, (MODAL_RENAME_H as f32) - 50.0, 122.0, 34.0),
        ];
        for i in 0..rename.len() {
            assert!(rename[i].x + rename[i].w <= MODAL_RENAME_W as f32);
            assert!(rename[i].y + rename[i].h <= MODAL_RENAME_H as f32);
            for j in (i + 1)..rename.len() {
                assert!(intersect_rects(rename[i], rename[j]).is_none());
            }
        }

        let manual = [
            DipRect::new(
                RECT_MODAL_MANUAL_TARGET.0 as f32,
                RECT_MODAL_MANUAL_TARGET.1 as f32,
                RECT_MODAL_MANUAL_TARGET.2 as f32,
                RECT_MODAL_MANUAL_TARGET.3 as f32,
            ),
            DipRect::new(
                RECT_MODAL_MANUAL_PIN.0 as f32,
                RECT_MODAL_MANUAL_PIN.1 as f32,
                RECT_MODAL_MANUAL_PIN.2 as f32,
                RECT_MODAL_MANUAL_PIN.3 as f32,
            ),
            DipRect::new(24.0, (MODAL_MANUAL_H as f32) - 50.0, 280.0, 34.0),
            DipRect::new(314.0, (MODAL_MANUAL_H as f32) - 50.0, 122.0, 34.0),
        ];
        for i in 0..manual.len() {
            assert!(manual[i].x + manual[i].w <= MODAL_MANUAL_W as f32);
            assert!(manual[i].y + manual[i].h <= MODAL_MANUAL_H as f32);
            for j in (i + 1)..manual.len() {
                assert!(intersect_rects(manual[i], manual[j]).is_none());
            }
        }

        let pkey = [
            DipRect::new(
                RECT_MODAL_KEY_INPUT.0 as f32,
                RECT_MODAL_KEY_INPUT.1 as f32,
                RECT_MODAL_KEY_INPUT.2 as f32,
                RECT_MODAL_KEY_INPUT.3 as f32,
            ),
            DipRect::new(330.0, 78.0, 110.0, 34.0),
            DipRect::new(224.0, 134.0, 96.0, 30.0),
            DipRect::new(328.0, 134.0, 102.0, 30.0),
            DipRect::new(24.0, (MODAL_KEY_H as f32) - 50.0, 286.0, 34.0),
            DipRect::new(320.0, (MODAL_KEY_H as f32) - 50.0, 120.0, 34.0),
        ];
        for i in 0..pkey.len() {
            assert!(pkey[i].x + pkey[i].w <= MODAL_KEY_W as f32);
            assert!(pkey[i].y + pkey[i].h <= MODAL_KEY_H as f32);
            for j in (i + 1)..pkey.len() {
                assert!(intersect_rects(pkey[i], pkey[j]).is_none());
            }
        }

        // In-app approval modal (480x360 centered inside 860x560) has zero overlap across
        // title, countdown pill, device name, dedicated network provenance pill, optional user tag
        // chip, wrapped action line, security code box, and all 3 bottom action buttons.
        let card = APPROVAL_MODAL_RECT;
        assert!(card.x >= 0.0 && card.y >= 0.0);
        assert!(card.x + card.w <= DASHBOARD_W as f32);
        assert!(card.y + card.h <= DASHBOARD_H as f32);

        for (loc, tag) in [
            ("Rete locale (LAN)", None),
            ("Rete privata Tailscale", Some("Workstation-A#12345")),
            (
                "Rete esterna (WAN)",
                Some("VeryLongRemoteUsernameXX#99999"),
            ),
            ("Questo PC (Localhost)", Some("Local#12345")),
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
                assert!(parts[i].x >= card.x, "part {i} left overflow for {loc:?}");
                assert!(parts[i].y >= card.y, "part {i} top overflow for {loc:?}");
                assert!(
                    parts[i].x + parts[i].w <= card.x + card.w,
                    "part {i} right overflow for {loc:?}"
                );
                assert!(
                    parts[i].y + parts[i].h <= card.y + card.h,
                    "part {i} bottom overflow for {loc:?}"
                );
                for j in (i + 1)..parts.len() {
                    assert!(
                        intersect_rects(parts[i], parts[j]).is_none(),
                        "approval modal parts {i} and {j} overlap for loc={loc:?} tag={tag:?}"
                    );
                }
            }
        }

        // Semantic provenance tone classification (LAN=LocalLan, Tailscale=Tailscale, WAN/empty=ExternalWan).
        assert_eq!(
            classify_approval_location_tone("Rete locale (LAN)"),
            ApprovalLocationTone::LocalLan
        );
        assert_eq!(
            classify_approval_location_tone("Local network (LAN)"),
            ApprovalLocationTone::LocalLan
        );
        assert_eq!(
            classify_approval_location_tone("Questo PC (Localhost)"),
            ApprovalLocationTone::LocalLan
        );
        assert_eq!(
            classify_approval_location_tone("This PC (Localhost)"),
            ApprovalLocationTone::LocalLan
        );
        assert_eq!(
            classify_approval_location_tone("Rete privata Tailscale"),
            ApprovalLocationTone::Tailscale
        );
        assert_eq!(
            classify_approval_location_tone("Private Tailscale network"),
            ApprovalLocationTone::Tailscale
        );
        assert_eq!(
            classify_approval_location_tone("Rete esterna (WAN)"),
            ApprovalLocationTone::ExternalWan
        );
        assert_eq!(
            classify_approval_location_tone("External network (WAN)"),
            ApprovalLocationTone::ExternalWan
        );
        assert_eq!(
            classify_approval_location_tone(""),
            ApprovalLocationTone::ExternalWan
        );
    }

    #[test]
    fn install_virtual_display_button_fits_and_hit_tests_cleanly() {
        let net_card_y = SETTINGS_VIEWPORT.y + SETTINGS_NET_CARD_Y;
        let vdd_btn = install_virtual_display_btn_rect(SETTINGS_VIEWPORT.x, net_card_y);
        let row_y = net_card_y + 34.0 + 10.0 * SETTINGS_NET_ROW_H;
        let row_title = DipRect::new(SETTINGS_VIEWPORT.x + 18.0, row_y + 7.0, 410.0, 18.0);
        let row_sub = DipRect::new(SETTINGS_VIEWPORT.x + 18.0, row_y + 26.0, 410.0, 16.0);
        let guests_top = net_card_y + 34.0 + 11.0 * SETTINGS_NET_ROW_H;

        assert!(vdd_btn.x >= SETTINGS_VIEWPORT.x);
        assert!(vdd_btn.x + vdd_btn.w <= SETTINGS_VIEWPORT.x + CONTENT_W);
        assert!(vdd_btn.y >= row_y);
        assert!(vdd_btn.y + vdd_btn.h <= net_card_y + SETTINGS_NET_BASE_H);
        assert!(vdd_btn.y + vdd_btn.h < guests_top);
        assert!(intersect_rects(vdd_btn, row_title).is_none());
        assert!(intersect_rects(vdd_btn, row_sub).is_none());

        let regions = vec![HitRegion {
            rect: vdd_btn,
            hit: DashboardHit::InstallVirtualDisplay,
        }];
        assert_eq!(
            hit_test(
                &regions,
                vdd_btn.x + vdd_btn.w * 0.5,
                vdd_btn.y + vdd_btn.h * 0.5
            ),
            Some(DashboardHit::InstallVirtualDisplay)
        );
    }
}
