//! Host-side Ag-Sync file transfer, safe active-user directory browsing, and `Ctrl+C` file
//! auto-push (`STREAM_TAG_FILE_TRANSFER = 0x05`).

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use velox_core::file_sync::{
    ensure_no_reparse_or_symlink, generate_transfer_id, handle_incoming_file_sync_stream,
    scan_paths_for_transfer, send_push_stream_with_scope, validate_host_browse_path_lexical,
    validate_single_name, FileSyncError, FsSecurityScope, IncomingFileSyncConfig,
    ReceivedPushResult,
};
use velox_core::protocol::{ClipboardPayload, MAX_CLIPBOARD_FILES};
use velox_core::transport::{FileSyncStreamHandler, QuicHostServer};

use crate::clipboard::HostClipboardHandle;

/// Maximum total payload size (after Smart Exclude) for automatic `Ctrl+C` file push Host -> Client.
pub const AUTO_PUSH_MAX_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB
/// Maximum file count (after Smart Exclude) for automatic `Ctrl+C` file push Host -> Client.
pub const AUTO_PUSH_MAX_FILES: usize = 2_000;

const RECEIVED_FOLDER_NAME: &str = "Velox Received";
const AUTO_PUSH_COOLDOWN: Duration = Duration::from_secs(2);

/// Standard user directories exposed first in remote directory browsing (in priority order).
const PRIORITY_USER_FOLDERS: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Videos",
    "Music",
    "OneDrive",
];

/// Top-level directory names on the Windows system drive (`C:\`) that must NEVER be exposed
/// via remote directory browsing (protects Windows OS, `ProgramData\Velox`, other user profiles,
/// driver caches, and boot/recovery volumes).
const FORBIDDEN_SYSTEM_DRIVE_TOP_DIRS: &[&str] = &[
    "windows",
    "programdata",
    "program files",
    "program files (x86)",
    "users",
    "perflogs",
    "recovery",
    "$recycle.bin",
    "system volume information",
    "msocache",
    "intel",
    "amd",
    "nvidia",
    "boot",
    "efi",
    "documents and settings",
    "config.msi",
];

/// Dot-prefixed credential/secret directories and files that must NEVER be browsed or pulled
/// remotely even when nested under an allowed root (e.g. `D:\`, `OneDrive\`, or user folders).
/// Deliberately preserves developer project metadata such as `.git`, `.agent`, `.env`,
/// `.gitignore`, and `.vscode`.
const FORBIDDEN_CREDENTIAL_DOT_ENTRIES: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".azure",
    ".docker",
    ".npmrc",
    ".netrc",
    ".pypirc",
    ".git-credentials",
    ".pki",
    ".password-store",
    ".mozilla",
    ".thunderbird",
    ".config",
    ".local",
];

/// Returns `true` iff a top-level directory name on the Windows system drive (`C:\`) is safe
/// to consider for remote browsing (rejects OS/system/hidden/dot/dollar directories).
fn is_allowed_system_drive_top_dir_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') || name.starts_with('$') {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    !FORBIDDEN_SYSTEM_DRIVE_TOP_DIRS.contains(&lower.as_str())
}

/// Sensitive/system directory names inside a Windows user profile that must NEVER be exposed
/// via remote browsing or pull (prevents exposing `%APPDATA%\Velox`, credentials, and OS junctions).
const FORBIDDEN_PROFILE_CHILDREN: &[&str] = &[
    "appdata",
    "application data",
    "local settings",
    "cookies",
    "nethood",
    "printhood",
    "recent",
    "sendto",
    "start menu",
    "templates",
    "my documents",
    "intelgraphicsprofiles",
];

/// `Send` adapter around [`crate::service::ActiveUserImpersonationGuard`] exclusively for
/// [`FsSecurityScope::enter`], which constructs and drops the guard synchronously on the same
/// `tokio::task::spawn_blocking` OS thread (never moved across `.await`).
struct ScopedRevertToSelf(#[allow(dead_code)] crate::service::ActiveUserImpersonationGuard);

// SAFETY: Constructed and dropped on the same `spawn_blocking` OS thread via `FsSecurityScope::enter`.
unsafe impl Send for ScopedRevertToSelf {}

/// Filesystem security scope impersonating the active interactive console user whenever the
/// host runs as `NT AUTHORITY\SYSTEM` (`VeloxService`), eliminating SYSTEM LPE on file sync I/O.
struct ActiveUserFsScope;

impl FsSecurityScope for ActiveUserFsScope {
    fn enter(&self) -> Result<Box<dyn Send>, FileSyncError> {
        let guard = crate::service::impersonate_active_console_user().map_err(|err| {
            FileSyncError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("active console user impersonation failed: {err}"),
            ))
        })?;
        Ok(Box::new(ScopedRevertToSelf(guard)))
    }
}

/// Resolves the Host destination folder for incoming Ag-Sync file pushes.
///
/// Uses [`crate::service::resolve_active_user_profile_dir`] so `VeloxService` (`NT AUTHORITY\SYSTEM`)
/// delivers files to the real logged-in user's `Desktop\Velox Received` (or `Downloads\Velox Received`),
/// never `C:\Windows\System32\config\systemprofile` and never `C:\Windows\Temp` (fail-closed `None`
/// when running as `SYSTEM` with no active console user).
pub fn host_receive_dir() -> Option<PathBuf> {
    let running_as_system = crate::service::is_running_as_system();
    let profile = crate::service::resolve_active_user_profile_dir();
    if running_as_system && profile.is_none() {
        return None;
    }
    let _guard = crate::service::impersonate_active_console_user().ok()?;
    resolve_receive_dir_from_profile(profile, running_as_system)
}

