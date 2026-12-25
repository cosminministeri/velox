use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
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
pub const VELOX_STAGING_PREFIX: &str = ".velox-staging-";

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
        || name
            .to_ascii_lowercase()
            .starts_with(VELOX_STAGING_PREFIX)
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
    FileStart { rel_path: String, size: u64 },
    Chunk(Vec<u8>),
    FileEnd { sha256: [u8; 32] },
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
            if tx
                .blocking_send(Ok(ReadPipeEvent::FileStart {
                    rel_path: entry.rel_path.clone(),
                    size: exact_size,
                }))
                .is_err()
            {
                return Ok(());
            }

            let mut file = File::open(&entry.abs_path)?;
            let mut hasher = Sha256::new();
            let mut remaining = exact_size;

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
            ReadPipeEvent::FileStart { rel_path, size } => {
                current_file = rel_path.clone();
                write_sync_msg(send, &FileRecordHeader { rel_path, size }).await?;
            }
            ReadPipeEvent::Chunk(chunk) => {
                send.write_all(&chunk).await?;
                bytes_done = bytes_done.saturating_add(chunk.len() as u64);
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
                            bytes_per_sec: compute_bps(bytes_done, started),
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
                            bytes_per_sec: compute_bps(bytes_done, started),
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
    Ok(())
}

/// Executes a full `PushStart` -> file records -> `PushComplete` -> `PushAck` transfer on a
/// `0x05` QUIC bi-stream (tag byte `0x05` must already have been written by the caller).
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

/// Variant of [`send_push_stream`] entering an optional [`FsSecurityScope`] inside the disk-reader thread.
#[allow(clippy::too_many_arguments)]
pub async fn send_push_stream_with_scope(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    transfer_id: u64,
    bundle: &ScannedBundle,
    smart_exclude: bool,
    place_in_clipboard: bool,
    cancel: Option<FileTransferCancelToken>,
    on_progress: Option<ProgressCallback>,
    fs_scope: Option<Arc<dyn FsSecurityScope>>,
) -> Result<PushAck, FileSyncError> {
    if transfer_id == 0 {
        return Err(FileSyncError::Protocol(
            "transfer_id must be non-zero".to_owned(),
        ));
    }
    let valid_root = validate_single_name(&bundle.root_name)?;
    let total_files = u32::try_from(bundle.files.len())
        .map_err(|_| FileSyncError::LimitExceeded("file count overflow".to_owned()))?;

    let started = Instant::now();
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
    let stream_res = send_scanned_on_stream_with_scope(
        &mut send,
        transfer_id,
        FileTransferDirection::Upload,
        bundle,
        cancel,
        on_progress.clone(),
        fs_scope,
    )
    .await;

    if let Err(send_err) = stream_res {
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
                bytes_per_sec: compute_bps(bundle.total_bytes, started),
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
            bytes_per_sec: compute_bps(bundle.total_bytes, started),
            excluded_dirs: bundle.excluded_dirs_count,
            finished: true,
            success: true,
            saved_path: ack.saved_paths.first().cloned(),
            error: None,
        });
    }

    Ok(ack)
}

// ---------------------------------------------------------------------------
// Pipelined Streaming Receiver (QUIC reader + spawn_blocking SHA-256 staging writer)
// ---------------------------------------------------------------------------

enum WritePipeCmd {
    BeginFile { rel_path: String },
    Chunk(Vec<u8>),
    FinishFile { expected_sha256: [u8; 32] },
    Commit,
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
    let dest_owned = dest_dir.to_path_buf();
    let root_owned = valid_root.clone();

