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

use velox_core::settings::{GraphicsEngine, ResolutionMode, VeloxSettings};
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
pub const RECT_EDIT_ACCESS_KEY: (i32, i32, i32, i32) = (32, 398, 108, 30);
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
pub const MODAL_ADD_H: i32 = 340;
pub const RECT_MODAL_ADD_CODE: (i32, i32, i32, i32) = (24, 84, 432, 34);
pub const RECT_MODAL_ADD_SIG: (i32, i32, i32, i32) = (24, 206, 308, 34);

pub const MODAL_USERNAME_W: i32 = 430;
pub const MODAL_USERNAME_H: i32 = 228;
pub const RECT_MODAL_USERNAME_INPUT: (i32, i32, i32, i32) = (24, 84, 382, 34);

/// Sidebar `QUESTO PC` hero tag copy + edit controls (single source of truth in DIPs).
pub const RECT_HERO_COPY_TAG: DipRect = DipRect::new(28.0, 134.0, 160.0, 28.0);
pub const RECT_HERO_EDIT_USERNAME: DipRect = DipRect::new(192.0, 136.0, 52.0, 24.0);

/// Top-right action buttons and Settings panel geometry (single source of truth in DIPs).
pub const RECT_BTN_ADD_FRIEND: DipRect = DipRect::new(550.0, 14.0, 126.0, 32.0);
pub const RECT_BTN_SETTINGS_OPEN: DipRect = DipRect::new(682.0, 14.0, 116.0, 32.0);
pub const RECT_BTN_REFRESH: DipRect = DipRect::new(804.0, 14.0, 34.0, 32.0);
pub const RECT_BTN_SETTINGS_BACK: DipRect = DipRect::new(712.0, 14.0, 126.0, 32.0);

pub const SETTINGS_TAB_TRACK: DipRect = DipRect::new(294.0, 66.0, 544.0, 36.0);
pub const SETTINGS_TAB_HOST: DipRect = DipRect::new(298.0, 70.0, 266.0, 28.0);
pub const SETTINGS_TAB_CLIENT: DipRect = DipRect::new(568.0, 70.0, 266.0, 28.0);
pub const SETTINGS_CARD_RECT: DipRect = DipRect::new(294.0, 112.0, 544.0, 374.0);
pub const SETTINGS_ROW_START_Y: f32 = 122.0;
pub const SETTINGS_ROW_H: f32 = 50.0;
pub const SETTINGS_TRACK_X: f32 = 506.0;
pub const SETTINGS_TRACK_W: f32 = 316.0;
pub const SETTINGS_GITHUB_TOKEN_RECT: DipRect = DipRect::new(294.0, 494.0, 152.0, 34.0);
pub const SETTINGS_RESET_RECT: DipRect = DipRect::new(668.0, 494.0, 170.0, 34.0);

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
    KickActiveClient,
    CopyVeloxId,
    EditUsername,
    CopyPin,
    InviteFriend,
    CopyPrimaryLink,
    GenerateStrongAccessKey,
    SaveAccessKey,
    CheckOrApplyUpdate,
    HideToTray,
    ExitApp,
    AddFriend,
    RefreshPeers,
    ToggleSettingsView,
    CardSelect(usize),
    CardConnect(usize),
    CardRemove(usize),
    QualityProfile(usize), // 0 = 4G, 1 = Auto, 2 = Ultra
    CodecSelect(usize),    // 0 = H.264, 1 = HEVC
    QuickConnect,
    SettingsTab(usize), // 0 = Host, 1 = Client
    SettingHostFps(u8),
    SettingHostBitrate(u32),
    SettingHostResolution(ResolutionMode),
    SettingHostAudio(bool),
    SettingHostAudioExclude(u8), // 0 = None, 1 = discord.exe, 2 = ms-teams.exe
    SettingHostFec(bool),
    SettingAutoStartWindows(bool),
    SettingStartMinimized(bool),
    SettingCloseToTray(bool),
    ConfigureGitHubToken,
    SettingClientWindowed(bool),
    SettingClientGraphicsEngine(GraphicsEngine),
    SettingClientVsync(bool),
    SettingClientImmersive(bool),
    SettingClientOverlay(bool),
    SettingClientHud(bool),
    SettingClientRelativeMouse(bool),
    SettingClientFec(bool),
    SettingsResetDefaults,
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
    pub access_key_weak: bool,
    pub host_feedback: String,
    pub host_feedback_is_err: bool,
    pub update_label: String,
    pub update_highlighted: bool,
    pub update_disabled: bool,
    pub update_banner_label: Option<String>,
    pub update_banner_is_major: bool,
    pub has_github_token: bool,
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
    pub show_settings_view: bool,
    pub settings_tab: usize, // 0 = Host (Questo PC), 1 = Client (Viewer)
    pub settings: VeloxSettings,
    pub settings_feedback: String,
    pub settings_feedback_is_err: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalVmKind {
    InviteFriend,
    AddFriend,
    EditUsername,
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
    setting_label: IDWriteTextFormat,
    body_center_bold: IDWriteTextFormat,
    pill_small: IDWriteTextFormat,
    small: IDWriteTextFormat,
    small_right: IDWriteTextFormat,
    small_wrap: IDWriteTextFormat,
    mono_small: IDWriteTextFormat,
    chip_bold: IDWriteTextFormat,
    chip_left_bold: IDWriteTextFormat,
    micro_center: IDWriteTextFormat,
}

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

