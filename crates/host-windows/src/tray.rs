use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub type AccessKeySaveCallback = Arc<dyn Fn(Option<String>) -> Result<bool, String> + Send + Sync>;

/// Configuration for the native Win32 Velox Desktop Dashboard and System Tray.
#[derive(Clone)]
pub struct TrayConfig {
    pub pairing_uri: String,
    pub tailscale_uri: Option<String>,
    pub lan_ip: String,
    pub tailscale_ip: Option<String>,
    pub port: u16,
    pub pairing_code: String,
    pub cert_sha256: String,
    pub resolution: String,
    pub codec_label: String,
    pub fps: u8,
    pub elevated: bool,
    pub show_on_start: bool,
    pub config_dir: PathBuf,
    pub initial_access_key: Option<String>,
    pub on_access_key_saved: Option<AccessKeySaveCallback>,
    pub shutdown: Arc<AtomicBool>,
}

/// Handle for the background native Win32 Dashboard + System Tray thread.
pub struct TrayHandle {
    hwnd_raw: Arc<AtomicIsize>,
    connected_client: Arc<Mutex<Option<String>>>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    /// Updates the live connected-client banner in the Dashboard and triggers a UI repaint.
    pub fn set_connected_client(&self, peer_label: Option<String>) {
        if let Ok(mut guard) = self.connected_client.lock() {
            *guard = peer_label;
        }
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::SeqCst);
            if raw != 0 {
                use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

                let hwnd = HWND(raw as *mut core::ffi::c_void);
                // SAFETY: Notifies the dashboard window loop to repaint live status.
                let _ = unsafe {
                    PostMessageW(hwnd, platform::WM_VELOX_REFRESH_STATUS, WPARAM(0), LPARAM(0))
                };
            }
        }
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::SeqCst);
            if raw != 0 {
                use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

                let hwnd = HWND(raw as *mut core::ffi::c_void);
                // SAFETY: Signals the dashboard window to destroy and exit its message loop.
                let _ = unsafe { PostMessageW(hwnd, platform::WM_VELOX_QUIT, WPARAM(0), LPARAM(0)) };
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Checks if another Velox Host Dashboard window is already running; if so, brings it to the front
/// (works even when the running instance is elevated via `ChangeWindowMessageFilterEx`) and returns `true`.
pub fn activate_existing_dashboard() -> bool {
    #[cfg(windows)]
    {
        platform::activate_existing_dashboard()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Spawns the native Win32 Desktop Dashboard + System Tray thread (zero WebView).
/// Gracefully no-ops in headless/Session 0 environments.
pub fn start_tray(config: TrayConfig) -> Option<TrayHandle> {
    let hwnd_raw = Arc::new(AtomicIsize::new(0));
    let connected_client: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let hwnd_for_thread = Arc::clone(&hwnd_raw);
    let client_for_thread = Arc::clone(&connected_client);
    let shutdown = Arc::clone(&config.shutdown);

    let thread = std::thread::Builder::new()
        .name("velox-ui".to_owned())
        .spawn(move || {
            #[cfg(windows)]
            platform::run_dashboard_loop(config, hwnd_for_thread, client_for_thread);
            #[cfg(not(windows))]
            {
                let _ = (config, hwnd_for_thread, client_for_thread);
            }
        })
        .ok()?;

    Some(TrayHandle {
        hwnd_raw,
        connected_client,
        shutdown,
        thread: Some(thread),
    })
}

#[cfg(windows)]
mod platform {
    use std::cell::RefCell;
    use std::net::Ipv4Addr;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateBitmap, CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush,
        DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, RoundRect, SelectObject,
        SetBkColor, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, DIB_RGB_COLORS,
        DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_BOLD, FW_NORMAL,
        FW_SEMIBOLD, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, HPEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
        PS_SOLID, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::{
        DRAWITEMSTRUCT, EM_SETLIMITTEXT, ODS_DISABLED, ODS_SELECTED,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, ChangeWindowMessageFilterEx, CreateIconIndirect, CreatePopupMenu,
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
        FindWindowW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
        GetWindowTextLengthW, GetWindowTextW, LoadCursorW, LoadIconW, MoveWindow, PostMessageW,
        PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
        SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, UnregisterClassW,
        BS_OWNERDRAW, CBN_SELCHANGE, CBS_DROPDOWNLIST, CBS_HASSTRINGS, CB_ADDSTRING, CB_GETCURSEL,
        CB_RESETCONTENT, CB_SETCURSEL, ES_AUTOHSCROLL, GWLP_USERDATA, HICON, HMENU, ICONINFO,
        ICON_BIG, ICON_SMALL, IDC_ARROW, IDI_APPLICATION, MF_SEPARATOR, MF_STRING, MSG,
        MSGFLT_ALLOW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN,
        TPM_LEFTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
        WM_COMMAND, WM_CONTEXTMENU, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
        WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
        WM_PAINT, WM_RBUTTONUP, WM_SETFONT, WM_SETICON, WNDCLASSEXW, WS_BORDER, WS_CAPTION,
        WS_CHILD, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };

    use super::TrayConfig;
    use crate::clipboard::write_clipboard_text;

    const DASHBOARD_CLASS_NAME: &str = "VeloxHostDashboardClass";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const WM_TRAY_ICON: u32 = WM_APP + 1;
    pub(super) const WM_VELOX_SHOW_DASHBOARD: u32 = WM_APP + 2;
    pub(super) const WM_VELOX_REFRESH_STATUS: u32 = WM_APP + 3;
    pub(super) const WM_VELOX_QUIT: u32 = WM_APP + 4;

    const TRAY_ICON_ID: u32 = 1;

    // Tray & button command IDs
    const CMD_OPEN_DASHBOARD: usize = 1000;
    const CMD_COPY_TAILSCALE_URI: usize = 1001;
    const CMD_COPY_LAN_URI: usize = 1002;
    const CMD_COPY_PIN: usize = 1003;
    const CMD_SAVE_ACCESS_KEY: usize = 1004;
    const CMD_REFRESH_PEERS: usize = 1005;
    const CMD_CONNECT_CLIENT: usize = 1006;
    const CMD_HIDE_TRAY: usize = 1007;
    const CMD_EXIT: usize = 1008;

    // Input control IDs
    const ID_EDIT_ACCESS_KEY: usize = 2000;
    const ID_COMBO_PEERS: usize = 2001;
    const ID_EDIT_TARGET: usize = 2002;
    const ID_EDIT_PORT: usize = 2003;
    const ID_EDIT_PIN: usize = 2004;
    const ID_COMBO_CODEC: usize = 2005;
    const ID_COMBO_PROFILE: usize = 2006;

    // Velox Obsidian Dark Palette (COLORREF = 0x00BBGGRR)
    const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
    }

    const COL_BG: COLORREF = rgb(0x0B, 0x11, 0x1E);
    const COL_CARD: COLORREF = rgb(0x13, 0x1C, 0x2E);
    const COL_BORDER: COLORREF = rgb(0x23, 0x32, 0x4D);
    const COL_INPUT_BG: COLORREF = rgb(0x0E, 0x16, 0x26);
    const COL_TEXT_PRIMARY: COLORREF = rgb(0xF8, 0xFA, 0xFC);
    const COL_TEXT_MUTED: COLORREF = rgb(0x94, 0xA3, 0xB8);
    const COL_CYAN: COLORREF = rgb(0x06, 0xB6, 0xD4);
    const COL_CYAN_PRESSED: COLORREF = rgb(0x08, 0x91, 0xB2);
    const COL_CYAN_LIGHT: COLORREF = rgb(0x38, 0xBD, 0xF8);
    const COL_CYAN_TEXT: COLORREF = rgb(0x04, 0x13, 0x1E);
    const COL_EMERALD: COLORREF = rgb(0x34, 0xD3, 0x99);
    const COL_EMERALD_BG: COLORREF = rgb(0x06, 0x4E, 0x3B);
    const COL_AMBER: COLORREF = rgb(0xFB, 0xBF, 0x24);
    const COL_AMBER_BG: COLORREF = rgb(0x45, 0x1A, 0x03);
    const COL_ROSE: COLORREF = rgb(0xFB, 0x71, 0x85);
    const COL_BTN_SEC: COLORREF = rgb(0x1E, 0x29, 0x3B);
    const COL_BTN_SEC_PRESSED: COLORREF = rgb(0x33, 0x41, 0x55);
    const COL_BTN_DISABLED: COLORREF = rgb(0x16, 0x1F, 0x30);
    const COL_BTN_DANGER: COLORREF = rgb(0x45, 0x0A, 0x0A);
    const COL_BTN_DANGER_PRESSED: COLORREF = rgb(0x7F, 0x1D, 0x1D);
    const COL_BTN_DANGER_BORDER: COLORREF = rgb(0xDC, 0x26, 0x26);

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct PeerEntry {
        label: String,
        ip: String,
    }

    fn encode_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn scale_px(dip: i32, dpi: u32) -> i32 {
        (((dip as i64 * dpi as i64) + 48) / 96) as i32
    }

    fn rect_wh(x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }

    pub(super) fn activate_existing_dashboard() -> bool {
        let class_wide = encode_wide_null(DASHBOARD_CLASS_NAME);
        // SAFETY: Read-only Win32 window class lookup.
        let Ok(hwnd) =
            (unsafe { FindWindowW(PCWSTR::from_raw(class_wide.as_ptr()), PCWSTR::null()) })
        else {
            return false;
        };
        if hwnd.0.is_null() {
            return false;
        }
        // SAFETY: Posts our UIPI-whitelisted custom show message to the running dashboard window.
        let _ = unsafe { PostMessageW(hwnd, WM_VELOX_SHOW_DASHBOARD, WPARAM(0), LPARAM(0)) };
        true
    }

    /// Parses `tailscale status` tabular output into selectable remote peer entries.
    fn parse_tailscale_status_output(output: &str, self_ip: Option<&str>) -> Vec<PeerEntry> {
        let mut peers = Vec::new();
        for line in output.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() < 4 {
                continue;
            }
            let Ok(ip) = parts[0].parse::<Ipv4Addr>() else {
                continue;
            };
            let ip_str = ip.to_string();
            if self_ip == Some(ip_str.as_str()) {
                continue;
            }
            let host = parts[1];
            let os = parts[3];
            let status_rest = parts.get(4..).map(|s| s.join(" ")).unwrap_or_default();
            let online = !status_rest.contains("offline");
            let state_tag = if online { "online" } else { "offline" };
            let label = format!("{host}  ({ip_str})  [{os} · {state_tag}]");
            peers.push((online, PeerEntry { label, ip: ip_str }));
        }
        // Online peers first, then alphabetical by label.
        peers.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(&b.1.label)));
        peers.into_iter().map(|(_, p)| p).collect()
    }

    fn discover_tailscale_peers(self_ip: Option<&str>) -> Vec<PeerEntry> {
        let Ok(out) = Command::new("tailscale")
            .arg("status")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&out.stdout);
        parse_tailscale_status_output(&text, self_ip)
    }

    fn load_last_target(config_dir: &Path) -> Option<(String, String)> {
        let raw = std::fs::read_to_string(config_dir.join("last_target.txt")).ok()?;
        let mut lines = raw.lines();
        let host = lines.next()?.trim().to_owned();
        let port = lines
            .next()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "47984".to_owned());
        if host.is_empty() {
            None
        } else {
            Some((host, port))
        }
    }

    fn save_last_target(config_dir: &Path, target: &str, port: &str) {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return;
        }
        let safe_port = if port.trim().is_empty() {
            "47984"
        } else {
            port.trim()
        };
        let _ = std::fs::create_dir_all(config_dir);
        let _ = std::fs::write(
            config_dir.join("last_target.txt"),
            format!("{trimmed}\n{safe_port}\n"),
        );
    }

    /// Creates a crisp 32x32 custom Velox "V" icon (cyan V + emerald dot on dark navy tile).
    fn create_velox_icon() -> Option<HICON> {
        const SIZE: i32 = 32;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };

        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: Allocates a 32x32 32-bit BGRA DIB section.
        let Ok(color_bmp) = (unsafe {
            CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        }) else {
            return None;
        };
        if bits_ptr.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            }
            return None;
        }

        // SAFETY: `bits_ptr` points to `SIZE * SIZE * 4` writable bytes owned by `color_bmp`.
        let pixels = unsafe {
            std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), (SIZE * SIZE * 4) as usize)
        };
        for y in 0..SIZE {
            for x in 0..SIZE {
                let idx = ((y * SIZE + x) * 4) as usize;
                let dx = if x < 6 {
                    6 - x
                } else if x >= SIZE - 6 {
                    x - (SIZE - 7)
                } else {
                    0
                };
                let dy = if y < 6 {
                    6 - y
                } else if y >= SIZE - 6 {
                    y - (SIZE - 7)
                } else {
                    0
                };
                if dx * dx + dy * dy > 36 {
                    pixels[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                    continue;
                }

                let mut bgra = if x <= 1 || x >= SIZE - 2 || y <= 1 || y >= SIZE - 2 {
                    [0x4D, 0x32, 0x23, 0xFF]
                } else {
                    [0x2A, 0x17, 0x0F, 0xFF]
                };

                let dot_dx = x as f32 - 15.5;
                let dot_dy = y as f32 - 8.0;
                if dot_dx * dot_dx + dot_dy * dot_dy <= 6.8 {
                    bgra = [0x99, 0xD3, 0x34, 0xFF];
                } else if (11..=25).contains(&y) {
                    let t = (y - 11) as f32 / 13.0;
                    let left_x = 7.5 + t * 8.0;
                    let right_x = 23.5 - t * 8.0;
                    let fx = x as f32;
                    if (fx - left_x).abs() <= 2.1 || (fx - right_x).abs() <= 2.1 {
                        bgra = [0xF8, 0xBD, 0x38, 0xFF];
                    }
                }
                pixels[idx..idx + 4].copy_from_slice(&bgra);
            }
        }

        let mask_bytes = vec![0u8; ((SIZE * SIZE) / 8) as usize];
        // SAFETY: Creates 1bpp monochrome mask matching `SIZE x SIZE`.
        let mask_bmp: HBITMAP =
            unsafe { CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bytes.as_ptr().cast())) };
        if mask_bmp.0.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            }
            return None;
        }

        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        // SAFETY: `CreateIconIndirect` copies both bitmaps into the returned `HICON`.
        let icon = unsafe { CreateIconIndirect(&icon_info) }.ok();
        unsafe {
            let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            let _ = DeleteObject(HGDIOBJ(mask_bmp.0));
        }
        icon
    }

    struct DashboardGdi {
        font_title: HFONT,
        font_section: HFONT,
        font_body: HFONT,
        font_body_bold: HFONT,
        font_mono: HFONT,
        font_small: HFONT,
        brush_bg: HBRUSH,
        brush_card: HBRUSH,
        brush_input: HBRUSH,
        brush_emerald_bg: HBRUSH,
        brush_amber_bg: HBRUSH,
        pen_border: HPEN,
        custom_icon: Option<HICON>,
    }

    impl DashboardGdi {
        fn new(dpi: u32) -> Self {
            fn make_font(face: &str, dip_height: i32, weight: i32, dpi: u32) -> HFONT {
                let name = encode_wide_null(face);
                let mut face_buf = [0u16; 32];
                let len = name.len().min(face_buf.len());
                face_buf[..len].copy_from_slice(&name[..len]);
                // SAFETY: Standard GDI font creation; destroyed in `Drop`.
                unsafe {
                    CreateFontW(
                        -scale_px(dip_height, dpi),
                        0,
                        0,
                        0,
                        weight,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET.0 as u32,
                        OUT_DEFAULT_PRECIS.0 as u32,
                        CLIP_DEFAULT_PRECIS.0 as u32,
                        DEFAULT_QUALITY.0 as u32,
                        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                        PCWSTR::from_raw(face_buf.as_ptr()),
                    )
                }
            }

            // SAFETY: All GDI objects created below are destroyed in `Drop`.
            unsafe {
                Self {
                    font_title: make_font("Segoe UI", 24, FW_BOLD.0 as i32, dpi),
                    font_section: make_font("Segoe UI", 12, FW_BOLD.0 as i32, dpi),
                    font_body: make_font("Segoe UI", 13, FW_NORMAL.0 as i32, dpi),
                    font_body_bold: make_font("Segoe UI", 13, FW_SEMIBOLD.0 as i32, dpi),
                    font_mono: make_font("Consolas", 13, FW_BOLD.0 as i32, dpi),
                    font_small: make_font("Segoe UI", 12, FW_NORMAL.0 as i32, dpi),
                    brush_bg: CreateSolidBrush(COL_BG),
                    brush_card: CreateSolidBrush(COL_CARD),
                    brush_input: CreateSolidBrush(COL_INPUT_BG),
                    brush_emerald_bg: CreateSolidBrush(COL_EMERALD_BG),
                    brush_amber_bg: CreateSolidBrush(COL_AMBER_BG),
                    pen_border: CreatePen(PS_SOLID, 1, COL_BORDER),
                    custom_icon: create_velox_icon(),
                }
            }
        }
    }

    impl Drop for DashboardGdi {
        fn drop(&mut self) {
            unsafe {
                for obj in [
                    HGDIOBJ(self.font_title.0),
                    HGDIOBJ(self.font_section.0),
                    HGDIOBJ(self.font_body.0),
                    HGDIOBJ(self.font_body_bold.0),
                    HGDIOBJ(self.font_mono.0),
                    HGDIOBJ(self.font_small.0),
                    HGDIOBJ(self.brush_bg.0),
                    HGDIOBJ(self.brush_card.0),
                    HGDIOBJ(self.brush_input.0),
                    HGDIOBJ(self.brush_emerald_bg.0),
                    HGDIOBJ(self.brush_amber_bg.0),
                    HGDIOBJ(self.pen_border.0),
                ] {
                    if !obj.0.is_null() {
                        let _ = DeleteObject(obj);
                    }
                }
                if let Some(icon) = self.custom_icon.take() {
                    let _ = DestroyIcon(icon);
                }
            }
        }
    }

    struct ClientFeedbackState {
        message: String,
        is_err: bool,
    }

    struct DashboardState {
        dpi: u32,
        edit_access_key: HWND,
        combo_peers: HWND,
        edit_target: HWND,
        edit_port: HWND,
        edit_pin: HWND,
        combo_codec: HWND,
        combo_profile: HWND,
        peers: Vec<PeerEntry>,
        host_feedback: String,
        host_feedback_is_err: bool,
    }

    struct DashboardContext {
        config: TrayConfig,
        hwnd_slot: Arc<AtomicIsize>,
        connected_client: Arc<Mutex<Option<String>>>,
        client_feedback: Arc<Mutex<ClientFeedbackState>>,
        gdi: DashboardGdi,
        state: RefCell<DashboardState>,
    }

    struct NotifyIconGuard(NOTIFYICONDATAW);

    impl Drop for NotifyIconGuard {
        fn drop(&mut self) {
            // SAFETY: Removes tray icon from taskbar cleanly on exit.
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.0) };
        }
    }

    fn read_window_text(hwnd: HWND) -> String {
        if hwnd.0.is_null() {
            return String::new();
        }
        // SAFETY: Queries text length and copies UTF-16 string from child control.
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }

    fn set_window_text(hwnd: HWND, text: &str) {
        if hwnd.0.is_null() {
            return;
        }
        let wide = encode_wide_null(text);
        // SAFETY: Sets null-terminated UTF-16 text on child control.
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr()));
        }
    }

    fn read_combo_index(hwnd: HWND) -> i32 {
        if hwnd.0.is_null() {
            return 0;
        }
        // SAFETY: Queries current selection index from Win32 ComboBox.
        unsafe { SendMessageW(hwnd, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as i32 }
    }

    fn populate_peers_combo(combo: HWND, peers: &[PeerEntry]) {
        if combo.0.is_null() {
            return;
        }
        unsafe {
            SendMessageW(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
            let header = if peers.is_empty() {
                encode_wide_null("Nessun peer Tailscale trovato (inserisci IP sotto)")
            } else {
                encode_wide_null("Seleziona un dispositivo Tailscale...")
            };
            SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(header.as_ptr() as isize));
            for peer in peers {
                let wide = encode_wide_null(&peer.label);
                SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(wide.as_ptr() as isize));
            }
            SendMessageW(combo, CB_SETCURSEL, WPARAM(0), LPARAM(0));
        }
    }

    fn locate_client_exe() -> Option<PathBuf> {
        if let Ok(curr) = std::env::current_exe() {
            if let Some(dir) = curr.parent() {
                let sibling = dir.join("velox-client.exe");
                if sibling.is_file() {
                    return Some(sibling);
                }
            }
        }
        [
            PathBuf::from("velox-client.exe"),
            PathBuf::from(r"target\release\velox-client.exe"),
            PathBuf::from(r"target\debug\velox-client.exe"),
        ]
        .into_iter()
        .find(|candidate| candidate.is_file())
    }

    fn build_client_launch_args(
        target_raw: &str,
        port_raw: &str,
        pin_raw: &str,
        codec: &str,
        profile: &str,
    ) -> Result<Vec<String>, String> {
        let target = target_raw.trim();
        if target.is_empty() {
            return Err("Inserisci l'IP del PC/telefono o un URI velox://pair?...".to_owned());
        }

        let mut args = Vec::new();
        if target.len() >= 8 && target[..8].eq_ignore_ascii_case("velox://") {
            args.push("--pair".to_owned());
            args.push(target.to_owned());
        } else {
            let port: u16 = if port_raw.trim().is_empty() {
                47984
            } else {
                port_raw
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|&p| p > 0)
                    .ok_or_else(|| "Porta non valida (inserisci 1..65535)".to_owned())?
            };

            let endpoint = if target.starts_with('[') {
                if target.contains("]:") {
                    target.to_owned()
                } else {
                    format!("{target}:{port}")
                }
            } else if target.matches(':').count() == 1 {
                target.to_owned()
            } else if target.contains(':') {
                format!("[{target}]:{port}")
            } else {
                format!("{target}:{port}")
            };

            args.push("--connect".to_owned());
            args.push(endpoint);

            let pin = pin_raw.trim();
            if !pin.is_empty() {
                args.push("--pin".to_owned());
                args.push(pin.to_owned());
            }
        }

        args.push("--codec".to_owned());
        args.push(codec.to_owned());
        args.push("--profile".to_owned());
        args.push(profile.to_owned());
        Ok(args)
    }

    fn summarize_client_failure(raw_output: &str) -> String {
        let lower = raw_output.to_ascii_lowercase();
        if lower.contains("invalid pairing code") {
            "Connessione rifiutata: PIN o Chiave Personale errati/mancanti!".to_owned()
        } else if lower.contains("rate limited") || lower.contains("too many failed") {
            "Troppi tentativi PIN errati: attendi 30s e riprova.".to_owned()
        } else if lower.contains("timed out") || lower.contains("timeout") {
            "Timeout: dispositivo non raggiungibile (avvia Share Phone o Velox!).".to_owned()
        } else if lower.contains("connection lost") {
            "Connessione chiusa dall'host: controlla PIN/Chiave e che Share Phone sia attivo."
                .to_owned()
        } else if lower.contains("certificate") || lower.contains("fingerprint") {
            "Errore certificato TLS: verifica il TLS Pin nell'URI.".to_owned()
        } else {
            raw_output
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .map(|l| {
                    let trimmed = l.trim();
                    if trimmed.len() > 86 {
                        format!("{}...", &trimmed[..83])
                    } else {
                        trimmed.to_owned()
                    }
                })
                .unwrap_or_else(|| "Connessione fallita (controlla IP, porta e PIN).".to_owned())
        }
    }

    fn set_client_feedback(ctx: &DashboardContext, message: String, is_err: bool) {
        if let Ok(mut fb) = ctx.client_feedback.lock() {
            fb.message = message;
            fb.is_err = is_err;
        }
    }

    fn launch_client_from_ui(hwnd: HWND, ctx: &DashboardContext) {
        let (target_raw, port_raw, pin_raw, access_key_raw, codec_idx, profile_idx) = {
            let st = ctx.state.borrow();
            (
                read_window_text(st.edit_target),
                read_window_text(st.edit_port),
                read_window_text(st.edit_pin),
                read_window_text(st.edit_access_key),
                read_combo_index(st.combo_codec),
                read_combo_index(st.combo_profile),
            )
        };

        // If user left the PIN field empty but has a saved Personal Access Key, use it automatically!
        let effective_pin = if pin_raw.trim().is_empty() && access_key_raw.trim().len() >= 4 {
            access_key_raw.trim().to_owned()
        } else {
            pin_raw
        };

        let codec = if codec_idx == 1 { "hevc" } else { "h264" };
        let profile = match profile_idx {
            1 => "cellular",
            2 => "balanced",
            3 => "ultra",
            _ => "auto",
        };

        let args =
            match build_client_launch_args(&target_raw, &port_raw, &effective_pin, codec, profile)
            {
                Ok(a) => a,
                Err(msg) => {
                    set_client_feedback(ctx, msg, true);
                    return;
                }
            };

        let Some(client_exe) = locate_client_exe() else {
            set_client_feedback(
                ctx,
                "velox-client.exe non trovato accanto a Velox.exe.".to_owned(),
                true,
            );
            return;
        };

        save_last_target(&ctx.config.config_dir, &target_raw, &port_raw);

        let spawn_res = Command::new(&client_exe)
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();

        match spawn_res {
            Ok(child) => {
                set_client_feedback(
                    ctx,
                    format!("Connessione in corso verso {}...", target_raw.trim()),
                    false,
                );
                let fb_arc = Arc::clone(&ctx.client_feedback);
                let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
                let hwnd_raw = hwnd.0 as isize;
                let _ = std::thread::Builder::new()
                    .name("velox-client-watch".to_owned())
                    .spawn(move || {
                        if let Ok(output) = child.wait_with_output() {
                            if !output.status.success() {
                                let mut combined =
                                    String::from_utf8_lossy(&output.stdout).into_owned();
                                if !output.stderr.is_empty() {
                                    combined.push('\n');
                                    combined
                                        .push_str(&String::from_utf8_lossy(&output.stderr));
                                }
                                let summary = summarize_client_failure(&combined);
                                if let Ok(mut fb) = fb_arc.lock() {
                                    fb.message = summary;
                                    fb.is_err = true;
                                }
                            } else if let Ok(mut fb) = fb_arc.lock() {
                                fb.message = "Sessione client terminata.".to_owned();
                                fb.is_err = false;
                            }
                            if hwnd_slot.load(Ordering::SeqCst) == hwnd_raw && hwnd_raw != 0 {
                                let target_hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                                unsafe {
                                    let _ = PostMessageW(
                                        target_hwnd,
                                        WM_VELOX_REFRESH_STATUS,
                                        WPARAM(0),
                                        LPARAM(0),
                                    );
                                }
                            }
                        }
                    });
            }
            Err(err) => {
                set_client_feedback(ctx, format!("Errore avvio velox-client.exe: {err}"), true);
            }
        }
    }

    struct ControlSpec<'a> {
        class_name: &'a str,
        text: &'a str,
        style: WINDOW_STYLE,
        rect: RECT,
        id: usize,
        font: HFONT,
    }

    fn create_child_control(parent: HWND, hinstance: HINSTANCE, spec: ControlSpec<'_>) -> HWND {
        let cls = encode_wide_null(spec.class_name);
        let txt = encode_wide_null(spec.text);
        // SAFETY: Creates a child Win32 control inside `parent` with a valid font.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(cls.as_ptr()),
                PCWSTR::from_raw(txt.as_ptr()),
                spec.style,
                spec.rect.left,
                spec.rect.top,
                spec.rect.right - spec.rect.left,
                spec.rect.bottom - spec.rect.top,
                parent,
                HMENU(spec.id as *mut core::ffi::c_void),
                hinstance,
                None,
            )
        }
        .unwrap_or_default();
        if !hwnd.0.is_null() && !spec.font.0.is_null() {
            unsafe {
                SendMessageW(hwnd, WM_SETFONT, WPARAM(spec.font.0 as usize), LPARAM(1));
            }
        }
        hwnd
    }

    pub(super) fn run_dashboard_loop(
        config: TrayConfig,
        hwnd_slot: Arc<AtomicIsize>,
        connected_client: Arc<Mutex<Option<String>>>,
    ) {
        let Ok(hmodule) = (unsafe { GetModuleHandleW(PCWSTR::null()) }) else {
            tracing::debug!("GetModuleHandleW failed; skipping dashboard & tray");
            return;
        };
        let hinstance = HINSTANCE::from(hmodule);
        let class_name = encode_wide_null(DASHBOARD_CLASS_NAME);
        let window_title = encode_wide_null("Velox - Remote Desktop");

        let cursor = unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW) }.unwrap_or_default();
        let wnd_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(dashboard_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
            ..WNDCLASSEXW::default()
        };

        let atom = unsafe { RegisterClassExW(&wnd_class) };
        if atom == 0 {
            tracing::debug!("RegisterClassExW returned 0; skipping dashboard & tray");
            return;
        }

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };

        let hwnd = match unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(class_name.as_ptr()),
                PCWSTR::from_raw(window_title.as_ptr()),
                style,
                ((screen_w - 620) / 2).max(20),
                ((screen_h - 790) / 2).max(20),
                620,
                790,
                HWND::default(),
                HMENU::default(),
                hinstance,
                None,
            )
        } {
            Ok(h) => h,
            Err(err) => {
                tracing::debug!(error = %err, "CreateWindowExW failed (headless/Session 0); skipping UI");
                unsafe {
                    let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance);
                }
                return;
            }
        };

        let dark_mode: i32 = 1;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark_mode as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            let _ = ChangeWindowMessageFilterEx(hwnd, WM_VELOX_SHOW_DASHBOARD, MSGFLT_ALLOW, None);
        }

        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let gdi = DashboardGdi::new(dpi);

        let tray_icon = gdi.custom_icon.unwrap_or_else(|| {
            unsafe { LoadIconW(HINSTANCE::default(), IDI_APPLICATION) }.unwrap_or_default()
        });
        if !tray_icon.0.is_null() {
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    WPARAM(ICON_BIG as usize),
                    LPARAM(tray_icon.0 as isize),
                );
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    WPARAM(ICON_SMALL as usize),
                    LPARAM(tray_icon.0 as isize),
                );
            }
        }

        let s = |dip: i32| scale_px(dip, dpi);
        let win_w = s(620);
        let win_h = s(790);
        unsafe {
            let _ = MoveWindow(
                hwnd,
                ((screen_w - win_w) / 2).max(16),
                ((screen_h - win_h) / 2).max(16),
                win_w,
                win_h,
                false,
            );
        }

        // Card 1 controls (Host + Persistent Personal Access Key)
        let btn_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32);
        let edit_style =
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32);

        let btn_ts = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Copia URI Tailscale",
                style: btn_style,
                rect: rect_wh(s(408), s(168), s(156), s(30)),
                id: CMD_COPY_TAILSCALE_URI,
                font: gdi.font_body_bold,
            },
        );
        if config.tailscale_uri.is_none() && !btn_ts.0.is_null() {
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(btn_ts, false);
            }
        }
        let _btn_lan = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Copia URI LAN",
                style: btn_style,
                rect: rect_wh(s(408), s(206), s(156), s(30)),
                id: CMD_COPY_LAN_URI,
                font: gdi.font_body_bold,
            },
        );
        let _btn_pin = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Copia PIN",
                style: btn_style,
                rect: rect_wh(s(408), s(244), s(156), s(30)),
                id: CMD_COPY_PIN,
                font: gdi.font_body_bold,
            },
        );

        let initial_key_text = config.initial_access_key.as_deref().unwrap_or("");
        let edit_access_key = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "EDIT",
                text: initial_key_text,
                style: edit_style,
                rect: rect_wh(s(196), s(286), s(202), s(30)),
                id: ID_EDIT_ACCESS_KEY,
                font: gdi.font_mono,
            },
        );
        let _btn_save_key = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Salva Chiave",
                style: btn_style,
                rect: rect_wh(s(408), s(286), s(156), s(30)),
                id: CMD_SAVE_ACCESS_KEY,
                font: gdi.font_body_bold,
            },
        );

        // Card 2 controls (Tailscale Peer Picker + Client Connect)
        let combo_style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_HASSTRINGS) as u32);
        let combo_peers = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "COMBOBOX",
                text: "",
                style: combo_style,
                rect: rect_wh(s(36), s(456), s(424), s(200)),
                id: ID_COMBO_PEERS,
                font: gdi.font_body,
            },
        );
        let _btn_refresh = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Aggiorna",
                style: btn_style,
                rect: rect_wh(s(470), s(455), s(94), s(28)),
                id: CMD_REFRESH_PEERS,
                font: gdi.font_body_bold,
            },
        );

        let peers = discover_tailscale_peers(config.tailscale_ip.as_deref());
        populate_peers_combo(combo_peers, &peers);

        let (saved_target, saved_port) =
            load_last_target(&config.config_dir).unwrap_or_else(|| (String::new(), "47984".to_owned()));
        let edit_target = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "EDIT",
                text: &saved_target,
                style: edit_style,
                rect: rect_wh(s(36), s(514), s(528), s(28)),
                id: ID_EDIT_TARGET,
                font: gdi.font_mono,
            },
        );
        let edit_port = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "EDIT",
                text: &saved_port,
                style: edit_style,
                rect: rect_wh(s(36), s(568), s(96), s(28)),
                id: ID_EDIT_PORT,
                font: gdi.font_mono,
            },
        );
        let edit_pin = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "EDIT",
                text: initial_key_text,
                style: edit_style,
                rect: rect_wh(s(144), s(568), s(192), s(28)),
                id: ID_EDIT_PIN,
                font: gdi.font_mono,
            },
        );
        unsafe {
            SendMessageW(edit_access_key, EM_SETLIMITTEXT, WPARAM(64), LPARAM(0));
            SendMessageW(edit_target, EM_SETLIMITTEXT, WPARAM(1024), LPARAM(0));
            SendMessageW(edit_port, EM_SETLIMITTEXT, WPARAM(5), LPARAM(0));
            SendMessageW(edit_pin, EM_SETLIMITTEXT, WPARAM(64), LPARAM(0));
        }

        let combo_codec = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "COMBOBOX",
                text: "",
                style: combo_style,
                rect: rect_wh(s(348), s(568), s(96), s(120)),
                id: ID_COMBO_CODEC,
                font: gdi.font_body,
            },
        );
        for item in ["H.264", "HEVC"] {
            let wide = encode_wide_null(item);
            unsafe {
                SendMessageW(combo_codec, CB_ADDSTRING, WPARAM(0), LPARAM(wide.as_ptr() as isize));
            }
        }
        unsafe {
            SendMessageW(combo_codec, CB_SETCURSEL, WPARAM(0), LPARAM(0));
        }

        let combo_profile = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "COMBOBOX",
                text: "",
                style: combo_style,
                rect: rect_wh(s(454), s(568), s(110), s(140)),
                id: ID_COMBO_PROFILE,
                font: gdi.font_body,
            },
        );
        for item in ["Auto", "4G", "Balanced", "Ultra"] {
            let wide = encode_wide_null(item);
            unsafe {
                SendMessageW(
                    combo_profile,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide.as_ptr() as isize),
                );
            }
        }
        unsafe {
            SendMessageW(combo_profile, CB_SETCURSEL, WPARAM(0), LPARAM(0));
        }

        let _btn_connect = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Connetti & Avvia Streaming",
                style: btn_style,
                rect: rect_wh(s(36), s(610), s(528), s(38)),
                id: CMD_CONNECT_CLIENT,
                font: gdi.font_body_bold,
            },
        );

        // Footer buttons
        let _btn_hide = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Nascondi nel Tray",
                style: btn_style,
                rect: rect_wh(s(20), s(696), s(274), s(36)),
                id: CMD_HIDE_TRAY,
                font: gdi.font_body_bold,
            },
        );
        let _btn_exit = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Esci da Velox",
                style: btn_style,
                rect: rect_wh(s(310), s(696), s(274), s(36)),
                id: CMD_EXIT,
                font: gdi.font_body_bold,
            },
        );

        let show_on_start = config.show_on_start;
        let initial_feedback = if !config.elevated {
            "Non Admin: esegui scripts/install-host-elevated.ps1 per click su finestre Admin"
                .to_owned()
        } else if config.initial_access_key.is_some() {
            "Chiave Personale attiva: i tuoi dispositivi possono accedere senza leggere il PIN"
                .to_owned()
        } else {
            "Imposta una Chiave Personale (min 4 car.) per accedere sempre senza guardare lo schermo"
                .to_owned()
        };
        let initial_feedback_err = !config.elevated;

        let client_feedback = Arc::new(Mutex::new(ClientFeedbackState {
            message: "Su Android attiva prima 'Share Phone' -> 'Start Phone Host'".to_owned(),
            is_err: false,
        }));

        let ctx_box = Box::new(DashboardContext {
            config,
            hwnd_slot: Arc::clone(&hwnd_slot),
            connected_client,
            client_feedback,
            gdi,
            state: RefCell::new(DashboardState {
                dpi,
                edit_access_key,
                combo_peers,
                edit_target,
                edit_port,
                edit_pin,
                combo_codec,
                combo_profile,
                peers,
                host_feedback: initial_feedback,
                host_feedback_is_err: initial_feedback_err,
            }),
        });
        let ctx_ptr = std::ptr::from_ref(ctx_box.as_ref()) as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr);
        }
        hwnd_slot.store(hwnd.0 as isize, Ordering::SeqCst);

        if ctx_box.config.shutdown.load(Ordering::SeqCst) {
            if hwnd_slot.swap(0, Ordering::SeqCst) != 0 {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(hwnd);
                }
            }
            unsafe {
                let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance);
            }
            drop(ctx_box);
            return;
        }

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: tray_icon,
            ..NOTIFYICONDATAW::default()
        };
        let tooltip = encode_wide_null("Velox - Clicca per aprire la dashboard");
        let copy_len = tooltip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tooltip[..copy_len]);
        if let Some(last) = nid.szTip.last_mut() {
            *last = 0;
        }

        let _icon_guard = if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
            tracing::info!("Velox native dashboard and system tray active");
            Some(NotifyIconGuard(nid))
        } else {
            tracing::debug!("Shell_NotifyIconW(NIM_ADD) failed (headless/Session 0)");
            None
        };

        if show_on_start {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
        }

        if !ctx_box.config.shutdown.load(Ordering::SeqCst) {
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 } {
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        drop(_icon_guard);
        if hwnd_slot.swap(0, Ordering::SeqCst) != 0 {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
            }
        }
        unsafe {
            let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), hinstance);
        }
        drop(ctx_box);
    }

    unsafe fn draw_text_line(
        hdc: HDC,
        font: HFONT,
        color: COLORREF,
        text: &str,
        mut rect: RECT,
        center: bool,
    ) {
        let prev_font = SelectObject(hdc, HGDIOBJ(font.0));
        SetTextColor(hdc, color);
        SetBkMode(hdc, TRANSPARENT);
        let mut wide = encode_wide_null(text);
        let wide_len = wide.len().saturating_sub(1);
        let flags = if center {
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX
        } else {
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX
        };
        let _ = DrawTextW(hdc, &mut wide[..wide_len], &mut rect, flags);
        SelectObject(hdc, prev_font);
    }

    fn format_short_fingerprint(fp: &str) -> String {
        if fp.len() > 20 {
            format!("TLS Pin: {}...{}", &fp[..12], &fp[fp.len() - 8..])
        } else {
            format!("TLS Pin: {fp}")
        }
    }

    unsafe fn paint_dashboard(hwnd: HWND, ctx: &DashboardContext) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }

        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);
        let _ = FillRect(hdc, &client_rect, ctx.gdi.brush_bg);

        let (dpi, host_fb, host_fb_err) = {
            let st = ctx.state.borrow();
            (st.dpi, st.host_feedback.clone(), st.host_feedback_is_err)
        };
        let (client_fb, client_fb_err) = ctx
            .client_feedback
            .lock()
            .map(|g| (g.message.clone(), g.is_err))
            .unwrap_or_else(|_| (String::new(), false));
        let connected_peer = ctx
            .connected_client
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let s = |dip: i32| scale_px(dip, dpi);

        // Header
        draw_text_line(
            hdc,
            ctx.gdi.font_title,
            COL_TEXT_PRIMARY,
            "Velox",
            rect_wh(s(22), s(14), s(180), s(30)),
            false,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Remote Desktop Nativo  |  QUIC TLS 1.3  |  Zero WebView",
            rect_wh(s(22), s(46), s(380), s(18)),
            false,
        );

        // Elevation Badge (top-right)
        let badge_brush = if ctx.config.elevated {
            ctx.gdi.brush_emerald_bg
        } else {
            ctx.gdi.brush_amber_bg
        };
        let badge_text_col = if ctx.config.elevated {
            COL_EMERALD
        } else {
            COL_AMBER
        };
        let badge_label = if ctx.config.elevated {
            "ADMIN · UIPI OK"
        } else {
            "NON ADMIN"
        };
        let prev_brush = SelectObject(hdc, HGDIOBJ(badge_brush.0));
        let prev_pen = SelectObject(hdc, HGDIOBJ(ctx.gdi.pen_border.0));
        let _ = RoundRect(hdc, s(442), s(18), s(584), s(46), s(10), s(10));
        draw_text_line(
            hdc,
            ctx.gdi.font_section,
            badge_text_col,
            badge_label,
            rect_wh(s(442), s(18), s(142), s(28)),
            true,
        );

        // Card 1: Questo PC (Host Attivo)
        SelectObject(hdc, HGDIOBJ(ctx.gdi.brush_card.0));
        let _ = RoundRect(hdc, s(20), s(74), s(584), s(382), s(14), s(14));

        draw_text_line(
            hdc,
            ctx.gdi.font_section,
            COL_CYAN_LIGHT,
            "QUESTO PC (HOST ATTIVO)",
            rect_wh(s(36), s(88), s(260), s(20)),
            false,
        );
        let spec_str = format!(
            "{}  |  {}  |  {} FPS",
            ctx.config.resolution, ctx.config.codec_label, ctx.config.fps
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            &spec_str,
            rect_wh(s(338), s(88), s(228), s(20)),
            false,
        );

        let (peer_text, peer_col) = match connected_peer {
            Some(peer) => (format!("● Connesso: {peer}"), COL_EMERALD),
            None => (
                format!("● In ascolto su porta UDP {}", ctx.config.port),
                COL_TEXT_PRIMARY,
            ),
        };
        draw_text_line(
            hdc,
            ctx.gdi.font_body_bold,
            peer_col,
            &peer_text,
            rect_wh(s(36), s(114), s(520), s(22)),
            false,
        );
        let short_fp = format_short_fingerprint(&ctx.config.cert_sha256);
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            &short_fp,
            rect_wh(s(36), s(138), s(520), s(18)),
            false,
        );

        // Tailscale row
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Tailscale (4G / Remoto):",
            rect_wh(s(36), s(168), s(154), s(30)),
            false,
        );
        let ts_val = ctx
            .config
            .tailscale_ip
            .as_deref()
            .map(|ip| format!("{ip}:{}", ctx.config.port))
            .unwrap_or_else(|| "Non rilevato".to_owned());
        draw_text_line(
            hdc,
            ctx.gdi.font_mono,
            if ctx.config.tailscale_ip.is_some() {
                COL_EMERALD
            } else {
                COL_TEXT_MUTED
            },
            &ts_val,
            rect_wh(s(196), s(168), s(202), s(30)),
            false,
        );

        // LAN row
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "LAN (Wi-Fi Casa):",
            rect_wh(s(36), s(206), s(154), s(30)),
            false,
        );
        let lan_val = format!("{}:{}", ctx.config.lan_ip, ctx.config.port);
        draw_text_line(
            hdc,
            ctx.gdi.font_mono,
            COL_TEXT_PRIMARY,
            &lan_val,
            rect_wh(s(196), s(206), s(202), s(30)),
            false,
        );

        // PIN row
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "PIN Monouso:",
            rect_wh(s(36), s(244), s(154), s(30)),
            false,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_mono,
            COL_CYAN_LIGHT,
            &ctx.config.pairing_code,
            rect_wh(s(196), s(244), s(202), s(30)),
            false,
        );

        // Persistent Personal Access Key row
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Chiave Personale (fissa):",
            rect_wh(s(36), s(286), s(154), s(30)),
            false,
        );

        // Host feedback line
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            if host_fb_err { COL_AMBER } else { COL_EMERALD },
            &host_fb,
            rect_wh(s(36), s(336), s(530), s(28)),
            false,
        );

        // Card 2: Connetti a un altro PC o Smartphone Android
        SelectObject(hdc, HGDIOBJ(ctx.gdi.brush_card.0));
        let _ = RoundRect(hdc, s(20), s(398), s(584), s(682), s(14), s(14));

        draw_text_line(
            hdc,
            ctx.gdi.font_section,
            COL_CYAN_LIGHT,
            "CONNETTI A UN ALTRO PC O TELEFONO ANDROID",
            rect_wh(s(36), s(412), s(500), s(20)),
            false,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Dispositivi Tailscale (seleziona per compilare subito l'IP):",
            rect_wh(s(36), s(436), s(520), s(18)),
            false,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "IP Host (LAN / Tailscale) oppure incolla URI velox://pair?...",
            rect_wh(s(36), s(494), s(520), s(18)),
            false,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Porta",
            rect_wh(s(36), s(548), s(96), s(18)),
            false,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "PIN o Chiave Personale",
            rect_wh(s(144), s(548), s(192), s(18)),
            false,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Codec",
            rect_wh(s(348), s(548), s(96), s(18)),
            false,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Profilo",
            rect_wh(s(454), s(548), s(110), s(18)),
            false,
        );

        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            if client_fb_err { COL_ROSE } else { COL_EMERALD },
            &client_fb,
            rect_wh(s(36), s(654), s(528), s(22)),
            false,
        );

        SelectObject(hdc, prev_pen);
        SelectObject(hdc, prev_brush);
        let _ = EndPaint(hwnd, &ps);
    }

    unsafe fn draw_owner_button(dis: &DRAWITEMSTRUCT, ctx: &DashboardContext) {
        let cmd_id = dis.CtlID as usize;
        let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
        let disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;

        let (bg_col, border_col, text_col) = if disabled {
            (COL_BTN_DISABLED, COL_BORDER, COL_TEXT_MUTED)
        } else {
            match cmd_id {
                CMD_CONNECT_CLIENT => (
                    if pressed { COL_CYAN_PRESSED } else { COL_CYAN },
                    COL_CYAN,
                    COL_CYAN_TEXT,
                ),
                CMD_EXIT => (
                    if pressed { COL_BTN_DANGER_PRESSED } else { COL_BTN_DANGER },
                    COL_BTN_DANGER_BORDER,
                    COL_ROSE,
                ),
                _ => (
                    if pressed { COL_BTN_SEC_PRESSED } else { COL_BTN_SEC },
                    COL_BORDER,
                    COL_TEXT_PRIMARY,
                ),
            }
        };

        let parent_brush = match cmd_id {
            CMD_HIDE_TRAY | CMD_EXIT => ctx.gdi.brush_bg,
            _ => ctx.gdi.brush_card,
        };
        let _ = FillRect(dis.hDC, &dis.rcItem, parent_brush);

        let brush = CreateSolidBrush(bg_col);
        let pen = CreatePen(PS_SOLID, 1, border_col);
        let prev_brush = SelectObject(dis.hDC, HGDIOBJ(brush.0));
        let prev_pen = SelectObject(dis.hDC, HGDIOBJ(pen.0));
        let dpi = ctx.state.borrow().dpi;
        let radius = scale_px(8, dpi);
        let _ = RoundRect(
            dis.hDC,
            dis.rcItem.left,
            dis.rcItem.top,
            dis.rcItem.right,
            dis.rcItem.bottom,
            radius,
            radius,
        );
        SelectObject(dis.hDC, prev_pen);
        SelectObject(dis.hDC, prev_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));

        let label = read_window_text(dis.hwndItem);
        draw_text_line(
            dis.hDC,
            ctx.gdi.font_body_bold,
            text_col,
            &label,
            dis.rcItem,
            true,
        );
    }

    unsafe fn show_dashboard_window(hwnd: HWND) {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn show_context_menu(hwnd: HWND, ctx: &DashboardContext) {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let label_open = encode_wide_null("Apri Velox Dashboard");
        let label_ts = encode_wide_null("Copia URI Tailscale (4G)");
        let label_lan = encode_wide_null("Copia URI LAN (Wi-Fi)");
        let label_pin = encode_wide_null("Copia PIN Monouso");
        let label_exit = encode_wide_null("Esci da Velox");

        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_OPEN_DASHBOARD,
            PCWSTR::from_raw(label_open.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        if ctx.config.tailscale_uri.is_some() {
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_COPY_TAILSCALE_URI,
                PCWSTR::from_raw(label_ts.as_ptr()),
            );
        }
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_COPY_LAN_URI,
            PCWSTR::from_raw(label_lan.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_COPY_PIN,
            PCWSTR::from_raw(label_pin.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_EXIT,
            PCWSTR::from_raw(label_exit.as_ptr()),
        );

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }

    unsafe extern "system" fn dashboard_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const DashboardContext;

        match msg {
            WM_TRAY_ICON => {
                let event = lparam.0 as u32;
                if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                    show_dashboard_window(hwnd);
                } else if (event == WM_RBUTTONUP || event == WM_CONTEXTMENU) && !ptr.is_null() {
                    show_context_menu(hwnd, &*ptr);
                }
                LRESULT(0)
            }
            WM_VELOX_SHOW_DASHBOARD => {
                show_dashboard_window(hwnd);
                LRESULT(0)
            }
            WM_VELOX_REFRESH_STATUS => {
                let _ = InvalidateRect(hwnd, None, false);
                LRESULT(0)
            }
            WM_VELOX_QUIT => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_PAINT => {
                if !ptr.is_null() {
                    paint_dashboard(hwnd, &*ptr);
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DRAWITEM => {
                if !ptr.is_null() && lparam.0 != 0 {
                    let dis = &*(lparam.0 as *const DRAWITEMSTRUCT);
                    draw_owner_button(dis, &*ptr);
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                    SetTextColor(hdc, COL_TEXT_PRIMARY);
                    SetBkColor(hdc, COL_INPUT_BG);
                    return LRESULT(ctx.gdi.brush_input.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                    SetTextColor(hdc, COL_TEXT_PRIMARY);
                    SetBkColor(hdc, COL_CARD);
                    return LRESULT(ctx.gdi.brush_card.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_COMMAND => {
                let cmd = wparam.0 & 0xFFFF;
                let notif = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if cmd == ID_COMBO_PEERS && notif == CBN_SELCHANGE {
                        let (sel, edit_target, peer_ip) = {
                            let st = ctx.state.borrow();
                            let sel = read_combo_index(st.combo_peers);
                            let ip = if sel > 0 {
                                st.peers.get((sel - 1) as usize).map(|p| p.ip.clone())
                            } else {
                                None
                            };
                            (sel, st.edit_target, ip)
                        };
                        if sel > 0 {
                            if let Some(ip) = peer_ip {
                                set_window_text(edit_target, &ip);
                                set_client_feedback(
                                    ctx,
                                    format!("Selezionato {ip} — premi 'Connetti & Avvia Streaming'"),
                                    false,
                                );
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    match cmd {
                        CMD_OPEN_DASHBOARD => show_dashboard_window(hwnd),
                        CMD_COPY_TAILSCALE_URI => {
                            if let Some(ref uri) = ctx.config.tailscale_uri {
                                let ok = write_clipboard_text(uri);
                                let mut st = ctx.state.borrow_mut();
                                st.host_feedback = if ok {
                                    "URI Tailscale copiato negli appunti!".to_owned()
                                } else {
                                    "Impossibile scrivere negli appunti Windows.".to_owned()
                                };
                                st.host_feedback_is_err = !ok;
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        CMD_COPY_LAN_URI => {
                            let ok = write_clipboard_text(&ctx.config.pairing_uri);
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = if ok {
                                "URI LAN copiato negli appunti!".to_owned()
                            } else {
                                "Impossibile scrivere negli appunti Windows.".to_owned()
                            };
                            st.host_feedback_is_err = !ok;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_COPY_PIN => {
                            let ok = write_clipboard_text(&ctx.config.pairing_code);
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = if ok {
                                format!("PIN {} copiato negli appunti!", ctx.config.pairing_code)
                            } else {
                                "Impossibile scrivere negli appunti Windows.".to_owned()
                            };
                            st.host_feedback_is_err = !ok;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_SAVE_ACCESS_KEY => {
                            let (raw_key, edit_pin) = {
                                let st = ctx.state.borrow();
                                (read_window_text(st.edit_access_key), st.edit_pin)
                            };
                            let trimmed = raw_key.trim().to_owned();
                            if !trimmed.is_empty() && trimmed.len() < 4 {
                                let mut st = ctx.state.borrow_mut();
                                st.host_feedback =
                                    "La Chiave Personale deve avere almeno 4 caratteri (o vuota per disattivare)."
                                        .to_owned();
                                st.host_feedback_is_err = true;
                            } else if let Some(ref cb) = ctx.config.on_access_key_saved {
                                let opt = if trimmed.is_empty() {
                                    None
                                } else {
                                    Some(trimmed.clone())
                                };
                                match cb(opt) {
                                    Ok(true) => {
                                        if read_window_text(edit_pin).trim().is_empty() {
                                            set_window_text(edit_pin, &trimmed);
                                        }
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback =
                                            "Chiave Personale salvata! Usala su Android/PC per accesso diretto sempre."
                                                .to_owned();
                                        st.host_feedback_is_err = false;
                                    }
                                    Ok(false) => {
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback =
                                            "Chiave Personale rimossa (attivo solo il PIN monouso)."
                                                .to_owned();
                                        st.host_feedback_is_err = false;
                                    }
                                    Err(err) => {
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback = format!("Errore salvataggio chiave: {err}");
                                        st.host_feedback_is_err = true;
                                    }
                                }
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_REFRESH_PEERS => {
                            let fresh = discover_tailscale_peers(ctx.config.tailscale_ip.as_deref());
                            let count = fresh.len();
                            {
                                let mut st = ctx.state.borrow_mut();
                                populate_peers_combo(st.combo_peers, &fresh);
                                st.peers = fresh;
                            }
                            set_client_feedback(
                                ctx,
                                format!("Lista Tailscale aggiornata: {count} dispositivi trovati."),
                                false,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_CONNECT_CLIENT => {
                            launch_client_from_ui(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_HIDE_TRAY => {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                        }
                        CMD_EXIT => {
                            tracing::info!("Exit requested from Velox Desktop UI / tray");
                            ctx.hwnd_slot.store(0, Ordering::SeqCst);
                            ctx.config.shutdown.store(true, Ordering::SeqCst);
                            let _ = DestroyWindow(hwnd);
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            }
            WM_DESTROY => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    ctx.hwnd_slot.store(0, Ordering::SeqCst);
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{
            build_client_launch_args, parse_tailscale_status_output, summarize_client_failure,
        };

        #[test]
        fn builds_pair_uri_and_manual_connect_args_cleanly() {
            let uri_args = build_client_launch_args(
                "velox://pair?host=100.70.188.79&port=47984&fp=abc&code=1234",
                "47984",
                "",
                "h264",
                "cellular",
            )
            .expect("uri args");
            assert_eq!(
                uri_args,
                vec![
                    "--pair",
                    "velox://pair?host=100.70.188.79&port=47984&fp=abc&code=1234",
                    "--codec",
                    "h264",
                    "--profile",
                    "cellular",
                ]
            );

            let manual_args =
                build_client_launch_args("100.123.217.67", "47984", "MyKey123", "hevc", "auto")
                    .expect("manual args");
            assert_eq!(
                manual_args,
                vec![
                    "--connect",
                    "100.123.217.67:47984",
                    "--pin",
                    "MyKey123",
                    "--codec",
                    "hevc",
                    "--profile",
                    "auto",
                ]
            );

            assert!(build_client_launch_args("   ", "47984", "", "h264", "auto").is_err());
            assert!(
                build_client_launch_args("192.168.1.5", "99999", "", "h264", "auto").is_err()
            );
        }

        #[test]
        fn parses_tailscale_status_peers_excluding_self_and_sorting_online_first() {
            let sample = "\
100.70.188.79   cosmin-fisso   user@  windows  -
100.69.245.104  poco-x6        user@  android  offline, last seen 3d ago
100.123.217.67  cosmin-pixel   user@  android  active; direct 1.2.3.4:44253
";
            let peers = parse_tailscale_status_output(sample, Some("100.70.188.79"));
            assert_eq!(peers.len(), 2);
            assert_eq!(peers[0].ip, "100.123.217.67");
            assert!(peers[0].label.contains("online"));
            assert_eq!(peers[1].ip, "100.69.245.104");
            assert!(peers[1].label.contains("offline"));
        }

        #[test]
        fn summarizes_pairing_and_timeout_failures_clearly() {
            assert!(summarize_client_failure("ERROR: invalid pairing code").contains("PIN"));
            assert!(summarize_client_failure("handshake timed out").contains("Timeout"));
        }
    }
}
