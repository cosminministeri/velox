use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use velox_core::friends::FriendsStore;

use crate::HostNetworkSnapshot;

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

pub(crate) type AccessKeySaveCallback =
    Arc<dyn Fn(Option<String>) -> Result<bool, String> + Send + Sync>;
pub(crate) type SignalingSaveCallback =
    Arc<dyn Fn(Option<String>) -> Result<Option<String>, String> + Send + Sync>;

/// Lightweight thread-safe notifier that asks the live Dashboard window to repaint on status changes.
#[derive(Clone)]
pub(crate) struct TrayStatusNotifier {
    hwnd_raw: Arc<AtomicIsize>,
}

impl TrayStatusNotifier {
    pub(crate) fn notify_status_changed(&self) {
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::SeqCst);
            if raw != 0 {
                use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
                use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

                let hwnd = HWND(raw as *mut core::ffi::c_void);
                // SAFETY: Signals the dashboard message loop to refresh live NAT/signaling state.
                let _ = unsafe {
                    PostMessageW(hwnd, platform::WM_VELOX_REFRESH_STATUS, WPARAM(0), LPARAM(0))
                };
            }
        }
        #[cfg(not(windows))]
        {
            let _ = &self.hwnd_raw;
        }
    }
}

/// Configuration for the native Win32 Velox Desktop Dashboard and System Tray.
#[derive(Clone)]
pub(crate) struct TrayConfig {
    pub host_name: String,
    pub velox_id: String,
    pub cert_sha256: String,
    pub pairing_uri: String,
    pub tailscale_uri: Option<String>,
    pub lan_ip: String,
    pub tailscale_ip: Option<String>,
    pub port: u16,
    pub pairing_code: String,
    pub resolution: String,
    pub fps: u8,
    pub elevated: bool,
    pub running_as_system: bool,
    pub companion_service_mode: bool,
    pub live_status_dir: Option<PathBuf>,
    pub show_on_start: bool,
    pub config_dir: PathBuf,
    pub initial_access_key: Option<String>,
    pub initial_signaling_server: Option<String>,
    pub friends_store: Arc<RwLock<FriendsStore>>,
    pub network_snapshot: Arc<Mutex<HostNetworkSnapshot>>,
    pub on_access_key_saved: Option<AccessKeySaveCallback>,
    pub on_signaling_saved: Option<SignalingSaveCallback>,
    pub shutdown: Arc<AtomicBool>,
}

/// Handle for the background native Win32 Dashboard + System Tray thread.
pub(crate) struct TrayHandle {
    hwnd_raw: Arc<AtomicIsize>,
    connected_client: Arc<Mutex<Option<String>>>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    pub(crate) fn status_notifier(&self) -> TrayStatusNotifier {
        TrayStatusNotifier {
            hwnd_raw: Arc::clone(&self.hwnd_raw),
        }
    }

    /// Updates the live connected-client banner in the Dashboard and triggers a UI repaint.
    pub(crate) fn set_connected_client(&self, peer_label: Option<String>) {
        if let Ok(mut guard) = self.connected_client.lock() {
            *guard = peer_label;
        }
        self.status_notifier().notify_status_changed();
    }

    /// Blocks until the Dashboard UI thread exits naturally (used in Companion Dashboard mode).
    pub(crate) fn wait(mut self) {
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }

    pub(crate) fn stop(mut self) {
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
pub(crate) fn activate_existing_dashboard() -> bool {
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
pub(crate) fn start_tray(config: TrayConfig) -> Option<TrayHandle> {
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
    use std::collections::{HashMap, HashSet};
    use std::net::SocketAddr;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use velox_core::friends::{
        decode_friend_code, encode_friend_code, generate_friend_secret, ordered_connect_candidates,
        FriendAccess, FriendEntry, FriendsStore,
    };
    use velox_core::protocol::PairingPayload;
    use velox_core::security::encode_pairing_uri;
    use velox_signaling::client::{check_presence_on_socket, register_peer};
    use velox_signaling::protocol::{generate_auth_token, MAX_PRESENCE_QUERY_PEERS};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
        WAIT_OBJECT_0, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateBitmap, CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush,
        DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect, InvalidateRect, RoundRect,
        SelectObject, SetBkColor, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, DIB_RGB_COLORS,
        DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_TOP,
        DT_VCENTER, DT_WORDBREAK, FF_SWISS, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, HBITMAP, HBRUSH,
        HDC, HFONT, HGDIOBJ, HPEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    use windows::Win32::UI::Controls::{
        GetComboBoxInfo, SetWindowTheme, COMBOBOXINFO, DRAWITEMSTRUCT, EM_SETLIMITTEXT, EM_SETSEL,
        MEASUREITEMSTRUCT, ODS_COMBOBOXEDIT, ODS_DISABLED, ODS_SELECTED, ODT_COMBOBOX,
    };
    use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, SetFocus, VK_ESCAPE, VK_RETURN,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, ChangeWindowMessageFilterEx, CreateIconIndirect, CreatePopupMenu,
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
        FindWindowW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
        GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
        KillTimer, LoadCursorW, LoadIconW, MoveWindow, PostMessageW, PostQuitMessage,
        RegisterClassExW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
        SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, UnregisterClassW,
        BS_OWNERDRAW, CBN_SELCHANGE, CBS_DROPDOWNLIST, CBS_HASSTRINGS, CBS_OWNERDRAWFIXED,
        CB_ADDSTRING, CB_GETCURSEL, CB_GETLBTEXT, CB_GETLBTEXTLEN, CB_RESETCONTENT, CB_SETCURSEL,
        CB_SETITEMHEIGHT, EN_CHANGE, ES_AUTOHSCROLL, GWLP_USERDATA, HICON, HMENU, ICONINFO,
        ICON_BIG, ICON_SMALL, IDC_ARROW, IDI_APPLICATION, MF_SEPARATOR, MF_STRING, MSG,
        MSGFLT_ALLOW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN,
        TPM_LEFTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
        WM_COMMAND, WM_CONTEXTMENU, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
        WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
        WM_MEASUREITEM, WM_NULL, WM_PAINT, WM_RBUTTONUP, WM_SETFONT, WM_SETICON, WM_TIMER,
        WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_DLGMODALFRAME, WS_MINIMIZEBOX,
        WS_OVERLAPPED, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };

    use super::{TailscalePeer, TrayConfig};
    use crate::clipboard::{read_clipboard_text, write_clipboard_text};
    use crate::updater::{
        check_for_update, download_and_launch_updater, is_readable_file, AvailableUpdate,
        APP_VERSION,
    };
    use crate::{apply_shared_secret_acl_if_needed, format_config_write_error, FRIENDS_FILENAME};

    const DASHBOARD_CLASS_NAME: &str = "VeloxHostDashboardClass";
    const MODAL_CLASS_NAME: &str = "VeloxModalDialogClass";
    const APP_VERSION_TAG: &str = "v0.6.1";
    const WINDOW_TITLE: &str = "Velox v0.6.1";
    pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Dashboard client canvas & shared DIP input boxes (single source of truth for paint + layout).
    // 640 DIP client keeps outer window <= ~1010 px at 150% DPI on 1080p laptops.
    const DASHBOARD_CLIENT_W: i32 = 520;
    const DASHBOARD_CLIENT_H: i32 = 640;
    const RECT_EDIT_ACCESS_KEY: (i32, i32, i32, i32) = (34, 194, 304, 30);
    const RECT_EDIT_TARGET: (i32, i32, i32, i32) = (34, 361, 452, 30);
    const RECT_EDIT_PIN: (i32, i32, i32, i32) = (34, 421, 210, 30);
    const RECT_MODAL_INVITE_NAME: (i32, i32, i32, i32) = (20, 40, 340, 30);
    const RECT_MODAL_ADD_CODE: (i32, i32, i32, i32) = (20, 38, 400, 30);
    const RECT_MODAL_ADD_SIG: (i32, i32, i32, i32) = (20, 154, 276, 30);

    const WM_TRAY_ICON: u32 = WM_APP + 1;
    pub(super) const WM_VELOX_SHOW_DASHBOARD: u32 = WM_APP + 2;
    pub(super) const WM_VELOX_REFRESH_STATUS: u32 = WM_APP + 3;
    pub(super) const WM_VELOX_QUIT: u32 = WM_APP + 4;
    const WM_VELOX_UPDATE_EVENT: u32 = WM_APP + 5;
    const WM_VELOX_PEERS_UPDATED: u32 = WM_APP + 6;

    const TRAY_ICON_ID: u32 = 1;
    const TIMER_LIVE_STATUS_ID: usize = 1;
    const LIVE_STATUS_POLL_MS: u32 = 2_000;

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
    const CMD_INVITE_FRIEND: usize = 1010;
    const CMD_ADD_FRIEND_DIALOG: usize = 1011;
    const CMD_REMOVE_FRIEND: usize = 1012;

    // Input control IDs
    const ID_EDIT_ACCESS_KEY: usize = 2000;
    const ID_COMBO_PEERS: usize = 2001;
    const ID_EDIT_TARGET: usize = 2002;
    const ID_EDIT_PIN: usize = 2003;
    const ID_COMBO_PROFILE: usize = 2004;
    const ID_COMBO_CODEC: usize = 2005;

    // Modal control IDs
    const ID_MODAL_EDIT_PRIMARY: usize = 3001;
    const ID_MODAL_COMBO_ACCESS: usize = 3002;
    const ID_MODAL_EDIT_SIGNALING: usize = 3003;
    const CMD_MODAL_SUBMIT: usize = 3101;
    const CMD_MODAL_SAVE_SIGNALING: usize = 3102;
    const CMD_MODAL_CANCEL: usize = 3103;

    // Velox Obsidian Minimal Palette (COLORREF = 0x00BBGGRR)
    const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
    }

    const COL_BG: COLORREF = rgb(0x0B, 0x0F, 0x17);
    const COL_CARD: COLORREF = rgb(0x11, 0x18, 0x27);
    const COL_BORDER: COLORREF = rgb(0x22, 0x30, 0x47);
    const COL_INPUT_BG: COLORREF = rgb(0x14, 0x1D, 0x2F);
    const COL_COMBO_SEL: COLORREF = rgb(0x1C, 0x2C, 0x47);
    const COL_TEXT_PRIMARY: COLORREF = rgb(0xF1, 0xF5, 0xF9);
    const COL_TEXT_MUTED: COLORREF = rgb(0x94, 0xA3, 0xB8);
    const COL_CYAN: COLORREF = rgb(0x22, 0xD3, 0xEE);
    const COL_CYAN_PRESSED: COLORREF = rgb(0x06, 0xB6, 0xD4);
    const COL_CYAN_TEXT: COLORREF = rgb(0x04, 0x1A, 0x21);
    const COL_CYAN_BG: COLORREF = rgb(0x08, 0x29, 0x36);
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

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum ComboEntry {
        RemoteFriend {
            entry: FriendEntry,
            online: bool,
            label: String,
        },
        LocalInvite {
            entry: FriendEntry,
            label: String,
        },
        TailscalePeer(PeerEntry),
    }

    impl ComboEntry {
        fn label(&self) -> &str {
            match self {
                Self::RemoteFriend { label, .. } | Self::LocalInvite { label, .. } => label,
                Self::TailscalePeer(p) => &p.label,
            }
        }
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

    fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
        haystack
            .as_bytes()
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
    }

    fn is_local_invite_entry(entry: &FriendEntry) -> bool {
        entry.velox_id.starts_with("INV-") || entry.os.eq_ignore_ascii_case("invite")
    }

    fn format_friend_combo_label(entry: &FriendEntry, online: bool) -> String {
        if is_local_invite_entry(entry) {
            let perm = match entry.access {
                FriendAccess::Unattended => "Libero",
                FriendAccess::AskApproval => "Conferma",
                FriendAccess::ViewOnly => "Solo vista",
            };
            return format!("🔑 Ospite: {} · {perm}", entry.name);
        }
        let online_tag = if online { " · Online" } else { "" };
        match entry.access {
            FriendAccess::Unattended => format!("★ {} · Libero{online_tag}", entry.name),
            FriendAccess::AskApproval => {
                let dot = if online { "●" } else { "○" };
                format!("{dot} {} · Conferma{online_tag}", entry.name)
            }
            FriendAccess::ViewOnly => format!("👁 {} · Solo vista{online_tag}", entry.name),
        }
    }

    fn format_tailscale_peer_entry(peer: TailscalePeer) -> PeerEntry {
        let dot = if peer.online { "●" } else { "○" };
        let label = format!("{dot} {} ({}) · TS", peer.name, peer.ip);
        PeerEntry { label, ip: peer.ip }
    }

    fn build_unified_combo_entries(
        friends: &[FriendEntry],
        online_friend_ids: &HashSet<String>,
        ts_peers: &[TailscalePeer],
    ) -> Vec<ComboEntry> {
        let online_ts_ips: HashSet<&str> = ts_peers
            .iter()
            .filter(|p| p.online)
            .map(|p| p.ip.as_str())
            .collect();

        let mut remote_friends: Vec<(bool, String, FriendEntry)> = Vec::new();
        let mut local_invites: Vec<FriendEntry> = Vec::new();

        for entry in friends {
            if is_local_invite_entry(entry) {
                local_invites.push(entry.clone());
            } else {
                let is_online = online_friend_ids.contains(&entry.velox_id)
                    || entry
                        .tailscale_ip
                        .as_deref()
                        .is_some_and(|ts| online_ts_ips.contains(ts));
                remote_friends.push((
                    is_online,
                    entry.name.to_ascii_lowercase(),
                    entry.clone(),
                ));
            }
        }

        remote_friends.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        local_invites.sort_by_key(|a| a.name.to_ascii_lowercase());

        let mut items = Vec::with_capacity(
            remote_friends.len() + local_invites.len() + ts_peers.len(),
        );
        for (online, _, entry) in remote_friends {
            let label = format_friend_combo_label(&entry, online);
            items.push(ComboEntry::RemoteFriend {
                entry,
                online,
                label,
            });
        }
        for entry in local_invites {
            let label = format_friend_combo_label(&entry, false);
            items.push(ComboEntry::LocalInvite { entry, label });
        }
        for peer in ts_peers.iter().cloned() {
            items.push(ComboEntry::TailscalePeer(format_tailscale_peer_entry(peer)));
        }
        items
    }

    fn summarize_friend_routes(
        entry: &FriendEntry,
        fallback_signaling: Option<&str>,
    ) -> String {
        let mut labels: Vec<String> = ordered_connect_candidates(entry)
            .into_iter()
            .map(|(lbl, _)| lbl)
            .collect();
        if entry
            .signaling_server
            .as_deref()
            .or(fallback_signaling)
            .is_some()
        {
            if let Some(pos) = labels.iter().position(|l| l == "LAN") {
                labels.insert(pos + 1, "Signaling P2P".to_owned());
            } else {
                labels.insert(0, "Signaling P2P".to_owned());
            }
        }
        if labels.is_empty() {
            String::new()
        } else {
            format!("Percorsi auto: {}", labels.join(" → "))
        }
    }

    const fn codec_arg_from_combo_index(idx: i32) -> &'static str {
        match idx {
            1 => "hevc",
            _ => "h264",
        }
    }

