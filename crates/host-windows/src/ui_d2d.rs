//! Hardware-accelerated Direct2D + DirectWrite UI renderer for Velox Desktop (`Velox.exe`).
//!
//! Renders the entire widescreen Parsec-style Dashboard (`860 × 550` DIPs) and modal dialogs
//! into a 32bpp top-down DIB double buffer via `ID2D1DCRenderTarget`, guaranteeing:
//! - True subpixel anti-aliasing, smooth linear/radial aurora gradients, and ClearType DirectWrite
//! - Zero white/legacy Win32 buttons or dropdown chrome (`WS_CLIPCHILDREN` + dark native `EDIT`s only)
//! - Single-source-of-truth DIP hit-testing (`HitRegion`) returned directly by layout/paint
//! - Seamless 100% / 125% / 150% / 200% DPI scaling and `PrintWindow` screenshot compatibility.

#![cfg(windows)]

use std::ffi::c_void;

use windows::core::PCWSTR;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1LinearGradientBrush,
    ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE, D2D1_ELLIPSE,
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
pub const DASHBOARD_H: i32 = 550;
pub const SIDEBAR_W: f32 = 272.0;

/// Single-source-of-truth DIP rects for the 3 native dark `EDIT` boxes on the Dashboard.
pub const RECT_EDIT_ACCESS_KEY: (i32, i32, i32, i32) = (32, 398, 142, 30);
pub const RECT_EDIT_TARGET: (i32, i32, i32, i32) = (310, 434, 250, 34);
pub const RECT_EDIT_PIN: (i32, i32, i32, i32) = (570, 434, 124, 34);

/// Device card grid viewport in DIPs (`2 cols × 2 visible rows`, scrollable).
pub const GRID_X: f32 = 294.0;
pub const GRID_Y: f32 = 74.0;
pub const GRID_W: f32 = 544.0;
pub const GRID_H: f32 = 220.0;
pub const CARD_W: f32 = 266.0;
pub const CARD_H: f32 = 102.0;
pub const CARD_GAP_X: f32 = 12.0;
pub const CARD_GAP_Y: f32 = 12.0;

/// Modal canvas & input rects (DIPs).
pub const MODAL_INVITE_W: i32 = 430;
pub const MODAL_INVITE_H: i32 = 262;
pub const RECT_MODAL_INVITE_NAME: (i32, i32, i32, i32) = (24, 64, 382, 34);

pub const MODAL_ADD_W: i32 = 480;
pub const MODAL_ADD_H: i32 = 324;
pub const RECT_MODAL_ADD_CODE: (i32, i32, i32, i32) = (24, 62, 432, 34);
pub const RECT_MODAL_ADD_SIG: (i32, i32, i32, i32) = (24, 188, 308, 34);

// ── Palette ("Midnight Obsidian + Electric Cyan + Aurora") ────────────────────────────────────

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

const C_BG_MAIN: D2D1_COLOR_F = rgb(0x07, 0x0B, 0x12);
const C_BG_SIDEBAR: D2D1_COLOR_F = rgb(0x0B, 0x11, 0x1E);
const C_DIVIDER: D2D1_COLOR_F = rgb(0x18, 0x24, 0x3A);

const C_CARD_TOP: D2D1_COLOR_F = rgb(0x13, 0x1C, 0x2F);
const C_CARD_BOT: D2D1_COLOR_F = rgb(0x0E, 0x15, 0x25);
const C_CARD_HOVER_TOP: D2D1_COLOR_F = rgb(0x18, 0x24, 0x3D);
const C_CARD_HOVER_BOT: D2D1_COLOR_F = rgb(0x11, 0x1A, 0x2E);
const C_CARD_SEL_TOP: D2D1_COLOR_F = rgb(0x10, 0x27, 0x3B);
const C_CARD_SEL_BOT: D2D1_COLOR_F = rgb(0x0C, 0x1C, 0x2D);
const C_CARD_BORDER: D2D1_COLOR_F = rgb(0x1E, 0x2D, 0x47);
const C_CARD_BORDER_HOVER: D2D1_COLOR_F = rgb(0x2F, 0x48, 0x70);
const C_GLASS_HIGHLIGHT: D2D1_COLOR_F = rgba(0xFF, 0xFF, 0xFF, 0.06);

const C_INPUT_BG: D2D1_COLOR_F = rgb(0x09, 0x10, 0x1D);
const C_INPUT_BORDER: D2D1_COLOR_F = rgb(0x22, 0x32, 0x4E);
const C_TRACK_BG: D2D1_COLOR_F = rgb(0x0A, 0x10, 0x1C);

const C_BTN_SEC: D2D1_COLOR_F = rgb(0x17, 0x23, 0x39);
const C_BTN_SEC_HOVER: D2D1_COLOR_F = rgb(0x1F, 0x2F, 0x4B);
const C_BTN_SEC_PRESS: D2D1_COLOR_F = rgb(0x12, 0x1B, 0x2E);

const C_CYAN: D2D1_COLOR_F = rgb(0x22, 0xD3, 0xEE);
const C_CYAN_BRIGHT: D2D1_COLOR_F = rgb(0x4E, 0xE7, 0xFF);
const C_SKY: D2D1_COLOR_F = rgb(0x0E, 0xA5, 0xE9);
const C_SKY_DEEP: D2D1_COLOR_F = rgb(0x02, 0x84, 0xC7);
const C_CYAN_BG: D2D1_COLOR_F = rgb(0x0B, 0x2A, 0x38);
const C_CYAN_BG_HOVER: D2D1_COLOR_F = rgb(0x10, 0x39, 0x4C);
const C_CYAN_BORDER: D2D1_COLOR_F = rgb(0x1A, 0x5E, 0x75);
const C_ON_CYAN: D2D1_COLOR_F = rgb(0x04, 0x15, 0x1E);

const C_INDIGO: D2D1_COLOR_F = rgb(0x81, 0x8C, 0xF8);
const C_INDIGO_BG: D2D1_COLOR_F = rgb(0x17, 0x1D, 0x3C);
const C_INDIGO_BORDER: D2D1_COLOR_F = rgb(0x31, 0x3C, 0x76);

const C_EMERALD: D2D1_COLOR_F = rgb(0x34, 0xD3, 0x99);
const C_EMERALD_BG: D2D1_COLOR_F = rgb(0x0A, 0x29, 0x22);
const C_EMERALD_BORDER: D2D1_COLOR_F = rgb(0x14, 0x53, 0x43);

const C_AMBER: D2D1_COLOR_F = rgb(0xFB, 0xBF, 0x24);
const C_AMBER_BG: D2D1_COLOR_F = rgb(0x2B, 0x20, 0x09);
const C_AMBER_BORDER: D2D1_COLOR_F = rgb(0x5E, 0x41, 0x0C);

const C_ROSE: D2D1_COLOR_F = rgb(0xF8, 0x71, 0x71);
const C_ROSE_BG: D2D1_COLOR_F = rgb(0x2B, 0x13, 0x19);
const C_ROSE_BG_HOVER: D2D1_COLOR_F = rgb(0x3D, 0x19, 0x22);
const C_ROSE_BORDER: D2D1_COLOR_F = rgb(0x63, 0x24, 0x2E);