pub(crate) fn resolve_receive_dir_from_profile(
    profile: Option<PathBuf>,
    running_as_system: bool,
) -> Option<PathBuf> {
    if let Some(profile_dir) = profile {
        if is_forbidden_system_or_velox_dir(&profile_dir) {
            return None;
        }
        ensure_no_reparse_or_symlink(&profile_dir).ok()?;
        let canon_profile = fs::canonicalize(&profile_dir).ok()?;

        let desktop = profile_dir.join("Desktop");
        let onedrive = profile_dir.join("OneDrive");
        let onedrive_desktop = onedrive.join("Desktop");
        let downloads = profile_dir.join("Downloads");

        let parent = if desktop.exists() {
            ensure_no_reparse_or_symlink(&desktop).ok()?;
            if desktop.is_dir() {
                // OneDrive Known Folder Move often leaves an empty remnant `%USERPROFILE%\Desktop`
                // while the active user desktop lives at `%USERPROFILE%\OneDrive\Desktop`.
                let desktop_is_empty = fs::read_dir(&desktop)
                    .map(|mut it| it.next().is_none())
                    .unwrap_or(false);
                if desktop_is_empty
                    && onedrive_desktop.exists()
                    && ensure_no_reparse_or_symlink(&onedrive).is_ok()
                    && ensure_no_reparse_or_symlink(&onedrive_desktop).is_ok()
                    && onedrive_desktop.is_dir()
                    && fs::canonicalize(&onedrive_desktop)
                        .is_ok_and(|canon_od| canon_od.starts_with(&canon_profile))
                {
                    onedrive_desktop
                } else {
                    desktop
                }
            } else {
                profile_dir
            }
        } else if onedrive_desktop.exists() {
            ensure_no_reparse_or_symlink(&onedrive).ok()?;
            ensure_no_reparse_or_symlink(&onedrive_desktop).ok()?;
            if onedrive_desktop.is_dir() {
                onedrive_desktop
            } else {
                profile_dir
            }
        } else if downloads.exists() {
            ensure_no_reparse_or_symlink(&downloads).ok()?;
            if downloads.is_dir() {
                downloads
            } else {
                profile_dir
            }
        } else if profile_dir.is_dir() {
            profile_dir
        } else {
            return None;
        };

        let canon_parent = fs::canonicalize(&parent).ok()?;
        if !canon_parent.starts_with(&canon_profile) {
            return None;
        }

        let candidate = parent.join(RECEIVED_FOLDER_NAME);
        ensure_no_reparse_or_symlink(&candidate).ok()?;
        if candidate.exists() {
            let canon_cand = fs::canonicalize(&candidate).ok()?;
            if !canon_cand.starts_with(&canon_profile) {
                return None;
            }
        }
        return Some(candidate);
    }

    // Fail closed when running as `NT AUTHORITY\SYSTEM` (e.g. Lock Screen / no logged-in console user):
    // NEVER fall back to `C:\Windows\Temp`!
    if running_as_system {
        return None;
    }

    let fallback = std::env::temp_dir().join(RECEIVED_FOLDER_NAME);
    ensure_no_reparse_or_symlink(&fallback).ok()?;
    Some(fallback)
}

/// Returns `true` if `path` targets or lies inside a sensitive Velox secret/config directory
/// (`C:\ProgramData\Velox`, `%APPDATA%\Velox`, `%LOCALAPPDATA%\Velox`, `AppData`, `systemprofile`,
/// or hidden dot-prefixed directories like `.ssh`).
pub fn is_forbidden_browse_path(path: &Path) -> bool {
    if is_forbidden_system_or_velox_dir(path) {
        return true;
    }
    for comp in path.components() {
        if let Component::Normal(os_seg) = comp {
            let seg = os_seg.to_string_lossy().to_ascii_lowercase();
            if seg == "appdata"
                || seg == "application data"
                || seg == "local settings"
                || seg.starts_with('.')
            {
                return true;
            }
        }
    }
    false
}

/// Returns `true` if `path` targets a sensitive system/Velox/credential location during nested
/// remote directory browsing or file pull (`ListDir` / `PullStart`).
///
/// Always blocks:
/// - `ProgramData`, `Windows`, `Windows\System32`, `systemprofile`, `AppData\*\Velox`
/// - `AppData`, `Application Data`, `Local Settings`
/// - Sensitive credential dot-entries (`.ssh`, `.aws`, `.gnupg`, `.kube`, `.azure`, `.docker`,
///   `.npmrc`, `.netrc`, `.pypirc`, `.git-credentials`, `.pki`, `.password-store`, `.mozilla`,
///   `.thunderbird`, `.config`, `.local`)
///
/// Preserves developer project files/folders such as `.git`, `.agent`, `.env`, `.gitignore`,
/// and `.vscode`.
pub fn is_forbidden_nested_browse_or_pull_path(path: &Path) -> bool {
    if is_forbidden_system_or_velox_dir(path) {
        return true;
    }
    for comp in path.components() {
        if let Component::Normal(os_seg) = comp {
            let seg = os_seg.to_string_lossy().to_ascii_lowercase();
            if seg == "appdata"
                || seg == "application data"
                || seg == "local settings"
                || FORBIDDEN_CREDENTIAL_DOT_ENTRIES.contains(&seg.as_str())
            {
                return true;
            }
        }
    }
    false
}

