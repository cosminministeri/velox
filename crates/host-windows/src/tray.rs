use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Parsed entry from `tailscale status` shared between the desktop tray UI and UDP discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscalePeer {
    pub name: String,
    pub ip: String,
    pub os: String,
    pub online: bool,
}

/// Parses `tailscale status` stdout into structured peers, excluding `self_ip` and sorting
/// online peers first.
pub fn parse_tailscale_status_peers(output: &str, self_ip: Option<&str>) -> Vec<TailscalePeer> {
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
        let name = parts[1].to_owned();
        let os = parts[3].to_owned();
        let status_rest = parts.get(4..).map(|s| s.join(" ")).unwrap_or_default();
        let online = !status_rest.to_ascii_lowercase().contains("offline");
        peers.push(TailscalePeer {
            name,
            ip: ip_str,
            os,
            online,
        });
    }
    peers.sort_by(|a, b| {
        b.online
            .cmp(&a.online)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.ip.cmp(&b.ip))
    });
    peers
}

#[cfg(windows)]
fn resolve_tailscale_exe() -> PathBuf {
    for env_key in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
            let candidate = Path::new(&base).join("Tailscale").join("tailscale.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from("tailscale.exe")
}

#[cfg(not(windows))]
fn resolve_tailscale_exe() -> PathBuf {
    PathBuf::from("tailscale")
}

/// Executes `tailscale status` with a bounded 2-second timeout without flashing a console window.
pub fn discover_tailscale_status_peers(self_ip: Option<&str>) -> Vec<TailscalePeer> {
    const TAILSCALE_STATUS_TIMEOUT: Duration = Duration::from_secs(2);

    let exe = resolve_tailscale_exe();
    let mut cmd = Command::new(&exe);
    cmd.arg("status")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(platform::CREATE_NO_WINDOW);
    }
    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let Some(mut stdout_pipe) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Vec::new();
    };

    // Drain stdout concurrently on a helper thread so the child can never block on a full pipe.
    let reader = std::thread::spawn(move || {
        use std::io::Read as _;
        let mut buf = Vec::with_capacity(2048);
        let _ = stdout_pipe.by_ref().take(64 * 1024).read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + TAILSCALE_STATUS_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let bytes = reader.join().unwrap_or_default();
    if !status.is_some_and(|st| st.success()) {
        return Vec::new();
    }
    parse_tailscale_status_peers(&String::from_utf8_lossy(&bytes), self_ip)
}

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
    pub resolution: String,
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
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
        WAIT_OBJECT_0, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateBitmap, CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush,
        DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, RoundRect, SelectObject,
        SetBkColor, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, DIB_RGB_COLORS,
        DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_BOLD,
        FW_NORMAL, FW_SEMIBOLD, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, HPEN, OUT_DEFAULT_PRECIS,
        PAINTSTRUCT, PS_SOLID, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    use windows::Win32::UI::Controls::{
        DRAWITEMSTRUCT, EM_SETLIMITTEXT, ODS_DISABLED, ODS_SELECTED,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, ChangeWindowMessageFilterEx, CreateIconIndirect, CreatePopupMenu,
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
        FindWindowW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow, LoadCursorW,
        LoadIconW, MoveWindow,
        PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage,
        UnregisterClassW,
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
    use crate::updater::{
        check_for_update, download_and_launch_updater, is_readable_file, AvailableUpdate,
        APP_VERSION,
    };

    const DASHBOARD_CLASS_NAME: &str = "VeloxHostDashboardClass";
    const APP_VERSION_TAG: &str = "v0.4.1";
    const WINDOW_TITLE: &str = "Velox v0.4.1";
    pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const WM_TRAY_ICON: u32 = WM_APP + 1;
    pub(super) const WM_VELOX_SHOW_DASHBOARD: u32 = WM_APP + 2;
    pub(super) const WM_VELOX_REFRESH_STATUS: u32 = WM_APP + 3;
    pub(super) const WM_VELOX_QUIT: u32 = WM_APP + 4;
    const WM_VELOX_UPDATE_EVENT: u32 = WM_APP + 5;

    const TRAY_ICON_ID: u32 = 1;

    // Tray & button command IDs
    const CMD_OPEN_DASHBOARD: usize = 1000;
    const CMD_COPY_PRIMARY_URI: usize = 1001;
    const CMD_COPY_LAN_URI: usize = 1002;
    const CMD_COPY_PIN: usize = 1003;
    const CMD_SAVE_ACCESS_KEY: usize = 1004;
    const CMD_REFRESH_PEERS: usize = 1005;
    const CMD_CONNECT_CLIENT: usize = 1006;
    const CMD_HIDE_TRAY: usize = 1007;
    const CMD_EXIT: usize = 1008;
    const CMD_CHECK_OR_APPLY_UPDATE: usize = 1009;

    // Input control IDs
    const ID_EDIT_ACCESS_KEY: usize = 2000;
    const ID_COMBO_PEERS: usize = 2001;
    const ID_EDIT_TARGET: usize = 2002;
    const ID_EDIT_PIN: usize = 2003;
    const ID_COMBO_PROFILE: usize = 2004;

    // Velox Obsidian Minimal Palette (COLORREF = 0x00BBGGRR)
    const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
    }

    const COL_BG: COLORREF = rgb(0x0B, 0x0F, 0x17);
    const COL_CARD: COLORREF = rgb(0x11, 0x18, 0x27);
    const COL_BORDER: COLORREF = rgb(0x22, 0x30, 0x47);
    const COL_INPUT_BG: COLORREF = rgb(0x0B, 0x12, 0x20);
    const COL_TEXT_PRIMARY: COLORREF = rgb(0xF1, 0xF5, 0xF9);
    const COL_TEXT_MUTED: COLORREF = rgb(0x94, 0xA3, 0xB8);
    const COL_CYAN: COLORREF = rgb(0x22, 0xD3, 0xEE);
    const COL_CYAN_PRESSED: COLORREF = rgb(0x06, 0xB6, 0xD4);
    const COL_CYAN_TEXT: COLORREF = rgb(0x04, 0x1A, 0x21);
    const COL_EMERALD: COLORREF = rgb(0x34, 0xD3, 0x99);
    const COL_EMERALD_BG: COLORREF = rgb(0x0A, 0x29, 0x22);
    const COL_AMBER: COLORREF = rgb(0xFB, 0xBF, 0x24);
    const COL_AMBER_BG: COLORREF = rgb(0x2B, 0x20, 0x09);
    const COL_ROSE: COLORREF = rgb(0xF8, 0x71, 0x71);
    const COL_BTN_SEC: COLORREF = rgb(0x1B, 0x26, 0x3B);
    const COL_BTN_SEC_PRESSED: COLORREF = rgb(0x26, 0x33, 0x4A);
    const COL_BTN_DISABLED: COLORREF = rgb(0x14, 0x1D, 0x2D);
    const COL_BTN_DANGER: COLORREF = rgb(0x2E, 0x12, 0x17);
    const COL_BTN_DANGER_PRESSED: COLORREF = rgb(0x5E, 0x1F, 0x27);
    const COL_BTN_DANGER_BORDER: COLORREF = rgb(0x99, 0x1B, 0x1B);

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct PeerEntry {
        label: String,
        ip: String,
    }

    #[derive(Clone, Copy)]
    enum TextAlign {
        Left,
        Center,
        Right,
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

    struct ProcessHandleGuard(HANDLE);

    impl Drop for ProcessHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub(super) fn parse_velox_window_version(title: &str) -> (u32, u32, u32) {
        let trimmed = title.trim();
        let Some(rest) = trimmed
            .strip_prefix("Velox v")
            .or_else(|| trimmed.strip_prefix("Velox V"))
        else {
            return (0, 0, 0);
        };
        crate::updater::parse_semver(rest).unwrap_or((0, 0, 0))
    }

    pub(super) fn activate_existing_dashboard() -> bool {
        let class_wide = encode_wide_null(DASHBOARD_CLASS_NAME);
        let Ok(hwnd) =
            (unsafe { FindWindowW(PCWSTR::from_raw(class_wide.as_ptr()), PCWSTR::null()) })
        else {
            return false;
        };
        if hwnd.0.is_null() {
            return false;
        }

        let existing_title = read_window_text(hwnd);
        let existing_ver = parse_velox_window_version(&existing_title);
        let current_ver = parse_velox_window_version(WINDOW_TITLE);
        // Never kill a same-version or newer Velox instance; focus it directly.
        if existing_ver >= current_ver {
            let _ = unsafe { PostMessageW(hwnd, WM_VELOX_SHOW_DASHBOARD, WPARAM(0), LPARAM(0)) };
            return true;
        }

        // Resolve owning PID before requesting exit so we can wait deterministically for full
        // process teardown (guaranteeing UDP 47984 is closed before this new version binds).
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        let proc_guard = if pid != 0 {
            unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }
                .ok()
                .map(ProcessHandleGuard)
        } else {
            None
        };

        tracing::info!(
            existing_title = %existing_title,
            target_title = WINDOW_TITLE,
            pid,
            "older Velox instance detected; requesting deterministic handover"
        );
        let posted_cmd =
            unsafe { PostMessageW(hwnd, WM_COMMAND, WPARAM(CMD_EXIT), LPARAM(0)) }.is_ok();
        let posted_quit =
            unsafe { PostMessageW(hwnd, WM_VELOX_QUIT, WPARAM(0), LPARAM(0)) }.is_ok();

        if posted_cmd || posted_quit {
            if let Some(guard) = proc_guard {
                let wait_res = unsafe { WaitForSingleObject(guard.0, 3_000) };
                if wait_res == WAIT_OBJECT_0 {
                    return false;
                }
            } else {
                for _ in 0..30 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    if !unsafe { IsWindow(hwnd).as_bool() } {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        return false;
                    }
                }
            }
        }

        tracing::warn!(
            existing_title = %existing_title,
            "older Velox instance did not exit (likely running elevated as Administrator); focusing existing window to avoid port collision"
        );
        let _ = unsafe { PostMessageW(hwnd, WM_VELOX_SHOW_DASHBOARD, WPARAM(0), LPARAM(0)) };
        true
    }

    fn format_peer_entry(peer: super::TailscalePeer) -> PeerEntry {
        let dot = if peer.online { "●" } else { "○" };
        let label = format!("{dot} {} ({}) · {}", peer.name, peer.ip, peer.os);
        PeerEntry {
            label,
            ip: peer.ip,
        }
    }

    #[cfg(test)]
    fn parse_tailscale_status_output(output: &str, self_ip: Option<&str>) -> Vec<PeerEntry> {
        super::parse_tailscale_status_peers(output, self_ip)
            .into_iter()
            .map(format_peer_entry)
            .collect()
    }

    fn discover_tailscale_peers(self_ip: Option<&str>) -> Vec<PeerEntry> {
        super::discover_tailscale_status_peers(self_ip)
            .into_iter()
            .map(format_peer_entry)
            .collect()
    }

    fn load_last_target(config_dir: &Path) -> Option<String> {
        let raw = std::fs::read_to_string(config_dir.join("last_target.txt")).ok()?;
        let host = raw.lines().next()?.trim().to_owned();
        if host.is_empty() { None } else { Some(host) }
    }

    fn save_last_target(config_dir: &Path, target: &str) {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return;
        }
        let _ = std::fs::create_dir_all(config_dir);
        let _ = std::fs::write(config_dir.join("last_target.txt"), format!("{trimmed}\n"));
    }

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
                    [0x47, 0x30, 0x22, 0xFF]
                } else {
                    [0x27, 0x18, 0x11, 0xFF]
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
                        bgra = [0xEE, 0xD3, 0x22, 0xFF];
                    }
                }
                pixels[idx..idx + 4].copy_from_slice(&bgra);
            }
        }

        let mask_bytes = vec![0u8; ((SIZE * SIZE) / 8) as usize];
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
        font_ip: HFONT,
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

            unsafe {
                Self {
                    font_title: make_font("Segoe UI", 24, FW_BOLD.0 as i32, dpi),
                    font_section: make_font("Segoe UI", 11, FW_BOLD.0 as i32, dpi),
                    font_body: make_font("Segoe UI", 13, FW_NORMAL.0 as i32, dpi),
                    font_body_bold: make_font("Segoe UI", 13, FW_SEMIBOLD.0 as i32, dpi),
                    font_ip: make_font("Consolas", 18, FW_BOLD.0 as i32, dpi),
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
                    HGDIOBJ(self.font_ip.0),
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

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum UpdateBusy {
        Idle,
        Checking,
        Downloading,
    }

    struct UpdateUiState {
        busy: UpdateBusy,
        available_update: Option<AvailableUpdate>,
        show_check_result_feedback: bool,
        pending_feedback: Option<(String, bool)>,
        pending_shutdown_for_apply: bool,
    }

    struct DashboardState {
        dpi: u32,
        btn_update: HWND,
        edit_access_key: HWND,
        combo_peers: HWND,
        edit_target: HWND,
        edit_pin: HWND,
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
        update_ui: Arc<Mutex<UpdateUiState>>,
        gdi: DashboardGdi,
        state: RefCell<DashboardState>,
    }

    struct NotifyIconGuard(NOTIFYICONDATAW);

    impl Drop for NotifyIconGuard {
        fn drop(&mut self) {
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.0) };
        }
    }

    fn read_window_text(hwnd: HWND) -> String {
        if hwnd.0.is_null() {
            return String::new();
        }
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
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR::from_raw(wide.as_ptr()));
        }
    }

    fn read_combo_index(hwnd: HWND) -> i32 {
        if hwnd.0.is_null() {
            return 0;
        }
        unsafe { SendMessageW(hwnd, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as i32 }
    }

    fn populate_peers_combo(combo: HWND, peers: &[PeerEntry]) {
        if combo.0.is_null() {
            return;
        }
        unsafe {
            SendMessageW(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
            let header = if peers.is_empty() {
                encode_wide_null("Nessun dispositivo Tailscale rilevato")
            } else {
                encode_wide_null("Scegli un dispositivo Tailscale...")
            };
            SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(header.as_ptr() as isize));
            for peer in peers {
                let wide = encode_wide_null(&peer.label);
                SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(wide.as_ptr() as isize));
            }
            SendMessageW(combo, CB_SETCURSEL, WPARAM(0), LPARAM(0));
        }
    }

    fn resolve_viewer_command(args: Vec<String>) -> Option<(PathBuf, Vec<String>)> {
        if let Ok(curr) = std::env::current_exe() {
            if is_readable_file(&curr) {
                let mut embedded_args = Vec::with_capacity(args.len() + 1);
                embedded_args.push("--viewer".to_owned());
                embedded_args.extend(args);
                return Some((curr, embedded_args));
            }
        }
        [
            PathBuf::from("velox-client.exe"),
            PathBuf::from(r"target\release\velox-client.exe"),
            PathBuf::from(r"target\debug\velox-client.exe"),
        ]
        .into_iter()
        .find(|candidate| is_readable_file(candidate))
        .map(|exe| (exe, args))
    }

    fn extract_host_ip_from_target(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() >= 8 && trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"velox://") {
            return None;
        }
        let host = if let Some(rest) = trimmed.strip_prefix('[') {
            rest.split(']').next()?
        } else if trimmed.matches(':').count() == 1 {
            trimmed.split(':').next()?
        } else {
            trimmed
        };
        host.parse::<std::net::IpAddr>().ok().map(|ip| ip.to_string())
    }

    fn build_client_launch_args(
        target_raw: &str,
        pin_raw: &str,
        profile: &str,
    ) -> Result<Vec<String>, String> {
        let target = target_raw.trim();
        if target.is_empty() {
            return Err("Inserisci l'IP o seleziona un dispositivo.".to_owned());
        }

        let mut args = Vec::new();
        if target.len() >= 8 && target[..8].eq_ignore_ascii_case("velox://") {
            args.push("--pair".to_owned());
            args.push(target.to_owned());
        } else {
            let endpoint = if target.starts_with('[') {
                if target.contains("]:") {
                    target.to_owned()
                } else {
                    format!("{target}:47984")
                }
            } else if target.matches(':').count() == 1 {
                target.to_owned()
            } else if target.contains(':') {
                format!("[{target}]:47984")
            } else {
                format!("{target}:47984")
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
        args.push("h264".to_owned());
        args.push("--profile".to_owned());
        args.push(profile.to_owned());
        Ok(args)
    }

    fn summarize_client_failure(raw_output: &str) -> String {
        let lower = raw_output.to_ascii_lowercase();
        if lower.contains("invalid pairing code") {
            "PIN o Chiave errati: controlla la Chiave Personale.".to_owned()
        } else if lower.contains("rate limited") || lower.contains("too many failed") {
            "Troppi tentativi: attendi 30 secondi e riprova.".to_owned()
        } else if lower.contains("timed out") || lower.contains("timeout") {
            "Non raggiungibile: apri 'Condividi' sul dispositivo.".to_owned()
        } else if lower.contains("connection lost") {
            "Connessione chiusa: verifica Chiave/PIN e Condividi.".to_owned()
        } else {
            "Connessione fallita: verifica IP e Chiave/PIN.".to_owned()
        }
    }

    fn set_client_feedback(ctx: &DashboardContext, message: String, is_err: bool) {
        if let Ok(mut fb) = ctx.client_feedback.lock() {
            fb.message = message;
            fb.is_err = is_err;
        }
    }

    fn post_update_event_if_alive(hwnd_slot: &AtomicIsize, hwnd_raw: isize) -> bool {
        if hwnd_slot.load(Ordering::SeqCst) == hwnd_raw && hwnd_raw != 0 {
            let target_hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            return unsafe {
                PostMessageW(target_hwnd, WM_VELOX_UPDATE_EVENT, WPARAM(0), LPARAM(0))
            }
            .is_ok();
        }
        false
    }

    fn format_update_pill_label(busy: UpdateBusy, available_ver: Option<&str>) -> String {
        match busy {
            UpdateBusy::Checking => "Controllo...".to_owned(),
            UpdateBusy::Downloading => "Download...".to_owned(),
            UpdateBusy::Idle => match available_ver {
                Some(ver) => format!("⬆ v{}", ver.trim_start_matches(['v', 'V'])),
                None => "Aggiorna".to_owned(),
            },
        }
    }

    unsafe fn sync_update_button_ui(hwnd: HWND, ctx: &DashboardContext) {
        let (busy, available_ver, pending_feedback, should_shutdown) = {
            let Ok(mut guard) = ctx.update_ui.lock() else {
                return;
            };
            (
                guard.busy,
                guard.available_update.as_ref().map(|u| u.version.clone()),
                guard.pending_feedback.take(),
                guard.pending_shutdown_for_apply,
            )
        };

        let btn_update = {
            let mut st = ctx.state.borrow_mut();
            if let Some((msg, is_err)) = pending_feedback {
                st.host_feedback = msg;
                st.host_feedback_is_err = is_err;
            }
            st.btn_update
        };

        let label = format_update_pill_label(busy, available_ver.as_deref());
        let enabled = busy == UpdateBusy::Idle && !should_shutdown;
        set_window_text(btn_update, &label);
        if !btn_update.0.is_null() {
            let _ = EnableWindow(btn_update, enabled);
            let _ = InvalidateRect(btn_update, None, false);
        }
        let _ = InvalidateRect(hwnd, None, false);

        if should_shutdown {
            tracing::info!("Shutting down Velox to apply staged update");
            ctx.hwnd_slot.store(0, Ordering::SeqCst);
            ctx.config.shutdown.store(true, Ordering::SeqCst);
            let _ = DestroyWindow(hwnd);
        }
    }

    fn spawn_background_update_check(
        hwnd: HWND,
        ctx: &DashboardContext,
        manual: bool,
        initial_delay: Duration,
    ) {
        if manual {
            let Ok(mut guard) = ctx.update_ui.lock() else {
                return;
            };
            if guard.busy != UpdateBusy::Idle {
                return;
            }
            guard.busy = UpdateBusy::Checking;
            guard.show_check_result_feedback = true;
            drop(guard);

            let btn_update = {
                let mut st = ctx.state.borrow_mut();
                st.host_feedback = "Controllo aggiornamenti...".to_owned();
                st.host_feedback_is_err = false;
                st.btn_update
            };
            set_window_text(btn_update, "Controllo...");
            unsafe {
                if !btn_update.0.is_null() {
                    let _ = EnableWindow(btn_update, false);
                    let _ = InvalidateRect(btn_update, None, false);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
        }

        let candidate_ips: Vec<String> = {
            let st = ctx.state.borrow();
            let mut ips = Vec::with_capacity(9);
            let typed_target = read_window_text(st.edit_target);
            if let Some(ip) = extract_host_ip_from_target(&typed_target) {
                ips.push(ip);
            }
            for peer in st.peers.iter().take(8) {
                if !ips.iter().any(|existing| existing == &peer.ip) {
                    ips.push(peer.ip.clone());
                }
            }
            ips
        };
        let config_dir = ctx.config.config_dir.clone();
        let self_ts_ip = ctx.config.tailscale_ip.clone();
        let shutdown = Arc::clone(&ctx.config.shutdown);
        let update_ui = Arc::clone(&ctx.update_ui);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;

        let spawn_res = std::thread::Builder::new()
            .name("velox-upd-check".to_owned())
            .spawn(move || {
                if !initial_delay.is_zero() {
                    let mut remaining = initial_delay;
                    while !remaining.is_zero() {
                        if shutdown.load(Ordering::Relaxed) {
                            return;
                        }
                        let step = remaining.min(Duration::from_millis(200));
                        std::thread::sleep(step);
                        remaining = remaining.saturating_sub(step);
                    }
                    if shutdown.load(Ordering::Relaxed) {
                        return;
                    }
                }

                if !manual {
                    let Ok(mut guard) = update_ui.lock() else {
                        return;
                    };
                    if guard.busy != UpdateBusy::Idle || guard.available_update.is_some() {
                        return;
                    }
                    guard.busy = UpdateBusy::Checking;
                    guard.show_check_result_feedback = false;
                }

                let mut peers_to_probe = candidate_ips;
                if peers_to_probe.is_empty() && !shutdown.load(Ordering::Relaxed) {
                    peers_to_probe = super::discover_tailscale_status_peers(self_ts_ip.as_deref())
                        .into_iter()
                        .take(8)
                        .map(|p| p.ip)
                        .collect();
                }

                if shutdown.load(Ordering::Relaxed) {
                    if let Ok(mut guard) = update_ui.lock() {
                        guard.busy = UpdateBusy::Idle;
                        guard.show_check_result_feedback = false;
                    }
                    return;
                }

                let res = check_for_update(&config_dir, &peers_to_probe);
                if let Ok(mut guard) = update_ui.lock() {
                    let show_feedback = manual || guard.show_check_result_feedback;
                    guard.busy = UpdateBusy::Idle;
                    guard.show_check_result_feedback = false;
                    match res {
                        Ok(Some(upd)) => {
                            let clean_ver =
                                upd.version.trim_start_matches(['v', 'V']).to_owned();
                            guard.available_update = Some(upd);
                            if show_feedback {
                                guard.pending_feedback = Some((
                                    format!("Disponibile v{clean_ver} · clicca per installare"),
                                    false,
                                ));
                            }
                        }
                        Ok(None) => {
                            guard.available_update = None;
                            if show_feedback {
                                guard.pending_feedback =
                                    Some((format!("Già aggiornato (v{APP_VERSION})"), false));
                            }
                        }
                        Err(err) => {
                            if show_feedback {
                                guard.pending_feedback =
                                    Some((format!("Controllo non riuscito: {err}"), true));
                            }
                        }
                    }
                }
                let _ = post_update_event_if_alive(&hwnd_slot, hwnd_raw);
            });

        if spawn_res.is_err() && manual {
            if let Ok(mut guard) = ctx.update_ui.lock() {
                guard.busy = UpdateBusy::Idle;
                guard.show_check_result_feedback = false;
                guard.pending_feedback =
                    Some(("Impossibile avviare il controllo aggiornamenti.".to_owned(), true));
            }
            unsafe {
                sync_update_button_ui(hwnd, ctx);
            }
        }
    }

    fn spawn_update_download_and_apply(
        hwnd: HWND,
        ctx: &DashboardContext,
        update: AvailableUpdate,
    ) {
        {
            let Ok(mut guard) = ctx.update_ui.lock() else {
                return;
            };
            if guard.busy != UpdateBusy::Idle {
                return;
            }
            guard.busy = UpdateBusy::Downloading;
        }

        let clean_ver = update.version.trim_start_matches(['v', 'V']).to_owned();
        let btn_update = {
            let mut st = ctx.state.borrow_mut();
            st.host_feedback = format!("Download v{clean_ver} ({})...", update.source_label);
            st.host_feedback_is_err = false;
            st.btn_update
        };
        set_window_text(btn_update, "Download...");
        unsafe {
            if !btn_update.0.is_null() {
                let _ = EnableWindow(btn_update, false);
                let _ = InvalidateRect(btn_update, None, false);
            }
            let _ = InvalidateRect(hwnd, None, false);
        }

        let config_dir = ctx.config.config_dir.clone();
        let shutdown = Arc::clone(&ctx.config.shutdown);
        let update_ui = Arc::clone(&ctx.update_ui);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;

        let spawn_res = std::thread::Builder::new()
            .name("velox-upd-apply".to_owned())
            .spawn(move || match download_and_launch_updater(&update, &config_dir) {
                Ok(()) => {
                    if let Ok(mut guard) = update_ui.lock() {
                        guard.pending_shutdown_for_apply = true;
                        guard.pending_feedback =
                            Some(("Riavvio per installare aggiornamento...".to_owned(), false));
                    }
                    if !post_update_event_if_alive(&hwnd_slot, hwnd_raw) {
                        shutdown.store(true, Ordering::SeqCst);
                    }
                }
                Err(err) => {
                    if let Ok(mut guard) = update_ui.lock() {
                        guard.busy = UpdateBusy::Idle;
                        guard.pending_feedback =
                            Some((format!("Aggiornamento fallito: {err}"), true));
                    }
                    let _ = post_update_event_if_alive(&hwnd_slot, hwnd_raw);
                }
            });

        if spawn_res.is_err() {
            if let Ok(mut guard) = ctx.update_ui.lock() {
                guard.busy = UpdateBusy::Idle;
                guard.pending_feedback =
                    Some(("Impossibile avviare il download aggiornamento.".to_owned(), true));
            }
            unsafe {
                sync_update_button_ui(hwnd, ctx);
            }
        }
    }

    fn launch_viewer_in_process(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_label: &str,
        args: Vec<String>,
    ) {
        set_client_feedback(ctx, format!("Connessione a {target_label}..."), false);
        let fb_arc = Arc::clone(&ctx.client_feedback);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let spawn_res = std::thread::Builder::new()
            .name("velox-viewer-inproc".to_owned())
            .spawn(move || {
                let mut full_args = Vec::with_capacity(args.len() + 1);
                full_args.push("velox-viewer".to_owned());
                full_args.extend(args);
                match velox_client_windows::run_viewer_in_process(full_args) {
                    Ok(()) => {
                        if let Ok(mut fb) = fb_arc.lock() {
                            fb.message = "Sessione chiusa.".to_owned();
                            fb.is_err = false;
                        }
                    }
                    Err(err) => {
                        let summary = summarize_client_failure(&err);
                        if let Ok(mut fb) = fb_arc.lock() {
                            fb.message = summary;
                            fb.is_err = true;
                        }
                    }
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
            });

        if let Err(err) = spawn_res {
            set_client_feedback(ctx, format!("Errore avvio viewer: {err}"), true);
        }
    }

    fn launch_client_from_ui(hwnd: HWND, ctx: &DashboardContext) {
        let (target_raw, pin_raw, access_key_raw, profile_idx) = {
            let st = ctx.state.borrow();
            (
                read_window_text(st.edit_target),
                read_window_text(st.edit_pin),
                read_window_text(st.edit_access_key),
                read_combo_index(st.combo_profile),
            )
        };

        let effective_pin = if pin_raw.trim().is_empty() && access_key_raw.trim().len() >= 4 {
            access_key_raw.trim().to_owned()
        } else {
            pin_raw
        };

        let profile = match profile_idx {
            1 => "cellular",
            2 => "ultra",
            _ => "auto",
        };

        let args = match build_client_launch_args(&target_raw, &effective_pin, profile) {
            Ok(a) => a,
            Err(msg) => {
                set_client_feedback(ctx, msg, true);
                return;
            }
        };

        save_last_target(&ctx.config.config_dir, &target_raw);

        let target_label = target_raw.trim().to_owned();
        let Some((viewer_exe, viewer_args)) = resolve_viewer_command(args.clone()) else {
            tracing::warn!("current_exe unavailable on disk; launching embedded viewer in-process");
            launch_viewer_in_process(hwnd, ctx, &target_label, args);
            return;
        };

        let spawn_res = Command::new(&viewer_exe)
            .args(&viewer_args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();

        match spawn_res {
            Ok(child) => {
                set_client_feedback(ctx, format!("Connessione a {target_label}..."), false);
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
                                    combined.push_str(&String::from_utf8_lossy(&output.stderr));
                                }
                                let summary = summarize_client_failure(&combined);
                                if let Ok(mut fb) = fb_arc.lock() {
                                    fb.message = summary;
                                    fb.is_err = true;
                                }
                            } else if let Ok(mut fb) = fb_arc.lock() {
                                fb.message = "Sessione chiusa.".to_owned();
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
                tracing::warn!(
                    error = %err,
                    exe = %viewer_exe.display(),
                    "viewer subprocess spawn failed; falling back to in-process viewer"
                );
                launch_viewer_in_process(hwnd, ctx, &target_label, args);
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
            return;
        };
        let hinstance = HINSTANCE::from(hmodule);
        let class_name = encode_wide_null(DASHBOARD_CLASS_NAME);
        let window_title = encode_wide_null(WINDOW_TITLE);

        let cursor = unsafe { LoadCursorW(HINSTANCE::default(), IDC_ARROW) }.unwrap_or_default();
        let wnd_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(dashboard_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
            ..WNDCLASSEXW::default()
        };

        if unsafe { RegisterClassExW(&wnd_class) } == 0 {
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
                ((screen_w - 480) / 2).max(20),
                ((screen_h - 606) / 2).max(20),
                480,
                606,
                HWND::default(),
                HMENU::default(),
                hinstance,
                None,
            )
        } {
            Ok(h) => h,
            Err(_) => {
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

        let embedded_icon =
            unsafe { LoadIconW(hinstance, PCWSTR(std::ptr::without_provenance(1))) }.ok();
        let tray_icon = embedded_icon.or(gdi.custom_icon).unwrap_or_else(|| {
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
        let win_w = s(480);
        let win_h = s(606);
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

        let btn_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32);
        let edit_style =
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        let combo_style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_HASSTRINGS) as u32);

        // Header: 1-click Auto-Updater pill button between v0.4 and status badge
        let btn_update = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Aggiorna",
                style: btn_style,
                rect: rect_wh(s(226), s(18), s(108), s(26)),
                id: CMD_CHECK_OR_APPLY_UPDATE,
                font: gdi.font_section,
            },
        );

        // Card 1: Questo PC (Copy Link + Personal Access Key)
        let _btn_copy = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Copia Link",
                style: btn_style,
                rect: rect_wh(s(306), s(106), s(124), s(34)),
                id: CMD_COPY_PRIMARY_URI,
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
                rect: rect_wh(s(34), s(180), s(262), s(30)),
                id: ID_EDIT_ACCESS_KEY,
                font: gdi.font_mono,
            },
        );
        let _btn_save_key = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Salva",
                style: btn_style,
                rect: rect_wh(s(306), s(180), s(124), s(30)),
                id: CMD_SAVE_ACCESS_KEY,
                font: gdi.font_body_bold,
            },
        );

        // Card 2: Connetti (Peer dropdown + Target + Key/PIN + Quality + Connect button)
        let combo_peers = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "COMBOBOX",
                text: "",
                style: combo_style,
                rect: rect_wh(s(34), s(296), s(344), s(180)),
                id: ID_COMBO_PEERS,
                font: gdi.font_body,
            },
        );
        let _btn_refresh = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "↻",
                style: btn_style,
                rect: rect_wh(s(386), s(295), s(44), s(28)),
                id: CMD_REFRESH_PEERS,
                font: gdi.font_body_bold,
            },
        );

        let peers = discover_tailscale_peers(config.tailscale_ip.as_deref());
        populate_peers_combo(combo_peers, &peers);

        let saved_target = load_last_target(&config.config_dir).unwrap_or_default();
        let edit_target = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "EDIT",
                text: &saved_target,
                style: edit_style,
                rect: rect_wh(s(34), s(350), s(396), s(28)),
                id: ID_EDIT_TARGET,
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
                rect: rect_wh(s(34), s(404), s(254), s(28)),
                id: ID_EDIT_PIN,
                font: gdi.font_mono,
            },
        );
        const EM_SETMARGINS_MSG: u32 = 0x00D3;
        const EC_MARGINS_BOTH: usize = 0x0001 | 0x0002;
        let pad_x = (s(8) as u32) & 0xFFFF;
        let margin_lparam = LPARAM(((pad_x << 16) | pad_x) as isize);
        unsafe {
            SendMessageW(edit_access_key, EM_SETLIMITTEXT, WPARAM(64), LPARAM(0));
            SendMessageW(edit_target, EM_SETLIMITTEXT, WPARAM(1024), LPARAM(0));
            SendMessageW(edit_pin, EM_SETLIMITTEXT, WPARAM(64), LPARAM(0));
            SendMessageW(edit_access_key, EM_SETMARGINS_MSG, WPARAM(EC_MARGINS_BOTH), margin_lparam);
            SendMessageW(edit_target, EM_SETMARGINS_MSG, WPARAM(EC_MARGINS_BOTH), margin_lparam);
            SendMessageW(edit_pin, EM_SETMARGINS_MSG, WPARAM(EC_MARGINS_BOTH), margin_lparam);
        }

        let combo_profile = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "COMBOBOX",
                text: "",
                style: combo_style,
                rect: rect_wh(s(298), s(404), s(132), s(120)),
                id: ID_COMBO_PROFILE,
                font: gdi.font_body,
            },
        );
        for item in ["Auto (1080p)", "4G (720p)", "Ultra (1440p)"] {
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
                text: "Connetti",
                style: btn_style,
                rect: rect_wh(s(34), s(444), s(396), s(38)),
                id: CMD_CONNECT_CLIENT,
                font: gdi.font_body_bold,
            },
        );

        // Footer
        let _btn_hide = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Riduci nel Tray",
                style: btn_style,
                rect: rect_wh(s(20), s(522), s(206), s(34)),
                id: CMD_HIDE_TRAY,
                font: gdi.font_body_bold,
            },
        );
        let _btn_exit = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Esci",
                style: btn_style,
                rect: rect_wh(s(238), s(522), s(206), s(34)),
                id: CMD_EXIT,
                font: gdi.font_body_bold,
            },
        );

        let show_on_start = config.show_on_start;
        let initial_feedback = if !config.elevated {
            "Non Admin: esegui install-host-elevated.ps1".to_owned()
        } else if config.initial_access_key.is_some() {
            "Chiave fissa attiva · usa la stessa sul telefono".to_owned()
        } else {
            "Imposta una chiave fissa per non leggere più il PIN".to_owned()
        };
        let initial_feedback_err = !config.elevated;

        let client_feedback = Arc::new(Mutex::new(ClientFeedbackState {
            message: String::new(),
            is_err: false,
        }));
        let update_ui = Arc::new(Mutex::new(UpdateUiState {
            busy: UpdateBusy::Idle,
            available_update: None,
            show_check_result_feedback: false,
            pending_feedback: None,
            pending_shutdown_for_apply: false,
        }));

        let ctx_box = Box::new(DashboardContext {
            config,
            hwnd_slot: Arc::clone(&hwnd_slot),
            connected_client,
            client_feedback,
            update_ui,
            gdi,
            state: RefCell::new(DashboardState {
                dpi,
                btn_update,
                edit_access_key,
                combo_peers,
                edit_target,
                edit_pin,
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
        let tooltip = encode_wide_null(WINDOW_TITLE);
        let copy_len = tooltip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tooltip[..copy_len]);
        if let Some(last) = nid.szTip.last_mut() {
            *last = 0;
        }

        let _icon_guard = if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
            tracing::info!("Velox native dashboard and system tray active");
            Some(NotifyIconGuard(nid))
        } else {
            None
        };

        if show_on_start {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
        }

        spawn_background_update_check(hwnd, &ctx_box, false, Duration::from_secs(2));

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
        align: TextAlign,
    ) {
        let prev_font = SelectObject(hdc, HGDIOBJ(font.0));
        SetTextColor(hdc, color);
        SetBkMode(hdc, TRANSPARENT);
        let mut wide = encode_wide_null(text);
        let wide_len = wide.len().saturating_sub(1);
        let align_flag = match align {
            TextAlign::Left => DT_LEFT,
            TextAlign::Center => DT_CENTER,
            TextAlign::Right => DT_RIGHT,
        };
        let _ = DrawTextW(
            hdc,
            &mut wide[..wide_len],
            &mut rect,
            align_flag | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, prev_font);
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

        // Minimal Header
        draw_text_line(
            hdc,
            ctx.gdi.font_title,
            COL_TEXT_PRIMARY,
            "Velox",
            rect_wh(s(22), s(16), s(74), s(30)),
            TextAlign::Left,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            APP_VERSION_TAG,
            rect_wh(s(96), s(23), s(76), s(20)),
            TextAlign::Left,
        );

        let badge_brush = if ctx.config.elevated {
            ctx.gdi.brush_emerald_bg
        } else {
            ctx.gdi.brush_amber_bg
        };
        let badge_col = if ctx.config.elevated {
            COL_EMERALD
        } else {
            COL_AMBER
        };
        let badge_text = if ctx.config.elevated {
            "● Online"
        } else {
            "Non Admin"
        };
        let prev_brush = SelectObject(hdc, HGDIOBJ(badge_brush.0));
        let prev_pen = SelectObject(hdc, HGDIOBJ(ctx.gdi.pen_border.0));
        let _ = RoundRect(hdc, s(344), s(18), s(444), s(44), s(12), s(12));
        draw_text_line(
            hdc,
            ctx.gdi.font_section,
            badge_col,
            badge_text,
            rect_wh(s(344), s(18), s(100), s(26)),
            TextAlign::Center,
        );

        // Card 1: Questo PC
        SelectObject(hdc, HGDIOBJ(ctx.gdi.brush_card.0));
        let _ = RoundRect(hdc, s(20), s(62), s(444), s(248), s(14), s(14));

        draw_text_line(
            hdc,
            ctx.gdi.font_section,
            COL_CYAN,
            "QUESTO PC",
            rect_wh(s(34), s(74), s(120), s(18)),
            TextAlign::Left,
        );
        let (peer_label, peer_col) = match connected_peer {
            Some(peer) => (format!("● {peer}"), COL_EMERALD),
            None => (
                format!("{} · {} FPS", ctx.config.resolution, ctx.config.fps),
                COL_TEXT_MUTED,
            ),
        };
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            peer_col,
            &peer_label,
            rect_wh(s(160), s(74), s(270), s(18)),
            TextAlign::Right,
        );

        // Primary IP + secondary LAN/PIN subtitle
        let primary_ip = ctx
            .config
            .tailscale_ip
            .as_deref()
            .unwrap_or(&ctx.config.lan_ip);
        draw_text_line(
            hdc,
            ctx.gdi.font_ip,
            if ctx.config.tailscale_ip.is_some() {
                COL_EMERALD
            } else {
                COL_TEXT_PRIMARY
            },
            primary_ip,
            rect_wh(s(34), s(102), s(262), s(26)),
            TextAlign::Left,
        );
        let sub_info = if ctx.config.tailscale_ip.is_some() {
            format!("LAN {}  ·  PIN {}", ctx.config.lan_ip, ctx.config.pairing_code)
        } else {
            format!(
                "Porta {}  ·  PIN {}",
                ctx.config.port, ctx.config.pairing_code
            )
        };
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            &sub_info,
            rect_wh(s(34), s(130), s(264), s(18)),
            TextAlign::Left,
        );

        // Personal Access Key label
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Chiave Personale (accesso fisso senza PIN)",
            rect_wh(s(34), s(158), s(396), s(18)),
            TextAlign::Left,
        );

        // Host feedback
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            if host_fb_err { COL_AMBER } else { COL_EMERALD },
            &host_fb,
            rect_wh(s(34), s(218), s(396), s(20)),
            TextAlign::Left,
        );

        // Card 2: Connetti
        SelectObject(hdc, HGDIOBJ(ctx.gdi.brush_card.0));
        let _ = RoundRect(hdc, s(20), s(260), s(444), s(510), s(14), s(14));

        draw_text_line(
            hdc,
            ctx.gdi.font_section,
            COL_CYAN,
            "CONNETTI A UN DISPOSITIVO",
            rect_wh(s(34), s(272), s(300), s(18)),
            TextAlign::Left,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Indirizzo IP o link velox://",
            rect_wh(s(34), s(330), s(396), s(18)),
            TextAlign::Left,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Chiave o PIN",
            rect_wh(s(34), s(384), s(254), s(18)),
            TextAlign::Left,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Qualità",
            rect_wh(s(298), s(384), s(132), s(18)),
            TextAlign::Left,
        );

        if !client_fb.is_empty() {
            draw_text_line(
                hdc,
                ctx.gdi.font_small,
                if client_fb_err { COL_ROSE } else { COL_EMERALD },
                &client_fb,
                rect_wh(s(34), s(486), s(396), s(18)),
                TextAlign::Left,
            );
        }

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
                CMD_CHECK_OR_APPLY_UPDATE => {
                    let has_update = ctx
                        .update_ui
                        .lock()
                        .ok()
                        .is_some_and(|u| u.available_update.is_some());
                    if has_update {
                        (
                            if pressed { COL_CYAN_PRESSED } else { COL_CYAN },
                            COL_CYAN,
                            COL_CYAN_TEXT,
                        )
                    } else {
                        (
                            if pressed { COL_BTN_SEC_PRESSED } else { COL_BTN_SEC },
                            COL_BORDER,
                            COL_TEXT_PRIMARY,
                        )
                    }
                }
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
            CMD_HIDE_TRAY | CMD_EXIT | CMD_CHECK_OR_APPLY_UPDATE => ctx.gdi.brush_bg,
            _ => ctx.gdi.brush_card,
        };
        let _ = FillRect(dis.hDC, &dis.rcItem, parent_brush);

        let brush = CreateSolidBrush(bg_col);
        let pen = CreatePen(PS_SOLID, 1, border_col);
        let prev_brush = SelectObject(dis.hDC, HGDIOBJ(brush.0));
        let prev_pen = SelectObject(dis.hDC, HGDIOBJ(pen.0));
        let dpi = ctx.state.borrow().dpi;
        let radius = if cmd_id == CMD_CHECK_OR_APPLY_UPDATE {
            scale_px(12, dpi)
        } else {
            scale_px(9, dpi)
        };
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
        let label_font = if cmd_id == CMD_CHECK_OR_APPLY_UPDATE {
            ctx.gdi.font_section
        } else {
            ctx.gdi.font_body_bold
        };
        draw_text_line(
            dis.hDC,
            label_font,
            text_col,
            &label,
            dis.rcItem,
            TextAlign::Center,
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

        let label_open = encode_wide_null("Apri Velox");
        let label_primary = encode_wide_null(if ctx.config.tailscale_uri.is_some() {
            "Copia Link Tailscale"
        } else {
            "Copia Link"
        });
        let label_lan = encode_wide_null("Copia Link LAN");
        let label_pin = encode_wide_null("Copia PIN");
        let label_exit = encode_wide_null("Esci");

        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_OPEN_DASHBOARD,
            PCWSTR::from_raw(label_open.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_COPY_PRIMARY_URI,
            PCWSTR::from_raw(label_primary.as_ptr()),
        );
        if ctx.config.tailscale_uri.is_some() {
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_COPY_LAN_URI,
                PCWSTR::from_raw(label_lan.as_ptr()),
            );
        }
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
            WM_VELOX_UPDATE_EVENT => {
                if !ptr.is_null() {
                    sync_update_button_ui(hwnd, &*ptr);
                }
                LRESULT(0)
            }
            WM_VELOX_QUIT => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    ctx.hwnd_slot.store(0, Ordering::SeqCst);
                    ctx.config.shutdown.store(true, Ordering::SeqCst);
                }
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
                                set_client_feedback(ctx, format!("Pronto: {ip}"), false);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    match cmd {
                        CMD_OPEN_DASHBOARD => show_dashboard_window(hwnd),
                        CMD_COPY_PRIMARY_URI => {
                            let uri = ctx
                                .config
                                .tailscale_uri
                                .as_deref()
                                .unwrap_or(&ctx.config.pairing_uri);
                            let ok = write_clipboard_text(uri);
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = if ok {
                                "Link copiato negli appunti!".to_owned()
                            } else {
                                "Errore copia negli appunti.".to_owned()
                            };
                            st.host_feedback_is_err = !ok;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_COPY_LAN_URI => {
                            let ok = write_clipboard_text(&ctx.config.pairing_uri);
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = if ok {
                                "Link LAN copiato!".to_owned()
                            } else {
                                "Errore copia negli appunti.".to_owned()
                            };
                            st.host_feedback_is_err = !ok;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_COPY_PIN => {
                            let ok = write_clipboard_text(&ctx.config.pairing_code);
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = if ok {
                                format!("PIN {} copiato!", ctx.config.pairing_code)
                            } else {
                                "Errore copia negli appunti.".to_owned()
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
                                st.host_feedback = "Minimo 4 caratteri (o vuoto per rimuovere).".to_owned();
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
                                            "Chiave salvata! Impostala uguale sul telefono.".to_owned();
                                        st.host_feedback_is_err = false;
                                    }
                                    Ok(false) => {
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback = "Chiave rimossa (solo PIN).".to_owned();
                                        st.host_feedback_is_err = false;
                                    }
                                    Err(err) => {
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback = format!("Errore: {err}");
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
                                format!("Aggiornato: {count} dispositivi Tailscale."),
                                false,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_CONNECT_CLIENT => {
                            launch_client_from_ui(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_CHECK_OR_APPLY_UPDATE => {
                            enum UpdateClickAction {
                                Apply(AvailableUpdate),
                                CheckNow,
                                AttachToRunningCheck,
                                Ignore,
                            }
                            let action = ctx
                                .update_ui
                                .lock()
                                .ok()
                                .map(|mut u| match u.busy {
                                    UpdateBusy::Idle => match u.available_update.clone() {
                                        Some(upd) => UpdateClickAction::Apply(upd),
                                        None => UpdateClickAction::CheckNow,
                                    },
                                    UpdateBusy::Checking => {
                                        u.show_check_result_feedback = true;
                                        UpdateClickAction::AttachToRunningCheck
                                    }
                                    UpdateBusy::Downloading => UpdateClickAction::Ignore,
                                })
                                .unwrap_or(UpdateClickAction::Ignore);

                            match action {
                                UpdateClickAction::Apply(upd) => {
                                    spawn_update_download_and_apply(hwnd, ctx, upd);
                                }
                                UpdateClickAction::CheckNow => {
                                    spawn_background_update_check(
                                        hwnd,
                                        ctx,
                                        true,
                                        Duration::ZERO,
                                    );
                                }
                                UpdateClickAction::AttachToRunningCheck => {
                                    let btn_update = {
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback = "Controllo aggiornamenti...".to_owned();
                                        st.host_feedback_is_err = false;
                                        st.btn_update
                                    };
                                    set_window_text(btn_update, "Controllo...");
                                    if !btn_update.0.is_null() {
                                        let _ = EnableWindow(btn_update, false);
                                        let _ = InvalidateRect(btn_update, None, false);
                                    }
                                    let _ = InvalidateRect(hwnd, None, false);
                                }
                                UpdateClickAction::Ignore => {}
                            }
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
                "",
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
                build_client_launch_args("100.123.217.67", "MyKey123", "auto")
                    .expect("manual args");
            assert_eq!(
                manual_args,
                vec![
                    "--connect",
                    "100.123.217.67:47984",
                    "--pin",
                    "MyKey123",
                    "--codec",
                    "h264",
                    "--profile",
                    "auto",
                ]
            );

            assert!(build_client_launch_args("   ", "", "auto").is_err());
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
            assert!(peers[0].label.starts_with('●'));
            assert_eq!(peers[1].ip, "100.69.245.104");
            assert!(peers[1].label.starts_with('○'));
        }

        #[test]
        fn summarizes_pairing_and_timeout_failures_clearly() {
            assert!(summarize_client_failure("ERROR: invalid pairing code").contains("PIN"));
            assert!(summarize_client_failure("handshake timed out").contains("Condividi"));
        }

        #[test]
        fn parses_velox_window_versions_cleanly() {
            use super::{
                format_update_pill_label, parse_velox_window_version, UpdateBusy, WINDOW_TITLE,
            };
            assert_eq!(parse_velox_window_version("Velox"), (0, 0, 0));
            assert_eq!(parse_velox_window_version("Velox v0.3"), (0, 3, 0));
            assert_eq!(parse_velox_window_version("Velox v0.4"), (0, 4, 0));
            assert_eq!(parse_velox_window_version("Velox v0.4.0"), (0, 4, 0));
            assert_eq!(parse_velox_window_version("Velox v0.4.1"), (0, 4, 1));
            assert_eq!(parse_velox_window_version(WINDOW_TITLE), (0, 4, 1));
            assert_eq!(parse_velox_window_version("Velox v1.12"), (1, 12, 0));
            assert!(
                parse_velox_window_version("Velox v0.4.1")
                    > parse_velox_window_version("Velox v0.4.0")
            );
            assert!(
                parse_velox_window_version("Velox v0.4.2")
                    > parse_velox_window_version(WINDOW_TITLE)
            );
            assert!(
                parse_velox_window_version("Velox v0.5")
                    > parse_velox_window_version(WINDOW_TITLE)
            );

            assert_eq!(format_update_pill_label(UpdateBusy::Idle, None), "Aggiorna");
            assert_eq!(
                format_update_pill_label(UpdateBusy::Idle, Some("v0.4.2")),
                "⬆ v0.4.2"
            );
            assert_eq!(
                format_update_pill_label(UpdateBusy::Checking, None),
                "Controllo..."
            );
            assert_eq!(
                format_update_pill_label(UpdateBusy::Downloading, Some("0.4.2")),
                "Download..."
            );
        }

        #[test]
        fn extracts_host_ip_from_target_inputs_safely() {
            use super::extract_host_ip_from_target;
            assert_eq!(
                extract_host_ip_from_target("100.70.188.79").as_deref(),
                Some("100.70.188.79")
            );
            assert_eq!(
                extract_host_ip_from_target(" 100.70.188.79:47984 ").as_deref(),
                Some("100.70.188.79")
            );
            assert_eq!(
                extract_host_ip_from_target("[::1]:47984").as_deref(),
                Some("::1")
            );
            assert_eq!(extract_host_ip_from_target("velox://pair?host=100.70.188.79"), None);
            assert_eq!(extract_host_ip_from_target("aaaaaaa€"), None);
            assert_eq!(extract_host_ip_from_target(""), None);
        }
    }
}
