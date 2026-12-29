use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

pub const MAX_TRANSFER_FILES: usize = 100_000;
pub const MAX_TRANSFER_TOTAL_BYTES: u64 = 16 * 1024 * 1024 * 1024; // 16 GiB
pub const FILE_CHUNK_SIZE: usize = 64 * 1024; // 64 KiB
pub const MAX_FILE_SYNC_HEADER_BYTES: usize = 4 * 1024 * 1024; // 4 MiB
pub const MAX_LIST_DIR_ENTRIES: usize = 4_096;
pub const MAX_SAVED_PATHS_ACK: usize = 256;
pub const MAX_PATH_SEGMENT_BYTES: usize = 255;
pub const MAX_REL_PATH_BYTES: usize = 4_096;
pub const VELOX_BACKUPS_DIR: &str = ".velox-backups";
pub const VELOX_RESUME_DIR: &str = ".velox-resume";
pub const VELOX_STAGING_PREFIX: &str = ".velox-staging-";
pub const RESUME_MIN_FILE_BYTES: u64 = 256 * 1024; // 256 KiB
pub const MAX_RESUME_PARTIAL_FILES: usize = 8;
pub const RESUME_TTL_SECS: u64 = 24 * 60 * 60; // 24 hours
pub const MAX_RESUME_CANDIDATES: usize = 128;

const IO_PIPELINE_CAPACITY: usize = 8;
const PROGRESS_THROTTLE_MS: u64 = 80;

/// Regenerable build/dependency/cache directories excluded automatically when `smart_exclude == true`.
/// Always preserves `.git/`, `.agent/`, `PROJECT_GRAPH.md`, `GEMINI.md`, `AGENTS.md`, `.env*`,
/// `credentials.json`, `secrets.*`, `*.sqlite*`, `*.db`, source code, and project assets.
pub const EXCLUDED_PROJECT_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".svelte-kit",
    "__pycache__",
    ".venv",
    "venv",
    ".pytest_cache",
    ".gradle",
    ".cxx",
    ".terraform",
    ".dart_tool",
    ".ag-sync-backups",
    ".velox-backups",
    ".velox-resume",
    ".mypy_cache",
    ".ruff_cache",
    ".turbo",
    ".parcel-cache",
    ".cache",
];

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

static NEXT_TRANSFER_SEQ: AtomicU64 = AtomicU64::new(1);
static NEXT_STAGING_SEQ: AtomicU64 = AtomicU64::new(1);
static COMMIT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static RESUME_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Optional RAII OS-thread security scope (e.g. Win32 `ImpersonateLoggedOnUser` +
/// `RevertToSelf` on `Drop`) entered inside every `spawn_blocking` filesystem closure
/// so impersonation stays strictly bound to the blocking OS thread and never crosses `.await`.
pub trait FsSecurityScope: Send + Sync {
    fn enter(&self) -> Result<Box<dyn Send>, FileSyncError>;
}

fn enter_fs_scope(
    scope: &Option<Arc<dyn FsSecurityScope>>,
) -> Result<Option<Box<dyn Send>>, FileSyncError> {
    match scope {
        Some(s) => s.enter().map(Some),
        None => Ok(None),
    }
}

/// Returns `true` ONLY for known-benign, non-surrogate Windows NTFS reparse tags
/// (Cloud Files API `IO_REPARSE_TAG_CLOUD`..`IO_REPARSE_TAG_CLOUD_F`, legacy OneDrive,
/// and WOF compact/overlay). Fails closed (`false`) for symlinks, NTFS junctions/mount
/// points, AppExecLinks, WSL symlinks, zero, and any unknown tag.
pub fn is_allowed_windows_reparse_tag(tag: u32) -> bool {
    const IO_REPARSE_TAG_CLOUD_BASE: u32 = 0x9000_001A;
    const IO_REPARSE_TAG_CLOUD_INV_MASK: u32 = 0xFFFF_0FFF;
    const IO_REPARSE_TAG_ONEDRIVE: u32 = 0x8000_0021;
    const IO_REPARSE_TAG_WOF: u32 = 0x8000_0017;

    (tag & IO_REPARSE_TAG_CLOUD_INV_MASK) == IO_REPARSE_TAG_CLOUD_BASE
        || tag == IO_REPARSE_TAG_ONEDRIVE
        || tag == IO_REPARSE_TAG_WOF
}

#[cfg(windows)]
mod win_reparse {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    pub(super) const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const MAX_PATH: usize = 260;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    /// Full Win32 `WIN32_FIND_DATAW` ABI layout required by `kernel32::FindFirstFileW`.
    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct Win32FindDataW {
        dw_file_attributes: u32,
        ft_creation_time: FileTime,
        ft_last_access_time: FileTime,
        ft_last_write_time: FileTime,
        n_file_size_high: u32,
        n_file_size_low: u32,
        dw_reserved0: u32,
        dw_reserved1: u32,
        c_file_name: [u16; MAX_PATH],
        c_alternate_file_name: [u16; 14],
    }

    const _: () = assert!(std::mem::size_of::<Win32FindDataW>() == 592);
    const _: () = assert!(std::mem::offset_of!(Win32FindDataW, dw_reserved0) == 36);

    impl Win32FindDataW {
        const fn zeroed() -> Self {
            Self {
                dw_file_attributes: 0,
                ft_creation_time: FileTime {
                    dw_low_date_time: 0,
                    dw_high_date_time: 0,
                },
                ft_last_access_time: FileTime {
                    dw_low_date_time: 0,
                    dw_high_date_time: 0,
                },
                ft_last_write_time: FileTime {
                    dw_low_date_time: 0,
                    dw_high_date_time: 0,
                },
                n_file_size_high: 0,
                n_file_size_low: 0,
                dw_reserved0: 0,
                dw_reserved1: 0,
                c_file_name: [0u16; MAX_PATH],
                c_alternate_file_name: [0u16; 14],
            }
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn FindFirstFileW(
            lp_file_name: *const u16,
            lp_find_file_data: *mut Win32FindDataW,
        ) -> isize;
        fn FindClose(h_find_file: isize) -> i32;
    }

    /// Normalizes a Windows path into a NUL-terminated UTF-16 buffer suitable for
    /// `FindFirstFileW`: strips trailing separators (`\`/`/`) unless they belong to a
    /// drive root (`C:\`, `\\?\C:\`), and rejects interior NULs or wildcards (`*`, `?`).
    pub(super) fn normalize_find_first_wide(path: &Path) -> Option<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.is_empty() || wide.contains(&0) {
            return None;
        }
        while wide.len() > 1 && matches!(wide.last().copied(), Some(0x005C | 0x002F)) {
            if wide.len() >= 2 && wide[wide.len() - 2] == b':' as u16 {
                break;
            }
            wide.pop();
        }
        const VERBATIM_PREFIX: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
        let scan_start = if wide.starts_with(&VERBATIM_PREFIX) {
            VERBATIM_PREFIX.len()
        } else {
            0
        };
        if wide[scan_start..]
            .iter()
            .any(|&u| u == b'*' as u16 || u == b'?' as u16)
        {
            return None;
        }
        wide.push(0);
        Some(wide)
    }

    /// Queries the NTFS reparse tag (`WIN32_FIND_DATAW.dwReserved0`) via `FindFirstFileW`.
    /// Returns `None` on any query failure or if the entry does not carry `FILE_ATTRIBUTE_REPARSE_POINT`
    /// so callers fail closed.
    pub(super) fn query_reparse_tag(path: &Path) -> Option<u32> {
        let wide = normalize_find_first_wide(path)?;
        let mut data = Win32FindDataW::zeroed();
        // SAFETY: `wide` is NUL-terminated UTF-16 and `data` matches the Win32 `WIN32_FIND_DATAW` ABI.
        let handle = unsafe { FindFirstFileW(wide.as_ptr(), &mut data) };
        if handle == INVALID_HANDLE_VALUE || handle == 0 {
            return None;
        }
        // SAFETY: `handle` is a valid search handle returned by `FindFirstFileW`.
        unsafe {
            FindClose(handle);
        }
        if (data.dw_file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
            return None;
        }
        Some(data.dw_reserved0)
    }
}

fn is_disallowed_reparse_or_symlink(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if (meta.file_attributes() & win_reparse::FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return !win_reparse::query_reparse_tag(path)
                .is_some_and(is_allowed_windows_reparse_tag);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
    false
}

/// Rejects symlinks and disallowed Windows NTFS reparse points / junctions fail-closed,
/// while allowing known-benign Cloud Files / OneDrive / WOF reparse tags.
/// Returns `Ok(())` if `path` does not exist yet or is a regular/allowed file or directory.
pub fn ensure_no_reparse_or_symlink(path: &Path) -> Result<(), FileSyncError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_disallowed_reparse_or_symlink(path, &meta) {
                Err(FileSyncError::InvalidPath {
                    path: path.to_string_lossy().into_owned(),
                    reason: "reparse point or symlink disallowed",
                })
            } else {
                Ok(())
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(FileSyncError::Io(e)),
    }
}

/// Validates every ancestor directory AND leaf in `path` against symlinks and disallowed NTFS
/// reparse points / junctions (allowing benign Cloud Files / OneDrive / WOF placeholders).
pub fn ensure_no_reparse_in_path_chain(path: &Path) -> Result<(), FileSyncError> {
    let mut acc = PathBuf::new();
    for comp in path.components() {
        acc.push(comp.as_os_str());
        if matches!(comp, Component::Normal(_)) {
            ensure_no_reparse_or_symlink(&acc)?;
        }
    }
    Ok(())
}

const FORBIDDEN_DROP_CREDENTIAL_DOT_ENTRIES: &[&str] = &[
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

/// Returns `true` if `path` targets or traverses a sensitive OS, Velox secret/install, or user
/// credential directory (`ProgramData`, `Windows`, `AppData`, `Program Files\Velox`, `.ssh`,
/// `.aws`, `.gnupg`, etc.), while preserving developer project folders (`.git`, `.agent`, `.env`).
pub fn is_forbidden_sensitive_transfer_path(path: &Path) -> bool {
    let segs: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(os_seg) => Some(os_seg.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();

    for (idx, seg) in segs.iter().enumerate() {
        if matches!(
            seg.as_str(),
            "programdata"
                | "systemprofile"
                | "appdata"
                | "application data"
                | "local settings"
                | "system volume information"
                | "$recycle.bin"
        ) {
            return true;
        }
        if (idx == 0 && seg == "windows")
            || (seg == "windows" && segs.get(idx + 1).is_some_and(|n| n == "system32"))
        {
            return true;
        }
        if matches!(seg.as_str(), "program files" | "program files (x86)")
            && segs.get(idx + 1).is_some_and(|n| n == "velox")
        {
            return true;
        }
        if FORBIDDEN_DROP_CREDENTIAL_DOT_ENTRIES.contains(&seg.as_str()) {
            return true;
        }
    }
    false
}

/// Hardened validator for OS-dropped or user-picked paths before elevated/Admin/SYSTEM transfer:
/// 1. Lexical check (`validate_host_browse_path_lexical` — blocks UNC, `\\.\`, `\\?\`, ADS `:`, `..`)
/// 2. Full ancestor + leaf anti-reparse/symlink chain check (`ensure_no_reparse_in_path_chain`)
/// 3. Fail-closed `fs::canonicalize` + canonical ancestor check
/// 4. Sensitive OS/Velox/credential path rejection (`is_forbidden_sensitive_transfer_path`)
pub fn validate_safe_drop_paths(raw_paths: &[String]) -> Result<Vec<PathBuf>, FileSyncError> {
    if raw_paths.is_empty() {
        return Err(FileSyncError::InvalidPath {
            path: String::new(),
            reason: "empty drop path selection",
        });
    }
    let mut out = Vec::with_capacity(raw_paths.len());
    for raw in raw_paths {
        let validated = validate_host_browse_path_lexical(raw)?;
        ensure_no_reparse_in_path_chain(&validated)?;
        if is_forbidden_sensitive_transfer_path(&validated) {
            return Err(FileSyncError::InvalidPath {
                path: raw.clone(),
                reason: "sensitive system or credential path disallowed",
            });
        }
        let canon = fs::canonicalize(&validated)?;
        // Strip Windows verbatim `\\?\` prefix for segment inspection after canonicalization.
        let clean_canon = {
            let s = canon.to_string_lossy();
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                if rest.to_ascii_uppercase().starts_with("UNC\\") {
                    return Err(FileSyncError::InvalidPath {
                        path: raw.clone(),
                        reason: "UNC target disallowed after canonicalization",
                    });
                }
                PathBuf::from(rest)
            } else {
                canon
            }
        };
        ensure_no_reparse_in_path_chain(&clean_canon)?;
        if is_forbidden_sensitive_transfer_path(&clean_canon) {
            return Err(FileSyncError::InvalidPath {
                path: raw.clone(),
                reason: "sensitive canonical system or credential path disallowed",
            });
        }
        out.push(clean_canon);
    }
    Ok(out)
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        // ERROR_NOT_SAME_DEVICE = 17
        err.raw_os_error() == Some(17)
    }
    #[cfg(unix)]
    {
        // EXDEV = 18
        err.raw_os_error() == Some(18)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = err;
        false
    }
}

/// Purely lexical validation of a host-side absolute path (`ListDir` / `PullStart`) executed
/// BEFORE any `fs::canonicalize` or `fs::metadata` syscall.
/// Blocks UNC (`\\attacker\share`, `//attacker/share`), NT device namespaces (`\\.\pipe\foo`),
/// verbatim/extended paths (`\\?\GLOBALROOT\...`), drive-relative paths (`C:relative`),
/// parent traversal (`..`), control/NUL chars, and NTFS Alternate Data Streams (`:`).
pub fn validate_host_browse_path_lexical(raw: &str) -> Result<PathBuf, FileSyncError> {
    if raw.is_empty() {
        return Err(FileSyncError::InvalidPath {
            path: String::new(),
            reason: "empty host path",
        });
    }
    if raw.len() > MAX_REL_PATH_BYTES {
        return Err(FileSyncError::InvalidPath {
            path: raw.chars().take(64).collect(),
            reason: "host path exceeds max length",
        });
    }
    if raw.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(FileSyncError::InvalidPath {
            path: raw.chars().take(64).collect(),
            reason: "control or NUL character disallowed",
        });
    }
    if raw.starts_with("\\\\")
        || raw.starts_with("//")
        || raw.starts_with("\\?")
        || raw.starts_with("/?")
    {
        return Err(FileSyncError::InvalidPath {
            path: raw.to_owned(),
            reason: "UNC, verbatim, or NT device path disallowed",
        });
    }
    // Check raw segments directly because `Path::components()` silently strips interior `.` segments.
    if raw
        .split(['\\', '/'])
        .any(|seg| seg == "." || seg == "..")
    {
        return Err(FileSyncError::InvalidPath {
            path: raw.to_owned(),
            reason: "dot or parent directory traversal (. / ..) disallowed",
        });
    }
    // Cross-platform guard against drive-relative syntax like `C:relative` (even when tested on non-Windows).
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !matches!(bytes.get(2), Some(b'\\') | Some(b'/'))
    {
        return Err(FileSyncError::InvalidPath {
            path: raw.to_owned(),
            reason: "drive-relative Windows path disallowed",
        });
    }

    let path = Path::new(raw);
    let mut comps = path.components().peekable();
    let mut saw_root = false;

    while let Some(comp) = comps.next() {
        match comp {
            Component::Prefix(prefix_comp) => match prefix_comp.kind() {
                Prefix::Disk(_) => {
                    if !matches!(comps.peek(), Some(Component::RootDir)) {
                        return Err(FileSyncError::InvalidPath {
                            path: raw.to_owned(),
                            reason: "drive-relative Windows path disallowed",
                        });
                    }
                }
                Prefix::UNC(_, _)
                | Prefix::Verbatim(_)
                | Prefix::VerbatimUNC(_, _)
                | Prefix::VerbatimDisk(_)
                | Prefix::DeviceNS(_) => {
                    return Err(FileSyncError::InvalidPath {
                        path: raw.to_owned(),
                        reason: "UNC, verbatim, or NT device prefix disallowed",
                    });
                }
            },
            Component::RootDir => {
                saw_root = true;
            }
            Component::ParentDir => {
                return Err(FileSyncError::InvalidPath {
                    path: raw.to_owned(),
                    reason: "parent directory traversal (..) disallowed",
                });
            }
            Component::CurDir => {
                return Err(FileSyncError::InvalidPath {
                    path: raw.to_owned(),
                    reason: "current directory (.) component disallowed",
                });
            }
            Component::Normal(seg) => {
                let Some(seg_str) = seg.to_str() else {
                    return Err(FileSyncError::InvalidPath {
                        path: raw.to_owned(),
                        reason: "non-UTF-8 path segment",
                    });
                };
                if seg_str.contains(':') {
                    return Err(FileSyncError::InvalidPath {
                        path: raw.to_owned(),
                        reason: "colon/ADS disallowed in path segment",
                    });
                }
            }
        }
    }

    if !saw_root || !path.is_absolute() {
        return Err(FileSyncError::InvalidPath {
            path: raw.to_owned(),
            reason: "host path must be absolute",
        });
    }

    Ok(path.to_path_buf())
}

fn normalized_lexical_components(path: &Path) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix_comp) => match prefix_comp.kind() {
                Prefix::Disk(drive) => {
                    out.push(format!(
                        "drive:{}",
                        (drive as char).to_ascii_lowercase()
                    ));
                }
                _ => return None,
            },
            Component::RootDir => out.push("/".to_owned()),
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                #[cfg(windows)]
                out.push(s.to_ascii_lowercase());
                #[cfg(not(windows))]
                out.push(s.to_owned());
            }
            Component::ParentDir | Component::CurDir => return None,
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn matching_lexical_roots<'a>(target: &Path, allowed_roots: &'a [PathBuf]) -> Vec<&'a PathBuf> {
    let Some(target_comps) = normalized_lexical_components(target) else {
        return Vec::new();
    };
    allowed_roots
        .iter()
        .filter(|root| {
            normalized_lexical_components(root).is_some_and(|root_comps| {
                target_comps.len() >= root_comps.len()
                    && target_comps[..root_comps.len()] == root_comps[..]
            })
        })
        .collect()
}

#[cfg(test)]
fn is_lexically_within_allowed_roots(target: &Path, allowed_roots: &[PathBuf]) -> bool {
    !matching_lexical_roots(target, allowed_roots).is_empty()
}