fn settings_rows_spec(tab: usize, settings: &VeloxSettings) -> Vec<SettingRowSpec> {
    if tab == 0 {
        let fps_sub = if matches!(settings.host_fps, 30 | 60 | 120 | 144) {
            "Frequenza fotogrammi cattura".to_owned()
        } else {
            format!("Attuale: {} fps · cattura DXGI", settings.host_fps)
        };
        let bitrate_sub = if matches!(
            settings.host_max_bitrate_kbps,
            10_000 | 20_000 | 35_000 | 50_000 | 80_000
        ) {
            "Limite banda codifica video".to_owned()
        } else {
            format!(
                "Attuale: {} Mbps (predefinito)",
                settings.host_max_bitrate_kbps / 1000
            )
        };
        let exclude_sub = match settings.host_audio_exclude_process.as_deref() {
            None => "Escludi app vocale dal loopback".to_owned(),
            Some(p) if p.eq_ignore_ascii_case("discord.exe") => {
                "Esclude discord.exe dal loopback".to_owned()
            }
            Some(p) if p.eq_ignore_ascii_case("ms-teams.exe") => {
                "Esclude ms-teams.exe dal loopback".to_owned()
            }
            Some(other) => format!("Esclusa: {other}"),
        };

        vec![
            SettingRowSpec {
                title: "FPS Target",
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
                    SettingOptionSpec {
                        label: "144",
                        weight: 1.0,
                        hit: DashboardHit::SettingHostFps(144),
                        active: settings.host_fps == 144,
                    },
                ],
            },
            SettingRowSpec {
                title: "Bitrate Max",
                subtitle: bitrate_sub,
                options: vec![
                    SettingOptionSpec {
                        label: "10M",
                        weight: 1.0,
                        hit: DashboardHit::SettingHostBitrate(10_000),
                        active: settings.host_max_bitrate_kbps == 10_000,
                    },
                    SettingOptionSpec {
                        label: "20M",
                        weight: 1.0,
                        hit: DashboardHit::SettingHostBitrate(20_000),
                        active: settings.host_max_bitrate_kbps == 20_000,
                    },
                    SettingOptionSpec {
                        label: "35M",
                        weight: 1.0,
                        hit: DashboardHit::SettingHostBitrate(35_000),
                        active: settings.host_max_bitrate_kbps == 35_000,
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
                title: "Risoluzione Host",
                subtitle: "Adattamento display in sessione".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Mantieni Host",
                        weight: 0.32,
                        hit: DashboardHit::SettingHostResolution(ResolutionMode::KeepHost),
                        active: settings.host_resolution_mode == ResolutionMode::KeepHost,
                    },
                    SettingOptionSpec {
                        label: "Adatta al Client",
                        weight: 0.32,
                        hit: DashboardHit::SettingHostResolution(ResolutionMode::MatchClient),
                        active: settings.host_resolution_mode == ResolutionMode::MatchClient,
                    },
                    SettingOptionSpec {
                        label: "1080p",
                        weight: 0.18,
                        hit: DashboardHit::SettingHostResolution(ResolutionMode::Fixed1080p),
                        active: settings.host_resolution_mode == ResolutionMode::Fixed1080p,
                    },
                    SettingOptionSpec {
                        label: "1440p",
                        weight: 0.18,
                        hit: DashboardHit::SettingHostResolution(ResolutionMode::Fixed1440p),
                        active: settings.host_resolution_mode == ResolutionMode::Fixed1440p,
                    },
                ],
            },
            SettingRowSpec {
                title: "Audio di sistema",
                subtitle: "Cattura audio desktop WASAPI".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Attivo",
                        weight: 1.0,
                        hit: DashboardHit::SettingHostAudio(true),
                        active: settings.host_audio_enabled,
                    },
                    SettingOptionSpec {
                        label: "Disattivo",
                        weight: 1.0,
                        hit: DashboardHit::SettingHostAudio(false),
                        active: !settings.host_audio_enabled,
                    },
                ],
            },
            SettingRowSpec {
                title: "Echo Cancel",
                subtitle: exclude_sub,
                options: vec![
                    SettingOptionSpec {
                        label: "Nessuna",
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
                title: "FEC Anti-Packet-Loss",
                subtitle: "Protezione Wi-Fi / 4G Reed-Solomon".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Attivo (RS-GF256)",
                        weight: 0.58,
                        hit: DashboardHit::SettingHostFec(true),
                        active: settings.host_fec_enabled,
                    },
                    SettingOptionSpec {
                        label: "Disattivo",
                        weight: 0.42,
                        hit: DashboardHit::SettingHostFec(false),
                        active: !settings.host_fec_enabled,
                    },
                ],
            },
            SettingRowSpec {
                title: "Avvio con Windows",
                subtitle: "Accendi Velox come Admin senza UAC".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Attivo",
                        weight: 1.0,
                        hit: DashboardHit::SettingAutoStartWindows(true),
                        active: settings.auto_start_windows,
                    },
                    SettingOptionSpec {
                        label: "Disattivato",
                        weight: 1.0,
                        hit: DashboardHit::SettingAutoStartWindows(false),
                        active: !settings.auto_start_windows,
                    },
                ],
            },
            SettingRowSpec {
                title: "Avvio applicazione",
                subtitle: "Comportamento all'apertura di Velox".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Finestra visibile",
                        weight: 1.0,
                        hit: DashboardHit::SettingStartMinimized(false),
                        active: !settings.start_minimized,
                    },
                    SettingOptionSpec {
                        label: "Minimizzato nel Tray",
                        weight: 1.0,
                        hit: DashboardHit::SettingStartMinimized(true),
                        active: settings.start_minimized,
                    },
                ],
            },
            SettingRowSpec {
                title: "Chiusura finestra (X)",
                subtitle: "Scegli se chiudere o restare nel Tray".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Chiudi del tutto",
                        weight: 1.0,
                        hit: DashboardHit::SettingCloseToTray(false),
                        active: !settings.close_to_tray,
                    },
                    SettingOptionSpec {
                        label: "Rimani nel Tray",
                        weight: 1.0,
                        hit: DashboardHit::SettingCloseToTray(true),
                        active: settings.close_to_tray,
                    },
                ],
            },
        ]
    } else {
        vec![
            SettingRowSpec {
                title: "Motore Grafico",
                subtitle: "Renderer video PC (Zero-Copy VRAM)".to_owned(),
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
                title: "Apertura Viewer",
                subtitle: "Modalità finestra alla connessione".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "In finestra (consigliato)",
                        weight: 0.58,
                        hit: DashboardHit::SettingClientWindowed(true),
                        active: settings.client_windowed_default,
                    },
                    SettingOptionSpec {
                        label: "Schermo intero",
                        weight: 0.42,
                        hit: DashboardHit::SettingClientWindowed(false),
                        active: !settings.client_windowed_default,
                    },
                ],
            },
            SettingRowSpec {
                title: "VSync",
                subtitle: "Sincronizzazione verticale DX11/DX12".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "OFF (Bassa latenza)",
                        weight: 1.0,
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
                title: "Immersive Keys",
                subtitle: "Inoltra tasto Win e Alt+Tab all'host".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Attivo",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientImmersive(true),
                        active: settings.client_immersive_default,
                    },
                    SettingOptionSpec {
                        label: "Disattivo",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientImmersive(false),
                        active: !settings.client_immersive_default,
                    },
                ],
            },
            SettingRowSpec {
                title: "Bottone Overlay",
                subtitle: "Menu flottante rapido Ctrl+Shift+M".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Visibile",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientOverlay(true),
                        active: settings.client_show_overlay_button,
                    },
                    SettingOptionSpec {
                        label: "Nascosto",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientOverlay(false),
                        active: !settings.client_show_overlay_button,
                    },
                ],
            },
            SettingRowSpec {
                title: "Stats HUD",
                subtitle: "Telemetria Enc / Dec / Net ms".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Visibile",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientHud(true),
                        active: settings.client_show_stats_hud,
                    },
                    SettingOptionSpec {
                        label: "Nascosto",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientHud(false),
                        active: !settings.client_show_stats_hud,
                    },
                ],
            },
            SettingRowSpec {
                title: "Relative Mouse",
                subtitle: "Cursore bloccato FPS / 3D di default".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Disattivo (Desktop)",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientRelativeMouse(false),
                        active: !settings.client_relative_mouse_default,
                    },
                    SettingOptionSpec {
                        label: "Attivo (FPS/3D)",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientRelativeMouse(true),
                        active: settings.client_relative_mouse_default,
                    },
                ],
            },
            SettingRowSpec {
                title: "FEC Video Client",
                subtitle: "Ricostruzione pacchetti persi".to_owned(),
                options: vec![
                    SettingOptionSpec {
                        label: "Attivo",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientFec(true),
                        active: settings.client_fec_enabled,
                    },
                    SettingOptionSpec {
                        label: "Disattivo",
                        weight: 1.0,
                        hit: DashboardHit::SettingClientFec(false),
                        active: !settings.client_fec_enabled,
                    },
                ],
            },
        ]
    }
}