    let writer_task =
        tokio::task::spawn_blocking(move || -> Result<Option<CommitResult>, FileSyncError> {
            let _scope_guard = enter_fs_scope(&fs_scope)?;
            let committer =
                StagingCommitter::new(&dest_owned, transfer_id, &root_owned, is_project)?;
            let mut active_file: Option<(String, File, Sha256)> = None;

            while let Some(cmd) = rx.blocking_recv() {
                match cmd {
                    WritePipeCmd::BeginFile { rel_path } => {
                        if active_file.is_some() {
                            return Err(FileSyncError::Protocol(
                                "unexpected BeginFile while previous file still open".to_owned(),
                            ));
                        }
                        let dest_path = committer.prepare_file_path(&rel_path)?;
                        let file = OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&dest_path)?;
                        active_file = Some((rel_path, file, Sha256::new()));
                    }
                    WritePipeCmd::Chunk(bytes) => {
                        let Some((_, ref mut file, ref mut hasher)) = active_file else {
                            return Err(FileSyncError::Protocol(
                                "received file chunk with no open file".to_owned(),
                            ));
                        };
                        file.write_all(&bytes)?;
                        hasher.update(&bytes);
                    }
                    WritePipeCmd::FinishFile { expected_sha256 } => {
                        let Some((rel_path, mut file, hasher)) = active_file.take() else {
                            return Err(FileSyncError::Protocol(
                                "received FinishFile with no open file".to_owned(),
                            ));
                        };
                        file.flush()?;
                        drop(file);
                        let actual: [u8; 32] = hasher.finalize().into();
                        if actual != expected_sha256 {
                            return Err(FileSyncError::Sha256Mismatch { rel_path });
                        }
                    }
                    WritePipeCmd::Commit => {
                        if active_file.is_some() {
                            return Err(FileSyncError::Protocol(
                                "Commit arrived while file still open".to_owned(),
                            ));
                        }
                        return committer.commit().map(Some);
                    }
                }
            }

            // Channel closed before Commit -> Drop of `committer` cleans up staging dir automatically.
            Ok(None)
        });

    let started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut seen_lower: HashSet<String> = HashSet::new();
    let mut cumulative_bytes = 0u64;
    let mut files_done = 0u32;

    let stream_loop_res: Result<(), FileSyncError> = async {
        for _ in 0..total_files {
            if is_cancelled(&cancel) {
                return Err(FileSyncError::Cancelled);
            }
            let rec: FileRecordHeader = read_sync_msg(recv).await?;
            sanitize_rel_path(&rec.rel_path)?;

            let lower = rec.rel_path.to_ascii_lowercase();
            if !seen_lower.insert(lower) {
                return Err(FileSyncError::InvalidPath {
                    path: rec.rel_path,
                    reason: "duplicate relative path in transfer",
                });
            }

            let next_cum = cumulative_bytes.checked_add(rec.size).ok_or_else(|| {
                FileSyncError::LimitExceeded("cumulative transfer bytes overflow".to_owned())
            })?;
            if next_cum > MAX_TRANSFER_TOTAL_BYTES {
                return Err(FileSyncError::LimitExceeded(format!(
                    "received bytes exceed limit of {MAX_TRANSFER_TOTAL_BYTES}"
                )));
            }

            if tx
                .send(WritePipeCmd::BeginFile {
                    rel_path: rec.rel_path.clone(),
                })
                .await
                .is_err()
            {
                return Err(FileSyncError::Protocol(
                    "staging writer terminated early".to_owned(),
                ));
            }

            let mut remaining = rec.size;
            while remaining > 0 {
                if is_cancelled(&cancel) {
                    return Err(FileSyncError::Cancelled);
                }
                let chunk_len = (remaining as usize).min(FILE_CHUNK_SIZE);
                let mut chunk = vec![0u8; chunk_len];
                recv.read_exact(&mut chunk).await?;
                remaining -= chunk_len as u64;
                cumulative_bytes += chunk_len as u64;

                if tx.send(WritePipeCmd::Chunk(chunk)).await.is_err() {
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
                            current_file: rec.rel_path.clone(),
                            files_done,
                            total_files,
                            bytes_done: cumulative_bytes,
                            total_bytes: declared_total_bytes.max(cumulative_bytes),
                            bytes_per_sec: compute_bps(cumulative_bytes, started),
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
                        current_file: rec.rel_path,
                        files_done,
                        total_files,
                        bytes_done: cumulative_bytes,
                        total_bytes: declared_total_bytes.max(cumulative_bytes),
                        bytes_per_sec: compute_bps(cumulative_bytes, started),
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

        if tx.send(WritePipeCmd::Commit).await.is_err() {
            return Err(FileSyncError::Protocol(
                "staging writer failed before commit".to_owned(),
            ));
        }
        Ok(())
    }
    .await;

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
                    bytes_per_sec: compute_bps(cumulative_bytes, started),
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
                    bytes_per_sec: compute_bps(cumulative_bytes, started),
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
                    bytes_per_sec: compute_bps(cumulative_bytes, started),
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
                    bytes_per_sec: compute_bps(cumulative_bytes, started),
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
                    bytes_per_sec: compute_bps(cumulative_bytes, started),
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

/// Sends `FileStreamHeader::PullStart` on a `0x05` bi-stream and downloads the resulting bundle
/// into `dest_dir` with atomic staging, SHA-256 verification, and `.velox-backups/` backup.
#[allow(clippy::too_many_arguments)]
pub async fn request_pull_stream(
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
            r"C:\Users\Cosmin\.\Desktop",
            r"C:\Users\Cosmin\file.txt:hidden_ads",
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
            assert!(validate_host_browse_path_lexical(r"C:\Users\Cosmin\Desktop").is_ok());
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
}
