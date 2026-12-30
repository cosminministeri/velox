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
pub(crate) type DisconnectTargetCallback =
    Arc<dyn Fn(crate::service::IpcKickClientRequest) -> Result<(), String> + Send + Sync>;
pub(crate) type AcceptingConnectionsCallback = Arc<dyn Fn(bool) + Send + Sync>;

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
    pub active_device_name: Arc<RwLock<String>>,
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
    pub on_disconnect_target: Option<DisconnectTargetCallback>,
    pub on_accepting_connections_changed: Option<AcceptingConnectionsCallback>,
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
        let label = session.as_ref().map(|s| {
            if s.connected_count > 1 {
                s.pill_text()
            } else {
                s.client_name.clone()
            }
        });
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
/// and returns `true`.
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

/// Returns `true` if any Velox Dashboard window (visible or hidden in Tray) already exists,
/// WITHOUT focusing it (used by silent Windows logon autostart).
pub(crate) fn dashboard_window_exists() -> bool {
    #[cfg(windows)]
    {
        platform::dashboard_window_exists()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Spawns the native Win32 Desktop Dashboard + System Tray thread (zero WebView).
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
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use velox_core::cloud_signaling::{
        derive_mutual_security_code, encrypt_wol_relay_payload, hash_connect_code,
        normalize_access_code, parse_home_search_connect_input, parse_universal_connect_input,
        validate_inbox_pubkey_b64, CloudFriendRequestPayload, CloudFriendResponsePayload,
        CloudWolRelayPayload, PendingCloudFriendRequest, UniversalConnectTarget,
        DEFAULT_CLOUD_SIGNALING_URL,
    };
    use velox_core::friends::{
        decode_friend_code, derive_security_check_code, encode_friend_code, format_user_tag,
        generate_friend_secret, generate_unique_discriminator, ordered_connect_candidates,
        parse_user_tag, validate_username, FriendAccess, FriendEntry, FriendsStore,
    };
    use velox_core::protocol::PairingPayload;
    use velox_core::qr::{build_velox_qr_uri, QrCode, QrPairTarget, MAX_QR_BYTE_CAPACITY};
    use velox_core::security::{encode_pairing_uri, parse_extended_pairing_uri, ExtendedPairingUri};
    use velox_core::settings::{
        sanitize_device_name, GraphicsEngine, KvmEdge, VeloxSettings, SETTINGS_FILENAME,
    };
    use velox_core::transport::{ClientEvent, OutgoingFriendRequest, QuicClientSession};
    use velox_signaling::client::{
        check_presence_on_socket, punch_and_lookup_by_tag_on_socket, register_peer,
    };
    use velox_signaling::protocol::{generate_auth_token, MAX_PRESENCE_QUERY_PEERS};
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
        WAIT_OBJECT_0, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{
        DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW,
        DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateBitmap, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteObject,
        DrawTextW, EndPaint, FillRect, InvalidateRect, ScreenToClient, SelectObject, SetBkColor,
        SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS,
        DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE,
        DT_VCENTER, FF_SWISS, FW_NORMAL, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
        PAINTSTRUCT, TRANSPARENT,
    };
    use windows::Win32::System::DataExchange::{
        AddClipboardFormatListener, RemoveClipboardFormatListener,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    use windows::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETSEL, MARGINS, WM_MOUSELEAVE};
    use windows::Win32::UI::HiDpi::{
        AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, GetKeyState, RegisterHotKey, SetFocus, TrackMouseEvent, UnregisterHotKey,
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_ESCAPE,
        VK_MENU, VK_RETURN, VK_TAB,
    };
    use windows::Win32::UI::Shell::{
        DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, Shell_NotifyIconW, HDROP,
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_NOSOUND, NIM_ADD, NIM_DELETE,
        NIM_MODIFY, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, ChangeWindowMessageFilterEx, CreateIconIndirect, CreatePopupMenu,
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
        FindWindowW, FlashWindowEx, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics,
        GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed, KillTimer,
        LoadCursorW, LoadIconW, MoveWindow, PostMessageW, PostQuitMessage, RegisterClassExW,
        SendMessageW, SetCursor, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer,
        SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TrackPopupMenu,
        TranslateMessage, UnregisterClassW, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS, ES_AUTOHSCROLL,
        FLASHWINFO, FLASHW_ALL, FLASHW_TIMERNOFG, GWLP_USERDATA, GWL_EXSTYLE, HICON, HMENU,
        HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
        HTTOPLEFT, HTTOPRIGHT, HWND_NOTOPMOST, HWND_TOPMOST, ICONINFO, ICON_BIG, ICON_SMALL,
        IDC_ARROW, IDC_HAND, IDI_APPLICATION, LWA_ALPHA, MF_SEPARATOR, MF_STRING, MINMAXINFO, MSG,
        MSGFLT_ALLOW, NCCALCSIZE_PARAMS, SIZE_MAXIMIZED, SIZE_MINIMIZED, SIZE_RESTORED,
        SM_CXPADDEDBORDER, SM_CXSCREEN, SM_CXSIZEFRAME, SM_CYSCREEN, SM_CYSIZEFRAME,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
        SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
        TPM_LEFTBUTTON, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_ACTIVATE, WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_COPYDATA,
        WM_CTLCOLOREDIT, WM_DESTROY, WM_DPICHANGED, WM_DROPFILES, WM_ERASEBKGND, WM_GETMINMAXINFO,
        WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
        WM_MOUSEWHEEL,
        WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_NCPAINT, WM_NULL, WM_PAINT, WM_RBUTTONUP,
        WM_SETCURSOR, WM_SETFONT, WM_SETICON, WM_SETTINGCHANGE, WM_SHOWWINDOW, WM_SIZE, WM_TIMER,
        WNDCLASSEXW, WS_CAPTION, WS_CHILD,
        WS_CLIPCHILDREN, WS_EX_DLGMODALFRAME, WS_EX_LAYERED, WS_OVERLAPPEDWINDOW, WS_POPUP,
        WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };

    use velox_core::abr::QualityProfile;
    use velox_core::activity::{ActivityFeed, ActivityItem};
    use velox_core::clipboard_history::ClipboardHistory;
    use velox_core::drop_store::{DropEntry, DropStore, DROP_STORE_FILENAME};
    use velox_core::file_sync::{
        generate_transfer_id, is_forbidden_sensitive_transfer_path,
        scan_paths_for_transfer_with_filter, send_push_stream, send_push_stream_legacy,
        validate_safe_drop_paths, FileSyncError, FileTransferProgress, PathAllowFilter,
        ScannedBundle,
    };
    use velox_core::protocol::{
        validate_safe_http_url, AetherCallState, AetherDropKind, AetherDropMessage,
        AetherFileTransferAction, AetherFileTransferControl, AetherPhoneAction, AetherPhoneData,
        AetherPhoneDataPayload, AetherRemoteCaptureMode, AetherRingerMode, AetherRezumeKind,
        CodecId, ControlMessage, PlatformKind, RemoteMediaAction, AETHER_CONTROL_SCHEMA_VERSION,
    };
    use velox_core::qr_share::{QrSharePayload, QrShareSession};
    use velox_core::settings::{UiStyleMode, UiThemeMode};
    use velox_core::web_portal::WebPortalSession;
    use velox_core::PROTOCOL_VERSION;

    use super::{TailscalePeer, TrayConfig};
    use crate::clipboard::{
        read_clipboard_text, read_local_clipboard_text_safe, write_clipboard_text,
        write_local_clipboard_text_safe, write_sensitive_clipboard_text_safe,
    };
    use crate::i18n::{pick, tr};
    use crate::cloud_signaling::{
        cloud_lookup_connect_code, cloud_presence, cloud_register, cloud_search,
        cloud_send_friend_request, cloud_send_friend_response, cloud_send_wol_relay,
        decrypt_connect_code_payload, encrypt_friend_request_payload,
        encrypt_friend_response_payload, generate_cloud_id, load_or_create_cloud_owner_token,
        load_or_create_inbox_keypair, percent_encode_query_component, CloudPeerSummary,
    };
    use crate::discovery::{
        discover_lan_and_mdns_peers, discover_primary_lan_mac, matches_device_search_query,
        probe_unicast_velox_peers, DiscoveredNamePeer,
    };
    use crate::service::{
        is_explorer_context_menu_installed, is_portable_mode, read_drop_inbox_ipc,
        read_notifications_inbox_ipc, read_phone_data_state_ipc, read_phone_state_ipc,
        read_rezume_inbox_ipc, take_explorer_action, take_otp_toast_ipc,
        write_drop_history_protected, write_drop_push_request, write_notification_action_request,
        write_phone_action_request, write_phone_data_request, write_rezume_push_request,
        AetherPhoneStateIpc, ApprovalDecisionKind, ExplorerActionKind, HostFilePushRequest,
        IpcBridgedNotification, IpcNotificationAction, IpcPhoneActionRequest, IpcPhoneDataRequest,
        IpcRezumeItem, PendingApprovalDecision, PendingApprovalRequest, PhoneDataStateIpc,
        CLIPBOARD_HISTORY_IPC_FILENAME, DROP_INBOX_FILENAME, NOTIFICATIONS_INBOX_FILENAME,
        OTP_TOAST_FILENAME, PENDING_FRIEND_REQUESTS_FILENAME, PHONE_DATA_STATE_FILENAME,
        PHONE_STATE_FILENAME, PHONE_THUMBS_DIRNAME, REZUME_INBOX_FILENAME,
    };
    use crate::telemetry::{classify_peer_network_kind, network_kind_badge_label};
    use crate::ui_d2d::{
        activity_search_box_rect, activity_search_edit_box_dip, compute_activity_max_scroll,
        compute_clipboard_tab_max_scroll, compute_drop_max_scroll, compute_home_max_scroll,
        compute_notifications_max_scroll, compute_phone_contacts_max_scroll,
        compute_phone_photos_max_scroll, compute_phone_sms_messages_max_scroll,
        compute_phone_sms_threads_max_scroll, compute_settings_max_scroll,
        compute_share_max_scroll, device_card_index_at_point, drop_input_bar_rect,
        drop_input_edit_box_dip, hit_test, peer_name_matches_active, phone_sms_edit_box_dip,
        phone_sms_panes, search_box_rect, search_edit_box_dip, window_controls_rect,
        ActivityFilter, ActivityItemVm, BridgedNotificationVm, CardTransferVm, ClipboardEntryVm,
        ClipboardSubTab, CloudSearchResultVm, D2dUiRenderer, DashboardHit, DashboardRenderVm,
        DeviceCardVm, DeviceIconKind, DipRect, DropMessageVm, GuestInviteVm, HitRegion,
        HomeScrollMetrics, ModalHit, ModalRenderVm, ModalVmKind, NavView, NowPlayingVm,
        PendingApprovalVm, PendingCloudFriendVm, PhoneContactVm, PhonePhotoTileVm,
        PhoneQuickStateVm, PhoneSmsMessageVm, PhoneSmsThreadVm, PhoneStageVm, PhoneSubTab,
        QrShareSessionVm, RezumeItemVm, ThemePalette, UiAnimState, UniversalConnectCtaVm,
        WebPortalSessionVm, DASHBOARD_H, DASHBOARD_MIN_H, DASHBOARD_MIN_W, DASHBOARD_W,
        MODAL_ADD_H, MODAL_ADD_W, MODAL_INVITE_H, MODAL_INVITE_W, MODAL_KEY_H, MODAL_KEY_W,
        MODAL_MANUAL_H, MODAL_MANUAL_W, MODAL_QUICK_REPLY_H, MODAL_QUICK_REPLY_W, MODAL_RENAME_H,
        MODAL_RENAME_W, MODAL_USERNAME_H, MODAL_USERNAME_W, RECT_MODAL_ADD_CODE,
        RECT_MODAL_ADD_SIG, RECT_MODAL_INVITE_NAME, RECT_MODAL_KEY_INPUT, RECT_MODAL_MANUAL_PIN,
        RECT_MODAL_MANUAL_TARGET, RECT_MODAL_QUICK_REPLY_INPUT, RECT_MODAL_RENAME_INPUT,
        RECT_MODAL_USERNAME_INPUT, TITLEBAR_H,
    };
    use crate::updater::{
        check_for_update, download_and_launch_updater, is_readable_file, AvailableUpdate,
        APP_VERSION,
    };
    use crate::{
        apply_shared_read_acl_if_needed, apply_shared_secret_acl_if_needed,
        discover_local_lan_ips, format_config_write_error, FRIENDS_FILENAME,
    };

    const DASHBOARD_CLASS_NAME: &str = "VeloxHostDashboardClass";
    const MODAL_CLASS_NAME: &str = "VeloxModalDialogClass";
    const APP_VERSION_TAG: &str = "v0.25.0";
    const WINDOW_TITLE: &str = "Velox v0.25.0";
    const VIRTUAL_DISPLAY_DRIVER_RELEASE_URL: &str =
        "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/latest";
    const CLIENT_FALLBACK_SETTINGS_FILENAME: &str = "client_settings.json";
    pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const WM_TRAY_ICON: u32 = WM_APP + 1;
    pub(super) const WM_VELOX_SHOW_DASHBOARD: u32 = WM_APP + 2;
    pub(super) const WM_VELOX_REFRESH_STATUS: u32 = WM_APP + 3;
    pub(super) const WM_VELOX_QUIT: u32 = WM_APP + 4;
    const WM_VELOX_UPDATE_EVENT: u32 = WM_APP + 5;
    const WM_VELOX_PEERS_UPDATED: u32 = WM_APP + 6;
    const WM_VELOX_FRIEND_REQ_DONE: u32 = WM_APP + 7;
    const WM_VELOX_WOL_REFRESH: u32 = WM_APP + 8;
    const WM_VELOX_PENDING_APPROVAL: u32 = WM_APP + 9;
    const WM_VELOX_FRIEND_REQ_PROGRESS: u32 = WM_APP + 10;
    const WM_VELOX_CLOUD_SEARCH_DONE: u32 = WM_APP + 11;
    const WM_VELOX_CLOUD_FRESP_DONE: u32 = WM_APP + 12;
    const WM_VELOX_CODE_CONNECT_READY: u32 = WM_APP + 13;
    const WM_VELOX_CARD_TRANSFER_UPDATE: u32 = WM_APP + 14;
    const WM_VELOX_CARD_FILES_PICKED: u32 = WM_APP + 15;
    const WM_VELOX_DROP_FILES_PICKED: u32 = WM_APP + 16;
    const WM_VELOX_QR_SHARE_FILE_PICKED: u32 = WM_APP + 17;
    const WM_VELOX_QR_SHARE_READY: u32 = WM_APP + 18;
    const WM_VELOX_WEB_PORTAL_READY: u32 = WM_APP + 19;
    const WM_VELOX_NOTCHIE_ACTION: u32 = WM_APP + 20;
    const HOTKEY_NOTCHIE_ID: i32 = 0x564E;
    const MAX_CARD_DROP_PATHS: usize = 64;
    const CARD_TRANSFER_BADGE_CLEAR_SECS: u64 = 4;
    const NOW_PLAYING_POLL_INTERVAL: Duration = Duration::from_secs(2);
    const NOW_PLAYING_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(6);

    const TRAY_ICON_ID: u32 = 1;
    const TIMER_LIVE_STATUS_ID: usize = 1;
    const TIMER_CLOUD_SEARCH_ID: usize = 2;
    const TIMER_UI_ANIM_ID: usize = 3;
    const LIVE_STATUS_POLL_MS: u32 = 500;
    const CLOUD_SEARCH_DEBOUNCE_MS: u32 = 400;
    const UI_ANIM_FRAME_MS: u32 = 16;
    const AUTO_PEER_REFRESH_INTERVAL: Duration = Duration::from_secs(20);
    const HIDDEN_BADGE_SYNC_STRIDE: u32 = 4;

    // Tray context-menu command IDs
    const CMD_OPEN_DASHBOARD: usize = 1000;
    const CMD_COPY_PRIMARY_URI: usize = 1001;
    const CMD_COPY_LAN_URI: usize = 1002;
    const CMD_COPY_PIN: usize = 1003;
    const CMD_EXIT: usize = 1008;
    const CMD_INVITE_FRIEND: usize = 1010;

    // Main window native EDIT control IDs (Home search, Activity filter, Drop composer, Phone SMS)
    const ID_EDIT_SEARCH: usize = 2001;
    const ID_EDIT_ACTIVITY_SEARCH: usize = 2002;
    const ID_EDIT_DROP_INPUT: usize = 2003;
    const ID_EDIT_PHONE_SMS: usize = 2004;

    // Modal native EDIT control IDs
    const ID_MODAL_EDIT_PRIMARY: usize = 3001;
    const ID_MODAL_EDIT_SECONDARY: usize = 3003;

    // Dark & Light EDIT matching colors (`ui_d2d::ThemePalette::edit_bg_rgb`)
    const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
    }

    const COL_INPUT_BG: COLORREF = rgb(0x23, 0x23, 0x27);
    const COL_TEXT_PRIMARY: COLORREF = rgb(0xF5, 0xF5, 0xF7);
    const COL_INPUT_BG_LIGHT: COLORREF = rgb(0xFF, 0xFF, 0xFF);
    const COL_TEXT_PRIMARY_LIGHT: COLORREF = rgb(0x11, 0x13, 0x18);

    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    struct PeerLiveTelemetry {
        rtt_ms: Option<u16>,
        network_badge: Option<String>,
        battery_pct: Option<u8>,
        battery_charging: bool,
    }

    impl PeerLiveTelemetry {
        fn merge_from(&mut self, other: &Self) {
            if let Some(in_rtt) = other.rtt_ms {
                self.rtt_ms = Some(match self.rtt_ms {
                    Some(cur) => cur.min(in_rtt),
                    None => in_rtt,
                });
            }
            if other.battery_pct.is_some() {
                self.battery_pct = other.battery_pct;
                self.battery_charging = other.battery_charging;
            }
            if let Some(ref other_net) = other.network_badge {
                let prefer_other = match self.network_badge.as_deref() {
                    None => true,
                    Some("TS") if other_net == "LAN" => true,
                    _ => false,
                };
                if prefer_other {
                    self.network_badge = Some(other_net.clone());
                }
            }
        }
    }

    /// Maps an IP string (LAN RFC1918 / Tailscale `100.64.0.0/10`) into a clean human network
    /// badge (`"LAN"` / `"TS"`) without ever exposing raw IP addresses on Device Cards.
    fn badge_label_for_ip_str(ip: &str) -> Option<String> {
        let addr = ip.trim().parse::<std::net::IpAddr>().ok()?;
        let kind = classify_peer_network_kind(addr, false);
        network_kind_badge_label(kind).map(str::to_owned)
    }

    /// Normalizes a network kind / badge label coming from `ServiceLiveStatus` into the strict
    /// allow-listed badge set (`"LAN"`, `"Wi-Fi"`, `"5G"`, `"TS"`, `"Relay"`), rejecting raw IPs.
    fn normalize_network_badge_label(raw: &str) -> Option<String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "lan" => Some("LAN".to_owned()),
            "wi-fi" | "wifi" => Some("Wi-Fi".to_owned()),
            "5g" | "4g" | "cellular" => Some("5G".to_owned()),
            "ts" | "tailscale" => Some("TS".to_owned()),
            "relay" => Some("Relay".to_owned()),
            _ => None,
        }
    }

    /// Overlays freshest real-time telemetry from `ServiceLiveStatus` onto the Device Card
    /// matching the currently connected client.
    fn apply_active_client_telemetry_to_cards(
        cards: &mut [DeviceCardVm],
        active_client_name: Option<&str>,
        active_rtt_ms: Option<u16>,
        active_battery_pct: Option<u8>,
        active_charging: bool,
        active_network_kind: Option<&str>,
    ) {
        let Some(active_name) = active_client_name.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        let normalized_net = active_network_kind.and_then(normalize_network_badge_label);
        for card in cards {
            if !peer_name_matches_active(active_name, &card.title) {
                continue;
            }
            if active_rtt_ms.is_some() {
                card.rtt_ms = active_rtt_ms;
            }
            if active_battery_pct.is_some() {
                card.battery_pct = active_battery_pct.map(|b| b.min(100));
                card.battery_charging = active_charging;
            }
            if let Some(ref net) = normalized_net {
                card.network_badge = Some(net.clone());
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum ComboEntry {
        RemoteFriend {
            entry: FriendEntry,
            online: bool,
            telemetry: PeerLiveTelemetry,
        },
        LocalInvite {
            entry: FriendEntry,
        },
        DiscoveredPeer(DiscoveredNamePeer),
        TailscalePeer(TailscalePeer),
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

    fn merge_discovered_velox_peers(
        lan_mdns: Vec<DiscoveredNamePeer>,
        unicast_ts: Vec<DiscoveredNamePeer>,
    ) -> Vec<DiscoveredNamePeer> {
        let mut merged = lan_mdns;
        for incoming in unicast_ts {
            if let Some(existing) = merged.iter_mut().find(|ex| {
                if velox_ids_conflict(ex.velox_id.as_deref(), incoming.velox_id.as_deref()) {
                    return false;
                }
                let same_vid = match (ex.velox_id.as_deref(), incoming.velox_id.as_deref()) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    _ => false,
                };
                let same_ip = ex.ip == incoming.ip
                    || ex.lan_ip.as_deref() == Some(incoming.ip.as_str())
                    || incoming.lan_ip.as_deref() == Some(ex.ip.as_str())
                    || (ex.lan_ip.is_some() && ex.lan_ip == incoming.lan_ip);
                same_vid || same_ip
            }) {
                if existing.velox_id.is_none() && incoming.velox_id.is_some() {
                    existing.velox_id = incoming.velox_id;
                }
                if existing.user_tag.is_none() && incoming.user_tag.is_some() {
                    existing.user_tag = incoming.user_tag;
                }
                if existing.lan_ip.is_none() && incoming.lan_ip.is_some() {
                    existing.lan_ip = incoming.lan_ip;
                }
                if existing.mac_address.is_none() && incoming.mac_address.is_some() {
                    existing.mac_address = incoming.mac_address;
                }
                if (existing.name.is_empty() || existing.name == "Velox PC")
                    && !incoming.name.is_empty()
                {
                    existing.name = incoming.name;
                }
                if incoming.battery_pct.is_some() {
                    existing.battery_pct = incoming.battery_pct;
                    existing.charging = incoming.charging;
                }
                if let Some(in_rtt) = incoming.rtt_ms {
                    existing.rtt_ms = Some(match existing.rtt_ms {
                        Some(cur) => cur.min(in_rtt),
                        None => in_rtt,
                    });
                }
                existing.online |= incoming.online;
                existing.velox_ready |= incoming.velox_ready;
            } else {
                merged.push(incoming);
            }
        }
        merged.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.ip.cmp(&b.ip))
        });
        merged
    }

    /// Propagates valid LAN Ethernet MAC addresses learned from live `VLXDISC1` discovery replies
    /// onto matching saved `RemoteFriend` entries (never merging conflicting cryptographic `velox_id`s).
    /// Returns `true` iff at least one entry's `mac_address` changed and should be persisted to disk.
    fn sync_discovered_macs_to_store(
        store: &mut FriendsStore,
        discovered: &[DiscoveredNamePeer],
    ) -> bool {
        let mut changed = false;
        for entry in &mut store.entries {
            if is_local_invite_entry(entry) {
                continue;
            }
            let learned_mac = discovered.iter().find_map(|dp| {
                let norm_mac = dp
                    .mac_address
                    .as_deref()
                    .and_then(velox_core::wol::normalize_mac_address)?;
                if velox_ids_conflict(dp.velox_id.as_deref(), Some(&entry.velox_id)) {
                    return None;
                }
                let matched = if let Some(dp_vid) =
                    dp.velox_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    dp_vid.eq_ignore_ascii_case(entry.velox_id.trim())
                } else {
                    dp.user_tag
                        .as_deref()
                        .zip(entry.user_tag.as_deref())
                        .is_some_and(|(a, b)| a.trim().eq_ignore_ascii_case(b.trim()))
                        || entry
                            .tailscale_ip
                            .as_deref()
                            .is_some_and(|ts| ts.eq_ignore_ascii_case(&dp.ip))
                        || entry.lan_ip.as_deref().is_some_and(|lan| {
                            lan.eq_ignore_ascii_case(&dp.ip)
                                || dp
                                    .lan_ip
                                    .as_deref()
                                    .is_some_and(|dlan| lan.eq_ignore_ascii_case(dlan))
                        })
                };
                matched.then_some(norm_mac)
            });
            if let Some(mac) = learned_mac {
                if entry.mac_address.as_deref() != Some(mac.as_str()) {
                    entry.mac_address = Some(mac);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Returns `true` when two optional `velox_id` values are both non-empty and represent
    /// distinct cryptographic identities (must NEVER be merged by name/IP).
    fn velox_ids_conflict(a: Option<&str>, b: Option<&str>) -> bool {
        match (
            a.map(str::trim).filter(|s| !s.is_empty()),
            b.map(str::trim).filter(|s| !s.is_empty()),
        ) {
            (Some(va), Some(vb)) => !va.eq_ignore_ascii_case(vb),
            _ => false,
        }
    }

    fn build_unified_combo_entries(
        friends: &[FriendEntry],
        online_friend_ids: &HashSet<String>,
        discovered_velox: &[DiscoveredNamePeer],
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
        let mut dedup_remote: Vec<(bool, FriendEntry, PeerLiveTelemetry)> = Vec::new();
        let mut raw_local_invites: Vec<FriendEntry> = Vec::new();

        for entry in friends {
            if is_local_invite_entry(entry) {
                raw_local_invites.push(entry.clone());
                continue;
            }
            let norm_name = normalize_device_key(&entry.name);
            let matched_live = discovered_velox.iter().find(|dp| {
                if velox_ids_conflict(dp.velox_id.as_deref(), Some(&entry.velox_id)) {
                    return false;
                }
                dp.velox_id
                    .as_deref()
                    .is_some_and(|v| v.eq_ignore_ascii_case(&entry.velox_id))
                    || dp
                        .user_tag
                        .as_deref()
                        .zip(entry.user_tag.as_deref())
                        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                    || entry
                        .tailscale_ip
                        .as_deref()
                        .is_some_and(|ts| ts.eq_ignore_ascii_case(&dp.ip))
                    || entry
                        .lan_ip
                        .as_deref()
                        .is_some_and(|lan| {
                            lan.eq_ignore_ascii_case(&dp.ip)
                                || dp
                                    .lan_ip
                                    .as_deref()
                                    .is_some_and(|dlan| lan.eq_ignore_ascii_case(dlan))
                        })
                    || (!norm_name.is_empty() && normalize_device_key(&dp.name) == norm_name)
            });

            let mut enriched = entry.clone();
            if let Some(dp) = matched_live {
                if let Some(ref dlan) = dp.lan_ip {
                    enriched.lan_ip = Some(dlan.clone());
                } else if !is_ipv4_tailscale_cgnat(&dp.ip) {
                    enriched.lan_ip = Some(dp.ip.clone());
                }
                if is_ipv4_tailscale_cgnat(&dp.ip) {
                    enriched.tailscale_ip = Some(dp.ip.clone());
                }
                if let Some(norm_mac) = dp
                    .mac_address
                    .as_deref()
                    .and_then(velox_core::wol::normalize_mac_address)
                {
                    enriched.mac_address = Some(norm_mac);
                }
            }

            let online_via_ts = enriched
                .tailscale_ip
                .as_deref()
                .is_some_and(|ts| online_ts_ips.contains(ts))
                || (!norm_name.is_empty() && online_ts_names.contains(&norm_name));
            let is_online = matched_live.is_some_and(|dp| dp.online)
                || online_friend_ids.contains(&entry.velox_id)
                || online_via_ts;

            let mut incoming_tel = PeerLiveTelemetry::default();
            if let Some(dp) = matched_live {
                incoming_tel.rtt_ms = dp.rtt_ms;
                incoming_tel.battery_pct = dp.battery_pct.map(|b| b.min(100));
                incoming_tel.battery_charging = dp.charging;
                incoming_tel.network_badge = badge_label_for_ip_str(&dp.ip);
            } else if online_via_ts {
                incoming_tel.network_badge = enriched
                    .tailscale_ip
                    .as_deref()
                    .and_then(badge_label_for_ip_str)
                    .or_else(|| Some("TS".to_owned()));
            }

            let existing_pos = dedup_remote.iter().position(|(_, existing, _)| {
                if velox_ids_conflict(Some(&existing.velox_id), Some(&enriched.velox_id)) {
                    return false;
                }
                existing.velox_id.eq_ignore_ascii_case(&enriched.velox_id)
                    || existing
                        .cert_sha256
                        .eq_ignore_ascii_case(&enriched.cert_sha256)
                    || existing
                        .tailscale_ip
                        .as_deref()
                        .zip(enriched.tailscale_ip.as_deref())
                        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                    || (!norm_name.is_empty()
                        && normalize_device_key(&existing.name) == norm_name)
            });

            if let Some(pos) = existing_pos {
                let (existing_online, existing_entry, existing_tel) = &mut dedup_remote[pos];
                let merged_online = *existing_online || is_online;
                existing_tel.merge_from(&incoming_tel);
                let incoming_better =
                    friend_access_rank(enriched.access) > friend_access_rank(existing_entry.access);
                if incoming_better {
                    let mut promoted = enriched;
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
                    if promoted.mac_address.is_none() {
                        promoted.mac_address = existing_entry.mac_address.clone();
                    }
                    *existing_entry = promoted;
                } else {
                    if existing_entry.lan_ip.is_none() {
                        existing_entry.lan_ip = enriched.lan_ip;
                    }
                    if existing_entry.tailscale_ip.is_none() {
                        existing_entry.tailscale_ip = enriched.tailscale_ip;
                    }
                    if existing_entry.public_endpoint.is_none() {
                        existing_entry.public_endpoint = enriched.public_endpoint;
                    }
                    if existing_entry.signaling_server.is_none() {
                        existing_entry.signaling_server = enriched.signaling_server;
                    }
                    if existing_entry.mac_address.is_none() {
                        existing_entry.mac_address = enriched.mac_address;
                    }
                }
                *existing_online = merged_online;
            } else {
                dedup_remote.push((is_online, enriched, incoming_tel));
            }
        }

        // Collect all identities covered by deduplicated RemoteFriends so neither standalone
        // LocalInvites nor raw LAN/Tailscale peers duplicate an existing saved device.
        let mut unattended_names: HashSet<String> = HashSet::new();
        let mut remote_vid_suffixes: HashSet<String> = HashSet::new();
        let mut remote_user_tags: HashSet<String> = HashSet::new();
        let mut known_ips: HashSet<String> = HashSet::new();
        let mut known_names: HashSet<String> = HashSet::new();

        for (_, entry, _) in &dedup_remote {
            let norm_name = normalize_device_key(&entry.name);
            if !norm_name.is_empty() {
                known_names.insert(norm_name.clone());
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
                known_ips.insert(normalize_device_key(ip));
            }
            if let Some(ip) = entry.lan_ip.as_deref() {
                known_ips.insert(normalize_device_key(ip));
            }
        }

        // 2. Keep only standalone LocalInvites (not paired with a RemoteFriend).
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

        // 3. Sort RemoteFriends (online first, then highest access, then alphabetical).
        let mut remote_friends: Vec<(bool, u8, String, FriendEntry, PeerLiveTelemetry)> =
            dedup_remote
                .into_iter()
                .map(|(online, entry, telemetry)| {
                    let rank = friend_access_rank(entry.access);
                    let sort_name = normalize_device_key(&entry.name);
                    (online, rank, sort_name, entry, telemetry)
                })
                .collect();
        remote_friends.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        local_invites.sort_by_key(|a| normalize_device_key(&a.name));

        // 4. Filter active discovered Velox peers not already covered by a saved RemoteFriend
        //    (NEVER suppressing or merging distinct cryptographic `velox_id` identities!).
        let mut discovered_entries: Vec<DiscoveredNamePeer> = Vec::new();
        for dp in discovered_velox {
            let dp_name_key = normalize_device_key(&dp.name);
            let covered_by_remote = remote_friends.iter().any(|(_, _, _, entry, _)| {
                if velox_ids_conflict(dp.velox_id.as_deref(), Some(&entry.velox_id)) {
                    return false;
                }
                let vid_match = dp
                    .velox_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some_and(|v| v.eq_ignore_ascii_case(entry.velox_id.trim()));
                let tag_match = dp
                    .user_tag
                    .as_deref()
                    .zip(entry.user_tag.as_deref())
                    .is_some_and(|(a, b)| a.trim().eq_ignore_ascii_case(b.trim()));
                let ip_match = entry.tailscale_ip.as_deref().is_some_and(|ts| {
                    ts.eq_ignore_ascii_case(&dp.ip)
                        || dp
                            .lan_ip
                            .as_deref()
                            .is_some_and(|l| ts.eq_ignore_ascii_case(l))
                }) || entry.lan_ip.as_deref().is_some_and(|lan| {
                    lan.eq_ignore_ascii_case(&dp.ip)
                        || dp
                            .lan_ip
                            .as_deref()
                            .is_some_and(|l| lan.eq_ignore_ascii_case(l))
                });
                let name_match =
                    !dp_name_key.is_empty() && normalize_device_key(&entry.name) == dp_name_key;
                vid_match || tag_match || ip_match || name_match
            });
            if covered_by_remote {
                continue;
            }
            let covered_by_discovered = discovered_entries.iter().any(|ex| {
                if velox_ids_conflict(dp.velox_id.as_deref(), ex.velox_id.as_deref()) {
                    return false;
                }
                let vid_match = dp
                    .velox_id
                    .as_deref()
                    .zip(ex.velox_id.as_deref())
                    .is_some_and(|(a, b)| {
                        !a.trim().is_empty() && a.trim().eq_ignore_ascii_case(b.trim())
                    });
                let tag_match = dp
                    .user_tag
                    .as_deref()
                    .zip(ex.user_tag.as_deref())
                    .is_some_and(|(a, b)| a.trim().eq_ignore_ascii_case(b.trim()));
                let ip_match = ex.ip.eq_ignore_ascii_case(&dp.ip)
                    || ex
                        .lan_ip
                        .as_deref()
                        .is_some_and(|l| l.eq_ignore_ascii_case(&dp.ip))
                    || dp.lan_ip.as_deref().is_some_and(|l| {
                        l.eq_ignore_ascii_case(&ex.ip)
                            || ex
                                .lan_ip
                                .as_deref()
                                .is_some_and(|el| l.eq_ignore_ascii_case(el))
                    });
                let name_match =
                    !dp_name_key.is_empty() && normalize_device_key(&ex.name) == dp_name_key;
                vid_match || tag_match || ip_match || name_match
            });
            if covered_by_discovered {
                continue;
            }
            known_ips.insert(normalize_device_key(&dp.ip));
            if let Some(ref l) = dp.lan_ip {
                known_ips.insert(normalize_device_key(l));
            }
            if !dp_name_key.is_empty() {
                known_names.insert(dp_name_key);
            }
            discovered_entries.push(dp.clone());
        }

        // 5. Remaining raw Tailscale peers (non-Velox / offline; hidden in Home unless searched!).
        let filtered_ts_peers: Vec<TailscalePeer> = ts_peers
            .iter()
            .filter(|peer| {
                let ip_key = normalize_device_key(&peer.ip);
                let name_key = normalize_device_key(&peer.name);
                !known_ips.contains(&ip_key)
                    && (name_key.is_empty() || !known_names.contains(&name_key))
            })
            .cloned()
            .collect();

        let mut items = Vec::with_capacity(
            remote_friends.len()
                + local_invites.len()
                + discovered_entries.len()
                + filtered_ts_peers.len(),
        );
        for (online, _, _, entry, telemetry) in remote_friends {
            items.push(ComboEntry::RemoteFriend {
                entry,
                online,
                telemetry,
            });
        }
        for entry in local_invites {
            items.push(ComboEntry::LocalInvite { entry });
        }
        for dp in discovered_entries {
            items.push(ComboEntry::DiscoveredPeer(dp));
        }
        for peer in filtered_ts_peers {
            items.push(ComboEntry::TailscalePeer(peer));
        }
        items
    }

    /// Builds clean Home device cards + Settings guest list.
    ///
    /// Cleanliness filter (v0.17.0):
    /// - Shows ALL saved devices ("I miei dispositivi") matching `search_query`
    /// - Shows discovered network devices ONLY when they are active Velox hosts (`velox_ready && online`)
    ///   OR when the user explicitly typed a non-empty `search_query` matching their name.
    /// - Never clutters Home with offline or non-Velox Tailscale devices!
    fn build_home_cards_and_guests_vm(
        items: &[ComboEntry],
        search_query: &str,
    ) -> (Vec<DeviceCardVm>, Vec<GuestInviteVm>) {
        let has_query = !search_query.trim().is_empty();
        let mut cards = Vec::with_capacity(items.len());
        let mut guests = Vec::new();

        for (idx, item) in items.iter().enumerate() {
            match item {
                ComboEntry::RemoteFriend {
                    entry,
                    online,
                    telemetry,
                } => {
                    if !matches_device_search_query(
                        search_query,
                        &entry.name,
                        entry.user_tag.as_deref(),
                    ) {
                        continue;
                    }
                    let icon = if entry.os.eq_ignore_ascii_case("android") {
                        DeviceIconKind::AndroidPhone
                    } else {
                        DeviceIconKind::WindowsPc
                    };
                    let can_wake = !*online
                        && entry
                            .mac_address
                            .as_deref()
                            .and_then(velox_core::wol::normalize_mac_address)
                            .is_some();
                    cards.push(DeviceCardVm {
                        index: idx,
                        title: entry.name.clone(),
                        icon,
                        online: *online,
                        saved: true,
                        can_wake,
                        latency_ms: telemetry.rtt_ms.map(u32::from),
                        rtt_ms: if *online { telemetry.rtt_ms } else { None },
                        network_badge: if *online {
                            telemetry.network_badge.clone()
                        } else {
                            None
                        },
                        battery_pct: if *online { telemetry.battery_pct } else { None },
                        battery_charging: *online && telemetry.battery_charging,
                        transfer: None,
                    });
                }
                ComboEntry::LocalInvite { entry } => {
                    let access_label = match entry.access {
                        FriendAccess::Unattended => tr("Libero"),
                        FriendAccess::AskApproval => tr("Conferma"),
                        FriendAccess::ViewOnly => tr("Solo vista"),
                    };
                    guests.push(GuestInviteVm {
                        combo_index: idx,
                        name: entry.name.clone(),
                        access_label: access_label.to_owned(),
                    });
                }
                ComboEntry::DiscoveredPeer(peer) => {
                    if !(peer.velox_ready && peer.online) && !has_query {
                        continue;
                    }
                    if !matches_device_search_query(
                        search_query,
                        &peer.name,
                        peer.user_tag.as_deref(),
                    ) {
                        continue;
                    }
                    let icon = if peer.os.eq_ignore_ascii_case("android") {
                        DeviceIconKind::AndroidPhone
                    } else {
                        DeviceIconKind::WindowsPc
                    };
                    let net_badge = if peer.online {
                        badge_label_for_ip_str(&peer.ip)
                    } else {
                        None
                    };
                    cards.push(DeviceCardVm {
                        index: idx,
                        title: peer.name.clone(),
                        icon,
                        online: peer.online,
                        saved: false,
                        can_wake: false,
                        latency_ms: peer.rtt_ms.map(u32::from),
                        rtt_ms: if peer.online { peer.rtt_ms } else { None },
                        network_badge: net_badge,
                        battery_pct: if peer.online {
                            peer.battery_pct.map(|b| b.min(100))
                        } else {
                            None
                        },
                        battery_charging: peer.online && peer.charging,
                        transfer: None,
                    });
                }
                ComboEntry::TailscalePeer(peer) => {
                    // Raw Tailscale devices that did NOT respond to Velox discovery (`velox_ready == false`)
                    // stay hidden on Home unless the user explicitly searches for them by name!
                    if !has_query || !matches_device_search_query(search_query, &peer.name, None) {
                        continue;
                    }
                    let icon = if peer.os.eq_ignore_ascii_case("android") {
                        DeviceIconKind::AndroidPhone
                    } else {
                        DeviceIconKind::WindowsPc
                    };
                    let net_badge = if peer.online {
                        badge_label_for_ip_str(&peer.ip)
                    } else {
                        None
                    };
                    cards.push(DeviceCardVm {
                        index: idx,
                        title: peer.name.clone(),
                        icon,
                        online: peer.online,
                        saved: false,
                        can_wake: false,
                        latency_ms: None,
                        rtt_ms: None,
                        network_badge: net_badge,
                        battery_pct: None,
                        battery_charging: false,
                        transfer: None,
                    });
                }
            }
        }

        // Surface Online devices first, then Saved ("I miei dispositivi") before discovered network peers.
        cards.sort_by_key(|c| (!c.online, !c.saved, c.index));
        (cards, guests)
    }

    /// Returns `Some(UniversalConnectCtaVm)` when the Home search query is a valid Velox URI
    /// (`velox://pair`, `velox://qr`, `velox://friend`) or an explicit 8-char global access code
    /// (`XXXX-XXXX`, digits, or ALL-CAPS), without hijacking normal 8-letter names like `"Computer"`.
    fn resolve_universal_connect_cta(search_query: &str) -> Option<UniversalConnectCtaVm> {
        match parse_home_search_connect_input(search_query)? {
            UniversalConnectTarget::PairUri(p) => Some(UniversalConnectCtaVm {
                title: tr("Connetti da Link Velox").to_owned(),
                subtitle: pick(
                    format!(
                        "{}:{} · Premi Invio o clicca per connetterti subito",
                        p.host, p.port
                    ),
                    format!(
                        "{}:{} · Press Enter or click to connect now",
                        p.host, p.port
                    ),
                ),
                button_label: tr("Connetti da Link").to_owned(),
            }),
            UniversalConnectTarget::QrUri(q) => Some(UniversalConnectCtaVm {
                title: pick(
                    format!("Connetti a {} da Link QR", q.name),
                    format!("Connect to {} via QR Link", q.name),
                ),
                subtitle: tr("Premi Invio o clicca per avviare subito la sessione").to_owned(),
                button_label: tr("Connetti da Link").to_owned(),
            }),
            UniversalConnectTarget::FriendCode(f) => Some(UniversalConnectCtaVm {
                title: pick(
                    format!("Connetti a {} da Codice Amico", f.name),
                    format!("Connect to {} via Friend Code", f.name),
                ),
                subtitle: tr("Premi Invio o clicca per avviare subito la sessione").to_owned(),
                button_label: tr("Connetti da Link").to_owned(),
            }),
            UniversalConnectTarget::AccessCode(code) => Some(UniversalConnectCtaVm {
                title: pick(
                    format!("Connetti con Codice {code}"),
                    format!("Connect with Code {code}"),
                ),
                subtitle: tr("Risoluzione E2E globale (LAN, Tailscale o Internet)").to_owned(),
                button_label: tr("Connetti").to_owned(),
            }),
        }
    }

    /// Returns `Some(canonical_tag)` when the Home search query is a valid `Username#12345` tag,
    /// is not the user's own tag, and no saved friend or visible discovered peer already matches that tag.
    fn resolve_direct_tag_search_cta(
        search_query: &str,
        items: &[ComboEntry],
        own_tag: Option<&str>,
    ) -> Option<String> {
        let (u, c) = parse_user_tag(search_query)?;
        let canonical = format_user_tag(&u, &c);
        if own_tag.is_some_and(|own| own.eq_ignore_ascii_case(&canonical)) {
            return None;
        }
        let already_present = items.iter().any(|item| match item {
            ComboEntry::RemoteFriend { entry, .. } => entry
                .user_tag
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(&canonical)),
            ComboEntry::DiscoveredPeer(peer) => peer
                .user_tag
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(&canonical)),
            _ => false,
        });
        if already_present {
            None
        } else {
            Some(canonical)
        }
    }

    const fn codec_arg_from_combo_index(idx: i32) -> &'static str {
        match idx {
            1 => "hevc",
            2 => "av1",
            _ => "h264",
        }
    }

    fn normalize_codec_arg(codec: &str) -> &'static str {
        if codec.eq_ignore_ascii_case("av1") || codec.eq_ignore_ascii_case("av01") {
            "av1"
        } else if codec.eq_ignore_ascii_case("hevc") || codec.eq_ignore_ascii_case("h265") {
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
                return Err(tr("Non puoi aggiungere te stesso agli amici.").to_owned());
            }
            return Ok(AddFriendInput::UserTag(canonical));
        }
        if starts_with_ignore_ascii_case(trimmed, "velox://friend?") {
            return decode_friend_code(trimmed)
                .map(|entry| AddFriendInput::FriendCode(Box::new(entry)))
                .map_err(|err| {
                    pick(
                        format!("Codice non valido: {err}"),
                        format!("Invalid code: {err}"),
                    )
                });
        }
        if starts_with_ignore_ascii_case(trimmed, "velox://pair") {
            return Err(tr(
                "Link rapido (velox://pair): usa 'Connessione manuale (IP / Link / PIN)' in Avanzate.",
            )
            .to_owned());
        }
        Err(
            tr("Inserisci un tag valido (es. Nome#12345) oppure un link velox://friend?...")
                .to_owned(),
        )
    }

    fn with_locked_friends_store<T>(
        store_lock: &std::sync::RwLock<FriendsStore>,
        f: impl FnOnce(&mut FriendsStore) -> Result<T, String>,
    ) -> Result<T, String> {
        crate::service::with_friends_store_lock(|| {
            let mut store = store_lock
                .write()
                .map_err(|_| tr("lock friends_store fallito").to_owned())?;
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

    fn rename_and_save_friend(
        store: &mut FriendsStore,
        velox_id: &str,
        new_name: &str,
        friends_path: &Path,
    ) -> Result<bool, String> {
        let clean = sanitize_device_name(new_name);
        if clean.is_empty() {
            return Err(tr("Inserisci un nome valido.").to_owned());
        }
        crate::service::with_friends_store_lock(|| {
            let mut staged = if friends_path.is_file() {
                FriendsStore::load(friends_path)
            } else {
                store.clone()
            };
            let mut updated = false;
            if let Some(entry) = staged
                .entries
                .iter_mut()
                .find(|e| e.velox_id.eq_ignore_ascii_case(velox_id))
            {
                entry.name = clean.clone();
                entry.validate()?;
                updated = true;
            }
            if updated {
                staged
                    .save(friends_path)
                    .map_err(|e| format_config_write_error(&e))?;
                apply_shared_secret_acl_if_needed(friends_path);
                *store = staged;
            }
            Ok(updated)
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
        if settings.client_chroma_mode == velox_core::protocol::ChromaMode::Sharp444 {
            args.push("--chroma".to_owned());
            args.push("444".to_owned());
        }
        if let Some(ref relay) = settings.relay_server {
            if !relay.trim().is_empty() {
                args.push("--relay".to_owned());
                args.push(relay.trim().to_owned());
            }
        }
        args.push("--lang".to_owned());
        args.push(settings.ui_language.as_code().to_owned());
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
            || lower.contains("0x80070005")
            || lower.contains("permission denied")
            || lower.contains("access is denied")
            || lower.contains("accesso negato")
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum QuickCommandAction {
        OpenQr,
        OpenActivity,
        OpenDrop,
        StartQrShareFile,
        CycleThemeMode,
        ToggleStyleMode,
        ConnectDeviceByPrefix(String),
        ToggleAccepting,
        OpenSettings,
        RenameThisPc,
        CheckOrApplyUpdate,
        ToggleKvm,
        ConnectTopResult,
    }

    fn parse_quick_command(raw_query: &str) -> QuickCommandAction {
        let trimmed = raw_query.trim();
        if let Some(target) = trimmed.strip_prefix('@') {
            let clean = target.trim();
            if !clean.is_empty() {
                return QuickCommandAction::ConnectDeviceByPrefix(clean.to_owned());
            }
        }
        let lower = trimmed.to_ascii_lowercase();
        let stripped = lower
            .strip_prefix('>')
            .map(str::trim)
            .unwrap_or(lower.as_str());
        match stripped {
            "/qr" | "qr" => QuickCommandAction::OpenQr,
            "/activity" | "activity" | "/attivita" | "attività" => {
                QuickCommandAction::OpenActivity
            }
            "/drop" | "drop" => QuickCommandAction::OpenDrop,
            "/qr-file" | "qr-file" | "qrfile" => QuickCommandAction::StartQrShareFile,
            "/theme" | "theme" | "/tema" | "tema" => QuickCommandAction::CycleThemeMode,
            "/style" | "style" | "/stile" | "stile" => QuickCommandAction::ToggleStyleMode,
            "/pausa" | "pausa" | "/pause" | "pause" => QuickCommandAction::ToggleAccepting,
            "/impostazioni" | "impostazioni" | "/settings" | "settings" => {
                QuickCommandAction::OpenSettings
            }
            "/rinomina" | "rinomina" | "/rename" | "rename" => QuickCommandAction::RenameThisPc,
            "/aggiorna" | "aggiorna" | "/update" | "update" => {
                QuickCommandAction::CheckOrApplyUpdate
            }
            "/kvm" | "kvm" => QuickCommandAction::ToggleKvm,
            _ => QuickCommandAction::ConnectTopResult,
        }
    }

    fn select_top_search_card_index(cards: &[DeviceCardVm]) -> Option<usize> {
        cards
            .iter()
            .find(|c| c.online)
            .or_else(|| cards.first())
            .map(|c| c.index)
    }

    fn next_kvm_edge(edge: KvmEdge) -> KvmEdge {
        match edge {
            KvmEdge::Off => KvmEdge::Right,
            KvmEdge::Right => KvmEdge::Left,
            KvmEdge::Left => KvmEdge::Top,
            KvmEdge::Top => KvmEdge::Bottom,
            KvmEdge::Bottom => KvmEdge::Off,
        }
    }

    fn saved_remote_friends_sorted(store: &FriendsStore) -> Vec<FriendEntry> {
        let mut friends: Vec<FriendEntry> = store
            .entries
            .iter()
            .filter(|e| !is_local_invite_entry(e))
            .cloned()
            .collect();
        friends.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.velox_id.cmp(&b.velox_id))
        });
        friends
    }

    fn next_kvm_target_id(current: Option<&str>, friends: &[FriendEntry]) -> Option<String> {
        if friends.is_empty() {
            return None;
        }
        let Some(cur) = current else {
            return Some(friends[0].velox_id.clone());
        };
        let pos = friends
            .iter()
            .position(|f| f.velox_id.eq_ignore_ascii_case(cur));
        let next_idx = pos.map_or(0, |i| (i + 1) % friends.len());
        Some(friends[next_idx].velox_id.clone())
    }

    fn resolve_valid_kvm_target_id(
        current: Option<&str>,
        friends: &[FriendEntry],
    ) -> Option<String> {
        if let Some(cur) = current {
            if friends.iter().any(|f| f.velox_id.eq_ignore_ascii_case(cur)) {
                return Some(cur.to_owned());
            }
        }
        friends.first().map(|f| f.velox_id.clone())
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
        dst.client_chroma_mode = src.client_chroma_mode;
        dst.client_target_fps = src.client_target_fps;
        dst.kvm_edge = src.kvm_edge;
        dst.kvm_target_velox_id = src.kvm_target_velox_id.clone();
    }

    fn overlay_user_local_settings(dst: &mut VeloxSettings, src: &VeloxSettings) {
        overlay_client_settings(dst, src);
        dst.start_minimized = src.start_minimized;
        dst.close_to_tray = src.close_to_tray;
        dst.ui_language = src.ui_language;
    }

    fn overlay_host_settings(dst: &mut VeloxSettings, src: &VeloxSettings) {
        dst.host_fps = src.host_fps;
        dst.host_max_bitrate_kbps = src.host_max_bitrate_kbps;
        dst.host_resolution_mode = src.host_resolution_mode;
        dst.host_display_index = src.host_display_index;
        dst.host_audio_enabled = src.host_audio_enabled;
        dst.host_audio_exclude_process = src.host_audio_exclude_process.clone();
        dst.host_fec_enabled = src.host_fec_enabled;
        dst.host_max_clients = src.host_max_clients;
        dst.host_privacy_mode_default = src.host_privacy_mode_default;
        dst.relay_server = src.relay_server.clone();
        dst.auto_start_windows = src.auto_start_windows;
        dst.host_allow_public_wan = src.host_allow_public_wan;
        dst.cloud_signaling_enabled = src.cloud_signaling_enabled;
        dst.cloud_signaling_url = src.cloud_signaling_url.clone();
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
                Ok(tr("Impostazioni salvate").to_owned())
            }
            Err(err) if is_permission_denied_error_msg(&err) => {
                if is_host_change {
                    Err(tr(
                        "Servizio protetto: apri Velox come Admin per salvare impostazioni Host",
                    )
                    .to_owned())
                } else if let Some(fb_path) = client_fallback_path {
                    match new_settings.save_atomic(fb_path) {
                        Ok(()) => Ok(tr(
                            "Preferenze Client salvate localmente (per impostazioni Host serve Admin)",
                        )
                        .to_owned()),
                        Err(fb_err) => Err(pick(
                            format!("Errore salvataggio Client: {fb_err}"),
                            format!("Error saving Client settings: {fb_err}"),
                        )),
                    }
                } else {
                    Err(tr(
                        "Servizio protetto: apri Velox come Admin per salvare impostazioni Host",
                    )
                    .to_owned())
                }
            }
            Err(err) => Err(pick(
                format!("Errore salvataggio impostazioni: {err}"),
                format!("Error saving settings: {err}"),
            )),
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

    #[derive(Debug, Clone)]
    struct CloudLaunchContext<'a> {
        cloud_url: &'a str,
        from_velox_id: &'a str,
        target_velox_id: &'a str,
    }

    #[derive(Debug, Clone, Default)]
    struct ViewerExtraEnv {
        cloud_owner_token: Option<String>,
        cloud_punch_secret: Option<String>,
    }

    #[cfg(test)]
    fn build_friend_launch_args(
        entry: &FriendEntry,
        fallback_signaling: Option<&str>,
        profile: &str,
        codec: &str,
        settings: &VeloxSettings,
    ) -> Result<Vec<String>, String> {
        build_friend_launch_args_with_cloud(entry, fallback_signaling, None, profile, codec, settings)
    }

    fn build_friend_launch_args_with_cloud(
        entry: &FriendEntry,
        fallback_signaling: Option<&str>,
        cloud_ctx: Option<CloudLaunchContext<'_>>,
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

        if candidates.is_empty() && signaling.is_none() && cloud_ctx.is_none() {
            return Err(tr("Nessun indirizzo disponibile per questo dispositivo.").to_owned());
        }

        let mut args = Vec::with_capacity(28);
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
        if let Some(cloud) = cloud_ctx {
            args.push("--cloud-url".to_owned());
            args.push(cloud.cloud_url.to_owned());
            args.push("--cloud-from-id".to_owned());
            args.push(cloud.from_velox_id.to_owned());
            args.push("--cloud-target-id".to_owned());
            args.push(cloud.target_velox_id.to_owned());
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

    fn push_formatted_endpoint(endpoints: &mut Vec<String>, raw: &str, port: u16, with_port: bool) {
        let t = raw.trim();
        if t.is_empty() {
            return;
        }
        let ep = if with_port {
            if t.contains(':') && !t.starts_with('[') {
                format!("[{t}]:{port}")
            } else {
                format!("{t}:{port}")
            }
        } else {
            t.to_owned()
        };
        if !endpoints.contains(&ep) {
            endpoints.push(ep);
        }
    }

    fn build_extended_pair_launch_args(
        ext: &ExtendedPairingUri,
        cloud_ctx: Option<CloudLaunchContext<'_>>,
        profile: &str,
        codec: &str,
        settings: &VeloxSettings,
    ) -> Result<Vec<String>, String> {
        let port = if ext.base.port == 0 {
            velox_core::DEFAULT_PORT
        } else {
            ext.base.port
        };
        let mut endpoints: Vec<String> = Vec::with_capacity(4);
        if let Some(ref ts) = ext.tailscale_ip {
            push_formatted_endpoint(&mut endpoints, ts, port, true);
        }
        if let Some(ref lan) = ext.lan_ip {
            push_formatted_endpoint(&mut endpoints, lan, port, true);
        }
        push_formatted_endpoint(&mut endpoints, &ext.base.host, port, true);
        if let Some(ref pub_ep) = ext.public_endpoint {
            push_formatted_endpoint(&mut endpoints, pub_ep, port, false);
        }

        if endpoints.is_empty() && cloud_ctx.is_none() {
            return Err(tr("Link Velox senza alcun indirizzo raggiungibile.").to_owned());
        }

        let mut args = Vec::with_capacity(28);
        if !endpoints.is_empty() {
            args.push("--endpoints".to_owned());
            args.push(endpoints.join(","));
        }
        args.push("--fp".to_owned());
        args.push(ext.base.cert_sha256.clone());
        args.push("--pin".to_owned());
        args.push(ext.base.pairing_code.clone());
        if let Some(cloud) = cloud_ctx {
            args.push("--peer-id".to_owned());
            args.push(cloud.target_velox_id.to_owned());
            args.push("--cloud-url".to_owned());
            args.push(cloud.cloud_url.to_owned());
            args.push("--cloud-from-id".to_owned());
            args.push(cloud.from_velox_id.to_owned());
            args.push("--cloud-target-id".to_owned());
            args.push(cloud.target_velox_id.to_owned());
        }
        args.push("--codec".to_owned());
        args.push(normalize_codec_arg(codec).to_owned());
        args.push("--profile".to_owned());
        args.push(profile.to_owned());
        append_client_settings_args(&mut args, settings);
        Ok(args)
    }

    fn build_qr_launch_args_with_cloud(
        raw_uri: &str,
        pin_raw: &str,
        cloud_ctx: Option<CloudLaunchContext<'_>>,
        profile: &str,
        codec: &str,
        settings: &VeloxSettings,
    ) -> Result<Vec<String>, String> {
        let target = raw_uri.trim();
        if !starts_with_ignore_ascii_case(target, "velox://qr?") {
            return Err(tr("Link QR Velox non valido.").to_owned());
        }
        let mut args = Vec::with_capacity(24);
        args.push("--pair".to_owned());
        args.push(target.to_owned());
        let pin = pin_raw.trim();
        if !pin.is_empty() {
            args.push("--pin".to_owned());
            args.push(pin.to_owned());
        }
        if let Some(cloud) = cloud_ctx {
            args.push("--peer-id".to_owned());
            args.push(cloud.target_velox_id.to_owned());
            args.push("--cloud-url".to_owned());
            args.push(cloud.cloud_url.to_owned());
            args.push("--cloud-from-id".to_owned());
            args.push(cloud.from_velox_id.to_owned());
            args.push("--cloud-target-id".to_owned());
            args.push(cloud.target_velox_id.to_owned());
        }
        args.push("--codec".to_owned());
        args.push(normalize_codec_arg(codec).to_owned());
        args.push("--profile".to_owned());
        args.push(profile.to_owned());
        append_client_settings_args(&mut args, settings);
        Ok(args)
    }

    fn is_valid_live_pairing_code(raw: &str) -> bool {
        let trimmed = raw.trim();
        !trimmed.is_empty()
            && trimmed != "----"
            && trimmed != "---- ----"
            && !trimmed
                .chars()
                .all(|c| c == '-' || c.is_ascii_whitespace())
            && !trimmed.chars().any(char::is_control)
    }

    /// Builds a complete shareable `velox://pair?...` link embedding `lan`, `ts`, `pub` (STUN),
    /// `id` (`VLX-XXXX-XXXX`), `tag`, and `code` for universal 1-click connect across LAN,
    /// Tailscale, and Internet.
    fn build_shareable_pair_link(
        live: &LiveDisplayInfo,
        own_tag: Option<&str>,
    ) -> Result<String, String> {
        if !is_valid_live_pairing_code(&live.pairing_code) {
            return Err(tr("Codice di accesso non ancora pronto.").to_owned());
        }
        let lan_clean = live.lan_ip.trim();
        let is_loopback_lan = lan_clean.is_empty()
            || lan_clean == "127.0.0.1"
            || lan_clean == "::1"
            || lan_clean
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        let lan_opt = (!is_loopback_lan).then(|| lan_clean.to_owned());
        let ts_opt = live
            .tailscale_ip
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let pub_opt = live
            .public_endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let pub_host_port = pub_opt
            .as_deref()
            .and_then(|s| s.parse::<SocketAddr>().ok());
        let primary_host = ts_opt
            .clone()
            .or_else(|| lan_opt.clone())
            .or_else(|| pub_host_port.map(|a| a.ip().to_string()))
            .ok_or_else(|| tr("Indirizzo di rete non ancora pronto.").to_owned())?;
        let primary_port = if ts_opt.is_none() && lan_opt.is_none() {
            pub_host_port.map_or(live.port, |a| a.port())
        } else {
            live.port
        };

        let payload = PairingPayload {
            host: primary_host,
            port: primary_port,
            cert_sha256: live.cert_sha256.clone(),
            pairing_code: live.pairing_code.trim().to_owned(),
        };
        let mut uri = encode_pairing_uri(&payload).map_err(|e| {
            pick(
                format!("Link non disponibile: {e}"),
                format!("Link unavailable: {e}"),
            )
        })?;
        if let Some(ref lan) = lan_opt {
            uri.push_str("&lan=");
            uri.push_str(&percent_encode_query_component(lan));
        }
        if let Some(ref ts) = ts_opt {
            uri.push_str("&ts=");
            uri.push_str(&percent_encode_query_component(ts));
        }
        if let Some(ref pub_ep) = pub_opt {
            uri.push_str("&pub=");
            uri.push_str(&percent_encode_query_component(pub_ep));
        }
        if is_valid_cloud_velox_id(&live.velox_id) {
            let vid_upper = live.velox_id.trim().to_ascii_uppercase();
            uri.push_str("&id=");
            uri.push_str(&percent_encode_query_component(&vid_upper));
        }
        if let Some(tag) = own_tag.map(str::trim).filter(|s| parse_user_tag(s).is_some()) {
            uri.push_str("&tag=");
            uri.push_str(&percent_encode_query_component(tag));
        }
        if let Some(mac) = discover_primary_lan_mac() {
            uri.push_str("&mac=");
            uri.push_str(&percent_encode_query_component(&mac));
        }
        Ok(uri)
    }

    /// Builds the direct-access URI encoded into the Windows Dashboard QR Code.
    ///
    /// Prefers the complete instant-connect `velox://pair?...` link (`code`, `fp`, `lan`, `ts`,
    /// `pub`, `id`, `tag`) so scanning with either the system camera or Velox connects directly
    /// to this PC without manually copying links or codes. Falls back to `velox://qr?...` only
    /// when `build_shareable_pair_link` cannot be built yet (e.g., temporary pairing code not
    /// ready or URI exceeds QR Version 16 capacity).
    fn build_qr_connect_uri(
        live: &LiveDisplayInfo,
        own_tag: Option<&str>,
    ) -> Result<String, String> {
        let resolved_tag = own_tag
            .map(str::trim)
            .filter(|s| parse_user_tag(s).is_some())
            .or_else(|| {
                live.user_tag
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| parse_user_tag(s).is_some())
            });

        if is_valid_live_pairing_code(&live.pairing_code) {
            if let Ok(uri) = build_shareable_pair_link(live, resolved_tag) {
                if uri.len() <= MAX_QR_BYTE_CAPACITY {
                    return Ok(uri);
                }
            }
        }

        let lan_clean = live.lan_ip.trim();
        let is_loopback_lan = lan_clean.is_empty()
            || lan_clean == "127.0.0.1"
            || lan_clean == "::1"
            || lan_clean
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        let effective_lan = (!is_loopback_lan).then(|| lan_clean.to_owned());
        let effective_ts = live
            .tailscale_ip
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let has_public_endpoint = live
            .public_endpoint
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| s.parse::<SocketAddr>().is_ok());

        if effective_lan.is_none() && effective_ts.is_none() {
            if has_public_endpoint {
                return Err(
                    tr("Identità di rete non ancora pronta: riprova tra 2 secondi.").to_owned(),
                );
            }
            return Err(tr(
                "Collega questo PC a Wi-Fi, Ethernet o Tailscale per generare il QR Code.",
            )
            .to_owned());
        }

        let target = QrPairTarget {
            velox_id: live.velox_id.clone(),
            name: live.device_name.clone(),
            cert_sha256: live.cert_sha256.clone(),
            lan_ip: effective_lan,
            tailscale_ip: effective_ts,
            port: live.port,
            user_tag: resolved_tag.map(str::to_owned),
            mac_address: live.mac_address.clone().or_else(discover_primary_lan_mac),
        };
        build_velox_qr_uri(&target).map_err(|_| {
            tr("Identità di rete non ancora pronta: riprova tra 2 secondi.").to_owned()
        })
    }

    /// Appends `&mode=companion` to a live Velox QR URI when doing so stays within
    /// `MAX_QR_BYTE_CAPACITY` (450 bytes, QR Version 16-M), falling back cleanly to the
    /// base URI otherwise. Backward compatible with both `parse_extended_pairing_uri` and
    /// `parse_velox_qr_uri`; Android v0.25.0 detects `mode=companion` to attach directly
    /// in background Companion mode (0% video).
    fn append_companion_mode_param(uri: String) -> String {
        const COMPANION_SUFFIX: &str = "&mode=companion";
        if uri.contains("&mode=") || uri.contains("?mode=") {
            return uri;
        }
        if uri.len() + COMPANION_SUFFIX.len() <= MAX_QR_BYTE_CAPACITY {
            let mut out = String::with_capacity(uri.len() + COMPANION_SUFFIX.len());
            out.push_str(&uri);
            out.push_str(COMPANION_SUFFIX);
            out
        } else {
            uri
        }
    }

    /// Builds the live Phone Link Companion QR URI (`&mode=companion` when within QR capacity).
    ///
    /// Prefers permanent zero-friction mutual pairing (`velox://qr?...&mode=companion`) whenever
    /// a valid LAN or Tailscale IP is available so Android receives the real PC `name` and MAC
    /// (WoL), persists the mutual pair in `friends.json` + `VeloxPrefs` for 24/7 Auto-Link and
    /// `"<Telefono> già abbinato"`, and survives PC reboots / PIN rotations. Falls back to
    /// `build_qr_connect_uri` (`velox://pair?...&mode=companion`) for WAN-only hosts or if
    /// `build_velox_qr_uri` fails.
    fn build_phone_companion_qr_uri(
        live: &LiveDisplayInfo,
        own_tag: Option<&str>,
    ) -> Result<String, String> {
        let resolved_tag = own_tag
            .map(str::trim)
            .filter(|s| parse_user_tag(s).is_some())
            .or_else(|| {
                live.user_tag
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| parse_user_tag(s).is_some())
            });

        let lan_clean = live.lan_ip.trim();
        let is_loopback_lan = lan_clean.is_empty()
            || lan_clean == "127.0.0.1"
            || lan_clean == "::1"
            || lan_clean
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        let effective_lan = (!is_loopback_lan).then(|| lan_clean.to_owned());
        let effective_ts = live
            .tailscale_ip
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        if effective_lan.is_some() || effective_ts.is_some() {
            let target = QrPairTarget {
                velox_id: live.velox_id.clone(),
                name: live.device_name.clone(),
                cert_sha256: live.cert_sha256.clone(),
                lan_ip: effective_lan,
                tailscale_ip: effective_ts,
                port: live.port,
                user_tag: resolved_tag.map(str::to_owned),
                mac_address: live.mac_address.clone(),
            };
            if let Ok(uri) = build_velox_qr_uri(&target) {
                return Ok(append_companion_mode_param(uri));
            }
        }

        build_qr_connect_uri(live, own_tag).map(append_companion_mode_param)
    }

    /// Returns the display name of the first saved Android phone in `combo_items`, if any.
    fn find_paired_phone_name(combo_items: &[ComboEntry]) -> Option<String> {
        combo_items.iter().find_map(|item| match item {
            ComboEntry::RemoteFriend { entry, .. }
                if entry.os.eq_ignore_ascii_case("android") =>
            {
                let name = entry.name.trim();
                (!name.is_empty()).then(|| name.to_owned())
            }
            _ => None,
        })
    }

    /// Resolves the connected phone's real device name, preferring live `PhoneDataV2` /
    /// `PhoneControlV2` state so multi-client sessions (e.g. Laptop KVM + Pixel Companion)
    /// always display the actual phone model in `Telefono` and Hero.
    fn resolve_connected_phone_device_name(
        phone_data_state: Option<&PhoneDataStateIpc>,
        phone_state: Option<&AetherPhoneStateIpc>,
        active_client_name: Option<&str>,
    ) -> String {
        phone_data_state
            .map(|d| d.device_name.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                phone_state
                    .map(|s| s.device_name.trim())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| active_client_name.map(str::trim).filter(|s| !s.is_empty()))
            .map(str::to_owned)
            .unwrap_or_else(|| tr("Telefono").to_owned())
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
            return Err(tr("Identità host non pronta: attendi 2 secondi e riprova.").to_owned());
        }
        let secret = generate_friend_secret().map_err(|e| {
            pick(
                format!("generazione chiave: {e}"),
                format!("key generation failed: {e}"),
            )
        })?;
        let clean_friend_name = {
            let trimmed: String = params
                .friend_name
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect();
            if trimmed.is_empty() {
                pick(
                    format!("Invito #{}", store.entries.len() + 1),
                    format!("Invite #{}", store.entries.len() + 1),
                )
            } else {
                trimmed
            }
        };
        let clean_host_name = {
            let trimmed = sanitize_device_name(params.host_name);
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
            mac_address: discover_primary_lan_mac(),
            inbox_pubkey: None,
        };
        let uri = encode_friend_code(&share_entry).map_err(|e| {
            pick(
                format!("codice invito: {e}"),
                format!("invite code error: {e}"),
            )
        })?;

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
            mac_address: None,
            inbox_pubkey: None,
        };
        upsert_and_save_friend(store, local_guest.clone(), friends_path)?;
        Ok((uri, local_guest))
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

    pub(super) fn dashboard_window_exists() -> bool {
        let class_wide = encode_wide_null(DASHBOARD_CLASS_NAME);
        matches!(
            unsafe { FindWindowW(PCWSTR::from_raw(class_wide.as_ptr()), PCWSTR::null()) },
            Ok(h) if !h.0.is_null()
        )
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
        if existing_ver >= current_ver {
            let _ = unsafe { PostMessageW(hwnd, WM_VELOX_SHOW_DASHBOARD, WPARAM(0), LPARAM(0)) };
            return true;
        }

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

        let _ = unsafe { PostMessageW(hwnd, WM_VELOX_SHOW_DASHBOARD, WPARAM(0), LPARAM(0)) };
        true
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
        font_ui: HFONT,
        font_mono: HFONT,
        brush_input: HBRUSH,
        brush_input_light: HBRUSH,
        custom_icon: Option<HICON>,
    }

    impl DashboardGdi {
        fn make_font(face: &str, size_dip: i32, dpi: u32) -> HFONT {
            let name = encode_wide_null(face);
            let mut face_buf = [0u16; 32];
            let len = name.len().min(face_buf.len());
            face_buf[..len].copy_from_slice(&name[..len]);
            unsafe {
                CreateFontW(
                    -scale_px(size_dip, dpi),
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
                )
            }
        }

        fn new(dpi: u32) -> Self {
            unsafe {
                Self {
                    font_ui: Self::make_font("Segoe UI", 14, dpi),
                    font_mono: Self::make_font("Consolas", 13, dpi),
                    brush_input: CreateSolidBrush(COL_INPUT_BG),
                    brush_input_light: CreateSolidBrush(COL_INPUT_BG_LIGHT),
                    custom_icon: create_velox_icon(),
                }
            }
        }

        /// Replaces DPI-scaled fonts and returns the previous `(font_ui, font_mono)` handles so
        /// callers can rebind any child controls with `WM_SETFONT` before calling `DeleteObject`.
        fn replace_fonts_for_dpi(&mut self, dpi: u32) -> (HFONT, HFONT) {
            let new_ui = Self::make_font("Segoe UI", 14, dpi);
            let new_mono = Self::make_font("Consolas", 13, dpi);
            let old_ui = std::mem::replace(&mut self.font_ui, new_ui);
            let old_mono = std::mem::replace(&mut self.font_mono, new_mono);
            (old_ui, old_mono)
        }
    }

    impl Drop for DashboardGdi {
        fn drop(&mut self) {
            unsafe {
                for obj in [
                    HGDIOBJ(self.font_ui.0),
                    HGDIOBJ(self.font_mono.0),
                    HGDIOBJ(self.brush_input.0),
                    HGDIOBJ(self.brush_input_light.0),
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
        discovered_velox_peers: Vec<DiscoveredNamePeer>,
        online_friend_ids: HashSet<String>,
        manual_trigger: bool,
    }

    #[derive(Clone, PartialEq, Eq)]
    struct LiveDisplayInfo {
        velox_id: String,
        user_tag: Option<String>,
        device_name: String,
        host_accepting_connections: bool,
        cert_sha256: String,
        lan_ip: String,
        tailscale_ip: Option<String>,
        public_endpoint: Option<String>,
        mac_address: Option<String>,
        signaling_server: Option<String>,
        port: u16,
        pairing_code: String,
        pairing_uri: String,
        tailscale_uri: Option<String>,
        running_as_system: bool,
        service_online: bool,
        active_client: Option<crate::session_badge::RemoteSessionBadgeInfo>,
        active_client_rtt_ms: Option<u16>,
        active_client_battery_pct: Option<u8>,
        active_client_charging: bool,
        active_client_network_kind: Option<String>,
    }

    impl LiveDisplayInfo {
        fn from_config(config: &TrayConfig, settings: &VeloxSettings) -> Self {
            let snap = config
                .network_snapshot
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let device_name = config
                .active_device_name
                .read()
                .ok()
                .map(|g| g.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| settings.effective_device_name(&config.host_name));
            Self {
                velox_id: config.velox_id.clone(),
                user_tag: config
                    .active_user_tag
                    .read()
                    .ok()
                    .and_then(|g| g.clone())
                    .or_else(|| config.initial_user_tag.clone()),
                device_name,
                host_accepting_connections: settings.host_accepting_connections,
                cert_sha256: config.cert_sha256.clone(),
                lan_ip: if snap.lan_ip.is_empty() {
                    config.lan_ip.clone()
                } else {
                    snap.lan_ip
                },
                tailscale_ip: snap.tailscale_ip.or_else(|| config.tailscale_ip.clone()),
                public_endpoint: snap.public_endpoint,
                mac_address: discover_primary_lan_mac(),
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
                active_client_rtt_ms: None,
                active_client_battery_pct: None,
                active_client_charging: false,
                active_client_network_kind: None,
            }
        }
    }

    struct FriendRequestUiResult {
        message: String,
        is_err: bool,
        added_velox_id: Option<String>,
        auto_connect: bool,
    }

    fn file_mtime_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.len(), meta.modified().ok()?))
    }

    #[derive(Debug, Clone)]
    struct CodeConnectLaunch {
        label: String,
        args: Vec<String>,
        extra_env: ViewerExtraEnv,
    }

    #[derive(Debug, Clone)]
    struct CardTransferState {
        is_ipc_host_push: bool,
        vm: CardTransferVm,
        clear_at: Option<Instant>,
    }

    #[derive(Debug, Clone)]
    struct CardTransferUpdate {
        target_key: String,
        vm: CardTransferVm,
        feedback: Option<(String, bool)>,
    }

    type CardPickerResultSlot = Arc<Mutex<Option<(ComboEntry, Vec<PathBuf>)>>>;
    type NowPlayingCacheSlot =
        Arc<Mutex<(Option<velox_core::AetherMediaPlaybackState>, Option<Instant>)>>;

    /// RAII guard guaranteeing `DragFinish(hdrop)` is always invoked on `WM_DROPFILES`.
    struct DropHandleGuard(HDROP);

    impl Drop for DropHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: Matches Windows `WM_DROPFILES` handle ownership contract.
                unsafe { DragFinish(self.0) };
            }
        }
    }

    type QrShareReadySlot = Arc<Mutex<Option<(u64, Result<ActiveQrShareHandle, String>)>>>;
    type WebPortalReadySlot = Arc<Mutex<Option<(u64, Result<Arc<WebPortalSession>, String>)>>>;

    struct ActiveQrShareHandle {
        title: String,
        is_file: bool,
        session: Arc<QrShareSession>,
    }

    #[derive(Debug, Clone)]
    struct FileActivityRecord {
        id: String,
        file_name: String,
        size_bytes: u64,
        peer_device: String,
        incoming: bool,
        timestamp_unix: u64,
    }

    #[derive(Debug, Clone, Copy, Default)]
    struct BatteryAlertState {
        low_alerted: bool,
        full_alerted: bool,
    }

    struct DashboardState {
        canvas_w: f32,
        canvas_h: f32,
        is_maximized: bool,
        system_is_light: bool,
        combo_items: Vec<ComboEntry>,
        tailscale_peers: Vec<TailscalePeer>,
        discovered_velox_peers: Vec<DiscoveredNamePeer>,
        online_friend_ids: HashSet<String>,
        pending_cloud_requests: Vec<PendingCloudFriendRequest>,
        alerted_cloud_request_ids: HashSet<String>,
        last_pending_fr_stamp: Option<(u64, std::time::SystemTime)>,
        cloud_search_results: Vec<CloudPeerSummary>,
        cloud_search_loading: bool,
        cloud_search_seq: u64,
        search_query: String,
        search_focused: bool,
        suppress_search_change: bool,
        last_search_layout: Option<(i32, bool)>,
        last_search_visible: Option<bool>,
        activity_filter: ActivityFilter,
        activity_query: String,
        activity_search_focused: bool,
        suppress_activity_search_change: bool,
        last_activity_search_layout: Option<(i32, bool)>,
        last_activity_search_visible: Option<bool>,
        activity_scroll_y: f32,
        activity_feedback: String,
        activity_feedback_is_err: bool,
        file_activity_log: Vec<FileActivityRecord>,
        drop_store: DropStore,
        drop_input_text: String,
        drop_input_focused: bool,
        suppress_drop_input_change: bool,
        last_drop_input_layout: Option<(i32, i32)>,
        last_drop_input_visible: Option<bool>,
        drop_scroll_y: f32,
        drop_feedback: String,
        drop_feedback_is_err: bool,
        last_drop_inbox_stamp: Option<(u64, std::time::SystemTime)>,
        last_drop_history_stamp: Option<(u64, std::time::SystemTime)>,
        unread_drop_count: usize,
        qr_code: Option<QrCode>,
        qr_error: Option<String>,
        last_qr_uri: Option<String>,
        phone_link_qr_code: Option<QrCode>,
        phone_link_qr_error: Option<String>,
        last_phone_link_qr_uri: Option<String>,
        qr_feedback: String,
        qr_feedback_is_err: bool,
        active_qr_share: Option<ActiveQrShareHandle>,
        active_web_portal: Option<Arc<WebPortalSession>>,
        web_portal_error: Option<String>,
        web_portal_last_clients: u32,
        share_scroll_y: f32,
        phone_sub_tab: PhoneSubTab,
        phone_data_state: Option<PhoneDataStateIpc>,
        last_phone_data_ipc_stamp: Option<(u64, std::time::SystemTime)>,
        phone_selected_thread_id: Option<String>,
        phone_sms_input_text: String,
        phone_sms_input_focused: bool,
        suppress_phone_sms_change: bool,
        last_phone_sms_layout: Option<(i32, i32)>,
        last_phone_sms_visible: Option<bool>,
        phone_photos_scroll_y: f32,
        phone_sms_threads_scroll_y: f32,
        phone_sms_messages_scroll_y: f32,
        phone_contacts_scroll_y: f32,
        phone_feedback: String,
        phone_feedback_is_err: bool,
        phone_backup_queue: Vec<String>,
        phone_backup_active_id: Option<String>,
        phone_req_seq: u64,
        drag_hover_card_index: Option<usize>,
        pending_approval: Option<PendingApprovalRequest>,
        last_decided_approval_id: Option<String>,
        selected_quality: usize, // 0 = Fluido, 1 = Bilanciato, 2 = Nitido
        selected_codec: usize,   // 0 = H.264, 1 = HEVC, 2 = AV1
        optional_drivers_status: String,
        grid_scroll_y: f32,
        clipboard_sub_tab: ClipboardSubTab,
        clipboard_history: ClipboardHistory,
        clipboard_scroll_y: f32,
        notifications_scroll_y: f32,
        clipboard_feedback: String,
        clipboard_feedback_is_err: bool,
        last_clipboard_ipc_stamp: Option<(u64, std::time::SystemTime)>,
        last_self_copied_clip: Option<(String, Instant)>,
        had_active_clients_for_clipboard: bool,
        bridged_notifications: Vec<IpcBridgedNotification>,
        last_notifications_ipc_stamp: Option<(u64, std::time::SystemTime)>,
        seen_notification_ids: HashSet<String>,
        dismissed_notification_ids: HashSet<String>,
        last_notification_balloon_at: Option<Instant>,
        phone_state: Option<AetherPhoneStateIpc>,
        last_phone_state_ipc_stamp: Option<(u64, std::time::SystemTime)>,
        phone_ringing_local: bool,
        phone_ringing_since: Option<Instant>,
        last_otp_toast_stamp: Option<(u64, std::time::SystemTime)>,
        battery_alert_states: HashMap<String, BatteryAlertState>,
        explorer_context_menu_installed: bool,
        rezume_items: Vec<IpcRezumeItem>,
        last_rezume_ipc_stamp: Option<(u64, std::time::SystemTime)>,
        had_active_clients_for_aether_inbox: bool,
        card_transfers: HashMap<String, CardTransferState>,
        ipc_file_push_active: bool,
        ipc_file_push_target_key: Option<String>,
        ipc_file_push_started_at: Option<Instant>,
        ipc_file_push_cancel_at: Option<Instant>,
        last_now_playing_poll: Option<Instant>,
        now_playing_was_active: bool,
        settings_scroll_y: f32,
        show_advanced_settings: bool,
        hovered: Option<DashboardHit>,
        pressed: Option<DashboardHit>,
        mouse_tracked: bool,
        live: LiveDisplayInfo,
        saved_access_key: Option<String>,
        edited_tag_guard: Option<(String, Instant)>,
        edited_name_guard: Option<(String, Instant)>,
        edited_accepting_guard: Option<(bool, Instant)>,
        last_wol_sent: Option<Instant>,
        last_friends_stamp: Option<(u64, std::time::SystemTime)>,
        last_settings_stamp: Option<(u64, std::time::SystemTime)>,
        last_fallback_settings_stamp: Option<(u64, std::time::SystemTime)>,
        active_view: NavView,
        settings: VeloxSettings,
        settings_feedback: String,
        settings_feedback_is_err: bool,
        window_was_visible_active: bool,
        last_auto_peer_refresh: Instant,
        hidden_timer_ticks: u32,
        last_non_off_kvm_edge: KvmEdge,
        anim: UiAnimState,
        anim_timer_active: bool,
        last_synced_active_client: Option<String>,
        last_synced_feedback: (String, bool),
        last_synced_kvm_status: String,
    }

    type CloudSearchSlot = Arc<Mutex<Option<(u64, Vec<CloudPeerSummary>)>>>;
    type KvmActiveKey = (KvmEdge, String, u16, u16, bool);

    struct DashboardContext {
        config: TrayConfig,
        dpi: Cell<u32>,
        dwm_backdrop_active: bool,
        clipboard_listener_registered: Cell<bool>,
        hinstance: HINSTANCE,
        edit_search: HWND,
        edit_activity_search: HWND,
        edit_drop_input: HWND,
        edit_phone_sms: HWND,
        hwnd_slot: Arc<AtomicIsize>,
        connected_client: Arc<Mutex<Option<String>>>,
        connected_session: Arc<Mutex<Option<crate::session_badge::RemoteSessionBadgeInfo>>>,
        session_badge: RefCell<Option<crate::session_badge::HostSessionBadgeWindow>>,
        kvm_controller: RefCell<Option<crate::kvm::EdgeKvmController>>,
        kvm_active_key: RefCell<Option<KvmActiveKey>>,
        kvm_status_text: Arc<Mutex<String>>,
        notchie_controller: RefCell<Option<crate::notchie::NotchieController>>,
        notchie_action_queue: Arc<Mutex<Vec<crate::notchie::NotchieAction>>>,
        last_notchie_snapshot: RefCell<Option<crate::notchie::NotchieSnapshot>>,
        notchie_hotkey_registered: Cell<bool>,
        client_feedback: Arc<Mutex<ClientFeedbackState>>,
        update_ui: Arc<Mutex<UpdateUiState>>,
        peer_refresh_state: Arc<Mutex<PeerRefreshState>>,
        peer_refresh_in_flight: Arc<AtomicBool>,
        friend_req_in_flight: Arc<AtomicBool>,
        friend_req_progress: Arc<Mutex<Option<String>>>,
        friend_req_result: Arc<Mutex<Option<FriendRequestUiResult>>>,
        cloud_search_slot: CloudSearchSlot,
        cloud_fresp_in_flight: Arc<AtomicBool>,
        cloud_fresp_result: Arc<Mutex<Option<(String, bool)>>>,
        code_connect_in_flight: Arc<AtomicBool>,
        code_connect_result: Arc<Mutex<Option<Result<CodeConnectLaunch, String>>>>,
        cloud_registered_target: Arc<Mutex<Option<(String, String)>>>,
        card_transfer_updates: Arc<Mutex<Vec<CardTransferUpdate>>>,
        card_transfer_cancels: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
        file_picker_in_flight: Arc<AtomicBool>,
        card_picker_result: CardPickerResultSlot,
        drop_picker_result: Arc<Mutex<Option<Vec<PathBuf>>>>,
        qr_share_picker_result: Arc<Mutex<Option<PathBuf>>>,
        qr_share_ready_slot: QrShareReadySlot,
        qr_share_start_in_flight: Arc<AtomicBool>,
        qr_share_gen: Arc<AtomicU64>,
        web_portal_ready_slot: WebPortalReadySlot,
        web_portal_start_in_flight: Arc<AtomicBool>,
        web_portal_gen: Arc<AtomicU64>,
        web_portal_device_name: Arc<std::sync::RwLock<String>>,
        now_playing_poll_in_flight: Arc<AtomicBool>,
        now_playing_enabled: Arc<AtomicBool>,
        last_published_now_playing: NowPlayingCacheSlot,
        gdi: RefCell<DashboardGdi>,
        d2d: RefCell<Option<D2dUiRenderer>>,
        hits: RefCell<Vec<HitRegion<DashboardHit>>>,
        modal_open: Cell<bool>,
        modal_open_atomic: Arc<AtomicBool>,
        state: RefCell<DashboardState>,
    }

    struct ModalOpenGuard<'a> {
        flag: &'a Cell<bool>,
        atomic: &'a AtomicBool,
    }

    impl<'a> ModalOpenGuard<'a> {
        fn try_enter(flag: &'a Cell<bool>, atomic: &'a AtomicBool) -> Option<Self> {
            if flag.get() {
                return None;
            }
            flag.set(true);
            atomic.store(true, Ordering::Release);
            Some(Self { flag, atomic })
        }
    }

    impl Drop for ModalOpenGuard<'_> {
        fn drop(&mut self) {
            self.flag.set(false);
            self.atomic.store(false, Ordering::Release);
        }
    }

    fn dip_box_contains((x, y, w, h): (i32, i32, i32, i32), dx: f32, dy: f32) -> bool {
        DipRect::new(x as f32, y as f32, w as f32, h as f32).contains(dx, dy)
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

    fn format_tray_tooltip(accepting: bool) -> String {
        let status = if accepting {
            tr("Pronto")
        } else {
            tr("In pausa")
        };
        format!("{WINDOW_TITLE} — {status}")
    }

    unsafe fn update_tray_tooltip(hwnd: HWND, accepting: bool) {
        if hwnd.0.is_null() {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_TIP,
            ..NOTIFYICONDATAW::default()
        };
        let tooltip = encode_wide_null(&format_tray_tooltip(accepting));
        let copy_len = tooltip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tooltip[..copy_len]);
        if let Some(last) = nid.szTip.last_mut() {
            *last = 0;
        }
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }

    const NOTIFICATION_BALLOON_COOLDOWN: Duration = Duration::from_secs(3);
    const MAX_SEEN_NOTIFICATION_IDS: usize = 256;

    fn sanitize_single_line_ui_text(raw: &str, max_chars: usize) -> String {
        let mut cleaned = String::new();
        let mut last_was_space = false;
        for ch in raw.chars() {
            let is_bidi = matches!(
                ch,
                '\u{061C}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
            );
            if ch.is_control() || is_bidi {
                continue;
            }
            if ch.is_whitespace() {
                if !cleaned.is_empty() && !last_was_space {
                    cleaned.push(' ');
                    last_was_space = true;
                }
            } else {
                cleaned.push(ch);
                last_was_space = false;
            }
        }
        let trimmed = cleaned.trim();
        let mut out = String::new();
        for (idx, ch) in trimmed.chars().enumerate() {
            if idx >= max_chars {
                out.push('…');
                break;
            }
            out.push(ch);
        }
        out
    }

    fn truncate_utf8_bytes(raw: &str, max_bytes: usize) -> String {
        if raw.len() <= max_bytes {
            return raw.to_owned();
        }
        let mut end = max_bytes;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        raw[..end].to_owned()
    }

    fn sanitize_multiline_payload(raw: &str, max_bytes: usize) -> String {
        let filtered: String = raw
            .chars()
            .filter(|ch| {
                let is_bidi = matches!(
                    *ch,
                    '\u{061C}'
                        | '\u{200E}'
                        | '\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                );
                !is_bidi && (!ch.is_control() || matches!(*ch, '\n' | '\r' | '\t'))
            })
            .collect();
        truncate_utf8_bytes(&filtered, max_bytes)
    }

    fn derive_rezume_url_title(safe_url: &str) -> String {
        let without_scheme = safe_url
            .strip_prefix("https://")
            .or_else(|| safe_url.strip_prefix("http://"))
            .unwrap_or(safe_url);
        let clean = sanitize_single_line_ui_text(without_scheme, 48);
        let candidate = if clean.is_empty() {
            "Link".to_owned()
        } else {
            clean
        };
        truncate_utf8_bytes(&candidate, 120)
    }

    fn build_ipc_rezume_item_from_clip(
        entry_id: u64,
        text: &str,
        device_name: &str,
        now_unix: u64,
    ) -> Result<IpcRezumeItem, &'static str> {
        let source_clean = sanitize_single_line_ui_text(device_name, 48);
        let source_device = truncate_utf8_bytes(
            if source_clean.is_empty() {
                "Windows PC"
            } else {
                &source_clean
            },
            64,
        );
        let handoff_id = format!("rz-{now_unix}-{entry_id}");
        if let Ok(safe_url) = validate_safe_http_url(text) {
            return Ok(IpcRezumeItem {
                handoff_id,
                kind: AetherRezumeKind::Url,
                title: derive_rezume_url_title(&safe_url),
                payload: safe_url,
                position_secs: None,
                source_device,
            });
        }
        let payload = sanitize_multiline_payload(text.trim(), 4096);
        if payload.is_empty() {
            return Err("empty clipboard entry");
        }
        let preview_title = sanitize_single_line_ui_text(&payload, 48);
        let title = truncate_utf8_bytes(
            if preview_title.is_empty() {
                tr("Appunto")
            } else {
                &preview_title
            },
            120,
        );
        Ok(IpcRezumeItem {
            handoff_id,
            kind: AetherRezumeKind::TextNote,
            title,
            payload,
            position_secs: None,
            source_device,
        })
    }

    fn build_notification_balloon_strings(notif: &IpcBridgedNotification) -> (String, String) {
        let app = sanitize_single_line_ui_text(&notif.app_name, 36);
        let title_hdr = if app.is_empty() {
            format!("{} · Velox", tr("Notifica Android"))
        } else {
            format!("{app} · Velox")
        };
        let n_title = sanitize_single_line_ui_text(&notif.title, 72);
        let n_body = sanitize_single_line_ui_text(&notif.body, 140);
        let body_txt = match (n_title.is_empty(), n_body.is_empty()) {
            (false, false) => format!("{n_title}: {n_body}"),
            (false, true) => n_title,
            (true, false) => n_body,
            (true, true) => tr("Nuova notifica dal telefono").to_owned(),
        };
        (
            sanitize_single_line_ui_text(&title_hdr, 58),
            sanitize_single_line_ui_text(&body_txt, 196),
        )
    }

    fn should_emit_notification_balloon(
        window_visible_active: bool,
        active_view: NavView,
        clipboard_sub_tab: ClipboardSubTab,
        last_balloon_at: Option<Instant>,
        now: Instant,
    ) -> bool {
        if window_visible_active
            && active_view == NavView::Clipboard
            && clipboard_sub_tab == ClipboardSubTab::Notifications
        {
            return false;
        }
        last_balloon_at.is_none_or(|t| now.saturating_duration_since(t) >= NOTIFICATION_BALLOON_COOLDOWN)
    }

    unsafe fn show_tray_notification_balloon(hwnd: HWND, title: &str, body: &str) {
        if hwnd.0.is_null() {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO | NIIF_NOSOUND,
            ..NOTIFYICONDATAW::default()
        };
        let title_w = encode_wide_null(title);
        let tlen = title_w.len().min(nid.szInfoTitle.len());
        nid.szInfoTitle[..tlen].copy_from_slice(&title_w[..tlen]);
        if let Some(last) = nid.szInfoTitle.last_mut() {
            *last = 0;
        }
        let body_w = encode_wide_null(body);
        let blen = body_w.len().min(nid.szInfo.len());
        nid.szInfo[..blen].copy_from_slice(&body_w[..blen]);
        if let Some(last) = nid.szInfo.last_mut() {
            *last = 0;
        }
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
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

    fn probe_optional_drivers_status_line() -> String {
        let vdd_label = if crate::display_mgr::has_virtual_display_driver() {
            tr("Rilevato")
        } else {
            tr("Non installato")
        };
        let vigem_label = if crate::input::gamepad::is_vigem_available() {
            tr("Attivo")
        } else {
            tr("Non installato")
        };
        format!("Virtual Display: {vdd_label} · ViGEm Gamepad: {vigem_label}")
    }

    fn current_active_clients(ctx: &DashboardContext) -> (usize, Vec<String>) {
        if let Ok(guard) = ctx.connected_session.lock() {
            if let Some(ref info) = *guard {
                let count = usize::from(info.connected_count).max(info.client_names.len().max(1));
                let names = if info.client_names.is_empty() {
                    vec![info.client_name.clone()]
                } else {
                    info.client_names.clone()
                };
                return (count, names);
            }
        }
        if let Ok(guard) = ctx.connected_client.lock() {
            if let Some(ref name) = *guard {
                if !name.trim().is_empty() {
                    return (1, vec![name.clone()]);
                }
            }
        }
        if let Ok(st) = ctx.state.try_borrow() {
            if let Some(ref info) = st.live.active_client {
                let count = usize::from(info.connected_count).max(info.client_names.len().max(1));
                let names = if info.client_names.is_empty() {
                    vec![info.client_name.clone()]
                } else {
                    info.client_names.clone()
                };
                return (count, names);
            }
        }
        (0, Vec::new())
    }

    fn find_matching_active_client_name(
        ctx: &DashboardContext,
        candidate_title: &str,
    ) -> Option<String> {
        let ct = candidate_title.trim();
        if ct.is_empty() {
            return None;
        }
        let (_, names) = current_active_clients(ctx);
        names
            .into_iter()
            .find(|n| !n.trim().is_empty() && n.trim().eq_ignore_ascii_case(ct))
    }

    fn resolve_targeted_disconnect_for_card_names(
        active_names: &[String],
        phone_state: Option<&AetherPhoneStateIpc>,
        phone_data_state: Option<&PhoneDataStateIpc>,
        card_title: &str,
        is_mobile: bool,
    ) -> Option<crate::service::IpcKickClientRequest> {
        let ct = card_title.trim();
        if ct.is_empty() {
            return None;
        }
        let phone_match = phone_state
            .and_then(|ps| {
                let name = ps.device_name.trim();
                (!name.is_empty() && peer_name_matches_active(name, ct))
                    .then(|| (Some(ps.client_id).filter(|&id| id > 0), name.to_owned()))
            })
            .or_else(|| {
                phone_data_state.and_then(|pd| {
                    let name = pd.device_name.trim();
                    (!name.is_empty() && peer_name_matches_active(name, ct))
                        .then(|| (Some(pd.client_id).filter(|&id| id > 0), name.to_owned()))
                })
            });

        if let Some(matched_name) = active_names
            .iter()
            .find(|n| peer_name_matches_active(n, ct))
            .map(|n| n.trim().to_owned())
        {
            return Some(crate::service::IpcKickClientRequest {
                target_client_id: phone_match.as_ref().and_then(|(cid, _)| *cid),
                target_client_name: Some(matched_name),
            });
        }

        if is_mobile {
            if let Some((cid, matched_name)) = phone_match {
                return Some(crate::service::IpcKickClientRequest {
                    target_client_id: cid,
                    target_client_name: Some(matched_name),
                });
            }
        }

        None
    }

    fn resolve_card_disconnect_target(
        ctx: &DashboardContext,
        card_title: &str,
        is_mobile: bool,
    ) -> Option<crate::service::IpcKickClientRequest> {
        let (_, active_names) = current_active_clients(ctx);
        let st = ctx.state.borrow();
        resolve_targeted_disconnect_for_card_names(
            &active_names,
            st.phone_state.as_ref(),
            st.phone_data_state.as_ref(),
            card_title,
            is_mobile,
        )
    }

    unsafe fn dispatch_targeted_disconnect(
        hwnd: HWND,
        ctx: &DashboardContext,
        display_title: &str,
        req: crate::service::IpcKickClientRequest,
    ) {
        let res = if let Some(ref cb) = ctx.config.on_disconnect_target {
            cb(req)
        } else {
            crate::service::write_kick_client_request(&ctx.config.config_dir, &req)
        };
        match res {
            Ok(()) => {
                set_home_feedback(
                    ctx,
                    pick(
                        format!("{display_title} disconnesso."),
                        format!("{display_title} disconnected."),
                    ),
                    false,
                );
            }
            Err(_) => {
                let (active_count, _) = current_active_clients(ctx);
                if active_count <= 1 {
                    if let Some(ref cb) = ctx.config.on_disconnect_client {
                        cb(crate::session_badge::BadgeKickMode::KickNow);
                    }
                    set_home_feedback(
                        ctx,
                        pick(
                            format!("{display_title} disconnesso."),
                            format!("{display_title} disconnected."),
                        ),
                        false,
                    );
                } else {
                    set_home_feedback(
                        ctx,
                        pick(
                            "Servono i permessi Amministratore per disconnettere un singolo dispositivo."
                                .to_owned(),
                            "Administrator permissions are required to disconnect a single device."
                                .to_owned(),
                        ),
                        true,
                    );
                }
            }
        }
        let _ = InvalidateRect(hwnd, None, false);
    }

    fn card_transfer_key_for_name(name: &str) -> String {
        format!("name:{}", name.trim().to_ascii_lowercase())
    }

    fn card_transfer_key_for_combo(entry: &ComboEntry) -> String {
        match entry {
            ComboEntry::RemoteFriend { entry, .. } | ComboEntry::LocalInvite { entry } => {
                format!("id:{}", entry.velox_id.trim().to_ascii_lowercase())
            }
            ComboEntry::DiscoveredPeer(peer) => card_transfer_key_for_name(&peer.name),
            ComboEntry::TailscalePeer(peer) => card_transfer_key_for_name(&peer.name),
        }
    }

    fn format_compact_bytes(bytes: u64) -> String {
        const KB: f64 = 1024.0;
        const MB: f64 = 1024.0 * 1024.0;
        const GB: f64 = 1024.0 * 1024.0 * 1024.0;
        let b = bytes as f64;
        if b >= GB {
            format!("{:.1} GB", b / GB)
        } else if b >= MB {
            format!("{:.1} MB", b / MB)
        } else if b >= KB {
            format!("{:.0} KB", b / KB)
        } else {
            format!("{bytes} B")
        }
    }

    fn format_relative_clipboard_time(ts_unix: u64, now_unix: u64) -> String {
        if ts_unix == 0 || now_unix <= ts_unix {
            return tr("ora").to_owned();
        }
        let delta = now_unix.saturating_sub(ts_unix);
        if delta < 45 {
            tr("ora").to_owned()
        } else if delta < 3600 {
            let mins = (delta / 60).max(1);
            pick(format!("{mins}m fa"), format!("{mins}m ago"))
        } else if delta < 86_400 {
            let hours = (delta / 3600).max(1);
            pick(format!("{hours}h fa"), format!("{hours}h ago"))
        } else {
            let days = (delta / 86_400).max(1);
            pick(format!("{days}g fa"), format!("{days}d ago"))
        }
    }

    fn now_unix_secs_u64() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    fn summarize_paths_label(paths: &[PathBuf]) -> String {
        let first = paths
            .first()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("File");
        if paths.len() > 1 {
            format!("{first} (+{})", paths.len() - 1)
        } else {
            first.to_owned()
        }
    }

    fn sanitize_transfer_root_name(raw: &str) -> String {
        let clean: String = raw
            .trim()
            .chars()
            .filter(|c| {
                !c.is_control()
                    && !matches!(c, '/' | '\\' | ':' | '\0')
                    && !matches!(
                        *c,
                        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
                    )
            })
            .take(64)
            .collect();
        let trimmed = clean.trim().trim_matches('.');
        if trimmed.is_empty() {
            "files".to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    /// Defense-in-depth check: never store Velox pairing or friend-invite secrets in clipboard history.
    fn is_sensitive_velox_clipboard_text(text: &str) -> bool {
        let trimmed = text.trim();
        starts_with_ignore_ascii_case(trimmed, "velox://pair?")
            || starts_with_ignore_ascii_case(trimmed, "velox://friend?")
    }

    /// Drops all `from_remote == true` entries from `history`, retaining only locally copied entries
    /// in their original chronological order. Returns `true` if at least one remote entry was purged.
    fn retain_local_clipboard_entries(history: &mut ClipboardHistory) -> bool {
        let had_remote = history.entries().iter().any(|e| e.from_remote);
        if !had_remote {
            return false;
        }
        let locals: Vec<(String, Option<String>, u64)> = history
            .entries()
            .iter()
            .filter(|e| !e.from_remote)
            .map(|e| (e.text.clone(), e.source_device.clone(), e.timestamp_unix))
            .collect();
        history.clear();
        for (text, source, ts) in locals.into_iter().rev() {
            let _ = history.push_text_with_source(&text, false, ts, source.as_deref());
        }
        true
    }

    /// Validates and scans dropped/selected paths for Case-B headless card file push using strict
    /// anti-UNC / anti-ADS / anti-reparse / anti-sensitive-path filtering.
    fn scan_card_drop_paths(paths: &[PathBuf]) -> Result<ScannedBundle, FileSyncError> {
        let mut raw_strings = Vec::with_capacity(paths.len());
        for p in paths {
            let Some(s) = p.to_str() else {
                return Err(FileSyncError::InvalidPath {
                    path: p.to_string_lossy().into_owned(),
                    reason: "non-UTF-8 path rejected on drop",
                });
            };
            raw_strings.push(s.to_owned());
        }
        let validated = validate_safe_drop_paths(&raw_strings)?;
        let filter: PathAllowFilter =
            Arc::new(|p: &Path| !is_forbidden_sensitive_transfer_path(p));
        scan_paths_for_transfer_with_filter(&validated, true, Some(&filter))
    }

    fn current_active_client_name(ctx: &DashboardContext) -> Option<String> {
        ctx.connected_client
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .or_else(|| {
                ctx.state
                    .borrow()
                    .live
                    .active_client
                    .as_ref()
                    .map(|c| {
                        if c.connected_count > 1 {
                            c.pill_text()
                        } else {
                            c.client_name.clone()
                        }
                    })
            })
    }

    fn rebuild_combo_from_store(ctx: &DashboardContext) {
        let friends_entries = ctx
            .config
            .friends_store
            .read()
            .map(|s| s.entries.clone())
            .unwrap_or_default();
        let active_client_name = current_active_client_name(ctx);
        let has_active_session = active_client_name.is_some();
        let mut st = ctx.state.borrow_mut();
        st.combo_items = build_unified_combo_entries(
            &friends_entries,
            &st.online_friend_ids,
            &st.discovered_velox_peers,
            &st.tailscale_peers,
        );
        let (cards, guests) = build_home_cards_and_guests_vm(&st.combo_items, &st.search_query);
        let own_tag = st
            .live
            .user_tag
            .clone()
            .or_else(|| st.settings.current_user_tag());
        let has_universal = resolve_universal_connect_cta(&st.search_query).is_some();
        let has_tag_cta = !has_universal
            && resolve_direct_tag_search_cta(&st.search_query, &st.combo_items, own_tag.as_deref())
                .is_some_and(|cand| {
                    !st.cloud_search_results
                        .iter()
                        .any(|p| p.user_tag.eq_ignore_ascii_case(&cand))
                });
        let cloud_count = if has_universal {
            0
        } else {
            st.cloud_search_results.len()
        };
        let cloud_loading = st.cloud_search_loading && !has_universal;
        let has_search_empty_notice = !st.search_query.trim().is_empty()
            && cards.is_empty()
            && !has_universal
            && cloud_count == 0
            && !cloud_loading
            && !has_tag_cta;
        let max_scroll = compute_home_max_scroll(HomeScrollMetrics {
            canvas_w: st.canvas_w,
            canvas_h: st.canvas_h,
            has_active_session,
            has_phone_controls: has_active_phone_controls(&st, active_client_name.as_deref()),
            has_now_playing: has_active_session
                && ctx
                    .last_published_now_playing
                    .lock()
                    .ok()
                    .is_some_and(|g| g.0.is_some()),
            has_universal_cta: has_universal,
            pending_friend_count: st.pending_cloud_requests.len(),
            cloud_search_count: cloud_count,
            cloud_search_loading: cloud_loading,
            has_tag_cta,
            card_count: cards.len(),
            has_search_empty_notice,
        });
        st.grid_scroll_y = st.grid_scroll_y.clamp(0.0, max_scroll);
        let max_set_scroll = compute_settings_max_scroll(
            st.show_advanced_settings,
            guests.len(),
            st.canvas_w,
            st.canvas_h,
        );
        st.settings_scroll_y = st.settings_scroll_y.clamp(0.0, max_set_scroll);
    }

    /// Synchronizes live status, settings, friends, and external mutexes.
    /// Returns `true` if any visible Dashboard state changed since the previous sync.
    fn sync_live_status_from_sources(ctx: &DashboardContext) -> bool {
        let prev_live = ctx.state.borrow().live.clone();
        let mut live = prev_live.clone();
        let prev_accepting = live.host_accepting_connections;
        let mut visible_changed = false;

        let main_settings_path = ctx.config.config_dir.join(SETTINGS_FILENAME);
        let fallback_path = user_fallback_settings_path(&ctx.config.config_dir);
        let new_settings_stamp = file_mtime_stamp(&main_settings_path);
        let new_fallback_stamp = fallback_path.as_deref().and_then(file_mtime_stamp);
        let (prev_settings_stamp, prev_fallback_stamp) = {
            let st = ctx.state.borrow();
            (st.last_settings_stamp, st.last_fallback_settings_stamp)
        };
        let mut lang_changed = false;
        if new_settings_stamp != prev_settings_stamp || new_fallback_stamp != prev_fallback_stamp {
            visible_changed = true;
            let reloaded = load_effective_settings(&ctx.config.config_dir, fallback_path.as_deref());
            lang_changed = crate::i18n::ui_language() != reloaded.ui_language;
            if lang_changed {
                crate::i18n::set_ui_language(reloaded.ui_language);
            }
            let refreshed_drivers = lang_changed.then(probe_optional_drivers_status_line);
            let mut st = ctx.state.borrow_mut();
            st.last_settings_stamp = new_settings_stamp;
            st.last_fallback_settings_stamp = new_fallback_stamp;
            st.settings = reloaded;
            if let Some(drivers_line) = refreshed_drivers {
                st.optional_drivers_status = drivers_line;
            }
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

                    let now = Instant::now();
                    let (guard_tag, guard_name, guard_accepting) = {
                        let mut st = ctx.state.borrow_mut();
                        let gt = match st.edited_tag_guard.clone() {
                            Some((expected, dl)) => {
                                if status.user_tag.as_deref() == Some(expected.as_str())
                                    || now >= dl
                                {
                                    st.edited_tag_guard = None;
                                    None
                                } else {
                                    Some(expected)
                                }
                            }
                            None => None,
                        };
                        let gn = match st.edited_name_guard.clone() {
                            Some((expected, dl)) => {
                                if status.device_name == expected || now >= dl {
                                    st.edited_name_guard = None;
                                    None
                                } else {
                                    Some(expected)
                                }
                            }
                            None => None,
                        };
                        let ga = match st.edited_accepting_guard {
                            Some((expected, dl)) => {
                                if status.host_accepting_connections == expected || now >= dl {
                                    st.edited_accepting_guard = None;
                                    None
                                } else {
                                    Some(expected)
                                }
                            }
                            None => None,
                        };
                        (gt, gn, ga)
                    };

                    let live_status_mtime =
                        file_mtime_stamp(&dir.join("live_status.json")).map(|(_, m)| m);
                    let settings_newer = new_settings_stamp
                        .map(|(_, m)| m)
                        .zip(live_status_mtime)
                        .is_some_and(|(sm, lm)| sm > lm);

                    if let Some(expected) = guard_tag {
                        live.user_tag = Some(expected);
                    } else if settings_newer {
                        if let Some(tag) = ctx.state.borrow().settings.current_user_tag() {
                            live.user_tag = Some(tag);
                        }
                    } else if status.user_tag.is_some() {
                        live.user_tag = status.user_tag;
                    }

                    if let Some(expected) = guard_name {
                        live.device_name = expected;
                    } else if settings_newer || status.device_name.trim().is_empty() {
                        live.device_name = ctx
                            .state
                            .borrow()
                            .settings
                            .effective_device_name(&ctx.config.host_name);
                    } else {
                        live.device_name = status.device_name;
                    }

                    if let Some(expected) = guard_accepting {
                        live.host_accepting_connections = expected;
                    } else if settings_newer {
                        live.host_accepting_connections =
                            ctx.state.borrow().settings.host_accepting_connections;
                    } else {
                        live.host_accepting_connections = status.host_accepting_connections;
                    }

                    if !status.lan_ip.is_empty() {
                        live.lan_ip = status.lan_ip;
                    }
                    live.tailscale_ip = status.tailscale_ip;
                    live.public_endpoint = status.public_endpoint;
                    live.running_as_system = status.running_as_system;
                    live.active_client = if live.service_online {
                        match (status.active_client_name, status.active_client_ip) {
                            (Some(name), Some(ip)) if !name.is_empty() && !ip.is_empty() => {
                                let count = status.active_client_count.max(1);
                                let names = if status.active_client_names.is_empty() {
                                    vec![name.clone()]
                                } else {
                                    status.active_client_names
                                };
                                Some(crate::session_badge::RemoteSessionBadgeInfo {
                                    client_name: name,
                                    client_ip: ip,
                                    client_platform: status
                                        .active_client_platform
                                        .unwrap_or_else(|| tr("Dispositivo").to_owned()),
                                    view_only: status.active_client_view_only,
                                    location: status
                                        .active_client_location
                                        .unwrap_or_else(|| tr("Rete locale").to_owned()),
                                    connected_count: count,
                                    client_names: names,
                                })
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if live.active_client.is_some() {
                        live.active_client_rtt_ms = status.active_client_rtt_ms;
                        live.active_client_battery_pct =
                            status.active_client_battery_pct.map(|b| b.min(100));
                        live.active_client_charging = status.active_client_charging;
                        live.active_client_network_kind = status
                            .active_client_network_kind
                            .as_deref()
                            .and_then(normalize_network_badge_label);
                    } else {
                        live.active_client_rtt_ms = None;
                        live.active_client_battery_pct = None;
                        live.active_client_charging = false;
                        live.active_client_network_kind = None;
                    }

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
            if !live.service_online {
                live.active_client = None;
                live.active_client_rtt_ms = None;
                live.active_client_battery_pct = None;
                live.active_client_charging = false;
                live.active_client_network_kind = None;
            }
            if let Ok(snap) = ctx.config.network_snapshot.lock() {
                live.signaling_server = snap.signaling_server.clone();
            }
        } else {
            if let Ok(snap) = ctx.config.network_snapshot.lock() {
                if !snap.lan_ip.is_empty() {
                    live.lan_ip = snap.lan_ip.clone();
                }
                live.tailscale_ip = snap.tailscale_ip.clone();
                live.public_endpoint = snap.public_endpoint.clone();
                live.signaling_server = snap.signaling_server.clone();
            }
            if let Ok(tag_guard) = ctx.config.active_user_tag.read() {
                if tag_guard.is_some() {
                    live.user_tag = tag_guard.clone();
                }
            }
            live.device_name = ctx
                .state
                .borrow()
                .settings
                .effective_device_name(&ctx.config.host_name);
            live.host_accepting_connections =
                ctx.state.borrow().settings.host_accepting_connections;
        }

        if live.user_tag.is_none() {
            live.user_tag = ctx.state.borrow().settings.current_user_tag();
        }
        if live.device_name.trim().is_empty() {
            live.device_name = ctx
                .state
                .borrow()
                .settings
                .effective_device_name(&ctx.config.host_name);
        }
        if live.mac_address.is_none() && live.lan_ip != prev_live.lan_ip {
            live.mac_address = discover_primary_lan_mac();
        }

        if live != prev_live {
            visible_changed = true;
        }
        ctx.state.borrow_mut().live = live.clone();

        if lang_changed || live.host_accepting_connections != prev_accepting {
            let raw = ctx.hwnd_slot.load(Ordering::SeqCst);
            if raw != 0 {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                unsafe {
                    update_tray_tooltip(hwnd, live.host_accepting_connections);
                    if live.host_accepting_connections != prev_accepting {
                        if is_window_visible_and_active(hwnd) {
                            ctx.state
                                .borrow_mut()
                                .anim
                                .set_toggle_ready(live.host_accepting_connections, Instant::now());
                            ensure_ui_anim_timer(hwnd, ctx);
                        } else {
                            ctx.state
                                .borrow_mut()
                                .anim
                                .snap_toggle_ready(live.host_accepting_connections);
                        }
                    }
                    if lang_changed {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            } else if live.host_accepting_connections != prev_accepting {
                ctx.state
                    .borrow_mut()
                    .anim
                    .snap_toggle_ready(live.host_accepting_connections);
            }
        }

        let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
        let new_stamp = file_mtime_stamp(&friends_path);
        let prev_stamp = ctx.state.borrow().last_friends_stamp;
        if new_stamp != prev_stamp {
            visible_changed = true;
            ctx.state.borrow_mut().last_friends_stamp = new_stamp;
            let reloaded = FriendsStore::load(&friends_path);
            if let Ok(mut guard) = ctx.config.friends_store.write() {
                *guard = reloaded;
            }
            rebuild_combo_from_store(ctx);
        }

        let cur_active_client = current_active_client_name(ctx);
        let cur_feedback = ctx
            .client_feedback
            .lock()
            .map(|g| (g.message.clone(), g.is_err))
            .unwrap_or_else(|_| (String::new(), false));
        let cur_kvm_status = ctx
            .kvm_status_text
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        {
            let mut st = ctx.state.borrow_mut();
            if st.last_synced_active_client != cur_active_client {
                st.last_synced_active_client = cur_active_client;
                visible_changed = true;
            }
            if st.last_synced_feedback != cur_feedback {
                st.last_synced_feedback = cur_feedback;
                visible_changed = true;
            }
            if st.last_synced_kvm_status != cur_kvm_status {
                st.last_synced_kvm_status = cur_kvm_status;
                visible_changed = true;
            }
        }

        let effective_badge = if ctx.config.companion_service_mode {
            live.active_client
        } else {
            ctx.connected_session.lock().ok().and_then(|g| g.clone())
        };
        if let Some(ref mut badge) = *ctx.session_badge.borrow_mut() {
            badge.update(effective_badge);
        }

        visible_changed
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

    fn build_client_launch_args(
        target_raw: &str,
        pin_raw: &str,
        profile: &str,
        codec: &str,
        settings: &VeloxSettings,
    ) -> Result<Vec<String>, String> {
        let target = target_raw.trim();
        if target.is_empty() {
            return Err(tr("Inserisci l'indirizzo IP o il link velox://.").to_owned());
        }

        let mut args = Vec::new();
        if starts_with_ignore_ascii_case(target, "velox://") {
            args.push("--pair".to_owned());
            args.push(target.to_owned());
            let pin = pin_raw.trim();
            if starts_with_ignore_ascii_case(target, "velox://qr?") && !pin.is_empty() {
                args.push("--pin".to_owned());
                args.push(pin.to_owned());
            }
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
        if lower.contains("host paused") {
            tr("Il dispositivo è in pausa (non accetta connessioni).").to_owned()
        } else if lower.contains("rejected") || lower.contains("denied") {
            tr("Connessione rifiutata o scaduta sul dispositivo remoto.").to_owned()
        } else if lower.contains("invalid pairing code") {
            tr("PIN o chiave non validi.").to_owned()
        } else if lower.contains("rate limited") || lower.contains("too many failed") {
            tr("Troppi tentativi: attendi 30 secondi e riprova.").to_owned()
        } else if lower.contains("timed out") || lower.contains("timeout") {
            tr("Dispositivo non raggiungibile: verifica che Velox sia aperto.").to_owned()
        } else if lower.contains("connection lost") {
            tr("Connessione chiusa.").to_owned()
        } else {
            tr("Connessione fallita: verifica che il dispositivo sia online.").to_owned()
        }
    }

    fn set_home_feedback(ctx: &DashboardContext, message: String, is_err: bool) {
        let should_animate = if let Ok(mut fb) = ctx.client_feedback.lock() {
            let changed = !message.is_empty() && (fb.message != message || fb.is_err != is_err);
            fb.message = message;
            fb.is_err = is_err;
            changed
        } else {
            false
        };
        if should_animate {
            let raw = ctx.hwnd_slot.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                if unsafe { is_window_visible_and_active(hwnd) } {
                    if let Ok(mut st) = ctx.state.try_borrow_mut() {
                        st.anim.trigger_toast_enter(Instant::now());
                        if !st.anim_timer_active {
                            if unsafe { SetTimer(hwnd, TIMER_UI_ANIM_ID, UI_ANIM_FRAME_MS, None) }
                                != 0
                            {
                                st.anim_timer_active = true;
                            } else {
                                st.anim.settle_all();
                            }
                        }
                    }
                }
            }
        }
    }

    fn set_clipboard_feedback(ctx: &DashboardContext, msg: String, is_err: bool) {
        let changed = {
            let mut st = ctx.state.borrow_mut();
            let ch = !msg.is_empty()
                && (st.clipboard_feedback != msg || st.clipboard_feedback_is_err != is_err);
            st.clipboard_feedback = msg;
            st.clipboard_feedback_is_err = is_err;
            ch
        };
        if changed {
            let raw = ctx.hwnd_slot.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                if unsafe { is_window_visible_and_active(hwnd) } {
                    if let Ok(mut st) = ctx.state.try_borrow_mut() {
                        st.anim.trigger_toast_enter(Instant::now());
                        if !st.anim_timer_active {
                            if unsafe { SetTimer(hwnd, TIMER_UI_ANIM_ID, UI_ANIM_FRAME_MS, None) }
                                != 0
                            {
                                st.anim_timer_active = true;
                            } else {
                                st.anim.settle_all();
                            }
                        }
                    }
                }
            }
        }
    }

    fn set_active_view_feedback(ctx: &DashboardContext, msg: String, is_err: bool) {
        let active_view = ctx.state.borrow().active_view;
        match active_view {
            NavView::Home => set_home_feedback(ctx, msg, is_err),
            NavView::Activity => {
                let mut st = ctx.state.borrow_mut();
                st.activity_feedback = msg;
                st.activity_feedback_is_err = is_err;
            }
            NavView::Phone => {
                let mut st = ctx.state.borrow_mut();
                st.phone_feedback = msg;
                st.phone_feedback_is_err = is_err;
            }
            NavView::Clipboard => set_clipboard_feedback(ctx, msg, is_err),
            NavView::Drop => {
                let mut st = ctx.state.borrow_mut();
                st.drop_feedback = msg;
                st.drop_feedback_is_err = is_err;
            }
            NavView::Share => {
                let mut st = ctx.state.borrow_mut();
                st.qr_feedback = msg;
                st.qr_feedback_is_err = is_err;
            }
            NavView::Settings => {
                let mut st = ctx.state.borrow_mut();
                st.settings_feedback = msg;
                st.settings_feedback_is_err = is_err;
            }
        }
    }

    /// Merges remote clipboard history written by the host service (`clipboard_history.json`)
    /// into the Dashboard's in-memory `ClipboardHistory` (SHA-256 deduplicated, 0 disk parse when
    /// file mtime is unchanged).
    fn merge_clipboard_history_from_ipc(ctx: &DashboardContext, force: bool) -> bool {
        let ipc_path = ctx.config.config_dir.join(CLIPBOARD_HISTORY_IPC_FILENAME);
        let stamp = file_mtime_stamp(&ipc_path);
        {
            let st = ctx.state.borrow();
            if !force && stamp == st.last_clipboard_ipc_stamp {
                return false;
            }
        }
        let items = crate::service::read_clipboard_history_ipc(&ctx.config.config_dir);
        let mut st = ctx.state.borrow_mut();
        st.last_clipboard_ipc_stamp = stamp;
        if items.is_empty() {
            return false;
        }
        let before_top = st.clipboard_history.entries().first().map(|e| e.hash);
        let before_len = st.clipboard_history.len();
        // Push oldest first so the newest IPC item lands at index 0.
        for item in items.into_iter().rev() {
            let _ = st.clipboard_history.push_text_with_source(
                &item.text,
                item.from_remote,
                item.timestamp_unix,
                item.source_device.as_deref(),
            );
        }
        let after_top = st.clipboard_history.entries().first().map(|e| e.hash);
        let after_len = st.clipboard_history.len();
        before_top != after_top || before_len != after_len
    }

    /// Synchronizes remote clipboard entries with session lifecycle:
    /// - When `active_client_count > 0`: merges `clipboard_history.json` (mtime-gated).
    /// - When `active_client_count` transitions `> 0 -> 0`: purges `from_remote == true` entries
    ///   from in-RAM `st.clipboard_history` so remote clips never linger after session disconnect.
    fn sync_clipboard_session_lifecycle(
        ctx: &DashboardContext,
        active_client_count: usize,
    ) -> bool {
        if active_client_count > 0 {
            ctx.state.borrow_mut().had_active_clients_for_clipboard = true;
            return merge_clipboard_history_from_ipc(ctx, false);
        }
        let should_purge = {
            let mut st = ctx.state.borrow_mut();
            let was = st.had_active_clients_for_clipboard;
            st.had_active_clients_for_clipboard = false;
            was
        };
        if !should_purge {
            return false;
        }
        let purged = {
            let mut st = ctx.state.borrow_mut();
            st.last_clipboard_ipc_stamp = None;
            retain_local_clipboard_entries(&mut st.clipboard_history)
        };
        if purged {
            clamp_dashboard_scrolls(ctx);
        }
        purged
    }

    /// Quiet-When-Idle IPC synchronization for Android Bridged Notifications (`notifications_inbox.json`)
    /// and ReZume Handoffs (`rezume_inbox.json`):
    /// - When `active_client_count == 0`: **zero** disk reads and **zero** repaints; on `>0 -> 0`
    ///   transition clears both in-RAM lists immediately (clearing the sidebar unread dot).
    /// - When `active_client_count > 0`: strictly gated on `file_mtime_stamp` (`size + mtime`),
    ///   so unchanged files trigger **0 JSON reads and 0 repaints**.
    /// - Returns `(needs_repaint, optional_tray_balloon)` where `optional_tray_balloon` is rate-limited
    ///   (`>= 3s`) and suppressed whenever the Dashboard is already visible on the `Notifiche` sub-tab.
    fn sync_aether_inboxes_session_lifecycle(
        ctx: &DashboardContext,
        active_client_count: usize,
        window_visible_active: bool,
        force: bool,
    ) -> (bool, Option<(String, String)>) {
        if active_client_count == 0 {
            let should_clear = {
                let mut st = ctx.state.borrow_mut();
                let was = st.had_active_clients_for_aether_inbox;
                st.had_active_clients_for_aether_inbox = false;
                was
            };
            if !should_clear {
                return (false, None);
            }
            let had_data = {
                let mut st = ctx.state.borrow_mut();
                let had = !st.bridged_notifications.is_empty() || !st.rezume_items.is_empty();
                st.bridged_notifications.clear();
                st.rezume_items.clear();
                st.seen_notification_ids.clear();
                st.dismissed_notification_ids.clear();
                st.last_notifications_ipc_stamp = None;
                st.last_rezume_ipc_stamp = None;
                st.notifications_scroll_y = 0.0;
                had
            };
            if had_data {
                clamp_dashboard_scrolls(ctx);
            }
            return (had_data, None);
        }

        ctx.state.borrow_mut().had_active_clients_for_aether_inbox = true;
        let notif_path = ctx.config.config_dir.join(NOTIFICATIONS_INBOX_FILENAME);
        let rezume_path = ctx.config.config_dir.join(REZUME_INBOX_FILENAME);
        let notif_stamp = file_mtime_stamp(&notif_path);
        let rezume_stamp = file_mtime_stamp(&rezume_path);

        let (notif_changed, rezume_changed) = {
            let st = ctx.state.borrow();
            (
                force || notif_stamp != st.last_notifications_ipc_stamp,
                force || rezume_stamp != st.last_rezume_ipc_stamp,
            )
        };
        if !notif_changed && !rezume_changed {
            return (false, None);
        }

        let fresh_notifs = notif_changed.then(|| read_notifications_inbox_ipc(&ctx.config.config_dir));
        let fresh_rezume = rezume_changed.then(|| read_rezume_inbox_ipc(&ctx.config.config_dir));

        let mut dirty = false;
        let mut balloon: Option<(String, String)> = None;
        let now = Instant::now();

        {
            let mut st = ctx.state.borrow_mut();
            if let Some(raw_notifs) = fresh_notifs {
                st.last_notifications_ipc_stamp = notif_stamp;
                // Prune dismissed & seen IDs that are no longer present in the host inbox.
                let active_ids: HashSet<&str> = raw_notifs
                    .iter()
                    .map(|n| n.notification_id.as_str())
                    .collect();
                st.dismissed_notification_ids
                    .retain(|id| active_ids.contains(id.as_str()));
                if st.seen_notification_ids.len() >= MAX_SEEN_NOTIFICATION_IDS {
                    st.seen_notification_ids
                        .retain(|id| active_ids.contains(id.as_str()));
                }

                let filtered: Vec<IpcBridgedNotification> = raw_notifs
                    .into_iter()
                    .filter(|n| !st.dismissed_notification_ids.contains(&n.notification_id))
                    .collect();

                let mut newest_unseen: Option<&IpcBridgedNotification> = None;
                for n in &filtered {
                    if !st.seen_notification_ids.contains(&n.notification_id) {
                        if newest_unseen.is_none()
                            && !st.settings.is_notification_app_muted(&n.app_name)
                        {
                            newest_unseen = Some(n);
                        }
                        st.seen_notification_ids.insert(n.notification_id.clone());
                    }
                }

                if let Some(unseen) = newest_unseen {
                    if !is_balloon_suppressed_by_phone_dnd(&st)
                        && should_emit_notification_balloon(
                            window_visible_active,
                            st.active_view,
                            st.clipboard_sub_tab,
                            st.last_notification_balloon_at,
                            now,
                        )
                    {
                        st.last_notification_balloon_at = Some(now);
                        balloon = Some(build_notification_balloon_strings(unseen));
                    }
                }

                if st.bridged_notifications != filtered {
                    st.bridged_notifications = filtered;
                    dirty = true;
                }
            }

            if let Some(items) = fresh_rezume {
                st.last_rezume_ipc_stamp = rezume_stamp;
                if st.rezume_items != items {
                    st.rezume_items = items;
                    if st.active_view == NavView::Clipboard {
                        dirty = true;
                    }
                }
            }
        }

        if dirty {
            clamp_dashboard_scrolls(ctx);
        }
        (dirty, balloon)
    }

    fn should_suppress_balloon_for_phone_dnd(
        follow_phone_dnd: bool,
        phone_state: Option<&AetherPhoneStateIpc>,
    ) -> bool {
        follow_phone_dnd && phone_state.is_some_and(|p| p.dnd_enabled)
    }

    fn is_balloon_suppressed_by_phone_dnd(st: &DashboardState) -> bool {
        should_suppress_balloon_for_phone_dnd(
            st.settings.follow_phone_dnd,
            st.phone_state.as_ref(),
        )
    }

    fn combo_items_match_android_peer(combo_items: &[ComboEntry], active: &str) -> bool {
        combo_items.iter().any(|item| match item {
            ComboEntry::RemoteFriend { entry, .. } => {
                peer_name_matches_active(active, &entry.name)
                    && entry.os.eq_ignore_ascii_case("android")
            }
            ComboEntry::DiscoveredPeer(p) => {
                peer_name_matches_active(active, &p.name)
                    && p.os.eq_ignore_ascii_case("android")
            }
            ComboEntry::TailscalePeer(p) => {
                peer_name_matches_active(active, &p.name)
                    && p.os.eq_ignore_ascii_case("android")
            }
            ComboEntry::LocalInvite { .. } => false,
        })
    }

    fn active_client_is_phone(st: &DashboardState, active_name: Option<&str>) -> bool {
        if st.phone_state.is_some() {
            return true;
        }
        let Some(active) = active_name else {
            return false;
        };
        combo_items_match_android_peer(&st.combo_items, active)
    }

    /// Translates raw snake_case `PhoneDataV2` status codes from Android into clean localized
    /// Italian / English UI feedback instead of displaying raw protocol tokens.
    fn format_phone_data_status_detail(detail: &str, ok: bool) -> String {
        let trimmed = detail.trim();
        match trimmed {
            "open_velox_on_phone" => {
                tr("Apri Velox sul telefono per usare la fotocamera remota").to_owned()
            }
            "camera_opened" => tr("Fotocamera aperta sul telefono").to_owned(),
            "camera_unavailable" => tr("Fotocamera non disponibile sul telefono").to_owned(),
            "camera_permission_denied" => tr("Permesso fotocamera negato sul telefono").to_owned(),
            "uploaded" => tr("Foto ricevuta dal telefono").to_owned(),
            "upload_failed" => tr("Caricamento foto dal telefono non riuscito").to_owned(),
            "sms_permission_missing" => tr("Permesso SMS mancante sul telefono").to_owned(),
            "invalid_recipient" => tr("Numero destinatario non valido").to_owned(),
            "" => {
                if ok {
                    tr("Operazione completata").to_owned()
                } else {
                    tr("Operazione non riuscita").to_owned()
                }
            }
            other => sanitize_single_line_ui_text(other, 160),
        }
    }

    fn has_active_phone_controls(st: &DashboardState, active_name: Option<&str>) -> bool {
        active_name.is_some()
            && (st.phone_state.is_some() || active_client_is_phone(st, active_name))
    }

    /// Quiet-When-Idle sync for `phone_state.json` (mtime-gated, 0% CPU when idle) and
    /// sanitized `otp_toast.json` (never contains raw OTP digits).
    fn sync_phone_state_and_otp_ipc(
        ctx: &DashboardContext,
        active_client_count: usize,
        force: bool,
    ) -> (bool, Option<(String, String)>) {
        if active_client_count == 0 {
            let mut st = ctx.state.borrow_mut();
            let had = st.phone_state.is_some() || st.phone_ringing_local;
            st.phone_state = None;
            st.last_phone_state_ipc_stamp = None;
            st.phone_ringing_local = false;
            st.phone_ringing_since = None;
            st.last_otp_toast_stamp = None;
            st.battery_alert_states.clear();
            return (had, None);
        }

        let phone_path = ctx.config.config_dir.join(PHONE_STATE_FILENAME);
        let otp_path = ctx.config.config_dir.join(OTP_TOAST_FILENAME);
        let phone_stamp = file_mtime_stamp(&phone_path);
        let otp_stamp = file_mtime_stamp(&otp_path);

        let (phone_changed, otp_changed, ring_expired) = {
            let st = ctx.state.borrow();
            (
                force || phone_stamp != st.last_phone_state_ipc_stamp,
                otp_stamp.is_some() && otp_stamp != st.last_otp_toast_stamp,
                st.phone_ringing_local
                    && st
                        .phone_ringing_since
                        .is_some_and(|t| t.elapsed() >= Duration::from_secs(10)),
            )
        };

        let mut dirty = false;
        let mut otp_balloon: Option<(String, String)> = None;

        if ring_expired {
            let mut st = ctx.state.borrow_mut();
            st.phone_ringing_local = false;
            st.phone_ringing_since = None;
            dirty = true;
        }

        if phone_changed {
            let fresh = read_phone_state_ipc(&ctx.config.config_dir);
            let mut st = ctx.state.borrow_mut();
            st.last_phone_state_ipc_stamp = phone_stamp;
            if st.phone_state != fresh {
                st.phone_state = fresh;
                dirty = true;
            }
        }

        if otp_changed {
            ctx.state.borrow_mut().last_otp_toast_stamp = otp_stamp;
            if let Some(toast) = take_otp_toast_ipc(&ctx.config.config_dir) {
                let app_clean = if toast.app_name.trim().is_empty() {
                    tr("Telefono").to_owned()
                } else {
                    sanitize_single_line_ui_text(&toast.app_name, 48)
                };
                otp_balloon = Some((
                    tr("Codice 2FA copiato").to_owned(),
                    pick(
                        format!("Codice da {app_clean} copiato in sicurezza negli appunti"),
                        format!("Code from {app_clean} securely copied to clipboard"),
                    ),
                ));
            }
        }

        if dirty {
            clamp_dashboard_scrolls(ctx);
        }
        (dirty, otp_balloon)
    }

    fn send_phone_data_req_from_ui(
        ctx: &DashboardContext,
        payload: AetherPhoneDataPayload,
    ) -> Result<(), String> {
        let active_name = current_active_client_name(ctx);
        let (target_cid, req_seq) = {
            let mut st = ctx.state.borrow_mut();
            if !has_active_phone_controls(&st, active_name.as_deref()) {
                return Err(tr("Nessun telefono collegato al momento.").to_owned());
            }
            st.phone_req_seq = st.phone_req_seq.wrapping_add(1);
            let cid = st
                .phone_data_state
                .as_ref()
                .map(|s| s.client_id)
                .or_else(|| st.phone_state.as_ref().map(|s| s.client_id));
            (cid, st.phone_req_seq)
        };
        let req = IpcPhoneDataRequest {
            target_client_id: target_cid,
            data: AetherPhoneData {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                request_id: format!("dash-pd-{req_seq}"),
                payload,
                timestamp_unix: now_unix_secs_u64(),
            },
        };
        write_phone_data_request(&ctx.config.config_dir, &req)
    }

    /// Quiet-When-Idle sync for `phone_data_state.json` (mtime-gated, 0% CPU when unchanged).
    /// Also advances the sequential `Backup nuove` photo queue and releases Direct2D photo
    /// thumbnail bitmaps on disconnect.
    fn sync_phone_data_ipc(
        ctx: &DashboardContext,
        active_client_count: usize,
        force: bool,
    ) -> bool {
        if active_client_count == 0 {
            let had = {
                let mut st = ctx.state.borrow_mut();
                let had = st.phone_data_state.is_some()
                    || !st.phone_backup_queue.is_empty()
                    || st.phone_backup_active_id.is_some();
                st.phone_data_state = None;
                st.last_phone_data_ipc_stamp = None;
                st.phone_selected_thread_id = None;
                st.phone_backup_queue.clear();
                st.phone_backup_active_id = None;
                had
            };
            if had {
                if let Ok(mut d2d) = ctx.d2d.try_borrow_mut() {
                    if let Some(ref mut renderer) = *d2d {
                        renderer.clear_photo_bitmap_cache();
                    }
                }
            }
            return had;
        }

        let data_path = ctx.config.config_dir.join(PHONE_DATA_STATE_FILENAME);
        let stamp = file_mtime_stamp(&data_path);
        let changed = {
            let st = ctx.state.borrow();
            force || stamp != st.last_phone_data_ipc_stamp
        };
        if !changed {
            return false;
        }

        let fresh = read_phone_data_state_ipc(&ctx.config.config_dir);
        let mut next_backup_photo_id: Option<String> = None;
        let dirty = {
            let mut st = ctx.state.borrow_mut();
            st.last_phone_data_ipc_stamp = stamp;
            if st.phone_data_state != fresh {
                let prev_sms_res = st
                    .phone_data_state
                    .as_ref()
                    .and_then(|s| s.last_sms_result.clone());
                let prev_photo_st = st
                    .phone_data_state
                    .as_ref()
                    .and_then(|s| s.last_photo_status.clone());
                let prev_updated_unix = st.phone_data_state.as_ref().map(|s| s.updated_unix);
                st.phone_data_state = fresh.clone();

                if let Some(ref pd) = fresh {
                    let selected_valid = st
                        .phone_selected_thread_id
                        .as_deref()
                        .is_some_and(|sel| pd.sms_threads.iter().any(|t| t.thread_id == sel));
                    if !selected_valid {
                        st.phone_selected_thread_id =
                            pd.sms_threads.first().map(|t| t.thread_id.clone());
                    }
                    if pd.last_sms_result != prev_sms_res {
                        if let Some((ok, ref detail)) = pd.last_sms_result {
                            st.phone_feedback = if detail.trim().is_empty() {
                                if ok {
                                    tr("SMS inviato al telefono…").to_owned()
                                } else {
                                    tr("Invio non riuscito").to_owned()
                                }
                            } else {
                                format_phone_data_status_detail(detail, ok)
                            };
                            st.phone_feedback_is_err = !ok;
                        }
                    }
                    if pd.last_photo_status != prev_photo_st {
                        if let Some((ok, ref detail)) = pd.last_photo_status {
                            if !detail.trim().is_empty() {
                                st.phone_feedback = format_phone_data_status_detail(detail, ok);
                                st.phone_feedback_is_err = !ok;
                            }
                        }
                    }
                    // Advance sequential `Backup nuove` queue when the active photo completes or fails.
                    if let Some(active_id) = st.phone_backup_active_id.clone() {
                        let done_ok = pd.saved_photo_ids.iter().any(|id| id == &active_id);
                        let status_updated = pd.last_photo_status != prev_photo_st
                            || Some(pd.updated_unix) != prev_updated_unix;
                        let done_err = status_updated
                            && pd.last_photo_status.as_ref().is_some_and(|(ok, _)| !*ok);
                        if done_ok || done_err {
                            st.phone_backup_active_id = None;
                            while let Some(cand) = st.phone_backup_queue.first().cloned() {
                                st.phone_backup_queue.remove(0);
                                if !pd.saved_photo_ids.iter().any(|id| id == &cand) {
                                    st.phone_backup_active_id = Some(cand.clone());
                                    next_backup_photo_id = Some(cand);
                                    break;
                                }
                            }
                        }
                    }
                }
                true
            } else {
                false
            }
        };

        if let Some(photo_id) = next_backup_photo_id {
            let _ = send_phone_data_req_from_ui(
                ctx,
                AetherPhoneDataPayload::RequestPhotoFull { photo_id },
            );
        }
        if dirty {
            clamp_dashboard_scrolls(ctx);
        }
        dirty
    }

    /// Evaluates per-peer battery alert hysteresis (ONLY called when telemetry updates — zero polling).
    fn evaluate_battery_alert_balloon(ctx: &DashboardContext) -> Option<(String, String)> {
        let peer_name = current_active_client_name(ctx)?;
        let mut st = ctx.state.borrow_mut();
        if !st.settings.battery_alerts_enabled || is_balloon_suppressed_by_phone_dnd(&st) {
            return None;
        }
        let battery_pct = st
            .phone_state
            .as_ref()
            .and_then(|p| p.battery_pct)
            .or(st.live.active_client_battery_pct)?;
        let charging = st
            .phone_state
            .as_ref()
            .map(|p| p.charging)
            .unwrap_or(st.live.active_client_charging);

        let key = peer_name.to_lowercase();
        let state = st.battery_alert_states.entry(key).or_default();

        if battery_pct <= 15 && !charging {
            if !state.low_alerted {
                state.low_alerted = true;
                return Some((
                    tr("Batteria telefono scarica").to_owned(),
                    pick(
                        format!("{peer_name} al {battery_pct}%. Collegalo al caricatore."),
                        format!("{peer_name} is at {battery_pct}%. Plug it in soon."),
                    ),
                ));
            }
        } else if battery_pct >= 25 || charging {
            state.low_alerted = false;
        }

        if battery_pct == 100 && charging {
            if !state.full_alerted {
                state.full_alerted = true;
                return Some((
                    tr("Batteria telefono carica").to_owned(),
                    pick(
                        format!("{peer_name} ha raggiunto il 100%."),
                        format!("{peer_name} has reached 100%."),
                    ),
                ));
            }
        } else if battery_pct <= 95 || !charging {
            state.full_alerted = false;
        }

        None
    }

    /// Consumes a validated Windows Explorer right-click action (`explorer_action.json`)
    /// on startup, `WM_ACTIVATE`, or `Global\VeloxExplorerAction`.
    unsafe fn consume_pending_explorer_action(hwnd: HWND, ctx: &DashboardContext) -> bool {
        let Some(action) = take_explorer_action() else {
            return false;
        };
        let Ok(mut validated) = validate_safe_drop_paths(&[action.path]) else {
            return false;
        };
        let Some(path) = validated.pop() else {
            return false;
        };
        let file_label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("File")
            .to_owned();

        show_dashboard_window(hwnd);
        match action.kind {
            ExplorerActionKind::QrShare => {
                set_active_view(hwnd, ctx, NavView::Share);
                match QrSharePayload::from_file(&path) {
                    Ok(payload) => {
                        spawn_qr_share_session(hwnd, ctx, payload, file_label, true);
                    }
                    Err(err) => {
                        let mut st = ctx.state.borrow_mut();
                        st.qr_feedback = pick(
                            format!("File non condivisibile via QR: {err}"),
                            format!("File cannot be shared via QR: {err}"),
                        );
                        st.qr_feedback_is_err = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            ExplorerActionKind::SendFile => {
                set_active_view(hwnd, ctx, NavView::Home);
                if let Some(active_name) = current_active_client_name(ctx) {
                    let target_key = card_transfer_key_for_name(&active_name);
                    start_ipc_host_file_push(hwnd, ctx, target_key, active_name, vec![path]);
                } else {
                    set_home_feedback(
                        ctx,
                        pick(
                            format!(
                                "Collega un dispositivo o trascina «{file_label}» su una card per inviarlo"
                            ),
                            format!(
                                "Connect a device or drag «{file_label}» onto a device card to send it"
                            ),
                        ),
                        false,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
        }
        true
    }

    /// Dispatches a `PhoneControlV2` quick action from the Dashboard Hero Card via `phone_action.json`.
    unsafe fn dispatch_phone_quick_action(
        hwnd: HWND,
        ctx: &DashboardContext,
        action: AetherPhoneAction,
        feedback: String,
    ) {
        let target_client_id = ctx
            .state
            .borrow()
            .phone_state
            .as_ref()
            .map(|p| p.client_id);
        let req = IpcPhoneActionRequest {
            target_client_id,
            action,
            timestamp_unix: now_unix_secs_u64(),
        };
        match write_phone_action_request(&ctx.config.config_dir, &req) {
            Ok(()) => set_home_feedback(ctx, feedback, false),
            Err(err) => {
                tracing::debug!(error = %err, "write_phone_action_request failed");
                set_home_feedback(
                    ctx,
                    tr("Impossibile inviare il comando al telefono.").to_owned(),
                    true,
                );
            }
        }
        let _ = InvalidateRect(hwnd, None, false);
    }

    /// Quiet-When-Idle SMTC Now Playing publisher:
    /// - When `active_client_count == 0`: zero calls to `read_local_now_playing()`, clears
    ///   `now_playing.json` once on transition `>0 -> 0`.
    /// - When `active_client_count > 0`: polls off the UI thread every ~2s and writes
    ///   `now_playing.json` when playback state changes OR as a 6s heartbeat while `Some(state)`
    ///   is active so paused tracks never expire past the 10s IPC freshness window.
    fn tick_now_playing_publisher(ctx: &DashboardContext, active_client_count: usize) {
        if active_client_count == 0 {
            ctx.now_playing_enabled.store(false, Ordering::Release);
            let should_clear = {
                let mut st = ctx.state.borrow_mut();
                let was = st.now_playing_was_active;
                st.now_playing_was_active = false;
                st.last_now_playing_poll = None;
                was
            };
            if should_clear {
                if let Ok(mut g) = ctx.last_published_now_playing.lock() {
                    *g = (None, None);
                }
                let _ = crate::service::write_now_playing_ipc(&ctx.config.config_dir, None);
            }
            return;
        }

        ctx.now_playing_enabled.store(true, Ordering::Release);
        let due = {
            let mut st = ctx.state.borrow_mut();
            st.now_playing_was_active = true;
            if st
                .last_now_playing_poll
                .is_none_or(|t| t.elapsed() >= NOW_PLAYING_POLL_INTERVAL)
            {
                st.last_now_playing_poll = Some(Instant::now());
                true
            } else {
                false
            }
        };
        if !due || ctx.now_playing_poll_in_flight.swap(true, Ordering::AcqRel) {
            return;
        }

        let in_flight = Arc::clone(&ctx.now_playing_poll_in_flight);
        let enabled = Arc::clone(&ctx.now_playing_enabled);
        let last_published = Arc::clone(&ctx.last_published_now_playing);
        let config_dir = ctx.config.config_dir.clone();
        let spawned = std::thread::Builder::new()
            .name("velox-smtc-poll".to_owned())
            .spawn(move || {
                struct InFlightReset(Arc<AtomicBool>);
                impl Drop for InFlightReset {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let _reset = InFlightReset(in_flight);

                if !enabled.load(Ordering::Acquire) {
                    return;
                }
                let state = crate::media_control::read_local_now_playing();
                if !enabled.load(Ordering::Acquire) {
                    return;
                }
                let now = Instant::now();
                let should_write = if let Ok(mut guard) = last_published.lock() {
                    let changed = guard.0 != state;
                    let heartbeat_due = state.is_some()
                        && guard.1.is_none_or(|t| {
                            now.saturating_duration_since(t) >= NOW_PLAYING_HEARTBEAT_INTERVAL
                        });
                    if changed || heartbeat_due {
                        guard.0 = state.clone();
                        guard.1 = state.as_ref().map(|_| now);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if should_write && enabled.load(Ordering::Acquire) {
                    if let Err(err) =
                        crate::service::write_now_playing_ipc(&config_dir, state.as_ref())
                    {
                        tracing::debug!(error = %err, "write_now_playing_ipc failed");
                    }
                }
            });
        if spawned.is_err() {
            ctx.now_playing_poll_in_flight.store(false, Ordering::Release);
        }
    }

    /// Polls `host_file_push_status.json` ONLY while a Case-A IPC file transfer is active, and
    /// expires finished card transfer badges after ~4s (zero disk I/O when idle).
    fn tick_card_transfers_and_ipc_status(ctx: &DashboardContext) -> bool {
        let mut dirty = false;
        let now = Instant::now();

        let (ipc_active, ipc_key_opt) = {
            let st = ctx.state.borrow();
            (st.ipc_file_push_active, st.ipc_file_push_target_key.clone())
        };
        if ipc_active {
            if let Some(status) = crate::service::read_host_file_push_status(&ctx.config.config_dir)
            {
                let key = ipc_key_opt
                    .unwrap_or_else(|| card_transfer_key_for_name(&status.target_client_name));
                let progress_01 = if status.finished && status.error.is_none() {
                    1.0
                } else if status.total_bytes > 0 {
                    ((status.bytes_sent as f64) / (status.total_bytes as f64)).clamp(0.0, 1.0)
                        as f32
                } else if status.total_files > 0 {
                    ((status.files_done as f32) / (status.total_files as f32)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let pct = (progress_01 * 100.0).round().clamp(0.0, 100.0) as u8;
                let failed = status.finished && status.error.is_some();
                let completed = status.finished && status.error.is_none();
                let detail = if completed {
                    tr("✓ Inviato").to_owned()
                } else if let Some(ref err) = status.error {
                    if err.to_ascii_lowercase().contains("annull")
                        || err.to_ascii_lowercase().contains("cancel")
                    {
                        tr("Invio annullato").to_owned()
                    } else {
                        tr("Invio non riuscito").to_owned()
                    }
                } else if status.total_bytes > 0 {
                    format!(
                        "{pct}% · {} / {}",
                        format_compact_bytes(status.bytes_sent),
                        format_compact_bytes(status.total_bytes)
                    )
                } else {
                    format!("{pct}%")
                };
                let filename = if status.root_name.trim().is_empty() {
                    tr("Invio in corso…").to_owned()
                } else {
                    status.root_name.clone()
                };
                let new_vm = CardTransferVm {
                    active: status.active && !status.finished,
                    filename,
                    progress_01,
                    detail,
                    completed,
                    failed,
                };
                let mut st = ctx.state.borrow_mut();
                let changed = st
                    .card_transfers
                    .get(&key)
                    .is_none_or(|prev| prev.vm != new_vm);
                let clear_at = if status.finished {
                    Some(now + Duration::from_secs(CARD_TRANSFER_BADGE_CLEAR_SECS))
                } else {
                    None
                };
                st.card_transfers.insert(
                    key,
                    CardTransferState {
                        is_ipc_host_push: true,
                        vm: new_vm,
                        clear_at,
                    },
                );
                if status.finished {
                    st.ipc_file_push_active = false;
                    st.ipc_file_push_target_key = None;
                    st.ipc_file_push_started_at = None;
                    st.ipc_file_push_cancel_at = None;
                    drop(st);
                    crate::service::clear_host_file_push_status(&ctx.config.config_dir);
                    if let Some(err) = status.error {
                        set_home_feedback(ctx, err, true);
                    }
                }
                if changed || status.finished {
                    dirty = true;
                }
            } else {
                // If active client disconnected mid-push, user cancelled before status appeared,
                // or service never reported status within 20s, settle cleanly so the card never sticks.
                let (active_count, _) = current_active_clients(ctx);
                let mut st = ctx.state.borrow_mut();
                let cancel_timed_out = st
                    .ipc_file_push_cancel_at
                    .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(4));
                let start_timed_out = st
                    .ipc_file_push_started_at
                    .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(20));
                if active_count == 0 || cancel_timed_out || start_timed_out {
                    st.ipc_file_push_active = false;
                    st.ipc_file_push_started_at = None;
                    st.ipc_file_push_cancel_at = None;
                    if let Some(key) = st.ipc_file_push_target_key.take() {
                        if let Some(tx) = st.card_transfers.get_mut(&key) {
                            tx.vm.active = false;
                            tx.vm.failed = true;
                            tx.vm.detail = if cancel_timed_out {
                                tr("Invio annullato").to_owned()
                            } else if active_count == 0 {
                                tr("Connessione chiusa.").to_owned()
                            } else {
                                tr("Invio non riuscito").to_owned()
                            };
                            tx.clear_at =
                                Some(now + Duration::from_secs(CARD_TRANSFER_BADGE_CLEAR_SECS));
                            dirty = true;
                        }
                    }
                }
            }
        }

        // Expire completed/failed card transfer badges after ~4s without extra timers.
        let mut st = ctx.state.borrow_mut();
        if !st.card_transfers.is_empty() {
            let before = st.card_transfers.len();
            st.card_transfers
                .retain(|_, tx| tx.clear_at.is_none_or(|deadline| now < deadline));
            if st.card_transfers.len() != before {
                dirty = true;
            }
        }
        dirty
    }

    /// Starts a hybrid file send toward either:
    /// - Case A: a currently connected client on this PC (via `service::write_host_file_push_request`), or
    /// - Case B: an online saved peer via headless QUIC (`0%` GPU video, `send_push_stream` + `FileTransferV2`).
    unsafe fn start_card_file_transfer(
        hwnd: HWND,
        ctx: &DashboardContext,
        target: ComboEntry,
        paths: Vec<PathBuf>,
    ) {
        let clean_paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| {
                p.to_str()
                    .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0') && s.len() <= 4096)
            })
            .take(MAX_CARD_DROP_PATHS)
            .collect();
        if clean_paths.is_empty() {
            set_home_feedback(ctx, tr("File non valido o non accessibile.").to_owned(), true);
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }

        let target_key = card_transfer_key_for_combo(&target);
        let (target_name, is_online, saved_friend_opt) = match &target {
            ComboEntry::RemoteFriend { entry, online, .. } => {
                (entry.name.clone(), *online, Some(entry.clone()))
            }
            ComboEntry::LocalInvite { entry } => (entry.name.clone(), false, None),
            ComboEntry::DiscoveredPeer(peer) => (peer.name.clone(), peer.online, None),
            ComboEntry::TailscalePeer(peer) => (peer.name.clone(), peer.online, None),
        };

        // Case A: Target is an actively connected client on this PC.
        if let Some(exact_client_name) = find_matching_active_client_name(ctx, &target_name) {
            start_ipc_host_file_push(hwnd, ctx, target_key, exact_client_name, clean_paths);
            return;
        }

        // Case B: Target is another PC / Phone card.
        let Some(friend) = saved_friend_opt else {
            if !is_online {
                set_home_feedback(
                    ctx,
                    tr("Il dispositivo è offline: accendilo o connettiti prima di inviare file.")
                        .to_owned(),
                    false,
                );
            } else {
                set_home_feedback(
                    ctx,
                    tr("Collega prima questo dispositivo (1 click su Connetti) per inviare file direttamente.")
                        .to_owned(),
                    false,
                );
            }
            let _ = InvalidateRect(hwnd, None, false);
            return;
        };

        if !is_online {
            set_home_feedback(
                ctx,
                tr("Il dispositivo è offline: accendilo o connettiti prima di inviare file.")
                    .to_owned(),
                false,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }

        spawn_headless_card_file_push(hwnd, ctx, target_key, friend, clean_paths);
    }

    unsafe fn start_ipc_host_file_push(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_key: String,
        target_client_name: String,
        paths: Vec<PathBuf>,
    ) {
        {
            let st = ctx.state.borrow();
            if st.ipc_file_push_active
                || st
                    .card_transfers
                    .get(&target_key)
                    .is_some_and(|tx| tx.vm.active)
            {
                set_home_feedback(
                    ctx,
                    tr("Trasferimento già in corso su questo dispositivo.").to_owned(),
                    false,
                );
                let _ = InvalidateRect(hwnd, None, false);
                return;
            }
        }
        let path_strings: Vec<String> = paths
            .iter()
            .filter_map(|p| p.to_str().map(ToOwned::to_owned))
            .collect();
        if path_strings.is_empty() {
            set_home_feedback(ctx, tr("File non valido o non accessibile.").to_owned(), true);
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }
        let filename_label = summarize_paths_label(&paths);
        crate::service::clear_host_file_push_status(&ctx.config.config_dir);
        let req = HostFilePushRequest {
            target_client_name: target_client_name.clone(),
            paths: path_strings,
        };
        match crate::service::write_host_file_push_request(&ctx.config.config_dir, &req) {
            Ok(()) => {
                let mut st = ctx.state.borrow_mut();
                st.ipc_file_push_active = true;
                st.ipc_file_push_target_key = Some(target_key.clone());
                st.ipc_file_push_started_at = Some(Instant::now());
                st.ipc_file_push_cancel_at = None;
                st.card_transfers.insert(
                    target_key,
                    CardTransferState {
                        is_ipc_host_push: true,
                        vm: CardTransferVm {
                            active: true,
                            filename: filename_label,
                            progress_01: 0.0,
                            detail: tr("Invio in corso…").to_owned(),
                            completed: false,
                            failed: false,
                        },
                        clear_at: None,
                    },
                );
            }
            Err(err) => {
                set_home_feedback(ctx, err, true);
            }
        }
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn spawn_headless_card_file_push(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_key: String,
        friend: FriendEntry,
        paths: Vec<PathBuf>,
    ) {
        {
            let st = ctx.state.borrow();
            if st
                .card_transfers
                .get(&target_key)
                .is_some_and(|tx| tx.vm.active)
            {
                set_home_feedback(
                    ctx,
                    tr("Trasferimento già in corso su questo dispositivo.").to_owned(),
                    false,
                );
                let _ = InvalidateRect(hwnd, None, false);
                return;
            }
        }

        let cancel_flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut map) = ctx.card_transfer_cancels.lock() {
            map.insert(target_key.clone(), Arc::clone(&cancel_flag));
        }

        let filename_label = summarize_paths_label(&paths);
        let local_name = ctx.state.borrow().live.device_name.clone();
        {
            let mut st = ctx.state.borrow_mut();
            st.card_transfers.insert(
                target_key.clone(),
                CardTransferState {
                    is_ipc_host_push: false,
                    vm: CardTransferVm {
                        active: true,
                        filename: filename_label.clone(),
                        progress_01: 0.0,
                        detail: tr("Connessione…").to_owned(),
                        completed: false,
                        failed: false,
                    },
                    clear_at: None,
                },
            );
        }
        let _ = InvalidateRect(hwnd, None, false);

        let updates = Arc::clone(&ctx.card_transfer_updates);
        let cancels = Arc::clone(&ctx.card_transfer_cancels);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let global_shutdown = Arc::clone(&ctx.config.shutdown);

        let push_update = move |upd: CardTransferUpdate| {
            if let Ok(mut list) = updates.lock() {
                // Coalesce pending non-terminal progress updates for the same card key.
                if upd.vm.active {
                    if let Some(existing) = list
                        .iter_mut()
                        .rev()
                        .find(|u| u.target_key == upd.target_key && u.vm.active)
                    {
                        *existing = upd;
                        let _ = post_message_if_alive(
                            &hwnd_slot,
                            hwnd_raw,
                            WM_VELOX_CARD_TRANSFER_UPDATE,
                        );
                        return;
                    }
                }
                list.push(upd);
            }
            let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_CARD_TRANSFER_UPDATE);
        };

        let fallback_key = target_key.clone();
        let spawned = std::thread::Builder::new()
            .name("velox-card-quic-push".to_owned())
            .spawn(move || {
                struct CancelMapGuard {
                    map: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
                    key: String,
                }
                impl Drop for CancelMapGuard {
                    fn drop(&mut self) {
                        if let Ok(mut g) = self.map.lock() {
                            g.remove(&self.key);
                        }
                    }
                }
                let _cancel_cleanup = CancelMapGuard {
                    map: cancels,
                    key: target_key.clone(),
                };

                let emit_fail = |detail: String, toast: String| {
                    push_update(CardTransferUpdate {
                        target_key: target_key.clone(),
                        vm: CardTransferVm {
                            active: false,
                            filename: filename_label.clone(),
                            progress_01: 0.0,
                            detail,
                            completed: false,
                            failed: true,
                        },
                        feedback: Some((toast, true)),
                    });
                };

                let bundle = match scan_card_drop_paths(&paths) {
                    Ok(b) => b,
                    Err(err) => {
                        emit_fail(
                            tr("Invio non riuscito").to_owned(),
                            format!("{}: {err}", tr("File non valido o non accessibile.")),
                        );
                        return;
                    }
                };
                let safe_root = sanitize_transfer_root_name(&bundle.root_name);
                let total_files = u32::try_from(bundle.files.len()).unwrap_or(u32::MAX);
                let total_bytes = bundle.total_bytes;

                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    emit_fail(
                        tr("Invio non riuscito").to_owned(),
                        tr("Invio non riuscito").to_owned(),
                    );
                    return;
                };

                let result: Result<(), String> = rt.block_on(async {
                    let candidates = crate::kvm::ordered_kvm_candidate_addrs(&friend);
                    if candidates.is_empty() {
                        return Err(tr("Nessun indirizzo disponibile per questo dispositivo.").to_owned());
                    }

                    let hello = ControlMessage::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        client_platform: PlatformKind::Windows,
                        client_name: local_name.clone(),
                        preferred_codec: CodecId::H264,
                        max_width: 1280,
                        max_height: 720,
                        max_fps: 30,
                        pairing_code: Some(friend.friend_secret.clone()),
                    };

                    let mut connected: Option<(
                        QuicClientSession,
                        tokio::sync::mpsc::Receiver<ClientEvent>,
                    )> = None;
                    let mut last_err = tr("Dispositivo non raggiungibile: verifica che Velox sia aperto.").to_owned();
                    for (_, raw_addr) in candidates {
                        if cancel_flag.load(Ordering::Acquire)
                            || global_shutdown.load(Ordering::Acquire)
                        {
                            return Err(tr("Invio annullato").to_owned());
                        }
                        let resolved: Vec<std::net::SocketAddr> =
                            match raw_addr.parse::<std::net::SocketAddr>() {
                                Ok(sa) => vec![sa],
                                Err(_) => match tokio::net::lookup_host(&raw_addr).await {
                                    Ok(it) => it.collect(),
                                    Err(e) => {
                                        last_err = e.to_string();
                                        continue;
                                    }
                                },
                            };
                        for addr in resolved {
                            if cancel_flag.load(Ordering::Acquire)
                                || global_shutdown.load(Ordering::Acquire)
                            {
                                return Err(tr("Invio annullato").to_owned());
                            }
                            match QuicClientSession::connect_with_options(
                                None,
                                addr,
                                Some(&friend.cert_sha256),
                                hello.clone(),
                                QualityProfile::Balanced,
                                Duration::from_secs(6),
                            )
                            .await
                            {
                                Ok((session, events)) => {
                                    // Headless 0% GPU: disable video capture & audio on remote host immediately.
                                    let _ = session.set_kvm_only_mode(true);
                                    let _ = session.set_audio_mute(true);
                                    connected = Some((session, events));
                                    break;
                                }
                                Err(err) => {
                                    last_err = summarize_client_failure(&err.to_string());
                                }
                            }
                        }
                        if connected.is_some() {
                            break;
                        }
                    }

                    let Some((session, mut events)) = connected else {
                        return Err(last_err);
                    };
                    let session = Arc::new(session);

                    // Drain control/events channel cleanly without dropping it, and honor remote
                    // `FileTransferV2(Cancel)` immediately.
                    let remote_cancel_flag = Arc::clone(&cancel_flag);
                    let events_drain_task = tokio::spawn(async move {
                        while let Some(ev) = events.recv().await {
                            if let ClientEvent::FileTransferV2(ctrl) = ev {
                                if ctrl.action == AetherFileTransferAction::Cancel {
                                    remote_cancel_flag.store(true, Ordering::SeqCst);
                                    break;
                                }
                            }
                        }
                    });

                    let transfer_id = generate_transfer_id();
                    let transfer_id_str = format!("card-{transfer_id:x}");

                    let offer_ctrl = AetherFileTransferControl {
                        schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                        transfer_id: transfer_id_str.clone(),
                        action: AetherFileTransferAction::Offer,
                        root_name: safe_root.clone(),
                        total_files,
                        total_bytes,
                        transferred_bytes: 0,
                        sha256_hex: None,
                    };
                    if offer_ctrl.validate().is_ok() {
                        let _ = session.send_file_transfer_v2(offer_ctrl).await;
                    }

                    let last_pct = Arc::new(std::sync::atomic::AtomicU8::new(255));
                    let last_v2_bucket = Arc::new(std::sync::atomic::AtomicU8::new(0));
                    let rt_handle = tokio::runtime::Handle::current();
                    let cb_session = Arc::clone(&session);
                    let cb_xfer_id = transfer_id_str.clone();
                    let cb_root = safe_root.clone();
                    let cb_updates = push_update.clone();
                    let cb_key = target_key.clone();
                    let cb_fname = filename_label.clone();
                    let progress_cb: velox_core::file_sync::ProgressCallback =
                        Arc::new(move |prog: FileTransferProgress| {
                            let frac = if prog.total_bytes > 0 {
                                ((prog.bytes_done as f64) / (prog.total_bytes as f64))
                                    .clamp(0.0, 1.0) as f32
                            } else if prog.total_files > 0 {
                                ((prog.files_done as f32) / (prog.total_files as f32))
                                    .clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let pct = (frac * 100.0).round().clamp(0.0, 100.0) as u8;
                            if last_pct.swap(pct, Ordering::AcqRel) == pct {
                                return;
                            }
                            let bucket = pct / 10;
                            if bucket > 0
                                && bucket < 10
                                && last_v2_bucket.swap(bucket, Ordering::AcqRel) != bucket
                            {
                                let clamped_sent = if total_bytes > 0 {
                                    prog.bytes_done.min(total_bytes)
                                } else {
                                    prog.bytes_done
                                };
                                let prog_ctrl = AetherFileTransferControl {
                                    schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                    transfer_id: cb_xfer_id.clone(),
                                    action: AetherFileTransferAction::Progress,
                                    root_name: cb_root.clone(),
                                    total_files,
                                    total_bytes,
                                    transferred_bytes: clamped_sent,
                                    sha256_hex: None,
                                };
                                if prog_ctrl.validate().is_ok() {
                                    let sess = Arc::clone(&cb_session);
                                    rt_handle.spawn(async move {
                                        let _ = sess.send_file_transfer_v2(prog_ctrl).await;
                                    });
                                }
                            }
                            let detail = if prog.total_bytes > 0 {
                                format!(
                                    "{pct}% · {} / {}",
                                    format_compact_bytes(prog.bytes_done),
                                    format_compact_bytes(prog.total_bytes)
                                )
                            } else {
                                format!("{pct}%")
                            };
                            cb_updates(CardTransferUpdate {
                                target_key: cb_key.clone(),
                                vm: CardTransferVm {
                                    active: true,
                                    filename: cb_fname.clone(),
                                    progress_01: frac,
                                    detail,
                                    completed: false,
                                    failed: false,
                                },
                                feedback: None,
                            });
                        });

                    let (send, recv) = match session.open_file_transfer_stream().await {
                        Ok(pair) => pair,
                        Err(e) => {
                            events_drain_task.abort();
                            session.disconnect("card_file_transfer_error");
                            return Err(summarize_client_failure(&e.to_string()));
                        }
                    };

                    let push_res = match send_push_stream(
                        send,
                        recv,
                        transfer_id,
                        &bundle,
                        true,
                        false,
                        Some(Arc::clone(&cancel_flag)),
                        Some(Arc::clone(&progress_cb)),
                    )
                    .await
                    {
                        Err(FileSyncError::ResumeHandshakeUnsupported) => {
                            let (send2, recv2) = match session.open_file_transfer_stream().await {
                                Ok(pair) => pair,
                                Err(e) => {
                                    events_drain_task.abort();
                                    session.disconnect("card_file_transfer_error");
                                    return Err(summarize_client_failure(&e.to_string()));
                                }
                            };
                            send_push_stream_legacy(
                                send2,
                                recv2,
                                transfer_id,
                                &bundle,
                                true,
                                false,
                                Some(Arc::clone(&cancel_flag)),
                                Some(progress_cb),
                                None,
                            )
                            .await
                        }
                        other => other,
                    };

                    match push_res {
                        Ok(_ack) => {
                            let done_ctrl = AetherFileTransferControl {
                                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                transfer_id: transfer_id_str,
                                action: AetherFileTransferAction::Completed,
                                root_name: safe_root,
                                total_files,
                                total_bytes,
                                transferred_bytes: total_bytes,
                                sha256_hex: None,
                            };
                            if done_ctrl.validate().is_ok() {
                                let _ = session.send_file_transfer_v2(done_ctrl).await;
                                tokio::time::sleep(Duration::from_millis(65)).await;
                            }
                            events_drain_task.abort();
                            session.disconnect("card_file_transfer_done");
                            Ok(())
                        }
                        Err(FileSyncError::Cancelled) => {
                            let cancel_ctrl = AetherFileTransferControl {
                                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                                transfer_id: transfer_id_str,
                                action: AetherFileTransferAction::Cancel,
                                root_name: safe_root,
                                total_files,
                                total_bytes,
                                transferred_bytes: 0,
                                sha256_hex: None,
                            };
                            if cancel_ctrl.validate().is_ok() {
                                let _ = session.send_file_transfer_v2(cancel_ctrl).await;
                                tokio::time::sleep(Duration::from_millis(65)).await;
                            }
                            events_drain_task.abort();
                            session.disconnect("card_file_transfer_cancelled");
                            Err(tr("Invio annullato").to_owned())
                        }
                        Err(err) => {
                            events_drain_task.abort();
                            session.disconnect("card_file_transfer_error");
                            Err(err.to_string())
                        }
                    }
                });

                match result {
                    Ok(()) => {
                        push_update(CardTransferUpdate {
                            target_key,
                            vm: CardTransferVm {
                                active: false,
                                filename: filename_label,
                                progress_01: 1.0,
                                detail: tr("✓ Inviato").to_owned(),
                                completed: true,
                                failed: false,
                            },
                            feedback: None,
                        });
                    }
                    Err(err) => {
                        let is_cancel = cancel_flag.load(Ordering::Acquire)
                            || err == tr("Invio annullato");
                        let detail = if is_cancel {
                            tr("Invio annullato").to_owned()
                        } else {
                            tr("Invio non riuscito").to_owned()
                        };
                        emit_fail(detail, err);
                    }
                }
            });
        if spawned.is_err() {
            if let Ok(mut map) = ctx.card_transfer_cancels.lock() {
                map.remove(&fallback_key);
            }
            ctx.state.borrow_mut().card_transfers.remove(&fallback_key);
            set_home_feedback(ctx, tr("Invio non riuscito").to_owned(), true);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    /// Handles `WM_DROPFILES` on the Dashboard window (UIPI-safe from Explorer).
    unsafe fn handle_dashboard_drop_files(hwnd: HWND, ctx: &DashboardContext, wparam: WPARAM) {
        let hdrop = HDROP(wparam.0 as *mut std::ffi::c_void);
        if hdrop.is_invalid() {
            return;
        }
        let _drop_guard = DropHandleGuard(hdrop);

        // Block drops while any modal dialog or incoming connection approval prompt is active.
        if ctx.modal_open.get() || ctx.state.borrow().pending_approval.is_some() {
            return;
        }

        let mut pt = POINT::default();
        let _ = DragQueryPoint(hdrop, &mut pt);
        let dpi = ctx.dpi.get().max(96);
        let scale = 96.0 / (dpi as f32);
        let dip_x = (pt.x as f32) * scale;
        let dip_y = (pt.y as f32) * scale;

        let count = DragQueryFileW(hdrop, u32::MAX, None) as usize;
        if count == 0 {
            return;
        }
        let capped = count.min(MAX_CARD_DROP_PATHS);
        let mut paths = Vec::with_capacity(capped);
        for idx in 0..capped {
            let needed = DragQueryFileW(hdrop, idx as u32, None) as usize;
            if needed == 0 || needed > 4096 {
                continue;
            }
            let mut buf = vec![0u16; needed + 1];
            let written = DragQueryFileW(hdrop, idx as u32, Some(&mut buf)) as usize;
            if written > 0 && written <= buf.len() && !buf[..written].contains(&0) {
                let os = std::ffi::OsString::from_wide(&buf[..written]);
                let path = PathBuf::from(os);
                if !path.as_os_str().is_empty() {
                    paths.push(path);
                }
            }
        }
        if paths.is_empty() {
            return;
        }

        let active_client_name = current_active_client_name(ctx);
        let has_active_session = active_client_name.is_some();
        let has_now_playing = has_active_session
            && ctx
                .last_published_now_playing
                .lock()
                .ok()
                .is_some_and(|g| g.0.is_some());
        let hit_combo_entry: Option<ComboEntry> = {
            let st = ctx.state.borrow();
            if st.active_view == NavView::Home
                && st.pending_approval.is_none()
                && !ctx.modal_open.get()
            {
                let (cards, _) = build_home_cards_and_guests_vm(&st.combo_items, &st.search_query);
                let own_tag = st
                    .live
                    .user_tag
                    .clone()
                    .or_else(|| st.settings.current_user_tag());
                let has_universal = resolve_universal_connect_cta(&st.search_query).is_some();
                let has_tag_cta = !has_universal
                    && resolve_direct_tag_search_cta(
                        &st.search_query,
                        &st.combo_items,
                        own_tag.as_deref(),
                    )
                    .is_some_and(|cand| {
                        !st.cloud_search_results
                            .iter()
                            .any(|p| p.user_tag.eq_ignore_ascii_case(&cand))
                    });
                let cloud_count = if has_universal {
                    0
                } else {
                    st.cloud_search_results.len()
                };
                let cloud_loading = st.cloud_search_loading && !has_universal;
                let has_search_empty_notice = !st.search_query.trim().is_empty()
                    && cards.is_empty()
                    && !has_universal
                    && cloud_count == 0
                    && !cloud_loading
                    && !has_tag_cta;
                let metrics = HomeScrollMetrics {
                    canvas_w: st.canvas_w,
                    canvas_h: st.canvas_h,
                    has_active_session,
                    has_phone_controls: has_active_phone_controls(
                        &st,
                        active_client_name.as_deref(),
                    ),
                    has_now_playing,
                    has_universal_cta: has_universal,
                    pending_friend_count: st.pending_cloud_requests.len(),
                    cloud_search_count: cloud_count,
                    cloud_search_loading: cloud_loading,
                    has_tag_cta,
                    card_count: cards.len(),
                    has_search_empty_notice,
                };
                let card_indices: Vec<usize> = cards.iter().map(|c| c.index).collect();
                device_card_index_at_point(metrics, st.grid_scroll_y, &card_indices, dip_x, dip_y)
                    .and_then(|idx| st.combo_items.get(idx).cloned())
            } else {
                None
            }
        };

        if let Some(entry) = hit_combo_entry {
            start_card_file_transfer(hwnd, ctx, entry, paths);
            return;
        }

        // Fallback: if dropped outside a card while exactly 1 remote client is connected, send to it!
        let (active_count, active_names) = current_active_clients(ctx);
        if active_count == 1 {
            if let Some(client_name) = active_names.into_iter().next() {
                let matching_entry = {
                    let st = ctx.state.borrow();
                    st.combo_items.iter().find(|item| match item {
                        ComboEntry::RemoteFriend { entry, .. } => {
                            entry.name.trim().eq_ignore_ascii_case(client_name.trim())
                        }
                        ComboEntry::DiscoveredPeer(p) => {
                            p.name.trim().eq_ignore_ascii_case(client_name.trim())
                        }
                        ComboEntry::TailscalePeer(p) => {
                            p.name.trim().eq_ignore_ascii_case(client_name.trim())
                        }
                        ComboEntry::LocalInvite { .. } => false,
                    })
                    .cloned()
                };
                let key = matching_entry
                    .as_ref()
                    .map(card_transfer_key_for_combo)
                    .unwrap_or_else(|| card_transfer_key_for_name(&client_name));
                start_ipc_host_file_push(hwnd, ctx, key, client_name, paths);
                return;
            }
        }

        set_active_view_feedback(
            ctx,
            tr("Trascina il file sopra la card di un dispositivo online").to_owned(),
            false,
        );
        let _ = InvalidateRect(hwnd, None, false);
    }

    fn post_message_if_alive(hwnd_slot: &AtomicIsize, hwnd_raw: isize, msg: u32) -> bool {
        if hwnd_slot.load(Ordering::SeqCst) == hwnd_raw && hwnd_raw != 0 {
            let target_hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
            return unsafe { PostMessageW(target_hwnd, msg, WPARAM(0), LPARAM(0)) }.is_ok();
        }
        false
    }

    /// Formats the optional Home header update pill. Returns `None` unless an update is available
    /// or actively downloading (zero fixed `"Controllo..."` clutter in Home!).
    fn format_header_update_pill(
        busy: UpdateBusy,
        available_ver: Option<&str>,
    ) -> (Option<String>, bool) {
        match busy {
            UpdateBusy::Downloading => (Some(tr("Download...").to_owned()), false),
            UpdateBusy::Idle => match available_ver {
                Some(ver) => {
                    let clean = ver.trim_start_matches(['v', 'V']);
                    (
                        Some(pick(
                            format!("Aggiorna v{clean}"),
                            format!("Update v{clean}"),
                        )),
                        true,
                    )
                }
                None => (None, false),
            },
            UpdateBusy::Checking => (None, false),
        }
    }

    fn format_settings_update_row(
        busy: UpdateBusy,
        available: Option<&AvailableUpdate>,
    ) -> (String, String, bool, bool) {
        match busy {
            UpdateBusy::Checking => (
                pick(
                    format!("Velox v{APP_VERSION} · controllo in corso..."),
                    format!("Velox v{APP_VERSION} · checking..."),
                ),
                tr("Controllo...").to_owned(),
                false,
                true,
            ),
            UpdateBusy::Downloading => (
                tr("Download aggiornamento in corso...").to_owned(),
                tr("Download...").to_owned(),
                false,
                true,
            ),
            UpdateBusy::Idle => match available {
                Some(upd) => {
                    let clean = upd.version.trim_start_matches(['v', 'V']);
                    let is_major = crate::updater::is_major_update(APP_VERSION, &upd.version);
                    (
                        if is_major {
                            pick(
                                format!("Major Update v{clean} pronta ({})", upd.source_label),
                                format!("Major Update v{clean} ready ({})", upd.source_label),
                            )
                        } else {
                            pick(
                                format!("Nuova versione v{clean} pronta ({})", upd.source_label),
                                format!("New version v{clean} ready ({})", upd.source_label),
                            )
                        },
                        pick(format!("Installa v{clean}"), format!("Install v{clean}")),
                        true,
                        false,
                    )
                }
                None => (
                    pick(
                        format!("Versione installata: Velox v{APP_VERSION}"),
                        format!("Installed version: Velox v{APP_VERSION}"),
                    ),
                    tr("Controlla aggiornamenti").to_owned(),
                    false,
                    false,
                ),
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
            set_active_view_feedback(ctx, msg, is_err);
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
            set_home_feedback(ctx, tr("Sto cercando i dispositivi...").to_owned(), false);
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }

        let (self_lan_ip, self_ts_ip, fallback_sig, own_velox_id, cloud_url_opt) = {
            let st = ctx.state.borrow();
            (
                st.live.lan_ip.clone(),
                st.live.tailscale_ip.clone(),
                st.live.signaling_server.clone(),
                st.live.velox_id.clone(),
                st.settings
                    .effective_cloud_signaling_url()
                    .map(ToOwned::to_owned),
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
        let friends_store = Arc::clone(&ctx.config.friends_store);
        let config_dir_for_cloud = ctx.config.config_dir.clone();
        let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;

        let spawn_res = std::thread::Builder::new()
            .name("velox-peer-refresh".to_owned())
            .spawn(move || {
                let _reset = ResetAtomicFlagGuard(in_flight);

                let mut local_ips = discover_local_lan_ips();
                if !self_lan_ip.trim().is_empty() && !local_ips.contains(&self_lan_ip) {
                    local_ips.push(self_lan_ip);
                }
                if let Some(ref ts) = self_ts_ip {
                    if !ts.trim().is_empty() && !local_ips.contains(ts) {
                        local_ips.push(ts.clone());
                    }
                }

                // 1. Discover LAN + mDNS Velox hosts (works even without Tailscale!)
                let lan_mdns_peers =
                    discover_lan_and_mdns_peers(Duration::from_millis(600), &local_ips);

                // 2. Discover Tailscale peers + probe online ones with `VLXDISC1` to detect
                //    active Velox hosts (`velox_ready = true`) and ignore idle/non-Velox devices.
                let ts_peers = super::discover_tailscale_status_peers(self_ts_ip.as_deref());
                let online_ts_ips: Vec<String> = ts_peers
                    .iter()
                    .filter(|p| p.online)
                    .map(|p| p.ip.clone())
                    .collect();
                let ts_velox_peers = if !online_ts_ips.is_empty() {
                    probe_unicast_velox_peers(
                        &online_ts_ips,
                        Duration::from_millis(350),
                        &local_ips,
                    )
                } else {
                    Vec::new()
                };
                let discovered_velox = merge_discovered_velox_peers(lan_mdns_peers, ts_velox_peers);

                // Auto-learn and persist LAN MAC addresses for saved devices (enables 1-tap WoL once offline).
                if discovered_velox.iter().any(|p| p.mac_address.is_some()) {
                    let _ = with_locked_friends_store(&friends_store, |store| {
                        let mut staged = if friends_path.is_file() {
                            FriendsStore::load(&friends_path)
                        } else {
                            store.clone()
                        };
                        if sync_discovered_macs_to_store(&mut staged, &discovered_velox) {
                            staged
                                .save(&friends_path)
                                .map_err(|e| format_config_write_error(&e))?;
                            apply_shared_secret_acl_if_needed(&friends_path);
                            *store = staged;
                        }
                        Ok(())
                    });
                }

                // 3. Query P2P signaling presence for saved devices.
                let mut online_ids =
                    query_signaling_online_friends(&remote_friends, fallback_sig.as_deref());

                // 4. Query Global Cloud Signaling presence (`cloud_presence`) so saved friends
                //    anywhere in the world show live green `Online` dots!
                if let Some(ref cloud_url) = cloud_url_opt {
                    if !remote_friends.is_empty() && !own_velox_id.trim().is_empty() {
                        if let Ok(owner_token) =
                            load_or_create_cloud_owner_token(&config_dir_for_cloud)
                        {
                            let peer_ids: Vec<String> = remote_friends
                                .iter()
                                .map(|f| f.velox_id.clone())
                                .collect();
                            if let Ok(statuses) = cloud_presence(
                                cloud_url,
                                &own_velox_id,
                                &owner_token,
                                &peer_ids,
                            ) {
                                let mut pubkey_updates: Vec<(String, String)> = Vec::new();
                                for (vid, summary) in statuses {
                                    if summary.online {
                                        online_ids.insert(vid.clone());
                                    }
                                    if let Ok(valid_pk) =
                                        validate_inbox_pubkey_b64(&summary.inbox_pubkey)
                                    {
                                        pubkey_updates.push((vid, valid_pk));
                                    }
                                }
                                if !pubkey_updates.is_empty() {
                                    let _ = with_locked_friends_store(&friends_store, |store| {
                                        let mut staged = if friends_path.is_file() {
                                            FriendsStore::load(&friends_path)
                                        } else {
                                            store.clone()
                                        };
                                        let mut changed = false;
                                        for (vid, pk) in &pubkey_updates {
                                            for entry in &mut staged.entries {
                                                if entry.velox_id.eq_ignore_ascii_case(vid)
                                                    && entry.inbox_pubkey.as_deref()
                                                        != Some(pk.as_str())
                                                {
                                                    entry.inbox_pubkey = Some(pk.clone());
                                                    changed = true;
                                                }
                                            }
                                        }
                                        if changed {
                                            staged
                                                .save(&friends_path)
                                                .map_err(|e| format_config_write_error(&e))?;
                                            apply_shared_secret_acl_if_needed(&friends_path);
                                            *store = staged;
                                        }
                                        Ok(())
                                    });
                                }
                            }
                        }
                    }
                }

                if let Ok(mut guard) = refresh_state.lock() {
                    guard.tailscale_peers = ts_peers;
                    guard.discovered_velox_peers = discovered_velox;
                    guard.online_friend_ids = online_ids;
                    guard.manual_trigger = manual;
                }
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_PEERS_UPDATED);
            });

        if spawn_res.is_err() {
            ctx.peer_refresh_in_flight.store(false, Ordering::SeqCst);
            if manual {
                set_home_feedback(ctx, tr("Errore avvio scansione dispositivi.").to_owned(), true);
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

            set_active_view_feedback(ctx, tr("Controllo aggiornamenti...").to_owned(), false);
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }

        let (candidate_ips, self_ts_ip) = {
            let st = ctx.state.borrow();
            let mut ips = Vec::with_capacity(8);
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
                                    pick(
                                        format!("Disponibile Velox v{clean_ver}"),
                                        format!("Velox v{clean_ver} available"),
                                    ),
                                    false,
                                ));
                            }
                        }
                        Ok(None) => {
                            guard.available_update = None;
                            if show_feedback {
                                guard.pending_feedback = Some((
                                    pick(
                                        format!("Già aggiornato (v{APP_VERSION})"),
                                        format!("Already up to date (v{APP_VERSION})"),
                                    ),
                                    false,
                                ));
                            }
                        }
                        Err(err) => {
                            if show_feedback {
                                guard.pending_feedback = Some((
                                    pick(
                                        format!("Controllo non riuscito: {err}"),
                                        format!("Update check failed: {err}"),
                                    ),
                                    true,
                                ));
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
                guard.pending_feedback = Some((
                    tr("Impossibile avviare il controllo aggiornamenti.").to_owned(),
                    true,
                ));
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
        set_active_view_feedback(
            ctx,
            pick(
                format!("Download Velox v{clean_ver}..."),
                format!("Downloading Velox v{clean_ver}..."),
            ),
            false,
        );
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
                        guard.pending_feedback = Some((
                            tr("Riavvio per installare aggiornamento...").to_owned(),
                            false,
                        ));
                    }
                    if !post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_UPDATE_EVENT) {
                        shutdown.store(true, Ordering::SeqCst);
                    }
                }
                Err(err) => {
                    if let Ok(mut guard) = update_ui.lock() {
                        guard.busy = UpdateBusy::Idle;
                        guard.pending_feedback = Some((
                            pick(
                                format!("Aggiornamento fallito: {err}"),
                                format!("Update failed: {err}"),
                            ),
                            true,
                        ));
                    }
                    let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_UPDATE_EVENT);
                }
            });

        if spawn_res.is_err() {
            if let Ok(mut guard) = ctx.update_ui.lock() {
                guard.busy = UpdateBusy::Idle;
                guard.pending_feedback = Some((
                    tr("Impossibile avviare il download aggiornamento.").to_owned(),
                    true,
                ));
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
        set_home_feedback(
            ctx,
            pick(
                format!("Connessione in corso a {target_label}..."),
                format!("Connecting to {target_label}..."),
            ),
            false,
        );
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
                            fb.message.clear();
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
            set_home_feedback(
                ctx,
                pick(
                    format!("Errore avvio viewer: {err}"),
                    format!("Failed to start viewer: {err}"),
                ),
                true,
            );
        }
    }

    const CLOUD_ADMIN_REQUIRED_MSG: &str =
        "Avvia Velox come Amministratore per usare Directory Globale e Amici.";

    fn requires_admin_for_cloud_actions(ctx: &DashboardContext) -> bool {
        ctx.config.companion_service_mode && !crate::service::is_running_as_admin()
    }

    fn extract_cli_flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    }

    /// Resolves the canonical 32-char lowercase hex `VELOX_RELAY_TOKEN` for launching a relayed
    /// viewer session, normalizing explicit env token/passphrase, `--fp`, `--pair velox://...`
    /// (`velox://pair?...` / `velox://qr?...`), and `--pin` via `velox_core::resolve_canonical_relay_token`.
    fn resolve_viewer_relay_token_hex(
        args: &[String],
        env_relay_token: Option<&str>,
    ) -> Option<String> {
        let (pair_fp, pair_pin) = match extract_cli_flag_value(args, "--pair") {
            Some(uri) => {
                if let Ok(ext) = velox_core::security::parse_extended_pairing_uri(uri) {
                    (Some(ext.base.cert_sha256), Some(ext.base.pairing_code))
                } else if let Ok(qr) = velox_core::qr::parse_velox_qr_uri(uri) {
                    (Some(qr.cert_sha256), None)
                } else {
                    (None, None)
                }
            }
            None => (None, None),
        };
        let cert_sha256 = extract_cli_flag_value(args, "--fp").or(pair_fp.as_deref());
        let fallback_secret = extract_cli_flag_value(args, "--pin").or(pair_pin.as_deref());
        let bytes = velox_core::resolve_canonical_relay_token(
            env_relay_token,
            cert_sha256,
            fallback_secret,
        )?;
        let mut hex = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            let _ = std::fmt::Write::write_fmt(&mut hex, format_args!("{b:02x}"));
        }
        Some(hex)
    }

    fn spawn_viewer_process(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_label: &str,
        args: Vec<String>,
    ) {
        spawn_viewer_process_with_env(hwnd, ctx, target_label, args, ViewerExtraEnv::default());
    }

    fn spawn_viewer_process_with_env(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_label: &str,
        args: Vec<String>,
        extra_env: ViewerExtraEnv,
    ) {
        let Some((viewer_exe, viewer_args)) = resolve_viewer_command(args.clone()) else {
            tracing::warn!("current_exe unavailable on disk; launching embedded viewer in-process");
            launch_viewer_in_process(hwnd, ctx, target_label, args);
            return;
        };

        // [A8] Before spawning `velox-client` with `--cloud-target-id`, if `--system-host` is not
        // running or we are in portable mode, ensure `cloud_register` has been invoked at least
        // once for `(cloud_url, cloud_from_id)` so `POST /api/v1/punch` never receives 404.
        let cloud_url_arg = extract_cli_flag_value(&args, "--cloud-url").map(ToOwned::to_owned);
        let cloud_from_arg = extract_cli_flag_value(&args, "--cloud-from-id")
            .map(|s| s.trim().to_ascii_uppercase());
        let has_cloud_target = extract_cli_flag_value(&args, "--cloud-target-id").is_some();
        let needs_cloud_prereg = has_cloud_target
            && cloud_url_arg.is_some()
            && cloud_from_arg.is_some()
            && extra_env.cloud_owner_token.is_some()
            && (!ctx.config.companion_service_mode || !crate::service::is_system_host_running())
            && !requires_admin_for_cloud_actions(ctx)
            && ctx
                .cloud_registered_target
                .lock()
                .ok()
                .is_none_or(|g| {
                    g.as_ref()
                        != Some(&(
                            cloud_url_arg.clone().unwrap_or_default(),
                            cloud_from_arg.clone().unwrap_or_default(),
                        ))
                });

        if needs_cloud_prereg {
            let (live, own_tag, my_device_name) = {
                let st = ctx.state.borrow();
                let own_tag = resolve_own_user_tag_or_fallback(&st.live, &st.settings);
                let my_name = st.settings.effective_device_name(&ctx.config.host_name);
                (st.live.clone(), own_tag, my_name)
            };
            let config_dir = ctx.config.config_dir.clone();
            let reg_slot = Arc::clone(&ctx.cloud_registered_target);
            let fb_arc = Arc::clone(&ctx.client_feedback);
            let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
            let hwnd_raw = hwnd.0 as isize;
            let cloud_url = cloud_url_arg.unwrap_or_default();
            let cloud_from_id = cloud_from_arg.unwrap_or_default();
            let target_label_owned = target_label.to_owned();

            set_home_feedback(
                ctx,
                pick(
                    format!("Connessione in corso a {target_label}..."),
                    format!("Connecting to {target_label}..."),
                ),
                false,
            );
            let _ = std::thread::Builder::new()
                .name("velox-client-cloud-launch".to_owned())
                .spawn(move || {
                    if let (Some(ref tok), Ok(kp)) = (
                        &extra_env.cloud_owner_token,
                        load_or_create_inbox_keypair(&config_dir),
                    ) {
                        if !live.cert_sha256.trim().is_empty()
                            && cloud_register(
                                &cloud_url,
                                &cloud_from_id,
                                &own_tag,
                                &my_device_name,
                                "windows",
                                &live.cert_sha256,
                                &kp.public_key_b64,
                                tok,
                                live.host_accepting_connections,
                            )
                            .is_ok()
                        {
                            if let Ok(mut slot) = reg_slot.lock() {
                                *slot = Some((cloud_url.clone(), cloud_from_id.clone()));
                            }
                        }
                    }

                    let mut cmd = Command::new(&viewer_exe);
                    cmd.args(&viewer_args)
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .creation_flags(CREATE_NO_WINDOW);
                    if let Some(ref tok) = extra_env.cloud_owner_token {
                        cmd.env("VELOX_CLOUD_OWNER_TOKEN", tok);
                    }
                    if let Some(ref sec) = extra_env.cloud_punch_secret {
                        cmd.env("VELOX_CLOUD_PUNCH_SECRET", sec);
                    }
                    if extract_cli_flag_value(&args, "--relay").is_some() {
                        let env_tok = std::env::var("VELOX_RELAY_TOKEN").ok();
                        if let Some(tok) =
                            resolve_viewer_relay_token_hex(&args, env_tok.as_deref())
                        {
                            cmd.env("VELOX_RELAY_TOKEN", tok);
                        }
                    }
                    match cmd.spawn() {
                        Ok(child) => {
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
                                    fb.message.clear();
                                    fb.is_err = false;
                                }
                            }
                        }
                        Err(err) => {
                            if let Ok(mut fb) = fb_arc.lock() {
                                fb.message = pick(
                                    format!("Errore avvio viewer per {target_label_owned}: {err}"),
                                    format!(
                                        "Failed to start viewer for {target_label_owned}: {err}"
                                    ),
                                );
                                fb.is_err = true;
                            }
                        }
                    }
                    let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_REFRESH_STATUS);
                });
            return;
        }

        let mut cmd = Command::new(&viewer_exe);
        cmd.args(&viewer_args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        // Pass sensitive Cloud Punch token & secret ONLY via environment variables (NEVER in argv!).
        if let Some(ref tok) = extra_env.cloud_owner_token {
            cmd.env("VELOX_CLOUD_OWNER_TOKEN", tok);
        }
        if let Some(ref sec) = extra_env.cloud_punch_secret {
            cmd.env("VELOX_CLOUD_PUNCH_SECRET", sec);
        }
        // When `--relay` is active, pass canonical `VELOX_RELAY_TOKEN` via environment (NEVER in argv!).
        if extract_cli_flag_value(&args, "--relay").is_some() {
            let env_tok = std::env::var("VELOX_RELAY_TOKEN").ok();
            if let Some(tok) = resolve_viewer_relay_token_hex(&args, env_tok.as_deref()) {
                cmd.env("VELOX_RELAY_TOKEN", tok);
            }
        }
        let spawn_res = cmd.spawn();

        match spawn_res {
            Ok(child) => {
                set_home_feedback(
                    ctx,
                    pick(
                        format!("Connessione in corso a {target_label}..."),
                        format!("Connecting to {target_label}..."),
                    ),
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
                                    combined.push_str(&String::from_utf8_lossy(&output.stderr));
                                }
                                let summary = summarize_client_failure(&combined);
                                if let Ok(mut fb) = fb_arc.lock() {
                                    fb.message = summary;
                                    fb.is_err = true;
                                }
                            } else if let Ok(mut fb) = fb_arc.lock() {
                                fb.message.clear();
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

    fn current_stream_profile_and_codec(
        ctx: &DashboardContext,
        settings: &VeloxSettings,
    ) -> (&'static str, &'static str) {
        let st = ctx.state.borrow();
        let profile = if settings.client_target_fps == 120 {
            "ultra120"
        } else {
            match st.selected_quality {
                0 => "cellular",
                2 => "ultra",
                _ => "auto",
            }
        };
        let codec = codec_arg_from_combo_index(st.selected_codec as i32);
        (profile, codec)
    }

    fn is_valid_cloud_velox_id(raw: &str) -> bool {
        let t = raw.trim();
        if t.len() != 13 {
            return false;
        }
        let upper = t.to_ascii_uppercase();
        let b = upper.as_bytes();
        &b[0..4] == b"VLX-"
            && b[4..8].iter().all(|c| c.is_ascii_hexdigit())
            && b[8] == b'-'
            && b[9..13].iter().all(|c| c.is_ascii_hexdigit())
    }

    fn launch_saved_friend_viewer(hwnd: HWND, ctx: &DashboardContext, friend: &FriendEntry) {
        sync_live_status_from_sources(ctx);
        let settings = load_effective_settings(
            &ctx.config.config_dir,
            user_fallback_settings_path(&ctx.config.config_dir).as_deref(),
        );
        let (fallback_sig, own_velox_id) = {
            let mut st = ctx.state.borrow_mut();
            st.settings = settings.clone();
            (st.live.signaling_server.clone(), st.live.velox_id.clone())
        };
        let (profile, codec) = current_stream_profile_and_codec(ctx, &settings);

        let cloud_url_opt = settings
            .effective_cloud_signaling_url()
            .map(ToOwned::to_owned);
        let ids_valid =
            is_valid_cloud_velox_id(&own_velox_id) && is_valid_cloud_velox_id(&friend.velox_id);
        let owner_token_opt = if cloud_url_opt.is_some() && ids_valid {
            load_or_create_cloud_owner_token(&ctx.config.config_dir).ok()
        } else {
            None
        };
        let own_vid_upper = own_velox_id.trim().to_ascii_uppercase();
        let target_vid_upper = friend.velox_id.trim().to_ascii_uppercase();
        let cloud_ctx = match (cloud_url_opt.as_deref(), owner_token_opt.as_deref()) {
            (Some(url), Some(_)) if ids_valid => Some(CloudLaunchContext {
                cloud_url: url,
                from_velox_id: &own_vid_upper,
                target_velox_id: &target_vid_upper,
            }),
            _ => None,
        };
        if cloud_ctx.is_none()
            && ordered_connect_candidates(friend).is_empty()
            && friend
                .signaling_server
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
            && fallback_sig
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
            && requires_admin_for_cloud_actions(ctx)
        {
            set_home_feedback(ctx, tr(CLOUD_ADMIN_REQUIRED_MSG).to_owned(), true);
            return;
        }
        let extra_env = if cloud_ctx.is_some() {
            ViewerExtraEnv {
                cloud_owner_token: owner_token_opt,
                cloud_punch_secret: Some(friend.friend_secret.clone()),
            }
        } else {
            ViewerExtraEnv::default()
        };

        match build_friend_launch_args_with_cloud(
            friend,
            fallback_sig.as_deref(),
            cloud_ctx,
            profile,
            codec,
            &settings,
        ) {
            Ok(args) => spawn_viewer_process_with_env(hwnd, ctx, &friend.name, args, extra_env),
            Err(msg) => set_home_feedback(ctx, msg, true),
        }
    }

    unsafe fn launch_universal_target_viewer(
        hwnd: HWND,
        ctx: &DashboardContext,
        raw_input: &str,
    ) -> bool {
        let Some(target) = parse_home_search_connect_input(raw_input) else {
            return false;
        };
        match target {
            UniversalConnectTarget::PairUri(_) | UniversalConnectTarget::QrUri(_) => {
                launch_manual_target_viewer(hwnd, ctx, raw_input.trim(), "");
                true
            }
            UniversalConnectTarget::FriendCode(friend) => {
                launch_saved_friend_viewer(hwnd, ctx, &friend);
                true
            }
            UniversalConnectTarget::AccessCode(code) => {
                spawn_background_access_code_connect(hwnd, ctx, code);
                true
            }
        }
    }

    unsafe fn spawn_background_access_code_connect(
        hwnd: HWND,
        ctx: &DashboardContext,
        code: String,
    ) {
        spawn_background_access_code_connect_with_fallback(hwnd, ctx, code, None);
    }

    unsafe fn spawn_background_access_code_connect_with_fallback(
        hwnd: HWND,
        ctx: &DashboardContext,
        code: String,
        fallback_ext: Option<ExtendedPairingUri>,
    ) {
        if fallback_ext.is_none() && requires_admin_for_cloud_actions(ctx) {
            set_active_view_feedback(ctx, tr(CLOUD_ADMIN_REQUIRED_MSG).to_owned(), true);
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }
        if ctx
            .code_connect_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            set_active_view_feedback(
                ctx,
                tr("Risoluzione codice di accesso già in corso...").to_owned(),
                false,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }

        sync_live_status_from_sources(ctx);
        let settings = load_effective_settings(
            &ctx.config.config_dir,
            user_fallback_settings_path(&ctx.config.config_dir).as_deref(),
        );
        let (profile, codec) = current_stream_profile_and_codec(ctx, &settings);
        let cloud_url = match settings.effective_cloud_signaling_url() {
            Some(url) => url.to_owned(),
            None => {
                ctx.code_connect_in_flight.store(false, Ordering::Release);
                if let Some(ext) = fallback_ext {
                    match build_extended_pair_launch_args(&ext, None, profile, codec, &settings) {
                        Ok(args) => {
                            let label = ext
                                .user_tag
                                .as_deref()
                                .unwrap_or(ext.base.host.as_str());
                            spawn_viewer_process(hwnd, ctx, label, args);
                        }
                        Err(msg) => set_active_view_feedback(ctx, msg, true),
                    }
                } else {
                    set_active_view_feedback(
                        ctx,
                        tr(
                            "Attiva 'Directory Globale' in Impostazioni → Avanzate per usare i codici di accesso.",
                        )
                        .to_owned(),
                        true,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
                return;
            }
        };
        let (live, own_tag, my_device_name) = {
            let mut st = ctx.state.borrow_mut();
            st.settings = settings.clone();
            let own_tag = resolve_own_user_tag_or_fallback(&st.live, &st.settings);
            let my_name = st.settings.effective_device_name(&ctx.config.host_name);
            (st.live.clone(), own_tag, my_name)
        };
        let profile_owned = profile.to_owned();
        let codec_owned = codec.to_owned();

        set_active_view_feedback(
            ctx,
            pick(
                format!("Ricerca codice {code} nel cloud..."),
                format!("Looking up code {code} in cloud..."),
            ),
            false,
        );
        let _ = InvalidateRect(hwnd, None, false);

        let config_dir = ctx.config.config_dir.clone();
        let friends_store = Arc::clone(&ctx.config.friends_store);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let in_flight = Arc::clone(&ctx.code_connect_in_flight);
        let result_slot = Arc::clone(&ctx.code_connect_result);
        let reg_slot = Arc::clone(&ctx.cloud_registered_target);

        let spawn_res = std::thread::Builder::new()
            .name("velox-code-lookup".to_owned())
            .spawn(move || {
                let _reset = AtomicBoolResetGuard(in_flight);
                let cloud_outcome: Result<CodeConnectLaunch, String> = (|| {
                    let norm = normalize_access_code(&code).ok_or_else(|| {
                        tr("Codice di accesso non valido (attesi 8 caratteri).").to_owned()
                    })?;
                    let code_hash = hash_connect_code(&norm);
                    let entry = cloud_lookup_connect_code(&cloud_url, &code_hash).map_err(|e| {
                        if e.contains("404") || e.contains("code_not_found") {
                            pick(
                                format!("Codice {norm} non trovato o scaduto."),
                                format!("Code {norm} not found or expired."),
                            )
                        } else {
                            pick(
                                format!("Errore ricerca codice {norm}: {e}"),
                                format!("Error looking up code {norm}: {e}"),
                            )
                        }
                    })?;
                    let payload = decrypt_connect_code_payload(&norm, &entry.encrypted_payload)
                        .map_err(|_| {
                            pick(
                                format!("Codice {norm} non valido o corrotto."),
                                format!("Code {norm} is invalid or corrupted."),
                            )
                        })?;
                    // [L2] Strictly verify cert_sha256, velox_id, and inner PIN against lookup metadata.
                    if !payload
                        .cert_sha256
                        .eq_ignore_ascii_case(&entry.cert_sha256)
                    {
                        return Err(
                            tr("Verifica crittografica codice fallita (cert mismatch).").to_owned(),
                        );
                    }
                    if !payload.velox_id.eq_ignore_ascii_case(&entry.velox_id) {
                        return Err(
                            tr("Verifica crittografica codice fallita (velox_id mismatch).")
                                .to_owned(),
                        );
                    }
                    if normalize_access_code(&payload.pin).as_deref() != Some(norm.as_str()) {
                        return Err(
                            tr("Verifica crittografica codice fallita (pin mismatch).").to_owned(),
                        );
                    }
                    if let Some(ref ext) = fallback_ext {
                        if !payload
                            .cert_sha256
                            .eq_ignore_ascii_case(&ext.base.cert_sha256)
                        {
                            return Err(
                                tr("Certificato del codice non corrisponde al link Velox.")
                                    .to_owned(),
                            );
                        }
                    }

                    let learned_mac = payload
                        .mac
                        .as_deref()
                        .or_else(|| {
                            fallback_ext
                                .as_ref()
                                .and_then(|e| e.mac_address.as_deref())
                        })
                        .and_then(velox_core::wol::normalize_mac_address);
                    if let Some(ref norm_mac) = learned_mac {
                        persist_learned_peer_mac(
                            &friends_store,
                            &config_dir.join(FRIENDS_FILENAME),
                            Some(&payload.velox_id),
                            &payload.cert_sha256,
                            norm_mac,
                            payload.lan_ip.as_deref(),
                        );
                    }

                    // Ensure our own node has a valid owner_token and is registered so Cloud Punch works.
                    let owner_token_opt = load_or_create_cloud_owner_token(&config_dir).ok();
                    if let (Some(ref tok), Ok(kp)) =
                        (&owner_token_opt, load_or_create_inbox_keypair(&config_dir))
                    {
                        if !live.velox_id.trim().is_empty()
                            && !live.cert_sha256.trim().is_empty()
                            && cloud_register(
                                &cloud_url,
                                &live.velox_id,
                                &own_tag,
                                &my_device_name,
                                "windows",
                                &live.cert_sha256,
                                &kp.public_key_b64,
                                tok,
                                live.host_accepting_connections,
                            )
                            .is_ok()
                        {
                            if let Ok(mut slot) = reg_slot.lock() {
                                *slot = Some((
                                    cloud_url.clone(),
                                    live.velox_id.trim().to_ascii_uppercase(),
                                ));
                            }
                        }
                    }

                    let mut endpoints: Vec<String> = Vec::with_capacity(6);
                    let port = if payload.port == 0 {
                        velox_core::DEFAULT_PORT
                    } else {
                        payload.port
                    };
                    if let Some(ref ts) = payload.tailscale_ip {
                        push_formatted_endpoint(&mut endpoints, ts, port, true);
                    }
                    if let Some(ref lan) = payload.lan_ip {
                        push_formatted_endpoint(&mut endpoints, lan, port, true);
                    }
                    if let Some(ref pub_ep) = payload.pub_addr {
                        push_formatted_endpoint(&mut endpoints, pub_ep, port, false);
                    }
                    if let Some(ref ext) = fallback_ext {
                        let ext_port = if ext.base.port == 0 {
                            velox_core::DEFAULT_PORT
                        } else {
                            ext.base.port
                        };
                        if let Some(ref ts) = ext.tailscale_ip {
                            push_formatted_endpoint(&mut endpoints, ts, ext_port, true);
                        }
                        if let Some(ref lan) = ext.lan_ip {
                            push_formatted_endpoint(&mut endpoints, lan, ext_port, true);
                        }
                        push_formatted_endpoint(&mut endpoints, &ext.base.host, ext_port, true);
                        if let Some(ref pub_ep) = ext.public_endpoint {
                            push_formatted_endpoint(&mut endpoints, pub_ep, ext_port, false);
                        }
                    }

                    let mut args = Vec::with_capacity(28);
                    if !endpoints.is_empty() {
                        args.push("--endpoints".to_owned());
                        args.push(endpoints.join(","));
                    }
                    args.push("--fp".to_owned());
                    args.push(payload.cert_sha256.clone());
                    args.push("--pin".to_owned());
                    args.push(payload.pin.clone());
                    args.push("--peer-id".to_owned());
                    args.push(payload.velox_id.clone());

                    let use_cloud_punch = owner_token_opt.is_some()
                        && is_valid_cloud_velox_id(&live.velox_id)
                        && is_valid_cloud_velox_id(&payload.velox_id);
                    if use_cloud_punch {
                        args.push("--cloud-url".to_owned());
                        args.push(cloud_url.clone());
                        args.push("--cloud-from-id".to_owned());
                        args.push(live.velox_id.trim().to_ascii_uppercase());
                        args.push("--cloud-target-id".to_owned());
                        args.push(payload.velox_id.trim().to_ascii_uppercase());
                    }
                    args.push("--codec".to_owned());
                    args.push(normalize_codec_arg(&codec_owned).to_owned());
                    args.push("--profile".to_owned());
                    args.push(profile_owned.clone());
                    append_client_settings_args(&mut args, &settings);

                    let extra_env = if use_cloud_punch {
                        ViewerExtraEnv {
                            cloud_owner_token: owner_token_opt,
                            cloud_punch_secret: Some(payload.pin.clone()),
                        }
                    } else {
                        ViewerExtraEnv::default()
                    };

                    let label = if !payload.host_name.trim().is_empty() {
                        payload.host_name
                    } else {
                        norm
                    };
                    Ok(CodeConnectLaunch {
                        label,
                        args,
                        extra_env,
                    })
                })();

                // [B4] For legacy `velox://pair?...` links without `&id=`, if Cloud code resolution
                // fails (offline/expired), seamlessly fall back to connecting directly via `ext.base`.
                let outcome = match (cloud_outcome, fallback_ext) {
                    (Ok(launch), _) => Ok(launch),
                    (Err(_), Some(ext)) => build_extended_pair_launch_args(
                        &ext,
                        None,
                        &profile_owned,
                        &codec_owned,
                        &settings,
                    )
                    .map(|args| CodeConnectLaunch {
                        label: ext
                            .user_tag
                            .clone()
                            .unwrap_or_else(|| ext.base.host.clone()),
                        args,
                        extra_env: ViewerExtraEnv::default(),
                    }),
                    (Err(err), None) => Err(err),
                };

                if let Ok(mut slot) = result_slot.lock() {
                    *slot = Some(outcome);
                }
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_CODE_CONNECT_READY);
            });

        if spawn_res.is_err() {
            ctx.code_connect_in_flight.store(false, Ordering::Release);
            set_active_view_feedback(
                ctx,
                tr("Impossibile avviare la ricerca del codice.").to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn launch_manual_target_viewer(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_raw: &str,
        pin_raw: &str,
    ) {
        sync_live_status_from_sources(ctx);
        let settings = load_effective_settings(
            &ctx.config.config_dir,
            user_fallback_settings_path(&ctx.config.config_dir).as_deref(),
        );
        let (fallback_sig, saved_key, own_velox_id) = {
            let mut st = ctx.state.borrow_mut();
            st.settings = settings.clone();
            (
                st.live.signaling_server.clone(),
                st.saved_access_key.clone(),
                st.live.velox_id.clone(),
            )
        };
        let (profile, codec) = current_stream_profile_and_codec(ctx, &settings);
        let trimmed_target = target_raw.trim();

        if starts_with_ignore_ascii_case(trimmed_target, "velox://friend?") {
            match decode_friend_code(trimmed_target) {
                Ok(friend) => {
                    launch_saved_friend_viewer(hwnd, ctx, &friend);
                    return;
                }
                Err(err) => {
                    set_active_view_feedback(
                        ctx,
                        pick(
                            format!("Codice amico non valido: {err}"),
                            format!("Invalid friend code: {err}"),
                        ),
                        true,
                    );
                    return;
                }
            }
        }

        // [B4] Shareable `velox://pair?...` URI: use `parse_extended_pairing_uri` to pass Cloud
        // Punch context when `&id=` is present, or resolve via Cloud Access Code with direct
        // fallback on `ext.base` when `&id=` is absent (legacy links).
        if starts_with_ignore_ascii_case(trimmed_target, "velox://pair?") {
            let ext = match parse_extended_pairing_uri(trimmed_target) {
                Ok(ext) => ext,
                Err(err) => {
                    set_active_view_feedback(
                        ctx,
                        pick(
                            format!("Link Velox non valido: {err}"),
                            format!("Invalid Velox link: {err}"),
                        ),
                        true,
                    );
                    return;
                }
            };
            if let Some(ref norm_mac) = ext
                .mac_address
                .as_deref()
                .and_then(velox_core::wol::normalize_mac_address)
            {
                persist_learned_peer_mac(
                    &ctx.config.friends_store,
                    &ctx.config.config_dir.join(FRIENDS_FILENAME),
                    ext.velox_id.as_deref(),
                    &ext.base.cert_sha256,
                    norm_mac,
                    ext.lan_ip.as_deref(),
                );
            }
            save_last_target(&ctx.config.config_dir, trimmed_target);
            let cloud_url_opt = settings
                .effective_cloud_signaling_url()
                .map(ToOwned::to_owned);
            let own_vid_upper = own_velox_id.trim().to_ascii_uppercase();

            if let Some(ref target_vid) = ext.velox_id {
                let target_vid_upper = target_vid.trim().to_ascii_uppercase();
                let ids_valid = is_valid_cloud_velox_id(&own_vid_upper)
                    && is_valid_cloud_velox_id(&target_vid_upper);
                let owner_token_opt = if cloud_url_opt.is_some()
                    && ids_valid
                    && !requires_admin_for_cloud_actions(ctx)
                {
                    load_or_create_cloud_owner_token(&ctx.config.config_dir).ok()
                } else {
                    None
                };
                let cloud_ctx = match (cloud_url_opt.as_deref(), owner_token_opt.as_deref()) {
                    (Some(url), Some(_)) if ids_valid => Some(CloudLaunchContext {
                        cloud_url: url,
                        from_velox_id: &own_vid_upper,
                        target_velox_id: &target_vid_upper,
                    }),
                    _ => None,
                };
                let extra_env = if cloud_ctx.is_some() {
                    let punch_secret = normalize_access_code(&ext.base.pairing_code)
                        .unwrap_or_else(|| ext.base.pairing_code.clone());
                    ViewerExtraEnv {
                        cloud_owner_token: owner_token_opt,
                        cloud_punch_secret: Some(punch_secret),
                    }
                } else {
                    ViewerExtraEnv::default()
                };
                match build_extended_pair_launch_args(&ext, cloud_ctx, profile, codec, &settings) {
                    Ok(args) => {
                        let label = ext
                            .user_tag
                            .as_deref()
                            .unwrap_or(ext.base.host.as_str());
                        spawn_viewer_process_with_env(hwnd, ctx, label, args, extra_env);
                    }
                    Err(msg) => set_active_view_feedback(ctx, msg, true),
                }
                return;
            }

            if cloud_url_opt.is_some() && !requires_admin_for_cloud_actions(ctx) {
                if let Some(code) = normalize_access_code(&ext.base.pairing_code) {
                    unsafe {
                        spawn_background_access_code_connect_with_fallback(
                            hwnd,
                            ctx,
                            code,
                            Some(ext),
                        );
                    }
                    return;
                }
            }

            match build_extended_pair_launch_args(&ext, None, profile, codec, &settings) {
                Ok(args) => {
                    let label = ext
                        .user_tag
                        .as_deref()
                        .unwrap_or(ext.base.host.as_str());
                    spawn_viewer_process(hwnd, ctx, label, args);
                }
                Err(msg) => set_active_view_feedback(ctx, msg, true),
            }
            return;
        }

        // [B4] `velox://qr?...` URI: pass Cloud Punch flags & env when Cloud Signaling is active.
        if starts_with_ignore_ascii_case(trimmed_target, "velox://qr?") {
            let qr = match parse_universal_connect_input(trimmed_target) {
                Ok(UniversalConnectTarget::QrUri(qr)) => qr,
                Ok(_) => {
                    set_active_view_feedback(ctx, tr("Link QR Velox non valido.").to_owned(), true);
                    return;
                }
                Err(err) => {
                    set_active_view_feedback(
                        ctx,
                        pick(
                            format!("Link QR non valido: {err}"),
                            format!("Invalid QR link: {err}"),
                        ),
                        true,
                    );
                    return;
                }
            };
            save_last_target(&ctx.config.config_dir, trimmed_target);
            let effective_pin = if pin_raw.trim().is_empty() {
                saved_key.unwrap_or_default()
            } else {
                pin_raw.trim().to_owned()
            };
            let cloud_url_opt = settings
                .effective_cloud_signaling_url()
                .map(ToOwned::to_owned);
            let own_vid_upper = own_velox_id.trim().to_ascii_uppercase();
            let target_vid_upper = qr.velox_id.trim().to_ascii_uppercase();
            let ids_valid = is_valid_cloud_velox_id(&own_vid_upper)
                && is_valid_cloud_velox_id(&target_vid_upper);
            let owner_token_opt = if cloud_url_opt.is_some()
                && ids_valid
                && !requires_admin_for_cloud_actions(ctx)
            {
                load_or_create_cloud_owner_token(&ctx.config.config_dir).ok()
            } else {
                None
            };
            let cloud_ctx = match (cloud_url_opt.as_deref(), owner_token_opt.as_deref()) {
                (Some(url), Some(_)) if ids_valid => Some(CloudLaunchContext {
                    cloud_url: url,
                    from_velox_id: &own_vid_upper,
                    target_velox_id: &target_vid_upper,
                }),
                _ => None,
            };
            if cloud_ctx.is_none()
                && qr.lan_ip.is_none()
                && qr.tailscale_ip.is_none()
                && requires_admin_for_cloud_actions(ctx)
            {
                set_active_view_feedback(ctx, tr(CLOUD_ADMIN_REQUIRED_MSG).to_owned(), true);
                return;
            }
            let extra_env = if cloud_ctx.is_some() {
                ViewerExtraEnv {
                    cloud_owner_token: owner_token_opt,
                    cloud_punch_secret: (!effective_pin.is_empty()).then(|| {
                        normalize_access_code(&effective_pin)
                            .unwrap_or_else(|| effective_pin.clone())
                    }),
                }
            } else {
                ViewerExtraEnv::default()
            };
            match build_qr_launch_args_with_cloud(
                trimmed_target,
                &effective_pin,
                cloud_ctx,
                profile,
                codec,
                &settings,
            ) {
                Ok(args) => spawn_viewer_process_with_env(hwnd, ctx, &qr.name, args, extra_env),
                Err(msg) => set_active_view_feedback(ctx, msg, true),
            }
            return;
        }

        // Universal 8-char Cloud Access Code (`XXXX-XXXX` or `XXXXXXXX`) entered in Manual Connect modal.
        if let Ok(UniversalConnectTarget::AccessCode(code)) =
            parse_universal_connect_input(trimmed_target)
        {
            unsafe {
                spawn_background_access_code_connect(hwnd, ctx, code);
            }
            return;
        }

        let _ = fallback_sig;
        let effective_pin = if pin_raw.trim().is_empty() {
            saved_key.unwrap_or_default()
        } else {
            pin_raw.trim().to_owned()
        };
        match build_client_launch_args(trimmed_target, &effective_pin, profile, codec, &settings) {
            Ok(args) => {
                save_last_target(&ctx.config.config_dir, trimmed_target);
                spawn_viewer_process(hwnd, ctx, trimmed_target, args);
            }
            Err(msg) => set_active_view_feedback(ctx, msg, true),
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

    fn apply_edit_padding(edit: HWND, dpi: u32) {
        if edit.0.is_null() {
            return;
        }
        const EM_SETMARGINS_MSG: u32 = 0x00D3;
        const EC_MARGINS_BOTH: usize = 0x0001 | 0x0002;
        let pad_x = (scale_px(6, dpi) as u32) & 0xFFFF;
        let margin_lparam = LPARAM(((pad_x << 16) | pad_x) as isize);
        unsafe {
            SendMessageW(
                edit,
                EM_SETMARGINS_MSG,
                WPARAM(EC_MARGINS_BOTH),
                margin_lparam,
            );
        }
    }

    fn apply_edit_padding_and_limit(edit: HWND, limit: usize, dpi: u32) {
        if edit.0.is_null() {
            return;
        }
        unsafe {
            SendMessageW(edit, EM_SETLIMITTEXT, WPARAM(limit), LPARAM(0));
        }
        apply_edit_padding(edit, dpi);
    }

    /// Configures the frameless Aether Glass main dashboard window with Windows 11 dark mode,
    /// native rounded corners (`DWMWCP_ROUND`), and a minimal `1px` top DWM shadow margin
    /// (`cyTopHeight = 1`) instead of `-1` sheet-of-glass extension.
    ///
    /// Why minimal margins instead of `MARGINS(-1)`: on Windows 11, extending DWM glass across
    /// the caption strip of a `WS_OVERLAPPEDWINDOW` causes DWM to paint native `— □ ×` caption
    /// glyphs into the backdrop layer behind the client area, causing visible double/ghosted
    /// buttons whenever the client titlebar has `< 1.0` alpha. Keeping `cyTopHeight = 1` + opaque
    /// `0xFF` titlebar pixels preserves Win11 rounded corners, native drop shadow, Aero Snap,
    /// drag/resize, and taskbar system menu with ZERO native caption ghosting.
    unsafe fn apply_window_dark_mode_attribute(hwnd: HWND, is_light: bool) {
        let dark_mode: i32 = i32::from(!is_light);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_mode as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }

    /// Reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`
    /// once on init and on `WM_SETTINGCHANGE` (strictly 0% polling).
    fn read_windows_apps_use_light_theme() -> bool {
        use windows::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
            REG_DWORD, REG_VALUE_TYPE,
        };
        let subkey = encode_wide_null(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        );
        let val_name = encode_wide_null("AppsUseLightTheme");
        let mut hkey = HKEY::default();
        let open_res = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR::from_raw(subkey.as_ptr()),
                0,
                KEY_READ,
                &mut hkey,
            )
        };
        if open_res.is_err() || hkey.is_invalid() {
            return false;
        }
        struct RegGuard(HKEY);
        impl Drop for RegGuard {
            fn drop(&mut self) {
                if !self.0.is_invalid() {
                    unsafe {
                        let _ = RegCloseKey(self.0);
                    }
                }
            }
        }
        let _guard = RegGuard(hkey);
        let mut val_type = REG_VALUE_TYPE::default();
        let mut raw_u32: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let q_res = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::from_raw(val_name.as_ptr()),
                None,
                Some(&mut val_type),
                Some((&mut raw_u32 as *mut u32).cast::<u8>()),
                Some(&mut size),
            )
        };
        q_res.is_ok() && val_type == REG_DWORD && size == 4 && raw_u32 != 0
    }

    fn resolve_current_theme(settings: &VeloxSettings, system_is_light: bool) -> ThemePalette {
        ThemePalette::from_settings(
            settings.ui_theme_mode,
            settings.ui_style_mode,
            settings.ui_accent_color,
            system_is_light,
        )
    }

    fn drop_history_primary_path(config_dir: &Path) -> PathBuf {
        config_dir.join(DROP_STORE_FILENAME)
    }

    fn drop_history_fallback_path(config_dir: &Path) -> Option<PathBuf> {
        user_fallback_settings_path(config_dir)
            .and_then(|p| p.parent().map(|dir| dir.join(DROP_STORE_FILENAME)))
    }

    fn load_persistent_drop_store(config_dir: &Path) -> DropStore {
        let primary = drop_history_primary_path(config_dir);
        if primary.is_file() {
            let store = DropStore::load_from_path(&primary);
            if !store.is_empty() {
                return store;
            }
        }
        if let Some(fb) = drop_history_fallback_path(config_dir) {
            if fb.is_file() {
                return DropStore::load_from_path(&fb);
            }
        }
        DropStore::new()
    }

    fn save_persistent_drop_store(config_dir: &Path, store: &DropStore) {
        if let Err(err) = write_drop_history_protected(config_dir, store) {
            if is_permission_denied_error_msg(&err) {
                if let Some(fb) = drop_history_fallback_path(config_dir) {
                    if let Some(fb_dir) = fb.parent() {
                        let _ = write_drop_history_protected(fb_dir, store);
                    }
                }
            } else {
                tracing::debug!(error = %err, "failed to save drop_history.json");
            }
        }
    }

    fn format_human_bytes_short(bytes: u64) -> String {
        const KIB: f64 = 1024.0;
        const MIB: f64 = 1024.0 * 1024.0;
        const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
        let b = bytes as f64;
        if b >= GIB {
            format!("{:.2} GB", b / GIB)
        } else if b >= MIB {
            format!("{:.1} MB", b / MIB)
        } else if b >= KIB {
            format!("{:.0} KB", b / KIB)
        } else {
            format!("{bytes} B")
        }
    }

    fn generate_drop_message_id() -> String {
        let ts = now_unix_secs_u64();
        let rand_part = generate_cloud_id().unwrap_or_else(|_| format!("{ts:x}"));
        let short = &rand_part[..rand_part.len().min(12)];
        format!("drp-{ts}-{short}")
    }

    fn persist_learned_peer_mac(
        friends_store: &Arc<std::sync::RwLock<FriendsStore>>,
        friends_path: &Path,
        velox_id: Option<&str>,
        cert_sha256: &str,
        normalized_mac: &str,
        lan_ip: Option<&str>,
    ) {
        let Some(clean_mac) = velox_core::wol::normalize_mac_address(normalized_mac) else {
            return;
        };
        let clean_lan = lan_ip
            .map(str::trim)
            .filter(|ip| {
                ip.parse::<std::net::Ipv4Addr>()
                    .is_ok_and(|v4| v4.is_private() && !v4.is_loopback())
            })
            .map(str::to_owned);
        let _ = with_locked_friends_store(friends_store, |store| {
            let mut staged = if friends_path.is_file() {
                FriendsStore::load(friends_path)
            } else {
                store.clone()
            };
            let mut changed = false;
            for entry in &mut staged.entries {
                if entry.velox_id.starts_with("INV-") {
                    continue;
                }
                let id_match = velox_id.is_some_and(|vid| {
                    !vid.trim().is_empty() && entry.velox_id.eq_ignore_ascii_case(vid.trim())
                });
                let fp_match = !cert_sha256.trim().is_empty()
                    && entry
                        .cert_sha256
                        .eq_ignore_ascii_case(cert_sha256.trim());
                if id_match || fp_match {
                    if entry.mac_address.as_deref() != Some(clean_mac.as_str()) {
                        entry.mac_address = Some(clean_mac.clone());
                        changed = true;
                    }
                    if entry.lan_ip.is_none() && clean_lan.is_some() {
                        entry.lan_ip = clean_lan.clone();
                        changed = true;
                    }
                }
            }
            if changed {
                staged
                    .save(friends_path)
                    .map_err(|e| format_config_write_error(&e))?;
                apply_shared_secret_acl_if_needed(friends_path);
                *store = staged;
            }
            Ok(())
        });
    }

    fn sync_drop_inbox_from_ipc(ctx: &DashboardContext, force: bool) -> bool {
        let inbox_path = ctx.config.config_dir.join(DROP_INBOX_FILENAME);
        let history_path = drop_history_primary_path(&ctx.config.config_dir);
        let inbox_stamp = file_mtime_stamp(&inbox_path);
        let history_stamp = file_mtime_stamp(&history_path);
        let (inbox_changed, history_changed) = {
            let st = ctx.state.borrow();
            (
                force || inbox_stamp != st.last_drop_inbox_stamp,
                force || history_stamp != st.last_drop_history_stamp,
            )
        };
        if !inbox_changed && !history_changed {
            return false;
        }
        let disk_history =
            (history_changed || inbox_changed).then(|| DropStore::load_from_path(&history_path));
        let inbox = inbox_changed.then(|| read_drop_inbox_ipc(&ctx.config.config_dir));
        let mut inserted_any = false;
        let mut inserted_from_inbox = false;
        let mut persist_snapshot: Option<DropStore> = None;
        {
            let mut st = ctx.state.borrow_mut();
            st.last_drop_inbox_stamp = inbox_stamp;
            st.last_drop_history_stamp = history_stamp;
            let active_is_drop = st.active_view == NavView::Drop;
            if let Some(ref hist) = disk_history {
                for entry in hist.entries_newest_first() {
                    if st.drop_store.add_entry(entry.clone()) {
                        inserted_any = true;
                        if !entry.from_self && !active_is_drop {
                            st.unread_drop_count = st.unread_drop_count.saturating_add(1);
                        }
                    }
                }
            }
            if let Some(ref inc) = inbox {
                for entry in inc.entries_newest_first() {
                    if st.drop_store.add_entry(entry.clone()) {
                        inserted_any = true;
                        inserted_from_inbox = true;
                        if !entry.from_self && !active_is_drop {
                            st.unread_drop_count = st.unread_drop_count.saturating_add(1);
                        }
                    }
                }
            }
            if inserted_from_inbox {
                persist_snapshot = Some(st.drop_store.clone());
            }
        }
        if let Some(ref snapshot) = persist_snapshot {
            save_persistent_drop_store(&ctx.config.config_dir, snapshot);
            ctx.state.borrow_mut().last_drop_history_stamp = file_mtime_stamp(&history_path);
        }
        if inserted_any {
            clamp_dashboard_scrolls(ctx);
        }
        inserted_any
    }

    fn build_unified_activity_feed(st: &DashboardState) -> ActivityFeed {
        let mut feed = ActivityFeed::new();
        let pc_name = st.live.device_name.as_str();
        for clip in st.clipboard_history.entries() {
            let src = if clip.from_remote {
                clip.source_device
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Remote")
            } else {
                pc_name
            };
            let _ = feed.push(ActivityItem::from_clipboard(
                format!("clip:{}", clip.id),
                &clip.text,
                src,
                clip.timestamp_unix,
            ));
        }
        for notif in &st.bridged_notifications {
            let wire = velox_core::protocol::AetherNotificationBridge {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                notification_id: notif.notification_id.clone(),
                action: velox_core::protocol::AetherNotificationAction::Posted,
                app_name: notif.app_name.clone(),
                package_name: notif.package_name.clone(),
                title: notif.title.clone(),
                body: notif.body.clone(),
                timestamp_ms: notif.timestamp_ms,
                reply_text: None,
            };
            let _ = feed.push(ActivityItem::from_notification(&wire, &notif.source_device));
        }
        for f in &st.file_activity_log {
            let _ = feed.push(ActivityItem::from_file(
                &f.id,
                &f.file_name,
                f.size_bytes,
                &f.peer_device,
                f.incoming,
                f.timestamp_unix,
            ));
        }
        for d in st.drop_store.entries_newest_first() {
            let wire = AetherDropMessage {
                schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                message_id: d.message_id.clone(),
                sender_device: d.sender_device.clone(),
                target_device: d.target_device.clone(),
                kind: d.kind,
                text: d.text.clone(),
                file_name: d.file_name.clone(),
                file_size: d.file_size,
                sha256_hex: d.sha256_hex.clone(),
                timestamp_unix: d.timestamp_unix,
            };
            let _ = feed.push(ActivityItem::from_drop(&wire));
        }
        feed
    }

    fn resolve_local_lan_ipv4(live_lan_ip: &str) -> Option<std::net::Ipv4Addr> {
        // Strictly enforce LAN-only boundary: RFC1918 private or RFC3927 link-local IPv4 only.
        // Reject public WAN IPv4 addresses even if assigned directly to a host NIC.
        let is_lan_ipv4 = |ip: std::net::Ipv4Addr| {
            !ip.is_unspecified() && !ip.is_loopback() && (ip.is_private() || ip.is_link_local())
        };
        if let Ok(ip) = live_lan_ip.trim().parse::<std::net::Ipv4Addr>() {
            if is_lan_ipv4(ip) {
                return Some(ip);
            }
        }
        for raw in discover_local_lan_ips() {
            if let Ok(ip) = raw.trim().parse::<std::net::Ipv4Addr>() {
                if is_lan_ipv4(ip) {
                    return Some(ip);
                }
            }
        }
        None
    }

    fn stop_active_qr_share(ctx: &DashboardContext) {
        ctx.qr_share_gen.fetch_add(1, Ordering::AcqRel);
        if let Some(handle) = ctx.state.borrow_mut().active_qr_share.take() {
            handle.session.cancel();
        }
        if let Some((_, Ok(pending))) = ctx
            .qr_share_ready_slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        {
            pending.session.cancel();
        }
    }

    fn spawn_qr_share_session(
        hwnd: HWND,
        ctx: &DashboardContext,
        payload: QrSharePayload,
        title: String,
        is_file: bool,
    ) {
        let lan_ip_opt = resolve_local_lan_ipv4(&ctx.state.borrow().live.lan_ip);
        let Some(lan_ip) = lan_ip_opt else {
            let mut st = ctx.state.borrow_mut();
            st.qr_feedback =
                tr("Collega questo PC alla rete locale (Wi-Fi o Ethernet) per condividere via QR.")
                    .to_owned();
            st.qr_feedback_is_err = true;
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return;
        };
        if ctx.qr_share_start_in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        stop_active_qr_share(ctx);
        let my_gen = ctx.qr_share_gen.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let gen_counter = Arc::clone(&ctx.qr_share_gen);
        let in_flight = Arc::clone(&ctx.qr_share_start_in_flight);
        let slot = Arc::clone(&ctx.qr_share_ready_slot);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let spawned = std::thread::Builder::new()
            .name("velox-qr-share-http".to_owned())
            .spawn(move || {
                let rt_res = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let Ok(rt) = rt_res else {
                    if gen_counter.load(Ordering::Acquire) == my_gen {
                        if let Ok(mut g) = slot.lock() {
                            if let Some((_, Ok(prev))) = g.replace((
                                my_gen,
                                Err(tr("Impossibile avviare il server QR locale.").to_owned()),
                            )) {
                                prev.session.cancel();
                            }
                        }
                    }
                    in_flight.store(false, Ordering::Release);
                    let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_QR_SHARE_READY);
                    return;
                };
                rt.block_on(async move {
                    match QrShareSession::start(payload, lan_ip).await {
                        Ok(session) => {
                            if gen_counter.load(Ordering::Acquire) != my_gen {
                                session.cancel();
                                in_flight.store(false, Ordering::Release);
                                return;
                            }
                            let session = Arc::new(session);
                            let cancel_handle = session.cancel_handle();
                            let expires_at = session.expires_at;
                            let mut stale = false;
                            if let Ok(mut g) = slot.lock() {
                                if gen_counter.load(Ordering::Acquire) != my_gen {
                                    stale = true;
                                } else if let Some((_, Ok(prev))) = g.replace((
                                    my_gen,
                                    Ok(ActiveQrShareHandle {
                                        title,
                                        is_file,
                                        session: Arc::clone(&session),
                                    }),
                                )) {
                                    prev.session.cancel();
                                }
                            } else {
                                stale = true;
                            }
                            in_flight.store(false, Ordering::Release);
                            if stale || gen_counter.load(Ordering::Acquire) != my_gen {
                                session.cancel();
                                return;
                            }
                            if !post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_QR_SHARE_READY)
                            {
                                session.cancel();
                                return;
                            }
                            // Keep Tokio runtime alive serving HTTP until cancelled or expired (0% CPU idle).
                            // `wait_cancelled()` is level-triggered (watch::channel), eliminating lost wakeups.
                            tokio::select! {
                                _ = cancel_handle.wait_cancelled() => {}
                                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(expires_at)) => {
                                    cancel_handle.cancel();
                                }
                            }
                        }
                        Err(err) => {
                            if gen_counter.load(Ordering::Acquire) == my_gen {
                                if let Ok(mut g) = slot.lock() {
                                    if let Some((_, Ok(prev))) = g.replace((
                                        my_gen,
                                        Err(pick(
                                            format!("Errore condivisione QR: {err}"),
                                            format!("QR share error: {err}"),
                                        )),
                                    )) {
                                        prev.session.cancel();
                                    }
                                }
                            }
                            in_flight.store(false, Ordering::Release);
                            let _ =
                                post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_QR_SHARE_READY);
                        }
                    }
                });
            });
        if spawned.is_err() {
            ctx.qr_share_start_in_flight.store(false, Ordering::Release);
        }
    }

    fn format_web_portal_code(raw: &str) -> String {
        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() == 6 {
            format!("{} {}", &digits[..3], &digits[3..])
        } else {
            digits
        }
    }

    fn stop_active_web_portal(ctx: &DashboardContext) {
        ctx.web_portal_gen.fetch_add(1, Ordering::AcqRel);
        if let Some(session) = ctx.state.borrow_mut().active_web_portal.take() {
            session.cancel();
        }
        if let Some((_, Ok(pending))) = ctx
            .web_portal_ready_slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        {
            pending.cancel();
        }
    }

    fn spawn_web_portal_session(hwnd: HWND, ctx: &DashboardContext) {
        let lan_ip_opt = resolve_local_lan_ipv4(&ctx.state.borrow().live.lan_ip);
        let Some(lan_ip) = lan_ip_opt else {
            let mut st = ctx.state.borrow_mut();
            st.web_portal_error = Some(
                tr("Collega questo PC alla rete locale (Wi-Fi o Ethernet) per avviare Velox Web.")
                    .to_owned(),
            );
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return;
        };
        if ctx.web_portal_start_in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        stop_active_web_portal(ctx);
        {
            let mut st = ctx.state.borrow_mut();
            st.web_portal_error = None;
            if let Ok(mut guard) = ctx.web_portal_device_name.write() {
                *guard = st.live.device_name.clone();
            }
        }
        let my_gen = ctx
            .web_portal_gen
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let gen_counter = Arc::clone(&ctx.web_portal_gen);
        let in_flight = Arc::clone(&ctx.web_portal_start_in_flight);
        let slot = Arc::clone(&ctx.web_portal_ready_slot);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let config_dir = ctx.config.config_dir.clone();
        let dev_name = Arc::clone(&ctx.web_portal_device_name);

        let spawned = std::thread::Builder::new()
            .name("velox-web-portal".to_owned())
            .spawn(move || {
                let rt_res = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let Ok(rt) = rt_res else {
                    if gen_counter.load(Ordering::Acquire) == my_gen {
                        if let Ok(mut g) = slot.lock() {
                            if let Some((_, Ok(prev))) = g.replace((
                                my_gen,
                                Err(tr("Impossibile avviare Velox Web.").to_owned()),
                            )) {
                                prev.cancel();
                            }
                        }
                    }
                    in_flight.store(false, Ordering::Release);
                    let _ =
                        post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_WEB_PORTAL_READY);
                    return;
                };
                rt.block_on(async move {
                    let bridge = Arc::new(crate::WindowsWebPortalBridge::new(config_dir, dev_name));
                    match WebPortalSession::start(lan_ip, bridge).await {
                        Ok(session) => {
                            if gen_counter.load(Ordering::Acquire) != my_gen {
                                session.cancel();
                                in_flight.store(false, Ordering::Release);
                                return;
                            }
                            let session = Arc::new(session);
                            let cancel_handle = session.cancel_handle();
                            let mut stale = false;
                            if let Ok(mut g) = slot.lock() {
                                if gen_counter.load(Ordering::Acquire) != my_gen {
                                    stale = true;
                                } else if let Some((_, Ok(prev))) =
                                    g.replace((my_gen, Ok(Arc::clone(&session))))
                                {
                                    prev.cancel();
                                }
                            } else {
                                stale = true;
                            }
                            in_flight.store(false, Ordering::Release);
                            if stale || gen_counter.load(Ordering::Acquire) != my_gen {
                                session.cancel();
                                return;
                            }
                            if !post_message_if_alive(
                                &hwnd_slot,
                                hwnd_raw,
                                WM_VELOX_WEB_PORTAL_READY,
                            ) {
                                session.cancel();
                                return;
                            }
                            // Event-driven wait until cancelled (0% CPU idle).
                            cancel_handle.wait_cancelled().await;
                        }
                        Err(err) => {
                            if gen_counter.load(Ordering::Acquire) == my_gen {
                                if let Ok(mut g) = slot.lock() {
                                    if let Some((_, Ok(prev))) = g.replace((
                                        my_gen,
                                        Err(pick(
                                            format!("Errore Velox Web: {err}"),
                                            format!("Velox Web error: {err}"),
                                        )),
                                    )) {
                                        prev.cancel();
                                    }
                                }
                            }
                            in_flight.store(false, Ordering::Release);
                            let _ = post_message_if_alive(
                                &hwnd_slot,
                                hwnd_raw,
                                WM_VELOX_WEB_PORTAL_READY,
                            );
                        }
                    }
                });
            });
        if spawned.is_err() {
            ctx.web_portal_start_in_flight.store(false, Ordering::Release);
        }
    }

    fn build_notchie_snapshot(ctx: &DashboardContext) -> crate::notchie::NotchieSnapshot {
        let peer_name = current_active_client_name(ctx);
        let now_playing = ctx
            .last_published_now_playing
            .lock()
            .ok()
            .and_then(|g| g.0.clone());
        let st = ctx.state.borrow();
        let theme = resolve_current_theme(&st.settings, st.system_is_light);
        let recent_notifications = st
            .bridged_notifications
            .iter()
            .take(3)
            .map(|n| {
                let title = if n.title.is_empty() {
                    n.app_name.clone()
                } else {
                    n.title.clone()
                };
                (title, n.body.clone())
            })
            .collect();
        let (volume_pct, muted) = now_playing
            .as_ref()
            .map(|_| (st.phone_state.as_ref().map(|p| p.media_volume_pct).unwrap_or(50), false))
            .unwrap_or_else(|| {
                crate::media_control::read_host_volume_state()
                    .map(|v| (v.level_percent.min(100), v.muted))
                    .unwrap_or((50, false))
            });
        crate::notchie::NotchieSnapshot {
            is_light: theme.is_light,
            accent_rgb: theme.accent_rgb_u32(),
            peer_name,
            battery_pct: st
                .phone_state
                .as_ref()
                .and_then(|p| p.battery_pct)
                .or(st.live.active_client_battery_pct),
            charging: st
                .phone_state
                .as_ref()
                .map(|p| p.charging)
                .unwrap_or(st.live.active_client_charging),
            unread_notifications: st.bridged_notifications.len(),
            recent_notifications,
            now_playing_title: now_playing
                .as_ref()
                .map(|np| np.title.clone())
                .filter(|s| !s.is_empty()),
            now_playing_artist: now_playing
                .as_ref()
                .map(|np| np.artist.clone())
                .filter(|s| !s.is_empty()),
            is_playing: now_playing.as_ref().is_some_and(|np| np.is_playing),
            volume_pct,
            muted,
            dnd_enabled: st.phone_state.as_ref().is_some_and(|p| p.dnd_enabled),
            torch_on: st.phone_state.as_ref().is_some_and(|p| p.torch_on),
            ringing: st.phone_ringing_local,
            is_english: crate::i18n::ui_language() == crate::i18n::UiLanguage::English,
        }
    }

    fn push_notchie_snapshot_if_changed(ctx: &DashboardContext) {
        if ctx.notchie_controller.borrow().is_none() {
            return;
        }
        let snap = build_notchie_snapshot(ctx);
        if ctx.last_notchie_snapshot.borrow().as_ref() == Some(&snap) {
            return;
        }
        if let Some(ref ctrl) = *ctx.notchie_controller.borrow() {
            ctrl.update(snap.clone());
        }
        *ctx.last_notchie_snapshot.borrow_mut() = Some(snap);
    }

    unsafe fn sync_notchie_controller(hwnd: HWND, ctx: &DashboardContext) {
        let enabled = ctx.state.borrow().settings.notchie_enabled;
        if !enabled {
            if let Some(ctrl) = ctx.notchie_controller.borrow_mut().take() {
                ctrl.set_visible(false);
                ctrl.shutdown();
            }
            ctx.last_notchie_snapshot.borrow_mut().take();
            if ctx.notchie_hotkey_registered.replace(false) {
                let _ = UnregisterHotKey(hwnd, HOTKEY_NOTCHIE_ID);
            }
            return;
        }

        if ctx.notchie_controller.borrow().is_none() {
            let queue = Arc::clone(&ctx.notchie_action_queue);
            let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
            let hwnd_raw = hwnd.0 as isize;
            let ctrl = crate::notchie::NotchieController::spawn(Arc::new(move |action| {
                if let Ok(mut q) = queue.lock() {
                    if q.len() < 32 {
                        q.push(action);
                    }
                }
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_NOTCHIE_ACTION);
            }));
            *ctx.notchie_controller.borrow_mut() = Some(ctrl);
        }
        if !ctx.notchie_hotkey_registered.get() {
            let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
            if RegisterHotKey(hwnd, HOTKEY_NOTCHIE_ID, mods, u32::from(b'N')).is_ok() {
                ctx.notchie_hotkey_registered.set(true);
            }
        }
        push_notchie_snapshot_if_changed(ctx);
        if let Some(ref ctrl) = *ctx.notchie_controller.borrow() {
            ctrl.set_visible(true);
        }
    }

    unsafe fn handle_notchie_action(
        hwnd: HWND,
        ctx: &DashboardContext,
        action: crate::notchie::NotchieAction,
    ) {
        use crate::notchie::NotchieAction;
        match action {
            NotchieAction::MediaPrev => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::MediaPrev);
            }
            NotchieAction::MediaPlayPause => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::MediaPlayPause);
            }
            NotchieAction::MediaNext => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::MediaNext);
            }
            NotchieAction::ToggleMute => {
                let currently_muted = crate::media_control::read_host_volume_state()
                    .is_some_and(|v| v.muted);
                let _ = crate::media_control::apply_host_volume_state(None, Some(!currently_muted));
                push_notchie_snapshot_if_changed(ctx);
            }
            NotchieAction::PhoneRingToggle => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::PhoneQuickRing);
            }
            NotchieAction::PhoneDndToggle => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::PhoneQuickDnd);
            }
            NotchieAction::PhoneTorchToggle => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::PhoneQuickTorch);
            }
            NotchieAction::ShelfSendFiles(paths) => {
                let raw_paths: Vec<String> = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                let Ok(valid) = validate_safe_drop_paths(&raw_paths) else {
                    return;
                };
                if valid.is_empty() {
                    return;
                }
                if let Some(active_name) = current_active_client_name(ctx) {
                    let target_key = card_transfer_key_for_name(&active_name);
                    start_ipc_host_file_push(hwnd, ctx, target_key, active_name, valid);
                } else {
                    show_dashboard_window(hwnd);
                    set_active_view(hwnd, ctx, NavView::Home);
                    set_home_feedback(
                        ctx,
                        tr("Nessun telefono collegato al momento.").to_owned(),
                        true,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            NotchieAction::ShelfQrShareFile(path) => {
                let raw_path = path.to_string_lossy().into_owned();
                let Ok(mut valid) = validate_safe_drop_paths(&[raw_path]) else {
                    return;
                };
                let Some(safe_path) = valid.pop() else {
                    return;
                };
                let file_label = safe_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("File")
                    .to_owned();
                show_dashboard_window(hwnd);
                set_active_view(hwnd, ctx, NavView::Share);
                match QrSharePayload::from_file(&safe_path) {
                    Ok(payload) => {
                        spawn_qr_share_session(hwnd, ctx, payload, file_label, true);
                    }
                    Err(err) => {
                        let mut st = ctx.state.borrow_mut();
                        st.qr_feedback = pick(
                            format!("File non condivisibile via QR: {err}"),
                            format!("File cannot be shared via QR: {err}"),
                        );
                        st.qr_feedback_is_err = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            NotchieAction::OpenDashboard => {
                show_dashboard_window(hwnd);
                trigger_refresh_if_window_restored(hwnd, ctx);
            }
        }
        push_notchie_snapshot_if_changed(ctx);
    }

    unsafe fn send_drop_message_from_ui(
        hwnd: HWND,
        ctx: &DashboardContext,
        kind: AetherDropKind,
        text: String,
        file_name: Option<String>,
        file_size: Option<u64>,
    ) {
        let sender_device = ctx.state.borrow().live.device_name.clone();
        let msg = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: generate_drop_message_id(),
            sender_device,
            target_device: None,
            kind,
            text,
            file_name,
            file_size,
            sha256_hex: None,
            timestamp_unix: now_unix_secs_u64(),
        };
        if let Err(err) = msg.validate() {
            let mut st = ctx.state.borrow_mut();
            st.drop_feedback = pick(
                format!("Messaggio Drop non valido: {err}"),
                format!("Invalid Drop message: {err}"),
            );
            st.drop_feedback_is_err = true;
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }
        let history_path = drop_history_primary_path(&ctx.config.config_dir);
        let disk_history = DropStore::load_from_path(&history_path);
        let persist_snapshot = {
            let mut st = ctx.state.borrow_mut();
            for entry in disk_history.entries_newest_first() {
                let _ = st.drop_store.add_entry(entry.clone());
            }
            st.drop_store.add_entry(DropEntry::from_message(&msg, true));
            st.drop_scroll_y = 0.0;
            st.drop_store.clone()
        };
        save_persistent_drop_store(&ctx.config.config_dir, &persist_snapshot);
        ctx.state.borrow_mut().last_drop_history_stamp = file_mtime_stamp(&history_path);
        let push_res = write_drop_push_request(&ctx.config.config_dir, &msg);
        {
            let mut st = ctx.state.borrow_mut();
            let has_connected = current_active_client_name(ctx).is_some();
            match push_res {
                Ok(()) if has_connected => {
                    st.drop_feedback = tr("Inviato via Drop").to_owned();
                    st.drop_feedback_is_err = false;
                }
                Ok(()) => {
                    st.drop_feedback = tr("Salvato in Drop (nessun dispositivo connesso)").to_owned();
                    st.drop_feedback_is_err = false;
                }
                Err(err) => {
                    tracing::debug!(error = %err, "write_drop_push_request failed");
                    st.drop_feedback = tr("Salvato in Drop localmente").to_owned();
                    st.drop_feedback_is_err = false;
                }
            }
        }
        clamp_dashboard_scrolls(ctx);
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn apply_frameless_aether_frame(hwnd: HWND) {
        let dark_mode: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_mode as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let shadow_margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 1,
            cyBottomHeight: 0,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &shadow_margins);
    }

    /// Applies native Windows 11 Fluent Glass DWM attributes (dark mode, rounded corners,
    /// Desktop Acrylic with Mica Alt / Mica fallback) and extends the glass frame into the
    /// client area ONLY when `DWMWA_SYSTEMBACKDROP_TYPE` succeeds (Windows 11 22H2+).
    /// Used for standalone dialogs that retain a native Win32 caption bar.
    /// Returns `false` on Windows 10 / unsupported RDP so the renderer uses its clean opaque fallback.
    unsafe fn apply_fluent_glass_backdrop(hwnd: HWND) -> bool {
        let dark_mode: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_mode as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );

        let backdrop_ok = [
            DWMSBT_TRANSIENTWINDOW.0,
            DWMSBT_TABBEDWINDOW.0,
            DWMSBT_MAINWINDOW.0,
        ]
        .iter()
        .any(|backdrop| {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (backdrop as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            )
            .is_ok()
        });
        if !backdrop_ok {
            return false;
        }

        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        DwmExtendFrameIntoClientArea(hwnd, &margins).is_ok()
    }

    fn apply_layered_opaque_edit_if_needed(edit: HWND, dwm_backdrop_active: bool) {
        if !dwm_backdrop_active || edit.0.is_null() {
            return;
        }
        unsafe {
            let ex = GetWindowLongPtrW(edit, GWL_EXSTYLE);
            SetWindowLongPtrW(edit, GWL_EXSTYLE, ex | (WS_EX_LAYERED.0 as isize));
            let _ = SetLayeredWindowAttributes(edit, COLORREF(0), 255, LWA_ALPHA);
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
        dwm_backdrop_active: bool,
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
                rect: rect_wh(s(x + 6), s(y + (h - 22) / 2), s(w - 12), s(22)),
                id: spec.id,
                font: spec.font,
            },
        );
        apply_edit_padding_and_limit(edit, spec.limit, dpi);
        apply_layered_opaque_edit_if_needed(edit, dwm_backdrop_active);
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
    // Clean Direct2D Modal Dialogs (Rename, Manual Connect, Personal Key, Invite, Add, Username)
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

    #[derive(Clone, PartialEq, Eq)]
    enum ModalKind {
        RenameDevice,
        RenameSavedFriend,
        ManualConnect,
        PersonalKey,
        InviteFriend,
        AddFriend,
        EditUsername,
        QuickReplyNotification {
            notification_id: String,
            app_name: String,
            title: String,
        },
    }

    enum ModalOutcome {
        DeviceRenamed(String),
        ManualConnect { target: String, pin: String },
        PersonalKeySaved(Option<String>),
        InviteCreated {
            friend_name: String,
            access: FriendAccess,
        },
        FriendAdded(Box<FriendEntry>),
        SendFriendRequest(String),
        UsernameUpdated(String),
        SignalingUpdated(Option<String>),
        QuickReplySubmitted {
            notification_id: String,
            reply_text: String,
        },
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
        dpi: Cell<u32>,
        dwm_backdrop_active: bool,
        theme: ThemePalette,
        gdi: &'a DashboardGdi,
        owned_fonts: RefCell<(HFONT, HFONT)>,
        edit_primary: HWND,
        edit_primary_spec: Option<((i32, i32, i32, i32), bool)>,
        edit_secondary: HWND,
        edit_secondary_spec: Option<((i32, i32, i32, i32), bool)>,
        own_tag: Option<String>,
        pairing_pin: String,
        primary_link: String,
        on_signaling_saved: Option<&'a super::SignalingSaveCallback>,
        on_access_key_saved: Option<&'a super::AccessKeySaveCallback>,
        d2d: RefCell<Option<D2dUiRenderer>>,
        hits: RefCell<Vec<HitRegion<ModalHit>>>,
        state: RefCell<ModalUiState>,
    }

    impl Drop for ModalContext<'_> {
        fn drop(&mut self) {
            let (f_ui, f_mono) = *self.owned_fonts.borrow();
            unsafe {
                if !f_ui.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(f_ui.0));
                }
                if !f_mono.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(f_mono.0));
                }
            }
        }
    }

    unsafe fn paint_modal(hwnd: HWND, mctx: &ModalContext<'_>) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);

        let vm = {
            let st = mctx.state.borrow();
            match mctx.kind {
                ModalKind::RenameDevice => ModalRenderVm {
                    kind: ModalVmKind::RenameDevice,
                    title: tr("Rinomina questo PC").to_owned(),
                    subtitle: tr("Scegli un nome leggibile visibile agli altri dispositivi")
                        .to_owned(),
                    extra_info: tr(
                        "Max 32 caratteri · lascia vuoto per usare il nome di Windows.",
                    )
                    .to_owned(),
                    selected_access: 0,
                    feedback: st.feedback.0.clone(),
                    feedback_is_err: st.feedback.1,
                    focused_edit: st.focused_edit,
                    hovered: st.hovered,
                    pressed: st.pressed,
                },
                ModalKind::RenameSavedFriend => ModalRenderVm {
                    kind: ModalVmKind::RenameDevice,
                    title: tr("Rinomina dispositivo").to_owned(),
                    subtitle: tr("Scegli un nome per riconoscere questo dispositivo").to_owned(),
                    extra_info: tr(
                        "Max 32 caratteri · visibile solo su questo dispositivo.",
                    )
                    .to_owned(),
                    selected_access: 0,
                    feedback: st.feedback.0.clone(),
                    feedback_is_err: st.feedback.1,
                    focused_edit: st.focused_edit,
                    hovered: st.hovered,
                    pressed: st.pressed,
                },
                ModalKind::ManualConnect => ModalRenderVm {
                    kind: ModalVmKind::ManualConnect,
                    title: tr("Connetti con Codice / Link").to_owned(),
                    subtitle: tr(
                        "Incolla un codice 8 caratteri (XXXX-XXXX), un link velox:// o un IP",
                    )
                    .to_owned(),
                    extra_info: String::new(),
                    selected_access: 0,
                    feedback: st.feedback.0.clone(),
                    feedback_is_err: st.feedback.1,
                    focused_edit: st.focused_edit,
                    hovered: st.hovered,
                    pressed: st.pressed,
                },
                ModalKind::PersonalKey => ModalRenderVm {
                    kind: ModalVmKind::PersonalKey,
                    title: tr("Chiave Personale & PIN").to_owned(),
                    subtitle: tr(
                        "Imposta una chiave fissa per collegarti senza PIN (lascia vuoto per rimuovere)",
                    )
                    .to_owned(),
                    extra_info: pick(
                        format!("PIN attuale: {}", mctx.pairing_pin),
                        format!("Current PIN: {}", mctx.pairing_pin),
                    ),
                    selected_access: 0,
                    feedback: st.feedback.0.clone(),
                    feedback_is_err: st.feedback.1,
                    focused_edit: st.focused_edit,
                    hovered: st.hovered,
                    pressed: st.pressed,
                },
                ModalKind::InviteFriend => ModalRenderVm {
                    kind: ModalVmKind::InviteFriend,
                    title: tr("Invita un Ospite").to_owned(),
                    subtitle: tr("Scegli un nome e il livello di accesso su questo PC").to_owned(),
                    extra_info: String::new(),
                    selected_access: st.selected_access,
                    feedback: st.feedback.0.clone(),
                    feedback_is_err: st.feedback.1,
                    focused_edit: st.focused_edit,
                    hovered: st.hovered,
                    pressed: st.pressed,
                },
                ModalKind::AddFriend => ModalRenderVm {
                    kind: ModalVmKind::AddFriend,
                    title: tr("Aggiungi per Tag o Codice").to_owned(),
                    subtitle: tr(
                        "Inserisci un Tag (es. Nome#12345), un link velox://friend o il Signaling P2P",
                    )
                    .to_owned(),
                    extra_info: String::new(),
                    selected_access: 0,
                    feedback: st.feedback.0.clone(),
                    feedback_is_err: st.feedback.1,
                    focused_edit: st.focused_edit,
                    hovered: st.hovered,
                    pressed: st.pressed,
                },
                ModalKind::EditUsername => {
                    let sub = match mctx.own_tag.as_deref() {
                        Some(tag) => {
                            pick(format!("Tag attuale: {tag}"), format!("Current tag: {tag}"))
                        }
                        None => tr("Scegli il tuo nome visibile agli amici").to_owned(),
                    };
                    ModalRenderVm {
                        kind: ModalVmKind::EditUsername,
                        title: tr("Modifica Username Velox").to_owned(),
                        subtitle: sub,
                        extra_info: String::new(),
                        selected_access: 0,
                        feedback: st.feedback.0.clone(),
                        feedback_is_err: st.feedback.1,
                        focused_edit: st.focused_edit,
                        hovered: st.hovered,
                        pressed: st.pressed,
                    }
                }
                ModalKind::QuickReplyNotification {
                    ref app_name,
                    ref title,
                    ..
                } => {
                    let app_clean = sanitize_single_line_ui_text(app_name, 32);
                    let hdr = if app_clean.is_empty() {
                        tr("Risposta rapida").to_owned()
                    } else {
                        format!("{} · {app_clean}", tr("Rispondi"))
                    };
                    let sub = sanitize_single_line_ui_text(title, 72);
                    ModalRenderVm {
                        kind: ModalVmKind::QuickReplyNotification,
                        title: hdr,
                        subtitle: if sub.is_empty() {
                            tr("Invia una risposta rapida alla notifica").to_owned()
                        } else {
                            sub
                        },
                        extra_info: tr(
                            "La risposta viene inviata subito al telefono Android connesso.",
                        )
                        .to_owned(),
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
                    tr("Direct2D non disponibile"),
                    tr("[ Chiudi ]"),
                    close_rc,
                    mctx.dpi.get(),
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
            ModalHit::GenerateStrongKey => {
                match generate_friend_secret() {
                    Ok(strong_key) => {
                        set_window_text(mctx.edit_primary, &strong_key);
                        let copied = write_sensitive_clipboard_text_safe(&strong_key);
                        if let Some(cb) = mctx.on_access_key_saved {
                            match cb(Some(strong_key.clone())) {
                                Ok(true) => {
                                    let mut st = mctx.state.borrow_mut();
                                    st.outcome = Some(ModalOutcome::PersonalKeySaved(Some(strong_key)));
                                    st.feedback = (
                                        if copied {
                                            tr("Chiave forte 80-bit salvata e copiata!").to_owned()
                                        } else {
                                            tr("Chiave forte 80-bit salvata!").to_owned()
                                        },
                                        false,
                                    );
                                }
                                Ok(false) => {
                                    let mut st = mctx.state.borrow_mut();
                                    st.outcome = Some(ModalOutcome::PersonalKeySaved(None));
                                    st.feedback = (tr("Chiave rimossa.").to_owned(), false);
                                }
                                Err(err) => {
                                    mctx.state.borrow_mut().feedback = (err, true);
                                }
                            }
                        } else {
                            mctx.state.borrow_mut().feedback = (
                                tr("Chiave generata (premi Salva).").to_owned(),
                                false,
                            );
                        }
                    }
                    Err(err) => {
                        mctx.state.borrow_mut().feedback = (
                            pick(
                                format!("Errore generazione chiave: {err}"),
                                format!("Key generation error: {err}"),
                            ),
                            true,
                        );
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            ModalHit::CopyPin => {
                let ok = write_sensitive_clipboard_text_safe(&mctx.pairing_pin);
                mctx.state.borrow_mut().feedback = (
                    if ok {
                        pick(
                            format!("PIN {} copiato!", mctx.pairing_pin),
                            format!("PIN {} copied!", mctx.pairing_pin),
                        )
                    } else {
                        tr("Errore copia negli appunti.").to_owned()
                    },
                    !ok,
                );
                let _ = InvalidateRect(hwnd, None, false);
            }
            ModalHit::CopyPrimaryLink => {
                let ok = write_sensitive_clipboard_text_safe(&mctx.primary_link);
                mctx.state.borrow_mut().feedback = (
                    if ok {
                        tr("Link rapido copiato negli appunti!").to_owned()
                    } else {
                        tr("Errore copia negli appunti.").to_owned()
                    },
                    !ok,
                );
                let _ = InvalidateRect(hwnd, None, false);
            }
            ModalHit::Submit => match mctx.kind {
                ModalKind::RenameDevice | ModalKind::RenameSavedFriend => {
                    let raw = read_window_text(mctx.edit_primary);
                    let clean = sanitize_device_name(&raw);
                    if mctx.kind == ModalKind::RenameSavedFriend && clean.is_empty() {
                        mctx.state.borrow_mut().feedback =
                            (tr("Inserisci un nome valido.").to_owned(), true);
                        let _ = InvalidateRect(hwnd, None, false);
                        return;
                    }
                    {
                        let mut st = mctx.state.borrow_mut();
                        st.outcome = Some(ModalOutcome::DeviceRenamed(clean));
                        st.done = true;
                    }
                    let _ = DestroyWindow(hwnd);
                }
                ModalKind::ManualConnect => {
                    let target = read_window_text(mctx.edit_primary).trim().to_owned();
                    let pin = read_window_text(mctx.edit_secondary).trim().to_owned();
                    if target.is_empty() {
                        mctx.state.borrow_mut().feedback = (
                            tr("Inserisci un codice XXXX-XXXX, un link velox:// oppure un IP.")
                                .to_owned(),
                            true,
                        );
                        let _ = InvalidateRect(hwnd, None, false);
                        return;
                    }
                    {
                        let mut st = mctx.state.borrow_mut();
                        st.outcome = Some(ModalOutcome::ManualConnect { target, pin });
                        st.done = true;
                    }
                    let _ = DestroyWindow(hwnd);
                }
                ModalKind::PersonalKey => {
                    let trimmed = read_window_text(mctx.edit_primary).trim().to_owned();
                    if !trimmed.is_empty() && trimmed.len() < 4 {
                        mctx.state.borrow_mut().feedback = (
                            tr("Minimo 4 caratteri (oppure lascia vuoto per rimuovere).")
                                .to_owned(),
                            true,
                        );
                        let _ = InvalidateRect(hwnd, None, false);
                        return;
                    }
                    let opt = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.clone())
                    };
                    if let Some(cb) = mctx.on_access_key_saved {
                        match cb(opt.clone()) {
                            Ok(true) => {
                                let weak = trimmed.len() < 8;
                                let mut st = mctx.state.borrow_mut();
                                st.outcome = Some(ModalOutcome::PersonalKeySaved(opt));
                                st.feedback = (
                                    if weak {
                                        tr("Chiave salvata (consigliato usare 'Gen 80-bit').")
                                            .to_owned()
                                    } else {
                                        tr("Chiave Personale salvata!").to_owned()
                                    },
                                    weak,
                                );
                            }
                            Ok(false) => {
                                let mut st = mctx.state.borrow_mut();
                                st.outcome = Some(ModalOutcome::PersonalKeySaved(None));
                                st.feedback =
                                    (tr("Chiave Personale rimossa (solo PIN).").to_owned(), false);
                            }
                            Err(err) => {
                                mctx.state.borrow_mut().feedback = (err, true);
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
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
                                tr("Username non valido: usa 3–24 caratteri (lettere, numeri, _ o -).")
                                    .to_owned(),
                                true,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                ModalKind::QuickReplyNotification {
                    ref notification_id,
                    ..
                } => {
                    let raw_reply = read_window_text(mctx.edit_primary);
                    let reply_text = sanitize_multiline_payload(raw_reply.trim(), 512);
                    if reply_text.is_empty() {
                        mctx.state.borrow_mut().feedback = (
                            tr("Inserisci un messaggio di risposta.").to_owned(),
                            true,
                        );
                        let _ = InvalidateRect(hwnd, None, false);
                        return;
                    }
                    {
                        let mut st = mctx.state.borrow_mut();
                        st.outcome = Some(ModalOutcome::QuickReplySubmitted {
                            notification_id: notification_id.clone(),
                            reply_text,
                        });
                        st.done = true;
                    }
                    let _ = DestroyWindow(hwnd);
                }
            },
            ModalHit::SaveSignaling => {
                let raw_sig = read_window_text(mctx.edit_secondary);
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
                                Some(ref s) => pick(
                                    format!("Signaling salvato: {s}"),
                                    format!("Signaling saved: {s}"),
                                ),
                                None => tr("Server Signaling rimosso.").to_owned(),
                            };
                            let mut st = mctx.state.borrow_mut();
                            st.feedback = (msg, false);
                            st.outcome = Some(ModalOutcome::SignalingUpdated(saved));
                        }
                        Err(err) => {
                            mctx.state.borrow_mut().feedback = (err, true);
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
                    if mctx.theme.is_light {
                        SetTextColor(hdc, COL_TEXT_PRIMARY_LIGHT);
                        SetBkColor(hdc, COL_INPUT_BG_LIGHT);
                        return LRESULT(mctx.gdi.brush_input_light.0 as isize);
                    } else {
                        SetTextColor(hdc, COL_TEXT_PRIMARY);
                        SetBkColor(hdc, COL_INPUT_BG);
                        return LRESULT(mctx.gdi.brush_input.0 as isize);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_MOUSEMOVE => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let (dx, dy) = lparam_to_dip(lparam, mctx.dpi.get());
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
                    let (dx, dy) = lparam_to_dip(lparam, mctx.dpi.get());
                    let focus_target = match mctx.kind {
                        ModalKind::RenameDevice
                            if dip_box_contains(RECT_MODAL_RENAME_INPUT, dx, dy) =>
                        {
                            Some(mctx.edit_primary)
                        }
                        ModalKind::ManualConnect
                            if dip_box_contains(RECT_MODAL_MANUAL_TARGET, dx, dy) =>
                        {
                            Some(mctx.edit_primary)
                        }
                        ModalKind::ManualConnect
                            if dip_box_contains(RECT_MODAL_MANUAL_PIN, dx, dy) =>
                        {
                            Some(mctx.edit_secondary)
                        }
                        ModalKind::PersonalKey
                            if dip_box_contains(RECT_MODAL_KEY_INPUT, dx, dy) =>
                        {
                            Some(mctx.edit_primary)
                        }
                        ModalKind::InviteFriend
                            if dip_box_contains(RECT_MODAL_INVITE_NAME, dx, dy) =>
                        {
                            Some(mctx.edit_primary)
                        }
                        ModalKind::AddFriend if dip_box_contains(RECT_MODAL_ADD_CODE, dx, dy) => {
                            Some(mctx.edit_primary)
                        }
                        ModalKind::AddFriend if dip_box_contains(RECT_MODAL_ADD_SIG, dx, dy) => {
                            Some(mctx.edit_secondary)
                        }
                        ModalKind::EditUsername
                            if dip_box_contains(RECT_MODAL_USERNAME_INPUT, dx, dy) =>
                        {
                            Some(mctx.edit_primary)
                        }
                        ModalKind::QuickReplyNotification { .. }
                            if dip_box_contains(RECT_MODAL_QUICK_REPLY_INPUT, dx, dy) =>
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
                    let (dx, dy) = lparam_to_dip(lparam, mctx.dpi.get());
                    let hit = hit_test(&mctx.hits.borrow(), dx, dy);
                    let pressed = mctx.state.borrow_mut().pressed.take();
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
                                ID_MODAL_EDIT_SECONDARY => 2,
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
            WM_DPICHANGED => {
                if !ptr.is_null() {
                    let mctx = &*ptr;
                    let new_dpi = ((wparam.0 & 0xFFFF) as u32).clamp(96, 384);
                    mctx.dpi.set(new_dpi);
                    if lparam.0 != 0 {
                        let suggested = &*(lparam.0 as *const RECT);
                        let _ = SetWindowPos(
                            hwnd,
                            HWND::default(),
                            suggested.left,
                            suggested.top,
                            suggested.right - suggested.left,
                            suggested.bottom - suggested.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    if let Ok(mut d2d_opt) = mctx.d2d.try_borrow_mut() {
                        if let Some(ref mut renderer) = *d2d_opt {
                            renderer.update_dpi(new_dpi);
                        } else if let Ok(mut renderer) =
                            D2dUiRenderer::new_with_backdrop(new_dpi, mctx.dwm_backdrop_active)
                        {
                            renderer.set_theme(mctx.theme);
                            *d2d_opt = Some(renderer);
                        }
                    }
                    let new_ui = DashboardGdi::make_font("Segoe UI", 14, new_dpi);
                    let new_mono = DashboardGdi::make_font("Consolas", 13, new_dpi);
                    let reposition = |edit: HWND, spec: Option<((i32, i32, i32, i32), bool)>| {
                        if edit.0.is_null() {
                            return;
                        }
                        if let Some(((x, y, w, h), is_mono)) = spec {
                            let font = if is_mono { new_mono } else { new_ui };
                            SendMessageW(edit, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(0));
                            apply_edit_padding(edit, new_dpi);
                            let _ = MoveWindow(
                                edit,
                                scale_px(x + 6, new_dpi),
                                scale_px(y + (h - 22) / 2, new_dpi),
                                scale_px(w - 12, new_dpi),
                                scale_px(22, new_dpi),
                                true,
                            );
                        }
                    };
                    reposition(mctx.edit_primary, mctx.edit_primary_spec);
                    reposition(mctx.edit_secondary, mctx.edit_secondary_spec);
                    let (old_ui, old_mono) = {
                        let mut fonts = mctx.owned_fonts.borrow_mut();
                        std::mem::replace(&mut *fonts, (new_ui, new_mono))
                    };
                    if !old_ui.0.is_null() {
                        let _ = DeleteObject(HGDIOBJ(old_ui.0));
                    }
                    if !old_mono.0.is_null() {
                        let _ = DeleteObject(HGDIOBJ(old_mono.0));
                    }
                    let _ = InvalidateRect(hwnd, None, false);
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
        default_secondary: &'a str,
        focus_secondary: bool,
        own_tag: Option<String>,
        pairing_pin: String,
        primary_link: String,
        on_signaling_saved: Option<&'a super::SignalingSaveCallback>,
        on_access_key_saved: Option<&'a super::AccessKeySaveCallback>,
    }

    unsafe fn run_modal_dialog(
        params: ModalDialogParams<'_>,
        theme: ThemePalette,
    ) -> Option<ModalOutcome> {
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
            ModalKind::RenameDevice => (tr("Rinomina PC — Velox"), MODAL_RENAME_W, MODAL_RENAME_H),
            ModalKind::RenameSavedFriend => (
                tr("Rinomina dispositivo — Velox"),
                MODAL_RENAME_W,
                MODAL_RENAME_H,
            ),
            ModalKind::ManualConnect => (
                tr("Connessione manuale — Velox"),
                MODAL_MANUAL_W,
                MODAL_MANUAL_H,
            ),
            ModalKind::PersonalKey => (tr("Chiave Personale — Velox"), MODAL_KEY_W, MODAL_KEY_H),
            ModalKind::InviteFriend => {
                (tr("Invita Ospite — Velox"), MODAL_INVITE_W, MODAL_INVITE_H)
            }
            ModalKind::AddFriend => (tr("Aggiungi per Tag — Velox"), MODAL_ADD_W, MODAL_ADD_H),
            ModalKind::EditUsername => (
                tr("Modifica Username — Velox"),
                MODAL_USERNAME_W,
                MODAL_USERNAME_H,
            ),
            ModalKind::QuickReplyNotification { .. } => (
                tr("Risposta rapida — Velox"),
                MODAL_QUICK_REPLY_W,
                MODAL_QUICK_REPLY_H,
            ),
        };
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let ex_style = WS_EX_DLGMODALFRAME;
        let (win_w, win_h) =
            compute_outer_window_size(client_w, client_h, style, ex_style, params.dpi);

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

        let dwm_backdrop_active = apply_fluent_glass_backdrop(dlg);
        apply_window_dark_mode_attribute(dlg, theme.is_light);

        let (edit_primary, edit_secondary) = match params.kind {
            ModalKind::RenameDevice | ModalKind::RenameSavedFriend => (
                create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    dwm_backdrop_active,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_RENAME_INPUT,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_ui,
                        limit: 32,
                    },
                ),
                HWND::default(),
            ),
            ModalKind::ManualConnect => (
                create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    dwm_backdrop_active,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_MANUAL_TARGET,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_mono,
                        limit: 2048,
                    },
                ),
                create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    dwm_backdrop_active,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_MANUAL_PIN,
                        id: ID_MODAL_EDIT_SECONDARY,
                        text: params.default_secondary,
                        font: params.gdi.font_mono,
                        limit: 128,
                    },
                ),
            ),
            ModalKind::PersonalKey => (
                create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    dwm_backdrop_active,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_KEY_INPUT,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_mono,
                        limit: 64,
                    },
                ),
                HWND::default(),
            ),
            ModalKind::InviteFriend => (
                create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    dwm_backdrop_active,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_INVITE_NAME,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_ui,
                        limit: 64,
                    },
                ),
                HWND::default(),
            ),
            ModalKind::AddFriend => (
                create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    dwm_backdrop_active,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_ADD_CODE,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_mono,
                        limit: 2048,
                    },
                ),
                create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    dwm_backdrop_active,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_ADD_SIG,
                        id: ID_MODAL_EDIT_SECONDARY,
                        text: params.default_secondary,
                        font: params.gdi.font_mono,
                        limit: 256,
                    },
                ),
            ),
            ModalKind::EditUsername => (
                create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    dwm_backdrop_active,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_USERNAME_INPUT,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_mono,
                        limit: 24,
                    },
                ),
                HWND::default(),
            ),
            ModalKind::QuickReplyNotification { .. } => (
                create_dark_edit(
                    dlg,
                    params.hinstance,
                    params.dpi,
                    dwm_backdrop_active,
                    DarkEditSpec {
                        box_dip: RECT_MODAL_QUICK_REPLY_INPUT,
                        id: ID_MODAL_EDIT_PRIMARY,
                        text: params.default_primary,
                        font: params.gdi.font_ui,
                        limit: 512,
                    },
                ),
                HWND::default(),
            ),
        };

        let init_focus_hwnd = if params.focus_secondary && !edit_secondary.0.is_null() {
            edit_secondary
        } else {
            edit_primary
        };
        let init_focus_slot = if init_focus_hwnd == edit_secondary {
            2
        } else {
            1
        };

        let (edit_primary_spec, edit_secondary_spec) = match params.kind {
            ModalKind::RenameDevice | ModalKind::RenameSavedFriend => {
                (Some((RECT_MODAL_RENAME_INPUT, false)), None)
            }
            ModalKind::ManualConnect => (
                Some((RECT_MODAL_MANUAL_TARGET, true)),
                Some((RECT_MODAL_MANUAL_PIN, true)),
            ),
            ModalKind::PersonalKey => (Some((RECT_MODAL_KEY_INPUT, true)), None),
            ModalKind::InviteFriend => (Some((RECT_MODAL_INVITE_NAME, false)), None),
            ModalKind::AddFriend => (
                Some((RECT_MODAL_ADD_CODE, true)),
                Some((RECT_MODAL_ADD_SIG, true)),
            ),
            ModalKind::EditUsername => (Some((RECT_MODAL_USERNAME_INPUT, true)), None),
            ModalKind::QuickReplyNotification { .. } => {
                (Some((RECT_MODAL_QUICK_REPLY_INPUT, false)), None)
            }
        };

        let mut d2d = D2dUiRenderer::new_with_backdrop(params.dpi, dwm_backdrop_active).ok();
        if let Some(ref mut renderer) = d2d {
            renderer.set_theme(theme);
        }
        let mctx = Box::new(ModalContext {
            kind: params.kind,
            dpi: Cell::new(params.dpi),
            dwm_backdrop_active,
            theme,
            gdi: params.gdi,
            owned_fonts: RefCell::new((HFONT::default(), HFONT::default())),
            edit_primary,
            edit_primary_spec,
            edit_secondary,
            edit_secondary_spec,
            own_tag: params.own_tag,
            pairing_pin: params.pairing_pin,
            primary_link: params.primary_link,
            on_signaling_saved: params.on_signaling_saved,
            on_access_key_saved: params.on_access_key_saved,
            d2d: RefCell::new(d2d),
            hits: RefCell::new(Vec::new()),
            state: RefCell::new(ModalUiState {
                selected_access: 0,
                focused_edit: init_focus_slot,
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
        let _ = SetFocus(init_focus_hwnd);
        SendMessageW(init_focus_hwnd, EM_SETSEL, WPARAM(0), LPARAM(-1));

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
                    let hit = if matches!(mctx.kind, ModalKind::AddFriend)
                        && !edit_secondary.0.is_null()
                        && msg.hwnd == edit_secondary
                    {
                        ModalHit::SaveSignaling
                    } else {
                        ModalHit::Submit
                    };
                    handle_modal_hit(dlg, &mctx, hit);
                    continue;
                }
                if vk == VK_TAB.0 && !edit_secondary.0.is_null() {
                    let next = if msg.hwnd == edit_primary {
                        edit_secondary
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
    // Main Zero-Friction Direct2D Dashboard (`860 × 560` DIPs)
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

        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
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

        let dwm_backdrop_active = unsafe {
            // Frameless custom-titlebar window: apply dark mode + Win11 rounded corners + minimal
            // 1px shadow margin (never `-1` sheet-of-glass) so DWM never paints ghosted native
            // `— □ ×` caption buttons behind our Direct2D window controls.
            apply_frameless_aether_frame(hwnd);
            let _ = ChangeWindowMessageFilterEx(hwnd, WM_VELOX_SHOW_DASHBOARD, MSGFLT_ALLOW, None);
            // UIPI-safe Drag & Drop: allow Medium-integrity Explorer drops into Admin Velox.exe.
            DragAcceptFiles(hwnd, true);
            const WM_COPYGLOBALDATA: u32 = 0x0049;
            for msg in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
                let _ = ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None);
            }
            false
        };
        // Event-driven OS clipboard listener (0% CPU at idle; cleaned up in WM_DESTROY).
        let clipboard_listener_registered = unsafe { AddClipboardFormatListener(hwnd) }.is_ok();

        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let gdi = DashboardGdi::new(dpi);
        let d2d = match D2dUiRenderer::new_with_backdrop(dpi, dwm_backdrop_active) {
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

        // Frameless (`WM_NCCALCSIZE = 0`): client rect equals outer window rect.
        let win_w = scale_px(DASHBOARD_W, dpi);
        let win_h = scale_px(DASHBOARD_H, dpi);
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                ((screen_w - win_w) / 2).max(8),
                ((screen_h - win_h) / 2).max(8),
                win_w,
                win_h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }

        // ONLY ONE native Win32 child EDIT lives on the main window (the Home search pill).
        // Hidden while empty & unfocused so DirectWrite renders a crisp dark placeholder,
        // and unconditionally hidden whenever Share, Settings, Approval, or a modal is open.
        let edit_search = create_dark_edit(
            hwnd,
            hinstance,
            dpi,
            dwm_backdrop_active,
            DarkEditSpec {
                box_dip: search_edit_box_dip(DASHBOARD_W as f32, false),
                id: ID_EDIT_SEARCH,
                text: "",
                font: gdi.font_ui,
                limit: 512,
            },
        );
        let edit_activity_search = create_dark_edit(
            hwnd,
            hinstance,
            dpi,
            dwm_backdrop_active,
            DarkEditSpec {
                box_dip: activity_search_edit_box_dip(DASHBOARD_W as f32, false),
                id: ID_EDIT_ACTIVITY_SEARCH,
                text: "",
                font: gdi.font_ui,
                limit: 128,
            },
        );
        let edit_drop_input = create_dark_edit(
            hwnd,
            hinstance,
            dpi,
            dwm_backdrop_active,
            DarkEditSpec {
                box_dip: drop_input_edit_box_dip(DASHBOARD_W as f32, DASHBOARD_H as f32),
                id: ID_EDIT_DROP_INPUT,
                text: "",
                font: gdi.font_ui,
                limit: 2048,
            },
        );
        let edit_phone_sms = create_dark_edit(
            hwnd,
            hinstance,
            dpi,
            dwm_backdrop_active,
            DarkEditSpec {
                box_dip: phone_sms_edit_box_dip(DASHBOARD_W as f32, DASHBOARD_H as f32),
                id: ID_EDIT_PHONE_SMS,
                text: "",
                font: gdi.font_ui,
                limit: 1024,
            },
        );
        unsafe {
            let _ = ShowWindow(edit_search, SW_HIDE);
            let _ = ShowWindow(edit_activity_search, SW_HIDE);
            let _ = ShowWindow(edit_drop_input, SW_HIDE);
            let _ = ShowWindow(edit_phone_sms, SW_HIDE);
        }

        let system_is_light = read_windows_apps_use_light_theme();
        let initial_drop_store = load_persistent_drop_store(&config.config_dir);

        let fallback_settings_path = user_fallback_settings_path(&config.config_dir);
        let mut initial_settings =
            load_effective_settings(&config.config_dir, fallback_settings_path.as_deref());
        crate::i18n::set_ui_language(initial_settings.ui_language);
        if !config.config_dir.join(SETTINGS_FILENAME).is_file() && config.fps > 0 {
            initial_settings.host_fps = config.fps;
            initial_settings.sanitize();
        }
        // Two-way sync with Task Manager → "App di avvio" (visible `HKCU\...\Run\Velox` entry).
        // Skipped completely in Portable mode so zero registry/task entries are touched.
        if !crate::service::is_portable_mode() {
            let autostart_desired =
                crate::service::reconcile_user_autostart(initial_settings.auto_start_windows);
            if autostart_desired != initial_settings.auto_start_windows {
                let mut synced = initial_settings.clone();
                synced.auto_start_windows = autostart_desired;
                let fallback = user_fallback_settings_path(&config.config_dir);
                match save_settings_with_fallback(
                    &config.config_dir,
                    fallback.as_deref(),
                    &synced,
                    true,
                ) {
                    Ok(_) => initial_settings = synced,
                    Err(err) => {
                        tracing::warn!(error = %err, "sincronizzazione impostazione avvio automatico fallita")
                    }
                }
            }
        }
        let live = LiveDisplayInfo::from_config(&config, &initial_settings);
        let initial_friends = config
            .friends_store
            .read()
            .map(|s| s.entries.clone())
            .unwrap_or_default();
        let initial_combo_items =
            build_unified_combo_entries(&initial_friends, &HashSet::new(), &[], &[]);

        let show_on_start = config.show_on_start;
        let saved_access_key = config.initial_access_key.clone();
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
        let friend_req_progress = Arc::new(Mutex::new(None));
        let friend_req_result = Arc::new(Mutex::new(None));
        let cloud_search_slot = Arc::new(Mutex::new(None));
        let cloud_fresp_in_flight = Arc::new(AtomicBool::new(false));
        let cloud_fresp_result = Arc::new(Mutex::new(None));
        let code_connect_in_flight = Arc::new(AtomicBool::new(false));
        let code_connect_result = Arc::new(Mutex::new(None));
        let initial_friends_stamp = file_mtime_stamp(&config.config_dir.join(FRIENDS_FILENAME));
        let initial_drop_history_stamp =
            file_mtime_stamp(&drop_history_primary_path(&config.config_dir));
        let initial_settings_stamp = file_mtime_stamp(&config.config_dir.join(SETTINGS_FILENAME));
        let initial_fallback_settings_stamp =
            fallback_settings_path.as_deref().and_then(file_mtime_stamp);
        let initial_pending_fr_stamp =
            file_mtime_stamp(&config.config_dir.join(PENDING_FRIEND_REQUESTS_FILENAME));
        let initial_pending_cloud_requests =
            crate::service::load_pending_cloud_friend_requests(&config.config_dir);
        let initial_alerted_cloud_ids: HashSet<String> = initial_pending_cloud_requests
            .iter()
            .map(|r| r.request_id.clone())
            .collect();

        let badge_disconnect_cb: crate::session_badge::BadgeDisconnectCallback = config
            .on_disconnect_client
            .clone()
            .unwrap_or_else(|| Arc::new(|_| {}));
        let session_badge =
            crate::session_badge::HostSessionBadgeWindow::create(badge_disconnect_cb);

        let kvm_status_text = Arc::new(Mutex::new(String::new()));
        let modal_open_atomic = Arc::new(AtomicBool::new(false));
        let initial_non_off_edge = if initial_settings.kvm_edge != KvmEdge::Off {
            initial_settings.kvm_edge
        } else {
            KvmEdge::Right
        };

        let initial_anim = UiAnimState::new(live.host_accepting_connections);
        let initial_theme = resolve_current_theme(&initial_settings, system_is_light);
        unsafe {
            apply_window_dark_mode_attribute(hwnd, initial_theme.is_light);
        }
        let initial_web_device_name = Arc::new(std::sync::RwLock::new(live.device_name.clone()));
        let ctx_box = Box::new(DashboardContext {
            config,
            dpi: Cell::new(dpi),
            dwm_backdrop_active,
            clipboard_listener_registered: Cell::new(clipboard_listener_registered),
            hinstance,
            edit_search,
            edit_activity_search,
            edit_drop_input,
            edit_phone_sms,
            hwnd_slot: Arc::clone(&hwnd_slot),
            connected_client,
            connected_session,
            session_badge: RefCell::new(session_badge),
            kvm_controller: RefCell::new(None),
            kvm_active_key: RefCell::new(None),
            kvm_status_text,
            notchie_controller: RefCell::new(None),
            notchie_action_queue: Arc::new(Mutex::new(Vec::new())),
            last_notchie_snapshot: RefCell::new(None),
            notchie_hotkey_registered: Cell::new(false),
            client_feedback,
            update_ui,
            peer_refresh_state,
            peer_refresh_in_flight,
            friend_req_in_flight,
            friend_req_progress,
            friend_req_result,
            cloud_search_slot,
            cloud_fresp_in_flight,
            cloud_fresp_result,
            code_connect_in_flight,
            code_connect_result,
            cloud_registered_target: Arc::new(Mutex::new(None)),
            card_transfer_updates: Arc::new(Mutex::new(Vec::new())),
            card_transfer_cancels: Arc::new(Mutex::new(HashMap::new())),
            file_picker_in_flight: Arc::new(AtomicBool::new(false)),
            card_picker_result: Arc::new(Mutex::new(None)),
            drop_picker_result: Arc::new(Mutex::new(None)),
            qr_share_picker_result: Arc::new(Mutex::new(None)),
            qr_share_ready_slot: Arc::new(Mutex::new(None)),
            qr_share_start_in_flight: Arc::new(AtomicBool::new(false)),
            qr_share_gen: Arc::new(AtomicU64::new(0)),
            web_portal_ready_slot: Arc::new(Mutex::new(None)),
            web_portal_start_in_flight: Arc::new(AtomicBool::new(false)),
            web_portal_gen: Arc::new(AtomicU64::new(0)),
            web_portal_device_name: initial_web_device_name,
            now_playing_poll_in_flight: Arc::new(AtomicBool::new(false)),
            now_playing_enabled: Arc::new(AtomicBool::new(false)),
            last_published_now_playing: Arc::new(Mutex::new((None, None))),
            gdi: RefCell::new(gdi),
            d2d: RefCell::new(d2d),
            hits: RefCell::new(Vec::new()),
            modal_open: Cell::new(false),
            modal_open_atomic: Arc::clone(&modal_open_atomic),
            state: RefCell::new(DashboardState {
                canvas_w: DASHBOARD_W as f32,
                canvas_h: DASHBOARD_H as f32,
                is_maximized: false,
                system_is_light,
                combo_items: initial_combo_items,
                tailscale_peers: Vec::new(),
                discovered_velox_peers: Vec::new(),
                online_friend_ids: HashSet::new(),
                pending_cloud_requests: initial_pending_cloud_requests,
                alerted_cloud_request_ids: initial_alerted_cloud_ids,
                last_pending_fr_stamp: initial_pending_fr_stamp,
                cloud_search_results: Vec::new(),
                cloud_search_loading: false,
                cloud_search_seq: 0,
                search_query: String::new(),
                search_focused: false,
                suppress_search_change: false,
                last_search_layout: Some((DASHBOARD_W, false)),
                last_search_visible: Some(false),
                activity_filter: ActivityFilter::All,
                activity_query: String::new(),
                activity_search_focused: false,
                suppress_activity_search_change: false,
                last_activity_search_layout: Some((DASHBOARD_W, false)),
                last_activity_search_visible: Some(false),
                activity_scroll_y: 0.0,
                activity_feedback: String::new(),
                activity_feedback_is_err: false,
                file_activity_log: Vec::new(),
                drop_store: initial_drop_store,
                drop_input_text: String::new(),
                drop_input_focused: false,
                suppress_drop_input_change: false,
                last_drop_input_layout: Some((DASHBOARD_W, DASHBOARD_H)),
                last_drop_input_visible: Some(false),
                drop_scroll_y: 0.0,
                drop_feedback: String::new(),
                drop_feedback_is_err: false,
                last_drop_inbox_stamp: None,
                last_drop_history_stamp: initial_drop_history_stamp,
                unread_drop_count: 0,
                qr_code: None,
                qr_error: None,
                last_qr_uri: None,
                phone_link_qr_code: None,
                phone_link_qr_error: None,
                last_phone_link_qr_uri: None,
                qr_feedback: String::new(),
                qr_feedback_is_err: false,
                active_qr_share: None,
                active_web_portal: None,
                web_portal_error: None,
                web_portal_last_clients: 0,
                share_scroll_y: 0.0,
                phone_sub_tab: PhoneSubTab::Photos,
                phone_data_state: None,
                last_phone_data_ipc_stamp: None,
                phone_selected_thread_id: None,
                phone_sms_input_text: String::new(),
                phone_sms_input_focused: false,
                suppress_phone_sms_change: false,
                last_phone_sms_layout: Some((DASHBOARD_W, DASHBOARD_H)),
                last_phone_sms_visible: Some(false),
                phone_photos_scroll_y: 0.0,
                phone_sms_threads_scroll_y: 0.0,
                phone_sms_messages_scroll_y: 0.0,
                phone_contacts_scroll_y: 0.0,
                phone_feedback: String::new(),
                phone_feedback_is_err: false,
                phone_backup_queue: Vec::new(),
                phone_backup_active_id: None,
                phone_req_seq: 0,
                drag_hover_card_index: None,
                pending_approval: None,
                last_decided_approval_id: None,
                selected_quality: 1, // Bilanciato default
                selected_codec: 0,   // H.264 default
                optional_drivers_status: tr(
                    "Virtual Display: Verifica... · ViGEm Gamepad: Verifica...",
                )
                .to_owned(),
                grid_scroll_y: 0.0,
                clipboard_sub_tab: ClipboardSubTab::Clipboard,
                clipboard_history: ClipboardHistory::new(),
                clipboard_scroll_y: 0.0,
                notifications_scroll_y: 0.0,
                clipboard_feedback: String::new(),
                clipboard_feedback_is_err: false,
                last_clipboard_ipc_stamp: None,
                last_self_copied_clip: None,
                had_active_clients_for_clipboard: false,
                bridged_notifications: Vec::new(),
                last_notifications_ipc_stamp: None,
                seen_notification_ids: HashSet::new(),
                dismissed_notification_ids: HashSet::new(),
                last_notification_balloon_at: None,
                phone_state: None,
                last_phone_state_ipc_stamp: None,
                phone_ringing_local: false,
                phone_ringing_since: None,
                last_otp_toast_stamp: None,
                battery_alert_states: HashMap::new(),
                explorer_context_menu_installed: is_explorer_context_menu_installed(),
                rezume_items: Vec::new(),
                last_rezume_ipc_stamp: None,
                had_active_clients_for_aether_inbox: false,
                card_transfers: HashMap::new(),
                ipc_file_push_active: false,
                ipc_file_push_target_key: None,
                ipc_file_push_started_at: None,
                ipc_file_push_cancel_at: None,
                last_now_playing_poll: None,
                now_playing_was_active: false,
                settings_scroll_y: 0.0,
                show_advanced_settings: false,
                hovered: None,
                pressed: None,
                mouse_tracked: false,
                live,
                saved_access_key,
                edited_tag_guard: None,
                edited_name_guard: None,
                edited_accepting_guard: None,
                last_wol_sent: None,
                last_friends_stamp: initial_friends_stamp,
                last_settings_stamp: initial_settings_stamp,
                last_fallback_settings_stamp: initial_fallback_settings_stamp,
                active_view: NavView::Home,
                settings: initial_settings,
                settings_feedback: String::new(),
                settings_feedback_is_err: false,
                window_was_visible_active: show_on_start,
                last_auto_peer_refresh: Instant::now(),
                hidden_timer_ticks: 0,
                last_non_off_kvm_edge: initial_non_off_edge,
                anim: initial_anim,
                anim_timer_active: false,
                last_synced_active_client: None,
                last_synced_feedback: (String::new(), false),
                last_synced_kvm_status: String::new(),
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
        let tooltip = encode_wide_null(&format_tray_tooltip(
            ctx_box.state.borrow().live.host_accepting_connections,
        ));
        let copy_len = tooltip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tooltip[..copy_len]);
        if let Some(last) = nid.szTip.last_mut() {
            *last = 0;
        }

        let _icon_guard = if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
            tracing::info!("Velox Zero-Friction Direct2D dashboard and system tray active");
            Some(NotifyIconGuard(nid))
        } else {
            None
        };

        unsafe {
            let _ = SetTimer(hwnd, TIMER_LIVE_STATUS_ID, LIVE_STATUS_POLL_MS, None);
        }

        // Lightweight background watcher for cross-process in-app connection approval requests.
        // Terminates instantaneously via local manual-reset event when the Dashboard closes.
        // Skipped in non-admin Companion mode because approval IPC objects are SYSTEM+Admins only.
        let approval_watch_stop_flag = Arc::new(AtomicBool::new(false));
        let approval_watch_stop_event = crate::service::create_local_manual_event().map(Arc::new);
        let approval_watch_thread =
            if ctx_box.config.companion_service_mode && !crate::service::is_running_as_admin() {
                None
            } else {
                let stop_flag = Arc::clone(&approval_watch_stop_flag);
                let stop_ev = approval_watch_stop_event.clone();
                let global_shutdown = Arc::clone(&ctx_box.config.shutdown);
                let watch_hwnd_slot = Arc::clone(&ctx_box.hwnd_slot);
                let watch_hwnd_raw = hwnd.0 as isize;
                let watch_config_dir = ctx_box.config.config_dir.clone();
                let watch_modal_open = Arc::clone(&ctx_box.modal_open_atomic);
                std::thread::Builder::new()
                    .name("velox-approval-watch".to_owned())
                    .spawn(move || {
                        let ev_req = crate::service::create_or_open_admin_event(
                            crate::service::EVENT_APPROVAL_REQUEST,
                        );
                        let mut last_notified_id: Option<String> = None;
                        while !stop_flag.load(Ordering::Acquire)
                            && !global_shutdown.load(Ordering::Acquire)
                            && watch_hwnd_slot.load(Ordering::Acquire) == watch_hwnd_raw
                        {
                            let woke_by_event = match (&stop_ev, &ev_req) {
                                (Some(s), Some(r)) => {
                                    match crate::service::wait_two_events(s, r, 500) {
                                        Some(0) => break,
                                        Some(1) => true,
                                        _ => false,
                                    }
                                }
                                (Some(s), None) => {
                                    if crate::service::wait_admin_event(s, 250) {
                                        break;
                                    }
                                    false
                                }
                                (None, Some(r)) => crate::service::wait_admin_event(r, 500),
                                (None, None) => {
                                    std::thread::sleep(Duration::from_millis(250));
                                    false
                                }
                            };

                            if stop_flag.load(Ordering::Acquire)
                                || global_shutdown.load(Ordering::Acquire)
                                || watch_hwnd_slot.load(Ordering::Acquire) != watch_hwnd_raw
                            {
                                break;
                            }

                            if let Some(req) =
                                crate::service::read_pending_approval(&watch_config_dir)
                            {
                                let already_decided =
                                    crate::service::read_pending_decision(&watch_config_dir)
                                        .is_some_and(|d| d.request_id == req.request_id);
                                if !already_decided && !watch_modal_open.load(Ordering::Acquire) {
                                    let is_new = last_notified_id.as_deref()
                                        != Some(req.request_id.as_str());
                                    if is_new || woke_by_event {
                                        last_notified_id = Some(req.request_id);
                                        let _ = post_message_if_alive(
                                            &watch_hwnd_slot,
                                            watch_hwnd_raw,
                                            WM_VELOX_PENDING_APPROVAL,
                                        );
                                    }
                                }
                            } else {
                                last_notified_id = None;
                            }
                        }
                    })
                    .ok()
            };

        if show_on_start {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            spawn_background_peer_refresh(hwnd, &ctx_box, false);
        }
        unsafe {
            sync_pending_approval_from_disk(hwnd, &ctx_box, true);
            let _ = consume_pending_explorer_action(hwnd, &ctx_box);
        }
        sync_kvm_controller(hwnd, &ctx_box);
        unsafe {
            sync_notchie_controller(hwnd, &ctx_box);
        }
        spawn_background_update_check(hwnd, &ctx_box, false, Duration::from_secs(2));

        if !ctx_box.config.shutdown.load(Ordering::SeqCst) {
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 } {
                if msg.message == WM_KEYDOWN && !ctx_box.modal_open.get() {
                    let vk = msg.wParam.0 as u16;
                    let ctrl_down =
                        unsafe { (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0 };
                    let alt_down =
                        unsafe { (GetKeyState(i32::from(VK_MENU.0)) as u16 & 0x8000) != 0 };
                    let (active_view, has_pending_approval, search_focused, has_query) = {
                        let st = ctx_box.state.borrow();
                        (
                            st.active_view,
                            st.pending_approval.is_some(),
                            st.search_focused,
                            !st.search_query.is_empty(),
                        )
                    };
                    if has_pending_approval {
                        if vk == VK_ESCAPE.0 {
                            unsafe {
                                handle_dashboard_hit(hwnd, &ctx_box, DashboardHit::ApprovalDeny);
                            }
                        }
                        continue;
                    }
                    if vk == b'K' as u16 && ctrl_down && !alt_down {
                        // `Ctrl+K` from ANY view (Home / Share / Settings): jump to Home and focus search!
                        if active_view != NavView::Home {
                            unsafe { set_active_view(hwnd, &ctx_box, NavView::Home) };
                        }
                        unsafe {
                            focus_search_edit(hwnd, &ctx_box);
                            let _ = SendMessageW(
                                ctx_box.edit_search,
                                EM_SETSEL,
                                WPARAM(0),
                                LPARAM(-1isize),
                            );
                        }
                        continue;
                    } else if vk == VK_RETURN.0
                        && msg.hwnd == ctx_box.edit_search
                        && active_view == NavView::Home
                        && !ctrl_down
                        && !alt_down
                    {
                        unsafe { execute_search_enter_action(hwnd, &ctx_box) };
                        continue;
                    } else if vk == VK_RETURN.0
                        && msg.hwnd == ctx_box.edit_drop_input
                        && active_view == NavView::Drop
                        && !ctrl_down
                        && !alt_down
                    {
                        unsafe { handle_dashboard_hit(hwnd, &ctx_box, DashboardHit::DropSend) };
                        continue;
                    } else if vk == VK_RETURN.0
                        && msg.hwnd == ctx_box.edit_phone_sms
                        && active_view == NavView::Phone
                        && !ctrl_down
                        && !alt_down
                    {
                        unsafe {
                            handle_dashboard_hit(hwnd, &ctx_box, DashboardHit::PhoneSmsSend)
                        };
                        continue;
                    } else if vk == b'F' as u16
                        && active_view == NavView::Activity
                        && ctrl_down
                        && !alt_down
                    {
                        unsafe { focus_activity_search_edit(hwnd, &ctx_box) };
                        continue;
                    } else if vk == VK_ESCAPE.0 {
                        if active_view != NavView::Home {
                            unsafe { set_active_view(hwnd, &ctx_box, NavView::Home) };
                            continue;
                        } else if has_query {
                            unsafe {
                                handle_dashboard_hit(hwnd, &ctx_box, DashboardHit::ClearSearch);
                            }
                            continue;
                        } else if search_focused {
                            ctx_box.state.borrow_mut().search_focused = false;
                            unsafe {
                                let _ = SetFocus(hwnd);
                                sync_dashboard_edit_visibility(hwnd, &ctx_box);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            continue;
                        }
                    } else if vk == b'F' as u16
                        && active_view == NavView::Home
                        && ctrl_down
                        && !alt_down
                    {
                        unsafe { focus_search_edit(hwnd, &ctx_box) };
                        continue;
                    }
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        // Deterministic teardown of approval watcher, QR share, Velox Web, Notchie & KVM hooks.
        stop_active_qr_share(&ctx_box);
        stop_active_web_portal(&ctx_box);
        if let Some(ctrl) = ctx_box.notchie_controller.borrow_mut().take() {
            ctrl.set_visible(false);
            ctrl.shutdown();
        }
        if ctx_box.notchie_hotkey_registered.replace(false) {
            unsafe {
                let _ = UnregisterHotKey(hwnd, HOTKEY_NOTCHIE_ID);
            }
        }
        approval_watch_stop_flag.store(true, Ordering::Release);
        if let Some(ref ev) = approval_watch_stop_event {
            let _ = crate::service::signal_event_handle(ev);
        }
        if let Some(handle) = approval_watch_thread {
            let _ = handle.join();
        }
        ctx_box.kvm_controller.borrow_mut().take();
        ctx_box.kvm_active_key.borrow_mut().take();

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

    unsafe fn sync_dashboard_edit_visibility(hwnd: HWND, ctx: &DashboardContext) {
        let active_name = current_active_client_name(ctx);
        let phone_connected = {
            let st = ctx.state.borrow();
            has_active_phone_controls(&st, active_name.as_deref())
        };
        let (
            active_view,
            phone_sub_tab,
            phone_has_thread,
            sms_perm_missing,
            has_pending_approval,
            search_focused,
            has_query,
            act_focused,
            has_act_query,
            drop_focused,
            has_drop_text,
            sms_focused,
            has_sms_text,
            canvas_w,
            canvas_h,
            search_layout_changed,
            act_layout_changed,
            drop_layout_changed,
            sms_layout_changed,
        ) = {
            let mut st = ctx.state.borrow_mut();
            let hq = !st.search_query.is_empty();
            let haq = !st.activity_query.is_empty();
            let hdt = !st.drop_input_text.is_empty();
            let hst = !st.phone_sms_input_text.is_empty();
            let has_thread = st
                .phone_data_state
                .as_ref()
                .is_some_and(|pd| !pd.sms_threads.is_empty());
            let sms_perm = st
                .phone_data_state
                .as_ref()
                .is_some_and(|pd| pd.sms_permission_missing);
            let cw = st.canvas_w.max(DASHBOARD_MIN_W as f32);
            let ch = st.canvas_h.max(DASHBOARD_MIN_H as f32);
            let s_key = (cw.round() as i32, hq);
            let s_ch = st.last_search_layout != Some(s_key);
            if s_ch {
                st.last_search_layout = Some(s_key);
            }
            let a_key = (cw.round() as i32, haq);
            let a_ch = st.last_activity_search_layout != Some(a_key);
            if a_ch {
                st.last_activity_search_layout = Some(a_key);
            }
            let d_key = (cw.round() as i32, ch.round() as i32);
            let d_ch = st.last_drop_input_layout != Some(d_key);
            if d_ch {
                st.last_drop_input_layout = Some(d_key);
            }
            let p_ch = st.last_phone_sms_layout != Some(d_key);
            if p_ch {
                st.last_phone_sms_layout = Some(d_key);
            }
            (
                st.active_view,
                st.phone_sub_tab,
                has_thread,
                sms_perm,
                st.pending_approval.is_some(),
                st.search_focused,
                hq,
                st.activity_search_focused,
                haq,
                st.drop_input_focused,
                hdt,
                st.phone_sms_input_focused,
                hst,
                cw,
                ch,
                s_ch,
                a_ch,
                d_ch,
                p_ch,
            )
        };

        let dpi = ctx.dpi.get();
        let s = |dip: i32| scale_px(dip, dpi);
        if search_layout_changed {
            let (x, y, w, h) = search_edit_box_dip(canvas_w, has_query);
            let _ = MoveWindow(
                ctx.edit_search,
                s(x + 6),
                s(y + (h - 22) / 2),
                s(w - 12),
                s(22),
                true,
            );
        }
        if act_layout_changed {
            let (x, y, w, h) = activity_search_edit_box_dip(canvas_w, has_act_query);
            let _ = MoveWindow(
                ctx.edit_activity_search,
                s(x + 4),
                s(y + (h - 22) / 2),
                s(w - 8),
                s(22),
                true,
            );
        }
        if drop_layout_changed {
            let (x, y, w, h) = drop_input_edit_box_dip(canvas_w, canvas_h);
            let _ = MoveWindow(
                ctx.edit_drop_input,
                s(x + 4),
                s(y + (h - 22) / 2),
                s(w - 8),
                s(22),
                true,
            );
        }
        if sms_layout_changed {
            let (x, y, w, h) = phone_sms_edit_box_dip(canvas_w, canvas_h);
            let _ = MoveWindow(
                ctx.edit_phone_sms,
                s(x + 4),
                s(y + (h - 22) / 2),
                s(w - 8),
                s(22),
                true,
            );
        }

        let blocked = has_pending_approval || ctx.modal_open.get();
        let show_search =
            active_view == NavView::Home && !blocked && (search_focused || has_query);
        let show_act =
            active_view == NavView::Activity && !blocked && (act_focused || has_act_query);
        let show_drop =
            active_view == NavView::Drop && !blocked && (drop_focused || has_drop_text);
        let show_sms = active_view == NavView::Phone
            && phone_sub_tab == PhoneSubTab::Messages
            && phone_connected
            && phone_has_thread
            && !sms_perm_missing
            && !blocked
            && (sms_focused || has_sms_text);

        let (s_vis_ch, a_vis_ch, d_vis_ch, p_vis_ch) = {
            let mut st = ctx.state.borrow_mut();
            let sv = st.last_search_visible != Some(show_search);
            if sv {
                st.last_search_visible = Some(show_search);
            }
            let av = st.last_activity_search_visible != Some(show_act);
            if av {
                st.last_activity_search_visible = Some(show_act);
            }
            let dv = st.last_drop_input_visible != Some(show_drop);
            if dv {
                st.last_drop_input_visible = Some(show_drop);
            }
            let pv = st.last_phone_sms_visible != Some(show_sms);
            if pv {
                st.last_phone_sms_visible = Some(show_sms);
            }
            (sv, av, dv, pv)
        };
        if s_vis_ch {
            let _ = ShowWindow(ctx.edit_search, if show_search { SW_SHOW } else { SW_HIDE });
        }
        if a_vis_ch {
            let _ = ShowWindow(
                ctx.edit_activity_search,
                if show_act { SW_SHOW } else { SW_HIDE },
            );
        }
        if d_vis_ch {
            let _ = ShowWindow(
                ctx.edit_drop_input,
                if show_drop { SW_SHOW } else { SW_HIDE },
            );
        }
        if p_vis_ch {
            let _ = ShowWindow(
                ctx.edit_phone_sms,
                if show_sms { SW_SHOW } else { SW_HIDE },
            );
        }

        if (!show_search && search_focused)
            || (!show_act && act_focused)
            || (!show_drop && drop_focused)
            || (!show_sms && sms_focused)
        {
            let mut st = ctx.state.borrow_mut();
            if !show_search {
                st.search_focused = false;
            }
            if !show_act {
                st.activity_search_focused = false;
            }
            if !show_drop {
                st.drop_input_focused = false;
            }
            if !show_sms {
                st.phone_sms_input_focused = false;
            }
            drop(st);
            let _ = SetFocus(hwnd);
        }
    }

    unsafe fn focus_activity_search_edit(hwnd: HWND, ctx: &DashboardContext) {
        ctx.state.borrow_mut().activity_search_focused = true;
        sync_dashboard_edit_visibility(hwnd, ctx);
        let _ = SetFocus(ctx.edit_activity_search);
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn focus_drop_input_edit(hwnd: HWND, ctx: &DashboardContext) {
        ctx.state.borrow_mut().drop_input_focused = true;
        sync_dashboard_edit_visibility(hwnd, ctx);
        let _ = SetFocus(ctx.edit_drop_input);
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn focus_phone_sms_edit(hwnd: HWND, ctx: &DashboardContext) {
        ctx.state.borrow_mut().phone_sms_input_focused = true;
        sync_dashboard_edit_visibility(hwnd, ctx);
        let _ = SetFocus(ctx.edit_phone_sms);
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn is_window_visible_and_active(hwnd: HWND) -> bool {
        IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool()
    }

    unsafe fn stop_ui_anim_timer(hwnd: HWND, ctx: &DashboardContext) {
        let mut st = ctx.state.borrow_mut();
        st.anim.settle_all();
        if st.anim_timer_active {
            st.anim_timer_active = false;
            let _ = KillTimer(hwnd, TIMER_UI_ANIM_ID);
        }
    }

    fn card_hit_index(hit: Option<DashboardHit>) -> Option<usize> {
        match hit {
            Some(DashboardHit::CardConnect(i))
            | Some(DashboardHit::CardDisconnect(i))
            | Some(DashboardHit::CardWake(i))
            | Some(DashboardHit::CardMenu(i))
            | Some(DashboardHit::CardRemove(i))
            | Some(DashboardHit::CancelCardTransfer(i)) => Some(i),
            _ => None,
        }
    }

    unsafe fn ensure_ui_anim_timer(hwnd: HWND, ctx: &DashboardContext) {
        if !is_window_visible_and_active(hwnd) {
            stop_ui_anim_timer(hwnd, ctx);
            return;
        }
        let has_active_client = current_active_client_name(ctx).is_some();
        let mut st = ctx.state.borrow_mut();
        let pulse_visible = has_active_client
            && st.active_view == NavView::Home
            && st.pending_approval.is_none()
            && !ctx.modal_open.get();
        let _ = st.anim.set_pulse_active(pulse_visible, Instant::now());
        if st.anim.is_animating() {
            if !st.anim_timer_active {
                if SetTimer(hwnd, TIMER_UI_ANIM_ID, UI_ANIM_FRAME_MS, None) != 0 {
                    st.anim_timer_active = true;
                } else {
                    st.anim.settle_all();
                }
            }
        } else if st.anim_timer_active {
            st.anim_timer_active = false;
            let _ = KillTimer(hwnd, TIMER_UI_ANIM_ID);
        }
    }

    unsafe fn trigger_refresh_if_window_restored(hwnd: HWND, ctx: &DashboardContext) {
        if !is_window_visible_and_active(hwnd) {
            return;
        }
        let should_refresh = {
            let mut st = ctx.state.borrow_mut();
            if !st.window_was_visible_active {
                st.window_was_visible_active = true;
                st.last_auto_peer_refresh = Instant::now();
                st.hidden_timer_ticks = 0;
                true
            } else {
                false
            }
        };
        if should_refresh {
            sync_live_status_from_sources(ctx);
            sync_dashboard_edit_visibility(hwnd, ctx);
            spawn_background_peer_refresh(hwnd, ctx, false);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn sync_kvm_controller(hwnd: HWND, ctx: &DashboardContext) {
        let (edge, target_id, edge_res_ms, arrival_guard_ms, jump_hotkey_enabled) = {
            let st = ctx.state.borrow();
            (
                st.settings.kvm_edge,
                st.settings.kvm_target_velox_id.clone(),
                st.settings.kvm_edge_resistance_ms,
                st.settings.kvm_arrival_guard_ms,
                st.settings.kvm_jump_hotkey_enabled,
            )
        };

        if edge == KvmEdge::Off {
            ctx.kvm_controller.borrow_mut().take();
            ctx.kvm_active_key.borrow_mut().take();
            if let Ok(mut slot) = ctx.kvm_status_text.lock() {
                slot.clear();
            }
            return;
        }

        let target_friend = ctx.config.friends_store.read().ok().and_then(|store| {
            let id = target_id.as_deref()?;
            store
                .entries
                .iter()
                .find(|e| !is_local_invite_entry(e) && e.velox_id.eq_ignore_ascii_case(id))
                .cloned()
        });

        let Some(friend) = target_friend else {
            ctx.kvm_controller.borrow_mut().take();
            ctx.kvm_active_key.borrow_mut().take();
            if let Ok(mut slot) = ctx.kvm_status_text.lock() {
                *slot = tr("Seleziona un dispositivo salvato per attivare il KVM.").to_owned();
            }
            return;
        };

        let desired_key = (
            edge,
            friend.velox_id.clone(),
            edge_res_ms,
            arrival_guard_ms,
            jump_hotkey_enabled,
        );
        if ctx.kvm_active_key.borrow().as_ref() == Some(&desired_key)
            && ctx.kvm_controller.borrow().is_some()
        {
            return;
        }

        // Stop any previous controller cleanly before installing new edge hooks.
        ctx.kvm_controller.borrow_mut().take();
        ctx.kvm_active_key.borrow_mut().take();

        let status_slot = Arc::clone(&ctx.kvm_status_text);
        let fb_slot = Arc::clone(&ctx.client_feedback);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let cfg = crate::kvm::KvmEdgeConfig {
            edge,
            target_friend: friend,
        };
        let tuning = crate::kvm::KvmTuningConfig {
            edge_resistance_ms: edge_res_ms,
            arrival_guard_ms,
            jump_hotkey_enabled,
        };
        match crate::kvm::EdgeKvmController::start_with_tuning(cfg, tuning, move |msg, is_err| {
            if let Ok(mut s) = status_slot.lock() {
                *s = msg.clone();
            }
            if is_err {
                if let Ok(mut fb) = fb_slot.lock() {
                    fb.message = msg;
                    fb.is_err = true;
                }
            }
            let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_REFRESH_STATUS);
        }) {
            Ok(ctrl) => {
                *ctx.kvm_controller.borrow_mut() = Some(ctrl);
                *ctx.kvm_active_key.borrow_mut() = Some(desired_key);
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to start EdgeKvmController");
                if let Ok(mut s) = ctx.kvm_status_text.lock() {
                    *s = err.clone();
                }
                set_active_view_feedback(ctx, err, true);
            }
        }
    }

    unsafe fn execute_search_enter_action(hwnd: HWND, ctx: &DashboardContext) {
        let query = read_window_text(ctx.edit_search);
        match parse_quick_command(&query) {
            QuickCommandAction::OpenQr => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                handle_dashboard_hit(hwnd, ctx, DashboardHit::OpenQrModal);
            }
            QuickCommandAction::OpenActivity => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                set_active_view(hwnd, ctx, NavView::Activity);
            }
            QuickCommandAction::OpenDrop => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                set_active_view(hwnd, ctx, NavView::Drop);
                focus_drop_input_edit(hwnd, ctx);
            }
            QuickCommandAction::StartQrShareFile => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                set_active_view(hwnd, ctx, NavView::Share);
                handle_dashboard_hit(hwnd, ctx, DashboardHit::QrSharePickFile);
            }
            QuickCommandAction::CycleThemeMode => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                let next_theme = match ctx.state.borrow().settings.ui_theme_mode {
                    UiThemeMode::Dark => UiThemeMode::Light,
                    UiThemeMode::Light => UiThemeMode::System,
                    UiThemeMode::System => UiThemeMode::Dark,
                };
                handle_dashboard_hit(hwnd, ctx, DashboardHit::SettingUiTheme(next_theme));
                let lbl = match next_theme {
                    UiThemeMode::Dark => tr("Tema: Scuro"),
                    UiThemeMode::Light => tr("Tema: Chiaro"),
                    UiThemeMode::System => tr("Tema: Sistema"),
                };
                set_home_feedback(ctx, lbl.to_owned(), false);
                let _ = InvalidateRect(hwnd, None, false);
            }
            QuickCommandAction::ToggleStyleMode => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                let next_style = match ctx.state.borrow().settings.ui_style_mode {
                    UiStyleMode::Glass => UiStyleMode::Simple,
                    UiStyleMode::Simple => UiStyleMode::Glass,
                };
                handle_dashboard_hit(hwnd, ctx, DashboardHit::SettingUiStyle(next_style));
                let lbl = match next_style {
                    UiStyleMode::Glass => tr("Stile: Glass"),
                    UiStyleMode::Simple => tr("Stile: Simple"),
                };
                set_home_feedback(ctx, lbl.to_owned(), false);
                let _ = InvalidateRect(hwnd, None, false);
            }
            QuickCommandAction::ConnectDeviceByPrefix(prefix) => {
                let top_idx = {
                    let st = ctx.state.borrow();
                    let (cards, _) = build_home_cards_and_guests_vm(&st.combo_items, &prefix);
                    select_top_search_card_index(&cards)
                };
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                if let Some(card_idx) = top_idx {
                    handle_dashboard_hit(hwnd, ctx, DashboardHit::CardConnect(card_idx));
                } else {
                    set_home_feedback(
                        ctx,
                        tr("Nessun dispositivo trovato per questa ricerca.").to_owned(),
                        true,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            QuickCommandAction::ToggleAccepting => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ToggleAcceptingConnections);
            }
            QuickCommandAction::OpenSettings => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                set_active_view(hwnd, ctx, NavView::Settings);
            }
            QuickCommandAction::RenameThisPc => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                handle_dashboard_hit(hwnd, ctx, DashboardHit::RenameThisPc);
            }
            QuickCommandAction::CheckOrApplyUpdate => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                handle_dashboard_hit(hwnd, ctx, DashboardHit::CheckOrApplyUpdate);
            }
            QuickCommandAction::ToggleKvm => {
                handle_dashboard_hit(hwnd, ctx, DashboardHit::ClearSearch);
                let (currently_on, preferred_edge, saved_friends) = {
                    let st = ctx.state.borrow();
                    let friends = ctx
                        .config
                        .friends_store
                        .read()
                        .ok()
                        .map(|store| saved_remote_friends_sorted(&store));
                    (
                        st.settings.kvm_edge != KvmEdge::Off,
                        st.last_non_off_kvm_edge,
                        friends,
                    )
                };
                let next_edge = if currently_on {
                    KvmEdge::Off
                } else if preferred_edge != KvmEdge::Off {
                    preferred_edge
                } else {
                    KvmEdge::Right
                };
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.kvm_edge = next_edge;
                    if next_edge != KvmEdge::Off {
                        if let Some(ref friends) = saved_friends {
                            s.kvm_target_velox_id = resolve_valid_kvm_target_id(
                                s.kvm_target_velox_id.as_deref(),
                                friends,
                            );
                        }
                    }
                });
                sync_kvm_controller(hwnd, ctx);
                let msg = if next_edge == KvmEdge::Off {
                    tr("Software KVM disattivato.").to_owned()
                } else {
                    ctx.kvm_status_text
                        .lock()
                        .ok()
                        .filter(|s| !s.is_empty())
                        .map(|s| s.clone())
                        .unwrap_or_else(|| {
                            pick(
                                format!("Software KVM attivo: {}.", next_edge.label_it()),
                                format!("Software KVM active: {}.", tr(next_edge.label_it())),
                            )
                        })
                };
                set_home_feedback(ctx, msg, false);
                let _ = InvalidateRect(hwnd, None, false);
            }
            QuickCommandAction::ConnectTopResult => {
                // 1. Universal Link (`velox://pair`, `velox://qr`, `velox://friend`) or explicit 8-char Access Code.
                if parse_home_search_connect_input(&query).is_some() {
                    handle_dashboard_hit(hwnd, ctx, DashboardHit::ConnectUniversalInput);
                    return;
                }
                if let Some((u, c)) = parse_user_tag(&query) {
                    let canonical = format_user_tag(&u, &c);
                    let (saved_card_idx, is_own_tag) = {
                        let st = ctx.state.borrow();
                        let own = st
                            .live
                            .user_tag
                            .as_deref()
                            .or(st.settings.current_user_tag().as_deref())
                            .is_some_and(|t| t.eq_ignore_ascii_case(&canonical));
                        let matched_idx = st.combo_items.iter().enumerate().find_map(|(i, item)| {
                            match item {
                                ComboEntry::RemoteFriend { entry, .. }
                                    if entry
                                        .user_tag
                                        .as_deref()
                                        .is_some_and(|t| t.eq_ignore_ascii_case(&canonical)) =>
                                {
                                    Some(i)
                                }
                                ComboEntry::DiscoveredPeer(peer)
                                    if peer
                                        .user_tag
                                        .as_deref()
                                        .is_some_and(|t| t.eq_ignore_ascii_case(&canonical)) =>
                                {
                                    Some(i)
                                }
                                _ => None,
                            }
                        });
                        (matched_idx, own)
                    };
                    if let Some(card_idx) = saved_card_idx {
                        handle_dashboard_hit(hwnd, ctx, DashboardHit::CardConnect(card_idx));
                    } else if is_own_tag {
                        set_home_feedback(
                            ctx,
                            tr("Non puoi aggiungere il tuo stesso Tag.").to_owned(),
                            true,
                        );
                        let _ = InvalidateRect(hwnd, None, false);
                    } else {
                        spawn_background_friend_request(hwnd, ctx, canonical);
                    }
                    return;
                }
                let (top_idx, has_cloud_results, cloud_enabled) = {
                    let st = ctx.state.borrow();
                    let (cards, _) = build_home_cards_and_guests_vm(&st.combo_items, &query);
                    (
                        select_top_search_card_index(&cards),
                        !st.cloud_search_results.is_empty(),
                        st.settings.effective_cloud_signaling_url().is_some(),
                    )
                };
                if let Some(card_idx) = top_idx {
                    handle_dashboard_hit(hwnd, ctx, DashboardHit::CardConnect(card_idx));
                } else if has_cloud_results {
                    handle_dashboard_hit(hwnd, ctx, DashboardHit::CloudAddFriend(0));
                } else if cloud_enabled && query.trim().len() >= 3 {
                    let _ = KillTimer(hwnd, TIMER_CLOUD_SEARCH_ID);
                    spawn_background_cloud_search(hwnd, ctx, query.trim().to_owned());
                } else {
                    set_home_feedback(
                        ctx,
                        tr("Nessun dispositivo trovato per questa ricerca.").to_owned(),
                        true,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
        }
    }

    unsafe fn focus_search_edit(hwnd: HWND, ctx: &DashboardContext) {
        ctx.state.borrow_mut().search_focused = true;
        sync_dashboard_edit_visibility(hwnd, ctx);
        let _ = SetFocus(ctx.edit_search);
        let _ = InvalidateRect(hwnd, None, false);
    }

    fn clamp_dashboard_scrolls(ctx: &DashboardContext) {
        let active_client_name = current_active_client_name(ctx);
        let has_active_session = active_client_name.is_some();
        let has_now_playing = has_active_session
            && ctx
                .last_published_now_playing
                .lock()
                .ok()
                .is_some_and(|g| g.0.is_some());
        let mut st = ctx.state.borrow_mut();
        let (cards, guests) = build_home_cards_and_guests_vm(&st.combo_items, &st.search_query);
        let own_tag = st
            .live
            .user_tag
            .clone()
            .or_else(|| st.settings.current_user_tag());
        let has_universal = resolve_universal_connect_cta(&st.search_query).is_some();
        let has_tag_cta = !has_universal
            && resolve_direct_tag_search_cta(&st.search_query, &st.combo_items, own_tag.as_deref())
                .is_some_and(|cand| {
                    !st.cloud_search_results
                        .iter()
                        .any(|p| p.user_tag.eq_ignore_ascii_case(&cand))
                });
        let cloud_count = if has_universal {
            0
        } else {
            st.cloud_search_results.len()
        };
        let cloud_loading = st.cloud_search_loading && !has_universal;
        let has_search_empty_notice = !st.search_query.trim().is_empty()
            && cards.is_empty()
            && !has_universal
            && cloud_count == 0
            && !cloud_loading
            && !has_tag_cta;
        let max_home = compute_home_max_scroll(HomeScrollMetrics {
            canvas_w: st.canvas_w,
            canvas_h: st.canvas_h,
            has_active_session,
            has_phone_controls: has_active_phone_controls(&st, active_client_name.as_deref()),
            has_now_playing,
            has_universal_cta: has_universal,
            pending_friend_count: st.pending_cloud_requests.len(),
            cloud_search_count: cloud_count,
            cloud_search_loading: cloud_loading,
            has_tag_cta,
            card_count: cards.len(),
            has_search_empty_notice,
        });
        st.grid_scroll_y = st.grid_scroll_y.clamp(0.0, max_home);
        let max_set = compute_settings_max_scroll(
            st.show_advanced_settings,
            guests.len(),
            st.canvas_w,
            st.canvas_h,
        );
        st.settings_scroll_y = st.settings_scroll_y.clamp(0.0, max_set);
        let max_clip = compute_clipboard_tab_max_scroll(
            st.clipboard_history.len(),
            st.rezume_items.len(),
            st.canvas_w,
            st.canvas_h,
        );
        st.clipboard_scroll_y = st.clipboard_scroll_y.clamp(0.0, max_clip);
        let max_notif = compute_notifications_max_scroll(
            st.bridged_notifications.len(),
            st.canvas_w,
            st.canvas_h,
        );
        st.notifications_scroll_y = st.notifications_scroll_y.clamp(0.0, max_notif);

        let activity_feed = build_unified_activity_feed(&st);
        let activity_filtered_len = activity_feed
            .filter(st.activity_filter.to_kind(), &st.activity_query)
            .len();
        let max_act = compute_activity_max_scroll(activity_filtered_len, st.canvas_w, st.canvas_h);
        st.activity_scroll_y = st.activity_scroll_y.clamp(0.0, max_act);

        let max_drop = compute_drop_max_scroll(st.drop_store.len(), st.canvas_w, st.canvas_h);
        st.drop_scroll_y = st.drop_scroll_y.clamp(0.0, max_drop);

        let qr_share_active = st
            .active_qr_share
            .as_ref()
            .is_some_and(|h| h.session.is_active());
        let web_portal_active = st.active_web_portal.is_some();
        let max_share = compute_share_max_scroll(
            qr_share_active,
            web_portal_active,
            st.canvas_w,
            st.canvas_h,
        );
        st.share_scroll_y = st.share_scroll_y.clamp(0.0, max_share);

        let (photo_cnt, contact_cnt, thread_cnt, msg_cnt) = if let Some(ref pd) = st.phone_data_state
        {
            let m_cnt = st
                .phone_selected_thread_id
                .as_deref()
                .and_then(|id| pd.sms_threads.iter().find(|t| t.thread_id == id))
                .or_else(|| pd.sms_threads.first())
                .map(|t| t.messages.len())
                .unwrap_or(0);
            (
                pd.photos.len(),
                pd.contacts.len(),
                pd.sms_threads.len(),
                m_cnt,
            )
        } else {
            (0, 0, 0, 0)
        };
        st.phone_photos_scroll_y = st
            .phone_photos_scroll_y
            .clamp(0.0, compute_phone_photos_max_scroll(photo_cnt, st.canvas_w, st.canvas_h));
        st.phone_contacts_scroll_y = st.phone_contacts_scroll_y.clamp(
            0.0,
            compute_phone_contacts_max_scroll(contact_cnt, st.canvas_w, st.canvas_h),
        );
        st.phone_sms_threads_scroll_y = st.phone_sms_threads_scroll_y.clamp(
            0.0,
            compute_phone_sms_threads_max_scroll(thread_cnt, st.canvas_w, st.canvas_h),
        );
        st.phone_sms_messages_scroll_y = st.phone_sms_messages_scroll_y.clamp(
            0.0,
            compute_phone_sms_messages_max_scroll(msg_cnt, st.canvas_w, st.canvas_h),
        );
    }

    /// Recomputes cached `st.qr_code` (Share) and `st.phone_link_qr_code` (Phone Link
    /// `&mode=companion`) **only** when their underlying live URI changes (0% CPU idle).
    unsafe fn refresh_qr_codes_cached(ctx: &DashboardContext, clear_share_feedback: bool) {
        let (base_res, companion_res) = {
            let st = ctx.state.borrow();
            let live = &st.live;
            let own_tag = live
                .user_tag
                .clone()
                .or_else(|| st.settings.current_user_tag());
            let base = build_qr_connect_uri(live, own_tag.as_deref());
            let companion = build_phone_companion_qr_uri(live, own_tag.as_deref());
            (base, companion)
        };
        let mut st = ctx.state.borrow_mut();
        match base_res {
            Ok(uri) => {
                if st.last_qr_uri.as_deref() != Some(uri.as_str()) || st.qr_code.is_none() {
                    match QrCode::encode(uri.as_bytes()) {
                        Ok(qr) => {
                            st.qr_code = Some(qr);
                            st.qr_error = None;
                            st.last_qr_uri = Some(uri);
                        }
                        Err(_) => {
                            st.qr_code = None;
                            st.last_qr_uri = None;
                            st.qr_error = Some(
                                tr("Identità di rete non ancora pronta: riprova tra 2 secondi.")
                                    .to_owned(),
                            );
                        }
                    }
                }
            }
            Err(err_msg) => {
                st.qr_code = None;
                st.last_qr_uri = None;
                st.qr_error = Some(err_msg);
            }
        }
        match companion_res {
            Ok(uri) => {
                if st.last_phone_link_qr_uri.as_deref() != Some(uri.as_str())
                    || st.phone_link_qr_code.is_none()
                {
                    match QrCode::encode(uri.as_bytes()) {
                        Ok(qr) => {
                            st.phone_link_qr_code = Some(qr);
                            st.phone_link_qr_error = None;
                            st.last_phone_link_qr_uri = Some(uri);
                        }
                        Err(_) => {
                            st.phone_link_qr_code = None;
                            st.last_phone_link_qr_uri = None;
                            st.phone_link_qr_error = Some(
                                tr("Identità di rete non ancora pronta: riprova tra 2 secondi.")
                                    .to_owned(),
                            );
                        }
                    }
                }
            }
            Err(err_msg) => {
                st.phone_link_qr_code = None;
                st.last_phone_link_qr_uri = None;
                st.phone_link_qr_error = Some(err_msg);
            }
        }
        if clear_share_feedback {
            st.qr_feedback.clear();
            st.qr_feedback_is_err = false;
        }
    }

    unsafe fn refresh_share_qr_state(ctx: &DashboardContext) {
        sync_live_status_from_sources(ctx);
        refresh_qr_codes_cached(ctx, true);
    }

    unsafe fn set_active_view(hwnd: HWND, ctx: &DashboardContext, view: NavView) {
        if view == NavView::Settings {
            let fallback = user_fallback_settings_path(&ctx.config.config_dir);
            let fresh_settings =
                load_effective_settings(&ctx.config.config_dir, fallback.as_deref());
            let lang_changed = crate::i18n::ui_language() != fresh_settings.ui_language;
            if lang_changed {
                crate::i18n::set_ui_language(fresh_settings.ui_language);
            }
            let drivers_line = probe_optional_drivers_status_line();
            let accepting = {
                let mut st = ctx.state.borrow_mut();
                st.settings = fresh_settings;
                st.optional_drivers_status = drivers_line;
                st.live.host_accepting_connections
            };
            if lang_changed {
                update_tray_tooltip(hwnd, accepting);
            }
        } else if view == NavView::Share {
            refresh_share_qr_state(ctx);
            clamp_dashboard_scrolls(ctx);
        } else if view == NavView::Phone {
            sync_live_status_from_sources(ctx);
            refresh_qr_codes_cached(ctx, false);
            let (active_count, _) = current_active_clients(ctx);
            let _ = sync_phone_data_ipc(ctx, active_count, true);
            let active_name = current_active_client_name(ctx);
            let phone_connected = {
                let st = ctx.state.borrow();
                has_active_phone_controls(&st, active_name.as_deref())
            };
            if phone_connected {
                let initial_req = {
                    let st = ctx.state.borrow();
                    let pd = st.phone_data_state.as_ref();
                    match st.phone_sub_tab {
                        PhoneSubTab::Photos
                            if pd.is_none_or(|d| d.photos.is_empty() && !d.photos_permission_missing) =>
                        {
                            Some(AetherPhoneDataPayload::RequestPhotoList {
                                album: None,
                                offset: 0,
                                limit: 24,
                            })
                        }
                        PhoneSubTab::Messages
                            if pd.is_none_or(|d| {
                                d.sms_threads.is_empty() && !d.sms_permission_missing
                            }) =>
                        {
                            Some(AetherPhoneDataPayload::RequestSmsThreads { limit: 20 })
                        }
                        PhoneSubTab::Contacts
                            if pd.is_none_or(|d| {
                                d.contacts.is_empty() && !d.contacts_permission_missing
                            }) =>
                        {
                            Some(AetherPhoneDataPayload::RequestContacts {
                                query: String::new(),
                                limit: 50,
                            })
                        }
                        _ => None,
                    }
                };
                if let Some(payload) = initial_req {
                    let _ = send_phone_data_req_from_ui(ctx, payload);
                }
            }
            clamp_dashboard_scrolls(ctx);
        } else if view == NavView::Activity {
            let (active_count, _) = current_active_clients(ctx);
            if active_count > 0 {
                let _ = merge_clipboard_history_from_ipc(ctx, true);
                let _ = sync_aether_inboxes_session_lifecycle(ctx, active_count, true, true);
            }
            let _ = sync_drop_inbox_from_ipc(ctx, true);
            clamp_dashboard_scrolls(ctx);
        } else if view == NavView::Drop {
            ctx.state.borrow_mut().unread_drop_count = 0;
            let _ = sync_drop_inbox_from_ipc(ctx, true);
            clamp_dashboard_scrolls(ctx);
        } else if view == NavView::Clipboard {
            let (active_count, _) = current_active_clients(ctx);
            if active_count > 0 {
                let _ = merge_clipboard_history_from_ipc(ctx, true);
                let _ = sync_aether_inboxes_session_lifecycle(ctx, active_count, true, true);
            }
            if ctx.state.borrow().clipboard_history.is_empty() {
                if let Some(text) = read_local_clipboard_text_safe() {
                    if !is_sensitive_velox_clipboard_text(&text) {
                        let mut st = ctx.state.borrow_mut();
                        let dev = st.live.device_name.clone();
                        let _ = st.clipboard_history.push_text_with_source(
                            &text,
                            false,
                            now_unix_secs_u64(),
                            Some(&dev),
                        );
                    }
                }
            }
            clamp_dashboard_scrolls(ctx);
        }
        {
            let mut st = ctx.state.borrow_mut();
            let view_changed = st.active_view != view;
            st.active_view = view;
            st.hovered = None;
            st.pressed = None;
            if view_changed {
                st.anim.trigger_modal_enter(Instant::now());
            }
        }
        ensure_ui_anim_timer(hwnd, ctx);
        sync_dashboard_edit_visibility(hwnd, ctx);
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn paint_dashboard(hwnd: HWND, ctx: &DashboardContext) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);
        let client_w_px = client_rect.right - client_rect.left;
        let client_h_px = client_rect.bottom - client_rect.top;
        if client_w_px <= 0 || client_h_px <= 0 {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let dpi = ctx.dpi.get().max(96);
        let dip_scale = 96.0 / (dpi as f32);
        let canvas_w = ((client_w_px as f32) * dip_scale).max(DASHBOARD_MIN_W as f32);
        let canvas_h = ((client_h_px as f32) * dip_scale).max(DASHBOARD_MIN_H as f32);
        let is_maximized = IsZoomed(hwnd).as_bool();
        if let Ok(mut st) = ctx.state.try_borrow_mut() {
            st.canvas_w = canvas_w;
            st.canvas_h = canvas_h;
            st.is_maximized = is_maximized;
        }

        let (home_fb, home_fb_err) = ctx
            .client_feedback
            .lock()
            .map(|g| (g.message.clone(), g.is_err))
            .unwrap_or_else(|_| (String::new(), false));
        let active_client_name = current_active_client_name(ctx);
        let (_, active_client_names) = current_active_clients(ctx);

        let (
            header_update_label,
            header_update_clickable,
            settings_update_subtitle,
            settings_update_btn_label,
            settings_update_btn_primary,
            settings_update_btn_disabled,
        ) = ctx
            .update_ui
            .lock()
            .ok()
            .map(|u| {
                let (hdr_lbl, hdr_click) = format_header_update_pill(
                    u.busy,
                    u.available_update.as_ref().map(|a| a.version.as_str()),
                );
                let (set_sub, set_btn, set_pri, set_dis) =
                    format_settings_update_row(u.busy, u.available_update.as_ref());
                (hdr_lbl, hdr_click, set_sub, set_btn, set_pri, set_dis)
            })
            .unwrap_or_else(|| {
                (
                    None,
                    false,
                    pick(
                        format!("Versione installata: Velox v{APP_VERSION}"),
                        format!("Installed version: Velox v{APP_VERSION}"),
                    ),
                    tr("Controlla aggiornamenti").to_owned(),
                    false,
                    false,
                )
            });

        let has_gh_token = crate::updater::has_github_token(&ctx.config.config_dir);

        let vm = {
            let st = ctx.state.borrow();
            let live = &st.live;

            let admin_uac_active = if ctx.config.companion_service_mode {
                live.service_online
            } else {
                live.running_as_system
            };
            let admin_uac_action_label = if ctx.config.companion_service_mode && !live.service_online
            {
                tr("Riavvia Servizio").to_owned()
            } else if ctx.config.elevated {
                tr("Attiva Servizio UAC").to_owned()
            } else {
                tr("Attiva Admin + UAC").to_owned()
            };

            let (mut cards, guest_invites) =
                build_home_cards_and_guests_vm(&st.combo_items, &st.search_query);
            apply_active_client_telemetry_to_cards(
                &mut cards,
                active_client_name.as_deref(),
                live.active_client_rtt_ms,
                live.active_client_battery_pct,
                live.active_client_charging,
                live.active_client_network_kind.as_deref(),
            );
            if let Some(ref ps) = st.phone_state {
                let ps_name = ps.device_name.trim();
                if !ps_name.is_empty()
                    && active_client_name
                        .as_deref()
                        .is_none_or(|a| !peer_name_matches_active(a, ps_name))
                {
                    apply_active_client_telemetry_to_cards(
                        &mut cards,
                        Some(ps_name),
                        live.active_client_rtt_ms,
                        ps.battery_pct,
                        ps.charging,
                        ps.network_label.as_deref(),
                    );
                }
            }
            if !st.card_transfers.is_empty() {
                for card in &mut cards {
                    let by_combo = st
                        .combo_items
                        .get(card.index)
                        .map(card_transfer_key_for_combo)
                        .and_then(|k| st.card_transfers.get(&k));
                    let tx = by_combo.or_else(|| {
                        st.card_transfers.get(&card_transfer_key_for_name(&card.title))
                    });
                    if let Some(state) = tx {
                        card.transfer = Some(state.vm.clone());
                    }
                }
            }

            let user_tag_display = live
                .user_tag
                .clone()
                .or_else(|| st.settings.current_user_tag())
                .unwrap_or_else(|| live.velox_id.clone());
            let signaling_display = live
                .signaling_server
                .clone()
                .unwrap_or_else(|| tr("Non configurato (opzionale)").to_owned());

            let saved_remote = ctx
                .config
                .friends_store
                .read()
                .map(|s| saved_remote_friends_sorted(&s))
                .unwrap_or_default();
            let kvm_target_label = st
                .settings
                .kvm_target_velox_id
                .as_deref()
                .and_then(|id| {
                    saved_remote
                        .iter()
                        .find(|f| f.velox_id.eq_ignore_ascii_case(id))
                        .map(|f| f.name.clone())
                })
                .unwrap_or_else(|| {
                    if saved_remote.is_empty() {
                        tr("Nessun PC salvato").to_owned()
                    } else {
                        tr("Seleziona PC...").to_owned()
                    }
                });
            let kvm_live_status = ctx
                .kvm_status_text
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let kvm_status_subtitle = if !kvm_live_status.is_empty() {
                kvm_live_status
            } else if saved_remote.is_empty() {
                tr("Salva prima un dispositivo per usare il mouse condiviso").to_owned()
            } else {
                tr("Clicca per ciclare tra i dispositivi salvati").to_owned()
            };

            let own_tag_opt = live
                .user_tag
                .clone()
                .or_else(|| st.settings.current_user_tag());
            let universal_connect_cta = resolve_universal_connect_cta(&st.search_query);
            let has_universal_cta = universal_connect_cta.is_some();
            let cloud_search_results: Vec<CloudSearchResultVm> = if has_universal_cta {
                Vec::new()
            } else {
                st.cloud_search_results
                    .iter()
                    .enumerate()
                    .map(|(i, p)| CloudSearchResultVm {
                        index: i,
                        display_name: p.display_name.clone(),
                        user_tag: p.user_tag.clone(),
                        icon: if p.os.eq_ignore_ascii_case("android") {
                            DeviceIconKind::AndroidPhone
                        } else {
                            DeviceIconKind::WindowsPc
                        },
                        online: p.online,
                    })
                    .collect()
            };
            let search_tag_cta = if universal_connect_cta.is_some() {
                None
            } else {
                resolve_direct_tag_search_cta(
                    &st.search_query,
                    &st.combo_items,
                    own_tag_opt.as_deref(),
                )
                .filter(|cand| {
                    !st.cloud_search_results
                        .iter()
                        .any(|p| p.user_tag.eq_ignore_ascii_case(cand))
                })
            };
            let pending_cloud_friends: Vec<PendingCloudFriendVm> = st
                .pending_cloud_requests
                .iter()
                .enumerate()
                .map(|(i, r)| PendingCloudFriendVm {
                    index: i,
                    from_name: r.from_name.clone(),
                    from_tag: r.from_tag.clone(),
                    security_code: r.security_code.clone(),
                })
                .collect();
            let now_unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let pending_approval = st.pending_approval.as_ref().map(|req| PendingApprovalVm {
                request_id: req.request_id.clone(),
                is_friend_request: req.is_friend_request,
                from_name: req.from_name.clone(),
                from_tag: req.from_tag.clone(),
                security_code: req.security_code.clone(),
                location: req.location.clone(),
                already_known: req.already_known,
                seconds_left: req.expires_unix.saturating_sub(now_unix).min(999) as u32,
            });
            let qr_access_code = normalize_access_code(&live.pairing_code)
                .unwrap_or_else(|| live.pairing_code.clone());

            let clipboard_entries: Vec<ClipboardEntryVm> = st
                .clipboard_history
                .entries()
                .iter()
                .map(|entry| {
                    let source_label = if entry.from_remote {
                        entry
                            .source_device
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| tr("Dispositivo remoto").to_owned())
                    } else {
                        tr("Questo PC").to_owned()
                    };
                    ClipboardEntryVm {
                        id: entry.id,
                        preview: entry.preview.clone(),
                        source_label,
                        from_remote: entry.from_remote,
                        time_label: format_relative_clipboard_time(entry.timestamp_unix, now_unix),
                        is_safe_url: validate_safe_http_url(&entry.text).is_ok(),
                    }
                })
                .collect();

            let rezume_items: Vec<RezumeItemVm> = st
                .rezume_items
                .iter()
                .enumerate()
                .map(|(idx, item)| {
                    let source_clean = sanitize_single_line_ui_text(&item.source_device, 32);
                    let source_label = if source_clean.is_empty() {
                        tr("Dispositivo remoto").to_owned()
                    } else {
                        source_clean
                    };
                    let title_clean = sanitize_single_line_ui_text(&item.title, 64);
                    let payload_clean = sanitize_single_line_ui_text(&item.payload, 96);
                    let (title, payload_preview) = if title_clean.is_empty() {
                        (payload_clean, String::new())
                    } else if title_clean == payload_clean {
                        (title_clean, String::new())
                    } else {
                        (title_clean, payload_clean)
                    };
                    let time_label = item
                        .position_secs
                        .map(|secs| format!("{:02}:{:02}", secs / 60, secs % 60))
                        .unwrap_or_default();
                    let is_safe_url = matches!(
                        item.kind,
                        AetherRezumeKind::Url | AetherRezumeKind::MediaTimestamp
                    ) && validate_safe_http_url(&item.payload).is_ok();
                    RezumeItemVm {
                        index: idx,
                        handoff_id: item.handoff_id.clone(),
                        title,
                        payload_preview,
                        source_label,
                        time_label,
                        is_safe_url,
                    }
                })
                .collect();

            let bridged_notifications: Vec<BridgedNotificationVm> = st
                .bridged_notifications
                .iter()
                .enumerate()
                .map(|(idx, notif)| {
                    let app_clean = sanitize_single_line_ui_text(&notif.app_name, 28);
                    let app_name = if app_clean.is_empty() {
                        tr("App").to_owned()
                    } else {
                        app_clean
                    };
                    let source_device = sanitize_single_line_ui_text(&notif.source_device, 28);
                    let title_clean = sanitize_single_line_ui_text(&notif.title, 72);
                    let body_clean = sanitize_single_line_ui_text(&notif.body, 180);
                    let title = if title_clean.is_empty() {
                        app_name.clone()
                    } else {
                        title_clean
                    };
                    let ts_secs = notif.timestamp_ms / 1000;
                    BridgedNotificationVm {
                        index: idx,
                        notification_id: notif.notification_id.clone(),
                        app_name: app_name.clone(),
                        source_device,
                        title,
                        body: body_clean,
                        time_label: format_relative_clipboard_time(ts_secs, now_unix),
                        is_app_muted: st.settings.is_notification_app_muted(&app_name),
                    }
                })
                .collect();

            let now_playing: Option<NowPlayingVm> = if active_client_name.is_some() {
                ctx.last_published_now_playing
                    .lock()
                    .ok()
                    .and_then(|g| g.0.clone())
                    .map(|np| NowPlayingVm {
                        title: if np.title.trim().is_empty() {
                            tr("In riproduzione").to_owned()
                        } else {
                            sanitize_single_line_ui_text(&np.title, 72)
                        },
                        artist: sanitize_single_line_ui_text(&np.artist, 48),
                        is_playing: np.is_playing,
                    })
            } else {
                None
            };

            let active_device_icon = active_client_name
                .as_deref()
                .and_then(|active| {
                    cards
                        .iter()
                        .find(|c| peer_name_matches_active(active, &c.title))
                        .map(|c| c.icon)
                })
                .unwrap_or(DeviceIconKind::AndroidPhone);

            let phone_quick_state: Option<PhoneQuickStateVm> =
                if has_active_phone_controls(&st, active_client_name.as_deref()) {
                if let Some(ref ps) = st.phone_state {
                    let storage_label = ps
                        .storage_used_gb
                        .zip(ps.storage_total_gb)
                        .filter(|(_, tot)| *tot > 0)
                        .map(|(used, tot)| format!("{used}/{tot} GB"));
                    Some(PhoneQuickStateVm {
                        ringing: st.phone_ringing_local,
                        dnd_enabled: ps.dnd_enabled,
                        torch_on: ps.torch_on,
                        ringer_mode: ps.ringer_mode,
                        storage_label,
                        call_active: ps.call_state != AetherCallState::Idle,
                    })
                } else {
                    Some(PhoneQuickStateVm {
                        ringing: st.phone_ringing_local,
                        dnd_enabled: false,
                        torch_on: false,
                        ringer_mode: AetherRingerMode::Normal,
                        storage_label: None,
                        call_active: false,
                    })
                }
            } else {
                None
            };

            let theme = resolve_current_theme(&st.settings, st.system_is_light);

            let activity_feed = build_unified_activity_feed(&st);
            let activity_items: Vec<ActivityItemVm> = activity_feed
                .filter(st.activity_filter.to_kind(), &st.activity_query)
                .into_iter()
                .enumerate()
                .map(|(idx, item)| ActivityItemVm {
                    index: idx,
                    kind: item.kind,
                    title: item.title.clone(),
                    subtitle: item.subtitle.clone(),
                    source_device: item.source_device.clone(),
                    time_label: format_relative_clipboard_time(item.timestamp_unix, now_unix),
                    has_copy: item.copy_payload.is_some(),
                })
                .collect();

            let drop_entries: Vec<DropMessageVm> = st
                .drop_store
                .entries_newest_first()
                .iter()
                .enumerate()
                .map(|(idx, entry)| DropMessageVm {
                    index: idx,
                    sender_device: entry.sender_device.clone(),
                    target_label: entry.target_device.clone(),
                    kind: entry.kind,
                    text: entry.text.clone(),
                    file_name: entry.file_name.clone(),
                    file_size_label: entry.file_size.map(format_human_bytes_short),
                    time_label: format_relative_clipboard_time(entry.timestamp_unix, now_unix),
                    from_self: entry.from_self,
                    is_safe_url: entry.kind == AetherDropKind::Link
                        && validate_safe_http_url(&entry.text).is_ok(),
                })
                .collect();

            let qr_share = if let Some(ref handle) = st.active_qr_share {
                if handle.session.is_active() {
                    let rem_secs = handle.session.remaining_secs();
                    let rem_mins = rem_secs.div_ceil(60).max(1);
                    let dl_count = handle.session.download_count();
                    let status_label = pick(
                        format!(
                            "Scade tra {rem_mins}m · {dl_count}/{} download",
                            handle.session.max_downloads
                        ),
                        format!(
                            "Expires in {rem_mins}m · {dl_count}/{} downloads",
                            handle.session.max_downloads
                        ),
                    );
                    QrShareSessionVm {
                        active: true,
                        title: handle.title.clone(),
                        url: handle.session.url.clone(),
                        qr_code: Some(handle.session.qr_code.clone()),
                        status_label,
                        is_file: handle.is_file,
                    }
                } else {
                    QrShareSessionVm::default()
                }
            } else {
                QrShareSessionVm::default()
            };

            let web_portal = if let Some(ref wp) = st.active_web_portal {
                WebPortalSessionVm {
                    active: true,
                    starting: false,
                    base_url: wp.base_url(),
                    pair_code_display: format_web_portal_code(wp.pair_code()),
                    qr_code: Some(wp.qr_code().clone()),
                    connected_clients: wp.connected_clients(),
                    status_label: tr(
                        "Inquadra il QR o apri l'indirizzo dal browser su iPhone, Mac o Linux.",
                    )
                    .to_owned(),
                    error: None,
                }
            } else {
                WebPortalSessionVm {
                    active: false,
                    starting: ctx.web_portal_start_in_flight.load(Ordering::Acquire),
                    error: st.web_portal_error.clone(),
                    ..WebPortalSessionVm::default()
                }
            };

            let thumbs_dir = ctx.config.config_dir.join(PHONE_THUMBS_DIRNAME);
            let now_secs_vm = now_unix_secs_u64();
            let phone_connected = has_active_phone_controls(&st, active_client_name.as_deref());
            let phone_device_name = if phone_connected {
                resolve_connected_phone_device_name(
                    st.phone_data_state.as_ref(),
                    st.phone_state.as_ref(),
                    active_client_name.as_deref(),
                )
            } else {
                tr("Telefono").to_owned()
            };
            let paired_phone_name = find_paired_phone_name(&st.combo_items);
            let link_access_code = if is_valid_live_pairing_code(&live.pairing_code) {
                qr_access_code.clone()
            } else {
                String::new()
            };
            let phone = if let Some(ref pd) = st.phone_data_state {
                let photos = pd
                    .photos
                    .iter()
                    .map(|item| {
                        let size_label = if item.size_bytes >= 1024 * 1024 {
                            format!("{:.1} MB", (item.size_bytes as f64) / (1024.0 * 1024.0))
                        } else if item.size_bytes >= 1024 {
                            format!("{} KB", item.size_bytes / 1024)
                        } else {
                            format!("{} B", item.size_bytes)
                        };
                        let thumb_path = item.thumb_file.as_deref().map(|f| thumbs_dir.join(f));
                        let saved = pd.saved_photo_ids.iter().any(|id| id == &item.photo_id);
                        PhonePhotoTileVm {
                            photo_id: item.photo_id.clone(),
                            file_name: item.file_name.clone(),
                            album: item.album.clone(),
                            size_label,
                            thumb_path,
                            saved,
                        }
                    })
                    .collect();
                let sms_threads = pd
                    .sms_threads
                    .iter()
                    .map(|th| {
                        let display_name = th
                            .contact_name
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| th.address.clone());
                        let messages = th
                            .messages
                            .iter()
                            .map(|m| PhoneSmsMessageVm {
                                id: m.id.clone(),
                                body: m.body.clone(),
                                incoming: m.incoming,
                                time_label: format_relative_clipboard_time(
                                    m.timestamp_unix,
                                    now_secs_vm,
                                ),
                            })
                            .collect();
                        PhoneSmsThreadVm {
                            thread_id: th.thread_id.clone(),
                            address: th.address.clone(),
                            display_name,
                            snippet: th.snippet.clone(),
                            unread_count: th.unread_count,
                            time_label: format_relative_clipboard_time(
                                th.timestamp_unix,
                                now_secs_vm,
                            ),
                            messages,
                        }
                    })
                    .collect();
                let contacts = pd
                    .contacts
                    .iter()
                    .map(|ct| PhoneContactVm {
                        contact_id: ct.contact_id.clone(),
                        display_name: if ct.display_name.trim().is_empty() {
                            ct.phone_number.clone()
                        } else {
                            ct.display_name.clone()
                        },
                        phone_number: ct.phone_number.clone(),
                    })
                    .collect();
                PhoneStageVm {
                    connected: phone_connected,
                    device_name: phone_device_name,
                    sub_tab: st.phone_sub_tab,
                    link_qr_code: st.phone_link_qr_code.clone(),
                    link_qr_error: st.phone_link_qr_error.clone(),
                    link_access_code,
                    paired_phone_name,
                    photos,
                    photos_total_count: pd.photos_total_count,
                    photos_permission_missing: pd.photos_permission_missing,
                    backup_in_progress: st.phone_backup_active_id.is_some()
                        || !st.phone_backup_queue.is_empty(),
                    sms_threads,
                    sms_permission_missing: pd.sms_permission_missing,
                    selected_thread_id: st.phone_selected_thread_id.clone(),
                    sms_composer_text: st.phone_sms_input_text.clone(),
                    sms_composer_focused: st.phone_sms_input_focused,
                    contacts,
                    contacts_permission_missing: pd.contacts_permission_missing,
                    photos_scroll_y: st.phone_photos_scroll_y,
                    sms_threads_scroll_y: st.phone_sms_threads_scroll_y,
                    sms_messages_scroll_y: st.phone_sms_messages_scroll_y,
                    contacts_scroll_y: st.phone_contacts_scroll_y,
                    feedback: st.phone_feedback.clone(),
                    feedback_is_err: st.phone_feedback_is_err,
                }
            } else {
                PhoneStageVm {
                    connected: phone_connected,
                    device_name: phone_device_name,
                    sub_tab: st.phone_sub_tab,
                    link_qr_code: st.phone_link_qr_code.clone(),
                    link_qr_error: st.phone_link_qr_error.clone(),
                    link_access_code,
                    paired_phone_name,
                    sms_composer_text: st.phone_sms_input_text.clone(),
                    sms_composer_focused: st.phone_sms_input_focused,
                    feedback: st.phone_feedback.clone(),
                    feedback_is_err: st.phone_feedback_is_err,
                    ..PhoneStageVm::default()
                }
            };

            DashboardRenderVm {
                canvas_w,
                canvas_h,
                is_maximized,
                theme,
                active_view: st.active_view,
                portable_mode: is_portable_mode(),
                version_tag: APP_VERSION_TAG.to_owned(),
                device_name: live.device_name.clone(),
                accepting_connections: live.host_accepting_connections,
                active_client_name,
                active_client_names,
                active_session_rtt_ms: live.active_client_rtt_ms.map(u32::from),
                active_device_battery_pct: st
                    .phone_state
                    .as_ref()
                    .and_then(|p| p.battery_pct)
                    .or(live.active_client_battery_pct),
                active_device_charging: st
                    .phone_state
                    .as_ref()
                    .map(|p| p.charging)
                    .unwrap_or(live.active_client_charging),
                active_device_network_badge: st
                    .phone_state
                    .as_ref()
                    .and_then(|p| p.network_label.clone())
                    .or_else(|| live.active_client_network_kind.clone()),
                active_device_icon,
                phone_quick_state,
                now_playing,
                drag_hover_card_index: st.drag_hover_card_index,
                unread_drop_count: st.unread_drop_count,
                search_query: st.search_query.clone(),
                search_focused: st.search_focused,
                universal_connect_cta,
                search_tag_cta,
                pending_cloud_friends,
                cloud_search_results,
                cloud_search_loading: st.cloud_search_loading && !has_universal_cta,
                qr_code: st.qr_code.clone(),
                qr_error: st.qr_error.clone(),
                qr_access_code,
                qr_feedback: st.qr_feedback.clone(),
                qr_feedback_is_err: st.qr_feedback_is_err,
                qr_share,
                web_portal,
                phone,
                share_scroll_y: st.share_scroll_y,
                pending_approval,
                header_update_label,
                header_update_clickable,
                settings_update_subtitle,
                settings_update_btn_label,
                settings_update_btn_primary,
                settings_update_btn_disabled,
                admin_uac_active,
                admin_uac_action_label,
                cards,
                guest_invites,
                grid_scroll_y: st.grid_scroll_y,
                home_feedback: home_fb,
                home_feedback_is_err: home_fb_err,
                activity_filter: st.activity_filter,
                activity_query: st.activity_query.clone(),
                activity_search_focused: st.activity_search_focused,
                activity_items,
                activity_scroll_y: st.activity_scroll_y,
                activity_feedback: st.activity_feedback.clone(),
                activity_feedback_is_err: st.activity_feedback_is_err,
                clipboard_sub_tab: st.clipboard_sub_tab,
                clipboard_entries,
                rezume_items,
                bridged_notifications,
                clipboard_scroll_y: st.clipboard_scroll_y,
                notifications_scroll_y: st.notifications_scroll_y,
                clipboard_feedback: st.clipboard_feedback.clone(),
                clipboard_feedback_is_err: st.clipboard_feedback_is_err,
                drop_entries,
                drop_input_text: st.drop_input_text.clone(),
                drop_input_focused: st.drop_input_focused,
                drop_scroll_y: st.drop_scroll_y,
                drop_feedback: st.drop_feedback.clone(),
                drop_feedback_is_err: st.drop_feedback_is_err,
                show_advanced_settings: st.show_advanced_settings,
                settings_scroll_y: st.settings_scroll_y,
                selected_quality: st.selected_quality,
                selected_codec: st.selected_codec,
                settings: st.settings.clone(),
                explorer_context_menu_installed: st.explorer_context_menu_installed,
                settings_feedback: st.settings_feedback.clone(),
                settings_feedback_is_err: st.settings_feedback_is_err,
                user_tag_display,
                has_personal_key: st.saved_access_key.as_deref().is_some_and(|k| !k.is_empty()),
                signaling_display,
                has_github_token: has_gh_token,
                kvm_target_label,
                kvm_status_subtitle,
                relay_display: st
                    .settings
                    .relay_server
                    .clone()
                    .unwrap_or_else(|| {
                        tr("Non configurato (opzionale · copia host:porta)").to_owned()
                    }),
                has_relay_server: st.settings.relay_server.is_some(),
                optional_drivers_status: st.optional_drivers_status.clone(),
                hovered: st.hovered,
                pressed: st.pressed,
                anim: st.anim.snapshot(),
            }
        };

        let maybe_hits = if let Ok(mut d2d_opt) = ctx.d2d.try_borrow_mut() {
            if let Some(ref mut d2d) = *d2d_opt {
                d2d.paint_dashboard(hdc, client_rect, &vm)
            } else {
                let exit_rc = DipRect::new((canvas_w - 120.0) * 0.5, canvas_h - 66.0, 120.0, 34.0);
                if let Ok(gdi) = ctx.gdi.try_borrow() {
                    paint_gdi_fallback(
                        hdc,
                        client_rect,
                        &gdi,
                        tr("Velox: Direct2D non disponibile"),
                        tr("[ Esci ]"),
                        exit_rc,
                        dpi,
                    );
                }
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

    unsafe fn apply_and_save_setting<F>(
        hwnd: HWND,
        ctx: &DashboardContext,
        is_host_change: bool,
        mutate: F,
    ) -> bool
    where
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
        let ok = match save_res {
            Ok(msg) => {
                let mut st = ctx.state.borrow_mut();
                st.settings = candidate;
                st.last_settings_stamp =
                    file_mtime_stamp(&ctx.config.config_dir.join(SETTINGS_FILENAME));
                st.last_fallback_settings_stamp =
                    fallback.as_deref().and_then(file_mtime_stamp);
                st.settings_feedback = msg;
                st.settings_feedback_is_err = false;
                true
            }
            Err(msg) => {
                let mut st = ctx.state.borrow_mut();
                st.settings_feedback = msg;
                st.settings_feedback_is_err = true;
                false
            }
        };
        let _ = InvalidateRect(hwnd, None, false);
        ok
    }

    fn is_ipv4_tailscale_cgnat(raw: &str) -> bool {
        raw.trim().parse::<std::net::Ipv4Addr>().is_ok_and(|v4| {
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
                va.is_private()
                    && vb.is_private()
                    && oa[0] == ob[0]
                    && oa[1] == ob[1]
                    && oa[2] == ob[2]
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

    fn resolve_own_user_tag_or_fallback(live: &LiveDisplayInfo, settings: &VeloxSettings) -> String {
        live.user_tag
            .clone()
            .or_else(|| settings.current_user_tag())
            .unwrap_or_else(|| {
                let u = crate::default_windows_username();
                let code = generate_unique_discriminator(&live.cert_sha256, &u, &[], &[]);
                format_user_tag(&u, &code)
            })
    }

    /// 1-Tap Pair-on-Connect for newly discovered LAN/mDNS/Tailscale devices:
    /// sends an encrypted TLS 1.3 `FriendRequest`, saves the device automatically on acceptance,
    /// and immediately launches the viewer with zero additional clicks!
    unsafe fn spawn_background_pair_and_connect(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_name: String,
        target_ip: String,
        target_lan_ip: Option<String>,
        target_mac: Option<String>,
        target_port: u16,
    ) {
        if ctx
            .friend_req_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            set_home_feedback(
                ctx,
                tr("Una richiesta di connessione è già in corso...").to_owned(),
                false,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }

        sync_live_status_from_sources(ctx);
        let (live, own_tag, my_device_name) = {
            let st = ctx.state.borrow();
            let own_tag = resolve_own_user_tag_or_fallback(&st.live, &st.settings);
            let my_name = st.settings.effective_device_name(&ctx.config.host_name);
            (st.live.clone(), own_tag, my_name)
        };

        if live.cert_sha256.trim().is_empty() || live.velox_id.trim().is_empty() {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_home_feedback(
                ctx,
                tr("Velox si sta avviando, riprova tra 2 secondi.").to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }
        let Ok(proposed_secret) = generate_friend_secret() else {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_home_feedback(
                ctx,
                tr("Errore generazione credenziali sicure.").to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        };

        let sec_code = derive_security_check_code(&live.cert_sha256);
        set_home_feedback(
            ctx,
            pick(
                format!("In attesa che {target_name} accetti... (codice {sec_code})"),
                format!("Waiting for {target_name} to accept... (code {sec_code})"),
            ),
            false,
        );
        let _ = InvalidateRect(hwnd, None, false);

        let config_dir = ctx.config.config_dir.clone();
        let friends_store = Arc::clone(&ctx.config.friends_store);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let in_flight = Arc::clone(&ctx.friend_req_in_flight);
        let result_slot = Arc::clone(&ctx.friend_req_result);

        let spawn_res = std::thread::Builder::new()
            .name("velox-pair-connect".to_owned())
            .spawn(move || {
                let _reset = AtomicBoolResetGuard(in_flight);
                let outgoing_req = OutgoingFriendRequest {
                    from_tag: own_tag,
                    from_velox_id: live.velox_id.clone(),
                    from_name: my_device_name,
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
                                message: pick(
                                    format!("Errore rete: {err}"),
                                    format!("Network error: {err}"),
                                ),
                                is_err: true,
                                added_velox_id: None,
                                auto_connect: false,
                            });
                        }
                        let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_FRIEND_REQ_DONE);
                        return;
                    }
                };

                let port = if target_port == 0 {
                    velox_core::DEFAULT_PORT
                } else {
                    target_port
                };
                let mut candidates: Vec<SocketAddr> = Vec::with_capacity(2);
                let prefer_lan = target_lan_ip.as_deref().is_some_and(|lan| {
                    is_ipv4_same_slash24(&live.lan_ip, lan)
                        || (live.tailscale_ip.is_none() && is_ipv4_tailscale_cgnat(&target_ip))
                });
                let add_cand = |cands: &mut Vec<SocketAddr>, raw_ip: &str| {
                    if let Ok(ip) = raw_ip.trim().parse::<std::net::IpAddr>() {
                        let addr = SocketAddr::new(ip, port);
                        if !cands.contains(&addr) {
                            cands.push(addr);
                        }
                    }
                };
                if prefer_lan {
                    if let Some(ref lan) = target_lan_ip {
                        add_cand(&mut candidates, lan);
                    }
                    add_cand(&mut candidates, &target_ip);
                } else {
                    add_cand(&mut candidates, &target_ip);
                    if let Some(ref lan) = target_lan_ip {
                        add_cand(&mut candidates, lan);
                    }
                }

                let mut final_reply = None;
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
                                target = %target_name,
                                addr = %addr,
                                error = %err,
                                "pair-on-connect candidate failed"
                            );
                        }
                    }
                }

                let resolved_ts_ip = is_ipv4_tailscale_cgnat(&target_ip).then(|| target_ip.clone());
                let resolved_lan_ip = target_lan_ip
                    .or_else(|| (!is_ipv4_tailscale_cgnat(&target_ip)).then(|| target_ip.clone()));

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
                            let display_name = {
                                let s = sanitize_device_name(&reply.host_name);
                                if s.is_empty() {
                                    target_name.clone()
                                } else {
                                    s
                                }
                            };
                            let remote_friend = FriendEntry {
                                velox_id: reply.host_velox_id.clone(),
                                user_tag: Some(reply.host_tag.clone()),
                                name: display_name.clone(),
                                cert_sha256: reply.host_cert_sha256.clone(),
                                friend_secret: granted_secret,
                                access: remote_access,
                                os: reply.host_os.clone(),
                                port,
                                lan_ip: resolved_lan_ip.clone(),
                                public_endpoint: None,
                                tailscale_ip: resolved_ts_ip.clone(),
                                signaling_server: live.signaling_server.clone(),
                                mac_address: target_mac
                                    .as_deref()
                                    .and_then(velox_core::wol::normalize_mac_address),
                                inbox_pubkey: None,
                            };
                            // Security invariant: inbound access stays AskApproval until locally elevated.
                            let local_invite = FriendEntry {
                                velox_id: format!("INV-{inv_suffix}"),
                                user_tag: Some(reply.host_tag.clone()),
                                name: display_name.clone(),
                                cert_sha256: reply.host_cert_sha256.clone(),
                                friend_secret: proposed_secret,
                                access: FriendAccess::AskApproval,
                                os: "invite".to_owned(),
                                port,
                                lan_ip: resolved_lan_ip,
                                public_endpoint: None,
                                tailscale_ip: resolved_ts_ip,
                                signaling_server: None,
                                mac_address: None,
                                inbox_pubkey: None,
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
                                    message: pick(
                                        format!("Connessione a {display_name}..."),
                                        format!("Connecting to {display_name}..."),
                                    ),
                                    is_err: false,
                                    added_velox_id: Some(reply.host_velox_id),
                                    auto_connect: true,
                                },
                                Err(err) => FriendRequestUiResult {
                                    message: pick(
                                        format!("Accettato ma errore salvataggio: {err}"),
                                        format!("Accepted but failed to save: {err}"),
                                    ),
                                    is_err: true,
                                    added_velox_id: None,
                                    auto_connect: false,
                                },
                            }
                        } else {
                            FriendRequestUiResult {
                                message: pick(
                                    format!("Risposta incompleta da {target_name}."),
                                    format!("Incomplete response from {target_name}."),
                                ),
                                is_err: true,
                                added_velox_id: None,
                                auto_connect: false,
                            }
                        }
                    }
                    Some(reply) => {
                        let reason = reply.reason.as_deref().unwrap_or("").trim();
                        let message = if reason.eq_ignore_ascii_case("Host paused") {
                            pick(
                                format!("{target_name} è in pausa (non accetta connessioni)."),
                                format!("{target_name} is paused (not accepting connections)."),
                            )
                        } else if reason.contains("Troppe richieste")
                            || reason.contains("Altra richiesta")
                            || reason.contains("Too many requests")
                            || reason.contains("Another request")
                        {
                            reason.to_owned()
                        } else {
                            pick(
                                format!("Richiesta rifiutata da {target_name}."),
                                format!("Request declined by {target_name}."),
                            )
                        };
                        FriendRequestUiResult {
                            message,
                            is_err: true,
                            added_velox_id: None,
                            auto_connect: false,
                        }
                    }
                    None => FriendRequestUiResult {
                        message: pick(
                            format!(
                                "Impossibile collegarsi a {target_name}: verifica che Velox sia aperto."
                            ),
                            format!(
                                "Unable to connect to {target_name}: check that Velox is open."
                            ),
                        ),
                        is_err: true,
                        added_velox_id: None,
                        auto_connect: false,
                    },
                };

                if let Ok(mut slot) = result_slot.lock() {
                    *slot = Some(ui_res);
                }
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_FRIEND_REQ_DONE);
            });

        if spawn_res.is_err() {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_home_feedback(ctx, tr("Impossibile inviare la richiesta.").to_owned(), true);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    unsafe fn spawn_background_friend_request(
        hwnd: HWND,
        ctx: &DashboardContext,
        target_tag: String,
    ) {
        if requires_admin_for_cloud_actions(ctx) {
            set_active_view_feedback(ctx, tr(CLOUD_ADMIN_REQUIRED_MSG).to_owned(), true);
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }
        if ctx
            .friend_req_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            set_active_view_feedback(
                ctx,
                tr("Una richiesta è già in corso, attendi qualche secondo.").to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }

        sync_live_status_from_sources(ctx);
        let (live, own_tag, my_device_name, known_ts_ips, cloud_url_opt) = {
            let st = ctx.state.borrow();
            let own_tag = resolve_own_user_tag_or_fallback(&st.live, &st.settings);
            let my_name = st.settings.effective_device_name(&ctx.config.host_name);
            let ts_ips: Vec<String> = st.tailscale_peers.iter().map(|p| p.ip.clone()).collect();
            let cloud_url = st
                .settings
                .effective_cloud_signaling_url()
                .map(ToOwned::to_owned);
            (st.live.clone(), own_tag, my_name, ts_ips, cloud_url)
        };

        if live.cert_sha256.trim().is_empty() || live.velox_id.trim().is_empty() {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_active_view_feedback(
                ctx,
                tr("Identità non ancora pronta: riprova tra 2 secondi.").to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }
        let Ok(proposed_secret) = generate_friend_secret() else {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_active_view_feedback(ctx, tr("Errore generazione credenziali.").to_owned(), true);
            let _ = InvalidateRect(hwnd, None, false);
            return;
        };

        let my_sec_code = derive_security_check_code(&live.cert_sha256);
        if let Ok(mut slot) = ctx.friend_req_progress.lock() {
            *slot = None;
        }
        set_active_view_feedback(
            ctx,
            pick(
                format!("Ricerca di {target_tag} in corso..."),
                format!("Searching for {target_tag}..."),
            ),
            false,
        );
        let _ = InvalidateRect(hwnd, None, false);

        let config_dir = ctx.config.config_dir.clone();
        let friends_store = Arc::clone(&ctx.config.friends_store);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let in_flight = Arc::clone(&ctx.friend_req_in_flight);
        let progress_slot = Arc::clone(&ctx.friend_req_progress);
        let result_slot = Arc::clone(&ctx.friend_req_result);

        let spawn_res = std::thread::Builder::new()
            .name("velox-friend-req".to_owned())
            .spawn(move || {
                let _reset_guard = AtomicBoolResetGuard(in_flight);

                // 0. Global Cloud Signaling path (works worldwide across any NAT/Internet!).
                //    Keeps the direct LAN/Tailscale path below as automatic offline fallback.
                if let Some(ref cloud_url) = cloud_url_opt {
                    if let (Ok(owner_token), Ok(inbox_kp), Ok(request_id)) = (
                        load_or_create_cloud_owner_token(&config_dir),
                        load_or_create_inbox_keypair(&config_dir),
                        generate_cloud_id(),
                    ) {
                        if let Ok(found_peers) = cloud_search(cloud_url, &target_tag) {
                            if let Some(target_peer) = found_peers
                                .into_iter()
                                .find(|p| p.user_tag.eq_ignore_ascii_case(&target_tag))
                            {
                                if !target_peer.velox_id.eq_ignore_ascii_case(&live.velox_id) {
                                    if let Ok(target_pub) =
                                        validate_inbox_pubkey_b64(&target_peer.inbox_pubkey)
                                    {
                                        let lan_opt = (!live.lan_ip.trim().is_empty()
                                            && live.lan_ip.trim() != "127.0.0.1")
                                            .then(|| live.lan_ip.trim().to_owned());
                                        let fr_payload = CloudFriendRequestPayload {
                                            proposed_secret: proposed_secret.clone(),
                                            lan_ip: lan_opt,
                                            tailscale_ip: live.tailscale_ip.clone(),
                                            pub_addr: live.public_endpoint.clone(),
                                            port: if live.port == 0 {
                                                velox_core::DEFAULT_PORT
                                            } else {
                                                live.port
                                            },
                                        };
                                        if let Ok(ct) = encrypt_friend_request_payload(
                                            &target_pub,
                                            &live.velox_id,
                                            &target_peer.velox_id,
                                            &request_id,
                                            &fr_payload,
                                        ) {
                                            // [B3] Record `(request_id, target_velox_id)` BEFORE sending so
                                            // even an immediate response can be authenticated against injection.
                                            let _ = crate::service::record_sent_cloud_friend_request(
                                                &config_dir,
                                                &request_id,
                                                &target_peer.velox_id,
                                            );
                                            let mut send_res = cloud_send_friend_request(
                                                cloud_url,
                                                &request_id,
                                                &live.velox_id,
                                                &owner_token,
                                                &target_peer.user_tag,
                                                &ct,
                                            );
                                            if let Err(ref e) = send_res {
                                                if e.contains("peer_not_registered") || e.contains("404") {
                                                    let _ = cloud_register(
                                                        cloud_url,
                                                        &live.velox_id,
                                                        &own_tag,
                                                        &my_device_name,
                                                        "windows",
                                                        &live.cert_sha256,
                                                        &inbox_kp.public_key_b64,
                                                        &owner_token,
                                                        live.host_accepting_connections,
                                                    );
                                                    send_res = cloud_send_friend_request(
                                                        cloud_url,
                                                        &request_id,
                                                        &live.velox_id,
                                                        &owner_token,
                                                        &target_peer.user_tag,
                                                        &ct,
                                                    );
                                                }
                                            }
                                            if send_res.is_err() {
                                                let _ = crate::service::consume_sent_cloud_friend_request(
                                                    &config_dir,
                                                    &request_id,
                                                    &target_peer.velox_id,
                                                );
                                            }
                                            if let Ok(confirmed) = send_res {
                                                if !confirmed
                                                    .velox_id
                                                    .eq_ignore_ascii_case(&target_peer.velox_id)
                                                {
                                                    let _ =
                                                        crate::service::record_sent_cloud_friend_request(
                                                            &config_dir,
                                                            &request_id,
                                                            &confirmed.velox_id,
                                                        );
                                                }
                                                let sec_code = derive_mutual_security_code(
                                                    &live.cert_sha256,
                                                    &confirmed.cert_sha256,
                                                );
                                                // Pre-stage inbound `INV-*` (strictly AskApproval!)
                                                // so mutual connect works seamlessly once accepted.
                                                let inv_suffix: String = confirmed
                                                    .velox_id
                                                    .trim()
                                                    .strip_prefix("VLX-")
                                                    .unwrap_or(confirmed.velox_id.trim())
                                                    .chars()
                                                    .take(60)
                                                    .collect();
                                                let inv_entry = FriendEntry {
                                                    velox_id: format!("INV-{inv_suffix}"),
                                                    user_tag: Some(confirmed.user_tag.clone()),
                                                    name: confirmed.display_name.clone(),
                                                    cert_sha256: confirmed
                                                        .cert_sha256
                                                        .trim()
                                                        .to_ascii_lowercase(),
                                                    friend_secret: proposed_secret.clone(),
                                                    access: FriendAccess::AskApproval,
                                                    os: "invite".to_owned(),
                                                    port: velox_core::DEFAULT_PORT,
                                                    lan_ip: None,
                                                    public_endpoint: None,
                                                    tailscale_ip: None,
                                                    signaling_server: None,
                                                    mac_address: None,
                                                    inbox_pubkey: Some(target_pub),
                                                };
                                                let friends_path = config_dir.join(FRIENDS_FILENAME);
                                                let _ = with_locked_friends_store(
                                                    &friends_store,
                                                    |store| {
                                                        if store
                                                            .find_by_id(&confirmed.velox_id)
                                                            .is_none()
                                                        {
                                                            upsert_and_save_friend(
                                                                store,
                                                                inv_entry,
                                                                &friends_path,
                                                            )?;
                                                        }
                                                        Ok(())
                                                    },
                                                );

                                                if let Ok(mut slot) = result_slot.lock() {
                                                    *slot = Some(FriendRequestUiResult {
                                                        message: pick(
                                                            format!(
                                                                "Richiesta di amicizia inviata a {} · Codice {} — apparirà nella sua Home Velox",
                                                                confirmed.user_tag, sec_code
                                                            ),
                                                            format!(
                                                                "Friend request sent to {} · Code {} — it will appear on their Velox Home",
                                                                confirmed.user_tag, sec_code
                                                            ),
                                                        ),
                                                        is_err: false,
                                                        added_velox_id: None,
                                                        auto_connect: false,
                                                    });
                                                }
                                                let _ = post_message_if_alive(
                                                    &hwnd_slot,
                                                    hwnd_raw,
                                                    WM_VELOX_FRIEND_REQ_DONE,
                                                );
                                                return;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                let mut ts_ips = known_ts_ips;
                for fresh in super::discover_tailscale_status_peers(live.tailscale_ip.as_deref()) {
                    if !ts_ips.iter().any(|ip| ip == &fresh.ip) {
                        ts_ips.push(fresh.ip);
                    }
                }

                let outgoing_req = OutgoingFriendRequest {
                    from_tag: own_tag,
                    from_velox_id: live.velox_id.clone(),
                    from_name: my_device_name,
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
                                message: pick(
                                    format!("Errore runtime rete: {err}"),
                                    format!("Network runtime error: {err}"),
                                ),
                                is_err: true,
                                added_velox_id: None,
                                auto_connect: false,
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
                let notify_sending = |peer_label: &str| {
                    if let Ok(mut slot) = progress_slot.lock() {
                        *slot = Some(pick(
                            format!(
                                "Richiesta inviata a {peer_label} — premi Consenti verificando il codice {my_sec_code}"
                            ),
                            format!(
                                "Request sent to {peer_label} — press Allow verifying code {my_sec_code}"
                            ),
                        ));
                    }
                    let _ = post_message_if_alive(
                        &hwnd_slot,
                        hwnd_raw,
                        WM_VELOX_FRIEND_REQ_PROGRESS,
                    );
                };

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

                    let mut candidates: Vec<SocketAddr> = Vec::with_capacity(2);
                    let peer_ip_is_ts = is_ipv4_tailscale_cgnat(&peer.ip);
                    let skip_unreachable_ts =
                        live.tailscale_ip.is_none() && peer_ip_is_ts && peer.lan_ip.is_some();
                    let prefer_lan = peer.lan_ip.as_deref().is_some_and(|lan| {
                        is_ipv4_same_slash24(&live.lan_ip, lan)
                            || (live.tailscale_ip.is_none() && peer_ip_is_ts)
                    });

                    let add_cand = |cands: &mut Vec<SocketAddr>, raw_ip: &str| {
                        if let Ok(ip) = raw_ip.trim().parse::<std::net::IpAddr>() {
                            let addr = SocketAddr::new(ip, peer.port);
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

                    if !candidates.is_empty() {
                        let peer_label = if peer.host_name.trim().is_empty() {
                            target_tag.as_str()
                        } else {
                            peer.host_name.trim()
                        };
                        notify_sending(peer_label);
                    }
                    for addr in candidates {
                        if let Ok(reply) = rt.block_on(QuicClientSession::send_friend_request(
                            addr,
                            None,
                            outgoing_req.clone(),
                        )) {
                            final_reply = Some(reply);
                            break;
                        }
                    }
                }

                if final_reply.is_none() {
                    if let Some(ref sig_str) = live.signaling_server {
                        let sig_outcome = rt.block_on(async {
                            let sig_addr = tokio::net::lookup_host(sig_str.as_str())
                                .await
                                .ok()?
                                .next()?;
                            let bind_addr = if sig_addr.is_ipv6() {
                                SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, 0))
                            } else {
                                SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, 0))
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
                                .map(|ip| SocketAddr::new(ip, bound_port))
                                .unwrap_or_else(|| {
                                    if sig_addr.is_ipv6() {
                                        SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, bound_port))
                                    } else {
                                        SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, bound_port))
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
                                notify_sending(&target_tag);
                                match rt.block_on(QuicClientSession::send_friend_request_with_socket(
                                    std_sock,
                                    first_addr,
                                    None,
                                    outgoing_req.clone(),
                                )) {
                                    Ok(reply) => final_reply = Some(reply),
                                    Err(_) => {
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
                                mac_address: None,
                                inbox_pubkey: None,
                            };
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
                                mac_address: None,
                                inbox_pubkey: None,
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
                                    message: pick(
                                        format!("✓ {} aggiunto ai tuoi dispositivi!", reply.host_name),
                                        format!("✓ {} added to your devices!", reply.host_name),
                                    ),
                                    is_err: false,
                                    added_velox_id: Some(reply.host_velox_id),
                                    auto_connect: false,
                                },
                                Err(err) => FriendRequestUiResult {
                                    message: pick(
                                        format!("Accettato ma errore salvataggio: {err}"),
                                        format!("Accepted but failed to save: {err}"),
                                    ),
                                    is_err: true,
                                    added_velox_id: None,
                                    auto_connect: false,
                                },
                            }
                        } else {
                            FriendRequestUiResult {
                                message: pick(
                                    format!("Risposta incompleta da {target_tag}."),
                                    format!("Incomplete response from {target_tag}."),
                                ),
                                is_err: true,
                                added_velox_id: None,
                                auto_connect: false,
                            }
                        }
                    }
                    Some(reply) => {
                        let reason = reply.reason.as_deref().unwrap_or("").trim();
                        let message = if reason.eq_ignore_ascii_case("Host paused") {
                            pick(
                                format!("{target_tag} è in pausa (non accetta connessioni)."),
                                format!("{target_tag} is paused (not accepting connections)."),
                            )
                        } else if reason.contains("Troppe richieste")
                            || reason.contains("Altra richiesta")
                            || reason.contains("Too many requests")
                            || reason.contains("Another request")
                        {
                            reason.to_owned()
                        } else {
                            pick(
                                format!("Richiesta rifiutata da {target_tag}."),
                                format!("Request declined by {target_tag}."),
                            )
                        };
                        FriendRequestUiResult {
                            message,
                            is_err: true,
                            added_velox_id: None,
                            auto_connect: false,
                        }
                    }
                    None if found_anywhere => FriendRequestUiResult {
                        message: pick(
                            format!(
                                "Impossibile raggiungere {target_tag} (controlla che Velox sia pronto)."
                            ),
                            format!(
                                "Unable to reach {target_tag} (check that Velox is ready)."
                            ),
                        ),
                        is_err: true,
                        added_velox_id: None,
                        auto_connect: false,
                    },
                    None => {
                        let msg = if cloud_url_opt.is_some() {
                            pick(
                                format!(
                                    "{target_tag} non trovato nella Directory Globale né in rete locale (verifica il Tag #XXXXX e che Velox sia stato aperto sull'altro dispositivo)."
                                ),
                                format!(
                                    "{target_tag} not found in Global Directory or local network (verify Tag #XXXXX and ensure Velox has been opened on the other device)."
                                ),
                            )
                        } else if live.signaling_server.is_none() {
                            pick(
                                format!(
                                    "{target_tag} non trovato su questa rete Wi-Fi/LAN. Attiva 'Directory Globale' in Impostazioni → Avanzate oppure usa Tailscale."
                                ),
                                format!(
                                    "{target_tag} not found on this Wi-Fi/LAN network. Enable 'Global Directory' in Settings → Advanced or use Tailscale."
                                ),
                            )
                        } else {
                            pick(
                                format!(
                                    "{target_tag} non trovato su rete locale, Tailscale o server Signaling (verifica che Velox sia aperto)."
                                ),
                                format!(
                                    "{target_tag} not found on local network, Tailscale, or Signaling server (check that Velox is open)."
                                ),
                            )
                        };
                        FriendRequestUiResult {
                            message: msg,
                            is_err: true,
                            added_velox_id: None,
                            auto_connect: false,
                        }
                    }
                };

                if let Ok(mut slot) = result_slot.lock() {
                    *slot = Some(ui_res);
                }
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_FRIEND_REQ_DONE);
            });

        if spawn_res.is_err() {
            ctx.friend_req_in_flight.store(false, Ordering::Release);
            set_active_view_feedback(ctx, tr("Impossibile inviare la richiesta.").to_owned(), true);
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    unsafe fn spawn_background_cloud_search(hwnd: HWND, ctx: &DashboardContext, query: String) {
        let (cloud_url, own_velox_id, seq) = {
            let mut st = ctx.state.borrow_mut();
            let Some(url) = st
                .settings
                .effective_cloud_signaling_url()
                .map(ToOwned::to_owned)
            else {
                st.cloud_search_results.clear();
                st.cloud_search_loading = false;
                return;
            };
            if requires_admin_for_cloud_actions(ctx) {
                st.cloud_search_results.clear();
                st.cloud_search_loading = false;
                drop(st);
                set_home_feedback(ctx, tr(CLOUD_ADMIN_REQUIRED_MSG).to_owned(), true);
                let _ = InvalidateRect(hwnd, None, false);
                return;
            }
            st.cloud_search_seq = st.cloud_search_seq.wrapping_add(1);
            st.cloud_search_loading = true;
            (url, st.live.velox_id.clone(), st.cloud_search_seq)
        };
        let _ = InvalidateRect(hwnd, None, false);

        let saved_ids: HashSet<String> = ctx
            .config
            .friends_store
            .read()
            .map(|s| {
                s.entries
                    .iter()
                    .filter(|e| !is_local_invite_entry(e))
                    .map(|e| e.velox_id.to_ascii_uppercase())
                    .collect()
            })
            .unwrap_or_default();

        let slot = Arc::clone(&ctx.cloud_search_slot);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;
        let _ = std::thread::Builder::new()
            .name("velox-cloud-search".to_owned())
            .spawn(move || {
                let own_upper = own_velox_id.trim().to_ascii_uppercase();
                let results = cloud_search(&cloud_url, &query)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|p| {
                        let pid = p.velox_id.trim().to_ascii_uppercase();
                        pid != own_upper && !saved_ids.contains(&pid)
                    })
                    .collect::<Vec<_>>();
                if let Ok(mut g) = slot.lock() {
                    *g = Some((seq, results));
                }
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_CLOUD_SEARCH_DONE);
            });
    }

    unsafe fn spawn_background_cloud_friend_response(
        hwnd: HWND,
        ctx: &DashboardContext,
        req: PendingCloudFriendRequest,
        accepted: bool,
        access: FriendAccess,
    ) {
        if requires_admin_for_cloud_actions(ctx) {
            set_home_feedback(ctx, tr(CLOUD_ADMIN_REQUIRED_MSG).to_owned(), true);
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }
        if ctx
            .cloud_fresp_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            set_home_feedback(
                ctx,
                tr("Elaborazione richiesta già in corso...").to_owned(),
                false,
            );
            let _ = InvalidateRect(hwnd, None, false);
            return;
        }

        sync_live_status_from_sources(ctx);
        let (live, own_tag, my_device_name, cloud_url) = {
            let st = ctx.state.borrow();
            let own_tag = resolve_own_user_tag_or_fallback(&st.live, &st.settings);
            let my_name = st.settings.effective_device_name(&ctx.config.host_name);
            let url = st
                .settings
                .effective_cloud_signaling_url()
                .unwrap_or(DEFAULT_CLOUD_SIGNALING_URL)
                .to_owned();
            (st.live.clone(), own_tag, my_name, url)
        };

        set_home_feedback(
            ctx,
            if accepted {
                pick(
                    format!("Accettazione richiesta di {}...", req.from_name),
                    format!("Accepting request from {}...", req.from_name),
                )
            } else {
                pick(
                    format!("Rifiuto richiesta di {}...", req.from_name),
                    format!("Declining request from {}...", req.from_name),
                )
            },
            false,
        );
        let _ = InvalidateRect(hwnd, None, false);

        let config_dir = ctx.config.config_dir.clone();
        let friends_store = Arc::clone(&ctx.config.friends_store);
        let in_flight = Arc::clone(&ctx.cloud_fresp_in_flight);
        let result_slot = Arc::clone(&ctx.cloud_fresp_result);
        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
        let hwnd_raw = hwnd.0 as isize;

        let spawn_res = std::thread::Builder::new()
            .name("velox-cloud-fresp".to_owned())
            .spawn(move || {
                let _reset = AtomicBoolResetGuard(in_flight);
                let outcome: (String, bool) = (|| -> Result<String, String> {
                    let owner_token = load_or_create_cloud_owner_token(&config_dir)?;
                    let inbox_kp = load_or_create_inbox_keypair(&config_dir)?;
                    let own_vid = live.velox_id.trim().to_ascii_uppercase();
                    if own_vid.is_empty() {
                        return Err(tr("Identità host non pronta.").to_owned());
                    }

                    let granted_secret_opt = if accepted {
                        let granted = generate_friend_secret().map_err(|e| {
                            pick(
                                format!("generazione segreto: {e}"),
                                format!("secret generation error: {e}"),
                            )
                        })?;
                        let lan_opt = (!live.lan_ip.trim().is_empty()
                            && live.lan_ip.trim() != "127.0.0.1")
                            .then(|| live.lan_ip.trim().to_owned());
                        let resp_payload = CloudFriendResponsePayload {
                            granted_secret: granted.clone(),
                            lan_ip: lan_opt,
                            tailscale_ip: live.tailscale_ip.clone(),
                            pub_addr: live.public_endpoint.clone(),
                            port: if live.port == 0 {
                                velox_core::DEFAULT_PORT
                            } else {
                                live.port
                            },
                            mac: discover_primary_lan_mac(),
                        };
                        let ct = encrypt_friend_response_payload(
                            &req.from_inbox_pubkey,
                            &own_vid,
                            &req.from_velox_id,
                            &req.request_id,
                            &resp_payload,
                        )?;
                        let mut send_res = cloud_send_friend_response(
                            &cloud_url,
                            &req.request_id,
                            &own_vid,
                            &owner_token,
                            &req.from_velox_id,
                            true,
                            access.as_str(),
                            &ct,
                        );
                        if let Err(ref e) = send_res {
                            if e.contains("peer_not_registered")
                                || (e.contains("404") && !e.contains("request_not_found"))
                            {
                                let _ = cloud_register(
                                    &cloud_url,
                                    &own_vid,
                                    &own_tag,
                                    &my_device_name,
                                    "windows",
                                    &live.cert_sha256,
                                    &inbox_kp.public_key_b64,
                                    &owner_token,
                                    live.host_accepting_connections,
                                );
                                send_res = cloud_send_friend_response(
                                    &cloud_url,
                                    &req.request_id,
                                    &own_vid,
                                    &owner_token,
                                    &req.from_velox_id,
                                    true,
                                    access.as_str(),
                                    &ct,
                                );
                            }
                        }
                        send_res.map_err(|e| {
                            pick(
                                format!("Invio risposta cloud fallito: {e}"),
                                format!("Failed to send cloud response: {e}"),
                            )
                        })?;
                        Some(granted)
                    } else {
                        // [A4] Handle Deny errors cleanly (retry `peer_not_registered`/`404` after
                        // registering; keep local request on offline/server errors except `request_not_found`).
                        let mut send_res = cloud_send_friend_response(
                            &cloud_url,
                            &req.request_id,
                            &own_vid,
                            &owner_token,
                            &req.from_velox_id,
                            false,
                            "ask_approval",
                            "",
                        );
                        if let Err(ref e) = send_res {
                            if e.contains("peer_not_registered")
                                || (e.contains("404") && !e.contains("request_not_found"))
                            {
                                let _ = cloud_register(
                                    &cloud_url,
                                    &own_vid,
                                    &own_tag,
                                    &my_device_name,
                                    "windows",
                                    &live.cert_sha256,
                                    &inbox_kp.public_key_b64,
                                    &owner_token,
                                    live.host_accepting_connections,
                                );
                                send_res = cloud_send_friend_response(
                                    &cloud_url,
                                    &req.request_id,
                                    &own_vid,
                                    &owner_token,
                                    &req.from_velox_id,
                                    false,
                                    "ask_approval",
                                    "",
                                );
                            }
                        }
                        if let Err(err) = send_res {
                            if !err.contains("request_not_found") {
                                return Err(pick(
                                    format!(
                                        "Impossibile rifiutare la richiesta (verifica la connessione): {err}"
                                    ),
                                    format!(
                                        "Unable to decline request (check your connection): {err}"
                                    ),
                                ));
                            }
                        }
                        None
                    };

                    let friends_path = config_dir.join(FRIENDS_FILENAME);
                    if let Some(granted_secret) = granted_secret_opt {
                        let from_vid = req.from_velox_id.trim().to_ascii_uppercase();
                        let inv_suffix: String = from_vid
                            .strip_prefix("VLX-")
                            .unwrap_or(&from_vid)
                            .chars()
                            .take(60)
                            .collect();
                        let valid_pub = validate_inbox_pubkey_b64(&req.from_inbox_pubkey).ok();
                        let clean_tag = parse_user_tag(&req.from_tag)
                            .map(|(u, c)| format_user_tag(&u, &c));
                        let clean_port = if req.from_port == 0 {
                            velox_core::DEFAULT_PORT
                        } else {
                            req.from_port
                        };
                        // [M4] Inbound `local_invite` receives the chosen `access`, while outbound
                        // `remote_friend` defaults strictly to `AskApproval` (their pre-staged INV-*).
                        let local_invite = FriendEntry {
                            velox_id: format!("INV-{inv_suffix}"),
                            user_tag: clean_tag.clone(),
                            name: req.from_name.clone(),
                            cert_sha256: req.from_cert_sha256.clone(),
                            friend_secret: granted_secret,
                            access,
                            os: "invite".to_owned(),
                            port: clean_port,
                            lan_ip: req.from_lan_ip.clone(),
                            public_endpoint: req.from_pub_addr.clone(),
                            tailscale_ip: req.from_tailscale_ip.clone(),
                            signaling_server: None,
                            mac_address: None,
                            inbox_pubkey: valid_pub.clone(),
                        };
                        let remote_friend = FriendEntry {
                            velox_id: from_vid,
                            user_tag: clean_tag,
                            name: req.from_name.clone(),
                            cert_sha256: req.from_cert_sha256.clone(),
                            friend_secret: req.proposed_secret.clone(),
                            access: FriendAccess::AskApproval,
                            os: req.from_os.clone(),
                            port: clean_port,
                            lan_ip: req.from_lan_ip.clone(),
                            public_endpoint: req.from_pub_addr.clone(),
                            tailscale_ip: req.from_tailscale_ip.clone(),
                            signaling_server: None,
                            mac_address: None,
                            inbox_pubkey: valid_pub,
                        };
                        with_locked_friends_store(&friends_store, |store| {
                            upsert_pair_and_save_friends(
                                store,
                                local_invite,
                                remote_friend,
                                &friends_path,
                            )
                        })?;
                    }

                    // [A4] Record handled ID and remove from local `pending_friend_requests.json`
                    // atomically under the shared friends lock to prevent in-flight poll resurrection.
                    let _ = crate::service::with_friends_store_lock(|| {
                        let _ = crate::service::record_handled_cloud_friend_request(
                            &config_dir,
                            &req.request_id,
                        );
                        let mut current =
                            crate::service::load_pending_cloud_friend_requests(&config_dir);
                        current.retain(|r| r.request_id != req.request_id);
                        crate::service::save_pending_cloud_friend_requests(&config_dir, &current)
                    });

                    if accepted {
                        Ok(pick(
                            format!("{} aggiunto alla Lista Amici!", req.from_name),
                            format!("{} added to Friends List!", req.from_name),
                        ))
                    } else {
                        Ok(pick(
                            format!("Richiesta di {} rifiutata.", req.from_name),
                            format!("Request from {} declined.", req.from_name),
                        ))
                    }
                })()
                .map_or_else(|e| (e, true), |msg| (msg, !accepted));

                if let Ok(mut slot) = result_slot.lock() {
                    *slot = Some(outcome);
                }
                let _ = post_message_if_alive(&hwnd_slot, hwnd_raw, WM_VELOX_CLOUD_FRESP_DONE);
            });

        if spawn_res.is_err() {
            ctx.cloud_fresp_in_flight.store(false, Ordering::Release);
            set_home_feedback(
                ctx,
                tr("Impossibile rispondere alla richiesta.").to_owned(),
                true,
            );
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    unsafe fn sync_pending_cloud_requests_and_toasts(
        hwnd: HWND,
        ctx: &DashboardContext,
        alert_on_new: bool,
    ) {
        let mut needs_repaint = false;

        // 1. Reload persistent incoming cloud friend requests when file mtime/size changes.
        let pending_path = ctx.config.config_dir.join(PENDING_FRIEND_REQUESTS_FILENAME);
        let new_stamp = file_mtime_stamp(&pending_path);
        let stamp_changed = ctx.state.borrow().last_pending_fr_stamp != new_stamp;
        if stamp_changed {
            let loaded = crate::service::load_pending_cloud_friend_requests(&ctx.config.config_dir);
            let mut has_brand_new = false;
            {
                let mut st = ctx.state.borrow_mut();
                st.last_pending_fr_stamp = new_stamp;
                for r in &loaded {
                    if st.alerted_cloud_request_ids.insert(r.request_id.clone()) {
                        has_brand_new = true;
                    }
                }
                if st.pending_cloud_requests != loaded {
                    st.pending_cloud_requests = loaded;
                    needs_repaint = true;
                }
            }
            if has_brand_new && alert_on_new {
                let fw = FLASHWINFO {
                    cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                    hwnd,
                    dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                    uCount: 4,
                    dwTimeout: 0,
                };
                let _ = FlashWindowEx(&fw);
                play_approval_beep();
                if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
                    let _ = SetForegroundWindow(hwnd);
                }
                needs_repaint = true;
            }
        }

        // 2. Consume any cloud friend response toast (e.g. "{tag} ha accettato la tua richiesta!").
        if let Some((msg, is_err)) =
            crate::service::take_cloud_friend_toast(&ctx.config.config_dir)
        {
            sync_live_status_from_sources(ctx);
            rebuild_combo_from_store(ctx);
            set_home_feedback(ctx, msg, is_err);
            spawn_background_peer_refresh(hwnd, ctx, false);
            needs_repaint = true;
        }

        if needs_repaint {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    unsafe fn invalidate_visible_dashboard_edits(ctx: &DashboardContext) {
        for edit in [
            ctx.edit_search,
            ctx.edit_activity_search,
            ctx.edit_drop_input,
            ctx.edit_phone_sms,
        ] {
            if !edit.0.is_null() && IsWindowVisible(edit).as_bool() {
                let _ = InvalidateRect(edit, None, true);
            }
        }
    }

    unsafe fn run_child_modal(
        hwnd: HWND,
        ctx: &DashboardContext,
        params: ModalDialogParams<'_>,
    ) -> Option<ModalOutcome> {
        let _guard = ModalOpenGuard::try_enter(&ctx.modal_open, &ctx.modal_open_atomic)?;
        let theme = {
            let st = ctx.state.borrow();
            resolve_current_theme(&st.settings, st.system_is_light)
        };
        sync_dashboard_edit_visibility(hwnd, ctx);
        ensure_ui_anim_timer(hwnd, ctx);
        let outcome = run_modal_dialog(params, theme);
        drop(_guard);
        sync_dashboard_edit_visibility(hwnd, ctx);
        ensure_ui_anim_timer(hwnd, ctx);
        outcome
    }

    unsafe fn play_approval_beep() {
        const MB_ICONASTERISK_U32: u32 = 0x0000_0040;
        let user32_w = encode_wide_null("user32.dll");
        if let Ok(hmod) = GetModuleHandleW(PCWSTR::from_raw(user32_w.as_ptr())) {
            if let Some(proc) =
                GetProcAddress(hmod, PCSTR::from_raw(c"MessageBeep".as_ptr().cast()))
            {
                type MessageBeepFn = unsafe extern "system" fn(u32) -> i32;
                let beep: MessageBeepFn = std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    MessageBeepFn,
                >(proc);
                let _ = beep(MB_ICONASTERISK_U32);
            }
        }
    }

    unsafe fn bring_dashboard_to_front_urgent(hwnd: HWND) {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
        let fw = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
            uCount: 5,
            dwTimeout: 0,
        };
        let _ = FlashWindowEx(&fw);
        play_approval_beep();
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn sync_pending_approval_from_disk(
        hwnd: HWND,
        ctx: &DashboardContext,
        alert_on_new: bool,
    ) {
        let disk_req = crate::service::read_pending_approval(&ctx.config.config_dir).filter(|req| {
            let already_decided_local = ctx
                .state
                .borrow()
                .last_decided_approval_id
                .as_deref()
                == Some(req.request_id.as_str());
            let already_decided_disk = crate::service::read_pending_decision(&ctx.config.config_dir)
                .is_some_and(|d| d.request_id == req.request_id);
            !already_decided_local && !already_decided_disk
        });
        match disk_req {
            Some(req) => {
                if ctx.modal_open.get() || !crate::service::is_input_desktop_default() {
                    // Never adopt a new approval modal or send ACK while a Win32 modal/menu is open
                    // or the active input desktop is not "Default" (Lock Screen / UAC / Screensaver),
                    // so the host falls back cleanly to WTSSendMessageW after 1.5s.
                    let cleared_stale = {
                        let mut st = ctx.state.borrow_mut();
                        if st
                            .pending_approval
                            .as_ref()
                            .is_some_and(|p| p.request_id != req.request_id)
                        {
                            st.pending_approval = None;
                            true
                        } else {
                            false
                        }
                    };
                    if cleared_stale {
                        sync_dashboard_edit_visibility(hwnd, ctx);
                        ensure_ui_anim_timer(hwnd, ctx);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return;
                }
                let is_new = {
                    let mut st = ctx.state.borrow_mut();
                    let changed = st
                        .pending_approval
                        .as_ref()
                        .map(|p| p.request_id.as_str())
                        != Some(req.request_id.as_str());
                    st.pending_approval = Some(req);
                    if changed {
                        st.hovered = None;
                        st.pressed = None;
                        st.window_was_visible_active = true;
                        st.anim.trigger_modal_enter(Instant::now());
                    }
                    changed
                };
                if is_new {
                    sync_dashboard_edit_visibility(hwnd, ctx);
                    if alert_on_new {
                        bring_dashboard_to_front_urgent(hwnd);
                    } else {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    ensure_ui_anim_timer(hwnd, ctx);
                    // Signal ACK on the UI thread EXCLUSIVELY once per request_id, AFTER state
                    // is populated and the Dashboard has been brought to front.
                    crate::service::signal_approval_ack();
                }
            }
            None => {
                let was_showing = ctx.state.borrow_mut().pending_approval.take().is_some();
                if was_showing {
                    sync_dashboard_edit_visibility(hwnd, ctx);
                    ensure_ui_anim_timer(hwnd, ctx);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
        }
    }

    fn cancel_pending_approval_if_open(ctx: &DashboardContext) {
        let maybe_req = {
            let mut st = ctx.state.borrow_mut();
            let taken = st.pending_approval.take();
            if let Some(ref req) = taken {
                st.last_decided_approval_id = Some(req.request_id.clone());
            }
            taken
        };
        if let Some(req) = maybe_req {
            let dec = PendingApprovalDecision {
                request_id: req.request_id,
                choice: ApprovalDecisionKind::Cancel,
            };
            let _ = crate::service::write_pending_decision(&ctx.config.config_dir, &dec);
            let _ = crate::service::signal_admin_event(crate::service::EVENT_APPROVAL_DECISION);
        }
    }

    unsafe fn submit_pending_approval_decision(
        hwnd: HWND,
        ctx: &DashboardContext,
        choice: ApprovalDecisionKind,
    ) {
        let maybe_req = {
            let mut st = ctx.state.borrow_mut();
            st.hovered = None;
            st.pressed = None;
            let taken = st.pending_approval.take();
            if let Some(ref req) = taken {
                st.last_decided_approval_id = Some(req.request_id.clone());
            }
            taken
        };
        if let Some(req) = maybe_req {
            let dec = PendingApprovalDecision {
                request_id: req.request_id,
                choice,
            };
            if let Err(err) = crate::service::write_pending_decision(&ctx.config.config_dir, &dec) {
                tracing::warn!(error = %err, "failed to write pending_decision.json");
                set_home_feedback(
                    ctx,
                    pick(
                        format!("Errore invio decisione: {err}"),
                        format!("Error sending decision: {err}"),
                    ),
                    true,
                );
            } else {
                let _ = crate::service::signal_admin_event(crate::service::EVENT_APPROVAL_DECISION);
                let msg = match choice {
                    ApprovalDecisionKind::Yes => {
                        if req.is_friend_request {
                            pick(
                                format!("Connessione consentita per {} (sempre).", req.from_name),
                                format!("Connection allowed for {} (always).", req.from_name),
                            )
                        } else {
                            pick(
                                format!("Accesso completo consentito a {}.", req.from_name),
                                format!("Full access granted to {}.", req.from_name),
                            )
                        }
                    }
                    ApprovalDecisionKind::No => {
                        if req.is_friend_request {
                            pick(
                                format!(
                                    "Connessione consentita per {} (con conferma).",
                                    req.from_name
                                ),
                                format!(
                                    "Connection allowed for {} (with confirmation).",
                                    req.from_name
                                ),
                            )
                        } else {
                            pick(
                                format!("Accesso solo vista consentito a {}.", req.from_name),
                                format!("View-only access granted to {}.", req.from_name),
                            )
                        }
                    }
                    ApprovalDecisionKind::Cancel => pick(
                        format!("Richiesta di {} rifiutata.", req.from_name),
                        format!("Request from {} declined.", req.from_name),
                    ),
                };
                set_home_feedback(ctx, msg, choice == ApprovalDecisionKind::Cancel);
            }
            sync_live_status_from_sources(ctx);
            rebuild_combo_from_store(ctx);
            if choice != ApprovalDecisionKind::Cancel {
                spawn_background_peer_refresh(hwnd, ctx, false);
            }
        }
        sync_dashboard_edit_visibility(hwnd, ctx);
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn handle_dashboard_hit(hwnd: HWND, ctx: &DashboardContext, hit: DashboardHit) {
        match hit {
            DashboardHit::ModalBackdropConsume => {}
            DashboardHit::WindowMinimize => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            DashboardHit::WindowMaximizeRestore => {
                if IsZoomed(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
            DashboardHit::WindowClose => {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            DashboardHit::CardMenu(idx) => {
                show_card_context_menu(hwnd, ctx, idx);
            }
            DashboardHit::ApprovalAcceptAlways => {
                submit_pending_approval_decision(hwnd, ctx, ApprovalDecisionKind::Yes);
            }
            DashboardHit::ApprovalAcceptOnce => {
                submit_pending_approval_decision(hwnd, ctx, ApprovalDecisionKind::No);
            }
            DashboardHit::ApprovalDeny => {
                submit_pending_approval_decision(hwnd, ctx, ApprovalDecisionKind::Cancel);
            }
            DashboardHit::SearchAddByTag => {
                let query = ctx.state.borrow().search_query.clone();
                if let Some((u, c)) = parse_user_tag(&query) {
                    let canonical = format_user_tag(&u, &c);
                    let is_own = {
                        let st = ctx.state.borrow();
                        st.live
                            .user_tag
                            .as_deref()
                            .or(st.settings.current_user_tag().as_deref())
                            .is_some_and(|t| t.eq_ignore_ascii_case(&canonical))
                    };
                    if is_own {
                        set_home_feedback(
                            ctx,
                            tr("Non puoi aggiungere il tuo stesso Tag.").to_owned(),
                            true,
                        );
                        let _ = InvalidateRect(hwnd, None, false);
                    } else {
                        spawn_background_friend_request(hwnd, ctx, canonical);
                    }
                }
            }
            DashboardHit::QrCopyTag => {
                let tag = {
                    let st = ctx.state.borrow();
                    st.live
                        .user_tag
                        .clone()
                        .or_else(|| st.settings.current_user_tag())
                        .unwrap_or_else(|| st.live.velox_id.clone())
                };
                let ok = write_clipboard_text(&tag);
                {
                    let mut st = ctx.state.borrow_mut();
                    st.qr_feedback = if ok {
                        pick(format!("Tag {tag} copiato!"), format!("Tag {tag} copied!"))
                    } else {
                        tr("Errore copia negli appunti.").to_owned()
                    };
                    st.qr_feedback_is_err = !ok;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::QrCopyCode => {
                sync_live_status_from_sources(ctx);
                let code = {
                    let st = ctx.state.borrow();
                    if is_valid_live_pairing_code(&st.live.pairing_code) {
                        normalize_access_code(&st.live.pairing_code)
                            .unwrap_or_else(|| st.live.pairing_code.clone())
                    } else {
                        String::new()
                    }
                };
                let ok = !code.trim().is_empty() && write_sensitive_clipboard_text_safe(&code);
                let msg = if ok {
                    pick(
                        format!("Codice di accesso {code} copiato!"),
                        format!("Access code {code} copied!"),
                    )
                } else {
                    tr("Codice di accesso non ancora pronto.").to_owned()
                };
                {
                    let mut st = ctx.state.borrow_mut();
                    if st.active_view == NavView::Phone {
                        st.phone_feedback = msg;
                        st.phone_feedback_is_err = !ok;
                    } else {
                        st.qr_feedback = msg;
                        st.qr_feedback_is_err = !ok;
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::QrCopyLink => {
                sync_live_status_from_sources(ctx);
                let link_res = {
                    let st = ctx.state.borrow();
                    let own_tag = st
                        .live
                        .user_tag
                        .clone()
                        .or_else(|| st.settings.current_user_tag());
                    build_shareable_pair_link(&st.live, own_tag.as_deref())
                };
                match link_res {
                    Ok(uri) => {
                        let ok = write_sensitive_clipboard_text_safe(&uri);
                        let mut st = ctx.state.borrow_mut();
                        st.qr_feedback = if ok {
                            tr("Link di accesso completo copiato negli appunti!").to_owned()
                        } else {
                            tr("Errore copia negli appunti.").to_owned()
                        };
                        st.qr_feedback_is_err = !ok;
                    }
                    Err(err) => {
                        let mut st = ctx.state.borrow_mut();
                        st.qr_feedback = err;
                        st.qr_feedback_is_err = true;
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::ConnectUniversalInput => {
                let query = ctx.state.borrow().search_query.clone();
                if launch_universal_target_viewer(hwnd, ctx, &query) {
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    set_home_feedback(
                        ctx,
                        tr("Link o codice di accesso non riconosciuto.").to_owned(),
                        true,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::AcceptCloudFriendAlways(idx) => {
                let maybe_req = ctx.state.borrow().pending_cloud_requests.get(idx).cloned();
                if let Some(req) = maybe_req {
                    spawn_background_cloud_friend_response(
                        hwnd,
                        ctx,
                        req,
                        true,
                        FriendAccess::Unattended,
                    );
                }
            }
            DashboardHit::AcceptCloudFriendAsk(idx) => {
                let maybe_req = ctx.state.borrow().pending_cloud_requests.get(idx).cloned();
                if let Some(req) = maybe_req {
                    spawn_background_cloud_friend_response(
                        hwnd,
                        ctx,
                        req,
                        true,
                        FriendAccess::AskApproval,
                    );
                }
            }
            DashboardHit::DenyCloudFriend(idx) => {
                let maybe_req = ctx.state.borrow().pending_cloud_requests.get(idx).cloned();
                if let Some(req) = maybe_req {
                    spawn_background_cloud_friend_response(
                        hwnd,
                        ctx,
                        req,
                        false,
                        FriendAccess::AskApproval,
                    );
                }
            }
            DashboardHit::CloudAddFriend(idx) => {
                let maybe_peer = ctx.state.borrow().cloud_search_results.get(idx).cloned();
                if let Some(peer) = maybe_peer {
                    spawn_background_friend_request(hwnd, ctx, peer.user_tag);
                }
            }
            DashboardHit::NavSelect(view) => {
                set_active_view(hwnd, ctx, view);
            }
            DashboardHit::NavClipboard => {
                set_active_view(hwnd, ctx, NavView::Clipboard);
            }
            DashboardHit::SidebarActiveDevice => {
                set_active_view(hwnd, ctx, NavView::Home);
            }
            DashboardHit::ActiveHeroSendFiles => {
                let target_combo = current_active_client_name(ctx).and_then(|active_name| {
                    let st = ctx.state.borrow();
                    st.combo_items
                        .iter()
                        .find(|item| match item {
                            ComboEntry::RemoteFriend { entry, .. } => {
                                peer_name_matches_active(&active_name, &entry.name)
                            }
                            ComboEntry::DiscoveredPeer(p) => {
                                peer_name_matches_active(&active_name, &p.name)
                            }
                            ComboEntry::TailscalePeer(p) => {
                                peer_name_matches_active(&active_name, &p.name)
                            }
                            ComboEntry::LocalInvite { .. } => false,
                        })
                        .cloned()
                });
                if let Some(combo_snapshot) = target_combo {
                    if !ctx.file_picker_in_flight.swap(true, Ordering::AcqRel) {
                        let picker_flag = Arc::clone(&ctx.file_picker_in_flight);
                        let picker_slot = Arc::clone(&ctx.card_picker_result);
                        let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
                        let hwnd_raw = hwnd.0 as isize;
                        let spawned = std::thread::Builder::new()
                            .name("velox-hero-file-picker".to_owned())
                            .spawn(move || {
                                let picked =
                                    velox_client_windows::file_dialog::pick_files_to_send(
                                        HWND::default(),
                                    );
                                if !picked.is_empty() {
                                    if let Ok(mut slot) = picker_slot.lock() {
                                        *slot = Some((combo_snapshot, picked));
                                    }
                                    let _ = post_message_if_alive(
                                        &hwnd_slot,
                                        hwnd_raw,
                                        WM_VELOX_CARD_FILES_PICKED,
                                    );
                                }
                                picker_flag.store(false, Ordering::Release);
                            });
                        if spawned.is_err() {
                            ctx.file_picker_in_flight.store(false, Ordering::Release);
                        }
                    }
                } else {
                    set_home_feedback(
                        ctx,
                        tr("Nessun dispositivo connesso a questo PC.").to_owned(),
                        true,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::ActiveHeroOpenDrop => {
                set_active_view(hwnd, ctx, NavView::Drop);
                focus_drop_input_edit(hwnd, ctx);
            }
            DashboardHit::PhoneQuickRing => {
                let next_ring = {
                    let mut st = ctx.state.borrow_mut();
                    let next = !st.phone_ringing_local;
                    st.phone_ringing_local = next;
                    st.phone_ringing_since = next.then(Instant::now);
                    next
                };
                if next_ring {
                    dispatch_phone_quick_action(
                        hwnd,
                        ctx,
                        AetherPhoneAction::RingPhone,
                        tr("Squillo inviato al telefono").to_owned(),
                    );
                } else {
                    dispatch_phone_quick_action(
                        hwnd,
                        ctx,
                        AetherPhoneAction::StopRing,
                        tr("Squillo interrotto").to_owned(),
                    );
                }
            }
            DashboardHit::PhoneQuickDnd => {
                let next_dnd = {
                    let mut st = ctx.state.borrow_mut();
                    let next = !st.phone_state.as_ref().is_some_and(|p| p.dnd_enabled);
                    if let Some(ref mut ps) = st.phone_state {
                        ps.dnd_enabled = next;
                    }
                    next
                };
                dispatch_phone_quick_action(
                    hwnd,
                    ctx,
                    AetherPhoneAction::SetDnd { enabled: next_dnd },
                    if next_dnd {
                        tr("Non disturbare attivato sul telefono").to_owned()
                    } else {
                        tr("Non disturbare disattivato sul telefono").to_owned()
                    },
                );
            }
            DashboardHit::PhoneQuickTorch => {
                let next_torch = {
                    let mut st = ctx.state.borrow_mut();
                    let next = !st.phone_state.as_ref().is_some_and(|p| p.torch_on);
                    if let Some(ref mut ps) = st.phone_state {
                        ps.torch_on = next;
                    }
                    next
                };
                dispatch_phone_quick_action(
                    hwnd,
                    ctx,
                    AetherPhoneAction::SetTorch {
                        enabled: next_torch,
                    },
                    if next_torch {
                        tr("Torcia accesa sul telefono").to_owned()
                    } else {
                        tr("Torcia spenta sul telefono").to_owned()
                    },
                );
            }
            DashboardHit::PhoneQuickRingerCycle => {
                let next_mode = {
                    let mut st = ctx.state.borrow_mut();
                    let cur = st
                        .phone_state
                        .as_ref()
                        .map(|p| p.ringer_mode)
                        .unwrap_or(AetherRingerMode::Normal);
                    let next = match cur {
                        AetherRingerMode::Normal => AetherRingerMode::Vibrate,
                        AetherRingerMode::Vibrate => AetherRingerMode::Silent,
                        AetherRingerMode::Silent => AetherRingerMode::Normal,
                    };
                    if let Some(ref mut ps) = st.phone_state {
                        ps.ringer_mode = next;
                    }
                    next
                };
                let msg = match next_mode {
                    AetherRingerMode::Normal => tr("Suoneria telefono: Normale"),
                    AetherRingerMode::Vibrate => tr("Suoneria telefono: Vibrazione"),
                    AetherRingerMode::Silent => tr("Suoneria telefono: Silenzioso"),
                };
                dispatch_phone_quick_action(
                    hwnd,
                    ctx,
                    AetherPhoneAction::SetRingerMode { mode: next_mode },
                    msg.to_owned(),
                );
            }
            DashboardHit::MediaPrev => {
                let _ = crate::inject_remote_media_action(RemoteMediaAction::PrevTrack);
            }
            DashboardHit::MediaPlayPause => {
                let _ = crate::inject_remote_media_action(RemoteMediaAction::PlayPause);
            }
            DashboardHit::MediaNext => {
                let _ = crate::inject_remote_media_action(RemoteMediaAction::NextTrack);
            }
            DashboardHit::ActivityFilterSelect(filter) => {
                {
                    let mut st = ctx.state.borrow_mut();
                    st.activity_filter = filter;
                    st.activity_scroll_y = 0.0;
                }
                clamp_dashboard_scrolls(ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::ActivityFocusSearch => {
                focus_activity_search_edit(hwnd, ctx);
            }
            DashboardHit::ActivityClearSearch => {
                {
                    let mut st = ctx.state.borrow_mut();
                    st.suppress_activity_search_change = true;
                    st.activity_query.clear();
                    st.activity_scroll_y = 0.0;
                }
                set_window_text(ctx.edit_activity_search, "");
                ctx.state.borrow_mut().suppress_activity_search_change = false;
                clamp_dashboard_scrolls(ctx);
                sync_dashboard_edit_visibility(hwnd, ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::ActivityCopyItem(idx) => {
                let payload_opt = {
                    let st = ctx.state.borrow();
                    let feed = build_unified_activity_feed(&st);
                    feed.filter(st.activity_filter.to_kind(), &st.activity_query)
                        .get(idx)
                        .and_then(|item| item.copy_payload.clone())
                };
                if let Some(payload) = payload_opt {
                    let ok = write_local_clipboard_text_safe(&payload);
                    let mut st = ctx.state.borrow_mut();
                    if ok {
                        st.last_self_copied_clip =
                            Some((payload, Instant::now() + Duration::from_secs(2)));
                    }
                    st.activity_feedback = if ok {
                        tr("Copiato negli appunti").to_owned()
                    } else {
                        tr("Errore copia negli appunti.").to_owned()
                    };
                    st.activity_feedback_is_err = !ok;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::DropFocusInput => {
                focus_drop_input_edit(hwnd, ctx);
            }
            DashboardHit::DropAttachFile => {
                if !ctx.file_picker_in_flight.swap(true, Ordering::AcqRel) {
                    let picker_flag = Arc::clone(&ctx.file_picker_in_flight);
                    let picker_slot = Arc::clone(&ctx.drop_picker_result);
                    let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
                    let hwnd_raw = hwnd.0 as isize;
                    let spawned = std::thread::Builder::new()
                        .name("velox-drop-file-picker".to_owned())
                        .spawn(move || {
                            let picked =
                                velox_client_windows::file_dialog::pick_files_to_send(
                                    HWND::default(),
                                );
                            if !picked.is_empty() {
                                if let Ok(mut slot) = picker_slot.lock() {
                                    *slot = Some(picked);
                                }
                                let _ = post_message_if_alive(
                                    &hwnd_slot,
                                    hwnd_raw,
                                    WM_VELOX_DROP_FILES_PICKED,
                                );
                            }
                            picker_flag.store(false, Ordering::Release);
                        });
                    if spawned.is_err() {
                        ctx.file_picker_in_flight.store(false, Ordering::Release);
                    }
                }
            }
            DashboardHit::DropSend => {
                let raw_text = read_window_text(ctx.edit_drop_input);
                let trimmed = raw_text.trim();
                if trimmed.is_empty() {
                    return;
                }
                let (kind, clean_text) = if let Ok(safe_url) = validate_safe_http_url(trimmed) {
                    (AetherDropKind::Link, safe_url)
                } else {
                    (AetherDropKind::Text, raw_text)
                };
                {
                    let mut st = ctx.state.borrow_mut();
                    st.suppress_drop_input_change = true;
                    st.drop_input_text.clear();
                }
                set_window_text(ctx.edit_drop_input, "");
                ctx.state.borrow_mut().suppress_drop_input_change = false;
                send_drop_message_from_ui(hwnd, ctx, kind, clean_text, None, None);
                sync_dashboard_edit_visibility(hwnd, ctx);
            }
            DashboardHit::DropCopyEntry(idx) => {
                let text_opt = {
                    let st = ctx.state.borrow();
                    st.drop_store.entries_newest_first().get(idx).map(|e| {
                        if !e.text.trim().is_empty() {
                            e.text.clone()
                        } else {
                            e.file_name.clone().unwrap_or_default()
                        }
                    })
                };
                if let Some(txt) = text_opt.filter(|s| !s.is_empty()) {
                    let ok = write_local_clipboard_text_safe(&txt);
                    let mut st = ctx.state.borrow_mut();
                    if ok {
                        st.last_self_copied_clip =
                            Some((txt, Instant::now() + Duration::from_secs(2)));
                    }
                    st.drop_feedback = if ok {
                        tr("Copiato negli appunti").to_owned()
                    } else {
                        tr("Errore copia negli appunti.").to_owned()
                    };
                    st.drop_feedback_is_err = !ok;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::DropOpenLink(idx) => {
                let url_opt = {
                    let st = ctx.state.borrow();
                    st.drop_store
                        .entries_newest_first()
                        .get(idx)
                        .and_then(|e| validate_safe_http_url(&e.text).ok())
                };
                if let Some(safe_url) = url_opt {
                    std::thread::spawn(move || {
                        let _ = crate::execute_remote_open_url(&safe_url);
                    });
                    let mut st = ctx.state.borrow_mut();
                    st.drop_feedback = tr("Link aperto nel browser").to_owned();
                    st.drop_feedback_is_err = false;
                } else {
                    let mut st = ctx.state.borrow_mut();
                    st.drop_feedback = tr("URL non valido o bloccato per sicurezza.").to_owned();
                    st.drop_feedback_is_err = true;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::DropClearAll => {
                let snapshot = {
                    let mut st = ctx.state.borrow_mut();
                    st.drop_store.clear();
                    st.drop_scroll_y = 0.0;
                    st.unread_drop_count = 0;
                    st.drop_feedback = tr("Cronologia Drop svuotata").to_owned();
                    st.drop_feedback_is_err = false;
                    st.drop_store.clone()
                };
                save_persistent_drop_store(&ctx.config.config_dir, &snapshot);
                ctx.state.borrow_mut().last_drop_history_stamp =
                    file_mtime_stamp(&drop_history_primary_path(&ctx.config.config_dir));
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::QrSharePickFile => {
                if !ctx.file_picker_in_flight.swap(true, Ordering::AcqRel) {
                    let picker_flag = Arc::clone(&ctx.file_picker_in_flight);
                    let picker_slot = Arc::clone(&ctx.qr_share_picker_result);
                    let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
                    let hwnd_raw = hwnd.0 as isize;
                    let spawned = std::thread::Builder::new()
                        .name("velox-qr-share-picker".to_owned())
                        .spawn(move || {
                            let picked =
                                velox_client_windows::file_dialog::pick_files_to_send(
                                    HWND::default(),
                                );
                            if let Some(first) = picked.into_iter().next() {
                                if let Ok(mut slot) = picker_slot.lock() {
                                    *slot = Some(first);
                                }
                                let _ = post_message_if_alive(
                                    &hwnd_slot,
                                    hwnd_raw,
                                    WM_VELOX_QR_SHARE_FILE_PICKED,
                                );
                            }
                            picker_flag.store(false, Ordering::Release);
                        });
                    if spawned.is_err() {
                        ctx.file_picker_in_flight.store(false, Ordering::Release);
                    }
                }
            }
            DashboardHit::QrShareClipboard => {
                if let Some(text) = read_local_clipboard_text_safe() {
                    if is_sensitive_velox_clipboard_text(&text) {
                        let mut st = ctx.state.borrow_mut();
                        st.qr_feedback =
                            tr("Contenuto sensibile protetto: non condivisibile via QR.").to_owned();
                        st.qr_feedback_is_err = true;
                        let _ = InvalidateRect(hwnd, None, false);
                    } else {
                        let title = tr("Appunti condivisi").to_owned();
                        match QrSharePayload::text(&title, text) {
                            Ok(payload) => {
                                spawn_qr_share_session(hwnd, ctx, payload, title, false);
                            }
                            Err(err) => {
                                let mut st = ctx.state.borrow_mut();
                                st.qr_feedback = pick(
                                    format!("Appunti non condivisibili: {err}"),
                                    format!("Clipboard cannot be shared: {err}"),
                                );
                                st.qr_feedback_is_err = true;
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                } else {
                    let mut st = ctx.state.borrow_mut();
                    st.qr_feedback = tr("Gli appunti sono vuoti o protetti.").to_owned();
                    st.qr_feedback_is_err = true;
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::QrShareCopyUrl => {
                let url_opt = ctx
                    .state
                    .borrow()
                    .active_qr_share
                    .as_ref()
                    .map(|h| h.session.url.clone());
                if let Some(url) = url_opt {
                    let ok = write_local_clipboard_text_safe(&url);
                    let mut st = ctx.state.borrow_mut();
                    st.qr_feedback = if ok {
                        tr("Link QR copiato negli appunti!").to_owned()
                    } else {
                        tr("Errore copia negli appunti.").to_owned()
                    };
                    st.qr_feedback_is_err = !ok;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::QrShareStop => {
                stop_active_qr_share(ctx);
                {
                    let mut st = ctx.state.borrow_mut();
                    st.qr_feedback = tr("Condivisione QR fermata.").to_owned();
                    st.qr_feedback_is_err = false;
                }
                clamp_dashboard_scrolls(ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::WebPortalToggle => {
                let is_active = ctx.state.borrow().active_web_portal.is_some();
                if is_active {
                    stop_active_web_portal(ctx);
                    {
                        let mut st = ctx.state.borrow_mut();
                        st.web_portal_error = None;
                        st.web_portal_last_clients = 0;
                        st.qr_feedback = tr("Velox Web fermato.").to_owned();
                        st.qr_feedback_is_err = false;
                    }
                    clamp_dashboard_scrolls(ctx);
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    spawn_web_portal_session(hwnd, ctx);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::WebPortalCopyLink => {
                let url_opt = ctx
                    .state
                    .borrow()
                    .active_web_portal
                    .as_ref()
                    .map(|wp| wp.pair_url());
                if let Some(url) = url_opt {
                    let ok = write_sensitive_clipboard_text_safe(&url);
                    let mut st = ctx.state.borrow_mut();
                    st.qr_feedback = if ok {
                        tr("Link Velox Web copiato negli appunti").to_owned()
                    } else {
                        tr("Errore copia negli appunti.").to_owned()
                    };
                    st.qr_feedback_is_err = !ok;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::WebPortalCopyCode => {
                let code_opt = ctx
                    .state
                    .borrow()
                    .active_web_portal
                    .as_ref()
                    .map(|wp| wp.pair_code().to_owned());
                if let Some(code) = code_opt {
                    let ok = write_sensitive_clipboard_text_safe(&code);
                    let mut st = ctx.state.borrow_mut();
                    st.qr_feedback = if ok {
                        tr("Codice Velox Web copiato negli appunti").to_owned()
                    } else {
                        tr("Errore copia negli appunti.").to_owned()
                    };
                    st.qr_feedback_is_err = !ok;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::PhoneSubTabSelect(tab) => {
                let need_fetch = {
                    let mut st = ctx.state.borrow_mut();
                    st.phone_sub_tab = tab;
                    st.hovered = None;
                    st.pressed = None;
                    let pd = st.phone_data_state.as_ref();
                    match tab {
                        PhoneSubTab::Photos => pd
                            .is_none_or(|d| d.photos.is_empty() && !d.photos_permission_missing)
                            .then_some(AetherPhoneDataPayload::RequestPhotoList {
                                album: None,
                                offset: 0,
                                limit: 24,
                            }),
                        PhoneSubTab::Messages => pd
                            .is_none_or(|d| d.sms_threads.is_empty() && !d.sms_permission_missing)
                            .then_some(AetherPhoneDataPayload::RequestSmsThreads { limit: 20 }),
                        PhoneSubTab::Contacts => pd
                            .is_none_or(|d| d.contacts.is_empty() && !d.contacts_permission_missing)
                            .then_some(AetherPhoneDataPayload::RequestContacts {
                                query: String::new(),
                                limit: 50,
                            }),
                    }
                };
                let phone_connected = {
                    let active_name = current_active_client_name(ctx);
                    let st = ctx.state.borrow();
                    has_active_phone_controls(&st, active_name.as_deref())
                };
                if phone_connected {
                    if let Some(payload) = need_fetch {
                        let _ = send_phone_data_req_from_ui(ctx, payload);
                    }
                }
                clamp_dashboard_scrolls(ctx);
                sync_dashboard_edit_visibility(hwnd, ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::PhoneRefresh => {
                let phone_connected = {
                    let active_name = current_active_client_name(ctx);
                    let st = ctx.state.borrow();
                    has_active_phone_controls(&st, active_name.as_deref())
                };
                if !phone_connected {
                    sync_live_status_from_sources(ctx);
                    refresh_qr_codes_cached(ctx, false);
                    let has_qr = ctx.state.borrow().phone_link_qr_code.is_some();
                    set_active_view_feedback(
                        ctx,
                        if has_qr {
                            tr("QR di collegamento aggiornato.").to_owned()
                        } else {
                            tr("Nessun telefono collegato al momento.").to_owned()
                        },
                        !has_qr,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                    return;
                }
                let tab = ctx.state.borrow().phone_sub_tab;
                if tab == PhoneSubTab::Photos {
                    if let Ok(mut d2d) = ctx.d2d.try_borrow_mut() {
                        if let Some(ref mut renderer) = *d2d {
                            renderer.clear_photo_bitmap_cache();
                        }
                    }
                }
                let payload = match tab {
                    PhoneSubTab::Photos => AetherPhoneDataPayload::RequestPhotoList {
                        album: None,
                        offset: 0,
                        limit: 24,
                    },
                    PhoneSubTab::Messages => AetherPhoneDataPayload::RequestSmsThreads { limit: 20 },
                    PhoneSubTab::Contacts => AetherPhoneDataPayload::RequestContacts {
                        query: String::new(),
                        limit: 50,
                    },
                };
                match send_phone_data_req_from_ui(ctx, payload) {
                    Ok(()) => set_active_view_feedback(
                        ctx,
                        tr("Aggiornamento dati telefono richiesto…").to_owned(),
                        false,
                    ),
                    Err(err) => set_active_view_feedback(ctx, err, true),
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::PhoneSavePhoto(idx) => {
                let photo_id = ctx
                    .state
                    .borrow()
                    .phone_data_state
                    .as_ref()
                    .and_then(|pd| pd.photos.get(idx))
                    .map(|p| p.photo_id.clone());
                if let Some(pid) = photo_id {
                    match send_phone_data_req_from_ui(
                        ctx,
                        AetherPhoneDataPayload::RequestPhotoFull { photo_id: pid },
                    ) {
                        Ok(()) => set_active_view_feedback(
                            ctx,
                            tr("Download foto richiesto dal telefono…").to_owned(),
                            false,
                        ),
                        Err(err) => set_active_view_feedback(ctx, err, true),
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::PhoneBackupNewPhotos => {
                let unsaved: Vec<String> = {
                    let st = ctx.state.borrow();
                    if let Some(ref pd) = st.phone_data_state {
                        pd.photos
                            .iter()
                            .filter(|p| !pd.saved_photo_ids.iter().any(|s| s == &p.photo_id))
                            .map(|p| p.photo_id.clone())
                            .collect()
                    } else {
                        Vec::new()
                    }
                };
                if unsaved.is_empty() {
                    set_active_view_feedback(
                        ctx,
                        tr("Tutte le foto visibili sono già state salvate.").to_owned(),
                        false,
                    );
                } else {
                    let first = unsaved[0].clone();
                    let rest = unsaved[1..].to_vec();
                    let total = unsaved.len();
                    {
                        let mut st = ctx.state.borrow_mut();
                        st.phone_backup_active_id = Some(first.clone());
                        st.phone_backup_queue = rest;
                        st.phone_feedback = pick(
                            format!("Backup sequenziale avviato ({total} foto)…"),
                            format!("Sequential backup started ({total} photos)…"),
                        );
                        st.phone_feedback_is_err = false;
                    }
                    let _ = send_phone_data_req_from_ui(
                        ctx,
                        AetherPhoneDataPayload::RequestPhotoFull { photo_id: first },
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::PhoneTakeRemotePhoto => {
                match send_phone_data_req_from_ui(
                    ctx,
                    AetherPhoneDataPayload::TakeRemotePhoto {
                        mode: AetherRemoteCaptureMode::Photo,
                    },
                ) {
                    Ok(()) => set_active_view_feedback(
                        ctx,
                        tr("Fotocamera remota richiesta sul telefono…").to_owned(),
                        false,
                    ),
                    Err(err) => set_active_view_feedback(ctx, err, true),
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::PhoneScanDocument => {
                match send_phone_data_req_from_ui(
                    ctx,
                    AetherPhoneDataPayload::TakeRemotePhoto {
                        mode: AetherRemoteCaptureMode::DocumentScan,
                    },
                ) {
                    Ok(()) => set_active_view_feedback(
                        ctx,
                        tr("Scansione documento richiesta sul telefono…").to_owned(),
                        false,
                    ),
                    Err(err) => set_active_view_feedback(ctx, err, true),
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::PhoneSelectSmsThread(idx) => {
                {
                    let mut st = ctx.state.borrow_mut();
                    if let Some(tid) = st
                        .phone_data_state
                        .as_ref()
                        .and_then(|pd| pd.sms_threads.get(idx))
                        .map(|t| t.thread_id.clone())
                    {
                        st.phone_selected_thread_id = Some(tid);
                        st.phone_sms_messages_scroll_y = 0.0;
                    }
                }
                clamp_dashboard_scrolls(ctx);
                sync_dashboard_edit_visibility(hwnd, ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::PhoneSmsCopyMessage(idx) => {
                let body_opt = {
                    let st = ctx.state.borrow();
                    st.phone_data_state.as_ref().and_then(|pd| {
                        let thread = st
                            .phone_selected_thread_id
                            .as_deref()
                            .and_then(|sel| pd.sms_threads.iter().find(|t| t.thread_id == sel))
                            .or_else(|| pd.sms_threads.first())?;
                        thread
                            .messages
                            .get(idx)
                            .map(|m| m.body.clone())
                            .filter(|b| !b.is_empty())
                    })
                };
                if let Some(body) = body_opt {
                    let ok = write_sensitive_clipboard_text_safe(&body);
                    set_active_view_feedback(
                        ctx,
                        if ok {
                            pick(
                                "Messaggio SMS copiato negli appunti".to_owned(),
                                "SMS message copied to clipboard".to_owned(),
                            )
                        } else {
                            tr("Errore copia negli appunti.").to_owned()
                        },
                        !ok,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::PhoneSmsFocusInput => {
                focus_phone_sms_edit(hwnd, ctx);
            }
            DashboardHit::PhoneSmsSend => {
                let raw_body = read_window_text(ctx.edit_phone_sms);
                let trimmed = raw_body.trim().to_owned();
                let target_addr = {
                    let st = ctx.state.borrow();
                    st.phone_data_state.as_ref().and_then(|pd| {
                        st.phone_selected_thread_id
                            .as_deref()
                            .and_then(|sel| pd.sms_threads.iter().find(|t| t.thread_id == sel))
                            .or_else(|| pd.sms_threads.first())
                            .map(|t| t.address.clone())
                    })
                };
                if trimmed.is_empty() || target_addr.is_none() {
                    set_active_view_feedback(
                        ctx,
                        tr("Seleziona una conversazione e scrivi un messaggio.").to_owned(),
                        true,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                    return;
                }
                let Some(address) = target_addr else {
                    return;
                };
                match send_phone_data_req_from_ui(
                    ctx,
                    AetherPhoneDataPayload::SendSms {
                        address,
                        body: trimmed,
                    },
                ) {
                    Ok(()) => {
                        {
                            let mut st = ctx.state.borrow_mut();
                            st.suppress_phone_sms_change = true;
                            st.phone_sms_input_text.clear();
                            st.phone_feedback = tr("SMS inviato al telefono…").to_owned();
                            st.phone_feedback_is_err = false;
                        }
                        set_window_text(ctx.edit_phone_sms, "");
                        ctx.state.borrow_mut().suppress_phone_sms_change = false;
                        sync_dashboard_edit_visibility(hwnd, ctx);
                    }
                    Err(err) => set_active_view_feedback(ctx, err, true),
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::PhoneDialContact(idx) => {
                let phone_num = ctx
                    .state
                    .borrow()
                    .phone_data_state
                    .as_ref()
                    .and_then(|pd| pd.contacts.get(idx))
                    .map(|c| c.phone_number.clone());
                if let Some(phone_number) = phone_num {
                    match send_phone_data_req_from_ui(
                        ctx,
                        AetherPhoneDataPayload::DialPhone { phone_number },
                    ) {
                        Ok(()) => set_active_view_feedback(
                            ctx,
                            tr("Chiamata avviata sul telefono").to_owned(),
                            false,
                        ),
                        Err(err) => set_active_view_feedback(ctx, err, true),
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::ClipboardSubTabClipboard => {
                {
                    let mut st = ctx.state.borrow_mut();
                    st.clipboard_sub_tab = ClipboardSubTab::Clipboard;
                    st.hovered = None;
                    st.pressed = None;
                }
                clamp_dashboard_scrolls(ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::ClipboardSubTabNotifications => {
                {
                    let mut st = ctx.state.borrow_mut();
                    st.clipboard_sub_tab = ClipboardSubTab::Notifications;
                    st.hovered = None;
                    st.pressed = None;
                }
                let (active_count, _) = current_active_clients(ctx);
                if active_count > 0 {
                    let _ = sync_aether_inboxes_session_lifecycle(ctx, active_count, true, true);
                }
                clamp_dashboard_scrolls(ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::ClearClipboardHistory => {
                {
                    let mut st = ctx.state.borrow_mut();
                    st.clipboard_history.clear();
                    st.clipboard_scroll_y = 0.0;
                    st.last_clipboard_ipc_stamp = None;
                }
                crate::service::clear_clipboard_history_ipc(&ctx.config.config_dir);
                set_clipboard_feedback(ctx, tr("Cronologia appunti svuotata").to_owned(), false);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::CopyClipboardEntry(id) => {
                let text_opt = ctx
                    .state
                    .borrow()
                    .clipboard_history
                    .get_by_id(id)
                    .map(|e| e.text.clone());
                if let Some(text) = text_opt {
                    ctx.state.borrow_mut().last_self_copied_clip =
                        Some((text.clone(), Instant::now() + Duration::from_secs(2)));
                    let ok = write_local_clipboard_text_safe(&text);
                    if !ok {
                        ctx.state.borrow_mut().last_self_copied_clip = None;
                    }
                    set_clipboard_feedback(
                        ctx,
                        if ok {
                            tr("Copiato negli appunti").to_owned()
                        } else {
                            tr("Errore copia negli appunti.").to_owned()
                        },
                        !ok,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::SendClipboardEntry(id) => {
                let (active_count, _) = current_active_clients(ctx);
                if active_count == 0 {
                    set_clipboard_feedback(
                        ctx,
                        tr("Nessun dispositivo connesso a questo PC.").to_owned(),
                        true,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                    return;
                }
                let entry_opt = {
                    let st = ctx.state.borrow();
                    st.clipboard_history
                        .get_by_id(id)
                        .map(|e| (e.text.clone(), st.live.device_name.clone()))
                };
                if let Some((text, device_name)) = entry_opt {
                    match crate::service::write_clipboard_push_request(
                        &ctx.config.config_dir,
                        &text,
                        &device_name,
                    ) {
                        Ok(()) => {
                            set_clipboard_feedback(
                                ctx,
                                tr("Inviato al dispositivo").to_owned(),
                                false,
                            );
                        }
                        Err(err) => {
                            tracing::debug!(error = %err, "write_clipboard_push_request failed");
                            set_clipboard_feedback(
                                ctx,
                                tr("Impossibile inviare l'appunto al dispositivo.").to_owned(),
                                true,
                            );
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::OpenClipboardEntryUrl(id) => {
                let text_opt = ctx
                    .state
                    .borrow()
                    .clipboard_history
                    .get_by_id(id)
                    .map(|e| e.text.clone());
                if let Some(text) = text_opt {
                    match validate_safe_http_url(&text) {
                        Ok(safe_url) => {
                            let spawned = std::thread::Builder::new()
                                .name("velox-open-url".to_owned())
                                .spawn(move || {
                                    if let Err(err) = crate::execute_remote_open_url(&safe_url) {
                                        tracing::warn!(
                                            error = %err,
                                            "execute_remote_open_url failed"
                                        );
                                    }
                                });
                            if spawned.is_ok() {
                                set_clipboard_feedback(
                                    ctx,
                                    tr("Link aperto nel browser").to_owned(),
                                    false,
                                );
                            } else {
                                set_clipboard_feedback(
                                    ctx,
                                    tr("Impossibile aprire il link.").to_owned(),
                                    true,
                                );
                            }
                        }
                        Err(_) => {
                            set_clipboard_feedback(
                                ctx,
                                tr("URL non valido o bloccato per sicurezza.").to_owned(),
                                true,
                            );
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::SendRezumeEntry(id) => {
                let (active_count, _) = current_active_clients(ctx);
                if active_count == 0 {
                    set_clipboard_feedback(
                        ctx,
                        tr("Nessun dispositivo connesso a questo PC.").to_owned(),
                        true,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                    return;
                }
                let entry_opt = {
                    let st = ctx.state.borrow();
                    st.clipboard_history
                        .get_by_id(id)
                        .map(|e| (e.text.clone(), st.live.device_name.clone()))
                };
                if let Some((text, device_name)) = entry_opt {
                    match build_ipc_rezume_item_from_clip(
                        id,
                        &text,
                        &device_name,
                        now_unix_secs_u64(),
                    ) {
                        Ok(item) => {
                            match write_rezume_push_request(&ctx.config.config_dir, &item) {
                                Ok(()) => {
                                    set_clipboard_feedback(
                                        ctx,
                                        tr("ReZume inviato al dispositivo").to_owned(),
                                        false,
                                    );
                                }
                                Err(err) => {
                                    tracing::debug!(error = %err, "write_rezume_push_request failed");
                                    set_clipboard_feedback(
                                        ctx,
                                        tr("Impossibile inviare ReZume al dispositivo.").to_owned(),
                                        true,
                                    );
                                }
                            }
                        }
                        Err(_) => {
                            set_clipboard_feedback(
                                ctx,
                                tr("Impossibile inviare ReZume al dispositivo.").to_owned(),
                                true,
                            );
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::OpenRezumeItem(idx) => {
                let item_opt = ctx.state.borrow().rezume_items.get(idx).cloned();
                if let Some(item) = item_opt {
                    let handoff = velox_core::protocol::AetherRezumeHandoff {
                        schema_version: AETHER_CONTROL_SCHEMA_VERSION,
                        handoff_id: item.handoff_id,
                        kind: item.kind,
                        title: item.title,
                        payload: item.payload.clone(),
                        position_secs: item.position_secs,
                        source_device: item.source_device,
                    };
                    let safe_url_opt = crate::build_rezume_open_url(&handoff)
                        .or_else(|| validate_safe_http_url(&item.payload).ok());
                    match safe_url_opt {
                        Some(safe_url) => {
                            let spawned = std::thread::Builder::new()
                                .name("velox-rezume-open-url".to_owned())
                                .spawn(move || {
                                    if let Err(err) = crate::execute_remote_open_url(&safe_url) {
                                        tracing::warn!(
                                            error = %err,
                                            "execute_remote_open_url (ReZume) failed"
                                        );
                                    }
                                });
                            if spawned.is_ok() {
                                set_clipboard_feedback(
                                    ctx,
                                    tr("Link aperto nel browser").to_owned(),
                                    false,
                                );
                            } else {
                                set_clipboard_feedback(
                                    ctx,
                                    tr("Impossibile aprire il link.").to_owned(),
                                    true,
                                );
                            }
                        }
                        None => {
                            set_clipboard_feedback(
                                ctx,
                                tr("URL non valido o bloccato per sicurezza.").to_owned(),
                                true,
                            );
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::CopyRezumeItem(idx) => {
                let payload_opt = ctx
                    .state
                    .borrow()
                    .rezume_items
                    .get(idx)
                    .map(|item| item.payload.clone());
                if let Some(payload) = payload_opt {
                    ctx.state.borrow_mut().last_self_copied_clip =
                        Some((payload.clone(), Instant::now() + Duration::from_secs(2)));
                    let ok = write_local_clipboard_text_safe(&payload);
                    if !ok {
                        ctx.state.borrow_mut().last_self_copied_clip = None;
                    }
                    set_clipboard_feedback(
                        ctx,
                        if ok {
                            tr("Copiato negli appunti").to_owned()
                        } else {
                            tr("Errore copia negli appunti.").to_owned()
                        },
                        !ok,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::ReplyNotification(idx) => {
                let (active_count, _) = current_active_clients(ctx);
                if active_count == 0 {
                    set_clipboard_feedback(
                        ctx,
                        tr("Nessun dispositivo connesso a questo PC.").to_owned(),
                        true,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                    return;
                }
                let notif_opt = ctx
                    .state
                    .borrow()
                    .bridged_notifications
                    .get(idx)
                    .map(|n| (n.notification_id.clone(), n.app_name.clone(), n.title.clone()));
                if let Some((notification_id, app_name, title)) = notif_opt {
                    let gdi_ref = ctx.gdi.borrow();
                    let reply_outcome = run_child_modal(
                        hwnd,
                        ctx,
                        ModalDialogParams {
                            parent: hwnd,
                            hinstance: ctx.hinstance,
                            dpi: ctx.dpi.get(),
                            gdi: &gdi_ref,
                            kind: ModalKind::QuickReplyNotification {
                                notification_id,
                                app_name,
                                title,
                            },
                            default_primary: "",
                            default_secondary: "",
                            focus_secondary: false,
                            own_tag: None,
                            pairing_pin: String::new(),
                            primary_link: String::new(),
                            on_signaling_saved: None,
                            on_access_key_saved: None,
                        },
                    );
                    drop(gdi_ref);
                    if let Some(ModalOutcome::QuickReplySubmitted {
                        notification_id,
                        reply_text,
                    }) = reply_outcome
                    {
                        let (still_active, _) = current_active_clients(ctx);
                        if still_active == 0 {
                            set_clipboard_feedback(
                                ctx,
                                tr("Nessun dispositivo connesso a questo PC.").to_owned(),
                                true,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                            return;
                        }
                        let action = IpcNotificationAction {
                            notification_id,
                            dismiss: false,
                            reply_text: Some(reply_text),
                        };
                        match write_notification_action_request(&ctx.config.config_dir, &action) {
                            Ok(()) => {
                                set_clipboard_feedback(
                                    ctx,
                                    tr("Risposta inviata al telefono").to_owned(),
                                    false,
                                );
                            }
                            Err(err) => {
                                tracing::debug!(
                                    error = %err,
                                    "write_notification_action_request (reply) failed"
                                );
                                set_clipboard_feedback(
                                    ctx,
                                    tr("Impossibile inviare la risposta al telefono.").to_owned(),
                                    true,
                                );
                            }
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            DashboardHit::DismissNotification(idx) => {
                let dismissed_id = {
                    let mut st = ctx.state.borrow_mut();
                    if idx < st.bridged_notifications.len() {
                        let removed = st.bridged_notifications.remove(idx);
                        st.dismissed_notification_ids
                            .insert(removed.notification_id.clone());
                        Some(removed.notification_id)
                    } else {
                        None
                    }
                };
                if let Some(notification_id) = dismissed_id {
                    clamp_dashboard_scrolls(ctx);
                    let action = IpcNotificationAction {
                        notification_id,
                        dismiss: true,
                        reply_text: None,
                    };
                    if let Err(err) =
                        write_notification_action_request(&ctx.config.config_dir, &action)
                    {
                        tracing::debug!(
                            error = %err,
                            "write_notification_action_request (dismiss) failed"
                        );
                    }
                    set_clipboard_feedback(ctx, tr("Notifica ignorata").to_owned(), false);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::MuteNotificationApp(idx) => {
                let target_app = {
                    let st = ctx.state.borrow();
                    st.bridged_notifications
                        .get(idx)
                        .map(|n| n.app_name.clone())
                        .filter(|s| !s.trim().is_empty())
                };
                if let Some(app_name) = target_app {
                    let mut now_muted = false;
                    let saved = apply_and_save_setting(hwnd, ctx, false, |s| {
                        now_muted = s.toggle_muted_notification_app(&app_name);
                    });
                    if saved {
                        let msg = if now_muted {
                            pick(
                                format!("Notifiche di {app_name} silenziate"),
                                format!("Muted notifications from {app_name}"),
                            )
                        } else {
                            pick(
                                format!("Notifiche di {app_name} riattivate"),
                                format!("Unmuted notifications from {app_name}"),
                            )
                        };
                        set_clipboard_feedback(ctx, msg, false);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            DashboardHit::CancelCardTransfer(idx) => {
                let matched_key = {
                    let st = ctx.state.borrow();
                    let by_combo = st
                        .combo_items
                        .get(idx)
                        .map(card_transfer_key_for_combo)
                        .filter(|k| st.card_transfers.contains_key(k));
                    by_combo.or_else(|| {
                        let name = match st.combo_items.get(idx) {
                            Some(ComboEntry::RemoteFriend { entry, .. })
                            | Some(ComboEntry::LocalInvite { entry }) => Some(entry.name.as_str()),
                            Some(ComboEntry::DiscoveredPeer(p)) => Some(p.name.as_str()),
                            Some(ComboEntry::TailscalePeer(p)) => Some(p.name.as_str()),
                            None => None,
                        }?;
                        let k = card_transfer_key_for_name(name);
                        st.card_transfers.contains_key(&k).then_some(k)
                    })
                };
                if let Some(key) = matched_key {
                    let is_ipc = {
                        let mut st = ctx.state.borrow_mut();
                        let ipc = if let Some(tx) = st.card_transfers.get_mut(&key) {
                            tx.vm.detail = tr("Annullamento…").to_owned();
                            tx.is_ipc_host_push
                        } else {
                            false
                        };
                        if ipc {
                            st.ipc_file_push_cancel_at = Some(Instant::now());
                        }
                        ipc
                    };
                    if is_ipc {
                        crate::service::signal_host_file_push_cancel();
                    } else if let Ok(map) = ctx.card_transfer_cancels.lock() {
                        if let Some(flag) = map.get(&key) {
                            flag.store(true, Ordering::SeqCst);
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::FocusSearch => {
                focus_search_edit(hwnd, ctx);
            }
            DashboardHit::EmptyFindFriend => {
                if ctx.state.borrow().active_view != NavView::Home {
                    set_active_view(hwnd, ctx, NavView::Home);
                }
                focus_search_edit(hwnd, ctx);
            }
            DashboardHit::ClearSearch => {
                let _ = KillTimer(hwnd, TIMER_CLOUD_SEARCH_ID);
                {
                    let mut st = ctx.state.borrow_mut();
                    st.suppress_search_change = true;
                    st.search_query.clear();
                    st.cloud_search_results.clear();
                    st.cloud_search_loading = false;
                    st.grid_scroll_y = 0.0;
                }
                set_window_text(ctx.edit_search, "");
                ctx.state.borrow_mut().suppress_search_change = false;
                rebuild_combo_from_store(ctx);
                sync_dashboard_edit_visibility(hwnd, ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::RenameThisPc => {
                sync_live_status_from_sources(ctx);
                let current_name = ctx.state.borrow().live.device_name.clone();
                let gdi_ref = ctx.gdi.borrow();
                let rename_outcome = run_child_modal(
                    hwnd,
                    ctx,
                    ModalDialogParams {
                        parent: hwnd,
                        hinstance: ctx.hinstance,
                        dpi: ctx.dpi.get(),
                        gdi: &gdi_ref,
                        kind: ModalKind::RenameDevice,
                        default_primary: &current_name,
                        default_secondary: "",
                        focus_secondary: false,
                        own_tag: None,
                        pairing_pin: String::new(),
                        primary_link: String::new(),
                        on_signaling_saved: None,
                        on_access_key_saved: None,
                    },
                );
                drop(gdi_ref);
                if let Some(ModalOutcome::DeviceRenamed(clean_name)) = rename_outcome {
                    let saved = apply_and_save_setting(hwnd, ctx, true, |s| {
                        s.device_name = clean_name.clone();
                    });
                    if saved {
                        let effective = ctx
                            .state
                            .borrow()
                            .settings
                            .effective_device_name(&ctx.config.host_name);
                        if let Ok(mut slot) = ctx.config.active_device_name.write() {
                            *slot = effective.clone();
                        }
                        {
                            let mut st = ctx.state.borrow_mut();
                            st.live.device_name = effective.clone();
                            st.edited_name_guard =
                                Some((effective.clone(), Instant::now() + Duration::from_secs(3)));
                        }
                        set_active_view_feedback(
                            ctx,
                            pick(
                                format!("PC rinominato in \"{effective}\"."),
                                format!("PC renamed to \"{effective}\"."),
                            ),
                            false,
                        );
                    } else {
                        let err_msg = ctx.state.borrow().settings_feedback.clone();
                        set_active_view_feedback(ctx, err_msg, true);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::ToggleAcceptingConnections => {
                let next_val = !ctx.state.borrow().live.host_accepting_connections;
                let saved = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.host_accepting_connections = next_val;
                });
                if saved {
                    if let Some(ref cb) = ctx.config.on_accepting_connections_changed {
                        cb(next_val);
                    }
                    {
                        let mut st = ctx.state.borrow_mut();
                        st.live.host_accepting_connections = next_val;
                        st.edited_accepting_guard =
                            Some((next_val, Instant::now() + Duration::from_secs(3)));
                        st.anim.set_toggle_ready(next_val, Instant::now());
                    }
                    ensure_ui_anim_timer(hwnd, ctx);
                    update_tray_tooltip(hwnd, next_val);
                    set_active_view_feedback(
                        ctx,
                        if next_val {
                            tr("Dispositivo pronto e visibile").to_owned()
                        } else {
                            tr("Condivisione in pausa").to_owned()
                        },
                        false,
                    );
                } else {
                    let err_msg = ctx.state.borrow().settings_feedback.clone();
                    set_active_view_feedback(ctx, err_msg, true);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::OpenQrModal => {
                set_active_view(hwnd, ctx, NavView::Share);
            }
            DashboardHit::KickActiveClient => {
                if let Some(ref cb) = ctx.config.on_disconnect_client {
                    cb(crate::session_badge::BadgeKickMode::KickNow);
                }
                set_home_feedback(ctx, tr("Dispositivo disconnesso.").to_owned(), false);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::RefreshPeers => {
                sync_live_status_from_sources(ctx);
                spawn_background_peer_refresh(hwnd, ctx, true);
            }
            DashboardHit::CardConnect(idx) => {
                let target_item = ctx.state.borrow().combo_items.get(idx).cloned();
                if let Some(item) = target_item {
                    connect_combo_entry(hwnd, ctx, item);
                }
            }
            DashboardHit::CardDisconnect(idx) => {
                let target_info = {
                    let st = ctx.state.borrow();
                    let (cards, _) =
                        build_home_cards_and_guests_vm(&st.combo_items, &st.search_query);
                    cards
                        .into_iter()
                        .find(|c| c.index == idx)
                        .map(|c| (c.title, c.icon == DeviceIconKind::AndroidPhone))
                };
                if let Some((title, is_mobile)) = target_info {
                    if let Some(req) = resolve_card_disconnect_target(ctx, &title, is_mobile) {
                        dispatch_targeted_disconnect(hwnd, ctx, &title, req);
                    }
                }
            }
            DashboardHit::CardWake(idx) => {
                let entry_opt = {
                    let st = ctx.state.borrow();
                    match st.combo_items.get(idx) {
                        Some(ComboEntry::RemoteFriend { entry, .. }) => Some(entry.clone()),
                        _ => None,
                    }
                };
                if let Some(entry) = entry_opt {
                    wake_friend_entry(hwnd, ctx, &entry);
                }
            }
            DashboardHit::CardRemove(idx) => {
                let target_friend = {
                    let st = ctx.state.borrow();
                    match st.combo_items.get(idx) {
                        Some(ComboEntry::RemoteFriend { entry, .. })
                        | Some(ComboEntry::LocalInvite { entry }) => Some(entry.clone()),
                        _ => None,
                    }
                };
                if let Some(entry) = target_friend {
                    remove_friend_entry(hwnd, ctx, entry);
                }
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
                        set_active_view_feedback(
                            ctx,
                            tr("Controllo aggiornamenti...").to_owned(),
                            false,
                        );
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    UpdateClickAction::Ignore => {}
                }
            }
            DashboardHit::InstallOrElevateService => {
                if crate::service::is_portable_mode() {
                    set_active_view_feedback(
                        ctx,
                        pick(
                            "Non disponibile in modalità Portable".to_owned(),
                            "Unavailable in Portable mode".to_owned(),
                        ),
                        false,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                    return;
                }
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
                let Some(_guard) =
                    ModalOpenGuard::try_enter(&ctx.modal_open, &ctx.modal_open_atomic)
                else {
                    return;
                };
                LAST_ELEVATE_MS.store(now_ms, Ordering::Relaxed);

                let raw_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
                let safe_args = crate::service::filter_safe_service_args(&raw_args);
                match crate::service::launch_install_service_elevated(hwnd.0 as isize, &safe_args) {
                    Ok(()) => {
                        set_active_view_feedback(
                            ctx,
                            tr("Attivazione permessi Admin + UAC...").to_owned(),
                            false,
                        );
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
                        set_active_view_feedback(ctx, err, true);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            DashboardHit::ToggleAdvancedSettings => {
                {
                    let mut st = ctx.state.borrow_mut();
                    st.show_advanced_settings = !st.show_advanced_settings;
                    if !st.show_advanced_settings {
                        st.settings_scroll_y = 0.0;
                    }
                    st.hovered = None;
                    st.pressed = None;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingLanguage(lang) => {
                let saved = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.ui_language = lang;
                });
                if saved {
                    crate::i18n::set_ui_language(lang);
                    let drivers_line = probe_optional_drivers_status_line();
                    let accepting = {
                        let mut st = ctx.state.borrow_mut();
                        st.optional_drivers_status = drivers_line;
                        st.settings_feedback = pick(
                            "Lingua impostata: Italiano".to_owned(),
                            "Language set: English".to_owned(),
                        );
                        st.settings_feedback_is_err = false;
                        st.live.host_accepting_connections
                    };
                    update_tray_tooltip(hwnd, accepting);
                    sync_kvm_controller(hwnd, ctx);
                    push_notchie_snapshot_if_changed(ctx);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingUiTheme(mode) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.ui_theme_mode = mode;
                });
                let theme = {
                    let st = ctx.state.borrow();
                    resolve_current_theme(&st.settings, st.system_is_light)
                };
                apply_window_dark_mode_attribute(hwnd, theme.is_light);
                invalidate_visible_dashboard_edits(ctx);
                push_notchie_snapshot_if_changed(ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingUiStyle(style) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.ui_style_mode = style;
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingUiAccent(accent) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.ui_accent_color = accent;
                });
                push_notchie_snapshot_if_changed(ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingAutoStartWindows(enabled) => {
                if crate::service::is_portable_mode() {
                    set_active_view_feedback(
                        ctx,
                        pick(
                            "Non disponibile in modalità Portable".to_owned(),
                            "Unavailable in Portable mode".to_owned(),
                        ),
                        false,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                    return;
                }
                match crate::service::configure_windows_autostart(enabled) {
                    Ok(()) => {
                        let saved = apply_and_save_setting(hwnd, ctx, true, |s| {
                            s.auto_start_windows = enabled;
                        });
                        if saved {
                            let mut st = ctx.state.borrow_mut();
                            st.settings_feedback = if enabled {
                                tr("Avvio automatico con Windows attivato").to_owned()
                            } else {
                                tr("Avvio automatico con Windows disattivato").to_owned()
                            };
                            st.settings_feedback_is_err = false;
                        }
                    }
                    Err(err) => {
                        let mut st = ctx.state.borrow_mut();
                        st.settings_feedback = pick(
                            format!("Errore avvio automatico: {err}"),
                            format!("Autostart error: {err}"),
                        );
                        st.settings_feedback_is_err = true;
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingCloseToTray(close_to_tray) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.close_to_tray = close_to_tray;
                });
            }
            DashboardHit::SettingHostAudio(enabled) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.host_audio_enabled = enabled;
                });
            }
            DashboardHit::SettingAutoOtpCopy(enabled) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.auto_otp_copy = enabled;
                });
            }
            DashboardHit::SettingCallPauseMedia(enabled) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.call_pause_media = enabled;
                });
            }
            DashboardHit::SettingBatteryAlerts(enabled) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.battery_alerts_enabled = enabled;
                });
            }
            DashboardHit::SettingFollowPhoneDnd(enabled) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.follow_phone_dnd = enabled;
                });
            }
            DashboardHit::SettingExplorerContextMenu(enabled) => {
                if crate::service::is_portable_mode() {
                    set_active_view_feedback(
                        ctx,
                        pick(
                            "Non disponibile in modalità Portable".to_owned(),
                            "Unavailable in Portable mode".to_owned(),
                        ),
                        false,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                    return;
                }
                let op_res = if enabled {
                    std::env::current_exe()
                        .map_err(|e| format!("current_exe failed: {e}"))
                        .and_then(|exe| crate::service::install_explorer_context_menu(&exe))
                } else {
                    crate::service::uninstall_explorer_context_menu()
                };
                let installed_now = is_explorer_context_menu_installed();
                {
                    let mut st = ctx.state.borrow_mut();
                    st.explorer_context_menu_installed = installed_now;
                    match op_res {
                        Ok(()) => {
                            st.settings_feedback = if installed_now {
                                tr("Menu click destro Explorer attivato").to_owned()
                            } else {
                                tr("Menu click destro Explorer rimosso").to_owned()
                            };
                            st.settings_feedback_is_err = false;
                        }
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "failed to toggle Explorer context menu"
                            );
                            st.settings_feedback = pick(
                                format!("Impossibile aggiornare il menu Explorer: {err}"),
                                format!("Could not update Explorer context menu: {err}"),
                            );
                            st.settings_feedback_is_err = true;
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingNotchieEnabled(enabled) => {
                let saved = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.notchie_enabled = enabled;
                });
                if saved {
                    sync_notchie_controller(hwnd, ctx);
                    set_active_view_feedback(
                        ctx,
                        if enabled {
                            tr("Notchie attivato (Ctrl+Alt+N per espandere)").to_owned()
                        } else {
                            tr("Notchie disattivato").to_owned()
                        },
                        false,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::QualityProfile(idx) => {
                ctx.state.borrow_mut().selected_quality = idx.min(2);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::CodecSelect(idx) => {
                ctx.state.borrow_mut().selected_codec = idx.min(2);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingClientGraphicsEngine(engine) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.client_graphics_engine = engine;
                });
            }
            DashboardHit::SettingHostFps(fps) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| s.host_fps = fps);
            }
            DashboardHit::SettingClientTargetFps(target_fps) => {
                let normalized = velox_core::settings::sanitize_client_target_fps(target_fps);
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.client_target_fps = normalized;
                });
            }
            DashboardHit::SettingClientChromaMode(chroma_mode) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.client_chroma_mode = chroma_mode;
                });
            }
            DashboardHit::SettingHostPrivacyModeDefault(enabled) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.host_privacy_mode_default = enabled;
                });
            }
            DashboardHit::SettingHostBitrate(kbps) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| s.host_max_bitrate_kbps = kbps);
            }
            DashboardHit::SettingHostResolution(mode) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| s.host_resolution_mode = mode);
            }
            DashboardHit::SettingClientVsync(vsync) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| s.client_vsync = vsync);
            }
            DashboardHit::SettingFecEnabled(enabled) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.host_fec_enabled = enabled;
                    s.client_fec_enabled = enabled;
                });
            }
            DashboardHit::SettingClientWindowed(windowed) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.client_windowed_default = windowed;
                });
            }
            DashboardHit::SettingClientHud(show) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.client_show_stats_hud = show;
                });
            }
            DashboardHit::SettingClientRelativeMouse(rel) => {
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.client_relative_mouse_default = rel;
                });
            }
            DashboardHit::SettingHostAudioExclude(idx) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.host_audio_exclude_process = match idx {
                        1 => Some("discord.exe".to_owned()),
                        2 => Some("ms-teams.exe".to_owned()),
                        _ => None,
                    };
                });
            }
            DashboardHit::SettingHostAllowPublicWan(allow) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.host_allow_public_wan = allow;
                });
            }
            DashboardHit::SettingCloudSignalingEnabled(enabled) => {
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.cloud_signaling_enabled = enabled;
                });
                if !enabled {
                    let mut st = ctx.state.borrow_mut();
                    st.cloud_search_results.clear();
                    st.cloud_search_loading = false;
                }
            }
            DashboardHit::OpenManualConnectModal => {
                let last_target = load_last_target(&ctx.config.config_dir).unwrap_or_default();
                let saved_key = ctx
                    .state
                    .borrow()
                    .saved_access_key
                    .clone()
                    .unwrap_or_default();
                let gdi_ref = ctx.gdi.borrow();
                let manual_outcome = run_child_modal(
                    hwnd,
                    ctx,
                    ModalDialogParams {
                        parent: hwnd,
                        hinstance: ctx.hinstance,
                        dpi: ctx.dpi.get(),
                        gdi: &gdi_ref,
                        kind: ModalKind::ManualConnect,
                        default_primary: &last_target,
                        default_secondary: &saved_key,
                        focus_secondary: false,
                        own_tag: None,
                        pairing_pin: String::new(),
                        primary_link: String::new(),
                        on_signaling_saved: None,
                        on_access_key_saved: None,
                    },
                );
                drop(gdi_ref);
                if let Some(ModalOutcome::ManualConnect { target, pin }) = manual_outcome {
                    launch_manual_target_viewer(hwnd, ctx, &target, &pin);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::OpenPersonalKeyModal => {
                sync_live_status_from_sources(ctx);
                let (saved_key, pin, primary_link) = {
                    let st = ctx.state.borrow();
                    (
                        st.saved_access_key.clone().unwrap_or_default(),
                        st.live.pairing_code.clone(),
                        st.live
                            .tailscale_uri
                            .clone()
                            .unwrap_or_else(|| st.live.pairing_uri.clone()),
                    )
                };
                let gdi_ref = ctx.gdi.borrow();
                let key_outcome = run_child_modal(
                    hwnd,
                    ctx,
                    ModalDialogParams {
                        parent: hwnd,
                        hinstance: ctx.hinstance,
                        dpi: ctx.dpi.get(),
                        gdi: &gdi_ref,
                        kind: ModalKind::PersonalKey,
                        default_primary: &saved_key,
                        default_secondary: "",
                        focus_secondary: false,
                        own_tag: None,
                        pairing_pin: pin,
                        primary_link,
                        on_signaling_saved: None,
                        on_access_key_saved: ctx.config.on_access_key_saved.as_ref(),
                    },
                );
                drop(gdi_ref);
                if let Some(ModalOutcome::PersonalKeySaved(new_key)) = key_outcome {
                    ctx.state.borrow_mut().saved_access_key = new_key;
                    set_active_view_feedback(
                        ctx,
                        tr("Chiave Personale aggiornata.").to_owned(),
                        false,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::CopyVeloxId => {
                sync_live_status_from_sources(ctx);
                let (tag_opt, fallback_id) = {
                    let st = ctx.state.borrow();
                    (
                        st.live
                            .user_tag
                            .clone()
                            .or_else(|| st.settings.current_user_tag()),
                        st.live.velox_id.clone(),
                    )
                };
                let (to_copy, msg) = match tag_opt {
                    Some(tag) => (
                        tag.clone(),
                        pick(format!("Tag {tag} copiato!"), format!("Tag {tag} copied!")),
                    ),
                    None => (
                        fallback_id.clone(),
                        pick(
                            format!("ID {fallback_id} copiato!"),
                            format!("ID {fallback_id} copied!"),
                        ),
                    ),
                };
                let ok = write_clipboard_text(&to_copy);
                set_active_view_feedback(
                    ctx,
                    if ok {
                        msg
                    } else {
                        tr("Errore copia negli appunti.").to_owned()
                    },
                    !ok,
                );
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::EditUsername => {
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
                        .or_else(|| tag.as_deref().and_then(parse_user_tag).map(|(u, _)| u))
                        .unwrap_or_else(crate::default_windows_username);
                    (tag, name, st.live.cert_sha256.clone())
                };
                let gdi_ref = ctx.gdi.borrow();
                let username_outcome = run_child_modal(
                    hwnd,
                    ctx,
                    ModalDialogParams {
                        parent: hwnd,
                        hinstance: ctx.hinstance,
                        dpi: ctx.dpi.get(),
                        gdi: &gdi_ref,
                        kind: ModalKind::EditUsername,
                        default_primary: &current_name,
                        default_secondary: "",
                        focus_secondary: false,
                        own_tag: current_tag,
                        pairing_pin: String::new(),
                        primary_link: String::new(),
                        on_signaling_saved: None,
                        on_access_key_saved: None,
                    },
                );
                drop(gdi_ref);
                if let Some(ModalOutcome::UsernameUpdated(new_username)) = username_outcome {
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
                                    {
                                        let mut st = ctx.state.borrow_mut();
                                        st.settings = candidate;
                                        st.last_settings_stamp = file_mtime_stamp(
                                            &ctx.config.config_dir.join(SETTINGS_FILENAME),
                                        );
                                        st.last_fallback_settings_stamp =
                                            fallback.as_deref().and_then(file_mtime_stamp);
                                        st.live.user_tag = Some(new_tag.clone());
                                        st.edited_tag_guard = Some((
                                            new_tag.clone(),
                                            Instant::now() + Duration::from_secs(3),
                                        ));
                                    }
                                    set_active_view_feedback(
                                        ctx,
                                        pick(
                                            format!("Tag aggiornato: {new_tag}"),
                                            format!("Tag updated: {new_tag}"),
                                        ),
                                        false,
                                    );
                                }
                                Err(err) => set_active_view_feedback(ctx, err, true),
                            }
                        }
                        Err(err) => {
                            set_active_view_feedback(
                                ctx,
                                pick(
                                    format!("Username non valido: {err}"),
                                    format!("Invalid username: {err}"),
                                ),
                                true,
                            );
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            DashboardHit::AddFriend | DashboardHit::OpenSignalingModal => {
                let focus_sig = hit == DashboardHit::OpenSignalingModal;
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
                let clipboard_prefill = if focus_sig {
                    String::new()
                } else {
                    read_clipboard_text()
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
                        .unwrap_or_default()
                };

                let gdi_ref = ctx.gdi.borrow();
                let outcome = run_child_modal(
                    hwnd,
                    ctx,
                    ModalDialogParams {
                        parent: hwnd,
                        hinstance: ctx.hinstance,
                        dpi: ctx.dpi.get(),
                        gdi: &gdi_ref,
                        kind: ModalKind::AddFriend,
                        default_primary: &clipboard_prefill,
                        default_secondary: &current_sig,
                        focus_secondary: focus_sig,
                        own_tag,
                        pairing_pin: String::new(),
                        primary_link: String::new(),
                        on_signaling_saved: ctx.config.on_signaling_saved.as_ref(),
                        on_access_key_saved: None,
                    },
                );
                drop(gdi_ref);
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
                                rebuild_combo_from_store(ctx);
                                set_active_view_feedback(
                                    ctx,
                                    pick(
                                        format!("'{}' aggiunto ai tuoi dispositivi!", entry.name),
                                        format!("'{}' added to your devices!", entry.name),
                                    ),
                                    false,
                                );
                                spawn_background_peer_refresh(hwnd, ctx, false);
                            }
                            Err(err) => set_active_view_feedback(ctx, err, true),
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    Some(ModalOutcome::SignalingUpdated(saved)) => {
                        sync_live_status_from_sources(ctx);
                        let msg = match saved {
                            Some(s) => pick(
                                format!("Server Signaling attivo: {s}"),
                                format!("Signaling server active: {s}"),
                            ),
                            None => tr("Server Signaling rimosso.").to_owned(),
                        };
                        set_active_view_feedback(ctx, msg, false);
                        spawn_background_peer_refresh(hwnd, ctx, false);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    _ => {}
                }
            }
            DashboardHit::InviteFriend => {
                sync_live_status_from_sources(ctx);
                let (live, default_name) = {
                    let st = ctx.state.borrow();
                    let next_idx = ctx
                        .config
                        .friends_store
                        .read()
                        .map(|s| s.entries.len() + 1)
                        .unwrap_or(1);
                    (
                        st.live.clone(),
                        pick(format!("Ospite #{next_idx}"), format!("Guest #{next_idx}")),
                    )
                };
                let gdi_ref = ctx.gdi.borrow();
                let invite_outcome = run_child_modal(
                    hwnd,
                    ctx,
                    ModalDialogParams {
                        parent: hwnd,
                        hinstance: ctx.hinstance,
                        dpi: ctx.dpi.get(),
                        gdi: &gdi_ref,
                        kind: ModalKind::InviteFriend,
                        default_primary: &default_name,
                        default_secondary: "",
                        focus_secondary: false,
                        own_tag: live.user_tag.clone(),
                        pairing_pin: String::new(),
                        primary_link: String::new(),
                        on_signaling_saved: None,
                        on_access_key_saved: None,
                    },
                );
                drop(gdi_ref);
                if let Some(ModalOutcome::InviteCreated {
                    friend_name,
                    access,
                }) = invite_outcome {
                    let params = InviteBuildParams {
                        host_name: &live.device_name,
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
                            let copied = write_sensitive_clipboard_text_safe(&uri);
                            rebuild_combo_from_store(ctx);
                            set_active_view_feedback(
                                ctx,
                                if copied {
                                    pick(
                                        format!(
                                            "Codice invito per '{}' copiato negli appunti!",
                                            guest.name
                                        ),
                                        format!(
                                            "Invite code for '{}' copied to clipboard!",
                                            guest.name
                                        ),
                                    )
                                } else {
                                    pick(
                                        format!("Invito per '{}' salvato.", guest.name),
                                        format!("Invite for '{}' saved.", guest.name),
                                    )
                                },
                                !copied,
                            );
                        }
                        Err(err) => set_active_view_feedback(ctx, err, true),
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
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
                            set_active_view_feedback(
                                ctx,
                                tr("GitHub Token salvato! Controllo aggiornamenti...").to_owned(),
                                false,
                            );
                            spawn_background_update_check(hwnd, ctx, true, Duration::ZERO);
                        }
                        Ok(false) => {}
                        Err(err) => set_active_view_feedback(
                            ctx,
                            pick(format!("Errore token: {err}"), format!("Token error: {err}")),
                            true,
                        ),
                    }
                } else if crate::updater::has_github_token(&ctx.config.config_dir) {
                    match crate::updater::save_github_token(&ctx.config.config_dir, None) {
                        Ok(_) => set_active_view_feedback(
                            ctx,
                            tr("GitHub Token rimosso.").to_owned(),
                            false,
                        ),
                        Err(err) => set_active_view_feedback(
                            ctx,
                            pick(
                                format!("Errore rimozione: {err}"),
                                format!("Removal error: {err}"),
                            ),
                            true,
                        ),
                    }
                } else {
                    set_active_view_feedback(
                        ctx,
                        tr("Copia prima un PAT GitHub (ghp_/github_pat_) e clicca qui.").to_owned(),
                        true,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::CycleKvmEdge => {
                let next_edge = next_kvm_edge(ctx.state.borrow().settings.kvm_edge);
                let saved_friends = if next_edge != KvmEdge::Off {
                    ctx.config
                        .friends_store
                        .read()
                        .ok()
                        .map(|store| saved_remote_friends_sorted(&store))
                } else {
                    None
                };
                if next_edge != KvmEdge::Off {
                    ctx.state.borrow_mut().last_non_off_kvm_edge = next_edge;
                }
                let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.kvm_edge = next_edge;
                    if next_edge != KvmEdge::Off {
                        if let Some(ref friends) = saved_friends {
                            s.kvm_target_velox_id = resolve_valid_kvm_target_id(
                                s.kvm_target_velox_id.as_deref(),
                                friends,
                            );
                        }
                    }
                });
                sync_kvm_controller(hwnd, ctx);
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::CycleKvmTarget => {
                let friends = ctx
                    .config
                    .friends_store
                    .read()
                    .map(|s| saved_remote_friends_sorted(&s))
                    .unwrap_or_default();
                let current_id = ctx.state.borrow().settings.kvm_target_velox_id.clone();
                let next_id = next_kvm_target_id(current_id.as_deref(), &friends);
                if next_id.is_none() {
                    set_active_view_feedback(
                        ctx,
                        tr("Salva prima almeno un dispositivo per selezionarlo nel KVM.").to_owned(),
                        true,
                    );
                } else {
                    let _ = apply_and_save_setting(hwnd, ctx, false, |s| {
                        s.kvm_target_velox_id = next_id.clone();
                    });
                    sync_kvm_controller(hwnd, ctx);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingKvmResistanceMs(ms) => {
                let saved = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.kvm_edge_resistance_ms = ms;
                });
                if saved {
                    sync_kvm_controller(hwnd, ctx);
                    set_active_view_feedback(ctx, tr("Impostazioni KVM aggiornate.").to_owned(), false);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingKvmArrivalGuardMs(ms) => {
                let saved = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.kvm_arrival_guard_ms = ms;
                });
                if saved {
                    sync_kvm_controller(hwnd, ctx);
                    set_active_view_feedback(ctx, tr("Impostazioni KVM aggiornate.").to_owned(), false);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingKvmJumpHotkey(enabled) => {
                let saved = apply_and_save_setting(hwnd, ctx, false, |s| {
                    s.kvm_jump_hotkey_enabled = enabled;
                });
                if saved {
                    sync_kvm_controller(hwnd, ctx);
                    set_active_view_feedback(ctx, tr("Impostazioni KVM aggiornate.").to_owned(), false);
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::CycleHostMaxClients => {
                let cur = ctx.state.borrow().settings.host_max_clients;
                let next = if cur >= 4 || cur == 0 { 1 } else { cur + 1 };
                let _ = apply_and_save_setting(hwnd, ctx, true, |s| {
                    s.host_max_clients = next;
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::ConfigureRelayServer => {
                let clip_text = read_clipboard_text().unwrap_or_default();
                let candidate = velox_core::settings::sanitize_relay_server(Some(&clip_text));
                let has_existing = ctx.state.borrow().settings.relay_server.is_some();
                if let Some(valid_relay) = candidate {
                    let saved = apply_and_save_setting(hwnd, ctx, true, |s| {
                        s.relay_server = Some(valid_relay.clone());
                    });
                    if saved {
                        set_active_view_feedback(
                            ctx,
                            pick(
                                format!("Server Relay UDP impostato: {valid_relay}"),
                                format!("UDP Relay Server set: {valid_relay}"),
                            ),
                            false,
                        );
                    }
                } else if has_existing {
                    let saved = apply_and_save_setting(hwnd, ctx, true, |s| {
                        s.relay_server = None;
                    });
                    if saved {
                        set_active_view_feedback(
                            ctx,
                            tr("Server Relay UDP rimosso.").to_owned(),
                            false,
                        );
                    }
                } else {
                    set_active_view_feedback(
                        ctx,
                        tr(
                            "Copia prima un indirizzo host:porta (es. relay.esempio.com:47988) negli appunti.",
                        )
                        .to_owned(),
                        true,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::InstallVirtualDisplay => {
                // Hardcoded official HTTPS release URL; ALWAYS de-elevated to Medium Integrity via
                // Explorer's desktop token (never launches a browser as Administrator or SYSTEM).
                let opened = VIRTUAL_DISPLAY_DRIVER_RELEASE_URL.starts_with("https://")
                    && crate::execute_remote_open_url(VIRTUAL_DISPLAY_DRIVER_RELEASE_URL).is_ok();
                if opened {
                    set_active_view_feedback(
                        ctx,
                        tr("Apertura pagina Virtual Display Driver…").to_owned(),
                        false,
                    );
                } else {
                    set_active_view_feedback(
                        ctx,
                        tr("Impossibile aprire la pagina Virtual Display Driver.").to_owned(),
                        true,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::SettingsResetDefaults => {
                let defaults = VeloxSettings::default();
                let _ = crate::service::configure_windows_autostart(defaults.auto_start_windows);
                let saved = apply_and_save_setting(hwnd, ctx, true, |s| {
                    overlay_host_settings(s, &defaults);
                    overlay_client_settings(s, &defaults);
                });
                sync_kvm_controller(hwnd, ctx);
                sync_notchie_controller(hwnd, ctx);
                {
                    let mut st = ctx.state.borrow_mut();
                    st.selected_quality = 1;
                    st.selected_codec = 0;
                    if saved {
                        st.settings_feedback =
                            tr("Impostazioni ripristinate ai valori predefiniti").to_owned();
                        st.settings_feedback_is_err = false;
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            DashboardHit::ExitApp => {
                tracing::info!("Exit requested from Velox Desktop UI / tray");
                cancel_pending_approval_if_open(ctx);
                ctx.hwnd_slot.store(0, Ordering::SeqCst);
                ctx.config.shutdown.store(true, Ordering::SeqCst);
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    unsafe fn show_dashboard_window(hwnd: HWND) {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn connect_combo_entry(hwnd: HWND, ctx: &DashboardContext, item: ComboEntry) {
        match item {
            ComboEntry::RemoteFriend { entry, .. } => {
                launch_saved_friend_viewer(hwnd, ctx, &entry);
                let _ = InvalidateRect(hwnd, None, false);
            }
            ComboEntry::DiscoveredPeer(peer) => {
                spawn_background_pair_and_connect(
                    hwnd,
                    ctx,
                    peer.name,
                    peer.ip,
                    peer.lan_ip,
                    peer.mac_address,
                    peer.port,
                );
            }
            ComboEntry::TailscalePeer(peer) => {
                spawn_background_pair_and_connect(
                    hwnd,
                    ctx,
                    peer.name,
                    peer.ip,
                    None,
                    None,
                    velox_core::DEFAULT_PORT,
                );
            }
            ComboEntry::LocalInvite { .. } => {}
        }
    }

    #[derive(Debug, Clone)]
    struct WolBridgeCandidate {
        name: String,
        velox_id: String,
        friend_secret: String,
        is_windows: bool,
        cached_online: bool,
    }

    fn select_live_wol_bridges(
        candidates: &[WolBridgeCandidate],
        live_presence: Option<&HashMap<String, CloudPeerSummary>>,
    ) -> Vec<(String, String, String)> {
        if let Some(statuses) = live_presence {
            let mut scored: Vec<(u8, String, String, String)> = candidates
                .iter()
                .filter_map(|cand| {
                    let key = cand.velox_id.trim().to_ascii_uppercase();
                    let summary = statuses.get(&key)?;
                    if !(summary.inbox_online || summary.online) {
                        return None;
                    }
                    let prio = match (summary.online, cand.is_windows) {
                        (true, true) => 4u8,
                        (false, true) => 3u8,
                        (true, false) => 2u8,
                        (false, false) => 1u8,
                    };
                    Some((
                        prio,
                        cand.name.clone(),
                        key,
                        cand.friend_secret.clone(),
                    ))
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            scored.truncate(3);
            return scored
                .into_iter()
                .map(|(_, bname, bvid, bsec)| (bname, bvid, bsec))
                .collect();
        }

        // Offline/timeout fallback: reuse cached presence priority.
        let mut fallback: Vec<(u8, String, String, String)> = candidates
            .iter()
            .map(|cand| {
                let prio = match (cand.cached_online, cand.is_windows) {
                    (true, true) => 3u8,
                    (true, false) => 2u8,
                    (false, true) => 1u8,
                    (false, false) => 0u8,
                };
                (
                    prio,
                    cand.name.clone(),
                    cand.velox_id.trim().to_ascii_uppercase(),
                    cand.friend_secret.clone(),
                )
            })
            .collect();
        fallback.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let has_online = fallback.first().is_some_and(|b| b.0 >= 2);
        if has_online {
            fallback.retain(|b| b.0 >= 2);
            fallback.truncate(3);
        } else {
            fallback.truncate(2);
        }
        fallback
            .into_iter()
            .map(|(_, bname, bvid, bsec)| (bname, bvid, bsec))
            .collect()
    }

    unsafe fn wake_friend_entry(hwnd: HWND, ctx: &DashboardContext, entry: &FriendEntry) {
        let target = {
            let mut st = ctx.state.borrow_mut();
            let now = Instant::now();
            if st
                .last_wol_sent
                .is_some_and(|prev| now.saturating_duration_since(prev) < Duration::from_millis(1500))
            {
                None
            } else {
                let found = entry
                    .mac_address
                    .as_deref()
                    .and_then(velox_core::wol::normalize_mac_address)
                    .map(|mac| {
                        (
                            entry.name.clone(),
                            entry.velox_id.clone(),
                            mac,
                            entry.lan_ip.clone(),
                        )
                    });
                if let Some((name, target_vid, mac, lan_ip)) = found {
                    st.last_wol_sent = Some(now);
                    let cloud_url = st
                        .settings
                        .effective_cloud_signaling_url()
                        .map(str::to_owned);
                    let own_vid = st.live.velox_id.trim().to_ascii_uppercase();
                    let mut bridge_candidates: Vec<WolBridgeCandidate> = Vec::new();
                    if cloud_url.is_some() && !own_vid.is_empty() {
                        for item in &st.combo_items {
                            if let ComboEntry::RemoteFriend {
                                entry: cand,
                                online,
                                ..
                            } = item
                            {
                                let cand_vid = cand.velox_id.trim().to_ascii_uppercase();
                                let has_inbox_pubkey = cand
                                    .inbox_pubkey
                                    .as_deref()
                                    .is_some_and(|pk| !pk.trim().is_empty());
                                if !cand_vid.is_empty()
                                    && !cand_vid.starts_with("INV-")
                                    && !cand_vid.eq_ignore_ascii_case(&target_vid)
                                    && !cand_vid.eq_ignore_ascii_case(&own_vid)
                                    && !cand.friend_secret.trim().is_empty()
                                    && has_inbox_pubkey
                                {
                                    bridge_candidates.push(WolBridgeCandidate {
                                        name: cand.name.clone(),
                                        velox_id: cand_vid,
                                        friend_secret: cand.friend_secret.clone(),
                                        is_windows: cand.os.eq_ignore_ascii_case("windows"),
                                        cached_online: *online,
                                    });
                                }
                            }
                        }
                    }
                    Some((name, mac, lan_ip, cloud_url, own_vid, bridge_candidates))
                } else {
                    None
                }
            }
        };
        if let Some((name, mac, lan_ip, cloud_url_opt, own_vid, bridge_candidates)) = target {
            let has_bridge = cloud_url_opt.is_some() && !bridge_candidates.is_empty();
            set_home_feedback(
                ctx,
                if has_bridge {
                    pick(
                        format!("Segnale di accensione inviato a {name} (LAN + bridge remoto)..."),
                        format!("Wake signal sent to {name} (LAN + remote bridge)..."),
                    )
                } else {
                    pick(
                        format!("Segnale di accensione inviato a {name}..."),
                        format!("Wake signal sent to {name}..."),
                    )
                },
                false,
            );
            let _ = InvalidateRect(hwnd, None, false);

            let fb_arc = Arc::clone(&ctx.client_feedback);
            let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
            let hwnd_raw = hwnd.0 as isize;
            let shutdown = Arc::clone(&ctx.config.shutdown);
            let config_dir = ctx.config.config_dir.clone();
            let _ = std::thread::Builder::new()
                .name("velox-wol".to_owned())
                .spawn(move || {
                    let parsed_ip_hint = lan_ip
                        .as_deref()
                        .and_then(|raw| raw.trim().parse::<std::net::Ipv4Addr>().ok());
                    let wol_ifaces = crate::discover_local_wol_interfaces();
                    let local_res = velox_core::send_wake_on_lan_on_interfaces(
                        &mac,
                        parsed_ip_hint,
                        &wol_ifaces,
                    );

                    let mut relayed_bridge: Option<String> = None;
                    let cloud_auth = cloud_url_opt
                        .as_deref()
                        .filter(|_| !bridge_candidates.is_empty() && !own_vid.is_empty())
                        .and_then(|url| {
                            load_or_create_cloud_owner_token(&config_dir)
                                .ok()
                                .map(|tok| (url, tok))
                        });
                    if let Some((cloud_url, owner_token)) = cloud_auth {
                        let cand_ids: Vec<String> = bridge_candidates
                            .iter()
                            .map(|c| c.velox_id.clone())
                            .collect();
                        let live_presence =
                            cloud_presence(cloud_url, &own_vid, &owner_token, &cand_ids).ok();
                        let bridge_targets =
                            select_live_wol_bridges(&bridge_candidates, live_presence.as_ref());
                        let now_unix = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs());
                        let payload = CloudWolRelayPayload {
                            target_mac: mac.clone(),
                            ts_unix: now_unix,
                        };
                        for (bridge_name, bridge_vid, bridge_secret) in &bridge_targets {
                            if shutdown.load(Ordering::Relaxed) {
                                return;
                            }
                            let Ok(wol_id) = generate_cloud_id() else {
                                continue;
                            };
                            let Ok(ct) = encrypt_wol_relay_payload(
                                bridge_secret,
                                &own_vid,
                                bridge_vid,
                                &wol_id,
                                &payload,
                            ) else {
                                continue;
                            };
                            if cloud_send_wol_relay(
                                cloud_url,
                                &own_vid,
                                &owner_token,
                                &wol_id,
                                bridge_vid,
                                &ct,
                            )
                            .is_ok()
                                && relayed_bridge.is_none()
                            {
                                relayed_bridge = Some(bridge_name.clone());
                            }
                        }
                    }

                    if let Some(ref bridge_name) = relayed_bridge {
                        if let Ok(mut fb) = fb_arc.lock() {
                            fb.message = pick(
                                format!(
                                    "Wake-on-LAN inviato a {name} tramite bridge {bridge_name}."
                                ),
                                format!(
                                    "Wake-on-LAN sent to {name} via bridge {bridge_name}."
                                ),
                            );
                            fb.is_err = false;
                        }
                        let _ = post_message_if_alive(
                            &hwnd_slot,
                            hwnd_raw,
                            WM_VELOX_REFRESH_STATUS,
                        );
                    }

                    if local_res.is_ok() || relayed_bridge.is_some() {
                        for _ in 0..20 {
                            if shutdown.load(Ordering::Relaxed) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        let _ = post_message_if_alive(
                            &hwnd_slot,
                            hwnd_raw,
                            WM_VELOX_WOL_REFRESH,
                        );
                    } else if let Err(err) = local_res {
                        if let Ok(mut fb) = fb_arc.lock() {
                            fb.message = pick(
                                format!("Impossibile inviare Wake-on-LAN a {name}: {err}"),
                                format!("Unable to send Wake-on-LAN to {name}: {err}"),
                            );
                            fb.is_err = true;
                        }
                        let _ = post_message_if_alive(
                            &hwnd_slot,
                            hwnd_raw,
                            WM_VELOX_REFRESH_STATUS,
                        );
                    }
                });
        }
    }

    unsafe fn remove_friend_entry(hwnd: HWND, ctx: &DashboardContext, entry: FriendEntry) {
        let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
        let removed = with_locked_friends_store(&ctx.config.friends_store, |store| {
            remove_and_save_friend(store, &entry.velox_id, &friends_path)
        });
        let is_guest = is_local_invite_entry(&entry);
        match removed {
            Ok(true) => {
                rebuild_combo_from_store(ctx);
                sync_kvm_controller(hwnd, ctx);
                let msg = if is_guest {
                    pick(
                        format!("Invito '{}' revocato.", entry.name),
                        format!("Invite '{}' revoked.", entry.name),
                    )
                } else {
                    pick(
                        format!("'{}' rimosso dai tuoi dispositivi.", entry.name),
                        format!("'{}' removed from your devices.", entry.name),
                    )
                };
                set_active_view_feedback(ctx, msg, false);
            }
            Ok(false) => {
                set_active_view_feedback(ctx, tr("Voce già rimossa.").to_owned(), false);
            }
            Err(err) => {
                set_active_view_feedback(ctx, err, true);
            }
        }
        let _ = InvalidateRect(hwnd, None, false);
    }

    unsafe fn show_card_context_menu(hwnd: HWND, ctx: &DashboardContext, idx: usize) {
        // Capture stable snapshot BEFORE TrackPopupMenu's nested message loop to eliminate TOCTOU
        // if background peer updates re-sort `st.combo_items` while the popup is open.
        let (_, active_names) = current_active_clients(ctx);
        let entry_info = {
            let st = ctx.state.borrow();
            let (cards, _) = build_home_cards_and_guests_vm(&st.combo_items, &st.search_query);
            let card = cards.into_iter().find(|c| c.index == idx);
            let combo_snapshot = st.combo_items.get(idx).cloned();
            let saved_friend = match combo_snapshot.as_ref() {
                Some(ComboEntry::RemoteFriend { entry, .. }) => Some((entry.clone(), true)),
                Some(ComboEntry::LocalInvite { entry }) => Some((entry.clone(), false)),
                _ => None,
            };
            card.zip(combo_snapshot).map(|(c, snap)| {
                let is_mobile = c.icon == DeviceIconKind::AndroidPhone;
                let is_connected = resolve_targeted_disconnect_for_card_names(
                    &active_names,
                    st.phone_state.as_ref(),
                    st.phone_data_state.as_ref(),
                    &c.title,
                    is_mobile,
                )
                .is_some();
                (c, snap, saved_friend, is_connected)
            })
        };
        let Some((card, combo_snapshot, saved_friend, is_connected)) = entry_info else {
            return;
        };

        const CMD_CARD_PRIMARY: usize = 1;
        const CMD_CARD_WAKE: usize = 2;
        const CMD_CARD_RENAME: usize = 3;
        const CMD_CARD_REMOVE: usize = 4;
        const CMD_CARD_SEND_FILES: usize = 5;

        let chosen_cmd = {
            let Some(_modal_guard) =
                ModalOpenGuard::try_enter(&ctx.modal_open, &ctx.modal_open_atomic)
            else {
                return;
            };
            ensure_ui_anim_timer(hwnd, ctx);
            let Ok(menu) = CreatePopupMenu() else {
                drop(_modal_guard);
                ensure_ui_anim_timer(hwnd, ctx);
                return;
            };

            let lbl_primary = encode_wide_null(if is_connected {
                tr("Disconnetti")
            } else {
                tr("Connetti")
            });
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_CARD_PRIMARY,
                PCWSTR::from_raw(lbl_primary.as_ptr()),
            );

            if is_connected || card.online {
                let lbl_send = encode_wide_null(tr("Invia file…"));
                let _ = AppendMenuW(
                    menu,
                    MF_STRING,
                    CMD_CARD_SEND_FILES,
                    PCWSTR::from_raw(lbl_send.as_ptr()),
                );
            }

            if !is_connected && !card.online && card.can_wake {
                let lbl_wake = encode_wide_null(tr("Accendi (WoL)"));
                let _ = AppendMenuW(
                    menu,
                    MF_STRING,
                    CMD_CARD_WAKE,
                    PCWSTR::from_raw(lbl_wake.as_ptr()),
                );
            }

            if let Some((_, can_rename)) = saved_friend.as_ref() {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                if *can_rename {
                    let lbl_rename = encode_wide_null(tr("Rinomina"));
                    let _ = AppendMenuW(
                        menu,
                        MF_STRING,
                        CMD_CARD_RENAME,
                        PCWSTR::from_raw(lbl_rename.as_ptr()),
                    );
                }
                let lbl_remove = encode_wide_null(tr("Rimuovi"));
                let _ = AppendMenuW(
                    menu,
                    MF_STRING,
                    CMD_CARD_REMOVE,
                    PCWSTR::from_raw(lbl_remove.as_ptr()),
                );
            }

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_LEFTBUTTON | TPM_RIGHTBUTTON | TPM_TOPALIGN | TPM_LEFTALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            drop(_modal_guard);
            sync_dashboard_edit_visibility(hwnd, ctx);
            ensure_ui_anim_timer(hwnd, ctx);
            cmd.0 as usize
        };

        match chosen_cmd {
            CMD_CARD_PRIMARY => {
                if is_connected {
                    // Re-verify live active peer (supports multi-client sessions) before kicking
                    // so only this specific card's client is disconnected and unrelated peers stay online.
                    let is_mobile = card.icon == DeviceIconKind::AndroidPhone;
                    if let Some(req) = resolve_card_disconnect_target(ctx, &card.title, is_mobile) {
                        dispatch_targeted_disconnect(hwnd, ctx, &card.title, req);
                    }
                } else {
                    connect_combo_entry(hwnd, ctx, combo_snapshot);
                }
            }
            CMD_CARD_SEND_FILES => {
                if !ctx.file_picker_in_flight.swap(true, Ordering::AcqRel) {
                    let picker_flag = Arc::clone(&ctx.file_picker_in_flight);
                    let picker_slot = Arc::clone(&ctx.card_picker_result);
                    let hwnd_slot = Arc::clone(&ctx.hwnd_slot);
                    let hwnd_raw = hwnd.0 as isize;
                    let spawned = std::thread::Builder::new()
                        .name("velox-card-file-picker".to_owned())
                        .spawn(move || {
                            let picked =
                                velox_client_windows::file_dialog::pick_files_to_send(HWND::default());
                            if !picked.is_empty() {
                                if let Ok(mut slot) = picker_slot.lock() {
                                    *slot = Some((combo_snapshot, picked));
                                }
                                let _ = post_message_if_alive(
                                    &hwnd_slot,
                                    hwnd_raw,
                                    WM_VELOX_CARD_FILES_PICKED,
                                );
                            }
                            picker_flag.store(false, Ordering::Release);
                        });
                    if spawned.is_err() {
                        ctx.file_picker_in_flight.store(false, Ordering::Release);
                    }
                }
            }
            CMD_CARD_WAKE => {
                if let ComboEntry::RemoteFriend { entry, .. } = combo_snapshot {
                    wake_friend_entry(hwnd, ctx, &entry);
                }
            }
            CMD_CARD_RENAME => {
                if let Some((entry, true)) = saved_friend {
                    let gdi_ref = ctx.gdi.borrow();
                    let rename_outcome = run_child_modal(
                        hwnd,
                        ctx,
                        ModalDialogParams {
                            parent: hwnd,
                            hinstance: ctx.hinstance,
                            dpi: ctx.dpi.get(),
                            gdi: &gdi_ref,
                            kind: ModalKind::RenameSavedFriend,
                            default_primary: &entry.name,
                            default_secondary: "",
                            focus_secondary: false,
                            own_tag: None,
                            pairing_pin: String::new(),
                            primary_link: String::new(),
                            on_signaling_saved: None,
                            on_access_key_saved: None,
                        },
                    );
                    drop(gdi_ref);
                    if let Some(ModalOutcome::DeviceRenamed(clean_name)) = rename_outcome {
                        let friends_path = ctx.config.config_dir.join(FRIENDS_FILENAME);
                        let res = with_locked_friends_store(&ctx.config.friends_store, |store| {
                            rename_and_save_friend(
                                store,
                                &entry.velox_id,
                                &clean_name,
                                &friends_path,
                            )
                        });
                        match res {
                            Ok(true) => {
                                rebuild_combo_from_store(ctx);
                                sync_kvm_controller(hwnd, ctx);
                                set_home_feedback(
                                    ctx,
                                    pick(
                                        format!("Dispositivo rinominato in \"{clean_name}\"."),
                                        format!("Device renamed to \"{clean_name}\"."),
                                    ),
                                    false,
                                );
                            }
                            Ok(false) => {
                                set_home_feedback(
                                    ctx,
                                    tr("Dispositivo non trovato.").to_owned(),
                                    true,
                                );
                            }
                            Err(err) => set_home_feedback(ctx, err, true),
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            CMD_CARD_REMOVE => {
                if let Some((entry, _)) = saved_friend {
                    remove_friend_entry(hwnd, ctx, entry);
                }
            }
            _ => {}
        }
    }

    unsafe fn show_context_menu(hwnd: HWND, ctx: &DashboardContext) {
        let Some(_modal_guard) =
            ModalOpenGuard::try_enter(&ctx.modal_open, &ctx.modal_open_atomic)
        else {
            return;
        };
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let has_tailscale = ctx.state.borrow().live.tailscale_uri.is_some();
        let label_open = encode_wide_null(tr("Apri Velox"));
        let label_invite = encode_wide_null(tr("Invita Ospite..."));
        let label_primary = encode_wide_null(if has_tailscale {
            tr("Copia Link Tailscale")
        } else {
            tr("Copia Link")
        });
        let label_lan = encode_wide_null(tr("Copia Link LAN"));
        let label_pin = encode_wide_null(tr("Copia PIN"));
        let label_exit = encode_wide_null(if ctx.config.companion_service_mode {
            tr("Chiudi Velox")
        } else {
            tr("Esci")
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
            WM_GETMINMAXINFO => {
                if lparam.0 != 0 {
                    let dpi = if !ptr.is_null() {
                        (&*ptr).dpi.get().max(96)
                    } else {
                        GetDpiForWindow(hwnd).max(96)
                    };
                    let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                    mmi.ptMinTrackSize.x = scale_px(DASHBOARD_MIN_W, dpi);
                    mmi.ptMinTrackSize.y = scale_px(DASHBOARD_MIN_H, dpi);
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_NCPAINT => LRESULT(0),
            WM_NCACTIVATE => {
                // Keep activation/focus transitions working without letting `DefWindowProcW`
                // repaint native non-client caption chrome/buttons over our frameless canvas.
                if IsIconic(hwnd).as_bool() {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                } else {
                    LRESULT(1)
                }
            }
            WM_NCCALCSIZE => {
                if wparam.0 != 0 && lparam.0 != 0 {
                    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    if IsZoomed(hwnd).as_bool() {
                        let dpi = if !ptr.is_null() {
                            (&*ptr).dpi.get().max(96)
                        } else {
                            GetDpiForWindow(hwnd).max(96)
                        };
                        let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                        let frame_x = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + pad;
                        let frame_y = GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + pad;
                        params.rgrc[0].left += frame_x;
                        params.rgrc[0].top += frame_y;
                        params.rgrc[0].right -= frame_x;
                        params.rgrc[0].bottom -= frame_y;
                    }
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_NCHITTEST => {
                let sx = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
                let sy = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                let mut pt = POINT { x: sx, y: sy };
                if !ScreenToClient(hwnd, &mut pt).as_bool() {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let w_px = rc.right - rc.left;
                let h_px = rc.bottom - rc.top;
                let dpi = if !ptr.is_null() {
                    (&*ptr).dpi.get().max(96)
                } else {
                    GetDpiForWindow(hwnd).max(96)
                };

                if !IsZoomed(hwnd).as_bool() {
                    let border = scale_px(6, dpi).max(4);
                    let on_left = pt.x < border;
                    let on_right = pt.x >= w_px - border;
                    let on_top = pt.y < border;
                    let on_bottom = pt.y >= h_px - border;
                    let edge_hit = match (on_top, on_bottom, on_left, on_right) {
                        (true, _, true, _) => Some(HTTOPLEFT),
                        (true, _, _, true) => Some(HTTOPRIGHT),
                        (_, true, true, _) => Some(HTBOTTOMLEFT),
                        (_, true, _, true) => Some(HTBOTTOMRIGHT),
                        (true, _, _, _) => Some(HTTOP),
                        (_, true, _, _) => Some(HTBOTTOM),
                        (_, _, true, _) => Some(HTLEFT),
                        (_, _, _, true) => Some(HTRIGHT),
                        _ => None,
                    };
                    if let Some(ht) = edge_hit {
                        return LRESULT(ht as isize);
                    }
                }

                let scale = 96.0 / (dpi as f32);
                let dx = (pt.x as f32) * scale;
                let dy = (pt.y as f32) * scale;
                let canvas_w = ((w_px as f32) * scale).max(DASHBOARD_MIN_W as f32);
                if dy < TITLEBAR_H {
                    let on_ctrl = window_controls_rect(canvas_w).contains(dx, dy);
                    let on_hit = !ptr.is_null()
                        && (&*ptr)
                            .hits
                            .try_borrow()
                            .ok()
                            .is_some_and(|h| hit_test(&h, dx, dy).is_some());
                    if on_ctrl || on_hit {
                        return LRESULT(HTCLIENT as isize);
                    }
                    return LRESULT(HTCAPTION as isize);
                }
                LRESULT(HTCLIENT as isize)
            }
            WM_TRAY_ICON => {
                if !ptr.is_null() && (&*ptr).modal_open.get() {
                    return LRESULT(0);
                }
                let event = lparam.0 as u32;
                if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                    show_dashboard_window(hwnd);
                    if !ptr.is_null() {
                        trigger_refresh_if_window_restored(hwnd, &*ptr);
                    }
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
                if !ptr.is_null() {
                    trigger_refresh_if_window_restored(hwnd, &*ptr);
                }
                LRESULT(0)
            }
            WM_SHOWWINDOW => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if wparam.0 == 0 {
                        ctx.state.borrow_mut().window_was_visible_active = false;
                        stop_ui_anim_timer(hwnd, ctx);
                    } else {
                        trigger_refresh_if_window_restored(hwnd, ctx);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_SIZE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let kind = wparam.0 as u32;
                    let new_w_px = (lparam.0 & 0xFFFF) as u16 as i32;
                    let new_h_px = ((lparam.0 >> 16) & 0xFFFF) as u16 as i32;
                    let is_max = IsZoomed(hwnd).as_bool();
                    if new_w_px > 0 && new_h_px > 0 {
                        let dpi = ctx.dpi.get().max(96);
                        let scale = 96.0 / (dpi as f32);
                        let mut st = ctx.state.borrow_mut();
                        st.canvas_w = ((new_w_px as f32) * scale).max(DASHBOARD_MIN_W as f32);
                        st.canvas_h = ((new_h_px as f32) * scale).max(DASHBOARD_MIN_H as f32);
                        st.is_maximized = is_max;
                        st.last_search_layout = None;
                    } else {
                        ctx.state.borrow_mut().is_maximized = is_max;
                    }
                    clamp_dashboard_scrolls(ctx);
                    if kind == SIZE_RESTORED || kind == SIZE_MAXIMIZED {
                        trigger_refresh_if_window_restored(hwnd, ctx);
                        sync_dashboard_edit_visibility(hwnd, ctx);
                        ensure_ui_anim_timer(hwnd, ctx);
                        let _ = InvalidateRect(hwnd, None, false);
                    } else {
                        ctx.state.borrow_mut().window_was_visible_active = false;
                        if kind == SIZE_MINIMIZED || !is_window_visible_and_active(hwnd) {
                            stop_ui_anim_timer(hwnd, ctx);
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_VELOX_REFRESH_STATUS => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    sync_live_status_from_sources(ctx);
                    sync_pending_approval_from_disk(hwnd, ctx, true);
                    sync_pending_cloud_requests_and_toasts(hwnd, ctx, true);
                    if is_window_visible_and_active(hwnd) {
                        sync_dashboard_edit_visibility(hwnd, ctx);
                        ensure_ui_anim_timer(hwnd, ctx);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_VELOX_PENDING_APPROVAL => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    sync_pending_approval_from_disk(hwnd, ctx, true);
                }
                LRESULT(0)
            }
            WM_VELOX_CLOUD_SEARCH_DONE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some((seq, results)) = ctx
                        .cloud_search_slot
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take())
                    {
                        let mut st = ctx.state.borrow_mut();
                        if st.cloud_search_seq == seq {
                            st.cloud_search_results = results;
                            st.cloud_search_loading = false;
                            st.grid_scroll_y = 0.0;
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_VELOX_CLOUD_FRESP_DONE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some((msg, is_err)) = ctx
                        .cloud_fresp_result
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take())
                    {
                        set_home_feedback(ctx, msg, is_err);
                    }
                    ctx.state.borrow_mut().last_pending_fr_stamp = None;
                    sync_pending_cloud_requests_and_toasts(hwnd, ctx, false);
                    sync_live_status_from_sources(ctx);
                    rebuild_combo_from_store(ctx);
                    spawn_background_peer_refresh(hwnd, ctx, false);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_VELOX_CODE_CONNECT_READY => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some(res) = ctx
                        .code_connect_result
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take())
                    {
                        match res {
                            Ok(launch) => {
                                spawn_viewer_process_with_env(
                                    hwnd,
                                    ctx,
                                    &launch.label,
                                    launch.args,
                                    launch.extra_env,
                                );
                            }
                            Err(msg) => {
                                set_active_view_feedback(ctx, msg, true);
                            }
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_VELOX_CARD_TRANSFER_UPDATE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let batch: Vec<CardTransferUpdate> = ctx
                        .card_transfer_updates
                        .lock()
                        .ok()
                        .map(|mut list| std::mem::take(&mut *list))
                        .unwrap_or_default();
                    let mut last_fb: Option<(String, bool)> = None;
                    if !batch.is_empty() {
                        let now = Instant::now();
                        let mut st = ctx.state.borrow_mut();
                        for upd in batch {
                            let clear_at = if !upd.vm.active && (upd.vm.completed || upd.vm.failed)
                            {
                                Some(now + Duration::from_secs(CARD_TRANSFER_BADGE_CLEAR_SECS))
                            } else {
                                None
                            };
                            if let Some(fb) = upd.feedback {
                                last_fb = Some(fb);
                            }
                            if !upd.vm.active && upd.vm.completed && !upd.vm.filename.is_empty() {
                                let ts = now_unix_secs_u64();
                                st.file_activity_log.insert(
                                    0,
                                    FileActivityRecord {
                                        id: format!("file:{ts}:{}", upd.vm.filename),
                                        file_name: upd.vm.filename.clone(),
                                        size_bytes: 0,
                                        peer_device: upd.target_key.clone(),
                                        incoming: false,
                                        timestamp_unix: ts,
                                    },
                                );
                                st.file_activity_log.truncate(50);
                            }
                            st.card_transfers.insert(
                                upd.target_key,
                                CardTransferState {
                                    is_ipc_host_push: false,
                                    vm: upd.vm,
                                    clear_at,
                                },
                            );
                        }
                    }
                    if let Some((msg, is_err)) = last_fb {
                        set_home_feedback(ctx, msg, is_err);
                    }
                    if is_window_visible_and_active(hwnd) {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_VELOX_CARD_FILES_PICKED => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some((entry, paths)) = ctx
                        .card_picker_result
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                    {
                        start_card_file_transfer(hwnd, ctx, entry, paths);
                    }
                }
                LRESULT(0)
            }
            WM_VELOX_DROP_FILES_PICKED => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some(paths) = ctx
                        .drop_picker_result
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                    {
                        let raw_paths: Vec<String> = paths
                            .iter()
                            .filter_map(|p| p.to_str().map(str::to_owned))
                            .collect();
                        if raw_paths.len() != paths.len() {
                            let mut st = ctx.state.borrow_mut();
                            st.drop_feedback = pick(
                                "Percorso file non valido (caratteri non UTF-8).".to_owned(),
                                "Invalid file path (non-UTF-8 characters).".to_owned(),
                            );
                            st.drop_feedback_is_err = true;
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        let safe_paths = match validate_safe_drop_paths(&raw_paths) {
                            Ok(valid) => valid,
                            Err(err) => {
                                let mut st = ctx.state.borrow_mut();
                                st.drop_feedback = pick(
                                    format!("File non consentito in Drop: {err}"),
                                    format!("File disallowed in Drop: {err}"),
                                );
                                st.drop_feedback_is_err = true;
                                let _ = InvalidateRect(hwnd, None, false);
                                return LRESULT(0);
                            }
                        };
                        if let Some(first) = safe_paths.first() {
                            let fname = first
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("file")
                                .to_owned();
                            let fsize = std::fs::symlink_metadata(first).ok().map(|m| m.len());
                            let lower = fname.to_ascii_lowercase();
                            let is_img = lower.ends_with(".png")
                                || lower.ends_with(".jpg")
                                || lower.ends_with(".jpeg")
                                || lower.ends_with(".webp")
                                || lower.ends_with(".gif");
                            let kind = if is_img {
                                AetherDropKind::ImageNotice
                            } else {
                                AetherDropKind::FileNotice
                            };
                            let ts = now_unix_secs_u64();
                            {
                                let mut st = ctx.state.borrow_mut();
                                let peer_device = st.live.device_name.clone();
                                st.file_activity_log.insert(
                                    0,
                                    FileActivityRecord {
                                        id: format!("dropfile:{ts}:{fname}"),
                                        file_name: fname.clone(),
                                        size_bytes: fsize.unwrap_or(0),
                                        peer_device,
                                        incoming: false,
                                        timestamp_unix: ts,
                                    },
                                );
                                st.file_activity_log.truncate(50);
                            }
                            // Also initiate file transfer to active connected peer if one is connected
                            if let Some(active_name) = current_active_client_name(ctx) {
                                let match_combo = {
                                    let st = ctx.state.borrow();
                                    st.combo_items
                                        .iter()
                                        .find(|item| match item {
                                            ComboEntry::RemoteFriend { entry, .. } => {
                                                peer_name_matches_active(&active_name, &entry.name)
                                            }
                                            ComboEntry::DiscoveredPeer(p) => {
                                                peer_name_matches_active(&active_name, &p.name)
                                            }
                                            ComboEntry::TailscalePeer(p) => {
                                                peer_name_matches_active(&active_name, &p.name)
                                            }
                                            ComboEntry::LocalInvite { .. } => false,
                                        })
                                        .cloned()
                                };
                                if let Some(entry) = match_combo {
                                    start_card_file_transfer(hwnd, ctx, entry, safe_paths);
                                }
                            }
                            send_drop_message_from_ui(
                                hwnd,
                                ctx,
                                kind,
                                String::new(),
                                Some(fname),
                                fsize,
                            );
                        }
                    }
                }
                LRESULT(0)
            }
            WM_VELOX_QR_SHARE_FILE_PICKED => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some(path) = ctx
                        .qr_share_picker_result
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                    {
                        match QrSharePayload::from_file(&path) {
                            Ok(payload) => {
                                let title = path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("File")
                                    .to_owned();
                                spawn_qr_share_session(hwnd, ctx, payload, title, true);
                            }
                            Err(err) => {
                                let mut st = ctx.state.borrow_mut();
                                st.qr_feedback = pick(
                                    format!("File non condivisibile via QR: {err}"),
                                    format!("File cannot be shared via QR: {err}"),
                                );
                                st.qr_feedback_is_err = true;
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                }
                LRESULT(0)
            }
            WM_VELOX_QR_SHARE_READY => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some((ready_gen, res)) = ctx
                        .qr_share_ready_slot
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                    {
                        let current_gen = ctx.qr_share_gen.load(Ordering::Acquire);
                        if ready_gen != current_gen {
                            if let Ok(stale_handle) = res {
                                stale_handle.session.cancel();
                            }
                        } else {
                            {
                                let mut st = ctx.state.borrow_mut();
                                match res {
                                    Ok(handle) => {
                                        if let Some(prev) = st.active_qr_share.replace(handle) {
                                            prev.session.cancel();
                                        }
                                        st.qr_feedback = tr(
                                            "Condivisione QR pronta sulla rete locale!",
                                        )
                                        .to_owned();
                                        st.qr_feedback_is_err = false;
                                    }
                                    Err(msg) => {
                                        st.qr_feedback = msg;
                                        st.qr_feedback_is_err = true;
                                    }
                                }
                            }
                            clamp_dashboard_scrolls(ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_VELOX_WEB_PORTAL_READY => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some((ready_gen, res)) = ctx
                        .web_portal_ready_slot
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                    {
                        let current_gen = ctx.web_portal_gen.load(Ordering::Acquire);
                        if ready_gen != current_gen {
                            if let Ok(stale) = res {
                                stale.cancel();
                            }
                        } else {
                            {
                                let mut st = ctx.state.borrow_mut();
                                match res {
                                    Ok(session) => {
                                        if let Some(prev) = st.active_web_portal.replace(session) {
                                            prev.cancel();
                                        }
                                        st.web_portal_error = None;
                                        st.web_portal_last_clients = 0;
                                        st.qr_feedback = tr(
                                            "Velox Web avviato — inquadra il QR o inserisci il codice dal browser.",
                                        )
                                        .to_owned();
                                        st.qr_feedback_is_err = false;
                                    }
                                    Err(msg) => {
                                        st.web_portal_error = Some(msg.clone());
                                        st.qr_feedback = msg;
                                        st.qr_feedback_is_err = true;
                                    }
                                }
                            }
                            clamp_dashboard_scrolls(ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_VELOX_NOTCHIE_ACTION => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let actions: Vec<crate::notchie::NotchieAction> = ctx
                        .notchie_action_queue
                        .lock()
                        .ok()
                        .map(|mut q| std::mem::take(&mut *q))
                        .unwrap_or_default();
                    for action in actions {
                        handle_notchie_action(hwnd, ctx, action);
                    }
                }
                LRESULT(0)
            }
            WM_HOTKEY => {
                if !ptr.is_null() && (wparam.0 as i32) == HOTKEY_NOTCHIE_ID {
                    let ctx = &*ptr;
                    if let Some(ref ctrl) = *ctx.notchie_controller.borrow() {
                        ctrl.toggle_expanded();
                    }
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_ACTIVATE => {
                if !ptr.is_null() && (wparam.0 & 0xFFFF) != 0 {
                    let ctx = &*ptr;
                    if !ctx.modal_open.get() {
                        let _ = consume_pending_explorer_action(hwnd, ctx);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_SETTINGCHANGE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let is_light_now = read_windows_apps_use_light_theme();
                    let changed = {
                        let mut st = ctx.state.borrow_mut();
                        let prev = st.system_is_light;
                        st.system_is_light = is_light_now;
                        prev != is_light_now && st.settings.ui_theme_mode == UiThemeMode::System
                    };
                    if changed {
                        let theme = {
                            let st = ctx.state.borrow();
                            resolve_current_theme(&st.settings, st.system_is_light)
                        };
                        apply_window_dark_mode_attribute(hwnd, theme.is_light);
                        invalidate_visible_dashboard_edits(ctx);
                        push_notchie_snapshot_if_changed(ctx);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_DROPFILES => {
                if !ptr.is_null() {
                    handle_dashboard_drop_files(hwnd, &*ptr, wparam);
                }
                LRESULT(0)
            }
            WM_CLIPBOARDUPDATE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some(text) = read_local_clipboard_text_safe() {
                        if !is_sensitive_velox_clipboard_text(&text) {
                            let should_repaint = {
                                let mut st = ctx.state.borrow_mut();
                                let is_self_copy_echo = st
                                    .last_self_copied_clip
                                    .as_ref()
                                    .is_some_and(|(copied, until)| {
                                        Instant::now() <= *until && copied == &text
                                    });
                                if is_self_copy_echo {
                                    st.last_self_copied_clip = None;
                                    false
                                } else {
                                    let dev = st.live.device_name.clone();
                                    let added = st
                                        .clipboard_history
                                        .push_text_with_source(
                                            &text,
                                            false,
                                            now_unix_secs_u64(),
                                            Some(&dev),
                                        )
                                        .is_some();
                                    added && st.active_view == NavView::Clipboard
                                }
                            };
                            if should_repaint && is_window_visible_and_active(hwnd) {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_UI_ANIM_ID && !ptr.is_null() {
                    let ctx = &*ptr;
                    if !is_window_visible_and_active(hwnd) {
                        stop_ui_anim_timer(hwnd, ctx);
                        return LRESULT(0);
                    }
                    let has_active_client = current_active_client_name(ctx).is_some();
                    let still_running = {
                        let now = Instant::now();
                        let mut st = ctx.state.borrow_mut();
                        let pulse_visible = has_active_client
                            && st.active_view == NavView::Home
                            && st.pending_approval.is_none()
                            && !ctx.modal_open.get();
                        let _ = st.anim.set_pulse_active(pulse_visible, now);
                        let running = st.anim.step(now);
                        if !running {
                            st.anim_timer_active = false;
                        }
                        running
                    };
                    if !still_running {
                        let _ = KillTimer(hwnd, TIMER_UI_ANIM_ID);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if wparam.0 == TIMER_CLOUD_SEARCH_ID && !ptr.is_null() {
                    let _ = KillTimer(hwnd, TIMER_CLOUD_SEARCH_ID);
                    let ctx = &*ptr;
                    let q = ctx.state.borrow().search_query.trim().to_owned();
                    if q.len() >= 3
                        && !q.starts_with('/')
                        && parse_home_search_connect_input(&q).is_none()
                    {
                        spawn_background_cloud_search(hwnd, ctx, q);
                    }
                } else if wparam.0 == TIMER_LIVE_STATUS_ID && !ptr.is_null() {
                    let ctx = &*ptr;
                    if !ctx.modal_open.get() && crate::service::poll_show_existing_ui_event() {
                        show_dashboard_window(hwnd);
                    }
                    if !ctx.modal_open.get() && crate::service::poll_explorer_action_event() {
                        let _ = consume_pending_explorer_action(hwnd, ctx);
                    }
                    // Always check for pending in-app approvals AND incoming cloud friend requests,
                    // even while hidden/minimized in Tray.
                    sync_pending_approval_from_disk(hwnd, ctx, true);
                    sync_pending_cloud_requests_and_toasts(hwnd, ctx, true);
                    let visible_now = is_window_visible_and_active(hwnd);
                    if !visible_now {
                        // Quiet-When-Idle battery optimization: 0 discovery refreshes and 0 GPU
                        // repaints while minimized or hidden in Tray (lightweight badge sync only).
                        let do_badge_sync = {
                            let mut st = ctx.state.borrow_mut();
                            st.window_was_visible_active = false;
                            st.hidden_timer_ticks = st.hidden_timer_ticks.wrapping_add(1);
                            st.hidden_timer_ticks.is_multiple_of(HIDDEN_BADGE_SYNC_STRIDE)
                        };
                        let live_dirty_hidden = if do_badge_sync {
                            sync_live_status_from_sources(ctx)
                        } else {
                            false
                        };
                        let (active_client_count, _) = current_active_clients(ctx);
                        tick_now_playing_publisher(ctx, active_client_count);
                        let _ = sync_clipboard_session_lifecycle(ctx, active_client_count);
                        let (_, maybe_balloon) = sync_aether_inboxes_session_lifecycle(
                            ctx,
                            active_client_count,
                            false,
                            false,
                        );
                        if let Some((b_title, b_body)) = maybe_balloon {
                            show_tray_notification_balloon(hwnd, &b_title, &b_body);
                        }
                        let (phone_dirty_hidden, otp_balloon_hidden) =
                            sync_phone_state_and_otp_ipc(ctx, active_client_count, false);
                        if let Some((b_title, b_body)) = otp_balloon_hidden {
                            show_tray_notification_balloon(hwnd, &b_title, &b_body);
                        }
                        if live_dirty_hidden || phone_dirty_hidden {
                            if let Some((b_title, b_body)) = evaluate_battery_alert_balloon(ctx) {
                                show_tray_notification_balloon(hwnd, &b_title, &b_body);
                            }
                        }
                        let _ = sync_phone_data_ipc(ctx, active_client_count, false);
                        let _ = tick_card_transfers_and_ipc_status(ctx);
                        push_notchie_snapshot_if_changed(ctx);
                    } else {
                        let (just_restored, due_periodic) = {
                            let mut st = ctx.state.borrow_mut();
                            let restored = !st.window_was_visible_active;
                            if restored {
                                st.window_was_visible_active = true;
                                st.hidden_timer_ticks = 0;
                                st.last_auto_peer_refresh = Instant::now();
                                (true, false)
                            } else if !ctx.modal_open.get()
                                && st.pending_approval.is_none()
                                && st.active_view == NavView::Home
                                && st.last_auto_peer_refresh.elapsed() >= AUTO_PEER_REFRESH_INTERVAL
                            {
                                st.last_auto_peer_refresh = Instant::now();
                                (false, true)
                            } else {
                                (false, false)
                            }
                        };
                        let live_dirty = sync_live_status_from_sources(ctx);
                        let (active_client_count, _) = current_active_clients(ctx);
                        tick_now_playing_publisher(ctx, active_client_count);
                        let clip_dirty = sync_clipboard_session_lifecycle(ctx, active_client_count)
                            && ctx.state.borrow().active_view == NavView::Clipboard;
                        let (aether_inbox_dirty, maybe_balloon) =
                            sync_aether_inboxes_session_lifecycle(
                                ctx,
                                active_client_count,
                                true,
                                false,
                            );
                        if let Some((b_title, b_body)) = maybe_balloon {
                            show_tray_notification_balloon(hwnd, &b_title, &b_body);
                        }
                        let (phone_dirty, otp_balloon) =
                            sync_phone_state_and_otp_ipc(ctx, active_client_count, false);
                        let phone_data_dirty = sync_phone_data_ipc(ctx, active_client_count, false);
                        if let Some((b_title, b_body)) = otp_balloon {
                            show_tray_notification_balloon(hwnd, &b_title, &b_body);
                        }
                        if live_dirty || phone_dirty {
                            if let Some((b_title, b_body)) = evaluate_battery_alert_balloon(ctx) {
                                show_tray_notification_balloon(hwnd, &b_title, &b_body);
                            }
                        }
                        let web_portal_active = ctx.state.borrow().active_web_portal.is_some();
                        let drop_dirty = if active_client_count > 0 || web_portal_active {
                            sync_drop_inbox_from_ipc(ctx, false)
                        } else {
                            false
                        };
                        let qr_share_dirty = {
                            let mut st = ctx.state.borrow_mut();
                            let q_dirty = if let Some(ref h) = st.active_qr_share {
                                if !h.session.is_active() {
                                    st.active_qr_share = None;
                                    true
                                } else {
                                    st.active_view == NavView::Share
                                }
                            } else {
                                false
                            };
                            let wp_dirty = if let Some(ref wp) = st.active_web_portal {
                                let c = wp.connected_clients();
                                if c != st.web_portal_last_clients {
                                    st.web_portal_last_clients = c;
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            };
                            q_dirty || wp_dirty
                        };
                        if live_dirty {
                            let (dev_now, needs_qr_refresh) = {
                                let st = ctx.state.borrow();
                                (
                                    st.live.device_name.clone(),
                                    matches!(st.active_view, NavView::Share | NavView::Phone),
                                )
                            };
                            if let Ok(mut guard) = ctx.web_portal_device_name.write() {
                                if *guard != dev_now {
                                    *guard = dev_now;
                                }
                            }
                            if needs_qr_refresh {
                                refresh_qr_codes_cached(ctx, false);
                            }
                        }
                        let tx_dirty = tick_card_transfers_and_ipc_status(ctx);
                        push_notchie_snapshot_if_changed(ctx);
                        sync_dashboard_edit_visibility(hwnd, ctx);
                        ensure_ui_anim_timer(hwnd, ctx);
                        let has_approval_countdown = ctx.state.borrow().pending_approval.is_some();
                        if just_restored
                            || live_dirty
                            || clip_dirty
                            || aether_inbox_dirty
                            || phone_dirty
                            || phone_data_dirty
                            || drop_dirty
                            || qr_share_dirty
                            || tx_dirty
                            || has_approval_countdown
                        {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        if just_restored || due_periodic {
                            spawn_background_peer_refresh(hwnd, ctx, false);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_VELOX_UPDATE_EVENT => {
                if !ptr.is_null() {
                    sync_update_button_ui(hwnd, &*ptr);
                }
                LRESULT(0)
            }
            WM_VELOX_FRIEND_REQ_PROGRESS => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Some(msg) = ctx
                        .friend_req_progress
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                    {
                        if ctx.friend_req_in_flight.load(Ordering::Acquire) {
                            set_active_view_feedback(ctx, msg, false);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_VELOX_FRIEND_REQ_DONE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if let Ok(mut progress_slot) = ctx.friend_req_progress.lock() {
                        *progress_slot = None;
                    }
                    let maybe_res = ctx
                        .friend_req_result
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take());
                    if let Some(res) = maybe_res {
                        ctx.state.borrow_mut().last_friends_stamp =
                            file_mtime_stamp(&ctx.config.config_dir.join(FRIENDS_FILENAME));
                        if res.added_velox_id.is_some() {
                            {
                                let mut st = ctx.state.borrow_mut();
                                st.suppress_search_change = true;
                                st.search_query.clear();
                                st.grid_scroll_y = 0.0;
                            }
                            set_window_text(ctx.edit_search, "");
                            ctx.state.borrow_mut().suppress_search_change = false;
                        }
                        rebuild_combo_from_store(ctx);
                        sync_dashboard_edit_visibility(hwnd, ctx);
                        set_active_view_feedback(ctx, res.message, res.is_err);
                        if let Some(ref added_id) = res.added_velox_id {
                            if res.auto_connect {
                                let friend_opt = ctx
                                    .config
                                    .friends_store
                                    .read()
                                    .ok()
                                    .and_then(|s| s.find_by_id(added_id).cloned());
                                if let Some(friend) = friend_opt {
                                    launch_saved_friend_viewer(hwnd, ctx, &friend);
                                }
                            }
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
                    let (ts_peers, velox_peers, online_ids, manual) = ctx
                        .peer_refresh_state
                        .lock()
                        .map(|g| {
                            (
                                g.tailscale_peers.clone(),
                                g.discovered_velox_peers.clone(),
                                g.online_friend_ids.clone(),
                                g.manual_trigger,
                            )
                        })
                        .unwrap_or_default();
                    {
                        let mut st = ctx.state.borrow_mut();
                        st.tailscale_peers = ts_peers;
                        st.discovered_velox_peers = velox_peers;
                        st.online_friend_ids = online_ids;
                    }
                    rebuild_combo_from_store(ctx);
                    if manual {
                        let visible_online = {
                            let st = ctx.state.borrow();
                            let (cards, _) =
                                build_home_cards_and_guests_vm(&st.combo_items, &st.search_query);
                            cards.iter().filter(|c| c.online).count()
                        };
                        let msg = if visible_online == 0 {
                            tr("Scansione completata: nessun dispositivo online trovato.")
                                .to_owned()
                        } else if visible_online == 1 {
                            tr("Scansione completata: 1 dispositivo pronto.").to_owned()
                        } else {
                            pick(
                                format!("Scansione completata: {visible_online} dispositivi pronti."),
                                format!("Scan complete: {visible_online} devices ready."),
                            )
                        };
                        set_home_feedback(ctx, msg, false);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_VELOX_WOL_REFRESH => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    spawn_background_peer_refresh(hwnd, ctx, false);
                }
                LRESULT(0)
            }
            WM_VELOX_QUIT => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    stop_active_qr_share(ctx);
                    stop_active_web_portal(ctx);
                    if let Some(ctrl) = ctx.notchie_controller.borrow_mut().take() {
                        ctrl.set_visible(false);
                        ctrl.shutdown();
                    }
                    if ctx.notchie_hotkey_registered.replace(false) {
                        let _ = UnregisterHotKey(hwnd, HOTKEY_NOTCHIE_ID);
                    }
                    cancel_pending_approval_if_open(ctx);
                    ctx.hwnd_slot.store(0, Ordering::SeqCst);
                    ctx.config.shutdown.store(true, Ordering::SeqCst);
                }
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let new_dpi = ((wparam.0 & 0xFFFF) as u32).clamp(96, 384);
                    ctx.dpi.set(new_dpi);
                    if lparam.0 != 0 {
                        let suggested = &*(lparam.0 as *const RECT);
                        let _ = SetWindowPos(
                            hwnd,
                            HWND::default(),
                            suggested.left,
                            suggested.top,
                            suggested.right - suggested.left,
                            suggested.bottom - suggested.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    if let Ok(mut d2d_opt) = ctx.d2d.try_borrow_mut() {
                        if let Some(ref mut renderer) = *d2d_opt {
                            renderer.update_dpi(new_dpi);
                        } else {
                            match D2dUiRenderer::new_with_backdrop(new_dpi, ctx.dwm_backdrop_active)
                            {
                                Ok(renderer) => *d2d_opt = Some(renderer),
                                Err(err) => {
                                    tracing::warn!(
                                        dpi = new_dpi,
                                        error = %err,
                                        "failed to recreate Direct2D renderer on WM_DPICHANGED"
                                    );
                                }
                            }
                        }
                    }
                    if let Ok(mut gdi) = ctx.gdi.try_borrow_mut() {
                        let (old_ui, old_mono) = gdi.replace_fonts_for_dpi(new_dpi);
                        for edit in [
                            ctx.edit_search,
                            ctx.edit_activity_search,
                            ctx.edit_drop_input,
                            ctx.edit_phone_sms,
                        ] {
                            SendMessageW(
                                edit,
                                WM_SETFONT,
                                WPARAM(gdi.font_ui.0 as usize),
                                LPARAM(1),
                            );
                            apply_edit_padding(edit, new_dpi);
                        }
                        if !old_ui.0.is_null() {
                            let _ = DeleteObject(HGDIOBJ(old_ui.0));
                        }
                        if !old_mono.0.is_null() {
                            let _ = DeleteObject(HGDIOBJ(old_mono.0));
                        }
                    }
                    let mut cr = RECT::default();
                    let _ = GetClientRect(hwnd, &mut cr);
                    let w_px = cr.right - cr.left;
                    let h_px = cr.bottom - cr.top;
                    {
                        let mut st = ctx.state.borrow_mut();
                        if w_px > 0 && h_px > 0 {
                            let sc = 96.0 / (new_dpi as f32);
                            st.canvas_w = ((w_px as f32) * sc).max(DASHBOARD_MIN_W as f32);
                            st.canvas_h = ((h_px as f32) * sc).max(DASHBOARD_MIN_H as f32);
                        }
                        st.is_maximized = IsZoomed(hwnd).as_bool();
                        st.last_search_layout = None;
                        st.last_activity_search_layout = None;
                        st.last_drop_input_layout = None;
                        st.last_phone_sms_layout = None;
                    }
                    clamp_dashboard_scrolls(ctx);
                    sync_dashboard_edit_visibility(hwnd, ctx);
                    let _ = InvalidateRect(hwnd, None, false);
                }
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
                    let is_light = ctx
                        .state
                        .try_borrow()
                        .map(|st| resolve_current_theme(&st.settings, st.system_is_light).is_light)
                        .unwrap_or(false);
                    if is_light {
                        SetTextColor(hdc, COL_TEXT_PRIMARY_LIGHT);
                        SetBkColor(hdc, COL_INPUT_BG_LIGHT);
                        if let Ok(gdi) = ctx.gdi.try_borrow() {
                            return LRESULT(gdi.brush_input_light.0 as isize);
                        }
                    } else {
                        SetTextColor(hdc, COL_TEXT_PRIMARY);
                        SetBkColor(hdc, COL_INPUT_BG);
                        if let Ok(gdi) = ctx.gdi.try_borrow() {
                            return LRESULT(gdi.brush_input.0 as isize);
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_MOUSEMOVE => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let (dx, dy) = lparam_to_dip(lparam, ctx.dpi.get());
                    let hit = hit_test(&ctx.hits.borrow(), dx, dy);
                    let (changed, need_track) = {
                        let mut st = ctx.state.borrow_mut();
                        let prev = st.hovered;
                        let ch = prev != hit;
                        st.hovered = hit;
                        if ch {
                            let same_card = card_hit_index(prev).is_some()
                                && card_hit_index(prev) == card_hit_index(hit);
                            st.anim
                                .trigger_hover(hit.is_some(), !same_card, Instant::now());
                        }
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
                        ensure_ui_anim_timer(hwnd, ctx);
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
                        if ch {
                            let now = Instant::now();
                            st.anim.trigger_hover(false, false, now);
                            st.anim.trigger_press(false, now);
                        }
                        ch
                    };
                    if changed {
                        ensure_ui_anim_timer(hwnd, ctx);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if !ptr.is_null() && ((lparam.0 & 0xFFFF) as u32) == HTCLIENT {
                    let ctx = &*ptr;
                    let hovered = ctx.state.borrow().hovered;
                    if !matches!(
                        hovered,
                        None
                            | Some(DashboardHit::ModalBackdropConsume)
                            | Some(DashboardHit::FocusSearch)
                            | Some(DashboardHit::ActivityFocusSearch)
                            | Some(DashboardHit::DropFocusInput)
                            | Some(DashboardHit::WindowMinimize)
                            | Some(DashboardHit::WindowMaximizeRestore)
                            | Some(DashboardHit::WindowClose)
                    ) {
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
                    let (dx, dy) = lparam_to_dip(lparam, ctx.dpi.get());
                    let hit = hit_test(&ctx.hits.borrow(), dx, dy);
                    let (clicked_search_box, clicked_act_search, clicked_drop_input) = {
                        let st = ctx.state.borrow();
                        let s_box = st.active_view == NavView::Home
                            && st.pending_approval.is_none()
                            && hit == Some(DashboardHit::FocusSearch)
                            && search_box_rect(st.canvas_w).contains(dx, dy);
                        let a_box = st.active_view == NavView::Activity
                            && st.pending_approval.is_none()
                            && hit == Some(DashboardHit::ActivityFocusSearch)
                            && activity_search_box_rect(st.canvas_w).contains(dx, dy);
                        let d_box = st.active_view == NavView::Drop
                            && st.pending_approval.is_none()
                            && hit == Some(DashboardHit::DropFocusInput)
                            && drop_input_bar_rect(st.canvas_w, st.canvas_h).contains(dx, dy);
                        (s_box, a_box, d_box)
                    };
                    let had_any_edit_focus = {
                        let mut st = ctx.state.borrow_mut();
                        st.pressed = hit;
                        if hit.is_some() {
                            st.anim.trigger_press(true, Instant::now());
                        }
                        st.search_focused || st.activity_search_focused || st.drop_input_focused
                    };
                    if clicked_search_box {
                        focus_search_edit(hwnd, ctx);
                    } else if clicked_act_search {
                        focus_activity_search_edit(hwnd, ctx);
                    } else if clicked_drop_input {
                        focus_drop_input_edit(hwnd, ctx);
                    } else if had_any_edit_focus {
                        {
                            let mut st = ctx.state.borrow_mut();
                            st.search_focused = false;
                            st.activity_search_focused = false;
                            st.drop_input_focused = false;
                        }
                        let _ = SetFocus(hwnd);
                        sync_dashboard_edit_visibility(hwnd, ctx);
                    }
                    ensure_ui_anim_timer(hwnd, ctx);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    let (dx, dy) = lparam_to_dip(lparam, ctx.dpi.get());
                    let hit = hit_test(&ctx.hits.borrow(), dx, dy);
                    let pressed = {
                        let mut st = ctx.state.borrow_mut();
                        let p = st.pressed.take();
                        if p.is_some() {
                            st.anim.trigger_press(false, Instant::now());
                        }
                        p
                    };
                    ensure_ui_anim_timer(hwnd, ctx);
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
                    let active_client_name = current_active_client_name(ctx);
                    let has_active_session = active_client_name.is_some();
                    let has_now_playing = has_active_session
                        && ctx
                            .last_published_now_playing
                            .lock()
                            .ok()
                            .is_some_and(|g| g.0.is_some());
                    let changed = {
                        let mut st = ctx.state.borrow_mut();
                        if st.pending_approval.is_some() {
                            false
                        } else if st.active_view == NavView::Home {
                            let (cards, _) =
                                build_home_cards_and_guests_vm(&st.combo_items, &st.search_query);
                            let own_tag = st
                                .live
                                .user_tag
                                .clone()
                                .or_else(|| st.settings.current_user_tag());
                            let has_universal =
                                resolve_universal_connect_cta(&st.search_query).is_some();
                            let has_tag_cta = !has_universal
                                && resolve_direct_tag_search_cta(
                                    &st.search_query,
                                    &st.combo_items,
                                    own_tag.as_deref(),
                                )
                                .is_some_and(|cand| {
                                    !st.cloud_search_results
                                        .iter()
                                        .any(|p| p.user_tag.eq_ignore_ascii_case(&cand))
                                });
                            let cloud_count = if has_universal {
                                0
                            } else {
                                st.cloud_search_results.len()
                            };
                            let cloud_loading = st.cloud_search_loading && !has_universal;
                            let has_search_empty_notice = !st.search_query.trim().is_empty()
                                && cards.is_empty()
                                && !has_universal
                                && cloud_count == 0
                                && !cloud_loading
                                && !has_tag_cta;
                            let max_scroll = compute_home_max_scroll(HomeScrollMetrics {
                                canvas_w: st.canvas_w,
                                canvas_h: st.canvas_h,
                                has_active_session,
                                has_phone_controls: has_active_phone_controls(
                                    &st,
                                    active_client_name.as_deref(),
                                ),
                                has_now_playing,
                                has_universal_cta: has_universal,
                                pending_friend_count: st.pending_cloud_requests.len(),
                                cloud_search_count: cloud_count,
                                cloud_search_loading: cloud_loading,
                                has_tag_cta,
                                card_count: cards.len(),
                                has_search_empty_notice,
                            });
                            if max_scroll > 0.0 {
                                let base = st.grid_scroll_y.min(max_scroll);
                                let next =
                                    (base - (delta as f32 / 120.0) * 44.0).clamp(0.0, max_scroll);
                                let ch = (next - st.grid_scroll_y).abs() > 0.5;
                                st.grid_scroll_y = next;
                                ch
                            } else if st.grid_scroll_y > 0.0 {
                                st.grid_scroll_y = 0.0;
                                true
                            } else {
                                false
                            }
                        } else if st.active_view == NavView::Activity {
                            let feed = build_unified_activity_feed(&st);
                            let count = feed
                                .filter(st.activity_filter.to_kind(), &st.activity_query)
                                .len();
                            let max_scroll =
                                compute_activity_max_scroll(count, st.canvas_w, st.canvas_h);
                            if max_scroll > 0.0 {
                                let base = st.activity_scroll_y.min(max_scroll);
                                let next =
                                    (base - (delta as f32 / 120.0) * 44.0).clamp(0.0, max_scroll);
                                let ch = (next - st.activity_scroll_y).abs() > 0.5;
                                st.activity_scroll_y = next;
                                ch
                            } else if st.activity_scroll_y > 0.0 {
                                st.activity_scroll_y = 0.0;
                                true
                            } else {
                                false
                            }
                        } else if st.active_view == NavView::Drop {
                            let max_scroll = compute_drop_max_scroll(
                                st.drop_store.len(),
                                st.canvas_w,
                                st.canvas_h,
                            );
                            if max_scroll > 0.0 {
                                let base = st.drop_scroll_y.min(max_scroll);
                                let next =
                                    (base - (delta as f32 / 120.0) * 44.0).clamp(0.0, max_scroll);
                                let ch = (next - st.drop_scroll_y).abs() > 0.5;
                                st.drop_scroll_y = next;
                                ch
                            } else if st.drop_scroll_y > 0.0 {
                                st.drop_scroll_y = 0.0;
                                true
                            } else {
                                false
                            }
                        } else if st.active_view == NavView::Share {
                            let active = st
                                .active_qr_share
                                .as_ref()
                                .is_some_and(|h| h.session.is_active());
                            let wp_active = st.active_web_portal.is_some();
                            let max_scroll = compute_share_max_scroll(
                                active,
                                wp_active,
                                st.canvas_w,
                                st.canvas_h,
                            );
                            if max_scroll > 0.0 {
                                let base = st.share_scroll_y.min(max_scroll);
                                let next =
                                    (base - (delta as f32 / 120.0) * 44.0).clamp(0.0, max_scroll);
                                let ch = (next - st.share_scroll_y).abs() > 0.5;
                                st.share_scroll_y = next;
                                ch
                            } else if st.share_scroll_y > 0.0 {
                                st.share_scroll_y = 0.0;
                                true
                            } else {
                                false
                            }
                        } else if st.active_view == NavView::Phone {
                            match st.phone_sub_tab {
                                PhoneSubTab::Photos => {
                                    let count = st
                                        .phone_data_state
                                        .as_ref()
                                        .map(|d| d.photos.len())
                                        .unwrap_or(0);
                                    let max_scroll = compute_phone_photos_max_scroll(
                                        count,
                                        st.canvas_w,
                                        st.canvas_h,
                                    );
                                    if max_scroll > 0.0 {
                                        let base = st.phone_photos_scroll_y.min(max_scroll);
                                        let next = (base - (delta as f32 / 120.0) * 44.0)
                                            .clamp(0.0, max_scroll);
                                        let ch = (next - st.phone_photos_scroll_y).abs() > 0.5;
                                        st.phone_photos_scroll_y = next;
                                        ch
                                    } else if st.phone_photos_scroll_y > 0.0 {
                                        st.phone_photos_scroll_y = 0.0;
                                        true
                                    } else {
                                        false
                                    }
                                }
                                PhoneSubTab::Messages => {
                                    let mut pt = POINT::default();
                                    let _ = GetCursorPos(&mut pt);
                                    let _ = ScreenToClient(hwnd, &mut pt);
                                    let dpi_scale = 96.0 / (ctx.dpi.get().max(96) as f32);
                                    let dx = (pt.x as f32) * dpi_scale;
                                    let (left_pane, _) = phone_sms_panes(st.canvas_w, st.canvas_h);
                                    let in_left = dx <= left_pane.x + left_pane.w;
                                    if in_left {
                                        let count = st
                                            .phone_data_state
                                            .as_ref()
                                            .map(|d| d.sms_threads.len())
                                            .unwrap_or(0);
                                        let max_scroll = compute_phone_sms_threads_max_scroll(
                                            count,
                                            st.canvas_w,
                                            st.canvas_h,
                                        );
                                        if max_scroll > 0.0 {
                                            let base =
                                                st.phone_sms_threads_scroll_y.min(max_scroll);
                                            let next = (base - (delta as f32 / 120.0) * 40.0)
                                                .clamp(0.0, max_scroll);
                                            let ch =
                                                (next - st.phone_sms_threads_scroll_y).abs() > 0.5;
                                            st.phone_sms_threads_scroll_y = next;
                                            ch
                                        } else if st.phone_sms_threads_scroll_y > 0.0 {
                                            st.phone_sms_threads_scroll_y = 0.0;
                                            true
                                        } else {
                                            false
                                        }
                                    } else {
                                        let count = st
                                            .phone_data_state
                                            .as_ref()
                                            .and_then(|pd| {
                                                st.phone_selected_thread_id
                                                    .as_deref()
                                                    .and_then(|sel| {
                                                        pd.sms_threads
                                                            .iter()
                                                            .find(|t| t.thread_id == sel)
                                                    })
                                                    .or_else(|| pd.sms_threads.first())
                                                    .map(|t| t.messages.len())
                                            })
                                            .unwrap_or(0);
                                        let max_scroll = compute_phone_sms_messages_max_scroll(
                                            count,
                                            st.canvas_w,
                                            st.canvas_h,
                                        );
                                        if max_scroll > 0.0 {
                                            let base =
                                                st.phone_sms_messages_scroll_y.min(max_scroll);
                                            let next = (base - (delta as f32 / 120.0) * 40.0)
                                                .clamp(0.0, max_scroll);
                                            let ch =
                                                (next - st.phone_sms_messages_scroll_y).abs() > 0.5;
                                            st.phone_sms_messages_scroll_y = next;
                                            ch
                                        } else if st.phone_sms_messages_scroll_y > 0.0 {
                                            st.phone_sms_messages_scroll_y = 0.0;
                                            true
                                        } else {
                                            false
                                        }
                                    }
                                }
                                PhoneSubTab::Contacts => {
                                    let count = st
                                        .phone_data_state
                                        .as_ref()
                                        .map(|d| d.contacts.len())
                                        .unwrap_or(0);
                                    let max_scroll = compute_phone_contacts_max_scroll(
                                        count,
                                        st.canvas_w,
                                        st.canvas_h,
                                    );
                                    if max_scroll > 0.0 {
                                        let base = st.phone_contacts_scroll_y.min(max_scroll);
                                        let next = (base - (delta as f32 / 120.0) * 44.0)
                                            .clamp(0.0, max_scroll);
                                        let ch = (next - st.phone_contacts_scroll_y).abs() > 0.5;
                                        st.phone_contacts_scroll_y = next;
                                        ch
                                    } else if st.phone_contacts_scroll_y > 0.0 {
                                        st.phone_contacts_scroll_y = 0.0;
                                        true
                                    } else {
                                        false
                                    }
                                }
                            }
                        } else if st.active_view == NavView::Clipboard {
                            match st.clipboard_sub_tab {
                                ClipboardSubTab::Clipboard => {
                                    let max_scroll = compute_clipboard_tab_max_scroll(
                                        st.clipboard_history.len(),
                                        st.rezume_items.len(),
                                        st.canvas_w,
                                        st.canvas_h,
                                    );
                                    if max_scroll > 0.0 {
                                        let base = st.clipboard_scroll_y.min(max_scroll);
                                        let next = (base - (delta as f32 / 120.0) * 44.0)
                                            .clamp(0.0, max_scroll);
                                        let ch = (next - st.clipboard_scroll_y).abs() > 0.5;
                                        st.clipboard_scroll_y = next;
                                        ch
                                    } else if st.clipboard_scroll_y > 0.0 {
                                        st.clipboard_scroll_y = 0.0;
                                        true
                                    } else {
                                        false
                                    }
                                }
                                ClipboardSubTab::Notifications => {
                                    let max_scroll = compute_notifications_max_scroll(
                                        st.bridged_notifications.len(),
                                        st.canvas_w,
                                        st.canvas_h,
                                    );
                                    if max_scroll > 0.0 {
                                        let base = st.notifications_scroll_y.min(max_scroll);
                                        let next = (base - (delta as f32 / 120.0) * 44.0)
                                            .clamp(0.0, max_scroll);
                                        let ch = (next - st.notifications_scroll_y).abs() > 0.5;
                                        st.notifications_scroll_y = next;
                                        ch
                                    } else if st.notifications_scroll_y > 0.0 {
                                        st.notifications_scroll_y = 0.0;
                                        true
                                    } else {
                                        false
                                    }
                                }
                            }
                        } else if st.active_view == NavView::Settings {
                            let (_, guests) =
                                build_home_cards_and_guests_vm(&st.combo_items, &st.search_query);
                            let max_scroll = compute_settings_max_scroll(
                                st.show_advanced_settings,
                                guests.len(),
                                st.canvas_w,
                                st.canvas_h,
                            );
                            if max_scroll > 0.0 {
                                let base = st.settings_scroll_y.min(max_scroll);
                                let next =
                                    (base - (delta as f32 / 120.0) * 48.0).clamp(0.0, max_scroll);
                                let ch = (next - st.settings_scroll_y).abs() > 0.5;
                                st.settings_scroll_y = next;
                                ch
                            } else if st.settings_scroll_y > 0.0 {
                                st.settings_scroll_y = 0.0;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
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
                    if cmd == ID_EDIT_SEARCH {
                        if notif == EN_SETFOCUS {
                            ctx.state.borrow_mut().search_focused = true;
                            sync_dashboard_edit_visibility(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        if notif == EN_KILLFOCUS {
                            ctx.state.borrow_mut().search_focused = false;
                            sync_dashboard_edit_visibility(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        if notif == EN_CHANGE {
                            let suppressed = ctx.state.borrow().suppress_search_change;
                            if !suppressed {
                                let new_q = read_window_text(ctx.edit_search);
                                let _ = KillTimer(hwnd, TIMER_CLOUD_SEARCH_ID);
                                let trimmed = new_q.trim().to_owned();
                                let should_cloud_search = {
                                    let mut st = ctx.state.borrow_mut();
                                    st.search_query = new_q;
                                    st.grid_scroll_y = 0.0;
                                    let eligible = trimmed.len() >= 3
                                        && !trimmed.starts_with('/')
                                        && !trimmed.starts_with('>')
                                        && !trimmed.starts_with('@')
                                        && parse_home_search_connect_input(&trimmed).is_none()
                                        && st.settings.effective_cloud_signaling_url().is_some();
                                    if !eligible {
                                        st.cloud_search_seq = st.cloud_search_seq.wrapping_add(1);
                                        st.cloud_search_results.clear();
                                        st.cloud_search_loading = false;
                                    }
                                    eligible
                                };
                                if should_cloud_search {
                                    let _ = SetTimer(
                                        hwnd,
                                        TIMER_CLOUD_SEARCH_ID,
                                        CLOUD_SEARCH_DEBOUNCE_MS,
                                        None,
                                    );
                                }
                                ensure_ui_anim_timer(hwnd, ctx);
                                sync_dashboard_edit_visibility(hwnd, ctx);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            return LRESULT(0);
                        }
                    }
                    if cmd == ID_EDIT_ACTIVITY_SEARCH {
                        if notif == EN_SETFOCUS {
                            ctx.state.borrow_mut().activity_search_focused = true;
                            sync_dashboard_edit_visibility(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        if notif == EN_KILLFOCUS {
                            ctx.state.borrow_mut().activity_search_focused = false;
                            sync_dashboard_edit_visibility(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        if notif == EN_CHANGE {
                            let suppressed = ctx.state.borrow().suppress_activity_search_change;
                            if !suppressed {
                                let new_q = read_window_text(ctx.edit_activity_search);
                                {
                                    let mut st = ctx.state.borrow_mut();
                                    st.activity_query = new_q;
                                    st.activity_scroll_y = 0.0;
                                }
                                clamp_dashboard_scrolls(ctx);
                                sync_dashboard_edit_visibility(hwnd, ctx);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            return LRESULT(0);
                        }
                    }
                    if cmd == ID_EDIT_DROP_INPUT {
                        if notif == EN_SETFOCUS {
                            ctx.state.borrow_mut().drop_input_focused = true;
                            sync_dashboard_edit_visibility(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        if notif == EN_KILLFOCUS {
                            ctx.state.borrow_mut().drop_input_focused = false;
                            sync_dashboard_edit_visibility(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        if notif == EN_CHANGE {
                            let suppressed = ctx.state.borrow().suppress_drop_input_change;
                            if !suppressed {
                                let new_t = read_window_text(ctx.edit_drop_input);
                                ctx.state.borrow_mut().drop_input_text = new_t;
                                sync_dashboard_edit_visibility(hwnd, ctx);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            return LRESULT(0);
                        }
                    }
                    if cmd == ID_EDIT_PHONE_SMS {
                        if notif == EN_SETFOCUS {
                            ctx.state.borrow_mut().phone_sms_input_focused = true;
                            sync_dashboard_edit_visibility(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        if notif == EN_KILLFOCUS {
                            ctx.state.borrow_mut().phone_sms_input_focused = false;
                            sync_dashboard_edit_visibility(hwnd, ctx);
                            let _ = InvalidateRect(hwnd, None, false);
                            return LRESULT(0);
                        }
                        if notif == EN_CHANGE {
                            let suppressed = ctx.state.borrow().suppress_phone_sms_change;
                            if !suppressed {
                                let new_t = read_window_text(ctx.edit_phone_sms);
                                ctx.state.borrow_mut().phone_sms_input_text = new_t;
                                sync_dashboard_edit_visibility(hwnd, ctx);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                            return LRESULT(0);
                        }
                    }
                    match cmd {
                        CMD_OPEN_DASHBOARD => {
                            show_dashboard_window(hwnd);
                            trigger_refresh_if_window_restored(hwnd, ctx);
                        }
                        CMD_INVITE_FRIEND => {
                            handle_dashboard_hit(hwnd, ctx, DashboardHit::InviteFriend)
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
                            let ok = write_sensitive_clipboard_text_safe(&uri);
                            set_active_view_feedback(
                                ctx,
                                if ok {
                                    tr("Link rapido copiato negli appunti!").to_owned()
                                } else {
                                    tr("Errore copia negli appunti.").to_owned()
                                },
                                !ok,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_COPY_LAN_URI => {
                            sync_live_status_from_sources(ctx);
                            let uri = ctx.state.borrow().live.pairing_uri.clone();
                            let ok = write_sensitive_clipboard_text_safe(&uri);
                            set_active_view_feedback(
                                ctx,
                                if ok {
                                    tr("Link LAN copiato!").to_owned()
                                } else {
                                    tr("Errore copia negli appunti.").to_owned()
                                },
                                !ok,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        CMD_COPY_PIN => {
                            sync_live_status_from_sources(ctx);
                            let pin = ctx.state.borrow().live.pairing_code.clone();
                            let ok = write_sensitive_clipboard_text_safe(&pin);
                            set_active_view_feedback(
                                ctx,
                                if ok {
                                    pick(
                                        format!("PIN {pin} copiato negli appunti!"),
                                        format!("PIN {pin} copied to clipboard!"),
                                    )
                                } else {
                                    tr("Errore copia negli appunti.").to_owned()
                                },
                                !ok,
                            );
                            let _ = InvalidateRect(hwnd, None, false);
                        }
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
                    if !ptr.is_null() {
                        let ctx = &*ptr;
                        ctx.state.borrow_mut().window_was_visible_active = false;
                        stop_ui_anim_timer(hwnd, ctx);
                        if let Ok(mut d2d) = ctx.d2d.try_borrow_mut() {
                            if let Some(ref mut renderer) = *d2d {
                                renderer.clear_photo_bitmap_cache();
                            }
                        }
                    }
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
                let _ = KillTimer(hwnd, TIMER_CLOUD_SEARCH_ID);
                let _ = KillTimer(hwnd, TIMER_UI_ANIM_ID);
                DragAcceptFiles(hwnd, false);
                if !ptr.is_null() {
                    let ctx = &*ptr;
                    if ctx.clipboard_listener_registered.replace(false) {
                        let _ = RemoveClipboardFormatListener(hwnd);
                    }
                    ctx.now_playing_enabled.store(false, Ordering::Release);
                    if ctx.state.borrow().now_playing_was_active {
                        let _ = crate::service::write_now_playing_ipc(&ctx.config.config_dir, None);
                    }
                    if ctx.state.borrow().ipc_file_push_active {
                        crate::service::signal_host_file_push_cancel();
                    }
                    if let Ok(map) = ctx.card_transfer_cancels.lock() {
                        for flag in map.values() {
                            flag.store(true, Ordering::SeqCst);
                        }
                    }
                    stop_active_qr_share(ctx);
                    stop_active_web_portal(ctx);
                    if let Some(ctrl) = ctx.notchie_controller.borrow_mut().take() {
                        ctrl.set_visible(false);
                        ctrl.shutdown();
                    }
                    if ctx.notchie_hotkey_registered.replace(false) {
                        let _ = UnregisterHotKey(hwnd, HOTKEY_NOTCHIE_ID);
                    }
                    cancel_pending_approval_if_open(ctx);
                    ctx.kvm_controller.borrow_mut().take();
                    ctx.kvm_active_key.borrow_mut().take();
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
            build_client_launch_args, build_friend_launch_args, build_home_cards_and_guests_vm,
            build_unified_combo_entries, codec_arg_from_combo_index,
            create_and_store_friend_invite, finalize_settings_save, format_header_update_pill,
            is_permission_denied_error_msg, load_effective_settings, normalize_codec_arg,
            parse_add_friend_input,
            parse_velox_window_version, remove_and_save_friend, resolve_viewer_relay_token_hex,
            save_settings_with_fallback,
            summarize_client_failure, upsert_and_save_friend, upsert_pair_and_save_friends,
            AddFriendInput, ComboEntry, InviteBuildParams, UpdateBusy, WINDOW_TITLE,
        };
        use crate::discovery::DiscoveredNamePeer;
        use crate::tray::{parse_tailscale_status_peers, TailscalePeer};

        const TEST_SHA: &str =
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        #[test]
        fn builds_pair_uri_and_manual_connect_args_cleanly() {
            let defaults = VeloxSettings::default();
            let uri_args = build_client_launch_args(
                "velox://pair?host=100.64.0.10&port=47984&fp=abc&code=1234",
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
                    "velox://pair?host=100.64.0.10&port=47984&fp=abc&code=1234",
                    "--codec",
                    "h264",
                    "--profile",
                    "cellular",
                    "--no-hud",
                    "--lang",
                    "it",
                ]
            );
            assert!(!uri_args.contains(&"--fullscreen".to_owned()));

            let manual_args = build_client_launch_args(
                "100.64.0.12",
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
                    "100.64.0.12:47984",
                    "--pin",
                    "MyKey123",
                    "--codec",
                    "hevc",
                    "--profile",
                    "auto",
                    "--no-hud",
                    "--lang",
                    "it",
                ]
            );
            assert_eq!(codec_arg_from_combo_index(0), "h264");
            assert_eq!(codec_arg_from_combo_index(1), "hevc");
            assert_eq!(codec_arg_from_combo_index(2), "av1");
            assert_eq!(codec_arg_from_combo_index(-1), "h264");
            assert_eq!(normalize_codec_arg("AV1"), "av1");
            assert_eq!(normalize_codec_arg("av01"), "av1");
            assert!(build_client_launch_args("   ", "", "auto", "h264", &defaults).is_err());
        }

        #[test]
        fn builds_friend_launch_args_with_ordered_endpoints_and_signaling() {
            let defaults = VeloxSettings::default();
            let friend = FriendEntry {
                velox_id: "VLX-7F3A-9C1B".to_owned(),
                user_tag: Some("MarcoPC#12345".to_owned()),
                name: "Marco-PC".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "ABCD-EFGH-JKLM-NPQR".to_owned(),
                access: FriendAccess::AskApproval,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.25".to_owned()),
                public_endpoint: Some("203.0.113.55:47984".to_owned()),
                tailscale_ip: Some("100.64.0.10".to_owned()),
                signaling_server: Some("sig.example:47985".to_owned()),
                mac_address: None,
                inbox_pubkey: None,
            };

            let args = build_friend_launch_args(&friend, None, "ultra", "hevc", &defaults)
                .expect("friend args");
            assert_eq!(
                args,
                vec![
                    "--endpoints",
                    "192.168.1.25:47984,203.0.113.55:47984,100.64.0.10:47984",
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
                    "--no-hud",
                    "--lang",
                    "it",
                ]
            );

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
            assert!(!sig_args.contains(&"--endpoints".to_owned()));
            assert!(build_friend_launch_args(&sig_only, None, "auto", "h264", &defaults).is_err());
        }

        #[test]
        fn client_settings_default_opens_windowed_and_forwards_all_custom_flags() {
            let defaults = VeloxSettings::default();
            assert!(defaults.client_windowed_default);
            assert!(!defaults.client_show_stats_hud);
            let def_args = build_client_launch_args(
                "192.168.1.10",
                "1234",
                "auto",
                "h264",
                &defaults,
            )
            .expect("default args");
            assert!(
                def_args.contains(&"--no-hud".to_owned()),
                "default client_show_stats_hud=false must forward --no-hud"
            );
            for forbidden in [
                "--fullscreen",
                "--vsync",
                "--no-immersive",
                "--no-overlay",
                "--relative-mouse",
                "--fec",
                "--no-fec",
            ] {
                assert!(
                    !def_args.contains(&forbidden.to_owned()),
                    "default settings must not emit {forbidden}"
                );
            }

            let with_hud = VeloxSettings {
                client_show_stats_hud: true,
                ..VeloxSettings::default()
            };
            let hud_args = build_client_launch_args("192.168.1.10", "1234", "auto", "h264", &with_hud)
                .expect("hud enabled args");
            assert!(!hud_args.contains(&"--no-hud".to_owned()));

            let all_custom = VeloxSettings {
                client_graphics_engine: velox_core::settings::GraphicsEngine::DirectX12,
                client_windowed_default: false,
                client_vsync: true,
                client_immersive_default: false,
                client_show_overlay_button: false,
                client_show_stats_hud: false,
                client_relative_mouse_default: true,
                client_fec_enabled: true,
                client_chroma_mode: velox_core::protocol::ChromaMode::Sharp444,
                client_target_fps: 120,
                relay_server: Some("relay.velox.test:47988".to_owned()),
                ui_language: velox_core::i18n::UiLanguage::English,
                ..VeloxSettings::default()
            };
            let custom_args = build_client_launch_args(
                "192.168.1.10",
                "1234",
                "ultra120",
                "av1",
                &all_custom,
            )
            .expect("custom args");
            for required in [
                "--codec",
                "av1",
                "--profile",
                "ultra120",
                "--renderer",
                "d3d12",
                "--fullscreen",
                "--vsync",
                "--no-immersive",
                "--no-overlay",
                "--no-hud",
                "--relative-mouse",
                "--fec",
                "--chroma",
                "444",
                "--relay",
                "relay.velox.test:47988",
                "--lang",
                "en",
            ] {
                assert!(
                    custom_args.contains(&required.to_owned()),
                    "custom settings must emit {required}"
                );
            }
        }

        #[test]
        fn home_filter_hides_offline_tailscale_noise_and_supports_live_search() {
            let saved = FriendEntry {
                velox_id: "VLX-MAIN-1111".to_owned(),
                user_tag: Some("Alice#12345".to_owned()),
                name: "PC-Fisso-Casa".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
                access: FriendAccess::Unattended,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.50".to_owned()),
                public_endpoint: None,
                tailscale_ip: Some("100.64.0.10".to_owned()),
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            };
            let lan_velox = DiscoveredNamePeer {
                name: "Portatile-Lavoro".to_owned(),
                velox_id: Some("VLX-PORT-2222".to_owned()),
                user_tag: None,
                os: "windows".to_owned(),
                ip: "192.168.1.88".to_owned(),
                lan_ip: Some("192.168.1.88".to_owned()),
                mac_address: None,
                port: 47984,
                online: true,
                velox_ready: true,
                battery_pct: None,
                charging: false,
                rtt_ms: None,
            };
            let ts_noise = vec![
                TailscalePeer {
                    name: "iphone-11".to_owned(),
                    ip: "100.69.10.1".to_owned(),
                    os: "ios".to_owned(),
                    online: false,
                },
                TailscalePeer {
                    name: "phone-beta".to_owned(),
                    ip: "100.69.10.2".to_owned(),
                    os: "android".to_owned(),
                    online: false,
                },
                TailscalePeer {
                    name: "s200".to_owned(),
                    ip: "100.69.10.3".to_owned(),
                    os: "android".to_owned(),
                    online: true, // online on Tailscale, but NOT running Velox
                },
            ];

            let combo = build_unified_combo_entries(
                &[saved],
                &HashSet::new(),
                &[lan_velox],
                &ts_noise,
            );

            // Default Home (empty query): ONLY saved PC + active LAN Velox host! Zero Tailscale noise!
            let (home_cards, _) = build_home_cards_and_guests_vm(&combo, "");
            assert_eq!(home_cards.len(), 2);
            let titles: Vec<&str> = home_cards.iter().map(|c| c.title.as_str()).collect();
            assert!(titles.contains(&"PC-Fisso-Casa"));
            assert!(titles.contains(&"Portatile-Lavoro"));
            assert!(!titles.contains(&"iphone-11"));
            assert!(!titles.contains(&"phone-beta"));
            assert!(!titles.contains(&"s200"));
            // Online LAN peer appears first since saved PC is offline here
            assert_eq!(home_cards[0].title, "Portatile-Lavoro");
            assert!(!home_cards[0].saved);
            assert!(home_cards[0].online);
            assert_eq!(home_cards[1].title, "PC-Fisso-Casa");
            assert!(home_cards[1].saved);

            // Explicit search reveals matching Tailscale peer by name
            let (search_cards, _) = build_home_cards_and_guests_vm(&combo, "beta");
            assert_eq!(search_cards.len(), 1);
            assert_eq!(search_cards[0].title, "phone-beta");
        }

        #[test]
        fn header_update_pill_is_hidden_unless_update_available_or_downloading() {
            assert_eq!(format_header_update_pill(UpdateBusy::Idle, None), (None, false));
            assert_eq!(
                format_header_update_pill(UpdateBusy::Checking, None),
                (None, false)
            );
            assert_eq!(
                format_header_update_pill(UpdateBusy::Idle, Some("v0.18.0")),
                (Some("Aggiorna v0.18.0".to_owned()), true)
            );
            assert_eq!(
                format_header_update_pill(UpdateBusy::Downloading, Some("0.18.0")),
                (Some("Download...".to_owned()), false)
            );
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

            let mut client_changed = base.clone();
            client_changed.host_fps = 30;
            client_changed.client_graphics_engine =
                velox_core::settings::GraphicsEngine::DirectX12;
            client_changed.client_windowed_default = false;
            client_changed.client_vsync = true;
            client_changed.ui_language = velox_core::i18n::UiLanguage::English;
            finalize_settings_save(
                &main_dir.join(SETTINGS_FILENAME),
                Some(&fallback_path),
                &client_changed,
                false,
                Err("failed to save settings atomically: Accesso negato. (os error 5)".to_owned()),
            )
            .expect("client local fallback succeeds");

            let merged = load_effective_settings(&main_dir, Some(&fallback_path));
            assert_eq!(merged.host_fps, 120);
            assert_eq!(
                merged.client_graphics_engine,
                velox_core::settings::GraphicsEngine::DirectX12
            );
            assert!(!merged.client_windowed_default);
            assert!(merged.client_vsync);
            assert_eq!(merged.ui_language, velox_core::i18n::UiLanguage::English);

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }

        #[test]
        fn add_friend_modal_parses_user_tags_and_rejects_self() {
            assert_eq!(
                parse_add_friend_input("  Alice#12345  ", Some("Other#11111")),
                Ok(AddFriendInput::UserTag("Alice#12345".to_owned()))
            );
            let self_err = parse_add_friend_input("alice#12345", Some("Alice#12345"))
                .expect_err("self-tag must be rejected");
            assert!(self_err.contains("te stesso"));

            let pair_err = parse_add_friend_input(
                "velox://pair?host=100.64.0.10&port=47984&fp=abc&code=1234",
                None,
            )
            .expect_err("pair link rejected");
            assert!(pair_err.contains("Connessione manuale"));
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
                mac_address: None,
                inbox_pubkey: None,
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
                    host_name: "PC-Fisso-Casa",
                    velox_id: "VLX-7F3A-9C1B",
                    user_tag: Some("Alice#12345"),
                    cert_sha256: TEST_SHA,
                    port: 47984,
                    lan_ip: "192.168.1.3",
                    public_endpoint: Some("203.0.113.10:47984"),
                    tailscale_ip: Some("100.64.0.10"),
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
                    host_name: "PC-Fisso-Casa",
                    velox_id: "VLX-7F3A-9C1B",
                    user_tag: Some("Alice#12345"),
                    cert_sha256: TEST_SHA,
                    port: 47984,
                    lan_ip: "192.168.1.3",
                    public_endpoint: None,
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
            let decoded_marco = decode_friend_code(&uri_marco).expect("decode Marco URI");
            assert_eq!(decoded_marco.name, "PC-Fisso-Casa");
            let decoded_luca = decode_friend_code(&uri_luca).expect("decode Luca URI");
            assert_eq!(decoded_luca.access, FriendAccess::ViewOnly);

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }

        #[test]
        fn parses_tailscale_status_peers_excluding_self_and_sorting_online_first() {
            let sample = "\
100.64.0.10     pc-fisso       user@  windows  -
100.64.0.13     phone-beta     user@  android  offline, last seen 3d ago
100.64.0.12     phone-alpha    user@  android  active; direct 1.2.3.4:44253
";
            let peers = parse_tailscale_status_peers(sample, Some("100.64.0.10"));
            assert_eq!(peers.len(), 2);
            assert_eq!(peers[0].ip, "100.64.0.12");
            assert!(peers[0].online);
            assert_eq!(peers[1].ip, "100.64.0.13");
            assert!(!peers[1].online);
        }

        #[test]
        fn summarizes_failures_and_parses_v018_window_version() {
            assert!(summarize_client_failure("Host paused (not accepting connections)").contains("pausa"));
            assert!(summarize_client_failure("ERROR: invalid pairing code").contains("PIN"));
            assert!(summarize_client_failure("handshake timed out").contains("raggiungibile"));
            assert!(summarize_client_failure("connection rejected by host").contains("rifiutata"));

            assert_eq!(parse_velox_window_version(WINDOW_TITLE), (0, 25, 0));
            assert!(
                parse_velox_window_version(WINDOW_TITLE)
                    > parse_velox_window_version("Velox v0.24.0")
            );

            // Verify canonical relay token parity across --fp (mixed case), --pair velox://..., and env passphrase/hex.
            let cert_lower = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
            let cert_upper = cert_lower.to_ascii_uppercase();
            let args_fp = vec![
                "--relay".to_owned(),
                "relay.example.com:47985".to_owned(),
                "--fp".to_owned(),
                cert_upper.clone(),
            ];
            let pair_uri = format!(
                "velox://pair?host=192.168.1.50&port=47984&fp={cert_upper}&code=ABCD-EFGH"
            );
            let args_pair = vec![
                "--relay".to_owned(),
                "relay.example.com:47985".to_owned(),
                "--pair".to_owned(),
                pair_uri,
            ];
            let tok_from_fp = resolve_viewer_relay_token_hex(&args_fp, None)
                .expect("token from --fp");
            let tok_from_pair = resolve_viewer_relay_token_hex(&args_pair, None)
                .expect("token from --pair");
            assert_eq!(tok_from_fp.len(), 32);
            assert_eq!(tok_from_fp, tok_from_pair);
            // Must match host canonical resolution identically.
            let host_bytes =
                velox_core::resolve_canonical_relay_token(None, Some(cert_lower), None)
                    .expect("host canonical token");
            let host_hex: String = host_bytes.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(tok_from_pair, host_hex);

            // Explicit passphrase or uppercase hex env var also canonicalizes identically.
            let env_pass_tok = resolve_viewer_relay_token_hex(&args_pair, Some("  shared-pass  "))
                .expect("token from passphrase");
            let host_pass_bytes = velox_core::resolve_canonical_relay_token(
                Some("shared-pass"),
                Some(cert_lower),
                None,
            )
            .expect("host pass token");
            let host_pass_hex: String =
                host_pass_bytes.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(env_pass_tok, host_pass_hex);

            let raw_hex_upper = "00112233445566778899AABBCCDDEEFF";
            let env_hex_tok = resolve_viewer_relay_token_hex(&args_pair, Some(raw_hex_upper))
                .expect("token from hex");
            assert_eq!(env_hex_tok, raw_hex_upper.to_ascii_lowercase());
        }

        #[test]
        fn cloud_launch_args_shareable_link_and_universal_connect_cta() {
            let defaults = VeloxSettings::default();
            let friend = FriendEntry {
                velox_id: "VLX-7F3A-9C1B".to_owned(),
                user_tag: Some("MarcoPC#12345".to_owned()),
                name: "Marco-PC".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "SECRET-FRIEND-TOKEN-99".to_owned(),
                access: FriendAccess::Unattended,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: None,
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            };
            let cloud_ctx = super::CloudLaunchContext {
                cloud_url: "https://velox-signaling.vercel.app",
                from_velox_id: "VLX-1111-2222",
                target_velox_id: "VLX-7F3A-9C1B",
            };
            let args = super::build_friend_launch_args_with_cloud(
                &friend,
                None,
                Some(cloud_ctx),
                "auto",
                "h264",
                &defaults,
            )
            .expect("cloud-only friend args must succeed without LAN/TS IPs");
            assert!(args.contains(&"--cloud-url".to_owned()));
            assert!(args.contains(&"https://velox-signaling.vercel.app".to_owned()));
            assert!(args.contains(&"--cloud-from-id".to_owned()));
            assert!(args.contains(&"VLX-1111-2222".to_owned()));
            assert!(args.contains(&"--cloud-target-id".to_owned()));
            assert!(args.contains(&"VLX-7F3A-9C1B".to_owned()));
            // Owner token must NEVER appear in argv.
            assert!(!args.iter().any(|a| a.contains("VELOX_CLOUD_OWNER_TOKEN")));

            // Shareable pair link contains lan, ts, pub, tag, pin and parses cleanly universally.
            let live = super::LiveDisplayInfo {
                port: 47984,
                pairing_code: "AB23-CD45".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                velox_id: "VLX-1111-2222".to_owned(),
                user_tag: Some("Alice#12345".to_owned()),
                device_name: "Alice-PC".to_owned(),
                host_accepting_connections: true,
                lan_ip: "192.168.1.50".to_owned(),
                tailscale_ip: Some("100.64.0.10".to_owned()),
                public_endpoint: Some("203.0.113.8:47984".to_owned()),
                mac_address: Some("AA:BB:CC:DD:EE:FF".to_owned()),
                pairing_uri: String::new(),
                tailscale_uri: None,
                signaling_server: None,
                running_as_system: false,
                service_online: true,
                active_client: None,
                active_client_rtt_ms: None,
                active_client_battery_pct: None,
                active_client_charging: false,
                active_client_network_kind: None,
            };
            let link = super::build_shareable_pair_link(&live, Some("Alice#12345"))
                .expect("build shareable link");
            assert!(link.contains("&lan=192.168.1.50"));
            assert!(link.contains("&ts=100.64.0.10"));
            assert!(link.contains("&pub=203.0.113.8%3A47984"));
            assert!(link.contains("&id=VLX-1111-2222"));
            assert!(link.contains("&tag=Alice%2312345"));
            assert!(super::resolve_universal_connect_cta(&link).is_some());

            // [B4] Extended pair URI parses `&id=` and forwards Cloud Punch args cleanly.
            let ext = velox_core::security::parse_extended_pairing_uri(&link)
                .expect("parse extended shareable link");
            assert_eq!(ext.velox_id.as_deref(), Some("VLX-1111-2222"));
            let pair_cloud_args = super::build_extended_pair_launch_args(
                &ext,
                Some(super::CloudLaunchContext {
                    cloud_url: "https://velox-signaling.vercel.app",
                    from_velox_id: "VLX-9999-8888",
                    target_velox_id: "VLX-1111-2222",
                }),
                "auto",
                "h264",
                &defaults,
            )
            .expect("build extended pair args");
            assert!(pair_cloud_args.contains(&"--endpoints".to_owned()));
            assert!(pair_cloud_args.contains(&"--cloud-url".to_owned()));
            assert!(pair_cloud_args.contains(&"--cloud-from-id".to_owned()));
            assert!(pair_cloud_args.contains(&"VLX-9999-8888".to_owned()));
            assert!(pair_cloud_args.contains(&"--cloud-target-id".to_owned()));
            assert!(pair_cloud_args.contains(&"VLX-1111-2222".to_owned()));

            // [B4] `velox://qr?...` launch args forward Cloud Punch flags and optional PIN.
            let qr_uri = velox_core::qr::build_velox_qr_uri(&velox_core::qr::QrPairTarget {
                velox_id: "VLX-1111-2222".to_owned(),
                user_tag: Some("Alice#12345".to_owned()),
                name: "Alice-PC".to_owned(),
                lan_ip: Some("192.168.1.50".to_owned()),
                tailscale_ip: None,
                port: 47984,
                cert_sha256: TEST_SHA.to_owned(),
                mac_address: Some("AA:BB:CC:DD:EE:FF".to_owned()),
            })
            .expect("build qr uri");
            let qr_args = super::build_qr_launch_args_with_cloud(
                &qr_uri,
                "AB23-CD45",
                Some(super::CloudLaunchContext {
                    cloud_url: "https://velox-signaling.vercel.app",
                    from_velox_id: "VLX-9999-8888",
                    target_velox_id: "VLX-1111-2222",
                }),
                "auto",
                "h264",
                &defaults,
            )
            .expect("build qr cloud args");
            assert!(qr_args.contains(&"--pair".to_owned()));
            assert!(qr_args.contains(&"--pin".to_owned()));
            assert!(qr_args.contains(&"AB23-CD45".to_owned()));
            assert!(qr_args.contains(&"--cloud-target-id".to_owned()));
            assert!(qr_args.contains(&"VLX-1111-2222".to_owned()));

            // [A3] Explicit 8-char Access Code triggers universal connect CTA in Home,
            // while normal 8-letter names like "Computer" or "Giovanni" must NOT be hijacked!
            let code_cta = super::resolve_universal_connect_cta("ab23-cd45")
                .expect("8-char code CTA");
            assert!(code_cta.title.contains("AB23-CD45"));
            assert!(super::resolve_universal_connect_cta("AB23CD45").is_some());
            assert!(super::resolve_universal_connect_cta("Computer").is_none());
            assert!(super::resolve_universal_connect_cta("Giovanni").is_none());
            assert!(super::resolve_universal_connect_cta("Notebook").is_none());
        }

        #[test]
        fn qr_connect_uri_encodes_direct_pair_link_and_handles_fallbacks() {
            let full_live = super::LiveDisplayInfo {
                port: 47984,
                pairing_code: "AB23-CD45".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                velox_id: "VLX-1111-2222".to_owned(),
                user_tag: Some("MaxLengthUserName_123456#98765".to_owned()),
                device_name: "Alice-Desktop-PC".to_owned(),
                host_accepting_connections: true,
                lan_ip: "192.168.1.50".to_owned(),
                tailscale_ip: Some("100.64.0.10".to_owned()),
                public_endpoint: Some("203.0.113.8:47984".to_owned()),
                mac_address: Some("AA:BB:CC:DD:EE:FF".to_owned()),
                pairing_uri: String::new(),
                tailscale_uri: None,
                signaling_server: None,
                running_as_system: false,
                service_online: true,
                active_client: None,
                active_client_rtt_ms: None,
                active_client_battery_pct: None,
                active_client_charging: false,
                active_client_network_kind: None,
            };

            // 1. Direct-access QR URI prefers complete `velox://pair?...` with all fields.
            let uri = super::build_qr_connect_uri(
                &full_live,
                Some("MaxLengthUserName_123456#98765"),
            )
            .expect("build direct QR connect URI");
            assert!(uri.starts_with("velox://pair?"));
            assert!(uri.contains("code=AB23-CD45"));
            assert!(uri.contains(&format!("fp={TEST_SHA}")));
            assert!(uri.contains("&lan=192.168.1.50"));
            assert!(uri.contains("&ts=100.64.0.10"));
            assert!(uri.contains("&pub=203.0.113.8%3A47984"));
            assert!(uri.contains("&id=VLX-1111-2222"));
            assert!(uri.contains("&tag=MaxLengthUserName_123456%2398765"));

            // 2. Full URI encodes cleanly into a Version <= 16 ISO/IEC 18004 QR Code.
            let qr = velox_core::qr::QrCode::encode(uri.as_bytes())
                .expect("QR encode full velox://pair URI");
            assert!(qr.version <= 16, "QR version {} must stay <= 16", qr.version);

            // 3. `parse_extended_pairing_uri` decodes every field losslessly.
            let parsed = velox_core::security::parse_extended_pairing_uri(&uri)
                .expect("parse direct QR velox://pair URI");
            assert_eq!(parsed.base.host, "100.64.0.10");
            assert_eq!(parsed.base.port, 47984);
            assert_eq!(parsed.base.cert_sha256, TEST_SHA);
            assert_eq!(parsed.base.pairing_code, "AB23-CD45");
            assert_eq!(parsed.lan_ip.as_deref(), Some("192.168.1.50"));
            assert_eq!(parsed.tailscale_ip.as_deref(), Some("100.64.0.10"));
            assert_eq!(parsed.public_endpoint.as_deref(), Some("203.0.113.8:47984"));
            assert_eq!(parsed.velox_id.as_deref(), Some("VLX-1111-2222"));
            assert_eq!(
                parsed.user_tag.as_deref(),
                Some("MaxLengthUserName_123456#98765")
            );

            // 4. Public-endpoint-only (no LAN/Tailscale) still produces direct `velox://pair?...`.
            let pub_only_live = super::LiveDisplayInfo {
                lan_ip: "127.0.0.1".to_owned(),
                tailscale_ip: None,
                public_endpoint: Some("203.0.113.8:47984".to_owned()),
                ..full_live.clone()
            };
            let pub_uri = super::build_qr_connect_uri(&pub_only_live, Some("Alice#12345"))
                .expect("public-endpoint-only QR URI");
            assert!(pub_uri.starts_with("velox://pair?"));
            assert!(pub_uri.contains("host=203.0.113.8"));
            assert!(pub_uri.contains("&pub=203.0.113.8%3A47984"));
            assert!(velox_core::qr::QrCode::encode(pub_uri.as_bytes()).is_ok());

            // 5. Placeholder or empty pairing code falls back cleanly to `velox://qr?...`.
            for bad_code in ["----", "---- ----", "", "   "] {
                let pending_live = super::LiveDisplayInfo {
                    pairing_code: bad_code.to_owned(),
                    ..full_live.clone()
                };
                let fallback_uri =
                    super::build_qr_connect_uri(&pending_live, Some("Alice#12345"))
                        .expect("fallback velox://qr URI");
                assert!(
                    fallback_uri.starts_with("velox://qr?"),
                    "expected velox://qr fallback for pairing_code={bad_code:?}, got {fallback_uri}"
                );
                assert!(velox_core::qr::QrCode::encode(fallback_uri.as_bytes()).is_ok());
            }

            // 6. No LAN, Tailscale, or public endpoint fails with a user-actionable message.
            let offline_live = super::LiveDisplayInfo {
                lan_ip: "127.0.0.1".to_owned(),
                tailscale_ip: None,
                public_endpoint: None,
                ..full_live
            };
            let err = super::build_qr_connect_uri(&offline_live, Some("Alice#12345"))
                .expect_err("offline host must fail QR generation");
            assert!(err.contains("Wi-Fi"));
        }

        #[test]
        fn phone_companion_qr_uri_appends_mode_cleanly_and_respects_capacity() {
            let full_live = super::LiveDisplayInfo {
                port: 47984,
                pairing_code: "AB23-CD45".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                velox_id: velox_core::friends::derive_velox_id(TEST_SHA),
                user_tag: Some("Alice#12345".to_owned()),
                device_name: "Alice-Desktop-PC".to_owned(),
                host_accepting_connections: true,
                lan_ip: "192.168.1.50".to_owned(),
                tailscale_ip: Some("100.64.0.10".to_owned()),
                public_endpoint: Some("203.0.113.8:47984".to_owned()),
                mac_address: Some("AA:BB:CC:DD:EE:FF".to_owned()),
                pairing_uri: String::new(),
                tailscale_uri: None,
                signaling_server: None,
                running_as_system: false,
                service_online: true,
                active_client: None,
                active_client_rtt_ms: None,
                active_client_battery_pct: None,
                active_client_charging: false,
                active_client_network_kind: None,
            };

            // 1. Standard LAN/Tailscale PC prefers permanent mutual-pairing `velox://qr?...&mode=companion`
            //    carrying the real PC `device_name` and `mac`, fits `MAX_QR_BYTE_CAPACITY`, and encodes cleanly.
            let qr_companion =
                super::build_phone_companion_qr_uri(&full_live, Some("Alice#12345"))
                    .expect("companion velox://qr URI");
            assert!(qr_companion.starts_with("velox://qr?"));
            assert!(qr_companion.ends_with("&mode=companion"));
            assert!(qr_companion.len() <= velox_core::qr::MAX_QR_BYTE_CAPACITY);
            let qr = velox_core::qr::QrCode::encode(qr_companion.as_bytes())
                .expect("encode companion velox://qr");
            assert!(qr.version <= 16);
            let parsed_qr = velox_core::qr::parse_velox_qr_uri(&qr_companion)
                .expect("parse_velox_qr_uri must accept &mode=companion");
            assert_eq!(parsed_qr.name, "Alice-Desktop-PC");
            assert_eq!(parsed_qr.lan_ip.as_deref(), Some("192.168.1.50"));
            assert_eq!(parsed_qr.tailscale_ip.as_deref(), Some("100.64.0.10"));
            assert_eq!(parsed_qr.mac_address.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
            assert_eq!(parsed_qr.user_tag.as_deref(), Some("Alice#12345"));

            // 2. WAN-only PC (no LAN/Tailscale, only public_endpoint + valid PIN) falls back cleanly
            //    to `velox://pair?...&mode=companion` and parses losslessly with `parse_extended_pairing_uri`.
            let wan_only_live = super::LiveDisplayInfo {
                lan_ip: "127.0.0.1".to_owned(),
                tailscale_ip: None,
                public_endpoint: Some("203.0.113.8:47984".to_owned()),
                mac_address: None,
                ..full_live
            };
            let pair_companion =
                super::build_phone_companion_qr_uri(&wan_only_live, Some("Alice#12345"))
                    .expect("WAN-only companion pair QR URI");
            assert!(pair_companion.starts_with("velox://pair?"));
            assert!(pair_companion.ends_with("&mode=companion"));
            assert!(pair_companion.len() <= velox_core::qr::MAX_QR_BYTE_CAPACITY);
            let pair_qr = velox_core::qr::QrCode::encode(pair_companion.as_bytes())
                .expect("encode WAN-only companion pair QR");
            assert!(pair_qr.version <= 16);
            let parsed_pair = velox_core::security::parse_extended_pairing_uri(&pair_companion)
                .expect("parse_extended_pairing_uri must accept &mode=companion");
            assert_eq!(parsed_pair.base.pairing_code, "AB23-CD45");
            assert_eq!(parsed_pair.base.cert_sha256, TEST_SHA);
            assert_eq!(
                parsed_pair.public_endpoint.as_deref(),
                Some("203.0.113.8:47984")
            );

            // 3. Capacity guard: when appending `&mode=companion` would exceed `MAX_QR_BYTE_CAPACITY`,
            //    fall back to the base URI instead of failing QR encoding.
            let near_limit = format!(
                "velox://pair?x={}",
                "a".repeat(velox_core::qr::MAX_QR_BYTE_CAPACITY - 18)
            );
            assert!(near_limit.len() + "&mode=companion".len() > velox_core::qr::MAX_QR_BYTE_CAPACITY);
            let guarded = super::append_companion_mode_param(near_limit.clone());
            assert_eq!(guarded, near_limit);
            assert!(guarded.len() <= velox_core::qr::MAX_QR_BYTE_CAPACITY);

            // 4. Idempotent: never duplicates `&mode=companion`.
            assert_eq!(
                super::append_companion_mode_param(qr_companion.clone()),
                qr_companion
            );
            assert_eq!(
                super::append_companion_mode_param(pair_companion.clone()),
                pair_companion
            );
        }

        #[test]
        fn multiclient_card_disconnect_targets_only_selected_card() {
            let active_names = vec!["Work-Laptop".to_owned(), "Pixel 9 Pro".to_owned()];
            let phone_state = crate::service::AetherPhoneStateIpc {
                client_id: 7,
                device_name: "Pixel 9 Pro".to_owned(),
                dnd_enabled: false,
                torch_on: false,
                ringer_mode: velox_core::protocol::AetherRingerMode::Normal,
                media_volume_pct: 50,
                call_state: velox_core::protocol::AetherCallState::Idle,
                caller_label: None,
                battery_pct: Some(80),
                charging: false,
                storage_used_gb: None,
                storage_total_gb: None,
                network_label: None,
                updated_unix: 1_700_000_000,
            };

            // Disconnecting Phone card targets client_id=7 + "Pixel 9 Pro" (NOT Work-Laptop).
            let phone_target = super::resolve_targeted_disconnect_for_card_names(
                &active_names,
                Some(&phone_state),
                None,
                "pixel 9 pro",
                true,
            )
            .expect("phone card must resolve targeted disconnect");
            assert_eq!(phone_target.target_client_id, Some(7));
            assert_eq!(phone_target.target_client_name.as_deref(), Some("Pixel 9 Pro"));

            // Disconnecting Laptop card targets only "Work-Laptop" (no phone client_id!).
            let laptop_target = super::resolve_targeted_disconnect_for_card_names(
                &active_names,
                Some(&phone_state),
                None,
                "Work-Laptop",
                false,
            )
            .expect("laptop card must resolve targeted disconnect");
            assert_eq!(laptop_target.target_client_id, None);
            assert_eq!(
                laptop_target.target_client_name.as_deref(),
                Some("Work-Laptop")
            );

            // Disconnected card resolves to None so nothing is kicked.
            assert!(super::resolve_targeted_disconnect_for_card_names(
                &active_names,
                Some(&phone_state),
                None,
                "Studio-PC",
                false,
            )
            .is_none());
        }

        #[test]
        fn phone_device_name_and_paired_phone_lookup_prefer_real_phone_in_multiclient() {
            let phone_state = crate::service::AetherPhoneStateIpc {
                client_id: 2,
                device_name: "Pixel 9 Pro XL".to_owned(),
                dnd_enabled: false,
                torch_on: false,
                ringer_mode: velox_core::protocol::AetherRingerMode::Normal,
                media_volume_pct: 60,
                call_state: velox_core::protocol::AetherCallState::Idle,
                caller_label: None,
                battery_pct: Some(82),
                charging: false,
                storage_used_gb: Some(64),
                storage_total_gb: Some(256),
                network_label: Some("Wi-Fi".to_owned()),
                updated_unix: 1_700_000_000,
            };
            let empty_data = crate::service::PhoneDataStateIpc {
                client_id: 2,
                device_name: "   ".to_owned(),
                sms_threads: Vec::new(),
                sms_permission_missing: false,
                photos: Vec::new(),
                photos_total_count: 0,
                photos_permission_missing: false,
                contacts: Vec::new(),
                contacts_permission_missing: false,
                last_sms_result: None,
                last_photo_status: None,
                last_saved_photo_path: None,
                saved_photo_ids: Vec::new(),
                updated_unix: 1_700_000_000,
            };
            let filled_data = crate::service::PhoneDataStateIpc {
                device_name: "Pixel 9 Pro XL (Data)".to_owned(),
                ..empty_data.clone()
            };

            // Multi-client: `active_client_name` is `"2 dispositivi"` while `phone_state` has real phone name.
            assert_eq!(
                super::resolve_connected_phone_device_name(
                    Some(&empty_data),
                    Some(&phone_state),
                    Some("2 dispositivi"),
                ),
                "Pixel 9 Pro XL"
            );
            assert_eq!(
                super::resolve_connected_phone_device_name(
                    Some(&filled_data),
                    Some(&phone_state),
                    Some("2 dispositivi"),
                ),
                "Pixel 9 Pro XL (Data)"
            );
            assert_eq!(
                super::resolve_connected_phone_device_name(None, None, Some("Galaxy S25")),
                "Galaxy S25"
            );
            assert_eq!(
                super::resolve_connected_phone_device_name(None, None, Some("   ")),
                crate::i18n::tr("Telefono")
            );

            // `find_paired_phone_name` skips Windows PCs and picks the first saved Android phone.
            let items = vec![
                ComboEntry::RemoteFriend {
                    entry: FriendEntry {
                        velox_id: "VLX-1111-AAAA".to_owned(),
                        user_tag: None,
                        name: "Work-Laptop".to_owned(),
                        cert_sha256: TEST_SHA.to_owned(),
                        friend_secret: "SECRET1234567890".to_owned(),
                        access: FriendAccess::Unattended,
                        os: "windows".to_owned(),
                        port: 47984,
                        lan_ip: None,
                        public_endpoint: None,
                        tailscale_ip: None,
                        signaling_server: None,
                        mac_address: None,
                        inbox_pubkey: None,
                    },
                    online: true,
                    telemetry: Default::default(),
                },
                ComboEntry::RemoteFriend {
                    entry: FriendEntry {
                        velox_id: "VLX-2222-BBBB".to_owned(),
                        user_tag: None,
                        name: "Pixel 9 Pro XL".to_owned(),
                        cert_sha256: TEST_SHA.to_owned(),
                        friend_secret: "SECRET1234567890".to_owned(),
                        access: FriendAccess::Unattended,
                        os: "android".to_owned(),
                        port: 47984,
                        lan_ip: None,
                        public_endpoint: None,
                        tailscale_ip: None,
                        signaling_server: None,
                        mac_address: None,
                        inbox_pubkey: None,
                    },
                    online: false,
                    telemetry: Default::default(),
                },
            ];
            assert_eq!(
                super::find_paired_phone_name(&items).as_deref(),
                Some("Pixel 9 Pro XL")
            );
        }

        #[test]
        fn direct_tag_search_cta_triggers_only_for_unsaved_remote_tags() {
            let saved_friend = ComboEntry::RemoteFriend {
                entry: FriendEntry {
                    velox_id: "VLX-7391-ABCD".to_owned(),
                    user_tag: Some("SavedPc#12345".to_owned()),
                    name: "PC-Salvato".to_owned(),
                    cert_sha256: TEST_SHA.to_owned(),
                    friend_secret: "SECRET1234567890".to_owned(),
                    access: FriendAccess::Unattended,
                    os: "windows".to_owned(),
                    port: 47984,
                    lan_ip: Some("192.168.1.20".to_owned()),
                    public_endpoint: None,
                    tailscale_ip: None,
                    signaling_server: None,
                    mac_address: None,
                    inbox_pubkey: None,
                },
                online: true,
                telemetry: super::PeerLiveTelemetry::default(),
            };
            let discovered_peer = ComboEntry::DiscoveredPeer(DiscoveredNamePeer {
                name: "Laptop-LAN".to_owned(),
                velox_id: Some("VLX-4444-5555".to_owned()),
                user_tag: Some("LanPeer#88888".to_owned()),
                os: "windows".to_owned(),
                ip: "192.168.1.55".to_owned(),
                lan_ip: Some("192.168.1.55".to_owned()),
                mac_address: None,
                port: 47984,
                online: true,
                velox_ready: true,
                battery_pct: None,
                charging: false,
                rtt_ms: None,
            });
            let items = vec![saved_friend, discovered_peer];

            // Valid unsaved remote tag shows canonical CTA.
            assert_eq!(
                super::resolve_direct_tag_search_cta("alice#54321", &items, Some("LocalUser#99999")),
                Some("alice#54321".to_owned())
            );
            // Already saved friend tag hides CTA (the saved card is already shown).
            assert_eq!(
                super::resolve_direct_tag_search_cta("savedpc#12345", &items, Some("LocalUser#99999")),
                None
            );
            // Already visible discovered peer tag also hides duplicate CTA.
            assert_eq!(
                super::resolve_direct_tag_search_cta("lanpeer#88888", &items, Some("LocalUser#99999")),
                None
            );
            // User's own tag never shows CTA.
            assert_eq!(
                super::resolve_direct_tag_search_cta("localuser#99999", &items, Some("LocalUser#99999")),
                None
            );
            // Plain text device name never shows CTA.
            assert_eq!(
                super::resolve_direct_tag_search_cta("PC-Ufficio", &items, Some("LocalUser#99999")),
                None
            );
        }

        #[test]
        fn mutual_friend_pair_dedups_single_card_and_revokes_both_on_remove() {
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
                user_tag: Some("AliceLaptop#73910".to_owned()),
                name: "Portatile-Lavoro".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "AAAA-2222-3333-4444".to_owned(),
                access: FriendAccess::AskApproval,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.77".to_owned()),
                public_endpoint: None,
                tailscale_ip: Some("100.64.0.10".to_owned()),
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            };
            let local_inv = FriendEntry {
                velox_id: "INV-7391-ABCD".to_owned(),
                user_tag: Some("AliceLaptop#73910".to_owned()),
                name: "Portatile-Lavoro".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "BBBB-5555-6666-7777".to_owned(),
                access: FriendAccess::AskApproval,
                os: "invite".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.77".to_owned()),
                public_endpoint: None,
                tailscale_ip: Some("100.64.0.10".to_owned()),
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            };

            upsert_pair_and_save_friends(&mut store, local_inv, remote, &friends_path)
                .expect("save mutual pair");
            assert_eq!(store.entries.len(), 2);

            let combo = build_unified_combo_entries(&store.entries, &HashSet::new(), &[], &[]);
            assert_eq!(combo.len(), 1);
            assert!(matches!(&combo[0], ComboEntry::RemoteFriend { .. }));
            let (cards, guests) = build_home_cards_and_guests_vm(&combo, "");
            assert_eq!(cards.len(), 1);
            assert!(guests.is_empty());
            assert_eq!(cards[0].title, "Portatile-Lavoro");
            assert!(cards[0].saved);

            assert!(
                remove_and_save_friend(&mut store, "VLX-7391-ABCD", &friends_path)
                    .expect("remove mutual friend")
            );
            assert!(store.entries.is_empty());

            let _ = std::fs::remove_dir_all(&tmp_dir);
        }

        #[test]
        fn distinct_velox_ids_with_same_name_stay_separate_cards() {
            let saved_a = FriendEntry {
                velox_id: "VLX-1111-AAAA".to_owned(),
                user_tag: Some("Alice#11111".to_owned()),
                name: "PC-Fisso-Casa".to_owned(),
                cert_sha256: "a".repeat(64),
                friend_secret: "AAAA-1111-2222-3333".to_owned(),
                access: FriendAccess::Unattended,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.10".to_owned()),
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            };
            let discovered_b = crate::discovery::DiscoveredNamePeer {
                name: "PC-Fisso-Casa".to_owned(),
                velox_id: Some("VLX-2222-BBBB".to_owned()),
                user_tag: Some("Alice#22222".to_owned()),
                os: "windows".to_owned(),
                ip: "192.168.1.20".to_owned(),
                lan_ip: Some("192.168.1.20".to_owned()),
                mac_address: None,
                port: 47984,
                online: true,
                velox_ready: true,
                battery_pct: None,
                charging: false,
                rtt_ms: None,
            };

            let combo = build_unified_combo_entries(
                std::slice::from_ref(&saved_a),
                &HashSet::new(),
                std::slice::from_ref(&discovered_b),
                &[],
            );
            assert_eq!(
                combo.len(),
                2,
                "same device name with different velox_id must NEVER merge"
            );
            match &combo[0] {
                super::ComboEntry::RemoteFriend { entry, online, .. } => {
                    assert_eq!(entry.velox_id, "VLX-1111-AAAA");
                    assert_eq!(
                        entry.lan_ip.as_deref(),
                        Some("192.168.1.10"),
                        "saved friend lan_ip must NOT be overwritten by a different velox_id"
                    );
                    assert!(!online);
                }
                other => panic!("expected saved RemoteFriend first, got {other:?}"),
            }
            match &combo[1] {
                super::ComboEntry::DiscoveredPeer(peer) => {
                    assert_eq!(peer.velox_id.as_deref(), Some("VLX-2222-BBBB"));
                    assert_eq!(peer.ip, "192.168.1.20");
                }
                other => panic!("expected second DiscoveredPeer card, got {other:?}"),
            }

            let (cards, _) = build_home_cards_and_guests_vm(&combo, "");
            assert_eq!(cards.len(), 2);

            // Two saved friends sharing the exact same display name but different velox_id must also remain separate.
            let saved_c = FriendEntry {
                velox_id: "VLX-3333-CCCC".to_owned(),
                user_tag: Some("Alice#33333".to_owned()),
                cert_sha256: "c".repeat(64),
                lan_ip: Some("192.168.1.30".to_owned()),
                ..saved_a.clone()
            };
            let combo_saved =
                build_unified_combo_entries(&[saved_a, saved_c], &HashSet::new(), &[], &[]);
            assert_eq!(combo_saved.len(), 2);
            let (cards_saved, _) = build_home_cards_and_guests_vm(&combo_saved, "");
            assert_eq!(cards_saved.len(), 2);
        }

        #[test]
        fn merge_discovered_velox_peers_never_merges_distinct_velox_ids_on_rfc1918_collision() {
            let local_lan_peer = DiscoveredNamePeer {
                name: "Casa-PC".to_owned(),
                velox_id: Some("VLX-AAAA-1111".to_owned()),
                user_tag: Some("Alice#11111".to_owned()),
                os: "windows".to_owned(),
                ip: "192.168.1.50".to_owned(),
                lan_ip: Some("192.168.1.50".to_owned()),
                mac_address: Some("02:11:22:33:44:55".to_owned()),
                port: 47984,
                online: true,
                velox_ready: true,
                battery_pct: None,
                charging: false,
                rtt_ms: None,
            };
            // Distinct remote PC reached via Tailscale whose own office LAN happens to also be 192.168.1.50.
            let remote_ts_peer = DiscoveredNamePeer {
                name: "Ufficio-PC".to_owned(),
                velox_id: Some("VLX-BBBB-2222".to_owned()),
                user_tag: Some("Bob#22222".to_owned()),
                os: "windows".to_owned(),
                ip: "100.64.0.99".to_owned(),
                lan_ip: Some("192.168.1.50".to_owned()),
                mac_address: Some("02:AA:BB:CC:DD:EE".to_owned()),
                port: 47984,
                online: true,
                velox_ready: true,
                battery_pct: None,
                charging: false,
                rtt_ms: None,
            };

            let merged = super::merge_discovered_velox_peers(
                vec![local_lan_peer],
                vec![remote_ts_peer],
            );
            assert_eq!(
                merged.len(),
                2,
                "distinct velox_ids sharing identical RFC1918 lan_ip must NEVER collapse"
            );
            assert!(merged
                .iter()
                .any(|p| p.velox_id.as_deref() == Some("VLX-AAAA-1111")
                    && p.mac_address.as_deref() == Some("02:11:22:33:44:55")));
            assert!(merged
                .iter()
                .any(|p| p.velox_id.as_deref() == Some("VLX-BBBB-2222")
                    && p.mac_address.as_deref() == Some("02:AA:BB:CC:DD:EE")));
        }

        #[test]
        fn wol_mac_auto_sync_and_card_can_wake_only_when_offline_saved_with_mac() {
            let mut store = FriendsStore {
                entries: vec![
                    FriendEntry {
                        velox_id: "VLX-WAKE-1111".to_owned(),
                        user_tag: Some("Gaming#11111".to_owned()),
                        name: "Gaming-PC".to_owned(),
                        cert_sha256: TEST_SHA.to_owned(),
                        friend_secret: "AAAA-1111-2222-3333".to_owned(),
                        access: FriendAccess::Unattended,
                        os: "windows".to_owned(),
                        port: 47984,
                        lan_ip: Some("192.168.1.50".to_owned()),
                        public_endpoint: None,
                        tailscale_ip: None,
                        signaling_server: None,
                        mac_address: None,
                        inbox_pubkey: None,
                    },
                    FriendEntry {
                        velox_id: "VLX-NOMAC-2222".to_owned(),
                        user_tag: None,
                        name: "Laptop-NoMac".to_owned(),
                        cert_sha256: "b".repeat(64),
                        friend_secret: "BBBB-1111-2222-3333".to_owned(),
                        access: FriendAccess::AskApproval,
                        os: "windows".to_owned(),
                        port: 47984,
                        lan_ip: Some("192.168.1.60".to_owned()),
                        public_endpoint: None,
                        tailscale_ip: None,
                        signaling_server: None,
                        mac_address: None,
                        inbox_pubkey: None,
                    },
                ],
            };

            // Conflicting velox_id sharing same LAN IP must NOT poison VLX-WAKE-1111's MAC.
            let impostor = DiscoveredNamePeer {
                name: "Gaming-PC".to_owned(),
                velox_id: Some("VLX-OTHER-9999".to_owned()),
                user_tag: None,
                os: "windows".to_owned(),
                ip: "192.168.1.50".to_owned(),
                lan_ip: Some("192.168.1.50".to_owned()),
                mac_address: Some("02:DE:AD:BE:EF:00".to_owned()),
                port: 47984,
                online: true,
                velox_ready: true,
                battery_pct: None,
                charging: false,
                rtt_ms: None,
            };
            assert!(!super::sync_discovered_macs_to_store(&mut store, &[impostor]));
            assert_eq!(store.entries[0].mac_address, None);

            // Real peer matching velox_id learns & normalizes MAC.
            let real_peer = DiscoveredNamePeer {
                name: "Gaming-PC".to_owned(),
                velox_id: Some("VLX-WAKE-1111".to_owned()),
                user_tag: Some("Gaming#11111".to_owned()),
                os: "windows".to_owned(),
                ip: "192.168.1.50".to_owned(),
                lan_ip: Some("192.168.1.50".to_owned()),
                mac_address: Some("02-1a-2b-3c-4d-5e".to_owned()),
                port: 47984,
                online: true,
                velox_ready: true,
                battery_pct: None,
                charging: false,
                rtt_ms: None,
            };
            assert!(super::sync_discovered_macs_to_store(
                &mut store,
                std::slice::from_ref(&real_peer)
            ));
            assert_eq!(
                store.entries[0].mac_address.as_deref(),
                Some("02:1A:2B:3C:4D:5E")
            );
            // Calling again with identical MAC reports no redundant disk write.
            assert!(!super::sync_discovered_macs_to_store(
                &mut store,
                std::slice::from_ref(&real_peer)
            ));

            // While Gaming-PC is ONLINE -> can_wake MUST be false (shows normal "Connetti").
            let combo_online = build_unified_combo_entries(
                &store.entries,
                &HashSet::new(),
                &[real_peer],
                &[],
            );
            let (cards_online, _) = build_home_cards_and_guests_vm(&combo_online, "");
            let gaming_online = cards_online
                .iter()
                .find(|c| c.title == "Gaming-PC")
                .expect("gaming card");
            assert!(gaming_online.online);
            assert!(!gaming_online.can_wake);

            // Once Gaming-PC goes OFFLINE -> can_wake MUST be true; Laptop-NoMac stays false!
            let combo_offline =
                build_unified_combo_entries(&store.entries, &HashSet::new(), &[], &[]);
            let (cards_offline, _) = build_home_cards_and_guests_vm(&combo_offline, "");
            let gaming_offline = cards_offline
                .iter()
                .find(|c| c.title == "Gaming-PC")
                .expect("gaming offline card");
            let nomac_offline = cards_offline
                .iter()
                .find(|c| c.title == "Laptop-NoMac")
                .expect("nomac offline card");
            assert!(!gaming_offline.online);
            assert!(gaming_offline.can_wake);
            assert!(!nomac_offline.online);
            assert!(!nomac_offline.can_wake);
        }

        #[test]
        fn quick_commands_top_card_selection_and_kvm_cycling_behave_cleanly() {
            use velox_core::settings::KvmEdge;

            assert_eq!(super::parse_quick_command("/qr"), super::QuickCommandAction::OpenQr);
            assert_eq!(super::parse_quick_command("  QR  "), super::QuickCommandAction::OpenQr);
            assert_eq!(
                super::parse_quick_command("/PAUSA"),
                super::QuickCommandAction::ToggleAccepting
            );
            assert_eq!(
                super::parse_quick_command("pausa"),
                super::QuickCommandAction::ToggleAccepting
            );
            assert_eq!(
                super::parse_quick_command("/impostazioni"),
                super::QuickCommandAction::OpenSettings
            );
            assert_eq!(
                super::parse_quick_command("/rinomina"),
                super::QuickCommandAction::RenameThisPc
            );
            assert_eq!(
                super::parse_quick_command("/aggiorna"),
                super::QuickCommandAction::CheckOrApplyUpdate
            );
            assert_eq!(
                super::parse_quick_command("/pause"),
                super::QuickCommandAction::ToggleAccepting
            );
            assert_eq!(
                super::parse_quick_command("/settings"),
                super::QuickCommandAction::OpenSettings
            );
            assert_eq!(
                super::parse_quick_command("/rename"),
                super::QuickCommandAction::RenameThisPc
            );
            assert_eq!(
                super::parse_quick_command("/update"),
                super::QuickCommandAction::CheckOrApplyUpdate
            );
            assert_eq!(super::parse_quick_command("/kvm"), super::QuickCommandAction::ToggleKvm);
            assert_eq!(
                super::parse_quick_command("> activity"),
                super::QuickCommandAction::OpenActivity
            );
            assert_eq!(
                super::parse_quick_command("> drop"),
                super::QuickCommandAction::OpenDrop
            );
            assert_eq!(
                super::parse_quick_command("> qr-file"),
                super::QuickCommandAction::StartQrShareFile
            );
            assert_eq!(
                super::parse_quick_command("> theme"),
                super::QuickCommandAction::CycleThemeMode
            );
            assert_eq!(
                super::parse_quick_command("> style"),
                super::QuickCommandAction::ToggleStyleMode
            );
            assert_eq!(
                super::parse_quick_command("@Pixel 9"),
                super::QuickCommandAction::ConnectDeviceByPrefix("Pixel 9".to_owned())
            );
            assert_eq!(
                super::parse_quick_command("Gaming-PC"),
                super::QuickCommandAction::ConnectTopResult
            );

            // Top search card selection prefers first Online card, falling back to first visible.
            let cards = vec![
                super::DeviceCardVm {
                    index: 0,
                    title: "Offline-PC".to_owned(),
                    icon: super::DeviceIconKind::WindowsPc,
                    online: false,
                    saved: true,
                    can_wake: false,
                    latency_ms: None,
                    rtt_ms: None,
                    network_badge: None,
                    battery_pct: None,
                    battery_charging: false,
                    transfer: None,
                },
                super::DeviceCardVm {
                    index: 3,
                    title: "Online-PC".to_owned(),
                    icon: super::DeviceIconKind::WindowsPc,
                    online: true,
                    saved: true,
                    can_wake: false,
                    latency_ms: Some(4),
                    rtt_ms: Some(4),
                    network_badge: Some("LAN".to_owned()),
                    battery_pct: None,
                    battery_charging: false,
                    transfer: None,
                },
            ];
            assert_eq!(super::select_top_search_card_index(&cards), Some(3));
            assert_eq!(super::select_top_search_card_index(&cards[..1]), Some(0));
            assert_eq!(super::select_top_search_card_index(&[]), None);

            // KVM edge cycle follows: Off -> Right -> Left -> Top -> Bottom -> Off.
            assert_eq!(super::next_kvm_edge(KvmEdge::Off), KvmEdge::Right);
            assert_eq!(super::next_kvm_edge(KvmEdge::Right), KvmEdge::Left);
            assert_eq!(super::next_kvm_edge(KvmEdge::Left), KvmEdge::Top);
            assert_eq!(super::next_kvm_edge(KvmEdge::Top), KvmEdge::Bottom);
            assert_eq!(super::next_kvm_edge(KvmEdge::Bottom), KvmEdge::Off);

            // KVM target cycling iterates deterministically through saved remote friends.
            let f1 = FriendEntry {
                velox_id: "VLX-1111-1111".to_owned(),
                user_tag: None,
                name: "Alpha".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
                access: FriendAccess::Unattended,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.10".to_owned()),
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            };
            let f2 = FriendEntry {
                velox_id: "VLX-2222-2222".to_owned(),
                name: "Beta".to_owned(),
                ..f1.clone()
            };
            let friends = vec![f1, f2];
            assert_eq!(
                super::next_kvm_target_id(None, &friends).as_deref(),
                Some("VLX-1111-1111")
            );
            assert_eq!(
                super::next_kvm_target_id(Some("VLX-1111-1111"), &friends).as_deref(),
                Some("VLX-2222-2222")
            );
            assert_eq!(
                super::next_kvm_target_id(Some("VLX-2222-2222"), &friends).as_deref(),
                Some("VLX-1111-1111")
            );
            assert_eq!(super::next_kvm_target_id(None, &[]), None);

            // Auto-selection repairs None OR deleted/stale KVM target IDs to the first valid friend.
            assert_eq!(
                super::resolve_valid_kvm_target_id(None, &friends).as_deref(),
                Some("VLX-1111-1111")
            );
            assert_eq!(
                super::resolve_valid_kvm_target_id(Some("VLX-2222-2222"), &friends).as_deref(),
                Some("VLX-2222-2222")
            );
            assert_eq!(
                super::resolve_valid_kvm_target_id(Some("VLX-9999-DELETED"), &friends).as_deref(),
                Some("VLX-1111-1111")
            );
            assert_eq!(
                super::resolve_valid_kvm_target_id(Some("VLX-9999-DELETED"), &[]),
                None
            );
        }

        #[test]
        fn sprint2_card_transfer_and_clipboard_format_helpers_are_safe() {
            assert_eq!(super::format_compact_bytes(512), "512 B");
            assert_eq!(super::format_compact_bytes(4_096), "4 KB");
            assert_eq!(super::format_compact_bytes(18 * 1024 * 1024), "18.0 MB");
            assert_eq!(super::format_compact_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");

            assert_eq!(super::sanitize_transfer_root_name("../evil\\:name\u{202E}.zip"), "evilname.zip");
            assert_eq!(super::sanitize_transfer_root_name("   ...  "), "files");

            let one = vec![std::path::PathBuf::from(r"C:\Users\Alice\report.pdf")];
            assert_eq!(super::summarize_paths_label(&one), "report.pdf");
            let many = vec![
                std::path::PathBuf::from(r"C:\Users\Alice\report.pdf"),
                std::path::PathBuf::from(r"C:\Users\Alice\slides.pptx"),
                std::path::PathBuf::from(r"C:\Users\Alice\notes.txt"),
            ];
            assert_eq!(super::summarize_paths_label(&many), "report.pdf (+2)");

            assert!(matches!(
                super::format_relative_clipboard_time(1000, 1000).as_str(),
                "ora" | "now"
            ));
            assert!(matches!(
                super::format_relative_clipboard_time(1000, 1030).as_str(),
                "ora" | "now"
            ));
            assert!(matches!(
                super::format_relative_clipboard_time(1000, 1180).as_str(),
                "3m fa" | "3m ago"
            ));
            assert!(matches!(
                super::format_relative_clipboard_time(1000, 8200).as_str(),
                "2h fa" | "2h ago"
            ));
            assert!(matches!(
                super::format_relative_clipboard_time(1000, 1000 + 172_800).as_str(),
                "2g fa" | "2d ago"
            ));

            let f = FriendEntry {
                velox_id: "VLX-ABCD-1234".to_owned(),
                user_tag: None,
                name: "Gaming-PC".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
                access: FriendAccess::Unattended,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.50".to_owned()),
                public_endpoint: None,
                tailscale_ip: None,
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            };
            assert_eq!(
                super::card_transfer_key_for_combo(&ComboEntry::RemoteFriend {
                    entry: f,
                    online: true,
                    telemetry: super::PeerLiveTelemetry::default(),
                }),
                "id:vlx-abcd-1234"
            );
            assert_eq!(
                super::card_transfer_key_for_name("  Pixel 9  "),
                "name:pixel 9"
            );

            // Defense-in-depth sensitive Velox URI clipboard filter.
            assert!(super::is_sensitive_velox_clipboard_text(
                "  VELOX://PAIR?host=1.2.3.4&pin=123456 "
            ));
            assert!(super::is_sensitive_velox_clipboard_text(
                "velox://friend?id=VLX-1234-5678&secret=AAAA"
            ));
            assert!(!super::is_sensitive_velox_clipboard_text(
                "https://velox.app/docs"
            ));

            // Remote clipboard purge on disconnect retains local clips in order.
            let mut hist = velox_core::clipboard_history::ClipboardHistory::new();
            hist.push_text_with_source("local-1", false, 100, Some("PC"));
            hist.push_text_with_source("remote-1", true, 101, Some("Pixel 9"));
            hist.push_text_with_source("local-2", false, 102, Some("PC"));
            hist.push_text_with_source("remote-2", true, 103, Some("Pixel 9"));
            assert!(super::retain_local_clipboard_entries(&mut hist));
            assert!(!super::retain_local_clipboard_entries(&mut hist));
            assert_eq!(hist.len(), 2);
            assert_eq!(hist.entries()[0].text, "local-2");
            assert_eq!(hist.entries()[1].text, "local-1");
            assert!(hist.entries().iter().all(|e| !e.from_remote));

            // Case-B headless card drop validation blocks UNC, ADS, and sensitive system/credential paths.
            for bad in [
                r"\\evil\share\file.txt",
                r"C:\ProgramData\Velox\friends.json",
                r"C:\Windows\System32\drivers\etc\hosts",
                r"C:\Users\Alice\.ssh\id_ed25519",
                r"C:\Users\Alice\AppData\Local\secret.db",
                r"C:\Temp\note.txt:ads",
            ] {
                assert!(
                    super::scan_card_drop_paths(&[std::path::PathBuf::from(bad)]).is_err(),
                    "scan_card_drop_paths must reject {bad}"
                );
            }
        }

        #[test]
        fn dashboard_card_telemetry_merges_discovery_tailscale_and_live_service_override() {
            let saved_laptop = FriendEntry {
                velox_id: "VLX-LAP-1111".to_owned(),
                user_tag: Some("Laptop#11111".to_owned()),
                name: "ThinkPad-X1".to_owned(),
                cert_sha256: TEST_SHA.to_owned(),
                friend_secret: "AAAA-BBBB-CCCC-DDDD".to_owned(),
                access: FriendAccess::Unattended,
                os: "windows".to_owned(),
                port: 47984,
                lan_ip: Some("192.168.1.40".to_owned()),
                public_endpoint: None,
                tailscale_ip: Some("100.64.0.40".to_owned()),
                signaling_server: None,
                mac_address: None,
                inbox_pubkey: None,
            };
            let discovered_laptop = DiscoveredNamePeer {
                name: "ThinkPad-X1".to_owned(),
                velox_id: Some("VLX-LAP-1111".to_owned()),
                user_tag: Some("Laptop#11111".to_owned()),
                os: "windows".to_owned(),
                ip: "192.168.1.40".to_owned(),
                lan_ip: Some("192.168.1.40".to_owned()),
                mac_address: None,
                port: 47984,
                online: true,
                velox_ready: true,
                battery_pct: Some(72),
                charging: false,
                rtt_ms: Some(4),
            };
            let discovered_phone = DiscoveredNamePeer {
                name: "Pixel-9".to_owned(),
                velox_id: Some("VLX-PHN-2222".to_owned()),
                user_tag: Some("Pixel#22222".to_owned()),
                os: "android".to_owned(),
                ip: "100.64.0.88".to_owned(),
                lan_ip: None,
                mac_address: None,
                port: 47984,
                online: true,
                velox_ready: true,
                battery_pct: Some(84),
                charging: true,
                rtt_ms: Some(28),
            };
            let ts_only_peer = TailscalePeer {
                name: "Office-Box".to_owned(),
                ip: "100.64.0.77".to_owned(),
                os: "linux".to_owned(),
                online: true,
            };

            let combo = build_unified_combo_entries(
                std::slice::from_ref(&saved_laptop),
                &HashSet::new(),
                &[discovered_laptop, discovered_phone],
                std::slice::from_ref(&ts_only_peer),
            );
            let (mut cards, _) = build_home_cards_and_guests_vm(&combo, "");
            let laptop = cards
                .iter()
                .find(|c| c.title == "ThinkPad-X1")
                .expect("saved laptop card");
            assert_eq!(laptop.rtt_ms, Some(4));
            assert_eq!(laptop.network_badge.as_deref(), Some("LAN"));
            assert_eq!(laptop.battery_pct, Some(72));
            assert!(!laptop.battery_charging);

            let phone = cards
                .iter()
                .find(|c| c.title == "Pixel-9")
                .expect("discovered phone card");
            assert_eq!(phone.rtt_ms, Some(28));
            assert_eq!(phone.network_badge.as_deref(), Some("TS"));
            assert_eq!(phone.battery_pct, Some(84));
            assert!(phone.battery_charging);

            // Tailscale peer surfaced via search gets `"TS"` badge (never raw IP!).
            let (ts_cards, _) = build_home_cards_and_guests_vm(&combo, "office");
            assert_eq!(ts_cards.len(), 1);
            assert_eq!(ts_cards[0].network_badge.as_deref(), Some("TS"));
            assert_eq!(ts_cards[0].battery_pct, None);

            // Real-time `ServiceLiveStatus` override updates active client card cleanly and
            // rejects raw IPs in `network_kind`.
            super::apply_active_client_telemetry_to_cards(
                &mut cards,
                Some("Pixel-9"),
                Some(9),
                Some(91),
                true,
                Some("5G"),
            );
            let phone_live = cards
                .iter()
                .find(|c| c.title == "Pixel-9")
                .expect("updated phone card");
            assert_eq!(phone_live.rtt_ms, Some(9));
            assert_eq!(phone_live.battery_pct, Some(91));
            assert!(phone_live.battery_charging);
            assert_eq!(phone_live.network_badge.as_deref(), Some("5G"));

            // Ensure raw IP strings are never allowed through `normalize_network_badge_label`.
            assert_eq!(super::normalize_network_badge_label("192.168.1.40"), None);
            assert_eq!(super::normalize_network_badge_label("100.64.0.88"), None);
            assert_eq!(
                super::normalize_network_badge_label("Wi-Fi").as_deref(),
                Some("Wi-Fi")
            );
            assert_eq!(
                super::normalize_network_badge_label("Relay").as_deref(),
                Some("Relay")
            );
        }

        #[test]
        fn sprint4b_rezume_builder_and_notification_balloon_rate_limit_and_sanitization() {
            use crate::ui_d2d::{ClipboardSubTab, NavView};
            // 1. ReZume clip builder turns safe URLs into `Url` and plain text into `TextNote`.
            let url_item = super::build_ipc_rezume_item_from_clip(
                7,
                "https://example.com/watch?v=42",
                "Workstation-PC",
                1_700_000_000,
            )
            .expect("valid URL rezume item");
            assert_eq!(url_item.kind, velox_core::AetherRezumeKind::Url);
            assert_eq!(url_item.payload, "https://example.com/watch?v=42");
            assert_eq!(url_item.source_device, "Workstation-PC");

            let text_item = super::build_ipc_rezume_item_from_clip(
                8,
                "Spesa:\n- Caffè\u{202E}rtl",
                "PC\x07Casa",
                1_700_000_001,
            )
            .expect("valid TextNote rezume item");
            assert_eq!(text_item.kind, velox_core::AetherRezumeKind::TextNote);
            assert!(!text_item.payload.contains('\u{202E}'));
            assert!(!text_item.source_device.contains('\x07'));

            // Unsafe javascript URL falls back cleanly to TextNote (never Url).
            let js_item = super::build_ipc_rezume_item_from_clip(
                9,
                "javascript:alert(1)",
                "PC",
                1_700_000_002,
            )
            .expect("text note fallback");
            assert_eq!(js_item.kind, velox_core::AetherRezumeKind::TextNote);

            // Empty text rejected cleanly.
            assert!(super::build_ipc_rezume_item_from_clip(10, "   \r\n ", "PC", 10).is_err());

            // 2. Tray balloon sanitization strips control & Bidi chars cleanly.
            let notif = crate::service::IpcBridgedNotification {
                notification_id: "n-1".to_owned(),
                app_name: "WhatsApp\u{202E}\x00".to_owned(),
                package_name: "com.whatsapp".to_owned(),
                title: "Marco\r\n".to_owned(),
                body: "Arrivo tra 5 minuti\x07!".to_owned(),
                timestamp_ms: 1_700_000_000_000,
                source_device: "Pixel 9".to_owned(),
            };
            let (b_title, b_body) = super::build_notification_balloon_strings(&notif);
            assert!(b_title.contains("WhatsApp"));
            assert!(!b_title.contains('\u{202E}'));
            assert!(!b_title.contains('\0'));
            assert!(b_body.contains("Marco: Arrivo tra 5 minuti!"));
            assert!(!b_body.contains('\x07'));

            // 3. Balloon rate limit (>= 3s) & suppression when already viewing Notifiche tab.
            let t0 = std::time::Instant::now();
            assert!(!super::should_emit_notification_balloon(
                true,
                NavView::Clipboard,
                ClipboardSubTab::Notifications,
                None,
                t0
            ));
            assert!(super::should_emit_notification_balloon(
                true,
                NavView::Clipboard,
                ClipboardSubTab::Clipboard,
                None,
                t0
            ));
            assert!(super::should_emit_notification_balloon(
                true,
                NavView::Home,
                ClipboardSubTab::Notifications,
                None,
                t0
            ));
            assert!(super::should_emit_notification_balloon(
                false,
                NavView::Clipboard,
                ClipboardSubTab::Notifications,
                None,
                t0
            ));
            assert!(!super::should_emit_notification_balloon(
                false,
                NavView::Home,
                ClipboardSubTab::Clipboard,
                Some(t0),
                t0 + std::time::Duration::from_secs(2)
            ));
            assert!(super::should_emit_notification_balloon(
                false,
                NavView::Home,
                ClipboardSubTab::Clipboard,
                Some(t0),
                t0 + std::time::Duration::from_secs(3)
            ));
        }

        #[test]
        fn resolve_local_lan_ipv4_accepts_private_and_link_local_and_rejects_public_wan() {
            use std::net::Ipv4Addr;
            assert_eq!(
                super::resolve_local_lan_ipv4("192.168.1.42"),
                Some(Ipv4Addr::new(192, 168, 1, 42))
            );
            assert_eq!(
                super::resolve_local_lan_ipv4("10.0.0.5"),
                Some(Ipv4Addr::new(10, 0, 0, 5))
            );
            assert_eq!(
                super::resolve_local_lan_ipv4("172.16.4.9"),
                Some(Ipv4Addr::new(172, 16, 4, 9))
            );
            assert_eq!(
                super::resolve_local_lan_ipv4("169.254.12.34"),
                Some(Ipv4Addr::new(169, 254, 12, 34))
            );

            // Public WAN / loopback / unspecified / CGNAT must NEVER be accepted from `live_lan_ip`.
            for bad in ["8.8.8.8", "203.0.113.10", "127.0.0.1", "0.0.0.0", "100.64.0.1"] {
                let parsed: Ipv4Addr = bad.parse().unwrap();
                if let Some(res) = super::resolve_local_lan_ipv4(bad) {
                    assert_ne!(res, parsed, "public/non-LAN IP {bad} must be rejected");
                    assert!(
                        res.is_private() || res.is_link_local(),
                        "fallback IP must remain strictly LAN-only: {res}"
                    );
                }
            }
        }

        #[test]
        fn format_phone_data_status_detail_humanizes_all_known_codes() {
            for code in [
                "open_velox_on_phone",
                "camera_opened",
                "camera_unavailable",
                "camera_permission_denied",
                "uploaded",
                "upload_failed",
                "sms_permission_missing",
                "invalid_recipient",
            ] {
                let msg = super::format_phone_data_status_detail(code, false);
                assert!(!msg.is_empty());
                assert_ne!(msg, code, "raw snake_case status code leaked: {code}");
                assert!(!msg.contains('_'), "unexpected underscore in humanized message: {msg}");
            }
            assert!(!super::format_phone_data_status_detail("", true).is_empty());
            assert!(!super::format_phone_data_status_detail("", false).is_empty());
            assert_eq!(
                super::format_phone_data_status_detail("Custom detail", true),
                "Custom detail"
            );
        }

        #[test]
        fn select_live_wol_bridges_uses_inbox_online_and_excludes_offline_peers() {
            use std::collections::HashMap;
            use crate::cloud_signaling::CloudPeerSummary;
            let candidates = vec![
                super::WolBridgeCandidate {
                    name: "Pixel Home".to_owned(),
                    velox_id: "VLX-PHON-1111".to_owned(),
                    friend_secret: "SEC-PHONE-1111-2222".to_owned(),
                    is_windows: false,
                    cached_online: false,
                },
                super::WolBridgeCandidate {
                    name: "Paused PC".to_owned(),
                    velox_id: "VLX-PAUS-2222".to_owned(),
                    friend_secret: "SEC-PAUSE-1111-2222".to_owned(),
                    is_windows: true,
                    cached_online: false,
                },
                super::WolBridgeCandidate {
                    name: "Dead Laptop".to_owned(),
                    velox_id: "VLX-DEAD-3333".to_owned(),
                    friend_secret: "SEC-DEAD-1111-2222".to_owned(),
                    is_windows: true,
                    cached_online: true,
                },
            ];
            let mut live = HashMap::new();
            live.insert(
                "VLX-PHON-1111".to_owned(),
                CloudPeerSummary {
                    velox_id: "VLX-PHON-1111".to_owned(),
                    user_tag: "Phone#11111".to_owned(),
                    display_name: "Pixel Home".to_owned(),
                    os: "android".to_owned(),
                    online: false,
                    inbox_online: true,
                    cert_sha256: "0".repeat(64),
                    inbox_pubkey: "A".repeat(44),
                },
            );
            live.insert(
                "VLX-PAUS-2222".to_owned(),
                CloudPeerSummary {
                    velox_id: "VLX-PAUS-2222".to_owned(),
                    user_tag: "PC#22222".to_owned(),
                    display_name: "Paused PC".to_owned(),
                    os: "windows".to_owned(),
                    online: false,
                    inbox_online: true,
                    cert_sha256: "1".repeat(64),
                    inbox_pubkey: "B".repeat(44),
                },
            );
            live.insert(
                "VLX-DEAD-3333".to_owned(),
                CloudPeerSummary {
                    velox_id: "VLX-DEAD-3333".to_owned(),
                    user_tag: "Dead#33333".to_owned(),
                    display_name: "Dead Laptop".to_owned(),
                    os: "windows".to_owned(),
                    online: false,
                    inbox_online: false,
                    cert_sha256: "2".repeat(64),
                    inbox_pubkey: "C".repeat(44),
                },
            );

            let selected = super::select_live_wol_bridges(&candidates, Some(&live));
            assert_eq!(selected.len(), 2);
            // Paused Windows PC with inbox_online=true ranks first, Android phone with inbox_online=true ranks second,
            // Dead Laptop with online=false & inbox_online=false is excluded even though cached_online was true.
            assert_eq!(selected[0].1, "VLX-PAUS-2222");
            assert_eq!(selected[1].1, "VLX-PHON-1111");
        }

        #[test]
        fn active_client_phone_detection_and_dnd_balloon_suppression_behave_strictly() {
            let items = vec![
                ComboEntry::RemoteFriend {
                    entry: FriendEntry {
                        velox_id: "VLX-ANDR-1111".to_owned(),
                        user_tag: None,
                        name: "Pixel 9 Pro".to_owned(),
                        cert_sha256: "0".repeat(64),
                        friend_secret: "ABCD-EFGH-IJKL-MNOP".to_owned(),
                        access: FriendAccess::AskApproval,
                        os: "android".to_owned(),
                        port: 47984,
                        lan_ip: None,
                        public_endpoint: None,
                        tailscale_ip: None,
                        signaling_server: None,
                        mac_address: None,
                        inbox_pubkey: None,
                    },
                    online: true,
                    telemetry: Default::default(),
                },
                ComboEntry::RemoteFriend {
                    entry: FriendEntry {
                        velox_id: "VLX-WINP-2222".to_owned(),
                        user_tag: None,
                        name: "Gaming-PC".to_owned(),
                        cert_sha256: "1".repeat(64),
                        friend_secret: "QRST-UVWX-2345-6789".to_owned(),
                        access: FriendAccess::AskApproval,
                        os: "windows".to_owned(),
                        port: 47984,
                        lan_ip: None,
                        public_endpoint: None,
                        tailscale_ip: None,
                        signaling_server: None,
                        mac_address: None,
                        inbox_pubkey: None,
                    },
                    online: true,
                    telemetry: Default::default(),
                },
            ];
            // Known Android peer -> true; known Windows PC -> false; unknown guest PC -> false!
            assert!(super::combo_items_match_android_peer(&items, "Pixel 9 Pro"));
            assert!(!super::combo_items_match_android_peer(&items, "Gaming-PC"));
            assert!(!super::combo_items_match_android_peer(
                &items,
                "Unknown Guest Laptop"
            ));

            // DND balloon suppression requires BOTH follow_phone_dnd=true AND phone dnd_enabled=true.
            let dnd_on = crate::service::AetherPhoneStateIpc {
                client_id: 1,
                device_name: "Pixel 9 Pro".to_owned(),
                dnd_enabled: true,
                torch_on: false,
                ringer_mode: velox_core::protocol::AetherRingerMode::Normal,
                media_volume_pct: 50,
                call_state: velox_core::protocol::AetherCallState::Idle,
                caller_label: None,
                battery_pct: Some(12),
                charging: false,
                storage_used_gb: None,
                storage_total_gb: None,
                network_label: None,
                updated_unix: 1_700_000_000,
            };
            let mut dnd_off = dnd_on.clone();
            dnd_off.dnd_enabled = false;
            assert!(super::should_suppress_balloon_for_phone_dnd(
                true,
                Some(&dnd_on)
            ));
            assert!(!super::should_suppress_balloon_for_phone_dnd(
                false,
                Some(&dnd_on)
            ));
            assert!(!super::should_suppress_balloon_for_phone_dnd(
                true,
                Some(&dnd_off)
            ));
            assert!(!super::should_suppress_balloon_for_phone_dnd(true, None));
        }
    }
}
