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
pub(crate) type DisconnectClientCallback = crate::session_badge::BadgeDisconnectCallback;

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
    pub initial_user_tag: Option<String>,
    pub active_user_tag: Arc<RwLock<Option<String>>>,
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
    pub on_disconnect_client: Option<DisconnectClientCallback>,
    pub shutdown: Arc<AtomicBool>,
}

/// Handle for the background native Win32 Dashboard + System Tray thread.
pub(crate) struct TrayHandle {
    hwnd_raw: Arc<AtomicIsize>,
    connected_client: Arc<Mutex<Option<String>>>,
    connected_session: Arc<Mutex<Option<crate::session_badge::RemoteSessionBadgeInfo>>>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    pub(crate) fn status_notifier(&self) -> TrayStatusNotifier {
        TrayStatusNotifier {
            hwnd_raw: Arc::clone(&self.hwnd_raw),
        }
    }

    pub(crate) fn connected_session_slot(
        &self,
    ) -> Arc<Mutex<Option<crate::session_badge::RemoteSessionBadgeInfo>>> {
        Arc::clone(&self.connected_session)
    }

    /// Updates the live connected-client session (Dashboard banner + controlled-PC floating badge).
    pub(crate) fn set_connected_session(
        &self,
        session: Option<crate::session_badge::RemoteSessionBadgeInfo>,
    ) {
        let label = session
            .as_ref()
            .map(|s| format!("{} ({})", s.client_name, s.client_ip));
        if let Ok(mut guard) = self.connected_client.lock() {
            *guard = label;
        }
        if let Ok(mut guard) = self.connected_session.lock() {
            *guard = session;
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

/// Loads effective `VeloxSettings` for startup (`config_dir\settings.json` overlaid with the
/// per-user client fallback file in `%APPDATA%\Velox\client_settings.json` when newer).
pub(crate) fn load_effective_settings_for_startup(
    config_dir: &std::path::Path,
) -> velox_core::settings::VeloxSettings {
    #[cfg(windows)]
    {
        platform::load_effective_settings_for_startup(config_dir)
    }
    #[cfg(not(windows))]
    {
        velox_core::settings::VeloxSettings::load(
            &config_dir.join(velox_core::settings::SETTINGS_FILENAME),
        )
    }
}

/// Requests graceful exit of any existing `VeloxHostDashboardClass` windows (owned by other PIDs)
/// and waits up to 4 seconds for their processes to terminate before `VeloxService` binds UDP 47984.
pub(crate) fn close_all_existing_dashboard_windows() {
    #[cfg(windows)]
    platform::close_all_existing_dashboard_windows();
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
    let connected_session: Arc<Mutex<Option<crate::session_badge::RemoteSessionBadgeInfo>>> =
        Arc::new(Mutex::new(None));
    let hwnd_for_thread = Arc::clone(&hwnd_raw);
    let client_for_thread = Arc::clone(&connected_client);
    let session_for_thread = Arc::clone(&connected_session);
    let shutdown = Arc::clone(&config.shutdown);

    let thread = std::thread::Builder::new()
        .name("velox-ui".to_owned())
        .spawn(move || {
            #[cfg(windows)]
            platform::run_dashboard_loop(
                config,
                hwnd_for_thread,
                client_for_thread,
                session_for_thread,
            );
            #[cfg(not(windows))]
            {
                let _ = (config, hwnd_for_thread, client_for_thread, session_for_thread);
            }
        })
        .ok()?;

    Some(TrayHandle {
        hwnd_raw,
        connected_client,
        connected_session,
        shutdown,
        thread: Some(thread),
    })
}

#[cfg(windows)]
mod platform {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet};
    use std::net::SocketAddr;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use velox_core::friends::{
        decode_friend_code, derive_security_check_code, encode_friend_code, format_user_tag,
        generate_friend_secret, ordered_connect_candidates, parse_user_tag, validate_username,
        FriendAccess, FriendEntry, FriendsStore,
    };
    use velox_core::protocol::PairingPayload;
    use velox_core::security::encode_pairing_uri;
    use velox_core::settings::{GraphicsEngine, VeloxSettings, SETTINGS_FILENAME};
    use velox_core::transport::{OutgoingFriendRequest, QuicClientSession};
    use velox_signaling::client::{
        check_presence_on_socket, punch_and_lookup_by_tag_on_socket, register_peer,
    };
    use velox_signaling::protocol::{generate_auth_token, MAX_PRESENCE_QUERY_PEERS};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
        WAIT_OBJECT_0, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateBitmap, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteObject,
        DrawTextW, EndPaint, FillRect, InvalidateRect, SelectObject, SetBkColor, SetBkMode,
        SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
        DEFAULT_PITCH, DEFAULT_QUALITY, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
        FF_SWISS, FW_NORMAL, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
        TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    use windows::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETSEL, WM_MOUSELEAVE};
    use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
        VK_TAB,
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
        RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer,
        SetWindowLongPtrW, SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage,
        UnregisterClassW, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS, ES_AUTOHSCROLL, GWLP_USERDATA,
        HICON, HMENU, HTCLIENT, ICONINFO, ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND,
        IDI_APPLICATION, MF_SEPARATOR, MF_STRING, MSG, MSGFLT_ALLOW, SM_CXSCREEN, SM_CYSCREEN,
        SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU,
        WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NULL, WM_PAINT, WM_RBUTTONUP,
        WM_SETCURSOR, WM_SETFONT, WM_SETICON, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_CHILD,
        WS_CLIPCHILDREN, WS_EX_DLGMODALFRAME, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_POPUP, WS_SYSMENU,
        WS_TABSTOP, WS_VISIBLE,
    };

    use super::{TailscalePeer, TrayConfig};
    use crate::clipboard::{read_clipboard_text, write_clipboard_text};
    use crate::ui_d2d::{
        compute_grid_max_scroll, hit_test, BadgeTone, CardChip, D2dUiRenderer, DashboardHit,
        DashboardRenderVm, DeviceCardVm, DeviceIconKind, DipRect, HitRegion, HostStatusTone,
        ModalHit, ModalRenderVm, ModalVmKind, DASHBOARD_H, DASHBOARD_W, MODAL_ADD_H, MODAL_ADD_W,
        MODAL_INVITE_H, MODAL_INVITE_W, MODAL_USERNAME_H, MODAL_USERNAME_W, RECT_EDIT_ACCESS_KEY,
        RECT_EDIT_PIN, RECT_EDIT_TARGET, RECT_MODAL_ADD_CODE, RECT_MODAL_ADD_SIG,
        RECT_MODAL_INVITE_NAME, RECT_MODAL_USERNAME_INPUT,
    };
    use crate::updater::{
        check_for_update, download_and_launch_updater, is_readable_file, AvailableUpdate,
        APP_VERSION,
    };
    use crate::{
        apply_shared_read_acl_if_needed, apply_shared_secret_acl_if_needed,
        format_config_write_error, FRIENDS_FILENAME,
    };

    const DASHBOARD_CLASS_NAME: &str = "VeloxHostDashboardClass";
    const MODAL_CLASS_NAME: &str = "VeloxModalDialogClass";
    const APP_VERSION_TAG: &str = "v0.15.2";
    const WINDOW_TITLE: &str = "Velox v0.15.2";
    const CLIENT_FALLBACK_SETTINGS_FILENAME: &str = "client_settings.json";
    pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const WM_TRAY_ICON: u32 = WM_APP + 1;
    pub(super) const WM_VELOX_SHOW_DASHBOARD: u32 = WM_APP + 2;
    pub(super) const WM_VELOX_REFRESH_STATUS: u32 = WM_APP + 3;
    pub(super) const WM_VELOX_QUIT: u32 = WM_APP + 4;
    const WM_VELOX_UPDATE_EVENT: u32 = WM_APP + 5;
    const WM_VELOX_PEERS_UPDATED: u32 = WM_APP + 6;
    const WM_VELOX_FRIEND_REQ_DONE: u32 = WM_APP + 7;

    const TRAY_ICON_ID: u32 = 1;
    const TIMER_LIVE_STATUS_ID: usize = 1;
    const LIVE_STATUS_POLL_MS: u32 = 500;

    // Tray context-menu command IDs
    const CMD_OPEN_DASHBOARD: usize = 1000;
    const CMD_COPY_PRIMARY_URI: usize = 1001;
    const CMD_COPY_LAN_URI: usize = 1002;
    const CMD_COPY_PIN: usize = 1003;
    const CMD_EXIT: usize = 1008;
    const CMD_INVITE_FRIEND: usize = 1010;

    // Native EDIT control IDs
    const ID_EDIT_ACCESS_KEY: usize = 2000;
    const ID_EDIT_TARGET: usize = 2002;
    const ID_EDIT_PIN: usize = 2003;

    // Modal native EDIT control IDs
    const ID_MODAL_EDIT_PRIMARY: usize = 3001;
    const ID_MODAL_EDIT_SIGNALING: usize = 3003;