/// Checks OS-level sensitive paths (`ProgramData`, `Windows\System32`, `systemprofile`, and
/// `AppData\{Roaming,Local}\Velox`) independently of user profile ancestor names.
fn is_forbidden_system_or_velox_dir(path: &Path) -> bool {
    let segs: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(os_seg) => Some(os_seg.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();

    for (idx, seg) in segs.iter().enumerate() {
        if seg == "programdata" || seg == "systemprofile" {
            return true;
        }
        if (idx == 0 && seg == "windows")
            || (seg == "windows" && segs.get(idx + 1).is_some_and(|n| n == "system32"))
        {
            return true;
        }
        if seg == "appdata"
            && (segs.get(idx + 1).is_some_and(|n| n == "velox")
                || segs.get(idx + 2).is_some_and(|n| n == "velox"))
        {
            return true;
        }
    }
    false
}

/// Returns the list of safe browsable root folders for the currently active desktop user.
///
/// Strictly excludes `C:\ProgramData\Velox`, `%APPDATA%\Velox`, `%LOCALAPPDATA%\Velox`,
/// `AppData`, hidden/dot folders (`.ssh`, `.aws`, etc.), and system profile directories so
/// `host_key.der`, `access.key`, and `friends.json` can never be listed or pulled remotely.
pub fn host_browse_roots() -> Vec<PathBuf> {
    let running_as_system = crate::service::is_running_as_system();
    let profile = crate::service::resolve_active_user_profile_dir();
    if running_as_system && profile.is_none() {
        return Vec::new();
    }
    let Ok(_guard) = crate::service::impersonate_active_console_user() else {
        return Vec::new();
    };
    build_browse_roots_for_profile(profile)
}

pub(crate) fn build_browse_roots_for_profile(profile: Option<PathBuf>) -> Vec<PathBuf> {
    let Some(profile_dir) = profile else {
        return Vec::new();
    };
    if !profile_dir.is_dir() || is_forbidden_system_or_velox_dir(&profile_dir) {
        return Vec::new();
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen_lower: HashSet<String> = HashSet::new();

    let mut push_safe_dir = |candidate: PathBuf| {
        if is_forbidden_system_or_velox_dir(&candidate) {
            return;
        }
        if let Some(child_name) = candidate.file_name() {
            if is_forbidden_browse_path(Path::new(child_name)) {
                return;
            }
        }
        if ensure_no_reparse_or_symlink(&candidate).is_err() {
            return;
        }
        let Ok(meta) = fs::symlink_metadata(&candidate) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return;
        }
        let key = candidate.to_string_lossy().to_ascii_lowercase();
        if seen_lower.insert(key) {
            roots.push(candidate);
        }
    };

    // 1. Desktop first, immediately followed by OneDrive\Desktop and OneDrive\Documents
    //    (for Windows Known Folder Backup profiles where Desktop/Documents live under OneDrive).
    push_safe_dir(profile_dir.join("Desktop"));

    let onedrive_dir = profile_dir.join("OneDrive");
    if !is_forbidden_system_or_velox_dir(&onedrive_dir)
        && ensure_no_reparse_or_symlink(&onedrive_dir).is_ok()
        && fs::symlink_metadata(&onedrive_dir)
            .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    {
        push_safe_dir(onedrive_dir.join("Desktop"));
        push_safe_dir(onedrive_dir.join("Documents"));
    }

    for name in PRIORITY_USER_FOLDERS {
        push_safe_dir(profile_dir.join(name));
    }

    // Also expose safe non-hidden, non-AppData user top-level folders (e.g. `Projects`, `source`, `dev`).
    if let Ok(read_dir) = fs::read_dir(&profile_dir) {
        let mut extra_dirs: Vec<PathBuf> = Vec::new();
        for entry_res in read_dir {
            let Ok(entry) = entry_res else {
                continue;
            };
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let raw_name = entry.file_name();
            let Some(name_str) = raw_name.to_str() else {
                continue;
            };
            let lower = name_str.to_ascii_lowercase();
            if name_str.starts_with('.')
                || FORBIDDEN_PROFILE_CHILDREN.contains(&lower.as_str())
                || is_hidden_or_system_dir(&entry.path())
            {
                continue;
            }
            extra_dirs.push(entry.path());
        }
        extra_dirs.sort_by(|a, b| {
            a.to_string_lossy()
                .to_ascii_lowercase()
                .cmp(&b.to_string_lossy().to_ascii_lowercase())
        });
        for dir in extra_dirs {
            push_safe_dir(dir);
        }
    }

    #[cfg(windows)]
    append_windows_fixed_drives_and_system_drive_dirs(&mut roots, &mut seen_lower);

    roots
}

/// Scans `root_dir` (e.g. `C:\`) for accessible, non-hidden, non-system top-level folders
/// suitable for remote browsing (e.g. `C:\Projects`, `C:\Dev`, `C:\Work`).
fn collect_safe_system_drive_top_dirs(
    root_dir: &Path,
    enforce_full_path_forbidden: bool,
) -> Vec<PathBuf> {
    let Ok(read_dir) = fs::read_dir(root_dir) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry_res in read_dir {
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let raw_name = entry.file_name();
        let Some(name_str) = raw_name.to_str() else {
            continue;
        };
        if !is_allowed_system_drive_top_dir_name(name_str) {
            continue;
        }
        let dir = entry.path();
        if is_hidden_or_system_dir(&dir) || is_forbidden_system_or_velox_dir(&dir) {
            continue;
        }
        if enforce_full_path_forbidden && is_forbidden_browse_path(&dir) {
            continue;
        }
        if is_forbidden_browse_path(Path::new(name_str)) {
            continue;
        }
        if ensure_no_reparse_or_symlink(&dir).is_err() {
            continue;
        }
        // Only expose directories actually accessible under the active user token.
        if fs::read_dir(&dir).is_err() {
            continue;
        }
        dirs.push(dir);
    }
    dirs.sort_by(|a, b| {
        a.to_string_lossy()
            .to_ascii_lowercase()
            .cmp(&b.to_string_lossy().to_ascii_lowercase())
    });
    dirs
}

/// Returns `true` iff a `QueryDosDeviceW` target string belongs to a genuine local fixed disk
/// volume (`\Device\HarddiskVolume...` or `\Device\Volume...`) and NOT a `subst` / `DefineDosDevice`
/// directory alias (`\??\C:\ProgramData`) or network redirector.
#[cfg(any(windows, test))]
fn is_real_fixed_volume_dos_target(target: &str) -> bool {
    if target.is_empty() || target.starts_with(r"\??\") {
        return false;
    }
    let lower = target.to_ascii_lowercase();
    lower.starts_with(r"\device\harddiskvolume") || lower.starts_with(r"\device\volume")
}

/// Returns `true` iff `canon` is strictly the pure root of drive `expected_letter` (e.g.
/// `\\?\D:\` or `D:\`) with zero extra subdirectories, preventing `subst` or mounted-folder
/// aliases from silently pointing at subdirectories like `C:\ProgramData`.
#[cfg(any(windows, test))]
fn is_canonical_pure_drive_root(canon: &Path, expected_letter: u8) -> bool {
    let mut comps = canon.components();
    let Some(Component::Prefix(prefix)) = comps.next() else {
        return false;
    };
    let matches_letter = match prefix.kind() {
        std::path::Prefix::Disk(d) | std::path::Prefix::VerbatimDisk(d) => {
            d.eq_ignore_ascii_case(&expected_letter)
        }
        _ => false,
    };
    matches_letter && matches!(comps.next(), Some(Component::RootDir)) && comps.next().is_none()
}

#[cfg(windows)]
fn query_dos_device_primary_target(letter: u8) -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::QueryDosDeviceW;

    // `QueryDosDeviceW` expects `"D:"` (NO trailing backslash).
    let dev_name: [u16; 3] = [u16::from(letter), u16::from(b':'), 0];
    let mut buf = [0u16; 512];
    // SAFETY: `dev_name` is a valid NUL-terminated UTF-16 DOS device name; `buf` is writable.
    let len = unsafe { QueryDosDeviceW(PCWSTR::from_raw(dev_name.as_ptr()), Some(&mut buf)) } as usize;
    if len == 0 {
        return None;
    }
    let slice = &buf[..len.min(buf.len())];
    let first_end = slice.iter().position(|&u| u == 0).unwrap_or(slice.len());
    if first_end == 0 {
        return None;
    }
    Some(OsString::from_wide(&slice[..first_end]).to_string_lossy().into_owned())
}