#[derive(Debug, Error)]
pub enum FileSyncError {
    #[error("invalid path '{path}': {reason}")]
    InvalidPath { path: String, reason: &'static str },
    #[error("transfer limit exceeded: {0}")]
    LimitExceeded(String),
    #[error("transfer cancelled")]
    Cancelled,
    #[error("integrity check failed for '{rel_path}': sha256 mismatch")]
    Sha256Mismatch { rel_path: String },
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("remote error: {0}")]
    Remote(String),
    #[error("remote peer does not support resumable file sync handshake")]
    ResumeHandshakeUnsupported,
    #[error("QUIC stream read error: {0}")]
    StreamRead(#[from] quinn::ReadExactError),
    #[error("QUIC stream write error: {0}")]
    StreamWrite(#[from] quinn::WriteError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Generates a non-zero unique transfer identifier.
pub fn generate_transfer_id() -> u64 {
    let seq = NEXT_TRANSFER_SEQ.fetch_add(1, Ordering::Relaxed);
    let secs = now_unix_secs();
    let id = (secs.wrapping_shl(20)) ^ seq;
    if id == 0 {
        1
    } else {
        id
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Returns `true` if `name` is an automatically excluded regenerable directory in Ag-Sync Smart Exclude mode.
pub fn is_excluded_project_dir(name: &str) -> bool {
    if name.starts_with(VELOX_STAGING_PREFIX) {
        return true;
    }
    EXCLUDED_PROJECT_DIRS
        .iter()
        .any(|&excluded| excluded.eq_ignore_ascii_case(name))
}

fn is_reserved_velox_internal_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(VELOX_BACKUPS_DIR)
        || name.eq_ignore_ascii_case(VELOX_RESUME_DIR)
        || name
            .to_ascii_lowercase()
            .starts_with(VELOX_STAGING_PREFIX)
}

/// Computes the deterministic 64-char lowercase hex resume key `sha256(rel_path + "|" + total_size)`.
pub fn compute_resume_key(rel_path: &str, total_size: u64) -> String {
    use std::fmt::Write as _;

    let mut hasher = Sha256::new();
    hasher.update(rel_path.as_bytes());
    hasher.update(b"|");
    hasher.update(total_size.to_string().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn is_valid_resume_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_resume_part_filename(name: &str) -> bool {
    name.strip_suffix(".part").is_some_and(is_valid_resume_key)
}

fn ensure_safe_resume_dir(
    dest_root: &Path,
    create_if_missing: bool,
) -> Result<Option<PathBuf>, FileSyncError> {
    if let Some(parent) = dest_root.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_no_reparse_or_symlink(parent)?;
        }
    }
    ensure_no_reparse_or_symlink(dest_root)?;
    let resume_dir = dest_root.join(VELOX_RESUME_DIR);
    match fs::symlink_metadata(&resume_dir) {
        Ok(meta) => {
            if is_disallowed_reparse_or_symlink(&resume_dir, &meta) || !meta.is_dir() {
                return Err(FileSyncError::InvalidPath {
                    path: resume_dir.to_string_lossy().into_owned(),
                    reason: "resume directory is symlink, reparse point, or not a directory",
                });
            }
            Ok(Some(resume_dir))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !create_if_missing {
                return Ok(None);
            }
            fs::create_dir_all(&resume_dir)?;
            ensure_no_reparse_or_symlink(&resume_dir)?;
            Ok(Some(resume_dir))
        }
        Err(e) => Err(FileSyncError::Io(e)),
    }
}

fn cleanup_resume_dir_unlocked(
    dest_root: &Path,
    max_files: usize,
    ttl: Duration,
) -> Result<(), FileSyncError> {
    let Some(resume_dir) = ensure_safe_resume_dir(dest_root, false)? else {
        return Ok(());
    };
    let now = SystemTime::now();
    let mut valid_parts: Vec<(SystemTime, PathBuf)> = Vec::new();

    for entry_res in fs::read_dir(&resume_dir)? {
        let Ok(entry) = entry_res else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_disallowed_reparse_or_symlink(&path, &meta) {
            if meta.file_type().is_symlink() {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_str().unwrap_or("");
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        let age = now.duration_since(modified).unwrap_or_default();
        // Protect freshly-written in-flight atomic temp files from cross-process cleanup.
        if name_str.starts_with(".part.") && name_str.ends_with(".tmp") && age < Duration::from_secs(60)
        {
            continue;
        }
        let expired = age > ttl;
        if !is_valid_resume_part_filename(name_str) || expired || meta.len() == 0 {
            let _ = fs::remove_file(&path);
            continue;
        }
        valid_parts.push((modified, path));
    }

    // Keep the most recently modified `max_files` partial files; evict oldest excess.
    valid_parts.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, stale_path) in valid_parts.into_iter().skip(max_files) {
        let _ = fs::remove_file(stale_path);
    }

    // Remove `.velox-resume` cleanly if now empty.
    let _ = fs::remove_dir(&resume_dir);
    Ok(())
}

fn cleanup_resume_dir_with_policy(
    dest_root: &Path,
    max_files: usize,
    ttl: Duration,
) -> Result<(), FileSyncError> {
    let _guard = RESUME_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cleanup_resume_dir_unlocked(dest_root, max_files, ttl)
}

/// Cleans expired (> 24h), invalid, and excess (> 8) partial files inside
/// `<dest_root>/.velox-resume/` with strict anti-symlink/reparse protection.
pub fn cleanup_resume_dir(dest_root: &Path) -> Result<(), FileSyncError> {
    cleanup_resume_dir_with_policy(
        dest_root,
        MAX_RESUME_PARTIAL_FILES,
        Duration::from_secs(RESUME_TTL_SECS),
    )
}

fn has_any_resume_partials(dest_root: &Path) -> bool {
    let _ = cleanup_resume_dir(dest_root);
    let Ok(Some(resume_dir)) = ensure_safe_resume_dir(dest_root, false) else {
        return false;
    };
    let Ok(rd) = fs::read_dir(&resume_dir) else {
        return false;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !is_disallowed_reparse_or_symlink(&path, &meta)
            && meta.is_file()
            && meta.len() > 0
            && entry
                .file_name()
                .to_str()
                .is_some_and(is_valid_resume_part_filename)
        {
            return true;
        }
    }
    false
}

fn is_safe_non_reparse_file(path: &Path, meta: &fs::Metadata) -> bool {
    !is_disallowed_reparse_or_symlink(path, meta) && meta.is_file()
}

/// Opens a `.velox-resume/<key>.part` file while holding `RESUME_LOCK`, verifying both
/// pre-open and post-open metadata so a symlink/reparse swap cannot race `File::open`.
fn open_verified_resume_part_unlocked(
    part_path: &Path,
    expected_total_size: u64,
) -> Option<(File, u64)> {
    let meta_before = fs::symlink_metadata(part_path).ok()?;
    if !is_safe_non_reparse_file(part_path, &meta_before) {
        return None;
    }
    let partial_len = meta_before.len();
    if partial_len == 0 || partial_len >= expected_total_size {
        let _ = fs::remove_file(part_path);
        return None;
    }

    let file = File::open(part_path).ok()?;
    let handle_meta = file.metadata().ok()?;
    if !handle_meta.is_file() || handle_meta.len() != partial_len {
        return None;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if handle_meta.dev() != meta_before.dev() || handle_meta.ino() != meta_before.ino() {
            return None;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if (handle_meta.file_attributes() & win_reparse::FILE_ATTRIBUTE_REPARSE_POINT) != 0
            && !win_reparse::query_reparse_tag(part_path)
                .is_some_and(is_allowed_windows_reparse_tag)
        {
            return None;
        }
        let meta_after = fs::symlink_metadata(part_path).ok()?;
        if !is_safe_non_reparse_file(part_path, &meta_after) || meta_after.len() != partial_len {
            return None;
        }
    }

    Some((file, partial_len))
}

fn hash_open_file_exact_bytes(file: &mut File, expected_len: u64) -> Result<[u8; 32], FileSyncError> {
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; FILE_CHUNK_SIZE];
    let mut remaining = expected_len;
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let n = file.read(&mut buf[..to_read])?;
        if n == 0 {
            return Err(FileSyncError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "partial resume file truncated while hashing",
            )));
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(hasher.finalize().into())
}

#[derive(Debug)]
struct VerifiedLocalResume {
    total_size: u64,
    offset: u64,
    prefix_sha256: [u8; 32],
    part_path: PathBuf,
    /// Open, anti-reparse/symlink-verified handle retained across the resume RTT so
    /// `BeginFile` reads from the exact same inode/handle without path-based TOCTOU races.
    part_file: File,
}

fn collect_resume_hints(
    dest_root: &Path,
    candidates: &[FileResumeCandidate],
) -> Result<(Vec<FileResumeHint>, HashMap<String, VerifiedLocalResume>), FileSyncError> {
    // Atomically clean expired partials and open verified file handles under `RESUME_LOCK`,
    // then release the lock before performing streaming SHA-256 hashing on the open handles.
    let opened: Vec<(FileResumeCandidate, String, PathBuf, File, u64)> = {
        let _guard = RESUME_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cleanup_resume_dir_unlocked(
            dest_root,
            MAX_RESUME_PARTIAL_FILES,
            Duration::from_secs(RESUME_TTL_SECS),
        )?;
        let Some(resume_dir) = ensure_safe_resume_dir(dest_root, false)? else {
            return Ok((Vec::new(), HashMap::new()));
        };

        let mut seen_lower = HashSet::new();
        let mut opened = Vec::new();
        for cand in candidates.iter().take(MAX_RESUME_CANDIDATES) {
            if opened.len() >= MAX_RESUME_PARTIAL_FILES {
                break;
            }
            if cand.size < RESUME_MIN_FILE_BYTES || sanitize_rel_path(&cand.rel_path).is_err() {
                continue;
            }
            let lower_rel = cand.rel_path.to_ascii_lowercase();
            if !seen_lower.insert(lower_rel.clone()) {
                continue;
            }
            let key = compute_resume_key(&cand.rel_path, cand.size);
            let part_path = resume_dir.join(format!("{key}.part"));
            let Some((part_file, partial_len)) =
                open_verified_resume_part_unlocked(&part_path, cand.size)
            else {
                continue;
            };
            opened.push((cand.clone(), lower_rel, part_path, part_file, partial_len));
        }
        opened
    };

    let mut hints = Vec::with_capacity(opened.len());
    let mut verified: HashMap<String, VerifiedLocalResume> = HashMap::with_capacity(opened.len());

    for (cand, lower_rel, part_path, mut part_file, partial_len) in opened {
        let Ok(prefix_sha256) = hash_open_file_exact_bytes(&mut part_file, partial_len) else {
            continue;
        };
        hints.push(FileResumeHint {
            rel_path: cand.rel_path,
            offset: partial_len,
            prefix_sha256,
        });
        verified.insert(
            lower_rel,
            VerifiedLocalResume {
                total_size: cand.size,
                offset: partial_len,
                prefix_sha256,
                part_path,
                part_file,
            },
        );
    }

    Ok((hints, verified))
}

fn save_partial_for_resume(
    dest_root: &Path,
    rel_path: &str,
    total_size: u64,
    staging_file_path: &Path,
    written_bytes: u64,
) -> Result<(), FileSyncError> {
    if total_size < RESUME_MIN_FILE_BYTES || written_bytes == 0 || written_bytes >= total_size {
        return Ok(());
    }
    sanitize_rel_path(rel_path)?;
    ensure_no_reparse_or_symlink(staging_file_path)?;

    let _guard = RESUME_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let Some(resume_dir) = ensure_safe_resume_dir(dest_root, true)? else {
        return Ok(());
    };
    let key = compute_resume_key(rel_path, total_size);
    if !is_valid_resume_key(&key) {
        return Ok(());
    }
    let dest_part = resume_dir.join(format!("{key}.part"));
    ensure_no_reparse_or_symlink(&dest_part)?;

    // Never regress an existing larger valid partial file for the same key.
    if let Ok(existing_meta) = fs::symlink_metadata(&dest_part) {
        if !is_disallowed_reparse_or_symlink(&dest_part, &existing_meta)
            && existing_meta.is_file()
            && existing_meta.len() > written_bytes
            && existing_meta.len() < total_size
        {
            return Ok(());
        }
    } else {
        // Evict oldest excess so adding this file never exceeds MAX_RESUME_PARTIAL_FILES (8).
        let _ = cleanup_resume_dir_unlocked(
            dest_root,
            MAX_RESUME_PARTIAL_FILES.saturating_sub(1),
            Duration::from_secs(RESUME_TTL_SECS),
        );
        let _ = ensure_safe_resume_dir(dest_root, true)?;
    }

    let seq = NEXT_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_part = resume_dir.join(format!(".part.{}.{seq}.tmp", std::process::id()));
    ensure_no_reparse_or_symlink(&tmp_part)?;

    let move_res = match fs::rename(staging_file_path, &tmp_part) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device_error(&err) => {
            fs::copy(staging_file_path, &tmp_part)?;
            let _ = fs::remove_file(staging_file_path);
            Ok(())
        }
        Err(err) => Err(FileSyncError::Io(err)),
    };
    if let Err(err) = move_res {
        let _ = fs::remove_file(&tmp_part);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_part, &dest_part) {
        // Fallback when target exists on platforms where rename doesn't replace.
        let _ = fs::remove_file(&dest_part);
        if fs::rename(&tmp_part, &dest_part).is_err() {
            let _ = fs::remove_file(&tmp_part);
            return Err(FileSyncError::Io(err));
        }
    }

    let _ = cleanup_resume_dir_unlocked(
        dest_root,
        MAX_RESUME_PARTIAL_FILES,
        Duration::from_secs(RESUME_TTL_SECS),
    );
    Ok(())
}

fn remove_verified_resume_part(dest_root: &Path, part_path: &Path) {
    let _guard = RESUME_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(Some(resume_dir)) = ensure_safe_resume_dir(dest_root, false) else {
        return;
    };
    let is_valid_child = part_path.parent() == Some(resume_dir.as_path())
        && part_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_valid_resume_part_filename);
    if !is_valid_child {
        return;
    }
    if let Ok(meta) = fs::symlink_metadata(part_path) {
        if is_safe_non_reparse_file(part_path, &meta) {
            let _ = fs::remove_file(part_path);
        }
    }
    let _ = fs::remove_dir(&resume_dir);
}

fn remove_resume_part(dest_root: &Path, rel_path: &str, total_size: u64) {
    let _guard = RESUME_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Ok(Some(resume_dir)) = ensure_safe_resume_dir(dest_root, false) else {
        return;
    };
    let key = compute_resume_key(rel_path, total_size);
    let part_path = resume_dir.join(format!("{key}.part"));
    if let Ok(meta) = fs::symlink_metadata(&part_path) {
        if is_safe_non_reparse_file(&part_path, &meta) {
            let _ = fs::remove_file(&part_path);
        }
    }
    let _ = fs::remove_dir(&resume_dir);
}

fn build_resume_candidates(bundle: &ScannedBundle) -> Vec<FileResumeCandidate> {
    let mut candidates: Vec<FileResumeCandidate> = bundle
        .files
        .iter()
        .filter(|f| f.size >= RESUME_MIN_FILE_BYTES)
        .take(MAX_RESUME_CANDIDATES)
        .map(|f| FileResumeCandidate {
            rel_path: f.rel_path.clone(),
            size: f.size,
        })
        .collect();
    // Deterministic ordering is preserved from bundle scan.
    candidates.shrink_to_fit();
    candidates
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let base = segment.split('.').next().unwrap_or(segment).trim_end();
    WINDOWS_RESERVED_NAMES
        .iter()
        .any(|&reserved| base.eq_ignore_ascii_case(reserved))
}

/// Validates a single file or directory name against Zip-Slip, control characters,
/// illegal cross-platform characters, trailing dots/spaces, and Windows reserved device names.
pub fn validate_single_name(name: &str) -> Result<String, FileSyncError> {
    if name.is_empty() {
        return Err(FileSyncError::InvalidPath {
            path: name.to_owned(),
            reason: "empty name",
        });
    }
    if name.len() > MAX_PATH_SEGMENT_BYTES {
        return Err(FileSyncError::InvalidPath {
            path: name.chars().take(64).collect(),
            reason: "segment exceeds 255 bytes",
        });
    }
    if name == "." || name == ".." {
        return Err(FileSyncError::InvalidPath {
            path: name.to_owned(),
            reason: "dot segment disallowed",
        });
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(FileSyncError::InvalidPath {
            path: name.to_owned(),
            reason: "trailing dot or space disallowed",
        });
    }
    if name.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'
            )
    }) {
        return Err(FileSyncError::InvalidPath {
            path: name.to_owned(),
            reason: "contains forbidden or control character",
        });
    }
    if is_windows_reserved_name(name) {
        return Err(FileSyncError::InvalidPath {
            path: name.to_owned(),
            reason: "reserved Windows device name",
        });
    }
    Ok(name.to_owned())
}

/// Validates and converts a slash-separated relative path (`a/b/c.rs`) into a safe `PathBuf`.
/// Rejects empty paths, absolute paths, `\`, `..`, Windows drive prefixes (`C:`), control/NUL chars,
/// reserved Windows device names (`CON`, `NUL.txt`, `COM1`..`LPT9`), and segments > 255 bytes.
pub fn sanitize_rel_path(rel: &str) -> Result<PathBuf, FileSyncError> {
    if rel.is_empty() {
        return Err(FileSyncError::InvalidPath {
            path: rel.to_owned(),
            reason: "empty relative path",
        });
    }
    if rel.len() > MAX_REL_PATH_BYTES {
        return Err(FileSyncError::InvalidPath {
            path: rel.chars().take(64).collect(),
            reason: "relative path exceeds max length",
        });
    }
    if rel.starts_with('/') || rel.starts_with('\\') || rel.contains('\\') {
        return Err(FileSyncError::InvalidPath {
            path: rel.to_owned(),
            reason: "absolute path or backslash disallowed",
        });
    }
    if rel.contains(':') {
        return Err(FileSyncError::InvalidPath {
            path: rel.to_owned(),
            reason: "colon/drive prefix disallowed",
        });
    }
    if rel.chars().any(|c| c == '\0' || c.is_control()) {
        return Err(FileSyncError::InvalidPath {
            path: rel.to_owned(),
            reason: "control or NUL character disallowed",
        });
    }

    let mut out = PathBuf::new();
    let mut segment_count = 0usize;
    for seg in rel.split('/') {
        let valid = validate_single_name(seg)?;
        out.push(valid);
        segment_count += 1;
    }
    if segment_count == 0 {
        return Err(FileSyncError::InvalidPath {
            path: rel.to_owned(),
            reason: "no path segments",
        });
    }
    for comp in out.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(FileSyncError::InvalidPath {
                path: rel.to_owned(),
                reason: "non-normal path component",
            });
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFile {
    pub abs_path: PathBuf,
    pub rel_path: String,
    pub size: u64,
}

pub type FileSyncEntry = ScannedFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedBundle {
    pub root_name: String,
    pub is_project: bool,
    pub files: Vec<ScannedFile>,
    pub total_bytes: u64,
    pub excluded_dirs_count: u32,
}

fn disambiguate_name(base: &str, used_lower: &HashSet<String>) -> Result<String, FileSyncError> {
    if !used_lower.contains(&base.to_ascii_lowercase()) {
        return validate_single_name(base);
    }
    let (stem, ext) = match base.rfind('.') {
        Some(idx) if idx > 0 => (&base[..idx], &base[idx..]),
        _ => (base, ""),
    };
    for n in 2u32..=10_000 {
        let candidate = format!("{stem}_{n}{ext}");
        if candidate.len() <= MAX_PATH_SEGMENT_BYTES
            && !used_lower.contains(&candidate.to_ascii_lowercase())
        {
            return validate_single_name(&candidate);
        }
    }
    Err(FileSyncError::InvalidPath {
        path: base.to_owned(),
        reason: "too many duplicate filenames in selection",
    })
}

#[allow(clippy::too_many_arguments)]
fn walk_dir_iterative(
    root_dir: &Path,
    initial_rel_prefix: &str,
    smart_exclude: bool,
    path_filter: Option<&PathAllowFilter>,
    files: &mut Vec<ScannedFile>,
    seen_lower: &mut HashSet<String>,
    total_bytes: &mut u64,
    excluded_dirs_count: &mut u32,
) -> Result<(), FileSyncError> {
    let mut stack: Vec<(PathBuf, String)> = vec![(root_dir.to_path_buf(), initial_rel_prefix.to_owned())];

    while let Some((dir_path, rel_prefix)) = stack.pop() {
        let read_dir = fs::read_dir(&dir_path)?;
        let mut child_dirs: Vec<(PathBuf, String)> = Vec::new();

        for entry_res in read_dir {
            let entry = entry_res?;
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                continue;
            }
            let raw_name = entry.file_name();
            let Some(name_str) = raw_name.to_str() else {
                continue;
            };

            if file_type.is_dir() {
                let entry_path = entry.path();
                if !is_path_allowed_by_filter(&entry_path, path_filter) {
                    continue;
                }
                if is_reserved_velox_internal_name(name_str) {
                    continue;
                }
                if smart_exclude && is_excluded_project_dir(name_str) {
                    *excluded_dirs_count = excluded_dirs_count.saturating_add(1);
                    continue;
                }
                if ensure_no_reparse_or_symlink(&entry_path).is_err() {
                    continue;
                }
                let valid_seg = validate_single_name(name_str)?;
                let child_rel = if rel_prefix.is_empty() {
                    valid_seg
                } else {
                    format!("{rel_prefix}/{valid_seg}")
                };
                if child_rel.len() > MAX_REL_PATH_BYTES {
                    return Err(FileSyncError::InvalidPath {
                        path: child_rel.chars().take(64).collect(),
                        reason: "relative path exceeds max length",
                    });
                }
                child_dirs.push((entry_path, child_rel));
            } else if file_type.is_file() {
                let entry_path = entry.path();
                if !is_path_allowed_by_filter(&entry_path, path_filter) {
                    continue;
                }
                let valid_seg = validate_single_name(name_str)?;
                let rel_path = if rel_prefix.is_empty() {
                    valid_seg
                } else {
                    format!("{rel_prefix}/{valid_seg}")
                };
                sanitize_rel_path(&rel_path)?;

                let lower = rel_path.to_ascii_lowercase();
                if !seen_lower.insert(lower) {
                    return Err(FileSyncError::InvalidPath {
                        path: rel_path,
                        reason: "case-insensitive duplicate relative path",
                    });
                }

                if files.len() >= MAX_TRANSFER_FILES {
                    return Err(FileSyncError::LimitExceeded(format!(
                        "file count exceeds limit of {MAX_TRANSFER_FILES}"
                    )));
                }
                let meta = fs::symlink_metadata(&entry_path)?;
                if is_disallowed_reparse_or_symlink(&entry_path, &meta) || !meta.is_file() {
                    continue;
                }
                let size = meta.len();
                *total_bytes = total_bytes.checked_add(size).ok_or_else(|| {
                    FileSyncError::LimitExceeded("total transfer size overflow".to_owned())
                })?;
                if *total_bytes > MAX_TRANSFER_TOTAL_BYTES {
                    return Err(FileSyncError::LimitExceeded(format!(
                        "total size exceeds limit of {MAX_TRANSFER_TOTAL_BYTES} bytes"
                    )));
                }

                files.push(ScannedFile {
                    abs_path: entry_path,
                    rel_path,
                    size,
                });
            }
        }

        // Push in reverse sorted order for deterministic traversal.
        child_dirs.sort_by(|a, b| b.1.cmp(&a.1));
        stack.extend(child_dirs);
    }

    Ok(())
}

/// Scans one or more local file/directory paths into a deterministic, DoS-bounded `ScannedBundle`.
/// Symlinks are always skipped to prevent symlink-escape attacks.
pub fn scan_paths_for_transfer(
    paths: &[PathBuf],
    smart_exclude: bool,
) -> Result<ScannedBundle, FileSyncError> {
    scan_paths_for_transfer_with_filter(paths, smart_exclude, None)
}

/// Variant of [`scan_paths_for_transfer`] enforcing an optional [`PathAllowFilter`] on every
/// explicit input path (before and after `fs::canonicalize`) and on every directory/file
/// visited during traversal.
pub fn scan_paths_for_transfer_with_filter(
    paths: &[PathBuf],
    smart_exclude: bool,
    path_filter: Option<&PathAllowFilter>,
) -> Result<ScannedBundle, FileSyncError> {
    if paths.is_empty() {
        return Err(FileSyncError::InvalidPath {
            path: String::new(),
            reason: "no paths supplied for transfer",
        });
    }

    let mut files = Vec::new();
    let mut seen_lower: HashSet<String> = HashSet::new();
    let mut total_bytes = 0u64;
    let mut excluded_dirs_count = 0u32;

    if paths.len() == 1 {
        let single = &paths[0];
        if !is_path_allowed_by_filter(single, path_filter) {
            return Err(FileSyncError::InvalidPath {
                path: single.to_string_lossy().into_owned(),
                reason: "sensitive path denied",
            });
        }
        let meta = fs::symlink_metadata(single)?;
        if is_disallowed_reparse_or_symlink(single, &meta) {
            return Err(FileSyncError::InvalidPath {
                path: single.to_string_lossy().into_owned(),
                reason: "symlinks and reparse points are not allowed in transfer",
            });
        }
        let walk_root = if path_filter.is_some() {
            let canon = fs::canonicalize(single)?;
            if !is_path_allowed_by_filter(&canon, path_filter) {
                return Err(FileSyncError::InvalidPath {
                    path: single.to_string_lossy().into_owned(),
                    reason: "sensitive path denied",
                });
            }
            canonical_walk_path(&canon)
        } else {
            single.clone()
        };
        let raw_name = single
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| FileSyncError::InvalidPath {
                path: single.to_string_lossy().into_owned(),
                reason: "path has no valid UTF-8 filename",
            })?;
        let root_name = validate_single_name(raw_name)?;

        if meta.is_dir() {
            walk_dir_iterative(
                &walk_root,
                "",
                smart_exclude,
                path_filter,
                &mut files,
                &mut seen_lower,
                &mut total_bytes,
                &mut excluded_dirs_count,
            )?;
            files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
            return Ok(ScannedBundle {
                root_name,
                is_project: true,
                files,
                total_bytes,
                excluded_dirs_count,
            });
        } else if meta.is_file() {
            let size = meta.len();
            if size > MAX_TRANSFER_TOTAL_BYTES {
                return Err(FileSyncError::LimitExceeded(format!(
                    "file exceeds limit of {MAX_TRANSFER_TOTAL_BYTES} bytes"
                )));
            }
            files.push(ScannedFile {
                abs_path: single.clone(),
                rel_path: root_name.clone(),
                size,
            });
            return Ok(ScannedBundle {
                root_name,
                is_project: false,
                files,
                total_bytes: size,
                excluded_dirs_count: 0,
            });
        } else {
            return Err(FileSyncError::InvalidPath {
                path: single.to_string_lossy().into_owned(),
                reason: "unsupported special filesystem entry",
            });
        }
    }

    // Multiple files/folders selected together (e.g. Explorer Ctrl+C multi-select).
    let mut used_top_names: HashSet<String> = HashSet::new();
    let mut first_top_name: Option<String> = None;

    for path in paths {
        if !is_path_allowed_by_filter(path, path_filter) {
            return Err(FileSyncError::InvalidPath {
                path: path.to_string_lossy().into_owned(),
                reason: "sensitive path denied",
            });
        }
        let meta = fs::symlink_metadata(path)?;
        if is_disallowed_reparse_or_symlink(path, &meta) {
            continue;
        }
        let walk_root = if path_filter.is_some() {
            let canon = fs::canonicalize(path)?;
            if !is_path_allowed_by_filter(&canon, path_filter) {
                return Err(FileSyncError::InvalidPath {
                    path: path.to_string_lossy().into_owned(),
                    reason: "sensitive path denied",
                });
            }
            canonical_walk_path(&canon)
        } else {
            path.clone()
        };
        let raw_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| FileSyncError::InvalidPath {
                path: path.to_string_lossy().into_owned(),
                reason: "path has no valid UTF-8 filename",
            })?;
        let top_name = disambiguate_name(raw_name, &used_top_names)?;
        used_top_names.insert(top_name.to_ascii_lowercase());
        if first_top_name.is_none() {
            first_top_name = Some(top_name.clone());
        }

        if meta.is_dir() {
            walk_dir_iterative(
                &walk_root,
                &top_name,
                smart_exclude,
                path_filter,
                &mut files,
                &mut seen_lower,
                &mut total_bytes,
                &mut excluded_dirs_count,
            )?;
        } else if meta.is_file() {
            if files.len() >= MAX_TRANSFER_FILES {
                return Err(FileSyncError::LimitExceeded(format!(
                    "file count exceeds limit of {MAX_TRANSFER_FILES}"
                )));
            }
            let size = meta.len();
            total_bytes = total_bytes.checked_add(size).ok_or_else(|| {
                FileSyncError::LimitExceeded("total transfer size overflow".to_owned())
            })?;
            if total_bytes > MAX_TRANSFER_TOTAL_BYTES {
                return Err(FileSyncError::LimitExceeded(format!(
                    "total size exceeds limit of {MAX_TRANSFER_TOTAL_BYTES} bytes"
                )));
            }
            seen_lower.insert(top_name.to_ascii_lowercase());
            files.push(ScannedFile {
                abs_path: path.clone(),
                rel_path: top_name,
                size,
            });
        }
    }

    if files.is_empty() {
        return Err(FileSyncError::InvalidPath {
            path: String::new(),
            reason: "selection contained no regular files",
        });
    }

    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let root_name = first_top_name.unwrap_or_else(|| "velox_files".to_owned());

    Ok(ScannedBundle {
        root_name,
        is_project: false,
        files,
        total_bytes,
        excluded_dirs_count,
    })
}

fn copy_dir_recursive_no_symlinks(src: &Path, dst: &Path) -> Result<(), FileSyncError> {
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((cur_src, cur_dst)) = stack.pop() {
        ensure_no_reparse_or_symlink(&cur_src)?;
        fs::create_dir_all(&cur_dst)?;
        for entry_res in fs::read_dir(&cur_src)? {
            let entry = entry_res?;
            let child_src = entry.path();
            let meta = fs::symlink_metadata(&child_src)?;
            if is_disallowed_reparse_or_symlink(&child_src, &meta) {
                continue;
            }
            let target_child = cur_dst.join(entry.file_name());
            if meta.is_dir() {
                stack.push((child_src, target_child));
            } else if meta.is_file() {
                fs::copy(&child_src, &target_child)?;
            }
        }
    }
    Ok(())
}