fn settings_row_metrics(row_count: usize) -> (f32, f32, f32) {
    if row_count <= 7 {
        (SETTINGS_ROW_START_Y, SETTINGS_ROW_H, 32.0)
    } else if row_count == 8 {
        (117.0, 45.0, 30.0)
    } else {
        (115.0, 41.0, 30.0)
    }
}

/// Pure single-source-of-truth hit regions for the right-side Settings view (`tab = 0` Host, `1` Client).
#[cfg(test)]
pub fn compute_settings_hit_regions(
    tab: usize,
    settings: &VeloxSettings,
) -> Vec<HitRegion<DashboardHit>> {
    let mut hits = Vec::with_capacity(30);
    hits.push(HitRegion {
        rect: RECT_BTN_SETTINGS_BACK,
        hit: DashboardHit::ToggleSettingsView,
    });
    hits.push(HitRegion {
        rect: SETTINGS_TAB_HOST,
        hit: DashboardHit::SettingsTab(0),
    });
    hits.push(HitRegion {
        rect: SETTINGS_TAB_CLIENT,
        hit: DashboardHit::SettingsTab(1),
    });
    let rows = settings_rows_spec(tab, settings);
    let (start_y, row_h, track_h) = settings_row_metrics(rows.len());
    let track_offset = (row_h - track_h) * 0.5;
    for (row_idx, row) in rows.iter().enumerate() {
        let ry = start_y + (row_idx as f32) * row_h;
        let track = DipRect::new(SETTINGS_TRACK_X, ry + track_offset, SETTINGS_TRACK_W, track_h);
        let weights: Vec<f32> = row.options.iter().map(|o| o.weight).collect();
        let rects = split_pill_rects(track, &weights);
        for (opt, rect) in row.options.iter().zip(rects) {
            hits.push(HitRegion {
                rect,
                hit: opt.hit,
            });
        }
    }
    hits.push(HitRegion {
        rect: SETTINGS_GITHUB_TOKEN_RECT,
        hit: DashboardHit::ConfigureGitHubToken,
    });
    hits.push(HitRegion {
        rect: SETTINGS_RESET_RECT,
        hit: DashboardHit::SettingsResetDefaults,
    });
    hits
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
            DipRect::new(32.0, 112.0, 70.0, 16.0),
            C_CYAN,
        );
        if vm.host_right_connected {
            self.draw_text(
                &vm.host_right_meta,
                &self.formats.small_right,
                DipRect::new(104.0, 112.0, 92.0, 16.0),
                C_EMERALD,
            );
            let kick_rc = DipRect::new(200.0, 110.0, 44.0, 19.0);
            let kick_hov = vm.hovered == Some(DashboardHit::KickActiveClient);
            let kick_press = vm.pressed == Some(DashboardHit::KickActiveClient);
            let kick_bg = if kick_press {
                rgb(0x4C, 0x16, 0x20)
            } else if kick_hov {
                C_ROSE_BG_HOVER
            } else {
                C_ROSE_BG
            };
            self.fill_and_stroke_rrect(
                kick_rc,
                9.5,
                kick_bg,
                if kick_hov { C_ROSE } else { C_ROSE_BORDER },
                1.0,
            );
            self.draw_text(
                "Kick",
                &self.formats.chip_bold,
                kick_rc,
                if kick_hov { C_TEXT_PRIMARY } else { C_ROSE },
            );
            hits.push(HitRegion {
                rect: kick_rc,
                hit: DashboardHit::KickActiveClient,
            });
        } else {
            self.draw_text(
                &vm.host_right_meta,
                &self.formats.small_right,
                DipRect::new(118.0, 112.0, 122.0, 16.0),
                C_TEXT_MUTED,
            );
        }

        // Hero Parsec-style User Tag (`Username#12345`, click to copy) + compact `Modifica` pill
        let velox_id_rc = RECT_HERO_COPY_TAG;
        if vm.hovered == Some(DashboardHit::CopyVeloxId) {
            self.fill_rrect(velox_id_rc, 7.0, rgba(0x22, 0xD3, 0xEE, 0.10));
        }
        self.draw_text(
            &vm.velox_id,
            &self.formats.velox_id,
            DipRect::new(32.0, 134.0, 132.0, 28.0),
            C_CYAN,
        );
        self.draw_icon_copy(
            170.0,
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

        let edit_user_rc = RECT_HERO_EDIT_USERNAME;
        let edit_hov = vm.hovered == Some(DashboardHit::EditUsername);
        let edit_press = vm.pressed == Some(DashboardHit::EditUsername);
        let (edit_bg, edit_border, edit_fg) = if edit_press {
            (C_BTN_SEC_PRESS, C_CYAN, C_CYAN_BRIGHT)
        } else if edit_hov {
            (C_CYAN_BG, C_CYAN_BORDER, C_CYAN_BRIGHT)
        } else {
            (C_BTN_SEC, C_CARD_BORDER, C_TEXT_SECONDARY)
        };
        self.fill_and_stroke_rrect(edit_user_rc, 7.0, edit_bg, edit_border, 1.0);
        self.draw_text("Modifica", &self.formats.chip_bold, edit_user_rc, edit_fg);
        hits.push(HitRegion {
            rect: edit_user_rc,
            hit: DashboardHit::EditUsername,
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
            if vm.access_key_weak {
                "⚠ Chiave corta (<8 car.) · clicca Gen"
            } else {
                "Accesso fisso senza PIN (LAN/Tailscale)"
            },
            &self.formats.small,
            DipRect::new(32.0, 379.0, 208.0, 15.0),
            if vm.access_key_weak {
                C_AMBER
            } else {
                C_TEXT_MUTED
            },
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
        let gen_rc = DipRect::new(145.0, 398.0, 40.0, 30.0);
        self.draw_secondary_button(
            gen_rc,
            "Gen",
            vm.hovered == Some(DashboardHit::GenerateStrongAccessKey),
            vm.pressed == Some(DashboardHit::GenerateStrongAccessKey),
            false,
        );
        hits.push(HitRegion {
            rect: gen_rc,
            hit: DashboardHit::GenerateStrongAccessKey,
        });
        let save_rc = DipRect::new(190.0, 398.0, 50.0, 30.0);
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
        if vm.show_settings_view {
            self.draw_settings_view(vm, hits);
            return;
        }

        self.draw_text(
            "I tuoi dispositivi",
            &self.formats.h1,
            DipRect::new(294.0, 14.0, 248.0, 26.0),
            C_TEXT_PRIMARY,
        );
        if let Some(ref banner_label) = vm.update_banner_label {
            let banner_rc = DipRect::new(294.0, 44.0, 544.0, 24.0);
            let banner_hov = vm.hovered == Some(DashboardHit::CheckOrApplyUpdate);
            let (bg, border, text_col) = if vm.update_banner_is_major {
                (
                    if banner_hov { C_CYAN_BG_HOVER } else { C_CYAN_BG },
                    C_CYAN,
                    C_CYAN_BRIGHT,
                )
            } else {
                (
                    if banner_hov { C_CYAN_BG_HOVER } else { C_EMERALD_BG },
                    C_EMERALD,
                    C_EMERALD,
                )
            };
            self.fill_and_stroke_rrect(banner_rc, 8.0, bg, border, 1.1);
            self.draw_text(
                banner_label,
                &self.formats.small,
                DipRect::new(banner_rc.x + 10.0, banner_rc.y + 4.0, banner_rc.w - 140.0, 16.0),
                text_col,
            );
            self.draw_text(
                if vm.update_disabled {
                    "Download..."
                } else {
                    "Scarica e installa →"
                },
                &self.formats.small,
                DipRect::new(banner_rc.x + banner_rc.w - 128.0, banner_rc.y + 4.0, 118.0, 16.0),
                C_TEXT_PRIMARY,
            );
            if !vm.update_disabled {
                hits.push(HitRegion {
                    rect: banner_rc,
                    hit: DashboardHit::CheckOrApplyUpdate,
                });
            }
        } else {
            self.draw_text(
                &vm.devices_subtitle,
                &self.formats.small,
                DipRect::new(294.0, 48.0, 410.0, 18.0),
                C_TEXT_SECONDARY,
            );
        }

        // Signaling / NAT status chip right-aligned beneath top action bar (y = 49..67 < GRID_Y 74)
        let sig_w = estimate_chip_width(&vm.signaling_badge).clamp(76.0, 124.0);
        self.draw_chip(
            DipRect::new(838.0 - sig_w, 49.0, sig_w, 18.0),
            &vm.signaling_badge,
            vm.signaling_tone,
        );

        // Top-right actions: `+ Aggiungi Amico` + `⚙ Impostazioni` + circular Refresh `↻`
        let add_rc = RECT_BTN_ADD_FRIEND;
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

        let set_rc = RECT_BTN_SETTINGS_OPEN;
        let set_hov = vm.hovered == Some(DashboardHit::ToggleSettingsView);
        let set_prs = vm.pressed == Some(DashboardHit::ToggleSettingsView);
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
            if set_hov {
                C_CYAN_BORDER
            } else {
                C_CARD_BORDER
            },
            1.0,
        );
        self.draw_icon_gear(
            set_rc.x + 15.0,
            set_rc.y + set_rc.h * 0.5,
            if set_hov { C_CYAN } else { C_TEXT_SECONDARY },
        );
        self.draw_text(
            "Impostazioni",
            &self.formats.body_center_bold,
            DipRect::new(set_rc.x + 24.0, set_rc.y, set_rc.w - 30.0, set_rc.h),
            if set_hov { C_CYAN_BRIGHT } else { C_TEXT_PRIMARY },
        );
        hits.push(HitRegion {
            rect: set_rc,
            hit: DashboardHit::ToggleSettingsView,
        });

        let ref_rc = RECT_BTN_REFRESH;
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
            ref_rc.x + ref_rc.w * 0.5,
            ref_rc.y + ref_rc.h * 0.5,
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

    unsafe fn draw_settings_view(
        &self,
        vm: &DashboardRenderVm,
        hits: &mut Vec<HitRegion<DashboardHit>>,
    ) {
        // Header
        self.draw_text(
            "Impostazioni",
            &self.formats.h1,
            DipRect::new(294.0, 14.0, 260.0, 26.0),
            C_TEXT_PRIMARY,
        );
        self.draw_text(
            "Configurazione Host e Client · salvataggio immediato",
            &self.formats.small,
            DipRect::new(294.0, 42.0, 404.0, 18.0),
            C_TEXT_SECONDARY,
        );

        let back_rc = RECT_BTN_SETTINGS_BACK;
        let back_hov = vm.hovered == Some(DashboardHit::ToggleSettingsView);
        let back_prs = vm.pressed == Some(DashboardHit::ToggleSettingsView);
        self.fill_and_stroke_rrect(
            back_rc,
            10.0,
            if back_hov && !back_prs {
                C_CYAN_BG_HOVER
            } else {
                C_CYAN_BG
            },
            if back_hov { C_CYAN } else { C_CYAN_BORDER },
            1.1,
        );
        self.draw_icon_back_arrow(
            back_rc.x + 17.0,
            back_rc.y + back_rc.h * 0.5,
            C_CYAN_BRIGHT,
        );
        self.draw_text(
            "Dispositivi",
            &self.formats.body_center_bold,
            DipRect::new(back_rc.x + 26.0, back_rc.y, back_rc.w - 32.0, back_rc.h),
            C_CYAN_BRIGHT,
        );
        hits.push(HitRegion {
            rect: back_rc,
            hit: DashboardHit::ToggleSettingsView,
        });

        // 2-Tab Switcher: [ Host (Questo PC) ] · [ Client (Viewer) ]
        self.fill_and_stroke_rrect(SETTINGS_TAB_TRACK, 11.0, C_TRACK_BG, C_CARD_BORDER, 1.0);
        self.draw_segmented_pill(
            SETTINGS_TAB_HOST,
            "Host (Questo PC)",
            vm.settings_tab == 0,
            vm.hovered == Some(DashboardHit::SettingsTab(0)),
        );
        hits.push(HitRegion {
            rect: SETTINGS_TAB_HOST,
            hit: DashboardHit::SettingsTab(0),
        });
        self.draw_segmented_pill(
            SETTINGS_TAB_CLIENT,
            "Client (Viewer)",
            vm.settings_tab != 0,
            vm.hovered == Some(DashboardHit::SettingsTab(1)),
        );
        hits.push(HitRegion {
            rect: SETTINGS_TAB_CLIENT,
            hit: DashboardHit::SettingsTab(1),
        });

        // Settings Glass Card with cleanly aligned rows (8 on Client, 9 on Host)
        self.draw_glass_card(SETTINGS_CARD_RECT, 14.0, false, false);
        let rows = settings_rows_spec(vm.settings_tab, &vm.settings);
        let (start_y, row_h, track_h) = settings_row_metrics(rows.len());
        let track_offset = (row_h - track_h) * 0.5;
        let title_offset = if row_h >= 49.0 {
            7.0
        } else if row_h >= 44.0 {
            5.0
        } else {
            3.0
        };
        let sub_offset = if row_h >= 49.0 {
            26.0
        } else if row_h >= 44.0 {
            23.0
        } else {
            20.0
        };
        let div_brush = solid(&self.rt, rgba(0x1E, 0x2D, 0x47, 0.55)).ok();
        for (row_idx, row) in rows.iter().enumerate() {
            let ry = start_y + (row_idx as f32) * row_h;
            if row_idx > 0 {
                if let Some(ref db) = div_brush {
                    self.rt.DrawLine(
                        D2D_POINT_2F { x: 310.0, y: ry },
                        D2D_POINT_2F { x: 822.0, y: ry },
                        db,
                        1.0,
                        None,
                    );
                }
            }
            self.draw_text(
                row.title,
                &self.formats.setting_label,
                DipRect::new(310.0, ry + title_offset, 188.0, 18.0),
                C_TEXT_PRIMARY,
            );
            self.draw_text(
                &row.subtitle,
                &self.formats.small,
                DipRect::new(310.0, ry + sub_offset, 188.0, 16.0),
                C_TEXT_MUTED,
            );

            let track = DipRect::new(SETTINGS_TRACK_X, ry + track_offset, SETTINGS_TRACK_W, track_h);
            self.fill_and_stroke_rrect(track, 9.0, C_TRACK_BG, C_CARD_BORDER, 1.0);
            let weights: Vec<f32> = row.options.iter().map(|o| o.weight).collect();
            let rects = split_pill_rects(track, &weights);
            for (opt, rect) in row.options.iter().zip(rects) {
                let hov = vm.hovered == Some(opt.hit);
                self.draw_settings_pill(rect, opt.label, opt.active, hov);
                hits.push(HitRegion {
                    rect,
                    hit: opt.hit,
                });
            }
        }

        // Bottom Footer: [GitHub Token] + Live feedback + [Ripristina predefiniti]
        let gh_label = if vm.has_github_token {
            "GitHub Token ✓"
        } else {
            "GitHub Token"
        };
        self.draw_secondary_button(
            SETTINGS_GITHUB_TOKEN_RECT,
            gh_label,
            vm.hovered == Some(DashboardHit::ConfigureGitHubToken),
            vm.pressed == Some(DashboardHit::ConfigureGitHubToken),
            false,
        );
        hits.push(HitRegion {
            rect: SETTINGS_GITHUB_TOKEN_RECT,
            hit: DashboardHit::ConfigureGitHubToken,
        });

        let (fb_text, fb_color) = if vm.settings_feedback.is_empty() {
            (
                "Salvataggio immediato in settings.json",
                C_TEXT_MUTED,
            )
        } else if vm.settings_feedback_is_err {
            (vm.settings_feedback.as_str(), C_AMBER)
        } else {
            (vm.settings_feedback.as_str(), C_EMERALD)
        };
        self.draw_text(
            fb_text,
            &self.formats.small_wrap,
            DipRect::new(454.0, 496.0, 206.0, 34.0),
            fb_color,
        );

        self.draw_secondary_button(
            SETTINGS_RESET_RECT,
            "Ripristina predefiniti",
            vm.hovered == Some(DashboardHit::SettingsResetDefaults),
            vm.pressed == Some(DashboardHit::SettingsResetDefaults),
            false,
        );
        hits.push(HitRegion {
            rect: SETTINGS_RESET_RECT,
            hit: DashboardHit::SettingsResetDefaults,
        });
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
            ModalVmKind::EditUsername => (MODAL_USERNAME_W as f32, MODAL_USERNAME_H as f32),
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
                self.draw_text(
                    "TAG AMICO (ES. COSMIN#48291) O CODICE INVITO",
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
                );

                let add_btn = DipRect::new(24.0, 128.0, 432.0, 36.0);
                self.draw_primary_gradient_button(
                    add_btn,
                    "Invia Richiesta",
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
                    "SERVER SIGNALING P2P (OPZIONALE, ES. HOST:47985)",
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
                );

                let sig_btn = DipRect::new(342.0, 206.0, 114.0, 34.0);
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
                        DipRect::new(24.0, 248.0, 432.0, 40.0),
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
            ModalVmKind::EditUsername => {
                self.draw_text(
                    "NUOVO USERNAME (3–24 CARATTERI: A-Z, 0-9, _, -)",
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
                );

                if !vm.feedback.is_empty() {
                    self.draw_text(
                        &vm.feedback,
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 126.0, 382.0, 42.0),
                        if vm.feedback_is_err {
                            C_ROSE
                        } else {
                            C_EMERALD
                        },
                    );
                } else {
                    self.draw_text(
                        "Il codice a 5 cifre (#XXXXX) resta univoco e i vecchi codici non si ripetono mai.",
                        &self.formats.small_wrap,
                        DipRect::new(24.0, 126.0, 382.0, 42.0),
                        C_TEXT_MUTED,
                    );
                }

                let submit_rc = DipRect::new(24.0, h - 50.0, 250.0, 34.0);
                self.draw_primary_gradient_button(
                    submit_rc,
                    "Salva Username",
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

    unsafe fn draw_settings_pill(&self, rc: DipRect, label: &str, active: bool, hovered: bool) {
        if active {
            self.fill_and_stroke_rrect(rc, 6.5, C_CYAN_BG, C_CYAN, 1.15);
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

    unsafe fn draw_icon_back_arrow(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        let Ok(b) = solid(&self.rt, color) else {
            return;
        };
        self.rt.DrawLine(
            D2D_POINT_2F { x: cx - 5.0, y: cy },
            D2D_POINT_2F { x: cx + 5.0, y: cy },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F { x: cx - 5.0, y: cy },
            D2D_POINT_2F {
                x: cx - 0.8,
                y: cy - 3.8,
            },
            &b,
            1.6,
            None,
        );
        self.rt.DrawLine(
            D2D_POINT_2F { x: cx - 5.0, y: cy },
            D2D_POINT_2F {
                x: cx - 0.8,
                y: cy + 3.8,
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
            15.5,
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

    #[test]
    fn settings_host_and_client_hit_regions_are_non_overlapping_and_clickable() {
        let defaults = VeloxSettings::default();
        for tab in [0usize, 1usize] {
            let regions = compute_settings_hit_regions(tab, &defaults);
            // Header back button + 2 tabs + reset button + all row pills
            assert!(regions.len() >= 18);

            // Every region stays cleanly inside the right canvas (294..=838, 14..=534)
            for r in &regions {
                assert!(r.rect.x >= 294.0, "left out of bounds: {:?}", r.hit);
                assert!(r.rect.x + r.rect.w <= 838.5, "right out of bounds: {:?}", r.hit);
                assert!(r.rect.y >= 14.0, "top out of bounds: {:?}", r.hit);
                assert!(r.rect.y + r.rect.h <= 534.0, "bottom out of bounds: {:?}", r.hit);
                assert!(r.rect.w >= 40.0, "pill too narrow: {:?}", r.hit);
                assert!(r.rect.h >= 24.0, "pill too short: {:?}", r.hit);

                // Clicking center of every region must resolve back to the exact hit target.
                let cx = r.rect.x + r.rect.w * 0.5;
                let cy = r.rect.y + r.rect.h * 0.5;
                assert_eq!(hit_test(&regions, cx, cy), Some(r.hit));
            }

            // No two regions overlap in the settings panel.
            for i in 0..regions.len() {
                for j in (i + 1)..regions.len() {
                    assert!(
                        intersect_rects(regions[i].rect, regions[j].rect).is_none(),
                        "overlapping hit regions {:?} and {:?}",
                        regions[i].hit,
                        regions[j].hit
                    );
                }
            }
        }

        // Spot-check key hits in Host tab (tab = 0)
        let host_regions = compute_settings_hit_regions(0, &defaults);
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingHostFps(144)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingHostBitrate(50_000)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingHostResolution(ResolutionMode::MatchClient)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingHostAudioExclude(1)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingHostFec(true)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingAutoStartWindows(true)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingAutoStartWindows(false)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::ConfigureGitHubToken));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingStartMinimized(true)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingCloseToTray(false)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingCloseToTray(true)));
        assert!(host_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingsResetDefaults));

        // Spot-check key hits in Client tab (tab = 1)
        let client_regions = compute_settings_hit_regions(1, &defaults);
        assert!(client_regions.iter().any(|r| {
            r.hit == DashboardHit::SettingClientGraphicsEngine(GraphicsEngine::DirectX11)
        }));
        assert!(client_regions.iter().any(|r| {
            r.hit == DashboardHit::SettingClientGraphicsEngine(GraphicsEngine::DirectX12)
        }));
        assert!(client_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingClientWindowed(true)));
        assert!(client_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingClientWindowed(false)));
        assert!(client_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingClientVsync(true)));
        assert!(client_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingClientImmersive(false)));
        assert!(client_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingClientOverlay(false)));
        assert!(client_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingClientHud(false)));
        assert!(client_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingClientRelativeMouse(true)));
        assert!(client_regions
            .iter()
            .any(|r| r.hit == DashboardHit::SettingClientFec(false)));
    }

    #[test]
    fn devices_header_action_buttons_do_not_overlap() {
        let btns = [RECT_BTN_ADD_FRIEND, RECT_BTN_SETTINGS_OPEN, RECT_BTN_REFRESH];
        for i in 0..btns.len() {
            assert!(btns[i].x >= 294.0 && btns[i].x + btns[i].w <= 838.5);
            for j in (i + 1)..btns.len() {
                assert!(intersect_rects(btns[i], btns[j]).is_none());
            }
        }
    }

    #[test]
    fn access_key_row_controls_do_not_overlap() {
        let edit_rc = DipRect::new(
            RECT_EDIT_ACCESS_KEY.0 as f32,
            RECT_EDIT_ACCESS_KEY.1 as f32,
            RECT_EDIT_ACCESS_KEY.2 as f32,
            RECT_EDIT_ACCESS_KEY.3 as f32,
        );
        let gen_rc = DipRect::new(145.0, 398.0, 40.0, 30.0);
        let save_rc = DipRect::new(190.0, 398.0, 50.0, 30.0);
        let items = [edit_rc, gen_rc, save_rc];
        for i in 0..items.len() {
            assert!(items[i].x >= 32.0 && items[i].x + items[i].w <= 240.5);
            for j in (i + 1)..items.len() {
                assert!(intersect_rects(items[i], items[j]).is_none());
            }
        }
    }

    #[test]
    fn hero_tag_copy_and_edit_buttons_do_not_overlap() {
        let host_card = DipRect::new(18.0, 102.0, 236.0, 240.0);
        let items = [RECT_HERO_COPY_TAG, RECT_HERO_EDIT_USERNAME];
        for item in items {
            assert!(item.x >= host_card.x && item.x + item.w <= host_card.x + host_card.w);
            assert!(item.y >= host_card.y && item.y + item.h <= host_card.y + host_card.h);
        }
        assert!(intersect_rects(RECT_HERO_COPY_TAG, RECT_HERO_EDIT_USERNAME).is_none());
    }

    #[test]
    fn add_friend_and_edit_username_modals_have_non_overlapping_controls() {
        let add_code = DipRect::new(
            RECT_MODAL_ADD_CODE.0 as f32,
            RECT_MODAL_ADD_CODE.1 as f32,
            RECT_MODAL_ADD_CODE.2 as f32,
            RECT_MODAL_ADD_CODE.3 as f32,
        );
        let add_submit = DipRect::new(24.0, 128.0, 432.0, 36.0);
        let add_sig = DipRect::new(
            RECT_MODAL_ADD_SIG.0 as f32,
            RECT_MODAL_ADD_SIG.1 as f32,
            RECT_MODAL_ADD_SIG.2 as f32,
            RECT_MODAL_ADD_SIG.3 as f32,
        );
        let add_sig_btn = DipRect::new(342.0, 206.0, 114.0, 34.0);
        let add_close = DipRect::new(342.0, (MODAL_ADD_H as f32) - 46.0, 114.0, 32.0);
        let add_items = [add_code, add_submit, add_sig, add_sig_btn, add_close];
        for i in 0..add_items.len() {
            assert!(add_items[i].x >= 0.0 && add_items[i].x + add_items[i].w <= MODAL_ADD_W as f32);
            assert!(add_items[i].y >= 0.0 && add_items[i].y + add_items[i].h <= MODAL_ADD_H as f32);
            for j in (i + 1)..add_items.len() {
                assert!(intersect_rects(add_items[i], add_items[j]).is_none());
            }
        }

        let user_input = DipRect::new(
            RECT_MODAL_USERNAME_INPUT.0 as f32,
            RECT_MODAL_USERNAME_INPUT.1 as f32,
            RECT_MODAL_USERNAME_INPUT.2 as f32,
            RECT_MODAL_USERNAME_INPUT.3 as f32,
        );
        let user_submit = DipRect::new(24.0, (MODAL_USERNAME_H as f32) - 50.0, 250.0, 34.0);
        let user_cancel = DipRect::new(284.0, (MODAL_USERNAME_H as f32) - 50.0, 122.0, 34.0);
        let user_items = [user_input, user_submit, user_cancel];
        for i in 0..user_items.len() {
            assert!(
                user_items[i].x >= 0.0
                    && user_items[i].x + user_items[i].w <= MODAL_USERNAME_W as f32
            );
            assert!(
                user_items[i].y >= 0.0
                    && user_items[i].y + user_items[i].h <= MODAL_USERNAME_H as f32
            );
            for j in (i + 1)..user_items.len() {
                assert!(intersect_rects(user_items[i], user_items[j]).is_none());
            }
        }
    }
}
