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
    scan_paths_for_transfer, send_push_stream_with_scope, validate_single_name, FileSyncError,
    FsSecurityScope, IncomingFileSyncConfig, ReceivedPushResult,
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
        let downloads = profile_dir.join("Downloads");

        let parent = if desktop.exists() {
            ensure_no_reparse_or_symlink(&desktop).ok()?;
            if desktop.is_dir() {
                desktop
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
        if seg == "windows" && segs.get(idx + 1).is_some_and(|n| n == "system32") {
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

    roots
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
    if paths.iter().any(|p| is_forbidden_system_or_velox_dir(p)) {
        tracing::warn!("blocking Host Ctrl+C file auto-push for protected Velox/system path");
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
        }
        scan_paths_for_transfer(&paths_for_scan, true)
    })
    .await;

    let bundle = match scan_res {
        Ok(Ok(bundle)) => bundle,
        Ok(Err(err)) => {
            tracing::debug!(error = %err, "Host Ctrl+C file auto-push skipped during scan");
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
        tracing::info!(
            files = bundle.files.len(),
            max_files = AUTO_PUSH_MAX_FILES,
            root = %bundle.root_name,
            "Host Ctrl+C selection exceeds auto-push file count guardrail; use Ag-Sync Pull/Push manually"
        );
        return;
    }
    if bundle.total_bytes > AUTO_PUSH_MAX_BYTES {
        tracing::info!(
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

    match send_push_stream_with_scope(
        send,
        recv,
        transfer_id,
        &bundle,
        true,
        true,
        Some(shutdown),
        None,
        Some(fs_scope),
    )
    .await
    {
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

        // Desktop exists -> <profile>\Desktop\Velox Received (works identically in SYSTEM mode with valid user profile)
        fs::create_dir_all(profile.join("Desktop")).expect("mkdir Desktop");
        assert_eq!(
            resolve_receive_dir_from_profile(Some(profile.clone()), true),
            Some(profile.join("Desktop").join(RECEIVED_FOLDER_NAME))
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