#[cfg(windows)]
fn append_windows_fixed_drives_and_system_drive_dirs(
    roots: &mut Vec<PathBuf>,
    seen_lower: &mut HashSet<String>,
) {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;

    const DRIVE_FIXED: u32 = 3;
    let sys_drive = crate::service::system_drive_letter();

    // 1. Secondary local fixed drives (`D:\`..`Z:\`, excluding the OS system drive if non-C:).
    //    Strictly checks `GetDriveTypeW == DRIVE_FIXED`, verifies via `QueryDosDeviceW` that the
    //    drive maps to a real `\Device\HarddiskVolume` / `\Device\Volume` (blocking `subst` /
    //    `DefineDosDevice` aliases like `\??\C:\ProgramData`), confirms `canonicalize` resolves
    //    exclusively to the same drive root with zero extra segments, and verifies readability.
    for letter in b'D'..=b'Z' {
        if letter.eq_ignore_ascii_case(&sys_drive) {
            continue;
        }
        let root_wide: [u16; 4] = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
        // SAFETY: `root_wide` is a valid NUL-terminated UTF-16 drive root path like `D:\`.
        let drive_type = unsafe { GetDriveTypeW(PCWSTR::from_raw(root_wide.as_ptr())) };
        if drive_type != DRIVE_FIXED {
            continue;
        }
        let Some(dos_target) = query_dos_device_primary_target(letter) else {
            continue;
        };
        if !is_real_fixed_volume_dos_target(&dos_target) {
            continue;
        }
        let drive_root = PathBuf::from(format!("{}:\\", letter as char));
        if is_forbidden_browse_path(&drive_root)
            || ensure_no_reparse_or_symlink(&drive_root).is_err()
        {
            continue;
        }
        let Ok(canon) = fs::canonicalize(&drive_root) else {
            continue;
        };
        if !is_canonical_pure_drive_root(&canon, letter) || is_forbidden_browse_path(&canon) {
            continue;
        }
        // NTFS volume roots naturally carry `FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM`, so
        // do NOT run `is_hidden_or_system_dir` here; instead verify the volume is readable.
        if fs::read_dir(&drive_root).is_err() {
            continue;
        }
        let key = drive_root.to_string_lossy().to_ascii_lowercase();
        if seen_lower.insert(key) {
            roots.push(drive_root);
        }
    }

    // 2. Non-system top-level directories on the system drive (`C:\`), e.g. `C:\Projects`, `C:\Dev`,
    //    WITHOUT ever exposing `C:\` itself, `C:\Windows`, `C:\ProgramData`, or `C:\Users`.
    let sys_root = PathBuf::from(format!("{}:\\", sys_drive as char));
    for dir in collect_safe_system_drive_top_dirs(&sys_root, true) {
        let key = dir.to_string_lossy().to_ascii_lowercase();
        if seen_lower.insert(key) {
            roots.push(dir);
        }
    }
}

fn is_hidden_or_system_dir(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
        fs::symlink_metadata(path)
            .map(|m| (m.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0)
            .unwrap_or(true)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Builds the unified `STREAM_TAG_FILE_TRANSFER` (`0x05`) QUIC stream handler for the Windows Host.
///
/// Dynamically resolves the active console user's receive directory and safe browse roots per
/// incoming stream under active-user impersonation (`ActiveUserFsScope`), failing closed whenever
/// `VeloxService` (`SYSTEM`) has no active logged-in interactive desktop user.
pub fn build_host_file_sync_handler(
    clipboard_handle: Option<HostClipboardHandle>,
    shutdown: Arc<AtomicBool>,
) -> FileSyncStreamHandler {
    let fs_scope: Arc<dyn FsSecurityScope> = Arc::new(ActiveUserFsScope);
    Arc::new(move |send, recv| {
        let clip_handle = clipboard_handle.clone();
        let cancel_token = Arc::clone(&shutdown);
        let scope = Arc::clone(&fs_scope);
        Box::pin(async move {
            let scope_for_resolve = Arc::clone(&scope);
            let (receive_dir, browse_roots, allow_push, allow_browse_and_pull) =
                tokio::task::spawn_blocking(move || {
                    let running_as_system = crate::service::is_running_as_system();
                    // Resolve profile via WTS before impersonating (WTSQueryUserToken requires SE_TCB_NAME),
                    // then validate filesystem paths strictly under active-user impersonation.
                    let profile = crate::service::resolve_active_user_profile_dir();
                    if running_as_system && profile.is_none() {
                        return (None, Vec::new(), false, false);
                    }
                    let Ok(_guard) = scope_for_resolve.enter() else {
                        return (None, Vec::new(), false, false);
                    };
                    let recv_dir = resolve_receive_dir_from_profile(profile.clone(), running_as_system);
                    let roots = build_browse_roots_for_profile(profile);
                    if running_as_system && recv_dir.is_none() {
                        return (None, Vec::new(), false, false);
                    }
                    let can_push = recv_dir.is_some();
                    let can_browse = !roots.is_empty();
                    (recv_dir, roots, can_push, can_browse)
                })
                .await
                .unwrap_or_else(|_| (None, Vec::new(), false, false));

            let on_push_received = Some(Arc::new(move |res: ReceivedPushResult| {
                tracing::info!(
                    transfer_id = res.transfer_id,
                    root_name = %res.root_name,
                    is_project = res.is_project,
                    files_count = res.files_count,
                    total_bytes = res.total_bytes,
                    excluded_dirs = res.excluded_dirs_count,
                    place_in_clipboard = res.place_in_clipboard,
                    backup_dir = %res.backup_dir.as_deref().unwrap_or("none"),
                    "Ag-Sync file transfer received and committed on Windows Host"
                );
                if res.place_in_clipboard && !res.saved_paths.is_empty() {
                    if let Some(ref clip) = clip_handle {
                        let paths: Vec<PathBuf> =
                            res.saved_paths.iter().map(PathBuf::from).collect();
                        clip.write_files(paths);
                    }
                }
            })
                as Arc<dyn Fn(ReceivedPushResult) + Send + Sync>);

            let cfg = IncomingFileSyncConfig {
                receive_dir,
                allow_push,
                allow_browse_and_pull,
                allowed_browse_roots: Some(browse_roots),
                path_filter: Some(Arc::new(|p: &Path| {
                    !is_forbidden_nested_browse_or_pull_path(p)
                })),
                cancel: Some(cancel_token),
                on_progress: None,
                on_push_received,
                fs_scope: Some(scope),
            };

            if let Err(err) = handle_incoming_file_sync_stream(send, recv, cfg).await {
                tracing::warn!(error = %err, "host incoming Ag-Sync stream ended with error");
            }
        })
    })
}

/// Anti-double-send and concurrency guard for automatic Host `Ctrl+C` file pushes.
#[derive(Debug, Default)]
pub struct ClipboardFilePushGuard {
    in_flight: AtomicBool,
    last_pushed: Mutex<Option<(u64, Instant)>>,
}

struct InFlightReset<'a>(&'a AtomicBool);

impl Drop for InFlightReset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl ClipboardFilePushGuard {
    pub const fn new() -> Self {
        Self {
            in_flight: AtomicBool::new(false),
            last_pushed: Mutex::new(None),
        }
    }

    fn try_begin(&self, files_hash: u64) -> Option<InFlightReset<'_>> {
        if let Ok(guard) = self.last_pushed.lock() {
            if let Some((prev_hash, prev_at)) = *guard {
                if prev_hash == files_hash && prev_at.elapsed() < AUTO_PUSH_COOLDOWN {
                    return None;
                }
            }
        }
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        Some(InFlightReset(&self.in_flight))
    }

    fn record_sent(&self, files_hash: u64) {
        if let Ok(mut guard) = self.last_pushed.lock() {
            *guard = Some((files_hash, Instant::now()));
        }
    }
}