    fn normalize_codec_arg(codec: &str) -> &'static str {
        if codec.eq_ignore_ascii_case("hevc") || codec.eq_ignore_ascii_case("h265") {
            "hevc"
        } else {
            "h264"
        }
    }

    fn parse_add_friend_modal_input(raw: &str) -> Result<FriendEntry, String> {
        let trimmed = raw.trim();
        if starts_with_ignore_ascii_case(trimmed, "velox://pair") {
            return Err(
                "Link rapido (velox://pair): sul PC da aggiungere clicca 'Invita Amico' per creare un codice permanente."
                    .to_owned(),
            );
        }
        decode_friend_code(trimmed).map_err(|err| format!("Codice non valido: {err}"))
    }

    fn upsert_and_save_friend(
        store: &mut FriendsStore,
        entry: FriendEntry,
        friends_path: &Path,
    ) -> Result<(), String> {
        let mut staged = store.clone();
        staged.upsert(entry)?;
        staged
            .save(friends_path)
            .map_err(|e| format_config_write_error(&e))?;
        apply_shared_secret_acl_if_needed(friends_path);
        *store = staged;
        Ok(())
    }

    fn remove_and_save_friend(
        store: &mut FriendsStore,
        velox_id: &str,
        friends_path: &Path,
    ) -> Result<bool, String> {
        let mut staged = store.clone();
        let did_remove = staged.remove(velox_id);
        if did_remove {
            staged
                .save(friends_path)
                .map_err(|e| format_config_write_error(&e))?;
            apply_shared_secret_acl_if_needed(friends_path);
            *store = staged;
        }
        Ok(did_remove)
    }

    fn build_friend_launch_args(
        entry: &FriendEntry,
        fallback_signaling: Option<&str>,
        profile: &str,
        codec: &str,
    ) -> Result<Vec<String>, String> {
        let candidates = ordered_connect_candidates(entry);
        let signaling = entry
            .signaling_server
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_signaling.map(str::trim).filter(|s| !s.is_empty()));

        if candidates.is_empty() && signaling.is_none() {
            return Err("Nessun endpoint o server signaling disponibile per questo amico.".to_owned());
        }

        let mut args = Vec::with_capacity(14);
        if !candidates.is_empty() {
            let joined = candidates
                .iter()
                .map(|(_, ep)| ep.as_str())
                .collect::<Vec<_>>()
                .join(",");
            args.push("--endpoints".to_owned());
            args.push(joined);
        }
        args.push("--fp".to_owned());
        args.push(entry.cert_sha256.clone());
        args.push("--pin".to_owned());
        args.push(entry.friend_secret.clone());
        if let Some(sig) = signaling {
            args.push("--signaling".to_owned());
            args.push(sig.to_owned());
        }
        args.push("--peer-id".to_owned());
        args.push(entry.velox_id.clone());
        args.push("--codec".to_owned());
        args.push(normalize_codec_arg(codec).to_owned());
        args.push("--profile".to_owned());
        args.push(profile.to_owned());
        Ok(args)
    }

    struct InviteBuildParams<'a> {
        host_name: &'a str,
        velox_id: &'a str,
        cert_sha256: &'a str,
        port: u16,
        lan_ip: &'a str,
        public_endpoint: Option<&'a str>,
        tailscale_ip: Option<&'a str>,
        signaling_server: Option<&'a str>,
        friend_name: &'a str,
        access: FriendAccess,
    }

    fn create_and_store_friend_invite(
        params: &InviteBuildParams<'_>,
        store: &mut FriendsStore,
        friends_path: &Path,
    ) -> Result<(String, FriendEntry), String> {
        if params.cert_sha256.trim().is_empty() || params.velox_id.trim().is_empty() {
            return Err("Identità host non pronta: attendi 2 secondi e riprova.".to_owned());
        }
        let secret = generate_friend_secret().map_err(|e| format!("generazione chiave: {e}"))?;
        let clean_friend_name = {
            let trimmed: String = params
                .friend_name
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect();
            if trimmed.is_empty() {
                format!("Invito #{}", store.entries.len() + 1)
            } else {
                trimmed
            }
        };
        let clean_host_name = {
            let trimmed: String = params
                .host_name
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect();
            if trimmed.is_empty() {
                "Velox-PC".to_owned()
            } else {
                trimmed
            }
        };

        let share_entry = FriendEntry {
            velox_id: params.velox_id.to_owned(),
            name: clean_host_name,
            cert_sha256: params.cert_sha256.to_owned(),
            friend_secret: secret.clone(),
            access: params.access,
            os: "windows".to_owned(),
            port: params.port,
            lan_ip: (!params.lan_ip.trim().is_empty()).then(|| params.lan_ip.trim().to_owned()),
            public_endpoint: params
                .public_endpoint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            tailscale_ip: params
                .tailscale_ip
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            signaling_server: params
                .signaling_server
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        };
        let uri = encode_friend_code(&share_entry).map_err(|e| format!("codice invito: {e}"))?;

        let invite_id_suffix: String = secret.chars().take(9).collect();
        let local_guest = FriendEntry {
            velox_id: format!("INV-{invite_id_suffix}"),
            name: clean_friend_name,
            cert_sha256: params.cert_sha256.to_owned(),
            friend_secret: secret,
            access: params.access,
            os: "invite".to_owned(),
            port: params.port,
            lan_ip: None,
            public_endpoint: None,
            tailscale_ip: None,
            signaling_server: None,
        };
        upsert_and_save_friend(store, local_guest.clone(), friends_path)?;
        Ok((uri, local_guest))
    }

    struct ProcessHandleGuard(HANDLE);

    impl Drop for ProcessHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `ProcessHandleGuard` owns the `HANDLE` opened by `OpenProcess`.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct ResetAtomicFlagGuard(Arc<AtomicBool>);

    impl Drop for ResetAtomicFlagGuard {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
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

    #[cfg(test)]
    fn parse_tailscale_status_output(output: &str, self_ip: Option<&str>) -> Vec<PeerEntry> {
        super::parse_tailscale_status_peers(output, self_ip)
            .into_iter()
            .map(format_tailscale_peer_entry)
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
        font_cta: HFONT,
        font_ip: HFONT,
        font_mono: HFONT,
        font_small: HFONT,
        font_micro: HFONT,
        brush_bg: HBRUSH,
        brush_card: HBRUSH,
        brush_input: HBRUSH,
        brush_combo_sel: HBRUSH,
        brush_border: HBRUSH,
        brush_cyan: HBRUSH,
        brush_cyan_bg: HBRUSH,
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
                    font_cta: make_font("Segoe UI", 14, FW_BOLD.0 as i32, dpi),
                    font_ip: make_font("Consolas", 21, FW_BOLD.0 as i32, dpi),
                    font_mono: make_font("Consolas", 13, FW_BOLD.0 as i32, dpi),
                    font_small: make_font("Segoe UI", 12, FW_NORMAL.0 as i32, dpi),
                    font_micro: make_font("Segoe UI", 11, FW_NORMAL.0 as i32, dpi),
                    brush_bg: CreateSolidBrush(COL_BG),
                    brush_card: CreateSolidBrush(COL_CARD),
                    brush_input: CreateSolidBrush(COL_INPUT_BG),
                    brush_combo_sel: CreateSolidBrush(COL_COMBO_SEL),
                    brush_border: CreateSolidBrush(COL_BORDER),
                    brush_cyan: CreateSolidBrush(COL_CYAN),
                    brush_cyan_bg: CreateSolidBrush(COL_CYAN_BG),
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
                    HGDIOBJ(self.font_cta.0),
                    HGDIOBJ(self.font_ip.0),
                    HGDIOBJ(self.font_mono.0),
                    HGDIOBJ(self.font_small.0),
                    HGDIOBJ(self.font_micro.0),
                    HGDIOBJ(self.brush_bg.0),
                    HGDIOBJ(self.brush_card.0),
                    HGDIOBJ(self.brush_input.0),
                    HGDIOBJ(self.brush_combo_sel.0),
                    HGDIOBJ(self.brush_border.0),
                    HGDIOBJ(self.brush_cyan.0),
                    HGDIOBJ(self.brush_cyan_bg.0),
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

    #[derive(Default)]
    struct PeerRefreshState {
        tailscale_peers: Vec<TailscalePeer>,
        online_friend_ids: HashSet<String>,
        manual_trigger: bool,
    }

    #[derive(Clone)]
    struct LiveDisplayInfo {
        velox_id: String,
        cert_sha256: String,
        lan_ip: String,
        tailscale_ip: Option<String>,
        public_endpoint: Option<String>,
        upnp_active: bool,
        signaling_status: String,
        signaling_server: Option<String>,
        port: u16,
        pairing_code: String,
        pairing_uri: String,
        tailscale_uri: Option<String>,
        running_as_system: bool,
        service_online: bool,
    }

    impl LiveDisplayInfo {
        fn from_config(config: &TrayConfig) -> Self {
            let snap = config
                .network_snapshot
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            Self {
                velox_id: config.velox_id.clone(),
                cert_sha256: config.cert_sha256.clone(),
                lan_ip: if snap.lan_ip.is_empty() {
                    config.lan_ip.clone()
                } else {
                    snap.lan_ip
                },
                tailscale_ip: snap.tailscale_ip.or_else(|| config.tailscale_ip.clone()),
                public_endpoint: snap.public_endpoint,
                upnp_active: snap.upnp_active,
                signaling_status: snap.signaling_status,
                signaling_server: snap
                    .signaling_server
                    .or_else(|| config.initial_signaling_server.clone()),
                port: config.port,
                pairing_code: config.pairing_code.clone(),
                pairing_uri: config.pairing_uri.clone(),
                tailscale_uri: config.tailscale_uri.clone(),
                running_as_system: config.running_as_system,
                service_online: config.companion_service_mode,
            }
        }
    }

    struct DashboardState {
        btn_update: HWND,
        edit_access_key: HWND,
        combo_peers: HWND,
        edit_target: HWND,
        edit_pin: HWND,
        combo_profile: HWND,
        combo_codec: HWND,
        combo_items: Vec<ComboEntry>,
        tailscale_peers: Vec<TailscalePeer>,
        online_friend_ids: HashSet<String>,
        selected_friend_id: Option<String>,
        selected_route_hint: String,
        suppress_target_change: bool,
        live: LiveDisplayInfo,
        host_feedback: String,
        host_feedback_is_err: bool,
    }

    struct DashboardContext {
        config: TrayConfig,
        dpi: u32,
        hinstance: HINSTANCE,
        hwnd_slot: Arc<AtomicIsize>,
        connected_client: Arc<Mutex<Option<String>>>,
        client_feedback: Arc<Mutex<ClientFeedbackState>>,
        update_ui: Arc<Mutex<UpdateUiState>>,
        peer_refresh_state: Arc<Mutex<PeerRefreshState>>,
        peer_refresh_in_flight: Arc<AtomicBool>,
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

    fn populate_unified_combo(
        combo: HWND,
        items: &[ComboEntry],
        select_friend_id: Option<&str>,
    ) {
        if combo.0.is_null() {
            return;
        }
        let mut target_sel: usize = 0;
        unsafe {
            SendMessageW(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
            let header = if items.is_empty() {
                encode_wide_null("Nessun amico salvato · clicca + Amico")
            } else {
                encode_wide_null("Scegli un amico o dispositivo...")
            };
            SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(header.as_ptr() as isize));
            for (idx, item) in items.iter().enumerate() {
                let wide = encode_wide_null(item.label());
                SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(wide.as_ptr() as isize));
                if let Some(wanted) = select_friend_id {
                    match item {
                        ComboEntry::RemoteFriend { entry, .. }
                        | ComboEntry::LocalInvite { entry, .. }
                            if entry.velox_id.eq_ignore_ascii_case(wanted) =>
                        {
                            target_sel = idx + 1;
                        }
                        _ => {}
                    }
                }
            }
            SendMessageW(combo, CB_SETCURSEL, WPARAM(target_sel), LPARAM(0));
        }
    }

    fn rebuild_combo_from_store(ctx: &DashboardContext, select_friend_id: Option<&str>) {
        let friends_entries = ctx
            .config
            .friends_store
            .read()
            .map(|s| s.entries.clone())
            .unwrap_or_default();
        let (combo_peers, items, desired_sel) = {
            let mut st = ctx.state.borrow_mut();
            let items = build_unified_combo_entries(
                &friends_entries,
                &st.online_friend_ids,
                &st.tailscale_peers,
            );
            let desired_sel = select_friend_id
                .map(ToOwned::to_owned)
                .or_else(|| st.selected_friend_id.clone());
            st.combo_items = items.clone();
            (st.combo_peers, items, desired_sel)
        };
        // Invoke Win32 CB_* messages ONLY after releasing the RefCell borrow: owner-drawn
        // comboboxes synchronously re-enter `dashboard_wnd_proc` with WM_DRAWITEM/WM_MEASUREITEM.
        populate_unified_combo(combo_peers, &items, desired_sel.as_deref());
    }

    fn sync_live_status_from_sources(ctx: &DashboardContext) {
        let mut live = ctx.state.borrow().live.clone();

        if ctx.config.companion_service_mode {
            live.service_online = crate::service::is_system_host_running();
            if let Some(ref dir) = ctx.config.live_status_dir {
                if let Some(status) = crate::service::read_live_status(dir) {
                    live.port = status.port;
                    if !status.pairing_code.is_empty() {
                        live.pairing_code = status.pairing_code;
                    }
                    if !status.cert_sha256.is_empty() {
                        live.cert_sha256 = status.cert_sha256;
                    }
                    if !status.velox_id.is_empty() {
                        live.velox_id = status.velox_id;
                    }
                    if !status.lan_ip.is_empty() {
                        live.lan_ip = status.lan_ip;
                    }
                    live.tailscale_ip = status.tailscale_ip;
                    live.public_endpoint = status.public_endpoint;
                    live.upnp_active = status.upnp_active;
                    live.signaling_status = status.signaling_status;
                    live.running_as_system = status.running_as_system;

                    if !live.cert_sha256.is_empty() && live.pairing_code != "----" {
                        if let Ok(uri) = encode_pairing_uri(&PairingPayload {
                            host: live.lan_ip.clone(),
                            port: live.port,
                            cert_sha256: live.cert_sha256.clone(),
                            pairing_code: live.pairing_code.clone(),
                        }) {
                            live.pairing_uri = uri;
                        }
                        live.tailscale_uri = live.tailscale_ip.as_deref().and_then(|ts| {
                            encode_pairing_uri(&PairingPayload {
                                host: ts.to_owned(),
                                port: live.port,
                                cert_sha256: live.cert_sha256.clone(),
                                pairing_code: live.pairing_code.clone(),
                            })
                            .ok()
                        });
                    }
                }
            }
            if let Ok(snap) = ctx.config.network_snapshot.lock() {
                live.signaling_server = snap.signaling_server.clone();
            }
        } else if let Ok(snap) = ctx.config.network_snapshot.lock() {
            if !snap.lan_ip.is_empty() {
                live.lan_ip = snap.lan_ip.clone();
            }
            live.tailscale_ip = snap.tailscale_ip.clone();
            live.public_endpoint = snap.public_endpoint.clone();
            live.upnp_active = snap.upnp_active;
            live.signaling_status = snap.signaling_status.clone();
            live.signaling_server = snap.signaling_server.clone();
        }

        ctx.state.borrow_mut().live = live;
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
        if trimmed.is_empty() || starts_with_ignore_ascii_case(trimmed, "velox://") {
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
        codec: &str,
    ) -> Result<Vec<String>, String> {
        let target = target_raw.trim();
        if target.is_empty() {
            return Err("Inserisci l'IP o seleziona un amico/dispositivo.".to_owned());
        }

        let mut args = Vec::new();
        if starts_with_ignore_ascii_case(target, "velox://") {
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
        args.push(normalize_codec_arg(codec).to_owned());
        args.push("--profile".to_owned());
        args.push(profile.to_owned());
        Ok(args)
    }

    fn summarize_client_failure(raw_output: &str) -> String {
        let lower = raw_output.to_ascii_lowercase();
        if lower.contains("rejected") || lower.contains("denied") {
            "Connessione rifiutata o scaduta sull'host remoto.".to_owned()
        } else if lower.contains("invalid pairing code") {
            "PIN o Chiave errati: controlla la Chiave Personale/Amico.".to_owned()
        } else if lower.contains("rate limited") || lower.contains("too many failed") {
            "Troppi tentativi: attendi 30 secondi e riprova.".to_owned()
        } else if lower.contains("timed out") || lower.contains("timeout") {
            "Host non raggiungibile: verifica che Velox sia avviato.".to_owned()
        } else if lower.contains("connection lost") {
            "Connessione chiusa: verifica Chiave/PIN e rete.".to_owned()
        } else {
            "Connessione fallita: verifica indirizzo e Chiave/PIN.".to_owned()
        }
    }

    fn set_client_feedback(ctx: &DashboardContext, message: String, is_err: bool) {
        if let Ok(mut fb) = ctx.client_feedback.lock() {
            fb.message = message;
            fb.is_err = is_err;
        }
    }

    fn post_message_if_alive(hwnd_slot: &AtomicIsize, hwnd_raw: isize, msg: u32) -> bool {
        if hwnd_slot.load(Ordering::SeqCst) == hwnd_raw && hwnd_raw != 0 {
            let target_hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            return unsafe { PostMessageW(target_hwnd, msg, WPARAM(0), LPARAM(0)) }.is_ok();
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

    fn query_signaling_online_friends(
        remote_friends: &[FriendEntry],
        fallback_signaling: Option<&str>,
    ) -> HashSet<String> {
        let mut by_server: HashMap<String, Vec<String>> = HashMap::new();
        for friend in remote_friends {
            let Some(sig) = friend
                .signaling_server
                .as_deref()
                .or(fallback_signaling)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let list = by_server.entry(sig.to_owned()).or_default();
            if list.len() < MAX_PRESENCE_QUERY_PEERS
                && !list.iter().any(|id| id.eq_ignore_ascii_case(&friend.velox_id))
            {
                list.push(friend.velox_id.clone());
            }
        }
        if by_server.is_empty() {
            return HashSet::new();
        }
        let Ok(token) = generate_auth_token() else {
            return HashSet::new();
        };
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
        else {
            return HashSet::new();
        };
        let suffix = u32::from_be_bytes([token[0], token[1], token[2], token[3]]);
        let requester_id = format!("velox-pres-{suffix:08x}");

        let mut online = HashSet::new();
        rt.block_on(async move {
            for (server_str, peer_ids) in by_server {
                let Ok(mut addrs) = tokio::net::lookup_host(server_str.as_str()).await else {
                    continue;
                };
                let mut chosen: Option<SocketAddr> = None;
                for addr in &mut addrs {
                    if addr.is_ipv4() {
                        chosen = Some(addr);
                        break;
                    }
                    if chosen.is_none() {
                        chosen = Some(addr);
                    }
                }
                let Some(server_addr) = chosen else {
                    continue;
                };
                let bind_addr = if server_addr.is_ipv6() {
                    "[::]:0"
                } else {
                    "0.0.0.0:0"
                };
                let Ok(sock) = tokio::net::UdpSocket::bind(bind_addr).await else {
                    continue;
                };
                let Ok(local_addr) = sock.local_addr() else {
                    continue;
                };
                if register_peer(
                    &sock,
                    server_addr,
                    &requester_id,
                    local_addr,
                    token,
                    Duration::from_secs(2),
                )
                .await
                .is_err()
                {
                    continue;
                }
                if let Ok(found) = check_presence_on_socket(
                    &sock,
                    server_addr,
                    &requester_id,
                    token,
                    &peer_ids,
                    Duration::from_millis(1500),
                )
                .await
                {
                    for (peer_id, _) in found {
                        online.insert(peer_id);
                    }
                }
            }
            online
        })
    }

    fn spawn_background_peer_refresh(hwnd: HWND, ctx: &DashboardContext, manual: bool) {
        if ctx
            .peer_refresh_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        if manual {
            set_client_feedback(ctx, "Aggiornamento amici e dispositivi...".to_owned(), false);
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }

        let (self_ts_ip, fallback_sig) = {
            let st = ctx.state.borrow();
            (
                st.live.tailscale_ip.clone(),
                st.live.signaling_server.clone(),
            )
        };
        let remote_friends: Vec<FriendEntry> = ctx
            .config
            .friends_store
            .read()
            .map(|s| {
                s.entries
                    .iter()
                    .filter(|e| !is_local_invite_entry(e))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let refresh_state = Arc::clone(&ctx.peer_refresh_state);
        let in_flight = Arc::clone(&ctx.peer_refresh_in_flight);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;

        let spawn_res = std::thread::Builder::new()
            .name("velox-peer-refresh".to_owned())
            .spawn(move || {
                let _reset = ResetAtomicFlagGuard(in_flight);
                let ts_peers = super::discover_tailscale_status_peers(self_ts_ip.as_deref());
                let online_ids =
                    query_signaling_online_friends(&remote_friends, fallback_sig.as_deref());
                if let Ok(mut guard) = refresh_state.lock() {
                    guard.tailscale_peers = ts_peers;
                    guard.online_friend_ids = online_ids;
                    guard.manual_trigger = manual;
                }
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_PEERS_UPDATED);
            });

        if spawn_res.is_err() {
            ctx.peer_refresh_in_flight.store(false, Ordering::SeqCst);
            if manual {
                set_client_feedback(ctx, "Errore avvio aggiornamento lista.".to_owned(), true);
            }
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

        let (candidate_ips, self_ts_ip) = {
            let st = ctx.state.borrow();
            let mut ips = Vec::with_capacity(9);
            let typed_target = read_window_text(st.edit_target);
            if let Some(ip) = extract_host_ip_from_target(&typed_target) {
                ips.push(ip);
            }
            for peer in st.tailscale_peers.iter().take(8) {
                if !ips.iter().any(|existing| existing == &peer.ip) {
                    ips.push(peer.ip.clone());
                }
            }
            (ips, st.live.tailscale_ip.clone())
        };
        let config_dir = ctx.config.config_dir.clone();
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
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_UPDATE_EVENT);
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
                    if !post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_UPDATE_EVENT) {
                        shutdown.store(true, Ordering::SeqCst);
                    }
                }
                Err(err) => {
                    if let Ok(mut guard) = update_ui.lock() {
                        guard.busy = UpdateBusy::Idle;
                        guard.pending_feedback =
                            Some((format!("Aggiornamento fallito: {err}"), true));
                    }
                    let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_UPDATE_EVENT);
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
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_REFRESH_STATUS);
            });

        if let Err(err) = spawn_res {
            set_client_feedback(ctx, format!("Errore avvio viewer: {err}"), true);
        }
    }

    fn spawn_viewer_process(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_label: &str,
        args: Vec<String>,
    ) {
        let Some((viewer_exe, viewer_args)) = resolve_viewer_command(args.clone()) else {
            tracing::warn!("current_exe unavailable on disk; launching embedded viewer in-process");
            launch_viewer_in_process(hwnd, ctx, target_label, args);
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
                            let _ = post_message_if_alive(
                                &hwnd_slot,
                                hwnd_raw,
                                WM_VELOX_REFRESH_STATUS,
                            );
                        }
                    });
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    exe = %viewer_exe.display(),
                    "viewer subprocess spawn failed; falling back to in-process viewer"
                );
                launch_viewer_in_process(hwnd, ctx, target_label, args);
            }
        }
    }

    fn launch_client_from_ui(hwnd: HWND, ctx: &DashboardContext) {
        let (
            target_raw,
            pin_raw,
            access_key_raw,
            profile_idx,
            codec_idx,
            selected_friend_id,
            fallback_sig,
        ) = {
            let st = ctx.state.borrow();
            (
                read_window_text(st.edit_target),
                read_window_text(st.edit_pin),
                read_window_text(st.edit_access_key),
                read_combo_index(st.combo_profile),
                read_combo_index(st.combo_codec),
                st.selected_friend_id.clone(),
                st.live.signaling_server.clone(),
            )
        };

        let profile = match profile_idx {
            1 => "cellular",
            2 => "ultra",
            _ => "auto",
        };
        let codec = codec_arg_from_combo_index(codec_idx);

        // 1. Selected Friend from unified Friends combo -> multi-endpoint automatic P2P launch!
        if let Some(ref friend_id) = selected_friend_id {
            let friend_opt = ctx
                .config
                .friends_store
                .read()
                .ok()
                .and_then(|store| store.find_by_id(friend_id).cloned());
            if let Some(friend) = friend_opt {
                if is_local_invite_entry(&friend) {
                    set_client_feedback(
                        ctx,
                        "Chiave ospite per accedere a QUESTO PC (usa − per revocarla).".to_owned(),
                        true,
                    );
                    return;
                }
                match build_friend_launch_args(&friend, fallback_sig.as_deref(), profile, codec) {
                    Ok(args) => {
                        spawn_viewer_process(hwnd, ctx, &friend.name, args);
                        return;
                    }
                    Err(msg) => {
                        set_client_feedback(ctx, msg, true);
                        return;
                    }
                }
            }
        }

        // 2. Direct `velox://friend?...` pasted into Target box -> decode & multi-endpoint launch!
        let trimmed_target = target_raw.trim();
        if starts_with_ignore_ascii_case(trimmed_target, "velox://friend?") {
            match decode_friend_code(trimmed_target) {
                Ok(friend) => {
                    match build_friend_launch_args(&friend, fallback_sig.as_deref(), profile, codec)
                    {
                        Ok(args) => {
                            spawn_viewer_process(hwnd, ctx, &friend.name, args);
                            return;
                        }
                        Err(msg) => {
                            set_client_feedback(ctx, msg, true);
                            return;
                        }
                    }
                }
                Err(err) => {
                    set_client_feedback(ctx, format!("Codice amico non valido: {err}"), true);
                    return;
                }
            }
        }

        // 3. Fallback: `velox://pair?...`, Tailscale IP, or manual IP/hostname + PIN/Key.
        let effective_pin = if pin_raw.trim().is_empty() && access_key_raw.trim().len() >= 4 {
            access_key_raw.trim().to_owned()
        } else {
            pin_raw
        };

        let args = match build_client_launch_args(&target_raw, &effective_pin, profile, codec) {
            Ok(a) => a,
            Err(msg) => {
                set_client_feedback(ctx, msg, true);
                return;
            }
        };

        save_last_target(&ctx.config.config_dir, &target_raw);
        let target_label = trimmed_target.to_owned();
        spawn_viewer_process(hwnd, ctx, &target_label, args);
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

    fn apply_edit_padding_and_limit(edit: HWND, limit: usize, dpi: u32) {
        if edit.0.is_null() {
            return;
        }
        const EM_SETMARGINS_MSG: u32 = 0x00D3;
        const EC_MARGINS_BOTH: usize = 0x0001 | 0x0002;
        let pad_x = (scale_px(6, dpi) as u32) & 0xFFFF;
        let margin_lparam = LPARAM(((pad_x << 16) | pad_x) as isize);
        unsafe {
            SendMessageW(edit, EM_SETLIMITTEXT, WPARAM(limit), LPARAM(0));
            SendMessageW(edit, EM_SETMARGINS_MSG, WPARAM(EC_MARGINS_BOTH), margin_lparam);
        }
    }

    struct DarkEditSpec<'a> {
        box_dip: (i32, i32, i32, i32),
        id: usize,
        text: &'a str,
        font: HFONT,
        limit: usize,
    }

    fn create_dark_edit(
        parent: HWND,
        hinstance: HINSTANCE,
        dpi: u32,
        spec: DarkEditSpec<'_>,
    ) -> HWND {
        let s = |dip: i32| scale_px(dip, dpi);
        let (x, y, w, h) = spec.box_dip;
        let style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        let edit = create_child_control(
            parent,
            hinstance,
            ControlSpec {
                class_name: "EDIT",
                text: spec.text,
                style,
                rect: rect_wh(s(x + 3), s(y + 5), s(w - 6), s(h - 9)),
                id: spec.id,
                font: spec.font,
            },
        );
        apply_edit_padding_and_limit(edit, spec.limit, dpi);
        edit
    }

    fn apply_dark_combobox_style(combo: HWND, dpi: u32) {
        if combo.0.is_null() {
            return;
        }
        let combo_theme = encode_wide_null("DarkMode_CFD");
        let list_theme = encode_wide_null("DarkMode_Explorer");
        unsafe {
            let _ = SetWindowTheme(
                combo,
                PCWSTR::from_raw(combo_theme.as_ptr()),
                PCWSTR::null(),
            );
            let mut cbi = COMBOBOXINFO {
                cbSize: std::mem::size_of::<COMBOBOXINFO>() as u32,
                ..COMBOBOXINFO::default()
            };
            if GetComboBoxInfo(combo, &mut cbi).is_ok() && !cbi.hwndList.0.is_null() {
                let _ = SetWindowTheme(
                    cbi.hwndList,
                    PCWSTR::from_raw(list_theme.as_ptr()),
                    PCWSTR::null(),
                );
            }
            // Match closed selection height (`-1`) with 30 DIP dark inputs and list rows (`0`) to 26 DIPs.
            let closed_h = scale_px(24, dpi).max(18) as isize;
            let row_h = scale_px(26, dpi).max(18) as isize;
            SendMessageW(combo, CB_SETITEMHEIGHT, WPARAM(usize::MAX), LPARAM(closed_h));
            SendMessageW(combo, CB_SETITEMHEIGHT, WPARAM(0), LPARAM(row_h));
        }
    }

    fn read_combo_item_text(combo: HWND, item_id: u32) -> Option<String> {
        if combo.0.is_null() || item_id == u32::MAX {
            return None;
        }
        let len = unsafe {
            SendMessageW(combo, CB_GETLBTEXTLEN, WPARAM(item_id as usize), LPARAM(0)).0
        };
        if !(1..=4096).contains(&len) {
            return None;
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = unsafe {
            SendMessageW(
                combo,
                CB_GETLBTEXT,
                WPARAM(item_id as usize),
                LPARAM(buf.as_mut_ptr() as isize),
            )
            .0
        };
        if copied <= 0 {
            return None;
        }
        let end = (copied as usize).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    unsafe fn draw_owner_combobox(dis: &DRAWITEMSTRUCT, gdi: &DashboardGdi, dpi: u32) {
        let is_combo_edit = (dis.itemState.0 & ODS_COMBOBOXEDIT.0) != 0;
        let is_selected = (dis.itemState.0 & ODS_SELECTED.0) != 0;
        let is_disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;
        let is_placeholder = dis.CtlID as usize == ID_COMBO_PEERS && dis.itemID == 0;
        let highlight = is_selected && !is_disabled;

        let bg_brush = if highlight {
            gdi.brush_combo_sel
        } else {
            gdi.brush_input
        };
        let _ = FillRect(dis.hDC, &dis.rcItem, bg_brush);

        if highlight {
            if !is_combo_edit {
                let accent_w = scale_px(3, dpi).max(2);
                let accent_rc = RECT {
                    left: dis.rcItem.left,
                    top: dis.rcItem.top,
                    right: (dis.rcItem.left + accent_w).min(dis.rcItem.right),
                    bottom: dis.rcItem.bottom,
                };
                let _ = FillRect(dis.hDC, &accent_rc, gdi.brush_cyan);
            }
            let _ = FrameRect(dis.hDC, &dis.rcItem, gdi.brush_border);
        }

        let Some(text) = read_combo_item_text(dis.hwndItem, dis.itemID) else {
            return;
        };

        let text_col = if highlight {
            COL_CYAN
        } else if is_disabled || is_placeholder {
            COL_TEXT_MUTED
        } else {
            COL_TEXT_PRIMARY
        };
        let font = if highlight && !is_combo_edit {
            gdi.font_body_bold
        } else {
            gdi.font_body
        };

        let pad_l = scale_px(8, dpi);
        let pad_r = scale_px(6, dpi);
        let text_rc = RECT {
            left: (dis.rcItem.left + pad_l).min(dis.rcItem.right),
            top: dis.rcItem.top,
            right: (dis.rcItem.right - pad_r).max(dis.rcItem.left),
            bottom: dis.rcItem.bottom,
        };
        draw_text_line(dis.hDC, font, text_col, &text, text_rc, TextAlign::Left);
    }

    unsafe fn draw_dark_input_frame(
        hdc: HDC,
        gdi: &DashboardGdi,
        dpi: u32,
        (x, y, w, h): (i32, i32, i32, i32),
    ) {
        let s = |dip: i32| scale_px(dip, dpi);
        let prev_brush = SelectObject(hdc, HGDIOBJ(gdi.brush_input.0));
        let prev_pen = SelectObject(hdc, HGDIOBJ(gdi.pen_border.0));
        let r = s(8);
        let _ = RoundRect(hdc, s(x), s(y), s(x + w), s(y + h), r, r);
        SelectObject(hdc, prev_pen);
        SelectObject(hdc, prev_brush);
    }

    struct PillBadgeSpec<'a> {
        rect: RECT,
        radius: i32,
        bg: HBRUSH,
        text_col: COLORREF,
        font: HFONT,
        text: &'a str,
    }

    unsafe fn draw_pill_badge(hdc: HDC, pen_border: HPEN, spec: PillBadgeSpec<'_>) {
        let prev_brush = SelectObject(hdc, HGDIOBJ(spec.bg.0));
        let prev_pen = SelectObject(hdc, HGDIOBJ(pen_border.0));
        let _ = RoundRect(
            hdc,
            spec.rect.left,
            spec.rect.top,
            spec.rect.right,
            spec.rect.bottom,
            spec.radius,
            spec.radius,
        );
        SelectObject(hdc, prev_pen);
        SelectObject(hdc, prev_brush);
        draw_text_line(
            hdc,
            spec.font,
            spec.text_col,
            spec.text,
            spec.rect,
            TextAlign::Center,
        );
    }

    unsafe fn draw_text_wrapped(
        hdc: HDC,
        font: HFONT,
        color: COLORREF,
        text: &str,
        mut rect: RECT,
    ) {
        let prev_font = SelectObject(hdc, HGDIOBJ(font.0));
        SetTextColor(hdc, color);
        SetBkMode(hdc, TRANSPARENT);
        let mut wide = encode_wide_null(text);
        let wide_len = wide.len().saturating_sub(1);
        let _ = DrawTextW(
            hdc,
            &mut wide[..wide_len],
            &mut rect,
            DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX,
        );
        SelectObject(hdc, prev_font);
    }

    fn compute_outer_window_size(
        client_w_dip: i32,
        client_h_dip: i32,
        style: WINDOW_STYLE,
        ex_style: WINDOW_EX_STYLE,
        dpi: u32,
    ) -> (i32, i32) {
        let mut wr = RECT {
            left: 0,
            top: 0,
            right: scale_px(client_w_dip, dpi),
            bottom: scale_px(client_h_dip, dpi),
        };
        if unsafe { AdjustWindowRectExForDpi(&mut wr, style, false, ex_style, dpi) }.is_ok() {
            (wr.right - wr.left, wr.bottom - wr.top)
        } else {
            (
                scale_px(client_w_dip + 16, dpi),
                scale_px(client_h_dip + 39, dpi),
            )
        }
    }

    // -------------------------------------------------------------------------
    // Native Dark Win32 Modals (`Invita Amico` & `+ Amico / Signaling`)
    // -------------------------------------------------------------------------

    struct ParentEnableGuard(HWND);

    impl Drop for ParentEnableGuard {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                unsafe {
                    let _ = EnableWindow(self.0, true);
                    let _ = SetForegroundWindow(self.0);
                }
            }
        }
    }

    struct ModalClassGuard {
        class_wide: Vec<u16>,
        hinstance: HINSTANCE,
    }

    impl Drop for ModalClassGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = UnregisterClassW(
                    PCWSTR::from_raw(self.class_wide.as_ptr()),
                    self.hinstance,
                );
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ModalKind {
        InviteFriend,
        AddFriend,
    }

    enum ModalOutcome {
        InviteCreated {
            friend_name: String,
            access: FriendAccess,
        },
        FriendAdded(FriendEntry),
        SignalingUpdated(Option<String>),
    }

    struct ModalContext<'a> {
        kind: ModalKind,
        dpi: u32,
        gdi: &'a DashboardGdi,
        edit_primary: HWND,
        combo_access: HWND,
        edit_signaling: HWND,
        on_signaling_saved: Option<&'a super::SignalingSaveCallback>,
        feedback: RefCell<(String, bool)>,
        done: RefCell<bool>,
        outcome: RefCell<Option<ModalOutcome>>,
    }

    unsafe fn paint_modal(hwnd: HWND, mctx: &ModalContext<'_>) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.0.is_null() {
            return;
        }
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let _ = FillRect(hdc, &rc, mctx.gdi.brush_bg);

        let s = |dip: i32| scale_px(dip, mctx.dpi);
        let (fb_msg, fb_err) = mctx.feedback.borrow().clone();

        match mctx.kind {
            ModalKind::InviteFriend => {
                draw_text_line(
                    hdc,
                    mctx.gdi.font_section,
                    COL_CYAN,
                    "NOME DELL'AMICO (ES. MARCO)",
                    rect_wh(s(20), s(18), s(340), s(18)),
                    TextAlign::Left,
                );
                draw_dark_input_frame(hdc, mctx.gdi, mctx.dpi, RECT_MODAL_INVITE_NAME);
                draw_text_line(
                    hdc,
                    mctx.gdi.font_section,
                    COL_CYAN,
                    "PERMESSO DI ACCESSO",
                    rect_wh(s(20), s(84), s(340), s(18)),
                    TextAlign::Left,
                );
                if !fb_msg.is_empty() {
                    draw_text_line(
                        hdc,
                        mctx.gdi.font_small,
                        if fb_err { COL_ROSE } else { COL_EMERALD },
                        &fb_msg,
                        rect_wh(s(20), s(144), s(340), s(18)),
                        TextAlign::Left,
                    );
                }
            }
            ModalKind::AddFriend => {
                draw_text_line(
                    hdc,
                    mctx.gdi.font_section,
                    COL_CYAN,
                    "INCOLLA CODICE INVITO (velox://friend?...)",
                    rect_wh(s(20), s(16), s(400), s(18)),
                    TextAlign::Left,
                );
                draw_dark_input_frame(hdc, mctx.gdi, mctx.dpi, RECT_MODAL_ADD_CODE);
                let div_rect = rect_wh(s(20), s(122), s(400), s(1).max(1));
                let _ = FillRect(hdc, &div_rect, mctx.gdi.brush_border);
                draw_text_line(
                    hdc,
                    mctx.gdi.font_section,
                    COL_TEXT_MUTED,
                    "SERVER SIGNALING P2P (OPZIONALE, ES. HOST:47985)",
                    rect_wh(s(20), s(132), s(400), s(18)),
                    TextAlign::Left,
                );
                draw_dark_input_frame(hdc, mctx.gdi, mctx.dpi, RECT_MODAL_ADD_SIG);
                if !fb_msg.is_empty() {
                    draw_text_wrapped(
                        hdc,
                        mctx.gdi.font_small,
                        if fb_err { COL_ROSE } else { COL_EMERALD },
                        &fb_msg,
                        rect_wh(s(20), s(194), s(400), s(36)),
                    );
                }
            }
        }

        let _ = EndPaint(hwnd, &ps);
    }

    unsafe fn draw_modal_button(dis: &DRAWITEMSTRUCT, mctx: &ModalContext<'_>) {
        let cmd_id = dis.CtlID as usize;
        let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
        let (bg_col, border_col, text_col) = if cmd_id == CMD_MODAL_SUBMIT {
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
        };

        let _ = FillRect(dis.hDC, &dis.rcItem, mctx.gdi.brush_bg);
        let brush = CreateSolidBrush(bg_col);
        let pen = CreatePen(PS_SOLID, 1, border_col);
        let prev_brush = SelectObject(dis.hDC, HGDIOBJ(brush.0));
        let prev_pen = SelectObject(dis.hDC, HGDIOBJ(pen.0));
        let radius = scale_px(9, mctx.dpi);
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
            mctx.gdi.font_body_bold,
            text_col,
            &label,
            dis.rcItem,
            TextAlign::Center,
        );
    }

    unsafe extern "system" fn modal_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ModalContext<'_>;
        match msg {
            WM_PAINT => {
                if !ptr.is_null() {
                    paint_modal(hwnd, &*ptr);
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_MEASUREITEM => {
                if lparam.0 != 0 {
                    let mis = &mut *(lparam.0 as *mut MEASUREITEMSTRUCT);
                    if mis.CtlType == ODT_COMBOBOX {
                        let dpi = if !ptr.is_null() {
                            (*ptr).dpi
                        } else {
                            GetDpiForWindow(hwnd).max(96)
                        };
                        mis.itemHeight = scale_px(26, dpi).max(18) as u32;
                        return LRESULT(1);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DRAWITEM => {
                if !ptr.is_null() && lparam.0 != 0 {
                    let dis = &*(lparam.0 as *const DRAWITEMSTRUCT);
                    let mctx = &*ptr;
                    if dis.CtlType == ODT_COMBOBOX {
                        draw_owner_combobox(dis, mctx.gdi, mctx.dpi);
                    } else {
                        draw_modal_button(dis, mctx);
                    }
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                    SetTextColor(hdc, COL_TEXT_PRIMARY);
                    SetBkColor(hdc, COL_INPUT_BG);
                    return LRESULT(mctx.gdi.brush_input.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                    SetTextColor(hdc, COL_TEXT_PRIMARY);
                    SetBkColor(hdc, COL_BG);
                    return LRESULT(mctx.gdi.brush_bg.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_COMMAND => {
                let cmd = wparam.0 & 0xFFFF;
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    match cmd {
                        CMD_MODAL_SUBMIT => match mctx.kind {
                            ModalKind::InviteFriend => {
                                let name = read_window_text(mctx.edit_primary);
                                let access = match read_combo_index(mctx.combo_access) {
                                    1 => FriendAccess::Unattended,
                                    2 => FriendAccess::ViewOnly,
                                    _ => FriendAccess::AskApproval,
                                };
                                *mctx.outcome.borrow_mut() = Some(ModalOutcome::InviteCreated {
                                    friend_name: name,
                                    access,
                                });
                                *mctx.done.borrow_mut() = true;
                                let _ = DestroyWindow(hwnd);
                            }
                            ModalKind::AddFriend => {
                                let raw_code = read_window_text(mctx.edit_primary);
                                match parse_add_friend_modal_input(&raw_code) {
                                    Ok(entry) => {
                                        *mctx.outcome.borrow_mut() =
                                            Some(ModalOutcome::FriendAdded(entry));
                                        *mctx.done.borrow_mut() = true;
                                        let _ = DestroyWindow(hwnd);
                                    }
                                    Err(msg) => {
                                        *mctx.feedback.borrow_mut() = (msg, true);
                                        let _ = InvalidateRect(hwnd, None, false);
                                    }
                                }
                            }
                        },
                        CMD_MODAL_SAVE_SIGNALING => {
                            let raw_sig = read_window_text(mctx.edit_signaling);
                            let trimmed = raw_sig.trim().to_owned();
                            let opt = if trimmed.is_empty() {
                                None
                            } else {
                                Some(trimmed)
                            };
                            if let Some(cb) = mctx.on_signaling_saved {
                                match cb(opt) {
                                    Ok(saved) => {
                                        let msg = match saved {
                                            Some(ref s) => format!("Signaling salvato: {s}"),
                                            None => "Server Signaling rimosso.".to_owned(),
                                        };
                                        *mctx.feedback.borrow_mut() = (msg, false);
                                        *mctx.outcome.borrow_mut() =
                                            Some(ModalOutcome::SignalingUpdated(saved));
                                    }
                                    Err(err) => {
                                        let msg = if err.starts_with("Servizio protetto:") {
                                            err
                                        } else {
                                            format!("Errore: {err}")
                                        };
                                        *mctx.feedback.borrow_mut() = (msg, true);
                                    }
                                }
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        CMD_MODAL_CANCEL => {
                            *mctx.done.borrow_mut() = true;
                            let _ = DestroyWindow(hwnd);
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    *mctx.done.borrow_mut() = true;
                }
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    *mctx.done.borrow_mut() = true;
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    struct ModalDialogParams<'a> {
        parent: HWND,
        hinstance: HINSTANCE,
        dpi: u32,
        gdi: &'a DashboardGdi,
        kind: ModalKind,
        default_primary: &'a str,
        default_signaling: &'a str,
        on_signaling_saved: Option<&'a super::SignalingSaveCallback>,
    }

    unsafe fn run_modal_dialog(params: ModalDialogParams<'_>) -> Option<ModalOutcome> {
        let ModalDialogParams {
            parent,
            hinstance,
            dpi,
            gdi,
            kind,
            default_primary,
            default_signaling,
            on_signaling_saved,
        } = params;
        let class_wide = encode_wide_null(MODAL_CLASS_NAME);
        let cursor = LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(modal_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            lpszClassName: PCWSTR::from_raw(class_wide.as_ptr()),
            ..WNDCLASSEXW::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return None;
        }
        let _class_guard = ModalClassGuard {
            class_wide: class_wide.clone(),
            hinstance,
        };

        let s = |dip: i32| scale_px(dip, dpi);
        let modal_style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let (client_w_dip, client_h_dip, title) = match kind {
            ModalKind::InviteFriend => (380, 224, "Invita Amico"),
            ModalKind::AddFriend => (440, 292, "Aggiungi Amico & Signaling"),
        };
        let (win_w, win_h) = compute_outer_window_size(
            client_w_dip,
            client_h_dip,
            modal_style,
            WS_EX_DLGMODALFRAME,
            dpi,
        );

        let mut parent_rc = RECT::default();
        let (pos_x, pos_y) = if GetWindowRect(parent, &mut parent_rc).is_ok() {
            let pw = parent_rc.right - parent_rc.left;
            let ph = parent_rc.bottom - parent_rc.top;
            (
                (parent_rc.left + (pw - win_w) / 2).max(16),
                (parent_rc.top + (ph - win_h) / 2).max(16),
            )
        } else {
            (100, 100)
        };

        let title_wide = encode_wide_null(title);
        let Ok(dlg) = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            PCWSTR::from_raw(class_wide.as_ptr()),
            PCWSTR::from_raw(title_wide.as_ptr()),
            modal_style,
            pos_x,
            pos_y,
            win_w,
            win_h,
            parent,
            HMENU::default(),
            hinstance,
            None,
        ) else {
            return None;
        };

        let dark_mode: i32 = 1;
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_mode as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );

        let btn_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32);
        let combo_style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32);

        let (edit_primary, combo_access, edit_signaling) = match kind {
            ModalKind::InviteFriend => {
                let edit_name = create_dark_edit(
                    dlg,
                    hinstance,
                    dpi,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_INVITE_NAME,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: default_primary,
                        font: gdi.font_body,
                        limit: 64,
                    },
                );

                let combo = create_child_control(
                    dlg,
                    hinstance,
                    ControlSpec {
                        class_name: "COMBOBOX",
                        text: "",
                        style: combo_style,
                        rect: rect_wh(s(20), s(106), s(340), s(140)),
                        id: ID_MODAL_COMBO_ACCESS,
                        font: gdi.font_body,
                    },
                );
                apply_dark_combobox_style(combo, dpi);
                for opt in [
                    "Chiedi conferma (Consigliato)",
                    "Accesso libero (Senza conferma)",
                    "Solo vista (Senza controllo)",
                ] {
                    let wide = encode_wide_null(opt);
                    SendMessageW(combo, CB_ADDSTRING, WPARAM(0), LPARAM(wide.as_ptr() as isize));
                }
                SendMessageW(combo, CB_SETCURSEL, WPARAM(0), LPARAM(0));

                let _btn_ok = create_child_control(
                    dlg,
                    hinstance,
                    ControlSpec {
                        class_name: "BUTTON",
                        text: "Crea & Copia Invito",
                        style: btn_style,
                        rect: rect_wh(s(20), s(170), s(222), s(36)),
                        id: CMD_MODAL_SUBMIT,
                        font: gdi.font_body_bold,
                    },
                );
                let _btn_cancel = create_child_control(
                    dlg,
                    hinstance,
                    ControlSpec {
                        class_name: "BUTTON",
                        text: "Annulla",
                        style: btn_style,
                        rect: rect_wh(s(252), s(170), s(108), s(36)),
                        id: CMD_MODAL_CANCEL,
                        font: gdi.font_body_bold,
                    },
                );
                (edit_name, combo, HWND::default())
            }
            ModalKind::AddFriend => {
                let edit_code = create_dark_edit(
                    dlg,
                    hinstance,
                    dpi,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_ADD_CODE,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: default_primary,
                        font: gdi.font_mono,
                        limit: 2048,
                    },
                );

                let _btn_add = create_child_control(
                    dlg,
                    hinstance,
                    ControlSpec {
                        class_name: "BUTTON",
                        text: "Aggiungi Amico",
                        style: btn_style,
                        rect: rect_wh(s(20), s(76), s(400), s(34)),
                        id: CMD_MODAL_SUBMIT,
                        font: gdi.font_body_bold,
                    },
                );

                let edit_sig = create_dark_edit(
                    dlg,
                    hinstance,
                    dpi,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_ADD_SIG,
                        id: ID_MODAL_EDIT_SIGNALING,
                        text: default_signaling,
                        font: gdi.font_mono,
                        limit: 256,
                    },
                );

                let _btn_save_sig = create_child_control(
                    dlg,
                    hinstance,
                    ControlSpec {
                        class_name: "BUTTON",
                        text: "Salva Server",
                        style: btn_style,
                        rect: rect_wh(s(304), s(154), s(116), s(30)),
                        id: CMD_MODAL_SAVE_SIGNALING,
                        font: gdi.font_body_bold,
                    },
                );

                let _btn_close = create_child_control(
                    dlg,
                    hinstance,
                    ControlSpec {
                        class_name: "BUTTON",
                        text: "Chiudi",
                        style: btn_style,
                        rect: rect_wh(s(304), s(240), s(116), s(34)),
                        id: CMD_MODAL_CANCEL,
                        font: gdi.font_body_bold,
                    },
                );
                (edit_code, HWND::default(), edit_sig)
            }
        };

        let mctx = ModalContext {
            kind,
            dpi,
            gdi,
            edit_primary,
            combo_access,
            edit_signaling,
            on_signaling_saved,
            feedback: RefCell::new((String::new(), false)),
            done: RefCell::new(false),
            outcome: RefCell::new(None),
        };
        SetWindowLongPtrW(dlg, GWLP_USERDATA, std::ptr::from_ref(&mctx) as isize);

        let _enable_guard = ParentEnableGuard(parent);
        let _ = EnableWindow(parent, false);
        let _ = ShowWindow(dlg, SW_SHOW);
        let _ = SetForegroundWindow(dlg);
        let _ = SetFocus(edit_primary);
        SendMessageW(edit_primary, EM_SETSEL, WPARAM(0), LPARAM(-1));

        let mut msg = MSG::default();
        while !*mctx.done.borrow() && IsWindow(dlg).as_bool() {
            let ret = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
            if ret <= 0 {
                if ret == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            if msg.message == WM_KEYDOWN {
                let vk = msg.wParam.0 as u16;
                if vk == VK_ESCAPE.0 {
                    let _ = PostMessageW(dlg, WM_CLOSE, WPARAM(0), LPARAM(0));
                    continue;
                }
                if vk == VK_RETURN.0 {
                    let target_cmd = if !edit_signaling.0.is_null() && msg.hwnd == edit_signaling {
                        CMD_MODAL_SAVE_SIGNALING
                    } else {
                        CMD_MODAL_SUBMIT
                    };
                    let _ = PostMessageW(dlg, WM_COMMAND, WPARAM(target_cmd), LPARAM(0));
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if IsWindow(dlg).as_bool() {
            SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
            let _ = DestroyWindow(dlg);
        }

        mctx.outcome.into_inner()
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

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };

        let hwnd = match unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(class_name.as_ptr()),
                PCWSTR::from_raw(window_title.as_ptr()),
                style,
                ((screen_w - DASHBOARD_CLIENT_W) / 2).max(20),
                ((screen_h - DASHBOARD_CLIENT_H) / 2).max(20),
                DASHBOARD_CLIENT_W,
                DASHBOARD_CLIENT_H,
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
        let (win_w, win_h) = compute_outer_window_size(
            DASHBOARD_CLIENT_W,
            DASHBOARD_CLIENT_H,
            style,
            WINDOW_EX_STYLE(0),
            dpi,
        );
        unsafe {
            let _ = MoveWindow(
                hwnd,
                ((screen_w - win_w) / 2).max(8),
                ((screen_h - win_h) / 2).max(8),
                win_w,
                win_h,
                false,
            );
        }

        let btn_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32);
        let combo_style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32);
        let combo_peers_style = combo_style | WS_VSCROLL;

        // Top Bar: 1-click Auto-Updater pill between v0.6.0 pill and status badge
        let btn_update = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Aggiorna",
                style: btn_style,
                rect: rect_wh(s(262), s(13), s(106), s(28)),
                id: CMD_CHECK_OR_APPLY_UPDATE,
                font: gdi.font_section,
            },
        );

        // Card 1: Questo PC (Invita Amico + Copia Link + Chiave Personale)
        let _btn_invite = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Invita Amico",
                style: btn_style,
                rect: rect_wh(s(346), s(80), s(140), s(32)),
                id: CMD_INVITE_FRIEND,
                font: gdi.font_body_bold,
            },
        );
        let _btn_copy = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Copia Link",
                style: btn_style,
                rect: rect_wh(s(346), s(118), s(140), s(32)),
                id: CMD_COPY_PRIMARY_URI,
                font: gdi.font_body_bold,
            },
        );

        let initial_key_text = config.initial_access_key.as_deref().unwrap_or("");
        let edit_access_key = create_dark_edit(
            hwnd,
            hinstance,
            dpi,
            DarkEditSpec {
                box_dip: RECT_EDIT_ACCESS_KEY,
                id: ID_EDIT_ACCESS_KEY,
                text: initial_key_text,
                font: gdi.font_mono,
                limit: 64,
            },
        );
        let _btn_save_key = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Salva",
                style: btn_style,
                rect: rect_wh(s(346), s(194), s(140), s(30)),
                id: CMD_SAVE_ACCESS_KEY,
                font: gdi.font_body_bold,
            },
        );

        // Card 2: Amici & Dispositivi (Dark owner-drawn selector + Target + 3-col Key/Quality/Codec + CTA)
        let combo_peers = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "COMBOBOX",
                text: "",
                style: combo_peers_style,
                rect: rect_wh(s(34), s(301), s(280), s(240)),
                id: ID_COMBO_PEERS,
                font: gdi.font_body,
            },
        );
        apply_dark_combobox_style(combo_peers, dpi);
        let _btn_add_friend = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "+ Amico",
                style: btn_style,
                rect: rect_wh(s(322), s(301), s(80), s(30)),
                id: CMD_ADD_FRIEND_DIALOG,
                font: gdi.font_section,
            },
        );
        let _btn_remove_friend = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "−",
                style: btn_style,
                rect: rect_wh(s(408), s(301), s(36), s(30)),
                id: CMD_REMOVE_FRIEND,
                font: gdi.font_body_bold,
            },
        );
        let _btn_refresh = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "↻",
                style: btn_style,
                rect: rect_wh(s(450), s(301), s(36), s(30)),
                id: CMD_REFRESH_PEERS,
                font: gdi.font_body_bold,
            },
        );

        let initial_friends = config
            .friends_store
            .read()
            .map(|s| s.entries.clone())
            .unwrap_or_default();
        let initial_combo_items =
            build_unified_combo_entries(&initial_friends, &HashSet::new(), &[]);
        populate_unified_combo(combo_peers, &initial_combo_items, None);

        let saved_target = load_last_target(&config.config_dir).unwrap_or_default();
        let edit_target = create_dark_edit(
            hwnd,
            hinstance,
            dpi,
            DarkEditSpec {
                box_dip: RECT_EDIT_TARGET,
                id: ID_EDIT_TARGET,
                text: &saved_target,
                font: gdi.font_mono,
                limit: 2048,
            },
        );
        let edit_pin = create_dark_edit(
            hwnd,
            hinstance,
            dpi,
            DarkEditSpec {
                box_dip: RECT_EDIT_PIN,
                id: ID_EDIT_PIN,
                text: initial_key_text,
                font: gdi.font_mono,
                limit: 128,
            },
        );

        let combo_profile = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "COMBOBOX",
                text: "",
                style: combo_style,
                rect: rect_wh(s(250), s(421), s(134), s(150)),
                id: ID_COMBO_PROFILE,
                font: gdi.font_body,
            },
        );
        apply_dark_combobox_style(combo_profile, dpi);
        for item in ["Auto 1080p", "4G 720p", "Ultra 1440p"] {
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

        let combo_codec = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "COMBOBOX",
                text: "",
                style: combo_style,
                rect: rect_wh(s(390), s(421), s(96), s(120)),
                id: ID_COMBO_CODEC,
                font: gdi.font_body,
            },
        );
        apply_dark_combobox_style(combo_codec, dpi);
        for item in ["H.264", "HEVC"] {
            let wide = encode_wide_null(item);
            unsafe {
                SendMessageW(
                    combo_codec,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide.as_ptr() as isize),
                );
            }
        }
        unsafe {
            SendMessageW(combo_codec, CB_SETCURSEL, WPARAM(0), LPARAM(0));
        }

        let _btn_connect = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: "Connetti",
                style: btn_style,
                rect: rect_wh(s(34), s(463), s(452), s(40)),
                id: CMD_CONNECT_CLIENT,
                font: gdi.font_cta,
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
                rect: rect_wh(s(20), s(592), s(234), s(36)),
                id: CMD_HIDE_TRAY,
                font: gdi.font_body_bold,
            },
        );
        let exit_label = if config.companion_service_mode {
            "Chiudi UI"
        } else {
            "Esci"
        };
        let _btn_exit = create_child_control(
            hwnd,
            hinstance,
            ControlSpec {
                class_name: "BUTTON",
                text: exit_label,
                style: btn_style,
                rect: rect_wh(s(266), s(592), s(234), s(36)),
                id: CMD_EXIT,
                font: gdi.font_body_bold,
            },
        );

        let show_on_start = config.show_on_start;
        let initial_feedback = if config.companion_service_mode {
            "Servizio SYSTEM+UAC attivo · UAC e Ctrl+Alt+Canc abilitati".to_owned()
        } else if !config.elevated {
            "Non Admin: esegui scripts\\install-host-elevated.ps1 per UAC & Lock Screen".to_owned()
        } else if config.initial_access_key.is_some() {
            "Chiave fissa attiva · invita amici o usa la chiave sui tuoi device".to_owned()
        } else {
            "Usa 'Invita Amico' o imposta una Chiave Personale fissa".to_owned()
        };
        let initial_feedback_err = !config.elevated && !config.companion_service_mode;

        let live = LiveDisplayInfo::from_config(&config);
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
        let peer_refresh_state = Arc::new(Mutex::new(PeerRefreshState::default()));
        let peer_refresh_in_flight = Arc::new(AtomicBool::new(false));

        let ctx_box = Box::new(DashboardContext {
            config,
            dpi,
            hinstance,
            hwnd_slot: Arc::clone(&hwnd_slot),
            connected_client,
            client_feedback,
            update_ui,
            peer_refresh_state,
            peer_refresh_in_flight,
            gdi,
            state: RefCell::new(DashboardState {
                btn_update,
                edit_access_key,
                combo_peers,
                edit_target,
                edit_pin,
                combo_profile,
                combo_codec,
                combo_items: initial_combo_items,
                tailscale_peers: Vec::new(),
                online_friend_ids: HashSet::new(),
                selected_friend_id: None,
                selected_route_hint: String::new(),
                suppress_target_change: false,
                live,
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

        unsafe {
            let _ = SetTimer(hwnd, TIMER_LIVE_STATUS_ID, LIVE_STATUS_POLL_MS, None);
        }

        if show_on_start {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
        }

        spawn_background_peer_refresh(hwnd, &ctx_box, false);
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

        let dpi = ctx.dpi;
        let (host_fb, host_fb_err, route_hint, live) = {
            let st = ctx.state.borrow();
            (
                st.host_feedback.clone(),
                st.host_feedback_is_err,
                st.selected_route_hint.clone(),
                st.live.clone(),
            )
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

        // Top Bar (`y = 14..52`, `x = 20..500`)
        draw_text_line(
            hdc,
            ctx.gdi.font_title,
            COL_TEXT_PRIMARY,
            "Velox",
            rect_wh(s(20), s(10), s(78), s(32)),
            TextAlign::Left,
        );
        draw_pill_badge(
            hdc,
            ctx.gdi.pen_border,
            PillBadgeSpec {
                rect: rect_wh(s(104), s(16), s(54), s(22)),
                radius: s(11),
                bg: ctx.gdi.brush_input,
                text_col: COL_TEXT_MUTED,
                font: ctx.gdi.font_section,
                text: APP_VERSION_TAG,
            },
        );

        let is_system_active =
            (ctx.config.companion_service_mode && live.service_online) || live.running_as_system;
        let (badge_brush, badge_col, badge_text) = if is_system_active {
            (ctx.gdi.brush_emerald_bg, COL_EMERALD, "● SYSTEM+UAC")
        } else if ctx.config.companion_service_mode && !live.service_online {
            (ctx.gdi.brush_amber_bg, COL_AMBER, "Servizio Off")
        } else if ctx.config.elevated {
            (ctx.gdi.brush_emerald_bg, COL_EMERALD, "● Admin")
        } else {
            (ctx.gdi.brush_amber_bg, COL_AMBER, "Non Admin")
        };
        draw_pill_badge(
            hdc,
            ctx.gdi.pen_border,
            PillBadgeSpec {
                rect: rect_wh(s(378), s(13), s(122), s(28)),
                radius: s(13),
                bg: badge_brush,
                text_col: badge_col,
                font: ctx.gdi.font_section,
                text: badge_text,
            },
        );

        let prev_brush = SelectObject(hdc, HGDIOBJ(ctx.gdi.brush_card.0));
        let prev_pen = SelectObject(hdc, HGDIOBJ(ctx.gdi.pen_border.0));

        // Card 1: QUESTO PC (`x = 20..500`, `w = 480`, `y = 48..258`)
        let _ = RoundRect(hdc, s(20), s(48), s(500), s(258), s(14), s(14));

        draw_text_line(
            hdc,
            ctx.gdi.font_section,
            COL_CYAN,
            "QUESTO PC",
            rect_wh(s(34), s(58), s(130), s(18)),
            TextAlign::Left,
        );
        let (peer_label, peer_col) = match connected_peer {
            Some(peer) => (format!("● {peer}"), COL_EMERALD),
            None if ctx.config.companion_service_mode => (
                if live.service_online {
                    "Companion · Servizio attivo".to_owned()
                } else {
                    "Companion · Servizio fermo".to_owned()
                },
                if live.service_online {
                    COL_EMERALD
                } else {
                    COL_AMBER
                },
            ),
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
            rect_wh(s(172), s(58), s(314), s(18)),
            TextAlign::Right,
        );

        // Hero Velox ID (large bold cyan)
        draw_text_line(
            hdc,
            ctx.gdi.font_ip,
            COL_CYAN,
            &live.velox_id,
            rect_wh(s(34), s(80), s(300), s(28)),
            TextAlign::Left,
        );

        // Endpoint badge pill + primary address
        let (net_badge_w, net_badge_bg, net_badge_col, net_badge_label, primary_addr) =
            if let Some(ref pub_ep) = live.public_endpoint {
                if live.upnp_active {
                    (
                        114,
                        ctx.gdi.brush_emerald_bg,
                        COL_EMERALD,
                        "● Pubblico UPnP",
                        pub_ep.clone(),
                    )
                } else {
                    (
                        84,
                        ctx.gdi.brush_cyan_bg,
                        COL_CYAN,
                        "● Pubblico",
                        pub_ep.clone(),
                    )
                }
            } else if let Some(ref ts) = live.tailscale_ip {
                (
                    84,
                    ctx.gdi.brush_cyan_bg,
                    COL_CYAN,
                    "● Tailscale",
                    ts.clone(),
                )
            } else {
                (
                    58,
                    ctx.gdi.brush_input,
                    COL_TEXT_MUTED,
                    "● LAN",
                    format!("{}:{}", live.lan_ip, live.port),
                )
            };
        draw_pill_badge(
            hdc,
            ctx.gdi.pen_border,
            PillBadgeSpec {
                rect: rect_wh(s(34), s(113), s(net_badge_w), s(22)),
                radius: s(10),
                bg: net_badge_bg,
                text_col: net_badge_col,
                font: ctx.gdi.font_section,
                text: net_badge_label,
            },
        );
        let addr_x = 34 + net_badge_w + 8;
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_PRIMARY,
            &primary_addr,
            rect_wh(s(addr_x), s(113), s(336 - addr_x), s(22)),
            TextAlign::Left,
        );

        // Secondary endpoint + widened PIN badge (`110 DIP` prevents clipping wide glyphs)
        let secondary_ep = if let Some(ref ts) = live.tailscale_ip {
            if live.public_endpoint.is_some() {
                format!("Tailscale: {ts}")
            } else {
                format!("LAN: {}:{}", live.lan_ip, live.port)
            }
        } else {
            format!("LAN: {}:{}", live.lan_ip, live.port)
        };
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            &secondary_ep,
            rect_wh(s(34), s(140), s(186), s(18)),
            TextAlign::Left,
        );
        let pin_label = format!("PIN {}", live.pairing_code);
        draw_pill_badge(
            hdc,
            ctx.gdi.pen_border,
            PillBadgeSpec {
                rect: rect_wh(s(226), s(139), s(110), s(20)),
                radius: s(8),
                bg: ctx.gdi.brush_input,
                text_col: COL_TEXT_PRIMARY,
                font: ctx.gdi.font_section,
                text: &pin_label,
            },
        );

        // Subtle divider inside Card 1
        let div1 = rect_wh(s(34), s(165), s(452), s(1).max(1));
        let _ = FillRect(hdc, &div1, ctx.gdi.brush_border);

        // Personal Access Key label + dark rounded input frame
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Chiave Personale (accesso fisso senza PIN)",
            rect_wh(s(34), s(173), s(452), s(18)),
            TextAlign::Left,
        );
        draw_dark_input_frame(hdc, &ctx.gdi, dpi, RECT_EDIT_ACCESS_KEY);

        // Host feedback
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            if host_fb_err { COL_AMBER } else { COL_EMERALD },
            &host_fb,
            rect_wh(s(34), s(230), s(452), s(18)),
            TextAlign::Left,
        );

        // Card 2: AMICI & DISPOSITIVI (`x = 20..500`, `w = 480`, `y = 268..582`)
        SelectObject(hdc, HGDIOBJ(ctx.gdi.brush_card.0));
        SelectObject(hdc, HGDIOBJ(ctx.gdi.pen_border.0));
        let _ = RoundRect(hdc, s(20), s(268), s(500), s(582), s(14), s(14));

        draw_text_line(
            hdc,
            ctx.gdi.font_section,
            COL_CYAN,
            "AMICI & DISPOSITIVI",
            rect_wh(s(34), s(278), s(210), s(18)),
            TextAlign::Left,
        );
        let (sig_badge, sig_col) = if live.signaling_status.starts_with("Online") {
            (format!("Signaling: ● {}", live.signaling_status), COL_EMERALD)
        } else if live.signaling_server.is_some() {
            (
                format!(
                    "Signaling: {}",
                    if live.signaling_status.is_empty() {
                        "Connessione..."
                    } else {
                        &live.signaling_status
                    }
                ),
                COL_AMBER,
            )
        } else if live.upnp_active {
            ("NAT: ● UPnP diretto".to_owned(), COL_EMERALD)
        } else {
            ("LAN / UPnP / Tailscale".to_owned(), COL_TEXT_MUTED)
        };
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            sig_col,
            &sig_badge,
            rect_wh(s(252), s(278), s(234), s(18)),
            TextAlign::Right,
        );

        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Indirizzo IP o link (velox://pair · velox://friend)",
            rect_wh(s(34), s(340), s(452), s(18)),
            TextAlign::Left,
        );
        draw_dark_input_frame(hdc, &ctx.gdi, dpi, RECT_EDIT_TARGET);

        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Chiave / PIN",
            rect_wh(s(34), s(400), s(210), s(18)),
            TextAlign::Left,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Qualità",
            rect_wh(s(250), s(400), s(134), s(18)),
            TextAlign::Left,
        );
        draw_text_line(
            hdc,
            ctx.gdi.font_small,
            COL_TEXT_MUTED,
            "Codec",
            rect_wh(s(390), s(400), s(96), s(18)),
            TextAlign::Left,
        );
        draw_dark_input_frame(hdc, &ctx.gdi, dpi, RECT_EDIT_PIN);

        if !client_fb.is_empty() {
            draw_text_line(
                hdc,
                ctx.gdi.font_small,
                if client_fb_err { COL_ROSE } else { COL_EMERALD },
                &client_fb,
                rect_wh(s(34), s(510), s(452), s(18)),
                TextAlign::Left,
            );
        }
        if !route_hint.is_empty() {
            draw_text_line(
                hdc,
                ctx.gdi.font_small,
                COL_TEXT_MUTED,
                &route_hint,
                rect_wh(s(34), s(530), s(452), s(18)),
                TextAlign::Left,
            );
        }

        // Micro shortcuts bar at bottom of Card 2
        let div2 = rect_wh(s(34), s(553), s(452), s(1).max(1));
        let _ = FillRect(hdc, &div2, ctx.gdi.brush_border);
        draw_text_line(
            hdc,
            ctx.gdi.font_micro,
            COL_TEXT_MUTED,
            "Ctrl+Alt+End = CAD · Ctrl+Alt+1/2/3 = Bitrate ABR · F11 = Fullscreen",
            rect_wh(s(34), s(558), s(452), s(18)),
            TextAlign::Center,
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
                CMD_CONNECT_CLIENT | CMD_INVITE_FRIEND => (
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
                CMD_EXIT | CMD_REMOVE_FRIEND => (
                    if pressed {
                        COL_BTN_DANGER_PRESSED
                    } else {
                        COL_BTN_DANGER
                    },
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
        let dpi = ctx.dpi;
        let radius = if cmd_id == CMD_CHECK_OR_APPLY_UPDATE {
            scale_px(13, dpi)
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
        let label_font = match cmd_id {
            CMD_CHECK_OR_APPLY_UPDATE | CMD_ADD_FRIEND_DIALOG => ctx.gdi.font_section,
            CMD_CONNECT_CLIENT => ctx.gdi.font_cta,
            _ => ctx.gdi.font_body_bold,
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

        let has_tailscale = ctx.state.borrow().live.tailscale_uri.is_some();
        let label_open = encode_wide_null("Apri Velox");
        let label_invite = encode_wide_null("Invita Amico...");
        let label_primary = encode_wide_null(if has_tailscale {
            "Copia Link Tailscale"
        } else {
            "Copia Link"
        });
        let label_lan = encode_wide_null("Copia Link LAN");
        let label_pin = encode_wide_null("Copia PIN");
        let label_exit = encode_wide_null(if ctx.config.companion_service_mode {
            "Chiudi UI"
        } else {
            "Esci"
        });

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
            CMD_INVITE_FRIEND,
            PCWSTR::from_raw(label_invite.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_COPY_PRIMARY_URI,
            PCWSTR::from_raw(label_primary.as_ptr()),
        );
        if has_tailscale {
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
                if !ptr.is_null() {
                    sync_live_status_from_sources(&*ptr);
                }
                let _ = InvalidateRect(hwnd, None, false);
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_LIVE_STATUS_ID && !ptr.is_null() {
                    sync_live_status_from_sources(&*ptr);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_VELOX_UPDATE_EVENT => {
                if !ptr.is_null() {
                    sync_update_button_ui(hwnd, &*ptr);
                }
                LRESULT(0)
            }
            WM_VELOX_PEERS_UPDATED => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let (ts_peers, online_ids, manual) = ctx
                        .peer_refresh_state
                        .lock()
                        .map(|g| {
                            (
                                g.tailscale_peers.clone(),
                                g.online_friend_ids.clone(),
                                g.manual_trigger,
                            )
                        })
                        .unwrap_or_default();
                    let ts_count = ts_peers.len();
                    {
                        let mut st = ctx.state.borrow_mut();
                        st.tailscale_peers = ts_peers;
                        st.online_friend_ids = online_ids;
                    }
                    rebuild_combo_from_store(ctx, None);
                    if manual {
                        let (friend_count, online_count) = {
                            let st = ctx.state.borrow();
                            let f = st
                                .combo_items
                                .iter()
                                .filter(|i| matches!(i, ComboEntry::RemoteFriend { .. }))
                                .count();
                            let on = st
                                .combo_items
                                .iter()
                                .filter(|i| {
                                    matches!(i, ComboEntry::RemoteFriend { online: true, .. })
                                })
                                .count();
                            (f, on)
                        };
                        set_client_feedback(
                            ctx,
                            format!(
                                "Aggiornato: {friend_count} amici ({online_count} online), {ts_count} Tailscale."
                            ),
                            false,
                        );
                    }
                    let _ = InvalidateRect(hwnd, None, false);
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
            WM_MEASUREITEM => {
                if lparam.0 != 0 {
                    let mis = &mut *(lparam.0 as *mut MEASUREITEMSTRUCT);
                    if mis.CtlType == ODT_COMBOBOX {
                        let dpi = if !ptr.is_null() {
                            (*ptr).dpi
                        } else {
                            GetDpiForWindow(hwnd).max(96)
                        };
                        mis.itemHeight = scale_px(26, dpi).max(18) as u32;
                        return LRESULT(1);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DRAWITEM => {
                if !ptr.is_null() && lparam.0 != 0 {
                    let dis = &*(lparam.0 as *const DRAWITEMSTRUCT);
                    let ctx = &*ptr;
                    if dis.CtlType == ODT_COMBOBOX {
                        draw_owner_combobox(dis, &ctx.gdi, ctx.dpi);
                    } else {
                        draw_owner_button(dis, ctx);
                    }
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
                    if cmd == ID_EDIT_TARGET && notif == EN_CHANGE {
                        let mut st = ctx.state.borrow_mut();
                        if !st.suppress_target_change && st.selected_friend_id.is_some() {
                            st.selected_friend_id = None;
                            st.selected_route_hint.clear();
                            drop(st);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        return LRESULT(0);
                    }
                    if cmd == ID_COMBO_PEERS && notif == CBN_SELCHANGE {
                        let (selected_item, edit_target, edit_pin, fallback_sig) = {
                            let st = ctx.state.borrow();
                            let sel = read_combo_index(st.combo_peers);
                            let item = if sel > 0 {
                                st.combo_items.get((sel - 1) as usize).cloned()
                            } else {
                                None
                            };
                            (
                                item,
                                st.edit_target,
                                st.edit_pin,
                                st.live.signaling_server.clone(),
                            )
                        };
                        match selected_item {
                            Some(ComboEntry::RemoteFriend { entry, .. }) => {
                                let primary_disp = ordered_connect_candidates(&entry)
                                    .into_iter()
                                    .next()
                                    .map(|(_, ep)| ep)
                                    .unwrap_or_else(|| entry.velox_id.clone());
                                let route_hint =
                                    summarize_friend_routes(&entry, fallback_sig.as_deref());
                                {
                                    let mut st = ctx.state.borrow_mut();
                                    st.suppress_target_change = true;
                                    st.selected_friend_id = Some(entry.velox_id.clone());
                                    st.selected_route_hint = route_hint;
                                }
                                set_window_text(edit_target, &primary_disp);
                                set_window_text(edit_pin, &entry.friend_secret);
                                ctx.state.borrow_mut().suppress_target_change = false;
                                set_client_feedback(
                                    ctx,
                                    format!("Pronto: {} ({})", entry.name, entry.velox_id),
                                    false,
                                );
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            Some(ComboEntry::LocalInvite { entry, .. }) => {
                                {
                                    let mut st = ctx.state.borrow_mut();
                                    st.selected_friend_id = Some(entry.velox_id.clone());
                                    st.selected_route_hint =
                                        "Chiave ospite attiva per questo PC · premi − per revocare"
                                            .to_owned();
                                }
                                set_client_feedback(
                                    ctx,
                                    format!("Ospite '{}': usa − per revocare l'accesso.", entry.name),
                                    false,
                                );
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            Some(ComboEntry::TailscalePeer(peer)) => {
                                {
                                    let mut st = ctx.state.borrow_mut();
                                    st.suppress_target_change = true;
                                    st.selected_friend_id = None;
                                    st.selected_route_hint = "Percorso: Tailscale".to_owned();
                                }
                                set_window_text(edit_target, &peer.ip);
                                ctx.state.borrow_mut().suppress_target_change = false;
                                set_client_feedback(ctx, format!("Pronto: {}", peer.ip), false);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            None => {
                                let mut st = ctx.state.borrow_mut();
                                st.selected_friend_id = None;
                                st.selected_route_hint.clear();
                                drop(st);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    match cmd {
                        CMD_OPEN_DASHBOARD => show_dashboard_window(hwnd),
                        CMD_INVITE_FRIEND => {
                            // Never hold `ctx.state` borrow across a modal dialog!
                            sync_live_status_from_sources(ctx);
                            let dpi = ctx.dpi;
                            let hinstance = ctx.hinstance;
                            let (live, default_name) = {
                                let st = ctx.state.borrow();
                                let next_idx = ctx
                                    .config
                                    .friends_store
                                    .read()
                                    .map(|s| s.entries.len() + 1)
                                    .unwrap_or(1);
                                (st.live.clone(), format!("Amico #{next_idx}"))
                            };

                            if let Some(ModalOutcome::InviteCreated {
                                friend_name,
                                access,
                            }) = run_modal_dialog(ModalDialogParams {
                                parent: hwnd,
                                hinstance,
                                dpi,
                                gdi: &ctx.gdi,
                                kind: ModalKind::InviteFriend,
                                default_primary: &default_name,
                                default_signaling: "",
                                on_signaling_saved: None,
                            }) {
                                let params = InviteBuildParams {
                                    host_name: &ctx.config.host_name,
                                    velox_id: &live.velox_id,
                                    cert_sha256: &live.cert_sha256,
                                    port: live.port,
                                    lan_ip: &live.lan_ip,
                                    public_endpoint: live.public_endpoint.as_deref(),
                                    tailscale_ip: live.tailscale_ip.as_deref(),
                                    signaling_server: live.signaling_server.as_deref(),
                                    friend_name: &friend_name,
                                    access,
                                };
                                let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
                                let result = ctx
                                    .config
                                    .friends_store
                                    .write()
                                    .map_err(|_| "lock friends_store fallito".to_owned())
                                    .and_then(|mut store| {
                                        create_and_store_friend_invite(
                                            &params,
                                            &mut store,
                                            &friends_path,
                                        )
                                    });
                                match result {
                                    Ok((uri, guest)) => {
                                        let copied = write_clipboard_text(&uri);
                                        rebuild_combo_from_store(ctx, None);
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback = if copied {
                                            format!(
                                                "Invito per '{}' copiato! Inviaglielo per collegarsi.",
                                                guest.name
                                            )
                                        } else {
                                            format!(
                                                "Invito per '{}' salvato (errore copia appunti).",
                                                guest.name
                                            )
                                        };
                                        st.host_feedback_is_err = !copied;
                                    }
                                    Err(err) => {
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback = if err.starts_with("Servizio protetto:")
                                        {
                                            err
                                        } else {
                                            format!("Errore invito: {err}")
                                        };
                                        st.host_feedback_is_err = true;
                                    }
                                }
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        CMD_ADD_FRIEND_DIALOG => {
                            // Never hold `ctx.state` borrow across a modal dialog!
                            sync_live_status_from_sources(ctx);
                            let dpi = ctx.dpi;
                            let hinstance = ctx.hinstance;
                            let current_sig = ctx
                                .state
                                .borrow()
                                .live
                                .signaling_server
                                .clone()
                                .unwrap_or_default();
                            let clipboard_prefill = read_clipboard_text()
                                .map(|s| s.trim().to_owned())
                                .filter(|s| starts_with_ignore_ascii_case(s, "velox://friend?"))
                                .unwrap_or_default();

                            let outcome = run_modal_dialog(ModalDialogParams {
                                parent: hwnd,
                                hinstance,
                                dpi,
                                gdi: &ctx.gdi,
                                kind: ModalKind::AddFriend,
                                default_primary: &clipboard_prefill,
                                default_signaling: &current_sig,
                                on_signaling_saved: ctx.config.on_signaling_saved.as_ref(),
                            });
                            match outcome {
                                Some(ModalOutcome::FriendAdded(entry)) => {
                                    sync_live_status_from_sources(ctx);
                                    let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
                                    let save_res = ctx
                                        .config
                                        .friends_store
                                        .write()
                                        .map_err(|_| "lock friends_store fallito".to_owned())
                                        .and_then(|mut store| {
                                            upsert_and_save_friend(
                                                &mut store,
                                                entry.clone(),
                                                &friends_path,
                                            )
                                        });
                                    match save_res {
                                        Ok(()) => {
                                            rebuild_combo_from_store(ctx, Some(&entry.velox_id));
                                            let (edit_target, edit_pin, fallback_sig) = {
                                                let st = ctx.state.borrow();
                                                (
                                                    st.edit_target,
                                                    st.edit_pin,
                                                    st.live.signaling_server.clone(),
                                                )
                                            };
                                            let primary_disp = ordered_connect_candidates(&entry)
                                                .into_iter()
                                                .next()
                                                .map(|(_, ep)| ep)
                                                .unwrap_or_else(|| entry.velox_id.clone());
                                            let hint = summarize_friend_routes(
                                                &entry,
                                                fallback_sig.as_deref(),
                                            );
                                            {
                                                let mut st = ctx.state.borrow_mut();
                                                st.suppress_target_change = true;
                                                st.selected_friend_id =
                                                    Some(entry.velox_id.clone());
                                                st.selected_route_hint = hint;
                                            }
                                            set_window_text(edit_target, &primary_disp);
                                            set_window_text(edit_pin, &entry.friend_secret);
                                            ctx.state.borrow_mut().suppress_target_change = false;
                                            set_client_feedback(
                                                ctx,
                                                format!("Amico '{}' aggiunto e selezionato!", entry.name),
                                                false,
                                            );
                                            spawn_background_peer_refresh(hwnd, ctx, false);
                                        }
                                        Err(err) => {
                                            let msg = if err.starts_with("Servizio protetto:") {
                                                err
                                            } else {
                                                format!("Errore salvataggio amico: {err}")
                                            };
                                            set_client_feedback(ctx, msg, true);
                                        }
                                    }
                                    let _ = InvalidateRect(hwnd, None, false);
                                }
                                Some(ModalOutcome::SignalingUpdated(saved)) => {
                                    sync_live_status_from_sources(ctx);
                                    let mut st = ctx.state.borrow_mut();
                                    st.host_feedback = match saved {
                                        Some(s) => format!("Server Signaling attivo: {s}"),
                                        None => "Server Signaling disattivato.".to_owned(),
                                    };
                                    st.host_feedback_is_err = false;
                                    drop(st);
                                    spawn_background_peer_refresh(hwnd, ctx, false);
                                    let _ = InvalidateRect(hwnd, None, false);
                                }
                                _ => {}
                            }
                        }
                        CMD_REMOVE_FRIEND => {
                            let selected_entry = {
                                let st = ctx.state.borrow();
                                let sel = read_combo_index(st.combo_peers);
                                if sel > 0 {
                                    st.combo_items.get((sel - 1) as usize).cloned()
                                } else {
                                    None
                                }
                            };
                            let target_friend = match selected_entry {
                                Some(ComboEntry::RemoteFriend { entry, .. })
                                | Some(ComboEntry::LocalInvite { entry, .. }) => Some(entry),
                                _ => None,
                            };
                            if let Some(entry) = target_friend {
                                let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
                                let removed = ctx
                                    .config
                                    .friends_store
                                    .write()
                                    .map_err(|_| "lock friends_store fallito".to_owned())
                                    .and_then(|mut store| {
                                        remove_and_save_friend(
                                            &mut store,
                                            &entry.velox_id,
                                            &friends_path,
                                        )
                                    });
                                match removed {
                                    Ok(true) => {
                                        {
                                            let mut st = ctx.state.borrow_mut();
                                            st.selected_friend_id = None;
                                            st.selected_route_hint.clear();
                                        }
                                        rebuild_combo_from_store(ctx, None);
                                        set_client_feedback(
                                            ctx,
                                            format!("'{}' rimosso dalla lista amici.", entry.name),
                                            false,
                                        );
                                    }
                                    Ok(false) => {
                                        set_client_feedback(
                                            ctx,
                                            "Voce già rimossa.".to_owned(),
                                            false,
                                        );
                                    }
                                    Err(err) => {
                                        let msg = if err.starts_with("Servizio protetto:") {
                                            err
                                        } else {
                                            format!("Errore rimozione: {err}")
                                        };
                                        set_client_feedback(ctx, msg, true);
                                    }
                                }
                            } else {
                                set_client_feedback(
                                    ctx,
                                    "Seleziona un amico o ospite salvato per rimuoverlo.".to_owned(),
                                    true,
                                );
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_COPY_PRIMARY_URI => {
                            sync_live_status_from_sources(ctx);
                            let uri = {
                                let st = ctx.state.borrow();
                                st.live
                                    .tailscale_uri
                                    .clone()
                                    .unwrap_or_else(|| st.live.pairing_uri.clone())
                            };
                            let ok = write_clipboard_text(&uri);
                            {
                                let mut st = ctx.state.borrow_mut();
                                st.host_feedback = if ok {
                                    "Link copiato negli appunti!".to_owned()
                                } else {
                                    "Errore copia negli appunti.".to_owned()
                                };
                                st.host_feedback_is_err = !ok;
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_COPY_LAN_URI => {
                            sync_live_status_from_sources(ctx);
                            let uri = ctx.state.borrow().live.pairing_uri.clone();
                            let ok = write_clipboard_text(&uri);
                            {
                                let mut st = ctx.state.borrow_mut();
                                st.host_feedback = if ok {
                                    "Link LAN copiato!".to_owned()
                                } else {
                                    "Errore copia negli appunti.".to_owned()
                                };
                                st.host_feedback_is_err = !ok;
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_COPY_PIN => {
                            sync_live_status_from_sources(ctx);
                            let pin = ctx.state.borrow().live.pairing_code.clone();
                            let ok = write_clipboard_text(&pin);
                            {
                                let mut st = ctx.state.borrow_mut();
                                st.host_feedback = if ok {
                                    format!("PIN {pin} copiato!")
                                } else {
                                    "Errore copia negli appunti.".to_owned()
                                };
                                st.host_feedback_is_err = !ok;
                            }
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
                                    "Minimo 4 caratteri (o vuoto per rimuovere).".to_owned();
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
                                            "Chiave salvata! Impostala uguale sui tuoi device."
                                                .to_owned();
                                        st.host_feedback_is_err = false;
                                    }
                                    Ok(false) => {
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback = "Chiave rimossa (solo PIN).".to_owned();
                                        st.host_feedback_is_err = false;
                                    }
                                    Err(err) => {
                                        let mut st = ctx.state.borrow_mut();
                                        st.host_feedback = if err.starts_with("Servizio protetto:")
                                        {
                                            err
                                        } else {
                                            format!("Errore: {err}")
                                        };
                                        st.host_feedback_is_err = true;
                                    }
                                }
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_REFRESH_PEERS => {
                            sync_live_status_from_sources(ctx);
                            spawn_background_peer_refresh(hwnd, ctx, true);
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
                let _ = KillTimer(hwnd, TIMER_LIVE_STATUS_ID);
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
        use std::collections::HashSet;
        use std::time::SystemTime;

        use velox_core::friends::{decode_friend_code, FriendAccess, FriendEntry, FriendsStore};

        use super::{
            build_client_launch_args, build_friend_launch_args, build_unified_combo_entries,
            codec_arg_from_combo_index, create_and_store_friend_invite,
            extract_host_ip_from_target, format_update_pill_label, parse_add_friend_modal_input,
            parse_tailscale_status_output, parse_velox_window_version, remove_and_save_friend,
            summarize_client_failure, upsert_and_save_friend, ComboEntry, InviteBuildParams,
            UpdateBusy, WINDOW_TITLE,
        };
        use crate::tray::TailscalePeer;

        const TEST_SHA: &str =
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        #[test]
        fn builds_pair_uri_and_manual_connect_args_cleanly() {
            let uri_args = build_client_launch_args(
                "velox://pair?host=100.70.188.79&port=47984&fp=abc&code=1234",
                "",
                "cellular",
                "h264",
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
                build_client_launch_args("100.123.217.67", "MyKey123", "auto", "hevc")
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

            assert_eq!(codec_arg_from_combo_index(0), "h264");
            assert_eq!(codec_arg_from_combo_index(1), "hevc");
            assert_eq!(codec_arg_from_combo_index(-1), "h264");
            assert!(build_client_launch_args("   ", "", "auto", "h264").is_err());
        }

        #[test]
        fn builds_friend_launch_args_with_ordered_endpoints_and_signaling() {
            let friend = FriendEntry {
                velox_id: "VLX-7F3A-9C1B".to_owned(),
                name: "Marco-PC".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "ABCD-EFGH-JKLM-NPQR".to_owned(),
                access: FriendAccess::AskApproval,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.25".to_owned()),
                public_endpoint: Some("203.0.113.55:47984".to_owned()),
                tailscale_ip: Some("100.70.188.79".to_owned()),
                signaling_server: Some("sig.example:47985".to_owned()),
            };

            let args =
                build_friend_launch_args(&friend, None, "ultra", "hevc").expect("friend args");
            assert_eq!(
                args,
                vec![
                    "--endpoints",
                    "192.168.1.25:47984,203.0.113.55:47984,100.70.188.79:47984",
                    "--fp",
                    TEST_SHA,
                    "--pin",
                    "ABCD-EFGH-JKLM-NPQR",
                    "--signaling",
                    "sig.example:47985",
                    "--peer-id",
                    "VLX-7F3A-9C1B",
                    "--codec",
                    "hevc",
                    "--profile",
                    "ultra",
                ]
            );

            // Signaling-only friend works using fallback signaling server.
            let sig_only = FriendEntry {
                lan_ip: None,
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
                ..friend.clone()
            };
            let sig_args =
                build_friend_launch_args(&sig_only, Some("vps.test:47985"), "auto", "h264")
                    .expect("sig-only args");
            assert!(sig_args.contains(&"--signaling".to_owned()));
            assert!(sig_args.contains(&"vps.test:47985".to_owned()));
            assert!(sig_args.contains(&"h264".to_owned()));
            assert!(!sig_args.contains(&"--endpoints".to_owned()));

            // No endpoints and no signaling returns error.
            assert!(build_friend_launch_args(&sig_only, None, "auto", "h264").is_err());
        }

        #[test]
        fn add_friend_modal_explains_pair_links_clearly() {
            let err = parse_add_friend_modal_input(
                "velox://pair?host=100.70.188.79&port=47984&fp=abc&code=1234",
            )
            .expect_err("pair link rejected in add-friend modal");
            assert_eq!(
                err,
                "Link rapido (velox://pair): sul PC da aggiungere clicca 'Invita Amico' per creare un codice permanente."
            );
        }

        #[test]
        fn friends_store_does_not_mutate_in_memory_when_disk_save_fails() {
            let tmp_dir = std::env::temp_dir().join(format!(
                "velox-rollback-test-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let blocking_dir_as_file = tmp_dir.join("friends.json");
            std::fs::create_dir_all(&blocking_dir_as_file).expect("create blocking dir");

            let existing = FriendEntry {
                velox_id: "VLX-1111-2222".to_owned(),
                name: "Existing".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
                access: FriendAccess::AskApproval,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.50".to_owned()),
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
            };
            let mut store = FriendsStore {
                entries: vec![existing.clone()],
            };

            let added = FriendEntry {
                velox_id: "VLX-3333-4444".to_owned(),
                name: "NewFriend".to_owned(),
                ..existing.clone()
            };
            assert!(upsert_and_save_friend(&mut store, added, &blocking_dir_as_file).is_err());
            assert_eq!(store.entries, vec![existing.clone()]);

            assert!(create_and_store_friend_invite(
                &InviteBuildParams {
                    host_name: "HOST",
                    velox_id: "VLX-9999-8888",
                    cert_sha256: TEST_SHA,
                    port: 47984,
                    lan_ip: "192.168.1.2",
                    public_endpoint: None,
                    tailscale_ip: None,
                    signaling_server: None,
                    friend_name: "Guest",
                    access: FriendAccess::ViewOnly,
                },
                &mut store,
                &blocking_dir_as_file,
            )
            .is_err());
            assert_eq!(store.entries, vec![existing.clone()]);

            assert!(
                remove_and_save_friend(&mut store, &existing.velox_id, &blocking_dir_as_file)
                    .is_err()
            );
            assert_eq!(store.entries, vec![existing]);

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }

        #[test]
        fn creates_multiple_distinct_friend_invites_without_overwriting() {
            let tmp_dir = std::env::temp_dir().join(format!(
                "velox-invite-test-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let friends_path = tmp_dir.join("friends.json");
            let mut store = FriendsStore::default();

            let (uri_marco, guest_marco) = create_and_store_friend_invite(
                &InviteBuildParams {
                    host_name: "COSMIN-FISSO",
                    velox_id: "VLX-7F3A-9C1B",
                    cert_sha256: TEST_SHA,
                    port: 47984,
                    lan_ip: "192.168.1.3",
                    public_endpoint: Some("203.0.113.10:47984"),
                    tailscale_ip: Some("100.70.188.79"),
                    signaling_server: Some("sig.example:47985"),
                    friend_name: "Marco",
                    access: FriendAccess::AskApproval,
                },
                &mut store,
                &friends_path,
            )
            .expect("invite Marco");

            let (uri_luca, guest_luca) = create_and_store_friend_invite(
                &InviteBuildParams {
                    host_name: "COSMIN-FISSO",
                    velox_id: "VLX-7F3A-9C1B",
                    cert_sha256: TEST_SHA,
                    port: 47984,
                    lan_ip: "192.168.1.3",
                    public_endpoint: Some("203.0.113.10:47984"),
                    tailscale_ip: None,
                    signaling_server: None,
                    friend_name: "Luca",
                    access: FriendAccess::ViewOnly,
                },
                &mut store,
                &friends_path,
            )
            .expect("invite Luca");

            assert_eq!(store.entries.len(), 2);
            assert_ne!(guest_marco.velox_id, guest_luca.velox_id);
            assert!(guest_marco.velox_id.starts_with("INV-"));
            assert!(guest_luca.velox_id.starts_with("INV-"));

            let decoded_marco = decode_friend_code(&uri_marco).expect("decode Marco URI");
            assert_eq!(decoded_marco.velox_id, "VLX-7F3A-9C1B");
            assert_eq!(decoded_marco.name, "COSMIN-FISSO");
            assert_eq!(decoded_marco.access, FriendAccess::AskApproval);
            assert_eq!(
                decoded_marco.public_endpoint.as_deref(),
                Some("203.0.113.10:47984")
            );
            assert_eq!(
                store
                    .find_by_secret(&decoded_marco.friend_secret)
                    .map(|f| f.name.as_str()),
                Some("Marco")
            );

            let decoded_luca = decode_friend_code(&uri_luca).expect("decode Luca URI");
            assert_eq!(decoded_luca.access, FriendAccess::ViewOnly);
            assert_eq!(
                store
                    .find_by_secret(&decoded_luca.friend_secret)
                    .map(|f| (f.name.as_str(), f.access)),
                Some(("Luca", FriendAccess::ViewOnly))
            );

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }

        #[test]
        fn unified_combo_orders_online_friends_guests_and_tailscale_peers() {
            let friends = vec![
                FriendEntry {
                    velox_id: "VLX-AAAA-1111".to_owned(),
                    name: "Zeta".to_owned(),
                    cert_sha256: TEST_SHA.to_owned(),
                    friend_secret: "1111-2222-3333-4444".to_owned(),
                    access: FriendAccess::Unattended,
                    os: "windows".to_owned(),
                    port: 47984,
                    lan_ip: Some("192.168.1.10".to_owned()),
                    public_endpoint: None,
                    tailscale_ip: None,
                    signaling_server: None,
                },
                FriendEntry {
                    velox_id: "VLX-BBBB-2222".to_owned(),
                    name: "Alfa".to_owned(),
                    cert_sha256: TEST_SHA.to_owned(),
                    friend_secret: "5555-6666-7777-8888".to_owned(),
                    access: FriendAccess::ViewOnly,
                    os: "windows".to_owned(),
                    port: 47984,
                    lan_ip: Some("192.168.1.20".to_owned()),
                    public_endpoint: None,
                    tailscale_ip: None,
                    signaling_server: None,
                },
                FriendEntry {
                    velox_id: "INV-ABCD-1234".to_owned(),
                    name: "Marco".to_owned(),
                    cert_sha256: TEST_SHA.to_owned(),
                    friend_secret: "ABCD-1234-EFGH-5678".to_owned(),
                    access: FriendAccess::AskApproval,
                    os: "invite".to_owned(),
                    port: 47984,
                    lan_ip: None,
                    public_endpoint: None,
                    tailscale_ip: None,
                    signaling_server: None,
                },
            ];
            let mut online_ids = HashSet::new();
            online_ids.insert("VLX-AAAA-1111".to_owned());
            let ts_peers = vec![TailscalePeer {
                name: "cosmin-pixel".to_owned(),
                ip: "100.123.217.67".to_owned(),
                os: "android".to_owned(),
                online: true,
            }];

            let combo = build_unified_combo_entries(&friends, &online_ids, &ts_peers);
            assert_eq!(combo.len(), 4);
            assert!(matches!(
                &combo[0],
                ComboEntry::RemoteFriend { entry, online: true, label }
                    if entry.name == "Zeta" && label.contains("★ Zeta · Libero · Online")
            ));
            assert!(matches!(
                &combo[1],
                ComboEntry::RemoteFriend { entry, online: false, label }
                    if entry.name == "Alfa" && label.contains("👁 Alfa · Solo vista")
            ));
            assert!(matches!(
                &combo[2],
                ComboEntry::LocalInvite { entry, label }
                    if entry.name == "Marco" && label.contains("Ospite: Marco")
            ));
            assert!(matches!(
                &combo[3],
                ComboEntry::TailscalePeer(p) if p.ip == "100.123.217.67" && p.label.ends_with("· TS")
            ));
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
            assert!(peers[0].label.ends_with("· TS"));
            assert_eq!(peers[1].ip, "100.69.245.104");
            assert!(peers[1].label.starts_with('○'));
        }

        #[test]
        fn summarizes_pairing_and_timeout_failures_clearly() {
            assert!(summarize_client_failure("ERROR: invalid pairing code").contains("PIN"));
            assert!(summarize_client_failure("handshake timed out").contains("raggiungibile"));
            assert!(summarize_client_failure("connection rejected by host").contains("rifiutata"));
        }

        #[test]
        fn parses_velox_window_versions_cleanly() {
            assert_eq!(parse_velox_window_version("Velox"), (0, 0, 0));
            assert_eq!(parse_velox_window_version("Velox v0.3"), (0, 3, 0));
            assert_eq!(parse_velox_window_version("Velox v0.4"), (0, 4, 0));
            assert_eq!(parse_velox_window_version("Velox v0.4.1"), (0, 4, 1));
            assert_eq!(parse_velox_window_version("Velox v0.5.0"), (0, 5, 0));
            assert_eq!(parse_velox_window_version("Velox v0.6.0"), (0, 6, 0));
            assert_eq!(parse_velox_window_version(WINDOW_TITLE), (0, 6, 1));
            assert_eq!(parse_velox_window_version("Velox v1.12"), (1, 12, 0));
            assert!(
                parse_velox_window_version("Velox v0.6.1")
                    > parse_velox_window_version("Velox v0.6.0")
            );
            assert!(
                parse_velox_window_version("Velox v0.6.2")
                    > parse_velox_window_version(WINDOW_TITLE)
            );
            assert!(
                parse_velox_window_version("Velox v0.7")
                    > parse_velox_window_version(WINDOW_TITLE)
            );

            assert_eq!(format_update_pill_label(UpdateBusy::Idle, None), "Aggiorna");
            assert_eq!(
                format_update_pill_label(UpdateBusy::Idle, Some("v0.6.2")),
                "⬆ v0.6.2"
            );
            assert_eq!(
                format_update_pill_label(UpdateBusy::Checking, None),
                "Controllo..."
            );
            assert_eq!(
                format_update_pill_label(UpdateBusy::Downloading, Some("0.6.1")),
                "Download..."
            );
        }

        #[test]
        fn extracts_host_ip_from_target_inputs_safely() {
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
            assert_eq!(
                extract_host_ip_from_target("velox://pair?host=100.70.188.79"),
                None
            );
            assert_eq!(
                extract_host_ip_from_target("velox://friend?id=VLX-1234-5678"),
                None
            );
            assert_eq!(extract_host_ip_from_target("aaaaaaa€"), None);
            assert_eq!(extract_host_ip_from_target(""), None);
        }
    }
}
