//! Native Win32 + Direct2D floating session indicator badge displayed on the controlled PC
//! whenever a remote peer is actively controlling or observing this machine.
//!
//! - Compact pill at top-center of the primary monitor (`Controllato da <Nome>` / `Osservato da <Nome>`)
//!   with an inline 1-click `Kick` pill using `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
//!   so it never steals focus.
//! - Clicking the pill expands a glass details card showing **Nome PC**, **Indirizzo IP**,
//!   **Posizione** (LAN / Tailscale / Geo-IP for public WAN), access mode, and 1-click
//!   **Kick ospite** / **Kick & Blocca (5m)** buttons.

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
    use std::sync::OnceLock;

    use windows::core::{w, PCWSTR};
    use windows::Foundation::Numerics::Matrix3x2;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
        D2D_POINT_2F, D2D_RECT_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory,
        ID2D1LinearGradientBrush, ID2D1SolidColorBrush, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
        D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
        D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
        D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
        DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING,
        DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateRoundRectRgn, DeleteDC,
        DeleteObject, EndPaint, InvalidateRect, SelectObject, SetWindowRgn, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, PAINTSTRUCT, SRCCOPY,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::WM_MOUSELEAVE;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetSystemMetrics,
        GetWindowLongPtrW, LoadCursorW, RegisterClassExW, SetCursor, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, IDC_HAND,
        SM_CXSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE,
        WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY,
        WM_PAINT, WM_SETCURSOR, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP,
    };

    use crate::i18n::tr;

    use super::{
        hit_test_badge, BadgeClickAction, BadgeDisconnectCallback, BadgeRect,
        RemoteSessionBadgeInfo, BADGE_CARD_H, BADGE_CARD_W, BADGE_PILL_H, BADGE_PILL_W,
        RECT_CARD_CLOSE, RECT_CARD_KICK, RECT_CARD_KICK_BLOCK, RECT_PILL_KICK,
    };

    const MA_NOACTIVATE: isize = 3;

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

    // Obsidian Glass Studio palette (`#0B1324` frosted surface + specular top-rim + WCAG AA+ text)
    const C_BG: D2D1_COLOR_F = rgb(0x0B, 0x13, 0x24);
    const C_BG_TOP: D2D1_COLOR_F = rgb(0x10, 0x1B, 0x33);
    const C_BG_BOT: D2D1_COLOR_F = rgb(0x08, 0x0E, 0x1C);
    const C_BG_HOVER_TOP: D2D1_COLOR_F = rgb(0x15, 0x24, 0x42);
    const C_BG_HOVER_BOT: D2D1_COLOR_F = rgb(0x0C, 0x16, 0x2B);
    const C_PANEL_INSET: D2D1_COLOR_F = rgb(0x07, 0x0D, 0x19);
    const C_BORDER: D2D1_COLOR_F = rgb(0x1E, 0x2E, 0x4A);
    const C_BORDER_HOVER: D2D1_COLOR_F = rgb(0x28, 0x45, 0x6E);
    const C_DIVIDER: D2D1_COLOR_F = rgba(0x1E, 0x2E, 0x4A, 0.72);
    const C_CLOSE_HOVER: D2D1_COLOR_F = rgb(0x1A, 0x28, 0x44);

    const C_CYAN: D2D1_COLOR_F = rgb(0x00, 0xD4, 0xFF);
    const C_CYAN_BRIGHT: D2D1_COLOR_F = rgb(0x67, 0xE8, 0xF9);
    const C_EMERALD: D2D1_COLOR_F = rgb(0x34, 0xD3, 0x99);
    const C_AMBER: D2D1_COLOR_F = rgb(0xFB, 0xBF, 0x24);

    const C_ROSE: D2D1_COLOR_F = rgb(0xFD, 0xA4, 0xAF);
    const C_ROSE_BG: D2D1_COLOR_F = rgb(0x2C, 0x11, 0x1C);
    const C_ROSE_BG_HOV: D2D1_COLOR_F = rgb(0x45, 0x17, 0x27);
    const C_ROSE_BORDER: D2D1_COLOR_F = rgb(0x88, 0x29, 0x3E);
    const C_ROSE_BORDER_HOV: D2D1_COLOR_F = rgb(0xFB, 0x71, 0x85);

    const C_CRIMSON_TOP: D2D1_COLOR_F = rgb(0xB9, 0x1C, 0x1C);
    const C_CRIMSON_BOT: D2D1_COLOR_F = rgb(0x99, 0x1B, 0x1B);
    const C_CRIMSON_HOV_TOP: D2D1_COLOR_F = rgb(0xDC, 0x26, 0x26);
    const C_CRIMSON_HOV_BOT: D2D1_COLOR_F = rgb(0xB9, 0x1C, 0x1C);
    const C_CRIMSON_BORDER: D2D1_COLOR_F = rgb(0xF8, 0x71, 0x71);

    const C_TEXT_PRIMARY: D2D1_COLOR_F = rgb(0xF8, 0xFA, 0xFC);
    const C_TEXT_MUTED: D2D1_COLOR_F = rgb(0x94, 0xA3, 0xB8);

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
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                ..Default::default()
            };
            let rt = unsafe { d2d_factory.CreateDCRenderTarget(&props) }.ok()?;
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
                        w!("it-IT"),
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
                    11.0,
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
                    12.5,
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

        unsafe fn ensure_dib(&mut self, screen_dc: HDC, w: i32, h: i32) -> Option<HDC> {
            if w <= 0 || h <= 0 {
                return None;
            }
            if !self.mem_dc.is_invalid() && self.buf_w == w && self.buf_h == h {
                return Some(self.mem_dc);
            }
            self.release_dib();
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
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
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }

        unsafe fn draw_top_rim(&self, x0: f32, x1: f32, y: f32, peak_alpha: f32) {
            if x1 <= x0 + 4.0 {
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

        unsafe fn draw_live_dot(&self, cx: f32, cy: f32, color: D2D1_COLOR_F) {
            self.brush.SetColor(&D2D1_COLOR_F { a: 0.18, ..color });
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 7.5,
                    radiusY: 7.5,
                },
                &self.brush,
            );
            self.brush.SetColor(&D2D1_COLOR_F { a: 0.34, ..color });
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 5.5,
                    radiusY: 5.5,
                },
                &self.brush,
            );
            self.brush.SetColor(&color);
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 3.8,
                    radiusY: 3.8,
                },
                &self.brush,
            );
        }

        unsafe fn paint(&mut self, args: &BadgePaintArgs<'_>) {
            let screen_dc = args.screen_dc;
            let px_w = args.px_w;
            let px_h = args.px_h;
            let dpi = args.dpi;
            let info = args.info;
            let expanded = args.expanded;
            let hovered = args.hovered;
            let hover_kick = args.hover_kick;
            let hover_kick_block = args.hover_kick_block;
            let hover_close = args.hover_close;
            let Some(mem_dc) = self.ensure_dib(screen_dc, px_w, px_h) else {
                return;
            };
            let bind_rc = RECT {
                left: 0,
                top: 0,
                right: px_w,
                bottom: px_h,
            };
            if self.rt.BindDC(mem_dc, &bind_rc).is_err() {
                return;
            }

            let scale = (dpi as f32) / 96.0;
            self.rt.BeginDraw();
            self.rt.SetTransform(&Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: 0.0,
                M32: 0.0,
            });
            self.rt.Clear(Some(&C_BG));

            let accent = if info.view_only { C_AMBER } else { C_CYAN };
            let dot_color = if info.view_only { C_AMBER } else { C_EMERALD };

            if !expanded {
                let outer_rc = D2D_RECT_F {
                    left: 1.0,
                    top: 1.0,
                    right: BADGE_PILL_W - 1.0,
                    bottom: BADGE_PILL_H - 1.0,
                };
                let rr = D2D1_ROUNDED_RECT {
                    rect: outer_rc,
                    radiusX: 16.0,
                    radiusY: 16.0,
                };
                let (top_c, bot_c) = if hovered {
                    (C_BG_HOVER_TOP, C_BG_HOVER_BOT)
                } else {
                    (C_BG_TOP, C_BG_BOT)
                };
                if let Some(grad) = vertical_gradient(&self.rt, outer_rc, top_c, bot_c) {
                    self.rt.FillRoundedRectangle(&rr, &grad);
                } else {
                    self.brush.SetColor(&C_BG);
                    self.rt.FillRoundedRectangle(&rr, &self.brush);
                }
                // Specular 1px glass top-rim highlight
                self.draw_top_rim(16.0, BADGE_PILL_W - 16.0, 2.0, if hovered { 0.22 } else { 0.16 });

                let pill_border = if hovered {
                    D2D1_COLOR_F { a: 0.85, ..accent }
                } else {
                    D2D1_COLOR_F { a: 0.55, ..accent }
                };
                self.brush.SetColor(&pill_border);
                self.rt.DrawRoundedRectangle(&rr, &self.brush, 1.25, None);

                self.draw_live_dot(17.0, 17.0, dot_color);

                self.draw_text(
                    &info.pill_text(),
                    &self.fmt_pill,
                    BadgeRect::new(29.0, 2.0, 205.0, 30.0),
                    C_TEXT_PRIMARY,
                );
                self.draw_text(
                    "▾",
                    &self.fmt_btn,
                    BadgeRect::new(234.0, 2.0, 18.0, 30.0),
                    if hovered { C_CYAN_BRIGHT } else { accent },
                );

                // Inline 1-click `Kick` pill button right on the collapsed floating badge.
                let kick_rc = D2D_RECT_F {
                    left: RECT_PILL_KICK.x,
                    top: RECT_PILL_KICK.y,
                    right: RECT_PILL_KICK.x + RECT_PILL_KICK.w,
                    bottom: RECT_PILL_KICK.y + RECT_PILL_KICK.h,
                };
                let pill_kick_rr = D2D1_ROUNDED_RECT {
                    rect: kick_rc,
                    radiusX: 11.0,
                    radiusY: 11.0,
                };
                if hover_kick {
                    if let Some(grad) =
                        vertical_gradient(&self.rt, kick_rc, C_CRIMSON_HOV_TOP, C_CRIMSON_HOV_BOT)
                    {
                        self.rt.FillRoundedRectangle(&pill_kick_rr, &grad);
                    } else {
                        self.brush.SetColor(&C_CRIMSON_HOV_TOP);
                        self.rt.FillRoundedRectangle(&pill_kick_rr, &self.brush);
                    }
                } else {
                    self.brush.SetColor(&C_ROSE_BG);
                    self.rt.FillRoundedRectangle(&pill_kick_rr, &self.brush);
                }
                self.draw_top_rim(
                    RECT_PILL_KICK.x + 8.0,
                    RECT_PILL_KICK.x + RECT_PILL_KICK.w - 8.0,
                    RECT_PILL_KICK.y + 1.0,
                    if hover_kick { 0.24 } else { 0.12 },
                );
                self.brush.SetColor(if hover_kick {
                    &C_CRIMSON_BORDER
                } else {
                    &C_ROSE_BORDER
                });
                self.rt
                    .DrawRoundedRectangle(&pill_kick_rr, &self.brush, 1.0, None);
                self.draw_text(
                    "Kick",
                    &self.fmt_btn,
                    RECT_PILL_KICK,
                    if hover_kick { C_TEXT_PRIMARY } else { C_ROSE },
                );
            } else {
                let outer_rc = D2D_RECT_F {
                    left: 1.0,
                    top: 1.0,
                    right: BADGE_CARD_W - 1.0,
                    bottom: BADGE_CARD_H - 1.0,
                };
                let rr = D2D1_ROUNDED_RECT {
                    rect: outer_rc,
                    radiusX: 14.0,
                    radiusY: 14.0,
                };
                if let Some(grad) = vertical_gradient(&self.rt, outer_rc, C_BG_TOP, C_BG_BOT) {
                    self.rt.FillRoundedRectangle(&rr, &grad);
                } else {
                    self.brush.SetColor(&C_BG);
                    self.rt.FillRoundedRectangle(&rr, &self.brush);
                }

                // Soft tinted glass header sheen
                let hdr_sheen = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 2.0,
                        top: 2.0,
                        right: BADGE_CARD_W - 2.0,
                        bottom: 40.0,
                    },
                    radiusX: 13.0,
                    radiusY: 13.0,
                };
                self.brush.SetColor(&D2D1_COLOR_F { a: 0.06, ..accent });
                self.rt.FillRoundedRectangle(&hdr_sheen, &self.brush);

                // Specular 1px top-rim highlight
                self.draw_top_rim(16.0, BADGE_CARD_W - 16.0, 2.0, 0.20);

                // Crisp Obsidian Glass outer border with subtle accent tint
                self.brush.SetColor(&C_BORDER_HOVER);
                self.rt.DrawRoundedRectangle(&rr, &self.brush, 1.25, None);
                self.brush.SetColor(&D2D1_COLOR_F { a: 0.50, ..accent });
                self.rt.DrawRoundedRectangle(&rr, &self.brush, 1.0, None);

                // Header
                self.draw_live_dot(19.0, 22.0, dot_color);
                let header_title = if info.view_only {
                    tr("OSSERVAZIONE REMOTA ATTIVA")
                } else {
                    tr("CONTROLLO REMOTO ATTIVO")
                };
                self.draw_text(
                    header_title,
                    &self.fmt_header,
                    BadgeRect::new(32.0, 11.0, 260.0, 22.0),
                    if info.view_only { C_AMBER } else { C_CYAN_BRIGHT },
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
                    self.brush.SetColor(&C_CLOSE_HOVER);
                    self.rt.FillRoundedRectangle(&close_rr, &self.brush);
                    self.brush.SetColor(&C_BORDER_HOVER);
                    self.rt.DrawRoundedRectangle(&close_rr, &self.brush, 1.0, None);
                }
                self.draw_text(
                    "×",
                    &self.fmt_btn,
                    RECT_CARD_CLOSE,
                    if hover_close {
                        C_TEXT_PRIMARY
                    } else {
                        C_TEXT_MUTED
                    },
                );

                // Header divider
                self.brush.SetColor(&C_DIVIDER);
                self.rt.DrawLine(
                    D2D_POINT_2F { x: 14.0, y: 40.0 },
                    D2D_POINT_2F {
                        x: BADGE_CARD_W - 14.0,
                        y: 40.0,
                    },
                    &self.brush,
                    1.0,
                    None,
                );

                // Recessed Obsidian details well (`Nome PC`, `Indirizzo IP`, `Posizione`, `Modalità`)
                let well_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 14.0,
                        top: 46.0,
                        right: BADGE_CARD_W - 14.0,
                        bottom: 148.0,
                    },
                    radiusX: 10.0,
                    radiusY: 10.0,
                };
                self.brush.SetColor(&C_PANEL_INSET);
                self.rt.FillRoundedRectangle(&well_rr, &self.brush);
                self.brush.SetColor(&C_BORDER);
                self.rt.DrawRoundedRectangle(&well_rr, &self.brush, 1.0, None);

                let rows = [
                    (tr("Nome PC"), info.device_display(), false),
                    (tr("Indirizzo IP"), info.client_ip.clone(), true),
                    (tr("Posizione"), info.location.clone(), false),
                    (
                        tr("Modalità"),
                        if info.view_only {
                            tr("Solo osservazione").to_owned()
                        } else {
                            tr("Controllo completo").to_owned()
                        },
                        false,
                    ),
                ];
                for (idx, (label, value, mono)) in rows.iter().enumerate() {
                    let y = 49.0 + (idx as f32) * 24.5;
                    if idx > 0 {
                        self.brush.SetColor(&rgba(0x1E, 0x2E, 0x4A, 0.50));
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
                        BadgeRect::new(22.0, y, 82.0, 22.0),
                        C_TEXT_MUTED,
                    );
                    self.draw_text(
                        value,
                        if *mono { &self.fmt_mono } else { &self.fmt_value },
                        BadgeRect::new(106.0, y, 208.0, 22.0),
                        if *mono { C_CYAN_BRIGHT } else { C_TEXT_PRIMARY },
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
                self.brush
                    .SetColor(if hover_kick { &C_ROSE_BG_HOV } else { &C_ROSE_BG });
                self.rt.FillRoundedRectangle(&kick_rr, &self.brush);
                self.draw_top_rim(
                    RECT_CARD_KICK.x + 8.0,
                    RECT_CARD_KICK.x + RECT_CARD_KICK.w - 8.0,
                    RECT_CARD_KICK.y + 1.0,
                    if hover_kick { 0.18 } else { 0.11 },
                );
                self.brush.SetColor(if hover_kick {
                    &C_ROSE_BORDER_HOV
                } else {
                    &C_ROSE_BORDER
                });
                self.rt.DrawRoundedRectangle(&kick_rr, &self.brush, 1.05, None);
                self.draw_text(
                    tr("Kick ospite"),
                    &self.fmt_btn,
                    RECT_CARD_KICK,
                    if hover_kick { C_TEXT_PRIMARY } else { C_ROSE },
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
                    (C_CRIMSON_HOV_TOP, C_CRIMSON_HOV_BOT)
                } else {
                    (C_CRIMSON_TOP, C_CRIMSON_BOT)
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
                    if hover_kick_block { 0.28 } else { 0.20 },
                );
                self.brush.SetColor(&C_CRIMSON_BORDER);
                self.rt.DrawRoundedRectangle(&block_rr, &self.brush, 1.1, None);
                self.draw_text(
                    tr("Kick & Blocca (5m)"),
                    &self.fmt_btn,
                    RECT_CARD_KICK_BLOCK,
                    C_TEXT_PRIMARY,
                );
            }

            let _ = self.rt.EndDraw(None, None);
            let _ = BitBlt(screen_dc, 0, 0, px_w, px_h, mem_dc, 0, 0, SRCCOPY);
        }
    }

    impl Drop for BadgeGfx {
        fn drop(&mut self) {
            unsafe { self.release_dib() };
        }
    }

    struct BadgePaintArgs<'a> {
        screen_dc: HDC,
        px_w: i32,
        px_h: i32,
        dpi: u32,
        info: &'a RemoteSessionBadgeInfo,
        expanded: bool,
        hovered: bool,
        hover_kick: bool,
        hover_kick_block: bool,
        hover_close: bool,
    }

    struct BadgeState {
        info: Option<RemoteSessionBadgeInfo>,
        expanded: bool,
        hovered: bool,
        hover_kick: bool,
        hover_kick_block: bool,
        hover_close: bool,
        mouse_tracked: bool,
        gfx: Option<BadgeGfx>,
        on_disconnect: BadgeDisconnectCallback,
    }

    /// Floating topmost non-activating session indicator badge for the controlled Windows PC.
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
                    style: CS_HREDRAW | CS_VREDRAW,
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
                expanded: false,
                hovered: false,
                hover_kick: false,
                hover_kick_block: false,
                hover_close: false,
                mouse_tracked: false,
                gfx: BadgeGfx::new(),
                on_disconnect,
            }));
            let state_ptr = Box::into_raw(state);

            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("VeloxSessionBadgeWnd"),
                    w!("Velox Session Indicator"),
                    WS_POPUP,
                    0,
                    0,
                    BADGE_PILL_W as i32,
                    BADGE_PILL_H as i32,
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
            let ptr = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) } as *const RefCell<BadgeState>;
            if ptr.is_null() {
                return;
            }
            // SAFETY: `ptr` lives until `WM_NCDESTROY`.
            let cell = unsafe { &*ptr };
            let (changed, show_now, expanded) = {
                let mut st = cell.borrow_mut();
                if st.info == info {
                    return;
                }
                let was_some = st.info.is_some();
                let is_some = info.is_some();
                st.info = info;
                if !is_some || !was_some {
                    st.expanded = false;
                    st.hovered = false;
                    st.hover_kick = false;
                    st.hover_kick_block = false;
                    st.hover_close = false;
                }
                (true, is_some, st.expanded)
            };
            if !changed {
                return;
            }
            unsafe {
                if show_now {
                    apply_badge_geometry(self.hwnd, expanded);
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    let _ = InvalidateRect(self.hwnd, None, false);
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

    unsafe fn apply_badge_geometry(hwnd: HWND, expanded: bool) {
        let dpi = badge_dpi(hwnd);
        let scale = (dpi as f32) / 96.0;
        let dip_w = if expanded { BADGE_CARD_W } else { BADGE_PILL_W };
        let dip_h = if expanded { BADGE_CARD_H } else { BADGE_PILL_H };
        let px_w = (dip_w * scale).round() as i32;
        let px_h = (dip_h * scale).round() as i32;
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(px_w);
        let x = ((screen_w - px_w) / 2).max(8);
        let y = (10.0 * scale).round() as i32;

        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            px_w,
            px_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let radius_px = if expanded {
            (28.0 * scale).round() as i32
        } else {
            (32.0 * scale).round() as i32
        };
        let rgn = CreateRoundRectRgn(0, 0, px_w + 1, px_h + 1, radius_px, radius_px);
        if !rgn.is_invalid() {
            // Ownership of `rgn` transfers to the OS on success.
            if SetWindowRgn(hwnd, rgn, true) == 0 {
                let _ = DeleteObject(rgn);
            }
        }
    }

    unsafe extern "system" fn badge_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<BadgeState>;
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE),
            WM_ERASEBKGND => LRESULT(1),
            WM_SETCURSOR => {
                if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                    let _ = SetCursor(cur);
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_MOUSEMOVE if !ptr.is_null() => {
                let cell = &*ptr;
                let dpi = badge_dpi(hwnd);
                let scale = (dpi as f32) / 96.0;
                let lx = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                let mut need_repaint = false;
                {
                    let mut st = cell.borrow_mut();
                    if !st.mouse_tracked {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        st.mouse_tracked = true;
                    }
                    let new_hov_kick = if st.expanded {
                        RECT_CARD_KICK.contains(lx, ly)
                    } else {
                        RECT_PILL_KICK.contains(lx, ly)
                    };
                    let new_hov_block = st.expanded && RECT_CARD_KICK_BLOCK.contains(lx, ly);
                    let new_hov_close = st.expanded && RECT_CARD_CLOSE.contains(lx, ly);
                    if !st.hovered
                        || st.hover_kick != new_hov_kick
                        || st.hover_kick_block != new_hov_block
                        || st.hover_close != new_hov_close
                    {
                        st.hovered = true;
                        st.hover_kick = new_hov_kick;
                        st.hover_kick_block = new_hov_block;
                        st.hover_close = new_hov_close;
                        need_repaint = true;
                    }
                }
                if need_repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE if !ptr.is_null() => {
                let cell = &*ptr;
                {
                    let mut st = cell.borrow_mut();
                    st.mouse_tracked = false;
                    st.hovered = false;
                    st.hover_kick = false;
                    st.hover_kick_block = false;
                    st.hover_close = false;
                }
                let _ = InvalidateRect(hwnd, None, false);
                LRESULT(0)
            }
            WM_LBUTTONUP if !ptr.is_null() => {
                let cell = &*ptr;
                let dpi = badge_dpi(hwnd);
                let scale = (dpi as f32) / 96.0;
                let lx = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
                let (action, disconnect_cb) = {
                    let mut st = cell.borrow_mut();
                    let act = hit_test_badge(st.expanded, lx, ly);
                    match act {
                        BadgeClickAction::ToggleExpand => {
                            st.expanded = true;
                            st.hover_kick = false;
                            st.hover_kick_block = false;
                            st.hover_close = false;
                            (act, None)
                        }
                        BadgeClickAction::Collapse => {
                            st.expanded = false;
                            st.hover_kick = false;
                            st.hover_kick_block = false;
                            st.hover_close = false;
                            (act, None)
                        }
                        BadgeClickAction::Kick(_) => {
                            st.expanded = false;
                            st.hover_kick = false;
                            st.hover_kick_block = false;
                            st.hover_close = false;
                            (act, Some(std::sync::Arc::clone(&st.on_disconnect)))
                        }
                    }
                };
                match action {
                    BadgeClickAction::ToggleExpand => {
                        apply_badge_geometry(hwnd, true);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    BadgeClickAction::Collapse => {
                        apply_badge_geometry(hwnd, false);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    BadgeClickAction::Kick(mode) => {
                        apply_badge_geometry(hwnd, false);
                        let _ = InvalidateRect(hwnd, None, false);
                        if let Some(cb) = disconnect_cb {
                            cb(mode);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_PAINT if !ptr.is_null() => {
                let cell = &*ptr;
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let dpi = badge_dpi(hwnd);
                {
                    let mut st = cell.borrow_mut();
                    let info_opt = st.info.clone();
                    let expanded = st.expanded;
                    let hovered = st.hovered;
                    let hover_kick = st.hover_kick;
                    let hover_kick_block = st.hover_kick_block;
                    let hover_close = st.hover_close;
                    if let (Some(info), Some(gfx)) = (info_opt.as_ref(), st.gfx.as_mut()) {
                        gfx.paint(&BadgePaintArgs {
                            screen_dc: hdc,
                            px_w: rc.right - rc.left,
                            px_h: rc.bottom - rc.top,
                            dpi,
                            info,
                            expanded,
                            hovered,
                            hover_kick,
                            hover_kick_block,
                            hover_close,
                        });
                    }
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_NCDESTROY => {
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
        }
        // Collapsed pill: left area toggles expand, right `Kick` button kicks immediately.
        assert_eq!(hit_test_badge(false, 40.0, 15.0), BadgeClickAction::ToggleExpand);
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
        assert_eq!(hit_test_badge(true, 310.0, 18.0), BadgeClickAction::Collapse);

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
            client_names: vec![
                "Alice".to_owned(),
                "Bob".to_owned(),
                "Pixel".to_owned(),
            ],
            ..info
        };
        assert_eq!(multi.pill_text(), "3 connessi (Alice, Bob, Pixel)");
        assert_eq!(multi.device_display(), "3 ospiti: Alice, Bob, Pixel");
    }
}