const C_TEXT_PRIMARY: D2D1_COLOR_F = rgb(0xF1, 0xF5, 0xF9);
const C_TEXT_SECONDARY: D2D1_COLOR_F = rgb(0x94, 0xA3, 0xB8);
const C_TEXT_MUTED: D2D1_COLOR_F = rgb(0x8F, 0xA3, 0xBC);

// ── Public Data Models & Hit-Testing ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardHit {
    InstallOrElevateService,
    CopyVeloxId,
    CopyPin,
    InviteFriend,
    CopyPrimaryLink,
    SaveAccessKey,
    CheckOrApplyUpdate,
    HideToTray,
    ExitApp,
    AddFriend,
    RefreshPeers,
    CardSelect(usize),
    CardConnect(usize),
    CardRemove(usize),
    QualityProfile(usize), // 0 = 4G, 1 = Auto, 2 = Ultra
    CodecSelect(usize),    // 0 = H.264, 1 = HEVC
    QuickConnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalHit {
    AccessOption(usize), // 0 = AskApproval, 1 = Unattended, 2 = ViewOnly
    SaveSignaling,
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
/// cards take priority over the parent card).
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
    GuestKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Emerald,
    Cyan,
    Indigo,
    Amber,
    Muted,
}

#[derive(Debug, Clone)]
pub struct CardChip {
    pub label: String,
    pub tone: BadgeTone,
}

#[derive(Debug, Clone)]
pub struct DeviceCardVm {
    pub index: usize,
    pub title: String,
    pub subtitle: String,
    pub icon: DeviceIconKind,
    pub online: bool,
    pub selected: bool,
    pub connectable: bool,
    pub removable: bool,
    pub chips: Vec<CardChip>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostStatusTone {
    Emerald,
    Amber,
}

#[derive(Debug, Clone)]
pub struct DashboardRenderVm {
    pub version_tag: String,
    pub host_status_label: String,
    pub host_status_tone: HostStatusTone,
    pub host_status_clickable: bool,
    pub host_right_meta: String,
    pub host_right_connected: bool,
    pub velox_id: String,
    pub net_badge_label: String,
    pub net_badge_tone: BadgeTone,
    pub primary_addr: String,
    pub secondary_ep: String,
    pub pairing_pin: String,
    pub host_feedback: String,
    pub host_feedback_is_err: bool,
    pub update_label: String,
    pub update_highlighted: bool,
    pub update_disabled: bool,
    pub exit_label: String,
    pub devices_subtitle: String,
    pub signaling_badge: String,
    pub signaling_tone: BadgeTone,
    pub cards: Vec<DeviceCardVm>,
    pub scroll_y: f32,
    pub selected_quality: usize, // 0 = 4G, 1 = Auto, 2 = Ultra
    pub selected_codec: usize,   // 0 = H.264, 1 = HEVC
    pub route_hint: String,
    pub client_feedback: String,
    pub client_feedback_is_err: bool,
    pub focused_edit: usize, // 0 = none, 1 = access_key, 2 = target, 3 = pin
    pub hovered: Option<DashboardHit>,
    pub pressed: Option<DashboardHit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalVmKind {
    InviteFriend,
    AddFriend,
}

#[derive(Debug, Clone)]
pub struct ModalRenderVm {
    pub kind: ModalVmKind,
    pub title: String,
    pub subtitle: String,
    pub selected_access: usize, // 0 = AskApproval, 1 = Unattended, 2 = ViewOnly
    pub feedback: String,
    pub feedback_is_err: bool,
    pub focused_edit: usize, // 0 = none, 1 = primary, 2 = signaling
    pub hovered: Option<ModalHit>,
    pub pressed: Option<ModalHit>,
}

/// Computes maximum vertical scroll offset in DIPs for `card_count` items in the 2-column grid.
pub fn compute_grid_max_scroll(card_count: usize) -> f32 {
    if card_count == 0 {
        return 0.0;
    }
    let rows = card_count.div_ceil(2) as f32;
    let total_h = rows * CARD_H + (rows - 1.0).max(0.0) * CARD_GAP_Y;
    (total_h - GRID_H).max(0.0)
}

// ── Double-Buffered Direct2D + DirectWrite Renderer ───────────────────────────────────────────

struct TextFormats {
    brand: IDWriteTextFormat,
    h1: IDWriteTextFormat,
    velox_id: IDWriteTextFormat,
    section: IDWriteTextFormat,
    card_title: IDWriteTextFormat,
    body_center_bold: IDWriteTextFormat,
    small: IDWriteTextFormat,
    small_right: IDWriteTextFormat,
    small_wrap: IDWriteTextFormat,
    mono_small: IDWriteTextFormat,
    chip_bold: IDWriteTextFormat,
    chip_left_bold: IDWriteTextFormat,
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
    /// Automatically retries once on `D2DERR_RECREATE_TARGET` before blitting so corrupt frames
    /// never reach the screen and existing hit regions are preserved on transient failure.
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
            let mut hits = Vec::with_capacity(32);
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

    /// Renders a Direct2D modal dialog (`Invita Amico` or `Aggiungi Amico & Signaling`) and returns
    /// `Some(hits)` on success, retrying once on device target reset before blitting.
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
            let mut hits = Vec::with_capacity(12);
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