fn move_path_with_fallback(src: &Path, dst: &Path) -> Result<(), FileSyncError> {
    if let Some(parent) = dst.parent() {
        ensure_no_reparse_or_symlink(parent)?;
        fs::create_dir_all(parent)?;
        ensure_no_reparse_or_symlink(parent)?;
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(rename_err) if is_cross_device_error(&rename_err) => {
            let meta = fs::symlink_metadata(src)?;
            if is_disallowed_reparse_or_symlink(src, &meta) {
                return Err(FileSyncError::InvalidPath {
                    path: src.to_string_lossy().into_owned(),
                    reason: "reparse point or symlink disallowed",
                });
            }
            if meta.is_dir() {
                copy_dir_recursive_no_symlinks(src, dst)?;
                fs::remove_dir_all(src)?;
                Ok(())
            } else if meta.is_file() {
                fs::copy(src, dst)?;
                fs::remove_file(src)?;
                Ok(())
            } else {
                Err(FileSyncError::Io(rename_err))
            }
        }
        Err(rename_err) => Err(FileSyncError::Io(rename_err)),
    }
}

/// Moves an existing file or directory at `dest_root.join(target_rel)` into
/// `<dest_root>/.velox-backups/<unix_secs>-<transfer_id>-<seq>/<target_rel>` before overwriting.
/// Rejects symlinks/NTFS reparse points on `dest_root`, its immediate parent, `.velox-backups`,
/// and the target itself. Returns `Ok(None)` if the target does not currently exist.
pub fn backup_existing_target(
    dest_root: &Path,
    target_rel: &Path,
    transfer_id: u64,
) -> Result<Option<PathBuf>, FileSyncError> {
    if let Some(first) = target_rel.components().next() {
        if let Some(s) = first.as_os_str().to_str() {
            if is_reserved_velox_internal_name(s) {
                return Err(FileSyncError::InvalidPath {
                    path: target_rel.to_string_lossy().into_owned(),
                    reason: "reserved Velox internal directory",
                });
            }
        }
    }
    if let Some(parent) = dest_root.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_no_reparse_or_symlink(parent)?;
        }
    }
    ensure_no_reparse_or_symlink(dest_root)?;
    let backups_root = dest_root.join(VELOX_BACKUPS_DIR);
    ensure_no_reparse_or_symlink(&backups_root)?;

    let target = dest_root.join(target_rel);
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if is_disallowed_reparse_or_symlink(&target, &meta) {
                return Err(FileSyncError::InvalidPath {
                    path: target.to_string_lossy().into_owned(),
                    reason: "reparse point or symlink disallowed",
                });
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(FileSyncError::Io(e)),
    }

    let unique_seq = NEXT_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let backup_session = backups_root.join(format!("{}-{transfer_id}-{unique_seq}", now_unix_secs()));
    let backup_dest = backup_session.join(target_rel);
    move_path_with_fallback(&target, &backup_dest)?;
    Ok(Some(backup_dest))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitResult {
    pub saved_paths: Vec<PathBuf>,
    pub backup_dir: Option<PathBuf>,
}

/// RAII atomic staging guard: extracts files into `<dest_root>/.velox-staging-<transfer_id>`
/// and automatically deletes the staging directory on drop unless [`Self::commit`] succeeds.
pub struct StagingCommitter {
    dest_root: PathBuf,
    staging_dir: PathBuf,
    transfer_id: u64,
    root_name: String,
    is_project: bool,
    committed: bool,
}

impl StagingCommitter {
    pub fn new(
        dest_root: &Path,
        transfer_id: u64,
        root_name: &str,
        is_project: bool,
    ) -> Result<Self, FileSyncError> {
        let valid_root = validate_single_name(root_name)?;
        if is_reserved_velox_internal_name(&valid_root) {
            return Err(FileSyncError::InvalidPath {
                path: valid_root,
                reason: "reserved Velox internal directory",
            });
        }
        if let Some(parent) = dest_root.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_no_reparse_or_symlink(parent)?;
            }
        }
        ensure_no_reparse_or_symlink(dest_root)?;
        fs::create_dir_all(dest_root)?;
        ensure_no_reparse_or_symlink(dest_root)?;
        ensure_no_reparse_or_symlink(&dest_root.join(VELOX_BACKUPS_DIR))?;

        let local_seq = NEXT_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging_dir = dest_root.join(format!(
            "{VELOX_STAGING_PREFIX}{transfer_id}-{local_seq}"
        ));
        fs::create_dir(&staging_dir)?;

        Ok(Self {
            dest_root: dest_root.to_path_buf(),
            staging_dir,
            transfer_id,
            root_name: valid_root,
            is_project,
            committed: false,
        })
    }

    pub fn staging_dir(&self) -> &Path {
        &self.staging_dir
    }

    /// Resolves and prepares the parent directories for `rel_path` inside the staging folder.
    pub fn prepare_file_path(&self, rel_path: &str) -> Result<PathBuf, FileSyncError> {
        let safe_rel = sanitize_rel_path(rel_path)?;
        if !self.is_project {
            if let Some(first) = safe_rel.components().next() {
                if let Some(s) = first.as_os_str().to_str() {
                    if is_reserved_velox_internal_name(s) {
                        return Err(FileSyncError::InvalidPath {
                            path: rel_path.to_owned(),
                            reason: "reserved Velox internal directory",
                        });
                    }
                }
            }
        }
        let full = self.staging_dir.join(&safe_rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(full)
    }

    /// Atomically commits staged files into `dest_root`, moving any pre-existing target(s)
    /// into `<dest_root>/.velox-backups/<unix_secs>-<transfer_id>-<seq>/` first.
    /// Serialized globally via `COMMIT_LOCK` and hardened against symlinks/NTFS reparse points.
    pub fn commit(mut self) -> Result<CommitResult, FileSyncError> {
        let _commit_guard = COMMIT_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        if let Some(parent) = self.dest_root.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_no_reparse_or_symlink(parent)?;
            }
        }
        ensure_no_reparse_or_symlink(&self.dest_root)?;
        ensure_no_reparse_or_symlink(&self.staging_dir)?;
        let backups_root = self.dest_root.join(VELOX_BACKUPS_DIR);
        ensure_no_reparse_or_symlink(&backups_root)?;

        let mut backup_session: Option<PathBuf> = None;
        let mut ensure_backup_session = || -> Result<PathBuf, FileSyncError> {
            if let Some(ref existing) = backup_session {
                return Ok(existing.clone());
            }
            ensure_no_reparse_or_symlink(&backups_root)?;
            let local_seq = NEXT_STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = backups_root.join(format!(
                "{}-{}-{local_seq}",
                now_unix_secs(),
                self.transfer_id
            ));
            fs::create_dir_all(&dir)?;
            ensure_no_reparse_or_symlink(&backups_root)?;
            ensure_no_reparse_or_symlink(&dir)?;
            backup_session = Some(dir.clone());
            Ok(dir)
        };

        let mut saved_paths = Vec::new();

        if self.is_project {
            let target = self.dest_root.join(&self.root_name);
            ensure_no_reparse_or_symlink(&target)?;
            if fs::symlink_metadata(&target).is_ok() {
                let bdir = ensure_backup_session()?;
                let backup_target = bdir.join(&self.root_name);
                move_path_with_fallback(&target, &backup_target)?;
            }
            move_path_with_fallback(&self.staging_dir, &target)?;
            saved_paths.push(target);
            self.committed = true;
            return Ok(CommitResult {
                saved_paths,
                backup_dir: backup_session,
            });
        }

        // Loose files or mixed multi-item selection: commit each top-level entry individually.
        let mut top_entries: Vec<String> = Vec::new();
        for entry_res in fs::read_dir(&self.staging_dir)? {
            let entry = entry_res?;
            if let Some(name) = entry.file_name().to_str() {
                top_entries.push(name.to_owned());
            }
        }
        top_entries.sort();

        for name in top_entries {
            let valid = validate_single_name(&name)?;
            let src = self.staging_dir.join(&valid);
            let dst = self.dest_root.join(&valid);
            ensure_no_reparse_or_symlink(&src)?;
            ensure_no_reparse_or_symlink(&dst)?;
            if fs::symlink_metadata(&dst).is_ok() {
                let bdir = ensure_backup_session()?;
                let backup_target = bdir.join(&valid);
                move_path_with_fallback(&dst, &backup_target)?;
            }
            move_path_with_fallback(&src, &dst)?;
            if saved_paths.len() < MAX_SAVED_PATHS_ACK {
                saved_paths.push(dst);
            }
        }

        let _ = fs::remove_dir_all(&self.staging_dir);
        self.committed = true;
        Ok(CommitResult {
            saved_paths,
            backup_dir: backup_session,
        })
    }
}

impl Drop for StagingCommitter {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_dir_all(&self.staging_dir);
        }
    }
}