/// Builds a validated `ClipboardPayload::Files` metadata notification from copied paths.
fn build_files_clipboard_payload(
    transfer_id: u64,
    paths: &[PathBuf],
    total_bytes: u64,
) -> Option<ClipboardPayload> {
    let mut names = Vec::with_capacity(paths.len().min(MAX_CLIPBOARD_FILES));
    for path in paths.iter().take(MAX_CLIPBOARD_FILES) {
        let raw = path.file_name().and_then(|n| n.to_str())?;
        let valid = validate_single_name(raw).ok()?;
        names.push(valid);
    }
    if names.is_empty() {
        return None;
    }
    let mut payload = ClipboardPayload::Files {
        hash: 0,
        transfer_id,
        names,
        total_bytes,
    };
    payload.validate().ok()?;
    let h = payload.content_hash();
    if let ClipboardPayload::Files { ref mut hash, .. } = payload {
        *hash = h;
    }
    Some(payload)
}

/// Purely lexical pre-I/O validator for Host `Ctrl+C` (`CF_HDROP`) file push selections.
/// Blocks UNC (`\\attacker\share`), NT devices (`\\.\pipe\...`), verbatim paths (`\\?\...`),
/// NTFS ADS (`:`), traversal (`..`), non-UTF-8 paths, and protected Velox/system directories
/// BEFORE any filesystem syscall runs.
fn validate_clipboard_push_paths_lexical(paths: &[PathBuf]) -> Result<(), String> {
    for p in paths {
        let Some(p_str) = p.to_str() else {
            return Err("non-UTF-8 path disallowed in clipboard file push".to_owned());
        };
        validate_host_browse_path_lexical(p_str).map_err(|err| err.to_string())?;
        if is_forbidden_system_or_velox_dir(p) {
            return Err(format!(
                "protected Velox/system path disallowed: {}",
                p.display()
            ));
        }
    }
    Ok(())
}