    unsafe fn draw_dashboard_scene(
        &self,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        let rt = &self.rt;

        // 1. Sidebar background + subtle aurora lighting
        if let Ok(sb_brush) = solid(rt, C_BG_SIDEBAR) {
            rt.FillRectangle(
                &DipRect::new(0.0, 0.0, SIDEBAR_W, DASHBOARD_H as f32).to_d2d(),
                &sb_brush,
            );
        }

        // Top-left cyan ambient glow behind brand mark
        self.fill_radial_glow(
            54.0,
            40.0,
            210.0,
            170.0,
            rgba(0x22, 0xD3, 0xEE, 0.13),
            rgba(0x22, 0xD3, 0xEE, 0.0),
        );
        // Top-right subtle indigo/cyan aurora wash on main canvas
        self.fill_radial_glow(
            770.0,
            30.0,
            300.0,
            200.0,
            rgba(0x63, 0x66, 0xF1, 0.09),
            rgba(0x63, 0x66, 0xF1, 0.0),
        );
        self.fill_radial_glow(
            470.0,
            -10.0,
            260.0,
            160.0,
            rgba(0x22, 0xD3, 0xEE, 0.06),
            rgba(0x22, 0xD3, 0xEE, 0.0),
        );

        // Sidebar right hairline divider
        if let Ok(div_brush) = solid(rt, C_DIVIDER) {
            rt.DrawLine(
                D2D_POINT_2F {
                    x: SIDEBAR_W,
                    y: 0.0,
                },
                D2D_POINT_2F {
                    x: SIDEBAR_W,
                    y: DASHBOARD_H as f32,
                },
                &div_brush,
                1.0,
                None,
            );
        }

        // ── LEFT SIDEBAR ──────────────────────────────────────────────────────────────────────
        self.draw_velox_brand_header(&vm.version_tag);

        // Status pill (`● SYSTEM+UAC · Controllo totale` or 1-click `⚡ Attiva Admin + UAC`)
        let status_rc = DipRect::new(18.0, 64.0, 236.0, 28.0);
        let status_hov =
            vm.host_status_clickable && vm.hovered == Some(DashboardHit::InstallOrElevateService);
        let status_press =
            vm.host_status_clickable && vm.pressed == Some(DashboardHit::InstallOrElevateService);
        let (st_bg, st_border, st_col) = match vm.host_status_tone {
            HostStatusTone::Emerald => (
                if status_press {
                    rgb(0x07, 0x20, 0x1A)
                } else if status_hov {
                    rgb(0x0E, 0x39, 0x2F)
                } else {
                    C_EMERALD_BG
                },
                if status_hov { C_EMERALD } else { C_EMERALD_BORDER },
                C_EMERALD,
            ),
            HostStatusTone::Amber => (
                if status_press {
                    rgb(0x21, 0x18, 0x06)
                } else if status_hov {
                    rgb(0x3D, 0x2C, 0x0C)
                } else {
                    C_AMBER_BG
                },
                if status_hov { C_AMBER } else { C_AMBER_BORDER },
                C_AMBER,
            ),
        };
        self.fill_and_stroke_rrect(
            status_rc,
            10.0,
            st_bg,
            st_border,
            if status_hov { 1.4 } else { 1.0 },
        );
        self.draw_glow_dot(32.0, 78.0, 3.5, st_col);
        let label_w = if vm.host_status_clickable { 184.0 } else { 202.0 };
        self.draw_text(
            &vm.host_status_label,
            &self.formats.chip_left_bold,
            DipRect::new(44.0, 64.0, label_w, 28.0),
            st_col,
        );
        if vm.host_status_clickable {
            self.draw_text(
                "→",
                &self.formats.chip_bold,
                DipRect::new(228.0, 64.0, 20.0, 28.0),
                if status_hov { C_TEXT_PRIMARY } else { st_col },
            );
            hits.push(HitRegion {
                rect: status_rc,
                hit: DashboardHit::InstallOrElevateService,
            });
        }

        // Card 1: QUESTO PC (`18..254`, `102..342`)
        let host_card = DipRect::new(18.0, 102.0, 236.0, 240.0);
        self.draw_glass_card(host_card, 14.0, false, false);
        self.draw_text(
            "QUESTO PC",
            &self.formats.section,
            DipRect::new(32.0, 112.0, 90.0, 16.0),
            C_CYAN,
        );
        self.draw_text(
            &vm.host_right_meta,
            &self.formats.small_right,
            DipRect::new(118.0, 112.0, 122.0, 16.0),
            if vm.host_right_connected {
                C_EMERALD
            } else {
                C_TEXT_MUTED
            },
        );

        // Hero Velox ID (click to copy)
        let velox_id_rc = DipRect::new(28.0, 134.0, 216.0, 28.0);
        if vm.hovered == Some(DashboardHit::CopyVeloxId) {
            self.fill_rrect(velox_id_rc, 7.0, rgba(0x22, 0xD3, 0xEE, 0.10));
        }
        self.draw_text(
            &vm.velox_id,
            &self.formats.velox_id,
            DipRect::new(32.0, 134.0, 188.0, 28.0),
            C_CYAN,
        );
        self.draw_icon_copy(
            224.0,
            142.0,
            if vm.hovered == Some(DashboardHit::CopyVeloxId) {
                C_CYAN
            } else {
                C_TEXT_MUTED
            },
        );
        hits.push(HitRegion {
            rect: velox_id_rc,
            hit: DashboardHit::CopyVeloxId,
        });

        // Network route pill + primary IP
        let net_pill_w = estimate_chip_width(&vm.net_badge_label).clamp(58.0, 106.0);
        self.draw_chip(
            DipRect::new(32.0, 168.0, net_pill_w, 20.0),
            &vm.net_badge_label,
            vm.net_badge_tone,
        );
        self.draw_text(
            &vm.primary_addr,
            &self.formats.mono_small,
            DipRect::new(32.0 + net_pill_w + 6.0, 168.0, 208.0 - net_pill_w - 6.0, 20.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &vm.secondary_ep,
            &self.formats.small,
            DipRect::new(32.0, 192.0, 208.0, 16.0),
            C_TEXT_MUTED,
        );

        // Clickable PIN copy chip
        let pin_rc = DipRect::new(32.0, 214.0, 208.0, 28.0);
        let pin_hov = vm.hovered == Some(DashboardHit::CopyPin);
        self.fill_and_stroke_rrect(
            pin_rc,
            8.0,
            if pin_hov { C_BTN_SEC_HOVER } else { C_INPUT_BG },
            if pin_hov { C_CYAN_BORDER } else { C_INPUT_BORDER },
            1.0,
        );
        let pin_txt = format!("PIN  {}", vm.pairing_pin);
        self.draw_text(
            &pin_txt,
            &self.formats.mono_small,
            DipRect::new(42.0, 214.0, 166.0, 28.0),
            C_TEXT_PRIMARY,
        );
        self.draw_icon_copy(
            220.0,
            222.0,
            if pin_hov { C_CYAN } else { C_TEXT_MUTED },
        );
        hits.push(HitRegion {
            rect: pin_rc,
            hit: DashboardHit::CopyPin,
        });

        // Primary Gradient CTA: + Invita Amico
        let invite_rc = DipRect::new(32.0, 250.0, 208.0, 34.0);
        self.draw_primary_gradient_button(
            invite_rc,
            "+ Invita Amico",
            vm.hovered == Some(DashboardHit::InviteFriend),
            vm.pressed == Some(DashboardHit::InviteFriend),
            false,
        );
        hits.push(HitRegion {
            rect: invite_rc,
            hit: DashboardHit::InviteFriend,
        });

        // Secondary Glass Button: Copia Link Rapido
        let copy_rc = DipRect::new(32.0, 292.0, 208.0, 32.0);
        self.draw_secondary_button(
            copy_rc,
            "Copia Link Rapido",
            vm.hovered == Some(DashboardHit::CopyPrimaryLink),
            vm.pressed == Some(DashboardHit::CopyPrimaryLink),
            false,
        );
        hits.push(HitRegion {
            rect: copy_rc,
            hit: DashboardHit::CopyPrimaryLink,
        });

        // Card 2: CHIAVE PERSONALE (`18..254`, `354..480`)
        let key_card = DipRect::new(18.0, 354.0, 236.0, 126.0);
        self.draw_glass_card(key_card, 14.0, false, false);
        self.draw_text(
            "CHIAVE PERSONALE",
            &self.formats.section,
            DipRect::new(32.0, 364.0, 180.0, 16.0),
            C_TEXT_SECONDARY,
        );
        self.draw_text(
            "Accesso fisso senza PIN",
            &self.formats.small,
            DipRect::new(32.0, 379.0, 208.0, 15.0),
            C_TEXT_MUTED,
        );
        self.draw_input_box(
            DipRect::new(
                RECT_EDIT_ACCESS_KEY.0 as f32,
                RECT_EDIT_ACCESS_KEY.1 as f32,
                RECT_EDIT_ACCESS_KEY.2 as f32,
                RECT_EDIT_ACCESS_KEY.3 as f32,
            ),
            vm.focused_edit == 1,
        );
        let save_rc = DipRect::new(180.0, 398.0, 60.0, 30.0);
        self.draw_secondary_button(
            save_rc,
            "Salva",
            vm.hovered == Some(DashboardHit::SaveAccessKey),
            vm.pressed == Some(DashboardHit::SaveAccessKey),
            false,
        );
        hits.push(HitRegion {
            rect: save_rc,
            hit: DashboardHit::SaveAccessKey,
        });

        // Host feedback (2 lines wrap)
        self.draw_text(
            &vm.host_feedback,
            &self.formats.small_wrap,
            DipRect::new(32.0, 434.0, 208.0, 38.0),
            if vm.host_feedback_is_err {
                C_AMBER
            } else {
                C_EMERALD
            },
        );

        // Bottom Utility Bar (`492..526`)
        let upd_rc = DipRect::new(18.0, 494.0, 94.0, 34.0);
        if vm.update_highlighted && !vm.update_disabled {
            self.draw_primary_gradient_button(
                upd_rc,
                &vm.update_label,
                vm.hovered == Some(DashboardHit::CheckOrApplyUpdate),
                vm.pressed == Some(DashboardHit::CheckOrApplyUpdate),
                false,
            );
        } else {
            self.draw_secondary_button(
                upd_rc,
                &vm.update_label,
                vm.hovered == Some(DashboardHit::CheckOrApplyUpdate),
                vm.pressed == Some(DashboardHit::CheckOrApplyUpdate),
                vm.update_disabled,
            );
        }
        if !vm.update_disabled {
            hits.push(HitRegion {
                rect: upd_rc,
                hit: DashboardHit::CheckOrApplyUpdate,
            });
        }

        let tray_rc = DipRect::new(118.0, 494.0, 62.0, 34.0);
        self.draw_secondary_button(
            tray_rc,
            "Tray",
            vm.hovered == Some(DashboardHit::HideToTray),
            vm.pressed == Some(DashboardHit::HideToTray),
            false,
        );
        hits.push(HitRegion {
            rect: tray_rc,
            hit: DashboardHit::HideToTray,
        });

        let exit_rc = DipRect::new(186.0, 494.0, 68.0, 34.0);
        self.draw_danger_button(
            exit_rc,
            &vm.exit_label,
            vm.hovered == Some(DashboardHit::ExitApp),
            vm.pressed == Some(DashboardHit::ExitApp),
        );
        hits.push(HitRegion {
            rect: exit_rc,
            hit: DashboardHit::ExitApp,
        });

        // ── RIGHT MAIN CANVAS ─────────────────────────────────────────────────────────────────
        self.draw_text(
            "I tuoi dispositivi",
            &self.formats.h1,
            DipRect::new(294.0, 16.0, 260.0, 26.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &vm.devices_subtitle,
            &self.formats.small,
            DipRect::new(294.0, 44.0, 250.0, 18.0),
            C_TEXT_SECONDARY,
        );

        // Signaling / NAT status chip right next to subtitle (max x = 548 + 116 = 664 < 672)
        let sig_w = estimate_chip_width(&vm.signaling_badge).clamp(76.0, 116.0);
        self.draw_chip(
            DipRect::new(548.0, 43.0, sig_w, 20.0),
            &vm.signaling_badge,
            vm.signaling_tone,
        );

        // Top-right actions: `+ Aggiungi Amico` + circular Refresh `↻`
        let add_rc = DipRect::new(672.0, 20.0, 126.0, 34.0);
        self.draw_accent_outline_button(
            add_rc,
            "+ Aggiungi Amico",
            vm.hovered == Some(DashboardHit::AddFriend),
            vm.pressed == Some(DashboardHit::AddFriend),
        );
        hits.push(HitRegion {
            rect: add_rc,
            hit: DashboardHit::AddFriend,
        });

        let ref_rc = DipRect::new(804.0, 20.0, 34.0, 34.0);
        let ref_hov = vm.hovered == Some(DashboardHit::RefreshPeers);
        let ref_prs = vm.pressed == Some(DashboardHit::RefreshPeers);
        self.fill_and_stroke_rrect(
            ref_rc,
            10.0,
            if ref_prs {
                C_BTN_SEC_PRESS
            } else if ref_hov {
                C_BTN_SEC_HOVER
            } else {
                C_BTN_SEC
            },
            if ref_hov {
                C_CYAN_BORDER
            } else {
                C_CARD_BORDER
            },
            1.0,
        );
        self.draw_icon_refresh(
            821.0,
            37.0,
            if ref_hov { C_CYAN } else { C_TEXT_PRIMARY },
        );
        hits.push(HitRegion {
            rect: ref_rc,
            hit: DashboardHit::RefreshPeers,
        });

        // ── PARSEC-STYLE 2-COLUMN DEVICE CARD GRID ────────────────────────────────────────────
        let grid_rect = DipRect::new(GRID_X, GRID_Y, GRID_W, GRID_H);
        if vm.cards.is_empty() {
            self.draw_empty_devices_state(grid_rect, vm, hits);
        } else {
            rt.PushAxisAlignedClip(&grid_rect.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            for (pos, card) in vm.cards.iter().enumerate() {
                let col = (pos % 2) as f32;
                let row = (pos / 2) as f32;
                let cx = GRID_X + col * (CARD_W + CARD_GAP_X);
                let cy = GRID_Y + row * (CARD_H + CARD_GAP_Y) - vm.scroll_y;
                if cy + CARD_H < GRID_Y - 2.0 || cy > GRID_Y + GRID_H + 2.0 {
                    continue;
                }
                let card_rc = DipRect::new(cx, cy, CARD_W, CARD_H);
                self.draw_device_card(card_rc, card, vm, hits, grid_rect);
            }
            rt.PopAxisAlignedClip();

            // Subtle scrollbar thumb when content exceeds 2 rows
            let max_scroll = compute_grid_max_scroll(vm.cards.len());
            if max_scroll > 0.5 {
                let track = DipRect::new(GRID_X + GRID_W + 5.0, GRID_Y + 4.0, 4.0, GRID_H - 8.0);
                self.fill_rrect(track, 2.0, rgba(0x94, 0xA3, 0xB8, 0.14));
                let ratio = (GRID_H / (GRID_H + max_scroll)).clamp(0.22, 0.9);
                let thumb_h = (track.h * ratio).max(24.0);
                let scroll_frac = (vm.scroll_y / max_scroll).clamp(0.0, 1.0);
                let thumb_y = track.y + (track.h - thumb_h) * scroll_frac;
                self.fill_rrect(
                    DipRect::new(track.x, thumb_y, track.w, thumb_h),
                    2.0,
                    rgba(0x22, 0xD3, 0xEE, 0.65),
                );
            }
        }

        // ── MODERN SEGMENTED QUALITY & CODEC BAR (ZERO WIN32 DROPDOWNS!) ─────────────────────
        self.draw_text(
            "QUALITÀ STREAM",
            &self.formats.section,
            DipRect::new(294.0, 306.0, 160.0, 16.0),
            C_TEXT_SECONDARY,
        );
        self.draw_text(
            "CODEC VIDEO",
            &self.formats.section,
            DipRect::new(652.0, 306.0, 140.0, 16.0),
            C_TEXT_SECONDARY,
        );

        let qual_track = DipRect::new(294.0, 326.0, 344.0, 36.0);
        self.fill_and_stroke_rrect(qual_track, 11.0, C_TRACK_BG, C_CARD_BORDER, 1.0);
        let qual_labels = ["4G 720p", "Auto 1080p", "Ultra 1440p"];
        let seg_w = (qual_track.w - 8.0) / 3.0;
        for (i, label) in qual_labels.iter().enumerate() {
            let seg_rc = DipRect::new(
                qual_track.x + 4.0 + (i as f32) * seg_w,
                qual_track.y + 4.0,
                seg_w - 2.0,
                28.0,
            );
            let active = vm.selected_quality == i;
            let hov = vm.hovered == Some(DashboardHit::QualityProfile(i));
            self.draw_segmented_pill(seg_rc, label, active, hov);
            hits.push(HitRegion {
                rect: seg_rc,
                hit: DashboardHit::QualityProfile(i),
            });
        }

        let codec_track = DipRect::new(652.0, 326.0, 186.0, 36.0);
        self.fill_and_stroke_rrect(codec_track, 11.0, C_TRACK_BG, C_CARD_BORDER, 1.0);
        let codec_labels = ["H.264", "HEVC"];
        let cseg_w = (codec_track.w - 8.0) / 2.0;
        for (i, label) in codec_labels.iter().enumerate() {
            let seg_rc = DipRect::new(
                codec_track.x + 4.0 + (i as f32) * cseg_w,
                codec_track.y + 4.0,
                cseg_w - 2.0,
                28.0,
            );
            let active = vm.selected_codec == i;
            let hov = vm.hovered == Some(DashboardHit::CodecSelect(i));
            self.draw_segmented_pill(seg_rc, label, active, hov);
            hits.push(HitRegion {
                rect: seg_rc,
                hit: DashboardHit::CodecSelect(i),
            });
        }

        // ── QUICK CONNECT DOCK CARD (`294..838`, `378..504`) ─────────────────────────────────
        let dock_rc = DipRect::new(294.0, 378.0, 544.0, 126.0);
        self.draw_glass_card(dock_rc, 14.0, false, false);
        self.draw_text(
            "CONNESSIONE RAPIDA",
            &self.formats.section,
            DipRect::new(310.0, 390.0, 180.0, 16.0),
            C_CYAN,
        );
        if !vm.route_hint.is_empty() {
            self.draw_text(
                &vm.route_hint,
                &self.formats.small_right,
                DipRect::new(490.0, 390.0, 332.0, 16.0),
                C_TEXT_MUTED,
            );
        }
        self.draw_text(
            "Indirizzo IP o link velox://",
            &self.formats.small,
            DipRect::new(310.0, 412.0, 250.0, 16.0),
            C_TEXT_MUTED,
        );
        self.draw_text(
            "Chiave / PIN",
            &self.formats.small,
            DipRect::new(570.0, 412.0, 124.0, 16.0),
            C_TEXT_MUTED,
        );

        self.draw_input_box(
            DipRect::new(
                RECT_EDIT_TARGET.0 as f32,
                RECT_EDIT_TARGET.1 as f32,
                RECT_EDIT_TARGET.2 as f32,
                RECT_EDIT_TARGET.3 as f32,
            ),
            vm.focused_edit == 2,
        );
        self.draw_input_box(
            DipRect::new(
                RECT_EDIT_PIN.0 as f32,
                RECT_EDIT_PIN.1 as f32,
                RECT_EDIT_PIN.2 as f32,
                RECT_EDIT_PIN.3 as f32,
            ),
            vm.focused_edit == 3,
        );

        let connect_rc = DipRect::new(704.0, 434.0, 118.0, 34.0);
        self.draw_primary_gradient_button(
            connect_rc,
            "Connetti",
            vm.hovered == Some(DashboardHit::QuickConnect),
            vm.pressed == Some(DashboardHit::QuickConnect),
            true,
        );
        hits.push(HitRegion {
            rect: connect_rc,
            hit: DashboardHit::QuickConnect,
        });

        if !vm.client_feedback.is_empty() {
            self.draw_text(
                &vm.client_feedback,
                &self.formats.small,
                DipRect::new(310.0, 476.0, 512.0, 18.0),
                if vm.client_feedback_is_err {
                    C_ROSE
                } else {
                    C_EMERALD
                },
            );
        }

        // Bottom subtle shortcut strip
        self.draw_text(
            "Ctrl+Alt+End = Ctrl+Alt+Del   ·   Ctrl+Alt+1/2/3 = Bitrate ABR   ·   F11 = Fullscreen",
            &self.formats.micro_center,
            DipRect::new(294.0, 514.0, 544.0, 20.0),
            C_TEXT_MUTED,
        );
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
            Some(DashboardHit::CardSelect(i))
                | Some(DashboardHit::CardConnect(i))
                | Some(DashboardHit::CardRemove(i))
                if i == card.index
        );
        self.draw_glass_card(rc, 13.0, is_card_hov, card.selected);

        // Clip interactive region to the visible grid viewport so partially-scrolled cards never
        // intercept clicks outside GRID_Y..GRID_Y+GRID_H.
        if let Some(clipped) = intersect_rects(rc, clip_bounds) {
            hits.push(HitRegion {
                rect: clipped,
                hit: DashboardHit::CardSelect(card.index),
            });
        }

        // OS Avatar Badge (`38×38`)
        let avatar_rc = DipRect::new(rc.x + 12.0, rc.y + 12.0, 38.0, 38.0);
        let (av_bg, av_border, av_fg) = match card.icon {
            DeviceIconKind::GuestKey => (C_AMBER_BG, C_AMBER_BORDER, C_AMBER),
            _ if card.online => (C_EMERALD_BG, C_EMERALD_BORDER, C_EMERALD),
            DeviceIconKind::AndroidPhone => (C_INDIGO_BG, C_INDIGO_BORDER, C_INDIGO),
            DeviceIconKind::WindowsPc => (C_CYAN_BG, C_CYAN_BORDER, C_CYAN),
        };
        self.fill_and_stroke_rrect(avatar_rc, 10.0, av_bg, av_border, 1.0);
        match card.icon {
            DeviceIconKind::WindowsPc => self.draw_icon_monitor(rc.x + 31.0, rc.y + 31.0, av_fg),
            DeviceIconKind::AndroidPhone => self.draw_icon_phone(rc.x + 31.0, rc.y + 31.0, av_fg),
            DeviceIconKind::GuestKey => self.draw_icon_key(rc.x + 31.0, rc.y + 31.0, av_fg),
        }
        if card.online {
            self.draw_glow_dot(rc.x + 48.0, rc.y + 15.0, 3.8, C_EMERALD);
        }

        // Device title & mono subtitle
        let title_w = if card.removable {
            rc.w - 92.0
        } else {
            rc.w - 68.0
        };
        self.draw_text(
            &card.title,
            &self.formats.card_title,
            DipRect::new(rc.x + 58.0, rc.y + 12.0, title_w, 20.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &card.subtitle,
            &self.formats.mono_small,
            DipRect::new(rc.x + 58.0, rc.y + 32.0, title_w, 16.0),
            C_TEXT_SECONDARY,
        );

        // Optional subtle top-right remove button (`×`, visible on hover or selected card)
        if card.removable {
            let rem_rc = DipRect::new(rc.x + rc.w - 30.0, rc.y + 10.0, 22.0, 22.0);
            let rem_hov = vm.hovered == Some(DashboardHit::CardRemove(card.index));
            if rem_hov || is_card_hov || card.selected {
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
                    if rem_hov { C_ROSE } else { C_TEXT_MUTED },
                );
            }
            if let Some(clipped) = intersect_rects(rem_rc, clip_bounds) {
                hits.push(HitRegion {
                    rect: clipped,
                    hit: DashboardHit::CardRemove(card.index),
                });
            }
        }

        // Bottom row: color-coded route/access chips + direct 1-click `Connetti ▶` pill
        let mut chip_x = rc.x + 12.0;
        let max_chip_x = if card.connectable {
            rc.x + rc.w - 94.0
        } else {
            rc.x + rc.w - 12.0
        };
        for chip in &card.chips {
            let cw = estimate_chip_width(&chip.label).clamp(34.0, 82.0);
            if chip_x + cw > max_chip_x {
                break;
            }
            self.draw_chip(DipRect::new(chip_x, rc.y + 68.0, cw, 20.0), &chip.label, chip.tone);
            chip_x += cw + 5.0;
        }

        if card.connectable {
            let play_rc = DipRect::new(rc.x + rc.w - 86.0, rc.y + 64.0, 74.0, 26.0);
            let play_hov = vm.hovered == Some(DashboardHit::CardConnect(card.index));
            let play_prs = vm.pressed == Some(DashboardHit::CardConnect(card.index));
            if play_hov || card.selected {
                self.draw_primary_gradient_button(play_rc, "Avvia", play_hov, play_prs, true);
            } else {
                self.fill_and_stroke_rrect(play_rc, 8.0, C_CYAN_BG, C_CYAN_BORDER, 1.0);
                self.draw_text(
                    "Avvia",
                    &self.formats.chip_bold,
                    DipRect::new(play_rc.x + 10.0, play_rc.y, play_rc.w - 22.0, play_rc.h),
                    C_CYAN,
                );
                self.draw_icon_play(play_rc.x + play_rc.w - 15.0, play_rc.y + 13.0, 4.0, C_CYAN);
            }
            if let Some(clipped) = intersect_rects(play_rc, clip_bounds) {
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
        self.draw_glass_card(rc, 14.0, false, false);
        let cx = rc.x + rc.w * 0.5;
        let badge = DipRect::new(cx - 24.0, rc.y + 34.0, 48.0, 48.0);
        self.fill_and_stroke_rrect(badge, 14.0, C_CYAN_BG, C_CYAN_BORDER, 1.0);
        self.draw_icon_monitor(cx, rc.y + 58.0, C_CYAN);

        self.draw_text(
            "Nessun dispositivo o amico salvato",
            &self.formats.body_center_bold,
            DipRect::new(rc.x + 24.0, rc.y + 92.0, rc.w - 48.0, 22.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            "Aggiungi un PC con un codice invito o usa la Connessione Rapida qui sotto",
            &self.formats.micro_center,
            DipRect::new(rc.x + 32.0, rc.y + 114.0, rc.w - 64.0, 18.0),
            C_TEXT_MUTED,
        );

        let cta = DipRect::new(cx - 86.0, rc.y + 146.0, 172.0, 34.0);
        self.draw_primary_gradient_button(
            cta,
            "+ Aggiungi Amico",
            vm.hovered == Some(DashboardHit::AddFriend),
            vm.pressed == Some(DashboardHit::AddFriend),
            false,
        );
        hits.push(HitRegion {
            rect: cta,
            hit: DashboardHit::AddFriend,
        });
    }

    // ── Modern Direct2D Modal Scene ───────────────────────────────────────────────────────────

    unsafe fn draw_modal_scene(&self, vm: &ModalRenderVm, hits: &mut Vec<HitRegion<ModalHit>>) {
        let (w, h) = match vm.kind {
            ModalVmKind::InviteFriend => (MODAL_INVITE_W as f32, MODAL_INVITE_H as f32),
            ModalVmKind::AddFriend => (MODAL_ADD_W as f32, MODAL_ADD_H as f32),
        };
        self.fill_radial_glow(
            80.0,
            24.0,
            240.0,
            140.0,
            rgba(0x22, 0xD3, 0xEE, 0.11),
            rgba(0x22, 0xD3, 0xEE, 0.0),
        );

        self.draw_text(
            &vm.title,
            &self.formats.h1,
            DipRect::new(24.0, 16.0, w - 48.0, 26.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            &vm.subtitle,
            &self.formats.small,
            DipRect::new(24.0, 42.0, w - 48.0, 16.0),
            C_TEXT_SECONDARY,
        );

        match vm.kind {
            ModalVmKind::InviteFriend => {
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_INVITE_NAME.0 as f32,
                        RECT_MODAL_INVITE_NAME.1 as f32,
                        RECT_MODAL_INVITE_NAME.2 as f32,
                        RECT_MODAL_INVITE_NAME.3 as f32,
                    ),
                    vm.focused_edit == 1,
                );

                self.draw_text(
                    "PERMESSO DI ACCESSO",
                    &self.formats.section,
                    DipRect::new(24.0, 112.0, 240.0, 16.0),
                    C_CYAN,
                );

                // 3-pill tactile permission selector (zero white dropdowns!)
                let track = DipRect::new(24.0, 134.0, 382.0, 42.0);
                self.fill_and_stroke_rrect(track, 11.0, C_TRACK_BG, C_CARD_BORDER, 1.0);
                let opts = ["Chiedi conferma", "Libero", "Solo vista"];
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
                    1 => "Connessione immediata senza popup di conferma sul tuo PC.",
                    2 => "Può vedere lo schermo, ma mouse, tastiera e appunti sono bloccati.",
                    _ => "Mostra un popup Consenti/Rifiuta stile Parsec (25s) ad ogni accesso.",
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
                    "Crea e Copia Codice Invito",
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
                    "Annulla",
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
                self.draw_input_box(
                    DipRect::new(
                        RECT_MODAL_ADD_CODE.0 as f32,
                        RECT_MODAL_ADD_CODE.1 as f32,
                        RECT_MODAL_ADD_CODE.2 as f32,
                        RECT_MODAL_ADD_CODE.3 as f32,
                    ),
                    vm.focused_edit == 1,
                );

                let add_btn = DipRect::new(24.0, 108.0, 432.0, 36.0);
                self.draw_primary_gradient_button(
                    add_btn,
                    "Aggiungi Amico",
                    vm.hovered == Some(ModalHit::Submit),
                    vm.pressed == Some(ModalHit::Submit),
                    false,
                );
                hits.push(HitRegion {
                    rect: add_btn,
                    hit: ModalHit::Submit,
                });

                // Divider
                if let Ok(div_b) = solid(&self.rt, C_DIVIDER) {
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: 24.0, y: 158.0 },
                        D2D_POINT_2F {
                            x: w - 24.0,
                            y: 158.0,
                        },
                        &div_b,
                        1.0,
                        None,
                    );
                }

                self.draw_text(
                    "SERVER SIGNALING P2P (OPZIONALE, ES. HOST:47985)",
                    &self.formats.section,
                    DipRect::new(24.0, 168.0, 432.0, 16.0),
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
                );

                let sig_btn = DipRect::new(342.0, 188.0, 114.0, 34.0);
                self.draw_secondary_button(
                    sig_btn,
                    "Salva Server",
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
                        DipRect::new(24.0, 232.0, 432.0, 40.0),
                        if vm.feedback_is_err {
                            C_ROSE
                        } else {
                            C_EMERALD
                        },
                    );
                }

                let close_btn = DipRect::new(342.0, h - 46.0, 114.0, 32.0);
                self.draw_secondary_button(
                    close_btn,
                    "Chiudi",
                    vm.hovered == Some(ModalHit::Cancel),
                    vm.pressed == Some(ModalHit::Cancel),
                    false,
                );
                hits.push(HitRegion {
                    rect: close_btn,
                    hit: ModalHit::Cancel,
                });
            }
        }
    }

    // ── Reusable Premium Direct2D Components ──────────────────────────────────────────────────

    unsafe fn draw_velox_brand_header(&self, version_tag: &str) {
        let badge = DipRect::new(18.0, 16.0, 36.0, 36.0);
        if let Ok(grad) = linear_gradient(&self.rt, badge, C_CYAN, C_SKY_DEEP) {
            self.rt.FillRoundedRectangle(&badge.rounded(10.0), &grad);
        }
        // Subtle inner top sheen
        if let Ok(sheen) = solid(&self.rt, rgba(0xFF, 0xFF, 0xFF, 0.25)) {
            self.rt
                .DrawRoundedRectangle(&badge.rounded(10.0), &sheen, 1.0, None);
        }
        self.draw_velox_v_emblem(badge.x, badge.y);

        self.draw_text(
            "Velox",
            &self.formats.brand,
            DipRect::new(62.0, 13.0, 74.0, 26.0),
            C_TEXT_PRIMARY,
        );
        self.draw_chip(DipRect::new(136.0, 17.0, 48.0, 18.0), version_tag, BadgeTone::Cyan);
        self.draw_text(
            "Native Remote Desktop",
            &self.formats.small,
            DipRect::new(62.0, 38.0, 170.0, 15.0),
            C_TEXT_MUTED,
        );
    }

    unsafe fn draw_velox_v_emblem(&self, ox: f32, oy: f32) {
        let Ok(path) = self.d2d_factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = path.Open() else {
            return;
        };
        // Crisp geometric V-bolt emblem inside the 36x36 badge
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
            if let Ok(b) = solid(&self.rt, C_ON_CYAN) {
                self.rt.FillGeometry(&path, &b, None);
            }
        }
    }