// ---------------------------------------------------------------------------
// Wire Protocol Types (QUIC Bi-Stream STREAM_TAG_FILE_TRANSFER = 0x05)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileResumeCandidate {
    pub rel_path: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileResumeHint {
    pub rel_path: String,
    pub offset: u64,
    pub prefix_sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PushResumeResponse {
    Ready { hints: Vec<FileResumeHint> },
    Rejected(PushAck),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullMetaResumable {
    pub ok: bool,
    pub root_name: String,
    pub is_project: bool,
    pub total_files: u32,
    pub total_bytes: u64,
    pub excluded_dirs_count: u32,
    pub error: Option<String>,
    pub resume_candidates: Vec<FileResumeCandidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeOffer {
    pub hints: Vec<FileResumeHint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumableFileRecordHeader {
    pub rel_path: String,
    pub total_size: u64,
    pub resume_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileStreamHeader {
    PushStart {
        transfer_id: u64,
        root_name: String,
        is_project: bool,
        smart_exclude: bool,
        place_in_clipboard: bool,
        total_files: u32,
        total_bytes: u64,
        excluded_dirs_count: u32,
    },
    ListDir {
        path: String,
    },
    PullStart {
        transfer_id: u64,
        remote_path: String,
        smart_exclude: bool,
    },
    PushStartResumable {
        transfer_id: u64,
        root_name: String,
        is_project: bool,
        smart_exclude: bool,
        place_in_clipboard: bool,
        total_files: u32,
        total_bytes: u64,
        excluded_dirs_count: u32,
        resume_candidates: Vec<FileResumeCandidate>,
    },
    PullStartResumable {
        transfer_id: u64,
        remote_path: String,
        smart_exclude: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecordHeader {
    pub rel_path: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecordTrailer {
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushComplete {
    pub transfer_id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushAck {
    pub transfer_id: u64,
    pub ok: bool,
    pub saved_paths: Vec<String>,
    pub backup_dir: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDirEntry {
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListDirResp {
    pub current_path: String,
    pub parent_path: Option<String>,
    pub entries: Vec<RemoteDirEntry>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullMeta {
    pub ok: bool,
    pub root_name: String,
    pub is_project: bool,
    pub total_files: u32,
    pub total_bytes: u64,
    pub excluded_dirs_count: u32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileTransferDirection {
    Upload,
    Download,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTransferProgress {
    pub transfer_id: u64,
    pub direction: FileTransferDirection,
    pub root_name: String,
    pub current_file: String,
    pub files_done: u32,
    pub total_files: u32,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub bytes_per_sec: u64,
    pub excluded_dirs: u32,
    pub finished: bool,
    pub success: bool,
    pub saved_path: Option<String>,
    pub error: Option<String>,
}

pub type FileTransferCancelToken = Arc<AtomicBool>;
pub type ProgressCallback = Arc<dyn Fn(FileTransferProgress) + Send + Sync>;
/// Optional allow/deny filter predicate for remote browsing and pull transfers.
/// Returns `true` if `path` is allowed, `false` if access must be denied.
pub type PathAllowFilter = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedPushResult {
    pub transfer_id: u64,
    pub root_name: String,
    pub is_project: bool,
    pub place_in_clipboard: bool,
    pub files_count: u32,
    pub total_bytes: u64,
    pub excluded_dirs_count: u32,
    pub saved_paths: Vec<String>,
    pub backup_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedPullResult {
    pub transfer_id: u64,
    pub root_name: String,
    pub is_project: bool,
    pub files_count: u32,
    pub total_bytes: u64,
    pub excluded_dirs_count: u32,
    pub saved_paths: Vec<String>,
    pub backup_dir: Option<String>,
}

pub async fn write_sync_msg<W: AsyncWriteExt + Unpin, T: Serialize>(
    writer: &mut W,
    msg: &T,
) -> Result<(), FileSyncError> {
    let bytes = postcard::to_allocvec(msg).map_err(|e| FileSyncError::Protocol(e.to_string()))?;
    if bytes.is_empty() || bytes.len() > MAX_FILE_SYNC_HEADER_BYTES {
        return Err(FileSyncError::Protocol(format!(
            "sync message size {} outside 1..={MAX_FILE_SYNC_HEADER_BYTES}",
            bytes.len()
        )));
    }
    let len = u32::try_from(bytes.len())
        .map_err(|_| FileSyncError::Protocol("sync message exceeds u32".to_owned()))?;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&bytes).await?;
    Ok(())
}

pub async fn read_sync_msg<R: AsyncReadExt + Unpin, T: DeserializeOwned>(
    reader: &mut R,
) -> Result<T, FileSyncError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FILE_SYNC_HEADER_BYTES {
        return Err(FileSyncError::Protocol(format!(
            "sync frame size {len} outside 1..={MAX_FILE_SYNC_HEADER_BYTES}"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    let (msg, trailing) =
        postcard::take_from_bytes(&buf).map_err(|e| FileSyncError::Protocol(e.to_string()))?;
    if !trailing.is_empty() {
        return Err(FileSyncError::Protocol(format!(
            "unexpected {} trailing byte(s) in sync frame",
            trailing.len()
        )));
    }
    Ok(msg)
}

fn is_cancelled(cancel: &Option<FileTransferCancelToken>) -> bool {
    cancel
        .as_ref()
        .is_some_and(|tok| tok.load(Ordering::Relaxed))
}

fn compute_bps(bytes_done: u64, started: Instant) -> u64 {
    let elapsed_ms = started.elapsed().as_millis();
    if elapsed_ms == 0 {
        return 0;
    }
    let bps = (u128::from(bytes_done).saturating_mul(1000)) / elapsed_ms;
    bps.min(u128::from(u64::MAX)) as u64
}

// ---------------------------------------------------------------------------
// Pipelined Streaming Sender (spawn_blocking disk reader + QUIC writer)
// ---------------------------------------------------------------------------

enum ReadPipeEvent {
    FileStart {
        rel_path: String,
        size: u64,
        resume_offset: u64,
    },
    Chunk(Vec<u8>),
    FileEnd {
        sha256: [u8; 32],
    },
}

/// Streams all files in `bundle` over `send` as `FileRecordHeader` + raw 64 KiB chunks +
/// `FileRecordTrailer` + `PushComplete`, then finishes the send half.
pub async fn send_scanned_on_stream(
    send: &mut quinn::SendStream,
    transfer_id: u64,
    direction: FileTransferDirection,
    bundle: &ScannedBundle,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
) -> Result<(), FileSyncError> {
    send_scanned_on_stream_with_scope(
        send,
        transfer_id,
        direction,
        bundle,
        cancel,
        on_progress,
        None,
    )
    .await
}

/// Variant of [`send_scanned_on_stream`] entering an optional [`FsSecurityScope`] inside the
/// blocking disk-reader thread before opening any source file.
pub async fn send_scanned_on_stream_with_scope(
    send: &mut quinn::SendStream,
    transfer_id: u64,
    direction: FileTransferDirection,
    bundle: &ScannedBundle,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
    fs_scope: Option<Arc<dyn FsSecurityScope>>,
) -> Result<(), FileSyncError> {
    send_scanned_on_stream_inner(
        send,
        transfer_id,
        direction,
        bundle,
        cancel,
        on_progress,
        fs_scope,
        false,
        HashMap::new(),
    )
    .await
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
async fn send_scanned_on_stream_inner(
    send: &mut quinn::SendStream,
    transfer_id: u64,
    direction: FileTransferDirection,
    bundle: &ScannedBundle,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
    fs_scope: Option<Arc<dyn FsSecurityScope>>,
    resumable: bool,
    resume_hints: HashMap<String, (u64, u64, [u8; 32])>,
) -> Result<u64, FileSyncError> {
    if bundle.files.len() > MAX_TRANSFER_FILES {
        return Err(FileSyncError::LimitExceeded(format!(
            "file count exceeds limit of {MAX_TRANSFER_FILES}"
        )));
    }
    if bundle.total_bytes > MAX_TRANSFER_TOTAL_BYTES {
        return Err(FileSyncError::LimitExceeded(format!(
            "total bytes exceed limit of {MAX_TRANSFER_TOTAL_BYTES}"
        )));
    }

    let total_files = u32::try_from(bundle.files.len())
        .map_err(|_| FileSyncError::LimitExceeded("file count overflow".to_owned()))?;
    let total_bytes = bundle.total_bytes;
    let root_name = bundle.root_name.clone();
    let excluded_dirs = bundle.excluded_dirs_count;

    let files_for_reader = bundle.files.clone();
    let cancel_reader = cancel.clone();
    let (tx, mut rx) = mpsc::channel::<Result<ReadPipeEvent, FileSyncError>>(IO_PIPELINE_CAPACITY);

    let reader_task = tokio::task::spawn_blocking(move || -> Result<(), FileSyncError> {
        let _scope_guard = match enter_fs_scope(&fs_scope) {
            Ok(g) => g,
            Err(err) => {
                let msg = err.to_string();
                let _ = tx.blocking_send(Err(FileSyncError::Remote(msg)));
                return Err(err);
            }
        };
        let mut buf = vec![0u8; FILE_CHUNK_SIZE];
        let mut cumulative_sent = 0u64;
        for entry in files_for_reader {
            if is_cancelled(&cancel_reader) {
                let _ = tx.blocking_send(Err(FileSyncError::Cancelled));
                return Err(FileSyncError::Cancelled);
            }
            let meta = fs::symlink_metadata(&entry.abs_path)?;
            if is_disallowed_reparse_or_symlink(&entry.abs_path, &meta) || !meta.is_file() {
                let err = FileSyncError::InvalidPath {
                    path: entry.rel_path.clone(),
                    reason: "file became symlink, reparse point, or non-regular before read",
                };
                let _ = tx.blocking_send(Err(FileSyncError::InvalidPath {
                    path: entry.rel_path,
                    reason: "file became symlink, reparse point, or non-regular before read",
                }));
                return Err(err);
            }
            let exact_size = meta.len();
            cumulative_sent = cumulative_sent.checked_add(exact_size).ok_or_else(|| {
                FileSyncError::LimitExceeded("total transfer size overflow".to_owned())
            })?;
            if cumulative_sent > MAX_TRANSFER_TOTAL_BYTES {
                let msg = format!("total size exceeds limit of {MAX_TRANSFER_TOTAL_BYTES} bytes");
                let _ = tx.blocking_send(Err(FileSyncError::LimitExceeded(msg.clone())));
                return Err(FileSyncError::LimitExceeded(msg));
            }

            let mut file = File::open(&entry.abs_path)?;
            let mut hasher = Sha256::new();
            let mut actual_resume_offset = 0u64;

            if resumable {
                let lower_rel = entry.rel_path.to_ascii_lowercase();
                if let Some(&(expected_size, offset, expected_prefix_sha256)) =
                    resume_hints.get(&lower_rel)
                {
                    if expected_size == exact_size && offset > 0 && offset < exact_size {
                        let mut prefix_rem = offset;
                        let mut prefix_ok = true;
                        while prefix_rem > 0 {
                            if is_cancelled(&cancel_reader) {
                                let _ = tx.blocking_send(Err(FileSyncError::Cancelled));
                                return Err(FileSyncError::Cancelled);
                            }
                            let to_read = (prefix_rem as usize).min(buf.len());
                            let n = file.read(&mut buf[..to_read])?;
                            if n == 0 {
                                prefix_ok = false;
                                break;
                            }
                            hasher.update(&buf[..n]);
                            prefix_rem -= n as u64;
                        }
                        if prefix_ok {
                            let prefix_digest: [u8; 32] = hasher.clone().finalize().into();
                            if prefix_digest == expected_prefix_sha256 {
                                actual_resume_offset = offset;
                            } else {
                                file.seek(SeekFrom::Start(0))?;
                                hasher = Sha256::new();
                            }
                        } else {
                            file.seek(SeekFrom::Start(0))?;
                            hasher = Sha256::new();
                        }
                    }
                }
            }

            if tx
                .blocking_send(Ok(ReadPipeEvent::FileStart {
                    rel_path: entry.rel_path.clone(),
                    size: exact_size,
                    resume_offset: actual_resume_offset,
                }))
                .is_err()
            {
                return Ok(());
            }

            let mut remaining = exact_size - actual_resume_offset;

            while remaining > 0 {
                if is_cancelled(&cancel_reader) {
                    let _ = tx.blocking_send(Err(FileSyncError::Cancelled));
                    return Err(FileSyncError::Cancelled);
                }
                let to_read = (remaining as usize).min(buf.len());
                let n = file.read(&mut buf[..to_read])?;
                if n == 0 {
                    let err = FileSyncError::Io(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        format!("file '{}' truncated during transfer", entry.rel_path),
                    ));
                    let _ = tx.blocking_send(Err(FileSyncError::Io(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        format!("file '{}' truncated during transfer", entry.rel_path),
                    ))));
                    return Err(err);
                }
                hasher.update(&buf[..n]);
                remaining -= n as u64;
                if tx
                    .blocking_send(Ok(ReadPipeEvent::Chunk(buf[..n].to_vec())))
                    .is_err()
                {
                    return Ok(());
                }
            }

            let digest: [u8; 32] = hasher.finalize().into();
            if tx
                .blocking_send(Ok(ReadPipeEvent::FileEnd { sha256: digest }))
                .is_err()
            {
                return Ok(());
            }
        }
        Ok(())
    });

    let started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut files_done = 0u32;
    let mut bytes_done = 0u64;
    let mut wire_bytes_sent = 0u64;
    let mut current_file = String::new();

    while let Some(ev_res) = rx.recv().await {
        if is_cancelled(&cancel) {
            drop(rx);
            let _ = send.reset(0u32.into());
            let _ = reader_task.await;
            return Err(FileSyncError::Cancelled);
        }
        let ev = match ev_res {
            Ok(ev) => ev,
            Err(err) => {
                drop(rx);
                let _ = send.reset(0u32.into());
                let _ = reader_task.await;
                return Err(err);
            }
        };

        match ev {
            ReadPipeEvent::FileStart {
                rel_path,
                size,
                resume_offset,
            } => {
                current_file = rel_path.clone();
                bytes_done = bytes_done.saturating_add(resume_offset);
                if resumable {
                    write_sync_msg(
                        send,
                        &ResumableFileRecordHeader {
                            rel_path,
                            total_size: size,
                            resume_offset,
                        },
                    )
                    .await?;
                } else {
                    write_sync_msg(send, &FileRecordHeader { rel_path, size }).await?;
                }
            }
            ReadPipeEvent::Chunk(chunk) => {
                send.write_all(&chunk).await?;
                bytes_done = bytes_done.saturating_add(chunk.len() as u64);
                wire_bytes_sent = wire_bytes_sent.saturating_add(chunk.len() as u64);
                if let Some(ref cb) = on_progress {
                    if last_emit.elapsed() >= Duration::from_millis(PROGRESS_THROTTLE_MS) {
                        last_emit = Instant::now();
                        cb(FileTransferProgress {
                            transfer_id,
                            direction,
                            root_name: root_name.clone(),
                            current_file: current_file.clone(),
                            files_done,
                            total_files,
                            bytes_done,
                            total_bytes,
                            bytes_per_sec: compute_bps(wire_bytes_sent, started),
                            excluded_dirs,
                            finished: false,
                            success: false,
                            saved_path: None,
                            error: None,
                        });
                    }
                }
            }
            ReadPipeEvent::FileEnd { sha256 } => {
                write_sync_msg(send, &FileRecordTrailer { sha256 }).await?;
                files_done = files_done.saturating_add(1);
                if let Some(ref cb) = on_progress {
                    if last_emit.elapsed() >= Duration::from_millis(PROGRESS_THROTTLE_MS)
                        || files_done == total_files
                    {
                        last_emit = Instant::now();
                        cb(FileTransferProgress {
                            transfer_id,
                            direction,
                            root_name: root_name.clone(),
                            current_file: current_file.clone(),
                            files_done,
                            total_files,
                            bytes_done,
                            total_bytes,
                            bytes_per_sec: compute_bps(wire_bytes_sent, started),
                            excluded_dirs,
                            finished: false,
                            success: false,
                            saved_path: None,
                            error: None,
                        });
                    }
                }
            }
        }
    }

    reader_task
        .await
        .map_err(|e| FileSyncError::Protocol(format!("disk reader task panicked: {e}")))??;

    write_sync_msg(send, &PushComplete { transfer_id }).await?;
    send.finish()
        .map_err(|e| FileSyncError::Protocol(format!("failed to finish send stream: {e}")))?;
    Ok(wire_bytes_sent)
}

fn is_stream_eof_or_reset(err: &FileSyncError) -> bool {
    match err {
        FileSyncError::StreamRead(_) => true,
        FileSyncError::Io(io_err) => matches!(
            io_err.kind(),
            std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::ConnectionAborted
        ),
        _ => false,
    }
}

fn build_sender_resume_map(
    candidates: &[FileResumeCandidate],
    hints: Vec<FileResumeHint>,
) -> HashMap<String, (u64, u64, [u8; 32])> {
    let mut cand_sizes: HashMap<String, u64> = HashMap::with_capacity(candidates.len());
    for c in candidates {
        cand_sizes.insert(c.rel_path.to_ascii_lowercase(), c.size);
    }
    let mut map = HashMap::new();
    for hint in hints.into_iter().take(MAX_RESUME_PARTIAL_FILES) {
        let lower = hint.rel_path.to_ascii_lowercase();
        if let Some(&expected_size) = cand_sizes.get(&lower) {
            if hint.offset > 0 && hint.offset < expected_size {
                map.insert(lower, (expected_size, hint.offset, hint.prefix_sha256));
            }
        }
    }
    map
}

/// Executes a full `PushStart` / `PushStartResumable` -> file records -> `PushComplete` ->
/// `PushAck` transfer on a `0x05` QUIC bi-stream (tag byte `0x05` must already have been written).
/// Automatically uses `PushStartResumable` when any file in `bundle` is >= 256 KiB, and classic
/// `PushStart` (zero extra RTT, 100% v0.17 wire-compatible) otherwise.
#[allow(clippy::too_many_arguments)]
pub async fn send_push_stream(
    send: quinn::SendStream,
    recv: quinn::RecvStream,
    transfer_id: u64,
    bundle: &ScannedBundle,
    smart_exclude: bool,
    place_in_clipboard: bool,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
) -> Result<PushAck, FileSyncError> {
    send_push_stream_with_scope(
        send,
        recv,
        transfer_id,
        bundle,
        smart_exclude,
        place_in_clipboard,
        cancel,
        on_progress,
        None,
    )
    .await
}

/// Legacy v0.17-wire `PushStart` fallback (never emits `PushStartResumable`).
/// Callers talking to a `v0.17` peer can invoke this on a fresh `0x05` stream if
/// [`send_push_stream`] returns [`FileSyncError::ResumeHandshakeUnsupported`].
#[allow(clippy::too_many_arguments)]
pub async fn send_push_stream_legacy(
    send: quinn::SendStream,
    recv: quinn::RecvStream,
    transfer_id: u64,
    bundle: &ScannedBundle,
    smart_exclude: bool,
    place_in_clipboard: bool,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
    fs_scope: Option<Arc<dyn FsSecurityScope>>,
) -> Result<PushAck, FileSyncError> {
    send_push_stream_inner(
        send,
        recv,
        transfer_id,
        bundle,
        smart_exclude,
        place_in_clipboard,
        cancel,
        on_progress,
        fs_scope,
        false,
    )
    .await
    .map(|(ack, _)| ack)
}

/// Variant of [`send_push_stream`] entering an optional [`FsSecurityScope`] inside the disk-reader thread.
#[allow(clippy::too_many_arguments)]
pub async fn send_push_stream_with_scope(
    send: quinn::SendStream,
    recv: quinn::RecvStream,
    transfer_id: u64,
    bundle: &ScannedBundle,
    smart_exclude: bool,
    place_in_clipboard: bool,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
    fs_scope: Option<Arc<dyn FsSecurityScope>>,
) -> Result<PushAck, FileSyncError> {
    let use_resumable = bundle
        .files
        .iter()
        .any(|f| f.size >= RESUME_MIN_FILE_BYTES);
    send_push_stream_inner(
        send,
        recv,
        transfer_id,
        bundle,
        smart_exclude,
        place_in_clipboard,
        cancel,
        on_progress,
        fs_scope,
        use_resumable,
    )
    .await
    .map(|(ack, _)| ack)
}

#[allow(clippy::too_many_arguments)]
async fn send_push_stream_inner(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    transfer_id: u64,
    bundle: &ScannedBundle,
    smart_exclude: bool,
    place_in_clipboard: bool,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
    fs_scope: Option<Arc<dyn FsSecurityScope>>,
    resumable: bool,
) -> Result<(PushAck, u64), FileSyncError> {
    if transfer_id == 0 {
        return Err(FileSyncError::Protocol(
            "transfer_id must be non-zero".to_owned(),
        ));
    }
    let valid_root = validate_single_name(&bundle.root_name)?;
    let total_files = u32::try_from(bundle.files.len())
        .map_err(|_| FileSyncError::LimitExceeded("file count overflow".to_owned()))?;

    let started = Instant::now();
    let resume_hints = if resumable {
        let resume_candidates = build_resume_candidates(bundle);
        let header = FileStreamHeader::PushStartResumable {
            transfer_id,
            root_name: valid_root.clone(),
            is_project: bundle.is_project,
            smart_exclude,
            place_in_clipboard,
            total_files,
            total_bytes: bundle.total_bytes,
            excluded_dirs_count: bundle.excluded_dirs_count,
            resume_candidates: resume_candidates.clone(),
        };
        write_sync_msg(&mut send, &header).await?;

        let resp: PushResumeResponse = match read_sync_msg(&mut recv).await {
            Ok(resp) => resp,
            Err(ref err) if is_stream_eof_or_reset(err) => {
                return Err(FileSyncError::ResumeHandshakeUnsupported);
            }
            Err(err) => return Err(err),
        };
        match resp {
            PushResumeResponse::Ready { hints } => {
                build_sender_resume_map(&resume_candidates, hints)
            }
            PushResumeResponse::Rejected(ack) => {
                let err_msg = ack
                    .error
                    .unwrap_or_else(|| "remote rejected transfer".to_owned());
                if let Some(ref cb) = on_progress {
                    cb(FileTransferProgress {
                        transfer_id,
                        direction: FileTransferDirection::Upload,
                        root_name: valid_root,
                        current_file: String::new(),
                        files_done: 0,
                        total_files,
                        bytes_done: 0,
                        total_bytes: bundle.total_bytes,
                        bytes_per_sec: compute_bps(0, started),
                        excluded_dirs: bundle.excluded_dirs_count,
                        finished: true,
                        success: false,
                        saved_path: None,
                        error: Some(err_msg.clone()),
                    });
                }
                return Err(FileSyncError::Remote(err_msg));
            }
        }
    } else {
        let header = FileStreamHeader::PushStart {
            transfer_id,
            root_name: valid_root.clone(),
            is_project: bundle.is_project,
            smart_exclude,
            place_in_clipboard,
            total_files,
            total_bytes: bundle.total_bytes,
            excluded_dirs_count: bundle.excluded_dirs_count,
        };
        write_sync_msg(&mut send, &header).await?;
        HashMap::new()
    };

    let stream_res = send_scanned_on_stream_inner(
        &mut send,
        transfer_id,
        FileTransferDirection::Upload,
        bundle,
        cancel,
        on_progress.clone(),
        fs_scope,
        resumable,
        resume_hints,
    )
    .await;

    let wire_bytes_sent = match stream_res {
        Ok(wire_bytes) => wire_bytes,
        Err(send_err) => {
            // Peer may have rejected PushStart or aborted early (e.g. receive_dir unconfigured,
            // SHA-256 mismatch, invalid path) and sent a PushAck before stopping our send stream.
            if let Ok(Ok(ack)) = tokio::time::timeout(
                Duration::from_millis(500),
                read_sync_msg::<_, PushAck>(&mut recv),
            )
            .await
            {
                if ack.transfer_id == transfer_id && !ack.ok {
                    let err_msg = ack
                        .error
                        .unwrap_or_else(|| "remote rejected transfer".to_owned());
                    if let Some(ref cb) = on_progress {
                        cb(FileTransferProgress {
                            transfer_id,
                            direction: FileTransferDirection::Upload,
                            root_name: valid_root,
                            current_file: String::new(),
                            files_done: 0,
                            total_files,
                            bytes_done: 0,
                            total_bytes: bundle.total_bytes,
                            bytes_per_sec: compute_bps(0, started),
                            excluded_dirs: bundle.excluded_dirs_count,
                            finished: true,
                            success: false,
                            saved_path: None,
                            error: Some(err_msg.clone()),
                        });
                    }
                    return Err(FileSyncError::Remote(err_msg));
                }
            }
            return Err(send_err);
        }
    };

    let ack: PushAck = read_sync_msg(&mut recv).await?;
    if ack.transfer_id != transfer_id {
        return Err(FileSyncError::Protocol(format!(
            "PushAck transfer_id mismatch: expected {transfer_id}, got {}",
            ack.transfer_id
        )));
    }
    if !ack.ok {
        let err_msg = ack
            .error
            .clone()
            .unwrap_or_else(|| "remote rejected transfer".to_owned());
        if let Some(ref cb) = on_progress {
            cb(FileTransferProgress {
                transfer_id,
                direction: FileTransferDirection::Upload,
                root_name: valid_root,
                current_file: String::new(),
                files_done: total_files,
                total_files,
                bytes_done: bundle.total_bytes,
                total_bytes: bundle.total_bytes,
                bytes_per_sec: compute_bps(wire_bytes_sent, started),
                excluded_dirs: bundle.excluded_dirs_count,
                finished: true,
                success: false,
                saved_path: None,
                error: Some(err_msg.clone()),
            });
        }
        return Err(FileSyncError::Remote(err_msg));
    }

    if let Some(ref cb) = on_progress {
        cb(FileTransferProgress {
            transfer_id,
            direction: FileTransferDirection::Upload,
            root_name: valid_root,
            current_file: String::new(),
            files_done: total_files,
            total_files,
            bytes_done: bundle.total_bytes,
            total_bytes: bundle.total_bytes,
            bytes_per_sec: compute_bps(wire_bytes_sent, started),
            excluded_dirs: bundle.excluded_dirs_count,
            finished: true,
            success: true,
            saved_path: ack.saved_paths.first().cloned(),
            error: None,
        });
    }

    Ok((ack, wire_bytes_sent))
}

// ---------------------------------------------------------------------------
// Pipelined Streaming Receiver (QUIC reader + spawn_blocking SHA-256 staging writer)
// ---------------------------------------------------------------------------

enum WritePipeCmd {
    BeginFile {
        rel_path: String,
        total_size: u64,
        resume: Option<VerifiedLocalResume>,
        stale_part_path: Option<PathBuf>,
    },
    Chunk(Vec<u8>),
    FinishFile {
        expected_sha256: [u8; 32],
    },
    Commit,
}

enum CompletedResumeCleanup {
    VerifiedPath(PathBuf),
    ByRelPath { rel_path: String, total_size: u64 },
}

struct ActiveReceiveFile {
    rel_path: String,
    staging_path: PathBuf,
    total_size: u64,
    written_bytes: u64,
    file: File,
    hasher: Sha256,
    resume_part_path: Option<PathBuf>,
}

#[allow(clippy::too_many_arguments)]
async fn receive_records_into_staging(
    recv: &mut quinn::RecvStream,
    transfer_id: u64,
    root_name: &str,
    is_project: bool,
    total_files: u32,
    declared_total_bytes: u64,
    excluded_dirs_count: u32,
    dest_dir: &Path,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
    fs_scope: Option<Arc<dyn FsSecurityScope>>,
    resumable: bool,
    mut verified_hints: HashMap<String, VerifiedLocalResume>,
) -> Result<(CommitResult, u64), FileSyncError> {
    if transfer_id == 0 {
        return Err(FileSyncError::Protocol(
            "transfer_id must be non-zero".to_owned(),
        ));
    }
    let valid_root = validate_single_name(root_name)?;
    if usize::try_from(total_files).unwrap_or(usize::MAX) > MAX_TRANSFER_FILES {
        return Err(FileSyncError::LimitExceeded(format!(
            "total_files {total_files} exceeds limit {MAX_TRANSFER_FILES}"
        )));
    }
    if !is_project && total_files == 0 {
        return Err(FileSyncError::Protocol(
            "non-project transfer must contain at least 1 file".to_owned(),
        ));
    }
    if declared_total_bytes > MAX_TRANSFER_TOTAL_BYTES {
        return Err(FileSyncError::LimitExceeded(format!(
            "total_bytes {declared_total_bytes} exceeds limit {MAX_TRANSFER_TOTAL_BYTES}"
        )));
    }

    let (tx, mut rx) = mpsc::channel::<WritePipeCmd>(IO_PIPELINE_CAPACITY);
    let allow_save_partial = Arc::new(AtomicBool::new(true));
    let allow_save_partial_writer = Arc::clone(&allow_save_partial);
    let dest_owned = dest_dir.to_path_buf();
    let root_owned = valid_root.clone();

    let writer_task =
        tokio::task::spawn_blocking(move || -> Result<Option<CommitResult>, FileSyncError> {
            let _scope_guard = enter_fs_scope(&fs_scope)?;
            let committer =
                StagingCommitter::new(&dest_owned, transfer_id, &root_owned, is_project)?;
            let mut active_file: Option<ActiveReceiveFile> = None;
            let mut completed_resume_files: Vec<CompletedResumeCleanup> = Vec::new();
            let mut copy_buf = vec![0u8; FILE_CHUNK_SIZE];

            while let Some(cmd) = rx.blocking_recv() {
                match cmd {
                    WritePipeCmd::BeginFile {
                        rel_path,
                        total_size,
                        resume,
                        stale_part_path,
                    } => {
                        if active_file.is_some() {
                            return Err(FileSyncError::Protocol(
                                "unexpected BeginFile while previous file still open".to_owned(),
                            ));
                        }
                        let dest_path = committer.prepare_file_path(&rel_path)?;
                        let mut file = OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&dest_path)?;
                        let mut hasher = Sha256::new();
                        let mut written_bytes = 0u64;
                        let mut resume_part_path = stale_part_path;

                        if let Some(info) = resume {
                            let VerifiedLocalResume {
                                offset,
                                prefix_sha256,
                                part_path,
                                mut part_file,
                                ..
                            } = info;
                            if part_file.seek(SeekFrom::Start(0)).is_err() {
                                drop(part_file);
                                drop(file);
                                remove_verified_resume_part(&dest_owned, &part_path);
                                return Err(FileSyncError::Sha256Mismatch { rel_path });
                            }
                            let mut to_copy = offset;
                            while to_copy > 0 {
                                let step = (to_copy as usize).min(copy_buf.len());
                                let n = match part_file.read(&mut copy_buf[..step]) {
                                    Ok(0) | Err(_) => {
                                        drop(part_file);
                                        drop(file);
                                        remove_verified_resume_part(&dest_owned, &part_path);
                                        return Err(FileSyncError::Sha256Mismatch { rel_path });
                                    }
                                    Ok(n) => n,
                                };
                                file.write_all(&copy_buf[..n])?;
                                hasher.update(&copy_buf[..n]);
                                written_bytes += n as u64;
                                to_copy -= n as u64;
                            }
                            // Close verified `.part` handle immediately so later cleanup/rename
                            // cannot hit Windows delete-pending / sharing conflicts.
                            drop(part_file);
                            let prefix_actual: [u8; 32] = hasher.clone().finalize().into();
                            if written_bytes != offset || prefix_actual != prefix_sha256 {
                                drop(file);
                                remove_verified_resume_part(&dest_owned, &part_path);
                                return Err(FileSyncError::Sha256Mismatch { rel_path });
                            }
                            resume_part_path = Some(part_path);
                        }

                        active_file = Some(ActiveReceiveFile {
                            rel_path,
                            staging_path: dest_path,
                            total_size,
                            written_bytes,
                            file,
                            hasher,
                            resume_part_path,
                        });
                    }
                    WritePipeCmd::Chunk(bytes) => {
                        let Some(ref mut af) = active_file else {
                            return Err(FileSyncError::Protocol(
                                "received file chunk with no open file".to_owned(),
                            ));
                        };
                        af.file.write_all(&bytes)?;
                        af.hasher.update(&bytes);
                        af.written_bytes = af.written_bytes.saturating_add(bytes.len() as u64);
                    }
                    WritePipeCmd::FinishFile { expected_sha256 } => {
                        let Some(mut af) = active_file.take() else {
                            return Err(FileSyncError::Protocol(
                                "received FinishFile with no open file".to_owned(),
                            ));
                        };
                        af.file.flush()?;
                        drop(af.file);
                        let actual: [u8; 32] = af.hasher.finalize().into();
                        if af.written_bytes != af.total_size || actual != expected_sha256 {
                            if let Some(part_path) = af.resume_part_path {
                                remove_verified_resume_part(&dest_owned, &part_path);
                            } else if af.total_size >= RESUME_MIN_FILE_BYTES {
                                remove_resume_part(&dest_owned, &af.rel_path, af.total_size);
                            }
                            return Err(FileSyncError::Sha256Mismatch {
                                rel_path: af.rel_path,
                            });
                        }
                        if let Some(part_path) = af.resume_part_path {
                            completed_resume_files.push(CompletedResumeCleanup::VerifiedPath(
                                part_path,
                            ));
                        } else if af.total_size >= RESUME_MIN_FILE_BYTES {
                            completed_resume_files.push(CompletedResumeCleanup::ByRelPath {
                                rel_path: af.rel_path,
                                total_size: af.total_size,
                            });
                        }
                    }
                    WritePipeCmd::Commit => {
                        if active_file.is_some() {
                            return Err(FileSyncError::Protocol(
                                "Commit arrived while file still open".to_owned(),
                            ));
                        }
                        let res = committer.commit()?;
                        for cleanup in completed_resume_files {
                            match cleanup {
                                CompletedResumeCleanup::VerifiedPath(part_path) => {
                                    remove_verified_resume_part(&dest_owned, &part_path);
                                }
                                CompletedResumeCleanup::ByRelPath {
                                    rel_path,
                                    total_size,
                                } => {
                                    remove_resume_part(&dest_owned, &rel_path, total_size);
                                }
                            }
                        }
                        return Ok(Some(res));
                    }
                }
            }

            // Channel closed before Commit (network drop / disconnect / cancel):
            // preserve any in-progress partial file >= 256 KiB inside `.velox-resume/`.
            if allow_save_partial_writer.load(Ordering::Acquire) {
                if let Some(mut af) = active_file.take() {
                    let _ = af.file.flush();
                    drop(af.file);
                    if af.total_size >= RESUME_MIN_FILE_BYTES
                        && af.written_bytes > 0
                        && af.written_bytes < af.total_size
                    {
                        let _ = save_partial_for_resume(
                            &dest_owned,
                            &af.rel_path,
                            af.total_size,
                            &af.staging_path,
                            af.written_bytes,
                        );
                    }
                }
            }
            // Drop of `committer` cleans up staging dir automatically.
            Ok(None)
        });

    let started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut seen_lower: HashSet<String> = HashSet::new();
    let mut cumulative_bytes = 0u64;
    let mut wire_bytes_received = 0u64;
    let mut files_done = 0u32;

    let stream_loop_res: Result<(), FileSyncError> = async {
        for _ in 0..total_files {
            if is_cancelled(&cancel) {
                return Err(FileSyncError::Cancelled);
            }
            let (rel_path, total_size, resume_offset) = if resumable {
                let rec: ResumableFileRecordHeader = read_sync_msg(recv).await?;
                (rec.rel_path, rec.total_size, rec.resume_offset)
            } else {
                let rec: FileRecordHeader = read_sync_msg(recv).await?;
                (rec.rel_path, rec.size, 0u64)
            };
            sanitize_rel_path(&rel_path)?;

            let lower = rel_path.to_ascii_lowercase();
            if !seen_lower.insert(lower.clone()) {
                return Err(FileSyncError::InvalidPath {
                    path: rel_path,
                    reason: "duplicate relative path in transfer",
                });
            }

            if resume_offset > total_size || (resume_offset > 0 && resume_offset == total_size) {
                return Err(FileSyncError::Protocol(
                    "invalid resume_offset in file record header".to_owned(),
                ));
            }

            let (resume_info, stale_part_path) = if resume_offset > 0 {
                let Some(info) = verified_hints.remove(&lower) else {
                    return Err(FileSyncError::Protocol(
                        "unsolicited resume_offset from sender".to_owned(),
                    ));
                };
                if info.total_size != total_size || info.offset != resume_offset {
                    return Err(FileSyncError::Protocol(
                        "resume_offset does not match advertised hint".to_owned(),
                    ));
                }
                (Some(info), None)
            } else {
                // Drop any unused open `.part` handle immediately while retaining its verified
                // path so final Commit / Sha256Mismatch cleans up the exact `.part` file.
                let stale = verified_hints.remove(&lower).map(|info| info.part_path);
                (None, stale)
            };

            let next_cum = cumulative_bytes.checked_add(total_size).ok_or_else(|| {
                FileSyncError::LimitExceeded("cumulative transfer bytes overflow".to_owned())
            })?;
            if next_cum > MAX_TRANSFER_TOTAL_BYTES {
                return Err(FileSyncError::LimitExceeded(format!(
                    "received bytes exceed limit of {MAX_TRANSFER_TOTAL_BYTES}"
                )));
            }

            if tx
                .send(WritePipeCmd::BeginFile {
                    rel_path: rel_path.clone(),
                    total_size,
                    resume: resume_info,
                    stale_part_path,
                })
                .await
                .is_err()
            {
                return Err(FileSyncError::Protocol(
                    "staging writer terminated early".to_owned(),
                ));
            }

            cumulative_bytes += resume_offset;
            let mut remaining = total_size - resume_offset;
            let mut read_buf = vec![0u8; FILE_CHUNK_SIZE];
            while remaining > 0 {
                if is_cancelled(&cancel) {
                    return Err(FileSyncError::Cancelled);
                }
                let to_read = (remaining as usize).min(read_buf.len());
                let n = match recv.read(&mut read_buf[..to_read]).await {
                    Ok(Some(n)) => n,
                    Ok(None) => {
                        return Err(FileSyncError::StreamRead(
                            quinn::ReadExactError::FinishedEarly(0),
                        ));
                    }
                    Err(err) => {
                        return Err(FileSyncError::StreamRead(
                            quinn::ReadExactError::ReadError(err),
                        ));
                    }
                };
                if n == 0 {
                    continue;
                }
                remaining -= n as u64;
                cumulative_bytes += n as u64;
                wire_bytes_received += n as u64;

                if tx
                    .send(WritePipeCmd::Chunk(read_buf[..n].to_vec()))
                    .await
                    .is_err()
                {
                    return Err(FileSyncError::Protocol(
                        "staging writer terminated during write".to_owned(),
                    ));
                }

                if let Some(ref cb) = on_progress {
                    if last_emit.elapsed() >= Duration::from_millis(PROGRESS_THROTTLE_MS) {
                        last_emit = Instant::now();
                        cb(FileTransferProgress {
                            transfer_id,
                            direction: FileTransferDirection::Download,
                            root_name: valid_root.clone(),
                            current_file: rel_path.clone(),
                            files_done,
                            total_files,
                            bytes_done: cumulative_bytes,
                            total_bytes: declared_total_bytes.max(cumulative_bytes),
                            bytes_per_sec: compute_bps(wire_bytes_received, started),
                            excluded_dirs: excluded_dirs_count,
                            finished: false,
                            success: false,
                            saved_path: None,
                            error: None,
                        });
                    }
                }
            }

            let trailer: FileRecordTrailer = read_sync_msg(recv).await?;
            if tx
                .send(WritePipeCmd::FinishFile {
                    expected_sha256: trailer.sha256,
                })
                .await
                .is_err()
            {
                return Err(FileSyncError::Protocol(
                    "staging writer failed while verifying file".to_owned(),
                ));
            }
            files_done = files_done.saturating_add(1);

            if let Some(ref cb) = on_progress {
                if last_emit.elapsed() >= Duration::from_millis(PROGRESS_THROTTLE_MS)
                    || files_done == total_files
                {
                    last_emit = Instant::now();
                    cb(FileTransferProgress {
                        transfer_id,
                        direction: FileTransferDirection::Download,
                        root_name: valid_root.clone(),
                        current_file: rel_path,
                        files_done,
                        total_files,
                        bytes_done: cumulative_bytes,
                        total_bytes: declared_total_bytes.max(cumulative_bytes),
                        bytes_per_sec: compute_bps(wire_bytes_received, started),
                        excluded_dirs: excluded_dirs_count,
                        finished: false,
                        success: false,
                        saved_path: None,
                        error: None,
                    });
                }
            }
        }

        let complete: PushComplete = read_sync_msg(recv).await?;
        if complete.transfer_id != transfer_id {
            return Err(FileSyncError::Protocol(format!(
                "PushComplete transfer_id mismatch: expected {transfer_id}, got {}",
                complete.transfer_id
            )));
        }

        // Release any unused open `.part` handles before Commit cleans up `.velox-resume/`.
        verified_hints.clear();

        if tx.send(WritePipeCmd::Commit).await.is_err() {
            return Err(FileSyncError::Protocol(
                "staging writer failed before commit".to_owned(),
            ));
        }
        Ok(())
    }
    .await;

    // Ensure every remaining `.part` handle is closed before `writer_task` runs
    // `save_partial_for_resume` on error/cancel (prevents Windows sharing conflicts).
    drop(verified_hints);

    if let Err(ref err) = stream_loop_res {
        if matches!(
            err,
            FileSyncError::InvalidPath { .. }
                | FileSyncError::LimitExceeded(_)
                | FileSyncError::Protocol(_)
                | FileSyncError::Sha256Mismatch { .. }
        ) {
            allow_save_partial.store(false, Ordering::Release);
        }
    }

    drop(tx);
    let writer_res = writer_task
        .await
        .map_err(|e| FileSyncError::Protocol(format!("staging writer panicked: {e}")))?;

    match (stream_loop_res, writer_res) {
        (Ok(()), Ok(Some(commit))) => {
            if let Some(ref cb) = on_progress {
                cb(FileTransferProgress {
                    transfer_id,
                    direction: FileTransferDirection::Download,
                    root_name: valid_root,
                    current_file: String::new(),
                    files_done,
                    total_files,
                    bytes_done: cumulative_bytes,
                    total_bytes: declared_total_bytes.max(cumulative_bytes),
                    bytes_per_sec: compute_bps(wire_bytes_received, started),
                    excluded_dirs: excluded_dirs_count,
                    finished: true,
                    success: true,
                    saved_path: commit
                        .saved_paths
                        .first()
                        .map(|p| p.to_string_lossy().into_owned()),
                    error: None,
                });
            }
            Ok((commit, cumulative_bytes))
        }
        (Err(FileSyncError::Cancelled), _) => {
            let _ = recv.stop(0u32.into());
            if let Some(ref cb) = on_progress {
                cb(FileTransferProgress {
                    transfer_id,
                    direction: FileTransferDirection::Download,
                    root_name: valid_root,
                    current_file: String::new(),
                    files_done,
                    total_files,
                    bytes_done: cumulative_bytes,
                    total_bytes: declared_total_bytes.max(cumulative_bytes),
                    bytes_per_sec: compute_bps(wire_bytes_received, started),
                    excluded_dirs: excluded_dirs_count,
                    finished: true,
                    success: false,
                    saved_path: None,
                    error: Some(FileSyncError::Cancelled.to_string()),
                });
            }
            Err(FileSyncError::Cancelled)
        }
        // Surface specific writer errors (like Sha256Mismatch) ahead of generic channel-closed errors.
        (_, Err(writer_err)) => {
            let _ = recv.stop(0u32.into());
            if let Some(ref cb) = on_progress {
                cb(FileTransferProgress {
                    transfer_id,
                    direction: FileTransferDirection::Download,
                    root_name: valid_root,
                    current_file: String::new(),
                    files_done,
                    total_files,
                    bytes_done: cumulative_bytes,
                    total_bytes: declared_total_bytes.max(cumulative_bytes),
                    bytes_per_sec: compute_bps(wire_bytes_received, started),
                    excluded_dirs: excluded_dirs_count,
                    finished: true,
                    success: false,
                    saved_path: None,
                    error: Some(writer_err.to_string()),
                });
            }
            Err(writer_err)
        }
        (Err(stream_err), Ok(_)) => {
            let _ = recv.stop(0u32.into());
            if let Some(ref cb) = on_progress {
                cb(FileTransferProgress {
                    transfer_id,
                    direction: FileTransferDirection::Download,
                    root_name: valid_root,
                    current_file: String::new(),
                    files_done,
                    total_files,
                    bytes_done: cumulative_bytes,
                    total_bytes: declared_total_bytes.max(cumulative_bytes),
                    bytes_per_sec: compute_bps(wire_bytes_received, started),
                    excluded_dirs: excluded_dirs_count,
                    finished: true,
                    success: false,
                    saved_path: None,
                    error: Some(stream_err.to_string()),
                });
            }
            Err(stream_err)
        }
        (Ok(()), Ok(None)) => {
            let err = FileSyncError::Protocol("staging writer exited without commit".to_owned());
            let _ = recv.stop(0u32.into());
            if let Some(ref cb) = on_progress {
                cb(FileTransferProgress {
                    transfer_id,
                    direction: FileTransferDirection::Download,
                    root_name: valid_root,
                    current_file: String::new(),
                    files_done,
                    total_files,
                    bytes_done: cumulative_bytes,
                    total_bytes: declared_total_bytes.max(cumulative_bytes),
                    bytes_per_sec: compute_bps(wire_bytes_received, started),
                    excluded_dirs: excluded_dirs_count,
                    finished: true,
                    success: false,
                    saved_path: None,
                    error: Some(err.to_string()),
                });
            }
            Err(err)
        }
    }
}

/// Receives a `PushStart` stream after `FileStreamHeader` has already been decoded.
#[allow(clippy::too_many_arguments)]
pub async fn receive_push_stream_with_header(
    send: quinn::SendStream,
    recv: quinn::RecvStream,
    transfer_id: u64,
    root_name: String,
    is_project: bool,
    place_in_clipboard: bool,
    total_files: u32,
    total_bytes: u64,
    excluded_dirs_count: u32,
    dest_dir: &Path,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
) -> Result<ReceivedPushResult, FileSyncError> {
    receive_push_stream_with_header_and_scope(
        send,
        recv,
        transfer_id,
        root_name,
        is_project,
        place_in_clipboard,
        total_files,
        total_bytes,
        excluded_dirs_count,
        dest_dir,
        cancel,
        on_progress,
        None,
        false,
        HashMap::new(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn receive_push_stream_with_header_and_scope(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    transfer_id: u64,
    root_name: String,
    is_project: bool,
    place_in_clipboard: bool,
    total_files: u32,
    total_bytes: u64,
    excluded_dirs_count: u32,
    dest_dir: &Path,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
    fs_scope: Option<Arc<dyn FsSecurityScope>>,
    resumable: bool,
    verified_hints: HashMap<String, VerifiedLocalResume>,
) -> Result<ReceivedPushResult, FileSyncError> {
    match receive_records_into_staging(
        &mut recv,
        transfer_id,
        &root_name,
        is_project,
        total_files,
        total_bytes,
        excluded_dirs_count,
        dest_dir,
        cancel,
        on_progress,
        fs_scope,
        resumable,
        verified_hints,
    )
    .await
    {
        Ok((commit, actual_bytes)) => {
            let saved_paths: Vec<String> = commit
                .saved_paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let backup_dir = commit
                .backup_dir
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned());
            let ack = PushAck {
                transfer_id,
                ok: true,
                saved_paths: saved_paths.clone(),
                backup_dir: backup_dir.clone(),
                error: None,
            };
            let _ = write_sync_msg(&mut send, &ack).await;
            let _ = send.finish();
            Ok(ReceivedPushResult {
                transfer_id,
                root_name,
                is_project,
                place_in_clipboard,
                files_count: total_files,
                total_bytes: actual_bytes,
                excluded_dirs_count,
                saved_paths,
                backup_dir,
            })
        }
        Err(err) => {
            let ack = PushAck {
                transfer_id,
                ok: false,
                saved_paths: Vec::new(),
                backup_dir: None,
                error: Some(err.to_string()),
            };
            let _ = write_sync_msg(&mut send, &ack).await;
            let _ = send.finish();
            Err(err)
        }
    }
}

/// Reads `FileStreamHeader::PushStart` from an incoming `0x05` stream, verifies SHA-256 into
/// atomic staging with `.velox-backups/` protection, and replies with `PushAck`.
pub async fn receive_push_stream(
    send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    dest_dir: &Path,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
) -> Result<ReceivedPushResult, FileSyncError> {
    let header: FileStreamHeader = read_sync_msg(&mut recv).await?;
    match header {
        FileStreamHeader::PushStart {
            transfer_id,
            root_name,
            is_project,
            place_in_clipboard,
            total_files,
            total_bytes,
            excluded_dirs_count,
            ..
        } => {
            receive_push_stream_with_header(
                send,
                recv,
                transfer_id,
                root_name,
                is_project,
                place_in_clipboard,
                total_files,
                total_bytes,
                excluded_dirs_count,
                dest_dir,
                cancel,
                on_progress,
            )
            .await
        }
        FileStreamHeader::PushStartResumable {
            transfer_id,
            root_name,
            is_project,
            place_in_clipboard,
            total_files,
            total_bytes,
            excluded_dirs_count,
            resume_candidates,
            ..
        } => {
            let mut send = send;
            let dest_owned = dest_dir.to_path_buf();
            let scan_res = tokio::task::spawn_blocking(move || {
                collect_resume_hints(&dest_owned, &resume_candidates)
            })
            .await
            .map_err(|e| FileSyncError::Protocol(format!("resume scan failed: {e}")))?;
            let (hints, verified_hints) = match scan_res {
                Ok(pair) => pair,
                Err(err) => {
                    let ack = PushAck {
                        transfer_id,
                        ok: false,
                        saved_paths: Vec::new(),
                        backup_dir: None,
                        error: Some(err.to_string()),
                    };
                    let _ = write_sync_msg(&mut send, &PushResumeResponse::Rejected(ack)).await;
                    let _ = send.finish();
                    return Err(err);
                }
            };
            write_sync_msg(&mut send, &PushResumeResponse::Ready { hints }).await?;
            receive_push_stream_with_header_and_scope(
                send,
                recv,
                transfer_id,
                root_name,
                is_project,
                place_in_clipboard,
                total_files,
                total_bytes,
                excluded_dirs_count,
                dest_dir,
                cancel,
                on_progress,
                None,
                true,
                verified_hints,
            )
            .await
        }
        other => Err(FileSyncError::Protocol(format!(
            "expected PushStart header, got {other:?}"
        ))),
    }
}

/// Receives a `PullMeta` + file stream response after `PullStart` was sent on the same bi-stream.
pub async fn receive_pull_stream(
    mut recv: quinn::RecvStream,
    transfer_id: u64,
    dest_dir: &Path,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
) -> Result<ReceivedPullResult, FileSyncError> {
    let meta: PullMeta = read_sync_msg(&mut recv).await?;
    if !meta.ok {
        let err_msg = meta
            .error
            .unwrap_or_else(|| "remote pull request failed".to_owned());
        return Err(FileSyncError::Remote(err_msg));
    }

    let (commit, actual_bytes) = receive_records_into_staging(
        &mut recv,
        transfer_id,
        &meta.root_name,
        meta.is_project,
        meta.total_files,
        meta.total_bytes,
        meta.excluded_dirs_count,
        dest_dir,
        cancel,
        on_progress,
        None,
        false,
        HashMap::new(),
    )
    .await?;

    Ok(ReceivedPullResult {
        transfer_id,
        root_name: meta.root_name,
        is_project: meta.is_project,
        files_count: meta.total_files,
        total_bytes: actual_bytes,
        excluded_dirs_count: meta.excluded_dirs_count,
        saved_paths: commit
            .saved_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        backup_dir: commit
            .backup_dir
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
    })
}

/// Sends `FileStreamHeader::PullStart` (or `PullStartResumable` when local `.velox-resume/`
/// partial files exist) on a `0x05` bi-stream and downloads the resulting bundle into `dest_dir`
/// with atomic staging, SHA-256 verification, and `.velox-backups/` backup.
#[allow(clippy::too_many_arguments)]
pub async fn request_pull_stream(
    send: quinn::SendStream,
    recv: quinn::RecvStream,
    transfer_id: u64,
    remote_path: &str,
    smart_exclude: bool,
    dest_dir: &Path,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
) -> Result<ReceivedPullResult, FileSyncError> {
    let dest_check = dest_dir.to_path_buf();
    let has_partials = tokio::task::spawn_blocking(move || has_any_resume_partials(&dest_check))
        .await
        .unwrap_or(false);
    if has_partials {
        request_pull_stream_resumable(
            send,
            recv,
            transfer_id,
            remote_path,
            smart_exclude,
            dest_dir,
            cancel,
            on_progress,
        )
        .await
    } else {
        request_pull_stream_legacy(
            send,
            recv,
            transfer_id,
            remote_path,
            smart_exclude,
            dest_dir,
            cancel,
            on_progress,
        )
        .await
    }
}

/// Legacy v0.17-wire `PullStart` request (never emits `PullStartResumable`).
#[allow(clippy::too_many_arguments)]
pub async fn request_pull_stream_legacy(
    mut send: quinn::SendStream,
    recv: quinn::RecvStream,
    transfer_id: u64,
    remote_path: &str,
    smart_exclude: bool,
    dest_dir: &Path,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
) -> Result<ReceivedPullResult, FileSyncError> {
    if transfer_id == 0 {
        return Err(FileSyncError::Protocol(
            "transfer_id must be non-zero".to_owned(),
        ));
    }
    if remote_path.trim().is_empty() {
        return Err(FileSyncError::InvalidPath {
            path: remote_path.to_owned(),
            reason: "empty remote path",
        });
    }
    write_sync_msg(
        &mut send,
        &FileStreamHeader::PullStart {
            transfer_id,
            remote_path: remote_path.to_owned(),
            smart_exclude,
        },
    )
    .await?;
    send.finish()
        .map_err(|e| FileSyncError::Protocol(format!("failed to finish PullStart stream: {e}")))?;

    receive_pull_stream(recv, transfer_id, dest_dir, cancel, on_progress).await
}

/// Resumable `PullStartResumable` request: negotiates verified `.velox-resume/` prefix hashes
/// before the host transmits only the missing suffix bytes.
#[allow(clippy::too_many_arguments)]
pub async fn request_pull_stream_resumable(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    transfer_id: u64,
    remote_path: &str,
    smart_exclude: bool,
    dest_dir: &Path,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
) -> Result<ReceivedPullResult, FileSyncError> {
    if transfer_id == 0 {
        return Err(FileSyncError::Protocol(
            "transfer_id must be non-zero".to_owned(),
        ));
    }
    if remote_path.trim().is_empty() {
        return Err(FileSyncError::InvalidPath {
            path: remote_path.to_owned(),
            reason: "empty remote path",
        });
    }
    write_sync_msg(
        &mut send,
        &FileStreamHeader::PullStartResumable {
            transfer_id,
            remote_path: remote_path.to_owned(),
            smart_exclude,
        },
    )
    .await?;

    let meta: PullMetaResumable = match read_sync_msg(&mut recv).await {
        Ok(m) => m,
        Err(ref err) if is_stream_eof_or_reset(err) => {
            return Err(FileSyncError::ResumeHandshakeUnsupported);
        }
        Err(err) => return Err(err),
    };
    if !meta.ok {
        let err_msg = meta
            .error
            .unwrap_or_else(|| "remote pull request failed".to_owned());
        let _ = send.finish();
        return Err(FileSyncError::Remote(err_msg));
    }

    let dest_owned = dest_dir.to_path_buf();
    let candidates = meta.resume_candidates;
    let (hints, verified_hints) =
        tokio::task::spawn_blocking(move || collect_resume_hints(&dest_owned, &candidates))
            .await
            .map_err(|e| FileSyncError::Protocol(format!("resume scan failed: {e}")))??;

    write_sync_msg(&mut send, &ResumeOffer { hints }).await?;
    send.finish().map_err(|e| {
        FileSyncError::Protocol(format!("failed to finish PullStartResumable stream: {e}"))
    })?;

    let (commit, actual_bytes) = receive_records_into_staging(
        &mut recv,
        transfer_id,
        &meta.root_name,
        meta.is_project,
        meta.total_files,
        meta.total_bytes,
        meta.excluded_dirs_count,
        dest_dir,
        cancel,
        on_progress,
        None,
        true,
        verified_hints,
    )
    .await?;

    Ok(ReceivedPullResult {
        transfer_id,
        root_name: meta.root_name,
        is_project: meta.is_project,
        files_count: meta.total_files,
        total_bytes: actual_bytes,
        excluded_dirs_count: meta.excluded_dirs_count,
        saved_paths: commit
            .saved_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        backup_dir: commit
            .backup_dir
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
    })
}

/// Sends `FileStreamHeader::ListDir` on a `0x05` bi-stream and reads `ListDirResp`.
pub async fn request_list_dir(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    path: &str,
) -> Result<ListDirResp, FileSyncError> {
    write_sync_msg(
        &mut send,
        &FileStreamHeader::ListDir {
            path: path.to_owned(),
        },
    )
    .await?;
    send.finish()
        .map_err(|e| FileSyncError::Protocol(format!("failed to finish ListDir stream: {e}")))?;
    read_sync_msg(&mut recv).await
}

// ---------------------------------------------------------------------------
// Remote Directory Browsing & Unified Server-Side Stream Handler
// ---------------------------------------------------------------------------

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// Returns default browsable roots for desktop machines (Desktop, Documents, Downloads, Home,
/// plus available drive roots on Windows).
pub fn default_browse_roots() -> Vec<(String, PathBuf)> {
    let mut roots: Vec<(String, PathBuf)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_if_exists = |label: String, path: PathBuf| {
        if path.is_dir() {
            let key = path.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                roots.push((label, path));
            }
        }
    };

    if let Some(home) = user_home_dir() {
        push_if_exists("Desktop".to_owned(), home.join("Desktop"));
        push_if_exists("Documents".to_owned(), home.join("Documents"));
        push_if_exists("Downloads".to_owned(), home.join("Downloads"));
        push_if_exists("Home".to_owned(), home);
    }

    #[cfg(windows)]
    {
        for letter in b'A'..=b'Z' {
            let drive = format!("{}:\\", letter as char);
            let path = PathBuf::from(&drive);
            if path.is_dir() {
                push_if_exists(format!("Disco ({}:)", letter as char), path);
            }
        }
    }

    drop(push_if_exists);

    #[cfg(not(windows))]
    {
        if roots.is_empty() {
            let root = PathBuf::from("/");
            if root.is_dir() {
                roots.push(("Root".to_owned(), root));
            }
        }
    }

    roots
}

fn is_path_allowed_by_filter(path: &Path, filter: Option<&PathAllowFilter>) -> bool {
    let Some(f) = filter else {
        return true;
    };
    if !f(path) {
        return false;
    }
    #[cfg(windows)]
    if let Some(raw) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        if !f(Path::new(raw)) {
            return false;
        }
    }
    true
}

fn canonical_walk_path(canon: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(raw) = canon.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        if !raw.starts_with("UNC\\") && raw.len() < 248 {
            return PathBuf::from(raw);
        }
    }
    canon.to_path_buf()
}

fn ensure_no_reparse_or_symlink_from_root(root: &Path, target: &Path) -> Result<(), FileSyncError> {
    let root_comp_count = root.components().count();
    let mut cur = root.to_path_buf();
    ensure_no_reparse_or_symlink(&cur)?;
    for comp in target.components().skip(root_comp_count) {
        match comp {
            Component::Normal(seg) => {
                cur.push(seg);
                ensure_no_reparse_or_symlink(&cur)?;
            }
            _ => {
                return Err(FileSyncError::InvalidPath {
                    path: target.to_string_lossy().into_owned(),
                    reason: "unexpected non-normal path component",
                });
            }
        }
    }
    Ok(())
}

fn is_path_within_allowed_roots(target: &Path, allowed_roots: &[PathBuf]) -> bool {
    let Some(target_str) = target.to_str() else {
        return false;
    };
    if validate_host_browse_path_lexical(target_str).is_err() {
        return false;
    }
    let matching_roots = matching_lexical_roots(target, allowed_roots);
    if matching_roots.is_empty() {
        return false;
    }

    // Verify EVERY ancestor component from the matching allowed root down to `target` (inclusive)
    // is free of symlinks and disallowed NTFS reparse points before canonicalizing, blocking
    // intra-root junction tricks such as `D:\junc -> D:\.ssh`.
    let clean_roots: Vec<&PathBuf> = matching_roots
        .into_iter()
        .filter(|root| ensure_no_reparse_or_symlink_from_root(root, target).is_ok())
        .collect();
    if clean_roots.is_empty() {
        return false;
    }

    let Ok(canon_target) = fs::canonicalize(target) else {
        return false;
    };
    clean_roots.into_iter().any(|root| {
        fs::canonicalize(root)
            .map(|canon_root| canon_target.starts_with(&canon_root))
            .unwrap_or(false)
    })
}

fn is_os_volume_clutter_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "$recycle.bin"
            | "system volume information"
            | "pagefile.sys"
            | "hiberfil.sys"
            | "swapfile.sys"
            | "dumpstack.log.tmp"
            | "config.msi"
            | "recovery"
    )
}

fn modified_unix_secs(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn format_browse_root_label(root: &Path) -> String {
    if let Some(name) = root.file_name().and_then(|n| n.to_str()) {
        if !name.is_empty() {
            if let Some(parent_name) = root
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
            {
                if parent_name.eq_ignore_ascii_case("OneDrive") {
                    return format!("OneDrive / {name}");
                }
            }
            return name.to_owned();
        }
    }
    let mut comps = root.components();
    if let Some(Component::Prefix(prefix_comp)) = comps.next() {
        let drive_letter = match prefix_comp.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(letter),
            _ => None,
        };
        if let Some(letter) = drive_letter {
            if matches!(comps.next(), Some(Component::RootDir)) && comps.next().is_none() {
                return format!("Disco ({}:)", (letter as char).to_ascii_uppercase());
            }
        }
    }
    root.to_string_lossy().into_owned()
}

/// Lists a local directory for `FileStreamHeader::ListDir`.
/// When `path` is empty, lists standard user roots (or `allowed_roots` when restricted).
pub fn list_local_dir(path: &str, allowed_roots: Option<&[PathBuf]>) -> ListDirResp {
    list_local_dir_with_filter(path, allowed_roots, None)
}

/// Variant of [`list_local_dir`] enforcing an optional [`PathAllowFilter`] on browse roots,
/// the requested target (before and after `fs::canonicalize`), and every listed child entry.
pub fn list_local_dir_with_filter(
    path: &str,
    allowed_roots: Option<&[PathBuf]>,
    path_filter: Option<&PathAllowFilter>,
) -> ListDirResp {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        let mut entries = Vec::new();
        if let Some(roots) = allowed_roots {
            for root in roots {
                if !is_path_allowed_by_filter(root, path_filter) {
                    continue;
                }
                if let Ok(meta) = fs::symlink_metadata(root) {
                    if !is_disallowed_reparse_or_symlink(root, &meta) && meta.is_dir() {
                        if path_filter.is_some() {
                            let Ok(canon_root) = fs::canonicalize(root) else {
                                continue;
                            };
                            if !is_path_allowed_by_filter(&canon_root, path_filter) {
                                continue;
                            }
                        }
                        entries.push(RemoteDirEntry {
                            name: format_browse_root_label(root),
                            full_path: root.to_string_lossy().into_owned(),
                            is_dir: true,
                            size: 0,
                            modified_unix: modified_unix_secs(&meta),
                        });
                    }
                }
            }
        } else {
            for (label, root) in default_browse_roots() {
                if !is_path_allowed_by_filter(&root, path_filter) {
                    continue;
                }
                if path_filter.is_some() {
                    let Ok(canon_root) = fs::canonicalize(&root) else {
                        continue;
                    };
                    if !is_path_allowed_by_filter(&canon_root, path_filter) {
                        continue;
                    }
                }
                let modified_unix = fs::metadata(&root)
                    .map(|m| modified_unix_secs(&m))
                    .unwrap_or(0);
                entries.push(RemoteDirEntry {
                    name: label,
                    full_path: root.to_string_lossy().into_owned(),
                    is_dir: true,
                    size: 0,
                    modified_unix,
                });
            }
        }
        return ListDirResp {
            current_path: String::new(),
            parent_path: None,
            entries,
            error: None,
        };
    }

    let target = match validate_host_browse_path_lexical(trimmed) {
        Ok(p) => p,
        Err(err) => {
            return ListDirResp {
                current_path: trimmed.to_owned(),
                parent_path: Some(String::new()),
                entries: Vec::new(),
                error: Some(err.to_string()),
            };
        }
    };
    if !is_path_allowed_by_filter(&target, path_filter) {
        return ListDirResp {
            current_path: trimmed.to_owned(),
            parent_path: Some(String::new()),
            entries: Vec::new(),
            error: Some("access to sensitive path denied".to_owned()),
        };
    }
    if let Some(roots) = allowed_roots {
        if !is_path_within_allowed_roots(&target, roots) {
            return ListDirResp {
                current_path: trimmed.to_owned(),
                parent_path: Some(String::new()),
                entries: Vec::new(),
                error: Some("access outside allowed directory denied".to_owned()),
            };
        }
    } else if let Err(err) = ensure_no_reparse_or_symlink(&target) {
        return ListDirResp {
            current_path: trimmed.to_owned(),
            parent_path: Some(String::new()),
            entries: Vec::new(),
            error: Some(err.to_string()),
        };
    }
    let canon_target_for_filter = if path_filter.is_some() {
        let canon_target = match fs::canonicalize(&target) {
            Ok(p) => p,
            Err(err) => {
                return ListDirResp {
                    current_path: trimmed.to_owned(),
                    parent_path: Some(String::new()),
                    entries: Vec::new(),
                    error: Some(err.to_string()),
                };
            }
        };
        if !is_path_allowed_by_filter(&canon_target, path_filter) {
            return ListDirResp {
                current_path: trimmed.to_owned(),
                parent_path: Some(String::new()),
                entries: Vec::new(),
                error: Some("access to sensitive path denied".to_owned()),
            };
        }
        Some(canon_target)
    } else {
        None
    };

    let read_dir = match fs::read_dir(&target) {
        Ok(rd) => rd,
        Err(err) => {
            return ListDirResp {
                current_path: trimmed.to_owned(),
                parent_path: Some(String::new()),
                entries: Vec::new(),
                error: Some(err.to_string()),
            };
        }
    };

    let mut entries = Vec::new();
    for entry_res in read_dir {
        if entries.len() >= MAX_LIST_DIR_ENTRIES {
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let raw_name = entry.file_name();
        let Some(name) = raw_name.to_str() else {
            continue;
        };
        if name.starts_with(VELOX_STAGING_PREFIX) || is_os_volume_clutter_name(name) {
            continue;
        }
        let entry_path = entry.path();
        if !is_path_allowed_by_filter(&entry_path, path_filter) {
            continue;
        }
        if let Some(ref canon_dir) = canon_target_for_filter {
            let canon_entry = canon_dir.join(&raw_name);
            if !is_path_allowed_by_filter(&canon_entry, path_filter) {
                continue;
            }
        }
        let Ok(meta) = fs::symlink_metadata(&entry_path) else {
            continue;
        };
        if is_disallowed_reparse_or_symlink(&entry_path, &meta) {
            continue;
        }
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        entries.push(RemoteDirEntry {
            name: name.to_owned(),
            full_path: entry_path.to_string_lossy().into_owned(),
            is_dir,
            size,
            modified_unix: modified_unix_secs(&meta),
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    let parent_path = if let Some(roots) = allowed_roots {
        let at_root = fs::canonicalize(&target).ok().is_some_and(|ct| {
            roots
                .iter()
                .any(|r| fs::canonicalize(r).ok().is_some_and(|cr| cr == ct))
        });
        if at_root {
            Some(String::new())
        } else {
            target
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .or_else(|| Some(String::new()))
        }
    } else {
        match target.parent() {
            Some(p) if !p.as_os_str().is_empty() && p != target => {
                Some(p.to_string_lossy().into_owned())
            }
            _ => Some(String::new()),
        }
    };

    ListDirResp {
        current_path: target.to_string_lossy().into_owned(),
        parent_path,
        entries,
        error: None,
    }
}

/// Configuration for the unified incoming `STREAM_TAG_FILE_TRANSFER` (`0x05`) dispatcher.
#[derive(Default)]
pub struct IncomingFileSyncConfig {
    pub receive_dir: Option<PathBuf>,
    pub allow_push: bool,
    pub allow_browse_and_pull: bool,
    pub allowed_browse_roots: Option<Vec<PathBuf>>,
    pub path_filter: Option<PathAllowFilter>,
    pub cancel: Option<FileTransferCancelToken>,
    pub on_progress: Option<ProgressCallback>,
    pub on_push_received: Option<Arc<dyn Fn(ReceivedPushResult) + Send + Sync>>,
    pub fs_scope: Option<Arc<dyn FsSecurityScope>>,
}

/// Handles an incoming `STREAM_TAG_FILE_TRANSFER` (`0x05`) bi-stream end-to-end
/// (`PushStart`, `ListDir`, `PullStart`) for Windows Host, Windows Client, Android Client,
/// and Android Phone Host.
pub async fn handle_incoming_file_sync_stream(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    cfg: IncomingFileSyncConfig,
) -> Result<(), FileSyncError> {
    let header: FileStreamHeader = read_sync_msg(&mut recv).await?;
    match header {
        FileStreamHeader::PushStart {
            transfer_id,
            root_name,
            is_project,
            place_in_clipboard,
            total_files,
            total_bytes,
            excluded_dirs_count,
            ..
        } => {
            if cfg.receive_dir.is_none() || !cfg.allow_push {
                let err_msg = if cfg.receive_dir.is_none() {
                    "file receive directory not configured"
                } else {
                    "incoming file push disabled"
                };
                let ack = PushAck {
                    transfer_id,
                    ok: false,
                    saved_paths: Vec::new(),
                    backup_dir: None,
                    error: Some(err_msg.to_owned()),
                };
                let _ = write_sync_msg(&mut send, &ack).await;
                let _ = send.finish();
                return Err(FileSyncError::Remote(err_msg.to_owned()));
            }
            let Some(dest_dir) = cfg.receive_dir else {
                return Err(FileSyncError::Remote(
                    "file receive directory not configured".to_owned(),
                ));
            };

            let result = receive_push_stream_with_header_and_scope(
                send,
                recv,
                transfer_id,
                root_name,
                is_project,
                place_in_clipboard,
                total_files,
                total_bytes,
                excluded_dirs_count,
                &dest_dir,
                cfg.cancel,
                cfg.on_progress,
                cfg.fs_scope,
                false,
                HashMap::new(),
            )
            .await?;

            if let Some(cb) = cfg.on_push_received {
                cb(result);
            }
            Ok(())
        }
        FileStreamHeader::PushStartResumable {
            transfer_id,
            root_name,
            is_project,
            place_in_clipboard,
            total_files,
            total_bytes,
            excluded_dirs_count,
            resume_candidates,
            ..
        } => {
            if cfg.receive_dir.is_none() || !cfg.allow_push {
                let err_msg = if cfg.receive_dir.is_none() {
                    "file receive directory not configured"
                } else {
                    "incoming file push disabled"
                };
                let ack = PushAck {
                    transfer_id,
                    ok: false,
                    saved_paths: Vec::new(),
                    backup_dir: None,
                    error: Some(err_msg.to_owned()),
                };
                let _ = write_sync_msg(&mut send, &PushResumeResponse::Rejected(ack)).await;
                let _ = send.finish();
                return Err(FileSyncError::Remote(err_msg.to_owned()));
            }
            let Some(dest_dir) = cfg.receive_dir else {
                return Err(FileSyncError::Remote(
                    "file receive directory not configured".to_owned(),
                ));
            };

            let dest_for_scan = dest_dir.clone();
            let fs_scope_scan = cfg.fs_scope.clone();
            let scan_res = tokio::task::spawn_blocking(move || {
                let _scope_guard = enter_fs_scope(&fs_scope_scan)?;
                collect_resume_hints(&dest_for_scan, &resume_candidates)
            })
            .await
            .map_err(|e| FileSyncError::Protocol(format!("resume scan task failed: {e}")))?;
            let (hints, verified_hints) = match scan_res {
                Ok(pair) => pair,
                Err(err) => {
                    let ack = PushAck {
                        transfer_id,
                        ok: false,
                        saved_paths: Vec::new(),
                        backup_dir: None,
                        error: Some(err.to_string()),
                    };
                    let _ = write_sync_msg(&mut send, &PushResumeResponse::Rejected(ack)).await;
                    let _ = send.finish();
                    return Err(err);
                }
            };

            write_sync_msg(&mut send, &PushResumeResponse::Ready { hints }).await?;

            let result = receive_push_stream_with_header_and_scope(
                send,
                recv,
                transfer_id,
                root_name,
                is_project,
                place_in_clipboard,
                total_files,
                total_bytes,
                excluded_dirs_count,
                &dest_dir,
                cfg.cancel,
                cfg.on_progress,
                cfg.fs_scope,
                true,
                verified_hints,
            )
            .await?;

            if let Some(cb) = cfg.on_push_received {
                cb(result);
            }
            Ok(())
        }
        FileStreamHeader::ListDir { path } => {
            let resp = if !cfg.allow_browse_and_pull {
                ListDirResp {
                    current_path: path,
                    parent_path: None,
                    entries: Vec::new(),
                    error: Some("remote directory browsing disabled".to_owned()),
                }
            } else {
                let allowed = cfg.allowed_browse_roots;
                let path_filter = cfg.path_filter;
                let fs_scope = cfg.fs_scope;
                tokio::task::spawn_blocking(move || {
                    let _scope_guard = match enter_fs_scope(&fs_scope) {
                        Ok(g) => g,
                        Err(err) => {
                            return ListDirResp {
                                current_path: path,
                                parent_path: None,
                                entries: Vec::new(),
                                error: Some(err.to_string()),
                            };
                        }
                    };
                    list_local_dir_with_filter(&path, allowed.as_deref(), path_filter.as_ref())
                })
                .await
                .unwrap_or_else(|e| ListDirResp {
                    current_path: String::new(),
                    parent_path: None,
                    entries: Vec::new(),
                    error: Some(format!("list_dir task failed: {e}")),
                })
            };
            write_sync_msg(&mut send, &resp).await?;
            let _ = send.finish();
            Ok(())
        }
        FileStreamHeader::PullStart {
            transfer_id,
            remote_path,
            smart_exclude,
        } => {
            if !cfg.allow_browse_and_pull {
                let meta = PullMeta {
                    ok: false,
                    root_name: String::new(),
                    is_project: false,
                    total_files: 0,
                    total_bytes: 0,
                    excluded_dirs_count: 0,
                    error: Some("remote pull disabled".to_owned()),
                };
                write_sync_msg(&mut send, &meta).await?;
                let _ = send.finish();
                return Err(FileSyncError::Remote("remote pull disabled".to_owned()));
            }
            if transfer_id == 0 {
                let meta = PullMeta {
                    ok: false,
                    root_name: String::new(),
                    is_project: false,
                    total_files: 0,
                    total_bytes: 0,
                    excluded_dirs_count: 0,
                    error: Some("transfer_id must be non-zero".to_owned()),
                };
                write_sync_msg(&mut send, &meta).await?;
                let _ = send.finish();
                return Err(FileSyncError::Protocol(
                    "transfer_id must be non-zero".to_owned(),
                ));
            }

            let target = match validate_host_browse_path_lexical(remote_path.trim()) {
                Ok(p) => p,
                Err(err) => {
                    let meta = PullMeta {
                        ok: false,
                        root_name: String::new(),
                        is_project: false,
                        total_files: 0,
                        total_bytes: 0,
                        excluded_dirs_count: 0,
                        error: Some(err.to_string()),
                    };
                    write_sync_msg(&mut send, &meta).await?;
                    let _ = send.finish();
                    return Err(err);
                }
            };
            let allowed = cfg.allowed_browse_roots;
            let path_filter = cfg.path_filter;
            let fs_scope_scan = cfg.fs_scope.clone();
            let scan_res = tokio::task::spawn_blocking(move || -> Result<ScannedBundle, FileSyncError> {
                let _scope_guard = enter_fs_scope(&fs_scope_scan)?;
                if !is_path_allowed_by_filter(&target, path_filter.as_ref()) {
                    return Err(FileSyncError::InvalidPath {
                        path: target.to_string_lossy().into_owned(),
                        reason: "sensitive path denied",
                    });
                }
                if let Some(ref roots) = allowed {
                    if !is_path_within_allowed_roots(&target, roots) {
                        return Err(FileSyncError::InvalidPath {
                            path: target.to_string_lossy().into_owned(),
                            reason: "path outside allowed directory",
                        });
                    }
                } else {
                    ensure_no_reparse_or_symlink(&target)?;
                }
                if path_filter.is_some() {
                    let canon_target = fs::canonicalize(&target)?;
                    if !is_path_allowed_by_filter(&canon_target, path_filter.as_ref()) {
                        return Err(FileSyncError::InvalidPath {
                            path: target.to_string_lossy().into_owned(),
                            reason: "sensitive path denied",
                        });
                    }
                }
                scan_paths_for_transfer_with_filter(&[target], smart_exclude, path_filter.as_ref())
            })
            .await
            .map_err(|e| FileSyncError::Protocol(format!("scan task failed: {e}")))?;

            let bundle = match scan_res {
                Ok(b) => b,
                Err(err) => {
                    let meta = PullMeta {
                        ok: false,
                        root_name: String::new(),
                        is_project: false,
                        total_files: 0,
                        total_bytes: 0,
                        excluded_dirs_count: 0,
                        error: Some(err.to_string()),
                    };
                    write_sync_msg(&mut send, &meta).await?;
                    let _ = send.finish();
                    return Err(err);
                }
            };

            let total_files = u32::try_from(bundle.files.len())
                .map_err(|_| FileSyncError::LimitExceeded("file count overflow".to_owned()))?;
            let meta = PullMeta {
                ok: true,
                root_name: bundle.root_name.clone(),
                is_project: bundle.is_project,
                total_files,
                total_bytes: bundle.total_bytes,
                excluded_dirs_count: bundle.excluded_dirs_count,
                error: None,
            };
            write_sync_msg(&mut send, &meta).await?;

            send_scanned_on_stream_with_scope(
                &mut send,
                transfer_id,
                FileTransferDirection::Upload,
                &bundle,
                cfg.cancel,
                cfg.on_progress,
                cfg.fs_scope,
            )
            .await
        }
        FileStreamHeader::PullStartResumable {
            transfer_id,
            remote_path,
            smart_exclude,
        } => {
            let send_err_meta = |err_msg: String| PullMetaResumable {
                ok: false,
                root_name: String::new(),
                is_project: false,
                total_files: 0,
                total_bytes: 0,
                excluded_dirs_count: 0,
                error: Some(err_msg),
                resume_candidates: Vec::new(),
            };
            if !cfg.allow_browse_and_pull {
                write_sync_msg(&mut send, &send_err_meta("remote pull disabled".to_owned())).await?;
                let _ = send.finish();
                return Err(FileSyncError::Remote("remote pull disabled".to_owned()));
            }
            if transfer_id == 0 {
                write_sync_msg(
                    &mut send,
                    &send_err_meta("transfer_id must be non-zero".to_owned()),
                )
                .await?;
                let _ = send.finish();
                return Err(FileSyncError::Protocol(
                    "transfer_id must be non-zero".to_owned(),
                ));
            }

            let target = match validate_host_browse_path_lexical(remote_path.trim()) {
                Ok(p) => p,
                Err(err) => {
                    write_sync_msg(&mut send, &send_err_meta(err.to_string())).await?;
                    let _ = send.finish();
                    return Err(err);
                }
            };
            let allowed = cfg.allowed_browse_roots;
            let path_filter = cfg.path_filter;
            let fs_scope_scan = cfg.fs_scope.clone();
            let scan_res = tokio::task::spawn_blocking(move || -> Result<ScannedBundle, FileSyncError> {
                let _scope_guard = enter_fs_scope(&fs_scope_scan)?;
                if !is_path_allowed_by_filter(&target, path_filter.as_ref()) {
                    return Err(FileSyncError::InvalidPath {
                        path: target.to_string_lossy().into_owned(),
                        reason: "sensitive path denied",
                    });
                }
                if let Some(ref roots) = allowed {
                    if !is_path_within_allowed_roots(&target, roots) {
                        return Err(FileSyncError::InvalidPath {
                            path: target.to_string_lossy().into_owned(),
                            reason: "path outside allowed directory",
                        });
                    }
                } else {
                    ensure_no_reparse_or_symlink(&target)?;
                }
                if path_filter.is_some() {
                    let canon_target = fs::canonicalize(&target)?;
                    if !is_path_allowed_by_filter(&canon_target, path_filter.as_ref()) {
                        return Err(FileSyncError::InvalidPath {
                            path: target.to_string_lossy().into_owned(),
                            reason: "sensitive path denied",
                        });
                    }
                }
                scan_paths_for_transfer_with_filter(&[target], smart_exclude, path_filter.as_ref())
            })
            .await
            .map_err(|e| FileSyncError::Protocol(format!("scan task failed: {e}")))?;

            let bundle = match scan_res {
                Ok(b) => b,
                Err(err) => {
                    write_sync_msg(&mut send, &send_err_meta(err.to_string())).await?;
                    let _ = send.finish();
                    return Err(err);
                }
            };

            let total_files = u32::try_from(bundle.files.len())
                .map_err(|_| FileSyncError::LimitExceeded("file count overflow".to_owned()))?;
            let resume_candidates = build_resume_candidates(&bundle);
            let meta = PullMetaResumable {
                ok: true,
                root_name: bundle.root_name.clone(),
                is_project: bundle.is_project,
                total_files,
                total_bytes: bundle.total_bytes,
                excluded_dirs_count: bundle.excluded_dirs_count,
                error: None,
                resume_candidates: resume_candidates.clone(),
            };
            write_sync_msg(&mut send, &meta).await?;

            let offer: ResumeOffer = read_sync_msg(&mut recv).await?;
            let resume_map = build_sender_resume_map(&resume_candidates, offer.hints);

            send_scanned_on_stream_inner(
                &mut send,
                transfer_id,
                FileTransferDirection::Upload,
                &bundle,
                cfg.cancel,
                cfg.on_progress,
                cfg.fs_scope,
                true,
                resume_map,
            )
            .await
            .map(|_| ())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "velox_file_sync_test_{label}_{}_{}",
            std::process::id(),
            generate_transfer_id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn smart_exclude_skips_build_caches_and_preserves_git_agent_env_graph() {
        for excluded in [
            "node_modules",
            "NODE_MODULES",
            "target",
            "dist",
            "build",
            ".next",
            ".nuxt",
            ".svelte-kit",
            "__pycache__",
            ".venv",
            "venv",
            ".pytest_cache",
            ".gradle",
            ".cxx",
            ".terraform",
            ".dart_tool",
            ".ag-sync-backups",
            ".velox-backups",
            ".mypy_cache",
            ".ruff_cache",
            ".turbo",
            ".parcel-cache",
            ".cache",
            ".velox-staging-42",
        ] {
            assert!(
                is_excluded_project_dir(excluded),
                "expected '{excluded}' to be excluded"
            );
        }

        for kept in [
            ".git",
            ".agent",
            "src",
            "crates",
            "bin",
            "assets",
            "data",
            ".github",
        ] {
            assert!(
                !is_excluded_project_dir(kept),
                "expected '{kept}' to be preserved"
            );
        }

        let root = unique_temp_dir("smart_exclude");
        let proj = root.join("MyProject");
        fs::create_dir_all(proj.join("src")).expect("src");
        fs::create_dir_all(proj.join(".git")).expect(".git");
        fs::create_dir_all(proj.join(".agent/rules")).expect(".agent");
        fs::create_dir_all(proj.join("node_modules/left-pad")).expect("node_modules");
        fs::create_dir_all(proj.join("target/debug")).expect("target");
        fs::create_dir_all(proj.join("client-android/.gradle/cache")).expect(".gradle");

        fs::write(proj.join("src/main.rs"), b"fn main() {}").expect("main.rs");
        fs::write(proj.join(".git/HEAD"), b"ref: refs/heads/main\n").expect("HEAD");
        fs::write(proj.join(".agent/rules/protocollo.md"), b"# Rules").expect("rules");
        fs::write(proj.join(".env"), b"SECRET=1").expect(".env");
        fs::write(proj.join(".env.local"), b"LOCAL=2").expect(".env.local");
        fs::write(proj.join("PROJECT_GRAPH.md"), b"# Graph").expect("graph");
        fs::write(proj.join("GEMINI.md"), b"# Gemini").expect("gemini");
        fs::write(proj.join("AGENTS.md"), b"# Agents").expect("agents");
        fs::write(proj.join("credentials.json"), b"{}").expect("creds");
        fs::write(proj.join("app.sqlite3"), b"SQLite").expect("sqlite");
        fs::write(proj.join("node_modules/left-pad/index.js"), b"module.exports=1").expect("nm");
        fs::write(proj.join("target/debug/app.exe"), b"MZ").expect("target exe");
        fs::write(proj.join("client-android/.gradle/cache/x.bin"), b"00").expect("gradle");

        let bundle = scan_paths_for_transfer(std::slice::from_ref(&proj), true)
            .expect("scan smart_exclude");
        assert!(bundle.is_project);
        assert_eq!(bundle.root_name, "MyProject");
        assert_eq!(bundle.excluded_dirs_count, 3);

        let rels: HashSet<&str> = bundle.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert!(rels.contains("src/main.rs"));
        assert!(rels.contains(".git/HEAD"));
        assert!(rels.contains(".agent/rules/protocollo.md"));
        assert!(rels.contains(".env"));
        assert!(rels.contains(".env.local"));
        assert!(rels.contains("PROJECT_GRAPH.md"));
        assert!(rels.contains("GEMINI.md"));
        assert!(rels.contains("AGENTS.md"));
        assert!(rels.contains("credentials.json"));
        assert!(rels.contains("app.sqlite3"));

        assert!(!rels.iter().any(|p| p.contains("node_modules")));
        assert!(!rels.iter().any(|p| p.contains("target")));
        assert!(!rels.iter().any(|p| p.contains(".gradle")));

        // With smart_exclude = false, excluded build dirs are included.
        let full_bundle = scan_paths_for_transfer(&[proj], false).expect("scan full");
        assert_eq!(full_bundle.excluded_dirs_count, 0);
        assert!(full_bundle
            .files
            .iter()
            .any(|f| f.rel_path == "node_modules/left-pad/index.js"));
        assert!(full_bundle
            .files
            .iter()
            .any(|f| f.rel_path == "target/debug/app.exe"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn path_hardening_rejects_traversal_reserved_names_and_bad_chars() {
        for valid in [
            "README.md",
            "src/main.rs",
            ".git/HEAD",
            ".agent/rules/protocollo-rigido.md",
            ".env",
            ".env.production",
            "dir/sub/file.tar.gz",
            "..hidden",
        ] {
            assert!(
                sanitize_rel_path(valid).is_ok(),
                "expected '{valid}' to be accepted"
            );
        }

        let long_seg = "a".repeat(MAX_PATH_SEGMENT_BYTES + 1);
        for invalid in [
            "",
            "/etc/passwd",
            "\\Windows\\System32",
            "a\\b.txt",
            "../escape",
            "a/../b",
            "a/./b",
            ".",
            "..",
            "a//b",
            "a/",
            "C:/Windows/win.ini",
            "file.txt:stream",
            "foo\0bar",
            "foo\nbar",
            "CON",
            "con",
            "PRN.txt",
            "AUX",
            "NUL.txt",
            "COM1",
            "com9.log",
            "LPT1.tar.gz",
            "LPT9",
            "trailing_dot.",
            "trailing_space ",
            "bad*name.txt",
            "bad?name.txt",
            long_seg.as_str(),
        ] {
            assert!(
                sanitize_rel_path(invalid).is_err(),
                "expected '{invalid}' to be rejected"
            );
        }
    }

    #[test]
    fn staging_committer_backs_up_existing_target_and_cleans_up_on_drop() {
        let root = unique_temp_dir("staging_backup");

        // 1. Pre-existing project folder gets moved into .velox-backups/<ts>-<id>/App before replacement.
        let existing_proj = root.join("App");
        fs::create_dir_all(&existing_proj).expect("existing app");
        fs::write(existing_proj.join("old.txt"), b"old version").expect("old.txt");

        let transfer_id = 777;
        let committer = StagingCommitter::new(&root, transfer_id, "App", true).expect("committer");
        let staged_file = committer.prepare_file_path("src/new.rs").expect("prepare");
        fs::write(&staged_file, b"fn fresh() {}").expect("write staged");
        let commit = committer.commit().expect("commit");

        assert_eq!(commit.saved_paths, vec![root.join("App")]);
        assert!(root.join("App/src/new.rs").is_file());
        assert!(!root.join("App/old.txt").exists());

        let backup_dir = commit.backup_dir.expect("backup dir created");
        assert!(backup_dir.starts_with(root.join(VELOX_BACKUPS_DIR)));
        assert_eq!(
            fs::read(backup_dir.join("App/old.txt")).expect("backed up file"),
            b"old version"
        );
        // No leftover staging directories.
        for entry in fs::read_dir(&root).expect("read root") {
            let name = entry.expect("entry").file_name().to_string_lossy().into_owned();
            assert!(
                !name.starts_with(VELOX_STAGING_PREFIX),
                "unexpected leftover staging dir {name}"
            );
        }

        // Reserved Velox internal dirs (.velox-backups / .velox-staging-*) must be rejected.
        assert!(StagingCommitter::new(&root, 900, VELOX_BACKUPS_DIR, true).is_err());
        assert!(StagingCommitter::new(&root, 901, ".velox-staging-evil", true).is_err());
        let loose_guard = StagingCommitter::new(&root, 902, "files", false).expect("loose");
        assert!(loose_guard.prepare_file_path(".velox-backups/x").is_err());
        assert!(loose_guard.prepare_file_path(".velox-staging-1/x").is_err());
        drop(loose_guard);

        // Concurrent StagingCommitters with the exact same transfer_id get distinct staging dirs.
        let c1 = StagingCommitter::new(&root, 999, "A", true).expect("c1");
        let c2 = StagingCommitter::new(&root, 999, "B", true).expect("c2");
        assert_ne!(c1.staging_dir(), c2.staging_dir());
        drop(c1);
        drop(c2);

        // 2. Dropped uncommitted StagingCommitter deletes staging directory cleanly.
        let aborted_id = 888;
        let staging_path = {
            let aborted =
                StagingCommitter::new(&root, aborted_id, "BrokenProj", true).expect("aborted");
            let p = aborted.prepare_file_path("bad.bin").expect("prepare bad");
            fs::write(&p, b"corrupt").expect("write bad");
            assert!(aborted.staging_dir().exists());
            aborted.staging_dir().to_path_buf()
        };
        assert!(
            !staging_path.exists(),
            "staging dir must be cleaned up on Drop"
        );
        assert!(!root.join("BrokenProj").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn backup_existing_target_preserves_existing_file_and_ignores_missing() {
        let root = unique_temp_dir("backup_helper");
        assert!(backup_existing_target(&root, Path::new("missing.txt"), 10)
            .expect("missing")
            .is_none());

        fs::write(root.join("notes.txt"), b"v1").expect("write v1");
        let backed = backup_existing_target(&root, Path::new("notes.txt"), 11)
            .expect("backup")
            .expect("some backup path");
        assert!(!root.join("notes.txt").exists());
        assert_eq!(fs::read(&backed).expect("read backup"), b"v1");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_local_dir_enforces_allowed_roots_and_sorts_dirs_first() {
        let root = unique_temp_dir("list_dir");
        let allowed = root.join("Shared");
        let secret = root.join("Secret");
        fs::create_dir_all(allowed.join("z_folder")).expect("z_folder");
        fs::create_dir_all(allowed.join("a_folder")).expect("a_folder");
        fs::create_dir_all(&secret).expect("secret");
        fs::write(allowed.join("b_file.txt"), b"hello").expect("b_file");
        fs::write(secret.join("key.der"), b"private").expect("key");

        let roots_resp = list_local_dir("", Some(std::slice::from_ref(&allowed)));
        assert!(roots_resp.error.is_none());
        assert_eq!(roots_resp.entries.len(), 1);
        assert_eq!(roots_resp.entries[0].name, "Shared");

        let listing = list_local_dir(
            &allowed.to_string_lossy(),
            Some(std::slice::from_ref(&allowed)),
        );
        assert!(listing.error.is_none());
        assert_eq!(listing.parent_path.as_deref(), Some(""));
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["a_folder", "z_folder", "b_file.txt"]);
        assert!(listing.entries[0].is_dir);
        assert!(!listing.entries[2].is_dir);
        assert_eq!(listing.entries[2].size, 5);

        // Accessing sibling directory outside allowed_roots must be denied.
        let denied = list_local_dir(
            &secret.to_string_lossy(),
            Some(std::slice::from_ref(&allowed)),
        );
        assert!(denied.error.is_some());
        assert!(denied.entries.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lexical_host_path_validation_blocks_unc_device_verbatim_drive_relative_and_traversal() {
        for bad in [
            "",
            r"\\attacker\share\x",
            r"\\192.168.1.99\c$\secret",
            "//attacker/share/x",
            r"\\.\pipe\foo",
            r"\\.\PhysicalDrive0",
            r"\\?\GLOBALROOT\x",
            r"\\?\C:\Windows\System32",
            "C:relative",
            r"C:foo\bar",
            r"C:\Users\..\..\Windows",
            r"C:\Users\Alice\.\Desktop",
            r"C:\Users\Alice\file.txt:hidden_ads",
            "relative/path",
            "C:\\Users\\bad\0null",
            "C:\\Users\\bad\nnewline",
        ] {
            assert!(
                validate_host_browse_path_lexical(bad).is_err(),
                "expected malicious host path {bad:?} to be rejected lexically"
            );
            // Also verify `list_local_dir` rejects immediately without touching filesystem.
            let resp = list_local_dir(bad, None);
            if !bad.is_empty() {
                assert!(
                    resp.error.is_some(),
                    "expected list_local_dir to reject {bad:?}"
                );
            }
        }

        // Verify lexical allowed_roots check catches sibling prefix confusion (`C:\SharedEvil` vs `C:\Shared`).
        #[cfg(windows)]
        {
            assert!(validate_host_browse_path_lexical(r"C:\Users\Alice\Desktop").is_ok());
            assert!(is_lexically_within_allowed_roots(
                Path::new(r"C:\Shared\Sub\file.txt"),
                &[PathBuf::from(r"C:\Shared")]
            ));
            assert!(!is_lexically_within_allowed_roots(
                Path::new(r"C:\SharedEvil\file.txt"),
                &[PathBuf::from(r"C:\Shared")]
            ));
        }
        #[cfg(not(windows))]
        {
            assert!(validate_host_browse_path_lexical("/storage/emulated/0/Download").is_ok());
            assert!(is_lexically_within_allowed_roots(
                Path::new("/tmp/Shared/sub"),
                &[PathBuf::from("/tmp/Shared")]
            ));
            assert!(!is_lexically_within_allowed_roots(
                Path::new("/tmp/SharedEvil/sub"),
                &[PathBuf::from("/tmp/Shared")]
            ));
        }
    }

    #[test]
    fn move_path_with_fallback_only_copies_on_cross_device_and_preserves_src_on_other_errors() {
        #[cfg(windows)]
        let exdev_code = 17;
        #[cfg(unix)]
        let exdev_code = 18;
        #[cfg(any(windows, unix))]
        assert!(is_cross_device_error(&std::io::Error::from_raw_os_error(
            exdev_code
        )));
        assert!(!is_cross_device_error(&std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied"
        )));
        assert!(!is_cross_device_error(&std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "exists"
        )));

        // When `fs::rename` fails for a non-EXDEV reason (e.g. target is an existing non-empty dir),
        // `move_path_with_fallback` must return an error and keep BOTH `src` and `dst` untouched.
        let root = unique_temp_dir("move_non_exdev");
        let src = root.join("src_dir");
        let dst = root.join("dst_dir");
        fs::create_dir_all(&src).expect("src");
        fs::create_dir_all(&dst).expect("dst");
        fs::write(src.join("keep_src.txt"), b"src_data").expect("write src");
        fs::write(dst.join("keep_dst.txt"), b"dst_data").expect("write dst");

        let res = move_path_with_fallback(&src, &dst);
        assert!(res.is_err(), "rename onto non-empty dir must fail");
        assert_eq!(
            fs::read(src.join("keep_src.txt")).expect("src preserved"),
            b"src_data"
        );
        assert_eq!(
            fs::read(dst.join("keep_dst.txt")).expect("dst preserved"),
            b"dst_data"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reparse_point_or_junction_rejected_by_staging_committer_and_backup() {
        let root = unique_temp_dir("reparse_guard");
        let real_target = root.join("real_target");
        let link_dir = root.join("junction_dest");
        fs::create_dir_all(&real_target).expect("real target");

        #[cfg(windows)]
        let created_link = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_dir.to_string_lossy(),
                &real_target.to_string_lossy(),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        #[cfg(unix)]
        let created_link = std::os::unix::fs::symlink(&real_target, &link_dir).is_ok();

        #[cfg(not(any(windows, unix)))]
        let created_link = false;

        assert!(created_link, "test must create junction/symlink to verify guard");
        assert!(ensure_no_reparse_or_symlink(&link_dir).is_err());
        assert!(StagingCommitter::new(&link_dir, 500, "App", true).is_err());
        assert!(backup_existing_target(&root, Path::new("junction_dest"), 501).is_err());

        // A junction placed at `<dest_root>/.velox-backups` must also be rejected!
        let clean_dest = root.join("clean_dest");
        fs::create_dir_all(&clean_dest).expect("clean_dest");
        let fake_backups = clean_dest.join(VELOX_BACKUPS_DIR);
        #[cfg(windows)]
        let created_b_link = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &fake_backups.to_string_lossy(),
                &real_target.to_string_lossy(),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        #[cfg(unix)]
        let created_b_link = std::os::unix::fs::symlink(&real_target, &fake_backups).is_ok();
        #[cfg(not(any(windows, unix)))]
        let created_b_link = false;

        assert!(created_b_link, "test must create .velox-backups junction");
        assert!(StagingCommitter::new(&clean_dest, 502, "App", true).is_err());

        // Cleanup junctions safely (rmdir on Windows removes junction without touching target).
        #[cfg(windows)]
        {
            let _ = fs::remove_dir(&link_dir);
            let _ = fs::remove_dir(&fake_backups);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn windows_reparse_tag_whitelist_allows_cloud_and_blocks_symlinks_and_junctions() {
        // Cloud Files API family: IO_REPARSE_TAG_CLOUD (0x9000_001A) .. IO_REPARSE_TAG_CLOUD_F (0x9000_F01A)
        for nibble in 0u32..=0xF {
            let tag = 0x9000_001A | (nibble << 12);
            assert!(
                is_allowed_windows_reparse_tag(tag),
                "expected Cloud Files tag {tag:#010X} to be allowed"
            );
        }

        // Legacy OneDrive & WOF compact/overlay
        assert!(is_allowed_windows_reparse_tag(0x8000_0021)); // IO_REPARSE_TAG_ONEDRIVE
        assert!(is_allowed_windows_reparse_tag(0x8000_0017)); // IO_REPARSE_TAG_WOF

        // Disallowed tags: symlinks, junctions/mount points, AppExecLink, WSL symlinks, zero, unknown
        for blocked in [
            0x0000_0000u32, // invalid/zero
            0xA000_000C,    // IO_REPARSE_TAG_SYMLINK
            0xA000_0003,    // IO_REPARSE_TAG_MOUNT_POINT (NTFS junction)
            0x8000_001B,    // IO_REPARSE_TAG_APPEXECLINK
            0xA000_001D,    // IO_REPARSE_TAG_LX_SYMLINK
            0xA000_0010,    // IO_REPARSE_TAG_WCI_LINK
            0x9000_001B,    // adjacent unknown tag (low byte mismatch)
            0x9001_001A,    // adjacent unknown tag (bit 16 set)
            0xB000_001A,    // name-surrogate bit set on cloud tag
            0xFFFF_FFFF,    // unknown
        ] {
            assert!(
                !is_allowed_windows_reparse_tag(blocked),
                "expected tag {blocked:#010X} to be rejected fail-closed"
            );
        }

        // Verify live Win32 `FindFirstFileW` reparse-tag query + trailing slash normalization
        // against a real NTFS junction (IO_REPARSE_TAG_MOUNT_POINT = 0xA000_0003).
        #[cfg(windows)]
        {
            let root = unique_temp_dir("win_reparse_ffi");
            let real_dir = root.join("real_dir");
            let junction_dir = root.join("junction_dir");
            fs::create_dir_all(&real_dir).expect("real_dir");

            let created = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &junction_dir.to_string_lossy(),
                    &real_dir.to_string_lossy(),
                ])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(created, "must create NTFS junction for FFI test");

            // Normal directory has no reparse point -> query returns None and is allowed.
            assert_eq!(win_reparse::query_reparse_tag(&real_dir), None);
            let real_meta = fs::symlink_metadata(&real_dir).expect("real meta");
            assert!(!is_disallowed_reparse_or_symlink(&real_dir, &real_meta));

            // NTFS junction returns IO_REPARSE_TAG_MOUNT_POINT both with and without trailing `\`.
            assert_eq!(
                win_reparse::query_reparse_tag(&junction_dir),
                Some(0xA000_0003)
            );
            let with_trailing_slash = PathBuf::from(format!("{}\\", junction_dir.display()));
            assert_eq!(
                win_reparse::query_reparse_tag(&with_trailing_slash),
                Some(0xA000_0003)
            );
            let junc_meta = fs::symlink_metadata(&junction_dir).expect("junction meta");
            assert!(is_disallowed_reparse_or_symlink(&junction_dir, &junc_meta));

            // Non-existent path or wildcard path must fail closed (None).
            assert_eq!(win_reparse::query_reparse_tag(&root.join("missing")), None);
            assert_eq!(
                win_reparse::query_reparse_tag(Path::new(&format!("{}\\*", root.display()))),
                None
            );

            // Trailing slash normalization preserves drive root (`C:\`) and strips dir slash.
            let drive_wide = win_reparse::normalize_find_first_wide(Path::new(r"C:\"))
                .expect("drive wide");
            assert_eq!(drive_wide, vec![b'C' as u16, b':' as u16, b'\\' as u16, 0]);
            let dir_wide = win_reparse::normalize_find_first_wide(Path::new(
                r"C:\Users\Foo\OneDrive\Desktop\",
            ))
            .expect("dir wide");
            let expected: Vec<u16> = r"C:\Users\Foo\OneDrive\Desktop"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            assert_eq!(dir_wide, expected);

            let _ = fs::remove_dir(&junction_dir);
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn validate_and_browse_windows_drive_root_allowed_roots() {
        #[cfg(windows)]
        {
            // 1. Lexical validation & containment for Windows drive root `D:\`.
            assert_eq!(
                validate_host_browse_path_lexical(r"D:\").expect("D:\\ valid"),
                PathBuf::from(r"D:\")
            );
            assert_eq!(
                validate_host_browse_path_lexical(r"D:\Progetti").expect("D:\\Progetti valid"),
                PathBuf::from(r"D:\Progetti")
            );
            assert_eq!(
                validate_host_browse_path_lexical(r"D:\Progetti\foo.txt")
                    .expect("D:\\Progetti\\foo.txt valid"),
                PathBuf::from(r"D:\Progetti\foo.txt")
            );
            assert!(validate_host_browse_path_lexical("D:").is_err());
            assert!(validate_host_browse_path_lexical(r"D:\Progetti\..\secret").is_err());

            let d_root = vec![PathBuf::from(r"D:\")];
            assert!(is_lexically_within_allowed_roots(Path::new(r"D:\"), &d_root));
            assert!(is_lexically_within_allowed_roots(
                Path::new(r"D:\Progetti"),
                &d_root
            ));
            assert!(is_lexically_within_allowed_roots(
                Path::new(r"D:\Progetti\foo.txt"),
                &d_root
            ));
            assert!(is_lexically_within_allowed_roots(
                Path::new(r"d:\progetti\foo.txt"),
                &d_root
            ));
            assert!(!is_lexically_within_allowed_roots(
                Path::new(r"C:\Progetti"),
                &d_root
            ));

            // 2. Drive root label formatting produces `Disco (D:)` while preserving raw full_path.
            assert_eq!(format_browse_root_label(Path::new(r"D:\")), "Disco (D:)");
            assert_eq!(format_browse_root_label(Path::new(r"d:\")), "Disco (D:)");
            assert_eq!(format_browse_root_label(Path::new("D:/")), "Disco (D:)");
            assert_eq!(
                format_browse_root_label(Path::new(r"D:\Progetti")),
                "Progetti"
            );

            // 3. Live filesystem verification using the drive hosting our temp dir (and D:\ if mounted).
            let temp_work = unique_temp_dir("drive_root_browse");
            let proj_dir = temp_work.join("Progetti");
            fs::create_dir_all(&proj_dir).expect("create Progetti");
            let foo_file = proj_dir.join("foo.txt");
            fs::write(&foo_file, b"velox").expect("write foo.txt");

            let drive_letter = match temp_work.components().next() {
                Some(Component::Prefix(p)) => match p.kind() {
                    Prefix::Disk(ch) | Prefix::VerbatimDisk(ch) => (ch as char).to_ascii_uppercase(),
                    other => panic!("unexpected Windows prefix {other:?}"),
                },
                other => panic!("expected Windows disk prefix, got {other:?}"),
            };
            let drive_root = PathBuf::from(format!("{drive_letter}:\\"));
            let drive_root_str = drive_root.to_string_lossy().into_owned();
            let allowed = vec![drive_root.clone()];

            // Root listing labels the drive root `Disco (<X>:)` and preserves `full_path = "<X>:\\"`.
            let roots_resp = list_local_dir("", Some(&allowed));
            assert!(roots_resp.error.is_none());
            assert_eq!(roots_resp.entries.len(), 1);
            assert_eq!(roots_resp.entries[0].name, format!("Disco ({drive_letter}:)"));
            assert_eq!(roots_resp.entries[0].full_path, drive_root_str);
            assert!(roots_resp.entries[0].is_dir);

            // Containment & browsing at the drive root itself (`parent_path` returns to root list `""`).
            assert!(is_path_within_allowed_roots(&drive_root, &allowed));
            assert!(is_path_within_allowed_roots(&proj_dir, &allowed));
            assert!(is_path_within_allowed_roots(&foo_file, &allowed));

            let at_drive = list_local_dir(&drive_root_str, Some(&allowed));
            assert!(
                at_drive.error.is_none(),
                "listing drive root failed: {:?}",
                at_drive.error
            );
            assert_eq!(at_drive.current_path, drive_root_str);
            assert_eq!(at_drive.parent_path.as_deref(), Some(""));

            // Browsing a subdirectory inside the drive root keeps valid `parent_path` and lists files.
            let proj_listing = list_local_dir(&proj_dir.to_string_lossy(), Some(&allowed));
            assert!(proj_listing.error.is_none());
            assert_eq!(
                proj_listing.parent_path.as_deref(),
                Some(temp_work.to_string_lossy().as_ref())
            );
            assert!(proj_listing.entries.iter().any(|e| e.name == "foo.txt" && !e.is_dir));

            // If `D:\` exists on this host, verify live listing & label for `D:\` directly too.
            let d_path = PathBuf::from(r"D:\");
            if d_path.is_dir() {
                let d_allowed = vec![d_path.clone()];
                let d_roots = list_local_dir("", Some(&d_allowed));
                assert!(d_roots.error.is_none());
                assert_eq!(d_roots.entries.len(), 1);
                assert_eq!(d_roots.entries[0].name, "Disco (D:)");
                assert_eq!(d_roots.entries[0].full_path, r"D:\");
                assert!(is_path_within_allowed_roots(&d_path, &d_allowed));
                let d_listing = list_local_dir(r"D:\", Some(&d_allowed));
                assert!(d_listing.error.is_none());
                assert_eq!(d_listing.parent_path.as_deref(), Some(""));
            }

            let _ = fs::remove_dir_all(&temp_work);
        }

        #[cfg(not(windows))]
        {
            assert_eq!(format_browse_root_label(Path::new("/")), "/");
            assert_eq!(format_browse_root_label(Path::new("/tmp/Shared")), "Shared");
        }
    }

    #[test]
    fn intra_root_ntfs_junction_ancestor_is_rejected_by_list_dir_and_pull() {
        let root = unique_temp_dir("intra_root_junction");
        let safe_dir = root.join("safe_dir");
        let secret_dir = root.join("secret_target");
        let secret_nested = secret_dir.join("nested");
        let junc_dir = root.join("junc_dir");

        fs::create_dir_all(&safe_dir).expect("safe_dir");
        fs::create_dir_all(&secret_nested).expect("secret_nested");
        let safe_file = safe_dir.join("hello.txt");
        fs::write(&safe_file, b"ok").expect("write safe_file");
        fs::write(secret_dir.join("id_rsa"), b"PRIVATE KEY").expect("write id_rsa");
        fs::write(secret_nested.join("key.pem"), b"PEM").expect("write key.pem");

        #[cfg(windows)]
        let created = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &junc_dir.to_string_lossy(),
                &secret_dir.to_string_lossy(),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&secret_dir, &junc_dir).is_ok();

        #[cfg(not(any(windows, unix)))]
        let created = false;

        assert!(created, "test must create intra-root junction/symlink");
        let allowed = vec![root.clone()];

        // Normal file inside the root is allowed.
        assert!(is_path_within_allowed_roots(&safe_file, &allowed));

        // Intra-root junction itself AND any descendant path accessed through the junction
        // (even though canonicalize() resolves inside `root`!) MUST be rejected.
        let file_via_junc = junc_dir.join("id_rsa");
        let nested_via_junc = junc_dir.join("nested");
        let deep_file_via_junc = nested_via_junc.join("key.pem");
        assert!(!is_path_within_allowed_roots(&junc_dir, &allowed));
        assert!(!is_path_within_allowed_roots(&file_via_junc, &allowed));
        assert!(!is_path_within_allowed_roots(&nested_via_junc, &allowed));
        assert!(!is_path_within_allowed_roots(&deep_file_via_junc, &allowed));

        // `list_local_dir` must deny both the junction dir and nested dirs under it,
        // and hide `junc_dir` when listing `root`.
        let root_listing = list_local_dir(&root.to_string_lossy(), Some(&allowed));
        assert!(root_listing.error.is_none());
        assert!(
            !root_listing.entries.iter().any(|e| e.name == "junc_dir"),
            "junction entry must be hidden from directory listing"
        );

        let junc_listing = list_local_dir(&junc_dir.to_string_lossy(), Some(&allowed));
        assert!(junc_listing.error.is_some());
        assert!(junc_listing.entries.is_empty());

        let nested_listing = list_local_dir(&nested_via_junc.to_string_lossy(), Some(&allowed));
        assert!(nested_listing.error.is_some());
        assert!(nested_listing.entries.is_empty());

        #[cfg(windows)]
        {
            let _ = fs::remove_dir(&junc_dir);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn path_filter_blocks_sensitive_nested_dirs_in_list_dir_and_scan() {
        let root = unique_temp_dir("path_filter");
        let ssh_dir = root.join(".ssh");
        let progdata_velox = root.join("ProgramData").join("Velox");
        let proj = root.join("Project");

        fs::create_dir_all(&ssh_dir).expect(".ssh");
        fs::create_dir_all(&progdata_velox).expect("ProgramData/Velox");
        fs::create_dir_all(proj.join(".git")).expect(".git");
        fs::create_dir_all(proj.join(".agent/rules")).expect(".agent");
        fs::create_dir_all(proj.join(".ssh")).expect("proj/.ssh");
        fs::create_dir_all(proj.join("src")).expect("src");

        fs::write(ssh_dir.join("id_ed25519"), b"SECRET_SSH").expect("ssh key");
        fs::write(progdata_velox.join("host_identity.key"), b"VELOX_KEY").expect("velox key");
        fs::write(proj.join(".git/HEAD"), b"ref: refs/heads/main\n").expect("HEAD");
        fs::write(proj.join(".agent/rules/protocollo.md"), b"# Rules").expect("rules");
        fs::write(proj.join(".env"), b"APP_ENV=dev").expect(".env");
        fs::write(proj.join(".ssh/nested_key"), b"NESTED_SECRET").expect("nested ssh");
        fs::write(proj.join("src/main.rs"), b"fn main() {}").expect("main.rs");

        // Block `.ssh` anywhere and `ProgramData/Velox`, while preserving `.git`, `.agent`, `.env`.
        let filter: PathAllowFilter = Arc::new(|p: &Path| {
            let comps: Vec<String> = p
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => s.to_str().map(|t| t.to_ascii_lowercase()),
                    _ => None,
                })
                .collect();
            if comps.iter().any(|c| c == ".ssh") {
                return false;
            }
            if comps
                .windows(2)
                .any(|w| w[0] == "programdata" && w[1] == "velox")
            {
                return false;
            }
            true
        });

        let allowed = vec![root.clone()];

        // 1. Root listing filters out disallowed roots.
        let roots_resp = list_local_dir_with_filter(
            "",
            Some(&[root.clone(), ssh_dir.clone()]),
            Some(&filter),
        );
        assert!(roots_resp.error.is_none());
        assert_eq!(roots_resp.entries.len(), 1);
        assert_eq!(roots_resp.entries[0].full_path, root.to_string_lossy());

        // 2. Listing `root` hides `.ssh`, while listing `ProgramData` hides `Velox`.
        let root_listing =
            list_local_dir_with_filter(&root.to_string_lossy(), Some(&allowed), Some(&filter));
        assert!(root_listing.error.is_none());
        let root_names: Vec<&str> = root_listing
            .entries
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert!(!root_names.contains(&".ssh"));
        assert!(root_names.contains(&"Project"));
        assert!(root_names.contains(&"ProgramData"));

        let progdata_listing = list_local_dir_with_filter(
            &root.join("ProgramData").to_string_lossy(),
            Some(&allowed),
            Some(&filter),
        );
        assert!(progdata_listing.error.is_none());
        assert!(
            !progdata_listing
                .entries
                .iter()
                .any(|e| e.name.eq_ignore_ascii_case("Velox"))
        );

        // 3. Direct browse of `.ssh` or `ProgramData/Velox` is explicitly denied.
        let ssh_listing =
            list_local_dir_with_filter(&ssh_dir.to_string_lossy(), Some(&allowed), Some(&filter));
        assert_eq!(
            ssh_listing.error.as_deref(),
            Some("access to sensitive path denied")
        );
        assert!(ssh_listing.entries.is_empty());

        let velox_listing = list_local_dir_with_filter(
            &progdata_velox.to_string_lossy(),
            Some(&allowed),
            Some(&filter),
        );
        assert_eq!(
            velox_listing.error.as_deref(),
            Some("access to sensitive path denied")
        );
        assert!(velox_listing.entries.is_empty());

        // 4. Explicit scan/pull of sensitive root paths returns `Err(InvalidPath)`.
        assert!(matches!(
            scan_paths_for_transfer_with_filter(std::slice::from_ref(&ssh_dir), true, Some(&filter)),
            Err(FileSyncError::InvalidPath { .. })
        ));
        assert!(matches!(
            scan_paths_for_transfer_with_filter(
                &[progdata_velox.join("host_identity.key")],
                true,
                Some(&filter),
            ),
            Err(FileSyncError::InvalidPath { .. })
        ));

        // 5. Scanning `Project` skips nested `.ssh` while preserving `.git`, `.agent`, `.env`, `src`.
        let proj_bundle =
            scan_paths_for_transfer_with_filter(std::slice::from_ref(&proj), true, Some(&filter))
                .expect("scan Project with filter");
        let rels: HashSet<&str> = proj_bundle
            .files
            .iter()
            .map(|f| f.rel_path.as_str())
            .collect();
        assert!(rels.contains(".git/HEAD"));
        assert!(rels.contains(".agent/rules/protocollo.md"));
        assert!(rels.contains(".env"));
        assert!(rels.contains("src/main.rs"));
        assert!(!rels.iter().any(|p| p.contains(".ssh")));

        // 6. Scanning the entire `root` (even with smart_exclude=false) skips `.ssh` & `ProgramData/Velox`.
        let full_bundle =
            scan_paths_for_transfer_with_filter(std::slice::from_ref(&root), false, Some(&filter))
                .expect("scan root with filter");
        let full_rels: HashSet<&str> = full_bundle
            .files
            .iter()
            .map(|f| f.rel_path.as_str())
            .collect();
        assert!(full_rels.contains("Project/.git/HEAD"));
        assert!(full_rels.contains("Project/.agent/rules/protocollo.md"));
        assert!(full_rels.contains("Project/.env"));
        assert!(full_rels.contains("Project/src/main.rs"));
        assert!(!full_rels.iter().any(|p| p.contains(".ssh")));
        assert!(!full_rels.iter().any(|p| p.contains("ProgramData/Velox")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resume_staging_policy_enforces_max_8_files_ttl_and_excluded_dir() {
        assert!(is_excluded_project_dir(VELOX_RESUME_DIR));
        assert!(is_reserved_velox_internal_name(VELOX_RESUME_DIR));

        let k1 = compute_resume_key("video.mp4", 1_048_576);
        let k2 = compute_resume_key("video.mp4", 1_048_577);
        assert_eq!(k1.len(), 64);
        assert_ne!(k1, k2);
        assert!(is_valid_resume_key(&k1));

        let dest = unique_temp_dir("resume_policy");
        let resume_dir = dest.join(VELOX_RESUME_DIR);
        fs::create_dir_all(&resume_dir).expect("create resume dir");

        // Create 12 valid .part files plus an invalid filename and a zero-byte file.
        for i in 0..12u64 {
            let key = compute_resume_key(&format!("file_{i}.bin"), 512 * 1024);
            fs::write(resume_dir.join(format!("{key}.part")), vec![0xABu8; 1024])
                .expect("write part");
        }
        fs::write(resume_dir.join("junk.tmp"), b"garbage").expect("write junk");
        let zero_key = compute_resume_key("empty.bin", 512 * 1024);
        fs::write(resume_dir.join(format!("{zero_key}.part")), b"").expect("write zero");

        cleanup_resume_dir(&dest).expect("cleanup resume dir");

        let remaining: Vec<String> = fs::read_dir(&resume_dir)
            .expect("read resume dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(remaining.len(), MAX_RESUME_PARTIAL_FILES);
        assert!(remaining.iter().all(|name| is_valid_resume_part_filename(name)));

        // Zero TTL expires all remaining .part files and removes empty `.velox-resume`.
        std::thread::sleep(Duration::from_millis(15));
        cleanup_resume_dir_with_policy(&dest, MAX_RESUME_PARTIAL_FILES, Duration::from_millis(1))
            .expect("expire all");
        assert!(
            !resume_dir.exists(),
            "empty .velox-resume directory must be removed after expiry"
        );

        let _ = fs::remove_dir_all(&dest);
    }

    #[tokio::test]
    async fn resumable_1mib_transfer_interrupted_at_512kib_resumes_and_verifies_sha256() {
        use crate::abr::QualityProfile;
        use crate::protocol::{CodecId, ControlMessage, DeviceCapabilities, PlatformKind};
        use crate::security::HostIdentity;
        use crate::transport::{HostSessionConfig, QuicClientSession, QuicHostServer};
        use crate::PROTOCOL_VERSION;

        let src_dir = unique_temp_dir("resume_1mib_src");
        let dst_dir = unique_temp_dir("resume_1mib_dst");
        let pull_dst_dir = unique_temp_dir("resume_1mib_pull_dst");

        // Build deterministic 1 MiB payload and compute exact SHA-256.
        const TOTAL_BYTES: usize = 1024 * 1024;
        const HALF_BYTES: usize = 512 * 1024;
        let mut payload = vec![0u8; TOTAL_BYTES];
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte = ((i.wrapping_mul(31) ^ (i >> 7) ^ 0xA5) & 0xFF) as u8;
        }
        let expected_sha256: [u8; 32] = Sha256::digest(&payload).into();
        let src_file = src_dir.join("big_asset.bin");
        fs::write(&src_file, &payload).expect("write 1 MiB source");

        let identity = HostIdentity::generate(&["localhost"]).expect("generate identity");
        let fp = identity.cert_sha256.clone();
        let (server, _host_events) = QuicHostServer::bind(
            "127.0.0.1:0".parse().expect("addr"),
            identity,
            HostSessionConfig {
                host_platform: PlatformKind::Windows,
                capabilities: DeviceCapabilities {
                    supports_touch: false,
                    supports_mouse_keyboard: true,
                    supports_clipboard: true,
                },
                default_codec: CodecId::H264,
                width: 1920,
                height: 1080,
                fps: 60,
                require_pairing_code: false,
            },
        )
        .expect("bind host");

        let dst_h = dst_dir.clone();
        let src_h = src_dir.clone();
        server.set_file_sync_handler(Some(Arc::new(move |send, recv| {
            let receive_dir = dst_h.clone();
            let browse_root = src_h.clone();
            Box::pin(async move {
                let _ = handle_incoming_file_sync_stream(
                    send,
                    recv,
                    IncomingFileSyncConfig {
                        receive_dir: Some(receive_dir),
                        allow_push: true,
                        allow_browse_and_pull: true,
                        allowed_browse_roots: Some(vec![browse_root]),
                        path_filter: None,
                        cancel: None,
                        on_progress: None,
                        on_push_received: None,
                        fs_scope: None,
                    },
                )
                .await;
            })
        })));

        let (client, _client_events) = QuicClientSession::connect(
            server.local_addr(),
            Some(&fp),
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_platform: PlatformKind::Windows,
                client_name: "Resume-Client".to_owned(),
                preferred_codec: CodecId::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                pairing_code: None,
            },
            QualityProfile::LanUltra,
        )
        .await
        .expect("connect client");

        // --- Attempt 1: Push 1 MiB file, abruptly drop stream at exactly 512 KiB ---
        let tid1 = generate_transfer_id();
        let (mut s1, mut r1) = client
            .open_file_transfer_stream()
            .await
            .expect("open attempt 1 stream");
        write_sync_msg(
            &mut s1,
            &FileStreamHeader::PushStartResumable {
                transfer_id: tid1,
                root_name: "big_asset.bin".to_owned(),
                is_project: false,
                smart_exclude: false,
                place_in_clipboard: false,
                total_files: 1,
                total_bytes: TOTAL_BYTES as u64,
                excluded_dirs_count: 0,
                resume_candidates: vec![FileResumeCandidate {
                    rel_path: "big_asset.bin".to_owned(),
                    size: TOTAL_BYTES as u64,
                }],
            },
        )
        .await
        .expect("write PushStartResumable");
        let resp1: PushResumeResponse = read_sync_msg(&mut r1).await.expect("read Ready");
        assert_eq!(resp1, PushResumeResponse::Ready { hints: Vec::new() });

        write_sync_msg(
            &mut s1,
            &ResumableFileRecordHeader {
                rel_path: "big_asset.bin".to_owned(),
                total_size: TOTAL_BYTES as u64,
                resume_offset: 0,
            },
        )
        .await
        .expect("write record header");
        s1.write_all(&payload[..HALF_BYTES])
            .await
            .expect("write first 512 KiB");
        s1.finish().expect("simulate drop after 512 KiB");

        let ack1: PushAck = read_sync_msg(&mut r1).await.expect("read error PushAck");
        assert!(!ack1.ok, "interrupted transfer must fail PushAck");
        assert!(
            !dst_dir.join("big_asset.bin").exists(),
            "incomplete file must never be committed to dest_dir"
        );

        let resume_key = compute_resume_key("big_asset.bin", TOTAL_BYTES as u64);
        let part_path = dst_dir
            .join(VELOX_RESUME_DIR)
            .join(format!("{resume_key}.part"));
        assert!(
            part_path.is_file(),
            "receiver must preserve partial file in .velox-resume/<key>.part"
        );
        assert_eq!(
            fs::metadata(&part_path).expect("part meta").len(),
            HALF_BYTES as u64,
            "preserved partial file must hold exactly 512 KiB"
        );

        // --- Attempt 2: Retry full 1 MiB bundle -> must transmit ONLY ~512 KiB over QUIC ---
        let bundle = scan_paths_for_transfer(std::slice::from_ref(&src_file), false)
            .expect("scan 1 MiB file");
        let tid2 = generate_transfer_id();
        let udp_tx_before_resume = client.quic_udp_tx_bytes();
        let (s2, r2) = client
            .open_file_transfer_stream()
            .await
            .expect("open attempt 2 stream");
        let (ack2, wire_bytes_sent) = send_push_stream_inner(
            s2,
            r2,
            tid2,
            &bundle,
            false,
            false,
            None,
            None,
            None,
            true,
        )
        .await
        .expect("resumed push succeeds");
        let udp_tx_delta_resume = client
            .quic_udp_tx_bytes()
            .saturating_sub(udp_tx_before_resume);
        assert!(ack2.ok);
        assert_eq!(
            wire_bytes_sent,
            (TOTAL_BYTES - HALF_BYTES) as u64,
            "second attempt must transmit ONLY remaining 512 KiB over the wire, not 1 MiB"
        );
        assert!(
            udp_tx_delta_resume >= (TOTAL_BYTES - HALF_BYTES) as u64
                && udp_tx_delta_resume < 650 * 1024,
            "QUIC UDP TX bytes on resume must be ~512 KiB (got {udp_tx_delta_resume} bytes)"
        );

        let received_bytes = fs::read(dst_dir.join("big_asset.bin")).expect("read final file");
        assert_eq!(received_bytes.len(), TOTAL_BYTES);
        let actual_sha256: [u8; 32] = Sha256::digest(&received_bytes).into();
        assert_eq!(actual_sha256, expected_sha256, "resumed file SHA-256 must match 100%");
        assert!(
            !part_path.exists(),
            ".part file must be removed after verified commit"
        );

        // --- Attempt 3: Source changed (same name & size) -> prefix mismatch -> full 1 MiB resend ---
        let mut modified_payload = payload.clone();
        modified_payload[0] ^= 0xFF;
        let modified_sha256: [u8; 32] = Sha256::digest(&modified_payload).into();
        fs::write(&src_file, &modified_payload).expect("write modified 1 MiB");
        fs::create_dir_all(dst_dir.join(VELOX_RESUME_DIR)).expect("recreate resume dir");
        fs::write(&part_path, &payload[..HALF_BYTES]).expect("seed stale v1 part");

        let bundle_v2 = scan_paths_for_transfer(std::slice::from_ref(&src_file), false)
            .expect("scan modified 1 MiB");
        let (s3, r3) = client
            .open_file_transfer_stream()
            .await
            .expect("open attempt 3 stream");
        let (ack3, wire_bytes_v2) = send_push_stream_inner(
            s3,
            r3,
            generate_transfer_id(),
            &bundle_v2,
            false,
            false,
            None,
            None,
            None,
            true,
        )
        .await
        .expect("prefix mismatch fallback succeeds");
        assert!(ack3.ok);
        assert_eq!(
            wire_bytes_v2, TOTAL_BYTES as u64,
            "prefix SHA-256 mismatch must safely re-transmit full 1 MiB"
        );
        let final_v2 = fs::read(dst_dir.join("big_asset.bin")).expect("read v2 file");
        assert_eq!(Sha256::digest(&final_v2).as_slice(), &modified_sha256);

        // --- Attempt 4: Resumable Pull (request_pull_stream auto-detects .velox-resume/) ---
        fs::create_dir_all(pull_dst_dir.join(VELOX_RESUME_DIR)).expect("create pull resume dir");
        let pull_part = pull_dst_dir
            .join(VELOX_RESUME_DIR)
            .join(format!("{resume_key}.part"));
        fs::write(&pull_part, &modified_payload[..HALF_BYTES]).expect("seed pull 512 KiB part");

        let udp_rx_before_pull = client.quic_udp_rx_bytes();
        let (ps, pr) = client
            .open_file_transfer_stream()
            .await
            .expect("open pull stream");
        let pulled = request_pull_stream(
            ps,
            pr,
            generate_transfer_id(),
            &src_file.to_string_lossy(),
            false,
            &pull_dst_dir,
            None,
            None,
        )
        .await
        .expect("resumable pull succeeds");
        let udp_rx_delta_pull = client
            .quic_udp_rx_bytes()
            .saturating_sub(udp_rx_before_pull);
        assert_eq!(pulled.total_bytes, TOTAL_BYTES as u64);
        assert!(
            udp_rx_delta_pull >= (TOTAL_BYTES - HALF_BYTES) as u64
                && udp_rx_delta_pull < 650 * 1024,
            "QUIC UDP RX bytes on resumed pull must be ~512 KiB (got {udp_rx_delta_pull} bytes)"
        );
        let pulled_bytes = fs::read(pull_dst_dir.join("big_asset.bin")).expect("read pulled");
        assert_eq!(Sha256::digest(&pulled_bytes).as_slice(), &modified_sha256);
        assert!(!pull_part.exists(), "pull .part file cleaned up");

        // --- Attempt 4b: Case-variant record path cleans up exact verified `info.part_path` ---
        let mixed_payload: Vec<u8> = (0..TOTAL_BYTES)
            .map(|i| ((i.wrapping_mul(17) ^ (i >> 7)) & 0xFF) as u8)
            .collect();
        let mixed_sha256: [u8; 32] = Sha256::digest(&mixed_payload).into();
        let mixed_key = compute_resume_key("CaseMixed.BIN", TOTAL_BYTES as u64);
        let mixed_part = dst_dir
            .join(VELOX_RESUME_DIR)
            .join(format!("{mixed_key}.part"));
        fs::create_dir_all(dst_dir.join(VELOX_RESUME_DIR)).expect("create resume dir for case test");
        fs::write(&mixed_part, &mixed_payload[..HALF_BYTES]).expect("seed CaseMixed.BIN part");

        let (mut cs, mut cr) = client
            .open_file_transfer_stream()
            .await
            .expect("open case-variant resume stream");
        let tid_case = generate_transfer_id();
        write_sync_msg(
            &mut cs,
            &FileStreamHeader::PushStartResumable {
                transfer_id: tid_case,
                root_name: "casemixed.bin".to_owned(),
                is_project: false,
                smart_exclude: false,
                place_in_clipboard: false,
                total_files: 1,
                total_bytes: TOTAL_BYTES as u64,
                excluded_dirs_count: 0,
                resume_candidates: vec![FileResumeCandidate {
                    rel_path: "CaseMixed.BIN".to_owned(),
                    size: TOTAL_BYTES as u64,
                }],
            },
        )
        .await
        .expect("write case PushStartResumable");
        let case_resp: PushResumeResponse = read_sync_msg(&mut cr).await.expect("read case Ready");
        let PushResumeResponse::Ready { hints: case_hints } = case_resp else {
            panic!("expected PushResumeResponse::Ready, got {case_resp:?}");
        };
        assert_eq!(case_hints.len(), 1);
        assert_eq!(case_hints[0].offset, HALF_BYTES as u64);

        // Send record using lowercase `rel_path` (different case than candidate key!).
        write_sync_msg(
            &mut cs,
            &ResumableFileRecordHeader {
                rel_path: "casemixed.bin".to_owned(),
                total_size: TOTAL_BYTES as u64,
                resume_offset: HALF_BYTES as u64,
            },
        )
        .await
        .expect("write lowercase record header");
        cs.write_all(&mixed_payload[HALF_BYTES..])
            .await
            .expect("write remaining half");
        write_sync_msg(&mut cs, &FileRecordTrailer { sha256: mixed_sha256 })
            .await
            .expect("write trailer");
        write_sync_msg(
            &mut cs,
            &PushComplete {
                transfer_id: tid_case,
            },
        )
        .await
        .expect("write PushComplete");
        cs.finish().expect("finish case stream");
        let case_ack: PushAck = read_sync_msg(&mut cr).await.expect("read case PushAck");
        assert!(case_ack.ok, "case-variant resume must succeed");
        assert!(
            !mixed_part.exists(),
            "exact verified info.part_path must be deleted on Commit even when rec.rel_path casing differs"
        );
        let committed_mixed = fs::read(dst_dir.join("casemixed.bin")).expect("read committed file");
        assert_eq!(Sha256::digest(&committed_mixed).as_slice(), &mixed_sha256);

        // --- Attempt 5: Legacy v0.17 PushStart compatibility & v0.17 rejection detection ---
        let (ls, lr) = client
            .open_file_transfer_stream()
            .await
            .expect("open legacy push stream");
        let legacy_ack = send_push_stream_legacy(
            ls,
            lr,
            generate_transfer_id(),
            &bundle_v2,
            false,
            false,
            None,
            None,
            None,
        )
        .await
        .expect("legacy v0.17 PushStart succeeds against v0.18 receiver");
        assert!(legacy_ack.ok);

        // Simulate a v0.17 peer that rejects PushStartResumable (discriminant 3) by closing stream.
        server.set_file_sync_handler(Some(Arc::new(|mut send, mut recv| {
            Box::pin(async move {
                let _: Result<FileStreamHeader, _> = read_sync_msg(&mut recv).await;
                let _ = send.finish();
            })
        })));
        let (vs, vr) = client
            .open_file_transfer_stream()
            .await
            .expect("open v017 compat stream");
        let compat_err = send_push_stream(
            vs,
            vr,
            generate_transfer_id(),
            &bundle_v2,
            false,
            false,
            None,
            None,
        )
        .await;
        assert!(
            matches!(compat_err, Err(FileSyncError::ResumeHandshakeUnsupported)),
            "v0.17 peer closing stream on PushStartResumable must surface ResumeHandshakeUnsupported"
        );

        client.disconnect("done");
        server.shutdown().await;
        let _ = fs::remove_dir_all(&src_dir);
        let _ = fs::remove_dir_all(&dst_dir);
        let _ = fs::remove_dir_all(&pull_dst_dir);
    }

    #[test]
    fn resume_verified_handle_survives_concurrent_unlink_and_guards_cleanup_path() {
        let dir = unique_temp_dir("resume_handle_toctou");
        let total_size = 1024 * 1024u64;
        let half = 512 * 1024usize;
        let payload: Vec<u8> = (0..half).map(|i| ((i * 29 + 7) & 0xFF) as u8).collect();
        let expected_prefix: [u8; 32] = Sha256::digest(&payload).into();

        let resume_dir = dir.join(VELOX_RESUME_DIR);
        fs::create_dir_all(&resume_dir).expect("create .velox-resume");
        let key = compute_resume_key("Asset.BIN", total_size);
        let part_path = resume_dir.join(format!("{key}.part"));
        fs::write(&part_path, &payload).expect("write partial");

        let (hints, mut verified) = collect_resume_hints(
            &dir,
            &[FileResumeCandidate {
                rel_path: "Asset.BIN".to_owned(),
                size: total_size,
            }],
        )
        .expect("collect_resume_hints");
        assert_eq!(hints.len(), 1);
        let mut info = verified
            .remove("asset.bin")
            .expect("verified hint indexed lowercase");
        assert_eq!(info.part_path, part_path);
        assert_eq!(info.prefix_sha256, expected_prefix);

        // Even if another stream concurrently deletes the `.part` entry on disk, the already-open
        // verified handle in `VerifiedLocalResume` still reads the exact verified prefix bytes.
        fs::remove_file(&part_path).expect("simulate concurrent stream unlink");
        let mut read_back = Vec::with_capacity(half);
        info.part_file
            .seek(SeekFrom::Start(0))
            .expect("seek open handle");
        info.part_file
            .read_to_end(&mut read_back)
            .expect("read from open handle after unlink");
        assert_eq!(read_back.len(), half);
        assert_eq!(Sha256::digest(&read_back).as_slice(), &expected_prefix);
        drop(info);

        // `remove_verified_resume_part` must never delete unrelated files outside `.velox-resume`.
        let innocent = dir.join("important.txt");
        fs::write(&innocent, b"keep-me").expect("write innocent file");
        remove_verified_resume_part(&dir, &innocent);
        assert!(innocent.exists(), "must refuse deleting path outside .velox-resume");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_drop_path_validator_blocks_sensitive_unc_ads_and_allows_dev_projects() {
        assert!(is_forbidden_sensitive_transfer_path(Path::new(
            r"C:\ProgramData\Velox\friends.json"
        )));
        assert!(is_forbidden_sensitive_transfer_path(Path::new(
            r"C:\Windows\System32\cmd.exe"
        )));
        assert!(is_forbidden_sensitive_transfer_path(Path::new(
            r"C:\Users\Alice\AppData\Roaming\Velox\access.key"
        )));
        assert!(is_forbidden_sensitive_transfer_path(Path::new(
            r"C:\Users\Alice\.ssh\id_ed25519"
        )));
        assert!(is_forbidden_sensitive_transfer_path(Path::new(
            r"C:\Program Files\Velox\Velox.exe"
        )));
        assert!(!is_forbidden_sensitive_transfer_path(Path::new(
            r"C:\Users\Alice\Desktop\MyApp\.git\HEAD"
        )));
        assert!(!is_forbidden_sensitive_transfer_path(Path::new(
            r"D:\Projects\Velox\.env"
        )));

        assert!(validate_safe_drop_paths(&[]).is_err());
        assert!(validate_safe_drop_paths(&[r"\\attacker\share\file.txt".to_owned()]).is_err());
        assert!(validate_safe_drop_paths(&[r"C:\Users\Alice\file.txt:ads".to_owned()]).is_err());
        assert!(
            validate_safe_drop_paths(&[r"C:\ProgramData\Velox\access.key".to_owned()]).is_err()
        );
    }
}
