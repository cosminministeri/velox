//! Lightweight native Direct2D + DirectWrite in-session Overlay Menu & discreet `V` badge.
//!
//! Rendered into an owned `WS_POPUP | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`
//! window composited directly by DWM via `UpdateLayeredWindow` (`D2D1_ALPHA_MODE_PREMULTIPLIED`),
//! guaranteeing:
//! - Zero WebView / Electron overhead and zero interference with DXGI `FLIP_DISCARD` rendering
//! - Never steals keyboard focus from the viewer window (`WS_EX_NOACTIVATE` + `MA_NOACTIVATE`)
//! - Stays properly anchored on top in both Windowed mode (default) and Borderless Fullscreen (`F11`)
//! - Midnight Obsidian + Electric Cyan visual identity matching `Velox.exe`.

use velox_core::abr::QualityProfile;
use velox_core::protocol::{DisplayInfo, PlatformKind};
use velox_core::stats::SessionStats;

use crate::input_map::{format_overlay_stats_line, HudTelemetry};

/// Discreet collapsed `V` badge size in DIPs.
pub const BADGE_SIZE_DIP: f32 = 28.0;
/// Expanded Overlay Menu width in DIPs.
pub const MENU_WIDTH_DIP: f32 = 304.0;
/// Anchor inset from viewer client-area top-left in DIPs.
pub const OVERLAY_MARGIN_DIP: f32 = 12.0;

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
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitRegion {
    pub rect: DipRect,
    pub action: OverlayAction,
}

/// Interactive resolution selection button inside the Overlay Menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayResolutionChoice {
    KeepHost,
    MatchClient,
    Fixed1080p,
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
        _ => None,
    }
}

/// View-model snapshot rendered by the native Overlay popup.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayRenderVm {
    pub host_platform: PlatformKind,
    pub show_button: bool,
    pub menu_open: bool,
    pub profile: QualityProfile,
    pub displays: Vec<DisplayInfo>,
    pub active_display: u8,
    pub resolution_choice: OverlayResolutionChoice,
    pub vsync_enabled: bool,
    pub relative_mouse_enabled: bool,
    pub immersive_keys_enabled: bool,
    pub audio_muted: bool,
    pub is_fullscreen: bool,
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
    pub hits: Vec<HitRegion>,
}