    unsafe fn draw_glass_card(&self, rc: DipRect, radius: f32, hovered: bool, selected: bool) {
        let (top_c, bot_c, border_c, border_w) = if selected {
            (C_CARD_SEL_TOP, C_CARD_SEL_BOT, C_CYAN, 1.4)
        } else if hovered {
            (C_CARD_HOVER_TOP, C_CARD_HOVER_BOT, C_CARD_BORDER_HOVER, 1.1)
        } else {
            (C_CARD_TOP, C_CARD_BOT, C_CARD_BORDER, 1.0)
        };
        if let Ok(grad) = vertical_gradient(&self.rt, rc, top_c, bot_c) {
            self.rt.FillRoundedRectangle(&rc.rounded(radius), &grad);
        }
        // Subtle 1px top specular highlight
        if let Ok(hl) = solid(&self.rt, C_GLASS_HIGHLIGHT) {
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: rc.x + radius,
                    y: rc.y + 1.0,
                },
                D2D_POINT_2F {
                    x: rc.x + rc.w - radius,
                    y: rc.y + 1.0,
                },
                &hl,
                1.0,
                None,
            );
        }
        if let Ok(border_b) = solid(&self.rt, border_c) {
            self.rt
                .DrawRoundedRectangle(&rc.rounded(radius), &border_b, border_w, None);
        }
    }