    // Dark EDIT matching colors (`ui_d2d::C_INPUT_BG = #09101D`, `C_TEXT_PRIMARY = #F1F5F9`)
    const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
    }

    const COL_INPUT_BG: COLORREF = rgb(0x09, 0x10, 0x1D);
    const COL_TEXT_PRIMARY: COLORREF = rgb(0xF1, 0xF5, 0xF9);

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
            #[cfg(test)]
            label: String,
        },
        LocalInvite {
            entry: FriendEntry,
            #[cfg(test)]
            label: String,
        },
        TailscalePeer(PeerEntry),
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

    #[cfg(test)]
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

    fn friend_access_rank(access: FriendAccess) -> u8 {
        match access {
            FriendAccess::Unattended => 3,
            FriendAccess::AskApproval => 2,
            FriendAccess::ViewOnly => 1,
        }
    }

    fn normalize_device_key(raw: &str) -> String {
        raw.trim().to_ascii_lowercase()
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
        let online_ts_names: HashSet<String> = ts_peers
            .iter()
            .filter(|p| p.online)
            .map(|p| normalize_device_key(&p.name))
            .filter(|n| !n.is_empty())
            .collect();

        // 1. Separate RemoteFriends vs LocalInvites, deduplicating RemoteFriends so each physical
        //    device appears ONCE (highest privilege wins: Libero > Conferma > Solo vista).
        let mut dedup_remote: Vec<(bool, FriendEntry)> = Vec::new();
        let mut raw_local_invites: Vec<FriendEntry> = Vec::new();

        for entry in friends {
            if is_local_invite_entry(entry) {
                raw_local_invites.push(entry.clone());
                continue;
            }
            let norm_name = normalize_device_key(&entry.name);
            let is_online = online_friend_ids.contains(&entry.velox_id)
                || entry
                    .tailscale_ip
                    .as_deref()
                    .is_some_and(|ts| online_ts_ips.contains(ts))
                || (!norm_name.is_empty() && online_ts_names.contains(&norm_name));

            let existing_pos = dedup_remote.iter().position(|(_, existing)| {
                existing.velox_id.eq_ignore_ascii_case(&entry.velox_id)
                    || existing.cert_sha256.eq_ignore_ascii_case(&entry.cert_sha256)
                    || existing
                        .tailscale_ip
                        .as_deref()
                        .zip(entry.tailscale_ip.as_deref())
                        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                    || (!norm_name.is_empty()
                        && normalize_device_key(&existing.name) == norm_name)
            });

            if let Some(pos) = existing_pos {
                let (existing_online, existing_entry) = &mut dedup_remote[pos];
                let merged_online = *existing_online || is_online;
                let incoming_better =
                    friend_access_rank(entry.access) > friend_access_rank(existing_entry.access);
                if incoming_better {
                    let mut promoted = entry.clone();
                    if promoted.lan_ip.is_none() {
                        promoted.lan_ip = existing_entry.lan_ip.clone();
                    }
                    if promoted.tailscale_ip.is_none() {
                        promoted.tailscale_ip = existing_entry.tailscale_ip.clone();
                    }
                    if promoted.public_endpoint.is_none() {
                        promoted.public_endpoint = existing_entry.public_endpoint.clone();
                    }
                    if promoted.signaling_server.is_none() {
                        promoted.signaling_server = existing_entry.signaling_server.clone();
                    }
                    *existing_entry = promoted;
                } else {
                    if existing_entry.lan_ip.is_none() {
                        existing_entry.lan_ip = entry.lan_ip.clone();
                    }
                    if existing_entry.tailscale_ip.is_none() {
                        existing_entry.tailscale_ip = entry.tailscale_ip.clone();
                    }
                    if existing_entry.public_endpoint.is_none() {
                        existing_entry.public_endpoint = entry.public_endpoint.clone();
                    }
                    if existing_entry.signaling_server.is_none() {
                        existing_entry.signaling_server = entry.signaling_server.clone();
                    }
                }
                *existing_online = merged_online;
            } else {
                dedup_remote.push((is_online, entry.clone()));
            }
        }

        // Collect all identities covered by deduplicated RemoteFriends so we suppress redundant
        // "Ospite" (LocalInvite) cards (both mutual friend-request pairs AND Libero devices)
        // AND redundant raw Tailscale cards while keeping inbound `INV-*` secrets alive on disk.
        let mut unattended_names: HashSet<String> = HashSet::new();
        let mut remote_vid_suffixes: HashSet<String> = HashSet::new();
        let mut remote_user_tags: HashSet<String> = HashSet::new();
        let mut known_friend_ips: HashSet<String> = HashSet::new();
        let mut known_friend_names: HashSet<String> = HashSet::new();
        for (_, entry) in &dedup_remote {
            let norm_name = normalize_device_key(&entry.name);
            if !norm_name.is_empty() {
                known_friend_names.insert(norm_name.clone());
                if entry.access == FriendAccess::Unattended {
                    unattended_names.insert(norm_name);
                }
            }
            let suffix = entry
                .velox_id
                .trim()
                .strip_prefix("VLX-")
                .unwrap_or(entry.velox_id.trim())
                .to_ascii_lowercase();
            if !suffix.is_empty() {
                remote_vid_suffixes.insert(suffix);
            }
            if let Some(tag) = entry.user_tag.as_deref() {
                remote_user_tags.insert(tag.trim().to_ascii_lowercase());
            }
            if let Some(ip) = entry.tailscale_ip.as_deref() {
                known_friend_ips.insert(normalize_device_key(ip));
            }
            if let Some(ip) = entry.lan_ip.as_deref() {
                known_friend_ips.insert(normalize_device_key(ip));
            }
        }

        // 2. Keep only LocalInvites that are NOT paired with a RemoteFriend (mutual friend request
        //    or Unattended "Libero" device), and deduplicate by name (highest privilege wins).
        let mut local_invites: Vec<FriendEntry> = Vec::new();
        for invite in raw_local_invites {
            let norm_name = normalize_device_key(&invite.name);
            let inv_suffix = invite
                .velox_id
                .trim()
                .strip_prefix("INV-")
                .unwrap_or(invite.velox_id.trim())
                .to_ascii_lowercase();
            let covered_by_remote = (!norm_name.is_empty() && unattended_names.contains(&norm_name))
                || (!inv_suffix.is_empty() && remote_vid_suffixes.contains(&inv_suffix))
                || invite
                    .user_tag
                    .as_deref()
                    .is_some_and(|t| remote_user_tags.contains(&t.trim().to_ascii_lowercase()));
            if covered_by_remote {
                continue;
            }
            if let Some(existing) = local_invites
                .iter_mut()
                .find(|e| normalize_device_key(&e.name) == norm_name)
            {
                if friend_access_rank(invite.access) > friend_access_rank(existing.access) {
                    *existing = invite;
                }
            } else {
                local_invites.push(invite);
            }
        }

        // 3. Sort RemoteFriends (online first, then highest access, then alphabetical) & LocalInvites.
        let mut remote_friends: Vec<(bool, u8, String, FriendEntry)> = dedup_remote
            .into_iter()
            .map(|(online, entry)| {
                let rank = friend_access_rank(entry.access);
                let sort_name = normalize_device_key(&entry.name);
                (online, rank, sort_name, entry)
            })
            .collect();
        remote_friends.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        local_invites.sort_by_key(|a| normalize_device_key(&a.name));

        // 4. Suppress raw Tailscale peers that already have a RemoteFriend card (by IP or hostname).
        let filtered_ts_peers: Vec<TailscalePeer> = ts_peers
            .iter()
            .filter(|peer| {
                let ip_key = normalize_device_key(&peer.ip);
                let name_key = normalize_device_key(&peer.name);
                !known_friend_ips.contains(&ip_key)
                    && (name_key.is_empty() || !known_friend_names.contains(&name_key))
            })
            .cloned()
            .collect();

        let mut items = Vec::with_capacity(
            remote_friends.len() + local_invites.len() + filtered_ts_peers.len(),
        );
        for (online, _, _, entry) in remote_friends {
            #[cfg(test)]
            let label = format_friend_combo_label(&entry, online);
            items.push(ComboEntry::RemoteFriend {
                entry,
                online,
                #[cfg(test)]
                label,
            });
        }
        for entry in local_invites {
            #[cfg(test)]
            let label = format_friend_combo_label(&entry, false);
            items.push(ComboEntry::LocalInvite {
                entry,
                #[cfg(test)]
                label,
            });
        }
        for peer in filtered_ts_peers {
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

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum AddFriendInput {
        UserTag(String),
        FriendCode(Box<FriendEntry>),
    }

    fn parse_add_friend_input(
        raw: &str,
        own_tag: Option<&str>,
    ) -> Result<AddFriendInput, String> {
        let trimmed = raw.trim();
        if let Some((u, c)) = parse_user_tag(trimmed) {
            let canonical = format_user_tag(&u, &c);
            if own_tag.is_some_and(|mine| mine.trim().eq_ignore_ascii_case(&canonical)) {
                return Err("Non puoi aggiungere te stesso agli amici.".to_owned());
            }
            return Ok(AddFriendInput::UserTag(canonical));
        }
        if starts_with_ignore_ascii_case(trimmed, "velox://friend?") {
            return decode_friend_code(trimmed)
                .map(|entry| AddFriendInput::FriendCode(Box::new(entry)))
                .map_err(|err| format!("Codice non valido: {err}"));
        }
        if starts_with_ignore_ascii_case(trimmed, "velox://pair") {
            return Err(
                "Link rapido (velox://pair): sul PC da aggiungere clicca 'Invita Amico' per creare un codice permanente."
                    .to_owned(),
            );
        }
        Err(
            "Inserisci un tag valido (es. Cosmin#48291) oppure un link velox://friend?..."
                .to_owned(),
        )
    }

    #[cfg(test)]
    fn parse_add_friend_modal_input(raw: &str) -> Result<FriendEntry, String> {
        match parse_add_friend_input(raw, None)? {
            AddFriendInput::FriendCode(entry) => Ok(*entry),
            AddFriendInput::UserTag(tag) => Err(format!("Tag utente: {tag}")),
        }
    }

    fn with_locked_friends_store<T>(
        store_lock: &std::sync::RwLock<FriendsStore>,
        f: impl FnOnce(&mut FriendsStore) -> Result<T, String>,
    ) -> Result<T, String> {
        // Strict global lock order across both `lib.rs` and `tray.rs`:
        // `Global\VeloxFriendsLock` ALWAYS acquired BEFORE `friends_store.write()` (zero AB-BA deadlock).
        crate::service::with_friends_store_lock(|| {
            let mut store = store_lock
                .write()
                .map_err(|_| "lock friends_store fallito".to_owned())?;
            f(&mut store)
        })
    }

    fn upsert_and_save_friend(
        store: &mut FriendsStore,
        entry: FriendEntry,
        friends_path: &Path,
    ) -> Result<(), String> {
        crate::service::with_friends_store_lock(|| {
            let mut staged = if friends_path.is_file() {
                FriendsStore::load(friends_path)
            } else {
                store.clone()
            };
            staged.upsert(entry)?;
            staged
                .save(friends_path)
                .map_err(|e| format_config_write_error(&e))?;
            apply_shared_secret_acl_if_needed(friends_path);
            *store = staged;
            Ok(())
        })
    }

    fn upsert_pair_and_save_friends(
        store: &mut FriendsStore,
        first: FriendEntry,
        second: FriendEntry,
        friends_path: &Path,
    ) -> Result<(), String> {
        crate::service::with_friends_store_lock(|| {
            let mut staged = if friends_path.is_file() {
                FriendsStore::load(friends_path)
            } else {
                store.clone()
            };
            staged.upsert(first)?;
            staged.upsert(second)?;
            staged
                .save(friends_path)
                .map_err(|e| format_config_write_error(&e))?;
            apply_shared_secret_acl_if_needed(friends_path);
            *store = staged;
            Ok(())
        })
    }

    fn remove_and_save_friend(
        store: &mut FriendsStore,
        velox_id: &str,
        friends_path: &Path,
    ) -> Result<bool, String> {
        crate::service::with_friends_store_lock(|| {
            let mut staged = if friends_path.is_file() {
                FriendsStore::load(friends_path)
            } else {
                store.clone()
            };
            let target_meta = staged.find_by_id(velox_id).cloned();
            let mut did_remove = staged.remove(velox_id);
            // If removing a RemoteFriend (`VLX-...`), also revoke its paired mutual LocalInvite
            // (`INV-...` with matching suffix or user_tag) so an ex-friend cannot reconnect inbound.
            if let Some(removed_entry) = target_meta {
                if !is_local_invite_entry(&removed_entry) {
                    let suffix = removed_entry
                        .velox_id
                        .trim()
                        .strip_prefix("VLX-")
                        .unwrap_or(removed_entry.velox_id.trim());
                    let paired_inv = format!("INV-{suffix}");
                    if staged.remove(&paired_inv) {
                        did_remove = true;
                    }
                    if let Some(ref tag) = removed_entry.user_tag {
                        let before = staged.entries.len();
                        staged.entries.retain(|e| {
                            !(is_local_invite_entry(e)
                                && e.user_tag
                                    .as_deref()
                                    .is_some_and(|t| t.eq_ignore_ascii_case(tag)))
                        });
                        if staged.entries.len() != before {
                            did_remove = true;
                        }
                    }
                }
            }
            if did_remove {
                staged
                    .save(friends_path)
                    .map_err(|e| format_config_write_error(&e))?;
                apply_shared_secret_acl_if_needed(friends_path);
                *store = staged;
            }
            Ok(did_remove)
        })
    }

    fn append_client_settings_args(args: &mut Vec<String>, settings: &VeloxSettings) {
        if settings.client_graphics_engine == GraphicsEngine::DirectX12 {
            args.push("--renderer".to_owned());
            args.push("d3d12".to_owned());
        }
        if !settings.client_windowed_default {
            args.push("--fullscreen".to_owned());
        }
        if settings.client_vsync {
            args.push("--vsync".to_owned());
        }
        if !settings.client_immersive_default {
            args.push("--no-immersive".to_owned());
        }
        if !settings.client_show_overlay_button {
            args.push("--no-overlay".to_owned());
        }
        if !settings.client_show_stats_hud {
            args.push("--no-hud".to_owned());
        }
        if settings.client_relative_mouse_default {
            args.push("--relative-mouse".to_owned());
        }
        if settings.client_fec_enabled {
            args.push("--fec".to_owned());
        }
    }

    fn user_fallback_settings_path(config_dir: &Path) -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
        let user_dir = PathBuf::from(appdata).join("Velox");
        if user_dir
            .to_string_lossy()
            .eq_ignore_ascii_case(&config_dir.to_string_lossy())
        {
            return None;
        }
        Some(user_dir.join(CLIENT_FALLBACK_SETTINGS_FILENAME))
    }

    fn is_permission_denied_error_msg(err: &str) -> bool {
        let lower = err.to_ascii_lowercase();
        lower.contains("os error 5")
            || lower.contains("os error 13")
            || lower.contains("permission denied")
            || lower.contains("access is denied")
            || lower.contains("accesso negato")
    }

    fn overlay_client_settings(dst: &mut VeloxSettings, src: &VeloxSettings) {
        dst.client_graphics_engine = src.client_graphics_engine;
        dst.client_windowed_default = src.client_windowed_default;
        dst.client_vsync = src.client_vsync;
        dst.client_immersive_default = src.client_immersive_default;
        dst.client_show_overlay_button = src.client_show_overlay_button;
        dst.client_show_stats_hud = src.client_show_stats_hud;
        dst.client_relative_mouse_default = src.client_relative_mouse_default;
        dst.client_fec_enabled = src.client_fec_enabled;
    }

    fn overlay_user_local_settings(dst: &mut VeloxSettings, src: &VeloxSettings) {
        overlay_client_settings(dst, src);
        dst.start_minimized = src.start_minimized;
        dst.close_to_tray = src.close_to_tray;
    }

    fn overlay_host_settings(dst: &mut VeloxSettings, src: &VeloxSettings) {
        dst.host_fps = src.host_fps;
        dst.host_max_bitrate_kbps = src.host_max_bitrate_kbps;
        dst.host_resolution_mode = src.host_resolution_mode;
        dst.host_display_index = src.host_display_index;
        dst.host_audio_enabled = src.host_audio_enabled;
        dst.host_audio_exclude_process = src.host_audio_exclude_process.clone();
        dst.host_fec_enabled = src.host_fec_enabled;
        dst.auto_start_windows = src.auto_start_windows;
        dst.host_allow_public_wan = src.host_allow_public_wan;
        dst.start_minimized = src.start_minimized;
        dst.close_to_tray = src.close_to_tray;
    }

    pub(super) fn load_effective_settings_for_startup(config_dir: &Path) -> VeloxSettings {
        load_effective_settings(config_dir, user_fallback_settings_path(config_dir).as_deref())
    }

    fn load_effective_settings(
        config_dir: &Path,
        client_fallback_path: Option<&Path>,
    ) -> VeloxSettings {
        let main_path = config_dir.join(SETTINGS_FILENAME);
        let mut settings = VeloxSettings::load(&main_path);
        if let Some(fb_path) = client_fallback_path {
            if fb_path.is_file() {
                let main_mtime = std::fs::metadata(&main_path)
                    .ok()
                    .and_then(|m| m.modified().ok());
                let fb_mtime = std::fs::metadata(fb_path)
                    .ok()
                    .and_then(|m| m.modified().ok());
                let use_fallback = match (main_mtime, fb_mtime) {
                    (None, _) => true,
                    (Some(m), Some(f)) => f >= m,
                    (Some(_), None) => false,
                };
                if use_fallback {
                    let fb_settings = VeloxSettings::load(fb_path);
                    overlay_user_local_settings(&mut settings, &fb_settings);
                }
            }
        }
        settings
    }

    fn finalize_settings_save(
        main_path: &Path,
        client_fallback_path: Option<&Path>,
        new_settings: &VeloxSettings,
        is_host_change: bool,
        primary_result: Result<(), String>,
    ) -> Result<String, String> {
        match primary_result {
            Ok(()) => {
                apply_shared_read_acl_if_needed(main_path);
                if let Some(fb_path) = client_fallback_path {
                    if fb_path.is_file() {
                        let _ = std::fs::remove_file(fb_path);
                    }
                }
                Ok("Impostazioni salvate (attive subito)".to_owned())
            }
            Err(err) if is_permission_denied_error_msg(&err) => {
                if is_host_change {
                    Err(
                        "Servizio protetto: apri Velox come Admin per salvare impostazioni Host"
                            .to_owned(),
                    )
                } else if let Some(fb_path) = client_fallback_path {
                    match new_settings.save_atomic(fb_path) {
                        Ok(()) => Ok(
                            "Preferenze Client salvate localmente (per impostazioni Host serve Admin)"
                                .to_owned(),
                        ),
                        Err(fb_err) => Err(format!("Errore salvataggio Client: {fb_err}")),
                    }
                } else {
                    Err(
                        "Servizio protetto: apri Velox come Admin per salvare impostazioni Host"
                            .to_owned(),
                    )
                }
            }
            Err(err) => Err(format!("Errore salvataggio impostazioni: {err}")),
        }
    }

    fn save_settings_with_fallback(
        config_dir: &Path,
        client_fallback_path: Option<&Path>,
        new_settings: &VeloxSettings,
        is_host_change: bool,
    ) -> Result<String, String> {
        let main_path = config_dir.join(SETTINGS_FILENAME);
        let primary_result = new_settings.save_atomic(&main_path);
        finalize_settings_save(
            &main_path,
            client_fallback_path,
            new_settings,
            is_host_change,
            primary_result,
        )
    }

    fn build_friend_launch_args(
        entry: &FriendEntry,
        fallback_signaling: Option<&str>,
        profile: &str,
        codec: &str,
        settings: &VeloxSettings,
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

        let mut args = Vec::with_capacity(20);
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
        append_client_settings_args(&mut args, settings);
        Ok(args)
    }

    struct InviteBuildParams<'a> {
        host_name: &'a str,
        velox_id: &'a str,
        user_tag: Option<&'a str>,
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
            user_tag: params
                .user_tag
                .map(str::trim)
                .filter(|s| parse_user_tag(s).is_some())
                .map(ToOwned::to_owned),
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
            user_tag: None,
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

    pub(super) fn close_all_existing_dashboard_windows() {
        use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;

        let class_name = encode_wide_null(DASHBOARD_CLASS_NAME);
        let my_pid = std::process::id();
        let mut prev = HWND::default();
        let mut targets: Vec<(HWND, u32)> = Vec::new();

        // Phase 1: enumerate all existing windows without mutating/closing them mid-walk.
        for _ in 0..16 {
            let hwnd = match unsafe {
                FindWindowExW(
                    HWND::default(),
                    prev,
                    PCWSTR::from_raw(class_name.as_ptr()),
                    PCWSTR::null(),
                )
            } {
                Ok(h) if !h.0.is_null() => h,
                _ => break,
            };
            prev = hwnd;

            let mut pid = 0u32;
            unsafe {
                let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid != 0 && pid != my_pid {
                targets.push((hwnd, pid));
            }
        }

        // Phase 2: open handles, post graceful exit, and wait for deterministic shutdown.
        let mut guards: Vec<ProcessHandleGuard> = Vec::with_capacity(targets.len());
        for (hwnd, pid) in targets {
            if let Ok(h) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
                guards.push(ProcessHandleGuard(h));
            }
            let _ = unsafe { PostMessageW(hwnd, WM_COMMAND, WPARAM(CMD_EXIT), LPARAM(0)) };
            let _ = unsafe { PostMessageW(hwnd, WM_VELOX_QUIT, WPARAM(0), LPARAM(0)) };
        }

        for guard in guards {
            let _ = unsafe { WaitForSingleObject(guard.0, 4_000) };
        }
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

    /// Minimal GDI resources needed ONLY for the 3 dark native `EDIT` controls (`WM_CTLCOLOREDIT`)
    /// and the system tray fallback icon. All visible UI chrome is rendered in Direct2D (`ui_d2d`).
    struct DashboardGdi {
        font_mono: HFONT,
        brush_input: HBRUSH,
        custom_icon: Option<HICON>,
    }

    impl DashboardGdi {
        fn new(dpi: u32) -> Self {
            let name = encode_wide_null("Consolas");
            let mut face_buf = [0u16; 32];
            let len = name.len().min(face_buf.len());
            face_buf[..len].copy_from_slice(&name[..len]);
            unsafe {
                let font_mono = CreateFontW(
                    -scale_px(13, dpi),
                    0,
                    0,
                    0,
                    FW_NORMAL.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    DEFAULT_QUALITY.0 as u32,
                    (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                    PCWSTR::from_raw(face_buf.as_ptr()),
                );
                Self {
                    font_mono,
                    brush_input: CreateSolidBrush(COL_INPUT_BG),
                    custom_icon: create_velox_icon(),
                }
            }
        }
    }

    impl Drop for DashboardGdi {
        fn drop(&mut self) {
            unsafe {
                for obj in [HGDIOBJ(self.font_mono.0), HGDIOBJ(self.brush_input.0)] {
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
        user_tag: Option<String>,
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
        active_client: Option<crate::session_badge::RemoteSessionBadgeInfo>,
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
                user_tag: config
                    .active_user_tag
                    .read()
                    .ok()
                    .and_then(|g| g.clone())
                    .or_else(|| config.initial_user_tag.clone()),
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
                active_client: None,
            }
        }
    }

    struct FriendRequestUiResult {
        message: String,
        is_err: bool,
        added_velox_id: Option<String>,
    }

    fn file_mtime_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.len(), meta.modified().ok()?))
    }

    struct DashboardState {
        combo_items: Vec<ComboEntry>,
        tailscale_peers: Vec<TailscalePeer>,
        online_friend_ids: HashSet<String>,
        selected_friend_id: Option<String>,
        selected_card_idx: Option<usize>,
        selected_route_hint: String,
        selected_quality: usize, // 0 = 4G 720p, 1 = Auto 1080p, 2 = Ultra 1440p
        selected_codec: usize,   // 0 = H.264, 1 = HEVC
        scroll_y: f32,
        focused_edit: usize, // 0 = none, 1 = access_key, 2 = target, 3 = pin
        hovered: Option<DashboardHit>,
        pressed: Option<DashboardHit>,
        mouse_tracked: bool,
        suppress_target_change: bool,
        live: LiveDisplayInfo,
        edited_tag_guard: Option<(String, std::time::Instant)>,
        last_friends_stamp: Option<(u64, std::time::SystemTime)>,
        last_settings_stamp: Option<(u64, std::time::SystemTime)>,
        access_key_weak: bool,
        host_feedback: String,
        host_feedback_is_err: bool,
        show_settings_view: bool,
        settings_tab: usize, // 0 = Host, 1 = Client
        settings: VeloxSettings,
        settings_feedback: String,
        settings_feedback_is_err: bool,
    }

    struct DashboardContext {
        config: TrayConfig,
        dpi: u32,
        hinstance: HINSTANCE,
        edit_access_key: HWND,
        edit_target: HWND,
        edit_pin: HWND,
        hwnd_slot: Arc<AtomicIsize>,
        connected_client: Arc<Mutex<Option<String>>>,
        connected_session: Arc<Mutex<Option<crate::session_badge::RemoteSessionBadgeInfo>>>,
        session_badge: RefCell<Option<crate::session_badge::HostSessionBadgeWindow>>,
        client_feedback: Arc<Mutex<ClientFeedbackState>>,
        update_ui: Arc<Mutex<UpdateUiState>>,
        peer_refresh_state: Arc<Mutex<PeerRefreshState>>,
        peer_refresh_in_flight: Arc<AtomicBool>,
        friend_req_in_flight: Arc<AtomicBool>,
        friend_req_result: Arc<Mutex<Option<FriendRequestUiResult>>>,
        gdi: DashboardGdi,
        d2d: RefCell<Option<D2dUiRenderer>>,
        hits: RefCell<Vec<HitRegion<DashboardHit>>>,
        modal_open: Cell<bool>,
        state: RefCell<DashboardState>,
    }

    struct ModalOpenGuard<'a>(&'a Cell<bool>);

    impl<'a> ModalOpenGuard<'a> {
        fn try_enter(flag: &'a Cell<bool>) -> Option<Self> {
            if flag.get() {
                return None;
            }
            flag.set(true);
            Some(Self(flag))
        }
    }

    impl Drop for ModalOpenGuard<'_> {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }

    fn dip_box_contains((x, y, w, h): (i32, i32, i32, i32), dx: f32, dy: f32) -> bool {
        DipRect::new(x as f32, y as f32, w as f32, h as f32).contains(dx, dy)
    }

    /// Restores `edit_pin` back to the user's personal access key (or empty) if it currently
    /// holds the `friend_secret` of the previously selected friend, preventing stale friend
    /// secrets from being sent to a different Tailscale host or after removing a friend.
    fn restore_pin_if_matches_friend(ctx: &DashboardContext, prev_friend_id: Option<&str>) {
        let Some(prev_id) = prev_friend_id else {
            return;
        };
        let prev_secret = ctx
            .config
            .friends_store
            .read()
            .ok()
            .and_then(|s| s.find_by_id(prev_id).map(|e| e.friend_secret.clone()));
        if let Some(secret) = prev_secret {
            if read_window_text(ctx.edit_pin).trim() == secret.trim() {
                let fallback = read_window_text(ctx.edit_access_key);
                set_window_text(ctx.edit_pin, fallback.trim());
            }
        }
    }

    unsafe fn paint_gdi_fallback(
        hdc: HDC,
        client_rect: RECT,
        gdi: &DashboardGdi,
        message: &str,
        button_label: &str,
        btn_dip: DipRect,
        dpi: u32,
    ) {
        let _ = FillRect(hdc, &client_rect, gdi.brush_input);
        let prev_font = SelectObject(hdc, HGDIOBJ(gdi.font_mono.0));
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COL_TEXT_PRIMARY);
        let mut msg_rc = RECT {
            left: scale_px(24, dpi),
            top: scale_px(24, dpi),
            right: client_rect.right - scale_px(24, dpi),
            bottom: scale_px(80, dpi),
        };
        let mut msg_w = encode_wide_null(message);
        let msg_len = msg_w.len().saturating_sub(1);
        let _ = DrawTextW(
            hdc,
            &mut msg_w[..msg_len],
            &mut msg_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        let mut btn_rc = rect_wh(
            scale_px(btn_dip.x as i32, dpi),
            scale_px(btn_dip.y as i32, dpi),
            scale_px(btn_dip.w as i32, dpi),
            scale_px(btn_dip.h as i32, dpi),
        );
        let mut btn_w = encode_wide_null(button_label);
        let btn_len = btn_w.len().saturating_sub(1);
        let _ = DrawTextW(
            hdc,
            &mut btn_w[..btn_len],
            &mut btn_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        SelectObject(hdc, prev_font);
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

    fn rebuild_combo_from_store(ctx: &DashboardContext, select_friend_id: Option<&str>) {
        let friends_entries = ctx
            .config
            .friends_store
            .read()
            .map(|s| s.entries.clone())
            .unwrap_or_default();
        let mut st = ctx.state.borrow_mut();
        let items = build_unified_combo_entries(
            &friends_entries,
            &st.online_friend_ids,
            &st.tailscale_peers,
        );
        let desired_sel = select_friend_id
            .map(ToOwned::to_owned)
            .or_else(|| st.selected_friend_id.clone());
        st.selected_card_idx = desired_sel.as_deref().and_then(|wanted| {
            items.iter().position(|item| match item {
                ComboEntry::RemoteFriend { entry, .. } | ComboEntry::LocalInvite { entry, .. } => {
                    entry.velox_id.eq_ignore_ascii_case(wanted)
                }
                ComboEntry::TailscalePeer(_) => false,
            })
        });
        let max_scroll = compute_grid_max_scroll(items.len());
        st.scroll_y = st.scroll_y.clamp(0.0, max_scroll);
        st.combo_items = items;
    }

    fn sync_live_status_from_sources(ctx: &DashboardContext) {
        let mut live = ctx.state.borrow().live.clone();

        let main_settings_path = ctx.config.config_dir.join(SETTINGS_FILENAME);
        let new_settings_stamp = file_mtime_stamp(&main_settings_path);
        let prev_settings_stamp = ctx.state.borrow().last_settings_stamp;
        if new_settings_stamp != prev_settings_stamp {
            let fallback = user_fallback_settings_path(&ctx.config.config_dir);
            let reloaded = load_effective_settings(&ctx.config.config_dir, fallback.as_deref());
            let mut st = ctx.state.borrow_mut();
            st.last_settings_stamp = new_settings_stamp;
            st.settings = reloaded;
        }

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
                    let guard_tag = {
                        let mut st = ctx.state.borrow_mut();
                        match st.edited_tag_guard.clone() {
                            Some((expected, deadline)) => {
                                if status.user_tag.as_deref() == Some(expected.as_str())
                                    || std::time::Instant::now() >= deadline
                                {
                                    st.edited_tag_guard = None;
                                    None
                                } else {
                                    Some(expected)
                                }
                            }
                            None => None,
                        }
                    };
                    let live_status_mtime = file_mtime_stamp(&dir.join("live_status.json"))
                        .map(|(_, m)| m);
                    let settings_newer_than_live = new_settings_stamp
                        .map(|(_, m)| m)
                        .zip(live_status_mtime)
                        .is_some_and(|(sm, lm)| sm > lm);
                    if let Some(expected) = guard_tag {
                        live.user_tag = Some(expected);
                    } else if settings_newer_than_live {
                        if let Some(tag) = ctx.state.borrow().settings.current_user_tag() {
                            live.user_tag = Some(tag);
                        }
                    } else if status.user_tag.is_some() {
                        live.user_tag = status.user_tag;
                    }
                    if !status.lan_ip.is_empty() {
                        live.lan_ip = status.lan_ip;
                    }
                    live.tailscale_ip = status.tailscale_ip;
                    live.public_endpoint = status.public_endpoint;
                    live.upnp_active = status.upnp_active;
                    live.signaling_status = status.signaling_status;
                    live.running_as_system = status.running_as_system;
                    live.active_client = if live.service_online {
                        match (status.active_client_name, status.active_client_ip) {
                            (Some(name), Some(ip)) if !name.is_empty() && !ip.is_empty() => {
                                Some(crate::session_badge::RemoteSessionBadgeInfo {
                                    client_name: name,
                                    client_ip: ip,
                                    client_platform: status
                                        .active_client_platform
                                        .unwrap_or_else(|| "Dispositivo".to_owned()),
                                    view_only: status.active_client_view_only,
                                    location: status
                                        .active_client_location
                                        .unwrap_or_else(|| "Rete locale".to_owned()),
                                })
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };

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
            if let Ok(tag_guard) = ctx.config.active_user_tag.read() {
                if tag_guard.is_some() {
                    live.user_tag = tag_guard.clone();
                }
            }
        }

        if live.user_tag.is_none() {
            live.user_tag = ctx.state.borrow().settings.current_user_tag();
        }

        ctx.state.borrow_mut().live = live.clone();

        // Reload `friends.json` if `--system-host` or another instance updated it (e.g. accepted
        // an incoming friend request), refreshing Dashboard cards automatically.
        let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
        let new_stamp = file_mtime_stamp(&friends_path);
        let prev_stamp = ctx.state.borrow().last_friends_stamp;
        if new_stamp != prev_stamp {
            ctx.state.borrow_mut().last_friends_stamp = new_stamp;
            let reloaded = FriendsStore::load(&friends_path);
            if let Ok(mut guard) = ctx.config.friends_store.write() {
                *guard = reloaded;
            }
            rebuild_combo_from_store(ctx, None);
        }

        let effective_badge = if ctx.config.companion_service_mode {
            live.active_client
        } else {
            ctx.connected_session.lock().ok().and_then(|g| g.clone())
        };
        if let Some(ref mut badge) = *ctx.session_badge.borrow_mut() {
            badge.update(effective_badge);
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
        settings: &VeloxSettings,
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
        append_client_settings_args(&mut args, settings);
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
        let (pending_feedback, should_shutdown) = {
            let Ok(mut guard) = ctx.update_ui.lock() else {
                return;
            };
            (
                guard.pending_feedback.take(),
                guard.pending_shutdown_for_apply,
            )
        };

        if let Some((msg, is_err)) = pending_feedback {
            let mut st = ctx.state.borrow_mut();
            st.host_feedback = msg;
            st.host_feedback_is_err = is_err;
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

            {
                let mut st = ctx.state.borrow_mut();
                st.host_feedback = "Controllo aggiornamenti...".to_owned();
                st.host_feedback_is_err = false;
            }
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }

        let typed_target = read_window_text(ctx.edit_target);
        let (candidate_ips, self_ts_ip) = {
            let st = ctx.state.borrow();
            let mut ips = Vec::with_capacity(9);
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
                            let is_major =
                                crate::updater::is_major_update(APP_VERSION, &upd.version);
                            let src = upd.source_label.clone();
                            guard.available_update = Some(upd);
                            guard.pending_feedback = Some((
                                if is_major {
                                    format!("Major Update v{clean_ver} ({src}) · clicca per installare")
                                } else {
                                    format!("Disponibile v{clean_ver} ({src}) · clicca per installare")
                                },
                                false,
                            ));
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
        {
            let mut st = ctx.state.borrow_mut();
            st.host_feedback = format!("Download v{clean_ver} ({})...", update.source_label);
            st.host_feedback_is_err = false;
        }
        unsafe {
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
        let target_raw = read_window_text(ctx.edit_target);
        let pin_raw = read_window_text(ctx.edit_pin);
        let access_key_raw = read_window_text(ctx.edit_access_key);
        let settings = load_effective_settings(
            &ctx.config.config_dir,
            user_fallback_settings_path(&ctx.config.config_dir).as_deref(),
        );
        let (profile_idx, codec_idx, selected_friend_id, fallback_sig) = {
            let mut st = ctx.state.borrow_mut();
            st.settings = settings.clone();
            (
                st.selected_quality,
                st.selected_codec as i32,
                st.selected_friend_id.clone(),
                st.live.signaling_server.clone(),
            )
        };

        let profile = match profile_idx {
            0 => "cellular",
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
                match build_friend_launch_args(
                    &friend,
                    fallback_sig.as_deref(),
                    profile,
                    codec,
                    &settings,
                ) {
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
                    match build_friend_launch_args(
                        &friend,
                        fallback_sig.as_deref(),
                        profile,
                        codec,
                        &settings,
                    ) {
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

        let args =
            match build_client_launch_args(&target_raw, &effective_pin, profile, codec, &settings) {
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
                rect: rect_wh(s(x + 7), s(y + (h - 17) / 2), s(w - 14), s(18)),
                id: spec.id,
                font: spec.font,
            },
        );
        apply_edit_padding_and_limit(edit, spec.limit, dpi);
        edit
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

    fn lparam_to_dip(lparam: LPARAM, dpi: u32) -> (f32, f32) {
        let px_x = (lparam.0 & 0xFFFF) as u16 as i16 as f32;
        let px_y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as f32;
        let scale = 96.0 / (dpi.max(96) as f32);
        (px_x * scale, px_y * scale)
    }

    fn request_mouse_leave_tracking(hwnd: HWND) {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        unsafe {
            let _ = TrackMouseEvent(&mut tme);
        }
    }

    // -------------------------------------------------------------------------
    // Modern Direct2D Modals (`Invita Amico` & `Aggiungi Amico & Signaling`)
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
        EditUsername,
    }

    enum ModalOutcome {
        InviteCreated {
            friend_name: String,
            access: FriendAccess,
        },
        FriendAdded(Box<FriendEntry>),
        SendFriendRequest(String),
        UsernameUpdated(String),
        SignalingUpdated(Option<String>),
    }

    struct ModalUiState {
        selected_access: usize,
        focused_edit: usize,
        hovered: Option<ModalHit>,
        pressed: Option<ModalHit>,
        mouse_tracked: bool,
        feedback: (String, bool),
        done: bool,
        outcome: Option<ModalOutcome>,
    }

    struct ModalContext<'a> {
        kind: ModalKind,
        dpi: u32,
        gdi: &'a DashboardGdi,
        edit_primary: HWND,
        edit_signaling: HWND,
        own_tag: Option<String>,
        on_signaling_saved: Option<&'a super::SignalingSaveCallback>,
        d2d: RefCell<Option<D2dUiRenderer>>,
        hits: RefCell<Vec<HitRegion<ModalHit>>>,
        state: RefCell<ModalUiState>,
    }

    unsafe fn paint_modal(hwnd: HWND, mctx: &ModalContext<'_>) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);

        let vm = {
            let st = mctx.state.borrow();
            match mctx.kind {
                ModalKind::InviteFriend => ModalRenderVm {
                    kind: ModalVmKind::InviteFriend,
                    title: "Invita un Amico".to_owned(),
                    subtitle: "Scegli un nome e il livello di controllo su questo PC".to_owned(),
                    selected_access: st.selected_access,
                    feedback: st.feedback.0.clone(),
                    feedback_is_err: st.feedback.1,
                    focused_edit: st.focused_edit,
                    hovered: st.hovered,
                    pressed: st.pressed,
                },
                ModalKind::AddFriend => ModalRenderVm {
                    kind: ModalVmKind::AddFriend,
                    title: "Aggiungi Amico".to_owned(),
                    subtitle: "Inserisci il tag (es. Cosmin#48291) oppure incolla un codice velox://friend?..."
                        .to_owned(),
                    selected_access: 0,
                    feedback: st.feedback.0.clone(),
                    feedback_is_err: st.feedback.1,
                    focused_edit: st.focused_edit,
                    hovered: st.hovered,
                    pressed: st.pressed,
                },
                ModalKind::EditUsername => {
                    let sub = match mctx.own_tag.as_deref() {
                        Some(tag) => format!("Tag attuale: {tag}"),
                        None => "Scegli il tuo nome visibile agli amici".to_owned(),
                    };
                    ModalRenderVm {
                        kind: ModalVmKind::EditUsername,
                        title: "Modifica Username Velox".to_owned(),
                        subtitle: sub,
                        selected_access: 0,
                        feedback: st.feedback.0.clone(),
                        feedback_is_err: st.feedback.1,
                        focused_edit: st.focused_edit,
                        hovered: st.hovered,
                        pressed: st.pressed,
                    }
                }
            }
        };

        let maybe_hits = if let Ok(mut d2d_opt) = mctx.d2d.try_borrow_mut() {
            if let Some(ref mut d2d) = *d2d_opt {
                d2d.paint_modal(hdc, client_rect, &vm)
            } else {
                let close_rc = DipRect::new(24.0, 120.0, 140.0, 34.0);
                paint_gdi_fallback(
                    hdc,
                    client_rect,
                    mctx.gdi,
                    "Direct2D non disponibile",
                    "[ Chiudi ]",
                    close_rc,
                    mctx.dpi,
                );
                Some(vec![HitRegion {
                    rect: close_rc,
                    hit: ModalHit::Cancel,
                }])
            }
        } else {
            None
        };
        if let Some(new_hits) = maybe_hits {
            if let Ok(mut h) = mctx.hits.try_borrow_mut() {
                *h = new_hits;
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }

    unsafe fn handle_modal_hit(hwnd: HWND, mctx: &ModalContext<'_>, hit: ModalHit) {
        match hit {
            ModalHit::AccessOption(idx) => {
                mctx.state.borrow_mut().selected_access = idx.min(2);
                let _ = InvalidateRect(hwnd, None, false);
            }
            ModalHit::Submit => match mctx.kind {
                ModalKind::InviteFriend => {
                    let name = read_window_text(mctx.edit_primary);
                    let access_idx = mctx.state.borrow().selected_access;
                    let access = match access_idx {
                        1 => FriendAccess::Unattended,
                        2 => FriendAccess::ViewOnly,
                        _ => FriendAccess::AskApproval,
                    };
                    {
                        let mut st = mctx.state.borrow_mut();
                        st.outcome = Some(ModalOutcome::InviteCreated {
                            friend_name: name,
                            access,
                        });
                        st.done = true;
                    }
                    let _ = DestroyWindow(hwnd);
                }
                ModalKind::AddFriend => {
                    let raw_input = read_window_text(mctx.edit_primary);
                    match parse_add_friend_input(&raw_input, mctx.own_tag.as_deref()) {
                        Ok(AddFriendInput::UserTag(target_tag)) => {
                            {
                                let mut st = mctx.state.borrow_mut();
                                st.outcome = Some(ModalOutcome::SendFriendRequest(target_tag));
                                st.done = true;
                            }
                            let _ = DestroyWindow(hwnd);
                        }
                        Ok(AddFriendInput::FriendCode(entry)) => {
                            {
                                let mut st = mctx.state.borrow_mut();
                                st.outcome = Some(ModalOutcome::FriendAdded(entry));
                                st.done = true;
                            }
                            let _ = DestroyWindow(hwnd);
                        }
                        Err(msg) => {
                            mctx.state.borrow_mut().feedback = (msg, true);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                ModalKind::EditUsername => {
                    let raw_user = read_window_text(mctx.edit_primary);
                    match validate_username(&raw_user) {
                        Ok(valid) => {
                            {
                                let mut st = mctx.state.borrow_mut();
                                st.outcome = Some(ModalOutcome::UsernameUpdated(valid));
                                st.done = true;
                            }
                            let _ = DestroyWindow(hwnd);
                        }
                        Err(_) => {
                            mctx.state.borrow_mut().feedback = (
                                "Username non valido: usa 3–24 caratteri (lettere, numeri, _ o -), iniziando con lettera o numero."
                                    .to_owned(),
                                true,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            },
            ModalHit::SaveSignaling => {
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
                            let mut st = mctx.state.borrow_mut();
                            st.feedback = (msg, false);
                            st.outcome = Some(ModalOutcome::SignalingUpdated(saved));
                        }
                        Err(err) => {
                            let msg = if err.starts_with("Servizio protetto:") {
                                err
                            } else {
                                format!("Errore: {err}")
                            };
                            mctx.state.borrow_mut().feedback = (msg, true);
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            ModalHit::Cancel => {
                mctx.state.borrow_mut().done = true;
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    unsafe extern "system" fn modal_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ModalContext<'_>;
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                if !ptr.is_null() {
                    paint_modal(hwnd, &*ptr);
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CTLCOLOREDIT => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                    SetTextColor(hdc, COL_TEXT_PRIMARY);
                    SetBkColor(hdc, COL_INPUT_BG);
                    return LRESULT(mctx.gdi.brush_input.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_MOUSEMOVE => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let (dx, dy) = lparam_to_dip(lparam, mctx.dpi);
                    let hit = hit_test(&mctx.hits.borrow(), dx, dy);
                    let (changed, need_track) = {
                        let mut st = mctx.state.borrow_mut();
                        let ch = st.hovered != hit;
                        st.hovered = hit;
                        let nt = !st.mouse_tracked;
                        if nt {
                            st.mouse_tracked = true;
                        }
                        (ch, nt)
                    };
                    if need_track {
                        request_mouse_leave_tracking(hwnd);
                    }
                    if changed {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let changed = {
                        let mut st = mctx.state.borrow_mut();
                        let ch = st.hovered.is_some() || st.pressed.is_some();
                        st.hovered = None;
                        st.pressed = None;
                        st.mouse_tracked = false;
                        ch
                    };
                    if changed {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if !ptr.is_null() && ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                    let mctx = &*ptr;
                    if mctx.state.borrow().hovered.is_some() {
                        if let Ok(hand) = LoadCursorW(HINSTANCE::default(), IDC_HAND) {
                            let _ = SetCursor(hand);
                            return LRESULT(1);
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_LBUTTONDOWN => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let (dx, dy) = lparam_to_dip(lparam, mctx.dpi);
                    let focus_target = match mctx.kind {
                        ModalKind::InviteFriend if dip_box_contains(RECT_MODAL_INVITE_NAME, dx, dy) => {
                            Some(mctx.edit_primary)
                        }
                        ModalKind::AddFriend if dip_box_contains(RECT_MODAL_ADD_CODE, dx, dy) => {
                            Some(mctx.edit_primary)
                        }
                        ModalKind::AddFriend if dip_box_contains(RECT_MODAL_ADD_SIG, dx, dy) => {
                            Some(mctx.edit_signaling)
                        }
                        ModalKind::EditUsername
                            if dip_box_contains(RECT_MODAL_USERNAME_INPUT, dx, dy) =>
                        {
                            Some(mctx.edit_primary)
                        }
                        _ => None,
                    };
                    let hit = hit_test(&mctx.hits.borrow(), dx, dy);
                    let had_edit_focus = {
                        let mut st = mctx.state.borrow_mut();
                        st.pressed = hit;
                        st.focused_edit != 0
                    };
                    if let Some(edit) = focus_target {
                        let _ = SetFocus(edit);
                    } else if had_edit_focus {
                        let _ = SetFocus(hwnd);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let (dx, dy) = lparam_to_dip(lparam, mctx.dpi);
                    let hit = hit_test(&mctx.hits.borrow(), dx, dy);
                    let pressed = {
                        let mut st = mctx.state.borrow_mut();
                        st.pressed.take()
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                    if let Some(target) = hit {
                        if pressed == Some(target) {
                            handle_modal_hit(hwnd, mctx, target);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let id = wparam.0 & 0xFFFF;
                    let notif = ((wparam.0 >> 16) & 0xFFFF) as u32;
                    if notif == EN_SETFOCUS || notif == EN_KILLFOCUS {
                        let focus_slot = if notif == EN_SETFOCUS {
                            match id {
                                ID_MODAL_EDIT_PRIMARY => 1,
                                ID_MODAL_EDIT_SIGNALING => 2,
                                _ => 0,
                            }
                        } else {
                            0
                        };
                        mctx.state.borrow_mut().focused_edit = focus_slot;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                if !ptr.is_null() {
                    (&*ptr).state.borrow_mut().done = true;
                }
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                if !ptr.is_null() {
                    (&*ptr).state.borrow_mut().done = true;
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
        own_tag: Option<String>,
        on_signaling_saved: Option<&'a super::SignalingSaveCallback>,
    }

    unsafe fn run_modal_dialog(params: ModalDialogParams<'_>) -> Option<ModalOutcome> {
        let class_wide = encode_wide_null(MODAL_CLASS_NAME);
        let cursor = LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(modal_wnd_proc),
            hInstance: params.hinstance,
            hCursor: cursor,
            lpszClassName: PCWSTR::from_raw(class_wide.as_ptr()),
            ..WNDCLASSEXW::default()
        };
        let registered = RegisterClassExW(&wc) != 0;
        let _class_guard = registered.then(|| ModalClassGuard {
            class_wide: class_wide.clone(),
            hinstance: params.hinstance,
        });

        let (title, client_w, client_h) = match params.kind {
            ModalKind::InviteFriend => ("Invita Amico — Velox", MODAL_INVITE_W, MODAL_INVITE_H),
            ModalKind::AddFriend => ("Aggiungi Amico — Velox", MODAL_ADD_W, MODAL_ADD_H),
            ModalKind::EditUsername => (
                "Modifica Username — Velox",
                MODAL_USERNAME_W,
                MODAL_USERNAME_H,
            ),
        };
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let ex_style = WS_EX_DLGMODALFRAME;
        let (win_w, win_h) = compute_outer_window_size(client_w, client_h, style, ex_style, params.dpi);

        let mut parent_rc = RECT::default();
        let (pos_x, pos_y) = if GetWindowRect(params.parent, &mut parent_rc).is_ok() {
            let pw = parent_rc.right - parent_rc.left;
            let ph = parent_rc.bottom - parent_rc.top;
            (
                (parent_rc.left + (pw - win_w) / 2).max(16),
                (parent_rc.top + (ph - win_h) / 2).max(16),
            )
        } else {
            (120, 120)
        };

        let title_w = encode_wide_null(title);
        let Ok(dlg) = CreateWindowExW(
            ex_style,
            PCWSTR::from_raw(class_wide.as_ptr()),
            PCWSTR::from_raw(title_w.as_ptr()),
            style,
            pos_x,
            pos_y,
            win_w,
            win_h,
            params.parent,
            HMENU::default(),
            params.hinstance,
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

        let (edit_primary, edit_signaling) = match params.kind {
            ModalKind::InviteFriend => {
                let edit_name = create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_INVITE_NAME,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_mono,
                        limit: 64,
                    },
                );
                (edit_name, HWND::default())
            }
            ModalKind::AddFriend => {
                let edit_code = create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_ADD_CODE,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_mono,
                        limit: 2048,
                    },
                );
                let edit_sig = create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_ADD_SIG,
                        id: ID_MODAL_EDIT_SIGNALING,
                        text: params.default_signaling,
                        font: params.gdi.font_mono,
                        limit: 256,
                    },
                );
                (edit_code, edit_sig)
            }
            ModalKind::EditUsername => {
                let edit_user = create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_USERNAME_INPUT,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_mono,
                        limit: 24,
                    },
                );
                (edit_user, HWND::default())
            }
        };

        let d2d = D2dUiRenderer::new(params.dpi).ok();
        let mctx = Box::new(ModalContext {
            kind: params.kind,
            dpi: params.dpi,
            gdi: params.gdi,
            edit_primary,
            edit_signaling,
            own_tag: params.own_tag,
            on_signaling_saved: params.on_signaling_saved,
            d2d: RefCell::new(d2d),
            hits: RefCell::new(Vec::new()),
            state: RefCell::new(ModalUiState {
                selected_access: 0,
                focused_edit: 1,
                hovered: None,
                pressed: None,
                mouse_tracked: false,
                feedback: (String::new(), false),
                done: false,
                outcome: None,
            }),
        });
        let mctx_ptr = std::ptr::from_ref(mctx.as_ref()) as isize;
        SetWindowLongPtrW(dlg, GWLP_USERDATA, mctx_ptr);

        let _ = EnableWindow(params.parent, false);
        let _parent_guard = ParentEnableGuard(params.parent);

        let _ = ShowWindow(dlg, SW_SHOW);
        let _ = SetForegroundWindow(dlg);
        let _ = SetFocus(edit_primary);
        SendMessageW(edit_primary, EM_SETSEL, WPARAM(0), LPARAM(-1));

        let mut msg = MSG::default();
        while !mctx.state.borrow().done && IsWindow(dlg).as_bool() {
            let res = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
            if res <= 0 {
                if res == 0 {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            if msg.message == WM_KEYDOWN {
                let vk = msg.wParam.0 as u16;
                if vk == VK_ESCAPE.0 {
                    handle_modal_hit(dlg, &mctx, ModalHit::Cancel);
                    continue;
                }
                if vk == VK_RETURN.0 {
                    let hit = if !edit_signaling.0.is_null() && msg.hwnd == edit_signaling {
                        ModalHit::SaveSignaling
                    } else {
                        ModalHit::Submit
                    };
                    handle_modal_hit(dlg, &mctx, hit);
                    continue;
                }
                if vk == VK_TAB.0 && !edit_signaling.0.is_null() {
                    let next = if msg.hwnd == edit_primary {
                        edit_signaling
                    } else {
                        edit_primary
                    };
                    let _ = SetFocus(next);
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
        let outcome = mctx.state.borrow_mut().outcome.take();
        outcome
    }

    // -------------------------------------------------------------------------
    // Main Widescreen Direct2D Dashboard (`860 × 550` DIPs)
    // -------------------------------------------------------------------------

    pub(super) fn run_dashboard_loop(
        config: TrayConfig,
        hwnd_slot: Arc<AtomicIsize>,
        connected_client: Arc<Mutex<Option<String>>>,
        connected_session: Arc<Mutex<Option<crate::session_badge::RemoteSessionBadgeInfo>>>,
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
                ((screen_w - DASHBOARD_W) / 2).max(20),
                ((screen_h - DASHBOARD_H) / 2).max(20),
                DASHBOARD_W,
                DASHBOARD_H,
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
        let d2d = match D2dUiRenderer::new(dpi) {
            Ok(r) => Some(r),
            Err(err) => {
                tracing::error!(error = %err, "Direct2D UI renderer init failed");
                None
            }
        };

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

        let (win_w, win_h) =
            compute_outer_window_size(DASHBOARD_W, DASHBOARD_H, style, WINDOW_EX_STYLE(0), dpi);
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

        // Only 3 dark borderless EDIT boxes live as native Win32 child windows; every card,
        // button, pill, segmented control, icon, and glow is Direct2D GPU-rendered.
        let initial_key_text = config.initial_access_key.as_deref().unwrap_or("");
        let initial_access_key_weak =
            !initial_key_text.trim().is_empty() && initial_key_text.trim().len() < 8;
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

        let initial_friends = config
            .friends_store
            .read()
            .map(|s| s.entries.clone())
            .unwrap_or_default();
        let initial_combo_items =
            build_unified_combo_entries(&initial_friends, &HashSet::new(), &[]);

        let show_on_start = config.show_on_start;
        let initial_feedback = if config.companion_service_mode {
            "Servizio SYSTEM+UAC attivo · UAC e Ctrl+Alt+Canc abilitati".to_owned()
        } else if !config.elevated {
            "Clicca 'Attiva Admin + UAC' sopra per controllo totale (1-click)".to_owned()
        } else if config.initial_access_key.is_some() {
            "Chiave fissa attiva · clicca sopra per abilitare anche UAC/Lock".to_owned()
        } else {
            "Usa '+ Invita Amico' o clicca sopra per attivare SYSTEM+UAC".to_owned()
        };
        let initial_feedback_err = !config.elevated && !config.companion_service_mode;

        let mut initial_settings = load_effective_settings(
            &config.config_dir,
            user_fallback_settings_path(&config.config_dir).as_deref(),
        );
        if !config.config_dir.join(SETTINGS_FILENAME).is_file() && config.fps > 0 {
            initial_settings.host_fps = config.fps;
            initial_settings.sanitize();
        }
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
        let friend_req_in_flight = Arc::new(AtomicBool::new(false));
        let friend_req_result = Arc::new(Mutex::new(None));
        let initial_friends_stamp = file_mtime_stamp(&config.config_dir.join(FRIENDS_FILENAME));
        let initial_settings_stamp = file_mtime_stamp(&config.config_dir.join(SETTINGS_FILENAME));

        let badge_disconnect_cb: crate::session_badge::BadgeDisconnectCallback = config
            .on_disconnect_client
            .clone()
            .unwrap_or_else(|| Arc::new(|_| {}));
        let session_badge =
            crate::session_badge::HostSessionBadgeWindow::create(badge_disconnect_cb);

        let ctx_box = Box::new(DashboardContext {
            config,
            dpi,
            hinstance,
            edit_access_key,
            edit_target,
            edit_pin,
            hwnd_slot: Arc::clone(&hwnd_slot),
            connected_client,
            connected_session,
            session_badge: RefCell::new(session_badge),
            client_feedback,
            update_ui,
            peer_refresh_state,
            peer_refresh_in_flight,
            friend_req_in_flight,
            friend_req_result,
            gdi,
            d2d: RefCell::new(d2d),
            hits: RefCell::new(Vec::new()),
            modal_open: Cell::new(false),
            state: RefCell::new(DashboardState {
                combo_items: initial_combo_items,
                tailscale_peers: Vec::new(),
                online_friend_ids: HashSet::new(),
                selected_friend_id: None,
                selected_card_idx: None,
                selected_route_hint: String::new(),
                selected_quality: 1, // Auto 1080p default
                selected_codec: 0,   // H.264 default
                scroll_y: 0.0,
                focused_edit: 0,
                hovered: None,
                pressed: None,
                mouse_tracked: false,
                suppress_target_change: false,
                live,
                edited_tag_guard: None,
                last_friends_stamp: initial_friends_stamp,
                last_settings_stamp: initial_settings_stamp,
                access_key_weak: initial_access_key_weak,
                host_feedback: initial_feedback,
                host_feedback_is_err: initial_feedback_err,
                show_settings_view: false,
                settings_tab: 0,
                settings: initial_settings,
                settings_feedback: String::new(),
                settings_feedback_is_err: false,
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
            tracing::info!("Velox native Direct2D dashboard and system tray active");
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
                if msg.message == WM_KEYDOWN {
                    let vk = msg.wParam.0 as u16;
                    let in_settings = ctx_box.state.borrow().show_settings_view;
                    if vk == VK_ESCAPE.0 && in_settings && !ctx_box.modal_open.get() {
                        unsafe { set_settings_view_visible(hwnd, &ctx_box, false) };
                        continue;
                    } else if vk == VK_RETURN.0 {
                        if msg.hwnd == edit_access_key {
                            unsafe { handle_dashboard_hit(hwnd, &ctx_box, DashboardHit::SaveAccessKey) };
                            continue;
                        }
                        if !in_settings && (msg.hwnd == edit_target || msg.hwnd == edit_pin) {
                            unsafe { handle_dashboard_hit(hwnd, &ctx_box, DashboardHit::QuickConnect) };
                            continue;
                        }
                    } else if vk == VK_TAB.0 {
                        let next = if in_settings {
                            edit_access_key
                        } else if msg.hwnd == edit_access_key {
                            edit_target
                        } else if msg.hwnd == edit_target {
                            edit_pin
                        } else {
                            edit_access_key
                        };
                        unsafe {
                            let _ = SetFocus(next);
                        }
                        continue;
                    }
                }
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

    fn build_device_cards_vm(
        items: &[ComboEntry],
        ts_peers: &[TailscalePeer],
        selected_idx: Option<usize>,
        fallback_sig: Option<&str>,
    ) -> Vec<DeviceCardVm> {
        let mut cards = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
            let selected = selected_idx == Some(idx);
            match item {
                ComboEntry::RemoteFriend { entry, online, .. } => {
                    let icon = if entry.os.eq_ignore_ascii_case("android") {
                        DeviceIconKind::AndroidPhone
                    } else {
                        DeviceIconKind::WindowsPc
                    };
                    let mut chips = Vec::with_capacity(4);
                    if entry.lan_ip.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                        chips.push(CardChip {
                            label: "LAN".to_owned(),
                            tone: BadgeTone::Emerald,
                        });
                    }
                    if entry
                        .signaling_server
                        .as_deref()
                        .or(fallback_sig)
                        .is_some_and(|s| !s.trim().is_empty())
                    {
                        chips.push(CardChip {
                            label: "P2P".to_owned(),
                            tone: BadgeTone::Cyan,
                        });
                    }
                    if entry
                        .public_endpoint
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                    {
                        chips.push(CardChip {
                            label: "Pub".to_owned(),
                            tone: BadgeTone::Cyan,
                        });
                    }
                    if entry
                        .tailscale_ip
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                    {
                        chips.push(CardChip {
                            label: "TS".to_owned(),
                            tone: BadgeTone::Indigo,
                        });
                    }
                    let (acc_lbl, acc_tone) = match entry.access {
                        FriendAccess::Unattended => ("Libero", BadgeTone::Emerald),
                        FriendAccess::AskApproval => ("Conferma", BadgeTone::Cyan),
                        FriendAccess::ViewOnly => ("Vista", BadgeTone::Amber),
                    };
                    chips.push(CardChip {
                        label: acc_lbl.to_owned(),
                        tone: acc_tone,
                    });
                    let subtitle = if let Some(ref tag) = entry.user_tag {
                        let ip_hint = entry
                            .tailscale_ip
                            .as_deref()
                            .or(entry.lan_ip.as_deref())
                            .or(entry.public_endpoint.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        match ip_hint {
                            Some(ip) => format!("{tag} · {ip}"),
                            None => tag.clone(),
                        }
                    } else {
                        entry.velox_id.clone()
                    };
                    cards.push(DeviceCardVm {
                        index: idx,
                        title: entry.name.clone(),
                        subtitle,
                        icon,
                        online: *online,
                        selected,
                        connectable: true,
                        removable: true,
                        chips,
                    });
                }
                ComboEntry::LocalInvite { entry, .. } => {
                    let (acc_lbl, acc_tone) = match entry.access {
                        FriendAccess::Unattended => ("Libero", BadgeTone::Emerald),
                        FriendAccess::AskApproval => ("Conferma", BadgeTone::Cyan),
                        FriendAccess::ViewOnly => ("Solo vista", BadgeTone::Amber),
                    };
                    cards.push(DeviceCardVm {
                        index: idx,
                        title: entry.name.clone(),
                        subtitle: "Chiave ospite attiva".to_owned(),
                        icon: DeviceIconKind::GuestKey,
                        online: false,
                        selected,
                        connectable: false,
                        removable: true,
                        chips: vec![
                            CardChip {
                                label: "Ospite".to_owned(),
                                tone: BadgeTone::Amber,
                            },
                            CardChip {
                                label: acc_lbl.to_owned(),
                                tone: acc_tone,
                            },
                        ],
                    });
                }
                ComboEntry::TailscalePeer(peer) => {
                    let ts_meta = ts_peers.iter().find(|p| p.ip == peer.ip);
                    let online = ts_meta
                        .map(|p| p.online)
                        .unwrap_or_else(|| peer.label.starts_with('●'));
                    let is_android = ts_meta
                        .map(|p| p.os.eq_ignore_ascii_case("android"))
                        .unwrap_or(false);
                    let title = ts_meta
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| peer.ip.clone());
                    let mut chips = vec![CardChip {
                        label: "Tailscale".to_owned(),
                        tone: BadgeTone::Indigo,
                    }];
                    if online {
                        chips.push(CardChip {
                            label: "Online".to_owned(),
                            tone: BadgeTone::Emerald,
                        });
                    }
                    cards.push(DeviceCardVm {
                        index: idx,
                        title,
                        subtitle: peer.ip.clone(),
                        icon: if is_android {
                            DeviceIconKind::AndroidPhone
                        } else {
                            DeviceIconKind::WindowsPc
                        },
                        online,
                        selected,
                        connectable: true,
                        removable: false,
                        chips,
                    });
                }
            }
        }
        cards
    }

    unsafe fn paint_dashboard(hwnd: HWND, ctx: &DashboardContext) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);

        let (client_fb, client_fb_err) = ctx
            .client_feedback
            .lock()
            .map(|g| (g.message.clone(), g.is_err))
            .unwrap_or_else(|_| (String::new(), false));
        let connected_peer = ctx
            .connected_client
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .or_else(|| {
                ctx.state
                    .borrow()
                    .live
                    .active_client
                    .as_ref()
                    .map(|c| format!("{} ({})", c.client_name, c.client_ip))
            });
        let (upd_busy, upd_ver, upd_banner_label, upd_banner_is_major) = ctx
            .update_ui
            .lock()
            .ok()
            .map(|u| {
                let ver = u.available_update.as_ref().map(|a| a.version.clone());
                let (banner, major) = match u.available_update.as_ref() {
                    Some(upd) => {
                        let clean = upd.version.trim_start_matches(['v', 'V']);
                        let is_maj = crate::updater::is_major_update(APP_VERSION, &upd.version);
                        let label = if is_maj {
                            format!("⬆ MAJOR UPDATE Velox v{clean} disponibile ({})", upd.source_label)
                        } else {
                            format!("⬆ Aggiornamento Velox v{clean} disponibile ({})", upd.source_label)
                        };
                        (Some(label), is_maj)
                    }
                    None => (None, false),
                };
                (u.busy, ver, banner, major)
            })
            .unwrap_or((UpdateBusy::Idle, None, None, false));
        let has_gh_token = crate::updater::has_github_token(&ctx.config.config_dir);

        let vm = {
            let st = ctx.state.borrow();
            let live = &st.live;

            let is_system_active = if ctx.config.companion_service_mode {
                live.service_online
            } else {
                live.running_as_system
            };
            let host_status_clickable = !is_system_active;
            let (host_status_label, host_status_tone) = if is_system_active {
                (
                    "SYSTEM+UAC · Controllo totale".to_owned(),
                    HostStatusTone::Emerald,
                )
            } else if ctx.config.companion_service_mode && !live.service_online {
                (
                    "Riavvia Servizio SYSTEM+UAC".to_owned(),
                    HostStatusTone::Amber,
                )
            } else if ctx.config.elevated {
                (
                    "Admin · Attiva SYSTEM+UAC".to_owned(),
                    HostStatusTone::Amber,
                )
            } else {
                (
                    "Attiva Admin + UAC (1-click)".to_owned(),
                    HostStatusTone::Amber,
                )
            };

            let (host_right_meta, host_right_connected) = match connected_peer {
                Some(peer) => (format!("● {peer}"), true),
                None => {
                    let active_fps = if st.settings.host_fps > 0 {
                        st.settings.host_fps
                    } else {
                        ctx.config.fps
                    };
                    (format!("{} · {} fps", ctx.config.resolution, active_fps), false)
                }
            };

            let (net_badge_label, net_badge_tone, primary_addr) =
                if let Some(ref pub_ep) = live.public_endpoint {
                    if live.upnp_active {
                        ("UPnP".to_owned(), BadgeTone::Emerald, pub_ep.clone())
                    } else {
                        ("Pubblico".to_owned(), BadgeTone::Cyan, pub_ep.clone())
                    }
                } else if let Some(ref ts) = live.tailscale_ip {
                    ("Tailscale".to_owned(), BadgeTone::Indigo, ts.clone())
                } else {
                    (
                        "LAN".to_owned(),
                        BadgeTone::Muted,
                        format!("{}:{}", live.lan_ip, live.port),
                    )
                };

            let secondary_ep = if let Some(ref ts) = live.tailscale_ip {
                if live.public_endpoint.is_some() {
                    format!("Tailscale: {ts}")
                } else {
                    format!("LAN: {}:{}", live.lan_ip, live.port)
                }
            } else {
                format!("LAN: {}:{}", live.lan_ip, live.port)
            };

            let (signaling_badge, signaling_tone) = if live.signaling_status.starts_with("Online") {
                ("● Signaling P2P".to_owned(), BadgeTone::Emerald)
            } else if live.signaling_server.is_some() {
                ("Signaling...".to_owned(), BadgeTone::Amber)
            } else if live.upnp_active {
                ("● UPnP Diretto".to_owned(), BadgeTone::Emerald)
            } else {
                ("LAN · UPnP · TS".to_owned(), BadgeTone::Muted)
            };

            let cards = build_device_cards_vm(
                &st.combo_items,
                &st.tailscale_peers,
                st.selected_card_idx,
                live.signaling_server.as_deref(),
            );
            let online_cnt = cards.iter().filter(|c| c.online).count();
            let total_cnt = cards.len();
            let devices_subtitle = if total_cnt == 0 {
                "Aggiungi un amico o usa Connessione Rapida".to_owned()
            } else {
                format!("{total_cnt} dispositivi · {online_cnt} online")
            };

            let hero_identity_label = live
                .user_tag
                .clone()
                .or_else(|| st.settings.current_user_tag())
                .unwrap_or_else(|| live.velox_id.clone());

            DashboardRenderVm {
                version_tag: APP_VERSION_TAG.to_owned(),
                host_status_label,
                host_status_tone,
                host_status_clickable,
                host_right_meta,
                host_right_connected,
                velox_id: hero_identity_label,
                net_badge_label,
                net_badge_tone,
                primary_addr,
                secondary_ep,
                pairing_pin: live.pairing_code.clone(),
                access_key_weak: st.access_key_weak,
                host_feedback: st.host_feedback.clone(),
                host_feedback_is_err: st.host_feedback_is_err,
                update_label: format_update_pill_label(upd_busy, upd_ver.as_deref()),
                update_highlighted: upd_busy == UpdateBusy::Idle && upd_ver.is_some(),
                update_disabled: upd_busy != UpdateBusy::Idle,
                update_banner_label: upd_banner_label,
                update_banner_is_major: upd_banner_is_major,
                has_github_token: has_gh_token,
                exit_label: if ctx.config.companion_service_mode {
                    "Chiudi".to_owned()
                } else {
                    "Esci".to_owned()
                },
                devices_subtitle,
                signaling_badge,
                signaling_tone,
                cards,
                scroll_y: st.scroll_y,
                selected_quality: st.selected_quality,
                selected_codec: st.selected_codec,
                route_hint: st.selected_route_hint.clone(),
                client_feedback: client_fb,
                client_feedback_is_err: client_fb_err,
                focused_edit: st.focused_edit,
                hovered: st.hovered,
                pressed: st.pressed,
                show_settings_view: st.show_settings_view,
                settings_tab: st.settings_tab,
                settings: st.settings.clone(),
                settings_feedback: st.settings_feedback.clone(),
                settings_feedback_is_err: st.settings_feedback_is_err,
            }
        };

        let maybe_hits = if let Ok(mut d2d_opt) = ctx.d2d.try_borrow_mut() {
            if let Some(ref mut d2d) = *d2d_opt {
                d2d.paint_dashboard(hdc, client_rect, &vm)
            } else {
                let exit_rc = DipRect::new(186.0, 494.0, 120.0, 34.0);
                paint_gdi_fallback(
                    hdc,
                    client_rect,
                    &ctx.gdi,
                    "Velox: Direct2D non disponibile",
                    "[ Esci ]",
                    exit_rc,
                    ctx.dpi,
                );
                Some(vec![HitRegion {
                    rect: exit_rc,
                    hit: DashboardHit::ExitApp,
                }])
            }
        } else {
            None
        };
        if let Some(new_hits) = maybe_hits {
            if let Ok(mut h) = ctx.hits.try_borrow_mut() {
                *h = new_hits;
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }

    unsafe fn select_card_by_index(hwnd: HWND, ctx: &DashboardContext, idx: usize) -> bool {
        let (selected_item, prev_friend_id, fallback_sig) = {
            let st = ctx.state.borrow();
            (
                st.combo_items.get(idx).cloned(),
                st.selected_friend_id.clone(),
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
                let route_hint = summarize_friend_routes(&entry, fallback_sig.as_deref());
                {
                    let mut st = ctx.state.borrow_mut();
                    st.suppress_target_change = true;
                    st.selected_card_idx = Some(idx);
                    st.selected_friend_id = Some(entry.velox_id.clone());
                    st.selected_route_hint = route_hint;
                }
                set_window_text(ctx.edit_target, &primary_disp);
                set_window_text(ctx.edit_pin, &entry.friend_secret);
                ctx.state.borrow_mut().suppress_target_change = false;
                set_client_feedback(
                    ctx,
                    format!("Pronto: {} ({})", entry.name, entry.velox_id),
                    false,
                );
                let _ = InvalidateRect(hwnd, None, false);
                true
            }
            Some(ComboEntry::LocalInvite { entry, .. }) => {
                restore_pin_if_matches_friend(ctx, prev_friend_id.as_deref());
                {
                    let mut st = ctx.state.borrow_mut();
                    st.selected_card_idx = Some(idx);
                    st.selected_friend_id = Some(entry.velox_id.clone());
                    st.selected_route_hint =
                        "Chiave ospite per QUESTO PC · clicca × sulla card per revocare"
                            .to_owned();
                }
                set_client_feedback(
                    ctx,
                    format!("Ospite '{}': clicca × sulla card per revocare.", entry.name),
                    false,
                );
                let _ = InvalidateRect(hwnd, None, false);
                false
            }
            Some(ComboEntry::TailscalePeer(peer)) => {
                restore_pin_if_matches_friend(ctx, prev_friend_id.as_deref());
                {
                    let mut st = ctx.state.borrow_mut();
                    st.suppress_target_change = true;
                    st.selected_card_idx = Some(idx);
                    st.selected_friend_id = None;
                    st.selected_route_hint = "Percorso: Tailscale diretto".to_owned();
                }
                set_window_text(ctx.edit_target, &peer.ip);
                ctx.state.borrow_mut().suppress_target_change = false;
                set_client_feedback(ctx, format!("Pronto: {}", peer.ip), false);
                let _ = InvalidateRect(hwnd, None, false);
                true
            }
            None => false,
        }
    }

    unsafe fn set_settings_view_visible(hwnd: HWND, ctx: &DashboardContext, visible: bool) {
        if visible {
            let fresh_settings = load_effective_settings(
                &ctx.config.config_dir,
                user_fallback_settings_path(&ctx.config.config_dir).as_deref(),
            );
            let _ = ShowWindow(ctx.edit_target, SW_HIDE);
            let _ = ShowWindow(ctx.edit_pin, SW_HIDE);
            let need_blur = {
                let mut st = ctx.state.borrow_mut();
                st.settings = fresh_settings;
                st.show_settings_view = true;
                st.hovered = None;
                st.pressed = None;
                if st.focused_edit == 2 || st.focused_edit == 3 {
                    st.focused_edit = 0;
                    true
                } else {
                    false
                }
            };
            if need_blur {
                let _ = SetFocus(hwnd);
            }
        } else {
            let _ = ShowWindow(ctx.edit_target, SW_SHOW);
            let _ = ShowWindow(ctx.edit_pin, SW_SHOW);
            let mut st = ctx.state.borrow_mut();
            st.show_settings_view = false;
            st.hovered = None;
            st.pressed = None;
        }
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn apply_and_save_setting<F>(
        hwnd: HWND,
        ctx: &DashboardContext,
        is_host_change: bool,
        mutate: F,
    ) where
        F: FnOnce(&mut VeloxSettings),
    {
        let mut candidate = ctx.state.borrow().settings.clone();
        mutate(&mut candidate);
        candidate.sanitize();

        let fallback = user_fallback_settings_path(&ctx.config.config_dir);
        let save_res = save_settings_with_fallback(
            &ctx.config.config_dir,
            fallback.as_deref(),
            &candidate,
            is_host_change,
        );
        {
            let mut st = ctx.state.borrow_mut();
            match save_res {
                Ok(msg) => {
                    st.settings = candidate;
                    st.last_settings_stamp =
                        file_mtime_stamp(&ctx.config.config_dir.join(SETTINGS_FILENAME));
                    st.settings_feedback = msg;
                    st.settings_feedback_is_err = false;
                }
                Err(msg) => {
                    st.settings_feedback = msg;
                    st.settings_feedback_is_err = true;
                }
            }
        }
        let _ = InvalidateRect(hwnd, None, false);
    }

    fn is_ipv4_tailscale_cgnat(raw: &str) -> bool {
        raw.trim()
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|v4| {
                let o = v4.octets();
                o[0] == 100 && (o[1] & 0xC0) == 0x40
            })
    }

    fn is_ipv4_same_slash24(a: &str, b: &str) -> bool {
        match (
            a.trim().parse::<std::net::Ipv4Addr>(),
            b.trim().parse::<std::net::Ipv4Addr>(),
        ) {
            (Ok(va), Ok(vb)) => {
                let oa = va.octets();
                let ob = vb.octets();
                va.is_private() && vb.is_private() && oa[0] == ob[0] && oa[1] == ob[1] && oa[2] == ob[2]
            }
            _ => false,
        }
    }

    struct AtomicBoolResetGuard(Arc<AtomicBool>);
    impl Drop for AtomicBoolResetGuard {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }

    unsafe fn spawn_background_friend_request(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_tag: String,
    ) {
        if ctx
            .friend_req_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            set_client_feedback(
                ctx,
                "Una richiesta di amicizia è già in corso, attendi qualche secondo.".to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }

        sync_live_status_from_sources(ctx);
        let (live, own_tag, known_ts_ips) = {
            let st = ctx.state.borrow();
            let own_tag = st
                .live
                .user_tag
                .clone()
                .or_else(|| st.settings.current_user_tag());
            let ts_ips: Vec<String> = st
                .tailscale_peers
                .iter()
                .map(|p| p.ip.clone())
                .collect();
            (st.live.clone(), own_tag, ts_ips)
        };

        let Some(own_tag) = own_tag else {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_client_feedback(
                ctx,
                "Username Velox non pronto: clicca 'Modifica' per impostarlo.".to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        };
        if live.cert_sha256.trim().is_empty() || live.velox_id.trim().is_empty() {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_client_feedback(
                ctx,
                "Identità host non ancora pronta: attendi 2 secondi e riprova.".to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }
        let Ok(proposed_secret) = generate_friend_secret() else {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_client_feedback(
                ctx,
                "Errore generazione credenziali di sicurezza.".to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        };

        let my_sec_code = derive_security_check_code(&live.cert_sha256);
        set_client_feedback(
            ctx,
            format!(
                "In attesa di accettazione da {target_tag}... (Codice sicurezza: {my_sec_code})"
            ),
            false,
        );
        let _ = InvalidateRect(hwnd, None, false);

        let host_name = ctx.config.host_name.clone();
        let config_dir = ctx.config.config_dir.clone();
        let friends_store = Arc::clone(&ctx.config.friends_store);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let in_flight = Arc::clone(&ctx.friend_req_in_flight);
        let result_slot = Arc::clone(&ctx.friend_req_result);

        let connected_client_ip = if ctx.config.companion_service_mode {
            live.active_client.as_ref().map(|c| c.client_ip.clone())
        } else {
            ctx.connected_session
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|c| c.client_ip.clone()))
        };

        let spawn_res = std::thread::Builder::new()
            .name("velox-friend-req".to_owned())
            .spawn(move || {
                let _reset_guard = AtomicBoolResetGuard(in_flight);

                let mut ts_ips = known_ts_ips;
                if let Some(ref client_ip) = connected_client_ip {
                    let clean = client_ip.trim();
                    let is_local_or_ts = clean.parse::<std::net::IpAddr>().is_ok_and(|ip| {
                        velox_core::transport::is_trusted_local_or_tailscale_ip(ip)
                    });
                    if is_local_or_ts && !ts_ips.iter().any(|ip| ip == clean) {
                        ts_ips.push(clean.to_owned());
                    }
                }
                for fresh in super::discover_tailscale_status_peers(live.tailscale_ip.as_deref()) {
                    if !ts_ips.iter().any(|ip| ip == &fresh.ip) {
                        ts_ips.push(fresh.ip);
                    }
                }

                let outgoing_req = OutgoingFriendRequest {
                    from_tag: own_tag,
                    from_velox_id: live.velox_id.clone(),
                    from_name: host_name,
                    from_os: "windows".to_owned(),
                    from_port: live.port,
                    from_lan_ip: (!live.lan_ip.trim().is_empty()).then(|| live.lan_ip.clone()),
                    from_tailscale_ip: live.tailscale_ip.clone(),
                    from_cert_sha256: live.cert_sha256.clone(),
                    proposed_secret: proposed_secret.clone(),
                };

                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        if let Ok(mut slot) = result_slot.lock() {
                            *slot = Some(FriendRequestUiResult {
                                message: format!("Errore runtime rete: {err}"),
                                is_err: true,
                                added_velox_id: None,
                            });
                        }
                        let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_FRIEND_REQ_DONE);
                        return;
                    }
                };

                let mut resolved_port = velox_core::DEFAULT_PORT;
                let mut resolved_lan_ip: Option<String> = None;
                let mut resolved_ts_ip: Option<String> = None;
                let mut resolved_public_ep: Option<String> = None;
                let mut found_anywhere = false;
                let mut final_reply = None;

                // 1) Local LAN broadcast + Tailscale peer probe (`VLXDISC1` UDP 47986)
                if let Some(peer) =
                    crate::discovery::resolve_peer_by_user_tag_lan_ts(&target_tag, &ts_ips)
                {
                    found_anywhere = true;
                    resolved_port = peer.port;
                    if is_ipv4_tailscale_cgnat(&peer.ip) {
                        resolved_ts_ip = Some(peer.ip.clone());
                    }
                    if let Some(ref lan) = peer.lan_ip {
                        resolved_lan_ip = Some(lan.clone());
                    } else if !is_ipv4_tailscale_cgnat(&peer.ip) {
                        resolved_lan_ip = Some(peer.ip.clone());
                    }

                    let mut candidates: Vec<std::net::SocketAddr> = Vec::with_capacity(2);
                    let peer_ip_is_ts = is_ipv4_tailscale_cgnat(&peer.ip);
                    let skip_unreachable_ts =
                        live.tailscale_ip.is_none() && peer_ip_is_ts && peer.lan_ip.is_some();
                    let prefer_lan = peer.lan_ip.as_deref().is_some_and(|lan| {
                        is_ipv4_same_slash24(&live.lan_ip, lan)
                            || (live.tailscale_ip.is_none() && peer_ip_is_ts)
                    });

                    let add_cand = |cands: &mut Vec<std::net::SocketAddr>, raw_ip: &str| {
                        if let Ok(ip) = raw_ip.trim().parse::<std::net::IpAddr>() {
                            let addr = std::net::SocketAddr::new(ip, peer.port);
                            if !cands.contains(&addr) {
                                cands.push(addr);
                            }
                        }
                    };
                    if prefer_lan {
                        if let Some(ref lan) = peer.lan_ip {
                            add_cand(&mut candidates, lan);
                        }
                        if !skip_unreachable_ts {
                            add_cand(&mut candidates, &peer.ip);
                        }
                    } else {
                        if !skip_unreachable_ts {
                            add_cand(&mut candidates, &peer.ip);
                        }
                        if let Some(ref lan) = peer.lan_ip {
                            add_cand(&mut candidates, lan);
                        }
                    }

                    for addr in candidates {
                        match rt.block_on(QuicClientSession::send_friend_request(
                            addr,
                            None,
                            outgoing_req.clone(),
                        )) {
                            Ok(reply) => {
                                final_reply = Some(reply);
                                break;
                            }
                            Err(err) => {
                                tracing::debug!(
                                    target = %target_tag,
                                    addr = %addr,
                                    error = %err,
                                    "LAN/TS friend request candidate failed"
                                );
                            }
                        }
                    }
                }

                // 2) Signaling P2P hole-punch fallback (`LookupByTag` + `send_friend_request_with_socket`)
                if final_reply.is_none() {
                    if let Some(ref sig_str) = live.signaling_server {
                        let sig_outcome = rt.block_on(async {
                            let sig_addr = tokio::net::lookup_host(sig_str.as_str())
                                .await
                                .ok()?
                                .next()?;
                            let bind_addr = if sig_addr.is_ipv6() {
                                std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, 0))
                            } else {
                                std::net::SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, 0))
                            };
                            let sock = tokio::net::UdpSocket::bind(bind_addr).await.ok()?;
                            let auth_token = generate_auth_token().ok()?;
                            let requester_id = format!(
                                "velox-req-{:02x}{:02x}{:02x}{:02x}",
                                auth_token[0], auth_token[1], auth_token[2], auth_token[3]
                            );
                            let bound_port = sock
                                .local_addr()
                                .ok()
                                .map(|a| a.port())
                                .filter(|&p| p != 0)
                                .unwrap_or_else(|| live.port.max(1));
                            let local_hint = live
                                .lan_ip
                                .trim()
                                .parse::<std::net::IpAddr>()
                                .ok()
                                .filter(|ip| ip.is_ipv6() == sig_addr.is_ipv6() && !ip.is_unspecified())
                                .map(|ip| std::net::SocketAddr::new(ip, bound_port))
                                .unwrap_or_else(|| {
                                    if sig_addr.is_ipv6() {
                                        std::net::SocketAddr::from((
                                            std::net::Ipv6Addr::LOCALHOST,
                                            bound_port,
                                        ))
                                    } else {
                                        std::net::SocketAddr::from((
                                            std::net::Ipv4Addr::LOCALHOST,
                                            bound_port,
                                        ))
                                    }
                                });
                            register_peer(
                                &sock,
                                sig_addr,
                                &requester_id,
                                local_hint,
                                auth_token,
                                Duration::from_secs(3),
                            )
                            .await
                            .ok()?;
                            let (found, candidates) = punch_and_lookup_by_tag_on_socket(
                                &sock,
                                sig_addr,
                                &requester_id,
                                auth_token,
                                &target_tag,
                                Duration::from_secs(4),
                            )
                            .await
                            .ok()?;
                            let std_sock = sock.into_std().ok()?;
                            Some((found, candidates, std_sock))
                        });

                        if let Some((found, candidates, std_sock)) = sig_outcome {
                            found_anywhere = true;
                            resolved_port = found.local_addr.port().max(1);
                            if !found.public_addr.ip().is_unspecified()
                                && !found.public_addr.ip().is_loopback()
                            {
                                resolved_public_ep = Some(found.public_addr.to_string());
                            }
                            if !found.local_addr.ip().is_unspecified()
                                && !found.local_addr.ip().is_loopback()
                            {
                                let ip_s = found.local_addr.ip().to_string();
                                if is_ipv4_tailscale_cgnat(&ip_s) {
                                    resolved_ts_ip = Some(ip_s);
                                } else {
                                    resolved_lan_ip = Some(ip_s);
                                }
                            }

                            if let Some(&first_addr) = candidates.first() {
                                match rt.block_on(QuicClientSession::send_friend_request_with_socket(
                                    std_sock,
                                    first_addr,
                                    None,
                                    outgoing_req.clone(),
                                )) {
                                    Ok(reply) => final_reply = Some(reply),
                                    Err(err) => {
                                        tracing::debug!(
                                            target = %target_tag,
                                            addr = %first_addr,
                                            error = %err,
                                            "WAN punched friend request failed; trying secondary candidate"
                                        );
                                        if let Some(&second_addr) = candidates.get(1) {
                                            if let Ok(reply) = rt.block_on(
                                                QuicClientSession::send_friend_request(
                                                    second_addr,
                                                    None,
                                                    outgoing_req.clone(),
                                                ),
                                            ) {
                                                final_reply = Some(reply);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // 3) Persist mutual credentials ONLY when the remote host accepted!
                let ui_res = match final_reply {
                    Some(reply) if reply.accepted => {
                        let granted_secret = reply
                            .granted_secret
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                        if let Some(granted_secret) = granted_secret {
                            let remote_access = reply.access.unwrap_or(FriendAccess::AskApproval);
                            let inv_suffix: String = reply
                                .host_velox_id
                                .trim()
                                .strip_prefix("VLX-")
                                .unwrap_or(reply.host_velox_id.trim())
                                .chars()
                                .take(60)
                                .collect();
                            let remote_friend = FriendEntry {
                                velox_id: reply.host_velox_id.clone(),
                                user_tag: Some(reply.host_tag.clone()),
                                name: reply.host_name.clone(),
                                cert_sha256: reply.host_cert_sha256.clone(),
                                friend_secret: granted_secret,
                                access: remote_access,
                                os: reply.host_os.clone(),
                                port: resolved_port,
                                lan_ip: resolved_lan_ip.clone(),
                                public_endpoint: resolved_public_ep,
                                tailscale_ip: resolved_ts_ip.clone(),
                                signaling_server: live.signaling_server.clone(),
                            };
                            // Security invariant [B3]: NEVER propagate the remote host's `reply.access`
                            // into OUR inbound `local_invite`. Always require local approval (`AskApproval`)
                            // so accepting our request can never silently grant `Unattended` control over our PC.
                            let local_invite = FriendEntry {
                                velox_id: format!("INV-{inv_suffix}"),
                                user_tag: Some(reply.host_tag.clone()),
                                name: reply.host_name.clone(),
                                cert_sha256: reply.host_cert_sha256.clone(),
                                friend_secret: proposed_secret,
                                access: FriendAccess::AskApproval,
                                os: "invite".to_owned(),
                                port: resolved_port,
                                lan_ip: resolved_lan_ip,
                                public_endpoint: None,
                                tailscale_ip: resolved_ts_ip,
                                signaling_server: None,
                            };

                            let friends_path = config_dir.join(FRIENDS_FILENAME);
                            let save_res = with_locked_friends_store(&friends_store, |store| {
                                upsert_pair_and_save_friends(
                                    store,
                                    local_invite,
                                    remote_friend,
                                    &friends_path,
                                )
                            });
                            match save_res {
                                Ok(()) => FriendRequestUiResult {
                                    message: format!("✓ {} aggiunto agli amici!", reply.host_tag),
                                    is_err: false,
                                    added_velox_id: Some(reply.host_velox_id),
                                },
                                Err(err) => FriendRequestUiResult {
                                    message: format!("Accettato ma errore salvataggio: {err}"),
                                    is_err: true,
                                    added_velox_id: None,
                                },
                            }
                        } else {
                            FriendRequestUiResult {
                                message: format!(
                                    "Risposta incompleta da {target_tag} (segreto mancante)."
                                ),
                                is_err: true,
                                added_velox_id: None,
                            }
                        }
                    }
                    Some(reply) => {
                        let reason = reply.reason.as_deref().unwrap_or("").trim();
                        let message = if reason.contains("Troppe richieste")
                            || reason.contains("Altra richiesta")
                        {
                            reason.to_owned()
                        } else if !reason.is_empty() && reason != "Richiesta rifiutata dall'utente"
                        {
                            format!("Richiesta rifiutata da {target_tag}: {reason}")
                        } else {
                            format!("Richiesta rifiutata da {target_tag}.")
                        };
                        FriendRequestUiResult {
                            message,
                            is_err: true,
                            added_velox_id: None,
                        }
                    }
                    None if found_anywhere => FriendRequestUiResult {
                        message: format!(
                            "Impossibile raggiungere {target_tag} (controlla Firewall o attendi che Velox sia pronto)."
                        ),
                        is_err: true,
                        added_velox_id: None,
                    },
                    None => FriendRequestUiResult {
                        message: format!(
                            "{target_tag} non trovato (verifica che Velox sia aperto su entrambi i dispositivi)."
                        ),
                        is_err: true,
                        added_velox_id: None,
                    },
                };

                if let Ok(mut slot) = result_slot.lock() {
                    *slot = Some(ui_res);
                }
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_FRIEND_REQ_DONE);
            });

        if spawn_res.is_err() {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_client_feedback(
                ctx,
                "Impossibile avviare l'invio della richiesta di amicizia.".to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    unsafe fn handle_dashboard_hit(hwnd: HWND, ctx: &DashboardContext, hit: DashboardHit) {
        match hit {
            DashboardHit::InstallOrElevateService => {
                use std::sync::atomic::AtomicU64;
                use std::time::{SystemTime, UNIX_EPOCH};
                static LAST_ELEVATE_MS: AtomicU64 = AtomicU64::new(0);

                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let prev_ms = LAST_ELEVATE_MS.load(Ordering::Relaxed);
                if now_ms.saturating_sub(prev_ms) < 800 {
                    return;
                }
                let Some(_guard) = ModalOpenGuard::try_enter(&ctx.modal_open) else {
                    return;
                };
                LAST_ELEVATE_MS.store(now_ms, Ordering::Relaxed);

                let raw_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
                let safe_args = crate::service::filter_safe_service_args(&raw_args);
                match crate::service::launch_install_service_elevated(
                    hwnd.0 as isize,
                    &safe_args,
                ) {
                    Ok(()) => {
                        {
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback =
                                "Installazione servizio SYSTEM+UAC in corso...".to_owned();
                            st.host_feedback_is_err = false;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                        ctx.hwnd_slot.store(0, Ordering::SeqCst);
                        ctx.config.shutdown.store(true, Ordering::SeqCst);
                        let _ = DestroyWindow(hwnd);
                    }
                    Err(err) => {
                        let done_ms = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(now_ms);
                        LAST_ELEVATE_MS.store(done_ms, Ordering::Relaxed);
                        {
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = err;
                            st.host_feedback_is_err = true;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            DashboardHit::CopyVeloxId => {
                sync_live_status_from_sources(ctx);
                let (tag_opt, fallback_id) = {
                    let st = ctx.state.borrow();
                    let tag = st
                        .live
                        .user_tag
                        .clone()
                        .or_else(|| st.settings.current_user_tag());
                    (tag, st.live.velox_id.clone())
                };
                let (to_copy, ok_msg) = match tag_opt {
                    Some(tag) => (
                        tag.clone(),
                        format!("Tag {tag} copiato! Condividilo con gli amici."),
                    ),
                    None => (fallback_id.clone(), format!("Velox ID {fallback_id} copiato!")),
                };
                let ok = write_clipboard_text(&to_copy);
                {
                    let mut st = ctx.state.borrow_mut();
                    st.host_feedback = if ok {
                        ok_msg
                    } else {
                        "Errore copia negli appunti.".to_owned()
                    };
                    st.host_feedback_is_err = !ok;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::EditUsername => {
                let Some(_modal_guard) = ModalOpenGuard::try_enter(&ctx.modal_open) else {
                    return;
                };
                sync_live_status_from_sources(ctx);
                let (current_tag, current_name, cert_sha256) = {
                    let st = ctx.state.borrow();
                    let tag = st
                        .live
                        .user_tag
                        .clone()
                        .or_else(|| st.settings.current_user_tag());
                    let name = st
                        .settings
                        .user_name
                        .clone()
                        .or_else(|| {
                            tag.as_deref()
                                .and_then(parse_user_tag)
                                .map(|(u, _)| u)
                        })
                        .unwrap_or_else(crate::default_windows_username);
                    (tag, name, st.live.cert_sha256.clone())
                };

                if let Some(ModalOutcome::UsernameUpdated(new_username)) =
                    run_modal_dialog(ModalDialogParams {
                        parent: hwnd,
                        hinstance: ctx.hinstance,
                        dpi: ctx.dpi,
                        gdi: &ctx.gdi,
                        kind: ModalKind::EditUsername,
                        default_primary: &current_name,
                        default_signaling: "",
                        own_tag: current_tag,
                        on_signaling_saved: None,
                    })
                {
                    let avoid_tags: Vec<String> = ctx
                        .config
                        .friends_store
                        .read()
                        .ok()
                        .map(|s| s.entries.iter().filter_map(|e| e.user_tag.clone()).collect())
                        .unwrap_or_default();
                    let effective_cert = if cert_sha256.trim().is_empty() {
                        velox_core::security::sha256_hex(ctx.config.host_name.as_bytes())
                    } else {
                        cert_sha256
                    };

                    let mut candidate = ctx.state.borrow().settings.clone();
                    match candidate.set_username(&new_username, &effective_cert, &avoid_tags) {
                        Ok(new_tag) => {
                            let fallback = user_fallback_settings_path(&ctx.config.config_dir);
                            match save_settings_with_fallback(
                                &ctx.config.config_dir,
                                fallback.as_deref(),
                                &candidate,
                                true,
                            ) {
                                Ok(_) => {
                                    if let Ok(mut slot) = ctx.config.active_user_tag.write() {
                                        *slot = Some(new_tag.clone());
                                    }
                                    let mut st = ctx.state.borrow_mut();
                                    st.settings = candidate;
                                    st.last_settings_stamp = file_mtime_stamp(
                                        &ctx.config.config_dir.join(SETTINGS_FILENAME),
                                    );
                                    st.live.user_tag = Some(new_tag.clone());
                                    st.edited_tag_guard = Some((
                                        new_tag.clone(),
                                        std::time::Instant::now() + Duration::from_secs(3),
                                    ));
                                    st.host_feedback =
                                        format!("Username aggiornato: {new_tag}!");
                                    st.host_feedback_is_err = false;
                                }
                                Err(err) => {
                                    let mut st = ctx.state.borrow_mut();
                                    st.host_feedback = err;
                                    st.host_feedback_is_err = true;
                                }
                            }
                        }
                        Err(err) => {
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = format!("Username non valido: {err}");
                            st.host_feedback_is_err = true;
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::CopyPin => {
                sync_live_status_from_sources(ctx);
                let pin = ctx.state.borrow().live.pairing_code.clone();
                let ok = write_clipboard_text(&pin);
                {
                    let mut st = ctx.state.borrow_mut();
                    st.host_feedback = if ok {
                        format!("PIN {pin} copiato negli appunti!")
                    } else {
                        "Errore copia negli appunti.".to_owned()
                    };
                    st.host_feedback_is_err = !ok;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::CopyPrimaryLink => {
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
                        "Link rapido copiato negli appunti!".to_owned()
                    } else {
                        "Errore copia negli appunti.".to_owned()
                    };
                    st.host_feedback_is_err = !ok;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::InviteFriend => {
                let Some(_modal_guard) = ModalOpenGuard::try_enter(&ctx.modal_open) else {
                    return;
                };
                sync_live_status_from_sources(ctx);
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
                    hinstance: ctx.hinstance,
                    dpi: ctx.dpi,
                    gdi: &ctx.gdi,
                    kind: ModalKind::InviteFriend,
                    default_primary: &default_name,
                    default_signaling: "",
                    own_tag: live.user_tag.clone(),
                    on_signaling_saved: None,
                }) {
                    let params = InviteBuildParams {
                        host_name: &ctx.config.host_name,
                        velox_id: &live.velox_id,
                        user_tag: live.user_tag.as_deref(),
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
                    let result = with_locked_friends_store(&ctx.config.friends_store, |store| {
                        create_and_store_friend_invite(&params, store, &friends_path)
                    });
                    match result {
                        Ok((uri, guest)) => {
                            let copied = write_clipboard_text(&uri);
                            rebuild_combo_from_store(ctx, None);
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = if copied {
                                format!("Invito per '{}' copiato! Invialo all'amico.", guest.name)
                            } else {
                                format!("Invito per '{}' salvato (errore copia).", guest.name)
                            };
                            st.host_feedback_is_err = !copied;
                        }
                        Err(err) => {
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = if err.starts_with("Servizio protetto:") {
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
            DashboardHit::AddFriend => {
                let Some(_modal_guard) = ModalOpenGuard::try_enter(&ctx.modal_open) else {
                    return;
                };
                sync_live_status_from_sources(ctx);
                let (current_sig, own_tag) = {
                    let st = ctx.state.borrow();
                    (
                        st.live.signaling_server.clone().unwrap_or_default(),
                        st.live
                            .user_tag
                            .clone()
                            .or_else(|| st.settings.current_user_tag()),
                    )
                };
                let clipboard_prefill = read_clipboard_text()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| {
                        starts_with_ignore_ascii_case(s, "velox://friend?")
                            || parse_user_tag(s).is_some_and(|(u, c)| {
                                let cand = format_user_tag(&u, &c);
                                !own_tag
                                    .as_deref()
                                    .is_some_and(|mine| mine.eq_ignore_ascii_case(&cand))
                            })
                    })
                    .unwrap_or_default();

                let outcome = run_modal_dialog(ModalDialogParams {
                    parent: hwnd,
                    hinstance: ctx.hinstance,
                    dpi: ctx.dpi,
                    gdi: &ctx.gdi,
                    kind: ModalKind::AddFriend,
                    default_primary: &clipboard_prefill,
                    default_signaling: &current_sig,
                    own_tag,
                    on_signaling_saved: ctx.config.on_signaling_saved.as_ref(),
                });
                match outcome {
                    Some(ModalOutcome::SendFriendRequest(target_tag)) => {
                        spawn_background_friend_request(hwnd, ctx, target_tag);
                    }
                    Some(ModalOutcome::FriendAdded(boxed_entry)) => {
                        let entry = *boxed_entry;
                        sync_live_status_from_sources(ctx);
                        let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
                        let save_res =
                            with_locked_friends_store(&ctx.config.friends_store, |store| {
                                upsert_and_save_friend(store, entry.clone(), &friends_path)
                            });
                        match save_res {
                            Ok(()) => {
                                rebuild_combo_from_store(ctx, Some(&entry.velox_id));
                                let fallback_sig = ctx.state.borrow().live.signaling_server.clone();
                                let primary_disp = ordered_connect_candidates(&entry)
                                    .into_iter()
                                    .next()
                                    .map(|(_, ep)| ep)
                                    .unwrap_or_else(|| entry.velox_id.clone());
                                let hint =
                                    summarize_friend_routes(&entry, fallback_sig.as_deref());
                                {
                                    let mut st = ctx.state.borrow_mut();
                                    st.suppress_target_change = true;
                                    st.selected_friend_id = Some(entry.velox_id.clone());
                                    st.selected_route_hint = hint;
                                }
                                set_window_text(ctx.edit_target, &primary_disp);
                                set_window_text(ctx.edit_pin, &entry.friend_secret);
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
                        {
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = match saved {
                                Some(s) => format!("Server Signaling attivo: {s}"),
                                None => "Server Signaling disattivato.".to_owned(),
                            };
                            st.host_feedback_is_err = false;
                        }
                        spawn_background_peer_refresh(hwnd, ctx, false);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    _ => {}
                }
            }
            DashboardHit::GenerateStrongAccessKey => {
                match velox_core::friends::generate_friend_secret() {
                    Ok(strong_key) => {
                        set_window_text(ctx.edit_access_key, &strong_key);
                        let copied = write_clipboard_text(&strong_key);
                        if let Some(ref cb) = ctx.config.on_access_key_saved {
                            match cb(Some(strong_key.clone())) {
                                Ok(true) => {
                                    let mut st = ctx.state.borrow_mut();
                                    st.access_key_weak = false;
                                    st.host_feedback = if copied {
                                        "Chiave forte 80-bit salvata e copiata!".to_owned()
                                    } else {
                                        "Chiave forte 80-bit salvata!".to_owned()
                                    };
                                    st.host_feedback_is_err = false;
                                }
                                Ok(false) => {
                                    let mut st = ctx.state.borrow_mut();
                                    st.access_key_weak = false;
                                    st.host_feedback = "Chiave rimossa (solo PIN).".to_owned();
                                    st.host_feedback_is_err = false;
                                }
                                Err(err) => {
                                    let mut st = ctx.state.borrow_mut();
                                    st.host_feedback = if err.starts_with("Servizio protetto:") {
                                        err
                                    } else {
                                        format!("Errore: {err}")
                                    };
                                    st.host_feedback_is_err = true;
                                }
                            }
                        } else {
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = if copied {
                                "Chiave forte 80-bit generata e copiata (premi Salva).".to_owned()
                            } else {
                                "Chiave forte 80-bit generata (premi Salva).".to_owned()
                            };
                            st.host_feedback_is_err = false;
                        }
                    }
                    Err(err) => {
                        let mut st = ctx.state.borrow_mut();
                        st.host_feedback = format!("Errore generazione chiave: {err}");
                        st.host_feedback_is_err = true;
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SaveAccessKey => {
                let raw_key = read_window_text(ctx.edit_access_key);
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
                            if read_window_text(ctx.edit_pin).trim().is_empty() {
                                set_window_text(ctx.edit_pin, &trimmed);
                            }
                            let is_weak = trimmed.len() < 8;
                            let mut st = ctx.state.borrow_mut();
                            st.access_key_weak = is_weak;
                            st.host_feedback = if is_weak {
                                "Salvata (corta: usa Gen per 80-bit). Solo LAN/Tailscale."
                                    .to_owned()
                            } else {
                                "Chiave salvata! Impostala uguale sui tuoi device.".to_owned()
                            };
                            st.host_feedback_is_err = is_weak;
                        }
                        Ok(false) => {
                            let mut st = ctx.state.borrow_mut();
                            st.access_key_weak = false;
                            st.host_feedback = "Chiave rimossa (solo PIN).".to_owned();
                            st.host_feedback_is_err = false;
                        }
                        Err(err) => {
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = if err.starts_with("Servizio protetto:") {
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
            DashboardHit::CheckOrApplyUpdate => {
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
                        spawn_background_update_check(hwnd, ctx, true, Duration::ZERO);
                    }
                    UpdateClickAction::AttachToRunningCheck => {
                        {
                            let mut st = ctx.state.borrow_mut();
                            st.host_feedback = "Controllo aggiornamenti...".to_owned();
                            st.host_feedback_is_err = false;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    UpdateClickAction::Ignore => {}
                }
            }
            DashboardHit::KickActiveClient => {
                if let Some(ref cb) = ctx.config.on_disconnect_client {
                    cb(crate::session_badge::BadgeKickMode::KickNow);
                }
                {
                    let mut st = ctx.state.borrow_mut();
                    st.host_feedback = "Ospite espulso.".to_owned();
                    st.host_feedback_is_err = false;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::HideToTray => {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            DashboardHit::ExitApp => {
                tracing::info!("Exit requested from Velox Desktop UI / tray");
                ctx.hwnd_slot.store(0, Ordering::SeqCst);
                ctx.config.shutdown.store(true, Ordering::SeqCst);
                let _ = DestroyWindow(hwnd);
            }
            DashboardHit::RefreshPeers => {
                sync_live_status_from_sources(ctx);
                spawn_background_peer_refresh(hwnd, ctx, true);
            }
            DashboardHit::ToggleSettingsView => {
                let next_visible = !ctx.state.borrow().show_settings_view;
                set_settings_view_visible(hwnd, ctx, next_visible);
            }
            DashboardHit::SettingsTab(tab) => {
                {
                    let mut st = ctx.state.borrow_mut();
                    st.settings_tab = tab.min(1);
                    st.hovered = None;
                    st.pressed = None;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingHostFps(fps) => {
                apply_and_save_setting(hwnd, ctx, true, |s| s.host_fps = fps);
            }
            DashboardHit::SettingHostBitrate(kbps) => {
                apply_and_save_setting(hwnd, ctx, true, |s| s.host_max_bitrate_kbps = kbps);
            }
            DashboardHit::SettingHostResolution(mode) => {
                apply_and_save_setting(hwnd, ctx, true, |s| s.host_resolution_mode = mode);
            }
            DashboardHit::SettingHostAudio(enabled) => {
                apply_and_save_setting(hwnd, ctx, true, |s| s.host_audio_enabled = enabled);
            }
            DashboardHit::SettingHostAudioExclude(idx) => {
                apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.host_audio_exclude_process = match idx {
                        1 => Some("discord.exe".to_owned()),
                        2 => Some("ms-teams.exe".to_owned()),
                        _ => None,
                    };
                });
            }
            DashboardHit::SettingHostFec(enabled) => {
                apply_and_save_setting(hwnd, ctx, true, |s| s.host_fec_enabled = enabled);
            }
            DashboardHit::SettingAutoStartWindows(enabled) => {
                match crate::service::configure_windows_autostart(enabled) {
                    Ok(()) => {
                        apply_and_save_setting(hwnd, ctx, true, |s| s.auto_start_windows = enabled);
                        let mut st = ctx.state.borrow_mut();
                        st.settings_feedback = if enabled {
                            "Avvio automatico Windows (Admin, zero UAC) attivo!".to_owned()
                        } else {
                            "Avvio automatico con Windows disattivato.".to_owned()
                        };
                        st.settings_feedback_is_err = false;
                    }
                    Err(err) => {
                        let mut st = ctx.state.borrow_mut();
                        st.settings_feedback = format!("Avvio automatico non modificato: {err}");
                        st.settings_feedback_is_err = true;
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::ConfigureGitHubToken => {
                let clip_text = read_clipboard_text().unwrap_or_default();
                let trimmed = clip_text.trim();
                let looks_like_token = trimmed.len() >= 12
                    && trimmed.len() <= 256
                    && !trimmed.chars().any(char::is_whitespace)
                    && (trimmed.starts_with("ghp_")
                        || trimmed.starts_with("github_pat_")
                        || trimmed.starts_with("gho_"));

                if looks_like_token {
                    match crate::updater::save_github_token(&ctx.config.config_dir, Some(trimmed)) {
                        Ok(true) => {
                            {
                                let mut st = ctx.state.borrow_mut();
                                st.settings_feedback =
                                    "GitHub Token salvato! Controllo aggiornamenti...".to_owned();
                                st.settings_feedback_is_err = false;
                            }
                            spawn_background_update_check(hwnd, ctx, true, Duration::ZERO);
                        }
                        Ok(false) => {}
                        Err(err) => {
                            let mut st = ctx.state.borrow_mut();
                            st.settings_feedback = format!("Errore token: {err}");
                            st.settings_feedback_is_err = true;
                        }
                    }
                } else if crate::updater::has_github_token(&ctx.config.config_dir) {
                    match crate::updater::save_github_token(&ctx.config.config_dir, None) {
                        Ok(_) => {
                            let mut st = ctx.state.borrow_mut();
                            st.settings_feedback =
                                "GitHub Token rimosso. Copia un nuovo PAT per reinserirlo.".to_owned();
                            st.settings_feedback_is_err = false;
                        }
                        Err(err) => {
                            let mut st = ctx.state.borrow_mut();
                            st.settings_feedback = format!("Errore rimozione token: {err}");
                            st.settings_feedback_is_err = true;
                        }
                    }
                } else {
                    let mut st = ctx.state.borrow_mut();
                    st.settings_feedback =
                        "Copia prima un PAT GitHub (ghp_/github_pat_) negli appunti e riclicca qui."
                            .to_owned();
                    st.settings_feedback_is_err = true;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingStartMinimized(minimized) => {
                // `start_minimized` controls the user's own Dashboard GUI startup, so allow
                // saving it via the per-user fallback even in non-elevated Companion Mode.
                apply_and_save_setting(hwnd, ctx, false, |s| s.start_minimized = minimized);
            }
            DashboardHit::SettingCloseToTray(close_to_tray) => {
                // `close_to_tray` controls whether clicking `X` exits completely or hides to tray.
                apply_and_save_setting(hwnd, ctx, false, |s| s.close_to_tray = close_to_tray);
            }
            DashboardHit::SettingClientGraphicsEngine(engine) => {
                apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.client_graphics_engine = engine;
                });
                let mut st = ctx.state.borrow_mut();
                if !st.settings_feedback_is_err {
                    st.settings_feedback = match engine {
                        GraphicsEngine::DirectX12 => {
                            "Motore DirectX 12 attivo dalla prossima connessione!".to_owned()
                        }
                        GraphicsEngine::DirectX11 => {
                            "Motore DirectX 11 selezionato.".to_owned()
                        }
                    };
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::SettingClientWindowed(windowed) => {
                apply_and_save_setting(hwnd, ctx, false, |s| s.client_windowed_default = windowed);
            }
            DashboardHit::SettingClientVsync(vsync) => {
                apply_and_save_setting(hwnd, ctx, false, |s| s.client_vsync = vsync);
            }
            DashboardHit::SettingClientImmersive(immersive) => {
                apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.client_immersive_default = immersive;
                });
            }
            DashboardHit::SettingClientOverlay(show) => {
                apply_and_save_setting(hwnd, ctx, false, |s| s.client_show_overlay_button = show);
            }
            DashboardHit::SettingClientHud(show) => {
                apply_and_save_setting(hwnd, ctx, false, |s| s.client_show_stats_hud = show);
            }
            DashboardHit::SettingClientRelativeMouse(rel) => {
                apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.client_relative_mouse_default = rel;
                });
            }
            DashboardHit::SettingClientFec(enabled) => {
                apply_and_save_setting(hwnd, ctx, false, |s| s.client_fec_enabled = enabled);
            }
            DashboardHit::SettingsResetDefaults => {
                let is_host_tab = ctx.state.borrow().settings_tab == 0;
                let defaults = VeloxSettings::default();
                if is_host_tab {
                    let _ = crate::service::configure_windows_autostart(defaults.auto_start_windows);
                }
                apply_and_save_setting(hwnd, ctx, is_host_tab, |s| {
                    if is_host_tab {
                        overlay_host_settings(s, &defaults);
                    } else {
                        overlay_client_settings(s, &defaults);
                    }
                });
            }
            DashboardHit::CardSelect(idx) => {
                let _ = select_card_by_index(hwnd, ctx, idx);
            }
            DashboardHit::CardConnect(idx) => {
                if select_card_by_index(hwnd, ctx, idx) {
                    launch_client_from_ui(hwnd, ctx);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::CardRemove(idx) => {
                let target_friend = {
                    let st = ctx.state.borrow();
                    match st.combo_items.get(idx) {
                        Some(ComboEntry::RemoteFriend { entry, .. })
                        | Some(ComboEntry::LocalInvite { entry, .. }) => Some(entry.clone()),
                        _ => None,
                    }
                };
                if let Some(entry) = target_friend {
                    let removing_selected = ctx
                        .state
                        .borrow()
                        .selected_friend_id
                        .as_deref()
                        .is_some_and(|id| id.eq_ignore_ascii_case(&entry.velox_id));
                    let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
                    let removed =
                        with_locked_friends_store(&ctx.config.friends_store, |store| {
                            remove_and_save_friend(store, &entry.velox_id, &friends_path)
                        });
                    match removed {
                        Ok(true) => {
                            if removing_selected {
                                if read_window_text(ctx.edit_pin).trim()
                                    == entry.friend_secret.trim()
                                {
                                    let fallback = read_window_text(ctx.edit_access_key);
                                    set_window_text(ctx.edit_pin, fallback.trim());
                                }
                                let mut st = ctx.state.borrow_mut();
                                st.selected_friend_id = None;
                                st.selected_card_idx = None;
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
                            set_client_feedback(ctx, "Voce già rimossa.".to_owned(), false);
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
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::QualityProfile(idx) => {
                ctx.state.borrow_mut().selected_quality = idx.min(2);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::CodecSelect(idx) => {
                ctx.state.borrow_mut().selected_codec = idx.min(1);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::QuickConnect => {
                launch_client_from_ui(hwnd, ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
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
            WM_ERASEBKGND => LRESULT(1),
            WM_TRAY_ICON => {
                if !ptr.is_null() && (&*ptr).modal_open.get() {
                    return LRESULT(0);
                }
                let event = lparam.0 as u32;
                if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                    show_dashboard_window(hwnd);
                } else if (event == WM_RBUTTONUP || event == WM_CONTEXTMENU) && !ptr.is_null() {
                    show_context_menu(hwnd, &*ptr);
                }
                LRESULT(0)
            }
            WM_VELOX_SHOW_DASHBOARD => {
                if !ptr.is_null() && (&*ptr).modal_open.get() {
                    return LRESULT(0);
                }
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
                    let ctx = &*ptr;
                    if crate::service::poll_show_existing_ui_event() && !ctx.modal_open.get() {
                        show_dashboard_window(hwnd);
                    }
                    sync_live_status_from_sources(ctx);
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
            WM_VELOX_FRIEND_REQ_DONE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let maybe_res = ctx
                        .friend_req_result
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take());
                    if let Some(res) = maybe_res {
                        ctx.state.borrow_mut().last_friends_stamp =
                            file_mtime_stamp(&ctx.config.config_dir.join(FRIENDS_FILENAME));
                        rebuild_combo_from_store(ctx, res.added_velox_id.as_deref());
                        if res.added_velox_id.is_some() {
                            let sel_idx = ctx.state.borrow().selected_card_idx;
                            if let Some(idx) = sel_idx {
                                let _ = select_card_by_index(hwnd, ctx, idx);
                            }
                        }
                        set_client_feedback(ctx, res.message, res.is_err);
                        if res.added_velox_id.is_some() {
                            spawn_background_peer_refresh(hwnd, ctx, false);
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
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
            WM_CTLCOLOREDIT => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                    SetTextColor(hdc, COL_TEXT_PRIMARY);
                    SetBkColor(hdc, COL_INPUT_BG);
                    return LRESULT(ctx.gdi.brush_input.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_MOUSEMOVE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let (dx, dy) = lparam_to_dip(lparam, ctx.dpi);
                    let hit = hit_test(&ctx.hits.borrow(), dx, dy);
                    let (changed, need_track) = {
                        let mut st = ctx.state.borrow_mut();
                        let ch = st.hovered != hit;
                        st.hovered = hit;
                        let nt = !st.mouse_tracked;
                        if nt {
                            st.mouse_tracked = true;
                        }
                        (ch, nt)
                    };
                    if need_track {
                        request_mouse_leave_tracking(hwnd);
                    }
                    if changed {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let changed = {
                        let mut st = ctx.state.borrow_mut();
                        let ch = st.hovered.is_some() || st.pressed.is_some();
                        st.hovered = None;
                        st.pressed = None;
                        st.mouse_tracked = false;
                        ch
                    };
                    if changed {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if !ptr.is_null() && ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                    let ctx = &*ptr;
                    if ctx.state.borrow().hovered.is_some() {
                        if let Ok(hand) = LoadCursorW(HINSTANCE::default(), IDC_HAND) {
                            let _ = SetCursor(hand);
                            return LRESULT(1);
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_LBUTTONDOWN => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let (dx, dy) = lparam_to_dip(lparam, ctx.dpi);
                    let in_settings = ctx.state.borrow().show_settings_view;
                    let focus_target = if dip_box_contains(RECT_EDIT_ACCESS_KEY, dx, dy) {
                        Some(ctx.edit_access_key)
                    } else if !in_settings && dip_box_contains(RECT_EDIT_TARGET, dx, dy) {
                        Some(ctx.edit_target)
                    } else if !in_settings && dip_box_contains(RECT_EDIT_PIN, dx, dy) {
                        Some(ctx.edit_pin)
                    } else {
                        None
                    };
                    let hit = hit_test(&ctx.hits.borrow(), dx, dy);
                    let had_edit_focus = {
                        let mut st = ctx.state.borrow_mut();
                        st.pressed = hit;
                        st.focused_edit != 0
                    };
                    if let Some(edit) = focus_target {
                        let _ = SetFocus(edit);
                    } else if had_edit_focus {
                        let _ = SetFocus(hwnd);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let (dx, dy) = lparam_to_dip(lparam, ctx.dpi);
                    let hit = hit_test(&ctx.hits.borrow(), dx, dy);
                    let pressed = ctx.state.borrow_mut().pressed.take();
                    let _ = InvalidateRect(hwnd, None, false);
                    if let Some(target) = hit {
                        if pressed == Some(target) {
                            handle_dashboard_hit(hwnd, ctx, target);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
                    let changed = {
                        let mut st = ctx.state.borrow_mut();
                        if st.show_settings_view {
                            false
                        } else {
                            let max_scroll = compute_grid_max_scroll(st.combo_items.len());
                            if max_scroll > 0.0 {
                                let next = (st.scroll_y - (delta as f32 / 120.0) * 44.0)
                                    .clamp(0.0, max_scroll);
                                let ch = (next - st.scroll_y).abs() > 0.5;
                                st.scroll_y = next;
                                ch
                            } else {
                                false
                            }
                        }
                    };
                    if changed {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let cmd = wparam.0 & 0xFFFF;
                let notif = ((wparam.0 >> 16) & 0xFFFF) as u32;
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if notif == EN_SETFOCUS || notif == EN_KILLFOCUS {
                        let focus_slot = if notif == EN_SETFOCUS {
                            match cmd {
                                ID_EDIT_ACCESS_KEY => 1,
                                ID_EDIT_TARGET => 2,
                                ID_EDIT_PIN => 3,
                                _ => 0,
                            }
                        } else {
                            0
                        };
                        ctx.state.borrow_mut().focused_edit = focus_slot;
                        let _ = InvalidateRect(hwnd, None, false);
                        return LRESULT(0);
                    }
                    if cmd == ID_EDIT_TARGET && notif == EN_CHANGE {
                        let should_repaint = {
                            let mut st = ctx.state.borrow_mut();
                            if !st.suppress_target_change
                                && (st.selected_friend_id.is_some()
                                    || st.selected_card_idx.is_some())
                            {
                                st.selected_friend_id = None;
                                st.selected_card_idx = None;
                                st.selected_route_hint.clear();
                                true
                            } else {
                                false
                            }
                        };
                        if should_repaint {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        return LRESULT(0);
                    }
                    match cmd {
                        CMD_OPEN_DASHBOARD => show_dashboard_window(hwnd),
                        CMD_INVITE_FRIEND => {
                            handle_dashboard_hit(hwnd, ctx, DashboardHit::InviteFriend)
                        }
                        CMD_COPY_PRIMARY_URI => {
                            handle_dashboard_hit(hwnd, ctx, DashboardHit::CopyPrimaryLink)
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
                        CMD_COPY_PIN => handle_dashboard_hit(hwnd, ctx, DashboardHit::CopyPin),
                        CMD_EXIT => handle_dashboard_hit(hwnd, ctx, DashboardHit::ExitApp),
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let close_to_tray = if !ptr.is_null() {
                    (&*ptr).state.borrow().settings.close_to_tray
                } else {
                    false
                };
                if close_to_tray {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                } else if !ptr.is_null() {
                    handle_dashboard_hit(hwnd, &*ptr, DashboardHit::ExitApp);
                } else {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(hwnd, TIMER_LIVE_STATUS_ID);
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    ctx.session_badge.borrow_mut().take();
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
        use velox_core::settings::{ResolutionMode, VeloxSettings, SETTINGS_FILENAME};

        use super::{
            build_client_launch_args, build_device_cards_vm, build_friend_launch_args,
            build_unified_combo_entries, codec_arg_from_combo_index,
            create_and_store_friend_invite, extract_host_ip_from_target, finalize_settings_save,
            format_update_pill_label, is_permission_denied_error_msg, load_effective_settings,
            parse_add_friend_input, parse_add_friend_modal_input, parse_tailscale_status_output,
            parse_velox_window_version, remove_and_save_friend, save_settings_with_fallback,
            summarize_client_failure, upsert_and_save_friend, upsert_pair_and_save_friends,
            AddFriendInput, ComboEntry, InviteBuildParams, UpdateBusy, WINDOW_TITLE,
        };
        use crate::tray::TailscalePeer;

        const TEST_SHA: &str =
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        #[test]
        fn builds_pair_uri_and_manual_connect_args_cleanly() {
            let defaults = VeloxSettings::default();
            let uri_args = build_client_launch_args(
                "velox://pair?host=100.70.188.79&port=47984&fp=abc&code=1234",
                "",
                "cellular",
                "h264",
                &defaults,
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
            assert!(!uri_args.contains(&"--fullscreen".to_owned()));

            let manual_args = build_client_launch_args(
                "100.123.217.67",
                "MyKey123",
                "auto",
                "hevc",
                &defaults,
            )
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
            assert!(!manual_args.contains(&"--fullscreen".to_owned()));

            assert_eq!(codec_arg_from_combo_index(0), "h264");
            assert_eq!(codec_arg_from_combo_index(1), "hevc");
            assert_eq!(codec_arg_from_combo_index(-1), "h264");
            assert!(build_client_launch_args("   ", "", "auto", "h264", &defaults).is_err());
        }

        #[test]
        fn builds_friend_launch_args_with_ordered_endpoints_and_signaling() {
            let defaults = VeloxSettings::default();
            let friend = FriendEntry {
                velox_id: "VLX-7F3A-9C1B".to_owned(),
                user_tag: Some("MarcoPC#48291".to_owned()),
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

            let args = build_friend_launch_args(&friend, None, "ultra", "hevc", &defaults)
                .expect("friend args");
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
            assert!(!args.contains(&"--fullscreen".to_owned()));

            // Signaling-only friend works using fallback signaling server.
            let sig_only = FriendEntry {
                lan_ip: None,
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
                ..friend.clone()
            };
            let sig_args = build_friend_launch_args(
                &sig_only,
                Some("vps.test:47985"),
                "auto",
                "h264",
                &defaults,
            )
            .expect("sig-only args");
            assert!(sig_args.contains(&"--signaling".to_owned()));
            assert!(sig_args.contains(&"vps.test:47985".to_owned()));
            assert!(sig_args.contains(&"h264".to_owned()));
            assert!(!sig_args.contains(&"--endpoints".to_owned()));

            // No endpoints and no signaling returns error.
            assert!(build_friend_launch_args(&sig_only, None, "auto", "h264", &defaults).is_err());
        }

        #[test]
        fn client_settings_default_opens_windowed_and_forwards_all_custom_flags() {
            let defaults = VeloxSettings::default();
            assert!(defaults.client_windowed_default);
            let def_args = build_client_launch_args(
                "192.168.1.10",
                "1234",
                "auto",
                "h264",
                &defaults,
            )
            .expect("default args");
            for forbidden in [
                "--fullscreen",
                "--vsync",
                "--no-immersive",
                "--no-overlay",
                "--no-hud",
                "--relative-mouse",
                "--fec",
                "--no-fec",
            ] {
                assert!(
                    !def_args.contains(&forbidden.to_owned()),
                    "default settings must not emit {forbidden}"
                );
            }

            let all_custom = VeloxSettings {
                client_graphics_engine: velox_core::settings::GraphicsEngine::DirectX12,
                client_windowed_default: false,
                client_vsync: true,
                client_immersive_default: false,
                client_show_overlay_button: false,
                client_show_stats_hud: false,
                client_relative_mouse_default: true,
                client_fec_enabled: true,
                ..VeloxSettings::default()
            };
            let custom_args = build_client_launch_args(
                "192.168.1.10",
                "1234",
                "ultra",
                "hevc",
                &all_custom,
            )
            .expect("custom args");
            for required in [
                "--renderer",
                "d3d12",
                "--fullscreen",
                "--vsync",
                "--no-immersive",
                "--no-overlay",
                "--no-hud",
                "--relative-mouse",
                "--fec",
            ] {
                assert!(
                    custom_args.contains(&required.to_owned()),
                    "custom settings must emit {required}"
                );
            }

            let friend = FriendEntry {
                velox_id: "VLX-1234-5678".to_owned(),
                user_tag: None,
                name: "TestPC".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
                access: FriendAccess::Unattended,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.20".to_owned()),
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
            };
            let friend_args =
                build_friend_launch_args(&friend, None, "auto", "h264", &all_custom)
                    .expect("friend custom args");
            for required in [
                "--renderer",
                "d3d12",
                "--fullscreen",
                "--vsync",
                "--no-immersive",
                "--no-overlay",
                "--no-hud",
                "--relative-mouse",
                "--fec",
            ] {
                assert!(
                    friend_args.contains(&required.to_owned()),
                    "friend launch must emit {required}"
                );
            }
        }

        #[test]
        fn settings_save_load_and_companion_permission_denied_fallback() {
            let tmp_dir = std::env::temp_dir().join(format!(
                "velox-settings-ui-test-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let main_dir = tmp_dir.join("programdata");
            let fallback_path = tmp_dir.join("appdata").join("client_settings.json");

            let base = VeloxSettings {
                host_fps: 120,
                host_resolution_mode: ResolutionMode::MatchClient,
                host_audio_exclude_process: Some("discord.exe".to_owned()),
                client_windowed_default: true,
                client_vsync: false,
                ..VeloxSettings::default()
            };
            let msg = save_settings_with_fallback(&main_dir, Some(&fallback_path), &base, true)
                .expect("primary save");
            assert!(msg.contains("salvate"));
            assert!(main_dir.join(SETTINGS_FILENAME).is_file());
            assert_eq!(load_effective_settings(&main_dir, Some(&fallback_path)), base);

            // Simulated non-elevated Companion Mode PermissionDenied on Host change -> error!
            assert!(is_permission_denied_error_msg(
                "failed to save settings atomically: Access is denied. (os error 5)"
            ));
            let host_denied = finalize_settings_save(
                &main_dir.join(SETTINGS_FILENAME),
                Some(&fallback_path),
                &base,
                true,
                Err("failed to save settings atomically: Access is denied. (os error 5)".to_owned()),
            );
            assert!(host_denied.is_err());
            assert!(host_denied.unwrap_err().contains("Admin"));

            // Simulated non-elevated Companion Mode PermissionDenied on Client change -> local fallback!
            let mut client_changed = base.clone();
            client_changed.host_fps = 30; // must NOT override host setting on reload
            client_changed.client_graphics_engine =
                velox_core::settings::GraphicsEngine::DirectX12;
            client_changed.client_windowed_default = false;
            client_changed.client_vsync = true;
            let client_ok = finalize_settings_save(
                &main_dir.join(SETTINGS_FILENAME),
                Some(&fallback_path),
                &client_changed,
                false,
                Err("failed to save settings atomically: Accesso negato. (os error 5)".to_owned()),
            )
            .expect("client local fallback succeeds");
            assert!(client_ok.contains("Client"));
            assert!(fallback_path.is_file());

            // Effective load preserves Host settings from main_dir and overlays Client settings from fallback!
            let merged = load_effective_settings(&main_dir, Some(&fallback_path));
            assert_eq!(merged.host_fps, 120);
            assert_eq!(merged.host_resolution_mode, ResolutionMode::MatchClient);
            assert_eq!(
                merged.client_graphics_engine,
                velox_core::settings::GraphicsEngine::DirectX12
            );
            assert!(!merged.client_windowed_default);
            assert!(merged.client_vsync);

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }

        #[test]
        fn add_friend_modal_parses_user_tags_rejects_self_and_explains_pair_links() {
            assert_eq!(
                parse_add_friend_input("  Cosmin#48291  ", Some("Other#11111")),
                Ok(AddFriendInput::UserTag("Cosmin#48291".to_owned()))
            );
            let self_err = parse_add_friend_input("cosmin#48291", Some("Cosmin#48291"))
                .expect_err("self-tag must be rejected");
            assert!(self_err.contains("te stesso"));

            let invalid_err = parse_add_friend_input("not-a-tag", None)
                .expect_err("garbage input rejected");
            assert!(invalid_err.contains("Cosmin#48291"));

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
                user_tag: None,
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
                    user_tag: Some("HostUser#12345"),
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
                    user_tag: Some("Cosmin#48291"),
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
                    user_tag: Some("Cosmin#48291"),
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
                    user_tag: Some("Zeta#10001".to_owned()),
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
                    user_tag: None,
                    name: "Alfa".to_owned(),
                    cert_sha256: "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
                        .to_owned(),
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
                    user_tag: None,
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
        fn deduplicates_devices_suppressing_guest_and_tailscale_when_libero_exists() {
            let friends = vec![
                // Lower-privilege duplicate for PC Fisso (should be merged into Libero)
                FriendEntry {
                    velox_id: "VLX-OLD1-0001".to_owned(),
                    user_tag: None,
                    name: "cosmin-fisso".to_owned(),
                    cert_sha256: TEST_SHA.to_owned(),
                    friend_secret: "OLD1-2222-3333-4444".to_owned(),
                    access: FriendAccess::AskApproval,
                    os: "windows".to_owned(),
                    port: 47984,
                    lan_ip: Some("192.168.1.50".to_owned()),
                    public_endpoint: None,
                    tailscale_ip: None,
                    signaling_server: None,
                },
                // Full Unattended ("Libero") entry for the same PC Fisso
                FriendEntry {
                    velox_id: "VLX-MAIN-1111".to_owned(),
                    user_tag: Some("Cosmin#48291".to_owned()),
                    name: "cosmin-fisso".to_owned(),
                    cert_sha256: TEST_SHA.to_owned(),
                    friend_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
                    access: FriendAccess::Unattended,
                    os: "windows".to_owned(),
                    port: 47984,
                    lan_ip: None,
                    public_endpoint: None,
                    tailscale_ip: Some("100.70.188.79".to_owned()),
                    signaling_server: None,
                },
                // Local guest invite ("Ospite") with same name -> MUST be hidden once Libero exists
                FriendEntry {
                    velox_id: "INV-9999-8888".to_owned(),
                    user_tag: None,
                    name: "cosmin-fisso".to_owned(),
                    cert_sha256: TEST_SHA.to_owned(),
                    friend_secret: "GUST-1111-2222-3333".to_owned(),
                    access: FriendAccess::AskApproval,
                    os: "invite".to_owned(),
                    port: 47984,
                    lan_ip: None,
                    public_endpoint: None,
                    tailscale_ip: None,
                    signaling_server: None,
                },
                // Unrelated genuine guest invite -> MUST remain visible so it can be revoked
                FriendEntry {
                    velox_id: "INV-7777-6666".to_owned(),
                    user_tag: None,
                    name: "Amico-Esterno".to_owned(),
                    cert_sha256: TEST_SHA.to_owned(),
                    friend_secret: "EXT1-1111-2222-3333".to_owned(),
                    access: FriendAccess::AskApproval,
                    os: "invite".to_owned(),
                    port: 47984,
                    lan_ip: None,
                    public_endpoint: None,
                    tailscale_ip: None,
                    signaling_server: None,
                },
            ];
            let ts_peers = vec![
                // Duplicate Tailscale peer for cosmin-fisso -> MUST be suppressed while lighting up Online
                TailscalePeer {
                    name: "cosmin-fisso".to_owned(),
                    ip: "100.70.188.79".to_owned(),
                    os: "windows".to_owned(),
                    online: true,
                },
                // Distinct Tailscale peer -> MUST remain visible
                TailscalePeer {
                    name: "cosmin-pixel".to_owned(),
                    ip: "100.123.217.67".to_owned(),
                    os: "android".to_owned(),
                    online: true,
                },
            ];

            let combo = build_unified_combo_entries(&friends, &HashSet::new(), &ts_peers);
            assert_eq!(combo.len(), 3, "expected 1 Libero PC Fisso + 1 unrelated guest + 1 distinct TS peer");
            assert!(matches!(
                &combo[0],
                ComboEntry::RemoteFriend { entry, online: true, .. }
                    if entry.name == "cosmin-fisso"
                        && entry.access == FriendAccess::Unattended
                        && entry.lan_ip.as_deref() == Some("192.168.1.50")
                        && entry.tailscale_ip.as_deref() == Some("100.70.188.79")
            ));
            assert!(matches!(
                &combo[1],
                ComboEntry::LocalInvite { entry, .. } if entry.name == "Amico-Esterno"
            ));
            assert!(matches!(
                &combo[2],
                ComboEntry::TailscalePeer(p) if p.ip == "100.123.217.67"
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
            assert_eq!(parse_velox_window_version("Velox v0.6.1"), (0, 6, 1));
            assert_eq!(parse_velox_window_version("Velox v0.7.0"), (0, 7, 0));
            assert_eq!(parse_velox_window_version("Velox v0.7.1"), (0, 7, 1));
            assert_eq!(parse_velox_window_version("Velox v0.7.2"), (0, 7, 2));
            assert_eq!(parse_velox_window_version("Velox v0.9.0"), (0, 9, 0));
            assert_eq!(parse_velox_window_version("Velox v0.9.1"), (0, 9, 1));
            assert_eq!(parse_velox_window_version("Velox v0.10.0"), (0, 10, 0));
            assert_eq!(parse_velox_window_version("Velox v0.11.0"), (0, 11, 0));
            assert_eq!(parse_velox_window_version("Velox v0.12.0"), (0, 12, 0));
            assert_eq!(parse_velox_window_version("Velox v0.13.0"), (0, 13, 0));
            assert_eq!(parse_velox_window_version("Velox v0.14.0"), (0, 14, 0));
            assert_eq!(parse_velox_window_version("Velox v0.14.1"), (0, 14, 1));
            assert_eq!(parse_velox_window_version("Velox v0.15.0"), (0, 15, 0));
            assert_eq!(parse_velox_window_version("Velox v0.15.1"), (0, 15, 1));
            assert_eq!(parse_velox_window_version(WINDOW_TITLE), (0, 15, 2));
            assert_eq!(parse_velox_window_version("Velox v1.12"), (1, 12, 0));
            assert!(
                parse_velox_window_version("Velox v0.15.2")
                    > parse_velox_window_version("Velox v0.15.1")
            );
            assert!(
                parse_velox_window_version("Velox v0.15.3")
                    > parse_velox_window_version(WINDOW_TITLE)
            );
            assert!(
                parse_velox_window_version("Velox v1.0.0")
                    > parse_velox_window_version(WINDOW_TITLE)
            );

            assert_eq!(format_update_pill_label(UpdateBusy::Idle, None), "Aggiorna");
            assert_eq!(
                format_update_pill_label(UpdateBusy::Idle, Some("v0.7.1")),
                "⬆ v0.7.1"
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

        #[test]
        fn mutual_friend_pair_dedups_single_card_displays_user_tag_and_revokes_both_on_remove() {
            let tmp_dir = std::env::temp_dir().join(format!(
                "velox-mutual-friend-test-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let friends_path = tmp_dir.join("friends.json");
            let mut store = FriendsStore::default();

            let remote = FriendEntry {
                velox_id: "VLX-7391-ABCD".to_owned(),
                user_tag: Some("CosminLaptop#73910".to_owned()),
                name: "COSMIN-LAPTOP".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "AAAA-2222-3333-4444".to_owned(),
                access: FriendAccess::AskApproval,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.77".to_owned()),
                public_endpoint: None,
                tailscale_ip: Some("100.70.188.79".to_owned()),
                signaling_server: None,
            };
            let local_inv = FriendEntry {
                velox_id: "INV-7391-ABCD".to_owned(),
                user_tag: Some("CosminLaptop#73910".to_owned()),
                name: "COSMIN-LAPTOP".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "BBBB-5555-6666-7777".to_owned(),
                access: FriendAccess::AskApproval,
                os: "invite".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.77".to_owned()),
                public_endpoint: None,
                tailscale_ip: Some("100.70.188.79".to_owned()),
                signaling_server: None,
            };

            upsert_pair_and_save_friends(&mut store, local_inv, remote, &friends_path)
                .expect("save mutual pair");
            assert_eq!(store.entries.len(), 2);

            // Even with AskApproval, mutual pair MUST show ONLY ONE clean card!
            let combo = build_unified_combo_entries(&store.entries, &HashSet::new(), &[]);
            assert_eq!(combo.len(), 1);
            let cards = build_device_cards_vm(&combo, &[], None, None);
            assert_eq!(cards.len(), 1);
            assert_eq!(cards[0].title, "COSMIN-LAPTOP");
            assert_eq!(cards[0].subtitle, "CosminLaptop#73910 · 100.70.188.79");

            // Removing the RemoteFriend MUST ALSO revoke its paired INV- inbound secret!
            assert!(remove_and_save_friend(&mut store, "VLX-7391-ABCD", &friends_path)
                .expect("remove mutual friend"));
            assert!(
                store.entries.is_empty(),
                "paired INV- inbound secret must also be revoked"
            );

            // Cross-process reload-before-mutate test [A3]: a concurrent writer saves Friend A to
            // disk while another process has a stale empty store -> saving Friend B preserves BOTH!
            let friend_a = FriendEntry {
                velox_id: "VLX-1111-AAAA".to_owned(),
                user_tag: Some("Alice#10001".to_owned()),
                name: "ALICE-PC".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "AAAA-1111-2222-3333".to_owned(),
                access: FriendAccess::AskApproval,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.11".to_owned()),
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
            };
            let mut proc_a_store = FriendsStore::default();
            upsert_and_save_friend(&mut proc_a_store, friend_a, &friends_path)
                .expect("process A saves friend A");

            let friend_b = FriendEntry {
                velox_id: "VLX-2222-BBBB".to_owned(),
                user_tag: Some("Bob#20002".to_owned()),
                name: "BOB-PC".to_owned(),
                cert_sha256: "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
                    .to_owned(),
                friend_secret: "BBBB-4444-5555-6666".to_owned(),
                access: FriendAccess::AskApproval,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.12".to_owned()),
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
            };
            let mut stale_proc_b_store = FriendsStore::default();
            upsert_and_save_friend(&mut stale_proc_b_store, friend_b, &friends_path)
                .expect("process B reloads from disk before saving friend B");
            assert_eq!(
                stale_proc_b_store.entries.len(),
                2,
                "reload-before-mutate must preserve Friend A alongside Friend B"
            );
            let on_disk = FriendsStore::load(&friends_path);
            assert!(on_disk.find_by_id("VLX-1111-AAAA").is_some());
            assert!(on_disk.find_by_id("VLX-2222-BBBB").is_some());

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
    }
}
