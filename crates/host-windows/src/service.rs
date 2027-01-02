//! Windows `NT AUTHORITY\SYSTEM` Service supervisor, Secure Desktop switching (UAC / Lock Screen),
//! official `Ctrl+Alt+Del` (`SendSAS`) injection, and Companion Dashboard live-status IPC.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Windows Service Control Manager (SCM) service name.
pub const SERVICE_NAME: &str = "VeloxService";
/// Named kernel event signaled while the `NT AUTHORITY\SYSTEM` interactive host child is alive.
pub const SYSTEM_HOST_ALIVE_EVENT: &str = "Global\\VeloxSystemHostAlive";
/// Named kernel event signaled by `VeloxService` to request graceful shutdown of `--system-host`.
pub const SYSTEM_HOST_STOP_EVENT: &str = "Global\\VeloxSystemHostStop";
/// Named kernel mutex created by `VeloxService` and held by the active `Velox.exe` UI/Tray process.
/// When nobody holds this mutex (Velox closed or not opened), `VeloxService` stays dormant with
/// zero listening sockets and refuses all incoming connections.
pub const UI_ACTIVE_MUTEX: &str = "Global\\VeloxUiActive";
/// Auto-reset wake event signaled when `Velox.exe` opens or closes so `VeloxService` starts/stops
/// `--system-host` within milliseconds.
pub const UI_WAKE_EVENT: &str = "Global\\VeloxUiWake";
/// Auto-reset event signaled by a non-elevated `Velox.exe` click so `VeloxService` launches
/// `C:\Program Files\Velox\Velox.exe` using the console Administrator's linked elevated token
/// (zero UAC prompt; strictly denied for non-Administrator users).
pub const UI_REQUEST_LAUNCH_EVENT: &str = "Global\\VeloxRequestUiLaunch";
/// Auto-reset event signaled by `VeloxService` when an elevated `Velox.exe` Dashboard is already
/// running and should be brought to the foreground (bypasses medium->high UIPI focus blocks).
pub const UI_SHOW_EXISTING_EVENT: &str = "Global\\VeloxShowExistingUi";
/// Auto-reset event signaled by the Companion Dashboard (e.g. floating session badge
/// `Kick` button) so `--system-host` immediately disconnects the active remote client.
pub const KICK_ACTIVE_CLIENT_EVENT: &str = "Global\\VeloxKickClient";
/// Auto-reset event signaled by the floating session badge `Kick & Blocca (5m)` button so
/// `--system-host` kicks the active guest and blocks reconnects from their IP for 5 minutes.
pub const KICK_AND_BLOCK_CLIENT_EVENT: &str = "Global\\VeloxKickBlockClient";
/// Named kernel mutex serializing cross-process read-modify-write access to `friends.json`
/// between `--system-host` (`NT AUTHORITY\SYSTEM`) and the elevated Companion Dashboard.
pub const FRIENDS_LOCK_MUTEX: &str = "Global\\VeloxFriendsLock";
/// Windows Task Scheduler name for automatic elevated login startup (`RunLevel=HighestAvailable`).
pub const AUTOSTART_TASK_NAME: &str = "VeloxAutostart";
/// Marker file placed in `%PROGRAMDATA%\Velox` when installed in Windows Service mode.
pub const SERVICE_MODE_MARKER: &str = "service.mode";
/// IPC file written by `--system-host` (or local host) containing an active in-app approval request.
pub const PENDING_APPROVAL_FILENAME: &str = "pending_approval.json";
/// IPC file written by the Velox Dashboard containing the user's approval decision.
pub const PENDING_DECISION_FILENAME: &str = "pending_decision.json";
/// Protected X25519 inbox keypair file for Global Cloud Signaling E2E envelopes.
pub const INBOX_KEY_FILENAME: &str = "inbox_ecdh.key";
/// Protected owner authentication token for Global Cloud Signaling.
pub const CLOUD_OWNER_TOKEN_FILENAME: &str = "cloud_owner.token";
/// Protected persistent list of incoming Cloud Signaling friend requests shown in Home.
pub const PENDING_FRIEND_REQUESTS_FILENAME: &str = "pending_friend_requests.json";
/// Protected persistent list of outgoing Cloud Signaling friend requests awaiting response (anti-injection).
pub const SENT_FRIEND_REQUESTS_FILENAME: &str = "sent_friend_requests.json";
/// Protected persistent list of recently handled incoming Cloud Signaling friend request IDs (anti-resurrection).
pub const HANDLED_FRIEND_REQUESTS_FILENAME: &str = "handled_friend_requests.json";
/// Protected transient toast written when a friend accepts/rejects our cloud friend request.
pub const FRIEND_RESPONSE_TOAST_FILENAME: &str = "cloud_friend_toast.json";
/// Named kernel event signaled when a new in-app approval request is waiting in `pending_approval.json`.
pub const EVENT_APPROVAL_REQUEST: &str = "Global\\VeloxApprovalRequest";
/// Named kernel event signaled by the live Velox Dashboard as soon as it displays the approval modal.
pub const EVENT_APPROVAL_ACK: &str = "Global\\VeloxApprovalAck";
/// Named kernel event signaled by the live Velox Dashboard after writing `pending_decision.json`.
pub const EVENT_APPROVAL_DECISION: &str = "Global\\VeloxApprovalDecision";
/// Runtime IPC file carrying current user-session WinRT Now Playing metadata to the host.
pub const NOW_PLAYING_FILENAME: &str = "now_playing.json";
/// Runtime IPC file carrying the active session's clipboard history (max 20 items, SYSTEM+Admins).
pub const CLIPBOARD_HISTORY_IPC_FILENAME: &str = "clipboard_history.json";
/// Runtime IPC file carrying a Dashboard-initiated clipboard text push to connected clients.
pub const CLIPBOARD_PUSH_IPC_FILENAME: &str = "clipboard_push.json";
/// Named kernel auto-reset event signaled when a new clipboard push request is ready.
pub const CLIPBOARD_PUSH_EVENT: &str = "Global\\VeloxClipboardPush";
/// Runtime IPC file carrying a Dashboard-initiated host-to-client file push request.
pub const HOST_FILE_PUSH_IPC_FILENAME: &str = "host_file_push.json";
/// Runtime IPC file carrying live progress/status for an active host-to-client file push.
pub const HOST_FILE_PUSH_STATUS_FILENAME: &str = "host_file_push_status.json";
/// Named kernel auto-reset event signaled when a new host-to-client file push request is ready.
pub const HOST_FILE_PUSH_EVENT: &str = "Global\\VeloxHostFilePush";
/// Named kernel auto-reset event signaled to cancel an active host-to-client file push.
pub const HOST_FILE_PUSH_CANCEL_EVENT: &str = "Global\\VeloxHostFilePushCancel";
/// Runtime IPC file carrying bridged mobile notifications (max 25 items, SYSTEM+Admins).
pub const NOTIFICATIONS_INBOX_FILENAME: &str = "notifications_inbox.json";
/// Runtime IPC file carrying a Dashboard-initiated notification dismiss/reply action.
pub const NOTIFICATION_ACTION_FILENAME: &str = "notification_action.json";
/// Named kernel auto-reset event signaled when a notification action request is ready.
pub const NOTIFICATION_ACTION_EVENT: &str = "Global\\VeloxNotificationAction";
/// Runtime IPC file carrying recent ReZume continuity handoff items (max 10 items, SYSTEM+Admins).
pub const REZUME_INBOX_FILENAME: &str = "rezume_inbox.json";
/// Runtime IPC file carrying a Dashboard-initiated ReZume push request to connected clients.
pub const REZUME_PUSH_FILENAME: &str = "rezume_push.json";
/// Named kernel auto-reset event signaled when a ReZume push request is ready.
pub const REZUME_PUSH_EVENT: &str = "Global\\VeloxRezumePush";
/// Runtime IPC file carrying recent incoming/relayed Drop messages (max 100 items, SYSTEM+Admins).
pub const DROP_INBOX_FILENAME: &str = "drop_inbox.json";
/// Runtime IPC file carrying a Dashboard-initiated Drop push request to connected clients.
pub const DROP_PUSH_FILENAME: &str = "drop_push.json";
/// Named kernel auto-reset event signaled when a Drop push request is ready.
pub const DROP_PUSH_EVENT: &str = "Global\\VeloxDropPush";
/// Runtime IPC file carrying latest mobile phone quick-control state (SYSTEM+Admins).
pub const PHONE_STATE_FILENAME: &str = "phone_state.json";
/// Runtime IPC file carrying a Dashboard-initiated phone quick-control action (SYSTEM+Admins).
pub const PHONE_ACTION_FILENAME: &str = "phone_action.json";
/// Named kernel auto-reset event signaled when a phone control action is ready.
pub const PHONE_ACTION_EVENT: &str = "Global\\VeloxPhoneAction";
/// Runtime IPC file carrying a targeted per-client disconnect request (SYSTEM+Admins).
pub const KICK_CLIENT_REQ_FILENAME: &str = "kick_client_req.json";
/// Named kernel auto-reset event signaled when a targeted per-client disconnect request is ready.
pub const KICK_CLIENT_REQ_EVENT: &str = "Global\\VeloxKickTarget";
/// Runtime IPC file carrying a sanitized Auto-OTP copied indicator (app name only, NEVER digits).
pub const OTP_TOAST_FILENAME: &str = "otp_toast.json";
/// Runtime IPC file carrying connected phone SMS/Photos/Contacts state (SYSTEM+Admins).
pub const PHONE_DATA_STATE_FILENAME: &str = "phone_data_state.json";
/// Runtime IPC file carrying a Dashboard-initiated `PhoneDataV2` request (SYSTEM+Admins).
pub const PHONE_DATA_REQ_FILENAME: &str = "phone_data_req.json";
/// Named kernel auto-reset event signaled when a `PhoneDataV2` request is ready.
pub const PHONE_DATA_REQ_EVENT: &str = "Global\\VeloxPhoneDataReq";
/// Bounded subdirectory under config dir holding cached JPEG photo thumbnails (`<= 24` files).
pub const PHONE_THUMBS_DIRNAME: &str = "phone_thumbs";
/// Sibling marker file next to `Velox.exe` that automatically enables Portable Edition.
pub const PORTABLE_MARKER_FILENAME: &str = "velox.portable";
/// Subdirectory next to `Velox.exe` holding all settings/identity/IPC files in Portable Edition.
pub const PORTABLE_DATA_DIRNAME: &str = "velox-data";
/// Per-user IPC file carrying a Windows Explorer context-menu action (`send_file` / `qr_share`).
pub const EXPLORER_ACTION_FILENAME: &str = "explorer_action.json";
/// Named kernel auto-reset event signaled by Explorer context-menu CLI to wake the Dashboard.
pub const EXPLORER_ACTION_EVENT: &str = "Global\\VeloxExplorerAction";
/// Named `512 KiB` shared-memory section for zero-disk 24fps webcam frames (`SYSTEM+Admins`).
pub const WEBCAM_SHM_NAME_GLOBAL: &str = "Global\\VeloxWebcamShm";
/// Session-local shared-memory fallback for portable / non-elevated user mode.
pub const WEBCAM_SHM_NAME_LOCAL: &str = "Local\\VeloxWebcamShm";
/// Named kernel auto-reset event signaled whenever a new webcam JPEG frame is committed in SHM.
pub const WEBCAM_FRAME_EVENT_GLOBAL: &str = "Global\\VeloxWebcamFrame";
/// Session-local auto-reset event fallback for portable / non-elevated user mode.
pub const WEBCAM_FRAME_EVENT_LOCAL: &str = "Local\\VeloxWebcamFrame";
/// Total size of `VeloxWebcamShm` (`512 KiB`).
pub const WEBCAM_SHM_TOTAL_BYTES: usize = 512 * 1024;
/// Maximum JPEG payload stored inside `VeloxWebcamShm` (`500_000` bytes).
pub const WEBCAM_SHM_MAX_JPEG_BYTES: usize = 500_000;
/// Bitflag inside [`WebcamShmHeader::flags`] indicating front-camera horizontal mirror hint.
pub const WEBCAM_SHM_FLAG_MIRROR_HINT: u16 = 0x0001;
/// Runtime IPC file carrying `CompanionV3` commands from Dashboard/Tray/Notchie to Host (`SYSTEM+Admins`).
pub const COMPANION_V3_CMD_FILENAME: &str = "companion_v3_cmd.json";
/// Named kernel mutex serializing cross-process read-modify-write & claim on `companion_v3_cmd.json`.
pub const COMPANION_V3_CMD_LOCK_MUTEX: &str = "Global\\VeloxCompanionV3CmdLock";
/// Session-local fallback kernel mutex for `companion_v3_cmd.json` in portable/user mode.
pub const COMPANION_V3_CMD_LOCK_MUTEX_LOCAL: &str = "Local\\VeloxCompanionV3CmdLock";
/// Named kernel auto-reset event signaled when `companion_v3_cmd.json` has queued commands.
pub const COMPANION_V3_CMD_EVENT: &str = "Global\\VeloxCompanionV3Cmd";
/// Session-local fallback event for `companion_v3_cmd.json` in portable/user mode.
pub const COMPANION_V3_CMD_EVENT_LOCAL: &str = "Local\\VeloxCompanionV3Cmd";
/// Runtime IPC file carrying `CompanionV3` live state snapshot from Host to UI (`SYSTEM+Admins`).
pub const COMPANION_V3_STATE_FILENAME: &str = "companion_v3_state.json";
/// Named kernel auto-reset event signaled when `companion_v3_state.json` is updated.
pub const COMPANION_V3_STATE_EVENT: &str = "Global\\VeloxCompanionV3State";
/// Session-local fallback event for `companion_v3_state.json` in portable/user mode.
pub const COMPANION_V3_STATE_EVENT_LOCAL: &str = "Local\\VeloxCompanionV3State";
/// Bounded subdirectory under config dir caching validated `36×36` PNG Android app icons (`<= 120` files).
pub const PHONE_ICONS_DIRNAME: &str = "phone_icons";
/// Maximum accepted PNG byte size for a cached phone app icon (`24 KiB`).
pub const MAX_PHONE_ICON_PNG_BYTES: usize = 24 * 1024;
/// Maximum number of PNG app icons retained in `phone_icons\`.
pub const MAX_PHONE_ICONS_CACHED: usize = 120;

const LIVE_STATUS_FILENAME: &str = "live_status.json";
const MAX_LIVE_STATUS_BYTES: usize = 16 * 1024;
const MAX_APPROVAL_IPC_BYTES: usize = 8 * 1024;
const MAX_CLOUD_SECRET_IPC_BYTES: usize = 64 * 1024;
const MAX_CLOUD_TOAST_BYTES: usize = 4 * 1024;
const MAX_NOW_PLAYING_IPC_BYTES: usize = 4 * 1024;
const NOW_PLAYING_MAX_AGE_SECS: u64 = 10;
const MAX_CLIPBOARD_HISTORY_IPC_BYTES: usize = 2 * 1024 * 1024;
const MAX_CLIPBOARD_PUSH_IPC_BYTES: usize = 192 * 1024;
const MAX_HOST_FILE_PUSH_IPC_BYTES: usize = 64 * 1024;
const MAX_HOST_FILE_PUSH_STATUS_BYTES: usize = 8 * 1024;
const MAX_HOST_FILE_PUSH_PATHS: usize = 64;
const MAX_HOST_FILE_PUSH_PATH_BYTES: usize = 4096;
const MAX_BRIDGED_NOTIFICATIONS_IPC: usize = 25;
const MAX_NOTIFICATIONS_INBOX_IPC_BYTES: usize = 128 * 1024;
const MAX_NOTIFICATION_ACTION_IPC_BYTES: usize = 4 * 1024;
const MAX_REZUME_INBOX_IPC: usize = 10;
const MAX_REZUME_INBOX_IPC_BYTES: usize = 64 * 1024;
const MAX_REZUME_PUSH_IPC_BYTES: usize = 8 * 1024;
const MAX_DROP_INBOX_IPC_BYTES: usize = velox_core::drop_store::MAX_DROP_STORE_FILE_BYTES;
const MAX_DROP_PUSH_IPC_BYTES: usize = 96 * 1024;
const MAX_PHONE_STATE_IPC_BYTES: usize = 8 * 1024;
const MAX_PHONE_ACTION_IPC_BYTES: usize = 4 * 1024;
const MAX_KICK_CLIENT_REQ_IPC_BYTES: usize = 2 * 1024;
const MAX_PHONE_DATA_STATE_IPC_BYTES: usize = 384 * 1024;
const MAX_PHONE_DATA_REQ_IPC_BYTES: usize = 16 * 1024;
const MAX_PHONE_THUMBS_CACHED: usize = 24;
const MAX_OTP_TOAST_IPC_BYTES: usize = 2 * 1024;
const MAX_EXPLORER_ACTION_IPC_BYTES: usize = 16 * 1024;
const MAX_COMPANION_V3_CMD_IPC_BYTES: usize = 32 * 1024;
const MAX_COMPANION_V3_CMD_QUEUE: usize = 16;
const MAX_COMPANION_V3_STATE_IPC_BYTES: usize = 256 * 1024;
const WEBCAM_SHM_HEADER_BYTES: usize = 24;
const PNG_SIGNATURE_BYTES: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
const MAX_JSON_SKIP_DEPTH: usize = 8;
const SENT_FRIEND_REQUEST_TTL_SECS: u64 = 48 * 3600;
const SENT_FRIEND_REQUEST_CAP: usize = 64;
const HANDLED_FRIEND_REQUEST_TTL_SECS: u64 = 24 * 3600;
const HANDLED_FRIEND_REQUEST_CAP: usize = 64;

static PORTABLE_MODE: OnceLock<bool> = OnceLock::new();
static LIVE_STATUS_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static IN_PROCESS_APPROVAL_ACK: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_CLIPBOARD_PUSH_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_HOST_FILE_PUSH_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_HOST_FILE_PUSH_CANCEL_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_NOTIFICATION_ACTION_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_REZUME_PUSH_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_DROP_PUSH_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_PHONE_ACTION_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_PHONE_DATA_REQ_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_KICK_CLIENT_REQ_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_EXPLORER_ACTION_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_COMPANION_V3_CMD_SIGNAL: AtomicBool = AtomicBool::new(false);
static IN_PROCESS_COMPANION_V3_STATE_SIGNAL: AtomicBool = AtomicBool::new(false);

fn detect_sibling_portable_marker() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let marker = dir.join(PORTABLE_MARKER_FILENAME);
    let Ok(meta) = std::fs::symlink_metadata(&marker) else {
        return false;
    };
    meta.file_type().is_file() && !is_symlink_or_reparse_path(&marker)
}

/// Initializes global Portable Edition mode (`--portable` CLI flag OR sibling `velox.portable` file).
/// Safe to call multiple times; the first call locks the process-wide mode.
pub fn init_portable_mode(cli_flag: bool) {
    let _ = PORTABLE_MODE.set(cli_flag || detect_sibling_portable_marker());
}

/// Returns `true` when Velox is running in Portable Edition (zero installation, zero UAC,
/// data stored in `<exe_dir>\velox-data\`).
pub fn is_portable_mode() -> bool {
    *PORTABLE_MODE.get_or_init(detect_sibling_portable_marker)
}

/// Resolves and anti-reparse-validates `<exe_dir>\velox-data\` for Portable Edition.
pub fn portable_data_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?.to_path_buf();
    velox_core::file_sync::ensure_no_reparse_in_path_chain(&exe_dir).ok()?;
    let data_dir = exe_dir.join(PORTABLE_DATA_DIRNAME);
    if data_dir.exists() {
        if is_symlink_or_reparse_path(&data_dir) || !data_dir.is_dir() {
            return None;
        }
    } else if std::fs::create_dir_all(&data_dir).is_err() {
        return None;
    }
    velox_core::file_sync::ensure_no_reparse_in_path_chain(&data_dir).ok()?;
    Some(data_dir)
}

/// Resolves a fail-closed per-user fallback directory (`%LOCALAPPDATA%\Velox-Portable`)
/// verified anti-reparse, used strictly if `<exe_dir>\velox-data\` was rejected or unwritable
/// in Portable mode (NEVER falls back to `std::env::current_dir()`).
fn portable_safe_fallback_dir() -> PathBuf {
    let local_base = {
        #[cfg(windows)]
        {
            win::local_app_data_dir().or_else(|| {
                std::env::var_os("LOCALAPPDATA")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
        }
        #[cfg(not(windows))]
        {
            std::env::var_os("LOCALAPPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        }
    };

    if let Some(base) = local_base {
        if velox_core::file_sync::ensure_no_reparse_in_path_chain(&base).is_ok() {
            let candidate = base.join("Velox-Portable");
            let existing_safe = candidate.exists()
                && !is_symlink_or_reparse_path(&candidate)
                && candidate.is_dir();
            if (existing_safe
                || (!candidate.exists() && std::fs::create_dir_all(&candidate).is_ok()))
                && velox_core::file_sync::ensure_no_reparse_in_path_chain(&candidate).is_ok()
            {
                return candidate;
            }
        }
    }

    let pid_dir_name = format!("Velox-Portable-{}", std::process::id());
    let tmp_base = std::env::temp_dir();
    if velox_core::file_sync::ensure_no_reparse_in_path_chain(&tmp_base).is_ok() {
        let tmp_fallback = tmp_base.join(&pid_dir_name);
        let existing_safe = tmp_fallback.exists()
            && !is_symlink_or_reparse_path(&tmp_fallback)
            && tmp_fallback.is_dir();
        if (existing_safe
            || (!tmp_fallback.exists() && std::fs::create_dir_all(&tmp_fallback).is_ok()))
            && !is_symlink_or_reparse_path(&tmp_fallback)
            && velox_core::file_sync::ensure_no_reparse_in_path_chain(&tmp_fallback).is_ok()
        {
            return tmp_fallback;
        }
    }

    #[cfg(windows)]
    {
        let sys_tmp = std::env::var_os("SystemRoot")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("Temp");
        if velox_core::file_sync::ensure_no_reparse_in_path_chain(&sys_tmp).is_ok() {
            let candidate = sys_tmp.join(&pid_dir_name);
            let existing_safe = candidate.exists()
                && !is_symlink_or_reparse_path(&candidate)
                && candidate.is_dir();
            if (existing_safe
                || (!candidate.exists() && std::fs::create_dir_all(&candidate).is_ok()))
                && !is_symlink_or_reparse_path(&candidate)
                && velox_core::file_sync::ensure_no_reparse_in_path_chain(&candidate).is_ok()
            {
                return candidate;
            }
        }
    }

    // Last-resort fail-closed non-existent sentinel path (never silently follows a poisoned reparse).
    PathBuf::from(format!(r"\\?\Velox-Portable-Unavailable-{}", std::process::id()))
}

/// Returns the default configuration directory:
/// - In Portable Edition (`is_portable_mode()`), resolves to `<exe_dir>\velox-data\`
///   (validated anti-reparse), never touching `C:\ProgramData\Velox` and never falling back
///   blindly to `current_dir()`. If `<exe_dir>\velox-data\` is rejected (e.g., symlink/junction),
///   fails closed to a verified per-user `%LOCALAPPDATA%\Velox-Portable` directory.
/// - Otherwise resolves to `C:\ProgramData\Velox` (or `%PROGRAMDATA%\Velox`).
pub fn default_config_dir() -> PathBuf {
    if is_portable_mode() {
        if let Some(dir) = portable_data_dir() {
            return dir;
        }
        let safe_fallback = portable_safe_fallback_dir();
        tracing::warn!(
            fallback_dir = %safe_fallback.display(),
            "security: portable data dir next to executable was unavailable or failed anti-reparse verification; falling back fail-closed to per-user safe directory"
        );
        return safe_fallback;
    }
    #[cfg(windows)]
    {
        win::program_data_velox_dir()
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(r"C:\ProgramData\Velox")
    }
}

/// Returns `true` when `VeloxService` is permitted to spawn `--system-host` at the Windows
/// pre-login Lock/Login Screen (`Winlogon`, e.g. immediately after a Wake-on-LAN cold boot):
/// - Always requires `settings.host_accepting_connections == true` (respects Invisible/Paused mode).
/// - Permitted when `settings.auto_start_windows == true`, OR when `friends.json` contains at
///   least one inbound `FriendAccess::Unattended` grant (`INV-*` / `os == "invite"`).
pub(crate) fn should_host_at_pre_login(config_dir: &Path) -> bool {
    let settings = velox_core::settings::VeloxSettings::load(
        &config_dir.join(velox_core::settings::SETTINGS_FILENAME),
    );
    if !settings.host_accepting_connections {
        return false;
    }
    if settings.auto_start_windows {
        return true;
    }
    let friends =
        velox_core::friends::FriendsStore::load(&config_dir.join(crate::FRIENDS_FILENAME));
    friends.entries.iter().any(|entry| {
        entry.access == velox_core::friends::FriendAccess::Unattended
            && (entry.velox_id.starts_with("INV-") || entry.os.eq_ignore_ascii_case("invite"))
    })
}

/// Cached photo metadata persisted in `phone_data_state.json`; thumbnails are stored separately
/// under `<config_dir>\phone_thumbs\<safe_name>.jpg` (never inline base64).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhonePhotoItemIpc {
    pub photo_id: String,
    pub file_name: String,
    pub album: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub timestamp_unix: u64,
    pub thumb_file: Option<String>,
}

/// Aggregated phone data state (`SMS`, `Photos`, `Contacts`, remote camera & backup status)
/// mirrored from host runtime to Dashboard via `phone_data_state.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneDataStateIpc {
    pub client_id: u64,
    pub device_name: String,
    pub sms_threads: Vec<velox_core::protocol::AetherSmsThread>,
    pub sms_permission_missing: bool,
    pub photos: Vec<PhonePhotoItemIpc>,
    pub photos_total_count: u32,
    pub photos_permission_missing: bool,
    pub contacts: Vec<velox_core::protocol::AetherContactEntry>,
    pub contacts_permission_missing: bool,
    pub last_sms_result: Option<(bool, String)>,
    pub last_photo_status: Option<(bool, String)>,
    pub last_saved_photo_path: Option<String>,
    pub saved_photo_ids: Vec<String>,
    pub updated_unix: u64,
}

/// Dashboard-to-Host `PhoneDataV2` request persisted in `phone_data_req.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcPhoneDataRequest {
    pub target_client_id: Option<u64>,
    pub data: velox_core::protocol::AetherPhoneData,
}

/// Latest connected phone state mirrored from host runtime to Dashboard via `phone_state.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AetherPhoneStateIpc {
    pub client_id: u64,
    pub device_name: String,
    pub dnd_enabled: bool,
    pub torch_on: bool,
    pub ringer_mode: velox_core::protocol::AetherRingerMode,
    pub media_volume_pct: u8,
    pub call_state: velox_core::protocol::AetherCallState,
    pub caller_label: Option<String>,
    pub battery_pct: Option<u8>,
    pub charging: bool,
    pub storage_used_gb: Option<u16>,
    pub storage_total_gb: Option<u16>,
    pub network_label: Option<String>,
    pub updated_unix: u64,
}

/// Phone quick-control action submitted by the Velox Dashboard to the host via `phone_action.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcPhoneActionRequest {
    pub target_client_id: Option<u64>,
    pub action: velox_core::protocol::AetherPhoneAction,
    pub timestamp_unix: u64,
}

/// Sanitized non-secret indicator written when Auto-OTP copies a 2FA code to the clipboard.
/// NEVER stores the raw OTP digits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcOtpToast {
    pub app_name: String,
    pub timestamp_unix: u64,
}

/// Lock-free 24-byte seqlock header placed at offset `0` of `Global\VeloxWebcamShm` (`512 KiB`).
///
/// - `seq` is `0` before the first frame, **odd** while a writer is actively updating the slot,
///   and **even (`> 0`)** once the JPEG payload and metadata are committed.
#[repr(C)]
pub struct WebcamShmHeader {
    pub seq: AtomicU32,
    pub jpeg_len: AtomicU32,
    pub rotation_deg: AtomicU16,
    pub flags: AtomicU16,
    pub _reserved: AtomicU32,
    pub ts_ms: AtomicU64,
}

/// Validated zero-torn-read webcam JPEG frame read from `VeloxWebcamShm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebcamShmFrame {
    pub seq: u32,
    pub rotation_deg: u16,
    pub flags: u16,
    pub ts_ms: u64,
    pub jpeg_bytes: Vec<u8>,
}

impl WebcamShmFrame {
    pub const fn mirror_hint(&self) -> bool {
        (self.flags & WEBCAM_SHM_FLAG_MIRROR_HINT) != 0
    }
}

/// UI-to-Host `CompanionV3` action persisted in `companion_v3_cmd.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcCompanionV3Command {
    SetGamepadMode {
        enabled: bool,
    },
    InstallVigemDriver,
    SetWebcamMode {
        enabled: bool,
        front_camera: bool,
    },
    CallControl {
        action: velox_core::protocol::AetherCallControlAction,
    },
    RequestPhoneApps,
    LaunchPhoneApp {
        package_name: String,
    },
    RequestBiometricVerify {
        reason: String,
    },
    TriggerVeloxDriveSync,
}

/// Envelope carrying a queued [`IpcCompanionV3Command`] inside `companion_v3_cmd.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcCompanionV3CmdEnvelope {
    pub target_client_id: Option<u64>,
    pub command: IpcCompanionV3Command,
    pub timestamp_unix: u64,
}

/// Host-to-UI `CompanionV3` live runtime snapshot persisted in `companion_v3_state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompanionV3StateIpc {
    pub vigem_available: bool,
    pub vigem_installing: bool,
    pub gamepad_plugged: bool,
    pub gamepad_mode_active: bool,
    pub last_gamepad_status: Option<String>,
    pub webcam_active: bool,
    pub webcam_front: bool,
    pub virtual_display_installed: bool,
    pub virtual_display_active: bool,
    pub phone_apps: Vec<velox_core::protocol::AetherPhoneAppEntry>,
    pub biometric_status: Option<String>,
    pub drive_last_sync_unix: Option<u64>,
    pub drive_synced_files: u32,
    pub drive_status: Option<String>,
    pub near_lock_trigger_seq: u64,
    pub updated_unix: u64,
}

/// Kind of Windows Explorer right-click action forwarded to the Velox Dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplorerActionKind {
    SendFile,
    QrShare,
}

impl ExplorerActionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SendFile => "send_file",
            Self::QrShare => "qr_share",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim() {
            "send_file" => Some(Self::SendFile),
            "qr_share" => Some(Self::QrShare),
            _ => None,
        }
    }
}

/// Validated Explorer context-menu action persisted in `explorer_action.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcExplorerAction {
    pub kind: ExplorerActionKind,
    pub path: String,
    pub timestamp_unix: u64,
}

/// Single bridged mobile notification shared between host runtime and Dashboard via IPC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcBridgedNotification {
    pub notification_id: String,
    pub app_name: String,
    pub package_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub source_device: String,
}

/// Notification dismiss / quick-reply action submitted by the Velox Dashboard to the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcNotificationAction {
    pub notification_id: String,
    pub dismiss: bool,
    pub reply_text: Option<String>,
}

/// Single ReZume continuity handoff item shared between host runtime and Dashboard via IPC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcRezumeItem {
    pub handoff_id: String,
    pub kind: velox_core::AetherRezumeKind,
    pub title: String,
    pub payload: String,
    pub position_secs: Option<u32>,
    pub source_device: String,
}

/// Single clipboard history item shared between the host runtime and Dashboard via IPC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcClipboardHistoryItem {
    pub text: String,
    pub from_remote: bool,
    pub source_device: Option<String>,
    pub timestamp_unix: u64,
}

/// Host-to-client file push request submitted by the Velox Dashboard (`File` tab).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFilePushRequest {
    pub target_client_name: String,
    pub paths: Vec<String>,
}

/// Live progress and completion state for a host-to-client file push transfer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostFilePushStatus {
    pub active: bool,
    pub target_client_name: String,
    pub root_name: String,
    pub bytes_sent: u64,
    pub total_bytes: u64,
    pub files_done: u32,
    pub total_files: u32,
    pub finished: bool,
    pub error: Option<String>,
}

/// Cross-process approval request payload displayed inside the Velox Direct2D Dashboard modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApprovalRequest {
    pub request_id: String,
    pub is_friend_request: bool,
    pub from_name: String,
    pub from_tag: String,
    pub security_code: String,
    pub location: String,
    pub already_known: bool,
    pub expires_unix: u64,
}

/// User choice from the in-app Direct2D approval modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecisionKind {
    Yes,
    No,
    Cancel,
}

/// Cross-process approval decision payload written by the Velox Dashboard back to the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApprovalDecision {
    pub request_id: String,
    pub choice: ApprovalDecisionKind,
}

/// RAII handle for a `SYSTEM + Administrators`-only Win32 kernel Event object.
pub struct AdminEventHandle {
    #[cfg(windows)]
    inner: win::HandleGuard,
    #[cfg(not(windows))]
    _private: (),
}

// SAFETY: Win32 kernel Event handles are process-wide and safe to wait/signal/close across threads.
unsafe impl Send for AdminEventHandle {}
// SAFETY: `AdminEventHandle` exposes no interior mutability on its raw handle.
unsafe impl Sync for AdminEventHandle {}

/// Result of attempting to attach the calling thread to the active Win32 input desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopSyncResult {
    /// The thread is already attached to the active input desktop.
    Unchanged,
    /// The thread was switched to a different desktop (e.g. `"Winlogon"` or `"Default"`).
    Switched(String),
    /// The desktop could not be queried or switched (includes Win32 diagnostic details).
    Failed(String),
}

/// Runtime snapshot published by `--system-host` into `live_status.json` for Companion Dashboard mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceLiveStatus {
    pub pid: u32,
    pub port: u16,
    pub pairing_code: String,
    pub cert_sha256: String,
    pub velox_id: String,
    pub user_tag: Option<String>,
    pub device_name: String,
    pub host_accepting_connections: bool,
    pub lan_ip: String,
    pub tailscale_ip: Option<String>,
    pub public_endpoint: Option<String>,
    pub upnp_active: bool,
    pub signaling_status: String,
    pub running_as_system: bool,
    pub active_client_name: Option<String>,
    pub active_client_ip: Option<String>,
    pub active_client_platform: Option<String>,
    pub active_client_view_only: bool,
    pub active_client_location: Option<String>,
    pub active_client_since_unix: Option<u64>,
    pub active_client_count: u8,
    pub active_client_names: Vec<String>,
    pub active_client_rtt_ms: Option<u16>,
    pub active_client_battery_pct: Option<u8>,
    pub active_client_charging: bool,
    pub active_client_network_kind: Option<String>,
}

impl Default for ServiceLiveStatus {
    fn default() -> Self {
        Self {
            pid: 0,
            port: 0,
            pairing_code: String::new(),
            cert_sha256: String::new(),
            velox_id: String::new(),
            user_tag: None,
            device_name: String::new(),
            host_accepting_connections: true,
            lan_ip: String::new(),
            tailscale_ip: None,
            public_endpoint: None,
            upnp_active: false,
            signaling_status: String::new(),
            running_as_system: false,
            active_client_name: None,
            active_client_ip: None,
            active_client_platform: None,
            active_client_view_only: false,
            active_client_location: None,
            active_client_since_unix: None,
            active_client_count: 0,
            active_client_names: Vec::new(),
            active_client_rtt_ms: None,
            active_client_battery_pct: None,
            active_client_charging: false,
            active_client_network_kind: None,
        }
    }
}

/// RAII guard owning the global `Global\VeloxSystemHostAlive` kernel event handle.
///
/// Closing the last handle automatically removes the named event from the Windows object namespace.
pub struct SystemHostAliveGuard {
    #[cfg(windows)]
    _handle: win::HandleGuard,
    #[cfg(not(windows))]
    _private: (),
}

// SAFETY: Windows kernel Event handles are process-wide (not thread-affine) and may be
// safely closed from any thread when `SystemHostAliveGuard` is dropped.
unsafe impl Send for SystemHostAliveGuard {}
// SAFETY: `SystemHostAliveGuard` exposes no interior mutability; `&SystemHostAliveGuard`
// cannot mutate or close the underlying handle concurrently.
unsafe impl Sync for SystemHostAliveGuard {}

/// Returns `true` if the current process token belongs to `NT AUTHORITY\SYSTEM` (`S-1-5-18`).
pub fn is_running_as_system() -> bool {
    #[cfg(windows)]
    {
        win::is_running_as_system()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Fail-closed variant of [`is_running_as_system`]: returns `true` when running as
/// `NT AUTHORITY\SYSTEM` **or** if SID/token membership verification fails, so security-sensitive
/// paths (such as remote `OpenUrl`) never accidentally execute under a `SYSTEM` token.
pub fn is_running_as_system_or_uncertain() -> bool {
    #[cfg(windows)]
    {
        win::is_running_as_system_or_uncertain()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Fail-closed check returning `true` when the current process runs with an elevated
/// (Administrator) token or when token elevation cannot be determined.
pub fn is_process_elevated() -> bool {
    #[cfg(windows)]
    {
        win::is_process_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` if the current process token is an active member of `BUILTIN\Administrators`.
pub fn is_running_as_admin() -> bool {
    #[cfg(windows)]
    {
        win::is_running_as_admin()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` iff the current Win32 input desktop can be opened with `DESKTOP_READOBJECTS`
/// and its name (`UOI_NAME`) is `"Default"` (case-insensitive). Returns `false` on Lock Screen
/// (`Winlogon`), UAC Secure Desktop, Screensaver, or if `OpenInputDesktop` fails.
pub fn is_input_desktop_default() -> bool {
    #[cfg(windows)]
    {
        win::is_input_desktop_default()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Resolves the real interactive user profile directory (e.g. `C:\Users\<User>`).
///
/// When running as `NT AUTHORITY\SYSTEM` (`VeloxService`), queries the active physical console
/// session token (`WTSGetActiveConsoleSessionId` -> `WTSQueryUserToken` -> `GetUserProfileDirectoryW`)
/// so received files and directory browsing target the real desktop user rather than
/// `C:\Windows\System32\config\systemprofile`. Returns `None` if no interactive console user is
/// currently logged in.
pub fn resolve_active_user_profile_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        win::resolve_active_user_profile_dir()
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
    }
}

/// Returns `true` if the calling thread is already attached to the active Win32 input desktop
/// (without invoking `SetThreadDesktop`, which fails with `ERROR_BUSY` while windows exist on the thread).
pub fn is_thread_on_active_input_desktop() -> bool {
    #[cfg(windows)]
    {
        win::is_thread_on_active_input_desktop()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Thread-affine RAII guard that reverts active-user impersonation (`RevertToSelf`) on drop.
///
/// Explicitly `!Send` so callers cannot accidentally hold Win32 thread impersonation across
/// async `.await` points; `FsSecurityScope::enter` wraps it inside synchronous `spawn_blocking`
/// scopes where creation and drop happen on the exact same OS thread.
pub struct ActiveUserImpersonationGuard {
    #[cfg(windows)]
    active: bool,
    _not_send: PhantomData<*const ()>,
}

impl Drop for ActiveUserImpersonationGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.active {
            win::revert_to_self();
        }
    }
}

/// Impersonates the active interactive console user on the calling OS thread when running as
/// `NT AUTHORITY\SYSTEM` (`WTSGetActiveConsoleSessionId` -> `WTSQueryUserToken` ->
/// `ImpersonateLoggedOnUser`).
///
/// Prevents local privilege escalation (LPE) when `VeloxService` performs filesystem operations
/// (`ListDir`, `PushStart`, `PullStart`, `Ctrl+C` scan) on behalf of a remote session.
/// When not running as `SYSTEM`, returns a no-op guard.
pub fn impersonate_active_console_user() -> Result<ActiveUserImpersonationGuard, String> {
    #[cfg(windows)]
    {
        win::impersonate_active_console_user()
    }
    #[cfg(not(windows))]
    {
        Ok(ActiveUserImpersonationGuard {
            _not_send: PhantomData,
        })
    }
}

/// Returns the shared `%PROGRAMDATA%\Velox` configuration directory when running as `SYSTEM`
/// or when Windows Service mode is active (`service.mode` marker present).
/// Always returns `None` in Portable Edition so portable installs never touch `ProgramData`.
pub fn shared_service_config_dir() -> Option<PathBuf> {
    if is_portable_mode() {
        return None;
    }
    #[cfg(windows)]
    {
        win::shared_service_config_dir()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Returns `true` if `Global\VeloxSystemHostAlive` currently exists in the global object namespace.
pub fn is_system_host_running() -> bool {
    #[cfg(windows)]
    {
        win::is_system_host_running()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// RAII guard holding `Global\VeloxUiActive` for the lifetime of the open `Velox.exe` UI/Tray.
///
/// Must stay on the thread that acquired it (`!Send`, `!Sync`) because Win32 mutexes are
/// thread-affine. Dropping it releases the mutex and signals `Global\VeloxUiWake` so
/// `VeloxService` immediately stops `--system-host` (zero background hosting when closed).
pub struct UiPresenceGuard {
    #[cfg(windows)]
    _guard: win::UiPresenceGuardInner,
    _not_send_sync: PhantomData<*mut ()>,
}

/// Acquires `Global\VeloxUiActive` (if `VeloxService` is running) and wakes `VeloxService`
/// so `--system-host` starts while Velox is open.
pub fn acquire_ui_presence_guard() -> Option<UiPresenceGuard> {
    #[cfg(windows)]
    {
        win::acquire_ui_presence_guard().map(|guard| UiPresenceGuard {
            _guard: guard,
            _not_send_sync: PhantomData,
        })
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Creates the `Global\VeloxSystemHostAlive` kernel event with an SDDL allowing `SYNCHRONIZE`
/// checks from standard Authenticated Users while restricting full control to SYSTEM and Admins.
pub fn create_system_host_alive_guard() -> Option<SystemHostAliveGuard> {
    #[cfg(windows)]
    {
        win::create_system_host_alive_guard().map(|handle| SystemHostAliveGuard { _handle: handle })
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Non-blocking poll (0ms wait) on `Global\VeloxSystemHostStop`.
///
/// Returns `true` when `VeloxService` has signaled graceful shutdown for `--system-host`.
pub fn poll_system_host_stop_event() -> bool {
    #[cfg(windows)]
    {
        win::poll_system_host_stop_event()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Signals `VeloxService` (`Global\VeloxRequestUiLaunch`) to open (or focus) `Velox.exe`
/// elevated as the console Administrator without triggering a UAC prompt.
/// Returns `true` if `VeloxService` received the signal.
pub fn request_elevated_ui_launch() -> bool {
    #[cfg(windows)]
    {
        win::request_elevated_ui_launch()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Non-blocking poll (0ms) on `Global\VeloxShowExistingUi` (auto-reset).
/// Returns `true` when `VeloxService` requested that the already-open elevated Dashboard
/// restore itself and come to the foreground.
pub fn poll_show_existing_ui_event() -> bool {
    #[cfg(windows)]
    {
        win::poll_show_existing_ui_event()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Signals `Global\VeloxShowExistingUi` to wake an already-running Velox Dashboard window.
pub fn signal_show_existing_ui_event() -> bool {
    signal_existing_admin_event(UI_SHOW_EXISTING_EVENT)
}

/// Signals `--system-host` (`Global\VeloxKickClient`) to immediately disconnect the active client.
pub fn signal_kick_active_client() -> bool {
    #[cfg(windows)]
    {
        win::signal_kick_active_client()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Non-blocking poll (0ms) on `Global\VeloxKickClient` (auto-reset).
pub fn poll_kick_active_client() -> bool {
    #[cfg(windows)]
    {
        win::poll_kick_active_client()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Signals `--system-host` (`Global\VeloxKickBlockClient`) to kick the active guest AND
/// temporarily block reconnects from their IP (5 minutes).
pub fn signal_kick_and_block_active_client() -> bool {
    #[cfg(windows)]
    {
        win::signal_kick_and_block_active_client()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Non-blocking poll (0ms) on `Global\VeloxKickBlockClient` (auto-reset).
pub fn poll_kick_and_block_active_client() -> bool {
    #[cfg(windows)]
    {
        win::poll_kick_and_block_active_client()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Enables or disables automatic elevated startup at Windows logon via Scheduled Task
/// `VeloxAutostart` (`RunLevel=HighestAvailable`, zero UAC prompt at boot).
/// Disabled in Portable Edition so zero tasks or registry keys are written.
pub fn configure_windows_autostart(enabled: bool) -> Result<(), String> {
    if is_portable_mode() {
        return Err("disabled in Portable mode".to_owned());
    }
    #[cfg(windows)]
    {
        win::configure_windows_autostart_native(enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Ok(())
    }
}

/// Command-line flag passed by both Windows logon startup paths (`VeloxAutostart` + `HKCU\...\Run`).
pub const AUTOSTART_ARG: &str = "--autostart";
/// Value name of the visible per-user startup entry (Task Manager → "App di avvio").
pub const USER_RUN_VALUE_NAME: &str = "Velox";

/// State of the per-user `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Velox` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserStartupEntryState {
    /// No visible startup entry registered for the current user.
    Missing,
    /// Registered and enabled (runs at logon).
    Enabled,
    /// Registered but disabled by the user in Task Manager / Impostazioni → App → Avvio.
    DisabledByUser,
}

/// `StartupApproved\Run` blobs use an odd first byte (`0x03`, `0x07`, ...) for "disabled".
fn startup_approved_blob_is_disabled(data: &[u8]) -> bool {
    data.first().is_some_and(|b| b & 1 == 1)
}

fn build_user_run_command(exe: &std::path::Path) -> String {
    format!("\"{}\" {AUTOSTART_ARG}", exe.display())
}

/// Two-way sync between `settings.auto_start_windows` and the Task Manager startup entry:
/// Task Manager "Disabilitato" always wins; re-enabling it in Task Manager turns autostart back on.
fn reconciled_autostart_desired(state: UserStartupEntryState, setting_enabled: bool) -> bool {
    match state {
        UserStartupEntryState::DisabledByUser => false,
        UserStartupEntryState::Enabled => true,
        UserStartupEntryState::Missing => setting_enabled,
    }
}

/// Returns the state of the visible per-user startup entry (always `Missing` as `LocalSystem`).
pub fn user_startup_entry_state() -> UserStartupEntryState {
    #[cfg(windows)]
    {
        win::user_startup_entry_state_native()
    }
    #[cfg(not(windows))]
    {
        UserStartupEntryState::Missing
    }
}

/// Reconciles `settings.auto_start_windows` with the Task Manager startup entry and (when elevated)
/// repairs `VeloxAutostart` + `HKCU\...\Run\Velox` in the background. Returns the desired value.
/// Always a no-op returning `false` in Portable Edition.
pub fn reconcile_user_autostart(setting_enabled: bool) -> bool {
    if is_portable_mode() {
        return false;
    }
    #[cfg(windows)]
    {
        win::reconcile_user_autostart_native(setting_enabled)
    }
    #[cfg(not(windows))]
    {
        setting_enabled
    }
}

/// Removes only the elevated `VeloxAutostart` task (keeps the visible Task Manager entry).
pub fn remove_autostart_task() {
    #[cfg(windows)]
    win::remove_autostart_task_native();
}

/// Returns `true` if the `VeloxAutostart` elevated logon task is currently registered.
pub fn is_windows_autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        win::is_windows_autostart_enabled_native()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Relaunches the current `Velox.exe` with Windows Administrator elevation (`runas`).
/// Used only as fallback when `VeloxService` is not installed (portable execution).
pub fn launch_current_exe_elevated_uac(extra_args: &[OsString]) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::launch_current_exe_elevated_uac(extra_args)
    }
    #[cfg(not(windows))]
    {
        let _ = extra_args;
        Err("elevation only supported on Windows".to_owned())
    }
}

/// Ensures the calling thread is attached to whichever desktop currently receives user input
/// (such as `"Default"`, `"Winlogon"` on UAC / Lock Screen, or `"Screen-saver"`).
pub fn sync_thread_to_active_input_desktop() -> DesktopSyncResult {
    #[cfg(windows)]
    {
        win::sync_thread_to_active_input_desktop()
    }
    #[cfg(not(windows))]
    {
        DesktopSyncResult::Failed("input desktop switching is only supported on Windows".to_owned())
    }
}

/// Injects an official Windows Secure Attention Sequence (`Ctrl+Alt+Del`) via `sas.dll!SendSAS(FALSE)`.
pub fn inject_ctrl_alt_del_sas() -> Result<(), String> {
    #[cfg(windows)]
    {
        win::inject_ctrl_alt_del_sas()
    }
    #[cfg(not(windows))]
    {
        Err("SendSAS is only supported on Windows".to_owned())
    }
}

/// Locks a sensitive file's NTFS DACL (with inheritance disabled) exclusively to
/// `NT AUTHORITY\SYSTEM` and `BUILTIN\Administrators` (`D:P(A;;GA;;;SY)(A;;GA;;;BA)`).
pub fn restrict_file_to_system_and_admins(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::restrict_file_to_system_and_admins(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

/// Applies a protected NTFS DACL granting Full Control to `SYSTEM` and `Administrators` and
/// read-only (`GR`) access to `Authenticated Users` (`D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;AU)`),
/// allowing non-elevated Companion Dashboard sessions to read non-secret status/cert files.
pub fn allow_authenticated_users_read(path: &Path) {
    #[cfg(windows)]
    {
        win::allow_authenticated_users_read(path);
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

/// Serializes cross-process read-modify-write mutations of `friends.json` using the named
/// Windows mutex `Global\VeloxFriendsLock` (`SYSTEM + Administrators`, 3s timeout, handles
/// `WAIT_ABANDONED` safely). Falls back to running `f()` directly if the OS mutex cannot be
/// opened in unprivileged standalone/test environments.
pub fn with_friends_store_lock<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(windows)]
    {
        let _guard = win::acquire_friends_store_lock();
        f()
    }
    #[cfg(not(windows))]
    {
        f()
    }
}

/// Returns `true` if `VeloxService` is registered with the local Windows Service Control Manager.
pub fn is_velox_service_installed() -> bool {
    #[cfg(windows)]
    {
        win::is_velox_service_installed()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns the uppercase ASCII drive letter (e.g. `'C'`) of the real Windows system directory,
/// resolved via `GetSystemDirectoryW` (immune to environment variable spoofing).
#[cfg(windows)]
pub(crate) fn system_drive_letter() -> u8 {
    win::system_drive_letter()
}

/// Returns the canonical installation path for the `VeloxService` binary (`%ProgramFiles%\Velox\Velox.exe`).
pub fn installed_service_exe_path() -> PathBuf {
    #[cfg(windows)]
    {
        win::installed_service_exe_path()
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(r"C:\Program Files\Velox\Velox.exe")
    }
}

/// Launches the current executable elevated via the official Windows UAC prompt (`ShellExecuteW("runas")`)
/// with `--install-service` to install/repair `VeloxService` (`NT AUTHORITY\SYSTEM`) in 1 click without PowerShell.
pub fn launch_install_service_elevated(
    parent_hwnd: isize,
    extra_service_args: &[OsString],
) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::launch_install_service_elevated(parent_hwnd, extra_service_args, true, false, false)
    }
    #[cfg(not(windows))]
    {
        let _ = (parent_hwnd, extra_service_args);
        Err(crate::i18n::tr("Installazione servizio disponibile solo su Windows.").to_owned())
    }
}

/// Executes the native `--install-service` workflow (copies `Velox.exe` to `C:\Program Files\Velox`,
/// hardens ACLs, migrates config, sets `SoftwareSASGeneration = 3`, opens Firewall ports, registers
/// and starts `VeloxService` as `LocalSystem`, updates Desktop shortcut, and reopens Companion UI).
pub fn run_install_service_cli(rest_args: &[OsString]) -> ExitCode {
    #[cfg(windows)]
    {
        win::run_install_service_cli(rest_args)
    }
    #[cfg(not(windows))]
    {
        let _ = rest_args;
        ExitCode::FAILURE
    }
}

/// Executes the native `--uninstall-service` workflow (requires Admin/SYSTEM): closes Dashboard
/// windows, stops & deletes `VeloxService`, removes the legacy `VeloxHost` scheduled task and
/// Windows Firewall rules, and removes runtime state markers (`service.mode`, `live_status.json`,
/// `live_pin.secret`) while preserving identity/config unless `--purge-config` is passed.
pub fn run_uninstall_service_cli(rest_args: &[OsString]) -> ExitCode {
    #[cfg(windows)]
    {
        win::run_uninstall_service_cli(rest_args)
    }
    #[cfg(not(windows))]
    {
        let _ = rest_args;
        ExitCode::FAILURE
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct UninstallServiceOptions {
    silent: bool,
    purge_config: bool,
}

fn parse_uninstall_service_options(args: &[OsString]) -> UninstallServiceOptions {
    let mut opts = UninstallServiceOptions::default();
    for arg in args {
        match arg.to_str() {
            Some("--silent") => opts.silent = true,
            Some("--purge-config") => opts.purge_config = true,
            _ => {}
        }
    }
    opts
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct InstallServiceOptions {
    caller_pid: Option<u32>,
    elevated_attempt: bool,
    no_relaunch: bool,
    silent: bool,
    no_desktop_shortcut: bool,
    username: Option<String>,
    pub language: Option<velox_core::i18n::UiLanguage>,
    has_explicit_service_args: bool,
    service_args: Vec<OsString>,
    port: u16,
}

fn fill_default_service_args(safe_args: &mut Vec<OsString>) -> u16 {
    let port = extract_flag_u16(safe_args, "--port").unwrap_or(velox_core::DEFAULT_PORT);
    if extract_flag_u16(safe_args, "--port").is_none() {
        upsert_flag_pair(safe_args, "--port", &port.to_string());
    }
    if !safe_args.iter().any(|a| a == "--codec") {
        upsert_flag_pair(safe_args, "--codec", "h264");
    }
    if !safe_args.iter().any(|a| a == "--fps") {
        upsert_flag_pair(safe_args, "--fps", "60");
    }
    if !safe_args.iter().any(|a| a == "--bitrate-kbps") {
        upsert_flag_pair(safe_args, "--bitrate-kbps", "15000");
    }
    port
}

fn parse_install_service_options(args: &[OsString]) -> InstallServiceOptions {
    let mut caller_pid = None;
    let mut elevated_attempt = false;
    let mut no_relaunch = false;
    let mut silent = false;
    let mut no_desktop_shortcut = false;
    let mut username = None;
    let mut language = None;

    let mut idx = 0usize;
    while idx < args.len() {
        let Some(token) = args[idx].to_str() else {
            idx += 1;
            continue;
        };
        if let Some(inline_val) = token.strip_prefix("--username=") {
            if let Ok(valid) = velox_core::friends::validate_username(inline_val) {
                username = Some(valid);
            }
            idx += 1;
            continue;
        }
        if let Some(inline_lang) = token
            .strip_prefix("--language=")
            .or_else(|| token.strip_prefix("--lang="))
        {
            if let Some(parsed) = velox_core::i18n::UiLanguage::parse_str(inline_lang) {
                language = Some(parsed);
            }
            idx += 1;
            continue;
        }
        match token {
            "--caller-pid" => {
                if let Some(pid) = args
                    .get(idx + 1)
                    .and_then(|v| v.to_str())
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|&p| p > 0)
                {
                    caller_pid = Some(pid);
                    idx += 2;
                } else {
                    idx += 1;
                }
            }
            "--username" => {
                if let Some(raw_user) = args.get(idx + 1).and_then(|v| v.to_str()) {
                    if let Ok(valid) = velox_core::friends::validate_username(raw_user) {
                        username = Some(valid);
                        idx += 2;
                    } else if raw_user.starts_with("--") {
                        idx += 1;
                    } else {
                        idx += 2;
                    }
                } else {
                    idx += 1;
                }
            }
            "--language" | "--lang" => {
                if let Some(raw_lang) = args.get(idx + 1).and_then(|v| v.to_str()) {
                    if let Some(parsed) = velox_core::i18n::UiLanguage::parse_str(raw_lang) {
                        language = Some(parsed);
                        idx += 2;
                    } else if raw_lang.starts_with("--") {
                        idx += 1;
                    } else {
                        idx += 2;
                    }
                } else {
                    idx += 1;
                }
            }
            "--elevated-attempt" => {
                elevated_attempt = true;
                idx += 1;
            }
            "--no-relaunch" => {
                no_relaunch = true;
                idx += 1;
            }
            "--silent" => {
                silent = true;
                idx += 1;
            }
            "--no-desktop-shortcut" => {
                no_desktop_shortcut = true;
                idx += 1;
            }
            _ => {
                idx += 1;
            }
        }
    }

    let mut safe_args = filter_safe_service_args(args);
    let has_explicit_service_args = !safe_args.is_empty();
    let port = fill_default_service_args(&mut safe_args);

    InstallServiceOptions {
        caller_pid,
        elevated_attempt,
        no_relaunch,
        silent,
        no_desktop_shortcut,
        username,
        language,
        has_explicit_service_args,
        service_args: safe_args,
        port,
    }
}

fn split_windows_command_line(cmdline: &str) -> Vec<OsString> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    let chars: Vec<char> = cmdline.chars().collect();
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if !in_quotes && ch.is_whitespace() {
            if has_token {
                out.push(OsString::from(std::mem::take(&mut current)));
                has_token = false;
            }
            i += 1;
            continue;
        }
        has_token = true;
        if ch == '\\' {
            let mut bs = 0usize;
            while i < chars.len() && chars[i] == '\\' {
                bs += 1;
                i += 1;
            }
            if i < chars.len() && chars[i] == '"' {
                for _ in 0..(bs / 2) {
                    current.push('\\');
                }
                if bs % 2 == 1 {
                    current.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
                i += 1;
            } else {
                for _ in 0..bs {
                    current.push('\\');
                }
            }
        } else if ch == '"' {
            in_quotes = !in_quotes;
            i += 1;
        } else {
            current.push(ch);
            i += 1;
        }
    }
    if has_token {
        out.push(OsString::from(current));
    }
    out
}

fn extract_flag_u16(args: &[OsString], flag: &str) -> Option<u16> {
    let pos = args.iter().position(|a| a == flag)?;
    args.get(pos + 1)?.to_str()?.parse::<u16>().ok()
}

/// Stops `VeloxService` via the Win32 Service Control Manager and waits up to `timeout` for
/// `SERVICE_STOPPED`.
///
/// Returns `Ok(true)` if the service existed and is now stopped, or `Ok(false)` if `VeloxService`
/// is not installed.
pub fn stop_velox_service(timeout: Duration) -> Result<bool, String> {
    #[cfg(windows)]
    {
        win::stop_velox_service(timeout)
    }
    #[cfg(not(windows))]
    {
        let _ = timeout;
        Ok(false)
    }
}

/// Starts `VeloxService` via the Win32 Service Control Manager and waits up to `timeout` for
/// `SERVICE_RUNNING`.
pub fn start_velox_service(timeout: Duration) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::start_velox_service(timeout)
    }
    #[cfg(not(windows))]
    {
        let _ = timeout;
        Err("Windows Service control is only supported on Windows".to_owned())
    }
}

/// Filters CLI arguments forwarded by `VeloxService` to its interactive `--system-host` child.
///
/// Only strictly validated host runtime flags are preserved:
/// `--port`, `--codec`, `--fps`, `--bitrate-kbps`, and `--no-audio`.
pub fn filter_safe_service_args(args: &[OsString]) -> Vec<OsString> {
    let mut filtered = Vec::new();
    let mut idx = 0usize;

    while idx < args.len() {
        let Some(token) = args[idx].to_str() else {
            idx += 1;
            continue;
        };

        if token == "--no-audio" {
            if !filtered.iter().any(|a| a == "--no-audio") {
                filtered.push(OsString::from("--no-audio"));
            }
            idx += 1;
            continue;
        }

        let (flag, inline_value) = match token.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (token, None),
        };

        let next_value = || -> Option<&str> {
            if let Some(v) = inline_value {
                Some(v)
            } else {
                args.get(idx + 1).and_then(|v| v.to_str())
            }
        };

        match flag {
            "--port" => {
                if let Some(val) = next_value().and_then(|v| v.parse::<u16>().ok()) {
                    if val > 0 {
                        upsert_flag_pair(&mut filtered, "--port", &val.to_string());
                    }
                    idx += if inline_value.is_some() { 1 } else { 2 };
                } else {
                    idx += 1;
                }
            }
            "--codec" => {
                if let Some(val) = next_value() {
                    let lower = val.to_ascii_lowercase();
                    if lower == "h264" || lower == "hevc" {
                        upsert_flag_pair(&mut filtered, "--codec", &lower);
                        idx += if inline_value.is_some() { 1 } else { 2 };
                    } else {
                        // Avoid swallowing a following `--flag` token when `--codec` had no value.
                        idx += if inline_value.is_some() || val.starts_with("--") {
                            1
                        } else {
                            2
                        };
                    }
                } else {
                    idx += 1;
                }
            }
            "--fps" => {
                if let Some(val) = next_value().and_then(|v| v.parse::<u32>().ok()) {
                    if (1..=240).contains(&val) {
                        upsert_flag_pair(&mut filtered, "--fps", &val.to_string());
                    }
                    idx += if inline_value.is_some() { 1 } else { 2 };
                } else {
                    idx += 1;
                }
            }
            "--bitrate-kbps" => {
                if let Some(val) = next_value().and_then(|v| v.parse::<u32>().ok()) {
                    if (500..=150_000).contains(&val) {
                        upsert_flag_pair(&mut filtered, "--bitrate-kbps", &val.to_string());
                    }
                    idx += if inline_value.is_some() { 1 } else { 2 };
                } else {
                    idx += 1;
                }
            }
            _ => {
                idx += 1;
            }
        }
    }

    filtered
}

fn upsert_flag_pair(out: &mut Vec<OsString>, flag: &str, value: &str) {
    if let Some(pos) = out.iter().position(|item| item == flag) {
        if pos + 1 < out.len() {
            out[pos + 1] = OsString::from(value);
            return;
        }
    }
    out.push(OsString::from(flag));
    out.push(OsString::from(value));
}

/// Atomically writes `live_status.json` inside `config_dir` using a unique temp file + rename.
pub fn write_live_status(config_dir: &Path, status: &ServiceLiveStatus) {
    if let Err(err) = std::fs::create_dir_all(config_dir) {
        tracing::warn!(
            dir = %config_dir.display(),
            error = %err,
            "failed to create directory for live_status.json"
        );
        return;
    }

    // In shared service mode, never expose the live one-time pairing PIN in the world-readable
    // `live_status.json`: store it separately in `live_pin.secret` (SYSTEM + Administrators only)
    // so non-elevated local processes cannot read the PIN to connect to the privileged service.
    #[cfg(windows)]
    let split_secret_pin = (win::is_running_as_system() || win::is_running_as_admin())
        && shared_service_config_dir().is_some_and(|shared| shared == config_dir);
    #[cfg(not(windows))]
    let split_secret_pin = false;

    let public_status = if split_secret_pin {
        let mut scrubbed = status.clone();
        scrubbed.pairing_code.clear();
        scrubbed
    } else {
        status.clone()
    };

    if split_secret_pin {
        let pin_target = config_dir.join("live_pin.secret");
        let pin_seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pin_tmp = config_dir.join(format!(
            "live_pin.secret.tmp.{}.{pin_seq}",
            std::process::id()
        ));
        if std::fs::write(&pin_tmp, status.pairing_code.as_bytes()).is_ok() {
            let _ = restrict_file_to_system_and_admins(&pin_tmp);
            if std::fs::rename(&pin_tmp, &pin_target).is_err() {
                let _ = std::fs::remove_file(&pin_tmp);
            } else {
                let _ = restrict_file_to_system_and_admins(&pin_target);
            }
        }
    }

    let payload = serialize_live_status_json(&public_status);
    let target = config_dir.join(LIVE_STATUS_FILENAME);
    let seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = config_dir.join(format!(
        "{LIVE_STATUS_FILENAME}.tmp.{}.{seq}",
        std::process::id()
    ));

    if let Err(err) = std::fs::write(&tmp, payload.as_bytes()) {
        tracing::warn!(
            path = %tmp.display(),
            error = %err,
            "failed to write temporary live_status.json"
        );
        let _ = std::fs::remove_file(&tmp);
        return;
    }

    // Apply read-only Authenticated Users DACL on the staged file *before* atomic rename so
    // non-elevated Companion Dashboard polls never observe a transient Access Denied window.
    // Guard on SYSTEM/Admin so unprivileged dev/test callers do not strip their own write/delete rights.
    #[cfg(windows)]
    if win::is_running_as_system() || win::is_running_as_admin() {
        allow_authenticated_users_read(&tmp);
    }

    let mut renamed = false;
    for attempt in 0..3 {
        match std::fs::rename(&tmp, &target) {
            Ok(()) => {
                renamed = true;
                break;
            }
            Err(err) if attempt < 2 => {
                tracing::debug!(
                    attempt = attempt + 1,
                    error = %err,
                    "retrying atomic rename for live_status.json"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                tracing::warn!(
                    path = %target.display(),
                    error = %err,
                    "failed to atomically replace live_status.json"
                );
            }
        }
    }

    if !renamed {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Safely reads and parses `live_status.json` from `config_dir` (capped at 16 KiB, zero dependencies).
pub fn read_live_status(config_dir: &Path) -> Option<ServiceLiveStatus> {
    let path = config_dir.join(LIVE_STATUS_FILENAME);
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(1024);
    file.take((MAX_LIVE_STATUS_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_LIVE_STATUS_BYTES {
        return None;
    }
    let text = String::from_utf8(buf).ok()?;
    let mut parsed = parse_live_status_json(&text)?;
    if parsed.pairing_code.is_empty() {
        let pin_path = config_dir.join("live_pin.secret");
        if let Ok(pin_file) = std::fs::File::open(pin_path) {
            let mut pin_buf = Vec::with_capacity(64);
            if pin_file.take(65).read_to_end(&mut pin_buf).is_ok() && pin_buf.len() <= 64 {
                if let Ok(pin_str) = String::from_utf8(pin_buf) {
                    let trimmed = pin_str.trim();
                    if !trimmed.is_empty() && !trimmed.chars().any(char::is_control) {
                        parsed.pairing_code = trimmed.to_owned();
                    }
                }
            }
        }
    }
    Some(parsed)
}

/// Entry point for `Velox.exe --service`: connects to the Windows Service Control Manager (SCM)
/// and supervises the interactive Session-1 `NT AUTHORITY\SYSTEM` `--system-host` child process.
pub fn run_windows_service_dispatcher(forwarded_args: Vec<OsString>) -> ExitCode {
    #[cfg(windows)]
    {
        win::run_windows_service_dispatcher(forwarded_args)
    }
    #[cfg(not(windows))]
    {
        let _ = forwarded_args;
        ExitCode::FAILURE
    }
}

fn serialize_live_status_json(status: &ServiceLiveStatus) -> String {
    let mut out = String::with_capacity(512);
    out.push('{');
    push_json_key(&mut out, "pid", true);
    out.push_str(&status.pid.to_string());

    push_json_key(&mut out, "port", false);
    out.push_str(&status.port.to_string());

    push_json_key(&mut out, "pairing_code", false);
    push_json_str(&mut out, &status.pairing_code);

    push_json_key(&mut out, "cert_sha256", false);
    push_json_str(&mut out, &status.cert_sha256);

    push_json_key(&mut out, "velox_id", false);
    push_json_str(&mut out, &status.velox_id);

    push_json_key(&mut out, "user_tag", false);
    push_json_opt_str(&mut out, status.user_tag.as_deref());

    push_json_key(&mut out, "device_name", false);
    push_json_str(&mut out, &status.device_name);

    push_json_key(&mut out, "host_accepting_connections", false);
    out.push_str(if status.host_accepting_connections {
        "true"
    } else {
        "false"
    });

    push_json_key(&mut out, "lan_ip", false);
    push_json_str(&mut out, &status.lan_ip);

    push_json_key(&mut out, "tailscale_ip", false);
    push_json_opt_str(&mut out, status.tailscale_ip.as_deref());

    push_json_key(&mut out, "public_endpoint", false);
    push_json_opt_str(&mut out, status.public_endpoint.as_deref());

    push_json_key(&mut out, "upnp_active", false);
    out.push_str(if status.upnp_active { "true" } else { "false" });

    push_json_key(&mut out, "signaling_status", false);
    push_json_str(&mut out, &status.signaling_status);

    push_json_key(&mut out, "running_as_system", false);
    out.push_str(if status.running_as_system {
        "true"
    } else {
        "false"
    });

    push_json_key(&mut out, "active_client_name", false);
    push_json_opt_str(&mut out, status.active_client_name.as_deref());

    push_json_key(&mut out, "active_client_ip", false);
    push_json_opt_str(&mut out, status.active_client_ip.as_deref());

    push_json_key(&mut out, "active_client_platform", false);
    push_json_opt_str(&mut out, status.active_client_platform.as_deref());

    push_json_key(&mut out, "active_client_view_only", false);
    out.push_str(if status.active_client_view_only {
        "true"
    } else {
        "false"
    });

    push_json_key(&mut out, "active_client_location", false);
    push_json_opt_str(&mut out, status.active_client_location.as_deref());

    push_json_key(&mut out, "active_client_since_unix", false);
    match status.active_client_since_unix {
        Some(ts) => out.push_str(&ts.to_string()),
        None => out.push_str("null"),
    }

    push_json_key(&mut out, "active_client_count", false);
    out.push_str(&status.active_client_count.to_string());

    push_json_key(&mut out, "active_client_names", false);
    out.push('[');
    for (idx, name) in status.active_client_names.iter().take(8).enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_json_str(&mut out, name);
    }
    out.push(']');

    push_json_key(&mut out, "active_client_rtt_ms", false);
    match status.active_client_rtt_ms {
        Some(rtt) => out.push_str(&rtt.to_string()),
        None => out.push_str("null"),
    }

    push_json_key(&mut out, "active_client_battery_pct", false);
    match status.active_client_battery_pct.filter(|&b| b <= 100) {
        Some(pct) => out.push_str(&pct.to_string()),
        None => out.push_str("null"),
    }

    push_json_key(&mut out, "active_client_charging", false);
    out.push_str(if status.active_client_charging {
        "true"
    } else {
        "false"
    });

    let safe_net_kind = status
        .active_client_network_kind
        .as_deref()
        .and_then(sanitize_network_kind_token);
    push_json_key(&mut out, "active_client_network_kind", false);
    push_json_opt_str(&mut out, safe_net_kind.as_deref());

    out.push('}');
    out
}

fn sanitize_network_kind_token(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|&ch| ch.is_ascii_graphic() || ch == ' ')
        .take(16)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn push_json_key(out: &mut String, key: &str, first: bool) {
    if !first {
        out.push(',');
    }
    push_json_str(out, key);
    out.push(':');
}

fn push_json_opt_str(out: &mut String, value: Option<&str>) {
    match value {
        Some(s) => push_json_str(out, s),
        None => out.push_str("null"),
    }
}

fn push_json_str(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn parse_live_status_json(input: &str) -> Option<ServiceLiveStatus> {
    let mut parser = JsonParser::new(input);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();

    let mut status = ServiceLiveStatus::default();
    let mut has_pid = false;
    let mut has_port = false;

    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();

        match key.as_str() {
            "pid" => {
                let n = parser.parse_u64()?;
                status.pid = u32::try_from(n).ok()?;
                has_pid = true;
            }
            "port" => {
                let n = parser.parse_u64()?;
                status.port = u16::try_from(n).ok()?;
                has_port = true;
            }
            "pairing_code" => status.pairing_code = parser.parse_string()?,
            "cert_sha256" => status.cert_sha256 = parser.parse_string()?,
            "velox_id" => status.velox_id = parser.parse_string()?,
            "user_tag" => status.user_tag = parser.parse_opt_string()?,
            "device_name" => status.device_name = parser.parse_string()?,
            "host_accepting_connections" => {
                status.host_accepting_connections = parser.parse_bool()?;
            }
            "lan_ip" => status.lan_ip = parser.parse_string()?,
            "tailscale_ip" => status.tailscale_ip = parser.parse_opt_string()?,
            "public_endpoint" => status.public_endpoint = parser.parse_opt_string()?,
            "upnp_active" => status.upnp_active = parser.parse_bool()?,
            "signaling_status" => status.signaling_status = parser.parse_string()?,
            "running_as_system" => status.running_as_system = parser.parse_bool()?,
            "active_client_name" => status.active_client_name = parser.parse_opt_string()?,
            "active_client_ip" => status.active_client_ip = parser.parse_opt_string()?,
            "active_client_platform" => status.active_client_platform = parser.parse_opt_string()?,
            "active_client_view_only" => status.active_client_view_only = parser.parse_bool()?,
            "active_client_location" => status.active_client_location = parser.parse_opt_string()?,
            "active_client_since_unix" => {
                if parser.peek_byte() == Some(b'n') {
                    parser.skip_value(0)?;
                    status.active_client_since_unix = None;
                } else {
                    status.active_client_since_unix = Some(parser.parse_u64()?);
                }
            }
            "active_client_count" => {
                let n = parser.parse_u64()?;
                status.active_client_count = u8::try_from(n.min(16)).unwrap_or(0);
            }
            "active_client_names" => {
                status.active_client_names = parser.parse_string_array()?;
            }
            "active_client_rtt_ms" => {
                if parser.peek_byte() == Some(b'n') {
                    parser.skip_value(0)?;
                    status.active_client_rtt_ms = None;
                } else {
                    let n = parser.parse_u64()?;
                    status.active_client_rtt_ms = u16::try_from(n).ok();
                }
            }
            "active_client_battery_pct" => {
                if parser.peek_byte() == Some(b'n') {
                    parser.skip_value(0)?;
                    status.active_client_battery_pct = None;
                } else {
                    let n = parser.parse_u64()?;
                    status.active_client_battery_pct = u8::try_from(n).ok().filter(|&b| b <= 100);
                }
            }
            "active_client_charging" => {
                status.active_client_charging = parser.parse_bool()?;
            }
            "active_client_network_kind" => {
                status.active_client_network_kind = parser
                    .parse_opt_string()?
                    .and_then(|s| sanitize_network_kind_token(&s));
            }
            _ => parser.skip_value(0)?,
        }

        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => {
                parser.pos += 1;
            }
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len() || !has_pid || !has_port {
        return None;
    }

    Some(status)
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn is_unsafe_ipc_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{2028}'
                | '\u{2029}'
                | '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

fn sanitize_ipc_field(raw: &str, max_chars: usize) -> String {
    raw.trim()
        .chars()
        .filter(|&ch| !is_unsafe_ipc_char(ch))
        .take(max_chars)
        .collect()
}

fn is_valid_request_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_symlink_or_reparse_path(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn read_bounded_ipc_file_with_mtime(
    path: &Path,
    max_bytes: usize,
) -> Option<(String, SystemTime)> {
    if is_symlink_or_reparse_path(path) {
        return None;
    }
    #[cfg(windows)]
    let (file, mtime) = {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .ok()?;
        let meta = f.metadata().ok()?;
        if !meta.is_file() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return None;
        }
        (f, meta.modified().ok()?)
    };
    #[cfg(not(windows))]
    let (file, mtime) = {
        let f = std::fs::File::open(path).ok()?;
        let meta = f.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        (f, meta.modified().ok()?)
    };

    let mut buf = Vec::with_capacity(512);
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    let text = String::from_utf8(buf).ok()?;
    Some((text, mtime))
}

fn read_bounded_ipc_file(path: &Path, max_bytes: usize) -> Option<String> {
    read_bounded_ipc_file_with_mtime(path, max_bytes).map(|(text, _)| text)
}

fn remove_ipc_file_safe(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    #[cfg(windows)]
    let is_reparse = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    };
    #[cfg(not(windows))]
    let is_reparse = false;
    if !meta.file_type().is_symlink() && !is_reparse && meta.file_type().is_file() {
        let _ = std::fs::remove_file(path);
    }
}

fn claim_and_read_bounded_ipc_file(
    dir: &Path,
    filename: &str,
    max_bytes: usize,
) -> Option<String> {
    let path = dir.join(filename);
    if is_symlink_or_reparse_path(&path) {
        return None;
    }
    let seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let reading_path = dir.join(format!("{filename}.reading.{}.{seq}", std::process::id()));
    if std::fs::rename(&path, &reading_path).is_err() {
        return None;
    }
    let text = read_bounded_ipc_file(&reading_path, max_bytes);
    remove_ipc_file_safe(&reading_path);
    text
}

fn write_admin_only_json_atomic(
    config_dir: &Path,
    filename: &str,
    payload: &str,
) -> Result<(), String> {
    write_admin_only_file_atomic_bounded(config_dir, filename, payload, MAX_APPROVAL_IPC_BYTES)
}

/// Atomically writes a secret or IPC file protected with `SYSTEM + Administrators`-only DACL
/// (`CreateFileW` + `SECURITY_ATTRIBUTES`, zero TOCTOU, anti-symlink/reparse).
pub fn write_admin_only_secret_file_atomic(
    config_dir: &Path,
    filename: &str,
    payload: &str,
) -> Result<(), String> {
    write_admin_only_file_atomic_bounded(
        config_dir,
        filename,
        payload,
        MAX_CLOUD_SECRET_IPC_BYTES,
    )
}

/// Reads a bounded UTF-8 secret/IPC file without following symlinks or NTFS reparse points.
pub fn read_bounded_secret_file(path: &Path, max_bytes: usize) -> Option<String> {
    read_bounded_ipc_file(path, max_bytes)
}

fn write_admin_only_file_atomic_bounded(
    config_dir: &Path,
    filename: &str,
    payload: &str,
    max_bytes: usize,
) -> Result<(), String> {
    if payload.len() > max_bytes {
        return Err(format!("protected IPC payload exceeds {max_bytes} bytes"));
    }
    if is_symlink_or_reparse_path(config_dir) {
        return Err("refusing to write approval IPC into symlink/reparse directory".to_owned());
    }
    std::fs::create_dir_all(config_dir)
        .map_err(|e| format!("failed to create approval IPC directory: {e}"))?;
    let target = config_dir.join(filename);
    if is_symlink_or_reparse_path(&target) {
        return Err(format!(
            "refusing to overwrite symlink/reparse file {}",
            target.display()
        ));
    }

    let seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = config_dir.join(format!("{filename}.tmp.{}.{seq}", std::process::id()));
    {
        #[cfg(windows)]
        let mut f = win::create_restricted_ipc_temp_file(&tmp)?;
        #[cfg(not(windows))]
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("failed to create temp approval IPC file: {e}"))?;
        if let Err(err) = f.write_all(payload.as_bytes()) {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("failed to write temp approval IPC file: {err}"));
        }
        if let Err(err) = f.sync_all() {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("failed to flush temp approval IPC file: {err}"));
        }
    }

    #[cfg(windows)]
    let enforce_admin_dacl = win::is_running_as_system() || win::is_running_as_admin();
    #[cfg(not(windows))]
    let enforce_admin_dacl = false;

    let mut renamed = false;
    let mut last_err = String::new();
    for attempt in 0..3 {
        if is_symlink_or_reparse_path(&target) {
            let _ = std::fs::remove_file(&tmp);
            return Err("refusing to rename over symlink/reparse approval IPC target".to_owned());
        }
        match std::fs::rename(&tmp, &target) {
            Ok(()) => {
                renamed = true;
                break;
            }
            Err(err) if attempt < 2 => {
                last_err = err.to_string();
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                last_err = err.to_string();
            }
        }
    }

    if !renamed {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "failed to atomically replace {}: {last_err}",
            target.display()
        ));
    }

    if enforce_admin_dacl {
        let _ = restrict_file_to_system_and_admins(&target);
    }
    Ok(())
}

fn serialize_pending_approval_json(req: &PendingApprovalRequest) -> String {
    let mut out = String::with_capacity(384);
    out.push('{');
    push_json_key(&mut out, "request_id", true);
    push_json_str(&mut out, &sanitize_ipc_field(&req.request_id, 64));

    push_json_key(&mut out, "is_friend_request", false);
    out.push_str(if req.is_friend_request { "true" } else { "false" });

    push_json_key(&mut out, "from_name", false);
    push_json_str(&mut out, &sanitize_ipc_field(&req.from_name, 80));

    push_json_key(&mut out, "from_tag", false);
    push_json_str(&mut out, &sanitize_ipc_field(&req.from_tag, 64));

    push_json_key(&mut out, "security_code", false);
    push_json_str(&mut out, &sanitize_ipc_field(&req.security_code, 32));

    push_json_key(&mut out, "location", false);
    push_json_str(&mut out, &sanitize_ipc_field(&req.location, 80));

    push_json_key(&mut out, "already_known", false);
    out.push_str(if req.already_known { "true" } else { "false" });

    push_json_key(&mut out, "expires_unix", false);
    out.push_str(&req.expires_unix.to_string());

    out.push('}');
    out
}

fn parse_pending_approval_json(input: &str) -> Option<PendingApprovalRequest> {
    let mut parser = JsonParser::new(input);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut request_id = String::new();
    let mut is_friend_request = false;
    let mut from_name = String::new();
    let mut from_tag = String::new();
    let mut security_code = String::new();
    let mut location = String::new();
    let mut already_known = false;
    let mut expires_unix = 0u64;
    let mut has_request_id = false;
    let mut has_expires = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();

        match key.as_str() {
            "request_id" => {
                request_id = sanitize_ipc_field(&parser.parse_string()?, 64);
                has_request_id = true;
            }
            "is_friend_request" => is_friend_request = parser.parse_bool()?,
            "from_name" => from_name = sanitize_ipc_field(&parser.parse_string()?, 80),
            "from_tag" => from_tag = sanitize_ipc_field(&parser.parse_string()?, 64),
            "security_code" => security_code = sanitize_ipc_field(&parser.parse_string()?, 32),
            "location" => location = sanitize_ipc_field(&parser.parse_string()?, 80),
            "already_known" => already_known = parser.parse_bool()?,
            "expires_unix" => {
                expires_unix = parser.parse_u64()?;
                has_expires = true;
            }
            _ => parser.skip_value(0)?,
        }

        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len() || !has_request_id || !has_expires {
        return None;
    }
    if !is_valid_request_id(&request_id) {
        return None;
    }

    Some(PendingApprovalRequest {
        request_id,
        is_friend_request,
        from_name,
        from_tag,
        security_code,
        location,
        already_known,
        expires_unix,
    })
}

fn serialize_pending_decision_json(dec: &PendingApprovalDecision) -> String {
    let mut out = String::with_capacity(128);
    out.push('{');
    push_json_key(&mut out, "request_id", true);
    push_json_str(&mut out, &sanitize_ipc_field(&dec.request_id, 64));

    push_json_key(&mut out, "choice", false);
    let choice_str = match dec.choice {
        ApprovalDecisionKind::Yes => "yes",
        ApprovalDecisionKind::No => "no",
        ApprovalDecisionKind::Cancel => "cancel",
    };
    push_json_str(&mut out, choice_str);
    out.push('}');
    out
}

fn parse_pending_decision_json(input: &str) -> Option<PendingApprovalDecision> {
    let mut parser = JsonParser::new(input);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut request_id = String::new();
    let mut choice: Option<ApprovalDecisionKind> = None;
    let mut has_request_id = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();

        match key.as_str() {
            "request_id" => {
                request_id = sanitize_ipc_field(&parser.parse_string()?, 64);
                has_request_id = true;
            }
            "choice" => {
                let raw = parser.parse_string()?;
                choice = match raw.as_str() {
                    "yes" => Some(ApprovalDecisionKind::Yes),
                    "no" => Some(ApprovalDecisionKind::No),
                    "cancel" => Some(ApprovalDecisionKind::Cancel),
                    _ => return None,
                };
            }
            _ => parser.skip_value(0)?,
        }

        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len() || !has_request_id || !is_valid_request_id(&request_id) {
        return None;
    }

    Some(PendingApprovalDecision {
        request_id,
        choice: choice?,
    })
}

/// Atomically writes `pending_approval.json` with a protected `SYSTEM + Administrators` DACL.
pub fn write_pending_approval(
    config_dir: &Path,
    req: &PendingApprovalRequest,
) -> Result<(), String> {
    if !is_valid_request_id(&req.request_id) {
        return Err("invalid pending approval request_id".to_owned());
    }
    let payload = serialize_pending_approval_json(req);
    write_admin_only_json_atomic(config_dir, PENDING_APPROVAL_FILENAME, &payload)
}

/// Reads and validates `pending_approval.json` (capped at 8 KiB, anti-reparse, auto-discards expired).
pub fn read_pending_approval(config_dir: &Path) -> Option<PendingApprovalRequest> {
    let path = config_dir.join(PENDING_APPROVAL_FILENAME);
    let text = read_bounded_ipc_file(&path, MAX_APPROVAL_IPC_BYTES)?;
    let parsed = parse_pending_approval_json(&text)?;
    if current_unix_secs() > parsed.expires_unix {
        return None;
    }
    Some(parsed)
}

/// Removes `pending_approval.json` and `pending_decision.json` safely without following symlinks.
pub fn clear_pending_approval_files(config_dir: &Path) {
    for name in [PENDING_APPROVAL_FILENAME, PENDING_DECISION_FILENAME] {
        let path = config_dir.join(name);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        #[cfg(windows)]
        let is_reparse = {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        };
        #[cfg(not(windows))]
        let is_reparse = false;
        if !meta.file_type().is_symlink() && !is_reparse && meta.file_type().is_file() {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Atomically writes `pending_decision.json` with a protected `SYSTEM + Administrators` DACL.
pub fn write_pending_decision(
    config_dir: &Path,
    dec: &PendingApprovalDecision,
) -> Result<(), String> {
    if !is_valid_request_id(&dec.request_id) {
        return Err("invalid pending decision request_id".to_owned());
    }
    let payload = serialize_pending_decision_json(dec);
    write_admin_only_json_atomic(config_dir, PENDING_DECISION_FILENAME, &payload)
}

/// Reads and validates `pending_decision.json` (capped at 8 KiB, anti-reparse).
pub fn read_pending_decision(config_dir: &Path) -> Option<PendingApprovalDecision> {
    let path = config_dir.join(PENDING_DECISION_FILENAME);
    let text = read_bounded_ipc_file(&path, MAX_APPROVAL_IPC_BYTES)?;
    parse_pending_decision_json(&text)
}

/// Loads persisted incoming Global Cloud Signaling friend requests (`pending_friend_requests.json`).
/// Anti-reparse and bounded to 64 KiB.
pub fn load_pending_cloud_friend_requests(
    config_dir: &Path,
) -> Vec<velox_core::cloud_signaling::PendingCloudFriendRequest> {
    let path = config_dir.join(PENDING_FRIEND_REQUESTS_FILENAME);
    let Some(text) = read_bounded_ipc_file(&path, MAX_CLOUD_SECRET_IPC_BYTES) else {
        return Vec::new();
    };
    velox_core::cloud_signaling::deserialize_pending_friend_requests(&text).unwrap_or_default()
}

/// Atomically persists incoming Global Cloud Signaling friend requests (`pending_friend_requests.json`)
/// with a protected `SYSTEM + Administrators` DACL (zero TOCTOU).
pub fn save_pending_cloud_friend_requests(
    config_dir: &Path,
    items: &[velox_core::cloud_signaling::PendingCloudFriendRequest],
) -> Result<(), String> {
    let json = velox_core::cloud_signaling::serialize_pending_friend_requests(items);
    write_admin_only_secret_file_atomic(config_dir, PENDING_FRIEND_REQUESTS_FILENAME, &json)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SentCloudFriendRequestRecord {
    request_id: String,
    target_velox_id: String,
    ts: u64,
}

fn serialize_sent_friend_requests_json(items: &[SentCloudFriendRequestRecord]) -> String {
    let mut out = String::with_capacity(items.len() * 96 + 2);
    out.push('[');
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('{');
        push_json_key(&mut out, "request_id", true);
        push_json_str(&mut out, &item.request_id);
        push_json_key(&mut out, "target_velox_id", false);
        push_json_str(&mut out, &item.target_velox_id);
        push_json_key(&mut out, "ts", false);
        out.push_str(&item.ts.to_string());
        out.push('}');
    }
    out.push(']');
    out
}

fn parse_sent_friend_requests_json(text: &str) -> Vec<SentCloudFriendRequestRecord> {
    let mut parser = JsonParser::new(text);
    parser.skip_ws();
    if parser.expect_byte(b'[').is_none() {
        return Vec::new();
    }
    parser.skip_ws();
    if parser.peek_byte() == Some(b']') {
        return Vec::new();
    }
    let mut out = Vec::new();
    loop {
        parser.skip_ws();
        if parser.expect_byte(b'{').is_none() {
            return Vec::new();
        }
        let mut request_id = String::new();
        let mut target_velox_id = String::new();
        let mut ts = 0u64;
        parser.skip_ws();
        if parser.peek_byte() != Some(b'}') {
            loop {
                parser.skip_ws();
                let Some(key) = parser.parse_string() else {
                    return Vec::new();
                };
                parser.skip_ws();
                if parser.expect_byte(b':').is_none() {
                    return Vec::new();
                }
                parser.skip_ws();
                match key.as_str() {
                    "request_id" => {
                        let Some(v) = parser.parse_string() else {
                            return Vec::new();
                        };
                        request_id = v.trim().to_owned();
                    }
                    "target_velox_id" => {
                        let Some(v) = parser.parse_string() else {
                            return Vec::new();
                        };
                        target_velox_id = v.trim().to_ascii_uppercase();
                    }
                    "ts" => {
                        let Some(v) = parser.parse_u64() else {
                            return Vec::new();
                        };
                        ts = v;
                    }
                    _ => {
                        if parser.skip_value(0).is_none() {
                            return Vec::new();
                        }
                    }
                }
                parser.skip_ws();
                match parser.peek_byte() {
                    Some(b',') => parser.pos += 1,
                    Some(b'}') => {
                        parser.pos += 1;
                        break;
                    }
                    _ => return Vec::new(),
                }
            }
        } else {
            parser.pos += 1;
        }
        if is_valid_request_id(&request_id) && !target_velox_id.is_empty() && ts > 0 {
            out.push(SentCloudFriendRequestRecord {
                request_id,
                target_velox_id,
                ts,
            });
        }
        parser.skip_ws();
        match parser.peek_byte() {
            Some(b',') => parser.pos += 1,
            Some(b']') => {
                parser.pos += 1;
                break;
            }
            _ => return Vec::new(),
        }
    }
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Vec::new();
    }
    out
}

/// Records an outgoing Global Cloud Signaling friend request in `sent_friend_requests.json`
/// (TTL 48h, capped at 64 entries, atomic `SYSTEM + Administrators` DACL) so only solicited
/// responses from the matching `target_velox_id` are ever accepted.
pub fn record_sent_cloud_friend_request(
    config_dir: &Path,
    request_id: &str,
    target_velox_id: &str,
) -> Result<(), String> {
    let rid = request_id.trim();
    let target_vid = target_velox_id.trim().to_ascii_uppercase();
    if !is_valid_request_id(rid) {
        return Err("invalid sent cloud friend request_id".to_owned());
    }
    if target_vid.is_empty() || target_vid.len() > 32 || target_vid.chars().any(char::is_control) {
        return Err("invalid sent cloud friend target_velox_id".to_owned());
    }

    with_friends_store_lock(|| {
        let now = current_unix_secs();
        let path = config_dir.join(SENT_FRIEND_REQUESTS_FILENAME);
        let mut entries = read_bounded_ipc_file(&path, MAX_CLOUD_SECRET_IPC_BYTES)
            .map(|text| parse_sent_friend_requests_json(&text))
            .unwrap_or_default();
        entries.retain(|e| {
            now.saturating_sub(e.ts) <= SENT_FRIEND_REQUEST_TTL_SECS && e.request_id != rid
        });
        entries.insert(
            0,
            SentCloudFriendRequestRecord {
                request_id: rid.to_owned(),
                target_velox_id: target_vid,
                ts: now,
            },
        );
        entries.truncate(SENT_FRIEND_REQUEST_CAP);
        let json = serialize_sent_friend_requests_json(&entries);
        write_admin_only_secret_file_atomic(config_dir, SENT_FRIEND_REQUESTS_FILENAME, &json)
    })
}

/// Atomically verifies and consumes a previously recorded outgoing cloud friend request.
/// Returns `true` ONLY when an unexpired entry exists whose `request_id` AND
/// `target_velox_id.eq_ignore_ascii_case(host_velox_id)` both match (removing that entry so it
/// can never be replayed). Mismatched `host_velox_id` entries are NOT removed.
pub fn consume_sent_cloud_friend_request(
    config_dir: &Path,
    request_id: &str,
    host_velox_id: &str,
) -> bool {
    let rid = request_id.trim();
    let host_vid = host_velox_id.trim();
    if !is_valid_request_id(rid) || host_vid.is_empty() {
        return false;
    }

    with_friends_store_lock(|| {
        let now = current_unix_secs();
        let path = config_dir.join(SENT_FRIEND_REQUESTS_FILENAME);
        let Some(text) = read_bounded_ipc_file(&path, MAX_CLOUD_SECRET_IPC_BYTES) else {
            return false;
        };
        let mut entries = parse_sent_friend_requests_json(&text);
        let before_len = entries.len();
        entries.retain(|e| now.saturating_sub(e.ts) <= SENT_FRIEND_REQUEST_TTL_SECS);
        let pruned = entries.len() != before_len;

        let matched_pos = entries.iter().position(|e| {
            e.request_id == rid && e.target_velox_id.eq_ignore_ascii_case(host_vid)
        });
        if let Some(pos) = matched_pos {
            entries.remove(pos);
            let json = serialize_sent_friend_requests_json(&entries);
            let _ = write_admin_only_secret_file_atomic(
                config_dir,
                SENT_FRIEND_REQUESTS_FILENAME,
                &json,
            );
            true
        } else {
            if pruned {
                let json = serialize_sent_friend_requests_json(&entries);
                let _ = write_admin_only_secret_file_atomic(
                    config_dir,
                    SENT_FRIEND_REQUESTS_FILENAME,
                    &json,
                );
            }
            false
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HandledCloudFriendRequestRecord {
    request_id: String,
    ts: u64,
}

fn serialize_handled_friend_requests_json(items: &[HandledCloudFriendRequestRecord]) -> String {
    let mut out = String::with_capacity(items.len() * 64 + 2);
    out.push('[');
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('{');
        push_json_key(&mut out, "request_id", true);
        push_json_str(&mut out, &item.request_id);
        push_json_key(&mut out, "ts", false);
        out.push_str(&item.ts.to_string());
        out.push('}');
    }
    out.push(']');
    out
}

fn parse_handled_friend_requests_json(text: &str) -> Vec<HandledCloudFriendRequestRecord> {
    let mut parser = JsonParser::new(text);
    parser.skip_ws();
    if parser.expect_byte(b'[').is_none() {
        return Vec::new();
    }
    parser.skip_ws();
    if parser.peek_byte() == Some(b']') {
        return Vec::new();
    }
    let mut out = Vec::new();
    loop {
        parser.skip_ws();
        if parser.expect_byte(b'{').is_none() {
            return Vec::new();
        }
        let mut request_id = String::new();
        let mut ts = 0u64;
        parser.skip_ws();
        if parser.peek_byte() != Some(b'}') {
            loop {
                parser.skip_ws();
                let Some(key) = parser.parse_string() else {
                    return Vec::new();
                };
                parser.skip_ws();
                if parser.expect_byte(b':').is_none() {
                    return Vec::new();
                }
                parser.skip_ws();
                match key.as_str() {
                    "request_id" => {
                        let Some(v) = parser.parse_string() else {
                            return Vec::new();
                        };
                        request_id = v.trim().to_owned();
                    }
                    "ts" => {
                        let Some(v) = parser.parse_u64() else {
                            return Vec::new();
                        };
                        ts = v;
                    }
                    _ => {
                        if parser.skip_value(0).is_none() {
                            return Vec::new();
                        }
                    }
                }
                parser.skip_ws();
                match parser.peek_byte() {
                    Some(b',') => parser.pos += 1,
                    Some(b'}') => {
                        parser.pos += 1;
                        break;
                    }
                    _ => return Vec::new(),
                }
            }
        } else {
            parser.pos += 1;
        }
        if is_valid_request_id(&request_id) && ts > 0 {
            out.push(HandledCloudFriendRequestRecord { request_id, ts });
        }
        parser.skip_ws();
        match parser.peek_byte() {
            Some(b',') => parser.pos += 1,
            Some(b']') => {
                parser.pos += 1;
                break;
            }
            _ => return Vec::new(),
        }
    }
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Vec::new();
    }
    out
}

/// Records an incoming Global Cloud Signaling friend request as handled (accepted or denied)
/// in `handled_friend_requests.json` (TTL 24h, cap 64, atomic `SYSTEM + Administrators` DACL)
/// to prevent resurrection from in-flight inbox polls.
pub fn record_handled_cloud_friend_request(
    config_dir: &Path,
    request_id: &str,
) -> Result<(), String> {
    let rid = request_id.trim();
    if !is_valid_request_id(rid) {
        return Err("invalid handled cloud friend request_id".to_owned());
    }

    with_friends_store_lock(|| {
        let now = current_unix_secs();
        let path = config_dir.join(HANDLED_FRIEND_REQUESTS_FILENAME);
        let mut entries = read_bounded_ipc_file(&path, MAX_CLOUD_SECRET_IPC_BYTES)
            .map(|text| parse_handled_friend_requests_json(&text))
            .unwrap_or_default();
        entries.retain(|e| {
            now.saturating_sub(e.ts) <= HANDLED_FRIEND_REQUEST_TTL_SECS && e.request_id != rid
        });
        entries.insert(
            0,
            HandledCloudFriendRequestRecord {
                request_id: rid.to_owned(),
                ts: now,
            },
        );
        entries.truncate(HANDLED_FRIEND_REQUEST_CAP);
        let json = serialize_handled_friend_requests_json(&entries);
        write_admin_only_secret_file_atomic(config_dir, HANDLED_FRIEND_REQUESTS_FILENAME, &json)
    })
}

/// Returns `true` when `request_id` was already accepted or denied within the last 24 hours.
pub fn is_cloud_friend_request_handled(config_dir: &Path, request_id: &str) -> bool {
    let rid = request_id.trim();
    if !is_valid_request_id(rid) {
        return false;
    }

    with_friends_store_lock(|| {
        let now = current_unix_secs();
        let path = config_dir.join(HANDLED_FRIEND_REQUESTS_FILENAME);
        let Some(text) = read_bounded_ipc_file(&path, MAX_CLOUD_SECRET_IPC_BYTES) else {
            return false;
        };
        parse_handled_friend_requests_json(&text)
            .into_iter()
            .any(|e| now.saturating_sub(e.ts) <= HANDLED_FRIEND_REQUEST_TTL_SECS && e.request_id == rid)
    })
}

/// Atomically writes a transient Global Cloud friend response toast (`cloud_friend_toast.json`)
/// with a protected `SYSTEM + Administrators` DACL so the Dashboard can surface it in Home.
pub fn write_cloud_friend_toast(
    config_dir: &Path,
    message: &str,
    is_err: bool,
) -> Result<(), String> {
    let clean_msg = sanitize_ipc_field(message, 256);
    if clean_msg.is_empty() {
        return Err("empty cloud friend toast message".to_owned());
    }
    let mut out = String::with_capacity(clean_msg.len() + 64);
    out.push('{');
    push_json_key(&mut out, "message", true);
    push_json_str(&mut out, &clean_msg);
    push_json_key(&mut out, "is_err", false);
    out.push_str(if is_err { "true" } else { "false" });
    push_json_key(&mut out, "ts", false);
    out.push_str(&current_unix_secs().to_string());
    out.push('}');
    write_admin_only_file_atomic_bounded(
        config_dir,
        FRIEND_RESPONSE_TOAST_FILENAME,
        &out,
        MAX_CLOUD_TOAST_BYTES,
    )
}

/// Reads and atomically consumes `cloud_friend_toast.json` (if present), returning `(message, is_err)`.
/// Atomically renames the toast to a unique `.reading` sibling before reading and deleting it so
/// a concurrently written newer toast is never lost.
pub fn take_cloud_friend_toast(config_dir: &Path) -> Option<(String, bool)> {
    let path = config_dir.join(FRIEND_RESPONSE_TOAST_FILENAME);
    if is_symlink_or_reparse_path(&path) {
        return None;
    }
    let seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let reading_path = config_dir.join(format!(
        "{FRIEND_RESPONSE_TOAST_FILENAME}.reading.{}.{seq}",
        std::process::id()
    ));
    if std::fs::rename(&path, &reading_path).is_err() {
        return None;
    }

    let text = read_bounded_ipc_file(&reading_path, MAX_CLOUD_TOAST_BYTES);

    // Always clean up the claimed `.reading` file without following symlinks/reparse points.
    if let Ok(meta) = std::fs::symlink_metadata(&reading_path) {
        #[cfg(windows)]
        let is_reparse = {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
        };
        #[cfg(not(windows))]
        let is_reparse = false;
        if !meta.file_type().is_symlink() && !is_reparse && meta.file_type().is_file() {
            let _ = std::fs::remove_file(&reading_path);
        }
    }

    let text = text?;

    let mut parser = JsonParser::new(&text);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut message = String::new();
    let mut is_err = false;
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "message" => message = sanitize_ipc_field(&parser.parse_string()?, 256),
            "is_err" => is_err = parser.parse_bool()?,
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    parser.skip_ws();
    if parser.pos != parser.bytes.len() || message.is_empty() {
        return None;
    }
    Some((message, is_err))
}

/// Creates or opens a `SYSTEM + Administrators`-only named Win32 kernel auto-reset event.
pub fn create_or_open_admin_event(name: &str) -> Option<AdminEventHandle> {
    #[cfg(windows)]
    {
        win::create_or_open_admin_event(name).map(|inner| AdminEventHandle { inner })
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        None
    }
}

/// Resets an `AdminEventHandle` to non-signaled state.
pub fn reset_admin_event(handle: &AdminEventHandle) -> bool {
    #[cfg(windows)]
    {
        win::reset_event_handle(&handle.inner)
    }
    #[cfg(not(windows))]
    {
        let _ = handle;
        false
    }
}

/// Signals a named `SYSTEM + Administrators`-only Win32 kernel event (creating it with protected
/// `D:P(A;;GA;;;SY)(A;;GA;;;BA)` SDDL if not yet present).
pub fn signal_admin_event(name: &str) -> bool {
    #[cfg(windows)]
    {
        win::signal_admin_event(name)
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        false
    }
}

/// Waits up to `timeout_ms` for an `AdminEventHandle` to become signaled.
pub fn wait_admin_event(handle: &AdminEventHandle, timeout_ms: u32) -> bool {
    #[cfg(windows)]
    {
        win::wait_event_handle(&handle.inner, timeout_ms)
    }
    #[cfg(not(windows))]
    {
        let _ = (handle, timeout_ms);
        false
    }
}

/// Creates an unnamed local manual-reset Win32 event for instant background thread shutdown.
pub fn create_local_manual_event() -> Option<AdminEventHandle> {
    #[cfg(windows)]
    {
        win::create_local_manual_event().map(|inner| AdminEventHandle { inner })
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Creates an unnamed local auto-reset Win32 event for zero-polling (`0%` CPU) thread wakeup.
pub fn create_local_auto_event() -> Option<AdminEventHandle> {
    #[cfg(windows)]
    {
        win::create_local_auto_event().map(|inner| AdminEventHandle { inner })
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Opens `Global\VeloxWebcamFrame` (or `Local\VeloxWebcamFrame` fallback) strictly read-only with
/// `SYNCHRONIZE` (`0x00100000`, zero `EVENT_MODIFY_STATE`). Returns `None` if not created yet.
pub fn try_open_webcam_frame_event_readonly() -> Option<AdminEventHandle> {
    #[cfg(windows)]
    {
        win::WinWebcamShmSubscriber::open_frame_event_readonly()
            .map(|inner| AdminEventHandle { inner })
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Opens a local directory in Windows Explorer strictly at **Medium Integrity** (de-elevated):
/// - When running as `NT AUTHORITY\SYSTEM`, launches `{sys_dir}\explorer.exe "{dir}"` under the
///   active interactive console user's primary Medium-integrity token + user environment block
///   (NEVER falling back to elevated `Command::new`).
/// - When running elevated as Administrator, launches `{sys_dir}\explorer.exe "{dir}"` via the
///   interactive shell (`GetShellWindow`) duplicated Medium-integrity token (`CreateProcessWithTokenW`),
///   failing closed if de-elevation fails.
/// - When running as a standard non-elevated user, spawns `Command::new(explorer_exe).arg(dir)`
///   directly (already Medium Integrity).
pub fn open_local_folder_medium_integrity(dir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::open_local_folder_medium_integrity(dir)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Err("open_local_folder_medium_integrity is only supported on Windows".to_owned())
    }
}

/// Prepares and validates the secure driver staging directory for verified installer downloads:
/// - When `is_running_as_system() || is_running_as_admin()`: `C:\ProgramData\Velox\driver-staging`
///   with `SYSTEM + Administrators` protected DACL (`D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)`) and
///   anti-reparse verification.
/// - Otherwise: `%LOCALAPPDATA%\Velox\driver-staging` with full path-chain anti-reparse verification.
pub fn prepare_driver_staging_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        win::prepare_driver_staging_dir()
    }
    #[cfg(not(windows))]
    {
        Err("prepare_driver_staging_dir is only supported on Windows".to_owned())
    }
}

/// Signals a specific `AdminEventHandle`.
pub fn signal_event_handle(handle: &AdminEventHandle) -> bool {
    #[cfg(windows)]
    {
        win::signal_event_handle(&handle.inner)
    }
    #[cfg(not(windows))]
    {
        let _ = handle;
        false
    }
}

/// Waits on two `AdminEventHandle`s (`a` = index 0, `b` = index 1) up to `timeout_ms`.
/// Returns `Some(0)` if `a` signaled, `Some(1)` if `b` signaled, `None` on timeout/error.
pub fn wait_two_events(
    a: &AdminEventHandle,
    b: &AdminEventHandle,
    timeout_ms: u32,
) -> Option<usize> {
    #[cfg(windows)]
    {
        win::wait_two_event_handles(&a.inner, &b.inner, timeout_ms)
    }
    #[cfg(not(windows))]
    {
        let _ = (a, b, timeout_ms);
        None
    }
}

/// Resets the same-process approval ACK flag (used only when Host and Dashboard share one process).
pub fn reset_in_process_approval_ack() {
    IN_PROCESS_APPROVAL_ACK.store(false, Ordering::Release);
}

/// Signals both the cross-process `EVENT_APPROVAL_ACK` kernel event and the same-process ACK flag.
pub fn signal_approval_ack() {
    IN_PROCESS_APPROVAL_ACK.store(true, Ordering::Release);
    let _ = signal_admin_event(EVENT_APPROVAL_ACK);
}

/// Consumes the same-process approval ACK flag if set.
pub fn take_in_process_approval_ack() -> bool {
    IN_PROCESS_APPROVAL_ACK.swap(false, Ordering::AcqRel)
}

fn signal_existing_admin_event(name: &str) -> bool {
    #[cfg(windows)]
    {
        win::signal_existing_admin_event(name)
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        false
    }
}

fn poll_existing_admin_event(name: &str) -> bool {
    #[cfg(windows)]
    {
        win::poll_existing_admin_event(name)
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        false
    }
}

fn serialize_now_playing_json(state: &velox_core::AetherMediaPlaybackState) -> String {
    let mut out = String::with_capacity(256);
    out.push('{');
    push_json_key(&mut out, "is_playing", true);
    out.push_str(if state.is_playing { "true" } else { "false" });
    push_json_key(&mut out, "title", false);
    push_json_str(&mut out, &state.title);
    push_json_key(&mut out, "artist", false);
    push_json_str(&mut out, &state.artist);
    push_json_key(&mut out, "position_ms", false);
    out.push_str(&state.position_ms.to_string());
    push_json_key(&mut out, "duration_ms", false);
    out.push_str(&state.duration_ms.to_string());
    out.push('}');
    out
}

fn parse_now_playing_json(input: &str) -> Option<velox_core::AetherMediaPlaybackState> {
    let mut parser = JsonParser::new(input);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut is_playing = false;
    let mut title = String::new();
    let mut artist = String::new();
    let mut position_ms = 0u64;
    let mut duration_ms = 0u64;
    let mut has_is_playing = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();

        match key.as_str() {
            "is_playing" => {
                is_playing = parser.parse_bool()?;
                has_is_playing = true;
            }
            "title" => title = parser.parse_string()?,
            "artist" => artist = parser.parse_string()?,
            "position_ms" => position_ms = parser.parse_u64()?,
            "duration_ms" => duration_ms = parser.parse_u64()?,
            _ => parser.skip_value(0)?,
        }

        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len() || !has_is_playing {
        return None;
    }

    let state = velox_core::AetherMediaPlaybackState {
        is_playing,
        title,
        artist,
        position_ms,
        duration_ms,
    };
    state.validate().ok()?;
    Some(state)
}

/// Atomically writes `now_playing.json` (`SYSTEM + Administrators` DACL) or removes it when `None`.
pub fn write_now_playing_ipc(
    dir: &Path,
    state: Option<&velox_core::AetherMediaPlaybackState>,
) -> Result<(), String> {
    let Some(st) = state else {
        remove_ipc_file_safe(&dir.join(NOW_PLAYING_FILENAME));
        return Ok(());
    };
    st.validate()
        .map_err(|e| format!("invalid now_playing state: {e}"))?;
    let json = serialize_now_playing_json(st);
    write_admin_only_file_atomic_bounded(
        dir,
        NOW_PLAYING_FILENAME,
        &json,
        MAX_NOW_PLAYING_IPC_BYTES,
    )
}

/// Reads and validates `now_playing.json`, rejecting files older than 10s (by mtime),
/// oversized (`> 4 KiB`), symlink/reparse, or malformed.
pub fn read_now_playing_ipc(dir: &Path) -> Option<velox_core::AetherMediaPlaybackState> {
    let path = dir.join(NOW_PLAYING_FILENAME);
    let (text, mtime) = read_bounded_ipc_file_with_mtime(&path, MAX_NOW_PLAYING_IPC_BYTES)?;
    let max_age = Duration::from_secs(NOW_PLAYING_MAX_AGE_SECS);
    match SystemTime::now().duration_since(mtime) {
        Ok(age) if age > max_age => return None,
        Ok(_) => {}
        Err(future) if future.duration() > max_age => return None,
        Err(_) => {}
    }
    parse_now_playing_json(&text)
}

fn serialize_clipboard_history_ipc_json(items: &[IpcClipboardHistoryItem]) -> String {
    use velox_core::clipboard_history::{
        sanitize_clipboard_source_device, MAX_CLIPBOARD_HISTORY, MAX_CLIPBOARD_HISTORY_TEXT_BYTES,
    };

    let mut out = String::with_capacity(512);
    out.push('[');
    let mut written = 0usize;
    for item in items.iter().take(MAX_CLIPBOARD_HISTORY) {
        if item.text.is_empty()
            || item.text.trim().is_empty()
            || item.text.len() > MAX_CLIPBOARD_HISTORY_TEXT_BYTES
            || item.text.contains('\0')
        {
            continue;
        }
        let clean_source = item
            .source_device
            .as_deref()
            .map(sanitize_clipboard_source_device)
            .filter(|s| !s.is_empty());

        let mut entry = String::with_capacity(item.text.len().min(4096) + 96);
        entry.push('{');
        push_json_key(&mut entry, "text", true);
        push_json_str(&mut entry, &item.text);
        push_json_key(&mut entry, "from_remote", false);
        entry.push_str(if item.from_remote { "true" } else { "false" });
        push_json_key(&mut entry, "source_device", false);
        push_json_opt_str(&mut entry, clean_source.as_deref());
        push_json_key(&mut entry, "timestamp_unix", false);
        entry.push_str(&item.timestamp_unix.to_string());
        entry.push('}');

        let comma_len = usize::from(written > 0);
        if out.len() + comma_len + entry.len() + 1 > MAX_CLIPBOARD_HISTORY_IPC_BYTES {
            break;
        }
        if written > 0 {
            out.push(',');
        }
        out.push_str(&entry);
        written += 1;
    }
    out.push(']');
    out
}

fn parse_clipboard_history_ipc_json(input: &str) -> Option<Vec<IpcClipboardHistoryItem>> {
    use velox_core::clipboard_history::{
        sanitize_clipboard_source_device, MAX_CLIPBOARD_HISTORY, MAX_CLIPBOARD_HISTORY_TEXT_BYTES,
    };

    let mut parser = JsonParser::new(input);
    parser.skip_ws();
    parser.expect_byte(b'[')?;
    parser.skip_ws();
    let mut out = Vec::new();
    if parser.peek_byte() == Some(b']') {
        parser.pos += 1;
        parser.skip_ws();
        return (parser.pos == parser.bytes.len()).then_some(out);
    }

    loop {
        parser.skip_ws();
        parser.expect_byte(b'{')?;
        parser.skip_ws();
        if parser.peek_byte() == Some(b'}') {
            return None;
        }

        let mut text = String::new();
        let mut from_remote = false;
        let mut source_device: Option<String> = None;
        let mut timestamp_unix = 0u64;
        let mut has_text = false;

        loop {
            parser.skip_ws();
            let key = parser.parse_string()?;
            parser.skip_ws();
            parser.expect_byte(b':')?;
            parser.skip_ws();

            match key.as_str() {
                "text" => {
                    text = parser.parse_string()?;
                    has_text = true;
                }
                "from_remote" => from_remote = parser.parse_bool()?,
                "source_device" => {
                    source_device = parser
                        .parse_opt_string()?
                        .map(|s| sanitize_clipboard_source_device(&s))
                        .filter(|s| !s.is_empty());
                }
                "timestamp_unix" => timestamp_unix = parser.parse_u64()?,
                _ => parser.skip_value(0)?,
            }

            parser.skip_ws();
            match parser.peek_byte()? {
                b',' => parser.pos += 1,
                b'}' => {
                    parser.pos += 1;
                    break;
                }
                _ => return None,
            }
        }

        if has_text
            && !text.is_empty()
            && !text.trim().is_empty()
            && text.len() <= MAX_CLIPBOARD_HISTORY_TEXT_BYTES
            && !text.contains('\0')
            && out.len() < MAX_CLIPBOARD_HISTORY
        {
            out.push(IpcClipboardHistoryItem {
                text,
                from_remote,
                source_device,
                timestamp_unix,
            });
        }

        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b']' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(out)
}

/// Atomically writes `clipboard_history.json` (capped at 20 items, `SYSTEM + Administrators` DACL).
pub fn write_clipboard_history_ipc(
    dir: &Path,
    items: &[IpcClipboardHistoryItem],
) -> Result<(), String> {
    let json = serialize_clipboard_history_ipc_json(items);
    write_admin_only_file_atomic_bounded(
        dir,
        CLIPBOARD_HISTORY_IPC_FILENAME,
        &json,
        MAX_CLIPBOARD_HISTORY_IPC_BYTES,
    )
}

/// Reads and validates `clipboard_history.json` (bounded, anti-reparse, capped at 20 items).
pub fn read_clipboard_history_ipc(dir: &Path) -> Vec<IpcClipboardHistoryItem> {
    let path = dir.join(CLIPBOARD_HISTORY_IPC_FILENAME);
    let Some(text) = read_bounded_ipc_file(&path, MAX_CLIPBOARD_HISTORY_IPC_BYTES) else {
        return Vec::new();
    };
    parse_clipboard_history_ipc_json(&text).unwrap_or_default()
}

/// Safely removes `clipboard_history.json` without following symlinks or reparse points.
pub fn clear_clipboard_history_ipc(dir: &Path) {
    remove_ipc_file_safe(&dir.join(CLIPBOARD_HISTORY_IPC_FILENAME));
}

/// Atomically writes `clipboard_push.json` (`SYSTEM + Administrators` DACL) and signals
/// `CLIPBOARD_PUSH_EVENT` if present.
pub fn write_clipboard_push_request(
    dir: &Path,
    text: &str,
    source_device: &str,
) -> Result<(), String> {
    use velox_core::clipboard_history::{
        sanitize_clipboard_source_device, MAX_CLIPBOARD_HISTORY_TEXT_BYTES,
    };

    if text.is_empty()
        || text.trim().is_empty()
        || text.len() > MAX_CLIPBOARD_HISTORY_TEXT_BYTES
        || text.contains('\0')
    {
        return Err("invalid clipboard push text".to_owned());
    }
    let clean_source = sanitize_clipboard_source_device(source_device);
    let mut out = String::with_capacity(text.len().min(4096) + 96);
    out.push('{');
    push_json_key(&mut out, "text", true);
    push_json_str(&mut out, text);
    push_json_key(&mut out, "source_device", false);
    push_json_str(&mut out, &clean_source);
    push_json_key(&mut out, "ts", false);
    out.push_str(&current_unix_secs().to_string());
    out.push('}');

    write_admin_only_file_atomic_bounded(
        dir,
        CLIPBOARD_PUSH_IPC_FILENAME,
        &out,
        MAX_CLIPBOARD_PUSH_IPC_BYTES,
    )?;
    IN_PROCESS_CLIPBOARD_PUSH_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(CLIPBOARD_PUSH_EVENT);
    Ok(())
}

/// Reads and atomically consumes `clipboard_push.json`, returning `(text, source_device)`.
pub fn take_clipboard_push_request(dir: &Path) -> Option<(String, String)> {
    use velox_core::clipboard_history::{
        sanitize_clipboard_source_device, MAX_CLIPBOARD_HISTORY_TEXT_BYTES,
    };

    let raw = claim_and_read_bounded_ipc_file(
        dir,
        CLIPBOARD_PUSH_IPC_FILENAME,
        MAX_CLIPBOARD_PUSH_IPC_BYTES,
    )?;
    let mut parser = JsonParser::new(&raw);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut text = String::new();
    let mut source_device = String::new();
    let mut has_text = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "text" => {
                text = parser.parse_string()?;
                has_text = true;
            }
            "source_device" => {
                source_device = sanitize_clipboard_source_device(&parser.parse_string()?);
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len()
        || !has_text
        || text.is_empty()
        || text.trim().is_empty()
        || text.len() > MAX_CLIPBOARD_HISTORY_TEXT_BYTES
        || text.contains('\0')
    {
        return None;
    }
    Some((text, source_device))
}

pub(crate) fn poll_clipboard_push_event() -> bool {
    let local = IN_PROCESS_CLIPBOARD_PUSH_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(CLIPBOARD_PUSH_EVENT);
    local || kernel
}

fn is_valid_host_file_push_path(p: &str) -> bool {
    !p.trim().is_empty()
        && p.len() <= MAX_HOST_FILE_PUSH_PATH_BYTES
        && !p.chars().any(is_unsafe_ipc_char)
}

/// Validates (`1..=64` paths), atomically writes `host_file_push.json` (`SYSTEM + Administrators`),
/// and signals `HOST_FILE_PUSH_EVENT` if present.
pub fn write_host_file_push_request(dir: &Path, req: &HostFilePushRequest) -> Result<(), String> {
    if req.paths.is_empty() || req.paths.len() > MAX_HOST_FILE_PUSH_PATHS {
        return Err(format!(
            "host file push requires 1..={MAX_HOST_FILE_PUSH_PATHS} paths"
        ));
    }
    for p in &req.paths {
        if !is_valid_host_file_push_path(p) {
            return Err("invalid or unsafe path in host file push request".to_owned());
        }
    }

    let clean_target = sanitize_ipc_field(&req.target_client_name, 80);
    let mut out = String::with_capacity(256);
    out.push('{');
    push_json_key(&mut out, "target_client_name", true);
    push_json_str(&mut out, &clean_target);
    push_json_key(&mut out, "paths", false);
    out.push('[');
    for (idx, p) in req.paths.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_json_str(&mut out, p.trim());
    }
    out.push(']');
    push_json_key(&mut out, "ts", false);
    out.push_str(&current_unix_secs().to_string());
    out.push('}');

    write_admin_only_file_atomic_bounded(
        dir,
        HOST_FILE_PUSH_IPC_FILENAME,
        &out,
        MAX_HOST_FILE_PUSH_IPC_BYTES,
    )?;
    IN_PROCESS_HOST_FILE_PUSH_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(HOST_FILE_PUSH_EVENT);
    Ok(())
}

/// Reads and atomically consumes `host_file_push.json`.
pub fn take_host_file_push_request(dir: &Path) -> Option<HostFilePushRequest> {
    let raw = claim_and_read_bounded_ipc_file(
        dir,
        HOST_FILE_PUSH_IPC_FILENAME,
        MAX_HOST_FILE_PUSH_IPC_BYTES,
    )?;
    let mut parser = JsonParser::new(&raw);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut target_client_name = String::new();
    let mut paths: Vec<String> = Vec::new();
    let mut has_paths = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "target_client_name" => {
                target_client_name = sanitize_ipc_field(&parser.parse_string()?, 80);
            }
            "paths" => {
                paths = parser.parse_string_array_strict(MAX_HOST_FILE_PUSH_PATHS)?;
                has_paths = true;
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len()
        || !has_paths
        || paths.is_empty()
        || paths.len() > MAX_HOST_FILE_PUSH_PATHS
        || !paths.iter().all(|p| is_valid_host_file_push_path(p))
    {
        return None;
    }

    Some(HostFilePushRequest {
        target_client_name,
        paths,
    })
}

pub(crate) fn poll_host_file_push_event() -> bool {
    let local = IN_PROCESS_HOST_FILE_PUSH_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(HOST_FILE_PUSH_EVENT);
    local || kernel
}

/// Atomically writes `host_file_push_status.json` (`SYSTEM + Administrators` DACL).
pub fn write_host_file_push_status(dir: &Path, status: &HostFilePushStatus) -> Result<(), String> {
    let clean_target = sanitize_ipc_field(&status.target_client_name, 80);
    let clean_root = sanitize_ipc_field(&status.root_name, 128);
    let clean_error = status
        .error
        .as_deref()
        .map(|e| sanitize_ipc_field(e, 256))
        .filter(|e| !e.is_empty());

    let mut out = String::with_capacity(384);
    out.push('{');
    push_json_key(&mut out, "active", true);
    out.push_str(if status.active { "true" } else { "false" });
    push_json_key(&mut out, "target_client_name", false);
    push_json_str(&mut out, &clean_target);
    push_json_key(&mut out, "root_name", false);
    push_json_str(&mut out, &clean_root);
    push_json_key(&mut out, "bytes_sent", false);
    out.push_str(&status.bytes_sent.to_string());
    push_json_key(&mut out, "total_bytes", false);
    out.push_str(&status.total_bytes.to_string());
    push_json_key(&mut out, "files_done", false);
    out.push_str(&status.files_done.to_string());
    push_json_key(&mut out, "total_files", false);
    out.push_str(&status.total_files.to_string());
    push_json_key(&mut out, "finished", false);
    out.push_str(if status.finished { "true" } else { "false" });
    push_json_key(&mut out, "error", false);
    push_json_opt_str(&mut out, clean_error.as_deref());
    out.push('}');

    write_admin_only_file_atomic_bounded(
        dir,
        HOST_FILE_PUSH_STATUS_FILENAME,
        &out,
        MAX_HOST_FILE_PUSH_STATUS_BYTES,
    )
}

/// Reads and validates `host_file_push_status.json` (bounded, anti-reparse).
pub fn read_host_file_push_status(dir: &Path) -> Option<HostFilePushStatus> {
    let path = dir.join(HOST_FILE_PUSH_STATUS_FILENAME);
    let raw = read_bounded_ipc_file(&path, MAX_HOST_FILE_PUSH_STATUS_BYTES)?;

    let mut parser = JsonParser::new(&raw);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut status = HostFilePushStatus::default();
    let mut has_active = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "active" => {
                status.active = parser.parse_bool()?;
                has_active = true;
            }
            "target_client_name" => {
                status.target_client_name = sanitize_ipc_field(&parser.parse_string()?, 80);
            }
            "root_name" => {
                status.root_name = sanitize_ipc_field(&parser.parse_string()?, 128);
            }
            "bytes_sent" => status.bytes_sent = parser.parse_u64()?,
            "total_bytes" => status.total_bytes = parser.parse_u64()?,
            "files_done" => status.files_done = u32::try_from(parser.parse_u64()?).ok()?,
            "total_files" => status.total_files = u32::try_from(parser.parse_u64()?).ok()?,
            "finished" => status.finished = parser.parse_bool()?,
            "error" => {
                status.error = parser
                    .parse_opt_string()?
                    .map(|e| sanitize_ipc_field(&e, 256))
                    .filter(|e| !e.is_empty());
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len() || !has_active {
        return None;
    }
    Some(status)
}

/// Safely removes `host_file_push_status.json` without following symlinks or reparse points.
pub fn clear_host_file_push_status(dir: &Path) {
    remove_ipc_file_safe(&dir.join(HOST_FILE_PUSH_STATUS_FILENAME));
}

/// Safely removes all transient session runtime IPC files (`clipboard_history.json`,
/// `clipboard_push.json`, `host_file_push.json`, `host_file_push_status.json`, `now_playing.json`,
/// `notifications_inbox.json`, `notification_action.json`, `rezume_inbox.json`, `rezume_push.json`,
/// `drop_inbox.json`, `drop_push.json`)
/// without following symlinks or NTFS reparse points.
/// Persistent user Drop history (`drop_history.json`) is intentionally kept separate and untouched.
pub fn clear_pending_session_ipc_files(dir: &Path) {
    for name in [
        CLIPBOARD_HISTORY_IPC_FILENAME,
        CLIPBOARD_PUSH_IPC_FILENAME,
        HOST_FILE_PUSH_IPC_FILENAME,
        HOST_FILE_PUSH_STATUS_FILENAME,
        NOW_PLAYING_FILENAME,
        NOTIFICATIONS_INBOX_FILENAME,
        NOTIFICATION_ACTION_FILENAME,
        REZUME_INBOX_FILENAME,
        REZUME_PUSH_FILENAME,
        DROP_INBOX_FILENAME,
        DROP_PUSH_FILENAME,
        PHONE_STATE_FILENAME,
        PHONE_ACTION_FILENAME,
        PHONE_DATA_STATE_FILENAME,
        PHONE_DATA_REQ_FILENAME,
        KICK_CLIENT_REQ_FILENAME,
        OTP_TOAST_FILENAME,
        COMPANION_V3_STATE_FILENAME,
    ] {
        remove_ipc_file_safe(&dir.join(name));
    }
    // Drain `companion_v3_cmd.json` IN-PLACE (`{"commands":[]}`) rather than unlinking it so its
    // pre-created `(A;;GRGW;;;IU)` file DACL in `C:\ProgramData\Velox` persists across disconnects!
    if dir.join(COMPANION_V3_CMD_FILENAME).exists() {
        let _ = take_companion_v3_commands(dir);
    }
    clean_phone_thumbs_dir_safe(dir);
}

pub(crate) fn clear_notifications_and_rezume_ipc(dir: &Path) {
    for name in [
        NOTIFICATIONS_INBOX_FILENAME,
        NOTIFICATION_ACTION_FILENAME,
        REZUME_INBOX_FILENAME,
        REZUME_PUSH_FILENAME,
    ] {
        remove_ipc_file_safe(&dir.join(name));
    }
}

fn is_unsafe_ipc_char_allow_multiline(ch: char) -> bool {
    if matches!(ch, '\n' | '\r' | '\t') {
        return false;
    }
    is_unsafe_ipc_char(ch)
}

fn is_valid_aether_ipc_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= velox_core::protocol::MAX_AETHER_ID_BYTES
        && !id
            .chars()
            .any(|ch| is_unsafe_ipc_char(ch) || ch.is_whitespace())
}

fn sanitize_ipc_utf8_bytes(raw: &str, max_bytes: usize, allow_multiline: bool) -> String {
    let trimmed = if allow_multiline { raw } else { raw.trim() };
    let mut out = String::with_capacity(trimmed.len().min(max_bytes));
    for ch in trimmed.chars() {
        let bad = if allow_multiline {
            is_unsafe_ipc_char_allow_multiline(ch)
        } else {
            is_unsafe_ipc_char(ch)
        };
        if bad {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn sanitize_ipc_package_name(raw: &str) -> String {
    let max_bytes = velox_core::protocol::MAX_AETHER_PACKAGE_NAME_BYTES;
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.chars() {
        if is_unsafe_ipc_char(ch) || ch.is_whitespace() {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn rezume_kind_to_str(kind: velox_core::AetherRezumeKind) -> &'static str {
    match kind {
        velox_core::AetherRezumeKind::Url => "url",
        velox_core::AetherRezumeKind::MediaTimestamp => "media_timestamp",
        velox_core::AetherRezumeKind::TextNote => "text_note",
        velox_core::AetherRezumeKind::FilePath => "file_path",
    }
}

fn parse_rezume_kind_str(s: &str) -> Option<velox_core::AetherRezumeKind> {
    match s {
        "url" => Some(velox_core::AetherRezumeKind::Url),
        "media_timestamp" => Some(velox_core::AetherRezumeKind::MediaTimestamp),
        "text_note" => Some(velox_core::AetherRezumeKind::TextNote),
        "file_path" => Some(velox_core::AetherRezumeKind::FilePath),
        _ => None,
    }
}

fn validate_ipc_rezume_item(item: &IpcRezumeItem) -> Result<(), String> {
    let wire = velox_core::AetherRezumeHandoff {
        schema_version: velox_core::AETHER_CONTROL_SCHEMA_VERSION,
        handoff_id: item.handoff_id.clone(),
        kind: item.kind,
        title: item.title.clone(),
        payload: item.payload.clone(),
        position_secs: item.position_secs,
        source_device: item.source_device.clone(),
    };
    wire.validate()
        .map_err(|e| format!("invalid rezume IPC item: {e}"))
}

fn serialize_rezume_item_json(item: &IpcRezumeItem) -> String {
    let mut entry = String::with_capacity(item.payload.len().min(512) + 160);
    entry.push('{');
    push_json_key(&mut entry, "handoff_id", true);
    push_json_str(&mut entry, &item.handoff_id);
    push_json_key(&mut entry, "kind", false);
    push_json_str(&mut entry, rezume_kind_to_str(item.kind));
    push_json_key(&mut entry, "title", false);
    push_json_str(&mut entry, &item.title);
    push_json_key(&mut entry, "payload", false);
    push_json_str(&mut entry, &item.payload);
    push_json_key(&mut entry, "position_secs", false);
    match item.position_secs {
        Some(secs) => entry.push_str(&secs.to_string()),
        None => entry.push_str("null"),
    }
    push_json_key(&mut entry, "source_device", false);
    push_json_str(&mut entry, &item.source_device);
    entry.push('}');
    entry
}

fn parse_rezume_item_object(parser: &mut JsonParser<'_>) -> Option<IpcRezumeItem> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut handoff_id = String::new();
    let mut kind: Option<velox_core::AetherRezumeKind> = None;
    let mut title = String::new();
    let mut payload = String::new();
    let mut position_secs: Option<u32> = None;
    let mut source_device = String::new();
    let mut has_id = false;
    let mut has_payload = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "handoff_id" => {
                handoff_id = parser.parse_string()?;
                has_id = true;
            }
            "kind" => {
                let raw_kind = parser.parse_string()?;
                kind = Some(parse_rezume_kind_str(&raw_kind)?);
            }
            "title" => {
                title = parser.parse_string()?;
            }
            "payload" => {
                payload = parser.parse_string()?;
                has_payload = true;
            }
            "position_secs" => {
                position_secs = match parser.parse_opt_u64()? {
                    Some(v) => Some(u32::try_from(v).ok()?),
                    None => None,
                };
            }
            "source_device" => {
                source_device = parser.parse_string()?;
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    if !has_id || !has_payload {
        return None;
    }
    let item = IpcRezumeItem {
        handoff_id,
        kind: kind?,
        title,
        payload,
        position_secs,
        source_device,
    };
    validate_ipc_rezume_item(&item).ok()?;
    Some(item)
}

/// Atomically writes `notifications_inbox.json` (capped at 25 items, `SYSTEM + Administrators` DACL).
pub fn write_notifications_inbox_ipc(
    dir: &Path,
    items: &[IpcBridgedNotification],
) -> Result<(), String> {
    use velox_core::protocol::{
        MAX_AETHER_APP_NAME_BYTES, MAX_AETHER_ID_BYTES, MAX_AETHER_NOTIFICATION_BODY_BYTES,
        MAX_AETHER_TITLE_BYTES,
    };

    let mut out = String::with_capacity(512);
    out.push('[');
    let mut written = 0usize;
    for item in items {
        if written >= MAX_BRIDGED_NOTIFICATIONS_IPC {
            break;
        }
        if !is_valid_aether_ipc_id(&item.notification_id) {
            continue;
        }
        let clean_app = sanitize_ipc_utf8_bytes(&item.app_name, MAX_AETHER_APP_NAME_BYTES, false);
        let clean_pkg = sanitize_ipc_package_name(&item.package_name);
        let clean_title = sanitize_ipc_utf8_bytes(&item.title, MAX_AETHER_TITLE_BYTES, false);
        let clean_body =
            sanitize_ipc_utf8_bytes(&item.body, MAX_AETHER_NOTIFICATION_BODY_BYTES, true);
        let clean_source = sanitize_ipc_utf8_bytes(&item.source_device, MAX_AETHER_ID_BYTES, false);

        let mut entry = String::with_capacity(clean_body.len().min(512) + 192);
        entry.push('{');
        push_json_key(&mut entry, "notification_id", true);
        push_json_str(&mut entry, &item.notification_id);
        push_json_key(&mut entry, "app_name", false);
        push_json_str(&mut entry, &clean_app);
        push_json_key(&mut entry, "package_name", false);
        push_json_str(&mut entry, &clean_pkg);
        push_json_key(&mut entry, "title", false);
        push_json_str(&mut entry, &clean_title);
        push_json_key(&mut entry, "body", false);
        push_json_str(&mut entry, &clean_body);
        push_json_key(&mut entry, "timestamp_ms", false);
        entry.push_str(&item.timestamp_ms.to_string());
        push_json_key(&mut entry, "source_device", false);
        push_json_str(&mut entry, &clean_source);
        entry.push('}');

        let comma_len = usize::from(written > 0);
        if out.len() + comma_len + entry.len() + 1 > MAX_NOTIFICATIONS_INBOX_IPC_BYTES {
            break;
        }
        if written > 0 {
            out.push(',');
        }
        out.push_str(&entry);
        written += 1;
    }
    out.push(']');

    write_admin_only_file_atomic_bounded(
        dir,
        NOTIFICATIONS_INBOX_FILENAME,
        &out,
        MAX_NOTIFICATIONS_INBOX_IPC_BYTES,
    )
}

/// Reads and validates `notifications_inbox.json` (bounded, anti-reparse, capped at 25 items).
pub fn read_notifications_inbox_ipc(dir: &Path) -> Vec<IpcBridgedNotification> {
    use velox_core::protocol::{
        MAX_AETHER_APP_NAME_BYTES, MAX_AETHER_ID_BYTES, MAX_AETHER_NOTIFICATION_BODY_BYTES,
        MAX_AETHER_TITLE_BYTES,
    };

    let path = dir.join(NOTIFICATIONS_INBOX_FILENAME);
    let Some(raw) = read_bounded_ipc_file(&path, MAX_NOTIFICATIONS_INBOX_IPC_BYTES) else {
        return Vec::new();
    };
    let parse = || -> Option<Vec<IpcBridgedNotification>> {
        let mut parser = JsonParser::new(&raw);
        parser.skip_ws();
        parser.expect_byte(b'[')?;
        parser.skip_ws();
        let mut out = Vec::new();
        if parser.peek_byte() == Some(b']') {
            parser.pos += 1;
            parser.skip_ws();
            return (parser.pos == parser.bytes.len()).then_some(out);
        }

        loop {
            parser.skip_ws();
            parser.expect_byte(b'{')?;
            parser.skip_ws();
            if parser.peek_byte() == Some(b'}') {
                return None;
            }

            let mut notification_id = String::new();
            let mut app_name = String::new();
            let mut package_name = String::new();
            let mut title = String::new();
            let mut body = String::new();
            let mut timestamp_ms = 0u64;
            let mut source_device = String::new();
            let mut has_id = false;

            loop {
                parser.skip_ws();
                let key = parser.parse_string()?;
                parser.skip_ws();
                parser.expect_byte(b':')?;
                parser.skip_ws();
                match key.as_str() {
                    "notification_id" => {
                        notification_id = parser.parse_string()?;
                        has_id = true;
                    }
                    "app_name" => {
                        app_name = sanitize_ipc_utf8_bytes(
                            &parser.parse_string()?,
                            MAX_AETHER_APP_NAME_BYTES,
                            false,
                        );
                    }
                    "package_name" => {
                        package_name = sanitize_ipc_package_name(&parser.parse_string()?);
                    }
                    "title" => {
                        title = sanitize_ipc_utf8_bytes(
                            &parser.parse_string()?,
                            MAX_AETHER_TITLE_BYTES,
                            false,
                        );
                    }
                    "body" => {
                        body = sanitize_ipc_utf8_bytes(
                            &parser.parse_string()?,
                            MAX_AETHER_NOTIFICATION_BODY_BYTES,
                            true,
                        );
                    }
                    "timestamp_ms" => timestamp_ms = parser.parse_u64()?,
                    "source_device" => {
                        source_device = sanitize_ipc_utf8_bytes(
                            &parser.parse_string()?,
                            MAX_AETHER_ID_BYTES,
                            false,
                        );
                    }
                    _ => parser.skip_value(0)?,
                }
                parser.skip_ws();
                match parser.peek_byte()? {
                    b',' => parser.pos += 1,
                    b'}' => {
                        parser.pos += 1;
                        break;
                    }
                    _ => return None,
                }
            }

            if has_id
                && is_valid_aether_ipc_id(&notification_id)
                && out.len() < MAX_BRIDGED_NOTIFICATIONS_IPC
            {
                out.push(IpcBridgedNotification {
                    notification_id,
                    app_name,
                    package_name,
                    title,
                    body,
                    timestamp_ms,
                    source_device,
                });
            }

            parser.skip_ws();
            match parser.peek_byte()? {
                b',' => parser.pos += 1,
                b']' => {
                    parser.pos += 1;
                    break;
                }
                _ => return None,
            }
        }

        parser.skip_ws();
        (parser.pos == parser.bytes.len()).then_some(out)
    };
    parse().unwrap_or_default()
}

/// Validates, atomically writes `notification_action.json` (`SYSTEM + Administrators` DACL),
/// and signals `NOTIFICATION_ACTION_EVENT`.
pub fn write_notification_action_request(
    dir: &Path,
    action: &IpcNotificationAction,
) -> Result<(), String> {
    use velox_core::protocol::MAX_AETHER_REPLY_TEXT_BYTES;

    if !is_valid_aether_ipc_id(&action.notification_id) {
        return Err("invalid notification_id".to_owned());
    }
    let validated_reply = match action.reply_text.as_deref() {
        Some(txt) => {
            if txt.trim().is_empty()
                || txt.len() > MAX_AETHER_REPLY_TEXT_BYTES
                || txt.chars().any(is_unsafe_ipc_char_allow_multiline)
            {
                return Err("invalid notification reply_text".to_owned());
            }
            Some(txt)
        }
        None => None,
    };
    if !action.dismiss && validated_reply.is_none() {
        return Err("notification action requires dismiss or reply_text".to_owned());
    }

    let mut out = String::with_capacity(256);
    out.push('{');
    push_json_key(&mut out, "notification_id", true);
    push_json_str(&mut out, &action.notification_id);
    push_json_key(&mut out, "dismiss", false);
    out.push_str(if action.dismiss { "true" } else { "false" });
    push_json_key(&mut out, "reply_text", false);
    push_json_opt_str(&mut out, validated_reply);
    push_json_key(&mut out, "ts", false);
    out.push_str(&current_unix_secs().to_string());
    out.push('}');

    write_admin_only_file_atomic_bounded(
        dir,
        NOTIFICATION_ACTION_FILENAME,
        &out,
        MAX_NOTIFICATION_ACTION_IPC_BYTES,
    )?;
    IN_PROCESS_NOTIFICATION_ACTION_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(NOTIFICATION_ACTION_EVENT);
    Ok(())
}

/// Reads and atomically consumes `notification_action.json`.
pub fn take_notification_action_request(dir: &Path) -> Option<IpcNotificationAction> {
    use velox_core::protocol::MAX_AETHER_REPLY_TEXT_BYTES;

    let raw = claim_and_read_bounded_ipc_file(
        dir,
        NOTIFICATION_ACTION_FILENAME,
        MAX_NOTIFICATION_ACTION_IPC_BYTES,
    )?;
    let mut parser = JsonParser::new(&raw);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut notification_id = String::new();
    let mut dismiss = false;
    let mut reply_text: Option<String> = None;
    let mut has_id = false;
    let mut has_dismiss = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "notification_id" => {
                notification_id = parser.parse_string()?;
                has_id = true;
            }
            "dismiss" => {
                dismiss = parser.parse_bool()?;
                has_dismiss = true;
            }
            "reply_text" => {
                reply_text = parser.parse_opt_string()?;
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    parser.skip_ws();
    if parser.pos != parser.bytes.len()
        || !has_id
        || !has_dismiss
        || !is_valid_aether_ipc_id(&notification_id)
    {
        return None;
    }
    if let Some(ref txt) = reply_text {
        if txt.trim().is_empty()
            || txt.len() > MAX_AETHER_REPLY_TEXT_BYTES
            || txt.chars().any(is_unsafe_ipc_char_allow_multiline)
        {
            return None;
        }
    }
    if !dismiss && reply_text.is_none() {
        return None;
    }

    Some(IpcNotificationAction {
        notification_id,
        dismiss,
        reply_text,
    })
}

pub(crate) fn poll_notification_action_event() -> bool {
    let local = IN_PROCESS_NOTIFICATION_ACTION_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(NOTIFICATION_ACTION_EVENT);
    local || kernel
}

/// Atomically writes `rezume_inbox.json` (capped at 10 items, `SYSTEM + Administrators` DACL).
pub fn write_rezume_inbox_ipc(dir: &Path, items: &[IpcRezumeItem]) -> Result<(), String> {
    let mut out = String::with_capacity(512);
    out.push('[');
    let mut written = 0usize;
    for item in items {
        if written >= MAX_REZUME_INBOX_IPC {
            break;
        }
        if validate_ipc_rezume_item(item).is_err() {
            continue;
        }
        let entry = serialize_rezume_item_json(item);
        let comma_len = usize::from(written > 0);
        if out.len() + comma_len + entry.len() + 1 > MAX_REZUME_INBOX_IPC_BYTES {
            break;
        }
        if written > 0 {
            out.push(',');
        }
        out.push_str(&entry);
        written += 1;
    }
    out.push(']');

    write_admin_only_file_atomic_bounded(
        dir,
        REZUME_INBOX_FILENAME,
        &out,
        MAX_REZUME_INBOX_IPC_BYTES,
    )
}

/// Reads and validates `rezume_inbox.json` (bounded, anti-reparse, capped at 10 items).
pub fn read_rezume_inbox_ipc(dir: &Path) -> Vec<IpcRezumeItem> {
    let path = dir.join(REZUME_INBOX_FILENAME);
    let Some(raw) = read_bounded_ipc_file(&path, MAX_REZUME_INBOX_IPC_BYTES) else {
        return Vec::new();
    };
    let parse = || -> Option<Vec<IpcRezumeItem>> {
        let mut parser = JsonParser::new(&raw);
        parser.skip_ws();
        parser.expect_byte(b'[')?;
        parser.skip_ws();
        let mut out = Vec::new();
        if parser.peek_byte() == Some(b']') {
            parser.pos += 1;
            parser.skip_ws();
            return (parser.pos == parser.bytes.len()).then_some(out);
        }

        loop {
            let item = parse_rezume_item_object(&mut parser)?;
            if out.len() < MAX_REZUME_INBOX_IPC {
                out.push(item);
            }
            parser.skip_ws();
            match parser.peek_byte()? {
                b',' => parser.pos += 1,
                b']' => {
                    parser.pos += 1;
                    break;
                }
                _ => return None,
            }
        }

        parser.skip_ws();
        (parser.pos == parser.bytes.len()).then_some(out)
    };
    parse().unwrap_or_default()
}

/// Validates, atomically writes `rezume_push.json` (`SYSTEM + Administrators` DACL),
/// and signals `REZUME_PUSH_EVENT`.
pub fn write_rezume_push_request(dir: &Path, item: &IpcRezumeItem) -> Result<(), String> {
    validate_ipc_rezume_item(item)?;
    let out = serialize_rezume_item_json(item);
    write_admin_only_file_atomic_bounded(dir, REZUME_PUSH_FILENAME, &out, MAX_REZUME_PUSH_IPC_BYTES)?;
    IN_PROCESS_REZUME_PUSH_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(REZUME_PUSH_EVENT);
    Ok(())
}

/// Reads and atomically consumes `rezume_push.json`.
pub fn take_rezume_push_request(dir: &Path) -> Option<IpcRezumeItem> {
    let raw =
        claim_and_read_bounded_ipc_file(dir, REZUME_PUSH_FILENAME, MAX_REZUME_PUSH_IPC_BYTES)?;
    let mut parser = JsonParser::new(&raw);
    let item = parse_rezume_item_object(&mut parser)?;
    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(item)
}

pub(crate) fn poll_rezume_push_event() -> bool {
    let local = IN_PROCESS_REZUME_PUSH_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(REZUME_PUSH_EVENT);
    local || kernel
}

fn serialize_drop_message_json(msg: &velox_core::protocol::AetherDropMessage) -> String {
    let mut entry = String::with_capacity(msg.text.len().min(512) + 256);
    entry.push('{');
    push_json_key(&mut entry, "message_id", true);
    push_json_str(&mut entry, &msg.message_id);
    push_json_key(&mut entry, "sender_device", false);
    push_json_str(&mut entry, &msg.sender_device);
    push_json_key(&mut entry, "target_device", false);
    match msg.target_device.as_deref() {
        Some(target) => push_json_str(&mut entry, target),
        None => entry.push_str("null"),
    }
    push_json_key(&mut entry, "kind", false);
    push_json_str(&mut entry, msg.kind.as_str());
    push_json_key(&mut entry, "text", false);
    push_json_str(&mut entry, &msg.text);
    push_json_key(&mut entry, "file_name", false);
    match msg.file_name.as_deref() {
        Some(name) => push_json_str(&mut entry, name),
        None => entry.push_str("null"),
    }
    push_json_key(&mut entry, "file_size", false);
    match msg.file_size {
        Some(sz) => entry.push_str(&sz.to_string()),
        None => entry.push_str("null"),
    }
    push_json_key(&mut entry, "sha256_hex", false);
    match msg.sha256_hex.as_deref() {
        Some(hex) => push_json_str(&mut entry, hex),
        None => entry.push_str("null"),
    }
    push_json_key(&mut entry, "timestamp_unix", false);
    entry.push_str(&msg.timestamp_unix.to_string());
    entry.push('}');
    entry
}

fn parse_drop_message_object(
    parser: &mut JsonParser<'_>,
) -> Option<velox_core::protocol::AetherDropMessage> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut message_id = String::new();
    let mut sender_device = String::new();
    let mut target_device: Option<String> = None;
    let mut kind: Option<velox_core::protocol::AetherDropKind> = None;
    let mut text = String::new();
    let mut file_name: Option<String> = None;
    let mut file_size: Option<u64> = None;
    let mut sha256_hex: Option<String> = None;
    let mut timestamp_unix: u64 = 0;
    let mut has_id = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "message_id" => {
                message_id = parser.parse_string()?;
                has_id = true;
            }
            "sender_device" => {
                sender_device = parser.parse_string()?;
            }
            "target_device" => {
                target_device = parser.parse_opt_string()?;
            }
            "kind" => {
                let raw = parser.parse_string()?;
                kind = velox_core::protocol::AetherDropKind::parse_str(&raw);
                kind?;
            }
            "text" => {
                text = parser.parse_string()?;
            }
            "file_name" => {
                file_name = parser.parse_opt_string()?;
            }
            "file_size" => {
                file_size = parser.parse_opt_u64()?;
            }
            "sha256_hex" => {
                sha256_hex = parser.parse_opt_string()?;
            }
            "timestamp_unix" => {
                timestamp_unix = parser.parse_u64()?;
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    if !has_id {
        return None;
    }
    let msg = velox_core::protocol::AetherDropMessage {
        schema_version: velox_core::AETHER_CONTROL_SCHEMA_VERSION,
        message_id,
        sender_device,
        target_device,
        kind: kind?,
        text,
        file_name,
        file_size,
        sha256_hex,
        timestamp_unix,
    };
    msg.validate().ok()?;
    Some(msg)
}

/// Atomically writes `drop_inbox.json` (capped at 100 entries newest-first, `SYSTEM + Administrators` DACL).
pub fn write_drop_inbox_ipc(
    dir: &Path,
    store: &velox_core::drop_store::DropStore,
) -> Result<(), String> {
    let json = store.to_json_string();
    write_admin_only_file_atomic_bounded(
        dir,
        DROP_INBOX_FILENAME,
        &json,
        MAX_DROP_INBOX_IPC_BYTES,
    )
}

/// Atomically writes `drop_history.json` with a restricted DACL (`SYSTEM + Administrators`
/// when elevated, or `SYSTEM + Administrators + current user` in portable/user mode).
pub fn write_drop_history_protected(
    dir: &Path,
    store: &velox_core::drop_store::DropStore,
) -> Result<(), String> {
    let json = store.to_json_string();
    write_admin_only_file_atomic_bounded(
        dir,
        velox_core::drop_store::DROP_STORE_FILENAME,
        &json,
        velox_core::drop_store::MAX_DROP_STORE_FILE_BYTES,
    )
}

/// Reads and validates `drop_inbox.json` (bounded, anti-reparse, capped at 100 entries newest-first).
pub fn read_drop_inbox_ipc(dir: &Path) -> velox_core::drop_store::DropStore {
    let path = dir.join(DROP_INBOX_FILENAME);
    let Some(raw) = read_bounded_ipc_file(&path, MAX_DROP_INBOX_IPC_BYTES) else {
        return velox_core::drop_store::DropStore::new();
    };
    velox_core::drop_store::DropStore::from_json_str(&raw).unwrap_or_default()
}

/// Validates, atomically writes `drop_push.json` (`SYSTEM + Administrators` DACL),
/// and signals `DROP_PUSH_EVENT`.
pub fn write_drop_push_request(
    dir: &Path,
    msg: &velox_core::protocol::AetherDropMessage,
) -> Result<(), String> {
    msg.validate()
        .map_err(|e| format!("invalid drop push message: {e}"))?;
    let json = serialize_drop_message_json(msg);
    write_admin_only_file_atomic_bounded(dir, DROP_PUSH_FILENAME, &json, MAX_DROP_PUSH_IPC_BYTES)?;
    IN_PROCESS_DROP_PUSH_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(DROP_PUSH_EVENT);
    Ok(())
}

/// Reads and atomically consumes `drop_push.json`.
pub fn take_drop_push_request(dir: &Path) -> Option<velox_core::protocol::AetherDropMessage> {
    let raw = claim_and_read_bounded_ipc_file(dir, DROP_PUSH_FILENAME, MAX_DROP_PUSH_IPC_BYTES)?;
    let mut parser = JsonParser::new(&raw);
    let msg = parse_drop_message_object(&mut parser)?;
    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(msg)
}

pub(crate) fn poll_drop_push_event() -> bool {
    let local = IN_PROCESS_DROP_PUSH_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(DROP_PUSH_EVENT);
    local || kernel
}

fn ringer_mode_as_str(mode: velox_core::protocol::AetherRingerMode) -> &'static str {
    match mode {
        velox_core::protocol::AetherRingerMode::Normal => "normal",
        velox_core::protocol::AetherRingerMode::Vibrate => "vibrate",
        velox_core::protocol::AetherRingerMode::Silent => "silent",
    }
}

fn parse_ringer_mode_str(raw: &str) -> Option<velox_core::protocol::AetherRingerMode> {
    match raw.trim() {
        "normal" => Some(velox_core::protocol::AetherRingerMode::Normal),
        "vibrate" => Some(velox_core::protocol::AetherRingerMode::Vibrate),
        "silent" => Some(velox_core::protocol::AetherRingerMode::Silent),
        _ => None,
    }
}

fn call_state_as_str(state: velox_core::protocol::AetherCallState) -> &'static str {
    match state {
        velox_core::protocol::AetherCallState::Idle => "idle",
        velox_core::protocol::AetherCallState::Ringing => "ringing",
        velox_core::protocol::AetherCallState::Offhook => "offhook",
    }
}

fn parse_call_state_str(raw: &str) -> Option<velox_core::protocol::AetherCallState> {
    match raw.trim() {
        "idle" => Some(velox_core::protocol::AetherCallState::Idle),
        "ringing" => Some(velox_core::protocol::AetherCallState::Ringing),
        "offhook" => Some(velox_core::protocol::AetherCallState::Offhook),
        _ => None,
    }
}

fn sanitize_phone_label(raw: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if is_unsafe_ipc_char(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out.trim().to_owned()
}

fn serialize_phone_state_json(state: &AetherPhoneStateIpc) -> String {
    let mut out = String::with_capacity(384);
    out.push('{');
    push_json_key(&mut out, "client_id", true);
    out.push_str(&state.client_id.to_string());
    push_json_key(&mut out, "device_name", false);
    push_json_str(&mut out, &sanitize_phone_label(&state.device_name, 64));
    push_json_key(&mut out, "dnd_enabled", false);
    out.push_str(if state.dnd_enabled { "true" } else { "false" });
    push_json_key(&mut out, "torch_on", false);
    out.push_str(if state.torch_on { "true" } else { "false" });
    push_json_key(&mut out, "ringer_mode", false);
    push_json_str(&mut out, ringer_mode_as_str(state.ringer_mode));
    push_json_key(&mut out, "media_volume_pct", false);
    out.push_str(&state.media_volume_pct.min(100).to_string());
    push_json_key(&mut out, "call_state", false);
    push_json_str(&mut out, call_state_as_str(state.call_state));
    push_json_key(&mut out, "caller_label", false);
    match state.caller_label.as_deref() {
        Some(lbl) => {
            let clean = sanitize_phone_label(lbl, 64);
            if clean.is_empty() {
                out.push_str("null");
            } else {
                push_json_str(&mut out, &clean);
            }
        }
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "battery_pct", false);
    match state.battery_pct {
        Some(b) => out.push_str(&b.min(100).to_string()),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "charging", false);
    out.push_str(if state.charging { "true" } else { "false" });
    push_json_key(&mut out, "storage_used_gb", false);
    match state.storage_used_gb {
        Some(v) => out.push_str(&v.to_string()),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "storage_total_gb", false);
    match state.storage_total_gb {
        Some(v) => out.push_str(&v.to_string()),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "network_label", false);
    match state.network_label.as_deref() {
        Some(lbl) => {
            let clean = sanitize_phone_label(lbl, 32);
            if clean.is_empty() {
                out.push_str("null");
            } else {
                push_json_str(&mut out, &clean);
            }
        }
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "updated_unix", false);
    out.push_str(&state.updated_unix.to_string());
    out.push('}');
    out
}

fn parse_phone_state_object(parser: &mut JsonParser<'_>) -> Option<AetherPhoneStateIpc> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut client_id: u64 = 0;
    let mut device_name = String::new();
    let mut dnd_enabled = false;
    let mut torch_on = false;
    let mut ringer_mode = velox_core::protocol::AetherRingerMode::Normal;
    let mut media_volume_pct: u8 = 0;
    let mut call_state = velox_core::protocol::AetherCallState::Idle;
    let mut caller_label: Option<String> = None;
    let mut battery_pct: Option<u8> = None;
    let mut charging = false;
    let mut storage_used_gb: Option<u16> = None;
    let mut storage_total_gb: Option<u16> = None;
    let mut network_label: Option<String> = None;
    let mut updated_unix: u64 = 0;
    let mut has_client_id = false;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "client_id" => {
                client_id = parser.parse_u64()?;
                has_client_id = true;
            }
            "device_name" => {
                device_name = sanitize_phone_label(&parser.parse_string()?, 64);
            }
            "dnd_enabled" => dnd_enabled = parser.parse_bool()?,
            "torch_on" => torch_on = parser.parse_bool()?,
            "ringer_mode" => {
                let raw = parser.parse_string()?;
                ringer_mode = parse_ringer_mode_str(&raw)?;
            }
            "media_volume_pct" => {
                let v = parser.parse_u64()?;
                if v > 100 {
                    return None;
                }
                media_volume_pct = v as u8;
            }
            "call_state" => {
                let raw = parser.parse_string()?;
                call_state = parse_call_state_str(&raw)?;
            }
            "caller_label" => {
                caller_label = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, 64))
                    .filter(|s| !s.is_empty());
            }
            "battery_pct" => {
                battery_pct = match parser.parse_opt_u64()? {
                    Some(v) if v <= 100 => Some(v as u8),
                    Some(_) => return None,
                    None => None,
                };
            }
            "charging" => charging = parser.parse_bool()?,
            "storage_used_gb" => {
                storage_used_gb = match parser.parse_opt_u64()? {
                    Some(v) => Some(u16::try_from(v).ok()?),
                    None => None,
                };
            }
            "storage_total_gb" => {
                storage_total_gb = match parser.parse_opt_u64()? {
                    Some(v) => Some(u16::try_from(v).ok()?),
                    None => None,
                };
            }
            "network_label" => {
                network_label = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, 32))
                    .filter(|s| !s.is_empty());
            }
            "updated_unix" => updated_unix = parser.parse_u64()?,
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    if !has_client_id {
        return None;
    }
    Some(AetherPhoneStateIpc {
        client_id,
        device_name,
        dnd_enabled,
        torch_on,
        ringer_mode,
        media_volume_pct,
        call_state,
        caller_label,
        battery_pct,
        charging,
        storage_used_gb,
        storage_total_gb,
        network_label,
        updated_unix,
    })
}

/// Atomically writes `phone_state.json` (`SYSTEM + Administrators` DACL, anti-reparse).
pub fn write_phone_state_ipc(dir: &Path, state: &AetherPhoneStateIpc) -> Result<(), String> {
    let json = serialize_phone_state_json(state);
    write_admin_only_file_atomic_bounded(
        dir,
        PHONE_STATE_FILENAME,
        &json,
        MAX_PHONE_STATE_IPC_BYTES,
    )
}

/// Reads and validates `phone_state.json` (bounded, anti-reparse).
pub fn read_phone_state_ipc(dir: &Path) -> Option<AetherPhoneStateIpc> {
    let path = dir.join(PHONE_STATE_FILENAME);
    let raw = read_bounded_ipc_file(&path, MAX_PHONE_STATE_IPC_BYTES)?;
    let mut parser = JsonParser::new(&raw);
    let state = parse_phone_state_object(&mut parser)?;
    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(state)
}

/// Safely removes `phone_state.json` without following symlinks/reparse points.
pub fn clear_phone_state_ipc(dir: &Path) {
    remove_ipc_file_safe(&dir.join(PHONE_STATE_FILENAME));
}

fn serialize_phone_action_json(req: &IpcPhoneActionRequest) -> Result<String, String> {
    use velox_core::protocol::AetherPhoneAction;
    let mut out = String::with_capacity(256);
    out.push('{');
    push_json_key(&mut out, "target_client_id", true);
    match req.target_client_id {
        Some(id) => out.push_str(&id.to_string()),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "timestamp_unix", false);
    out.push_str(&req.timestamp_unix.to_string());
    match &req.action {
        AetherPhoneAction::RequestState => {
            push_json_key(&mut out, "action", false);
            push_json_str(&mut out, "request_state");
        }
        AetherPhoneAction::RingPhone => {
            push_json_key(&mut out, "action", false);
            push_json_str(&mut out, "ring_phone");
        }
        AetherPhoneAction::StopRing => {
            push_json_key(&mut out, "action", false);
            push_json_str(&mut out, "stop_ring");
        }
        AetherPhoneAction::SetDnd { enabled } => {
            push_json_key(&mut out, "action", false);
            push_json_str(&mut out, "set_dnd");
            push_json_key(&mut out, "enabled", false);
            out.push_str(if *enabled { "true" } else { "false" });
        }
        AetherPhoneAction::SetTorch { enabled } => {
            push_json_key(&mut out, "action", false);
            push_json_str(&mut out, "set_torch");
            push_json_key(&mut out, "enabled", false);
            out.push_str(if *enabled { "true" } else { "false" });
        }
        AetherPhoneAction::SetRingerMode { mode } => {
            push_json_key(&mut out, "action", false);
            push_json_str(&mut out, "set_ringer_mode");
            push_json_key(&mut out, "mode", false);
            push_json_str(&mut out, ringer_mode_as_str(*mode));
        }
        AetherPhoneAction::SetMediaVolume { level_pct } => {
            if *level_pct > 100 {
                return Err("media volume percentage must be <= 100".to_owned());
            }
            push_json_key(&mut out, "action", false);
            push_json_str(&mut out, "set_media_volume");
            push_json_key(&mut out, "level_pct", false);
            out.push_str(&level_pct.to_string());
        }
        AetherPhoneAction::FollowDndSync { enabled } => {
            push_json_key(&mut out, "action", false);
            push_json_str(&mut out, "follow_dnd_sync");
            push_json_key(&mut out, "enabled", false);
            out.push_str(if *enabled { "true" } else { "false" });
        }
        AetherPhoneAction::StateReport { .. } => {
            return Err("StateReport is not a valid Dashboard-to-Host phone action".to_owned());
        }
    }
    out.push('}');
    Ok(out)
}

fn parse_phone_action_object(parser: &mut JsonParser<'_>) -> Option<IpcPhoneActionRequest> {
    use velox_core::protocol::AetherPhoneAction;
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut target_client_id: Option<u64> = None;
    let mut timestamp_unix: u64 = 0;
    let mut action_name: Option<String> = None;
    let mut enabled: Option<bool> = None;
    let mut mode: Option<velox_core::protocol::AetherRingerMode> = None;
    let mut level_pct: Option<u8> = None;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "target_client_id" => target_client_id = parser.parse_opt_u64()?,
            "timestamp_unix" => timestamp_unix = parser.parse_u64()?,
            "action" => action_name = Some(parser.parse_string()?),
            "enabled" => enabled = Some(parser.parse_bool()?),
            "mode" => {
                let raw = parser.parse_string()?;
                mode = Some(parse_ringer_mode_str(&raw)?);
            }
            "level_pct" => {
                let v = parser.parse_u64()?;
                if v > 100 {
                    return None;
                }
                level_pct = Some(v as u8);
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    let action = match action_name?.as_str() {
        "request_state" => AetherPhoneAction::RequestState,
        "ring_phone" => AetherPhoneAction::RingPhone,
        "stop_ring" => AetherPhoneAction::StopRing,
        "set_dnd" => AetherPhoneAction::SetDnd { enabled: enabled? },
        "set_torch" => AetherPhoneAction::SetTorch { enabled: enabled? },
        "set_ringer_mode" => AetherPhoneAction::SetRingerMode { mode: mode? },
        "set_media_volume" => AetherPhoneAction::SetMediaVolume {
            level_pct: level_pct?,
        },
        "follow_dnd_sync" => AetherPhoneAction::FollowDndSync { enabled: enabled? },
        _ => return None,
    };
    let check = velox_core::protocol::AetherPhoneControl {
        schema_version: velox_core::AETHER_CONTROL_SCHEMA_VERSION,
        action: action.clone(),
        timestamp_unix,
    };
    check.validate().ok()?;
    Some(IpcPhoneActionRequest {
        target_client_id,
        action,
        timestamp_unix,
    })
}

/// Validates, atomically writes `phone_action.json` (`SYSTEM + Administrators` DACL),
/// and signals `PHONE_ACTION_EVENT`.
pub fn write_phone_action_request(dir: &Path, req: &IpcPhoneActionRequest) -> Result<(), String> {
    let check = velox_core::protocol::AetherPhoneControl {
        schema_version: velox_core::AETHER_CONTROL_SCHEMA_VERSION,
        action: req.action.clone(),
        timestamp_unix: req.timestamp_unix,
    };
    check
        .validate()
        .map_err(|e| format!("invalid phone action request: {e}"))?;
    let json = serialize_phone_action_json(req)?;
    write_admin_only_file_atomic_bounded(
        dir,
        PHONE_ACTION_FILENAME,
        &json,
        MAX_PHONE_ACTION_IPC_BYTES,
    )?;
    IN_PROCESS_PHONE_ACTION_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(PHONE_ACTION_EVENT);
    Ok(())
}

/// Reads and atomically consumes `phone_action.json`.
pub fn take_phone_action_request(dir: &Path) -> Option<IpcPhoneActionRequest> {
    let raw = claim_and_read_bounded_ipc_file(dir, PHONE_ACTION_FILENAME, MAX_PHONE_ACTION_IPC_BYTES)?;
    let mut parser = JsonParser::new(&raw);
    let req = parse_phone_action_object(&mut parser)?;
    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(req)
}

pub(crate) fn poll_phone_action_event() -> bool {
    let local = IN_PROCESS_PHONE_ACTION_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(PHONE_ACTION_EVENT);
    local || kernel
}

/// Targeted per-client disconnect request written by the Dashboard (when clicking `[Disconnetti]`
/// or `⋮ → Disconnetti` on a specific device card) and consumed atomically by the host runtime so
/// disconnecting one peer in a multi-client session never kicks unrelated connected devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcKickClientRequest {
    /// Optional explicit `client_id` (e.g. `phone_state.client_id` for a mobile Companion card).
    pub target_client_id: Option<u64>,
    /// Optional target client display name (matched case-insensitively against connected clients).
    pub target_client_name: Option<String>,
}

fn sanitize_kick_client_request(req: &IpcKickClientRequest) -> Result<IpcKickClientRequest, String> {
    let target_client_id = req.target_client_id.filter(|&id| id > 0);
    let target_client_name = match req.target_client_name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => {
            if name.len() > 128 || name.chars().any(is_unsafe_ipc_char) {
                return Err("invalid target_client_name in kick request".to_owned());
            }
            Some(name.to_owned())
        }
        _ => None,
    };
    if target_client_id.is_none() && target_client_name.is_none() {
        return Err("targeted kick request requires target_client_id or target_client_name".to_owned());
    }
    Ok(IpcKickClientRequest {
        target_client_id,
        target_client_name,
    })
}

fn serialize_kick_client_request_json(req: &IpcKickClientRequest) -> Result<String, String> {
    let clean = sanitize_kick_client_request(req)?;
    let mut out = String::with_capacity(160);
    out.push('{');
    push_json_key(&mut out, "target_client_id", true);
    match clean.target_client_id {
        Some(id) => out.push_str(&id.to_string()),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "target_client_name", false);
    push_json_opt_str(&mut out, clean.target_client_name.as_deref());
    out.push('}');
    Ok(out)
}

fn parse_kick_client_request_object(parser: &mut JsonParser<'_>) -> Option<IpcKickClientRequest> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }

    let mut target_client_id: Option<u64> = None;
    let mut target_client_name: Option<String> = None;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "target_client_id" => target_client_id = parser.parse_opt_u64()?,
            "target_client_name" => target_client_name = parser.parse_opt_string()?,
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    sanitize_kick_client_request(&IpcKickClientRequest {
        target_client_id,
        target_client_name,
    })
    .ok()
}

/// Validates, atomically writes `kick_client_req.json` (`SYSTEM + Administrators` DACL),
/// and signals `KICK_CLIENT_REQ_EVENT`.
pub fn write_kick_client_request(dir: &Path, req: &IpcKickClientRequest) -> Result<(), String> {
    let json = serialize_kick_client_request_json(req)?;
    write_admin_only_file_atomic_bounded(
        dir,
        KICK_CLIENT_REQ_FILENAME,
        &json,
        MAX_KICK_CLIENT_REQ_IPC_BYTES,
    )?;
    IN_PROCESS_KICK_CLIENT_REQ_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(KICK_CLIENT_REQ_EVENT);
    Ok(())
}

/// Reads and atomically consumes `kick_client_req.json`.
pub fn take_kick_client_request(dir: &Path) -> Option<IpcKickClientRequest> {
    let raw = claim_and_read_bounded_ipc_file(
        dir,
        KICK_CLIENT_REQ_FILENAME,
        MAX_KICK_CLIENT_REQ_IPC_BYTES,
    )?;
    let mut parser = JsonParser::new(&raw);
    let req = parse_kick_client_request_object(&mut parser)?;
    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(req)
}

pub(crate) fn poll_kick_client_req_event() -> bool {
    let local = IN_PROCESS_KICK_CLIENT_REQ_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(KICK_CLIENT_REQ_EVENT);
    local || kernel
}

// ── PhoneDataV2 IPC (`phone_data_state.json`, `phone_data_req.json`, `phone_thumbs/`) ─────────

/// Produces a deterministic, traversal-proof thumbnail filename (`thumb_<24-hex>.jpg`)
/// from an arbitrary `photo_id`.
pub fn sanitize_phone_thumb_filename(photo_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(photo_id.as_bytes());
    let mut hex = String::with_capacity(24);
    for byte in &digest[..12] {
        let _ = std::fmt::Write::write_fmt(&mut hex, format_args!("{byte:02x}"));
    }
    format!("thumb_{hex}.jpg")
}

/// Safely writes a bounded JPEG thumbnail into `<dir>\phone_thumbs\<safe_name>.jpg`
/// with anti-reparse verification and a hard cap of 24 cached files.
pub fn write_phone_thumb_safe(
    dir: &Path,
    photo_id: &str,
    jpeg_bytes: &[u8],
) -> Result<String, String> {
    if photo_id.is_empty() || photo_id.len() > velox_core::protocol::MAX_AETHER_ID_BYTES {
        return Err("invalid photo_id for thumbnail".to_owned());
    }
    if jpeg_bytes.len() < 4
        || jpeg_bytes.len() > velox_core::protocol::MAX_AETHER_PHOTO_THUMB_BYTES
        || jpeg_bytes[0] != 0xFF
        || jpeg_bytes[1] != 0xD8
    {
        return Err("invalid or oversized JPEG thumbnail".to_owned());
    }
    velox_core::file_sync::ensure_no_reparse_in_path_chain(dir)
        .map_err(|e| format!("unsafe config dir for phone_thumbs: {e}"))?;
    let thumbs_dir = dir.join(PHONE_THUMBS_DIRNAME);
    if thumbs_dir.exists() {
        if is_symlink_or_reparse_path(&thumbs_dir) || !thumbs_dir.is_dir() {
            return Err("refusing to write into symlink/reparse phone_thumbs dir".to_owned());
        }
    } else {
        std::fs::create_dir_all(&thumbs_dir)
            .map_err(|e| format!("failed to create phone_thumbs dir: {e}"))?;
    }
    velox_core::file_sync::ensure_no_reparse_in_path_chain(&thumbs_dir)
        .map_err(|e| format!("unsafe phone_thumbs dir chain: {e}"))?;

    let safe_name = sanitize_phone_thumb_filename(photo_id);
    let target = thumbs_dir.join(&safe_name);
    if is_symlink_or_reparse_path(&target) {
        return Err("refusing to overwrite symlink/reparse thumbnail file".to_owned());
    }

    let seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = thumbs_dir.join(format!("{safe_name}.tmp.{}.{seq}", std::process::id()));
    {
        #[cfg(windows)]
        let mut f = win::create_restricted_ipc_temp_file(&tmp)?;
        #[cfg(not(windows))]
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("create temp thumb failed: {e}"))?;
        f.write_all(jpeg_bytes)
            .map_err(|e| format!("write temp thumb failed: {e}"))?;
        let _ = f.sync_all();
    }
    if let Err(err) = std::fs::rename(&tmp, &target) {
        remove_ipc_file_safe(&tmp);
        return Err(format!("atomic rename thumb failed: {err}"));
    }

    // Enforce bounded cache size (<= MAX_PHONE_THUMBS_CACHED).
    if let Ok(entries) = std::fs::read_dir(&thumbs_dir) {
        let mut jpgs: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.file_name().and_then(|n| n.to_str()) == Some(safe_name.as_str()) {
                    return None;
                }
                if is_symlink_or_reparse_path(&p) {
                    return None;
                }
                let meta = std::fs::symlink_metadata(&p).ok()?;
                if !meta.file_type().is_file() {
                    return None;
                }
                let name = p.file_name()?.to_str()?;
                if !name.ends_with(".jpg") {
                    return None;
                }
                Some((meta.modified().unwrap_or(UNIX_EPOCH), p))
            })
            .collect();
        if jpgs.len() >= MAX_PHONE_THUMBS_CACHED {
            jpgs.sort_by_key(|(m, _)| *m);
            let remove_count = jpgs.len().saturating_sub(MAX_PHONE_THUMBS_CACHED - 1);
            for (_, stale_path) in jpgs.into_iter().take(remove_count) {
                remove_ipc_file_safe(&stale_path);
            }
        }
    }

    Ok(safe_name)
}

/// Removes cached JPEG thumbnails not referenced by `keep_files` without following symlinks.
pub fn prune_phone_thumbs_except(dir: &Path, keep_files: &[String]) {
    if is_symlink_or_reparse_path(dir) {
        return;
    }
    let thumbs_dir = dir.join(PHONE_THUMBS_DIRNAME);
    if !thumbs_dir.exists() || is_symlink_or_reparse_path(&thumbs_dir) || !thumbs_dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&thumbs_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !keep_files.iter().any(|k| k == name) {
            remove_ipc_file_safe(&p);
        }
    }
}

/// Safely removes all cached phone thumbnails in `<dir>\phone_thumbs\` without following symlinks.
pub fn clean_phone_thumbs_dir_safe(dir: &Path) {
    if is_symlink_or_reparse_path(dir) {
        return;
    }
    let thumbs_dir = dir.join(PHONE_THUMBS_DIRNAME);
    if !thumbs_dir.exists() || is_symlink_or_reparse_path(&thumbs_dir) || !thumbs_dir.is_dir() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(&thumbs_dir) {
        for entry in entries.flatten() {
            remove_ipc_file_safe(&entry.path());
        }
    }
    let _ = std::fs::remove_dir(&thumbs_dir);
}

fn serialize_phone_data_state_json(state: &PhoneDataStateIpc) -> String {
    let mut out = String::with_capacity(2048);
    out.push('{');
    push_json_key(&mut out, "client_id", true);
    out.push_str(&state.client_id.to_string());
    push_json_key(&mut out, "device_name", false);
    push_json_str(&mut out, &state.device_name);
    push_json_key(&mut out, "sms_permission_missing", false);
    out.push_str(if state.sms_permission_missing { "true" } else { "false" });
    push_json_key(&mut out, "sms_threads", false);
    out.push('[');
    for (ti, th) in state
        .sms_threads
        .iter()
        .take(velox_core::protocol::MAX_AETHER_SMS_THREADS)
        .enumerate()
    {
        if ti > 0 {
            out.push(',');
        }
        out.push('{');
        push_json_key(&mut out, "thread_id", true);
        push_json_str(&mut out, &th.thread_id);
        push_json_key(&mut out, "address", false);
        push_json_str(&mut out, &th.address);
        push_json_key(&mut out, "contact_name", false);
        push_json_opt_str(&mut out, th.contact_name.as_deref());
        push_json_key(&mut out, "snippet", false);
        push_json_str(&mut out, &th.snippet);
        push_json_key(&mut out, "unread_count", false);
        out.push_str(&th.unread_count.to_string());
        push_json_key(&mut out, "timestamp_unix", false);
        out.push_str(&th.timestamp_unix.to_string());
        push_json_key(&mut out, "messages", false);
        out.push('[');
        for (mi, msg) in th
            .messages
            .iter()
            .take(velox_core::protocol::MAX_AETHER_SMS_MESSAGES_PER_THREAD)
            .enumerate()
        {
            if mi > 0 {
                out.push(',');
            }
            out.push('{');
            push_json_key(&mut out, "id", true);
            push_json_str(&mut out, &msg.id);
            push_json_key(&mut out, "address", false);
            push_json_str(&mut out, &msg.address);
            push_json_key(&mut out, "contact_name", false);
            push_json_opt_str(&mut out, msg.contact_name.as_deref());
            push_json_key(&mut out, "body", false);
            push_json_str(&mut out, &msg.body);
            push_json_key(&mut out, "incoming", false);
            out.push_str(if msg.incoming { "true" } else { "false" });
            push_json_key(&mut out, "timestamp_unix", false);
            out.push_str(&msg.timestamp_unix.to_string());
            out.push('}');
        }
        out.push_str("]}");
    }
    out.push(']');

    push_json_key(&mut out, "photos_total_count", false);
    out.push_str(&state.photos_total_count.to_string());
    push_json_key(&mut out, "photos_permission_missing", false);
    out.push_str(if state.photos_permission_missing { "true" } else { "false" });
    push_json_key(&mut out, "photos", false);
    out.push('[');
    for (pi, ph) in state
        .photos
        .iter()
        .take(velox_core::protocol::MAX_AETHER_PHOTO_LIST_ITEMS)
        .enumerate()
    {
        if pi > 0 {
            out.push(',');
        }
        out.push('{');
        push_json_key(&mut out, "photo_id", true);
        push_json_str(&mut out, &ph.photo_id);
        push_json_key(&mut out, "file_name", false);
        push_json_str(&mut out, &ph.file_name);
        push_json_key(&mut out, "album", false);
        push_json_str(&mut out, &ph.album);
        push_json_key(&mut out, "width", false);
        out.push_str(&ph.width.to_string());
        push_json_key(&mut out, "height", false);
        out.push_str(&ph.height.to_string());
        push_json_key(&mut out, "size_bytes", false);
        out.push_str(&ph.size_bytes.to_string());
        push_json_key(&mut out, "timestamp_unix", false);
        out.push_str(&ph.timestamp_unix.to_string());
        push_json_key(&mut out, "thumb_file", false);
        push_json_opt_str(&mut out, ph.thumb_file.as_deref());
        out.push('}');
    }
    out.push(']');

    push_json_key(&mut out, "contacts_permission_missing", false);
    out.push_str(if state.contacts_permission_missing { "true" } else { "false" });
    push_json_key(&mut out, "contacts", false);
    out.push('[');
    for (ci, ct) in state
        .contacts
        .iter()
        .take(velox_core::protocol::MAX_AETHER_CONTACTS_LIMIT)
        .enumerate()
    {
        if ci > 0 {
            out.push(',');
        }
        out.push('{');
        push_json_key(&mut out, "contact_id", true);
        push_json_str(&mut out, &ct.contact_id);
        push_json_key(&mut out, "display_name", false);
        push_json_str(&mut out, &ct.display_name);
        push_json_key(&mut out, "phone_number", false);
        push_json_str(&mut out, &ct.phone_number);
        out.push('}');
    }
    out.push(']');

    push_json_key(&mut out, "last_sms_ok", false);
    match &state.last_sms_result {
        Some((ok, _)) => out.push_str(if *ok { "true" } else { "false" }),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "last_sms_detail", false);
    push_json_opt_str(
        &mut out,
        state.last_sms_result.as_ref().map(|(_, d)| d.as_str()),
    );
    push_json_key(&mut out, "last_photo_ok", false);
    match &state.last_photo_status {
        Some((ok, _)) => out.push_str(if *ok { "true" } else { "false" }),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "last_photo_detail", false);
    push_json_opt_str(
        &mut out,
        state.last_photo_status.as_ref().map(|(_, d)| d.as_str()),
    );
    push_json_key(&mut out, "last_saved_photo_path", false);
    push_json_opt_str(&mut out, state.last_saved_photo_path.as_deref());
    push_json_key(&mut out, "saved_photo_ids", false);
    out.push('[');
    for (si, sid) in state.saved_photo_ids.iter().take(128).enumerate() {
        if si > 0 {
            out.push(',');
        }
        push_json_str(&mut out, sid);
    }
    out.push(']');
    push_json_key(&mut out, "updated_unix", false);
    out.push_str(&state.updated_unix.to_string());
    out.push('}');
    out
}

fn parse_sms_message_object(
    parser: &mut JsonParser<'_>,
) -> Option<velox_core::protocol::AetherSmsMessage> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        parser.pos += 1;
        return None;
    }
    let mut id = String::new();
    let mut address = String::new();
    let mut contact_name = None;
    let mut body = String::new();
    let mut incoming = true;
    let mut timestamp_unix = 0u64;
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "id" => id = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_ID_BYTES),
            "address" => address = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_SMS_ADDRESS_BYTES),
            "contact_name" => {
                contact_name = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, velox_core::protocol::MAX_AETHER_CONTACT_NAME_BYTES))
                    .filter(|s| !s.is_empty());
            }
            "body" => body = sanitize_ipc_utf8_bytes(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_SMS_BODY_BYTES, true),
            "incoming" => incoming = parser.parse_bool()?,
            "timestamp_unix" => timestamp_unix = parser.parse_u64()?,
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    if id.is_empty() || address.is_empty() {
        return None;
    }
    Some(velox_core::protocol::AetherSmsMessage {
        id,
        address,
        contact_name,
        body,
        incoming,
        timestamp_unix,
    })
}

fn parse_sms_thread_object(
    parser: &mut JsonParser<'_>,
) -> Option<velox_core::protocol::AetherSmsThread> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        parser.pos += 1;
        return None;
    }
    let mut thread_id = String::new();
    let mut address = String::new();
    let mut contact_name = None;
    let mut snippet = String::new();
    let mut unread_count = 0u16;
    let mut timestamp_unix = 0u64;
    let mut messages = Vec::new();
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "thread_id" => thread_id = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_ID_BYTES),
            "address" => address = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_SMS_ADDRESS_BYTES),
            "contact_name" => {
                contact_name = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, velox_core::protocol::MAX_AETHER_CONTACT_NAME_BYTES))
                    .filter(|s| !s.is_empty());
            }
            "snippet" => snippet = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_SMS_SNIPPET_BYTES),
            "unread_count" => unread_count = parser.parse_u64()?.min(u16::MAX as u64) as u16,
            "timestamp_unix" => timestamp_unix = parser.parse_u64()?,
            "messages" => {
                parser.expect_byte(b'[')?;
                parser.skip_ws();
                if parser.peek_byte() == Some(b']') {
                    parser.pos += 1;
                } else {
                    loop {
                        let m = parse_sms_message_object(parser)?;
                        if messages.len()
                            < velox_core::protocol::MAX_AETHER_SMS_MESSAGES_PER_THREAD
                        {
                            messages.push(m);
                        }
                        parser.skip_ws();
                        match parser.peek_byte()? {
                            b',' => parser.pos += 1,
                            b']' => {
                                parser.pos += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                }
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    if thread_id.is_empty() || address.is_empty() {
        return None;
    }
    Some(velox_core::protocol::AetherSmsThread {
        thread_id,
        address,
        contact_name,
        snippet,
        unread_count,
        timestamp_unix,
        messages,
    })
}

fn parse_photo_item_ipc_object(parser: &mut JsonParser<'_>) -> Option<PhonePhotoItemIpc> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        parser.pos += 1;
        return None;
    }
    let mut photo_id = String::new();
    let mut file_name = String::new();
    let mut album = String::new();
    let mut width = 0u32;
    let mut height = 0u32;
    let mut size_bytes = 0u64;
    let mut timestamp_unix = 0u64;
    let mut thumb_file = None;
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "photo_id" => photo_id = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_ID_BYTES),
            "file_name" => file_name = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_PHOTO_FILE_NAME_BYTES),
            "album" => album = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_PHOTO_ALBUM_BYTES),
            "width" => width = parser.parse_u64()?.min(u32::MAX as u64) as u32,
            "height" => height = parser.parse_u64()?.min(u32::MAX as u64) as u32,
            "size_bytes" => size_bytes = parser.parse_u64()?,
            "timestamp_unix" => timestamp_unix = parser.parse_u64()?,
            "thumb_file" => {
                thumb_file = parser.parse_opt_string()?.filter(|s| {
                    velox_core::file_sync::validate_single_name(s).is_ok()
                        && s.ends_with(".jpg")
                });
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    if photo_id.is_empty() || file_name.is_empty() {
        return None;
    }
    Some(PhonePhotoItemIpc {
        photo_id,
        file_name,
        album,
        width,
        height,
        size_bytes,
        timestamp_unix,
        thumb_file,
    })
}

fn parse_contact_entry_object(
    parser: &mut JsonParser<'_>,
) -> Option<velox_core::protocol::AetherContactEntry> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        parser.pos += 1;
        return None;
    }
    let mut contact_id = String::new();
    let mut display_name = String::new();
    let mut phone_number = String::new();
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "contact_id" => contact_id = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_ID_BYTES),
            "display_name" => display_name = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_CONTACT_NAME_BYTES),
            "phone_number" => phone_number = sanitize_phone_label(&parser.parse_string()?, velox_core::protocol::MAX_AETHER_PHONE_NUMBER_BYTES),
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    if contact_id.is_empty() || phone_number.is_empty() {
        return None;
    }
    Some(velox_core::protocol::AetherContactEntry {
        contact_id,
        display_name,
        phone_number,
    })
}

fn parse_opt_bool(parser: &mut JsonParser<'_>) -> Option<Option<bool>> {
    parser.skip_ws();
    if parser.bytes[parser.pos..].starts_with(b"null") {
        parser.pos += 4;
        return Some(None);
    }
    parser.parse_bool().map(Some)
}

fn parse_phone_data_state_object(parser: &mut JsonParser<'_>) -> Option<PhoneDataStateIpc> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }
    let mut has_client_id = false;
    let mut client_id = 0u64;
    let mut device_name = String::new();
    let mut sms_threads = Vec::new();
    let mut sms_permission_missing = false;
    let mut photos = Vec::new();
    let mut photos_total_count = 0u32;
    let mut photos_permission_missing = false;
    let mut contacts = Vec::new();
    let mut contacts_permission_missing = false;
    let mut last_sms_ok: Option<bool> = None;
    let mut last_sms_detail: Option<String> = None;
    let mut last_photo_ok: Option<bool> = None;
    let mut last_photo_detail: Option<String> = None;
    let mut last_saved_photo_path: Option<String> = None;
    let mut saved_photo_ids: Vec<String> = Vec::new();
    let mut updated_unix = 0u64;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "client_id" => {
                client_id = parser.parse_u64()?;
                has_client_id = true;
            }
            "device_name" => device_name = sanitize_phone_label(&parser.parse_string()?, 64),
            "sms_permission_missing" => sms_permission_missing = parser.parse_bool()?,
            "sms_threads" => {
                parser.expect_byte(b'[')?;
                parser.skip_ws();
                if parser.peek_byte() == Some(b']') {
                    parser.pos += 1;
                } else {
                    loop {
                        let th = parse_sms_thread_object(parser)?;
                        if sms_threads.len() < velox_core::protocol::MAX_AETHER_SMS_THREADS {
                            sms_threads.push(th);
                        }
                        parser.skip_ws();
                        match parser.peek_byte()? {
                            b',' => parser.pos += 1,
                            b']' => {
                                parser.pos += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                }
            }
            "photos_total_count" => {
                photos_total_count = parser.parse_u64()?.min(u32::MAX as u64) as u32;
            }
            "photos_permission_missing" => photos_permission_missing = parser.parse_bool()?,
            "photos" => {
                parser.expect_byte(b'[')?;
                parser.skip_ws();
                if parser.peek_byte() == Some(b']') {
                    parser.pos += 1;
                } else {
                    loop {
                        let ph = parse_photo_item_ipc_object(parser)?;
                        if photos.len() < velox_core::protocol::MAX_AETHER_PHOTO_LIST_ITEMS {
                            photos.push(ph);
                        }
                        parser.skip_ws();
                        match parser.peek_byte()? {
                            b',' => parser.pos += 1,
                            b']' => {
                                parser.pos += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                }
            }
            "contacts_permission_missing" => contacts_permission_missing = parser.parse_bool()?,
            "contacts" => {
                parser.expect_byte(b'[')?;
                parser.skip_ws();
                if parser.peek_byte() == Some(b']') {
                    parser.pos += 1;
                } else {
                    loop {
                        let ct = parse_contact_entry_object(parser)?;
                        if contacts.len() < velox_core::protocol::MAX_AETHER_CONTACTS_LIMIT {
                            contacts.push(ct);
                        }
                        parser.skip_ws();
                        match parser.peek_byte()? {
                            b',' => parser.pos += 1,
                            b']' => {
                                parser.pos += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                }
            }
            "last_sms_ok" => last_sms_ok = parse_opt_bool(parser)?,
            "last_sms_detail" => {
                last_sms_detail = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, velox_core::protocol::MAX_AETHER_PHONE_DETAIL_BYTES));
            }
            "last_photo_ok" => last_photo_ok = parse_opt_bool(parser)?,
            "last_photo_detail" => {
                last_photo_detail = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, velox_core::protocol::MAX_AETHER_PHONE_DETAIL_BYTES));
            }
            "last_saved_photo_path" => {
                last_saved_photo_path = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, 260))
                    .filter(|s| !s.is_empty());
            }
            "saved_photo_ids" => {
                saved_photo_ids = parser
                    .parse_string_array_strict(128)?
                    .into_iter()
                    .map(|s| sanitize_phone_label(&s, velox_core::protocol::MAX_AETHER_ID_BYTES))
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "updated_unix" => updated_unix = parser.parse_u64()?,
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    if !has_client_id {
        return None;
    }
    Some(PhoneDataStateIpc {
        client_id,
        device_name,
        sms_threads,
        sms_permission_missing,
        photos,
        photos_total_count,
        photos_permission_missing,
        contacts,
        contacts_permission_missing,
        last_sms_result: last_sms_ok.map(|ok| (ok, last_sms_detail.unwrap_or_default())),
        last_photo_status: last_photo_ok.map(|ok| (ok, last_photo_detail.unwrap_or_default())),
        last_saved_photo_path,
        saved_photo_ids,
        updated_unix,
    })
}

/// Atomically writes `phone_data_state.json` (`SYSTEM + Administrators` DACL, anti-reparse).
pub fn write_phone_data_state_ipc(dir: &Path, state: &PhoneDataStateIpc) -> Result<(), String> {
    let mut trimmed = state.clone();
    let mut json = serialize_phone_data_state_json(&trimmed);
    while json.len() > MAX_PHONE_DATA_STATE_IPC_BYTES && !trimmed.sms_threads.is_empty() {
        trimmed.sms_threads.pop();
        json = serialize_phone_data_state_json(&trimmed);
    }
    write_admin_only_file_atomic_bounded(
        dir,
        PHONE_DATA_STATE_FILENAME,
        &json,
        MAX_PHONE_DATA_STATE_IPC_BYTES,
    )
}

/// Reads and validates `phone_data_state.json` (bounded, anti-reparse).
pub fn read_phone_data_state_ipc(dir: &Path) -> Option<PhoneDataStateIpc> {
    let path = dir.join(PHONE_DATA_STATE_FILENAME);
    let raw = read_bounded_ipc_file(&path, MAX_PHONE_DATA_STATE_IPC_BYTES)?;
    let mut parser = JsonParser::new(&raw);
    let state = parse_phone_data_state_object(&mut parser)?;
    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(state)
}

/// Safely removes `phone_data_state.json` and clears cached thumbnails.
pub fn clear_phone_data_state_ipc(dir: &Path) {
    remove_ipc_file_safe(&dir.join(PHONE_DATA_STATE_FILENAME));
    clean_phone_thumbs_dir_safe(dir);
}

fn serialize_phone_data_req_json(req: &IpcPhoneDataRequest) -> Result<String, String> {
    use velox_core::protocol::{AetherPhoneDataPayload, AetherRemoteCaptureMode};
    let mut out = String::with_capacity(256);
    out.push('{');
    push_json_key(&mut out, "target_client_id", true);
    match req.target_client_id {
        Some(id) => out.push_str(&id.to_string()),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "request_id", false);
    push_json_str(&mut out, &req.data.request_id);
    push_json_key(&mut out, "timestamp_unix", false);
    out.push_str(&req.data.timestamp_unix.to_string());
    match &req.data.payload {
        AetherPhoneDataPayload::RequestSmsThreads { limit } => {
            push_json_key(&mut out, "kind", false);
            push_json_str(&mut out, "request_sms_threads");
            push_json_key(&mut out, "limit", false);
            out.push_str(&limit.to_string());
        }
        AetherPhoneDataPayload::SendSms { address, body } => {
            push_json_key(&mut out, "kind", false);
            push_json_str(&mut out, "send_sms");
            push_json_key(&mut out, "address", false);
            push_json_str(&mut out, address);
            push_json_key(&mut out, "body", false);
            push_json_str(&mut out, body);
        }
        AetherPhoneDataPayload::RequestPhotoList {
            album,
            offset,
            limit,
        } => {
            push_json_key(&mut out, "kind", false);
            push_json_str(&mut out, "request_photo_list");
            push_json_key(&mut out, "album", false);
            push_json_opt_str(&mut out, album.as_deref());
            push_json_key(&mut out, "offset", false);
            out.push_str(&offset.to_string());
            push_json_key(&mut out, "limit", false);
            out.push_str(&limit.to_string());
        }
        AetherPhoneDataPayload::RequestPhotoFull { photo_id } => {
            push_json_key(&mut out, "kind", false);
            push_json_str(&mut out, "request_photo_full");
            push_json_key(&mut out, "photo_id", false);
            push_json_str(&mut out, photo_id);
        }
        AetherPhoneDataPayload::RequestContacts { query, limit } => {
            push_json_key(&mut out, "kind", false);
            push_json_str(&mut out, "request_contacts");
            push_json_key(&mut out, "query", false);
            push_json_str(&mut out, query);
            push_json_key(&mut out, "limit", false);
            out.push_str(&limit.to_string());
        }
        AetherPhoneDataPayload::DialPhone { phone_number } => {
            push_json_key(&mut out, "kind", false);
            push_json_str(&mut out, "dial_phone");
            push_json_key(&mut out, "phone_number", false);
            push_json_str(&mut out, phone_number);
        }
        AetherPhoneDataPayload::TakeRemotePhoto { mode } => {
            push_json_key(&mut out, "kind", false);
            push_json_str(&mut out, "take_remote_photo");
            push_json_key(&mut out, "mode", false);
            push_json_str(
                &mut out,
                match mode {
                    AetherRemoteCaptureMode::Photo => "photo",
                    AetherRemoteCaptureMode::DocumentScan => "document_scan",
                },
            );
        }
        _ => {
            return Err("unsupported Dashboard-to-Host PhoneDataV2 payload".to_owned());
        }
    }
    out.push('}');
    Ok(out)
}

fn parse_phone_data_req_object(parser: &mut JsonParser<'_>) -> Option<IpcPhoneDataRequest> {
    use velox_core::protocol::{AetherPhoneData, AetherPhoneDataPayload, AetherRemoteCaptureMode};
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }
    let mut target_client_id: Option<u64> = None;
    let mut request_id = String::new();
    let mut timestamp_unix = 0u64;
    let mut kind: Option<String> = None;
    let mut limit: Option<u8> = None;
    let mut offset: u32 = 0;
    let mut address: Option<String> = None;
    let mut body: Option<String> = None;
    let mut album: Option<String> = None;
    let mut photo_id: Option<String> = None;
    let mut query: String = String::new();
    let mut phone_number: Option<String> = None;
    let mut mode: Option<AetherRemoteCaptureMode> = None;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "target_client_id" => target_client_id = parser.parse_opt_u64()?,
            "request_id" => request_id = parser.parse_string()?,
            "timestamp_unix" => timestamp_unix = parser.parse_u64()?,
            "kind" => kind = Some(parser.parse_string()?),
            "limit" => {
                let v = parser.parse_u64()?;
                if v > u8::MAX as u64 {
                    return None;
                }
                limit = Some(v as u8);
            }
            "offset" => offset = parser.parse_u64()?.min(u32::MAX as u64) as u32,
            "address" => address = Some(parser.parse_string()?),
            "body" => body = Some(parser.parse_string()?),
            "album" => album = parser.parse_opt_string()?,
            "photo_id" => photo_id = Some(parser.parse_string()?),
            "query" => query = parser.parse_string()?,
            "phone_number" => phone_number = Some(parser.parse_string()?),
            "mode" => {
                mode = match parser.parse_string()?.as_str() {
                    "photo" => Some(AetherRemoteCaptureMode::Photo),
                    "document_scan" => Some(AetherRemoteCaptureMode::DocumentScan),
                    _ => return None,
                };
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    let payload = match kind?.as_str() {
        "request_sms_threads" => AetherPhoneDataPayload::RequestSmsThreads { limit: limit? },
        "send_sms" => AetherPhoneDataPayload::SendSms {
            address: address?,
            body: body?,
        },
        "request_photo_list" => AetherPhoneDataPayload::RequestPhotoList {
            album,
            offset,
            limit: limit?,
        },
        "request_photo_full" => AetherPhoneDataPayload::RequestPhotoFull {
            photo_id: photo_id?,
        },
        "request_contacts" => AetherPhoneDataPayload::RequestContacts {
            query,
            limit: limit?,
        },
        "dial_phone" => AetherPhoneDataPayload::DialPhone {
            phone_number: phone_number?,
        },
        "take_remote_photo" => AetherPhoneDataPayload::TakeRemotePhoto { mode: mode? },
        _ => return None,
    };
    let data = AetherPhoneData {
        schema_version: velox_core::AETHER_CONTROL_SCHEMA_VERSION,
        request_id,
        payload,
        timestamp_unix,
    };
    data.validate().ok()?;
    Some(IpcPhoneDataRequest {
        target_client_id,
        data,
    })
}

/// Validates, atomically writes `phone_data_req.json` (`SYSTEM + Administrators` DACL),
/// and signals `PHONE_DATA_REQ_EVENT`.
pub fn write_phone_data_request(dir: &Path, req: &IpcPhoneDataRequest) -> Result<(), String> {
    req.data
        .validate()
        .map_err(|e| format!("invalid PhoneDataV2 request: {e}"))?;
    let json = serialize_phone_data_req_json(req)?;
    write_admin_only_file_atomic_bounded(
        dir,
        PHONE_DATA_REQ_FILENAME,
        &json,
        MAX_PHONE_DATA_REQ_IPC_BYTES,
    )?;
    IN_PROCESS_PHONE_DATA_REQ_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(PHONE_DATA_REQ_EVENT);
    Ok(())
}

/// Reads and atomically consumes `phone_data_req.json`.
pub fn take_phone_data_request(dir: &Path) -> Option<IpcPhoneDataRequest> {
    let raw = claim_and_read_bounded_ipc_file(
        dir,
        PHONE_DATA_REQ_FILENAME,
        MAX_PHONE_DATA_REQ_IPC_BYTES,
    )?;
    let mut parser = JsonParser::new(&raw);
    let req = parse_phone_data_req_object(&mut parser)?;
    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(req)
}

pub(crate) fn poll_phone_data_req_event() -> bool {
    let local = IN_PROCESS_PHONE_DATA_REQ_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(PHONE_DATA_REQ_EVENT);
    local || kernel
}

// ============================================================================
// v0.26.0 — Lock-Free Webcam Shared-Memory Seqlock, CompanionV3 IPC & App Icons
// ============================================================================

/// Writes a validated JPEG frame into an 8-byte-aligned shared-memory buffer using a lock-free
/// seqlock (`seq` odd during write, even `> 0` on commit) with atomic byte/word operations so
/// concurrent cross-process readers never observe UB or torn frames.
///
/// # Safety
/// `base_ptr` must be valid for atomic reads and writes of `capacity` bytes and aligned to at
/// least `align_of::<WebcamShmHeader>()` (`8` bytes).
pub unsafe fn seqlock_write_webcam_frame(
    base_ptr: *mut u8,
    capacity: usize,
    jpeg_bytes: &[u8],
    rotation_deg: u16,
    flags: u16,
    ts_ms: u64,
) -> Result<u32, String> {
    const _: () = assert!(std::mem::size_of::<WebcamShmHeader>() == WEBCAM_SHM_HEADER_BYTES);
    if base_ptr.is_null() {
        return Err("webcam SHM pointer is null".to_owned());
    }
    if !(base_ptr as usize).is_multiple_of(std::mem::align_of::<WebcamShmHeader>()) {
        return Err("webcam SHM pointer is not 8-byte aligned".to_owned());
    }
    if capacity < WEBCAM_SHM_HEADER_BYTES + WEBCAM_SHM_MAX_JPEG_BYTES {
        return Err(format!(
            "webcam SHM capacity {capacity} smaller than required {}",
            WEBCAM_SHM_HEADER_BYTES + WEBCAM_SHM_MAX_JPEG_BYTES
        ));
    }
    if jpeg_bytes.len() < 4 || jpeg_bytes.len() > WEBCAM_SHM_MAX_JPEG_BYTES {
        return Err(format!(
            "webcam JPEG size {} out of range 4..={WEBCAM_SHM_MAX_JPEG_BYTES}",
            jpeg_bytes.len()
        ));
    }
    if jpeg_bytes[0] != 0xFF || jpeg_bytes[1] != 0xD8 {
        return Err("invalid webcam JPEG SOI header (expected 0xFFD8)".to_owned());
    }

    let header = &*(base_ptr as *const WebcamShmHeader);
    let prev = header.seq.load(Ordering::Acquire);
    let mut odd_seq = if (prev & 1) == 0 {
        prev.wrapping_add(1)
    } else {
        prev.wrapping_add(2)
    };
    if odd_seq.wrapping_add(1) == 0 {
        odd_seq = 1;
    }

    // 1. Mark writer active (odd sequence) before mutating metadata or JPEG payload.
    header.seq.store(odd_seq, Ordering::Release);
    std::sync::atomic::fence(Ordering::SeqCst);

    // 2. Store frame metadata and copy JPEG bytes via aligned `AtomicU64` + tail `AtomicU8`.
    header
        .jpeg_len
        .store(jpeg_bytes.len() as u32, Ordering::Relaxed);
    header
        .rotation_deg
        .store(rotation_deg % 360, Ordering::Relaxed);
    header.flags.store(flags, Ordering::Relaxed);
    header.ts_ms.store(ts_ms, Ordering::Relaxed);

    let payload_ptr = base_ptr.add(WEBCAM_SHM_HEADER_BYTES);
    let word_count = jpeg_bytes.len() / 8;
    let words_dst = payload_ptr as *const AtomicU64;
    for i in 0..word_count {
        let off = i * 8;
        let word = u64::from_ne_bytes([
            jpeg_bytes[off],
            jpeg_bytes[off + 1],
            jpeg_bytes[off + 2],
            jpeg_bytes[off + 3],
            jpeg_bytes[off + 4],
            jpeg_bytes[off + 5],
            jpeg_bytes[off + 6],
            jpeg_bytes[off + 7],
        ]);
        (*words_dst.add(i)).store(word, Ordering::Relaxed);
    }
    let tail_start = word_count * 8;
    let bytes_dst = payload_ptr as *const AtomicU8;
    for (idx, &b) in jpeg_bytes[tail_start..].iter().enumerate() {
        (*bytes_dst.add(tail_start + idx)).store(b, Ordering::Relaxed);
    }

    // 3. Commit frame with even sequence `> 0`.
    let committed_seq = odd_seq.wrapping_add(1);
    header.seq.store(committed_seq, Ordering::Release);
    Ok(committed_seq)
}

/// Reads the latest committed JPEG frame from an 8-byte-aligned `VeloxWebcamShm` buffer if its
/// sequence differs from `last_seen_seq`, retrying up to 4 times if a concurrent write is in
/// flight so torn reads are mathematically impossible.
///
/// # Safety
/// `base_ptr` must be valid for atomic reads of `capacity` bytes and aligned to `8` bytes.
pub unsafe fn seqlock_read_webcam_frame(
    base_ptr: *const u8,
    capacity: usize,
    last_seen_seq: u32,
) -> Option<WebcamShmFrame> {
    if base_ptr.is_null()
        || !(base_ptr as usize).is_multiple_of(std::mem::align_of::<WebcamShmHeader>())
        || capacity < WEBCAM_SHM_HEADER_BYTES + 4
    {
        return None;
    }
    let header = &*(base_ptr as *const WebcamShmHeader);
    let payload_ptr = base_ptr.add(WEBCAM_SHM_HEADER_BYTES);

    for _attempt in 0..4 {
        let seq1 = header.seq.load(Ordering::Acquire);
        if seq1 == 0 || seq1 == last_seen_seq {
            return None;
        }
        if (seq1 & 1) != 0 {
            std::hint::spin_loop();
            continue;
        }

        let len = header.jpeg_len.load(Ordering::Relaxed) as usize;
        let rotation_deg = header.rotation_deg.load(Ordering::Relaxed) % 360;
        let flags = header.flags.load(Ordering::Relaxed);
        let ts_ms = header.ts_ms.load(Ordering::Relaxed);

        if !(4..=WEBCAM_SHM_MAX_JPEG_BYTES).contains(&len)
            || WEBCAM_SHM_HEADER_BYTES.saturating_add(len) > capacity
        {
            return None;
        }

        let mut buf = vec![0u8; len];
        let word_count = len / 8;
        let words_src = payload_ptr as *const AtomicU64;
        for i in 0..word_count {
            let word = (*words_src.add(i)).load(Ordering::Relaxed).to_ne_bytes();
            let off = i * 8;
            buf[off..off + 8].copy_from_slice(&word);
        }
        let tail_start = word_count * 8;
        let bytes_src = payload_ptr as *const AtomicU8;
        for (i, dst) in buf.iter_mut().enumerate().take(len).skip(tail_start) {
            *dst = (*bytes_src.add(i)).load(Ordering::Relaxed);
        }

        std::sync::atomic::fence(Ordering::Acquire);
        let seq2 = header.seq.load(Ordering::Acquire);
        if seq1 == seq2 && buf[0] == 0xFF && buf[1] == 0xD8 {
            return Some(WebcamShmFrame {
                seq: seq1,
                rotation_deg,
                flags,
                ts_ms,
                jpeg_bytes: buf,
            });
        }
        std::hint::spin_loop();
    }
    None
}

/// Persistent writer handle to `Global\VeloxWebcamShm` (with `Local\VeloxWebcamShm` fallback)
/// and its paired `Global\VeloxWebcamFrame` (`Local\` fallback) auto-reset event.
pub struct WebcamShmPublisher {
    #[cfg(windows)]
    inner: win::WinWebcamShmPublisher,
}

impl WebcamShmPublisher {
    /// Creates or opens the `512 KiB` shared-memory slot and auto-reset frame wake event.
    pub fn open_or_create() -> Result<Self, String> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: win::WinWebcamShmPublisher::open_or_create()?,
            })
        }
        #[cfg(not(windows))]
        {
            Err("VeloxWebcamShm is only supported on Windows".to_owned())
        }
    }

    /// Commits a JPEG frame into shared memory via the lock-free seqlock and signals
    /// `Global\VeloxWebcamFrame` (`Local\` fallback) with zero disk I/O.
    pub fn publish_frame(
        &self,
        jpeg_bytes: &[u8],
        rotation_deg: u16,
        mirror_hint: bool,
        ts_ms: u64,
    ) -> Result<u32, String> {
        #[cfg(windows)]
        {
            let flags = if mirror_hint {
                WEBCAM_SHM_FLAG_MIRROR_HINT
            } else {
                0
            };
            self.inner
                .publish_frame(jpeg_bytes, rotation_deg, flags, ts_ms)
        }
        #[cfg(not(windows))]
        {
            let _ = (jpeg_bytes, rotation_deg, mirror_hint, ts_ms);
            Err("VeloxWebcamShm is only supported on Windows".to_owned())
        }
    }
}

/// Reader handle attached to `Global\VeloxWebcamShm` (or `Local\VeloxWebcamShm` fallback).
pub struct WebcamShmSubscriber {
    #[cfg(windows)]
    inner: Option<win::WinWebcamShmSubscriber>,
    last_seq: u32,
}

impl Default for WebcamShmSubscriber {
    fn default() -> Self {
        Self::new()
    }
}

impl WebcamShmSubscriber {
    pub const fn new() -> Self {
        Self {
            #[cfg(windows)]
            inner: None,
            last_seq: 0,
        }
    }

    /// Reads the newest committed JPEG frame if a fresh sequence has been published since the
    /// previous read. Lazily attaches to `Global\VeloxWebcamShm` / `Local\VeloxWebcamShm`.
    pub fn read_latest_frame(&mut self) -> Option<WebcamShmFrame> {
        #[cfg(windows)]
        {
            if self.inner.is_none() {
                self.inner = win::WinWebcamShmSubscriber::open_existing();
            }
            let sub = self.inner.as_ref()?;
            let frame = sub.read_latest(self.last_seq)?;
            self.last_seq = frame.seq;
            Some(frame)
        }
        #[cfg(not(windows))]
        {
            let _ = self.last_seq;
            None
        }
    }
}

/// Blocks up to `timeout_ms` waiting on `Global\VeloxWebcamFrame` / `Local\VeloxWebcamFrame`
/// without polling timers (`0%` CPU while idle). Returns `true` when a frame event fired.
#[cfg(windows)]
pub fn wait_for_webcam_frame_event(stop_flag: &AtomicBool, timeout_ms: u32) -> bool {
    win::wait_for_webcam_frame_event(stop_flag, timeout_ms)
}

#[cfg(not(windows))]
fn companion_v3_cmd_fallback_mutex() -> &'static std::sync::Mutex<()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

fn is_valid_companion_pkg_name_for_ipc(pkg: &str) -> bool {
    !pkg.is_empty()
        && pkg.len() <= velox_core::protocol::MAX_AETHER_PACKAGE_NAME_BYTES
        && !pkg.starts_with('.')
        && !pkg.ends_with('.')
        && !pkg.contains("..")
        && pkg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
}

fn serialize_companion_v3_cmd_envelope(env: &IpcCompanionV3CmdEnvelope) -> Result<String, String> {
    use velox_core::protocol::AetherCallControlAction;
    let mut out = String::with_capacity(192);
    out.push('{');
    push_json_key(&mut out, "target_client_id", true);
    match env.target_client_id {
        Some(cid) => out.push_str(&cid.to_string()),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "timestamp_unix", false);
    out.push_str(&env.timestamp_unix.to_string());
    push_json_key(&mut out, "kind", false);
    match &env.command {
        IpcCompanionV3Command::SetGamepadMode { enabled } => {
            push_json_str(&mut out, "set_gamepad_mode");
            push_json_key(&mut out, "enabled", false);
            out.push_str(if *enabled { "true" } else { "false" });
        }
        IpcCompanionV3Command::InstallVigemDriver => {
            push_json_str(&mut out, "install_vigem_driver");
        }
        IpcCompanionV3Command::SetWebcamMode {
            enabled,
            front_camera,
        } => {
            push_json_str(&mut out, "set_webcam_mode");
            push_json_key(&mut out, "enabled", false);
            out.push_str(if *enabled { "true" } else { "false" });
            push_json_key(&mut out, "front_camera", false);
            out.push_str(if *front_camera { "true" } else { "false" });
        }
        IpcCompanionV3Command::CallControl { action } => {
            push_json_str(&mut out, "call_control");
            push_json_key(&mut out, "action", false);
            let act_str = match action {
                AetherCallControlAction::Answer => "answer",
                AetherCallControlAction::Reject => "reject",
                AetherCallControlAction::SilenceRinger => "silence_ringer",
            };
            push_json_str(&mut out, act_str);
        }
        IpcCompanionV3Command::RequestPhoneApps => {
            push_json_str(&mut out, "request_phone_apps");
        }
        IpcCompanionV3Command::LaunchPhoneApp { package_name } => {
            if !is_valid_companion_pkg_name_for_ipc(package_name) {
                return Err("invalid package_name in LaunchPhoneApp IPC command".to_owned());
            }
            push_json_str(&mut out, "launch_phone_app");
            push_json_key(&mut out, "package_name", false);
            push_json_str(&mut out, package_name);
        }
        IpcCompanionV3Command::RequestBiometricVerify { reason } => {
            let clean_reason = sanitize_phone_label(reason, 96);
            if clean_reason.is_empty() {
                return Err("biometric verification reason cannot be empty".to_owned());
            }
            push_json_str(&mut out, "request_biometric_verify");
            push_json_key(&mut out, "reason", false);
            push_json_str(&mut out, &clean_reason);
        }
        IpcCompanionV3Command::TriggerVeloxDriveSync => {
            push_json_str(&mut out, "trigger_velox_drive_sync");
        }
    }
    out.push('}');
    Ok(out)
}

fn serialize_companion_v3_cmd_queue(queue: &[IpcCompanionV3CmdEnvelope]) -> Result<String, String> {
    let mut out = String::with_capacity(256);
    out.push_str("{\"commands\":[");
    for (idx, item) in queue.iter().take(MAX_COMPANION_V3_CMD_QUEUE).enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&serialize_companion_v3_cmd_envelope(item)?);
    }
    out.push_str("]}");
    Ok(out)
}

fn parse_companion_v3_cmd_envelope(parser: &mut JsonParser<'_>) -> Option<IpcCompanionV3CmdEnvelope> {
    use velox_core::protocol::AetherCallControlAction;
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        parser.pos += 1;
        return None;
    }

    let mut target_client_id: Option<u64> = None;
    let mut timestamp_unix = 0u64;
    let mut kind: Option<String> = None;
    let mut enabled: Option<bool> = None;
    let mut front_camera = false;
    let mut action_str: Option<String> = None;
    let mut package_name: Option<String> = None;
    let mut reason: Option<String> = None;

    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "target_client_id" => target_client_id = parser.parse_opt_u64()?,
            "timestamp_unix" => timestamp_unix = parser.parse_u64()?,
            "kind" => kind = Some(parser.parse_string()?),
            "enabled" => enabled = Some(parser.parse_bool()?),
            "front_camera" => front_camera = parser.parse_bool()?,
            "action" => action_str = Some(parser.parse_string()?),
            "package_name" => package_name = Some(parser.parse_string()?),
            "reason" => reason = Some(parser.parse_string()?),
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }

    let command = match kind?.as_str() {
        "set_gamepad_mode" => IpcCompanionV3Command::SetGamepadMode { enabled: enabled? },
        "install_vigem_driver" => IpcCompanionV3Command::InstallVigemDriver,
        "set_webcam_mode" => IpcCompanionV3Command::SetWebcamMode {
            enabled: enabled?,
            front_camera,
        },
        "call_control" => {
            let action = match action_str?.as_str() {
                "answer" => AetherCallControlAction::Answer,
                "reject" => AetherCallControlAction::Reject,
                "silence_ringer" => AetherCallControlAction::SilenceRinger,
                _ => return None,
            };
            IpcCompanionV3Command::CallControl { action }
        }
        "request_phone_apps" => IpcCompanionV3Command::RequestPhoneApps,
        "launch_phone_app" => {
            let pkg = package_name?;
            if !is_valid_companion_pkg_name_for_ipc(&pkg) {
                return None;
            }
            IpcCompanionV3Command::LaunchPhoneApp { package_name: pkg }
        }
        "request_biometric_verify" => {
            let clean = sanitize_phone_label(&reason?, 96);
            if clean.is_empty() {
                return None;
            }
            IpcCompanionV3Command::RequestBiometricVerify { reason: clean }
        }
        "trigger_velox_drive_sync" => IpcCompanionV3Command::TriggerVeloxDriveSync,
        _ => return None,
    };

    Some(IpcCompanionV3CmdEnvelope {
        target_client_id,
        command,
        timestamp_unix,
    })
}

fn parse_companion_v3_cmd_queue(raw: &str) -> Option<Vec<IpcCompanionV3CmdEnvelope>> {
    let mut parser = JsonParser::new(raw);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    let mut commands = Vec::new();
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return Some(commands);
    }
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        if key == "commands" {
            parser.expect_byte(b'[')?;
            parser.skip_ws();
            if parser.peek_byte() == Some(b']') {
                parser.pos += 1;
            } else {
                loop {
                    let env = parse_companion_v3_cmd_envelope(&mut parser)?;
                    if commands.len() < MAX_COMPANION_V3_CMD_QUEUE {
                        commands.push(env);
                    }
                    parser.skip_ws();
                    match parser.peek_byte()? {
                        b',' => parser.pos += 1,
                        b']' => {
                            parser.pos += 1;
                            break;
                        }
                        _ => return None,
                    }
                }
            }
        } else {
            parser.skip_value(0)?;
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(commands)
}

const EMPTY_COMPANION_V3_CMD_JSON: &str = "{\"commands\":[]}";

/// Pre-creates `<dir>\companion_v3_cmd.json` (`{"commands":[]}`) in-place with DACL
/// `"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)"` so non-admin Interactive Users (`IU`) can
/// enqueue and Host (`SYSTEM`/Admin) can drain commands in-place under `Global\VeloxCompanionV3CmdLock`
/// without ever making `C:\ProgramData\Velox` itself writable by `IU`.
pub fn ensure_companion_v3_cmd_file_initialized(dir: &Path) -> Result<(), String> {
    if is_symlink_or_reparse_path(dir) {
        return Err("refusing to initialize companion_v3_cmd.json in reparse directory".to_owned());
    }
    #[cfg(windows)]
    {
        let _guard = win::acquire_companion_v3_cmd_lock();
        win::ensure_companion_v3_cmd_file_initialized_in_place(dir)
    }
    #[cfg(not(windows))]
    {
        let _guard = companion_v3_cmd_fallback_mutex()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let path = dir.join(COMPANION_V3_CMD_FILENAME);
        if !path.exists() {
            std::fs::write(&path, EMPTY_COMPANION_V3_CMD_JSON).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// Appends a validated `CompanionV3` command into `companion_v3_cmd.json` in-place under
/// `Global\VeloxCompanionV3CmdLock` (`"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)"`, bounded FIFO
/// queue up to 16 commands, zero unlink/rename) and signals `Global\VeloxCompanionV3Cmd`.
pub fn enqueue_companion_v3_command(
    dir: &Path,
    target_client_id: Option<u64>,
    command: IpcCompanionV3Command,
) -> Result<(), String> {
    let timestamp_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let envelope = IpcCompanionV3CmdEnvelope {
        target_client_id,
        command,
        timestamp_unix,
    };
    // Validate serialization upfront before touching existing queue file.
    let _ = serialize_companion_v3_cmd_envelope(&envelope)?;
    if is_symlink_or_reparse_path(dir) {
        return Err("refusing to access companion_v3_cmd.json in reparse directory".to_owned());
    }

    #[cfg(windows)]
    {
        let _guard = win::acquire_companion_v3_cmd_lock();
        win::update_companion_v3_cmd_file_in_place(dir, true, |raw| {
            let mut queue = parse_companion_v3_cmd_queue(raw).unwrap_or_default();
            if queue.len() >= MAX_COMPANION_V3_CMD_QUEUE {
                let drop_n = queue.len() + 1 - MAX_COMPANION_V3_CMD_QUEUE;
                queue.drain(0..drop_n);
            }
            queue.push(envelope);
            let json = serialize_companion_v3_cmd_queue(&queue)?;
            if json.len() > MAX_COMPANION_V3_CMD_IPC_BYTES {
                return Err(format!(
                    "companion_v3_cmd.json exceeds {MAX_COMPANION_V3_CMD_IPC_BYTES} bytes"
                ));
            }
            Ok((Some(json), ()))
        })?;
        IN_PROCESS_COMPANION_V3_CMD_SIGNAL.store(true, Ordering::Release);
        win::signal_companion_v3_cmd_event();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _guard = companion_v3_cmd_fallback_mutex()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let existing_path = dir.join(COMPANION_V3_CMD_FILENAME);
        let mut queue = read_bounded_ipc_file(&existing_path, MAX_COMPANION_V3_CMD_IPC_BYTES)
            .and_then(|raw| parse_companion_v3_cmd_queue(&raw))
            .unwrap_or_default();
        if queue.len() >= MAX_COMPANION_V3_CMD_QUEUE {
            let drop_n = queue.len() + 1 - MAX_COMPANION_V3_CMD_QUEUE;
            queue.drain(0..drop_n);
        }
        queue.push(envelope);
        let json = serialize_companion_v3_cmd_queue(&queue)?;
        if json.len() > MAX_COMPANION_V3_CMD_IPC_BYTES {
            return Err("companion_v3_cmd.json exceeds max size".to_owned());
        }
        std::fs::write(&existing_path, json.as_bytes()).map_err(|e| e.to_string())?;
        IN_PROCESS_COMPANION_V3_CMD_SIGNAL.store(true, Ordering::Release);
        Ok(())
    }
}

/// Atomically drains all queued `CompanionV3` commands from `companion_v3_cmd.json` in-place
/// (truncating back to `{"commands":[]}` without unlinking so its `GRGW` DACL persists).
pub fn take_companion_v3_commands(dir: &Path) -> Vec<IpcCompanionV3CmdEnvelope> {
    if is_symlink_or_reparse_path(dir) {
        return Vec::new();
    }
    #[cfg(windows)]
    {
        let _guard = win::acquire_companion_v3_cmd_lock();
        win::update_companion_v3_cmd_file_in_place(dir, false, |raw| {
            let cmds = parse_companion_v3_cmd_queue(raw).unwrap_or_default();
            let needs_reset = !cmds.is_empty() || raw.trim() != EMPTY_COMPANION_V3_CMD_JSON;
            let replacement = needs_reset.then(|| EMPTY_COMPANION_V3_CMD_JSON.to_owned());
            Ok((replacement, cmds))
        })
        .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        let _guard = companion_v3_cmd_fallback_mutex()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let path = dir.join(COMPANION_V3_CMD_FILENAME);
        let Some(raw) = read_bounded_ipc_file(&path, MAX_COMPANION_V3_CMD_IPC_BYTES) else {
            return Vec::new();
        };
        let cmds = parse_companion_v3_cmd_queue(&raw).unwrap_or_default();
        let _ = std::fs::write(&path, EMPTY_COMPANION_V3_CMD_JSON.as_bytes());
        cmds
    }
}

pub(crate) fn poll_companion_v3_cmd_event() -> bool {
    let local = IN_PROCESS_COMPANION_V3_CMD_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel_global = poll_existing_admin_event(COMPANION_V3_CMD_EVENT);
    let kernel_local = poll_existing_admin_event(COMPANION_V3_CMD_EVENT_LOCAL);
    local || kernel_global || kernel_local
}

fn serialize_companion_v3_state_json(state: &CompanionV3StateIpc) -> String {
    let mut out = String::with_capacity(1024);
    out.push('{');
    push_json_key(&mut out, "vigem_available", true);
    out.push_str(if state.vigem_available { "true" } else { "false" });
    push_json_key(&mut out, "vigem_installing", false);
    out.push_str(if state.vigem_installing { "true" } else { "false" });
    push_json_key(&mut out, "gamepad_plugged", false);
    out.push_str(if state.gamepad_plugged { "true" } else { "false" });
    push_json_key(&mut out, "gamepad_mode_active", false);
    out.push_str(if state.gamepad_mode_active { "true" } else { "false" });
    push_json_key(&mut out, "last_gamepad_status", false);
    match &state.last_gamepad_status {
        Some(s) => push_json_str(&mut out, &sanitize_phone_label(s, 160)),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "webcam_active", false);
    out.push_str(if state.webcam_active { "true" } else { "false" });
    push_json_key(&mut out, "webcam_front", false);
    out.push_str(if state.webcam_front { "true" } else { "false" });
    push_json_key(&mut out, "virtual_display_installed", false);
    out.push_str(if state.virtual_display_installed {
        "true"
    } else {
        "false"
    });
    push_json_key(&mut out, "virtual_display_active", false);
    out.push_str(if state.virtual_display_active {
        "true"
    } else {
        "false"
    });
    push_json_key(&mut out, "phone_apps", false);
    out.push('[');
    let mut written_apps = 0usize;
    for app in state
        .phone_apps
        .iter()
        .take(velox_core::protocol::MAX_PHONE_APPS_LIST)
    {
        if !is_valid_companion_pkg_name_for_ipc(&app.package_name) {
            continue;
        }
        let clean_label = sanitize_phone_label(
            &app.label,
            velox_core::protocol::MAX_AETHER_APP_NAME_BYTES,
        );
        if clean_label.is_empty() {
            continue;
        }
        if written_apps > 0 {
            out.push(',');
        }
        out.push('{');
        push_json_key(&mut out, "package_name", true);
        push_json_str(&mut out, &app.package_name);
        push_json_key(&mut out, "label", false);
        push_json_str(&mut out, &clean_label);
        out.push('}');
        written_apps += 1;
    }
    out.push(']');
    push_json_key(&mut out, "biometric_status", false);
    match &state.biometric_status {
        Some(s) => push_json_str(&mut out, &sanitize_phone_label(s, 160)),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "drive_last_sync_unix", false);
    match state.drive_last_sync_unix {
        Some(ts) => out.push_str(&ts.to_string()),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "drive_synced_files", false);
    out.push_str(&state.drive_synced_files.to_string());
    push_json_key(&mut out, "drive_status", false);
    match &state.drive_status {
        Some(s) => push_json_str(&mut out, &sanitize_phone_label(s, 180)),
        None => out.push_str("null"),
    }
    push_json_key(&mut out, "near_lock_trigger_seq", false);
    out.push_str(&state.near_lock_trigger_seq.to_string());
    push_json_key(&mut out, "updated_unix", false);
    out.push_str(&state.updated_unix.to_string());
    out.push('}');
    out
}

fn parse_phone_app_entry_object(
    parser: &mut JsonParser<'_>,
) -> Option<velox_core::protocol::AetherPhoneAppEntry> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        parser.pos += 1;
        return None;
    }
    let mut package_name = String::new();
    let mut label = String::new();
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "package_name" => package_name = parser.parse_string()?,
            "label" => {
                label = sanitize_phone_label(
                    &parser.parse_string()?,
                    velox_core::protocol::MAX_AETHER_APP_NAME_BYTES,
                );
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    if !is_valid_companion_pkg_name_for_ipc(&package_name) || label.is_empty() {
        return None;
    }
    Some(velox_core::protocol::AetherPhoneAppEntry {
        package_name,
        label,
    })
}

fn parse_companion_v3_state_object(parser: &mut JsonParser<'_>) -> Option<CompanionV3StateIpc> {
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    let mut state = CompanionV3StateIpc::default();
    if parser.peek_byte() == Some(b'}') {
        parser.pos += 1;
        return Some(state);
    }
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "vigem_available" => state.vigem_available = parser.parse_bool()?,
            "vigem_installing" => state.vigem_installing = parser.parse_bool()?,
            "gamepad_plugged" => state.gamepad_plugged = parser.parse_bool()?,
            "gamepad_mode_active" => state.gamepad_mode_active = parser.parse_bool()?,
            "last_gamepad_status" => {
                state.last_gamepad_status = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, 160))
                    .filter(|s| !s.is_empty());
            }
            "webcam_active" => state.webcam_active = parser.parse_bool()?,
            "webcam_front" => state.webcam_front = parser.parse_bool()?,
            "virtual_display_installed" => {
                state.virtual_display_installed = parser.parse_bool()?;
            }
            "virtual_display_active" => state.virtual_display_active = parser.parse_bool()?,
            "phone_apps" => {
                parser.expect_byte(b'[')?;
                parser.skip_ws();
                if parser.peek_byte() == Some(b']') {
                    parser.pos += 1;
                } else {
                    loop {
                        let app = parse_phone_app_entry_object(parser)?;
                        if state.phone_apps.len() < velox_core::protocol::MAX_PHONE_APPS_LIST {
                            state.phone_apps.push(app);
                        }
                        parser.skip_ws();
                        match parser.peek_byte()? {
                            b',' => parser.pos += 1,
                            b']' => {
                                parser.pos += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                }
            }
            "biometric_status" => {
                state.biometric_status = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, 160))
                    .filter(|s| !s.is_empty());
            }
            "drive_last_sync_unix" => state.drive_last_sync_unix = parser.parse_opt_u64()?,
            "drive_synced_files" => {
                state.drive_synced_files = parser.parse_u64()?.min(u32::MAX as u64) as u32;
            }
            "drive_status" => {
                state.drive_status = parser
                    .parse_opt_string()?
                    .map(|s| sanitize_phone_label(&s, 180))
                    .filter(|s| !s.is_empty());
            }
            "near_lock_trigger_seq" => state.near_lock_trigger_seq = parser.parse_u64()?,
            "updated_unix" => state.updated_unix = parser.parse_u64()?,
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    Some(state)
}

/// Atomically writes `companion_v3_state.json` with read-only Interactive User access
/// (`"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;IU)"`) and signals `Global\VeloxCompanionV3State`
/// (`Local\` fallback).
pub fn write_companion_v3_state_ipc(
    dir: &Path,
    state: &CompanionV3StateIpc,
) -> Result<(), String> {
    let json = serialize_companion_v3_state_json(state);
    if json.len() > MAX_COMPANION_V3_STATE_IPC_BYTES {
        return Err(format!(
            "companion_v3_state.json exceeds {MAX_COMPANION_V3_STATE_IPC_BYTES} bytes"
        ));
    }
    if is_symlink_or_reparse_path(dir) {
        return Err("refusing to write companion_v3_state.json into reparse directory".to_owned());
    }
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create companion_v3_state directory: {e}"))?;
    let target = dir.join(COMPANION_V3_STATE_FILENAME);
    if is_symlink_or_reparse_path(&target) {
        return Err("refusing to overwrite symlink/reparse companion_v3_state.json".to_owned());
    }

    let seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(
        "{COMPANION_V3_STATE_FILENAME}.tmp.{}.{seq}",
        std::process::id()
    ));
    {
        #[cfg(windows)]
        let mut f = win::create_companion_v3_state_temp_file(&tmp)?;
        #[cfg(not(windows))]
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("failed to create temp companion_v3_state file: {e}"))?;
        if let Err(err) = f.write_all(json.as_bytes()) {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("failed to write temp companion_v3_state file: {err}"));
        }
        if let Err(err) = f.sync_all() {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("failed to flush temp companion_v3_state file: {err}"));
        }
    }

    let mut renamed = false;
    let mut last_err = String::new();
    for attempt in 0..3 {
        if is_symlink_or_reparse_path(&target) {
            let _ = std::fs::remove_file(&tmp);
            return Err("refusing to rename over symlink/reparse companion_v3_state.json".to_owned());
        }
        match std::fs::rename(&tmp, &target) {
            Ok(()) => {
                renamed = true;
                break;
            }
            Err(err) if attempt < 2 => {
                last_err = err.to_string();
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                last_err = err.to_string();
            }
        }
    }
    if !renamed {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "failed to atomically replace {}: {last_err}",
            target.display()
        ));
    }

    #[cfg(windows)]
    win::enforce_companion_v3_state_file_dacl(&target);

    IN_PROCESS_COMPANION_V3_STATE_SIGNAL.store(true, Ordering::Release);
    #[cfg(windows)]
    win::signal_companion_v3_state_event();
    #[cfg(not(windows))]
    if !signal_existing_admin_event(COMPANION_V3_STATE_EVENT) {
        let _ = signal_existing_admin_event(COMPANION_V3_STATE_EVENT_LOCAL);
    }
    Ok(())
}

/// Reads and validates `companion_v3_state.json` without consuming it.
pub fn read_companion_v3_state_ipc(dir: &Path) -> Option<CompanionV3StateIpc> {
    let path = dir.join(COMPANION_V3_STATE_FILENAME);
    let raw = read_bounded_ipc_file(&path, MAX_COMPANION_V3_STATE_IPC_BYTES)?;
    let mut parser = JsonParser::new(&raw);
    let state = parse_companion_v3_state_object(&mut parser)?;
    parser.skip_ws();
    (parser.pos == parser.bytes.len()).then_some(state)
}

pub fn poll_companion_v3_state_event() -> bool {
    let local = IN_PROCESS_COMPANION_V3_STATE_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel_global = poll_existing_admin_event(COMPANION_V3_STATE_EVENT);
    let kernel_local = poll_existing_admin_event(COMPANION_V3_STATE_EVENT_LOCAL);
    local || kernel_global || kernel_local
}

/// Strict `[A-Za-z0-9._-]` filename sanitizer for cached Android app icon PNGs:
/// rejects empty strings, lengths `> 128`, leading/trailing dots, `..`, and Windows reserved
/// device stems (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`, `CLOCK$`, `CONIN$`, `CONOUT$`).
pub fn sanitize_phone_icon_filename(package_name: &str) -> Option<String> {
    const RESERVED_STEMS: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "CLOCK$", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3",
        "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5",
        "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if package_name.is_empty()
        || package_name.len() > velox_core::protocol::MAX_AETHER_PACKAGE_NAME_BYTES
        || package_name.starts_with('.')
        || package_name.ends_with('.')
        || package_name.contains("..")
        || !package_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return None;
    }
    let first_stem = package_name.split('.').next().unwrap_or(package_name);
    if RESERVED_STEMS
        .iter()
        .any(|&res| first_stem.eq_ignore_ascii_case(res))
    {
        return None;
    }
    let filename = format!("{package_name}.png");
    velox_core::file_sync::validate_single_name(&filename)
        .ok()
        .map(|_| filename)
}

/// Validates that `png_bytes` (`<= 24 KiB`) carries the exact 8-byte PNG signature
/// `\x89PNG\r\n\x1a\n` followed by a bounded `IHDR` chunk (`1..=256` width/height, blocking
/// decompression bombs). Returns `(width, height)`.
pub fn validate_phone_icon_png(png_bytes: &[u8]) -> Result<(u32, u32), String> {
    if png_bytes.len() < 33 {
        return Err("app icon PNG too small (< 33 bytes)".to_owned());
    }
    if png_bytes.len() > MAX_PHONE_ICON_PNG_BYTES {
        return Err(format!(
            "app icon PNG exceeds {MAX_PHONE_ICON_PNG_BYTES} bytes ({})",
            png_bytes.len()
        ));
    }
    if png_bytes[..8] != PNG_SIGNATURE_BYTES {
        return Err("invalid PNG 8-byte magic header".to_owned());
    }
    let ihdr_len = u32::from_be_bytes([png_bytes[8], png_bytes[9], png_bytes[10], png_bytes[11]]);
    if ihdr_len != 13 || &png_bytes[12..16] != b"IHDR" {
        return Err("invalid PNG IHDR header chunk".to_owned());
    }
    let width = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
    let height = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return Err(format!(
            "app icon PNG dimensions {width}x{height} out of allowed 1..=256 range"
        ));
    }
    Ok((width, height))
}

/// Returns the safe on-disk PNG path `<dir>\phone_icons\<sanitized_pkg>.png` iff it exists as a
/// regular non-reparse file `<= 24 KiB`.
pub fn phone_icon_cached_path(dir: &Path, package_name: &str) -> Option<PathBuf> {
    let safe_name = sanitize_phone_icon_filename(package_name)?;
    if is_symlink_or_reparse_path(dir) {
        return None;
    }
    let icons_dir = dir.join(PHONE_ICONS_DIRNAME);
    if !icons_dir.exists() || is_symlink_or_reparse_path(&icons_dir) || !icons_dir.is_dir() {
        return None;
    }
    let path = icons_dir.join(safe_name);
    if is_symlink_or_reparse_path(&path) {
        return None;
    }
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() || meta.len() < 33 || meta.len() > MAX_PHONE_ICON_PNG_BYTES as u64
    {
        return None;
    }
    Some(path)
}

/// Returns `true` iff `package_name` already has a validated cached PNG in `<dir>\phone_icons\`.
pub fn has_cached_phone_icon(dir: &Path, package_name: &str) -> bool {
    phone_icon_cached_path(dir, package_name).is_some()
}

/// Validates and atomically writes `<dir>\phone_icons\<sanitized_pkg>.png` (`<= 24 KiB`, 8-byte
/// PNG magic + bounded `IHDR`, anti-reparse open, capped at `120` files pruning oldest).
pub fn save_phone_app_icon_png(
    dir: &Path,
    package_name: &str,
    png_bytes: &[u8],
) -> Result<PathBuf, String> {
    let safe_name = sanitize_phone_icon_filename(package_name)
        .ok_or_else(|| "invalid Android package_name for icon cache".to_owned())?;
    let _ = validate_phone_icon_png(png_bytes)?;

    velox_core::file_sync::ensure_no_reparse_in_path_chain(dir)
        .map_err(|e| format!("unsafe config dir for phone_icons: {e}"))?;
    let icons_dir = dir.join(PHONE_ICONS_DIRNAME);
    if icons_dir.exists() {
        if is_symlink_or_reparse_path(&icons_dir) || !icons_dir.is_dir() {
            return Err("refusing to write into symlink/reparse phone_icons dir".to_owned());
        }
    } else {
        std::fs::create_dir_all(&icons_dir)
            .map_err(|e| format!("failed to create phone_icons dir: {e}"))?;
    }
    velox_core::file_sync::ensure_no_reparse_in_path_chain(&icons_dir)
        .map_err(|e| format!("unsafe phone_icons dir chain: {e}"))?;
    #[cfg(windows)]
    win::enforce_phone_icons_dir_dacl(&icons_dir);

    let target = icons_dir.join(&safe_name);
    if is_symlink_or_reparse_path(&target) {
        return Err("refusing to overwrite symlink/reparse icon file".to_owned());
    }

    let seq = LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = icons_dir.join(format!("{safe_name}.tmp.{}.{seq}", std::process::id()));
    {
        #[cfg(windows)]
        let mut f = win::create_phone_icon_temp_file(&tmp)?;
        #[cfg(not(windows))]
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("create temp icon failed: {e}"))?;
        f.write_all(png_bytes)
            .map_err(|e| format!("write temp icon failed: {e}"))?;
        let _ = f.sync_all();
    }
    if let Err(err) = std::fs::rename(&tmp, &target) {
        remove_ipc_file_safe(&tmp);
        return Err(format!("atomic rename icon failed: {err}"));
    }
    #[cfg(windows)]
    win::enforce_phone_icon_file_dacl(&target);

    // Enforce bounded cache size (<= MAX_PHONE_ICONS_CACHED = 120), pruning oldest `.png` files.
    if let Ok(entries) = std::fs::read_dir(&icons_dir) {
        let mut pngs: Vec<(SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.file_name().and_then(|n| n.to_str()) == Some(safe_name.as_str()) {
                    return None;
                }
                if is_symlink_or_reparse_path(&p) {
                    return None;
                }
                let meta = std::fs::symlink_metadata(&p).ok()?;
                if !meta.file_type().is_file() {
                    return None;
                }
                let name = p.file_name()?.to_str()?;
                if !name.ends_with(".png") {
                    return None;
                }
                Some((meta.modified().unwrap_or(UNIX_EPOCH), p))
            })
            .collect();
        if pngs.len() >= MAX_PHONE_ICONS_CACHED {
            pngs.sort_by_key(|(m, _)| *m);
            let remove_count = pngs.len().saturating_sub(MAX_PHONE_ICONS_CACHED - 1);
            for (_, stale_path) in pngs.into_iter().take(remove_count) {
                remove_ipc_file_safe(&stale_path);
            }
        }
    }

    Ok(target)
}

/// Atomically writes a sanitized non-secret Auto-OTP toast indicator (`otp_toast.json`).
/// NEVER stores the raw OTP digits.
pub fn write_otp_toast_ipc(dir: &Path, app_name: &str, timestamp_unix: u64) -> Result<(), String> {
    let clean_app = sanitize_phone_label(app_name, 64);
    let mut out = String::with_capacity(128);
    out.push('{');
    push_json_key(&mut out, "app_name", true);
    push_json_str(&mut out, &clean_app);
    push_json_key(&mut out, "timestamp_unix", false);
    out.push_str(&timestamp_unix.to_string());
    out.push('}');
    write_admin_only_file_atomic_bounded(
        dir,
        OTP_TOAST_FILENAME,
        &out,
        MAX_OTP_TOAST_IPC_BYTES,
    )
}

/// Reads and atomically consumes `otp_toast.json`.
pub fn take_otp_toast_ipc(dir: &Path) -> Option<IpcOtpToast> {
    let raw = claim_and_read_bounded_ipc_file(dir, OTP_TOAST_FILENAME, MAX_OTP_TOAST_IPC_BYTES)?;
    let mut parser = JsonParser::new(&raw);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }
    let mut app_name = String::new();
    let mut timestamp_unix = 0u64;
    let mut has_ts = false;
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "app_name" => app_name = sanitize_phone_label(&parser.parse_string()?, 64),
            "timestamp_unix" => {
                timestamp_unix = parser.parse_u64()?;
                has_ts = true;
            }
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    parser.skip_ws();
    if parser.pos != parser.bytes.len() || !has_ts {
        return None;
    }
    Some(IpcOtpToast {
        app_name,
        timestamp_unix,
    })
}

/// Returns the per-user directory (`%LOCALAPPDATA%\Velox`) used for Explorer context-menu IPC,
/// so Medium-integrity Explorer invocations can signal the running Dashboard without UAC.
pub fn explorer_action_ipc_dir() -> Option<PathBuf> {
    let local_app_data = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    let base = PathBuf::from(local_app_data);
    if is_symlink_or_reparse_path(&base) {
        return None;
    }
    let dir = base.join("Velox");
    if is_symlink_or_reparse_path(&dir) {
        return None;
    }
    Some(dir)
}

/// Validates `raw_path` using [`velox_core::file_sync::validate_safe_drop_paths`], writes
/// `explorer_action.json` atomically into `dir`, and signals `EXPLORER_ACTION_EVENT`.
pub fn write_explorer_action_in_dir(
    dir: &Path,
    kind: ExplorerActionKind,
    raw_path: &str,
) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("empty Explorer action path".to_owned());
    }
    let validated = velox_core::file_sync::validate_safe_drop_paths(&[trimmed.to_owned()])
        .map_err(|e| format!("unsafe Explorer action path rejected: {e}"))?;
    let canonical = validated
        .into_iter()
        .next()
        .ok_or_else(|| "empty validated Explorer action path".to_owned())?;
    if kind == ExplorerActionKind::QrShare && !canonical.is_file() {
        return Err("QR share requires a regular file".to_owned());
    }
    let canonical_str = canonical.to_string_lossy().into_owned();
    let ts = current_unix_secs();
    let mut out = String::with_capacity(canonical_str.len() + 96);
    out.push('{');
    push_json_key(&mut out, "action", true);
    push_json_str(&mut out, kind.as_str());
    push_json_key(&mut out, "path", false);
    push_json_str(&mut out, &canonical_str);
    push_json_key(&mut out, "timestamp_unix", false);
    out.push_str(&ts.to_string());
    out.push('}');
    write_admin_only_file_atomic_bounded(
        dir,
        EXPLORER_ACTION_FILENAME,
        &out,
        MAX_EXPLORER_ACTION_IPC_BYTES,
    )?;
    IN_PROCESS_EXPLORER_ACTION_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(EXPLORER_ACTION_EVENT);
    Ok(canonical)
}

/// Validates and writes an Explorer context-menu action into `%LOCALAPPDATA%\Velox`.
pub fn write_explorer_action(kind: ExplorerActionKind, raw_path: &str) -> Result<PathBuf, String> {
    let dir = explorer_action_ipc_dir()
        .ok_or_else(|| "unable to resolve safe LOCALAPPDATA\\Velox directory".to_owned())?;
    write_explorer_action_in_dir(&dir, kind, raw_path)
}

/// Reads, atomically consumes, and re-validates `explorer_action.json` from `dir` (fail-closed).
pub fn take_explorer_action_in_dir(dir: &Path) -> Option<IpcExplorerAction> {
    let raw =
        claim_and_read_bounded_ipc_file(dir, EXPLORER_ACTION_FILENAME, MAX_EXPLORER_ACTION_IPC_BYTES)?;
    let mut parser = JsonParser::new(&raw);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    parser.skip_ws();
    if parser.peek_byte() == Some(b'}') {
        return None;
    }
    let mut kind: Option<ExplorerActionKind> = None;
    let mut path: Option<String> = None;
    let mut timestamp_unix: u64 = 0;
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        match key.as_str() {
            "action" => {
                let raw_kind = parser.parse_string()?;
                kind = ExplorerActionKind::parse_str(&raw_kind);
                kind?;
            }
            "path" => path = Some(parser.parse_string()?),
            "timestamp_unix" => timestamp_unix = parser.parse_u64()?,
            _ => parser.skip_value(0)?,
        }
        parser.skip_ws();
        match parser.peek_byte()? {
            b',' => parser.pos += 1,
            b'}' => {
                parser.pos += 1;
                break;
            }
            _ => return None,
        }
    }
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return None;
    }
    let kind = kind?;
    let raw_path = path?;
    // Fail-closed re-validation at consumption time (anti-TOCTOU & anti-spoofing).
    let validated = velox_core::file_sync::validate_safe_drop_paths(&[raw_path]).ok()?;
    let canonical = validated.into_iter().next()?;
    if kind == ExplorerActionKind::QrShare && !canonical.is_file() {
        return None;
    }
    Some(IpcExplorerAction {
        kind,
        path: canonical.to_string_lossy().into_owned(),
        timestamp_unix,
    })
}

/// Reads and consumes `explorer_action.json` from `%LOCALAPPDATA%\Velox`.
pub fn take_explorer_action() -> Option<IpcExplorerAction> {
    let dir = explorer_action_ipc_dir()?;
    take_explorer_action_in_dir(&dir)
}

pub(crate) fn poll_explorer_action_event() -> bool {
    let local = IN_PROCESS_EXPLORER_ACTION_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(EXPLORER_ACTION_EVENT);
    local || kernel
}

/// Returns `true` if Velox's Windows Explorer right-click context menu entries are registered
/// under `HKCU\Software\Classes` (zero UAC).
pub fn is_explorer_context_menu_installed() -> bool {
    #[cfg(windows)]
    {
        win::is_explorer_context_menu_installed_native()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Registers Velox's 3 Explorer context-menu entries under `HKCU\Software\Classes` (zero UAC):
/// - `*\shell\VeloxSend` (`--send-file "%1"`)
/// - `*\shell\VeloxQrShare` (`--qr-share "%1"`)
/// - `Directory\shell\VeloxSend` (`--send-file "%1"`)
///
/// Disabled in Portable Edition so zero registry keys are written.
pub fn install_explorer_context_menu(exe_path: &Path) -> Result<(), String> {
    if is_portable_mode() {
        return Err("disabled in Portable mode".to_owned());
    }
    #[cfg(windows)]
    {
        win::install_explorer_context_menu_native(exe_path)
    }
    #[cfg(not(windows))]
    {
        let _ = exe_path;
        Err("Explorer context menu is only supported on Windows".to_owned())
    }
}

/// Removes ONLY Velox's 3 Explorer context-menu keys from `HKCU\Software\Classes`.
pub fn uninstall_explorer_context_menu() -> Result<(), String> {
    #[cfg(windows)]
    {
        win::uninstall_explorer_context_menu_native()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// Signals cancellation of any active host-to-client file push (in-process + `HOST_FILE_PUSH_CANCEL_EVENT`).
pub fn signal_host_file_push_cancel() {
    IN_PROCESS_HOST_FILE_PUSH_CANCEL_SIGNAL.store(true, Ordering::Release);
    let _ = signal_existing_admin_event(HOST_FILE_PUSH_CANCEL_EVENT);
}

pub(crate) fn poll_host_file_push_cancel() -> bool {
    let local = IN_PROCESS_HOST_FILE_PUSH_CANCEL_SIGNAL.swap(false, Ordering::AcqRel);
    let kernel = poll_existing_admin_event(HOST_FILE_PUSH_CANCEL_EVENT);
    local || kernel
}

pub(crate) fn reset_host_file_push_cancel() {
    let _ = poll_host_file_push_cancel();
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek_byte() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Option<()> {
        if self.peek_byte() == Some(expected) {
            self.pos += 1;
            Some(())
        } else {
            None
        }
    }

    fn parse_opt_string(&mut self) -> Option<Option<String>> {
        if self.consume_literal(b"null") {
            Some(None)
        } else {
            self.parse_string().map(Some)
        }
    }

    fn parse_opt_u64(&mut self) -> Option<Option<u64>> {
        if self.consume_literal(b"null") {
            Some(None)
        } else {
            self.parse_u64().map(Some)
        }
    }

    fn parse_string_array(&mut self) -> Option<Vec<String>> {
        if self.consume_literal(b"null") {
            return Some(Vec::new());
        }
        self.expect_byte(b'[')?;
        self.skip_ws();
        let mut out = Vec::new();
        if self.peek_byte() == Some(b']') {
            self.pos += 1;
            return Some(out);
        }
        loop {
            self.skip_ws();
            let item = self.parse_string()?;
            if out.len() < 16 {
                out.push(item);
            }
            self.skip_ws();
            match self.peek_byte()? {
                b',' => {
                    self.pos += 1;
                }
                b']' => {
                    self.pos += 1;
                    break;
                }
                _ => return None,
            }
        }
        Some(out)
    }

    fn parse_string_array_strict(&mut self, max_items: usize) -> Option<Vec<String>> {
        self.expect_byte(b'[')?;
        self.skip_ws();
        let mut out = Vec::new();
        if self.peek_byte() == Some(b']') {
            self.pos += 1;
            return Some(out);
        }
        loop {
            self.skip_ws();
            if out.len() >= max_items {
                return None;
            }
            let item = self.parse_string()?;
            out.push(item);
            self.skip_ws();
            match self.peek_byte()? {
                b',' => {
                    self.pos += 1;
                }
                b']' => {
                    self.pos += 1;
                    break;
                }
                _ => return None,
            }
        }
        Some(out)
    }

    fn parse_bool(&mut self) -> Option<bool> {
        if self.consume_literal(b"true") {
            Some(true)
        } else if self.consume_literal(b"false") {
            Some(false)
        } else {
            None
        }
    }

    fn consume_literal(&mut self, lit: &[u8]) -> bool {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_u64(&mut self) -> Option<u64> {
        let start = self.pos;
        while let Some(b) = self.peek_byte() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return None;
        }
        self.src[start..self.pos].parse::<u64>().ok()
    }

    fn parse_string(&mut self) -> Option<String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            match b {
                b'"' => {
                    self.pos += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex_u16()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if !self.consume_literal(b"\\u") {
                                    return None;
                                }
                                let low = self.parse_hex_u16()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return None;
                                }
                                let cp = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                out.push(char::from_u32(cp)?);
                            } else {
                                out.push(char::from_u32(u32::from(code))?);
                            }
                        }
                        _ => return None,
                    }
                }
                0x00..=0x1F => return None,
                _ => {
                    let ch = self.src[self.pos..].chars().next()?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        None
    }

    fn parse_hex_u16(&mut self) -> Option<u16> {
        if self.pos + 4 > self.bytes.len() {
            return None;
        }
        let hex = &self.src[self.pos..self.pos + 4];
        self.pos += 4;
        u16::from_str_radix(hex, 16).ok()
    }

    fn skip_value(&mut self, depth: usize) -> Option<()> {
        if depth > MAX_JSON_SKIP_DEPTH {
            return None;
        }
        self.skip_ws();
        match self.peek_byte()? {
            b'"' => {
                let _ = self.parse_string()?;
                Some(())
            }
            b'{' => {
                self.pos += 1;
                self.skip_ws();
                if self.peek_byte() == Some(b'}') {
                    self.pos += 1;
                    return Some(());
                }
                loop {
                    self.skip_ws();
                    let _ = self.parse_string()?;
                    self.skip_ws();
                    self.expect_byte(b':')?;
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek_byte()? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                self.skip_ws();
                if self.peek_byte() == Some(b']') {
                    self.pos += 1;
                    return Some(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek_byte()? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b't' => self.consume_literal(b"true").then_some(()),
            b'f' => self.consume_literal(b"false").then_some(()),
            b'n' => self.consume_literal(b"null").then_some(()),
            b'-' | b'0'..=b'9' => {
                let start = self.pos;
                if self.peek_byte() == Some(b'-') {
                    self.pos += 1;
                }
                let digits_start = self.pos;
                while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
                if self.pos == digits_start {
                    return None;
                }
                if self.peek_byte() == Some(b'.') {
                    self.pos += 1;
                    let frac_start = self.pos;
                    while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                        self.pos += 1;
                    }
                    if self.pos == frac_start {
                        return None;
                    }
                }
                if matches!(self.peek_byte(), Some(b'e' | b'E')) {
                    self.pos += 1;
                    if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                        self.pos += 1;
                    }
                    let exp_start = self.pos;
                    while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                        self.pos += 1;
                    }
                    if self.pos == exp_start {
                        return None;
                    }
                }
                (self.pos > start).then_some(())
            }
            _ => None,
        }
    }
}

#[cfg(windows)]
mod win {
    use super::{
        extract_flag_u16, fill_default_service_args, filter_safe_service_args,
        parse_install_service_options, parse_uninstall_service_options, split_windows_command_line,
        ActiveUserImpersonationGuard, DesktopSyncResult, InstallServiceOptions,
        UninstallServiceOptions, AUTOSTART_ARG, AUTOSTART_TASK_NAME,
        CLIPBOARD_HISTORY_IPC_FILENAME, CLIPBOARD_PUSH_EVENT, CLIPBOARD_PUSH_IPC_FILENAME,
        CLOUD_OWNER_TOKEN_FILENAME, USER_RUN_VALUE_NAME,
        EVENT_APPROVAL_ACK, EVENT_APPROVAL_DECISION, EVENT_APPROVAL_REQUEST,
        FRIEND_RESPONSE_TOAST_FILENAME, FRIENDS_LOCK_MUTEX, HANDLED_FRIEND_REQUESTS_FILENAME,
        HOST_FILE_PUSH_CANCEL_EVENT, HOST_FILE_PUSH_EVENT, HOST_FILE_PUSH_IPC_FILENAME,
        HOST_FILE_PUSH_STATUS_FILENAME, INBOX_KEY_FILENAME, KICK_ACTIVE_CLIENT_EVENT,
        KICK_AND_BLOCK_CLIENT_EVENT, KICK_CLIENT_REQ_EVENT, KICK_CLIENT_REQ_FILENAME,
        LIVE_STATUS_FILENAME, NOTIFICATIONS_INBOX_FILENAME,
        NOTIFICATION_ACTION_EVENT, NOTIFICATION_ACTION_FILENAME, NOW_PLAYING_FILENAME,
        PENDING_APPROVAL_FILENAME, PENDING_DECISION_FILENAME,
        PENDING_FRIEND_REQUESTS_FILENAME, REZUME_INBOX_FILENAME, REZUME_PUSH_EVENT,
        REZUME_PUSH_FILENAME, DROP_INBOX_FILENAME, DROP_PUSH_EVENT, DROP_PUSH_FILENAME,
        EXPLORER_ACTION_EVENT, OTP_TOAST_FILENAME, PHONE_ACTION_EVENT, PHONE_ACTION_FILENAME,
        PHONE_DATA_REQ_EVENT, PHONE_DATA_REQ_FILENAME, PHONE_DATA_STATE_FILENAME,
        PHONE_STATE_FILENAME,
        COMPANION_V3_CMD_EVENT, COMPANION_V3_CMD_EVENT_LOCAL, COMPANION_V3_CMD_FILENAME,
        COMPANION_V3_STATE_EVENT, COMPANION_V3_STATE_EVENT_LOCAL, COMPANION_V3_STATE_FILENAME,
        EMPTY_COMPANION_V3_CMD_JSON, MAX_COMPANION_V3_CMD_IPC_BYTES, PHONE_ICONS_DIRNAME,
        WEBCAM_FRAME_EVENT_GLOBAL, WEBCAM_FRAME_EVENT_LOCAL, WEBCAM_SHM_NAME_GLOBAL,
        WEBCAM_SHM_NAME_LOCAL, WEBCAM_SHM_TOTAL_BYTES,
        SENT_FRIEND_REQUESTS_FILENAME, SERVICE_MODE_MARKER,
        SERVICE_NAME, SYSTEM_HOST_ALIVE_EVENT, SYSTEM_HOST_STOP_EVENT,
        UI_ACTIVE_MUTEX, UI_REQUEST_LAUNCH_EVENT, UI_SHOW_EXISTING_EVENT, UI_WAKE_EVENT,
    };
    use std::cell::RefCell;
    use std::ffi::{c_void, OsStr, OsString};
    use std::fs::{self, File, OpenOptions};
    use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
    use std::marker::PhantomData;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::FromRawHandle;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use windows::core::{Interface, PCSTR, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, FreeLibrary, GetLastError, LocalFree, ERROR_ACCESS_DENIED,
        ERROR_ALREADY_EXISTS, ERROR_CALL_NOT_IMPLEMENTED, ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND,
        ERROR_INSUFFICIENT_BUFFER, ERROR_NO_TOKEN, ERROR_SERVICE_ALREADY_RUNNING,
        ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_MARKED_FOR_DELETE, ERROR_SERVICE_NOT_ACTIVE,
        FALSE, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, HMODULE, HWND, INVALID_HANDLE_VALUE,
        LUID, NO_ERROR, TRUE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT, WIN32_ERROR,
    };
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetSecurityInfo, SetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        AdjustTokenPrivileges, CheckTokenMembership, CreateWellKnownSid, DuplicateTokenEx,
        EqualSid, GetSecurityDescriptorDacl, GetTokenInformation, ImpersonateLoggedOnUser,
        LookupPrivilegeValueW, RevertToSelf, SecurityIdentification, SecurityImpersonation,
        SetTokenInformation, TokenElevation, TokenElevationType, TokenElevationTypeFull,
        TokenElevationTypeLimited, TokenLinkedToken, TokenPrimary, TokenSessionId, TokenUser,
        WinBuiltinAdministratorsSid, WinLocalSystemSid, ACL, DACL_SECURITY_INFORMATION,
        LUID_AND_ATTRIBUTES, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, SE_BACKUP_NAME,
        SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME, SE_TAKE_OWNERSHIP_NAME, TOKEN_ACCESS_MASK,
        TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_PRIVILEGES, TOKEN_ADJUST_SESSIONID, TOKEN_ALL_ACCESS,
        TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE,
        TOKEN_LINKED_TOKEN, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, WELL_KNOWN_SID_TYPE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FindClose, FindFirstFileW, GetFileInformationByHandle,
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_DELETE, FILE_SHARE_NONE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        READ_CONTROL, WIN32_FIND_DATAW, WRITE_DAC, WRITE_OWNER,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
        FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
        KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_DWORD, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    };
    use windows::Win32::System::RemoteDesktop::{
        WTSGetActiveConsoleSessionId, WTSQueryUserToken,
    };
    use windows::Win32::System::Services::{
        ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
        CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
        QueryServiceStatus, RegisterServiceCtrlHandlerExW, SetServiceStatus,
        StartServiceCtrlDispatcherW, StartServiceW, QUERY_SERVICE_CONFIGW, SC_ACTION,
        SC_ACTION_RESTART, SC_HANDLE, SC_MANAGER_ALL_ACCESS, SC_MANAGER_CONNECT,
        SERVICE_ACCEPT_SESSIONCHANGE, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
        SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DESCRIPTION,
        SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
        SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SESSIONCHANGE, SERVICE_CONTROL_SHUTDOWN,
        SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONSW,
        SERVICE_FAILURE_ACTIONS_FLAG, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
        SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE,
        SERVICE_STATUS_HANDLE, SERVICE_STOP, SERVICE_STOPPED, SERVICE_STOP_PENDING,
        SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
        SetThreadDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_CREATEMENU,
        DESKTOP_CREATEWINDOW, DESKTOP_ENUMERATE, DESKTOP_HOOKCONTROL, DESKTOP_JOURNALPLAYBACK,
        DESKTOP_JOURNALRECORD, DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP, DESKTOP_WRITEOBJECTS,
        HDESK, UOI_NAME,
    };
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, CreateProcessAsUserW, CreateProcessWithTokenW,
        GetCurrentProcess, GetCurrentThreadId, GetExitCodeProcess, OpenEventW, OpenMutexW,
        OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, ReleaseMutex, ResetEvent,
        SetEvent, TerminateProcess, WaitForMultipleObjects, WaitForSingleObject, CREATE_NO_WINDOW,
        CREATE_PROCESS_LOGON_FLAGS, CREATE_UNICODE_ENVIRONMENT, EVENT_MODIFY_STATE,
        PROCESS_INFORMATION, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, STARTUPINFOW, SYNCHRONIZATION_ACCESS_RIGHTS,
        SYNCHRONIZATION_SYNCHRONIZE,
    };
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFiles,
        GetUserProfileDirectoryW, IShellLinkW, SHGetKnownFolderPath, ShellExecuteW, ShellLink,
        KF_FLAG_DEFAULT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetShellWindow, GetWindowThreadProcessId, MessageBoxW, MB_ICONERROR, MB_OK, SW_HIDE,
        SW_SHOWNORMAL, WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT, WTS_SESSION_LOGOFF,
        WTS_SESSION_LOGON,
    };

    /// Full Control for SYSTEM (`SY`) and Built-in Administrators (`BA`),
    /// `SYNCHRONIZE` (`0x00100000`) read-only probe access for Authenticated Users (`AU`).
    const SYSTEM_HOST_ALIVE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100000;;;AU)";
    /// Full Control exclusively for SYSTEM (`SY`) and Built-in Administrators (`BA`).
    const SYSTEM_HOST_STOP_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)";
    /// Protected DACL (`D:P`) granting Full Control ONLY to SYSTEM (`SY`) and Administrators (`BA`)
    /// for in-app approval kernel events (zero access for standard non-admin users).
    const APPROVAL_EVENT_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)";
    /// Full Control for SYSTEM (`SY`) & Administrators (`BA`), plus `EVENT_MODIFY_STATE` ONLY
    /// (`0x00000002`, no `SYNCHRONIZE`) for Interactive Console Users (`IU`) so the physical user
    /// sitting at the PC can always trigger Kick without allowing non-admin wait/signal-theft.
    const UI_KICK_EVENT_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00000002;;;IU)";
    /// Full Control for SYSTEM (`SY`) & Administrators (`BA`), plus `SYNCHRONIZE | MUTEX_MODIFY_STATE`
    /// (`0x00100001`) exclusively for Interactive Console Users (`IU`).
    const UI_ACTIVE_MUTEX_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;IU)";
    /// Full Control for SYSTEM (`SY`) & Administrators (`BA`), plus `EVENT_MODIFY_STATE`
    /// (`0x00000002`) exclusively for Interactive Console Users (`IU`).
    const UI_WAKE_EVENT_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00000002;;;IU)";
    /// Protected DACL (`D:P`) for `Global\VeloxWebcamShm`: Full Control for `SYSTEM` (`SY`) and
    /// Administrators (`BA`), strictly `FILE_MAP_READ` (`0x0004`, zero write access!) for
    /// Interactive Users (`IU`).
    const WEBCAM_SHM_SYSTEM_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0004;;;IU)";
    /// Protected DACL (`D:P`) for `Global\VeloxWebcamFrame`: Full Control for `SYSTEM` (`SY`) and
    /// Administrators (`BA`), strictly `SYNCHRONIZE` (`0x00100000`, zero `EVENT_MODIFY_STATE`!)
    /// for Interactive Users (`IU`).
    const WEBCAM_FRAME_EVENT_SYSTEM_SDDL: &str =
        "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100000;;;IU)";
    /// Protected DACL (`D:P`) for `Global\VeloxCompanionV3CmdLock`: Full Control for `SYSTEM`
    /// (`SY`) and Administrators (`BA`), `SYNCHRONIZE | MUTEX_MODIFY_STATE` (`0x00100001`) for
    /// Interactive Users (`IU`).
    const COMPANION_V3_CMD_LOCK_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;IU)";
    /// Protected DACL (`D:P`) for `Global\VeloxCompanionV3Cmd`: Full Control for `SYSTEM` (`SY`)
    /// and Administrators (`BA`), write-only `EVENT_MODIFY_STATE` (`0x00000002`, zero `SYNCHRONIZE`)
    /// for Interactive Users (`IU`).
    const COMPANION_V3_CMD_EVENT_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00000002;;;IU)";
    /// Protected DACL (`D:P`) for `Global\VeloxCompanionV3State`: Full Control for `SYSTEM` (`SY`)
    /// and Administrators (`BA`), read-only `SYNCHRONIZE` (`0x00100000`, zero `EVENT_MODIFY_STATE`)
    /// for Interactive Users (`IU`).
    const COMPANION_V3_STATE_EVENT_SDDL: &str =
        "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100000;;;IU)";
    /// Protected DACL (`D:P`) for pre-created `companion_v3_cmd.json`: Full Control for `SYSTEM`
    /// and Administrators, in-place `GENERIC_READ | GENERIC_WRITE` (`GRGW`) for Interactive Users (`IU`).
    const COMPANION_V3_CMD_FILE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)";
    /// Protected DACL (`D:P`) for `companion_v3_state.json`: Full Control for `SYSTEM` and
    /// Administrators, read-only (`GR`) for Interactive Users (`IU`).
    const COMPANION_V3_STATE_FILE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;IU)";
    /// Protected directory DACL (`D:P`) for `phone_icons\`: Full Control for `SYSTEM` and
    /// Administrators, Read+Execute/Traverse (`FRFX`) for Interactive Users (`IU`).
    const PHONE_ICONS_DIR_SDDL: &str =
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;IU)";
    /// Protected file DACL (`D:P`) for `phone_icons\<pkg>.png`: Full Control for `SYSTEM` and
    /// Administrators, read-only (`GR`) for Interactive Users (`IU`).
    const PHONE_ICON_FILE_SDDL: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;GR;;;IU)";
    const MUTEX_MODIFY_STATE_MASK: u32 = 0x0000_0001;
    /// Protected DACL (`D:P`) granting Full Control ONLY to SYSTEM and Administrators (for secrets).
    const FILE_SYSTEM_AND_ADMINS_ONLY_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)";
    /// Protected DACL (`D:P`) granting Full Control to SYSTEM and Administrators, and Read-Only (`GR`)
    /// to Authenticated Users (for non-secret IPC/cert files like `live_status.json` and `host_cert.der`).
    const FILE_AUTHENTICATED_USERS_READ_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GR;;;AU)";
    /// Protected directory DACL for `C:\Program Files\Velox`: SYSTEM & Admins Full, Builtin Users Read+Exec.
    const PROGRAM_FILES_VELOX_DIR_SDDL: &str =
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)";
    /// Protected file DACL for `C:\Program Files\Velox\Velox.exe`.
    const PROGRAM_FILES_VELOX_FILE_SDDL: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;BU)";
    /// Protected directory DACL for `C:\ProgramData\Velox`: SYSTEM & Admins Full (inherited),
    /// Authenticated Users Read/Traverse on directory ONLY (never inherited onto secret files).
    const PROGRAM_DATA_VELOX_DIR_SDDL: &str =
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;FRFX;;;AU)";
    /// Protected directory DACL for `C:\ProgramData\Velox\updates`: SYSTEM & Admins ONLY.
    const PROGRAM_DATA_UPDATES_DIR_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
    const SERVICE_DISPLAY_NAME: &str = "Velox Remote Desktop Service";
    const SERVICE_DESCRIPTION_TEXT: &str = "Velox native ultra-low-latency remote desktop host supervisor (NT AUTHORITY\\SYSTEM with UAC, Lock Screen & Ctrl+Alt+Del support).";
    const DISCOVERY_PORT: u16 = 47986;
    const UPDATES_HTTP_PORT: u16 = 47987;
    const MIN_VALID_EXE_BYTES: u64 = 512 * 1024;
    const SCM_POLL_INTERVAL: Duration = Duration::from_millis(150);

    const TOKEN_MAXIMUM_ALLOWED: TOKEN_ACCESS_MASK = TOKEN_ACCESS_MASK(0x0200_0000);
    const DESKTOP_MAXIMUM_ALLOWED: DESKTOP_ACCESS_FLAGS = DESKTOP_ACCESS_FLAGS(0x0200_0000);
    const DESKTOP_SWITCH_RIGHTS: DESKTOP_ACCESS_FLAGS = DESKTOP_ACCESS_FLAGS(
        DESKTOP_READOBJECTS.0
            | DESKTOP_WRITEOBJECTS.0
            | DESKTOP_SWITCHDESKTOP.0
            | DESKTOP_CREATEMENU.0
            | DESKTOP_CREATEWINDOW.0
            | DESKTOP_ENUMERATE.0
            | DESKTOP_HOOKCONTROL.0
            | DESKTOP_JOURNALPLAYBACK.0
            | DESKTOP_JOURNALRECORD.0,
    );

    const NO_ACTIVE_CONSOLE_SESSION: u32 = 0xFFFF_FFFF;
    const SUPERVISOR_POLL_MS: u32 = 350;
    const CHILD_GRACEFUL_STOP_TIMEOUT_MS: u32 = 3_000;
    const CHILD_RESPAWN_BACKOFF: Duration = Duration::from_secs(2);
    const CHILD_HEALTHY_UPTIME_THRESHOLD: Duration = Duration::from_secs(5);

    /// RAII wrapper around a Win32 kernel `HANDLE`.
    pub(super) struct HandleGuard(HANDLE);

    impl HandleGuard {
        fn new(handle: HANDLE) -> Option<Self> {
            (!handle.is_invalid()).then_some(Self(handle))
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `HandleGuard` exclusively owns this valid kernel handle.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// RAII wrapper around a `LocalAlloc`-allocated `PSECURITY_DESCRIPTOR` from SDDL conversion.
    struct SecurityDescriptorGuard(PSECURITY_DESCRIPTOR);

    impl SecurityDescriptorGuard {
        fn from_sddl(sddl: &str) -> Result<Self, String> {
            let wide = to_wide_null(sddl);
            let mut sd = PSECURITY_DESCRIPTOR::default();
            // SAFETY: `wide` is null-terminated UTF-16 and `sd` is valid out storage.
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR::from_raw(wide.as_ptr()),
                    SDDL_REVISION_1,
                    &mut sd,
                    None,
                )
            }
            .map_err(|e| format!("ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {e}"))?;
            if sd.0.is_null() {
                return Err("SDDL conversion returned null security descriptor".to_owned());
            }
            Ok(Self(sd))
        }

        fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0.0,
                bInheritHandle: FALSE,
            }
        }

        fn raw(&self) -> PSECURITY_DESCRIPTOR {
            self.0
        }
    }

    impl Drop for SecurityDescriptorGuard {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                // SAFETY: `ConvertStringSecurityDescriptorToSecurityDescriptorW` allocates via `LocalAlloc`.
                unsafe {
                    let _ = LocalFree(HLOCAL(self.0.0));
                }
            }
        }
    }

    /// RAII wrapper around an environment block allocated by `CreateEnvironmentBlock`.
    struct EnvironmentBlockGuard(*mut c_void);

    impl EnvironmentBlockGuard {
        fn create_for_token(token: HANDLE) -> Result<Self, String> {
            let mut env: *mut c_void = std::ptr::null_mut();
            // SAFETY: `token` is a valid primary token and `env` receives the allocated block.
            unsafe { CreateEnvironmentBlock(&mut env, token, false) }
                .map_err(|e| format!("CreateEnvironmentBlock failed: {e}"))?;
            if env.is_null() {
                return Err("CreateEnvironmentBlock returned null pointer".to_owned());
            }
            Ok(Self(env))
        }

        fn as_ptr(&self) -> *const c_void {
            self.0.cast_const()
        }
    }

    impl Drop for EnvironmentBlockGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `CreateEnvironmentBlock`.
                unsafe {
                    let _ = DestroyEnvironmentBlock(self.0);
                }
            }
        }
    }

    /// RAII wrapper around a dynamically loaded Win32 `HMODULE`.
    struct LibraryGuard(HMODULE);

    impl Drop for LibraryGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `LibraryGuard` owns the reference obtained from `LoadLibraryExW`.
                unsafe {
                    let _ = FreeLibrary(self.0);
                }
            }
        }
    }

    /// RAII wrapper around a Win32 Registry `HKEY`.
    struct RegKeyGuard(HKEY);

    impl RegKeyGuard {
        fn raw(&self) -> HKEY {
            self.0
        }
    }

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `RegKeyGuard` exclusively owns this opened/created registry key handle.
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    /// RAII wrapper around a Win32 Service Control Manager / Service `SC_HANDLE`.
    struct ScHandleGuard(SC_HANDLE);

    impl ScHandleGuard {
        fn raw(&self) -> SC_HANDLE {
            self.0
        }
    }

    impl Drop for ScHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `ScHandleGuard` exclusively owns this valid `SC_HANDLE`.
                unsafe {
                    let _ = CloseServiceHandle(self.0);
                }
            }
        }
    }

    /// RAII wrapper around an owned `HDESK` handle obtained via `OpenInputDesktop`.
    struct DesktopGuard(HDESK);

    impl DesktopGuard {
        fn raw(&self) -> HDESK {
            self.0
        }

        fn into_raw(mut self) -> HDESK {
            let raw = self.0;
            self.0 = HDESK::default();
            raw
        }
    }

    impl Drop for DesktopGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `DesktopGuard` owns a handle opened via `OpenInputDesktop`.
                // Note: Per MSDN, `CloseDesktop` returns `ERROR_BUSY` if the desktop is still
                // assigned to any thread; ignoring that error on thread-exit TLS drop is safe
                // because Windows automatically releases thread desktop bindings on exit.
                unsafe {
                    let _ = CloseDesktop(self.0);
                }
            }
        }
    }

    thread_local! {
        /// Tracks the `HDESK` handle previously opened by `sync_thread_to_active_input_desktop`
        /// and currently assigned to this thread via `SetThreadDesktop`.
        ///
        /// Per MSDN, `CloseDesktop` cannot close a handle while the thread is still bound to it,
        /// and handles returned by `GetThreadDesktop` must NOT be closed unless owned by us.
        /// Replacing this slot *after* a successful `SetThreadDesktop(new_desk)` guarantees the
        /// previous owned handle is detached before `CloseDesktop` runs, preventing handle leaks.
        static OWNED_THREAD_DESKTOP: RefCell<Option<DesktopGuard>> = const { RefCell::new(None) };
    }

    #[derive(Clone, Copy)]
    struct SendHandle(HANDLE);
    // SAFETY: Kernel event handles are process-wide and safe to signal across threads
    // while synchronized by `SERVICE_RUNTIME`.
    unsafe impl Send for SendHandle {}

    #[derive(Clone, Copy)]
    struct SendServiceStatusHandle(SERVICE_STATUS_HANDLE);
    // SAFETY: `SERVICE_STATUS_HANDLE` is an opaque SCM token safe to pass to `SetServiceStatus`
    // from the SCM control handler thread while synchronized by `SERVICE_RUNTIME`.
    unsafe impl Send for SendServiceStatusHandle {}

    #[derive(Default)]
    struct ServiceRuntimeHandles {
        status_handle: Option<SendServiceStatusHandle>,
        wake_event: Option<SendHandle>,
    }

    static FORWARDED_ARGS: OnceLock<Mutex<Vec<OsString>>> = OnceLock::new();
    static SERVICE_RUNTIME: OnceLock<Mutex<ServiceRuntimeHandles>> = OnceLock::new();
    static SERVICE_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
    static SESSION_CHANGED_FLAG: AtomicBool = AtomicBool::new(false);

    struct ChildHostProcess {
        process: HandleGuard,
        pid: u32,
        session_id: u32,
        spawned_at: Instant,
    }

    pub(super) fn is_running_as_system() -> bool {
        is_member_of_well_known_sid(WinLocalSystemSid)
    }

    pub(super) fn is_running_as_system_or_uncertain() -> bool {
        check_member_of_well_known_sid(WinLocalSystemSid).unwrap_or(true)
    }

    pub(super) fn is_process_elevated() -> bool {
        fn query_current_token_elevated() -> Option<bool> {
            let mut raw_token = HANDLE::default();
            // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; `OpenProcessToken` yields
            // an owned token handle wrapped immediately in `HandleGuard`.
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }.ok()?;
            let token = HandleGuard::new(raw_token)?;
            let mut elevation = TOKEN_ELEVATION::default();
            let mut ret_len = 0u32;
            // SAFETY: `elevation` is valid writable storage for `TokenElevation`.
            unsafe {
                GetTokenInformation(
                    token.raw(),
                    TokenElevation,
                    Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
                    std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                    &mut ret_len,
                )
            }
            .ok()?;
            Some(elevation.TokenIsElevated != 0)
        }

        // Fail-closed: if token elevation cannot be queried, treat as elevated so callers
        // such as `OpenUrl` never launch an elevated browser directly via `ShellExecuteW`.
        query_current_token_elevated().unwrap_or(true) || is_running_as_admin()
    }

    pub(super) fn resolve_active_user_profile_dir() -> Option<PathBuf> {
        if !is_running_as_system() {
            return std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .filter(|p| p.is_dir());
        }

        // SAFETY: Queries the active physical console session ID (`0xFFFFFFFF` if none).
        let session_id = unsafe { WTSGetActiveConsoleSessionId() };
        if session_id == NO_ACTIVE_CONSOLE_SESSION {
            return None;
        }

        let mut raw_token = HANDLE::default();
        // SAFETY: `WTSQueryUserToken` requires `SE_TCB_NAME` (held by `NT AUTHORITY\SYSTEM`) and
        // returns a primary user token owned by the caller, wrapped immediately in `HandleGuard`.
        unsafe { WTSQueryUserToken(session_id, &mut raw_token) }.ok()?;
        let token = HandleGuard::new(raw_token)?;

        let mut buf = vec![0u16; 512];
        let mut cch = buf.len() as u32;
        // SAFETY: `token.raw()` is a valid user token and `buf` is valid writable UTF-16 storage.
        let res = unsafe {
            GetUserProfileDirectoryW(
                token.raw(),
                PWSTR::from_raw(buf.as_mut_ptr()),
                &mut cch,
            )
        };
        if res.is_err() {
            if (cch as usize) > buf.len() && cch <= 32_768 {
                buf.resize(cch as usize, 0);
                // SAFETY: `buf` has been resized to the exact `cch` requested by Windows.
                unsafe {
                    GetUserProfileDirectoryW(
                        token.raw(),
                        PWSTR::from_raw(buf.as_mut_ptr()),
                        &mut cch,
                    )
                }
                .ok()?;
            } else {
                return None;
            }
        }

        let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
        if end == 0 {
            return None;
        }
        let path = PathBuf::from(OsString::from_wide(&buf[..end]));
        let lower = path.to_string_lossy().to_ascii_lowercase();
        if lower.contains("systemprofile") {
            return None;
        }
        path.is_dir().then_some(path)
    }

    pub(super) fn impersonate_active_console_user() -> Result<ActiveUserImpersonationGuard, String> {
        if !is_running_as_system() {
            return Ok(ActiveUserImpersonationGuard {
                active: false,
                _not_send: PhantomData,
            });
        }

        // SAFETY: Queries the active physical console session ID (`0xFFFFFFFF` if none).
        let session_id = unsafe { WTSGetActiveConsoleSessionId() };
        if session_id == NO_ACTIVE_CONSOLE_SESSION {
            return Err("no active console session available for user impersonation".to_owned());
        }

        let mut raw_token = HANDLE::default();
        // SAFETY: Requires `SE_TCB_NAME` (held by `NT AUTHORITY\SYSTEM`); wrapped in `HandleGuard`
        // immediately so `CloseHandle` always runs after `ImpersonateLoggedOnUser` finishes.
        unsafe { WTSQueryUserToken(session_id, &mut raw_token) }
            .map_err(|e| format!("WTSQueryUserToken(session={session_id}) failed: {e}"))?;
        let token = HandleGuard::new(raw_token)
            .ok_or_else(|| "WTSQueryUserToken returned invalid handle".to_owned())?;

        // SAFETY: Attaches the active user's token to the calling thread for least-privilege I/O.
        // Windows retains an internal thread reference, so dropping `token` right after is safe.
        unsafe { ImpersonateLoggedOnUser(token.raw()) }
            .map_err(|e| format!("ImpersonateLoggedOnUser(session={session_id}) failed: {e}"))?;
        drop(token);

        Ok(ActiveUserImpersonationGuard {
            active: true,
            _not_send: PhantomData,
        })
    }

    pub(super) fn revert_to_self() {
        // SAFETY: Paired strictly with a successful `ImpersonateLoggedOnUser` on this OS thread.
        if let Err(err) = unsafe { RevertToSelf() } {
            tracing::error!(error = %err, "RevertToSelf failed after user impersonation scope");
        }
    }

    pub(super) fn is_thread_on_active_input_desktop() -> bool {
        // SAFETY: Opens a temporary handle to query the active input desktop name without switching.
        let Ok(input_desk) = unsafe {
            OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCH_RIGHTS)
        }
        .or_else(|_| unsafe {
            OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_MAXIMUM_ALLOWED)
        }) else {
            return true;
        };
        let input_guard = DesktopGuard(input_desk);
        let Ok(input_name) = query_desktop_name(input_guard.raw()) else {
            return true;
        };
        // SAFETY: `GetThreadDesktop` returns a borrowed system handle (must not be closed).
        let Ok(current_desk) = (unsafe { GetThreadDesktop(GetCurrentThreadId()) }) else {
            return true;
        };
        let Ok(current_name) = query_desktop_name(current_desk) else {
            return true;
        };
        current_name.eq_ignore_ascii_case(&input_name)
    }

    pub(super) fn is_input_desktop_default() -> bool {
        // SAFETY: Opens a temporary read-only handle to the active input desktop and always
        // releases it via `DesktopGuard` (`CloseDesktop`).
        let Ok(hdesk) = (unsafe {
            OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
        }) else {
            return false;
        };
        let guard = DesktopGuard(hdesk);
        query_desktop_name(guard.raw())
            .map(|name| name.eq_ignore_ascii_case("Default"))
            .unwrap_or(false)
    }

    fn current_process_user_sid_string() -> Option<String> {
        let mut raw_token = HANDLE::default();
        // SAFETY: Opens current process token strictly with `TOKEN_QUERY`.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }.ok()?;
        let token = HandleGuard::new(raw_token)?;
        let mut needed = 0u32;
        let _ = unsafe { GetTokenInformation(token.raw(), TokenUser, None, 0, &mut needed) };
        if needed == 0 || needed > 4096 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let mut ret_len = 0u32;
        // SAFETY: `buf` is 8-byte aligned with at least `needed` bytes for `TOKEN_USER`.
        unsafe {
            GetTokenInformation(
                token.raw(),
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut ret_len,
            )
        }
        .ok()?;
        // SAFETY: `GetTokenInformation(TokenUser)` initializes `TOKEN_USER` at the start of `buf`.
        let user_sid = unsafe { (*(buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };
        if user_sid.0.is_null() {
            return None;
        }
        let mut raw_str = PWSTR::null();
        // SAFETY: `user_sid` is a valid SID; `raw_str` is allocated via `LocalAlloc` and freed below.
        unsafe { ConvertSidToStringSidW(user_sid, &mut raw_str) }.ok()?;
        if raw_str.0.is_null() {
            return None;
        }
        // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 string.
        let s = unsafe {
            let mut len = 0usize;
            while len < 256 && *raw_str.0.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(raw_str.0, len))
        };
        // SAFETY: `raw_str` was allocated by `ConvertSidToStringSidW` via `LocalAlloc`.
        unsafe {
            let _ = LocalFree(HLOCAL(raw_str.0.cast()));
        }
        (!s.is_empty()).then_some(s)
    }

    /// Creates a brand-new temp IPC file atomically with a protected DACL applied at creation
    /// time (`CreateFileW` + `SECURITY_ATTRIBUTES` + `CREATE_NEW` + `FILE_FLAG_OPEN_REPARSE_POINT`),
    /// eliminating any TOCTOU permission window in both Service/Admin and portable modes.
    pub(super) fn create_restricted_ipc_temp_file(path: &Path) -> Result<File, String> {
        let sddl = if is_running_as_system() || is_running_as_admin() {
            FILE_SYSTEM_AND_ADMINS_ONLY_SDDL.to_owned()
        } else if let Some(user_sid) = current_process_user_sid_string() {
            format!("{FILE_SYSTEM_AND_ADMINS_ONLY_SDDL}(A;;GA;;;{user_sid})")
        } else {
            FILE_SYSTEM_AND_ADMINS_ONLY_SDDL.to_owned()
        };
        let sd = SecurityDescriptorGuard::from_sddl(&sddl)?;
        let sa = sd.as_security_attributes();
        let wide = to_wide_null_os(path.as_os_str());
        // SAFETY: `wide` is null-terminated UTF-16 and `sa` points to a valid `SECURITY_DESCRIPTOR`
        // kept alive for the duration of `CreateFileW`.
        let handle = unsafe {
            CreateFileW(
                PCWSTR::from_raw(wide.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                Some(&sa),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                HANDLE::default(),
            )
        }
        .map_err(|e| format!("failed to create temp approval IPC file via CreateFileW: {e}"))?;
        if handle.is_invalid() {
            return Err("CreateFileW returned invalid handle for temp approval IPC file".to_owned());
        }
        // SAFETY: `handle` is a newly created owned Win32 file handle transferred exclusively to `File`.
        Ok(unsafe { File::from_raw_handle(handle.0) })
    }

    fn create_ipc_temp_file_with_base_sddl(
        path: &Path,
        system_sddl: &str,
        user_rights: &str,
    ) -> Result<File, String> {
        let sddl = if is_running_as_system() || is_running_as_admin() {
            system_sddl.to_owned()
        } else if let Some(user_sid) = current_process_user_sid_string() {
            format!("{system_sddl}(A;;{user_rights};;;{user_sid})")
        } else {
            system_sddl.to_owned()
        };
        let sd = SecurityDescriptorGuard::from_sddl(&sddl)?;
        let sa = sd.as_security_attributes();
        let wide = to_wide_null_os(path.as_os_str());
        // SAFETY: `wide` is NUL-terminated UTF-16 and `sa` points to a valid `SECURITY_DESCRIPTOR`
        // kept alive across `CreateFileW`.
        let handle = unsafe {
            CreateFileW(
                PCWSTR::from_raw(wide.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                Some(&sa),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                HANDLE::default(),
            )
        }
        .map_err(|e| format!("failed to create protected temp file via CreateFileW: {e}"))?;
        if handle.is_invalid() {
            return Err("CreateFileW returned invalid handle for protected temp file".to_owned());
        }
        // SAFETY: `handle` is a newly created owned Win32 file handle transferred exclusively to `File`.
        Ok(unsafe { File::from_raw_handle(handle.0) })
    }

    pub(super) fn create_companion_v3_state_temp_file(path: &Path) -> Result<File, String> {
        create_ipc_temp_file_with_base_sddl(path, COMPANION_V3_STATE_FILE_SDDL, "GA")
    }

    pub(super) fn enforce_companion_v3_state_file_dacl(path: &Path) {
        if is_running_as_system() || is_running_as_admin() {
            let _ = apply_protected_file_dacl(path, COMPANION_V3_STATE_FILE_SDDL);
        }
    }

    pub(super) fn create_phone_icon_temp_file(path: &Path) -> Result<File, String> {
        create_ipc_temp_file_with_base_sddl(path, PHONE_ICON_FILE_SDDL, "FA")
    }

    pub(super) fn enforce_phone_icons_dir_dacl(dir: &Path) {
        if is_running_as_system() || is_running_as_admin() {
            let _ = apply_protected_handle_security(dir, PHONE_ICONS_DIR_SDDL, true, false);
        } else if let Some(user_sid) = current_process_user_sid_string() {
            let sddl = format!("{PHONE_ICONS_DIR_SDDL}(A;OICI;FA;;;{user_sid})");
            let _ = apply_protected_handle_security(dir, &sddl, true, false);
        }
    }

    pub(super) fn enforce_phone_icon_file_dacl(path: &Path) {
        if is_running_as_system() || is_running_as_admin() {
            let _ = apply_protected_file_dacl(path, PHONE_ICON_FILE_SDDL);
        }
    }

    pub(super) fn signal_companion_v3_cmd_event() {
        let sddl = if is_running_as_system() || is_running_as_admin() {
            COMPANION_V3_CMD_EVENT_SDDL.to_owned()
        } else if let Some(user_sid) = current_process_user_sid_string() {
            format!("{COMPANION_V3_CMD_EVENT_SDDL}(A;;GA;;;{user_sid})")
        } else {
            COMPANION_V3_CMD_EVENT_SDDL.to_owned()
        };
        if !super::is_portable_mode() && signal_existing_admin_event(COMPANION_V3_CMD_EVENT) {
            return;
        }
        if signal_existing_admin_event(COMPANION_V3_CMD_EVENT_LOCAL) {
            return;
        }
        if !super::is_portable_mode() && (is_running_as_system() || is_running_as_admin()) {
            if let Ok(guard) = create_named_auto_event(COMPANION_V3_CMD_EVENT, &sddl) {
                let _ = unsafe { SetEvent(guard.raw()) };
                return;
            }
        }
        if let Ok(guard) = create_named_auto_event(COMPANION_V3_CMD_EVENT_LOCAL, &sddl) {
            let _ = unsafe { SetEvent(guard.raw()) };
        }
    }

    pub(super) fn signal_companion_v3_state_event() {
        let sddl = if is_running_as_system() || is_running_as_admin() {
            COMPANION_V3_STATE_EVENT_SDDL.to_owned()
        } else if let Some(user_sid) = current_process_user_sid_string() {
            format!("{COMPANION_V3_STATE_EVENT_SDDL}(A;;GA;;;{user_sid})")
        } else {
            COMPANION_V3_STATE_EVENT_SDDL.to_owned()
        };
        if !super::is_portable_mode() && signal_existing_admin_event(COMPANION_V3_STATE_EVENT) {
            return;
        }
        if signal_existing_admin_event(COMPANION_V3_STATE_EVENT_LOCAL) {
            return;
        }
        if !super::is_portable_mode() && (is_running_as_system() || is_running_as_admin()) {
            if let Ok(guard) = create_named_auto_event(COMPANION_V3_STATE_EVENT, &sddl) {
                let _ = unsafe { SetEvent(guard.raw()) };
                return;
            }
        }
        if let Ok(guard) = create_named_auto_event(COMPANION_V3_STATE_EVENT_LOCAL, &sddl) {
            let _ = unsafe { SetEvent(guard.raw()) };
        }
    }

    fn companion_v3_cmd_file_effective_sddl() -> String {
        if is_running_as_system() || is_running_as_admin() {
            COMPANION_V3_CMD_FILE_SDDL.to_owned()
        } else if let Some(user_sid) = current_process_user_sid_string() {
            format!("{COMPANION_V3_CMD_FILE_SDDL}(A;;GA;;;{user_sid})")
        } else {
            COMPANION_V3_CMD_FILE_SDDL.to_owned()
        }
    }

    /// Opens `<dir>\companion_v3_cmd.json` strictly in-place (`GENERIC_READ | GENERIC_WRITE`,
    /// `FILE_SHARE_READ`, `FILE_FLAG_OPEN_REPARSE_POINT`, anti-reparse/anti-dir `GetFileInformationByHandle`),
    /// optionally creating it with `COMPANION_V3_CMD_FILE_SDDL` if missing and caller has dir create
    /// rights. Reads bounded UTF-8 contents, runs `mutate(&raw)`, and if `Some(new_json)` is returned,
    /// rewinds to `0`, writes `new_json`, truncates via `set_len` (`SetEndOfFile`), and flushes
    /// (`FlushFileBuffers`) without ever unlinking or renaming the file.
    pub(super) fn update_companion_v3_cmd_file_in_place<T, F>(
        dir: &Path,
        create_if_missing: bool,
        mutate: F,
    ) -> Result<T, String>
    where
        F: FnOnce(&str) -> Result<(Option<String>, T), String>,
    {
        if super::is_symlink_or_reparse_path(dir) {
            return Err("refusing companion_v3_cmd.json I/O in reparse directory".to_owned());
        }
        let path = dir.join(COMPANION_V3_CMD_FILENAME);
        let wide = to_wide_null_os(path.as_os_str());
        let rw_access = (GENERIC_READ | GENERIC_WRITE).0;
        let flags = FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT;

        let try_open_existing = || {
            unsafe {
                CreateFileW(
                    PCWSTR::from_raw(wide.as_ptr()),
                    rw_access,
                    FILE_SHARE_READ,
                    None,
                    OPEN_EXISTING,
                    flags,
                    HANDLE::default(),
                )
            }
        };

        let handle = match try_open_existing() {
            Ok(h) => h,
            Err(open_err) => {
                if !create_if_missing || open_err.code() != ERROR_FILE_NOT_FOUND.to_hresult() {
                    return Err(format!(
                        "open companion_v3_cmd.json failed: {open_err}"
                    ));
                }
                let _ = fs::create_dir_all(dir);
                let sddl = companion_v3_cmd_file_effective_sddl();
                let sd = SecurityDescriptorGuard::from_sddl(&sddl)?;
                let sa = sd.as_security_attributes();
                match unsafe {
                    CreateFileW(
                        PCWSTR::from_raw(wide.as_ptr()),
                        rw_access,
                        FILE_SHARE_READ,
                        Some(&sa),
                        CREATE_NEW,
                        flags,
                        HANDLE::default(),
                    )
                } {
                    Ok(created_h) => created_h,
                    Err(create_err)
                        if create_err.code() == ERROR_FILE_EXISTS.to_hresult()
                            || create_err.code() == ERROR_ALREADY_EXISTS.to_hresult() =>
                    {
                        try_open_existing().map_err(|e| {
                            format!("re-open companion_v3_cmd.json after race failed: {e}")
                        })?
                    }
                    Err(create_err) => {
                        return Err(format!(
                            "create companion_v3_cmd.json failed: {create_err}"
                        ));
                    }
                }
            }
        };
        if handle.is_invalid() {
            return Err("CreateFileW(companion_v3_cmd.json) returned invalid handle".to_owned());
        }
        // SAFETY: `handle` is exclusively owned here and transferred to `File` for RAII close.
        let mut file = unsafe { File::from_raw_handle(handle.0) };

        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `handle` is valid and alive inside `file`.
        unsafe { GetFileInformationByHandle(handle, &mut info) }
            .map_err(|e| format!("GetFileInformationByHandle(companion_v3_cmd.json) failed: {e}"))?;
        if (info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0))
            != 0
        {
            return Err(
                "companion_v3_cmd.json is a directory or NTFS reparse point; refusing I/O"
                    .to_owned(),
            );
        }

        let file_len = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
        let mut raw_str = String::new();
        if file_len > 0 && file_len <= MAX_COMPANION_V3_CMD_IPC_BYTES as u64 {
            let mut buf = Vec::with_capacity(file_len as usize);
            if file.read_to_end(&mut buf).is_ok() {
                if let Ok(s) = String::from_utf8(buf) {
                    raw_str = s;
                }
            }
        }

        let (replacement_opt, out) = mutate(&raw_str)?;
        if let Some(new_json) = replacement_opt {
            if new_json.len() > MAX_COMPANION_V3_CMD_IPC_BYTES {
                return Err(format!(
                    "companion_v3_cmd.json payload exceeds {MAX_COMPANION_V3_CMD_IPC_BYTES} bytes"
                ));
            }
            file.seek(SeekFrom::Start(0))
                .map_err(|e| format!("seek(0) on companion_v3_cmd.json failed: {e}"))?;
            file.write_all(new_json.as_bytes())
                .map_err(|e| format!("write_all on companion_v3_cmd.json failed: {e}"))?;
            file.set_len(new_json.len() as u64)
                .map_err(|e| format!("set_len on companion_v3_cmd.json failed: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("sync_all on companion_v3_cmd.json failed: {e}"))?;
        }
        Ok(out)
    }

    pub(super) fn ensure_companion_v3_cmd_file_initialized_in_place(
        dir: &Path,
    ) -> Result<(), String> {
        if !dir.exists() {
            fs::create_dir_all(dir)
                .map_err(|e| format!("failed creating config dir {}: {e}", dir.display()))?;
        }
        let path = dir.join(COMPANION_V3_CMD_FILENAME);
        if super::is_symlink_or_reparse_path(&path) {
            return Err("companion_v3_cmd.json is a symlink or reparse point".to_owned());
        }
        update_companion_v3_cmd_file_in_place(dir, true, |raw| {
            let valid = !raw.trim().is_empty() && super::parse_companion_v3_cmd_queue(raw).is_some();
            let replacement = (!valid).then(|| EMPTY_COMPANION_V3_CMD_JSON.to_owned());
            Ok((replacement, ()))
        })?;
        if is_running_as_system() || is_running_as_admin() {
            let _ = apply_protected_handle_security(
                &path,
                COMPANION_V3_CMD_FILE_SDDL,
                false,
                true,
            );
        }
        Ok(())
    }

    pub(super) fn is_running_as_admin() -> bool {
        is_member_of_well_known_sid(WinBuiltinAdministratorsSid)
    }

    fn check_member_of_well_known_sid(sid_type: WELL_KNOWN_SID_TYPE) -> Option<bool> {
        // 4-byte aligned stack buffer large enough for any Windows SID (`SECURITY_MAX_SID_SIZE` = 68).
        let mut sid_buf = [0u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)];
        let mut sid_len = std::mem::size_of_val(&sid_buf) as u32;
        let sid = PSID(sid_buf.as_mut_ptr().cast());

        // SAFETY: `sid_buf` is valid writable memory of size `sid_len` bytes.
        unsafe { CreateWellKnownSid(sid_type, PSID::default(), sid, &mut sid_len) }.ok()?;

        let mut is_member = FALSE;
        // SAFETY: `HANDLE::default()` (NULL) checks the calling thread/process effective token.
        unsafe { CheckTokenMembership(HANDLE::default(), sid, &mut is_member) }.ok()?;
        Some(is_member.as_bool())
    }

    fn is_member_of_well_known_sid(sid_type: WELL_KNOWN_SID_TYPE) -> bool {
        check_member_of_well_known_sid(sid_type).unwrap_or(false)
    }

    pub(super) fn shared_service_config_dir() -> Option<PathBuf> {
        let dir = program_data_velox_dir();
        if is_running_as_system() || dir.join(SERVICE_MODE_MARKER).is_file() {
            Some(dir)
        } else {
            None
        }
    }

    pub(super) struct UiPresenceGuardInner {
        handle: HandleGuard,
    }

    impl Drop for UiPresenceGuardInner {
        fn drop(&mut self) {
            // SAFETY: This guard is `!Send`/`!Sync` and owns the mutex acquired on this thread.
            let _ = unsafe { ReleaseMutex(self.handle.raw()) };
            signal_ui_wake_event();
        }
    }

    fn signal_ui_wake_event() {
        let name = to_wide_null(UI_WAKE_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        if let Ok(handle) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR::from_raw(name.as_ptr())) } {
            if let Some(guard) = HandleGuard::new(handle) {
                let _ = unsafe { SetEvent(guard.raw()) };
            }
        }
    }

    pub(super) fn acquire_ui_presence_guard() -> Option<UiPresenceGuardInner> {
        let name = to_wide_null(UI_ACTIVE_MUTEX);
        let access = SYNCHRONIZATION_ACCESS_RIGHTS(
            SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE_MASK,
        );
        // Retry briefly in case VeloxService is still creating the kernel object right after boot/install.
        let mut handle_opt = None;
        for attempt in 0..15 {
            // SAFETY: `name` is null-terminated UTF-16.
            match unsafe { OpenMutexW(access, false, PCWSTR::from_raw(name.as_ptr())) } {
                Ok(h) => {
                    handle_opt = HandleGuard::new(h);
                    break;
                }
                Err(_) if attempt + 1 < 15 => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => break,
            }
        }
        let handle = handle_opt?;
        // Wait up to 1.5s to acquire ownership cleanly (handles transient probes by VeloxService).
        // SAFETY: `handle.raw()` is a valid mutex handle.
        let wait = unsafe { WaitForSingleObject(handle.raw(), 1_500) };
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            signal_ui_wake_event();
            Some(UiPresenceGuardInner { handle })
        } else {
            None
        }
    }

    pub(super) fn is_system_host_running() -> bool {
        let name = to_wide_null(SYSTEM_HOST_ALIVE_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        match unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR::from_raw(name.as_ptr()),
            )
        } {
            Ok(handle) => {
                let _guard = HandleGuard::new(handle);
                true
            }
            Err(_) => false,
        }
    }

    pub(super) fn create_system_host_alive_guard() -> Option<HandleGuard> {
        let sd = match SecurityDescriptorGuard::from_sddl(SYSTEM_HOST_ALIVE_SDDL) {
            Ok(sd) => sd,
            Err(err) => {
                tracing::warn!(error = %err, "failed to create SDDL for VeloxSystemHostAlive");
                return None;
            }
        };
        let sa = sd.as_security_attributes();
        let name = to_wide_null(SYSTEM_HOST_ALIVE_EVENT);

        // SAFETY: `sa` points to `sd` which outlives `CreateEventW`; `name` is null-terminated UTF-16.
        let handle = match unsafe {
            CreateEventW(Some(&sa), true, true, PCWSTR::from_raw(name.as_ptr()))
        } {
            Ok(handle) => handle,
            Err(err) => {
                tracing::warn!(error = %err, "CreateEventW(VeloxSystemHostAlive) failed");
                return None;
            }
        };

        // SAFETY: `GetLastError` reads thread-local last error set by `CreateEventW`.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            tracing::debug!("Global\\VeloxSystemHostAlive already existed during handoff");
        }

        HandleGuard::new(handle)
    }

    pub(super) fn poll_system_host_stop_event() -> bool {
        let name = to_wide_null(SYSTEM_HOST_STOP_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        let Ok(handle) = (unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR::from_raw(name.as_ptr()),
            )
        }) else {
            return false;
        };
        let Some(guard) = HandleGuard::new(handle) else {
            return false;
        };
        // SAFETY: `guard.raw()` is a valid event handle opened with `SYNCHRONIZATION_SYNCHRONIZE`.
        unsafe { WaitForSingleObject(guard.raw(), 0) == WAIT_OBJECT_0 }
    }

    pub(super) fn request_elevated_ui_launch() -> bool {
        let name = to_wide_null(UI_REQUEST_LAUNCH_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        let Ok(handle) =
            (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR::from_raw(name.as_ptr())) })
        else {
            return false;
        };
        let Some(guard) = HandleGuard::new(handle) else {
            return false;
        };
        // SAFETY: `guard.raw()` is a valid event handle opened with `EVENT_MODIFY_STATE`.
        unsafe { SetEvent(guard.raw()) }.is_ok()
    }

    pub(super) fn poll_show_existing_ui_event() -> bool {
        let name = to_wide_null(UI_SHOW_EXISTING_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        let Ok(handle) = (unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR::from_raw(name.as_ptr()),
            )
        }) else {
            return false;
        };
        let Some(guard) = HandleGuard::new(handle) else {
            return false;
        };
        // SAFETY: Auto-reset event; `WaitForSingleObject(..., 0)` consumes the signal atomically.
        unsafe { WaitForSingleObject(guard.raw(), 0) == WAIT_OBJECT_0 }
    }

    pub(super) fn signal_kick_active_client() -> bool {
        let name = to_wide_null(KICK_ACTIVE_CLIENT_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        let Ok(handle) =
            (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR::from_raw(name.as_ptr())) })
        else {
            return false;
        };
        let Some(guard) = HandleGuard::new(handle) else {
            return false;
        };
        // SAFETY: `guard.raw()` is a valid event handle opened with `EVENT_MODIFY_STATE`.
        unsafe { SetEvent(guard.raw()) }.is_ok()
    }

    pub(super) fn poll_kick_active_client() -> bool {
        let name = to_wide_null(KICK_ACTIVE_CLIENT_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        let Ok(handle) = (unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR::from_raw(name.as_ptr()),
            )
        }) else {
            return false;
        };
        let Some(guard) = HandleGuard::new(handle) else {
            return false;
        };
        // SAFETY: Auto-reset event; `WaitForSingleObject(..., 0)` consumes the signal atomically.
        unsafe { WaitForSingleObject(guard.raw(), 0) == WAIT_OBJECT_0 }
    }

    pub(super) fn signal_kick_and_block_active_client() -> bool {
        let name = to_wide_null(KICK_AND_BLOCK_CLIENT_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        let Ok(handle) =
            (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR::from_raw(name.as_ptr())) })
        else {
            return false;
        };
        let Some(guard) = HandleGuard::new(handle) else {
            return false;
        };
        // SAFETY: `guard.raw()` is a valid event handle opened with `EVENT_MODIFY_STATE`.
        unsafe { SetEvent(guard.raw()) }.is_ok()
    }

    pub(super) fn poll_kick_and_block_active_client() -> bool {
        let name = to_wide_null(KICK_AND_BLOCK_CLIENT_EVENT);
        // SAFETY: `name` is null-terminated UTF-16.
        let Ok(handle) = (unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR::from_raw(name.as_ptr()),
            )
        }) else {
            return false;
        };
        let Some(guard) = HandleGuard::new(handle) else {
            return false;
        };
        // SAFETY: Auto-reset event; `WaitForSingleObject(..., 0)` consumes the signal atomically.
        unsafe { WaitForSingleObject(guard.raw(), 0) == WAIT_OBJECT_0 }
    }

    pub(super) fn create_or_open_admin_event(name: &str) -> Option<HandleGuard> {
        if let Ok(guard) = create_named_auto_event(name, APPROVAL_EVENT_SDDL) {
            return Some(guard);
        }
        let wide = to_wide_null(name);
        let access = SYNCHRONIZATION_ACCESS_RIGHTS(
            EVENT_MODIFY_STATE.0 | SYNCHRONIZATION_SYNCHRONIZE.0,
        );
        // SAFETY: `wide` is null-terminated UTF-16; requests minimal `EVENT_MODIFY_STATE | SYNCHRONIZE`.
        let raw = unsafe { OpenEventW(access, false, PCWSTR::from_raw(wide.as_ptr())) }.ok()?;
        HandleGuard::new(raw)
    }

    pub(super) fn signal_admin_event(name: &str) -> bool {
        let wide = to_wide_null(name);
        // SAFETY: `wide` is null-terminated UTF-16.
        if let Ok(raw) =
            unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR::from_raw(wide.as_ptr())) }
        {
            if let Some(guard) = HandleGuard::new(raw) {
                // SAFETY: `guard.raw()` is a valid event handle opened with `EVENT_MODIFY_STATE`.
                return unsafe { SetEvent(guard.raw()) }.is_ok();
            }
        }
        if let Ok(guard) = create_named_auto_event(name, APPROVAL_EVENT_SDDL) {
            // SAFETY: `guard.raw()` is a freshly created valid event handle.
            return unsafe { SetEvent(guard.raw()) }.is_ok();
        }
        false
    }

    pub(super) fn signal_existing_admin_event(name: &str) -> bool {
        let wide = to_wide_null(name);
        // SAFETY: `wide` is null-terminated UTF-16.
        let Ok(raw) =
            (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR::from_raw(wide.as_ptr())) })
        else {
            return false;
        };
        let Some(guard) = HandleGuard::new(raw) else {
            return false;
        };
        // SAFETY: `guard.raw()` is a valid event handle opened with `EVENT_MODIFY_STATE`.
        unsafe { SetEvent(guard.raw()) }.is_ok()
    }

    pub(super) fn poll_existing_admin_event(name: &str) -> bool {
        let wide = to_wide_null(name);
        // SAFETY: `wide` is null-terminated UTF-16.
        let Ok(raw) = (unsafe {
            OpenEventW(
                SYNCHRONIZATION_SYNCHRONIZE,
                false,
                PCWSTR::from_raw(wide.as_ptr()),
            )
        }) else {
            return false;
        };
        let Some(guard) = HandleGuard::new(raw) else {
            return false;
        };
        // SAFETY: Auto-reset event; `WaitForSingleObject(..., 0)` consumes signal atomically.
        unsafe { WaitForSingleObject(guard.raw(), 0) == WAIT_OBJECT_0 }
    }

    pub(super) fn reset_event_handle(guard: &HandleGuard) -> bool {
        // SAFETY: `guard.raw()` is a valid event handle owned by caller.
        unsafe { ResetEvent(guard.raw()) }.is_ok()
    }

    fn webcam_shm_sddl() -> String {
        if is_running_as_system() || is_running_as_admin() {
            WEBCAM_SHM_SYSTEM_SDDL.to_owned()
        } else if let Some(user_sid) = current_process_user_sid_string() {
            format!("{APPROVAL_EVENT_SDDL}(A;;GA;;;{user_sid})")
        } else {
            WEBCAM_SHM_SYSTEM_SDDL.to_owned()
        }
    }

    fn webcam_frame_event_sddl() -> String {
        if is_running_as_system() || is_running_as_admin() {
            WEBCAM_FRAME_EVENT_SYSTEM_SDDL.to_owned()
        } else if let Some(user_sid) = current_process_user_sid_string() {
            format!("{APPROVAL_EVENT_SDDL}(A;;GA;;;{user_sid})")
        } else {
            WEBCAM_FRAME_EVENT_SYSTEM_SDDL.to_owned()
        }
    }

    pub(super) struct WinWebcamShmPublisher {
        _mapping: HandleGuard,
        view_ptr: *mut u8,
        event: HandleGuard,
    }

    // SAFETY: `view_ptr` points to a kernel page-backed shared-memory section that remains mapped
    // for the lifetime of `WinWebcamShmPublisher` and is accessed strictly through lock-free
    // atomics inside `seqlock_write_webcam_frame`.
    unsafe impl Send for WinWebcamShmPublisher {}
    unsafe impl Sync for WinWebcamShmPublisher {}

    impl WinWebcamShmPublisher {
        pub(super) fn open_or_create() -> Result<Self, String> {
            let shm_sddl = webcam_shm_sddl();
            let sd = SecurityDescriptorGuard::from_sddl(&shm_sddl)?;
            let sa = sd.as_security_attributes();

            let try_create_shm = |name: &str| -> Result<HandleGuard, String> {
                let wide = to_wide_null(name);
                // SAFETY: Pagefile-backed `INVALID_HANDLE_VALUE` mapping with valid `SECURITY_ATTRIBUTES`.
                let raw = unsafe {
                    CreateFileMappingW(
                        INVALID_HANDLE_VALUE,
                        Some(&sa),
                        PAGE_READWRITE,
                        0,
                        WEBCAM_SHM_TOTAL_BYTES as u32,
                        PCWSTR::from_raw(wide.as_ptr()),
                    )
                }
                .map_err(|e| format!("CreateFileMappingW({name}) failed: {e}"))?;
                HandleGuard::new(raw)
                    .ok_or_else(|| format!("CreateFileMappingW({name}) returned null handle"))
            };

            let (mapping, use_local) = if super::is_portable_mode() {
                (try_create_shm(WEBCAM_SHM_NAME_LOCAL)?, true)
            } else {
                match try_create_shm(WEBCAM_SHM_NAME_GLOBAL) {
                    Ok(m) => (m, false),
                    Err(_) => (try_create_shm(WEBCAM_SHM_NAME_LOCAL)?, true),
                }
            };

            // SAFETY: `mapping.raw()` is a valid `512 KiB` `PAGE_READWRITE` section handle.
            let view = unsafe {
                MapViewOfFile(
                    mapping.raw(),
                    FILE_MAP_ALL_ACCESS,
                    0,
                    0,
                    WEBCAM_SHM_TOTAL_BYTES,
                )
            };
            if view.Value.is_null() {
                return Err(format!(
                    "MapViewOfFile(VeloxWebcamShm) failed: {:?}",
                    unsafe { GetLastError() }
                ));
            }

            let ev_name = if use_local {
                WEBCAM_FRAME_EVENT_LOCAL
            } else {
                WEBCAM_FRAME_EVENT_GLOBAL
            };
            let ev_sddl = webcam_frame_event_sddl();
            let open_modify = |name: &str| -> Option<HandleGuard> {
                let wide = to_wide_null(name);
                let access = SYNCHRONIZATION_ACCESS_RIGHTS(
                    EVENT_MODIFY_STATE.0 | SYNCHRONIZATION_SYNCHRONIZE.0,
                );
                let raw =
                    unsafe { OpenEventW(access, false, PCWSTR::from_raw(wide.as_ptr())) }.ok()?;
                HandleGuard::new(raw)
            };
            let event = match create_named_auto_event(ev_name, &ev_sddl) {
                Ok(ev) => ev,
                Err(_) => open_modify(ev_name)
                    .or_else(|| create_named_auto_event(WEBCAM_FRAME_EVENT_LOCAL, &ev_sddl).ok())
                    .or_else(|| open_modify(WEBCAM_FRAME_EVENT_LOCAL))
                    .ok_or_else(|| "failed to create or open VeloxWebcamFrame event".to_owned())?,
            };

            Ok(Self {
                _mapping: mapping,
                view_ptr: view.Value.cast::<u8>(),
                event,
            })
        }

        pub(super) fn publish_frame(
            &self,
            jpeg_bytes: &[u8],
            rotation_deg: u16,
            flags: u16,
            ts_ms: u64,
        ) -> Result<u32, String> {
            // SAFETY: `self.view_ptr` is page-aligned (`64 KiB` >= 8 bytes) and mapped for
            // `WEBCAM_SHM_TOTAL_BYTES` for the entire lifetime of `self`.
            let seq = unsafe {
                super::seqlock_write_webcam_frame(
                    self.view_ptr,
                    WEBCAM_SHM_TOTAL_BYTES,
                    jpeg_bytes,
                    rotation_deg,
                    flags,
                    ts_ms,
                )?
            };
            // SAFETY: `self.event.raw()` is a valid auto-reset event handle.
            let _ = unsafe { SetEvent(self.event.raw()) };
            let _ = signal_existing_admin_event(WEBCAM_FRAME_EVENT_LOCAL);
            Ok(seq)
        }
    }

    impl Drop for WinWebcamShmPublisher {
        fn drop(&mut self) {
            if !self.view_ptr.is_null() {
                // SAFETY: `self.view_ptr` was returned by `MapViewOfFile` in `open_or_create`.
                unsafe {
                    let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                        Value: self.view_ptr.cast(),
                    });
                }
            }
        }
    }

    pub(super) struct WinWebcamShmSubscriber {
        _mapping: HandleGuard,
        _frame_event: Option<HandleGuard>,
        view_ptr: *const u8,
    }

    // SAFETY: Read-only mapped view accessed exclusively via lock-free atomics in
    // `seqlock_read_webcam_frame`.
    unsafe impl Send for WinWebcamShmSubscriber {}
    unsafe impl Sync for WinWebcamShmSubscriber {}

    impl WinWebcamShmSubscriber {
        pub(super) fn open_frame_event_readonly() -> Option<HandleGuard> {
            let open_sync = |name: &str| -> Option<HandleGuard> {
                let wide = to_wide_null(name);
                // SAFETY: `wide` is NUL-terminated UTF-16; requests `SYNCHRONIZE` (`0x00100000`) ONLY.
                let raw = unsafe {
                    OpenEventW(
                        SYNCHRONIZATION_SYNCHRONIZE,
                        false,
                        PCWSTR::from_raw(wide.as_ptr()),
                    )
                }
                .ok()?;
                HandleGuard::new(raw)
            };
            if super::is_portable_mode() {
                open_sync(WEBCAM_FRAME_EVENT_LOCAL)
                    .or_else(|| open_sync(WEBCAM_FRAME_EVENT_GLOBAL))
            } else {
                open_sync(WEBCAM_FRAME_EVENT_GLOBAL)
                    .or_else(|| open_sync(WEBCAM_FRAME_EVENT_LOCAL))
            }
        }

        pub(super) fn open_existing() -> Option<Self> {
            let try_open = |name: &str| -> Option<HandleGuard> {
                let wide = to_wide_null(name);
                // SAFETY: `wide` is null-terminated UTF-16; requests read-only (`FILE_MAP_READ`) section access.
                let raw =
                    unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR::from_raw(wide.as_ptr())) }
                        .ok()?;
                HandleGuard::new(raw)
            };

            let mapping = if super::is_portable_mode() {
                try_open(WEBCAM_SHM_NAME_LOCAL).or_else(|| try_open(WEBCAM_SHM_NAME_GLOBAL))?
            } else {
                try_open(WEBCAM_SHM_NAME_GLOBAL).or_else(|| try_open(WEBCAM_SHM_NAME_LOCAL))?
            };

            // SAFETY: `mapping.raw()` is a valid read-only file-mapping handle.
            let view =
                unsafe { MapViewOfFile(mapping.raw(), FILE_MAP_READ, 0, 0, WEBCAM_SHM_TOTAL_BYTES) };
            if view.Value.is_null() {
                return None;
            }
            let frame_event = Self::open_frame_event_readonly();
            Some(Self {
                _mapping: mapping,
                _frame_event: frame_event,
                view_ptr: view.Value.cast::<u8>(),
            })
        }

        pub(super) fn read_latest(&self, last_seq: u32) -> Option<super::WebcamShmFrame> {
            // SAFETY: `self.view_ptr` is page-aligned and mapped for `WEBCAM_SHM_TOTAL_BYTES`.
            unsafe {
                super::seqlock_read_webcam_frame(self.view_ptr, WEBCAM_SHM_TOTAL_BYTES, last_seq)
            }
        }
    }

    impl Drop for WinWebcamShmSubscriber {
        fn drop(&mut self) {
            if !self.view_ptr.is_null() {
                // SAFETY: `self.view_ptr` was returned by `MapViewOfFile` in `open_existing`.
                unsafe {
                    let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                        Value: self.view_ptr as *mut c_void,
                    });
                }
            }
        }
    }

    pub(super) fn wait_for_webcam_frame_event(stop_flag: &AtomicBool, timeout_ms: u32) -> bool {
        if stop_flag.load(Ordering::Acquire) {
            return false;
        }
        let Some(guard) = WinWebcamShmSubscriber::open_frame_event_readonly() else {
            return false;
        };
        // SAFETY: Valid read-only `SYNCHRONIZE` event handle; blocks with 0% CPU until frame signal or timeout.
        unsafe { WaitForSingleObject(guard.raw(), timeout_ms) == WAIT_OBJECT_0 }
    }

    pub(super) fn signal_event_handle(guard: &HandleGuard) -> bool {
        // SAFETY: `guard.raw()` is a valid event handle owned by caller.
        unsafe { SetEvent(guard.raw()) }.is_ok()
    }

    pub(super) fn wait_event_handle(guard: &HandleGuard, timeout_ms: u32) -> bool {
        // SAFETY: `guard.raw()` is a valid event handle with `SYNCHRONIZE`.
        unsafe { WaitForSingleObject(guard.raw(), timeout_ms) == WAIT_OBJECT_0 }
    }

    pub(super) fn create_local_manual_event() -> Option<HandleGuard> {
        // SAFETY: Unnamed manual-reset event scoped strictly to the current process.
        let raw = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?;
        HandleGuard::new(raw)
    }

    pub(super) fn create_local_auto_event() -> Option<HandleGuard> {
        // SAFETY: Unnamed auto-reset event scoped strictly to the current process.
        let raw = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.ok()?;
        HandleGuard::new(raw)
    }

    pub(super) fn wait_two_event_handles(
        a: &HandleGuard,
        b: &HandleGuard,
        timeout_ms: u32,
    ) -> Option<usize> {
        let handles = [a.raw(), b.raw()];
        // SAFETY: Both handles are valid event handles alive for the duration of the wait.
        let res = unsafe { WaitForMultipleObjects(&handles, false, timeout_ms) };
        if res == WAIT_OBJECT_0 {
            Some(0)
        } else if res.0 == WAIT_OBJECT_0.0 + 1 {
            Some(1)
        } else {
            None
        }
    }

    fn xml_escape_attr(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        for ch in raw.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        out
    }

    fn build_autostart_task_xml(exe_path: &Path) -> String {
        let exe_escaped = xml_escape_attr(&exe_path.to_string_lossy());
        let work_dir_escaped = xml_escape_attr(
            &exe_path
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo>\r\n\
    <Description>Avvia automaticamente Velox come Amministratore al login di Windows (senza UAC).</Description>\r\n\
  </RegistrationInfo>\r\n\
  <Triggers>\r\n\
    <LogonTrigger>\r\n\
      <Enabled>true</Enabled>\r\n\
    </LogonTrigger>\r\n\
  </Triggers>\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
      <GroupId>S-1-5-32-544</GroupId>\r\n\
      <RunLevel>HighestAvailable</RunLevel>\r\n\
    </Principal>\r\n\
  </Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>false</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
    <Priority>7</Priority>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>{exe_escaped}</Command>\r\n\
      <Arguments>{AUTOSTART_ARG}</Arguments>\r\n\
      <WorkingDirectory>{work_dir_escaped}</WorkingDirectory>\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n"
        )
    }

    fn delete_autostart_task() {
        let _ = run_system32_silent(
            "schtasks.exe",
            &[
                "/Delete".to_owned(),
                "/TN".to_owned(),
                AUTOSTART_TASK_NAME.to_owned(),
                "/F".to_owned(),
            ],
        );
    }

    fn autostart_target_exe() -> Result<PathBuf, String> {
        let installed = installed_service_exe_path();
        if !super::is_symlink_or_reparse_path(&installed)
            && velox_core::file_sync::ensure_no_reparse_in_path_chain(&installed).is_ok()
            && installed.is_file()
        {
            Ok(installed)
        } else {
            Err(format!(
                "autostart requires installed Velox binary under Program Files ({})",
                installed.display()
            ))
        }
    }

    const USER_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const USER_STARTUP_APPROVED_KEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    /// `StartupApproved` binary blob marking an entry as enabled (first byte even = enabled).
    const STARTUP_APPROVED_ENABLED: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    const MAX_REG_VALUE_BYTES: u32 = 8 * 1024;

    fn reg_read_value(root: HKEY, subkey: &str, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
        let subkey_w = to_wide_null(subkey);
        let name_w = to_wide_null(name);
        let mut hkey_raw = HKEY::default();
        // SAFETY: Opens an existing key read-only; handle is owned by `RegKeyGuard`.
        let open = unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR::from_raw(subkey_w.as_ptr()),
                0,
                KEY_QUERY_VALUE,
                &mut hkey_raw,
            )
        };
        if open.is_err() {
            return None;
        }
        let key = RegKeyGuard(hkey_raw);
        let mut ty = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        // SAFETY: Size probe with null data buffer.
        let probe = unsafe {
            RegQueryValueExW(
                key.raw(),
                PCWSTR::from_raw(name_w.as_ptr()),
                None,
                Some(&mut ty),
                None,
                Some(&mut size),
            )
        };
        if probe.is_err() || size > MAX_REG_VALUE_BYTES {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        // SAFETY: `data` holds exactly `size` writable bytes as reported by the probe.
        let read = unsafe {
            RegQueryValueExW(
                key.raw(),
                PCWSTR::from_raw(name_w.as_ptr()),
                None,
                Some(&mut ty),
                Some(data.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if read.is_err() {
            return None;
        }
        data.truncate(size as usize);
        Some((ty, data))
    }

    fn reg_write_value(
        root: HKEY,
        subkey: &str,
        name: &str,
        ty: REG_VALUE_TYPE,
        data: &[u8],
    ) -> Result<(), String> {
        let subkey_w = to_wide_null(subkey);
        let name_w = to_wide_null(name);
        let mut hkey_raw = HKEY::default();
        // SAFETY: Opens/creates a per-user key with `KEY_SET_VALUE`; owned by `RegKeyGuard`.
        unsafe {
            RegCreateKeyExW(
                root,
                PCWSTR::from_raw(subkey_w.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey_raw,
                None,
            )
        }
        .ok()
        .map_err(|e| format!("RegCreateKeyExW({subkey}) fallito: {e}"))?;
        let key = RegKeyGuard(hkey_raw);
        // SAFETY: `key.raw()` is a valid writable key; `data` is a borrowed byte slice.
        unsafe {
            RegSetValueExW(
                key.raw(),
                PCWSTR::from_raw(name_w.as_ptr()),
                0,
                ty,
                Some(data),
            )
        }
        .ok()
        .map_err(|e| format!("RegSetValueExW({name}) fallito: {e}"))
    }

    fn reg_delete_value(root: HKEY, subkey: &str, name: &str) {
        let subkey_w = to_wide_null(subkey);
        let name_w = to_wide_null(name);
        let mut hkey_raw = HKEY::default();
        // SAFETY: Opens an existing key with `KEY_SET_VALUE`; owned by `RegKeyGuard`.
        let open = unsafe {
            RegOpenKeyExW(
                root,
                PCWSTR::from_raw(subkey_w.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut hkey_raw,
            )
        };
        if open.is_err() {
            return;
        }
        let key = RegKeyGuard(hkey_raw);
        // SAFETY: Deleting a named value on a valid key; missing values are ignored.
        let _ = unsafe { RegDeleteValueW(key.raw(), PCWSTR::from_raw(name_w.as_ptr())) };
    }

    const EXPLORER_MENU_FILE_SEND_KEY: &str = r"Software\Classes\*\shell\VeloxSend";
    const EXPLORER_MENU_FILE_QR_KEY: &str = r"Software\Classes\*\shell\VeloxQrShare";
    const EXPLORER_MENU_DIR_SEND_KEY: &str = r"Software\Classes\Directory\shell\VeloxSend";

    fn reg_set_sz(root: HKEY, subkey: &str, name: &str, value: &str) -> Result<(), String> {
        let wide = to_wide_null(value);
        let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
        reg_write_value(root, subkey, name, REG_SZ, &bytes)
    }

    fn reg_delete_tree_if_exists(root: HKEY, subkey: &str) -> Result<(), String> {
        let subkey_w = to_wide_null(subkey);
        // SAFETY: Deleting a specific owned `HKCU\Software\Classes\...\Velox*` subkey tree.
        let status = unsafe { RegDeleteTreeW(root, PCWSTR::from_raw(subkey_w.as_ptr())) };
        // `ERROR_FILE_NOT_FOUND` (2) / `ERROR_PATH_NOT_FOUND` (3) mean already uninstalled.
        if status == NO_ERROR || status.0 == 2 || status.0 == 3 {
            Ok(())
        } else {
            Err(format!("RegDeleteTreeW({subkey}) fallito: {:?}", status))
        }
    }

    pub(super) fn is_explorer_context_menu_installed_native() -> bool {
        if is_running_as_system() {
            return false;
        }
        let check_key = |subkey: &str| {
            let cmd_key = format!(r"{subkey}\command");
            matches!(
                reg_read_value(HKEY_CURRENT_USER, &cmd_key, ""),
                Some((ty, data)) if (ty == REG_SZ || ty == REG_EXPAND_SZ) && !data.is_empty()
            )
        };
        check_key(EXPLORER_MENU_FILE_SEND_KEY)
            && check_key(EXPLORER_MENU_FILE_QR_KEY)
            && check_key(EXPLORER_MENU_DIR_SEND_KEY)
    }

    pub(super) fn install_explorer_context_menu_native(exe_path: &Path) -> Result<(), String> {
        if super::is_portable_mode() {
            return Err("disabled in Portable mode".to_owned());
        }
        if is_running_as_system() {
            return Err("cannot install per-user Explorer context menu as LocalSystem".to_owned());
        }
        if super::is_symlink_or_reparse_path(exe_path)
            || velox_core::file_sync::ensure_no_reparse_in_path_chain(exe_path).is_err()
            || !exe_path.is_file()
        {
            return Err("invalid Velox executable path for Explorer context menu".to_owned());
        }
        let exe_str = exe_path
            .to_str()
            .ok_or_else(|| "executable path is not valid UTF-8".to_owned())?
            .trim();
        if exe_str.is_empty()
            || exe_str.contains('"')
            || exe_str.chars().any(char::is_control)
        {
            return Err("executable path contains disallowed characters".to_owned());
        }
        let icon_val = format!("{exe_str},0");
        let send_cmd = format!("\"{exe_str}\" --send-file \"%1\"");
        let qr_cmd = format!("\"{exe_str}\" --qr-share \"%1\"");

        let entries: [(&str, &str, &str); 3] = [
            (
                EXPLORER_MENU_FILE_SEND_KEY,
                crate::i18n::tr("Invia con Velox"),
                &send_cmd,
            ),
            (
                EXPLORER_MENU_FILE_QR_KEY,
                crate::i18n::tr("Condividi via QR (Velox)"),
                &qr_cmd,
            ),
            (
                EXPLORER_MENU_DIR_SEND_KEY,
                crate::i18n::tr("Invia cartella con Velox"),
                &send_cmd,
            ),
        ];

        for (key, label, cmd) in entries {
            reg_set_sz(HKEY_CURRENT_USER, key, "", label)?;
            reg_set_sz(HKEY_CURRENT_USER, key, "Icon", &icon_val)?;
            let cmd_subkey = format!(r"{key}\command");
            reg_set_sz(HKEY_CURRENT_USER, &cmd_subkey, "", cmd)?;
        }
        Ok(())
    }

    pub(super) fn uninstall_explorer_context_menu_native() -> Result<(), String> {
        if is_running_as_system() {
            return Ok(());
        }
        let mut first_err: Option<String> = None;
        for key in [
            EXPLORER_MENU_FILE_SEND_KEY,
            EXPLORER_MENU_FILE_QR_KEY,
            EXPLORER_MENU_DIR_SEND_KEY,
        ] {
            if let Err(err) = reg_delete_tree_if_exists(HKEY_CURRENT_USER, key) {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    pub(super) fn user_startup_entry_state_native() -> super::UserStartupEntryState {
        use super::UserStartupEntryState as S;
        // `HKCU` of `LocalSystem` is not the interactive user's hive: never touch it.
        if is_running_as_system() {
            return S::Missing;
        }
        match reg_read_value(HKEY_CURRENT_USER, USER_RUN_KEY, USER_RUN_VALUE_NAME) {
            Some((ty, _)) if ty == REG_SZ || ty == REG_EXPAND_SZ => {}
            _ => return S::Missing,
        }
        match reg_read_value(
            HKEY_CURRENT_USER,
            USER_STARTUP_APPROVED_KEY,
            USER_RUN_VALUE_NAME,
        ) {
            Some((ty, data)) if ty == REG_BINARY && super::startup_approved_blob_is_disabled(&data) => {
                S::DisabledByUser
            }
            _ => S::Enabled,
        }
    }

    fn write_user_run_entry(target_exe: &Path) -> Result<(), String> {
        let command = super::build_user_run_command(target_exe);
        let mut bytes = Vec::with_capacity((command.len() + 1) * 2);
        for unit in command.encode_utf16().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        reg_write_value(
            HKEY_CURRENT_USER,
            USER_RUN_KEY,
            USER_RUN_VALUE_NAME,
            REG_SZ,
            &bytes,
        )?;
        // Explicit enable from Velox clears any previous Task Manager "Disabilitato" state.
        reg_write_value(
            HKEY_CURRENT_USER,
            USER_STARTUP_APPROVED_KEY,
            USER_RUN_VALUE_NAME,
            REG_BINARY,
            &STARTUP_APPROVED_ENABLED,
        )
    }

    fn delete_user_run_entry(force: bool) {
        if is_running_as_system() {
            return;
        }
        // Keep an entry the user disabled in Task Manager so it stays listed as "Disabilitato".
        if !force
            && user_startup_entry_state_native() == super::UserStartupEntryState::DisabledByUser
        {
            return;
        }
        reg_delete_value(HKEY_CURRENT_USER, USER_RUN_KEY, USER_RUN_VALUE_NAME);
        reg_delete_value(
            HKEY_CURRENT_USER,
            USER_STARTUP_APPROVED_KEY,
            USER_RUN_VALUE_NAME,
        );
    }

    pub(super) fn remove_user_run_entry_native() {
        delete_user_run_entry(true);
    }

    pub(super) fn remove_autostart_task_native() {
        if is_running_as_admin() || is_running_as_system() {
            delete_autostart_task();
        }
    }

    pub(super) fn reconcile_user_autostart_native(setting_enabled: bool) -> bool {
        use super::UserStartupEntryState as S;
        if super::is_portable_mode() {
            return false;
        }
        if is_running_as_system() || !is_running_as_admin() {
            return setting_enabled;
        }
        let state = user_startup_entry_state_native();
        let desired = super::reconciled_autostart_desired(state, setting_enabled);
        // `schtasks.exe` takes ~100-300 ms: never block the UI thread on it.
        let _ = std::thread::Builder::new()
            .name("velox-autostart-sync".to_owned())
            .spawn(move || {
                if desired {
                    if let Err(err) = configure_windows_autostart_native(true) {
                        tracing::warn!(error = %err, "sincronizzazione avvio automatico fallita");
                    }
                } else if state == S::DisabledByUser {
                    // Honour Task Manager: keep the visible (disabled) entry, drop the elevated task.
                    delete_autostart_task();
                } else {
                    delete_autostart_task();
                    delete_user_run_entry(false);
                }
            });
        desired
    }

    pub(super) fn configure_windows_autostart_native(enabled: bool) -> Result<(), String> {
        if super::is_portable_mode() {
            return Err("disabled in Portable mode".to_owned());
        }
        if !enabled {
            delete_autostart_task();
            delete_user_run_entry(false);
            return Ok(());
        }
        if !(is_running_as_admin() || is_running_as_system()) {
            return Err(crate::i18n::tr(
                "Privilegi Amministratore richiesti per configurare l'avvio automatico.",
            )
            .to_owned());
        }
        let target_exe = autostart_target_exe()?;
        if !is_running_as_system() {
            // Visible entry in Task Manager → "App di avvio" / Impostazioni → App → Avvio.
            write_user_run_entry(&target_exe)?;
        }
        let xml = build_autostart_task_xml(&target_exe);
        let mut utf16_bytes = Vec::with_capacity(2 + xml.len() * 2);
        utf16_bytes.extend_from_slice(&[0xFF, 0xFE]); // UTF-16LE BOM for schtasks /XML
        for unit in xml.encode_utf16() {
            utf16_bytes.extend_from_slice(&unit.to_le_bytes());
        }

        let seq = super::LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let xml_path = std::env::temp_dir().join(format!(
            "velox_autostart_{}_{seq}.xml",
            std::process::id()
        ));
        fs::write(&xml_path, &utf16_bytes)
            .map_err(|e| format!("scrittura XML Task Scheduler fallita: {e}"))?;
        let _ = restrict_file_to_system_and_admins(&xml_path);

        let code = run_system32_silent(
            "schtasks.exe",
            &[
                "/Create".to_owned(),
                "/TN".to_owned(),
                AUTOSTART_TASK_NAME.to_owned(),
                "/XML".to_owned(),
                xml_path.to_string_lossy().into_owned(),
                "/F".to_owned(),
            ],
        );
        let _ = fs::remove_file(&xml_path);

        match code {
            Some(0) => {
                tracing::info!(
                    task = AUTOSTART_TASK_NAME,
                    exe = %target_exe.display(),
                    "Velox elevated Windows autostart enabled"
                );
                Ok(())
            }
            Some(c) => Err(format!("schtasks /Create VeloxAutostart fallito (exit {c})")),
            None => Err("impossibile eseguire schtasks.exe".to_owned()),
        }
    }

    pub(super) fn is_windows_autostart_enabled_native() -> bool {
        matches!(
            run_system32_silent(
                "schtasks.exe",
                &[
                    "/Query".to_owned(),
                    "/TN".to_owned(),
                    AUTOSTART_TASK_NAME.to_owned(),
                ],
            ),
            Some(0)
        )
    }

    pub(super) fn launch_current_exe_elevated_uac(extra_args: &[OsString]) -> Result<(), String> {
        let exe = std::env::current_exe()
            .map_err(|e| format!("std::env::current_exe fallito: {e}"))?;
        let verb_w = to_wide_null("runas");
        let exe_w = to_wide_null_os(exe.as_os_str());
        let mut params_str = Vec::new();
        for (idx, arg) in extra_args.iter().enumerate() {
            if idx > 0 {
                params_str.push(b' ' as u16);
            }
            append_quoted_windows_arg(&mut params_str, arg, true);
        }
        params_str.push(0);
        let params_pcwstr = if extra_args.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR::from_raw(params_str.as_ptr())
        };
        let work_dir_w = exe.parent().map(|p| to_wide_null_os(p.as_os_str()));
        let work_dir_pcwstr = work_dir_w
            .as_ref()
            .map_or(PCWSTR::null(), |w| PCWSTR::from_raw(w.as_ptr()));

        // SAFETY: All wide string buffers live until after `ShellExecuteW` returns.
        let hinst = unsafe {
            ShellExecuteW(
                HWND::default(),
                PCWSTR::from_raw(verb_w.as_ptr()),
                PCWSTR::from_raw(exe_w.as_ptr()),
                params_pcwstr,
                work_dir_pcwstr,
                SW_SHOWNORMAL,
            )
        };
        if (hinst.0 as isize) <= 32 {
            return Err(format!(
                "ShellExecuteW(runas) fallito o annullato (code {})",
                hinst.0 as isize
            ));
        }
        Ok(())
    }

    pub(super) fn sync_thread_to_active_input_desktop() -> DesktopSyncResult {
        // SAFETY: Opens a new handle to the active input desktop (Default, Winlogon, etc.).
        let input_desk = match unsafe {
            OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCH_RIGHTS)
        }
        .or_else(|_| unsafe {
            OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_MAXIMUM_ALLOWED)
        }) {
            Ok(desk) => DesktopGuard(desk),
            Err(err) => {
                return DesktopSyncResult::Failed(format!("OpenInputDesktop failed: {err}"));
            }
        };

        let input_name = match query_desktop_name(input_desk.raw()) {
            Ok(name) => name,
            Err(err) => return DesktopSyncResult::Failed(err),
        };

        // SAFETY: `GetThreadDesktop` returns a borrowed handle owned by the system (must NOT be closed).
        let current_desk = match unsafe { GetThreadDesktop(GetCurrentThreadId()) } {
            Ok(desk) => desk,
            Err(err) => {
                return DesktopSyncResult::Failed(format!("GetThreadDesktop failed: {err}"));
            }
        };

        if let Ok(current_name) = query_desktop_name(current_desk) {
            if current_name.eq_ignore_ascii_case(&input_name) {
                return DesktopSyncResult::Unchanged;
            }
        }

        // SAFETY: `input_desk.raw()` is a valid `HDESK` opened via `OpenInputDesktop`.
        if let Err(err) = unsafe { SetThreadDesktop(input_desk.raw()) } {
            return DesktopSyncResult::Failed(format!(
                "SetThreadDesktop({input_name}) failed: {err}"
            ));
        }

        // Transfer ownership to TLS so the previously owned desktop (now detached from this thread)
        // is immediately closed via `CloseDesktop`, avoiding handle leaks across UAC/Lock cycles.
        let adopted = DesktopGuard(input_desk.into_raw());
        OWNED_THREAD_DESKTOP.with(|slot| {
            *slot.borrow_mut() = Some(adopted);
        });

        DesktopSyncResult::Switched(input_name)
    }

    fn query_desktop_name(hdesk: HDESK) -> Result<String, String> {
        let mut stack_buf = [0u16; 256];
        let mut needed_bytes = 0u32;
        let cap_bytes = std::mem::size_of_val(&stack_buf) as u32;

        // SAFETY: `HANDLE(hdesk.0)` is a valid desktop object handle and `stack_buf` is valid writable memory.
        let res = unsafe {
            GetUserObjectInformationW(
                HANDLE(hdesk.0),
                UOI_NAME,
                Some(stack_buf.as_mut_ptr().cast()),
                cap_bytes,
                Some(&mut needed_bytes),
            )
        };

        match res {
            Ok(()) => Ok(decode_utf16_bytes(&stack_buf, needed_bytes)),
            Err(err) => {
                // SAFETY: Check if a larger buffer was requested.
                if unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER
                    && needed_bytes > 0
                    && needed_bytes <= 4096
                {
                    let mut heap_buf = vec![0u16; (needed_bytes as usize).div_ceil(2)];
                    let mut actual_bytes = 0u32;
                    unsafe {
                        GetUserObjectInformationW(
                            HANDLE(hdesk.0),
                            UOI_NAME,
                            Some(heap_buf.as_mut_ptr().cast()),
                            (heap_buf.len() * 2) as u32,
                            Some(&mut actual_bytes),
                        )
                    }
                    .map_err(|e| format!("GetUserObjectInformationW(UOI_NAME) retry failed: {e}"))?;
                    Ok(decode_utf16_bytes(&heap_buf, actual_bytes))
                } else {
                    Err(format!("GetUserObjectInformationW(UOI_NAME) failed: {err}"))
                }
            }
        }
    }

    fn decode_utf16_bytes(buf: &[u16], byte_len: u32) -> String {
        let unit_count = (byte_len as usize / 2).min(buf.len());
        let slice = &buf[..unit_count];
        let trimmed_len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        String::from_utf16_lossy(&slice[..trimmed_len])
    }

    pub(super) fn inject_ctrl_alt_del_sas() -> Result<(), String> {
        let dll = to_wide_null("sas.dll");
        // SAFETY: Loads `sas.dll` exclusively from `%SystemRoot%\System32` (prevents DLL hijacking).
        let module = unsafe {
            LoadLibraryExW(
                PCWSTR::from_raw(dll.as_ptr()),
                HANDLE::default(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| format!("LoadLibraryExW(sas.dll) failed: {e}"))?;
        let guard = LibraryGuard(module);

        // SAFETY: `guard.0` is a valid loaded `HMODULE` and `c"SendSAS"` is null-terminated ASCII.
        let proc = unsafe { GetProcAddress(guard.0, PCSTR::from_raw(c"SendSAS".as_ptr().cast())) }
            .ok_or_else(|| "GetProcAddress(SendSAS) returned null".to_owned())?;

        type SendSasFn = unsafe extern "system" fn(i32);
        // SAFETY: `sas.dll!SendSAS` has signature `VOID WINAPI SendSAS(BOOL AsUser)` (`i32`, `0` = `FALSE`).
        let send_sas: SendSasFn =
            unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, SendSasFn>(proc) };
        // SAFETY: Invokes Windows Secure Attention Sequence as a service (`AsUser = FALSE`).
        unsafe { send_sas(0) };
        Ok(())
    }

    pub(super) fn restrict_file_to_system_and_admins(path: &Path) -> Result<(), String> {
        apply_protected_file_dacl(path, FILE_SYSTEM_AND_ADMINS_ONLY_SDDL)
    }

    pub(super) fn allow_authenticated_users_read(path: &Path) {
        if let Err(err) = apply_protected_file_dacl(path, FILE_AUTHENTICATED_USERS_READ_SDDL) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to apply Authenticated Users read-only DACL"
            );
        }
    }

    fn apply_protected_file_dacl(path: &Path, sddl: &str) -> Result<(), String> {
        apply_protected_handle_security(path, sddl, false, false)
    }

    fn enable_admin_security_privileges() {
        let mut token_raw = HANDLE::default();
        // SAFETY: Opens current process token strictly to enable owner/backup/restore privileges.
        if unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                &mut token_raw,
            )
        }
        .is_err()
        {
            return;
        }
        let Some(token) = HandleGuard::new(token_raw) else {
            return;
        };
        for priv_name in [SE_TAKE_OWNERSHIP_NAME, SE_BACKUP_NAME, SE_RESTORE_NAME] {
            let mut luid = LUID::default();
            if unsafe { LookupPrivilegeValueW(PCWSTR::null(), priv_name, &mut luid) }.is_err() {
                continue;
            }
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            // SAFETY: `tp` is valid stack storage with `PrivilegeCount == 1`.
            let _ = unsafe { AdjustTokenPrivileges(token.raw(), false, Some(&tp), 0, None, None) };
        }
    }

    fn build_well_known_sid_buf(
        sid_type: WELL_KNOWN_SID_TYPE,
    ) -> Result<[u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)], String> {
        let mut buf = [0u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)];
        let mut sid_len = std::mem::size_of_val(&buf) as u32;
        let sid = PSID(buf.as_mut_ptr().cast());
        // SAFETY: `buf` is 4-byte aligned with capacity `SECURITY_MAX_SID_SIZE`.
        unsafe { CreateWellKnownSid(sid_type, PSID::default(), sid, &mut sid_len) }
            .map_err(|e| format!("CreateWellKnownSid failed: {e}"))?;
        Ok(buf)
    }

    /// Returns `true` iff the open handle's NTFS owner SID is `NT AUTHORITY\SYSTEM` or
    /// `BUILTIN\Administrators`. Fails closed (`false`) on any query error.
    fn is_handle_owner_trusted(handle: HANDLE) -> bool {
        let mut owner_sid = PSID::default();
        let mut sd_raw = PSECURITY_DESCRIPTOR::default();
        // SAFETY: Queries owner SID from an open handle; `sd_raw` is freed by `SecurityDescriptorGuard`.
        let err = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&mut owner_sid),
                None,
                None,
                None,
                Some(&mut sd_raw),
            )
        };
        if err != NO_ERROR || sd_raw.0.is_null() || owner_sid.0.is_null() {
            if !sd_raw.0.is_null() {
                let _sd_guard = SecurityDescriptorGuard(sd_raw);
            }
            return false;
        }
        let _sd_guard = SecurityDescriptorGuard(sd_raw);

        let Ok(mut sys_buf) = build_well_known_sid_buf(WinLocalSystemSid) else {
            return false;
        };
        let Ok(mut adm_buf) = build_well_known_sid_buf(WinBuiltinAdministratorsSid) else {
            return false;
        };
        let sys_sid = PSID(sys_buf.as_mut_ptr().cast());
        let adm_sid = PSID(adm_buf.as_mut_ptr().cast());

        // SAFETY: All SIDs are valid and alive (`owner_sid` lives in `_sd_guard`).
        unsafe { EqualSid(owner_sid, sys_sid).is_ok() || EqualSid(owner_sid, adm_sid).is_ok() }
    }

    /// Inspects an existing non-reparse path's NTFS Owner without following symlinks/junctions.
    /// Returns `Ok(true)` if owned by `SYSTEM`/`Administrators`, `Ok(false)` if owned by a
    /// non-privileged user or if `Administrators` was stripped from its DACL (`ERROR_ACCESS_DENIED`).
    fn is_existing_path_owner_trusted(path: &Path) -> Result<bool, String> {
        let path_w = to_wide_null_os(path.as_os_str());
        // SAFETY: Opens `path` with minimal `READ_CONTROL` and `FILE_FLAG_OPEN_REPARSE_POINT`.
        match unsafe {
            CreateFileW(
                PCWSTR::from_raw(path_w.as_ptr()),
                READ_CONTROL.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                HANDLE::default(),
            )
        } {
            Ok(raw) => {
                let Some(handle) = HandleGuard::new(raw) else {
                    return Ok(false);
                };
                let mut info = BY_HANDLE_FILE_INFORMATION::default();
                if unsafe { GetFileInformationByHandle(handle.raw(), &mut info) }.is_err() {
                    return Ok(false);
                }
                if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
                    return Err(format!("reparse point rilevato su {}", path.display()));
                }
                Ok(is_handle_owner_trusted(handle.raw()))
            }
            Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_ACCESS_DENIED) => {
                // If an elevated Admin cannot even read the security descriptor, an unprivileged
                // creator stripped Administrators from the DACL => treat as untrusted.
                Ok(false)
            }
            Err(err) => Err(format!("CreateFileW(READ_CONTROL, {}) failed: {err}", path.display())),
        }
    }

    /// Applies a protected NTFS DACL (and optionally reassigns Owner to `SYSTEM` or `Administrators`)
    /// strictly via an open non-reparse handle (`CreateFileW(FILE_FLAG_OPEN_REPARSE_POINT)` +
    /// `GetFileInformationByHandle` + `SetSecurityInfo`), eliminating path-based symlink TOCTOU.
    ///
    /// When `take_ownership` is `true` and a pre-created object stripped `Administrators` from its
    /// DACL (`ERROR_ACCESS_DENIED`), performs the official 2-step Win32 Take Ownership flow:
    /// Step 1 opens strictly with `WRITE_OWNER` to set Owner, Step 2 reopens with `READ_CONTROL | WRITE_DAC`.
    fn apply_protected_handle_security(
        path: &Path,
        sddl: &str,
        expect_dir: bool,
        take_ownership: bool,
    ) -> Result<(), String> {
        let sd = SecurityDescriptorGuard::from_sddl(sddl)?;
        let mut dacl_present = FALSE;
        let mut dacl_ptr: *mut ACL = std::ptr::null_mut();
        let mut dacl_defaulted = FALSE;

        // SAFETY: `sd.raw()` is a valid security descriptor owned by `sd` for the duration of this call.
        unsafe {
            GetSecurityDescriptorDacl(
                sd.raw(),
                &mut dacl_present,
                &mut dacl_ptr,
                &mut dacl_defaulted,
            )
        }
        .map_err(|e| format!("GetSecurityDescriptorDacl failed: {e}"))?;

        if !dacl_present.as_bool() || dacl_ptr.is_null() {
            return Err("SDDL did not produce a non-null DACL".to_owned());
        }

        let owner_sid_type = if is_running_as_system() {
            WinLocalSystemSid
        } else {
            WinBuiltinAdministratorsSid
        };
        let mut owner_buf = if take_ownership {
            Some(build_well_known_sid_buf(owner_sid_type)?)
        } else {
            None
        };
        let owner_sid = owner_buf
            .as_mut()
            .map_or(PSID::default(), |b| PSID(b.as_mut_ptr().cast()));

        let path_wide = to_wide_null_os(path.as_os_str());
        let open_flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        let share_flags = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

        let access_mask = if take_ownership {
            READ_CONTROL.0 | WRITE_DAC.0 | WRITE_OWNER.0
        } else {
            READ_CONTROL.0 | WRITE_DAC.0
        };

        let mut owner_already_set = false;
        let handle = match unsafe {
            CreateFileW(
                PCWSTR::from_raw(path_wide.as_ptr()),
                access_mask,
                share_flags,
                None,
                OPEN_EXISTING,
                open_flags,
                HANDLE::default(),
            )
        } {
            Ok(raw) => HandleGuard::new(raw)
                .ok_or_else(|| format!("CreateFileW({}) returned invalid handle", path.display()))?,
            Err(err)
                if take_ownership
                    && WIN32_ERROR::from_error(&err) == Some(ERROR_ACCESS_DENIED) =>
            {
                // Step 1: open exclusively with `WRITE_OWNER` (enabled by `SeTakeOwnershipPrivilege`).
                let raw_owner = unsafe {
                    CreateFileW(
                        PCWSTR::from_raw(path_wide.as_ptr()),
                        WRITE_OWNER.0,
                        share_flags,
                        None,
                        OPEN_EXISTING,
                        open_flags,
                        HANDLE::default(),
                    )
                }
                .map_err(|e| format!("CreateFileW(WRITE_OWNER, {}) failed: {e}", path.display()))?;
                let owner_guard = HandleGuard::new(raw_owner).ok_or_else(|| {
                    format!("CreateFileW(WRITE_OWNER, {}) returned invalid handle", path.display())
                })?;
                // Verify non-reparse even before taking ownership.
                let mut pre_info = BY_HANDLE_FILE_INFORMATION::default();
                if unsafe { GetFileInformationByHandle(owner_guard.raw(), &mut pre_info) }.is_ok()
                    && (pre_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
                {
                    return Err(format!(
                        "rifiutato reparse point/symlink su {}",
                        path.display()
                    ));
                }
                let set_owner_err = unsafe {
                    SetSecurityInfo(
                        owner_guard.raw(),
                        SE_FILE_OBJECT,
                        OWNER_SECURITY_INFORMATION,
                        owner_sid,
                        PSID::default(),
                        None,
                        None,
                    )
                };
                set_owner_err.ok().map_err(|e| {
                    format!("SetSecurityInfo(OWNER, {}) failed: {e}", path.display())
                })?;
                drop(owner_guard);
                owner_already_set = true;

                // Step 2: reopen with `READ_CONTROL | WRITE_DAC` (implicitly granted to new Owner).
                let raw_dacl = unsafe {
                    CreateFileW(
                        PCWSTR::from_raw(path_wide.as_ptr()),
                        READ_CONTROL.0 | WRITE_DAC.0,
                        share_flags,
                        None,
                        OPEN_EXISTING,
                        open_flags,
                        HANDLE::default(),
                    )
                }
                .map_err(|e| format!("CreateFileW(WRITE_DAC, {}) failed: {e}", path.display()))?;
                HandleGuard::new(raw_dacl).ok_or_else(|| {
                    format!("CreateFileW(WRITE_DAC, {}) returned invalid handle", path.display())
                })?
            }
            Err(err) => {
                return Err(format!("CreateFileW({}) failed: {err}", path.display()));
            }
        };

        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `handle` is valid and `info` is valid out storage.
        unsafe { GetFileInformationByHandle(handle.raw(), &mut info) }
            .map_err(|e| format!("GetFileInformationByHandle({}) failed: {e}", path.display()))?;

        if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            return Err(format!(
                "rifiutato reparse point/symlink su {}",
                path.display()
            ));
        }
        let is_dir = (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
        if is_dir != expect_dir {
            return Err(format!(
                "tipo oggetto inatteso su {} (dir={is_dir}, atteso={expect_dir})",
                path.display()
            ));
        }

        let (sec_flags, final_owner_sid) = if take_ownership && !owner_already_set {
            (
                OWNER_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | PROTECTED_DACL_SECURITY_INFORMATION,
                owner_sid,
            )
        } else {
            (
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                PSID::default(),
            )
        };

        // SAFETY: `handle`, `owner_buf`, and `dacl_ptr` (owned by `sd`) remain alive during `SetSecurityInfo`.
        let win32_err = unsafe {
            SetSecurityInfo(
                handle.raw(),
                SE_FILE_OBJECT,
                sec_flags,
                final_owner_sid,
                PSID::default(),
                Some(dacl_ptr.cast_const()),
                None,
            )
        };
        win32_err
            .ok()
            .map_err(|e| format!("SetSecurityInfo({}) failed: {e}", path.display()))
    }

    fn known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
        // SAFETY: Queries Windows Known Folder API directly (immune to environment variable spoofing).
        unsafe {
            let pwstr = SHGetKnownFolderPath(folder_id, KF_FLAG_DEFAULT, HANDLE::default()).ok()?;
            let text = pwstr.to_string().ok();
            CoTaskMemFree(Some(pwstr.0.cast()));
            text.filter(|s| !s.is_empty()).map(PathBuf::from)
        }
    }

    pub(super) fn installed_service_exe_path() -> PathBuf {
        let base = known_folder_path(&FOLDERID_ProgramFiles)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        base.join("Velox").join("Velox.exe")
    }

    pub(super) fn local_app_data_dir() -> Option<PathBuf> {
        known_folder_path(&FOLDERID_LocalAppData)
    }

    pub(super) fn program_data_velox_dir() -> PathBuf {
        let base = known_folder_path(&FOLDERID_ProgramData)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        base.join("Velox")
    }

    fn system32_dir() -> PathBuf {
        let mut buf = [0u16; 320];
        // SAFETY: `GetSystemDirectoryW` writes a null-terminated UTF-16 System32 path.
        let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        if len > 0 && len < buf.len() {
            PathBuf::from(OsString::from_wide(&buf[..len]))
        } else {
            PathBuf::from(r"C:\Windows\System32")
        }
    }

    pub(super) fn system_drive_letter() -> u8 {
        let dir = system32_dir();
        if let Some(std::path::Component::Prefix(prefix)) = dir.components().next() {
            match prefix.kind() {
                std::path::Prefix::Disk(d) | std::path::Prefix::VerbatimDisk(d) => {
                    return d.to_ascii_uppercase();
                }
                _ => {}
            }
        }
        b'C'
    }

    fn system32_binary(name: &str) -> PathBuf {
        system32_dir().join(name)
    }

    fn is_non_reparse_dir(path: &Path) -> bool {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return false;
        };
        !meta.file_type().is_symlink()
            && meta.is_dir()
            && (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
    }

    fn is_non_reparse_file(path: &Path) -> bool {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return false;
        };
        !meta.file_type().is_symlink()
            && meta.is_file()
            && (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
    }

    /// Distinguishes dangerous NTFS symlinks/junctions from legitimate OneDrive Cloud Files
    /// placeholders (`IO_REPARSE_TAG_CLOUD*`, matching `(tag & 0xFFFF_0FFF) == 0x9000_001A`).
    /// Fails closed (returns `true`) on any unknown reparse tag or query error.
    fn is_dangerous_reparse_point(path: &Path) -> bool {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return true;
        }
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0 {
            return false;
        }
        let path_w = to_wide_null_os(path.as_os_str());
        let mut find_data = WIN32_FIND_DATAW::default();
        // SAFETY: Reads reparse tag (`dwReserved0`) for `path` without following the reparse point.
        let Ok(find_handle) =
            (unsafe { FindFirstFileW(PCWSTR::from_raw(path_w.as_ptr()), &mut find_data) })
        else {
            return true;
        };
        unsafe {
            let _ = FindClose(find_handle);
        }
        let tag = find_data.dwReserved0;
        let is_onedrive_cloud = (tag & 0xFFFF_0FFF) == 0x9000_001A;
        !is_onedrive_cloud
    }

    /// Safely removes an untrusted directory tree without ever following symlinks or junctions,
    /// taking ownership + resetting DACL along the way so a non-privileged pre-creator cannot
    /// block deletion by stripping Administrators from a child's DACL.
    fn purge_untrusted_subtree(path: &Path, depth: usize) -> Result<(), String> {
        if depth > 8 {
            return Err(format!(
                "albero directory non attendibile troppo profondo: {}",
                path.display()
            ));
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Ok(());
        };
        let is_reparse = meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
        if is_reparse {
            if meta.is_dir() {
                fs::remove_dir(path)
                    .map_err(|e| format!("rimozione junction {} fallita: {e}", path.display()))?;
            } else {
                fs::remove_file(path)
                    .map_err(|e| format!("rimozione symlink {} fallita: {e}", path.display()))?;
            }
            return Ok(());
        }
        if meta.is_dir() {
            apply_protected_handle_security(path, PROGRAM_DATA_UPDATES_DIR_SDDL, true, true)?;
            let entries = fs::read_dir(path)
                .map_err(|e| format!("lettura directory {} fallita: {e}", path.display()))?;
            for entry in entries.flatten() {
                purge_untrusted_subtree(&entry.path(), depth + 1)?;
            }
            fs::remove_dir(path)
                .map_err(|e| format!("rimozione directory {} fallita: {e}", path.display()))?;
        } else {
            apply_protected_handle_security(path, FILE_SYSTEM_AND_ADMINS_ONLY_SDDL, false, true)?;
            fs::remove_file(path)
                .map_err(|e| format!("rimozione file {} fallita: {e}", path.display()))?;
        }
        Ok(())
    }

    fn ensure_safe_dir_with_dacl(
        dir: &Path,
        sddl: &str,
        harden_existing_children_sddl: Option<&str>,
        allowed_trusted_subdir: Option<&str>,
    ) -> Result<(), String> {
        let existed = fs::symlink_metadata(dir).is_ok();
        let dir_owner_was_trusted = if existed {
            let meta = fs::symlink_metadata(dir)
                .map_err(|e| format!("metadati {} falliti: {e}", dir.display()))?;
            if meta.file_type().is_symlink()
                || !meta.is_dir()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
            {
                return Err(format!(
                    "cartella non sicura o reparse point: {}",
                    dir.display()
                ));
            }
            is_existing_path_owner_trusted(dir)?
        } else {
            fs::create_dir_all(dir)
                .map_err(|e| format!("impossibile creare {}: {e}", dir.display()))?;
            true
        };

        // First lock Owner (Administrators/SYSTEM) + Protected DACL via handle (2-step safe, zero TOCTOU)
        // so no unprivileged user can race-create new children while we audit existing ones.
        apply_protected_handle_security(dir, sddl, true, true)?;

        // Audit every pre-existing child (files AND subdirectories!):
        // - Reparse points/symlinks are always deleted immediately.
        // - If the parent dir itself was pre-created by a non-privileged user OR a child is NOT
        //   owned by SYSTEM/Administrators, purge the untrusted child so poisoned configs/trojans
        //   (e.g. `friends.json`, `access.key`, `updates\Velox.exe`) can NEVER be inherited!
        // - Trusted files owned by SYSTEM/Administrators are preserved and re-hardened.
        if let Some(child_file_sddl) = harden_existing_children_sddl {
            let entries = fs::read_dir(dir)
                .map_err(|e| format!("read_dir({}) fallito: {e}", dir.display()))?;
            for entry in entries.flatten() {
                let child = entry.path();
                let Ok(meta) = fs::symlink_metadata(&child) else {
                    continue;
                };
                if meta.file_type().is_symlink()
                    || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
                {
                    purge_untrusted_subtree(&child, 0)?;
                    continue;
                }

                let child_trusted =
                    dir_owner_was_trusted && is_existing_path_owner_trusted(&child).unwrap_or(false);

                if meta.is_dir() {
                    let is_allowed_subdir = allowed_trusted_subdir.is_some_and(|allowed| {
                        child
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| {
                                n.eq_ignore_ascii_case(allowed)
                                    || (allowed.eq_ignore_ascii_case("updates")
                                        && n.eq_ignore_ascii_case(PHONE_ICONS_DIRNAME))
                            })
                    });
                    if !child_trusted || !is_allowed_subdir {
                        tracing::warn!(
                            path = %child.display(),
                            trusted = child_trusted,
                            "rimozione sottocartella non attendibile/imprevista in directory protetta"
                        );
                        purge_untrusted_subtree(&child, 0)?;
                    }
                    continue;
                }

                if meta.is_file() {
                    if !child_trusted {
                        tracing::warn!(
                            path = %child.display(),
                            "rimozione file pre-piantato da utente non privilegiato in directory protetta"
                        );
                        purge_untrusted_subtree(&child, 0)?;
                    } else {
                        apply_protected_handle_security(&child, child_file_sddl, false, true)?;
                    }
                }
            }
        }

        Ok(())
    }

    fn wait_for_pid_exit(pid: u32, timeout_ms: u32) {
        if pid == 0 || pid == std::process::id() {
            return;
        }
        // SAFETY: Opens caller PID strictly for `PROCESS_SYNCHRONIZE` exit wait.
        let Ok(raw) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
            return;
        };
        let Some(guard) = HandleGuard::new(raw) else {
            return;
        };
        // SAFETY: `guard.raw()` is a valid process handle.
        let _ = unsafe { WaitForSingleObject(guard.raw(), timeout_ms) };
    }

    /// Queries the kernel's true current image path via `QueryFullProcessImageNameW` (reflects any
    /// directory/file renames unlike `GetModuleFileNameW`/PEB) and immediately opens a single
    /// verified read handle (`size >= 512 KiB`, PE `"MZ"` header, non-symlink/non-mount-point).
    fn open_verified_source_exe_handle() -> Result<(PathBuf, File, u64), String> {
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: Queries the live kernel image path of the current process.
        unsafe {
            QueryFullProcessImageNameW(
                GetCurrentProcess(),
                PROCESS_NAME_FORMAT(0),
                PWSTR::from_raw(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .map_err(|e| format!("QueryFullProcessImageNameW fallito: {e}"))?;
        let real_path = PathBuf::from(OsString::from_wide(&buf[..len as usize]));

        if is_dangerous_reparse_point(&real_path) {
            return Err(format!(
                "eseguibile sorgente non sicuro (symlink/junction): {}",
                real_path.display()
            ));
        }

        // For regular local files, open with `FILE_FLAG_OPEN_REPARSE_POINT` and no delete/write
        // sharing so no concurrent process can swap or truncate the source file while reading.
        // For OneDrive cloud placeholders, fall back to standard read open after tag verification.
        let is_cloud = fs::symlink_metadata(&real_path)
            .is_ok_and(|m| (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0);
        let mut file = if !is_cloud {
            let path_w = to_wide_null_os(real_path.as_os_str());
            // SAFETY: Opens `real_path` without following reparse points and wraps owned handle in `File`.
            let raw = unsafe {
                CreateFileW(
                    PCWSTR::from_raw(path_w.as_ptr()),
                    GENERIC_READ.0,
                    FILE_SHARE_READ,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT,
                    HANDLE::default(),
                )
            }
            .map_err(|e| format!("apertura eseguibile sorgente fallita: {e}"))?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            let check = unsafe { GetFileInformationByHandle(raw, &mut info) };
            // SAFETY: Transfers unique ownership of `raw` to `std::fs::File`.
            let owned = unsafe { File::from_raw_handle(raw.0) };
            check.map_err(|e| format!("verifica handle sorgente fallita: {e}"))?;
            if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
                || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0
            {
                return Err("eseguibile sorgente sostituito con reparse point/directory".to_owned());
            }
            owned
        } else {
            File::open(&real_path)
                .map_err(|e| format!("apertura eseguibile sorgente (OneDrive) fallita: {e}"))?
        };

        let len = file
            .metadata()
            .map_err(|e| format!("lettura metadati sorgente fallita: {e}"))?
            .len();
        if len < MIN_VALID_EXE_BYTES {
            return Err(format!("eseguibile sorgente troppo piccolo ({len} byte)"));
        }
        let mut magic = [0u8; 2];
        file.read_exact(&mut magic)
            .map_err(|e| format!("lettura header PE fallita: {e}"))?;
        if &magic != b"MZ" {
            return Err("eseguibile sorgente non è un eseguibile Windows valido".to_owned());
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|e| format!("seek sorgente fallito: {e}"))?;

        Ok((real_path, file, len))
    }

    fn install_binary_from_open_handle(
        src_path: &Path,
        src_file: &mut File,
        expected_len: u64,
        dest: &Path,
    ) -> Result<(), String> {
        if let (Ok(c_src), Ok(c_dst)) = (fs::canonicalize(src_path), fs::canonicalize(dest)) {
            if c_src == c_dst {
                // Already executing from `C:\Program Files\Velox\Velox.exe`; still harden its Owner+DACL.
                apply_protected_handle_security(dest, PROGRAM_FILES_VELOX_FILE_SDDL, false, true)?;
                return Ok(());
            }
        }
        if let Ok(meta) = fs::symlink_metadata(dest) {
            if meta.file_type().is_symlink()
                || !meta.is_file()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
            {
                return Err(format!(
                    "file destinazione non sicuro o reparse point: {}",
                    dest.display()
                ));
            }
        }

        let parent = dest
            .parent()
            .ok_or_else(|| "percorso destinazione servizio non valido".to_owned())?;
        let dest_new = parent.join("Velox.exe.new");
        let dest_bak = parent.join("Velox.exe.bak");
        let _ = fs::remove_file(&dest_new);
        let _ = fs::remove_file(&dest_bak);

        let had_existing = fs::symlink_metadata(dest).is_ok();
        if had_existing {
            let mut moved = false;
            for attempt in 0..15 {
                if fs::rename(dest, &dest_bak).is_ok() {
                    moved = true;
                    break;
                }
                if attempt < 14 {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            if !moved {
                return Err(format!(
                    "impossibile sostituire {} (file in uso)",
                    dest.display()
                ));
            }
        }

        let write_res: Result<(), String> = (|| {
            src_file
                .seek(SeekFrom::Start(0))
                .map_err(|e| format!("seek sorgente: {e}"))?;
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dest_new)
                .map_err(|e| format!("creazione Velox.exe.new: {e}"))?;
            let written = std::io::copy(src_file, &mut out)
                .map_err(|e| format!("copia eseguibile: {e}"))?;
            out.sync_all().map_err(|e| format!("sync eseguibile: {e}"))?;
            drop(out);
            if written != expected_len {
                return Err(format!(
                    "copia incompleta ({written} byte scritti su {expected_len})"
                ));
            }
            apply_protected_handle_security(&dest_new, PROGRAM_FILES_VELOX_FILE_SDDL, false, true)?;
            fs::rename(&dest_new, dest).map_err(|e| format!("rename finale: {e}"))?;
            Ok(())
        })();

        if let Err(err) = write_res {
            let _ = fs::remove_file(&dest_new);
            if had_existing {
                let _ = fs::rename(&dest_bak, dest);
            }
            return Err(format!("installazione eseguibile in Program Files fallita: {err}"));
        }

        let _ = fs::remove_file(&dest_bak);
        Ok(())
    }

    fn write_service_mode_marker_atomically(program_data_dir: &Path) -> Result<(), String> {
        let marker_path = program_data_dir.join(SERVICE_MODE_MARKER);
        if let Ok(meta) = fs::symlink_metadata(&marker_path) {
            if meta.file_type().is_symlink()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
            {
                fs::remove_file(&marker_path)
                    .map_err(|e| format!("rimozione symlink service.mode fallita: {e}"))?;
            }
        }
        let tmp_path = program_data_dir.join(format!(
            "{SERVICE_MODE_MARKER}.tmp.{}",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp_path);
        {
            use std::io::Write as _;
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .map_err(|e| format!("creazione service.mode temporaneo fallita: {e}"))?;
            f.write_all(b"VeloxService\n")
                .map_err(|e| format!("scrittura service.mode fallita: {e}"))?;
        }
        apply_protected_handle_security(&tmp_path, FILE_AUTHENTICATED_USERS_READ_SDDL, false, true)?;
        if let Err(err) = fs::rename(&tmp_path, &marker_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("rename service.mode fallito: {err}"));
        }
        Ok(())
    }

    fn open_safe_non_reparse_read_file(path: &Path) -> Option<File> {
        let path_w = to_wide_null_os(path.as_os_str());
        // SAFETY: Opens `path` without following symlinks/junctions and wraps handle in `File`.
        let raw = unsafe {
            CreateFileW(
                PCWSTR::from_raw(path_w.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                HANDLE::default(),
            )
        }
        .ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        let ok = unsafe { GetFileInformationByHandle(raw, &mut info) }.is_ok();
        let file = unsafe { File::from_raw_handle(raw.0) };
        if !ok
            || (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0
        {
            return None;
        }
        Some(file)
    }

    fn migrate_user_config_to_program_data(program_data_dir: &Path) {
        const MIGRATE_FILES: &[&str] = &[
            "host_key.der",
            "host_cert.der",
            "access.key",
            "friends.json",
            "signaling.conf",
            "last_target.txt",
            "github.token",
            INBOX_KEY_FILENAME,
            CLOUD_OWNER_TOKEN_FILENAME,
            velox_core::settings::SETTINGS_FILENAME,
        ];
        const SECRET_FILES: &[&str] = &[
            "host_key.der",
            "access.key",
            "friends.json",
            "live_pin.secret",
            "github.token",
            "security_audit.log",
            "security_audit.log.1",
            PENDING_APPROVAL_FILENAME,
            PENDING_DECISION_FILENAME,
            INBOX_KEY_FILENAME,
            CLOUD_OWNER_TOKEN_FILENAME,
            PENDING_FRIEND_REQUESTS_FILENAME,
            SENT_FRIEND_REQUESTS_FILENAME,
            HANDLED_FRIEND_REQUESTS_FILENAME,
            FRIEND_RESPONSE_TOAST_FILENAME,
            NOW_PLAYING_FILENAME,
            CLIPBOARD_HISTORY_IPC_FILENAME,
            CLIPBOARD_PUSH_IPC_FILENAME,
            HOST_FILE_PUSH_IPC_FILENAME,
            HOST_FILE_PUSH_STATUS_FILENAME,
            NOTIFICATIONS_INBOX_FILENAME,
            NOTIFICATION_ACTION_FILENAME,
            REZUME_INBOX_FILENAME,
            REZUME_PUSH_FILENAME,
            DROP_INBOX_FILENAME,
            DROP_PUSH_FILENAME,
            PHONE_STATE_FILENAME,
            PHONE_ACTION_FILENAME,
            PHONE_DATA_STATE_FILENAME,
            PHONE_DATA_REQ_FILENAME,
            KICK_CLIENT_REQ_FILENAME,
            OTP_TOAST_FILENAME,
            velox_core::drop_store::DROP_STORE_FILENAME,
        ];
        const PUBLIC_READ_FILES: &[&str] = &[
            "host_cert.der",
            "live_status.json",
            "signaling.conf",
            "last_target.txt",
            velox_core::settings::SETTINGS_FILENAME,
            SERVICE_MODE_MARKER,
        ];
        const IU_READ_FILES: &[&str] = &[COMPANION_V3_STATE_FILENAME];

        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            let src_dir = PathBuf::from(appdata).join("Velox");
            let same_dir = fs::canonicalize(&src_dir)
                .ok()
                .zip(fs::canonicalize(program_data_dir).ok())
                .is_some_and(|(a, b)| a == b);

            if !same_dir && is_non_reparse_dir(&src_dir) {
                for name in MIGRATE_FILES {
                    let src = src_dir.join(name);
                    let dst = program_data_dir.join(name);
                    // Use `symlink_metadata().is_err()` (NEVER `!dst.exists()`, which returns
                    // false for dangling symlinks!) and copy handle-to-handle via `create_new`.
                    if fs::symlink_metadata(&dst).is_err() {
                        if let Some(mut src_file) = open_safe_non_reparse_read_file(&src) {
                            match OpenOptions::new().write(true).create_new(true).open(&dst) {
                                Ok(mut dst_file) => {
                                    if let Err(err) = std::io::copy(&mut src_file, &mut dst_file) {
                                        drop(dst_file);
                                        let _ = fs::remove_file(&dst);
                                        tracing::warn!(
                                            file = name,
                                            error = %err,
                                            "migrazione file config verso ProgramData fallita"
                                        );
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        file = name,
                                        error = %err,
                                        "creazione file migrato in ProgramData fallita"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        for secret in SECRET_FILES {
            let p = program_data_dir.join(secret);
            if is_non_reparse_file(&p) {
                let _ = apply_protected_handle_security(
                    &p,
                    FILE_SYSTEM_AND_ADMINS_ONLY_SDDL,
                    false,
                    true,
                );
            }
        }
        for pub_file in PUBLIC_READ_FILES {
            let p = program_data_dir.join(pub_file);
            if is_non_reparse_file(&p) {
                let _ = apply_protected_handle_security(
                    &p,
                    FILE_AUTHENTICATED_USERS_READ_SDDL,
                    false,
                    true,
                );
            }
        }
        for iu_file in IU_READ_FILES {
            let p = program_data_dir.join(iu_file);
            if is_non_reparse_file(&p) {
                let _ = apply_protected_handle_security(
                    &p,
                    COMPANION_V3_STATE_FILE_SDDL,
                    false,
                    true,
                );
            }
        }
        let cmd_p = program_data_dir.join(COMPANION_V3_CMD_FILENAME);
        if is_non_reparse_file(&cmd_p) {
            let _ = apply_protected_handle_security(
                &cmd_p,
                COMPANION_V3_CMD_FILE_SDDL,
                false,
                true,
            );
        }
        let icons_dir = program_data_dir.join(PHONE_ICONS_DIRNAME);
        if is_non_reparse_dir(&icons_dir) {
            let _ = apply_protected_handle_security(&icons_dir, PHONE_ICONS_DIR_SDDL, true, true);
            if let Ok(entries) = fs::read_dir(&icons_dir) {
                for entry in entries.flatten() {
                    let child = entry.path();
                    if is_non_reparse_file(&child) {
                        let _ = apply_protected_handle_security(
                            &child,
                            PHONE_ICON_FILE_SDDL,
                            false,
                            true,
                        );
                    }
                }
            }
        }
    }

    fn enable_software_sas_policy() -> Result<(), String> {
        let subkey = to_wide_null(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System");
        let value_name = to_wide_null("SoftwareSASGeneration");
        let mut hkey_raw = HKEY::default();

        // SAFETY: Opens/creates the official Windows Policies\System key with `KEY_SET_VALUE`.
        let create_err = unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR::from_raw(subkey.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey_raw,
                None,
            )
        };
        create_err
            .ok()
            .map_err(|e| format!("RegCreateKeyExW(Policies\\System) fallito: {e}"))?;
        let key = RegKeyGuard(hkey_raw);

        let dword_val = 3u32.to_le_bytes();
        // SAFETY: `key.raw()` is valid and `dword_val` is 4 bytes (`REG_DWORD`).
        let set_err = unsafe {
            RegSetValueExW(
                key.raw(),
                PCWSTR::from_raw(value_name.as_ptr()),
                0,
                REG_DWORD,
                Some(&dword_val),
            )
        };
        set_err
            .ok()
            .map_err(|e| format!("RegSetValueExW(SoftwareSASGeneration=3) fallito: {e}"))
    }

    fn run_system32_silent(exe_name: &str, args: &[String]) -> Option<i32> {
        let bin = system32_binary(exe_name);
        Command::new(&bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .status()
            .ok()
            .and_then(|s| s.code())
    }

    fn remove_velox_firewall_rules_native(dest_exe: Option<&Path>, port: Option<u16>) {
        let mut rule_names: Vec<String> = vec![
            "Velox Service (UDP 47984)".to_owned(),
            "Velox Service LAN (UDP 47984)".to_owned(),
            "Velox Service Tailscale (UDP 47984)".to_owned(),
            "Velox Service P2P (UDP 47984)".to_owned(),
            "Velox Service Discovery LAN (UDP 47986)".to_owned(),
            "Velox Service Discovery Tailscale (UDP 47986)".to_owned(),
            "Velox Service mDNS LAN (UDP 5353)".to_owned(),
            "Velox Service Updates Tailscale (TCP 47987)".to_owned(),
            "Velox Service Updates LAN (TCP 47987)".to_owned(),
            "Velox LAN Web & QR Share (TCP LocalSubnet)".to_owned(),
            "Velox Host (UDP 47984)".to_owned(),
            "Velox Host LAN (UDP 47984)".to_owned(),
            "Velox Host Tailscale (UDP 47984)".to_owned(),
            "Velox Host Discovery LAN (UDP 47986)".to_owned(),
            "Velox Host Discovery Tailscale (UDP 47986)".to_owned(),
            "Velox Host mDNS LAN (UDP 5353)".to_owned(),
            "Velox Host Updater LAN (TCP 47987)".to_owned(),
            "Velox Host Updater Tailscale (TCP 47987)".to_owned(),
        ];
        if let Some(custom_port) = port.filter(|&p| p != velox_core::DEFAULT_PORT) {
            rule_names.push(format!("Velox Service (UDP {custom_port})"));
            rule_names.push(format!("Velox Service LAN (UDP {custom_port})"));
            rule_names.push(format!("Velox Service Tailscale (UDP {custom_port})"));
            rule_names.push(format!("Velox Service P2P (UDP {custom_port})"));
            rule_names.push(format!("Velox Host (UDP {custom_port})"));
            rule_names.push(format!("Velox Host LAN (UDP {custom_port})"));
            rule_names.push(format!("Velox Host Tailscale (UDP {custom_port})"));
        }
        for rule in &rule_names {
            let _ = run_system32_silent(
                "netsh.exe",
                &[
                    "advfirewall".to_owned(),
                    "firewall".to_owned(),
                    "delete".to_owned(),
                    "rule".to_owned(),
                    format!("name={rule}"),
                ],
            );
        }
        if let Some(exe) = dest_exe {
            let is_velox_exe = exe
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("Velox.exe"));
            if is_velox_exe {
                let exe_str = exe.to_string_lossy().into_owned();
                if !exe_str.is_empty() {
                    let _ = run_system32_silent(
                        "netsh.exe",
                        &[
                            "advfirewall".to_owned(),
                            "firewall".to_owned(),
                            "delete".to_owned(),
                            "rule".to_owned(),
                            "name=all".to_owned(),
                            format!("program={exe_str}"),
                        ],
                    );
                }
            }
        }
    }

    fn configure_firewall_rules_native(dest_exe: &Path, port: u16) {
        let exe_str = dest_exe.to_string_lossy().into_owned();
        let lan_rule = format!("Velox Service LAN (UDP {port})");
        let ts_rule = format!("Velox Service Tailscale (UDP {port})");
        let p2p_rule = format!("Velox Service P2P (UDP {port})");
        remove_velox_firewall_rules_native(Some(dest_exe), Some(port));

        let add_rule = |name: &str,
                        proto: &str,
                        local_port: &str,
                        profile: &str,
                        remote_ip: Option<&str>,
                        edge_traversal: bool| {
            let mut args = vec![
                "advfirewall".to_owned(),
                "firewall".to_owned(),
                "add".to_owned(),
                "rule".to_owned(),
                format!("name={name}"),
                "dir=in".to_owned(),
                "action=allow".to_owned(),
                format!("protocol={proto}"),
                format!("localport={local_port}"),
                format!("program={exe_str}"),
                format!("profile={profile}"),
            ];
            if let Some(rip) = remote_ip {
                args.push(format!("remoteip={rip}"));
            }
            if edge_traversal {
                args.push("edge=yes".to_owned());
            }
            if let Some(code) = run_system32_silent("netsh.exe", &args) {
                if code != 0 {
                    tracing::warn!(rule = name, exit_code = code, "netsh add rule fallito");
                }
            } else {
                tracing::warn!(rule = name, "impossibile avviare netsh.exe per regola firewall");
            }
        };

        let port_str = port.to_string();
        let discovery_port_str = DISCOVERY_PORT.to_string();
        let mdns_port_str = velox_core::mdns::MDNS_PORT.to_string();
        let updates_port_str = UPDATES_HTTP_PORT.to_string();

        // Fortress Firewall Policy:
        // - LAN rules use `profile=any` + `remoteip=LocalSubnet` so home Wi-Fi/Ethernet networks
        //   classified as "Public" by Windows 10/11 still allow local LAN discovery, mDNS and QUIC.
        // - Tailscale rules stay strictly scoped to the Tailscale CGNAT prefix (`100.64.0.0/10`).
        // - Dedicated P2P UDP rule (`edge=yes`, Windows Edge Traversal, `remoteip` omitted = Any)
        //   allows BOTH IPv4 and native global IPv6 NAT hole-punched/direct QUIC packets strictly
        //   for `Velox.exe` on `port`.
        //   This is 100% secure because `VeloxMuxUdpSocket` enforces the Pre-QUIC Stealth Blackhole
        //   (`allow_public_wan = false` silently drops 100% of unsolicited IPv4/IPv6 WAN datagrams
        //   with 0 bytes of response before Quinn/TLS ever parses them, admitting ONLY peers
        //   authenticated via E2E Cloud Punch or already connected peers).
        add_rule(&lan_rule, "UDP", &port_str, "any", Some("LocalSubnet"), false);
        add_rule(
            &ts_rule,
            "UDP",
            &port_str,
            "any",
            Some("100.64.0.0/10"),
            false,
        );
        add_rule(&p2p_rule, "UDP", &port_str, "any", None, true);
        if port != DISCOVERY_PORT {
            add_rule(
                "Velox Service Discovery LAN (UDP 47986)",
                "UDP",
                &discovery_port_str,
                "any",
                Some("LocalSubnet"),
                false,
            );
            add_rule(
                "Velox Service Discovery Tailscale (UDP 47986)",
                "UDP",
                &discovery_port_str,
                "any",
                Some("100.64.0.0/10"),
                false,
            );
        }
        // mDNS LAN discovery (`_velox._udp.local.`, UDP 5353) scoped strictly to LocalSubnet.
        add_rule(
            "Velox Service mDNS LAN (UDP 5353)",
            "UDP",
            &mdns_port_str,
            "any",
            Some("LocalSubnet"),
            false,
        );
        // Peer-to-peer update HTTP server is Tailscale-only (zero TCP port opened on WAN).
        add_rule(
            "Velox Service Updates Tailscale (TCP 47987)",
            "TCP",
            &updates_port_str,
            "any",
            Some("100.64.0.0/10"),
            false,
        );
        // Velox Web & QR Share ephemeral HTTP servers strictly scoped to LocalSubnet (zero WAN exposure).
        add_rule(
            "Velox LAN Web & QR Share (TCP LocalSubnet)",
            "TCP",
            "any",
            "any",
            Some("LocalSubnet"),
            false,
        );
    }

    fn remove_legacy_scheduled_task() {
        let _ = run_system32_silent(
            "schtasks.exe",
            &["/End".to_owned(), "/TN".to_owned(), "VeloxHost".to_owned()],
        );
        let _ = run_system32_silent(
            "schtasks.exe",
            &[
                "/Delete".to_owned(),
                "/TN".to_owned(),
                "VeloxHost".to_owned(),
                "/F".to_owned(),
            ],
        );
    }

    /// Reads the existing `VeloxService` SCM binary path to preserve any custom `--port`/`--codec`/
    /// `--fps`/`--bitrate-kbps`/`--no-audio` flags when reinstalling/restarting without explicit flags.
    fn query_existing_service_args() -> Option<Vec<OsString>> {
        let scm = ScHandleGuard(
            unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }.ok()?,
        );
        let svc_name_wide = to_wide_null(SERVICE_NAME);
        let svc = ScHandleGuard(
            unsafe {
                OpenServiceW(
                    scm.raw(),
                    PCWSTR::from_raw(svc_name_wide.as_ptr()),
                    SERVICE_QUERY_CONFIG,
                )
            }
            .ok()?,
        );
        let mut needed = 0u32;
        let _ = unsafe { QueryServiceConfigW(svc.raw(), None, 0, &mut needed) };
        if needed == 0 || needed > 32 * 1024 {
            return None;
        }
        // Allocate an 8-byte aligned buffer (`align_of::<QUERY_SERVICE_CONFIGW>() == 8` on x86_64)
        // so casting to `*const QUERY_SERVICE_CONFIGW` is strictly well-aligned (zero UB).
        let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
        let mut buf = vec![0u64; words];
        let buf_bytes = (buf.len() * std::mem::size_of::<u64>()) as u32;
        // SAFETY: `buf` is 8-byte aligned and has at least `needed` bytes capacity.
        unsafe {
            QueryServiceConfigW(
                svc.raw(),
                Some(buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>()),
                buf_bytes,
                &mut needed,
            )
        }
        .ok()?;
        // SAFETY: `QueryServiceConfigW` initialized `QUERY_SERVICE_CONFIGW` at properly aligned `buf.as_ptr()`.
        let cfg = unsafe { &*buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
        if cfg.lpBinaryPathName.is_null() {
            return None;
        }
        let cmdline = unsafe { cfg.lpBinaryPathName.to_string().ok()? };
        let tokens = split_windows_command_line(&cmdline);
        if tokens.len() <= 1 {
            return None;
        }
        let filtered = filter_safe_service_args(&tokens[1..]);
        (!filtered.is_empty()).then_some(filtered)
    }

    fn register_or_update_velox_service(
        dest_exe: &Path,
        service_args: &[OsString],
    ) -> Result<(), String> {
        let mut full_args = Vec::with_capacity(1 + service_args.len());
        full_args.push(OsString::from("--service"));
        full_args.extend(service_args.iter().cloned());
        let bin_path_wide = build_windows_command_line(dest_exe, &full_args);
        let svc_name_wide = to_wide_null(SERVICE_NAME);
        let disp_name_wide = to_wide_null(SERVICE_DISPLAY_NAME);
        let local_system_wide = to_wide_null("LocalSystem");

        // SAFETY: Connects to local SCM with administrative rights (caller verified elevated).
        let scm = ScHandleGuard(
            unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS) }
                .map_err(|e| format!("OpenSCManagerW(ALL_ACCESS) fallito: {e}"))?,
        );

        let svc = match unsafe {
            OpenServiceW(
                scm.raw(),
                PCWSTR::from_raw(svc_name_wide.as_ptr()),
                SERVICE_CHANGE_CONFIG | SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS,
            )
        } {
            Ok(existing) => {
                let guard = ScHandleGuard(existing);
                // SAFETY: Updates existing VeloxService binary path, auto-start, and LocalSystem account.
                unsafe {
                    ChangeServiceConfigW(
                        guard.raw(),
                        SERVICE_WIN32_OWN_PROCESS,
                        SERVICE_AUTO_START,
                        SERVICE_ERROR_NORMAL,
                        PCWSTR::from_raw(bin_path_wide.as_ptr()),
                        PCWSTR::null(),
                        None,
                        PCWSTR::null(),
                        PCWSTR::from_raw(local_system_wide.as_ptr()),
                        PCWSTR::null(),
                        PCWSTR::from_raw(disp_name_wide.as_ptr()),
                    )
                }
                .map_err(|e| {
                    if WIN32_ERROR::from_error(&e) == Some(ERROR_SERVICE_MARKED_FOR_DELETE) {
                        crate::i18n::tr("VeloxService è marcato per la rimozione: chiudi services.msc o riavvia il PC e riprova.").to_owned()
                    } else {
                        format!("ChangeServiceConfigW({SERVICE_NAME}) fallito: {e}")
                    }
                })?;
                guard
            }
            Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
                // SAFETY: Creates `VeloxService` running as `NT AUTHORITY\SYSTEM` (`LocalSystem`).
                let created = unsafe {
                    CreateServiceW(
                        scm.raw(),
                        PCWSTR::from_raw(svc_name_wide.as_ptr()),
                        PCWSTR::from_raw(disp_name_wide.as_ptr()),
                        SERVICE_ALL_ACCESS,
                        SERVICE_WIN32_OWN_PROCESS,
                        SERVICE_AUTO_START,
                        SERVICE_ERROR_NORMAL,
                        PCWSTR::from_raw(bin_path_wide.as_ptr()),
                        PCWSTR::null(),
                        None,
                        PCWSTR::null(),
                        PCWSTR::from_raw(local_system_wide.as_ptr()),
                        PCWSTR::null(),
                    )
                }
                .map_err(|e| {
                    if WIN32_ERROR::from_error(&e) == Some(ERROR_SERVICE_MARKED_FOR_DELETE) {
                        crate::i18n::tr("VeloxService è marcato per la rimozione: chiudi services.msc o riavvia il PC e riprova.").to_owned()
                    } else {
                        format!("CreateServiceW({SERVICE_NAME}) fallito: {e}")
                    }
                })?;
                ScHandleGuard(created)
            }
            Err(err) => {
                return Err(format!("OpenServiceW({SERVICE_NAME}) fallito: {err}"));
            }
        };

        let mut desc_wide = to_wide_null(SERVICE_DESCRIPTION_TEXT);
        let desc = SERVICE_DESCRIPTIONW {
            lpDescription: PWSTR::from_raw(desc_wide.as_mut_ptr()),
        };
        // SAFETY: `desc` points to `desc_wide` which stays alive for the call.
        let _ = unsafe {
            ChangeServiceConfig2W(
                svc.raw(),
                SERVICE_CONFIG_DESCRIPTION,
                Some((&desc as *const SERVICE_DESCRIPTIONW).cast()),
            )
        };

        let mut actions = [
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 5_000,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 5_000,
            },
            SC_ACTION {
                Type: SC_ACTION_RESTART,
                Delay: 5_000,
            },
        ];
        let failure_actions = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 86_400,
            lpRebootMsg: PWSTR::null(),
            lpCommand: PWSTR::null(),
            cActions: actions.len() as u32,
            lpsaActions: actions.as_mut_ptr(),
        };
        // SAFETY: `failure_actions` references `actions` stack array for the call duration.
        let _ = unsafe {
            ChangeServiceConfig2W(
                svc.raw(),
                SERVICE_CONFIG_FAILURE_ACTIONS,
                Some((&failure_actions as *const SERVICE_FAILURE_ACTIONSW).cast()),
            )
        };

        let non_crash_flag = SERVICE_FAILURE_ACTIONS_FLAG {
            fFailureActionsOnNonCrashFailures: TRUE,
        };
        // SAFETY: Ensures SCM restarts `VeloxService` also on non-zero exit codes (not just crashes).
        let _ = unsafe {
            ChangeServiceConfig2W(
                svc.raw(),
                SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
                Some((&non_crash_flag as *const SERVICE_FAILURE_ACTIONS_FLAG).cast()),
            )
        };

        Ok(())
    }

    fn update_desktop_shortcut_best_effort(dest_exe: &Path) {
        // SAFETY: Best-effort COM `IShellLinkW` creation for `%USERPROFILE%\Desktop\Velox.lnk`.
        unsafe {
            let Some(desktop_dir) = known_folder_path(&FOLDERID_Desktop).filter(|p| p.is_dir())
            else {
                return;
            };
            let shortcut_path = desktop_dir.join("Velox.lnk");
            if is_dangerous_reparse_point(&shortcut_path) {
                return;
            }

            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let result: windows::core::Result<()> = (|| {
                let shell_link: IShellLinkW =
                    CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                let target_w = to_wide_null_os(dest_exe.as_os_str());
                shell_link.SetPath(PCWSTR::from_raw(target_w.as_ptr()))?;
                if let Some(work_dir) = dest_exe.parent() {
                    let wd_w = to_wide_null_os(work_dir.as_os_str());
                    let _ = shell_link.SetWorkingDirectory(PCWSTR::from_raw(wd_w.as_ptr()));
                }
                let desc_w = to_wide_null("Velox - Native Remote Desktop");
                let _ = shell_link.SetDescription(PCWSTR::from_raw(desc_w.as_ptr()));
                let persist: IPersistFile = shell_link.cast()?;
                let lnk_w = to_wide_null_os(shortcut_path.as_os_str());
                persist.Save(PCWSTR::from_raw(lnk_w.as_ptr()), true)?;
                Ok(())
            })();
            if let Err(err) = result {
                tracing::debug!(error = %err, "aggiornamento collegamento Desktop Velox.lnk saltato");
            }
            if com_ok {
                CoUninitialize();
            }
        }
    }

    pub(super) fn launch_install_service_elevated(
        parent_hwnd: isize,
        extra_service_args: &[OsString],
        include_elevated_attempt_flag: bool,
        no_relaunch: bool,
        silent: bool,
    ) -> Result<(), String> {
        let current_exe = std::env::current_exe()
            .map_err(|e| format!("impossibile determinare percorso Velox.exe: {e}"))?;
        let mut params_vec = Vec::with_capacity(extra_service_args.len() + 7);
        params_vec.push(OsString::from("--install-service"));
        params_vec.push(OsString::from("--caller-pid"));
        params_vec.push(OsString::from(std::process::id().to_string()));
        if include_elevated_attempt_flag {
            params_vec.push(OsString::from("--elevated-attempt"));
        }
        if no_relaunch {
            params_vec.push(OsString::from("--no-relaunch"));
        }
        if silent {
            params_vec.push(OsString::from("--silent"));
        }
        params_vec.extend(filter_safe_service_args(extra_service_args));
        let mut idx = 0usize;
        while idx < extra_service_args.len() {
            if let Some(tok) = extra_service_args[idx].to_str() {
                if let Some(val) = tok.strip_prefix("--username=") {
                    if let Ok(valid) = velox_core::friends::validate_username(val) {
                        params_vec.push(OsString::from("--username"));
                        params_vec.push(OsString::from(valid));
                    }
                    idx += 1;
                    continue;
                }
                if tok == "--username" {
                    if let Some(val) = extra_service_args.get(idx + 1).and_then(|v| v.to_str()) {
                        if let Ok(valid) = velox_core::friends::validate_username(val) {
                            params_vec.push(OsString::from("--username"));
                            params_vec.push(OsString::from(valid));
                        }
                        idx += 2;
                        continue;
                    }
                }
                if let Some(val) = tok
                    .strip_prefix("--language=")
                    .or_else(|| tok.strip_prefix("--lang="))
                {
                    if let Some(parsed) = velox_core::i18n::UiLanguage::parse_str(val) {
                        params_vec.push(OsString::from("--language"));
                        params_vec.push(OsString::from(parsed.as_code()));
                    }
                    idx += 1;
                    continue;
                }
                if tok == "--language" || tok == "--lang" {
                    if let Some(val) = extra_service_args.get(idx + 1).and_then(|v| v.to_str()) {
                        if let Some(parsed) = velox_core::i18n::UiLanguage::parse_str(val) {
                            params_vec.push(OsString::from("--language"));
                            params_vec.push(OsString::from(parsed.as_code()));
                        }
                        idx += 2;
                        continue;
                    }
                }
            }
            idx += 1;
        }

        let verb_w = to_wide_null("runas");
        let file_w = to_wide_null_os(current_exe.as_os_str());
        let mut params_w = Vec::with_capacity(128);
        for (i, arg) in params_vec.iter().enumerate() {
            if i > 0 {
                params_w.push(b' ' as u16);
            }
            append_quoted_windows_arg(&mut params_w, arg.as_os_str(), false);
        }
        params_w.push(0);

        let dir_w = current_exe
            .parent()
            .map(|p| to_wide_null_os(p.as_os_str()))
            .unwrap_or_else(|| vec![0]);

        let owner_hwnd = if parent_hwnd != 0 {
            HWND(parent_hwnd as *mut c_void)
        } else {
            HWND::default()
        };

        // SAFETY: All UTF-16 buffers are null-terminated and stay alive during `ShellExecuteW`.
        let res = unsafe {
            ShellExecuteW(
                owner_hwnd,
                PCWSTR::from_raw(verb_w.as_ptr()),
                PCWSTR::from_raw(file_w.as_ptr()),
                PCWSTR::from_raw(params_w.as_ptr()),
                PCWSTR::from_raw(dir_w.as_ptr()),
                SW_HIDE,
            )
        };
        if (res.0 as isize) <= 32 {
            return Err(crate::i18n::pick(
                format!("Richiesta UAC annullata o fallita (codice {}).", res.0 as isize),
                format!("UAC prompt cancelled or failed (code {}).", res.0 as isize),
            ));
        }
        Ok(())
    }

    fn show_install_error_dialog(message: &str) {
        let title_w = to_wide_null(crate::i18n::tr("Velox — Installazione Servizio"));
        let body_w = to_wide_null(message);
        // SAFETY: Null-terminated UTF-16 buffers for standard Win32 MessageBoxW.
        unsafe {
            let _ = MessageBoxW(
                HWND::default(),
                PCWSTR::from_raw(body_w.as_ptr()),
                PCWSTR::from_raw(title_w.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    fn show_uninstall_error_dialog(message: &str) {
        let title_w = to_wide_null(crate::i18n::tr("Velox — Disinstallazione Servizio"));
        let body_w = to_wide_null(message);
        // SAFETY: Null-terminated UTF-16 buffers for standard Win32 MessageBoxW.
        unsafe {
            let _ = MessageBoxW(
                HWND::default(),
                PCWSTR::from_raw(body_w.as_ptr()),
                PCWSTR::from_raw(title_w.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    pub(super) fn remove_user_desktop_shortcut_validated(
        profile: &Path,
        subdirs: &[&str],
        file_name: &str,
    ) -> bool {
        if velox_core::file_sync::validate_single_name(file_name).is_err() {
            return false;
        }
        if velox_core::file_sync::ensure_no_reparse_or_symlink(profile).is_err() {
            tracing::warn!(
                profile = %profile.display(),
                "salto rimozione collegamento Desktop: profilo utente symlink/reparse"
            );
            return false;
        }
        let Ok(canon_profile) = fs::canonicalize(profile) else {
            return false;
        };

        let mut cur_dir = profile.to_path_buf();
        for seg in subdirs {
            if velox_core::file_sync::validate_single_name(seg).is_err() {
                return false;
            }
            cur_dir.push(seg);
            if !cur_dir.exists() {
                return false;
            }
            if velox_core::file_sync::ensure_no_reparse_or_symlink(&cur_dir).is_err() {
                tracing::warn!(
                    dir = %cur_dir.display(),
                    "salto rimozione collegamento Desktop: directory intermedia symlink/reparse"
                );
                return false;
            }
            let Ok(dir_meta) = fs::symlink_metadata(&cur_dir) else {
                return false;
            };
            if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
                return false;
            }
        }

        let Ok(canon_dir) = fs::canonicalize(&cur_dir) else {
            return false;
        };
        if !canon_dir.starts_with(&canon_profile) {
            tracing::warn!(
                dir = %cur_dir.display(),
                "salto rimozione collegamento Desktop: directory esce dal profilo utente"
            );
            return false;
        }

        let shortcut_path = cur_dir.join(file_name);
        let Ok(meta) = fs::symlink_metadata(&shortcut_path) else {
            return false;
        };
        let is_reparse = (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
        if meta.file_type().is_symlink() || is_reparse || meta.is_dir() {
            tracing::warn!(
                path = %shortcut_path.display(),
                "salto rimozione collegamento Desktop: target symlink/reparse/dir"
            );
            return false;
        }
        if velox_core::file_sync::ensure_no_reparse_or_symlink(&shortcut_path).is_err() {
            return false;
        }
        let Ok(canon_shortcut) = fs::canonicalize(&shortcut_path) else {
            return false;
        };
        if !canon_shortcut.starts_with(&canon_dir) || !canon_shortcut.starts_with(&canon_profile) {
            return false;
        }

        match fs::remove_file(&shortcut_path) {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(
                    path = %shortcut_path.display(),
                    error = %err,
                    "rimozione collegamento Desktop legacy fallita"
                );
                false
            }
        }
    }

    /// Safely removes a legacy per-user Desktop `.lnk` shortcut without following junctions or
    /// symlinks, impersonating the active interactive console user whenever running as `SYSTEM`
    /// (failing closed without deleting as Admin/SYSTEM if impersonation is unavailable).
    fn remove_user_desktop_shortcut_safely(profile: &Path, subdirs: &[&str], file_name: &str) {
        let Ok(_impersonation) = impersonate_active_console_user() else {
            tracing::debug!(
                "impersonazione utente console non disponibile: salto rimozione collegamento Desktop"
            );
            return;
        };
        let _ = remove_user_desktop_shortcut_validated(profile, subdirs, file_name);
    }

    fn remove_regular_file_if_present(path: &Path) {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.is_dir() {
                    let is_reparse = (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
                    if meta.file_type().is_symlink() || is_reparse {
                        let _ = fs::remove_dir(path);
                    }
                    return;
                }
                if let Err(err) = fs::remove_file(path) {
                    tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "rimozione file runtime Velox fallita"
                    );
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "lettura metadata file runtime Velox fallita"
                );
            }
        }
    }

    /// Recursively removes contents of a non-reparse directory without ever following NTFS
    /// junctions or symlinks (safe when running elevated as Admin/SYSTEM).
    fn remove_dir_contents_safely(dir: &Path, depth: usize) -> Result<(), String> {
        const MAX_PURGE_DEPTH: usize = 8;
        if depth > MAX_PURGE_DEPTH || !is_non_reparse_dir(dir) {
            return Ok(());
        }
        let read_dir = fs::read_dir(dir)
            .map_err(|e| format!("read_dir({}) fallita: {e}", dir.display()))?;
        for entry_res in read_dir {
            let Ok(entry) = entry_res else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let is_reparse = (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
            if is_reparse || meta.file_type().is_symlink() {
                if meta.is_dir() {
                    let _ = fs::remove_dir(&path);
                } else {
                    let _ = fs::remove_file(&path);
                }
            } else if meta.is_dir() {
                remove_dir_contents_safely(&path, depth + 1)?;
                let _ = fs::remove_dir(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        }
        Ok(())
    }

    /// Stops `VeloxService` (waiting up to `timeout`) and deletes its SCM registration cleanly.
    /// Returns `Ok(false)` when `VeloxService` is already absent.
    fn stop_and_delete_velox_service(timeout: Duration) -> Result<bool, String> {
        // Standard Win32 `DELETE` access right (`0x00010000`) for `DeleteService`.
        const SERVICE_DELETE_RIGHT: u32 = 0x0001_0000;

        // SAFETY: Connects to local SCM with `SC_MANAGER_CONNECT`.
        let scm = ScHandleGuard(
            unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
                .map_err(|e| format!("OpenSCManagerW failed: {e}"))?,
        );
        let svc_name = to_wide_null(SERVICE_NAME);

        // SAFETY: `scm` is valid and `svc_name` is null-terminated UTF-16.
        let svc = match unsafe {
            OpenServiceW(
                scm.raw(),
                PCWSTR::from_raw(svc_name.as_ptr()),
                SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_DELETE_RIGHT,
            )
        } {
            Ok(h) => ScHandleGuard(h),
            Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
                return Ok(false);
            }
            Err(err) => {
                return Err(format!("OpenServiceW({SERVICE_NAME}) failed: {err}"));
            }
        };

        let mut status = SERVICE_STATUS::default();
        // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
        unsafe { QueryServiceStatus(svc.raw(), &mut status) }
            .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;

        if status.dwCurrentState != SERVICE_STOPPED {
            if status.dwCurrentState != SERVICE_STOP_PENDING {
                // SAFETY: `svc` is opened with `SERVICE_STOP`.
                match unsafe { ControlService(svc.raw(), SERVICE_CONTROL_STOP, &mut status) } {
                    Ok(()) => {}
                    Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_NOT_ACTIVE) => {
                        status.dwCurrentState = SERVICE_STOPPED;
                    }
                    Err(err) => {
                        return Err(format!(
                            "ControlService({SERVICE_NAME}, STOP) failed: {err}"
                        ));
                    }
                }
            }

            if status.dwCurrentState != SERVICE_STOPPED {
                let deadline = Instant::now() + timeout;
                loop {
                    // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
                    unsafe { QueryServiceStatus(svc.raw(), &mut status) }
                        .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;
                    if status.dwCurrentState == SERVICE_STOPPED {
                        break;
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(format!(
                            "timed out waiting for {SERVICE_NAME} to stop after {}ms",
                            timeout.as_millis()
                        ));
                    }
                    std::thread::sleep(SCM_POLL_INTERVAL.min(remaining));
                }
            }
        }

        // SAFETY: `svc` is opened with `DELETE` (`0x00010000`).
        match unsafe { DeleteService(svc.raw()) } {
            Ok(()) => {}
            Err(err)
                if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_MARKED_FOR_DELETE) => {}
            Err(err) => {
                return Err(format!("DeleteService({SERVICE_NAME}) failed: {err}"));
            }
        }

        // Explicitly close SCM handles before returning so Windows purges the service entry immediately.
        drop(svc);
        drop(scm);

        // Give any exiting `--system-host` child up to 3s to release its executable lock cleanly.
        for _ in 0..30 {
            if !is_system_host_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        Ok(true)
    }

    fn uninstall_velox_service_native(opts: &UninstallServiceOptions) -> Result<(), String> {
        if !(is_running_as_admin() || is_running_as_system()) {
            return Err(crate::i18n::tr(
                "Privilegi Amministratore richiesti per disinstallare VeloxService.",
            )
            .to_owned());
        }

        enable_admin_security_privileges();

        // 1. Close existing Dashboard GUI windows cleanly before stopping the service.
        crate::tray::close_all_existing_dashboard_windows();

        // 2. Capture any custom port configured in SCM before deleting the service entry.
        let existing_port =
            query_existing_service_args().and_then(|args| extract_flag_u16(&args, "--port"));

        // 3. Stop (up to 10s) and delete `VeloxService` (succeeds cleanly if already absent).
        let deleted_service = stop_and_delete_velox_service(Duration::from_secs(10))?;

        // 4. Remove legacy `VeloxHost` scheduled task, `VeloxAutostart`, the visible `HKCU\...\Run`
        //    startup entry, and all Velox Firewall rules.
        remove_legacy_scheduled_task();
        let _ = configure_windows_autostart_native(false);
        remove_user_run_entry_native();
        let dest_exe = installed_service_exe_path();
        remove_velox_firewall_rules_native(Some(&dest_exe), existing_port);

        // 5. Remove runtime markers (`service.mode`, `live_status.json`, `live_pin.secret`),
        //    preserving user identity/config unless `--purge-config` was explicitly requested.
        let program_data_dir = program_data_velox_dir();
        if is_non_reparse_dir(&program_data_dir) {
            if opts.purge_config {
                // Re-harden DACL (SYSTEM + Administrators only) before recursive purge to close
                // any TOCTOU window where a non-Admin could plant a junction during deletion.
                let _ = ensure_safe_dir_with_dacl(
                    &program_data_dir,
                    PROGRAM_DATA_VELOX_DIR_SDDL,
                    Some(FILE_SYSTEM_AND_ADMINS_ONLY_SDDL),
                    None,
                );
                if let Err(err) = remove_dir_contents_safely(&program_data_dir, 0) {
                    tracing::warn!(error = %err, "pulizia parziale di ProgramData\\Velox");
                }
                let _ = fs::remove_dir(&program_data_dir);
            } else {
                for runtime_file in [
                    SERVICE_MODE_MARKER,
                    LIVE_STATUS_FILENAME,
                    "live_pin.secret",
                    PENDING_APPROVAL_FILENAME,
                    PENDING_DECISION_FILENAME,
                    PENDING_FRIEND_REQUESTS_FILENAME,
                    SENT_FRIEND_REQUESTS_FILENAME,
                    HANDLED_FRIEND_REQUESTS_FILENAME,
                    FRIEND_RESPONSE_TOAST_FILENAME,
                    NOW_PLAYING_FILENAME,
                    CLIPBOARD_HISTORY_IPC_FILENAME,
                    CLIPBOARD_PUSH_IPC_FILENAME,
                    HOST_FILE_PUSH_IPC_FILENAME,
                    HOST_FILE_PUSH_STATUS_FILENAME,
                    NOTIFICATIONS_INBOX_FILENAME,
                    NOTIFICATION_ACTION_FILENAME,
                    REZUME_INBOX_FILENAME,
                    REZUME_PUSH_FILENAME,
                    DROP_INBOX_FILENAME,
                    DROP_PUSH_FILENAME,
                    PHONE_STATE_FILENAME,
                    PHONE_ACTION_FILENAME,
                    PHONE_DATA_STATE_FILENAME,
                    PHONE_DATA_REQ_FILENAME,
                    KICK_CLIENT_REQ_FILENAME,
                    OTP_TOAST_FILENAME,
                    COMPANION_V3_CMD_FILENAME,
                    COMPANION_V3_STATE_FILENAME,
                ] {
                    remove_regular_file_if_present(&program_data_dir.join(runtime_file));
                }
                super::clean_phone_thumbs_dir_safe(&program_data_dir);
            }
        }

        let _ = super::uninstall_explorer_context_menu();
        if let Some(exp_dir) = super::explorer_action_ipc_dir() {
            remove_regular_file_if_present(&exp_dir.join(super::EXPLORER_ACTION_FILENAME));
        }

        tracing::info!(
            deleted_service,
            purge_config = opts.purge_config,
            "VeloxService disinstallato nativamente"
        );
        Ok(())
    }

    pub(super) fn run_uninstall_service_cli(rest_args: &[OsString]) -> ExitCode {
        let opts = parse_uninstall_service_options(rest_args);
        let settings_path = program_data_velox_dir().join(velox_core::settings::SETTINGS_FILENAME);
        if settings_path.is_file() {
            let s = velox_core::settings::VeloxSettings::load(&settings_path);
            crate::i18n::set_ui_language(s.ui_language);
        }
        if !(is_running_as_admin() || is_running_as_system()) {
            let msg = crate::i18n::tr(
                "Privilegi di Amministratore richiesti per disinstallare VeloxService.",
            );
            tracing::error!("{msg}");
            if !opts.silent {
                show_uninstall_error_dialog(msg);
            }
            return ExitCode::FAILURE;
        }

        match uninstall_velox_service_native(&opts) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(error = %err, "disinstallazione nativa VeloxService fallita");
                if !opts.silent {
                    let msg = crate::i18n::pick(
                        format!("Disinstallazione del servizio Velox non riuscita:\n\n{err}"),
                        format!("Velox service uninstallation failed:\n\n{err}"),
                    );
                    show_uninstall_error_dialog(&msg);
                }
                ExitCode::FAILURE
            }
        }
    }

    fn install_velox_service_native(
        opts: &InstallServiceOptions,
    ) -> Result<(PathBuf, u16), (String, bool, Option<PathBuf>)> {
        if !(is_running_as_admin() || is_running_as_system()) {
            return Err((
                crate::i18n::tr("Privilegi Amministratore richiesti per installare VeloxService.")
                    .to_owned(),
                false,
                None,
            ));
        }

        enable_admin_security_privileges();

        // Lock & verify the live kernel image immediately BEFORE waiting on caller PID or SCM
        // to eliminate rename-swap TOCTOU attacks in user-writable folders (e.g. Downloads).
        let (src_path, mut src_file, expected_len) =
            open_verified_source_exe_handle().map_err(|e| (e, false, None))?;

        if let Some(pid) = opts.caller_pid {
            wait_for_pid_exit(pid, 8_000);
        }
        // Gracefully close any other running Velox GUI windows (e.g. tray instances holding UDP 47984).
        crate::tray::close_all_existing_dashboard_windows();

        // Stop any running VeloxService before swapping the binary in Program Files.
        let was_installed = stop_velox_service(Duration::from_secs(10))
            .map_err(|e| (e, true, Some(src_path.clone())))?;
        remove_legacy_scheduled_task();

        let (effective_args, effective_port) = if !opts.has_explicit_service_args && was_installed {
            if let Some(mut existing_args) = query_existing_service_args() {
                let port = fill_default_service_args(&mut existing_args);
                (existing_args, port)
            } else {
                (opts.service_args.clone(), opts.port)
            }
        } else {
            (opts.service_args.clone(), opts.port)
        };

        let result: Result<(PathBuf, u16), String> = (|| {
            let dest_exe = installed_service_exe_path();
            let install_dir = dest_exe
                .parent()
                .ok_or_else(|| "percorso Program Files\\Velox non valido".to_owned())?;
            ensure_safe_dir_with_dacl(install_dir, PROGRAM_FILES_VELOX_DIR_SDDL, None, None)?;
            install_binary_from_open_handle(&src_path, &mut src_file, expected_len, &dest_exe)?;

            let program_data_dir = program_data_velox_dir();
            ensure_safe_dir_with_dacl(
                &program_data_dir,
                PROGRAM_DATA_VELOX_DIR_SDDL,
                Some(FILE_SYSTEM_AND_ADMINS_ONLY_SDDL),
                Some("updates"),
            )?;
            let updates_dir = program_data_dir.join("updates");
            ensure_safe_dir_with_dacl(
                &updates_dir,
                PROGRAM_DATA_UPDATES_DIR_SDDL,
                Some(FILE_SYSTEM_AND_ADMINS_ONLY_SDDL),
                None,
            )?;

            migrate_user_config_to_program_data(&program_data_dir);
            let _ = super::ensure_companion_v3_cmd_file_initialized(&program_data_dir);
            write_service_mode_marker_atomically(&program_data_dir)?;

            // Ensure TLS identity exists right during installation so we can initialize the
            // Parsec-style `Username#12345` tag atomically into `ProgramData\Velox\settings.json`.
            let cert_sha256 = match velox_core::security::HostIdentity::load_or_generate(
                &program_data_dir,
            ) {
                Ok(id) => {
                    let _ = restrict_file_to_system_and_admins(&program_data_dir.join("host_key.der"));
                    allow_authenticated_users_read(&program_data_dir.join("host_cert.der"));
                    id.cert_sha256
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "HostIdentity non generabile durante installazione; uso seed fallback per tag"
                    );
                    let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Velox-PC".to_owned());
                    velox_core::security::sha256_hex(host.as_bytes())
                }
            };

            let settings_path = program_data_dir.join(velox_core::settings::SETTINGS_FILENAME);
            let mut settings = velox_core::settings::VeloxSettings::load(&settings_path);
            let avoid_tags: Vec<String> = velox_core::friends::FriendsStore::load(
                &program_data_dir.join(crate::FRIENDS_FILENAME),
            )
            .entries
            .into_iter()
            .filter_map(|e| e.user_tag)
            .collect();

            let mut settings_changed = false;
            if let Some(requested_lang) = opts.language {
                settings.ui_language = requested_lang;
                settings_changed = true;
                crate::i18n::set_ui_language(requested_lang);
                tracing::info!(
                    ui_language = requested_lang.as_code(),
                    "lingua UI Velox configurata durante installazione"
                );
            } else {
                crate::i18n::set_ui_language(settings.ui_language);
            }
            if let Some(ref requested_user) = opts.username {
                match settings.set_username(requested_user, &cert_sha256, &avoid_tags) {
                    Ok(tag) => {
                        tracing::info!(user_tag = %tag, "username Velox configurato durante installazione");
                        settings_changed = true;
                    }
                    Err(err) => {
                        tracing::warn!(
                            username = %requested_user,
                            error = %err,
                            "username passato a --install-service ignorato"
                        );
                    }
                }
            }
            if settings.current_user_tag().is_none() {
                let fallback = crate::default_windows_username();
                if settings.ensure_user_tag(&cert_sha256, &fallback, &avoid_tags) {
                    settings_changed = true;
                }
            }
            if settings_changed {
                if let Err(err) = settings.save_atomic(&settings_path) {
                    tracing::warn!(error = %err, "salvataggio settings.json durante installazione fallito");
                } else {
                    allow_authenticated_users_read(&settings_path);
                }
            }

            enable_software_sas_policy()?;
            configure_firewall_rules_native(&dest_exe, effective_port);
            register_or_update_velox_service(&dest_exe, &effective_args)?;
            start_velox_service(Duration::from_secs(10))?;

            // Synchronize elevated Windows logon autostart (`VeloxAutostart`) with `settings.json`
            // (enabled by default on fresh installs, preserved if the user toggled it off).
            let autostart_desired = settings.auto_start_windows;
            if let Err(err) = configure_windows_autostart_native(autostart_desired) {
                tracing::warn!(
                    enabled = autostart_desired,
                    error = %err,
                    "configurazione VeloxAutostart non riuscita"
                );
            }

            // VeloxService now runs in on-demand standby (zero listening ports until Velox.exe opens).
            // Verify the service actually initialized its `Global\VeloxUiActive` presence mutex cleanly.
            let ui_mutex_name = to_wide_null(UI_ACTIVE_MUTEX);
            let probe_access = SYNCHRONIZATION_ACCESS_RIGHTS(
                SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE_MASK,
            );
            let mut service_ready = false;
            for _ in 0..30 {
                if let Ok(h) = unsafe {
                    OpenMutexW(probe_access, false, PCWSTR::from_raw(ui_mutex_name.as_ptr()))
                } {
                    let _g = HandleGuard::new(h);
                    service_ready = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if !service_ready {
                return Err(crate::i18n::tr(
                    "VeloxService è avviato ma non ha inizializzato il canale di presenza UI entro 3s.",
                )
                .to_owned());
            }

            if opts.no_desktop_shortcut {
                // Remove legacy per-user Desktop shortcut when Inno Setup manages `{autodesktop}\Velox.lnk`
                // so the user never ends up with duplicate Desktop icons (anti-junction + impersonated).
                let profile_opt = resolve_active_user_profile_dir().or_else(|| {
                    (!is_running_as_system())
                        .then(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
                        .flatten()
                });
                if let Some(profile) = profile_opt {
                    remove_user_desktop_shortcut_safely(&profile, &["Desktop"], "Velox.lnk");
                    remove_user_desktop_shortcut_safely(
                        &profile,
                        &["OneDrive", "Desktop"],
                        "Velox.lnk",
                    );
                }
            } else {
                update_desktop_shortcut_best_effort(&dest_exe);
            }
            Ok((dest_exe, effective_port))
        })();

        result.map_err(|err| (err, was_installed, Some(src_path)))
    }

    pub(super) fn run_install_service_cli(rest_args: &[OsString]) -> ExitCode {
        let opts = parse_install_service_options(rest_args);
        if let Some(lang) = opts.language {
            crate::i18n::set_ui_language(lang);
        } else {
            let settings_path =
                program_data_velox_dir().join(velox_core::settings::SETTINGS_FILENAME);
            if settings_path.is_file() {
                let s = velox_core::settings::VeloxSettings::load(&settings_path);
                crate::i18n::set_ui_language(s.ui_language);
            }
        }
        if !(is_running_as_admin() || is_running_as_system()) {
            let mut forward_args: Vec<OsString> = if opts.has_explicit_service_args {
                opts.service_args.clone()
            } else {
                Vec::new()
            };
            if let Some(ref u) = opts.username {
                forward_args.push(OsString::from("--username"));
                forward_args.push(OsString::from(u));
            }
            if let Some(lang) = opts.language {
                forward_args.push(OsString::from("--language"));
                forward_args.push(OsString::from(lang.as_code()));
            }
            if !opts.elevated_attempt
                && launch_install_service_elevated(
                    0,
                    &forward_args,
                    true,
                    opts.no_relaunch,
                    opts.silent,
                )
                .is_ok()
            {
                return ExitCode::SUCCESS;
            }
            if !opts.silent {
                show_install_error_dialog(crate::i18n::tr(
                    "Impossibile ottenere i privilegi di Amministratore (UAC annullato o negato).",
                ));
            }
            return ExitCode::FAILURE;
        }

        match install_velox_service_native(&opts) {
            Ok((dest_exe, effective_port)) => {
                tracing::info!(
                    dest = %dest_exe.display(),
                    port = effective_port,
                    system_host_alive = is_system_host_running(),
                    "VeloxService installato e avviato nativamente (zero PowerShell)"
                );
                if !opts.no_relaunch {
                    let mut cmd = Command::new(&dest_exe);
                    if let Some(parent) = dest_exe.parent() {
                        cmd.current_dir(parent);
                    }
                    let _ = cmd
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }
                ExitCode::SUCCESS
            }
            Err((err, was_installed, fallback_exe)) => {
                tracing::error!(error = %err, "installazione nativa VeloxService fallita");
                // Recover cleanly so a remote host never stays completely offline after a failed attempt.
                if was_installed {
                    let _ = start_velox_service(Duration::from_secs(5));
                }
                if !opts.no_relaunch {
                    let relaunch = fallback_exe.or_else(|| std::env::current_exe().ok());
                    if let Some(exe) = relaunch {
                        let mut cmd = Command::new(&exe);
                        if let Some(parent) = exe.parent() {
                            cmd.current_dir(parent);
                        }
                        let _ = cmd
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn();
                    }
                }
                if !opts.silent {
                    let msg = crate::i18n::pick(
                        format!("Installazione del servizio Velox non riuscita:\n\n{err}"),
                        format!("Velox service installation failed:\n\n{err}"),
                    );
                    show_install_error_dialog(&msg);
                }
                ExitCode::FAILURE
            }
        }
    }

    pub(super) fn is_velox_service_installed() -> bool {
        // SAFETY: Connects to local SCM with minimal `SC_MANAGER_CONNECT` rights.
        let Ok(scm_raw) = (unsafe {
            OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
        }) else {
            return false;
        };
        let scm = ScHandleGuard(scm_raw);
        let svc_name = to_wide_null(SERVICE_NAME);

        // SAFETY: `scm` is valid and `svc_name` is null-terminated UTF-16.
        match unsafe {
            OpenServiceW(
                scm.raw(),
                PCWSTR::from_raw(svc_name.as_ptr()),
                SERVICE_QUERY_STATUS,
            )
        } {
            Ok(svc_raw) => {
                let _svc = ScHandleGuard(svc_raw);
                true
            }
            Err(err) => WIN32_ERROR::from_error(&err) == Some(ERROR_ACCESS_DENIED),
        }
    }

    pub(super) fn stop_velox_service(timeout: Duration) -> Result<bool, String> {
        // SAFETY: Connects to local SCM with `SC_MANAGER_CONNECT`.
        let scm = ScHandleGuard(
            unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
                .map_err(|e| format!("OpenSCManagerW failed: {e}"))?,
        );
        let svc_name = to_wide_null(SERVICE_NAME);

        // SAFETY: `scm` is valid and `svc_name` is null-terminated UTF-16.
        let svc = match unsafe {
            OpenServiceW(
                scm.raw(),
                PCWSTR::from_raw(svc_name.as_ptr()),
                SERVICE_STOP | SERVICE_QUERY_STATUS,
            )
        } {
            Ok(h) => ScHandleGuard(h),
            Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
                return Ok(false);
            }
            Err(err) => {
                return Err(format!("OpenServiceW({SERVICE_NAME}) failed: {err}"));
            }
        };

        let mut status = SERVICE_STATUS::default();
        // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
        unsafe { QueryServiceStatus(svc.raw(), &mut status) }
            .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;
        if status.dwCurrentState == SERVICE_STOPPED {
            return Ok(true);
        }

        if status.dwCurrentState != SERVICE_STOP_PENDING {
            // SAFETY: `svc` is opened with `SERVICE_STOP`.
            match unsafe { ControlService(svc.raw(), SERVICE_CONTROL_STOP, &mut status) } {
                Ok(()) => {
                    if status.dwCurrentState == SERVICE_STOPPED {
                        return Ok(true);
                    }
                }
                Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_NOT_ACTIVE) => {
                    return Ok(true);
                }
                Err(err) => {
                    return Err(format!(
                        "ControlService({SERVICE_NAME}, STOP) failed: {err}"
                    ));
                }
            }
        }

        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
            unsafe { QueryServiceStatus(svc.raw(), &mut status) }
                .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;
            if status.dwCurrentState == SERVICE_STOPPED {
                return Ok(true);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "timed out waiting for {SERVICE_NAME} to stop after {}ms",
                    timeout.as_millis()
                ));
            }
            std::thread::sleep(SCM_POLL_INTERVAL.min(remaining));
        }
    }

    pub(super) fn start_velox_service(timeout: Duration) -> Result<(), String> {
        // SAFETY: Connects to local SCM with `SC_MANAGER_CONNECT`.
        let scm = ScHandleGuard(
            unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
                .map_err(|e| format!("OpenSCManagerW failed: {e}"))?,
        );
        let svc_name = to_wide_null(SERVICE_NAME);

        // SAFETY: `scm` is valid and `svc_name` is null-terminated UTF-16.
        let svc = ScHandleGuard(
            unsafe {
                OpenServiceW(
                    scm.raw(),
                    PCWSTR::from_raw(svc_name.as_ptr()),
                    SERVICE_START | SERVICE_QUERY_STATUS,
                )
            }
            .map_err(|e| format!("OpenServiceW({SERVICE_NAME}) failed: {e}"))?,
        );

        let mut status = SERVICE_STATUS::default();
        // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
        unsafe { QueryServiceStatus(svc.raw(), &mut status) }
            .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;
        if status.dwCurrentState == SERVICE_RUNNING {
            return Ok(());
        }

        if status.dwCurrentState != SERVICE_START_PENDING {
            // SAFETY: `svc` is opened with `SERVICE_START`; `None` passes 0 start arguments.
            match unsafe { StartServiceW(svc.raw(), None) } {
                Ok(()) => {}
                Err(err)
                    if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_ALREADY_RUNNING) =>
                {
                    return Ok(());
                }
                Err(err) => {
                    return Err(format!("StartServiceW({SERVICE_NAME}) failed: {err}"));
                }
            }
        }

        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: `svc` is a valid handle opened with `SERVICE_QUERY_STATUS`.
            unsafe { QueryServiceStatus(svc.raw(), &mut status) }
                .map_err(|e| format!("QueryServiceStatus({SERVICE_NAME}) failed: {e}"))?;
            if status.dwCurrentState == SERVICE_RUNNING {
                return Ok(());
            }
            if status.dwCurrentState == SERVICE_STOPPED {
                return Err(format!(
                    "{SERVICE_NAME} stopped unexpectedly while starting (win32_exit={})",
                    status.dwWin32ExitCode
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "timed out waiting for {SERVICE_NAME} to reach RUNNING after {}ms",
                    timeout.as_millis()
                ));
            }
            std::thread::sleep(SCM_POLL_INTERVAL.min(remaining));
        }
    }

    pub(super) fn run_windows_service_dispatcher(forwarded_args: Vec<OsString>) -> ExitCode {
        let safe_args = filter_safe_service_args(&forwarded_args);
        let store = FORWARDED_ARGS.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(mut guard) = store.lock() {
            *guard = safe_args;
        }
        SERVICE_STOP_REQUESTED.store(false, Ordering::SeqCst);
        SESSION_CHANGED_FLAG.store(false, Ordering::SeqCst);

        let mut svc_name_wide = to_wide_null(SERVICE_NAME);
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: PWSTR::from_raw(svc_name_wide.as_mut_ptr()),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW::default(),
        ];

        // SAFETY: `table` is null-terminated and lives until `StartServiceCtrlDispatcherW` returns.
        match unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "StartServiceCtrlDispatcherW failed (Velox --service must be launched by Windows SCM)"
                );
                ExitCode::FAILURE
            }
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
        let _ = std::panic::catch_unwind(service_main_impl);
    }

    fn service_main_impl() {
        let svc_name = to_wide_null(SERVICE_NAME);
        // SAFETY: Registers our SCM control handler for `VeloxService`.
        let status_handle = match unsafe {
            RegisterServiceCtrlHandlerExW(
                PCWSTR::from_raw(svc_name.as_ptr()),
                Some(service_ctrl_handler_ex),
                None,
            )
        } {
            Ok(h) => h,
            Err(err) => {
                tracing::error!(error = %err, "RegisterServiceCtrlHandlerExW failed");
                return;
            }
        };

        report_service_status(status_handle, SERVICE_START_PENDING, 0, NO_ERROR.0, 1, 5_000);

        // Auto-reset unnamed event to wake the supervisor loop immediately on SCM notifications.
        let wake_event = match unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .ok()
            .and_then(HandleGuard::new)
        {
            Some(ev) => ev,
            None => {
                tracing::error!("CreateEventW(wake_event) failed");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        let stop_event = match create_system_host_stop_event() {
            Ok(ev) => ev,
            Err(err) => {
                tracing::error!(error = %err, "failed to create Global\\VeloxSystemHostStop");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        let ui_mutex = match create_ui_active_mutex() {
            Ok(m) => m,
            Err(err) => {
                tracing::error!(error = %err, "failed to create Global\\VeloxUiActive");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        let ui_wake_event = match create_ui_wake_event() {
            Ok(ev) => ev,
            Err(err) => {
                tracing::error!(error = %err, "failed to create Global\\VeloxUiWake");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        let ui_launch_event = match create_named_auto_event(UI_REQUEST_LAUNCH_EVENT, UI_WAKE_EVENT_SDDL) {
            Ok(ev) => ev,
            Err(err) => {
                tracing::error!(error = %err, "failed to create Global\\VeloxRequestUiLaunch");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        let ui_show_event = match create_named_auto_event(UI_SHOW_EXISTING_EVENT, SYSTEM_HOST_STOP_SDDL) {
            Ok(ev) => ev,
            Err(err) => {
                tracing::error!(error = %err, "failed to create Global\\VeloxShowExistingUi");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        let _kick_client_event = match create_named_auto_event(KICK_ACTIVE_CLIENT_EVENT, UI_KICK_EVENT_SDDL) {
            Ok(ev) => ev,
            Err(err) => {
                tracing::error!(error = %err, "failed to create Global\\VeloxKickClient");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        let _kick_block_client_event = match create_named_auto_event(KICK_AND_BLOCK_CLIENT_EVENT, UI_KICK_EVENT_SDDL) {
            Ok(ev) => ev,
            Err(err) => {
                tracing::error!(error = %err, "failed to create Global\\VeloxKickBlockClient");
                report_service_status(status_handle, SERVICE_STOPPED, 0, 1, 0, 0);
                return;
            }
        };

        // Pre-create protected `SYSTEM + Administrators` approval IPC events so standard users
        // can never pre-create/squat the kernel event names before Velox uses them.
        let _approval_req_event =
            create_named_auto_event(EVENT_APPROVAL_REQUEST, APPROVAL_EVENT_SDDL).ok();
        let _approval_ack_event =
            create_named_auto_event(EVENT_APPROVAL_ACK, APPROVAL_EVENT_SDDL).ok();
        let _approval_dec_event =
            create_named_auto_event(EVENT_APPROVAL_DECISION, APPROVAL_EVENT_SDDL).ok();
        let _clipboard_push_event =
            create_named_auto_event(CLIPBOARD_PUSH_EVENT, APPROVAL_EVENT_SDDL).ok();
        let _host_file_push_event =
            create_named_auto_event(HOST_FILE_PUSH_EVENT, APPROVAL_EVENT_SDDL).ok();
        let _host_file_push_cancel_event =
            create_named_auto_event(HOST_FILE_PUSH_CANCEL_EVENT, APPROVAL_EVENT_SDDL).ok();
        let _notification_action_event =
            create_named_auto_event(NOTIFICATION_ACTION_EVENT, APPROVAL_EVENT_SDDL).ok();
        let _rezume_push_event =
            create_named_auto_event(REZUME_PUSH_EVENT, APPROVAL_EVENT_SDDL).ok();
        let _drop_push_event =
            create_named_auto_event(DROP_PUSH_EVENT, APPROVAL_EVENT_SDDL).ok();
        let _phone_action_event =
            create_named_auto_event(PHONE_ACTION_EVENT, APPROVAL_EVENT_SDDL).ok();
        let _phone_data_req_event =
            create_named_auto_event(PHONE_DATA_REQ_EVENT, APPROVAL_EVENT_SDDL).ok();
        let _kick_client_req_event =
            create_named_auto_event(KICK_CLIENT_REQ_EVENT, APPROVAL_EVENT_SDDL).ok();
        let _companion_v3_cmd_event =
            create_named_auto_event(COMPANION_V3_CMD_EVENT, COMPANION_V3_CMD_EVENT_SDDL).ok();
        let _companion_v3_cmd_lock = SecurityDescriptorGuard::from_sddl(COMPANION_V3_CMD_LOCK_SDDL)
            .ok()
            .and_then(|sd| {
                let sa = sd.as_security_attributes();
                let wide = to_wide_null(super::COMPANION_V3_CMD_LOCK_MUTEX);
                unsafe { CreateMutexW(Some(&sa), false, PCWSTR::from_raw(wide.as_ptr())) }
                    .ok()
                    .and_then(HandleGuard::new)
            });
        let _companion_v3_state_event =
            create_named_auto_event(COMPANION_V3_STATE_EVENT, COMPANION_V3_STATE_EVENT_SDDL).ok();
        let _webcam_frame_event =
            create_named_auto_event(WEBCAM_FRAME_EVENT_GLOBAL, WEBCAM_FRAME_EVENT_SYSTEM_SDDL).ok();
        let _explorer_action_event =
            create_named_auto_event(EXPLORER_ACTION_EVENT, UI_WAKE_EVENT_SDDL).ok();

        let runtime_lock = SERVICE_RUNTIME.get_or_init(|| Mutex::new(ServiceRuntimeHandles::default()));
        if let Ok(mut rt) = runtime_lock.lock() {
            rt.status_handle = Some(SendServiceStatusHandle(status_handle));
            rt.wake_event = Some(SendHandle(wake_event.raw()));
        }

        let accepted_controls =
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE;
        report_service_status(
            status_handle,
            SERVICE_RUNNING,
            accepted_controls,
            NO_ERROR.0,
            0,
            0,
        );

        let forwarded_args = FORWARDED_ARGS
            .get()
            .and_then(|m| m.lock().ok().map(|g| g.clone()))
            .unwrap_or_default();

        tracing::info!(
            service = SERVICE_NAME,
            args = ?forwarded_args,
            "VeloxService entered RUNNING state"
        );

        let mut child: Option<ChildHostProcess> = None;
        let mut last_spawn_attempt: Option<Instant> = None;
        let mut last_ui_launch_at: Option<Instant> = None;
        let mut pre_login_handoff_until: Option<Instant> = None;
        let config_dir = program_data_velox_dir();
        if config_dir.exists() {
            let _ = super::ensure_companion_v3_cmd_file_initialized(&config_dir);
        }
        const PRE_LOGIN_LOGON_HANDOFF_GRACE: Duration = Duration::from_secs(20);

        while !SERVICE_STOP_REQUESTED.load(Ordering::SeqCst) {
            if let Some(active_child) = child.as_ref() {
                // SAFETY: `active_child.process` is a valid process handle.
                if unsafe { WaitForSingleObject(active_child.process.raw(), 0) == WAIT_OBJECT_0 } {
                    let mut exit_code = 0u32;
                    let _ = unsafe { GetExitCodeProcess(active_child.process.raw(), &mut exit_code) };
                    let uptime = active_child.spawned_at.elapsed();
                    tracing::warn!(
                        pid = active_child.pid,
                        session_id = active_child.session_id,
                        exit_code,
                        uptime_ms = uptime.as_millis() as u64,
                        "interactive --system-host child exited"
                    );
                    if uptime < CHILD_HEALTHY_UPTIME_THRESHOLD {
                        // Enforce anti-spinloop backoff after rapid crashes.
                        last_spawn_attempt = Some(Instant::now());
                    }
                    child = None;
                }
            }

            let _ = SESSION_CHANGED_FLAG.swap(false, Ordering::SeqCst);
            // SAFETY: Returns the active physical console session ID or `0xFFFFFFFF`.
            let console_session = unsafe { WTSGetActiveConsoleSessionId() };
            // Enforce opt-in hosting while a user is logged in (`Global\VeloxUiActive`),
            // PLUS automatic pre-login Lock Screen hosting after a Wake-on-LAN / cold boot when
            // nobody has logged in yet (`WTSQueryUserToken` -> `ERROR_NO_TOKEN`) and either
            // `auto_start_windows` or an inbound `Unattended` friend grant is enabled.
            let ui_active = is_velox_ui_active(&ui_mutex);
            if ui_active {
                pre_login_handoff_until = None;
            }
            let pre_login_host = !ui_active
                && console_session != NO_ACTIVE_CONSOLE_SESSION
                && is_console_session_pre_login(console_session)
                && super::should_host_at_pre_login(&config_dir);
            if pre_login_host {
                pre_login_handoff_until = Some(Instant::now() + PRE_LOGIN_LOGON_HANDOFF_GRACE);
            }
            let in_logon_handoff = !ui_active
                && !pre_login_host
                && child.is_some()
                && pre_login_handoff_until.is_some_and(|deadline| Instant::now() < deadline)
                && super::should_host_at_pre_login(&config_dir);
            let should_host = console_session != NO_ACTIVE_CONSOLE_SESSION
                && (ui_active || pre_login_host || in_logon_handoff);

            if !should_host {
                pre_login_handoff_until = None;
                if let Some(old_child) = child.take() {
                    tracing::info!(
                        pid = old_child.pid,
                        session_id = old_child.session_id,
                        ui_active,
                        pre_login_host,
                        "Velox UI closed or no active console session; stopping --system-host"
                    );
                    stop_child_gracefully(old_child, &stop_event);
                }
                if !ui_active && !pre_login_host {
                    // Reset crash backoff once Velox UI is closed so reopening starts immediately.
                    last_spawn_attempt = None;
                }
            } else {
                match child.take() {
                    Some(active) if active.session_id == console_session => {
                        child = Some(active);
                    }
                    Some(old_child) => {
                        tracing::info!(
                            pid = old_child.pid,
                            old_session = old_child.session_id,
                            new_session = console_session,
                            "active console session changed; migrating --system-host"
                        );
                        stop_child_gracefully(old_child, &stop_event);
                    }
                    None => {}
                }

                if child.is_none() {
                    let backoff_elapsed = match last_spawn_attempt {
                        None => true,
                        Some(prev) => prev.elapsed() >= CHILD_RESPAWN_BACKOFF,
                    };
                    if backoff_elapsed {
                        // SAFETY: Reset stop event so the freshly spawned child does not observe a stale signal.
                        let _ = unsafe { ResetEvent(stop_event.raw()) };
                        last_spawn_attempt = Some(Instant::now());

                        match spawn_system_host_in_session(console_session, &forwarded_args) {
                            Ok(spawned) => {
                                tracing::info!(
                                    pid = spawned.pid,
                                    session_id = spawned.session_id,
                                    "spawned interactive --system-host as NT AUTHORITY\\SYSTEM"
                                );
                                child = Some(spawned);
                            }
                            Err(err) => {
                                tracing::error!(
                                    session_id = console_session,
                                    error = %err,
                                    "failed to spawn --system-host in console session"
                                );
                            }
                        }
                    }
                }
            }

            if SERVICE_STOP_REQUESTED.load(Ordering::SeqCst) {
                break;
            }

            // SAFETY: All 3 handles remain valid for the entire supervisor loop.
            let wait_handles = [wake_event.raw(), ui_wake_event.raw(), ui_launch_event.raw()];
            let wait_res =
                unsafe { WaitForMultipleObjects(&wait_handles, false, SUPERVISOR_POLL_MS) };
            if wait_res.0 == WAIT_OBJECT_0.0 + 2 && !SERVICE_STOP_REQUESTED.load(Ordering::SeqCst) {
                let console_sid = unsafe { WTSGetActiveConsoleSessionId() };
                if is_velox_ui_active(&ui_mutex) {
                    // Elevated Dashboard is already open (possibly hidden in tray): ask it to show itself.
                    let _ = unsafe { SetEvent(ui_show_event.raw()) };
                } else if console_sid != NO_ACTIVE_CONSOLE_SESSION {
                    let cooled_down = last_ui_launch_at
                        .is_none_or(|prev| prev.elapsed() >= Duration::from_millis(1_200));
                    if cooled_down {
                        last_ui_launch_at = Some(Instant::now());
                        match spawn_elevated_ui_for_console_admin(console_sid) {
                            Ok(pid) => tracing::info!(
                                pid,
                                session_id = console_sid,
                                "launched elevated Velox UI via console Administrator linked token (zero UAC)"
                            ),
                            Err(err) => tracing::warn!(
                                session_id = console_sid,
                                error = %err,
                                "elevated Velox UI launch skipped/denied"
                            ),
                        }
                    }
                }
            }
        }

        if let Some(active_child) = child.take() {
            tracing::info!(
                pid = active_child.pid,
                "stopping --system-host child during VeloxService shutdown"
            );
            stop_child_gracefully(active_child, &stop_event);
        }

        // Clear shared handles BEFORE dropping `wake_event` so `service_ctrl_handler_ex`
        // can never observe a closed handle.
        if let Ok(mut rt) = runtime_lock.lock() {
            rt.wake_event = None;
            rt.status_handle = None;
            report_service_status(status_handle, SERVICE_STOPPED, 0, NO_ERROR.0, 0, 0);
        } else {
            report_service_status(status_handle, SERVICE_STOPPED, 0, NO_ERROR.0, 0, 0);
        }
    }

    unsafe extern "system" fn service_ctrl_handler_ex(
        control: u32,
        event_type: u32,
        _event_data: *mut c_void,
        _context: *mut c_void,
    ) -> u32 {
        std::panic::catch_unwind(|| service_ctrl_handler_impl(control, event_type))
            .unwrap_or(NO_ERROR.0)
    }

    fn service_ctrl_handler_impl(control: u32, event_type: u32) -> u32 {
        match control {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
                SERVICE_STOP_REQUESTED.store(true, Ordering::SeqCst);
                if let Some(rt) = SERVICE_RUNTIME.get().and_then(|lock| lock.lock().ok()) {
                    if let Some(status_handle) = rt.status_handle {
                        report_service_status(
                            status_handle.0,
                            SERVICE_STOP_PENDING,
                            0,
                            NO_ERROR.0,
                            1,
                            5_000,
                        );
                    }
                    if let Some(wake_event) = rt.wake_event {
                        // SAFETY: `wake_event` is protected by `SERVICE_RUNTIME` and cleared
                        // before `wake_event`'s `HandleGuard` drops in `service_main_impl`.
                        let _ = unsafe { SetEvent(wake_event.0) };
                    }
                }
                NO_ERROR.0
            }
            SERVICE_CONTROL_SESSIONCHANGE => {
                if event_type == WTS_CONSOLE_CONNECT
                    || event_type == WTS_CONSOLE_DISCONNECT
                    || event_type == WTS_SESSION_LOGON
                    || event_type == WTS_SESSION_LOGOFF
                {
                    SESSION_CHANGED_FLAG.store(true, Ordering::SeqCst);
                    if let Some(rt) = SERVICE_RUNTIME.get().and_then(|lock| lock.lock().ok()) {
                        if let Some(wake_event) = rt.wake_event {
                            // SAFETY: Protected by `SERVICE_RUNTIME` until cleared prior to drop.
                            let _ = unsafe { SetEvent(wake_event.0) };
                        }
                    }
                }
                NO_ERROR.0
            }
            SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
            _ => ERROR_CALL_NOT_IMPLEMENTED.0,
        }
    }

    /// Returns `true` when `console_session` is an active physical console session with no
    /// interactive user logged in yet (`WTSQueryUserToken` fails with `ERROR_NO_TOKEN` / `1008`),
    /// i.e., Windows is at the pre-login Lock/Login Screen (`Winlogon`) after Wake-on-LAN or boot.
    fn is_console_session_pre_login(console_session: u32) -> bool {
        if console_session == NO_ACTIVE_CONSOLE_SESSION {
            return false;
        }
        let mut raw_token = HANDLE::default();
        // SAFETY: `WTSQueryUserToken` requires `SE_TCB_NAME` (held by `NT AUTHORITY\SYSTEM`) and
        // returns `ERROR_NO_TOKEN` (`1008`) when nobody is logged in on `console_session`.
        match unsafe { WTSQueryUserToken(console_session, &mut raw_token) } {
            Ok(()) => {
                let _ = HandleGuard::new(raw_token);
                false
            }
            Err(err) => err.code() == ERROR_NO_TOKEN.to_hresult(),
        }
    }

    fn report_service_status(
        handle: SERVICE_STATUS_HANDLE,
        state: SERVICE_STATUS_CURRENT_STATE,
        controls_accepted: u32,
        win32_exit_code: u32,
        check_point: u32,
        wait_hint: u32,
    ) {
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: controls_accepted,
            dwWin32ExitCode: win32_exit_code,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: check_point,
            dwWaitHint: wait_hint,
        };
        // SAFETY: `handle` was obtained from `RegisterServiceCtrlHandlerExW` and `status` is valid.
        let _ = unsafe { SetServiceStatus(handle, &status) };
    }

    fn create_system_host_stop_event() -> Result<HandleGuard, String> {
        let sd = SecurityDescriptorGuard::from_sddl(SYSTEM_HOST_STOP_SDDL)?;
        let sa = sd.as_security_attributes();
        let name = to_wide_null(SYSTEM_HOST_STOP_EVENT);

        // SAFETY: `sa` points to `sd` which outlives `CreateEventW`; `name` is null-terminated UTF-16.
        let handle = unsafe {
            CreateEventW(Some(&sa), true, false, PCWSTR::from_raw(name.as_ptr()))
        }
        .map_err(|e| format!("CreateEventW(VeloxSystemHostStop) failed: {e}"))?;
        let guard = HandleGuard::new(handle)
            .ok_or_else(|| "CreateEventW(VeloxSystemHostStop) returned invalid handle".to_owned())?;
        // Ensure clean unsignaled state even if a handle already existed.
        let _ = unsafe { ResetEvent(guard.raw()) };
        Ok(guard)
    }

    fn create_ui_active_mutex() -> Result<HandleGuard, String> {
        let sd = SecurityDescriptorGuard::from_sddl(UI_ACTIVE_MUTEX_SDDL)?;
        let sa = sd.as_security_attributes();
        let name = to_wide_null(UI_ACTIVE_MUTEX);

        // SAFETY: `sa` points to `sd` which outlives `CreateMutexW`; `initial_owner = false`
        // so `VeloxService` starts dormant until `Velox.exe` opens and acquires the mutex.
        let handle = unsafe {
            CreateMutexW(Some(&sa), false, PCWSTR::from_raw(name.as_ptr()))
        }
        .map_err(|e| format!("CreateMutexW(VeloxUiActive) failed: {e}"))?;
        HandleGuard::new(handle)
            .ok_or_else(|| "CreateMutexW(VeloxUiActive) returned invalid handle".to_owned())
    }

    pub(super) struct FriendsLockGuard {
        handle: HandleGuard,
        held: bool,
    }

    impl Drop for FriendsLockGuard {
        fn drop(&mut self) {
            if self.held {
                // SAFETY: `self.handle` is a valid mutex handle owned by this thread via
                // `WaitForSingleObject` returning `WAIT_OBJECT_0` or `WAIT_ABANDONED`.
                unsafe {
                    let _ = ReleaseMutex(self.handle.raw());
                }
            }
        }
    }

    pub(super) fn acquire_friends_store_lock() -> Option<FriendsLockGuard> {
        const FRIENDS_LOCK_TIMEOUT_MS: u32 = 3_000;
        let name_global = to_wide_null(FRIENDS_LOCK_MUTEX);

        let handle_guard = SecurityDescriptorGuard::from_sddl(SYSTEM_HOST_STOP_SDDL)
            .ok()
            .and_then(|sd| {
                let sa = sd.as_security_attributes();
                // SAFETY: `sa` points to `sd` which outlives `CreateMutexW`; `name_global` is NUL-terminated.
                unsafe { CreateMutexW(Some(&sa), false, PCWSTR::from_raw(name_global.as_ptr())) }
                    .ok()
                    .and_then(HandleGuard::new)
            })
            .or_else(|| {
                let access = SYNCHRONIZATION_ACCESS_RIGHTS(
                    SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE_MASK,
                );
                // SAFETY: `name_global` is NUL-terminated UTF-16.
                unsafe { OpenMutexW(access, false, PCWSTR::from_raw(name_global.as_ptr())) }
                    .ok()
                    .and_then(HandleGuard::new)
            })
            .or_else(|| {
                let name_local = to_wide_null("Local\\VeloxFriendsLock");
                // SAFETY: `name_local` is NUL-terminated UTF-16; default DACL for standalone non-admin runs.
                unsafe { CreateMutexW(None, false, PCWSTR::from_raw(name_local.as_ptr())) }
                    .ok()
                    .and_then(HandleGuard::new)
            })?;

        // SAFETY: `handle_guard` owns a valid mutex HANDLE; bounded 3s wait avoids deadlocks.
        let wait_res = unsafe { WaitForSingleObject(handle_guard.raw(), FRIENDS_LOCK_TIMEOUT_MS) };
        if wait_res == WAIT_OBJECT_0 || wait_res == WAIT_ABANDONED {
            if wait_res == WAIT_ABANDONED {
                tracing::warn!("acquired abandoned Global\\VeloxFriendsLock mutex; continuing safely");
            }
            Some(FriendsLockGuard {
                handle: handle_guard,
                held: true,
            })
        } else {
            tracing::warn!(
                wait_code = wait_res.0,
                "timed out waiting for Global\\VeloxFriendsLock; proceeding without lock"
            );
            None
        }
    }

    pub(super) struct CompanionV3CmdLockGuard {
        handle: HandleGuard,
        held: bool,
    }

    impl Drop for CompanionV3CmdLockGuard {
        fn drop(&mut self) {
            if self.held {
                // SAFETY: `self.handle` is a valid mutex handle acquired via `WaitForSingleObject`
                // returning `WAIT_OBJECT_0` or `WAIT_ABANDONED`.
                unsafe {
                    let _ = ReleaseMutex(self.handle.raw());
                }
            }
        }
    }

    pub(super) fn acquire_companion_v3_cmd_lock() -> Option<CompanionV3CmdLockGuard> {
        const CMD_LOCK_TIMEOUT_MS: u32 = 3_000;
        let access = SYNCHRONIZATION_ACCESS_RIGHTS(
            SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE_MASK,
        );
        let try_create_with_sddl = |name: &str| -> Option<HandleGuard> {
            let wide = to_wide_null(name);
            let sd = SecurityDescriptorGuard::from_sddl(COMPANION_V3_CMD_LOCK_SDDL).ok()?;
            let sa = sd.as_security_attributes();
            // SAFETY: `sa` points to `sd` which outlives `CreateMutexW`; `wide` is NUL-terminated.
            unsafe { CreateMutexW(Some(&sa), false, PCWSTR::from_raw(wide.as_ptr())) }
                .ok()
                .and_then(HandleGuard::new)
        };
        let try_open_existing = |name: &str| -> Option<HandleGuard> {
            let wide = to_wide_null(name);
            // SAFETY: `wide` is NUL-terminated UTF-16.
            unsafe { OpenMutexW(access, false, PCWSTR::from_raw(wide.as_ptr())) }
                .ok()
                .and_then(HandleGuard::new)
        };

        let handle_guard = if super::is_portable_mode() {
            try_create_with_sddl(super::COMPANION_V3_CMD_LOCK_MUTEX_LOCAL)
                .or_else(|| try_open_existing(super::COMPANION_V3_CMD_LOCK_MUTEX_LOCAL))
                .or_else(|| {
                    let wide = to_wide_null(super::COMPANION_V3_CMD_LOCK_MUTEX_LOCAL);
                    unsafe { CreateMutexW(None, false, PCWSTR::from_raw(wide.as_ptr())) }
                        .ok()
                        .and_then(HandleGuard::new)
                })?
        } else {
            try_create_with_sddl(super::COMPANION_V3_CMD_LOCK_MUTEX)
                .or_else(|| try_open_existing(super::COMPANION_V3_CMD_LOCK_MUTEX))
                .or_else(|| try_create_with_sddl(super::COMPANION_V3_CMD_LOCK_MUTEX_LOCAL))
                .or_else(|| try_open_existing(super::COMPANION_V3_CMD_LOCK_MUTEX_LOCAL))
                .or_else(|| {
                    let wide = to_wide_null(super::COMPANION_V3_CMD_LOCK_MUTEX_LOCAL);
                    unsafe { CreateMutexW(None, false, PCWSTR::from_raw(wide.as_ptr())) }
                        .ok()
                        .and_then(HandleGuard::new)
                })?
        };

        // SAFETY: `handle_guard` owns a valid mutex HANDLE; bounded 3s wait avoids deadlocks.
        let wait_res = unsafe { WaitForSingleObject(handle_guard.raw(), CMD_LOCK_TIMEOUT_MS) };
        if wait_res == WAIT_OBJECT_0 || wait_res == WAIT_ABANDONED {
            if wait_res == WAIT_ABANDONED {
                tracing::warn!(
                    "acquired abandoned VeloxCompanionV3CmdLock mutex; continuing safely"
                );
            }
            Some(CompanionV3CmdLockGuard {
                handle: handle_guard,
                held: true,
            })
        } else {
            tracing::warn!(
                wait_code = wait_res.0,
                "timed out waiting for VeloxCompanionV3CmdLock; proceeding without lock"
            );
            None
        }
    }

    pub(super) fn prepare_driver_staging_dir() -> Result<PathBuf, String> {
        if is_running_as_system() || is_running_as_admin() {
            let program_data = program_data_velox_dir();
            velox_core::file_sync::ensure_no_reparse_in_path_chain(&program_data)
                .map_err(|e| format!("unsafe ProgramData\\Velox path chain: {e}"))?;
            if !program_data.exists() {
                ensure_safe_dir_with_dacl(
                    &program_data,
                    PROGRAM_DATA_VELOX_DIR_SDDL,
                    None,
                    None,
                )?;
            } else if !is_non_reparse_dir(&program_data) {
                return Err("ProgramData\\Velox is not a safe non-reparse directory".to_owned());
            }
            let staging = program_data.join("driver-staging");
            ensure_safe_dir_with_dacl(
                &staging,
                PROGRAM_DATA_UPDATES_DIR_SDDL,
                Some(FILE_SYSTEM_AND_ADMINS_ONLY_SDDL),
                None,
            )?;
            if !is_non_reparse_dir(&staging) {
                return Err("ProgramData\\Velox\\driver-staging failed anti-reparse verification".to_owned());
            }
            Ok(staging)
        } else {
            let local_app_data = local_app_data_dir()
                .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
                .filter(|p| p.is_absolute())
                .ok_or_else(|| "cannot resolve %LOCALAPPDATA% for driver staging".to_owned())?;
            velox_core::file_sync::ensure_no_reparse_in_path_chain(&local_app_data)
                .map_err(|e| format!("unsafe LOCALAPPDATA path chain: {e}"))?;
            let velox_local = local_app_data.join("Velox");
            if !velox_local.exists() {
                fs::create_dir_all(&velox_local)
                    .map_err(|e| format!("failed to create %LOCALAPPDATA%\\Velox: {e}"))?;
            }
            if !is_non_reparse_dir(&velox_local) {
                return Err("%LOCALAPPDATA%\\Velox is a reparse point or not a directory".to_owned());
            }
            let staging = velox_local.join("driver-staging");
            if !staging.exists() {
                fs::create_dir_all(&staging).map_err(|e| {
                    format!("failed to create %LOCALAPPDATA%\\Velox\\driver-staging: {e}")
                })?;
            }
            if !is_non_reparse_dir(&staging) {
                return Err(
                    "%LOCALAPPDATA%\\Velox\\driver-staging is a reparse point or not a directory"
                        .to_owned(),
                );
            }
            velox_core::file_sync::ensure_no_reparse_in_path_chain(&staging)
                .map_err(|e| format!("unsafe driver-staging path chain: {e}"))?;
            Ok(staging)
        }
    }

    pub(super) fn open_local_folder_medium_integrity(dir: &Path) -> Result<(), String> {
        if !dir.is_absolute() {
            return Err("refusing to open non-absolute directory path".to_owned());
        }
        let dir_str = dir
            .to_str()
            .ok_or_else(|| "directory path contains non-UTF-8 characters".to_owned())?;
        if dir_str.is_empty() || dir_str.chars().any(|c| c.is_control()) {
            return Err("directory path contains forbidden control characters".to_owned());
        }
        velox_core::file_sync::ensure_no_reparse_in_path_chain(dir)
            .map_err(|e| format!("unsafe directory path chain: {e}"))?;
        if !is_non_reparse_dir(dir) {
            return Err("target directory does not exist or is a reparse point".to_owned());
        }

        let sys_dir = system32_dir();
        velox_core::file_sync::ensure_no_reparse_in_path_chain(&sys_dir)
            .map_err(|e| format!("unsafe System32 path: {e}"))?;
        let s32_explorer = sys_dir.join("explorer.exe");
        let explorer_exe = if is_non_reparse_file(&s32_explorer) {
            s32_explorer
        } else {
            let win_explorer = sys_dir
                .parent()
                .map(|p| p.join("explorer.exe"))
                .ok_or_else(|| "cannot resolve Windows explorer.exe".to_owned())?;
            if !is_non_reparse_file(&win_explorer) {
                return Err("explorer.exe not found in System32 or SystemRoot".to_owned());
            }
            win_explorer
        };

        let running_system = is_running_as_system();
        let running_elevated = is_running_as_admin() || is_process_elevated();

        if running_system {
            let session_id = unsafe { WTSGetActiveConsoleSessionId() };
            if session_id == NO_ACTIVE_CONSOLE_SESSION {
                return Err(
                    "no active interactive console user session: refusing SYSTEM explorer launch"
                        .to_owned(),
                );
            }
            let mut user_token_raw = HANDLE::default();
            // SAFETY: `WTSQueryUserToken` returns the interactive user's filtered Medium-integrity
            // primary token when UAC is enabled (never `NT AUTHORITY\SYSTEM`).
            unsafe { WTSQueryUserToken(session_id, &mut user_token_raw) }
                .map_err(|e| format!("WTSQueryUserToken(open folder) failed: {e}"))?;
            let user_token = HandleGuard::new(user_token_raw)
                .ok_or_else(|| "WTSQueryUserToken returned null handle".to_owned())?;

            let mut primary_raw = HANDLE::default();
            let desired_access = TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID;
            unsafe {
                DuplicateTokenEx(
                    user_token.raw(),
                    desired_access,
                    None,
                    SecurityImpersonation,
                    TokenPrimary,
                    &mut primary_raw,
                )
            }
            .map_err(|e| format!("DuplicateTokenEx(console user folder open) failed: {e}"))?;
            let primary_token = HandleGuard::new(primary_raw)
                .ok_or_else(|| "DuplicateTokenEx returned null handle".to_owned())?;

            let env_block = EnvironmentBlockGuard::create_for_token(primary_token.raw()).map_err(
                |e| {
                    format!(
                        "CreateEnvironmentBlock(console user) failed ({e}): refusing SYSTEM env"
                    )
                },
            )?;

            let exe_wide = to_wide_null_os(explorer_exe.as_os_str());
            let args = [dir.as_os_str().to_os_string()];
            let mut cmd_wide = build_windows_command_line(&explorer_exe, &args);
            let sys_dir_wide = to_wide_null_os(sys_dir.as_os_str());
            let mut desktop_wide = to_wide_null("winsta0\\default");
            let startup = STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                lpDesktop: PWSTR::from_raw(desktop_wide.as_mut_ptr()),
                ..Default::default()
            };
            let mut proc_info = PROCESS_INFORMATION::default();

            // SAFETY: Spawns `explorer.exe` strictly under the interactive console user's primary
            // token and user environment block (NEVER `NT AUTHORITY\SYSTEM`).
            unsafe {
                CreateProcessAsUserW(
                    primary_token.raw(),
                    PCWSTR::from_raw(exe_wide.as_ptr()),
                    PWSTR::from_raw(cmd_wide.as_mut_ptr()),
                    None,
                    None,
                    false,
                    CREATE_UNICODE_ENVIRONMENT,
                    Some(env_block.as_ptr()),
                    PCWSTR::from_raw(sys_dir_wide.as_ptr()),
                    &startup,
                    &mut proc_info,
                )
            }
            .map_err(|e| format!("CreateProcessAsUserW(explorer) failed: {e}"))?;

            let _t = HandleGuard::new(proc_info.hThread);
            let _p = HandleGuard::new(proc_info.hProcess);
            Ok(())
        } else if running_elevated {
            // SAFETY: Queries the interactive shell window (`explorer.exe`, Medium integrity).
            let shell_hwnd = unsafe { GetShellWindow() };
            if shell_hwnd.0.is_null() {
                return Err(
                    "GetShellWindow returned null: refusing elevated explorer launch".to_owned(),
                );
            }
            let mut shell_pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(shell_hwnd, Some(&mut shell_pid));
            }
            if shell_pid == 0 {
                return Err(
                    "GetWindowThreadProcessId(shell) returned 0: refusing elevated explorer launch"
                        .to_owned(),
                );
            }
            let shell_proc_raw =
                unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid) }
                    .map_err(|e| format!("OpenProcess(shell pid={shell_pid}) failed: {e}"))?;
            let shell_proc = HandleGuard::new(shell_proc_raw)
                .ok_or_else(|| "OpenProcess(shell) returned null handle".to_owned())?;

            let mut shell_token_raw = HANDLE::default();
            unsafe { OpenProcessToken(shell_proc.raw(), TOKEN_DUPLICATE, &mut shell_token_raw) }
                .map_err(|e| format!("OpenProcessToken(shell) failed: {e}"))?;
            let shell_token = HandleGuard::new(shell_token_raw)
                .ok_or_else(|| "OpenProcessToken(shell) returned null handle".to_owned())?;

            let mut medium_token_raw = HANDLE::default();
            let desired_access = TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID;
            unsafe {
                DuplicateTokenEx(
                    shell_token.raw(),
                    desired_access,
                    None,
                    SecurityImpersonation,
                    TokenPrimary,
                    &mut medium_token_raw,
                )
            }
            .map_err(|e| format!("DuplicateTokenEx(shell medium token) failed: {e}"))?;
            let medium_token = HandleGuard::new(medium_token_raw)
                .ok_or_else(|| "DuplicateTokenEx(shell) returned null handle".to_owned())?;

            let exe_wide = to_wide_null_os(explorer_exe.as_os_str());
            let args = [dir.as_os_str().to_os_string()];
            let mut cmd_wide = build_windows_command_line(&explorer_exe, &args);
            let sys_dir_wide = to_wide_null_os(sys_dir.as_os_str());
            let startup = STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                ..Default::default()
            };
            let mut proc_info = PROCESS_INFORMATION::default();

            // SAFETY: Spawns `explorer.exe` strictly under Explorer's Medium-integrity desktop token.
            unsafe {
                CreateProcessWithTokenW(
                    medium_token.raw(),
                    CREATE_PROCESS_LOGON_FLAGS(0),
                    PCWSTR::from_raw(exe_wide.as_ptr()),
                    PWSTR::from_raw(cmd_wide.as_mut_ptr()),
                    Default::default(),
                    None,
                    PCWSTR::from_raw(sys_dir_wide.as_ptr()),
                    &startup,
                    &mut proc_info,
                )
            }
            .map_err(|e| format!("CreateProcessWithTokenW(explorer de-elevated) failed: {e}"))?;

            let _t = HandleGuard::new(proc_info.hThread);
            let _p = HandleGuard::new(proc_info.hProcess);
            Ok(())
        } else {
            Command::new(&explorer_exe)
                .arg(dir)
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("Command::new(explorer.exe) failed: {e}"))
        }
    }

    fn create_ui_wake_event() -> Result<HandleGuard, String> {
        create_named_auto_event(UI_WAKE_EVENT, UI_WAKE_EVENT_SDDL)
    }

    fn create_named_auto_event(event_name: &str, sddl: &str) -> Result<HandleGuard, String> {
        let sd = SecurityDescriptorGuard::from_sddl(sddl)?;
        let sa = sd.as_security_attributes();
        let name = to_wide_null(event_name);

        // SAFETY: Auto-reset event (`bManualReset = false`) so `WaitForMultipleObjects`/polls clear cleanly.
        let handle = unsafe {
            CreateEventW(Some(&sa), false, false, PCWSTR::from_raw(name.as_ptr()))
        }
        .map_err(|e| format!("CreateEventW({event_name}) failed: {e}"))?;
        HandleGuard::new(handle)
            .ok_or_else(|| format!("CreateEventW({event_name}) returned invalid handle"))
    }

    /// Launches the hardened installed binary `C:\Program Files\Velox\Velox.exe` inside the
    /// active interactive console session using ONLY the console Administrator's own linked
    /// elevated token (never SYSTEM, never elevating non-Administrator Standard Users -> zero LPE).
    fn spawn_elevated_ui_for_console_admin(session_id: u32) -> Result<u32, String> {
        let exe_path = installed_service_exe_path();
        if !exe_path.is_file() {
            return Err(format!(
                "installed Velox binary missing at '{}'",
                exe_path.display()
            ));
        }

        let mut user_token_raw = HANDLE::default();
        // SAFETY: Queries the primary token of the logged-in user on the active physical console.
        unsafe { WTSQueryUserToken(session_id, &mut user_token_raw) }
            .map_err(|e| format!("WTSQueryUserToken(session={session_id}) failed: {e}"))?;
        let user_token = HandleGuard::new(user_token_raw)
            .ok_or_else(|| "WTSQueryUserToken returned invalid handle".to_owned())?;

        // STRICT ANTI-LPE CHECK: verify the console user is genuinely a Windows Administrator
        // (`TokenElevationTypeLimited` split-token admin or `TokenElevationTypeFull`).
        // Standard non-admin users report `TokenElevationTypeDefault` and are strictly denied.
        let mut elev_type = TOKEN_ELEVATION_TYPE(0);
        let mut ret_len = 0u32;
        unsafe {
            GetTokenInformation(
                user_token.raw(),
                TokenElevationType,
                Some((&mut elev_type as *mut TOKEN_ELEVATION_TYPE).cast()),
                std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32,
                &mut ret_len,
            )
        }
        .map_err(|e| format!("GetTokenInformation(TokenElevationType) failed: {e}"))?;

        let elevated_source_token = if elev_type == TokenElevationTypeLimited {
            let mut linked = TOKEN_LINKED_TOKEN::default();
            let mut linked_len = 0u32;
            unsafe {
                GetTokenInformation(
                    user_token.raw(),
                    TokenLinkedToken,
                    Some((&mut linked as *mut TOKEN_LINKED_TOKEN).cast()),
                    std::mem::size_of::<TOKEN_LINKED_TOKEN>() as u32,
                    &mut linked_len,
                )
            }
            .map_err(|e| format!("GetTokenInformation(TokenLinkedToken) failed: {e}"))?;
            let linked_guard = HandleGuard::new(linked.LinkedToken)
                .ok_or_else(|| "TokenLinkedToken returned invalid handle".to_owned())?;

            // Defense-in-depth: confirm the linked token is actually elevated.
            let mut elev = TOKEN_ELEVATION::default();
            let mut elev_len = 0u32;
            unsafe {
                GetTokenInformation(
                    linked_guard.raw(),
                    TokenElevation,
                    Some((&mut elev as *mut TOKEN_ELEVATION).cast()),
                    std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                    &mut elev_len,
                )
            }
            .map_err(|e| format!("GetTokenInformation(TokenElevation) failed: {e}"))?;
            if elev.TokenIsElevated == 0 {
                return Err("linked token is not elevated; refusing launch".to_owned());
            }
            linked_guard
        } else if elev_type == TokenElevationTypeFull {
            user_token
        } else {
            return Err(
                "console user is not a Windows Administrator (TokenElevationTypeDefault); refusing elevated launch"
                    .to_owned(),
            );
        };

        let mut primary_raw = HANDLE::default();
        unsafe {
            DuplicateTokenEx(
                elevated_source_token.raw(),
                TOKEN_MAXIMUM_ALLOWED,
                None,
                SecurityIdentification,
                TokenPrimary,
                &mut primary_raw,
            )
        }
        .map_err(|e| format!("DuplicateTokenEx(elevated user) failed: {e}"))?;
        let primary_token = HandleGuard::new(primary_raw)
            .ok_or_else(|| "DuplicateTokenEx returned invalid handle".to_owned())?;

        let env_block = match EnvironmentBlockGuard::create_for_token(primary_token.raw()) {
            Ok(block) => Some(block),
            Err(err) => {
                tracing::warn!(error = %err, "CreateEnvironmentBlock(user) failed; using inherited env");
                None
            }
        };

        // Fixed safe CLI arg (`--gui`) — zero caller-controlled command-line parameters!
        let fixed_args = [OsString::from("--gui")];
        let exe_wide = to_wide_null_os(exe_path.as_os_str());
        let mut cmd_wide = build_windows_command_line(&exe_path, &fixed_args);
        let mut desktop_wide = to_wide_null("winsta0\\default");
        let work_dir_wide = exe_path.parent().map(|p| to_wide_null_os(p.as_os_str()));
        let work_dir_pcwstr = work_dir_wide
            .as_ref()
            .map_or(PCWSTR::null(), |w| PCWSTR::from_raw(w.as_ptr()));
        let creation_flags = if env_block.is_some() {
            CREATE_UNICODE_ENVIRONMENT
        } else {
            Default::default()
        };
        let env_ptr = env_block.as_ref().map(EnvironmentBlockGuard::as_ptr);

        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR::from_raw(desktop_wide.as_mut_ptr()),
            ..Default::default()
        };
        let mut proc_info = PROCESS_INFORMATION::default();

        // SAFETY: All wide buffers, `startup`, `env_block`, and `primary_token` outlive the call.
        unsafe {
            CreateProcessAsUserW(
                primary_token.raw(),
                PCWSTR::from_raw(exe_wide.as_ptr()),
                PWSTR::from_raw(cmd_wide.as_mut_ptr()),
                None,
                None,
                false,
                creation_flags,
                env_ptr,
                work_dir_pcwstr,
                &startup,
                &mut proc_info,
            )
        }
        .map_err(|e| format!("CreateProcessAsUserW(elevated UI) failed: {e}"))?;

        let _t = HandleGuard::new(proc_info.hThread);
        let _p = HandleGuard::new(proc_info.hProcess);
        Ok(proc_info.dwProcessId)
    }

    /// Probes whether the interactive `Velox.exe` UI/Tray currently holds `Global\VeloxUiActive`.
    /// Returns `true` ONLY when another process holds the mutex (`WAIT_TIMEOUT`). If the mutex is
    /// free (`WAIT_OBJECT_0`) or abandoned after a crash (`WAIT_ABANDONED`), releases it immediately
    /// and returns `false`.
    fn is_velox_ui_active(ui_mutex: &HandleGuard) -> bool {
        // SAFETY: `ui_mutex.raw()` is a valid mutex handle owned by the service supervisor.
        let wait = unsafe { WaitForSingleObject(ui_mutex.raw(), 0) };
        if wait == WAIT_TIMEOUT {
            true
        } else {
            if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
                let _ = unsafe { ReleaseMutex(ui_mutex.raw()) };
            }
            false
        }
    }

    fn stop_child_gracefully(child: ChildHostProcess, stop_event: &HandleGuard) {
        // SAFETY: Both `stop_event` and `child.process` are valid RAII-owned handles.
        let _ = unsafe { SetEvent(stop_event.raw()) };
        let wait = unsafe {
            WaitForSingleObject(child.process.raw(), CHILD_GRACEFUL_STOP_TIMEOUT_MS)
        };
        if wait != WAIT_OBJECT_0 {
            tracing::warn!(
                pid = child.pid,
                timeout_ms = CHILD_GRACEFUL_STOP_TIMEOUT_MS,
                "interactive --system-host did not stop cleanly; invoking TerminateProcess fallback"
            );
            let _ = unsafe { TerminateProcess(child.process.raw(), 1) };
            let _ = unsafe { WaitForSingleObject(child.process.raw(), 1_000) };
        }
        let _ = unsafe { ResetEvent(stop_event.raw()) };
    }

    fn spawn_system_host_in_session(
        session_id: u32,
        forwarded_args: &[OsString],
    ) -> Result<ChildHostProcess, String> {
        let exe_path = std::env::current_exe()
            .map_err(|e| format!("std::env::current_exe failed: {e}"))?;

        let mut my_token_raw = HANDLE::default();
        // SAFETY: Opens the current SYSTEM service process token.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut my_token_raw) }
            .map_err(|e| format!("OpenProcessToken failed: {e}"))?;
        let my_token = HandleGuard::new(my_token_raw)
            .ok_or_else(|| "OpenProcessToken returned invalid handle".to_owned())?;

        let mut dup_token_raw = HANDLE::default();
        // SAFETY: Duplicates the SYSTEM token into a primary token suitable for `CreateProcessAsUserW`.
        unsafe {
            DuplicateTokenEx(
                my_token.raw(),
                TOKEN_MAXIMUM_ALLOWED,
                None,
                SecurityIdentification,
                TokenPrimary,
                &mut dup_token_raw,
            )
        }
        .map_err(|e| format!("DuplicateTokenEx failed: {e}"))?;
        let dup_token = HandleGuard::new(dup_token_raw)
            .ok_or_else(|| "DuplicateTokenEx returned invalid handle".to_owned())?;

        // SAFETY: Retargets the duplicated SYSTEM token to the active interactive console session.
        unsafe {
            SetTokenInformation(
                dup_token.raw(),
                TokenSessionId,
                (&session_id as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        }
        .map_err(|e| format!("SetTokenInformation(TokenSessionId={session_id}) failed: {e}"))?;

        let env_block = match EnvironmentBlockGuard::create_for_token(dup_token.raw()) {
            Ok(block) => Some(block),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "CreateEnvironmentBlock failed; spawning with inherited environment"
                );
                None
            }
        };

        let mut child_args = Vec::with_capacity(1 + forwarded_args.len());
        child_args.push(OsString::from("--system-host"));
        child_args.extend(forwarded_args.iter().cloned());

        let exe_wide = to_wide_null_os(exe_path.as_os_str());
        let mut cmd_wide = build_windows_command_line(&exe_path, &child_args);
        let mut desktop_wide = to_wide_null("winsta0\\default");
        let work_dir_wide = exe_path.parent().map(|p| to_wide_null_os(p.as_os_str()));
        let work_dir_pcwstr = work_dir_wide
            .as_ref()
            .map_or(PCWSTR::null(), |w| PCWSTR::from_raw(w.as_ptr()));

        let creation_flags = if env_block.is_some() {
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT
        } else {
            CREATE_NO_WINDOW
        };
        let env_ptr = env_block.as_ref().map(EnvironmentBlockGuard::as_ptr);

        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR::from_raw(desktop_wide.as_mut_ptr()),
            ..Default::default()
        };
        let mut proc_info = PROCESS_INFORMATION::default();

        // SAFETY: All wide buffers, `startup`, `env_block`, and `dup_token` remain alive
        // throughout the `CreateProcessAsUserW` call.
        unsafe {
            CreateProcessAsUserW(
                dup_token.raw(),
                PCWSTR::from_raw(exe_wide.as_ptr()),
                PWSTR::from_raw(cmd_wide.as_mut_ptr()),
                None,
                None,
                false,
                creation_flags,
                env_ptr,
                work_dir_pcwstr,
                &startup,
                &mut proc_info,
            )
        }
        .map_err(|e| format!("CreateProcessAsUserW failed: {e}"))?;

        // Close the primary thread handle immediately via RAII; retain only the process handle.
        let _thread_guard = HandleGuard::new(proc_info.hThread);
        let process_guard = HandleGuard::new(proc_info.hProcess)
            .ok_or_else(|| "CreateProcessAsUserW returned invalid process handle".to_owned())?;

        Ok(ChildHostProcess {
            process: process_guard,
            pid: proc_info.dwProcessId,
            session_id,
            spawned_at: Instant::now(),
        })
    }

    pub(super) fn build_windows_command_line(exe: &Path, args: &[OsString]) -> Vec<u16> {
        let mut cmd = Vec::with_capacity(128);
        append_quoted_windows_arg(&mut cmd, exe.as_os_str(), true);
        for arg in args {
            cmd.push(b' ' as u16);
            append_quoted_windows_arg(&mut cmd, arg.as_os_str(), false);
        }
        cmd.push(0);
        cmd
    }

    fn append_quoted_windows_arg(out: &mut Vec<u16>, arg: &OsStr, force_quote: bool) {
        let units: Vec<u16> = arg.encode_wide().collect();
        let needs_quotes = force_quote
            || units.is_empty()
            || units
                .iter()
                .any(|&u| u == b' ' as u16 || u == b'\t' as u16 || u == b'"' as u16);

        if !needs_quotes {
            out.extend_from_slice(&units);
            return;
        }

        out.push(b'"' as u16);
        let mut backslashes = 0usize;
        for &u in &units {
            if u == b'\\' as u16 {
                backslashes += 1;
            } else if u == b'"' as u16 {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push(b'\\' as u16);
                }
                out.push(b'"' as u16);
                backslashes = 0;
            } else {
                for _ in 0..backslashes {
                    out.push(b'\\' as u16);
                }
                backslashes = 0;
                out.push(u);
            }
        }
        for _ in 0..(backslashes * 2) {
            out.push(b'\\' as u16);
        }
        out.push(b'"' as u16);
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn to_wide_null_os(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_status_json_roundtrip_with_escapes_and_options() {
        let original = ServiceLiveStatus {
            pid: 4242,
            port: 47984,
            pairing_code: "5599".to_owned(),
            cert_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_owned(),
            velox_id: "VELOX-ABCD-1234".to_owned(),
            user_tag: Some("Alice#12345".to_owned()),
            device_name: "PC-Fisso-Casa".to_owned(),
            host_accepting_connections: false,
            lan_ip: "192.168.1.50".to_owned(),
            tailscale_ip: Some("100.64.12.34".to_owned()),
            public_endpoint: Some("203.0.113.10:47984".to_owned()),
            upnp_active: true,
            signaling_status: "Connected \"peer\" \\ line1\nline2".to_owned(),
            running_as_system: true,
            active_client_name: Some("LAPTOP-ALICE".to_owned()),
            active_client_ip: Some("100.64.0.11".to_owned()),
            active_client_platform: Some("Windows".to_owned()),
            active_client_view_only: true,
            active_client_location: Some("Rete privata Tailscale".to_owned()),
            active_client_since_unix: Some(1_735_130_000),
            active_client_count: 2,
            active_client_names: vec!["LAPTOP-ALICE".to_owned(), "PIXEL-BOB".to_owned()],
            active_client_rtt_ms: Some(18),
            active_client_battery_pct: Some(74),
            active_client_charging: true,
            active_client_network_kind: Some("Wi-Fi".to_owned()),
        };

        let json = serialize_live_status_json(&original);
        let parsed = parse_live_status_json(&json).expect("serialized status must parse");
        assert_eq!(parsed, original);

        // Sanitization checks: overlong/non-ASCII network kind and out-of-range battery are sanitized.
        let dirty_raw = r#"{
            "pid": 4242,
            "port": 47984,
            "active_client_rtt_ms": 25,
            "active_client_battery_pct": 145,
            "active_client_charging": true,
            "active_client_network_kind": "  Wi-Fi\u0007\u202E12345678901234567890  "
        }"#;
        let sanitized = parse_live_status_json(dirty_raw).expect("dirty status parses safely");
        assert_eq!(sanitized.active_client_rtt_ms, Some(25));
        assert_eq!(sanitized.active_client_battery_pct, None);
        assert!(sanitized.active_client_charging);
        assert_eq!(
            sanitized.active_client_network_kind.as_deref(),
            Some("Wi-Fi12345678901")
        );
    }

    #[test]
    fn live_status_json_roundtrip_with_null_optionals_and_unknown_fields() {
        let raw = r#"{
            "pid": 100,
            "port": 47984,
            "pairing_code": "1234-5678",
            "cert_sha256": "deadbeef",
            "velox_id": "VELOX-TEST",
            "lan_ip": "10.0.0.5",
            "tailscale_ip": null,
            "public_endpoint": null,
            "upnp_active": false,
            "signaling_status": "idle",
            "running_as_system": false,
            "future_extra": {"nested": [1, true, "ok"], "flag": null}
        }"#;

        let parsed = parse_live_status_json(raw).expect("valid JSON with extra fields must parse");
        assert_eq!(parsed.pid, 100);
        assert_eq!(parsed.port, 47984);
        assert_eq!(parsed.user_tag, None);
        assert_eq!(parsed.device_name, "");
        assert!(parsed.host_accepting_connections);
        assert_eq!(parsed.tailscale_ip, None);
        assert_eq!(parsed.public_endpoint, None);
        assert!(!parsed.upnp_active);
        assert!(!parsed.running_as_system);
        assert_eq!(parsed.active_client_rtt_ms, None);
        assert_eq!(parsed.active_client_battery_pct, None);
        assert!(!parsed.active_client_charging);
        assert_eq!(parsed.active_client_network_kind, None);
    }

    #[test]
    fn live_status_disk_write_and_read_atomic() {
        let dir = std::env::temp_dir().join(format!(
            "velox-service-live-status-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let status = ServiceLiveStatus {
            pid: 9876,
            port: 47984,
            pairing_code: "5599".to_owned(),
            cert_sha256: "abcd".to_owned(),
            velox_id: "VLX-1".to_owned(),
            user_tag: Some("VeloxUser#12345".to_owned()),
            device_name: "Ufficio-PC".to_owned(),
            host_accepting_connections: true,
            lan_ip: "192.168.1.2".to_owned(),
            tailscale_ip: None,
            public_endpoint: Some("198.51.100.7:47984".to_owned()),
            upnp_active: false,
            signaling_status: "ready".to_owned(),
            running_as_system: false,
            active_client_name: None,
            active_client_ip: None,
            active_client_platform: None,
            active_client_view_only: false,
            active_client_location: None,
            active_client_since_unix: None,
            active_client_count: 0,
            active_client_names: Vec::new(),
            active_client_rtt_ms: None,
            active_client_battery_pct: None,
            active_client_charging: false,
            active_client_network_kind: None,
        };

        write_live_status(&dir, &status);
        let read_back = read_live_status(&dir).expect("live_status.json should be readable");
        assert_eq!(read_back, status);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_status_rejects_oversized_or_corrupt_files() {
        let dir = std::env::temp_dir().join(format!(
            "velox-service-live-status-oversize-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");

        let oversized = " ".repeat(MAX_LIVE_STATUS_BYTES + 128);
        std::fs::write(dir.join(LIVE_STATUS_FILENAME), oversized).expect("write oversized");
        assert!(read_live_status(&dir).is_none());

        std::fs::write(dir.join(LIVE_STATUS_FILENAME), r#"{"pid": 1, "port": 99999}"#)
            .expect("write invalid port");
        assert!(read_live_status(&dir).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_safe_service_args_keeps_only_validated_allowlist() {
        let input: Vec<OsString> = [
            "--service",
            "--system-host",
            "--port",
            "47984",
            "--codec",
            "HEVC",
            "--fps=120",
            "--bitrate-kbps",
            "20000",
            "--no-audio",
            "--no-audio",
            "--apply-update",
            "C:\\evil.exe",
            "--viewer",
            "--unknown",
            "value",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();

        let filtered = filter_safe_service_args(&input);
        let expected: Vec<OsString> = [
            "--port",
            "47984",
            "--codec",
            "hevc",
            "--fps",
            "120",
            "--bitrate-kbps",
            "20000",
            "--no-audio",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        assert_eq!(filtered, expected);
    }

    #[test]
    fn filter_safe_service_args_drops_out_of_range_values() {
        let input: Vec<OsString> = [
            "--port",
            "0",
            "--codec",
            "av1",
            "--fps",
            "999",
            "--bitrate-kbps",
            "100",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();

        assert!(filter_safe_service_args(&input).is_empty());

        // Missing value before another valid flag must not swallow the next flag.
        let missing_codec_val: Vec<OsString> = ["--codec", "--fps", "60"]
            .into_iter()
            .map(OsString::from)
            .collect();
        assert_eq!(
            filter_safe_service_args(&missing_codec_val),
            vec![OsString::from("--fps"), OsString::from("60")]
        );
    }

    #[test]
    fn system_privilege_and_event_probes_execute_safely() {
        // Must never panic or leak handles regardless of whether running as user, Admin, or SYSTEM.
        let as_system = is_running_as_system();
        let as_system_or_uncertain = is_running_as_system_or_uncertain();
        assert_eq!(as_system, as_system_or_uncertain);
        let _elevated = is_process_elevated();
        let _running = is_system_host_running();
        let _stop = poll_system_host_stop_event();
        let _shared = shared_service_config_dir();
        let _installed = is_velox_service_installed();
        let locked_val = with_friends_store_lock(|| 42u32);
        assert_eq!(locked_val, 42);
    }

    #[cfg(windows)]
    #[test]
    fn restrict_file_returns_error_for_nonexistent_path() {
        let missing = std::env::temp_dir().join(format!(
            "velox-nonexistent-acl-target-{}.der",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&missing);
        assert!(restrict_file_to_system_and_admins(&missing).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_command_line_quotes_paths_with_spaces() {
        let wide = win::build_windows_command_line(
            Path::new(r"C:\Program Files\Velox\Velox.exe"),
            &[
                OsString::from("--system-host"),
                OsString::from("--port"),
                OsString::from("47984"),
            ],
        );
        assert_eq!(wide.last(), Some(&0));
        let rendered = String::from_utf16_lossy(&wide[..wide.len() - 1]);
        assert_eq!(
            rendered,
            "\"C:\\Program Files\\Velox\\Velox.exe\" --system-host --port 47984"
        );
    }

    #[test]
    fn install_service_option_parser_applies_defaults_and_sanitizes() {
        let opts = parse_install_service_options(&[
            OsString::from("--caller-pid"),
            OsString::from("4242"),
            OsString::from("--port"),
            OsString::from("50000"),
            OsString::from("--codec"),
            OsString::from("HEVC"),
            OsString::from("--no-relaunch"),
            OsString::from("--silent"),
            OsString::from("--malicious"),
            OsString::from("calc.exe"),
        ]);
        assert_eq!(opts.caller_pid, Some(4242));
        assert_eq!(opts.port, 50_000);
        assert!(opts.no_relaunch);
        assert!(opts.silent);
        assert!(!opts.elevated_attempt);
        assert_eq!(
            opts.service_args,
            vec![
                OsString::from("--port"),
                OsString::from("50000"),
                OsString::from("--codec"),
                OsString::from("hevc"),
                OsString::from("--fps"),
                OsString::from("60"),
                OsString::from("--bitrate-kbps"),
                OsString::from("15000"),
            ]
        );

        let defaults = parse_install_service_options(&[]);
        assert_eq!(defaults.caller_pid, None);
        assert_eq!(defaults.username, None);
        assert_eq!(defaults.language, None);
        assert_eq!(defaults.port, velox_core::DEFAULT_PORT);
        assert!(!defaults.has_explicit_service_args);
        assert!(!defaults.no_relaunch);
        assert!(!defaults.silent);

        let with_user = parse_install_service_options(&[
            OsString::from("--silent"),
            OsString::from("--username"),
            OsString::from("Alice_99"),
            OsString::from("--language"),
            OsString::from("en"),
        ]);
        assert_eq!(with_user.username.as_deref(), Some("Alice_99"));
        assert_eq!(
            with_user.language,
            Some(velox_core::i18n::UiLanguage::English)
        );
        assert!(with_user.silent);

        let with_inline_user = parse_install_service_options(&[
            OsString::from("--username=Alex-PC"),
            OsString::from("--lang=it"),
        ]);
        assert_eq!(with_inline_user.username.as_deref(), Some("Alex-PC"));
        assert_eq!(
            with_inline_user.language,
            Some(velox_core::i18n::UiLanguage::Italian)
        );

        let with_short_lang = parse_install_service_options(&[
            OsString::from("--lang"),
            OsString::from("english"),
        ]);
        assert_eq!(
            with_short_lang.language,
            Some(velox_core::i18n::UiLanguage::English)
        );

        let with_inline_lang = parse_install_service_options(&[
            OsString::from("--language=en-US"),
        ]);
        assert_eq!(
            with_inline_lang.language,
            Some(velox_core::i18n::UiLanguage::English)
        );

        let with_invalid_user = parse_install_service_options(&[
            OsString::from("--username"),
            OsString::from("bad user!"),
            OsString::from("--language"),
            OsString::from("fr"),
            OsString::from("--silent"),
        ]);
        assert_eq!(with_invalid_user.username, None);
        assert_eq!(with_invalid_user.language, None);
        assert!(with_invalid_user.silent);

        let split = split_windows_command_line(
            r#""C:\Program Files\Velox\Velox.exe" --service --port 50000 --codec hevc --no-audio"#,
        );
        assert_eq!(
            filter_safe_service_args(&split[1..]),
            vec![
                OsString::from("--port"),
                OsString::from("50000"),
                OsString::from("--codec"),
                OsString::from("hevc"),
                OsString::from("--no-audio"),
            ]
        );
    }

    #[test]
    fn uninstall_service_option_parser_handles_silent_and_purge_flags() {
        let defaults = parse_uninstall_service_options(&[]);
        assert!(!defaults.silent);
        assert!(!defaults.purge_config);

        let silent_only = parse_uninstall_service_options(&[OsString::from("--silent")]);
        assert!(silent_only.silent);
        assert!(!silent_only.purge_config);

        let purge_only = parse_uninstall_service_options(&[OsString::from("--purge-config")]);
        assert!(!purge_only.silent);
        assert!(purge_only.purge_config);

        let both = parse_uninstall_service_options(&[
            OsString::from("--unknown-flag"),
            OsString::from("--purge-config"),
            OsString::from("--silent"),
        ]);
        assert!(both.silent);
        assert!(both.purge_config);
    }

    #[cfg(windows)]
    #[test]
    fn remove_user_desktop_shortcut_validated_removes_regular_file_and_rejects_traversal() {
        let base = std::env::temp_dir().join(format!(
            "velox-shortcut-safe-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let desktop = base.join("Desktop");
        let od_desktop = base.join("OneDrive").join("Desktop");
        std::fs::create_dir_all(&desktop).expect("mkdir Desktop");
        std::fs::create_dir_all(&od_desktop).expect("mkdir OneDrive/Desktop");
        let lnk1 = desktop.join("Velox.lnk");
        let lnk2 = od_desktop.join("Velox.lnk");
        let dir_lnk = desktop.join("Folder.lnk");
        std::fs::write(&lnk1, b"lnk1").expect("write lnk1");
        std::fs::write(&lnk2, b"lnk2").expect("write lnk2");
        std::fs::create_dir_all(&dir_lnk).expect("mkdir Folder.lnk");

        assert!(win::remove_user_desktop_shortcut_validated(
            &base,
            &["Desktop"],
            "Velox.lnk"
        ));
        assert!(!lnk1.exists());

        assert!(win::remove_user_desktop_shortcut_validated(
            &base,
            &["OneDrive", "Desktop"],
            "Velox.lnk"
        ));
        assert!(!lnk2.exists());

        // Rejects directories and traversal segments.
        assert!(!win::remove_user_desktop_shortcut_validated(
            &base,
            &["Desktop"],
            "Folder.lnk"
        ));
        assert!(dir_lnk.exists());
        assert!(!win::remove_user_desktop_shortcut_validated(
            &base,
            &[".."],
            "Velox.lnk"
        ));
        assert!(!win::remove_user_desktop_shortcut_validated(
            &base,
            &["Desktop"],
            r"..\Velox.lnk"
        ));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn pending_approval_request_and_decision_json_roundtrip_expiry_and_bidi_sanitization() {
        let base = std::env::temp_dir().join(format!(
            "velox-approval-ipc-test-{}-{}",
            std::process::id(),
            current_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("mkdir");

        let future_exp = current_unix_secs().saturating_add(120);
        let req = PendingApprovalRequest {
            request_id: "a1b2c3d4e5f60708".to_owned(),
            is_friend_request: true,
            from_name: "PC \"Ufficio\" \\ É".to_owned(),
            from_tag: "Alice#12345".to_owned(),
            security_code: "7F9A-3C21".to_owned(),
            location: "Rete locale (LAN)".to_owned(),
            already_known: false,
            expires_unix: future_exp,
        };
        write_pending_approval(&base, &req).expect("write pending approval");
        let loaded = read_pending_approval(&base).expect("read pending approval");
        assert_eq!(loaded, req);

        // Bidi override & control characters must be stripped cleanly without breaking JSON.
        let bidi_req = PendingApprovalRequest {
            request_id: "0123456789abcdef".to_owned(),
            is_friend_request: false,
            from_name: "Safe\u{202E}Admin\nSpoof\r\tName".to_owned(),
            from_tag: "User\u{2066}#12345\u{2069}".to_owned(),
            security_code: "ABCD\u{200F}-1234".to_owned(),
            location: "LAN\u{2028}Home".to_owned(),
            already_known: true,
            expires_unix: future_exp,
        };
        write_pending_approval(&base, &bidi_req).expect("write bidi request");
        let cleaned = read_pending_approval(&base).expect("read cleaned bidi request");
        assert_eq!(cleaned.from_name, "SafeAdminSpoofName");
        assert_eq!(cleaned.from_tag, "User#12345");
        assert_eq!(cleaned.security_code, "ABCD-1234");
        assert_eq!(cleaned.location, "LANHome");
        assert!(cleaned.already_known);
        assert!(!cleaned.is_friend_request);

        // Expired request must be automatically discarded on read.
        let expired_req = PendingApprovalRequest {
            expires_unix: current_unix_secs().saturating_sub(5),
            ..req.clone()
        };
        write_pending_approval(&base, &expired_req).expect("write expired approval");
        assert!(
            read_pending_approval(&base).is_none(),
            "expired pending approval request must be discarded"
        );

        // Decision roundtrip for all variants.
        for choice in [
            ApprovalDecisionKind::Yes,
            ApprovalDecisionKind::No,
            ApprovalDecisionKind::Cancel,
        ] {
            let dec = PendingApprovalDecision {
                request_id: "a1b2c3d4e5f60708".to_owned(),
                choice,
            };
            write_pending_decision(&base, &dec).expect("write decision");
            let loaded_dec = read_pending_decision(&base).expect("read decision");
            assert_eq!(loaded_dec, dec);
        }

        // Oversized (> 8 KiB) or invalid decision JSON must be rejected.
        let big = "x".repeat(MAX_APPROVAL_IPC_BYTES + 64);
        std::fs::write(base.join(PENDING_DECISION_FILENAME), big.as_bytes()).expect("write big");
        assert!(read_pending_decision(&base).is_none());
        std::fs::write(
            base.join(PENDING_DECISION_FILENAME),
            br#"{"request_id":"abc","choice":"hacked"}"#,
        )
        .expect("write invalid choice");
        assert!(read_pending_decision(&base).is_none());

        // Clear removes both files cleanly.
        write_pending_approval(&base, &req).expect("rewrite approval");
        clear_pending_approval_files(&base);
        assert!(!base.join(PENDING_APPROVAL_FILENAME).exists());
        assert!(!base.join(PENDING_DECISION_FILENAME).exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn startup_entry_blob_reconcile_and_run_command_are_consistent() {
        assert!(!startup_approved_blob_is_disabled(&[]));
        assert!(!startup_approved_blob_is_disabled(&[0x02, 0, 0]));
        assert!(!startup_approved_blob_is_disabled(&[0x06, 0, 0]));
        assert!(startup_approved_blob_is_disabled(&[0x03, 0xAA, 0xBB]));
        assert!(startup_approved_blob_is_disabled(&[0x07]));

        use UserStartupEntryState as S;
        assert!(!reconciled_autostart_desired(S::DisabledByUser, true));
        assert!(!reconciled_autostart_desired(S::DisabledByUser, false));
        assert!(reconciled_autostart_desired(S::Enabled, false));
        assert!(reconciled_autostart_desired(S::Enabled, true));
        assert!(reconciled_autostart_desired(S::Missing, true));
        assert!(!reconciled_autostart_desired(S::Missing, false));

        let cmd = build_user_run_command(std::path::Path::new(r"C:\Program Files\Velox\Velox.exe"));
        assert_eq!(cmd, r#""C:\Program Files\Velox\Velox.exe" --autostart"#);
        assert_eq!(AUTOSTART_ARG, "--autostart");
    }

    #[test]
    fn pending_cloud_friend_requests_and_toast_ipc_roundtrip() {
        let base = std::env::temp_dir().join(format!(
            "velox-cloud-ipc-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&base).expect("create temp dir");

        let req = velox_core::cloud_signaling::PendingCloudFriendRequest {
            request_id: "abcdef1234567890".to_owned(),
            from_velox_id: "VLX-AAAA-BBBB".to_owned(),
            from_tag: "Alice#12345".to_owned(),
            from_name: "Alice PC".to_owned(),
            from_os: "windows".to_owned(),
            from_cert_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_owned(),
            from_inbox_pubkey: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_owned(),
            security_code: "AB23-CD45".to_owned(),
            proposed_secret: "QRST-UVWX-2345-6789".to_owned(),
            from_lan_ip: Some("192.168.1.50".to_owned()),
            from_tailscale_ip: None,
            from_pub_addr: Some("203.0.113.4:47984".to_owned()),
            from_port: 47984,
            created_at: 1_700_000_000,
        };
        save_pending_cloud_friend_requests(&base, std::slice::from_ref(&req))
            .expect("save pending cloud requests");
        let loaded = load_pending_cloud_friend_requests(&base);
        assert_eq!(loaded, vec![req]);

        write_cloud_friend_toast(&base, "Alice#12345 ha accettato la tua richiesta!", false)
            .expect("write toast");
        let toast = take_cloud_friend_toast(&base).expect("take toast");
        assert_eq!(
            toast,
            ("Alice#12345 ha accettato la tua richiesta!".to_owned(), false)
        );
        // Second take must return None (consumed atomically).
        assert!(take_cloud_friend_toast(&base).is_none());

        // [B3] Sent cloud friend request record/consume anti-injection checks.
        record_sent_cloud_friend_request(&base, "req-0001-abcd", "VLX-1111-2222")
            .expect("record sent friend request");
        // Mismatched host_velox_id must NOT match AND must NOT consume the legitimate pending entry.
        assert!(!consume_sent_cloud_friend_request(
            &base,
            "req-0001-abcd",
            "VLX-9999-8888"
        ));
        // Unsolicited request_id must be rejected.
        assert!(!consume_sent_cloud_friend_request(
            &base,
            "req-forged-9999",
            "VLX-1111-2222"
        ));
        // Matching request_id + target_velox_id (case-insensitive) succeeds exactly once.
        assert!(consume_sent_cloud_friend_request(
            &base,
            "req-0001-abcd",
            "vlx-1111-2222"
        ));
        // Replay must fail (already consumed).
        assert!(!consume_sent_cloud_friend_request(
            &base,
            "req-0001-abcd",
            "VLX-1111-2222"
        ));
        // Expired sent request (>48h) must be pruned and rejected.
        let expired_sent = serialize_sent_friend_requests_json(&[SentCloudFriendRequestRecord {
            request_id: "req-expired-001".to_owned(),
            target_velox_id: "VLX-AAAA-BBBB".to_owned(),
            ts: current_unix_secs().saturating_sub(SENT_FRIEND_REQUEST_TTL_SECS + 10),
        }]);
        write_admin_only_secret_file_atomic(&base, SENT_FRIEND_REQUESTS_FILENAME, &expired_sent)
            .expect("write expired sent request");
        assert!(!consume_sent_cloud_friend_request(
            &base,
            "req-expired-001",
            "VLX-AAAA-BBBB"
        ));

        // [A4] Handled cloud friend request anti-resurrection checks.
        assert!(!is_cloud_friend_request_handled(&base, "in-req-0001"));
        record_handled_cloud_friend_request(&base, "in-req-0001")
            .expect("record handled request");
        assert!(is_cloud_friend_request_handled(&base, "in-req-0001"));
        assert!(!is_cloud_friend_request_handled(&base, "in-req-other"));
        // Expired handled entry (>24h) is no longer treated as handled.
        let expired_handled =
            serialize_handled_friend_requests_json(&[HandledCloudFriendRequestRecord {
                request_id: "in-req-old".to_owned(),
                ts: current_unix_secs().saturating_sub(HANDLED_FRIEND_REQUEST_TTL_SECS + 10),
            }]);
        write_admin_only_secret_file_atomic(
            &base,
            HANDLED_FRIEND_REQUESTS_FILENAME,
            &expired_handled,
        )
        .expect("write expired handled request");
        assert!(!is_cloud_friend_request_handled(&base, "in-req-old"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sprint2_media_clipboard_and_file_push_ipc_roundtrip_and_rejection() {
        let base = std::env::temp_dir().join(format!(
            "velox-sprint2-ipc-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&base).expect("create temp dir");

        // 1. Now Playing IPC: roundtrip, stale mtime (>10s), None removal, corrupt & oversized rejection.
        let playback = velox_core::AetherMediaPlaybackState {
            is_playing: true,
            title: "Time".to_owned(),
            artist: "Pink Floyd".to_owned(),
            position_ms: 42_000,
            duration_ms: 413_000,
        };
        write_now_playing_ipc(&base, Some(&playback)).expect("write now_playing");
        assert_eq!(read_now_playing_ipc(&base), Some(playback.clone()));

        // Stale file (>10s old mtime) must be rejected.
        {
            let stale_time = SystemTime::now()
                .checked_sub(Duration::from_secs(NOW_PLAYING_MAX_AGE_SECS + 5))
                .expect("stale system time");
            let f = std::fs::OpenOptions::new()
                .write(true)
                .open(base.join(NOW_PLAYING_FILENAME))
                .expect("open now_playing for set_modified");
            f.set_modified(stale_time).expect("set stale mtime");
        }
        assert!(read_now_playing_ipc(&base).is_none());

        // Oversized & corrupt now_playing rejected cleanly.
        let big_np = "x".repeat(MAX_NOW_PLAYING_IPC_BYTES + 64);
        std::fs::write(base.join(NOW_PLAYING_FILENAME), big_np.as_bytes()).expect("write big np");
        assert!(read_now_playing_ipc(&base).is_none());
        std::fs::write(base.join(NOW_PLAYING_FILENAME), br#"{"is_playing":"yes"}"#)
            .expect("write corrupt np");
        assert!(read_now_playing_ipc(&base).is_none());

        // None removes file cleanly.
        write_now_playing_ipc(&base, Some(&playback)).expect("rewrite now_playing");
        write_now_playing_ipc(&base, None).expect("remove now_playing");
        assert!(!base.join(NOW_PLAYING_FILENAME).exists());
        assert!(read_now_playing_ipc(&base).is_none());

        // 2. Clipboard History & Push IPC: cap 20, roundtrip, corrupt/oversized rejection, atomic consume.
        let mut items = Vec::new();
        for idx in 0..25u64 {
            items.push(IpcClipboardHistoryItem {
                text: format!("clip-{idx}\nline2 \"quoted\" \\ slash"),
                from_remote: idx % 2 == 1,
                source_device: if idx % 3 == 0 {
                    None
                } else {
                    Some(format!("Device-{idx}"))
                },
                timestamp_unix: 1_700_000_000 + idx,
            });
        }
        write_clipboard_history_ipc(&base, &items).expect("write clipboard history");
        let loaded_hist = read_clipboard_history_ipc(&base);
        assert_eq!(loaded_hist.len(), 20);
        assert_eq!(loaded_hist[0], items[0]);
        assert_eq!(loaded_hist[19], items[19]);

        std::fs::write(base.join(CLIPBOARD_HISTORY_IPC_FILENAME), b"{not-an-array")
            .expect("write corrupt hist");
        assert!(read_clipboard_history_ipc(&base).is_empty());
        clear_clipboard_history_ipc(&base);
        assert!(!base.join(CLIPBOARD_HISTORY_IPC_FILENAME).exists());

        // Clipboard push request: rejects empty/NUL, succeeds + consumes once.
        assert!(write_clipboard_push_request(&base, "   ", "PC").is_err());
        assert!(write_clipboard_push_request(&base, "abc\0def", "PC").is_err());
        write_clipboard_push_request(&base, "Hello from Dashboard", "Gaming-PC")
            .expect("write clipboard push");
        assert_eq!(
            take_clipboard_push_request(&base),
            Some(("Hello from Dashboard".to_owned(), "Gaming-PC".to_owned()))
        );
        assert!(take_clipboard_push_request(&base).is_none());

        // Oversized clipboard push rejected.
        let big_push = "a".repeat(MAX_CLIPBOARD_PUSH_IPC_BYTES + 128);
        std::fs::write(base.join(CLIPBOARD_PUSH_IPC_FILENAME), big_push.as_bytes())
            .expect("write oversized push");
        assert!(take_clipboard_push_request(&base).is_none());

        // 3. Host File Push request & status IPC: 1..=64 paths validation, roundtrip, cancel flag.
        assert!(write_host_file_push_request(
            &base,
            &HostFilePushRequest {
                target_client_name: "Pixel".to_owned(),
                paths: vec![],
            },
        )
        .is_err());
        let too_many: Vec<String> = (0..65).map(|i| format!(r"C:\tmp\f{i}.txt")).collect();
        assert!(write_host_file_push_request(
            &base,
            &HostFilePushRequest {
                target_client_name: "Pixel".to_owned(),
                paths: too_many,
            },
        )
        .is_err());
        let req_64 = HostFilePushRequest {
            target_client_name: "Pixel 9".to_owned(),
            paths: (0..64).map(|i| format!(r"C:\Users\Alice\Desktop\file_{i}.txt")).collect(),
        };
        write_host_file_push_request(&base, &req_64).expect("write 64 paths");
        assert_eq!(take_host_file_push_request(&base), Some(req_64));
        assert!(take_host_file_push_request(&base).is_none());

        // Oversized & corrupt host file push status rejected.
        let status = HostFilePushStatus {
            active: true,
            target_client_name: "Pixel 9".to_owned(),
            root_name: "report.pdf".to_owned(),
            bytes_sent: 512_000,
            total_bytes: 1_024_000,
            files_done: 1,
            total_files: 2,
            finished: false,
            error: None,
        };
        write_host_file_push_status(&base, &status).expect("write status");
        assert_eq!(read_host_file_push_status(&base), Some(status));

        let status_err = HostFilePushStatus {
            active: false,
            target_client_name: "Pixel 9".to_owned(),
            root_name: "report.pdf".to_owned(),
            bytes_sent: 512_000,
            total_bytes: 1_024_000,
            files_done: 1,
            total_files: 2,
            finished: true,
            error: Some("Trasferimento annullato".to_owned()),
        };
        write_host_file_push_status(&base, &status_err).expect("write status error");
        assert_eq!(read_host_file_push_status(&base), Some(status_err.clone()));

        let big_status = "z".repeat(MAX_HOST_FILE_PUSH_STATUS_BYTES + 64);
        std::fs::write(base.join(HOST_FILE_PUSH_STATUS_FILENAME), big_status.as_bytes())
            .expect("write big status");
        assert!(read_host_file_push_status(&base).is_none());
        clear_host_file_push_status(&base);
        assert!(!base.join(HOST_FILE_PUSH_STATUS_FILENAME).exists());

        reset_host_file_push_cancel();
        signal_host_file_push_cancel();
        assert!(poll_host_file_push_cancel());
        assert!(!poll_host_file_push_cancel());

        // 4. `clear_pending_session_ipc_files` removes all 5 transient session IPC files cleanly.
        write_now_playing_ipc(&base, Some(&playback)).expect("reseed now_playing");
        write_clipboard_history_ipc(&base, &items[..1]).expect("reseed clipboard history");
        write_clipboard_push_request(&base, "queued clip", "PC").expect("reseed clipboard push");
        write_host_file_push_request(
            &base,
            &HostFilePushRequest {
                target_client_name: "Pixel".to_owned(),
                paths: vec![r"C:\Users\Alice\Desktop\a.txt".to_owned()],
            },
        )
        .expect("reseed file push req");
        write_host_file_push_status(&base, &status_err).expect("reseed file push status");
        clear_pending_session_ipc_files(&base);
        for fname in [
            NOW_PLAYING_FILENAME,
            CLIPBOARD_HISTORY_IPC_FILENAME,
            CLIPBOARD_PUSH_IPC_FILENAME,
            HOST_FILE_PUSH_IPC_FILENAME,
            HOST_FILE_PUSH_STATUS_FILENAME,
        ] {
            assert!(
                !base.join(fname).exists(),
                "expected {fname} to be removed by clear_pending_session_ipc_files"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sprint4_notifications_and_rezume_ipc_roundtrip_caps_and_rejection() {
        let base = std::env::temp_dir().join(format!(
            "velox-sprint4-ipc-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&base).expect("create temp dir");

        // 1. Notifications inbox: roundtrip + cap 25 + corrupt/oversized rejection.
        let mut notifs = Vec::new();
        for idx in 0..30u64 {
            notifs.push(IpcBridgedNotification {
                notification_id: format!("0|com.chat.app|{idx}|null|1000"),
                app_name: format!("ChatApp {idx}"),
                package_name: "com.chat.app".to_owned(),
                title: format!("Alice #{idx}"),
                body: format!("Line 1 \"hi\"\nLine 2 \\ ok {idx}"),
                timestamp_ms: 1_700_000_000_000 + idx,
                source_device: "Pixel-9".to_owned(),
            });
        }
        write_notifications_inbox_ipc(&base, &notifs).expect("write notifications inbox");
        let loaded_notifs = read_notifications_inbox_ipc(&base);
        assert_eq!(loaded_notifs.len(), 25);
        assert_eq!(loaded_notifs[0], notifs[0]);
        assert_eq!(loaded_notifs[24], notifs[24]);

        // Oversized & corrupt notifications inbox rejected cleanly.
        let big_notifs = "x".repeat(MAX_NOTIFICATIONS_INBOX_IPC_BYTES + 128);
        std::fs::write(base.join(NOTIFICATIONS_INBOX_FILENAME), big_notifs.as_bytes())
            .expect("write oversized notifs");
        assert!(read_notifications_inbox_ipc(&base).is_empty());
        std::fs::write(base.join(NOTIFICATIONS_INBOX_FILENAME), b"{corrupt")
            .expect("write corrupt notifs");
        assert!(read_notifications_inbox_ipc(&base).is_empty());

        // 2. Notification action request: validation, roundtrip, single consume, oversized/corrupt rejection.
        assert!(write_notification_action_request(
            &base,
            &IpcNotificationAction {
                notification_id: "".to_owned(),
                dismiss: true,
                reply_text: None,
            }
        )
        .is_err());
        assert!(write_notification_action_request(
            &base,
            &IpcNotificationAction {
                notification_id: "n-1".to_owned(),
                dismiss: false,
                reply_text: Some("   ".to_owned()),
            }
        )
        .is_err());
        let reply_act = IpcNotificationAction {
            notification_id: "0|com.whatsapp|77".to_owned(),
            dismiss: false,
            reply_text: Some("Arrivo tra 5 minuti!\nA dopo".to_owned()),
        };
        write_notification_action_request(&base, &reply_act).expect("write notification action");
        assert!(poll_notification_action_event());
        assert_eq!(take_notification_action_request(&base), Some(reply_act));
        assert!(take_notification_action_request(&base).is_none());

        let dismiss_act = IpcNotificationAction {
            notification_id: "0|com.whatsapp|77".to_owned(),
            dismiss: true,
            reply_text: None,
        };
        write_notification_action_request(&base, &dismiss_act).expect("write dismiss action");
        assert_eq!(take_notification_action_request(&base), Some(dismiss_act));

        let big_act = "y".repeat(MAX_NOTIFICATION_ACTION_IPC_BYTES + 64);
        std::fs::write(base.join(NOTIFICATION_ACTION_FILENAME), big_act.as_bytes())
            .expect("write oversized notif action");
        assert!(take_notification_action_request(&base).is_none());
        std::fs::write(base.join(NOTIFICATION_ACTION_FILENAME), b"not-json")
            .expect("write corrupt notif action");
        assert!(take_notification_action_request(&base).is_none());

        // 3. ReZume inbox: roundtrip all 4 kinds + cap 10 + oversized/corrupt rejection.
        let mut rezume_items = Vec::new();
        for idx in 0..14u32 {
            let (kind, payload, pos) = match idx % 4 {
                0 => (
                    velox_core::AetherRezumeKind::Url,
                    format!("https://example.com/page/{idx}"),
                    None,
                ),
                1 => (
                    velox_core::AetherRezumeKind::MediaTimestamp,
                    format!("https://youtu.be/abc123_{idx}"),
                    Some(120 + idx),
                ),
                2 => (
                    velox_core::AetherRezumeKind::TextNote,
                    format!("Note line 1\nLine 2 #{idx}"),
                    None,
                ),
                _ => (
                    velox_core::AetherRezumeKind::FilePath,
                    format!("Documents/report_{idx}.pdf"),
                    None,
                ),
            };
            rezume_items.push(IpcRezumeItem {
                handoff_id: format!("rez-{idx}"),
                kind,
                title: format!("Item #{idx}"),
                payload,
                position_secs: pos,
                source_device: "Pixel-9".to_owned(),
            });
        }
        write_rezume_inbox_ipc(&base, &rezume_items).expect("write rezume inbox");
        let loaded_rez = read_rezume_inbox_ipc(&base);
        assert_eq!(loaded_rez.len(), 10);
        assert_eq!(loaded_rez[0], rezume_items[0]);
        assert_eq!(loaded_rez[9], rezume_items[9]);

        let big_rez = "z".repeat(MAX_REZUME_INBOX_IPC_BYTES + 64);
        std::fs::write(base.join(REZUME_INBOX_FILENAME), big_rez.as_bytes())
            .expect("write oversized rezume inbox");
        assert!(read_rezume_inbox_ipc(&base).is_empty());
        std::fs::write(base.join(REZUME_INBOX_FILENAME), b"[{\"handoff_id\":\"x\"}]")
            .expect("write corrupt rezume inbox");
        assert!(read_rezume_inbox_ipc(&base).is_empty());

        // 4. ReZume push request: rejects unsafe URL & traversal, roundtrips valid, consumes once.
        assert!(write_rezume_push_request(
            &base,
            &IpcRezumeItem {
                handoff_id: "bad-url".to_owned(),
                kind: velox_core::AetherRezumeKind::Url,
                title: "Bad".to_owned(),
                payload: "javascript:alert(1)".to_owned(),
                position_secs: None,
                source_device: "PC".to_owned(),
            }
        )
        .is_err());
        assert!(write_rezume_push_request(
            &base,
            &IpcRezumeItem {
                handoff_id: "bad-path".to_owned(),
                kind: velox_core::AetherRezumeKind::FilePath,
                title: "Bad".to_owned(),
                payload: "../secret.key".to_owned(),
                position_secs: None,
                source_device: "PC".to_owned(),
            }
        )
        .is_err());
        let push_item = IpcRezumeItem {
            handoff_id: "push-42".to_owned(),
            kind: velox_core::AetherRezumeKind::MediaTimestamp,
            title: "Demo Video".to_owned(),
            payload: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_owned(),
            position_secs: Some(95),
            source_device: "Gaming-PC".to_owned(),
        };
        write_rezume_push_request(&base, &push_item).expect("write rezume push");
        assert!(poll_rezume_push_event());
        assert_eq!(take_rezume_push_request(&base), Some(push_item.clone()));
        assert!(take_rezume_push_request(&base).is_none());

        let big_rez_push = "w".repeat(MAX_REZUME_PUSH_IPC_BYTES + 64);
        std::fs::write(base.join(REZUME_PUSH_FILENAME), big_rez_push.as_bytes())
            .expect("write oversized rezume push");
        assert!(take_rezume_push_request(&base).is_none());

        // 5. `clear_pending_session_ipc_files` removes all 4 new IPC files cleanly.
        write_notifications_inbox_ipc(&base, &notifs[..1]).expect("reseed notifs");
        write_notification_action_request(
            &base,
            &IpcNotificationAction {
                notification_id: "n-clean".to_owned(),
                dismiss: true,
                reply_text: None,
            },
        )
        .expect("reseed notif action");
        write_rezume_inbox_ipc(&base, &rezume_items[..1]).expect("reseed rezume inbox");
        write_rezume_push_request(&base, &push_item).expect("reseed rezume push");
        clear_pending_session_ipc_files(&base);
        for fname in [
            NOTIFICATIONS_INBOX_FILENAME,
            NOTIFICATION_ACTION_FILENAME,
            REZUME_INBOX_FILENAME,
            REZUME_PUSH_FILENAME,
        ] {
            assert!(
                !base.join(fname).exists(),
                "expected {fname} to be removed by clear_pending_session_ipc_files"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn drop_v2_ipc_roundtrip_validation_and_transient_cleanup_preserve_history() {
        use velox_core::drop_store::{DropEntry, DropStore, DROP_STORE_FILENAME};
        use velox_core::protocol::{
            AetherDropKind, AetherDropMessage, AETHER_CONTROL_SCHEMA_VERSION,
        };

        let base = std::env::temp_dir().join(format!(
            "velox-drop-ipc-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&base);

        let mut store = DropStore::new();
        let msg = AetherDropMessage {
            schema_version: AETHER_CONTROL_SCHEMA_VERSION,
            message_id: "drp-100".to_owned(),
            sender_device: "Pixel 9".to_owned(),
            target_device: None,
            kind: AetherDropKind::Text,
            text: "Ciao dal telefono!".to_owned(),
            file_name: None,
            file_size: None,
            sha256_hex: None,
            timestamp_unix: 1_700_000_100,
        };
        assert!(store.add_entry(DropEntry::from_message(&msg, false)));
        write_drop_inbox_ipc(&base, &store).expect("write drop inbox");
        let loaded = read_drop_inbox_ipc(&base);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.entries_newest_first()[0].message_id, "drp-100");

        write_drop_push_request(&base, &msg).expect("write drop push");
        assert!(poll_drop_push_event());
        let taken = take_drop_push_request(&base).expect("take drop push");
        assert_eq!(taken.message_id, "drp-100");
        assert!(take_drop_push_request(&base).is_none());

        // Persistent user history (`drop_history.json`) must NOT be removed by session cleanup.
        let history_path = base.join(DROP_STORE_FILENAME);
        store
            .save_to_path_atomic(&history_path)
            .expect("save drop history");
        write_drop_inbox_ipc(&base, &store).expect("reseed drop inbox");
        write_drop_push_request(&base, &msg).expect("reseed drop push");
        clear_pending_session_ipc_files(&base);
        assert!(!base.join(DROP_INBOX_FILENAME).exists());
        assert!(!base.join(DROP_PUSH_FILENAME).exists());
        assert!(history_path.exists(), "drop_history.json must remain intact");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn phone_state_and_action_ipc_roundtrip_and_cleanup() {
        use velox_core::protocol::{AetherCallState, AetherPhoneAction, AetherRingerMode};
        let base = std::env::temp_dir().join(format!(
            "velox-phone-ipc-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create temp test dir");

        let state = AetherPhoneStateIpc {
            client_id: 42,
            device_name: "Pixel 9 Pro".to_owned(),
            dnd_enabled: true,
            torch_on: false,
            ringer_mode: AetherRingerMode::Vibrate,
            media_volume_pct: 65,
            call_state: AetherCallState::Ringing,
            caller_label: Some("Mario Rossi".to_owned()),
            battery_pct: Some(78),
            charging: true,
            storage_used_gb: Some(38),
            storage_total_gb: Some(128),
            network_label: Some("Wi-Fi 5G".to_owned()),
            updated_unix: 1_700_000_500,
        };
        write_phone_state_ipc(&base, &state).expect("write phone_state.json");
        let loaded = read_phone_state_ipc(&base).expect("read phone_state.json");
        assert_eq!(loaded, state);

        let req = IpcPhoneActionRequest {
            target_client_id: Some(42),
            action: AetherPhoneAction::SetTorch { enabled: true },
            timestamp_unix: 1_700_000_505,
        };
        write_phone_action_request(&base, &req).expect("write phone_action.json");
        assert!(poll_phone_action_event());
        let taken = take_phone_action_request(&base).expect("take phone_action.json");
        assert_eq!(taken, req);
        assert!(take_phone_action_request(&base).is_none());

        // Reject StateReport as a Dashboard-to-Host action.
        let invalid_req = IpcPhoneActionRequest {
            target_client_id: None,
            action: AetherPhoneAction::StateReport {
                dnd_enabled: false,
                torch_on: false,
                ringer_mode: AetherRingerMode::Normal,
                media_volume_pct: 50,
                call_state: AetherCallState::Idle,
                caller_label: None,
                battery_pct: None,
                charging: false,
                storage_used_gb: None,
                storage_total_gb: None,
                network_label: None,
            },
            timestamp_unix: 1_700_000_510,
        };
        assert!(write_phone_action_request(&base, &invalid_req).is_err());

        // Sanitized OTP toast IPC (app name only, never raw digits).
        write_otp_toast_ipc(&base, "Banca Intesa", 1_700_000_515).expect("write otp_toast.json");
        let toast = take_otp_toast_ipc(&base).expect("take otp_toast.json");
        assert_eq!(toast.app_name, "Banca Intesa");
        assert_eq!(toast.timestamp_unix, 1_700_000_515);
        assert!(take_otp_toast_ipc(&base).is_none());

        // Session cleanup removes phone_state, phone_action, otp_toast.
        write_phone_state_ipc(&base, &state).expect("reseed phone_state");
        write_phone_action_request(&base, &req).expect("reseed phone_action");
        write_otp_toast_ipc(&base, "SMS", 1_700_000_520).expect("reseed otp_toast");
        clear_pending_session_ipc_files(&base);
        assert!(!base.join(PHONE_STATE_FILENAME).exists());
        assert!(!base.join(PHONE_ACTION_FILENAME).exists());
        assert!(!base.join(OTP_TOAST_FILENAME).exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn kick_client_request_ipc_roundtrip_validation_and_cleanup() {
        let base = std::env::temp_dir().join(format!(
            "velox-kick-target-ipc-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create temp dir");

        // 1. Round-trip with both explicit client_id and name (trimmed cleanly).
        let phone_req = IpcKickClientRequest {
            target_client_id: Some(42),
            target_client_name: Some("  Pixel 9 Pro  ".to_owned()),
        };
        write_kick_client_request(&base, &phone_req).expect("write phone kick_client_req.json");
        assert!(poll_kick_client_req_event());
        let taken = take_kick_client_request(&base).expect("take phone kick_client_req.json");
        assert_eq!(
            taken,
            IpcKickClientRequest {
                target_client_id: Some(42),
                target_client_name: Some("Pixel 9 Pro".to_owned()),
            }
        );
        // Atomic single-consumption: second take returns None.
        assert!(take_kick_client_request(&base).is_none());

        // 2. Round-trip with name only (e.g. non-mobile Work-Laptop card).
        let laptop_req = IpcKickClientRequest {
            target_client_id: None,
            target_client_name: Some("Work-Laptop".to_owned()),
        };
        write_kick_client_request(&base, &laptop_req).expect("write laptop kick_client_req.json");
        let taken_laptop = take_kick_client_request(&base).expect("take laptop kick");
        assert_eq!(taken_laptop, laptop_req);

        // 3. Rejects empty target (neither valid id nor non-empty name) and unsafe control chars.
        assert!(write_kick_client_request(
            &base,
            &IpcKickClientRequest {
                target_client_id: None,
                target_client_name: Some("   ".to_owned()),
            }
        )
        .is_err());
        assert!(write_kick_client_request(
            &base,
            &IpcKickClientRequest {
                target_client_id: Some(0),
                target_client_name: None,
            }
        )
        .is_err());
        assert!(write_kick_client_request(
            &base,
            &IpcKickClientRequest {
                target_client_id: None,
                target_client_name: Some("Bad\nName".to_owned()),
            }
        )
        .is_err());

        // 4. Session teardown removes pending kick_client_req.json.
        write_kick_client_request(&base, &laptop_req).expect("reseed kick_client_req");
        assert!(base.join(KICK_CLIENT_REQ_FILENAME).exists());
        clear_pending_session_ipc_files(&base);
        assert!(!base.join(KICK_CLIENT_REQ_FILENAME).exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn explorer_action_ipc_validates_paths_and_roundtrips() {
        let ipc_dir = std::env::temp_dir().join(format!(
            "velox-explorer-ipc-dir-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&ipc_dir);
        std::fs::create_dir_all(&ipc_dir).expect("create temp ipc dir");

        // Sample user files must reside outside `AppData` because `validate_safe_drop_paths`
        // strictly blocks `AppData` paths as sensitive credential/profile locations.
        let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        let sample_root = workspace_root
            .join("target")
            .join(format!("velox-explorer-sample-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sample_root);
        std::fs::create_dir_all(&sample_root).expect("create sample root");
        let sample_file = sample_root.join("report.pdf");
        std::fs::write(&sample_file, b"hello velox").expect("write sample file");
        let sample_dir = sample_root.join("photos");
        std::fs::create_dir_all(&sample_dir).expect("create sample dir");

        // Regular file works for both SendFile and QrShare.
        write_explorer_action_in_dir(
            &ipc_dir,
            ExplorerActionKind::QrShare,
            &sample_file.to_string_lossy(),
        )
        .expect("write qr_share explorer action");
        assert!(poll_explorer_action_event());
        let taken = take_explorer_action_in_dir(&ipc_dir).expect("take qr_share explorer action");
        assert_eq!(taken.kind, ExplorerActionKind::QrShare);
        assert!(taken.path.ends_with("report.pdf"));
        assert!(take_explorer_action_in_dir(&ipc_dir).is_none());

        // Directory is accepted for SendFile, rejected for QrShare.
        assert!(
            write_explorer_action_in_dir(
                &ipc_dir,
                ExplorerActionKind::QrShare,
                &sample_dir.to_string_lossy()
            )
            .is_err()
        );
        write_explorer_action_in_dir(
            &ipc_dir,
            ExplorerActionKind::SendFile,
            &sample_dir.to_string_lossy(),
        )
        .expect("write send_file folder action");
        let taken_dir = take_explorer_action_in_dir(&ipc_dir).expect("take folder send_file");
        assert_eq!(taken_dir.kind, ExplorerActionKind::SendFile);

        // Traversal / UNC / empty / sensitive AppData paths must be rejected fail-closed.
        let sensitive_appdata_file = ipc_dir.join("secret.txt");
        std::fs::write(&sensitive_appdata_file, b"nope").expect("write temp sensitive file");
        assert!(
            write_explorer_action_in_dir(
                &ipc_dir,
                ExplorerActionKind::SendFile,
                &sensitive_appdata_file.to_string_lossy()
            )
            .is_err()
        );
        assert!(write_explorer_action_in_dir(&ipc_dir, ExplorerActionKind::SendFile, "").is_err());
        assert!(
            write_explorer_action_in_dir(
                &ipc_dir,
                ExplorerActionKind::SendFile,
                r"..\..\etc\passwd"
            )
            .is_err()
        );
        assert!(
            write_explorer_action_in_dir(
                &ipc_dir,
                ExplorerActionKind::SendFile,
                r"\\evil-server\share\payload.exe"
            )
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&ipc_dir);
        let _ = std::fs::remove_dir_all(&sample_root);
    }

    #[test]
    fn phone_data_v2_ipc_roundtrip_thumbs_and_cleanup() {
        let base = std::env::temp_dir().join(format!(
            "velox-phone-data-ipc-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create temp dir");

        // 1. Bounded JPEG thumbnail cache accepts valid JPEG SOI and rejects non-JPEG/oversized.
        let sample_jpg = [0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0xFF, 0xD9];
        assert!(write_phone_thumb_safe(&base, "../evil", b"not-jpeg").is_err());
        let thumb_name =
            write_phone_thumb_safe(&base, "photo-1", &sample_jpg).expect("write valid thumb");
        assert!(thumb_name.starts_with("thumb_") && thumb_name.ends_with(".jpg"));
        assert!(base.join(PHONE_THUMBS_DIRNAME).join(&thumb_name).is_file());

        // 2. PhoneDataStateIpc roundtrip preserves SMS, Photos, Contacts, and status.
        let state = PhoneDataStateIpc {
            client_id: 9,
            device_name: "Pixel 9".to_owned(),
            sms_threads: vec![velox_core::protocol::AetherSmsThread {
                thread_id: "t-1".to_owned(),
                address: "+393331234567".to_owned(),
                contact_name: Some("Marco".to_owned()),
                snippet: "Ci vediamo alle 20".to_owned(),
                unread_count: 1,
                timestamp_unix: 1_700_000_500,
                messages: vec![velox_core::protocol::AetherSmsMessage {
                    id: "m-1".to_owned(),
                    address: "+393331234567".to_owned(),
                    contact_name: Some("Marco".to_owned()),
                    body: "Ci vediamo alle 20\nOK!".to_owned(),
                    incoming: true,
                    timestamp_unix: 1_700_000_500,
                }],
            }],
            sms_permission_missing: false,
            photos: vec![PhonePhotoItemIpc {
                photo_id: "photo-1".to_owned(),
                file_name: "IMG_001.jpg".to_owned(),
                album: "Camera".to_owned(),
                width: 4032,
                height: 3024,
                size_bytes: 2_400_000,
                timestamp_unix: 1_700_000_501,
                thumb_file: Some(thumb_name.clone()),
            }],
            photos_total_count: 120,
            photos_permission_missing: false,
            contacts: vec![velox_core::protocol::AetherContactEntry {
                contact_id: "c-1".to_owned(),
                display_name: "Marco Rossi".to_owned(),
                phone_number: "+39 333 123 4567".to_owned(),
            }],
            contacts_permission_missing: false,
            last_sms_result: Some((true, "Inviato".to_owned())),
            last_photo_status: Some((true, "Foto acquisita".to_owned())),
            last_saved_photo_path: Some(r"C:\Users\Test\Downloads\Velox\Photos\IMG_001.jpg".to_owned()),
            saved_photo_ids: vec!["photo-1".to_owned()],
            updated_unix: 1_700_000_502,
        };
        write_phone_data_state_ipc(&base, &state).expect("write phone_data_state.json");
        let loaded = read_phone_data_state_ipc(&base).expect("read phone_data_state.json");
        assert_eq!(loaded, state);

        // 3. PhoneDataV2 request roundtrip + poll event + single-use consume.
        let req = IpcPhoneDataRequest {
            target_client_id: Some(9),
            data: velox_core::protocol::AetherPhoneData {
                schema_version: velox_core::AETHER_CONTROL_SCHEMA_VERSION,
                request_id: "req-42".to_owned(),
                payload: velox_core::protocol::AetherPhoneDataPayload::SendSms {
                    address: "+393331234567".to_owned(),
                    body: "Arrivo subito".to_owned(),
                },
                timestamp_unix: 1_700_000_503,
            },
        };
        write_phone_data_request(&base, &req).expect("write phone_data_req.json");
        assert!(poll_phone_data_req_event());
        let taken = take_phone_data_request(&base).expect("take phone_data_req.json");
        assert_eq!(taken, req);
        assert!(take_phone_data_request(&base).is_none());

        // 4. clear_pending_session_ipc_files removes state, req, and cached thumbs cleanly.
        write_phone_data_request(&base, &req).expect("reseed req");
        clear_pending_session_ipc_files(&base);
        assert!(!base.join(PHONE_DATA_STATE_FILENAME).exists());
        assert!(!base.join(PHONE_DATA_REQ_FILENAME).exists());
        assert!(!base.join(PHONE_THUMBS_DIRNAME).join(&thumb_name).exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn portable_safe_fallback_dir_never_uses_current_dir_and_is_reparse_safe() {
        let fallback = portable_safe_fallback_dir();
        let cwd_bad = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(PORTABLE_DATA_DIRNAME);
        assert_ne!(fallback, cwd_bad);
        assert!(
            fallback
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("Velox-Portable")),
            "expected Velox-Portable safe fallback, got {}",
            fallback.display()
        );
        assert!(velox_core::file_sync::ensure_no_reparse_in_path_chain(&fallback).is_ok());
    }

    #[test]
    fn should_host_at_pre_login_enforces_accepting_autostart_and_unattended_grants() {
        let base = std::env::temp_dir().join(format!(
            "velox_pre_login_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&base).expect("create temp dir");
        let settings_path = base.join(velox_core::settings::SETTINGS_FILENAME);
        let friends_path = base.join(crate::FRIENDS_FILENAME);

        // 1. Paused (`host_accepting_connections = false`) ALWAYS denies pre-login hosting.
        let mut s = velox_core::settings::VeloxSettings {
            auto_start_windows: true,
            host_accepting_connections: false,
            ..Default::default()
        };
        s.save_atomic(&settings_path).expect("save settings");
        assert!(!should_host_at_pre_login(&base));

        // 2. `auto_start_windows = true && host_accepting_connections = true` enables pre-login hosting.
        s.host_accepting_connections = true;
        s.save_atomic(&settings_path).expect("save settings");
        assert!(should_host_at_pre_login(&base));

        // 3. `auto_start_windows = false` with no unattended inbound grant denies pre-login hosting.
        s.auto_start_windows = false;
        s.save_atomic(&settings_path).expect("save settings");
        let mut store = velox_core::friends::FriendsStore::default();
        let outbound_unattended = velox_core::friends::FriendEntry {
            velox_id: "VLX-1111-2222".to_owned(),
            user_tag: None,
            name: "Other PC".to_owned(),
            cert_sha256: "0".repeat(64),
            friend_secret: "ABCD-EFGH-IJKL-MNOP".to_owned(),
            access: velox_core::friends::FriendAccess::Unattended,
            os: "windows".to_owned(),
            port: 47984,
            lan_ip: None,
            public_endpoint: None,
            tailscale_ip: None,
            signaling_server: None,
            mac_address: None,
            inbox_pubkey: None,
        };
        store.upsert(outbound_unattended).expect("upsert outbound");
        store.save(&friends_path).expect("save friends");
        assert!(!should_host_at_pre_login(&base));

        // 4. Adding an inbound `INV-*` Unattended grant enables pre-login hosting after WoL boot.
        let inbound_unattended = velox_core::friends::FriendEntry {
            velox_id: "INV-ABCD12345".to_owned(),
            user_tag: None,
            name: "My Phone".to_owned(),
            cert_sha256: "1".repeat(64),
            friend_secret: "QRST-UVWX-2345-6789".to_owned(),
            access: velox_core::friends::FriendAccess::Unattended,
            os: "invite".to_owned(),
            port: 47984,
            lan_ip: None,
            public_endpoint: None,
            tailscale_ip: None,
            signaling_server: None,
            mac_address: None,
            inbox_pubkey: None,
        };
        store.upsert(inbound_unattended).expect("upsert inbound");
        store.save(&friends_path).expect("save friends");
        assert!(should_host_at_pre_login(&base));

        // 5. Turning `host_accepting_connections` off still blocks even with inbound unattended grant.
        s.host_accepting_connections = false;
        s.save_atomic(&settings_path).expect("save settings");
        assert!(!should_host_at_pre_login(&base));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn webcam_shm_seqlock_roundtrip_rejects_odd_seq_and_invalid_jpeg() {
        let mut aligned_words = vec![0u64; WEBCAM_SHM_TOTAL_BYTES.div_ceil(8)];
        let base_ptr = aligned_words.as_mut_ptr().cast::<u8>();

        // Empty slot returns None.
        let empty = unsafe { seqlock_read_webcam_frame(base_ptr, WEBCAM_SHM_TOTAL_BYTES, 0) };
        assert!(empty.is_none());

        // Non-JPEG header is rejected.
        let bad_jpeg = [0x89, b'P', b'N', b'G', 0x0D, 0x0A];
        assert!(unsafe {
            seqlock_write_webcam_frame(base_ptr, WEBCAM_SHM_TOTAL_BYTES, &bad_jpeg, 0, 0, 100)
        }
        .is_err());

        // Valid JPEG frame roundtrips cleanly with rotation and mirror flag.
        let mut jpeg1 = vec![0xFF, 0xD8, 0xFF, 0xE0];
        for i in 0..1027usize {
            jpeg1.push((i % 251) as u8);
        }
        jpeg1.extend_from_slice(&[0xFF, 0xD9]);

        let seq1 = unsafe {
            seqlock_write_webcam_frame(
                base_ptr,
                WEBCAM_SHM_TOTAL_BYTES,
                &jpeg1,
                90,
                WEBCAM_SHM_FLAG_MIRROR_HINT,
                123_456_789,
            )
        }
        .expect("seqlock write frame 1");
        assert_eq!(seq1, 2);

        let read1 = unsafe { seqlock_read_webcam_frame(base_ptr, WEBCAM_SHM_TOTAL_BYTES, 0) }
            .expect("read frame 1");
        assert_eq!(read1.seq, 2);
        assert_eq!(read1.rotation_deg, 90);
        assert!(read1.mirror_hint());
        assert_eq!(read1.ts_ms, 123_456_789);
        assert_eq!(read1.jpeg_bytes, jpeg1);

        // Reading again with `last_seen_seq == seq1` returns None (zero duplicate decodes).
        assert!(unsafe { seqlock_read_webcam_frame(base_ptr, WEBCAM_SHM_TOTAL_BYTES, seq1) }
            .is_none());

        // Simulating a mid-write odd `seq` causes reader to reject torn reads cleanly.
        let hdr = unsafe { &*(base_ptr as *const WebcamShmHeader) };
        hdr.seq.store(3, Ordering::Release);
        assert!(
            unsafe { seqlock_read_webcam_frame(base_ptr, WEBCAM_SHM_TOTAL_BYTES, 0) }.is_none()
        );

        // Next write recovers cleanly even from a crashed odd sequence!
        let jpeg2 = vec![0xFF, 0xD8, 0xFF, 0xD9];
        let seq2 = unsafe {
            seqlock_write_webcam_frame(base_ptr, WEBCAM_SHM_TOTAL_BYTES, &jpeg2, 270, 0, 999)
        }
        .expect("recover write after odd seq");
        assert_eq!(seq2 % 2, 0);
        assert!(seq2 > 3);
        let read2 = unsafe { seqlock_read_webcam_frame(base_ptr, WEBCAM_SHM_TOTAL_BYTES, seq1) }
            .expect("read recovered frame 2");
        assert_eq!(read2.jpeg_bytes, jpeg2);
        assert_eq!(read2.rotation_deg, 270);
        assert!(!read2.mirror_hint());
    }

    #[test]
    fn companion_v3_ipc_commands_state_and_icon_cache_roundtrip() {
        use velox_core::protocol::{AetherCallControlAction, AetherPhoneAppEntry};

        let base = std::env::temp_dir().join(format!(
            "velox_companion_v3_ipc_test_{}_{}",
            std::process::id(),
            LIVE_STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&base).expect("create temp test dir");

        // 1. Multi-command FIFO queue preserves rapid commands without clobbering.
        enqueue_companion_v3_command(
            &base,
            Some(42),
            IpcCompanionV3Command::SetGamepadMode { enabled: true },
        )
        .expect("enqueue gamepad");
        enqueue_companion_v3_command(
            &base,
            Some(42),
            IpcCompanionV3Command::CallControl {
                action: AetherCallControlAction::Answer,
            },
        )
        .expect("enqueue call control");
        enqueue_companion_v3_command(
            &base,
            None,
            IpcCompanionV3Command::LaunchPhoneApp {
                package_name: "com.whatsapp".to_owned(),
            },
        )
        .expect("enqueue launch app");
        assert!(poll_companion_v3_cmd_event());

        // Reject invalid package name in LaunchPhoneApp.
        assert!(enqueue_companion_v3_command(
            &base,
            None,
            IpcCompanionV3Command::LaunchPhoneApp {
                package_name: "../evil".to_owned(),
            },
        )
        .is_err());

        let drained = take_companion_v3_commands(&base);
        assert_eq!(drained.len(), 3);
        assert_eq!(
            drained[0].command,
            IpcCompanionV3Command::SetGamepadMode { enabled: true }
        );
        assert_eq!(
            drained[1].command,
            IpcCompanionV3Command::CallControl {
                action: AetherCallControlAction::Answer
            }
        );
        assert_eq!(
            drained[2].command,
            IpcCompanionV3Command::LaunchPhoneApp {
                package_name: "com.whatsapp".to_owned()
            }
        );
        assert!(take_companion_v3_commands(&base).is_empty());

        // 2. State IPC roundtrip.
        let state = CompanionV3StateIpc {
            vigem_available: true,
            vigem_installing: false,
            gamepad_plugged: true,
            gamepad_mode_active: true,
            last_gamepad_status: Some("Xbox 360 attivo".to_owned()),
            webcam_active: true,
            webcam_front: true,
            virtual_display_installed: true,
            virtual_display_active: false,
            phone_apps: vec![AetherPhoneAppEntry {
                package_name: "org.telegram.messenger".to_owned(),
                label: "Telegram".to_owned(),
            }],
            biometric_status: Some("verified:1700000000".to_owned()),
            drive_last_sync_unix: Some(1_700_000_123),
            drive_synced_files: 7,
            drive_status: Some("Sincronizzato (7 file)".to_owned()),
            near_lock_trigger_seq: 3,
            updated_unix: 1_700_000_200,
        };
        write_companion_v3_state_ipc(&base, &state).expect("write companion_v3_state");
        assert!(poll_companion_v3_state_event());
        let loaded = read_companion_v3_state_ipc(&base).expect("read companion_v3_state");
        assert_eq!(loaded, state);

        // 3. App icon filename sanitization & PNG validation.
        assert_eq!(
            sanitize_phone_icon_filename("com.google.android.apps.messaging"),
            Some("com.google.android.apps.messaging.png".to_owned())
        );
        assert_eq!(sanitize_phone_icon_filename("../etc/passwd"), None);
        assert_eq!(sanitize_phone_icon_filename(".hidden.pkg"), None);
        assert_eq!(sanitize_phone_icon_filename("con.evil.app"), None);
        assert_eq!(sanitize_phone_icon_filename("com..double"), None);
        assert_eq!(sanitize_phone_icon_filename("com/slash"), None);

        // Build minimal valid 36x36 PNG header + IEND (>= 33 bytes).
        let mut valid_png = Vec::new();
        valid_png.extend_from_slice(&PNG_SIGNATURE_BYTES);
        valid_png.extend_from_slice(&13u32.to_be_bytes());
        valid_png.extend_from_slice(b"IHDR");
        valid_png.extend_from_slice(&36u32.to_be_bytes()); // width = 36
        valid_png.extend_from_slice(&36u32.to_be_bytes()); // height = 36
        valid_png.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        valid_png.extend_from_slice(&[0, 0, 0, 0]); // CRC placeholder
        valid_png.extend_from_slice(&0u32.to_be_bytes());
        valid_png.extend_from_slice(b"IEND");
        valid_png.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);

        assert_eq!(validate_phone_icon_png(&valid_png), Ok((36, 36)));
        let saved_path =
            save_phone_app_icon_png(&base, "com.whatsapp", &valid_png).expect("save valid png");
        assert!(saved_path.is_file());
        assert!(has_cached_phone_icon(&base, "com.whatsapp"));

        // Reject oversized PNG decompression bomb dimensions (`4096x4096`).
        let mut bomb_png = valid_png.clone();
        bomb_png[16..20].copy_from_slice(&4096u32.to_be_bytes());
        assert!(validate_phone_icon_png(&bomb_png).is_err());

        // Clear session IPC removes state file and drains `companion_v3_cmd.json` IN-PLACE
        // (`{"commands":[]}`) without unlinking the pre-created file, while preserving cached icons.
        ensure_companion_v3_cmd_file_initialized(&base).expect("init companion_v3_cmd in-place");
        enqueue_companion_v3_command(&base, None, IpcCompanionV3Command::RequestPhoneApps)
            .expect("enqueue before clear");
        clear_pending_session_ipc_files(&base);
        assert!(
            base.join(COMPANION_V3_CMD_FILENAME).is_file(),
            "companion_v3_cmd.json must remain pre-created in-place across session clear"
        );
        assert_eq!(
            std::fs::read_to_string(base.join(COMPANION_V3_CMD_FILENAME)).unwrap(),
            EMPTY_COMPANION_V3_CMD_JSON
        );
        assert!(take_companion_v3_commands(&base).is_empty());
        assert!(!base.join(COMPANION_V3_STATE_FILENAME).exists());
        assert!(has_cached_phone_icon(&base, "com.whatsapp"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