    unsafe fn draw_input_box(&self, rc: DipRect, focused: bool) {
        if focused {
            // Soft outer cyan focus halo
            let halo = DipRect::new(rc.x - 1.5, rc.y - 1.5, rc.w + 3.0, rc.h + 3.0);
            if let Ok(hb) = solid(&self.rt, rgba(0x22, 0xD3, 0xEE, 0.24)) {
                self.rt
                    .DrawRoundedRectangle(&halo.rounded(10.5), &hb, 2.5, None);
            }
        }
        self.fill_and_stroke_rrect(
            rc,
            9.0,
            C_INPUT_BG,
            if focused { C_CYAN } else { C_INPUT_BORDER },
            if focused { 1.3 } else { 1.0 },
        );
    }

    unsafe fn draw_segmented_pill(&self, rc: DipRect, label: &str, active: bool, hovered: bool) {
        if active {
            self.fill_and_stroke_rrect(rc, 8.0, C_CYAN_BG, C_CYAN, 1.2);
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

    unsafe fn draw_primary_gradient_button(
        &self,
        rc: DipRect,
        label: &str,
        hovered: bool,
        pressed: bool,
        with_play_icon: bool,
    ) {
        let (c0, c1) = if pressed {
            (C_SKY, C_SKY_DEEP)
        } else if hovered {
            (C_CYAN_BRIGHT, C_CYAN)
        } else {
            (C_CYAN, C_SKY)
        };
        if hovered && !pressed {
            let halo = DipRect::new(rc.x - 1.0, rc.y - 1.0, rc.w + 2.0, rc.h + 2.0);
            if let Ok(hb) = solid(&self.rt, rgba(0x22, 0xD3, 0xEE, 0.25)) {
                self.rt
                    .DrawRoundedRectangle(&halo.rounded(11.0), &hb, 2.5, None);
            }
        }
        if let Ok(grad) = linear_gradient(&self.rt, rc, c0, c1) {
            self.rt.FillRoundedRectangle(&rc.rounded(10.0), &grad);
        }
        if with_play_icon {
            let text_rc = DipRect::new(rc.x, rc.y, rc.w - 14.0, rc.h);
            self.draw_text(label, &self.formats.body_center_bold, text_rc, C_ON_CYAN);
            self.draw_icon_play(rc.x + rc.w - 18.0, rc.y + rc.h * 0.5, 4.5, C_ON_CYAN);
        } else {
            self.draw_text(label, &self.formats.body_center_bold, rc, C_ON_CYAN);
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
            (C_INPUT_BG, C_DIVIDER, C_TEXT_MUTED)
        } else if pressed {
            (C_BTN_SEC_PRESS, C_CARD_BORDER, C_TEXT_PRIMARY)
        } else if hovered {
            (C_BTN_SEC_HOVER, C_CARD_BORDER_HOVER, C_TEXT_PRIMARY)
        } else {
            (C_BTN_SEC, C_CARD_BORDER, C_TEXT_PRIMARY)
        };
        self.fill_and_stroke_rrect(rc, 9.0, bg, border, 1.0);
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
            C_CYAN_BG
        } else if hovered {
            C_CYAN_BG_HOVER
        } else {
            C_CYAN_BG
        };
        self.fill_and_stroke_rrect(rc, 10.0, bg, if hovered { C_CYAN } else { C_CYAN_BORDER }, 1.1);
        self.draw_text(label, &self.formats.body_center_bold, rc, C_CYAN_BRIGHT);
    }

    unsafe fn draw_danger_button(&self, rc: DipRect, label: &str, hovered: bool, pressed: bool) {
        let bg = if pressed {
            C_ROSE_BG
        } else if hovered {
            C_ROSE_BG_HOVER
        } else {
            C_ROSE_BG
        };
        self.fill_and_stroke_rrect(rc, 9.0, bg, C_ROSE_BORDER, 1.0);
        self.draw_text(label, &self.formats.body_center_bold, rc, C_ROSE);
    }

    unsafe fn draw_chip(&self, rc: DipRect, label: &str, tone: BadgeTone) {
        let (bg, border, fg) = match tone {
            BadgeTone::Emerald => (C_EMERALD_BG, C_EMERALD_BORDER, C_EMERALD),
            BadgeTone::Cyan => (C_CYAN_BG, C_CYAN_BORDER, C_CYAN),
            BadgeTone::Indigo => (C_INDIGO_BG, C_INDIGO_BORDER, C_INDIGO),
            BadgeTone::Amber => (C_AMBER_BG, C_AMBER_BORDER, C_AMBER),
            BadgeTone::Muted => (C_BTN_SEC, C_CARD_BORDER, C_TEXT_SECONDARY),
        };
        self.fill_and_stroke_rrect(rc, rc.h * 0.45, bg, border, 1.0);
        self.draw_text(label, &self.formats.chip_bold, rc, fg);
    }

    unsafe fn draw_glow_dot(&self, cx: f32, cy: f32, radius: f32, color: D2D1_COLOR_F) {
        let halo = D2D1_COLOR_F { a: 0.28, ..color };
        if let Ok(hb) = solid(&self.rt, halo) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: radius + 3.0,
                    radiusY: radius + 3.0,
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

    // ── Crisp Direct2D Vector Icons ───────────────────────────────────────────────────────────

    unsafe fn draw_icon_monitor(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let screen = DipRect::new(cx - 9.0, cy - 7.5, 18.0, 12.0);
        self.rt.DrawRoundedRectangle(&screen.rounded(2.0), &b, 1.6, None);
        self.rt.DrawLine(
            D2D_POINT_2F { x: cx, y: cy + 4.5 },
            D2D_POINT_2F { x: cx, y: cy + 8.0 },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx - 5.0,
                y: cy + 8.0,
            },
            D2D_POINT_2F {
                x: cx + 5.0,
                y: cy + 8.0,
            },
            &b,
            1.6,
            None,
        );
    }

    unsafe fn draw_icon_phone(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let body = DipRect::new(cx - 5.5, cy - 9.0, 11.0, 18.0);
        self.rt.DrawRoundedRectangle(&body.rounded(2.5), &b, 1.6, None);
        self.rt.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy + 6.0 },
                radiusX: 1.2,
                radiusY: 1.2,
            },
            &b,
        );
    }

    unsafe fn draw_icon_key(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        self.rt.DrawEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F {
                    x: cx - 4.0,
                    y: cy,
                },
                radiusX: 4.0,
                radiusY: 4.0,
            },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F { x: cx, y: cy },
            D2D_POINT_2F {
                x: cx + 8.5,
                y: cy,
            },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx + 5.5,
                y: cy,
            },
            D2D_POINT_2F {
                x: cx + 5.5,
                y: cy + 3.5,
            },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F {
                x: cx + 8.5,
                y: cy,
            },
            D2D_POINT_2F {
                x: cx + 8.5,
                y: cy + 3.0,
            },
            &b,
            1.6,
            None,
        );
    }

    unsafe fn draw_icon_play(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        let Ok(path) = self.d2d_factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = path.Open() else {
            return;
        };
        sink.BeginFigure(
            D2D_POINT_2F {
                x: cx - r * 0.6,
                y: cy - r,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        sink.AddLines(&[
            D2D_POINT_2F {
                x: cx + r,
                y: cy,
            },
            D2D_POINT_2F {
                x: cx - r * 0.6,
                y: cy + r,
            },
        ]);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        if sink.Close().is_ok() {
            if let Ok(b) = solid(&self.rt, color) {
                self.rt.FillGeometry(&path, &b, None);
            }
        }
    }

    unsafe fn draw_icon_copy(&self, x: f32, y: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        let back = DipRect::new(x + 2.5, y, 8.0, 9.0);
        let front = DipRect::new(x, y + 3.0, 8.0, 9.0);
        self.rt.DrawRoundedRectangle(&back.rounded(1.5), &b, 1.2, None);
        self.rt.DrawRoundedRectangle(&front.rounded(1.5), &b, 1.2, None);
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
        let r = 6.0_f32;
        // Draw 280-degree polyline arc for zero external arc-struct bloat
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
        // Small arrowhead at top-right start
        let tip = pts[0];
        self.rt.DrawLine(
            tip,
            D2D_POINT_2F {
                x: tip.x - 4.0,
                y: tip.y + 0.5,
            },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            tip,
            D2D_POINT_2F {
                x: tip.x - 0.5,
                y: tip.y - 4.0,
            },
            &b,
            1.6,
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
) -> Result<ID2D1DCRenderTarget, String> {
    let make_props = |rt_type| D2D1_RENDER_TARGET_PROPERTIES {
        r#type: rt_type,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            // Opaque window (`BitBlt SRCCOPY`): IGNORE enables true subpixel ClearType rendering.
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
            21.0,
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
        velox_id: make_text_format(
            dw,
            mono,
            17.5,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        section: make_text_format(
            dw,
            ui,
            10.5,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        card_title: make_text_format(
            dw,
            ui,
            13.5,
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
        small: make_text_format(
            dw,
            ui,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        small_right: make_text_format(
            dw,
            ui,
            11.0,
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
        chip_bold: make_text_format(
            dw,
            ui,
            10.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
        )?,
        chip_left_bold: make_text_format(
            dw,
            ui,
            10.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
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

fn estimate_chip_width(label: &str) -> f32 {
    16.0 + (label.chars().count() as f32) * 6.2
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
    fn hit_test_prefers_inner_card_buttons_over_card_surface() {
        let regions = vec![
            HitRegion {
                rect: DipRect::new(294.0, 74.0, 266.0, 102.0),
                hit: DashboardHit::CardSelect(0),
            },
            HitRegion {
                rect: DipRect::new(474.0, 138.0, 74.0, 26.0),
                hit: DashboardHit::CardConnect(0),
            },
            HitRegion {
                rect: DipRect::new(530.0, 84.0, 22.0, 22.0),
                hit: DashboardHit::CardRemove(0),
            },
        ];
        assert_eq!(hit_test(&regions, 350.0, 100.0), Some(DashboardHit::CardSelect(0)));
        assert_eq!(hit_test(&regions, 510.0, 150.0), Some(DashboardHit::CardConnect(0)));
        assert_eq!(hit_test(&regions, 540.0, 95.0), Some(DashboardHit::CardRemove(0)));
        assert_eq!(hit_test(&regions, 10.0, 10.0), None);
    }

    #[test]
    fn grid_max_scroll_scales_cleanly_for_two_column_rows() {
        assert_eq!(compute_grid_max_scroll(0), 0.0);
        assert_eq!(compute_grid_max_scroll(1), 0.0);
        assert_eq!(compute_grid_max_scroll(4), 0.0);
        assert!(compute_grid_max_scroll(5) > 90.0);
        assert!(compute_grid_max_scroll(7) > compute_grid_max_scroll(5));
    }

    #[test]
    fn widescreen_canvas_fits_1080p_at_150_percent_dpi() {
        // 550 DIP client + ~39 DIP titlebar/border = ~589 DIP -> ~884 px at 150% DPI (< 1020 px work-area).
        let outer_h_150 = ((DASHBOARD_H + 39) as f32) * 1.5;
        let outer_w_150 = ((DASHBOARD_W + 16) as f32) * 1.5;
        assert!(outer_h_150 < 950.0);
        assert!(outer_w_150 < 1400.0);
    }
}