/// Computes single-source-of-truth DIP dimensions and hit regions for either the collapsed
/// `28×28` `V` badge or the expanded in-session Overlay Menu.
pub fn compute_overlay_layout(vm: &OverlayRenderVm) -> OverlayLayout {
    if !vm.menu_open {
        let badge = DipRect::new(0.0, 0.0, BADGE_SIZE_DIP, BADGE_SIZE_DIP);
        return OverlayLayout {
            width_dip: BADGE_SIZE_DIP,
            height_dip: BADGE_SIZE_DIP,
            stats_rect: DipRect::new(0.0, 0.0, 0.0, 0.0),
            quality_label_y: 0.0,
            monitor_label_y: 0.0,
            resolution_label_y: 0.0,
            toggles_label_y: 0.0,
            hits: vec![HitRegion {
                rect: badge,
                action: OverlayAction::ToggleMenu,
            }],
        };
    }

    let pad = 12.0f32;
    let inner_w = MENU_WIDTH_DIP - pad * 2.0;
    let mut hits = Vec::with_capacity(20);

    // Header close button (top-right inside header row: y = 10..34).
    hits.push(HitRegion {
        rect: DipRect::new(MENU_WIDTH_DIP - pad - 24.0, 10.0, 24.0, 24.0),
        action: OverlayAction::CloseMenu,
    });

    // Live stats strip.
    let stats_rect = DipRect::new(pad, 42.0, inner_w, 34.0);
    let mut y = stats_rect.y + stats_rect.h + 10.0;

    // 1. Quality segmented pills: [4G] [Auto] [Ultra]
    let quality_label_y = y;
    y += 16.0;
    let gap = 6.0f32;
    let seg3_w = (inner_w - gap * 2.0) / 3.0;
    let profiles = [
        QualityProfile::CellularLow,
        QualityProfile::Auto,
        QualityProfile::LanUltra,
    ];
    for (idx, prof) in profiles.into_iter().enumerate() {
        hits.push(HitRegion {
            rect: DipRect::new(pad + (idx as f32) * (seg3_w + gap), y, seg3_w, 26.0),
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

    // 4. Quick toggles (5 compact rows).
    let toggles_label_y = y;
    y += 16.0;
    let toggle_actions = [
        OverlayAction::ToggleVsync,
        OverlayAction::ToggleRelativeMouse,
        OverlayAction::ToggleImmersiveKeys,
        OverlayAction::ToggleAudioMute,
        OverlayAction::ToggleFullscreen,
    ];
    let row_h = 25.0f32;
    let row_gap = 4.0f32;
    for action in toggle_actions {
        hits.push(HitRegion {
            rect: DipRect::new(pad, y, inner_w, row_h),
            action,
        });
        y += row_h + row_gap;
    }
    y += 6.0;

    // 5. Action bar: [Ctrl+Alt+Del] (Windows host only) + [Disconnetti]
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

    use velox_core::abr::QualityProfile;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
        D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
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
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, IsIconic,
        IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassExW, SetCursor, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, UnregisterClassW, UpdateLayeredWindow, GWLP_USERDATA, HMENU,
        IDC_ARROW, IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
        SW_SHOWNOACTIVATE, ULW_ALPHA, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
        WM_MOUSEMOVE, WM_SETCURSOR, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_POPUP,
    };

    use super::{
        compute_overlay_layout, encode_overlay_action, hit_test_overlay, DipRect, OverlayAction,
        OverlayLayout, OverlayRenderVm, OverlayResolutionChoice, OVERLAY_MARGIN_DIP,
    };

    const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: (r as f32) / 255.0,
            g: (g as f32) / 255.0,
            b: (b as f32) / 255.0,
            a,
        }
    }

    const C_TRANSPARENT: D2D1_COLOR_F = rgba(0, 0, 0, 0.0);
    const C_BADGE_BG: D2D1_COLOR_F = rgba(0x0B, 0x11, 0x1E, 0.78);
    const C_BADGE_HOVER: D2D1_COLOR_F = rgba(0x11, 0x20, 0x36, 0.94);
    const C_BADGE_BORDER: D2D1_COLOR_F = rgba(0x22, 0xD3, 0xEE, 0.58);
    const C_PANEL_BG: D2D1_COLOR_F = rgba(0x09, 0x0F, 0x1B, 0.94);
    const C_PANEL_BORDER: D2D1_COLOR_F = rgba(0x22, 0xD3, 0xEE, 0.36);
    const C_INSET_BG: D2D1_COLOR_F = rgba(0x0F, 0x18, 0x2A, 0.92);
    const C_INSET_BORDER: D2D1_COLOR_F = rgba(0x1F, 0x31, 0x4E, 0.95);
    const C_PILL_BG: D2D1_COLOR_F = rgba(0x14, 0x20, 0x35, 0.92);
    const C_PILL_HOVER: D2D1_COLOR_F = rgba(0x1D, 0x2E, 0x4A, 0.96);
    const C_PILL_ACTIVE_BG: D2D1_COLOR_F = rgba(0x0B, 0x36, 0x47, 0.98);
    const C_PILL_ACTIVE_BORDER: D2D1_COLOR_F = rgba(0x22, 0xD3, 0xEE, 0.95);
    const C_CYAN: D2D1_COLOR_F = rgba(0x22, 0xD3, 0xEE, 1.0);
    const C_EMERALD: D2D1_COLOR_F = rgba(0x34, 0xD3, 0x99, 1.0);
    const C_AMBER: D2D1_COLOR_F = rgba(0xFB, 0xBF, 0x24, 1.0);
    const C_ROSE: D2D1_COLOR_F = rgba(0xF8, 0x71, 0x71, 1.0);
    const C_ROSE_BG: D2D1_COLOR_F = rgba(0x31, 0x14, 0x1B, 0.92);
    const C_ROSE_HOVER: D2D1_COLOR_F = rgba(0x47, 0x1C, 0x26, 0.98);
    const C_ROSE_BORDER: D2D1_COLOR_F = rgba(0x7F, 0x2D, 0x3A, 0.95);
    const C_TEXT_PRIMARY: D2D1_COLOR_F = rgba(0xF1, 0xF5, 0xF9, 1.0);
    const C_TEXT_SECONDARY: D2D1_COLOR_F = rgba(0x94, 0xA3, 0xB8, 1.0);
    const C_TEXT_MUTED: D2D1_COLOR_F = rgba(0x64, 0x74, 0x8B, 1.0);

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
        section: IDWriteTextFormat,
        stats: IDWriteTextFormat,
        pill: IDWriteTextFormat,
        row_label: IDWriteTextFormat,
        row_value: IDWriteTextFormat,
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
        for rt_type in [D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_TYPE_SOFTWARE] {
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

        unsafe fn draw_velox_mark(&self, cx: f32, cy: f32, half: f32, color: D2D1_COLOR_F) {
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
            if let Ok(brush) = self.rt.CreateSolidColorBrush(&color, None) {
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

                if !vm.menu_open {
                    let is_hot = hovered == Some(OverlayAction::ToggleMenu)
                        || pressed == Some(OverlayAction::ToggleMenu);
                    let badge = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
                    self.fill_and_stroke_rounded(
                        badge,
                        7.0,
                        if is_hot { C_BADGE_HOVER } else { C_BADGE_BG },
                        if is_hot { C_CYAN } else { C_BADGE_BORDER },
                        1.2,
                    );
                    self.draw_velox_mark(
                        layout.width_dip * 0.5,
                        layout.height_dip * 0.5,
                        7.5,
                        C_CYAN,
                    );
                } else {
                    let card = DipRect::new(0.5, 0.5, layout.width_dip - 1.0, layout.height_dip - 1.0);
                    self.fill_and_stroke_rounded(card, 12.0, C_PANEL_BG, C_PANEL_BORDER, 1.15);

                    // Header: Velox emblem + title + shortcut hint
                    self.draw_velox_mark(22.0, 22.0, 6.5, C_CYAN);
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
                    self.fill_and_stroke_rounded(
                        layout.stats_rect,
                        7.0,
                        C_INSET_BG,
                        C_INSET_BORDER,
                        1.0,
                    );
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
                        "QUALITÀ",
                        &self.formats.section,
                        DipRect::new(12.0, layout.quality_label_y, 160.0, 14.0),
                        C_TEXT_SECONDARY,
                    );
                    self.draw_text(
                        "MONITOR",
                        &self.formats.section,
                        DipRect::new(12.0, layout.monitor_label_y, 160.0, 14.0),
                        C_TEXT_SECONDARY,
                    );
                    self.draw_text(
                        "RISOLUZIONE HOST",
                        &self.formats.section,
                        DipRect::new(12.0, layout.resolution_label_y, 180.0, 14.0),
                        C_TEXT_SECONDARY,
                    );
                    self.draw_text(
                        "CONTROLLI RAPIDI",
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
                                self.draw_text(
                                    "×",
                                    &self.formats.pill,
                                    region.rect,
                                    C_TEXT_PRIMARY,
                                );
                            }
                            OverlayAction::SetProfile(prof) => {
                                let active = vm.profile == prof;
                                let label = match prof {
                                    QualityProfile::CellularLow => "4G",
                                    QualityProfile::Auto => "Auto",
                                    QualityProfile::Balanced => "Balanced",
                                    QualityProfile::LanUltra => "Ultra",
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
                                    OverlayResolutionChoice::MatchClient => "Adatta",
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
                                    if vm.audio_muted { "Muto" } else { "ON" },
                                    !vm.audio_muted,
                                    is_hover || is_press,
                                );
                            }
                            OverlayAction::ToggleFullscreen => {
                                self.draw_toggle_row(
                                    region.rect,
                                    "Finestra / Fullscreen (F11)",
                                    if vm.is_fullscreen { "Full" } else { "Finestra" },
                                    vm.is_fullscreen,
                                    is_hover || is_press,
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
                                self.draw_text(
                                    "Disconnetti",
                                    &self.formats.pill,
                                    region.rect,
                                    C_ROSE,
                                );
                            }
                            OverlayAction::ToggleMenu => {}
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
            let (bg, border, text_color) = if active {
                (C_PILL_ACTIVE_BG, C_PILL_ACTIVE_BORDER, C_CYAN)
            } else if hovered {
                (C_PILL_HOVER, C_INSET_BORDER, C_TEXT_PRIMARY)
            } else {
                (C_PILL_BG, C_INSET_BORDER, C_TEXT_SECONDARY)
            };
            self.fill_and_stroke_rounded(rect, 6.0, bg, border, 1.0);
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
            self.fill_and_stroke_rounded(rect, 6.0, bg, C_INSET_BORDER, 1.0);
            self.draw_text(
                label,
                &self.formats.row_label,
                DipRect::new(rect.x + 8.0, rect.y, rect.w - 72.0, rect.h),
                C_TEXT_PRIMARY,
            );
            self.draw_text(
                state_text,
                &self.formats.row_value,
                DipRect::new(rect.x + rect.w - 70.0, rect.y, 62.0, rect.h),
                if is_on { C_EMERALD } else { C_TEXT_SECONDARY },
            );
        }
    }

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
                let over_button = with_overlay_mut(hwnd, |st| st.hovered.is_some()).unwrap_or(false);
                let cursor_id = if over_button { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = unsafe { LoadCursorW(HINSTANCE::default(), cursor_id) } {
                    let _ = unsafe { SetCursor(cur) };
                }
                LRESULT(1)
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
            let cursor = unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW) }.unwrap_or_default();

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

        /// Repositions the overlay cleanly without repainting Direct2D (fast path on `WM_MOVE`).
        pub fn reposition(&self) {
            let owner_hidden = unsafe {
                IsIconic(self.owner_hwnd).as_bool() || !IsWindowVisible(self.owner_hwnd).as_bool()
            };
            let dpi = unsafe { GetDpiForWindow(self.owner_hwnd) }.clamp(96, 384);
            let anchor = self.compute_anchor(dpi);
            let should_show = with_overlay_mut(self.hwnd, |st| {
                st.last_anchor = anchor;
                let want_visible = !owner_hidden && (st.vm.menu_open || st.vm.show_button);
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
                    // Skip repainting the collapsed 28x28 badge on periodic stats ticks when nothing
                    // visible changed (0% CPU/GPU overhead during streaming!).
                    let menu_changed = vm.menu_open != st.vm.menu_open
                        || vm.show_button != st.vm.show_button;
                    if menu_changed || vm.menu_open {
                        if menu_changed {
                            st.hovered = None;
                            st.pressed = None;
                        }
                        if vm != st.vm || menu_changed {
                            st.vm = vm;
                            st.layout = compute_overlay_layout(&st.vm);
                            needs_repaint = true;
                        }
                    } else {
                        st.vm = vm;
                    }
                }
                st.last_anchor = anchor;

                let want_visible = !owner_hidden && (st.vm.menu_open || st.vm.show_button);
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
}

#[cfg(windows)]
pub use win_impl::NativeOverlay;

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
            profile: QualityProfile::LanUltra,
            displays,
            active_display: 0,
            resolution_choice: OverlayResolutionChoice::KeepHost,
            vsync_enabled: false,
            relative_mouse_enabled: false,
            immersive_keys_enabled: true,
            audio_muted: false,
            is_fullscreen: false,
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
                fec_active: true,
                relative_mouse: false,
                show_stats_hud: true,
            },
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
        ];
        for action in actions {
            let (wp, lp) = encode_overlay_action(action);
            assert_eq!(decode_overlay_action(wp, lp), Some(action));
        }
        assert_eq!(decode_overlay_action(0, 0), None);
        assert_eq!(decode_overlay_action(4, -1), None);
        assert_eq!(decode_overlay_action(4, 300), None);
        assert_eq!(decode_overlay_action(99, 0), None);
    }

    #[test]
    fn overlay_layout_produces_compact_badge_and_complete_menu_hit_regions() {
        let collapsed = compute_overlay_layout(&sample_vm(false, 2));
        assert_eq!(collapsed.width_dip, BADGE_SIZE_DIP);
        assert_eq!(collapsed.height_dip, BADGE_SIZE_DIP);
        assert_eq!(
            hit_test_overlay(&collapsed.hits, 14.0, 14.0),
            Some(OverlayAction::ToggleMenu)
        );
        assert_eq!(hit_test_overlay(&collapsed.hits, 40.0, 14.0), None);

        let expanded = compute_overlay_layout(&sample_vm(true, 2));
        assert_eq!(expanded.width_dip, MENU_WIDTH_DIP);
        assert!(expanded.height_dip >= 340.0 && expanded.height_dip <= 460.0);

        // Verify all key interactive controls are present and inside bounds without overlap.
        let required = [
            OverlayAction::CloseMenu,
            OverlayAction::SetProfile(QualityProfile::CellularLow),
            OverlayAction::SetProfile(QualityProfile::Auto),
            OverlayAction::SetProfile(QualityProfile::LanUltra),
            OverlayAction::SwitchDisplay(0),
            OverlayAction::SwitchDisplay(1),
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
        ];
        for action in required {
            let region = expanded
                .hits
                .iter()
                .find(|r| r.action == action)
                .unwrap_or_else(|| panic!("missing overlay hit region for {action:?}"));
            let cx = region.rect.x + region.rect.w * 0.5;
            let cy = region.rect.y + region.rect.h * 0.5;
            assert!(
                region.rect.x >= 0.0
                    && region.rect.y >= 0.0
                    && region.rect.x + region.rect.w <= expanded.width_dip
                    && region.rect.y + region.rect.h <= expanded.height_dip,
                "hit region {action:?} out of bounds: {:?}",
                region.rect
            );
            assert_eq!(hit_test_overlay(&expanded.hits, cx, cy), Some(action));
        }

        // Verify multi-row monitor layout grows cleanly when 4 monitors are connected.
        let four_monitors = compute_overlay_layout(&sample_vm(true, 4));
        assert!(four_monitors.height_dip > expanded.height_dip);
        assert!(four_monitors
            .hits
            .iter()
            .any(|r| r.action == OverlayAction::SwitchDisplay(3)));
    }
}