/// Automatically pushes files/folders copied via `Ctrl+C` (`CF_HDROP`) on the Windows Host
/// to the connected full-control client over QUIC stream `0x05` (`place_in_clipboard = true`),
/// enforcing Smart Exclude, size/count guardrails (`<= 256 MiB`, `<= 2_000` files), and throttling.
pub async fn push_clipboard_files_to_client(
    server: Arc<QuicHostServer>,
    paths: Vec<PathBuf>,
    files_hash: u64,
    guard: Arc<ClipboardFilePushGuard>,
    shutdown: Arc<AtomicBool>,
) {
    if paths.is_empty() || shutdown.load(Ordering::Relaxed) {
        return;
    }
    if let Err(reason) = validate_clipboard_push_paths_lexical(&paths) {
        tracing::warn!(
            reason = %reason,
            "blocking Host Ctrl+C file auto-push: invalid or protected path"
        );
        return;
    }
    let Some(_in_flight) = guard.try_begin(files_hash) else {
        tracing::debug!("skipping duplicate or concurrent Host Ctrl+C file auto-push");
        return;
    };

    // Open stream BEFORE scanning large directories? No: check client presence first, scan off-runtime,
    // then open the 0x05 stream (which also enforces ViewOnly gating).
    if !server.has_client().await {
        return;
    }

    let fs_scope: Arc<dyn FsSecurityScope> = Arc::new(ActiveUserFsScope);
    let scan_scope = Arc::clone(&fs_scope);
    let paths_for_scan = paths.clone();
    let scan_res = tokio::task::spawn_blocking(move || {
        let _guard = scan_scope.enter()?;
        for p in &paths_for_scan {
            ensure_no_reparse_or_symlink(p)?;
            if let Ok(canon) = fs::canonicalize(p) {
                if is_forbidden_system_or_velox_dir(&canon) {
                    return Err(FileSyncError::InvalidPath {
                        path: p.to_string_lossy().into_owned(),
                        reason: "canonical path resolves to protected Velox/system directory",
                    });
                }
            }
        }
        scan_paths_for_transfer(&paths_for_scan, true)
    })
    .await;

    let bundle = match scan_res {
        Ok(Ok(bundle)) => bundle,
        Ok(Err(err)) => {
            tracing::warn!(
                paths_count = paths.len(),
                error = %err,
                "Host Ctrl+C file auto-push skipped during scan"
            );
            return;
        }
        Err(err) => {
            tracing::warn!(error = %err, "Host Ctrl+C file scan task panicked");
            return;
        }
    };

    if bundle.files.is_empty() {
        return;
    }
    if bundle.files.len() > AUTO_PUSH_MAX_FILES {
        tracing::warn!(
            files = bundle.files.len(),
            max_files = AUTO_PUSH_MAX_FILES,
            root = %bundle.root_name,
            "Host Ctrl+C selection exceeds auto-push file count guardrail; use Ag-Sync Pull/Push manually"
        );
        return;
    }
    if bundle.total_bytes > AUTO_PUSH_MAX_BYTES {
        tracing::warn!(
            total_bytes = bundle.total_bytes,
            max_bytes = AUTO_PUSH_MAX_BYTES,
            root = %bundle.root_name,
            "Host Ctrl+C selection exceeds 256 MiB auto-push guardrail; use Ag-Sync Pull/Push manually"
        );
        return;
    }

    // `open_file_transfer_stream` automatically blocks ViewOnly clients (`!active.input_allowed`).
    let (send, recv) = match server.open_file_transfer_stream().await {
        Ok(pair) => pair,
        Err(err) => {
            tracing::debug!(error = %err, "Host Ctrl+C auto-push stream unavailable (view-only or disconnected)");
            return;
        }
    };

    let transfer_id = generate_transfer_id();
    tracing::info!(
        transfer_id,
        root = %bundle.root_name,
        files = bundle.files.len(),
        total_bytes = bundle.total_bytes,
        excluded_dirs = bundle.excluded_dirs_count,
        "auto-pushing Host Ctrl+C files to client via Ag-Sync"
    );

    let push_res = match send_push_stream_with_scope(
        send,
        recv,
        transfer_id,
        &bundle,
        true,
        true,
        Some(Arc::clone(&shutdown)),
        None,
        Some(Arc::clone(&fs_scope)),
    )
    .await
    {
        Err(FileSyncError::ResumeHandshakeUnsupported)
            if !shutdown.load(Ordering::Acquire) =>
        {
            tracing::info!(
                transfer_id,
                root = %bundle.root_name,
                "peer rejected resumable fx2 push; retrying Host Ctrl+C auto-push via legacy v0.17 wire"
            );
            match server.open_file_transfer_stream().await {
                Ok((legacy_send, legacy_recv)) => {
                    velox_core::file_sync::send_push_stream_legacy(
                        legacy_send,
                        legacy_recv,
                        transfer_id,
                        &bundle,
                        true,
                        true,
                        Some(Arc::clone(&shutdown)),
                        None,
                        Some(Arc::clone(&fs_scope)),
                    )
                    .await
                }
                Err(stream_err) => {
                    tracing::warn!(
                        transfer_id,
                        root = %bundle.root_name,
                        error = %stream_err,
                        "Host Ctrl+C legacy v0.17 retry stream unavailable"
                    );
                    return;
                }
            }
        }
        other => other,
    };

    match push_res {
        Ok(_ack) => {
            guard.record_sent(files_hash);
            if let Some(files_payload) =
                build_files_clipboard_payload(transfer_id, &paths, bundle.total_bytes)
            {
                if let Err(err) = server.send_clipboard(files_payload).await {
                    tracing::debug!(error = %err, "failed to send ClipboardPayload::Files notice");
                }
            }
            tracing::info!(
                transfer_id,
                root = %bundle.root_name,
                files = bundle.files.len(),
                total_bytes = bundle.total_bytes,
                "Host Ctrl+C file auto-push completed"
            );
        }
        Err(err) => {
            tracing::warn!(
                transfer_id,
                root = %bundle.root_name,
                error = %err,
                "Host Ctrl+C file auto-push failed"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velox_core::file_sync::list_local_dir;

    fn make_temp_profile(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "velox_host_sync_test_{label}_{}_{}",
            std::process::id(),
            generate_transfer_id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp profile");
        dir
    }

    #[test]
    fn receive_dir_prefers_desktop_then_downloads_and_fails_closed_for_system() {
        let profile = make_temp_profile("recv");
        // Neither Desktop nor Downloads -> <profile>\Velox Received
        assert_eq!(
            resolve_receive_dir_from_profile(Some(profile.clone()), false),
            Some(profile.join(RECEIVED_FOLDER_NAME))
        );

        // Downloads exists -> <profile>\Downloads\Velox Received
        fs::create_dir_all(profile.join("Downloads")).expect("mkdir Downloads");
        assert_eq!(
            resolve_receive_dir_from_profile(Some(profile.clone()), false),
            Some(profile.join("Downloads").join(RECEIVED_FOLDER_NAME))
        );

        // OneDrive\Desktop exists while Desktop does not -> <profile>\OneDrive\Desktop\Velox Received
        let onedrive_desktop = profile.join("OneDrive").join("Desktop");
        fs::create_dir_all(&onedrive_desktop).expect("mkdir OneDrive/Desktop");
        assert_eq!(
            resolve_receive_dir_from_profile(Some(profile.clone()), true),
            Some(onedrive_desktop.join(RECEIVED_FOLDER_NAME))
        );

        // Empty remnant Desktop alongside OneDrive\Desktop (OneDrive Known Folder Move) -> still picks OneDrive\Desktop!
        let desktop = profile.join("Desktop");
        fs::create_dir_all(&desktop).expect("mkdir empty Desktop");
        assert_eq!(
            resolve_receive_dir_from_profile(Some(profile.clone()), true),
            Some(onedrive_desktop.join(RECEIVED_FOLDER_NAME))
        );

        // Non-empty Desktop -> <profile>\Desktop\Velox Received takes priority (works identically in SYSTEM mode)
        fs::write(desktop.join("readme.txt"), b"desktop file").expect("seed Desktop");
        assert_eq!(
            resolve_receive_dir_from_profile(Some(profile.clone()), true),
            Some(desktop.join(RECEIVED_FOLDER_NAME))
        );

        // Fail-closed in SYSTEM mode when no active console user is logged in (NEVER C:\Windows\Temp!).
        assert_eq!(resolve_receive_dir_from_profile(None, true), None);

        // Non-SYSTEM user mode falls back to user temp_dir if USERPROFILE is missing.
        assert_eq!(
            resolve_receive_dir_from_profile(None, false),
            Some(std::env::temp_dir().join(RECEIVED_FOLDER_NAME))
        );

        let _ = fs::remove_dir_all(&profile);
    }

    #[test]
    fn browse_roots_exclude_programdata_velox_appdata_and_dot_secrets() {
        assert!(is_forbidden_browse_path(Path::new(
            r"C:\ProgramData\Velox"
        )));
        assert!(is_forbidden_browse_path(Path::new(
            r"C:\ProgramData\Velox\host_key.der"
        )));
        assert!(is_forbidden_browse_path(Path::new(
            r"C:\Users\Cosmin\AppData\Roaming\Velox\access.key"
        )));
        assert!(is_forbidden_browse_path(Path::new(
            r"C:\Users\Cosmin\AppData\Local\Velox"
        )));
        assert!(is_forbidden_browse_path(Path::new(
            r"C:\Windows\System32\config\systemprofile\Desktop"
        )));
        assert!(is_forbidden_browse_path(Path::new(
            r"C:\Users\Cosmin\.ssh\id_ed25519"
        )));
        assert!(!is_forbidden_browse_path(Path::new(
            r"C:\Users\Cosmin\Desktop\MyProject"
        )));

        let profile = make_temp_profile("roots");
        let desktop = profile.join("Desktop");
        let documents = profile.join("Documents");
        let projects = profile.join("Projects");
        let appdata_velox = profile.join("AppData").join("Roaming").join("Velox");
        let ssh_dir = profile.join(".ssh");
        fs::create_dir_all(&desktop).expect("mkdir Desktop");
        fs::create_dir_all(&documents).expect("mkdir Documents");
        fs::create_dir_all(&projects).expect("mkdir Projects");
        fs::create_dir_all(&appdata_velox).expect("mkdir AppData/Velox");
        fs::create_dir_all(&ssh_dir).expect("mkdir .ssh");
        fs::write(appdata_velox.join("host_key.der"), b"secret").expect("write secret");

        let roots = build_browse_roots_for_profile(Some(profile.clone()));
        assert!(roots.contains(&desktop));
        assert!(roots.contains(&documents));
        assert!(roots.contains(&projects));
        assert!(!roots.iter().any(|r| r == &profile.join("AppData")));
        assert!(!roots.iter().any(|r| r == &ssh_dir));
        assert!(!roots.iter().any(|r| is_forbidden_system_or_velox_dir(r)));
        assert!(!roots.iter().any(|r| r == &profile));

        // Verify velox_core's `list_local_dir` denies AppData\Roaming\Velox & ProgramData\Velox
        // while allowing Desktop.
        let ok_resp = list_local_dir(&desktop.to_string_lossy(), Some(&roots));
        assert!(ok_resp.error.is_none());

        let denied_appdata = list_local_dir(&appdata_velox.to_string_lossy(), Some(&roots));
        assert!(denied_appdata.error.is_some());
        assert!(denied_appdata.entries.is_empty());

        let denied_programdata = list_local_dir(r"C:\ProgramData\Velox", Some(&roots));
        assert!(denied_programdata.error.is_some());
        assert!(denied_programdata.entries.is_empty());

        let _ = fs::remove_dir_all(&profile);
    }

    #[test]
    fn onedrive_desktop_included_and_system_drive_filters_block_sensitive_paths() {
        // Explicit path guards for C:\Windows, ProgramData\Velox, AppData, and dot-dirs even on D:\ or OneDrive.
        assert!(is_forbidden_browse_path(Path::new(r"C:\Windows")));
        assert!(is_forbidden_browse_path(Path::new(r"C:\Windows\System32")));
        assert!(is_forbidden_browse_path(Path::new(r"D:\ProgramData\Velox")));
        assert!(is_forbidden_browse_path(Path::new(r"D:\.ssh\id_ed25519")));
        assert!(is_forbidden_browse_path(Path::new(
            r"C:\Users\Cosmin\OneDrive\.aws\credentials"
        )));
        assert!(is_forbidden_browse_path(Path::new(
            r"C:\Users\Cosmin\OneDrive\AppData\Roaming\Velox"
        )));
        assert!(!is_forbidden_browse_path(Path::new(r"C:\Projects\velox")));
        assert!(!is_forbidden_browse_path(Path::new(
            r"C:\Projects\velox\windows"
        )));
        assert!(!is_forbidden_browse_path(Path::new(
            r"C:\Users\Cosmin\OneDrive\Desktop"
        )));

        // Top-level system drive (C:\) filter rejects every OS/system/dot/dollar folder and permits user work dirs.
        for blocked in [
            "Windows",
            "ProgramData",
            "Program Files",
            "Program Files (x86)",
            "Users",
            "PerfLogs",
            "Recovery",
            "$Recycle.Bin",
            "System Volume Information",
            "MSOCache",
            "Intel",
            "AMD",
            "NVIDIA",
            "Boot",
            "EFI",
            "Documents and Settings",
            "Config.Msi",
            ".ssh",
            "$Windows.~BT",
        ] {
            assert!(
                !is_allowed_system_drive_top_dir_name(blocked),
                "expected system drive top dir {blocked:?} to be blocked"
            );
        }
        for allowed in ["Projects", "Dev", "Work", "Games"] {
            assert!(
                is_allowed_system_drive_top_dir_name(allowed),
                "expected system drive top dir {allowed:?} to be allowed"
            );
        }

        // Verify OneDrive\Desktop and OneDrive\Documents are placed immediately after Desktop.
        let profile = make_temp_profile("onedrive_roots");
        let desktop = profile.join("Desktop");
        let od_desktop = profile.join("OneDrive").join("Desktop");
        let od_docs = profile.join("OneDrive").join("Documents");
        let docs = profile.join("Documents");
        fs::create_dir_all(&desktop).expect("mkdir Desktop");
        fs::create_dir_all(&od_desktop).expect("mkdir OneDrive/Desktop");
        fs::create_dir_all(&od_docs).expect("mkdir OneDrive/Documents");
        fs::create_dir_all(&docs).expect("mkdir Documents");

        let roots = build_browse_roots_for_profile(Some(profile.clone()));
        let pos_desktop = roots.iter().position(|p| p == &desktop).expect("Desktop present");
        let pos_od_desktop = roots
            .iter()
            .position(|p| p == &od_desktop)
            .expect("OneDrive/Desktop present");
        let pos_od_docs = roots
            .iter()
            .position(|p| p == &od_docs)
            .expect("OneDrive/Documents present");
        let pos_docs = roots.iter().position(|p| p == &docs).expect("Documents present");
        assert_eq!(pos_desktop, 0);
        assert_eq!(pos_od_desktop, 1);
        assert_eq!(pos_od_docs, 2);
        assert!(pos_docs > pos_od_docs);

        // Simulated C:\ root scan keeps only safe non-system top-level directories.
        let fake_c = make_temp_profile("fake_c_root");
        for dir in [
            "Windows",
            "ProgramData",
            "Program Files",
            "Users",
            "$Recycle.Bin",
            ".ssh",
            "AppData",
            "Projects",
            "Work",
        ] {
            fs::create_dir_all(fake_c.join(dir)).expect("mkdir fake C child");
        }
        let safe_c_dirs = collect_safe_system_drive_top_dirs(&fake_c, false);
        assert_eq!(
            safe_c_dirs,
            vec![fake_c.join("Projects"), fake_c.join("Work")]
        );

        let _ = fs::remove_dir_all(&profile);
        let _ = fs::remove_dir_all(&fake_c);
    }

    #[test]
    fn nested_path_filter_blocks_credentials_and_system_while_allowing_project_dotfiles() {
        // Blocked credential & system paths (including under D:\ and OneDrive).
        for denied in [
            r"C:\ProgramData\Velox\host_key.der",
            r"D:\ProgramData\Velox",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Windows",
            r"C:\Users\Cosmin\AppData\Roaming\Velox",
            r"D:\Backup\AppData\Local\Google",
            r"D:\.ssh\id_ed25519",
            r"C:\Users\Cosmin\OneDrive\.aws\credentials",
            r"D:\Dev\.gnupg\secring.gpg",
            r"D:\Dev\.kube\config",
            r"D:\Dev\.azure\accessTokens.json",
            r"D:\Dev\.docker\config.json",
            r"D:\Dev\.npmrc",
            r"D:\Dev\.netrc",
            r"D:\Dev\.pypirc",
            r"D:\Dev\.git-credentials",
            r"D:\Dev\.pki\nssdb",
            r"D:\Dev\.password-store\bank.gpg",
            r"D:\Dev\.mozilla\firefox",
            r"D:\Dev\.thunderbird\profile",
            r"D:\Dev\.config\gh\hosts.yml",
            r"D:\Dev\.local\share",
        ] {
            assert!(
                is_forbidden_nested_browse_or_pull_path(Path::new(denied)),
                "expected nested path {denied:?} to be blocked"
            );
        }

        // Allowed user project dotfiles (.git, .agent, .env, .gitignore, .vscode).
        for allowed in [
            r"C:\Projects\velox\.git\HEAD",
            r"C:\Projects\velox\.agent\rules\protocollo-rigido.md",
            r"D:\Work\app\.env",
            r"D:\Work\app\.gitignore",
            r"D:\Work\app\.vscode\settings.json",
            r"C:\Users\Cosmin\Desktop\report.pdf",
        ] {
            assert!(
                !is_forbidden_nested_browse_or_pull_path(Path::new(allowed)),
                "expected project path {allowed:?} to be allowed"
            );
        }

        // Anti-subst / DefineDosDevice guards.
        assert!(is_real_fixed_volume_dos_target(r"\Device\HarddiskVolume3"));
        assert!(is_real_fixed_volume_dos_target(
            r"\Device\Volume{12345678-1234-1234-1234-123456789abc}"
        ));
        assert!(!is_real_fixed_volume_dos_target(r"\??\C:\ProgramData"));
        assert!(!is_real_fixed_volume_dos_target(
            r"\Device\LanmanRedirector\;Z:000000000001\server\share"
        ));
        assert!(!is_real_fixed_volume_dos_target(""));

        #[cfg(windows)]
        {
            assert!(is_canonical_pure_drive_root(Path::new(r"\\?\D:\"), b'D'));
            assert!(is_canonical_pure_drive_root(Path::new(r"D:\"), b'd'));
            assert!(!is_canonical_pure_drive_root(
                Path::new(r"\\?\C:\ProgramData"),
                b'X'
            ));
            assert!(!is_canonical_pure_drive_root(
                Path::new(r"\\?\D:\Subdir"),
                b'D'
            ));
            assert!(!is_canonical_pure_drive_root(Path::new(r"\\?\C:\"), b'D'));
        }
    }

    #[test]
    fn clipboard_push_lexical_validator_rejects_unc_nt_device_ads_and_protected_paths() {
        assert!(validate_clipboard_push_paths_lexical(&[PathBuf::from(
            r"C:\Users\Cosmin\Desktop\notes.txt"
        )])
        .is_ok());

        for bad in [
            r"\\attacker\share\payload.txt",
            r"//attacker/share/payload.txt",
            r"\\.\pipe\velox",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\Windows\win.ini",
            r"C:\Users\Cosmin\Desktop\file.txt:Zone.Identifier",
            r"C:\Users\Cosmin\..\Windows\win.ini",
            r"C:\ProgramData\Velox\host_key.der",
            r"C:\Windows\System32\drivers\etc\hosts",
            r"C:\Users\Cosmin\AppData\Roaming\Velox\access.key",
        ] {
            assert!(
                validate_clipboard_push_paths_lexical(&[PathBuf::from(bad)]).is_err(),
                "expected clipboard push lexical validator to reject {bad:?}"
            );
        }
    }

    #[test]
    fn push_guard_blocks_concurrent_and_rapid_duplicate_pushes() {
        let guard = ClipboardFilePushGuard::new();
        {
            let _active = guard.try_begin(123).expect("first push begins");
            assert!(guard.try_begin(456).is_none(), "concurrent push blocked");
            guard.record_sent(123);
        }
        // Same hash within cooldown is throttled.
        assert!(guard.try_begin(123).is_none());
        // Different hash immediately allowed after in-flight finishes.
        assert!(guard.try_begin(456).is_some());
    }
}
